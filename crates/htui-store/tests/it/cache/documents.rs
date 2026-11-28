//! The `documents` topic of `cache`.

use super::*;

/// `resolve_inputs`' three-armed `CASE` rank and its two arms (MOD-73) are the mirror's, not just
/// Postgres's (T2 audit).
///
/// Blueprint §0.1's A-6 hole, in its second form. `the_mirror_passes_the_read_cases` is the only
/// harness a read-only `CacheStore` can run, and in every `resolve_inputs` leg of
/// `resolve_inputs_prefers_this_run_and_skips_losers` the expected document is *simultaneously* the
/// top-ranked row and the highest-version eligible one, so `ORDER BY d.version DESC` alone answers
/// each of them: deleting the whole `CASE WHEN s.id IS NULL THEN 2 WHEN s.run_id = ? THEN 0 ELSE 1
/// END` from `cache/read.rs` leaves that case green. The one test that does make the rank bite -
/// `write_document_allocates_its_version` - is a `WriteStore` case, and a `CacheStore` is read-only.
///
/// So the fixture's `research` ladder is extended here, in Postgres, with two rows that make each
/// arm decide something:
///
/// - **v4, hand-written** (`produced_by_step_id IS NULL`, the hand-written arm). It is newer than
///   `RUN_3`'s own v2 and older than v5, so it wins from one seat and loses from the other.
/// - **v5, produced by `STEP_PLAN`** (rank 1 from `RUN_3`'s seat, rank 0 from `RUN_1`'s). `RUN_1` is
///   the run `STEP_PLAN` belongs to and its `selected` is `NULL`, so the row is eligible from both
///   seats and only the rank tells them apart.
///
/// From `RUN_3` the answer is v4: the step-produced arm picks v2 (rank 0 beats a higher-versioned
/// rank 1), and v4 is newer. From `RUN_1` it is v5, rank 0 there and newer than v4. A mirror that
/// dropped the `CASE` would answer v5 from `RUN_3`; one that dropped the arm partition would answer
/// v2. Both are asserted equal to Postgres's own answer as well as by id, so a mirror that ranks
/// differently *or* a Postgres that does fails.
#[tokio::test]
async fn the_mirror_ranks_resolve_inputs_the_way_postgres_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let insert = |version: i32, step: Option<StepId>| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO document (project_id, item_id, kind, version, title, body, \
                                       produced_by_step_id, created_by) \
                 VALUES ($1, $2, 'research', $3, $4, 'body', $5, $6) RETURNING id",
            )
            .bind(ids::PROJECT_HTUI.as_uuid())
            .bind(ids::HTUI_ANA_1.as_uuid())
            .bind(version)
            .bind(format!("research v{version}"))
            .bind(step.map(StepId::as_uuid))
            .bind(ids::USER.as_uuid())
            .fetch_one(&pool)
            .await
            .map(|row| row.get::<uuid::Uuid, _>("id"))
            .expect("a research row the rank has to judge")
        }
    };
    let hand_written_v4 = insert(4, None).await;
    let other_runs_v5 = insert(5, Some(ids::STEP_PLAN)).await;

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass that carries the two new documents");

    let asked = ["research".to_owned()];
    let winner = |seat: RunId| {
        let (cache, db_store, asked) = (&cache, &db.store, &asked);
        async move {
            let mirrored = cache
                .resolve_inputs(ids::HTUI_ANA_1, seat, asked)
                .await
                .expect("the mirror resolves");
            assert_eq!(
                mirrored,
                db_store
                    .resolve_inputs(ids::HTUI_ANA_1, seat, asked)
                    .await
                    .expect("Postgres resolves"),
                "the two engines rank the same ladder the same way from {seat}"
            );
            mirrored
                .first()
                .and_then(|row| row.document.as_ref())
                .map(|document| document.id.as_uuid())
        }
    };

    assert_eq!(
        winner(ids::RUN_3).await,
        Some(hand_written_v4),
        "from RUN_3's seat the step-produced pick is its own v2 (rank 0 beats v5's rank 1), and \
         the hand-written v4 is newer, so v4 is read (MOD-73)"
    );
    assert_eq!(
        winner(ids::RUN_1).await,
        Some(other_runs_v5),
        "from RUN_1's seat v5 is the rank-0 row and newer than the hand-written v4, so the arms \
         are told apart and not merely ordered"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-139 D12: the mirror skips a divided part's document the way Postgres does, and keeps a
/// hand-written one beside it (whose `s.role` is `NULL` through the `LEFT JOIN`).
///
/// On `RUN_1` a planner (position 60) and a part under it (61) are written, then a hand-written
/// `notes` v1 and the part's `notes` v2 on the run's item. Both tables are seeded **before** the
/// one pass: `run_pass` commits `document` before `run_step`, and a reader between the two would
/// see the part's document with no step row (the accepted mid-pass lag `CacheStore::resolve_inputs`
/// documents). From `RUN_1`'s seat the part's newer v2 is skipped, so v1 is read on both engines; a
/// mirror without the role test would answer v2.
#[tokio::test]
async fn the_mirror_skips_part_documents_the_way_postgres_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let step = |position: i32, role: StepRole, parent: Option<StepId>, key: Option<&str>| {
        htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_1,
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: key.unwrap_or("implement:plan").to_owned(),
            agent_id: None,
            model: None,
            role,
            parent_step_id: parent,
            node_key: key.map(str::to_owned),
        }
    };
    let planner = db
        .store
        .create_step(step(60, StepRole::Planner, None, None))
        .await
        .expect("the planner row")
        .id;
    let part = db
        .store
        .create_step(step(
            61,
            StepRole::Part,
            Some(planner),
            Some("implement/api"),
        ))
        .await
        .expect("the part row")
        .id;

    let insert = |version: i32, step: Option<StepId>| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO document (project_id, item_id, kind, version, title, body, \
                                       produced_by_step_id, created_by) \
                 VALUES ($1, $2, 'notes', $3, $4, 'body', $5, $6) RETURNING id",
            )
            .bind(ids::PROJECT_HTUI.as_uuid())
            .bind(ids::HTUI_FEAT_1.as_uuid())
            .bind(version)
            .bind(format!("notes v{version}"))
            .bind(step.map(StepId::as_uuid))
            .bind(ids::USER.as_uuid())
            .fetch_one(&pool)
            .await
            .map(|row| row.get::<uuid::Uuid, _>("id"))
            .expect("a notes row the resolver has to judge")
        }
    };
    let hand_written = insert(1, None).await;
    insert(2, Some(part)).await;

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass that carries the two steps and the two documents");

    let asked = ["notes".to_owned()];
    let mirrored = cache
        .resolve_inputs(ids::HTUI_FEAT_1, ids::RUN_1, &asked)
        .await
        .expect("the mirror resolves");
    assert_eq!(
        mirrored,
        db.store
            .resolve_inputs(ids::HTUI_FEAT_1, ids::RUN_1, &asked)
            .await
            .expect("Postgres resolves"),
        "the two engines skip the part's document alike"
    );
    assert_eq!(
        mirrored
            .first()
            .and_then(|row| row.document.as_ref())
            .map(|document| document.id.as_uuid()),
        Some(hand_written),
        "the part's newer v2 is no input; the hand-written v1 is read"
    );

    teardown(db, &[&cache]).await;
}

