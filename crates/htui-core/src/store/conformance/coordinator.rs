//! MOD-136 M1: coordinator turns, item-less runs owned by a project or a workspace's scope row
//! (S3 owner, S4 writer, S5 readers, S6 activity).

use super::*;
use crate::model::{
    COORDINATOR_PHASE, CloseOutChecklist, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart,
    LivenessWindows, RunEvidence, RunSummary, StepOpening,
};
use crate::store::traits::{coordinator_owner_is_a_scope_row, coordinator_owner_not_the_scope_row};

/// A coordinator spec for `owner` on the fixture box, by the fixture user and agent.
fn coordinator_spec(owner: CoordinatorOwner) -> CoordinatorRunSpec {
    CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    )
}

/// A fresh workspace and its scope row: the scope-row owner of a coordinator.
async fn scope_owner<S: WriteStore>(case: &str, store: &S, slug: &str) -> (WorkspaceId, ProjectId) {
    let workspace = store
        .create_workspace(new_workspace(slug))
        .await
        .expect(case)
        .id;
    let scope = scope_of(case, store, workspace).await;
    (workspace, scope)
}

/// MOD-136 S4: `start_coordinator_run` mints an item-less `coordinator` run and its one step, for a
/// project owner and for a scope-row owner; a replay of the same spec answers `Started` and writes
/// nothing; `record_opening` lands on the step and `finish_chat_run` closes both rows.
pub(super) async fn start_coordinator_run_mints_an_item_less_turn<S: WriteStore>(store: &S) {
    const CASE: &str = "start_coordinator_run_mints_an_item_less_turn";
    let (workspace, scope_row) = scope_owner(CASE, store, "coordmint").await;
    for owner in [
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        CoordinatorOwner::Workspace {
            workspace,
            scope_row,
        },
    ] {
        let spec = coordinator_spec(owner);
        assert_eq!(
            store.start_coordinator_run(&spec).await.expect(CASE),
            CoordinatorStart::Started,
            "{CASE}: {owner:?}: a free owner starts its turn"
        );
        let run = store
            .run(spec.run_id)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: {owner:?}: the turn's run is stored"));
        assert_eq!(
            (
                run.kind,
                run.item_id,
                run.project_id,
                run.workspace_id,
                run.status,
                run.mode,
                run.target_box_id,
                run.executing_box_id,
                run.started_by,
            ),
            (
                RunKind::Coordinator,
                None,
                owner.project(),
                owner.workspace(),
                RunStatus::Running,
                RunMode::Manual,
                ids::BOX,
                Some(ids::BOX),
                ids::USER,
            ),
            "{CASE}: {owner:?}: an item-less manual run, running on the target box"
        );
        assert_eq!(
            (
                run.queued_at,
                run.started_at,
                run.finished_at,
                run.lease_box_id
            ),
            (spec.started_at, Some(spec.started_at), None, None),
            "{CASE}: {owner:?}: stamped with the spec's clock, open, holding no lease"
        );

        store
            .record_opening(spec.step_id, StepOpening::Handoff)
            .await
            .expect(CASE);
        let steps = store.run_steps(spec.run_id).await.expect(CASE);
        assert_eq!(steps.len(), 1, "{CASE}: {owner:?}: one step");
        let step = &steps[0];
        assert_eq!(
            (
                step.id,
                step.position,
                step.attempt,
                step.fanout_index,
                step.phase_name.as_str(),
                step.agent_id,
                step.model.as_deref(),
                step.status,
                step.finished_at,
            ),
            (
                spec.step_id,
                0,
                1,
                0,
                COORDINATOR_PHASE,
                Some(ids::AGENT_CLAUDE),
                Some("sonnet"),
                StepStatus::Running,
                None,
            ),
            "{CASE}: {owner:?}: the coordinator phase, the spec's agent and model, running"
        );

        assert_eq!(
            store.start_coordinator_run(&spec).await.expect(CASE),
            CoordinatorStart::Started,
            "{CASE}: {owner:?}: a replayed spec is stored already"
        );
        assert_eq!(
            store.run(spec.run_id).await.expect(CASE),
            Some(run.clone()),
            "{CASE}: {owner:?}: the replay wrote no run"
        );
        assert_eq!(
            store.run_steps(spec.run_id).await.expect(CASE),
            steps,
            "{CASE}: {owner:?}: the replay wrote no step"
        );

        let at = seam_clock();
        store
            .finish_chat_run(spec.run_id, spec.step_id, RunStatus::Done, at)
            .await
            .expect(CASE);
        let closed = store
            .run(spec.run_id)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: {owner:?}: the closed run is stored"));
        assert_eq!(
            (closed.status, closed.finished_at),
            (RunStatus::Done, Some(at)),
            "{CASE}: {owner:?}: the close ends the run"
        );
        let closed_steps = store.run_steps(spec.run_id).await.expect(CASE);
        assert_eq!(
            (closed_steps[0].status, closed_steps[0].finished_at),
            (StepStatus::Done, Some(at)),
            "{CASE}: {owner:?}: and its step"
        );
    }
}

