//! Plan admission, scope listing, the clock handle, the fault switch and project settings columns.

use super::*;

/// MOD-139 M2 D9 (blueprint P-4): the check no API path reaches. Admission moves its planner
/// to `done`, and `done -> running` is illegal, so the planner is rewound by hand here: a
/// second admission on a planner that already holds an admitted plan is refused, the lowest
/// admitted revision named, and nothing is written.
#[tokio::test]
async fn admit_plan_refuses_a_planner_already_admitted() {
    use crate::model::{NewRunPlan, PlanAdmission, PlanScope, PlanToAdmit, RunPlanId};
    use crate::store::planner_already_admitted;

    let store = MemStore::demo();
    let owner = Uuid::now_v7();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim lands"),
        Claim::Admitted
    );
    let planner = store
        .create_step(NewRunStep {
            role: StepRole::Planner,
            ..new_step(run, 2, 1, 0)
        })
        .await
        .expect("the planner is created")
        .id;
    assert!(
        store
            .transition_step(planner, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect("the planner starts")
    );
    let admission = |revision: i32, position: i32| PlanAdmission {
        run_id: run,
        planner_step_id: planner,
        plan: PlanToAdmit::New(NewRunPlan {
            id: RunPlanId::new(),
            run_id: run,
            revision,
            planner_step_id: planner,
            scope: PlanScope::Parts,
            base_position: position,
            body: json!({"scope": "parts", "parts": []}),
            digest: format!("sha256:rev-{revision}"),
        }),
        base_refs: json!({}),
        parts: vec![NewRunStep {
            role: StepRole::Part,
            parent_step_id: Some(planner),
            node_key: Some("implement/api".to_owned()),
            ..new_step(run, position, 1, 0)
        }],
        at,
    };
    store
        .admit_plan(StepFence::Lease(owner), admission(0, 5))
        .await
        .expect("revision 0 is admitted");
    store.write(|state| {
        state
            .steps
            .get_mut(&planner)
            .expect("the planner row")
            .status = StepStatus::Running;
    });
    let steps = store.run_steps(run).await.expect("the steps read");
    let plans = store.run_plans(run).await.expect("the plans read");

    assert!(
        matches!(
            store.admit_plan(StepFence::Lease(owner), admission(1, 7)).await,
            Err(StoreError::Constraint(message))
                if message == planner_already_admitted(planner, 0)
        ),
        "a planner holding an admitted plan admits no second one"
    );
    assert_eq!(
        store.run_steps(run).await.expect("the steps read"),
        steps,
        "no part row was written and the planner did not move"
    );
    assert_eq!(
        store.run_plans(run).await.expect("the plans read"),
        plans,
        "no plan was written"
    );
}

/// MOD-147 V3: the two inherent listers read through membership, so neither lists a scope
/// row — not even when a caller's scope names one (the conformance suite cannot reach these,
/// they are not on `WriteStore`).
#[tokio::test]
async fn workspaces_and_projects_never_list_a_scope_row() {
    let store = MemStore::demo();
    let scope_rows = [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS];
    let summaries = store.workspaces().await.expect("workspaces");
    assert_eq!(summaries.len(), 2, "Platform and Graphics");
    for summary in &summaries {
        assert!(
            summary
                .projects
                .iter()
                .all(|project| !scope_rows.contains(&project.project_id)),
            "`{}` lists no scope row",
            summary.slug
        );
    }
    let projects = store
        .projects(&Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY,
                ids::PROJECT_SCOPE_PLATFORM,
            ],
        })
        .await
        .expect("projects");
    assert_eq!(
        projects
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "a scope naming the scope row still lists the members only"
    );
}