/// Plants one `document` row straight into the mirror, in its encodings: ids as hyphenated text,
/// `created_at` as epoch microseconds. Postgres never sees it.
async fn plant_mirrored_document(
    cache: &CacheStore,
    kind: &str,
    version: i32,
    step: Option<StepId>,
) -> DocumentId {
    let id = DocumentId::new();
    sqlx::query(
        "INSERT INTO document (id, project_id, item_id, kind, version, title, body, \
                               produced_by_step_id, created_by, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, 'body', ?, ?, 0)",
    )
    .bind(id.as_uuid().to_string())
    .bind(ids::PROJECT_HTUI.as_uuid().to_string())
    .bind(ids::HTUI_ANA_1.as_uuid().to_string())
    .bind(kind)
    .bind(version)
    .bind(format!("{kind} v{version}"))
    .bind(step.map(|step| step.as_uuid().to_string()))
    .bind(ids::USER.as_uuid().to_string())
    .execute(cache.pool())
    .await
    .unwrap_or_else(|e| panic!("plant {kind} v{version} in the mirror: {e}"));
    id
}

/// A document whose producing step the mirror does not hold yet competes in the step-produced
/// arm, never the hand-written one (MOD-73 plan D3, review LOW-1).
///
/// This is the mid-pass shape `CacheStore::resolve_inputs` documents: `run_pass` commits
/// `document` before `run_step`, so a reader between the two sees `produced_by_step_id` naming a
/// step whose `LEFT JOIN` comes back empty. Postgres cannot hold such a row (the column is a
/// foreign key), so the case is mirror-only and the rows are planted straight into SQLite after a
/// refresh. The inner partition is keyed on `d.produced_by_step_id IS NULL`; keyed on the join's
/// `s.id IS NULL` instead, the step-less row would join the hand-written arm and, being the
/// newest there, be read over a real pick. Each assertion below fails under that key:
///
/// - **winner v1 + step-less v2.** Under D3 both sit in the step-produced arm, where v1 ranks 0
///   (its step is `RUN_1`'s) and v2 ranks 2, so v1 is read. Keyed on the join, v2 would be the
///   lone hand-written row and newer than v1, so v2 would be read.
/// - **winner v1 + hand-written v2 + step-less v3.** Under D3 the step-produced arm picks v1, the
///   hand-written arm v2, and v2 is newer. Keyed on the join, v2 and v3 share the hand-written arm,
///   v3 out-versions v2 there, and v3 would be read.
#[tokio::test]
async fn a_document_whose_step_has_not_arrived_is_never_hand_written() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass that mirrors the fixture's steps");

    let not_yet_mirrored = StepId::new();
    let mirrored_steps = |step: StepId| {
        let cache = &cache;
        async move {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM run_step WHERE id = ?")
                .bind(step.as_uuid().to_string())
                .fetch_one(cache.pool())
                .await
                .expect("count a mirrored step")
        }
    };
    assert_eq!(
        mirrored_steps(ids::STEP_PLAN).await,
        1,
        "the winner's step is mirrored"
    );
    assert_eq!(
        mirrored_steps(not_yet_mirrored).await,
        0,
        "the step-less row's step is not"
    );

    let read = |kind: &'static str| {
        let cache = &cache;
        async move {
            cache
                .resolve_inputs(ids::HTUI_ANA_1, ids::RUN_1, &[kind.to_owned()])
                .await
                .expect("the mirror resolves")
                .first()
                .and_then(|row| row.document.as_ref())
                .map(|document| document.id)
        }
    };

    let kind = "mid-pass-over-a-winner";
    let winner = plant_mirrored_document(&cache, kind, 1, Some(ids::STEP_PLAN)).await;
    plant_mirrored_document(&cache, kind, 2, Some(not_yet_mirrored)).await;
    assert_eq!(
        read(kind).await,
        Some(winner),
        "the step-less v2 ranks 2 in the step-produced arm, below RUN_1's own v1, and is not a \
         hand-written row that out-versions it"
    );

    let kind = "mid-pass-over-a-hand-written-row";
    plant_mirrored_document(&cache, kind, 1, Some(ids::STEP_PLAN)).await;
    let hand_written = plant_mirrored_document(&cache, kind, 2, None).await;
    plant_mirrored_document(&cache, kind, 3, Some(not_yet_mirrored)).await;
    assert_eq!(
        read(kind).await,
        Some(hand_written),
        "the hand-written v2 is newer than the step-produced pick v1; the step-less v3 is not in \
         the hand-written arm, so it never out-versions v2"
    );

    teardown(db, &[&cache]).await;
}

