//! MOD-40 M1 step fence and MOD-41 T1.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-40 milestone 1 (plan D1, blueprint B1-B7): the step fence. `append_events`,
// `set_step_usage` and `finish_step` write only while the step's run carries the fence's lease;
// a writer whose run another process took is answered `Fenced` and writes nothing.
// ------------------------------------------------------------------------------------------

/// MOD-40 D1: a fresh run claimed by `a` for [`LEASE`], with one step. The fence cases start
/// here; the run is `HTUI_ANA_2`'s, as the lease cases' are.
pub(super) async fn leased_step<S: WriteStore>(
    case: &str,
    store: &S,
    a: Uuid,
    at: DateTime<Utc>,
) -> (RunId, StepId) {
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(case)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, a, at, LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: A claims the run for five minutes"
    );
    let step = store
        .create_step(new_run_step(run, 0, 1, 0))
        .await
        .expect(case)
        .id;
    (run, step)
}

/// MOD-69: a run of `item` created and claimed by `owner` (the run `running`, the item reading
/// `running`). Blueprint H-6: a box runs at most two runs at once, so the waiting-list cases
/// park each run before claiming the next.
pub(super) async fn claimed<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    owner: Uuid,
    at: DateTime<Utc>,
) -> RunId {
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, item, Vec::new()))
        .await
        .expect(case)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: the claim is admitted (blueprint H-6: one running run at a time)"
    );
    run
}

/// MOD-69: a step of `run` at the `(position, attempt, fanout_index)` slot, moved
/// `pending -> running`.
pub(super) async fn running_step<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    (position, attempt, fanout): (i32, i32, i32),
    at: DateTime<Utc>,
) -> StepId {
    let step = store
        .create_step(new_run_step(run, position, attempt, fanout))
        .await
        .expect(case)
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect(case),
        "{case}: pending -> running is a sanctioned move"
    );
    step
}

/// MOD-69: a step of `run` at the slot, moved `pending -> running -> done`.
pub(super) async fn done_step<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    slot: (i32, i32, i32),
    at: DateTime<Utc>,
) -> StepId {
    let step = running_step(case, store, run, slot, at).await;
    assert!(
        store
            .transition_step(step, StepStatus::Running, StepStatus::Done, at)
            .await
            .expect(case),
        "{case}: running -> done is a sanctioned move"
    );
    step
}

/// MOD-69: a fresh open item of `htui` (no tags, so `claim_run` admits it).
pub(super) async fn minted<S: WriteStore>(case: &str, store: &S, title: &str) -> ItemId {
    store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title))
        .await
        .expect(case)
        .id
}

/// MOD-69: parks `run` without a step (`park_selection`'s and `escalate`'s run move). MOD-144:
/// `to = None` parks only the run (the item reads `needs you`); `Some(to)` also moves the item
/// `open -> to` (`escalate`'s `open -> blocked`).
pub(super) async fn parked_run<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    item: ItemId,
    to: Option<Status>,
    at: DateTime<Utc>,
) {
    assert!(
        store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(case),
        "{case}: the run parks"
    );
    if let Some(to) = to {
        assert!(
            store.transition(item, Status::Open, to).await.expect(case),
            "{case}: the item moves open -> {to}"
        );
    }
}

/// MOD-69: `(item, item status, [(run, run status, [(step, step status)])])`, what a
/// waiting-list case compares, since the rows' timestamps are the stores'.
pub(super) type CandidateShape = Vec<(
    ItemId,
    Status,
    Vec<(RunId, RunStatus, Vec<(StepId, StepStatus)>)>,
)>;

/// MOD-69: the shape of [`ReadStore::waiting_candidates`]' answer, order kept.
pub(super) fn shape_of(rows: &[WaitingCandidate]) -> CandidateShape {
    rows.iter()
        .map(|row| {
            let runs = row
                .runs
                .iter()
                .map(|(run, steps)| {
                    let steps = steps.iter().map(|step| (step.id, step.status)).collect();
                    (run.id, run.status, steps)
                })
                .collect();
            (row.item.id, row.item.status, runs)
        })
        .collect()
}

/// B takes the run's lapsed lease, as a sweep's `adopt_runs` does to a suspended holder. A's
/// lapse is a zero-TTL refresh (MOD-40 plan D10).
pub(super) async fn taken_by<S: WriteStore>(case: &str, store: &S, run: RunId, a: Uuid, b: Uuid) {
    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(case),
        "{case}: A's lease lapses, as a suspended holder's does"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, b, TimeDelta::minutes(14))
            .await
            .expect(case),
        "{case}: B takes A's lapsed lease"
    );
}

/// The step's log, empty when nothing is cached (`step_events` answers `None` then).
pub(super) async fn log_of<S: ReadStore>(case: &str, store: &S, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect(case)
        .unwrap_or_default()
}

/// The three fenced writes under `fence` each answer `Fenced { step }`: an append at `seq`, a
/// usage write, a settle at `at`.
pub(super) async fn assert_fenced<S: WriteStore>(
    case: &str,
    store: &S,
    fence: StepFence,
    step: StepId,
    seq: i32,
    at: DateTime<Utc>,
) {
    let append = store.append_events(fence, &[chat_event(step, seq)]).await;
    assert!(
        matches!(append, Err(StoreError::Fenced { step: s }) if s == step),
        "{case}: an append under {fence:?} is fenced, got {append:?}"
    );
    let usage = store
        .set_step_usage(
            fence,
            step,
            json!({ "input_tokens": 99 }),
            Some("stale".to_owned()),
        )
        .await;
    assert!(
        matches!(usage, Err(StoreError::Fenced { step: s }) if s == step),
        "{case}: a usage write under {fence:?} is fenced, got {usage:?}"
    );
    let settle = store
        .finish_step(
            fence,
            step,
            StepOutcome {
                exit_code: Some(1),
                finished_at: at,
                ..StepOutcome::default()
            },
        )
        .await;
    assert!(
        matches!(settle, Err(StoreError::Fenced { step: s }) if s == step),
        "{case}: a settle under {fence:?} is fenced, got {settle:?}"
    );
}

