//! The `runs` topic of `cache`.

use super::*;

/// Plan D106's two `RunStepSummary` fields are derived by three different projections — Rust in
/// `MemStore`, `jsonb` path in Postgres, `json_extract` in SQLite — over an **untyped** column, so
/// the third of them needs a malformed record put through it (T68, F-52).
///
/// `store::conformance::set_step_prompt_writes_digest_and_trim` covers the other two, but
/// `CacheStore` is not a `WriteStore`: the only way a record reaches the mirror is by writing it to
/// Postgres and refreshing, which is what this does. Every one of these made SQLite raise or decode
/// to the wrong type before T68 — and a raising projection fails the whole Runs read, not one row.
#[tokio::test]
async fn the_mirror_projects_a_malformed_trim_record_like_postgres() {
    use htui_core::store::WriteStore as _;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    for (record, expected) in [
        (
            json!({ "estimated_after": 35_988, "sections": [{ "trimmed": false }, { "trimmed": true }] }),
            (Some(35_988), true),
        ),
        (json!({ "estimated_after": "34000" }), (None, false)),
        (json!({ "estimated_after": 35_988.5 }), (None, false)),
        (json!({ "estimated_after": 35_988.0_f64 }), (None, false)),
        (
            json!({ "estimated_after": 3_000_000_000_i64 }),
            (None, false),
        ),
        (
            json!({ "sections": { "a": { "trimmed": true } } }),
            (None, false),
        ),
        (json!({ "sections": { "trimmed": true } }), (None, false)),
        (
            json!({ "sections": [[{ "trimmed": true }]] }),
            (None, false),
        ),
        (
            json!({ "sections": [5, { "trimmed": true }] }),
            (None, true),
        ),
        (
            json!({ "sections": [{ "trimmed": "nope" }] }),
            (None, false),
        ),
        (json!({ "sections": [{ "trimmed": 1 }] }), (None, false)),
        (
            json!({ "sections": [{ "trimmed": [true] }] }),
            (None, false),
        ),
        (json!({ "sections": [5, "x"] }), (None, false)),
        (json!({}), (None, false)),
    ] {
        db.store
            .set_step_prompt(StepFence::Unleased, ids::STEP_IMPL, "dead", &record)
            .await
            .expect("the Postgres write lands");
        run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
            .await
            .expect("a pass re-mirrors the step");

        let figures = |runs: &[htui_core::model::RunSummary]| {
            runs.iter()
                .flat_map(|run| run.steps.iter())
                .find(|step| step.id == ids::STEP_IMPL)
                .map(|step| (step.prompt_tokens, step.trimmed))
        };
        let mirrored = figures(&cache.runs(ids::HTUI_FEAT_1).await.expect("cache runs"));
        assert_eq!(
            mirrored,
            figures(&db.store.runs(ids::HTUI_FEAT_1).await.expect("pg runs")),
            "the mirror and Postgres project {record} alike"
        );
        assert_eq!(
            mirrored,
            Some(expected),
            "and both project {record} as {expected:?}"
        );
        assert_eq!(
            mirrored,
            Some(htui_core::model::prompt_summary(Some(&record))),
            "and that is what `prompt_summary` answers too"
        );
    }

    teardown(db, &[&cache]).await;
}