/// The §7.3 walk never renders the root as its own upstream entry, even when the graph loops back
/// to it (T68, F-52 review, H3).
///
/// `MemStore` seeds `seen` with the root and so cannot emit it; the two SQL backends have a
/// recursive CTE whose anchor term starts at the root's *neighbours* and whose `best` aggregate has
/// nothing that excludes the root, so a cycle that returns to it within `hops` emitted it as an
/// ordinary entry. `migrations/0001_init.sql` forbids a self-loop only
/// (`CHECK (from_item_id <> to_item_id)`), so the two-edge cycle this builds is storable — and the
/// assembler would then feed an item its own summary as upstream context.
///
/// All three backends are asserted here rather than in `store::conformance::READ_CASES`, which is
/// where a read-only case belongs: `READ_CASES` reads the fixture and writes nothing, and the
/// fixture graph is acyclic. Giving it a cycle means editing `htui_core::fixtures`, whose edge
/// count, ready list and `links_hops_*` sets are pinned across three crates. The mirror harness
/// already has a Postgres handle, a mirror and the fixture data, so the cycle is built here and
/// `MemStore::from_demo` gets the same edge appended.
#[tokio::test]
async fn a_cycle_never_renders_the_root_as_its_own_upstream() {
    use htui_core::model::{ItemLink, LinkKind};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    // The fixture already has `agy:FIX-1 --blocked_by--> agy:ANA-1`; this closes the two-cycle, so
    // the root is reachable from itself at depth 2 and the walk's ceiling is 2.
    let back_edge = ItemLink {
        from_item_id: ids::AGY_ANA_1,
        to_item_id: ids::AGY_FIX_1,
        kind: LinkKind::BlockedBy,
        proposed_by_step_id: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        deleted_at: None,
    };
    sqlx::query(
        "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
         VALUES ($1, $2, 'blocked_by', $3, $4)",
    )
    .bind(back_edge.from_item_id.as_uuid())
    .bind(back_edge.to_item_id.as_uuid())
    .bind(back_edge.created_at)
    .bind(back_edge.updated_at)
    .execute(&db.pool)
    .await
    .expect("the back-edge lands in Postgres");

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("a pass mirrors the back-edge");

    let mut data = fixtures::demo_data();
    data.links.push(back_edge);
    let mem = MemStore::from_demo(data);

    let scope = PromptScope::from_scope(&platform_scope().await, ids::PROJECT_AGY);
    let pg = db
        .store
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("pg upstream_summaries");
    let mirrored = cache
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("cache upstream_summaries");
    let reference = mem
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("mem upstream_summaries");

    for (backend, entries) in [("pg", &pg), ("mirror", &mirrored), ("mem", &reference)] {
        assert!(
            !entries.iter().any(|entry| entry.item_id == ids::AGY_FIX_1),
            "{backend}: the root is the step's own item and is never an entry, got {entries:?}"
        );
        assert!(
            entries.iter().any(|entry| entry.item_id == ids::AGY_ANA_1),
            "{backend}: the cycle's other arm is still walked, got {entries:?}"
        );
    }
    assert_eq!(pg, reference, "Postgres agrees with the reference store");
    assert_eq!(mirrored, reference, "the mirror agrees with it too");

    teardown(db, &[&cache]).await;
}

