//! MOD-125 M1 workspace stops, M2 the executor's read, M3 resume.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-125 milestone 1 (plan D4, D5, D6, D7): workspace stops. `stop_workspace`,
// `workspace_stop` and `resume_workspace` keep the gate's row; `stop_run` halts a run its owner
// has quiesced; `claim_run` refuses a stopped workspace's run and `adopt_runs` settles one.
// ------------------------------------------------------------------------------------------

/// MOD-125 D4: `stop_workspace` is an upsert that only ever escalates `graceful -> forced`. A
/// repeat of the same mode, and anything over `forced`, writes nothing and answers the stored row
/// with the first request's instant; `workspace_stop` reads back exactly what each call answered.
/// An unknown workspace is `NotFound`, decided before an unknown user, which is `Constraint`
/// and writes no row.
///
/// The fixture has one user, so the escalation is asserted on the instant and the mode; the
/// `requested_by` column is pinned by the unknown-user leg and by the stored row's value.
pub(super) async fn stop_workspace_upserts_and_escalates_never_downgrades<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "stop_workspace_upserts_and_escalates_never_downgrades";
    let workspace = ids::WORKSPACE_PLATFORM;
    let base = Utc::now();
    let at = |seconds: i64| base + TimeDelta::seconds(seconds);
    let truncated = |seconds: i64| at(seconds).trunc_subsecs(TIMESTAMPTZ_DIGITS);
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        None,
        "{CASE}: fixture precondition: the workspace is not stopped"
    );

    let first = store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at(1))
        .await
        .expect(CASE);
    let graceful = WorkspaceStop {
        workspace_id: workspace,
        mode: StopMode::Graceful,
        requested_by: ids::USER,
        requested_at: truncated(1),
    };
    assert_eq!(
        first, graceful,
        "{CASE}: the first request inserts, its instant microsecond-truncated"
    );
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        Some(graceful.clone()),
        "{CASE}: workspace_stop reads the inserted row"
    );

    let repeat = store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at(2))
        .await
        .expect(CASE);
    assert_eq!(
        repeat, graceful,
        "{CASE}: graceful over graceful writes nothing and keeps the first instant"
    );
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        Some(graceful),
        "{CASE}: and the stored row is unchanged"
    );

    let escalated = store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, at(3))
        .await
        .expect(CASE);
    let forced = WorkspaceStop {
        workspace_id: workspace,
        mode: StopMode::Forced,
        requested_by: ids::USER,
        requested_at: truncated(3),
    };
    assert_eq!(
        escalated, forced,
        "{CASE}: forced over graceful escalates, taking this request's values"
    );
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        Some(forced.clone()),
        "{CASE}: workspace_stop reads the escalation"
    );

    for (mode, seconds) in [(StopMode::Graceful, 4), (StopMode::Forced, 5)] {
        let answered = store
            .stop_workspace(workspace, mode, ids::USER, at(seconds))
            .await
            .expect(CASE);
        assert_eq!(
            answered, forced,
            "{CASE}: {mode} over forced writes nothing: a forced stop is never downgraded"
        );
        assert_eq!(
            store.workspace_stop(workspace).await.expect(CASE),
            Some(forced.clone()),
            "{CASE}: {mode} over forced left the row as it was"
        );
    }

    let unknown = store
        .stop_workspace(WorkspaceId::new(), StopMode::Graceful, UserId::new(), at(6))
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "workspace",
                ..
            })
        ),
        "{CASE}: an unknown workspace is NotFound, decided before the user, got {unknown:?}"
    );

    let other = ids::WORKSPACE_GRAPHICS;
    let stranger = store
        .stop_workspace(other, StopMode::Forced, UserId::new(), at(7))
        .await;
    assert!(
        matches!(stranger, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown user is a foreign-key refusal, got {stranger:?}"
    );
    assert_eq!(
        store.workspace_stop(other).await.expect(CASE),
        None,
        "{CASE}: the refusal wrote no row"
    );
    assert_eq!(
        store.workspace_stop(WorkspaceId::new()).await.expect(CASE),
        None,
        "{CASE}: an unknown workspace has no stop record"
    );
}

/// MOD-125 D4: `resume_workspace` deletes the stop record and reports whether there was one; a
/// workspace that does not exist is `NotFound`, told apart from "not stopped".
pub(super) async fn resume_workspace_deletes_and_reports<S: WriteStore>(store: &S) {
    const CASE: &str = "resume_workspace_deletes_and_reports";
    let workspace = ids::WORKSPACE_PLATFORM;
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, seam_clock())
        .await
        .expect(CASE);

    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: a stopped workspace resumes"
    );
    assert_eq!(
        store.workspace_stop(workspace).await.expect(CASE),
        None,
        "{CASE}: and its stop record is gone"
    );
    assert!(
        !store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: a second resume finds nothing to delete"
    );
    assert!(
        !store
            .resume_workspace(ids::WORKSPACE_GRAPHICS)
            .await
            .expect(CASE),
        "{CASE}: a workspace that was never stopped answers false"
    );
    let unknown = store.resume_workspace(WorkspaceId::new()).await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "workspace",
                ..
            })
        ),
        "{CASE}: an unknown workspace is NotFound, got {unknown:?}"
    );
}

/// MOD-125 D7: `stop_run` is a compare-and-set `running -> stopped` fenced on the lease owner.
/// It stops the run's `running` steps, leaves `pending` and `done` ones alone, releases the lease
/// as `release_lease` does, and stamps no `finished_at` and no item move. A stranger, a second
/// call and a parked run all answer `false` and write nothing.
pub(super) async fn stop_run_is_a_fenced_cas_on_running<S: WriteStore>(store: &S) {
    const CASE: &str = "stop_run_is_a_fenced_cas_on_running";
    let (owner, stranger) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the owner claims the run"
    );

    let specs = [
        new_run_step(run, 0, 0, 0),
        new_run_step(run, 1, 0, 0),
        new_run_step(run, 0, 0, 1),
    ];
    let [running, pending, done] = specs.each_ref().map(|spec| spec.id);
    for spec in specs {
        store.create_step(spec).await.expect(CASE);
    }
    for (step, moves) in [
        (running, &[(StepStatus::Pending, StepStatus::Running)][..]),
        (
            done,
            &[
                (StepStatus::Pending, StepStatus::Running),
                (StepStatus::Running, StepStatus::Done),
            ][..],
        ),
    ] {
        for (from, to) in moves {
            assert!(
                store
                    .transition_step(step, *from, *to, at)
                    .await
                    .expect(CASE),
                "{CASE}: {from} -> {to} is a sanctioned move"
            );
        }
    }

    let before = run_row(CASE, store, run).await;
    let steps_before = store.run_steps(run).await.expect(CASE);
    assert!(
        !store.stop_run(run, stranger).await.expect(CASE),
        "{CASE}: a stranger's stop is refused"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        before,
        "{CASE}: the refusal wrote nothing to the run"
    );
    assert_eq!(
        store.run_steps(run).await.expect(CASE),
        steps_before,
        "{CASE}: nor to its steps"
    );

    assert!(
        store.stop_run(run, owner).await.expect(CASE),
        "{CASE}: the owner stops its running run"
    );
    let stopped = run_row(CASE, store, run).await;
    assert_eq!(
        stopped.status,
        RunStatus::Stopped,
        "{CASE}: the run is stopped"
    );
    assert_eq!(
        stopped.finished_at, None,
        "{CASE}: a stopped run is live: no finished_at"
    );
    assert_eq!(
        (stopped.executing_box_id, stopped.lease_box_id),
        (Some(ids::BOX), Some(ids::BOX)),
        "{CASE}: the executing box and the lease's box are kept"
    );
    assert_leased_for(
        CASE,
        &stopped,
        TimeDelta::zero(),
        "the lease is released at the store's now",
    );
    assert!(
        !store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: the owner is cleared, so its heartbeat matches no row"
    );
    assert_eq!(
        step_row(CASE, store, run, running).await.status,
        StepStatus::Stopped,
        "{CASE}: the running step is stopped"
    );
    for (step, what) in [(pending, "pending"), (done, "done")] {
        let row = step_row(CASE, store, run, step).await;
        let old = steps_before
            .iter()
            .find(|old| old.id == step)
            .unwrap_or_else(|| panic!("{CASE}: the {what} step was read before"));
        assert_eq!(&row, old, "{CASE}: the {what} step is untouched");
    }
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Stopped,
        "{CASE}: the item reads `stopped` from its run (MOD-144)"
    );
    assert_eq!(
        item_row(CASE, store, ids::HTUI_ANA_2).await.status,
        Status::Open,
        "{CASE}: and its row stays `open`"
    );

    assert!(
        !store.stop_run(run, owner).await.expect(CASE),
        "{CASE}: a second stop finds no running run of the owner's"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        stopped,
        "{CASE}: and writes nothing"
    );

    let parked = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(parked, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the owner claims a second run (the stopped one holds no slot)"
    );
    assert!(
        store
            .transition_run(parked, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: the second run parks at a gate"
    );
    let parked_before = run_row(CASE, store, parked).await;
    assert!(
        !store.stop_run(parked, owner).await.expect(CASE),
        "{CASE}: a parked run is not running, so it is not stopped"
    );
    assert_eq!(
        run_row(CASE, store, parked).await,
        parked_before,
        "{CASE}: and the refusal wrote nothing"
    );

    let unknown = store.stop_run(RunId::new(), owner).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );
}

