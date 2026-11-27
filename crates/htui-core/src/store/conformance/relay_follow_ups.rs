//! MOD-42 T0 relay and MOD-70 T0 follow-ups.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-42 T0 (plan D1-D5, D12, D13; blueprint B-4, B-7, B-9): the permission and control relay.
// Each case starts from `leased_step` (owner A, the fixture box, item `HTUI_ANA_2`); the demo
// user and the fixture box are the answering actor.
// ------------------------------------------------------------------------------------------

/// The two options every relayed request in these cases offers, in the agent's order.
pub(super) fn relay_options() -> Vec<RelayOption> {
    vec![
        RelayOption {
            id: "allow-once".to_owned(),
            label: "Allow once".to_owned(),
            kind: RelayOptionKind::AllowOnce,
        },
        RelayOption {
            id: "reject-once".to_owned(),
            label: "Reject".to_owned(),
            kind: RelayOptionKind::RejectOnce,
        },
    ]
}

/// A request of `session` on `step` of `run`, parked by `owner`, with a fresh id.
pub(super) fn open_request(
    run: RunId,
    step: StepId,
    session: RelaySessionId,
    request_id: &str,
    owner: Uuid,
) -> OpenPermission {
    OpenPermission {
        id: PermissionId::new(),
        run_id: run,
        run_step_id: step,
        session,
        request_id: request_id.to_owned(),
        tool_call_id: Some(format!("call-{request_id}")),
        summary: Some(format!("edit: {request_id}")),
        options: relay_options(),
        owner,
    }
}

/// Parks `open` and answers its id, or a panic naming the case.
pub(super) async fn parked<S: WriteStore>(
    case: &str,
    store: &S,
    open: OpenPermission,
) -> PermissionId {
    let id = open.id;
    assert_eq!(
        store.open_permission(open).await.expect(case),
        id,
        "{case}: open_permission answers the row's own id"
    );
    id
}

/// The relay row, or a panic naming the case.
pub(super) async fn permission_row<S: WriteStore>(
    case: &str,
    store: &S,
    id: PermissionId,
) -> StepPermission {
    store
        .permission(id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: permission {id} exists"))
}

/// The demo user answers `id` with `option` from the fixture box.
pub(super) async fn answer<S: WriteStore>(
    case: &str,
    store: &S,
    id: PermissionId,
    option: &str,
) -> AnswerOutcome {
    store
        .answer_permission(id, option, ids::USER, ids::BOX)
        .await
        .expect(case)
}

/// The demo user asks the fixture box to cancel `run`.
pub(super) async fn cancel_of<S: WriteStore>(case: &str, store: &S, run: RunId) -> CancelRequest {
    store
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect(case)
}

/// The ids `pending_commands(owner, box_id)` lists, in its order.
pub(super) async fn pending_ids<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    box_id: BoxId,
) -> Vec<RunCommandId> {
    store
        .pending_commands(owner, box_id)
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.id)
        .collect()
}

/// MOD-42 plan D3, I-3: a pending request is answered once. The first answer wins the
/// compare-and-set and records who, from where and when; a second answer is told the actual
/// state and writes nothing; the answered row leaves the item's relay view.
pub(super) async fn a_pending_permission_is_answered_once<S: WriteStore>(store: &S) {
    const CASE: &str = "a_pending_permission_is_answered_once";
    let a = Uuid::now_v7();
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let open = open_request(run, step, RelaySessionId::new(), "req-1", a);
    let id = parked(CASE, store, open.clone()).await;

    let parked_row = permission_row(CASE, store, id).await;
    assert_eq!(
        (
            parked_row.run_id,
            parked_row.run_step_id,
            parked_row.session,
            parked_row.request_id.as_str(),
            parked_row.tool_call_id.as_deref(),
            parked_row.summary.as_deref(),
            &parked_row.options,
            parked_row.status,
        ),
        (
            run,
            step,
            open.session,
            "req-1",
            Some("call-req-1"),
            Some("edit: req-1"),
            &relay_options(),
            PermissionStatus::Pending,
        ),
        "{CASE}: the parked row reads back as written, pending"
    );
    assert!(
        parked_row.option_id.is_none()
            && parked_row.answered_by.is_none()
            && parked_row.answered_box.is_none()
            && parked_row.answered_at.is_none()
            && parked_row.resolved_at.is_none(),
        "{CASE}: a parked row carries no answer, got {parked_row:?}"
    );
    let view = store.relay_view(ids::HTUI_ANA_2).await.expect(CASE);
    assert_eq!(
        view.permissions,
        vec![parked_row],
        "{CASE}: the item's relay view lists the live pending request"
    );

    assert_eq!(
        answer(CASE, store, id, "reject-once").await,
        AnswerOutcome::Answered,
        "{CASE}: the first answer wins"
    );
    let answered = permission_row(CASE, store, id).await;
    assert_eq!(
        answered.status,
        PermissionStatus::Answered,
        "{CASE}: status"
    );
    assert_eq!(
        answered.option_id.as_deref(),
        Some("reject-once"),
        "{CASE}: the chosen option"
    );
    assert_eq!(answered.answered_by, Some(ids::USER), "{CASE}: who");
    assert_eq!(answered.answered_box, Some(ids::BOX), "{CASE}: from where");
    assert!(answered.answered_at.is_some(), "{CASE}: when");
    assert!(
        answered.resolved_at.is_none(),
        "{CASE}: an answer is not a resolution; the executor applies it (D4)"
    );

    assert_eq!(
        answer(CASE, store, id, "allow-once").await,
        AnswerOutcome::Refused(AnswerRefusal::Answered),
        "{CASE}: a second answer is told the request was already answered"
    );
    assert_eq!(
        permission_row(CASE, store, id).await,
        answered,
        "{CASE}: the losing answer wrote nothing"
    );
    assert!(
        store
            .relay_view(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .permissions
            .is_empty(),
        "{CASE}: an answered request leaves the relay view"
    );
}

/// MOD-42 plan D3, I-2: an answer needs the row's owner to hold the run's lease, live. Once B has
/// taken A's lapsed lease, A's request is refused `ExecutorGone`; so is B's own request once B's
/// lease lapses in turn. Neither refusal writes anything.
pub(super) async fn an_answer_after_the_owner_changed_is_refused_executor_gone<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "an_answer_after_the_owner_changed_is_refused_executor_gone";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let first = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", a),
    )
    .await;
    taken_by(CASE, store, run, a, b).await;
    assert_eq!(
        answer(CASE, store, first, "nope").await,
        AnswerOutcome::Refused(AnswerRefusal::NotOffered),
        "{CASE}: an option the request did not offer is refused before the executor is asked"
    );
    assert_eq!(
        answer(CASE, store, first, "allow-once").await,
        AnswerOutcome::Refused(AnswerRefusal::ExecutorGone),
        "{CASE}: A no longer holds the run"
    );
    assert_eq!(
        permission_row(CASE, store, first).await.status,
        PermissionStatus::Pending,
        "{CASE}: the refusal wrote nothing"
    );

    let fresh = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let second = parked(
        CASE,
        store,
        open_request(run, fresh, RelaySessionId::new(), "req-1", b),
    )
    .await;
    assert!(
        store
            .refresh_lease(run, b, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: B's lease lapses, as a suspended holder's does"
    );
    assert_eq!(
        answer(CASE, store, second, "allow-once").await,
        AnswerOutcome::Refused(AnswerRefusal::ExecutorGone),
        "{CASE}: a lapsed lease is no live executor, even with the owner unchanged"
    );
    assert_eq!(
        permission_row(CASE, store, second).await.status,
        PermissionStatus::Pending,
        "{CASE}: the second refusal wrote nothing either"
    );
}

/// MOD-42 plan D3: an option the request did not offer is refused and writes nothing; an unknown
/// request is `NotFound`.
pub(super) async fn an_option_the_request_did_not_offer_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "an_option_the_request_did_not_offer_is_refused";
    let a = Uuid::now_v7();
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let id = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", a),
    )
    .await;
    let before = permission_row(CASE, store, id).await;
    assert_eq!(
        answer(CASE, store, id, "nope").await,
        AnswerOutcome::Refused(AnswerRefusal::NotOffered),
        "{CASE}: `nope` is not one of the request's options"
    );
    assert_eq!(
        permission_row(CASE, store, id).await,
        before,
        "{CASE}: the refusal wrote nothing; the row is still pending"
    );
    // Blueprint B-7: the actor columns reference `app_user` and `box`. Only on a row the answer
    // would otherwise win (pending, offered, live) do both stores agree on the `Constraint`.
    constraint_with(
        CASE,
        store
            .answer_permission(id, "allow-once", UserId::new(), ids::BOX)
            .await,
        "",
        "an answer by an unknown user",
    );
    constraint_with(
        CASE,
        store
            .answer_permission(id, "allow-once", ids::USER, BoxId::new())
            .await,
        "",
        "an answer from an unknown box",
    );
    assert_eq!(
        permission_row(CASE, store, id).await,
        before,
        "{CASE}: an unknown actor wrote nothing; the row is still pending"
    );
    not_found_on(
        CASE,
        store
            .answer_permission(PermissionId::new(), "allow-once", ids::USER, ids::BOX)
            .await,
        "step_permission",
        "an answer to an unknown request",
    );
}

