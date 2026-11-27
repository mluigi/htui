//! MOD-144 status reduction, and MOD-38 requirements and citations.

use super::*;

// ---- MOD-144: the item status reduction (ANA-35 §7.1; plan "The rules") --------------------
//
// `item.status` is `open | blocked | closed`; progress is the latest non-cancelled graph run's.
// Every case reads the state the way a client does (`state_of`, or the projections' own
// `latest_run_status`), so Mem and Pg are held to one derivation.

/// MOD-144: a graph run of `item` queued `seconds` after `base` and driven to `to` through the
/// law (no claim: `transition_run` and `finish_run` only), so a case can plant any latest run.
pub(super) async fn run_at<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    base: DateTime<Utc>,
    seconds: i64,
    to: RunStatus,
) -> RunId {
    let run = store
        .create_run(NewRun {
            queued_at: base + TimeDelta::seconds(seconds),
            ..new_run(ids::PROJECT_HTUI, item, Vec::new())
        })
        .await
        .unwrap_or_else(|error| panic!("{case}: the run of {item} is created: {error}"))
        .id;
    let at = base + TimeDelta::seconds(seconds);
    let walk: &[(RunStatus, RunStatus)] = match to {
        RunStatus::Queued | RunStatus::Done | RunStatus::Failed | RunStatus::Cancelled => &[],
        RunStatus::Running => &[(RunStatus::Queued, RunStatus::Running)],
        RunStatus::AwaitingApproval => &[
            (RunStatus::Queued, RunStatus::Running),
            (RunStatus::Running, RunStatus::AwaitingApproval),
        ],
        RunStatus::Stopped => &[
            (RunStatus::Queued, RunStatus::Running),
            (RunStatus::Running, RunStatus::Stopped),
        ],
        RunStatus::Waiting => &[
            (RunStatus::Queued, RunStatus::Running),
            (RunStatus::Running, RunStatus::Waiting),
        ],
    };
    for &(from, next) in walk {
        assert!(
            store.transition_run(run, from, next, at).await.expect(case),
            "{case}: run {from} -> {next}"
        );
    }
    match to {
        RunStatus::Done => {
            assert!(
                store
                    .transition_run(run, RunStatus::Queued, RunStatus::Running, at)
                    .await
                    .expect(case),
                "{case}: run queued -> running"
            );
            store
                .finish_run(run, RunStatus::Done, None, at)
                .await
                .expect(case);
        }
        RunStatus::Failed => store
            .finish_run(run, RunStatus::Failed, Some("boom"), at)
            .await
            .expect(case),
        RunStatus::Cancelled => store
            .finish_run(run, RunStatus::Cancelled, None, at)
            .await
            .expect(case),
        _ => {}
    }
    run
}

/// The ids `items(ready)` answers over the `Platform` scope.
pub(super) async fn ready_ids<S: ReadStore>(case: &str, store: &S) -> Vec<ItemId> {
    row_ids(
        &store
            .items(
                &platform_scope(),
                &ItemFilter {
                    ready: Some(true),
                    ..ItemFilter::default()
                },
            )
            .await
            .expect(case),
    )
}

/// MOD-144 Δ2, Δ8: `create_run` refuses a second graph run while one is live — `queued`,
/// `running`, `awaiting_approval` and `stopped` alike — with `startable`'s sentence naming the
/// derived state and nothing written; once the run is `done` or `failed`, a new one is admitted.
pub(super) async fn create_run_refuses_a_second_live_graph_run<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_refuses_a_second_live_graph_run";
    let at = seam_clock();
    let item = minted(CASE, store, "one live run").await;
    let before = &item_row(CASE, store, item).await;
    let run = run_at(CASE, store, item, at, 0, RunStatus::Queued).await;
    let refuse = |state: ItemState| async move {
        let refused = store
            .create_run(new_run(ids::PROJECT_HTUI, item, Vec::new()))
            .await;
        let expected = not_startable(CASE, store, item, state).await;
        assert!(
            matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
            "{CASE}: a `{state}` run refuses a second, got {refused:?}"
        );
        assert_eq!(
            store.runs(item).await.expect(CASE).len(),
            1,
            "{CASE}: the refusal at `{state}` wrote no run"
        );
        assert_eq!(
            &item_row(CASE, store, item).await,
            before,
            "{CASE}: nor anything to the item"
        );
    };
    refuse(ItemState::Queued).await;
    for (from, to, state) in [
        (RunStatus::Queued, RunStatus::Running, ItemState::Running),
        (
            RunStatus::Running,
            RunStatus::AwaitingApproval,
            ItemState::NeedsYou,
        ),
        (
            RunStatus::AwaitingApproval,
            RunStatus::Running,
            ItemState::Running,
        ),
        (RunStatus::Running, RunStatus::Stopped, ItemState::Stopped),
        (RunStatus::Stopped, RunStatus::Running, ItemState::Running),
    ] {
        assert!(
            store.transition_run(run, from, to, at).await.expect(CASE),
            "{CASE}: run {from} -> {to}"
        );
        refuse(state).await;
    }
    store
        .finish_run(run, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    let after_done = run_at(CASE, store, item, at, 1, RunStatus::Queued).await;
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Queued,
        "{CASE}: after `done` a new run is admitted"
    );
    store
        .finish_run(after_done, RunStatus::Failed, Some("boom"), at)
        .await
        .expect(CASE);
    run_at(CASE, store, item, at, 2, RunStatus::Queued).await;
    assert_eq!(
        store.runs(item).await.expect(CASE).len(),
        3,
        "{CASE}: after `failed` a new run is admitted too"
    );
    for status in [Status::Blocked] {
        let other = minted(CASE, store, "blocked").await;
        assert!(
            store
                .transition(other, Status::Open, status)
                .await
                .expect(CASE),
            "{CASE}: open -> {status}"
        );
        let refused = store
            .create_run(new_run(ids::PROJECT_HTUI, other, Vec::new()))
            .await;
        let expected = not_startable(CASE, store, other, ItemState::Blocked).await;
        assert!(
            matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
            "{CASE}: a blocked item does not start, got {refused:?}"
        );
    }
}

