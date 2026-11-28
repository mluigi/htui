//! MOD-136 M4 T1: a workspace coordinator's relay to a project's coordinator (S1, S2) and the
//! coordinator groups of a workspace (S9): the link a relayed turn keeps to its origin, the checks
//! that open it, and the two reads that list it.

use super::*;
use crate::model::{
    ChatRunSpec, CoordinatorGroup, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart,
    CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
use crate::store::traits::{
    relay_is_one_hop, relay_needs_a_workspace_turn, relay_target_not_below,
    relayed_turn_is_not_a_checklist, relayed_turn_needs_a_lease,
};

/// A coordinator spec for `owner` on the fixture box, by the fixture user and agent, started
/// `seconds` after the seam clock so that two specs order the same on every backend.
fn spec_at(owner: CoordinatorOwner, seconds: i64) -> CoordinatorRunSpec {
    let mut spec = CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    spec.started_at = seam_clock() + TimeDelta::seconds(seconds);
    spec
}

/// Platform's coordinator: the workspace's scope row owns it.
const PLATFORM: CoordinatorOwner = CoordinatorOwner::Workspace {
    workspace: ids::WORKSPACE_PLATFORM,
    scope_row: ids::PROJECT_SCOPE_PLATFORM,
};

/// Graphics' coordinator.
const GRAPHICS: CoordinatorOwner = CoordinatorOwner::Workspace {
    workspace: ids::WORKSPACE_GRAPHICS,
    scope_row: ids::PROJECT_SCOPE_GRAPHICS,
};

/// The lease `host` holds on the fixture box.
fn lease(host: Uuid) -> TurnLease {
    TurnLease {
        owner: host,
        box_id: ids::BOX,
        ttl: LEASE,
    }
}

/// Starts `spec` under `host`'s lease and answers `Started`, or panics naming the case.
async fn start<S: WriteStore>(case: &str, store: &S, spec: &CoordinatorRunSpec, host: Uuid) {
    assert_eq!(
        store
            .start_coordinator_turn(spec, lease(host), None)
            .await
            .expect(case),
        TurnStart::Started,
        "{case}: {:?} starts",
        spec.owner
    );
}

/// `result` is the constraint `sentence`, and `spec` wrote no run.
async fn refused<S: WriteStore>(
    case: &str,
    store: &S,
    why: &str,
    spec: &CoordinatorRunSpec,
    result: Result<TurnStart, StoreError>,
    sentence: String,
) {
    match result {
        Err(StoreError::Constraint(got)) => {
            assert_eq!(got, sentence, "{case}: {why}");
        }
        other => panic!("{case}: {why}: expected the constraint {sentence:?}, got {other:?}"),
    }
    assert_eq!(
        store.run(spec.run_id).await.expect(case),
        None,
        "{case}: {why}: nothing was written"
    );
}

/// The slug of `project`.
async fn slug_of<S: WriteStore>(case: &str, store: &S, project: ProjectId) -> String {
    store
        .project(project)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: project {project} is stored"))
        .slug
}

/// MOD-136 M4 S2: a turn relayed by a workspace's live turn starts, names its origin and is listed
/// under the origin's project; a replay of the same spec answers `Started` and writes nothing new.
pub(super) async fn a_relayed_turn_names_the_workspace_turn_it_came_from<S: WriteStore>(store: &S) {
    const CASE: &str = "a_relayed_turn_names_the_workspace_turn_it_came_from";
    let host = Uuid::now_v7();
    let origin = spec_at(PLATFORM, 0);
    start(CASE, store, &origin, host).await;
    let relayed =
        spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 1).relayed_by(origin.run_id);
    start(CASE, store, &relayed, host).await;

    let expected = RelayedTurn {
        run: relayed.run_id,
        step: relayed.step_id,
        project: ids::PROJECT_HTUI,
        origin: origin.run_id,
        status: RunStatus::Running,
        started_at: relayed.started_at,
        finished_at: None,
        failure: None,
    };
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 5)
            .await
            .expect(CASE),
        vec![expected.clone()],
        "{CASE}: the relay is listed under the workspace's scope row, with its origin"
    );
    assert_eq!(
        store.relayed_turns(ids::PROJECT_HTUI, 5).await.expect(CASE),
        Vec::new(),
        "{CASE}: not under the target's own project"
    );
    start(CASE, store, &relayed, host).await;
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 5)
            .await
            .expect(CASE),
        vec![expected],
        "{CASE}: a replay of the same spec changes nothing"
    );
}

