//! The `polling` topic of `runtime`.

use super::*;

/// MOD-42 plan D12: every cancel of a live run is a durable command its executor applies.
///
/// D212's chat check first, as [`on_run`]'s. A `queued` or terminal run (read before anything is
/// written) takes today's path and writes no row (B-20). Otherwise the `run_command` row is
/// written first (D12 step 2), then: this process walks the run → a graceful preempt (D11) and
/// `cancel_leased` (step 3); the run executes on another box → left to that box, decided before
/// `cancel_leased` (step 4); else `cancel_leased`, whose `LeaseHeld` leaves the row to the lease's
/// holder (step 5). A row left pending is answered with [`CANCEL_REQUESTED`] (B-12).
///
/// `existing` is a polled row (D13): no second row is written for it, and a refusal it meets —
/// a live chat's (B-10), a transient failure's, or a terminal status's once the row is resolved —
/// is logged at `debug` and never published.
pub(super) async fn cancel_run<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    live: &LiveChats,
    existing: Option<RunCommandId>,
) {
    let row = ctx.tag(run).await;
    let command = Command::CancelRun { run };
    // B-10 (F-12): a polled row answers nobody, and its row stays for the next poll, so a refusal
    // published from here would repeat an error frame every `COMMAND_POLL` while it lasts, or
    // follow a cancel another task already applied (B-5's race): it is logged instead.
    let refuse = move |ctx: &TaskCtx<H, P>, message: String| {
        if existing.is_some() {
            tracing::debug!(%run, %message, "a polled cancel was refused");
        } else {
            ctx.refuse(message);
        }
    };
    if moves_the_run(&command) && !live.is_empty() {
        let refusal = match ctx.host.run_steps(run).await {
            Ok(steps) => chat_free(&steps, live).err().map(|err| err.to_string()),
            Err(err) => Some(err.to_string()),
        };
        if let Some(refusal) = refusal {
            return refuse(&ctx, refusal);
        }
    }
    let Some(row) = row else {
        return refuse(
            &ctx,
            StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            }
            .to_string(),
        );
    };
    // B-20: a queued or terminal run takes today's path and writes no row. Plan D11 and D12 step
    // 1 (not B-20's `Preempt::Never`): a queued run's own start or claim task in this process is
    // still stopped first, as MOD-41's `Preempt::Always` did, now gracefully; with `Never` the
    // cancel would wait behind that task's whole walk.
    //
    // Review L-4: a claim by another process that lands between this snapshot and the queued CAS
    // leaves a run that is no longer queued, so D12 step 2's "otherwise" holds: the run is read
    // again (its `executing_box_id` decides step 4) and the cancel goes durable. A run that reads
    // queued or terminal again keeps today's rowless refusal. MOD-125 M3 D6: a `stopped` run takes
    // the rowless path too, so one stopped on no box or on this one is cancelled at once; one
    // stopped on another box is the engine's "on another box" answer, a lost race here, so the
    // durable row is written and left to that box (step 4). MOD-143 S13: a `waiting` run likewise.
    let row = if existing.is_none()
        && (row.status == RunStatus::Queued
            || row.status == RunStatus::Stopped
            || row.status == RunStatus::Waiting
            || row.status.is_terminal())
    {
        let queued = Box::pin(on_run_unless_claimed(
            &ctx,
            run,
            Command::CancelRun { run },
            Preempt::IfLive,
            live,
            true,
        ));
        let Some(lost) = queued.await else {
            return;
        };
        match ctx.tag(run).await {
            Some(row) if row.status != RunStatus::Queued && !row.status.is_terminal() => row,
            _ => return refuse(&ctx, lost.to_string()),
        }
    } else {
        row
    };
    let Some(writer) = ctx.host.writer() else {
        return refuse(&ctx, DATABASE_UNREACHABLE.to_owned());
    };
    let (box_id, user) = match (registered_box(&ctx.host).await, ctx.host.this_user().await) {
        (Ok(box_id), Ok(user)) => (box_id, user),
        (Err(err), _) | (_, Err(err)) => return refuse(&ctx, err.to_string()),
    };
    // D12 step 2: the row first.
    let (id, already) = match existing {
        Some(id) => (id, false),
        None => {
            match htui_core::store::WorkerStore::request_cancel(&writer, run, user, box_id).await {
                Ok(CancelRequest::Inserted(id)) => (id, false),
                Ok(CancelRequest::AlreadyPending(id)) => (id, true),
                Err(err) => return refuse(&ctx, err.to_string()),
            }
        }
    };
    // B-5: one task per row at a time.
    let Some(_applying) = ctx.shared.applying(id) else {
        return ctx.requested(true);
    };
    if ctx.shared.walks.is_live(run) {
        // D12 step 3: this process walks it.
        ctx.shared
            .walks
            .preempt_gracefully(run, ctx.shared.cancel_grace, CANCEL_SLACK)
            .await;
    } else if row.executing_box_id != Some(box_id) {
        // D12 step 4, decided before `cancel_leased` (whose refusal there is `RunStatus`).
        return ctx.requested(already);
    }
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx
        .shared
        .lock_announcing(run, &walk, || ctx.publish(Some(run), FrameKind::Waiting))
        .await
    else {
        return refuse(&ctx, PREEMPTED.to_owned());
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return refuse(&ctx, message),
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    let resolve = async |to: RunCommandStatus, why: Option<String>| {
        match htui_core::store::WorkerStore::resolve_command(&kit.writer, id, to, why).await {
            Ok(true) => {}
            Ok(false) => tracing::debug!(%run, %id, "the cancel's row was resolved elsewhere"),
            Err(err) => tracing::warn!(%run, %id, %err, "the cancel's row was not resolved"),
        }
    };
    match walked(&walk, engine.dispatch(command)).await {
        None => {
            engine.abandoned(run).await;
            refuse(&ctx, PREEMPTED.to_owned());
        }
        Some(Ok(outcome)) => {
            resolve(RunCommandStatus::Applied, None).await;
            ctx.done(outcome);
        }
        // D12 step 5: a live lease elsewhere on this box (the worker): its poll applies it.
        Some(Err(EngineError::LeaseHeld { .. })) => ctx.requested(already),
        // D12 steps 3 and 5: already `cancelled` means the cancel's goal holds — most often
        // another process on this box applied this very row and is still in `cancel_leased`'s
        // cleanup, where B-4's terminal clause hands the pending row to this poll too. The row is
        // `applied` whichever process resolves it first; a TUI's own `c` still hears the status.
        Some(Err(
            err @ EngineError::RunStatus {
                status: RunStatus::Cancelled,
                ..
            },
        )) => {
            resolve(RunCommandStatus::Applied, None).await;
            refuse(&ctx, err.to_string());
        }
        // D13, B-4: otherwise already terminal → refused with the actual status.
        Some(Err(err @ EngineError::RunStatus { status, .. })) if status.is_terminal() => {
            let sentence = err.to_string();
            resolve(RunCommandStatus::Refused, Some(sentence.clone())).await;
            refuse(&ctx, sentence);
        }
        // Anything else is transient: the row stays pending and the next poll retries.
        Some(Err(err)) => refuse(&ctx, err.to_string()),
    }
    drop(guard);
}

