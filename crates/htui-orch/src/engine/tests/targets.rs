//! Where a run's work executes: the target cascade, other boxes and the refusals it names.

use super::*;

/// MOD-130 M2 D3, D5, D6, D11: each level, set alone to the local target (the only runnable
/// one), answers, and the run records it as its source.
#[tokio::test]
async fn enqueue_names_the_level_that_answered() {
    use htui_core::model::TargetSource;
    let local = htui_core::seed::LOCAL_TARGET_ID;

    // Item: `item.target_id`, through the item's version path.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let row = harness.orch.item(ids::HTUI_FEAT_3).await;
        harness
            .orch
            .store
            .update_item(
                row.id,
                row.version,
                ItemPatch {
                    target_id: Some(Some(local)),
                    author_id: row.created_by,
                    reason: "a test's target".to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await
            .expect("the item's version is current");
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&harness, run).await.1,
            Some(TargetSource::Item),
            "item"
        );
    }

    // Workflow: the resolved graph's `target_id`.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let graph = harness
            .orch
            .store
            .resolve_graph(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .expect("FEAT-3 resolves to a graph")
            .graph;
        let set = harness
            .orch
            .store
            .set_graph_target(graph.id, graph.updated_at, Some(local))
            .await
            .expect("the graph accepts the target");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&harness, run).await.1,
            Some(TargetSource::Workflow),
            "workflow"
        );
    }

    // Project: the item's own project row.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        set_project_target(&harness, ids::PROJECT_HTUI, Some(local)).await;
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(
                ids::HTUI_FEAT_3,
                RunMode::Manual,
                None,
                Some(ids::WORKSPACE_PLATFORM),
            )
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&harness, run).await.1,
            Some(TargetSource::Project),
            "project, over the workspace level left unset"
        );
    }

    // Workspace: the scope row of the run's workspace (D6).
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        set_project_target(&harness, ids::PROJECT_SCOPE_PLATFORM, Some(local)).await;
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(
                ids::HTUI_FEAT_3,
                RunMode::Manual,
                None,
                Some(ids::WORKSPACE_PLATFORM),
            )
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&harness, run).await.1,
            Some(TargetSource::Workspace),
            "workspace"
        );
        // Without a workspace the level is skipped (D6).
        let other = Harness::new().await;
        other.free_feat_3().await;
        set_project_target(&other, ids::PROJECT_SCOPE_PLATFORM, Some(local)).await;
        harness_engine!(other.orch, engine);
        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&other, run).await.1,
            Some(TargetSource::Default),
            "no workspace, no workspace level"
        );
    }

    // A scope-row item: its project row is the workspace level (D5).
    {
        let harness = Harness::new().await;
        set_project_target(&harness, ids::PROJECT_SCOPE_PLATFORM, Some(local)).await;
        let item = harness
            .orch
            .store
            .mint_item(htui_core::model::NewItem {
                id: htui_core::model::ItemId::new(),
                project_id: ids::PROJECT_SCOPE_PLATFORM,
                kind_id: ids::KIND_SCOPE_PLATFORM_WS,
                title: "a workspace item".to_owned(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: harness.orch.user(),
                box_id: Some(harness.orch.box_id()),
            })
            .await
            .expect("the scope row takes items");
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(item.id, RunMode::Manual, None, None)
            .await
            .expect("the scope row's graph resolves");
        assert_eq!(
            recorded_target(&harness, run).await.1,
            Some(TargetSource::Workspace),
            "a scope-row item answers as `workspace`, never `project`"
        );
    }

    // Settings: `app_setting.default_target`, read into the engine's `app` map.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let set = harness
            .orch
            .store
            .set_default_target(Some(local), None)
            .await
            .expect("the default is set");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
        // `fake_parts` reads `app` when the engine is built: after the write.
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("FEAT-3 resolves");
        assert_eq!(
            recorded_target(&harness, run).await,
            (
                Some(local),
                Some(TargetSource::Settings),
                harness.orch.box_id()
            ),
            "settings"
        );
    }
}

/// MOD-130 M2 D7: the target is recorded at enqueue and never updated, so a cascade edit
/// after it moves no queued run.
#[tokio::test]
async fn a_cascade_edit_moves_no_queued_run() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let local = htui_core::seed::LOCAL_TARGET_ID;
    set_project_target(&harness, ids::PROJECT_HTUI, Some(local)).await;
    harness_engine!(harness.orch, engine);
    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("FEAT-3 resolves");
    let before = recorded_target(&harness, run).await;
    assert_eq!(
        before.1,
        Some(htui_core::model::TargetSource::Project),
        "control"
    );

    set_project_target(&harness, ids::PROJECT_HTUI, None).await;
    assert_eq!(
        harness
            .orch
            .store
            .run(run)
            .await
            .expect("MemStore never fails a read")
            .map(|row| row.status),
        Some(RunStatus::Queued),
        "the run is still queued"
    );
    assert_eq!(recorded_target(&harness, run).await, before);
}