/// MOD-150 D6: the mirror's upstream walk follows `parent` as Postgres's and MemStore's do.
/// `agy:FIX-1 parent agy:FEAT-1 parent htui:FEAT-3` puts FEAT-1 at depth 1 and FEAT-3 at depth 2;
/// `htui:FEAT-2`, which `agy:FEAT-1` only `relates` to, stays out.
#[tokio::test]
async fn the_mirror_upstream_follows_parent() {
    use htui_core::model::{ItemLink, LinkKind};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let mut data = fixtures::demo_data();
    for (from, to) in [
        (ids::AGY_FIX_1, ids::AGY_FEAT_1),
        (ids::AGY_FEAT_1, ids::HTUI_FEAT_3),
    ] {
        let link = ItemLink {
            from_item_id: from,
            to_item_id: to,
            kind: LinkKind::Parent,
            proposed_by_step_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            deleted_at: None,
        };
        sqlx::query(
            "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
             VALUES ($1, $2, 'parent', $3, $4)",
        )
        .bind(link.from_item_id.as_uuid())
        .bind(link.to_item_id.as_uuid())
        .bind(link.created_at)
        .bind(link.updated_at)
        .execute(&db.pool)
        .await
        .expect("the parent link lands in Postgres");
        data.links.push(link);
    }
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("a pass mirrors the parent links");
    let mem = MemStore::from_demo(data);

    let scope = PromptScope::from_scope(&platform_scope().await, ids::PROJECT_AGY);
    let pg = db
        .store
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("pg upstream_summaries");
    let mirrored = cache
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("cache upstream_summaries");
    let reference = mem
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("mem upstream_summaries");

    for (backend, entries) in [("pg", &pg), ("mirror", &mirrored), ("mem", &reference)] {
        let depth = |item| {
            entries
                .iter()
                .find(|entry| entry.item_id == item)
                .map(|entry| entry.depth)
        };
        assert_eq!(
            (
                depth(ids::AGY_FEAT_1),
                depth(ids::HTUI_FEAT_3),
                depth(ids::HTUI_FEAT_2)
            ),
            (Some(1), Some(2), None),
            "{backend}: the parent at 1, the grandparent at 2, a relates target never, got \
             {entries:?}"
        );
    }
    assert_eq!(pg, reference, "Postgres agrees with the reference store");
    assert_eq!(mirrored, reference, "the mirror agrees with it too");

    teardown(db, &[&cache]).await;
}

