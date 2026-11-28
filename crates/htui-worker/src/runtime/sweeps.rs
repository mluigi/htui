//! The `sweeps` topic of `runtime`.

use super::*;

/// D158, D189: one sweep. I-1 (plan D12, D13): only the process whose role matches the box's
/// executor adopts or claims, so the executor is read first, at every sweep. The worker, which has
/// no `StartRun` of its own, then re-reads its repo map (MOD-41 review R-1, blueprint D202): a
/// repo or checkout change rebuilds the isolator and the verifier, with the limits read afresh,
/// when no walk of this process is live (a change to the limits alone rebuilds the verifier then
/// too, MOD-76 D4), and while one is ([`REPOS_MOVED`]) the sweep still adopts
/// but skips its claim scan this tick (a refused claim's retry, M5 D84, still runs when a walk
/// rests, with the parts the process has). Then the adoption
/// (nothing is built when there is nothing to adopt: no dead walk of this process and no run
/// holding a slot on this box), then the claim scan, always unless the runtime was built
/// [`RunRuntime::without_claim_scan`] (blueprint B-8: `queued` rows hold no slot, so the
/// adoption's short-circuit must not skip them). Between the adoption and the claim scan, the
/// queue runner admits this box's queued ready items (MOD-12 D6, [`admit`]). Last, the land arm
/// lands this box's pending integration records (MOD-133 D10, [`land`]): after the claims (F2
/// M1), so a remote that does not answer delays no admission and no claim. After it, the memory
/// freshness arm (MOD-166 D8, [`memory_sweep`]) starts its own task when its period is due.
/// Right after the adoption, the run-host arm (MOD-44 P33, [`run_host_sweep`]) starts its own
/// task, which removes the places on this box's targets of the runs that ended.
pub(super) async fn sweep_once<H: htui_core::store::WorkerHost, P: ReplySink>(ctx: TaskCtx<H, P>) {
    let host = &ctx.host;
    if !ctx.shared.sweep_fixed
        && let Ok(app) = host.app_settings().await
    {
        ctx.shared
            .sweep_every
            .store(millis(lease_period(&app)), Ordering::SeqCst);
    }
    let Ok(box_id) = registered_box(host).await else {
        return;
    };
    let settings = match host.box_row(box_id).await {
        Ok(Some(row)) => row.settings,
        Ok(None) => return,
        Err(err) => {
            tracing::debug!(%err, "the sweep could not read this box's executor");
            return;
        }
    };
    let executor = Executor::of(&settings);
    ctx.shared.note_executor(&executor);
    if !ctx.shared.role.executes(&executor) {
        return;
    }
    // MOD-41 review R-1: the sweep task holds no `WalkToken`, so `any_live` reads real walks only.
    // Never through `reclaim`: it mints its run's token first, so every claim would be refused.
    let mut claims = ctx.shared.claim_scan;
    if ctx.shared.role == Role::Worker
        && let Some(writer) = host.writer()
    {
        match ctx.shared.singletons(host, &writer, true).await {
            Ok(_) => {}
            // D202 (R-39): the isolator is never swapped under a live walk, so the claim scan
            // waits for a sweep with no walk live. A claim this process had refused (M5 D84) is
            // still retried when one of its walks rests, with the parts it has.
            Err(message) if message == REPOS_MOVED => {
                tracing::debug!(%message, "the sweep claims nothing this tick");
                claims = false;
            }
            Err(message) => {
                tracing::debug!(%message, "the sweep could not refresh its parts");
            }
        }
    }
    if !ctx.shared.dead_walks.runs().is_empty()
        || !matches!(host.active_runs_on_box(box_id).await, Ok(0))
    {
        adopt(&ctx).await;
    }
    // MOD-44 P33: on a task of its own, so a slow docker holds neither the claims nor the tick.
    run_host_sweep(&ctx);
    if claims {
        // MOD-12 D6: admission first, under the same guard, so the claim scan below claims and
        // walks what it created; there is no second admission path.
        Box::pin(admit(&ctx, box_id, &settings)).await;
        claim_scan(&ctx, box_id).await;
    }
    // MOD-133 D10: unconditionally, for both roles; it builds nothing when nothing is pending.
    // F2 M1: last, so its network verbs never hold up the admission and the claims above.
    land(&ctx, box_id).await;
    // MOD-166 D8: on a task of its own, whatever `memory_capture` says (existing entries still
    // reach prompts).
    memory_sweep(&ctx, box_id);
    // MOD-136 M3 S7: on a task of its own too, for the executing role only (the early return above).
    coordinator::checklist_sweep(&ctx, box_id);
}