/// MOD-130 M3 T4: a `docker` target bound to a fresh child box of the harness box, probed
/// (`set_target_probed`), the child declaring `child_tags`, the harness box declaring `docker`
/// beside its `gpu`, and the htui project's level set to the target. Answers the child box and
/// the target.
async fn child_box_target(
    harness: &Harness,
    child_tags: &[&str],
) -> (htui_core::model::BoxId, htui_core::model::TargetId) {
    let store = &harness.orch.store;
    let here = harness.orch.box_id();
    let docker = store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "child docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    let child = htui_core::model::BoxId::new();
    store
        .attach_child_box(htui_core::model::NewChildBox {
            id: child,
            parent: here,
            hostname: "child-box".to_owned(),
            target: docker.id,
        })
        .await
        .expect("the harness box takes a child");
    assert!(
        store.set_target_probed(docker.id, harness.orch.clock.now()),
        "the target exists"
    );
    let machine = store
        .boxes()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|record| record.row.id == here)
        .expect("the harness box is the user's")
        .row;
    let outcome = store
        .edit_box(
            here,
            machine.edit_version,
            BoxEdit {
                declared_tags: Some(vec!["gpu".to_owned(), "docker".to_owned()]),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the harness box accepts the edit");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
    let outcome = store
        .edit_box(
            child,
            0,
            BoxEdit {
                declared_tags: Some(child_tags.iter().map(|tag| (*tag).to_owned()).collect()),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the child accepts the edit");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
    set_project_target(harness, ids::PROJECT_HTUI, Some(docker.id)).await;
    (child, docker.id)
}

/// MOD-130 M3 T4: an enabled `agent_box` row of `agent` on `box_id`, never probed.
async fn enable_agent_on(
    harness: &Harness,
    agent: htui_core::model::AgentId,
    box_id: htui_core::model::BoxId,
) {
    harness
        .orch
        .store
        .upsert_agent_box(&htui_core::model::AgentBox {
            agent_id: agent,
            box_id,
            enabled: true,
            version: None,
            path: None,
            probed_at: None,
            quota: None,
            quota_at: None,
            updated_at: harness.orch.clock.now(),
            probe: None,
        })
        .await
        .expect("the box takes the row");
}

/// MOD-130 M3 P1 (regression): a local run names no driver, since its target box drives it.
#[tokio::test]
async fn a_local_run_names_no_driver() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("FEAT-3 resolves");
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.executing_box_id, None);
    assert_eq!(row.target_box_id, harness.orch.box_id());
}

/// MOD-43 M1: the demo, and a second machine of this user, `SECOND`, a copy of the fixture
/// box (so it has its tags) with no checkout of anything. Answers the harness and the box.
async fn harness_with_second_machine() -> (Harness, htui_core::model::BoxId) {
    let mut orch = FakeOrchestrator::demo();
    let mut data = htui_core::fixtures::demo_data();
    let second = htui_core::model::BoxId::new();
    let mut row = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    row.id = second;
    row.hostname = "SECOND".to_owned();
    data.boxes.push(row);
    orch.store = MemStore::from_demo(data).with_clock(std::sync::Arc::new(orch.clock.clone()));
    let harness = Harness { orch };
    harness.free_feat_3().await;
    (harness, second)
}

/// MOD-43 M1 (P7): a checkout of `repo` on `box_id`.
async fn checkout_on(harness: &Harness, repo: RepoId, box_id: htui_core::model::BoxId) {
    harness
        .orch
        .store
        .upsert_repo_box_path(&htui_core::model::RepoBoxPath {
            repo_id: repo,
            box_id,
            local_path: "/src/htui".to_owned(),
            updated_at: harness.orch.clock.now(),
        })
        .await
        .expect("both rows exist");
}

/// MOD-43 M1: the item's notes and status, to show a refusal wrote nothing (or did).
async fn notes_and_status(harness: &Harness, item: htui_core::model::ItemId) -> (usize, Status) {
    let notes = harness
        .orch
        .store
        .notes(item)
        .await
        .expect("MemStore never fails a read")
        .len();
    (notes, harness.orch.item(item).await.status)
}

/// MOD-43 M1 (P6): a run picked for another machine is queued on it, driven by it, recorded
/// as `picked`, and only that machine claims it.
#[tokio::test]
async fn enqueue_on_another_box_queues_the_run_for_it() {
    let (harness, second) = harness_with_second_machine().await;
    let repo = harness.add_primary_repo().await;
    checkout_on(&harness, repo, second).await;
    let here = harness.orch.box_id();
    let target = harness
        .orch
        .store
        .box_target(second)
        .await
        .expect("SECOND is this user's machine");
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(second))
        .await
        .expect("SECOND runs FEAT-3")
        .id;
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.target_box_id, second, "the work runs on SECOND");
    assert_eq!(row.executing_box_id, None, "SECOND drives it");
    assert_eq!(row.driver(), second);
    assert_eq!(
        recorded_target(&harness, run).await,
        (
            Some(target.id),
            Some(htui_core::model::TargetSource::Picked),
            second
        )
    );

    let now = harness.orch.clock.now();
    let ttl = TimeDelta::days(1);
    assert_eq!(
        harness
            .orch
            .store
            .claim_run(run, here, harness.orch.owner(), now, ttl)
            .await
            .expect("MemStore claims"),
        htui_core::model::Claim::NotClaimable,
        "this box does not drive it"
    );
    assert_eq!(
        harness
            .orch
            .store
            .claim_run(run, second, harness.orch.owner(), now, ttl)
            .await
            .expect("MemStore claims"),
        htui_core::model::Claim::Admitted,
        "SECOND claims it"
    );
}

