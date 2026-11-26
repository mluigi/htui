//! MOD-166 M2: the run-end re-validation step, [`Engine::revalidate`].
//!
//! [`Engine::end_run`] calls it right after [`Engine::capture`], under the same gates (the run is
//! not ending `cancelled`, is still live, its snapshot froze a `capture` block and it has an
//! item). It runs at most once per run, on one `stage` row at [`REVALIDATE_POSITION`] keyed
//! [`REVALIDATE_KEY`]: a one-off light-model turn shown the evidence for the project's suspect
//! memory entries ([`RevalidationPack`]) and asked, per entry, to re-confirm, amend or retire it.
//! Each answer maps to one store write, compare-and-set on the version read at the row's start; a
//! person's or trusted entry is only ever re-confirmed (a retire or an amend becomes a note on the
//! entry). Whatever the turn meets settles the re-validation row; the run's own status never moves.

use std::collections::{BTreeMap, BTreeSet};

use htui_core::model::{
    CommandQueue, Gate, Isolation, ItemId, MemoryCitation, MemoryEntry, MemoryEntryId,
    MemoryEvidence, MemoryRevalidation, MemoryState, MemorySubject, MemoryUpdate, NewMemoryPin,
    NewRunMemory, NewRunStep, NodeRole, REVALIDATE_KEY, REVALIDATE_KIND, REVALIDATE_POSITION, Repo,
    Run, RunMemoryWrite, RunStep, SnapshotCandidate, SnapshotCapture, SnapshotCaptureModel,
    SnapshotPhase, SnapshotTemplate, StepId, StepRole, StepStatus, SuspectNote, SuspectReason,
};
use htui_core::revalidate::{
    Answer, MEMORY_REVALIDATE_CAP, PinViewText, REVALIDATE_TEMPLATE, RevalidationBlock,
    RevalidationInput, RevalidationPack, StampedText, parse_revalidation, revalidation_prompt,
};
use htui_core::store::{MEMORY_NOT_MODEL_RETIRABLE, MEMORY_SUPERSEDE_MOVED, StepFence, StoreError};

use super::{
    AgentSelector, Engine, EngineError, GraphSource, Isolator, SessionSink, Verifier, failure_text,
};
use crate::isolate::{Clock, PinView};

/// `run_step.gate_note` of a re-validation row a crash left `running` or `pending`: settled, not
/// re-run (D3).
pub(super) const REVALIDATE_INTERRUPTED: &str =
    "interrupted: the re-validation step did not finish; it is not run again";

/// The reason a re-validation row fails with when a cancel that is not the run's own (a walk's
/// cut) reached it. The run still ends.
const REVALIDATE_CUT: &str = "cut by the walk";

/// Plan A10 (R1b E3): the note an offered entry the settled turn left unanswered is declined
/// with, so the next run end offers newer suspects (D3's skip rule).
const NOT_JUDGED: &str = "not judged by the re-validation turn";

/// Plan A10 (R1b E3): the note an entry whose block alone does not fit the evidence cap is
/// declined with, instead of being offered.
const TOO_LARGE: &str = "too large to re-validate";

/// Whether `step` is a run's re-validation row (D1): `stage`, keyed [`REVALIDATE_KEY`].
pub(super) fn is_revalidate_row(step: &RunStep) -> bool {
    step.role == StepRole::Stage && step.node_key.as_deref() == Some(REVALIDATE_KEY)
}