/// MOD-144 R1 (M1): `block_if_idle` is the engine's rung-4 and missing-tags write. Over a live
/// graph run (`create_run` landed between the engine's lock-free `startable` read and the
/// refusal) it answers `false` and writes nothing, `stopped` included; with no live run it
/// writes the note and moves `open -> blocked`; an item already `blocked` keeps its status and
/// still gets the note (invariant 7); an unknown item is `NotFound`.
pub(super) async fn block_if_idle_writes_nothing_over_a_live_run<S: WriteStore>(store: &S) {
    const CASE: &str = "block_if_idle_writes_nothing_over_a_live_run";
    let at = seam_clock();
    let item = minted(CASE, store, "started elsewhere").await;
    let run = run_at(CASE, store, item, at, 0, RunStatus::Queued).await;
    let before = item_row(CASE, store, item).await;
    for (from, to) in [
        (None, RunStatus::Queued),
        (Some(RunStatus::Queued), RunStatus::Running),
        (Some(RunStatus::Running), RunStatus::Stopped),
    ] {
        if let Some(from) = from {
            assert!(
                store.transition_run(run, from, to, at).await.expect(CASE),
                "{CASE}: run {from} -> {to}"
            );
        }
        let note = new_note(item, ids::USER, None);
        let note_id = note.id;
        assert!(
            !store.block_if_idle(note).await.expect(CASE),
            "{CASE}: a `{to}` run holds the item, so nothing is blocked"
        );
        assert_eq!(
            item_row(CASE, store, item).await,
            before,
            "{CASE}: the item stays `open` under its `{to}` run"
        );
        assert!(
            store
                .notes(item)
                .await
                .expect(CASE)
                .iter()
                .all(|row| row.id != note_id),
            "{CASE}: and no note is written over a `{to}` run (D98)"
        );
    }

    // The run ends: the item is idle again, and the refusal lands.
    assert!(
        store
            .transition_run(run, RunStatus::Stopped, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: run stopped -> running"
    );
    store
        .finish_run(run, RunStatus::Failed, Some("boom"), at)
        .await
        .expect(CASE);
    let note = new_note(item, ids::USER, None);
    let note_id = note.id;
    assert!(store.block_if_idle(note).await.expect(CASE));
    assert_eq!(item_row(CASE, store, item).await.status, Status::Blocked);
    assert!(
        store
            .notes(item)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == note_id),
        "{CASE}: the refusal is written with its note"
    );

    // Already blocked by another writer: the status stays, the note is still written.
    let note = new_note(item, ids::USER, None);
    let note_id = note.id;
    assert!(store.block_if_idle(note).await.expect(CASE));
    assert_eq!(item_row(CASE, store, item).await.status, Status::Blocked);
    assert!(
        store
            .notes(item)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == note_id),
        "{CASE}: a refusal on a blocked item still leaves its note (invariant 7)"
    );

    let unknown = store
        .block_if_idle(new_note(ItemId::new(), ids::USER, None))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: an unknown item is NotFound, got {unknown:?}"
    );
}

/// MOD-144 (plan "Ready"): an `open` item with only cancelled graph runs is ready; one whose
/// latest graph run is `done` or `failed` is not (nor, by `startable`, one with a live run).
pub(super) async fn readiness_skips_cancelled_runs<S: WriteStore>(store: &S) {
    const CASE: &str = "readiness_skips_cancelled_runs";
    let at = seam_clock();
    let cancelled = minted(CASE, store, "only cancelled").await;
    let done = minted(CASE, store, "done").await;
    let failed = minted(CASE, store, "failed").await;
    let queued = minted(CASE, store, "queued").await;
    for item in [cancelled, done, failed, queued] {
        assert!(
            ready_ids(CASE, store).await.contains(&item),
            "{CASE}: a fresh open item is ready"
        );
    }
    run_at(CASE, store, cancelled, at, 0, RunStatus::Cancelled).await;
    run_at(CASE, store, cancelled, at, 1, RunStatus::Cancelled).await;
    run_at(CASE, store, done, at, 0, RunStatus::Done).await;
    run_at(CASE, store, failed, at, 0, RunStatus::Failed).await;
    run_at(CASE, store, queued, at, 0, RunStatus::Queued).await;
    let ready = ready_ids(CASE, store).await;
    assert!(
        ready.contains(&cancelled),
        "{CASE}: cancelled runs are skipped, so the item is still ready"
    );
    for (item, why) in [
        (done, "a done run"),
        (failed, "a failed run"),
        (queued, "a live run"),
    ] {
        assert!(!ready.contains(&item), "{CASE}: {why} makes it not ready");
    }
    // A cancel after a `done` run does not make the item ready again: `done` is still latest.
    run_at(CASE, store, done, at, 1, RunStatus::Cancelled).await;
    assert!(
        !ready_ids(CASE, store).await.contains(&done),
        "{CASE}: a cancel after `done` leaves it finished, not ready"
    );
}

/// MOD-144 (plan "Released"): a `blocked_by` target is released by its latest graph run being
/// `done`, while the target itself is still `open`. The fixture's FEAT-2 is blocked by FEAT-1,
/// whose rework run RUN_4 is live; cancelling RUN_4 leaves RUN_1 `done` latest.
pub(super) async fn a_done_run_releases_its_dependents<S: WriteStore>(store: &S) {
    const CASE: &str = "a_done_run_releases_its_dependents";
    assert!(
        store
            .transition(ids::HTUI_FEAT_2, Status::Blocked, Status::Open)
            .await
            .expect(CASE),
        "{CASE}: FEAT-2 is unblocked, so only its blocker decides"
    );
    assert!(
        !ready_ids(CASE, store).await.contains(&ids::HTUI_FEAT_2),
        "{CASE}: FEAT-1 is running, so FEAT-2 waits"
    );
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        (
            item_row(CASE, store, ids::HTUI_FEAT_1).await.status,
            state_of(CASE, store, ids::HTUI_FEAT_1).await
        ),
        (Status::Open, ItemState::Done),
        "{CASE}: FEAT-1 is `open` and finished"
    );
    assert!(
        ready_ids(CASE, store).await.contains(&ids::HTUI_FEAT_2),
        "{CASE}: a `done` latest run releases FEAT-2 though FEAT-1 is not closed"
    );
}