/// MOD-43 M1 (P5): a cascade level that names another machine's `local` target queues the run
/// for that machine, from that level.
#[tokio::test]
async fn a_cascaded_local_target_on_another_box_queues_for_it() {
    let (harness, second) = harness_with_second_machine().await;
    let target = harness
        .orch
        .store
        .box_target(second)
        .await
        .expect("SECOND is this user's machine");
    set_project_target(&harness, ids::PROJECT_HTUI, Some(target.id)).await;
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("SECOND's local target is runnable");
    assert_eq!(
        recorded_target(&harness, run).await,
        (
            Some(target.id),
            Some(htui_core::model::TargetSource::Project),
            second
        )
    );
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.executing_box_id, None, "SECOND drives it");
}

/// MOD-43 M1 (P9): `StartRun` picked for another machine answers the run queued and claims
/// nothing: no lease, no step, the run still `queued`.
#[tokio::test]
async fn start_run_on_another_box_answers_queued_and_claims_nothing() {
    let (harness, second) = harness_with_second_machine().await;

    let outcome = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: Some(second),
        })
        .await
        .expect("SECOND runs FEAT-3");
    let CommandOutcome::Started { run, rest } = outcome else {
        panic!("a start answers `Started`: {outcome:?}");
    };
    assert_eq!(
        rest,
        crate::command::Rest {
            run: RunStatus::Queued,
            position: None,
            failure: None,
        }
    );
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.status, RunStatus::Queued);
    assert_eq!(row.lease_box_id, None, "nothing claimed it");
    assert_eq!(row.driver(), second);
    assert!(
        harness
            .orch
            .store
            .run_steps(run)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "nothing walked it"
    );
}

