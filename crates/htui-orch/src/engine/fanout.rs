//! Fan-out groups and candidates, and planner parts.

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
    // -- fan-out: the group's drive, its selection and its judge (plan D48-D53, D58, D59) ------

    /// Plan D59's `Fan`: create the slot's missing candidates, then drive every `pending` one
    /// concurrently through stages 2 to 5 (plan D58). `Some(rest)` is a refusal that stopped the
    /// run; `None` means the next pass re-derives — normally `Select`.
    ///
    /// MOD-125 M3 D4: a `stopped` candidate of a resumed run is driven too, on its own row and
    /// ahead of the `pending` ones (under `shared_serialized`, each to its end before any other
    /// starts); [`Self::candidate_live`] reopens it when its log holds session rows.
    ///
    /// The prompt is assembled **once**, before any candidate is live (plan D58): every candidate
    /// records the same text and `prompt_digest`, and none reads `resolve_inputs` while a sibling
    /// writes its output. A missing required input therefore fails the group before a token is
    /// spent (plan D76, [`fail_group_before_a_token`](Self::fail_group_before_a_token)).
    ///
    /// The group's base is read before any candidate is prepared — from the slot's own
    /// `run_step_commit` rows once one has them (M2 D16), else a retired attempt's, else
    /// `Isolator::base` ([`group_base`](Self::group_base)) — and an error reading it propagates
    /// with the run still `running` at `Fan` (blueprint H-22): nothing is live yet. A store or
    /// isolator error may clear when the next call reads the base again. An
    /// [`EngineError::GroupBase`] refusal does not: it comes from the persisted retired rows alone,
    /// so every later call repeats it until those rows are fixed or the run is cancelled.
    ///
    /// `join_all` rather than a `JoinSet` because every candidate's future borrows `&self` and this
    /// frame's `prompt`, `base` and rows, and `join_all` is awaited here, so no `'static` bound
    /// applies. No `std` guard is held across its `.await`. Only a candidate's own failure write
    /// can raise: [`run_candidate`](Self::run_candidate) owns every other failure, so a failed
    /// sibling never fails the others (plan D48). MOD-89 (blueprint F-1): a group **every**
    /// candidate of which was refused over env files fails the run with that sentence
    /// ([`fail_refused_group`](Self::fail_refused_group)); a mixed group routes as before, and a
    /// slot with a member this call did not fail — a resumed slot's `done` candidate — is mixed
    /// (review M2).
    ///
    /// **Dropping this future is the intended abandon** (plan D86). A walk whose lease another
    /// orchestrator took is dropped mid-`join_all`, and every candidate future stops where it
    /// stands: their rows stay `running`, and a `shared_serialized` guard taken at `prepare` stays
    /// held because `capture` never ran. Neither is this frame's to repair. The leased walk drops
    /// this process's guards for the run through `Isolator::release` (plan D99), and the adopting
    /// process's sweep adjudicates the rows the drop left (plan D95). A drop for any other reason
    /// is the same state; [`cleanup_run`](Self::cleanup_run) also releases the guards.
    pub(super) async fn drive_group(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let present: Vec<i32> = group_at(&steps, phase.position, attempt)
            .iter()
            .map(|step| step.fanout_index)
            .collect();
        let missing: Vec<i32> = (0..phase.fan_out)
            .filter(|index| !present.contains(index))
            .collect();
        if !missing.is_empty()
            && let Some(rest) = self
                .admit_indices(run, snapshot, phase, attempt, &missing)
                .await?
        {
            return Ok(Some(rest));
        }

        let steps = self.parts.store.run_steps(run.id).await?;
        let slot = group_at(&steps, phase.position, attempt);
        // MOD-125 M3 D4: the members this call drives, every `stopped` one (resumed on its own
        // row) before every `pending` one.
        let resumed = slot
            .iter()
            .filter(|step| step.status == StepStatus::Stopped)
            .count();
        let members: Vec<&RunStep> = slot
            .iter()
            .copied()
            .filter(|step| step.status == StepStatus::Stopped)
            .chain(
                slot.iter()
                    .copied()
                    .filter(|step| step.status == StepStatus::Pending),
            )
            .collect();
        // Only a member with no session row (a `pending` one, or one stopped before its recorder
        // opened) sends the group's one prompt, which is the first such member's. A group whose
        // every member reopens its session assembles none (MOD-125 M3 F1, review L6), so a
        // prompt that can no longer be built fails none of them before a token.
        let mut fresh = members
            .iter()
            .find(|step| step.status == StepStatus::Pending)
            .copied();
        if fresh.is_none() {
            for step in members.iter().copied() {
                let events = self.parts.store.step_events(step.id).await?;
                if events.is_none_or(|events| events.is_empty()) {
                    fresh = Some(step);
                    break;
                }
            }
        }
        let Some(first) = members
            .iter()
            .find(|step| step.status == StepStatus::Pending)
            .or_else(|| members.first())
            .copied()
        else {
            return Ok(None);
        };
        // MOD-10 D11, D13 (blueprint A-1, A-2): one resolution for the whole group, before its
        // prompt is masked; a refusal fails the group before a token and the run with it, with no
        // retry (the item reads its `failed` run, as on the plain path).
        if let Err(cause) = Box::pin(self.secrets_ready(run)).await? {
            return self
                .fail_group_before_a_token(
                    run,
                    phase,
                    &members,
                    RunFailure::SecretsRefused { cause },
                    false,
                )
                .await
                .map(Some);
        }
        let base = self
            .group_base(run, snapshot, &steps, phase.position, attempt)
            .await?;
        let item = Self::item_of(run)?;
        // MOD-139 M2 D13: once for the group, as its one prompt is; a compete group's siblings
        // are live, and `fan_out > 1` exposes it anyway.
        let live = crate::divide::live_siblings(&steps, first.id);
        let assembled = match fresh {
            Some(fresh) => Some(
                self.assemble_prompt(run, snapshot, fresh, phase, item, None, live, None)
                    .await?,
            ),
            None => None,
        };
        let prompt = match assembled {
            None => None,
            Some(Ok(prompt)) => Some(prompt),
            Some(Err(StageThree::MissingInput(missing))) => {
                return self
                    .fail_group_before_a_token(
                        run,
                        phase,
                        &members,
                        RunFailure::MissingInput(missing),
                        false,
                    )
                    .await
                    .map(Some);
            }
            // MOD-4 plan D162 at `drive_group` (blueprint D195): no candidate is live yet, so the
            // whole group fails before a token and the item is blocked.
            Some(Err(StageThree::Refused(err))) => {
                let failure = RunFailure::PromptRefused {
                    phase: phase.name.clone(),
                    reason: err.to_string(),
                };
                return self
                    .fail_group_before_a_token(run, phase, &members, failure, true)
                    .await
                    .map(Some);
            }
            // MOD-26 I-4 at `drive_group`: the whole group fails before a token, the item blocked.
            Some(Err(StageThree::NoPersona(refusal))) => {
                let failure = RunFailure::PromptRefused {
                    phase: phase.name.clone(),
                    reason: refusal.to_string(),
                };
                return self
                    .fail_group_before_a_token(run, phase, &members, failure, true)
                    .await
                    .map(Some);
            }
        };
        // MOD-26 D12: stage 3 passed, so the snapshot carries the persona; `Err` is unreachable
        // and refuses rather than run un-narrowed.
        let persona = snapshot
            .persona_for(phase)
            .map_err(|refusal| EngineError::Snapshot {
                run: run.id,
                reason: refusal.to_string(),
            })?;

        let stage = |step| CandidateStage {
            run,
            snapshot,
            phase,
            step,
            prompt: prompt.as_ref(),
            base: &base,
            persona,
            reads_verdict: snapshot.reads_verdict(&phase.name),
            live_siblings: live,
        };
        // MOD-125 M3 D4: under `shared_serialized` the stopped members run to their end one at a
        // time, before any other member starts: a sibling's `prepare` resets the shared checkout
        // (and refuses on dirt), so a stopped member's tree must be captured first. Left to the
        // `join_all`, tokio's FIFO guard and each future's awaits would pick who goes first. A
        // member that answers an error ends the sequence, the rest left as they are, as a parts
        // round stops pulling.
        let (first_members, rest) = if phase.isolation == Isolation::SharedSerialized {
            members.split_at(resumed)
        } else {
            members.split_at(0)
        };
        let mut settled = Vec::with_capacity(members.len());
        for step in first_members {
            let outcome = Box::pin(self.run_candidate(stage(*step))).await;
            let failed = outcome.is_err();
            settled.push(outcome);
            if failed {
                break;
            }
        }
        if settled.iter().all(Result::is_ok) {
            settled.extend(
                futures::future::join_all(rest.iter().map(|step| self.run_candidate(stage(*step))))
                    .await,
            );
        }
        let mut errors = Vec::new();
        let mut refusals = Vec::with_capacity(settled.len());
        for outcome in settled {
            match outcome {
                Ok(refusal) => refusals.push(refusal),
                Err(err) => errors.push(Err(err)),
            }
        }
        if let Some(err) = group_error(run.id, errors) {
            return Err(err);
        }
        // MOD-89 (blueprint F-1): every candidate refused over env files fails the run with the
        // sentence, as a secrets refusal does at the group's entry; no retry, no selection. The
        // refusal is deterministic until a human removes the file, so a retry would only
        // re-prepare every tree to refuse again.
        //
        // Review M2: "every candidate" is the whole slot, re-read now that the group settled, not
        // only the `pending` ones this call drove: a resumed slot's `done` candidate (or a row
        // another process moved) makes it a mixed group, which routes on to `Select` as before.
        //
        // Review L7, accepted: a crash after the candidates' failures and before this fold leaves
        // every member `failed` with its note and the run `running`. The resumed walk finds no
        // `pending` candidate and routes the slot through `Select` as any all-failed group (plan
        // D49: a retry, a park or the group's failure), so the run's failure is not the env-files
        // sentence then; each candidate's note still names the files.
        if !refusals.is_empty() && refusals.iter().all(Option::is_some) {
            let steps = self.parts.store.run_steps(run.id).await?;
            let all_failed = group_at(&steps, phase.position, attempt)
                .iter()
                .all(|step| step.status == StepStatus::Failed);
            if all_failed && let Some(failure) = refusals.into_iter().flatten().next() {
                return Box::pin(self.fail_refused_group(run, phase, failure))
                    .await
                    .map(Some);
            }
        }
        Ok(None)
    }

    /// The group's base per repo (plan D54(b)): the `before_hash`es a candidate of the slot already
    /// recorded, else the base the latest retired attempt at the position started from, else the
    /// repositories' `HEAD`s read once through `Isolator::base` (MOD-133 M3 D2: a `pull_request`
    /// run's run branches, [`Self::run_branch_base`]).
    ///
    /// A retried group — plan D65's `retry` or D49(1)'s `never` × `failed` cell — starts where its
    /// retired slot started, because ANA-2 `:754-758` supersedes that slot's winner and losers
    /// alike: a `shared_serialized` slot leaves the checkout at its last sibling's commit, and
    /// `HEAD` there is a loser. A retired attempt no candidate got past `prepare` in recorded no
    /// row and moved nothing, so the one before it is read. A retired slot with a `selected`
    /// winner was reconciled, and the checkout is where that reconcile put it (the review loop,
    /// plan D66), so the search stops there at `HEAD`.
    ///
    /// # Errors
    /// [`EngineError::GroupBase`] when the retired rows name two bases for a repository or none for
    /// one of the scope; every store and isolator error.
    pub(super) async fn group_base(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        steps: &[RunStep],
        position: i32,
        attempt: i32,
    ) -> Result<BTreeMap<RepoId, String>, EngineError> {
        for step in group_at(steps, position, attempt) {
            let commits = self.parts.store.step_commits(step.id).await?;
            if !commits.is_empty() {
                return Ok(commits
                    .into_iter()
                    .map(|commit| (commit.repo_id, commit.before_hash))
                    .collect());
            }
        }
        for retired in (1..attempt).rev() {
            let slot = group_at(steps, position, retired);
            if slot.iter().any(|step| step.selected == Some(true)) {
                break;
            }
            let mut bases: BTreeMap<RepoId, String> = BTreeMap::new();
            for step in &slot {
                for commit in self.parts.store.step_commits(step.id).await? {
                    match bases.get(&commit.repo_id) {
                        Some(base) if *base != commit.before_hash => {
                            return Err(EngineError::GroupBase {
                                run: run.id,
                                position,
                                attempt,
                                reason: format!(
                                    "attempt {retired} started repo {} from both {base} and {}",
                                    commit.repo_id, commit.before_hash
                                ),
                            });
                        }
                        Some(_) => {}
                        None => {
                            bases.insert(commit.repo_id, commit.before_hash);
                        }
                    }
                }
            }
            if bases.is_empty() {
                continue;
            }
            if let Some(repo) = run.repo_scope.iter().find(|repo| !bases.contains_key(repo)) {
                return Err(EngineError::GroupBase {
                    run: run.id,
                    position,
                    attempt,
                    reason: format!("attempt {retired} recorded no base for repo {repo}"),
                });
            }
            return Ok(bases);
        }
        match self.run_branch_base(run, snapshot).await? {
            Some(base) => Ok(base),
            None => Ok(self
                .place_of(run)
                .await?
                .trees
                .base(&run.repo_scope)
                .await?),
        }
    }

    /// The run branches a walk of `run` bases its steps on and reconciles onto: the snapshot's
    /// ([`land::run_branches`]), and none for a driven run (MOD-132 M2 R1 F4). A driven run's
    /// `htui/item/<key>` on this box is the branch its collect moves (P4), so the walk never
    /// creates or moves it: the steps start from `HEAD` and reconcile into the checkout, as a
    /// `push` run's do. Landing still reads the snapshot's branch, which collect made.
    pub(super) fn walk_run_branches(
        staged: bool,
        snapshot: &GraphSnapshot,
    ) -> BTreeMap<RepoId, String> {
        // MOD-47 M3 D2: staged (an enrolled worker's run too), or the walk would create
        // `htui/item/*` branches in the clone.
        if staged {
            return BTreeMap::new();
        }
        land::run_branches(snapshot)
    }

    /// MOD-133 M3 D2: the base a step of a `pull_request` run starts from: the scope's `HEAD`s
    /// ([`Isolator::base`]) with each run branch's tip laid over its repo, the branches ensured
    /// first ([`Isolator::run_branches`]: cut at `HEAD`, fast-forwarded, or kept). `None` when the
    /// snapshot names no run branch ([`land::run_branches`]), so a `local` or `push` run makes no
    /// isolator call here.
    ///
    /// Called every time a base is computed rather than once at run start: all the state is in
    /// git, so a crash, a resume or an adoption simply ensures again.
    ///
    /// MOD-132 M2 R1 F4: a driven run's walk names no run branch ([`Self::walk_run_branches`]),
    /// so it starts from `HEAD` as a `push` run does.
    ///
    /// # Errors
    /// Every isolator error, a refused ensure included (`real::run_branch_checked_out`).
    pub(super) async fn run_branch_base(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
    ) -> Result<Option<BTreeMap<RepoId, String>>, EngineError> {
        let branches = Self::walk_run_branches(self.staged(run).await?, snapshot);
        if branches.is_empty() {
            return Ok(None);
        }
        let mut base = self
            .place_of(run)
            .await?
            .trees
            .base(&run.repo_scope)
            .await?;
        base.extend(self.parts.isolator.run_branches(&branches).await?);
        Ok(Some(base))
    }

    /// Plan D76 (blueprint A-5): a required input missing from the group's one prompt. No
    /// candidate is live yet, so each `pending` one is moved `pending -> running -> failed` with
    /// a note — `pending -> failed` is illegal (`model/run.rs:113`) — and then the run fails
    /// exactly as a `fan_out = 1` step's missing input fails it. A `pending -> running` that
    /// answers `Ok(false)` is plan D125's [`EngineError::StaleWrite`]: the run is neither failed
    /// nor cleaned up.
    pub(super) async fn fail_group_before_a_token(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        pending: &[&RunStep],
        failure: RunFailure,
        block: bool,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        for step in pending {
            // Plan D125: a candidate another writer moved stops the walk before the run is failed.
            // MOD-125 M3 D4: a stopped member moves from `stopped`.
            self.move_step(run.id, step.id, step.status, StepStatus::Running, now)
                .await?;
            self.fail_candidate(run, phase, step, &failure.to_string())
                .await?;
        }
        if block {
            self.block_and_fail(run, &failure, None, now).await?;
        } else {
            self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
                .await?;
            self.cleanup_walk(run.id).await?;
        }
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }

    /// MOD-89 (blueprint F-1): every candidate of the group already failed with its note over
    /// the same env-file refusal; the run fails with `failure` and is cleaned up, as
    /// `Route::GroupFailed`'s terminal arm does. The item reads `failed`, it is not blocked.
    pub(super) async fn fail_refused_group(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        failure: RunFailure,
    ) -> Result<Rest, EngineError> {
        self.end_run(
            run.id,
            RunStatus::Failed,
            Some(&failure.to_string()),
            self.now(),
        )
        .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }

    /// One candidate's stages 2 to 5 (plan D48): it lands `done` or `failed` on its own and never
    /// parks, and an error once it is live fails **that candidate** — never the run, and never its
    /// siblings. The errors raised are a failure write that itself failed, and plan D144's
    /// [`EngineError::StaleWrite`] when the `pending -> running` move finds the row moved.
    ///
    /// A candidate that fails after `prepare` succeeded and before its `capture` ran is captured
    /// best-effort on the way out (plan D78, blueprint A-7): a `shared_serialized` guard is released
    /// only at `capture`, and D48 removed the `fail_hard -> cleanup_run` path that used to release
    /// it, so without this the siblings in the same `join_all` would wait on it forever.
    ///
    /// `Some` is MOD-89's env-file refusal, which [`drive_group`](Self::drive_group) folds into
    /// the run's failure when every candidate met it (blueprint F-1), and only when this call's
    /// `fail_candidate` moved the row (review M3); `None` is every other path, success included.
    pub(super) async fn run_candidate(
        &self,
        stage: CandidateStage<'_>,
    ) -> Result<Option<RunFailure>, EngineError> {
        let started_at = self.now();
        // Plan D144: a candidate another writer moved is `StaleWrite` (D125), raised once the
        // group's `join_all` has settled every sibling. MOD-125 M3 D4: a stopped candidate moves
        // `stopped -> running` on its own row (same row and attempt, no retry spent).
        self.move_step(
            stage.run.id,
            stage.step.id,
            stage.step.status,
            StepStatus::Running,
            started_at,
        )
        .await?;
        self.step_started(stage.run, stage.step.id);
        let mut trees = None;
        let mut captured = false;
        match self.candidate_live(&stage, &mut trees, &mut captured).await {
            Ok(()) => Ok(None),
            Err(err) => {
                // Plan D78's capture still runs: it releases a `shared_serialized` guard a sibling
                // in this `join_all` may be waiting on (it records commits; it settles nothing).
                if let (Some(trees), false) = (&trees, captured) {
                    self.release_trees(stage.step, trees).await;
                }
                // MOD-42 I-6: no `fail_candidate` for a cancel. D4: nor for a lost fence, whose
                // error `fail_candidate` would otherwise swallow while writing on a stranger's run.
                if matches!(err, EngineError::Cancelled { .. }) || is_fenced(&err) {
                    return Err(err);
                }
                let refused = match &err {
                    EngineError::EnvFiles { provider, files } => {
                        Some(RunFailure::EnvFilesRefused {
                            provider: provider.clone(),
                            files: files.clone(),
                        })
                    }
                    _ => None,
                };
                let moved = self
                    .fail_candidate(
                        stage.run,
                        stage.phase,
                        stage.step,
                        &failure_text(&stage.phase.name, &err),
                    )
                    .await?;
                // Review M3: a row another process already moved (plan D17) is not this call's,
                // so its refusal is not folded into the run's failure either.
                Ok(refused.filter(|_| moved))
            }
        }
    }

    /// Plan D78's best-effort capture: its commits are recorded when it answers, and every failure
    /// — the isolator's or the write's — is logged, because the candidate is failing already.
    pub(super) async fn release_trees(&self, step: &RunStep, trees: &[RunStepTree]) {
        match self
            .place_held(step.run_id)
            .await
            .trees
            .capture(step.id, trees)
            .await
        {
            Ok(after) => {
                if let Err(err) = self
                    .parts
                    .store
                    .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
                    .await
                {
                    tracing::warn!(step = %step.id, %err, "a failed candidate's commits were not recorded");
                }
            }
            Err(err) => {
                tracing::warn!(step = %step.id, %err, "a failed candidate's trees were not captured");
            }
        }
    }

    /// The live half of [`run_candidate`](Self::run_candidate). `trees` is set the moment `prepare`
    /// answered and `captured` the moment `capture` did, so the caller knows what to release.
    pub(super) async fn candidate_live(
        &self,
        stage: &CandidateStage<'_>,
        trees: &mut Option<Vec<RunStepTree>>,
        captured: &mut bool,
    ) -> Result<(), EngineError> {
        let CandidateStage {
            run,
            snapshot,
            phase,
            step,
            prompt,
            base,
            persona,
            reads_verdict,
            live_siblings,
        } = *stage;
        let item = Self::item_of(run)?;

        // MOD-125 M3 D4: a candidate stopped with session rows reopens its trees and its log
        // ([`Self::resumed_member`]); one stopped before its recorder opened walks from stage 2
        // again, as a pending one does (its tree is still at the group's base).
        let events = if step.status == StepStatus::Stopped {
            self.parts
                .store
                .step_events(step.id)
                .await?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let (rows, cwd, extra_dirs, started_at, start, opening) = if events.is_empty() {
            // `drive_group` assembles the prompt whenever a member has no session row, and a
            // log only grows, so this member's is there.
            let prompt = prompt.ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: format!(
                    "candidate {} has no session row, but its group assembled no prompt",
                    step.id
                ),
            })?;
            // -- stage 2: prepare, from the group's base (plan D54(a)) ------------------------
            let place = self.place_of(run).await?;
            let prepared = place
                .trees
                .prepare(
                    run.id,
                    step.id,
                    &run.repo_scope,
                    phase.isolation,
                    Some(FanoutSlot {
                        index: step.fanout_index,
                        width: phase.fan_out,
                        base,
                    }),
                )
                .await?;
            self.note_copy_on_target(run, &place, phase.isolation, step.id)
                .await?;
            drop(place);
            // The candidate's own clock starts here, not at its `running` move: a
            // `shared_serialized` `prepare` waits on the per-repo lock until the sibling before it
            // is captured, and a deadline that counted that wait would charge the last sibling
            // for every session ahead of it. `run_step.started_at` keeps the `running` instant.
            let started_at = self.now();
            let rows: Vec<_> = prepared
                .trees
                .iter()
                .map(|tree| tree.tree.clone())
                .collect();
            *trees = Some(rows.clone());
            self.parts
                .store
                .upsert_step_tree(StepFence::Lease(self.parts.owner), step.id, &rows)
                .await?;
            // MOD-145 P15 (F2 O-L3): a repo-less candidate records its session folder, as
            // `walk_live_step` does.
            if rows.is_empty() {
                self.parts
                    .store
                    .set_isolation_path(
                        StepFence::Lease(self.parts.owner),
                        step.id,
                        &prepared.cwd.to_string_lossy(),
                    )
                    .await?;
            }
            // MOD-145 P7: a folder has no commit row.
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

            // -- stage 3: the group's one prompt (plan D58) ------------------------------------
            // MOD-127 M2 R2: the prompt is the group's, assembled for its first pending member, but
            // `mcp_choices` is what *this* candidate's own agent launches (`drive_once` plans each
            // by its own caps), so the record is rewritten per candidate; `env_choices` with it
            // (MOD-127 M3 D10), from the same secrets fetch.
            let mut record = prompt.trim.clone();
            (record.mcp_choices, record.env_choices) =
                Box::pin(self.toolbox_choices(run, snapshot, step, phase)).await?;
            let trim = record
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
            (
                rows,
                prepared.cwd,
                prepared.extra_dirs,
                started_at,
                RecorderStart::Prompt(prompt),
                SessionOpening::Fresh(&prompt.text),
            )
        } else {
            let (rows, cwd, extra_dirs, opening) =
                Box::pin(self.resumed_member(run, snapshot, step, phase, item, &events, trees))
                    .await?;
            (
                rows,
                cwd,
                extra_dirs,
                self.now(),
                RecorderStart::Tail(events),
                opening,
            )
        };

        // -- stage 4: this candidate's own session (plan D68) ---------------------------------
        let key = SessionKey::of(step);
        let (mut recorder, cap_batch) = self.open_recorder(run, step, start).await?;
        // MOD-37 M4 D1: what is left of the candidate's own deadline (from its `prepare`, D48,
        // or from its resume, MOD-125 M3 D4).
        let deadline = self.deadline_at(phase, started_at);
        let Driven {
            result,
            cut: deadline_cut,
        } = match self
            .drive_once(
                run,
                Some(snapshot),
                step,
                phase,
                persona,
                &key,
                &opening,
                cwd.clone(),
                extra_dirs,
                deadline,
                live_siblings,
                &mut recorder,
            )
            .await
        {
            Ok(driven) => driven,
            Err(refused) => {
                let finished = recorder.finish().await;
                return Err(refused_over_finish(refused, finished, run.id, step.id));
            }
        };
        let cap_breach = recorder.finish().await?.cap_breach;
        if let Ok(done) = &result {
            self.parts
                .sink
                .after_done(item, step, phase, &key, done)
                .await?;
        }
        let verify = self
            .verify(VerifyStage {
                run,
                step,
                phase,
                trees: &rows,
                started_at,
                session_cwd: &cwd,
                result: &result,
                deadline_cut,
            })
            .await?;

        // -- stage 5: settle on the candidate's own terms (plan D48) ---------------------------
        let after = self
            .place_of(run)
            .await?
            .trees
            .capture(step.id, &rows)
            .await?;
        *captured = true;
        self.parts
            .store
            .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
            .await?;
        let output = self.output_of(item, phase, step.id).await?;
        let now = self.now();
        // `verify_outcome: None`: a candidate's verify is the prefilter's to read (plan D49), not
        // its settle's — a `fail` here would make criterion 9's surviving candidate unselectable.
        let settled = gate::settle(&SettleInput {
            driver: &result,
            cap_breach,
            cap_batch,
            started_at,
            now,
            deadline_seconds: phase.deadline_seconds,
            deadline_cut,
            output: output.as_ref(),
            verify_outcome: None,
            reads_verdict,
            unmerged: None,
        });
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    usage: None,
                    trim_record: None,
                    // The **real** outcome, which is what the prefilter reads.
                    verify_outcome: verify.as_ref().map(|report| report.outcome),
                    verify_exit_code: verify.as_ref().and_then(|report| report.exit_code),
                    finished_at: now,
                },
            )
            .await?;
        match settled {
            Settle::Ok { note } => {
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                if let Some(note) = note {
                    self.note(item, note, Some(step.id), now).await?;
                }
                Ok(())
            }
            Settle::Failed(failure) => {
                self.fail_candidate(run, phase, step, &failure.to_string())
                    .await?;
                Ok(())
            }
            // Plan D64 refuses `fan_out > 1` on `review` at resolution, so no candidate reads a
            // verdict; were one to, a rejection is still not a candidate's to act on.
            Settle::Rejected { verdict_line } => {
                self.fail_candidate(run, phase, step, &verdict_line).await?;
                Ok(())
            }
        }
    }

    /// One candidate `running -> failed`, with the reason as an `item_note` naming it (plan D48).
    /// A step another process already moved is left alone and gets no note (plan D17).
    ///
    /// `true` when this call moved the row, as [`fail_hard`](Self::fail_hard) answers (MOD-89
    /// review M3): [`run_candidate`](Self::run_candidate) reports an env-file refusal to the
    /// group's fold only then, so a lost compare-and-set never ends a run that is not this
    /// call's to end. The other callers keep their behaviour and ignore it.
    pub(super) async fn fail_candidate(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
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
        let Some(item) = run.item_id else {
            return Ok(true);
        };
        self.note(
            item,
            format!(
                "fan-out candidate {} of `{}` attempt {}: {reason}",
                step.fanout_index, phase.name, step.attempt
            ),
            Some(step.id),
            now,
        )
        .await?;
        Ok(true)
    }

    // -- divided nodes: admission and parts (MOD-139 M2 D2, D4, D5, D7, D8) --------------------

    /// MOD-139 M2 D2: `Cursor::Run` on a planner row. The planner runs admission, not a session:
    /// the row moves `pending -> running` (the existing CAS; `pending -> done` is illegal) and
    /// [`Self::admit_parts`] writes the plan, the part rows and the planner's `done` in one store
    /// transaction. A move that finds the row moved is plan D144's `StaleWrite`.
    pub(super) async fn admit_planner(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        planner: RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-125 M3 D4: a stopped planner (admission never committed, so it has no part rows)
        // moves `stopped -> running` and admits, as recovery does.
        self.move_step(
            run.id,
            planner.id,
            planner.status,
            StepStatus::Running,
            self.now(),
        )
        .await?;
        Box::pin(self.admit_parts(run, snapshot, node, &planner)).await
    }

    /// MOD-139 M2 D2 on a `running` planner row (also D14's recovery entry, T4): the node's
    /// default parts admitted as the run's next plan revision.
    ///
    /// In order: the admission refusal ([`crate::divide::admission_refusal`], D7, D8, D10, D5),
    /// which fails the planner and the run ([`Self::refuse_admission`]); stage 1's walk over the
    /// node's candidates and **every part's agent picked before any write** (`admit_indices`'
    /// rule): a part's named agent when the walk left it eligible, with the part's model or the
    /// candidate's, else the selector's choice with D60's substitution note (blueprint P-17), and
    /// no choice at all is plan D62's refusal after the planner moves `running -> failed`; the
    /// primary's HEAD per repo ([`Isolator::base`]) as `base_refs`, or a `pull_request` run's run
    /// branches (MOD-133 M3 D2, [`Self::run_branch_base`]), which the parts and integrate start
    /// from; then `admit_plan`. A store or
    /// isolator error propagates with the planner still `running`: admission never ran (D14).
    pub(super) async fn admit_parts(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        planner: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let Some(divide) = node.divide.as_ref() else {
            return Err(EngineError::Snapshot {
                run: run.id,
                reason: format!("planner node `{}` carries no divide block", node.name),
            });
        };
        let steps = self.parts.store.run_steps(run.id).await?;
        let plans = self.parts.store.run_plans(run.id).await?;
        let revision = plans
            .iter()
            .map(|plan| plan.revision)
            .max()
            .map_or(0, |highest| highest.saturating_add(1));
        let mut parts = divide.default_parts.clone();
        parts.sort_by_key(|part| part.position);
        if let Some(failure) = crate::divide::admission_refusal(snapshot, node, &parts) {
            return Box::pin(self.refuse_admission(run, planner, failure))
                .await
                .map(Some);
        }

        let walk = self.stage_one(run, snapshot, node).await?;
        let mut picks = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            let index = i32::try_from(index).unwrap_or(i32::MAX);
            let named = part.agent_id.and_then(|agent| {
                walk.eligible
                    .iter()
                    .find(|candidate| candidate.agent_id == agent)
            });
            let pick = match named {
                Some(candidate) => (
                    SnapshotCandidate {
                        model: part
                            .model
                            .clone()
                            .unwrap_or_else(|| candidate.model.clone()),
                        ..candidate.clone()
                    },
                    false,
                ),
                None => {
                    let Some(chosen) = self
                        .parts
                        .selector
                        .select(node, &walk.eligible, index)
                        .cloned()
                    else {
                        self.move_step(
                            run.id,
                            planner.id,
                            StepStatus::Running,
                            StepStatus::Failed,
                            self.now(),
                        )
                        .await?;
                        return self.refuse_no_candidate(run, node, &walk).await.map(Some);
                    };
                    (chosen, true)
                }
            };
            picks.push((index, pick));
        }

        let base = match self.run_branch_base(run, snapshot).await? {
            Some(base) => base,
            None => {
                self.place_of(run)
                    .await?
                    .trees
                    .base(&run.repo_scope)
                    .await?
            }
        };
        let base_refs = serde_json::to_value(&base).map_err(|err| EngineError::Snapshot {
            run: run.id,
            reason: format!("the base refs do not serialise: {err}"),
        })?;
        let base_position = crate::divide::next_base_position(snapshot, &steps, &plans);
        let divided = crate::divide::divided_name(node);
        let mut rows = Vec::with_capacity(parts.len());
        for (part, (index, (chosen, selected))) in parts.iter().zip(picks) {
            if selected {
                self.note_substitution(run, node, 1, index, &chosen, &walk)
                    .await?;
            }
            rows.push(NewRunStep {
                id: StepId::new(),
                run_id: run.id,
                position: base_position.saturating_add(index),
                attempt: 1,
                fanout_index: 0,
                phase_name: crate::divide::part_phase_name(divided, &part.key, revision),
                agent_id: Some(chosen.agent_id),
                model: Some(chosen.model),
                role: StepRole::Part,
                parent_step_id: Some(planner.id),
                node_key: Some(crate::divide::part_node_key(divided, &part.key)),
            });
        }
        let body = crate::divide::plan_body(&parts);
        let digest = crate::divide::plan_digest(&body);
        self.parts
            .store
            .admit_plan(
                StepFence::Lease(self.parts.owner),
                PlanAdmission {
                    run_id: run.id,
                    planner_step_id: planner.id,
                    plan: PlanToAdmit::New(NewRunPlan {
                        id: RunPlanId::new(),
                        run_id: run.id,
                        revision,
                        planner_step_id: planner.id,
                        scope: node.plan_scope.unwrap_or(PlanScope::Parts),
                        base_position,
                        body,
                        digest,
                    }),
                    base_refs,
                    parts: rows,
                    at: self.now(),
                },
            )
            .await?;
        Ok(None)
    }

    /// MOD-139 M2 D2 (blueprint P-8): an admission refusal, `refuse_prompt`'s shape. Every one is
    /// a deterministic configuration fault, so there is no retry and no `fails` edge: the planner
    /// moves `running -> failed`, then [`Self::block_and_fail`] (the item `open -> blocked`, the
    /// sentence as its note, the run failed and cleaned up).
    pub(super) async fn refuse_admission(
        &self,
        run: &Run,
        planner: &RunStep,
        failure: RunFailure,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        self.move_step(
            run.id,
            planner.id,
            StepStatus::Running,
            StepStatus::Failed,
            now,
        )
        .await?;
        self.block_and_fail(run, &failure, Some(planner.id), now)
            .await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(planner.position),
            failure: Some(failure),
        })
    }

    /// MOD-139 M2 D4: `Cursor::Parts`, one round of a divided node's parts.
    ///
    /// The latest planner row at the node (`done`, else nothing to do); D6's retry rows
    /// ([`part_retries`]: every latest part that failed with an attempt left gets its next
    /// attempt at its own position, unless some part is out of attempts, which is the divided
    /// step's failure and [`Self::settle_exhausted_part`]'s); its `pending` latest parts in
    /// position order (MOD-125 M3 D4: after its `stopped` ones, each resumed on its own row by
    /// [`Self::part_live`]), and its admitted plan with the `base_refs` the parts branch from.
    /// The run's secrets once, as `drive_group` reads them; a refusal fails every pending part and
    /// the run. Then every pending part through [`Self::run_part`], at most
    /// [`crate::divide::parts_width`] at once (`buffer_unordered`, so the run's session cap sees
    /// every part); each future is boxed (the stack rule, ANA-33 §9). Once a part answers a cancel,
    /// a fenced write, another error or a refusal, no further part is pulled and the ones in flight
    /// drain (R1, F-7). A cancel or a fenced write is raised once every pulled part settled
    /// (`group_error`), the unpulled ones left `pending` for the cancel's settlement or the
    /// adopter. A deterministic pre-session refusal ([`PartOutcome::Refused`]) ends the run with
    /// the first one in part position order, after every pulled part settled (blueprint P-11), and
    /// the unpulled parts are `cancelled` ([`Self::cancel_parts`]). Under `shared_serialized` the
    /// primary checkout is reset to `base_refs` after the round's last part (D4): parts never land,
    /// so no later node starts from a part's commit.
    pub(super) async fn drive_parts(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
    ) -> Result<Option<Rest>, EngineError> {
        let mut steps = self.parts.store.run_steps(run.id).await?;
        let Some(planner) = latest_at(&steps, node.position)
            .filter(|row| row.role == StepRole::Planner && row.status == StepStatus::Done)
            .cloned()
        else {
            return Ok(None);
        };
        // MOD-139 M2 D6 (T4): the retry rows this round owes, before its pending parts are read.
        let retries = part_retries(&steps, planner.id, node.retry_limit);
        if !retries.is_empty() {
            for retry in retries {
                self.parts.store.create_step(retry).await?;
            }
            steps = self.parts.store.run_steps(run.id).await?;
        }
        // MOD-125 M3 D4: the round's members, every `stopped` part (resumed on its own row) before
        // every `pending` one, each in position order. A round runs at most `parts_width` at once,
        // one under `shared_serialized`, so there a stopped part runs to its capture before a
        // pending sibling's `prepare` resets the shared checkout.
        let latest = crate::divide::latest_parts(&steps, planner.id);
        let members: Vec<RunStep> = latest
            .iter()
            .filter(|part| part.status == StepStatus::Stopped)
            .chain(
                latest
                    .iter()
                    .filter(|part| part.status == StepStatus::Pending),
            )
            .map(|part| (*part).clone())
            .collect();
        if members.is_empty() {
            return Ok(None);
        }
        let plan = self
            .parts
            .store
            .run_plans(run.id)
            .await?
            .into_iter()
            .filter(|plan| {
                plan.planner_step_id == planner.id && plan.status == PlanStatus::Admitted
            })
            .max_by_key(|plan| plan.revision)
            .ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: format!("planner step {} is done with no admitted plan", planner.id),
            })?;
        let (base, planned) = plan_parts(run.id, &plan)?;
        let width_of_plan = i32::try_from(planned.len()).unwrap_or(i32::MAX);

        // MOD-10 D11, D13 at a parts round, as at `drive_group`: one resolution for the round.
        if let Err(cause) = Box::pin(self.secrets_ready(run)).await? {
            let failure = RunFailure::SecretsRefused { cause };
            let now = self.now();
            for step in &members {
                // MOD-125 M3 D4: a stopped part moves from `stopped`.
                self.move_step(run.id, step.id, step.status, StepStatus::Running, now)
                    .await?;
                self.fail_part(run, node, step, &failure.to_string())
                    .await?;
            }
            self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
                .await?;
            self.cleanup_walk(run.id).await?;
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(node.position),
                failure: Some(failure),
            }));
        }

        let mut stages = Vec::with_capacity(members.len());
        for step in &members {
            let key = step
                .node_key
                .as_deref()
                .and_then(crate::divide::part_key)
                .unwrap_or_default();
            let part = planned.iter().find(|part| part.key == key).ok_or_else(|| {
                EngineError::Snapshot {
                    run: run.id,
                    reason: format!("part step {} names no part of plan {}", step.id, plan.id),
                }
            })?;
            stages.push(PartStage {
                run,
                snapshot,
                node,
                step,
                part,
                // D7: `local` takes no slot (the real isolator refuses one there).
                slot: (node.isolation != Isolation::Local).then_some(FanoutSlot {
                    index: step.position.saturating_sub(plan.base_position),
                    width: width_of_plan,
                    base: &base,
                }),
            });
        }
        // `buffer_unordered`'s shape, written out: at most `width` part futures in flight, each
        // boxed at its push (the stack rule), the next one pushed as one settles.
        //
        // MOD-139 M2 R1 (F-7), `WalkEnd::admits`' rule for a round: once a part answers anything
        // but `Settled` (a cancel, a lost fence, another error, or a refusal that ends the run),
        // the round pulls no further part and only drains the ones in flight. A part pulled after
        // a lost fence would move `pending -> running` on a run another process adopted and
        // prepare a real tree there; after a cancel or a refusal it would spend a session the run
        // never uses. The parts never pulled stay `pending`.
        let width = crate::divide::parts_width(snapshot, &steps, node);
        let width = usize::try_from(width).unwrap_or(1).max(1);
        let mut queue = stages.into_iter();
        let mut running = futures::stream::FuturesUnordered::new();
        for stage in queue.by_ref().take(width) {
            running.push(Box::pin(self.run_part(stage)));
        }
        let mut settled = Vec::with_capacity(members.len());
        let mut stopped = false;
        while let Some(outcome) = futures::StreamExt::next(&mut running).await {
            stopped |= !matches!(outcome, Ok(PartOutcome::Settled));
            settled.push(outcome);
            if !stopped && let Some(stage) = queue.next() {
                running.push(Box::pin(self.run_part(stage)));
            }
        }
        let unpulled: Vec<&RunStep> = queue.map(|stage| stage.step).collect();

        let mut errors = Vec::new();
        let mut refusals = Vec::new();
        for outcome in settled {
            match outcome {
                Ok(PartOutcome::Settled) => {}
                Ok(PartOutcome::Refused {
                    step,
                    text,
                    failure,
                    block,
                }) => {
                    let position = members
                        .iter()
                        .find(|part| part.id == step)
                        .map_or(i32::MAX, |part| part.position);
                    refusals.push((position, step, text, failure, block));
                }
                Err(err) => errors.push(Err(err)),
            }
        }
        if let Some(err) = group_error(run.id, errors) {
            return Err(err);
        }
        refusals.sort_by_key(|(position, ..)| *position);
        if let Some((_, step, text, failure, block)) = refusals.into_iter().next() {
            // R1 (F-7): the parts the stop left unpulled end with the run, before its last write.
            self.cancel_parts(run, node, &unpulled).await?;
            let now = self.now();
            match (block, &failure) {
                (true, Some(failure)) => {
                    self.block_and_fail(run, failure, Some(step), now).await?;
                }
                _ => {
                    self.end_run(run.id, RunStatus::Failed, Some(&text), now)
                        .await?;
                    self.cleanup_walk(run.id).await?;
                }
            }
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(node.position),
                failure,
            }));
        }

        if node.isolation == Isolation::SharedSerialized {
            let mut last = None;
            for step in members.iter().rev() {
                let trees = self.parts.store.step_trees(step.id).await?;
                if !trees.is_empty() {
                    last = Some((step.id, trees));
                    break;
                }
            }
            if let Some((step, trees)) = last {
                let report = self.place_of(run).await?.trees.reset(step, &trees).await?;
                if !report.refused.is_empty() {
                    let reasons = report
                        .refused
                        .iter()
                        .map(|(_, reason)| reason.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(EngineError::Isolate(IsolateError::Refused(reasons)));
                }
            }
        }
        Ok(None)
    }

    /// MOD-139 M2 D4: one part's stages 2 to 5, `run_candidate`'s shape. The `pending -> running`
    /// move (plan D144's `StaleWrite` raised once the round settled), then [`Self::part_live`].
    /// A part whose trees were prepared and not captured is captured best-effort on the way out
    /// (plan D78: a `shared_serialized` guard is released only at `capture`). An error past the
    /// move fails **this part** — never its siblings and never the run — except a cancel or a lost
    /// fence, which settle nothing (MOD-42 I-6, D4).
    pub(super) async fn run_part(&self, stage: PartStage<'_>) -> Result<PartOutcome, EngineError> {
        // R1 (F-7): a cancel (or the walk's cut) read before the move leaves the part `pending`,
        // as `drive_once`'s own read would only after a prepare and a prompt.
        if self.cancel_read(stage.run.id, &self.session_control(stage.run.id)) {
            return Err(EngineError::Cancelled { run: stage.run.id });
        }
        // MOD-125 M3 D4: a stopped part moves `stopped -> running` on its own row.
        self.move_step(
            stage.run.id,
            stage.step.id,
            stage.step.status,
            StepStatus::Running,
            self.now(),
        )
        .await?;
        self.step_started(stage.run, stage.step.id);
        let mut trees = None;
        let mut captured = false;
        let outcome = self.part_live(&stage, &mut trees, &mut captured).await;
        // Blueprint §1.10: uncaptured trees are released on every way out, a `Settled` refusal
        // whose row another writer moved included (`run_candidate`'s rule); a part that ran to
        // its end has `captured` set and releases nothing here.
        if let (Some(trees), false) = (&trees, captured) {
            self.release_trees(stage.step, trees).await;
        }
        match outcome {
            Ok(outcome) => Ok(outcome),
            Err(err) if matches!(err, EngineError::Cancelled { .. }) || is_fenced(&err) => Err(err),
            Err(err) => {
                self.fail_part(
                    stage.run,
                    stage.node,
                    stage.step,
                    &failure_text(&stage.step.phase_name, &err),
                )
                .await?;
                Ok(PartOutcome::Settled)
            }
        }
    }

    /// The live half of [`Self::run_part`] (`candidate_live`'s shape minus verify, gate and
    /// landing: a part never reconciles into the primary tree, ANA-33 §7.4). `trees` is set the
    /// moment `prepare` answered and `captured` the moment `capture` did.
    ///
    /// The part's own stage 3 (D10): its prompt carries the internal `part` section, reads
    /// whether a sibling is live (D13) once, before it is assembled, and is recorded per part.
    /// The deterministic pre-session refusals — a prepare refusal, a missing input, the
    /// assembler's or the persona's refusal, a scrub refusal and an env-file refusal — fail the
    /// part with the sentence and answer [`PartOutcome::Refused`], which ends the run (not a part
    /// retry). The part is `done` when its session ends well and the plain-step artefact test
    /// holds; `failed` on its own terms otherwise (retried by T4's next round).
    pub(super) async fn part_live(
        &self,
        stage: &PartStage<'_>,
        trees: &mut Option<Vec<RunStepTree>>,
        captured: &mut bool,
    ) -> Result<PartOutcome, EngineError> {
        let PartStage {
            run,
            snapshot,
            node,
            step,
            part,
            slot,
        } = *stage;
        let item = Self::item_of(run)?;
        let name = step.phase_name.as_str();

        // MOD-125 M3 D4: a part stopped with session rows reopens its trees and its log
        // ([`Self::resumed_member`]); one stopped before its recorder opened walks from stage 2
        // again, as a pending one does (its tree is still at the plan's `base_refs`).
        let events = if step.status == StepStatus::Stopped {
            self.parts
                .store
                .step_events(step.id)
                .await?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut assembled = None;
        let (rows, cwd, extra_dirs, started_at, live, persona, start, opening) = if events
            .is_empty()
        {
            // -- stage 2: prepare, from the plan's `base_refs` (D4) --------------------------------
            let place = self.place_of(run).await?;
            let prepared = match place
                .trees
                .prepare(run.id, step.id, &run.repo_scope, node.isolation, slot)
                .await
            {
                Ok(prepared) => prepared,
                Err(err @ IsolateError::Refused(_)) => {
                    let text = failure_text(name, &EngineError::Isolate(err));
                    return self.refuse_part(run, node, step, text, None, false).await;
                }
                Err(err) => return Err(err.into()),
            };
            self.note_copy_on_target(run, &place, node.isolation, step.id)
                .await?;
            drop(place);
            let started_at = self.now();
            let rows: Vec<RunStepTree> = prepared
                .trees
                .iter()
                .map(|tree| tree.tree.clone())
                .collect();
            *trees = Some(rows.clone());
            self.parts
                .store
                .upsert_step_tree(StepFence::Lease(self.parts.owner), step.id, &rows)
                .await?;
            // MOD-145 P15 (F2 O-L3): a repo-less part records its session folder, as
            // `walk_live_step` does.
            if rows.is_empty() {
                self.parts
                    .store
                    .set_isolation_path(
                        StepFence::Lease(self.parts.owner),
                        step.id,
                        &prepared.cwd.to_string_lossy(),
                    )
                    .await?;
            }
            // MOD-145 P7: a folder has no commit row.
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

            // -- stage 3: the part's own prompt (D10, D13) ------------------------------------------
            let live =
                crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
            let prompt = match self
                .assemble_prompt(run, snapshot, step, node, item, Some(part), live, None)
                .await?
            {
                Ok(prompt) => prompt,
                Err(StageThree::MissingInput(kind)) => {
                    let failure = RunFailure::MissingInput(kind);
                    let text = failure.to_string();
                    return self
                        .refuse_part(run, node, step, text, Some(failure), false)
                        .await;
                }
                Err(StageThree::Refused(err)) => {
                    let failure = RunFailure::PromptRefused {
                        phase: name.to_owned(),
                        reason: err.to_string(),
                    };
                    let text = failure.to_string();
                    return self
                        .refuse_part(run, node, step, text, Some(failure), true)
                        .await;
                }
                Err(StageThree::NoPersona(refusal)) => {
                    let failure = RunFailure::PromptRefused {
                        phase: name.to_owned(),
                        reason: refusal.to_string(),
                    };
                    let text = failure.to_string();
                    return self
                        .refuse_part(run, node, step, text, Some(failure), true)
                        .await;
                }
            };
            let persona = snapshot
                .persona_for(node)
                .map_err(|refusal| EngineError::Snapshot {
                    run: run.id,
                    reason: refusal.to_string(),
                })?;
            let trim = match prompt.trim.to_value(self.parts.scrubber) {
                Ok(trim) => trim,
                Err(unmasked) => {
                    let failure = RunFailure::scrub_refused(name, &unmasked);
                    let text = failure.to_string();
                    return self
                        .refuse_part(run, node, step, text, Some(failure), false)
                        .await;
                }
            };
            self.parts
                .store
                .set_step_prompt(
                    StepFence::Lease(self.parts.owner),
                    step.id,
                    &prompt.digest,
                    &trim,
                )
                .await?;
            let prompt: &AssembledPrompt = assembled.insert(prompt);
            (
                rows,
                prepared.cwd,
                prepared.extra_dirs,
                started_at,
                live,
                persona,
                RecorderStart::Prompt(prompt),
                SessionOpening::Fresh(&prompt.text),
            )
        } else {
            let (rows, cwd, extra_dirs, opening) =
                Box::pin(self.resumed_member(run, snapshot, step, node, item, &events, trees))
                    .await?;
            let live =
                crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
            // MOD-26 D12: the part's stage 3 passed when it first ran, on the same snapshot.
            let persona = snapshot
                .persona_for(node)
                .map_err(|refusal| EngineError::Snapshot {
                    run: run.id,
                    reason: refusal.to_string(),
                })?;
            (
                rows,
                cwd,
                extra_dirs,
                self.now(),
                live,
                persona,
                RecorderStart::Tail(events),
                opening,
            )
        };

        // -- stage 4: the part's own session (D4: `<divided>/<key>` keys it) -------------------
        let key = SessionKey::of(step);
        let (mut recorder, cap_batch) = self.open_recorder(run, step, start).await?;
        let deadline = self.deadline_at(node, started_at);
        let Driven {
            result,
            cut: deadline_cut,
        } = match self
            .drive_once(
                run,
                Some(snapshot),
                step,
                node,
                persona,
                &key,
                &opening,
                cwd.clone(),
                extra_dirs,
                deadline,
                live,
                &mut recorder,
            )
            .await
        {
            Ok(driven) => driven,
            Err(refused) => {
                let finished = recorder.finish().await;
                let err = refused_over_finish(refused, finished, run.id, step.id);
                // MOD-89 (blueprint P-11): deterministic until a human removes the files.
                if let EngineError::EnvFiles { provider, files } = &err {
                    let failure = RunFailure::EnvFilesRefused {
                        provider: provider.clone(),
                        files: files.clone(),
                    };
                    let text = failure.to_string();
                    return self
                        .refuse_part(run, node, step, text, Some(failure), false)
                        .await;
                }
                return Err(err);
            }
        };
        let cap_breach = recorder.finish().await?.cap_breach;
        if let Ok(done) = &result {
            self.parts
                .sink
                .after_done(item, step, node, &key, done)
                .await?;
        }

        // -- stage 5: settle on the part's own terms; no verify, no gate, no landing (D4) ------
        let after = self
            .place_of(run)
            .await?
            .trees
            .capture(step.id, &rows)
            .await?;
        *captured = true;
        self.parts
            .store
            .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
            .await?;
        let output = self.output_of(item, node, step.id).await?;
        let now = self.now();
        let settled = gate::settle(&SettleInput {
            driver: &result,
            cap_breach,
            cap_batch,
            started_at,
            now,
            deadline_seconds: node.deadline_seconds,
            deadline_cut,
            output: output.as_ref(),
            verify_outcome: None,
            reads_verdict: false,
            unmerged: None,
        });
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    usage: None,
                    trim_record: None,
                    verify_outcome: None,
                    verify_exit_code: None,
                    finished_at: now,
                },
            )
            .await?;
        match settled {
            Settle::Ok { note } => {
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                if let Some(note) = note {
                    self.note(item, note, Some(step.id), now).await?;
                }
            }
            Settle::Failed(failure) => {
                self.fail_part(run, node, step, &failure.to_string())
                    .await?;
            }
            Settle::Rejected { verdict_line } => {
                self.fail_part(run, node, step, &verdict_line).await?;
            }
        }
        Ok(PartOutcome::Settled)
    }

    /// MOD-139 M2 R1 (F-7): the `pending` parts a round stopped before pulling, once a refusal
    /// ends the run: each `pending -> cancelled` with the cut's note naming the divided node
    /// ([`Self::cancel_unsettled`]'s words), so none is left `pending` under the `failed` run. A
    /// row another writer moved first is skipped.
    pub(super) async fn cancel_parts(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        parts: &[&RunStep],
    ) -> Result<(), EngineError> {
        let now = self.now();
        for part in parts {
            if !self
                .parts
                .store
                .transition_step(part.id, StepStatus::Pending, StepStatus::Cancelled, now)
                .await?
            {
                continue;
            }
            if let Some(item) = run.item_id {
                self.note(
                    item,
                    format!(
                        "step `{}` attempt {} cancelled: the run ended at `{}`",
                        part.phase_name,
                        part.attempt,
                        crate::divide::divided_name(node)
                    ),
                    Some(part.id),
                    now,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// A deterministic pre-session refusal of one part (blueprint P-11): the part fails with
    /// `text` as its note, and the round ends the run on it. A row another process already moved
    /// (plan D17) is not this call's, so its refusal ends nothing: [`PartOutcome::Settled`], as
    /// `run_candidate` keeps a lost refusal out of the run's failure (review M3).
    pub(super) async fn refuse_part(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        step: &RunStep,
        text: String,
        failure: Option<RunFailure>,
        block: bool,
    ) -> Result<PartOutcome, EngineError> {
        if !self.fail_part(run, node, step, &text).await? {
            return Ok(PartOutcome::Settled);
        }
        Ok(PartOutcome::Refused {
            step: step.id,
            text,
            failure,
            block,
        })
    }

    /// One part `running -> failed`, with the reason as an `item_note` naming the part (D4: never
    /// "fan-out candidate"). A row another process already moved is left alone and gets no note
    /// (plan D17); `true` when this call moved it.
    pub(super) async fn fail_part(
        &self,
        run: &Run,
        node: &SnapshotPhase,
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
        let Some(item) = run.item_id else {
            return Ok(true);
        };
        let key = step
            .node_key
            .as_deref()
            .and_then(crate::divide::part_key)
            .unwrap_or(&step.phase_name);
        self.note(
            item,
            format!(
                "part `{key}` of `{}` attempt {}: {reason}",
                crate::divide::divided_name(node),
                step.attempt
            ),
            Some(step.id),
            now,
        )
        .await?;
        Ok(true)
    }
}