/// MOD-136 M4 S2: a relay is opened by a workspace coordinator's live turn. A project's turn, a
/// graph run, a chat run, a finished workspace turn and an unknown run are each refused with the one
/// sentence and write nothing.
pub(super) async fn a_relay_is_refused_unless_a_workspace_turn_opens_it<S: WriteStore>(store: &S) {
    const CASE: &str = "a_relay_is_refused_unless_a_workspace_turn_opens_it";
    let host = Uuid::now_v7();
    let target = CoordinatorOwner::Project(ids::PROJECT_AGY);
    let relay_by = |origin: RunId| spec_at(target, 9).relayed_by(origin);

    let project_turn = spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 0);
    start(CASE, store, &project_turn, host).await;
    let item = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "a graph run",
        ))
        .await
        .expect(CASE);
    let graph = store
        .create_run(new_run(ids::PROJECT_HTUI, item.id, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    let finished = spec_at(PLATFORM, 1);
    start(CASE, store, &finished, host).await;
    assert!(
        store
            .finish_coordinator_turn(finished.run_id, host, RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: the workspace turn finishes"
    );
    for (why, origin) in [
        ("a project's turn", project_turn.run_id),
        ("a graph run", graph),
        ("a chat run", chat.run_id),
        ("a finished workspace turn", finished.run_id),
        ("an unknown run", RunId::new()),
    ] {
        let spec = relay_by(origin);
        let result = store.start_coordinator_turn(&spec, lease(host), None).await;
        refused(
            CASE,
            store,
            why,
            &spec,
            result,
            relay_needs_a_workspace_turn(),
        )
        .await;
    }
}

/// MOD-136 M4 S2: a relayed turn is no origin: a relay whose origin is itself a relayed turn is
/// refused with `relay_is_one_hop`, though that turn is live and a coordinator's.
pub(super) async fn a_relayed_turn_is_one_hop<S: WriteStore>(store: &S) {
    const CASE: &str = "a_relayed_turn_is_one_hop";
    let host = Uuid::now_v7();
    let live = spec_at(PLATFORM, 0);
    start(CASE, store, &live, host).await;
    let first = spec_at(CoordinatorOwner::Project(ids::PROJECT_AGY), 1).relayed_by(live.run_id);
    start(CASE, store, &first, host).await;
    let hop = spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 2).relayed_by(first.run_id);
    let result = store.start_coordinator_turn(&hop, lease(host), None).await;
    refused(
        CASE,
        store,
        "a relayed turn as the origin",
        &hop,
        result,
        relay_is_one_hop(),
    )
    .await;
}

/// MOD-136 M4 S2: a relay names a member project of the origin's workspace: the scope row itself and
/// another workspace's project are refused with `relay_target_not_below`, a member is accepted.
pub(super) async fn a_relay_names_a_member_project_of_the_workspace<S: WriteStore>(store: &S) {
    const CASE: &str = "a_relay_names_a_member_project_of_the_workspace";
    let host = Uuid::now_v7();
    let origin = spec_at(PLATFORM, 0);
    start(CASE, store, &origin, host).await;
    let scope_slug = slug_of(CASE, store, ids::PROJECT_SCOPE_PLATFORM).await;
    assert_eq!(scope_slug, "@platform", "{CASE}: the fixture's scope row");

    let own = spec_at(PLATFORM, 1).relayed_by(origin.run_id);
    let result = store.start_coordinator_turn(&own, lease(host), None).await;
    refused(
        CASE,
        store,
        "the workspace's own scope row",
        &own,
        result,
        relay_target_not_below(&scope_slug, &scope_slug),
    )
    .await;

    let vulkan =
        spec_at(CoordinatorOwner::Project(ids::PROJECT_VULKAN), 2).relayed_by(origin.run_id);
    let vulkan_slug = slug_of(CASE, store, ids::PROJECT_VULKAN).await;
    let result = store
        .start_coordinator_turn(&vulkan, lease(host), None)
        .await;
    refused(
        CASE,
        store,
        "a project of another workspace",
        &vulkan,
        result,
        relay_target_not_below(&vulkan_slug, &scope_slug),
    )
    .await;

    let agy = spec_at(CoordinatorOwner::Project(ids::PROJECT_AGY), 3).relayed_by(origin.run_id);
    start(CASE, store, &agy, host).await;
}

/// MOD-136 M4 S2: a relayed turn is never a checklist turn: with a `checklist_of` that names a valid
/// graph run of the target's project (the checklist check runs first) it is refused.
pub(super) async fn a_relayed_turn_is_never_a_checklist_turn<S: WriteStore>(store: &S) {
    const CASE: &str = "a_relayed_turn_is_never_a_checklist_turn";
    let host = Uuid::now_v7();
    let origin = spec_at(PLATFORM, 0);
    start(CASE, store, &origin, host).await;
    let item = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "a settled item",
        ))
        .await
        .expect(CASE);
    let graph = store
        .create_run(new_run(ids::PROJECT_HTUI, item.id, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let spec = spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 1).relayed_by(origin.run_id);
    let result = store
        .start_coordinator_turn(&spec, lease(host), Some(graph))
        .await;
    refused(
        CASE,
        store,
        "a relayed turn with a checklist_of",
        &spec,
        result,
        relayed_turn_is_not_a_checklist(),
    )
    .await;
}

