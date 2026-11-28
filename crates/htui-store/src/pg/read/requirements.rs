//! The `requirements` topic of `read`.

use super::*;

impl PgStore {
    // ---- ANA-11 §5.1 (MOD-38) ----
    //
    // Every ordering over text is `COLLATE "C"`, which is byte order: the seam promises bytes
    // (blueprint §4.1), and `MemStore` and the mirror compare bytes whatever the database's default
    // collation is. `suspect` is derived in the statement and never stored (plan D11).

    /// The project's one `requirement_spec` row, or `None`.
    pub(super) async fn requirement_spec_impl(
        &self,
        project: ProjectId,
    ) -> Result<Option<RequirementSpec>> {
        sqlx::query_as!(
            RequirementSpec,
            r#"
            SELECT project_id AS "project_id: ProjectId",
                   owner_id   AS "owner_id: UserId",
                   preamble,
                   version,
                   updated_at
              FROM requirement_spec WHERE project_id = $1
            "#,
            project.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The project's areas in `(position, code)` order.
    pub(super) async fn requirement_areas_impl(
        &self,
        project: ProjectId,
    ) -> Result<Vec<RequirementArea>> {
        sqlx::query_as!(
            RequirementArea,
            r#"
            SELECT id         AS "id: RequirementAreaId",
                   project_id AS "project_id: ProjectId",
                   code,
                   title,
                   description,
                   position,
                   updated_at
              FROM requirement_area
             WHERE project_id = $1
             ORDER BY position, code COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every [`RequirementFilter`] field in SQL, the way `items` binds [`ItemFilter`] (plan D14),
    /// in MOD-149 D6's list order: `area_code` by bytes, the key's number path as an `int[]`
    /// (whose order is `Vec<i32>`'s, so `R-ENT-1.1` follows `R-ENT-1` and `R-ENT-10` follows
    /// `R-ENT-9`), then the key by bytes.
    pub(super) async fn requirements_impl(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        let states = filter.states.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        let priorities = filter.priorities.as_ref().map(|list| {
            list.iter()
                .map(|p| p.as_str().to_owned())
                .collect::<Vec<_>>()
        });

        sqlx::query_as!(
            Requirement,
            r#"
            SELECT r.id         AS "id: RequirementId",
                   r.project_id AS "project_id: ProjectId",
                   r.area_id    AS "area_id: RequirementAreaId",
                   r.area_code,
                   r.number,
                   r.key        AS "key!",
                   r.refines_id AS "refines_id: RequirementId",
                   r.child_number,
                   r.body,
                   r.rationale,
                   r.priority   AS "priority: Priority",
                   r.state      AS "state: RequirementState",
                   r.version,
                   r.created_by AS "created_by: UserId",
                   r.created_at,
                   r.updated_at
              FROM requirement r
             WHERE r.project_id = $1
               AND ($2::text[] IS NULL OR r.area_code = ANY($2))
               AND ($3::text[] IS NULL OR r.state = ANY($3))
               AND ($4::text[] IS NULL OR r.priority = ANY($4))
               -- A literal substring, as in `items`: `position`, not ILIKE.
               AND ($5::text IS NULL
                    OR position(lower($5::text) in lower(r.key)) > 0
                    OR position(lower($5::text) in lower(r.body)) > 0)
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C"
            "#,
            project.as_uuid(),
            filter.area_codes.as_deref(),
            states.as_deref(),
            priorities.as_deref(),
            filter.text.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One requirement with every column.
    pub(super) async fn requirement_impl(&self, id: RequirementId) -> Result<Option<Requirement>> {
        sqlx::query_as!(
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
              FROM requirement WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Always `Some`: Postgres holds every revision, so an unknown id is an empty history rather
    /// than "not cached" (plan D12).
    pub(super) async fn requirement_revisions_impl(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        sqlx::query_as!(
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
              FROM requirement_revision
             WHERE requirement_id = $1
             ORDER BY version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map(Some)
        .map_err(map_sqlx)
    }

    /// MOD-163 plan D6: one project's entries, newest update first (`updated_at DESC, id`), the
    /// state filter bound as text (`None` every state; `Some(vec![])` none, as `= ANY('{}')`).
    /// Always `Some`: Postgres holds every entry (only the cache answers `None`, plan D7).
    pub(super) async fn memory_entries_impl(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        let states = states.map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        sqlx::query_as!(
            MemoryEntryRow,
            r#"
            SELECT id            AS "id: MemoryEntryId",
                   project_id    AS "project_id: ProjectId",
                   kind          AS "kind: MemoryKind",
                   subject,
                   body,
                   state         AS "state: MemoryState",
                   version,
                   confirmed_at,
                   superseded_by AS "superseded_by: MemoryEntryId",
                   created_by    AS "created_by: UserId",
                   created_at,
                   updated_at,
                   source        AS "source: MemorySource",
                   run_id        AS "run_id: RunId",
                   step_id       AS "step_id: StepId",
                   item_id       AS "item_id: ItemId",
                   agent_id      AS "agent_id: AgentId",
                   model,
                   commit_hash,
                   evidence      AS "evidence: Json<MemoryEvidence>",
                   shown_steps,
                   shown_done,
                   shown_failed,
                   trusted,
                   person_touched,
                   suspect_reason AS "suspect_reason: SuspectReason",
                   suspect_since,
                   suspect_note,
                   pin_repo_id   AS "pin_repo_id: RepoId",
                   pin_commit,
                   pin_paths,
                   pin_box_id    AS "pin_box_id: BoxId",
                   requirement_stamps AS "requirement_stamps: Json<Vec<RequirementStamp>>",
                   baseline_shown,
                   baseline_failed
              FROM memory_entry
             WHERE project_id = $1
               AND ($2::text[] IS NULL OR state = ANY($2))
             ORDER BY updated_at DESC, id
            "#,
            project.as_uuid(),
            states.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map(|rows| Some(rows.into_iter().map(MemoryEntry::from).collect()))
        .map_err(map_sqlx)
    }

    /// MOD-163 plan D6: one entry's history in `version` order. Always `Some`: an unknown id is
    /// an empty history, as for [`requirement_revisions`](ReadStore::requirement_revisions).
    pub(super) async fn memory_revisions_impl(
        &self,
        id: MemoryEntryId,
    ) -> Result<Option<Vec<MemoryRevision>>> {
        sqlx::query_as!(
            MemoryRevision,
            r#"
            SELECT entry_id  AS "entry_id: MemoryEntryId",
                   version,
                   kind      AS "kind: MemoryKind",
                   subject,
                   body,
                   state     AS "state: MemoryState",
                   author_id AS "author_id: UserId",
                   box_id    AS "box_id: BoxId",
                   reason,
                   created_at
              FROM memory_entry_revision
             WHERE entry_id = $1
             ORDER BY version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map(Some)
        .map_err(map_sqlx)
    }

    /// The item's live citations, each joined to the requirement as it is now, in the
    /// requirement's list order ([`requirements`](ReadStore::requirements)), then `kind`.
    pub(super) async fn item_requirements_impl(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        let rows = sqlx::query!(
            r#"
            SELECT r.id                   AS "id!: RequirementId",
                   r.project_id           AS "project_id!: ProjectId",
                   r.area_id              AS "area_id!: RequirementAreaId",
                   r.area_code            AS "area_code!",
                   r.number               AS "number?",
                   r.key                  AS "key!",
                   r.refines_id           AS "refines_id?: RequirementId",
                   r.child_number         AS "child_number?",
                   r.body                 AS "body!",
                   r.rationale            AS "rationale!",
                   r.priority             AS "priority!: Priority",
                   r.state                AS "state!: RequirementState",
                   r.version              AS "version!",
                   r.created_by           AS "created_by!: UserId",
                   r.created_at           AS "created_at!",
                   r.updated_at           AS "updated_at!",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   ir.proposed_by_step_id AS "proposed_by_step_id?: StepId",
                   r.version > ir.requirement_version AS "suspect!"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
             WHERE ir.item_id = $1 AND ir.deleted_at IS NULL
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      ir.kind COLLATE "C"
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| ItemCitation {
                requirement: Requirement {
                    id: row.id,
                    project_id: row.project_id,
                    area_id: row.area_id,
                    area_code: row.area_code,
                    number: row.number,
                    key: row.key,
                    refines_id: row.refines_id,
                    child_number: row.child_number,
                    body: row.body,
                    rationale: row.rationale,
                    priority: row.priority,
                    state: row.state,
                    version: row.version,
                    created_by: row.created_by,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                },
                kind: row.kind,
                requirement_version: row.requirement_version,
                proposed_by_step_id: row.proposed_by_step_id,
                suspect: row.suspect,
            })
            .collect())
    }

    /// The requirement's live citations, each joined to the citing item's summary and
    /// resolution, in `(key_prefix, key_number, item id, kind)` order. The summary's
    /// `latest_run_status` is the item's latest graph run (MOD-144, the `lr` LATERAL; the run
    /// alias is `gr` because `r` is the requirement).
    pub(super) async fn requirement_coverage_impl(
        &self,
        requirement: RequirementId,
    ) -> Result<Vec<CoverageRow>> {
        let rows = sqlx::query!(
            r#"
            SELECT i.id                   AS "id!: ItemId",
                   i.project_id           AS "project_id!: ProjectId",
                   i.kind_id              AS "kind_id!: ItemKindId",
                   i.key                  AS "key!",
                   i.key_prefix           AS "key_prefix!",
                   i.key_number           AS "key_number!",
                   i.title                AS "title!",
                   i.status               AS "status!: Status",
                   i.priority             AS "priority!",
                   i.required_tags        AS "required_tags!",
                   i.updated_at           AS "updated_at!",
                   i.touched_paths        AS "touched_paths!",
                   i.resolution           AS "resolution?: Resolution",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   r.version > ir.requirement_version AS "suspect!",
                   lr.status              AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                          AS "latest_run_landing?: RunLanding"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
              JOIN item i        ON i.id = ir.item_id
              LEFT JOIN LATERAL (
                    SELECT gr.id, gr.status FROM run gr
                     WHERE gr.item_id = i.id AND gr.kind = 'graph' AND gr.status <> 'cancelled'
                     ORDER BY gr.queued_at DESC, gr.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE ir.requirement_id = $1 AND ir.deleted_at IS NULL
             ORDER BY i.key_prefix COLLATE "C", i.key_number, i.id, ir.kind COLLATE "C"
            "#,
            requirement.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| CoverageRow {
                item: ItemSummary {
                    id: row.id,
                    project_id: row.project_id,
                    kind_id: row.kind_id,
                    key: row.key,
                    key_prefix: row.key_prefix,
                    key_number: row.key_number,
                    title: row.title,
                    status: row.status,
                    priority: row.priority,
                    required_tags: row.required_tags,
                    updated_at: row.updated_at,
                    touched_paths: row.touched_paths,
                    latest_run_status: row.latest_run_status,
                    latest_run_landing: row.latest_run_landing,
                },
                kind: row.kind,
                resolution: row.resolution,
                requirement_version: row.requirement_version,
                suspect: row.suspect,
            })
            .collect())
    }

    /// MOD-118 M1 D2: every live citation of every requirement of `project` in one statement:
    /// [`requirement_coverage`](ReadStore::requirement_coverage)'s select list with the
    /// requirement's id, ordered by [`requirements`](ReadStore::requirements)' list order then
    /// the per-requirement order. `uq_requirement_key` leads with `project_id`, so it serves the
    /// project filter.
    pub(super) async fn project_requirement_coverage_impl(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        let rows = sqlx::query!(
            r#"
            SELECT r.id                   AS "requirement_id!: RequirementId",
                   i.id                   AS "id!: ItemId",
                   i.project_id           AS "project_id!: ProjectId",
                   i.kind_id              AS "kind_id!: ItemKindId",
                   i.key                  AS "key!",
                   i.key_prefix           AS "key_prefix!",
                   i.key_number           AS "key_number!",
                   i.title                AS "title!",
                   i.status               AS "status!: Status",
                   i.priority             AS "priority!",
                   i.required_tags        AS "required_tags!",
                   i.updated_at           AS "updated_at!",
                   i.touched_paths        AS "touched_paths!",
                   i.resolution           AS "resolution?: Resolution",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   r.version > ir.requirement_version AS "suspect!",
                   lr.status              AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                          AS "latest_run_landing?: RunLanding"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
              JOIN item i        ON i.id = ir.item_id
              LEFT JOIN LATERAL (
                    SELECT gr.id, gr.status FROM run gr
                     WHERE gr.item_id = i.id AND gr.kind = 'graph' AND gr.status <> 'cancelled'
                     ORDER BY gr.queued_at DESC, gr.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE r.project_id = $1 AND ir.deleted_at IS NULL
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      r.id,
                      i.key_prefix COLLATE "C", i.key_number, i.id, ir.kind COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.requirement_id,
                    CoverageRow {
                        item: ItemSummary {
                            id: row.id,
                            project_id: row.project_id,
                            kind_id: row.kind_id,
                            key: row.key,
                            key_prefix: row.key_prefix,
                            key_number: row.key_number,
                            title: row.title,
                            status: row.status,
                            priority: row.priority,
                            required_tags: row.required_tags,
                            updated_at: row.updated_at,
                            touched_paths: row.touched_paths,
                            latest_run_status: row.latest_run_status,
                            latest_run_landing: row.latest_run_landing,
                        },
                        kind: row.kind,
                        resolution: row.resolution,
                        requirement_version: row.requirement_version,
                        suspect: row.suspect,
                    },
                )
            })
            .collect())
    }

    /// MOD-149 D7: every requirement refining `id`, nested or across owners, from any project,
    /// in [`requirements`](ReadStore::requirements)' list order then `id`. `uq_requirement_child`
    /// leads with `refines_id`, so it serves the lookup.
    pub(super) async fn requirement_refinements_impl(
        &self,
        id: RequirementId,
    ) -> Result<Vec<Requirement>> {
        sqlx::query_as!(
            Requirement,
            r#"
            SELECT r.id         AS "id: RequirementId",
                   r.project_id AS "project_id: ProjectId",
                   r.area_id    AS "area_id: RequirementAreaId",
                   r.area_code,
                   r.number,
                   r.key        AS "key!",
                   r.refines_id AS "refines_id: RequirementId",
                   r.child_number,
                   r.body,
                   r.rationale,
                   r.priority   AS "priority: Priority",
                   r.state      AS "state: RequirementState",
                   r.version,
                   r.created_by AS "created_by: UserId",
                   r.created_at,
                   r.updated_at
              FROM requirement r
             WHERE r.refines_id = $1
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      r.id
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}
