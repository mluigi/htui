//! The `tasks` topic of `runtime`.

use super::*;

/// Where a command's walk rested, when it walked.
pub(super) fn rest_of(outcome: &CommandOutcome) -> Option<Rest> {
    match outcome {
        CommandOutcome::Started { rest, .. }
        | CommandOutcome::Answered { rest }
        | CommandOutcome::Retried { rest, .. }
        | CommandOutcome::Selected { rest }
        | CommandOutcome::Cancelled { rest }
        | CommandOutcome::Promoted { rest, .. }
        | CommandOutcome::Accepted { rest } => Some(rest.clone()),
        CommandOutcome::Unblocked { rest, .. } => rest.clone(),
        CommandOutcome::ClosedOut { .. } | CommandOutcome::CollectRequested { .. } => None,
    }
}

/// `work`, unless the task's token is cancelled first: the walk future is dropped then (M5 D86).
pub(super) async fn walked<T>(walk: &WalkToken, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        out = work => Some(out),
        () = walk.token.cancelled() => None,
    }
}

/// Spawns one request's task, supervised and tracked. `live` is the loop's [`LiveChats`] when the
/// request was served (D212).
pub(super) fn spawn_task<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    request: OrchRequest,
    live: LiveChats,
) {
    let work = run_request(ctx.clone(), request, live);
    spawn_supervised(ctx, work);
}

/// D158: every task runs inside a supervisor. A task that panicked has its run marked dead — the
/// next sweep releases and adopts it (R-12) — and its request answered once with
/// [`WALK_PANICKED`]. Whatever the end, this process's refused claims are then retried when the
/// task's run no longer walks (M5 D84).
///
/// Only the supervisor is tracked, and dropping a `JoinHandle` detaches its task rather than
/// cancelling it: the supervisor therefore aborts the work when it is itself aborted, so
/// `settle` and `shutdown` stop the walk and not only the task watching it.
pub(super) fn spawn_supervised<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    work: impl Future<Output = ()> + Send + 'static,
) {
    /// Aborts the work's task when the supervisor is dropped; a no-op once the work has ended.
    struct AbortOnDrop(tokio::task::AbortHandle);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    // The UI is gone: nothing new starts, and the request, if any, is answered once.
    if ctx.shared.walks.closed() {
        return ctx.refuse(PREEMPTED.to_owned());
    }
    let shared = Arc::clone(&ctx.shared);
    let tag = Arc::clone(&ctx.tag);
    let handle = tokio::spawn(async move {
        let inner = tokio::spawn(work);
        let _abort = AbortOnDrop(inner.abort_handle());
        if let Err(err) = inner.await
            && err.is_panic()
        {
            if let Some(run) = ctx.tag.run.get() {
                ctx.shared.dead_walks.mark(*run);
                // MOD-41 review R-2 (OQ-6): a panic is a failed resume too, so the resume the next
                // sweep's adoption spawns waits out the run's backoff.
                if ctx.shared.role == Role::Worker {
                    ctx.shared.step_backoff(*run);
                }
            }
            tracing::error!(run = ?ctx.tag.run.get(), "a run task panicked; the next sweep adopts its run");
            ctx.refuse(WALK_PANICKED.to_owned());
        }
        // Before the queue is looked at, so a claim refused meanwhile sees the count move.
        ctx.shared.ended.fetch_add(1, Ordering::SeqCst);
        // MOD-12 D8: before the retry, so the queue's next admission and this process's refused
        // claims meet in one sweep when they can.
        wake_on_rest(&ctx).await;
        retry_claims(&ctx).await;
    });
    shared.track(tag, handle);
}