/// MOD-136 M4 S2: `start_coordinator_run` holds no lease, so it refuses a relayed spec, before any
/// read: even one whose origin and target are unknown.
pub(super) async fn an_unleased_start_refuses_a_relayed_spec<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unleased_start_refuses_a_relayed_spec";
    let host = Uuid::now_v7();
    let origin = spec_at(PLATFORM, 0);
    start(CASE, store, &origin, host).await;
    let spec = spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 1).relayed_by(origin.run_id);
    match store.start_coordinator_run(&spec).await {
        Err(StoreError::Constraint(got)) => {
            assert_eq!(got, relayed_turn_needs_a_lease(), "{CASE}: the sentence");
        }
        other => panic!("{CASE}: expected the lease refusal, got {other:?}"),
    }
    assert_eq!(
        store.run(spec.run_id).await.expect(CASE),
        None,
        "{CASE}: nothing was written"
    );
    let plain = spec_at(CoordinatorOwner::Project(ids::PROJECT_HTUI), 2);
    assert_eq!(
        store.start_coordinator_run(&plain).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: an unrelayed spec still starts unleased"
    );
}

/// MOD-136 M4 S2, S7: `relayed_turns` lists the owner's relays newest first up to the limit, never
/// another owner's, and carries ids, status, times and the failure sentence only.
pub(super) async fn relayed_turns_list_the_owners_relays_newest_first_and_no_proposal_text<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "relayed_turns_list_the_owners_relays_newest_first_and_no_proposal_text";
    let host = Uuid::now_v7();
    let origin = spec_at(PLATFORM, 0);
    start(CASE, store, &origin, host).await;
    let htui = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let agy = CoordinatorOwner::Project(ids::PROJECT_AGY);
    let first = spec_at(htui, 1).relayed_by(origin.run_id);
    start(CASE, store, &first, host).await;
    assert!(
        store
            .finish_coordinator_turn(first.run_id, host, RunStatus::Failed, Some("agent exited"))
            .await
            .expect(CASE),
        "{CASE}: the first relay fails"
    );
    let second = spec_at(agy, 2).relayed_by(origin.run_id);
    start(CASE, store, &second, host).await;
    let third = spec_at(htui, 3).relayed_by(origin.run_id);
    start(CASE, store, &third, host).await;

    let graphics = spec_at(GRAPHICS, 4);
    start(CASE, store, &graphics, host).await;
    let vulkan =
        spec_at(CoordinatorOwner::Project(ids::PROJECT_VULKAN), 5).relayed_by(graphics.run_id);
    start(CASE, store, &vulkan, host).await;

    let all = store
        .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 20)
        .await
        .expect(CASE);
    assert_eq!(
        all.iter().map(|turn| turn.run).collect::<Vec<_>>(),
        vec![third.run_id, second.run_id, first.run_id],
        "{CASE}: newest first, and only Platform's own relays"
    );
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 2)
            .await
            .expect(CASE)
            .iter()
            .map(|turn| turn.run)
            .collect::<Vec<_>>(),
        vec![third.run_id, second.run_id],
        "{CASE}: a limit of two keeps the newest two"
    );
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 0)
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: a limit of none lists none"
    );
    let failed = &all[2];
    assert_eq!(
        (
            failed.status,
            failed.failure.as_deref(),
            failed.project,
            failed.step
        ),
        (
            RunStatus::Failed,
            Some("agent exited"),
            ids::PROJECT_HTUI,
            first.step_id
        ),
        "{CASE}: the failure sentence rides along"
    );
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_SCOPE_GRAPHICS, 20)
            .await
            .expect(CASE)
            .iter()
            .map(|turn| (turn.run, turn.origin))
            .collect::<Vec<_>>(),
        vec![(vulkan.run_id, graphics.run_id)],
        "{CASE}: another workspace's relays are its own"
    );
    assert_eq!(
        store
            .relayed_turns(ids::PROJECT_HTUI, 20)
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: a project's own coordinator relayed to nobody"
    );
    // S7: a turn's listing is ids, status, times and one sentence. The destructuring names every
    // field of `RelayedTurn`, so a field that could carry proposal text breaks this build, and the
    // two rows show what each field holds for a running relay and for a failed one.
    let RelayedTurn {
        run,
        step,
        project,
        origin: from,
        status,
        started_at: _,
        finished_at,
        failure,
    } = &all[0];
    assert_eq!(
        (*run, *step, *project, *from, *status),
        (
            third.run_id,
            third.step_id,
            ids::PROJECT_HTUI,
            origin.run_id,
            RunStatus::Running
        ),
        "{CASE}: a running relay lists its ids and status"
    );
    assert_eq!(
        (finished_at.is_some(), failure.as_deref()),
        (false, None),
        "{CASE}: a running relay has no end and no sentence"
    );
    assert!(
        failed.finished_at.is_some(),
        "{CASE}: a failed relay lists when it ended"
    );
}