/// MOD-136 D4: an owner has one live coordinator turn. A second spec for the same owner answers
/// `Live` with the first's run and step and writes nothing; another project and the scope row start
/// their own; a live graph run on the project does not block; once the first finishes, a new
/// turn starts.
pub(super) async fn one_live_coordinator_turn_per_owner<S: WriteStore>(store: &S) {
    const CASE: &str = "one_live_coordinator_turn_per_owner";
    let (workspace, scope_row) = scope_owner(CASE, store, "coordone").await;
    let item = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "beside a turn",
        ))
        .await
        .expect(CASE);
    let graph = store
        .create_run(new_run(ids::PROJECT_HTUI, item.id, Vec::new()))
        .await
        .expect(CASE);

    let project = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let first = coordinator_spec(project);
    assert_eq!(
        store.start_coordinator_run(&first).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: a live graph run on the project does not block its coordinator"
    );
    let second = coordinator_spec(project);
    assert_eq!(
        store.start_coordinator_run(&second).await.expect(CASE),
        CoordinatorStart::Live {
            run: first.run_id,
            step: first.step_id,
        },
        "{CASE}: a second turn of the same owner answers the first"
    );
    assert_eq!(
        store.run(second.run_id).await.expect(CASE),
        None,
        "{CASE}: the refused turn wrote no run"
    );
    assert_eq!(
        store.run_steps(second.run_id).await.expect(CASE),
        Vec::new(),
        "{CASE}: and no step"
    );
    assert_eq!(
        store.start_coordinator_run(&first).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: the live turn's own spec replays as started"
    );

    let other = coordinator_spec(CoordinatorOwner::Project(ids::PROJECT_AGY));
    assert_eq!(
        store.start_coordinator_run(&other).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: another project's coordinator is its own"
    );
    let workspace_owner = CoordinatorOwner::Workspace {
        workspace,
        scope_row,
    };
    let scoped = coordinator_spec(workspace_owner);
    assert_eq!(
        store.start_coordinator_run(&scoped).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: so is the scope row's"
    );
    let scoped_again = coordinator_spec(workspace_owner);
    assert_eq!(
        store
            .start_coordinator_run(&scoped_again)
            .await
            .expect(CASE),
        CoordinatorStart::Live {
            run: scoped.run_id,
            step: scoped.step_id,
        },
        "{CASE}: one per workspace as well"
    );

    store
        .finish_chat_run(first.run_id, first.step_id, RunStatus::Done, seam_clock())
        .await
        .expect(CASE);
    let third = coordinator_spec(project);
    assert_eq!(
        store.start_coordinator_run(&third).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: a finished turn frees its owner"
    );
    assert_eq!(
        store.run(graph.id).await.expect(CASE).map(|run| run.status),
        Some(RunStatus::Queued),
        "{CASE}: the graph run was never touched"
    );
}