/// MOD-43 M1 R1b (finding 3): `StartRun` decides "queued for another box" from what it
/// enqueued, not from a read of the run after it: with that read failing, the start still
/// answers `queued` and nothing claims the run.
#[tokio::test]
async fn start_run_on_another_box_answers_queued_without_a_run_read() {
    let (harness, second) = harness_with_second_machine().await;
    harness.orch.store.set_fault(MemFault::Run, true);

    let outcome = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: Some(second),
        })
        .await;
    harness.orch.store.set_fault(MemFault::Run, false);
    let outcome = outcome.expect("the start needs no run read");
    let CommandOutcome::Started { run, rest } = outcome else {
        panic!("a start answers `Started`: {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Queued);
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("the fault is off")
        .expect("enqueue wrote the run");
    assert_eq!(
        (row.status, row.lease_box_id, row.driver()),
        (RunStatus::Queued, None, second)
    );
}

/// MOD-43 M1 (P7): a repo of the run's scope with no checkout on the machine a cascaded local
/// target names is refused, onto the item as any cascade refusal is; no run is written.
#[tokio::test]
async fn a_repo_with_no_checkout_on_the_box_is_refused() {
    let (harness, second) = harness_with_second_machine().await;
    let _ = harness.add_primary_repo().await;
    let target = harness
        .orch
        .store
        .box_target(second)
        .await
        .expect("SECOND is this user's machine");
    set_project_target(&harness, ids::PROJECT_HTUI, Some(target.id)).await;
    let (notes_before, _) = notes_and_status(&harness, ids::HTUI_FEAT_3).await;
    let runs_before = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("SECOND has no checkout of htui");
    let EngineError::TargetRefused {
        item,
        refusal,
        level,
    } = &refused
    else {
        panic!("a target refusal: {refused:?}");
    };
    assert_eq!(*item, ids::HTUI_FEAT_3);
    assert_eq!(
        *refusal,
        htui_core::model::TargetRefusal::NoCheckout {
            name: target.name.clone(),
            host: "SECOND".to_owned(),
            repos: vec!["htui".to_owned()],
        }
    );
    assert_eq!(*level, htui_core::model::TargetSource::Project);
    assert_eq!(
        harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "no run is written"
    );
    assert_eq!(
        notes_and_status(&harness, ids::HTUI_FEAT_3).await,
        (notes_before + 1, Status::Blocked),
        "a cascade's refusal blocks the item with its note"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes.iter().any(|note| note.body
            == "box SECOND has no checkout of htui; open htui on that box and set the path in \
                    Settings › Hierarchy, or choose another box; chosen by its project"),
        "{notes:?}"
    );

    // A local run on this box is not checked here: the isolator refuses there.
    let (harness, _) = harness_with_second_machine().await;
    let _ = harness.add_primary_repo().await;
    harness_engine!(harness.orch, engine);
    engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("a local run on this box is unchanged");
}

/// MOD-43 M1 (P8, open question 4): a refusal of a run picked for another machine is raised
/// and writes nothing: no checkout, missing tags and an unknown executor there each leave the
/// item `open` with no note.
#[tokio::test]
async fn a_picked_refusal_writes_nothing() {
    // No checkout.
    {
        let (harness, second) = harness_with_second_machine().await;
        let _ = harness.add_primary_repo().await;
        let before = notes_and_status(&harness, ids::HTUI_FEAT_3).await;
        let targets = target_count(&harness).await;
        harness_engine!(harness.orch, engine);
        let refused = engine
            .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(second))
            .await
            .expect_err("SECOND has no checkout of htui");
        assert!(
            matches!(
                &refused,
                EngineError::TargetRefused {
                    refusal: htui_core::model::TargetRefusal::NoCheckout { .. },
                    level: htui_core::model::TargetSource::Picked,
                    ..
                }
            ),
            "{refused:?}"
        );
        assert!(
            refused
                .to_string()
                .ends_with("or choose another box; chosen by you, for this run"),
            "{refused}"
        );
        assert_eq!(before.1, Status::Open);
        assert_eq!(notes_and_status(&harness, ids::HTUI_FEAT_3).await, before);
        assert_eq!(target_count(&harness).await, targets, "no target row (R1b)");
    }
    // Missing tags on SECOND.
    {
        let (harness, second) = harness_with_second_machine().await;
        require_tags(&harness, ids::HTUI_FEAT_3, &["cuda"]).await;
        let before = notes_and_status(&harness, ids::HTUI_FEAT_3).await;
        let targets = target_count(&harness).await;
        harness_engine!(harness.orch, engine);
        let refused = engine
            .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(second))
            .await
            .expect_err("SECOND lacks `cuda`");
        assert!(
            matches!(&refused, EngineError::MissingTags { run: None, missing, .. }
                if missing == &["cuda".to_owned()]),
            "{refused:?}"
        );
        assert_eq!(notes_and_status(&harness, ids::HTUI_FEAT_3).await, before);
        assert_eq!(target_count(&harness).await, targets, "no target row (R1b)");
    }
    // An unknown executor on SECOND.
    {
        let (harness, second) = harness_with_second_machine().await;
        assert!(harness.orch.store.set_box_setting(
            second,
            "executor",
            serde_json::json!("container")
        ));
        let before = notes_and_status(&harness, ids::HTUI_FEAT_3).await;
        let targets = target_count(&harness).await;
        harness_engine!(harness.orch, engine);
        let refused = engine
            .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(second))
            .await
            .expect_err("SECOND's executor is unknown");
        assert!(
            matches!(
                &refused,
                EngineError::TargetRefused {
                    refusal: htui_core::model::TargetRefusal::UnknownExecutor { .. },
                    level: htui_core::model::TargetSource::Picked,
                    ..
                }
            ),
            "{refused:?}"
        );
        assert_eq!(notes_and_status(&harness, ids::HTUI_FEAT_3).await, before);
        assert_eq!(target_count(&harness).await, targets, "no target row (R1b)");
    }
    // A box that is not this user's machine: `box_target`'s refusal, still nothing written.
    {
        let (harness, _) = harness_with_second_machine().await;
        let targets = target_count(&harness).await;
        harness_engine!(harness.orch, engine);
        let unknown = htui_core::model::BoxId::new();
        let refused = engine
            .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(unknown))
            .await
            .expect_err("no such box");
        assert!(
            matches!(
                &refused,
                EngineError::Store(htui_core::store::StoreError::NotFound { entity: "box", id })
                    if *id == unknown.to_string()
            ),
            "{refused:?}"
        );
        assert_eq!(target_count(&harness).await, targets);
    }
    // A start that is not refused creates SECOND's `local` target, once.
    {
        let (harness, second) = harness_with_second_machine().await;
        let targets = target_count(&harness).await;
        harness_engine!(harness.orch, engine);
        engine
            .enqueue_on(ids::HTUI_FEAT_3, RunMode::Manual, None, None, Some(second))
            .await
            .expect("SECOND runs FEAT-3");
        assert_eq!(target_count(&harness).await, targets + 1);
    }
}