/// MOD-130 M4 T1 (D7, P2): the offline `runs` names each run's target and the level that chose it
/// off the mirror, as Postgres does: a run on a docker target chosen by its project, a run on the
/// seeded `local` target by default, and a run with no target (`None` for all three). The target
/// rows ride the pass (`target` is mirrored since cache `0014`).
#[tokio::test]
async fn the_mirror_runs_name_their_target_like_postgres() {
    use htui_core::model::{
        GraphSnapshot, Isolation, NewRun, ResolvedTarget, RunMode, RunStatus, SnapshotGraph,
        SnapshotSettings, TargetSource,
    };

    let Some(db) = common::demo_db().await else {
        return;
    };
    let at = Utc::now().trunc_subsecs(6);
    let docker = db
        .store
        .create_target(docker_target("mirror docker"))
        .await
        .expect("create the docker target");
    let new_run = |target: Option<ResolvedTarget>| NewRun {
        workspace_id: None,
        id: RunId::new(),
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
            source: None,
            edges: Vec::new(),
            integrate: std::collections::BTreeMap::new(),
            toolbox: None,
        },
        repo_scope: Vec::new(),
        queued_at: at,
        batch_id: None,
        target,
        parent_run_id: None,
        parent_step_id: None,
    };
    // A live run holds its item, so each run is cancelled before the next is queued.
    let queue = |request: NewRun| async {
        let run = db.store.create_run(request).await.expect("create_run");
        assert!(
            db.store
                .transition_run(run.id, RunStatus::Queued, RunStatus::Cancelled, at)
                .await
                .expect("transition_run"),
            "queued -> cancelled"
        );
        run.id
    };
    let on_docker = queue(new_run(Some(ResolvedTarget {
        target: docker.id,
        source: TargetSource::Project,
    })))
    .await;
    let on_local = queue(new_run(Some(ResolvedTarget {
        target: htui_core::seed::LOCAL_TARGET_ID,
        source: TargetSource::Default,
    })))
    .await;
    let chat = queue(new_run(None)).await;

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass");

    let mirrored = cache.runs(ids::HTUI_ANA_2).await.expect("cache runs");
    assert_eq!(
        mirrored,
        db.store.runs(ids::HTUI_ANA_2).await.expect("pg runs"),
        "the mirror answers the item's runs as Postgres does"
    );
    let triple = |run: RunId| {
        mirrored
            .iter()
            .find(|r| r.id == run)
            .map(|r| (r.target_id, r.target_name.clone(), r.target_source))
    };
    assert_eq!(
        triple(on_docker),
        Some((
            Some(docker.id),
            Some("mirror docker".to_owned()),
            Some(TargetSource::Project)
        ))
    );
    assert_eq!(
        triple(on_local),
        Some((
            Some(htui_core::seed::LOCAL_TARGET_ID),
            Some(htui_core::seed::LOCAL_TARGET_NAME.to_owned()),
            Some(TargetSource::Default)
        ))
    );
    assert_eq!(triple(chat), Some((None, None, None)));

    teardown(db, &[&cache]).await;
}

/// MOD-72 review M2: the mirror's `json_type` guard (blueprint E3) against the `tool_kind` shapes
/// the fixture lacks. `store::conformance::tool_call_counts_group_by_step_and_kind` runs on Mem and
/// Postgres only, and the mirror's read case sees the fixture's one `read`; so this writes the
/// shapes to Postgres, refreshes, and reads them back. A bare `json_extract` would hand back the
/// integer 7, which fails the whole read rather than counting as `other`.
#[tokio::test]
async fn the_mirror_counts_tool_calls_like_postgres() {
    use htui_core::model::ToolCallCount;

    let Some(db) = common::demo_db().await else {
        return;
    };

    // Two finished steps of `FEAT-1`'s run; its plan step keeps the fixture's one `read`.
    let call = EventKind::ToolCall;
    let rows = [
        (ids::STEP_IMPL, call, json!({ "tool_kind": "execute" })),
        // A result names its call's kind too, so a kind-blind count would say 3.
        (
            ids::STEP_IMPL,
            EventKind::ToolResult,
            json!({ "status": "completed", "tool_kind": "execute" }),
        ),
        (ids::STEP_IMPL, call, json!({ "tool_kind": "execute" })),
        (ids::STEP_IMPL, call, json!({ "tool_kind": "read" })),
        (ids::STEP_IMPL, call, json!({ "title": "no kind at all" })),
        (ids::STEP_REVIEW, call, json!({ "tool_kind": "edit" })),
        (ids::STEP_REVIEW, call, json!({ "tool_kind": null })),
        (ids::STEP_REVIEW, call, json!({ "tool_kind": 7 })),
    ];
    for (seq, (step, kind, payload)) in (0..).zip(rows) {
        sqlx::query(
            "INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id, \
                                        payload, at) \
             VALUES ($1, $2, 0, $3, 'agent', $4, $5, $6)",
        )
        .bind(step.as_uuid())
        .bind(seq)
        .bind(kind.as_str())
        .bind(format!("call-{seq}"))
        .bind(&payload)
        .bind(fixtures::demo_at(3, i64::from(seq)))
        .execute(&db.pool)
        .await
        .expect("insert a tool event");
    }

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let count = |step, tool_kind: &str, calls| ToolCallCount {
        step,
        tool_kind: tool_kind.to_owned(),
        calls,
    };
    let mut expected = vec![
        count(ids::STEP_PLAN, "read", 1),
        count(ids::STEP_IMPL, "execute", 2),
        count(ids::STEP_IMPL, "read", 1),
        count(ids::STEP_IMPL, "other", 1),
        count(ids::STEP_REVIEW, "edit", 1),
        count(ids::STEP_REVIEW, "other", 2),
    ];
    ToolCallCount::sort_canonical(&mut expected);
    let mirrored = cache
        .tool_call_counts(ids::HTUI_FEAT_1)
        .await
        .expect("the mirror reads every shape");
    assert_eq!(
        mirrored,
        db.store
            .tool_call_counts(ids::HTUI_FEAT_1)
            .await
            .expect("pg tool_call_counts"),
        "the mirror and Postgres count alike"
    );
    assert_eq!(mirrored, expected);

    teardown(db, &[&cache]).await;
}