/// MOD-125 D2: a `stopped` run consumes no compute, so it holds no slot, but it keeps its trees
/// and its branch, so it still refuses an overlapping scope (ANA-2 §4.7, invariant 6), as a
/// parked run does in `claim_run_admits_one_and_refuses_the_second`.
pub(super) async fn a_stopped_run_holds_no_slot_but_still_overlaps<S: WriteStore>(store: &S) {
    const CASE: &str = "a_stopped_run_holds_no_slot_but_still_overlaps";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let mut runs = Vec::new();
    for (item, scope) in [
        (ids::HTUI_ANA_2, vec![repo]),
        (ids::HTUI_CLEAN_1, Vec::new()),
        (mint_tagged(CASE, store, "Free", &[]).await, Vec::new()),
        (
            mint_tagged(CASE, store, "Overlapping", &[]).await,
            vec![repo],
        ),
    ] {
        runs.push(
            store
                .create_run(new_run(ids::PROJECT_HTUI, item, scope))
                .await
                .expect(CASE)
                .id,
        );
    }
    let [a, b, c, d] = runs[..] else {
        panic!("{CASE}: four runs were queued")
    };
    for run in [a, b] {
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, at, LEASE)
                .await
                .expect(CASE),
            Claim::Admitted,
            "{CASE}: A and B take the box's two slots"
        );
    }
    assert_eq!(
        DEFAULT_MAX_CONCURRENT_ITEMS, 2,
        "{CASE}: the legs below read as they do because the default is two"
    );
    assert_eq!(
        store
            .claim_run(c, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "{CASE}: control: the box is full while A runs"
    );

    assert!(
        store.stop_run(a, owner).await.expect(CASE),
        "{CASE}: A is stopped"
    );
    assert_eq!(
        store
            .claim_run(d, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: a,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: a stopped run still holds the trees of its repo_scope"
    );
    assert_eq!(
        store
            .claim_run(c, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: but it holds no slot, so the box that was full has one free"
    );
}

/// MOD-143 S1: a `waiting` run consumes no compute, so it holds no slot, but it keeps its trees,
/// so it still refuses an overlapping scope, as a `stopped` run does in
/// `a_stopped_run_holds_no_slot_but_still_overlaps`. It is live: its item admits no second run
/// and reads `running` (S2).
pub(super) async fn waiting_holds_no_slot_and_still_overlaps<S: WriteStore>(store: &S) {
    const CASE: &str = "waiting_holds_no_slot_and_still_overlaps";
    let owner = Uuid::now_v7();
    let at = seam_clock();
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
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let other_repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "web", false))
        .await
        .expect(CASE)
        .id;
    let a = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(a, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: A takes the box's one slot"
    );
    assert!(
        store
            .transition_run(a, RunStatus::Running, RunStatus::Waiting, at)
            .await
            .expect(CASE),
        "{CASE}: A parks at a subgraph node"
    );

    let overlapping = mint_tagged(CASE, store, "Overlapping", &[]).await;
    let c = store
        .create_run(new_run(ids::PROJECT_HTUI, overlapping, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(c, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: a,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: a waiting run still holds the trees of its repo_scope"
    );
    let b = store
        .create_run(new_run(
            ids::PROJECT_HTUI,
            ids::HTUI_CLEAN_1,
            vec![other_repo],
        ))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(b, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: but it holds no slot, so a run on another repo takes the box's one slot"
    );

    let second = new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new());
    let second_id = second.id;
    let refused = store.create_run(second).await;
    let expected = not_startable(CASE, store, ids::HTUI_ANA_2, ItemState::Running).await;
    assert!(
        matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
        "{CASE}: a waiting run is live, so its item takes no second run, got {refused:?}"
    );
    assert_eq!(
        store.run(second_id).await.expect(CASE),
        None,
        "{CASE}: and the refusal wrote no run"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Running,
        "{CASE}: the item over a waiting run reads `running` (S2)"
    );
}

/// MOD-143 S4, S5: `create_run` writes a child run's parent pair, and `run` and `runs` read it
/// back. Each link refusal is a `Constraint` in its sentence and writes no run: a half pair, an
/// unknown step, a step of another run, a step that is not a `subgraph` step, and a second child
/// of one `(step, item)`.
pub(super) async fn create_run_records_the_parent_link<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_records_the_parent_link";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let (parent, first) = leased_step(CASE, store, owner, at).await;
    let step = store
        .create_step(role_step(parent, 1, StepRole::Subgraph, None, None))
        .await
        .expect(CASE)
        .id;
    let child_item = mint_tagged(CASE, store, "Child", &[]).await;
    let child = store
        .create_run(NewRun {
            parent_run_id: Some(parent),
            parent_step_id: Some(step),
            ..new_run(ids::PROJECT_HTUI, child_item, Vec::new())
        })
        .await
        .expect(CASE);
    assert_eq!(
        (child.parent_run_id, child.parent_step_id),
        (Some(parent), Some(step)),
        "{CASE}: create_run answers the pair it wrote"
    );
    assert_eq!(
        run_row(CASE, store, child.id).await,
        child,
        "{CASE}: run() reads the child back, pair included"
    );
    let summaries = store.runs(child_item).await.expect(CASE);
    assert_eq!(
        summaries
            .iter()
            .map(|run| (run.id, run.parent_run_id, run.parent_step_id))
            .collect::<Vec<_>>(),
        vec![(child.id, Some(parent), Some(step))],
        "{CASE}: runs() carries the pair"
    );
    let parent_summary = store.runs(ids::HTUI_ANA_2).await.expect(CASE);
    assert!(
        parent_summary
            .iter()
            .find(|run| run.id == parent)
            .is_some_and(|run| run.parent_run_id.is_none() && run.parent_step_id.is_none()),
        "{CASE}: a run that is no child reads no pair"
    );

    let other = mint_tagged(CASE, store, "Other", &[]).await;
    let unknown = StepId::new();
    for (run, link_step, sentence, what) in [
        (
            Some(parent),
            None,
            crate::store::traits::child_run_half_linked(),
            "a parent run without its step",
        ),
        (
            None,
            Some(step),
            crate::store::traits::child_run_half_linked(),
            "a parent step without its run",
        ),
        (
            Some(parent),
            Some(unknown),
            references_no_row("run.parent_step_id", unknown, "run_step"),
            "an unknown step",
        ),
        (
            Some(ids::RUN_1),
            Some(step),
            crate::store::traits::child_run_step_elsewhere(step, ids::RUN_1),
            "a step of another run",
        ),
        (
            Some(parent),
            Some(first),
            crate::store::traits::child_run_not_subgraph(first),
            "a step that is not a subgraph step",
        ),
    ] {
        let new = NewRun {
            parent_run_id: run,
            parent_step_id: link_step,
            ..new_run(ids::PROJECT_HTUI, other, Vec::new())
        };
        let id = new.id;
        assert_eq!(
            store.create_run(new).await,
            Err(StoreError::Constraint(sentence)),
            "{CASE}: {what} is refused"
        );
        assert_eq!(
            store.run(id).await.expect(CASE),
            None,
            "{CASE}: {what} wrote no run"
        );
    }

    // A second child of one `(step, item)`: the first ends, so the item is startable again and
    // only the link refuses.
    store
        .finish_run(child.id, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    let again = NewRun {
        parent_run_id: Some(parent),
        parent_step_id: Some(step),
        ..new_run(ids::PROJECT_HTUI, child_item, Vec::new())
    };
    let again_id = again.id;
    assert_eq!(
        store.create_run(again).await,
        Err(StoreError::Constraint(
            crate::store::traits::child_run_exists(step, child_item)
        )),
        "{CASE}: a step runs one child per item"
    );
    assert_eq!(
        store.run(again_id).await.expect(CASE),
        None,
        "{CASE}: the duplicate wrote no run"
    );
}

/// MOD-143 S1, S3: a `waiting` run is live wherever a live run is counted: its workspace lists it
/// in `workspace_live_runs`, `workspace_run_counts` counts it as `waiting` (live, and held only
/// under a stop), and its status is on the top bar (`active_runs`' filter) and active (the whole
/// of `cancel_enabled`'s rule).
pub(super) async fn a_waiting_run_is_live_everywhere_a_live_run_is<S: WriteStore>(store: &S) {
    const CASE: &str = "a_waiting_run_is_live_everywhere_a_live_run_is";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let run = create_scoped_run(CASE, store, ids::HTUI_CLEAN_1, Some(workspace)).await;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the run starts"
    );
    let before = store
        .workspace_run_counts()
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.workspace_id == workspace)
        .unwrap_or_else(|| panic!("{CASE}: the workspace is counted"));
    assert!(
        store
            .transition_run(run, RunStatus::Running, RunStatus::Waiting, at)
            .await
            .expect(CASE),
        "{CASE}: the run parks at a subgraph node"
    );

    let listed = store.workspace_live_runs(workspace).await.expect(CASE);
    assert!(
        listed
            .iter()
            .any(|row| row.id == run && row.status == RunStatus::Waiting),
        "{CASE}: workspace_live_runs lists the waiting run, got {listed:?}"
    );
    let after = store
        .workspace_run_counts()
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.workspace_id == workspace)
        .unwrap_or_else(|| panic!("{CASE}: the workspace is counted"));
    assert_eq!(
        (after.waiting, after.running),
        (before.waiting + 1, before.running - 1),
        "{CASE}: the run moved from running to waiting"
    );
    assert_eq!(after.live(), before.live(), "{CASE}: and is still live");
    assert_eq!(
        after.held(),
        before.held(),
        "{CASE}: no stop, so nothing more is held"
    );

    let row = run_row(CASE, store, run).await;
    assert!(
        row.status.is_active() && row.status.on_top_bar(),
        "{CASE}: a waiting run is cancellable and counts on the top bar"
    );
    assert_eq!(row.finished_at, None, "{CASE}: and has not finished");
}

