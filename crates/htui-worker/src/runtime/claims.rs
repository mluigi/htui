//! The `claims` topic of `runtime`.

use super::*;

/// M5 D84: once a task's run no longer walks — parked, finished, or gone — every run a refused
/// claim left `queued` in this process is claimed again ([`claim_queued`]).
pub(super) async fn retry_claims<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
) {
    let Some(run) = ctx.tag.run.get().copied() else {
        return;
    };
    if ctx
        .shared
        .queued
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
    {
        return;
    }
    // Only a run read to be resting frees anything. A failed read proves nothing, and treating it
    // as a rest would have a queued run's own failed retry retrigger itself for a whole outage.
    match ctx.host.run(run).await {
        Ok(Some(Run {
            status: RunStatus::Running | RunStatus::Queued,
            ..
        }))
        | Err(_) => return,
        Ok(_) => {}
    }
    claim_queued(ctx).await;
}

/// How often [`claim_queued`] reads whether a claim it is waiting on has admitted its run.
pub(super) const CLAIM_POLL: Duration = Duration::from_millis(20);

/// M5 D84, blueprint §8.6: every run a refused claim left `queued` in this process, claimed again
/// in `queued_at` order, each on a task of its own under its lock. A claim is decided — its task
/// ended, or its run read to be no longer `queued` — before the next one is tried, so an earlier
/// run is never overtaken for the scope a rested walk freed; the admitted run walks on its own
/// task. `Admitted` or a terminal run leaves the set; a second refusal puts it back.
pub(super) async fn claim_queued<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
) {
    let queued = std::mem::take(
        &mut *ctx
            .shared
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    for (queued_at, run) in queued {
        let (decided, undecided) = oneshot::channel::<()>();
        let retry = ctx.unaddressed("claim_retry");
        spawn_supervised(retry.clone(), reclaim(retry, run, queued_at, decided));
        tokio::select! {
            _ = undecided => {}
            () = left_the_queue(&ctx.host, run) => {}
        }
    }
}

/// Returns once `run` is read to be anything but `queued`, or cannot be read.
pub(super) async fn left_the_queue<H: htui_core::store::WorkerHost>(host: &H, run: RunId) {
    while let Ok(Some(Run {
        status: RunStatus::Queued,
        ..
    })) = host.run(run).await
    {
        tokio::time::sleep(CLAIM_POLL).await;
    }
}

/// One claim retry: the run's lock, then `claim` and its walk. Dropping `decided` — when the task
/// ends — tells [`claim_queued`] this claim no longer holds up the next.
pub(super) async fn reclaim<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    queued_at: DateTime<Utc>,
    decided: oneshot::Sender<()>,
) {
    let _decided = decided;
    ctx.tag(run).await;
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return;
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            ctx.shared.queue(queued_at, run);
            return ctx.refuse(message);
        }
    };
    // Blueprint B-7 (F-17): the claim queue claims too, so it honours I-1. The run leaves the
    // queue; the executing process's claim scan finds it.
    if !kit.role.executes(&kit.executor) {
        tracing::debug!(%run, "not this process's to claim on this box (I-1)");
        return;
    }
    if ctx.tag_run(&kit.writer, run).await.map(|row| row.status) != Some(RunStatus::Queued) {
        return;
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match walked(&walk, engine.claim(run)).await {
        None => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(outcome)) => ctx.done(outcome),
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Err(err @ EngineError::ClaimRefused { .. })) => {
            ctx.shared.queue(queued_at, run);
            tracing::debug!(%run, %err, "a queued run's claim was refused again");
        }
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
}

/// Plan D14, OQ-5: this box's queued rows join the claim queue in `(queued_at, id)` order and are
/// claimed through [`claim_queued`], each under its run lock, whichever process queued them. A
/// run this process is already working on (its own `StartRun` between `enqueue` and the lock, or
/// a claim retry) is skipped (blueprint B-9); what is left of that race is a wrong refusal
/// sentence on a TUI box, never a second claim. A row refused again (`SlotFull`, `Overlaps`) is
/// tried at every sweep (F-36, logged at `debug`).
pub(super) async fn claim_scan<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
) {
    let queued = match ctx.host.queued_runs_on_box(box_id).await {
        Ok(queued) => queued,
        Err(err) => {
            tracing::debug!(%err, "the claim scan could not list queued runs");
            return;
        }
    };
    let mut fed = false;
    for (run, queued_at) in queued {
        if ctx.shared.walks.is_live(run) {
            continue;
        }
        ctx.shared.queue(queued_at, run);
        fed = true;
    }
    if fed {
        claim_queued(ctx).await;
    }
}

/// MOD-42 review L-4: whether `err` says the run is no longer queued because a claim won the race
/// with a cancel that read it `queued` — a live lease elsewhere on this box, or a run executing
/// (or parked) rather than queued or terminal. MOD-125 M3 D6: a `stopped` run counts too, since
/// the engine answers `stopped` only for a run stopped on another box, whose cancel is that box's
/// to apply through the durable row. MOD-143 S13: a `waiting` run counts for the same reason (the
/// engine answers `waiting` only for a run waiting on another box), and so does the `LeaseHeld` or
/// `running` a wake that won the race leaves.
pub(super) fn lost_to_a_claim(err: &EngineError) -> bool {
    match err {
        EngineError::LeaseHeld { .. } => true,
        EngineError::RunStatus { status, .. } => {
            !matches!(*status, RunStatus::Queued) && !status.is_terminal()
        }
        _ => false,
    }
}
