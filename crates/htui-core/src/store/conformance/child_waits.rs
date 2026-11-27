//! MOD-143 T3: a parent's children and the wait.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-143 T3: the store operations of the wait. `item_children` and `child_runs` read a parent's
// children, `wait_run` parks a run at its subgraph node, `pending_wakes` and `wake_run` wake it
// once every child is terminal, `cancel_waiting_run` cancels it lease-less, `claim_run` lets a
// child past its waiting parent (S9), and `pending_commands` lists a waiting run's cancel.
// ------------------------------------------------------------------------------------------

/// MOD-143 T3: a running `subgraph` step of `run` at position 1.
pub(super) async fn subgraph_step<S: WriteStore>(case: &str, store: &S, run: RunId) -> StepId {
    let step = store
        .create_step(role_step(run, 1, StepRole::Subgraph, None, None))
        .await
        .expect(case)
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, seam_clock())
            .await
            .expect(case),
        "{case}: the subgraph step runs"
    );
    step
}

/// MOD-143 T3: a fresh item's run from `workspace` over `scope`, claimed by `owner`, with a
/// running `subgraph` step, then parked `waiting` by [`WriteStore::wait_run`].
pub(super) async fn waiting_parent<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    workspace: Option<WorkspaceId>,
    scope: Vec<RepoId>,
) -> (RunId, StepId) {
    let item = minted(case, store, "subgraph parent").await;
    let run = store
        .create_run(NewRun {
            workspace_id: workspace,
            ..new_run(ids::PROJECT_HTUI, item, scope)
        })
        .await
        .expect(case)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, seam_clock(), LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: the parent run is claimed"
    );
    let step = subgraph_step(case, store, run).await;
    assert!(
        store.wait_run(run, owner).await.expect(case),
        "{case}: the parent waits on its children"
    );
    (run, step)
}

/// MOD-143 T3: a queued child run of a fresh item under `parent`'s subgraph `step`.
pub(super) async fn child_run_of<S: WriteStore>(
    case: &str,
    store: &S,
    parent: RunId,
    step: StepId,
    scope: Vec<RepoId>,
) -> RunId {
    let item = minted(case, store, "subgraph child").await;
    store
        .create_run(NewRun {
            parent_run_id: Some(parent),
            parent_step_id: Some(step),
            ..new_run(ids::PROJECT_HTUI, item, scope)
        })
        .await
        .expect(case)
        .id
}

/// MOD-143 T3: `item_children` lists the items whose live `parent` link points at the item, each
/// as `items()` projects it, by item id. A tombstoned link is left out, and a child's `state()`
/// reads its latest run. An unknown item, or one without children, answers none.
pub(super) async fn item_children_lists_the_live_parent_links<S: WriteStore>(store: &S) {
    const CASE: &str = "item_children_lists_the_live_parent_links";
    let parent = minted(CASE, store, "subgraph parent").await;
    let mut linked = Vec::new();
    for title in ["queued child", "cancelled child", "withdrawn child"] {
        let child = minted(CASE, store, title).await;
        let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, child, None).await;
        propose_unleased(store, child, LinkKind::Parent, parent, step)
            .await
            .expect(CASE);
        linked.push((child, run, step));
    }
    let [
        (queued_child, _, _),
        (cancelled_child, cancelled_run, _),
        (gone_child, _, gone_step),
    ] = linked[..]
    else {
        unreachable!("{CASE}: three children")
    };
    store
        .finish_run(cancelled_run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    withdraw_unleased(CASE, store, gone_child, LinkKind::Parent, parent, gone_step).await;
    minted(CASE, store, "unlinked item").await;

    let children = store.item_children(parent).await.expect(CASE);
    let mut expected = vec![queued_child, cancelled_child];
    expected.sort_unstable();
    assert_eq!(
        children.iter().map(|child| child.id).collect::<Vec<_>>(),
        expected,
        "{CASE}: the live parent links' children, by item id; the tombstoned one is left out"
    );
    let listed = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE);
    for child in &children {
        let row = listed
            .iter()
            .find(|row| row.id == child.id)
            .unwrap_or_else(|| panic!("{CASE}: items() lists the child {}", child.id));
        assert_eq!(child, row, "{CASE}: each child as items() projects it");
    }
    let state = |id: ItemId| {
        children
            .iter()
            .find(|child| child.id == id)
            .map(ItemSummary::state)
    };
    assert_eq!(
        state(queued_child),
        Some(ItemState::Queued),
        "{CASE}: a child reads its queued latest run"
    );
    assert_eq!(
        state(cancelled_child),
        Some(ItemState::Open),
        "{CASE}: a cancelled run is skipped, as items() skips it"
    );
    assert_eq!(
        store.item_children(ItemId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: an unknown parent has no children"
    );
    assert_eq!(
        store.item_children(queued_child).await.expect(CASE),
        Vec::new(),
        "{CASE}: an item no link points at has no children"
    );
}

