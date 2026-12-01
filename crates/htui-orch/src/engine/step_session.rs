//! A step's settle and cleanup, prompt assembly, phase specs, sessions, env files, `drive_once` and
//! row lookups.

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
    // -- plan D25's reconcile and plan D36's cleanup -------------------------------------------

    /// After a step reached `done` and before the walk advances: the winner into the primary tree
    /// (plan D25, ANA-2 `:975-988`).
    ///
    /// `Ok(None)` — carry on. `Ok(Some(rest))` — the run is parked, with the reason on the item.
    ///
    /// **Every error parks, including `Git` and `Io`** (blueprint H-2). The step is already `done`
    /// and `fail_hard` moves `running -> failed` only — `done -> failed` is illegal
    /// (`crates/htui-core/src/model/run.rs`) — so an escaped `?` would leave the run `running`
    /// with every step `done`, which `cursor` reads as `Finished` and the next pass would
    /// `finish_run(Done)` over an unmerged primary. A run parked with the sentence is also the
    /// better answer for a transient `index.lock` that outlived its three retries: nothing is
    /// lost, and the note tells the human what the tree is in.
    ///
    /// The trees are read back from rows rather than carried from stage 2 (plan D16): a step whose
    /// gate a human answered hours later is reconciled by a different call than the one that
    /// prepared it.
    ///
    /// **A parked run's resume verb is `Unblock`** (blueprint F-G, R-7): `AnswerGate` needs a step
    /// at `awaiting_approval` and every step here is `done`, so `Unblock`'s third case (`u`, MOD-4
    /// plan D161) resumes the run and retries the `reconcile`.
    ///
    /// `siblings` are the other candidates of a fan-out winner's slot, handed to the isolator so a
    /// `shared_serialized` checkout left at a sibling's commit may be moved to the winner's (plan
    /// D56); empty for a `fan_out = 1` step.
    ///
    /// MOD-133 M3 D3: a `pull_request` run's steps land onto its run branches
    /// ([`Isolator::reconcile_onto`] with [`RunBranches`]), never into the primary; any other run
    /// passes none, which is `reconcile`. A snapshot that does not decode parks too.
    pub(super) async fn reconcile_done_step(
        &self,
        run: &Run,
        step: &RunStep,
        siblings: &[StepId],
    ) -> Result<Option<Rest>, EngineError> {
        let trees = self.parts.store.step_trees(step.id).await?;
        let branches = match Self::snapshot_of(run) {
            Ok(snapshot) => Self::walk_run_branches(self.staged(run).await?, &snapshot),
            Err(err) => return Ok(Some(self.park_run(run, step, &err.to_string()).await?)),
        };
        let onto = (!branches.is_empty()).then_some(RunBranches {
            run: run.id,
            branches: &branches,
        });
        match self
            .place_of(run)
            .await?
            .trees
            .reconcile_onto(step.id, &trees, siblings, onto)
            .await
        {
            Ok(after) => {
                // ANA-2 `:987-988`: the winner's `after_hash` becomes the merge commit.
                self.parts
                    .store
                    .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
                    .await?;
                Box::pin(self.sync_folders(run, step, &trees)).await
            }
            Err(err) => {
                let bases = trees
                    .iter()
                    .map(|tree| format!("{}@{}", tree.repo_id, tree.base_ref))
                    .collect::<Vec<_>>()
                    .join(", ");
                let reason = if bases.is_empty() {
                    err.to_string()
                } else {
                    format!("{err} (before_hash: {bases})")
                };
                Ok(Some(self.park_run(run, step, &reason).await?))
            }
        }
    }

    /// MOD-145 P8, P13: a `done` step's folder copies go back to their sources once its git trees
    /// are merged ([`Isolator::sync_folders`], which answers nothing for a step without one), and
    /// each count is recorded on its tree row. A refusal (`folder_conflict`) writes nothing in any
    /// folder and parks the run with its sentence, the git merge already recorded; `Unblock`
    /// retries the reconcile, and with it the copy-back.
    pub(super) async fn sync_folders(
        &self,
        run: &Run,
        step: &RunStep,
        trees: &[RunStepTree],
    ) -> Result<Option<Rest>, EngineError> {
        let synced = match self
            .place_of(run)
            .await?
            .trees
            .sync_folders(step.id, trees)
            .await
        {
            Ok(synced) => synced,
            Err(IsolateError::Refused(reason)) => {
                return Ok(Some(self.park_run(run, step, &reason).await?));
            }
            Err(err) => return Ok(Some(self.park_run(run, step, &err.to_string()).await?)),
        };
        for folder in synced {
            self.parts
                .store
                .record_folder_sync(
                    StepFence::Lease(self.parts.owner),
                    step.id,
                    folder.repo,
                    i32::try_from(folder.files_changed).unwrap_or(i32::MAX),
                )
                .await?;
        }
        Ok(None)
    }

    /// Parks a run whose step is already `done`: run, then the note.
    ///
    /// Blueprint H-10's order with the step left alone — `gate::apply`'s park moves the step
    /// first because it is the thing being waited on, and here there is nothing to move.
    ///
    /// `run.failure` is **not** written: `finish_run` is the only writer of that column and the
    /// run is not finished. The reason is the `item_note`, which is where every other park's is
    /// (`gate.rs`'s `note_step`, blueprint H-9).
    pub(super) async fn park_run(
        &self,
        run: &Run,
        step: &RunStep,
        reason: &str,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        // MOD-138 M3 D3: a sibling may have parked the run first.
        self.park_the_run(run.id, now).await?;
        if let Some(item) = run.item_id {
            self.parts
                .store
                .add_note(NewNote {
                    id: NoteId::new(),
                    item_id: item,
                    body: format!(
                        "reconcile refused for step {} at position {}: {reason}; \
                         the step stays `done` and the run is parked",
                        step.id, step.position
                    ),
                    created_by: self.parts.user,
                    box_id: Some(self.parts.box_id),
                    via_step_id: Some(step.id),
                    created_at: now,
                })
                .await?;
        }
        Ok(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(step.position),
            failure: None,
        })
    }

    /// ANA-2 §4.6's cleanup, run-terminal and **never** at step end (invariant 6, `:994-1000`).
    ///
    /// Every step of the run, not just the last: a `shared_serialized` guard is released by
    /// `run_step_tree` row, and a step that never reached `capture` — a `fail_hard` path skips
    /// stage 5 entirely — is holding one nobody else will give back (T5, blueprint A-1, H-15).
    ///
    /// Cleanup failures are `warn`ed and never raised (plan D36): the run is already terminal when
    /// this runs, and a failed `rm` must not un-terminate it. No sweep retries a terminal run's
    /// cleanup, because the sweep adopts only `running` runs: `run_worker`'s manual `Cleanup`
    /// request is that retry (R-25, MOD-4 plan D177, admitted by
    /// [`crate::command::cleanup_enabled`]).
    ///
    /// `pub` because `htui`'s `run_worker` calls it directly for a run the worker did not end:
    /// the manual `Cleanup` request (R-25). MOD-138 M3 R1 (review finding 3): that retry also
    /// settles the rows, so a store error that stranded a `pending`, `running` or
    /// `awaiting_approval` row under the terminal run (the walk's cut writes, or a recovery's) is
    /// retried by the same request a human already uses for the trees. Each such row moves to
    /// `cancelled` with the cut's note (`Self::cancel_unsettled`, best-effort), and then the
    /// trees are cleaned up as ever. A run a walk of this engine holds open is only cleaned up
    /// (deferred beside a live sibling, A4): its rows are the walk's.
    ///
    /// # Errors
    /// The store's own refusals only, the first one once both halves ran. The isolator's are
    /// logged.
    pub async fn cleanup_run(&self, run: RunId) -> Result<(), EngineError> {
        if self.walks.is_open(run) {
            return self.cleanup_walk(run).await;
        }
        let row = self.run(run).await?;
        let settled = if row.status.is_terminal() {
            Box::pin(self.cancel_unsettled(&row, None)).await
        } else {
            Ok(())
        };
        let cleaned = self.cleanup_walk(run).await;
        settled.and(cleaned)
    }

    /// The cleanup every terminal path inside the engine owes (plan D36): MOD-138 M3 A4 defers it
    /// while a sibling is in flight, since `isolator.cleanup` removes every tree of the run and a
    /// terminal path inside one node's future would remove a live sibling's; the walk runs it
    /// once it drains ([`Self::settle_walk`]). Otherwise [`Self::cleanup_now`].
    pub(super) async fn cleanup_walk(&self, run: RunId) -> Result<(), EngineError> {
        if self.walks.defer_cleanup(run) {
            return Ok(());
        }
        self.cleanup_now(run).await
    }

    /// [`Self::cleanup_run`]'s body: every step's trees handed to `isolator.cleanup`.
    pub(super) async fn cleanup_now(&self, run: RunId) -> Result<(), EngineError> {
        let steps = self.parts.store.run_steps(run).await?;
        let mut trees = Vec::new();
        for step in &steps {
            trees.extend(self.parts.store.step_trees(step.id).await?);
        }
        if let Err(err) = self.place_held(run).await.trees.cleanup(run, &trees).await {
            tracing::warn!(
                %run,
                %err,
                "run-terminal cleanup failed; no sweep retries a terminal run's cleanup (milestone 6)"
            );
        }
        // MOD-44 P11: a driven run that ended gives its place on the target back. Every terminal
        // path of the engine reaches here; only an engine with target operations pays the read.
        if self.parts.targets.is_some() {
            let row = self.run(run).await?;
            // MOD-47 M3 D2: staged, so an enrolled worker's ended run gives its place back too.
            if row.status.is_terminal() && self.staged(&row).await? && !self.work_kept(&row).await?
            {
                self.release_run_host(run).await;
            }
        }
        Ok(())
    }

    /// Stage 3's hard failure: a required input resolved to no document, before a token was spent
    /// (`docs/ANA-2.md:412-414`).
    ///
    /// Plan D144: the walk moved the step to `running` itself, so [`Self::fail_hard`] answering
    /// `false` means another writer moved it since. That is plan D125's
    /// [`EngineError::StaleWrite`], not a re-derivation: the walk stops, and the run is neither
    /// failed nor cleaned up.
    pub(super) async fn fail_before_a_token(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
        kind: String,
    ) -> Result<Rest, EngineError> {
        let failure = RunFailure::MissingInput(kind);
        if !self.fail_hard(run, step, &failure.to_string()).await? {
            return Err(stale_step(
                run.id,
                step.id,
                StepStatus::Running,
                StepStatus::Failed,
            ));
        }
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }

    /// MOD-4 plan D162 (blueprint D195, ANA-5 criterion 3): stage 3's assembler refused the
    /// phase's own prompt, so the step fails before a token is spent and the item is `blocked`.
    ///
    /// The step goes `running -> failed` with **no** `gate_note`: the one writer of a note on that
    /// edge is the sweep's `interrupt_step`, whose `interrupted` prefix `retry_enabled` keys on, so
    /// the sentence lives in `run.failure` and the item's note. Then [`Self::block_and_fail`]. No
    /// recorder is opened: stage 4 is never reached. A step another writer moved first is plan
    /// D125's `StaleWrite`, and nothing else is written.
    ///
    /// `reason` is the refusal's sentence: `assemble`'s own, or MOD-26 I-4's
    /// [`PersonaNotInSnapshot`](htui_core::model::persona::PersonaNotInSnapshot) rendered, for a
    /// phase whose persona the snapshot does not carry (B-5).
    pub(super) async fn refuse_prompt(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
        reason: String,
    ) -> Result<Rest, EngineError> {
        let failure = RunFailure::PromptRefused {
            phase: phase.name.clone(),
            reason,
        };
        let now = self.now();
        self.move_step(
            run.id,
            step.id,
            StepStatus::Running,
            StepStatus::Failed,
            now,
        )
        .await?;
        self.block_and_fail(run, &failure, Some(step.id), now)
            .await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(step.position),
            failure: Some(failure),
        })
    }

    /// Plan D162's tail at both call sites, in `refuse_no_candidate`'s actual order (blueprint
    /// F-J): the item `open -> blocked`, the failure as its note, then `finish_run(Failed)` (which
    /// writes no item, MOD-144) and plan D36's cleanup.
    pub(super) async fn block_and_fail(
        &self,
        run: &Run,
        failure: &RunFailure,
        via: Option<StepId>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.block_and_fail_text(run, &failure.to_string(), via, now)
            .await
    }

    /// [`Self::block_and_fail`] over the failure's text (MOD-143 S12): a subgraph refusal a crash
    /// cut off is ended on recovery from its row's `gate_note`, the only copy of its sentence.
    pub(super) async fn block_and_fail_text(
        &self,
        run: &Run,
        failure: &str,
        via: Option<StepId>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if let Some(item) = run.item_id {
            self.parts
                .store
                .transition(item, Status::Open, Status::Blocked)
                .await?;
            self.note(item, failure.to_owned(), via, now).await?;
        }
        self.end_run(run.id, RunStatus::Failed, Some(failure), now)
            .await?;
        self.cleanup_walk(run.id).await
    }

    /// Stage 3: the phase's spec ([`Self::phase_spec`]) and `assemble`. The excerpt pass runs
    /// between the two ([`Self::with_excerpts`]).
    ///
    /// The inner `Err` is the run's own outcome rather than an engine fault (blueprint D195):
    /// [`StageThree::MissingInput`] is a required input that resolved to no document, which the
    /// caller turns into the hard failure, [`StageThree::Refused`] is `assemble`'s own refusal
    /// of the phase's prompt, which blocks the item (MOD-4 plan D162), and
    /// [`StageThree::NoPersona`] is a phase whose persona the snapshot does not carry, refused the
    /// same way (MOD-26 I-4) with the typed
    /// [`PersonaNotInSnapshot`](htui_core::model::persona::PersonaNotInSnapshot). A store error
    /// and a phase whose pinned template is gone (`ResolveError::NoTemplate`) stay outer: they are
    /// not about this prompt.
    ///
    /// `part` (MOD-139 M2 D10) is a divided part's own brief: it sets the internal `part` section
    /// and names the phase by its divided node (blueprint P-9), so `{{phase}}` reads `implement`
    /// and not `implement:plan`. `live_siblings` is D13's, as [`Self::phase_spec`] reads it.
    /// `integrate` (MOD-139 M3 D5) is an integrate session's pre-merge report and parts, set as
    /// the internal `premerge` and `parts` sections; its diff-error notes join the spec's.
    #[allow(
        clippy::too_many_arguments,
        reason = "the step's coordinates, MOD-139 M2's part, D13's `live_siblings` and M3's \
                  integrate sections; a struct would be built at three call sites"
    )]
    pub(super) async fn assemble_prompt(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        part: Option<&htui_core::model::SnapshotPart>,
        live_siblings: bool,
        integrate: Option<&IntegratePrompt>,
    ) -> Result<Result<AssembledPrompt, StageThree>, EngineError> {
        let mut spec = match self
            .phase_spec(run, snapshot, step, phase, item, true, live_siblings)
            .await?
        {
            Ok(spec) => spec,
            Err(stage) => return Ok(Err(stage)),
        };
        if let Some(part) = part {
            spec.part = Some(htui_core::prompt::PartBlock::from(part));
            crate::divide::divided_name(phase).clone_into(&mut spec.phase);
        }
        if let Some(integrate) = integrate {
            spec.premerge = Some(integrate.premerge.clone());
            spec.parts.clone_from(&integrate.parts);
            spec.notes.extend(integrate.notes.iter().cloned());
        }
        // MOD-7 milestone 4 (D125): here and not in `phase_spec`, which is also the handoff's
        // builder; a handoff reads no file.
        self.with_excerpts(run, step, item, &mut spec).await?;
        // MOD-127 M3 D9: the phase's frozen commands, here for the same reason: a handoff places
        // no `{{commands}}`. A run made before M3 froze none.
        spec.commands = crate::tools::frozen_commands(snapshot.toolbox.as_ref(), &phase.commands);
        let mut assembled = match assemble(&spec, self.parts.scrubber) {
            Ok(assembled) => assembled,
            Err(refused) => return Ok(Err(StageThree::Refused(refused))),
        };
        // MOD-127 M2 D10, M3 D10: the record names every server and env preset the step resolved
        // and what the launch will do with each, from the same passes `drive_once` launches by.
        (assembled.trim.mcp_choices, assembled.trim.env_choices) =
            Box::pin(self.toolbox_choices(run, snapshot, step, phase)).await?;
        Ok(Ok(assembled))
    }

    /// MOD-127 M2 D7, D10: `trim_record.mcp_choices` of `step`: [`crate::tools::plan_mcp`] over
    /// `phase`'s frozen picks, for the step's own agent and the project's secrets, which is what
    /// `drive_once` launches by. Empty when the phase froze no pick (every run made before M2)
    /// and when the step names no agent.
    ///
    /// MOD-127 M3 D7, D10: and `trim_record.env_choices`, [`crate::tools::plan_env`] over the
    /// phase's frozen env picks and the same **unmerged** secrets map, fetched once when either
    /// pick list is non-empty. Empty when the phase froze no preset.
    ///
    /// `snapshot` is the run's, decoded by the caller. The agent's caps come from a probe driver
    /// ([`Self::caps_of`]), so no scripted banner or resume refusal of the step's own session is
    /// spent on them.
    ///
    /// # Errors
    /// [`EngineError::Secrets`] when the project's secrets cannot be fetched, as `drive_once`'s
    /// own read would answer; a store read's failure.
    pub(super) async fn toolbox_choices(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<
        (
            Vec<htui_core::prompt::McpChoice>,
            Vec<htui_core::prompt::EnvChoice>,
        ),
        EngineError,
    > {
        if phase.mcp.is_empty() && phase.env.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let Ok(candidate) = Self::candidate_of(step, phase) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let project = self.project(run.project_id).await?;
        let secrets = self
            .parts
            .secrets
            .env_for(&project)
            .await
            .map_err(EngineError::Secrets)?;
        let mcp = if phase.mcp.is_empty() {
            Vec::new()
        } else {
            crate::tools::plan_mcp(
                snapshot.toolbox.as_ref(),
                &phase.mcp,
                self.caps_of(&candidate),
                &secrets,
            )
            .choices
        };
        let env = crate::tools::plan_env(snapshot.toolbox.as_ref(), &phase.env, &secrets).choices;
        Ok((mcp, env))
    }

    /// What `candidate`'s agent can carry, read from a driver built for a key no script, banner,
    /// refusal or hold names (production's factory ignores the key). A driver for the step's own
    /// key would consume what the step's session needs of the fake: its banner, its resume
    /// refusal.
    pub(super) fn caps_of(&self, candidate: &SnapshotCandidate) -> htui_agent::driver::DriverCaps {
        let probe = SessionKey {
            phase: "",
            attempt: 0,
            fanout_index: i32::MIN,
            call: 0,
        };
        (self.parts.driver)(candidate, &probe).caps()
    }

    /// ANA-5 §4.5 for a phase prompt (MOD-7 milestone 4, plan D107–D109, D125): the roots, then
    /// the shared pass, into `spec.excerpts` and `spec.step_files` (MOD-9 D120, D122).
    ///
    /// The scope is `run.repo_scope` joined to the names of `repos(run.project_id)`. An id with no
    /// row there is left out with a note. The roots are this step's `run_step_tree` rows, else
    /// this box's `repo_box_path` rows, else `no_path` (`excerpt_roots`). A step with no tree rows
    /// at all, which is a fan-out group before its candidates are prepared (`drive_group`, OQ-32),
    /// that read a root from `repo_box_path` says so (D108). The item is re-read for
    /// `touched_paths`, with the same read `phase_spec` uses. From attempt 2 a phase step also
    /// reads the previous attempt's winner's changed paths (MOD-9 D122), for excerpt tier 2 and the
    /// `glob` file set. Everything else, the placeholder test, the walk, the residual, the blocking
    /// read and the scrub filters, is `step_pass`'s.
    ///
    /// # Errors
    /// A store read's failure. Nothing about the excerpts themselves is an error: §4.5 fails open.
    pub(super) async fn with_excerpts(
        &self,
        run: &Run,
        step: &RunStep,
        item: ItemId,
        spec: &mut PromptSpec,
    ) -> Result<(), EngineError> {
        let row = self.item(item).await?;
        let repos = self.parts.store.repos(run.project_id).await?;
        let mut notes = Vec::new();
        let mut scope = Vec::with_capacity(run.repo_scope.len());
        for id in &run.repo_scope {
            match repos.iter().find(|repo| repo.id == *id) {
                Some(repo) => scope.push((*id, repo.name.clone())),
                None => notes.push(format!(
                    "excerpt: repo `{id}` in the run's scope has no row in its project; left out"
                )),
            }
        }
        let trees = self.parts.store.step_trees(step.id).await?;
        let mut paths = Vec::new();
        for (id, _) in &scope {
            paths.extend(self.parts.store.repo_box_paths(*id).await?);
        }
        // MOD-44 P29b: a run placed on a target reads snapshots of its trees; keep the snapshot
        // holds alive across `step_pass` so eviction cannot delete a directory while it is read.
        let (roots, snapshot_holds) =
            Box::pin(self.excerpt_roots_of(run, &scope, &trees, &paths, &mut notes)).await?;
        // D108: a fan-out group assembles before any candidate tree exists.
        if trees.is_empty()
            && roots
                .iter()
                .any(|root| root.source == RootSource::RepoBoxPath)
        {
            notes.push(
                "excerpt: no run_step_tree row yet for this step; roots read from repo_box_path"
                    .to_owned(),
            );
        }
        // MOD-9 D122: a judge or a first attempt has no previous attempt to read.
        let changed = if matches!(spec.role, TemplateRole::Phase) && step.attempt > 1 {
            self.changed_paths(run, step, &scope, &mut notes).await?
        } else {
            Vec::new()
        };
        let input = PassInput {
            roots,
            touched_prefixes: touched_prefixes(&row.touched_paths, &repos),
            notes,
            changed_paths: changed,
        };
        let pass = step_pass(spec, input, &self.parts.app, self.parts.scrubber).await;
        drop(snapshot_holds);
        spec.excerpts = pass.excerpts;
        spec.step_files = pass.files;
        Ok(())
    }

    /// MOD-11 D16, R1 C: whether `phase`'s step is offered `command_run` — a tool host serves the
    /// session (as D19's `document_tool` reads it) and the phase's queue mode exposes it for its
    /// fan-out and the item's `required_tags`. `drive_once`'s base exposure and `phase_spec`'s
    /// section both read this (the persona's term is applied on top), so a host-less engine
    /// neither denies the heavy commands nor names a tool nothing serves.
    ///
    /// `live_siblings` (MOD-139 M2 D13) is whether another row of the run is live beside this
    /// session ([`crate::divide::live_siblings`]), computed once per session before its prompt, so
    /// the section and the exposure cannot disagree.
    pub(super) fn command_run_exposed(
        &self,
        phase: &SnapshotPhase,
        required_tags: &[String],
        live_siblings: bool,
    ) -> bool {
        self.parts.tools.is_some()
            && phase
                .command_queue
                .exposed(phase.fan_out, live_siblings, required_tags)
    }

    /// The phase's [`PromptSpec`] for `step`: its resolved inputs, its pinned template, its
    /// upstream summaries and, from attempt 2, the loop's forwarded sections (plan D67).
    ///
    /// `Err(MissingInput(kind))` is a required input that resolved to no document, when `strict`.
    /// `Err(NoPersona(refusal))` is a phase naming a persona its snapshot does not carry, when
    /// `strict` (MOD-26 I-4). A promoted step's handoff (plan D163) is not strict: its chat opens
    /// with the gap noted instead, and without the persona (MOD-26 OQ-5).
    ///
    /// The skill candidates are resolved here for every caller, the handoff included, although
    /// `promote::handoff_spec` then empties them (MOD-9 D44): a handoff is rare, the two reads go
    /// to the store every other input of this spec already needs, and one spec builder keeps the
    /// phase and handoff inputs from drifting (MOD-9 review finding 4, accepted).
    #[allow(
        clippy::too_many_arguments,
        reason = "the step's coordinates, `strict` and MOD-139 M2 D13's `live_siblings`, which the \
                  session's exposure reads too; a struct would be built at two call sites"
    )]
    pub(super) async fn phase_spec(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        strict: bool,
        live_siblings: bool,
    ) -> Result<Result<PromptSpec, StageThree>, EngineError> {
        // MOD-26 D12: stage 3's persona lookup, in the run's own snapshot (I-3). A promoted step's
        // handoff (not strict) opens without one (OQ-5); a phase step whose snapshot does not carry
        // its persona is refused (I-4) and never runs un-narrowed.
        let persona = match snapshot.persona_for(phase) {
            Ok(persona) => persona,
            Err(_) if !strict => None,
            Err(refusal) => return Ok(Err(StageThree::NoPersona(refusal))),
        };
        let row = self.item(item).await?;
        let project = self.project(row.project_id).await?;
        let resolved = self
            .parts
            .store
            .resolve_inputs(item, run.id, &phase.input_kinds)
            .await?;
        // MOD-138 M3 D11: a kind whose every upstream producer is skipped behind a declined `if`
        // is optional, which reads the run's rows (V18); one read, so the callers are unchanged.
        let steps = self.parts.store.run_steps(run.id).await?;
        use crate::walk::InputNeed;
        let needs = crate::walk::input_needs(phase, snapshot, &steps);
        // A kind `resolve_inputs` answers is always listed; an unlisted one stays optional, as
        // `required_inputs` answered it.
        let need = |kind: &str| {
            needs
                .iter()
                .find(|(listed, _)| listed == kind)
                .map_or(InputNeed::Later, |(_, need)| *need)
        };
        let mut documents = Vec::with_capacity(resolved.len());
        let mut notes = Vec::new();
        for input in resolved {
            match (input.document, need(&input.kind)) {
                (Some(document), _) => documents.push(InputDocument {
                    kind: document.kind,
                    version: document.version,
                    body: document.body,
                }),
                (None, InputNeed::Required) if strict => {
                    return Ok(Err(StageThree::MissingInput(input.kind)));
                }
                (None, InputNeed::Required) => notes.push(format!(
                    "input `{}` resolves to no document; the handoff opens without it",
                    input.kind
                )),
                (None, InputNeed::Later) => notes.push(format!(
                    "input `{}` is produced at a later position and has not run yet; \
                     it is optional on this attempt (plan D21)",
                    input.kind
                )),
                // MOD-138 M3 D11 (T1 repair 1): the producers are upstream and will never run.
                (None, InputNeed::SkippedUpstream) => notes.push(format!(
                    "input `{}`'s producers were skipped behind a declined `if`; \
                     it is optional (MOD-138 M3 D11)",
                    input.kind
                )),
                // MOD-138 M3 R1: an incomparable producer that has not finished; the input order
                // let this node go first (a two-way pair's lower position, or a broken cycle).
                (None, InputNeed::Concurrent) => notes.push(format!(
                    "input `{}`'s producer runs beside this node and has not finished; \
                     it is optional on this attempt (MOD-138 M3 R1)",
                    input.kind
                )),
            }
        }

        let template = self
            .parts
            .graphs
            .prompt_template(
                project.id,
                &phase.template.name,
                Some(phase.template.version),
            )
            .await?
            .ok_or_else(|| ResolveError::NoTemplate {
                phase: phase.name.clone(),
                name: phase.template.name.clone(),
                project: project.id,
            })?;

        let kind = self.item_kind_name(&row).await?;
        let upstream = self
            .parts
            .store
            .upstream_summaries(
                item,
                settings::resolve_hops(Some(&project.settings), &self.parts.app, &mut notes),
                // The engine is headless (`R-NF-3`) and holds no UI scope, so the upstream walk is
                // bounded by the item's own project — `PromptScope`'s own no-workspace case. Skill
                // resolution below does read the run's workspace (MOD-127 D5).
                &PromptScope::project_only(project.id),
            )
            .await?;
        let (caps, _scan, _deadline) = settings::resolve_excerpt_caps(&self.parts.app);
        let skills = self
            .phase_skills(
                SkillReach {
                    workspace: run.workspace_id,
                    project: project.id,
                    item_kind: row.kind_id,
                },
                snapshot,
                phase,
                &mut notes,
            )
            .await?;

        let role = TemplateRole::of_name(&template.name);
        let (verify_failure, previous_diff) =
            if matches!(role, TemplateRole::Phase) && step.attempt > 1 {
                self.forwarded(run, step, &mut notes).await?
            } else {
                (None, None)
            };

        let spec = PromptSpec {
            role,
            template: TemplateRef {
                name: template.name.clone(),
                version: template.version,
            },
            body: template.body.clone(),
            item_key: format!("{}:{}", project.slug, row.key),
            item_title: row.title.clone(),
            item_kind: kind,
            item_body: row.body.clone(),
            phase: phase.name.clone(),
            output_kind: Some(phase.output_kind.clone()),
            attempt: step.attempt,
            documents,
            upstream,
            box_profile: self.work_box_profile(run).await?,
            // MOD-33 D267: the project's switch, resolved here because `assemble` is pure.
            box_hostname: settings::resolve_box_hostname(Some(&project.settings)),
            // MOD-9 D44: the global, project and phase attachments of this phase, most specific
            // winning (`model::skill::resolve`); the assembler's `select` decides which render and
            // records every candidate in `trim_record.skill_choices`.
            skills,
            // MOD-127 M3 D9: empty here because this builder is also the handoff's, and a handoff
            // places no `{{commands}}`; `assemble_prompt` fills the phase's frozen commands for a
            // phase prompt.
            commands: Vec::new(),
            // The pass runs in `assemble_prompt` (`Self::with_excerpts`, MOD-7 milestone 4 D125),
            // not here: this builder is also the promote/handoff path's, and a handoff never reads
            // a file. So the caps are recorded and nothing else, and `with_excerpts` replaces this
            // for a phase prompt.
            // MOD-26 D13: the phase's persona frame, from the run's snapshot.
            persona: persona.map(PersonaBlock::from),
            // MOD-163 D18: the run's memory, frozen at StartRun; every phase step of the run
            // renders it. Not role-guarded here: `assemble` renders it for a Phase spec only
            // (blueprint P-5), and the handoff builder clears it.
            memory: snapshot.memory.clone(),
            // MOD-139 M2 D10: no part here; a divided part's session sets its own (T3).
            part: None,
            // MOD-139 M3 D5: nor an integrate's report and parts; its session sets them (T3).
            premerge: None,
            parts: Vec::new(),
            excerpts: no_excerpts(caps),
            // MOD-9 D117: reaches no repo here, for the same reason as `excerpts`: the handoff
            // matches nothing, and `with_excerpts` replaces it for a phase prompt.
            step_files: StepFiles::default(),
            // MOD-11 D16 (OQ-6): the one resolver — `fan_out_only` renders the section only for a
            // fanned-out phase or a `heavy_build` item — and MOD-26 D13's persona term, which R1
            // H1 makes `narrow`'s own rule (an `execute` denial drops the tool too).
            command_queue: self.command_run_exposed(phase, &row.required_tags, live_siblings)
                && persona.is_none_or(|persona| {
                    htui_agent::persona::persona_keeps_command_run(&persona.tools)
                }),
            // MOD-11 D19: a phase step always has an item; the trailer names `document_write`
            // whenever a tool host serves the session and the phase writes a document.
            document_tool: self.parts.tools.is_some() && !phase.output_kind.is_empty(),
            // Plan D67: what the previous attempt's winner left — its failed verify and its diff —
            // forwarded to a phase step's next attempt; `None` on attempt 1 and for a judge.
            verify_failure,
            previous_diff,
            judge: None,
            handoff: None,
            budget: settings::resolve_budget(
                phase.token_budget,
                Some(&project.settings),
                &self.parts.app,
            ),
            max_skill_tokens: settings::resolve_max_skill_tokens(&self.parts.app),
            estimator: TokenEstimator::DEFAULT,
            notes,
        };
        Ok(Ok(spec))
    }

    /// MOD-9 D44: the skill candidates of `phase` in `snapshot`'s graph, for a phase step and for
    /// the judge of that phase alike.
    ///
    /// `SnapshotPhase` carries no `PhaseId` (`model/run.rs:488-527`) and resolution re-densifies
    /// positions (`graph.rs:286-300`), so the live row is found by `(graph id, name)`, which
    /// `UNIQUE (graph_id, name)` makes exact (`0001_init.sql:247`). A phase renamed or deleted
    /// since the snapshot gets a note rather than a silent loss of its phase-level attachments
    /// (plan R-15). An override graph's phases carry their own copies (MOD-9 D80).
    pub(super) async fn phase_skills(
        &self,
        reach: SkillReach,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        notes: &mut Vec<String>,
    ) -> Result<Vec<BoundSkill>, EngineError> {
        let phase_id = self
            .parts
            .store
            .phases(snapshot.graph.id)
            .await?
            .into_iter()
            // MOD-139 M2 (P-9): a divided node's live phase is its divided name, not `<name>:plan`.
            .find(|row| row.name == crate::divide::divided_name(phase))
            .map(|row| row.id);
        if phase_id.is_none() {
            notes.push(format!(
                "skills: phase `{}` is no longer in graph `{}`; phase-level attachments were not \
                 applied",
                phase.name, snapshot.graph.name
            ));
        }
        let skills = self
            .parts
            .graphs
            .bound_skills(ResolveScope {
                workspace: reach.workspace,
                project: reach.project,
                item_kind: Some(reach.item_kind),
                phase: phase_id,
            })
            .await?;
        Ok(skills)
    }

    /// Plan D67 (M3 D32's forward): the loop's two sections for a phase step at `attempt > 1`,
    /// read off the previous attempt's winner (`status::winner_at`, plan D66) at the same position.
    ///
    /// `verify_failure` is `Some` only when that winner's `verify_outcome` is `fail`, built from its
    /// last `command_run` row; an exit code recorded nowhere cannot be rendered, so it becomes a
    /// trim note instead. `previous_diff` is `Isolator::diff` over the winner's tree and commit rows;
    /// an isolator error degrades the prompt with a note rather than failing the step, because the
    /// diff is advisory (D55).
    pub(super) async fn forwarded(
        &self,
        run: &Run,
        step: &RunStep,
        notes: &mut Vec<String>,
    ) -> Result<(Option<VerifyFailure>, Option<DiffBlock>), EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let Some(previous) = winner_at(&steps, step.position, step.attempt - 1) else {
            notes.push(format!(
                "no attempt {} at position {} to forward from (plan D67)",
                step.attempt - 1,
                step.position
            ));
            return Ok((None, None));
        };

        let verify_failure = if previous.verify_outcome == Some(VerifyOutcome::Fail) {
            let row = self.parts.store.command_runs(previous.id).await?.pop();
            match previous
                .verify_exit_code
                .or_else(|| row.as_ref().and_then(|row| row.exit_code))
            {
                Some(exit_code) => Some(VerifyFailure {
                    exit_code,
                    output: row.and_then(|row| row.output).unwrap_or_default(),
                }),
                None => {
                    notes.push(format!(
                        "verify_failure unavailable: step {} failed its verify_command and \
                         recorded no exit code",
                        previous.id
                    ));
                    None
                }
            }
        } else {
            None
        };

        let trees = self.parts.store.step_trees(previous.id).await?;
        let commits = self.parts.store.step_commits(previous.id).await?;
        let previous_diff = match self.place_of(run).await?.trees.diff(&trees, &commits).await {
            Ok(diff) => diff,
            Err(err) => {
                // MOD-9 D132: `err` carries git's stderr, which can name a checkout path, and this
                // note joins the record through the spec's own notes, which `step_pass` never
                // sees; the record is scrubbed fail-closed, so it is withheld here.
                let mut note = [format!("previous_diff unavailable: {err}")];
                withhold_unmaskable_notes(&mut note, self.parts.scrubber);
                notes.extend(note);
                None
            }
        };
        Ok((verify_failure, previous_diff))
    }

    /// MOD-9 D122: the previous attempt's winner's changed paths, by scope name, for excerpt
    /// tier 2 and the `glob` file set. An isolator error is a note and an empty list (the
    /// `previous_diff unavailable` shape); no winner is empty with no note (`forwarded` notes it).
    /// A path in a repo outside `scope` is dropped.
    pub(super) async fn changed_paths(
        &self,
        run: &Run,
        step: &RunStep,
        scope: &[(RepoId, String)],
        notes: &mut Vec<String>,
    ) -> Result<Vec<RepoPath>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let Some(previous) = winner_at(&steps, step.position, step.attempt - 1) else {
            return Ok(Vec::new());
        };
        let trees = self.parts.store.step_trees(previous.id).await?;
        let commits = self.parts.store.step_commits(previous.id).await?;
        let changed = match self
            .place_of(run)
            .await?
            .trees
            .changed_paths(&trees, &commits)
            .await
        {
            Ok(changed) => changed,
            Err(err) => {
                notes.push(format!("changed paths unavailable: {err}"));
                return Ok(Vec::new());
            }
        };
        if changed.truncated {
            notes.push("changed paths: the list was cut at 64 KiB".to_owned());
        }
        Ok(changed
            .paths
            .into_iter()
            .filter_map(|(id, path)| {
                scope
                    .iter()
                    .find(|(scoped, _)| *scoped == id)
                    .map(|(_, name)| RepoPath {
                        repo: name.clone(),
                        path,
                    })
            })
            .collect())
    }

    /// **Stage 4 — session.** One driver, one session, one turn, one recorder.
    ///
    /// A closed stream is a [`htui_agent::error::DriverError`] and not a `done`
    /// (`crates/htui-agent/src/record.rs:1689-1691`), which is what makes settle's first rule
    /// reachable at all.
    ///
    /// `cwd` is stage 2's, handed down the call frame rather than asked for again: `prepare` is
    /// not idempotent by contract (`crate::isolate::Isolator::prepare` promises nothing of the
    /// kind) and milestone 3's `gix` layer will do real work on every call, so a second one per
    /// step is a second set of trees and a second `before_hash`. Plan D16 forbids state held
    /// *across* calls; a parameter inside one is not that.
    ///
    /// [`open_recorder`](Self::open_recorder), one [`drive_once`](Self::drive_once) and the
    /// recorder's `finish`: the judge (plan D52) is the same three with a second `drive_once` in
    /// between, under the one recorder.
    #[allow(
        clippy::too_many_arguments,
        reason = "the step's three coordinates, the persona stage 3 froze (MOD-26 D12), how the \
                  recorder and the session open (MOD-125 M3 D5) and stage 2's two directories, all \
                  handed straight to `drive_once`, the step's \
                  `started_at` its deadline is measured from (MOD-37 M4 D1), and MOD-139 M2 D13's \
                  `live_siblings`"
    )]
    pub(super) async fn session(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        persona: Option<&SnapshotPersona>,
        start: RecorderStart<'_>,
        opening: &SessionOpening<'_>,
        cwd: PathBuf,
        extra_dirs: Vec<PathBuf>,
        started_at: DateTime<Utc>,
        live_siblings: bool,
    ) -> Result<
        (
            Driven,
            Option<htui_agent::record::CapBreach>,
            Option<BatchId>,
        ),
        EngineError,
    > {
        let (mut recorder, cap_batch) = self.open_recorder(run, step, start).await?;
        // MOD-37 M4 D1: what is left of the step deadline as the session starts.
        let deadline = self.deadline_at(phase, started_at);
        // A spawn failure is folded in rather than propagated straight out of the `?`: the
        // recorder has already written the prompt row, so it is closed out on this path exactly as
        // it is on a `pump` error. What it is *not* is a settle outcome — ANA-2 `:639` gives
        // "spawn failure" an unconditioned `running -> failed` and §4.2's gate table has no cell
        // for it — so it is re-raised instead of handed to `gate::apply`, which under `always`
        // would park a human at a gate on a session that never opened. `walk_step`'s hard failure
        // is what lands it in `failed`, under every gate.
        let result = match self
            .drive_once(
                run,
                Some(snapshot),
                step,
                phase,
                persona,
                &SessionKey::of(step),
                opening,
                cwd,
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
        let summary = recorder.finish().await?;
        Ok((result, summary.cap_breach, cap_batch))
    }

    /// A step's [`Recorder`], with D6's allowance applied (MOD-12 M2), and the batch when its
    /// remainder bound it, and a
    /// [`RecorderStart::Prompt`] recorded as its seq-0 row (a [`RecorderStart::Tail`], MOD-125 M3
    /// D5, continues the step's log instead and writes no prompt row).
    ///
    /// `record_prompt_digesting` also writes `run_step.prompt_digest`, so every session a step
    /// opens — a candidate's one, the judge's two (plan D52) — is recorded against the digest of
    /// the prompt it was opened with. It is handed the sent text and the digest text (MOD-33
    /// D271): the payload stores the first and the digest is over the second, so the recorder's
    /// digest equals stage 3's pre-flight one (ANA-5 §12 criterion 11).
    pub(super) async fn open_recorder(
        &self,
        run: &Run,
        step: &RunStep,
        start: RecorderStart<'_>,
    ) -> Result<(Recorder<'a, S>, Option<BatchId>), EngineError> {
        let project = self.project(run.project_id).await?;
        let settings = Self::project_settings(&project);
        // MOD-125 M3 D5: a resumed step's log is continued (seq, turn and usage carry on), and no
        // second prompt row or digest is written.
        let (mut recorder, prompt) = match start {
            RecorderStart::Prompt(prompt) => (
                Recorder::new(
                    self.parts.store,
                    self.parts.scrubber,
                    step.id,
                    settings.keep_raw_events,
                    None,
                ),
                Some(prompt),
            ),
            RecorderStart::Tail(events) => (
                Recorder::continuing(
                    self.parts.store,
                    self.parts.scrubber,
                    step.id,
                    settings.keep_raw_events,
                    None,
                    &events,
                ),
                None,
            ),
        };
        // MOD-40 plan D2: the walk's lease rides every row, usage and digest write, so a walk
        // that sleeps through its lease writes nothing once another process has adopted it.
        recorder = recorder.with_fence(StepFence::Lease(self.parts.owner));
        // MOD-47 M4 D1, D8: an enrolled worker's store hands out a sink (a DSN worker's and the
        // TUI's own never do), and the recorder offers its open row's text to it.
        if let Some(sink) = self.parts.store.live_sink() {
            recorder = recorder.with_live(sink, run.id);
        }
        // MOD-12 M2 D6: the run's remainder and, for a batch run, the batch's, whichever is less.
        let allowance = self.allowance(run).await?;
        if let Some(allowance) = allowance {
            recorder = recorder.with_run_cap(RunCap {
                micros: allowance.micros,
                basis: allowance.batch.map_or(CapBasis::Run, CapBasis::Batch),
                // Nothing in this milestone spawns a process, so a grace of zero is the honest
                // figure; milestone 3's worker passes its own (`record.rs:157-159`).
                grace: std::time::Duration::ZERO,
            });
        }
        if let Some(prompt) = prompt {
            recorder
                .record_prompt_digesting(
                    &prompt.text,
                    &prompt.digest_text,
                    prompt.payload_sections_value(),
                    self.now(),
                )
                .await?;
        }
        Ok((recorder, allowance.and_then(|allowance| allowance.batch)))
    }

    /// MOD-12 M2 D6: this session's [`Allowance`]: the run term from the run's snapshot (the
    /// `per_token_cap_run` the walk's rule 2 reads, [`walk_candidates`](Self::walk_candidates))
    /// less the run's own spend so far, and, for a batch run, the batch term from the snapshot too
    /// (plan D2). Review R1 (M1): the run term was the live project's cap, so a cap lowered after
    /// the snapshot below the run's spend let the walk admit a session that was then handed `0`
    /// and cut at its first costed row, on every retry; one raised never unblocked the walk.
    ///
    /// Every caller ([`session`](Self::session), `candidate_live`, `judge_sessions`) is a graph
    /// run's walk holding a [`SnapshotPhase`] decoded from this same snapshot, so the decode
    /// cannot newly fail here. Neither a chat run (`graph_snapshot` NULL, never walked) nor a
    /// promoted step reaches it: a promotion hands the worker an [`Opening`] and the engine opens
    /// no recorder for that chat, so their behaviour is unchanged. A separate `async fn` so
    /// `open_recorder`'s frame stays small (blueprint H-1).
    pub(super) async fn allowance(&self, run: &Run) -> Result<Option<Allowance>, EngineError> {
        let caps = Self::snapshot_of(run)?.settings;
        let steps = self.parts.store.run_steps(run.id).await?;
        let batch = self
            .parts
            .store
            .run_batch_spend(run.id)
            .await?
            .map(|(id, spent)| (id, caps.per_token_cap_batch, spent));
        Ok(session_allowance(
            caps.per_token_cap_run,
            select::run_spend(&steps),
            batch,
        ))
    }

    /// MOD-10 D11/D12 (blueprint A-1): this walk's secrets, ready for `run`'s project before a
    /// live path persists anything of its session (the trim record, the prompt row, the prompt's
    /// own masking), and before `AcceptArtifact`'s verify (A-11: its output is re-masked).
    /// `Ok(Err(cause))` is a refusal the caller settles its own way; the outer error is the
    /// project read's. Call sites box it (blueprint H-1).
    pub(super) async fn secrets_ready(
        &self,
        run: &Run,
    ) -> Result<Result<(), SecretError>, EngineError> {
        let project = self.project(run.project_id).await?;
        Ok(self.parts.secrets.prepare(&project).await)
    }

    /// MOD-89 D2-D7: the trees a session of `run` can read, scanned for env files before its
    /// driver is built. A provider project refuses ([`EngineError::EnvFiles`]) unless
    /// `allow_env_files` is on (D3, D4); any other finding is one item note per run and a `warn`
    /// that carries the count only, never a name (D6). A scan fault fails open (D2): logged,
    /// nothing found, never `?` (which would fail the step as [`EngineError::Isolate`]). So does
    /// a store error reading or writing the warning note, a lost fence aside (review L6); the
    /// refusal stays strict.
    ///
    /// The dedupe reads the item's notes, then writes; two concurrent fan-out candidates can both
    /// read before either writes, so a fanned group may leave one note per candidate (blueprint
    /// T3 hazard, accepted). Sequential sessions of a run leave one. Called boxed from
    /// [`drive_once`](Self::drive_once) (MOD-10 M3's debug stack).
    pub(super) async fn check_env_files(
        &self,
        run: &Run,
        step: &RunStep,
        project: &Project,
        cwd: &Path,
        extra_dirs: &[PathBuf],
    ) -> Result<(), EngineError> {
        let files = match self
            .place_of(run)
            .await?
            .trees
            .env_files(cwd, extra_dirs)
            .await
        {
            Ok(files) => files,
            Err(err) => {
                tracing::warn!(
                    run = %run.id,
                    step = %step.id,
                    %err,
                    "the env-file scan failed; the session starts unchecked"
                );
                return Ok(());
            }
        };
        if files.is_empty() {
            return Ok(());
        }
        if let Some(provider) = project.secret_provider.as_deref()
            && !settings::resolve_allow_env_files(Some(&project.settings))
        {
            return Err(EngineError::EnvFiles {
                provider: provider.to_owned(),
                files,
            });
        }
        tracing::warn!(
            run = %run.id,
            step = %step.id,
            files = files.paths.len(),
            truncated = ?files.truncated,
            "env files in the session's trees"
        );
        let Some(item) = run.item_id else {
            return Ok(());
        };
        // Review L6: the note is a best-effort warning (D2 fails open), so a store error reading
        // or writing it is logged and the session starts; only a lost fence still propagates,
        // because the walk must not go on for a run another process holds.
        match Box::pin(self.warn_env_files(run, step, item, &files)).await {
            Err(err) if !is_fenced(&err) => {
                tracing::warn!(
                    run = %run.id,
                    step = %step.id,
                    %err,
                    "the env-file warning note was not written; the session starts"
                );
                Ok(())
            }
            written => written,
        }
    }

    /// D6: `files`' warning as an item note via `step`, unless a note of that body via any step of
    /// this run already says it (one note per run). [`check_env_files`](Self::check_env_files)
    /// logs this call's store errors rather than fail the step (review L6).
    pub(super) async fn warn_env_files(
        &self,
        run: &Run,
        step: &RunStep,
        item: ItemId,
        files: &EnvFiles,
    ) -> Result<(), EngineError> {
        let body = env_files::warning(files);
        let steps: BTreeSet<StepId> = self
            .parts
            .store
            .run_steps(run.id)
            .await?
            .iter()
            .map(|row| row.id)
            .collect();
        let noted = self.parts.store.notes(item).await?.iter().any(|note| {
            note.body == body && note.via_step_id.is_some_and(|id| steps.contains(&id))
        });
        if !noted {
            self.note(item, body, Some(step.id), self.now()).await?;
        }
        Ok(())
    }

    /// One driver session under `recorder`: the driver for `key`, `start` as `opening` says
    /// (MOD-125 M3 D5, [`Self::start_session`]), and
    /// `drive` to its `done` (MOD-42 plan D6), with the agent's own policy (D9), the permission
    /// relay and the run's control (D10).
    ///
    /// The outer `Err` is a driver that refused to **start** ([`EngineError::Driver`]) or a
    /// read that failed before it; the inner `Result` is what the session answered, which is a
    /// settle input and not an engine fault. The recorder is the caller's to finish on either
    /// path. MOD-42 D10: the outer `Err` is also a graceful cancel ([`EngineError::Cancelled`],
    /// read before the driver is built too, B-17) and a lost fence (`Driver(Store(Fenced))`, which
    /// `is_fenced` makes [`EngineError::LeaseLost`]); both leave before settle can read them.
    #[allow(
        clippy::too_many_arguments,
        reason = "the session's four coordinates, the persona stage 3 froze and its three per-call \
                  inputs, the step deadline's instant (MOD-37 M4 D1) and MOD-139 M2 D13's \
                  `live_siblings`; a struct would be built at four call sites and read here only"
    )]
    pub(super) async fn drive_once(
        &self,
        run: &Run,
        snapshot: Option<&GraphSnapshot>,
        step: &RunStep,
        phase: &SnapshotPhase,
        persona: Option<&SnapshotPersona>,
        key: &SessionKey<'_>,
        opening: &SessionOpening<'_>,
        cwd: PathBuf,
        extra_dirs: Vec<PathBuf>,
        deadline: Option<tokio::time::Instant>,
        live_siblings: bool,
        recorder: &mut Recorder<'a, S>,
    ) -> Result<Driven, EngineError> {
        let project = self.project(run.project_id).await?;
        let settings = Self::project_settings(&project);
        let candidate = Self::candidate_of(step, phase)?;
        // MOD-42 D10, B-17: a cancel that reached the walk between sessions spawns nothing.
        // MOD-138 M3 D3: under an open walk the session drives on the walk's control, which also
        // carries the walk's cut. MOD-164 F1 (review H1): the capture is the run's end, not a
        // sibling of the walk, so it drives on the run's own control, which no cut reaches.
        let mut control = if capture::is_capture_row(step) || revalidate::is_revalidate_row(step) {
            (self.parts.control)(run.id)
        } else {
            self.session_control(run.id)
        };
        if self.cancel_read(run.id, &control) {
            return Err(EngineError::Cancelled { run: run.id });
        }
        // MOD-44 P28, P31: the run's place, opened before each of its sessions; a refused open
        // fails the step as a spawn failure, before anything is read or spawned for it.
        let place = self.place_of(run).await?;
        Box::pin(self.open_for_session(run, &place)).await?;
        // R1 O-M2: read again for each session, so a relay the first read could not bind is
        // tried again rather than kept missing for the run's life.
        let target_session = place.there.as_ref().and_then(|there| {
            self.parts.targets.map_or_else(
                || there.session.clone(),
                |targets| targets.session(run.id, there),
            )
        });
        // MOD-10 D12: the walk's secrets, resolved by this live path's entry (blueprint A-1) and
        // read from the cell here; a provider-less project's env stays empty.
        let mut env = self
            .parts
            .secrets
            .env_for(&project)
            .await
            .map_err(EngineError::Secrets)?;
        // MOD-89 D2-D6: the trees this session can read, checked once its secrets are known (a
        // secrets refusal wins) and before any tool host or driver exists. Boxed: the walk's
        // frames sit near the debug stack (MOD-10 M3).
        //
        // Review L5 (MOD-42 I-6): a cancel that landed during the scan owns the terminal status,
        // so a refusal met with one pending answers `Cancelled` rather than fail the step.
        if let Err(err) =
            Box::pin(self.check_env_files(run, step, &project, &cwd, &extra_dirs)).await
        {
            if matches!(err, EngineError::EnvFiles { .. }) && self.cancel_read(run.id, &control) {
                return Err(EngineError::Cancelled { run: run.id });
            }
            return Err(err);
        }
        // MOD-42 D9: the agent's own policy (a judge call's is the judge agent's: `candidate_of`
        // over the judge phase).
        let policy = (self.parts.policy)(candidate.agent_id);
        // MOD-11 D16: the base exposure carries `command_run` per the phase's queue mode, the
        // fan-out and the item's tags, and (R1 C) only when a tool host can serve it; the prompt's
        // section uses the same helper. A judge's phase is `off` (`fanout.rs`) and a host-less
        // engine exposes nothing, so neither reads the item.
        let exposed = self.parts.tools.is_some()
            && phase.command_queue != htui_core::model::CommandQueue::Off
            && {
                let item = self.item(Self::item_of(run)?).await?;
                self.command_run_exposed(phase, &item.required_tags, live_siblings)
            };
        let base = ToolExposure {
            command_run: exposed,
            ..ToolExposure::default()
        };
        // MOD-26 D10, D12: the persona narrows the agent's exposure and policy, never widens them
        // (I-1); a persona-less step is exactly today's (I-7).
        let (mut tools, mut policy) = match persona {
            Some(persona) => htui_agent::persona::narrow(&base, &policy, persona),
            None => (base, policy),
        };
        // MOD-11 D17 (R-MCP-4): an exposed step's policy opens with one `reject_once` per OQ-5
        // prefix, ahead of the persona's and the agent's rules, on both branches.
        if tools.command_run {
            let denials = htui_core::model::kind::HEAVY_COMMAND_PREFIXES
                .iter()
                .map(|prefix| htui_agent::driver::PermissionRule {
                    matcher: htui_agent::driver::PermissionMatch {
                        tool_kind: Some("execute".to_owned()),
                        command_prefix: Some((*prefix).to_owned()),
                        command_word: true,
                        ..htui_agent::driver::PermissionMatch::default()
                    },
                    answer: htui_agent::event::PermissionOptionKind::RejectOnce,
                    reason: format!("run `{prefix}` through htui's `command_run` tool (R-MCP-4)"),
                });
            policy.rules.splice(0..0, denials);
        }
        // MOD-127 M2 D7: the frozen servers this step's agent can carry, planned by the same pass
        // that wrote the prompt's `mcp_choices`; the driver is read for its caps first. A run made
        // before M2 froze no pick, so it is empty and nothing is decoded or resolved live.
        // MOD-127 M3 D7: the frozen env presets likewise, over the same **unmerged** secrets, so a
        // preset's key never satisfies a server's `Secret`; merged into `env` just before the spec.
        let driver = (self.parts.driver)(&candidate, key);
        let (mcp, env_plan) = if phase.mcp.is_empty() && phase.env.is_empty() {
            (
                crate::tools::McpPlan::default(),
                crate::tools::EnvPlan::default(),
            )
        } else {
            let decoded;
            let snapshot = match snapshot {
                Some(snapshot) => snapshot,
                None => {
                    decoded = Self::snapshot_of(run)?;
                    &decoded
                }
            };
            let toolbox = snapshot.toolbox.as_ref();
            (
                crate::tools::plan_mcp(toolbox, &phase.mcp, driver.caps(), &env),
                crate::tools::plan_env(toolbox, &phase.env, &env),
            )
        };
        // MOD-11 D10, B-17 (H-25): declared before `session`, so the session — and its agent
        // process — drops first and the token dies after it. Boxed (I-8).
        let lease = match &self.parts.tools {
            Some(host) => Some(
                Box::pin(self.open_tools(
                    host.as_ref(),
                    run,
                    step,
                    phase,
                    &candidate,
                    &project,
                    &cwd,
                    &extra_dirs,
                    tools.command_run,
                    target_session.as_ref(),
                ))
                .await?,
            ),
            None => None,
        };
        // MOD-11 R1 M2: htui's own advertised tools (but the `ASKING_TOOLS`)
        // are pre-approved after every rule above, so they only replace the default `ask`.
        if let Some(lease) = &lease {
            crate::tools::pre_approve(&mut policy, lease);
        }
        // MOD-127 M2 D9: each server's `deny` first among the rules and in `tools.deny`, then its
        // `allow` pre-approved; `tools.allow` is a real allow-list and is never fed.
        crate::tools::apply_mcp_tools(&mut policy, &mut tools.deny, &mcp);
        // MOD-127 M3 D7: the presets over the project's secrets, after every plan that reads the
        // unmerged map; the agent row's launch env sits beneath both, and the drivers' billing
        // strip and session mark still run after.
        //
        // MOD-117 D8: the run's component layer goes beneath, after `plan_mcp`/`plan_env` read the
        // unmerged map (a component var never satisfies a server's `Secret`): component vars <
        // passwords < the resolved map < presets. A clash is warned by name, never by value.
        let mut layered = self.parts.secrets.component_env().as_map().clone();
        let clashes: Vec<&str> = env
            .keys()
            .filter(|name| layered.contains_key(*name))
            .map(String::as_str)
            .collect();
        if !clashes.is_empty() {
            tracing::warn!(
                run = %run.id,
                step = %step.id,
                names = ?clashes,
                "the project's secrets override these component variables"
            );
        }
        layered.extend(env);
        env = layered;
        env_plan.apply(&mut env);
        // MOD-44 P24: htui's own server as an agent on the target reaches it, through the relay
        // the run's place mounts; a place without one cannot serve htui's tools there, and its
        // decorator says why in its own words (MOD-131 P21).
        let own = match (&lease, &target_session, &self.parts.tools) {
            (Some(lease), Some(there), Some(host)) => match &there.relay {
                Some(relay) => Some(host.relayed(&lease.spec, &relay.binary, &relay.address)),
                None => {
                    return Err(EngineError::Driver(DriverError::Spawn(
                        there.decorator.relay_missing(),
                    )));
                }
            },
            (Some(lease), _, _) => Some(lease.spec.clone()),
            (None, _, _) => None,
        };
        // MOD-44 P19: a placed session starts from the launch recorded on the target box.
        let session_place = match &target_session {
            Some(there) => Some(htui_agent::placement::SessionPlace {
                decorator: Arc::clone(&there.decorator),
                launch: self.launch_on_target(run, candidate.agent_id).await?,
                mcp_dir: there.mcp_dir.clone(),
            }),
            None => None,
        };

        let spec = SessionSpec {
            agent_id: candidate.agent_id,
            step_id: step.id,
            cwd,
            // Plan D28: every tree that is not under `cwd` — the second repo of a
            // `shared_serialized` or `local` step, which lives in its own checkout somewhere else
            // on the box. An agent that cannot read it cannot work in it.
            extra_dirs,
            // R-SEC-2, MOD-10 D12: the resolved map, exactly; never htui's own environment
            // (spec.env is applied last, `cli/mod.rs:401-419`).
            env,
            model: Some(candidate.model.clone()),
            tools,
            // htui's own server, then the bound ones by name (MOD-127 M2 D7).
            mcp: own.into_iter().chain(mcp.specs).collect(),
            permission: policy.clone(),
            retain_raw: settings.keep_raw_events,
            // MOD-125 M3 D5: a resumed stopped step reopens its own session.
            resume: match opening {
                SessionOpening::Resume { session_ref, .. } => Some(session_ref.clone()),
                SessionOpening::Fresh(_) | SessionOpening::Continue { .. } => None,
            },
            // MOD-12 M2 D6: the recorder's cap, so the two read one number (D83).
            budget_micros: recorder.run_cap().map(|cap| cap.micros),
            prompt: lease.as_ref().and_then(|lease| lease.prompt.clone()),
            place: session_place,
        };
        // MOD-37 M4 (review L3): `deadline` was fixed before the start, so the start counts
        // against it; the start itself is not under it - a hung start is bounded by the driver's
        // own handshake timeout. MOD-10 R1 H1: a start error's text (an agent's stderr tail) is
        // masked with the walk's scrubber before any caller writes it.
        // MOD-125 M3 D5: a resumed step's opening (and its fallback) is written here, after the
        // start and before the pump. Boxed: this frame sits in every walk's.
        let mut session =
            Box::pin(self.start_session(driver.as_ref(), spec, step.id, opening, recorder)).await?;
        let now = || self.now();
        let relay = Relay {
            store: self.parts.store,
            owner: self.parts.owner,
            run: run.id,
            step: step.id,
            session: RelaySessionId::new(),
            policy: &policy,
            poll: RELAY_POLL,
            grace: RELAY_GRACE,
            now: &now,
            // MOD-70 D8: the main step's and each candidate's session take follow-ups; a judge
            // call (`fanout_index = -1`, `judge_calls`) never opens a window (PRD Q2).
            follow_ups: step.fanout_index >= 0,
        };
        // MOD-37 M4 D1: under a deadline `drive` runs against a step-local control, which
        // `forward_or_cut` feeds from the run's; without one, against the run's own, and no
        // step-local channel is made.
        // MOD-138 M3 D3: a cancel that reached the run during `driver.start` is in the walk's
        // control before `drive` first reads it.
        let started_cancelled = self.cancel_read(run.id, &control);
        let mut timed = deadline.map(|until| {
            let (local, step_control) = control_channel();
            // A cancel that reached the run during `driver.start` is already the step's.
            if started_cancelled {
                local.send_replace(control.signal());
            }
            (until, local, step_control)
        });
        let (outer, drive_control) = match &mut timed {
            Some((until, local, step_control)) => {
                (Some((*until, &*local, &mut control)), step_control)
            }
            None => (None, &mut control),
        };
        // Boxed, as `pump` boxes it (`record.rs`): `drive`'s state machine inline would grow
        // every walk future past the debug test stack (`every_case_name_dispatches`). It is built
        // here, once for both paths, so the deadline's composite (boxed too) holds only the box:
        // a `drive` built inside it put a second `drive`-sized slot in every poll frame of the
        // session, past the 2 MiB worker stack on the Postgres walk tests.
        let driving = Box::pin(drive(&mut *session, recorder, Some(&relay), drive_control));
        let (driven, cut) = match outer {
            Some((until, local, outer)) => {
                Box::pin(drive_with_deadline(driving, outer, local, until)).await
            }
            None => (driving.await, false),
        };
        // MOD-42 D4, D10: two answers leave the session result before settle can read them.
        match driven {
            // MOD-37 M4 D1: the deadline's own cancel, no run cancel behind it: a cut session,
            // which settles as `DeadlineElapsed` (the `enforce_breach` shape, `record.rs`). The
            // run control is read again here, so a run cancel that landed during the cut's drain
            // still ends the walk as `Cancelled`.
            Err(DriverError::Cancelled) if cut && !self.cancel_read(run.id, &control) => {
                tracing::warn!(run = %run.id, step = %step.id, "the step deadline cut the session");
                Ok(Driven {
                    result: Ok(DoneEvent {
                        stop_reason: StopReason::Cancelled,
                    }),
                    cut: true,
                })
            }
            Err(DriverError::Cancelled) => Err(EngineError::Cancelled { run: run.id }),
            // `is_fenced` makes it `LeaseLost` in `heartbeaten`. Pinned by
            // `a_judge_call_applied_after_the_lease_moved_writes_nothing`: left inner, the judge's
            // fenced session would be a `SessionFailed` that `fail_judge` parks on a stranger's run.
            Err(fenced @ DriverError::Store(StoreError::Fenced { .. })) => {
                Err(EngineError::Driver(fenced))
            }
            // MOD-10 R1 H1: settle, a candidate's note and a judge's failure all read this
            // error's text; it is masked here, once, for every one of them.
            result => Ok(Driven {
                result: result.map_err(|err| remasked_driver(self.parts.scrubber, err)),
                cut: false,
            }),
        }
    }

    /// MOD-125 M3 D5: `driver`'s session started as `opening` says, its follow-up written once
    /// it started (before the pump).
    ///
    /// - `Fresh`: the start, as before M3; the caller's recorder holds the prompt row.
    /// - `Continue`: the start with the handoff, then the handoff as a `follow_up` row.
    /// - `Resume`: the start with `spec.resume` set; on `Ok` the opening is `resumed` and the
    ///   resume text a `follow_up` row. On a failure [`promote::falls_back`] admits with a
    ///   fallback: the opening is `resume_failed`, the `resume_failed` notice is written (a failed
    ///   write is logged, and the walk goes on), and a second start with no `resume` opens with
    ///   the fallback, which is then the `follow_up` row. Any other failure, or none to fall back
    ///   to, is the start's error, as a first run's is.
    ///
    /// A start error's text (an agent's stderr tail) is masked with the walk's scrubber (MOD-10
    /// R1 H1) before anything writes it.
    pub(super) async fn start_session(
        &self,
        driver: &dyn AgentDriver,
        spec: SessionSpec,
        step: StepId,
        opening: &SessionOpening<'_>,
        recorder: &mut Recorder<'a, S>,
    ) -> Result<Box<dyn htui_agent::driver::AgentSession>, EngineError> {
        let masked = |err| remasked_driver(self.parts.scrubber, err);
        let fresh = match opening {
            SessionOpening::Resume {
                fallback: Some(_), ..
            } => Some(SessionSpec {
                resume: None,
                ..spec.clone()
            }),
            SessionOpening::Fresh(_)
            | SessionOpening::Continue { .. }
            | SessionOpening::Resume { fallback: None, .. } => None,
        };
        let first = driver.start(spec, opening.text().to_owned()).await;
        match (first, opening, fresh) {
            (Ok(session), SessionOpening::Fresh(_), _) => Ok(session),
            (Ok(session), SessionOpening::Continue { text }, _) => {
                recorder.record_follow_up(text, self.now()).await?;
                Ok(session)
            }
            (Ok(session), SessionOpening::Resume { text, .. }, _) => {
                self.note_opening(step, StepOpening::Resumed).await;
                recorder.record_follow_up(text, self.now()).await?;
                Ok(session)
            }
            (
                Err(err),
                SessionOpening::Resume {
                    session_ref,
                    fallback: Some(fallback),
                    ..
                },
                Some(fresh),
            ) if promote::falls_back(&err) => {
                let err = masked(err);
                tracing::warn!(%step, %err, "the stopped step's session did not reopen; it opens fresh");
                // The column first, so the Runs pane is truthful even if the row write fails.
                self.note_opening(step, StepOpening::ResumeFailed).await;
                let notice = promote::resume_failed_notice(session_ref, &err.to_string());
                if let Err(record_err) = recorder.record_notice(&notice, self.now()).await {
                    tracing::warn!(%step, %record_err, "the resume_failed row could not be written");
                }
                let session = driver
                    .start(fresh, fallback.clone())
                    .await
                    .map_err(masked)?;
                recorder.record_follow_up(fallback, self.now()).await?;
                Ok(session)
            }
            (Err(err), _, _) => Err(EngineError::Driver(masked(err))),
        }
    }

    /// MOD-125 M3 D5: `run_step.opening` of a resumed stopped step. A failed write is logged and
    /// never fails the walk: the column is a label, and the session is what the step needs.
    pub(super) async fn note_opening(&self, step: StepId, opening: StepOpening) {
        if let Err(err) = self.parts.store.record_opening(step, opening).await {
            tracing::warn!(%err, %step, %opening, "the resumed step's opening could not be recorded");
        }
    }

    /// MOD-11 D10: the session's [`ToolScope`](crate::tools::ToolScope), built from what the walk
    /// holds (never from tool arguments, I-1), opened on `host`. A refusal fails the step as a
    /// spawn failure (never silently drops the server).
    ///
    /// MOD-44 P29a: a session placed on a target (`there`) opens its tools with a
    /// [`PlacedShell`](crate::verify::PlacedShell) over the place's decorator, so its
    /// `command_run` runs there.
    #[allow(
        clippy::too_many_arguments,
        reason = "the session's coordinates as `drive_once` holds them, read here only"
    )]
    pub(super) async fn open_tools(
        &self,
        host: &dyn crate::tools::ToolHost,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
        candidate: &SnapshotCandidate,
        project: &Project,
        cwd: &Path,
        extra_dirs: &[PathBuf],
        command_queue: bool,
        there: Option<&htui_agent::placement::TargetSession>,
    ) -> Result<crate::tools::ToolLease, EngineError> {
        // B-18: the candidate's transport from its agent row; no row advertises no prompt tool.
        let transport = self
            .parts
            .graphs
            .agent(candidate.agent_id)
            .await?
            .map_or(Transport::Acp, |agent| agent.transport);
        let scope = crate::tools::ToolScope {
            run_id: run.id,
            step_id: step.id,
            project_id: run.project_id,
            // MOD-112 M1 D1: the reach the read tools resolve per call.
            workspace_id: run.workspace_id,
            item_id: run.item_id,
            box_id: self.parts.box_id,
            // MOD-44 M3 P48: `box_profile` describes the box the agent runs on.
            work_box_id: run.target_box_id,
            user: self.parts.user,
            fence: StepFence::Lease(self.parts.owner),
            // PRD OQ-5: no item, or no kind, withholds `document_write`.
            output_kind: run
                .item_id
                .and(Some(phase.output_kind.clone()))
                .filter(|kind| !kind.is_empty()),
            hostname: if settings::resolve_box_hostname(Some(&project.settings)) {
                HostnameLine::Shown
            } else {
                HostnameLine::Omitted
            },
            // MOD-11 D16: the exposure `drive_once` resolved, after the persona's narrowing.
            command_queue,
            cwd: cwd.to_path_buf(),
            // MOD-152 D11: the trees `command_run`'s `repo` argument names.
            extra_dirs: extra_dirs.to_vec(),
            transport,
            // MOD-127 M3 D11, D13: `toolbox_add` is offered to no item step until MOD-121.
            toolbox_writes: false,
            coordinator: None,
        };
        let shell = there.map(|there| {
            Arc::new(crate::verify::PlacedShell::new(Arc::clone(
                &there.decorator,
            ))) as Arc<dyn crate::verify::CommandShell>
        });
        let lease = host
            .open_step(scope, shell, self.parts.secrets.component_env())
            .map_err(|err| EngineError::Driver(DriverError::Spawn(err.to_string())))?;
        // MOD-11 D18, the start-time guard: `walk` admitted a CLI agent to a gated phase because
        // this engine hosts the prompt tool; a lease without a port would run it unanswerable.
        if transport == Transport::Cli
            && phase.gate_effective != Gate::Never
            && lease.prompt.is_none()
        {
            return Err(EngineError::Driver(DriverError::Spawn(
                "missing_capability: inline_approval — a gated CLI step needs htui's \
                 permission_prompt tool"
                    .into(),
            )));
        }
        Ok(lease)
    }

    // -- helpers -------------------------------------------------------------------------------

    /// Plan D8: every instant the walk hands a writer comes from here.
    pub(super) fn now(&self) -> DateTime<Utc> {
        self.parts.clock.now()
    }

    /// MOD-44 M3 P48: the prompt's `box` section: the box `run`'s sessions run on. A run whose
    /// target box is this box makes no read; a driven run's is read through the graph source,
    /// falling back to this box's when the source reads no boxes or the row is gone.
    pub(super) async fn work_box_profile(&self, run: &Run) -> Result<BoxProfile, EngineError> {
        if run.target_box_id == self.parts.box_id {
            return Ok(self.parts.box_profile.clone());
        }
        Ok(self
            .parts
            .graphs
            .box_profile(run.target_box_id)
            .await?
            .unwrap_or_else(|| self.parts.box_profile.clone()))
    }

    /// Plan D85: the lease's TTL and heartbeat interval, from `app_setting` with §10's defaults.
    pub(super) fn lease_times(&self) -> LeaseTimes {
        LeaseTimes::from_app(&self.parts.app)
    }

    /// The instant a lease sent at `sent` lapses by at the earliest, on tokio's monotonic clock
    /// (MOD-41 plan D3): `sent` plus the TTL. A TTL that is not a positive span adds nothing, and
    /// one past the platform's last instant answers `sent`, so the heartbeat fences at once
    /// rather than panicking (blueprint F-4).
    pub(super) fn lease_until(&self, sent: tokio::time::Instant) -> tokio::time::Instant {
        let ttl = self
            .lease_times()
            .ttl
            .to_std()
            .unwrap_or(std::time::Duration::ZERO);
        sent.checked_add(ttl).unwrap_or(sent)
    }

    /// MOD-164 D11: the one way the walk ends a run (every terminal `finish_run` the walk and the
    /// gate write). A run that is not ending `cancelled`, is still live (`running` or
    /// `awaiting_approval`, re-read), whose snapshot froze a capture and that has an item runs its
    /// capture step first ([`Self::capture`]), and `finish_run` stays the run's last write. The
    /// capture never moves `to`: whatever it meets settles its own row.
    ///
    /// MOD-164 F1 (review H2): the run's outcome is decided here. One end of a run is in progress
    /// in this engine at a time ([`WalkScopes::end`]): a second, a sibling's terminal path met
    /// during the capture, waits for the first to return and then finds the run finished, so it
    /// runs no capture and its `finish_run` is refused, as a second end's always was. A run
    /// ending `cancelled` waits for nothing: its cancel reaches the capture's session first, and
    /// an end that waited and then reads the run's cancel returns `Cancelled` without writing.
    ///
    /// # Errors
    /// The capture's fence and lease errors and the run's own cancel, before `finish_run` is
    /// written (a cancel's run is ended by the cancel path); `finish_run`'s own. Any other
    /// capture error, and a failed read of the run (review L6), is warned and the run still ends.
    pub(crate) async fn end_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        let mut at = at;
        let _end = if to == RunStatus::Cancelled {
            None
        } else {
            let end = self.walks.end(run).await;
            // An earlier end of this run that returned on the run's own cancel left the run, and
            // its capture row, to the cancel path: a waiting end must not take the row for a
            // crash leftover and end the run `failed` under the cancel (F1 verifier, low).
            if (self.parts.control)(run).signal().is_cancel() {
                return Err(EngineError::Cancelled { run });
            }
            match self.run(run).await {
                Ok(row) => {
                    // A snapshot that does not decode was refused by the walk long before its
                    // end; here it is only "no capture".
                    let capture = Self::snapshot_of(&row)
                        .ok()
                        .and_then(|snapshot| snapshot.capture);
                    if let Some(capture) = capture
                        && row.item_id.is_some()
                        && matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval)
                    {
                        // Boxed: the run end sits at the bottom of the walk's frames, near the
                        // 2 MiB debug stack (MOD-10 M3).
                        match Box::pin(self.capture(&row, &capture)).await {
                            Ok(()) => {}
                            Err(err) if self.passes_through(run, &err) => return Err(err),
                            // A store error before the capture row settled (its read, its
                            // insert): the capture never moves the run's end, so the run still
                            // ends.
                            Err(err) => {
                                tracing::warn!(%run, %err, "the capture step did not settle; the run ends without it");
                            }
                        }
                        // MOD-166 M2: the suspect entries are re-validated after the capture,
                        // under the same gates; it never moves the run's end either.
                        match Box::pin(self.revalidate(&row, &capture)).await {
                            Ok(()) => {}
                            Err(err) if self.passes_through(run, &err) => return Err(err),
                            Err(err) => {
                                tracing::warn!(%run, %err, "the re-validation step did not settle; the run ends without it");
                            }
                        }
                        at = at.max(self.now());
                    }
                }
                // Review L6: the capture is skipped, never the run's end.
                Err(err) => {
                    tracing::warn!(%run, %err, "the run could not be read for its capture; the run ends without it");
                }
            }
            Some(end)
        };
        // MOD-143 S12: a parent never ends over live children (a sibling branch failed it, a
        // cancel, a refusal after some children were created).
        Box::pin(self.cancel_live_children(run)).await?;
        self.parts.store.finish_run(run, to, failure, at).await?;
        Ok(())
    }

    /// The `GateContext` stage 6 and the review loop share.
    pub(super) const fn gate_context<'r>(
        &'r self,
        run: &'r Run,
        snapshot: &'r GraphSnapshot,
    ) -> GateContext<'r, S, C, Self> {
        GateContext {
            store: self.parts.store,
            clock: self.parts.clock,
            run,
            snapshot,
            user: self.parts.user,
            box_id: self.parts.box_id,
            fence: StepFence::Lease(self.parts.owner),
            walk: Some(&self.walks),
            // MOD-164 D11: a run the gate ends is ended by `end_run`, so it captures first.
            end: Some(self),
        }
    }

    /// The run back to `running` after a gate answer (MOD-144: the item is not written). The
    /// answer is the run's compare-and-set: `false` when the run was not `awaiting_approval`,
    /// which only a caller whose unpark is its first write reads (plan D133).
    pub(super) async fn unpark(&self, run: &Run, now: DateTime<Utc>) -> Result<bool, EngineError> {
        Ok(self
            .parts
            .store
            .transition_run(run.id, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await?)
    }

    /// One step compare-and-set on the walk's path; `Ok(false)` is plan D125's
    /// [`EngineError::StaleWrite`], and the walk writes nothing further.
    ///
    /// Plan D144: every `pending -> running` of the walk (a step, a candidate, a judge) goes
    /// through here, and the automatic rejection's `answer_gate` through [`gate::reject_step`].
    /// Stage 3's missing input raises `StaleWrite` on [`Self::fail_hard`]'s `false` too
    /// ([`Self::fail_before_a_token`]).
    ///
    /// Exempt are the writes below; on `Ok(false)` each writes nothing further (plan D17).
    /// - [`Self::fail_hard`] after an error escaped a live step, and [`Self::fail_candidate`]:
    ///   the walk is already failing, and raising `StaleWrite` would only replace the error that
    ///   brought it there.
    /// - The sweep's `interrupt_step` in `recover_step` (a judge, a candidate), in
    ///   `reset_interrupted` and in `never_reset`: the recovery is D96's re-derivation from rows,
    ///   so a step another writer moved is read again rather than raised. `recover_step`'s two
    ///   discard the answer, the other two answer `None`.
    pub(super) async fn move_step(
        &self,
        run: RunId,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if self
            .parts
            .store
            .transition_step(step, from, to, now)
            .await?
        {
            Ok(())
        } else {
            Err(stale_step(run, step, from, to))
        }
    }

    /// MOD-138 M3 D3 (blueprint §3.7, F6): the run `running -> awaiting_approval`, or already
    /// there because a sibling parked it first. Any other status is `stale_run`, as before.
    ///
    /// Only a walk of this engine with a sibling live, or one that already parked, can have
    /// parked it: outside one (a sweep's recovery, a command's window) a parked run is another
    /// writer's, and plan D145's `StaleWrite` stands. This narrows §3.7's unconditional
    /// tolerance (`a_stale_write_mid_sweep_writes_no_note` pins D145). The gate twin reads the
    /// same rule through [`GateContext::walk`]. A recovery (T4, A7) opens a scope of its own
    /// ([`WalkScopes::open_recovery`]) and marks it parked once it parked the run, so its own
    /// later parks, through the engine or the gate, are tolerated and another writer's still
    /// is not.
    pub(super) async fn park_the_run(
        &self,
        run: RunId,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if self
            .parts
            .store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, now)
            .await?
            || (self.walks.shares_park(run)
                && self.run(run).await?.status == RunStatus::AwaitingApproval)
        {
            return Ok(());
        }
        Err(stale_run(
            run,
            RunStatus::Running,
            RunStatus::AwaitingApproval,
        ))
    }

    /// [`Self::move_step`] for the run row.
    pub(super) async fn move_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if self.parts.store.transition_run(run, from, to, now).await? {
            Ok(())
        } else {
            Err(stale_run(run, from, to))
        }
    }

    /// Where the run is, without moving it.
    ///
    /// **`failure` is always `None` here, deliberately.** [`Rest::failure`] is the typed
    /// [`RunFailure`] of the transition that *caused* the stop, and a rest is by definition not
    /// that transition: this is the arm a walk takes when it finds a run already terminal or
    /// already parked, possibly from an earlier call or another process. `run.failure` is a
    /// `String` and [`RunFailure`]'s `Display` is one-way by plan D12 — one vocabulary, one
    /// renderer — so parsing it back would mean a second copy of that grammar in a second module,
    /// which is the drift D12 exists to prevent. A caller that wants the reason of a stop it did
    /// not witness reads `run.failure`, which is the durable record and the row a human reads.
    pub(super) async fn resting(&self, run: &Run) -> Result<Rest, EngineError> {
        let snapshot = Self::snapshot_of(run)?;
        let steps = self.parts.store.run_steps(run.id).await?;
        // MOD-139 M2 (P-14): one reading of a cursor's position, a part's its planner's.
        let position = crate::status::position_of(&cursor(&snapshot, &steps), &steps);
        Ok(Rest {
            run: run.status,
            position,
            failure: None,
        })
    }

    /// The run's own snapshot, decoded. Invariant 2: the walk reads this and never the live graph.
    ///
    /// Only a genuine version mismatch is [`EngineError::SnapshotVersion`]. A row with no snapshot
    /// at all, or one whose blob does not decode, used to be reported as `v: 0` — a version the
    /// snapshot never had, with the serde error thrown away, so the operator was told the engine
    /// was too old to read a run it could in fact read nothing of.
    ///
    /// [`crate::command::snapshot_of`] since milestone 6 (blueprint D184), kept here for the
    /// walk's many call sites.
    pub(super) fn snapshot_of(run: &Run) -> Result<GraphSnapshot, EngineError> {
        crate::command::snapshot_of(run)
    }

    /// Tell the sink a step just went live (R-40). A chat run has no item and is never walked.
    pub(super) fn step_started(&self, run: &Run, step: StepId) {
        if let Ok(item) = Self::item_of(run) {
            self.parts.sink.started(item, run.id, step);
        }
    }

    /// A graph run always has an item; a chat run (`item_id IS NULL`) is MOD-2's and never reaches
    /// the walk.
    pub(super) fn item_of(run: &Run) -> Result<ItemId, EngineError> {
        run.item_id.ok_or(EngineError::RunStatus {
            run: run.id,
            status: run.status,
            expected: "a graph run, which has an item",
        })
    }

    /// The snapshot phase at `position`.
    ///
    /// A position the snapshot does not name is an engine invariant and not a store refusal:
    /// invariant 2 makes the snapshot the only thing a live run reads, so there is no second
    /// source to try and nothing the store did wrong (see [`EngineError::Snapshot`]).
    pub(super) fn phase_at(
        run: RunId,
        snapshot: &GraphSnapshot,
        position: i32,
    ) -> Result<SnapshotPhase, EngineError> {
        crate::command::phase_at(run, snapshot, position)
    }

    /// MOD-139 M2 D1: the node `step` belongs to ([`crate::command::node_of`]), as an owned phase.
    /// A row of any other role than `part` or `stage` maps by its position exactly as
    /// [`Self::phase_at`] reads it, refusal sentence included.
    ///
    /// # Errors
    /// [`EngineError::Snapshot`]: `phase_at`'s for a node row; naming the row, its role and its
    /// position when no node maps a part or a stage row (a stage row, or a part whose planner row
    /// `steps` lacks).
    pub(super) fn node_at(
        run: RunId,
        snapshot: &GraphSnapshot,
        steps: &[RunStep],
        step: &RunStep,
    ) -> Result<SnapshotPhase, EngineError> {
        if !matches!(step.role, StepRole::Part | StepRole::Stage) {
            return Self::phase_at(run, snapshot, step.position);
        }
        crate::command::node_of(snapshot, steps, step)
            .cloned()
            .ok_or_else(|| EngineError::Snapshot {
                run,
                reason: format!(
                    "no node for step {} (a {} row at position {})",
                    step.id, step.role, step.position
                ),
            })
    }

    /// The candidate a step was created for, denormalised back out of the row and the phase.
    ///
    /// The row is authority for `agent_id` and `model` — it is what a resume reads — and the phase
    /// supplies `agent_name`, which `run_step` does not carry.
    pub(super) fn candidate_of(
        step: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<SnapshotCandidate, EngineError> {
        let agent_id = step.agent_id.ok_or_else(|| EngineError::Snapshot {
            run: step.run_id,
            reason: format!(
                "step {} names no agent; stage 1 creates none without one",
                step.id
            ),
        })?;
        let named = phase
            .candidates
            .iter()
            .find(|candidate| candidate.agent_id == agent_id);
        Ok(SnapshotCandidate {
            agent_id,
            agent_name: named.map_or_else(String::new, |candidate| candidate.agent_name.clone()),
            model: step
                .model
                .clone()
                .or_else(|| named.map(|candidate| candidate.model.clone()))
                .unwrap_or_default(),
        })
    }

    /// The document of `phase.output_kind` produced by **this step**, at its highest version.
    ///
    /// Read over **every** version's head (`ReadStore::documents`) and then by id, not through
    /// `documents_of_kinds`, which answers only the item's latest version of each kind
    /// (blueprint F-A): three fan-out candidates each write a version of one kind, and a
    /// latest-only read would find the output of one of them and settle the other two
    /// `missing_output`. The judge's two calls are the same shape — each call's verdict is the
    /// newest `judge` document *this* step wrote (plan D52).
    pub(super) async fn output_of(
        &self,
        item: ItemId,
        phase: &SnapshotPhase,
        step: StepId,
    ) -> Result<Option<Document>, EngineError> {
        let newest = self
            .parts
            .store
            .documents(item)
            .await?
            .into_iter()
            .filter(|head| head.kind == phase.output_kind && head.produced_by_step_id == Some(step))
            .max_by_key(|head| head.version);
        let Some(head) = newest else {
            return Ok(None);
        };
        Ok(self.parts.store.document(head.id).await?)
    }

    /// One item row.
    pub(super) async fn item(&self, id: ItemId) -> Result<Item, EngineError> {
        self.parts
            .store
            .item(id)
            .await?
            .ok_or(EngineError::Store(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            }))
    }

    /// One run row.
    pub(super) async fn run(&self, id: RunId) -> Result<Run, EngineError> {
        self.parts
            .store
            .run(id)
            .await?
            .ok_or(EngineError::Store(StoreError::NotFound {
                entity: "run",
                id: id.to_string(),
            }))
    }

    /// One project row.
    pub(super) async fn project(&self, id: ProjectId) -> Result<Project, EngineError> {
        self.parts
            .store
            .project(id)
            .await?
            .ok_or(EngineError::Store(StoreError::NotFound {
                entity: "project",
                id: id.to_string(),
            }))
    }

    /// One step row of `run`. There is no per-step read on the seam (blueprint H-11), which is why
    /// [`Command::AnswerGate`] and [`Command::RetryStep`] carry the run.
    pub(super) async fn step(&self, run: RunId, step: StepId) -> Result<RunStep, EngineError> {
        self.parts
            .store
            .run_steps(run)
            .await?
            .into_iter()
            .find(|row| row.id == step)
            .ok_or(EngineError::Store(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            }))
    }

    /// `item_kind.name`, for the prompt's `item_kind` line.
    pub(super) async fn item_kind_name(&self, item: &Item) -> Result<String, EngineError> {
        Ok(self
            .parts
            .store
            .item_kinds(item.project_id)
            .await?
            .into_iter()
            .find(|kind| kind.id == item.kind_id)
            .map_or_else(String::new, |kind| kind.name))
    }

    /// `project.settings`, read as defaults when the blob does not decode — [`ProjectSettings`]'s
    /// own rule, since every field of it defaults.
    pub(super) fn project_settings(project: &Project) -> ProjectSettings {
        serde_json::from_value(project.settings.clone()).unwrap_or_default()
    }
}