/// MOD-43 M1 R1b: how many `target` rows the store holds.
async fn target_count(harness: &Harness) -> usize {
    harness
        .orch
        .store
        .targets()
        .await
        .expect("MemStore never fails a read")
        .len()
}

/// MOD-43 M1 (P5): a cascaded local target on a machine whose executor this build does not
/// know is refused, with its sentence onto the item.
#[tokio::test]
async fn an_unknown_executor_on_the_box_is_refused() {
    let (harness, second) = harness_with_second_machine().await;
    assert!(
        harness
            .orch
            .store
            .set_box_setting(second, "executor", serde_json::json!("container"))
    );
    let target = harness
        .orch
        .store
        .box_target(second)
        .await
        .expect("SECOND is this user's machine");
    set_project_target(&harness, ids::PROJECT_HTUI, Some(target.id)).await;
    let (notes_before, _) = notes_and_status(&harness, ids::HTUI_FEAT_3).await;
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("SECOND's executor is unknown");
    assert_eq!(
        refused.to_string(),
        format!(
            "item {}: box SECOND's executor `container` is not known to this build; set it \
                 in Settings › Boxes or choose another box; chosen by its project",
            ids::HTUI_FEAT_3
        )
    );
    assert_eq!(
        notes_and_status(&harness, ids::HTUI_FEAT_3).await,
        (notes_before + 1, Status::Blocked)
    );
}

/// MOD-130 M3 D8, P1, P2: a run on a child-box target runs on the child and is driven by this
/// box, so only this box claims it.
#[tokio::test]
async fn enqueue_on_a_child_box_target_names_this_box_the_driver() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let (child, docker) = child_box_target(&harness, &["rust"]).await;
    let here = harness.orch.box_id();
    harness_engine!(harness.orch, engine);
    let engine = engine.with_runnable_kinds(htui_core::model::TargetKind::ALL);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the child-box target is runnable here");
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.target_box_id, child, "the work runs on the child");
    assert_eq!(row.executing_box_id, Some(here), "this box drives it");
    assert_eq!(
        recorded_target(&harness, run).await,
        (
            Some(docker),
            Some(htui_core::model::TargetSource::Project),
            child
        )
    );

    let now = harness.orch.clock.now();
    let ttl = TimeDelta::days(1);
    assert_eq!(
        harness
            .orch
            .store
            .claim_run(run, child, harness.orch.owner(), now, ttl)
            .await
            .expect("MemStore claims"),
        htui_core::model::Claim::NotClaimable,
        "the child is the run's target box, not its driver"
    );
    assert_eq!(
        harness
            .orch
            .store
            .claim_run(run, here, harness.orch.owner(), now, ttl)
            .await
            .expect("MemStore claims"),
        htui_core::model::Claim::Admitted,
        "the driver claims it"
    );
}