// ------------------------------------------------------------------------------------------
// MOD-125 M2 (plan D1): the executor's read of a workspace stop. `pending_stops(owner)` lists the
// owner's `running` runs whose workspace has a stop record, with the record's current mode.
// ------------------------------------------------------------------------------------------

/// `run` created from `workspace` (as [`create_scoped_run`]) and claimed by `owner`.
pub(super) async fn claimed_in<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    workspace: Option<WorkspaceId>,
    owner: Uuid,
) -> RunId {
    let run = create_scoped_run(case, store, item, workspace).await;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, seam_clock(), LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: the run is claimed"
    );
    run
}

/// `stops` in the order `pending_stops` answers: `(run.queued_at, run.id)`, read back.
pub(super) async fn in_queue_order<S: WriteStore>(
    case: &str,
    store: &S,
    stops: &[PendingStop],
) -> Vec<PendingStop> {
    let mut keyed = Vec::new();
    for stop in stops {
        keyed.push((run_row(case, store, stop.run).await.queued_at, *stop));
    }
    keyed.sort_unstable_by_key(|(at, stop)| (*at, stop.run));
    keyed.into_iter().map(|(_, stop)| stop).collect()
}

/// MOD-125 M2 D1: `pending_stops(owner)` lists the owner's `running` runs whose workspace has a
/// `workspace_stop` row, each with that row's mode, in `(queued_at, id)` order. Never another
/// owner's run, a parked, queued or stopped run, or a run without a workspace.
pub(super) async fn pending_stops_lists_the_owners_running_runs_of_a_stopped_workspace<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "pending_stops_lists_the_owners_running_runs_of_a_stopped_workspace";
    let (owner, stranger) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let first = ids::WORKSPACE_PLATFORM;
    let second = store
        .create_workspace(new_workspace("second"))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        Vec::new(),
        "{CASE}: control: nothing is stopped, nothing is listed (the fixture's running run of \
         the first workspace is not this fresh owner's)"
    );

    // The box takes two running claims: A (owner) and C (stranger) run in the first workspace
    // before it stops, since a stopped workspace's runs are refused at the claim.
    let a = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(first), owner).await;
    let foreign = mint_tagged(CASE, store, "Foreign", &[]).await;
    let c = claimed_in(CASE, store, foreign, Some(first), stranger).await;
    store
        .stop_workspace(first, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        vec![PendingStop {
            run: a,
            mode: StopMode::Graceful
        }],
        "{CASE}: the owner's running run of the stopped workspace, graceful"
    );
    assert_eq!(
        store.pending_stops(stranger).await.expect(CASE),
        vec![PendingStop {
            run: c,
            mode: StopMode::Graceful
        }],
        "{CASE}: another owner's run is that owner's, never this one's"
    );

    assert!(
        store
            .transition_run(c, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: C parks at a gate"
    );
    assert_eq!(
        store.pending_stops(stranger).await.expect(CASE),
        Vec::new(),
        "{CASE}: a parked run is not listed"
    );

    let b = claimed_in(CASE, store, ids::HTUI_CLEAN_1, Some(second), owner).await;
    store
        .stop_workspace(second, StopMode::Forced, ids::USER, at)
        .await
        .expect(CASE);
    let both = [
        PendingStop {
            run: a,
            mode: StopMode::Graceful,
        },
        PendingStop {
            run: b,
            mode: StopMode::Forced,
        },
    ];
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        in_queue_order(CASE, store, &both).await,
        "{CASE}: each run with its own workspace's mode, in (queued_at, id) order"
    );

    assert!(
        store.stop_run(b, owner).await.expect(CASE),
        "{CASE}: B is stopped"
    );
    let only_a = vec![PendingStop {
        run: a,
        mode: StopMode::Graceful,
    }];
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        only_a,
        "{CASE}: a stopped run is not listed"
    );

    let unscoped = mint_tagged(CASE, store, "Unscoped", &[]).await;
    claimed_in(CASE, store, unscoped, None, owner).await;
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        only_a,
        "{CASE}: a run without a workspace is never listed"
    );

    let waiting = mint_tagged(CASE, store, "Waiting", &[]).await;
    create_scoped_run(CASE, store, waiting, Some(first)).await;
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        only_a,
        "{CASE}: a queued run of the stopped workspace is not listed"
    );

    assert!(
        store
            .transition_run(a, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: A parks at a gate"
    );
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        Vec::new(),
        "{CASE}: and is no longer listed"
    );
}