/// MOD-40 plan D1 (ANA-16 C1): once B has taken A's lapsed lease, every step write A makes under
/// its old lease is `Fenced` and writes nothing, a replay of rows already stored included
/// (blueprint B7).
pub(super) async fn a_stale_owner_writes_nothing_to_the_step<S: WriteStore>(store: &S) {
    const CASE: &str = "a_stale_owner_writes_nothing_to_the_step";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let rows: Vec<SessionEvent> = (0..2).map(|seq| chat_event(step, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Lease(a), &rows)
            .await
            .expect(CASE),
        2,
        "{CASE}: A writes its step while it holds the lease"
    );
    store
        .set_step_usage(
            StepFence::Lease(a),
            step,
            json!({ "input_tokens": 1 }),
            Some("d0".to_owned()),
        )
        .await
        .expect(CASE);
    taken_by(CASE, store, run, a, b).await;
    let row = step_row(CASE, store, run, step).await;
    let log = log_of(CASE, store, step).await;

    assert_fenced(
        CASE,
        store,
        StepFence::Lease(a),
        step,
        2,
        at + TimeDelta::minutes(7),
    )
    .await;
    let replay = store.append_events(StepFence::Lease(a), &rows).await;
    assert!(
        matches!(replay, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's replay of stored rows is fenced too, never Ok(0) (blueprint B7), got {replay:?}"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        row,
        "{CASE}: the refused writes left the settle and usage columns alone"
    );
    assert_eq!(
        log_of(CASE, store, step).await,
        log,
        "{CASE}: the refused writes appended nothing"
    );
    assert_eq!(log.len(), 2, "{CASE}: A's two rows stand");
}

/// MOD-40 plan D1: the process that took the lease writes the step under its own.
pub(super) async fn the_new_owner_writes_the_step<S: WriteStore>(store: &S) {
    const CASE: &str = "the_new_owner_writes_the_step";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let rows: Vec<SessionEvent> = (0..2).map(|seq| chat_event(step, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Lease(a), &rows)
            .await
            .expect(CASE),
        2,
        "{CASE}: A writes its step while it holds the lease"
    );
    taken_by(CASE, store, run, a, b).await;

    let more: Vec<SessionEvent> = (2..4).map(|seq| chat_event(step, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Lease(b), &more)
            .await
            .expect(CASE),
        2,
        "{CASE}: B appends under its lease"
    );
    store
        .set_step_usage(
            StepFence::Lease(b),
            step,
            json!({ "input_tokens": 5 }),
            None,
        )
        .await
        .expect(CASE);
    store
        .finish_step(
            StepFence::Lease(b),
            step,
            StepOutcome {
                exit_code: Some(0),
                finished_at: at + TimeDelta::minutes(7),
                ..StepOutcome::default()
            },
        )
        .await
        .expect(CASE);

    let row = step_row(CASE, store, run, step).await;
    assert_eq!(
        (row.exit_code, row.finished_at, row.usage),
        (
            Some(0),
            Some(at + TimeDelta::minutes(7)),
            Some(json!({ "input_tokens": 5 }))
        ),
        "{CASE}: B's usage and settle landed"
    );
    assert_eq!(
        log_of(CASE, store, step)
            .await
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<i32>>(),
        (0..4).collect::<Vec<i32>>(),
        "{CASE}: A's rows and B's, in order"
    );
}

/// MOD-40 plan D1: a chat run holds no lease, so `Unleased` writes its step, and a fence naming
/// any owner is refused there.
pub(super) async fn an_unleased_fence_writes_a_chat_step<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unleased_fence_writes_a_chat_step";
    let at = seam_clock();
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    let rows: Vec<SessionEvent> = (0..3).map(|seq| chat_event(chat.step_id, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &rows)
            .await
            .expect(CASE),
        3,
        "{CASE}: a chat's rows land unleased"
    );
    store
        .set_step_usage(
            StepFence::Unleased,
            chat.step_id,
            json!({ "input_tokens": 3 }),
            Some("c0".to_owned()),
        )
        .await
        .expect(CASE);
    store
        .finish_step(
            StepFence::Unleased,
            chat.step_id,
            StepOutcome {
                exit_code: Some(0),
                finished_at: at,
                ..StepOutcome::default()
            },
        )
        .await
        .expect(CASE);
    let row = step_row(CASE, store, chat.run_id, chat.step_id).await;
    let log = log_of(CASE, store, chat.step_id).await;

    assert_fenced(
        CASE,
        store,
        StepFence::Lease(Uuid::now_v7()),
        chat.step_id,
        3,
        at + TimeDelta::minutes(1),
    )
    .await;
    assert_eq!(
        step_row(CASE, store, chat.run_id, chat.step_id).await,
        row,
        "{CASE}: the refused writes left the chat step alone"
    );
    assert_eq!(
        log_of(CASE, store, chat.step_id).await,
        log,
        "{CASE}: the refused append wrote nothing"
    );
}

/// MOD-40 plan D1, plan R-1: `Unleased` is refused on a run whose lease names an owner; once the
/// owner gives the lease back (a park, plan D139) the step is a chat's to continue, and the old
/// owner's fence is refused instead.
pub(super) async fn an_unleased_fence_is_refused_on_a_leased_run<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unleased_fence_is_refused_on_a_leased_run";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;

    assert_fenced(
        CASE,
        store,
        StepFence::Unleased,
        step,
        0,
        at + TimeDelta::minutes(1),
    )
    .await;
    assert!(
        log_of(CASE, store, step).await.is_empty(),
        "{CASE}: the refused append wrote nothing"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await.finished_at,
        None,
        "{CASE}: the refused settle wrote nothing"
    );

    assert!(
        store.release_lease(run, a).await.expect(CASE),
        "{CASE}: A gives its lease back, as a park does"
    );
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &[chat_event(step, 0)])
            .await
            .expect(CASE),
        1,
        "{CASE}: a released run's step takes an unleased row"
    );
    assert_fenced(
        CASE,
        store,
        StepFence::Lease(a),
        step,
        1,
        at + TimeDelta::minutes(2),
    )
    .await;
}