/// MOD-158 R1 (A-L6): under a clock that does not move, a write still moves the `qdrant_url`
/// token past the old one, so a spent token never matches the row again.
#[tokio::test]
async fn a_qdrant_url_write_moves_the_token_under_a_frozen_clock() {
    use crate::qdrant::QdrantUrl;

    let store = MemStore::default().with_clock(Arc::new(TestClock::new()));
    let url = |text: &str| QdrantUrl::parse(text).expect("a valid URL");
    let first = match store
        .set_qdrant_url(&url("http://first:6334"), None)
        .await
        .expect("insert")
    {
        CasOutcome::Applied(Some(row)) => row,
        other => panic!("insert expecting none: {other:?}"),
    };
    let second = match store
        .set_qdrant_url(&url("http://second:6334"), Some(first.token))
        .await
        .expect("update")
    {
        CasOutcome::Applied(Some(row)) => row,
        other => panic!("update by token: {other:?}"),
    };
    assert!(second.token > first.token, "{second:?} after {first:?}");
    assert_eq!(
        store.qdrant_url().await.expect("read").map(|row| row.token),
        Some(second.token),
        "the read answers the moved token"
    );
    match store
        .set_qdrant_url(&url("http://third:6334"), Some(first.token))
        .await
        .expect("stale update")
    {
        CasOutcome::Stale(Some(row)) => assert_eq!(row, second),
        other => panic!("a spent token is stale: {other:?}"),
    }
    match store.clear_qdrant_url(first.token).await.expect("clear") {
        CasOutcome::Stale(Some(row)) => assert_eq!(row, second),
        other => panic!("a spent token clears nothing: {other:?}"),
    }
    // A clear forgets the row, not its token: the next insert's token is past every spent one,
    // so a stale clear holding the cleared row's token cannot remove the new URL.
    match store.clear_qdrant_url(second.token).await.expect("clear") {
        CasOutcome::Applied(None) => {}
        other => panic!("a clear by the current token: {other:?}"),
    }
    let fourth = match store
        .set_qdrant_url(&url("http://fourth:6334"), None)
        .await
        .expect("insert after a clear")
    {
        CasOutcome::Applied(Some(row)) => row,
        other => panic!("insert after a clear: {other:?}"),
    };
    assert!(fourth.token > second.token, "{fourth:?} after {second:?}");
    match store
        .clear_qdrant_url(second.token)
        .await
        .expect("stale clear")
    {
        CasOutcome::Stale(Some(row)) => assert_eq!(row, fourth),
        other => panic!("the cleared row's token clears nothing: {other:?}"),
    }
    assert_eq!(
        store.qdrant_url().await.expect("read"),
        Some(fourth),
        "the new URL survives the stale clear"
    );
}

/// MOD-76 D4 (R-55): `set_box_setting` writes the key on every clone's row, leaves the
/// other keys and `edit_version` alone, and answers whether the row exists.
#[tokio::test]
async fn a_box_setting_is_set_on_every_clone() {
    let store = MemStore::demo();
    let before = store
        .box_row(ids::BOX)
        .await
        .expect("the read")
        .expect("the demo box");
    let clone = store.clone();
    assert!(store.set_box_setting(ids::BOX, "command_limits", json!({ "verify": 3 })));
    let after = clone
        .box_row(ids::BOX)
        .await
        .expect("the read")
        .expect("the demo box");
    assert_eq!(after.settings["command_limits"], json!({ "verify": 3 }));
    assert_eq!(after.edit_version, before.edit_version);
    let mut kept = after.settings.clone();
    let mut was = before.settings.clone();
    kept.as_object_mut()
        .expect("an object")
        .remove("command_limits");
    if let Some(object) = was.as_object_mut() {
        object.remove("command_limits");
    }
    assert_eq!(kept, was, "no other key moves");
    assert!(!store.set_box_setting(BoxId::new(), "command_limits", json!({})));
}

/// MOD-40 plan D11 (T7): a `MemStore` stamps with the clock its handle was given, and a
/// clone given another clock stamps with that one. Without a clock it stamps the wall clock,
/// untruncated (blueprint B21).
#[tokio::test]
async fn a_mem_store_reads_its_clock() {
    let edit = |description: &str| ProjectPatch {
        description: Some(description.to_owned()),
        ..ProjectPatch::default()
    };
    let clock = TestClock::at(Utc::now() - TimeDelta::days(3));
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    clock.advance(TimeDelta::minutes(7));
    let project = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("read")
        .expect("fixture");
    let CasOutcome::Applied(edited) = store
        .update_project(project.id, project.updated_at, edit("first"))
        .await
        .expect("the edit must not fail")
    else {
        panic!("the token was read from the store");
    };
    assert_eq!(
        edited.updated_at,
        clock.now(),
        "the write is stamped by the handle's clock"
    );

    let later = store.handle_at(clock.now() + TimeDelta::hours(1));
    let CasOutcome::Applied(again) = later
        .update_project(project.id, edited.updated_at, edit("second"))
        .await
        .expect("the edit must not fail")
    else {
        panic!("the token is the first edit's");
    };
    assert_eq!(
        again.updated_at,
        clock.now() + TimeDelta::hours(1),
        "a handle's clock is its own; the rows are shared"
    );
    assert_eq!(
        store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("read")
            .expect("fixture")
            .updated_at,
        again.updated_at,
        "both handles read one set of rows"
    );

    let wall = MemStore::demo();
    let before = Utc::now();
    let unclocked = wall
        .project(ids::PROJECT_HTUI)
        .await
        .expect("read")
        .expect("fixture");
    let CasOutcome::Applied(stamped) = wall
        .update_project(unclocked.id, unclocked.updated_at, edit("third"))
        .await
        .expect("the edit must not fail")
    else {
        panic!("the token was read from the store");
    };
    assert!(stamped.updated_at >= before, "no clock: the wall clock");
}