/// MOD-125 M2 D1: the listed mode is the stop record's as read now, so a forced request over a
/// graceful one shows on the next read, and a later graceful request never downgrades it.
pub(super) async fn pending_stops_shows_an_escalation<S: WriteStore>(store: &S) {
    const CASE: &str = "pending_stops_shows_an_escalation";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = ids::WORKSPACE_PLATFORM;
    let run = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    for (mode, expected, what) in [
        (StopMode::Graceful, StopMode::Graceful, "a graceful stop"),
        (StopMode::Forced, StopMode::Forced, "the escalation"),
        (
            StopMode::Graceful,
            StopMode::Forced,
            "a later graceful request, never a downgrade",
        ),
    ] {
        store
            .stop_workspace(workspace, mode, ids::USER, at)
            .await
            .expect(CASE);
        assert_eq!(
            store.pending_stops(owner).await.expect(CASE),
            vec![PendingStop {
                run,
                mode: expected
            }],
            "{CASE}: {what} reads {expected}"
        );
    }
}

/// MOD-125 M2 D1: a resume deletes the stop record, so nothing is listed any more; the run is
/// untouched, still `running` under the owner's lease.
pub(super) async fn pending_stops_is_empty_after_resume<S: WriteStore>(store: &S) {
    const CASE: &str = "pending_stops_is_empty_after_resume";
    let owner = Uuid::now_v7();
    let workspace = ids::WORKSPACE_PLATFORM;
    let run = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        vec![PendingStop {
            run,
            mode: StopMode::Forced
        }],
        "{CASE}: control: the stopped workspace's run is listed"
    );
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        Vec::new(),
        "{CASE}: nothing is listed after the resume"
    );
    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::Running,
        "{CASE}: the run is still running"
    );
    assert!(
        store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: and still under the owner's lease"
    );
}

/// MOD-125 M2 D9 (M1 review M-3): `delete_workspace` refuses while a run of a member project that
/// recorded the workspace is `stopped`, since the delete would unscope it (`ON DELETE SET NULL`)
/// and no workspace resume would reach it again. DV-2: a run still `running` under the
/// workspace's stop is about to be stopped, so it counts too. Nothing is deleted then; once the
/// runs are settled otherwise the delete goes through and unscopes them.
pub(super) async fn delete_workspace_refuses_while_a_member_run_of_it_is_stopped<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "delete_workspace_refuses_while_a_member_run_of_it_is_stopped";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = store
        .create_workspace(new_workspace("held"))
        .await
        .expect(CASE)
        .id;
    let a = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    assert!(
        store.stop_run(a, owner).await.expect(CASE),
        "{CASE}: A is stopped (no workspace stop needed)"
    );
    let b = claimed_in(CASE, store, ids::HTUI_CLEAN_1, Some(workspace), owner).await;

    let refused = |runs: u64| {
        Err(StoreError::Constraint(workspace_has_stopped_run(
            "held", runs,
        )))
    };
    assert_eq!(
        store.delete_workspace(workspace).await,
        refused(1),
        "{CASE}: the stopped member run refuses the delete; the running one does not count \
         while the workspace is not stopped"
    );
    assert!(
        store.workspace(workspace).await.expect(CASE).is_some(),
        "{CASE}: the workspace is still there"
    );
    assert_eq!(
        run_row(CASE, store, a).await.workspace_id,
        Some(workspace),
        "{CASE}: and the stopped run still names it"
    );

    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(
        store.delete_workspace(workspace).await,
        refused(2),
        "{CASE}: DV-2: a run still running under the workspace's stop counts too"
    );
    assert!(
        store.workspace(workspace).await.expect(CASE).is_some(),
        "{CASE}: the workspace is still there"
    );

    for (run, from) in [(a, RunStatus::Stopped), (b, RunStatus::Running)] {
        assert!(
            store
                .transition_run(run, from, RunStatus::Cancelled, at)
                .await
                .expect(CASE),
            "{CASE}: {from} -> cancelled is a sanctioned move"
        );
    }
    store.delete_workspace(workspace).await.expect(CASE);
    assert_eq!(
        store.workspace(workspace).await.expect(CASE),
        None,
        "{CASE}: with no stopped or stopping run left the workspace goes"
    );
    assert_eq!(
        run_row(CASE, store, a).await.workspace_id,
        None,
        "{CASE}: and its runs are unscoped"
    );
}

/// MOD-125 M2 D10 (M1 review L-3): a run started from a workspace that no longer exists (deleted
/// while the TUI still had it in scope) is refused in one readable sentence on both stores,
/// [`workspace_gone`], not the foreign key's name; nothing is written.
pub(super) async fn create_run_naming_a_gone_workspace_reads_switch_workspace<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "create_run_naming_a_gone_workspace_reads_switch_workspace";
    let workspace = store
        .create_workspace(new_workspace("gone"))
        .await
        .expect(CASE)
        .id;
    store.delete_workspace(workspace).await.expect(CASE);
    let before = store.runs(ids::HTUI_ANA_2).await.expect(CASE);

    let refused = store
        .create_run(NewRun {
            workspace_id: Some(workspace),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        })
        .await;
    assert_eq!(
        refused.map(|run| run.id),
        Err(StoreError::Constraint(workspace_gone())),
        "{CASE}: a gone workspace reads \"switch workspace\""
    );
    assert_eq!(
        store.runs(ids::HTUI_ANA_2).await.expect(CASE),
        before,
        "{CASE}: and the item has no new run"
    );
}