/// MOD-144 (plan "Released"): a rework run on a finished target un-releases it, and cancelling
/// the rework releases it again.
pub(super) async fn a_rework_run_holds_dependents_until_cancelled<S: WriteStore>(store: &S) {
    const CASE: &str = "a_rework_run_holds_dependents_until_cancelled";
    assert!(
        store
            .transition(ids::HTUI_FEAT_2, Status::Blocked, Status::Open)
            .await
            .expect(CASE),
        "{CASE}: FEAT-2 is unblocked"
    );
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert!(
        ready_ids(CASE, store).await.contains(&ids::HTUI_FEAT_2),
        "{CASE}: FEAT-1 finished, FEAT-2 ready"
    );
    let rework = run_at(
        CASE,
        store,
        ids::HTUI_FEAT_1,
        seam_clock(),
        60,
        RunStatus::Queued,
    )
    .await;
    assert!(
        !ready_ids(CASE, store).await.contains(&ids::HTUI_FEAT_2),
        "{CASE}: a rework run on FEAT-1 holds FEAT-2 again"
    );
    store
        .finish_run(rework, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert!(
        ready_ids(CASE, store).await.contains(&ids::HTUI_FEAT_2),
        "{CASE}: its cancel releases FEAT-2"
    );
}

/// MOD-144 (plan "Waiting-on-you"): a candidate is `blocked`, or owns a run at
/// `awaiting_approval`; a resumed park is not one. MOD-135 S1: an `open` item over a finished run
/// is one only for its close-out, with no runs.
pub(super) async fn waiting_candidates_follow_blocked_items_and_parked_runs<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "waiting_candidates_follow_blocked_items_and_parked_runs";
    let at = seam_clock();
    let parked = minted(CASE, store, "parked").await;
    let parked_run = run_at(CASE, store, parked, at, 0, RunStatus::AwaitingApproval).await;
    let finished = minted(CASE, store, "finished").await;
    run_at(CASE, store, finished, at, 0, RunStatus::Done).await;
    let blocked = minted(CASE, store, "blocked").await;
    assert!(
        store
            .transition(blocked, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked"
    );
    let listed = |rows: Vec<WaitingCandidate>| -> Vec<ItemId> {
        rows.into_iter().map(|row| row.item.id).collect()
    };
    let candidates = store
        .waiting_candidates(&platform_scope())
        .await
        .expect(CASE);
    let finished_row = candidates
        .iter()
        .find(|row| row.item.id == finished)
        .map(|row| (row.runs.is_empty(), row.close_out.is_some()));
    let rows = listed(candidates);
    assert!(
        rows.contains(&parked),
        "{CASE}: an open item over a park is listed"
    );
    assert!(
        rows.contains(&blocked),
        "{CASE}: a blocked item without a run is listed"
    );
    assert_eq!(
        finished_row,
        Some((true, true)),
        "{CASE}: an open item over a finished run is listed for its close-out alone (MOD-135 S1)"
    );

    assert!(
        store
            .transition_run(
                parked_run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                at
            )
            .await
            .expect(CASE),
        "{CASE}: the park is answered"
    );
    assert!(
        store
            .transition(blocked, Status::Blocked, Status::Open)
            .await
            .expect(CASE),
        "{CASE}: the blocked item is cleared"
    );
    let rows = listed(
        store
            .waiting_candidates(&platform_scope())
            .await
            .expect(CASE),
    );
    for gone in [parked, blocked] {
        assert!(!rows.contains(&gone), "{CASE}: {gone} waits on no one now");
    }
}

/// MOD-144 (ANA-35 §7.1, PD18): `done` closes an `open` item whose latest graph run is `done` —
/// a newer cancelled run changes nothing — and nothing else; a `blocked` finished item is refused
/// `done`; a newer failed run makes it unfinished again. Each refusal names the item's state.
pub(super) async fn close_out_law_reads_the_latest_graph_run<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_law_reads_the_latest_graph_run";
    let at = seam_clock();
    let close = |item: ItemId, resolution: Resolution| async move {
        store
            .close_out(
                item,
                resolution,
                None,
                new_document(item, "summary", None),
                &[],
            )
            .await
    };
    let refused_as = |result: Result<Document, StoreError>, item, state, resolution| {
        assert!(
            matches!(&result, Err(StoreError::Constraint(sentence))
                if *sentence == resolution_not_closable(item, state, resolution)),
            "{CASE}: `{state}` does not close as `{resolution}`, got {result:?}"
        );
    };

    // An open item that never finished: `done` is refused.
    let finished = minted(CASE, store, "finished").await;
    refused_as(
        close(finished, Resolution::Done).await,
        finished,
        ItemState::Open,
        Resolution::Done,
    );
    // Finished, then a cancelled run: still finished.
    run_at(CASE, store, finished, at, 0, RunStatus::Done).await;
    run_at(CASE, store, finished, at, 1, RunStatus::Cancelled).await;
    assert_eq!(
        state_of(CASE, store, finished).await,
        ItemState::Done,
        "{CASE}: a cancel after `done` leaves the item finished"
    );

    // Blocked and finished (PD18): `done` and `concluded` are refused, `withdrawn` closes.
    let blocked = minted(CASE, store, "blocked finished").await;
    run_at(CASE, store, blocked, at, 0, RunStatus::Done).await;
    assert!(
        store
            .transition(blocked, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked"
    );
    for resolution in [Resolution::Done, Resolution::Concluded] {
        refused_as(
            close(blocked, resolution).await,
            blocked,
            ItemState::Blocked,
            resolution,
        );
    }

    // Done, then a newer failed run: the latest is `failed`, so `done` is refused.
    let failed = minted(CASE, store, "failed after done").await;
    run_at(CASE, store, failed, at, 0, RunStatus::Done).await;
    run_at(CASE, store, failed, at, 1, RunStatus::Failed).await;
    refused_as(
        close(failed, Resolution::Done).await,
        failed,
        ItemState::Failed,
        Resolution::Done,
    );

    // Nothing above wrote a summary or moved an item.
    for item in [finished, blocked, failed] {
        assert!(
            store.documents(item).await.expect(CASE).is_empty(),
            "{CASE}: no refusal wrote a summary"
        );
    }

    close(finished, Resolution::Done)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a finished open item closes as done: {error}"));
    close(blocked, Resolution::Withdrawn)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a blocked item closes as withdrawn: {error}"));
    close(failed, Resolution::Withdrawn)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a failed item closes as withdrawn: {error}"));
    for (item, resolution) in [
        (finished, Resolution::Done),
        (blocked, Resolution::Withdrawn),
        (failed, Resolution::Withdrawn),
    ] {
        let row = item_row(CASE, store, item).await;
        assert_eq!(
            (row.status, row.resolution),
            (Status::Closed, Some(resolution)),
            "{CASE}: the item closed as `{resolution}`"
        );
    }
}

/// MOD-144 Δ9 (ANA-35 §7.1 `default_for`): a finished run whose snapshot's last phase outputs
/// `verdict` reads back through `run` (Postgres: a JSONB round trip) with that kind, so the
/// picker starts on `concluded`, which closes the item.
pub(super) async fn a_finished_snapshot_defaults_a_verdict_to_concluded<S: WriteStore>(store: &S) {
    const CASE: &str = "a_finished_snapshot_defaults_a_verdict_to_concluded";
    let at = seam_clock();
    let item = minted(CASE, store, "an analysis").await;
    let phase = |position: i32, name: &str, output_kind: &str| crate::model::SnapshotPhase {
        position,
        name: name.to_owned(),
        fan_out: 1,
        gate: Gate::Never,
        gate_effective: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        output_kind: output_kind.to_owned(),
        isolation: Isolation::Worktree,
        command_queue: CommandQueue::Off,
        verify_command: None,
        deadline_seconds: None,
        template: crate::model::SnapshotTemplate {
            name: name.to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: Vec::new(),
        judge: None,
        persona: None,
        role: crate::model::NodeRole::Step,
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    };
    let mut snapshot = run_snapshot();
    snapshot.phases = vec![
        phase(0, "research", "research"),
        phase(1, "verdict", "verdict"),
    ];
    let run = store
        .create_run(NewRun {
            graph_snapshot: snapshot,
            ..new_run(ids::PROJECT_HTUI, item, Vec::new())
        })
        .await
        .expect(CASE)
        .id;
    assert!(
        store
            .transition_run(run, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the run starts"
    );
    store
        .finish_run(run, RunStatus::Done, None, at)
        .await
        .expect(CASE);

    let row = run_row(CASE, store, run).await;
    let kind = row
        .graph_snapshot
        .as_ref()
        .and_then(GraphSnapshot::last_output_kind);
    assert_eq!(
        kind.as_deref(),
        Some("verdict"),
        "{CASE}: the stored snapshot's last phase outputs a verdict"
    );
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Done,
        "{CASE}: the item is finished"
    );
    let default = Resolution::default_for(Status::Open, kind.as_deref());
    assert_eq!(
        default,
        Resolution::Concluded,
        "{CASE}: a verdict starts the picker on concluded"
    );
    store
        .close_out(
            item,
            default,
            None,
            new_document(item, "summary", None),
            &[],
        )
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the default closes the item: {error}"));
    assert_eq!(
        item_row(CASE, store, item).await.resolution,
        Some(Resolution::Concluded),
        "{CASE}: closed as concluded"
    );
}

/// MOD-144 (ANA-35 §7.1's table, Decision A): one minted item per derivation row, each read back
/// through `items()`, the `states` filter, `links()`'s node and `requirement_coverage` — every
/// projection derives the same state from the stored status and the latest graph run.
pub(super) async fn item_state_is_derived_from_the_latest_graph_run<S: WriteStore>(store: &S) {
    const CASE: &str = "item_state_is_derived_from_the_latest_graph_run";
    let at = seam_clock();
    let mut rows: Vec<(ItemId, ItemState)> = Vec::new();
    for (title, runs, state) in [
        ("no run", &[][..], ItemState::Open),
        ("queued", &[RunStatus::Queued][..], ItemState::Queued),
        ("running", &[RunStatus::Running][..], ItemState::Running),
        (
            "parked",
            &[RunStatus::AwaitingApproval][..],
            ItemState::NeedsYou,
        ),
        ("stopped", &[RunStatus::Stopped][..], ItemState::Stopped),
        ("done", &[RunStatus::Done][..], ItemState::Done),
        ("failed", &[RunStatus::Failed][..], ItemState::Failed),
        (
            "cancelled only",
            &[RunStatus::Cancelled][..],
            ItemState::Open,
        ),
        (
            "failed then cancelled",
            &[RunStatus::Failed, RunStatus::Cancelled][..],
            ItemState::Failed,
        ),
        (
            "done then failed",
            &[RunStatus::Done, RunStatus::Failed][..],
            ItemState::Failed,
        ),
    ] {
        let item = minted(CASE, store, title).await;
        for (seconds, &status) in (0_i64..).zip(runs) {
            run_at(CASE, store, item, at, seconds, status).await;
        }
        rows.push((item, state));
    }
    let blocked = minted(CASE, store, "blocked over done").await;
    run_at(CASE, store, blocked, at, 0, RunStatus::Done).await;
    assert!(
        store
            .transition(blocked, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked"
    );
    rows.push((blocked, ItemState::Blocked));
    let closed = minted(CASE, store, "closed over failed").await;
    run_at(CASE, store, closed, at, 0, RunStatus::Failed).await;
    store
        .close_out(
            closed,
            Resolution::Withdrawn,
            None,
            new_document(closed, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    rows.push((closed, ItemState::Closed));

    let listed = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE);
    for &(item, state) in &rows {
        assert_eq!(
            state_of(CASE, store, item).await,
            state,
            "{CASE}: the client-side derivation"
        );
        let summary = listed
            .iter()
            .find(|row| row.id == item)
            .unwrap_or_else(|| panic!("{CASE}: {item} is listed"));
        assert_eq!(summary.state(), state, "{CASE}: `items` carries the state");
        let filtered = store
            .items(
                &platform_scope(),
                &ItemFilter {
                    states: Some(vec![state]),
                    ..ItemFilter::default()
                },
            )
            .await
            .expect(CASE);
        assert!(
            filtered.iter().any(|row| row.id == item),
            "{CASE}: the `states` filter keeps a `{state}` item"
        );
        assert!(
            filtered.iter().all(|row| row.state() == state),
            "{CASE}: and only `{state}` items"
        );
        let graph = store.links(item, 0).await.expect(CASE);
        assert_eq!(
            graph.node(item).map(crate::model::LinkNode::state),
            Some(state),
            "{CASE}: the link graph's node carries the state"
        );
        store
            .cite(item, ids::REQ_ENT_2, CitationKind::Addresses, None)
            .await
            .expect(CASE);
    }
    let coverage = store
        .requirement_coverage(ids::REQ_ENT_2)
        .await
        .expect(CASE);
    for &(item, state) in &rows {
        let row = coverage
            .iter()
            .find(|row| row.item.id == item)
            .unwrap_or_else(|| panic!("{CASE}: {item} covers R-ENT-2"));
        assert_eq!(
            row.item.state(),
            state,
            "{CASE}: coverage carries the state"
        );
    }
}

/// MOD-144 (B7): `transition` never touches `closed_at` or `version`; only close-out sets
/// `closed_at`.
pub(super) async fn transition_never_touches_closed_at<S: WriteStore>(store: &S) {
    const CASE: &str = "transition_never_touches_closed_at";
    let item = minted(CASE, store, "closed_at").await;
    let before = item_row(CASE, store, item).await;
    assert_eq!(before.closed_at, None, "{CASE}: a fresh item is not closed");
    for (from, to) in [
        (Status::Open, Status::Blocked),
        (Status::Blocked, Status::Open),
    ] {
        assert!(
            store.transition(item, from, to).await.expect(CASE),
            "{CASE}: {from} -> {to}"
        );
        let row = item_row(CASE, store, item).await;
        assert_eq!(
            (row.closed_at, row.version, row.resolution),
            (None, before.version, None),
            "{CASE}: {from} -> {to} leaves closed_at, version and resolution"
        );
    }
    store
        .close_out(
            item,
            Resolution::Withdrawn,
            None,
            new_document(item, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    let closed = item_row(CASE, store, item).await;
    assert!(
        closed.closed_at.is_some(),
        "{CASE}: close-out is what stamps closed_at"
    );
    assert_eq!(
        closed.version, before.version,
        "{CASE}: close-out is not a spec edit either"
    );
}

// ---- MOD-38 (plan D8-D14): requirements and citations --------------------------------------
//
// Every case below reads and writes through the ANA-11 §5.1 methods alone and asserts against
// the fixture's requirement set (blueprint §8): `htui` holds `R-ENT-1` (v2, amended by `ANA-2`),
// `R-ENT-2` and `R-STO-1`; `ANA-1`'s citation of `R-ENT-1` is stamped at v1 and so is suspect.

/// A requirement request with a fresh id, by the fixture user on the fixture box.
pub(super) fn new_requirement(body: &str) -> NewRequirement {
    NewRequirement {
        id: RequirementId::new(),
        body: body.to_owned(),
        rationale: String::new(),
        priority: Priority::Must,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        refines_id: None,
    }
}

/// An amend of the body alone, by the fixture user on the fixture box, with the ordinary reason.
pub(super) fn body_patch(body: &str) -> RequirementPatch {
    RequirementPatch {
        body: Some(body.to_owned()),
        rationale: None,
        priority: None,
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "amended".to_owned(),
    }
}

/// An area request with a fresh id and an empty description.
pub(super) fn new_area(project: ProjectId, code: &str, position: i32) -> NewRequirementArea {
    NewRequirementArea {
        id: RequirementAreaId::new(),
        project_id: project,
        code: code.to_owned(),
        title: format!("{code} area"),
        description: String::new(),
        position,
    }
}

/// The head an amend or withdraw landed, or a panic naming the case.
pub(super) fn requirement_updated(case: &str, outcome: RequirementUpdate) -> Requirement {
    match outcome {
        RequirementUpdate::Updated(row) => row,
        RequirementUpdate::Diverged { head, ancestor } => {
            panic!(
                "{case}: expected Updated, got Diverged {{ head: {head:?}, ancestor: {ancestor:?} }}"
            )
        }
    }
}

/// One requirement row as the store holds it now.
pub(super) async fn requirement_row<S: ReadStore>(
    case: &str,
    store: &S,
    id: RequirementId,
) -> Requirement {
    store
        .requirement(id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: requirement {id} exists"))
}

/// A requirement's revisions on a store that keeps them (`MemStore`, `PgStore`).
pub(super) async fn revisions_of<S: ReadStore>(
    case: &str,
    store: &S,
    id: RequirementId,
) -> Vec<RequirementRevision> {
    store
        .requirement_revisions(id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: a writable store keeps the revisions of {id}"))
}

/// A citation as [`ReadStore::item_requirements`] should answer it, with the requirement as it is
/// now and `suspect` derived from the two versions (plan D11).
pub(super) async fn citation<S: ReadStore>(
    case: &str,
    store: &S,
    requirement: RequirementId,
    kind: CitationKind,
    stamp: i32,
) -> ItemCitation {
    let requirement = requirement_row(case, store, requirement).await;
    let suspect = requirement.makes_suspect(stamp);
    ItemCitation {
        requirement,
        kind,
        requirement_version: stamp,
        proposed_by_step_id: None,
        suspect,
    }
}

/// `(item, kind, stamp, suspect)` of every coverage row, in the order the store answered.
pub(super) fn coverage_view(rows: &[CoverageRow]) -> Vec<(ItemId, CitationKind, i32, bool)> {
    rows.iter()
        .map(|row| (row.item.id, row.kind, row.requirement_version, row.suspect))
        .collect()
}

/// `NotFound { entity: "item_requirement" }` naming exactly this triple (plan D10).
pub(super) fn is_missing_citation<T>(
    outcome: &Result<T, StoreError>,
    item: ItemId,
    requirement: RequirementId,
    kind: CitationKind,
) -> bool {
    matches!(outcome, Err(StoreError::NotFound { entity: "item_requirement", id })
        if *id == citation_key(item, requirement, kind))
}

/// Plan D8: the number comes from the area's counter, one per area, and a refused mint burns
/// none. The generated key, the copied `area_code` and revision 1 come with the row.
pub(super) async fn requirement_mint_is_per_area_and_never_reused<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_mint_is_per_area_and_never_reused";

    let request = new_requirement("Every area mints its own numbers.");
    let ent = store
        .mint_requirement(ids::AREA_ENT, request.clone())
        .await
        .expect(CASE);
    assert_eq!(
        (
            ent.id,
            ent.project_id,
            ent.area_id,
            ent.area_code.as_str(),
            ent.number,
            ent.key.as_str(),
        ),
        (
            request.id,
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "ENT",
            Some(3),
            "R-ENT-3"
        ),
        "{CASE}: the fixture minted R-ENT-1 and R-ENT-2, so the next ENT number is 3"
    );
    assert_eq!(
        (
            ent.body.as_str(),
            ent.rationale.as_str(),
            ent.priority,
            ent.state,
            ent.version,
            ent.created_by,
        ),
        (
            request.body.as_str(),
            "",
            Priority::Must,
            RequirementState::Active,
            1,
            ids::USER
        ),
        "{CASE}: the row carries the request, active at v1"
    );
    assert_eq!(
        store.requirement(ent.id).await.expect(CASE),
        Some(ent.clone()),
        "{CASE}: the mint reads back as it was returned"
    );

    let sto = store
        .mint_requirement(
            ids::AREA_STO,
            new_requirement("A second area, a second counter."),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (sto.key.as_str(), sto.number),
        ("R-STO-2", Some(2)),
        "{CASE}: STO counts on its own"
    );

    let nil_author = store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                created_by: UserId::default(),
                ..new_requirement("By nobody.")
            },
        )
        .await;
    assert!(
        matches!(nil_author, Err(StoreError::Constraint(_))),
        "{CASE}: a created_by that names no row is Constraint, got {nil_author:?}"
    );
    let duplicate = store.mint_requirement(ids::AREA_ENT, request.clone()).await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate id is Constraint, got {duplicate:?}"
    );
    let next = store
        .mint_requirement(ids::AREA_ENT, new_requirement("After two refusals."))
        .await
        .expect(CASE);
    assert_eq!(
        next.key, "R-ENT-4",
        "{CASE}: neither refused mint consumed a number (plan D8)"
    );

    let unknown = store
        .mint_requirement(RequirementAreaId::new(), new_requirement("Nowhere."))
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "requirement_area",
                ..
            })
        ),
        "{CASE}: an unknown area is NotFound, got {unknown:?}"
    );

    let revisions = revisions_of(CASE, store, ent.id).await;
    assert_eq!(
        revisions
            .iter()
            .map(|row| (
                row.requirement_id,
                row.version,
                row.body.as_str(),
                row.rationale.as_str(),
                row.priority,
                row.state,
                row.author_id,
                row.box_id,
                row.reason.as_str(),
                row.amended_by_item_id,
            ))
            .collect::<Vec<_>>(),
        vec![(
            ent.id,
            1,
            request.body.as_str(),
            "",
            Priority::Must,
            RequirementState::Active,
            ids::USER,
            Some(ids::BOX),
            "created",
            None,
        )],
        "{CASE}: the mint wrote revision 1, reason `created`"
    );
}

