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
mod tests;