/// MOD-125 M3 D6 (retiring M2 R1's refusal, review M-1): a stopped run takes a cancel. Its row is
/// listed by the poll of the box the run executes on (the run holds no lease, so the box branch of
/// `pending_commands` is the one that reaches it), never by another box's, and the box applies it
/// with [`WriteStore::cancel_stopped_run`]. The R1 hold-off is kept: `stop_run` answers `false`
/// while a cancel of the run is pending (M2 D4: the cancel wins), and goes through once that
/// cancel is resolved.
pub(super) async fn a_stopped_run_takes_a_cancel_the_box_lists_and_a_pending_cancel_holds_off_its_stop<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str =
        "a_stopped_run_takes_a_cancel_the_box_lists_and_a_pending_cancel_holds_off_its_stop";
    let owner = Uuid::now_v7();
    let stopped = claimed_in(CASE, store, ids::HTUI_ANA_2, None, owner).await;
    assert!(
        store.stop_run(stopped, owner).await.expect(CASE),
        "{CASE}: the first run stops"
    );
    let CancelRequest::Inserted(listed) = cancel_of(CASE, store, stopped).await else {
        panic!("{CASE}: a stopped run's cancel writes its row");
    };
    assert_eq!(
        run_row(CASE, store, stopped).await.status,
        RunStatus::Stopped,
        "{CASE}: the request moves nothing"
    );
    assert_eq!(
        pending_ids(CASE, store, Uuid::now_v7(), ids::BOX).await,
        vec![listed],
        "{CASE}: the box's poll lists the stopped run's cancel, whoever polls"
    );
    assert!(
        pending_ids(CASE, store, owner, BoxId::new())
            .await
            .is_empty(),
        "{CASE}: another box's poll does not"
    );
    assert!(
        store
            .cancel_stopped_run(stopped, Some(ids::BOX), seam_clock())
            .await
            .expect(CASE),
        "{CASE}: the box applies it"
    );
    assert!(
        pending_ids(CASE, store, owner, ids::BOX).await.is_empty(),
        "{CASE}: and the row is pending no more"
    );

    let running = claimed_in(CASE, store, ids::HTUI_CLEAN_1, None, owner).await;
    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, running).await else {
        panic!("{CASE}: a running run's cancel writes its row");
    };
    assert!(
        !store.stop_run(running, owner).await.expect(CASE),
        "{CASE}: a pending cancel holds the stop off"
    );
    assert_eq!(
        run_row(CASE, store, running).await.status,
        RunStatus::Running,
        "{CASE}: the run is still running"
    );
    assert!(
        store
            .refresh_lease(running, owner, LEASE)
            .await
            .expect(CASE),
        "{CASE}: and still the owner's"
    );
    assert_eq!(
        pending_ids(CASE, store, owner, ids::BOX).await,
        vec![cancel],
        "{CASE}: the cancel stays pending for the owner's poll"
    );
    assert!(
        store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the cancel is resolved"
    );
    assert!(
        store.stop_run(running, owner).await.expect(CASE),
        "{CASE}: with no cancel pending the stop goes through"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-125 M3 (plan D1, D2): resume through the absence of the `workspace_stop` row. A stopped
// run of a box whose workspace has no stop row is owed a resume; `resume_run` takes it back
// under a fresh lease in one compare-and-set, and `cancel_stopped_run` settles it instead.
// ------------------------------------------------------------------------------------------

/// `pending_resumes(box_id)` restricted to `ours`, in the order it answers: a case reads its own
/// runs only, whatever else the fixture or an earlier step left on the box.
pub(super) async fn resumes_among<S: WriteStore>(
    case: &str,
    store: &S,
    box_id: BoxId,
    ours: &[RunId],
) -> Vec<RunId> {
    store
        .pending_resumes(box_id)
        .await
        .expect(case)
        .into_iter()
        .filter(|run| ours.contains(run))
        .collect()
}

/// `runs` in `(queued_at, id)` order, read back.
pub(super) async fn runs_in_queue_order<S: WriteStore>(
    case: &str,
    store: &S,
    runs: &[RunId],
) -> Vec<RunId> {
    let mut keyed = Vec::new();
    for run in runs {
        keyed.push((run_row(case, store, *run).await.queued_at, *run));
    }
    keyed.sort_unstable();
    keyed.into_iter().map(|(_, run)| run).collect()
}

/// A fresh workspace named `slug`.
pub(super) async fn fresh_workspace<S: WriteStore>(
    case: &str,
    store: &S,
    slug: &str,
) -> WorkspaceId {
    store
        .create_workspace(new_workspace(slug))
        .await
        .expect(case)
        .id
}

/// MOD-125 M3 D1, D2: `pending_resumes(box)` lists the box's `stopped` runs whose workspace has
/// no `workspace_stop` row, in `(queued_at, id)` order: none while the workspace is stopped, each
/// of them once it resumes. A run without a workspace has no gate row, so it is listed as soon as
/// it stops. Another box's run, a box-less run (the fixture's `RUN_8`) and a running run never
/// are.
pub(super) async fn pending_resumes_lists_the_boxs_stopped_runs_once_the_workspace_resumes<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "pending_resumes_lists_the_boxs_stopped_runs_once_the_workspace_resumes";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = fresh_workspace(CASE, store, "resumes").await;
    let a = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    let b = claimed_in(CASE, store, ids::HTUI_CLEAN_1, Some(workspace), owner).await;
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    for run in [a, b] {
        assert!(
            store.stop_run(run, owner).await.expect(CASE),
            "{CASE}: the poll stops {run}"
        );
    }
    assert_eq!(
        resumes_among(CASE, store, ids::BOX, &[a, b]).await,
        Vec::new(),
        "{CASE}: no run is owed a resume while its workspace is stopped"
    );

    let unscoped = mint_tagged(CASE, store, "Unscoped", &[]).await;
    let u = claimed_in(CASE, store, unscoped, None, owner).await;
    assert!(
        store.stop_run(u, owner).await.expect(CASE),
        "{CASE}: the run without a workspace stops"
    );
    assert_eq!(
        resumes_among(CASE, store, ids::BOX, &[a, b, u]).await,
        vec![u],
        "{CASE}: a run without a workspace has no gate row, so it is listed at once"
    );

    let live_item = mint_tagged(CASE, store, "Live", &[]).await;
    let live = claimed_in(CASE, store, live_item, None, owner).await;
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert_eq!(
        resumes_among(CASE, store, ids::BOX, &[a, b, u, live]).await,
        runs_in_queue_order(CASE, store, &[a, b, u]).await,
        "{CASE}: every stopped run of the box, in (queued_at, id) order; never a running one"
    );
    assert_eq!(
        resumes_among(CASE, store, BoxId::new(), &[a, b, u]).await,
        Vec::new(),
        "{CASE}: another box is owed none of them"
    );

    let box_less = run_row(CASE, store, ids::RUN_8).await;
    assert_eq!(
        (box_less.status, box_less.executing_box_id),
        (RunStatus::Stopped, None),
        "{CASE}: control: the fixture's RUN_8 is stopped and executes nowhere"
    );
    store
        .resume_workspace(ids::WORKSPACE_GRAPHICS)
        .await
        .expect(CASE);
    assert!(
        !store
            .pending_resumes(ids::BOX)
            .await
            .expect(CASE)
            .contains(&ids::RUN_8),
        "{CASE}: a box-less stopped run is never listed: it can only be cancelled"
    );
}