/// D190's one-sweep-at-a-time task (MOD-12 D8: callable from a task's tail). A sweep asked for
/// while one runs is not dropped: `sweep_again` makes the running one go round once more. A wake
/// landing between the loop's last look at `sweep_again` and the claim's release is not lost
/// either (review L2, closing blueprint H-8's gap): the guard looks again after it releases the
/// claim and asks for one more sweep here, whose own claim and close checks keep it to one sweep
/// at a time and none after shutdown. Nor is a wake whose claim fails just before that release
/// but whose `sweep_again` lands after the guard's look (review G2): having published the flag,
/// the loser tries the claim once more, so either the holder had not yet released it (and its
/// guard's look, ordered after that try, sees the flag) or this call takes it and sweeps.
pub(super) fn spawn_sweep<H: htui_core::store::WorkerHost, P: ReplySink>(
    shared: &Arc<Shared<P>>,
    host: &H,
    sink: &P,
) {
    if host.writer().is_none() || shared.walks.closed() {
        return;
    }
    if shared
        .sweeping
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        shared.sweep_again.store(true, Ordering::SeqCst);
        // Review G2: a holder that released between the failed claim and the store above has
        // already looked at `sweep_again`; this second try takes its claim, and the sweep it
        // starts spends the flag on its loop's first look.
        if shared
            .sweeping
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
    }
    shared.publisher.wire(sink);
    let ctx = TaskCtx {
        shared: Arc::clone(shared),
        host: host.clone(),
        sink: sink.clone(),
        addr: None,
        name: "sweep",
        tag: Arc::default(),
    };
    let tag = Arc::clone(&ctx.tag);
    let handle = tokio::spawn(async move {
        /// Frees the one-sweep-at-a-time claim however the sweep ends, then (review L2) sweeps
        /// again when asked to after the loop's last look. The claim it frees is always its own
        /// task's: the task exists only because [`spawn_sweep`]'s CAS took it, and nothing else
        /// releases it. A wake it hands on that loses the CAS to another sweep sets
        /// `sweep_again` there, so that sweep goes round once more instead.
        struct Swept<H: htui_core::store::WorkerHost, P: ReplySink>(TaskCtx<H, P>);
        impl<H: htui_core::store::WorkerHost, P: ReplySink> Drop for Swept<H, P> {
            fn drop(&mut self) {
                let ctx = &self.0;
                ctx.shared.sweeping.store(false, Ordering::SeqCst);
                // Off a runtime (a runtime's own teardown) nothing may spawn, and a panic here
                // would abort the process mid-unwind.
                if ctx.shared.sweep_again.swap(false, Ordering::SeqCst)
                    && tokio::runtime::Handle::try_current().is_ok()
                {
                    spawn_sweep(&ctx.shared, &ctx.host, &ctx.sink);
                }
            }
        }
        let swept = Swept(ctx);
        loop {
            Box::pin(sweep_once(swept.0.clone())).await;
            if !swept.0.shared.sweep_again.swap(false, Ordering::SeqCst) {
                break;
            }
        }
    });
    shared.track(tag, handle);
}

/// MOD-12 D8: a walk of this process that rested may have freed a slot. When this box's queue
/// runs, a sweep is asked for now rather than at the next tick (the lease period, 120 s, on a
/// TUI box). Only a task whose run is read to be at rest (not `queued`, not `running`) asks, so
/// a refused claim, which leaves its run `queued`, never loops; nothing without the claim scan.
/// MOD-143 S13: a run that rested `waiting` asks whatever the batch, so its queued child runs are
/// claimed now.
pub(super) async fn wake_on_rest<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
) {
    if !ctx.shared.claim_scan {
        return;
    }
    let Some(run) = ctx.tag.run.get().copied() else {
        return;
    };
    match ctx.host.run(run).await {
        Ok(
            Some(Run {
                status: RunStatus::Running | RunStatus::Queued,
                ..
            })
            | None,
        )
        | Err(_) => return,
        // MOD-143 S13: a parent that rested `waiting` just queued its child runs; the sweep
        // claims them now, batch or not, rather than at the next tick.
        Ok(Some(Run {
            status: RunStatus::Waiting,
            ..
        })) => {
            spawn_sweep(&ctx.shared, &ctx.host, &ctx.sink);
            return;
        }
        Ok(Some(_)) => {}
    }
    let Ok(box_id) = registered_box(&ctx.host).await else {
        return;
    };
    if let Ok(Some(_)) = ctx.host.open_batch_of(box_id).await {
        spawn_sweep(&ctx.shared, &ctx.host, &ctx.sink);
    }
}
