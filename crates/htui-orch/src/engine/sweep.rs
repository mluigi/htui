//! Leases, the sweep, the close-out preview, landing and crash recovery.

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
    // -- the lease (ANA-2 §4.9, plan D86, D87, D107, D108) ---------------------------------------

    /// Plan D86/D107: `walk` raced against [`crate::recover::heartbeat`] in this task.
    ///
    /// `until` is tokio's monotonic instant the caller's lease take (`claim_run`, `take_lease` or
    /// the sweep's renewal) lapses by at the earliest: the instant it was sent plus the TTL (MOD-40
    /// plan D10, OQ-2; MOD-41 plan D3). The heartbeat's first fence is that `until` less one refresh (plan D143),
    /// not a lease the heartbeat assumes from its own start.
    ///
    /// On the walk's answer, the lease is released when the run rests anywhere but `running`
    /// (D87), and also when the re-read that decides it fails (D129: warned, and the walk's `Ok`
    /// stands). An `Err` writes nothing more, because the store may be what failed, except the
    /// best-effort release of the lease (D127, D139), so a run whose walk raised is adoptable by
    /// any process's sweep, this one's included. On
    /// [`crate::recover::Heartbeat::Abandoned`], and on [`crate::recover::Heartbeat::Expired`]
    /// (plan D122: refreshes kept failing until the lease was one interval from lapsing), the
    /// walk is dropped where it stands, **before** anything else. An expired run then enters
    /// [`DeadWalks`] (plan D140), so the next sweep gives its lease back. Then
    /// `Isolator::release` drops this process's guards for the run (D99), and the caller gets
    /// [`EngineError::LeaseLost`]. A walk's own `Err` that is the store's `Fenced` (MOD-40 plan
    /// D2: another process adopted the run before the heartbeat saw it) is an abandon too: the
    /// guards are released, no lease is given back, and the caller gets `LeaseLost`. Generic
    /// over the walk's output, so one wrapper serves every command's post-unpark tail
    /// (blueprint F-M).
    ///
    /// **A runtime with a time driver is required** (blueprint H-3): the heartbeat sleeps on
    /// `tokio::time::sleep`, so every engine entry that walks — [`Self::dispatch`],
    /// [`Self::claim`] and [`Self::resume`] — panics outside a Tokio runtime built with the time
    /// driver enabled. Every shipped harness is `#[tokio::test]`; milestone 6's caller must build
    /// its runtime with `enable_time` (or `enable_all`).
    pub(super) async fn walk_leased<T, F>(
        &self,
        run: RunId,
        until: tokio::time::Instant,
        walk: F,
    ) -> Result<T, EngineError>
    where
        F: Future<Output = Result<T, EngineError>>,
    {
        let out = match self.heartbeaten(run, until, walk).await? {
            Ok(out) => out,
            Err(err) => {
                // Plan D127/D139: nothing else is written, but the lease is given back,
                // best-effort, so any process's sweep adopts the run, this one's too. A
                // release that fails is warned and the lease lapses.
                self.release_lease(run).await;
                return Err(err);
            }
        };
        self.release_after_walk(run, self.run(run).await).await;
        Ok(out)
    }

    /// [`Self::walk_leased`]'s race of `walk` against the heartbeat, without its releases: the
    /// outer `Err` is [`EngineError::LeaseLost`], the heartbeat's or a fenced walk's, with the
    /// walk already dropped, [`DeadWalks`] and the guards handled as `walk_leased` documents; the
    /// inner `Result` is the walk's own answer, which the caller settles. `AcceptArtifact`'s
    /// window uses it directly (plan D86): its run is parked, so a walk's release on `Ok` would
    /// give back the lease its `AnswerGate(Approved)` tail is about to renew.
    pub(super) async fn heartbeaten<T, F>(
        &self,
        run: RunId,
        until: tokio::time::Instant,
        walk: F,
    ) -> Result<Result<T, EngineError>, EngineError>
    where
        F: Future<Output = Result<T, EngineError>>,
    {
        let times = self.lease_times();
        let (store, owner) = (self.parts.store, self.parts.owner);
        let beat = async move {
            let beat =
                recover::heartbeat(|ttl| store.refresh_lease(run, owner, ttl), until, times).await;
            // MOD-143 R1 F5: the walk's own `wait_the_run` releases the lease in `wait_run`, so a
            // refresh queued behind that write answers `false`. A run read `waiting` is that park,
            // not a taken lease: the beat goes quiet, and the walk that wrote it ends on its own
            // (`Left` below). A stranger's writes would still fence the walk there.
            if beat == Heartbeat::Abandoned
                && matches!(store.run(run).await, Ok(Some(row)) if row.status == RunStatus::Waiting)
            {
                std::future::pending::<()>().await;
            }
            beat
        };
        // Both boxed: `select` needs `Unpin`, and dropping `select`'s output does not drop a
        // stack-pinned walk (blueprint H-11). A boxed one goes when its box does.
        match futures::future::select(Box::pin(walk), Box::pin(beat)).await {
            // MOD-40 review: a walk the store fenced (`Fenced`, from its recorder or its settle)
            // wrote under a lease another process adopted before this heartbeat noticed. It is
            // the abandon below, reached by the walk rather than the beat: the guards go, and
            // the lease is a stranger's, so nothing gives it back.
            Either::Left((Err(err), beat)) if is_fenced(&err) => {
                drop(beat);
                self.release_guards(
                    run,
                    "releasing the run's guards after a fenced write failed",
                )
                .await;
                Err(EngineError::LeaseLost { run })
            }
            Either::Left((out, beat)) => {
                drop(beat);
                Ok(out)
            }
            // Plan D122: a heartbeat that fenced itself is treated exactly as a taken lease.
            Either::Right((beat @ (Heartbeat::Abandoned | Heartbeat::Expired), walk)) => {
                // Before anything else (plan D86): the walk must not write once the lease is gone.
                drop(walk);
                // Plan D140: an expired lease may still name this process, and the store that
                // failed the refreshes would fail a release too, so the sweep gives it back. An
                // abandoned lease is a stranger's and is never ours to release.
                if beat == Heartbeat::Expired {
                    self.parts.dead_walks.insert(run);
                }
                if let Err(err) = self.place_held(run).await.trees.release(run).await {
                    tracing::warn!(%run, %err, "releasing the run's guards after an abandon failed");
                }
                Err(EngineError::LeaseLost { run })
            }
        }
    }

    /// Plan D87/D129: after a walk's `Ok`, `reread` (the run as read once the walk returned)
    /// decides the release: a run still `running` keeps its lease, any other status gives it back.
    /// The re-read only decides that, so its failure is warned and the release is tried anyway;
    /// the walk's answer stands either way.
    ///
    /// MOD-70 review M-3, R2 P-1: a run the walk gives back (settled terminal, or parked at a
    /// gate) has its follow-up windows closed first, under the lease still held
    /// ([`Self::close_finished_follow_ups`]). A failed re-read closes nothing: the run's status
    /// is unknown, and nothing else is written.
    pub(super) async fn release_after_walk(&self, run: RunId, reread: Result<Run, EngineError>) {
        match reread {
            Ok(row) if row.status == RunStatus::Running => {}
            // MOD-143 S12: `wait_the_run` closed the follow-ups under the lease, and the store's
            // `wait_run` released it in its own statement: nothing is owed, and a release here
            // would only warn.
            Ok(row) if row.status == RunStatus::Waiting => {}
            Ok(_) => {
                self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
                    .await;
                self.release_lease(run).await;
            }
            Err(err) => {
                tracing::warn!(%run, %err, "re-reading the run after its walk failed");
                self.release_lease(run).await;
            }
        }
    }

    /// MOD-70 review M-3, R2 P-1: every follow-up window of `run` closes and every follow-up
    /// still pending on it is refused with `reason`, its text nulled. Called where this process
    /// gives the run back with no session live on it (it settled the run terminal, cancelled it,
    /// or its walk parked it at a gate) and still holds its lease, before releasing it: a
    /// follow-up whose window close gave up (D6 step 8, R-3) would otherwise keep its text, for
    /// ever on a finished run (no lease is re-taken on it, D9, and `relay_view` lists no terminal
    /// run) and for as long as a parked run waits (its next take runs D9 only for `DeadWalks`).
    /// The store fences it on this owner's lease, and it is idempotent.
    ///
    /// Best-effort: a failure is a `warn`, and the rows stay as they were. Boxed: it is awaited on
    /// the walk's path (the 2 MiB stack).
    pub(super) async fn close_finished_follow_ups(&self, run: RunId, reason: &str) {
        let closed = Box::pin(self.parts.store.close_dropped_follow_ups(
            run,
            self.parts.owner,
            reason,
        ))
        .await;
        if let Err(err) = closed {
            tracing::warn!(%run, %err, "closing the follow-up windows of a run given back failed; what they hold stays pending");
        }
    }

    /// Plan D87/D108: `take_lease(run, box, owner, ttl)`, after a command's pure guard and before
    /// its first write.
    /// Answers tokio's monotonic instant its lease lapses by at the earliest (the send instant
    /// plus the TTL), which the command's [`Self::walk_leased`] fences from (plan D143; MOD-41
    /// plan D3).
    ///
    /// Plan D130: a zero-row answer re-reads the run to say why. Not `running` or
    /// `awaiting_approval` → [`EngineError::RunStatus`] naming the status; a run on this box →
    /// [`EngineError::LeaseHeld`] (the store's only remaining refusal is a live foreign lease;
    /// never this process's, which the take would have renewed); a run on another box →
    /// [`EngineError::RunStatus`] saying so, whatever its lease (MOD-40 blueprint B26).
    pub(super) async fn take_lease(&self, run: RunId) -> Result<tokio::time::Instant, EngineError> {
        if let Some(until) = self.renew_lease(run).await? {
            return Ok(until);
        }
        let row = self.run(run).await?;
        if !matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval) {
            return Err(EngineError::RunStatus {
                run,
                status: row.status,
                expected: "running | awaiting_approval",
            });
        }
        // MOD-40 blueprint B26: no clock is read. A take on a `running` or parked run is refused
        // for one of two reasons only: the run executes on another box, or another owner's lease
        // had not lapsed by the store's clock. The expiry is the store's, and comparing it with
        // this process's clock would reintroduce the skew D10 removed.
        if row.executing_box_id == Some(self.parts.box_id) {
            return Err(EngineError::LeaseHeld { run });
        }
        Err(EngineError::RunStatus {
            run,
            status: row.status,
            expected: "running | awaiting_approval, executing on this box",
        })
    }

    /// The store's `take_lease(run, box, owner, ttl)` and its bare answer: tokio's monotonic
    /// instant the lease lapses by at the earliest, `sent + ttl` with `sent` read before the take
    /// (plan D143; MOD-41 plan D3), `None` for "not takeable here", which [`Self::take_lease`] words and the sweep skips (plan
    /// D126).
    ///
    /// Plan D140: a run taken here is about to be walked, so it leaves [`DeadWalks`]. The sweep
    /// must not give back the lease of a live walk.
    ///
    /// MOD-4 plan D210 (review H1): a run that leaves the set here has its guards released
    /// first, best-effort (a `warn`), since no later pre-pass will. Every caller holds the run's
    /// lock (a command, MOD-4 plan D157) or the sweep's fence (plan D189), so no walk of the run is
    /// live in this process and the guards are a dead walk's.
    pub(super) async fn renew_lease(
        &self,
        run: RunId,
    ) -> Result<Option<tokio::time::Instant>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        let taken = self
            .parts
            .store
            .take_lease(run, self.parts.box_id, self.parts.owner, ttl)
            .await?;
        if taken && self.parts.dead_walks.remove(run) {
            self.release_guards(run, "releasing a dead walk's guards at a lease take failed")
                .await;
            // MOD-42 L-1: the dead walk's parked requests, under the lease just taken.
            self.stale_dropped_requests_of(run).await;
        }
        Ok(taken.then(|| self.lease_until(sent)))
    }

    /// `Isolator::release(run)`, best-effort: a failure is a `warn` saying `what`, and nothing
    /// raises (MOD-4 plan D188, D210).
    pub(super) async fn release_guards(&self, run: RunId, what: &'static str) {
        if let Err(err) = self.place_held(run).await.trees.release(run).await {
            tracing::warn!(%run, %err, "{what}");
        }
    }

    /// Plan D149 (R-34): a command's window between its lease take and its
    /// [`Self::walk_leased`], run so that any `Err` it answers gives the lease back, once
    /// (best-effort, as [`Self::release_lease`]). A failed release enters [`DeadWalks`] (plan
    /// D140). Either way this process's next sweep may adopt the run, which plan D88 would
    /// otherwise keep it off while its lease names this process. Plan D133's `StaleWrite` on a
    /// command's first compare-and-set is one such `Err`.
    ///
    /// Two commands on one run in one process share the owner, so one's window error could release
    /// the other's live lease (R-27); `run_worker`'s per-run lock keeps two commands of one
    /// process off one run at once (MOD-4 plan D157).
    pub(super) async fn leased_window<T>(
        &self,
        run: RunId,
        window: impl Future<Output = Result<T, EngineError>>,
    ) -> Result<T, EngineError> {
        let out = window.await;
        if out.is_err() {
            self.release_lease(run).await;
        }
        out
    }

    /// The `until` a lease taken at this instant runs to: what a test hands
    /// [`Self::walk_leased`] as the lease its caller has just written.
    #[cfg(test)]
    pub(super) fn fresh_until(&self) -> tokio::time::Instant {
        self.lease_until(tokio::time::Instant::now())
    }

    /// MOD-4 plan D188 (blueprint F-D): a walk the worker dropped mid-flight — a preempting
    /// `CancelRun` or `PromoteStep`, or a token cancelled while it walked — ran neither of
    /// `walk_leased`'s release arms. This is what they would have done: the run's
    /// `shared_serialized` guards dropped through `Isolator::release`, then the lease given back.
    ///
    /// Best-effort, and it never raises: a failed guard release is a `warn`, and a failed lease
    /// release puts the run in [`DeadWalks`] as every lease release of the engine does.
    pub async fn abandoned(&self, run: RunId) {
        if let Err(err) = self.place_held(run).await.trees.release(run).await {
            tracing::warn!(%run, %err, "releasing an abandoned walk's guards failed");
        }
        // MOD-42 L-1: only while the lease is provably this owner's, since `relay_view` lists the
        // rows of whoever holds it; a refresh that answers `false` leaves a stranger's rows alone.
        match self
            .parts
            .store
            .refresh_lease(run, self.parts.owner, self.lease_times().ttl)
            .await
        {
            Ok(true) => self.stale_dropped_requests_of(run).await,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%run, %err, "checking an abandoned walk's lease before staling its relay rows failed");
            }
        }
        self.release_lease(run).await;
    }

    /// MOD-42 L-1 (extends plan D5): every `pending` relay row of `run` that this owner's lease
    /// shows goes `stale`. Called only where this process holds the run's lease and no walk of the
    /// run is live here — a lease just taken under the run's lock or the sweep's fence, or an
    /// abandoned walk's before its release — so every such row is a dropped session's: its walk
    /// was hard-dropped while parked (a panic, a preempt past its grace) and nothing will ever
    /// apply an answer to it. The owner is fixed per process, so without this the row would be
    /// listed and answerable again the moment this process holds the lease once more. D5's
    /// `open_permission` staling only reaches it if a new session parks on the same step, and
    /// recovery opens none.
    ///
    /// MOD-70 D9: the dropped walk's follow-up windows close first, under the same lease, and
    /// every follow-up still pending on the run is refused with
    /// [`FOLLOW_UP_SESSION_ENDED`]: no session will ever send it (OQ-5). The sweep can reach
    /// this twice for one run (its `renew_lease`, then its recovery); the close is idempotent.
    ///
    /// Best-effort: a failure is a `warn`, and the row stays the ghost it was.
    pub(super) async fn stale_dropped_requests(&self, run: RunId, item: ItemId) {
        // MOD-70 D9: the dropped walk's follow-up windows close first, under the same lease: a
        // follow-up queued for a session nobody drives is refused, not stranded (OQ-5).
        if let Err(err) = self
            .parts
            .store
            .close_dropped_follow_ups(run, self.parts.owner, FOLLOW_UP_SESSION_ENDED)
            .await
        {
            tracing::warn!(%run, %err, "closing a dropped walk's follow-up windows failed; a cancel or the next re-take refuses what they hold");
        }
        let view = match self.parts.store.relay_view(item).await {
            Ok(view) => view,
            Err(err) => {
                tracing::warn!(%run, %err, "reading a dropped walk's relay rows failed; they stay pending");
                return;
            }
        };
        let mut sessions: Vec<RelaySessionId> = Vec::new();
        for row in view.permissions {
            if row.run_id == run && !sessions.contains(&row.session) {
                sessions.push(row.session);
            }
        }
        for session in sessions {
            if let Err(err) = self
                .parts
                .store
                .settle_permissions(session, htui_core::model::PermissionStatus::Stale)
                .await
            {
                tracing::warn!(%run, %err, "staling a dropped session's relay rows failed");
            }
        }
    }

    /// [`Self::stale_dropped_requests`] for a run known only by its id: its item is read first.
    pub(super) async fn stale_dropped_requests_of(&self, run: RunId) {
        match self.run(run).await {
            Ok(Run {
                item_id: Some(item),
                ..
            }) => self.stale_dropped_requests(run, item).await,
            // A chat run never parks a walk's request (MOD-2).
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%run, %err, "reading a dropped walk's run before staling its relay rows failed");
            }
        }
    }

    /// MOD-41 plan D12: the command's window is written; the lease goes back, and the answer is
    /// the run's rest as read now (the box's worker adopts it at its next poll). A release that
    /// fails puts the run in [`DeadWalks`], and the worker adopts it once the lease lapses.
    pub(super) async fn hand_back(&self, run: RunId) -> Result<Rest, EngineError> {
        self.release_lease(run).await;
        self.resting(&self.run(run).await?).await
    }

    /// MOD-41 plan D12's `u` on a worker box: the lease, then only `walk_resumed_from`'s unpark
    /// (MOD-4 plan D180's compare-and-set), then the lease back. The adopter's `resume` runs
    /// `resume_window` once; running it here too would resolve the live graph twice (plan D12).
    pub(super) async fn hand_back_resume(&self, run: RunId) -> Result<Rest, EngineError> {
        self.take_lease(run).await?;
        self.leased_window(run, async {
            let row = self.run(run).await?;
            if row.status == RunStatus::AwaitingApproval {
                let snapshot = Self::snapshot_of(&row)?;
                let steps = self.parts.store.run_steps(run).await?;
                // MOD-138 M3 A6: every cursor of `ready`, not the first alone.
                if run_resumable(&snapshot, &steps) && !self.unpark(&row, self.now()).await? {
                    return Err(stale_run(
                        run,
                        RunStatus::AwaitingApproval,
                        RunStatus::Running,
                    ));
                }
            }
            Ok(())
        })
        .await?;
        self.hand_back(run).await
    }

    /// Plan D87/D139: the store's `release_lease(run, owner)`. The lease reads as expired at once,
    /// by the store's clock, and has no owner, so every process's sweep may adopt the run, this
    /// one's included (plan D88 skips only a row this process still owns). A heartbeat refresh
    /// that hung and commits after the release matches no row, so it cannot take the lease back.
    /// A zero-row answer is ignored and an error is warned; neither is raised.
    ///
    /// Plan D140: a release that fails puts the run in [`DeadWalks`], and the next
    /// [`Self::sweep`] tries again. Any answer from the store takes the run out. Plan D151:
    /// `NotFound { entity: "run" }` is such an answer: the row is gone, so no lease is left to
    /// give back, and the run leaves the set with a `warn`.
    pub(super) async fn release_lease(&self, run: RunId) {
        match self.parts.store.release_lease(run, self.parts.owner).await {
            // `false`: the lease is no longer ours, so there is nothing of ours to give back.
            Ok(_) => {
                self.parts.dead_walks.remove(run);
            }
            Err(err @ StoreError::NotFound { entity: "run", .. }) => {
                tracing::warn!(%run, %err, "releasing the lease found no run; nothing to give back");
                self.parts.dead_walks.remove(run);
            }
            Err(err) => {
                tracing::warn!(%run, %err, "releasing the lease failed; the next sweep retries it");
                self.parts.dead_walks.insert(run);
            }
        }
    }

    // -- the recovery sweep (ANA-2 §4.9, plan D89-D98, blueprint A-3, A-4, A-7) -----------------

    /// ANA-2 §4.9 `:1284-1307`, plan D98: adopt every `running` run on this box whose lease
    /// expired (never one this process still owns, D88; a released lease has no owner, D139),
    /// adjudicate each one's rows, and **walk nothing**:
    /// the caller walks each [`Next::Walk`] run through [`Self::resume`].
    ///
    /// Runs are recovered one at a time in `queued_at` order, each inside the leased walk
    /// (blueprint A-7), so another orchestrator taking the lease mid-recovery abandons it like any
    /// walk: that run is [`Next::Error`] with the `LeaseLost` text and a `warn`, and nothing else
    /// (plan D128). A recovery that finds a row moved by another writer is the same for the note
    /// (plan D145): [`Next::Error`] with the `StaleWrite` text and a `warn`, and no `item_note`.
    /// Unlike D128 its lease is still given back, once, by `walk_leased`'s `Err` arm (plan D127,
    /// D139): the release is owner-guarded, so it clears only a lease this process still holds.
    /// Each run's lease is taken again just before its recovery (plan D126), because the adoption
    /// leased them all at once; a run whose lease another process took meanwhile is skipped and
    /// absent from the answer. A run left parked or finished has its lease released.
    /// Any other failure of one run does not stop the sweep (blueprint A-4): it is
    /// [`Next::Error`], a `warn`, an `item_note` and a released lease, and the next run is
    /// recovered.
    ///
    /// Plan D140: before adopting, the sweep gives back the lease of every run in [`DeadWalks`].
    /// Those runs' walks died in this process, and the release clears the owner, so
    /// `adopt_runs` sees them as free. A release that fails again leaves the run in the set.
    /// MOD-4 plan D210: each such run's `shared_serialized` guards are released first
    /// (`Isolator::release`, best-effort), as plan D188's [`Self::abandoned`] does.
    ///
    /// The heartbeat sleeps on `tokio::time`, so the caller needs a Tokio runtime with the time
    /// driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// Only `adopt_runs`' own store error: nothing was adopted then.
    pub async fn sweep(&self) -> Result<Vec<Adopted>, EngineError> {
        self.sweep_fenced(&NoFence).await
    }

    /// [`Self::sweep`] under a [`RunFence`] (MOD-4 plan D189, blueprint F-E): the dead-walk
    /// pre-pass releases no guard and gives back no lease of a run the fence holds (plan D210), and an adopted run the fence holds
    /// is skipped with a `debug!` — the adopted lease is this owner's, and the holder's own
    /// `take_lease` renews it. The skipped run also enters [`DeadWalks`], so a holder that never
    /// takes the lease does not strand the run under it: the next sweep whose fence is free gives
    /// it back and adopts the run. Every other run is recovered as [`Self::sweep`] does, with its
    /// fence held through the recovery.
    ///
    /// # Errors
    /// As [`Self::sweep`].
    pub async fn sweep_fenced<F: RunFence>(&self, fence: &F) -> Result<Vec<Adopted>, EngineError> {
        for run in self.parts.dead_walks.runs() {
            // Plan D189: a run a live command of this process holds keeps its lease; it is that
            // command's.
            let Some(_held) = fence.hold(run) else {
                tracing::debug!(%run, "the sweep leaves a held dead walk's lease alone");
                continue;
            };
            // MOD-4 plan D210 (review H1): the dead walk's guards first, as plan D188's
            // `abandoned` does. Under the fence no walk of the run is live here, so any guard
            // still held for it is stale; once the lease is given back another box's sweep may
            // take the run, and this is the last place of this process that can free them.
            self.release_guards(run, "releasing a dead walk's guards in the sweep failed")
                .await;
            self.release_lease(run).await;
        }
        let times = self.lease_times();
        let adopted = self
            .parts
            .store
            .adopt_runs(self.parts.box_id, self.parts.owner, times.ttl)
            .await?;
        let mut swept = Vec::with_capacity(adopted.len());
        for run in adopted {
            // Plan D189: a run a command of this process holds is that command's to walk. The
            // lease the adoption took is this owner's, and the holder's own `take_lease` renews it.
            // A holder may never take it, though: a command its guard refuses, or a walk past its
            // release. Plan D88 would then keep every later sweep of this process off the lapsed
            // lease, so the run joins the dead walks: the next pre-pass gives the lease back once
            // the fence is free, and a holder that took it meanwhile left the set in
            // `renew_lease`.
            let Some(_held) = fence.hold(run.id) else {
                tracing::debug!(run = %run.id, "the sweep skips an adopted run a command holds");
                self.parts.dead_walks.insert(run.id);
                continue;
            };
            // Plan D126: `adopt_runs` leased every run at once, and only the one being recovered
            // is heartbeaten, so a later run's lease may have lapsed and been taken meanwhile.
            // Renew it first; a run that is no longer ours is skipped, with nothing written.
            let until = match self.renew_lease(run.id).await {
                Ok(Some(until)) => until,
                Ok(None) => {
                    tracing::warn!(run = %run.id, "the sweep's lease was taken before recovery; skipped");
                    continue;
                }
                Err(err) => {
                    swept.push(Adopted {
                        run: run.id,
                        next: self.unrecovered(&run, &err).await,
                    });
                    continue;
                }
            };
            // A cancel pending on a run the adoption just took: `cancels_first` (D3) read the
            // pending rows before this lease lapsed, so it never saw it, and recovering the run
            // would retry its interrupted step (a new attempt) for a cancel to end a tick later.
            // The cancel is applied here, under the lease just renewed, and its row resolved: the
            // run ends `cancelled` with nothing retried.
            match self.pending_cancel(run.id, fence).await {
                Ok(Some(command)) => {
                    let next = match self.cancel_leased(&run).await {
                        Ok(CommandOutcome::Cancelled { rest }) => {
                            self.resolve_cancel(run.id, command).await;
                            Next::Finished(rest)
                        }
                        // `cancel_leased` answers `Cancelled` alone.
                        Ok(other) => {
                            tracing::warn!(run = %run.id, ?other, "a sweep's cancel answered another outcome");
                            self.release_lease(run.id).await;
                            Next::Error(format!("the sweep's cancel answered {other:?}"))
                        }
                        Err(err) => self.unrecovered(&run, &err).await,
                    };
                    swept.push(Adopted { run: run.id, next });
                    continue;
                }
                Ok(None) => {}
                Err(err) => {
                    swept.push(Adopted {
                        run: run.id,
                        next: self.unrecovered(&run, &err).await,
                    });
                    continue;
                }
            }
            // MOD-42 L-1: the fence holds the run, so no session of this process is live on it,
            // and the lease just renewed is this owner's: any request it lists is a dropped
            // walk's (a dead walk the pre-pass released, re-adopted under the same owner).
            if let Some(item) = run.item_id {
                self.stale_dropped_requests(run.id, item).await;
            }
            // Blueprint A-7: under the heartbeat, so a stranger taking the lease mid-recovery
            // abandons it like any walk. `walk_leased` releases the lease of a run it leaves
            // anywhere but `running`, which is every `Parked` and `Finished`.
            let next = match self
                .walk_leased(run.id, until, self.recover_run(&run))
                .await
            {
                Ok(next) => next,
                // Plan D128: the lease is gone, so nothing more is this process's to write — no
                // note and no release; the warn is all.
                Err(err @ EngineError::LeaseLost { .. }) => {
                    tracing::warn!(run = %run.id, %err, "the sweep lost an adopted run's lease");
                    Next::Error(err.to_string())
                }
                // Plan D145: another writer moved a row the recovery read, so the run is being
                // written by someone else. As D128, no note; `walk_leased` already gave the lease
                // back (D139), so nothing is released twice. The warn is all.
                Err(err @ EngineError::StaleWrite { .. }) => {
                    tracing::warn!(run = %run.id, %err, "the sweep's recovery found a row moved");
                    Next::Error(err.to_string())
                }
                Err(err) => self.unrecovered(&run, &err).await,
            };
            swept.push(Adopted { run: run.id, next });
        }
        Ok(swept)
    }

    /// The pending cancel of `run` this process may apply, read after the adoption took its lease
    /// (`pending_commands` lists a run whose lease is this owner's).
    ///
    /// None while a chat the fence names is live on a step of the run (B-10): that cancel stays
    /// pending, as the poll and `cancels_first` leave it.
    async fn pending_cancel<F: RunFence>(
        &self,
        run: RunId,
        fence: &F,
    ) -> Result<Option<htui_core::model::RunCommandId>, EngineError> {
        let pending = self
            .parts
            .store
            .pending_commands(self.parts.owner, self.parts.box_id)
            .await?;
        let Some(row) = pending.into_iter().find(|row| row.run_id == run) else {
            return Ok(None);
        };
        let steps = self.parts.store.run_steps(run).await?;
        Ok((!fence.chat_live(&steps)).then_some(row.id))
    }

    /// Resolves the cancel row `pending_cancel` found, once the run is cancelled. A row already
    /// resolved elsewhere (the poll's own application) is no error; a failed write is warned and
    /// the row stays pending for the poll, whose cancel then reads the run `cancelled`.
    async fn resolve_cancel(&self, run: RunId, command: htui_core::model::RunCommandId) {
        match self
            .parts
            .store
            .resolve_command(command, htui_core::model::RunCommandStatus::Applied, None)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(%run, %command, "the sweep's cancel row was resolved elsewhere")
            }
            Err(err) => {
                tracing::warn!(%run, %command, %err, "the sweep's cancel row was not resolved")
            }
        }
    }

    /// MOD-4 plan D161: which of `Unblock`'s four cases `item` is in, read-only — the item, then
    /// every run of it (MOD-144, PD9: a finished one names the item's state in a refusal), each
    /// live one with whether it is [`resumable`] (over its cursor and its steps, MOD-37 R-31) and
    /// each finished one `false`, and the latest graph run when it is `done` and holds a `refused`
    /// integration record (MOD-133 M2 E6), handed to [`crate::command::unblock_enabled`].
    ///
    /// # Errors
    /// [`EngineError::NotBlocked`], and the store's and the snapshot's own.
    ///
    /// [`resumable`]: crate::status::resumable
    pub async fn unblock_case(&self, item: ItemId) -> Result<UnblockCase, EngineError> {
        let row = self.item(item).await?;
        let mut runs = Vec::new();
        for summary in self.parts.store.runs(item).await? {
            let run = self.run(summary.id).await?;
            let resumable = if run.status.is_active() {
                let snapshot = Self::snapshot_of(&run)?;
                let steps = self.parts.store.run_steps(run.id).await?;
                // MOD-138 M3 A6: every cursor of `ready`, as the Runs pane reads it.
                run_resumable(&snapshot, &steps)
            } else {
                false
            };
            runs.push((run, resumable));
        }
        let refused = self.refused_landing(&runs).await?;
        crate::command::unblock_enabled(&row, &runs, refused)
    }

    /// MOD-133 M2 E6: the latest graph run of `runs` when it is `done` and holds a `refused`
    /// integration record; `None` otherwise (and without a read when it is not `done`: records
    /// are written by `finish_run(Done)` only).
    pub(super) async fn refused_landing(
        &self,
        runs: &[(Run, bool)],
    ) -> Result<Option<RunId>, EngineError> {
        let Some(latest) = htui_core::model::latest_graph_run(runs.iter().map(|(run, _)| run))
            .filter(|run| run.status == RunStatus::Done)
        else {
            return Ok(None);
        };
        let records = self.parts.store.integrations(latest.id).await?;
        Ok(records
            .iter()
            .any(|record| record.state == htui_core::model::IntegrationState::Refused)
            .then_some(latest.id))
    }

    /// MOD-4 plan D167's first confirmation, read-only: [`crate::command::close_out_enabled`],
    /// then [`closeout::preview`] over exactly the rows `CloseOut` would write the summary from,
    /// the item's standing `duplicates` and `supersedes` links read from its one-hop link graph
    /// (MOD-150 M2 D7), and its close-out checklist (MOD-135 M2 D1), whose landed-aware proposal
    /// the Runs pane's picker starts on (MOD-38 plan D6, MOD-39 plan P13). The guard decides
    /// refusals only: its resolution is not read. MOD-135 M3 D1: the item's pending follow-up
    /// drafts ride along, read after the checklist through `DraftStore::run_drafts` and, for a
    /// coordinator's, `DraftStore::follow_ups_for`. MOD-136 M2 S5: the pending citation proposals
    /// of the item's suspect citations ride along too, read through
    /// `DraftStore::item_citation_proposals`, the newest per `(requirement, kind)`.
    ///
    /// # Errors
    /// [`EngineError::RunStatus`] or [`EngineError::NotClosable`], and the store's own.
    pub async fn close_out_preview(&self, item: ItemId) -> Result<closeout::Preview, EngineError> {
        let reads = self.close_out_reads(item).await?;
        crate::command::close_out_enabled(&reads.item, &reads.runs)?;
        let heads = self.parts.store.documents(item).await?;
        let links = self.parts.store.links(item, 1).await?;
        let checklist = self.parts.store.close_out_checklist(item).await?;
        let follow_ups = self.follow_ups(&reads).await?;
        let pending_requests =
            htui_core::store::DraftStore::item_pending_status_requests(self.parts.store, item)
                .await?;
        // ANA-36 rule 15: the new reads are boxed, so the one production caller and the tests
        // that poll this on the test thread's stack grow no deeper.
        let proposals = Box::pin(htui_core::store::DraftStore::item_citation_proposals(
            self.parts.store,
            item,
        ))
        .await?;
        let citation_proposals = closeout::proposed_citations(&checklist.suspect, &proposals);
        let mut preview = closeout::Preview {
            follow_ups,
            citation_proposals,
            ..closeout::preview(
                &reads.item,
                checklist,
                &reads.summaries,
                &reads.commits,
                &reads.folders,
                &heads,
                &links,
            )
        };
        // MOD-154 D6: newest pending `closed` request rides along and overrides `resolution` only
        // when `checklist.closable` allows it (never bypassing close-out law).
        if let Some(req) = pending_requests
            .into_iter()
            .rfind(|req| req.requested_status == Status::Closed)
        {
            if let Some(res) = req.resolution
                && preview.checklist.closable.contains(&res)
            {
                preview.resolution = res;
            }
            let step_label = req
                .step_id
                .and_then(|sid| closeout::step_label(&reads.summaries, sid));
            preview.status_request = Some(closeout::ProposedStatus {
                id: req.id,
                resolution: req.resolution,
                reason: req.reason,
                step_label,
            });
        }
        Ok(preview)
    }

    /// MOD-135 M3 D1: the item's pending follow-up drafts, by number: every run's
    /// [`DraftStore::run_drafts`](htui_core::store::DraftStore::run_drafts) (never a `ReadStore`
    /// read, MOD-112 D8) and, MOD-136 M2 S5, the ones a coordinator's turn proposed for the item
    /// ([`DraftStore::follow_ups_for`](htui_core::store::DraftStore::follow_ups_for)), kept
    /// `pending` and listed once by id, each with its target project's slug (the project id's
    /// text when the project is gone) and its kind's prefix (`None` once the kind is deleted).
    /// The project and its kinds are read once per distinct target project.
    pub(super) async fn follow_ups(
        &self,
        reads: &CloseOutReads,
    ) -> Result<Vec<closeout::FollowUp>, EngineError> {
        let mut drafts = Vec::new();
        for run in &reads.summaries {
            drafts.extend(
                htui_core::store::DraftStore::run_drafts(self.parts.store, run.id)
                    .await?
                    .into_iter()
                    .filter(|draft| draft.status == htui_core::model::DraftStatus::Pending),
            );
        }
        drafts.extend(
            Box::pin(htui_core::store::DraftStore::follow_ups_for(
                self.parts.store,
                reads.item.id,
            ))
            .await?
            .into_iter()
            .filter(|draft| draft.status == htui_core::model::DraftStatus::Pending),
        );
        drafts.sort_by_key(|draft| draft.number);
        drafts.dedup_by_key(|draft| draft.id);
        let mut targets: BTreeMap<ProjectId, (String, BTreeMap<ItemKindId, String>)> =
            BTreeMap::new();
        for draft in &drafts {
            if targets.contains_key(&draft.project_id) {
                continue;
            }
            let slug = self
                .parts
                .store
                .project(draft.project_id)
                .await?
                .map_or_else(|| draft.project_id.to_string(), |project| project.slug);
            let kinds = self
                .parts
                .store
                .item_kinds(draft.project_id)
                .await?
                .into_iter()
                .map(|kind| (kind.id, kind.prefix))
                .collect();
            targets.insert(draft.project_id, (slug, kinds));
        }
        Ok(drafts
            .into_iter()
            .map(|draft| {
                let (slug, kinds) = &targets[&draft.project_id];
                closeout::FollowUp {
                    target_slug: slug.clone(),
                    kind_prefix: draft.kind_id.and_then(|kind| kinds.get(&kind).cloned()),
                    draft,
                }
            })
            .collect())
    }

    /// Close-out's reads, shared by the preview and the command so both count the same rows: the
    /// item, its runs as summaries and as rows, and every step's commit rows.
    pub(super) async fn close_out_reads(&self, item: ItemId) -> Result<CloseOutReads, EngineError> {
        let row = self.item(item).await?;
        let summaries = self.parts.store.runs(item).await?;
        let repos = self.parts.store.repos_with_archived(row.project_id).await?;
        let is_folder = |repo: RepoId| {
            repos
                .iter()
                .any(|row| row.id == repo && row.vcs == htui_core::model::Vcs::Folder)
        };
        let any_folder = repos
            .iter()
            .any(|repo| repo.vcs == htui_core::model::Vcs::Folder);
        let mut runs = Vec::with_capacity(summaries.len());
        let mut commits = Vec::new();
        let mut folders = Vec::new();
        for summary in &summaries {
            runs.push(self.run(summary.id).await?);
            for step in &summary.steps {
                commits.push((step.id, self.parts.store.step_commits(step.id).await?));
                // MOD-145 P17: only a project with a folder pays for the tree reads.
                if any_folder {
                    let trees: Vec<RunStepTree> = self
                        .parts
                        .store
                        .step_trees(step.id)
                        .await?
                        .into_iter()
                        .filter(|tree| is_folder(tree.repo_id))
                        .collect();
                    if !trees.is_empty() {
                        folders.push((step.id, trees));
                    }
                }
            }
        }
        Ok(CloseOutReads {
            item: row,
            summaries,
            runs,
            commits,
            folders,
            repos,
        })
    }

    // -- MOD-133 D9: landing -------------------------------------------------------------------

    /// MOD-133 D9: the land pass. Takes every `pending` integration record of a run this box
    /// executed (only `run`'s, when given) under this engine's owner and the lease TTL
    /// ([`WorkerStore::take_integrations`](htui_core::store::WorkerStore::take_integrations)),
    /// then lands them ([`Self::land_taken`]). Called by the walk right after a run ends `done`,
    /// for that run; the worker's sweep lands the whole box. A `refused` record is never taken:
    /// it waits for a human, whose `Unblock` puts it back to `pending` (MOD-133 M2 E6).
    ///
    /// # Errors
    /// The store's own; an isolator's failure leaves its record `pending` and is logged.
    pub async fn land(&self, run: Option<RunId>) -> Result<usize, EngineError> {
        let records = self
            .parts
            .store
            .take_integrations(
                self.parts.box_id,
                self.parts.owner,
                self.lease_times().ttl,
                run,
            )
            .await?;
        if records.is_empty() {
            return Ok(0);
        }
        Box::pin(self.land_taken(records)).await
    }

    /// MOD-133 D9: lands records already taken under this engine's owner, one at a time. Per
    /// record: the run's steps and commit rows are read, its landed commits in the record's repo
    /// computed ([`land::landed_commits`]), [`Isolator::land`] called, and the answer settled
    /// under this owner. When the settle wrote (`true`), the item is noted:
    /// ``integration landed: repo `<repo>` <target> at <short hash>``, or
    /// ``integration refused for repo `<repo>` (<mode> to <target>): <reason>; the run's work has
    /// not landed``. An `Err` from the isolator leaves the record `pending` (its lease lapses and
    /// the next sweep retries it), is logged, and the loop goes on; F2 M1: the pass's later
    /// records for the same remote are skipped (they stay `pending`, and this owner takes them
    /// again next pass), so a remote that does not answer costs one verb budget a pass, not one
    /// per record. MOD-133 M3 D5: a `pull_request` record whose run's snapshot names no run
    /// branch is never landed on its target: it is settled refused (`real::no_run_branch`)
    /// without asking the isolator. Answers how many records were settled.
    ///
    /// # Errors
    /// The store's own.
    pub async fn land_taken(&self, records: Vec<Integration>) -> Result<usize, EngineError> {
        let mut settled = 0;
        let mut read: Option<LandReads> = None;
        let mut repos: BTreeMap<ProjectId, Vec<Repo>> = BTreeMap::new();
        let mut unreachable: BTreeSet<String> = BTreeSet::new();
        for record in records {
            if unreachable.contains(&record.remote) {
                tracing::debug!(run = %record.run_id, repo = %record.repo_id, "the record's remote failed earlier in this pass; it stays pending");
                continue;
            }
            if !matches!(&read, Some(reads) if reads.run == record.run_id) {
                read = Some(self.land_reads(record.run_id).await?);
            }
            let Some(reads) = read.as_ref() else {
                continue;
            };
            let run_branch = reads.run_branches.get(&record.repo_id).cloned();
            let unbranched =
                record.mode == htui_core::model::IntegrateMode::PullRequest && run_branch.is_none();
            // MOD-132 M2 P9 step 6: a driven run lands what its collect brought home, the collect
            // row's tip alone (R1 F1: its walk worked on this box's checkout under decision B,
            // so the walk's commits are never on the collected branch); for a `push` record, the
            // local branch collect moved is where the tip is read from. A local run lands its
            // walk's commits.
            let collected = reads.collected.get(&record.repo_id);
            let commits = if reads.driven {
                collected
                    .and_then(|repo| repo.tip.clone())
                    .into_iter()
                    .collect()
            } else {
                land::landed_commits(&reads.steps, &reads.commits, record.repo_id)
            };
            let source_branch = collected
                .filter(|_| run_branch.is_none())
                .map(|repo| repo.branch.clone());
            let request = LandRequest {
                repo: record.repo_id,
                remote: record.remote.clone(),
                target_branch: record.target_branch.clone(),
                commits,
                run_branch,
                source_branch,
            };
            let outcome = if unbranched {
                // MOD-133 M3 D5: never M1's push of the target branch for a pull request; the
                // record is refused, so it waits for a human in Unblock rather than silently.
                tracing::warn!(run = %record.run_id, repo = %record.repo_id, "the run's snapshot names no run branch for this pull_request record; it is refused");
                LandOutcome::Refused {
                    reason: crate::isolate::real::no_run_branch("(none in the run's snapshot)"),
                }
            } else {
                match self.parts.isolator.land(&request).await {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        tracing::warn!(run = %record.run_id, repo = %record.repo_id, %err, "landing failed; the integration record, and this pass's later ones for the same remote, stay pending for the next sweep");
                        unreachable.insert(record.remote.clone());
                        continue;
                    }
                }
            };
            if !self
                .parts
                .store
                .settle_integration(record.run_id, record.repo_id, self.parts.owner, &outcome)
                .await?
            {
                tracing::warn!(run = %record.run_id, repo = %record.repo_id, "the integration record is no longer this owner's to settle; nothing is noted");
                continue;
            }
            settled += 1;
            let Some(item) = reads.item else {
                continue;
            };
            if let std::collections::btree_map::Entry::Vacant(slot) = repos.entry(record.project_id)
            {
                // C73: an archived repo still prints its name.
                slot.insert(
                    self.parts
                        .store
                        .repos_with_archived(record.project_id)
                        .await?,
                );
            }
            let repo = repos
                .get(&record.project_id)
                .and_then(|rows| rows.iter().find(|row| row.id == record.repo_id))
                .map_or_else(|| record.repo_id.to_string(), |row| row.name.clone());
            let target = &record.target_branch;
            let body = match &outcome {
                LandOutcome::Landed { hash } => format!(
                    "integration landed: repo `{repo}` {target} at {}",
                    land::short_hash(hash)
                ),
                LandOutcome::Pushed { hash } => format!(
                    "integration pushed: repo `{repo}` run branch {} at {}; its pull request \
                     against {target} waits for MOD-134",
                    request.run_branch.as_deref().unwrap_or_default(),
                    land::short_hash(hash)
                ),
                LandOutcome::Refused { reason } => format!(
                    "integration refused for repo `{repo}` ({} to {target}): {reason}; the run's \
                     work has not landed",
                    record.mode
                ),
            };
            self.note(item, body, None, self.now()).await?;
        }
        Ok(settled)
    }

    /// MOD-133 D9: what landing reads of one run: its item, its steps and their commit rows (as
    /// [`Self::close_out_reads`] reads them), and (M3 D5) its snapshot's run branches. A snapshot
    /// that does not decode is warned and read as naming none, which refuses the run's
    /// `pull_request` records ([`Self::land_taken`]) rather than failing the pass. MOD-132 M2 P9:
    /// a driven run also reads each repo's `run_collect` row (the local branch its collect moved)
    /// and its `collect` stage row's tip; a local run reads neither.
    pub(super) async fn land_reads(&self, run: RunId) -> Result<LandReads, EngineError> {
        let row = self.run(run).await?;
        let run_branches = match Self::snapshot_of(&row) {
            Ok(snapshot) => land::run_branches(&snapshot),
            Err(err) => {
                tracing::warn!(%run, %err, "landing could not read the run's snapshot; it names no run branch");
                BTreeMap::new()
            }
        };
        let steps = self.parts.store.run_steps(run).await?;
        let mut commits = Vec::with_capacity(steps.len());
        for step in &steps {
            commits.push((step.id, self.parts.store.step_commits(step.id).await?));
        }
        // MOD-47 M3 D2: `is_driven`, not `staged`: landing runs after the collecting box took the
        // run over, when another box drives it.
        let collected = if row.is_driven() {
            let tips: BTreeMap<RepoId, String> = steps
                .iter()
                .filter(|step| {
                    step.role == StepRole::Stage
                        && step.node_key.as_deref() == Some(htui_core::model::COLLECT_KEY)
                })
                .filter_map(|step| commits.iter().find(|(id, _)| *id == step.id))
                .flat_map(|(_, rows)| rows)
                .filter_map(|commit| Some((commit.repo_id, commit.after_hash.clone()?)))
                .collect();
            self.parts
                .store
                .run_collects(run)
                .await?
                .into_iter()
                .map(|collect| {
                    let tip = tips.get(&collect.repo_id).cloned();
                    (
                        collect.repo_id,
                        CollectedRepo {
                            branch: collect.local_branch,
                            tip,
                        },
                    )
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(LandReads {
            run,
            item: row.item_id,
            steps,
            commits,
            run_branches,
            driven: row.is_driven(),
            collected,
        })
    }

    /// Blueprint A-4: one run's recovery failed. Warned, noted on the item, and the lease given
    /// back so any process adopts the run at once. Since plan D139 the release clears the owner,
    /// so that includes this process's next sweep. The sweep goes on. Nothing here raises: a note
    /// or a release that fails is warned too.
    pub(super) async fn unrecovered(&self, run: &Run, err: &EngineError) -> Next {
        let error = err.to_string();
        tracing::warn!(run = %run.id, %err, "the sweep could not recover an adopted run");
        if let Some(item) = run.item_id {
            let body = format!("sweep could not recover run {}: {error}", run.id);
            if let Err(err) = self.note(item, body, None, self.now()).await {
                tracing::warn!(run = %run.id, %err, "the sweep's note on an unrecovered run failed");
            }
        }
        self.release_lease(run.id).await;
        Next::Error(error)
    }

    /// Plan D117: one adopted run's adjudication, in blueprint A-3's order.
    ///
    /// 1. **The frontiers first** (MOD-138 M3 D6, Q-1), over the rows as adopted: every done
    ///    winner that may not have landed ([`recover::frontiers`]), in topological order, each
    ///    re-reconciled (boxed, D10). A-3 is per node: a successor row that started after the
    ///    winner finished, a `running` one included, keeps it off, so a re-settled winner is never
    ///    merged twice. The first refusal parks the run and the members after it wait for the
    ///    next recovery.
    /// 2. Every `running` step in `(position, attempt, fanout_index)` order (D90-D95). M3 A7:
    ///    with concurrent nodes several rows can be live at the crash, so a park no longer ends
    ///    the adjudication: the first park is kept and the next row is adjudicated over the run
    ///    the recovery parked (its own parks are tolerated, [`WalkScopes::open_recovery`]; a run
    ///    another writer parked is still `StaleWrite`, plan D145). An outcome that ends the run
    ///    stops it: every row still unsettled is cancelled with the cut's note
    ///    ([`Self::cancel_unsettled`]) and that end is the answer. Otherwise the first park is.
    ///    MOD-139 M2 D14, per role: a stage row is skipped; a planner row is admitted on the same
    ///    row ([`Self::admit_parts`]: admission never ran, so no attempt is spent); a part is
    ///    [`recover::StepKind::Part`] in [`Self::recover_step`], never landed.
    /// 3. The run's status re-derived from its steps (D96): a waiting step under a `running` run
    ///    completes the park. A rejection handed back beside it, or beside an A7 recovery's
    ///    interrupted park (R1), (`Tails::HandBack`) is finished
    ///    first, as the in-process answer's tail finishes it: an end cancels the waiting rows,
    ///    and a loop that resumed is walked ([`Next::Walk`]) before anything re-parks.
    /// 4. A `failed` latest step under a `running` run is finished as unfinished gate work
    ///    (D131, [`Self::settle_failed`]); an end cancels every unsettled row with the cut's note
    ///    (MOD-139 M2 F-1: the parts an exhausted divided step never started).
    ///
    /// An `interrupt_step` that answers `Ok(false)` found the step moved by another writer; that
    /// step is skipped and step 3 re-derives.
    pub(super) async fn recover_run(&self, run: &Run) -> Result<Next, EngineError> {
        let snapshot = Self::snapshot_of(run)?;
        let item = Self::item_of(run)?;
        let steps = self.parts.store.run_steps(run.id).await?;
        let _scope = self.walks.open_recovery(run.id);
        let mut parked: Option<Next> = None;

        for winner in recover::frontiers(&snapshot, &steps) {
            let Some(row) = steps.iter().find(|step| step.id == winner) else {
                continue;
            };
            let siblings = Self::siblings(&group_at(&steps, row.position, row.attempt), winner);
            if let Some(rest) = Box::pin(self.reconcile_done_step(run, row, &siblings)).await? {
                self.walks.mark_parked(run.id);
                parked = Some(Next::Parked(rest));
                break;
            }
        }

        for step in steps
            .iter()
            .filter(|step| step.status == StepStatus::Running)
        {
            // MOD-139 M2 D14: htui's own stage rows are not the walk's to recover. MOD-143 S12: a
            // running subgraph row runs no session, so nothing died with the process; the walk
            // re-drives it (`Cursor::Children`), and it is never interrupted.
            if matches!(step.role, StepRole::Stage | StepRole::Subgraph) {
                continue;
            }
            let phase = Self::node_at(run.id, &snapshot, &steps, step)?;
            // MOD-139 M2 D14: a `running` planner is a crash before admission, which never ran:
            // it is admitted now on the same row (no new row, no `interrupt_step`, no attempt
            // spent). Boxed, the stack rule.
            let recovered = if step.role == StepRole::Planner {
                Box::pin(self.admit_parts(run, &snapshot, &phase, step))
                    .await?
                    .map(Self::landed)
            } else {
                self.recover_step(run, &snapshot, &phase, item, step)
                    .await?
            };
            match recovered {
                None => {}
                Some(Next::Finished(rest)) => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(step.position))).await?;
                    return Ok(Next::Finished(rest));
                }
                Some(next) => {
                    self.walks.mark_parked(run.id);
                    parked.get_or_insert(next);
                }
            }
        }
        if let Some(next) = parked {
            return Ok(next);
        }

        let row = self.run(run.id).await?;
        let steps = self.parts.store.run_steps(run.id).await?;
        // MOD-138 M3 T4 (T3 repair 2's hand-back twin): a rejection a `worker` box's answer
        // handed back while a sibling's step still waits. The in-process tail finishes it
        // (`after_rejection`) before anything re-parks, so this does too, before D96: a
        // rejection that ends the run cancels the waiting rows with the cut's note, and a loop
        // that resumed is the walk's (T4 repair 2), as the tail's `run_to_rest`: the walk runs
        // the loop target and re-parks over the other step (A6), where D96 would re-park over an
        // unwalked loop. A linear run never has a waiting row beside its rejected one, and D131
        // below finishes that as ever.
        //
        // MOD-138 M3 R1 (review finding 6): a waiting step is also an A7 recovery's park, the
        // latest row of a reached node `failed` as interrupted (D94, D93) with no gate answer.
        // Otherwise D131 below reads the lower-position interrupted row first and re-parks on it,
        // where the in-process answer ends the run.
        let ready = crate::walk::ready(&snapshot, &steps);
        let interrupted_park = |at: &Cursor| {
            matches!(at, Cursor::Rest { step, status: StepStatus::Failed }
            if steps.iter().any(|row| {
                row.id == *step
                    && row.gate_outcome.is_none()
                    && row
                        .gate_note
                        .as_deref()
                        .is_some_and(|note| note.starts_with(INTERRUPTED))
            }))
        };
        if row.status == RunStatus::Running
            && (steps
                .iter()
                .any(|step| step.status == StepStatus::AwaitingApproval)
                || ready.iter().any(interrupted_park))
            && let Some(rejected) = ready
                .iter()
                .find_map(|at| crashed_rejection(at, &steps))
                .cloned()
        {
            match Box::pin(self.settle_failed(&row, &snapshot, &rejected)).await? {
                Some(rest) if rest.run.is_terminal() => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(rejected.position))).await?;
                    return Ok(Next::Finished(rest));
                }
                Some(rest) => return Ok(Self::landed(rest)),
                None => return Ok(Next::Walk),
            }
        }
        // MOD-132 M3 R1: a `collect` stage row `awaiting_approval` under a `running` run is no
        // gate's half-written park (`park_step` parks both rows at once) but a collect that died
        // after its unpark. The walk finishes it (`arrive_at_collect`: every repo home ends the
        // run, else it parks again); a park here would leave it waiting, since `run_resumable`
        // refuses a run parked at collect.
        if row.status == RunStatus::Running
            && !steps.iter().any(|step| step.status == StepStatus::Running)
            && steps.iter().any(|step| {
                step.status == StepStatus::AwaitingApproval
                    && !step.is_stage(htui_core::model::COLLECT_KEY)
            })
        {
            // D96: `gate::park`'s run write, the step's having landed before the crash.
            let now = self.now();
            self.move_run(run.id, RunStatus::Running, RunStatus::AwaitingApproval, now)
                .await?;
            let row = self.run(run.id).await?;
            return Ok(Next::Parked(self.resting(&row).await?));
        }
        // Plan D131: a `failed` latest step under a `running` run is a failure whose next write
        // (`admit`, the park, `finish_run`) a crash cut off; the walk would only rest on it.
        if row.status == RunStatus::Running
            && let Cursor::Rest {
                step,
                status: StepStatus::Failed,
            } = cursor(&snapshot, &steps)
            && let Some(failed) = steps.iter().find(|candidate| candidate.id == step)
        {
            // MOD-139 M2 T4 (ruling F-1): a part recovery failed `interrupted` with no attempt
            // left exhausts the divided step here, beside siblings the parts round never started.
            // An end cancels every unsettled row with the cut's note, as the rejection branch
            // above does; a linear run has none and the cut moves nothing.
            return match Box::pin(self.settle_failed(&row, &snapshot, failed)).await? {
                Some(rest) if rest.run.is_terminal() => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(failed.position))).await?;
                    Ok(Next::Finished(rest))
                }
                Some(rest) => Ok(Self::landed(rest)),
                None => Ok(Next::Walk),
            };
        }
        Ok(Next::Walk)
    }

    /// D90-D95 for one `running` step. `Some(next)` ends the run's recovery; `None` goes on.
    pub(super) async fn recover_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        item: ItemId,
        step: &RunStep,
    ) -> Result<Option<Next>, EngineError> {
        let now = self.now();
        let kind = StepKind::of(step, phase);
        if kind == StepKind::Judge {
            // D95: never re-judged; the walk's `Select` arm re-parks the slot for a human with
            // this `gate_note` as the reason (M4 D59).
            self.parts
                .store
                .interrupt_step(step.id, INTERRUPTED, now)
                .await?;
            return Ok(None);
        }
        let trees = self.parts.store.step_trees(step.id).await?;
        let commits = self.parts.store.step_commits(step.id).await?;
        let output = self.output_of(item, phase, step.id).await?;
        let command_runs = self.parts.store.command_runs(step.id).await?;
        // MOD-145 P16: a folder writes no commit row, so only the scope's git repos can prove a
        // capture landed; a folder-only scope is vacuous, as an empty one is.
        let folders: BTreeSet<RepoId> = self
            .parts
            .store
            .repos_with_archived(run.project_id)
            .await?
            .into_iter()
            .filter(|repo| !repo.vcs.is_git())
            .map(|repo| repo.id)
            .collect();
        let git_scope: Vec<RepoId> = run
            .repo_scope
            .iter()
            .filter(|repo| !folders.contains(repo))
            .copied()
            .collect();
        let (_, adjudication) = recover::classify(
            step,
            phase,
            &git_scope,
            &trees,
            &commits,
            output.is_some(),
            &command_runs,
        );
        match (kind, adjudication) {
            (
                StepKind::Candidate,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                // M4 D48's candidate settle: the verify is recorded, not applied.
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                Ok(None)
            }
            (StepKind::Candidate, Adjudication::Reset | Adjudication::NeverReset { .. }) => {
                // D95: no reset and no park; the group routes over its survivors.
                self.parts
                    .store
                    .interrupt_step(step.id, INTERRUPTED, now)
                    .await?;
                Ok(None)
            }
            // MOD-139 M2 D14: a part, before the `(_, …)` arms that would land it (blueprint
            // G-6). Finished, it is `done` with its settle columns and never landed (D4: no gate,
            // no landing); unfinished, its trees are reset and it fails `interrupted`, which the
            // next parts round retries (or, out of attempts, the divided step fails, ruling F-1);
            // a tree that must not be reset parks the run (D93).
            (StepKind::Part, Adjudication::Finished { .. }) => {
                self.finish_recovered(step, None, None, now).await?;
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                Ok(None)
            }
            (StepKind::Part, Adjudication::Reset) => {
                self.reset_part(run, phase, step, &trees).await
            }
            (StepKind::Part, Adjudication::NeverReset { .. }) => {
                self.never_reset(run, phase, step, &trees, &[], DIRTY_AT_START)
                    .await
            }
            // MOD-139 M3 D8: a finished integrate, before the `(_, Finished)` arm that would land
            // it unchecked (M2 G-6's lesson): its post-check over the recorded commits feeds the
            // re-settle, so an unmerged part fails it rather than lands it. Each await boxed (the
            // stack rule). Reset and NeverReset stay on the plain arms.
            //
            // MOD-139 M3 R1 (ruling R-6): an isolator or snapshot error reading the stage or the
            // post-check fails the step and the run as the walk's `fail_hard` does (D3: no
            // retry). Propagated, it would note the item, release the lease and fail every later
            // sweep's adoption again. A store, lease or stale error still propagates (A-4's
            // transient class).
            (
                StepKind::Integrate,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                let read = match Box::pin(self.integrate_stage(run, snapshot, phase)).await {
                    Ok(stage) => Box::pin(self.unmerged_keys(step, &stage, &trees, &commits)).await,
                    Err(err) => Err(err),
                };
                let parts = match read {
                    Ok(parts) => parts,
                    Err(err @ (EngineError::Isolate(_) | EngineError::Snapshot { .. })) => {
                        let reason = failure_text(&phase.name, &err);
                        if !Box::pin(self.fail_hard(run, step, &reason)).await? {
                            return Ok(None);
                        }
                        return Ok(Some(Next::Finished(Rest {
                            run: RunStatus::Failed,
                            position: Some(phase.position),
                            failure: None,
                        })));
                    }
                    Err(err) => return Err(err),
                };
                let settled = recover::resettle(
                    output.as_ref(),
                    verify,
                    snapshot.reads_verdict(&phase.name),
                    step.started_at.unwrap_or(now),
                    now,
                    Some(Unmerged {
                        node: crate::divide::divided_name(phase),
                        parts: &parts,
                    }),
                );
                Box::pin(self.land_recovered(run, snapshot, phase, step, settled)).await
            }
            (
                _,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                let settled = recover::resettle(
                    output.as_ref(),
                    verify,
                    snapshot.reads_verdict(&phase.name),
                    step.started_at.unwrap_or(now),
                    now,
                    None,
                );
                self.land_recovered(run, snapshot, phase, step, settled)
                    .await
            }
            (_, Adjudication::Reset) => {
                self.reset_interrupted(run, snapshot, phase, step, &trees)
                    .await
            }
            (_, Adjudication::NeverReset { .. }) => {
                self.never_reset(run, phase, step, &trees, &[], DIRTY_AT_START)
                    .await
            }
        }
    }

    /// D90: a finished step's settle columns, written only when the crash beat `finish_step`.
    pub(super) async fn finish_recovered(
        &self,
        step: &RunStep,
        verify: Option<VerifyOutcome>,
        verify_exit_code: Option<i32>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if step.finished_at.is_some() {
            return Ok(());
        }
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    usage: None,
                    trim_record: None,
                    verify_outcome: verify,
                    verify_exit_code,
                    finished_at: now,
                },
            )
            .await?;
        Ok(())
    }

    /// D91: the re-settled step through the gate table, exactly the tail of `walk_live_step`.
    pub(super) async fn land_recovered(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: &RunStep,
        settled: Settle,
    ) -> Result<Option<Next>, EngineError> {
        let row = self.run(run.id).await?;
        let ctx = self.gate_context(&row, snapshot);
        match gate::apply(&ctx, step, phase, settled).await? {
            Landing::Advance => {
                let step = self.step(run.id, step.id).await?;
                Ok(self
                    .reconcile_done_step(&row, &step, &[])
                    .await?
                    .map(Next::Parked))
            }
            // Plan D135: the retired review is not merged; the sweep hands the run to the walk.
            Landing::Retired => Ok(None),
            // MOD-139 M2 (P-6): a `Landing::Retry` position is a node's, by construction.
            Landing::Retry { position, attempt } => {
                let phase = Self::phase_at(run.id, snapshot, position)?;
                Ok(self
                    .admit(&row, snapshot, &phase, attempt)
                    .await?
                    .map(Self::landed))
            }
            Landing::Rest(rest) => {
                if rest.run.is_terminal() {
                    self.cleanup_walk(run.id).await?;
                }
                Ok(Some(Self::landed(rest)))
            }
        }
    }

    /// A rest the sweep reached: [`Next::Finished`] when terminal, else [`Next::Parked`].
    pub(super) fn landed(rest: Rest) -> Next {
        if rest.run.is_terminal() {
            Next::Finished(rest)
        } else {
            Next::Parked(rest)
        }
    }

    /// D92: an unfinished step whose trees are resettable. The isolator resets them (all or
    /// nothing, D99), the step fails `interrupted`, and the next attempt is admitted while the
    /// budget holds — else the run parks (D94). A refusal or an error from the reset is D93's
    /// path with its text as the reason.
    pub(super) async fn reset_interrupted(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
    ) -> Result<Option<Next>, EngineError> {
        let report = match self.place_of(run).await?.trees.reset(step.id, trees).await {
            Ok(report) if report.refused.is_empty() => report,
            Ok(report) => {
                let reason = report
                    .refused
                    .iter()
                    .map(|(_, refusal)| refusal.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return self
                    .never_reset(run, phase, step, trees, &report.labelled, &reason)
                    .await;
            }
            Err(err) => {
                return self
                    .never_reset(run, phase, step, trees, &[], &err.to_string())
                    .await;
            }
        };
        let now = self.now();
        if !self
            .parts
            .store
            .interrupt_step(step.id, INTERRUPTED, now)
            .await?
        {
            return Ok(None);
        }
        let listed = trees_text(step.id, trees, &report.labelled);
        let (name, attempt) = (&phase.name, step.attempt);
        if may_attempt(attempt + 1, phase.retry_limit) {
            if let Some(item) = run.item_id {
                let body = format!(
                    "{INTERRUPTED}: step {} (`{name}` attempt {attempt}) did not finish; trees: \
                     {listed}; retrying as attempt {}",
                    step.id,
                    attempt + 1
                );
                self.note(item, body, Some(step.id), now).await?;
            }
            let row = self.run(run.id).await?;
            return Ok(self
                .admit(&row, snapshot, phase, attempt + 1)
                .await?
                .map(Self::landed));
        }
        let body = spent_note(step, phase, &listed);
        let rest = self.park_interrupted(run, step, phase, true, body).await?;
        Ok(Some(Next::Parked(rest)))
    }

    /// MOD-139 M2 D14: [`Self::reset_interrupted`] for a part. The isolator resets its trees (a
    /// refusal or an error is [`Self::never_reset`]'s park, as there), and the part fails
    /// `interrupted`. Nothing is admitted here: the node's next parts round creates the retry row
    /// (`part_retries`, D6), and a part out of attempts fails the divided step (ruling F-1).
    pub(super) async fn reset_part(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
    ) -> Result<Option<Next>, EngineError> {
        match self.place_of(run).await?.trees.reset(step.id, trees).await {
            Ok(report) if report.refused.is_empty() => {}
            Ok(report) => {
                let reason = report
                    .refused
                    .iter()
                    .map(|(_, refusal)| refusal.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return self
                    .never_reset(run, node, step, trees, &report.labelled, &reason)
                    .await;
            }
            Err(err) => {
                return self
                    .never_reset(run, node, step, trees, &[], &err.to_string())
                    .await;
            }
        }
        self.parts
            .store
            .interrupt_step(step.id, INTERRUPTED, self.now())
            .await?;
        Ok(None)
    }

    /// D93: a tree that must not be reset is never touched. The step fails `interrupted, tree not
    /// reset`, and the run parks with every tree's path and `before_hash` in the note.
    pub(super) async fn never_reset(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
        labelled: &[(RepoId, String)],
        reason: &str,
    ) -> Result<Option<Next>, EngineError> {
        if !self
            .parts
            .store
            .interrupt_step(step.id, NOT_RESET, self.now())
            .await?
        {
            // Another writer moved the step; D96's re-derivation owns what is left.
            return Ok(None);
        }
        let body = not_reset_note(step, phase, &trees_text(step.id, trees, labelled), reason);
        let rest = self.park_interrupted(run, step, phase, false, body).await?;
        Ok(Some(Next::Parked(rest)))
    }

    /// Plan D131 (review H2): the gate work a crash cut short after `step`, the latest step at
    /// the cursor of a `running` run, was failed — `retry_or_fail`'s and the sweep's
    /// `running -> failed` are each followed by a write (`admit`, the park, `finish_run`) that
    /// the crash never made, and without this the cursor rests on the `failed` row with the run
    /// `running` for ever. What the step's own columns say decides, in this order:
    ///
    /// 1. `gate_outcome = rejected`: a human's (or a review's) rejection, which ends the run or
    ///    runs the node's loop exactly as `answer_gate` does ([`Self::rejection`]). Retrying a
    ///    step a human turned down would be the one wrong answer.
    /// 2. MOD-138 M2 D7 (blueprint F8): a node with a `fails` edge, failed by anything but an
    ///    interruption, runs its `fails` loop: the crash fell between `gate::apply`'s
    ///    `running -> failed` and its `edge_loop`.
    /// 3. `gate_note = interrupted, tree not reset`: D93's park, whatever the budget says; a tree
    ///    the sweep left alone is never walked over.
    /// 4. Budget left: `admit` the next attempt, as `retry_or_fail` and D92 both would have.
    /// 5. `gate_note = interrupted`: D94's out-of-budget park.
    /// 6. Otherwise `finish_run(failed)` and plan D36's cleanup.
    ///
    /// `Some(rest)` is where the run came to rest; `None` means the walk goes on.
    pub(super) async fn settle_failed(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-143 S12: a `failed` subgraph row whose note is not a `children_failed:` outcome is a
        // refusal whose `block_and_fail` a crash cut off: no `fails` edge and no retry may repeat
        // it, so the run ends with the note, the refusal's sentence.
        if step.role == StepRole::Subgraph
            && step.status == StepStatus::Failed
            && let Some(note) = step
                .gate_note
                .as_deref()
                .filter(|note| !note.is_empty() && !note.starts_with(CHILDREN_FAILED))
        {
            self.block_and_fail_text(run, note, Some(step.id), self.now())
                .await?;
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(step.position),
                failure: None,
            }));
        }
        // MOD-139 M2 D1: the row's node by its role (a part's is its planner's).
        let steps = if step.role == StepRole::Part {
            self.parts.store.run_steps(run.id).await?
        } else {
            Vec::new()
        };
        let phase = Self::node_at(run.id, snapshot, &steps, step)?;
        // MOD-139 M2 D6 (T4): a planner row is its divided step. `done`, it rests `failed` because
        // a part ran out of attempts (`walk::parts_state`); `failed`, it is an admission refusal
        // whose `block_and_fail` a crash cut off, which no `fails` edge and no retry may repeat
        // (every refusal is deterministic, blueprint P-8), so it ends on the last rule below.
        if step.role == StepRole::Planner && step.status == StepStatus::Done {
            return Box::pin(self.settle_exhausted_part(run, snapshot, &phase, step)).await;
        }
        let planner = step.role == StepRole::Planner;
        let now = self.now();
        if step.gate_outcome == Some(GateOutcome::Rejected) {
            return self.rejection(run, snapshot, step, &phase, now).await;
        }
        let note = step.gate_note.as_deref().unwrap_or_default();
        // MOD-138 M2 D7 (blueprint F8): a node with a `fails` edge loops over it, in place of its
        // own `retry_limit`, on a failure of its own; an interrupted step (D92, D93) is a crash,
        // not a failure, and keeps the retry below. A planner's own name sources no `fails` edge
        // (`graph::expand_divide` keeps a divided node's out-edges on its integrate node), and
        // `!planner` keeps it that way should the lookup move to `divide::divided_name`.
        if !planner && !note.starts_with(INTERRUPTED) {
            let fails = crate::walk::Graph::of(snapshot)
                .loop_edge(&phase.name, EdgeKind::Fails)
                .cloned();
            if let Some(edge) = fails {
                return Box::pin(self.loop_over(run.id, snapshot, step, &edge)).await;
            }
        }
        let not_reset = note == NOT_RESET;
        if !planner && !not_reset && may_attempt(step.attempt + 1, phase.retry_limit) {
            return self.admit(run, snapshot, &phase, step.attempt + 1).await;
        }
        if !planner && note.starts_with(INTERRUPTED) {
            let trees = self.parts.store.step_trees(step.id).await?;
            let listed = trees_text(step.id, &trees, &[]);
            let body = if not_reset {
                let reason = if trees.iter().any(|tree| tree.dirty) {
                    DIRTY_AT_START
                } else {
                    PARK_CUT_SHORT
                };
                not_reset_note(step, &phase, &listed, reason)
            } else {
                spent_note(step, &phase, &listed)
            };
            return self
                .park_interrupted(run, step, &phase, !not_reset, body)
                .await
                .map(Some);
        }
        let failure = RunFailure::RetryBudgetSpent {
            phase: phase.name.clone(),
            attempt: step.attempt,
        };
        self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
            .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Some(Rest {
            run: RunStatus::Failed,
            position: Some(step.position),
            failure: Some(failure),
        }))
    }

    /// MOD-139 M2 D6 (T4): `settle_failed` on a `done` planner row whose node rests `failed`: a
    /// part of the planner's latest attempt is out of attempts, so the divided step failed. The
    /// first such part in position order decides (none: the rows moved since the walk read them,
    /// and the walk re-derives). A `fails` edge on the divided node, looked up on its integrate
    /// node's name, loops with the planner row as its source (`gate::edge_loop` retires the
    /// region, the planner's parts and plan with it, D11); otherwise the run fails
    /// `part_exhausted` at the planner's position. The planner is never re-admitted here: a loop's
    /// next planner attempt admits the next revision.
    pub(super) async fn settle_exhausted_part(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        planner: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let Some(part) = crate::divide::latest_parts(&steps, planner.id)
            .into_iter()
            .find(|part| crate::divide::exhausted(part, node.retry_limit))
        else {
            return Ok(None);
        };
        let divided = crate::divide::divided_name(node);
        let fails = crate::walk::Graph::of(snapshot)
            .loop_edge(divided, EdgeKind::Fails)
            .cloned();
        if let Some(edge) = fails {
            return Box::pin(self.loop_over(run.id, snapshot, planner, &edge)).await;
        }
        let failure = RunFailure::PartExhausted {
            node: divided.to_owned(),
            part: part
                .node_key
                .as_deref()
                .and_then(crate::divide::part_key)
                .unwrap_or_default()
                .to_owned(),
            attempts: part.attempt,
        };
        self.end_run(
            run.id,
            RunStatus::Failed,
            Some(&failure.to_string()),
            self.now(),
        )
        .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Some(Rest {
            run: RunStatus::Failed,
            position: Some(planner.position),
            failure: Some(failure),
        }))
    }

    /// Plan D94: park a run whose `step` the sweep already failed — `park_run`'s order: the run
    /// `running -> awaiting_approval`, then the note (MOD-144: the item is not written).
    /// `run.failure` stays NULL (R-3); the typed reason is the [`Rest`]'s.
    pub(super) async fn park_interrupted(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
        reset: bool,
        note: String,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        // MOD-138 M3 F6: a sibling may have parked the run first.
        self.park_the_run(run.id, now).await?;
        if let Some(item) = run.item_id {
            self.note(item, note, Some(step.id), now).await?;
        }
        // MOD-139 M2 (T4 repair 2): a part's park stands on its divided node, the planner's
        // position (`status::position_of`), and names the part, never the planner node.
        let position = if step.role == StepRole::Part {
            phase.position
        } else {
            step.position
        };
        Ok(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(position),
            failure: Some(RunFailure::Interrupted {
                phase: interrupted_name(step, phase).to_owned(),
                reset,
            }),
        })
    }
}
