//! The `admission` topic of `runtime`.

use super::*;

/// MOD-133 D10: the sweep's land arm, once per sweep of the box's executing process (I-1 is
/// `sweep_once`'s early return), for either role. First the cheap step: the box's `pending`
/// integration records are taken (`take_integrations`) under this process's lease owner, the
/// same `Uuid` every [`Kit::engine`] is built with (`Kit::owner` is `Shared::owner`), so the
/// engine's settle is the taker's own, with the TTL the engine's own pass uses
/// ([`LeaseTimes::from_app`] over the app settings). Only when that answers records is the
/// `Kit` read and an engine built, which lands them ([`Engine::land_taken`]). A record whose run a
/// task of this process still walks is left to that walk, which lands it itself right after the
/// run ends `done` (D9) under the same owner, so the two never push the same record at once.
/// A failure is logged and never fatal to the sweep: a record taken but not landed stays
/// `pending`, and its lease lapses for the next sweep (or this owner takes it again).
pub(super) async fn land<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
) {
    let host = &ctx.host;
    let Some(writer) = host.writer() else {
        return;
    };
    let ttl = match host.app_settings().await {
        Ok(app) => LeaseTimes::from_app(&app).ttl,
        Err(err) => {
            tracing::debug!(%err, "the sweep could not read the lease times to land");
            return;
        }
    };
    let records = match htui_core::store::WorkerStore::take_integrations(
        &writer,
        box_id,
        ctx.shared.owner,
        ttl,
        None,
    )
    .await
    {
        Ok(records) => records,
        Err(err) => {
            tracing::warn!(%err, "the sweep could not take this box's integration records");
            return;
        }
    };
    let records: Vec<_> = records
        .into_iter()
        .filter(|record| !ctx.shared.walks.is_live(record.run_id))
        .collect();
    if records.is_empty() {
        return;
    }
    let kit = match Kit::read(&ctx.shared, host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            tracing::warn!(%message, "the sweep could not build its engine to land");
            return;
        }
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match Box::pin(engine.land_taken(records)).await {
        Ok(settled) => tracing::debug!(settled, "the sweep landed this box's integration records"),
        Err(err) => tracing::warn!(%err, "the sweep's land pass failed"),
    }
}

