//! The `walking` topic of `runtime`.

use super::*;

/// MOD-125 M3 D8: one stopped run's resume, [`resumed`]'s walk without adoption's backoff, dead-walk
/// mark and shutdown release (a resume retakes no lease until its CAS). The walk's token is minted
/// before the lock, so a stop or a cancel reaches it through `is_live` and the graceful preempt.
/// `Engine::resume_stopped` takes the lease with its `stopped -> running` CAS and walks the run
/// to rest; a refused CAS (a cancel or a second stop won, or another box executes it) writes
/// nothing and publishes nothing.
pub(super) async fn resume_walk<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    _in_flight: ResumeInFlight<P>,
) {
    ctx.tag(run).await;
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return;
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match walked(&walk, engine.resume_stopped(run)).await {
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        None | Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(None)) => {}
        Some(Ok(Some(rest))) => ctx.publish(Some(run), FrameKind::Rested(rest)),
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
}

/// MOD-143 S13: one waiting run's wake, [`resume_walk`]'s shape over `Engine::wake_waiting`: its
/// `waiting -> running` CAS takes the lease, and the run walks to rest. A refused CAS (a child
/// still live, a cancel pending, the workspace stopped, the box full, or another wake won) writes
/// nothing and publishes nothing.
pub(super) async fn wake_walk<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    _in_flight: WakeInFlight<P>,
) {
    ctx.tag(run).await;
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return;
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match walked(&walk, Box::pin(engine.wake_waiting(run))).await {
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        None | Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(None)) => {}
        Some(Ok(Some(rest))) => ctx.publish(Some(run), FrameKind::Rested(rest)),
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
}

/// MOD-125 M2 D4: one run's workspace stop. A live walk of the run is preempted through the
/// cancel seam — `Cancel { grace }`, graceful = the runtime's cancel grace, forced = zero — and its
/// token drops at grace + [`STOP_SLACK`]; the walk publishes its own `PREEMPTED` and runs
/// `abandoned`. Then, under the run's lock (taken directly, not through a walk token, so an
/// escalation's `preempt` reaches only the walk, blueprint F10), `Engine::settle_stop` — unless a
/// cancel of the run is pending by then: D4's pending cancel wins, and a cancel requested while
/// the stop waited out its grace is not in the poll's listing F9 skips on, so the task reads the
/// same rows (`pending_commands(owner, box)`) and leaves the run to it here. A run leased here
/// with no live walk goes straight to the settle. Every failure is logged and the
/// `workspace_stop` row stays (review L-1): while this process still holds the run's lease (no
/// walk was live, so nothing gave it back) the next poll lists the run again; once the lease was
/// given back (by the abandoned or preempted walk, or by `settle_stop`'s own leased window on an
/// error) `pending_stops` no longer lists it and the sweep's `adopt_runs` settles it instead
/// (M1 D6).
pub(super) async fn stop_walk<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    mode: StopMode,
    _in_flight: StopInFlight<P>,
) {
    let _ = ctx.tag.run.set(run);
    if ctx.shared.walks.is_live(run) {
        let grace = match mode {
            StopMode::Graceful => ctx.shared.cancel_grace,
            StopMode::Forced => Duration::ZERO,
        };
        ctx.shared
            .walks
            .preempt_gracefully(run, grace, STOP_SLACK)
            .await;
    }
    let guard = ctx.shared.locks.lock(run).await;
    if ctx.shared.walks.closed() {
        return;
    }
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            tracing::warn!(%run, %message, "a stop could not build its engine; the next poll or the sweep settles it");
            return;
        }
    };
    match htui_core::store::WorkerStore::pending_commands(&kit.writer, ctx.shared.owner, kit.box_id)
        .await
    {
        Ok(rows) if rows.iter().any(|row| row.run_id == run) => {
            tracing::debug!(%run, "a cancel of the run is pending: the stop leaves the run to it");
            return;
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(%run, %err, "a stop could not read the pending cancels; the next poll or the sweep settles it");
            return;
        }
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match Box::pin(engine.settle_stop(run)).await {
        Ok(true) => {
            // D3: the line is the stop's only record of its mode, so it names the mode applied:
            // `forced` once an escalation reached the walk, though this task was spawned graceful.
            let mode = ctx.shared.stop_mode(run).unwrap_or(mode);
            tracing::info!(%run, %mode, "run {run} stopped ({mode})");
        }
        Ok(false) => {
            tracing::debug!(%run, "the stop found the run no longer running under this process");
        }
        Err(err) => {
            tracing::warn!(%run, %err, "settling a stop failed; the next poll or the sweep settles it")
        }
    }
    drop(guard);
}

/// MOD-125 M2 D7: the refusal of a walking command on `row`, when its workspace is stopped. It
/// fails closed (review L-3): a row that could not be read refuses with [`RUN_UNREADABLE`], and a
/// store failure on the stop read refuses in its own words. A run with no workspace is never
/// refused.
pub(super) async fn stopped_workspace_refusal<H: htui_core::store::WorkerHost>(
    host: &H,
    writer: &H::Store,
    row: Option<&Run>,
) -> Option<String> {
    let Some(row) = row else {
        return Some(RUN_UNREADABLE.to_owned());
    };
    let workspace = row.workspace_id?;
    match htui_core::store::WorkerStore::workspace_stop(writer, workspace).await {
        Ok(None) => None,
        Ok(Some(_)) => {
            let slug = host.workspaces().await.ok().and_then(|all| {
                all.into_iter()
                    .find(|ws| ws.workspace_id == workspace)
                    .map(|ws| ws.slug)
            });
            Some(workspace_is_stopped(
                slug.as_deref().unwrap_or(&workspace.to_string()),
            ))
        }
        Err(err) => Some(err.to_string()),
    }
}

