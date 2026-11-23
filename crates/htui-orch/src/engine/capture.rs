//! MOD-164 D11: the run-end capture step, [`Engine::capture`].
//!
//! [`Engine::end_run`] calls it before the run's `finish_run` when the run is not ending
//! `cancelled`, is still live, its snapshot froze a capture and it has an item. It runs at most
//! once per run, on one `stage` row at [`CAPTURE_POSITION`] keyed [`CAPTURE_KEY`]: a one-off
//! light-model turn shaped like the judge's (`run_judge`), shown the run's evidence pack and
//! asked for at most
//! [`MEMORY_RUN_WRITE_CAP`](htui_core::model::MEMORY_RUN_WRITE_CAP) memory entries, which are
//! checked against the pack and written through `write_run_memory`. Whatever the turn meets settles
//! the capture row; the run's own status never moves.

use std::collections::{BTreeMap, BTreeSet};

use htui_core::capture::{
    CAPTURE_TEMPLATE, CaptureOutput, CitedKey, EvidencePack, capture_prompt, capture_trigger,
    parse_capture,
};
use htui_core::model::{
    CAPTURE_KEY, CAPTURE_POSITION, CommandQueue, Gate, Isolation, ItemId, MemoryEntryId,
    NewMemoryPin, NewRunMemory, NewRunStep, NodeRole, RepoId, Run, RunId, RunMemoryWrite, RunStep,
    SnapshotCandidate, SnapshotCapture, SnapshotCaptureModel, SnapshotPhase, SnapshotTemplate,
    StepId, StepRole, StepStatus,
};
use htui_core::prompt::AssembledPrompt;
use htui_core::store::{MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED, StepFence, StoreError};

use super::{
    AgentSelector, Engine, EngineError, GraphSource, Isolator, RecorderStart, SessionKey,
    SessionOpening, SessionSink, Verifier, failure_text, is_fenced,
};
use crate::command::stale_step;
use crate::gate;
use crate::isolate::Clock;

/// MOD-164 D11: the capture turn's deadline. The judge is untimed; a capture is not.
pub(super) const CAPTURE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// `run_step.gate_note` of a capture row passed without a turn (D11 step 3).
pub(super) const NO_LIGHT_MODEL: &str = "skipped: no light model configured";

/// `run_step.gate_note` of a capture row a crash left `running` or `pending` (D11 step 1):
/// settled, not re-run.
pub(super) const CAPTURE_INTERRUPTED: &str =
    "interrupted: the capture step did not finish; it is not run again";

/// MOD-164 F1 (review H1): the reason a capture row fails with when a cancel that is not the
/// run's own (a walk's cut) reached it. The run still ends.
pub(super) const CAPTURE_CUT: &str = "cut by the walk";

/// The capture turn's output kind: what `open_tools` offers `document_write` for.
pub(super) const CAPTURE_KIND: &str = "memory_capture";

/// MOD-166 D4, D7: the run's commits a capture writes with.
#[derive(Debug, Default)]
struct RunCommits {
    /// D4's provenance `commit`: the newest `after_hash` of the run's step commits, the last
    /// finished step's first.
    provenance: Option<String>,
    /// Each repo the run committed to with its newest `after_hash`: the primary first, then in
    /// id order (F2, review M1).
    repos: Vec<(RepoId, String)>,
}

/// What a successful capture did, for its item note.
#[derive(Debug, Default)]
struct Written {
    /// Entries created, superseding or not.
    wrote: usize,
    /// Of those, the ones that superseded a run's entry.
    superseded: usize,
    /// Entries a person's live entry on the subject kept out.
    kept: usize,
    /// Entries dropped, by [`htui_core::capture::DropReason::as_str`] (or `over_cap` from the
    /// store's own cap).
    dropped: Vec<&'static str>,
}

impl Written {
    /// `memory capture: wrote N (superseded M), kept a person's entry K, dropped D (reasons)`.
    fn note(&self) -> String {
        let mut note = format!(
            "memory capture: wrote {} (superseded {}), kept a person's entry {}, dropped {}",
            self.wrote,
            self.superseded,
            self.kept,
            self.dropped.len()
        );
        if !self.dropped.is_empty() {
            note.push_str(&format!(" ({})", self.dropped.join(", ")));
        }
        note
    }
}