/// The `requirement_area.code` CHECK is decided before the insert with
/// [`invalid_area_code`]'s sentence; the other refusals are `Constraint`, and a code is unique per
/// project only. Areas read back in `(position, code)` order.
pub(super) async fn requirement_area_create_checks_the_code<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_area_create_checks_the_code";

    let too_long = format!("E{}", "N".repeat(16));
    for code in ["ent", "E", "E-1", too_long.as_str()] {
        let refused = store
            .create_requirement_area(new_area(ids::PROJECT_HTUI, code, 2))
            .await;
        assert!(
            matches!(&refused, Err(StoreError::Constraint(sentence))
                if *sentence == invalid_area_code(code)),
            "{CASE}: `{code}` is outside the CHECK, got {refused:?}"
        );
    }
    let taken = store
        .create_requirement_area(new_area(ids::PROJECT_HTUI, "ENT", 2))
        .await;
    assert!(
        matches!(taken, Err(StoreError::Constraint(_))),
        "{CASE}: htui already has ENT, got {taken:?}"
    );
    let duplicate = store
        .create_requirement_area(NewRequirementArea {
            id: ids::AREA_ENT,
            ..new_area(ids::PROJECT_HTUI, "DUP", 2)
        })
        .await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate id is Constraint, got {duplicate:?}"
    );
    let orphan = store
        .create_requirement_area(new_area(ProjectId::new(), "ENT", 0))
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown project is Constraint, got {orphan:?}"
    );
    assert_eq!(
        store
            .requirement_areas(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![ids::AREA_ENT, ids::AREA_STO],
        "{CASE}: no refusal wrote a row"
    );

    let request = new_area(ids::PROJECT_VULKAN, "ENT", 1);
    let ent = store
        .create_requirement_area(request.clone())
        .await
        .expect(CASE);
    assert_eq!(
        (
            ent.id,
            ent.project_id,
            ent.code.as_str(),
            ent.title.as_str(),
            ent.description.as_str(),
            ent.position,
        ),
        (
            request.id,
            ids::PROJECT_VULKAN,
            "ENT",
            request.title.as_str(),
            "",
            1
        ),
        "{CASE}: ENT is free in vulkan-tutorials: a code is unique per project"
    );
    let api = store
        .create_requirement_area(new_area(ids::PROJECT_VULKAN, "API", 1))
        .await
        .expect(CASE);
    let first = store
        .create_requirement_area(new_area(ids::PROJECT_VULKAN, "ZZ", 0))
        .await
        .expect(CASE);
    assert_eq!(
        store
            .requirement_areas(ids::PROJECT_VULKAN)
            .await
            .expect(CASE),
        vec![first, api, ent],
        "{CASE}: position first, then code by bytes"
    );
}