/// MOD-42 plan D4, blueprint B-9: applying an answer is a compare-and-set `answered -> applied`
/// fenced on the lease owner alone. Another owner's apply, an apply after the lease moved, and a
/// second apply each answer `None` and write nothing; an apply under the owner's lapsed but
/// un-adopted lease succeeds (no expiry check).
pub(super) async fn apply_is_fenced_on_the_lease_owner<S: WriteStore>(store: &S) {
    const CASE: &str = "apply_is_fenced_on_the_lease_owner";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let session = RelaySessionId::new();
    let first = parked(CASE, store, open_request(run, step, session, "req-1", a)).await;
    let second = parked(CASE, store, open_request(run, step, session, "req-2", a)).await;
    let third = parked(CASE, store, open_request(run, step, session, "req-3", a)).await;
    for (id, option) in [
        (first, "allow-once"),
        (second, "reject-once"),
        (third, "allow-once"),
    ] {
        assert_eq!(
            answer(CASE, store, id, option).await,
            AnswerOutcome::Answered,
            "{CASE}: {id} is answered"
        );
    }

    assert_eq!(
        store.apply_permission(first, b).await.expect(CASE),
        None,
        "{CASE}: B neither parked the row nor holds the lease"
    );
    assert_eq!(
        store.apply_permission(second, a).await.expect(CASE),
        Some(PermissionChoice {
            option_id: "reject-once".to_owned()
        }),
        "{CASE}: A, holding the run, applies the answer it parked"
    );
    let applied = permission_row(CASE, store, second).await;
    assert_eq!(applied.status, PermissionStatus::Applied, "{CASE}: status");
    assert!(applied.resolved_at.is_some(), "{CASE}: resolved_at is set");
    assert_eq!(
        answer(CASE, store, second, "allow-once").await,
        AnswerOutcome::Refused(AnswerRefusal::Applied),
        "{CASE}: an answer to an applied request is told so"
    );
    assert_eq!(
        store.apply_permission(second, a).await.expect(CASE),
        None,
        "{CASE}: a second apply finds no answered row"
    );
    assert_eq!(
        permission_row(CASE, store, second).await,
        applied,
        "{CASE}: the second apply wrote nothing"
    );

    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses, as a suspended holder's does"
    );
    assert_eq!(
        store.apply_permission(third, a).await.expect(CASE),
        Some(PermissionChoice {
            option_id: "allow-once".to_owned()
        }),
        "{CASE}: the apply fence is the owner alone (B-9): A still owns its lapsed, un-adopted lease"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, b, TimeDelta::minutes(14))
            .await
            .expect(CASE),
        "{CASE}: B takes A's lapsed lease"
    );
    assert_eq!(
        store.apply_permission(first, a).await.expect(CASE),
        None,
        "{CASE}: A's lease is gone, so A cannot apply"
    );
    assert_eq!(
        store.apply_permission(first, b).await.expect(CASE),
        None,
        "{CASE}: B holds the run but did not park the row"
    );
    assert_eq!(
        permission_row(CASE, store, first).await.status,
        PermissionStatus::Answered,
        "{CASE}: the fenced row stays answered"
    );
    not_found_on(
        CASE,
        store.apply_permission(PermissionId::new(), a).await,
        "step_permission",
        "an apply of an unknown request",
    );
}

/// MOD-42 plan D5: a new session's first request on a step makes every pending or answered row
/// of the step's older sessions stale. A row of the old session on another step is untouched; a
/// repeated `(session, request_id)` or a repeated id is a `Constraint`.
pub(super) async fn opening_a_permission_stales_older_sessions_of_the_step<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "opening_a_permission_stales_older_sessions_of_the_step";
    let a = Uuid::now_v7();
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let other_step = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let (s1, s2) = (RelaySessionId::new(), RelaySessionId::new());
    let r1 = parked(CASE, store, open_request(run, step, s1, "req-1", a)).await;
    let r2 = parked(CASE, store, open_request(run, step, s1, "req-2", a)).await;
    assert_eq!(
        answer(CASE, store, r2, "allow-once").await,
        AnswerOutcome::Answered,
        "{CASE}: r2 is answered"
    );
    let elsewhere = parked(CASE, store, open_request(run, other_step, s1, "req-3", a)).await;

    let r3 = parked(CASE, store, open_request(run, step, s2, "req-1", a)).await;
    for (id, what) in [(r1, "pending r1"), (r2, "answered r2")] {
        let row = permission_row(CASE, store, id).await;
        assert_eq!(
            row.status,
            PermissionStatus::Stale,
            "{CASE}: {what} goes stale"
        );
        assert!(row.resolved_at.is_some(), "{CASE}: {what} is resolved");
    }
    assert_eq!(
        permission_row(CASE, store, r3).await.status,
        PermissionStatus::Pending,
        "{CASE}: the new session's row is pending"
    );
    assert_eq!(
        permission_row(CASE, store, elsewhere).await.status,
        PermissionStatus::Pending,
        "{CASE}: the old session's row on another step is untouched"
    );
    let r1_stale = permission_row(CASE, store, r1).await;
    assert_eq!(
        answer(CASE, store, r1, "nope").await,
        AnswerOutcome::Refused(AnswerRefusal::Stale),
        "{CASE}: a stale request is refused by its status before its options are read"
    );
    assert_eq!(
        permission_row(CASE, store, r1).await,
        r1_stale,
        "{CASE}: the refusal wrote nothing"
    );

    // A third session's live row: a refused open of s2 must not stale it (one transaction).
    let s3 = RelaySessionId::new();
    let r4 = parked(CASE, store, open_request(run, step, s3, "req-1", a)).await;
    let r4_before = permission_row(CASE, store, r4).await;
    assert_eq!(
        r4_before.status,
        PermissionStatus::Pending,
        "{CASE}: precondition: r4 is pending"
    );

    let again = open_request(run, step, s2, "req-1", a);
    let again_id = again.id;
    constraint_with(
        CASE,
        store.open_permission(again).await,
        "",
        "a repeated (session, request_id)",
    );
    assert_eq!(
        store.permission(again_id).await.expect(CASE),
        None,
        "{CASE}: the refused row was not written"
    );
    let mut repeated = open_request(run, step, s2, "req-9", a);
    repeated.id = r3;
    constraint_with(
        CASE,
        store.open_permission(repeated).await,
        "",
        "a repeated id",
    );
    assert_eq!(
        permission_row(CASE, store, r4).await,
        r4_before,
        "{CASE}: a refused open staled no other session's row"
    );
}

/// MOD-42 blueprint B-9: `open_permission` is fenced like a step write. An unknown step is
/// `NotFound`, a step of another run a `Constraint`, an owner that does not hold the run's lease
/// `Fenced`; none of them writes a row. The fence is the owner alone: an open under the owner's
/// lapsed but un-adopted lease succeeds.
pub(super) async fn opening_a_permission_is_fenced_on_the_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "opening_a_permission_is_fenced_on_the_lease";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    // A's own live row on the step, of an older session: a refused open must not stale it.
    let parked_id = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-0", a),
    )
    .await;
    let parked_before = permission_row(CASE, store, parked_id).await;
    let session = RelaySessionId::new();

    let unknown = open_request(run, StepId::new(), session, "req-1", a);
    let unknown_id = unknown.id;
    not_found_on(
        CASE,
        store.open_permission(unknown).await,
        "run_step",
        "a request on an unknown step",
    );
    let foreign = open_request(run, ids::STEP_IMPL, session, "req-2", a);
    let foreign_id = foreign.id;
    constraint_with(
        CASE,
        store.open_permission(foreign).await,
        "",
        "a request on another run's step",
    );
    let stranger = open_request(run, step, session, "req-3", b);
    let stranger_id = stranger.id;
    let fenced = store.open_permission(stranger).await;
    assert!(
        matches!(fenced, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: B does not hold the run's lease, got {fenced:?}"
    );
    for id in [unknown_id, foreign_id, stranger_id] {
        assert_eq!(
            store.permission(id).await.expect(CASE),
            None,
            "{CASE}: a refused open wrote no row"
        );
    }
    assert_eq!(
        permission_row(CASE, store, parked_id).await,
        parked_before,
        "{CASE}: a refused open staled no row; A's request is still pending"
    );
    assert!(
        parked_before.status == PermissionStatus::Pending && parked_before.resolved_at.is_none(),
        "{CASE}: precondition: the parked row is pending, got {parked_before:?}"
    );

    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses, as a suspended holder's does"
    );
    let lapsed = open_request(run, step, RelaySessionId::new(), "req-4", a);
    let lapsed_id = lapsed.id;
    assert_eq!(
        store.open_permission(lapsed).await.expect(CASE),
        lapsed_id,
        "{CASE}: the open fence is the owner alone (B-9): A still owns its lapsed, un-adopted lease"
    );
}