/// MOD-143 T3: `child_runs` answers every run whose `parent_run_id` is the run, whole rows, in
/// `(queued_at, id)` order, a terminal child included. A run without children answers none.
pub(super) async fn child_runs_lists_a_parent_runs_children<S: WriteStore>(store: &S) {
    const CASE: &str = "child_runs_lists_a_parent_runs_children";
    let owner = Uuid::now_v7();
    let (parent, step) = waiting_parent(CASE, store, owner, None, Vec::new()).await;
    let first = child_run_of(CASE, store, parent, step, Vec::new()).await;
    let second = child_run_of(CASE, store, parent, step, Vec::new()).await;
    store
        .finish_run(second, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let mut expected = Vec::new();
    for run in [first, second] {
        expected.push(run_row(CASE, store, run).await);
    }
    expected.sort_unstable_by_key(|run| (run.queued_at, run.id));
    assert_eq!(
        store.child_runs(parent).await.expect(CASE),
        expected,
        "{CASE}: both children, whole rows, in (queued_at, id) order"
    );
    assert_eq!(
        store.child_runs(first).await.expect(CASE),
        Vec::new(),
        "{CASE}: a child has no children"
    );
    assert_eq!(
        store.child_runs(RunId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: an unknown run has none"
    );
}

/// MOD-143 T3: `wait_run` moves the owner's `running` run to `waiting` and releases its lease as
/// `release_lease` does, keeping `executing_box_id` and `lease_box_id`. No step moves: the
/// subgraph step stays `running`. The item reads `running` (S2).
pub(super) async fn wait_run_releases_the_lease_and_keeps_the_box<S: WriteStore>(store: &S) {
    const CASE: &str = "wait_run_releases_the_lease_and_keeps_the_box";
    let owner = Uuid::now_v7();
    let item = minted(CASE, store, "waits").await;
    let run = claimed_in(CASE, store, item, None, owner).await;
    let step = subgraph_step(CASE, store, run).await;
    store
        .create_step(new_run_step(run, 2, 1, 0))
        .await
        .expect(CASE);
    let steps_before = store.run_steps(run).await.expect(CASE);

    assert!(
        store.wait_run(run, owner).await.expect(CASE),
        "{CASE}: the owner parks its running run"
    );
    let waiting = run_row(CASE, store, run).await;
    assert_eq!(
        (waiting.status, waiting.finished_at),
        (RunStatus::Waiting, None),
        "{CASE}: the run waits, and has not finished"
    );
    assert_eq!(
        (waiting.executing_box_id, waiting.lease_box_id),
        (Some(ids::BOX), Some(ids::BOX)),
        "{CASE}: the executing box and the lease's box are kept"
    );
    assert_leased_for(
        CASE,
        &waiting,
        TimeDelta::zero(),
        "the lease is released at the store's now",
    );
    assert!(
        !store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: the owner is cleared, so its heartbeat matches no row"
    );
    assert_eq!(
        store.run_steps(run).await.expect(CASE),
        steps_before,
        "{CASE}: no step moves"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await.status,
        StepStatus::Running,
        "{CASE}: the subgraph step stays running"
    );
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Running,
        "{CASE}: the item over a waiting run reads `running` (S2)"
    );
}

/// MOD-143 T3: `wait_run` answers `false` and writes nothing for another owner, a run that is not
/// `running`, and a run with a pending cancel (the cancel wins, as in `stop_run`). An unknown run
/// is `NotFound`.
pub(super) async fn wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel";
    let (owner, stranger) = (Uuid::now_v7(), Uuid::now_v7());
    let unknown = RunId::new();
    assert_eq!(
        store.wait_run(unknown, owner).await,
        Err(StoreError::NotFound {
            entity: "run",
            id: unknown.to_string(),
        }),
        "{CASE}: an unknown run is NotFound"
    );

    let item = minted(CASE, store, "refused wait").await;
    let run = claimed_in(CASE, store, item, None, owner).await;
    subgraph_step(CASE, store, run).await;
    let running = run_row(CASE, store, run).await;
    let refused = async |what: &str, run: RunId, owner: Uuid| {
        let before = run_row(CASE, store, run).await;
        assert!(
            !store.wait_run(run, owner).await.expect(CASE),
            "{CASE}: {what}: refused"
        );
        assert_eq!(
            run_row(CASE, store, run).await,
            before,
            "{CASE}: {what}: and nothing is written"
        );
    };
    refused("another owner", run, stranger).await;
    let queued_item = minted(CASE, store, "queued").await;
    let queued = create_scoped_run(CASE, store, queued_item, None).await;
    refused("a queued run", queued, owner).await;

    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the running run's cancel writes its row");
    };
    refused("a pending cancel", run, owner).await;
    assert_eq!(
        run_row(CASE, store, run).await,
        running,
        "{CASE}: the run is still running"
    );
    assert!(
        store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the cancel is resolved"
    );
    assert!(
        store.wait_run(run, owner).await.expect(CASE),
        "{CASE}: the owner's wait now goes through"
    );
    refused("a waiting run", run, owner).await;
}