/// MOD-40 plan D1, D3: under the right fence a replay is `Ok(0)` and a partial replay counts only
/// its new rows; the same replay under the wrong fence is `Fenced` (blueprint B7).
pub(super) async fn a_replayed_batch_under_the_right_fence_is_ok_zero<S: WriteStore>(store: &S) {
    const CASE: &str = "a_replayed_batch_under_the_right_fence_is_ok_zero";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (_, step) = leased_step(CASE, store, a, at).await;
    let rows: Vec<SessionEvent> = (0..3).map(|seq| chat_event(step, seq)).collect();

    assert_eq!(
        store
            .append_events(StepFence::Lease(a), &rows)
            .await
            .expect(CASE),
        3,
        "{CASE}: three new rows"
    );
    assert_eq!(
        store
            .append_events(StepFence::Lease(a), &rows)
            .await
            .expect(CASE),
        0,
        "{CASE}: a whole replay under the right fence lands nothing and is not an error"
    );
    let wider: Vec<SessionEvent> = (0..4).map(|seq| chat_event(step, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Lease(a), &wider)
            .await
            .expect(CASE),
        1,
        "{CASE}: a replay with one new row counts the one"
    );
    assert_eq!(
        log_of(CASE, store, step)
            .await
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<i32>>(),
        (0..4).collect::<Vec<i32>>(),
        "{CASE}: seq 0..4, no duplicate"
    );

    let wrong = store.append_events(StepFence::Unleased, &rows).await;
    assert!(
        matches!(wrong, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: the same replay under the wrong fence is fenced (blueprint B7), got {wrong:?}"
    );
}

/// MOD-40 blueprint B6: a step that does not exist keeps today's answer under any fence —
/// `Constraint` for the append, `NotFound` for the two updates — and a batch naming one refuses
/// whole with `Constraint`, ahead of the fence, even when its other step is fenced.
pub(super) async fn a_missing_step_keeps_its_old_error_not_fenced<S: WriteStore>(store: &S) {
    const CASE: &str = "a_missing_step_keeps_its_old_error_not_fenced";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let orphan = StepId::new();
    let (run, step) = leased_step(CASE, store, a, at).await;
    taken_by(CASE, store, run, a, b).await;

    for fence in [StepFence::Unleased, StepFence::Lease(Uuid::now_v7())] {
        let append = store.append_events(fence, &[chat_event(orphan, 0)]).await;
        assert!(
            matches!(append, Err(StoreError::Constraint(_))),
            "{CASE}: an append on a missing step under {fence:?} is Constraint, got {append:?}"
        );
        let usage = store.set_step_usage(fence, orphan, json!({}), None).await;
        assert!(
            matches!(
                usage,
                Err(StoreError::NotFound {
                    entity: "run_step",
                    ..
                })
            ),
            "{CASE}: a usage write on a missing step under {fence:?} is NotFound, got {usage:?}"
        );
        let settle = store
            .finish_step(fence, orphan, StepOutcome::default())
            .await;
        assert!(
            matches!(
                settle,
                Err(StoreError::NotFound {
                    entity: "run_step",
                    ..
                })
            ),
            "{CASE}: a settle on a missing step under {fence:?} is NotFound, got {settle:?}"
        );
    }

    let mixed = store
        .append_events(
            StepFence::Lease(a),
            &[chat_event(step, 0), chat_event(orphan, 0)],
        )
        .await;
    assert!(
        matches!(mixed, Err(StoreError::Constraint(_))),
        "{CASE}: a batch naming a missing step and a fenced one is Constraint (B6), got {mixed:?}"
    );
    assert!(
        log_of(CASE, store, step).await.is_empty(),
        "{CASE}: the refused batch wrote none of its rows"
    );
}

/// MOD-40 D4: `AGENT_CLAUDE`'s probed `agent_box` row on the fixture box, with no quota yet, as
/// `set_agent_box_quota_updates_two_columns_or_not_found` plants it.
pub(super) async fn quota_row<S: WriteStore>(case: &str, store: &S, t0: DateTime<Utc>) {
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("/usr/bin/claude".to_owned()),
            probed_at: Some(t0),
            quota: None,
            quota_at: None,
            updated_at: t0,
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .unwrap_or_else(|err| panic!("{case}: the probed row must land: {err:?}"));
}

/// One quota latch on `AGENT_CLAUDE`'s fixture-box row: whether it was written, or a panic naming
/// the case and the error.
pub(super) async fn latch<S: WriteStore>(
    case: &str,
    store: &S,
    quota: Value,
    at: DateTime<Utc>,
) -> bool {
    store
        .set_agent_box_quota(ids::AGENT_CLAUDE, ids::BOX, quota, at)
        .await
        .unwrap_or_else(|err| panic!("{case}: the latch at {at} finds its row: {err:?}"))
}

/// MOD-40 plan D4: newest `quota_at` wins. A latch older than the stored one is `Ok(false)` and
/// writes nothing — not `NotFound`, and not an overwrite — while a newer one still lands.
///
/// That the refused latch left the stored pair **byte for byte** is asserted where the row can be
/// read back (`mem.rs::an_older_quota_leaves_the_stored_pair_alone` and
/// `pg_criteria.rs::an_older_quota_leaves_the_row_byte_identical`); here the order itself shows
/// it: had the older latch landed, the one between it and the stored instant would land too.
pub(super) async fn an_older_quota_is_a_no_op<S: WriteStore>(store: &S) {
    const CASE: &str = "an_older_quota_is_a_no_op";
    let t0 = seam_clock();
    quota_row(CASE, store, t0).await;
    let (t1, t2) = (t0 + TimeDelta::minutes(1), t0 + TimeDelta::minutes(2));
    let mid = t0 + TimeDelta::seconds(90);

    assert!(
        latch(CASE, store, json!({ "v": 2 }), t2).await,
        "{CASE}: the first latch lands on a row with no quota"
    );
    assert!(
        !latch(CASE, store, json!({ "v": 1 }), t1).await,
        "{CASE}: an older quota is a no-op, not NotFound"
    );
    assert!(
        !latch(CASE, store, json!({ "v": 15 }), mid).await,
        "{CASE}: t2 is still the stored instant: had t1 overwritten it, t1.5 would have landed"
    );
    assert!(
        latch(CASE, store, json!({ "v": 3 }), t0 + TimeDelta::minutes(3)).await,
        "{CASE}: a newer one still lands"
    );
}

/// MOD-40 plan D4: the guard is `<=`, so a latch of the stored instant rewrites the document —
/// how one session refreshes its spend under an unchanged `observed_at` — and does so
/// idempotently, while one microsecond older is older.
pub(super) async fn an_equal_quota_at_rewrites_idempotently<S: WriteStore>(store: &S) {
    const CASE: &str = "an_equal_quota_at_rewrites_idempotently";
    let t0 = seam_clock();
    quota_row(CASE, store, t0).await;
    let t = t0 + TimeDelta::minutes(1);

    assert!(
        latch(CASE, store, json!({ "v": 1 }), t).await,
        "{CASE}: the first latch lands"
    );
    assert!(
        latch(CASE, store, json!({ "v": 2 }), t).await,
        "{CASE}: `<=`: the same instant rewrites, which is how one session refreshes its spend"
    );
    assert!(
        latch(CASE, store, json!({ "v": 2 }), t).await,
        "{CASE}: the same latch again is written again, idempotently"
    );
    assert!(
        !latch(
            CASE,
            store,
            json!({ "v": 0 }),
            t - TimeDelta::microseconds(1)
        )
        .await,
        "{CASE}: one microsecond older is older"
    );
}

/// MOD-40 plan D4: a key with no `agent_box` row is `NotFound`, however old the latch — absence
/// is never mistaken for "a newer quota is stored" — and a row with a `NULL` `quota_at` accepts
/// any instant at all.
pub(super) async fn a_missing_agent_box_is_not_found<S: WriteStore>(store: &S) {
    const CASE: &str = "a_missing_agent_box_is_not_found";
    let t0 = seam_clock();
    let ancient = t0 - TimeDelta::days(3650);

    for (agent_id, box_id) in [
        (AgentId::new(), ids::BOX),
        (ids::AGENT_CLAUDE, BoxId::new()),
        (ids::AGENT_CLAUDE, ids::BOX),
    ] {
        let missing = store
            .set_agent_box_quota(agent_id, box_id, json!({ "v": 0 }), ancient)
            .await;
        match missing {
            Err(StoreError::NotFound {
                entity: "agent_box",
                id,
            }) => assert_eq!(
                id,
                format!("{agent_id}/{box_id}"),
                "{CASE}: the refusal names the key"
            ),
            other => panic!(
                "{CASE}: absence is never mistaken for an older quota; {agent_id}/{box_id} is \
                 NotFound on agent_box, got {other:?}"
            ),
        }
    }

    quota_row(CASE, store, t0).await;
    assert!(
        latch(CASE, store, json!({ "v": 0 }), ancient).await,
        "{CASE}: a `NULL` quota_at accepts anything, however old"
    );
}

/// MOD-40 D5: `test_agent` stamped at `at`, a microsecond instant, so the row a store answers is
/// the row given, on every store.
pub(super) fn stamped_agent(id: AgentId, name: &str, model: &str, at: DateTime<Utc>) -> Agent {
    Agent {
        created_at: at,
        updated_at: at,
        ..test_agent(id, name, model)
    }
}

/// MOD-40 plan D5: `upsert_agent(_, None)` is a create. It stores the row as given, stamps
/// included, and on an id that is already stored — one it created, or a fixture agent — it is
/// `Stale` with the stored row and writes nothing, even when the name is also held (the id is
/// decided before the name, blueprint P-7).
pub(super) async fn upsert_agent_with_none_inserts_and_is_stale_when_present<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "upsert_agent_with_none_inserts_and_is_stale_when_present";
    let at = seam_clock();
    let a = stamped_agent(AgentId::new(), "m40-none", "small", at);

    let stored = applied(
        CASE,
        store
            .upsert_agent(&a, None)
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the create lands: {err:?}")),
    );
    assert_eq!(
        stored, a,
        "{CASE}: the insert stores the row as given, both stamps included"
    );

    let again = store
        .upsert_agent(
            &Agent {
                models: vec!["large".to_owned()],
                default_model: Some("large".to_owned()),
                ..a.clone()
            },
            None,
        )
        .await
        .unwrap_or_else(|err| panic!("{CASE}: a second create is an outcome: {err:?}"));
    assert_eq!(
        stale(CASE, again),
        a,
        "{CASE}: a create on a stored id is Stale with the stored row and writes nothing"
    );

    let held = store
        .upsert_agent(
            &Agent {
                name: "claude".to_owned(),
                ..a.clone()
            },
            None,
        )
        .await;
    assert!(
        matches!(held, Ok(CasOutcome::Stale(_))),
        "{CASE}: the id is decided before the name: a create on a stored id under a held name \
         is Stale, not Constraint, got {held:?}"
    );

    let seed = store
        .upsert_agent(
            &Agent {
                id: ids::AGENT_CLAUDE,
                name: "m40-seed".to_owned(),
                ..a.clone()
            },
            None,
        )
        .await
        .unwrap_or_else(|err| panic!("{CASE}: a create over a fixture id is an outcome: {err:?}"));
    let seed = stale(CASE, seed);
    assert_eq!(
        (seed.id, seed.name.as_str()),
        (ids::AGENT_CLAUDE, "claude"),
        "{CASE}: a fixture agent is present too: every edit of one passes its token"
    );

    applied(
        CASE,
        store
            .upsert_agent(&a, Some(a.updated_at))
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the edit with the stored token: {err:?}")),
    );
}