/// MOD-136 M4 S9: `coordinator_groups` lists the workspace's coordinator, then each member project's
/// in position order, every one even with no turn; a finished and a live turn count 2 and the live
/// one is the latest; an unknown workspace is `NotFound`.
pub(super) async fn coordinator_groups_list_the_workspace_then_each_project<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "coordinator_groups_list_the_workspace_then_each_project";
    let host = Uuid::now_v7();
    let group = |owner: CoordinatorOwner,
                 slug: &str,
                 turns: u32,
                 latest: Option<(&CoordinatorRunSpec, RunStatus, bool)>| {
        CoordinatorGroup {
            owner,
            slug: slug.to_owned(),
            turns,
            latest: latest.map(|(spec, status, finished)| CoordinatorTurn {
                run: spec.run_id,
                step: spec.step_id,
                status,
                agent_id: Some(ids::AGENT_CLAUDE),
                executing_box: Some(ids::BOX),
                finished_at: finished.then_some(spec.started_at),
            }),
            latest_started_at: latest.map(|(spec, _, _)| spec.started_at),
        }
    };
    let htui = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let agy = CoordinatorOwner::Project(ids::PROJECT_AGY);
    assert_eq!(
        store
            .coordinator_groups(ids::WORKSPACE_PLATFORM)
            .await
            .expect(CASE),
        vec![
            group(PLATFORM, "@platform", 0, None),
            group(htui, "htui", 0, None),
            group(agy, "agy", 0, None),
        ],
        "{CASE}: the workspace, then each project by position, before any turn"
    );

    let old = spec_at(htui, 1);
    start(CASE, store, &old, host).await;
    assert!(
        store
            .finish_coordinator_turn(old.run_id, host, RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: the first turn finishes"
    );
    let live = spec_at(htui, 2);
    start(CASE, store, &live, host).await;
    let groups = store
        .coordinator_groups(ids::WORKSPACE_PLATFORM)
        .await
        .expect(CASE);
    assert_eq!(groups.len(), 3, "{CASE}: {groups:?}");
    assert_eq!(
        (
            groups[1].turns,
            groups[1].latest.as_ref().map(|turn| (
                turn.run,
                turn.step,
                turn.status,
                turn.executing_box,
                turn.finished_at.is_some()
            ))
        ),
        (
            2,
            Some((
                live.run_id,
                live.step_id,
                RunStatus::Running,
                Some(ids::BOX),
                false
            ))
        ),
        "{CASE}: a finished and a live turn count two and the live one is the latest: {groups:?}"
    );
    assert_eq!(
        groups[1].latest_started_at,
        Some(live.started_at),
        "{CASE}: with its start"
    );
    assert_eq!(
        (groups[0].turns, groups[2].turns),
        (0, 0),
        "{CASE}: the other groups hold no turn"
    );
    assert_eq!(
        store
            .coordinator_groups(ids::WORKSPACE_GRAPHICS)
            .await
            .expect(CASE)
            .iter()
            .map(|group| (group.slug.as_str(), group.turns))
            .collect::<Vec<_>>(),
        vec![("@graphics", 0), ("vulkan-tutorials", 0)],
        "{CASE}: another workspace lists its own"
    );
    match store.coordinator_groups(WorkspaceId::new()).await {
        Err(StoreError::NotFound { entity, .. }) => {
            assert_eq!(entity, "workspace", "{CASE}: an unknown workspace");
        }
        other => panic!("{CASE}: expected NotFound workspace, got {other:?}"),
    }
}