/// MOD-143 T3: `pending_wakes(box)` lists a `waiting` run executing on the box once every child
/// is terminal and its workspace has no stop row, in `(queued_at, id)` order. A live child hides
/// it, a stop row hides it, and another box does not list it.
pub(super) async fn pending_wakes_lists_a_waiting_run_once_every_child_is_terminal<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "pending_wakes_lists_a_waiting_run_once_every_child_is_terminal";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = fresh_workspace(CASE, store, "wakes").await;
    let (parent, step) = waiting_parent(CASE, store, owner, Some(workspace), Vec::new()).await;
    let first = child_run_of(CASE, store, parent, step, Vec::new()).await;
    let second = child_run_of(CASE, store, parent, step, Vec::new()).await;
    let (lone, _) = waiting_parent(CASE, store, owner, None, Vec::new()).await;
    let wakes = async || {
        store
            .pending_wakes(ids::BOX)
            .await
            .expect(CASE)
            .into_iter()
            .filter(|run| [parent, lone].contains(run))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        wakes().await,
        vec![lone],
        "{CASE}: a live child hides its parent; a waiting run without children is listed"
    );
    store
        .finish_run(first, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    assert_eq!(
        wakes().await,
        vec![lone],
        "{CASE}: one live child still hides it"
    );
    store
        .finish_run(second, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    let mut both = vec![
        (run_row(CASE, store, parent).await.queued_at, parent),
        (run_row(CASE, store, lone).await.queued_at, lone),
    ];
    both.sort_unstable();
    let both: Vec<RunId> = both.into_iter().map(|(_, run)| run).collect();
    assert_eq!(
        wakes().await,
        both,
        "{CASE}: every child terminal, the parent is listed, in (queued_at, id) order"
    );
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(wakes().await, vec![lone], "{CASE}: a stop row hides it");
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert_eq!(wakes().await, both, "{CASE}: and it is listed again");
    assert_eq!(
        store.pending_wakes(BoxId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: another box lists none of them"
    );
}

/// MOD-143 T3: `wake_run` is one admission. A TTL out of range is `Constraint`, then an unknown
/// run, then an unknown box, is `NotFound`. `NotClaimable` for a live child, another box or a
/// pending cancel; then `WorkspaceStopped`, which writes nothing; then `SlotFull`, which leaves the
/// run `waiting`; then `Admitted`: `running`, the lease taken as `take_lease` takes it.
pub(super) async fn wake_run_admits_under_the_slot<S: WriteStore>(store: &S) {
    const CASE: &str = "wake_run_admits_under_the_slot";
    let (owner, waker) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    for ttl in [
        TimeDelta::microseconds(-1),
        MAX_LEASE_TTL + TimeDelta::microseconds(1),
    ] {
        let answer = store.wake_run(RunId::new(), ids::BOX, waker, ttl).await;
        assert!(
            matches!(answer, Err(StoreError::Constraint(_))),
            "{CASE}: a TTL out of range is Constraint before any read, got {answer:?}"
        );
    }
    let unknown = RunId::new();
    assert_eq!(
        store.wake_run(unknown, ids::BOX, waker, LEASE).await,
        Err(StoreError::NotFound {
            entity: "run",
            id: unknown.to_string(),
        }),
        "{CASE}: an unknown run is NotFound"
    );

    let workspace = fresh_workspace(CASE, store, "woken").await;
    let (run, step) = waiting_parent(CASE, store, owner, Some(workspace), Vec::new()).await;
    let nowhere = BoxId::new();
    assert_eq!(
        store.wake_run(run, nowhere, waker, LEASE).await,
        Err(StoreError::NotFound {
            entity: "box",
            id: nowhere.to_string(),
        }),
        "{CASE}: an unknown box is NotFound"
    );
    let child = child_run_of(CASE, store, run, step, Vec::new()).await;
    let waiting = run_row(CASE, store, run).await;
    let refused = async |what: &str, box_id: BoxId, expected: Claim| {
        assert_eq!(
            store.wake_run(run, box_id, waker, LEASE).await.expect(CASE),
            expected,
            "{CASE}: {what}"
        );
        assert_eq!(
            run_row(CASE, store, run).await,
            waiting,
            "{CASE}: {what}: nothing is written"
        );
    };
    refused("a live child", ids::BOX, Claim::NotClaimable).await;
    store
        .finish_run(child, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    let (elsewhere, _) = driven_child_box(CASE, store, "wake-elsewhere").await;
    refused("another box", elsewhere, Claim::NotClaimable).await;
    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the waiting run's cancel writes its row");
    };
    refused("a pending cancel", ids::BOX, Claim::NotClaimable).await;
    assert!(
        store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the cancel is resolved"
    );

    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    refused(
        "a stopped workspace",
        ids::BOX,
        Claim::WorkspaceStopped { workspace },
    )
    .await;
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );

    let version = fixture_box_row(store, CASE).await.edit_version;
    applied(
        CASE,
        store
            .set_queue_setting(
                QueueTarget::Box(ids::BOX),
                QueueSetting::MaxConcurrentItems,
                json!(1),
                QueueToken::EditVersion(version),
            )
            .await
            .expect(CASE),
    );
    let filler_item = minted(CASE, store, "filler").await;
    let filler = claimed_in(CASE, store, filler_item, None, owner).await;
    refused(
        "the box's one slot is taken",
        ids::BOX,
        Claim::SlotFull {
            running: 1,
            limit: 1,
        },
    )
    .await;
    assert!(
        store.stop_run(filler, owner).await.expect(CASE),
        "{CASE}: the filler stops and frees the slot"
    );

    assert_eq!(
        store
            .wake_run(run, ids::BOX, waker, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the run wakes"
    );
    let woken = run_row(CASE, store, run).await;
    assert_eq!(
        (woken.status, woken.executing_box_id, woken.lease_box_id),
        (RunStatus::Running, Some(ids::BOX), Some(ids::BOX)),
        "{CASE}: running on its box, the lease taken there"
    );
    assert_leased_for(CASE, &woken, LEASE, "the woken run");
    assert!(
        store.refresh_lease(run, waker, LEASE).await.expect(CASE),
        "{CASE}: the waker holds the lease"
    );
    assert!(
        !store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: the first owner holds nothing"
    );
    assert_eq!(
        store
            .wake_run(run, ids::BOX, Uuid::now_v7(), LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: a second wake finds the run running"
    );
}

/// MOD-143 S9: `claim_run`'s overlap skips the run named by the candidate's `parent_run_id`, so
/// a child sharing its waiting parent's whole-repo scope is admitted. Every other run still
/// overlaps: a run that is no child of it, and a second child against its running sibling.
pub(super) async fn claim_run_lets_a_child_past_its_waiting_parent<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_lets_a_child_past_its_waiting_parent";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "subgraph-core", true))
        .await
        .expect(CASE)
        .id;
    let (parent, step) = waiting_parent(CASE, store, owner, None, vec![repo]).await;
    let first = child_run_of(CASE, store, parent, step, vec![repo]).await;
    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the child is admitted past its waiting parent"
    );

    let stranger_item = minted(CASE, store, "no child").await;
    let stranger = store
        .create_run(new_run(ids::PROJECT_HTUI, stranger_item, vec![repo]))
        .await
        .expect(CASE)
        .id;
    let answer = store
        .claim_run(stranger, ids::BOX, owner, at, LEASE)
        .await
        .expect(CASE);
    assert!(
        matches!(answer, Claim::Overlaps { with, .. } if with == parent),
        "{CASE}: a run that is no child overlaps the waiting parent, got {answer:?}"
    );

    let second = child_run_of(CASE, store, parent, step, vec![repo]).await;
    let answer = store
        .claim_run(second, ids::BOX, owner, at, LEASE)
        .await
        .expect(CASE);
    assert!(
        matches!(answer, Claim::Overlaps { with, .. } if with == first),
        "{CASE}: a second child overlaps its running sibling, got {answer:?}"
    );
}

/// MOD-143 T3: `cancel_waiting_run` is `cancel_stopped_run`'s contract over `waiting`: the run and
/// every unsettled step (the running subgraph step included) move to `cancelled` at the caller's
/// clock, and a pending cancel is applied. It refuses a run that is not `waiting` (a stopped one
/// included) and another box, writing nothing; `cancel_stopped_run` refuses a waiting run.
pub(super) async fn cancel_waiting_run_cancels_its_steps<S: WriteStore>(store: &S) {
    const CASE: &str = "cancel_waiting_run_cancels_its_steps";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let when = at + TimeDelta::minutes(1);
    let unknown = RunId::new();
    for box_id in [Some(ids::BOX), None] {
        assert_eq!(
            store.cancel_waiting_run(unknown, box_id, when).await,
            Err(StoreError::NotFound {
                entity: "run",
                id: unknown.to_string(),
            }),
            "{CASE}: an unknown run is NotFound"
        );
    }

    let item = minted(CASE, store, "cancelled while waiting").await;
    let run = claimed_in(CASE, store, item, None, owner).await;
    let done = done_step(CASE, store, run, (0, 1, 0), at).await;
    let step = subgraph_step(CASE, store, run).await;
    assert!(
        !store
            .cancel_waiting_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a running run is refused"
    );
    assert!(
        store.wait_run(run, owner).await.expect(CASE),
        "{CASE}: the run waits"
    );
    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the waiting run's cancel writes its row");
    };
    let waiting = run_row(CASE, store, run).await;
    for (box_id, what) in [
        (Some(BoxId::new()), "another box"),
        (None, "no box, for a run that executes on one"),
    ] {
        assert!(
            !store
                .cancel_waiting_run(run, box_id, when)
                .await
                .expect(CASE),
            "{CASE}: {what} is refused"
        );
        assert_eq!(
            run_row(CASE, store, run).await,
            waiting,
            "{CASE}: {what}: nothing is written"
        );
    }
    assert!(
        !store
            .cancel_stopped_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: cancel_stopped_run refuses a waiting run"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        waiting,
        "{CASE}: and writes nothing"
    );

    assert!(
        store
            .cancel_waiting_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: the box cancels its waiting run"
    );
    let cancelled = run_row(CASE, store, run).await;
    assert_eq!(
        (
            cancelled.status,
            cancelled.finished_at,
            cancelled.failure.as_deref()
        ),
        (RunStatus::Cancelled, Some(when), None),
        "{CASE}: cancelled at the caller's clock, no failure"
    );
    let subgraph = step_row(CASE, store, run, step).await;
    assert_eq!(
        (subgraph.status, subgraph.finished_at),
        (StepStatus::Cancelled, Some(when)),
        "{CASE}: the running subgraph step is cancelled at the caller's clock"
    );
    assert_eq!(
        step_row(CASE, store, run, done).await.status,
        StepStatus::Done,
        "{CASE}: the done step keeps its status"
    );
    assert!(
        !store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the pending cancel row was applied with the run"
    );
    assert!(
        !store
            .cancel_waiting_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a second cancel finds the run cancelled"
    );

    let stopped_item = minted(CASE, store, "stopped").await;
    let stopped = claimed_in(CASE, store, stopped_item, None, owner).await;
    assert!(
        store.stop_run(stopped, owner).await.expect(CASE),
        "{CASE}: a second run stops"
    );
    let before = run_row(CASE, store, stopped).await;
    assert!(
        !store
            .cancel_waiting_run(stopped, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a stopped run is not waiting"
    );
    assert_eq!(
        run_row(CASE, store, stopped).await,
        before,
        "{CASE}: and is left as it was"
    );
}

/// MOD-143 T3: a waiting run holds no lease, so the box branch of `pending_commands` lists its
/// cancel, whoever polls the box it executes on, and another box's poll does not. The box applies
/// it with [`WriteStore::cancel_waiting_run`].
pub(super) async fn pending_commands_lists_a_waiting_runs_cancel<S: WriteStore>(store: &S) {
    const CASE: &str = "pending_commands_lists_a_waiting_runs_cancel";
    let owner = Uuid::now_v7();
    let (run, _) = waiting_parent(CASE, store, owner, None, Vec::new()).await;
    let CancelRequest::Inserted(listed) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: a waiting run's cancel writes its row");
    };
    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::Waiting,
        "{CASE}: the request moves nothing"
    );
    assert_eq!(
        pending_ids(CASE, store, Uuid::now_v7(), ids::BOX).await,
        vec![listed],
        "{CASE}: the box's poll lists the waiting run's cancel, whoever polls"
    );
    assert!(
        pending_ids(CASE, store, owner, BoxId::new())
            .await
            .is_empty(),
        "{CASE}: another box's poll does not"
    );
    assert!(
        store
            .cancel_waiting_run(run, Some(ids::BOX), seam_clock())
            .await
            .expect(CASE),
        "{CASE}: the box applies it"
    );
    assert!(
        pending_ids(CASE, store, owner, ids::BOX).await.is_empty(),
        "{CASE}: and the cancel is no longer pending"
    );
}