/// MOD-125 M3 D2: `resume_run` is one compare-and-set `stopped -> running` that takes the lease
/// (`lease_owner`, `lease_box_id`, `lease_expires_at = <store now> + ttl`). It refuses, writing
/// nothing, a run that is not stopped, one executing on another box, one whose workspace is
/// stopped (again), and one with a pending cancel. A TTL out of range is `Constraint` before any
/// read, an unknown run `NotFound`. No step moves, and a run without a workspace passes the gate.
pub(super) async fn resume_run_is_a_cas_that_takes_the_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "resume_run_is_a_cas_that_takes_the_lease";
    let (owner, resumer) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    for ttl in [
        TimeDelta::microseconds(-1),
        MAX_LEASE_TTL + TimeDelta::microseconds(1),
    ] {
        let answer = store.resume_run(RunId::new(), ids::BOX, resumer, ttl).await;
        assert!(
            matches!(answer, Err(StoreError::Constraint(_))),
            "{CASE}: a TTL out of range is Constraint before any read, got {answer:?}"
        );
    }
    let unknown = RunId::new();
    assert_eq!(
        store.resume_run(unknown, ids::BOX, resumer, LEASE).await,
        Err(StoreError::NotFound {
            entity: "run",
            id: unknown.to_string(),
        }),
        "{CASE}: an unknown run is NotFound"
    );

    let workspace = fresh_workspace(CASE, store, "resumed").await;
    let run = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    let step = running_step(CASE, store, run, (1, 1, 0), at).await;
    assert!(
        !store
            .resume_run(run, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: a running run is not stopped"
    );
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert!(
        store.stop_run(run, owner).await.expect(CASE),
        "{CASE}: the poll stops the run"
    );
    let stopped = run_row(CASE, store, run).await;
    let refused = async |what: &str, box_id: BoxId| {
        assert!(
            !store
                .resume_run(run, box_id, resumer, LEASE)
                .await
                .expect(CASE),
            "{CASE}: {what}: refused"
        );
        assert_eq!(
            run_row(CASE, store, run).await,
            stopped,
            "{CASE}: {what}: and nothing is written"
        );
    };
    refused("its workspace is stopped", ids::BOX).await;

    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    refused("it executes on another box", BoxId::new()).await;
    store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, at)
        .await
        .expect(CASE);
    refused("its workspace is stopped again", ids::BOX).await;
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes again"
    );
    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the stopped run's cancel writes its row");
    };
    refused("a cancel of it is pending", ids::BOX).await;
    assert!(
        store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the cancel is resolved"
    );

    assert!(
        store
            .resume_run(run, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the run resumes"
    );
    let resumed = run_row(CASE, store, run).await;
    assert_eq!(
        (
            resumed.status,
            resumed.executing_box_id,
            resumed.lease_box_id
        ),
        (RunStatus::Running, Some(ids::BOX), Some(ids::BOX)),
        "{CASE}: running on its box, the lease taken there"
    );
    assert_leased_for(CASE, &resumed, LEASE, "the resumed run");
    assert_eq!(
        step_row(CASE, store, run, step).await.status,
        StepStatus::Stopped,
        "{CASE}: no step moves: the engine resumes its steps"
    );
    assert!(
        !store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: the first owner holds nothing"
    );
    assert!(
        store.refresh_lease(run, resumer, LEASE).await.expect(CASE),
        "{CASE}: the resumer holds the lease"
    );
    assert!(
        !store
            .resume_run(run, ids::BOX, Uuid::now_v7(), LEASE)
            .await
            .expect(CASE),
        "{CASE}: a second resume finds the run running"
    );

    let unscoped = mint_tagged(CASE, store, "Unscoped", &[]).await;
    let free = claimed_in(CASE, store, unscoped, None, owner).await;
    assert!(
        store.stop_run(free, owner).await.expect(CASE),
        "{CASE}: the run without a workspace stops"
    );
    assert!(
        store
            .resume_run(free, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: a NULL workspace passes the gate"
    );
}

/// MOD-125 M3 D2: a stop committed after a resume finds a `running` run leased to the resumer,
/// which `pending_stops` lists for that owner, so M2 stops it again; once stopped, its workspace
/// stopped, it is owed no resume.
pub(super) async fn a_stop_after_a_resume_leaves_a_leased_running_run_pending_stops_lists<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "a_stop_after_a_resume_leaves_a_leased_running_run_pending_stops_lists";
    let (owner, resumer) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let workspace = fresh_workspace(CASE, store, "restopped").await;
    let run = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert!(
        store.stop_run(run, owner).await.expect(CASE),
        "{CASE}: the poll stops the run"
    );
    assert!(
        store.resume_workspace(workspace).await.expect(CASE),
        "{CASE}: the workspace resumes"
    );
    assert!(
        store
            .resume_run(run, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the run resumes"
    );
    store
        .stop_workspace(workspace, StopMode::Forced, ids::USER, at)
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_stops(resumer).await.expect(CASE),
        vec![PendingStop {
            run,
            mode: StopMode::Forced
        }],
        "{CASE}: the resumed run is the resumer's to stop"
    );
    assert_eq!(
        store.pending_stops(owner).await.expect(CASE),
        Vec::new(),
        "{CASE}: never the first owner's"
    );
    assert_eq!(
        resumes_among(CASE, store, ids::BOX, &[run]).await,
        Vec::new(),
        "{CASE}: a running run is owed no resume"
    );
    assert!(
        store.stop_run(run, resumer).await.expect(CASE),
        "{CASE}: M2's stop applies to it again"
    );
    assert_eq!(
        resumes_among(CASE, store, ids::BOX, &[run]).await,
        Vec::new(),
        "{CASE}: and, its workspace stopped, it waits for the next resume"
    );
}