/// MOD-12 D3, D5, D6: the queue runner, once per sweep of the box's executing process (I-1 is
/// `sweep_once`'s early return). Nothing without an open batch (D2). First the D3 prune: entries
/// whose item is closed or finished (latest graph run `done`, MOD-144) go, and a batch left with
/// no entry and no live run of its own
/// closes `drained`. Then `ready_items` over the entries' projects (D5; the scope's
/// `workspace_id` is a placeholder neither store reads, blueprint H-4), kept to the queued ones in
/// queue order (D4, [`admission_order`]), and up to [`free_slots`] of them enqueued `auto` under
/// the batch (D7). Every refusal is logged at `debug` and the next entry tried; one that writes a
/// note on its item (rung 4, missing tags) is visible there, and an integrate refusal, which
/// writes none, is noted here once per batch and reason (MOD-133 F2 L5). A `Constraint` re-reads the open
/// batch and stops when it is no longer this one (a pause won the race, H-6). The `Kit` is read
/// only when something is to be admitted. A failed store read stops the sweep's admission and is
/// warned once per streak (review M2, [`Shared::queue_read_failed`]).
///
/// Before the `Kit`, the D3 spend gate (MOD-12 M2 D4): the batch's spend is read once per sweep
/// and each ordered entry is held to its own project's `per_token_cap_batch` (read live, D2) and
/// `min_budget_for_new_attempt` through [`batch_budget`]. A stopped entry is skipped and the next
/// tried, since another project may have no cap; a malformed cap fails its entries closed. The
/// first stop and the first malformed cap of a batch are logged once ([`Shared::note_batch_stop`],
/// [`Shared::note_bad_cap`]).
///
/// MOD-12 M3 D4 (L4): when the tick has a free slot and nothing is admissible (no entry ready, or
/// every ready entry stopped by the spend gate), the batch closes `drained` like an empty one,
/// unless a run of its own is live; a later `Q` then waits for `P`. A tick with no free slot, a
/// failed read and an enqueue refusal never close.
///
/// MOD-125 M2 D8: an entry of a stopped workspace is skipped, and a batch whose only
/// admissible-looking entries are such is not drained.
///
/// MOD-44 M3 P46: an entry is ready on its own target box, the box the cascade of its start
/// (with the entry's workspace) runs it on, and judged on that box's tags
/// ([`ready_on_targets`](htui_orch::target::resolve::ready_on_targets)), so an entry the
/// enqueue would refuse for its tags waits unblocked.
pub(super) async fn admit<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
    box_settings: &Value,
) {
    let host = &ctx.host;
    let shared = &ctx.shared;
    let batch = match host.open_batch_of(box_id).await {
        Ok(Some(batch)) => batch,
        Ok(None) => {
            shared.queue_reads_ok();
            return;
        }
        Err(err) => {
            shared.queue_read_failed("reading this box's open batch", &err);
            return;
        }
    };
    if let Err(err) = host.prune_finished_entries(box_id).await {
        shared.queue_read_failed("pruning its finished entries", &err);
        return;
    }
    let entries = match host.queue_entries(box_id).await {
        Ok(entries) => entries,
        Err(err) => {
            shared.queue_read_failed("reading its entries", &err);
            return;
        }
    };
    // Review R1 L2: the items this sweep judged; the drain skips its close when the box has an
    // entry for any other, queued after this read.
    let seen: Vec<ItemId> = entries.iter().map(|entry| entry.item_id).collect();
    if entries.is_empty() {
        drain(ctx, &batch, Drain::Empty, &seen).await;
        return;
    }
    let mut project_ids: Vec<ProjectId> = Vec::new();
    for entry in &entries {
        if !project_ids.contains(&entry.project_id) {
            project_ids.push(entry.project_id);
        }
    }
    let scope = htui_core::model::Scope {
        workspace_id: WorkspaceId::default(),
        project_ids,
    };
    // MOD-44 M3 P46: each entry is ready on its own target box, judged on that box's tags, with
    // the workspace its run would take; `ready_items` once per distinct box.
    let app = match host.app_settings().await {
        Ok(app) => app,
        Err(err) => {
            shared.queue_read_failed("reading the app settings", &err);
            return;
        }
    };
    let starts: Vec<(ItemId, Option<WorkspaceId>)> = entries
        .iter()
        .map(|entry| (entry.item_id, entry.workspace_id))
        .collect();
    let ready = match htui_orch::target::resolve::ready_on_targets(
        host,
        &HostGraphs(host.clone()),
        &app,
        box_id,
        &scope,
        &starts,
    )
    .await
    {
        Ok(ready) => ready.ready,
        Err(err) => {
            shared.queue_read_failed("reading the ready items", &err);
            return;
        }
    };
    // Review H1: a cancel sticks for the rest of its batch. A cancel ends the run with the entry
    // kept (D9: membership is the user's call); the item reads as its last real run left it
    // (MOD-144), so without this the next sweep would admit it again; a pause and a resume open a
    // new batch, which does.
    let cancelled = match host.batch_cancelled_items(batch.id).await {
        Ok(cancelled) => cancelled,
        Err(err) => {
            shared.queue_read_failed("reading its batch's cancelled items", &err);
            return;
        }
    };
    let ready: Vec<_> = ready
        .into_iter()
        .filter(|item| cancelled.binary_search(&item.id).is_err())
        .collect();
    let order = admission_order(&entries, &ready);
    // MOD-12 M3 D4: the slots before the stall check, so a tick with no free slot (one may be
    // held by a manual run) never closes the batch, whatever `order` holds.
    let slots = async {
        let running = host.running_runs_on_box(box_id).await?;
        let queued = host.queued_runs_on_box(box_id).await?.len();
        StoreResult::Ok(free_slots(
            admission_limit(box_settings, &app),
            running,
            queued,
        ))
    };
    let free = match slots.await {
        Ok(free) => free,
        Err(err) => {
            shared.queue_read_failed("counting this box's free slots", &err);
            return;
        }
    };
    if free == 0 {
        shared.queue_reads_ok();
        return;
    }
    if order.is_empty() {
        // L4: nothing is ready (not ready, cancelled in this batch, or escalated).
        drain(ctx, &batch, Drain::Stalled, &seen).await;
        return;
    }
    // MOD-12 M2 D4: the batch's spend once per sweep, each entry's project caps live (D2), one
    // rule for runner, walk and recorder (D3). A stopped entry is skipped and the next tried: a
    // project without a cap may still admit. A malformed cap fails closed, and so does a project
    // that reads as absent (review R1 L3): its caps are unknown, not unbounded. An entry goes with
    // its item, and the item with its project (`0016_auto_queue.sql`), so an absent project is a
    // delete racing this sweep and is said at `debug`; the next sweep no longer sees the entry.
    let spent = match host.batch_spend(batch.id).await {
        Ok(spent) => spent,
        Err(err) => {
            shared.queue_read_failed("reading its batch's spend", &err);
            return;
        }
    };
    let min = min_budget_micros(&app);
    let project_of: HashMap<ItemId, ProjectId> = entries
        .iter()
        .map(|entry| (entry.item_id, entry.project_id))
        .collect();
    // MOD-125 D3: the entry's workspace becomes the run's, so a workspace stop gates the claim.
    let workspace_of: HashMap<ItemId, Option<WorkspaceId>> = entries
        .iter()
        .map(|entry| (entry.item_id, entry.workspace_id))
        .collect();
    // MOD-125 M2 D8: one stop read per distinct workspace of the ordered entries. A stopped
    // workspace's entries stay queued and untouched, and do not count toward the `Stalled` drain:
    // a stop never closes a batch. (No writer: `Kit::read` below fails as it always has.)
    let mut stopped: HashSet<WorkspaceId> = HashSet::new();
    if let Some(writer) = host.writer() {
        let mut read: HashSet<WorkspaceId> = HashSet::new();
        for workspace in order
            .iter()
            .filter_map(|item| workspace_of.get(item).copied().flatten())
        {
            if !read.insert(workspace) {
                continue;
            }
            match htui_core::store::WorkerStore::workspace_stop(&writer, workspace).await {
                Ok(Some(_)) => {
                    stopped.insert(workspace);
                }
                Ok(None) => {}
                Err(err) => {
                    shared.queue_read_failed("reading a workspace's stop", &err);
                    return;
                }
            }
        }
    }
    let mut held = 0_usize;
    // `None`: the project read as absent.
    let mut caps: HashMap<ProjectId, Option<Result<ProjectCaps, CapError>>> = HashMap::new();
    let mut admissible = Vec::with_capacity(order.len());
    for item in order {
        if workspace_of
            .get(&item)
            .copied()
            .flatten()
            .is_some_and(|ws| stopped.contains(&ws))
        {
            held += 1;
            tracing::debug!(batch = %batch.id, %item, "the entry's workspace is stopped; it stays queued");
            continue;
        }
        let Some(&project) = project_of.get(&item) else {
            continue;
        };
        if let Entry::Vacant(slot) = caps.entry(project) {
            let settings = match host.project_settings(project).await {
                Ok(settings) => settings,
                Err(err) => {
                    shared.queue_read_failed("reading a project's caps", &err);
                    return;
                }
            };
            slot.insert(settings.map(|settings| ProjectCaps::from_settings(&settings)));
        }
        match &caps[&project] {
            None => {
                tracing::debug!(batch = %batch.id, %item, %project, "the entry's project is gone; it is not admitted");
            }
            Some(Err(err)) => {
                shared.note_bad_cap(batch.id, project, err);
            }
            Some(Ok(project_caps)) => match batch_budget(spent, project_caps.batch_micros, min) {
                Ok(_) => admissible.push(item),
                Err(stop) => {
                    shared.note_batch_stop(batch.id, item, &stop);
                }
            },
        }
    }
    shared.queue_reads_ok();
    if admissible.is_empty() {
        // MOD-125 M2 D8: an entry a workspace stop holds keeps the batch open.
        if held > 0 {
            return;
        }
        // L4: a free slot, and every ordered entry stopped by the spend gate, a malformed cap or
        // an absent project.
        drain(ctx, &batch, Drain::Stalled, &seen).await;
        return;
    }
    let kit = match Kit::read(&ctx.shared, host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            tracing::warn!(%message, "the queue runner could not build its engine");
            return;
        }
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    let mut admitted = 0;
    for item in admissible {
        if admitted >= free || ctx.shared.walks.closed() {
            break;
        }
        match engine
            .enqueue_in_batch(item, batch.id, workspace_of.get(&item).copied().flatten())
            .await
        {
            Ok(run) => {
                admitted += 1;
                ctx.shared.publisher.publish(&RunFrame {
                    item,
                    run: Some(run),
                    kind: FrameKind::Started,
                });
                tracing::info!(%run, %item, batch = %batch.id, "the queue admitted a run");
            }
            // H-6: a pause (or a racing runner) may have closed the batch under this admission.
            Err(EngineError::Store(StoreError::Constraint(message))) => {
                tracing::debug!(%item, %message, "the queue's enqueue was refused");
                match host.open_batch_of(box_id).await {
                    Ok(Some(open)) if open.id == batch.id => {}
                    _ => return,
                }
            }
            // MOD-133 F2 L5: an integrate refusal writes nothing and leaves the item `open` and
            // queued, so it is noted on the item here, once per batch and reason.
            Err(EngineError::Resolve(ResolveError::IntegrateRefused { reason, .. })) => {
                tracing::debug!(%item, %reason, "the queue's run was refused by the integrate rules");
                if ctx.shared.first_integrate_refusal(batch.id, item, &reason)
                    && let Err(err) = engine.note_queue_refusal(item, &reason).await
                {
                    ctx.shared.forget_integrate_refusal(batch.id, item, &reason);
                    tracing::warn!(%item, %err, "the queue could not note an integrate refusal");
                }
            }
            Err(err) => tracing::debug!(%item, %err, "the queue skipped an entry"),
        }
    }
}