/// MOD-136 S3: a turn names its owner rightly. A scope row is never a `Project` owner, and
/// `Workspace { workspace, scope_row }` needs `scope_row` to be `workspace`'s own; an unknown
/// project, box or agent is refused as `start_chat_run` refuses it. A refusal writes nothing.
pub(super) async fn a_coordinator_turn_must_name_its_owner_rightly<S: WriteStore>(store: &S) {
    const CASE: &str = "a_coordinator_turn_must_name_its_owner_rightly";
    let (workspace, scope_row) = scope_owner(CASE, store, "coordown").await;
    let other = store
        .create_workspace(new_workspace("coordother"))
        .await
        .expect(CASE)
        .id;
    let scope_slug = project_of(CASE, store, scope_row).await.slug;
    let htui_slug = project_of(CASE, store, ids::PROJECT_HTUI).await.slug;

    let named_as_a_project = coordinator_spec(CoordinatorOwner::Project(scope_row));
    assert_eq!(
        store.start_coordinator_run(&named_as_a_project).await,
        Err(StoreError::Constraint(coordinator_owner_is_a_scope_row(
            &scope_slug
        ))),
        "{CASE}: a scope row is not a project owner"
    );
    let of_another_workspace = coordinator_spec(CoordinatorOwner::Workspace {
        workspace: other,
        scope_row,
    });
    assert_eq!(
        store.start_coordinator_run(&of_another_workspace).await,
        Err(StoreError::Constraint(coordinator_owner_not_the_scope_row(
            &scope_slug,
            other
        ))),
        "{CASE}: another workspace's scope row is not this one's"
    );
    let not_a_scope_row = coordinator_spec(CoordinatorOwner::Workspace {
        workspace,
        scope_row: ids::PROJECT_HTUI,
    });
    assert_eq!(
        store.start_coordinator_run(&not_a_scope_row).await,
        Err(StoreError::Constraint(coordinator_owner_not_the_scope_row(
            &htui_slug, workspace
        ))),
        "{CASE}: an ordinary project is no scope row"
    );

    let unknown_project = coordinator_spec(CoordinatorOwner::Project(ProjectId::new()));
    let valid = coordinator_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    let unknown_box = CoordinatorRunSpec {
        target_box_id: BoxId::new(),
        ..valid.clone()
    };
    let unknown_agent = CoordinatorRunSpec {
        agent_id: AgentId::new(),
        ..valid.clone()
    };
    for (what, spec) in [
        ("project", &unknown_project),
        ("box", &unknown_box),
        ("agent", &unknown_agent),
    ] {
        let refused = store.start_coordinator_run(spec).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: an unknown {what} is a constraint, got {refused:?}"
        );
    }

    for spec in [
        &named_as_a_project,
        &of_another_workspace,
        &not_a_scope_row,
        &unknown_project,
        &unknown_box,
        &unknown_agent,
    ] {
        assert_eq!(
            store.run(spec.run_id).await.expect(CASE),
            None,
            "{CASE}: a refusal writes no run"
        );
        assert_eq!(
            store.run_steps(spec.run_id).await.expect(CASE),
            Vec::new(),
            "{CASE}: and no step"
        );
    }
    assert_eq!(
        store.start_coordinator_run(&valid).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: the refusals left the owner free"
    );

    // The owner now has a live turn, and `valid` is stored. A box, user or agent that names no
    // row is still refused before the live turn or the stored spec is looked at: on a new run that
    // finds the live turn (it would answer `Live`), and on a replay of `valid` (it would answer
    // `Started`). `unknown_box` and `unknown_agent` above share `valid`'s ids, so they are
    // the replays; the nil user is a refusal on both stores.
    let nil_user = CoordinatorRunSpec {
        started_by: UserId::default(),
        ..valid.clone()
    };
    let fresh = coordinator_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    let beside_live = [
        (
            "box",
            CoordinatorRunSpec {
                target_box_id: BoxId::new(),
                ..fresh.clone()
            },
        ),
        (
            "user",
            CoordinatorRunSpec {
                started_by: UserId::default(),
                ..fresh.clone()
            },
        ),
        (
            "agent",
            CoordinatorRunSpec {
                agent_id: AgentId::new(),
                ..fresh.clone()
            },
        ),
    ];
    for (what, spec) in &beside_live {
        let refused = store.start_coordinator_run(spec).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: an unknown {what} beside a live turn is a constraint, got {refused:?}"
        );
    }
    for (what, spec) in [
        ("box", &unknown_box),
        ("user", &nil_user),
        ("agent", &unknown_agent),
    ] {
        let refused = store.start_coordinator_run(spec).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: an unknown {what} on a replay is a constraint, got {refused:?}"
        );
    }
    assert_eq!(
        store.run(fresh.run_id).await.expect(CASE),
        None,
        "{CASE}: the refusals beside a live turn wrote no run"
    );
    assert_eq!(
        store.run_steps(valid.run_id).await.expect(CASE).len(),
        1,
        "{CASE}: and the replays left the stored turn its one step"
    );
    assert_eq!(
        store.start_coordinator_run(&valid).await.expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: a replay of the stored spec still answers Started"
    );
}

