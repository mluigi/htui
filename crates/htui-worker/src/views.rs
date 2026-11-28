//! The request and reply shapes the views speak, and every verdict for an item (MOD-4 D182,
//! D184), with the progress sink every engine of the runtime writes through (MOD-41 plan D6).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use htui_agent::driver::{AgentDriver, AgentSession, DriverCaps, DriverFuture, SessionSpec};
use htui_agent::error::DriverError;
use htui_agent::event::DoneEvent;
use htui_core::model::{
    COLLECT_KEY, CollectConsent, CollectState, DocumentHead, DocumentId, IntegrationState, Item,
    ItemId, KeyQualifier, NewDocument, ProjectId, RepoId, Run, RunCollect, RunId, RunStatus,
    RunStep, Scope, SnapshotPhase, StepId, StepStatus, WaitingCandidate, WaitingCollect,
    WaitingPermission, WaitingSubject, latest_graph_run,
};
use htui_core::model::{
    DraftRef, DraftSubject, RequirementDraftOp, StatusRequestId, WaitingDraft, WaitingStatusRequest,
};
use htui_core::store::{Result as StoreResult, StepFence, StoreError};
use htui_orch::command::{answer_gate_enabled, cancel_enabled, nothing_to_collect, select_enabled};
use htui_orch::land::short_hash;
use htui_orch::status::{group_at, judge_at, run_resumable};
use htui_orch::target::collect::display_path;
use htui_orch::{
    Command, CommandOutcome, Cursor, EngineError, GateAnswer, Rest, SessionKey, SessionSink,
    UnblockCase, accept_enabled, cleanup_enabled, close_out_enabled, collect_enabled, cursor,
    operator_row, phase_at, promote_enabled, retry_admitted, snapshot_of, start_enabled,
    unblock_enabled,
};
use htui_store::DATABASE_UNREACHABLE;
use uuid::Uuid;

use crate::address::Publish;

/// Blueprint D209: the TUI's `StoreRequest::name` of each [`OrchRequest`], in [`OrchRequest`]'s
/// order — the nine commands of [`Command`], then the close-out preview and the cleanup retry. The status line reads `retry_step: …`, and the Runs
/// pane and the Chat tab match a `Failed` reply's `request` against this list. MOD-132 M2 P10
/// appends [`Command::Collect`]'s `collect` last, so no earlier index moves (`htui` reads
/// `ORCH_NAMES[5]` by index).
pub const ORCH_NAMES: [&str; 12] = [
    "start_run",
    "answer_gate",
    "retry_step",
    "cancel_run",
    "select_fanout",
    "promote_step",
    "accept_artifact",
    "unblock",
    "close_out",
    "close_out_preview",
    "cleanup_run",
    "collect",
];

/// Plan D154: one orchestrator command or read.
#[derive(Debug, Clone)]
pub enum OrchRequest {
    /// One of ANA-2 §6.2's verbs, dispatched to the engine on a task of its own.
    Command(Command),
    /// Plan D167's first confirmation: what a close-out would write, read-only.
    CloseOutPreview {
        /// The item to close.
        item: ItemId,
    },
    /// Plan D177 (R-25): a manual retry of a terminal run's cleanup.
    Cleanup {
        /// The terminal run.
        run: RunId,
    },
}

impl OrchRequest {
    /// Blueprint D209: this request's entry of [`ORCH_NAMES`]. A `const fn`, because
    /// `StoreRequest::name` is one.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Command(command) => match command {
                Command::StartRun { .. } => ORCH_NAMES[0],
                Command::AnswerGate { .. } => ORCH_NAMES[1],
                Command::RetryStep { .. } => ORCH_NAMES[2],
                Command::CancelRun { .. } => ORCH_NAMES[3],
                Command::SelectFanout { .. } => ORCH_NAMES[4],
                Command::PromoteStep { .. } => ORCH_NAMES[5],
                Command::AcceptArtifact { .. } => ORCH_NAMES[6],
                Command::Unblock { .. } => ORCH_NAMES[7],
                Command::CloseOut { .. } => ORCH_NAMES[8],
                Command::Collect { .. } => ORCH_NAMES[11],
            },
            Self::CloseOutPreview { .. } => ORCH_NAMES[9],
            Self::Cleanup { .. } => ORCH_NAMES[10],
        }
    }
}

/// The answer to one [`OrchRequest`], sent once at the request's own `seq` (R-41).
#[derive(Debug, Clone)]
pub enum OrchReply {
    /// A command's outcome.
    Done(Box<CommandOutcome>),
    /// To the Chat tab only (D165, D191): the promoted step and how its chat opens.
    Promoted {
        /// The promoted step, which keeps its id.
        step: StepId,
        /// Its run.
        run: RunId,
        /// `run_step.phase_name`.
        phase: String,
        /// `agent.name` of the step's agent.
        agent: String,
        /// `run_step.model`.
        model: Option<String>,
        /// Whether the chat resumes the step's own session or opens with the handoff prompt.
        via: Via,
    },
    /// [`OrchRequest::CloseOutPreview`]'s figures.
    CloseOutPreview(Box<htui_orch::closeout::Preview>),
    /// [`OrchRequest::Cleanup`] ran to its end.
    CleanedUp {
        /// The run cleaned up.
        run: RunId,
    },
}

/// How a promoted step's chat opens (blueprint D192).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The step's own agent session, resumed.
    Resumed,
    /// A fresh session opened with the `handoff` prompt.
    Handoff,
}

/// Plan D172: one frame of an item's run stream. Frames are invalidations: the pane re-reads the
/// item's runs on each.
#[derive(Debug, Clone)]
pub struct RunFrame {
    /// The item whose runs changed.
    pub item: ItemId,
    /// The run that changed, when one did.
    pub run: Option<RunId>,
    /// What happened.
    pub kind: FrameKind,
}

impl RunFrame {
    /// The acknowledgement a `RunStream` subscription is answered with at once (blueprint §0a
    /// point 3, D183).
    #[must_use]
    pub const fn subscribed(item: ItemId) -> Self {
        Self {
            item,
            run: None,
            kind: FrameKind::Subscribed,
        }
    }
}

/// What a [`RunFrame`] reports.
#[derive(Debug, Clone)]
pub enum FrameKind {
    /// The subscription is live.
    Subscribed,
    /// A run was created, `queued`.
    Started,
    /// A session of `step` ended (the progress sink's `after_done`).
    SessionDone {
        /// The step whose session ended.
        step: StepId,
    },
    /// A walk rested.
    Rested(Rest),
    /// A command changed the item's rows with no walk to rest: a reopen, a close-out, a cleanup
    /// (D200), or a step went live (R-40).
    Changed,
    /// A command is queued behind a live walk of the run (R-51). Nothing changed in the rows.
    Waiting,
    /// A sweep adopted the run; its walk resumes on a task of its own.
    Adopted,
    /// A command or walk failed, with the sentence.
    Error(String),
    /// MOD-43 M2 P5: another writer changed this item's rows (a `htui_hint` notification, or the
    /// catch-up after the listener connects). The pane re-reads the runs. A `Waiting` line stays:
    /// only `Rested`, `Error` and `Adopted` end a command's wait (R-51).
    Hinted,
    /// MOD-43 M2 P5: event rows of `step` landed. The pane asks for its tool-call chips while it
    /// draws the flow, and nothing else.
    Events {
        /// The step whose rows landed.
        step: StepId,
    },
}

/// One action's enabling verdict: `Ok`, or the refusal's `Display` (D182, D184).
pub type Enabled = Result<(), String>;

/// Blueprint D182: every action's verdict for one item, from the engine's own guards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemActions {
    /// The item.
    pub item: ItemId,
    /// `item.key`, empty when the item could not be read.
    pub key: String,
    /// `R`: start a run.
    pub run: Enabled,
    /// `u`: unblock.
    pub unblock: Enabled,
    /// Close-out.
    pub close_out: Enabled,
    /// Per run.
    pub runs: BTreeMap<RunId, RunActions>,
    /// Per step.
    pub steps: BTreeMap<StepId, StepActions>,
}

/// The run-level verdicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunActions {
    /// Cancel the run.
    pub cancel: Enabled,
    /// Retry its terminal cleanup (R-25).
    pub cleanup: Enabled,
    /// MOD-132 M3 P6: collect a driven run parked at its `collect` stage, with what the person
    /// must confirm first; [`collect_enabled`]'s sentence, or (online) no repo left to request.
    pub collect: Result<CollectAsk, String>,
}

/// MOD-132 M3 P6: what a collect asks the person before it is sent. No question: send it at
/// once, with no consent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectAsk {
    /// One per `needs_consent` repo, by repo name.
    pub questions: Vec<CollectQuestion>,
}

impl CollectAsk {
    /// The consents a `yes` sends with `Command::Collect`, by repo.
    #[must_use]
    pub fn consents(&self) -> Vec<(RepoId, CollectConsent)> {
        self.questions
            .iter()
            .map(|question| (question.repo, question.consent.clone()))
            .collect()
    }
}

/// MOD-132 M3 P6: one repo whose collect needs the person's confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectQuestion {
    /// The repo.
    pub repo: RepoId,
    /// `repo.name`.
    pub repo_name: String,
    /// The branch the collect moves on this box.
    pub local_branch: String,
    /// The consent that answers the row as it asks ([`CollectConsent::asked`]): its tip, its
    /// host-executing paths, and whether it rewrites the branch.
    pub consent: CollectConsent,
}

/// The step-level verdicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepActions {
    /// Approve the parked gate.
    pub approve: Enabled,
    /// Reject it with a note.
    pub reject: Enabled,
    /// Retry the step.
    pub retry: Enabled,
    /// Promote it to a chat.
    pub promote: Enabled,
    /// Accept a promoted step's artefact.
    pub accept: Enabled,
    /// Select it as a fan-out winner.
    pub select: Enabled,
    /// The newest head of the phase's `output_kind` the step produced.
    pub open: Result<DocumentId, String>,
}

/// Blueprint D206: the steps a chat of this process is live on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveChats(BTreeSet<StepId>);

impl LiveChats {
    /// The set of these steps.
    pub fn of(steps: impl IntoIterator<Item = StepId>) -> Self {
        Self(steps.into_iter().collect())
    }

    /// Whether no chat is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a chat is live on `step`.
    #[must_use]
    pub fn contains(&self, step: StepId) -> bool {
        self.0.contains(&step)
    }
}

/// Blueprint D182, D184: every verdict for `item`, from the engine's own admission functions
/// over the rows the engine reads — the item, its runs with their steps, and its document heads.
///
/// Off the server (`writer()` is `None`) every command verdict is [`DATABASE_UNREACHABLE`]: the
/// rows still come from the mirror, but no command can run (D174). A snapshot that does not decode
/// refuses every step verdict of its run with that sentence.
///
/// MOD-41 plan D7: over any [`WorkerHost`](htui_core::store::WorkerHost); the TUI passes its
/// `Backend`.
///
/// # Errors
/// The store's own read failures, and [`StoreError::NotFound`] for an item a reachable server does
/// not hold.
pub async fn actions<H: htui_core::store::WorkerHost>(
    host: &H,
    item: ItemId,
    live: &LiveChats,
) -> StoreResult<ItemActions> {
    let online = host.writer().is_some();
    let row = host.item(item).await?;
    let row = match row {
        Some(row) => row,
        None if online => {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        }
        None => return Ok(unreachable_actions(item, String::new())),
    };
    let heads = host.documents(item).await?;
    let mut runs = Vec::new();
    for summary in host.runs(item).await? {
        let Some(run) = host.run(summary.id).await? else {
            continue;
        };
        let steps = host.run_steps(run.id).await?;
        runs.push((run, steps));
    }
    // MOD-133 M2 E6: online only; offline, `u` is refused below whatever the case.
    let refused = match host.writer() {
        Some(writer) => refused_landing(&writer, &runs).await?,
        None => None,
    };

    let mut actions = verdicts(&row, &runs, &heads, live, refused);
    match host.writer() {
        // MOD-132 M3 P6: `run_collect` is read online only.
        Some(writer) => {
            for (run, _) in &runs {
                let Some(verdict) = actions.runs.get_mut(&run.id) else {
                    continue;
                };
                if verdict.collect.is_ok() {
                    verdict.collect = collect_ask(&writer, run).await?;
                }
            }
        }
        None => refuse_offline(&mut actions),
    }
    Ok(actions)
}

/// Off the server every command verdict of `actions` is [`DATABASE_UNREACHABLE`] (D174).
fn refuse_offline(actions: &mut ItemActions) {
    let offline = || Err(DATABASE_UNREACHABLE.to_owned());
    actions.run = offline();
    actions.unblock = offline();
    actions.close_out = offline();
    for verdict in actions.runs.values_mut() {
        *verdict = RunActions {
            cancel: offline(),
            cleanup: offline(),
            collect: Err(DATABASE_UNREACHABLE.to_owned()),
        };
    }
    for verdict in actions.steps.values_mut() {
        verdict.approve = offline();
        verdict.reject = offline();
        verdict.retry = offline();
        verdict.promote = offline();
        verdict.accept = offline();
        verdict.select = offline();
    }
}

/// MOD-132 M3 P6: the `collect` verdict of `run`, which [`collect_enabled`] admits, over its
/// `run_collect` rows. No repo requestable and not every repo home is the engine's
/// [`nothing_to_collect`] refusal; every repo home stays enabled, since the request finishes the
/// run (M2 R1 F2). Otherwise one question per `needs_consent` row, by repo name.
async fn collect_ask<S: htui_core::store::WorkerStore>(
    store: &S,
    run: &Run,
) -> StoreResult<Result<CollectAsk, String>> {
    let rows = htui_core::store::WorkerStore::run_collects(store, run.id).await?;
    let requestable = rows.iter().any(|row| row.state.is_requestable());
    let home = !rows.is_empty() && rows.iter().all(|row| row.state.is_home());
    if !requestable && !home {
        return Ok(Err(EngineError::NotCollecting {
            run: run.id,
            why: nothing_to_collect(),
        }
        .to_string()));
    }
    let asked: Vec<(&RunCollect, CollectConsent)> = rows
        .iter()
        .filter_map(|row| CollectConsent::asked(row).map(|consent| (row, consent)))
        .collect();
    if asked.is_empty() {
        return Ok(Ok(CollectAsk::default()));
    }
    let names = repo_names(store, run.project_id).await?;
    let mut questions: Vec<CollectQuestion> = asked
        .into_iter()
        .map(|(row, consent)| CollectQuestion {
            repo: row.repo_id,
            repo_name: repo_name(&names, row.repo_id),
            local_branch: row.local_branch.clone(),
            consent,
        })
        .collect();
    questions
        .sort_by(|a, b| (a.repo_name.as_bytes(), a.repo).cmp(&(b.repo_name.as_bytes(), b.repo)));
    Ok(Ok(CollectAsk { questions }))
}

/// `project`'s repo names, by id, archived repos included (MOD-106).
async fn repo_names<S: htui_core::store::WorkerStore>(
    store: &S,
    project: ProjectId,
) -> StoreResult<BTreeMap<RepoId, String>> {
    // MOD-106 (C13): history names repos that may since be archived, so the read keeps them.
    Ok(
        htui_core::store::WorkerStore::repos_with_archived(store, project)
            .await?
            .into_iter()
            .map(|repo| (repo.id, repo.name))
            .collect(),
    )
}

/// `repo`'s name in `names`, or its id when the repo is gone.
fn repo_name(names: &BTreeMap<RepoId, String>, repo: RepoId) -> String {
    names
        .get(&repo)
        .cloned()
        .unwrap_or_else(|| repo.to_string())
}

/// MOD-132 M3 P5: fills each candidate's [`WaitingCandidate::collects`] with the `run_collect`
/// rows of its runs parked at their `collect` stage ([`collect_enabled`]), each with its repo's
/// name, by repo name. Every other run is not read. Online only: `run_collect` is not mirrored,
/// so the offline list keeps the generic text.
///
/// # Errors
/// The store's own read failures.
pub async fn collect_facts<S: htui_core::store::WorkerStore>(
    store: &S,
    candidates: &mut [WaitingCandidate],
) -> StoreResult<()> {
    let mut names: BTreeMap<ProjectId, BTreeMap<RepoId, String>> = BTreeMap::new();
    for candidate in candidates.iter_mut() {
        let mut collects = Vec::new();
        for (run, steps) in &candidate.runs {
            if collect_enabled(run, steps).is_err() {
                continue;
            }
            let rows = htui_core::store::WorkerStore::run_collects(store, run.id).await?;
            if rows.is_empty() {
                continue;
            }
            let repos = match names.entry(run.project_id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(repo_names(store, run.project_id).await?)
                }
            };
            collects.extend(rows.into_iter().map(|row| WaitingCollect {
                repo_name: repo_name(repos, row.repo_id),
                row,
            }));
        }
        collects.sort_by(|a, b| {
            (a.repo_name.as_bytes(), a.row.run_id, a.row.repo_id).cmp(&(
                b.repo_name.as_bytes(),
                b.row.run_id,
                b.row.repo_id,
            ))
        });
        candidate.collects = collects;
    }
    Ok(())
}

/// MOD-133 M2 E6: the latest graph run of `runs` when it is `done` and holds a `refused`
/// integration record, as `Engine::unblock_case` reads it; `None` otherwise, with no read when the
/// run is not `done` (only `finish_run(Done)` writes records).
async fn refused_landing<S: htui_core::store::WorkerStore>(
    writer: &S,
    runs: &[(Run, Vec<RunStep>)],
) -> StoreResult<Option<RunId>> {
    let Some(latest) = latest_graph_run(runs.iter().map(|(run, _)| run))
        .filter(|run| run.status == RunStatus::Done)
    else {
        return Ok(None);
    };
    let records = htui_core::store::WorkerStore::integrations(writer, latest.id).await?;
    Ok(records
        .iter()
        .any(|record| record.state == IntegrationState::Refused)
        .then_some(latest.id))
}

/// An item the mirror does not hold, off the server: nothing is enabled.
pub(crate) fn unreachable_actions(item: ItemId, key: String) -> ItemActions {
    let offline = || Err(DATABASE_UNREACHABLE.to_owned());
    ItemActions {
        item,
        key,
        run: offline(),
        unblock: offline(),
        close_out: offline(),
        runs: BTreeMap::new(),
        steps: BTreeMap::new(),
    }
}

/// The guards themselves, over rows already read. `refused` is the latest graph run when it holds
/// a `refused` integration record ([`refused_landing`]), which `u` retries.
fn verdicts(
    item: &Item,
    runs: &[(Run, Vec<RunStep>)],
    heads: &[DocumentHead],
    live: &LiveChats,
    refused: Option<RunId>,
) -> ItemActions {
    let sentence = |err: EngineError| err.to_string();
    let rows = || runs.iter().map(|(run, _)| run);
    let mut actions = ItemActions {
        item: item.id,
        key: item.key.clone(),
        run: start_enabled(item, rows()).map_err(sentence),
        unblock: Ok(()),
        close_out: close_out_enabled(item, rows())
            .map(|_| ())
            .map_err(sentence),
        runs: BTreeMap::new(),
        steps: BTreeMap::new(),
    };

    for (run, steps) in runs {
        // D212: while a step of this run is chatted with, the verbs that would move the run grey
        // with the refusal the worker answers them with, ahead of the engine's own guards.
        let chatting = chat_free(steps, live).map_err(sentence);
        actions.runs.insert(
            run.id,
            RunActions {
                cancel: chatting
                    .clone()
                    .and_then(|()| cancel_enabled(run).map_err(sentence)),
                cleanup: cleanup_enabled(run).map_err(sentence),
                collect: collect_enabled(run, steps)
                    .map(|()| CollectAsk::default())
                    .map_err(sentence),
            },
        );
        let snapshot = match snapshot_of(run) {
            Ok(snapshot) => snapshot,
            Err(err) => {
                let refusal = err.to_string();
                for step in steps {
                    actions.steps.insert(step.id, refused_step(&refusal));
                }
                continue;
            }
        };
        for step in steps {
            // MOD-139 M2 D1: a part or a stage row is no node's; its verbs carry the engine's
            // own sentence, not "no phase at position N".
            if let Err(err) = operator_row(step) {
                actions
                    .steps
                    .insert(step.id, refused_step(&err.to_string()));
                continue;
            }
            let phase = match phase_at(run.id, &snapshot, step.position) {
                Ok(phase) => phase,
                Err(err) => {
                    actions
                        .steps
                        .insert(step.id, refused_step(&err.to_string()));
                    continue;
                }
            };
            let open = newest_output(heads, &phase.output_kind, step.id);
            let has_output = open.is_ok();
            let select = chatting
                .clone()
                .and_then(|()| select_of(run, steps, step, &phase));
            actions.steps.insert(
                step.id,
                StepActions {
                    approve: chatting.clone().and_then(|()| {
                        answer_gate_enabled(step, &phase, has_output, &GateAnswer::Approved)
                            .map_err(sentence)
                    }),
                    reject: chatting.clone().and_then(|()| {
                        answer_gate_enabled(
                            step,
                            &phase,
                            has_output,
                            &GateAnswer::Rejected {
                                note: String::new(),
                            },
                        )
                        .map_err(sentence)
                    }),
                    retry: chatting.clone().and_then(|()| {
                        retry_admitted(run, item.status, steps, step, &phase).map_err(sentence)
                    }),
                    promote: promote_enabled(
                        run,
                        item.status,
                        steps,
                        step,
                        &phase,
                        !live.is_empty(),
                    )
                    .map_err(sentence),
                    accept: accept_enabled(steps, step, &phase, has_output, live.contains(step.id))
                        .map_err(sentence),
                    select,
                    open,
                },
            );
        }
    }
    actions.unblock = unblock_case(item, runs, refused).map(drop);
    actions
}