/// MOD-130 M3 D9, P2 (`R-ORCH-10`): the enqueue's tag check reads the box the work runs on, the
/// child, not this box.
#[tokio::test]
async fn enqueue_checks_tags_on_the_box_the_work_runs_on() {
    // A tag only the child declares: the run is written.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let (child, _) = child_box_target(&harness, &["rust", "cuda"]).await;
        require_tags(&harness, ids::HTUI_FEAT_3, &["cuda"]).await;
        harness_engine!(harness.orch, engine);
        let engine = engine.with_runnable_kinds(htui_core::model::TargetKind::ALL);

        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("the child declares `cuda`");
        assert_eq!(recorded_target(&harness, run).await.2, child);
    }

    // A tag only this box declares: refused, no run, the item blocked.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let _ = child_box_target(&harness, &["rust", "cuda"]).await;
        require_tags(&harness, ids::HTUI_FEAT_3, &["gpu"]).await;
        let runs_before = harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len();
        let notes_before = harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len();
        harness_engine!(harness.orch, engine);
        let engine = engine.with_runnable_kinds(htui_core::model::TargetKind::ALL);

        let refused = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect_err("the child has not got `gpu`");
        assert!(
            matches!(
                &refused,
                EngineError::MissingTags { item, run: None, missing }
                    if *item == ids::HTUI_FEAT_3 && missing == &["gpu"]
            ),
            "{refused:?}"
        );
        assert_eq!(
            harness
                .orch
                .store
                .runs(ids::HTUI_FEAT_3)
                .await
                .expect("MemStore never fails a read")
                .len(),
            runs_before,
            "no run row"
        );
        assert_eq!(
            harness.orch.item(ids::HTUI_FEAT_3).await.status,
            Status::Blocked
        );
        let notes = harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read");
        let added: Vec<&str> = notes[notes_before..]
            .iter()
            .map(|note| note.body.as_str())
            .collect();
        assert_eq!(added, vec!["missing tags: gpu"], "the one tag note");
    }
}

/// MOD-130 M3 D9, P2: rung 3 of the candidate chain reads the `agent_box` rows of the box the
/// work runs on, the child, not this box.
#[tokio::test]
async fn rung_three_reads_the_agents_of_the_box_the_work_runs_on() {
    // A lone enabled agent on the child: rung 3 answers.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        harness.orch.without_candidates("prd");
        let (child, _) = child_box_target(&harness, &["rust"]).await;
        enable_agent_on(&harness, ids::AGENT_AGY, child).await;
        harness_engine!(harness.orch, engine);
        let engine = engine.with_runnable_kinds(htui_core::model::TargetKind::ALL);

        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("rung 3 answers with the child's agent");
        assert_eq!(recorded_target(&harness, run).await.2, child);
    }

    // The agent on this box only: rung 4.
    {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        harness.orch.without_candidates("prd");
        let _ = child_box_target(&harness, &["rust"]).await;
        enable_agent_on(&harness, ids::AGENT_AGY, harness.orch.box_id()).await;
        harness_engine!(harness.orch, engine);
        let engine = engine.with_runnable_kinds(htui_core::model::TargetKind::ALL);

        let refused = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect_err("the child has no agent");
        assert!(
            matches!(
                &refused,
                EngineError::Resolve(crate::graph::ResolveError::NoCandidate { phase })
                    if phase == "prd"
            ),
            "{refused:?}"
        );
        assert_eq!(
            harness.orch.item(ids::HTUI_FEAT_3).await.status,
            Status::Blocked,
            "rung 4 blocks the item"
        );
    }
}

/// MOD-130 M3 P2: the target refusal precedes the tag check and rung 4. An item that lacks a
/// tag and has no candidate, at an enrolled target this build cannot run (`docker` and `ssh`
/// run on Linux since MOD-44 P34 and MOD-131 M2 P30), is refused for the target, with the
/// target's sentence as its one note.
#[tokio::test]
async fn a_target_refusal_comes_before_the_tags_and_rung_four() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness.orch.without_candidates("prd");
    require_tags(&harness, ids::HTUI_FEAT_3, &["vulkan"]).await;
    let enrolled = harness
        .orch
        .store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "dev enrolled".to_owned(),
            kind: htui_core::model::TargetKind::Enrolled,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    set_project_target(&harness, ids::PROJECT_HTUI, Some(enrolled.id)).await;
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);
    // MOD-47 M3 D6: `enrolled` is runnable now; these cases pin the refusal of a kind the build cannot run.
    let engine = engine.with_runnable_kinds(&[htui_core::model::TargetKind::Local]);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("this build does not run enrolled");
    assert!(
        matches!(
            &refused,
            EngineError::TargetRefused {
                item,
                refusal: htui_core::model::TargetRefusal::NotRunnable { owner: "a later item", .. },
                ..
            } if *item == ids::HTUI_FEAT_3
        ),
        "the target, not the tags or rung 4: {refused:?}"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added: Vec<&str> = notes[notes_before..]
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(
        added,
        vec![
            "target dev enrolled is enrolled, which this build cannot run yet; a later item \
                 brings it; chosen by its project"
        ]
    );
}

