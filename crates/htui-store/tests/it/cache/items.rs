//! The `items` topic of `cache`.

use super::*;

/// MOD-69 plan D2: the mirror's `waiting_candidates` (three runtime reads over `item`, `run` and
/// `run_step`) answers Postgres' rows whole after a pass: a gate park, a selection park on a
/// minted item, a blocked minted item whose run is stopped (MOD-125 D2), FEAT-3 blocked behind its
/// queued run, a blocked `agy` item, and the fixture's two candidates. With that stopped run in
/// the scope, the mirror's `active_runs` answers Postgres' count, which is the scope's runs on the
/// top bar ([`RunStatus::on_top_bar`]): live, less `stopped`.
#[tokio::test]
async fn the_mirror_lists_waiting_candidates_like_postgres() {
    use htui_core::model::{
        Claim, GraphSnapshot, Isolation, ItemId, NewItem, NewRun, NewRunStep, RunMode, RunStatus,
        SnapshotGraph, SnapshotSettings, StepStatus,
    };
    use htui_core::store::ParkOutcome;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let owner = uuid::Uuid::now_v7();
    let at = Utc::now().trunc_subsecs(6);
    let new_run = |item: ItemId| NewRun {
        workspace_id: None,
        id: RunId::new(),
        project_id: ids::PROJECT_HTUI,
        item_id: item,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: GraphSnapshot {
            v: GraphSnapshot::V,
            graph: SnapshotGraph {
                id: ids::GRAPH_HTUI_FEAT,
                name: "feature".to_owned(),
                is_override: false,
                scope: None,
                revision: None,
            },
            topology: "sha256:cache".to_owned(),
            mode: RunMode::Manual,
            phases: Vec::new(),
            settings: SnapshotSettings {
                default_isolation: Isolation::Worktree,
                per_token_cap_run: None,
                per_token_cap_batch: None,
                max_fan_out: 4,
                max_agents_per_run: 8,
                max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
                max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
                max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
                runtime_changes: htui_core::model::RuntimeChanges::Ask,
            },
            scope: None,
            personas: Vec::new(),
            memory: None,
            capture: None,
            source: None,
            edges: Vec::new(),
            integrate: std::collections::BTreeMap::new(),
            toolbox: None,
        },
        repo_scope: Vec::new(),
        queued_at: at,
        batch_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    let new_step = |run: RunId, fanout_index: i32| NewRunStep {
        id: StepId::new(),
        run_id: run,
        position: 0,
        attempt: 1,
        fanout_index,
        phase_name: "implement".to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("opus".to_owned()),
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
    };
    let store = &db.store;
    let claim = |run: RunId| async move {
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, at, TimeDelta::minutes(5))
                .await
                .expect("claim_run"),
            Claim::Admitted,
            "the claim is admitted"
        );
    };
    let running = |run: RunId, fanout_index: i32| async move {
        let step = store
            .create_step(new_step(run, fanout_index))
            .await
            .expect("create_step")
            .id;
        assert!(
            store
                .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
                .await
                .expect("transition_step"),
            "pending -> running"
        );
        step
    };

    // A gate park on ANA-2.
    let gate_run = store
        .create_run(new_run(ids::HTUI_ANA_2))
        .await
        .expect("create_run")
        .id;
    claim(gate_run).await;
    let gate_step = running(gate_run, 0).await;
    assert_eq!(
        store
            .park_step(StepFence::Lease(owner), gate_step)
            .await
            .expect("park_step"),
        ParkOutcome::Parked
    );

    // A selection park on a minted item.
    let minted = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "selection".to_owned(),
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
        .expect("mint_item")
        .id;
    let selection_run = store
        .create_run(new_run(minted))
        .await
        .expect("create_run")
        .id;
    claim(selection_run).await;
    for fanout_index in [0, 1] {
        let step = running(selection_run, fanout_index).await;
        assert!(
            store
                .transition_step(step, StepStatus::Running, StepStatus::Done, at)
                .await
                .expect("transition_step"),
            "running -> done"
        );
    }
    assert!(
        store
            .transition_run(
                selection_run,
                RunStatus::Running,
                RunStatus::AwaitingApproval,
                at
            )
            .await
            .expect("transition_run")
    );
    // MOD-144: the item is not moved; its `needs you` is the run's `awaiting_approval`.

    // A blocked item whose run a workspace stop interrupted: a stopped run is live (MOD-125 D2),
    // so the mirror's run-status list names it as Postgres' does.
    let stopped = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "stopped".to_owned(),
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
        .expect("mint_item")
        .id;
    let stopped_run = store
        .create_run(new_run(stopped))
        .await
        .expect("create_run")
        .id;
    claim(stopped_run).await;
    let stopped_step = running(stopped_run, 0).await;
    assert!(
        store
            .transition_run(stopped_run, RunStatus::Running, RunStatus::Stopped, at)
            .await
            .expect("transition_run"),
        "running -> stopped"
    );
    assert!(
        store
            .transition_step(stopped_step, StepStatus::Running, StepStatus::Stopped, at)
            .await
            .expect("transition_step"),
        "running -> stopped"
    );
    assert!(
        store
            .transition(stopped, Status::Open, Status::Blocked)
            .await
            .expect("transition")
    );

    // FEAT-3 blocked behind its queued `RUN_2`: a candidate carries its queued run, not only its
    // parked ones (T2's unblock reads the first active run, blueprint H-1).
    assert!(
        store
            .transition(ids::HTUI_FEAT_3, Status::Open, Status::Blocked)
            .await
            .expect("transition")
    );

    // A blocked `agy` item.
    assert!(
        store
            .transition(ids::AGY_FIX_1, Status::Open, Status::Blocked)
            .await
            .expect("transition")
    );

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let scope = platform_scope().await;
    let mirrored = cache
        .waiting_candidates(&scope)
        .await
        .expect("mirror waiting_candidates");
    assert_eq!(
        mirrored,
        store
            .waiting_candidates(&scope)
            .await
            .expect("pg waiting_candidates"),
        "the mirror and Postgres list the same rows, whole"
    );
    assert_eq!(
        mirrored.iter().map(|row| row.item.id).collect::<Vec<_>>(),
        vec![
            ids::HTUI_ANA_1,
            ids::HTUI_ANA_2,
            ids::HTUI_FEAT_2,
            ids::HTUI_FEAT_3,
            minted,
            stopped,
            ids::HTUI_TOOL_1,
            ids::AGY_ANA_1,
            ids::AGY_FIX_1
        ],
        "ANA-1 (its close-out, MOD-135 S11), ANA-2, FEAT-2, FEAT-3, the two minted items and \
         TOOL-1 of htui, then agy's ANA-1 (its close-out) and FIX-1"
    );
    assert_eq!(
        mirrored
            .iter()
            .find(|row| row.item.id == stopped)
            .expect("the stopped item is listed")
            .runs
            .iter()
            .map(|(run, steps)| (run.id, run.status, steps.len()))
            .collect::<Vec<_>>(),
        vec![(stopped_run, RunStatus::Stopped, 1)],
        "the stopped item carries its stopped run and the run's stopped step"
    );
    let statuses: Vec<RunStatus> =
        sqlx::query_scalar("SELECT status FROM run WHERE project_id = ANY($1)")
            .bind(
                scope
                    .project_ids
                    .iter()
                    .map(|id| id.as_uuid())
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&db.pool)
            .await
            .expect("read the scope's run statuses");
    assert!(
        statuses.contains(&RunStatus::Stopped),
        "control: the scope holds a stopped run"
    );
    let active = cache.active_runs(&scope).await.expect("mirror active_runs");
    assert_eq!(
        active,
        store.active_runs(&scope).await.expect("pg active_runs"),
        "the mirror and Postgres count the top bar's runs alike"
    );
    assert_eq!(
        active,
        statuses.iter().filter(|status| status.on_top_bar()).count(),
        "the count is the scope's runs on the top bar: the stopped run is not one"
    );
    let feat_3 = mirrored
        .iter()
        .find(|row| row.item.id == ids::HTUI_FEAT_3)
        .expect("FEAT-3 is listed");
    assert_eq!(
        feat_3
            .runs
            .iter()
            .map(|(run, steps)| (run.id, run.status, steps.len()))
            .collect::<Vec<_>>(),
        vec![(ids::RUN_2, RunStatus::Queued, 1)],
        "FEAT-3 carries its queued run and the run's pending step"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-144: the mirror derives an item's state as Postgres does: the latest graph run, `cancelled`
/// skipped, by `(queued_at, id)` (SQLite's correlated subquery against Postgres' `LATERAL`), in
/// `items` (`ready`, `states`), `links`, `upstream_summaries` and `requirement_coverage`. ANA-2
/// gains a `done` run and then a later cancelled one, so a mirror that took the cancel for the
/// latest run would read it `open` (and ready) where Postgres reads it `done`; agy FIX-1 is
/// blocked by hand. With the three demo projects every [`ItemState`] is some item's.
#[tokio::test]
async fn the_mirror_derives_item_state_like_postgres() {
    use htui_core::model::{
        Claim, GraphSnapshot, Isolation, ItemId, NewRun, RunMode, RunStatus, SnapshotGraph,
        SnapshotSettings,
    };

    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;
    let at = Utc::now().trunc_subsecs(6);
    let new_run = |id: RunId, queued_at| NewRun {
        workspace_id: None,
        id,
        project_id: ids::PROJECT_HTUI,
        item_id: ids::HTUI_ANA_2,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: GraphSnapshot {
            v: GraphSnapshot::V,
            graph: SnapshotGraph {
                id: ids::GRAPH_HTUI_FEAT,
                name: "feature".to_owned(),
                is_override: false,
                scope: None,
                revision: None,
            },
            topology: "sha256:cache".to_owned(),
            mode: RunMode::Manual,
            phases: Vec::new(),
            settings: SnapshotSettings {
                default_isolation: Isolation::Worktree,
                per_token_cap_run: None,
                per_token_cap_batch: None,
                max_fan_out: 4,
                max_agents_per_run: 8,
                max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
                max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
                max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
                runtime_changes: htui_core::model::RuntimeChanges::Ask,
            },
            scope: None,
            personas: Vec::new(),
            memory: None,
            capture: None,
            edges: Vec::new(),
            source: None,
            integrate: std::collections::BTreeMap::new(),
            toolbox: None,
        },
        repo_scope: Vec::new(),
        queued_at,
        batch_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    let (done, cancelled) = (RunId::new(), RunId::new());
    store
        .create_run(new_run(done, at))
        .await
        .expect("create_run");
    assert_eq!(
        store
            .claim_run(
                done,
                ids::BOX,
                uuid::Uuid::now_v7(),
                at,
                TimeDelta::minutes(5)
            )
            .await
            .expect("claim_run"),
        Claim::Admitted
    );
    store
        .finish_run(done, RunStatus::Done, None, at)
        .await
        .expect("finish_run");
    store
        .create_run(new_run(cancelled, at + TimeDelta::seconds(1)))
        .await
        .expect("create_run");
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect("finish_run");
    assert!(
        store
            .transition(ids::AGY_FIX_1, Status::Open, Status::Blocked)
            .await
            .expect("transition")
    );

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: all_projects(),
    };

    let mut filters = vec![
        ItemFilter::default(),
        ItemFilter {
            ready: Some(true),
            ..ItemFilter::default()
        },
        ItemFilter {
            ready: Some(false),
            ..ItemFilter::default()
        },
        ItemFilter {
            states: Some(vec![ItemState::NeedsYou, ItemState::Done]),
            ..ItemFilter::default()
        },
        ItemFilter {
            states: Some(vec![ItemState::Open]),
            statuses: Some(vec![Status::Open]),
            ready: Some(true),
            ..ItemFilter::default()
        },
    ];
    filters.extend(ItemState::ALL.iter().map(|state| ItemFilter {
        states: Some(vec![*state]),
        ..ItemFilter::default()
    }));
    for filter in &filters {
        let mirrored = cache.items(&scope, filter).await.expect("cache items");
        assert_eq!(
            mirrored,
            store.items(&scope, filter).await.expect("pg items"),
            "items for {filter:?}"
        );
        if let Some([state]) = filter.states.as_deref() {
            // MOD-133 M2 E9: the demo holds no repo or integration record (plan D110), so no demo
            // item reads `landing` or `landing refused`;
            // `the_mirror_derives_the_landing_like_postgres` covers those two.
            let landing = matches!(state, ItemState::Landing | ItemState::LandRefused);
            assert_eq!(
                mirrored.is_empty(),
                landing,
                "the demo holds a `{}` item unless it is a landing state",
                state.word()
            );
            assert!(
                mirrored.iter().all(|row| row.state() == *state),
                "every row of {filter:?} reads `{}`",
                state.word()
            );
        }
    }
    let ana_2 = cache
        .items(&scope, &ItemFilter::default())
        .await
        .expect("cache items")
        .into_iter()
        .find(|row| row.id == ids::HTUI_ANA_2)
        .expect("ANA-2 is listed");
    assert_eq!(
        (ana_2.latest_run_status, ana_2.state()),
        (Some(RunStatus::Done), ItemState::Done),
        "the later cancel is skipped"
    );

    let items: [ItemId; 6] = [
        ids::HTUI_ANA_2,
        ids::HTUI_FEAT_1,
        ids::HTUI_FEAT_2,
        ids::HTUI_TOOL_1,
        ids::AGY_FIX_1,
        ids::VULKAN_FEAT_1,
    ];
    for item in items {
        assert_eq!(
            canonical(cache.links(item, 2).await.expect("cache links")),
            canonical(store.links(item, 2).await.expect("pg links")),
            "links of {item}"
        );
    }
    for root in [ids::AGY_FIX_1, ids::HTUI_FEAT_2, ids::HTUI_ANA_2] {
        for bound in [
            PromptScope::project_only(ids::PROJECT_AGY),
            PromptScope::project_only(ids::PROJECT_HTUI),
        ] {
            assert_eq!(
                cache
                    .upstream_summaries(root, 2, &bound)
                    .await
                    .expect("cache upstream_summaries"),
                store
                    .upstream_summaries(root, 2, &bound)
                    .await
                    .expect("pg upstream_summaries"),
                "upstream_summaries({root}, 2, {bound:?})"
            );
        }
    }
    assert_eq!(
        cache
            .requirement_coverage(ids::REQ_STO_1)
            .await
            .expect("cache requirement_coverage"),
        store
            .requirement_coverage(ids::REQ_STO_1)
            .await
            .expect("pg requirement_coverage"),
        "coverage rows, latest run status included"
    );

    teardown(db, &[&cache]).await;
}

/// Every column `0003_orchestration.sql` adds reaches the mirror, and the ones a projection
/// carries read back through it (MOD-4 milestone 1, blueprint §3.8).
///
/// The fixture leaves all of them at their defaults — `touched_paths` empty on every item, the
/// verify and promotion columns NULL on every step, no scope and no lease on any run — so an
/// equality against `MemStore` proves nothing about them. This writes a distinct value into each
/// one on Postgres, refreshes, and reads it back: the projected ones (`ItemSummary.touched_paths`
/// and the six `RunStepSummary` fields) through the mirror's own reads, and the three `run`
/// columns no read reaches until the five `ReadStore` run reads land, straight off the table.
#[tokio::test]
async fn the_0003_columns_reach_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let scope = platform_scope().await;
    let lease_at = Utc::now().trunc_subsecs(6);
    let repo_scope = uuid::Uuid::from_u128(0x0003_0003_0003_0003_0003_0003_0003_0003);

    sqlx::query("UPDATE item SET touched_paths = $2 WHERE id = $1")
        .bind(ids::HTUI_FEAT_1.as_uuid())
        .bind(vec!["core:src/**".to_owned(), "docs:*.md".to_owned()])
        .execute(&db.pool)
        .await
        .expect("declare an overlap set");
    sqlx::query(
        "UPDATE run_step SET verify_outcome = 'fail', verify_exit_code = 7, promoted_at = $2, \
                             exit_code = 3, selected = true, usage = '{\"in\":1}'::jsonb, \
                             gate_note = 'parked: no tests' \
          WHERE id = $1",
    )
    .bind(ids::STEP_IMPL.as_uuid())
    .bind(lease_at)
    .execute(&db.pool)
    .await
    .expect("record a verification and a promotion");
    sqlx::query(
        "UPDATE run SET repo_scope = $2::uuid[], lease_box_id = $3, lease_owner = gen_random_uuid(), \
                        lease_expires_at = $4 \
          WHERE id = $1",
    )
    .bind(ids::RUN_1.as_uuid())
    .bind(vec![repo_scope])
    .bind(db.store.this_box().as_uuid())
    .bind(lease_at)
    .execute(&db.pool)
    .await
    .expect("scope the run and take a lease on it");

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let filter = ItemFilter::default();
    let mirrored_items = cache.items(&scope, &filter).await.expect("cache items");
    assert_eq!(
        mirrored_items
            .iter()
            .find(|row| row.id == ids::HTUI_FEAT_1)
            .map(|row| row.touched_paths.clone()),
        Some(vec!["core:src/**".to_owned(), "docs:*.md".to_owned()]),
        "item.touched_paths is mirrored and projected, in order"
    );
    assert_eq!(
        mirrored_items,
        db.store.items(&scope, &filter).await.expect("pg items"),
        "and the two backends project the whole list alike"
    );

    let mirrored_runs = cache.runs(ids::HTUI_FEAT_1).await.expect("cache runs");
    let step = mirrored_runs
        .iter()
        .flat_map(|run| run.steps.iter())
        .find(|step| step.id == ids::STEP_IMPL)
        .expect("the implement step is mirrored");
    assert_eq!(
        (
            step.verify_outcome,
            step.promoted_at,
            step.exit_code,
            step.selected,
            step.usage.clone(),
            step.agent_name.as_deref(),
            step.gate_note.as_deref(),
        ),
        (
            Some(htui_core::model::VerifyOutcome::Fail),
            Some(lease_at),
            Some(3),
            Some(true),
            Some(serde_json::json!({ "in": 1 })),
            Some("claude"),
            Some("parked: no tests"),
        ),
        "the six RunStepSummary fields ANA-2 added come off the mirror, `agent_name` through the \
         `LEFT JOIN agent` that stands in for `MemStore`'s agent map"
    );
    assert_eq!(
        mirrored_runs,
        db.store.runs(ids::HTUI_FEAT_1).await.expect("pg runs"),
        "and the two backends project the whole list alike"
    );

    // `CacheStore::run` decodes all three: `repos_col` on the JSON array and `opt_ts_col` on the
    // lease stamp. The conformance read case reaches them only with an empty scope and a NULL
    // lease - "a run seeded before 0003 declares no scope" - which every decoder answers alike, so
    // this is the one place the two projections are compared with values in them.
    let mirrored_run = cache.run(ids::RUN_1).await.expect("cache run");
    assert_eq!(
        mirrored_run,
        db.store.run(ids::RUN_1).await.expect("pg run"),
        "the mirror's run row equals Postgres's, scope and lease included"
    );
    let mirrored_run = mirrored_run.expect("RUN_1 is mirrored");
    assert_eq!(
        (
            mirrored_run.repo_scope,
            mirrored_run.lease_box_id,
            mirrored_run.lease_expires_at,
        ),
        (
            vec![htui_core::model::RepoId::from(repo_scope)],
            Some(db.store.this_box()),
            Some(lease_at),
        ),
        "and it decodes to the values written, not to the empty defaults an unscoped run has"
    );

    // The storage shape underneath that read, which no projection can show: `lease_owner` is
    // deliberately not mirrored at all (plan D7).
    let row =
        sqlx::query("SELECT repo_scope, lease_box_id, lease_expires_at FROM run WHERE id = ?")
            .bind(ids::RUN_1.to_string())
            .fetch_one(cache.pool())
            .await
            .expect("the mirrored run row");
    assert_eq!(
        (
            row.try_get::<String, _>("repo_scope").expect("repo_scope"),
            row.try_get::<Option<String>, _>("lease_box_id")
                .expect("lease_box_id"),
            row.try_get::<Option<i64>, _>("lease_expires_at")
                .expect("lease_expires_at"),
        ),
        (
            format!("[\"{repo_scope}\"]"),
            Some(db.store.this_box().to_string()),
            Some(lease_at.timestamp_micros()),
        ),
        "the scope arrives as a JSON array of uuids and the lease as epoch microseconds"
    );
    assert!(
        sqlx::query("SELECT lease_owner FROM run LIMIT 1")
            .fetch_optional(cache.pool())
            .await
            .is_err(),
        "`lease_owner` is not a mirror column: a liveness token for a process that is not running"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-37 milestone 5 (R-48): `run_step.opening` (`cache_migrations/0005_run_step_opening.sql`)
/// reaches the mirror. The fixture leaves it NULL on every step, so an equality against Postgres
/// proves nothing about it: this writes it through `record_opening`, refreshes, and reads the
/// summary back off the mirror.
#[tokio::test]
async fn the_0005_opening_reaches_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    db.store
        .record_opening(ids::STEP_IMPL, StepOpening::ResumeFailed)
        .await
        .expect("record the opening");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let mirrored_runs = cache.runs(ids::HTUI_FEAT_1).await.expect("cache runs");
    let step = mirrored_runs
        .iter()
        .flat_map(|run| run.steps.iter())
        .find(|step| step.id == ids::STEP_IMPL)
        .expect("the implement step is mirrored");
    assert_eq!(
        step.opening,
        Some(StepOpening::ResumeFailed),
        "`run_step.opening` comes off the mirror"
    );
    assert_eq!(
        mirrored_runs,
        db.store.runs(ids::HTUI_FEAT_1).await.expect("pg runs"),
        "and the two backends project the whole list alike"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-146 plan D6 (blueprint F-5): `project.type` (`cache_migrations/0007_project_type.sql`)
/// reaches the mirror. Every demo project is `software`, which is also the mirror column's
/// default, so an equality against Postgres proves nothing about it: this writes another type by
/// raw SQL (the project trigger bumps `updated_at`), refreshes, and reads it off the mirror.
#[tokio::test]
async fn the_0007_project_type_reaches_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    sqlx::query("UPDATE project SET type = 'research' WHERE id = $1")
        .bind(ids::PROJECT_AGY.as_uuid())
        .execute(&db.pool)
        .await
        .expect("type the project research");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let mirrored = cache
        .project(ids::PROJECT_AGY)
        .await
        .expect("cache project")
        .expect("the project is mirrored");
    assert_eq!(
        mirrored.project_type, "research",
        "`project.type` comes off the mirror"
    );
    assert_eq!(
        Some(mirrored),
        db.store
            .project(ids::PROJECT_AGY)
            .await
            .expect("pg project"),
        "and the two backends project the row alike"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-147 D11: the offline key qualifier reads a project's kinds off the mirror
/// (`CacheStore::item_kinds`), in the order Postgres lists them (`position`, then `prefix` bytes):
/// a member's seeded five, a scope row's `WS`, nothing for a project the mirror does not hold; and
/// `Backend::item_kinds` answers offline from the mirror.
#[tokio::test]
async fn the_mirror_lists_item_kinds_like_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let mut projects = all_projects();
    projects.push(ids::PROJECT_SCOPE_PLATFORM);
    run_pass(&db.pool, &cache, &projects, &settings(&db, 20))
        .await
        .expect("one pass");

    let pg = db
        .store
        .item_kinds(ids::PROJECT_HTUI)
        .await
        .expect("pg item_kinds");
    assert_eq!(pg.len(), 5, "htui's seeded kinds");
    let mirrored = cache
        .item_kinds(ids::PROJECT_HTUI)
        .await
        .expect("cache item_kinds");
    assert_eq!(mirrored, pg, "the mirror lists htui's kinds like Postgres");
    let scope_row = cache
        .item_kinds(ids::PROJECT_SCOPE_PLATFORM)
        .await
        .expect("cache item_kinds of the scope row");
    assert_eq!(
        scope_row
            .iter()
            .map(|kind| kind.prefix.as_str())
            .collect::<Vec<_>>(),
        ["WS"],
        "the scope row's one kind"
    );
    assert_eq!(
        scope_row,
        db.store
            .item_kinds(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect("pg item_kinds of the scope row"),
        "and Postgres lists it alike"
    );
    assert!(
        cache
            .item_kinds(ProjectId::new())
            .await
            .expect("an unknown project reads")
            .is_empty(),
        "a project the mirror does not hold has no kinds"
    );

    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    assert_eq!(
        backend
            .item_kinds(ids::PROJECT_HTUI)
            .await
            .expect("an offline kinds read answers from the mirror"),
        pg,
        "the offline backend reads the mirror"
    );

    teardown(db, &[&cache]).await;
}

/// [`ScopeKeys`] with its projects in id order: Postgres answers them in no particular order.
fn keys_by_id(mut keys: ScopeKeys) -> ScopeKeys {
    keys.projects.sort_by_key(|(id, ..)| id.as_uuid());
    keys
}

/// The `(slug, prefixes)` [`ScopeKeys`] holds for `project`, if any.
fn keys_of(keys: &ScopeKeys, project: ProjectId) -> Option<(&str, Vec<&str>)> {
    keys.projects
        .iter()
        .find(|(id, ..)| *id == project)
        .map(|(_, slug, prefixes)| (slug.as_str(), prefixes.iter().map(String::as_str).collect()))
}

/// MOD-170: the waiting key qualifier's one read. Online it is one Postgres query
/// (`PgStore::waiting_keys`); offline the mirror answers it per project. Both answer alike: the
/// workspace's scope row (flagged, and listed even when not asked by id), each held project's slug
/// and kind prefixes (empty for a project with no kinds), and nothing for a project the store does
/// not hold. Without a workspace no row is flagged and the scope row is listed only when asked.
#[tokio::test]
async fn the_mirror_answers_waiting_keys_like_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let bare = ProjectId::new();
    sqlx::query("INSERT INTO project (id, slug, name, created_by) VALUES ($1, 'bare', 'Bare', $2)")
        .bind(bare.as_uuid())
        .bind(ids::USER.as_uuid())
        .execute(&db.pool)
        .await
        .expect("insert a project with no kinds");
    let unknown = ProjectId::new();
    let members = platform_scope().await.project_ids;
    let mut asked = members.clone();
    asked.extend([bare, unknown]);

    let wide = db
        .store
        .waiting_keys(Some(ids::WORKSPACE_PLATFORM), &asked)
        .await
        .expect("pg waiting_keys with a workspace");
    assert_eq!(wide.scope_row, Some(ids::PROJECT_SCOPE_PLATFORM));
    assert_eq!(
        wide.projects.len(),
        members.len() + 2,
        "members, bare and the scope row"
    );
    assert_eq!(
        keys_of(&wide, ids::PROJECT_SCOPE_PLATFORM).map(|(_, prefixes)| prefixes),
        Some(vec!["WS"]),
        "the scope row is listed with its one kind though not asked by id"
    );
    for member in &members {
        let pg_prefixes: Vec<String> = db
            .store
            .item_kinds(*member)
            .await
            .expect("pg item_kinds")
            .into_iter()
            .map(|kind| kind.prefix)
            .collect();
        let (slug, prefixes) = keys_of(&wide, *member).expect("a member is listed");
        assert_eq!(
            slug,
            db.store
                .project(*member)
                .await
                .expect("pg project")
                .expect("held")
                .slug
        );
        assert_eq!(prefixes, pg_prefixes, "in kind order, like item_kinds");
        assert!(prefixes.contains(&"FEAT"), "Platform's members share FEAT");
    }
    assert_eq!(
        keys_of(&wide, bare),
        Some(("bare", vec![])),
        "no kinds, empty prefixes"
    );
    assert_eq!(
        keys_of(&wide, unknown),
        None,
        "a project the store does not hold"
    );

    let narrow = db
        .store
        .waiting_keys(None, &asked)
        .await
        .expect("pg waiting_keys without a workspace");
    assert_eq!(narrow.scope_row, None);
    assert_eq!(narrow.projects.len(), members.len() + 1, "members and bare");
    assert_eq!(keys_of(&narrow, ids::PROJECT_SCOPE_PLATFORM), None);

    let by_id = db
        .store
        .waiting_keys(None, &[ids::PROJECT_SCOPE_PLATFORM])
        .await
        .expect("pg waiting_keys of the scope row by id");
    assert_eq!(by_id.scope_row, None, "not flagged without a workspace");
    assert_eq!(
        keys_of(&by_id, ids::PROJECT_SCOPE_PLATFORM),
        Some(("@platform", vec!["WS"]))
    );

    assert_eq!(
        db.store
            .waiting_keys(None, &[])
            .await
            .expect("an empty ask"),
        ScopeKeys::default()
    );

    let cache = open_cache(&db).await;
    let mut mirrored = all_projects();
    mirrored.extend([ids::PROJECT_SCOPE_PLATFORM, bare]);
    run_pass(&db.pool, &cache, &mirrored, &settings(&db, 20))
        .await
        .expect("one pass");
    let offline = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    // The scope row reached both ways, by id and through the workspace: listed once.
    let both_ask = vec![ids::PROJECT_SCOPE_PLATFORM, members[0]];
    let both = db
        .store
        .waiting_keys(Some(ids::WORKSPACE_PLATFORM), &both_ask)
        .await
        .expect("pg waiting_keys with the scope row asked by id too");
    assert_eq!(both.scope_row, Some(ids::PROJECT_SCOPE_PLATFORM));
    assert_eq!(both.projects.len(), 2, "the scope row once, and the member");
    for (workspace, ask, pg) in [
        (Some(ids::WORKSPACE_PLATFORM), both_ask, both),
        (Some(ids::WORKSPACE_PLATFORM), asked.clone(), wide),
        (None, asked.clone(), narrow),
        (None, vec![ids::PROJECT_SCOPE_PLATFORM], by_id),
    ] {
        assert_eq!(
            keys_by_id(
                offline
                    .waiting_keys(workspace, &ask)
                    .await
                    .expect("offline waiting_keys")
            ),
            keys_by_id(pg),
            "the mirror answers like Postgres for {workspace:?}"
        );
    }

    teardown(db, &[&cache]).await;
}

/// MOD-138 M2 D5 (`cache_migrations/0008_run_step_branch.sql`): `run_step.branch` reaches the
/// mirror. No demo step carries a decision, so an equality against Postgres proves nothing about
/// it: this writes one by raw SQL (the step trigger bumps `updated_at`), refreshes, and reads it off
/// the mirror through both reads that build a `RunStep`: `run_steps` on the done `RUN_1`, and
/// `waiting_candidates` on the queued `RUN_2` once its item, FEAT-3, is blocked. The CHECK does not
/// look at the step's status, so a pending step can carry one here.
#[tokio::test]
async fn the_0008_branch_reaches_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let branch = serde_json::json!({"deploy": true, "docs": false});
    let waiting_branch = serde_json::json!({"ship": false});

    for (step, value) in [
        (ids::STEP_IMPL, &branch),
        (ids::STEP_R2_PRD, &waiting_branch),
    ] {
        sqlx::query("UPDATE run_step SET branch = $2 WHERE id = $1")
            .bind(step.as_uuid())
            .bind(value)
            .execute(&db.pool)
            .await
            .expect("decide the step's branch");
    }
    assert!(
        db.store
            .transition(ids::HTUI_FEAT_3, Status::Open, Status::Blocked)
            .await
            .expect("transition"),
        "FEAT-3 is blocked, so its queued RUN_2 is a waiting candidate's"
    );
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let pg_steps = db.store.run_steps(ids::RUN_1).await.expect("pg run steps");
    let mirrored = cache.run_steps(ids::RUN_1).await.expect("cache run steps");
    let step = mirrored
        .iter()
        .find(|step| step.id == ids::STEP_IMPL)
        .expect("the implement step is mirrored");
    assert_eq!(
        step.branch.as_ref(),
        Some(&branch),
        "`run_step.branch` comes off the mirror"
    );
    assert_eq!(
        mirrored, pg_steps,
        "and the two backends project the steps alike"
    );
    let others = mirrored.iter().filter(|step| step.id != ids::STEP_IMPL);
    assert!(
        others.into_iter().all(|step| step.branch.is_none()),
        "an undecided step mirrors none"
    );

    let scope = platform_scope().await;
    let candidates = cache
        .waiting_candidates(&scope)
        .await
        .expect("mirror waiting_candidates");
    assert_eq!(
        candidates,
        db.store
            .waiting_candidates(&scope)
            .await
            .expect("pg waiting_candidates"),
        "the mirror and Postgres list the same candidates, steps whole"
    );
    let waiting = candidates
        .iter()
        .find(|row| row.item.id == ids::HTUI_FEAT_3)
        .expect("FEAT-3 is a waiting candidate")
        .runs
        .iter()
        .flat_map(|(_, steps)| steps)
        .find(|step| step.id == ids::STEP_R2_PRD)
        .expect("RUN_2's step rides FEAT-3's candidate");
    assert_eq!(
        waiting.branch.as_ref(),
        Some(&waiting_branch),
        "`run_step.branch` comes off the mirror through `waiting_candidates` too"
    );

    teardown(db, &[&cache]).await;
}