/// MOD-40 plan D5: an edit whose token another write has spent is `Stale` with the row as it is
/// now and writes nothing — also when it would take a held name — while the write that spent it
/// moved `updated_at` and kept `created_at`.
pub(super) async fn upsert_agent_with_a_spent_token_is_stale_and_writes_nothing<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "upsert_agent_with_a_spent_token_is_stale_and_writes_nothing";
    let at = seam_clock();
    let r0 = applied(
        CASE,
        store
            .upsert_agent(
                &stamped_agent(AgentId::new(), "m40-spent", "small", at),
                None,
            )
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the create lands: {err:?}")),
    );
    let r1 = applied(
        CASE,
        store
            .upsert_agent(
                &Agent {
                    models: vec!["large".to_owned()],
                    ..r0.clone()
                },
                Some(r0.updated_at),
            )
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the first edit lands: {err:?}")),
    );
    // `!=`, not `>`: on Postgres the two stamps come from two clocks, the caller's and the
    // trigger's.
    assert_ne!(
        r1.updated_at, r0.updated_at,
        "{CASE}: the edit spent the token"
    );
    assert_eq!(
        r1.created_at, r0.created_at,
        "{CASE}: an edit never rewrites created_at"
    );

    let late = store
        .upsert_agent(
            &Agent {
                models: vec!["largest".to_owned()],
                ..r0.clone()
            },
            Some(r0.updated_at),
        )
        .await
        .unwrap_or_else(|err| panic!("{CASE}: a stale edit is an outcome: {err:?}"));
    assert_eq!(
        stale(CASE, late),
        r1,
        "{CASE}: Stale carries the row as it is now"
    );

    let late_rename = store
        .upsert_agent(
            &Agent {
                name: "claude".to_owned(),
                ..r0.clone()
            },
            Some(r0.updated_at),
        )
        .await;
    assert!(
        matches!(late_rename, Ok(CasOutcome::Stale(_))),
        "{CASE}: a spent token under a held name is Stale, not Constraint (P-7), got \
         {late_rename:?}"
    );

    let current = applied(
        CASE,
        store
            .upsert_agent(&r1, Some(r1.updated_at))
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the current token applies: {err:?}")),
    );
    assert_eq!(
        current.models,
        ["large"],
        "{CASE}: the stale writes wrote nothing: r1's token was still current"
    );
}