/// What the graph-run readers answer for the items under test, in one value to compare.
#[derive(Debug, PartialEq)]
struct GraphRunReads {
    summaries: Vec<ItemSummary>,
    ready: Vec<ItemSummary>,
    runs: Vec<Vec<RunSummary>>,
    checklists: Vec<CloseOutChecklist>,
    liveness: Vec<(LivenessWindows, Vec<RunEvidence>)>,
}

async fn graph_run_reads<S: WriteStore>(
    case: &str,
    store: &S,
    scope: &Scope,
    items: &[ItemId],
) -> GraphRunReads {
    let mut reads = GraphRunReads {
        summaries: store
            .items(scope, &ItemFilter::default())
            .await
            .expect(case),
        ready: store
            .items(
                scope,
                &ItemFilter {
                    ready: Some(true),
                    ..ItemFilter::default()
                },
            )
            .await
            .expect(case),
        runs: Vec::new(),
        checklists: Vec::new(),
        liveness: Vec::new(),
    };
    for &item in items {
        reads.runs.push(store.runs(item).await.expect(case));
        reads
            .checklists
            .push(store.close_out_checklist(item).await.expect(case));
        let liveness = store.liveness(item).await.expect(case);
        reads.liveness.push((liveness.windows, liveness.runs));
    }
    reads
}

/// MOD-136 S5: a live coordinator turn is in no graph-run reader. With a turn on a project that
/// holds an open item with no run, the fixture's done items and a live graph run, the item
/// summaries (and their latest run status), the ready list, each item's runs, close-out
/// checklist and liveness answer as without it, and `create_run` on the ready item still starts. A
/// scope-row turn is in neither `workspace_live_runs` nor `workspace_run_counts`. (`active_runs`,
/// `ready_items` and `queue_rows` are the backends' own, read beside this case.)
pub(super) async fn coordinator_turns_skip_every_graph_run_reader<S: WriteStore>(store: &S) {
    const CASE: &str = "coordinator_turns_skip_every_graph_run_reader";
    let scope = platform_scope();
    let idle = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "open, no run",
        ))
        .await
        .expect(CASE)
        .id;
    let busy = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "a live graph run",
        ))
        .await
        .expect(CASE)
        .id;
    store
        .create_run(new_run(ids::PROJECT_HTUI, busy, Vec::new()))
        .await
        .expect(CASE);
    let items = [idle, busy, ids::HTUI_ANA_1, ids::HTUI_FEAT_2];

    let (workspace, scope_row) = scope_owner(CASE, store, "coordread").await;
    let kind = ws_kind_of(CASE, store, scope_row).await;
    let scoped_item = store
        .mint_item(new_item(scope_row, kind, "a scope-row graph run"))
        .await
        .expect(CASE)
        .id;
    let scoped_run = store
        .create_run(new_run(scope_row, scoped_item, Vec::new()))
        .await
        .expect(CASE)
        .id;

    let without = graph_run_reads(CASE, store, &scope, &items).await;
    let live_without = store.workspace_live_runs(workspace).await.expect(CASE);
    let counts_without = workspace_counts(CASE, store, workspace).await;
    assert_eq!(
        live_without.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![scoped_run],
        "{CASE}: the scope row's graph run is its workspace's one live run"
    );
    assert_eq!(
        (counts_without.queued, counts_without.running),
        (1, 0),
        "{CASE}: queued, as created"
    );

    for owner in [
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        CoordinatorOwner::Workspace {
            workspace,
            scope_row,
        },
    ] {
        assert_eq!(
            store
                .start_coordinator_run(&coordinator_spec(owner))
                .await
                .expect(CASE),
            CoordinatorStart::Started,
            "{CASE}: {owner:?}"
        );
    }

    assert_eq!(
        graph_run_reads(CASE, store, &scope, &items).await,
        without,
        "{CASE}: no item reader sees a coordinator turn"
    );
    assert_eq!(
        store.workspace_live_runs(workspace).await.expect(CASE),
        live_without,
        "{CASE}: a workspace stop has no turn to wait on"
    );
    assert_eq!(
        workspace_counts(CASE, store, workspace).await,
        counts_without,
        "{CASE}: nor to count"
    );
    store
        .create_run(new_run(ids::PROJECT_HTUI, idle, Vec::new()))
        .await
        .expect("coordinator_turns_skip_every_graph_run_reader: the ready item starts a run");
}