/// Why `admit` closes its batch (MOD-12 M3 D4). Log text only: the store's predicate is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Drain {
    /// No entry is left (M1 D3).
    Empty,
    /// Entries are left, but none is admissible this tick (L4).
    Stalled,
}

/// MOD-12 D3, M3 D4 (L4): a batch with nothing admissible (no entry left, or a stalled queue)
/// closes `drained` once no run of its own is live. The close is of exactly the batch `admit`
/// read, and re-checks its condition in the same write (review M1), so a pause and a resume
/// between the reads and the close are never undone. `seen` is the items of the entries `admit`
/// read, empty when it read none: an entry for any other item keeps the batch open (review R1
/// L2), as its item may be ready and was never judged. It is by item, not by `queued_at`, which
/// is the queuing client's clock and not commit order.
pub(super) async fn drain<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    batch: &htui_core::model::QueueBatch,
    why: Drain,
    seen: &[ItemId],
) {
    match ctx
        .host
        .close_drained_batch(batch.id, seen, ctx.shared.clock.now())
        .await
    {
        Ok(closed) => {
            ctx.shared.queue_reads_ok();
            if closed.is_some() {
                match why {
                    Drain::Empty => tracing::info!(batch = %batch.id, "the queue drained"),
                    Drain::Stalled => tracing::info!(
                        batch = %batch.id,
                        "the queue stalled with nothing admissible; its batch closed"
                    ),
                }
            }
        }
        Err(err) => {
            ctx.shared
                .queue_read_failed("closing its drained batch", &err);
        }
    }
}