/// MOD-136 S5: a coordinator turn is mirrored, as every run kind is, but the mirror's
/// `active_runs` leaves it out as Postgres' does, while a free-standing chat run counts in both.
#[tokio::test]
async fn a_mirrored_coordinator_turn_is_not_an_active_run() {
    use htui_core::model::{ChatRunSpec, CoordinatorOwner, CoordinatorRunSpec, RunKind};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let scope = platform_scope().await;
    let store = &db.store;
    let baseline = store.active_runs(&scope).await.expect("pg active_runs");

    let turn = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    store
        .start_coordinator_run(&turn)
        .await
        .expect("start_coordinator_run");
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert_eq!(
        cache
            .run(turn.run_id)
            .await
            .expect("mirror run")
            .map(|run| (run.kind, run.item_id)),
        Some((RunKind::Coordinator, None)),
        "the mirror holds the turn, item-less"
    );
    assert_eq!(
        store.active_runs(&scope).await.expect("pg active_runs"),
        baseline,
        "Postgres does not count the turn"
    );
    assert_eq!(
        cache.active_runs(&scope).await.expect("mirror active_runs"),
        baseline,
        "nor does the mirror"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    store.start_chat_run(&chat).await.expect("start_chat_run");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("a second pass");
    assert_eq!(
        (
            store.active_runs(&scope).await.expect("pg active_runs"),
            cache.active_runs(&scope).await.expect("mirror active_runs"),
        ),
        (baseline + 1, baseline + 1),
        "a chat run on the same project counts in both"
    );
    teardown(db, &[&cache]).await;
}

/// MOD-130 M2 R1 L4: a run's target (`run.target_id`, `run.target_source`, the mirror's
/// `0014_execution_targets.sql`) round-trips: `create_run` on Postgres with a resolved target,
/// one pass, and the mirror's `run(id)` answers the Postgres row's pair.
#[tokio::test]
async fn a_runs_target_reaches_the_mirror() {
    use htui_core::model::{
        GraphSnapshot, Isolation, NewRun, ResolvedTarget, RunMode, SnapshotGraph, SnapshotSettings,
        TargetSource,
    };

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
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
                source: None,
                edges: Vec::new(),
                integrate: std::collections::BTreeMap::new(),
                toolbox: None,
            },
            repo_scope: Vec::new(),
            queued_at: Utc::now().trunc_subsecs(6),
            batch_id: None,
            target: Some(ResolvedTarget {
                target: htui_core::seed::LOCAL_TARGET_ID,
                source: TargetSource::Project,
            }),
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create_run");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let pg = db
        .store
        .run(run.id)
        .await
        .expect("pg run")
        .expect("the run is on Postgres");
    assert_eq!(
        (pg.target_id, pg.target_source),
        (
            Some(htui_core::seed::LOCAL_TARGET_ID),
            Some(TargetSource::Project)
        ),
        "control: Postgres recorded the target"
    );
    let mirrored = cache
        .run(run.id)
        .await
        .expect("cache run")
        .expect("the run is mirrored");
    assert_eq!(
        (mirrored.target_id, mirrored.target_source),
        (pg.target_id, pg.target_source),
        "`run.target_id` and `run.target_source` come off the mirror"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-143 T1 (S1, S2, S4): a child run's parent pair (`run.parent_run_id`,
/// `run.parent_step_id`, the mirror's `0015_subgraph_runs.sql`) round-trips: a `subgraph` step
/// on `RUN_1`, a child run of ANA-2 under it through `create_run` on Postgres, one pass, and the
/// mirror's `run(id)` and `runs(item)` answer the Postgres pair. Moved to `waiting`, the child is
/// still on the top bar and its item reads `running` in both backends.
#[tokio::test]
async fn a_child_runs_parent_link_reaches_the_mirror() {
    use htui_core::model::{
        GraphSnapshot, Isolation, NewRun, NewRunStep, RunMode, RunStatus, SnapshotGraph,
        SnapshotSettings,
    };

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let step = db
        .store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_1,
            position: 50,
            attempt: 1,
            fanout_index: 0,
            phase_name: "children".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Subgraph,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("a subgraph step on RUN_1")
        .id;
    let child = db
        .store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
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
                source: None,
                edges: Vec::new(),
                integrate: std::collections::BTreeMap::new(),
                toolbox: None,
            },
            repo_scope: Vec::new(),
            queued_at: Utc::now().trunc_subsecs(6),
            batch_id: None,
            target: None,
            parent_run_id: Some(ids::RUN_1),
            parent_step_id: Some(step),
        })
        .await
        .expect("create_run of a child");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let mirrored = cache
        .run(child.id)
        .await
        .expect("cache run")
        .expect("the child is mirrored");
    assert_eq!(
        (mirrored.parent_run_id, mirrored.parent_step_id),
        (Some(ids::RUN_1), Some(step)),
        "`run.parent_run_id` and `run.parent_step_id` come off the mirror"
    );
    assert_eq!(mirrored, child, "the whole row matches Postgres's answer");
    let summaries = cache.runs(ids::HTUI_ANA_2).await.expect("cache runs");
    assert_eq!(
        summaries,
        db.store.runs(ids::HTUI_ANA_2).await.expect("pg runs"),
        "the two backends project the Runs list alike"
    );
    assert!(
        summaries.iter().any(|run| run.id == child.id
            && run.parent_run_id == Some(ids::RUN_1)
            && run.parent_step_id == Some(step)),
        "the Runs list carries the pair"
    );

    sqlx::query("UPDATE run SET status = 'waiting' WHERE id = $1")
        .bind(child.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("park the child at a subgraph node");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("a second pass");
    assert_eq!(
        cache
            .run(child.id)
            .await
            .expect("cache run")
            .map(|run| run.status),
        Some(RunStatus::Waiting),
        "the mirror holds the waiting status"
    );
    let scope = platform_scope().await;
    let active = cache.active_runs(&scope).await.expect("mirror active_runs");
    assert_eq!(
        active,
        db.store.active_runs(&scope).await.expect("pg active_runs"),
        "the mirror and Postgres count the top bar's runs alike"
    );
    let filter = ItemFilter {
        states: Some(vec![ItemState::Running]),
        ..ItemFilter::default()
    };
    let running = cache.items(&scope, &filter).await.expect("cache items");
    assert_eq!(
        running,
        db.store.items(&scope, &filter).await.expect("pg items"),
        "the two backends derive the same `running` items"
    );
    assert!(
        running.iter().any(|item| item.id == ids::HTUI_ANA_2),
        "an item over a waiting run reads `running` (S2), got {:?}",
        running.iter().map(|item| item.id).collect::<Vec<_>>()
    );

    teardown(db, &[&cache]).await;
}