/// `workspace_run_counts`'s row of `workspace`, or a panic naming the case.
async fn workspace_counts<S: WriteStore>(
    case: &str,
    store: &S,
    workspace: WorkspaceId,
) -> WorkspaceRunCounts {
    store
        .workspace_run_counts()
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.workspace_id == workspace)
        .unwrap_or_else(|| panic!("{case}: workspace {workspace} has a count row"))
}

/// MOD-136 S5: a live scope-row turn is a live run of its workspace (`is_active`, unlike the
/// readers above, which leave it out), so the workspace delete refuses, naming one run; once the
/// turn finishes, the delete passes and the finished turn goes with it, counted.
pub(super) async fn workspace_delete_refuses_while_a_coordinator_turn_is_live<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "workspace_delete_refuses_while_a_coordinator_turn_is_live";
    let (workspace, scope_row) = scope_owner(CASE, store, "coordbusy").await;
    let spec = coordinator_spec(CoordinatorOwner::Workspace {
        workspace,
        scope_row,
    });
    store.start_coordinator_run(&spec).await.expect(CASE);
    assert_eq!(
        store.delete_workspace(workspace).await,
        Err(StoreError::Constraint(workspace_has_live_run(
            "coordbusy",
            1
        ))),
        "{CASE}: a live turn refuses the delete"
    );
    assert!(
        store.workspace(workspace).await.expect(CASE).is_some(),
        "{CASE}: the workspace is still there"
    );
    assert_eq!(
        store
            .run(spec.run_id)
            .await
            .expect(CASE)
            .map(|run| run.status),
        Some(RunStatus::Running),
        "{CASE}: and the turn is untouched"
    );

    store
        .finish_chat_run(spec.run_id, spec.step_id, RunStatus::Done, seam_clock())
        .await
        .expect(CASE);
    let done = store.delete_workspace(workspace).await.expect(CASE);
    assert_eq!(
        done.runs, 1,
        "{CASE}: the finished turn went with the workspace"
    );
    assert_eq!(
        store.run(spec.run_id).await.expect(CASE),
        None,
        "{CASE}: gone"
    );
}

/// MOD-136 S6: a coordinator turn's events read as a conversation. Its start writes nothing;
/// its failed step's event and its failed run's event carry `chat` and no item, as a chat's do; a
/// graph run's failed step does not carry `chat`.
pub(super) async fn a_coordinator_turns_events_read_as_a_conversation<
    S: WriteStore + ActivityStore,
>(
    store: &S,
) {
    const CASE: &str = "a_coordinator_turns_events_read_as_a_conversation";
    no_activity_yet(CASE, store).await;
    let at = seam_clock();
    let mut cursor = None;
    let spec = coordinator_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    store.start_coordinator_run(&spec).await.expect(CASE);
    assert_eq!(
        written(CASE, store, &mut cursor).await,
        Vec::new(),
        "{CASE}: a turn's start writes nothing"
    );

    assert!(
        store
            .transition_step(spec.step_id, StepStatus::Running, StepStatus::Failed, at)
            .await
            .expect(CASE),
        "{CASE}: the turn's step fails"
    );
    let events = written(CASE, store, &mut cursor).await;
    assert_eq!(
        kinds_of(&events),
        [(ActivityKind::StepFailed, Some(spec.step_id))],
        "{CASE}: {events:?}"
    );
    assert_eq!(
        (
            events[0].run,
            events[0].chat,
            events[0].item,
            events[0].project
        ),
        (Some(spec.run_id), true, None, Some(ids::PROJECT_HTUI)),
        "{CASE}: a turn's failed step is a conversation's, with no item"
    );

    store
        .fail_run(spec.run_id, "agent exited", at)
        .await
        .expect(CASE);
    let events = written(CASE, store, &mut cursor).await;
    assert_eq!(events.len(), 1, "{CASE}: {events:?}");
    assert_eq!(
        (
            events[0].kind,
            events[0].run,
            events[0].chat,
            events[0].item,
            events[0].text.as_str(),
        ),
        (
            ActivityKind::RunFailed,
            Some(spec.run_id),
            true,
            None,
            "agent exited",
        ),
        "{CASE}: and so is its failed run"
    );

    let run = claimed(CASE, store, ids::HTUI_ANA_2, Uuid::now_v7(), at).await;
    written(CASE, store, &mut cursor).await;
    let step = step_at(CASE, store, run, (0, 1, 0), StepStatus::Failed, at).await;
    let events = written(CASE, store, &mut cursor).await;
    assert_eq!(
        kinds_of(&events),
        [(ActivityKind::StepFailed, Some(step))],
        "{CASE}: {events:?}"
    );
    assert_eq!(
        (events[0].chat, events[0].item),
        (false, Some(ids::HTUI_ANA_2)),
        "{CASE}: a graph run's failed step is not a conversation's"
    );
}

