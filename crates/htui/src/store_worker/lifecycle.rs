//! The worker's lifecycle: spawning, hosting the runtimes, beats, dial, online and offline, hints
//! and the refresher.

use super::*;

/// The least time between two pushes of the relay's link to Settings (MOD-47 M4 F2 M2): a link
/// that flaps cannot flood the UI, and the push after the pause carries the latest state.
pub const LIVE_LINK_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// Spawns the worker. The `Backend` moves in and no other task can reach it afterwards (plan D4).
///
/// The loop is a `select!` over three sources — the UI's requests, the connect task's
/// [`ConnEvent`]s and a reconnect ticker — and it owns every backend swap:
///
/// - [`ConnEvent::Online`] replaces `Offline { cache, .. }` with `Online { pg, cache }` (the same
///   mirror, not a re-opened one) and starts the [`Refresher`].
/// - [`ConnEvent::MigrationsPending`] holds the store **aside** instead of swapping: the schema is
///   not one this binary has finished writing, so nothing reads through it and no refresher fills
///   the mirror from it. The count is reported in the next [`StoreReply::StoreState`], which is
///   what opens the migration prompt, and [`StoreRequest::ApplyMigrations`] is what makes the swap
///   happen. (Blueprint D.2 swaps here and applies through `Backend::writable()`;
///   `PgStore::apply_migrations` takes `&mut self`, which a `&PgStore` cannot give — same
///   components, correct ownership.)
/// - [`ConnEvent::Failed`] turns the first `connecting` into `offline · 0s` and nothing else.
/// - An `Online` backend that stops answering goes the other way: a [`StoreError::Unreachable`]
///   from a served request, or the same from the [`Refresher`]'s last pass, swaps `Online` back
///   for `Offline { since: Some(now) }` over the same mirror, aborts the refresher and lets the
///   ticker start dialling again. The request that noticed still gets its
///   [`StoreReply::Failed`]: exactly one reply per request, whatever the backend did.
/// - The ticker re-dials every [`connect::RECONNECT`], and only while there is a DSN to dial, no
///   writable backend and no store waiting for an answer to the migration prompt. Its missed-tick
///   behaviour is `Delay`, not the default `Burst`: a dial that overran its slot - a ten-second
///   acquire timeout inside a thirty-second interval, or a laptop that was suspended - must not
///   be followed by a queue of catch-up dials fired back to back.
/// - A **box heartbeat** at loop start and every `Started::box_heartbeat`
///   ([`connect::BOX_HEARTBEAT`]) after it while the backend is `Online`: `PgStore::touch_box` on
///   a spawned task, one at a time, its failure only logged (MOD-40 plan D7). It stamps
///   `executor_seen_at` too when the TUI is the box's executor (MOD-43 M3 P3). A Memory backend
///   (`--demo`) beats as well, inline, its first beat before the first request is served:
///   `MemStore::touch_box` on its own box as `tui` (MOD-43 M3 R1a, P-FC 6).
/// - A **hint listener** ([`hints::listen`]) while the backend is `Online` and
///   `Started::hints` is set (MOD-43 M2 P7): started where the refresher is, stopped wherever it
///   is. Its hints are throttled to one flush per 250 ms window; a flush tells the Runs pane's
///   subscribers which items moved and re-reads every followed step it names.
/// - **Followers** (P8): a [`StoreRequest::StepEvents`] answered from a server follows the step
///   while it is `pending` or `running`, sending its new rows as [`StoreReply::StepTail`] at the
///   request's address, on a hint and every two seconds besides. Going offline parks them (no
///   reads, the replay still `following`); the next `Online` or listener `Listening` catches
///   each one up. A follow ends when its step rests, at `SetDsn` and at the shutdown (R1b).
///
/// `started` is the bundle [`connect::start`] hands back; `Started::detached` is the `--demo` and
/// test form, whose event channel is never written and whose ticker is disarmed, so the worker
/// behaves exactly as it did in MOD-1 (deviation from blueprint D.2's eight-argument `spawn`: the
/// pieces are the same, passed as the struct that already carries them).
pub fn spawn(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
) -> tokio::task::JoinHandle<()> {
    spawn_with(started, rx, tx, AgentRuntime::production())
}

/// [`spawn`] over a chosen [`AgentRuntime`], so a test can install its own transport registry.
///
/// The runtime lives **inside** this loop: a chat needs the backend (for the writer, the box, the
/// user and the registry row) and the reply sender, and this task is the only owner of both.
pub fn spawn_with(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
) -> tokio::task::JoinHandle<()> {
    let runs = crate::run_worker::production_for(&started.backend);
    spawn_with_runtimes(started, rx, tx, runtime, runs)
}

/// [`spawn_with`] hosting htui's MCP tools (MOD-11 D11): with `tools`, the chat runtime and the
/// run runtime open their leases on the one host, and the loop hands it the current writable
/// backend at the top of every iteration (B-2, `host_the_backend`), so a session opened after a
/// `SetDsn` writes to the new server.
///
/// With `secrets` (MOD-10 D15), the chat runtime and the run runtime resolve provider projects'
/// secrets through the one source, so a provider's login latch and cool-down are the process's,
/// not one runtime's. `None` for both is [`spawn_with`] exactly.
///
/// MOD-117 M3 D10: unless the backend is a memory one (`--demo`), both runtimes share one
/// [`ComponentHost`](crate::component_host::ComponentHost) over `secrets`: the chat runtime serves
/// the component requests through it, the run runtime brings a run's components up through it,
/// and both take its one compose lock per workspace.
///
/// MOD-136 M3 T8 (S4, S9): with `starter` (the late starter `tools` was built with), the run
/// runtime's production `RunStarter` is bound to it once the runtime is configured, so a
/// coordinator's `item_enqueue` reaches the engine; `None` binds nothing. Unless the backend is a
/// memory one (`--demo`), the run runtime also gets htui's config root as its coordinator root,
/// where a checklist turn runs; a demo opens no checklist turn.
///
/// MOD-136 M4 T8 (S5): with `relayer` (the late relayer `tools` was built with), the run runtime's
/// production `TurnRelayer` is bound to it the same way, so a workspace coordinator's
/// `coordinator_relay` opens a turn of a project's coordinator; `None` binds nothing.
#[expect(
    clippy::too_many_arguments,
    reason = "the loop is handed the one late seam per tool host builder (starter, relayer) beside \
              its channels and runtimes; a struct would rename the arity, not reduce it"
)]
pub fn spawn_hosted(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
    tools: Option<Arc<htui_mcp::McpHost<Backend>>>,
    secrets: Option<Arc<dyn SecretSource>>,
    starter: Option<Arc<htui_orch::tools::LateStarter>>,
    relayer: Option<Arc<htui_orch::tools::LateRelayer>>,
) -> tokio::task::JoinHandle<()> {
    let mut runtime = runtime;
    let mut runs = crate::run_worker::production_for(&started.backend);
    if let Some(host) = component_host_for(&started.backend, secrets.as_ref()) {
        runtime = runtime.with_components(Arc::clone(&host));
        runs = runs.with_components(Arc::new(crate::component_host::LocalComponents::new(host)));
    }
    if let Some(source) = &secrets {
        runtime = runtime.with_secret_source(Arc::clone(source));
        runs = runs.with_secret_source(Arc::clone(source));
    }
    if !matches!(started.backend, Backend::Memory(_)) {
        match htui_store::identity::config_root() {
            Ok(root) => runs = runs.with_coordinator_root(root),
            Err(err) => tracing::debug!(%err, "no coordinator root: no checklist turn opens"),
        }
    }
    if let Some(host) = &tools {
        (runtime, runs) = host_the_runtimes(runtime, runs, host);
    }
    // `run_starter` holds the shared state `configure` needs alone, so it comes after the last
    // builder (claim 15).
    if let Some(late) = &starter {
        late.bind(runs.run_starter(started.backend.clone()));
    }
    // `turn_relayer` holds the shared state alone too, so it follows the last builder (the
    // coordinator root above included).
    if let Some(late) = &relayer {
        late.bind(runs.turn_relayer(started.backend.clone()));
    }
    spawn_with_concepts(
        started,
        rx,
        tx,
        runtime,
        runs,
        // MOD-159 M1 plan D8: the TUI indexes each collection whose lease it holds while online.
        ConceptsRuntime::production().with_index_job(),
        tools,
    )
}

