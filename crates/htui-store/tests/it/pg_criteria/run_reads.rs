//! The `run_reads` topic of `pg_criteria`.

use super::*;

/// MOD-4 milestone 1's eleven inherent orchestration reads (blueprint §3.5, F-N), against the
/// fixture.
///
/// `phase_agent`, `agent_box`, `repo_box_path` and the whole `box` row are outside the mirrored
/// table list of `docs/ANA-9.md` §4.4, so these eleven never became `ReadStore` methods and
/// `Backend`'s offline arm refuses them (plan D1). The conformance suite reaches only the traits,
/// so this is the **only** thing in the tree that pins Postgres's answers against the `MemStore`
/// the suite pins — which is what makes them one seam rather than two implementations.
///
/// Three reads are compared against written rows, because the fixture has no `phase_agent`,
/// `agent_box` or `repo_box_path` row and equality on two empty vectors pins nothing.
/// `phase_agents` is no longer divergent (MOD-37 R-6): the same two rows go through
/// `create_phase_agents` on both stores, and `phase_agents` and `resolve_graph` answer them alike.
/// `agent_box` and `repo_box_path` are seeded on Postgres alone.
#[tokio::test(flavor = "multi_thread")]
async fn inherent_orchestration_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    // ---- step_graph, prompt_template, resolve_graph: the fixture's own rows -------------------
    assert_eq!(
        db.store
            .step_graph(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("step_graph must not fail"),
        mem.step_graph(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("MemStore::step_graph"),
        "one step_graph row, byte for byte"
    );
    assert_eq!(
        db.store
            .step_graph(htui_core::model::StepGraphId::new())
            .await
            .expect("an unknown graph is None, not an error"),
        None
    );

    let highest = db
        .store
        .prompt_template(ids::PROJECT_HTUI, "implement", None)
        .await
        .expect("prompt_template must not fail");
    assert_eq!(
        highest,
        mem.prompt_template(ids::PROJECT_HTUI, "implement", None)
            .await
            .expect("MemStore::prompt_template"),
        "the highest version of a name, on both backends"
    );
    let version = highest
        .as_ref()
        .expect("the fixture seeds `implement`")
        .version;
    assert_eq!(
        db.store
            .prompt_template(ids::PROJECT_HTUI, "implement", Some(version))
            .await
            .expect("the pin resolves"),
        highest,
        "a pin that names the highest version is the same row"
    );
    assert_eq!(
        db.store
            .prompt_template(ids::PROJECT_HTUI, "implement", Some(version + 99))
            .await
            .expect("an unhonourable pin is None, not an error"),
        None,
        "a pin that names no row does not fall back to the highest"
    );

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_1)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-1's kind has a default graph");
    assert_eq!(
        Some(&resolved),
        mem.resolve_graph(ids::HTUI_FEAT_1)
            .await
            .expect("MemStore::resolve_graph")
            .as_ref(),
        "the graph and its phases, in position order, on both backends"
    );
    assert!(
        resolved
            .phases
            .windows(2)
            .all(|pair| pair[0].phase.position < pair[1].phase.position),
        "phases are in `position` order"
    );
    assert_eq!(
        db.store
            .resolve_graph(ItemId::new())
            .await
            .expect("an unknown item is None, not an error"),
        None
    );

    // ---- box_row, active_runs_on_box, overlapping_runs, ready_items, missing_tags -------------
    assert_eq!(
        db.store
            .box_row(ids::BOX)
            .await
            .expect("box_row must not fail"),
        mem.box_row(ids::BOX).await.expect("MemStore::box_row"),
        "the whole box row, both tag lists and `settings` included"
    );
    let this_box = db
        .store
        .box_row(ids::BOX)
        .await
        .expect("box_row")
        .expect("the fixture's one box");
    assert_eq!(
        (
            this_box.probed_tags.as_slice(),
            this_box.declared_tags.as_slice()
        ),
        (
            ["rust", "msvc", "cmake"].map(str::to_owned).as_slice(),
            ["gpu"].map(str::to_owned).as_slice()
        ),
        "the two `Vec<String>` columns are adjacent in the struct and a transposed select list \
         would type-check (T1 audit A-5)"
    );

    assert_eq!(
        db.store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("active_runs_on_box must not fail"),
        mem.active_runs_on_box(ids::BOX)
            .await
            .expect("MemStore::active_runs_on_box"),
        "§4.7's slot count: `running` and `awaiting_approval`, never `queued`"
    );

    // Every fixture run has an empty `repo_scope` — the fixture has no `repo` row — so the
    // overlap read is given one by hand rather than asserted vacuously. `RUN_2` is `queued`,
    // which is active.
    let scoped = RepoId::new();
    let elsewhere = RepoId::new();
    assert_eq!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs must not fail"),
        mem.overlapping_runs(&[scoped])
            .await
            .expect("MemStore::overlapping_runs"),
        "with no run in the scope both backends answer the same nothing"
    );
    sqlx::query!(
        "UPDATE run SET repo_scope = $2::uuid[] WHERE id = $1",
        ids::RUN_2.as_uuid(),
        &[scoped.as_uuid()][..],
    )
    .execute(&db.pool)
    .await
    .expect("give the queued run a scope");
    assert_eq!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs")
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![ids::RUN_2],
        "an active run whose scope intersects is named"
    );
    assert!(
        db.store
            .overlapping_runs(&[elsewhere])
            .await
            .expect("overlapping_runs")
            .is_empty(),
        "a disjoint scope names nothing"
    );
    assert!(
        db.store
            .overlapping_runs(&[])
            .await
            .expect("an empty scope is not an error")
            .is_empty(),
        "an empty scope intersects nothing (hazard H-10)"
    );
    db.store
        .fail_run(ids::RUN_2, "no longer wanted", Utc::now())
        .await
        .expect("terminate the run");
    assert!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs")
            .is_empty(),
        "and a terminal run holds no scope at all"
    );

    let ready = db
        .store
        .ready_items(&scope, ids::BOX)
        .await
        .expect("ready_items must not fail");
    assert_eq!(
        ready,
        mem.ready_items(&scope, ids::BOX)
            .await
            .expect("MemStore::ready_items"),
        "§7.4's readiness and `R-ORCH-10`'s capability half agree on both backends"
    );
    assert!(
        ready.iter().all(|row| row
            .required_tags
            .iter()
            .all(|tag| this_box.probed_tags.contains(tag) || this_box.declared_tags.contains(tag))),
        "nothing this box cannot run is offered"
    );
    assert!(
        db.store
            .ready_items(&scope, BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .iter()
            .all(|row| row.required_tags.is_empty()),
        "a box with no row has no capabilities, so only untagged items are ready"
    );

    // `docker` is neither probed nor declared; `cmake` is probed and `gpu` declared.
    assert_eq!(
        db.store
            .missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("missing_tags must not fail"),
        mem.missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("MemStore::missing_tags"),
        "the tags this box cannot cover, in byte order"
    );
    assert_eq!(
        db.store
            .missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("missing_tags"),
        vec!["docker".to_owned()],
        "and they are the right ones"
    );
    assert!(
        db.store
            .missing_tags(ids::HTUI_FEAT_1, ids::BOX)
            .await
            .expect("missing_tags")
            .is_empty(),
        "an item this box can take is missing nothing"
    );
    assert!(
        matches!(
            db.store.missing_tags(ItemId::new(), ids::BOX).await,
            Err(htui_core::store::StoreError::NotFound { entity: "item", .. })
        ),
        "an empty answer means `this box can take it`, so an unknown item cannot be spelled alike"
    );
    assert!(
        matches!(
            db.store.missing_tags(ids::HTUI_FEAT_1, BoxId::new()).await,
            Err(htui_core::store::StoreError::NotFound { entity: "box", .. })
        ),
        "nor an unknown box"
    );

    // ---- phase_agents, agent_boxes, repo_paths: written, because the fixture has no such row --
    let written = [
        (1, ids::AGENT_AGY, "opus"),
        (0, ids::AGENT_CLAUDE, "sonnet"),
    ]
    .map(|(position, agent_id, model)| htui_core::model::PhaseAgent {
        phase_id: ids::PHASE_HTUI_IMPLEMENT,
        position,
        agent_id,
        model: model.to_owned(),
    });
    db.store
        .create_phase_agents(ids::PHASE_HTUI_IMPLEMENT, &written)
        .await
        .expect("write two phase_agent rows out of position order");
    mem.create_phase_agents(ids::PHASE_HTUI_IMPLEMENT, &written)
        .await
        .expect("and the same two on MemStore");

    let candidates = db
        .store
        .phase_agents(ids::PHASE_HTUI_IMPLEMENT)
        .await
        .expect("phase_agents must not fail");
    assert_eq!(
        candidates
            .iter()
            .map(|row| (row.position, row.agent_id, row.model.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, ids::AGENT_CLAUDE, "sonnet"),
            (1, ids::AGENT_AGY, "opus")
        ],
        "candidates come back in `position` order, not insertion order"
    );
    assert_eq!(
        mem.phase_agents(ids::PHASE_HTUI_IMPLEMENT)
            .await
            .expect("MemStore::phase_agents"),
        candidates,
        "`MemStore` answers the same rows in the same order (MOD-37 R-6)"
    );
    let implement_agents = |graph: Option<htui_core::model::ResolvedGraph>| {
        graph
            .expect("the graph")
            .phases
            .into_iter()
            .find(|row| row.phase.id == ids::PHASE_HTUI_IMPLEMENT)
            .map(|row| row.agents)
    };
    let pg_resolved = implement_agents(
        db.store
            .resolve_graph(ids::HTUI_FEAT_1)
            .await
            .expect("resolve_graph"),
    );
    assert_eq!(
        pg_resolved.as_deref(),
        Some(&candidates[..]),
        "and `resolve_graph` carries the candidates it now has"
    );
    assert_eq!(
        implement_agents(
            mem.resolve_graph(ids::HTUI_FEAT_1)
                .await
                .expect("MemStore::resolve_graph")
        ),
        pg_resolved,
        "on both stores"
    );

    sqlx::query!(
        "INSERT INTO agent_box (agent_id, box_id, enabled, version, path) \
         VALUES ($1, $2, true, '1.2.3', '/usr/bin/claude')",
        ids::AGENT_CLAUDE.as_uuid(),
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("seed one agent_box row");
    let installed = db
        .store
        .agent_boxes(ids::BOX)
        .await
        .expect("agent_boxes must not fail");
    assert_eq!(
        installed
            .iter()
            .map(|row| (row.agent_id, row.enabled, row.version.as_deref()))
            .collect::<Vec<_>>(),
        vec![(ids::AGENT_CLAUDE, true, Some("1.2.3"))],
        "the box's own agent rows, and no other box's"
    );
    assert!(
        db.store
            .agent_boxes(BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .is_empty()
    );

    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create the repo the path hangs off")
        .id;
    sqlx::query!(
        "INSERT INTO repo_box_path (repo_id, box_id, local_path) VALUES ($1, $2, 'C:/src/core')",
        repo.as_uuid(),
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("seed one repo_box_path row");
    assert_eq!(
        db.store
            .repo_paths(ids::BOX)
            .await
            .expect("repo_paths must not fail")
            .iter()
            .map(|row| (row.repo_id, row.local_path.as_str()))
            .collect::<Vec<_>>(),
        vec![(repo, "C:/src/core")],
        "every checkout path on one box (`R-BOX-4`), the mirror image of `repo_box_path_rows`"
    );

    db.drop_db().await;
}

/// MOD-12 D4, ANA-2 criterion 22: `ready_items` is queue order on both stores,
/// `priority DESC, created_at, id`, and not the Backlog's key order.
///
/// The same three untagged FEATs (priorities 0, 1, 0) land on Postgres and on `MemStore::demo()`.
/// `HTUI_ANA_2` is priority 0 and older than every mint. The first priority-0 mint carries the
/// larger id, so on Postgres `created_at` alone puts it first; once the two share a `created_at`
/// the id puts it last. `MemStore` mints all three at one frozen instant, so its tie is the same
/// one and the two stores answer the same rows in the same order.
#[tokio::test(flavor = "multi_thread")]
async fn ready_items_order_by_priority_then_created_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem =
        htui_core::store::MemStore::demo().handle_at(Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS));
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let (low, high) = {
        let (a, b) = (ItemId::new(), ItemId::new());
        if a < b { (a, b) } else { (b, a) }
    };
    let feat = |id: ItemId, priority: i16| NewItem {
        id,
        priority,
        ..race_item(ids::KIND_HTUI_FEAT, "queue order")
    };
    let p1 = ItemId::new();
    for new in [feat(high, 0), feat(p1, 1), feat(low, 0)] {
        db.store
            .mint_item(new.clone())
            .await
            .expect("the Postgres mint lands");
        mem.mint_item(new).await.expect("the MemStore mint lands");
    }
    let ready = |rows: Vec<htui_core::model::ItemSummary>| -> Vec<ItemId> {
        rows.into_iter().map(|row| row.id).collect()
    };

    assert_eq!(
        ready(
            db.store
                .ready_items(&scope, ids::BOX)
                .await
                .expect("ready_items must not fail")
        ),
        [p1, ids::HTUI_ANA_2, high, low],
        "priority first, then `created_at`: the older priority-0 mint precedes the newer"
    );

    sqlx::query("UPDATE item SET created_at = $1 WHERE id = ANY($2)")
        .bind(Utc::now())
        .bind([high.as_uuid(), low.as_uuid()])
        .execute(&db.pool)
        .await
        .expect("tie the two priority-0 mints");
    let tied = ready(
        db.store
            .ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items must not fail"),
    );
    assert_eq!(
        tied,
        [p1, ids::HTUI_ANA_2, low, high],
        "a `created_at` tie breaks by id, in uuid order"
    );
    assert_eq!(
        ready(
            mem.ready_items(&scope, ids::BOX)
                .await
                .expect("MemStore::ready_items")
        ),
        tied,
        "MemStore sorts as Postgres does"
    );

    db.drop_db().await;
}

/// `0003`'s `ck_run_graph_snapshot` is `NOT VALID`: it is checked for every new row and for no
/// row that was already there (ANA-2 §5.1, plan D7).
///
/// `run_create_moves_the_item` in the conformance suite delegates the column's own guard here,
/// because `MemStore` has no `CHECK` to show. Two halves: the constraint is still unvalidated in
/// the catalogue — which is what lets a database with pre-MOD-4 `graph` runs take the migration at
/// all — and a fresh `kind = 'graph'` row with no snapshot is refused by it.
#[tokio::test(flavor = "multi_thread")]
async fn ck_run_graph_snapshot_is_not_valid_for_old_rows_and_checked_for_new() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let validated = sqlx::query_scalar!(
        "SELECT convalidated FROM pg_constraint WHERE conname = 'ck_run_graph_snapshot'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("the constraint exists");
    assert!(
        !validated,
        "`NOT VALID` is the whole point: a validated constraint would have had to scan `run` on \
         upgrade and would have refused a database holding pre-MOD-4 `graph` runs"
    );

    // The fixture's own rows loaded under it, which is the "new row" path already exercised.
    let graph_runs = sqlx::query_scalar!(
        "SELECT COUNT(*) AS \"count!\" FROM run WHERE kind = 'graph' AND graph_snapshot IS NOT NULL",
    )
    .fetch_one(&db.pool)
    .await
    .expect("count the fixture's graph runs");
    assert!(
        graph_runs > 0,
        "the fixture carries graph runs and every one of them has a snapshot (D13)"
    );

    let refused = sqlx::query!(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at) \
         VALUES ($1, $2, NULL, 'graph', 'manual', 'queued', $3, NULL, $4, now())",
        RunId::new().as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        ids::BOX.as_uuid(),
        ids::USER.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect_err("a graph run with no snapshot is refused");
    assert_eq!(
        refused
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514"),
        "and refused by the `CHECK`, not by anything else: {refused}"
    );

    // The same insert as a `chat` run is accepted: the constraint is implication, not NOT NULL.
    sqlx::query!(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at) \
         VALUES ($1, $2, NULL, 'chat', 'manual', 'queued', $3, NULL, $4, now())",
        RunId::new().as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        ids::BOX.as_uuid(),
        ids::USER.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("a chat run needs no snapshot");

    db.drop_db().await;
}