/// ANA-9 §4.2's compare-and-set on `requirement.version` (plan D9): the edit lands at `v + 1`
/// with a revision naming the deciding item, and a spent token answers the head and the revision
/// it was taken from. The checks run NotFound, divergence, Constraint.
pub(super) async fn requirement_amend_is_cas_and_names_the_item<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_amend_is_cas_and_names_the_item";

    let before = requirement_row(CASE, store, ids::REQ_STO_1).await;
    assert_eq!(before.version, 1, "{CASE}: fixture precondition");
    let patch = body_patch("Postgres is the only source of truth.");
    let head = requirement_updated(
        CASE,
        store
            .amend_requirement(ids::REQ_STO_1, 1, patch.clone(), ids::HTUI_FEAT_3)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            head.version,
            head.body.as_str(),
            head.rationale.as_str(),
            head.priority,
            head.state,
            head.key.as_str(),
        ),
        (
            2,
            "Postgres is the only source of truth.",
            before.rationale.as_str(),
            before.priority,
            RequirementState::Active,
            "R-STO-1"
        ),
        "{CASE}: the patched column moved, the others did not, and the version went up by one"
    );
    assert_eq!(
        requirement_row(CASE, store, ids::REQ_STO_1).await,
        head,
        "{CASE}: the head reads back as it was returned"
    );
    let revisions = revisions_of(CASE, store, ids::REQ_STO_1).await;
    assert_eq!(
        revisions
            .iter()
            .map(|row| (
                row.version,
                row.body.as_str(),
                row.reason.as_str(),
                row.amended_by_item_id,
                row.author_id,
            ))
            .collect::<Vec<_>>(),
        vec![
            (1, before.body.as_str(), "created", None, ids::USER),
            (
                2,
                head.body.as_str(),
                patch.reason.as_str(),
                Some(ids::HTUI_FEAT_3),
                ids::USER
            ),
        ],
        "{CASE}: revision 2 names the deciding item and carries the patch's reason"
    );

    let spent = store
        .amend_requirement(ids::REQ_STO_1, 1, body_patch("Too late."), ids::HTUI_FEAT_3)
        .await
        .expect(CASE);
    assert_eq!(
        spent,
        RequirementUpdate::Diverged {
            head: head.clone(),
            ancestor: revisions[0].clone(),
        },
        "{CASE}: a spent token answers the head and the revision it was taken from"
    );

    let unknown = store
        .amend_requirement(RequirementId::new(), 1, body_patch("x"), ids::HTUI_FEAT_3)
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "requirement",
                ..
            })
        ),
        "{CASE}: an unknown requirement is NotFound, got {unknown:?}"
    );
    let orphan = store
        .amend_requirement(ids::REQ_STO_1, 2, body_patch("By nothing."), ItemId::new())
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: an amended_by that names no item is Constraint, got {orphan:?}"
    );
    assert_eq!(
        requirement_row(CASE, store, ids::REQ_STO_1).await,
        head,
        "{CASE}: the refused amend left the head at v2"
    );
    assert_eq!(
        revisions_of(CASE, store, ids::REQ_STO_1).await.len(),
        2,
        "{CASE}: and wrote no revision"
    );
}