/// `Unblock` (D161): a reopen needs no run; the follow and resume cases lock the run they name
/// and check the case again under the lock (§8.6). A landing retry (MOD-133 M2 E6) takes no run
/// lock either: its reset is a compare-and-set on `refused` of exactly the run the case named, and
/// the run's walk token, held across the reset and the land, keeps the sweep's land arm off it.
/// After the answer, a process that executes the box lands the reset records at once, in this
/// same task ([`executes_this_box`]); any other process leaves them to the executing one's sweep.
pub(super) async fn unblock<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    item: ItemId,
) {
    let _ = ctx.tag.item.set(item);
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    let case = match engine.unblock_case(item).await {
        Ok(case) => case,
        Err(err) => return ctx.refuse(err.to_string()),
    };
    // Plan D9: the resume case walks; the engine's `Tails` hands it back on a `worker` box.
    if matches!(case, UnblockCase::Resume(_))
        && let Some(refusal) = kit.walking_refusal()
    {
        return ctx.refuse(refusal);
    }
    let run = match case {
        UnblockCase::Reopen => {
            return match engine.dispatch(Command::Unblock { item }).await {
                Ok(outcome) => ctx.done(outcome),
                Err(err) => ctx.refuse(err.to_string()),
            };
        }
        UnblockCase::RetryLanding(run) => {
            // MOD-133 M2 R1 (F1): the run counts as live in this process's walks from before the
            // reset to after the land, as a walk's own land does: the sweep's land arm skips a
            // live run, so it never takes the reset record while this task pushes it under the
            // same lease owner.
            let walk = ctx.shared.walks.child(run);
            // F3: exactly the run the case named, with no second derivation, which a concurrent
            // write could have moved to a case that needs the run lock. A stale press (nothing
            // `refused` any more) is the engine's `nothing_is_refused` refusal.
            if let Err(err) = engine.retry_landing(item, run).await {
                return ctx.refuse(err.to_string());
            }
            ctx.done(CommandOutcome::Unblocked {
                item,
                case,
                rest: None,
            });
            // The answer is sent; the engine borrows `kit`, so the landing stays in this task.
            if executes_this_box(&ctx).await
                && let Err(err) = Box::pin(engine.land(Some(run))).await
            {
                tracing::warn!(%run, %err, "landing the retried run failed; the sweep retries it");
            }
            drop(walk);
            return;
        }
        UnblockCase::FollowRun(run) | UnblockCase::Resume(run) => run,
    };
    let _ = ctx.tag.run.set(run);
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx
        .shared
        .lock_announcing(run, &walk, || ctx.publish(Some(run), FrameKind::Waiting))
        .await
    else {
        return ctx.refuse(PREEMPTED.to_owned());
    };
    if engine.unblock_case(item).await.ok() != Some(case) {
        return ctx.refuse(UNBLOCK_MOVED.to_owned());
    }
    // MOD-125 M2 D7 (blueprint F11): the resume case walks, so it waits for the workspace's resume.
    if matches!(case, UnblockCase::Resume(_)) {
        let row = ctx.tag_run(&kit.writer, run).await;
        if let Some(refusal) = stopped_workspace_refusal(&ctx.host, &kit.writer, row.as_ref()).await
        {
            return ctx.refuse(refusal);
        }
    }
    match walked(&walk, engine.dispatch(Command::Unblock { item })).await {
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        None | Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(outcome)) => ctx.done(outcome),
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
}

/// MOD-133 M2 E6: whether this process executes its box, read as [`sweep_once`] reads it
/// (`registered_box`, the box row, [`Executor::of`]): an `Unblock` that reset a refused landing
/// lands it at once only then; otherwise the executing process's sweep does (I-1). `false` when
/// the box cannot be read: the sweep is the recovery path.
pub(super) async fn executes_this_box<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
) -> bool {
    let host = &ctx.host;
    let Ok(box_id) = registered_box(host).await else {
        return false;
    };
    match host.box_row(box_id).await {
        Ok(Some(row)) => ctx.shared.role.executes(&Executor::of(&row.settings)),
        Ok(None) => false,
        Err(err) => {
            tracing::debug!(%err, "the retried landing could not read this box's executor");
            false
        }
    }
}

/// D177 (R-25): a terminal run's cleanup, again, under the run's lock.
pub(super) async fn cleanup<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
) {
    ctx.tag(run).await;
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx
        .shared
        .lock_announcing(run, &walk, || ctx.publish(Some(run), FrameKind::Waiting))
        .await
    else {
        return ctx.refuse(PREEMPTED.to_owned());
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    let Some(row) = ctx.tag_run(&kit.writer, run).await else {
        return ctx.refuse(
            StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            }
            .to_string(),
        );
    };
    if let Err(err) = cleanup_enabled(&row) {
        return ctx.refuse(err.to_string());
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    match kit.engine(&driver).cleanup_run(run).await {
        Ok(()) => {
            ctx.publish(Some(run), FrameKind::Changed);
            ctx.answer(RunReply::Orch(OrchReply::CleanedUp { run }));
        }
        Err(err) => ctx.refuse(err.to_string()),
    }
    drop(guard);
}