/// MOD-42 plan D13: one command poll. Every pending row this process may apply
/// (`pending_commands(owner, box)`, B-4), unless a task of this process is applying it already
/// (B-5), runs as an internal cancel on a supervised task of its own; every pending workspace
/// stop (`pending_stops(owner)`, MOD-125 M2 D4) runs as [`stop_walk`] on a task of its own; and,
/// when this process's role executes on the box, every stopped run the box owes a resume
/// (`pending_resumes(box)`, MOD-125 M3 D8) runs as [`resume_walk`] on a task of its own, and every
/// waiting run whose children have finished (`pending_wakes(box)`, MOD-143 S13) as [`wake_walk`].
pub(super) async fn poll_once<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    live: LiveChats,
) {
    let Some(writer) = ctx.host.writer() else {
        return;
    };
    let box_id = match registered_box(&ctx.host).await {
        Ok(box_id) => box_id,
        Err(err) => {
            tracing::debug!(%err, "the command poll could not read this box");
            return;
        }
    };
    let rows =
        match htui_core::store::WorkerStore::pending_commands(&writer, ctx.shared.owner, box_id)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "reading the pending run commands failed");
                return;
            }
        };
    let cancelling: HashSet<RunId> = rows.iter().map(|row| row.run_id).collect();
    for row in rows {
        if ctx.shared.is_applying(row.id) {
            continue;
        }
        // MOD-24 D1 (K5): this process will apply the row; nothing has applied it yet.
        htui_orch::kill_point::reached(KillPoint::CommandPicked, Site::NONE);
        let task = ctx.unaddressed("cancel_run");
        let live = live.clone();
        spawn_supervised(task.clone(), async move {
            cancel_run(task, row.run_id, &live, Some(row.id)).await;
        });
    }
    // MOD-125 M2 D4: the stops this process applies, after the cancels. A run with a pending
    // cancel in this listing is left to it (blueprint F9): the cancel's task applies first, and the
    // next poll no longer lists a cancelled run.
    let stops = match htui_core::store::WorkerStore::pending_stops(&writer, ctx.shared.owner).await
    {
        Ok(stops) => stops,
        Err(err) => {
            tracing::warn!(%err, "reading the pending workspace stops failed");
            return;
        }
    };
    for stop in stops {
        if cancelling.contains(&stop.run) {
            continue;
        }
        match ctx.shared.stop_turn(stop.run, stop.mode) {
            StopTurn::InFlight => {}
            // D2: the relay does not re-read its control inside `cancel`, so a forced stop over a
            // graceful one in flight is the token drop, now; the first task then settles.
            StopTurn::Escalate => {
                ctx.shared.walks.preempt(stop.run);
            }
            StopTurn::First => {
                let task = ctx.unaddressed("stop_run");
                let in_flight = StopInFlight {
                    shared: Arc::clone(&ctx.shared),
                    run: stop.run,
                };
                spawn_supervised(task.clone(), async move {
                    stop_walk(task, stop.run, stop.mode, in_flight).await;
                });
            }
        }
    }
    // MOD-125 M3 D8: the resumes, after the stops, and only by the role that executes here: the
    // listing is per box, so a TUI and a worker on one box must not both walk it (`sweep_once`'s
    // check, on the executor read fresh). A run with a pending cancel is left to it (the store's
    // `resume_run` holds off for it too); one walking in this process, or whose resume task is in
    // flight, is not resumed twice.
    let executor = match ctx.host.box_row(box_id).await {
        Ok(Some(row)) => Executor::of(&row.settings),
        Ok(None) => return,
        Err(err) => {
            tracing::debug!(%err, "the command poll could not read this box's executor");
            return;
        }
    };
    if !ctx.shared.role.executes(&executor) {
        return;
    }
    let resumes = match htui_core::store::WorkerStore::pending_resumes(&writer, box_id).await {
        Ok(resumes) => resumes,
        Err(err) => {
            tracing::warn!(%err, "reading the pending resumes failed");
            return;
        }
    };
    for run in resumes {
        if cancelling.contains(&run) || ctx.shared.walks.is_live(run) {
            continue;
        }
        let Some(in_flight) = ctx.shared.resume_turn(run) else {
            continue;
        };
        let task = ctx.unaddressed("resume_run");
        spawn_supervised(task.clone(), async move {
            resume_walk(task, run, in_flight).await;
        });
    }
    // MOD-143 S13: the wakes, after the resumes and by the same role: every waiting run of this
    // box whose children are all finished. A run with a pending cancel is left to it, and one
    // walking in this process, or whose wake task is in flight, is not woken twice. A failed read
    // is warned, and the collects below still run.
    let wakes = match htui_core::store::WorkerStore::pending_wakes(&writer, box_id).await {
        Ok(wakes) => wakes,
        Err(err) => {
            tracing::warn!(%err, "reading the pending wakes failed");
            Vec::new()
        }
    };
    for run in wakes {
        if cancelling.contains(&run) || ctx.shared.walks.is_live(run) {
            continue;
        }
        let Some(in_flight) = ctx.shared.wake_turn(run) else {
            continue;
        };
        let task = ctx.unaddressed("wake_run");
        spawn_supervised(task.clone(), async move {
            wake_walk(task, run, in_flight).await;
        });
    }
    // MOD-132 M2 P10: the collects a person asked of the runs this box drives, by the same role.
    // A run with a pending cancel is left to it; one a task of this process works on (a walk, or
    // a collect in flight) is not collected twice. The walk token is minted here, before the
    // task, so the next poll skips the run while its collect waits for the lock.
    let collects = match htui_core::store::WorkerStore::pending_collects(&writer, box_id).await {
        Ok(collects) => collects,
        Err(err) => {
            tracing::warn!(%err, "reading the pending collects failed");
            return;
        }
    };
    for run in collects {
        if cancelling.contains(&run) || ctx.shared.walks.is_live(run) {
            continue;
        }
        let walk = ctx.shared.walks.child(run);
        let task = ctx.unaddressed("collect");
        spawn_supervised(task.clone(), async move {
            polled_collect(task, run, walk).await;
        });
    }
}

