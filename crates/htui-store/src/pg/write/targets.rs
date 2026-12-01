//! Targets and box bindings: `impl WriteStore for PgStore` bodies and the target helpers (CLEAN-13
//! M3).

use htui_core::model::EnrolledProbeReport;
use htui_core::store::server::{box_scope_mismatch, no_active_worker_credential};

use super::*;

impl PgStore {
    /// The editors' compare-and-set (MOD-7 D41, D58): one `UPDATE` with the user filter and the
    /// token in its `WHERE`, `COALESCE` so a `None` field keeps its column. A miss re-reads the row
    /// through [`PgStore::box_row`], kept only when it is this user's, and `cas_miss` decides
    /// `Stale` or `NotFound`. An invalid tag list takes the same read first, so `NotFound` and
    /// `Stale` win over `Constraint` (the order `update_item_kind` keeps).
    ///
    /// No `updated_at` is written here: the `set_updated_at` trigger stamps it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown box or another user's, `Constraint` for a refused tag, and
    /// whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn edit_box_impl(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> Result<CasOutcome<BoxRow>> {
        let me = self.this_user();
        let executor = edit.executor.as_ref();
        let tags = edit
            .declared_tags
            .as_deref()
            .map(canonical_declared_tags)
            .transpose();
        // MOD-41 blueprint B-5: a refusal known before the statement reads the row first, so
        // `NotFound` and `Stale` keep their precedence over it (MOD-7 D41, plan D10).
        let refused = match (&tags, executor) {
            (Err(sentence), _) => Some(sentence.clone()),
            (Ok(_), Some(Executor::Other(_))) => Some(EXECUTOR_MUST_BE_KNOWN.to_owned()),
            _ => None,
        };
        if let Some(sentence) = refused {
            let current = self.box_row(id).await?.filter(|row| row.user_id == me);
            return match current {
                None => Err(StoreError::NotFound {
                    entity: "box",
                    id: id.to_string(),
                }),
                Some(row) if row.edit_version != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(sentence)),
            };
        }
        let tags = tags.expect("a refused tag list returned above");
        // `jsonb_set` errors (`22023`) on a blob that is not an object, so the `WHERE` refuses one
        // instead and the miss below names it: race-safe, one statement (blueprint B-5).
        let written = sqlx::query_as!(
            BoxRow,
            r#"
            UPDATE box
               SET declared_tags = COALESCE($3, declared_tags),
                   quirks        = COALESCE($4, quirks),
                   settings      = CASE WHEN $6::text IS NULL THEN settings
                                        ELSE jsonb_set(settings, '{executor}', to_jsonb($6::text))
                                   END,
                   edit_version  = edit_version + 1
             WHERE id = $1 AND user_id = $5 AND edit_version = $2
               AND ($6::text IS NULL OR jsonb_typeof(settings) = 'object')
            RETURNING id             AS "id: BoxId",
                      user_id        AS "user_id: htui_core::model::UserId",
                      hostname,
                      os_family      AS "os_family: htui_core::model::OsFamily",
                      os_version, arch, cpu, ram_mb, gpu_present, gpu_vendor, htui_version,
                      probed_tags, declared_tags, quirks, settings,
                      registered_at, last_seen_at, last_probed_at, updated_at, edit_version,
                      kind           AS "kind: htui_core::model::BoxKind",
                      parent_box_id  AS "parent_box_id: BoxId"
            "#,
            id.as_uuid(),
            expected,
            tags.as_deref(),
            edit.quirks,
            me.as_uuid(),
            executor.map(Executor::as_str),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match written {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => {
                let current = self.box_row(id).await?.filter(|row| row.user_id == me);
                match current {
                    Some(row)
                        if row.edit_version == expected
                            && executor.is_some()
                            && !row.settings.is_object() =>
                    {
                        Err(StoreError::Constraint(
                            BOX_SETTINGS_NOT_AN_OBJECT.to_owned(),
                        ))
                    }
                    other => cas_miss(other, "box", id),
                }
            }
        }
    }

    /// The overlay row (MOD-51 D2): `PgStore::stored_setting`'s `App` statement, byte for byte,
    /// bound to [`BOX_PROBE_SPEC_KEY`], so it reuses that statement's offline entry.
    pub(super) async fn box_probe_spec_impl(&self) -> Result<Option<StoredSetting>> {
        let row = sqlx::query!(
            "SELECT value, updated_at FROM app_setting WHERE key = $1",
            BOX_PROBE_SPEC_KEY,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredSetting {
            value: Some(row.value),
            updated_at: row.updated_at,
        }))
    }

    /// The overlay's compare-and-set (MOD-51 D2): the `App` rung's three statements of
    /// `set_setting` and `clear_setting`, byte for byte, so no offline entry is added. A miss
    /// re-reads through [`box_probe_spec`](WriteStore::box_probe_spec) and answers `Stale` with
    /// whatever is there now, `None` included; unlike `cas_miss`, never `NotFound`.
    ///
    /// The re-read is a second statement outside the write, the window every `cas_miss` caller
    /// has: a row inserted or deleted between the two is reported as it is at the re-read.
    pub(super) async fn set_box_probe_spec_impl(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>> {
        if overlay.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(StoreError::Constraint(
                BOX_PROBE_SPEC_NOT_AN_OBJECT.to_owned(),
            ));
        }
        let name = BOX_PROBE_SPEC_KEY;
        // The three literals are `set_setting`'s and `clear_setting`'s `App` statements byte for
        // byte, indentation included: the offline cache keys a statement by the SHA-256 of its
        // text (MOD-51 F-9), so they look mis-indented here on purpose.
        let landed: Option<DateTime<Utc>> = match (&overlay, expected) {
            // Before any SQL, so both refusals win over `Stale` (D2's precedence).
            (None, None) => {
                return Err(StoreError::Constraint(
                    BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN.to_owned(),
                ));
            }
            // "I expect no row": a conflict means somebody is there, and that is `Stale`.
            (Some(value), None) => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            (Some(value), Some(token)) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            (None, Some(token)) => sqlx::query_scalar!(
                r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                name,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(overlay.map(|value| StoredSetting {
                value: Some(value),
                updated_at,
            }))),
            None => Ok(CasOutcome::Stale(self.box_probe_spec().await?)),
        }
    }

    /// MOD-130 M1 T2: the input refusals in code, then the id and the name read before the
    /// `INSERT`, so no `23505` reaches the caller; a race lost after the read is mapped to the
    /// same sentences by `target_write_refused`.
    pub(super) async fn create_target_impl(&self, new: NewTarget) -> Result<Target> {
        if new.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) =
            target_name_refusal(&new.name).or_else(|| locator_refusal(&new.locator))
        {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let id_taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM target WHERE id = $1) AS "taken!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if id_taken {
            return Err(StoreError::Constraint(already_exists("target", new.id)));
        }
        if target_name_held(&mut tx, &new.name, None).await? {
            return Err(StoreError::Constraint(target_name_taken(&new.name)));
        }
        let created = sqlx::query_as!(
            Target,
            r#"
            INSERT INTO target (id, name, kind, locator)
            VALUES ($1, $2, $3, $4)
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.kind.as_str(),
            new.locator,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| target_write_refused(err, new.id, Some(&new.name)))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// MOD-130 M1 T2 (P6): the row is locked `FOR UPDATE`, then decided in `MemStore`'s order;
    /// the `set_updated_at` trigger moves the token.
    pub(super) async fn edit_target_impl(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
    ) -> Result<CasOutcome<Target>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_target(&mut tx, id).await?;
        if current.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) = edit
            .name
            .as_deref()
            .and_then(target_name_refusal)
            .or_else(|| edit.locator.as_ref().and_then(locator_refusal))
        {
            return Err(StoreError::Constraint(refusal));
        }
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(name) = &edit.name
            && target_name_held(&mut tx, name, Some(id)).await?
        {
            return Err(StoreError::Constraint(target_name_taken(name)));
        }
        let clear_probe = edit
            .locator
            .as_ref()
            .is_some_and(|locator| *locator != current.locator);
        let updated = sqlx::query_as!(
            Target,
            r#"
            UPDATE target
               SET name         = COALESCE($2, name),
                   locator      = COALESCE($3, locator),
                   probed_at    = CASE WHEN $4 THEN NULL ELSE probed_at END,
                   probed_by_box_id = CASE WHEN $4 THEN NULL ELSE probed_by_box_id END,
                   probe_error  = CASE WHEN $4 THEN NULL ELSE probe_error END,
                   image_digest = CASE WHEN $4 THEN NULL ELSE image_digest END
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            edit.name.as_deref(),
            edit.locator.as_ref(),
            clear_probe,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| target_write_refused(err, id, edit.name.as_deref()))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(updated))
    }

    /// MOD-130 M1 T4 (D5, P6, blueprint B7): the project read first (`NotFound`), then in one
    /// transaction the target `FOR SHARE` and the compare-and-set; a miss re-reads, as
    /// `update_project` does.
    pub(super) async fn set_project_target_impl(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<Project>> {
        if self.project(project).await?.is_none() {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            });
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "project.target_id", target).await?;
        let updated = sqlx::query_as!(
            Project,
            r#"
            UPDATE project SET target_id = $3
             WHERE id = $1 AND updated_at = $2
            RETURNING id              AS "id: ProjectId",
                      slug,
                      name,
                      description,
                      type            AS project_type,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId",
                      secret_provider,
                      secret_scope,
                      settings,
                      target_id       AS "target_id: TargetId",
                      created_by      AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            project.as_uuid(),
            expected,
            target.map(TargetId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.project(project).await?, "project", project),
        }
    }

    /// MOD-130 M1 T4 (D11, P6, blueprint B7): `set_project_target`'s shape on `step_graph`; the
    /// bump rides in the compare-and-set statement, as in `update_step_graph`, so a miss bumps
    /// nothing.
    pub(super) async fn set_graph_target_impl(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<StepGraph>> {
        if self.step_graph_row(graph).await?.is_none() {
            return Err(StoreError::NotFound {
                entity: "step_graph",
                id: graph.to_string(),
            });
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "step_graph.target_id", target).await?;
        let updated = sqlx::query_as!(
            StepGraphRow,
            r#"
            UPDATE step_graph SET
                target_id = $3,
                revision  = revision + 1
             WHERE id = $1 AND updated_at = $2
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            graph.as_uuid(),
            expected,
            target.map(TargetId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(StepGraph::try_from(row)?)),
            None => cas_miss(self.step_graph_row(graph).await?, "step_graph", graph),
        }
    }

    /// MOD-130 M1 T4 (D3, P6, blueprint B7, B11): the clear refusal before any SQL, then in one
    /// transaction the target `FOR SHARE` and `set_box_probe_spec`'s three statements byte for
    /// byte (their offline entries); a miss re-reads and answers `Stale`, `None` included.
    pub(super) async fn set_default_target_impl(
        &self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<DefaultTarget>>> {
        if target.is_none() && expected.is_none() {
            return Err(StoreError::Constraint(
                DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN.to_owned(),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "app_setting.default_target", target).await?;
        let name = DEFAULT_TARGET_KEY;
        let value = target.map(DefaultTarget::value);
        let landed: Option<DateTime<Utc>> = match (&value, expected) {
            (Some(value), None) => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            (Some(value), Some(token)) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
                token,
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            (None, expected) => {
                // Refused before the transaction too; answered here as well, so no store path
                // can panic on it.
                let Some(token) = expected else {
                    return Err(StoreError::Constraint(
                        DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN.to_owned(),
                    ));
                };
                sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    token,
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
            }
        };
        tx.commit().await.map_err(map_sqlx)?;
        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(
                target.map(|target| DefaultTarget { target, updated_at }),
            )),
            None => Ok(CasOutcome::Stale(self.default_target().await?)),
        }
    }

    /// MOD-130 M1 T4 (D14, blueprint B7): one transaction, the target locked `FOR UPDATE` before
    /// the in-use read, so a level setter waiting on its `FOR SHARE` sees the retire.
    pub(super) async fn retire_target_impl(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Target>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_free_target(&mut tx, id).await?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if current.retired_at.is_some() {
            return Ok(CasOutcome::Applied(current));
        }
        let retired = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET retired_at = now()
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(retired))
    }

    /// MOD-130 M1 T4 (D14, P8, blueprint B7): `retire_target`'s lock and refusals, then run
    /// history ([`target_has_runs`]), then a bound `ssh` target's remote box or a bound
    /// `ssh_docker` target's container (MOD-131 M1, M3 P37: [`target_has_remote_box`], read from
    /// the locked row), then the delete, all in one
    /// transaction; no `23503` or `23001` ever reaches the caller.
    pub(super) async fn delete_target_impl(&self, id: TargetId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_free_target(&mut tx, id).await?;
        let runs = sqlx::query_scalar!(
            r#"SELECT count(*) AS "runs!" FROM run WHERE target_id = $1"#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if runs > 0 {
            return Err(StoreError::Constraint(target_has_runs(
                &current.name,
                u64::try_from(runs).unwrap_or_default(),
            )));
        }
        if matches!(current.kind, TargetKind::Ssh | TargetKind::SshDocker)
            && current.box_id.is_some()
        {
            return Err(StoreError::Constraint(target_has_remote_box(&current.name)));
        }
        sqlx::query!("DELETE FROM target WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    /// MOD-43 M1 (P2): one transaction. The box is read `FOR NO KEY UPDATE` (`FOR SHARE` would
    /// let two first asks both pass the name read, and one fail on `uq_target_name`), so two first
    /// asks of one box are serialised; the row is inserted `ON CONFLICT (box_id) WHERE kind =
    /// 'local' DO NOTHING` and read back. Two machines of one hostname are not serialised: the
    /// insert runs in a savepoint, and a plain name another first ask committed meanwhile
    /// (`uq_target_name`) is retried once under the suffixed one.
    pub(super) async fn box_target_impl(&self, box_id: BoxId) -> Result<Target> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let machine = sqlx::query!(
            r#"
            SELECT hostname, kind AS "kind: BoxKind"
              FROM box WHERE id = $1 AND user_id = $2
               FOR NO KEY UPDATE
            "#,
            box_id.as_uuid(),
            self.this_user().as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(machine) = machine else {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        };
        if machine.kind == BoxKind::Container {
            return Err(StoreError::Constraint(box_target_refused(
                &machine.hostname,
            )));
        }
        if let Some(ssh) = remote_target_of(&mut tx, box_id).await? {
            return Err(StoreError::Constraint(box_target_is_remote(
                &machine.hostname,
                &ssh,
            )));
        }
        // MOD-47 M3 (D6): a worker box's pick runs on its enrolled target; nothing is created.
        if let Some(enrolled) = Self::enrolled_target_id_of(&mut tx, box_id).await? {
            return lock_target(&mut tx, enrolled).await;
        }
        if let Some(bound) = bound_local_target(&mut tx, box_id).await? {
            return Ok(bound);
        }
        let [plain, suffixed] = box_target_names(&machine.hostname, box_id);
        let mut name = if target_name_held(&mut tx, &plain, None).await? {
            suffixed.clone()
        } else {
            plain
        };
        let id = TargetId::new();
        // Each insert in a savepoint: a first ask of another box under the same hostname can
        // commit the plain name after the read above, and its `uq_target_name` failure is
        // retried once under the suffixed name, as `MemStore` picks it.
        loop {
            let mut attempt = sqlx::Connection::begin(&mut *tx).await.map_err(map_sqlx)?;
            let inserted = sqlx::query!(
                r#"
                INSERT INTO target (id, name, kind, box_id)
                VALUES ($1, $2, 'local', $3)
                ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING
                "#,
                id.as_uuid(),
                name,
                box_id.as_uuid(),
            )
            .execute(&mut *attempt)
            .await;
            match inserted {
                Ok(_) => {
                    attempt.commit().await.map_err(map_sqlx)?;
                    break;
                }
                Err(sqlx::Error::Database(db))
                    if db.constraint() == Some("uq_target_name") && name != suffixed =>
                {
                    attempt.rollback().await.map_err(map_sqlx)?;
                    name.clone_from(&suffixed);
                }
                Err(err) => return Err(target_write_refused(err, id, Some(&name))),
            }
        }
        let bound = bound_local_target(&mut tx, box_id)
            .await?
            .ok_or_else(|| StoreError::Backend(format!("box {box_id}'s local target is gone")))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(bound)
    }

    /// MOD-43 M1 (P4): one repeatable-read snapshot. The machines with their missing tags
    /// (`missing_tags`' predicate and `COLLATE "C"` order, per box in an `ARRAY` subquery), the
    /// item's project repos with the boxes that have a checkout of each (for [`no_checkout_of`];
    /// none asked of this box, P7), then `clock_timestamp()` and the item's existence: read after
    /// the rows, `at` is not before any `last_seen_at` the snapshot shows.
    pub(super) async fn box_choices_impl(&self, item: ItemId) -> Result<BoxChoices> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let rows = sqlx::query!(
            r#"
            SELECT b.id AS "box_id: BoxId", b.hostname, b.settings, b.last_seen_at,
                   ARRAY(SELECT DISTINCT t COLLATE "C"
                           FROM UNNEST(i.required_tags) t
                          WHERE t <> ALL (b.probed_tags || b.declared_tags)
                          ORDER BY 1) AS "missing!"
              FROM box b CROSS JOIN item i
             WHERE i.id = $1 AND b.user_id = $2 AND b.kind = 'machine'
               AND NOT EXISTS (SELECT 1 FROM target t WHERE t.box_id = b.id AND t.kind = 'ssh')
               AND NOT EXISTS (SELECT 1 FROM target t JOIN box c ON c.id = t.box_id
                                WHERE c.parent_box_id = b.id AND t.kind = 'ssh_docker')
             ORDER BY b.hostname COLLATE "C", b.id
            "#,
            item.as_uuid(),
            self.this_user().as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let repos = sqlx::query!(
            r#"
            SELECT r.id AS "id: RepoId", r.name, r.is_primary, i.touched_paths,
                   ARRAY(SELECT p.box_id FROM repo_box_path p WHERE p.repo_id = r.id)
                       AS "checked_out!"
              FROM item i JOIN repo r ON r.project_id = i.project_id
             WHERE i.id = $1 AND r.archived_at IS NULL
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // MOD-47 M3 (D4, D6): an enrolled box's worker clones the repo itself, so it is never
        // asked for a checkout.
        let enrolled_boxes: Vec<Uuid> = sqlx::query_scalar(
            "SELECT box_id FROM target \
              WHERE kind = 'enrolled' AND retired_at IS NULL AND box_id IS NOT NULL",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let head = sqlx::query!(
            r#"
            SELECT clock_timestamp() AS "at!",
                   EXISTS (SELECT 1 FROM item WHERE id = $1) AS "known!"
            "#,
            item.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        if !head.known {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        }
        let touched = repos
            .first()
            .map_or(&[][..], |repo| repo.touched_paths.as_slice());
        let scope: Vec<ScopeRepo<'_>> = repos
            .iter()
            .map(|repo| (repo.id, repo.name.as_str(), repo.is_primary))
            .collect();
        let no_checkout = |box_id: BoxId| {
            if box_id == self.this_box || enrolled_boxes.contains(&box_id.as_uuid()) {
                return Vec::new();
            }
            no_checkout_of(touched, &scope, |id| {
                repos
                    .iter()
                    .find(|repo| repo.id == id)
                    .is_some_and(|repo| repo.checked_out.contains(&box_id.as_uuid()))
            })
        };
        Ok(BoxChoices {
            at: head.at,
            boxes: rows
                .into_iter()
                .map(|row| BoxChoice {
                    no_checkout: no_checkout(row.box_id),
                    box_id: row.box_id,
                    hostname: row.hostname,
                    executor: Executor::of(&row.settings),
                    last_seen_at: row.last_seen_at,
                    missing: row.missing,
                })
                .collect(),
        })
    }

    /// MOD-43 M3 (P4): one repeatable-read snapshot, `box_choices`' shape. The item's `queued`
    /// and `running` runs joined to the box each waits for or runs on; the `running` steps of its
    /// `running` runs, each with the newest `stored_at` among its 64 highest `seq`s (the primary
    /// key's index; 64 rows cover a held `edit_proposal` written after higher `seq`s) and the
    /// first snapshot phase at its position's `deadline_seconds`, kept only when a whole number in
    /// `u32` (a `CASE`, so a string, a fraction or `1e20` is `NULL`, never a cast error, and the
    /// same reading as [`deadline_of`](htui_core::model::deadline_of)); then `clock_timestamp()`
    /// and the two windows' rows, read last so `at` is not before any stamp the snapshot shows.
    pub(super) async fn liveness_impl(&self, item: ItemId) -> Result<LivenessRead> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let runs = sqlx::query!(
            r#"
            SELECT r.id AS "id: RunId", r.kind AS "kind: RunKind",
                   r.status AS "status: RunStatus",
                   r.lease_owner IS NOT NULL AS "lease_held!", r.lease_expires_at,
                   w.id AS "box_id: BoxId", w.hostname, w.settings, w.executor_seen_at
              FROM run r JOIN box w ON w.id = COALESCE(r.executing_box_id, r.target_box_id)
             WHERE r.item_id = $1 AND r.status IN ('queued', 'running')
             ORDER BY r.queued_at, r.id
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let steps = sqlx::query!(
            r#"
            SELECT s.run_id AS "run_id: RunId", s.id AS "id: StepId", s.started_at,
                   s.promoted_at IS NOT NULL AS "promoted!",
                   (SELECT max(t.stored_at)
                      FROM (SELECT e.stored_at FROM session_event e
                             WHERE e.run_step_id = s.id
                             ORDER BY e.seq DESC LIMIT 64) t) AS last_stored_at,
                   (SELECT CASE WHEN jsonb_typeof(x.d) IS DISTINCT FROM 'number' THEN NULL
                                WHEN x.d::numeric BETWEEN 0 AND 4294967295
                                     AND x.d::numeric = trunc(x.d::numeric)
                                THEN x.d::numeric::bigint
                           END
                      FROM (SELECT CASE WHEN jsonb_typeof(r.graph_snapshot -> 'phases') = 'array'
                                        THEN jsonb_path_query_first(
                                                 r.graph_snapshot,
                                                 'strict $.phases[*] ? (@.position == $p)',
                                                 jsonb_build_object('p', s.position),
                                                 true) -> 'deadline_seconds'
                                   END AS d) x) AS deadline_seconds
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE r.item_id = $1 AND r.status = 'running' AND s.status = 'running'
             ORDER BY s.run_id, s.position, s.attempt, s.fanout_index
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let head = sqlx::query!(
            r#"
            SELECT clock_timestamp() AS "at!",
                   (SELECT value FROM app_setting WHERE key = $1) AS quiet,
                   (SELECT value FROM app_setting WHERE key = $2) AS no_worker
            "#,
            QueueSetting::LivenessQuietSeconds.as_str(),
            QueueSetting::LivenessNoWorkerSeconds.as_str(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        let runs = runs
            .into_iter()
            .map(|row| RunEvidence {
                run: row.id,
                kind: row.kind,
                status: row.status,
                lease_held: row.lease_held,
                lease_expires_at: row.lease_expires_at,
                waits_on: WaitBox {
                    box_id: row.box_id,
                    hostname: row.hostname,
                    executor: Executor::of(&row.settings),
                    executor_seen_at: row.executor_seen_at,
                },
                steps: steps
                    .iter()
                    .filter(|step| step.run_id == row.id)
                    .map(|step| StepEvidence {
                        step: step.id,
                        started_at: step.started_at,
                        last_stored_at: step.last_stored_at,
                        deadline_seconds: step
                            .deadline_seconds
                            .and_then(|seconds| u32::try_from(seconds).ok()),
                        promoted: step.promoted,
                    })
                    .collect(),
            })
            .collect();
        Ok(LivenessRead {
            at: head.at,
            windows: LivenessWindows::from_app(head.quiet.as_ref(), head.no_worker.as_ref()),
            runs,
        })
    }

    /// MOD-130 M1 T2 (P4, P5, blueprint B7, B10): one transaction. The target row is locked
    /// `FOR UPDATE` and the parent `FOR KEY SHARE` before their refusals; the child is inserted
    /// `ON CONFLICT DO NOTHING` and then locked `FOR UPDATE`, so two attaches of one child are
    /// serialised before the binding checks. A refusal drops the transaction, insert included.
    pub(super) async fn attach_child_box_impl(&self, new: NewChildBox) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Docker {
            return Err(StoreError::Constraint(target_takes_no_container(
                &target.name,
                target.kind,
            )));
        }
        let parent = sqlx::query!(
            r#"
            SELECT user_id AS "user_id: UserId", kind AS "kind: BoxKind"
              FROM box WHERE id = $1
               FOR KEY SHARE
            "#,
            new.parent.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(parent) = parent else {
            return Err(StoreError::Constraint(references_no_row(
                "box.parent_box_id",
                new.parent,
                "box",
            )));
        };
        if parent.kind == BoxKind::Container {
            return Err(StoreError::Constraint(child_box_needs_a_machine(
                new.parent,
            )));
        }
        // A CHECK is judged on the proposed row before `ON CONFLICT`, so a stored id is read
        // first and inserted only when absent; the second read sees a racing insert's row.
        let child = match lock_box_row(&mut tx, new.id).await? {
            Some(row) => row,
            None => {
                sqlx::query!(
                    r#"
                    INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                                     kind, parent_box_id)
                    VALUES ($1, $2, $3, NULL, '', '', '', 'container', $4)
                    ON CONFLICT (id) DO NOTHING
                    "#,
                    new.id.as_uuid(),
                    parent.user_id.as_uuid(),
                    new.hostname,
                    new.parent.as_uuid(),
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                lock_box_row(&mut tx, new.id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "box",
                        id: new.id.to_string(),
                    })?
            }
        };
        if child.kind != BoxKind::Container || child.parent_box_id != Some(new.parent) {
            return Err(StoreError::Constraint(box_not_a_child_of(
                new.id, new.parent,
            )));
        }
        let other = sqlx::query_scalar!(
            r#"
            SELECT name FROM target
             WHERE box_id = $1 AND id <> $2
             ORDER BY name COLLATE "C"
             LIMIT 1
            "#,
            new.id.as_uuid(),
            target.id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(other) = other {
            return Err(StoreError::Constraint(box_bound_to_other_target(
                new.id, &other,
            )));
        }
        if let Some(bound) = target.box_id.filter(|bound| *bound != new.id) {
            return Err(StoreError::Constraint(target_bound_elsewhere(
                &target.name,
                bound,
            )));
        }
        let target = if target.box_id == Some(new.id) {
            target
        } else {
            sqlx::query_as!(
                Target,
                r#"
                UPDATE target SET box_id = $2 WHERE id = $1
                RETURNING id          AS "id: TargetId",
                          name,
                          kind        AS "kind: TargetKind",
                          locator,
                          box_id      AS "box_id: BoxId",
                          probed_at,
                          probed_by_box_id AS "probed_by: BoxId",
                          probe_error,
                          image_digest,
                          retired_at,
                          created_at,
                          updated_at
                "#,
                target.id.as_uuid(),
                new.id.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-131 M1 T1 (P9): `attach_child_box`'s twin, one transaction. The target row is locked
    /// `FOR UPDATE` and the owner `FOR KEY SHARE` before their refusals; a stored id is refused
    /// before the insert, and the insert is `ON CONFLICT DO NOTHING`, so an id a racing writer
    /// inserted meanwhile is refused the same way. A refusal drops the transaction.
    pub(super) async fn bind_remote_box_impl(&self, new: NewRemoteBox) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Ssh {
            return Err(StoreError::Constraint(target_takes_no_machine(
                &target.name,
                target.kind,
            )));
        }
        let user_id = sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: UserId" FROM box WHERE id = $1 FOR KEY SHARE"#,
            new.owner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(user_id) = user_id else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        match target.box_id {
            Some(bound) if bound == new.id => {
                let child =
                    lock_box_row(&mut tx, bound)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "box",
                            id: bound.to_string(),
                        })?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        if lock_box_row(&mut tx, new.id).await?.is_some() {
            return Err(StoreError::Constraint(box_not_a_remote(new.id)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, $4, '', '', '', 'machine', NULL)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.id.as_uuid(),
            user_id.as_uuid(),
            new.hostname,
            new.os_family.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.id)));
        }
        let child = lock_box_row(&mut tx, new.id)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: new.id.to_string(),
            })?;
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET box_id = $2 WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-131 M3 T3 (P37): `bind_remote_box`'s twin, one transaction. The target row is locked
    /// `FOR UPDATE` and the owner `FOR KEY SHARE` before their refusals; stored ids are refused
    /// before the inserts, and both inserts are `ON CONFLICT DO NOTHING`, so an id a racing
    /// writer inserted meanwhile is refused the same way. A refusal drops the transaction.
    pub(super) async fn bind_remote_container_impl(
        &self,
        new: NewRemoteContainer,
    ) -> Result<AttachedBox> {
        for hostname in [&new.hostname, &new.container_hostname] {
            if hostname.trim().is_empty() {
                return Err(StoreError::Constraint(box_hostname_is_blank()));
            }
            if hostname.contains('\0') {
                return Err(StoreError::Constraint(has_nul("box.hostname")));
            }
        }
        if new.arch.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.arch")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::SshDocker {
            return Err(StoreError::Constraint(target_takes_no_remote_container(
                &target.name,
                target.kind,
            )));
        }
        let user_id = sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: UserId" FROM box WHERE id = $1 FOR KEY SHARE"#,
            new.owner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(user_id) = user_id else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        match target.box_id {
            Some(bound) if bound == new.container => {
                let child =
                    lock_box_row(&mut tx, bound)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "box",
                            id: bound.to_string(),
                        })?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        for id in [new.machine, new.container] {
            if lock_box_row(&mut tx, id).await?.is_some() {
                return Err(StoreError::Constraint(box_not_a_remote(id)));
            }
        }
        if new.machine == new.container {
            // Before the inserts, as `MemStore`: the second would meet `chk_box_parent_not_self`.
            return Err(StoreError::Constraint(box_not_a_remote(new.container)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, $4, '', $5, '', 'machine', NULL)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.machine.as_uuid(),
            user_id.as_uuid(),
            new.hostname,
            new.os_family.as_str(),
            new.arch,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.machine)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, NULL, '', '', '', 'container', $4)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.container.as_uuid(),
            user_id.as_uuid(),
            new.container_hostname,
            new.machine.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.container)));
        }
        let child =
            lock_box_row(&mut tx, new.container)
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "box",
                    id: new.container.to_string(),
                })?;
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET box_id = $2 WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            new.container.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-44 M1 T1 (P12): one transaction. The target row is locked `FOR UPDATE` before its
    /// refusals, which are decided in code before any write; a `Probed` then runs
    /// `write_box_probe`, the body `record_box_probe` shares, and writes `os_family` and `arch`
    /// on the bound box. A refusal, `write_box_probe`'s included, drops the transaction. The
    /// prober is read `FOR KEY SHARE` after `write_box_probe`, so its refusals come first
    /// (MOD-131 M1, P9). The target's `updated_at` moves through its `BEFORE UPDATE` trigger.
    pub(super) async fn record_target_probe_impl(&self, probe: &TargetProbe) -> Result<Target> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = Self::record_target_probe_on(&mut tx, probe).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(target)
    }

    /// MOD-47 M3 (D5): one enrolled worker's probe report in **one** transaction: the enrolled
    /// target's probe ([`Self::record_target_probe_on`], which writes the box probe and the OS
    /// columns), then each agent row ([`PgStore::upsert_agent_box_on`]). Every scope refusal is
    /// decided before the first write, as `MemStore` decides them; an unknown agent is the
    /// `agent_box` foreign key's `23503`, which drops the transaction.
    pub(in crate::pg) async fn apply_enrolled_probe_impl(
        &self,
        box_id: BoxId,
        report: &EnrolledProbeReport,
    ) -> Result<Target> {
        if report.probe.box_id != box_id {
            return Err(StoreError::Constraint(box_scope_mismatch(
                "the probe",
                report.probe.box_id,
                box_id,
            )));
        }
        if let Some(row) = report.agents.iter().find(|row| row.box_id != box_id) {
            return Err(StoreError::Constraint(box_scope_mismatch(
                "an agent row",
                row.box_id,
                box_id,
            )));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let Some(target) = Self::enrolled_target_id_of(&mut tx, box_id).await? else {
            return Err(StoreError::NotFound {
                entity: "target",
                id: format!("enrolled target of box {box_id}"),
            });
        };
        // A probe that lands after the worker's revoke would clear the revoked marker on the
        // target. The share lock on the live credential makes a concurrent revoke wait for this
        // transaction (its UPDATE conflicts), and one that already committed shows no row.
        let active = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM worker_credential WHERE box_id = $1 AND revoked_at IS NULL FOR SHARE",
        )
        .bind(box_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if active.is_none() {
            return Err(StoreError::Constraint(no_active_worker_credential(box_id)));
        }
        let probe = TargetProbe {
            target,
            at: report.probe.probed_at,
            by: box_id,
            outcome: TargetProbeOutcome::Probed {
                child: report.probe.clone(),
                os_family: report.os_family,
                arch: report.arch.clone(),
                image_digest: None,
            },
        };
        let written = Self::record_target_probe_on(&mut tx, &probe).await?;
        for row in &report.agents {
            Self::upsert_agent_box_on(&mut tx, row).await?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// The live `enrolled` target bound to `box_id` (MOD-47 M3, D6): of several, the first by name
    /// bytes, as `MemStore` picks it.
    pub(in crate::pg) async fn enrolled_target_id_of(
        conn: &mut PgConnection,
        box_id: BoxId,
    ) -> Result<Option<TargetId>> {
        let id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM target \
              WHERE kind = 'enrolled' AND box_id = $1 AND retired_at IS NULL \
              ORDER BY name COLLATE \"C\", id LIMIT 1",
        )
        .bind(box_id.as_uuid())
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        Ok(id.map(TargetId::from_uuid))
    }

    pub(in crate::pg) async fn record_target_probe_on(
        conn: &mut PgConnection,
        probe: &TargetProbe,
    ) -> Result<Target> {
        let target = lock_target(&mut *conn, probe.target).await?;
        if target.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_takes_no_probe(&target.name)));
        }
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        let Some(bound) = target.box_id else {
            return Err(StoreError::Constraint(target_not_bound(&target.name)));
        };
        let (error, digest) = match &probe.outcome {
            TargetProbeOutcome::Probed {
                child,
                os_family,
                arch,
                image_digest,
            } => {
                if child.box_id != bound {
                    return Err(StoreError::Constraint(probe_of_another_box(
                        &target.name,
                        child.box_id,
                        bound,
                    )));
                }
                if let Some(refusal) = probe_digest_refusal(&target, image_digest.as_deref()) {
                    return Err(StoreError::Constraint(refusal));
                }
                if arch.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("box.arch")));
                }
                write_box_probe(&mut *conn, child).await?;
                lock_prober(&mut *conn, probe.by).await?;
                sqlx::query!(
                    "UPDATE box SET os_family = $2, arch = $3 WHERE id = $1",
                    bound.as_uuid(),
                    os_family.as_str(),
                    arch,
                )
                .execute(&mut *conn)
                .await
                .map_err(map_sqlx)?;
                (None, image_digest.as_deref())
            }
            TargetProbeOutcome::Failed { error } => {
                if error.trim().is_empty() {
                    return Err(StoreError::Constraint(probe_error_is_blank(&target.name)));
                }
                if error.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("target.probe_error")));
                }
                lock_prober(&mut *conn, probe.by).await?;
                (Some(error.as_str()), target.image_digest.as_deref())
            }
        };
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target
               SET probed_at = $2, probe_error = $3, image_digest = $4, probed_by_box_id = $5
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            probe.at,
            error,
            digest,
            probe.by.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        Ok(target)
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-9 milestone 3 helpers (plan D75-D79, blueprint D89, D92).
// ------------------------------------------------------------------------------------------------