/// Plan D10: a withdraw is an amend to `state = withdrawn`, recorded with the deciding item's
/// `withdraws` citation; afterwards the requirement takes no new `addresses` / `reserves`
/// citation, has none re-stamped by `reconfirm`, and is neither amended nor withdrawn again.
pub(super) async fn requirement_withdraw_refuses_new_addresses<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_withdraw_refuses_new_addresses";

    store
        .cite(
            ids::HTUI_FIX_1,
            ids::REQ_ENT_2,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    let head = requirement_updated(
        CASE,
        store
            .withdraw_requirement(
                ids::REQ_ENT_2,
                1,
                ids::HTUI_FEAT_3,
                ids::USER,
                Some(ids::BOX),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (head.state, head.version),
        (RequirementState::Withdrawn, 2),
        "{CASE}: the withdraw lands at v2"
    );
    let last = revisions_of(CASE, store, ids::REQ_ENT_2)
        .await
        .pop()
        .unwrap_or_else(|| panic!("{CASE}: the withdraw wrote a revision"));
    assert_eq!(
        (
            last.version,
            last.state,
            last.reason.as_str(),
            last.amended_by_item_id,
        ),
        (
            2,
            RequirementState::Withdrawn,
            "withdrawn",
            Some(ids::HTUI_FEAT_3)
        ),
        "{CASE}: revision 2 is the withdraw, naming the deciding item"
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_3).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_ENT_2, CitationKind::Withdraws, 2).await],
        "{CASE}: the deciding item cites the requirement as `withdraws`, at the new version"
    );

    let addresses = store
        .cite(
            ids::AGY_FEAT_1,
            ids::REQ_ENT_2,
            CitationKind::Addresses,
            None,
        )
        .await;
    assert!(
        matches!(&addresses, Err(StoreError::Constraint(sentence))
            if *sentence == withdrawn_requirement_cited("R-ENT-2", CitationKind::Addresses)),
        "{CASE}: a withdrawn requirement takes no new `addresses`, got {addresses:?}"
    );
    let revived = store
        .cite(
            ids::HTUI_FEAT_2,
            ids::REQ_ENT_2,
            CitationKind::Reserves,
            None,
        )
        .await;
    assert!(
        matches!(&revived, Err(StoreError::Constraint(sentence))
            if *sentence == withdrawn_requirement_cited("R-ENT-2", CitationKind::Reserves)),
        "{CASE}: nor does a tombstoned `reserves` come back, got {revived:?}"
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_2).await.expect(CASE),
        Vec::new(),
        "{CASE}: the refused revival left the tombstone alone"
    );

    let reconfirmed = store
        .reconfirm(ids::HTUI_FIX_1, ids::REQ_ENT_2, CitationKind::Addresses)
        .await;
    assert!(
        matches!(&reconfirmed, Err(StoreError::Constraint(sentence))
            if *sentence == withdrawn_requirement_cited("R-ENT-2", CitationKind::Addresses)),
        "{CASE}: nor has a live `addresses` from before the withdraw re-stamped, \
         got {reconfirmed:?}"
    );
    assert_eq!(
        store
            .item_requirements(ids::HTUI_FIX_1)
            .await
            .expect(CASE)
            .into_iter()
            .filter(|row| row.requirement.id == ids::REQ_ENT_2)
            .collect::<Vec<_>>(),
        vec![citation(CASE, store, ids::REQ_ENT_2, CitationKind::Addresses, 1).await],
        "{CASE}: the refused reconfirm left the citation at v1, suspect"
    );
    store
        .reconfirm(ids::HTUI_FEAT_3, ids::REQ_ENT_2, CitationKind::Withdraws)
        .await
        .unwrap_or_else(|error| {
            panic!("{CASE}: the deciding `withdraws` still reconfirms, got {error:?}")
        });

    let again = store
        .withdraw_requirement(
            ids::REQ_ENT_2,
            2,
            ids::HTUI_FEAT_3,
            ids::USER,
            Some(ids::BOX),
        )
        .await;
    assert!(
        matches!(&again, Err(StoreError::Constraint(sentence))
            if *sentence == requirement_withdrawn("R-ENT-2")),
        "{CASE}: a withdrawn requirement is not withdrawn again, got {again:?}"
    );
    let amended = store
        .amend_requirement(ids::REQ_ENT_2, 2, body_patch("Revived?"), ids::HTUI_FEAT_3)
        .await;
    assert!(
        matches!(&amended, Err(StoreError::Constraint(sentence))
            if *sentence == requirement_withdrawn("R-ENT-2")),
        "{CASE}: nor amended, got {amended:?}"
    );
    assert_eq!(
        requirement_row(CASE, store, ids::REQ_ENT_2).await,
        head,
        "{CASE}: both refusals left the head at v2"
    );
}