/// MOD-132 M2 P10: one requested collect the command poll found, unless the run's workspace is
/// stopped: then the rows stay `requested` and a poll after the resume collects them.
pub(super) async fn polled_collect<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    walk: WalkToken,
) {
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            tracing::warn!(%run, %message, "a requested collect could not build its engine; the next poll retries it");
            return;
        }
    };
    let row = ctx.tag_run(&kit.writer, run).await;
    if let Some(refusal) = stopped_workspace_refusal(&ctx.host, &kit.writer, row.as_ref()).await {
        tracing::debug!(%run, %refusal, "a requested collect waits for its workspace");
        return;
    }
    collect_here(&ctx, &kit, run, walk).await;
}

/// MOD-132 M2 P10: `Collect`. A stopped workspace is refused before anything is written (MOD-125
/// M2 D7). The request is the engine's (`dispatch`, a compare-and-set on the run's `run_collect`
/// rows) and is answered at once, `CollectRequested`. When this process executes its box and the
/// box drives the run, it then collects in this same task ([`collect_here`]), unless a task of
/// this process already works on the run; otherwise the driving box's command poll collects.
/// MOD-47 M3 T7a: a box that executes first takes a parked enrolled run over
/// (`CollectBundleAccess::hand_over_collect`), which makes it the driving box.
pub(super) async fn collect<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    consents: Vec<(RepoId, CollectConsent)>,
) {
    let _ = ctx.tag(run).await;
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    // MOD-47 M3 T7a (D3): an enrolled run parked at `collect` is held by its worker's box; the box
    // that executes the person's collect takes it over first, so that `drives_here` below reads
    // the row after the hand-over and the driven pipeline applies unchanged. `false` is no
    // refusal: a local, docker or ssh run answers it, and `Command::Collect` speaks for a run
    // that cannot be collected.
    if kit.role.executes(&kit.executor)
        && let Some(bundles) = ctx.host.collect_bundles()
        && let Err(err) = bundles.hand_over_collect(run, kit.box_id).await
    {
        return ctx.refuse(err.to_string());
    }
    let row = ctx.tag_run(&kit.writer, run).await;
    if let Some(refusal) = stopped_workspace_refusal(&ctx.host, &kit.writer, row.as_ref()).await {
        return ctx.refuse(refusal);
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match Box::pin(engine.dispatch(Command::Collect { run, consents })).await {
        Ok(outcome) => ctx.done(outcome),
        Err(err) => return ctx.refuse(err.to_string()),
    }
    let drives_here = row
        .as_ref()
        .is_some_and(|row| row.executing_box_id == Some(kit.box_id));
    if drives_here && kit.role.executes(&kit.executor) && !ctx.shared.walks.is_live(run) {
        let walk = ctx.shared.walks.child(run);
        collect_here(&ctx, &kit, run, walk).await;
    }
}

/// MOD-132 M2 P10: `Engine::collect_run` of `run` under the run's lock and `walk`, the run's
/// token: its rest is published, and a refusal is logged and published for the item (the command,
/// if any, was answered already). A refused collect leaves the rows `requested`, so this box's
/// next command poll tries again.
pub(super) async fn collect_here<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    kit: &Kit<H>,
    run: RunId,
    walk: WalkToken,
) {
    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return;
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match walked(&walk, Box::pin(engine.collect_run(run))).await {
        // MOD-42 B-3: a collect that stopped on its control was preempted, gracefully.
        None | Some(Err(EngineError::Cancelled { .. })) => engine.abandoned(run).await,
        Some(Ok(report)) => ctx.publish(Some(run), FrameKind::Rested(report.rest)),
        Some(Err(err)) => {
            tracing::warn!(%run, %err, "collecting the run failed; its rows stay requested for the next command poll");
            ctx.publish(Some(run), FrameKind::Error(err.to_string()));
        }
    }
    drop(guard);
}