/// D158, D189: the sweep's adoption: first the pending cancels of free runs (MOD-24 D3), then
/// every lapsed lease on the box adopted, and each run that owes a walk resumed on its own task.
/// A tick whose pending cancels could not be read adopts nothing.
pub(super) async fn adopt<H: htui_core::store::WorkerHost, P: ReplySink>(ctx: &TaskCtx<H, P>) {
    // Before `Kit::read`: `cancel_run` builds its own kit, and a failed read here must not skip
    // the cancels. Their own read failing skips this tick's recovery instead: a cancel it could
    // not see may be pending, and the next tick tries again.
    if !cancels_first(ctx).await {
        tracing::debug!("the sweep skips its recovery this tick: the pending cancels went unread");
        return;
    }
    let host = &ctx.host;
    let kit = match Kit::read(&ctx.shared, host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            tracing::warn!(%message, "the sweep could not build its engine");
            return;
        }
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    let fence = ChatFence {
        locks: &ctx.shared.locks,
        live: ctx
            .shared
            .last_live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    };
    let adopted = match engine.sweep_fenced(&fence).await {
        Ok(adopted) => adopted,
        Err(err) => {
            tracing::warn!(%err, "the sweep failed");
            return;
        }
    };
    for Adopted { run, next } in adopted {
        let item = htui_core::store::WorkerStore::run(&kit.writer, run)
            .await
            .ok()
            .flatten()
            .and_then(|row| row.item_id);
        let frame = |kind: FrameKind| {
            if let Some(item) = item {
                ctx.shared.publisher.publish(&RunFrame {
                    item,
                    run: Some(run),
                    kind,
                });
            }
        };
        match next {
            Next::Walk => {
                frame(FrameKind::Adopted);
                let resume = ctx.unaddressed("resume");
                spawn_supervised(resume.clone(), resumed(resume, run));
            }
            Next::Parked(rest) | Next::Finished(rest) => frame(FrameKind::Rested(rest)),
            Next::Error(sentence) => frame(FrameKind::Error(sentence)),
        }
    }
}