/// A queued graph run of `item` started from `workspace`, as `new_run` builds it otherwise.
pub(super) async fn create_scoped_run<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    workspace: Option<WorkspaceId>,
) -> RunId {
    store
        .create_run(NewRun {
            workspace_id: workspace,
            ..new_run(ids::PROJECT_HTUI, item, Vec::new())
        })
        .await
        .expect(case)
        .id
}

/// MOD-125 D5: `claim_run` refuses a run whose workspace is stopped with
/// [`Claim::WorkspaceStopped`] and writes nothing: the run stays `queued` with no lease and no
/// executing box, and its item stays `queued`. The gate sits right after `NotClaimable`, so a run
/// of the stopped workspace that already runs is still `NotClaimable`, and the run and the box are
/// still looked up first.
pub(super) async fn claim_run_refuses_a_stopped_workspace_and_writes_nothing<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "claim_run_refuses_a_stopped_workspace_and_writes_nothing";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let running = create_scoped_run(CASE, store, ids::HTUI_CLEAN_1, Some(workspace)).await;
    assert_eq!(
        store
            .claim_run(running, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: a run of the workspace starts before the stop"
    );
    let queued = create_scoped_run(CASE, store, ids::HTUI_ANA_2, Some(workspace)).await;
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);

    let before = run_row(CASE, store, queued).await;
    assert_eq!(
        store
            .claim_run(queued, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::WorkspaceStopped { workspace },
        "{CASE}: a stopped workspace's queued run is refused by name"
    );
    let after = run_row(CASE, store, queued).await;
    assert_eq!(
        after, before,
        "{CASE}: the refusal wrote nothing to the run"
    );
    assert_eq!(
        (
            after.status,
            after.executing_box_id,
            after.lease_box_id,
            after.lease_expires_at
        ),
        (RunStatus::Queued, None, None, None),
        "{CASE}: the run is still queued, unclaimed and unleased"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Queued,
        "{CASE}: nor to its item"
    );

    assert_eq!(
        store
            .claim_run(running, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: claimability is decided before the workspace stop"
    );
    let no_box = store
        .claim_run(queued, BoxId::new(), owner, at, LEASE)
        .await;
    assert!(
        matches!(no_box, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: the box is looked up before the workspace stop, got {no_box:?}"
    );
}

/// MOD-125 D5: the workspace gate is decided before `R-ORCH-10`'s tags, so a stopped workspace
/// never fails a run for its tags: the run stays `queued` and its item `open` (no `MissingTags`
/// write). After the resume, the same claim meets the tags.
pub(super) async fn claim_run_checks_the_stop_before_tags<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_checks_the_stop_before_tags";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let item = mint_tagged(CASE, store, "Tagged", &["vulkan"]).await;
    let run = create_scoped_run(CASE, store, item, Some(workspace)).await;
    store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, at)
        .await
        .expect(CASE);

    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::WorkspaceStopped { workspace },
        "{CASE}: the stop is decided before the missing tag"
    );
    let row = run_row(CASE, store, run).await;
    assert_eq!(
        (row.status, row.failure, row.finished_at),
        (RunStatus::Queued, None, None),
        "{CASE}: the run is not failed for its tags"
    );
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Queued,
        "{CASE}: and its item is not blocked"
    );

    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::MissingTags {
            missing: tags(&["vulkan"])
        },
        "{CASE}: after the resume the claim meets the tags"
    );
}