/// MOD-42 plan D5, I-7: settling a session moves its pending and answered rows, and only those,
/// to `cancelled` or `stale`; any other target is a `Constraint`.
pub(super) async fn settle_moves_only_pending_and_answered_rows<S: WriteStore>(store: &S) {
    const CASE: &str = "settle_moves_only_pending_and_answered_rows";
    let a = Uuid::now_v7();
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let other_step = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let (session, other) = (RelaySessionId::new(), RelaySessionId::new());
    let pending = parked(CASE, store, open_request(run, step, session, "req-1", a)).await;
    let answered = parked(CASE, store, open_request(run, step, session, "req-2", a)).await;
    let applied = parked(CASE, store, open_request(run, step, session, "req-3", a)).await;
    for id in [answered, applied] {
        assert_eq!(
            answer(CASE, store, id, "allow-once").await,
            AnswerOutcome::Answered,
            "{CASE}: {id} is answered"
        );
    }
    assert!(
        store
            .apply_permission(applied, a)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: the third row is applied"
    );
    let untouched = parked(
        CASE,
        store,
        open_request(run, other_step, other, "req-1", a),
    )
    .await;
    let applied_before = permission_row(CASE, store, applied).await;
    let untouched_before = permission_row(CASE, store, untouched).await;

    assert_eq!(
        store
            .settle_permissions(session, PermissionStatus::Cancelled)
            .await
            .expect(CASE),
        2,
        "{CASE}: the pending and the answered row move"
    );
    for id in [pending, answered] {
        let row = permission_row(CASE, store, id).await;
        assert_eq!(row.status, PermissionStatus::Cancelled, "{CASE}: {id}");
        assert!(row.resolved_at.is_some(), "{CASE}: {id} is resolved");
    }
    let cancelled = permission_row(CASE, store, pending).await;
    assert_eq!(
        answer(CASE, store, pending, "allow-once").await,
        AnswerOutcome::Refused(AnswerRefusal::Cancelled),
        "{CASE}: an answer to a cancelled request is told so"
    );
    assert_eq!(
        permission_row(CASE, store, pending).await,
        cancelled,
        "{CASE}: the refusal wrote nothing"
    );
    assert_eq!(
        permission_row(CASE, store, applied).await,
        applied_before,
        "{CASE}: an applied row is left alone"
    );
    assert_eq!(
        permission_row(CASE, store, untouched).await,
        untouched_before,
        "{CASE}: another session's row is left alone"
    );
    constraint_with(
        CASE,
        store
            .settle_permissions(session, PermissionStatus::Applied)
            .await,
        "",
        "settling to `applied`",
    );
    assert_eq!(
        store
            .settle_permissions(session, PermissionStatus::Stale)
            .await
            .expect(CASE),
        0,
        "{CASE}: nothing of the session is left to settle"
    );
}

/// MOD-42 plan D1, D12: one pending cancel per run. A second request names the pending one and
/// writes nothing; once it is resolved, a new request writes a new row. An unknown run is
/// `NotFound`.
pub(super) async fn a_run_has_at_most_one_pending_cancel<S: WriteStore>(store: &S) {
    const CASE: &str = "a_run_has_at_most_one_pending_cancel";
    let a = Uuid::now_v7();
    let (run, _) = leased_step(CASE, store, a, seam_clock()).await;
    // Blueprint B-7: the actor columns reference `app_user` and `box`; with no cancel pending,
    // both stores refuse an unknown actor with a `Constraint` and write nothing.
    constraint_with(
        CASE,
        store.request_cancel(run, UserId::new(), ids::BOX).await,
        "",
        "a cancel by an unknown user",
    );
    constraint_with(
        CASE,
        store.request_cancel(run, ids::USER, BoxId::new()).await,
        "",
        "a cancel from an unknown box",
    );
    assert!(
        pending_ids(CASE, store, a, ids::BOX).await.is_empty(),
        "{CASE}: an unknown actor wrote no row"
    );
    let CancelRequest::Inserted(x) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first request writes a row");
    };
    let rows = store.pending_commands(a, ids::BOX).await.expect(CASE);
    assert_eq!(rows.len(), 1, "{CASE}: one pending row, got {rows:?}");
    let row = &rows[0];
    assert_eq!(
        (
            row.id,
            row.run_id,
            row.kind,
            row.issued_by,
            row.issued_box,
            row.status,
            row.resolution.as_deref(),
            row.resolved_at,
        ),
        (
            x,
            run,
            RunCommandKind::Cancel,
            ids::USER,
            ids::BOX,
            RunCommandStatus::Pending,
            None,
            None,
        ),
        "{CASE}: the row reads back as written, pending"
    );
    assert_eq!(
        cancel_of(CASE, store, run).await,
        CancelRequest::AlreadyPending(x),
        "{CASE}: a second request names the pending one"
    );
    assert_eq!(
        pending_ids(CASE, store, a, ids::BOX).await,
        vec![x],
        "{CASE}: and wrote nothing"
    );
    assert!(
        store
            .resolve_command(x, RunCommandStatus::Applied, None)
            .await
            .expect(CASE),
        "{CASE}: the pending cancel is applied"
    );
    let CancelRequest::Inserted(y) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: with nothing pending, a request writes a row again");
    };
    assert_ne!(y, x, "{CASE}: a new row, not the resolved one");
    not_found_on(
        CASE,
        store
            .request_cancel(RunId::new(), ids::USER, ids::BOX)
            .await,
        "run",
        "a cancel of an unknown run",
    );
}

/// MOD-42 plan D12, D13, I-3: resolving a command is a compare-and-set on `pending`. A second
/// resolve answers `false`; resolving to `pending` is a `Constraint`; an unknown id `NotFound`.
pub(super) async fn resolve_command_is_a_compare_and_set<S: WriteStore>(store: &S) {
    const CASE: &str = "resolve_command_is_a_compare_and_set";
    let a = Uuid::now_v7();
    let (run, _) = leased_step(CASE, store, a, seam_clock()).await;
    let CancelRequest::Inserted(x) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first request writes a row");
    };
    constraint_with(
        CASE,
        store
            .resolve_command(x, RunCommandStatus::Pending, None)
            .await,
        "",
        "resolving to `pending`",
    );
    assert!(
        store
            .resolve_command(
                x,
                RunCommandStatus::Refused,
                Some("the run is already done".to_owned())
            )
            .await
            .expect(CASE),
        "{CASE}: the pending row is refused"
    );
    for to in [RunCommandStatus::Refused, RunCommandStatus::Applied] {
        assert!(
            !store.resolve_command(x, to, None).await.expect(CASE),
            "{CASE}: a resolved row is not pending, so resolving it to {to} is zero rows"
        );
    }
    assert!(
        pending_ids(CASE, store, a, ids::BOX).await.is_empty(),
        "{CASE}: the refused row is no longer pending"
    );
    not_found_on(
        CASE,
        store
            .resolve_command(RunCommandId::new(), RunCommandStatus::Applied, None)
            .await,
        "run_command",
        "resolving an unknown command",
    );
}

/// MOD-42 plan D13, blueprint B-4: the commands a process applies are those of the runs it
/// leases, of the runs on its box whose lease is free or expired, and of the runs on its box that
/// are already terminal (so it can refuse them). A live lease of another owner, or another box,
/// lists nothing.
pub(super) async fn pending_commands_are_the_owners_and_the_boxs_free_runs<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "pending_commands_are_the_owners_and_the_boxs_free_runs";
    let (a, c) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, _) = leased_step(CASE, store, a, at).await;
    let CancelRequest::Inserted(x) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first request writes a row");
    };
    assert_eq!(
        pending_ids(CASE, store, a, ids::BOX).await,
        vec![x],
        "{CASE}: A leases the run"
    );
    assert!(
        pending_ids(CASE, store, c, ids::BOX).await.is_empty(),
        "{CASE}: A's live lease keeps the row from C"
    );
    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses"
    );
    assert_eq!(
        pending_ids(CASE, store, c, ids::BOX).await,
        vec![x],
        "{CASE}: a lapsed lease on C's box frees the row for C"
    );
    assert!(
        pending_ids(CASE, store, c, BoxId::new()).await.is_empty(),
        "{CASE}: another box sees nothing"
    );

    assert!(
        store.refresh_lease(run, a, LEASE).await.expect(CASE),
        "{CASE}: A's heartbeat makes the lease live again"
    );
    assert!(
        pending_ids(CASE, store, c, ids::BOX).await.is_empty(),
        "{CASE}: a live lease of A keeps the row from C again"
    );
    store
        .finish_run(run, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    assert_eq!(
        pending_ids(CASE, store, c, ids::BOX).await,
        vec![x],
        "{CASE}: a terminal run on the box is listed, so its pending row can be refused (B-4)"
    );
}

/// MOD-24 D3b: the sweep adopts graph runs only. A chat run is `running` on its box with no lease,
/// and a sweep that leased it fenced the chat's unleased writes; a free graph run beside it is
/// still adopted.
pub(super) async fn adopt_runs_never_leases_a_chat_run<S: WriteStore>(store: &S) {
    const CASE: &str = "adopt_runs_never_leases_a_chat_run";
    let (x, y) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    let graph = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(graph, ids::BOX, x, at, TimeDelta::minutes(5))
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: X claims the graph run"
    );
    assert!(
        store.release_lease(graph, x).await.expect(CASE),
        "{CASE}: and frees it"
    );
    let before = run_row(CASE, store, chat.run_id).await;

    let adopted = store
        .adopt_runs(ids::BOX, y, TimeDelta::minutes(10))
        .await
        .expect(CASE);
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![graph],
        "{CASE}: the free graph run, never the chat"
    );
    assert_eq!(
        run_row(CASE, store, chat.run_id).await,
        before,
        "{CASE}: the chat run is untouched: no lease box, no expiry"
    );
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &[chat_event(chat.step_id, 0)])
            .await
            .expect(CASE),
        1,
        "{CASE}: the chat still writes unleased after the sweep"
    );
}