/// MOD-40 plan D5: an edit under the current token writes every column but the two stamps —
/// `created_at` stays the insert's and `updated_at` is the store's, never the caller's. The same
/// token under a held name is the name's `Constraint` and writes nothing, and a token for an id
/// no row has is `NotFound`.
pub(super) async fn upsert_agent_with_the_current_token_applies<S: WriteStore>(store: &S) {
    const CASE: &str = "upsert_agent_with_the_current_token_applies";
    let at = seam_clock();
    let r0 = applied(
        CASE,
        store
            .upsert_agent(
                &stamped_agent(AgentId::new(), "m40-apply", "small", at),
                None,
            )
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the create lands: {err:?}")),
    );
    let far = at + TimeDelta::days(3650);
    let edited = Agent {
        name: "m40-renamed".to_owned(),
        transport: Transport::Acp,
        launch: json!({ "command": "renamed", "args": ["--acp"], "env": {} }),
        models: vec!["small".to_owned(), "large".to_owned()],
        default_model: Some("large".to_owned()),
        billing: Billing::Subscription,
        enabled: false,
        settings: json!({ "acp": {} }),
        created_at: far,
        updated_at: far,
        ..r0.clone()
    };

    let r1 = applied(
        CASE,
        store
            .upsert_agent(&edited, Some(r0.updated_at))
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the edit lands: {err:?}")),
    );
    assert_eq!(
        r1,
        Agent {
            created_at: r0.created_at,
            updated_at: r1.updated_at,
            ..edited.clone()
        },
        "{CASE}: every column but the stamps took the edit"
    );
    assert_ne!(
        r1.updated_at, far,
        "{CASE}: updated_at is the store's, never the caller's"
    );

    let taken = store
        .upsert_agent(
            &Agent {
                name: "claude".to_owned(),
                ..r1.clone()
            },
            Some(r1.updated_at),
        )
        .await;
    assert!(
        matches!(taken, Err(StoreError::Constraint(_))),
        "{CASE}: a current token under a held name is the name's refusal, got {taken:?}"
    );
    applied(
        CASE,
        store
            .upsert_agent(&r1, Some(r1.updated_at))
            .await
            .unwrap_or_else(|err| panic!("{CASE}: the refused rename wrote nothing: {err:?}")),
    );

    let ghost = store
        .upsert_agent(
            &stamped_agent(AgentId::new(), "m40-ghost", "small", at),
            Some(at),
        )
        .await;
    assert!(
        matches!(
            ghost,
            Err(StoreError::NotFound {
                entity: "agent",
                ..
            })
        ),
        "{CASE}: a token for an id no row has is NotFound, got {ghost:?}"
    );
}

/// MOD-40 blueprint B27: a lease TTL below zero or past [`MAX_LEASE_TTL`] is `Constraint` from
/// every method that takes one, checked before any row is read (an unknown run is the same
/// refusal, not `NotFound`), and writes nothing. Both bounds are accepted.
pub(super) async fn a_lease_ttl_out_of_range_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "a_lease_ttl_out_of_range_is_refused";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let out_of_range = [
        TimeDelta::microseconds(-1),
        MAX_LEASE_TTL + TimeDelta::microseconds(1),
    ];
    let refused = |answer: Result<(), StoreError>, what: &str| {
        assert!(
            matches!(answer, Err(StoreError::Constraint(_))),
            "{CASE}: {what} is Constraint, got {answer:?}"
        );
    };
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let queued = run_row(CASE, store, run).await;
    for ttl in out_of_range {
        refused(
            store
                .claim_run(run, ids::BOX, owner, at, ttl)
                .await
                .map(|_| ()),
            "a claim",
        );
        refused(
            store
                .claim_run(RunId::new(), ids::BOX, owner, at, ttl)
                .await
                .map(|_| ()),
            "a claim of an unknown run",
        );
    }
    assert_eq!(
        run_row(CASE, store, run).await,
        queued,
        "{CASE}: a refused claim writes nothing"
    );

    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, MAX_LEASE_TTL)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the longest TTL is admitted"
    );
    let claimed = run_row(CASE, store, run).await;
    assert_leased_for(CASE, &claimed, MAX_LEASE_TTL, "the longest lease");
    for ttl in out_of_range {
        refused(
            store.refresh_lease(run, owner, ttl).await.map(|_| ()),
            "a refresh",
        );
        refused(
            store
                .refresh_lease(RunId::new(), owner, ttl)
                .await
                .map(|_| ()),
            "a refresh of an unknown run",
        );
        refused(
            store
                .take_lease(run, ids::BOX, owner, ttl)
                .await
                .map(|_| ()),
            "a take",
        );
        refused(
            store
                .adopt_runs(ids::BOX, Uuid::now_v7(), ttl)
                .await
                .map(|_| ()),
            "a sweep",
        );
    }
    assert_eq!(
        run_row(CASE, store, run).await,
        claimed,
        "{CASE}: the refusals wrote nothing"
    );
    assert!(
        store
            .refresh_lease(run, owner, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: a zero TTL is accepted"
    );
    assert_leased_for(
        CASE,
        &run_row(CASE, store, run).await,
        TimeDelta::zero(),
        "a zero lease",
    );
}