/// MOD-24 D3 (OQ-2): before the sweep recovers anything, every pending cancel this process may
/// apply (`pending_commands(owner, box)`, B-4) whose run is `running` and not walked here is
/// applied, through the poll's own `cancel_run`, and then awaited under B-5's guard: a row the
/// poll took first is waited for, never applied twice. A row the poll holds is awaited before the
/// walked-run skip (H-16): the poll's `cancel_run` mints a walk child on the run before it awaits
/// the run lock, so its run reads as walked here. Such a run is cancelled without recovery
/// (`cancel_leased` takes the lapsed lease) instead of being walked on, or finished by the
/// recovery itself, which used to lose the user's cancel to the crash.
///
/// Only a graph run (`kind == RunKind::Graph`) that reads `running` is applied: a chat run is
/// never adopted by the sweep (D3b), so its cancel has no recovery to beat and stays the poll's.
/// Left to the poll too: a run this process walks (a graceful preempt), and parked or terminal
/// runs (the sweep never adopts them, so nothing races them). A run whose lease is live elsewhere
/// is not in `pending_commands` at all. Failures are logged as the poll's are: the pending rows'
/// read at `warn`, a run's read and a refused cancel at `debug` (the row stays pending for the
/// poll, and recovery proceeds as before). The live chats are the last poll's (B5, D212), so a
/// cancel the poll would refuse is refused here too.
///
/// Answers whether the pending rows were read: when they were not (no writer, this box's row or
/// the rows themselves unreadable), a pending cancel may be waiting unseen, and the caller skips
/// this tick's recovery rather than recover a run whose cancel it could not see.
pub(super) async fn cancels_first<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
) -> bool {
    let Some(writer) = ctx.host.writer() else {
        return false;
    };
    let box_id = match registered_box(&ctx.host).await {
        Ok(box_id) => box_id,
        Err(err) => {
            tracing::debug!(%err, "the sweep could not read this box for its cancels");
            return false;
        }
    };
    let rows =
        match htui_core::store::WorkerStore::pending_commands(&writer, ctx.shared.owner, box_id)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "the sweep could not read the pending run commands");
                return false;
            }
        };
    let live = ctx
        .shared
        .last_live
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    for row in rows {
        // H-16: the poll's `cancel_run` takes B-5's guard and then a walk child on the run before
        // it awaits the run lock, so a row it holds reads as a walked run's below. Waited for
        // first: skipped, `sweep_fenced` could recover the run before the poll's cancel lands.
        if ctx.shared.is_applying(row.id) {
            ctx.shared.until_applied(row.id).await;
            continue;
        }
        if ctx.shared.walks.is_live(row.run_id) {
            continue;
        }
        let run = match htui_core::store::WorkerStore::run(&writer, row.run_id).await {
            Ok(Some(run)) => run,
            Ok(None) => continue,
            Err(err) => {
                tracing::debug!(
                    run = %row.run_id,
                    %err,
                    "the sweep could not read a pending cancel's run; the poll retries it"
                );
                continue;
            }
        };
        if run.kind != RunKind::Graph || run.status != RunStatus::Running {
            continue;
        }
        Box::pin(cancel_run(
            ctx.unaddressed("cancel_run"),
            row.run_id,
            &live,
            Some(row.id),
        ))
        .await;
        // B-5: if the poll took the row first, `cancel_run` returned at once; its application
        // ends here.
        ctx.shared.until_applied(row.id).await;
    }
    true
}

/// The worker's run locks, plus the chats live in this process (B-10): the engine's sweep applies
/// a cancel that lapsed in under `cancels_first`, except on a run a chat drives, whose cancel the
/// poll refuses and keeps pending.
struct ChatFence<'a, L> {
    locks: &'a L,
    live: LiveChats,
}

impl<L: RunFence> RunFence for ChatFence<'_, L> {
    type Guard = L::Guard;

    fn hold(&self, run: RunId) -> Option<Self::Guard> {
        self.locks.hold(run)
    }

    fn chat_live(&self, steps: &[htui_core::model::RunStep]) -> bool {
        chat_free(steps, &self.live).is_err()
    }
}

