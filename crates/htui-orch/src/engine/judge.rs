//! Selection of a fan-out's winner and the judge that picks it.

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
    /// Plan D59's `Select`: route a settled group (plan D49) and land it.
    ///
    /// A judge row already in the slot is a crash's leftover: a `failed` one re-parks with its
    /// own reason and is **not** re-run (D59), and a `pending` one is run with the passing set
    /// recomputed. Otherwise `fanout::route` decides — the group's retry or failure under `never`,
    /// D50's park, the one passing candidate's win (with plan D77's note), or the judge.
    pub(super) async fn select_stage(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let slot: Vec<RunStep> = group_at(&steps, phase.position, attempt)
            .into_iter()
            .cloned()
            .collect();
        let views: Vec<CandidateView> = slot.iter().map(CandidateView::of).collect();
        let pre = prefilter(&views);

        if let Some(judge) = judge_at(&steps, phase.position, attempt) {
            match judge.status {
                StepStatus::Failed | StepStatus::AwaitingApproval => {
                    let reason = judge.gate_note.as_deref().unwrap_or(JUDGE_FAILED);
                    return self
                        .park_selection(run, phase, attempt, &slot, reason)
                        .await
                        .map(Some);
                }
                // MOD-125 M3 D4: a stopped judge re-runs fresh on its own row, as a pending one runs.
                StepStatus::Pending | StepStatus::Stopped => {
                    let passing = pre.passing.iter().map(|view| view.step).collect();
                    return self
                        .run_judge(run, snapshot, phase, attempt, passing, Some(judge.clone()))
                        .await;
                }
                StepStatus::Running
                | StepStatus::Done
                | StepStatus::Superseded
                | StepStatus::Cancelled => {}
            }
        }

        match route(phase.gate_effective, phase.judge.is_some(), &pre) {
            Route::GroupFailed => {
                let now = self.now();
                if may_attempt(attempt + 1, phase.retry_limit) {
                    // §4.2's `never` × `failed` cell for the whole group: retire it, and the
                    // cursor creates `attempt + 1` (plan D49(1)).
                    gate::retire_slot(
                        &self.gate_context(run, snapshot),
                        &steps,
                        phase.position,
                        now,
                    )
                    .await?;
                    return Ok(None);
                }
                let failure = RunFailure::NoSurvivingCandidate {
                    phase: phase.name.clone(),
                };
                self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
                    .await?;
                self.cleanup_walk(run.id).await?;
                Ok(Some(Rest {
                    run: RunStatus::Failed,
                    position: Some(phase.position),
                    failure: Some(failure),
                }))
            }
            Route::Human(reason) => self
                .park_selection(run, phase, attempt, &slot, &reason.to_string())
                .await
                .map(Some),
            Route::AutoWin(winner) => {
                // The note before the selection (plan D77): once `select_fanout` lands, no later
                // pass routes this slot again, so a crash between the two writes would lose the
                // reason for good. This way round it costs, at worst, the note written twice.
                let index = slot
                    .iter()
                    .find(|step| step.id == winner)
                    .map_or(0, |step| step.fanout_index);
                self.note_selection(
                    run,
                    winner,
                    format!(
                        "fan-out `{}` attempt {attempt}: candidate {index} wins as {AUTO_WIN_REASON}",
                        phase.name
                    ),
                    self.now(),
                )
                .await?;
                self.parts
                    .store
                    .select_fanout(
                        run.id,
                        phase.position,
                        attempt,
                        winner,
                        Some(AUTO_WIN_REASON.to_owned()),
                    )
                    .await?;
                self.reconcile_winner(run, &slot, winner).await
            }
            Route::Judge(passing) => {
                self.run_judge(run, snapshot, phase, attempt, passing, None)
                    .await
            }
        }
    }

    /// The selected winner, re-read, reconciled with its slot's other candidates (plan D54(d)).
    pub(super) async fn reconcile_winner(
        &self,
        run: &Run,
        slot: &[RunStep],
        winner: StepId,
    ) -> Result<Option<Rest>, EngineError> {
        let refs: Vec<&RunStep> = slot.iter().collect();
        let siblings = Self::siblings(&refs, winner);
        let winner = self.step(run.id, winner).await?;
        self.reconcile_done_step(run, &winner, &siblings).await
    }

    /// Plan D50's one park shape for a human selection: every candidate as it settled, `selected`
    /// NULL, the run `running -> awaiting_approval`, and one `item_note` naming the phase, the
    /// attempt, each candidate and the reason.
    ///
    /// No step is parked — `park_run`'s deviation from §4.3's propagation rule, for the same
    /// reason — and `run.failure` stays NULL (R-3). A `shared_serialized` group's note says where
    /// the maintainer's checkout was left: at the last sibling's commit, with the base and every
    /// sibling's label named (the plan's Risks row).
    pub(super) async fn park_selection(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        slot: &[RunStep],
        reason: &str,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        // MOD-138 M3 D3: a sibling may have parked the run first.
        self.park_the_run(run.id, now).await?;
        if let Some(item) = run.item_id {
            let candidates = slot
                .iter()
                .map(|step| {
                    format!(
                        "{} {} (verify {})",
                        step.fanout_index,
                        step.status,
                        step.verify_outcome.map_or("none", VerifyOutcome::as_str)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let mut body = format!(
                "fan-out `{}` attempt {attempt} awaits selection: {reason}; candidates: {candidates}",
                phase.name
            );
            if phase.isolation == Isolation::SharedSerialized {
                body.push_str(&self.shared_checkout_note(slot).await?);
            }
            self.note(item, body, None, now).await?;
        }
        Ok(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(phase.position),
            failure: None,
        })
    }

    /// The park note's `shared_serialized` sentence: where the checkout was left, and the base and
    /// each sibling's `htui/<step>` label, which are where a human finds the candidates.
    ///
    /// Only a sibling whose `capture` moved the checkout has a label (M3 D26 labels at capture, and
    /// only a moved `HEAD`), so only those are named. When none did — every sibling refused at
    /// `prepare`, say, on a dirty checkout (plan D72) — the checkout is where the group found it
    /// and the sentence says so instead of naming commits and branches `git` does not have.
    ///
    /// The checkout is at the last sibling's commit only when that sibling moved it. The last
    /// sibling that got past `prepare` (the one with `step_commit` rows) had it reset to the base
    /// (D56); if it then committed nothing — it failed before committing, say — the checkout is
    /// back at the base, and the sentence says that while still naming the earlier labels.
    pub(super) async fn shared_checkout_note(
        &self,
        slot: &[RunStep],
    ) -> Result<String, EngineError> {
        let mut ordered: Vec<&RunStep> = slot.iter().collect();
        ordered.sort_by_key(|step| step.fanout_index);
        let mut bases: Vec<String> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        let mut last_moved = false;
        for step in ordered {
            let commits = self.parts.store.step_commits(step.id).await?;
            if commits.is_empty() {
                continue;
            }
            let mut moved = false;
            for commit in commits {
                let base = format!("{}@{}", commit.repo_id, commit.before_hash);
                if !bases.contains(&base) {
                    bases.push(base);
                }
                moved |= commit.after_hash.is_some();
            }
            if moved {
                labels.push(format!("htui/{}", step.id));
            }
            last_moved = moved;
        }
        if labels.is_empty() {
            return Ok("; no sibling moved the shared checkout".to_owned());
        }
        let at = if last_moved {
            "stays at the last sibling's commit"
        } else {
            "is back at the base"
        };
        let labels = labels.join(", ");
        Ok(format!(
            "; the shared checkout {at} (base {}; labels {labels})",
            bases.join(", ")
        ))
    }

    /// The judge (plan D51-D53): its two prompts, its row, its two sessions, its verdict.
    ///
    /// **The order is blueprint H-8's.** The inputs and both prompts come first and no row is
    /// written for them; a candidate the trimmer dropped from the forward prompt sends the group to
    /// D50's park with no judge row at all (D53). Only then is the judge created — or `existing`,
    /// a crash's `pending` leftover, reused — walked, and moved `pending -> running`. Every failure
    /// from there on (an input that could not be built, an agent the walk skips, a session error,
    /// a verdict that does not parse, is out of range or disagrees) is [`fail_judge`]'s: the judge
    /// `failed` with the reason as its `gate_note`, and the group parked for a human.
    ///
    /// [`fail_judge`]: Self::fail_judge
    pub(super) async fn run_judge(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        passing: Vec<StepId>,
        existing: Option<RunStep>,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-10 D11, D13 (blueprint A-1, A-2, H-14): a judge that is its walk's first live path
        // resolves here; a refusal fails the run, it does not park the selection.
        if let Err(cause) = Box::pin(self.secrets_ready(run)).await? {
            return self
                .refuse_judge_secrets(run, phase, existing.as_ref(), cause)
                .await
                .map(Some);
        }
        let steps = self.parts.store.run_steps(run.id).await?;
        let slot: Vec<RunStep> = group_at(&steps, phase.position, attempt)
            .into_iter()
            .cloned()
            .collect();
        let mut survivors: Vec<&RunStep> = slot
            .iter()
            .filter(|step| passing.contains(&step.id))
            .collect();
        survivors.sort_by_key(|step| step.fanout_index);

        // -- 1. inputs and both orderings, before any row (H-8) --------------------------------
        let prompts = self
            .judge_prompts(run, snapshot, phase, attempt, &survivors)
            .await?;
        if let Ok(JudgePrompts { forward, .. }) = &prompts
            && let Some(index) = dropped_candidate(forward)
        {
            let reason = HumanReason::CandidateDropped(index).to_string();
            return self
                .park_selection(run, phase, attempt, &slot, &reason)
                .await
                .map(Some);
        }

        // -- 2. the row, and the judge's own walk (D51, F-I) ----------------------------------
        let (judge, candidate) = self
            .judge_row(run, snapshot, phase, attempt, existing)
            .await?;
        let now = self.now();
        // Plan D144: a judge another writer moved is `StaleWrite` (D125). MOD-125 M3 D4: a
        // stopped judge moves `stopped -> running` on its own row.
        self.move_step(run.id, judge.id, judge.status, StepStatus::Running, now)
            .await?;
        self.step_started(run, judge.id);
        let prompts = match prompts {
            Ok(prompts) => prompts,
            Err(failure) => {
                return self
                    .fail_judge(run, phase, attempt, &judge, &slot, failure)
                    .await
                    .map(Some);
            }
        };
        let candidate = match candidate {
            Ok(candidate) => candidate,
            Err(failure) => {
                return self
                    .fail_judge(run, phase, attempt, &judge, &slot, failure)
                    .await
                    .map(Some);
            }
        };

        // -- 3. two fresh sessions, the second reversed (D52) ---------------------------------
        let indices: Vec<i32> = survivors.iter().map(|step| step.fanout_index).collect();
        let verdict = match self
            .judge_sessions(run, snapshot, phase, attempt, &judge, &candidate, &prompts)
            .await
        {
            Ok(Ok(documents)) => decide(&documents, &indices),
            Ok(Err(failure)) => Err(failure),
            // MOD-42 I-6: no `fail_judge` for a cancel; the judge stays `running` for
            // `cancel_leased`.
            Err(err @ EngineError::Cancelled { .. }) => return Err(err),
            // D4: nor for a lost fence; the run is a stranger's, and `heartbeaten` makes it
            // `LeaseLost`.
            Err(err) if is_fenced(&err) => return Err(err),
            Err(err) => Err(JudgeFailure::SessionFailed(failure_text(
                &judge_phase_name(&phase.name),
                &err,
            ))),
        };
        let (winner, reason) = match verdict {
            Ok(verdict) => verdict,
            Err(failure) => {
                return self
                    .fail_judge(run, phase, attempt, &judge, &slot, failure)
                    .await
                    .map(Some);
            }
        };

        // -- 4. the winner: `select_fanout` moves the judge `running -> done` with the reason --
        let Some(winner) = survivors
            .iter()
            .find(|step| step.fanout_index == winner)
            .map(|step| step.id)
        else {
            // `decide` range-checked it against these same rows.
            return Ok(None);
        };
        // The judge is `running` here, so an escaped `?` would leave it and the run `running`
        // forever: a store error is `fail_judge`'s like any other, and is still raised.
        if let Err(err) = self
            .settle_judge(run, phase, attempt, &judge, winner, reason)
            .await
        {
            if let Err(also) = self
                .fail_judge(
                    run,
                    phase,
                    attempt,
                    &judge,
                    &slot,
                    JudgeFailure::SessionFailed(err.to_string()),
                )
                .await
            {
                tracing::warn!(step = %judge.id, %also, "a judge whose settle failed was not parked");
            }
            return Err(err);
        }
        self.reconcile_winner(run, &slot, winner).await
    }

    /// Step 4 of [`run_judge`](Self::run_judge): the judge's settle, then `select_fanout` moving
    /// it `running -> done` beside the winner with the reason.
    pub(super) async fn settle_judge(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        judge: &RunStep,
        winner: StepId,
        reason: String,
    ) -> Result<(), EngineError> {
        let now = self.now();
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                judge.id,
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
        self.parts
            .store
            .select_fanout(run.id, phase.position, attempt, winner, Some(reason))
            .await?;
        Ok(())
    }

    /// The judge's inputs and both orderings (plan D53), with nothing written.
    ///
    /// `task` is the seq-0 `prompt` text the lowest-index survivor recorded — replayed, not
    /// re-assembled (ANA-5 `:1256-1263`). One [`JudgeCandidate`] per survivor: its verify outcome
    /// and exit code, its output document, `Isolator::diff` over its rows (an error is a trim note,
    /// the diff is advisory, D55) and its last `command_run` output. The template is the snapshot's
    /// pinned one, else the latest `judge` row (D53); the budget is the judged phase's; every other
    /// section is empty, and `phase` renders as the **judged** phase's name (blueprint F-G).
    /// Skills are the judged phase's candidates, resolved as the phase step resolves them (MOD-9
    /// D44, D48); a judge body without `{{skills}}` — the default one among them — records them
    /// `not_placed`. Commands are the judged phase's frozen ones; a judge body cannot place
    /// `{{commands}}`, so each is recorded `not_placed` (MOD-127 M3 D10).
    ///
    /// The inner `Err` is a [`JudgeFailure`] the caller lands on a judge row: a candidate with no
    /// recorded prompt or an assembly refusal is `judge_session_failed`, and no template at all is
    /// `judge_unavailable`.
    pub(super) async fn judge_prompts(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        survivors: &[&RunStep],
    ) -> Result<Result<JudgePrompts, JudgeFailure>, EngineError> {
        let item = Self::item_of(run)?;
        let row = self.item(item).await?;
        let project = self.project(row.project_id).await?;
        let mut notes = Vec::new();

        let Some(first) = survivors.first() else {
            return Ok(Err(JudgeFailure::SessionFailed(
                "no candidate to judge".to_owned(),
            )));
        };
        let task = self
            .parts
            .store
            .step_events(first.id)
            .await?
            .unwrap_or_default()
            .into_iter()
            .find(|event| event.seq == 0 && event.kind == EventKind::Prompt)
            .and_then(|event| {
                event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let Some(task) = task else {
            return Ok(Err(JudgeFailure::SessionFailed(format!(
                "candidate {} recorded no prompt to replay as the task",
                first.fanout_index
            ))));
        };

        let mut candidates = Vec::with_capacity(survivors.len());
        for step in survivors {
            let document =
                self.output_of(item, phase, step.id)
                    .await?
                    .map(|document| InputDocument {
                        kind: document.kind,
                        version: document.version,
                        body: document.body,
                    });
            let trees = self.parts.store.step_trees(step.id).await?;
            let commits = self.parts.store.step_commits(step.id).await?;
            let diff = match self.place_of(run).await?.trees.diff(&trees, &commits).await {
                Ok(diff) => diff,
                Err(err) => {
                    notes.push(format!(
                        "judge_candidate:{} diff unavailable: {err}",
                        step.fanout_index
                    ));
                    None
                }
            };
            let verification_tail = self
                .parts
                .store
                .command_runs(step.id)
                .await?
                .pop()
                .and_then(|row| row.output);
            candidates.push(JudgeCandidate {
                fanout_index: step.fanout_index,
                verify: match step.verify_outcome {
                    Some(VerifyOutcome::Pass) => Some(true),
                    Some(VerifyOutcome::Fail) => Some(false),
                    Some(VerifyOutcome::Unavailable) | None => None,
                },
                exit_code: step.verify_exit_code,
                document,
                diff,
                verification_tail,
            });
        }

        let pinned = phase
            .judge
            .as_ref()
            .and_then(|judge| judge.template.as_ref());
        let template = match pinned {
            Some(pinned) => {
                self.parts
                    .graphs
                    .prompt_template(project.id, &pinned.name, Some(pinned.version))
                    .await?
            }
            None => {
                self.parts
                    .graphs
                    .prompt_template(project.id, JUDGE_TEMPLATE, None)
                    .await?
            }
        };
        let Some(template) = template else {
            return Ok(Err(JudgeFailure::Unavailable(format!(
                "no `{JUDGE_TEMPLATE}` template"
            ))));
        };

        let kind = self.item_kind_name(&row).await?;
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
        let commands = crate::tools::frozen_commands(snapshot.toolbox.as_ref(), &phase.commands);
        let (caps, _scan, _deadline) = settings::resolve_excerpt_caps(&self.parts.app);
        let work_box = self.work_box_profile(run).await?;
        let spec = |reverse: bool| PromptSpec {
            role: TemplateRole::of_name(&template.name),
            template: TemplateRef {
                name: template.name.clone(),
                version: template.version,
            },
            body: template.body.clone(),
            item_key: format!("{}:{}", project.slug, row.key),
            item_title: row.title.clone(),
            item_kind: kind.clone(),
            item_body: row.body.clone(),
            // Blueprint F-G: the judge body renders `{{phase}}` as the phase being judged; only
            // the step row carries `<phase>:judge`.
            phase: phase.name.clone(),
            output_kind: Some(JUDGE_KIND.to_owned()),
            attempt,
            documents: Vec::new(),
            upstream: Vec::new(),
            box_profile: work_box.clone(),
            // MOD-33 D267, D272: the judge body cannot place `{{box}}`, so the switch decides
            // nothing here — the hostname is neither rendered nor masked (it is masked only where
            // `{{box}}` is placed); the replayed task keeps whatever the candidate saw.
            box_hostname: settings::resolve_box_hostname(Some(&project.settings)),
            // MOD-9 D44, D48: the judged phase's candidates, the same list for both orders.
            skills: skills.clone(),
            // MOD-127 M3 D9, D10: the judged phase's frozen commands. A judge cannot place
            // `{{commands}}`, so the assembler records each `not_placed` and renders none.
            commands: commands.clone(),
            // No pass for a judge (plan D109): its placeholder set cannot place `{{excerpts}}`
            // (`template.rs:188-215`), so a file read here could only reach the audit.
            // MOD-26 OQ-2: a judge runs under no persona, whatever the judged phase names.
            persona: None,
            // MOD-163 D18: a judge carries no memory.
            memory: None,
            // MOD-139 M2 D10: a judge works no part.
            part: None,
            // MOD-139 M3 D5: nor integrates any.
            premerge: None,
            parts: Vec::new(),
            excerpts: no_excerpts(caps),
            // MOD-9 D123: a judge runs in no tree (`prepare(…, &[], Isolation::Local, None)`) and
            // gets no pass, so a placed `glob` winner records `no_path` truthfully; the default
            // judge body places no `{{skills}}` and records `not_placed`.
            step_files: StepFiles::default(),
            command_queue: false,
            // MOD-11 D19: the judge's own kind is `JUDGE_KIND`, never empty, so the trailer
            // follows the tool host alone.
            document_tool: self.parts.tools.is_some(),
            verify_failure: None,
            previous_diff: None,
            judge: Some(judge_inputs(task.clone(), candidates.clone(), reverse)),
            handoff: None,
            budget: settings::resolve_budget(
                phase.token_budget,
                Some(&project.settings),
                &self.parts.app,
            ),
            max_skill_tokens: settings::resolve_max_skill_tokens(&self.parts.app),
            estimator: TokenEstimator::DEFAULT,
            notes: notes.clone(),
        };
        // The assembler reverses the candidates itself (`prompt/mod.rs:573-580`), so both calls
        // hand it the same list and differ only in `reverse` (plan D53).
        let assembled = assemble(&spec(false), self.parts.scrubber)
            .and_then(|forward| Ok((forward, assemble(&spec(true), self.parts.scrubber)?)));
        Ok(match assembled {
            Ok((forward, reversed)) => Ok(JudgePrompts {
                forward,
                reversed,
                template: SnapshotTemplate {
                    name: template.name.clone(),
                    version: template.version,
                },
            }),
            Err(err) => Err(JudgeFailure::SessionFailed(err.to_string())),
        })
    }

    /// The judge's row and the candidate it runs as (plan D51, blueprint F-I).
    ///
    /// `existing` is reused as it is. Otherwise the row is created at `fanout_index = -1`, named
    /// `<phase>:judge`, whatever the judge's walk says — a judge the walk skips is still created and
    /// then failed, so the reason is on a row. The inner `Err` is that reason: no `agent` row (the
    /// row is then created with no agent, which `create_step` would otherwise refuse), no model
    /// to run, or the walk's own skip with the phase's gate read as `never`, because the judge
    /// answers no permission.
    pub(super) async fn judge_row(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        existing: Option<RunStep>,
    ) -> Result<(RunStep, Result<SnapshotCandidate, JudgeFailure>), EngineError> {
        let Some(judge) = phase.judge.as_ref() else {
            let failure = JudgeFailure::Unavailable(HumanReason::NoJudge.to_string());
            let row = match existing {
                Some(row) => row,
                None => self.create_judge(run, phase, attempt, None, None).await?,
            };
            return Ok((row, Err(failure)));
        };
        let agent = self.parts.graphs.agent(judge.agent_id).await?;
        let (agent_id, model, choice) = match &agent {
            None => (
                None,
                None,
                Err(JudgeFailure::Unavailable("no agent row".to_owned())),
            ),
            Some(agent) => match judge_candidate(judge, agent) {
                None => (
                    Some(agent.id),
                    None,
                    Err(JudgeFailure::Unavailable("no model".to_owned())),
                ),
                Some(candidate) => {
                    let walk = self
                        .walk_candidates(
                            run,
                            snapshot,
                            core::slice::from_ref(&candidate),
                            Gate::Never,
                        )
                        .await?;
                    let model = Some(candidate.model.clone());
                    let choice = match walk.skipped.first() {
                        Some(skipped) => Err(JudgeFailure::Unavailable(skipped.cause.to_string())),
                        None => Ok(candidate),
                    };
                    (Some(agent.id), model, choice)
                }
            },
        };
        let row = match existing {
            Some(row) => row,
            None => {
                self.create_judge(run, phase, attempt, agent_id, model)
                    .await?
            }
        };
        Ok((row, choice))
    }

    /// `create_step` for a judge: `fanout_index = -1` at the group's slot, `<phase>:judge`.
    pub(super) async fn create_judge(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        agent_id: Option<AgentId>,
        model: Option<String>,
    ) -> Result<RunStep, EngineError> {
        Ok(self
            .parts
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run.id,
                position: phase.position,
                attempt,
                fanout_index: JUDGE_FANOUT_INDEX,
                phase_name: judge_phase_name(&phase.name),
                agent_id,
                model,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await?)
    }

    /// The judge's two sessions under one recorder (plan D52), and the document each wrote.
    ///
    /// The judge runs in no tree: `prepare(…, &[], Local, None)` gives a scratch `cwd` and no row
    /// (D51). The forward text is `record_prompt_digesting` at seq 0, through `open_recorder` —
    /// `prompt_digest` and `set_step_prompt` are the forward prompt's, and a judge places no
    /// `{{box}}`, so its sent and digest texts are one string (MOD-33 D271) — and the reversed
    /// text is a `follow_up` opening turn 1. The
    /// recorder is finished on every path; a cap breach over the two is `judge_session_failed`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the run and its snapshot, the judged phase, the group's attempt, the judge's row \
                  and agent and both prompts; bundling them would name a struct used here only"
    )]
    pub(super) async fn judge_sessions(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        judge: &RunStep,
        candidate: &SnapshotCandidate,
        prompts: &JudgePrompts,
    ) -> Result<Result<[Document; 2], JudgeFailure>, EngineError> {
        let prepared = self
            .place_of(run)
            .await?
            .trees
            .prepare(run.id, judge.id, &[], Isolation::Local, None)
            .await?;
        let jp = judge_phase(phase, prompts.template.clone(), candidate);
        // MOD-127 M2 D6, D10: a judge shares its phase's picks, launched by the judge's own agent;
        // its env presets too (M3 D7). Its prompt places no command (M3 D9).
        let mut record = prompts.forward.trim.clone();
        (record.mcp_choices, record.env_choices) =
            Box::pin(self.toolbox_choices(run, snapshot, judge, &jp)).await?;
        let trim = record
            .to_value(self.parts.scrubber)
            .map_err(htui_agent::RecordError::from)?;
        self.parts
            .store
            .set_step_prompt(
                StepFence::Lease(self.parts.owner),
                judge.id,
                &prompts.forward.digest,
                &trim,
            )
            .await?;

        // MOD-125 M3 D4: a stopped judge with session rows re-runs fresh, both calls, on its
        // continuing log: no second prompt row, and each call's text a follow-up. Its prompts are
        // rebuilt from the same rows, so the digest and trim above are its first run's again.
        let events = if judge.status == StepStatus::Stopped {
            self.parts
                .store
                .step_events(judge.id)
                .await?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let rerun = !events.is_empty();
        // The judge document the stopped attempt left newest, which no re-run call may read as
        // its own (`output_of` is newest-by-version).
        let stale = self
            .output_of(Self::item_of(run)?, &jp, judge.id)
            .await?
            .map(|document| document.id);
        let start = if rerun {
            RecorderStart::Tail(events)
        } else {
            RecorderStart::Prompt(&prompts.forward)
        };
        let (mut recorder, cap_batch) = self.open_recorder(run, judge, start).await?;
        let calls = self
            .judge_calls(
                run,
                snapshot,
                &jp,
                attempt,
                judge,
                prompts,
                &prepared,
                &mut recorder,
                rerun,
                stale,
            )
            .await;
        let finished = recorder.finish().await;
        let documents = match calls? {
            Ok(documents) => documents,
            Err(failure) => return Ok(Err(failure)),
        };
        if let Some(breach) = finished?.cap_breach {
            return Ok(Err(JudgeFailure::SessionFailed(format!(
                "{} ({breach:?})",
                gate::StepFailure::CapBreached { batch: cap_batch }
            ))));
        }
        Ok(Ok(documents))
    }

    /// Call 0 and call 1 of [`judge_sessions`](Self::judge_sessions): each drives a fresh session
    /// keyed `(<phase>:judge, attempt, -1, call)`, hands its `done` to the sink, and reads the
    /// newest `judge` document the judge step wrote — which must be **new** after each call.
    ///
    /// MOD-125 M3 D4: on a stopped judge's re-run (`rerun`), call 0's text is a follow-up too (the
    /// log's prompt row is the first run's), and `stale`, the newest document before the calls,
    /// is never new: a re-run call that writes nothing is `MissingDocument`, not the stopped
    /// attempt's verdict read again.
    #[expect(
        clippy::too_many_arguments,
        reason = "the judge's row and phase, its two prompts, its tree and the recorder both calls \
                  share, and a re-run's two facts (MOD-125 M3 D4); bundling them would name a \
                  struct used here only"
    )]
    pub(super) async fn judge_calls(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        jp: &SnapshotPhase,
        attempt: i32,
        judge: &RunStep,
        prompts: &JudgePrompts,
        prepared: &crate::isolate::Prepared,
        recorder: &mut Recorder<'a, S>,
        rerun: bool,
        stale: Option<DocumentId>,
    ) -> Result<Result<[Document; 2], JudgeFailure>, EngineError> {
        let item = Self::item_of(run)?;
        let mut documents: Vec<Document> = Vec::with_capacity(2);
        for (call, text) in [(0, &prompts.forward.text), (1, &prompts.reversed.text)] {
            if call > 0 || rerun {
                recorder.record_follow_up(text, self.now()).await?;
            }
            let key = SessionKey {
                phase: &judge.phase_name,
                attempt,
                fanout_index: judge.fanout_index,
                call,
            };
            let done = match self
                .drive_once(
                    run,
                    Some(snapshot),
                    judge,
                    jp,
                    // MOD-26 OQ-2: the judge runs without a persona; its `{{task}}` replays the
                    // candidate's prompt, frame included.
                    None,
                    &key,
                    &SessionOpening::Fresh(text),
                    prepared.cwd.clone(),
                    prepared.extra_dirs.clone(),
                    // The maintainer's M4 scope: judge calls stay untimed (no `started_at` of
                    // their own).
                    None,
                    // MOD-139 M2 D13: a judge's phase is `off`; it never reads its siblings.
                    false,
                    recorder,
                )
                .await?
                .result
            {
                Ok(done) => done,
                // MOD-42 I-6 (F-4): `Cancelled` and a lost fence leave `drive_once` as its outer
                // `Err`, through the `?` above; this arm sees only the session's own errors.
                Err(err) => return Ok(Err(JudgeFailure::SessionFailed(err.to_string()))),
            };
            self.parts
                .sink
                .after_done(item, judge, jp, &key, &done)
                .await?;
            let document = self.output_of(item, jp, judge.id).await?;
            match document {
                Some(document)
                    if Some(document.id) != stale
                        && !documents.iter().any(|seen| seen.id == document.id) =>
                {
                    documents.push(document);
                }
                _ => return Ok(Err(JudgeFailure::MissingDocument { call })),
            }
        }
        let [forward, reversed]: [Document; 2] =
            documents.try_into().map_err(|_| EngineError::Snapshot {
                run: run.id,
                reason: "the judge's two calls did not yield two documents".to_owned(),
            })?;
        Ok(Ok([forward, reversed]))
    }

    /// Plan D51's failure: the judge `running -> awaiting_approval`, then `answer_gate(Rejected,
    /// reason)` → `failed` with the reason as its `gate_note` — the two writes `gate::apply` uses
    /// for an automatic review rejection, and the only way a `gate_note` reaches a failed row —
    /// then D50's park, naming the same reason.
    pub(super) async fn fail_judge(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        judge: &RunStep,
        slot: &[RunStep],
        failure: JudgeFailure,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        self.move_step(
            run.id,
            judge.id,
            StepStatus::Running,
            StepStatus::AwaitingApproval,
            now,
        )
        .await?;
        gate::reject_step(self.parts.store, run.id, judge.id, failure.to_string(), now).await?;
        let reason = HumanReason::JudgeFailed(failure).to_string();
        self.park_selection(run, phase, attempt, slot, &reason)
            .await
    }

    /// MOD-10 D13 on the judge path (blueprint A-2): the run fails with the refusal, not the
    /// selection. A crash's `pending` judge row, or a `stopped` one (MOD-125 M3 D4) (`existing`),
    /// is moved from its own status to `running` and settled by [`fail_hard`](Self::fail_hard)
    /// (neither `pending -> failed` nor `stopped -> failed` is a move it makes); with no row, the
    /// run is failed and cleaned up directly, as `Route::GroupFailed`'s terminal arm does.
    pub(super) async fn refuse_judge_secrets(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        existing: Option<&RunStep>,
        cause: SecretError,
    ) -> Result<Rest, EngineError> {
        let failure = RunFailure::SecretsRefused { cause };
        let reason = failure.to_string();
        match existing {
            Some(judge) => {
                // Plan D144: a judge another writer moved is `StaleWrite` (D125). MOD-125 M3 D4:
                // a stopped judge moves from `stopped`.
                self.move_step(
                    run.id,
                    judge.id,
                    judge.status,
                    StepStatus::Running,
                    self.now(),
                )
                .await?;
                self.fail_hard(run, judge, &reason).await?;
            }
            None => {
                self.end_run(run.id, RunStatus::Failed, Some(&reason), self.now())
                    .await?;
                self.cleanup_walk(run.id).await?;
            }
        }
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }
}