/// The synthetic phase the re-validation turn runs as (D10): [`REVALIDATE_KEY`], ungated, single,
/// writing a [`REVALIDATE_KIND`] document from no inputs, in no tree and with no command queue, on
/// the internal [`REVALIDATE_TEMPLATE`], with the frozen light model as its only candidate.
fn revalidate_phase(model: &SnapshotCaptureModel) -> SnapshotPhase {
    SnapshotPhase {
        position: REVALIDATE_POSITION,
        name: REVALIDATE_KEY.to_owned(),
        fan_out: 1,
        gate: Gate::Never,
        gate_effective: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        output_kind: REVALIDATE_KIND.to_owned(),
        isolation: Isolation::Local,
        command_queue: CommandQueue::Off,
        verify_command: None,
        deadline_seconds: None,
        template: SnapshotTemplate {
            name: REVALIDATE_TEMPLATE.to_owned(),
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

/// What a re-validation did, for its item note: every entry it offered or declined as too large
/// lands in exactly one of the first six counts.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Entries re-confirmed.
    confirmed: usize,
    /// Entries amended: superseded by a new run entry.
    amended: usize,
    /// Entries retired.
    retired: usize,
    /// Entries declined: kept suspect with a note (a held entry's retire or amend, an entry left
    /// unanswered, one too large to offer).
    declined: usize,
    /// Answered entries no write touched (an amend whose subject was refused, or over the cap).
    untouched: usize,
    /// Answers another writer got in front of: the entry diverged or moved.
    skipped: usize,
    /// Answers the parse dropped.
    dropped: usize,
}

impl Tally {
    /// `memory re-validation: confirmed N, amended N, retired N, left suspect N, skipped N,
    /// dropped N`; left suspect is the declined and the untouched.
    fn note(&self) -> String {
        format!(
            "memory re-validation: confirmed {}, amended {}, retired {}, left suspect {}, \
             skipped {}, dropped {}",
            self.confirmed,
            self.amended,
            self.retired,
            self.declined + self.untouched,
            self.skipped,
            self.dropped
        )
    }

    /// R1b E5: a failed row's item note, `memory re-validation failed: <reason>`, followed by
    /// `(after confirmed N, amended N, retired N, declined N, skipped N)` once a write landed.
    fn failure(&self, reason: &str) -> String {
        if self.confirmed + self.amended + self.retired + self.declined == 0 {
            return format!("memory re-validation failed: {reason}");
        }
        format!(
            "memory re-validation failed: {reason} (after confirmed {}, amended {}, retired {}, \
             declined {}, skipped {})",
            self.confirmed, self.amended, self.retired, self.declined, self.skipped
        )
    }

    /// Counts a decline: landed, or skipped.
    fn decline(&mut self, applied: &Applied) {
        match applied {
            Applied::Updated => self.declined += 1,
            Applied::Skipped | Applied::NotRetirable => self.skipped += 1,
        }
    }
}

/// What one store verb did with an answer.
enum Applied {
    /// The write landed.
    Updated,
    /// Someone else moved the entry first, or the store refused for a reason that leaves the
    /// entry as it is: the answer is skipped.
    Skipped,
    /// The store refused a retire because the entry is a person's or trusted
    /// ([`MEMORY_NOT_MODEL_RETIRABLE`]).
    NotRetirable,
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
    /// MOD-166 M2: the run-end re-validation of `run`, whose snapshot froze `capture`.
    ///
    /// 1. At most once: a re-validation row a crash left `running` or `pending` is interrupted,
    ///    not re-run; a row in any other state means it ran.
    /// 2. No candidate (D3): nothing, no row and no note.
    /// 3. No light model: the row is created and passed `skipped` with
    ///    [`NO_LIGHT_MODEL`](super::capture::NO_LIGHT_MODEL) (D9).
    /// 4. Otherwise the turn: the walk's siblings are cut first (A1), then the row on the frozen
    ///    agent and model, the evidence pack and prompt, one session on the run's own control, and
    ///    the answer checked and written.
    ///
    /// # Errors
    /// Only a lost fence or lease, or the run's own cancel, which leave the row for its owner
    /// ([`Self::passes_through`]), and a store error before the row exists. Every other failure
    /// settles the row `failed` with its reason and an item note.
    pub(super) async fn revalidate(
        &self,
        run: &Run,
        capture: &SnapshotCapture,
    ) -> Result<(), EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        if let Some(row) = steps.iter().find(|step| is_revalidate_row(step)) {
            self.interrupt_leftover(row, REVALIDATE_INTERRUPTED).await?;
            return Ok(());
        }
        let item = Self::item_of(run)?;
        let candidates = self.revalidation_candidates(run).await?;
        if candidates.is_empty() {
            tracing::debug!(run = %run.id, "no suspect memory entry to re-validate");
            return Ok(());
        }

        let Some(model) = &capture.model else {
            let row = self.revalidate_row(run, None).await?;
            return self.pass_without_a_model(run, &row).await;
        };

        self.walks.cut(run.id);
        let row = self.revalidate_row(run, Some(model)).await?;
        let mut tally = Tally::default();
        self.move_step(
            run.id,
            row.id,
            StepStatus::Pending,
            StepStatus::Running,
            self.now(),
        )
        .await?;
        self.step_started(run, row.id);
        let settled = match self
            .revalidate_turn(run, item, &row, model, candidates, &mut tally)
            .await
        {
            Ok(Ok(())) => self
                .done_with_note(run, item, &row, tally.note(), "re-validation")
                .await
                .map(Ok),
            Ok(Err(reason)) => Ok(Err(reason)),
            Err(err) => Err(err),
        };
        let settled = match settled {
            Ok(settled) => settled,
            Err(err) if self.passes_through(run.id, &err) => return Err(err),
            Err(EngineError::Cancelled { .. }) => Err(REVALIDATE_CUT.to_owned()),
            Err(err) => Err(failure_text(REVALIDATE_KEY, &err)),
        };
        if let Err(reason) = settled {
            let now = self.now();
            self.parts
                .store
                .interrupt_step(row.id, &reason, now)
                .await?;
            self.note(item, tally.failure(&reason), Some(row.id), now)
                .await?;
        }
        Ok(())
    }

    /// D3: the project's `suspect` entries the model has not already declined, oldest
    /// `suspect_since` first, at most [`MEMORY_REVALIDATE_CAP`]. A store that does not hold memory
    /// (the mirror's `None`) has none.
    async fn revalidation_candidates(&self, run: &Run) -> Result<Vec<MemoryEntry>, EngineError> {
        let mut suspects = self
            .parts
            .store
            .memory_entries(run.project_id, Some(vec![MemoryState::Suspect]))
            .await?
            .unwrap_or_default();
        suspects.retain(|entry| {
            entry.freshness.suspect.is_some() && entry.freshness.suspect_note.is_none()
        });
        suspects.sort_by_key(|entry| (entry.freshness.suspect.map(|doubt| doubt.since), entry.id));
        suspects.truncate(MEMORY_REVALIDATE_CAP);
        Ok(suspects)
    }

    /// The re-validation row (D1): `stage` at [`REVALIDATE_POSITION`], keyed and named
    /// [`REVALIDATE_KEY`], attempt 1, on the frozen agent and model when there is one.
    async fn revalidate_row(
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
                position: REVALIDATE_POSITION,
                attempt: 1,
                fanout_index: 0,
                phase_name: REVALIDATE_KEY.to_owned(),
                agent_id: model.map(|model| model.agent_id),
                model: model.map(|model| model.model.clone()),
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(REVALIDATE_KEY.to_owned()),
            })
            .await?)
    }

    /// The turn and the writes, counted in `tally` as they land. The inner `Err` is a reason the
    /// row fails with; the outer one an engine error, which [`Self::revalidate`] sorts.
    ///
    /// Plan A10 (R1b E3): an entry whose block alone does not fit the evidence cap is declined
    /// ([`TOO_LARGE`]) instead of offered, and the rest are tried; the row fails only when no
    /// entry fits and none was declined.
    async fn revalidate_turn(
        &self,
        run: &Run,
        item: ItemId,
        row: &RunStep,
        model: &SnapshotCaptureModel,
        candidates: Vec<MemoryEntry>,
        tally: &mut Tally,
    ) -> Result<Result<(), String>, EngineError> {
        let repos = self.parts.store.repos(run.project_id).await?;
        let mut inputs = Vec::with_capacity(candidates.len());
        let mut views: BTreeMap<MemoryEntryId, PinView> = BTreeMap::new();
        for entry in &candidates {
            let view = self.pin_view_of(row, &repos, entry).await;
            let reason = entry.freshness.suspect.map(|doubt| doubt.reason);
            let pin_view = view
                .as_ref()
                .filter(|_| reason == Some(SuspectReason::Pin))
                .map(|view| PinViewText {
                    head: view.head.clone(),
                    diff: view.diff.clone(),
                    truncated: view.truncated,
                });
            let requirement_texts = if reason == Some(SuspectReason::Requirement) {
                self.stamped_texts(entry).await?
            } else {
                Vec::new()
            };
            if let Some(view) = view {
                views.insert(entry.id, view);
            }
            inputs.push(RevalidationInput {
                entry: entry.clone(),
                pin_view,
                requirement_texts,
            });
        }
        let (inputs, too_large): (Vec<_>, Vec<_>) = inputs
            .into_iter()
            .partition(|input| !RevalidationPack::build(std::slice::from_ref(input)).is_empty());
        for input in &too_large {
            Box::pin(self.decline_with(row, &input.entry, TOO_LARGE, tally)).await?;
        }
        let pack = RevalidationPack::build(&inputs);
        if pack.is_empty() {
            return Ok(if too_large.is_empty() {
                Err("no suspect entry fitted the evidence cap; none was offered".to_owned())
            } else {
                Ok(())
            });
        }
        let phase = revalidate_phase(model);
        let prompt = revalidation_prompt(&pack);
        let body = match self.run_end_turn(run, item, row, &phase, &prompt).await? {
            Ok(body) => body,
            Err(reason) => return Ok(Err(reason)),
        };
        let output = match parse_revalidation(&body, &pack, self.parts.scrubber) {
            Ok(output) => output,
            Err(refusal) => return Ok(Err(refusal.to_string())),
        };
        Box::pin(self.apply_answers(row, &pack, &candidates, &views, output, tally)).await?;
        Ok(Ok(()))
    }

    /// D6, D8: what the isolator reads of `entry`'s pin: the default-branch head and the diff of
    /// its pinned paths. `None` for an unpinned entry, a pin whose repo is gone, a repo this box
    /// has no checkout of, a commit it lacks, and an isolator `Err` (warned): a pin that cannot be
    /// checked is never given a fresh stamp.
    async fn pin_view_of(
        &self,
        row: &RunStep,
        repos: &[Repo],
        entry: &MemoryEntry,
    ) -> Option<PinView> {
        let pin = entry.freshness.pin.as_ref()?;
        let repo = repos.iter().find(|repo| Some(repo.id) == pin.repo_id)?;
        // MOD-145: a folder has no branch, so its pin cannot be checked.
        let branch = repo.default_branch.as_deref()?;
        match self
            .parts
            .isolator
            .pin_view(repo.id, branch, &pin.commit, &pin.paths)
            .await
        {
            Ok(view) => view,
            Err(err) => {
                tracing::warn!(step = %row.id, entry = %entry.id, %err, "the re-validation's pin view was not read");
                None
            }
        }
    }

    /// D6: each requirement `entry` is stamped with, as it was stamped and as it is now.
    async fn stamped_texts(&self, entry: &MemoryEntry) -> Result<Vec<StampedText>, EngineError> {
        let mut texts = Vec::with_capacity(entry.freshness.stamps.len());
        for stamp in &entry.freshness.stamps {
            let revisions = self
                .parts
                .store
                .requirement_revisions(stamp.requirement_id)
                .await?
                .unwrap_or_default();
            let body_at = |version: i32| {
                revisions
                    .iter()
                    .find(|revision| revision.version == version)
                    .map(|revision| revision.body.clone())
            };
            // A requirement that is gone is absent from the versions, whatever its revisions say.
            let current_version = self
                .parts
                .store
                .requirement_versions(&[stamp.requirement_id])
                .await?
                .get(&stamp.requirement_id)
                .copied();
            texts.push(StampedText {
                key: stamp.key.clone(),
                stamped_version: stamp.version,
                stamped_body: body_at(stamp.version),
                current_version,
                current_body: current_version.and_then(body_at),
            });
        }
        Ok(texts)
    }

    /// D4, D5: each kept answer through its store write, one by one, counted in `tally`. A
    /// person's or trusted entry (the block's `held`) is only re-confirmed: a retire or an amend
    /// of it becomes a [`MemoryRevalidation::Decline`] with the model's reason. A write another
    /// writer got in front of is skipped. Then (plan A10, R1b E3) every offered entry the model
    /// left unanswered is declined with [`NOT_JUDGED`].
    async fn apply_answers(
        &self,
        row: &RunStep,
        pack: &RevalidationPack,
        candidates: &[MemoryEntry],
        views: &BTreeMap<MemoryEntryId, PinView>,
        output: htui_core::revalidate::RevalidationOutput,
        tally: &mut Tally,
    ) -> Result<(), EngineError> {
        tally.dropped = output.dropped.len();
        let mut answered = BTreeSet::new();
        for answer in output.answers {
            let id = answer.entry();
            let version = answer.version();
            let Some(entry) = candidates.iter().find(|entry| entry.id == id) else {
                continue;
            };
            let Some(block) = pack.blocks().iter().find(|block| block.entry_id == id) else {
                continue;
            };
            answered.insert(id);
            match answer {
                Answer::Reconfirm { .. } => {
                    let pin_commit =
                        Box::pin(self.movable_head(row, entry, block, views.get(&id))).await;
                    let answer = MemoryRevalidation::Reconfirm { pin_commit };
                    match self.apply(row, id, version, answer).await? {
                        Applied::Updated => tally.confirmed += 1,
                        Applied::Skipped | Applied::NotRetirable => tally.skipped += 1,
                    }
                }
                Answer::Retire { reason, .. } => {
                    let applied = if block.held {
                        Applied::NotRetirable
                    } else {
                        self.apply(row, id, version, MemoryRevalidation::Retire)
                            .await?
                    };
                    match applied {
                        Applied::Updated => tally.retired += 1,
                        Applied::NotRetirable => {
                            let declined = self.decline(row, id, version, reason).await?;
                            tally.decline(&declined);
                        }
                        Applied::Skipped => tally.skipped += 1,
                    }
                }
                Answer::Amend {
                    reason,
                    body,
                    evidence,
                    ..
                } => {
                    if block.held {
                        let declined = self.decline(row, id, version, reason).await?;
                        tally.decline(&declined);
                        continue;
                    }
                    let Ok(subject) = MemorySubject::new(&entry.subject, self.parts.scrubber)
                    else {
                        tracing::warn!(step = %row.id, entry = %id, "the entry's subject was not accepted again; its amend is skipped");
                        tally.untouched += 1;
                        continue;
                    };
                    let head = Box::pin(self.movable_head(row, entry, block, views.get(&id))).await;
                    let new = NewRunMemory {
                        id: MemoryEntryId::new(),
                        kind: entry.kind,
                        subject,
                        body,
                        evidence: MemoryEvidence {
                            citations: evidence
                                .into_iter()
                                .map(|citation| MemoryCitation {
                                    step_id: row.id,
                                    quote: citation.quote,
                                })
                                .collect(),
                        },
                        commit: views.get(&id).map(|view| view.head.clone()),
                        pin: amended_pin(entry, head),
                        requirements: Vec::new(),
                        carry_stamps: entry
                            .freshness
                            .stamps
                            .iter()
                            .map(|stamp| stamp.requirement_id)
                            .collect(),
                        // R1b E2: compare-and-set on the version read at the row's start.
                        supersedes: Some((entry.id, entry.version)),
                    };
                    match self.write_one(row, new).await {
                        Ok(RunMemoryWrite::Created(_) | RunMemoryWrite::Superseded { .. }) => {
                            tally.amended += 1;
                        }
                        Ok(RunMemoryWrite::PersonHolds { .. }) => {
                            let declined = self.decline(row, id, version, reason).await?;
                            tally.decline(&declined);
                        }
                        Ok(RunMemoryWrite::CapReached { .. }) => tally.untouched += 1,
                        Err(EngineError::Store(StoreError::Constraint(code)))
                            if code == MEMORY_SUPERSEDE_MOVED =>
                        {
                            tracing::info!(step = %row.id, entry = %id, "the entry moved during the re-validation; its amend is skipped");
                            tally.skipped += 1;
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
        }
        for block in pack.blocks() {
            if answered.contains(&block.entry_id) {
                continue;
            }
            if let Some(entry) = candidates.iter().find(|entry| entry.id == block.entry_id) {
                Box::pin(self.decline_with(row, entry, NOT_JUDGED, tally)).await?;
            }
        }
        Ok(())
    }

    /// D8 (R1b E1, E6): the head `entry`'s pin may move to. Only a `pin`-suspect entry whose
    /// block showed the whole diff ([`RevalidationBlock::diff_in_full`]), not cut at its source,
    /// and whose every pinned path still exists at the head moves; anything else, an isolator
    /// `Err` (warned) included, keeps the pin where it is: a model never writes a fresh stamp it
    /// could not check.
    async fn movable_head(
        &self,
        row: &RunStep,
        entry: &MemoryEntry,
        block: &RevalidationBlock,
        view: Option<&PinView>,
    ) -> Option<String> {
        let pin = entry.freshness.pin.as_ref()?;
        let repo_id = pin.repo_id?;
        let view = view?;
        let reason = entry.freshness.suspect.map(|doubt| doubt.reason);
        if reason != Some(SuspectReason::Pin) || !block.diff_in_full || view.truncated {
            return None;
        }
        match self
            .parts
            .isolator
            .paths_at(repo_id, &view.head, &pin.paths)
            .await
        {
            Ok(held) => pin
                .paths
                .iter()
                .all(|path| held.contains(path))
                .then(|| view.head.clone()),
            Err(err) => {
                tracing::warn!(step = %row.id, entry = %entry.id, %err, "the pinned paths were not read at the head; the pin stays");
                None
            }
        }
    }

    /// Plan A10 (R1b E3): `entry` declined at the version read at the row's start, with the fixed
    /// `note`, counted in `tally`.
    async fn decline_with(
        &self,
        row: &RunStep,
        entry: &MemoryEntry,
        note: &str,
        tally: &mut Tally,
    ) -> Result<(), EngineError> {
        let Ok(note) = SuspectNote::new(note, self.parts.scrubber) else {
            tracing::warn!(step = %row.id, entry = %entry.id, "the decline's note was not accepted; the entry is left as it is");
            tally.untouched += 1;
            return Ok(());
        };
        let declined = self.decline(row, entry.id, entry.version, note).await?;
        tally.decline(&declined);
        Ok(())
    }

    /// D4: the entry stays suspect, with the model's `reason` as its note.
    async fn decline(
        &self,
        row: &RunStep,
        id: MemoryEntryId,
        version: i32,
        reason: SuspectNote,
    ) -> Result<Applied, EngineError> {
        self.apply(
            row,
            id,
            version,
            MemoryRevalidation::Decline { note: reason },
        )
        .await
    }

    /// One `revalidate_memory_entry`. A divergence, or a refusal that leaves the entry as it is,
    /// is skipped (warned); only a retire the store keeps from a person's or trusted entry is told
    /// apart, and a failure of the store itself is an error.
    async fn apply(
        &self,
        row: &RunStep,
        id: MemoryEntryId,
        version: i32,
        answer: MemoryRevalidation,
    ) -> Result<Applied, EngineError> {
        let fence = StepFence::Lease(self.parts.owner);
        match self
            .parts
            .store
            .revalidate_memory_entry(fence, row.id, id, version, answer)
            .await
        {
            Ok(MemoryUpdate::Updated(_)) => Ok(Applied::Updated),
            Ok(MemoryUpdate::Diverged { .. }) => {
                tracing::info!(step = %row.id, entry = %id, "the entry moved during the re-validation; its answer is skipped");
                Ok(Applied::Skipped)
            }
            Err(StoreError::Constraint(code)) if code == MEMORY_NOT_MODEL_RETIRABLE => {
                Ok(Applied::NotRetirable)
            }
            Err(StoreError::Constraint(code)) => {
                tracing::warn!(step = %row.id, entry = %id, %code, "the store refused the re-validation's answer; it is skipped");
                Ok(Applied::Skipped)
            }
            Err(err) => Err(err.into()),
        }
    }
}

/// D5 (R1b E1): the pin an amended entry takes. With `head` (the pin may move,
/// [`Engine::movable_head`]), the head and every old path, which all exist there; otherwise the
/// old pin as it is. No old pin, or one whose repo is gone, is no pin.
fn amended_pin(entry: &MemoryEntry, head: Option<String>) -> Option<NewMemoryPin> {
    let pin = entry.freshness.pin.as_ref()?;
    Some(NewMemoryPin {
        repo_id: pin.repo_id?,
        commit: head.unwrap_or_else(|| pin.commit.clone()),
        paths: pin.paths.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::Tally;

    /// R1b E4: left suspect counts the declined and the untouched, never the skipped.
    #[test]
    fn the_note_counts_skipped_apart_from_left_suspect() {
        let tally = Tally {
            confirmed: 1,
            amended: 2,
            retired: 3,
            declined: 4,
            untouched: 5,
            skipped: 6,
            dropped: 7,
        };
        assert_eq!(
            tally.note(),
            "memory re-validation: confirmed 1, amended 2, retired 3, left suspect 9, skipped 6, \
             dropped 7"
        );
    }

    /// R1b E5: a failed row's note carries the writes that landed, and only once one did.
    #[test]
    fn a_failure_after_a_write_names_the_running_tally() {
        let mut tally = Tally {
            skipped: 1,
            ..Tally::default()
        };
        assert_eq!(
            tally.failure("the store is gone"),
            "memory re-validation failed: the store is gone"
        );
        tally.retired = 1;
        tally.declined = 2;
        assert_eq!(
            tally.failure("the store is gone"),
            "memory re-validation failed: the store is gone (after confirmed 0, amended 0, \
             retired 1, declined 2, skipped 1)"
        );
    }
}