/// The synthetic phase the capture turn runs as: named [`CAPTURE_KEY`], ungated, single, writing a
/// [`CAPTURE_KIND`] document from no inputs, verifying nothing, in no tree and with no command
/// queue, on the internal [`CAPTURE_TEMPLATE`], with the frozen light model as its only candidate.
fn capture_phase(model: &SnapshotCaptureModel) -> SnapshotPhase {
    SnapshotPhase {
        position: CAPTURE_POSITION,
        name: CAPTURE_KEY.to_owned(),
        fan_out: 1,
        gate: Gate::Never,
        gate_effective: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        output_kind: CAPTURE_KIND.to_owned(),
        isolation: Isolation::Local,
        command_queue: CommandQueue::Off,
        verify_command: None,
        deadline_seconds: None,
        template: SnapshotTemplate {
            name: CAPTURE_TEMPLATE.to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: vec![SnapshotCandidate {
            agent_id: model.agent_id,
            agent_name: model.agent_name.clone(),
            model: model.model.clone(),
        }],
        judge: None,
        persona: None,
        role: NodeRole::default(),
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    }
}

/// Whether `step` is a run's capture row (D3): `stage`, keyed [`CAPTURE_KEY`].
pub(super) fn is_capture_row(step: &RunStep) -> bool {
    step.role == StepRole::Stage && step.node_key.as_deref() == Some(CAPTURE_KEY)
}

impl<S, G, I, V, C, A, K> Engine<'_, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    /// Whether `err` leaves `run`'s capture unsettled for its owner: a lost fence or lease, or
    /// the run's own cancel, whose run the cancel path ends. Every other error settles the capture
    /// row, a cancel that is not the run's own (a walk's cut, review H1) included.
    pub(super) fn passes_through(&self, run: RunId, err: &EngineError) -> bool {
        is_fenced(err)
            || matches!(err, EngineError::LeaseLost { .. })
            || (matches!(err, EngineError::Cancelled { .. })
                && (self.parts.control)(run).signal().is_cancel())
    }

    /// MOD-164 D11: the run-end capture of `run`, whose snapshot froze `capture`.
    ///
    /// 1. At most once: a capture row a crash left `running` or `pending` is interrupted, not
    ///    re-run; a capture row in any other state means it ran. A live capture of this engine
    ///    is never met here: [`Engine::end_run`] runs one end of a run at a time.
    /// 2. No D9 trigger over the run's steps: nothing, no row and no note.
    /// 3. No light model: the row is created and passed `skipped` with [`NO_LIGHT_MODEL`].
    /// 4. Otherwise the turn: the walk's siblings are cut first (review H2: the run's outcome is
    ///    decided, so nothing new is admitted while the capture runs), then the row on the frozen
    ///    agent and model, its evidence pack and prompt, one session under [`CAPTURE_DEADLINE`]
    ///    on the run's own control, and the answer checked and written.
    ///
    /// # Errors
    /// Only a lost fence or lease, or the run's own cancel, which leave the row for its owner
    /// ([`Self::passes_through`]). Every other failure settles the row `failed` with its reason
    /// and an item note.
    pub(super) async fn capture(
        &self,
        run: &Run,
        capture: &SnapshotCapture,
    ) -> Result<(), EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        if let Some(row) = steps.iter().find(|step| is_capture_row(step)) {
            self.interrupt_leftover(row, CAPTURE_INTERRUPTED).await?;
            return Ok(());
        }
        if capture_trigger(&steps).is_none() {
            return Ok(());
        }
        let item = Self::item_of(run)?;

        let Some(model) = &capture.model else {
            let row = self.capture_row(run, None).await?;
            return self.pass_without_a_model(run, &row).await;
        };

        self.walks.cut(run.id);
        let row = self.capture_row(run, Some(model)).await?;
        self.move_step(
            run.id,
            row.id,
            StepStatus::Pending,
            StepStatus::Running,
            self.now(),
        )
        .await?;
        self.step_started(run, row.id);
        let settled = match self.capture_turn(run, item, &steps, &row, model).await {
            Ok(Ok(written)) => self
                .done_with_note(run, item, &row, written.note(), "capture")
                .await
                .map(Ok),
            Ok(Err(reason)) => Ok(Err(reason)),
            Err(err) => Err(err),
        };
        let settled = match settled {
            Ok(settled) => settled,
            Err(err) if self.passes_through(run.id, &err) => return Err(err),
            Err(EngineError::Cancelled { .. }) => Err(CAPTURE_CUT.to_owned()),
            Err(err) => Err(failure_text(CAPTURE_KEY, &err)),
        };
        if let Err(reason) = settled {
            let now = self.now();
            self.parts
                .store
                .interrupt_step(row.id, &reason, now)
                .await?;
            self.note(
                item,
                format!("memory capture failed: {reason}"),
                Some(row.id),
                now,
            )
            .await?;
        }
        Ok(())
    }

    /// D11 step 1: a run-end row a crash left `running` is interrupted with `reason`, and one it
    /// left `pending` (review M4) is moved `running` first and interrupted the same way; any other
    /// is settled. Shared with the re-validation row (MOD-166 M2).
    pub(super) async fn interrupt_leftover(
        &self,
        row: &RunStep,
        reason: &str,
    ) -> Result<(), EngineError> {
        let now = self.now();
        let running = match row.status {
            StepStatus::Running => true,
            StepStatus::Pending => {
                self.parts
                    .store
                    .transition_step(row.id, StepStatus::Pending, StepStatus::Running, now)
                    .await?
            }
            _ => false,
        };
        if running {
            self.parts.store.interrupt_step(row.id, reason, now).await?;
        }
        Ok(())
    }

    /// The capture row (D3): `stage` at [`CAPTURE_POSITION`], keyed and named [`CAPTURE_KEY`],
    /// attempt 1, on the frozen agent and model when there is one.
    async fn capture_row(
        &self,
        run: &Run,
        model: Option<&SnapshotCaptureModel>,
    ) -> Result<RunStep, EngineError> {
        Ok(self
            .parts
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run.id,
                position: CAPTURE_POSITION,
                attempt: 1,
                fanout_index: 0,
                phase_name: CAPTURE_KEY.to_owned(),
                agent_id: model.map(|model| model.agent_id),
                model: model.map(|model| model.model.clone()),
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(CAPTURE_KEY.to_owned()),
            })
            .await?)
    }

    /// A run-end row passed without a turn (D11 step 3, MOD-166 M2 D9): `pending -> running`, then
    /// passed `skipped` with [`NO_LIGHT_MODEL`].
    pub(super) async fn pass_without_a_model(
        &self,
        run: &Run,
        row: &RunStep,
    ) -> Result<(), EngineError> {
        let fence = StepFence::Lease(self.parts.owner);
        let now = self.now();
        self.move_step(
            run.id,
            row.id,
            StepStatus::Pending,
            StepStatus::Running,
            now,
        )
        .await?;
        if !self
            .parts
            .store
            .pass_step(fence, row.id, Some(NO_LIGHT_MODEL), now)
            .await?
        {
            return Err(stale_step(
                run.id,
                row.id,
                StepStatus::Running,
                StepStatus::Done,
            ));
        }
        Ok(())
    }

    /// D11 step 6's success: the row `running -> done` and the item `note` of what was done. The
    /// move's engine error is returned whole, for the caller to sort (review L5); `what` names
    /// the step in the warning of a note that was not written.
    pub(super) async fn done_with_note(
        &self,
        run: &Run,
        item: ItemId,
        row: &RunStep,
        note: String,
        what: &str,
    ) -> Result<(), EngineError> {
        let now = self.now();
        self.move_step(run.id, row.id, StepStatus::Running, StepStatus::Done, now)
            .await?;
        // The row is settled: a note that cannot be written is warned, not a second settle.
        if let Err(err) = self.note(item, note, Some(row.id), now).await {
            tracing::warn!(run = %run.id, step = %row.id, %err, "the {what}'s item note was not written");
        }
        Ok(())
    }

    /// D11 steps 4 and 5: the turn and the writes. The inner `Err` is a reason the row fails
    /// with; the outer one is an engine error, which [`Self::capture`] sorts.
    async fn capture_turn(
        &self,
        run: &Run,
        item: ItemId,
        steps: &[RunStep],
        row: &RunStep,
        model: &SnapshotCaptureModel,
    ) -> Result<Result<Written, String>, EngineError> {
        let phase = capture_phase(model);
        let pack = EvidencePack::build(steps, &self.evidence_outputs(steps).await?);
        let cited = self.cited_keys(item).await?;
        let prompt = capture_prompt(&pack, &cited);
        let body = match self.run_end_turn(run, item, row, &phase, &prompt).await? {
            Ok(body) => body,
            Err(reason) => return Ok(Err(reason)),
        };
        let keys: BTreeSet<String> = cited.into_iter().map(|cited| cited.key).collect();
        let output = match parse_capture(&body, &pack, &keys, self.parts.scrubber) {
            Ok(output) => output,
            Err(refusal) => return Ok(Err(refusal.to_string())),
        };
        let commits = self.run_commits(run, steps).await?;
        Ok(Ok(self.write_entries(row, output, &commits).await?))
    }

    /// The one light-model turn of a run-end step (D11 steps 4 and 5, MOD-166 M2): the row's
    /// prompt recorded, one session on the run's own control under [`CAPTURE_DEADLINE`], and the
    /// document it wrote as `phase`'s output kind. The inner `Err` is a reason the row fails with;
    /// the outer one is an engine error, which the step's caller sorts.
    pub(super) async fn run_end_turn(
        &self,
        run: &Run,
        item: ItemId,
        row: &RunStep,
        phase: &SnapshotPhase,
        prompt: &AssembledPrompt,
    ) -> Result<Result<String, String>, EngineError> {
        // MOD-44 P28 (T8 review): `drive_once` places every session of a driven run, this one
        // too, so its cwd comes from the run's place, as the judge's does.
        let prepared = self
            .place_of(run)
            .await?
            .trees
            .prepare(run.id, row.id, &[], Isolation::Local, None)
            .await?;
        let trim = prompt
            .trim
            .to_value(self.parts.scrubber)
            .map_err(htui_agent::RecordError::from)?;
        let fence = StepFence::Lease(self.parts.owner);
        self.parts
            .store
            .set_step_prompt(fence, row.id, &prompt.digest, &trim)
            .await?;

        let (mut recorder, cap_batch) = self
            .open_recorder(run, row, RecorderStart::Prompt(prompt))
            .await?;
        let key = SessionKey::of(row);
        let opening = SessionOpening::Fresh(&prompt.text);
        let driving = Box::pin(self.drive_once(
            run,
            // The run-end phases bind no server, so nothing here reads the snapshot.
            None,
            row,
            phase,
            None,
            &key,
            &opening,
            prepared.cwd.clone(),
            prepared.extra_dirs.clone(),
            Some(tokio::time::Instant::now() + CAPTURE_DEADLINE),
            false,
            &mut recorder,
        ));
        // MOD-164 F1 (review H1): the session drives on the run's own control (`drive_once` reads
        // the run-end row), so neither the walk's cut nor its forwarding is needed here.
        let driven = driving.await;
        let finished = recorder.finish().await;
        let driven = driven?;
        let breach = finished?.cap_breach;
        if driven.cut {
            return Ok(Err(gate::StepFailure::DeadlineElapsed.to_string()));
        }
        let done = match driven.result {
            Ok(done) => done,
            Err(err) => return Ok(Err(format!("session failed: {err}"))),
        };
        if let Some(breach) = breach {
            return Ok(Err(format!(
                "{} ({breach:?})",
                gate::StepFailure::CapBreached { batch: cap_batch }
            )));
        }
        self.parts
            .sink
            .after_done(item, row, phase, &key, &done)
            .await?;
        let Some(document) = self.output_of(item, phase, row.id).await? else {
            return Ok(Err(gate::StepFailure::MissingOutput.to_string()));
        };
        Ok(Ok(document.body))
    }

    /// The latest `command_run.output` of every step the trigger reads (D9's rows), for the
    /// pack's tails. A win is an attempt past the first, so it is one of them.
    async fn evidence_outputs(
        &self,
        steps: &[RunStep],
    ) -> Result<BTreeMap<StepId, String>, EngineError> {
        let mut outputs = BTreeMap::new();
        for step in steps {
            if capture_trigger(std::slice::from_ref(step)).is_none() {
                continue;
            }
            let latest = self
                .parts
                .store
                .command_runs(step.id)
                .await?
                .into_iter()
                .filter_map(|command| command.output)
                .next_back();
            if let Some(output) = latest {
                outputs.insert(step.id, output);
            }
        }
        Ok(outputs)
    }

    /// MOD-166 D6: the keys `item` cites, each once, in key order, with the requirement's body as
    /// its excerpt: the keys the prompt lists and the only ones a capture may stamp.
    async fn cited_keys(&self, item: ItemId) -> Result<Vec<CitedKey>, EngineError> {
        let mut keys = BTreeMap::new();
        for citation in self.parts.store.item_requirements(item).await? {
            keys.entry(citation.requirement.key)
                .or_insert(citation.requirement.body);
        }
        Ok(keys
            .into_iter()
            .map(|(key, excerpt)| CitedKey { key, excerpt })
            .collect())
    }

    /// D4's `commit`, which the engine fills and never the model: the newest `after_hash` of
    /// the run's step commits, the last finished step's first, or `None`. MOD-166 D7 (F2,
    /// review M1): with the newest `after_hash` of each repo the run committed to, the repos a
    /// pin may name, the primary first and then in id order.
    async fn run_commits(&self, run: &Run, steps: &[RunStep]) -> Result<RunCommits, EngineError> {
        let mut ordered: Vec<&RunStep> = steps
            .iter()
            .filter(|step| step.role != StepRole::Stage)
            .collect();
        ordered.sort_by_key(|step| (step.finished_at, step.position, step.attempt));
        let mut provenance = None;
        let mut newest: BTreeMap<RepoId, String> = BTreeMap::new();
        for step in ordered.into_iter().rev() {
            for commit in self.parts.store.step_commits(step.id).await? {
                let Some(hash) = commit.after_hash else {
                    continue;
                };
                provenance.get_or_insert_with(|| hash.clone());
                newest.entry(commit.repo_id).or_insert(hash);
            }
        }
        let primary = if newest.len() > 1 {
            self.parts
                .store
                .repos(run.project_id)
                .await?
                .into_iter()
                .find(|repo| repo.is_primary)
                .map(|repo| repo.id)
        } else {
            None
        };
        let mut repos: Vec<(RepoId, String)> = newest.into_iter().collect();
        // Stable: id order stays among the rest.
        repos.sort_by_key(|(repo, _)| Some(*repo) != primary);
        Ok(RunCommits { provenance, repos })
    }

    /// MOD-166 D7: the pin of an entry naming `paths`: those of them the isolator finds at each
    /// committed repo's newest commit, in the repo that keeps the most (a tie: the earlier of
    /// [`RunCommits::repos`]). No commit, no path, none surviving, or an isolator `Err` (warned)
    /// is no pin; a pin never fails the capture. Answers the pin and how many paths it lost.
    async fn pin_of(
        &self,
        row: &RunStep,
        commits: &RunCommits,
        paths: &[String],
    ) -> (Option<NewMemoryPin>, usize) {
        if paths.is_empty() || commits.repos.is_empty() {
            return (None, 0);
        }
        let mut best: Option<(RepoId, &String, Vec<String>)> = None;
        // MOD-44 P29c: a driven run's commits are read in its place, best-effort as a release.
        let place = self.place_held(row.run_id).await;
        for (repo, commit) in &commits.repos {
            let held = match place.trees.paths_at(*repo, commit, paths).await {
                Ok(held) => held,
                Err(err) => {
                    tracing::warn!(step = %row.id, %repo, %err, "the capture's pin paths were not read");
                    continue;
                }
            };
            if !held.is_empty()
                && best
                    .as_ref()
                    .is_none_or(|(_, _, kept)| held.len() > kept.len())
            {
                best = Some((*repo, commit, held));
            }
        }
        match best {
            Some((repo_id, commit, held)) => {
                let lost = paths.len().saturating_sub(held.len());
                let pin = NewMemoryPin {
                    repo_id,
                    commit: commit.clone(),
                    paths: held,
                };
                (Some(pin), lost)
            }
            None => (None, paths.len()),
        }
    }

    /// D11 step 5: each kept entry through `write_run_memory`, one by one (the Postgres write cap
    /// relies on a single sequential writer per step), with its pin (MOD-166 D7).
    async fn write_entries(
        &self,
        row: &RunStep,
        output: CaptureOutput,
        commits: &RunCommits,
    ) -> Result<Written, EngineError> {
        let mut written = Written {
            dropped: output.dropped.iter().map(|(_, why)| why.as_str()).collect(),
            ..Written::default()
        };
        let mut paths_dropped = 0;
        for entry in output.kept {
            let (pin, lost) = self.pin_of(row, commits, &entry.paths).await;
            paths_dropped += lost;
            let new = entry.into_new(MemoryEntryId::new(), commits.provenance.clone(), pin);
            let answer = self.write_one(row, new).await?;
            match answer {
                RunMemoryWrite::Created(_) => written.wrote += 1,
                RunMemoryWrite::Superseded { .. } => {
                    written.wrote += 1;
                    written.superseded += 1;
                }
                RunMemoryWrite::PersonHolds { .. } => written.kept += 1,
                RunMemoryWrite::CapReached { .. } => written.dropped.push("over_cap"),
            }
        }
        tracing::debug!(
            step = %row.id,
            refs_dropped = output.refs_dropped,
            paths_dropped,
            "the capture's refs the parse and the pin dropped"
        );
        Ok(written)
    }

    /// One `write_run_memory`; D7 (F2, review store M1): a pin the store refuses
    /// ([`MEMORY_PIN_REFUSED`], [`MEMORY_PIN_OUTSIDE_THE_PROJECT`]) is warned and the entry
    /// written once more without it, so a pin never fails the capture.
    pub(super) async fn write_one(
        &self,
        row: &RunStep,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite, EngineError> {
        let fence = StepFence::Lease(self.parts.owner);
        let retry = new.pin.is_some().then(|| NewRunMemory {
            pin: None,
            ..new.clone()
        });
        match (
            self.parts.store.write_run_memory(fence, row.id, new).await,
            retry,
        ) {
            (Err(StoreError::Constraint(code)), Some(unpinned))
                if code == MEMORY_PIN_REFUSED || code == MEMORY_PIN_OUTSIDE_THE_PROJECT =>
            {
                tracing::warn!(step = %row.id, %code, "the capture's pin was refused; written unpinned");
                Ok(self
                    .parts
                    .store
                    .write_run_memory(fence, row.id, unpinned)
                    .await?)
            }
            (answer, _) => Ok(answer?),
        }
    }
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::ids;
    use htui_core::model::{
        CAPTURE_KEY, CAPTURE_POSITION, NewRunStep, SnapshotCandidate, SnapshotCapture, StepId,
        StepRole, StepStatus,
    };
    use htui_core::store::{ReadStore as _, WriteStore as _};

    use super::super::{Engine, SessionKey};
    use super::CAPTURE_INTERRUPTED;
    use crate::fake::FakeOrchestrator;

    /// Review M4: a capture row a crash left `pending` is settled as a `running` one is:
    /// interrupted with [`CAPTURE_INTERRUPTED`], never run, and no second row is made.
    #[tokio::test]
    async fn a_pending_capture_row_a_crash_left_is_interrupted() {
        let orch = FakeOrchestrator::demo();
        let row = orch
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: ids::RUN_2,
                position: CAPTURE_POSITION,
                attempt: 1,
                fanout_index: 0,
                phase_name: CAPTURE_KEY.to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(CAPTURE_KEY.to_owned()),
            })
            .await
            .expect("the capture row lands");
        assert_eq!(row.status, StepStatus::Pending);

        let graphs = orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
        let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
        let engine = Engine::new(
            super::super::fake_parts(&orch, &graphs, &driver, &scrubber)
                .await
                .expect("the harness has a box"),
        );
        let run = engine.run(ids::RUN_2).await.expect("the seeded run reads");
        engine
            .capture(&run, &SnapshotCapture { model: None })
            .await
            .expect("a leftover row is settled");

        let steps = orch
            .store
            .run_steps(ids::RUN_2)
            .await
            .expect("MemStore never fails a read");
        let rows: Vec<_> = steps
            .iter()
            .filter(|step| step.node_key.as_deref() == Some(CAPTURE_KEY))
            .collect();
        assert_eq!(rows.len(), 1, "never run again: {steps:?}");
        assert_eq!(rows[0].id, row.id);
        assert_eq!(rows[0].status, StepStatus::Failed, "{:?}", rows[0]);
        assert_eq!(rows[0].gate_note.as_deref(), Some(CAPTURE_INTERRUPTED));
    }
}