/// D158: an adopted run's walk, resumed on its own task under its lock.
pub(super) async fn resumed<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
) {
    ctx.tag(run).await;
    let walk = ctx.shared.walks.child(run);
    // OQ-6, blueprint B-10: a run whose resume keeps failing is adopted as any other (a sweep
    // never re-adopts a lease this process owns, plan D88), and its resume waits here.
    if let Some(due) = ctx.shared.backoff_due(run) {
        tokio::select! {
            biased;
            () = walk.token.cancelled() => {
                // Shutdown while waiting: the adopted lease is this owner's; give it back.
                if let Some(store) = ctx.host.writer()
                    && let Err(err) =
                        htui_core::store::WorkerStore::release_lease(&store, run, ctx.shared.owner)
                            .await
                {
                    tracing::warn!(%run, %err, "releasing a backed-off run's lease failed; it lapses");
                }
                return;
            }
            () = tokio::time::sleep_until(due) => {}
        }
    }
    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return;
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            // The sweep made this process the run's lease owner, and plan D88 keeps every later
            // sweep of it off that lease: only the dead-walk pre-pass gives it back to adopt.
            ctx.shared.dead_walks.mark(run);
            return ctx.refuse(message);
        }
    };
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    match walked(&walk, engine.resume(run)).await {
        None => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(
            Resume::Walked(rest)
            | Resume::TopologyChanged { rest, .. }
            | Resume::SnapshotTampered { rest, .. },
        )) => {
            ctx.shared.clear_backoff(run);
            ctx.publish(Some(run), FrameKind::Rested(rest));
        }
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Err(err)) => {
            if ctx.shared.role == Role::Worker && backs_off(&err) {
                ctx.shared.step_backoff(run);
            }
            ctx.refuse(err.to_string());
        }
    }
    drop(guard);
}

/// §8.6: one request, start to answer.
pub(super) async fn run_request<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    request: OrchRequest,
    live: LiveChats,
) {
    match request {
        OrchRequest::Command(Command::StartRun {
            item,
            mode,
            repo_scope,
            workspace,
            on,
        }) => start_run(ctx, item, mode, repo_scope, workspace, on).await,
        OrchRequest::Command(Command::Unblock { item }) => unblock(ctx, item).await,
        OrchRequest::Command(Command::Collect { run, consents }) => {
            collect(ctx, run, consents).await;
        }
        OrchRequest::Command(command @ Command::CloseOut { item, .. }) => {
            let _ = ctx.tag.item.set(item);
            let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
                Ok(kit) => kit,
                Err(message) => return ctx.refuse(message),
            };
            let driver =
                |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
            match kit.engine(&driver).dispatch(command).await {
                Ok(outcome) => ctx.done(outcome),
                Err(err) => ctx.refuse(err.to_string()),
            }
        }
        // MOD-42 B-20: every cancel of a live run is a durable command (D12).
        OrchRequest::Command(Command::CancelRun { run }) => {
            cancel_run(ctx, run, &live, None).await;
        }
        OrchRequest::Command(command) => {
            let (run, preempt) = match &command {
                Command::PromoteStep { run, .. } => (*run, Preempt::IfLive),
                Command::AnswerGate { run, .. }
                | Command::RetryStep { run, .. }
                | Command::SelectFanout { run, .. }
                | Command::AcceptArtifact { run, .. } => (*run, Preempt::Never),
                Command::StartRun { .. }
                | Command::Unblock { .. }
                | Command::CloseOut { .. }
                | Command::CancelRun { .. }
                | Command::Collect { .. } => {
                    unreachable!("matched above")
                }
            };
            on_run(ctx, run, command, preempt, &live).await;
        }
        OrchRequest::CloseOutPreview { item } => {
            let _ = ctx.tag.item.set(item);
            let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
                Ok(kit) => kit,
                Err(message) => return ctx.refuse(message),
            };
            let driver =
                |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
            match kit.engine(&driver).close_out_preview(item).await {
                Ok(preview) => ctx.answer(RunReply::Orch(OrchReply::CloseOutPreview(Box::new(
                    preview,
                )))),
                Err(err) => ctx.answer(RunReply::Failed {
                    request: ctx.name,
                    message: err.to_string(),
                }),
            }
        }
        OrchRequest::Cleanup { run } => cleanup(ctx, run).await,
    }
}

/// Whether a command stops a live walk of its run before it waits for the lock (D157, D187).
/// MOD-42 plan D11: the stop is graceful ([`Walks::preempt_gracefully`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Preempt {
    /// `PromoteStep`, and `CancelRun` of a queued run (B-20): only a walk of this process that
    /// is live.
    IfLive,
    /// Every other verb waits for the walk to rest.
    Never,
}