/// MOD-4 plan D152: a switched-on fault answers `Unreachable` on every clone, before the
/// write looks at a row, and the write answers as before once it is switched off.
#[tokio::test]
async fn a_switched_on_fault_answers_unreachable_until_switched_off() {
    let store = MemStore::demo();
    let clone = store.clone();
    let ghost = RunId::new();

    store.set_fault(super::super::MemFault::ReleaseLease, true);
    assert!(
        matches!(
            clone.release_lease(ghost, Uuid::now_v7()).await,
            Err(StoreError::Unreachable(_))
        ),
        "the clone shares the switch, and the missing row is never looked up"
    );
    assert!(
        matches!(
            clone
                .refresh_lease(ghost, Uuid::now_v7(), TimeDelta::zero())
                .await,
            Err(StoreError::NotFound { .. })
        ),
        "only the named write fails"
    );

    store.set_fault(super::super::MemFault::ReleaseLease, false);
    assert!(
        matches!(
            clone.release_lease(ghost, Uuid::now_v7()).await,
            Err(StoreError::NotFound { .. })
        ),
        "switched off, the write answers as it did"
    );
}

/// Plan D69: the tests-only writer reaches `project.settings`, the column no seam writer
/// touches, and both readers see it: the trait's `project` and the inherent
/// `project_settings`. `updated_at` moves with it, as `set_app_setting`'s does.
#[tokio::test]
async fn set_project_settings_is_read_back_by_project() {
    let store = MemStore::demo();
    let before = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture project");
    let settings = json!({ "judge_agent_id": ids::AGENT_AGY, "token_budget": 42 });

    store.set_project_settings(ids::PROJECT_HTUI, settings.clone());

    let after = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture project");
    assert_eq!(after.settings, settings, "the blob is replaced whole");
    assert!(
        after.updated_at > before.updated_at,
        "the write stamps `updated_at`"
    );
    assert_eq!(
        store
            .project_settings(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read"),
        Some(settings),
        "the inherent reader sees the same blob"
    );
}

/// MOD-10 M3 blueprint A-6: the tests-only setter plants both secret columns, raw, and
/// stamps `updated_at`; `None` clears them; an unknown project is left alone.
#[tokio::test]
async fn set_project_secret_columns_plants_both() {
    let store = MemStore::demo();
    async fn read(store: &MemStore) -> crate::model::Project {
        store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read")
            .expect("the fixture project")
    }
    let before = read(&store).await;
    assert_eq!(
        (
            before.secret_provider.as_deref(),
            before.secret_scope.as_deref()
        ),
        (None, None),
        "the fixture project has no secret columns"
    );

    // No validation: a scope the provider would refuse is planted as is.
    store.set_project_secret_columns(ids::PROJECT_HTUI, Some("infisical"), Some("not json"));
    let after = read(&store).await;
    assert_eq!(
        (
            after.secret_provider.as_deref(),
            after.secret_scope.as_deref()
        ),
        (Some("infisical"), Some("not json"))
    );
    assert!(
        after.updated_at > before.updated_at,
        "the write stamps `updated_at`"
    );
    assert_eq!(
        (after.settings, after.name),
        (before.settings, before.name),
        "nothing else moves"
    );

    store.set_project_secret_columns(ids::PROJECT_HTUI, None, None);
    let cleared = read(&store).await;
    assert_eq!(
        (cleared.secret_provider, cleared.secret_scope),
        (None, None),
        "`None` clears both columns"
    );

    let unknown = ProjectId::new();
    store.set_project_secret_columns(unknown, Some("infisical"), Some("{}"));
    assert_eq!(
        store
            .project(unknown)
            .await
            .expect("MemStore never fails a read"),
        None,
        "an unknown project is a no-op, not an insert"
    );
}
