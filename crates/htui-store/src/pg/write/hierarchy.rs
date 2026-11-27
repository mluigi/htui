//! Workspaces, projects, repos and item kinds, and the reach counts their deletes take: `impl
//! WriteStore for PgStore` bodies and helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // ---- MOD-15 milestone 1: the hierarchy (plan D1-D12) ---------------------------------------
    //
    // Twenty-one writers, `delete_reach`, and the nine readers of D1 - whose statements live in
    // `pg/read.rs` beside the other reads, because one trait has one `impl` block but a reader
    // belongs with readers. Every edit is `WHERE id = $1 AND updated_at = $2`; **no statement below
    // sets `updated_at`**, because `0001_init.sql`'s `BEFORE UPDATE` trigger owns it and the cache
    // cursor of §4.4 rides on what that trigger writes. `RETURNING` therefore sees the token the
    // caller must present next, without a second read.

    // workspace

    /// One transaction: the workspace's `INSERT ... RETURNING` (the row comes back with the
    /// server's `now()`, not the caller's), then its scope row (`@<slug>`, the `WS` seed) (MOD-147
    /// D7), so a refused create writes neither.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `slug` is taken (`23505`) or `created_by` names no
    /// `app_user` row (`23503`, which is what the nil UUID does).
    pub(super) async fn create_workspace_impl(&self, new: NewWorkspace) -> Result<Workspace> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query_as!(
            Workspace,
            r#"
            INSERT INTO workspace (id, slug, name, description, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id         AS "id: WorkspaceId",
                      slug,
                      name,
                      description,
                      created_by AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.slug,
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // MOD-147 D7: the scope row and its seed in the workspace's own transaction.
        insert_scope_row(&mut tx, row.id, &row.slug, &row.name, row.created_by).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// The compare-and-set of D3 with `COALESCE` patch semantics, exactly as
    /// [`update_item`](PgStore::update_item) has them.
    ///
    /// A slug collision is the database's (`23505`) and arrives as [`StoreError::Constraint`]; a
    /// spent token matches no row and never reaches the unique index, so a stale edit into a taken
    /// slug answers `Stale` rather than `Constraint` — the same order of judgements `MemStore`
    /// makes.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `slug`
    /// collision.
    pub(super) async fn update_workspace_impl(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>> {
        let renames = patch.slug.is_some() || patch.name.is_some();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let updated = sqlx::query_as!(
            Workspace,
            r#"
            UPDATE workspace SET
                slug        = COALESCE($3, slug),
                name        = COALESCE($4, name),
                description = COALESCE($5, description)
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: WorkspaceId",
                      slug,
                      name,
                      description,
                      created_by AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.slug,
            patch.name,
            patch.description,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => {
                // MOD-147 D7: a slug or name edit renames the scope row in the same transaction.
                // R1 L3: a workspace with no scope row (one the bootstrap has not reached yet, or
                // a row removed by hand) gets it here instead, under the new slug and name, so a
                // rename never leaves the workspace without one.
                if renames {
                    let renamed = sqlx::query!(
                        "UPDATE project SET slug = $2, name = $3 WHERE owner_workspace_id = $1",
                        id.as_uuid(),
                        seed::scope_row_slug(&row.slug),
                        row.name,
                    )
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
                    if renamed.rows_affected() == 0 {
                        insert_scope_row(&mut tx, row.id, &row.slug, &row.name, row.created_by)
                            .await?;
                    }
                }
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                drop(tx);
                cas_miss(self.workspace_row(id).await?, "workspace", id)
            }
        }
    }

    /// One workspace by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn workspace_impl(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        self.workspace_row(id).await
    }

    // workspace links and box paths

    /// `ON CONFLICT (workspace_id, project_id) DO UPDATE SET position`: the table's primary key is
    /// the identity, so a second call repositions rather than inserting a second row. No CAS —
    /// `workspace_project` is not in the trigger loop and has no `updated_at` to compare (D3).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    pub(super) async fn upsert_workspace_project_impl(
        &self,
        link: &WorkspaceProject,
    ) -> Result<()> {
        // MOD-147 D4: a scope row joins no workspace. Race-free as a pre-read: a row's
        // `owner_workspace_id` is never updated.
        let scope = sqlx::query_scalar!(
            "SELECT slug FROM project WHERE id = $1 AND owner_workspace_id IS NOT NULL",
            link.project_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if let Some(slug) = scope {
            return Err(StoreError::Constraint(scope_row_joins_no_workspace(&slug)));
        }
        sqlx::query!(
            "INSERT INTO workspace_project (workspace_id, project_id, position) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (workspace_id, project_id) DO UPDATE SET position = EXCLUDED.position",
            link.workspace_id.as_uuid(),
            link.project_id.as_uuid(),
            link.position,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// Removes one link. The project survives it: the cascade runs from `project` to
    /// `workspace_project`, never the other way (`0001_init.sql:162`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when no such link exists.
    pub(super) async fn remove_workspace_project_impl(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()> {
        let removed = sqlx::query!(
            "DELETE FROM workspace_project WHERE workspace_id = $1 AND project_id = $2",
            workspace.as_uuid(),
            project.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if removed == 0 {
            return Err(StoreError::NotFound {
                entity: "workspace_project",
                id: format!("{workspace}/{project}"),
            });
        }
        Ok(())
    }

    /// One row per `(workspace_id, box_id)`, replaced in place (`R-BOX-4`). `updated_at` is in
    /// neither list: the insert takes the column default and the `DO UPDATE` leaves it to the
    /// trigger.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    pub(super) async fn upsert_workspace_box_path_impl(
        &self,
        path: &WorkspaceBoxPath,
    ) -> Result<()> {
        sqlx::query!(
            "INSERT INTO workspace_box_path (workspace_id, box_id, folder_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (workspace_id, box_id) DO UPDATE SET folder_path = EXCLUDED.folder_path",
            path.workspace_id.as_uuid(),
            path.box_id.as_uuid(),
            path.folder_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    // project

    /// The project row and, in the same transaction, the forty-nine rows `seed_project` gives
    /// every project: five default graphs, their fifteen phases and fourteen default edges
    /// (MOD-137 D9), five kinds and the ten
    /// `DEFAULT_TEMPLATES` at version 1 (M1 D9, M2 D4). `settings` takes the column default `{}`
    /// and the two secret columns are MOD-10's.
    ///
    /// The explicit transaction is what makes "a project that fails to seed never existed" true
    /// rather than aspirational; `item_key_counter` is not among the rows, because
    /// [`mint_item`](WriteStore::mint_item) creates that one on first use (M2 D5).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `slug` is taken (`23505`) or `created_by` names no
    /// `app_user` row (`23503`) — both on the first statement, before any seed row.
    pub(super) async fn create_project_impl(&self, new: NewProject) -> Result<Project> {
        // MOD-147 D3: `@` is a scope row's, judged before anything is written.
        if let Some(refusal) = project_slug_refusal(&new.slug) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let created = sqlx::query_as!(
            Project,
            r#"
            INSERT INTO project (id, slug, name, description, created_by)
            VALUES ($1, $2, $3, $4, $5)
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
            new.id.as_uuid(),
            new.slug,
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        seed_project(&mut tx, created.id, created.created_by, &seed::KINDS).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// The compare-and-set of D3 over the three text columns. `settings` is **not** in the `SET`
    /// list: the key-level merge of [`set_setting`](WriteStore::set_setting) is that column's one
    /// writer, so an edit of the name cannot silently drop MOD-4's or MOD-12's keys (D8).
    /// `secret` writes both secret columns in this statement (MOD-10 M4 D7).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `slug`
    /// collision.
    pub(super) async fn update_project_impl(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>> {
        // MOD-147 D3: a `@` slug is refused before anything is read, as on create.
        if let Some(refusal) = patch.slug.as_deref().and_then(project_slug_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-147 D3 (R1 L7): a slug patch on a scope row answers `MemStore`'s sentence, so the
        // row is read first. It is matched on the caller's token, so a stale edit still answers
        // `Stale` (MemStore's order); `chk_project_scope_slug` (`23514`) stays the backstop.
        if patch.slug.is_some() {
            let scope = sqlx::query_scalar!(
                "SELECT slug FROM project \
                  WHERE id = $1 AND updated_at = $2 AND owner_workspace_id IS NOT NULL",
                id.as_uuid(),
                expected,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;
            if let Some(slug) = scope {
                return Err(StoreError::Constraint(scope_row_slug_is_fixed(&slug)));
            }
        }
        let (secret_set, secret_provider, secret_scope) = match &patch.secret {
            None => (false, None, None),
            Some(None) => (true, None, None),
            Some(Some(scope)) => (
                true,
                Some(htui_core::secret::INFISICAL),
                Some(scope.to_column()),
            ),
        };
        let updated = sqlx::query_as!(
            Project,
            r#"
            UPDATE project SET
                slug            = COALESCE($3, slug),
                name            = COALESCE($4, name),
                description     = COALESCE($5, description),
                secret_provider = CASE WHEN $6 THEN $7 ELSE secret_provider END,
                secret_scope    = CASE WHEN $6 THEN $8 ELSE secret_scope END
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
            id.as_uuid(),
            expected,
            patch.slug,
            patch.name,
            patch.description,
            secret_set,
            secret_provider,
            secret_scope,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.project(id).await?, "project", id),
        }
    }

    // repo and repo box paths

    /// `is_primary: true` is honoured rather than refused: the project's current primary is cleared
    /// in the **same transaction**, so `uq_repo_primary` (`0001_init.sql:196`) is never violated,
    /// not even momentarily — the partial unique index is checked per statement and would refuse a
    /// second primary outright (D10).
    ///
    /// A failed insert drops `tx` unsent, so the demotion is rolled back with it: a create that
    /// collides on `(project_id, name)` leaves the old primary primary.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `(project_id, name)` is taken (`23505`) or `project_id`
    /// names no row (`23503`).
    pub(super) async fn create_repo_impl(&self, new: NewRepo) -> Result<Repo> {
        if let Some(refusal) = new_repo_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        lock_repo_project(&mut tx, new.project_id).await?;

        // MOD-106 P4: the project's first live repo is primary whatever the flag says.
        let live = sqlx::query_scalar!(
            r#"SELECT count(*) AS "live!" FROM repo WHERE project_id = $1 AND archived_at IS NULL"#,
            new.project_id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let is_primary = new.is_primary || live == 0;

        if is_primary {
            sqlx::query!(
                "UPDATE repo SET is_primary = false WHERE project_id = $1 AND is_primary",
                new.project_id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let created = sqlx::query_as!(
            Repo,
            r#"
            INSERT INTO repo (id, project_id, name, remote_url, default_branch, is_primary, vcs)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.name,
            new.remote_url,
            new.default_branch,
            is_primary,
            new.vcs.as_str(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// The compare-and-set of D3, with [`create_repo`](WriteStore::create_repo)'s demotion in front
    /// of it when the patch promotes this row.
    ///
    /// The demotion runs **before** the row update because the unique index would refuse two
    /// primaries within one statement; it is rolled back with the transaction when the token turns
    /// out to be spent, so a stale promotion demotes nobody. `remote_url` needs two parameters for
    /// the reason [`update_item`](PgStore::update_item)'s `step_graph_id` does: it is a
    /// double-[`Option`] and `None` ("leave it") and `Some(None)` ("clear it") would both arrive as
    /// SQL `NULL`. `integrate` (MOD-133 D2) is the same double-[`Option`] and takes two more.
    ///
    /// The demoted row's own `updated_at` advances, because its column changed and the trigger
    /// fires per row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `name`
    /// collision.
    pub(super) async fn update_repo_impl(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = locked_repo(&mut tx, id).await?;
        if !token_holds(current.updated_at, expected) {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = repo_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }

        if patch.is_primary == Some(true) {
            sqlx::query!(
                "UPDATE repo SET is_primary = false \
                  WHERE project_id = (SELECT project_id FROM repo WHERE id = $1) \
                    AND id <> $1 \
                    AND is_primary",
                id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let updated = sqlx::query_as!(
            Repo,
            r#"
            UPDATE repo SET
                name           = COALESCE($3, name),
                remote_url     = CASE WHEN $4 THEN $5 ELSE remote_url END,
                default_branch = COALESCE($6, default_branch),
                is_primary     = COALESCE($7, is_primary),
                integrate      = CASE WHEN $8 THEN $9 ELSE integrate END
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.remote_url.is_some(),
            patch.remote_url.flatten(),
            patch.default_branch,
            patch.is_primary,
            patch.integrate.is_some(),
            patch.integrate.flatten() as Option<IntegrateMode>,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => {
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                // The demotion, if there was one, goes back with the transaction: a spent token
                // must leave the project's primary exactly as it found it.
                tx.rollback().await.map_err(map_sqlx)?;
                cas_miss(self.repo_row(id).await?, "repo", id)
            }
        }
    }

    /// A project's repos ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn repos_impl(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.repo_rows(project).await
    }

    /// MOD-106 P4: one transaction, the project locked first and the row `FOR UPDATE`
    /// (`locked_repo`); the token, the archived row, the successor and the live-run count are
    /// read under those locks, then the row is archived and, when it was the primary, the
    /// successor promoted, in that order (`uq_repo_primary` is immediate). `trg_repo_one_primary`
    /// checks the result at `COMMIT`.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::archive_repo`].
    pub(super) async fn archive_repo_impl(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = locked_repo(&mut tx, id).await?;
        if !token_holds(current.updated_at, expected) {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if !current.is_live() {
            return Err(StoreError::Constraint(repo_archived(&current.name)));
        }
        if let Some(next) = successor {
            let live = next != id
                && sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM repo
                                       WHERE id = $1 AND project_id = $2
                                         AND archived_at IS NULL) AS "live!""#,
                    next.as_uuid(),
                    current.project_id.as_uuid(),
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            if !live {
                return Err(StoreError::Constraint(successor_not_live(next)));
            }
        }
        // C14, C15: the `RunStatus::is_active` set.
        let holders = sqlx::query_scalar!(
            r#"SELECT count(*) AS "holders!" FROM run
                WHERE project_id = $1 AND $2 = ANY(repo_scope)
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')"#,
            current.project_id.as_uuid(),
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if holders > 0 {
            return Err(StoreError::Constraint(repo_in_use(
                &current.name,
                holders.unsigned_abs(),
            )));
        }

        let archived = sqlx::query_as!(
            Repo,
            r#"
            UPDATE repo SET is_primary = false, archived_at = now()
             WHERE id = $1
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        if current.is_primary {
            let heir = match successor {
                Some(next) => Some(next.as_uuid()),
                None => sqlx::query_scalar!(
                    "SELECT id FROM repo \
                      WHERE project_id = $1 AND archived_at IS NULL AND id <> $2 \
                      ORDER BY created_at, id LIMIT 1",
                    current.project_id.as_uuid(),
                    id.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?,
            };
            if let Some(heir) = heir {
                sqlx::query!("UPDATE repo SET is_primary = true WHERE id = $1", heir)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            }
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(archived))
    }

    /// MOD-106: every repo of the project, archived ones included.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn repos_with_archived_impl(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.repo_rows_with_archived(project).await
    }

    /// One row per `(repo_id, box_id)`, replaced in place (`R-BOX-4`), as
    /// [`upsert_workspace_box_path`](WriteStore::upsert_workspace_box_path).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    pub(super) async fn upsert_repo_box_path_impl(&self, path: &RepoBoxPath) -> Result<()> {
        sqlx::query!(
            "INSERT INTO repo_box_path (repo_id, box_id, local_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, box_id) DO UPDATE SET local_path = EXCLUDED.local_path",
            path.repo_id.as_uuid(),
            path.box_id.as_uuid(),
            path.local_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// One row per `(repo_id, box_id)`, inserted only where none exists (MOD-7 milestone 4, D104).
    /// The conflict clause decides it atomically, so a concurrent manual upsert either lands first
    /// (this answers `false`) or replaces what this wrote.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`). A row that already holds
    /// the pair implies both ids exist, so a conflict never hides a foreign-key refusal.
    pub(super) async fn infer_repo_box_path_impl(&self, path: &RepoBoxPath) -> Result<bool> {
        let done = sqlx::query!(
            "INSERT INTO repo_box_path (repo_id, box_id, local_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, box_id) DO NOTHING",
            path.repo_id.as_uuid(),
            path.box_id.as_uuid(),
            path.local_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// Every box's checkout path for a repo, ordered by `box_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn repo_box_paths_impl(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        self.repo_box_path_rows(repo).await
    }

    // item_kind

    /// The prefix rule in Rust, the graph rule folded into the statement, and the two uniqueness
    /// rules left to the database (D11).
    ///
    /// [`ItemKind::prefix_is_valid`] runs first so the refusal is the sentence `MemStore` uses
    /// rather than `23514` and a constraint name; the `WHERE EXISTS` is the shape
    /// [`mint_item`](PgStore::mint_item)'s kind guard has, because `item_kind.default_graph_id`
    /// references `step_graph(id)` alone (`0001_init.sql:288`) and nothing below the seam checks
    /// that the graph is one the kind's project may use (MOD-138 D12: its own, a workspace's that
    /// holds it, or the library's; MOD-147 D7: for a scope row, its own workspace's). MOD-147 D5
    /// adds a second conjunct: a scope row's kind may not take a prefix a kind of a current member
    /// project uses. Zero rows out is therefore exactly "a guard fired", and follow-up reads name
    /// which one, in `MemStore`'s order.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a bad prefix, an unknown project, a member's prefix on a
    /// scope row ([`workspace_prefix_taken`]), a graph the project may not use, or a taken
    /// `(project_id, prefix)` / `(project_id, name)` (`23505`).
    pub(super) async fn create_item_kind_impl(&self, new: NewItemKind) -> Result<ItemKind> {
        if !ItemKind::prefix_is_valid(&new.prefix) {
            return Err(StoreError::Constraint(invalid_prefix(&new.prefix)));
        }

        let created = sqlx::query_as!(
            ItemKind,
            r#"
            INSERT INTO item_kind (id, project_id, prefix, name, description, default_graph_id,
                                   position)
            SELECT $1, $2, $3, $4, $5, $6, $7
             WHERE EXISTS (SELECT 1 FROM step_graph g
                            WHERE g.id = $6
                              AND (g.project_id = $2
                                   OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                                   OR g.workspace_id IN (SELECT wp.workspace_id
                                                           FROM workspace_project wp
                                                          WHERE wp.project_id = $2)
                                   OR g.workspace_id = (SELECT p.owner_workspace_id
                                                          FROM project p WHERE p.id = $2)))
               AND NOT EXISTS (SELECT 1
                                 FROM project sr
                                 JOIN workspace_project wp
                                   ON wp.workspace_id = sr.owner_workspace_id
                                 JOIN item_kind mk ON mk.project_id = wp.project_id
                                WHERE sr.id = $2 AND mk.prefix = $3)
            RETURNING id               AS "id: ItemKindId",
                      project_id       AS "project_id: ProjectId",
                      prefix,
                      name,
                      description,
                      default_graph_id AS "default_graph_id: StepGraphId",
                      position,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.prefix,
            new.name,
            new.description,
            new.default_graph_id.as_uuid(),
            new.position,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match created {
            Some(row) => Ok(row),
            None => Err(self
                .kind_guard_refusal(new.project_id, new.default_graph_id, &new.prefix)
                .await),
        }
    }

    /// The compare-and-set of D3 with [`create_item_kind`](WriteStore::create_item_kind)'s three
    /// rules re-applied to the patched values, and MOD-147 D5's member-prefix rule when the patch
    /// moves a scope row's kind to another prefix.
    ///
    /// Renaming the prefix touches no `item` and no `item_key_counter`: `item.key` is generated
    /// from the columns copied at mint time (`0001_init.sql:317`) and the counter is keyed by
    /// `(project, prefix)`, so old keys keep their text and the next mint under the kind starts the
    /// new prefix at 1 (PRD D12).
    ///
    /// The graph guard checks `default_graph_id` against the usable-graphs rule only when the patch
    /// changes it (A7), as an item's graph is: a kind keeps a workspace graph its project has left.
    ///
    /// Zero rows means one of four things, split by follow-up reads the way
    /// [`update_item`](PgStore::update_item) splits its own: no such row, a spent token, the
    /// member-prefix guard or the graph guard — which can only have fired if the token still
    /// matches.
    ///
    /// The prefix rule is checked **behind** the compare-and-set, which is `MemStore`'s order and
    /// the order a `(project, prefix)` collision already has here: a spent token answers `Stale`
    /// whether or not the input was also bad, so the two stores cannot disagree about which refusal
    /// a caller sees (review M2). The bad-input path is the only one that pays for the extra read,
    /// because the statement below cannot be sent with a prefix the column's `CHECK` would refuse
    /// with its own wording.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] as for create.
    pub(super) async fn update_item_kind_impl(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>> {
        if let Some(prefix) = &patch.prefix
            && !ItemKind::prefix_is_valid(prefix)
        {
            let Some(current) = self.item_kind(id).await? else {
                return Err(StoreError::NotFound {
                    entity: "item_kind",
                    id: id.to_string(),
                });
            };
            if current.updated_at != expected {
                return Ok(CasOutcome::Stale(current));
            }
            return Err(StoreError::Constraint(invalid_prefix(prefix)));
        }

        let updated = sqlx::query_as!(
            ItemKind,
            r#"
            UPDATE item_kind SET
                prefix           = COALESCE($3, prefix),
                name             = COALESCE($4, name),
                description      = COALESCE($5, description),
                default_graph_id = COALESCE($6, default_graph_id),
                position         = COALESCE($7, position)
             WHERE id = $1
               AND updated_at = $2
               AND ($6::uuid IS NULL
                    OR $6 = item_kind.default_graph_id
                    OR EXISTS (SELECT 1 FROM step_graph g
                                WHERE g.id = $6
                                  AND (g.project_id = item_kind.project_id
                                       OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                                       OR g.workspace_id IN (SELECT wp.workspace_id
                                                               FROM workspace_project wp
                                                              WHERE wp.project_id
                                                                    = item_kind.project_id)
                                       OR g.workspace_id
                                          = (SELECT p.owner_workspace_id FROM project p
                                              WHERE p.id = item_kind.project_id))))
               AND ($3::text IS NULL
                    OR $3 = item_kind.prefix
                    OR NOT EXISTS (SELECT 1
                                     FROM project sr
                                     JOIN workspace_project wp
                                       ON wp.workspace_id = sr.owner_workspace_id
                                     JOIN item_kind mk ON mk.project_id = wp.project_id
                                    WHERE sr.id = item_kind.project_id AND mk.prefix = $3))
            RETURNING id               AS "id: ItemKindId",
                      project_id       AS "project_id: ProjectId",
                      prefix,
                      name,
                      description,
                      default_graph_id AS "default_graph_id: StepGraphId",
                      position,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.prefix,
            patch.name,
            patch.description,
            patch.default_graph_id.map(StepGraphId::as_uuid),
            patch.position,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(row) = updated {
            return Ok(CasOutcome::Applied(row));
        }

        let Some(current) = self.item_kind(id).await? else {
            return Err(StoreError::NotFound {
                entity: "item_kind",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // The compare-and-set matched, so one of the two other conjuncts of the `WHERE` refused the
        // row: MOD-147 D5's member-prefix guard (a scope row's kind moving to a prefix a member's
        // kind uses; checked first, `MemStore`'s order) or the graph guard. The project exists
        // because the row does. The graph guard only refuses a graph the patch changes (A7), so
        // the patch names it. No lock is held against a concurrent member kind (D5).
        if let Some(prefix) = patch.prefix.as_deref().filter(|p| *p != current.prefix)
            && let Some(member) = self
                .workspace_prefix_holder(current.project_id, prefix)
                .await?
        {
            return Err(StoreError::Constraint(workspace_prefix_taken(
                prefix, &member,
            )));
        }
        let graph = patch.default_graph_id.unwrap_or(current.default_graph_id);
        Err(StoreError::Constraint(graph_not_usable(
            graph,
            current.project_id,
        )))
    }

    /// A project's kinds ordered by `position`, then `prefix` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn item_kinds_impl(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        self.item_kind_rows(project).await
    }

    /// Locks the kind, then deletes it under a guard the lock makes authoritative (D6).
    ///
    /// The `item.kind_id` foreign key has no cascade (`0001_init.sql:313`) and would refuse the
    /// delete on its own — with a constraint name where PRD D6 asks for "names what holds it", so
    /// the guard has to be the seam's and [`item_kind_is_held`] is the sentence both stores use.
    ///
    /// It used to be a `count(*)` and then a `DELETE`, two autocommit round trips: an item minted
    /// between them was invisible to the count and present by the time the foreign key was checked,
    /// so the caller got a raw `23503` where the sentence was promised (review L2). Folding the
    /// guard into the `DELETE`'s own `WHERE` is most of the answer but not all of it — at
    /// `READ COMMITTED` a statement has **one** snapshot, taken before it blocks, and waiting on a
    /// row lock does not re-evaluate a `NOT EXISTS` the way it re-evaluates a compare-and-set's
    /// `updated_at = $2`, because the racing mint only *locks* the kind row and never updates it.
    /// So the `SELECT ... FOR UPDATE` comes first: `INSERT INTO item` takes `FOR KEY SHARE` on the
    /// kind it names, which that lock conflicts with, so from there no mint under this kind can
    /// commit and one already in flight is waited for and then **seen** by the next statement's
    /// snapshot. Only then is the guarded delete authoritative.
    ///
    /// `item_key_counter` is keyed by prefix, not by kind, and is never touched: a kind that comes
    /// back under the same prefix must not re-mint keys the project has already issued (§4.1).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] while items reference it; [`StoreError::NotFound`] for an
    /// unknown id.
    pub(super) async fn delete_item_kind_impl(&self, id: ItemKindId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(prefix) = sqlx::query_scalar!(
            "SELECT prefix FROM item_kind WHERE id = $1 FOR UPDATE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "item_kind",
                id: id.to_string(),
            });
        };

        let removed = sqlx::query_scalar!(
            r#"
            DELETE FROM item_kind
             WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM item WHERE kind_id = $1)
            RETURNING prefix
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        if removed.is_none() {
            // The row is there — it was just locked — so zero rows means the guard fired, and the
            // count is read only to put the number in the sentence.
            let items = sqlx::query_scalar!(
                r#"SELECT count(*) AS "items!" FROM item WHERE kind_id = $1"#,
                id.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(item_kind_is_held(
                &prefix,
                rows(items),
            )));
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    // deletes (D4)

    /// What a delete would remove, counted without removing (PRD D13).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn delete_reach_impl(
        &self,
        target: DeleteTarget,
    ) -> Result<Option<DeleteReach>> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        match target {
            DeleteTarget::Workspace(id) => workspace_reach(&mut conn, id).await,
            DeleteTarget::Project(id) => project_reach(&mut conn, id).await,
        }
    }

    /// Counts inside the transaction, then lets the cascade do the deleting
    /// (`0001_init.sql:162,174`). Member projects survive it; the workspace's scope row and all it
    /// owns go with it, counted (MOD-147 A1), and a live run of the scope row refuses the delete.
    ///
    /// Up to `DELETE_ATTEMPTS` tries, because the transaction runs at `REPEATABLE READ` and a row
    /// the cascade would take (a link, a box path, or anything of the scope row's) committed under
    /// it raises `40001` rather than slipping past the count (review M1). Both are named rather
    /// than linked because they are private and this doc comment is public
    /// (`rustdoc::private_intra_doc_links`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] when every attempt
    /// lost the race, in which case nothing was deleted, or (MOD-138 A3) while a kind or an item
    /// names one of the workspace's graphs, or with [`workspace_has_live_run`] (MOD-147 A1) while
    /// a run of its scope row is live (queued, running, awaiting_approval or stopped), or with
    /// [`workspace_has_stopped_run`] (MOD-125 M2 D9) while a run of a member project that
    /// recorded the workspace is `stopped` (or `running` under its stop, DV-2); all are checked
    /// in the same transaction before the delete.
    pub(super) async fn delete_workspace_impl(&self, id: WorkspaceId) -> Result<DeleteReach> {
        for _ in 0..DELETE_ATTEMPTS {
            if let Some(reach) = self.delete_workspace_once(id).await? {
                return Ok(reach);
            }
        }
        Err(StoreError::Constraint(concurrent_write(
            "workspace",
            id,
            "rows the cascade would take",
        )))
    }

    /// One `DELETE FROM project` and twenty tables of `ON DELETE CASCADE` behind it (PRD D13),
    /// with the counts taken in the same transaction **and the same snapshot** so the report is the
    /// act.
    ///
    /// Up to `DELETE_ATTEMPTS` tries, for the reason
    /// [`delete_workspace`](WriteStore::delete_workspace) has them.
    ///
    /// The mirror rebuild afterwards is the caller's, not the seam's (D5): `PgStore` holds no
    /// `CacheStore`, and milestone 3's store worker is the one handle that holds both.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] when every attempt
    /// lost the race, in which case nothing was deleted, or with
    /// [`scope_row_is_deleted_with_its_workspace`] (MOD-147 A2) for a workspace's scope row, before
    /// any write.
    pub(super) async fn delete_project_impl(&self, id: ProjectId) -> Result<DeleteReach> {
        for _ in 0..DELETE_ATTEMPTS {
            if let Some(reach) = self.delete_project_once(id).await? {
                return Ok(reach);
            }
        }
        Err(StoreError::Constraint(concurrent_write(
            "project",
            id,
            "rows the cascade would take",
        )))
    }

    /// One attempt of [`WriteStore::delete_project`]'s count-and-delete; `Ok(None)` is the `40001`
    /// the caller retries (review M1).
    ///
    /// The scope-row check (MOD-147 A2) is the transaction's first statement after the isolation
    /// level is set, so it takes the snapshot; the count follows in that same snapshot, and the
    /// cascade is then crosschecked against it: only the `DELETE` can raise the serialization
    /// failure, which is why only it is matched on.
    pub(super) async fn delete_project_once(&self, id: ProjectId) -> Result<Option<DeleteReach>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;

        // MOD-147 A2: a scope row goes with its workspace, never alone; refused before any write.
        // `owner_workspace_id` is never updated, so the read cannot go stale under the delete.
        let scope = sqlx::query_scalar!(
            "SELECT slug FROM project WHERE id = $1 AND owner_workspace_id IS NOT NULL",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(slug) = scope {
            return Err(StoreError::Constraint(
                scope_row_is_deleted_with_its_workspace(&slug),
            ));
        }

        let Some(reach) = project_reach(&mut tx, id).await? else {
            return Err(StoreError::NotFound {
                entity: "project",
                id: id.to_string(),
            });
        };
        release_repo_references(&mut tx, id).await?;
        // MOD-143 S6: a subgraph node of the project's graphs lets go of its graph first, so the
        // cascade that takes both graphs never meets `fk_step_graph_phase_subgraph`'s NO ACTION
        // check before it reaches the node.
        match sqlx::query!(
            r#"
            UPDATE step_graph_phase SET subgraph_graph_id = NULL, subgraph_source = NULL
             WHERE subgraph_graph_id IS NOT NULL
               AND graph_id IN (SELECT g.id FROM step_graph g WHERE g.project_id = $1)
            "#,
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        // MOD-122 M3 review R1 L1: the event sources first, so the delete waits for a transition
        // rather than holding the project its deferred trigger needs at commit.
        match lock_activity_sources(&mut tx, &[id.as_uuid()], None).await {
            Ok(()) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        match sqlx::query!("DELETE FROM project WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(reach))
    }

    /// Which rule of `create_item_kind`'s folded guards refused, in the sentence `MemStore` uses
    /// for it (D11).
    ///
    /// The guards cover three rules — an unknown project, a member's prefix on a scope row
    /// (MOD-147 D5) and a graph the project may not use (MOD-138 D12) — so the split is made here,
    /// on the failure path only, rather than by three statements on every create; in `MemStore`'s
    /// order.
    pub(super) async fn kind_guard_refusal(
        &self,
        project: ProjectId,
        graph: StepGraphId,
        prefix: &str,
    ) -> StoreError {
        match self.project(project).await {
            Ok(Some(_)) => match self.workspace_prefix_holder(project, prefix).await {
                Ok(Some(member)) => StoreError::Constraint(workspace_prefix_taken(prefix, &member)),
                Ok(None) => StoreError::Constraint(graph_not_usable(graph, project)),
                Err(err) => err,
            },
            Ok(None) => StoreError::Constraint(format!(
                "item_kind.project_id `{project}` references no project"
            )),
            Err(err) => err,
        }
    }

    /// MOD-147 D5: the member of `project`'s owner workspace (by `position`, then slug bytes)
    /// whose kinds use `prefix`; `None` when `project` is not a scope row or no member does.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn workspace_prefix_holder(
        &self,
        project: ProjectId,
        prefix: &str,
    ) -> Result<Option<String>> {
        sqlx::query_scalar!(
            r#"
            SELECT m.slug
              FROM project sr
              JOIN workspace_project wp ON wp.workspace_id = sr.owner_workspace_id
              JOIN project m ON m.id = wp.project_id
             WHERE sr.id = $1
               AND EXISTS (SELECT 1 FROM item_kind mk
                            WHERE mk.project_id = m.id AND mk.prefix = $2)
             ORDER BY wp.position, m.slug COLLATE "C"
             LIMIT 1
            "#,
            project.as_uuid(),
            prefix,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}

/// The refusal text for a kind that is unknown or belongs to another project.
///
/// ANA-9 §5.5 has no composite `(project_id, id)` key on `item_kind`, so this rule is an explicit
/// guard rather than a foreign key, on both write paths (blueprint H.13).
pub(super) fn kind_not_in_project(
    kind: impl core::fmt::Display,
    project: impl core::fmt::Display,
) -> String {
    format!("item_kind `{kind}` does not exist in project `{project}`")
}

// ------------------------------------------------------------------------------------------------
// MOD-15 milestone 1 helpers (plan D3, D4, D8).
// ------------------------------------------------------------------------------------------------

/// MOD-106 P4: the project row every repo write locks first (`FOR NO KEY UPDATE`), so two
/// first-repo creates, or a create racing an archive, serialise on the project instead of one
/// dying on `uq_repo_primary` or `trg_repo_one_primary` at `COMMIT`. A missing project locks
/// nothing; the insert's foreign key refuses it.
pub(super) async fn lock_repo_project(conn: &mut PgConnection, project: ProjectId) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM project WHERE id = $1 FOR NO KEY UPDATE"#,
        project.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-106 P4: `id`'s project, then the project lock, then the row `FOR UPDATE`: the head of
/// [`WriteStore::update_repo`] and [`WriteStore::archive_repo`]. `NotFound` for an unknown id.
pub(super) async fn locked_repo(conn: &mut PgConnection, id: RepoId) -> Result<Repo> {
    let not_found = || StoreError::NotFound {
        entity: "repo",
        id: id.to_string(),
    };
    let project = sqlx::query_scalar!(
        r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(not_found)?;
    lock_repo_project(&mut *conn, project).await?;
    sqlx::query_as!(
        Repo,
        r#"
        SELECT id         AS "id: RepoId",
               project_id AS "project_id: ProjectId",
               name,
               remote_url,
               default_branch,
               is_primary,
               archived_at,
               vcs        AS "vcs: htui_core::model::Vcs",
               integrate  AS "integrate: IntegrateMode",
               created_at,
               updated_at
          FROM repo
         WHERE id = $1
           FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(not_found)
}

/// Whether the caller's CAS token is the row's, as the `WHERE updated_at = $n` it stands for
/// compares: sqlx sends a timestamp truncated to the microsecond.
pub(super) fn token_holds(row: DateTime<Utc>, expected: DateTime<Utc>) -> bool {
    row == expected.trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// The other half of a compare-and-set that touched no row (D3).
///
/// `rows_affected() == 0` means **either** the token the caller edited from is spent **or** there
/// is no such row, and those are different answers: the first hands the editor the row to reload
/// from, the second says there is nothing to reload. One follow-up read decides, which is the same
/// shape [`WriteStore::transition`]'s `SELECT 1 FROM item` has carried since MOD-1 — and the reason
/// `Stale` and `NotFound` are never confused on this backend.
pub(super) fn cas_miss<T>(
    current: Option<T>,
    entity: &'static str,
    id: impl core::fmt::Display,
) -> Result<CasOutcome<T>> {
    current
        .map(CasOutcome::Stale)
        .ok_or_else(|| StoreError::NotFound {
            entity,
            id: id.to_string(),
        })
}

/// The refusal a pair outside ANA-2 §4.3 gets, in plan D14's order (MOD-4 T2).
///
/// The law is checked **before** the update, so an illegal pair never writes; but precedence says
/// the row is looked up first, and an id that names nothing is [`StoreError::NotFound`] even when
/// its `(from, to)` is also illegal. `exists` is that lookup's answer, which the caller runs
/// because `query_scalar!` needs a literal table name.
///
/// The cost is one extra round trip on a path that is already an error: every legal `(from, to)`
/// goes straight to its compare-and-set and never reaches here (blueprint §3.6).
///
/// `refusal` is [`legal_move`]'s own error, never a second copy of the rule: plan D15 gives the
/// §4.3 tables one home that both stores call, so a change there reaches `PgStore` without anyone
/// remembering to make it twice. All this function decides is D14's precedence — which of the two
/// answers the caller gets.
pub(super) fn refuse_illegal_move<T: TransitionLaw, R>(
    exists: bool,
    id: impl core::fmt::Display,
    refusal: StoreError,
) -> Result<R> {
    if exists {
        Err(refusal)
    } else {
        Err(StoreError::NotFound {
            entity: T::ENTITY,
            id: id.to_string(),
        })
    }
}

/// Takes the project's `run_step_commit` and `run_step_tree` rows out of the way before its
/// `DELETE FROM project`, on the delete's own transaction (MOD-4 T2).
///
/// Both tables reference `repo(id)` **without** `ON DELETE CASCADE` (`0001_init.sql:503`,
/// `0003_orchestration.sql:94`) - deliberately: a tree outlives its repo's rename, never its step.
/// A project delete cascades to `repo` *and* to `run_step` in one statement, and Postgres checks
/// each foreign key as the row it guards is reached rather than at the end of the statement. So a
/// project holding a tree or a commit against one of its **own** repos raised a bare `23503` and
/// could not be deleted at all, where PRD D13 promises a report. `pg_criteria.rs`'s
/// `project_delete_takes_everything_and_says_so` named the hazard and routed around it while
/// nothing in the tree wrote either table; MOD-4's
/// [`upsert_step_tree`](WriteStore::upsert_step_tree) and
/// [`record_commits`](WriteStore::record_commits) are what made it reachable, and this is the fix.
///
/// The predicate is [`project_reach`]'s own, the rows of the project's steps and so the rows it
/// counted, which is why "the counts shown are the counts the act took" still holds: these rows
/// would have been cascaded away by `run_step` anyway, and are merely taken a statement earlier. A
/// row belonging to
/// *another* project's step but pointing at this project's repo is not touched and still refuses
/// the delete, which is the honest answer: nothing counted it.
pub(super) async fn release_repo_references(conn: &mut PgConnection, id: ProjectId) -> Result<()> {
    sqlx::query!(
        r#"
        WITH s AS (SELECT id FROM run_step
                    WHERE run_id IN (SELECT id FROM run
                                      WHERE project_id = $1
                                         OR item_id IN (SELECT id FROM item WHERE project_id = $1))),
             c AS (DELETE FROM run_step_commit WHERE run_step_id IN (SELECT id FROM s))
        DELETE FROM run_step_tree WHERE run_step_id IN (SELECT id FROM s)
        "#,
        id.as_uuid(),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-122 M3 review R1 L1: locks, `FOR NO KEY UPDATE`, every row whose status move writes an
/// activity event that names a project of `projects` or the workspace `workspace`, before the
/// delete path's `DELETE` takes the parent row.
///
/// The activity triggers are deferred: a transition holds its `run_step`, `run` or `item` row
/// until commit, and only then does the trigger's `INSERT INTO activity_event` take
/// `FOR KEY SHARE` on the event's `project` and `workspace`. A delete that took the parent first
/// would hold it while its cascade (or `run.workspace_id`'s `SET NULL`) waited on that child: a
/// cycle. Locked first, the delete waits for the transition instead; at `REPEATABLE READ` a row
/// the transition moved then raises `40001`, which [`DELETE_ATTEMPTS`] retries, and the next
/// attempt counts the event too.
///
/// `FOR NO KEY UPDATE`, not `FOR UPDATE`: it still waits for a transition's `UPDATE` or its
/// `SELECT ... FOR UPDATE`, and it lets the trigger's foreign-key checks take `FOR KEY SHARE` on
/// rows this delete already holds but the transition never locked: the live run an `unblock`
/// names, the older step a `run_failed` names. Under `FOR UPDATE` the transition's commit waited
/// on the delete that waited on it (review R1, second round). A `step_permission` insert
/// locks its step first (`lock_step_fence`), so the step's lock still waits for it.
///
/// The order is `park_step`'s, step, then run, then item (MOD-77 plan D1), so a transition that
/// takes them in that order cannot close a cycle with this one.
pub(super) async fn lock_activity_sources(
    conn: &mut PgConnection,
    projects: &[Uuid],
    workspace: Option<Uuid>,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = ANY($1) OR r.workspace_id = $2 \
          ORDER BY s.id FOR NO KEY UPDATE OF s",
        projects,
        workspace,
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM run WHERE project_id = ANY($1) OR workspace_id = $2 \
          ORDER BY id FOR NO KEY UPDATE",
        projects,
        workspace,
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM item WHERE project_id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
        projects,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

/// What a workspace delete reaches: its links and its box paths, and no project
/// (`0001_init.sql:162,174`); since MOD-137 D3 also its graphs, their phases and their candidates
/// (`fk_step_graph_workspace ... ON DELETE CASCADE`), `MemStore`'s counts; since MOD-127 also its own
/// `toolbox_binding` rows. `None` when no row has that id.
///
/// Takes a connection rather than the pool so [`WriteStore::delete_reach`] can count on a borrowed
/// one and [`WriteStore::delete_workspace`] can count **inside its own transaction** — which,
/// together with [`begin_repeatable_read`], is what makes "the counts shown before the act are the
/// counts the act took" (PRD D13) true of one snapshot rather than of two.
pub(super) async fn workspace_reach(
    conn: &mut PgConnection,
    id: WorkspaceId,
) -> Result<Option<DeleteReach>> {
    let counted = sqlx::query!(
        r#"
        WITH g  AS (SELECT id FROM step_graph       WHERE workspace_id = $1),
             ph AS (SELECT id FROM step_graph_phase WHERE graph_id IN (SELECT id FROM g))
        SELECT (SELECT count(*) FROM workspace_project  WHERE workspace_id = $1) AS "links!",
               (SELECT count(*) FROM workspace_box_path WHERE workspace_id = $1) AS "paths!",
               (SELECT count(*) FROM g)                                         AS "graphs!",
               (SELECT count(*) FROM ph)                                        AS "phases!",
               (SELECT count(*) FROM phase_agent
                 WHERE phase_id IN (SELECT id FROM ph))                         AS "agents!",
               (SELECT count(*) FROM toolbox_binding WHERE workspace_id = $1)   AS "bindings!"
          FROM workspace WHERE id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let Some(row) = counted else {
        return Ok(None);
    };
    let own = DeleteReach {
        workspace_links: rows(row.links),
        workspace_box_paths: rows(row.paths),
        step_graphs: rows(row.graphs),
        phases: rows(row.phases),
        phase_agents: rows(row.agents),
        // MOD-127: the workspace's own attachments cascade with it; the scope row's are counted
        // by its project reach below.
        skill_bindings: rows(row.bindings),
        ..DeleteReach::default()
    };

    // MOD-147 A1: the scope row goes with the workspace (`fk_project_owner_workspace ... ON
    // DELETE CASCADE`), so its whole project reach is counted in, field by field.
    let scope = match scope_row_id(&mut *conn, id).await? {
        Some(scope) => project_reach(conn, scope).await?.unwrap_or_default(),
        None => DeleteReach::default(),
    };
    Ok(Some(own + scope))
}

/// MOD-147 D1: the workspace's scope row, the one `project` whose `owner_workspace_id` it is;
/// `None` for an unknown workspace (or one the bootstrap has not reached yet).
pub(crate) async fn scope_row_id<'e, E: PgExecutor<'e>>(
    executor: E,
    workspace: WorkspaceId,
) -> Result<Option<ProjectId>> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id: ProjectId" FROM project WHERE owner_workspace_id = $1"#,
        workspace.as_uuid(),
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)
}

/// MOD-147 D7: the workspace's scope row and its `WS` seed, on `conn`'s transaction — `@<slug>`,
/// type `workspace`, named after the workspace, owned by it. `Ok(None)` when the workspace already
/// has one (`ON CONFLICT (owner_workspace_id) DO NOTHING`), which is what keeps the bootstrap's
/// top-up idempotent; the seed is written only beside a row this call inserted.
///
/// # Errors
///
/// [`StoreError::Constraint`] when `@<slug>` is taken by another row (`23505` on
/// `project_slug_key`) or `created_by` names no user (`23503`); whatever else the driver reports.
pub(crate) async fn insert_scope_row(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
    workspace_slug: &str,
    name: &str,
    created_by: UserId,
) -> Result<Option<ProjectId>> {
    let inserted = sqlx::query_scalar!(
        r#"
        INSERT INTO project (id, slug, name, description, created_by, type, owner_workspace_id)
        VALUES ($1, $2, $3, '', $4, $5, $6)
        ON CONFLICT (owner_workspace_id) DO NOTHING
        RETURNING id AS "id: ProjectId"
        "#,
        ProjectId::new().as_uuid(),
        seed::scope_row_slug(workspace_slug),
        name,
        created_by.as_uuid(),
        seed::SCOPE_ROW_TYPE,
        workspace.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(id) = inserted {
        seed_project(
            conn,
            id,
            created_by,
            std::slice::from_ref(&seed::WORKSPACE_KIND),
        )
        .await?;
    }
    Ok(inserted)
}

/// What a project delete reaches, in one statement of scalar subqueries over `0001_init.sql`'s
/// `ON DELETE CASCADE` chain (PRD D13, plan V11). `None` when no row has that id.
///
/// The ten CTEs are the id sets the cascade walks, named as
/// [`MemStore`](htui_core::store::MemStore)'s `ProjectReach` names them, so the two backends count
/// the same rows: `run` is reached by `project_id` **or** by an `item_id` of the project
/// (`0001_init.sql:450` cascades from the item), and `item_link` by **either** end, tombstones
/// included — which is what takes the fixture's cross-project edge.
///
/// `command_run` hangs off `s` like `session_event` and `run_step_commit` do (`0001_init.sql:539`);
/// plan V11's list of the cascade left it out and this is where that is corrected (review L1).
///
/// MOD-38's `ra` and `rq` are the project's requirement areas and requirements
/// (`0006_requirements.sql`, blueprint §4.4). `item_requirement` is reached by **either** end, as
/// `item_link` is: a citation from another project's item goes with the requirement it cites.
///
/// `me` is the project's memory entries (MOD-163 D8); `memory_entry_revision` is reached through
/// it, as `requirement_revision` is through `rq`.
///
/// `run_plan` hangs off `r` (MOD-139 D5); its planner step is in `s` as well (`insert_run_plan`
/// refuses a step of another run), so its two cascade paths take the same rows.
///
/// `workspace_box_paths` is `0`: a project is not a workspace.
pub(super) async fn project_reach(
    conn: &mut PgConnection,
    id: ProjectId,
) -> Result<Option<DeleteReach>> {
    let counted = sqlx::query!(
        r#"
        WITH i  AS (SELECT id FROM item             WHERE project_id = $1),
             r  AS (SELECT id FROM run              WHERE project_id = $1
                                                       OR item_id IN (SELECT id FROM i)),
             s  AS (SELECT id FROM run_step         WHERE run_id   IN (SELECT id FROM r)),
             g  AS (SELECT id FROM step_graph       WHERE project_id = $1),
             ph AS (SELECT id FROM step_graph_phase WHERE graph_id IN (SELECT id FROM g)),
             rp AS (SELECT id FROM repo             WHERE project_id = $1),
             t  AS (SELECT run_step_id FROM run_step_tree
                     WHERE run_step_id IN (SELECT id FROM s)),
             ra AS (SELECT id FROM requirement_area WHERE project_id = $1),
             rq AS (SELECT id FROM requirement      WHERE project_id = $1),
             me AS (SELECT id FROM memory_entry     WHERE project_id = $1)
        SELECT (SELECT count(*) FROM workspace_project WHERE project_id = $1) AS "workspace_links!",
               (SELECT count(*) FROM i)                                       AS "items!",
               (SELECT count(*) FROM item_key_counter WHERE project_id = $1)  AS "item_key_counters!",
               (SELECT count(*) FROM item_kind        WHERE project_id = $1)  AS "item_kinds!",
               (SELECT count(*) FROM g)                                       AS "step_graphs!",
               (SELECT count(*) FROM ph)                                      AS "phases!",
               (SELECT count(*) FROM phase_agent
                 WHERE phase_id IN (SELECT id FROM ph))                       AS "phase_agents!",
               (SELECT count(*) FROM prompt_template  WHERE project_id = $1)  AS "prompt_templates!",
               (SELECT count(*) FROM rp)                                      AS "repos!",
               (SELECT count(*) FROM repo_box_path
                 WHERE repo_id IN (SELECT id FROM rp))                        AS "repo_box_paths!",
               (SELECT count(*) FROM toolbox_binding  WHERE project_id = $1)  AS "skill_bindings!",
               (SELECT count(*) FROM r)                                       AS "runs!",
               (SELECT count(*) FROM s)                                       AS "run_steps!",
               (SELECT count(*) FROM session_event
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "session_events!",
               (SELECT count(*) FROM run_step_commit
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "run_step_commits!",
               (SELECT count(*) FROM t)                                       AS "run_step_trees!",
               (SELECT count(*) FROM command_run
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "command_runs!",
               (SELECT count(*) FROM item_note
                 WHERE item_id IN (SELECT id FROM i))                         AS "notes!",
               (SELECT count(*) FROM item_revision
                 WHERE item_id IN (SELECT id FROM i))                         AS "revisions!",
               (SELECT count(*) FROM item_link
                 WHERE from_item_id IN (SELECT id FROM i)
                    OR to_item_id   IN (SELECT id FROM i))                    AS "links!",
               (SELECT count(*) FROM document WHERE project_id = $1)          AS "documents!",
               (SELECT count(*) FROM item_artifact_link
                 WHERE from_item_id IN (SELECT id FROM i)
                    OR to_document_id IN (SELECT id FROM document
                                           WHERE project_id = $1))            AS "document_links!",
               (SELECT count(*) FROM requirement_spec WHERE project_id = $1)  AS "requirement_specs!",
               (SELECT count(*) FROM ra)                                      AS "requirement_areas!",
               (SELECT count(*) FROM requirement_key_counter
                 WHERE area_id IN (SELECT id FROM ra))                        AS "requirement_key_counters!",
               (SELECT count(*) FROM requirement_child_counter
                 WHERE parent_id IN (SELECT id FROM rq))                      AS "requirement_child_counters!",
               (SELECT count(*) FROM rq)                                      AS "requirements!",
               (SELECT count(*) FROM requirement_revision
                 WHERE requirement_id IN (SELECT id FROM rq))                 AS "requirement_revisions!",
               (SELECT count(*) FROM item_requirement
                 WHERE item_id IN (SELECT id FROM i)
                    OR requirement_id IN (SELECT id FROM rq))                 AS "item_requirements!",
               (SELECT count(*) FROM me)                                      AS "memory_entries!",
               (SELECT count(*) FROM memory_entry_revision
                 WHERE entry_id IN (SELECT id FROM me))                       AS "memory_revisions!",
               (SELECT count(*) FROM run_plan
                 WHERE run_id IN (SELECT id FROM r))                          AS "run_plans!"
          FROM project WHERE id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;

    Ok(counted.map(|row| DeleteReach {
        workspace_links: rows(row.workspace_links),
        workspace_box_paths: 0,
        items: rows(row.items),
        item_key_counters: rows(row.item_key_counters),
        item_kinds: rows(row.item_kinds),
        step_graphs: rows(row.step_graphs),
        phases: rows(row.phases),
        phase_agents: rows(row.phase_agents),
        prompt_templates: rows(row.prompt_templates),
        repos: rows(row.repos),
        repo_box_paths: rows(row.repo_box_paths),
        skill_bindings: rows(row.skill_bindings),
        runs: rows(row.runs),
        run_steps: rows(row.run_steps),
        session_events: rows(row.session_events),
        run_step_commits: rows(row.run_step_commits),
        run_step_trees: rows(row.run_step_trees),
        command_runs: rows(row.command_runs),
        notes: rows(row.notes),
        revisions: rows(row.revisions),
        links: rows(row.links),
        documents: rows(row.documents),
        document_links: rows(row.document_links),
        requirement_specs: rows(row.requirement_specs),
        requirement_areas: rows(row.requirement_areas),
        requirement_key_counters: rows(row.requirement_key_counters),
        requirement_child_counters: rows(row.requirement_child_counters),
        requirements: rows(row.requirements),
        requirement_revisions: rows(row.requirement_revisions),
        item_requirements: rows(row.item_requirements),
        memory_entries: rows(row.memory_entries),
        memory_revisions: rows(row.memory_revisions),
        run_plans: rows(row.run_plans),
    }))
}

/// The forty-nine rows a project is born with (MOD-15 D9/D10, MOD-137 D9), on the caller's
/// transaction.
///
/// Graphs first, then each graph's phases and its [`seed::default_edges`], then the kind (`item_kind.default_graph_id` is
/// `NOT NULL REFERENCES step_graph`, `0001_init.sql:288`), then the templates, which reference
/// only the project and its creator. Every non-timestamp column is bound — `gate_hard` and
/// `input_kinds` included, where they happen to equal the column default — so [`seed::KINDS`] is
/// the whole truth and a later migration's default cannot re-seed by omission.
///
/// The timestamp columns are the database's: `created_at` and `updated_at` on `step_graph` and
/// `prompt_template`, `updated_at` alone on `step_graph_phase` and `item_kind`, all `DEFAULT now()`
/// (`0001_init.sql:214-295`); the `now` the row constructors take is discarded here. No
/// `RETURNING`: nothing reads a seed row before the commit.
///
/// None of [`create_step_graph`](WriteStore::create_step_graph),
/// [`create_phase`](WriteStore::create_phase) or
/// [`create_item_kind`](WriteStore::create_item_kind) is reused: each runs on the pool rather than
/// on this transaction, so `create_item_kind`'s `EXISTS` guard would read through the pool, where
/// the graph inserted two statements ago is still invisible.
pub(super) async fn seed_project(
    tx: &mut PgConnection,
    project_id: ProjectId,
    created_by: UserId,
    kinds: &[seed::KindSeed],
) -> Result<()> {
    // For the row constructors only; every timestamp column takes the server's clock.
    let now = Utc::now();

    for (position, kind) in kinds.iter().enumerate() {
        let graph = seed::graph_row(StepGraphId::new(), project_id, kind, now);
        sqlx::query!(
            "INSERT INTO step_graph (id, project_id, name, description) VALUES ($1, $2, $3, $4)",
            graph.id.as_uuid(),
            graph.scope.project_id().map(ProjectId::as_uuid),
            graph.name,
            graph.description,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let mut rows = Vec::with_capacity(kind.phases.len());
        for (phase_position, phase) in kind.phases.iter().enumerate() {
            let row = seed::phase_row(PhaseId::new(), graph.id, phase_position as i32, phase, now);
            sqlx::query!(
                "INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, \
                 gate_hard, retry_limit, input_kinds, output_kind, isolation, command_queue, \
                 verify_command, template_name, template_version, token_budget) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
                row.id.as_uuid(),
                row.graph_id.as_uuid(),
                row.position,
                row.name,
                row.fan_out,
                row.gate.as_str(),
                row.gate_hard,
                row.retry_limit,
                &row.input_kinds[..],
                row.output_kind,
                row.isolation.map(Isolation::as_str),
                row.command_queue.as_str(),
                row.verify_command.as_deref(),
                row.template_name,
                row.template_version,
                row.token_budget,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            rows.push(row);
        }
        // MOD-137 D9: the implied topology as edges, the rule 0020's backfill applies.
        for edge in seed::default_edges(&rows, EdgeId::new) {
            insert_edge(&mut *tx, &edge).await?;
        }

        let kind_row = seed::kind_row(
            ItemKindId::new(),
            project_id,
            graph.id,
            position as i32,
            kind,
            now,
        );
        sqlx::query!(
            "INSERT INTO item_kind (id, project_id, prefix, name, description, default_graph_id, \
             position) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            kind_row.id.as_uuid(),
            kind_row.project_id.as_uuid(),
            kind_row.prefix,
            kind_row.name,
            kind_row.description,
            kind_row.default_graph_id.as_uuid(),
            kind_row.position,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }

    for (name, _, body) in &DEFAULT_TEMPLATES {
        let row = seed::template_row(
            PromptTemplateId::new(),
            project_id,
            name,
            body,
            created_by,
            now,
        );
        sqlx::query!(
            "INSERT INTO prompt_template (id, project_id, name, version, body, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6)",
            row.id.as_uuid(),
            row.project_id.as_uuid(),
            row.name,
            row.version,
            row.body,
            row.created_by.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }

    Ok(())
}