/// MOD-139 M1 (`cache_migrations/0010_divided_fanout.sql`): `run_step.role`, `parent_step_id` and
/// `node_key` reach the mirror. No demo step is anything but an ordinary step, so this writes a
/// planner, a part under it and a stage on `RUN_1` through `create_step`, refreshes, and reads the
/// three off the mirror; every fixture step still reads `Step` with no parent and no key.
#[tokio::test]
async fn the_0010_step_role_reaches_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let new = |position: i32, role: StepRole, parent: Option<StepId>, key: Option<&str>| {
        htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_1,
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: None,
            model: None,
            role,
            parent_step_id: parent,
            node_key: key.map(str::to_owned),
        }
    };
    let planner = db
        .store
        .create_step(new(50, StepRole::Planner, None, None))
        .await
        .expect("a planner step");
    let part = db
        .store
        .create_step(new(
            51,
            StepRole::Part,
            Some(planner.id),
            Some("implement/api"),
        ))
        .await
        .expect("a part step");
    let stage = db
        .store
        .create_step(new(-1, StepRole::Stage, None, Some("collect")))
        .await
        .expect("a stage step");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let pg_steps = db.store.run_steps(ids::RUN_1).await.expect("pg run steps");
    let mirrored = cache.run_steps(ids::RUN_1).await.expect("cache run steps");
    assert_eq!(
        mirrored, pg_steps,
        "the two backends project the steps alike"
    );
    for written in [&planner, &part, &stage] {
        let row = mirrored
            .iter()
            .find(|step| step.id == written.id)
            .expect("the written step is mirrored");
        assert_eq!(
            (row.role, row.parent_step_id, row.node_key.as_deref()),
            (
                written.role,
                written.parent_step_id,
                written.node_key.as_deref()
            ),
            "role, parent and node key come off the mirror"
        );
    }
    assert_eq!(
        (part.role, part.parent_step_id, part.node_key.as_deref()),
        (StepRole::Part, Some(planner.id), Some("implement/api")),
        "Postgres stored what was asked"
    );
    let fixture = mirrored
        .iter()
        .filter(|step| ![planner.id, part.id, stage.id].contains(&step.id));
    assert!(
        fixture.into_iter().all(|step| step.role == StepRole::Step
            && step.parent_step_id.is_none()
            && step.node_key.is_none()),
        "every fixture step is an ordinary step"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-139 M1 (plan D2): `run_plan` is mirrored on its own `updated_at` cursor. A plan written to
/// Postgres through `insert_run_plan` reads back off the mirror, and after its status moves (raw
/// SQL, as M2's admission will; `trg_run_plan_updated_at` moves `updated_at`) the next pass
/// carries the new status and refs.
#[tokio::test]
async fn the_0010_run_plan_reaches_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let leased: bool = sqlx::query_scalar("SELECT lease_owner IS NOT NULL FROM run WHERE id = $1")
        .bind(ids::RUN_1.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("RUN_1's lease");
    assert!(
        !leased,
        "the fixture's RUN_1 is unleased, so StepFence::Unleased passes"
    );
    let planner = db
        .store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_1,
            position: 60,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Planner,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("a planner step");
    let plan = db
        .store
        .insert_run_plan(
            StepFence::Unleased,
            NewRunPlan {
                id: RunPlanId::new(),
                run_id: ids::RUN_1,
                revision: 0,
                planner_step_id: planner.id,
                scope: PlanScope::Parts,
                base_position: 61,
                body: json!({"parts": [{"key": "api"}]}),
                digest: "sha256:mirror".to_owned(),
            },
        )
        .await
        .expect("a proposed plan");
    assert_eq!(
        (plan.status, plan.base_refs.as_ref()),
        (PlanStatus::Proposed, None),
        "inserted as proposed, with no refs"
    );
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the first pass");
    let pg_plans = db.store.run_plans(ids::RUN_1).await.expect("pg run plans");
    assert_eq!(
        pg_plans,
        vec![plan.clone()],
        "Postgres answers the one plan"
    );
    assert_eq!(
        cache.run_plans(ids::RUN_1).await.expect("cache run plans"),
        pg_plans,
        "the mirror answers the plan as Postgres does"
    );

    let refs = json!({"r": "abc"});
    sqlx::query("UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1")
        .bind(plan.id.as_uuid())
        .bind(&refs)
        .execute(&db.pool)
        .await
        .expect("admit the plan");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the second pass");
    let mirrored = cache.run_plans(ids::RUN_1).await.expect("cache run plans");
    assert_eq!(mirrored.len(), 1, "still the one revision");
    assert_eq!(
        (mirrored[0].status, mirrored[0].base_refs.as_ref()),
        (PlanStatus::Admitted, Some(&refs)),
        "the status move rode updated_at to the mirror"
    );
    assert!(
        mirrored[0].updated_at > plan.updated_at,
        "the trigger moved updated_at"
    );
    assert_eq!(
        mirrored,
        db.store.run_plans(ids::RUN_1).await.expect("pg run plans"),
        "the two backends agree after the move"
    );
    assert!(
        cache
            .run_plans(RunId::new())
            .await
            .expect("an unknown run")
            .is_empty(),
        "an unknown run has no plans"
    );

    teardown(db, &[&cache]).await;
}

/// `run_step_tree` is the seventeenth mirrored table, and — having no `updated_at` of its own —
/// it rides its parent step's, exactly as `run_step_commit` does (ANA-2 §4.6, plan D9).
///
/// **This is the milestone's gate on the mirror carrying the two step-child tables at all** (T1
/// audit A-6): `trees_and_commits_read_back` is a totality case over a fixture with no
/// `run_step_tree` and no `run_step_commit` row, and both of its row-content twins are
/// `WriteStore` cases a read-only `CacheStore` cannot run. So this test asserts rows, not
/// emptiness — a mirror that refreshes nothing must fail it.
///
/// Blueprint F-F is the trap it exists for: `run_pass`'s table match used to end in a `_ =>`
/// arm, so a `run_step_tree` added to the cursor list alone would have been handed to
/// `refresh_run_step_commit`, which compiles, refreshes nothing, and leaves every read empty.
///
/// The passes run with **zero overlap** so the middle leg is deterministic: the §4.4 visibility
/// window would otherwise re-fetch a step whose `updated_at` is merely close to the high-water
/// mark, and "the tree moved but its step did not" would prove nothing.
#[tokio::test]
async fn run_step_tree_refreshes_off_its_parent_step() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let sharp = RefreshSettings {
        overlap: std::time::Duration::ZERO,
        ..settings(&db, 20)
    };

    // The fixture has no `repo` row (blueprint F-P), and both tables key on one.
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, 'core', true) RETURNING id",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("a repo for the trees to key on");
    sqlx::query(
        "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
         VALUES ($1, $2, 'worktree', '/w/htui-feat-1', 'a1b2c3', false)",
    )
    .bind(ids::STEP_IMPL.as_uuid())
    .bind(repo)
    .execute(&db.pool)
    .await
    .expect("isolate the implement step");
    sqlx::query(
        "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
         VALUES ($1, $2, 'a1b2c3', 'd4e5f6')",
    )
    .bind(ids::STEP_IMPL.as_uuid())
    .bind(repo)
    .execute(&db.pool)
    .await
    .expect("record what the step committed");

    run_pass(&db.pool, &cache, &all_projects(), &sharp)
        .await
        .expect("the first pass");

    let mirrored = cache.step_trees(ids::STEP_IMPL).await.expect("cache trees");
    assert_eq!(
        mirrored,
        db.store.step_trees(ids::STEP_IMPL).await.expect("pg trees"),
        "the tree reaches the mirror and reads back as Postgres reads it"
    );
    assert_eq!(
        mirrored
            .iter()
            .map(|tree| (
                tree.mode,
                tree.path.as_str(),
                tree.base_ref.as_str(),
                tree.dirty
            ))
            .collect::<Vec<_>>(),
        vec![(
            htui_core::model::Isolation::Worktree,
            "/w/htui-feat-1",
            "a1b2c3",
            false
        )],
        "and it is a row, not an empty answer that would pass against a mirror of nothing"
    );
    assert_eq!(
        cache
            .step_commits(ids::STEP_IMPL)
            .await
            .expect("cache commits"),
        db.store
            .step_commits(ids::STEP_IMPL)
            .await
            .expect("pg commits"),
        "`run_step_commit` is mirrored on the same terms and has never had a row to prove it"
    );
    assert!(
        cache
            .step_trees(ids::STEP_PLAN)
            .await
            .expect("cache trees")
            .is_empty(),
        "a step with no tree is empty, not the previous step's answer"
    );

    // The tree alone moves: its parent step's `updated_at` does not, so the pass does not see it.
    sqlx::query(
        "UPDATE run_step_tree SET dirty = true, base_ref = '999999' WHERE run_step_id = $1",
    )
    .bind(ids::STEP_IMPL.as_uuid())
    .execute(&db.pool)
    .await
    .expect("dirty the tree behind the cursor's back");
    run_pass(&db.pool, &cache, &all_projects(), &sharp)
        .await
        .expect("the blind pass");
    assert_eq!(
        cache
            .step_trees(ids::STEP_IMPL)
            .await
            .expect("cache trees")
            .first()
            .map(|tree| (tree.base_ref.clone(), tree.dirty)),
        Some(("a1b2c3".to_owned(), false)),
        "a tree has no timestamp of its own, so nothing about it alone advances a cursor"
    );

    // Touch the step: the `BEFORE UPDATE` trigger moves `updated_at`, and the tree rides it.
    sqlx::query("UPDATE run_step SET model = 'opus-2' WHERE id = $1")
        .bind(ids::STEP_IMPL.as_uuid())
        .execute(&db.pool)
        .await
        .expect("touch the parent step");
    run_pass(&db.pool, &cache, &all_projects(), &sharp)
        .await
        .expect("the riding pass");
    assert_eq!(
        cache
            .step_trees(ids::STEP_IMPL)
            .await
            .expect("cache trees")
            .first()
            .map(|tree| (tree.base_ref.clone(), tree.dirty)),
        Some(("999999".to_owned(), true)),
        "once the step moves, the tree is re-upserted whole"
    );

    teardown(db, &[&cache]).await;
}