/// The coordinator turn `spec`'s waiting row for the request `permission`: its subject is the
/// turn's owner, its project the run's, and its step the turn's one step (S4, S7).
async fn coordinator_row<S: WriteStore>(
    case: &str,
    store: &S,
    spec: &CoordinatorRunSpec,
    permission: PermissionId,
) -> WaitingPermission {
    WaitingPermission {
        subject: WaitingSubject::Coordinator(spec.owner),
        project: spec.owner.project(),
        run_queued_at: run_row(case, store, spec.run_id).await.queued_at,
        step_position: 0,
        step_attempt: 1,
        step_fanout_index: 0,
        step_fanned: false,
        phase_name: COORDINATOR_PHASE.to_owned(),
        permission: permission_row(case, store, permission).await,
    }
}

/// `rows` in `permission.id` order, so a comparison does not lean on the `created_at` order of
/// requests parked a moment apart.
fn by_id(mut rows: Vec<WaitingPermission>) -> Vec<WaitingPermission> {
    rows.sort_by_key(|row| row.permission.id);
    rows
}

/// What `open_permissions(scope)` lists, in `permission.id` order.
async fn listed_by_id<S: WriteStore>(
    case: &str,
    store: &S,
    scope: &Scope,
) -> Vec<WaitingPermission> {
    by_id(store.open_permissions(scope).await.expect(case))
}