/// `StartRun` (D186): enqueue, then — under the run's lock and token — claim and walk.
pub(super) async fn start_run<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    item: ItemId,
    mode: htui_core::model::RunMode,
    repo_scope: Option<Vec<RepoId>>,
    workspace: Option<WorkspaceId>,
    on: Option<BoxId>,
) {
    let _ = ctx.tag.item.set(item);
    let kit = match Kit::read(&ctx.shared, &ctx.host, true).await {
        Ok(kit) => kit,
        Err(message) => return ctx.refuse(message),
    };
    if let Some(refusal) = kit.walking_refusal() {
        return ctx.refuse(refusal);
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    // The UI went while the parts were read: no run is enqueued for nobody to walk.
    if ctx.shared.walks.closed() {
        return ctx.refuse(PREEMPTED.to_owned());
    }
    let row = match engine
        .enqueue_on(item, mode, repo_scope, workspace, on)
        .await
    {
        Ok(row) => row,
        Err(err) => return ctx.refuse(err.to_string()),
    };
    let run = row.id;
    // Blueprint B-9: the run is this task's before anything awaits, so a claim scan that read it
    // meanwhile skips it.
    let walk = ctx.shared.walks.child(run);
    let _ = ctx.tag.run.set(run);
    ctx.publish(Some(run), FrameKind::Started);
    // Plan D12: on a `worker` box the TUI only enqueues; the box's worker claims the run.
    if kit.tails == Tails::HandBack {
        return ctx.done(CommandOutcome::Started {
            run,
            rest: Rest {
                run: RunStatus::Queued,
                position: None,
                failure: None,
            },
        });
    }
    // MOD-43 M1 (P9): a run another box drives (a machine picked or cascaded to) is queued for
    // it, as the hand-back above: that box claims it, and nothing here queues it for a retry.
    // R1b: the driver is the enqueued row's, never a read after it that could fail.
    if row.driver() != kit.box_id {
        return ctx.done(CommandOutcome::Started {
            run,
            rest: Rest {
                run: RunStatus::Queued,
                position: None,
                failure: None,
            },
        });
    }
    // M5 D84: the enqueued row's, so a refused claim joins the queue with no await after the
    // refusal.
    let queued_at = row.queued_at;

    let Some(guard) = ctx.shared.lock_unless_cancelled(run, &walk).await else {
        return ctx.refuse(PREEMPTED.to_owned());
    };
    let ended = ctx.shared.ended.load(Ordering::SeqCst);
    let mut missed = false;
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
            // A task that ended during the claim may have found the queue still empty and
            // retried nothing; this task retries in its place.
            missed = ctx.shared.ended.load(Ordering::SeqCst) != ended;
            ctx.refuse(err.to_string());
        }
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
    if missed {
        claim_queued(&ctx).await;
    }
}

/// Every verb on one run: preempt as the verb says, lock, dispatch (§8.6).
///
/// D212 (review H3): a verb that would move the run under a live chat ([`moves_the_run`]) is
/// refused first, before it preempts or waits, with [`chat_free`]'s sentence — published for the
/// item, because the task is tagged (D200).
pub(super) async fn on_run<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
    command: Command,
    preempt: Preempt,
    live: &LiveChats,
) {
    let _answered = on_run_unless_claimed(&ctx, run, command, preempt, live, false).await;
}

