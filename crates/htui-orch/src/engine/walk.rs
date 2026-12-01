//! The walk: cursor, subgraph children, resume, admission, a live step and its session, integrate
//! and verify.

use super::*;

impl<'a, S, G, I, V, C, A, K> Engine<'a, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    // -- the walk ------------------------------------------------------------------------------

    /// Stages 1–6 per position until the run rests: parked, terminal, or refused.
    ///
    /// Every iteration re-reads the run, its snapshot and its steps (plan D16). That is more store
    /// reads than a cached walk would make and it is the point: there is no cursor to be stale, so
    /// a row another process moved is seen on the next pass rather than overwritten.
    ///
    /// Call only under `walk_leased`: its step writes carry this process's lease
    /// (`StepFence::Lease(parts.owner)`, MOD-41 plan D2), so a walk without that lease meets
    /// [`StoreError::Fenced`] at its first prompt, tree or commit write.
    ///
    /// # Errors
    /// Every [`EngineError`].
    pub async fn run_to_rest(&self, run: RunId) -> Result<Rest, EngineError> {
        let _scope = self.walks.open(run);
        // MOD-132 M2 P6: a driven run's prepare stage, before its first node and on every walk
        // after (claim, resume, recovery, a gate answer); a no-op once its row is `done`.
        if let Some(rest) = Box::pin(self.prepare_stage(run)).await? {
            return Ok(rest);
        }
        // MOD-117 M3 D9: a running local run's components up before its first step, once per
        // walk's secrets; a refusal ends the run and settles what a resumed walk left. R-D2: a
        // passing failure ends the walk, not the run: `ComponentsUnavailable`, which the
        // runtime's back-off resumes, with nothing cancelled or cleaned up. A driven run starts
        // none here, and its walk is still refused over another project's bound layer (B-L1).
        // Scoped, so the row is not held across the walk below.
        {
            let row = self.run(run).await?;
            if row.status == RunStatus::Running {
                // MOD-47 M3 D2: staged, not only driven: an enrolled run's worker starts no components either.
                if self.staged(&row).await? {
                    Box::pin(self.warn_driven_components(&row)).await;
                }
                match Box::pin(self.components_ready(&row)).await? {
                    Ok(()) => {}
                    Err(crate::components::BringUpError::Refused(sentence)) => {
                        return Box::pin(self.components_refusal(&row, &sentence)).await;
                    }
                    Err(crate::components::BringUpError::Unavailable(reason)) => {
                        return Err(EngineError::ComponentsUnavailable { run, reason });
                    }
                }
            }
        }
        // The run's own control, watched for a cancel to forward into the walk (F18). One for the
        // walk: a fresh lookup per wake would read a cancel already seen as a change again.
        let mut watched = (self.parts.control)(run);
        let mut flights: BTreeMap<i32, schedule::Flight> = BTreeMap::new();
        let mut in_flight = futures::stream::FuturesUnordered::new();
        let mut end = WalkEnd::default();
        let mut passes = 0_u32;
        loop {
            self.walks.forward(run, &watched);
            self.walks.forward(run, &(self.parts.control)(run));
            // MOD-164 F1: a capture cut the walk from inside a node future (the run's outcome is
            // decided); the futures in flight drain, and nothing more is admitted.
            if self.walks.is_cut(run) {
                end.drained = true;
            }
            if end.admits() {
                passes += 1;
                let siblings = !flights.is_empty();
                if passes > MAX_ITERATIONS {
                    end.error(
                        EngineError::Stalled {
                            run,
                            passes: MAX_ITERATIONS,
                        },
                        run,
                    );
                    end.end_at(None, siblings, &self.walks, run);
                } else {
                    // F17: a scheduler read that fails with futures in flight ends the walk like
                    // a future's error: cut, await, raise.
                    match Box::pin(self.pass(run, &flights, &mut end)).await {
                        Ok(Pass::Finished) => {
                            // MOD-132 M2 P8: a driven run waits at its collect stage instead.
                            let row = self.run(run).await?;
                            // MOD-47 M3 D2: a staged run, an enrolled one included, parks at collect.
                            if self.staged(&row).await? {
                                return Box::pin(self.arrive_at_collect(&row)).await;
                            }
                            let now = self.now();
                            self.end_run(run, RunStatus::Done, None, now).await?;
                            self.cleanup_walk(run).await?;
                            // MOD-133 D9: the run's integration records, landed now; a failure
                            // is the sweep's to retry and never turns a finished walk into an
                            // error.
                            if let Err(err) = Box::pin(self.land(Some(run))).await {
                                tracing::warn!(%run, %err, "landing the finished run failed; the sweep retries it");
                            }
                            return Ok(Rest {
                                run: RunStatus::Done,
                                position: None,
                                failure: None,
                            });
                        }
                        // V20, A6: a `running` run over a parked step, nothing in flight.
                        Ok(Pass::RePark) => {
                            self.park_the_run(run, self.now()).await?;
                            return self.resting(&self.run(run).await?).await;
                        }
                        Ok(Pass::Rest(row)) => return self.resting(&row).await,
                        Ok(Pass::Admit {
                            row,
                            snapshot,
                            steps,
                            admitted,
                        }) => {
                            for (cursor, position, flight) in admitted {
                                flights.insert(position, flight);
                                // D10: every node future boxed at its push.
                                in_flight.push(Box::pin(self.drive_node(
                                    row.clone(),
                                    Arc::clone(&snapshot),
                                    Arc::clone(&steps),
                                    cursor,
                                    position,
                                )));
                            }
                            self.walks.set_in_flight(run, flights.len());
                            end.concurrent |= flights.len() > 1;
                        }
                        Ok(Pass::Wait) => {}
                        Err(err) if !siblings => return Err(err),
                        Err(err) => {
                            end.error(err, run);
                            end.end_at(None, siblings, &self.walks, run);
                        }
                    }
                }
            }
            if in_flight.is_empty() {
                let rest = Box::pin(self.settle_walk(run, end)).await?;
                // MOD-143 S12: a subgraph node's rest is a park the store writes `waiting`.
                if rest.run == RunStatus::Waiting {
                    return Box::pin(self.wait_the_run(run, rest)).await;
                }
                return Ok(rest);
            }
            tokio::select! {
                biased;
                // F18: a run cancel is forwarded at the loop's top; admission is unchanged.
                () = watched.changed() => {}
                Some((position, out)) = futures::StreamExt::next(&mut in_flight) => {
                    flights.remove(&position);
                    self.walks.set_in_flight(run, flights.len());
                    let siblings = !flights.is_empty();
                    match out {
                        Ok(None) => {}
                        Ok(Some(rest)) if rest.run.is_terminal() => {
                            if let Some(rest) =
                                end.terminal_at(rest, position, siblings, &self.walks, run)
                            {
                                tracing::warn!(%run, position, ?rest, "a further terminal rest is dropped; the first ended the run");
                            }
                        }
                        // D3: a park drains the walk; `admits` turns false.
                        Ok(Some(rest)) => {
                            self.walks.mark_parked(run);
                            if end.park.is_none() {
                                end.park = Some(rest);
                            }
                        }
                        Err(err) => {
                            end.error(err, run);
                            end.end_at(Some(position), siblings, &self.walks, run);
                        }
                    }
                }
            }
        }
    }

    /// One reading pass of [`Self::run_to_rest`] (blueprint §3.4): the run, its snapshot and its
    /// steps, `ready_masked` over the positions in flight, and [`schedule::plan_pass`].
    pub(super) async fn pass(
        &self,
        run: RunId,
        flights: &BTreeMap<i32, schedule::Flight>,
        end: &mut WalkEnd,
    ) -> Result<Pass, EngineError> {
        let row = self.run(run).await?;
        match row.status {
            RunStatus::Running => {}
            // A `queued` run has not been claimed, and claiming is `claim_run`'s (plan D6).
            RunStatus::Queued if flights.is_empty() => {
                return Err(EngineError::RunStatus {
                    run,
                    status: row.status,
                    expected: "running",
                });
            }
            // MOD-125 D2: a `stopped` run is at rest like a parked one; `resting` writes
            // nothing and answers `Rest { run: Stopped, .. }`, which no caller cleans up.
            _ if flights.is_empty() => return Ok(Pass::Rest(row)),
            // F21: another writer moved the run under live futures; they run on, and nothing
            // more is admitted.
            _ => {
                end.drained = true;
                end.concurrent = true;
                return Ok(Pass::Wait);
            }
        }
        let snapshot = Arc::new(Self::snapshot_of(&row)?);
        let steps: Arc<[RunStep]> = self.parts.store.run_steps(run).await?.into();
        let cursors =
            crate::walk::ready_masked(&snapshot, &steps, &flights.keys().copied().collect());
        Ok(
            match schedule::plan_pass(&snapshot, &steps, row.status, &cursors, flights) {
                schedule::PassPlan::Admit(admitted) => Pass::Admit {
                    row,
                    snapshot,
                    steps,
                    admitted,
                },
                schedule::PassPlan::Wait => Pass::Wait,
                schedule::PassPlan::Finished => Pass::Finished,
                schedule::PassPlan::RePark => Pass::RePark,
                schedule::PassPlan::Rest => Pass::Rest(row),
            },
        )
    }

    /// D1 (blueprint F1): one node's future, the unit `run_to_rest` keeps in flight. Its inputs
    /// are owned, so it borrows `&self` only; every one is boxed at its push (D10).
    pub(super) async fn drive_node(
        &self,
        row: Run,
        snapshot: Arc<GraphSnapshot>,
        steps: Arc<[RunStep]>,
        cursor: Cursor,
        position: i32,
    ) -> (i32, Result<Option<Rest>, EngineError>) {
        (
            position,
            self.drive_cursor(&row, &snapshot, &steps, cursor).await,
        )
    }

    /// D1: the serial walk's `match` arm for `cursor`, moved unchanged. A step the pass's rows do
    /// not hold answers `Ok(None)`, the serial walk's `continue`: the next pass re-derives.
    /// `Finished` and a non-`failed` `Rest` never reach here ([`schedule::plan_pass`] answers
    /// them).
    pub(super) async fn drive_cursor(
        &self,
        row: &Run,
        snapshot: &GraphSnapshot,
        steps: &[RunStep],
        cursor: Cursor,
    ) -> Result<Option<Rest>, EngineError> {
        let run = row.id;
        let find = |step: StepId| steps.iter().find(|candidate| candidate.id == step).cloned();
        match cursor {
            // Plan D131: a `failed` latest step under a `running` run is gate work a crash
            // cut short, not a rest.
            Cursor::Rest {
                step,
                status: StepStatus::Failed,
            } => match find(step) {
                Some(step) => self.settle_failed(row, snapshot, &step).await,
                None => Ok(None),
            },
            Cursor::Create { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.admit(row, snapshot, &phase, attempt).await
            }
            Cursor::Fan { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.drive_group(row, snapshot, &phase, attempt).await
            }
            Cursor::Select { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.select_stage(row, snapshot, &phase, attempt).await
            }
            // MOD-125 M3 D4: a stopped step resumes as a pending one runs; `walk_step` and
            // `admit_planner` move it from the status it holds.
            Cursor::Run(step) | Cursor::Resume(step) => match find(step) {
                // MOD-139 M2 D1, D2: a row maps to its node by role; a planner node runs admission,
                // not a session (boxed, the stack rule).
                Some(step) => {
                    let phase = Self::node_at(run, snapshot, steps, &step)?;
                    match phase.role {
                        NodeRole::Planner => {
                            Box::pin(self.admit_planner(row, snapshot, &phase, step)).await
                        }
                        // MOD-139 M3 D1: integrate is a session step on the plain path, its
                        // hooks inside `walk_live_step`.
                        NodeRole::Integrate | NodeRole::Step => {
                            self.walk_step(row, snapshot, step, &phase).await
                        }
                        // MOD-143 S12: a guard. `walk::node_state` names a subgraph row by
                        // `Cursor::Children` only, never by `Run` or `Resume`.
                        NodeRole::Subgraph => Err(StoreError::Constraint(
                            "a subgraph row is driven by its children, never as a session".into(),
                        )
                        .into()),
                    }
                }
                None => Ok(None),
            },
            // MOD-138 M2 D6, D7: writes the engine owes, which `ready` orders first (blueprint
            // A6). No lifted graph yields either (the parity oracle in `walk.rs`). Both are
            // boxed (D12): this frame sits under `settle_failed` and `walk_resumed_from`.
            Cursor::Decide { step } => match find(step) {
                Some(step) => Box::pin(self.decide(row, snapshot, &step)).await,
                None => Ok(None),
            },
            Cursor::Loop { step, to } => match find(step) {
                Some(step) => Box::pin(self.loop_back(run, snapshot, &step, &to)).await,
                None => Ok(None),
            },
            // MOD-139 M2 D4: one future drives a divided node's parts round (boxed, the stack rule).
            Cursor::Parts { position } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                Box::pin(self.drive_parts(row, snapshot, &phase)).await
            }
            // MOD-143 S12: a subgraph node's children (boxed, the stack rule).
            Cursor::Children { step } => match find(step) {
                Some(step) => {
                    let phase = Self::node_at(run, snapshot, steps, &step)?;
                    Box::pin(self.drive_children(row, snapshot, &phase, step)).await
                }
                None => Ok(None),
            },
            Cursor::Rest { .. } | Cursor::Finished => {
                debug_assert!(false, "plan_pass answers {cursor:?} itself");
                Ok(None)
            }
        }
    }

    /// Blueprint §3.6: how a walk ends once nothing is in flight and nothing more is admitted.
    ///
    /// 1. A fenced error is raised, nothing else written (`heartbeaten` makes it `LeaseLost`).
    /// 2. A cleanup a terminal path deferred (A4) runs.
    /// 3. A run cancel (the run's own control, not the walk's cut) raises `Cancelled`: I-6 writes
    ///    nothing, and `cancel_leased` owns the rows.
    /// 4. The cut writes: when the run (re-read) is terminal and the walk was cut, parked, or
    ///    ever had two futures in flight or drained ([`WalkEnd::concurrent`], T3 repair 1), every
    ///    unsettled row of the run is `cancelled` with a note naming the node that ended it. Keyed
    ///    on the row, not on a terminal rest: a node that ends the run and then answers an error
    ///    still leaves its cut siblings' rows to this step. A linear walk never reaches them.
    /// 5. The first terminal rest, else the first error, else the first park's rest, exactly as
    ///    its future answered it (A11). Later errors were logged and dropped.
    ///
    /// MOD-138 M3 R1 (review finding 3): steps 2 and 4 are best-effort. A store error in the owed
    /// cleanup's reads does not stop the cut writes, and one cut write's error does not stop the
    /// next ([`Self::cancel_unsettled`]); each is warned, and the first is raised once both ran.
    /// Rows a failure still strands under the terminal run are settled by the manual `Cleanup`
    /// retry ([`Self::cleanup_run`], R-25).
    pub(super) async fn settle_walk(&self, run: RunId, end: WalkEnd) -> Result<Rest, EngineError> {
        if let Some(fenced) = end.fenced {
            return Err(fenced);
        }
        let mut failed: Option<EngineError> = None;
        if self.walks.take_cleanup_owed(run)
            && let Err(err) = self.cleanup_now(run).await
        {
            tracing::warn!(%run, %err, "the walk's owed cleanup failed; the cut writes still run, and the manual Cleanup retries both (R-25)");
            failed = Some(err);
        }
        if end.terminal.is_none()
            && end.cancelled.is_some()
            && (self.parts.control)(run).signal().is_cancel()
        {
            return Err(failed
                .or(end.cancelled)
                .unwrap_or(EngineError::Cancelled { run }));
        }
        if end.cut || end.park.is_some() || end.concurrent {
            match self.run(run).await {
                Ok(row) if row.status.is_terminal() => {
                    if let Err(err) = Box::pin(self.cancel_unsettled(&row, end.ender)).await {
                        failed.get_or_insert(err);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%run, %err, "the cut could not read its run; the manual Cleanup settles its rows (R-25)");
                    failed.get_or_insert(err);
                }
            }
        }
        if let Some(err) = failed {
            return Err(err);
        }
        if let Some(terminal) = end.terminal {
            return Ok(terminal);
        }
        if let Some(err) = end.error.or(end.cancelled) {
            return Err(err);
        }
        match end.park {
            Some(park) => Ok(park),
            None => self.resting(&self.run(run).await?).await,
        }
    }

    /// Blueprint §3.6 step 4, `cancel_leased`'s loop narrowed to unsettled rows: every row of the
    /// ended `run` at `pending`, `running` or `awaiting_approval` moves to `cancelled` (a row
    /// another writer moved first is skipped), and each moved row gets one note naming the node
    /// at `ender` that ended the run. A `failed` row keeps its failure.
    ///
    /// MOD-138 M3 R1 (review finding 3): best-effort past its one read. A row whose move or note
    /// fails is warned and the loop goes on, so one store error strands no other row; the first
    /// error is raised after the loop, and the manual `Cleanup` ([`Self::cleanup_run`]) retries.
    /// The snapshot only names the ender: one that does not decode (or no `ender` at all, the
    /// manual `Cleanup`'s case) names "an earlier node", and refuses nothing.
    pub(super) async fn cancel_unsettled(
        &self,
        run: &Run,
        ender: Option<i32>,
    ) -> Result<(), EngineError> {
        let ender = ender
            .and_then(|position| match Self::snapshot_of(run) {
                Ok(snapshot) => snapshot
                    .phases
                    .into_iter()
                    .find(|phase| phase.position == position)
                    // MOD-139 M2 (P-19): a planner ender is named by its divided node.
                    .map(|phase| crate::divide::divided_name(&phase).to_owned()),
                Err(err) => {
                    tracing::warn!(run = %run.id, %err, "the cut cannot read the run's snapshot to name its ender");
                    None
                }
            })
            .map_or_else(|| "an earlier node".to_owned(), |name| format!("`{name}`"));
        let now = self.now();
        let mut failed: Option<EngineError> = None;
        for step in self.parts.store.run_steps(run.id).await? {
            // MOD-139 M2 (P-19): htui's own stage rows are not the walk's to cut. MOD-164 D11:
            // but a `capture` row left `pending` or `running` is cancelled with its siblings (so
            // is MOD-166 M2's `revalidate` row), and so (MOD-132 M2 P9) are a driven run's
            // `prepare` and `collect` rows.
            if (step.role == StepRole::Stage
                && !matches!(
                    step.node_key.as_deref(),
                    Some(
                        htui_core::model::CAPTURE_KEY
                            | htui_core::model::REVALIDATE_KEY
                            | htui_core::model::PREPARE_KEY
                            | htui_core::model::COLLECT_KEY
                    )
                ))
                || !matches!(
                    step.status,
                    StepStatus::Pending | StepStatus::Running | StepStatus::AwaitingApproval
                )
            {
                continue;
            }
            match self
                .parts
                .store
                .transition_step(step.id, step.status, StepStatus::Cancelled, now)
                .await
            {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    let err = EngineError::from(err);
                    tracing::warn!(run = %run.id, step = %step.id, %err, "a cut row was not cancelled; the manual Cleanup retries it (R-25)");
                    failed.get_or_insert(err);
                    continue;
                }
            }
            if let Some(item) = run.item_id
                && let Err(err) = self
                    .note(
                        item,
                        format!(
                            "step `{}` attempt {} cancelled: the run ended at {ender}",
                            step.phase_name, step.attempt
                        ),
                        Some(step.id),
                        now,
                    )
                    .await
            {
                tracing::warn!(run = %run.id, step = %step.id, %err, "a cut row's note was not written");
                failed.get_or_insert(err);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// ANA-2 §12 criterion 3 (`docs/ANA-2.md:2090`): what §4.9's sweep does before it advances a
    /// run it did not start.
    ///
    /// MOD-138 D5 splits on the snapshot's `v`. A **v2** run is pinned: its [`graph::topology_v2`]
    /// is recomputed from the snapshot's own phases and edges, and the live graph is never read;
    /// a recomputed digest that differs from the stored one is [`Resume::SnapshotTampered`].
    ///
    /// A **v1** run re-resolves the item's **live** graph and compares its phases on the v1
    /// phase-only digest with the run's own (MOD-138 M2 D11, blueprint A6): a v1 run walks its
    /// lift, which its phases alone decide, so the live graph's edges are not compared, whether
    /// it resolves or is refused once its phases are built (D9's validator, a divide or palette
    /// node). On a mismatch the walk is not advanced and an `item_note` records both digests;
    /// invariant 2 means the run *could* keep walking its snapshot, and §4.9 says the divergence
    /// is a human's decision rather than the engine's. One refused before any phase could be built
    /// is a mismatch.
    ///
    /// A v1 run's live graph that **refuses to resolve** for a reason that is a rule about starting a run —
    /// a cap an app setting lowered since (plan D63), a phase fanned out where it may not (D64,
    /// ANA-2 §4.6), a phase left with no candidate (§4.1 rung 4), a `touched_paths` entry naming a
    /// repo the project does not carry (plan D81) — has no topology to compare.
    /// That is not this run's business: invariant 2 says it walks its snapshot, so an `item_note`
    /// says the live graph could not be compared and the walk runs. Every other resolution error
    /// is raised.
    ///
    /// **The lease is taken first** (blueprint A-1): for a run the sweep adopted it is a renewal,
    /// for a released parked run it is harmless, and for a run a live stranger holds it is
    /// [`EngineError::LeaseHeld`] with nothing resolved or walked. Any error after the take and
    /// before the walk gives that lease back (plan D149). The walk itself runs under the
    /// heartbeat, and first unparks a run a command left parked over an answered step (plan D132,
    /// `walk_resumed`). Milestone 5's sweep adopts and adjudicates but does not walk; this is the
    /// walk it hands a `Walk` run off to, and `htui`'s `run_worker` is the caller that does, on
    /// the run's own task under its lock (MOD-4 plan D157, D158). `Unblock`'s third case calls it
    /// too (plan D161) under [`Tails::Walk`]; under [`Tails::HandBack`] that case only unparks
    /// the run instead, and the box's worker runs this on adoption (MOD-41
    /// plan D12).
    /// That heartbeat sleeps on `tokio::time`, so the caller needs a Tokio runtime with the time
    /// driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// [`EngineError::LeaseHeld`] for a live foreign lease, [`EngineError::RunStatus`] for a run
    /// no lease can be taken on otherwise (plan D130), [`EngineError::LeaseLost`], and every other
    /// [`EngineError`].
    pub async fn resume(&self, run: RunId) -> Result<Resume, EngineError> {
        let until = self.take_lease(run).await?;
        // Plan D149: the reads, the live graph's resolve and both notes give the lease back on
        // any error. `Some` is the topology mismatch, which walks nothing.
        if let Some(changed) = self.leased_window(run, self.resume_window(run)).await? {
            // Plan D150: the lease just taken is given back whatever the run's status. A run that
            // was `running` was parked first (MOD-4 plan D159), so no sweep adopts it again.
            self.release_lease(run).await;
            return Ok(changed);
        }
        let rest = self.walk_leased(run, until, self.walk_resumed(run)).await?;
        Ok(Resume::Walked(rest))
    }

    /// MOD-125 M3 D3: a `stopped` run of this box resumed and walked on (the `claim` shape): the
    /// store's `stopped → running` CAS takes the lease ([`resume_run`]), then the run walks to
    /// rest under the heartbeat, as [`Self::claim`] and [`Self::resume`] walk. The walk meets each
    /// stopped step as [`Cursor::Resume`] and reopens it on its own row (D4).
    ///
    /// `None` when the CAS refused: the run is not `stopped`, runs on another box, its workspace
    /// is stopped again, or a cancel of it is pending; nothing is written. `Some` carries the rest
    /// the runtime publishes, as it does for [`Self::resume`].
    ///
    /// [`resume_run`]: htui_core::store::WorkerStore::resume_run
    ///
    /// # Errors
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn resume_stopped(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        if !self
            .parts
            .store
            .resume_run(run, self.parts.box_id, self.parts.owner, ttl)
            .await?
        {
            return Ok(None);
        }
        tracing::info!(%run, "run {run} resumed");
        Ok(Some(
            self.walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
                .await?,
        ))
    }

    /// MOD-143 S12: a `waiting` run of this box woken and walked on, [`Self::resume_stopped`]'s
    /// shape over the store's [`wake_run`]: its `waiting -> running` CAS takes the lease, then the
    /// run walks to rest under the heartbeat. The walk meets the subgraph row as
    /// [`Cursor::Children`] and settles it by its children's outcome.
    ///
    /// `None` when the store answered anything but [`Claim::Admitted`] (the run is not `waiting`,
    /// runs on another box, a child is still live, a cancel is pending, its workspace is stopped,
    /// or the box is full); nothing is written.
    ///
    /// [`wake_run`]: htui_core::store::WorkerStore::wake_run
    ///
    /// # Errors
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn wake_waiting(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        match self
            .parts
            .store
            .wake_run(run, self.parts.box_id, self.parts.owner, ttl)
            .await?
        {
            Claim::Admitted => {}
            Claim::NotClaimable
            | Claim::WorkspaceStopped { .. }
            | Claim::SlotFull { .. }
            | Claim::Overlaps { .. }
            | Claim::MissingTags { .. } => return Ok(None),
        }
        tracing::info!(%run, "run {run} woken");
        Ok(Some(
            self.walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
                .await?,
        ))
    }

    /// MOD-143 S12: the walk's `Waiting` rest written. The run is read again; still `running`, its
    /// follow-up windows close under the lease ([`Self::close_finished_follow_ups`]), then the
    /// store's `wait_run` moves it `running -> waiting` and releases the lease in one statement.
    /// `true` answers `rest`; a refused `wait_run` (a pending cancel, a lease lost) or a run
    /// another writer moved first answers where the run is ([`Self::resting`]).
    pub(super) async fn wait_the_run(&self, run: RunId, rest: Rest) -> Result<Rest, EngineError> {
        let row = self.run(run).await?;
        if row.status != RunStatus::Running {
            return self.resting(&row).await;
        }
        self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
            .await;
        if self.parts.store.wait_run(run, self.parts.owner).await? {
            tracing::info!(%run, "run {run} waits for its child runs");
            return Ok(rest);
        }
        self.resting(&self.run(run).await?).await
    }

    /// MOD-143 S12: a subgraph node's one row at `attempt`: no agent, no model, role `subgraph`.
    pub(super) async fn create_subgraph_step(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        self.parts
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run.id,
                position: phase.position,
                attempt,
                fanout_index: 0,
                phase_name: phase.name.clone(),
                agent_id: None,
                model: None,
                role: StepRole::Subgraph,
                parent_step_id: None,
                node_key: None,
            })
            .await?;
        Ok(None)
    }

    /// MOD-143 S11, S12: one pass over a subgraph row (`Cursor::Children`).
    /// 1. A `pending` or `stopped` row moves to `running`.
    /// 2. The parent item's children are classified ([`crate::subgraph::classify`]) against the
    ///    run's child runs and the node's earlier rows, and refused in S11's order
    ///    ([`crate::subgraph::refusal`]). A re-entry with nothing to create whose earlier rows'
    ///    children ended `done` is no refusal: it reads no run under the row, so 5 settles it
    ///    `done` (R1 F1).
    /// 3. Every missing child's `NewRun` is built before any is written
    ///    ([`graph::child_run`]); a child that cannot be built refuses the node
    ///    ([`RunFailure::SubgraphChildRefused`]). Then each is created; a refusal of an item that
    ///    now has a run under the row is a race this walk lost and is skipped, any other
    ///    `Constraint` refuses the node ([`Self::create_children`]).
    /// 4. A refusal fails the row with its sentence (`interrupt_step`), then blocks the item and
    ///    fails the run ([`Self::block_and_fail`]): `Rest { Failed }`.
    /// 5. The step's child runs are read again ([`crate::subgraph::outcome`]): any live is
    ///    `Rest { Waiting }`, the run's park; all `done` moves the row `done`; otherwise the row
    ///    fails with [`RunFailure::SubgraphChildrenFailed`], whose `failed` row the next pass
    ///    settles as any failed node ([`Self::settle_failed`]: a `fails` edge, a retry, else
    ///    `RetryBudgetSpent`).
    pub(super) async fn drive_children(
        &self,
        row: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let run = row.id;
        if matches!(step.status, StepStatus::Pending | StepStatus::Stopped) {
            self.move_step(run, step.id, step.status, StepStatus::Running, self.now())
                .await?;
        }
        let frozen = phase
            .subgraph
            .as_ref()
            .ok_or_else(|| EngineError::Snapshot {
                run,
                reason: format!(
                    "subgraph node `{}` carries no frozen child graph",
                    phase.name
                ),
            })?;
        let item = Self::item_of(row)?;
        let children = self.parts.store.item_children(item).await?;
        let runs = self.parts.store.child_runs(run).await?;
        // MOD-143 R1 F1: the node's earlier rows, whose `done` children keep a re-entry (a loop
        // back through the node, a retry) from reading as a node with no children.
        let earlier: Vec<StepId> = self
            .parts
            .store
            .run_steps(run)
            .await?
            .into_iter()
            .filter(|row| {
                row.role == StepRole::Subgraph
                    && row.position == phase.position
                    && row.id != step.id
            })
            .map(|row| row.id)
            .collect();
        let classified =
            crate::subgraph::classify(&children, &runs, step.id, &earlier, row.project_id);
        let mut refused =
            crate::subgraph::refusal(&phase.name, &classified, snapshot.settings.max_child_runs);
        if refused.is_none() {
            let mut built = Vec::with_capacity(classified.create.len());
            for child in &classified.create {
                match Box::pin(self.child_new_run(row, &frozen.graph, &step, child.id)).await? {
                    Ok(new) => built.push((child.key.clone(), new)),
                    Err(reason) => {
                        refused = Some(RunFailure::SubgraphChildRefused {
                            node: phase.name.clone(),
                            item: child.key.clone(),
                            reason,
                        });
                        break;
                    }
                }
            }
            if refused.is_none() {
                refused = self.create_children(phase, &step, built).await?;
            }
        }
        if let Some(failure) = refused {
            return Box::pin(self.refuse_children(row, &step, failure))
                .await
                .map(Some);
        }
        let under: Vec<Run> = self
            .parts
            .store
            .child_runs(run)
            .await?
            .into_iter()
            .filter(|child| child.parent_step_id == Some(step.id))
            .collect();
        match crate::subgraph::outcome(&under) {
            crate::subgraph::ChildrenOutcome::Live => Ok(Some(Rest {
                run: RunStatus::Waiting,
                position: Some(phase.position),
                failure: None,
            })),
            crate::subgraph::ChildrenOutcome::Done => {
                self.move_step(
                    run,
                    step.id,
                    StepStatus::Running,
                    StepStatus::Done,
                    self.now(),
                )
                .await?;
                Ok(None)
            }
            crate::subgraph::ChildrenOutcome::Failed(items) => {
                let mut keys = Vec::with_capacity(items.len());
                for item in &items {
                    keys.push(self.child_key(&children, *item).await?);
                }
                // `item_children` order, then any child no longer linked.
                keys.sort_by_key(|(at, _)| *at);
                let failure = RunFailure::SubgraphChildrenFailed {
                    node: phase.name.clone(),
                    items: keys.into_iter().map(|(_, key)| key).collect(),
                };
                if !self
                    .parts
                    .store
                    .interrupt_step(step.id, &failure.to_string(), self.now())
                    .await?
                {
                    return Err(stale_step(
                        run,
                        step.id,
                        StepStatus::Running,
                        StepStatus::Failed,
                    ));
                }
                Ok(None)
            }
        }
    }

    /// MOD-143 S12: `item`'s key and its place in `children` (`usize::MAX` for an item no longer
    /// linked, read from the store; its id when it is gone).
    pub(super) async fn child_key(
        &self,
        children: &[htui_core::model::ItemSummary],
        item: ItemId,
    ) -> Result<(usize, String), EngineError> {
        if let Some(at) = children.iter().position(|child| child.id == item) {
            return Ok((at, children[at].key.clone()));
        }
        let key = self
            .parts
            .store
            .item(item)
            .await?
            .map_or_else(|| item.to_string(), |row| row.key);
        Ok((usize::MAX, key))
    }

    /// MOD-143 S10: the child run of `child` under `step`, built: its full row read
    /// (`item_children` answers summaries), then [`graph::child_run`]. The inner `Err` is the
    /// refusal's reason: `the item is gone`, or the resolve's refusal for the child. A store error
    /// stays outer.
    pub(super) async fn child_new_run(
        &self,
        parent: &Run,
        frozen: &GraphSnapshot,
        step: &RunStep,
        child: ItemId,
    ) -> Result<Result<NewRun, String>, EngineError> {
        let Some(item) = self.parts.store.item(child).await? else {
            return Ok(Err("the item is gone".to_owned()));
        };
        match graph::child_run(self.parts.store, frozen, parent, step, &item, self.now()).await {
            Ok(new) => Ok(Ok(new)),
            Err(ResolveError::Store(err)) => Err(err.into()),
            Err(refused) => Ok(Err(refused.to_string())),
        }
    }

    /// MOD-143 S12: `built` created in order. A race another walk of this node won is skipped:
    /// a `child_run_exists` refusal, or (R1 F4) any `Constraint` on an item the step's child runs,
    /// read again, now hold (`create_run` checks the item startable before the parent link, so
    /// the winner's live run reads as "not startable" first). Any other `Constraint` is the
    /// node's refusal, which the caller writes (the children created before it are cancelled
    /// with the run, `end_run`).
    pub(super) async fn create_children(
        &self,
        phase: &SnapshotPhase,
        step: &RunStep,
        built: Vec<(String, NewRun)>,
    ) -> Result<Option<RunFailure>, EngineError> {
        for (key, new) in built {
            let item = new.item_id;
            match self.parts.store.create_run(new).await {
                Ok(_) => {}
                Err(StoreError::Constraint(sentence))
                    if sentence == htui_core::store::traits::child_run_exists(step.id, item) => {}
                Err(StoreError::Constraint(reason)) => {
                    let raced = self
                        .parts
                        .store
                        .child_runs(step.run_id)
                        .await?
                        .iter()
                        .any(|run| {
                            run.parent_step_id == Some(step.id) && run.item_id == Some(item)
                        });
                    if raced {
                        continue;
                    }
                    return Ok(Some(RunFailure::SubgraphChildRefused {
                        node: phase.name.clone(),
                        item: key,
                        reason,
                    }));
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(None)
    }

    /// MOD-143 S12: a subgraph node refused. Its row fails with the refusal's sentence
    /// (`interrupt_step`, the copy recovery ends the run from should the next write be cut off,
    /// [`Self::settle_failed`]), then the item is blocked and the run failed
    /// ([`Self::block_and_fail`]).
    pub(super) async fn refuse_children(
        &self,
        row: &Run,
        step: &RunStep,
        failure: RunFailure,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        if !self
            .parts
            .store
            .interrupt_step(step.id, &failure.to_string(), now)
            .await?
        {
            return Err(stale_step(
                row.id,
                step.id,
                StepStatus::Running,
                StepStatus::Failed,
            ));
        }
        self.block_and_fail(row, &failure, Some(step.id), now)
            .await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(step.position),
            failure: Some(failure),
        })
    }

    /// [`Self::resume`] between its lease take and its walk: `None` walks the run, and `Some` is
    /// a [`Resume::TopologyChanged`] or [`Resume::SnapshotTampered`] park, with its note written.
    ///
    /// MOD-138 D5 splits on the snapshot's `v`. A **v2** run is pinned: its digest is recomputed
    /// from its own phases and edges ([`graph::topology_v2`]) and the live graph is never read.
    /// A **v1** run (lifted by [`Self::snapshot_of`]) keeps the live compare on phases alone
    /// (MOD-138 M2 D11): the v1 phase-only digest of the live phases against the run's own
    /// ([`v1_topology`]), whether the live graph resolves or is refused as not yet runnable or
    /// invalid once its phases are built (blueprint A6), since a v1 run always walks the lift of
    /// its phases: equal walks on, different parks with the topology note. A refusal raised
    /// before any phase could be built has nothing to compare, and is a mismatch.
    pub(super) async fn resume_window(&self, run: RunId) -> Result<Option<Resume>, EngineError> {
        let row = self.run(run).await?;
        let snapshot = Self::snapshot_of(&row)?;
        let item = self.item(Self::item_of(&row)?).await?;
        if snapshot.v >= GraphSnapshot::V {
            // D5 v2: pinned; the live graph is never read.
            let recomputed = graph::topology_v2(&snapshot.phases, &snapshot.edges)?;
            if recomputed == snapshot.topology {
                return Ok(None);
            }
            let body = format!(
                "snapshot tampered: run {run} carries topology `{}`, but its own phases and edges \
                 hash to `{recomputed}`; the walk is not advanced (ANA-33 §7.2, invariant 2)",
                snapshot.topology
            );
            let rest = Box::pin(self.park_on_resume(row, item.id, body)).await?;
            return Ok(Some(Resume::SnapshotTampered {
                stored: snapshot.topology,
                recomputed,
                rest,
            }));
        }

        // D5 v1: the live compare, on phases alone (M2 D11). `lifted` names the snapshot this run
        // walks in the `live graph not comparable` note.
        let lifted = graph::topology_v2(&snapshot.phases, &snapshot.edges)?;
        let (walks, live) = match Box::pin(graph::resolve_or_refused(
            self.parts.store,
            self.parts.graphs,
            &item,
            row.mode,
            &self.parts.app,
            Some(&row.repo_scope),
            // MOD-44 M3 P47: the box the run works on, so rung 3 reads its rows.
            row.target_box_id,
        ))
        .await
        {
            // MOD-138 M2 D11: a v1 run always walks its lift, which is derived from its phases,
            // so it is compared on the v1 phase-only digest whether the live graph resolves or
            // is refused once its phases are built (blueprint A6). For every graph M1 could
            // resolve this is M1's answer: its edges were the default edges of its phases. With
            // D6(c) lifted, an edge-aware compare would park runs M1 walked on.
            Ok(graph::Resolution::Resolved(live)) => (
                v1_topology(&snapshot.phases)?,
                v1_topology(&live.snapshot.phases)?,
            ),
            Ok(graph::Resolution::Refused { phases, .. }) => {
                (v1_topology(&snapshot.phases)?, v1_topology(&phases)?)
            }
            // A6: refused before a phase could be built, so nothing compares; it did change.
            Err(
                err @ (ResolveError::NotYetRunnable { .. } | ResolveError::InvalidGraph { .. }),
            ) => (
                v1_topology(&snapshot.phases)?,
                format!("not runnable: {err}"),
            ),
            Err(err @ ResolveError::ProjectCaps { .. }) => {
                // A malformed cap would otherwise add an item note on every resume; the run keeps
                // walking its snapshot, and the cause is logged instead.
                tracing::warn!(
                    %run,
                    project = %item.project_id,
                    %err,
                    "live graph not comparable: the project caps do not resolve; walking the snapshot"
                );
                return Ok(None);
            }
            Err(
                err @ (ResolveError::FanOutCap { .. }
                | ResolveError::AgentCap { .. }
                | ResolveError::ReviewFanOut { .. }
                | ResolveError::LocalFanOut { .. }
                | ResolveError::NoCandidate { .. }
                | ResolveError::UnknownTouchedRepo { .. }
                | ResolveError::DivideRefused { .. }
                | ResolveError::NeedsRepo { .. }
                | ResolveError::FolderNeedsGit { .. }
                | ResolveError::FolderFanOut { .. }
                | ResolveError::FolderDivide { .. }),
            ) => {
                let body = format!(
                    "live graph not comparable: run {run} walks its snapshot `{lifted}` \
                     (invariant 2); the live graph does not resolve: {err}"
                );
                self.note(item.id, body, None, self.now()).await?;
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        };

        if live != walks {
            let body = format!(
                "topology mismatch: run {run} walks `{walks}`, the live graph is `{live}`; \
                 the walk is not advanced (ANA-2 §4.9, invariant 2)"
            );
            let rest = Box::pin(self.park_on_resume(row, item.id, body)).await?;
            return Ok(Some(Resume::TopologyChanged {
                snapshot: walks,
                live,
                rest,
            }));
        }
        Ok(None)
    }

    /// [`Self::resume_window`]'s park: the item note `body` first, then a `running` run moves to
    /// `awaiting_approval`, run then item (MOD-4 plan D159); the rest is the run's as it now is.
    pub(super) async fn park_on_resume(
        &self,
        row: Run,
        item: ItemId,
        body: String,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        self.parts
            .store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id: None,
                created_at: now,
            })
            .await?;
        // MOD-4 plan D159 (R-36, criterion 3): a `running` run parks for the human the mismatch
        // is addressed to — the run — rather than being handed back to every sweep as a
        // `running` run. A run already parked is left as it is. The item is not written
        // (MOD-144): its state is derived from the run.
        let row = if row.status == RunStatus::Running {
            // MOD-138 M3 F6: `row` may be stale under a concurrent walk (`decide`'s pass read).
            self.park_the_run(row.id, now).await?;
            self.run(row.id).await?
        } else {
            row
        };
        self.resting(&row).await
    }

    /// [`Self::resume`]'s walk. Plan D132 (review H3): an `awaiting_approval` run whose cursor
    /// is not a rest — `Create`, `Run` or `Finished`, which is a `done`, `superseded` or
    /// `selected` parked step — is a command that crashed between its first write and its
    /// `unpark`. Every guard refuses it, so the run is unparked here, the frontier that command
    /// would have reconciled is reconciled (plan D97; a refusal parks the run again), and the walk
    /// goes on. MOD-138 M3 D6: every member of [`recover::frontiers`], in topological order, since
    /// a drain can leave several answered steps unmerged. A run parked at a real rest (`Rest`), or at a fan-out slot a human has to route
    /// (`Fan`, `Select`), is left where it is.
    ///
    /// MOD-37 R-31: a `Rest` at a `failed` + `rejected` step ([`crashed_rejection`]) is a
    /// rejection whose unpark a crash cut off. It is unparked the same way and its tail is
    /// `settle_failed`'s (plan D131), which is the rejection's own: the end of the run, or the
    /// review loop. The rejected step merges nothing, but another answer a crash cut off beside
    /// it may have left a winner unmerged (MOD-138 M3 A10, T4 repair 1), so the frontiers land
    /// first, as `recover_run` orders them.
    pub(super) async fn walk_resumed(&self, run: RunId) -> Result<Rest, EngineError> {
        let row = self.run(run).await?;
        self.walk_resumed_from(&row).await
    }

    /// [`Self::walk_resumed`] over the run row it read.
    pub(super) async fn walk_resumed_from(&self, row: &Run) -> Result<Rest, EngineError> {
        let run = row.id;
        if row.status == RunStatus::AwaitingApproval {
            let snapshot = Self::snapshot_of(row)?;
            let steps = self.parts.store.run_steps(run).await?;
            // Blueprint D196 (widened by MOD-37 R-31): the one predicate `Unblock`'s third case
            // reads too. MOD-138 M3 A6: over every cursor of `ready`; a sibling's owed `Decide`
            // sorts first, and a run parked beside it on a real gate is not resumable.
            if run_resumable(&snapshot, &steps) {
                // MOD-4 plan D180 (R-31): the unpark is this walk's first compare-and-set, and a
                // run another command unparked first is not this walk's to merge or walk.
                if !self.unpark(row, self.now()).await? {
                    return Err(stale_run(
                        run,
                        RunStatus::AwaitingApproval,
                        RunStatus::Running,
                    ));
                }
                // MOD-138 M3 D6: every frontier member, in topological order, each boxed (D10);
                // the first refusal parks the run again and the members after it wait. First,
                // before a crashed rejection's tail too (A10, T4 repair 1): a loop walks on, and
                // the join it creates would otherwise count as proof the member landed (A8).
                let row = self.run(run).await?;
                for winner in recover::frontiers(&snapshot, &steps) {
                    let Some(done) = steps.iter().find(|step| step.id == winner) else {
                        continue;
                    };
                    let siblings =
                        Self::siblings(&group_at(&steps, done.position, done.attempt), winner);
                    if let Some(rest) =
                        Box::pin(self.reconcile_done_step(&row, done, &siblings)).await?
                    {
                        return Ok(rest);
                    }
                }
                // MOD-37 R-31: the tail `answer_guarded` would have run, by plan D131's settle.
                // Boxed: `settle_failed` holds `admit`'s and `edge_loop`'s futures, and this
                // walk sits under `resume`, under `Unblock`. MOD-138 M3 T4: read from the first
                // `failed` rest of `ready`, which a sibling's owed write may sort behind.
                if let Some(rejected) = crate::walk::ready(&snapshot, &steps)
                    .iter()
                    .find(|cursor| {
                        matches!(
                            cursor,
                            Cursor::Rest {
                                status: StepStatus::Failed,
                                ..
                            }
                        )
                    })
                    .and_then(|at| crashed_rejection(at, &steps))
                {
                    let row = self.run(run).await?;
                    return match Box::pin(self.settle_failed(&row, &snapshot, rejected)).await? {
                        Some(rest) => Ok(rest),
                        None => self.run_to_rest(run).await,
                    };
                }
            }
        }
        self.run_to_rest(run).await
    }

    // -- stage 1 -------------------------------------------------------------------------------

    /// **Stage 1 — admit.** `R-AGT-8`'s walk, the selection, the substitution note, the step
    /// rows: one per `fanout_index` of `0..fan_out` (plan D71), so a `fan_out = 1` phase is the
    /// case of a single index.
    ///
    /// `Some(rest)` is the refusal: the walk left nothing the selector would take, the item goes to
    /// `blocked` **before** the run is failed (blueprint H-16 — blocking first keeps the refusal
    /// readable if a crash cuts the tail off: an open item over a failed run reads `failed`, not
    /// `blocked`), and an `item_note` records the reason (plan D62). `None` means the `pending`
    /// rows exist and the walk may run them.
    pub(super) async fn admit(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-143 S12: a subgraph node runs no session, so no candidate is selected; its one row
        // is created here, for `Create` and for `settle_failed`'s retry alike.
        if phase.role == NodeRole::Subgraph {
            return self.create_subgraph_step(run, phase, attempt).await;
        }
        let indices: Vec<i32> = (0..phase.fan_out.max(1)).collect();
        self.admit_indices(run, snapshot, phase, attempt, &indices)
            .await
    }

    /// [`admit`](Self::admit) for the named `fanout_index`es only: `drive_group` creates the
    /// indices a slot is missing through this, after a crash between two `create_step`s.
    ///
    /// **Every index is selected before any row is written** (blueprint F-K): the selector is
    /// pure, and a `None` for index `i > 0` after index 0 was chosen must refuse the phase through
    /// plan D62's path with no partial group left behind. Each candidate's agent and model are its
    /// own answer's, never a group-level one (plan D71), and D60's substitution note is written per
    /// candidate whose choice passed over a higher-priority row (blueprint H-23).
    pub(super) async fn admit_indices(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        indices: &[i32],
    ) -> Result<Option<Rest>, EngineError> {
        let walk = self.stage_one(run, snapshot, phase).await?;
        let mut picks = Vec::with_capacity(indices.len());
        for &index in indices {
            let Some(chosen) = self
                .parts
                .selector
                .select(phase, &walk.eligible, index)
                .cloned()
            else {
                return self.refuse_no_candidate(run, phase, &walk).await.map(Some);
            };
            picks.push((index, chosen));
        }

        for (index, chosen) in picks {
            self.note_substitution(run, phase, attempt, index, &chosen, &walk)
                .await?;
            self.parts
                .store
                .create_step(NewRunStep {
                    id: StepId::new(),
                    run_id: run.id,
                    position: phase.position,
                    attempt,
                    fanout_index: index,
                    phase_name: phase.name.clone(),
                    agent_id: Some(chosen.agent_id),
                    model: Some(chosen.model),
                    // MOD-139 M2 D2: a planner node's row is a `planner` row keyed by its node.
                    role: crate::divide::row_role(phase.role),
                    parent_step_id: None,
                    node_key: (phase.role == NodeRole::Planner).then(|| phase.name.clone()),
                })
                .await?;
        }
        Ok(None)
    }

    /// Plan D60: `select::walk` over the phase's candidates, with its inputs read **fresh on every
    /// call** — the recorder latches quota mid-run (`crates/htui-core/src/model/agent.rs:79-85`),
    /// so a listing taken when the run started would be stale by its second step.
    ///
    /// The `agent` rows come from [`GraphSource::agent`] and the `agent_box` rows from
    /// [`GraphSource::agent_boxes`] for this engine's box; the spend is the run's own
    /// (`select::run_spend`), the cap the snapshot's `per_token_cap_run`, and the minimum
    /// `app_setting.min_budget_for_new_attempt` (`htui_core::model::queue::min_budget_micros`, the
    /// runner's reading too); and, for a run admitted under a batch, the batch's spend against the
    /// snapshot's `per_token_cap_batch` (MOD-12 M2 D5). The inline-approval interlock is rule 3 of the
    /// walk and still reads `registry::caps_for` from the **agent row**, never from a built driver
    /// (ANA-4 `:554`, plan D6).
    pub(super) async fn stage_one(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
    ) -> Result<Walk, EngineError> {
        self.walk_candidates(run, snapshot, &phase.candidates, phase.gate_effective)
            .await
    }

    /// `select::walk` over `candidates` under `gate`, read fresh: [`stage_one`](Self::stage_one)'s
    /// body, which the judge's own walk (plan D51) shares with `gate` fixed at `never` — the judge
    /// answers no permission, so the inline-approval interlock does not apply to it.
    pub(super) async fn walk_candidates(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        candidates: &[SnapshotCandidate],
        gate: Gate,
    ) -> Result<Walk, EngineError> {
        let mut agents = BTreeMap::new();
        for candidate in candidates {
            if agents.contains_key(&candidate.agent_id) {
                continue;
            }
            if let Some(agent) = self.parts.graphs.agent(candidate.agent_id).await? {
                agents.insert(candidate.agent_id, agent);
            }
        }
        // MOD-44 M3 P47: the rows of the box the session runs on: this box's for a run that is not
        // driven, its target box's for a driven one.
        let boxes: BTreeMap<_, _> = self
            .parts
            .graphs
            .agent_boxes(run.target_box_id)
            .await?
            .into_iter()
            .map(|row| (row.agent_id, row))
            .collect();
        let steps = self.parts.store.run_steps(run.id).await?;
        // MOD-12 M2 D5: a batch run is walked against its batch too; a manual or chat run is not.
        let batch = self.parts.store.run_batch_spend(run.id).await?;
        Ok(select::walk(&SelectInput {
            candidates,
            agents: &agents,
            boxes: &boxes,
            gate_effective: gate,
            // MOD-11 D18: a host lends a CLI session a prompt port (guarded in `open_tools`).
            inline_prompt: self.parts.tools.is_some(),
            spent_micros: select::run_spend(&steps),
            cap_micros: snapshot.settings.per_token_cap_run,
            min_budget_micros: min_budget_micros(&self.parts.app),
            batch_spent_micros: batch.and_then(|(_, spent)| spent),
            batch_cap_micros: batch.and(snapshot.settings.per_token_cap_batch),
        }))
    }

    /// Plan D62's stage-1 refusal, in blueprint H-16's order: the item `open -> blocked`, the
    /// note, then `finish_run(Failed)` and plan D36's cleanup.
    ///
    /// Two sentences. A walk whose every skip was the inline-approval interlock keeps the shipped
    /// `missing_capability: inline_approval` (`docs/ANA-2.md:482`), noted with its phase exactly as
    /// before. Anything else is ``no_candidate_agent: phase `<p>`; <agent> (<reason>), …``, or, when
    /// the walk skipped nothing and the selector itself declined, that sentence.
    pub(super) async fn refuse_no_candidate(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        walk: &Walk,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        let (failure, note) = if walk.only_inline_approval() {
            let failure = RunFailure::MissingCapability;
            let note = format!("{failure} (phase `{}`)", phase.name);
            (failure, note)
        } else {
            let summary = walk.summary();
            let failure = RunFailure::NoCandidateAgent {
                phase: phase.name.clone(),
                detail: if summary.is_empty() {
                    SELECTOR_DECLINED.to_owned()
                } else {
                    summary
                },
            };
            let note = failure.to_string();
            (failure, note)
        };
        if let Some(item) = run.item_id {
            self.parts
                .store
                .transition(item, Status::Open, Status::Blocked)
                .await?;
            self.note(item, note, None, now).await?;
        }
        // `finish_run` no longer writes the item (MOD-144). The order (item, note, run) stays so
        // a crash leaves the refusal readable first.
        self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
            .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }

    /// Plan D60's "never substitute silently" (`R-ORCH-10`): when the selector's choice ranks below
    /// candidates the walk skipped, one `item_note` names each of them with its reason, and the row
    /// that ran instead. Nothing is written when no skipped row outranked the choice.
    ///
    /// Written per candidate of a group (plan D71, blueprint H-23), so `fanout_index` is in the
    /// sentence.
    pub(super) async fn note_substitution(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        fanout_index: i32,
        chosen: &SnapshotCandidate,
        walk: &Walk,
    ) -> Result<(), EngineError> {
        let Some(item) = run.item_id else {
            return Ok(());
        };
        let passed_over = skipped_above(phase, walk, chosen);
        if passed_over.is_empty() {
            return Ok(());
        }
        let skipped = passed_over
            .iter()
            .map(|skipped| format!("{} ({})", skipped.agent_name, skipped.cause))
            .collect::<Vec<_>>()
            .join(", ");
        let body = format!(
            "stage 1 at `{}` attempt {attempt} (candidate {fanout_index}): skipped {skipped}; \
             chose {}/{}",
            phase.name, chosen.agent_name, chosen.model
        );
        self.note(item, body, None, self.now()).await
    }

    /// A `StartRun` refusal written by [`WorkerStore::block_if_idle`]: `body` as an `item_note` by
    /// this engine's user on this engine's box and `open -> blocked`, unless a live graph run
    /// holds the item by the time the store has its lock, which writes nothing (MOD-144 R1, D98).
    /// `Ok(false)` is that case; the callers raise their refusal either way.
    pub(super) async fn block_if_idle(
        &self,
        item: ItemId,
        body: String,
    ) -> Result<bool, EngineError> {
        Ok(self
            .parts
            .store
            .block_if_idle(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id: None,
                created_at: self.now(),
            })
            .await?)
    }

    /// One `item_note` by this engine's user on this engine's box.
    pub(super) async fn note(
        &self,
        item: ItemId,
        body: String,
        via_step_id: Option<StepId>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.parts
            .store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id,
                created_at: now,
            })
            .await?;
        Ok(())
    }

    // -- stages 2 to 6 -------------------------------------------------------------------------

    /// Stages 2 to 6 for one `pending` step. `Some(rest)` stops the walk.
    ///
    /// The `pending -> running` move is made here and everything past it is delegated, because
    /// once the step is live **no error may simply propagate**. ANA-2 §4.3 gives a `running` step
    /// exactly one orchestrator-owned exit for "driver error, cap breach, deadline elapsed, spawn
    /// failure": `failed` (`docs/ANA-2.md:639`). A `?` that escaped instead would leave the step
    /// `running` and the run `running` with nothing able to move either — `cursor` rests on a
    /// `running` step, both §6.2 guards refuse one, and no sweep adopts a run whose lease this
    /// process still holds (plan D88). So [`Self::fail_hard`] settles first and the error is
    /// re-raised after. The move itself answering `Ok(false)` is plan D144's
    /// [`EngineError::StaleWrite`]: the step never went live, so nothing needs settling.
    pub(super) async fn walk_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: RunStep,
        phase: &SnapshotPhase,
    ) -> Result<Option<Rest>, EngineError> {
        let now = self.now();

        // -- stage 2: prepare, beginning with the move that makes the step live ---------------
        // Plan D144: another writer moved the row this walk read, so the walk stops (D125).
        // MOD-125 M3 D4: a resumed stopped step moves `stopped -> running` on its own row (same
        // row and attempt, so no retry budget is spent), and `now` restarts its deadline.
        let from = step.status;
        self.move_step(run.id, step.id, from, StepStatus::Running, now)
            .await?;
        self.step_started(run, step.id);

        // `transition_step` stamps `started_at = COALESCE(started_at, at)`, so this instant *is*
        // the step's start. Read from the row the walk holds, it would still be `NULL` — the row
        // was read before the move — and the step deadline would be measured from the settle.
        let walked = if from == StepStatus::Stopped {
            Box::pin(self.resume_live_step(run, snapshot, &step, phase, now)).await
        } else {
            self.walk_live_step(run, snapshot, &step, phase, now).await
        };
        match walked {
            Ok(rest) => Ok(rest),
            Err(err) => {
                // MOD-42 I-6 (plan D10): a graceful cancel settles nothing; `cancel_leased` owns
                // every terminal status. The walk ends and `walk_leased` gives the lease back.
                // MOD-42 D4 (MOD-40 D1, plan D86): nor does a lost fence. The run is a stranger's
                // now and `fail_hard`'s writes are not fenced, so the walk writes nothing more and
                // `heartbeaten`'s `is_fenced` arm makes it `LeaseLost`.
                if matches!(err, EngineError::Cancelled { .. }) || is_fenced(&err) {
                    return Err(err);
                }
                // `?` and not "report the original": if the settle write itself refused, the step
                // is *still* `running`, and a caller handed the original error would believe a row
                // that does not exist.
                self.fail_hard(run, &step, &failure_text(&phase.name, &err))
                    .await?;
                Err(err)
            }
        }
    }

    /// Stages 2 to 6 of a step that is already `running`, so every error here is [`fail_hard`]'s.
    ///
    /// MOD-125 M3 D4: the prepare-and-prompt half (secrets, integrate's stage, `prepare`, the tree
    /// rows, the pre-merge, the `before` commits, the prompt and `set_step_prompt`); the session
    /// onward is [`Self::walk_live_session`], which a resumed stopped step enters directly.
    ///
    /// [`fail_hard`]: Self::fail_hard
    pub(super) async fn walk_live_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let item = Self::item_of(run)?;
        // MOD-10 D11, D13 (blueprint A-1, A-2): the walk's secrets before anything of the session
        // is persisted; a refusal is `walk_step`'s `fail_hard`, before a tree or a driver exists.
        Box::pin(self.secrets_ready(run))
            .await?
            .map_err(EngineError::Secrets)?;
        // MOD-139 M3 D1: integrate's inputs, read once and shared by its hooks; every hook below is
        // a no-op for any other node. Prepared from the plan's `base_refs` (no slot under `local`).
        let integrate = if phase.role == NodeRole::Integrate {
            Some(Box::pin(self.integrate_stage(run, snapshot, phase)).await?)
        } else {
            None
        };
        let integrate_slot = integrate
            .as_ref()
            .and_then(|stage| stage.slot(phase.isolation));
        // MOD-133 M3 D2: any other step of a `pull_request` run starts from its run branch, through
        // a width-1 slot; a `local` or `push` run reads nothing more and prepares with no slot.
        let run_branch_base = match integrate_slot {
            Some(_) => None,
            None => self.run_branch_base(run, snapshot).await?,
        };
        let place = self.place_of(run).await?;
        let prepared = place
            .trees
            .prepare(
                run.id,
                step.id,
                &run.repo_scope,
                phase.isolation,
                integrate_slot.or_else(|| {
                    run_branch_base.as_ref().map(|base| FanoutSlot {
                        index: 0,
                        width: 1,
                        base,
                    })
                }),
            )
            .await?;
        self.note_copy_on_target(run, &place, phase.isolation, step.id)
            .await?;
        drop(place);
        let trees: Vec<_> = prepared
            .trees
            .iter()
            .map(|tree| tree.tree.clone())
            .collect();
        self.parts
            .store
            .upsert_step_tree(StepFence::Lease(self.parts.owner), step.id, &trees)
            .await?;
        // MOD-145 P15: a repo-less step has no tree to name its folder, so the session's own is
        // recorded: a promoted chat and the Runs pane open it.
        if trees.is_empty() {
            self.parts
                .store
                .set_isolation_path(
                    StepFence::Lease(self.parts.owner),
                    step.id,
                    &prepared.cwd.to_string_lossy(),
                )
                .await?;
        }
        // MOD-139 M3 D3, D4: the deterministic pre-merge of the done parts, after the tree rows and
        // before the commits are recorded (P-21); its report is the item note and stage 3's.
        let premerge = match &integrate {
            Some(stage) => Some(Box::pin(self.premerge(run, step, phase, stage, &trees)).await?),
            None => None,
        };
        // MOD-145 P7: a folder has no commit to start from, so it has no commit row.
        let before: Vec<RunStepCommit> = prepared
            .trees
            .iter()
            .filter(|tree| tree.vcs.is_git())
            .map(|tree| RunStepCommit {
                run_step_id: step.id,
                repo_id: tree.tree.repo_id,
                before_hash: tree.before_hash.clone(),
                after_hash: None,
            })
            .collect();
        self.parts
            .store
            .record_commits(StepFence::Lease(self.parts.owner), step.id, &before)
            .await?;

        // -- stage 3: prompt ------------------------------------------------------------------
        // MOD-139 M3 D5: integrate's `premerge` and `parts` sections.
        let integrate_prompt = match (&integrate, premerge) {
            (Some(stage), Some(report)) => {
                Some(Box::pin(self.integrate_prompt(run, phase, stage, report)).await?)
            }
            _ => None,
        };
        // MOD-139 M2 D13: read once, so the prompt's section and the session's exposure agree.
        let live =
            crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
        let prompt = match self
            .assemble_prompt(
                run,
                snapshot,
                step,
                phase,
                item,
                None,
                live,
                integrate_prompt.as_ref(),
            )
            .await?
        {
            Ok(prompt) => prompt,
            Err(StageThree::MissingInput(missing)) => {
                return self
                    .fail_before_a_token(run, step, phase, missing)
                    .await
                    .map(Some);
            }
            // MOD-4 plan D162: the step fails before a token and the item is blocked.
            Err(StageThree::Refused(err)) => {
                return self
                    .refuse_prompt(run, step, phase, err.to_string())
                    .await
                    .map(Some);
            }
            // MOD-26 I-4: the step fails before a token, the item is blocked, the run settles.
            Err(StageThree::NoPersona(refusal)) => {
                return self
                    .refuse_prompt(run, step, phase, refusal.to_string())
                    .await
                    .map(Some);
            }
        };
        // `unwrap_or(Value::Null)` here once wrote a **null** `trim_record` and said nothing: the
        // row that records which sections were dropped and why would silently become "there was
        // no record", which is the one thing `run_step.trim_record` exists to rule out. That is
        // inside `to_value` now, and it is unreachable for this record.
        // `serde_json::to_value` fails in exactly two ways: a `Serialize` impl that returns `Err`,
        // or a map whose keys are not strings. The record graph has the one hand-written impl,
        // `SectionName` (`prompt/mod.rs:309-313`), which only ever calls `serialize_str`, and no
        // map at all — a `HashMap` field is the one way to break the second case, which is what
        // `the_prompt_module_reads_no_clock` (`tests/prompt_digest.rs`) rules out for `prompt/`'s
        // shipped source. `reserve` is an `f64` and `serde_json` writes a non-finite float as
        // `null` rather than failing, so it cannot fail either. A `Null` that did appear would
        // scrub clean (no string leaf) and would be the one thing this row must never hold, which
        // is why it is argued here rather than left implied.
        // The `map_err` is one hop of the two and is not optional: `?` applies exactly one
        // `From`, and `EngineError` has one for `RecordError` (`command.rs:490`), not for the
        // `Unmasked` behind it.
        let trim = prompt
            .trim
            .to_value(self.parts.scrubber)
            .map_err(htui_agent::RecordError::from)?;
        self.parts
            .store
            .set_step_prompt(
                StepFence::Lease(self.parts.owner),
                step.id,
                &prompt.digest,
                &trim,
            )
            .await?;

        Box::pin(self.walk_live_session(
            run,
            snapshot,
            step,
            phase,
            started_at,
            LiveSession {
                trees,
                cwd: prepared.cwd,
                extra_dirs: prepared.extra_dirs,
                integrate,
                live,
                start: RecorderStart::Prompt(&prompt),
                opening: SessionOpening::Fresh(&prompt.text),
            },
        ))
        .await
    }

    /// MOD-125 M3 D4: stages 4 to 6 of a `running` step whose trees exist: the persona, the
    /// session ([`Self::session`], opened as `live` says), `after_done`, verify, the capture and
    /// its commits, integrate's post-check, the output, the settle, `finish_step` and the gate.
    /// [`Self::walk_live_step`] enters it after its prompt; a resumed stopped step
    /// ([`Self::resume_live_step`]) after reopening its trees, never preparing them again. Every
    /// error is `walk_step`'s [`fail_hard`](Self::fail_hard), as the first half's are.
    pub(super) async fn walk_live_session(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
        live: LiveSession<'_>,
    ) -> Result<Option<Rest>, EngineError> {
        let item = Self::item_of(run)?;
        let LiveSession {
            trees,
            cwd,
            extra_dirs,
            integrate,
            live,
            start,
            opening,
        } = live;
        // MOD-26 D12: stage 3 passed, so the snapshot carries the persona; `Err` is unreachable
        // and refuses rather than run un-narrowed. A resumed step's stage 3 passed when it first
        // ran, on the same snapshot.
        let persona = snapshot
            .persona_for(phase)
            .map_err(|refusal| EngineError::Snapshot {
                run: run.id,
                reason: refusal.to_string(),
            })?;

        // -- stage 4: session -----------------------------------------------------------------
        let session_cwd = cwd.clone();
        let (
            Driven {
                result,
                cut: deadline_cut,
            },
            cap_breach,
            cap_batch,
        ) = self
            .session(
                run, snapshot, step, phase, persona, start, &opening, cwd, extra_dirs, started_at,
                live,
            )
            .await?;
        if let Ok(done) = &result {
            self.parts
                .sink
                .after_done(item, step, phase, &SessionKey::of(step), done)
                .await?;
            // MOD-24 D1 (K3): the output document is written; the trees are not captured.
            crate::kill_point::reached(KillPoint::Documented, Site::step(step));
        }

        // -- between stage 4 and stage 5: verify (plan D30, blueprint A-3) ---------------------
        let verify = self
            .verify(VerifyStage {
                run,
                step,
                phase,
                trees: &trees,
                started_at,
                session_cwd: &session_cwd,
                result: &result,
                deadline_cut,
            })
            .await?;

        // -- stage 5: settle ------------------------------------------------------------------
        let after = self
            .place_of(run)
            .await?
            .trees
            .capture(step.id, &trees)
            .await?;
        self.parts
            .store
            .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
            .await?;
        // MOD-24 D1 (K4): the `after` commits are recorded; `finish_step` is not.
        crate::kill_point::reached(KillPoint::Captured, Site::step(step));
        // MOD-139 M3 D6: integrate's post-check over its capture, only when the session returned
        // `Ok` (as verify runs): its answer outranks verify's in `settle`.
        let unmerged = match &integrate {
            Some(stage) if result.is_ok() => {
                Some(Box::pin(self.unmerged_keys(step, stage, &trees, &after)).await?)
            }
            _ => None,
        };
        let output = self.output_of(item, phase, step.id).await?;
        let now = self.now();
        let settled = gate::settle(&SettleInput {
            driver: &result,
            cap_breach,
            cap_batch,
            started_at,
            now,
            deadline_seconds: phase.deadline_seconds,
            deadline_cut,
            output: output.as_ref(),
            verify_outcome: verify.as_ref().map(|report| report.outcome),
            reads_verdict: snapshot.reads_verdict(&phase.name),
            unmerged: unmerged.as_deref().map(|parts| Unmerged {
                node: crate::divide::divided_name(phase),
                parts,
            }),
        });
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    // `usage` and `trim_record` are `None` because `None` **leaves** the column
                    // (`model/run.rs:406-407`) and both are already written — the recorder summed
                    // the usage, `set_step_prompt` wrote the trim record.
                    usage: None,
                    trim_record: None,
                    // `None` leaves these two columns as well, which is what a phase with no
                    // `verify_command` owes: `NULL`, and not `unavailable`.
                    verify_outcome: verify.as_ref().map(|report| report.outcome),
                    verify_exit_code: verify.as_ref().and_then(|report| report.exit_code),
                    finished_at: now,
                },
            )
            .await?;

        // -- stage 6: gate --------------------------------------------------------------------
        let row = self.run(run.id).await?;
        let ctx = self.gate_context(&row, snapshot);
        match gate::apply(&ctx, step, phase, settled).await? {
            // Plan D25: the step is `done`, so the winner's tree is merged into the primary before
            // the walk advances. A refusal parks the run (blueprint H-2, R-7).
            Landing::Advance => {
                let step = self.step(run.id, step.id).await?;
                Ok(self.reconcile_done_step(&row, &step, &[]).await?)
            }
            // Plan D135: the loop retired the review, so there is no winner to merge; the next
            // pass creates the loop's next attempt.
            Landing::Retired => Ok(None),
            // MOD-139 M2 (P-6): a `Landing::Retry` position is a node's, by construction.
            Landing::Retry { position, attempt } => {
                let phase = Self::phase_at(run.id, snapshot, position)?;
                self.admit(&row, snapshot, &phase, attempt).await
            }
            Landing::Rest(rest) => {
                // `gate.rs` writes its own terminal `finish_run` — `retry_or_fail`'s exhausted
                // budget and `edge_loop`'s `NoTarget` — and holds no isolator, so the cleanup
                // that owes it is here (plan D36). A park is not terminal and is not cleaned up.
                if rest.run.is_terminal() {
                    self.cleanup_walk(run.id).await?;
                }
                Ok(Some(rest))
            }
        }
    }

    /// MOD-125 M3 D4: stages 2 to 6 of a stopped step the walk just moved `stopped -> running`
    /// on its own row, chosen by what its log holds:
    ///
    /// 1. **No session row** (stopped before its recorder opened): [`Self::walk_live_step`], from
    ///    stage 2 again. Its trees are still at their base, so `prepare` and integrate's
    ///    pre-merge are safe to repeat.
    /// 2. **Rows** (with no banner, or an agent without session caps) and 3. **a banner and
    ///    `DriverCaps.resume`**: the trees reopened ([`Self::reopen_trees`], never prepared,
    ///    pre-merged, or recorded again), the opening decided ([`Self::stopped_opening`]),
    ///    integrate's stage and `live_siblings` read again, then [`Self::walk_live_session`] on a
    ///    continuing recorder. The checks rerun after the session; the deadline counts from
    ///    `started_at`, the resume.
    pub(super) async fn resume_live_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let events = self
            .parts
            .store
            .step_events(step.id)
            .await?
            .unwrap_or_default();
        if events.is_empty() {
            return self
                .walk_live_step(run, snapshot, step, phase, started_at)
                .await;
        }
        let item = Self::item_of(run)?;
        // MOD-10 D11, D13: the walk's secrets before anything of the session is written (the
        // handoff assembles under the scrubber, `drive_once` reads the env from the cell).
        Box::pin(self.secrets_ready(run))
            .await?
            .map_err(EngineError::Secrets)?;
        let (trees, cwd, extra_dirs) = self.reopen_trees(run, step, phase).await?;
        let opening =
            Box::pin(self.stopped_opening(run, snapshot, step, phase, item, &events, &trees))
                .await?;
        // MOD-139 M3 D1: `integrate_stage` only reads, so a resume reads it again.
        let integrate = if phase.role == NodeRole::Integrate {
            Some(Box::pin(self.integrate_stage(run, snapshot, phase)).await?)
        } else {
            None
        };
        let live =
            crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
        Box::pin(self.walk_live_session(
            run,
            snapshot,
            step,
            phase,
            started_at,
            LiveSession {
                trees,
                cwd,
                extra_dirs,
                integrate,
                live,
                start: RecorderStart::Tail(events),
                opening,
            },
        ))
        .await
    }

    /// MOD-125 M3 D4, D5a: a stopped step's trees as stage 2 recorded them, its guards retaken
    /// ([`Isolator::reacquire`], which refuses a `shared_serialized` checkout another walk moved),
    /// and the session's `cwd` and extra directories rebuilt from them as a promotion's chat does
    /// ([`chat_dirs`]). A step with no tree (an empty repo scope) has nothing to reset, so its
    /// `cwd` is an empty-scope `prepare`'s. Nothing is reset, created or recorded.
    ///
    /// Every fallible read comes before the `reacquire` (MOD-125 M3 F1): the caller is handed the
    /// trees only once this answers, so a read failing after the guard was retaken would leave
    /// it held, and a `shared_serialized` sibling's `prepare` waiting on it forever. The
    /// empty-scope `prepare` after it holds no guard: it has no repository to take one on.
    pub(super) async fn reopen_trees(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<(Vec<RunStepTree>, PathBuf, Vec<PathBuf>), EngineError> {
        let trees = self.parts.store.step_trees(step.id).await?;
        let repos = self.parts.store.repos(run.project_id).await?;
        let dirs = chat_dirs(&trees, &repos);
        let place = self.place_of(run).await?;
        place.trees.reacquire(run.id, step.id, &trees).await?;
        let (cwd, extra_dirs) = match dirs {
            Some(dirs) => dirs,
            None => {
                let prepared = place
                    .trees
                    .prepare(run.id, step.id, &[], phase.isolation, None)
                    .await?;
                (prepared.cwd, prepared.extra_dirs)
            }
        };
        Ok((trees, cwd, extra_dirs))
    }

    /// MOD-125 M3 D4, D5, D7: how a stopped step with session rows reopens. The step's agent row
    /// decides with [`promote::opening_kind`] over `events`: a banner and `DriverCaps.resume`
    /// reopen the session with [`promote::STOP_RESUME_OPENING`], the handoff riding along as the
    /// fallback (best effort: one that cannot be built is logged and the resume goes on without
    /// it); otherwise a fresh session opens with the handoff, which then must build. The handoff
    /// carries [`promote::STOP_REASON`]. An agent with no row has no caps, so it opens fresh.
    #[expect(
        clippy::too_many_arguments,
        reason = "the step's run, snapshot, row and phase, its item, and the log and trees the \
                  resume already read, all handed to `handoff_opening`"
    )]
    pub(super) async fn stopped_opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &[RunStepTree],
    ) -> Result<SessionOpening<'static>, EngineError> {
        let candidate = Self::candidate_of(step, phase)?;
        let caps = self
            .parts
            .graphs
            .agent(candidate.agent_id)
            .await?
            .map(|agent| htui_agent::registry::caps_for(&agent))
            .unwrap_or_default();
        let repos = self.parts.store.repos(run.project_id).await?;
        let handoff = Box::pin(self.handoff_opening(
            run,
            snapshot,
            step,
            phase,
            item,
            events,
            trees,
            &repos,
            Some(promote::STOP_REASON.to_owned()),
        ))
        .await;
        Ok(match promote::opening_kind(caps, events) {
            OpeningKind::Resume(session_ref) => SessionOpening::Resume {
                session_ref,
                text: promote::STOP_RESUME_OPENING.to_owned(),
                fallback: handoff
                    .inspect_err(|err| {
                        tracing::warn!(
                            step = %step.id,
                            %err,
                            "the stopped step resumes with no handoff fallback"
                        );
                    })
                    .ok()
                    .map(|(text, _digest)| text),
            },
            OpeningKind::Handoff => SessionOpening::Continue { text: handoff?.0 },
        })
    }

    /// MOD-125 M3 D4: a fan-out candidate or a part, moved `stopped -> running` by its round,
    /// whose log holds session rows: its trees reopened ([`Self::reopen_trees`]: its guards
    /// retaken, nothing prepared, recorded or reset) and handed to the caller's `trees` at once,
    /// so a failure from here releases them as a prepared member's are; then its opening
    /// ([`Self::stopped_opening`]). The member's prompt, `before` commits and tree rows stand as
    /// its first run wrote them. Answers the trees, the session's `cwd` and extra directories,
    /// and the opening.
    #[expect(
        clippy::too_many_arguments,
        reason = "the member's run, snapshot, row and phase, its item and log, all handed to \
                  `stopped_opening`, and the caller's slot for the trees it must release"
    )]
    pub(super) async fn resumed_member(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &mut Option<Vec<RunStepTree>>,
    ) -> Result<ReopenedMember, EngineError> {
        let (rows, cwd, extra_dirs) = self.reopen_trees(run, step, phase).await?;
        *trees = Some(rows.clone());
        let opening =
            Box::pin(self.stopped_opening(run, snapshot, step, phase, item, events, &rows)).await?;
        Ok((rows, cwd, extra_dirs, opening))
    }

    /// MOD-139 M3 D1: what one integrate attempt reads, read once and shared by its hooks: the
    /// divided node's latest done planner, its admitted plan (decoded by [`plan_parts`], the parts
    /// round's own decode) and a [`PartTip`] per latest done part, in plan order.
    ///
    /// # Errors
    /// [`EngineError::Snapshot`] when [`crate::divide::integrate_inputs`] finds nothing: integrate
    /// is reached only after the parts round read the node `Done`, so that is an engine error and
    /// never a fallback; a store read's failure.
    pub(super) async fn integrate_stage(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
    ) -> Result<IntegrateStage, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let plans = self.parts.store.run_plans(run.id).await?;
        let inputs =
            crate::divide::integrate_inputs(snapshot, node, &steps, &plans).ok_or_else(|| {
                EngineError::Snapshot {
                    run: run.id,
                    reason: format!(
                        "integrate node `{}` has no done planner, admitted plan or done parts",
                        node.name
                    ),
                }
            })?;
        let (base, planned) = plan_parts(run.id, &inputs.plan)?;
        let mut tips = Vec::with_capacity(inputs.parts.len());
        for part in &inputs.parts {
            tips.push(PartTip {
                step: part.id,
                key: part
                    .node_key
                    .as_deref()
                    .and_then(crate::divide::part_key)
                    .unwrap_or_default()
                    .to_owned(),
                trees: self.parts.store.step_trees(part.id).await?,
                commits: self.parts.store.step_commits(part.id).await?,
            });
        }
        Ok(IntegrateStage {
            base,
            planned,
            tips,
        })
    }

    /// MOD-139 M3 D3, D4: the isolator's pre-merge of `stage`'s parts into integrate's `trees`,
    /// and its item note via the step, written once per attempt (recovery re-runs included) and
    /// skipped for a report with no repo (blueprint P-10). A conflict is the agent's work; every
    /// `Err` fails the step and the run through `walk_step`'s `fail_hard` (D3).
    pub(super) async fn premerge(
        &self,
        run: &Run,
        step: &RunStep,
        node: &SnapshotPhase,
        stage: &IntegrateStage,
        trees: &[RunStepTree],
    ) -> Result<htui_core::model::PremergeReport, EngineError> {
        let report = self
            .place_of(run)
            .await?
            .trees
            .premerge(step.id, trees, &stage.tips)
            .await?;
        if let Some(body) = htui_core::prompt::premerge_note(
            crate::divide::divided_name(node),
            step.attempt,
            &report,
        ) {
            self.note(Self::item_of(run)?, body, Some(step.id), self.now())
                .await?;
        }
        Ok(report)
    }

    /// MOD-139 M3 D5 (P-17): integrate's two prompt sections. Per part, in plan order: its key and
    /// title, its tip per repo it committed to (by the project's repo name, the id when there is
    /// none), its diffstat (`Isolator::diff`; an error is a withheld-if-unmaskable trim note and
    /// no stat, `forwarded`'s shape) and its highest-version output document's body.
    pub(super) async fn integrate_prompt(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        stage: &IntegrateStage,
        premerge: htui_core::model::PremergeReport,
    ) -> Result<IntegratePrompt, EngineError> {
        let item = Self::item_of(run)?;
        let repos = self.parts.store.repos(run.project_id).await?;
        let name_of = |repo: RepoId| {
            repos
                .iter()
                .find(|row| row.id == repo)
                .map_or_else(|| repo.to_string(), |row| row.name.clone())
        };
        let mut notes = Vec::new();
        let mut parts = Vec::with_capacity(stage.tips.len());
        for tip in &stage.tips {
            let tips = tip
                .commits
                .iter()
                .filter_map(|commit| {
                    commit
                        .after_hash
                        .as_ref()
                        .filter(|after| **after != commit.before_hash)
                        .map(|after| (name_of(commit.repo_id), after.clone()))
                })
                .collect();
            let diff = match self
                .place_of(run)
                .await?
                .trees
                .diff(&tip.trees, &tip.commits)
                .await
            {
                Ok(diff) => diff,
                Err(err) => {
                    // MOD-9 D132's rule: git's stderr can name a checkout path.
                    let mut note = [format!(
                        "parts: diffstat of part `{}` unavailable: {err}",
                        tip.key
                    )];
                    withhold_unmaskable_notes(&mut note, self.parts.scrubber);
                    notes.extend(note);
                    None
                }
            };
            let body = self
                .output_of(item, node, tip.step)
                .await?
                .map(|document| document.body);
            let title = stage
                .planned
                .iter()
                .find(|part| part.key == tip.key)
                .map_or_else(|| tip.key.clone(), |part| part.title.clone());
            parts.push(htui_core::prompt::IntegratePart {
                key: tip.key.clone(),
                title,
                tips,
                diff,
                body,
            });
        }
        Ok(IntegratePrompt {
            premerge,
            parts,
            notes,
        })
    }

    /// MOD-139 M3 D6 (Confirm 2(a)): the keys of the parts integrate's capture `heads` does not
    /// hold, in plan order (`Isolator::unmerged`, a read).
    pub(super) async fn unmerged_keys(
        &self,
        step: &RunStep,
        stage: &IntegrateStage,
        trees: &[RunStepTree],
        heads: &[RunStepCommit],
    ) -> Result<Vec<String>, EngineError> {
        let steps = self
            .place_for(step.run_id)
            .await?
            .trees
            .unmerged(step.id, trees, heads, &stage.tips)
            .await?;
        Ok(stage.keys(&steps))
    }

    /// MOD-139 M3 Confirm 3 (T3 repair 2): the guard of an answer that would land the parked
    /// integrate `step`. Its post-check re-runs over the trees and commits the step recorded (the
    /// walk records them before it settles, a recovery before it re-settles), as the recovery arm
    /// runs it; nothing is written.
    ///
    /// # Errors
    /// [`EngineError::IntegrateUnmerged`] naming the parts the capture does not hold; a store,
    /// stage or isolator read's failure.
    pub(super) async fn unmerged_answer(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        step: &RunStep,
    ) -> Result<(), EngineError> {
        let stage = Box::pin(self.integrate_stage(run, snapshot, node)).await?;
        let trees = self.parts.store.step_trees(step.id).await?;
        let heads = self.parts.store.step_commits(step.id).await?;
        let parts = Box::pin(self.unmerged_keys(step, &stage, &trees, &heads)).await?;
        if parts.is_empty() {
            return Ok(());
        }
        Err(EngineError::IntegrateUnmerged {
            step: step.id,
            node: crate::divide::divided_name(node).to_owned(),
            parts,
        })
    }

    /// `verify_command`, between the session and the settle (`docs/ANA-2.md:491-493`, plan D30).
    ///
    /// **It runs only when the session produced a `Done`** (blueprint A-3). A crashed session is
    /// already `Failed` by settle's first rule, so spending a `cargo test` on a tree the agent
    /// never finished editing records nothing a human wants and delays the failure; on that path
    /// both columns stay `NULL` and no `command_run` row is written, which `run_step.verify_outcome
    /// IS NULL` tells apart from `unavailable`.
    ///
    /// The three outcomes differ only in what they are *recorded as*. `pass` and `fail` are both
    /// `CommandRunStatus::Done` — the command ran, and `run_step.verify_outcome` is where the two
    /// are told apart — while `unavailable` is `CommandRunStatus::Failed`, the row behind a command
    /// that never ran (`:515`). A `fail` is the only one that moves the settle
    /// (`crate::gate::settle`); `unavailable` never fails a step (`:443`).
    ///
    /// `None` — the phase named no command — writes nothing at all. That is the seeded shape of
    /// every phase and it is **not** `unavailable`.
    pub(super) async fn verify(
        &self,
        stage: VerifyStage<'_>,
    ) -> Result<Option<VerifyReport>, EngineError> {
        let VerifyStage {
            run,
            step,
            phase,
            trees,
            started_at,
            session_cwd,
            result,
            deadline_cut,
        } = stage;
        if result.is_err() {
            return Ok(None);
        }
        // The primary repo's tree, which is the one ANA-2 `:491-493` names. `repos` is read here
        // rather than carried down the frame because `is_primary` is a property of the repo row
        // and `RunStepTree` carries only the id (blueprint §7.2).
        let repos = self.parts.store.repos(run.project_id).await?;
        let primary = trees.iter().find(|tree| {
            repos
                .iter()
                .any(|repo| repo.id == tree.repo_id && repo.is_primary)
        });

        let report = self
            .place_of(run)
            .await?
            .verify
            .run(VerifyRequest {
                command: phase.verify_command.clone(),
                // MOD-145 P15: a repo-less step verifies in its session folder.
                cwd: primary.map_or_else(
                    || trees.is_empty().then(|| session_cwd.to_path_buf()),
                    |tree| Some(PathBuf::from(&tree.path)),
                ),
                remaining: if deadline_cut {
                    Some(std::time::Duration::ZERO)
                } else {
                    Self::remaining(phase, started_at, self.now())
                },
                step: step.id,
                // MOD-117 D8: the walk's component layer; empty for a run without components.
                env: self.parts.secrets.component_env(),
            })
            .await;
        let Some(report) = report else {
            return Ok(None);
        };
        // MOD-10 (blueprint A-11): the verifier masks with the pattern rules only (D19); a
        // command that printed a file holding a resolved value is masked here with the walk's
        // scrubber before the output is persisted or read. A refusal drops the text, as the
        // verifier's own `scrubbed` withholds it. R1 L2: a tail the 64 KiB cap cut can open with
        // the end of a value, which no mask matches; its first hold-back bytes are dropped first.
        let output = if report.truncated {
            crate::verify::without_cut_head(
                &report.output,
                report.outcome,
                self.parts.scrubber.hold_back(),
            )
        } else {
            report.output
        };
        let report = VerifyReport {
            output: remasked(self.parts.scrubber, output),
            ..report
        };

        self.parts
            .store
            .record_command_run(NewCommandRun {
                id: CommandRunId::new(),
                run_step_id: step.id,
                box_id: self.parts.box_id,
                class: crate::verify::VERIFY_CLASS.to_owned(),
                command: phase.verify_command.clone().unwrap_or_default(),
                // `command_run.cwd` is `NOT NULL` and an `unavailable` report for `no primary
                // tree` has no tree to name, so the session's own directory stands in
                // (blueprint H-23).
                cwd: primary.map_or_else(
                    || session_cwd.to_string_lossy().into_owned(),
                    |tree| tree.path.clone(),
                ),
                status: match report.outcome {
                    VerifyOutcome::Unavailable => CommandRunStatus::Failed,
                    VerifyOutcome::Pass | VerifyOutcome::Fail => CommandRunStatus::Done,
                },
                exit_code: report.exit_code,
                output: Some(report.output.clone()),
                // Every instant is the report's: this milestone writes finished rows only, so the
                // command was queued at the moment it started (plan D31, blueprint §11).
                queued_at: report.started_at,
                started_at: Some(report.started_at),
                finished_at: Some(report.finished_at),
            })
            .await?;
        Ok(Some(report))
    }

    /// What is left of the step deadline at the moment the verify starts (plan D30).
    ///
    /// `None` is "no deadline"; a deadline that has already passed is `Some(ZERO)`, which the
    /// verifier answers `unavailable` to without spawning. A `deadline_seconds` too large for a
    /// `TimeDelta` reads as no deadline, which is `gate::settle`'s own reading of the same column.
    pub(super) fn remaining(
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Option<std::time::Duration> {
        let seconds = phase.deadline_seconds?;
        let deadline = started_at + TimeDelta::try_seconds(i64::from(seconds))?;
        Some(
            (deadline - now)
                .to_std()
                .unwrap_or(std::time::Duration::ZERO),
        )
    }

    /// MOD-37 M4 D1 (review L3): [`Self::remaining`] as an instant on tokio's monotonic clock,
    /// fixed when the remainder is read, so the session's start counts against it. A remainder
    /// past the platform's last instant reads as no deadline, as `remaining` reads one too large
    /// for a `TimeDelta`.
    pub(super) fn deadline_at(
        &self,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Option<tokio::time::Instant> {
        let left = Self::remaining(phase, started_at, self.now())?;
        tokio::time::Instant::now().checked_add(left)
    }

    /// `running -> failed`, then the run, with `reason` as `run.failure` (`docs/ANA-2.md:639`).
    ///
    /// The one shape both of the walk's hard failures use: stage 3's missing input, and any error
    /// escaping the region where a step is live. `false` means the compare-and-set found the step
    /// somewhere other than `running` — another process settled it — and the run is then **not**
    /// failed, because it is no longer this call's to end (plan D17).
    pub(super) async fn fail_hard(
        &self,
        run: &Run,
        step: &RunStep,
        reason: &str,
    ) -> Result<bool, EngineError> {
        let now = self.now();
        if !self
            .parts
            .store
            .transition_step(step.id, StepStatus::Running, StepStatus::Failed, now)
            .await?
        {
            return Ok(false);
        }
        self.end_run(run.id, RunStatus::Failed, Some(reason), now)
            .await?;
        // Plan D36's rule is "after every terminal `finish_run`", and this is the one both of the
        // walk's hard failures pass through — stage 3's missing input and any error escaping the
        // region where a step is live. Putting it here rather than at the two call sites is what
        // makes "every" true.
        self.cleanup_walk(run.id).await?;
        Ok(true)
    }
}