/// MOD-125 D5: the refusal is transient. Once the workspace resumes, the same queued run is
/// admitted as `claim_run_admits_one_and_refuses_the_second` admits one: running on the box, the
/// lease the store's clock plus the TTL, and the item reading `running`.
pub(super) async fn claim_run_admits_after_resume<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_admits_after_resume";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let run = create_scoped_run(CASE, store, ids::HTUI_ANA_2, Some(workspace)).await;
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::WorkspaceStopped { workspace },
        "{CASE}: refused while the workspace is stopped"
    );
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the resumed workspace's run is admitted"
    );
    let claimed = run_row(CASE, store, run).await;
    assert_eq!(
        (claimed.status, claimed.executing_box_id, claimed.started_at),
        (RunStatus::Running, Some(ids::BOX), Some(at)),
        "{CASE}: the run started on the box at the caller's clock"
    );
    assert_eq!(
        claimed.lease_box_id,
        Some(ids::BOX),
        "{CASE}: the lease names the box"
    );
    assert_leased_for(CASE, &claimed, LEASE, "the lease runs its TTL");
    assert!(
        store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: the lease is the claimant's"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Running,
        "{CASE}: the item reads `running` from the claimed run (MOD-144: not written)"
    );
}

/// MOD-125 D5, D6: a run with no workspace (a chat-free, unscoped graph run) is never gated:
/// with every fixture workspace stopped it is admitted, and once its lease is released it is
/// adopted, not settled.
pub(super) async fn a_run_without_a_workspace_is_never_gated<S: WriteStore>(store: &S) {
    const CASE: &str = "a_run_without_a_workspace_is_never_gated";
    let (x, y) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    for workspace in [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS] {
        store
            .stop_workspace(workspace, StopMode::Forced, ids::USER, at)
            .await
            .expect(CASE);
    }
    let run = create_scoped_run(CASE, store, ids::HTUI_ANA_2, None).await;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, x, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: a run with no workspace is admitted while every workspace is stopped"
    );
    assert!(
        store.release_lease(run, x).await.expect(CASE),
        "{CASE}: X gives the lease back"
    );
    let adopted = store.adopt_runs(ids::BOX, y, LEASE).await.expect(CASE);
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![run],
        "{CASE}: the abandoned run is adopted, not settled"
    );
    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::Running,
        "{CASE}: and it is still running"
    );
}