/// `select` on `step` of `run`, ahead of the live-chat refusal: the one place [`verdicts`] and
/// [`selectable_slots`] read it (MOD-69 review M3).
fn select_of(run: &Run, steps: &[RunStep], step: &RunStep, phase: &SnapshotPhase) -> Enabled {
    if step.fanout_index >= 0 && phase.fan_out > 1 {
        select_enabled(
            run,
            &group_at(steps, step.position, step.attempt),
            step.id,
            step.position,
            step.attempt,
        )
        .map_err(|err| err.to_string())
    } else {
        Err(not_a_candidate(step.id))
    }
}

/// The `(position, attempt)` slots of `run` on whose candidates the Runs pane enables `select`
/// with no live chat: [`verdicts`]' `select` alone, without its clones of every run and its other
/// verdicts (MOD-69 review M3). A run whose snapshot does not decode has none, as every `select`
/// is refused there.
fn selectable_slots(run: &Run, steps: &[RunStep]) -> BTreeSet<(i32, i32)> {
    let Ok(snapshot) = snapshot_of(run) else {
        return BTreeSet::new();
    };
    steps
        .iter()
        .filter(|step| step.fanout_index >= 0)
        .filter(|step| {
            phase_at(run.id, &snapshot, step.position)
                .is_ok_and(|phase| select_of(run, steps, step, &phase).is_ok())
        })
        .map(|step| (step.position, step.attempt))
        .collect()
}

/// `u`'s case for `item` over its runs (MOD-69 blueprint E2): the one place both the Runs pane's
/// verdict ([`verdicts`], `.map(drop)`) and the waiting list read it, so the two cannot disagree on
/// whether, or how, an item is unblocked.
///
/// Every active run must decode its snapshot; the first that does not refuses with its sentence,
/// as [`verdicts`] always has. `runs` is every run of the item in `ReadStore::runs` order (newest
/// first), which `unblock_enabled` is sensitive to (blueprint H-1): a finished run goes in as not
/// resumable, so the refusal names the state its latest graph run gives the item (MOD-144 PD9).
/// The waiting list passes a candidate's live runs only and discards the refusal. `refused` is the
/// run whose refused landing `u` retries (MOD-133 M2 E6): the waiting list reads it from the
/// candidate's refused records, [`actions`] from the store.
fn unblock_case(
    item: &Item,
    runs: &[(Run, Vec<RunStep>)],
    refused: Option<RunId>,
) -> Result<UnblockCase, String> {
    let mut all = Vec::with_capacity(runs.len());
    for (run, steps) in runs {
        let resumable = if run.status.is_active() {
            let snapshot = snapshot_of(run).map_err(|err| err.to_string())?;
            // MOD-138 M3 A6: every cursor of `ready`, as the engine's `unblock_case` reads it.
            run_resumable(&snapshot, steps)
        } else {
            false
        };
        all.push((run.clone(), resumable));
    }
    unblock_enabled(item, &all, refused).map_err(|err| err.to_string())
}

/// Why a row of the waiting-on-you list waits on a person (MOD-69 plan D3). Declaration order is
/// plan D9's last sort key, so `Ord` is derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WaitingReason {
    /// A step parked at `awaiting_approval`: approve or reject it.
    Gate,
    /// A parked fan-out slot whose judge failed: pick a winner.
    JudgeFailed,
    /// A parked fan-out slot with no judge verdict: pick a winner.
    Selection,
    /// `u` clears the item: reopen it, follow its parked run, or resume the run.
    Unblock,
    /// MOD-133 M2 E4: the item's latest graph run is `done` and the landing of one or more of its
    /// repos was refused: `u` retries it.
    Landing,
    /// MOD-135 M1: the item is `open`, its latest graph run is `done` and settled (S1), and no
    /// graph run is live: close it out.
    CloseOut,
    /// MOD-132 M3 P4: a driven run parked at its `collect` stage: collect its branch home, after
    /// confirming what a repo asks.
    Collect,
    /// A run parked by an interrupt (the engine's `park_interrupted`: the run `awaiting_approval`
    /// over a `failed` step with no gate outcome and an `interrupted…` note), which no rule above
    /// lists: retry, promote or cancel it from the Runs pane (MOD-69 review H1).
    Interrupted,
    /// An open permission request of a live session.
    Permission,
    /// MOD-112 M5 D11: a pending draft an agent proposed through `item_create`, on its proposing
    /// item and step: accept or reject it. Declared last; the reference keeps two drafts of one
    /// step two rows (a row is `(item, run, step, reason)`) and sorts them by number.
    Draft(DraftRef),
    /// MOD-118 M4 D11: a pending requirement draft an agent proposed through `requirement_propose`,
    /// on its proposing item and step: review it, then accept or reject it. Declared after
    /// [`Self::Draft`], so one step's item drafts sort before its requirement drafts, each by
    /// number; owns no run, as a `Draft` row.
    RequirementDraft(DraftRef),
    /// MOD-154 D7: a pending status request proposed by a run, on its proposing step when
    /// present; owns no run, as a `Draft` row.
    StatusRequest(StatusRequestId),
}

impl WaitingReason {
    /// The overlay's reason column.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::JudgeFailed => "judge failed",
            Self::Selection => "selection",
            Self::Unblock => "unblock",
            Self::Landing => "landing",
            Self::CloseOut => "close-out",
            Self::Collect => "collect",
            Self::Interrupted => "interrupted",
            Self::Permission => "permission",
            Self::Draft(_) | Self::RequirementDraft(_) => "draft",
            Self::StatusRequest(_) => "status request",
        }
    }
}

/// One row of the waiting-on-you list: ids, strings and counts only, so `TopBarState` keeps `Eq`
/// (MOD-69 plan D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingRow {
    /// What the row is about (MOD-136 S9): an item, which `Enter` reveals, or a coordinator turn,
    /// which has no item. Read through [`Self::item`] and [`Self::item_key`].
    pub subject: WaitingSubject,
    /// The item's project (MOD-147 D10): a scope row's for a workspace item. A coordinator row's
    /// is the run's project: the project's own, or the workspace's scope row.
    pub project: ProjectId,
    /// `item_key` as this answer prints it (D11): `slug:KEY` when another project of the scope uses
    /// the prefix, else bare. A coordinator row's is `<slug> coordinator`
    /// ([`KeyQualifier::coordinator`]). The overlay and `htui waiting` draw it; `Enter` still
    /// reveals by `subject`.
    pub display_key: String,
    /// The run the row is about; `None` for a Reopen row. A `landing` or `close-out` row's run is
    /// the item's `done` latest graph run.
    pub run: Option<RunId>,
    /// The step `Enter` puts the cursor on; `None` focuses the run (or, with no run, nothing).
    pub step: Option<StepId>,
    /// The step as the Runs pane's slot column reads it, after the phase: `prd 0.1`,
    /// `research 0.1/1`, `research 0.1/j`; empty when `step` is `None`.
    pub step_label: String,
    /// Why it waits.
    pub reason: WaitingReason,
    /// The reason's text: a gate or judge note, the tool, or the Unblock case's sentence.
    pub text: String,
    /// When the row began waiting, as the store last stamped it (MOD-92 D5): the parked step's
    /// `updated_at` for a gate or a collect, the judge's for a failed judge, the run's for a
    /// selection, an interrupted run and an Unblock row over a run, the item's for a Reopen row,
    /// the newest refused record's for a landing row, the latest of the run's and its records'
    /// stamps for a close-out row (MOD-135 S2), and the request's `created_at` for a
    /// permission. The store's clock (`set_updated_at()`'s `clock_timestamp()`); a later edit of
    /// that row moves it. The overlay does not show it; `htui waiting --json` does.
    pub since: DateTime<Utc>,
}

impl WaitingRow {
    /// The row's item, which `Enter` reveals; `None` for a coordinator row (MOD-136 S9).
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        self.subject.item()
    }

    /// `item.key`; empty for a coordinator row.
    #[must_use]
    pub fn item_key(&self) -> &str {
        self.subject.item_key()
    }
}

/// The waiting-on-you list and the top bar's two counts (MOD-69 plan D5, D6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaitingView {
    /// Active runs in scope that own no row. Chat runs count too (review L6): `active_runs`
    /// counts every active run of the scope, and a chat run never owns a row. A coordinator turn
    /// is not an active run (MOD-136 S5: `active_runs` leaves it out), and its row owns no run.
    pub working: usize,
    /// Every row, in plan D9's order.
    pub rows: Vec<WaitingRow>,
    /// Whether the open permission requests were listed. `false` offline, where they are not
    /// mirrored (plan D4), and also online when the permission read failed with anything but
    /// `Unreachable` (review L4): [`Self::offline`] tells the two apart.
    pub permissions_known: bool,
    /// The reply was read from the offline mirror (the backend had no writer). Every row is then
    /// read-only (review L3): `Enter` still reveals it, and the Runs pane refuses the answer, as
    /// every write is refused offline. Set by the store worker; [`waiting`] leaves it `false`.
    pub offline: bool,
}

impl WaitingView {
    /// How many rows wait on a person: the top bar's second count.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.rows.len()
    }
}

/// A gate row's text when the step carries no note.
const GATE_TEXT: &str = "gate";
/// A promoted step's gate row text when it carries no note (MOD-69 blueprint E6).
const PROMOTED_TEXT: &str = "promoted to chat";
/// What a JudgeFailed row's text appends to the judge's note: the person's next move (review L5).
const JUDGE_HINT: &str = " - pick a candidate";
/// A Selection row's text.
const SELECTION_TEXT: &str = "awaits selection";
/// A Permission row's text when the request carries no summary.
const PERMISSION_TEXT: &str = "permission";
/// [`UnblockCase::Reopen`]'s row text.
const REOPEN_TEXT: &str = "blocked, no active run: u reopens it";
/// [`UnblockCase::FollowRun`]'s row text.
const FOLLOW_TEXT: &str = "blocked over a parked run: u follows it";
/// [`UnblockCase::Resume`]'s row text.
const RESUME_TEXT: &str = "parked by an interrupted command: u resumes it";
/// What a landing row's text appends to its refusals: [`UnblockCase::RetryLanding`]'s move.
const LANDING_HINT: &str = " - u retries the landing";
/// A `close-out` row's text (MOD-135 S2).
const CLOSE_OUT_TEXT: &str = "finished: close it out";
/// An Interrupted row's text when its rest step carries no note (MOD-69 review H1).
const INTERRUPTED_TEXT: &str = "interrupted";
/// A `collect` row's step label (MOD-132 M3 P4).
const COLLECT_LABEL: &str = "collect branch";
/// A `collect` row's text with no facts: offline, where `run_collect` is not mirrored, or not
/// read (MOD-132 M3 P5).
const COLLECT_TEXT: &str = "waiting to collect its branch";

/// MOD-132 M3 P4: a `collect` row's text over its run's `run_collect` rows: one clause per repo,
/// by repo name, joined with `"; "`; [`COLLECT_TEXT`] with none.
fn collect_text(collects: &[WaitingCollect]) -> String {
    if collects.is_empty() {
        return COLLECT_TEXT.to_owned();
    }
    let mut collects: Vec<&WaitingCollect> = collects.iter().collect();
    collects.sort_by(|a, b| a.repo_name.as_bytes().cmp(b.repo_name.as_bytes()));
    collects
        .into_iter()
        .map(collect_clause)
        .collect::<Vec<_>>()
        .join("; ")
}

/// One repo's clause of [`collect_text`].
fn collect_clause(collect: &WaitingCollect) -> String {
    let name = &collect.repo_name;
    let row = &collect.row;
    match row.state {
        CollectState::Prepared | CollectState::Waiting => format!("`{name}` ready to collect"),
        CollectState::Requested => format!("`{name}` collecting"),
        CollectState::NeedsConsent => {
            let mut text = format!("`{name}` needs your confirmation");
            if let Some(from) = &row.rewritten_from {
                text.push_str(&format!(
                    ", rewrites {} at {}",
                    row.local_branch,
                    short_hash(from)
                ));
            }
            if !row.config_paths.is_empty() {
                let paths: Vec<String> = row
                    .config_paths
                    .iter()
                    .map(|path| display_path(path))
                    .collect();
                text.push_str(&format!(": {}", paths.join(", ")));
            }
            text
        }
        CollectState::Refused => format!(
            "`{name}` refused: {}",
            row.refusal.as_deref().unwrap_or_default()
        ),
        CollectState::Collected => format!("`{name}` collected"),
        CollectState::Nothing => format!("`{name}` nothing to collect"),
    }
}

