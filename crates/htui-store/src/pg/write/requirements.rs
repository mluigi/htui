//! Requirements: the spec, areas, mint, amend, withdraw, cite and reconfirm: `impl WriteStore for
//! PgStore` bodies and the requirement helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // ---- ANA-11 §5.1 (MOD-38) ----

    /// The spec header's compare-and-set (plan D9), one statement per branch plus
    /// `cas_miss`'s follow-up read on a miss.
    ///
    /// `None` is an `INSERT ... ON CONFLICT DO NOTHING`, so a header that already exists is
    /// untouched and answered `Stale`; `Some(v)` is an `UPDATE ... WHERE version = v`, and a miss
    /// with no row at all is `NotFound`. `updated_at` is the column default on the insert and the
    /// trigger's on the update.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement_spec" }` for `Some(_)` with no header;
    /// [`StoreError::Constraint`] for a project or owner that names no row (`23503`).
    pub(super) async fn set_requirement_spec_impl(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>> {
        let written = match expected_version {
            None => sqlx::query_as!(
                RequirementSpec,
                r#"
                INSERT INTO requirement_spec (project_id, owner_id, preamble)
                VALUES ($1, $2, $3)
                ON CONFLICT (project_id) DO NOTHING
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(version) => sqlx::query_as!(
                RequirementSpec,
                r#"
                UPDATE requirement_spec
                   SET owner_id = $3, preamble = $4, version = version + 1
                 WHERE project_id = $1 AND version = $2
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                version,
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };

        match written {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(
                self.requirement_spec(project).await?,
                "requirement_spec",
                project,
            ),
        }
    }

    /// One `requirement_area` row. The code is checked here, before the insert, so the refusal
    /// is [`invalid_area_code`]'s sentence on both stores rather than the `CHECK`'s own text.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a code outside `^[A-Z][A-Z0-9]{1,15}$`, a code the project
    /// already has or a duplicate id (`23505`), or an unknown project (`23503`).
    pub(super) async fn create_requirement_area_impl(
        &self,
        new: NewRequirementArea,
    ) -> Result<RequirementArea> {
        if !RequirementArea::code_is_valid(&new.code) {
            return Err(StoreError::Constraint(invalid_area_code(&new.code)));
        }
        sqlx::query_as!(
            RequirementArea,
            r#"
            INSERT INTO requirement_area (id, project_id, code, title, description, position)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id         AS "id: RequirementAreaId",
                      project_id AS "project_id: ProjectId",
                      code,
                      title,
                      description,
                      position,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.code,
            new.title,
            new.description,
            new.position,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Mints a requirement in one transaction: `mint_in` between a begin and a commit.
    ///
    /// # Errors
    ///
    /// `mint_in`'s: [`StoreError::NotFound`] for an unknown area or parent,
    /// [`StoreError::Constraint`] for a parent out of reach, a nested child in another area, a
    /// withdrawn parent, a duplicate id or a `created_by` / `box_id` that names no row.
    pub(super) async fn mint_requirement_impl(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let minted = mint_in(&mut tx, area, new).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// MOD-118 M3 D1: `mint_in` per element, in batch order, in one transaction. The first
    /// refusal returns before the commit, so the dropped transaction takes every row, revision
    /// and counter of the batch with it. A later element's `FOR SHARE` read of a parent minted
    /// earlier in the batch sees it, the same transaction having written it; counter rows are
    /// locked in batch order (D3).
    ///
    /// # Errors
    ///
    /// `mint_in`'s, for the first element refused; [`StoreError::Constraint`]
    /// ([`requirement_batch_empty`]) for an empty batch.
    pub(super) async fn mint_requirements_impl(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>> {
        if batch.is_empty() {
            return Err(StoreError::Constraint(requirement_batch_empty()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let mut minted = Vec::with_capacity(batch.len());
        for (area, new) in batch {
            minted.push(mint_in(&mut tx, area, new).await?);
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// `revise_requirement` with the patch's columns and reason, and an `amends` citation.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement" }`; [`StoreError::Constraint`] for a
    /// withdrawn requirement ([`requirement_withdrawn`]) or an `amended_by` / author / box that
    /// names no row.
    pub(super) async fn amend_requirement_impl(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: patch.body,
                rationale: patch.rationale,
                priority: patch.priority,
                state: None,
                author_id: patch.author_id,
                box_id: patch.box_id,
                reason: patch.reason,
                decided_by: amended_by,
                kind: CitationKind::Amends,
            },
        )
        .await
    }

    /// `revise_requirement` to `state = withdrawn`, reason `withdrawn`, and a `withdraws`
    /// citation.
    ///
    /// # Errors
    ///
    /// As [`amend_requirement`](WriteStore::amend_requirement), an already-withdrawn requirement
    /// included.
    pub(super) async fn withdraw_requirement_impl(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: None,
                rationale: None,
                priority: None,
                state: Some(RequirementState::Withdrawn),
                author_id,
                box_id,
                reason: "withdrawn".to_owned(),
                decided_by: withdrawn_by,
                kind: CitationKind::Withdraws,
            },
        )
        .await
    }

    /// Upserts a live citation at the requirement's current version (plan D10), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, which a concurrent amend or withdraw's `FOR UPDATE`
    /// waits on: the state the withdrawn rule is decided against and the version the row is
    /// stamped with are the ones the citation commits beside. The upsert revives a tombstone and
    /// overwrites `proposed_by_step_id`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` then `{ entity: "requirement" }`;
    /// [`StoreError::Constraint`] for an `addresses` / `reserves` citation of a withdrawn
    /// requirement ([`withdrawn_requirement_cited`]) or a step that names no row (`23503`).
    pub(super) async fn cite_impl(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", item.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?;
        let Some(cited) = sqlx::query!(
            r#"
            SELECT key     AS "key!",
                   state   AS "state: RequirementState",
                   version
              FROM requirement WHERE id = $1 FOR SHARE
            "#,
            requirement.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: requirement.to_string(),
            });
        };
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version,
                                          proposed_by_step_id)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (item_id, requirement_id, kind) DO UPDATE
               SET requirement_version = EXCLUDED.requirement_version,
                   proposed_by_step_id = EXCLUDED.proposed_by_step_id,
                   deleted_at          = NULL
            RETURNING item_id             AS "item_id: ItemId",
                      requirement_id      AS "requirement_id: RequirementId",
                      kind                AS "kind: CitationKind",
                      requirement_version,
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
            cited.version,
            proposed_by.map(StepId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// Tombstones a live citation: `deleted_at` is set, the row stays (plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included.
    pub(super) async fn uncite_impl(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()> {
        let tombstoned = sqlx::query!(
            "UPDATE item_requirement SET deleted_at = clock_timestamp() \
              WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 AND deleted_at IS NULL",
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if tombstoned == 0 {
            return Err(StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, requirement, kind),
            });
        }
        Ok(())
    }

    /// Re-stamps a live citation at the requirement's current version, which clears `suspect`
    /// (plan D11), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, as in [`cite`](WriteStore::cite), so the withdrawn
    /// rule is decided against the state the re-stamp commits beside.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included; then [`StoreError::Constraint`] for an
    /// `addresses` / `reserves` citation of a withdrawn requirement
    /// ([`withdrawn_requirement_cited`]), which `cite` would not stamp either (plan D10).
    pub(super) async fn reconfirm_impl(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement> {
        let not_found = || StoreError::NotFound {
            entity: "item_requirement",
            id: citation_key(item, requirement, kind),
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let cited = sqlx::query!(
            r#"
            SELECT r.key   AS "key!",
                   r.state AS "state: RequirementState"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
             WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
               FOR SHARE OF r
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            UPDATE item_requirement ir
               SET requirement_version = r.version
              FROM requirement r
             WHERE r.id = ir.requirement_id
               AND ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
            RETURNING ir.item_id             AS "item_id!: ItemId",
                      ir.requirement_id      AS "requirement_id!: RequirementId",
                      ir.kind                AS "kind!: CitationKind",
                      ir.requirement_version AS "requirement_version!",
                      ir.proposed_by_step_id AS "proposed_by_step_id?: StepId",
                      ir.created_at          AS "created_at!",
                      ir.updated_at          AS "updated_at!",
                      ir.deleted_at          AS "deleted_at?"
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }
}

/// Mints a requirement: the refusals, the counter upsert, the row and revision 1 in one
/// transaction (MOD-149 D5; MOD-38 plan D8's single statement before it).
///
/// Every refusal is decided before a counter moves, in MOD-149 D4's order: the area (joined
/// to its project, which says whether the key is `W-`), then with `refines_id` the parent
/// (found; in reach, nested in its own project or across owners from a workspace's scope row
/// the project is a member of; in its own area when nested; not withdrawn). The parent is
/// read `FOR SHARE`, so a withdraw cannot slip between that check and the insert. A nested
/// row takes its `child_number` from `requirement_child_counter` and no `number`; any other
/// takes its `number` from `requirement_key_counter`. The key is assembled here with
/// [`Requirement::top_level_key`] / [`Requirement::child_key`] and written explicitly.
///
/// A refusal from an insert (`23503` on `created_by` / `box_id`, `23505` on the id) drops the
/// transaction, counter upsert included, so no number is burned.
///
/// # Errors
///
/// [`StoreError::NotFound`] `{ entity: "requirement_area" }` for an unknown area and
/// `{ entity: "requirement" }` for an unknown parent; [`StoreError::Constraint`] for a parent
/// out of reach ([`requirement_refines_outside_reach`]), a nested child in another area
/// ([`requirement_child_area`]), a withdrawn parent ([`requirement_withdrawn`]), a duplicate
/// id or a `created_by` / `box_id` that names no row.
pub(in crate::pg) async fn mint_in(
    conn: &mut PgConnection,
    area: RequirementAreaId,
    new: NewRequirement,
) -> Result<Requirement> {
    let Some(area_row) = sqlx::query!(
        r#"
            SELECT a.project_id AS "project_id: ProjectId",
                   a.code,
                   p.owner_workspace_id IS NOT NULL AS "scope_row!"
              FROM requirement_area a
              JOIN project p ON p.id = a.project_id
             WHERE a.id = $1
            "#,
        area.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement_area",
            id: area.to_string(),
        });
    };

    // `Some((parent id, parent key))` nests the row; `None` keeps it top-level, with or
    // without a cross-owner `refines_id`.
    let mut nested_under = None;
    if let Some(parent_id) = new.refines_id {
        let Some(parent) = sqlx::query!(
            r#"
                SELECT project_id AS "project_id: ProjectId",
                       area_id    AS "area_id: RequirementAreaId",
                       area_code,
                       key        AS "key!",
                       state      AS "state: RequirementState"
                  FROM requirement WHERE id = $1 FOR SHARE
                "#,
            parent_id.as_uuid(),
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: parent_id.to_string(),
            });
        };
        let nested = parent.project_id == area_row.project_id;
        let reaches = nested
            || (!area_row.scope_row
                && sqlx::query_scalar!(
                    r#"
                        SELECT EXISTS (
                            SELECT 1 FROM project t
                              JOIN workspace_project wp ON wp.workspace_id = t.owner_workspace_id
                             WHERE t.id = $1 AND wp.project_id = $2
                        ) AS "reaches!"
                        "#,
                    parent.project_id.as_uuid(),
                    area_row.project_id.as_uuid(),
                )
                .fetch_one(&mut *conn)
                .await
                .map_err(map_sqlx)?);
        if !reaches {
            return Err(StoreError::Constraint(requirement_refines_outside_reach(
                &parent.key,
            )));
        }
        if nested && parent.area_id != area {
            return Err(StoreError::Constraint(requirement_child_area(
                &parent.key,
                &parent.area_code,
            )));
        }
        if parent.state == RequirementState::Withdrawn {
            return Err(StoreError::Constraint(requirement_withdrawn(&parent.key)));
        }
        if nested {
            nested_under = Some((parent_id, parent.key));
        }
    }

    let (number, child_number, key) = if let Some((parent_id, parent_key)) = nested_under {
        let child = sqlx::query_scalar!(
            "INSERT INTO requirement_child_counter (parent_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (parent_id)
                 DO UPDATE SET last_value = requirement_child_counter.last_value + 1
                 RETURNING last_value",
            parent_id.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            None,
            Some(child),
            Requirement::child_key(&parent_key, child),
        )
    } else {
        let number = sqlx::query_scalar!(
            "INSERT INTO requirement_key_counter (area_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (area_id)
                 DO UPDATE SET last_value = requirement_key_counter.last_value + 1
                 RETURNING last_value",
            area.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            Some(number),
            None,
            Requirement::top_level_key(area_row.scope_row, &area_row.code, number),
        )
    };

    let minted = sqlx::query_as!(
        Requirement,
        r#"
            INSERT INTO requirement (id, project_id, area_id, area_code, number, key, refines_id,
                                     child_number, body, rationale, priority, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id         AS "id: RequirementId",
                      project_id AS "project_id: ProjectId",
                      area_id    AS "area_id: RequirementAreaId",
                      area_code,
                      number,
                      key        AS "key!",
                      refines_id AS "refines_id: RequirementId",
                      child_number,
                      body,
                      rationale,
                      priority   AS "priority: Priority",
                      state      AS "state: RequirementState",
                      version,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
        new.id.as_uuid(),
        area_row.project_id.as_uuid(),
        area.as_uuid(),
        area_row.code,
        number,
        key,
        new.refines_id.map(RequirementId::as_uuid),
        child_number,
        new.body,
        new.rationale,
        new.priority.as_str(),
        new.created_by.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    sqlx::query!(
        "INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                               state, author_id, box_id, reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'created')",
        minted.id.as_uuid(),
        minted.version,
        minted.body,
        minted.rationale,
        minted.priority.as_str(),
        minted.state.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    Ok(minted)
}

/// The compare-and-set of an amend or a withdraw, one transaction (plan D9, PRD D3).
///
/// The row is locked `FOR UPDATE` first, so the three refusals are decided against the version
/// the write will move, in the seam's order: NotFound, divergence, then a withdrawn requirement
/// ([`requirement_withdrawn`]). Under that lock one statement moves the row to `version + 1`,
/// inserts its revision and upserts the deciding item's citation at the new version, reviving a
/// tombstone. An `amended_by` / author / box that names no row fails that statement with `23503`,
/// and the transaction is dropped unwritten.
///
/// A divergence answers the revision at `expected_version` as its ancestor; a token newer than
/// the head has no such revision and is `NotFound { entity: "requirement_revision" }`, as
/// `update_item`'s is for `item_revision`.
pub(super) async fn revise_requirement(
    pool: &sqlx::PgPool,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let mut tx = pool.begin().await.map_err(map_sqlx)?;
    let update = revise_in(&mut tx, id, expected_version, edit).await?;
    if matches!(update, RequirementUpdate::Updated(_)) {
        tx.commit().await.map_err(map_sqlx)?;
    }
    Ok(update)
}

/// [`revise_requirement`]'s statements on the caller's transaction `conn`, without the commit
/// (MOD-118 M4 D7): a requirement-draft accept revises in the same transaction that marks the
/// draft. The caller commits on [`RequirementUpdate::Updated`] and drops `conn`'s transaction on
/// anything else: a divergence or a refusal has written nothing, but the row lock it took is held
/// until then.
///
/// # Errors
///
/// As [`revise_requirement`].
pub(in crate::pg) async fn revise_in(
    conn: &mut PgConnection,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let Some(head) = sqlx::query_as!(
        Requirement,
        r#"
        SELECT id         AS "id: RequirementId",
               project_id AS "project_id: ProjectId",
               area_id    AS "area_id: RequirementAreaId",
               area_code,
               number,
               key        AS "key!",
               refines_id AS "refines_id: RequirementId",
               child_number,
               body,
               rationale,
               priority   AS "priority: Priority",
               state      AS "state: RequirementState",
               version,
               created_by AS "created_by: UserId",
               created_at,
               updated_at
          FROM requirement WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
            RequirementRevision,
            r#"
            SELECT requirement_id     AS "requirement_id: RequirementId",
                   version,
                   body,
                   rationale,
                   priority           AS "priority: Priority",
                   state              AS "state: RequirementState",
                   author_id          AS "author_id: UserId",
                   box_id             AS "box_id: BoxId",
                   reason,
                   amended_by_item_id AS "amended_by_item_id: ItemId",
                   created_at
              FROM requirement_revision WHERE requirement_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(RequirementUpdate::Diverged { head, ancestor });
    }
    if head.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
    }

    let updated = sqlx::query_as!(
        Requirement,
        r#"
        WITH u AS (
            UPDATE requirement SET
                body      = COALESCE($2, body),
                rationale = COALESCE($3, rationale),
                priority  = COALESCE($4, priority),
                state     = COALESCE($5, state),
                version   = version + 1
             WHERE id = $1
            RETURNING id, project_id, area_id, area_code, number, key, refines_id, child_number,
                      body, rationale, priority, state, version, created_by, created_at,
                      updated_at
        ), v AS (
            INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                              state, author_id, box_id, reason,
                                              amended_by_item_id)
            SELECT id, version, body, rationale, priority, state, $6, $7, $8, $9 FROM u
            RETURNING requirement_id
        ), c AS (
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version)
            SELECT $9, id, $10, version FROM u
            ON CONFLICT (item_id, requirement_id, kind)
            DO UPDATE SET requirement_version = EXCLUDED.requirement_version, deleted_at = NULL
            RETURNING item_id
        )
        SELECT u.id         AS "id!: RequirementId",
               u.project_id AS "project_id!: ProjectId",
               u.area_id    AS "area_id!: RequirementAreaId",
               u.area_code  AS "area_code!",
               u.number       AS "number?",
               u.key          AS "key!",
               u.refines_id   AS "refines_id?: RequirementId",
               u.child_number AS "child_number?",
               u.body       AS "body!",
               u.rationale  AS "rationale!",
               u.priority   AS "priority!: Priority",
               u.state      AS "state!: RequirementState",
               u.version    AS "version!",
               u.created_by AS "created_by!: UserId",
               u.created_at AS "created_at!",
               u.updated_at AS "updated_at!"
          FROM u, v, c
        "#,
        id.as_uuid(),
        edit.body,
        edit.rationale,
        edit.priority.map(Priority::as_str),
        edit.state.map(RequirementState::as_str),
        edit.author_id.as_uuid(),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.decided_by.as_uuid(),
        edit.kind.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    let Some(updated) = updated else {
        // Impossible for `close_out`'s reason: the row has been locked `FOR UPDATE` since this
        // transaction's first statement, and the `UPDATE` has no other conjunct.
        return Err(StoreError::Backend(format!(
            "requirement `{id}` did not move from version {expected_version} under the row lock \
             this transaction holds"
        )));
    };

    Ok(RequirementUpdate::Updated(updated))
}