/// [`on_run`]'s body. With `claimed_back`, an error that says a claim won the race with the
/// command ([`lost_to_a_claim`]) is not answered but handed back, the run's lock released, so a
/// cancel can take D12 step 2's durable path; every other ending is answered here.
pub(super) async fn on_run_unless_claimed<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    run: RunId,
    command: Command,
    preempt: Preempt,
    live: &LiveChats,
    claimed_back: bool,
) -> Option<EngineError> {
    let early = ctx.tag(run).await;
    if moves_the_run(&command) && !live.is_empty() {
        let refusal = match ctx.host.run_steps(run).await {
            Ok(steps) => chat_free(&steps, live).err().map(|err| err.to_string()),
            Err(err) => Some(err.to_string()),
        };
        if let Some(refusal) = refusal {
            ctx.refuse(refusal);
            return None;
        }
    }
    if preempt == Preempt::IfLive && ctx.shared.walks.is_live(run) {
        // MOD-125 M2 D7 (+ Q1): `p` in a stopped workspace is refused before it preempts, on the
        // row read before the lock, so a stop in flight keeps its own grace and `STOP_SLACK`. A
        // cancel preempts all the same; the check under the lock below still covers a stop that
        // lands meanwhile.
        if matches!(command, Command::PromoteStep { .. })
            && let Some(writer) = ctx.host.writer()
            && let Some(refusal) =
                stopped_workspace_refusal(&ctx.host, &writer, early.as_ref()).await
        {
            ctx.refuse(refusal);
            return None;
        }
        ctx.shared
            .walks
            .preempt_gracefully(run, ctx.shared.cancel_grace, CANCEL_SLACK)
            .await;
    }
    let walk = ctx.shared.walks.child(run);
    let Some(guard) = ctx
        .shared
        .lock_announcing(run, &walk, || ctx.publish(Some(run), FrameKind::Waiting))
        .await
    else {
        ctx.refuse(PREEMPTED.to_owned());
        return None;
    };
    let kit = match Kit::read(&ctx.shared, &ctx.host, false).await {
        Ok(kit) => kit,
        Err(message) => {
            ctx.refuse(message);
            return None;
        }
    };
    if let Some(refusal) = kit.refusal(&command) {
        ctx.refuse(refusal);
        return None;
    }
    // `project_id` never changes, so the row read before the lock stands in for a failed one.
    let row = ctx.tag_run(&kit.writer, run).await.or(early);
    // MOD-125 M2 D7 (+ Q1): the walking commands, `p` included, wait for the workspace's resume.
    // `R` is the claim's refusal (M1), and `c`, `C` and `T` walk nothing.
    if matches!(
        command,
        Command::AnswerGate { .. }
            | Command::RetryStep { .. }
            | Command::SelectFanout { .. }
            | Command::AcceptArtifact { .. }
            | Command::PromoteStep { .. }
    ) && let Some(refusal) =
        stopped_workspace_refusal(&ctx.host, &kit.writer, row.as_ref()).await
    {
        ctx.refuse(refusal);
        return None;
    }
    let driver = |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
    let engine = kit.engine(&driver);
    let promoting = matches!(command, Command::PromoteStep { .. });
    match walked(&walk, engine.dispatch(command)).await {
        // MOD-42 B-3: a walk that stopped on its control was preempted, gracefully.
        None | Some(Err(EngineError::Cancelled { .. })) => {
            engine.abandoned(run).await;
            ctx.refuse(PREEMPTED.to_owned());
        }
        Some(Ok(CommandOutcome::Promoted {
            step,
            rest,
            opening,
        })) => {
            let via = match opening.path {
                OpeningPath::Resume { .. } => Via::Resumed,
                OpeningPath::Handoff { .. } => Via::Handoff,
            };
            ctx.answer(RunReply::Orch(OrchReply::Promoted {
                step,
                run,
                phase: opening.phase.clone(),
                agent: opening.agent_name.clone(),
                model: opening.model.clone(),
                via,
            }));
            ctx.publish(Some(run), FrameKind::Rested(rest));
            // D181: the chat binding is the loop's; the runtime's event channel reaches it. The
            // run's project comes from the row read before the dispatch, or read again now: a
            // promotion whose chat cannot be bound is answered, never left waiting.
            let project = match row {
                Some(row) => Ok(row.project_id),
                None => htui_core::store::WorkerStore::run(&kit.writer, run)
                    .await
                    .and_then(|row| {
                        row.map(|row| row.project_id)
                            .ok_or_else(|| StoreError::NotFound {
                                entity: "run",
                                id: run.to_string(),
                            })
                    }),
            };
            if let Some(addr) = ctx.addr.clone() {
                match project {
                    Ok(project) => {
                        let _ = ctx.shared.events.send(RunServed::Attach {
                            addr,
                            promoted: Box::new(Promoted {
                                run,
                                step,
                                project,
                                opening: *opening,
                            }),
                            ended: ChatEnd {
                                publisher: Arc::new(ctx.shared.publisher.clone()),
                                tag: Arc::clone(&ctx.tag),
                            },
                        });
                    }
                    Err(err) => ctx.answer(RunReply::Failed {
                        request: ctx.name,
                        message: format!(
                            "the step was promoted, but its run could not be read to bind its chat: {err}"
                        ),
                    }),
                }
            }
        }
        Some(Ok(outcome)) => ctx.done(outcome),
        // MOD-42 OQ-3: on a `worker` box a live lease elsewhere is the box's worker walking the
        // run, and its live session cannot be handed to this process's chat.
        Some(Err(EngineError::LeaseHeld { run: held }))
            if promoting && kit.tails == Tails::HandBack =>
        {
            ctx.refuse(promote_needs_the_walker(held));
        }
        Some(Err(err)) if claimed_back && lost_to_a_claim(&err) => {
            drop(guard);
            return Some(err);
        }
        Some(Err(err)) => ctx.refuse(err.to_string()),
    }
    drop(guard);
    None
}