/// MOD-42 plan D14, blueprint B-4: an item's relay view lists its pending requests whose owner
/// holds the run's lease live, and its non-terminal runs with a pending cancel. A stale row, a
/// row whose lease lapsed, a row of an owner whose lapsed lease another owner adopted and a
/// terminal run's cancel are absent.
pub(super) async fn relay_view_lists_live_pending_requests_and_pending_cancels<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "relay_view_lists_live_pending_requests_and_pending_cancels";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, step) = leased_step(CASE, store, a, at).await;
    let stale = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", a),
    )
    .await;
    let live = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", a),
    )
    .await;
    assert_eq!(
        permission_row(CASE, store, stale).await.status,
        PermissionStatus::Stale,
        "{CASE}: precondition: the newer session staled the older row"
    );
    assert!(
        matches!(
            cancel_of(CASE, store, run).await,
            CancelRequest::Inserted(_)
        ),
        "{CASE}: a pending cancel"
    );

    let view = store.relay_view(ids::HTUI_ANA_2).await.expect(CASE);
    assert_eq!(
        view.permissions,
        vec![permission_row(CASE, store, live).await],
        "{CASE}: only the live pending request is listed"
    );
    assert_eq!(view.cancels, vec![run], "{CASE}: the run's pending cancel");
    assert_eq!(
        store.relay_view(ids::HTUI_FEAT_1).await.expect(CASE),
        RelayView::default(),
        "{CASE}: another item's view is empty"
    );

    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses"
    );
    let lapsed = store.relay_view(ids::HTUI_ANA_2).await.expect(CASE);
    assert!(
        lapsed.permissions.is_empty(),
        "{CASE}: a request whose executor's lease lapsed is not listed, got {lapsed:?}"
    );
    assert_eq!(
        lapsed.cancels,
        vec![run],
        "{CASE}: the cancel is still pending"
    );

    let b = Uuid::now_v7();
    assert!(
        store
            .take_lease(run, ids::BOX, b, TimeDelta::minutes(14))
            .await
            .expect(CASE),
        "{CASE}: B adopts A's lapsed lease"
    );
    assert_eq!(
        permission_row(CASE, store, live).await.status,
        PermissionStatus::Pending,
        "{CASE}: precondition: A's row stays pending until B opens a row on the step (D5)"
    );
    let adopted = store.relay_view(ids::HTUI_ANA_2).await.expect(CASE);
    assert!(
        adopted.permissions.is_empty(),
        "{CASE}: A's orphaned request is not listed under B's live lease (owner match), got {adopted:?}"
    );
    let adopters = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", b),
    )
    .await;
    assert_eq!(
        store
            .relay_view(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .permissions,
        vec![permission_row(CASE, store, adopters).await],
        "{CASE}: the live lease owner's own request is listed"
    );

    store
        .finish_run(run, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    assert!(
        store
            .relay_view(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .cancels
            .is_empty(),
        "{CASE}: a terminal run's pending cancel is not listed (B-4)"
    );
}

/// MOD-69 plan D2, MOD-144: `waiting_candidates` lists every item of the scope that is `blocked`,
/// or that owns a parked run, with its active runs (queued, running, parked and, since MOD-125
/// D2, stopped) and their steps, in canonical order. A walking item, a finished run, another
/// workspace's item and a chat run are absent; an empty scope answers nothing.
pub(super) async fn waiting_candidates_hold_every_park_and_nothing_else<S: WriteStore>(store: &S) {
    const CASE: &str = "waiting_candidates_hold_every_park_and_nothing_else";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    // A gate park, after a cancelled run of the same item.
    let gate = minted(CASE, store, "gate").await;
    let cancelled = store
        .create_run(new_run(ids::PROJECT_HTUI, gate, Vec::new()))
        .await
        .expect(CASE)
        .id;
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    let gate_run = claimed(CASE, store, gate, owner, at).await;
    let gate_step = running_step(CASE, store, gate_run, (0, 1, 0), at).await;
    assert_eq!(
        store
            .park_step(StepFence::Lease(owner), gate_step)
            .await
            .expect(CASE),
        ParkOutcome::Parked,
        "{CASE}: the gate parks"
    );

    // A selection park: two done candidates, the run and item parked by hand.
    let selection = minted(CASE, store, "selection").await;
    let selection_run = claimed(CASE, store, selection, owner, at).await;
    let selection_a = done_step(CASE, store, selection_run, (0, 1, 0), at).await;
    let selection_b = done_step(CASE, store, selection_run, (0, 1, 1), at).await;
    parked_run(CASE, store, selection_run, selection, None, at).await;

    // A failed judge: the selection's shape plus the judge, rejected.
    let judge = minted(CASE, store, "judge").await;
    let judge_run = claimed(CASE, store, judge, owner, at).await;
    let judge_a = done_step(CASE, store, judge_run, (0, 1, 0), at).await;
    let judge_b = done_step(CASE, store, judge_run, (0, 1, 1), at).await;
    let judge_step = running_step(CASE, store, judge_run, (0, 1, -1), at).await;
    assert!(
        store
            .transition_step(
                judge_step,
                StepStatus::Running,
                StepStatus::AwaitingApproval,
                at
            )
            .await
            .expect(CASE),
        "{CASE}: the judge awaits"
    );
    assert!(
        store
            .answer_gate(
                judge_step,
                GateOutcome::Rejected,
                Some("judge: no verdict".to_owned()),
                at
            )
            .await
            .expect(CASE),
        "{CASE}: the judge fails"
    );
    parked_run(CASE, store, judge_run, judge, None, at).await;

    // An escalation: the run parked, the item blocked, no step parked.
    let escalation = minted(CASE, store, "escalation").await;
    let escalation_run = claimed(CASE, store, escalation, owner, at).await;
    let escalation_step = done_step(CASE, store, escalation_run, (0, 1, 0), at).await;
    parked_run(
        CASE,
        store,
        escalation_run,
        escalation,
        Some(Status::Blocked),
        at,
    )
    .await;

    // A second gate park on an `open` item: the run anchors it (MOD-144: the park never moves the
    // item, so every park but an escalation is this shape).
    let reopened = minted(CASE, store, "open under park").await;
    let reopened_run = claimed(CASE, store, reopened, owner, at).await;
    let reopened_step = running_step(CASE, store, reopened_run, (0, 1, 0), at).await;
    assert_eq!(
        store
            .park_step(StepFence::Lease(owner), reopened_step)
            .await
            .expect(CASE),
        ParkOutcome::Parked,
        "{CASE}: the second gate parks"
    );

    // A blocked item whose run a workspace stop interrupted: a stopped run is live (MOD-125 D2),
    // so the candidate carries it and its stopped step. It stops before the walking runs claim,
    // so it holds none of the box's two slots.
    let stopped = minted(CASE, store, "blocked while stopped").await;
    let stopped_run = claimed(CASE, store, stopped, owner, at).await;
    let stopped_step = running_step(CASE, store, stopped_run, (0, 1, 0), at).await;
    assert!(
        store
            .transition_run(stopped_run, RunStatus::Running, RunStatus::Stopped, at)
            .await
            .expect(CASE),
        "{CASE}: running -> stopped is legal (MOD-125 D1)"
    );
    assert!(
        store
            .transition_step(stopped_step, StepStatus::Running, StepStatus::Stopped, at)
            .await
            .expect(CASE),
        "{CASE}: the step stops with its run"
    );
    assert!(
        store
            .transition(stopped, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked is legal"
    );

    // The negative: a walking run, claimed last (H-6).
    let walking = minted(CASE, store, "walking").await;
    let walking_run = claimed(CASE, store, walking, owner, at).await;
    running_step(CASE, store, walking_run, (0, 1, 0), at).await;

    // A blocked item whose run is still queued, and one blocked mid-walk: a candidate carries its
    // queued and running runs, not only its parked ones (T2's unblock reads the first active run,
    // blueprint H-1). The running run is the box's second (H-6), the queued one is never claimed.
    let queued = minted(CASE, store, "blocked behind a queue").await;
    let queued_run = store
        .create_run(new_run(ids::PROJECT_HTUI, queued, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert!(
        store
            .transition(queued, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked is legal (create_run left the item open)"
    );
    let mid_walk = minted(CASE, store, "blocked mid-walk").await;
    let mid_walk_run = claimed(CASE, store, mid_walk, owner, at).await;
    let mid_walk_step = running_step(CASE, store, mid_walk_run, (0, 1, 0), at).await;
    assert!(
        store
            .transition(mid_walk, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked is legal"
    );

    // Another workspace's item, and a chat run in scope.
    assert!(
        store
            .transition(ids::VULKAN_TOOL_1, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: Vulkan TOOL-1 blocks"
    );
    let platform = platform_scope();
    let before_chat = store.waiting_candidates(&platform).await.expect(CASE);
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);

    let rows = store.waiting_candidates(&platform).await.expect(CASE);
    assert_eq!(rows, before_chat, "{CASE}: a chat run changes nothing");
    let expected: CandidateShape = vec![
        // MOD-135 S11: the fixture's two open items over a `done` run wait for their close-out.
        (ids::HTUI_ANA_1, Status::Open, vec![]),
        (ids::HTUI_FEAT_2, Status::Blocked, vec![]),
        (
            gate,
            Status::Open,
            vec![(
                gate_run,
                RunStatus::AwaitingApproval,
                vec![(gate_step, StepStatus::AwaitingApproval)],
            )],
        ),
        (
            selection,
            Status::Open,
            vec![(
                selection_run,
                RunStatus::AwaitingApproval,
                vec![
                    (selection_a, StepStatus::Done),
                    (selection_b, StepStatus::Done),
                ],
            )],
        ),
        (
            judge,
            Status::Open,
            vec![(
                judge_run,
                RunStatus::AwaitingApproval,
                vec![
                    (judge_step, StepStatus::Failed),
                    (judge_a, StepStatus::Done),
                    (judge_b, StepStatus::Done),
                ],
            )],
        ),
        (
            escalation,
            Status::Blocked,
            vec![(
                escalation_run,
                RunStatus::AwaitingApproval,
                vec![(escalation_step, StepStatus::Done)],
            )],
        ),
        (
            reopened,
            Status::Open,
            vec![(
                reopened_run,
                RunStatus::AwaitingApproval,
                vec![(reopened_step, StepStatus::AwaitingApproval)],
            )],
        ),
        (
            stopped,
            Status::Blocked,
            vec![(
                stopped_run,
                RunStatus::Stopped,
                vec![(stopped_step, StepStatus::Stopped)],
            )],
        ),
        (
            queued,
            Status::Blocked,
            vec![(queued_run, RunStatus::Queued, vec![])],
        ),
        (
            mid_walk,
            Status::Blocked,
            vec![(
                mid_walk_run,
                RunStatus::Running,
                vec![(mid_walk_step, StepStatus::Running)],
            )],
        ),
        (
            ids::HTUI_TOOL_1,
            Status::Open,
            vec![(ids::RUN_5, RunStatus::AwaitingApproval, vec![])],
        ),
        (ids::AGY_ANA_1, Status::Open, vec![]),
    ];
    assert_eq!(
        shape_of(&rows),
        expected,
        "{CASE}: every park of the Platform scope, in canonical order, and nothing else"
    );
    let judge_row = rows
        .iter()
        .find(|row| row.item.id == judge)
        .and_then(|row| row.runs.first())
        .and_then(|(_, steps)| steps.first())
        .unwrap_or_else(|| panic!("{CASE}: the judge's run carries its judge first"));
    assert_eq!(
        (judge_row.gate_outcome, judge_row.gate_note.as_deref()),
        (Some(GateOutcome::Rejected), Some("judge: no verdict")),
        "{CASE}: the failed judge's rows, as fail_judge writes them"
    );
    for absent in [ids::HTUI_FEAT_3, ids::HTUI_FEAT_1, walking] {
        assert!(
            rows.iter().all(|row| row.item.id != absent),
            "{CASE}: {absent} waits on no one"
        );
    }

    let graphics = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    };
    assert_eq!(
        shape_of(&store.waiting_candidates(&graphics).await.expect(CASE)),
        vec![(ids::VULKAN_TOOL_1, Status::Blocked, vec![])],
        "{CASE}: the Graphics scope lists its own blocked item only"
    );
    let empty = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![],
    };
    assert!(
        store
            .waiting_candidates(&empty)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an empty scope lists nothing"
    );
}

/// MOD-69 plan D4: `open_permissions` lists the scope's pending requests of item runs whose owner
/// holds the run's lease live, with the item's key and the step's slot. An answered request, a
/// lapsed lease, an owner whose lapsed lease another took, and a chat run's request are absent.
pub(super) async fn open_permissions_list_live_pending_item_requests<S: WriteStore>(store: &S) {
    const CASE: &str = "open_permissions_list_live_pending_item_requests";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();

    // The live request, and an answered one on the same step and session.
    let (run, step) = leased_step(CASE, store, a, at).await;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the step runs"
    );
    let session = RelaySessionId::new();
    let live = parked(CASE, store, open_request(run, step, session, "req-1", a)).await;
    let answered = parked(CASE, store, open_request(run, step, session, "req-2", a)).await;
    assert_eq!(
        answer(CASE, store, answered, "allow-once").await,
        AnswerOutcome::Answered,
        "{CASE}: precondition: req-2 is answered"
    );

    // A request whose lease lapses, then is taken by another owner.
    let lapsing = minted(CASE, store, "lapsing").await;
    let run2 = claimed(CASE, store, lapsing, a, at).await;
    let step2 = running_step(CASE, store, run2, (0, 1, 0), at).await;
    parked(
        CASE,
        store,
        open_request(run2, step2, RelaySessionId::new(), "req-3", a),
    )
    .await;
    assert!(
        store
            .refresh_lease(run2, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease on the second run lapses"
    );
    let platform = platform_scope();
    let expected = vec![WaitingPermission {
        subject: WaitingSubject::Item {
            item: ids::HTUI_ANA_2,
            item_key: "ANA-2".to_owned(),
            key_prefix: "ANA".to_owned(),
            key_number: 2,
        },
        project: ids::PROJECT_HTUI,
        run_queued_at: run_row(CASE, store, run).await.queued_at,
        step_position: 0,
        step_attempt: 1,
        step_fanout_index: 0,
        step_fanned: false,
        phase_name: "implement".to_owned(),
        permission: permission_row(CASE, store, live).await,
    }];
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        expected,
        "{CASE}: a lapsed lease's request is not listed"
    );
    assert!(
        store
            .take_lease(run2, ids::BOX, b, TimeDelta::minutes(14))
            .await
            .expect(CASE),
        "{CASE}: B takes A's lapsed lease"
    );
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        expected,
        "{CASE}: A's request is not listed under B's live lease (owner match)"
    );

    // A chat run's request (blueprint A-12): the chat run admits a lease, but has no item.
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
        "{CASE}: precondition: A takes the chat run's free lease"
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
        store.open_permissions(&platform).await.expect(CASE),
        expected,
        "{CASE}: only the live pending item request is listed"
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
    let empty = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![],
    };
    assert_eq!(
        store.open_permissions(&empty).await.expect(CASE),
        vec![],
        "{CASE}: an empty scope lists nothing"
    );

    // MOD-69 review L1: a sibling at the same slot with a non-zero index fans it out, so the
    // index-0 step's row says so (the Runs pane labels it `/0`).
    running_step(CASE, store, run, (0, 1, 1), at).await;
    let fanned: Vec<WaitingPermission> = expected
        .into_iter()
        .map(|row| WaitingPermission {
            step_fanned: true,
            ..row
        })
        .collect();
    assert_eq!(
        store.open_permissions(&platform).await.expect(CASE),
        fanned,
        "{CASE}: candidate 0 of a fanned slot reads fanned"
    );
}

/// MOD-42 plan D1: both relay tables go with their run, so deleting the project takes its rows;
/// MOD-70 plan D1: so do the step's follow-up window and its follow-ups.
pub(super) async fn deleting_a_project_takes_its_relay_rows<S: WriteStore>(store: &S) {
    const CASE: &str = "deleting_a_project_takes_its_relay_rows";
    let a = Uuid::now_v7();
    let (run, step) = follow_up_step(CASE, store, a, seam_clock()).await;
    let id = parked(
        CASE,
        store,
        open_request(run, step, RelaySessionId::new(), "req-1", a),
    )
    .await;
    let session = window_of(CASE, store, run, step, a).await;
    let f = queued(CASE, store, follow_up(step, "use the smaller fixture")).await;
    assert_eq!(
        store
            .next_follow_up(step, session)
            .await
            .expect(CASE)
            .map(|q| q.id),
        Some(f),
        "{CASE}: precondition: the follow-up is pending"
    );
    let CancelRequest::Inserted(x) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first request writes a row");
    };
    assert_eq!(
        pending_ids(CASE, store, a, ids::BOX).await,
        vec![x],
        "{CASE}: precondition: the cancel is pending"
    );

    store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        store.permission(id).await.expect(CASE),
        None,
        "{CASE}: the request went with its run"
    );
    assert!(
        pending_ids(CASE, store, a, ids::BOX).await.is_empty(),
        "{CASE}: the cancel is listed no more"
    );
    // `pending_commands` joins the run, so it cannot see a leftover row; the compare-and-set
    // reads `run_command` by id and so can.
    not_found_on(
        CASE,
        store
            .resolve_command(x, RunCommandStatus::Applied, None)
            .await,
        "run_command",
        "resolving the cancel of a deleted run",
    );
    assert_eq!(
        store.next_follow_up(step, session).await.expect(CASE),
        None,
        "{CASE}: the window went with its run"
    );
    not_found_on(
        CASE,
        store.settle_follow_up(f, a, FollowUpSettle::Applied).await,
        "run_command",
        "settling the follow-up of a deleted run",
    );
}