/// The process's component host over `secrets` (MOD-117 M3 D10), `None` over a memory backend:
/// that is `htui --demo` outside tests, as [`run_worker::production_for`](crate::run_worker::production_for)
/// decides, where start and stop are off and a run with components is refused.
pub(super) fn component_host_for(
    backend: &Backend,
    secrets: Option<&Arc<dyn SecretSource>>,
) -> Option<Arc<crate::component_host::ComponentHost>> {
    (!matches!(backend, Backend::Memory(_))).then(|| {
        Arc::new(crate::component_host::ComponentHost::production(
            secrets.cloned(),
        ))
    })
}

/// Both runtimes open their leases on `host` (MOD-11 D11). The run runtime gets it through
/// [`SharedToolHost`], so its shutdown leaves the host to the loop (T6 ADV-2).
pub(super) fn host_the_runtimes(
    runtime: AgentRuntime,
    runs: RunRuntime,
    host: &Arc<htui_mcp::McpHost<Backend>>,
) -> (AgentRuntime, RunRuntime) {
    (
        runtime.with_tool_host(Arc::clone(host) as Arc<dyn htui_orch::tools::ToolHost>),
        runs.with_tool_host(Arc::new(SharedToolHost(Arc::clone(host)))),
    )
}

/// The steps a chat of this process is live on (blueprint D206): the runtime's chats whose
/// session task is still running (`AgentRuntime::live_steps`).
pub(crate) fn live_chats(runtime: &AgentRuntime) -> LiveChats {
    LiveChats::of(runtime.live_steps())
}

/// What the loop does with a [`RunServed`] that is not a plain reply (blueprint D181): the
/// runtime's event channel carries only `Attach`.
///
/// A promotion's engine writes are done and `Orch(Promoted)` has answered the request, so the chat
/// runtime binds a session to the promoted step (MOD-4 plan D165). Its task answers the same
/// address with `ChatAccepted` and every frame after it; a refusal is answered here, once.
pub(super) async fn on_run_served(
    served: RunServed,
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    match served {
        RunServed::Attach {
            addr,
            promoted,
            ended,
        } => {
            match runtime
                .attach_promoted(backend, tx, addr.clone(), *promoted)
                .await
            {
                Served::Start { step_id, task } => {
                    runtime.attach(step_id, tokio::spawn(ended.after(task)));
                }
                Served::Reply(reply) => {
                    let _ = tx.send(ReplyEnvelope {
                        seq: addr.seq,
                        origin: addr.origin,
                        reply,
                    });
                }
                Served::Deferred => {}
            }
        }
        other @ (RunServed::Reply(_) | RunServed::Deferred) => {
            debug_assert!(false, "the run runtime's event channel carries only Attach");
            tracing::error!(?other, "a run event that is not an attach was dropped");
        }
    }
}

/// The projects the cache refresher follows for an `Items` read of `scope` (plan D9): the scope's
/// own, then the workspace's scope row (MOD-147 D1), which joins no workspace and so is never in
/// `scope.project_ids`.
///
/// The row is looked up once per workspace and remembered in `scope_rows`: a workspace's scope row
/// never changes. The nil startup scope (`WorkspaceId::default()`, before any workspace is chosen)
/// is not looked up at all, so it costs no round trip per read (MOD-147 M1 R1). `Ok(None)` is not
/// remembered (an offline mirror may not hold the row yet), and a failed lookup is logged and
/// skipped, so the read the user asked for still follows its projects.
pub(super) async fn refresher_projects(
    backend: &Backend,
    scope: &Scope,
    scope_rows: &mut BTreeMap<WorkspaceId, ProjectId>,
) -> Vec<ProjectId> {
    let mut ids = scope.project_ids.clone();
    if scope.workspace_id.as_uuid().is_nil() {
        return ids;
    }
    let row = match scope_rows.get(&scope.workspace_id) {
        Some(row) => Some(*row),
        None => match backend.scope_project(scope.workspace_id).await {
            Ok(Some(row)) => {
                scope_rows.insert(scope.workspace_id, row);
                Some(row)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(%err, "the workspace's scope row was not read; the refresher follows its projects alone");
                None
            }
        },
    };
    ids.extend(row.filter(|row| !ids.contains(row)));
    ids
}

/// [`spawn_with`] over a chosen [`RunRuntime`] too (plan D153): the orchestrator's runtime lives
/// inside this loop beside the chat one, for the same reason.
///
/// Beyond [`spawn_with`]'s three sources, the loop owns the run runtime's event receiver and a
/// sweep ticker of `runs.sweep_every()` (D190), guarded on a writer; it sweeps at start when the
/// backend has one and after every `Online` swap. A command-poll ticker of
/// `htui_worker::worker::COMMAND_POLL` (MOD-42 plan D13) sits beside the sweeper, guarded the
/// same way.
pub fn spawn_with_runtimes(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
    runs: RunRuntime,
) -> tokio::task::JoinHandle<()> {
    // MOD-64 D231: the production concepts runtime, so no public signature moves.
    spawn_with_concepts(
        started,
        rx,
        tx,
        runtime,
        runs,
        ConceptsRuntime::production(),
        None,
    )
}

/// [`spawn_with_runtimes`] over a chosen [`ConceptsRuntime`] too: crate-private, for a test that
/// needs the loop over a fake index (MOD-64 review 5).
pub(crate) fn spawn_with_concepts(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
    runs: RunRuntime,
    concepts: ConceptsRuntime,
    tools: Option<Arc<htui_mcp::McpHost<Backend>>>,
) -> tokio::task::JoinHandle<()> {
    spawn_with_live(started, rx, tx, runtime, runs, concepts, tools, None)
}