/// MOD-125 D6: the sweep settles a stopped workspace's abandoned run instead of adopting it. In
/// the sweep's own write the run moves `running -> stopped` with its `running` step, its lease is
/// released as `release_lease` releases it, and it is left out of the answer; an unscoped run
/// abandoned beside it is adopted as before. A second sweep finds nothing.
///
/// X claims both runs for a zero TTL and never releases them, so X still owns the lapsed lease
/// when the sweep runs: only the settlement's own release can make X's heartbeat on A fail.
pub(super) async fn adopt_runs_settles_a_stopped_workspaces_abandoned_run_as_stopped<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "adopt_runs_settles_a_stopped_workspaces_abandoned_run_as_stopped";
    let (x, y) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let a = create_scoped_run(CASE, store, ids::HTUI_ANA_2, Some(workspace)).await;
    let b = create_scoped_run(CASE, store, ids::HTUI_CLEAN_1, None).await;
    for run in [a, b] {
        assert_eq!(
            store
                .claim_run(run, ids::BOX, x, at, TimeDelta::zero())
                .await
                .expect(CASE),
            Claim::Admitted,
            "{CASE}: X claims A and B, for no time at all"
        );
    }
    let claimed_expiry = run_row(CASE, store, a)
        .await
        .lease_expires_at
        .expect("the claim stamps an expiry");
    let specs = [new_run_step(a, 0, 0, 0), new_run_step(a, 1, 0, 0)];
    let [done, running] = specs.each_ref().map(|spec| spec.id);
    for spec in specs {
        store.create_step(spec).await.expect(CASE);
    }
    for (step, from, to) in [
        (done, StepStatus::Pending, StepStatus::Running),
        (done, StepStatus::Running, StepStatus::Done),
        (running, StepStatus::Pending, StepStatus::Running),
    ] {
        assert!(
            store.transition_step(step, from, to, at).await.expect(CASE),
            "{CASE}: {from} -> {to} is a sanctioned move"
        );
    }
    let done_before = step_row(CASE, store, a, done).await;

    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);

    let adopted = store.adopt_runs(ids::BOX, y, LEASE).await.expect(CASE);
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![b],
        "{CASE}: only the unscoped run is adopted"
    );
    let settled = run_row(CASE, store, a).await;
    assert_eq!(
        settled.status,
        RunStatus::Stopped,
        "{CASE}: the stopped workspace's run is settled as stopped"
    );
    assert!(
        settled
            .lease_expires_at
            .is_some_and(|until| until >= claimed_expiry),
        "{CASE}: the released lease's expiry is the settlement's clock, never before the claim's"
    );
    assert_eq!(
        settled.finished_at, None,
        "{CASE}: a stopped run is live: no finished_at"
    );
    assert_eq!(
        (settled.executing_box_id, settled.lease_box_id),
        (Some(ids::BOX), Some(ids::BOX)),
        "{CASE}: the executing box and the lease's box are kept"
    );
    assert!(
        !store.refresh_lease(a, y, LEASE).await.expect(CASE),
        "{CASE}: the sweeper does not hold the settled run's lease"
    );
    assert!(
        !store.refresh_lease(a, x, LEASE).await.expect(CASE),
        "{CASE}: the dead owner no longer holds the settled run's lease"
    );
    assert_eq!(
        step_row(CASE, store, a, running).await.status,
        StepStatus::Stopped,
        "{CASE}: its running step is stopped"
    );
    assert_eq!(
        step_row(CASE, store, a, done).await,
        done_before,
        "{CASE}: its done step is untouched"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Stopped,
        "{CASE}: the item reads `stopped` from its settled run (MOD-144)"
    );
    assert!(
        store.refresh_lease(b, y, LEASE).await.expect(CASE),
        "{CASE}: the adopted run is Y's"
    );

    assert!(
        store
            .adopt_runs(ids::BOX, Uuid::now_v7(), LEASE)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a second sweep finds nothing: A is stopped and B is leased"
    );
    assert_eq!(
        run_row(CASE, store, a).await,
        settled,
        "{CASE}: and leaves the settled run as it was"
    );
}

/// MOD-125 F16: deleting a workspace sets `run.workspace_id` to `NULL` on its runs (`ON DELETE SET
/// NULL`) and takes its stop record (`ON DELETE CASCADE`), so a run the stopped workspace held
/// back is claimable once the workspace is gone.
pub(super) async fn a_deleted_workspace_unscopes_its_runs_and_drops_its_stop<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "a_deleted_workspace_unscopes_its_runs_and_drops_its_stop";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = store
        .create_workspace(new_workspace("doomed"))
        .await
        .expect(CASE)
        .id;
    let run = create_scoped_run(CASE, store, ids::HTUI_ANA_2, Some(workspace)).await;
    store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::WorkspaceStopped { workspace },
        "{CASE}: control: the stopped workspace holds its run back"
    );

    store.delete_workspace(workspace).await.expect(CASE);
    assert_eq!(
        run_row(CASE, store, run).await.workspace_id,
        None,
        "{CASE}: the run outlives its workspace, unscoped"
    );
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        None,
        "{CASE}: the stop record went with the workspace"
    );
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: and the unscoped run is admitted"
    );
}
