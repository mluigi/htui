//! Follow-up rows: relay times, text clearing and the reaping of stale rows.

use super::*;

/// MOD-42 I-4: every time the relay writes is the handle's clock (`clock_timestamp()` on
/// Postgres), never a box's wall clock: opening, answering, applying and requesting a cancel
/// on a handle frozen at `t` stamp exactly `t`.
#[tokio::test]
async fn relay_times_are_the_handles_clock() {
    // A `TestClock` truncates to Postgres's digits, so `t` is read back through one.
    let t = TestClock::at(Utc::now() - TimeDelta::days(2)).now();
    let store = MemStore::demo().handle_at(t);
    let owner = Uuid::now_v7();
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, t, TimeDelta::minutes(5))
            .await
            .expect("the claim lands"),
        Claim::Admitted
    );
    let step = store
        .create_step(new_step(run, 0, 1, 0))
        .await
        .expect("the step is created")
        .id;
    let open = |request: &str| OpenPermission {
        id: PermissionId::new(),
        run_id: run,
        run_step_id: step,
        session: RelaySessionId::new(),
        request_id: request.to_owned(),
        tool_call_id: None,
        summary: None,
        options: vec![RelayOption {
            id: "allow-once".to_owned(),
            label: "Allow once".to_owned(),
            kind: RelayOptionKind::AllowOnce,
        }],
        owner,
    };
    let id = store
        .open_permission(open("req-1"))
        .await
        .expect("the request parks");
    assert_eq!(
        store
            .answer_permission(id, "allow-once", ids::USER, ids::BOX)
            .await
            .expect("the answer lands"),
        AnswerOutcome::Answered
    );
    assert!(
        store
            .apply_permission(id, owner)
            .await
            .expect("the apply lands")
            .is_some(),
        "the owner applies the answer"
    );
    let row = store
        .permission(id)
        .await
        .expect("read")
        .expect("the row exists");
    assert_eq!(row.created_at, t, "created_at is the handle's clock");
    assert_eq!(
        row.answered_at,
        Some(t),
        "answered_at is the handle's clock"
    );
    assert_eq!(
        row.resolved_at,
        Some(t),
        "resolved_at is the handle's clock"
    );

    // MOD-70 I-4: the window's and the follow-up's times are the handle's clock too.
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, t)
            .await
            .expect("the step runs")
    );
    let session = RelaySessionId::new();
    assert!(
        store
            .open_follow_ups(run, step, session, owner)
            .await
            .expect("the window opens")
    );
    let follow_up = NewFollowUp {
        id: crate::model::RunCommandId::new(),
        run_step_id: step,
        text: FollowUpText::new("use the smaller fixture".to_owned()).expect("prose"),
        issued_by: ids::USER,
        issued_box: ids::BOX,
    };
    let queued = follow_up.id;
    assert_eq!(
        store
            .request_follow_up(follow_up)
            .await
            .expect("the follow-up is written"),
        FollowUpRequest::Queued(queued)
    );
    assert_eq!(
        store
            .settle_follow_up(queued, owner, FollowUpSettle::Applied)
            .await
            .expect("the settle lands"),
        SettleOutcome::Settled
    );
    assert_eq!(
        store
            .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("the close lands"),
        0
    );
    let windows = store.follow_up_windows();
    assert_eq!(
        windows
            .iter()
            .map(|w| (w.opened_at, w.closed_at))
            .collect::<Vec<_>>(),
        vec![(t, Some(t))],
        "opened_at and closed_at are the handle's clock"
    );
    let rows = store.follow_up_rows();
    assert_eq!(
        rows.iter()
            .map(|(row, _)| (row.issued_at, row.resolved_at))
            .collect::<Vec<_>>(),
        vec![(t, Some(t))],
        "a follow-up's issued_at and resolved_at are the handle's clock"
    );

    assert!(matches!(
        store
            .request_cancel(run, ids::USER, ids::BOX)
            .await
            .expect("the cancel is written"),
        CancelRequest::Inserted(_)
    ));
    let commands = store.pending_commands(owner, ids::BOX).await.expect("read");
    assert_eq!(
        commands.iter().map(|row| row.issued_at).collect::<Vec<_>>(),
        vec![t],
        "issued_at is the handle's clock"
    );

    // No trait method reads a resolved command back, so the stored outcome is read here.
    let cancel = commands[0].id;
    assert!(
        store
            .resolve_command(
                cancel,
                RunCommandStatus::Refused,
                Some("the run is already done".to_owned())
            )
            .await
            .expect("the resolve lands"),
        "the pending cancel is refused"
    );
    let resolved = store
        .command_rows()
        .into_iter()
        .find(|row| row.id == cancel)
        .expect("the command row survives its resolution");
    assert_eq!(
        (
            resolved.status,
            resolved.resolution.as_deref(),
            resolved.resolved_at
        ),
        (
            RunCommandStatus::Refused,
            Some("the run is already done"),
            Some(t)
        ),
        "the resolution is stored, and resolved_at is the handle's clock"
    );
}