/// MOD-130 M2 D1, P10: an enrolled target at the project level resolves, but the run cannot
/// start on it. No run row is written; the item is `blocked` with the refusal's sentence.
#[tokio::test]
async fn enqueue_refuses_a_target_this_build_cannot_run() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let enrolled = harness
        .orch
        .store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "dev enrolled".to_owned(),
            kind: htui_core::model::TargetKind::Enrolled,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    set_project_target(&harness, ids::PROJECT_HTUI, Some(enrolled.id)).await;
    let runs_before = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);
    // MOD-47 M3 D6: `enrolled` is runnable now; these cases pin the refusal of a kind the build cannot run.
    let engine = engine.with_runnable_kinds(&[htui_core::model::TargetKind::Local]);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("this build does not run enrolled");
    // R1 F1: the note names the level that chose the target.
    let sentence = "target dev enrolled is enrolled, which this build cannot run yet; \
                        a later item brings it; chosen by its project";
    assert!(
        matches!(
            &refused,
            EngineError::TargetRefused {
                item,
                refusal: htui_core::model::TargetRefusal::NotRunnable { owner: "a later item", .. },
                level: htui_core::model::TargetSource::Project,
            } if *item == ids::HTUI_FEAT_3
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        format!("item {}: {sentence}", ids::HTUI_FEAT_3)
    );
    assert_eq!(
        harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "a refused target writes no run row"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added: Vec<&str> = notes[notes_before..]
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(added, vec![sentence]);
}

/// MOD-130 M2 P10, mirroring `a_startrun_refusal_writes_nothing_over_a_live_run`: the target
/// refusal's one `block_if_idle` writes no note and blocks nothing over a live run (D98).
#[tokio::test]
async fn a_target_refusal_writes_nothing_over_a_live_run() {
    let harness = Harness::new().await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "control: a live run holds FEAT-3"
    );
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    // R1 L2: a blocking refusal; `Retired` writes nothing anyway.
    let refused = engine
        .refuse_target(
            &item,
            htui_core::model::TargetRefusal::NotRunnable {
                name: "dev ssh".to_owned(),
                kind: htui_core::model::TargetKind::Ssh,
                owner: "MOD-131",
            },
            htui_core::model::TargetSource::Item,
            false,
        )
        .await
        .expect("the refusal is answered");
    assert!(
        matches!(&refused, EngineError::TargetRefused { item, .. } if *item == ids::HTUI_FEAT_3),
        "{refused:?}"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "an item a live run holds is never blocked"
    );
    assert_eq!(
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes_before,
        "and gets no note (D98)"
    );
}

/// MOD-130 M2 R1 L2: a `Retired` refusal comes only from a race, here a stale `app` map
/// naming a Settings default that was cleared and then retired. It is soft: no run row, no
/// note, and the item stays `open`, so the next tick re-reads the cascade.
#[tokio::test]
async fn a_retired_target_refusal_neither_blocks_nor_notes() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let target = harness
        .orch
        .store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "stale docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    let CasOutcome::Applied(Some(set)) = harness
        .orch
        .store
        .set_default_target(Some(target.id), None)
        .await
        .expect("the default is set")
    else {
        panic!("the default is set from no row");
    };
    // `fake_parts` reads `app` when the engine is built: it keeps the default from here on.
    harness_engine!(harness.orch, engine);
    let cleared = harness
        .orch
        .store
        .set_default_target(None, Some(set.updated_at))
        .await
        .expect("the default is cleared");
    assert!(matches!(cleared, CasOutcome::Applied(None)), "{cleared:?}");
    let retired = harness
        .orch
        .store
        .retire_target(target.id, target.updated_at)
        .await
        .expect("nothing names the target now");
    assert!(matches!(retired, CasOutcome::Applied(_)), "{retired:?}");
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let runs_before = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("the stale default names a retired target");
    assert!(
        matches!(
            &refused,
            EngineError::TargetRefused {
                item,
                refusal: htui_core::model::TargetRefusal::Retired { name },
                level: htui_core::model::TargetSource::Settings,
            } if *item == ids::HTUI_FEAT_3 && name == "stale docker"
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        format!(
            "item {}: target stale docker is retired; choose another target or inherit; \
                 chosen by the Settings default",
            ids::HTUI_FEAT_3
        )
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "a retired target does not block the item"
    );
    assert_eq!(
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes_before,
        "and writes no note"
    );
    assert_eq!(
        harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "nor a run row"
    );
}