/// MOD-44 P33: the sweep's run-host arm, once per sweep of the box's executing process (I-1 is
/// `sweep_once`'s early return). When no run-host sweep is running, it starts one on a tracked
/// task of its own, so a slow docker never holds the next tick: the target operations this
/// process has (injected, or the production docker targets its parts already built; none built
/// here, [`Shared::swept_targets`]) list the runs whose place they hold, and an engine releases
/// each one whose run is gone or terminal ([`Engine::sweep_run_hosts`]). A failure is logged, and
/// the next sweep tries again.
pub(super) fn run_host_sweep<H: htui_core::store::WorkerHost, P: ReplySink>(ctx: &TaskCtx<H, P>) {
    let shared = &ctx.shared;
    let Some(writer) = ctx.host.writer() else {
        return;
    };
    let start_server_id = htui_core::store::WorkerStore::server_id(&writer).to_owned();
    if shared.walks.closed()
        || shared
            .run_host_sweeping
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    let ctx = TaskCtx {
        shared: Arc::clone(shared),
        host: ctx.host.clone(),
        sink: ctx.sink.clone(),
        addr: None,
        name: "run-host sweep",
        tag: Arc::default(),
    };
    /// Frees the one-run-host-sweep-at-a-time claim however the task ends, an abort before its
    /// first poll included: it is built before the spawn and moved in.
    struct Swept<P: ReplySink>(Arc<Shared<P>>);
    impl<P: ReplySink> Drop for Swept<P> {
        fn drop(&mut self) {
            self.0.run_host_sweeping.store(false, Ordering::SeqCst);
        }
    }
    let swept = Swept(Arc::clone(&ctx.shared));
    let tag = Arc::clone(&ctx.tag);
    let handle = tokio::spawn(async move {
        let _swept = swept;
        let server_gen = ctx.shared.server.load(Ordering::SeqCst);
        let Some(targets) = ctx.shared.swept_targets(&start_server_id).await else {
            return;
        };
        let held = match Box::pin(targets.held()).await {
            Ok(held) => {
                ctx.shared.run_host_held_ok();
                held
            }
            Err(why) => {
                ctx.shared.run_host_held_failed(&why);
                return;
            }
        };
        if held.is_empty() || ctx.shared.server.load(Ordering::SeqCst) != server_gen {
            return;
        }
        let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
            Ok(kit) => kit,
            Err(message) => {
                tracing::debug!(%message, "the run-host sweep could not build its engine");
                return;
            }
        };
        if ctx.shared.server.load(Ordering::SeqCst) != server_gen
            || htui_core::store::WorkerStore::server_id(&kit.writer) != start_server_id
        {
            return;
        }
        let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
        let engine = kit.engine(&driver);
        match Box::pin(engine.sweep_held_runs(&held)).await {
            Ok(released) if released.is_empty() => {}
            Ok(released) => tracing::info!(
                released = released.len(),
                "the sweep removed the places of runs that ended"
            ),
            Err(err) => tracing::warn!(%err, "the run-host sweep failed"),
        }
    });
    shared.track(tag, handle);
}