/// MOD-130 M1 T2 (P9): a race the in-code checks lost, in `MemStore`'s sentence: `target_pkey` is
/// the id, `uq_target_name` the name; anything else through [`map_sqlx`].
pub(super) fn target_write_refused(
    err: sqlx::Error,
    id: TargetId,
    name: Option<&str>,
) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("target_pkey") => {
            StoreError::Constraint(already_exists("target", id))
        }
        sqlx::Error::Database(db) if db.constraint() == Some("uq_target_name") => {
            StoreError::Constraint(target_name_taken(name.unwrap_or_default()))
        }
        _ => map_sqlx(err),
    }
}

/// The body of [`WriteStore::record_box_probe`] (MOD-7 D10) inside `conn`'s transaction, shared
/// with [`WriteStore::record_target_probe`] (MOD-44 M1, P12) so the two writers cannot drift: the
/// probe columns, then the whole `box_tool` set deleted and re-inserted. A refusal is an `Err`,
/// and the caller drops the transaction with it.
pub(super) async fn write_box_probe(conn: &mut PgConnection, probe: &BoxProbe) -> Result<()> {
    let updated = sqlx::query!(
        r#"
        UPDATE box
           SET os_version = $2, cpu = $3, ram_mb = $4, gpu_present = $5, gpu_vendor = $6,
               probed_tags = $7, htui_version = $8, last_probed_at = $9, probe_spec_digest = $10
         WHERE id = $1
        RETURNING id AS "id!: BoxId"
        "#,
        probe.box_id.as_uuid(),
        probe.os_version,
        probe.cpu,
        probe.ram_mb,
        probe.gpu_present,
        probe.gpu_vendor.as_deref(),
        &probe.probed_tags,
        probe.htui_version,
        probe.probed_at,
        probe.spec_digest,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if updated.is_none() {
        return Err(StoreError::NotFound {
            entity: "box",
            id: probe.box_id.to_string(),
        });
    }

    sqlx::query!(
        "DELETE FROM box_tool WHERE box_id = $1",
        probe.box_id.as_uuid()
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    let names: Vec<String> = probe.tools.iter().map(|tool| tool.name.clone()).collect();
    let versions: Vec<String> = probe
        .tools
        .iter()
        .map(|tool| tool.version.clone())
        .collect();
    let paths: Vec<String> = probe.tools.iter().map(|tool| tool.path.clone()).collect();
    sqlx::query!(
        r#"
        INSERT INTO box_tool (box_id, name, version, path, probed_at)
        SELECT $1, t.name, t.version, t.path, $5
          FROM UNNEST($2::text[], $3::text[], $4::text[]) AS t(name, version, path)
        "#,
        probe.box_id.as_uuid(),
        &names,
        &versions,
        &paths,
        probe.probed_at,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-130 M1 T2 (blueprint B7): the target row locked `FOR UPDATE` for the rest of `conn`'s
/// transaction, or `NotFound`.
pub(super) async fn lock_target(conn: &mut PgConnection, id: TargetId) -> Result<Target> {
    sqlx::query_as!(
        Target,
        r#"
            SELECT id          AS "id: TargetId",
                   name,
                   kind        AS "kind: TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             WHERE id = $1
               FOR UPDATE
            "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "target",
        id: id.to_string(),
    })
}

/// MOD-131 M1 (P9): the name of the target that makes `box_id` a remote box, when one does: an
/// `ssh` target bound to it, or an `ssh_docker` target bound to one of its containers (M3, P37);
/// of several, the first by name bytes.
pub(super) async fn remote_target_of(
    conn: &mut PgConnection,
    box_id: BoxId,
) -> Result<Option<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT t.name FROM target t
          LEFT JOIN box c ON c.id = t.box_id
         WHERE (t.kind = 'ssh' AND t.box_id = $1)
            OR (t.kind = 'ssh_docker' AND c.parent_box_id = $1)
         ORDER BY t.name COLLATE "C"
         LIMIT 1
        "#,
        box_id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-131 M1 (P9): a target probe's `by` read `FOR KEY SHARE` for the rest of `conn`'s
/// transaction, or `references_no_row("target.probed_by_box_id")`.
pub(super) async fn lock_prober(conn: &mut PgConnection, by: BoxId) -> Result<()> {
    let known = sqlx::query_scalar!(
        "SELECT id FROM box WHERE id = $1 FOR KEY SHARE",
        by.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    match known {
        Some(_) => Ok(()),
        None => Err(StoreError::Constraint(references_no_row(
            "target.probed_by_box_id",
            by,
            "box",
        ))),
    }
}

/// MOD-43 M1 (P2): the `local` target bound to `box_id`, if there is one.
pub(super) async fn bound_local_target(
    conn: &mut PgConnection,
    box_id: BoxId,
) -> Result<Option<Target>> {
    sqlx::query_as!(
        Target,
        r#"
            SELECT id          AS "id: TargetId",
                   name,
                   kind        AS "kind: TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             WHERE kind = 'local' AND box_id = $1
            "#,
        box_id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-130 M1 T2 (blueprint B7): a whole `box` row locked `FOR UPDATE` for the rest of `conn`'s
/// transaction, if there is one.
pub(super) async fn lock_box_row(conn: &mut PgConnection, id: BoxId) -> Result<Option<BoxRow>> {
    sqlx::query_as!(
        BoxRow,
        r#"
        SELECT id             AS "id: BoxId",
               user_id        AS "user_id: UserId",
               hostname,
               os_family      AS "os_family: htui_core::model::OsFamily",
               os_version, arch, cpu, ram_mb, gpu_present, gpu_vendor, htui_version,
               probed_tags, declared_tags, quirks, settings,
               registered_at, last_seen_at, last_probed_at, updated_at, edit_version,
               kind           AS "kind: BoxKind",
               parent_box_id  AS "parent_box_id: BoxId"
          FROM box WHERE id = $1
           FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-130 M1 T4 (blueprint B3, B7): a target named as a level's value, read `FOR SHARE` for the
/// rest of `conn`'s transaction, so a concurrent retire or delete waits for the level's write and
/// then sees it; a setter that waited behind a retire sees `retired_at`, and one behind a delete
/// sees no row. No row is `references_no_row(column)`, a retired one [`target_retired`].
pub(super) async fn share_level_target(
    conn: &mut PgConnection,
    column: &str,
    target: Option<TargetId>,
) -> Result<()> {
    let Some(id) = target else {
        return Ok(());
    };
    let row = sqlx::query!(
        "SELECT name, retired_at FROM target WHERE id = $1 FOR SHARE",
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    match row {
        None => Err(StoreError::Constraint(references_no_row(
            column, id, "target",
        ))),
        Some(row) if row.retired_at.is_some() => {
            Err(StoreError::Constraint(target_retired(&row.name)))
        }
        Some(_) => Ok(()),
    }
}

/// MOD-130 M1 T4 (blueprint B11): the Settings default row, parsed, on any executor. The
/// statement is `box_probe_spec`'s byte for byte, so it reuses that offline entry.
pub(super) async fn default_target_on<'e, E: PgExecutor<'e>>(
    executor: E,
) -> Result<Option<DefaultTarget>> {
    let row = sqlx::query!(
        "SELECT value, updated_at FROM app_setting WHERE key = $1",
        DEFAULT_TARGET_KEY,
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)?;
    row.map(|row| DefaultTarget::parse(&row.value, row.updated_at))
        .transpose()
}

/// MOD-130 M1 T4 (D14, blueprint B5): the P9 labels of every level and the Settings default
/// naming `id`, read in `conn`'s transaction after the target row's lock.
pub(super) async fn target_users(conn: &mut PgConnection, id: TargetId) -> Result<Vec<String>> {
    let rows = sqlx::query!(
        r#"
        SELECT 'project' AS "kind!", p.slug AS "name!", NULL::text AS "project?",
               NULL::text AS "workspace?"
          FROM project p WHERE p.target_id = $1
        UNION ALL
        SELECT 'workflow', g.name, gp.slug, w.slug
          FROM step_graph g
          LEFT JOIN project gp ON gp.id = g.project_id
          LEFT JOIN workspace w ON w.id = g.workspace_id
         WHERE g.target_id = $1
        UNION ALL
        SELECT 'item', i.key, ip.slug, NULL
          FROM item i JOIN project ip ON ip.id = i.project_id
         WHERE i.target_id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let mut users: Vec<String> = rows
        .into_iter()
        .map(|row| match row.kind.as_str() {
            "project" => target_user_project(&row.name),
            "workflow" => {
                target_user_graph(&row.name, row.project.as_deref(), row.workspace.as_deref())
            }
            _ => target_user_item(&row.name, row.project.as_deref().unwrap_or_default()),
        })
        .collect();
    if default_target_on(&mut *conn)
        .await?
        .is_some_and(|default| default.target == id)
    {
        users.push(TARGET_USER_DEFAULT.to_owned());
    }
    Ok(users)
}

/// MOD-130 M1 T4: the refusals `retire_target` and `delete_target` share, with the target row
/// locked `FOR UPDATE` first (blueprint B7): unknown, local, in use.
pub(super) async fn lock_free_target(conn: &mut PgConnection, id: TargetId) -> Result<Target> {
    let current = lock_target(&mut *conn, id).await?;
    if current.kind == TargetKind::Local {
        return Err(StoreError::Constraint(target_built_in()));
    }
    let users = target_users(&mut *conn, id).await?;
    if !users.is_empty() {
        return Err(StoreError::Constraint(target_in_use(&current.name, &users)));
    }
    Ok(current)
}

/// MOD-130 M1 T2: whether a target other than `except` holds `name`.
pub(super) async fn target_name_held(
    conn: &mut PgConnection,
    name: &str,
    except: Option<TargetId>,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
        SELECT EXISTS (SELECT 1 FROM target WHERE name = $1 AND id IS DISTINCT FROM $2) AS "held!"
        "#,
        name,
        except.map(TargetId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}