/// MOD-130 M2 R1 L3: a scope-row item started from another workspace is refused for the
/// workspace, as `create_run` would refuse it, before the target is resolved: its scope row
/// names a target this build cannot run, yet nothing is written and the item stays `open`.
#[tokio::test]
async fn a_scope_row_item_from_another_workspace_is_refused_for_the_workspace() {
    let harness = Harness::new().await;
    let docker = harness
        .orch
        .store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "scope docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    set_project_target(&harness, ids::PROJECT_SCOPE_PLATFORM, Some(docker.id)).await;
    let item = harness
        .orch
        .store
        .mint_item(htui_core::model::NewItem {
            id: htui_core::model::ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "a workspace item".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: harness.orch.user(),
            box_id: Some(harness.orch.box_id()),
        })
        .await
        .expect("the scope row takes items");
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(
            item.id,
            RunMode::Manual,
            None,
            Some(ids::WORKSPACE_GRAPHICS),
        )
        .await
        .expect_err("a scope row's runs carry its own workspace");
    assert!(
        matches!(
            &refused,
            EngineError::Store(htui_core::store::StoreError::Constraint(sentence))
                if *sentence == htui_core::store::scope_row_run_workspace(
                    "@platform",
                    ids::WORKSPACE_GRAPHICS,
                )
        ),
        "the workspace, not the target: {refused:?}"
    );
    assert_eq!(harness.orch.item(item.id).await.status, Status::Open);
    assert!(
        harness
            .orch
            .store
            .notes(item.id)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "no note"
    );
    assert!(
        harness
            .orch
            .store
            .runs(item.id)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "no run row"
    );
}

/// MOD-7 milestone 3 D98 (blueprint H-7), MOD-144 PD1: only an item `create_run` would accept
/// is checked. `FEAT-3` seeded `open` under a live `queued` `RUN_2` meets `startable`'s own
/// refusal, with no note, and is **not** blocked: its run is walking.
#[tokio::test]
async fn enqueue_checks_tags_only_where_create_run_would() {
    let harness = Harness::new().await;
    require_tags(&harness, ids::HTUI_FEAT_3, &["vulkan"]).await;
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("a queued item admits no second run");
    assert!(
        matches!(&refused, EngineError::Store(htui_core::store::StoreError::Constraint(sentence))
            if *sentence == htui_core::store::not_startable("FEAT-3", ItemState::Queued)),
        "`startable`'s refusal, not the tags: {refused:?}"
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Queued
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "PD1: an item some live run holds is never blocked by the tag check"
    );
    assert_eq!(
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes_before,
        "no note for an item some other run already owns"
    );
}

/// `R-ORCH-10` at claim (MOD-7 milestone 3, D85; blueprint H-3): a tag withdrawn between
/// `enqueue` and `claim` makes `claim_run` answer `Claim::MissingTags`, which the engine maps
/// to [`EngineError::MissingTags`], never to `ClaimRefused`. The run is failed by name, the
/// item blocked, and the engine writes the one note. That the worker does not re-queue it is
/// `htui`'s half (MOD-7 milestone 3 T3, the Postgres claim-time case): the re-queue arms live
/// in `crates/htui/src/run_worker.rs`, which this crate cannot see.
#[tokio::test]
async fn a_missing_tags_claim_is_not_a_claim_refused() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    // Both on the fixture box: `rust` probed, `gpu` declared, so the enqueue passes.
    require_tags(&harness, ids::HTUI_FEAT_3, &["gpu", "rust"]).await;
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the box has both tags at enqueue");
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();

    // The re-probe between the two: the box withdraws its declared `gpu`.
    let outcome = harness
        .orch
        .store
        .edit_box(
            ids::BOX,
            0,
            BoxEdit {
                declared_tags: Some(Vec::new()),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the demo box accepts the edit");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the token is current: {outcome:?}"
    );

    let refused = engine
        .claim(run)
        .await
        .expect_err("the box no longer has `gpu`");
    assert!(
        matches!(
            &refused,
            EngineError::MissingTags { item, run: Some(failed), missing }
                if *item == ids::HTUI_FEAT_3 && *failed == run && missing == &["gpu"]
        ),
        "the tags, with the run claim_run failed: {refused:?}"
    );
    assert!(
        !matches!(refused, EngineError::ClaimRefused { .. }),
        "a permanent refusal is not the worker's re-queued `ClaimRefused`"
    );
    assert_eq!(
        refused.to_string(),
        format!("item {}: missing tags: gpu", ids::HTUI_FEAT_3)
    );

    let failed = harness.orch.run(run).await;
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.failure.as_deref(), Some("missing tags: gpu"));
    assert_eq!(failed.started_at, None, "the run never started");
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added: Vec<&str> = notes[notes_before..]
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(added, vec!["missing tags: gpu"], "the engine's one note");
}