/// PRD D3: an amend records the deciding item's `amends` citation at the new version in the same
/// transaction, and a later amend by the same item revives and re-stamps that one row.
pub(super) async fn amend_records_the_deciding_citation<S: WriteStore>(store: &S) {
    const CASE: &str = "amend_records_the_deciding_citation";

    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_3).await.expect(CASE),
        Vec::new(),
        "{CASE}: fixture precondition, FEAT-3 cites nothing"
    );
    requirement_updated(
        CASE,
        store
            .amend_requirement(ids::REQ_STO_1, 1, body_patch("v2"), ids::HTUI_FEAT_3)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_3).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_STO_1, CitationKind::Amends, 2).await],
        "{CASE}: the amend wrote FEAT-3's `amends` citation at v2, not suspect"
    );

    store
        .uncite(ids::HTUI_FEAT_3, ids::REQ_STO_1, CitationKind::Amends)
        .await
        .expect(CASE);
    requirement_updated(
        CASE,
        store
            .amend_requirement(ids::REQ_STO_1, 2, body_patch("v3"), ids::HTUI_FEAT_3)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_3).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_STO_1, CitationKind::Amends, 3).await],
        "{CASE}: the second amend revived the tombstone at v3: one row, not two"
    );
}

/// Plan D11: a citation is suspect while the requirement is newer than its stamp, on both reads,
/// and `reconfirm` re-stamps it at the current version. A triple with no live row is `NotFound`
/// naming [`citation_key`].
pub(super) async fn a_newer_version_makes_a_citation_suspect_until_reconfirmed<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "a_newer_version_makes_a_citation_suspect_until_reconfirmed";

    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_1).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_STO_1, CitationKind::Addresses, 1).await],
        "{CASE}: fixture precondition, FEAT-1 addresses R-STO-1 at its current v1"
    );
    requirement_updated(
        CASE,
        store
            .amend_requirement(ids::REQ_STO_1, 1, body_patch("v2"), ids::HTUI_FEAT_3)
            .await
            .expect(CASE),
    );
    let suspect = citation(CASE, store, ids::REQ_STO_1, CitationKind::Addresses, 1).await;
    assert!(suspect.suspect, "{CASE}: v2 > stamp 1");
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_1).await.expect(CASE),
        vec![suspect],
        "{CASE}: the amend made FEAT-1's citation suspect"
    );
    assert_eq!(
        coverage_view(
            &store
                .requirement_coverage(ids::REQ_STO_1)
                .await
                .expect(CASE)
        ),
        vec![
            (ids::HTUI_FEAT_1, CitationKind::Addresses, 1, true),
            (ids::HTUI_FEAT_3, CitationKind::Amends, 2, false),
            (ids::HTUI_FIX_1, CitationKind::Addresses, 1, true),
        ],
        "{CASE}: coverage derives the same flag, in item key order"
    );

    let restamped = store
        .reconfirm(ids::HTUI_FEAT_1, ids::REQ_STO_1, CitationKind::Addresses)
        .await
        .expect(CASE);
    assert_eq!(
        (
            restamped.item_id,
            restamped.requirement_id,
            restamped.kind,
            restamped.requirement_version,
            restamped.deleted_at,
        ),
        (
            ids::HTUI_FEAT_1,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            2,
            None
        ),
        "{CASE}: reconfirm re-stamps the live row at the current version"
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_1).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_STO_1, CitationKind::Addresses, 2).await],
        "{CASE}: and the flag clears"
    );

    let absent = store
        .reconfirm(ids::HTUI_FEAT_1, ids::REQ_STO_1, CitationKind::Reserves)
        .await;
    assert!(
        is_missing_citation(
            &absent,
            ids::HTUI_FEAT_1,
            ids::REQ_STO_1,
            CitationKind::Reserves
        ),
        "{CASE}: a triple with no row is NotFound naming it, got {absent:?}"
    );
}