// ------------------------------------------------------------------------------------------
// MOD-41 T1 (plan D1, blueprint §3.6): the fence completed. `set_step_prompt`,
// `upsert_step_tree` and `record_commits` write only while the step's run carries the fence's
// lease, and answer a missing step `NotFound` before they answer `Fenced`.
// ------------------------------------------------------------------------------------------

/// MOD-41 plan D1: one tree row and one commit row for `step` in `repo`, both tagged with
/// `label` so two writers' rows are told apart when they are read back.
pub(super) fn step_rows(step: StepId, repo: RepoId, label: &str) -> (RunStepTree, RunStepCommit) {
    (
        RunStepTree {
            run_step_id: step,
            repo_id: repo,
            mode: Isolation::Worktree,
            path: format!("/srv/trees/{label}/core"),
            base_ref: "main".to_owned(),
            dirty: false,
            files_changed: None,
        },
        RunStepCommit {
            run_step_id: step,
            repo_id: repo,
            before_hash: format!("{label}:before"),
            after_hash: Some(format!("{label}:after")),
        },
    )
}

/// MOD-41 plan D1: what the three fenced writes can change on `step`: the step row
/// (`prompt_digest`, `trim_record`, `isolation_path` and its stamp), its trees and its commits.
pub(super) async fn step_writes<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    step: StepId,
) -> (RunStep, Vec<RunStepTree>, Vec<RunStepCommit>) {
    (
        step_row(case, store, run, step).await,
        store.step_trees(step).await.expect(case),
        store.step_commits(step).await.expect(case),
    )
}

/// MOD-41 plan D1: `set_step_prompt`, `upsert_step_tree` and `record_commits` under `fence`, each
/// with `label`'s values, answered in that order.
pub(super) async fn prompt_tree_commits<S: WriteStore>(
    store: &S,
    fence: StepFence,
    step: StepId,
    repo: RepoId,
    label: &str,
) -> [Result<(), StoreError>; 3] {
    let (tree, commit) = step_rows(step, repo, label);
    [
        store
            .set_step_prompt(fence, step, label, &json!({ "v": 1, "by": label }))
            .await,
        store.upsert_step_tree(fence, step, &[tree]).await,
        store.record_commits(fence, step, &[commit]).await,
    ]
}

/// MOD-41 plan D1: each of the three writes answered `Fenced { step }`.
pub(super) fn assert_all_fenced(
    case: &str,
    what: &str,
    step: StepId,
    answers: [Result<(), StoreError>; 3],
) {
    for (write, answer) in ["the prompt", "the tree", "the commit"].iter().zip(answers) {
        assert!(
            matches!(answer, Err(StoreError::Fenced { step: s }) if s == step),
            "{case}: {write} write under {what} is fenced, got {answer:?}"
        );
    }
}

/// MOD-41 plan D1 (ANA-16 C1): A writes its step while it holds the lease, gives the lease back,
/// and B adopts the run. Every prompt, tree and commit write A makes under its old lease is then
/// `Fenced`, and the digest, trim record, `isolation_path`, trees and commits A wrote stand.
pub(super) async fn a_stale_owner_writes_no_prompt_tree_or_commits<S: WriteStore>(store: &S) {
    const CASE: &str = "a_stale_owner_writes_no_prompt_tree_or_commits";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    for answer in prompt_tree_commits(store, StepFence::Lease(a), step, repo, "a").await {
        answer.unwrap_or_else(|err| panic!("{CASE}: A writes while it holds the lease: {err:?}"));
    }
    assert!(
        store.release_lease(run, a).await.expect(CASE),
        "{CASE}: A gives its lease back"
    );
    let adopted = store.adopt_runs(ids::BOX, b, LEASE).await.expect(CASE);
    assert!(
        adopted.iter().any(|row| row.id == run),
        "{CASE}: B adopts the released run"
    );
    let before = step_writes(CASE, store, run, step).await;

    let stale = prompt_tree_commits(store, StepFence::Lease(a), step, repo, "stale").await;
    assert_all_fenced(CASE, "A's old lease", step, stale);
    assert_eq!(
        step_writes(CASE, store, run, step).await,
        before,
        "{CASE}: the refused writes left the digest, trim record, isolation path, trees and \
         commits alone"
    );
    assert_eq!(
        before.0.prompt_digest.as_deref(),
        Some("a"),
        "{CASE}: A's digest stands"
    );
    assert_eq!(
        before.0.isolation_path.as_deref(),
        Some("/srv/trees/a/core"),
        "{CASE}: A's tree stands"
    );
}

/// MOD-41 plan D1: the process that adopted the run writes the step's prompt, tree and commits
/// under its own lease, and each reads back as written.
pub(super) async fn the_new_owner_writes_prompt_tree_and_commits<S: WriteStore>(store: &S) {
    const CASE: &str = "the_new_owner_writes_prompt_tree_and_commits";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    assert!(
        store.release_lease(run, a).await.expect(CASE),
        "{CASE}: A gives its lease back"
    );
    let adopted = store.adopt_runs(ids::BOX, b, LEASE).await.expect(CASE);
    assert!(
        adopted.iter().any(|row| row.id == run),
        "{CASE}: B adopts the released run"
    );

    for answer in prompt_tree_commits(store, StepFence::Lease(b), step, repo, "b").await {
        answer.unwrap_or_else(|err| panic!("{CASE}: B writes under its own lease: {err:?}"));
    }
    let (row, trees, commits) = step_writes(CASE, store, run, step).await;
    let (tree, commit) = step_rows(step, repo, "b");
    assert_eq!(
        (
            row.prompt_digest.as_deref(),
            row.trim_record,
            row.isolation_path.as_deref()
        ),
        (
            Some("b"),
            Some(json!({ "v": 1, "by": "b" })),
            Some("/srv/trees/b/core")
        ),
        "{CASE}: B's digest, trim record and isolation path landed"
    );
    assert_eq!(trees, vec![tree], "{CASE}: B's one tree row");
    assert_eq!(commits, vec![commit], "{CASE}: B's one commit row");
}

