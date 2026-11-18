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

use std::collections::BTreeMap;

use htui_core::model::{
    CommandQueue, Gate, Isolation, ItemId, MemoryCitation, MemoryEntry, MemoryEntryId,
    MemoryEvidence, MemoryRevalidation, MemoryState, MemorySubject, MemoryUpdate, NewMemoryPin,
    NewRunMemory, NewRunStep, NodeRole, REVALIDATE_KEY, REVALIDATE_KIND, REVALIDATE_POSITION, Repo,
    Run, RunMemoryWrite, RunStep, SnapshotCandidate, SnapshotCapture, SnapshotCaptureModel,
    SnapshotPhase, SnapshotTemplate, StepId, StepRole, StepStatus, SuspectNote, SuspectReason,
};
use htui_core::revalidate::{
    Answer, MEMORY_REVALIDATE_CAP, PinViewText, REVALIDATE_TEMPLATE, RevalidationInput,
    RevalidationPack, StampedText, parse_revalidation, revalidation_prompt,
};
use htui_core::store::{MEMORY_NOT_MODEL_RETIRABLE, StepFence, StoreError};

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
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    }
}

/// What a successful re-validation did, for its item note.
#[derive(Debug, Default)]
struct Tally {
    /// Entries re-confirmed.
    confirmed: usize,
    /// Entries amended: superseded by a new run entry.
    amended: usize,
    /// Entries retired.
    retired: usize,
    /// Answers the parse dropped.
    dropped: usize,
}