/// MOD-136 S7, S8: `open_permissions` lists a coordinator turn's pending request with no item,
/// as `WaitingSubject::Coordinator`, while its run is `running` and holds no lease (the TUI
/// host) or a live lease under the request's owner (the executor host). Another owner's live
/// lease and a lapsed one hide it; a finished turn's request is not listed; a chat run's never
/// is, leased or not; an item run's request still lists as an `Item`.
pub(super) async fn open_permissions_list_a_coordinator_turns_request<S: WriteStore>(store: &S) {
    const CASE: &str = "open_permissions_list_a_coordinator_turns_request";
    let at = seam_clock();
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let platform = platform_scope();

    // An item run's request lists as an `Item`, as before.
    let item_run = claimed(CASE, store, ids::HTUI_ANA_2, a, at).await;
    let item_step = running_step(CASE, store, item_run, (0, 1, 0), at).await;
    let item_request = parked(
        CASE,
        store,
        open_request(item_run, item_step, RelaySessionId::new(), "req-item", a),
    )
    .await;
    let item_row = WaitingPermission {
        subject: WaitingSubject::Item {
            item: ids::HTUI_ANA_2,
            item_key: "ANA-2".to_owned(),
            key_prefix: "ANA".to_owned(),
            key_number: 2,
        },
        project: ids::PROJECT_HTUI,
        run_queued_at: run_row(CASE, store, item_run).await.queued_at,
        step_position: 0,
        step_attempt: 1,
        step_fanout_index: 0,
        step_fanned: false,
        phase_name: "implement".to_owned(),
        permission: permission_row(CASE, store, item_request).await,
    };
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        vec![item_row.clone()],
        "{CASE}: precondition: the item run's request lists as an item's"
    );

    // A project's turn, under a live lease: listed beside the item's.
    let project_turn = coordinator_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    assert_eq!(
        store
            .start_coordinator_run(&project_turn)
            .await
            .expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: the project's turn starts"
    );
    assert!(
        store
            .take_lease(project_turn.run_id, ids::BOX, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: A takes the turn's free lease"
    );
    let project_request = parked(
        CASE,
        store,
        open_request(
            project_turn.run_id,
            project_turn.step_id,
            RelaySessionId::new(),
            "req-coordinator",
            a,
        ),
    )
    .await;
    let project_row = coordinator_row(CASE, store, &project_turn, project_request).await;
    let both = by_id(vec![item_row.clone(), project_row.clone()]);
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: a turn's request lists under its owner's live lease, with no item"
    );
    let graphics = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    };
    assert_eq!(
        store.open_permissions(&graphics).await.expect(CASE),
        vec![],
        "{CASE}: another workspace lists nothing"
    );

    // No lease (the TUI host): still listed. Another owner's live lease or a lapsed one: not.
    assert!(
        store
            .release_lease(project_turn.run_id, a)
            .await
            .expect(CASE),
        "{CASE}: A releases the turn's lease"
    );
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: a turn with no lease lists its request (the TUI host)"
    );
    assert!(
        store
            .take_lease(project_turn.run_id, ids::BOX, b, LEASE)
            .await
            .expect(CASE),
        "{CASE}: B takes the released lease"
    );
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        vec![item_row.clone()],
        "{CASE}: A's request is not listed under B's live lease (owner match)"
    );
    assert!(
        store
            .release_lease(project_turn.run_id, b)
            .await
            .expect(CASE),
        "{CASE}: B releases it"
    );
    assert!(
        store
            .take_lease(project_turn.run_id, ids::BOX, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: A takes the lease again"
    );
    assert!(
        store
            .refresh_lease(project_turn.run_id, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses"
    );
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        vec![item_row.clone()],
        "{CASE}: a lapsed lease is not the no-lease arm"
    );
    assert!(
        store
            .release_lease(project_turn.run_id, a)
            .await
            .expect(CASE),
        "{CASE}: A releases the lapsed lease"
    );
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: released again, the request lists again"
    );

    // A workspace's turn, on its scope row: listed under the workspace's scope only.
    let (workspace, scope_row) = scope_owner(CASE, store, "coordperm").await;
    let owner = CoordinatorOwner::Workspace {
        workspace,
        scope_row,
    };
    let workspace_turn = coordinator_spec(owner);
    assert_eq!(
        store
            .start_coordinator_run(&workspace_turn)
            .await
            .expect(CASE),
        CoordinatorStart::Started,
        "{CASE}: the workspace's turn starts"
    );
    assert!(
        store
            .take_lease(workspace_turn.run_id, ids::BOX, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: A takes the workspace turn's free lease"
    );
    let workspace_request = parked(
        CASE,
        store,
        open_request(
            workspace_turn.run_id,
            workspace_turn.step_id,
            RelaySessionId::new(),
            "req-workspace",
            a,
        ),
    )
    .await;
    let workspace_row = coordinator_row(CASE, store, &workspace_turn, workspace_request).await;
    assert_eq!(
        workspace_row.subject,
        WaitingSubject::Coordinator(owner),
        "{CASE}: a scope-row turn's subject names the workspace and its scope row"
    );
    assert_eq!(
        workspace_row.project, scope_row,
        "{CASE}: and its project is the scope row"
    );
    let scope = Scope {
        workspace_id: workspace,
        project_ids: vec![scope_row],
    };
    assert_eq!(
        store.open_permissions(&scope).await.expect(CASE),
        vec![workspace_row.clone()],
        "{CASE}: the workspace's scope lists its turn's request"
    );
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: a scope that holds no scope row does not list it"
    );
    assert!(
        store
            .release_lease(workspace_turn.run_id, a)
            .await
            .expect(CASE),
        "{CASE}: A releases the workspace turn's lease"
    );
    assert_eq!(
        store.open_permissions(&scope).await.expect(CASE),
        vec![workspace_row],
        "{CASE}: a scope-row turn with no lease lists its request too"
    );

    // A chat run's request is never listed, under a live lease or none.
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    assert!(
        store
            .take_lease(chat.run_id, ids::BOX, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: A takes the chat run's free lease"
    );
    parked(
        CASE,
        store,
        open_request(
            chat.run_id,
            chat.step_id,
            RelaySessionId::new(),
            "req-chat",
            a,
        ),
    )
    .await;
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: a leased chat run's request is not listed"
    );
    assert!(
        store.release_lease(chat.run_id, a).await.expect(CASE),
        "{CASE}: A releases the chat run's lease"
    );
    assert_eq!(
        listed_by_id(CASE, store, &platform).await,
        both,
        "{CASE}: nor is an unleased chat run's: the no-lease arm is the coordinator's alone"
    );

    // A finished turn's request is not listed; the item's stays.
    for turn in [&project_turn, &workspace_turn] {
        store
            .finish_chat_run(turn.run_id, turn.step_id, RunStatus::Done, at)
            .await
            .expect(CASE);
    }
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        vec![item_row],
        "{CASE}: a finished turn's request is not listed"
    );
    assert_eq!(
        store.open_permissions(&scope).await.expect(CASE),
        vec![],
        "{CASE}: nor is the finished workspace turn's"
    );
}