/// The waiting-on-you list over one candidate read (MOD-69 plan D1-D5, D9), with the engine's own
/// guards: `selectable_slots` (`verdicts`' own `select` with no live chat; heads feed only
/// approve/accept/open, plan D3) decides a slot's `select`, one `unblock_case` per candidate the
/// item's `u`, step status a gate, and a parked run none of them lists is an Interrupted row
/// (review H1). A candidate's refused landing is one `landing` row and its close-out one
/// `close-out` row (MOD-135 S2), each over the item's `done` latest graph run, which no active
/// run counts. `permissions` is `None` offline or when the permission read failed (review L4).
/// `active` is `Backend::active_runs` over the same scope. Each row's [`WaitingRow::since`] is the
/// stamp of the row its reason waits on (MOD-92 D5). `keys` prints each row's
/// [`WaitingRow::display_key`] (MOD-147 D11). `drafts` are the pending drafts of the scope
/// (MOD-112 M5 D11) and its pending requirement drafts (MOD-118 M4 D11), one
/// [`WaitingReason::Draft`] or [`WaitingReason::RequirementDraft`] row each on its proposing step
/// by the draft's [`DraftSubject`]; empty offline, where drafts are not mirrored. A coordinator
/// turn's permission request (MOD-136 S8) is a `Permission` row of the
/// [`WaitingSubject::Coordinator`] subject, keyed by [`KeyQualifier::coordinator`] and sorted
/// first in its project; it owns no run, so `active` (item work, S5) is not reduced by it. A
/// coordinator turn's pending draft (MOD-136 M2 S6) is the same: a `Draft` or `RequirementDraft`
/// row of that subject, keyed and sorted as its permission row is, and `Enter` reveals the draft.
#[must_use]
pub fn waiting(
    scope: &Scope,
    active: usize,
    candidates: &[WaitingCandidate],
    permissions: Option<&[WaitingPermission]>,
    drafts: &[WaitingDraft],
    status_requests: &[WaitingStatusRequest],
    keys: &KeyQualifier,
) -> WaitingView {
    let project_at = |project: ProjectId| {
        scope
            .project_ids
            .iter()
            .position(|id| *id == project)
            .unwrap_or(usize::MAX)
    };
    let mut keyed: Vec<(RowKey, WaitingRow)> = Vec::new();
    // A row's run as its key and its row read it: `(queued_at, id)`.
    let at = |run: &Run| (run.queued_at, run.id);

    for candidate in candidates {
        let item = &candidate.item;
        let first = keyed.len();
        let row = |run: Option<(DateTime<Utc>, RunId)>,
                   step: Option<&RunStep>,
                   step_label: String,
                   reason: WaitingReason,
                   text: String,
                   since: DateTime<Utc>| {
            let key = RowKey {
                project: project_at(item.project_id),
                key_prefix: item.key_prefix.as_str(),
                key_number: item.key_number,
                item: Some(item.id),
                run_missing: run.is_none(),
                run,
                step_missing: step.is_none(),
                step: step.map(|step| (step.position, step.attempt, step.fanout_index)),
                reason,
            };
            let row = WaitingRow {
                subject: WaitingSubject::Item {
                    item: item.id,
                    item_key: item.key.clone(),
                    key_prefix: item.key_prefix.clone(),
                    key_number: item.key_number,
                },
                project: item.project_id,
                display_key: keys.display(item.project_id, &item.key),
                run: run.map(|(_, id)| id),
                step: step.map(|step| step.id),
                step_label,
                reason,
                text,
                since,
            };
            (key, row)
        };
        for (run, steps) in &candidate.runs {
            // Step status decides a gate, not `approve`: a gate parked without its output greys
            // `approve` but still waits on a person (plan D3).
            let parked: Vec<&RunStep> = steps
                .iter()
                .filter(|step| step.status == StepStatus::AwaitingApproval)
                .collect();
            for step in &parked {
                // MOD-132 M3 P4: the parked `collect` stage is the run's `collect` row, worded by
                // its repos' facts when they were read.
                if step.is_stage(COLLECT_KEY) {
                    let collects: Vec<WaitingCollect> = candidate
                        .collects
                        .iter()
                        .filter(|collect| collect.row.run_id == run.id)
                        .cloned()
                        .collect();
                    keyed.push(row(
                        Some(at(run)),
                        Some(step),
                        COLLECT_LABEL.to_owned(),
                        WaitingReason::Collect,
                        collect_text(&collects),
                        step.updated_at,
                    ));
                    continue;
                }
                let text = match &step.gate_note {
                    Some(note) if !note.is_empty() => note.clone(),
                    _ if step.promoted_at.is_some() => PROMOTED_TEXT.to_owned(),
                    _ => GATE_TEXT.to_owned(),
                };
                keyed.push(row(
                    Some(at(run)),
                    Some(step),
                    label_of(step, steps),
                    WaitingReason::Gate,
                    text,
                    step.updated_at,
                ));
            }
            if run.status != RunStatus::AwaitingApproval || !parked.is_empty() {
                continue;
            }
            // A slot waits on a selection exactly when the pane enables `select` on one of its
            // candidates; a run whose snapshot does not decode has every `select` refused.
            // Review L2: read with no live chat, by design. A chat on the run greys the pane's
            // `select` only while it lasts, and the slot still waits on a person meanwhile.
            for (position, attempt) in selectable_slots(run, steps) {
                let failed_judge = judge_at(steps, position, attempt)
                    .filter(|judge| judge.status == StepStatus::Failed)
                    .and_then(|judge| {
                        judge
                            .gate_note
                            .as_ref()
                            .map(|note| (judge, format!("{note}{JUDGE_HINT}")))
                    });
                if let Some((judge, note)) = failed_judge {
                    keyed.push(row(
                        Some(at(run)),
                        Some(judge),
                        label_of(judge, steps),
                        WaitingReason::JudgeFailed,
                        note,
                        judge.updated_at,
                    ));
                } else if let Some(first) = group_at(steps, position, attempt).first() {
                    keyed.push(row(
                        Some(at(run)),
                        Some(first),
                        label_of(first, steps),
                        WaitingReason::Selection,
                        SELECTION_TEXT.to_owned(),
                        run.updated_at,
                    ));
                }
            }
        }

        let run_of = |id: RunId| {
            candidate
                .runs
                .iter()
                .map(|(run, _)| run)
                .find(|run| run.id == id)
        };
        let refused = candidate.refused.first().map(|record| record.run);
        let unblock = match unblock_case(item, &candidate.runs, refused) {
            Ok(UnblockCase::Reopen) => Some((None, REOPEN_TEXT)),
            Ok(UnblockCase::FollowRun(id)) => run_of(id).map(|run| (Some(run), FOLLOW_TEXT)),
            Ok(UnblockCase::Resume(id)) => run_of(id).map(|run| (Some(run), RESUME_TEXT)),
            // The `landing` row below is that case's one row.
            Ok(UnblockCase::RetryLanding(_)) | Err(_) => None,
        };
        if let Some((run, text)) = unblock {
            keyed.push(row(
                run.map(at),
                None,
                String::new(),
                WaitingReason::Unblock,
                text.to_owned(),
                run.map_or(item.updated_at, |run| run.updated_at),
            ));
        }

        // MOD-133 M2 E4: one row per candidate whose latest graph run had a landing refused,
        // never one per record (a row is `(item, run, step, reason)`): every refused repo in its
        // text, since the newest refusal. The run is `done`, so not among `candidate.runs`.
        if let Some(record) = candidate.refused.first() {
            let refusals: Vec<String> = candidate
                .refused
                .iter()
                .map(|record| {
                    format!(
                        "`{}` ({} to {}): {}",
                        record.repo_name, record.mode, record.target_branch, record.refusal
                    )
                })
                .collect();
            let since = candidate
                .refused
                .iter()
                .map(|record| record.since)
                .max()
                .unwrap_or(record.since);
            keyed.push(row(
                Some((record.run_queued_at, record.run)),
                None,
                String::new(),
                WaitingReason::Landing,
                format!("{}{LANDING_HINT}", refusals.join("; ")),
                since,
            ));
        }

        // MOD-135 S2: one row per candidate that waits for its close-out (S1), over its `done`
        // latest graph run, which is not among `candidate.runs`.
        if let Some(close) = &candidate.close_out {
            keyed.push(row(
                Some((close.run_queued_at, close.run)),
                None,
                String::new(),
                WaitingReason::CloseOut,
                CLOSE_OUT_TEXT.to_owned(),
                close.since,
            ));
        }

        // Review H1: a parked run no rule above lists (the engine's `park_interrupted`, whose
        // `failed` step has no gate outcome and which `u` refuses) still waits on a person, so it
        // is never counted working. The row sits on the cursor's rest step; with no rest step, or
        // a snapshot that does not decode, on the run alone.
        for (run, steps) in &candidate.runs {
            if run.status != RunStatus::AwaitingApproval
                || keyed[first..]
                    .iter()
                    .any(|(_, row)| row.run == Some(run.id))
            {
                continue;
            }
            let rest = snapshot_of(run)
                .ok()
                .and_then(|snapshot| match cursor(&snapshot, steps) {
                    Cursor::Rest { step, .. } => steps.iter().find(|row| row.id == step),
                    _ => None,
                });
            let text = rest
                .and_then(|step| step.gate_note.clone())
                .filter(|note| !note.is_empty())
                .unwrap_or_else(|| INTERRUPTED_TEXT.to_owned());
            keyed.push(row(
                Some(at(run)),
                rest,
                rest.map_or_else(String::new, |step| label_of(step, steps)),
                WaitingReason::Interrupted,
                text,
                run.updated_at,
            ));
        }
    }

    for p in permissions.unwrap_or_default() {
        // A coordinator turn's request (MOD-136 S9) has no item: empty key parts and `item: None`
        // sort it first in its project, and its key is `<slug> coordinator`.
        let (key_prefix, key_number, item, display_key) = match &p.subject {
            WaitingSubject::Item {
                item,
                item_key,
                key_prefix,
                key_number,
            } => (
                key_prefix.as_str(),
                *key_number,
                Some(*item),
                keys.display(p.project, item_key),
            ),
            WaitingSubject::Coordinator(_) => ("", 0, None, keys.coordinator(p.project)),
        };
        let text = p
            .permission
            .summary
            .clone()
            .filter(|summary| !summary.is_empty())
            .unwrap_or_else(|| PERMISSION_TEXT.to_owned());
        let key = RowKey {
            project: project_at(p.project),
            key_prefix,
            key_number,
            item,
            run_missing: false,
            run: Some((p.run_queued_at, p.permission.run_id)),
            step_missing: false,
            step: Some((p.step_position, p.step_attempt, p.step_fanout_index)),
            reason: WaitingReason::Permission,
        };
        let row = WaitingRow {
            subject: p.subject.clone(),
            project: p.project,
            display_key,
            run: Some(p.permission.run_id),
            step: Some(p.permission.run_step_id),
            step_label: slot_label(
                &p.phase_name,
                p.step_position,
                p.step_attempt,
                p.step_fanout_index,
                p.step_fanned,
            ),
            reason: WaitingReason::Permission,
            text,
            since: p.permission.created_at,
        };
        keyed.push((key, row));
    }

    // MOD-112 M5 D11: one row per pending draft, on the proposing item and step; the target
    // rides in the text.
    for d in drafts {
        // A coordinator turn's draft (MOD-136 M2 S6) has no item: empty key parts and `item: None`
        // sort it first in its project beside the turn's permission rows, and its key is
        // `<slug> coordinator`.
        let (key_prefix, key_number, item, display_key) = match &d.proposer {
            WaitingSubject::Item {
                item,
                item_key,
                key_prefix,
                key_number,
            } => (
                key_prefix.as_str(),
                *key_number,
                Some(*item),
                keys.display(d.project, item_key),
            ),
            WaitingSubject::Coordinator(_) => ("", 0, None, keys.coordinator(d.project)),
        };
        let reason = match d.subject {
            DraftSubject::Item => WaitingReason::Draft(d.draft),
            DraftSubject::Requirement { .. } => WaitingReason::RequirementDraft(d.draft),
        };
        let key = RowKey {
            project: project_at(d.project),
            key_prefix,
            key_number,
            item,
            run_missing: false,
            run: Some((d.run_queued_at, d.run_id)),
            step_missing: false,
            step: Some((d.step_position, d.step_attempt, d.step_fanout_index)),
            reason,
        };
        let row = WaitingRow {
            subject: d.proposer.clone(),
            project: d.project,
            display_key,
            run: Some(d.run_id),
            step: Some(d.step_id),
            step_label: slot_label(
                &d.phase_name,
                d.step_position,
                d.step_attempt,
                d.step_fanout_index,
                d.step_fanned,
            ),
            reason,
            text: draft_text(d),
            since: d.created_at,
        };
        keyed.push((key, row));
    }

    // MOD-154 D7: one row per pending status request, on its proposing run and optional step;
    // excludes run ownership so `working` is unaffected.
    for sr in status_requests {
        let step_tuple = sr
            .step_id
            .and_then(|_| Some((sr.step_position?, sr.step_attempt?, sr.step_fanout_index?)));
        let step_label = match step_tuple {
            Some((pos, attempt, fanout)) => {
                slot_label(&sr.phase_name, pos, attempt, fanout, sr.step_fanned)
            }
            None => String::new(),
        };
        let reason = WaitingReason::StatusRequest(sr.request);
        let key = RowKey {
            project: project_at(sr.project),
            key_prefix: sr.key_prefix.as_str(),
            key_number: sr.key_number,
            item: Some(sr.item),
            run_missing: false,
            run: Some((sr.run_queued_at, sr.run_id)),
            step_missing: step_tuple.is_none(),
            step: step_tuple,
            reason,
        };
        let row = WaitingRow {
            subject: WaitingSubject::Item {
                item: sr.item,
                item_key: sr.item_key.clone(),
                key_prefix: sr.key_prefix.clone(),
                key_number: sr.key_number,
            },
            project: sr.project,
            display_key: keys.display(sr.project, &sr.item_key),
            run: Some(sr.run_id),
            step: sr.step_id,
            step_label,
            reason,
            text: status_request_text(sr),
            since: sr.created_at,
        };
        keyed.push((key, row));
    }

    // The row's text is the last tie-break (two permissions on one step), read from the row
    // rather than cloned into the key.
    keyed.sort_by(|(a, a_row), (b, b_row)| a.cmp(b).then_with(|| a_row.text.cmp(&b_row.text)));
    let rows: Vec<WaitingRow> = keyed.into_iter().map(|(_, row)| row).collect();
    // Plan D5, blueprint H-19: a run owning several rows counts once; `saturating_sub` also
    // absorbs the race between `active_runs` and the candidate read. A `landing` or `close-out`
    // row's run is `done`, never one of the active runs counted (MOD-133 M2 E4, MOD-135 S2). A
    // `draft` or `status_request` row does not own its run either: an agent still running after
    // it proposed is working (MOD-112 M5 D11, MOD-154 D7). A coordinator row owns none: its run
    // is no active run (MOD-136 S5, S9).
    let owning = rows
        .iter()
        .filter(|row| row.item().is_some())
        .filter(|row| {
            !matches!(
                row.reason,
                WaitingReason::Landing
                    | WaitingReason::CloseOut
                    | WaitingReason::Draft(_)
                    | WaitingReason::RequirementDraft(_)
                    | WaitingReason::StatusRequest(_)
            )
        })
        .filter_map(|row| row.run)
        .collect::<BTreeSet<_>>()
        .len();
    WaitingView {
        working: active.saturating_sub(owning),
        rows,
        permissions_known: permissions.is_some(),
        offline: false,
    }
}

/// MOD-154 D7: a `status request` row's text: `request {status}[ ({resolution})]: {single-line reason}`.
fn status_request_text(req: &WaitingStatusRequest) -> String {
    let reason = req.reason.split_whitespace().collect::<Vec<_>>().join(" ");
    match req.resolution {
        Some(res) => format!("request {} ({res}): {reason}", req.requested_status),
        None => format!("request {}: {reason}", req.requested_status),
    }
}

/// A `draft` row's text (MOD-112 M5 D11): `draft:7 · <target slug> · <kind prefix, or "?" once
/// the kind is deleted> · <title on one line>`. A requirement draft's (MOD-118 M4 D11) is
/// `draft:9 · <owner slug> · <what> · <why's first line>`, `<what>` being `new in <place>`,
/// `amend <place>`, `withdraw <place>` or `split <place>`; the owner of a workspace's own
/// requirement is its scope row, whose slug is `@<workspace>`.
fn draft_text(draft: &WaitingDraft) -> String {
    let title = draft.title.split_whitespace().collect::<Vec<_>>().join(" ");
    match &draft.subject {
        DraftSubject::Item => format!(
            "{} · {} · {} · {title}",
            draft.draft,
            draft.target_slug,
            draft.kind_prefix.as_deref().unwrap_or("?"),
        ),
        DraftSubject::Requirement { op, place } => {
            let what = match op {
                RequirementDraftOp::New => format!("new in {place}"),
                RequirementDraftOp::Amend => format!("amend {place}"),
                RequirementDraftOp::Withdraw => format!("withdraw {place}"),
                RequirementDraftOp::Split => format!("split {place}"),
            };
            format!("{} · {} · {what} · {title}", draft.draft, draft.target_slug)
        }
    }
}

/// A row's place in the list: plan D9 (project position, item key, run creation, step position),
/// then blueprint E8's ties — inside an item, rows with a run before the Reopen row; inside a run,
/// step rows before its Unblock row; then the reason (plan D3 order) and, outside the key, the
/// row's text. Borrowed from the candidate and permission rows, so building a key clones nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RowKey<'a> {
    /// The project's position in `scope.project_ids`; `usize::MAX` when absent.
    project: usize,
    /// Byte order (`str`'s `Ord`), so the order does not depend on a collation.
    key_prefix: &'a str,
    /// By number, so `FEAT-2` sorts before `FEAT-10`.
    key_number: i32,
    /// `None` (a coordinator row, MOD-136 S9) sorts before every item; its key parts are empty too.
    item: Option<ItemId>,
    /// `false` first: rows with a run before the item's Reopen row.
    run_missing: bool,
    /// `(queued_at, id)` ascending: plan D9's run creation.
    run: Option<(DateTime<Utc>, RunId)>,
    /// `false` first: a run's step rows before its Unblock row.
    step_missing: bool,
    /// `(position, attempt, fanout_index)`.
    step: Option<(i32, i32, i32)>,
    reason: WaitingReason,
}

/// `phase p.a`, then `/i` in a fan-out slot and `/j` for its judge (the Runs pane's slot column,
/// MOD-69 blueprint E7).
fn slot_label(phase: &str, position: i32, attempt: i32, fanout_index: i32, fanned: bool) -> String {
    let at = format!("{phase} {position}.{attempt}");
    match (fanned, fanout_index) {
        (false, _) => at,
        (true, -1) => format!("{at}/j"),
        (true, index) => format!("{at}/{index}"),
    }
}

/// [`slot_label`] of a step among its run's steps: a slot is fanned when a step at the same
/// `(position, attempt)` has a non-zero `fanout_index`.
fn label_of(step: &RunStep, steps: &[RunStep]) -> String {
    let fanned = steps.iter().any(|sibling| {
        sibling.position == step.position
            && sibling.attempt == step.attempt
            && sibling.fanout_index != 0
    });
    slot_label(
        &step.phase_name,
        step.position,
        step.attempt,
        step.fanout_index,
        fanned,
    )
}

/// Blueprint D212 (review H3): `Ok` unless a chat of this process is live on one of `steps` — the
/// steps of one run — and then `ChatLive(Some)` naming it (D185 allows one live chat per process,
/// so there is at most one).
///
/// The one admission for the verbs that would move a run under its chat ([`moves_the_run`]): the
/// worker refuses them with it inside their task, and [`verdicts`] greys the same keys with it
/// (D182, D184). Keyed on the run, not the named step: a group retry retires every member of the
/// slot and a selection resolves it, whichever step the chat is on.
///
/// # Errors
/// [`EngineError::ChatLive`] naming the step being chatted with.
pub(crate) fn chat_free(steps: &[RunStep], live: &LiveChats) -> Result<(), EngineError> {
    match steps.iter().find(|step| live.contains(step.id)) {
        Some(step) => Err(EngineError::ChatLive {
            step: Some(step.id),
        }),
        None => Ok(()),
    }
}

/// D212: the verbs [`chat_free`] admits — approve and reject (`AnswerGate`), retry, select and
/// cancel. A cancel is refused rather than ending the chat: the loop, not this runtime, owns it.
pub(crate) const fn moves_the_run(command: &Command) -> bool {
    matches!(
        command,
        Command::AnswerGate { .. }
            | Command::RetryStep { .. }
            | Command::SelectFanout { .. }
            | Command::CancelRun { .. }
    )
}

/// Every step verdict of a run whose snapshot (or phase) could not be read: that sentence.
fn refused_step(refusal: &str) -> StepActions {
    let refused = || Err(refusal.to_owned());
    StepActions {
        approve: refused(),
        reject: refused(),
        retry: refused(),
        promote: refused(),
        accept: refused(),
        select: refused(),
        open: Err(refusal.to_owned()),
    }
}

/// The step `step` is not a fan-out candidate, so it has nothing to select.
fn not_a_candidate(step: StepId) -> String {
    format!("step {step} is not a fan-out candidate")
}

/// The newest head of `kind` produced by `step` — the engine's `output_of` rule — or the sentence
/// that says there is none.
fn newest_output(heads: &[DocumentHead], kind: &str, step: StepId) -> Result<DocumentId, String> {
    heads
        .iter()
        .filter(|head| head.kind == kind && head.produced_by_step_id == Some(step))
        .max_by_key(|head| head.version)
        .map(|head| head.id)
        .ok_or_else(|| format!("step {step} produced no `{kind}` document"))
}

/// Blueprint D203: the producer of a step's output document, behind the progress sink. Production
/// has none — MOD-11's `document_write` writes documents (R-50) — and a test answers with one.
pub trait StepAuthor: Send + Sync + core::fmt::Debug {
    /// The document `step` produced, if any.
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument>;
}

/// D172, D203: `after_done` publishes `SessionDone` for the item and, in a test, writes the step's
/// output document. Production `author` is `None` (MOD-11 writes documents; R-50).
///
/// MOD-41 plan D7: `S` is the host's store ([`WorkerHost::Store`](htui_core::store::WorkerHost)).
/// MOD-11 T6 (closes MOD-41 D5): the author's write is fenced by the walk's lease, `owner`, like
/// every other write of the walk; a lost lease answers `Fenced` and writes nothing (H-22).
#[derive(Debug, Clone)]
pub struct ProgressSink<S> {
    pub(crate) publisher: Arc<dyn Publish>,
    pub(crate) writer: S,
    pub(crate) author: Option<Arc<dyn StepAuthor>>,
    /// The runtime's `claim_run` owner: the fence the author's write is made under.
    pub(crate) owner: Uuid,
}

impl<S: htui_core::store::WorkerStore> SessionSink for ProgressSink<S> {
    fn started(&self, item: ItemId, run: RunId, _step: StepId) {
        self.publisher.publish(&RunFrame {
            item,
            run: Some(run),
            kind: FrameKind::Changed,
        });
    }

    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        _key: &SessionKey<'_>,
        _done: &DoneEvent,
    ) -> Result<(), StoreError> {
        if let Some(author) = &self.author
            && let Some(document) = author.document(item, step, phase)
        {
            htui_core::store::WorkerStore::write_step_document(
                &self.writer,
                StepFence::Lease(self.owner),
                document,
            )
            .await?;
        }
        self.publisher.publish(&RunFrame {
            item,
            run: Some(step.run_id),
            kind: FrameKind::SessionDone { step: step.id },
        });
        Ok(())
    }
}

/// A driver the registry refused: `start` answers that refusal, which the walk fails as a spawn
/// failure under every gate. `DriverError` is `Clone`.
#[derive(Debug)]
pub(crate) struct RefusedDriver(pub(crate) DriverError);

impl AgentDriver for RefusedDriver {
    fn name(&self) -> &str {
        "refused"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }

    fn start<'a>(
        &'a self,
        _spec: SessionSpec,
        _prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        let refusal = self.0.clone();
        Box::pin(async move { Err(refusal) })
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, Utc};
    use htui_core::fixtures::{demo_at, demo_data, ids};
    use htui_core::model::{
        BoxId, COLLECT_KEY, COLLECT_POSITION, CloseOutWaiting, CollectState, CoordinatorOwner,
        GateOutcome, GraphSnapshot, IntegrateMode, Item, ItemId, ItemState, KeyQualifier,
        PermissionId, PermissionStatus, ProjectId, RefusedLanding, RelaySessionId, RepoId, Run,
        RunCollect, RunId, RunMode, RunStatus, RunStep, Scope, Status, StepId, StepPermission,
        StepRole, StepStatus, TargetId, WaitingCandidate, WaitingCollect, WaitingPermission,
        WaitingSubject, latest_graph_run,
    };
    use htui_core::model::{
        DraftId, DraftRef, DraftSubject, RequirementDraftOp, Resolution, StatusRequestId,
        WaitingDraft, WaitingStatusRequest,
    };
    use htui_core::store::{MemStore, ReadStore as _, StoreError, WriteStore as _};
    use htui_orch::conformance::Orchestrate as _;
    use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
    use htui_orch::{Clock as _, Command, CommandOutcome, EngineError, GateAnswer, UnblockCase};

    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::{
        CLOSE_OUT_TEXT, COLLECT_LABEL, COLLECT_TEXT, CollectAsk, Enabled, FOLLOW_TEXT, GATE_TEXT,
        ItemActions, LANDING_HINT, LiveChats, PERMISSION_TEXT, REOPEN_TEXT, RESUME_TEXT,
        SELECTION_TEXT, WaitingReason, WaitingRow, WaitingView, collect_text, refuse_offline,
        selectable_slots, unblock_case, verdicts, waiting,
    };
    use std::collections::BTreeSet;

    /// MOD-106 (C13): a collect question over a repo archived since its run still names it: the
    /// name map reads `repos_with_archived`, not the live `repos`.
    #[tokio::test]
    async fn an_archived_repos_name_still_renders() {
        use htui_core::model::{NewRepo, Vcs};

        let store = MemStore::demo();
        let repo = |name: &str| NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            vcs: Vcs::Git,
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
        };
        store.create_repo(repo("core")).await.expect("core");
        let old = store.create_repo(repo("old")).await.expect("old");
        store
            .archive_repo(old.id, old.updated_at, None)
            .await
            .expect("archive old");
        let names = super::repo_names(&store, ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(
            super::repo_name(&names, old.id),
            "old",
            "the archived repo keeps its name"
        );
    }

    /// [`verdicts`]' `u` for `item`, over the rows [`super::actions`] reads.
    async fn unblock_verdict(store: &MemStore, item: ItemId) -> Enabled {
        let read = "MemStore never fails a read";
        let row = store.item(item).await.expect(read).expect("a seeded item");
        let heads = store.documents(item).await.expect(read);
        let mut runs = Vec::new();
        for summary in store.runs(item).await.expect(read) {
            let run = store
                .run(summary.id)
                .await
                .expect(read)
                .expect("a listed run");
            let steps = store.run_steps(run.id).await.expect(read);
            runs.push((run, steps));
        }
        verdicts(&row, &runs, &heads, &LiveChats::default(), None).unblock
    }

    /// `FEAT-3` freed of its seeded `RUN_2` and started: the walk parks at `prd`'s gate.
    async fn started(orch: &FakeOrchestrator) -> RunId {
        orch.store()
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock().now())
            .await
            .expect("the seeded run is queued and cancellable");
        let outcome = orch
            .dispatch(Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: None,
                on: None,
            })
            .await
            .expect("the walk starts");
        let CommandOutcome::Started { run, .. } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        run
    }

    /// A publisher that drops every frame.
    #[derive(Debug)]
    struct Silent;

    impl crate::address::Publish for Silent {
        fn publish(&self, _frame: &crate::RunFrame) {}
    }

    /// The test author: one document of the phase's kind for the step.
    #[derive(Debug)]
    struct Author;

    impl super::StepAuthor for Author {
        fn document(
            &self,
            item: ItemId,
            step: &RunStep,
            phase: &htui_core::model::SnapshotPhase,
        ) -> Option<htui_core::model::NewDocument> {
            Some(htui_core::model::NewDocument {
                id: htui_core::model::DocumentId::new(),
                item_id: item,
                kind: phase.output_kind.clone(),
                title: phase.output_kind.clone(),
                body: "authored".to_owned(),
                produced_by_step_id: Some(step.id),
                created_by: ids::USER,
                created_at: Utc::now(),
            })
        }
    }

    /// MOD-11 T6 (closes MOD-41 D5, H-22): the sink's write is fenced by the walk's lease — a
    /// sink whose owner does not hold the run's lease writes nothing and answers `Fenced`; the
    /// holder's lands.
    #[tokio::test]
    async fn the_sink_writes_under_the_walks_fence() {
        use htui_orch::SessionSink as _;

        let orch = FakeOrchestrator::demo();
        let run = started(&orch).await;
        let row = orch.store().run(run).await.expect("read").expect("the run");
        let steps = orch.store().run_steps(run).await.expect("MemStore reads");
        let prd = steps[0].clone();
        let phase = htui_orch::phase_at(
            run,
            &htui_orch::snapshot_of(&row).expect("the snapshot decodes"),
            prd.position,
        )
        .expect("the snapshot names prd");
        let owner = Uuid::now_v7();
        assert!(
            orch.store()
                .take_lease(run, orch.box_id(), owner, chrono::TimeDelta::minutes(5))
                .await
                .expect("the take answers"),
            "the parked run's lease is free"
        );
        let key = htui_orch::SessionKey::of(&prd);
        let done = htui_agent::event::DoneEvent {
            stop_reason: htui_agent::event::StopReason::EndTurn,
        };
        let sink = |owner| super::ProgressSink {
            publisher: std::sync::Arc::new(Silent),
            writer: orch.store().clone(),
            author: Some(std::sync::Arc::new(Author) as std::sync::Arc<dyn super::StepAuthor>),
            owner,
        };
        let count = || async {
            orch.store()
                .documents(ids::HTUI_FEAT_3)
                .await
                .expect("MemStore reads")
                .iter()
                .filter(|head| head.produced_by_step_id == Some(prd.id))
                .count()
        };
        let before = count().await;

        let stranger = sink(Uuid::now_v7())
            .after_done(ids::HTUI_FEAT_3, &prd, &phase, &key, &done)
            .await;
        assert!(
            matches!(stranger, Err(StoreError::Fenced { .. })),
            "{stranger:?}"
        );
        assert_eq!(count().await, before, "nothing written");

        sink(owner)
            .after_done(ids::HTUI_FEAT_3, &prd, &phase, &key, &done)
            .await
            .expect("the holder's write lands");
        assert_eq!(count().await, before + 1);
    }

    /// MOD-37 R-31 (review L2): `u` is enabled over a rejection a crash left parked (the run
    /// `awaiting_approval`, its latest step `failed` + `rejected`), which `verdicts` tells by
    /// `status::resumable` over the run's steps, while a real gate over the same run is refused.
    #[tokio::test]
    async fn unblock_is_enabled_over_a_crashed_rejection() {
        let orch = FakeOrchestrator::demo();
        let run = started(&orch).await;
        let steps = orch.store().run_steps(run).await.expect("MemStore reads");
        let [prd] = &steps[..] else {
            panic!("the walk parked `prd` alone: {steps:?}");
        };
        assert_eq!(prd.status, StepStatus::AwaitingApproval);
        assert!(
            unblock_verdict(orch.store(), ids::HTUI_FEAT_3)
                .await
                .is_err_and(|why| why.contains("parked at a gate")),
            "a real gate is answered, not unblocked"
        );

        assert!(
            orch.store()
                .answer_gate(
                    prd.id,
                    GateOutcome::Rejected,
                    Some("not like this".to_owned()),
                    orch.clock().now()
                )
                .await
                .expect("MemStore takes the answer"),
            "the rejection's first write landed and its unpark did not"
        );
        assert_eq!(
            orch.store()
                .run(run)
                .await
                .expect("read")
                .map(|row| row.status),
            Some(RunStatus::AwaitingApproval)
        );
        assert_eq!(
            unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
            Ok(()),
            "a crashed rejection is resumable"
        );
    }

    /// MOD-37 milestone 2, maintainer-accepted (review L2): a review loop that escalated, once
    /// `u` has followed the run, rests on the rows a crashed rejection leaves, so `u` stays
    /// enabled (it resumes, re-runs the loop and escalates again) rather than naming the gate.
    #[tokio::test]
    async fn unblock_is_enabled_over_a_followed_escalation() {
        let orch = FakeOrchestrator::demo();
        orch.script("review", 1, ScriptedStep::review("approve", "first"));
        orch.script("review", 2, ScriptedStep::review("approve", "second"));
        let run = started(&orch).await;

        // Approve every parked step and reject each review; the second rejection escalates.
        let mut rejections = 0;
        while rejections < 2 {
            let steps = orch.store().run_steps(run).await.expect("MemStore reads");
            let step = steps
                .iter()
                .find(|step| step.status == StepStatus::AwaitingApproval)
                .expect("a parked step");
            let answer = if step.phase_name == "review" {
                rejections += 1;
                GateAnswer::Rejected {
                    note: "no tests".to_owned(),
                }
            } else {
                GateAnswer::Approved
            };
            orch.dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer,
            })
            .await
            .expect("the gate takes the answer");
        }
        let item = || async {
            orch.store()
                .item(ids::HTUI_FEAT_3)
                .await
                .expect("MemStore reads")
                .expect("seeded")
                .status
        };
        assert_eq!(item().await, Status::Blocked, "the loop escalated");
        assert_eq!(
            unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
            Ok(()),
            "`FollowRun`"
        );

        let followed = orch
            .dispatch(Command::Unblock {
                item: ids::HTUI_FEAT_3,
            })
            .await
            .expect("a blocked item follows its parked run");
        assert!(
            matches!(
                followed,
                CommandOutcome::Unblocked {
                    case: UnblockCase::FollowRun(id),
                    rest: None,
                    ..
                } if id == run
            ),
            "{followed:?}"
        );
        assert_eq!(item().await, Status::Open, "`FollowRun` reopens the item");
        let runs = orch
            .store()
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore reads");
        assert_eq!(
            ItemState::of(
                item().await,
                latest_graph_run(&runs).map(|summary| summary.status)
            ),
            ItemState::NeedsYou,
            "its parked run is the item's state"
        );
        assert_eq!(
            unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
            Ok(()),
            "the followed escalation reads as a crashed rejection and is resumed"
        );
    }

    // MOD-69 T2: the waiting-on-you classifier over hand-built rows, no store (blueprint §3.6).

    /// The demo `FEAT` graph's phases by position, as `RUN_1`'s snapshot holds them.
    const PHASES: [&str; 4] = ["prd", "plan", "implement", "review"];

    /// The demo `feature` snapshot (`RUN_1`'s) with phase 0's `fan_out` set: 1 = no slot, 2 = a slot.
    fn snapshot(fan_out: i32) -> Value {
        let mut graph: GraphSnapshot = serde_json::from_value(
            demo_data()
                .runs
                .into_iter()
                .find(|run| run.id == ids::RUN_1)
                .and_then(|run| run.graph_snapshot)
                .expect("RUN_1 carries a snapshot"),
        )
        .expect("the demo snapshot decodes");
        graph.phases[0].fan_out = fan_out;
        serde_json::to_value(graph).expect("it encodes")
    }

    /// `item`'s subject, as a row over it reads it (MOD-136 S7).
    fn item_subject(item: &Item) -> WaitingSubject {
        WaitingSubject::Item {
            item: item.id,
            item_key: item.key.clone(),
            key_prefix: item.key_prefix.clone(),
            key_number: item.key_number,
        }
    }

    /// The demo `FEAT-2` row as `prefix-number` of `project`, at `status`, with an id of its own.
    fn item(prefix: &str, number: i32, project: ProjectId, status: Status) -> Item {
        let mut item = demo_data()
            .items
            .into_iter()
            .find(|item| item.id == ids::HTUI_FEAT_2)
            .expect("the demo holds FEAT-2");
        item.id = ItemId::new();
        item.project_id = project;
        item.key_prefix = prefix.to_owned();
        item.key_number = number;
        item.key = format!("{prefix}-{number}");
        item.status = status;
        item
    }

    /// The demo `RUN_2` row as run `n` of `item`, queued at day 2, `hour`.
    fn run(n: u128, item: &Item, status: RunStatus, snapshot: Option<Value>, hour: i64) -> Run {
        let mut run = demo_data()
            .runs
            .into_iter()
            .find(|run| run.id == ids::RUN_2)
            .expect("the demo holds RUN_2");
        run.id = RunId::from_uuid(Uuid::from_u128(n));
        run.item_id = Some(item.id);
        run.project_id = item.project_id;
        run.status = status;
        run.graph_snapshot = snapshot;
        run.queued_at = demo_at(2, hour);
        run
    }

    /// A parked run over the `fan_out` snapshot.
    fn parked(n: u128, item: &Item, fan_out: i32, hour: i64) -> Run {
        run(
            n,
            item,
            RunStatus::AwaitingApproval,
            Some(snapshot(fan_out)),
            hour,
        )
    }

    /// The demo `STEP_R2_PRD` row as step `n` of `run` at `(position, attempt, fanout_index)`.
    fn step(
        n: u128,
        run: &Run,
        (position, attempt, fanout): (i32, i32, i32),
        status: StepStatus,
    ) -> RunStep {
        let mut step = demo_data()
            .steps
            .into_iter()
            .find(|step| step.id == ids::STEP_R2_PRD)
            .expect("the demo holds STEP_R2_PRD");
        step.id = StepId::from_uuid(Uuid::from_u128(n));
        step.run_id = run.id;
        step.position = position;
        step.attempt = attempt;
        step.fanout_index = fanout;
        step.phase_name = PHASES[usize::try_from(position).expect("a demo position")].to_owned();
        step.status = status;
        step
    }

    /// `step`, rejected at its gate: `failed` + `rejected`.
    fn rejected(mut step: RunStep) -> RunStep {
        step.gate_outcome = Some(GateOutcome::Rejected);
        step.gate_note = Some("not like this".to_owned());
        step
    }

    fn scope(projects: &[ProjectId]) -> Scope {
        Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: projects.to_vec(),
        }
    }

    /// An open permission request of `step`, created `created_minute` minutes into day 2.
    fn permission(
        item: &Item,
        run: &Run,
        step: &RunStep,
        summary: Option<&str>,
        created_minute: i64,
    ) -> WaitingPermission {
        WaitingPermission {
            subject: WaitingSubject::Item {
                item: item.id,
                item_key: item.key.clone(),
                key_prefix: item.key_prefix.clone(),
                key_number: item.key_number,
            },
            project: item.project_id,
            run_queued_at: run.queued_at,
            step_position: step.position,
            step_attempt: step.attempt,
            step_fanout_index: step.fanout_index,
            step_fanned: step.fanout_index != 0,
            phase_name: step.phase_name.clone(),
            permission: StepPermission {
                id: PermissionId::new(),
                run_id: run.id,
                run_step_id: step.id,
                session: RelaySessionId::new(),
                request_id: format!("req-{created_minute}"),
                tool_call_id: None,
                summary: summary.map(str::to_owned),
                options: vec![],
                status: PermissionStatus::Pending,
                option_id: None,
                answered_by: None,
                answered_box: None,
                created_at: demo_at(2, 0) + Duration::minutes(created_minute),
                answered_at: None,
                resolved_at: None,
            },
        }
    }

    fn candidate(item: &Item, runs: Vec<(Run, Vec<RunStep>)>) -> WaitingCandidate {
        WaitingCandidate {
            item: item.clone(),
            runs,
            refused: Vec::new(),
            collects: Vec::new(),
            close_out: None,
        }
    }

    /// `verdicts` over the candidate as the list reads it: no heads, no live chat, and its
    /// refused landing's run (MOD-133 M2 E6).
    fn verdict(candidate: &WaitingCandidate) -> ItemActions {
        verdicts(
            &candidate.item,
            &candidate.runs,
            &[],
            &LiveChats::default(),
            refused_run(candidate),
        )
    }

    /// The run of `candidate`'s refused landing, as the waiting list reads it.
    fn refused_run(candidate: &WaitingCandidate) -> Option<RunId> {
        candidate.refused.first().map(|record| record.run)
    }

    /// The list of one `htui` candidate, online with no permission, under two active runs.
    fn one(candidate: &WaitingCandidate) -> WaitingView {
        waiting(
            &scope(&[ids::PROJECT_HTUI]),
            2,
            std::slice::from_ref(candidate),
            Some(&[]),
            &[],
            &[],
            &KeyQualifier::default(),
        )
    }

    /// The row the list holds for `candidate` at `run`/`step`.
    fn row(
        candidate: &WaitingCandidate,
        run: Option<RunId>,
        step: Option<StepId>,
        step_label: &str,
        reason: WaitingReason,
        text: &str,
    ) -> WaitingRow {
        WaitingRow {
            subject: item_subject(&candidate.item),
            project: candidate.item.project_id,
            display_key: candidate.item.key.clone(),
            run,
            step,
            step_label: step_label.to_owned(),
            reason,
            text: text.to_owned(),
            since: expected_since(candidate, run, step, reason),
        }
    }

    /// MOD-92 D5's `since` for a row of `candidate` that is not a permission, read from the run
    /// and step the row names. The per-reason `*_is_since_*` cases pin the rule independently.
    fn expected_since(
        candidate: &WaitingCandidate,
        run: Option<RunId>,
        step: Option<StepId>,
        reason: WaitingReason,
    ) -> DateTime<Utc> {
        if reason == WaitingReason::Landing {
            return candidate
                .refused
                .iter()
                .map(|record| record.since)
                .max()
                .expect("a landing row's candidate holds a refusal");
        }
        if reason == WaitingReason::CloseOut {
            return candidate
                .close_out
                .expect("a close-out row's candidate holds its close-out")
                .since;
        }
        let run = run.map(|id| {
            candidate
                .runs
                .iter()
                .map(|(run, _)| run)
                .find(|run| run.id == id)
                .expect("the row's run is the candidate's")
        });
        let step = step.map(|id| {
            candidate
                .runs
                .iter()
                .flat_map(|(_, steps)| steps)
                .find(|step| step.id == id)
                .expect("the row's step is the candidate's")
        });
        match (reason, run, step) {
            (
                WaitingReason::Gate | WaitingReason::JudgeFailed | WaitingReason::Collect,
                _,
                Some(step),
            ) => step.updated_at,
            (
                WaitingReason::Selection | WaitingReason::Unblock | WaitingReason::Interrupted,
                Some(run),
                _,
            ) => run.updated_at,
            (WaitingReason::Unblock, None, _) => candidate.item.updated_at,
            (WaitingReason::Draft(draft) | WaitingReason::RequirementDraft(draft), _, _) => {
                panic!("{draft} is no candidate's row: its since is the draft's `created_at`")
            }
            (WaitingReason::StatusRequest(req), _, _) => {
                panic!("{req} is no candidate's row: its since is the request's `created_at`")
            }
            _ => panic!("no D5 rule for a {reason:?} row over {run:?} and {step:?}"),
        }
    }

    /// MOD-133 M2 E4: an `open` item whose latest graph run (`done`, not among its active runs)
    /// had two repos' landings refused, by repo name.
    fn landing_refused() -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let done = run(9, &item, RunStatus::Done, Some(snapshot(1)), 1);
        let record = |repo: &str, target: &str, refusal: &str, hour| RefusedLanding {
            run: done.id,
            repo: RepoId::new(),
            repo_name: repo.to_owned(),
            mode: IntegrateMode::Push,
            target_branch: target.to_owned(),
            refusal: refusal.to_owned(),
            since: demo_at(2, hour),
            run_queued_at: done.queued_at,
        };
        let mut candidate = candidate(&item, Vec::new());
        candidate.refused = vec![
            record("api", "main", "non_fast_forward: main moved", 9),
            record("web", "release", "not_on_target: release lacks the work", 8),
        ];
        candidate
    }

    /// MOD-135 S2: an `open` item whose latest graph run (`done`, not among its active runs) is
    /// settled, so it waits for its close-out, since day 2 09:00.
    fn close_out_waiting() -> WaitingCandidate {
        let item = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
        let done = run(9, &item, RunStatus::Done, Some(snapshot(1)), 1);
        let mut candidate = candidate(&item, Vec::new());
        candidate.close_out = Some(CloseOutWaiting {
            run: done.id,
            run_queued_at: done.queued_at,
            since: demo_at(2, 9),
        });
        candidate
    }

    /// An escalated item: `blocked` over a parked run whose `plan` was rejected.
    fn escalation() -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
        let run = parked(1, &item, 1, 1);
        let steps = vec![
            step(1, &run, (0, 1, 0), StepStatus::Done),
            rejected(step(2, &run, (1, 1, 0), StepStatus::Failed)),
        ];
        candidate(&item, vec![(run, steps)])
    }

    /// A rejection a crash left parked: the item `open`, its run `awaiting_approval` over
    /// `failed` + `rejected`.
    fn crashed_rejection() -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = parked(1, &item, 1, 1);
        let steps = vec![rejected(step(1, &run, (0, 1, 0), StepStatus::Failed))];
        candidate(&item, vec![(run, steps)])
    }

    /// A `blocked` item with no run.
    fn reopen() -> WaitingCandidate {
        candidate(
            &item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked),
            Vec::new(),
        )
    }

    /// An item at `status` over a run parked at `prd`'s gate.
    fn over_a_gate(status: Status) -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, status);
        let run = parked(1, &item, 1, 1);
        let steps = vec![step(1, &run, (0, 1, 0), StepStatus::AwaitingApproval)];
        candidate(&item, vec![(run, steps)])
    }

    /// A parked fan-out slot at `prd`: two `done` candidates and, when given, a `failed` judge
    /// with that outcome and note.
    fn slot(judge: Option<(Option<GateOutcome>, &str)>) -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = parked(1, &item, 2, 1);
        let mut steps = vec![
            step(1, &run, (0, 1, 0), StepStatus::Done),
            step(2, &run, (0, 1, 1), StepStatus::Done),
        ];
        if let Some((outcome, note)) = judge {
            let mut judge = step(3, &run, (0, 1, -1), StepStatus::Failed);
            judge.gate_outcome = outcome;
            judge.gate_note = Some(note.to_owned());
            steps.push(judge);
        }
        candidate(&item, vec![(run, steps)])
    }

    /// A run the engine's `park_interrupted` left (engine.rs `settle_failed`/`reset_interrupted`):
    /// the item `open`, its run `awaiting_approval`, `prd` done at position 0, `plan` at
    /// position 1 `failed` with no gate outcome and the note `note`.
    fn interrupted_park(note: Option<&str>) -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = parked(1, &item, 1, 1);
        let mut plan = step(2, &run, (1, 1, 0), StepStatus::Failed);
        plan.gate_note = note.map(str::to_owned);
        let steps = vec![step(1, &run, (0, 1, 0), StepStatus::Done), plan];
        candidate(&item, vec![(run, steps)])
    }

    /// A parked run whose snapshot does not decode, over `steps(run)`.
    fn undecodable(steps: impl FnOnce(&Run) -> Vec<RunStep>) -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
        let run = run(
            1,
            &item,
            RunStatus::AwaitingApproval,
            Some(json!({ "v": 999 })),
            1,
        );
        let steps = steps(&run);
        candidate(&item, vec![(run, steps)])
    }

    /// `run` driven (MOD-132 M2 P1): a target it names, driven by another box.
    fn driven(mut run: Run) -> Run {
        run.target_id = Some(TargetId::from_uuid(Uuid::from_u128(0x7a)));
        run.executing_box_id = Some(BoxId::from_uuid(Uuid::from_u128(0xd1)));
        run
    }

    /// Step `n` of `run`: its `collect` stage row at `status`.
    fn collect_stage(n: u128, run: &Run, status: StepStatus) -> RunStep {
        let mut stage = step(n, run, (0, 1, 0), status);
        stage.position = COLLECT_POSITION;
        stage.role = StepRole::Stage;
        stage.node_key = Some(COLLECT_KEY.to_owned());
        stage.phase_name = COLLECT_KEY.to_owned();
        stage
    }

    /// MOD-132 M3: a driven run of an `open` item parked at its `collect` stage after its last
    /// node (every phase `done`), with no facts read.
    fn collect_parked() -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = driven(parked(1, &item, 1, 1));
        let mut steps = vec![collect_stage(9, &run, StepStatus::AwaitingApproval)];
        for position in 0..4_i32 {
            steps.push(step(
                u128::from(position.unsigned_abs()) + 1,
                &run,
                (position, 1, 0),
                StepStatus::Done,
            ));
        }
        candidate(&item, vec![(run, steps)])
    }

    /// `run`'s `run_collect` row of a repo named `repo`, at `state`.
    fn collected(run: RunId, repo: &str, state: CollectState) -> WaitingCollect {
        WaitingCollect {
            repo_name: repo.to_owned(),
            row: RunCollect {
                run_id: run,
                repo_id: RepoId::new(),
                target_dir: format!("htui-runs/{run}/{repo}"),
                run_branch: format!("htui/run/{run}"),
                base: "a".repeat(40),
                local_branch: "htui/item/FEAT-1".to_owned(),
                state,
                tip: None,
                rewritten_from: None,
                local_tip: None,
                config_paths: Vec::new(),
                refusal: None,
                consent: None,
                requested_by: None,
                requested_at: None,
                updated_at: demo_at(2, 8),
            },
        }
    }

    /// A decided slot at `prd` (winner and loser) under a parked run, with `plan`'s gate parked
    /// after it when `gate`.
    fn resolved_selection(gate: bool) -> WaitingCandidate {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = parked(1, &item, 2, 1);
        let mut winner = step(1, &run, (0, 1, 0), StepStatus::Done);
        winner.selected = Some(true);
        let mut loser = step(2, &run, (0, 1, 1), StepStatus::Superseded);
        loser.selected = Some(false);
        let mut steps = vec![winner, loser];
        if gate {
            steps.push(step(3, &run, (1, 1, 0), StepStatus::AwaitingApproval));
        }
        candidate(&item, vec![(run, steps)])
    }

    fn run_of(candidate: &WaitingCandidate) -> &Run {
        &candidate.runs[0].0
    }

    fn step_of(candidate: &WaitingCandidate, index: usize) -> &RunStep {
        &candidate.runs[0].1[index]
    }

    /// MOD-139 M2 D1 (P-20): a part row's verbs carry the engine's part sentence, a stage row's
    /// its own, never "no phase at position N".
    #[test]
    fn a_part_row_reports_its_verdicts_refused_with_the_part_sentence() {
        use htui_core::model::StepRole;
        let mut gate = over_a_gate(Status::Open);
        let planner = step_of(&gate, 0).clone();
        let mut part = step(2, run_of(&gate), (0, 1, 0), StepStatus::Pending);
        part.position = 7;
        part.role = StepRole::Part;
        part.parent_step_id = Some(planner.id);
        part.node_key = Some("prd/api".to_owned());
        let mut stage = step(3, run_of(&gate), (0, 1, 0), StepStatus::Pending);
        stage.position = -1;
        stage.role = StepRole::Stage;
        stage.node_key = Some("collect".to_owned());
        gate.runs[0].1.extend([part.clone(), stage.clone()]);
        let actions = verdict(&gate);
        let sentence = format!(
            "step {} is a part; a part is driven by its divided node",
            part.id
        );
        let verdicts = &actions.steps[&part.id];
        for refused in [
            &verdicts.approve,
            &verdicts.reject,
            &verdicts.retry,
            &verdicts.promote,
            &verdicts.accept,
            &verdicts.select,
        ] {
            assert_eq!(refused, &Err(sentence.clone()));
        }
        assert_eq!(
            actions.steps[&stage.id].retry,
            Err(format!(
                "step {} is a `stage` row; htui drives it, not an operator verb",
                stage.id
            ))
        );
    }

    #[test]
    fn a_parked_gate_without_output_is_one_gate_row() {
        let gate = over_a_gate(Status::Open);
        let step = step_of(&gate, 0);

        let view = one(&gate);

        assert_eq!(
            view.rows,
            [row(
                &gate,
                Some(run_of(&gate).id),
                Some(step.id),
                "prd 0.1",
                WaitingReason::Gate,
                GATE_TEXT
            )]
        );
        assert_eq!(view.working, 1, "two active runs, one of them owns a row");
        assert!(
            verdict(&gate).steps[&step.id].approve.is_err(),
            "approve greys without the output, and the gate still waits on a person"
        );
    }

    #[test]
    fn a_judge_failed_slot_is_a_judge_row_not_a_selection_row() {
        let slot = slot(Some((Some(GateOutcome::Rejected), "judge: tie")));
        let judge = step_of(&slot, 2);

        assert_eq!(
            one(&slot).rows,
            [row(
                &slot,
                Some(run_of(&slot).id),
                Some(judge.id),
                "prd 0.1/j",
                WaitingReason::JudgeFailed,
                "judge: tie - pick a candidate"
            )]
        );
    }

    #[test]
    fn an_interrupted_judge_is_a_judge_row() {
        let slot = slot(Some((None, "interrupted")));
        let judge = step_of(&slot, 2);

        assert_eq!(
            one(&slot).rows,
            [row(
                &slot,
                Some(run_of(&slot).id),
                Some(judge.id),
                "prd 0.1/j",
                WaitingReason::JudgeFailed,
                "interrupted - pick a candidate"
            )]
        );
    }

    #[test]
    fn an_unjudged_parked_slot_is_a_selection_row_on_its_first_candidate() {
        let slot = slot(None);
        let first = step_of(&slot, 0);

        assert_eq!(
            one(&slot).rows,
            [row(
                &slot,
                Some(run_of(&slot).id),
                Some(first.id),
                "prd 0.1/0",
                WaitingReason::Selection,
                SELECTION_TEXT
            )]
        );
        let verdict = verdict(&slot);
        assert!(
            slot.runs[0]
                .1
                .iter()
                .any(|step| verdict.steps[&step.id].select.is_ok()),
            "the pane enables `select` on the slot"
        );
    }

    #[test]
    fn a_resolved_selection_is_no_row() {
        let resolved = resolved_selection(true);

        assert_eq!(
            one(&resolved).rows,
            [row(
                &resolved,
                Some(run_of(&resolved).id),
                Some(step_of(&resolved, 2).id),
                "plan 1.1",
                WaitingReason::Gate,
                GATE_TEXT
            )]
        );

        // The run still parked with no step parked, so the slot is read: decided, it is no
        // Selection row, and only the interrupted run's Resume row is left.
        let unparked = resolved_selection(false);
        assert_eq!(
            one(&unparked).rows,
            [row(
                &unparked,
                Some(run_of(&unparked).id),
                None,
                "",
                WaitingReason::Unblock,
                RESUME_TEXT
            )]
        );
    }

    #[test]
    fn an_escalation_is_one_follow_run_row_and_no_gate_row() {
        let escalation = escalation();

        assert_eq!(
            one(&escalation).rows,
            [row(
                &escalation,
                Some(run_of(&escalation).id),
                None,
                "",
                WaitingReason::Unblock,
                FOLLOW_TEXT
            )]
        );
        assert_eq!(verdict(&escalation).unblock, Ok(()));
    }

    #[test]
    fn a_person_blocked_item_over_a_parked_gate_is_a_gate_row_and_an_unblock_row() {
        let blocked = over_a_gate(Status::Blocked);
        let run = run_of(&blocked).id;

        assert_eq!(
            one(&blocked).rows,
            [
                row(
                    &blocked,
                    Some(run),
                    Some(step_of(&blocked, 0).id),
                    "prd 0.1",
                    WaitingReason::Gate,
                    GATE_TEXT
                ),
                row(
                    &blocked,
                    Some(run),
                    None,
                    "",
                    WaitingReason::Unblock,
                    FOLLOW_TEXT
                ),
            ]
        );
    }

    #[test]
    fn an_open_item_under_a_parked_gate_is_a_gate_row_only() {
        let open = over_a_gate(Status::Open);

        assert_eq!(
            one(&open).rows,
            [row(
                &open,
                Some(run_of(&open).id),
                Some(step_of(&open, 0).id),
                "prd 0.1",
                WaitingReason::Gate,
                GATE_TEXT
            )]
        );
        assert!(verdict(&open).unblock.is_err());
    }

    #[test]
    fn a_blocked_item_with_no_run_is_a_reopen_row() {
        let reopen = reopen();

        assert_eq!(
            one(&reopen).rows,
            [row(
                &reopen,
                None,
                None,
                "",
                WaitingReason::Unblock,
                REOPEN_TEXT
            )]
        );
    }

    /// MOD-133 M2 E4: one `landing` row per run, never one per record: every refused repo in its
    /// text, then the Unblock hint; `u` retries it. Its run is the done one, which is not active,
    /// so the row takes nothing from the working count.
    #[test]
    fn a_refused_landing_is_one_landing_row_naming_every_repo() {
        let landing = landing_refused();
        let run = landing.refused[0].run;

        let view = one(&landing);
        assert_eq!(
            view.rows,
            [row(
                &landing,
                Some(run),
                None,
                "",
                WaitingReason::Landing,
                &format!(
                    "`api` (push to main): non_fast_forward: main moved; `web` (push to release): \
                     not_on_target: release lacks the work{LANDING_HINT}"
                )
            )]
        );
        assert_eq!(view.working, 2, "a done run is not a working one");
        assert_eq!(verdict(&landing).unblock, Ok(()));
        assert_eq!(
            unblock_case(&landing.item, &landing.runs, refused_run(&landing)),
            Ok(UnblockCase::RetryLanding(run))
        );
    }

    /// MOD-135 S2: a finished, settled item is one `close-out` row over its done latest graph
    /// run, with no step, since `close.since`. The run is not active, so the row takes nothing
    /// from the working count.
    #[test]
    fn a_finished_settled_item_is_one_close_out_row() {
        let finished = close_out_waiting();
        let close = finished
            .close_out
            .expect("the fixture waits for its close-out");

        let view = one(&finished);
        assert_eq!(
            view.rows,
            [row(
                &finished,
                Some(close.run),
                None,
                "",
                WaitingReason::CloseOut,
                CLOSE_OUT_TEXT
            )]
        );
        assert_eq!(view.rows[0].since, close.since);
        assert_eq!(view.rows[0].text, "finished: close it out");
        assert_eq!(WaitingReason::CloseOut.label(), "close-out");
        assert_eq!(view.working, 2, "a done run is not a working one");
    }

    /// MOD-135 S2: a `close-out` row sorts by its run's `(queued_at, id)` exactly where a
    /// `landing` row over the same done run sorts: before a newer parked run's gate though its
    /// run id is the higher, and after an earlier item's rows. Neither row's run is counted
    /// working.
    #[test]
    fn a_close_out_row_sorts_by_its_run_like_a_landing_row() {
        let ana = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
        let ana_run = parked(10, &ana, 1, 3);
        let ana_gate = step(10, &ana_run, (0, 1, 0), StepStatus::AwaitingApproval);

        let feat = item("FEAT", 2, ids::PROJECT_HTUI, Status::Open);
        // The done run is the older one but takes the higher id: a sort by run id alone fails.
        let done = run(21, &feat, RunStatus::Done, Some(snapshot(1)), 1);
        let newer = parked(20, &feat, 1, 2);
        let newer_gate = step(20, &newer, (0, 1, 0), StepStatus::AwaitingApproval);

        let gated = candidate(&ana, vec![(ana_run.clone(), vec![ana_gate])]);
        let mut closing = candidate(&feat, vec![(newer.clone(), vec![newer_gate])]);
        closing.close_out = Some(CloseOutWaiting {
            run: done.id,
            run_queued_at: done.queued_at,
            since: demo_at(2, 9),
        });
        let mut landing = candidate(&feat, vec![(newer.clone(), closing.runs[0].1.clone())]);
        landing.refused = vec![RefusedLanding {
            run: done.id,
            repo: RepoId::new(),
            repo_name: "api".to_owned(),
            mode: IntegrateMode::Push,
            target_branch: "main".to_owned(),
            refusal: "non_fast_forward: main moved".to_owned(),
            since: demo_at(2, 9),
            run_queued_at: done.queued_at,
        }];

        let keys = |last: &WaitingCandidate| {
            let candidates = [last.clone(), gated.clone()];
            let view = waiting(
                &scope(&[ids::PROJECT_HTUI]),
                2,
                &candidates,
                Some(&[]),
                &[],
                &[],
                &KeyQualifier::default(),
            );
            assert_parked_runs_own_rows(&candidates, &view);
            assert_eq!(
                view.working, 0,
                "the two parked runs own rows; the done one is not active"
            );
            view.rows
                .into_iter()
                .map(|row| (row.item_key().to_owned(), row.run, row.reason))
                .collect::<Vec<_>>()
        };
        let expected = |reason| {
            vec![
                ("ANA-1".to_owned(), Some(ana_run.id), WaitingReason::Gate),
                ("FEAT-2".to_owned(), Some(done.id), reason),
                ("FEAT-2".to_owned(), Some(newer.id), WaitingReason::Gate),
            ]
        };
        assert_eq!(keys(&landing), expected(WaitingReason::Landing));
        assert_eq!(keys(&closing), expected(WaitingReason::CloseOut));
    }

    #[test]
    fn a_crashed_rejection_is_a_resume_row() {
        let crashed = crashed_rejection();

        assert_eq!(
            one(&crashed).rows,
            [row(
                &crashed,
                Some(run_of(&crashed).id),
                None,
                "",
                WaitingReason::Unblock,
                RESUME_TEXT
            )]
        );
    }

    #[test]
    fn a_snapshot_that_does_not_decode_keeps_its_gate_row_and_loses_the_rest() {
        let undecodable =
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]);

        assert_eq!(
            one(&undecodable).rows,
            [row(
                &undecodable,
                Some(run_of(&undecodable).id),
                Some(step_of(&undecodable, 0).id),
                "prd 0.1",
                WaitingReason::Gate,
                GATE_TEXT
            )]
        );
        assert!(verdict(&undecodable).unblock.is_err());
    }

    /// MOD-69 review H1: `park_interrupted` leaves the run `awaiting_approval` over a `failed`
    /// step with no gate outcome. No gate, slot or `u` lists it, so the fallback does, on the
    /// cursor's rest step with its note.
    #[test]
    fn an_interrupted_park_is_a_row() {
        let parked = interrupted_park(Some("interrupted"));
        let view = one(&parked);

        assert_eq!(
            view.rows,
            [row(
                &parked,
                Some(run_of(&parked).id),
                Some(step_of(&parked, 1).id),
                "plan 1.1",
                WaitingReason::Interrupted,
                "interrupted"
            )]
        );
        assert_eq!(view.working, 1, "the parked run is not working");
        assert!(
            verdict(&parked).unblock.is_err(),
            "`u` refuses it: the list's row is not an Unblock row"
        );

        let not_reset = interrupted_park(Some("interrupted, tree not reset"));
        assert_eq!(one(&not_reset).rows[0].text, "interrupted, tree not reset");
        let silent = interrupted_park(None);
        assert_eq!(one(&silent).rows[0].text, super::INTERRUPTED_TEXT);
        assert_eq!(WaitingReason::Interrupted.label(), "interrupted");
    }

    /// The fallback over a run whose snapshot does not decode names the run and no step.
    #[test]
    fn an_undecodable_park_without_a_gate_is_an_interrupted_run_row() {
        let undecodable = undecodable(|run| {
            vec![
                step(1, run, (0, 1, 0), StepStatus::Done),
                step(2, run, (1, 1, 0), StepStatus::Failed),
            ]
        });

        assert_eq!(
            one(&undecodable).rows,
            [row(
                &undecodable,
                Some(run_of(&undecodable).id),
                None,
                "",
                WaitingReason::Interrupted,
                super::INTERRUPTED_TEXT
            )]
        );
    }

    // MOD-92 D5: each reason's `since` reads one row's stamp. `stamped` gives the item, the run,
    // the steps and the judge distinct stamps, so each case pins its own source.

    /// `candidate` with distinct stamps: the item at day 1 00:00, every run at day 2 05:00, every
    /// step at 06:00 and a judge at 07:00.
    fn stamped(mut candidate: WaitingCandidate) -> WaitingCandidate {
        candidate.item.updated_at = demo_at(1, 0);
        for (run, steps) in &mut candidate.runs {
            run.updated_at = demo_at(2, 5);
            for step in steps {
                step.updated_at = if step.fanout_index == -1 {
                    demo_at(2, 7)
                } else {
                    demo_at(2, 6)
                };
            }
        }
        candidate
    }

    /// Each row of `candidate`'s list as its reason, text and `since`.
    fn sinces(candidate: &WaitingCandidate) -> Vec<(WaitingReason, String, DateTime<Utc>)> {
        one(candidate)
            .rows
            .into_iter()
            .map(|row| (row.reason, row.text, row.since))
            .collect()
    }

    #[test]
    fn a_gate_row_is_since_its_steps_last_change() {
        let gate = stamped(over_a_gate(Status::Open));

        assert_eq!(
            sinces(&gate),
            [(WaitingReason::Gate, GATE_TEXT.to_owned(), demo_at(2, 6))]
        );
    }

    #[test]
    fn a_judge_failed_row_is_since_the_judges_last_change() {
        let slot = stamped(slot(Some((Some(GateOutcome::Rejected), "judge: tie"))));

        assert_eq!(
            sinces(&slot),
            [(
                WaitingReason::JudgeFailed,
                "judge: tie - pick a candidate".to_owned(),
                demo_at(2, 7)
            )]
        );
    }

    #[test]
    fn a_selection_row_is_since_its_runs_last_change() {
        let slot = stamped(slot(None));

        assert_eq!(
            sinces(&slot),
            [(
                WaitingReason::Selection,
                SELECTION_TEXT.to_owned(),
                demo_at(2, 5)
            )]
        );
    }

    #[test]
    fn an_unblock_row_over_a_run_is_since_the_runs_last_change() {
        let follow = stamped(escalation());
        assert_eq!(
            sinces(&follow),
            [(
                WaitingReason::Unblock,
                FOLLOW_TEXT.to_owned(),
                demo_at(2, 5)
            )]
        );

        let resume = stamped(crashed_rejection());
        assert_eq!(
            sinces(&resume),
            [(
                WaitingReason::Unblock,
                RESUME_TEXT.to_owned(),
                demo_at(2, 5)
            )]
        );
    }

    /// MOD-133 M2 E4: a `landing` row is since its newest refusal.
    #[test]
    fn a_landing_row_is_since_its_newest_refusal() {
        let landing = stamped(landing_refused());
        let rows = sinces(&landing);

        assert_eq!(
            rows.iter()
                .map(|(reason, _, since)| (*reason, *since))
                .collect::<Vec<_>>(),
            [(WaitingReason::Landing, demo_at(2, 9))]
        );
    }

    #[test]
    fn a_reopen_row_is_since_the_items_last_change() {
        let reopen = stamped(reopen());

        assert_eq!(
            sinces(&reopen),
            [(
                WaitingReason::Unblock,
                REOPEN_TEXT.to_owned(),
                demo_at(1, 0)
            )]
        );
    }

    #[test]
    fn an_interrupted_row_is_since_its_runs_last_change() {
        let rested = stamped(interrupted_park(Some("interrupted")));
        let view = one(&rested);
        assert!(view.rows[0].step.is_some(), "the row sits on the rest step");
        assert_eq!(
            sinces(&rested),
            [(
                WaitingReason::Interrupted,
                "interrupted".to_owned(),
                demo_at(2, 5)
            )]
        );

        let unrested = stamped(undecodable(|run| {
            vec![
                step(1, run, (0, 1, 0), StepStatus::Done),
                step(2, run, (1, 1, 0), StepStatus::Failed),
            ]
        }));
        assert_eq!(one(&unrested).rows[0].step, None, "no rest step");
        assert_eq!(
            sinces(&unrested),
            [(
                WaitingReason::Interrupted,
                super::INTERRUPTED_TEXT.to_owned(),
                demo_at(2, 5)
            )]
        );
    }

    #[test]
    fn a_permission_row_is_since_the_request_was_opened() {
        let mut item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        item.updated_at = demo_at(1, 0);
        let mut run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        run.updated_at = demo_at(2, 5);
        let mut live = step(1, &run, (0, 1, 0), StepStatus::Running);
        live.updated_at = demo_at(2, 6);
        let asked = permission(&item, &run, &live, Some("edit"), 30);

        let view = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            1,
            &[],
            Some(&[asked]),
            &[],
            &[],
            &KeyQualifier::default(),
        );

        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.rows[0].reason, WaitingReason::Permission);
        assert_eq!(view.rows[0].since, demo_at(2, 0) + Duration::minutes(30));
    }

    /// MOD-132 M3 P4: a driven run parked at its `collect` stage is one `collect` row on the
    /// stage row, never a `gate` row, and nothing else of the run is listed.
    #[test]
    fn a_parked_collect_stage_is_a_collect_row_not_a_gate_row() {
        let parked = collect_parked();
        let (run, steps) = &parked.runs[0];

        let view = one(&parked);

        // MOD-132 M3 R1: no `u` row beside it; `run_resumable` refuses a run parked at collect.
        assert_eq!(
            view.rows,
            [row(
                &parked,
                Some(run.id),
                Some(steps[0].id),
                COLLECT_LABEL,
                WaitingReason::Collect,
                COLLECT_TEXT,
            )]
        );
        assert_eq!(WaitingReason::Collect.label(), "collect");
        assert_eq!(view.working, 1, "the parked run owns its rows");
    }

    /// MOD-132 M3 P4: one clause per repo, by repo name, for every state, naming a rewrite and
    /// the host-executing paths, each path escaped.
    #[test]
    fn collect_text_names_each_repo_state() {
        let run = RunId::from_uuid(Uuid::from_u128(1));
        let mut docs = collected(run, "docs", CollectState::NeedsConsent);
        docs.row.tip = Some("c".repeat(40));
        docs.row.rewritten_from = Some("b".repeat(40));
        docs.row.local_tip = docs.row.rewritten_from.clone();
        docs.row.config_paths = vec![".envrc".to_owned(), "hooks/\npost".to_owned()];
        let mut etc = collected(run, "etc", CollectState::NeedsConsent);
        etc.row.tip = Some("c".repeat(40));
        etc.row.config_paths = vec!["Makefile".to_owned()];
        let mut web = collected(run, "web", CollectState::Refused);
        web.row.refusal = Some("`web` has uncommitted changes on htui/item/FEAT-1".to_owned());
        let rows = [
            web,
            collected(run, "www", CollectState::Nothing),
            docs,
            collected(run, "cli", CollectState::Waiting),
            collected(run, "wiki", CollectState::Collected),
            collected(run, "api", CollectState::Prepared),
            etc,
            collected(run, "db", CollectState::Requested),
        ];

        let text = collect_text(&rows);

        assert_eq!(
            text,
            [
                "`api` ready to collect".to_owned(),
                "`cli` ready to collect".to_owned(),
                "`db` collecting".to_owned(),
                format!(
                    "`docs` needs your confirmation, rewrites htui/item/FEAT-1 at bbbbbbb: \
                     .envrc, {}",
                    htui_orch::target::collect::display_path("hooks/\npost")
                ),
                "`etc` needs your confirmation: Makefile".to_owned(),
                "`web` refused: `web` has uncommitted changes on htui/item/FEAT-1".to_owned(),
                "`wiki` collected".to_owned(),
                "`www` nothing to collect".to_owned(),
            ]
            .join("; ")
        );
        assert!(
            !text.contains('\n'),
            "a control character is escaped: {text}"
        );
    }

    /// MOD-132 M3 P5: with no facts (offline, or not read) the row reads the generic text; with
    /// them, only its own run's rows.
    #[test]
    fn a_collect_row_without_facts_reads_the_generic_text() {
        let mut parked = collect_parked();
        assert_eq!(one(&parked).rows[0].text, COLLECT_TEXT);

        let run = parked.runs[0].0.id;
        let other = RunId::from_uuid(Uuid::from_u128(99));
        parked.collects = vec![
            collected(run, "web", CollectState::Waiting),
            collected(other, "api", CollectState::Collected),
        ];
        assert_eq!(one(&parked).rows[0].text, "`web` ready to collect");
    }

    /// MOD-132 M3 P4: a `collect` row is since its stage row's last change.
    #[test]
    fn a_collect_row_is_since_the_stage_rows_last_change() {
        let parked = stamped(collect_parked());
        let mut rows = sinces(&parked);
        rows.retain(|(reason, _, _)| *reason != WaitingReason::Unblock);

        assert_eq!(
            rows,
            [(
                WaitingReason::Collect,
                COLLECT_TEXT.to_owned(),
                demo_at(2, 6)
            )]
        );
    }

    /// MOD-132 M3 P6: the `collect` verdict is `collect_enabled`'s: a driven run parked at
    /// `collect` asks nothing yet; a local run and a walking one carry the engine's sentence.
    #[test]
    fn verdicts_collect_refuses_a_local_run_and_a_walking_run() {
        let parked = collect_parked();
        let run = parked.runs[0].0.id;
        let collect = |candidate: &WaitingCandidate| verdict(candidate).runs[&run].collect.clone();
        assert_eq!(collect(&parked), Ok(CollectAsk::default()));

        let mut local = parked.clone();
        local.runs[0].0.executing_box_id = Some(local.runs[0].0.target_box_id);
        assert_eq!(
            collect(&local),
            Err(format!(
                "run {run} cannot be collected: {}",
                htui_orch::command::not_driven()
            ))
        );

        let mut walking = parked.clone();
        walking.runs[0].0.status = RunStatus::Running;
        walking.runs[0].1[0].status = StepStatus::Running;
        assert_eq!(
            collect(&walking),
            Err(format!(
                "run {run} cannot be collected: {}",
                htui_orch::command::not_waiting_to_collect(RunStatus::Running)
            ))
        );
    }

    /// MOD-132 M3 P6: offline the `collect` verdict is unreachable, as `cancel` and `cleanup`
    /// are, even for a run the rows say is parked at `collect`.
    #[test]
    fn the_collect_verdict_is_unreachable_offline() {
        let parked = collect_parked();
        let run = parked.runs[0].0.id;
        let mut actions = verdict(&parked);
        assert!(actions.runs[&run].collect.is_ok(), "online it is enabled");

        refuse_offline(&mut actions);

        let unreachable = htui_store::DATABASE_UNREACHABLE.to_owned();
        assert_eq!(actions.runs[&run].collect, Err(unreachable.clone()));
        assert_eq!(actions.runs[&run].cancel, Err(unreachable.clone()));
        assert_eq!(actions.runs[&run].cleanup, Err(unreachable));
    }

    /// MOD-69 review H1's invariant over every fixture: an active run parked at
    /// `awaiting_approval` always owns at least one row, so the top bar never counts it working.
    #[test]
    fn every_parked_run_owns_a_row() {
        let mut promoted = over_a_gate(Status::Open);
        promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));
        let fixtures = [
            escalation(),
            crashed_rejection(),
            reopen(),
            over_a_gate(Status::Blocked),
            over_a_gate(Status::Open),
            slot(None),
            slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
            slot(Some((None, "interrupted"))),
            resolved_selection(true),
            resolved_selection(false),
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]),
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Failed)]),
            undecodable(|_| Vec::new()),
            promoted,
            interrupted_park(Some("interrupted")),
            interrupted_park(Some("interrupted, tree not reset")),
            interrupted_park(None),
            collect_parked(),
        ];

        for candidate in &fixtures {
            assert_parked_runs_own_rows(std::slice::from_ref(candidate), &one(candidate));
        }
    }

    /// MOD-122 M3 blueprint F1: the activity writer's run-level park rule
    /// (`htui_core::model::park_kind`, which reads no snapshot and so can run in SQL) against
    /// [`waiting`]'s run rules, over every fixture of `every_parked_run_owns_a_row` and one
    /// more. A run parked with no step parked agrees on the reason and the step, or is one of the
    /// named divergences, each pinned to both answers so any drift on either side fails here:
    ///
    /// - an undecodable snapshot: `waiting` lists `Interrupted` with no rest step, `park_kind`
    ///   names the newest `failed` step (it reads no snapshot);
    /// - a slot whose candidates all failed, with a failed noted judge: `waiting` has no
    ///   selectable slot and says `Interrupted`, `park_kind` says `JudgeFailed`;
    /// - the interrupted step: `waiting` takes the cursor's rest step, `park_kind` the newest
    ///   `failed` one; they agree on `interrupted_park`;
    /// - a run whose item already owns an `Unblock` row (`escalation`, `crashed_rejection`, a
    ///   decided slot): `waiting` adds no run row, while the store writes `interrupted` beside
    ///   the item's `unblock`.
    #[test]
    fn park_kind_agrees_with_waiting() {
        use htui_core::model::{ActivityKind, park_kind};

        /// What `waiting` and `park_kind` answer for one fixture's parked run.
        #[derive(Debug)]
        enum Parity {
            /// No run parked with no step parked: neither rule applies.
            NoRunRule,
            /// Both name the same reason and step.
            Agrees(ActivityKind, Option<StepId>),
            /// A named divergence: `waiting`'s run-level row (`None`: none) and `park_kind`'s
            /// answer.
            Diverges {
                waiting: Option<(WaitingReason, Option<StepId>)>,
                park_kind: (ActivityKind, Option<StepId>),
            },
        }

        let kind_of = |reason: WaitingReason| match reason {
            WaitingReason::JudgeFailed => Some(ActivityKind::JudgeFailed),
            WaitingReason::Selection => Some(ActivityKind::Selection),
            WaitingReason::Interrupted => Some(ActivityKind::Interrupted),
            WaitingReason::Gate
            | WaitingReason::Unblock
            | WaitingReason::Landing
            | WaitingReason::CloseOut
            | WaitingReason::Collect
            | WaitingReason::Permission
            | WaitingReason::Draft(_)
            | WaitingReason::RequirementDraft(_)
            | WaitingReason::StatusRequest(_) => None,
        };
        let id = |candidate: &WaitingCandidate, index: usize| Some(step_of(candidate, index).id);

        let mut promoted = over_a_gate(Status::Open);
        promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));
        let mut all_failed = slot(Some((Some(GateOutcome::Rejected), "judge: tie")));
        for step in &mut all_failed.runs[0].1 {
            step.status = StepStatus::Failed;
        }
        let mut fixtures: Vec<(&str, WaitingCandidate, Parity)> = Vec::new();
        let mut add =
            |name, candidate: WaitingCandidate, parity: &dyn Fn(&WaitingCandidate) -> Parity| {
                let parity = parity(&candidate);
                fixtures.push((name, candidate, parity));
            };
        add("escalation", escalation(), &|c| Parity::Diverges {
            waiting: None,
            park_kind: (ActivityKind::Interrupted, id(c, 1)),
        });
        add("crashed_rejection", crashed_rejection(), &|c| {
            Parity::Diverges {
                waiting: None,
                park_kind: (ActivityKind::Interrupted, id(c, 0)),
            }
        });
        add("reopen", reopen(), &|_| Parity::NoRunRule);
        add("landing_refused", landing_refused(), &|_| Parity::NoRunRule);
        add("close_out", close_out_waiting(), &|_| Parity::NoRunRule);
        add(
            "over_a_gate(blocked)",
            over_a_gate(Status::Blocked),
            &|_| Parity::NoRunRule,
        );
        add("over_a_gate(open)", over_a_gate(Status::Open), &|_| {
            Parity::NoRunRule
        });
        add("slot(none)", slot(None), &|c| {
            Parity::Agrees(ActivityKind::Selection, id(c, 0))
        });
        add(
            "slot(rejected judge)",
            slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
            &|c| Parity::Agrees(ActivityKind::JudgeFailed, id(c, 2)),
        );
        add(
            "slot(interrupted judge)",
            slot(Some((None, "interrupted"))),
            &|c| Parity::Agrees(ActivityKind::JudgeFailed, id(c, 2)),
        );
        add(
            "resolved_selection(gate)",
            resolved_selection(true),
            &|_| Parity::NoRunRule,
        );
        add("resolved_selection", resolved_selection(false), &|_| {
            Parity::Diverges {
                waiting: None,
                park_kind: (ActivityKind::Interrupted, None),
            }
        });
        add(
            "undecodable(gate)",
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]),
            &|_| Parity::NoRunRule,
        );
        add(
            "undecodable(failed)",
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Failed)]),
            &|c| Parity::Diverges {
                waiting: Some((WaitingReason::Interrupted, None)),
                park_kind: (ActivityKind::Interrupted, id(c, 0)),
            },
        );
        add("undecodable(empty)", undecodable(|_| Vec::new()), &|_| {
            Parity::Agrees(ActivityKind::Interrupted, None)
        });
        add("promoted", promoted, &|_| Parity::NoRunRule);
        for note in [
            Some("interrupted"),
            Some("interrupted, tree not reset"),
            None,
        ] {
            add("interrupted_park", interrupted_park(note), &|c| {
                Parity::Agrees(ActivityKind::Interrupted, id(c, 1))
            });
        }
        add("all candidates failed", all_failed, &|c| Parity::Diverges {
            waiting: Some((WaitingReason::Interrupted, None)),
            park_kind: (ActivityKind::JudgeFailed, id(c, 2)),
        });

        for (name, candidate, parity) in &fixtures {
            let view = one(candidate);
            let parked: Vec<&(Run, Vec<RunStep>)> = candidate
                .runs
                .iter()
                .filter(|(run, steps)| {
                    run.status == RunStatus::AwaitingApproval
                        && !steps
                            .iter()
                            .any(|step| step.status == StepStatus::AwaitingApproval)
                })
                .collect();
            let [(run, steps)] = parked.as_slice() else {
                assert!(
                    matches!(parity, Parity::NoRunRule) && parked.is_empty(),
                    "{name}: {parity:?} over {} runs parked with no step parked",
                    parked.len()
                );
                continue;
            };
            let row = view
                .rows
                .iter()
                .find(|row| row.run == Some(run.id) && kind_of(row.reason).is_some())
                .map(|row| (row.reason, row.step));
            let written = park_kind(steps);
            match parity {
                Parity::NoRunRule => panic!("{name}: a run is parked with no step parked"),
                Parity::Agrees(kind, step) => {
                    let (reason, row_step) = row.unwrap_or_else(|| {
                        panic!("{name}: `waiting` lists no run row: {:?}", view.rows)
                    });
                    assert_eq!(
                        (kind_of(reason), row_step),
                        (Some(*kind), *step),
                        "{name}: `waiting`"
                    );
                    assert_eq!(written, (*kind, *step), "{name}: `park_kind`");
                }
                Parity::Diverges { waiting, park_kind } => {
                    assert_eq!(row, *waiting, "{name}: `waiting`'s side of the divergence");
                    assert_eq!(
                        written, *park_kind,
                        "{name}: `park_kind`'s side of the divergence"
                    );
                }
            }
        }
    }

    /// Review H1's invariant: every active run at `AwaitingApproval` among `candidates` owns at
    /// least one row of `view`. Called by every test that builds its candidates inline as well
    /// (review R2), so no fixture escapes it.
    fn assert_parked_runs_own_rows(candidates: &[WaitingCandidate], view: &WaitingView) {
        for candidate in candidates {
            for (run, _) in &candidate.runs {
                if run.status.is_active() && run.status == RunStatus::AwaitingApproval {
                    assert!(
                        view.rows.iter().any(|row| row.run == Some(run.id)),
                        "{candidate:?} -> {view:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_promoted_step_without_a_note_reads_promoted_to_chat() {
        let mut promoted = over_a_gate(Status::Open);
        promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));

        assert_eq!(one(&promoted).rows[0].text, super::PROMOTED_TEXT);

        promoted.runs[0].1[0].gate_note = Some("look at the tests".to_owned());
        assert_eq!(one(&promoted).rows[0].text, "look at the tests");
    }

    #[test]
    fn permissions_are_rows_online_and_unknown_offline() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let perms = [
            permission(&item, &run, &live, None, 0),
            permission(&item, &run, &live, Some("edit: src/main.rs"), 1),
        ];
        let scope = scope(&[ids::PROJECT_HTUI]);

        let online = waiting(
            &scope,
            1,
            &[],
            Some(&perms),
            &[],
            &[],
            &KeyQualifier::default(),
        );
        let expected = |text: &str, since: DateTime<Utc>| WaitingRow {
            subject: item_subject(&item),
            project: ids::PROJECT_HTUI,
            display_key: "FEAT-1".to_owned(),
            run: Some(run.id),
            step: Some(live.id),
            step_label: "prd 0.1".to_owned(),
            reason: WaitingReason::Permission,
            text: text.to_owned(),
            since,
        };
        assert_eq!(
            online.rows,
            [
                expected("edit: src/main.rs", perms[1].permission.created_at),
                expected(PERMISSION_TEXT, perms[0].permission.created_at),
            ]
        );
        assert!(online.permissions_known);
        assert_eq!(online.working, 0);

        let offline = waiting(&scope, 1, &[], None, &[], &[], &KeyQualifier::default());
        assert!(offline.rows.is_empty());
        assert!(!offline.permissions_known);
        assert_eq!(offline.working, 1);
    }

    /// Review L1: the Runs pane labels candidate 0 of a fanned slot `/0`, and so does its
    /// permission row; an unfanned step stays bare.
    #[test]
    fn a_permission_on_candidate_zero_of_a_fanned_slot_reads_its_index() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(2)), 1);
        let first = step(1, &run, (0, 1, 0), StepStatus::Running);
        let mut fanned = permission(&item, &run, &first, None, 0);
        fanned.step_fanned = true;
        let bare = permission(&item, &run, &first, Some("bare"), 1);
        let scope = scope(&[ids::PROJECT_HTUI]);

        let labels: Vec<String> = waiting(
            &scope,
            1,
            &[],
            Some(&[fanned, bare]),
            &[],
            &[],
            &KeyQualifier::default(),
        )
        .rows
        .into_iter()
        .map(|row| format!("{} {}", row.step_label, row.text))
        .collect();
        assert_eq!(labels, ["prd 0.1 bare", "prd 0.1/0 permission"]);
    }

    /// MOD-112 M5 D11: pending draft `number` of `step`, aimed at `(target slug, kind prefix,
    /// title)`, proposed `created_minute` minutes into day 2.
    fn draft(
        item: &Item,
        run: &Run,
        step: &RunStep,
        number: i64,
        (target, kind, title): (&str, Option<&str>, &str),
        created_minute: i64,
    ) -> WaitingDraft {
        WaitingDraft {
            proposer: item_subject(item),
            project: item.project_id,
            run_id: run.id,
            run_queued_at: run.queued_at,
            step_id: step.id,
            step_position: step.position,
            step_attempt: step.attempt,
            step_fanout_index: step.fanout_index,
            step_fanned: step.fanout_index != 0,
            phase_name: step.phase_name.clone(),
            draft: DraftRef {
                number,
                id: DraftId::new(),
            },
            target_slug: target.to_owned(),
            kind_prefix: kind.map(str::to_owned),
            title: title.to_owned(),
            created_at: demo_at(2, 0) + Duration::minutes(created_minute),
            subject: DraftSubject::Item,
        }
    }

    /// The list of `drafts` alone over `htui`, online, under `active` active runs.
    fn drafted(active: usize, drafts: &[WaitingDraft]) -> WaitingView {
        waiting(
            &scope(&[ids::PROJECT_HTUI]),
            active,
            &[],
            Some(&[]),
            drafts,
            &[],
            &KeyQualifier::default(),
        )
    }

    /// MOD-112 M5 D11: a draft is a row of the proposing item and step, its target in the text.
    #[test]
    fn a_draft_is_a_row_of_its_proposing_step() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = draft(&item, &run, &live, 3, ("agy", Some("FEAT"), "Title"), 30);

        let view = drafted(1, std::slice::from_ref(&proposed));

        assert_eq!(
            view.rows,
            [WaitingRow {
                subject: item_subject(&item),
                project: ids::PROJECT_HTUI,
                display_key: "FEAT-1".to_owned(),
                run: Some(run.id),
                step: Some(live.id),
                step_label: "prd 0.1".to_owned(),
                reason: WaitingReason::Draft(proposed.draft),
                text: "draft:3 · agy · FEAT · Title".to_owned(),
                since: demo_at(2, 0) + Duration::minutes(30),
            }]
        );
        assert_eq!(view.rows[0].reason.label(), "draft");
    }

    /// D11: the reference keeps two drafts of one step two rows, ordered by number whatever
    /// their creation order.
    #[test]
    fn two_drafts_of_one_step_are_two_rows_by_number() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let drafts = [
            draft(&item, &run, &live, 5, ("htui", Some("FIX"), "Later"), 1),
            draft(&item, &run, &live, 4, ("htui", Some("FEAT"), "Earlier"), 2),
        ];

        let texts: Vec<String> = drafted(1, &drafts)
            .rows
            .into_iter()
            .map(|row| row.text)
            .collect();
        assert_eq!(
            texts,
            [
                "draft:4 · htui · FEAT · Earlier",
                "draft:5 · htui · FIX · Later"
            ]
        );
    }

    /// D11: `Draft` is declared last, so on one step the permission row comes first.
    #[test]
    fn a_draft_row_sorts_after_the_steps_permission() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 0);
        let asked = permission(&item, &run, &live, Some("edit"), 5);

        let reasons: Vec<WaitingReason> = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            1,
            &[],
            Some(&[asked]),
            std::slice::from_ref(&proposed),
            &[],
            &KeyQualifier::default(),
        )
        .rows
        .into_iter()
        .map(|row| row.reason)
        .collect();
        assert_eq!(
            reasons,
            [
                WaitingReason::Permission,
                WaitingReason::Draft(proposed.draft)
            ]
        );
    }

    /// D11: an agent still running after it proposed is working; a draft row is no owner.
    #[test]
    fn a_draft_row_leaves_its_run_working() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 0);

        let view = drafted(1, std::slice::from_ref(&proposed));
        assert_eq!((view.working, view.waiting()), (1, 1));

        let asked = permission(&item, &run, &live, None, 1);
        let view = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            1,
            &[],
            Some(&[asked]),
            std::slice::from_ref(&proposed),
            &[],
            &KeyQualifier::default(),
        );
        assert_eq!(
            (view.working, view.waiting()),
            (0, 2),
            "a permission still owns the run"
        );
    }

    /// D11: a deleted kind prints `?`, and the title is collapsed onto one line.
    #[test]
    fn a_draft_of_a_deleted_kind_prints_a_question_mark() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = draft(&item, &run, &live, 2, ("agy", None, "Two\n  lines\r\n"), 0);

        let view = drafted(1, std::slice::from_ref(&proposed));
        assert_eq!(view.rows[0].text, "draft:2 · agy · ? · Two lines");
    }

    /// MOD-118 M4 D3: pending requirement draft `number` of `step`, owned by `owner`, doing `op` at
    /// `place`, its `why` as the title, proposed `created_minute` minutes into day 2.
    fn requirement_draft(
        (item, run, step): (&Item, &Run, &RunStep),
        number: i64,
        owner: &str,
        (op, place): (RequirementDraftOp, &str),
        (why, created_minute): (&str, i64),
    ) -> WaitingDraft {
        WaitingDraft {
            kind_prefix: None,
            subject: DraftSubject::Requirement {
                op,
                place: place.to_owned(),
            },
            ..draft(item, run, step, number, (owner, None, why), created_minute)
        }
    }

    /// MOD-118 M4 D11: a requirement draft is a `draft` row of the proposing item and step, worded
    /// with its owner, its op and its place, and its reason is its own variant.
    #[test]
    fn a_requirement_draft_is_a_draft_row_on_its_proposing_step() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = requirement_draft(
            (&item, &run, &live),
            9,
            "@platform",
            (RequirementDraftOp::Amend, "W-PLT-1"),
            ("Tighten the wording.", 30),
        );

        let view = drafted(1, std::slice::from_ref(&proposed));

        assert_eq!(
            view.rows,
            [WaitingRow {
                subject: item_subject(&item),
                project: ids::PROJECT_HTUI,
                display_key: "FEAT-1".to_owned(),
                run: Some(run.id),
                step: Some(live.id),
                step_label: "prd 0.1".to_owned(),
                reason: WaitingReason::RequirementDraft(proposed.draft),
                text: "draft:9 · @platform · amend W-PLT-1 · Tighten the wording.".to_owned(),
                since: proposed.created_at,
            }]
        );
        assert_eq!(view.rows[0].reason.label(), "draft");
    }

    /// D11: each op words its place its own way, and the why collapses onto one line.
    #[test]
    fn a_requirement_draft_row_words_each_op() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let on = (&item, &run, &live);
        let drafts = [
            requirement_draft(
                on,
                1,
                "agy",
                (RequirementDraftOp::New, "DRV"),
                ("Two\n  words\r\n", 1),
            ),
            requirement_draft(
                on,
                2,
                "agy",
                (RequirementDraftOp::Withdraw, "R-DRV-3"),
                ("Gone", 2),
            ),
            requirement_draft(
                on,
                3,
                "@platform",
                (RequirementDraftOp::Split, "W-PLT-1"),
                ("Per project", 3),
            ),
        ];

        let texts: Vec<String> = drafted(1, &drafts)
            .rows
            .into_iter()
            .map(|row| row.text)
            .collect();
        assert_eq!(
            texts,
            [
                "draft:1 · agy · new in DRV · Two words",
                "draft:2 · agy · withdraw R-DRV-3 · Gone",
                "draft:3 · @platform · split W-PLT-1 · Per project",
            ]
        );
    }

    /// D11, fact-check amendment: `RowKey` ends in the reason, so one step's two draft kinds do not
    /// interleave by number: item drafts first by number, then requirement drafts by number,
    /// whatever the creation order or the order the store listed them in.
    #[test]
    fn item_and_requirement_drafts_of_one_step_are_two_rows_by_number() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let on = (&item, &run, &live);
        let items = [
            draft(&item, &run, &live, 7, ("htui", Some("FEAT"), "Seventh"), 1),
            draft(&item, &run, &live, 2, ("htui", Some("FIX"), "Second"), 9),
        ];
        let requirements = [
            requirement_draft(
                on,
                6,
                "htui",
                (RequirementDraftOp::Withdraw, "R-ENT-2"),
                ("Sixth", 2),
            ),
            requirement_draft(
                on,
                3,
                "htui",
                (RequirementDraftOp::Amend, "R-ENT-1"),
                ("Third", 8),
            ),
        ];

        let mut listed: Vec<WaitingDraft> = requirements.to_vec();
        listed.extend(items);
        let texts: Vec<String> = drafted(1, &listed)
            .rows
            .into_iter()
            .map(|row| row.text)
            .collect();
        assert_eq!(
            texts,
            [
                "draft:2 · htui · FIX · Second",
                "draft:7 · htui · FEAT · Seventh",
                "draft:3 · htui · amend R-ENT-1 · Third",
                "draft:6 · htui · withdraw R-ENT-2 · Sixth",
            ]
        );
    }

    /// D11: an agent still running after it proposed a requirement is working; the row owns no run.
    #[test]
    fn a_requirement_draft_row_owns_no_run() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = requirement_draft(
            (&item, &run, &live),
            1,
            "htui",
            (RequirementDraftOp::New, "ENT"),
            ("A", 0),
        );

        let view = drafted(1, std::slice::from_ref(&proposed));
        assert_eq!((view.working, view.waiting()), (1, 1));
    }

    #[test]
    fn counts_split_working_from_waiting_and_never_count_a_run_twice() {
        let reopen = reopen();
        let blocked = over_a_gate(Status::Blocked);
        let busy = item("FIX", 1, ids::PROJECT_HTUI, Status::Open);
        let r2 = run(2, &busy, RunStatus::Running, Some(snapshot(1)), 2);
        let live = step(2, &r2, (0, 1, 0), StepStatus::Running);
        let perms = [permission(&busy, &r2, &live, Some("bash: ls"), 0)];
        let scope = scope(&[ids::PROJECT_HTUI]);
        let candidates = [reopen, blocked];

        let view = waiting(
            &scope,
            5,
            &candidates,
            Some(&perms),
            &[],
            &[],
            &KeyQualifier::default(),
        );
        assert_parked_runs_own_rows(&candidates, &view);
        assert_eq!(view.waiting(), 4, "Reopen, gate, FollowRun, permission");
        assert_eq!(view.working, 5 - 2, "R1 owns two rows and counts once");

        assert_eq!(
            waiting(
                &scope,
                1,
                &candidates,
                Some(&perms),
                &[],
                &[],
                &KeyQualifier::default()
            )
            .working,
            0,
            "saturating"
        );
    }

    #[test]
    fn rows_sort_by_project_key_run_step_then_reason() {
        let agy = item("FEAT", 1, ids::PROJECT_AGY, Status::Open);
        let agy_run = parked(30, &agy, 1, 1);
        let agy_gate = step(30, &agy_run, (0, 1, 0), StepStatus::AwaitingApproval);

        let feat_10 = item("FEAT", 10, ids::PROJECT_HTUI, Status::Blocked);

        let feat_2 = item("FEAT", 2, ids::PROJECT_HTUI, Status::Open);
        // The older run takes the higher id, so a sort by run id alone fails.
        let old = parked(21, &feat_2, 1, 1);
        let old_steps = vec![
            step(20, &old, (0, 1, 0), StepStatus::Done),
            step(21, &old, (1, 1, 0), StepStatus::AwaitingApproval),
        ];
        let new = parked(20, &feat_2, 1, 2);
        let new_gate = step(22, &new, (0, 1, 0), StepStatus::AwaitingApproval);

        let ana = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
        let ana_run = run(10, &ana, RunStatus::Running, Some(snapshot(1)), 3);
        let ana_step = step(10, &ana_run, (0, 1, 0), StepStatus::Running);

        let candidates = [
            candidate(&agy, vec![(agy_run.clone(), vec![agy_gate])]),
            candidate(&feat_10, Vec::new()),
            candidate(
                &feat_2,
                vec![
                    (new.clone(), vec![new_gate.clone()]),
                    (old.clone(), old_steps),
                ],
            ),
        ];
        let perms = [
            permission(&feat_2, &new, &new_gate, Some("edit: a"), 0),
            permission(&ana, &ana_run, &ana_step, Some("edit: b"), 1),
        ];

        // `agy` first in the scope though its id sorts after `htui`'s: a sort by id fails.
        let view = waiting(
            &scope(&[ids::PROJECT_AGY, ids::PROJECT_HTUI]),
            4,
            &candidates,
            Some(&perms),
            &[],
            &[],
            &KeyQualifier::default(),
        );
        assert_parked_runs_own_rows(&candidates, &view);

        let keys: Vec<(ProjectId, &str, Option<RunId>, &str, WaitingReason)> = view
            .rows
            .iter()
            .map(|row| {
                let project = if row.item() == Some(agy.id) {
                    ids::PROJECT_AGY
                } else {
                    ids::PROJECT_HTUI
                };
                (
                    project,
                    row.item_key(),
                    row.run,
                    row.step_label.as_str(),
                    row.reason,
                )
            })
            .collect();
        assert_eq!(
            keys,
            [
                (
                    ids::PROJECT_AGY,
                    "FEAT-1",
                    Some(agy_run.id),
                    "prd 0.1",
                    WaitingReason::Gate
                ),
                (
                    ids::PROJECT_HTUI,
                    "ANA-1",
                    Some(ana_run.id),
                    "prd 0.1",
                    WaitingReason::Permission
                ),
                (
                    ids::PROJECT_HTUI,
                    "FEAT-2",
                    Some(old.id),
                    "plan 1.1",
                    WaitingReason::Gate
                ),
                (
                    ids::PROJECT_HTUI,
                    "FEAT-2",
                    Some(new.id),
                    "prd 0.1",
                    WaitingReason::Gate
                ),
                (
                    ids::PROJECT_HTUI,
                    "FEAT-2",
                    Some(new.id),
                    "prd 0.1",
                    WaitingReason::Permission
                ),
                (
                    ids::PROJECT_HTUI,
                    "FEAT-10",
                    None,
                    "",
                    WaitingReason::Unblock
                ),
            ]
        );
    }

    /// MOD-147 D10, D11: each row names its item's project, and its display key is the
    /// qualifier's: two projects sharing `FEAT` print `api:FEAT-1` and `web:FEAT-1`, a prefix only
    /// one project holds prints bare. A permission row is qualified alike.
    #[test]
    fn rows_carry_their_project_and_display_key() {
        let (api, web) = (ids::PROJECT_HTUI, ids::PROJECT_AGY);
        let api_feat = item("FEAT", 1, api, Status::Blocked);
        let web_feat = item("FEAT", 1, web, Status::Blocked);
        let api_tool = item("TOOL", 1, api, Status::Blocked);
        let run = run(1, &api_tool, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let perms = [permission(&api_tool, &run, &live, Some("edit"), 0)];
        let candidates = [
            candidate(&api_feat, Vec::new()),
            candidate(&web_feat, Vec::new()),
            candidate(&api_tool, Vec::new()),
        ];
        let keys = KeyQualifier::new([
            (
                api,
                "api".to_owned(),
                vec!["FEAT".to_owned(), "TOOL".to_owned()],
            ),
            (web, "web".to_owned(), vec!["FEAT".to_owned()]),
        ]);

        let view = waiting(
            &scope(&[api, web]),
            1,
            &candidates,
            Some(&perms),
            &[],
            &[],
            &keys,
        );

        let shown: Vec<(ProjectId, &str, &str, WaitingReason)> = view
            .rows
            .iter()
            .map(|row| {
                (
                    row.project,
                    row.item_key(),
                    row.display_key.as_str(),
                    row.reason,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (api, "FEAT-1", "api:FEAT-1", WaitingReason::Unblock),
                (api, "TOOL-1", "TOOL-1", WaitingReason::Permission),
                (api, "TOOL-1", "TOOL-1", WaitingReason::Unblock),
                (web, "FEAT-1", "web:FEAT-1", WaitingReason::Unblock),
            ]
        );
    }

    /// A coordinator turn's open permission over `step` of `run` (MOD-136 S8): its subject is the
    /// owner's, its phase the coordinator's.
    fn coordinator_permission(
        owner: CoordinatorOwner,
        run: &Run,
        step: &RunStep,
        summary: &str,
        created_minute: i64,
    ) -> WaitingPermission {
        let anchor = item("FEAT", 1, owner.project(), Status::Open);
        WaitingPermission {
            subject: WaitingSubject::Coordinator(owner),
            project: owner.project(),
            phase_name: "coordinator".to_owned(),
            ..permission(&anchor, run, step, Some(summary), created_minute)
        }
    }

    /// A coordinator turn's run: item-less, running.
    fn coordinator_run(n: u128, owner: CoordinatorOwner, hour: i64) -> Run {
        let anchor = item("FEAT", 1, owner.project(), Status::Open);
        let mut run = run(n, &anchor, RunStatus::Running, None, hour);
        run.item_id = None;
        run
    }

    /// MOD-136 S9: a coordinator permission is a `Permission` row of the `Coordinator` subject, keyed
    /// `<slug> coordinator`, labelled by its run's step as any permission is.
    #[test]
    fn a_coordinator_permission_is_a_coordinator_row() {
        let api = ids::PROJECT_HTUI;
        let owner = CoordinatorOwner::Project(api);
        let run = coordinator_run(1, owner, 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let perms = [coordinator_permission(owner, &run, &live, "edit: a", 0)];
        let keys = KeyQualifier::new([(api, "api".to_owned(), vec!["FEAT".to_owned()])]);

        let view = waiting(&scope(&[api]), 0, &[], Some(&perms), &[], &[], &keys);

        assert_eq!(
            view.rows,
            [WaitingRow {
                subject: WaitingSubject::Coordinator(owner),
                project: api,
                display_key: "api coordinator".to_owned(),
                run: Some(run.id),
                step: Some(live.id),
                step_label: "coordinator 0.1".to_owned(),
                reason: WaitingReason::Permission,
                text: "edit: a".to_owned(),
                since: perms[0].permission.created_at,
            }]
        );
        assert_eq!(view.rows[0].item(), None);
        assert_eq!(view.rows[0].item_key(), "");
        assert_eq!(view.waiting(), 1, "a coordinator row waits on a person");
    }

    /// MOD-136 S9: a workspace coordinator's key names the scope row's slug, and its row sits in
    /// the scope row's project.
    #[test]
    fn a_workspace_coordinator_row_reads_at_platform_coordinator() {
        let scope_row = ProjectId::from_uuid(Uuid::from_u128(0x5c0));
        let owner = CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_PLATFORM,
            scope_row,
        };
        let run = coordinator_run(1, owner, 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let perms = [coordinator_permission(owner, &run, &live, "edit: a", 0)];
        let keys = KeyQualifier::new([(scope_row, "@platform".to_owned(), Vec::new())]);

        let view = waiting(
            &scope(&[ids::PROJECT_HTUI, scope_row]),
            0,
            &[],
            Some(&perms),
            &[],
            &[],
            &keys,
        );

        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.rows[0].display_key, "@platform coordinator");
        assert_eq!(view.rows[0].project, scope_row);
        assert_eq!(
            view.rows[0].subject,
            WaitingSubject::Coordinator(owner),
            "the subject names the owner, scope row and workspace"
        );
    }

    /// MOD-136 S9: a coordinator row sorts first in its project, before the item rows whatever
    /// its run's age, and by run, step and reason among its own; `working` is unchanged by it
    /// (S5: `active` counts item work only, and a coordinator row owns no run).
    #[test]
    fn a_coordinator_row_sorts_first_in_its_project_and_does_not_move_working() {
        let api = ids::PROJECT_HTUI;
        let owner = CoordinatorOwner::Project(api);
        let blocked = item("FEAT", 1, api, Status::Blocked);
        let tool = item("TOOL", 1, api, Status::Blocked);
        let tool_run = run(5, &tool, RunStatus::Running, Some(snapshot(1)), 3);
        let tool_step = step(5, &tool_run, (0, 1, 0), StepStatus::Running);
        // The coordinator's run is the newest, its permission the latest: only its subject
        // puts it first.
        let coord_run = coordinator_run(9, owner, 20);
        let coord_step = step(9, &coord_run, (0, 1, 0), StepStatus::Running);
        let perms = [
            permission(&tool, &tool_run, &tool_step, Some("edit: b"), 1),
            coordinator_permission(owner, &coord_run, &coord_step, "edit: a", 30),
        ];
        let candidates = [candidate(&blocked, Vec::new())];

        let view = waiting(
            &scope(&[api]),
            2,
            &candidates,
            Some(&perms),
            &[],
            &[],
            &KeyQualifier::default(),
        );

        let order: Vec<(Option<ItemId>, &str, WaitingReason)> = view
            .rows
            .iter()
            .map(|row| (row.item(), row.item_key(), row.reason))
            .collect();
        assert_eq!(
            order,
            [
                (None, "", WaitingReason::Permission),
                (Some(blocked.id), "FEAT-1", WaitingReason::Unblock),
                (Some(tool.id), "TOOL-1", WaitingReason::Permission),
            ]
        );
        // Two active runs: the item run's permission owns one; the coordinator's owns none, so the
        // other is still working.
        assert_eq!(view.working, 1, "a coordinator row owns no run");
        assert_eq!(view.waiting(), 3);

        let without = waiting(
            &scope(&[api]),
            2,
            &candidates,
            Some(&perms[..1]),
            &[],
            &[],
            &KeyQualifier::default(),
        );
        assert_eq!(
            without.working, view.working,
            "a coordinator row adds nothing"
        );
        assert_eq!(
            view.rows[1..],
            without.rows[..],
            "the item rows do not move"
        );
    }

    /// `proposed`, proposed by the coordinator turn of `owner` instead (MOD-136 M2 S6): the turn's
    /// subject, its project, and the coordinator's phase.
    fn by_coordinator(owner: CoordinatorOwner, proposed: WaitingDraft) -> WaitingDraft {
        WaitingDraft {
            proposer: WaitingSubject::Coordinator(owner),
            project: owner.project(),
            phase_name: "coordinator".to_owned(),
            ..proposed
        }
    }

    /// MOD-136 M2 S6: a coordinator turn's item draft and requirement draft are `Draft` and
    /// `RequirementDraft` rows of the `Coordinator` subject, keyed `<slug> coordinator`, labelled
    /// by the turn's step, their text as an item run's draft's; they own no run.
    #[test]
    fn a_coordinator_draft_is_a_coordinator_row() {
        let api = ids::PROJECT_HTUI;
        let owner = CoordinatorOwner::Project(api);
        let anchor = item("FEAT", 1, api, Status::Open);
        let run = coordinator_run(1, owner, 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let on = (&anchor, &run, &live);
        let proposed = by_coordinator(
            owner,
            draft(&anchor, &run, &live, 3, ("agy", Some("FEAT"), "Title"), 30),
        );
        let amend = by_coordinator(
            owner,
            requirement_draft(
                on,
                9,
                "@platform",
                (RequirementDraftOp::Amend, "W-PLT-1"),
                ("Tighten the wording.", 31),
            ),
        );
        let keys = KeyQualifier::new([(api, "api".to_owned(), vec!["FEAT".to_owned()])]);

        let view = waiting(
            &scope(&[api]),
            1,
            &[],
            Some(&[]),
            &[amend.clone(), proposed.clone()],
            &[],
            &keys,
        );

        let row = |proposed: &WaitingDraft, reason, text: &str| WaitingRow {
            subject: WaitingSubject::Coordinator(owner),
            project: api,
            display_key: "api coordinator".to_owned(),
            run: Some(run.id),
            step: Some(live.id),
            step_label: "coordinator 0.1".to_owned(),
            reason,
            text: text.to_owned(),
            since: proposed.created_at,
        };
        assert_eq!(
            view.rows,
            [
                row(
                    &proposed,
                    WaitingReason::Draft(proposed.draft),
                    "draft:3 · agy · FEAT · Title",
                ),
                row(
                    &amend,
                    WaitingReason::RequirementDraft(amend.draft),
                    "draft:9 · @platform · amend W-PLT-1 · Tighten the wording.",
                ),
            ]
        );
        assert_eq!(view.rows[0].item(), None);
        assert_eq!(view.rows[0].item_key(), "");
        assert_eq!(view.waiting(), 2, "a coordinator draft waits on a person");
        assert_eq!(view.working, 1, "a coordinator draft owns no run");
    }

    /// MOD-136 M2 S6: a workspace coordinator's draft reads `@platform coordinator` and sits in
    /// the scope row's project.
    #[test]
    fn a_workspace_coordinator_draft_reads_at_platform_coordinator() {
        let scope_row = ProjectId::from_uuid(Uuid::from_u128(0x5c0));
        let owner = CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_PLATFORM,
            scope_row,
        };
        let anchor = item("FEAT", 1, scope_row, Status::Open);
        let run = coordinator_run(1, owner, 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let proposed = by_coordinator(
            owner,
            draft(&anchor, &run, &live, 4, ("htui", Some("FEAT"), "Title"), 0),
        );
        let keys = KeyQualifier::new([(scope_row, "@platform".to_owned(), Vec::new())]);

        let view = waiting(
            &scope(&[ids::PROJECT_HTUI, scope_row]),
            0,
            &[],
            Some(&[]),
            std::slice::from_ref(&proposed),
            &[],
            &keys,
        );

        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.rows[0].display_key, "@platform coordinator");
        assert_eq!(view.rows[0].project, scope_row);
        assert_eq!(
            view.rows[0].subject,
            WaitingSubject::Coordinator(owner),
            "the subject names the owner, scope row and workspace"
        );
        assert_eq!(view.rows[0].reason, WaitingReason::Draft(proposed.draft));
    }

    /// MOD-136 M2 S6: a coordinator's drafts sort first in their project beside its permission
    /// rows (permission, draft, requirement draft, one turn's step), before every item row; the
    /// item rows and `working` do not move for them.
    #[test]
    fn coordinator_drafts_sort_first_in_their_project_beside_its_permissions() {
        let api = ids::PROJECT_HTUI;
        let owner = CoordinatorOwner::Project(api);
        let blocked = item("FEAT", 1, api, Status::Blocked);
        let tool = item("TOOL", 1, api, Status::Open);
        let tool_run = run(5, &tool, RunStatus::Running, Some(snapshot(1)), 3);
        let tool_step = step(5, &tool_run, (0, 1, 0), StepStatus::Running);
        // The coordinator's run is the newest, its drafts the latest: only its subject puts them
        // first.
        let coord_run = coordinator_run(9, owner, 20);
        let coord_step = step(9, &coord_run, (0, 1, 0), StepStatus::Running);
        let perms = [coordinator_permission(
            owner,
            &coord_run,
            &coord_step,
            "edit: a",
            30,
        )];
        let item_draft = draft(
            &tool,
            &tool_run,
            &tool_step,
            2,
            ("htui", Some("TOOL"), "Item"),
            1,
        );
        let coordinator_item_draft = by_coordinator(
            owner,
            draft(
                &tool,
                &coord_run,
                &coord_step,
                7,
                ("htui", Some("FEAT"), "Mine"),
                40,
            ),
        );
        let coordinator_requirement = by_coordinator(
            owner,
            requirement_draft(
                (&tool, &coord_run, &coord_step),
                1,
                "htui",
                (RequirementDraftOp::New, "ENT"),
                ("A", 41),
            ),
        );
        let candidates = [candidate(&blocked, Vec::new())];
        let all = [
            item_draft.clone(),
            coordinator_requirement.clone(),
            coordinator_item_draft.clone(),
        ];

        let view = waiting(
            &scope(&[api]),
            2,
            &candidates,
            Some(&perms),
            &all,
            &[],
            &KeyQualifier::default(),
        );

        let order: Vec<(Option<ItemId>, WaitingReason)> = view
            .rows
            .iter()
            .map(|row| (row.item(), row.reason))
            .collect();
        assert_eq!(
            order,
            [
                (None, WaitingReason::Permission),
                (None, WaitingReason::Draft(coordinator_item_draft.draft)),
                (
                    None,
                    WaitingReason::RequirementDraft(coordinator_requirement.draft)
                ),
                (Some(blocked.id), WaitingReason::Unblock),
                (Some(tool.id), WaitingReason::Draft(item_draft.draft)),
            ]
        );
        assert_eq!(view.working, 2, "no coordinator row owns a run");

        let without = waiting(
            &scope(&[api]),
            2,
            &candidates,
            Some(&[]),
            &all[..1],
            &[],
            &KeyQualifier::default(),
        );
        assert_eq!(without.working, view.working, "they add nothing");
        assert_eq!(
            view.rows[3..],
            without.rows[..],
            "the item rows do not move"
        );
    }

    /// Review M3: the list reads a slot's `select` through `selectable_slots`, which shares
    /// `verdicts`' select logic without its deep clones; both agree on every fixture.
    #[test]
    fn selectable_slots_are_verdicts_select() {
        let fixtures = [
            escalation(),
            crashed_rejection(),
            over_a_gate(Status::Open),
            slot(None),
            slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
            slot(Some((None, "interrupted"))),
            resolved_selection(true),
            resolved_selection(false),
            undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Done)]),
            interrupted_park(Some("interrupted")),
        ];
        for candidate in &fixtures {
            let verdict = verdict(candidate);
            for (run, steps) in &candidate.runs {
                let expected: BTreeSet<(i32, i32)> = steps
                    .iter()
                    .filter(|step| verdict.steps[&step.id].select.is_ok())
                    .map(|step| (step.position, step.attempt))
                    .collect();
                assert_eq!(selectable_slots(run, steps), expected, "{candidate:?}");
            }
        }
        assert_eq!(
            selectable_slots(run_of(&slot(None)), &slot(None).runs[0].1),
            BTreeSet::from([(0, 1)])
        );
    }

    #[test]
    fn unblock_case_is_verdicts_unblock_with_the_case_kept() {
        let escalation = escalation();
        let crashed = crashed_rejection();
        let reopen = reopen();
        let open = over_a_gate(Status::Open);

        let landing = landing_refused();

        for candidate in [&escalation, &crashed, &reopen, &open, &landing] {
            assert_eq!(
                unblock_case(&candidate.item, &candidate.runs, refused_run(candidate)).map(drop),
                verdict(candidate).unblock,
                "{candidate:?}"
            );
        }
        assert_eq!(
            unblock_case(&escalation.item, &escalation.runs, None),
            Ok(UnblockCase::FollowRun(run_of(&escalation).id))
        );
        assert_eq!(
            unblock_case(&crashed.item, &crashed.runs, None),
            Ok(UnblockCase::Resume(run_of(&crashed).id))
        );
        assert_eq!(
            unblock_case(&reopen.item, &reopen.runs, None),
            Ok(UnblockCase::Reopen)
        );
        assert!(unblock_case(&open.item, &open.runs, None).is_err());
        assert_eq!(
            unblock_case(&landing.item, &landing.runs, refused_run(&landing)),
            Ok(UnblockCase::RetryLanding(landing.refused[0].run))
        );
    }

    /// MOD-125 M3 D6: a run's cancel greys by `cancel_enabled`, which admits every live status,
    /// `stopped` included (the way out of every stopped run), and refuses a finished one.
    #[test]
    fn cancel_is_enabled_over_a_stopped_run_and_refused_over_a_finished_one() {
        let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let cancel = |status: RunStatus| {
            let row = run(1, &open, status, Some(snapshot(1)), 1);
            let id = row.id;
            verdicts(
                &open,
                &[(row, Vec::new())],
                &[],
                &LiveChats::default(),
                None,
            )
            .runs
            .remove(&id)
            .expect("the run has its actions")
            .cancel
        };
        for live in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::AwaitingApproval,
            RunStatus::Stopped,
        ] {
            assert_eq!(cancel(live), Ok(()), "over a {live} run");
        }
        for finished in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
            assert!(cancel(finished).is_err(), "over a {finished} run");
        }
    }

    /// MOD-144: `R` greys by `start_enabled` over the item's runs, `create_run`'s own law: an
    /// `open` item over a live graph run (a `stopped` one included) is refused with the sentence
    /// `create_run` answers, naming the item's derived state; one over a finished, failed or
    /// cancelled run, or none, is admitted; `blocked` and `closed` are refused whatever the runs.
    #[test]
    fn start_is_refused_over_a_live_run_and_admitted_over_a_finished_one() {
        let refusal = |state: ItemState| {
            Err(
                EngineError::Store(StoreError::Constraint(htui_core::store::not_startable(
                    "FEAT-1", state,
                )))
                .to_string(),
            )
        };
        let start = |item: &Item, statuses: &[RunStatus]| {
            let runs: Vec<(Run, Vec<RunStep>)> = statuses
                .iter()
                .zip(1..)
                .map(|(status, n)| {
                    let hour = i64::try_from(n).expect("a few runs");
                    (run(n, item, *status, Some(snapshot(1)), hour), Vec::new())
                })
                .collect();
            verdicts(item, &runs, &[], &LiveChats::default(), None).run
        };
        let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);

        for (live, state) in [
            (RunStatus::Queued, ItemState::Queued),
            (RunStatus::Running, ItemState::Running),
            (RunStatus::AwaitingApproval, ItemState::NeedsYou),
            (RunStatus::Stopped, ItemState::Stopped),
        ] {
            assert_eq!(start(&open, &[live]), refusal(state), "over a {live} run");
            assert_eq!(
                start(&open, &[RunStatus::Done, live]),
                refusal(state),
                "a finished run before a {live} one does not free the item"
            );
        }
        for settled in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
            assert_eq!(start(&open, &[settled]), Ok(()), "over a {settled} run");
        }
        assert_eq!(start(&open, &[]), Ok(()), "with no run");

        let blocked = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
        assert_eq!(start(&blocked, &[]), refusal(ItemState::Blocked));
        let closed = item("FEAT", 1, ids::PROJECT_HTUI, Status::Closed);
        assert_eq!(
            start(&closed, &[RunStatus::Done]),
            refusal(ItemState::Closed)
        );
    }

    /// MOD-144 PD9: `u`'s refusal names the state the item's latest graph run gives it, so
    /// `unblock_case` reads every run, a finished one too, not the live ones alone.
    #[test]
    fn unblock_names_the_state_a_finished_run_leaves() {
        let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        for (settled, word) in [(RunStatus::Done, "done"), (RunStatus::Failed, "failed")] {
            let candidate = candidate(
                &open,
                vec![(run(1, &open, settled, Some(snapshot(1)), 1), Vec::new())],
            );
            assert_eq!(
                unblock_case(&candidate.item, &candidate.runs, None),
                Err(format!("item {} is `{word}`; nothing is blocked", open.id))
            );
            assert_eq!(
                verdict(&candidate).unblock,
                unblock_case(&candidate.item, &candidate.runs, None).map(drop)
            );
        }
    }

    fn status_request_row(
        item: &Item,
        run: &Run,
        step: Option<&RunStep>,
        requested_status: Status,
        resolution: Option<Resolution>,
        reason: &str,
        created_minute: i64,
    ) -> WaitingStatusRequest {
        WaitingStatusRequest {
            item: item.id,
            project: item.project_id,
            item_key: item.key.clone(),
            key_prefix: item.key_prefix.clone(),
            key_number: item.key_number,
            run_id: run.id,
            run_queued_at: run.queued_at,
            step_id: step.map(|s| s.id),
            step_position: step.map(|s| s.position),
            step_attempt: step.map(|s| s.attempt),
            step_fanout_index: step.map(|s| s.fanout_index),
            step_fanned: step.is_some_and(|s| s.fanout_index != 0),
            phase_name: step.map(|s| s.phase_name.clone()).unwrap_or_default(),
            request: StatusRequestId::new(),
            requested_status,
            resolution,
            reason: reason.to_owned(),
            created_at: demo_at(2, 0) + Duration::minutes(created_minute),
        }
    }

    /// MOD-154 D7: a pending status request is a `status request` row with formatted text
    /// (`request {status}[ ({resolution})]: {single-line reason}`), `since` = `created_at`,
    /// `step_label` = slot label when `step_id` is `Some` else `""`, and leaves `working`
    /// unaffected.
    #[test]
    fn a_status_request_is_a_row_with_collapsed_text_and_no_run_ownership() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let with_res = status_request_row(
            &item,
            &run,
            Some(&live),
            Status::Closed,
            Some(Resolution::Done),
            "all\n  checks\tpass",
            15,
        );
        let without_step =
            status_request_row(&item, &run, None, Status::Blocked, None, "needs  token", 20);

        let view = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            1,
            &[],
            Some(&[]),
            &[],
            &[with_res.clone(), without_step.clone()],
            &KeyQualifier::default(),
        );

        assert_eq!(view.working, 1, "status requests do not own their run");
        assert_eq!(
            view.rows,
            [
                WaitingRow {
                    subject: item_subject(&item),
                    project: ids::PROJECT_HTUI,
                    display_key: "FEAT-1".to_owned(),
                    run: Some(run.id),
                    step: Some(live.id),
                    step_label: "prd 0.1".to_owned(),
                    reason: WaitingReason::StatusRequest(with_res.request),
                    text: "request closed (done): all checks pass".to_owned(),
                    since: with_res.created_at,
                },
                WaitingRow {
                    subject: item_subject(&item),
                    project: ids::PROJECT_HTUI,
                    display_key: "FEAT-1".to_owned(),
                    run: Some(run.id),
                    step: None,
                    step_label: String::new(),
                    reason: WaitingReason::StatusRequest(without_step.request),
                    text: "request blocked: needs token".to_owned(),
                    since: without_step.created_at,
                },
            ]
        );
        assert_eq!(view.rows[0].reason.label(), "status request");
    }

    /// MOD-154 D7: on one step, `StatusRequest` sorts after `Permission`, `Draft`, and
    /// `RequirementDraft`; a step-less `StatusRequest` (`step_missing = true`) sorts after step
    /// rows of the same run.
    #[test]
    fn status_request_sorts_after_drafts_on_step_and_last_when_stepless() {
        let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
        let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
        let live = step(1, &run, (0, 1, 0), StepStatus::Running);
        let asked = permission(&item, &run, &live, Some("edit"), 1);
        let item_draft = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 2);
        let req_draft = requirement_draft(
            (&item, &run, &live),
            2,
            "@platform",
            (RequirementDraftOp::New, "ENT"),
            ("B", 3),
        );
        let step_req =
            status_request_row(&item, &run, Some(&live), Status::Open, None, "on step", 4);
        let stepless_req = status_request_row(
            &item,
            &run,
            None,
            Status::Closed,
            Some(Resolution::Withdrawn),
            "stepless",
            5,
        );

        let reasons: Vec<(Option<StepId>, WaitingReason)> = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            1,
            &[],
            Some(&[asked]),
            &[req_draft.clone(), item_draft.clone()],
            &[stepless_req.clone(), step_req.clone()],
            &KeyQualifier::default(),
        )
        .rows
        .into_iter()
        .map(|row| (row.step, row.reason))
        .collect();

        assert_eq!(
            reasons,
            [
                (Some(live.id), WaitingReason::Permission),
                (Some(live.id), WaitingReason::Draft(item_draft.draft)),
                (
                    Some(live.id),
                    WaitingReason::RequirementDraft(req_draft.draft)
                ),
                (
                    Some(live.id),
                    WaitingReason::StatusRequest(step_req.request)
                ),
                (None, WaitingReason::StatusRequest(stepless_req.request)),
            ]
        );
    }
}