/// MOD-166 D8: the sweep's memory freshness arm, once per sweep of the box's executing process
/// (I-1 is `sweep_once`'s early return), so one per box and no global lease: pins need a local
/// checkout anyway, and every write is compare-and-set. When `memory_sweep_every` has passed
/// since the last one started, and none is running, it starts [`sweep_memory_on`] on a tracked
/// task of its own, so a slow git never holds the next tick. A failure is logged, and the next
/// due sweep tries again.
pub(super) fn memory_sweep<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
) {
    let shared = &ctx.shared;
    let Some(writer) = ctx.host.writer() else {
        return;
    };
    if shared.walks.closed()
        || shared
            .memory_sweeping
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    let due = {
        let mut last = shared
            .memory_sweep
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let due = last
            .0
            .is_none_or(|at| at.elapsed() >= shared.memory_sweep_every);
        if due {
            last.0 = Some(tokio::time::Instant::now());
        }
        due
    };
    if !due {
        shared.memory_sweeping.store(false, Ordering::SeqCst);
        return;
    }
    let ctx = TaskCtx {
        shared: Arc::clone(shared),
        host: ctx.host.clone(),
        sink: ctx.sink.clone(),
        addr: None,
        name: "memory sweep",
        tag: Arc::default(),
    };
    /// Frees the one-memory-sweep-at-a-time claim however the task ends, an abort before its
    /// first poll included: it is built before the spawn and moved in.
    struct Swept<P: ReplySink>(Arc<Shared<P>>);
    impl<P: ReplySink> Drop for Swept<P> {
        fn drop(&mut self) {
            self.0.memory_sweeping.store(false, Ordering::SeqCst);
        }
    }
    let swept = Swept(Arc::clone(&ctx.shared));
    let tag = Arc::clone(&ctx.tag);
    let handle = tokio::spawn(async move {
        let _swept = swept;
        match sweep_memory_on(&ctx, &writer, box_id).await {
            Ok(report) if report.flagged > 0 || report.retired > 0 => tracing::info!(
                flagged = report.flagged,
                retired = report.retired,
                diverged = report.diverged,
                refused = report.refused,
                checks = report.checks,
                "the memory sweep doubted or retired entries"
            ),
            Ok(report) => tracing::debug!(
                diverged = report.diverged,
                refused = report.refused,
                checks = report.checks,
                "the memory sweep changed nothing"
            ),
            Err(err) => tracing::warn!(%err, "the memory sweep failed"),
        }
    });
    shared.track(tag, handle);
}

/// MOD-166 D8: one memory freshness sweep of every workspace's projects, each with its resolved
/// `memory_suspect_retire_days`, at the runtime clock's now, with the memo of the last sweep.
///
/// # Errors
/// A store failure of the reads or of `sweep_memory`.
pub(super) async fn sweep_memory_on<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    writer: &H::Store,
    box_id: BoxId,
) -> StoreResult<SweepReport> {
    let host = &ctx.host;
    let app = host.app_settings().await?;
    let mut projects = Vec::new();
    for project in workspace_projects(host).await? {
        let settings = host.project_settings(project).await?;
        let days = resolve_memory_suspect_retire_days(settings.as_ref(), &app);
        projects.push(ProjectSweep {
            project,
            retire_after: TimeDelta::days(i64::from(days)),
        });
    }
    let probe: Arc<dyn PinProbe> = match &ctx.shared.pin_probe {
        Some(probe) => Arc::clone(probe),
        None => {
            let checkouts = pin_checkouts(host, writer, box_id).await?;
            match tokio::task::spawn_blocking(Cli::locate).await {
                Ok(Ok(cli)) => Arc::new(GitPinProbe::new(cli, checkouts)),
                Ok(Err(err)) => {
                    git_missing(&err);
                    Arc::new(NoCheckouts)
                }
                Err(err) => {
                    git_missing(&err);
                    Arc::new(NoCheckouts)
                }
            }
        }
    };
    let mut memo = std::mem::take(
        &mut ctx
            .shared
            .memory_sweep
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1,
    );
    let swept = htui_orch::freshness::sweep_memory(
        writer,
        &projects,
        probe.as_ref(),
        &mut memo,
        box_id,
        ctx.shared.clock.now(),
        &|| ctx.shared.walks.closed(),
    )
    .await;
    ctx.shared
        .memory_sweep
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .1 = memo;
    swept
}

/// MOD-166 D8 (F2, review L2): git could not be located, so the memory sweep checks no pin:
/// warned once per process, then at debug, since every sweep finds the same.
pub(super) fn git_missing(err: &dyn std::fmt::Display) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if WARNED.swap(true, Ordering::SeqCst) {
        tracing::debug!(%err, "the memory sweep checks no pin: no usable git");
    } else {
        tracing::warn!(%err, "the memory sweep checks no pin: no usable git (pins stay unchecked)");
    }
}