// ------------------------------------------------------------------------------------------
// MOD-70 T0 (plan D1-D5, D9; blueprint B-3..B-5, B-13, B-14, B-19): follow-ups for engine steps.
// Every case but the first starts from `follow_up_step` (owner A, the fixture box, item
// `HTUI_ANA_2`, the step `running`); the first, which walks the refusal order from a step still
// `pending`, starts from `leased_step`. A second run comes from `other_follow_up_step`. The demo
// user and the fixture box are the sending actor. A box runs at most two claimed runs at once, so
// no case leases more than two.
// ------------------------------------------------------------------------------------------

/// MOD-70: `leased_step`, with the step moved `pending -> running`.
pub(super) async fn follow_up_step<S: WriteStore>(
    case: &str,
    store: &S,
    a: Uuid,
    at: DateTime<Utc>,
) -> (RunId, StepId) {
    let (run, step) = leased_step(case, store, a, at).await;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect(case),
        "{case}: pending -> running is a sanctioned move"
    );
    (run, step)
}

/// Opens `step`'s follow-up window for a fresh session under `owner`, and answers the session.
pub(super) async fn window_of<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    step: StepId,
    owner: Uuid,
) -> RelaySessionId {
    let session = RelaySessionId::new();
    assert!(
        store
            .open_follow_ups(run, step, session, owner)
            .await
            .expect(case),
        "{case}: the lease owner opens the step's window"
    );
    session
}