impl Tally {
    /// `memory re-validation: confirmed N, amended N, retired N, left suspect N, dropped N`, with
    /// `offered` the entries the pack showed.
    fn note(&self, offered: usize) -> String {
        let left = offered.saturating_sub(self.confirmed + self.amended + self.retired);
        format!(
            "memory re-validation: confirmed {}, amended {}, retired {}, left suspect {left}, \
             dropped {}",
            self.confirmed, self.amended, self.retired, self.dropped
        )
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
            .revalidate_turn(run, item, &row, model, candidates)
            .await
        {
            Ok(Ok(note)) => self
                .done_with_note(run, item, &row, note, "re-validation")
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
            self.note(
                item,
                format!("memory re-validation failed: {reason}"),
                Some(row.id),
                now,
            )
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

    /// The turn and the writes. The inner `Ok` is the item note; the inner `Err` a reason the row
    /// fails with; the outer one an engine error, which [`Self::revalidate`] sorts.
    async fn revalidate_turn(
        &self,
        run: &Run,
        item: ItemId,
        row: &RunStep,
        model: &SnapshotCaptureModel,
        candidates: Vec<MemoryEntry>,
    ) -> Result<Result<String, String>, EngineError> {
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
        let pack = RevalidationPack::build(&inputs);
        if pack.is_empty() {
            return Ok(Err(
                "no suspect entry fitted the evidence cap; none was offered".to_owned(),
            ));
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
        let tally = self
            .apply_answers(run, row, &pack, &candidates, &views, output)
            .await?;
        Ok(Ok(tally.note(pack.blocks().len())))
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
        match self
            .parts
            .isolator
            .pin_view(repo.id, &repo.default_branch, &pin.commit, &pin.paths)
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

    /// D4, D5: each kept answer through its store write, one by one. A person's or trusted
    /// entry (the block's `held`) is only re-confirmed: a retire or an amend of it becomes a
    /// [`MemoryRevalidation::Decline`] with the model's reason. A write another writer got in
    /// front of is skipped.
    async fn apply_answers(
        &self,
        run: &Run,
        row: &RunStep,
        pack: &RevalidationPack,
        candidates: &[MemoryEntry],
        views: &BTreeMap<MemoryEntryId, PinView>,
        output: htui_core::revalidate::RevalidationOutput,
    ) -> Result<Tally, EngineError> {
        let mut tally = Tally {
            dropped: output.dropped.len(),
            ..Tally::default()
        };
        // Read once, for an amend's compare-and-set: `write_run_memory` takes no version.
        let live: BTreeMap<MemoryEntryId, i32> = if output
            .answers
            .iter()
            .any(|answer| matches!(answer, Answer::Amend { .. }))
        {
            self.parts
                .store
                .memory_entries(run.project_id, Some(vec![MemoryState::Suspect]))
                .await?
                .unwrap_or_default()
                .into_iter()
                .map(|entry| (entry.id, entry.version))
                .collect()
        } else {
            BTreeMap::new()
        };
        for answer in output.answers {
            let id = answer.entry();
            let version = answer.version();
            let Some(entry) = candidates.iter().find(|entry| entry.id == id) else {
                continue;
            };
            let held = pack
                .blocks()
                .iter()
                .any(|block| block.entry_id == id && block.held);
            match answer {
                Answer::Reconfirm { .. } => {
                    // A pinned entry moves to the head the isolator read; one it could not read
                    // keeps its pin.
                    let pin_commit = entry
                        .freshness
                        .pin
                        .as_ref()
                        .and_then(|_| views.get(&id))
                        .map(|view| view.head.clone());
                    let answer = MemoryRevalidation::Reconfirm { pin_commit };
                    if let Applied::Updated = self.apply(row, id, version, answer).await? {
                        tally.confirmed += 1;
                    }
                }
                Answer::Retire { reason, .. } => {
                    let applied = if held {
                        Applied::NotRetirable
                    } else {
                        self.apply(row, id, version, MemoryRevalidation::Retire)
                            .await?
                    };
                    match applied {
                        Applied::Updated => tally.retired += 1,
                        Applied::NotRetirable => self.decline(row, id, version, reason).await?,
                        Applied::Skipped => {}
                    }
                }
                Answer::Amend {
                    reason,
                    body,
                    evidence,
                    ..
                } => {
                    if held {
                        self.decline(row, id, version, reason).await?;
                        continue;
                    }
                    if live.get(&id) != Some(&version) {
                        tracing::info!(step = %row.id, entry = %id, "the entry moved during the re-validation; its amend is skipped");
                        continue;
                    }
                    let Ok(subject) = MemorySubject::new(&entry.subject, self.parts.scrubber)
                    else {
                        tracing::warn!(step = %row.id, entry = %id, "the entry's subject was not accepted again; its amend is skipped");
                        continue;
                    };
                    let head = views.get(&id).map(|view| view.head.clone());
                    let pin = self.amended_pin(row, entry, head.as_deref()).await;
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
                        commit: head,
                        pin,
                        requirements: Vec::new(),
                        carry_stamps: entry
                            .freshness
                            .stamps
                            .iter()
                            .map(|stamp| stamp.requirement_id)
                            .collect(),
                        supersedes: None,
                    };
                    match self.write_one(row, new).await? {
                        RunMemoryWrite::Created(_) | RunMemoryWrite::Superseded { .. } => {
                            tally.amended += 1;
                        }
                        RunMemoryWrite::PersonHolds { .. } => {
                            self.decline(row, id, version, reason).await?;
                        }
                        RunMemoryWrite::CapReached { .. } => {}
                    }
                }
            }
        }
        Ok(tally)
    }

    /// D5: the pin an amended entry takes: the head the isolator read and those of the old pin's
    /// paths that still exist there. No head, no old pin, a repo that is gone, no path left, or an
    /// isolator `Err` (warned) is no pin.
    async fn amended_pin(
        &self,
        row: &RunStep,
        entry: &MemoryEntry,
        head: Option<&str>,
    ) -> Option<NewMemoryPin> {
        let pin = entry.freshness.pin.as_ref()?;
        let repo_id = pin.repo_id?;
        let head = head?;
        let held = match self
            .parts
            .isolator
            .paths_at(repo_id, head, &pin.paths)
            .await
        {
            Ok(held) => held,
            Err(err) => {
                tracing::warn!(step = %row.id, entry = %entry.id, %err, "the amend's pin paths were not read");
                return None;
            }
        };
        (!held.is_empty()).then(|| NewMemoryPin {
            repo_id,
            commit: head.to_owned(),
            paths: held,
        })
    }

    /// D4: the entry stays suspect, with the model's `reason` as its note.
    async fn decline(
        &self,
        row: &RunStep,
        id: MemoryEntryId,
        version: i32,
        reason: SuspectNote,
    ) -> Result<(), EngineError> {
        self.apply(
            row,
            id,
            version,
            MemoryRevalidation::Decline { note: reason },
        )
        .await?;
        Ok(())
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