/// MOD-70 I-5, blueprint B-1: a follow-up's text is stored exactly while the row is pending.
/// One row is resolved by each path that resolves one — the executor's two settles, a close,
/// a superseding open, a cancel, a dropped walk's close and `resolve_command` — and every one
/// of them drops the text; the row left pending keeps it.
#[tokio::test]
async fn a_follow_ups_text_is_cleared_on_every_resolution() {
    let store = MemStore::demo();
    let owner = Uuid::now_v7();
    let at = Utc::now();
    let leased = |item: ItemId| {
        let store = &store;
        async move {
            let run = store
                .create_run(graph_run(item, ids::PROJECT_HTUI, Vec::new()))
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
            run
        }
    };
    let running = |run: RunId, position: i32| {
        let store = &store;
        async move {
            let step = store
                .create_step(new_step(run, position, 1, 0))
                .await
                .expect("the step is created")
                .id;
            assert!(
                store
                    .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
                    .await
                    .expect("the step runs")
            );
            let session = RelaySessionId::new();
            assert!(
                store
                    .open_follow_ups(run, step, session, owner)
                    .await
                    .expect("the window opens")
            );
            (step, session)
        }
    };
    let queue = |step: StepId| {
        let store = &store;
        async move {
            let new = NewFollowUp {
                id: crate::model::RunCommandId::new(),
                run_step_id: step,
                text: FollowUpText::new("use the smaller fixture".to_owned()).expect("prose"),
                issued_by: ids::USER,
                issued_box: ids::BOX,
            };
            let id = new.id;
            assert_eq!(
                store.request_follow_up(new).await.expect("the enqueue"),
                FollowUpRequest::Queued(id)
            );
            id
        }
    };
    let other = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "follow-up".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    let run_a = leased(ids::HTUI_ANA_2).await;
    let run_b = leased(other).await;

    let (s1, _) = running(run_a, 0).await;
    let applied = queue(s1).await;
    assert_eq!(
        store
            .settle_follow_up(applied, owner, FollowUpSettle::Applied)
            .await
            .expect("settle"),
        SettleOutcome::Settled
    );
    let (s2, _) = running(run_a, 1).await;
    let refused = queue(s2).await;
    assert_eq!(
        store
            .settle_follow_up(
                refused,
                owner,
                FollowUpSettle::Refused(executor_scrub_refusal("anthropic_api_key"))
            )
            .await
            .expect("settle"),
        SettleOutcome::Settled
    );
    let (s3, w3) = running(run_a, 2).await;
    queue(s3).await;
    assert_eq!(
        store
            .close_follow_ups(s3, w3, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("close"),
        1
    );
    let (s4, _) = running(run_a, 3).await;
    queue(s4).await;
    assert!(
        store
            .open_follow_ups(run_a, s4, RelaySessionId::new(), owner)
            .await
            .expect("the superseding open")
    );
    let (s5, _) = running(run_a, 4).await;
    let resolved = queue(s5).await;
    assert!(
        store
            .resolve_command(
                resolved,
                RunCommandStatus::Refused,
                Some("by hand".to_owned())
            )
            .await
            .expect("resolve")
    );
    let (s6, _) = running(run_a, 5).await;
    queue(s6).await;
    assert!(matches!(
        store
            .request_cancel(run_a, ids::USER, ids::BOX)
            .await
            .expect("the cancel"),
        CancelRequest::Inserted(_)
    ));
    let (b1, _) = running(run_b, 0).await;
    queue(b1).await;
    assert_eq!(
        store
            .close_dropped_follow_ups(run_b, owner, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("the dropped walk's close"),
        1
    );
    let (b2, _) = running(run_b, 1).await;
    let pending = queue(b2).await;

    let rows = store.follow_up_rows();
    assert_eq!(rows.len(), 8, "one row per path and the pending one");
    for (row, stored) in rows {
        assert_eq!(
            stored,
            row.id == pending,
            "the text is stored exactly while the row is pending, got {row:?}"
        );
        assert_eq!(
            row.status == RunCommandStatus::Pending,
            row.id == pending,
            "only the last row is pending, got {row:?}"
        );
    }
}

/// MOD-11 OQ-3: a `running` row whose claimant stopped beating holds its slot until the next
/// claim of its `(box, class)` sees the heartbeat older than [`COMMAND_STALE_AFTER`]; that
/// claim fails it with [`reaped_note`] and admits the next row. Exactly the stale-after bound
/// is not yet stale, a beat moves the bound, and another class's row is not touched.
/// Postgres's half: `pg_criteria.rs::a_stale_heartbeat_is_reaped_by_the_next_claim`.
///
/// [`COMMAND_STALE_AFTER`]: crate::store::traits::COMMAND_STALE_AFTER
/// [`reaped_note`]: crate::store::traits::reaped_note
#[tokio::test]
async fn a_stale_running_row_is_reaped_by_the_next_claim() {
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let clock = Arc::new(TestClock::at(t0));
    let store = MemStore::demo().with_clock(clock.clone());
    let row = |class: &str, at| NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: class.to_owned(),
        command: format!("make {class}"),
        cwd: "/srv".to_owned(),
        status: CommandRunStatus::Queued,
        exit_code: None,
        output: None,
        queued_at: at,
        started_at: None,
        finished_at: None,
    };
    let stuck = row("build", t0);
    let next = row("build", t0 + TimeDelta::seconds(1));
    let other = row("test", t0 + TimeDelta::seconds(2));
    for new in [&stuck, &next, &other] {
        store.enqueue_command(new.clone()).await.expect("queued");
    }
    let gone = Uuid::now_v7();
    let alive = Uuid::now_v7();
    assert!(
        store
            .claim_command(stuck.id, gone, 1)
            .await
            .expect("claim")
            .is_some()
    );
    assert!(
        store
            .claim_command(other.id, alive, 1)
            .await
            .expect("claim")
            .is_some()
    );
    assert_eq!(
        store.claim_command(next.id, alive, 1).await.expect("claim"),
        None,
        "the stuck row holds the one build slot"
    );

    clock.advance(crate::store::traits::COMMAND_STALE_AFTER);
    assert_eq!(
        store.claim_command(next.id, alive, 1).await.expect("claim"),
        None,
        "exactly three beats old is not yet stale"
    );
    assert!(
        store.beat_command(stuck.id, gone).await.expect("beat"),
        "a beat at the bound keeps the row alive"
    );
    clock.advance(crate::store::traits::COMMAND_STALE_AFTER);
    assert_eq!(
        store.claim_command(next.id, alive, 1).await.expect("claim"),
        None,
        "the beat moved the bound"
    );

    clock.advance(TimeDelta::seconds(1));
    let admitted = store.claim_command(next.id, alive, 1).await.expect("claim");
    assert_eq!(
        admitted.map(|row| (row.id, row.status)),
        Some((next.id, CommandRunStatus::Running)),
        "past the bound the stuck row is reaped and the next admitted"
    );
    let rows = store.command_runs(ids::STEP_R2_PRD).await.expect("rows");
    let reaped = rows.iter().find(|row| row.id == stuck.id).expect("stuck");
    assert_eq!(
        (reaped.status, reaped.finished_at, reaped.output.clone()),
        (
            CommandRunStatus::Failed,
            Some(clock.now()),
            Some(crate::store::traits::reaped_note())
        ),
        "failed, finished at the reaping claim, with the note"
    );
    assert!(
        !store.beat_command(stuck.id, gone).await.expect("beat"),
        "the reaped claimant's next beat answers false: its executor kills the child"
    );
    assert!(
        !store
            .finish_command(stuck.id, gone, CommandRunStatus::Done, Some(0), None)
            .await
            .expect("finish"),
        "and its finish lands nothing"
    );
    let untouched = rows.iter().find(|row| row.id == other.id).expect("other");
    assert_eq!(
        untouched.status,
        CommandRunStatus::Running,
        "another class's row is not reaped by a build claim, stale as it is"
    );
}

/// MOD-11 OQ-3 for a `queued` row (R-3): a row whose waiter died — a host killed outright, a
/// call dropped before its guard existed, a cancel the store refused — would stand first in
/// its `(box, class)` line for ever, so `enqueue_command` stamps its heartbeat and every
/// claim of it beats it. The next claim of the pair that sees a `queued` row's heartbeat
/// older than [`COMMAND_STALE_AFTER`] cancels it with [`reaped_note`]; a waiter that keeps
/// asking is never reaped, and the asking row's own beat comes before the reap.
/// Postgres's half: `pg_criteria.rs::an_orphaned_queued_row_is_reaped_by_the_next_claim`.
///
/// [`COMMAND_STALE_AFTER`]: crate::store::traits::COMMAND_STALE_AFTER
/// [`reaped_note`]: crate::store::traits::reaped_note
#[tokio::test]
async fn an_orphaned_queued_row_is_reaped_by_the_next_claim() {
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let clock = Arc::new(TestClock::at(t0));
    let store = MemStore::demo().with_clock(clock.clone());
    let row = |at| NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "build".to_owned(),
        command: "make".to_owned(),
        cwd: "/srv".to_owned(),
        status: CommandRunStatus::Queued,
        exit_code: None,
        output: None,
        queued_at: at,
        started_at: None,
        finished_at: None,
    };
    let orphan = row(t0);
    let waiting = row(t0 + TimeDelta::seconds(1));
    let next = row(t0 + TimeDelta::seconds(2));
    for new in [&orphan, &waiting, &next] {
        store.enqueue_command(new.clone()).await.expect("queued");
    }
    let claimant = Uuid::now_v7();
    assert_eq!(
        store
            .claim_command(next.id, claimant, 1)
            .await
            .expect("claim"),
        None,
        "the orphan stands first in line"
    );

    clock.advance(crate::store::traits::COMMAND_STALE_AFTER);
    assert_eq!(
        store
            .claim_command(next.id, claimant, 1)
            .await
            .expect("claim"),
        None,
        "exactly three beats after its enqueue the orphan is not yet stale"
    );
    assert_eq!(
        store
            .claim_command(waiting.id, Uuid::now_v7(), 1)
            .await
            .expect("claim"),
        None,
        "the waiting row asks, which beats it"
    );

    clock.advance(TimeDelta::seconds(1));
    assert_eq!(
        store
            .claim_command(next.id, claimant, 1)
            .await
            .expect("claim"),
        None,
        "past the bound the orphan is reaped, and the waiter that kept asking is next"
    );
    let rows = store.command_runs(ids::STEP_R2_PRD).await.expect("rows");
    let status = |id| rows.iter().find(|row| row.id == id).expect("row").clone();
    let reaped = status(orphan.id);
    assert_eq!(
        (reaped.status, reaped.finished_at, reaped.output),
        (
            CommandRunStatus::Cancelled,
            Some(clock.now()),
            Some(crate::store::traits::reaped_note())
        ),
        "the orphan is cancelled, finished at the reaping claim, with the note"
    );
    assert_eq!(
        status(waiting.id).status,
        CommandRunStatus::Queued,
        "the asking waiter is untouched"
    );
    assert!(
        store
            .claim_command(waiting.id, Uuid::now_v7(), 1)
            .await
            .expect("claim")
            .is_some(),
        "and is admitted next"
    );
    assert!(
        matches!(
            store.claim_command(orphan.id, Uuid::now_v7(), 1).await,
            Err(StoreError::Constraint(_))
        ),
        "the reaped row is no longer claimable"
    );
}