/// MOD-125 M3 D2, D6: `cancel_stopped_run` is one compare-and-set `stopped -> cancelled`, with
/// `finished_at` the caller's clock. Every step that is not terminal (stopped, pending, failed)
/// is cancelled with it, a terminal one keeps its status, pending follow-ups are refused and a
/// pending cancel of the run is resolved. `Some(box)` needs the run to execute on that box,
/// `None` needs it to execute nowhere. It refuses, writing nothing, a run that is not stopped;
/// an unknown run is `NotFound`.
pub(super) async fn cancel_stopped_run_settles_run_and_steps_cancelled<S: WriteStore>(store: &S) {
    const CASE: &str = "cancel_stopped_run_settles_run_and_steps_cancelled";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let when = at + TimeDelta::minutes(1);
    let unknown = RunId::new();
    for box_id in [Some(ids::BOX), None] {
        assert_eq!(
            store.cancel_stopped_run(unknown, box_id, when).await,
            Err(StoreError::NotFound {
                entity: "run",
                id: unknown.to_string(),
            }),
            "{CASE}: an unknown run is NotFound"
        );
    }

    let workspace = fresh_workspace(CASE, store, "cancels").await;
    let run = claimed_in(CASE, store, ids::HTUI_ANA_2, Some(workspace), owner).await;
    let halted = running_step(CASE, store, run, (0, 1, 0), at).await;
    let failed = running_step(CASE, store, run, (1, 1, 0), at).await;
    assert!(
        store
            .transition_step(failed, StepStatus::Running, StepStatus::Failed, at)
            .await
            .expect(CASE),
        "{CASE}: the second step fails"
    );
    let done = done_step(CASE, store, run, (2, 1, 0), at).await;
    let pending = store
        .create_step(new_run_step(run, 3, 1, 0))
        .await
        .expect(CASE)
        .id;
    let session = window_of(CASE, store, run, halted, owner).await;
    let asked = queued(CASE, store, follow_up(halted, "use the smaller fixture")).await;
    assert!(
        !store
            .cancel_stopped_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a running run is refused"
    );
    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::Running,
        "{CASE}: and stays running"
    );
    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert!(
        store.stop_run(run, owner).await.expect(CASE),
        "{CASE}: the poll stops the run"
    );
    assert_eq!(
        store
            .settle_follow_up(asked, owner, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Fenced,
        "{CASE}: control: the follow-up is still pending, its run's lease released"
    );
    let stopped = run_row(CASE, store, run).await;
    for (box_id, what) in [
        (Some(BoxId::new()), "another box"),
        (None, "no box, for a run that executes on one"),
    ] {
        assert!(
            !store
                .cancel_stopped_run(run, box_id, when)
                .await
                .expect(CASE),
            "{CASE}: {what} is refused"
        );
        assert_eq!(
            run_row(CASE, store, run).await,
            stopped,
            "{CASE}: {what}: nothing is written"
        );
    }

    assert!(
        store
            .cancel_stopped_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: the box cancels its stopped run"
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
    for (step, status, what) in [
        (halted, StepStatus::Cancelled, "the stopped step"),
        (failed, StepStatus::Cancelled, "the failed step"),
        (pending, StepStatus::Cancelled, "the pending step"),
        (done, StepStatus::Done, "the done step keeps its status"),
    ] {
        assert_eq!(
            step_row(CASE, store, run, step).await.status,
            status,
            "{CASE}: {what}"
        );
    }
    assert_eq!(
        step_row(CASE, store, run, halted).await.finished_at,
        Some(when),
        "{CASE}: a cancelled step finishes at the caller's clock"
    );
    assert_eq!(
        store
            .settle_follow_up(asked, owner, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::NotPending,
        "{CASE}: the pending follow-up was refused with the run"
    );
    assert_eq!(
        store.next_follow_up(halted, session).await.expect(CASE),
        None,
        "{CASE}: and the step's window offers nothing"
    );
    assert!(
        !store.refresh_lease(run, owner, LEASE).await.expect(CASE),
        "{CASE}: no lease was taken"
    );
    assert!(
        !store
            .cancel_stopped_run(run, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a second cancel finds the run cancelled"
    );

    let other = claimed_in(CASE, store, ids::HTUI_CLEAN_1, None, owner).await;
    assert!(
        store.stop_run(other, owner).await.expect(CASE),
        "{CASE}: a second run stops"
    );
    let CancelRequest::Inserted(cancel) = cancel_of(CASE, store, other).await else {
        panic!("{CASE}: the stopped run's cancel writes its row");
    };
    assert!(
        store
            .cancel_stopped_run(other, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: the box applies the cancel"
    );
    assert!(
        !store
            .resolve_command(cancel, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .expect(CASE),
        "{CASE}: the pending cancel row was resolved with the run"
    );

    let before = store.run_steps(ids::RUN_8).await.expect(CASE);
    assert!(
        !store
            .cancel_stopped_run(ids::RUN_8, Some(ids::BOX), when)
            .await
            .expect(CASE),
        "{CASE}: a box-less run is refused under a box"
    );
    assert!(
        store
            .cancel_stopped_run(ids::RUN_8, None, when)
            .await
            .expect(CASE),
        "{CASE}: and cancelled with none"
    );
    assert_eq!(
        run_row(CASE, store, ids::RUN_8).await.status,
        RunStatus::Cancelled,
        "{CASE}: the box-less run is cancelled"
    );
    let after = store.run_steps(ids::RUN_8).await.expect(CASE);
    for step in before {
        let expected = if step.status.is_terminal() {
            step.status
        } else {
            StepStatus::Cancelled
        };
        assert_eq!(
            after
                .iter()
                .find(|row| row.id == step.id)
                .map(|row| row.status),
            Some(expected),
            "{CASE}: RUN_8's step {} was {}",
            step.id,
            step.status
        );
    }
}

/// MOD-125 M3 D2, D6: a cancel and a resume of one stopped run contend for the one `stopped`
/// compare-and-set, so exactly one of them wins: a cancelled run is not resumed, and a resumed
/// run is not cancelled as a stopped one (it is `running`, under the resumer's lease).
pub(super) async fn cancel_and_resume_of_one_stopped_run_race_on_one_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "cancel_and_resume_of_one_stopped_run_race_on_one_cas";
    let (owner, resumer) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let first = claimed_in(CASE, store, ids::HTUI_ANA_2, None, owner).await;
    let second = claimed_in(CASE, store, ids::HTUI_CLEAN_1, None, owner).await;
    for run in [first, second] {
        assert!(
            store.stop_run(run, owner).await.expect(CASE),
            "{CASE}: {run} stops"
        );
    }

    assert!(
        store
            .cancel_stopped_run(first, Some(ids::BOX), at)
            .await
            .expect(CASE),
        "{CASE}: the cancel wins the first run"
    );
    assert!(
        !store
            .resume_run(first, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: and its resume loses"
    );
    assert_eq!(
        run_row(CASE, store, first).await.status,
        RunStatus::Cancelled,
        "{CASE}: the first run stays cancelled"
    );
    assert!(
        !store
            .refresh_lease(first, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: with no lease taken"
    );

    assert!(
        store
            .resume_run(second, ids::BOX, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the resume wins the second run"
    );
    assert!(
        !store
            .cancel_stopped_run(second, Some(ids::BOX), at)
            .await
            .expect(CASE),
        "{CASE}: and its cancel as a stopped run loses"
    );
    assert_eq!(
        run_row(CASE, store, second).await.status,
        RunStatus::Running,
        "{CASE}: the second run is running"
    );
    assert!(
        store
            .refresh_lease(second, resumer, LEASE)
            .await
            .expect(CASE),
        "{CASE}: under the resumer's lease"
    );
}

/// MOD-125 M4 D4: `workspace_live_runs(ws)` lists every run of `ws` that is not terminal
/// (`queued`, `running`, `awaiting_approval`, `stopped`) in `(queued_at, id)` order, whole rows as
/// `run` reads them. A finished run (`done`, `cancelled`), another workspace's run and a run
/// without a workspace never appear; an unknown workspace answers empty. The stopped run is
/// reached as an executor reaches it (a stop row, a lease, `stop_run`), never by a bare
/// transition (M3 D1).
pub(super) async fn workspace_live_runs_lists_the_workspaces_unfinished_runs<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "workspace_live_runs_lists_the_workspaces_unfinished_runs";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = fresh_workspace(CASE, store, "live").await;
    let other = fresh_workspace(CASE, store, "elsewhere").await;
    let ws = Some(workspace);

    // The two claims fill the box's two slots; the other runs move by bare transitions (no lease).
    let running_item = mint_tagged(CASE, store, "Running", &[]).await;
    let running = claimed_in(CASE, store, running_item, ws, owner).await;
    let stopped_item = mint_tagged(CASE, store, "Stopped", &[]).await;
    let stopped = claimed_in(CASE, store, stopped_item, ws, owner).await;
    let elsewhere_item = mint_tagged(CASE, store, "Elsewhere", &[]).await;
    let elsewhere = create_scoped_run(CASE, store, elsewhere_item, Some(other)).await;
    assert!(
        store
            .transition_run(elsewhere, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the other workspace's run starts"
    );
    let unscoped_item = mint_tagged(CASE, store, "Unscoped", &[]).await;
    let unscoped = create_scoped_run(CASE, store, unscoped_item, None).await;

    let queued_item = mint_tagged(CASE, store, "Queued", &[]).await;
    let queued = create_scoped_run(CASE, store, queued_item, ws).await;
    let parked_item = mint_tagged(CASE, store, "Parked", &[]).await;
    let parked = create_scoped_run(CASE, store, parked_item, ws).await;
    for (from, to) in [
        (RunStatus::Queued, RunStatus::Running),
        (RunStatus::Running, RunStatus::AwaitingApproval),
    ] {
        assert!(
            store
                .transition_run(parked, from, to, at)
                .await
                .expect(CASE),
            "{CASE}: the parked run moves {from} -> {to}"
        );
    }
    let done_item = mint_tagged(CASE, store, "Done", &[]).await;
    let done = create_scoped_run(CASE, store, done_item, ws).await;
    assert!(
        store
            .transition_run(done, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the done run starts"
    );
    store
        .finish_run(done, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    let cancelled_item = mint_tagged(CASE, store, "Cancelled", &[]).await;
    let cancelled = create_scoped_run(CASE, store, cancelled_item, ws).await;
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);

    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert!(
        store.stop_run(stopped, owner).await.expect(CASE),
        "{CASE}: the poll stops one run of the workspace"
    );

    let live = store.workspace_live_runs(workspace).await.expect(CASE);
    assert_eq!(
        live.iter().map(|run| run.id).collect::<Vec<_>>(),
        runs_in_queue_order(CASE, store, &[queued, running, parked, stopped]).await,
        "{CASE}: the queued, running, parked and stopped runs, in (queued_at, id) order; never \
         the done {done} or the cancelled {cancelled}"
    );
    let mut statuses: Vec<String> = live.iter().map(|run| run.status.to_string()).collect();
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        ["awaiting_approval", "queued", "running", "stopped"],
        "{CASE}: one run of each unfinished status"
    );
    for row in &live {
        assert_eq!(
            Some(row),
            store.run(row.id).await.expect(CASE).as_ref(),
            "{CASE}: {} is the whole row `run` reads",
            row.id
        );
    }
    assert_eq!(
        store
            .workspace_live_runs(other)
            .await
            .expect(CASE)
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        vec![elsewhere],
        "{CASE}: the other workspace lists its own run only"
    );
    assert!(
        !live.iter().any(|run| run.id == unscoped),
        "{CASE}: a run without a workspace never appears"
    );
    assert_eq!(
        store
            .workspace_live_runs(WorkspaceId::new())
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: an unknown workspace answers empty"
    );
}

/// MOD-116 M1 D3: `workspace_run_counts()` answers one row per workspace, zeros included, in
/// workspace-id order: its runs counted by unfinished status (`queued`, `running`,
/// `awaiting_approval`, `stopped`) and its `workspace_stop` row. Finished runs (`done`,
/// `cancelled`) count nowhere, nor does a run without a workspace. The stopped run is reached as an
/// executor reaches it (a stop row, a lease, `stop_run`), never by a bare transition (M3 D1).
/// Other cases' workspaces may be present on a shared database: the case reads only its own three.
pub(super) async fn workspace_run_counts_tally_every_workspace_and_its_stop<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "workspace_run_counts_tally_every_workspace_and_its_stop";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let workspace = fresh_workspace(CASE, store, "counted").await;
    let elsewhere = fresh_workspace(CASE, store, "elsewhere").await;
    let idle = fresh_workspace(CASE, store, "idle").await;
    let ws = Some(workspace);

    // The two claims fill the box's two slots; the other runs move by bare transitions (no lease).
    let running_item = mint_tagged(CASE, store, "Running", &[]).await;
    claimed_in(CASE, store, running_item, ws, owner).await;
    let stopped_item = mint_tagged(CASE, store, "Stopped", &[]).await;
    let stopped = claimed_in(CASE, store, stopped_item, ws, owner).await;
    let elsewhere_item = mint_tagged(CASE, store, "Elsewhere", &[]).await;
    let elsewhere_run = create_scoped_run(CASE, store, elsewhere_item, Some(elsewhere)).await;
    assert!(
        store
            .transition_run(elsewhere_run, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the other workspace's run starts"
    );
    let unscoped_item = mint_tagged(CASE, store, "Unscoped", &[]).await;
    create_scoped_run(CASE, store, unscoped_item, None).await;

    let queued_item = mint_tagged(CASE, store, "Queued", &[]).await;
    create_scoped_run(CASE, store, queued_item, ws).await;
    let parked_item = mint_tagged(CASE, store, "Parked", &[]).await;
    let parked = create_scoped_run(CASE, store, parked_item, ws).await;
    for (from, to) in [
        (RunStatus::Queued, RunStatus::Running),
        (RunStatus::Running, RunStatus::AwaitingApproval),
    ] {
        assert!(
            store
                .transition_run(parked, from, to, at)
                .await
                .expect(CASE),
            "{CASE}: the parked run moves {from} -> {to}"
        );
    }
    let done_item = mint_tagged(CASE, store, "Done", &[]).await;
    let done = create_scoped_run(CASE, store, done_item, ws).await;
    assert!(
        store
            .transition_run(done, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the done run starts"
    );
    store
        .finish_run(done, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    let cancelled_item = mint_tagged(CASE, store, "Cancelled", &[]).await;
    let cancelled = create_scoped_run(CASE, store, cancelled_item, ws).await;
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);

    store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, at)
        .await
        .expect(CASE);
    assert!(
        store.stop_run(stopped, owner).await.expect(CASE),
        "{CASE}: the poll stops one run of the workspace"
    );
    let stop = store.workspace_stop(workspace).await.expect(CASE);
    assert!(stop.is_some(), "{CASE}: the workspace holds its stop row");

    let all = store.workspace_run_counts().await.expect(CASE);
    let mine: Vec<&WorkspaceRunCounts> = all
        .iter()
        .filter(|row| [workspace, elsewhere, idle].contains(&row.workspace_id))
        .collect();
    let mut in_order = vec![workspace, elsewhere, idle];
    in_order.sort_unstable();
    assert_eq!(
        mine.iter().map(|row| row.workspace_id).collect::<Vec<_>>(),
        in_order,
        "{CASE}: each workspace once, in workspace-id order"
    );
    let all_ids: Vec<WorkspaceId> = all.iter().map(|row| row.workspace_id).collect();
    let mut sorted_ids = all_ids.clone();
    sorted_ids.sort_unstable();
    sorted_ids.dedup();
    assert_eq!(
        all_ids, sorted_ids,
        "{CASE}: the whole answer is in workspace-id order, one row per workspace"
    );
    let row_of = |id: WorkspaceId| {
        mine.iter()
            .copied()
            .find(|row| row.workspace_id == id)
            .cloned()
            .expect(CASE)
    };
    assert_eq!(
        row_of(workspace),
        WorkspaceRunCounts {
            workspace_id: workspace,
            queued: 1,
            running: 1,
            awaiting_approval: 1,
            stopped: 1,
            stop,
            waiting: 0,
        },
        "{CASE}: one run of each unfinished status and the stop row; never the done {done}, \
         the cancelled {cancelled} or the run without a workspace"
    );
    assert_eq!(
        row_of(elsewhere),
        WorkspaceRunCounts {
            workspace_id: elsewhere,
            queued: 0,
            running: 1,
            awaiting_approval: 0,
            stopped: 0,
            stop: None,
            waiting: 0,
        },
        "{CASE}: the other workspace counts its own running run, without a stop row"
    );
    assert_eq!(
        row_of(idle),
        WorkspaceRunCounts::tally(idle, [], None),
        "{CASE}: a workspace without runs answers zeros"
    );
}