/// MOD-147 D9: with a workspace scope, the mirror's upstream walk counts the workspace's own
/// scope row as in scope, as Postgres does: a member item `blocked_by` a `WS` item on
/// `@platform` sees it in scope, summary column and all, offline and online alike. The cache's
/// `scope` CTE binds the workspace once more for its new `UNION` arm.
#[tokio::test]
async fn the_mirror_counts_the_scope_row_in_upstream_scope() {
    use htui_core::model::{ItemId, NewItem};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let ws = db
        .store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "spans the workspace".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("a WS item mints on the scope row");
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
         VALUES ($1, $2, 'blocked_by', $3, $4)",
    )
    .bind(ids::AGY_FIX_1.as_uuid())
    .bind(ws.id.as_uuid())
    .bind(now)
    .bind(now)
    .execute(&db.pool)
    .await
    .expect("the link lands in Postgres");

    let mut projects = all_projects();
    projects.push(ids::PROJECT_SCOPE_PLATFORM);
    run_pass(&db.pool, &cache, &projects, &settings(&db, 20))
        .await
        .expect("a pass mirrors the scope row's item and the link");

    let scope = PromptScope {
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: ids::PROJECT_AGY,
    };
    let pg = db
        .store
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("pg upstream_summaries");
    let mirrored = cache
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("cache upstream_summaries");

    for (backend, entries) in [("pg", &pg), ("mirror", &mirrored)] {
        let entry = entries
            .iter()
            .find(|entry| entry.item_id == ws.id)
            .unwrap_or_else(|| panic!("{backend}: the WS item is upstream, got {entries:?}"));
        assert_eq!(
            (entry.qualified_key.as_str(), entry.depth, entry.in_scope),
            ("@platform:WS-1", 1, true),
            "{backend}: the scope row is in the workspace's scope"
        );
    }
    assert_eq!(mirrored, pg, "the mirror agrees with Postgres");

    let project_only = PromptScope {
        workspace: None,
        project: ids::PROJECT_AGY,
    };
    let narrow = cache
        .upstream_summaries(ids::AGY_FIX_1, 2, &project_only)
        .await
        .expect("cache upstream_summaries, project only");
    assert!(
        narrow
            .iter()
            .any(|entry| entry.item_id == ws.id && !entry.in_scope),
        "without a workspace the scope row is out of scope: {narrow:?}"
    );

    teardown(db, &[&cache]).await;
}