/// [`spawn_with_concepts`] with the live relay's collaborators chosen too (MOD-47 M4 F2): a test
/// runs the loop's relay arm over a fake [`LiveRelayIo`]; `None` is the server's database.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_live(
    started: Started,
    mut rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    mut runtime: AgentRuntime,
    mut runs: RunRuntime,
    mut concepts: ConceptsRuntime,
    tools: Option<Arc<htui_mcp::McpHost<Backend>>>,
    live_io: Option<Arc<dyn LiveRelayIo>>,
) -> tokio::task::JoinHandle<()> {
    let Started {
        mut backend,
        mut events,
        events_tx,
        projects,
        settings,
        box_heartbeat,
        // `mut` since MOD-15 M6: a `SetDsn` replaces the closure so every later tick dials the
        // **new** server, and a `ClearDsn` drops it so none dials a credential the user just
        // deleted (D11 step 7, D13).
        mut reconnect,
        // What `connect::apply_dsn` needs (D20); `None` from `detached`, which is what makes
        // `SetDsn` refuse under `--demo` and in a test that did not ask for one.
        connect,
        // MOD-43 M2 P7: whether an `Online` backend keeps a hint listener; `false` from
        // `detached`.
        hints,
    } = started;

    tokio::spawn(async move {
        // MOD-43 M2 P7: the hint listener's channel and slot, the throttle, and the followed
        // steps. The slot keeps the sender, so `hints_rx` never closes while the loop lives.
        let (hints_tx, mut hints_rx) = mpsc::unbounded_channel();
        // MOD-47 M4 D10: the live relay's channel, held by the same slot.
        // Bounded, and the relay never waits on it: a delta that finds it full is dropped and
        // the loop catches up from Postgres instead (F2 L3).
        let (live_tx, mut live_rx) = mpsc::channel(crate::live_relay::LIVE_QUEUE);
        let mut listener = HintSlot::new(hints, hints_tx, live_tx).with_live_io(live_io);
        // MOD-47 M4 F2 M2: the relay's link, pushed to whoever last asked Settings > Live relay
        // (origin and seq of that request), at most once per `LIVE_LINK_EVERY`.
        let mut live_link = listener.live_link();
        live_link.borrow_and_update();
        let mut live_watch: Option<(Origin, Seq)> = None;
        let mut live_link_due: Option<tokio::time::Instant> = None;
        let mut live_link_sent = tokio::time::Instant::now() - LIVE_LINK_EVERY;
        let mut gate = HintGate::default();
        let mut followers = Followers::default();
        // The last `Heard::Lost` sentence, so a listener that keeps failing the same way warns
        // once; a `Listening` forgets it.
        let mut lost: Option<String> = None;
        let mut follow_poll =
            tokio::time::interval_at(tokio::time::Instant::now() + FOLLOW_POLL, FOLLOW_POLL);
        follow_poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Unlike the refresher, which only `go_online` starts, a backend that is `Online` when
        // the loop starts (the `Started::detached(Online)` test form) gets its listener here
        // (MOD-43 M2 P-FC 7). `start` hands over an `Offline` backend, and its listener starts
        // at the `Online` that follows.
        listener.start(&backend);
        // How many migrations are waiting, and the store that is waiting to apply them.
        let mut pending: Option<usize> = None;
        let mut held: Option<PgStore> = None;
        let mut refresher: Option<Refresher> = None;
        // The refresher's last pass outcome, for as long as there is a refresher.
        let mut health: Option<watch::Receiver<Option<StoreError>>> = None;
        // The last dial's outcome, for the connection section's Status row (MOD-15 M6, B-5).
        // Forgotten by a `SetDsn`, whose swap makes the previous server's outcome a fact about a
        // database this session has left.
        let mut last_attempt: Option<Attempt> = None;
        // Which server the spawned dials are for (ruling O-1, hazard H-6). Every dial captures the
        // generation it was spawned under and drops its `ConnEvent` when `SetDsn` has moved it:
        // otherwise the old server's `PgStore` is installed over the **new** mirror, and this
        // database's reads are answered from another database's cache (PRD `:373`).
        let dials = Arc::new(AtomicU64::new(0));
        // `interval_at`, not `interval`: the first tick of an `interval` completes immediately,
        // which would re-dial in the same breath as `start`'s own attempt.
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + connect::RECONNECT,
            connect::RECONNECT,
        );
        // A dial that overran its slot must not then be followed by a burst of catch-up dials.
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        // D181, D190: the run runtime's events and its sweep ticker are loop locals, like the two
        // above, so a handler may borrow `runs` (H-4).
        let mut run_events = runs.take_events();
        let mut sweep_every = runs.sweep_every();
        let mut sweeper = sweep_ticker(sweep_every);
        // MOD-42 plan D13: the command poll's ticker, beside the sweeper; first tick at once.
        let mut commands = tokio::time::interval(htui_worker::worker::COMMAND_POLL);
        commands.set_missed_tick_behavior(MissedTickBehavior::Delay);
        if backend.writer().is_some() {
            runs.sweep(&backend, &tx);
        }
        // MOD-40 plan D7 (C4): the box heartbeat's ticker, `Delay` on a missed one like the two
        // above, and the beat in flight, if any (blueprint B14). MOD-43 M3 P3: the first beat is
        // at once, so a TUI opened on a `tui` box after a long gap stamps `executor_seen_at`
        // before its own queued runs could read "no worker" for a whole period.
        let mut box_beat = tokio::time::interval(box_heartbeat);
        box_beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut beat: Option<tokio::task::JoinHandle<()>> = None;
        // MOD-43 M3 R1a (P-FC 6): a Memory backend's first beat is here, before the first
        // request is served, so `--demo`'s first Runs read already finds its own box seen; the
        // ticker's immediate first tick is spent on it, and the arm below beats every period.
        if let Backend::Memory(store) = &backend {
            beat_memory(store).await;
            box_beat.tick().await;
        }
        // MOD-147 D1: each workspace's scope row, once a read has named it ([`refresher_projects`]).
        let mut scope_rows: BTreeMap<WorkspaceId, ProjectId> = BTreeMap::new();

        loop {
            // MOD-11 B-2 (H-10): the backend this iteration serves is the one a tool session
            // opened from now on writes to — robust to every site below that swaps or mutates it.
            if let Some(host) = &tools {
                host_the_backend(host, &backend);
            }
            // MOD-158 D6 (blueprint P-2), the same rule: the concepts index reads the `qdrant_url`
            // row through this iteration's writable store, or through none. A pointer swap.
            concepts.publish(&backend);
            // The first sweep reads `lease_ttl_seconds`; the ticker follows it.
            if runs.sweep_every() != sweep_every {
                sweep_every = runs.sweep_every();
                sweeper = sweep_ticker(sweep_every);
            }
            tokio::select! {
                envelope = rx.recv() => {
                    // The UI is gone; there is nobody left to answer.
                    let Some(envelope) = envelope else { break };

                    // Publish the scope so the refresher follows what the user is looking at
                    // (plan D9). On every `Items` request, not only on a change: the send is a
                    // pointer swap and a missed update mirrors the wrong project.
                    // MOD-147 D1: with the workspace's scope row, so its kinds, items and owner
                    // documents are mirrored too; `Scope` itself never carries it.
                    if let StoreRequest::Items { scope, .. } = &envelope.request {
                        projects.send_replace(
                            refresher_projects(&backend, scope, &mut scope_rows).await,
                        );
                    }
                    // A deleted workspace's scope row went with it; forget it.
                    if let StoreRequest::DeleteWorkspace(id) = &envelope.request {
                        scope_rows.remove(id);
                    }

                    let reply = match &envelope.request {
                        StoreRequest::StoreState => StoreReply::StoreState {
                            label: backend.label(),
                            migrations_pending: pending,
                            below_target: backend
                                .writable()
                                .and_then(PgStore::below_target)
                                .map(str::to_owned),
                        },
                        StoreRequest::ApplyMigrations if held.is_some() => {
                            // `if held.is_some()` above, so this cannot be the `None` arm; the
                            // store has to be moved out to be applied (`&mut self`).
                            match held.take() {
                                Some(mut pg) => {
                                    // What `box.toml` said: this store connected to a pending
                                    // schema, so nothing has registered it yet (MOD-7 D3).
                                    let presented = pg.identity().clone();
                                    match pg.apply_migrations().await {
                                        Ok(()) => {
                                            let applied = pending.take().unwrap_or(0);
                                            tracing::info!(applied, "schema migrations applied");
                                            // MOD-7 D3: this bootstrap registered the box, so
                                            // a minted id is written back here, as
                                            // `try_connect` does over an up-to-date schema.
                                            // F1: and remembered for the session's later dials,
                                            // which present it while `box.toml` cannot be
                                            // rewritten instead of minting one row per tick.
                                            if let Some(ctx) = connect.as_ref() {
                                                if let Err(err) = connect::persist_registration(
                                                    &ctx.config_root, &presented, &pg,
                                                ) {
                                                    tracing::warn!(
                                                        %err,
                                                        "the registered box id was not written back to box.toml"
                                                    );
                                                }
                                                ctx.registered.record(&presented, &pg);
                                            }
                                            go_online(
                                                &mut backend, pg, &mut refresher, &mut health,
                                                &mut listener, &projects, settings,
                                            ).await;
                                            // MOD-43 M2 R1b: so do the parked followers.
                                            catch_up(
                                                &backend, &mut followers, &mut follow_poll, &tx,
                                            ).await;
                                            // MOD-7 D11: the registration probe, then D190's sweep.
                                            runtime.on_online(&backend, &tx);
                                            runs.sweep(&backend, &tx);
                                            StoreReply::MigrationsApplied { applied }
                                        }
                                        Err(err) => {
                                            // Still pending, still held: `y` can be answered
                                            // again.
                                            held = Some(pg);
                                            failed("apply_migrations", &err)
                                        }
                                    }
                                }
                                None => StoreReply::MigrationsApplied { applied: 0 },
                            }
                        }
                        // The four connection requests, kept by the loop for the reason
                        // `ApplyMigrations` above is kept: the read needs this loop's memory of the
                        // last dial and of `--offline`, and each writer rewires at least two of
                        // `backend`, `refresher`, `health`, `held`, `reconnect` and `dials`, none
                        // of which `try_serve`'s `&Backend` can reach (MOD-15 M6 D9, flag K).
                        StoreRequest::ConnectionInfo => {
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("connection_info", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // D11's eight steps, in this order and no other. Everything that can fail
                        // happens **before** the swap at (6); nothing after it may fail, because a
                        // half-applied swap is a mirror handle for one database answering another
                        // database's reads.
                        StoreRequest::SetDsn(dsn) => 'set: {
                            // (0) A demo session has no keyring and no mirror (D10).
                            if matches!(backend, Backend::Memory(_)) {
                                break 'set StoreReply::Failed {
                                    request: "set_dsn",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            }
                            // (0') No context is `Started::detached` outside `--demo`: there is no
                            // config root to open a mirror under and no timeout to dial with.
                            let Some(ctx) = connect.as_ref() else {
                                break 'set StoreReply::Failed {
                                    request: "set_dsn",
                                    message: connection::NO_WORKER.to_owned(),
                                };
                            };
                            // (1) The DSN parsed on the UI side of the seam - it is a `Dsn`, so it
                            // parsed. (2) the keyring write and (3) the new mirror are
                            // `apply_dsn`'s, in that order: a mirror opened for a DSN that was
                            // never stored is a lie the next launch inherits. A failure in either
                            // leaves `backend`, `refresher`, `health`, `held` and `reconnect`
                            // exactly as they were.
                            let applied = match connect::apply_dsn(dsn.clone(), ctx).await {
                                Ok(applied) => applied,
                                Err(err) => break 'set failed("set_dsn", &err),
                            };
                            // (4) The refresher mirrored the **old** server and the health watch
                            // was armed for it. Aborted before the close below, so its last write
                            // is not in flight while the pool goes.
                            if let Some(previous) = refresher.take() {
                                previous.abort();
                            }
                            health = None;
                            // MOD-43 M2 P7, P8: so did the hint listener, and every follow
                            // reads the old server: each ends with its last frame.
                            listener.stop();
                            end_follows(&mut followers, &tx);
                            // (5) The old mirror's pool, closed rather than dropped: dropping the
                            // last handle closes it asynchronously, which is the race
                            // `CacheStore::close` exists to avoid (`cache/mod.rs:216-224`).
                            if let Some(old) = backend.cache() {
                                old.close().await;
                            }
                            // (6) Nothing from here on can fail. The old `PgStore`, and the one
                            // held aside for a migration prompt, both belong to the old server;
                            // their pools close when the old backend drops. The generation moves
                            // here, so every dial spawned before this point discards its event.
                            held = None;
                            pending = None;
                            dials.fetch_add(1, Ordering::SeqCst);
                            // Every walk goes back to the server it was claimed on, and the run
                            // runtime forgets the old server's parts and queue (MOD-4 T6).
                            runs.forget_server();
                            backend = Backend::Offline {
                                cache: applied.cache,
                                // `since: None` renders `connecting`, which is what the top bar
                                // should say while the dial is in flight; `--offline` never reads
                                // `connecting`, because nothing is in flight (D12).
                                since: if ctx.offline { Some(Utc::now()) } else { None },
                            };
                            // MOD-11 B-2, T6 ADV-1: the one offline backend the tool host takes
                            // (`host_the_backend` keeps the last writable one): every walk was
                            // preempted above, and the old server's pool must not outlive it here.
                            if let Some(host) = &tools {
                                host.set_host(backend.clone());
                            }
                            // (7) Every later tick dials the new server - unless this session was
                            // started with `--offline`, which is a choice the user typed.
                            reconnect = if ctx.offline {
                                None
                            } else {
                                Some(applied.reconnect)
                            };
                            // (8) One immediate dial, on the channel the ticker uses.
                            if let Some(dial) = reconnect.clone() {
                                spawn_dial(dial, events_tx.clone(), &dials);
                            }
                            // The previous server's outcome is not this one's.
                            last_attempt = None;
                            connection::snapshot(&backend, None, connect.as_ref())
                                .await
                                .map_or_else(|err| failed("set_dsn", &err), StoreReply::Connection)
                        }
                        // D13: the keyring entry goes and the dial is disarmed, because the
                        // closure captured the deleted credential by move. A live `Online` backend
                        // is **not** torn down - the pool is not the secret, and throwing a working
                        // connection and its refresher away serves no security end.
                        StoreRequest::ClearDsn => 'clear: {
                            if matches!(backend, Backend::Memory(_)) {
                                break 'clear StoreReply::Failed {
                                    request: "clear_dsn",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            }
                            if let Err(err) = connect::forget_dsn().await {
                                break 'clear failed("clear_dsn", &err);
                            }
                            reconnect = None;
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("clear_dsn", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // D14: the same `rebuild` the two production callers make
                        // (`hierarchy.rs:339`, `catalogue.rs:171-177`). The refresher, if one is
                        // running, refills from cursor zero on its next pass exactly as it does
                        // after those.
                        StoreRequest::RebuildCache => 'rebuild: {
                            let Some(cache) = backend.cache() else {
                                break 'rebuild StoreReply::Failed {
                                    request: "rebuild_cache",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            };
                            if let Err(err) = cache.rebuild().await {
                                break 'rebuild failed("rebuild_cache", &err);
                            }
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("rebuild_cache", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // The chat requests need this loop's own state - the live sessions - and
                        // the probes, the tool-paths write, the installs, the logins and the
                        // secret provider and scope checks (MOD-10 M4 D5, D8) and the catalogue
                        // update (MOD-117 M1 D12, which reads the network) need the runtime
                        // that owns their tasks, so all of them go to the runtime before
                        // `try_serve`, like `ApplyMigrations` above. An install reads the registry
                        // over the network and streams hundreds of megabytes, and a login waits on
                        // a human in a browser, so `Served::Deferred => continue` is the whole of
                        // `R-NF-3` for both: the arm returns having spawned a task and awaited
                        // nothing longer than `box_info()` (blueprint H-9).
                        StoreRequest::PromptPreview { .. }
                        | StoreRequest::ChatStart { .. }
                        | StoreRequest::ChatSend { .. }
                        | StoreRequest::ChatAnswer { .. }
                        | StoreRequest::ChatCancel { .. }
                        | StoreRequest::CoordinatorSend { .. }
                        | StoreRequest::CoordinatorAsk { .. }
                        | StoreRequest::CoordinatorAnswer { .. }
                        | StoreRequest::ChatFollow { .. }
                        | StoreRequest::EditHelp { .. }
                        | StoreRequest::RequirementRewrite { .. }
                        | StoreRequest::ProbeAgents
                        | StoreRequest::ProbeBox
                        | StoreRequest::ProbeTarget(_)
                        | StoreRequest::InstallPlan { .. }
                        | StoreRequest::InstallConfirm { .. }
                        | StoreRequest::InstallCancel
                        | StoreRequest::ToolInstallPlan { .. }
                        | StoreRequest::ToolInstallConfirm { .. }
                        | StoreRequest::TargetInstallPlan { .. }
                        | StoreRequest::TargetInstallConfirm { .. }
                        | StoreRequest::ToolVersions { .. }
                        | StoreRequest::BundleReadiness { .. }
                        | StoreRequest::AuthStart { .. }
                        | StoreRequest::AuthChoose { .. }
                        | StoreRequest::AuthOpen { .. }
                        | StoreRequest::AuthDeliver { .. }
                        | StoreRequest::AuthCancel
                        | StoreRequest::SetToolPaths { .. }
                        | StoreRequest::CheckSecretProvider
                        | StoreRequest::CheckSecretScope { .. }
                        | StoreRequest::UpdateComponentCatalogue
                        // MOD-117 M3 D10: docker and Infisical, from the runtime's tasks.
                        | StoreRequest::ComponentStatus(..)
                        | StoreRequest::StartComponent { .. }
                        | StoreRequest::StopComponent { .. }
                        | StoreRequest::RetireComponents(..)
                        | StoreRequest::SyncComponentSecrets(..) => {
                            match runtime.serve(&backend, &tx, &envelope).await {
                                Served::Reply(reply) => reply,
                                // The session task answers this request itself, once.
                                Served::Deferred => continue,
                                Served::Start { step_id, task } => {
                                    runtime.attach(step_id, tokio::spawn(task));
                                    continue;
                                }
                            }
                        }
                        // Plan D153: every orchestrator command is a task of the run runtime, and
                        // so is every `RunActions` read (D215); `Deferred => continue` is the
                        // whole of `R-NF-3` for them. `Document` is a
                        // read and goes to `try_serve` below (D183).
                        StoreRequest::Orch(_)
                        | StoreRequest::RunStream { .. }
                        | StoreRequest::RunActions(_) => {
                            let live = live_chats(&runtime);
                            match runs.serve(&backend, &tx, &envelope, &live).await {
                                RunServed::Reply(reply) => reply.into(),
                                RunServed::Deferred => continue,
                                attach @ RunServed::Attach { .. } => {
                                    on_run_served(attach, &mut runtime, &backend, &tx).await;
                                    continue;
                                }
                            }
                        }
                        // MOD-64 D231: a search loads a model and calls Qdrant, an index run reads
                        // every item: both are tasks of the concepts runtime, and
                        // `Deferred => continue` is the whole of `R-NF-3`. A Qdrant probe
                        // (MOD-160 D9) may wait the probe's 3 s bound on a dead Qdrant: the same.
                        StoreRequest::SearchConcepts { .. }
                        | StoreRequest::IndexConcepts { .. }
                        | StoreRequest::ProbeQdrant => {
                            match concepts.serve(&backend, &tx, &envelope) {
                                ConceptsServed::Reply(reply) => reply,
                                ConceptsServed::Deferred => continue,
                            }
                        }
                        // MOD-49 review M-1: a listing reads this box's filesystem, and a hung mount
                        // never returns, so it is answered from its own task, like the concepts
                        // arm: `continue` is the whole of `R-NF-3` for it, and `LIST_TIMEOUT`
                        // bounds what the picker waits for. `try_serve` keeps an inline arm for
                        // `serve`'s callers (the harness, `--demo`), which have no loop to stall.
                        StoreRequest::ListDir { path, show_hidden } => {
                            let (path, show_hidden) = (path.clone(), *show_hidden);
                            let (seq, origin, tx) = (envelope.seq, envelope.origin.clone(), tx.clone());
                            tokio::spawn(async move {
                                let reply = match list_dir(&path, show_hidden).await {
                                    Ok(reply) => reply,
                                    Err(err) => failed(LIST_DIR, &err),
                                };
                                let _ = tx.send(ReplyEnvelope { seq, origin, reply });
                            });
                            continue;
                        }
                        // MOD-116 M3 D7: a new project may clone for minutes (bounded by
                        // `CLONE_TIMEOUT`), so it is answered from its own task, as a listing is:
                        // `continue` is the whole of `R-NF-3` for it. The task's errors are its
                        // own `Failed`; the loop's `lost_the_store` does not see them, and the next
                        // read that meets a lost server drops the backend as usual.
                        request @ StoreRequest::NewProject { .. } => {
                            let (request, backend) = (request.clone(), backend.clone());
                            let (seq, origin) = (envelope.seq, envelope.origin.clone());
                            let name = request.name();
                            let serve = async move { workspace_setup::serve(&backend, &request).await };
                            answer_from_own_task(&tx, seq, origin, name, serve);
                            continue;
                        }
                        other => {
                            let served = try_serve(&backend, other).await;
                            if matches!(other, StoreRequest::ResumeQueue { .. }) && served.is_ok() {
                                // MOD-12 D8: a resumed queue is admitted at the next sweep, which
                                // is now.
                                runs.sweep(&backend, &tx);
                            }
                            // This read is what noticed the server had gone. The asking view
                            // still hears back exactly once; the next read finds the mirror.
                            // MOD-37 M4 D3 (R-46), review M1: this swap does **not** preempt.
                            // `Unreachable` here includes sqlx's `PoolTimedOut` - local pool
                            // load with the server up - and a walk is not cut for that. Only
                            // the refresher's arm preempts, and `go_offline` aborts the
                            // refresher, so a loss a read notices first leaves the walks on
                            // the pre-M4 path: the heartbeat fence, then adoption.
                            // MOD-43 M2 R1b: the followers park, as on the refresher's notice.
                            if let Some(err) = lost_the_store(&served) {
                                let _ = go_offline(
                                    &mut backend, &mut refresher, &mut health, &mut listener, err,
                                );
                            }
                            // MOD-160 D5 (blueprint P-2): a URL write or clear, whatever it
                            // answered (a stale or refused one says the row may have moved), has
                            // the index re-read its offer: one cheap read, spawned, never awaited.
                            if other.changes_qdrant_url() {
                                concepts.url_changed();
                            }
                            // F2 M2: this origin is the one the relay's link is pushed to.
                            if other.is_live_relay() {
                                live_watch = Some((envelope.origin.clone(), envelope.seq));
                            }
                            match served {
                                Ok(reply) => stamp_live_link(&listener, other, reply),
                                Err(err) => failed_for(other, &err),
                            }
                        }
                    };

                    // MOD-43 M2 P8: a replay opened from a server follows its step. Read before
                    // the reply moves; registered and woken once after it is sent, so the first
                    // `StepTail` comes after the `StepEvents` it continues.
                    let follow = match (&envelope.request, &reply) {
                        (StoreRequest::StepEvents(step), StoreReply::StepEvents { events, .. })
                            if backend.writable().is_some() =>
                        {
                            let rows = events.as_deref().unwrap_or_default();
                            let follower = Follower::new(envelope.seq, *step, rows);
                            Some((envelope.origin.clone(), follower))
                        }
                        // MOD-43 M2 R1b: a replay read from the mirror is not followed, and it
                        // replaces the one this origin had open, which a parked follower must not
                        // outlive.
                        (StoreRequest::StepEvents(_), _) => {
                            followers.remove(&envelope.origin);
                            None
                        }
                        _ => None,
                    };
                    let answer = ReplyEnvelope { seq: envelope.seq, origin: envelope.origin, reply };
                    if tx.send(answer).is_err() {
                        break;
                    }
                    if let Some((origin, follower)) = follow {
                        followers.start(origin.clone(), follower);
                        wake(&backend, &mut followers, &[origin], &tx).await;
                        // MOD-43 M2 R1b: that read is the poll's; a tick the arm missed while
                        // nothing was followed must not fire a second one at once.
                        follow_poll.reset();
                    }
                }

                // MOD-43 M2 P7: what the hint listener heard.
                Some(heard) = hints_rx.recv() => {
                    match heard {
                        // (Re)connected: whatever moved meanwhile was not heard, so every
                        // subscriber re-reads its item and every follower re-reads and sends.
                        Heard::Listening => {
                            lost = None;
                            runs.hint_every_subscriber();
                            catch_up(&backend, &mut followers, &mut follow_poll, &tx).await;
                        }
                        Heard::Hint(hint) => {
                            if let Some(batch) = gate.heard(hint, tokio::time::Instant::now()) {
                                flush_hints(&batch, &runs, &backend, &mut followers, &tx).await;
                            }
                        }
                        // The backstops carry on: the Runs pane's poll and `FOLLOW_POLL`.
                        Heard::Lost(why) => {
                            if lost.as_deref() != Some(why.as_str()) {
                                tracing::warn!(
                                    %why,
                                    "hints: the listener is lost; polling meanwhile"
                                );
                                lost = Some(why);
                            }
                        }
                    }
                }

                // MOD-47 M4 D10: what the live relay heard. Nothing waits on it.
                Some(heard) = live_rx.recv() => {
                    hear_live(
                        heard,
                        &mut gate,
                        &runs,
                        &backend,
                        &mut followers,
                        &mut follow_poll,
                        &tx,
                    )
                    .await;
                }

                // F2 M2: the relay's link moved; the push waits out the throttle, and carries
                // the link as it stands when it goes.
                Ok(()) = live_link.changed(), if live_watch.is_some() => {
                    live_link.borrow_and_update();
                    if live_link_due.is_none() {
                        live_link_due = Some(
                            (live_link_sent + LIVE_LINK_EVERY).max(tokio::time::Instant::now()),
                        );
                    }
                }
                () = hint_deadline(live_link_due) => {
                    live_link_due = None;
                    live_link_sent = tokio::time::Instant::now();
                    if let Some((origin, seq)) = &live_watch {
                        let _ = tx.send(ReplyEnvelope {
                            seq: *seq,
                            origin: origin.clone(),
                            reply: StoreReply::LiveLink(live_link.borrow().clone()),
                        });
                    }
                }

                // MOD-43 M2 P7: the throttle's trailing edge.
                () = hint_deadline(gate.deadline()) => {
                    if let Some(batch) = gate.flush(tokio::time::Instant::now()) {
                        flush_hints(&batch, &runs, &backend, &mut followers, &tx).await;
                    }
                }

                // MOD-43 M2 P8: the followers' backstop, with or without a listener.
                _ = follow_poll.tick(),
                    if !followers.is_empty() && backend.writable().is_some() =>
                {
                    let origins = followers.origins();
                    wake(&backend, &mut followers, &origins, &tx).await;
                }

                // The **one** generation check (ruling O-1, hazard H-6, review HIGH-1). It is at
                // consumption rather than at the send for two reasons that between them cover
                // every path an event can take: `connect::start`'s own launch dial never passes
                // through `spawn_dial` at all - it reports under `connect::LAUNCH_GENERATION` -
                // and an event a dial queued in the instant before the `fetch_add` at D11 step (6)
                // is already past any send-side check by the time the generation moves.
                //
                // A `select!` precondition cannot do this job: it is evaluated before the future
                // is polled, so it cannot see the generation that arrives *with* the message, and
                // a stale event left at the head of the queue would block every later event behind
                // it for the rest of the session.
                Some((generation, event)) = events.recv() => {
                    if generation != dials.load(Ordering::SeqCst) {
                        discard_stale(event).await;
                        continue;
                    }
                    match event {
                    ConnEvent::Online(pg) => {
                        pending = None;
                        held = None;
                        go_online(
                            &mut backend, pg, &mut refresher, &mut health, &mut listener,
                            &projects, settings,
                        )
                        .await;
                        // MOD-43 M2 R1b: the followers parked by the loss catch up.
                        catch_up(&backend, &mut followers, &mut follow_poll, &tx).await;
                        last_attempt = Some(Attempt { at: Utc::now(), outcome: AttemptOutcome::Online });
                        tracing::info!(label = backend.label(), "store online");
                        // MOD-7 D11: the registration probe decides on its own task.
                        runtime.on_online(&backend, &tx);
                        // D190: every `Online` sweeps, so a run a dead process left is adopted.
                        runs.sweep(&backend, &tx);
                    }
                    ConnEvent::MigrationsPending(pg, n) => {
                        pending = Some(n);
                        held = Some(pg);
                        // The mirror stays the read path and the top bar stops saying
                        // `connecting`: nothing reads through a schema this binary refuses to
                        // use until the user has answered the prompt.
                        backend.gave_up();
                        last_attempt = Some(Attempt {
                            at: Utc::now(),
                            outcome: AttemptOutcome::MigrationsPending(n),
                        });
                        tracing::warn!(pending = n, "schema has pending migrations");
                    }
                    ConnEvent::Failed(why) => {
                        backend.gave_up();
                        last_attempt = Some(Attempt {
                            at: Utc::now(),
                            outcome: AttemptOutcome::Failed(why.clone()),
                        });
                        tracing::warn!(%why, "connect failed");
                    }
                    }
                }

                Some(served) = run_events.recv() => {
                    on_run_served(served, &mut runtime, &backend, &tx).await;
                }

                _ = sweeper.tick(), if backend.writer().is_some() => {
                    runs.sweep(&backend, &tx);
                }

                // MOD-42 plan D13 (B-10): a cancel a live chat refuses stays pending, silently.
                _ = commands.tick(), if backend.writer().is_some() => {
                    let live = live_chats(&runtime);
                    runs.poll_commands(&backend, &tx, &live);
                }

                // D7: only a backend with a server to beat against, and never a second beat
                // while one is in flight: a touch that waits on a registration's or an editor's
                // row lock is not joined by another every period. Spawned, so the loop never
                // waits on the server (`R-NF-3`). MOD-43 M3 R1a (P-FC 6): a Memory backend
                // (`--demo`) beats too, inline: its touch is a lock and a map write, no I/O.
                _ = box_beat.tick(), if beats(&backend) && beat.is_none() => {
                    if let Backend::Memory(store) = &backend {
                        beat_memory(store).await;
                    } else if let Some(pg) = backend.writable().cloned() {
                        beat = Some(tokio::spawn(beat_once(pg)));
                    }
                }

                // The beat in flight ends, and the ticker's arm is live again at once: a tick
                // missed while it ran fires now (`Delay`) rather than at the next event.
                _ = in_flight(&mut beat), if beat.is_some() => {
                    beat = None;
                }

                err = lost_the_server(health.clone()) => {
                    // The refresher passes every `interval`, so it usually notices first.
                    // MOD-37 M4 D3 (R-46): the swap preempts every live walk.
                    if go_offline(&mut backend, &mut refresher, &mut health, &mut listener, &err) {
                        runs.preempt_walks();
                    }
                    // MOD-43 M2 R1b: every follower parks: no wake reads while there is no
                    // writable backend, and its replay keeps saying `following`. The `Online`
                    // that follows catches each one up; a blip (`PoolTimedOut` with the server
                    // up) must not turn every live replay read-only for good.
                }

                _ = ticker.tick(),
                    if reconnect.is_some() && !backend.is_writable() && held.is_none() =>
                {
                    if let Some(dial) = reconnect.clone() {
                        spawn_dial(dial, events_tx.clone(), &dials);
                    }
                }
            }
        }

        // The UI is gone. Every walk is cancelled — its lease given back, its agent killed by its
        // guard — and every live chat is cancelled, and both are awaited **before** this task
        // returns: dropping a session task at its first await orphans the agent process it
        // spawned (`docs/ANA-4.md` §11 criterion 11). The two run side by side, so a slow walk
        // does not eat the window `lib.rs`'s `SHUTDOWN` leaves the chats.
        tokio::join!(
            runs.shutdown(crate::agent_worker::CANCEL_GRACE),
            runtime.shutdown(crate::agent_worker::CANCEL_GRACE),
        );
        // MOD-11 B-19, T6 ADV-2: the shared tool host goes once both runtimes are down, so no chat
        // loses its session while its agent is still winding down.
        if let Some(host) = &tools {
            htui_orch::tools::ToolHost::close(host.as_ref());
        }
        // MOD-159 M1 R2: the `Ctrl+R` tasks are aborted first, so none syncs on while the index
        // job lets go of its leases; M3 D7: and the presses' leases go too, once those are gone.
        concepts.shutdown();
        concepts.stop_index_job(&backend).await;

        if let Some(refresher) = refresher {
            refresher.abort();
        }
        if let Some(beat) = beat {
            beat.abort();
        }
        // MOD-43 M2 P7, P8: the listener goes with the refresher, and every follow ends.
        listener.stop();
        end_follows(&mut followers, &tx);
    })
}

/// Hands `backend` to the shared tool host when it can write (MOD-11 B-2, T6 ADV-1).
///
/// A backend that went offline is **not** handed over: `go_offline` does not preempt a walk, and
/// the walk's `Kit` keeps its own `Online` clone, so the server's last writable backend is still
/// the one its next session's tool writes belong to. Handing over `Offline` would refuse that
/// lease and fail the run (`agent spawn failed`) over a blip the walk's own pool survived. A
/// chat needs a writer to start at all, so it never opens a lease in that window. Moving to
/// another server is the one swap that must reach the host while offline: `SetDsn` preempts
/// every walk and hands the host its `Offline` backend itself, so no session writes to the
/// server the session has left and the old pool is not kept open by the host.
pub(super) fn host_the_backend(host: &htui_mcp::McpHost<Backend>, backend: &Backend) {
    if backend.writer().is_some() {
        host.set_host(backend.clone());
    }
}

/// The sweep ticker (D190): first tick one period from now, `Delay` on a missed one.
pub(super) fn sweep_ticker(every: std::time::Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

/// The box heartbeat in flight, to its end: pending when there is none, so the loop's arm over it
/// is inert until a beat is spawned. A beat that panicked or was aborted ends it all the same.
pub(super) async fn in_flight(beat: &mut Option<tokio::task::JoinHandle<()>>) {
    match beat {
        Some(handle) => drop(handle.await),
        None => std::future::pending().await,
    }
}

/// One box heartbeat (MOD-40 plan D7), on its own task: `last_seen_at` always, and
/// `executor_seen_at` when the box's executor is `tui` (MOD-43 M3 P3), the stamp the Runs pane
/// reads to tell a queued run's live executor from a missing one.
///
/// A failure is logged and nothing else. A lost server is the refresher's to report
/// ([`lost_the_server`]); a heartbeat that swapped the backend itself would be a second path to
/// [`go_offline`] racing the first, from a task that does not own the backend (blueprint B14).
pub(super) async fn beat_once(pg: PgStore) {
    let id = pg.this_box();
    match pg.touch_box(id, &Executor::Tui).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!(box_id = %id, "the box heartbeat found no box row to touch"),
        Err(err) => {
            tracing::debug!(%err, "the box heartbeat failed; the refresher reports a lost server");
        }
    }
}

/// Whether `backend` has a box to beat (MOD-40 plan D7, MOD-43 M3 R1a): a server online, or the
/// memory store's own box (`--demo`, P-FC 6). An offline mirror has nothing to beat against.
pub(super) fn beats(backend: &Backend) -> bool {
    matches!(backend, Backend::Memory(_)) || backend.writable().is_some()
}

/// One box heartbeat on a Memory backend (MOD-43 M3 R1a, P-FC 6): `MemStore::touch_box` on the
/// store's own box as the `tui` executor, by `PgStore::touch_box`'s rule, so `--demo`'s queued
/// runs read as waiting on a seen TUI rather than "no worker" over "never seen". A store with no
/// box of its own has nothing to beat; a failure is logged, as [`beat_once`]'s is.
pub(super) async fn beat_memory(store: &MemStore) {
    match store.box_info().await {
        Ok(Some(info)) => {
            if !store.touch_box(info.box_id, &Executor::Tui) {
                tracing::warn!(box_id = %info.box_id, "the box heartbeat found no box row to touch");
            }
        }
        Ok(None) => {}
        Err(err) => tracing::debug!(%err, "the box heartbeat could not read this box"),
    }
}

/// Runs one dial on its own task and reports it under the generation it was spawned in.
///
/// The generation is read when the dial is spawned and sent **with** the outcome; `SetDsn` bumps
/// it at the moment of the swap (D11 step 6), so a dial that was in flight across a swap answers
/// for a server this session has left and the worker's one check drops its [`ConnEvent`] rather
/// than delivering it. Without that, an `Online` from the old server would be installed by
/// [`go_online`] over the **new** mirror — this database's reads answered from another database's
/// cache (ruling O-1, hazard H-6).
///
/// The check below is an **early out**, not the guard: it only saves a queue slot and closes the
/// old pool sooner. The guard that cannot be raced is the one in the loop, because it is the only
/// one a dial finishing during `apply_dsn` cannot slip past (review HIGH-1 gap (b)).
///
/// Both call sites go through here — the reconnect ticker's and `SetDsn`'s own.
pub(super) fn spawn_dial(
    dial: connect::Reconnect,
    sender: mpsc::Sender<(u64, ConnEvent)>,
    dials: &Arc<AtomicU64>,
) {
    let dials = Arc::clone(dials);
    let generation = dials.load(Ordering::SeqCst);
    tokio::spawn(async move {
        let event = dial().await;
        if dials.load(Ordering::SeqCst) != generation {
            discard_stale(event).await;
            return;
        }
        // The worker is gone if this fails, and there is nobody left to tell.
        let _ = sender.send((generation, event)).await;
    });
}

/// Lets go of a [`ConnEvent`] that answers for a server this session has left.
///
/// Not a plain drop: an `Online` and a `MigrationsPending` each carry a [`PgStore`] holding a pool
/// of up to eight server connections, and dropping the last `PgPool` handle closes it
/// *asynchronously* — the same race `CacheStore::close` exists to avoid (`cache/mod.rs:216-224`),
/// for the same reason D11 step (5) closes the old mirror rather than dropping it.
pub(super) async fn discard_stale(event: ConnEvent) {
    match event {
        ConnEvent::Online(pg) | ConnEvent::MigrationsPending(pg, _) => {
            tracing::debug!("a dial for a previous DSN connected; closing its pool");
            pg.pool().close().await;
        }
        ConnEvent::Failed(why) => {
            tracing::debug!(%why, "a dial for a previous DSN failed; dropping its outcome");
        }
    }
}

/// Swaps `Offline { cache, .. }` for `Online { pg, cache }` and (re)starts the refresher and the
/// hint listener.
///
/// The mirror is moved across rather than re-opened: it is the file the shell has been reading
/// from since startup, and `CacheStore` is a handle on one pool.
pub(super) async fn go_online(
    backend: &mut Backend,
    pg: PgStore,
    refresher: &mut Option<Refresher>,
    health: &mut Option<watch::Receiver<Option<StoreError>>>,
    listener: &mut HintSlot,
    projects: &watch::Sender<Vec<ProjectId>>,
    base: RefreshSettings,
) {
    let Some(cache) = backend.cache().cloned() else {
        tracing::error!("no mirror to go online over; keeping the current backend");
        return;
    };
    // Read before the move: `this_box` and the two cache settings are what only a connected server
    // knows (blueprint C.13's `RefreshSettings`).
    let settings = connect::refresh_settings(&pg, base).await;
    *backend = Backend::Online { pg, cache };
    if let Some(previous) = refresher.take() {
        previous.abort();
    }
    *refresher = spawn_refresher(backend, projects, settings);
    *health = refresher.as_ref().map(Refresher::health);
    // MOD-43 M2 P7: and the hint listener, over the new server.
    listener.start(backend);
}

/// The reverse of [`go_online`]: an `Online` backend that lost its server falls back on the mirror.
///
/// Aborts the refresher and the hint listener - there is nothing left to mirror *from*, and the
/// refresher's failing passes would otherwise report the same loss every interval - and drops the
/// health watch, which disarms the `select!` arm that reads it. The reconnect ticker re-arms
/// itself, its guard being `!backend.is_writable()`.
///
/// **The refresher and the watch go first, and unconditionally.** Only the offline *age* may not
/// be restarted by a second notice - a read and the refresher racing to report the same drop - so
/// [`Backend::went_offline`] guards the log line and nothing else. Returning early on a backend
/// that is not `Online` would leave a live watch behind whose sender keeps republishing the same
/// `Unreachable`; [`lost_the_server`] would then resolve on every poll and the `select!` would
/// spin. A health watch may never outlive the `Online` backend it was armed for.
///
/// Whether the backend went `Online → Offline` now ([`Backend::went_offline`]), which the
/// refresher's arm answers by preempting every live walk (MOD-37 M4 D3, R-46). A read's arm
/// discards it (review M1): its `Unreachable` may be pool load, not a lost server.
#[must_use = "an Online → Offline swap the refresher noticed must preempt the live walks (R-46)"]
pub(super) fn go_offline(
    backend: &mut Backend,
    refresher: &mut Option<Refresher>,
    health: &mut Option<watch::Receiver<Option<StoreError>>>,
    listener: &mut HintSlot,
    why: &StoreError,
) -> bool {
    if let Some(previous) = refresher.take() {
        previous.abort();
    }
    *health = None;
    // MOD-43 M2 P7: the hint listener goes with the refresher, as unconditionally.
    listener.stop();
    if !backend.went_offline() {
        return false;
    }
    tracing::warn!(%why, "store unreachable; falling back to the mirror");
    true
}

/// The [`StoreError::Unreachable`] a served request met, if it met one: its own `Err`, the
/// re-read a persona import carries beside its report (R1 L-2 keeps the report, so that loss
/// arrives inside an `Ok`; R1 ADV-1), or the loss a batch stop carries beside its outcomes
/// (MOD-116 M3 T2). Any other failure is not a loss of the store.
pub(super) fn lost_the_store(served: &StoreResult<StoreReply>) -> Option<&StoreError> {
    let err = match served {
        Err(err) => err,
        Ok(StoreReply::PersonaImports(imports)) => imports.personas.as_ref().err()?,
        // MOD-116 M3 T2 (M2 R1 carried): a batch stop keeps its outcomes and carries its loss.
        Ok(StoreReply::StopsWritten {
            lost: Some(err), ..
        }) => err,
        Ok(_) => return None,
    };
    matches!(err, StoreError::Unreachable(_)).then_some(err)
}

/// Resolves with the error when the refresher reports an unreachable server, and never otherwise.
///
/// Takes the receiver by value - `watch::Receiver` is `Clone` and a clone keeps the seen version -
/// so the `select!` arm's body is free to reassign the worker's own `health`.
///
/// Parks forever when there is no refresher and when its sender is gone, which leaves the arm
/// disabled rather than spinning on a closed channel. A pass that succeeded, or that failed for
/// any other reason, is not a signal: the loop keeps waiting.
pub(super) async fn lost_the_server(
    health: Option<watch::Receiver<Option<StoreError>>>,
) -> StoreError {
    let Some(mut passes) = health else {
        return std::future::pending().await;
    };
    loop {
        if passes.changed().await.is_err() {
            return std::future::pending().await;
        }
        let lost = match &*passes.borrow() {
            Some(StoreError::Unreachable(why)) => Some(why.clone()),
            _ => None,
        };
        if let Some(why) = lost {
            return StoreError::Unreachable(why);
        }
    }
}

/// Resolves at the throttle's trailing edge, and never while it holds nothing.
pub(super) async fn hint_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// One flush of the throttle (MOD-43 M2 P7): every item's frame to its Runs pane subscribers, and
/// every follower the batch names re-reads its step.
pub(super) async fn flush_hints(
    batch: &HintBatch,
    runs: &RunRuntime,
    backend: &Backend,
    followers: &mut Followers,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    for frame in batch.frames() {
        runs.publish_hint(&frame);
    }
    if backend.writable().is_some() {
        let woken = followers.woken_by(batch);
        wake(backend, followers, &woken, tx).await;
    }
}

/// What the live relay heard (MOD-47 M4 D10), applied by the loop.
///
/// MOD-47 M4 D10: a Settings > Live relay reply leaves with the relay's link as it stands now, and
/// an applied set or clear cuts the relay's current wait short, so a new URL is tried at once.
/// Any other reply is returned as it is.
fn stamp_live_link(listener: &HintSlot, request: &StoreRequest, reply: StoreReply) -> StoreReply {
    if !request.is_live_relay() {
        return reply;
    }
    let link = listener.live_link().borrow().clone();
    match reply {
        StoreReply::LiveRelay(mut snapshot) => {
            snapshot.link = link;
            if matches!(
                request,
                StoreRequest::SetLiveRelayUrl { .. } | StoreRequest::ClearLiveRelayUrl { .. }
            ) {
                listener.live_nudge().notify_one();
            }
            StoreReply::LiveRelay(snapshot)
        }
        StoreReply::LiveRelayStale(mut snapshot) => {
            snapshot.link = link;
            StoreReply::LiveRelayStale(snapshot)
        }
        other => other,
    }
}

/// A delta goes unasked, as a [`StoreReply::StepLive`], to each follower of its step, and is
/// dropped when nobody follows it. A permission notice is only a wake: it goes through the same
/// throttle and flush as a NOTIFY hint, so the Runs pane, the waiting reads and the followers
/// refresh exactly as they would on one. A (re)connect and a lag both catch the followers up from
/// Postgres. A `Down` is logged at `debug` and nothing else: no error reaches a tab.
pub(super) async fn hear_live(
    heard: LiveHeard,
    gate: &mut HintGate,
    runs: &RunRuntime,
    backend: &Backend,
    followers: &mut Followers,
    follow_poll: &mut tokio::time::Interval,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    match heard {
        LiveHeard::Delta(delta) => {
            for (origin, seq) in followers.of_step(delta.step_id) {
                let _ = tx.send(ReplyEnvelope {
                    seq,
                    origin,
                    reply: StoreReply::StepLive {
                        step_id: delta.step_id,
                        delta: delta.clone(),
                    },
                });
            }
        }
        LiveHeard::Permission(notice) => {
            let item = notice.item_id;
            let run = notice.run_id;
            // The `step_permission` insert is a `Rows` hint on NOTIFY; the step's own wake follows.
            let hints = [
                hints::Hint::Rows { item, run },
                hints::Hint::Events {
                    item,
                    run,
                    step: notice.step_id,
                },
            ];
            for hint in hints {
                if let Some(batch) = gate.heard(hint, tokio::time::Instant::now()) {
                    flush_hints(&batch, runs, backend, followers, tx).await;
                }
            }
        }
        LiveHeard::Up | LiveHeard::Lagged(_) => {
            catch_up(backend, followers, follow_poll, tx).await;
        }
        LiveHeard::Down(why) => tracing::debug!(%why, "live relay: not subscribed"),
    }
}

/// Re-reads each of `origins`' followed step from the first `seq` its replay lacks, inline: one
/// indexed read each, and inline keeps one step's tails in order (MOD-43 M2 P8).
///
/// A frame goes out when a row is new, the status moved or the follow ends; a step that rested
/// or is gone ends its follow. A failed read is logged and tried again on the next wake: a lost
/// server is the refresher's to notice.
pub(super) async fn wake(
    backend: &Backend,
    followers: &mut Followers,
    origins: &[Origin],
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    for origin in origins {
        let Some(follower) = followers.get_mut(origin) else {
            continue;
        };
        let (step, seq) = (follower.step, follower.seq);
        let (events, live) = match backend.step_tail(step, follower.next).await {
            Ok(Some(tail)) => match follower.answer(tail, tokio::time::Instant::now()) {
                Some(frame) => frame,
                None => continue,
            },
            Ok(None) => (Vec::new(), false),
            Err(err) => {
                tracing::warn!(%err, %step, "a followed step was not re-read; trying again");
                continue;
            }
        };
        if !live {
            followers.remove(origin);
        }
        let _ = tx.send(ReplyEnvelope {
            seq,
            origin: origin.clone(),
            reply: StoreReply::StepTail {
                step_id: step,
                events,
                live,
            },
        });
    }
}

/// Every follower re-reads its step and sends (MOD-43 M2 P-FC 2, R1b): the backend came back
/// online or the listener (re)connected, so whatever moved meanwhile was not heard, and a
/// follower parked while offline catches up. Nothing while no backend is writable. The poll
/// restarts from this read, which is the one it would have made.
pub(super) async fn catch_up(
    backend: &Backend,
    followers: &mut Followers,
    follow_poll: &mut tokio::time::Interval,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    followers.forget_states();
    if backend.writable().is_some() && !followers.is_empty() {
        let origins = followers.origins();
        wake(backend, followers, &origins, tx).await;
        follow_poll.reset();
    }
}

/// Ends every follow with its last frame, `live: false` (MOD-43 M2 P8): the server is being left
/// (`SetDsn`, the shutdown). Going offline parks the followers instead (R1b).
pub(super) fn end_follows(followers: &mut Followers, tx: &mpsc::UnboundedSender<ReplyEnvelope>) {
    for (origin, seq, step_id) in followers.end_all() {
        let _ = tx.send(ReplyEnvelope {
            seq,
            origin,
            reply: StoreReply::StepTail {
                step_id,
                events: Vec::new(),
                live: false,
            },
        });
    }
}

/// The refresher for an online backend, or `None` for any other (blueprint D.2).
pub(super) fn spawn_refresher(
    backend: &Backend,
    projects: &watch::Sender<Vec<ProjectId>>,
    settings: RefreshSettings,
) -> Option<Refresher> {
    let pg = backend.writable()?;
    let cache = backend.cache()?;
    Some(Refresher::spawn(
        pg.pool().clone(),
        cache.clone(),
        projects.subscribe(),
        settings,
    ))
}