/// Plan D10: `uncite` tombstones, so the citation leaves both reads and a second `uncite` or a
/// `reconfirm` finds nothing live; `cite` upserts, reviving a tombstone at the current version
/// and overwriting `proposed_by_step_id`. `cite`'s refusals run item, requirement, step.
pub(super) async fn uncite_tombstones_and_cite_revives<S: WriteStore>(store: &S) {
    const CASE: &str = "uncite_tombstones_and_cite_revives";

    store
        .uncite(ids::HTUI_FIX_1, ids::REQ_STO_1, CitationKind::Addresses)
        .await
        .expect(CASE);
    assert_eq!(
        store.item_requirements(ids::HTUI_FIX_1).await.expect(CASE),
        Vec::new(),
        "{CASE}: the tombstone leaves the item's citations"
    );
    assert_eq!(
        coverage_view(
            &store
                .requirement_coverage(ids::REQ_STO_1)
                .await
                .expect(CASE)
        ),
        vec![(ids::HTUI_FEAT_1, CitationKind::Addresses, 1, false)],
        "{CASE}: and the requirement's coverage"
    );
    let twice = store
        .uncite(ids::HTUI_FIX_1, ids::REQ_STO_1, CitationKind::Addresses)
        .await;
    assert!(
        is_missing_citation(
            &twice,
            ids::HTUI_FIX_1,
            ids::REQ_STO_1,
            CitationKind::Addresses
        ),
        "{CASE}: a tombstone is not uncited again, got {twice:?}"
    );
    let reconfirmed = store
        .reconfirm(ids::HTUI_FIX_1, ids::REQ_STO_1, CitationKind::Addresses)
        .await;
    assert!(
        is_missing_citation(
            &reconfirmed,
            ids::HTUI_FIX_1,
            ids::REQ_STO_1,
            CitationKind::Addresses
        ),
        "{CASE}: nor reconfirmed, got {reconfirmed:?}"
    );

    // Moved on first, so the revival's stamp is visibly the current version and not the old one.
    requirement_updated(
        CASE,
        store
            .amend_requirement(ids::REQ_STO_1, 1, body_patch("v2"), ids::HTUI_FEAT_3)
            .await
            .expect(CASE),
    );
    let revived = store
        .cite(
            ids::HTUI_FIX_1,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    assert_eq!(
        (
            revived.requirement_version,
            revived.proposed_by_step_id,
            revived.deleted_at
        ),
        (2, None, None),
        "{CASE}: cite revives the tombstone at the current version"
    );
    assert_eq!(
        store.item_requirements(ids::HTUI_FIX_1).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_STO_1, CitationKind::Addresses, 2).await],
        "{CASE}: and it is live again, not suspect"
    );
    let restepped = store
        .cite(
            ids::HTUI_FIX_1,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            Some(ids::STEP_PRD),
        )
        .await
        .expect(CASE);
    assert_eq!(
        restepped.proposed_by_step_id,
        Some(ids::STEP_PRD),
        "{CASE}: a cite of a live row overwrites the proposing step"
    );
    assert_eq!(
        store
            .item_requirements(ids::HTUI_FIX_1)
            .await
            .expect(CASE)
            .iter()
            .map(|row| (row.kind, row.proposed_by_step_id))
            .collect::<Vec<_>>(),
        vec![(CitationKind::Addresses, Some(ids::STEP_PRD))],
        "{CASE}: still one row"
    );

    store
        .cite(
            ids::HTUI_FEAT_2,
            ids::REQ_ENT_2,
            CitationKind::Reserves,
            None,
        )
        .await
        .expect(CASE);
    assert_eq!(
        store.item_requirements(ids::HTUI_FEAT_2).await.expect(CASE),
        vec![citation(CASE, store, ids::REQ_ENT_2, CitationKind::Reserves, 1).await],
        "{CASE}: the fixture's tombstone revives too"
    );

    let both_unknown = store
        .cite(
            ItemId::new(),
            RequirementId::new(),
            CitationKind::Addresses,
            None,
        )
        .await;
    assert!(
        matches!(
            both_unknown,
            Err(StoreError::NotFound { entity: "item", .. })
        ),
        "{CASE}: an unknown item is NotFound first, got {both_unknown:?}"
    );
    let no_requirement = store
        .cite(
            ids::HTUI_FEAT_1,
            RequirementId::new(),
            CitationKind::Addresses,
            None,
        )
        .await;
    assert!(
        matches!(
            no_requirement,
            Err(StoreError::NotFound {
                entity: "requirement",
                ..
            })
        ),
        "{CASE}: an unknown requirement is NotFound, got {no_requirement:?}"
    );
    let no_step = store
        .cite(
            ids::HTUI_FEAT_1,
            ids::REQ_ENT_1,
            CitationKind::Addresses,
            Some(StepId::new()),
        )
        .await;
    assert!(
        matches!(no_step, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown step is Constraint, got {no_step:?}"
    );
}

/// ANA-11 §4.3: a requirement's coverage names each citing item with its status and, once it is
/// closed, its resolution, in item key order.
pub(super) async fn coverage_lists_citing_items_with_resolution<S: WriteStore>(store: &S) {
    const CASE: &str = "coverage_lists_citing_items_with_resolution";

    store
        .cite(
            ids::HTUI_ANA_2,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    store
        .close_out(
            ids::HTUI_ANA_2,
            Resolution::Withdrawn,
            None,
            new_document(ids::HTUI_ANA_2, "summary", None),
            &[],
        )
        .await
        .expect(CASE);

    let coverage = store
        .requirement_coverage(ids::REQ_STO_1)
        .await
        .expect(CASE);
    assert_eq!(
        coverage
            .iter()
            .map(|row| (
                row.item.id,
                row.item.key.as_str(),
                row.item.state(),
                row.resolution,
                row.kind,
                row.requirement_version,
                row.suspect,
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                ids::HTUI_ANA_2,
                "ANA-2",
                ItemState::Closed,
                Some(Resolution::Withdrawn),
                CitationKind::Addresses,
                1,
                false
            ),
            (
                ids::HTUI_FEAT_1,
                "FEAT-1",
                ItemState::Running,
                None,
                CitationKind::Addresses,
                1,
                false
            ),
            (
                ids::HTUI_FIX_1,
                "FIX-1",
                ItemState::Closed,
                Some(Resolution::Done),
                CitationKind::Addresses,
                1,
                false
            ),
        ],
        "{CASE}: every citing item, with the resolution close-out wrote"
    );
}

/// Plan D9: the spec header is a compare-and-set on its own `version`. `None` creates it, a spent
/// token answers the row as it is, and `Some(_)` with no header is `NotFound`.
pub(super) async fn spec_is_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "spec_is_cas";

    assert_eq!(
        store.requirement_spec(ids::PROJECT_AGY).await.expect(CASE),
        None,
        "{CASE}: fixture precondition, agy has no header"
    );
    let early = store
        .set_requirement_spec(ids::PROJECT_AGY, Some(1), ids::USER, "p".to_owned())
        .await;
    assert!(
        matches!(
            early,
            Err(StoreError::NotFound {
                entity: "requirement_spec",
                ..
            })
        ),
        "{CASE}: a token with no header to compare against is NotFound, got {early:?}"
    );

    let v1 = applied(
        CASE,
        store
            .set_requirement_spec(ids::PROJECT_AGY, None, ids::USER, "p".to_owned())
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v1.project_id, v1.owner_id, v1.preamble.as_str(), v1.version),
        (ids::PROJECT_AGY, ids::USER, "p", 1),
        "{CASE}: `None` creates the header at v1"
    );
    assert_eq!(
        stale(
            CASE,
            store
                .set_requirement_spec(ids::PROJECT_AGY, None, ids::USER, "again".to_owned())
                .await
                .expect(CASE),
        ),
        v1,
        "{CASE}: `None` against an existing header is Stale with the row as it is"
    );
    let v2 = applied(
        CASE,
        store
            .set_requirement_spec(ids::PROJECT_AGY, Some(1), ids::USER, "q".to_owned())
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v2.preamble.as_str(), v2.version),
        ("q", 2),
        "{CASE}: the token matched, so the header moved to v2"
    );
    assert_eq!(
        stale(
            CASE,
            store
                .set_requirement_spec(ids::PROJECT_AGY, Some(1), ids::USER, "r".to_owned())
                .await
                .expect(CASE),
        ),
        v2,
        "{CASE}: the spent token answers v2 as it is"
    );
    assert_eq!(
        store.requirement_spec(ids::PROJECT_AGY).await.expect(CASE),
        Some(v2),
        "{CASE}: the header reads back at v2"
    );

    let fixture = crate::fixtures::demo_data().requirement_specs;
    assert_eq!(
        stale(
            CASE,
            store
                .set_requirement_spec(ids::PROJECT_HTUI, None, ids::USER, "x".to_owned())
                .await
                .expect(CASE),
        ),
        fixture[0],
        "{CASE}: htui's fixture header answers a `None` token as it is"
    );

    let orphan = store
        .set_requirement_spec(ProjectId::new(), None, ids::USER, "x".to_owned())
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown project is Constraint, got {orphan:?}"
    );
    let no_owner = store
        .set_requirement_spec(ids::PROJECT_VULKAN, None, UserId::new(), "x".to_owned())
        .await;
    assert!(
        matches!(no_owner, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown owner is Constraint, got {no_owner:?}"
    );
    assert_eq!(
        store
            .requirement_spec(ids::PROJECT_VULKAN)
            .await
            .expect(CASE),
        None,
        "{CASE}: and wrote nothing"
    );
}