/// MOD-41 plan D1, MOD-40 plan R-1: `Unleased` is refused on a run whose lease names an owner,
/// for the prompt, the tree and the commit alike, and writes nothing; a chat run holds no lease,
/// so its prompt write lands unleased.
pub(super) async fn an_unleased_prompt_write_is_refused_on_a_leased_run<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unleased_prompt_write_is_refused_on_a_leased_run";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let before = step_writes(CASE, store, run, step).await;

    let unleased = prompt_tree_commits(store, StepFence::Unleased, step, repo, "unleased").await;
    assert_all_fenced(CASE, "no lease, on A's live one", step, unleased);
    assert_eq!(
        step_writes(CASE, store, run, step).await,
        before,
        "{CASE}: the refused writes wrote nothing"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    store
        .set_step_prompt(StepFence::Unleased, chat.step_id, "c0", &json!({ "v": 1 }))
        .await
        .unwrap_or_else(|err| panic!("{CASE}: a chat's prompt lands unleased: {err:?}"));
    assert_eq!(
        step_row(CASE, store, chat.run_id, chat.step_id)
            .await
            .prompt_digest
            .as_deref(),
        Some("c0"),
        "{CASE}: the chat's digest landed"
    );
}

/// MOD-41 plan D1: a step that does not exist is `NotFound { entity: "run_step" }` under any
/// fence, for all three writes, never `Fenced`; on a step that exists and is fenced, a batch
/// naming another step is `Fenced` rather than `Constraint`: existence, then the fence, then the
/// batch.
pub(super) async fn a_missing_step_is_not_found_before_the_fence<S: WriteStore>(store: &S) {
    const CASE: &str = "a_missing_step_is_not_found_before_the_fence";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let orphan = StepId::new();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;

    for fence in [
        StepFence::Unleased,
        StepFence::Lease(a),
        StepFence::Lease(Uuid::now_v7()),
    ] {
        let answers = prompt_tree_commits(store, fence, orphan, repo, "orphan").await;
        for (write, answer) in ["the prompt", "the tree", "the commit"].iter().zip(answers) {
            assert!(
                matches!(
                    answer,
                    Err(StoreError::NotFound {
                        entity: "run_step",
                        ..
                    })
                ),
                "{CASE}: {write} write on a missing step under {fence:?} is NotFound, got \
                 {answer:?}"
            );
        }
    }

    let before = step_writes(CASE, store, run, step).await;
    let (stray_tree, stray_commit) = step_rows(orphan, repo, "stray");
    let fence = StepFence::Lease(Uuid::now_v7());
    let tree = store.upsert_step_tree(fence, step, &[stray_tree]).await;
    assert!(
        matches!(tree, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: a tree batch naming another step, on a fenced step, is Fenced first, got {tree:?}"
    );
    let commit = store.record_commits(fence, step, &[stray_commit]).await;
    assert!(
        matches!(commit, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: a commit batch naming another step, on a fenced step, is Fenced first, got \
         {commit:?}"
    );
    assert_eq!(
        step_writes(CASE, store, run, step).await,
        before,
        "{CASE}: the refused batches wrote nothing"
    );
}

/// The fixture's one `box` row, as `load_demo` and `MemStore::from_demo` both load it.
pub(super) fn fixture_box() -> BoxRow {
    crate::fixtures::demo_data()
        .boxes
        .into_iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture has its box")
}

/// A fixed probe instant (MOD-7 D33): truncated to [`TIMESTAMPTZ_DIGITS`] so that Postgres, which
/// keeps microseconds, reads back the value `MemStore` keeps whole.
pub(super) fn probe_clock(minutes: i64) -> DateTime<Utc> {
    (crate::fixtures::demo_at(10, 0)
        + TimeDelta::minutes(minutes)
        + TimeDelta::nanoseconds(123_456_789))
    .trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// One tool of a probe.
pub(super) fn probed_tool(name: &str, version: &str) -> ProbedTool {
    ProbedTool {
        name: name.to_owned(),
        version: version.to_owned(),
        path: format!("/opt/{name}/bin/{name}"),
    }
}

/// A probe of `box_id` at `at` with `tools` and a digest of `spec` (MOD-7 D33: a real sha256 hex,
/// so Postgres's `CHECK` admits it).
pub(super) fn box_probe(
    box_id: BoxId,
    at: DateTime<Utc>,
    tools: Vec<ProbedTool>,
    spec: &str,
) -> BoxProbe {
    BoxProbe {
        box_id,
        os_version: format!("os {spec}"),
        cpu: format!("cpu {spec}"),
        ram_mb: Some(32_768),
        gpu_present: false,
        gpu_vendor: None,
        tools,
        probed_tags: vec!["cmake".to_owned(), format!("tag-{spec}")],
        htui_version: format!("9.9.{}", spec.len()),
        spec_digest: crate::prompt::digest::sha256_hex(spec),
        probed_at: at,
    }
}

/// MOD-7 D10, D33: `record_box_probe` writes the nine probe columns and **replaces** the box's
/// `box_tool` set, and touches none of the columns a person or registration owns. A probe that
/// repeats a tool name, or whose spec digest is not 64 lowercase hex, is a `Constraint` and writes
/// nothing.
pub(super) async fn record_box_probe_replaces_profile_and_tools<S: WriteStore>(store: &S) {
    const CASE: &str = "record_box_probe_replaces_profile_and_tools";
    let fixture = fixture_box();
    let (at1, at2) = (probe_clock(0), probe_clock(90));

    store
        .record_box_probe(&box_probe(
            ids::BOX,
            at1,
            vec![probed_tool("a", "1.0"), probed_tool("b", "2.0")],
            "one",
        ))
        .await
        .expect(CASE);
    let second = box_probe(
        ids::BOX,
        at2,
        vec![probed_tool("b", "2.1"), probed_tool("c", "3.0")],
        "two",
    );
    store.record_box_probe(&second).await.expect(CASE);

    let records = store.boxes().await.expect(CASE);
    assert_eq!(records.len(), 1, "{CASE}: the fixture user has one box");
    let record = &records[0];
    let row = &record.row;
    assert_eq!(row.id, ids::BOX, "{CASE}: the probed box");
    assert_eq!(
        record
            .tools
            .iter()
            .map(|tool| (
                tool.box_id,
                tool.name.as_str(),
                tool.version.as_str(),
                tool.path.as_str(),
                tool.probed_at
            ))
            .collect::<Vec<_>>(),
        vec![
            (ids::BOX, "b", "2.1", "/opt/b/bin/b", at2),
            (ids::BOX, "c", "3.0", "/opt/c/bin/c", at2),
        ],
        "{CASE}: the second probe's tool set replaces the first's, and the fixture's"
    );
    assert_eq!(
        (
            row.os_version.as_str(),
            row.cpu.as_str(),
            row.ram_mb,
            row.gpu_present,
            row.gpu_vendor.as_deref(),
        ),
        (
            second.os_version.as_str(),
            second.cpu.as_str(),
            second.ram_mb,
            second.gpu_present,
            second.gpu_vendor.as_deref(),
        ),
        "{CASE}: every hardware column is the second probe's"
    );
    assert_eq!(
        row.probed_tags, second.probed_tags,
        "{CASE}: probed_tags is written"
    );
    assert_eq!(
        row.htui_version, second.htui_version,
        "{CASE}: htui_version is written"
    );
    assert_eq!(
        row.last_probed_at,
        Some(at2),
        "{CASE}: last_probed_at is the probe's instant"
    );
    assert_eq!(
        record.probe_spec_digest.as_deref(),
        Some(crate::prompt::digest::sha256_hex("two").as_str()),
        "{CASE}: the spec digest is the second probe's"
    );
    assert_eq!(
        (
            row.hostname.as_str(),
            &row.declared_tags,
            row.quirks.as_str(),
            &row.settings,
            row.registered_at,
            row.last_seen_at,
        ),
        (
            fixture.hostname.as_str(),
            &fixture.declared_tags,
            fixture.quirks.as_str(),
            &fixture.settings,
            fixture.registered_at,
            fixture.last_seen_at,
        ),
        "{CASE}: a probe never writes what a person or registration owns (MOD-2 D74)"
    );
    assert!(
        row.updated_at > fixture.updated_at,
        "{CASE}: updated_at moves, as the BEFORE UPDATE trigger moves it"
    );

    let before = store.boxes().await.expect(CASE);
    let twice = store
        .record_box_probe(&box_probe(
            ids::BOX,
            probe_clock(120),
            vec![probed_tool("b", "2.2"), probed_tool("b", "2.3")],
            "three",
        ))
        .await;
    assert!(
        matches!(twice, Err(StoreError::Constraint(_))),
        "{CASE}: a tool name listed twice is a Constraint, got {twice:?}"
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: the refused probe wrote nothing"
    );

    let mut malformed = box_probe(
        ids::BOX,
        probe_clock(150),
        vec![probed_tool("d", "4.0")],
        "four",
    );
    malformed.spec_digest = "abc".to_owned();
    let malformed = store.record_box_probe(&malformed).await;
    assert!(
        matches!(malformed, Err(StoreError::Constraint(_))),
        "{CASE}: a digest that is not 64 lowercase hex is a Constraint, got {malformed:?}"
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: the probe with a malformed digest wrote nothing"
    );
}

/// MOD-7 D10: a probe of a box nobody registered is `NotFound` and writes nothing, and the
/// unknown box wins over every `Constraint` the same probe would also hit - a malformed digest or
/// a repeated tool name - because `PgStore`'s `UPDATE .. WHERE id` finds no row before any
/// `CHECK` or key is consulted.
pub(super) async fn record_box_probe_refuses_an_unknown_box<S: WriteStore>(store: &S) {
    const CASE: &str = "record_box_probe_refuses_an_unknown_box";
    let before = store.boxes().await.expect(CASE);
    let unknown = store
        .record_box_probe(&box_probe(
            BoxId::new(),
            probe_clock(0),
            vec![probed_tool("a", "1.0")],
            "one",
        ))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box is NotFound, got {unknown:?}"
    );

    let mut malformed = box_probe(
        BoxId::new(),
        probe_clock(30),
        vec![probed_tool("a", "1.0")],
        "two",
    );
    malformed.spec_digest = "abc".to_owned();
    let malformed = store.record_box_probe(&malformed).await;
    assert!(
        matches!(malformed, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box with a malformed digest is NotFound, not Constraint, got \
         {malformed:?}"
    );

    let twice = store
        .record_box_probe(&box_probe(
            BoxId::new(),
            probe_clock(60),
            vec![probed_tool("a", "1.0"), probed_tool("a", "1.1")],
            "three",
        ))
        .await;
    assert!(
        matches!(twice, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box with a repeated tool name is NotFound, not Constraint, got \
         {twice:?}"
    );

    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: the refused probes wrote nothing"
    );
}

/// MOD-7 D10, D18: `boxes` lists this user's boxes by id, each with its tools in name byte order
/// and its recorded spec digest, which the fixture never set.
pub(super) async fn boxes_lists_every_box_with_its_tools<S: WriteStore>(store: &S) {
    const CASE: &str = "boxes_lists_every_box_with_its_tools";
    let records = store.boxes().await.expect(CASE);
    assert_eq!(records.len(), 1, "{CASE}: the fixture user has one box");
    let record = &records[0];
    assert_eq!(record.row.id, ids::BOX, "{CASE}: the fixture's box");
    assert_eq!(record.row.hostname, "DESKTOP-HTUI", "{CASE}: its hostname");
    assert_eq!(
        record.row.probed_tags,
        ["rust", "msvc", "cmake"],
        "{CASE}: its probed tags, in stored order"
    );
    assert_eq!(
        record.row.declared_tags,
        ["gpu"],
        "{CASE}: its declared tags"
    );
    assert_eq!(
        record
            .tools
            .iter()
            .map(|tool| (
                tool.box_id,
                tool.name.as_str(),
                tool.version.as_str(),
                tool.path.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            (ids::BOX, "cargo", "1.98.0", "/usr/bin/cargo"),
            (ids::BOX, "cmake", "", "/usr/bin/cmake"),
            (ids::BOX, "git", "2.51.0", "/usr/bin/git"),
            (ids::BOX, "rustc", "1.98.0", "/usr/bin/rustc"),
        ],
        "{CASE}: the fixture's tools, in name byte order"
    );
    assert_eq!(
        record.probe_spec_digest, None,
        "{CASE}: the fixture never recorded a spec digest"
    );
}