/// A follow-up of `step` with a fresh id, sent by the demo user from the fixture box.
pub(super) fn follow_up(step: StepId, text: &str) -> NewFollowUp {
    NewFollowUp {
        id: RunCommandId::new(),
        run_step_id: step,
        text: FollowUpText::new(text.to_owned()).expect("a follow-up fixture is prose"),
        issued_by: ids::USER,
        issued_box: ids::BOX,
    }
}

/// Enqueues `new` and answers its id, or a panic naming the case.
pub(super) async fn queued<S: WriteStore>(case: &str, store: &S, new: NewFollowUp) -> RunCommandId {
    let id = new.id;
    assert_eq!(
        store.request_follow_up(new).await.expect(case),
        FollowUpRequest::Queued(id),
        "{case}: the follow-up is queued under its own id"
    );
    id
}

/// What an enqueue of a fresh follow-up on `step` answers.
pub(super) async fn enqueue<S: WriteStore>(case: &str, store: &S, step: StepId) -> FollowUpRequest {
    store
        .request_follow_up(follow_up(step, "and run the linter too"))
        .await
        .expect(case)
}

/// MOD-70: a second run, of a fresh item (an item walks one run at a time), claimed by `owner`,
/// with a running step at `(0, 1, 0)`.
pub(super) async fn other_follow_up_step<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    at: DateTime<Utc>,
) -> (ItemId, RunId, StepId) {
    let item = minted(case, store, "follow-up").await;
    let run = claimed(case, store, item, owner, at).await;
    let step = running_step(case, store, run, (0, 1, 0), at).await;
    (item, run, step)
}

/// `step`'s row in the relay view of `item`, if it lists one.
pub(super) async fn view_in<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    step: StepId,
) -> Option<FollowUpView> {
    follow_ups_in(case, store, item)
        .await
        .into_iter()
        .find(|row| row.run_step_id == step)
}

/// The relay view's follow-ups of `HTUI_ANA_2`.
pub(super) async fn follow_ups_of<S: WriteStore>(case: &str, store: &S) -> Vec<FollowUpView> {
    follow_ups_in(case, store, ids::HTUI_ANA_2).await
}

/// The relay view's follow-ups of `item`.
pub(super) async fn follow_ups_in<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
) -> Vec<FollowUpView> {
    store.relay_view(item).await.expect(case).follow_ups
}

/// `step`'s listed row (item `HTUI_ANA_2`) has `id`, `status` and `resolution`, or a panic naming
/// the case.
pub(super) async fn assert_follow_up<S: WriteStore>(
    case: &str,
    store: &S,
    step: StepId,
    id: RunCommandId,
    status: RunCommandStatus,
    resolution: Option<&str>,
    what: &str,
) {
    assert_follow_up_in(
        case,
        store,
        (ids::HTUI_ANA_2, step),
        id,
        status,
        resolution,
        what,
    )
    .await;
}

/// `assert_follow_up` for a step of another item.
pub(super) async fn assert_follow_up_in<S: WriteStore>(
    case: &str,
    store: &S,
    (item, step): (ItemId, StepId),
    id: RunCommandId,
    status: RunCommandStatus,
    resolution: Option<&str>,
    what: &str,
) {
    let row = view_in(case, store, item, step)
        .await
        .unwrap_or_else(|| panic!("{case}: {what}: the step lists a follow-up"));
    assert_eq!(
        (row.id, row.status, row.resolution.as_deref()),
        (id, status, resolution),
        "{case}: {what}"
    );
    assert_eq!(
        row.resolved_at.is_some(),
        status != RunCommandStatus::Pending,
        "{case}: {what}: resolved_at is set exactly when the row resolved"
    );
}

