//! The `catalog` topic of `read`.

use super::*;

impl PgStore {
    /// Every [`ItemFilter`] field in SQL, ordered by scope position then `(key_prefix, key_number)`.
    ///
    /// The scope order is carried in as the same array the `WHERE` uses and recovered with
    /// `array_position`, so the Backlog list renders the statement's order directly.
    ///
    /// MOD-144: `lr` is the item's latest graph run (`kind = 'graph'`, `cancelled` skipped, by
    /// `(queued_at, id)`), projected as `latest_run_status`. The readiness conjunct is `open`, no
    /// non-cancelled graph run (`lr.status IS NULL`) and every live `blocked_by` target released
    /// (`closed`, or its own latest graph run `done`), compared against the wanted boolean so
    /// `ready: Some(false)` selects the *not*-ready items; every term is non-null, so the
    /// comparison stays two-valued. `states` matches [`ItemState::of_landing`] spelled as one
    /// `CASE` (`ItemState::as_str` equals `RunStatus::as_str` where they share a word).
    ///
    /// MOD-133 M2 E3: `ll` is the [`RunLanding`] of `lr`'s own `integration` records (`refused`
    /// wins over any record not `landed | pr_merged`; none, or all landed, is `NULL`), projected
    /// as `latest_run_landing` and read by the `states` `CASE` over a `done` run.
    ///
    /// [`ItemState::of_landing`]: htui_core::model::ItemState::of_landing
    pub(super) async fn items_impl(
        &self,
        scope: &Scope,
        filter: &ItemFilter,
    ) -> Result<Vec<ItemSummary>> {
        if scope.is_empty() {
            return Ok(Vec::new()); // `= ANY('{}')` is false for every row; skip the round trip.
        }
        let projects = project_uuids(scope);
        let narrowed = filter_uuids(filter.project_ids.as_ref());
        let statuses = filter.statuses.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        let states = filter.states.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });

        sqlx::query_as!(
            ItemSummary,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key           AS "key!",
                   i.key_prefix,
                   i.key_number,
                   i.title,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.updated_at,
                   i.touched_paths,
                   lr.status       AS "latest_run_status?: htui_core::model::RunStatus",
                   ll.landing      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item i
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              -- MOD-133 M2 E3: the landing of the records of that same run.
              LEFT JOIN LATERAL (
                    SELECT CASE WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id AND g.state = 'refused')
                                THEN 'refused'
                                WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id
                                                AND g.state NOT IN ('landed', 'pr_merged'))
                                THEN 'pending' END AS landing
                   ) ll ON true
             WHERE i.project_id = ANY($1)
               AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
               AND ($3::text[] IS NULL OR i.status = ANY($3))
               AND ($4::text[] IS NULL OR i.required_tags @> $4)
               -- `position`, not ILIKE: the needle is a literal substring, so `%` and `_` in it
               -- must not act as wildcards. `MemStore` uses `contains` and the mirror uses
               -- `instr(lower(..), lower(..))`; all three agree.
               AND ($5::text IS NULL
                    OR position(lower($5::text) in lower(i.key)) > 0
                    OR position(lower($5::text) in lower(i.title)) > 0)
               AND ($6::bool IS NULL OR $6 = (
                        i.status = 'open'
                    AND lr.status IS NULL
                    AND NOT EXISTS (
                        SELECT 1 FROM item_link l JOIN item t ON t.id = l.to_item_id
                         WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                           AND l.deleted_at IS NULL AND t.status <> 'closed'
                           -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                           -- integration record landed (none, every `local` run, counts as landed).
                           AND NOT EXISTS (
                               SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                               WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                                 AND tr.status <> 'cancelled'
                                               ORDER BY tr.queued_at DESC, tr.id DESC
                                               LIMIT 1) lt
                                WHERE lt.status = 'done'
                                  AND NOT EXISTS (
                                       SELECT 1 FROM integration g
                                        WHERE g.run_id = lt.id
                                          AND g.state NOT IN ('landed', 'pr_merged'))))))
               AND ($7::text[] IS NULL OR (CASE
                        WHEN i.status = 'closed'  THEN 'closed'
                        WHEN i.status = 'blocked' THEN 'blocked'
                        WHEN lr.status IS NULL    THEN 'open'
                        WHEN lr.status = 'awaiting_approval' THEN 'needs_you'
                        WHEN lr.status = 'waiting' THEN 'running'
                        WHEN lr.status = 'done' AND ll.landing = 'refused' THEN 'land_refused'
                        WHEN lr.status = 'done' AND ll.landing = 'pending' THEN 'landing'
                        ELSE lr.status END) = ANY($7))
             ORDER BY array_position($1, i.project_id), i.key_prefix, i.key_number
            "#,
            &projects[..],
            narrowed.as_deref(),
            statuses.as_deref(),
            filter.tags.as_deref(),
            filter.text.as_deref(),
            filter.ready,
            states.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One item with every `item` column, body included.
    pub(super) async fn item_impl(&self, id: ItemId) -> Result<Option<Item>> {
        sqlx::query_as!(
            Item,
            r#"
            SELECT id            AS "id: ItemId",
                   project_id    AS "project_id: ProjectId",
                   kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   key_prefix,
                   key_number,
                   key           AS "key!",
                   title,
                   body,
                   status        AS "status: htui_core::model::Status",
                   priority,
                   required_tags,
                   touched_paths,
                   step_graph_id AS "step_graph_id: htui_core::model::StepGraphId",
                   target_id     AS "target_id: htui_core::model::TargetId",
                   version,
                   created_by    AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at,
                   closed_at,
                   resolution    AS "resolution: htui_core::model::Resolution"
              FROM item WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The link neighbourhood: a recursive walk over live edges in **both** directions, crossing
    /// projects by UUID, with `MIN(depth)` per node - which is the breadth-first depth `MemStore`
    /// produces.
    ///
    /// `UNION` (not `UNION ALL`) plus the `depth < $2` guard is what terminates the walk on a
    /// cycle. `hops = 0` returns the root alone; a tombstoned edge is neither traversed nor
    /// returned.
    pub(super) async fn links_impl(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        let root = id.as_uuid();
        let nodes = sqlx::query_as!(
            LinkNodeRow,
            r#"
            WITH RECURSIVE walk(item_id, depth) AS (
                    SELECT $1::uuid, 0
                UNION
                    SELECT CASE WHEN l.from_item_id = w.item_id
                                THEN l.to_item_id ELSE l.from_item_id END,
                           w.depth + 1
                      FROM walk w
                      JOIN item_link l
                        ON (l.from_item_id = w.item_id OR l.to_item_id = w.item_id)
                     WHERE l.deleted_at IS NULL AND w.depth < $2::int
            ),
            node AS (SELECT item_id, MIN(depth) AS depth FROM walk GROUP BY item_id)
            SELECT n.item_id     AS "item_id!: ItemId",
                   i.project_id  AS "project_id!: ProjectId",
                   p.slug        AS "project_slug!",
                   i.key         AS "key!",
                   i.title       AS "title!",
                   i.status      AS "status!: htui_core::model::Status",
                   n.depth       AS "depth!",
                   lr.status     AS "latest_run_status?: htui_core::model::RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                 AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM node n
              JOIN item i    ON i.id = n.item_id
              JOIN project p ON p.id = i.project_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             ORDER BY n.depth, i.key
            "#,
            root,
            i32::from(hops),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // `node` always holds the root, and every other node came out of an `item_link` row whose
        // endpoints are foreign keys into `item`; an empty result therefore means one thing only.
        if nodes.is_empty() {
            return Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }

        let reached: Vec<Uuid> = nodes.iter().map(|node| node.item_id.as_uuid()).collect();
        let edges = sqlx::query!(
            r#"
            SELECT l.from_item_id AS "from_item_id: ItemId",
                   l.to_item_id   AS "to_item_id: ItemId",
                   l.kind         AS "kind: LinkKind"
              FROM item_link l
             WHERE l.deleted_at IS NULL
               AND l.from_item_id = ANY($1) AND l.to_item_id = ANY($1)
            "#,
            &reached[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // MOD-150 M3 D7: the reached items' live document links, leaves of the walk; ordered by
        // `sort_documents`, not by SQL.
        let documents = sqlx::query_as!(
            LinkedDocument,
            r#"
            SELECT l.from_item_id AS "from_item_id: ItemId",
                   l.kind         AS "kind: ArtifactLinkKind",
                   d.id           AS "document_id: DocumentId",
                   d.project_id   AS "project_id: ProjectId",
                   p.slug         AS project_slug,
                   d.item_id      AS "owner_item: ItemId",
                   i.key          AS "owner_key?",
                   d.kind         AS doc_kind,
                   d.version,
                   (SELECT MAX(x.version) FROM document x
                     WHERE x.project_id = d.project_id
                       AND x.item_id IS NOT DISTINCT FROM d.item_id
                       AND x.kind = d.kind) AS "latest_version!",
                   d.title
              FROM item_artifact_link l
              JOIN document d    ON d.id = l.to_document_id
              JOIN project p     ON p.id = d.project_id
              LEFT JOIN item i   ON i.id = d.item_id
             WHERE l.deleted_at IS NULL AND l.from_item_id = ANY($1)
            "#,
            &reached[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut graph = LinkGraph {
            root: id,
            nodes: nodes.into_iter().map(LinkNodeRow::into_node).collect(),
            edges: edges
                .into_iter()
                .map(|row| LinkEdge {
                    from_item_id: row.from_item_id,
                    to_item_id: row.to_item_id,
                    kind: row.kind,
                })
                .collect(),
            documents,
        };
        graph.sort_documents();
        Ok(graph)
    }

    /// Document heads, `(kind, version)` ascending. `body` is deliberately not in the `SELECT`
    /// list: the sub-tab lists heads and fetches a body only when one is opened.
    pub(super) async fn documents_impl(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        sqlx::query_as!(
            DocumentHead,
            r#"
            SELECT id                  AS "id: htui_core::model::DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document WHERE item_id = $1 ORDER BY kind, version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Notes, `created_at` ascending with `id` as the tiebreaker so two notes written in the same
    /// transaction keep a stable order across reads.
    pub(super) async fn notes_impl(&self, id: ItemId) -> Result<Vec<Note>> {
        sqlx::query_as!(
            Note,
            r#"
            SELECT id          AS "id: htui_core::model::NoteId",
                   item_id     AS "item_id: ItemId",
                   body,
                   created_by  AS "created_by: htui_core::model::UserId",
                   box_id      AS "box_id: htui_core::model::BoxId",
                   via_step_id AS "via_step_id: StepId",
                   created_at
              FROM item_note WHERE item_id = $1 ORDER BY created_at, id
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's four reads (`docs/ANA-5.md` §8). Every table they touch is mirrored, so
    // `CacheStore` answers them too and `store::conformance::READ_CASES` runs over both.
    // -------------------------------------------------------------------------------------------

    /// One document **with its body**, or `None` when no row has that id.
    pub(super) async fn document_impl(&self, id: DocumentId) -> Result<Option<Document>> {
        sqlx::query_as!(
            Document,
            r#"
            SELECT id                  AS "id: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   body,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document WHERE id = $1 AND item_id IS NOT NULL
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The latest version of each `kind`, **in `kinds` order**; an empty `kinds` is every kind the
    /// item has, in kind byte order.
    ///
    /// `DISTINCT ON (kind) ... ORDER BY kind, version DESC` is the latest-per-kind pick; the
    /// caller's order is then applied in Rust rather than in SQL, because it is an arbitrary
    /// permutation no `ORDER BY` expresses and because Postgres would sort the empty case by
    /// collation where `MemStore` and the mirror sort by bytes
    /// ([`UpstreamEntry::sort_canonical`] gives the argument in full).
    pub(super) async fn documents_of_kinds_impl(
        &self,
        item: ItemId,
        kinds: &[String],
    ) -> Result<Vec<Document>> {
        let latest = sqlx::query_as!(
            Document,
            r#"
            SELECT DISTINCT ON (kind)
                   id                  AS "id: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   body,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document
             WHERE item_id = $1 AND (cardinality($2::text[]) = 0 OR kind = ANY($2))
             ORDER BY kind, version DESC
            "#,
            item.as_uuid(),
            kinds,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(order_documents(latest, kinds))
    }

    /// `docs/ANA-9.md` §7.3 as amended by `docs/ANA-5.md` §4.3, in one round trip.
    ///
    /// `best` is the amendment that matters: the shipped `UNION` dedups whole rows, that is
    /// `(item_id, depth)` pairs, so a diamond emitted its apex twice and the prompt digest became
    /// a function of edge insertion order. `MIN(depth)` collapses it to one row at the nearest
    /// hop. The scope CTE is the workspace's projects, or — with no workspace (`R-ENT-2`) — the
    /// one project the caller named, and it gates only the `summary` projection, never the walk:
    /// an out-of-scope item is still reached and rendered as the `R-PRM-2` stub.
    ///
    /// The `ORDER BY` is there for readability and is **not** the contract:
    /// [`UpstreamEntry::sort_canonical`] re-sorts in Rust, because Postgres orders
    /// `qualified_key` by the database collation and the SQLite mirror by byte value.
    ///
    /// Three of the `!` overrides are load-bearing and were measured one at a time:
    /// `qualified_key` (a `||` expression), `depth` (a `MIN` aggregate) and `in_scope` (an
    /// `IS NOT NULL` predicate). `item_id`, `title` and `status` come through an ordinary inner
    /// join and sqlx types them `NOT NULL` unaided, so the blueprint's "a recursive CTE makes
    /// every column nullable" is true of the computed columns only; theirs are kept for the reason
    /// [`links`](ReadStore::links) keeps its whole set — the inference is the macro's, not the
    /// schema's, and a `!` on a column that is already non-null costs nothing.
    /// `latest_run_status` (MOD-144, the `lr` LATERAL) carries a `?` instead: a `LEFT JOIN`
    /// column is `NULL` for an item with no non-cancelled graph run; so does
    /// `latest_run_landing` (MOD-133 M2 E3), the `CASE` over that run's `integration` records.
    pub(super) async fn upstream_summaries_impl(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        // `hops == 0` is no upstream at all - unlike `links(id, 0)`, the root is the step's own
        // item and is never an entry - and the anchor term of the CTE has no depth guard of its
        // own, so the zero case has to be answered before the round trip rather than by the SQL.
        let hops = hops.min(MAX_UPSTREAM_HOPS);
        if hops == 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query_as!(
            UpstreamRow,
            r#"
            WITH RECURSIVE up AS (
                    SELECT l.to_item_id AS item_id, 1 AS depth
                      FROM item_link l
                     WHERE l.from_item_id = $1
                       AND l.kind IN ('blocked_by','origin','parent') AND l.deleted_at IS NULL
                UNION
                    SELECT l.to_item_id, up.depth + 1
                      FROM item_link l JOIN up ON l.from_item_id = up.item_id
                     WHERE up.depth < $2::int
                       AND l.kind IN ('blocked_by','origin','parent') AND l.deleted_at IS NULL
            ),
            best AS (SELECT item_id, MIN(depth) AS depth FROM up GROUP BY item_id),
            scope AS (
                    SELECT project_id FROM workspace_project WHERE workspace_id = $3::uuid
                UNION
                    SELECT id FROM project WHERE owner_workspace_id = $3::uuid
                UNION
                    SELECT $4::uuid WHERE $3::uuid IS NULL
            )
            SELECT i.id                       AS "item_id!: ItemId",
                   p.slug || ':' || i.key     AS "qualified_key!",
                   i.title                    AS "title!",
                   i.status                   AS "status!: htui_core::model::Status",
                   best.depth                 AS "depth!",
                   (s.project_id IS NOT NULL) AS "in_scope!",
                   CASE WHEN s.project_id IS NOT NULL THEN d.body END AS "summary?",
                   lr.status                  AS "latest_run_status?: htui_core::model::RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                              AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM best
              JOIN item i    ON i.id = best.item_id
              JOIN project p ON p.id = i.project_id
              LEFT JOIN scope s ON s.project_id = i.project_id
              LEFT JOIN LATERAL (SELECT body FROM document
                                  WHERE item_id = i.id AND kind = 'summary'
                                  ORDER BY version DESC LIMIT 1) d ON TRUE
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             -- The root is the step's own item and is never an entry, and the walk can arrive back
             -- at it: the schema forbids a self-loop only, so `R blocked_by A, A blocked_by R` is
             -- storable and reaches `R` at depth 2. `MemStore` seeds `seen` with the root and so
             -- cannot emit it; the anchor term here starts at the root's *neighbours* and nothing
             -- downstream excludes it, so without this the assembler would be handed the item's own
             -- summary as upstream context (T68, F-52 review, H3).
             WHERE best.item_id <> $1
             -- The key is spelled out rather than referenced as `qualified_key`: the `!` of the
             -- nullability override is part of the quoted output name Postgres sees, so the alias
             -- an `ORDER BY` could use is `"qualified_key!"` and not `qualified_key`.
             ORDER BY best.depth, p.slug || ':' || i.key, i.id
            "#,
            id.as_uuid(),
            i32::from(hops),
            scope.workspace.map(WorkspaceId::as_uuid),
            scope.project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut entries: Vec<UpstreamEntry> =
            rows.into_iter().map(UpstreamRow::into_entry).collect();
        UpstreamEntry::sort_canonical(&mut entries);
        Ok(entries)
    }

    /// ANA-2 §4.2's input resolver as amended by MOD-73 (plan D2): per kind, the newer of the
    /// step-produced pick (fan-out losers excluded, this run's own output preferred) and the
    /// latest hand-written version; one entry per requested kind in request order.
    ///
    /// The rank is written as an explicit `CASE` rather than the `(s.run_id = $2) DESC NULLS LAST`
    /// of §4.2's first sketch, and the mirror's statement carries the same three arms: `DESC NULLS
    /// LAST` over a boolean is not spelled or sorted alike on SQLite, and the two backends have to
    /// agree (blueprint H-14). Two `ROW_NUMBER()` windows rather than `DISTINCT ON`, for the same
    /// reason: the inner one, partitioned by `(kind, produced_by_step_id IS NULL)`, picks each
    /// arm's best; the outer one keeps the higher version per kind. The hand-written arm is keyed
    /// on the column, not on `s.id IS NULL` (MOD-73 plan D3). On Postgres the two coincide
    /// (`fk_document_step ... ON DELETE SET NULL`); the mirror is where they don't.
    ///
    /// MOD-139 D12: a divided part's document is no generic input (its integrate node reads it,
    /// through `{{parts}}`), so the step-produced arm also skips a `role = 'part'` step. The test
    /// sits inside the disjunction, `s.id IS NULL OR (… AND s.role <> 'part')`: a bare
    /// `AND s.role <> 'part'` would drop every hand-written document, whose `s.role` is `NULL`.
    ///
    /// The caller's order is applied in Rust, exactly as
    /// [`documents_of_kinds`](ReadStore::documents_of_kinds) applies it and for the same two
    /// reasons: it is an arbitrary permutation no `ORDER BY` expresses, and the empty-`kinds` case
    /// must be byte order rather than the database collation.
    pub(super) async fn resolve_inputs_impl(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        let wanted: Vec<String> = if kinds.is_empty() {
            let mut all = sqlx::query_scalar!(
                "SELECT DISTINCT kind FROM document WHERE item_id = $1",
                item.as_uuid(),
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?;
            all.sort_unstable();
            all
        } else {
            kinds.to_vec()
        };

        let eligible = sqlx::query_as!(
            Document,
            r#"
            SELECT id                  AS "id!: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind                AS "kind!",
                   version             AS "version!",
                   title               AS "title!",
                   body                AS "body!",
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by!: UserId",
                   created_at          AS "created_at!"
              FROM (SELECT arm.id,
                           arm.item_id,
                           arm.kind,
                           arm.version,
                           arm.title,
                           arm.body,
                           arm.produced_by_step_id,
                           arm.created_by,
                           arm.created_at,
                           ROW_NUMBER() OVER (
                               PARTITION BY arm.kind
                               ORDER BY arm.version DESC) AS rank_in_kind
                      FROM (SELECT d.id,
                                   d.item_id,
                                   d.kind,
                                   d.version,
                                   d.title,
                                   d.body,
                                   d.produced_by_step_id,
                                   d.created_by,
                                   d.created_at,
                                   ROW_NUMBER() OVER (
                                       PARTITION BY d.kind, d.produced_by_step_id IS NULL
                                       ORDER BY CASE WHEN s.id IS NULL      THEN 2
                                                     WHEN s.run_id = $2     THEN 0
                                                     ELSE 1 END,
                                                d.version DESC) AS rank_in_arm
                              FROM document d
                              LEFT JOIN run_step s ON s.id = d.produced_by_step_id
                             WHERE d.item_id = $1
                               AND d.kind = ANY($3::text[])
                               AND (s.id IS NULL
                                    OR (s.selected IS NOT FALSE AND s.role <> 'part'))) arm
                     WHERE arm.rank_in_arm = 1) ranked
             WHERE rank_in_kind = 1
            "#,
            item.as_uuid(),
            run.as_uuid(),
            &wanted[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let by_kind: BTreeMap<&str, &Document> = eligible
            .iter()
            .map(|document| (document.kind.as_str(), document))
            .collect();
        Ok(wanted
            .iter()
            .map(|kind| ResolvedInput {
                kind: kind.clone(),
                document: by_kind.get(kind.as_str()).map(|&found| found.clone()),
            })
            .collect())
    }
}