/// MOD-70 plan D3: an enqueue that writes nothing is refused for the first guard it fails, in
/// the documented order: the step, the actor, a chat run, a judge, a step not running, a
/// pending cancel, a pending follow-up, no live executor under the window's owner (B-4), no
/// window, a closed window. Nothing a refusal answered was written.
pub(super) async fn a_follow_up_is_refused_in_the_documented_order<S: WriteStore>(store: &S) {
    const CASE: &str = "a_follow_up_is_refused_in_the_documented_order";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run_a, pending) = leased_step(CASE, store, a, at).await;
    let judge = running_step(CASE, store, run_a, (0, 1, -1), at).await;
    let nowin = running_step(CASE, store, run_a, (1, 1, 0), at).await;
    let main = running_step(CASE, store, run_a, (2, 1, 0), at).await;
    let closed = running_step(CASE, store, run_a, (3, 1, 0), at).await;
    window_of(CASE, store, run_a, main, a).await;
    let closed_session = window_of(CASE, store, run_a, closed, a).await;
    assert_eq!(
        store
            .close_follow_ups(closed, closed_session, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        0,
        "{CASE}: closing an empty window refuses nothing"
    );

    not_found_on(
        CASE,
        store
            .request_follow_up(follow_up(StepId::new(), "unknown"))
            .await,
        "run_step",
        "a follow-up of an unknown step",
    );
    let mut stranger = follow_up(pending, "who sent this");
    stranger.issued_by = UserId::new();
    constraint_with(
        CASE,
        store.request_follow_up(stranger).await,
        "",
        "an unknown user is refused before the step's status is read",
    );
    let mut elsewhere = follow_up(main, "from where");
    elsewhere.issued_box = BoxId::new();
    constraint_with(
        CASE,
        store.request_follow_up(elsewhere).await,
        "",
        "an unknown box is refused",
    );
    let checks = [
        (pending, FollowUpRefusal::NotRunning, "a pending step"),
        (judge, FollowUpRefusal::Judge, "a judge"),
        (
            nowin,
            FollowUpRefusal::NotStarted,
            "a running step without a window",
        ),
        (closed, FollowUpRefusal::SessionEnded, "a closed window"),
    ];
    for (step, refusal, what) in checks {
        assert_eq!(
            enqueue(CASE, store, step).await,
            FollowUpRequest::Refused(refusal),
            "{CASE}: {what}"
        );
    }
    assert!(
        follow_ups_of(CASE, store).await.is_empty(),
        "{CASE}: no refusal wrote a row"
    );
    let x = queued(CASE, store, follow_up(main, "use the smaller fixture")).await;
    let listed = follow_ups_of(CASE, store).await;
    assert_eq!(
        listed.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![x],
        "{CASE}: the open window admits one"
    );
    assert_eq!(
        enqueue(CASE, store, main).await,
        FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
        "{CASE}: a second one while the first is pending"
    );
    assert_eq!(
        follow_ups_of(CASE, store).await,
        listed,
        "{CASE}: the second enqueue wrote nothing"
    );

    assert!(
        matches!(
            cancel_of(CASE, store, run_a).await,
            CancelRequest::Inserted(_)
        ),
        "{CASE}: a pending cancel of run A"
    );
    let cancelled = follow_ups_of(CASE, store).await;
    assert_eq!(
        enqueue(CASE, store, judge).await,
        FollowUpRequest::Refused(FollowUpRefusal::Judge),
        "{CASE}: a judge before a pending cancel (3 before 5)"
    );
    assert_eq!(
        enqueue(CASE, store, nowin).await,
        FollowUpRequest::Refused(FollowUpRefusal::Cancelling),
        "{CASE}: a pending cancel before the window (5 before 7 and 8)"
    );

    let (item_b, run_b, windowed) = other_follow_up_step(CASE, store, a, at).await;
    let sibling = running_step(CASE, store, run_b, (1, 1, 0), at).await;
    window_of(CASE, store, run_b, windowed, a).await;
    assert!(
        store
            .refresh_lease(run_b, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease on run B lapses"
    );
    assert_eq!(
        enqueue(CASE, store, sibling).await,
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "{CASE}: no live executor before no window (7 before 8)"
    );
    assert_eq!(
        enqueue(CASE, store, windowed).await,
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "{CASE}: a lapsed lease under an open window"
    );
    assert!(
        store
            .take_lease(run_b, ids::BOX, b, TimeDelta::minutes(14))
            .await
            .expect(CASE),
        "{CASE}: B takes A's lapsed lease"
    );
    assert_eq!(
        enqueue(CASE, store, windowed).await,
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "{CASE}: a live lease of another owner is no executor of A's window (B-4)"
    );
    assert_eq!(
        enqueue(CASE, store, sibling).await,
        FollowUpRequest::Refused(FollowUpRefusal::NotStarted),
        "{CASE}: with a live lease and no window, the step has not started"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    assert_eq!(
        enqueue(CASE, store, chat.step_id).await,
        FollowUpRequest::Refused(FollowUpRefusal::ChatRun),
        "{CASE}: a chat's step"
    );
    assert_eq!(
        follow_ups_of(CASE, store).await,
        cancelled,
        "{CASE}: nothing a refusal answered was written"
    );
    assert!(
        follow_ups_in(CASE, store, item_b).await.is_empty(),
        "{CASE}: nor on run B"
    );
}

/// MOD-70 plan D1, D3: a step holds at most one pending follow-up; a second is refused and the
/// first stands. The limit is per step, not per run; once the first is settled, a new one is
/// admitted. Cancels stay one per run.
pub(super) async fn a_step_has_at_most_one_pending_follow_up<S: WriteStore>(store: &S) {
    const CASE: &str = "a_step_has_at_most_one_pending_follow_up";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, s1) = follow_up_step(CASE, store, a, at).await;
    let s2 = running_step(CASE, store, run, (1, 1, 0), at).await;
    let w1 = window_of(CASE, store, run, s1, a).await;
    window_of(CASE, store, run, s2, a).await;

    let x = queued(CASE, store, follow_up(s1, "use the smaller fixture")).await;
    let second = follow_up(s1, "and run the linter too");
    assert_eq!(
        store.request_follow_up(second).await.expect(CASE),
        FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
        "{CASE}: a second follow-up of the step"
    );
    assert_eq!(
        store.next_follow_up(s1, w1).await.expect(CASE),
        Some(QueuedFollowUp {
            id: x,
            text: "use the smaller fixture".to_owned(),
        }),
        "{CASE}: the first stands, with its text"
    );
    queued(CASE, store, follow_up(s2, "check the other crate")).await;
    assert_eq!(
        store
            .settle_follow_up(x, a, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Settled,
        "{CASE}: the executor takes the first"
    );
    let y = queued(CASE, store, follow_up(s1, "now the docs")).await;
    assert_ne!(y, x, "{CASE}: a new row, not the settled one");

    let CancelRequest::Inserted(c) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first cancel writes a row");
    };
    assert_eq!(
        cancel_of(CASE, store, run).await,
        CancelRequest::AlreadyPending(c),
        "{CASE}: cancels stay one per run beside follow-ups"
    );
}

/// MOD-70 plan D4, blueprint B-3, B-19: settling is a compare-and-set `pending -> applied |
/// refused` fenced on the run's lease owner alone. Another owner is `Fenced` and moves nothing;
/// a settled row is `NotPending`; an unknown id is `NotFound`, a cancel's id a `Constraint`. A
/// lapsed lease nobody took still lets its owner settle.
pub(super) async fn settling_a_follow_up_is_a_fenced_compare_and_set<S: WriteStore>(store: &S) {
    const CASE: &str = "settling_a_follow_up_is_a_fenced_compare_and_set";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, step) = follow_up_step(CASE, store, a, seam_clock()).await;
    let session = window_of(CASE, store, run, step, a).await;

    let x = queued(CASE, store, follow_up(step, "use the smaller fixture")).await;
    assert_eq!(
        store
            .settle_follow_up(x, b, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Fenced,
        "{CASE}: B does not hold the run"
    );
    assert_eq!(
        store
            .next_follow_up(step, session)
            .await
            .expect(CASE)
            .map(|q| q.id),
        Some(x),
        "{CASE}: the fenced settle moved nothing"
    );
    assert_eq!(
        store
            .settle_follow_up(x, a, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Settled,
        "{CASE}: A applies it"
    );
    assert_follow_up(
        CASE,
        store,
        step,
        x,
        RunCommandStatus::Applied,
        None,
        "applied, no resolution",
    )
    .await;
    assert_eq!(
        store.next_follow_up(step, session).await.expect(CASE),
        None,
        "{CASE}: nothing pending any more"
    );
    assert_eq!(
        store
            .settle_follow_up(x, a, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::NotPending,
        "{CASE}: a second settle"
    );
    not_found_on(
        CASE,
        store
            .settle_follow_up(RunCommandId::new(), a, FollowUpSettle::Applied)
            .await,
        "run_command",
        "settling an unknown row",
    );

    let y = queued(CASE, store, follow_up(step, "and run the linter too")).await;
    let refusal = executor_scrub_refusal("anthropic_api_key");
    assert_eq!(
        store
            .settle_follow_up(y, a, FollowUpSettle::Refused(refusal.clone()))
            .await
            .expect(CASE),
        SettleOutcome::Settled,
        "{CASE}: A refuses it"
    );
    assert_follow_up(
        CASE,
        store,
        step,
        y,
        RunCommandStatus::Refused,
        Some(&refusal),
        "refused with the executor's sentence",
    )
    .await;

    let z = queued(CASE, store, follow_up(step, "now the docs")).await;
    assert!(
        store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: A's lease lapses; nobody takes it"
    );
    assert_eq!(
        store
            .settle_follow_up(z, a, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Settled,
        "{CASE}: the owner fence is the owner alone (B-3)"
    );

    let CancelRequest::Inserted(c) = cancel_of(CASE, store, run).await else {
        panic!("{CASE}: the first cancel writes a row");
    };
    constraint_with(
        CASE,
        store.settle_follow_up(c, a, FollowUpSettle::Applied).await,
        "",
        "settling a cancel",
    );
}

/// MOD-70 plan D4, D6, blueprint B-5: closing a step's window refuses what is still queued on it
/// and stops admitting; a second close refuses nothing. A close by a superseded session changes
/// nothing; the current session's close does.
pub(super) async fn closing_the_window_refuses_what_is_still_queued<S: WriteStore>(store: &S) {
    const CASE: &str = "closing_the_window_refuses_what_is_still_queued";
    let a = Uuid::now_v7();
    let (run, step) = follow_up_step(CASE, store, a, seam_clock()).await;
    let s1 = window_of(CASE, store, run, step, a).await;
    let x = queued(CASE, store, follow_up(step, "use the smaller fixture")).await;
    assert_eq!(
        store
            .close_follow_ups(step, s1, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        1,
        "{CASE}: the close refuses the queued row"
    );
    assert_follow_up(
        CASE,
        store,
        step,
        x,
        RunCommandStatus::Refused,
        Some(FOLLOW_UP_SESSION_ENDED),
        "refused with the close's reason",
    )
    .await;
    assert_eq!(
        enqueue(CASE, store, step).await,
        FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
        "{CASE}: a closed window admits nothing"
    );
    assert_eq!(
        store
            .close_follow_ups(step, s1, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        0,
        "{CASE}: a second close refuses nothing"
    );

    let s2 = window_of(CASE, store, run, step, a).await;
    let y = queued(CASE, store, follow_up(step, "and run the linter too")).await;
    assert_eq!(
        store
            .close_follow_ups(step, s1, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        0,
        "{CASE}: the superseded session's close changes nothing (B-5)"
    );
    assert_follow_up(
        CASE,
        store,
        step,
        y,
        RunCommandStatus::Pending,
        None,
        "the new session's row is still pending",
    )
    .await;
    assert_eq!(
        store
            .next_follow_up(step, s2)
            .await
            .expect(CASE)
            .map(|q| q.id),
        Some(y),
        "{CASE}: and the new session still reads it"
    );
    assert_eq!(
        store
            .close_follow_ups(step, s2, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        1,
        "{CASE}: the current session's close refuses it"
    );
}

/// MOD-70 plan D4, blueprint B-3, B-6: opening a window for a new session refuses what an older
/// window left queued; an open by an owner that does not hold the run writes nothing. An unknown
/// step is `NotFound`, a step of another run a `Constraint`.
pub(super) async fn opening_a_window_refuses_an_older_windows_follow_up<S: WriteStore>(store: &S) {
    const CASE: &str = "opening_a_window_refuses_an_older_windows_follow_up";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, step) = follow_up_step(CASE, store, a, seam_clock()).await;
    let s1 = window_of(CASE, store, run, step, a).await;
    let x = queued(CASE, store, follow_up(step, "use the smaller fixture")).await;
    let s2 = window_of(CASE, store, run, step, a).await;
    assert_follow_up(
        CASE,
        store,
        step,
        x,
        RunCommandStatus::Refused,
        Some(FOLLOW_UP_SESSION_ENDED),
        "the older window's row is refused",
    )
    .await;
    assert_eq!(
        store.next_follow_up(step, s1).await.expect(CASE),
        None,
        "{CASE}: the older session reads nothing"
    );
    let y = queued(CASE, store, follow_up(step, "and run the linter too")).await;
    assert!(
        !store
            .open_follow_ups(run, step, RelaySessionId::new(), b)
            .await
            .expect(CASE),
        "{CASE}: B does not hold the run"
    );
    assert_follow_up(
        CASE,
        store,
        step,
        y,
        RunCommandStatus::Pending,
        None,
        "the fenced open refused nothing",
    )
    .await;
    assert_eq!(
        store
            .next_follow_up(step, s2)
            .await
            .expect(CASE)
            .map(|q| q.id),
        Some(y),
        "{CASE}: and left the window s2's"
    );
    not_found_on(
        CASE,
        store
            .open_follow_ups(run, StepId::new(), RelaySessionId::new(), a)
            .await,
        "run_step",
        "opening an unknown step's window",
    );
    let elsewhere = minted(CASE, store, "another run").await;
    let other = store
        .create_run(new_run(ids::PROJECT_HTUI, elsewhere, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let foreign = store
        .create_step(new_run_step(other, 0, 1, 0))
        .await
        .expect(CASE)
        .id;
    constraint_with(
        CASE,
        store
            .open_follow_ups(run, foreign, RelaySessionId::new(), a)
            .await,
        "",
        "opening a window on another run's step",
    );
}

/// MOD-70 plan D5, blueprint B-14: a cancel refuses every pending follow-up of its run, and only
/// of its run; the run then admits none.
pub(super) async fn a_cancel_refuses_the_runs_pending_follow_ups<S: WriteStore>(store: &S) {
    const CASE: &str = "a_cancel_refuses_the_runs_pending_follow_ups";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run_a, a1) = follow_up_step(CASE, store, a, at).await;
    let a2 = running_step(CASE, store, run_a, (1, 1, 0), at).await;
    let (item_b, run_b, b1) = other_follow_up_step(CASE, store, a, at).await;
    window_of(CASE, store, run_a, a1, a).await;
    window_of(CASE, store, run_a, a2, a).await;
    window_of(CASE, store, run_b, b1, a).await;
    let x1 = queued(CASE, store, follow_up(a1, "use the smaller fixture")).await;
    let x2 = queued(CASE, store, follow_up(a2, "and run the linter too")).await;
    let y = queued(CASE, store, follow_up(b1, "now the docs")).await;

    assert!(
        matches!(
            cancel_of(CASE, store, run_a).await,
            CancelRequest::Inserted(_)
        ),
        "{CASE}: run A's cancel"
    );
    for (step, id) in [(a1, x1), (a2, x2)] {
        assert_follow_up(
            CASE,
            store,
            step,
            id,
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_RUN_CANCELLED),
            "run A's row is refused with the cancel",
        )
        .await;
    }
    assert_follow_up_in(
        CASE,
        store,
        (item_b, b1),
        y,
        RunCommandStatus::Pending,
        None,
        "run B's row is untouched",
    )
    .await;
    assert_eq!(
        enqueue(CASE, store, a1).await,
        FollowUpRequest::Refused(FollowUpRefusal::Cancelling),
        "{CASE}: a cancelling run admits none"
    );
}

/// MOD-70 plan D5, I-9: `pending_commands` lists cancels only; a pending follow-up is never a
/// command a process applies.
pub(super) async fn pending_commands_list_cancels_only<S: WriteStore>(store: &S) {
    const CASE: &str = "pending_commands_list_cancels_only";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run_a, step_a) = follow_up_step(CASE, store, a, at).await;
    window_of(CASE, store, run_a, step_a, a).await;
    queued(CASE, store, follow_up(step_a, "use the smaller fixture")).await;
    assert!(
        pending_ids(CASE, store, a, ids::BOX).await.is_empty(),
        "{CASE}: a pending follow-up is not listed"
    );
    let CancelRequest::Inserted(c) = cancel_of(CASE, store, run_a).await else {
        panic!("{CASE}: the first cancel writes a row");
    };
    assert_eq!(
        pending_ids(CASE, store, a, ids::BOX).await,
        vec![c],
        "{CASE}: only the cancel is listed"
    );

    let (item_b, run_b, step_b) = other_follow_up_step(CASE, store, b, at).await;
    window_of(CASE, store, run_b, step_b, b).await;
    let y = queued(CASE, store, follow_up(step_b, "and run the linter too")).await;
    assert!(
        pending_ids(CASE, store, b, ids::BOX).await.is_empty(),
        "{CASE}: run B's pending follow-up is not listed under B's owner (I-9)"
    );
    assert_follow_up_in(
        CASE,
        store,
        (item_b, step_b),
        y,
        RunCommandStatus::Pending,
        None,
        "and is still pending",
    )
    .await;
}

/// MOD-70 plan D5, blueprint B-13: the relay view lists the newest follow-up of each step of the
/// item's non-terminal runs, the pending one first, in `(issued_at, id)` order; a terminal run's
/// are absent, and another item's are its own. `FollowUpView` has no text field: the text never
/// reaches a reader.
pub(super) async fn relay_view_lists_the_newest_follow_up_per_step_without_text<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "relay_view_lists_the_newest_follow_up_per_step_without_text";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run_a, step1) = follow_up_step(CASE, store, a, at).await;
    let step2 = running_step(CASE, store, run_a, (1, 1, 0), at).await;
    let s1 = window_of(CASE, store, run_a, step1, a).await;
    window_of(CASE, store, run_a, step2, a).await;
    let x = queued(CASE, store, follow_up(step1, "use the smaller fixture")).await;
    assert_eq!(
        store
            .close_follow_ups(step1, s1, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        1,
        "{CASE}: x is refused by the close"
    );
    let z = queued(CASE, store, follow_up(step2, "and run the linter too")).await;
    assert_eq!(
        store
            .settle_follow_up(z, a, FollowUpSettle::Applied)
            .await
            .expect(CASE),
        SettleOutcome::Settled,
        "{CASE}: z is applied"
    );
    window_of(CASE, store, run_a, step1, a).await;
    let y = queued(CASE, store, follow_up(step1, "now the docs")).await;

    let (item_b, run_b, step_b) = other_follow_up_step(CASE, store, a, at).await;
    window_of(CASE, store, run_b, step_b, a).await;
    let w = queued(CASE, store, follow_up(step_b, "check the other crate")).await;

    let listed = follow_ups_of(CASE, store).await;
    assert_eq!(
        listed.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![z, y],
        "{CASE}: one row per step, the pending one over the refused x, (issued_at, id) order"
    );
    assert!(
        !listed.iter().any(|row| row.id == x),
        "{CASE}: x is not the newest of its step"
    );
    let applied = &listed[0];
    assert_eq!(
        (
            applied.run_id,
            applied.run_step_id,
            applied.status,
            applied.resolution.as_deref(),
            applied.resolved_at.is_some(),
        ),
        (run_a, step2, RunCommandStatus::Applied, None, true),
        "{CASE}: the applied row reads back"
    );
    let pending = &listed[1];
    assert_eq!(
        (
            pending.run_id,
            pending.run_step_id,
            pending.status,
            pending.resolution.as_deref(),
            pending.resolved_at,
        ),
        (run_a, step1, RunCommandStatus::Pending, None, None),
        "{CASE}: the pending row reads back"
    );
    assert!(
        listed
            .windows(2)
            .all(|pair| { (pair[0].issued_at, pair[0].id) <= (pair[1].issued_at, pair[1].id) }),
        "{CASE}: (issued_at, id) order, got {listed:?}"
    );

    assert_eq!(
        follow_ups_in(CASE, store, item_b)
            .await
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![w],
        "{CASE}: run B's item lists run B's row, and only it"
    );
    store
        .finish_run(run_b, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    assert!(
        follow_ups_in(CASE, store, item_b).await.is_empty(),
        "{CASE}: a terminal run's follow-ups are not listed"
    );
    assert_eq!(
        follow_ups_of(CASE, store).await,
        listed,
        "{CASE}: run A's rows are unchanged"
    );
    assert!(
        store
            .relay_view(ids::HTUI_FEAT_1)
            .await
            .expect(CASE)
            .follow_ups
            .is_empty(),
        "{CASE}: an item without runs lists none"
    );
}

/// MOD-70 plan D9, blueprint B-3, F-22: closing a dropped walk's windows needs the run's lease
/// owner; another owner closes and refuses nothing. The owner's call closes every window of the
/// run and refuses every pending follow-up of it, and only of it; a second call refuses nothing.
pub(super) async fn closing_a_dropped_walks_windows_needs_the_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "closing_a_dropped_walks_windows_needs_the_lease";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run_a, a1) = follow_up_step(CASE, store, a, at).await;
    let a2 = running_step(CASE, store, run_a, (1, 1, 0), at).await;
    let a3 = running_step(CASE, store, run_a, (2, 1, 0), at).await;
    let (item_b, run_b, b1) = other_follow_up_step(CASE, store, a, at).await;
    for (run, step) in [(run_a, a1), (run_a, a2), (run_a, a3), (run_b, b1)] {
        window_of(CASE, store, run, step, a).await;
    }
    let x1 = queued(CASE, store, follow_up(a1, "use the smaller fixture")).await;
    let x2 = queued(CASE, store, follow_up(a2, "and run the linter too")).await;
    let y = queued(CASE, store, follow_up(b1, "now the docs")).await;

    assert_eq!(
        store
            .close_dropped_follow_ups(run_a, b, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        0,
        "{CASE}: B does not hold run A"
    );
    for (step, id) in [(a1, x1), (a2, x2)] {
        assert_follow_up(
            CASE,
            store,
            step,
            id,
            RunCommandStatus::Pending,
            None,
            "the fenced call refused nothing",
        )
        .await;
    }
    let x3 = queued(CASE, store, follow_up(a3, "check the other crate")).await;

    assert_eq!(
        store
            .close_dropped_follow_ups(run_a, a, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        3,
        "{CASE}: A's call refuses run A's three rows"
    );
    for (step, id) in [(a1, x1), (a2, x2), (a3, x3)] {
        assert_follow_up(
            CASE,
            store,
            step,
            id,
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED),
            "refused with the call's reason",
        )
        .await;
        assert_eq!(
            enqueue(CASE, store, step).await,
            FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
            "{CASE}: every window of run A is closed"
        );
    }
    assert_eq!(
        store
            .close_dropped_follow_ups(run_a, a, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect(CASE),
        0,
        "{CASE}: a second call refuses nothing"
    );
    assert_follow_up_in(
        CASE,
        store,
        (item_b, b1),
        y,
        RunCommandStatus::Pending,
        None,
        "run B's row is untouched",
    )
    .await;
}
