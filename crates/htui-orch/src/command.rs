//! The nine operator commands of ANA-2 §6.2 (`docs/ANA-2.md:1557-1572`) and their enabling
//! guards: `StartRun`, `AnswerGate`, `RetryStep`, `CancelRun`, `SelectFanout`, `PromoteStep`,
//! `AcceptArtifact`, `Unblock` and `CloseOut`. §6.2's `CancelStep` and `OpenArtifact` are not
//! built (MOD-4 plan D178, D173): `CancelRun` is the one cancel, and an artefact is a read.
//!
//! §6.2's table has an "Enabled when" column, and the Runs tab (milestone 6) greys an action out
//! by exactly the rule the engine refuses it by. That only stays true if there is one rule, so the
//! rules live here as free functions over rows — no store handle, no clock, no engine — and both
//! callers read them. A guard that needs a row the caller has not got is a guard the Runs tab will
//! quietly reimplement.
//!
//! Milestone 6 makes that one function per verb (blueprint D184): [`retry_admitted`],
//! [`promote_enabled`], [`accept_enabled`], [`unblock_enabled`], [`close_out_enabled`] and
//! [`cleanup_enabled`] are what the engine calls after its reads and before its lease, and what
//! `run_worker`'s greying read calls over the same rows. [`start_enabled`] mirrors `create_run`'s
//! live-run check (`htui_core::store::startable`, MOD-144) and is the one the engine does not
//! call.
//!
//! **[`Rest`] and [`EngineError`] live here rather than in `engine.rs`.** The blueprint's §5.1 puts
//! them beside the `Engine`, but [`CommandOutcome`] carries the first and the two guards return the
//! second, and `engine.rs` is still T4's stub — so they have to be in a module this task owns. The
//! home is defensible on its own terms: this is the vocabulary of the crate's command surface, and
//! milestone 6's Runs tab speaks it without ever constructing an `Engine`. T4 uses both from here.

use std::path::PathBuf;

use htui_agent::driver::AgentSessionRef;
use htui_core::model::{
    AcceptedReconfirm, AgentId, BoxId, COLLECT_KEY, Claim, CollectConsent, DocumentId, DraftId,
    GraphSnapshot, Item, ItemId, ItemState, RepoId, Resolution, Run, RunFacts, RunId, RunMode,
    RunStatus, RunStep, SnapshotPhase, Status, StepId, StepRole, StepStatus, WorkspaceId,
    latest_graph_run, latest_live_graph_run,
};
use htui_core::prompt::AssembleError;
use htui_core::store::StoreError;

use crate::graph::ResolveError;
use crate::isolate::IsolateError;
use crate::status::{RunFailure, group_at, latest_at, may_attempt};

/// What a human asks the orchestrator to do, in manual mode (ANA-2 §6.2, `docs/ANA-2.md:1557`).
///
/// Nine of §6.2's ten. `CancelStep` is not declared (MOD-4 plan D178): `CancelRun` is the one
/// cancel, and a cancelled step under a live run has no row in §4.3's run table. `OpenArtifact`
/// is not a command at all (plan D173): the Runs tab reads the document, and a read is not an
/// orchestrator verb. `CancelRun` joined in milestone 3 (plan D45): ANA-2 §12 criterion 13 is
/// stated as "cancelling a run", and the cleanup it triggers is what the criterion is about.
/// `SelectFanout` joined in milestone 4 (plan D65): criterion 10's human pick after a judge
/// failure is that command. Milestone 6 adds `PromoteStep`, `AcceptArtifact`, `Unblock` and
/// `CloseOut` (plan D161, D163, D166, D167).
///
/// **`AnswerGate` and `RetryStep` carry `run` as well as `step`** because there is no per-step read
/// on the store seam: `ReadStore::run_steps` is per run
/// (`crates/htui-core/src/store/traits.rs:149`) and no `step(id)` exists (blueprint H-11). Asking
/// the caller for the run it already knows is cheaper than adding a twentieth read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `R-TUI-2`'s `run` and `queue` (`docs/ANA-2.md:1571-1572`): resolve the item's graph, create
    /// and claim a run, and walk it until it rests.
    StartRun {
        /// The item to run. Its status moves `open -> queued` inside `create_run`.
        item: ItemId,
        /// `manual` this milestone; `auto` is §4.10's and changes no gate until milestone 7.
        mode: RunMode,
        /// `None` resolves to the project's primary repo, or to nothing when it has none; an
        /// explicit empty scope on an item with a primary repo is refused (plan D14).
        repo_scope: Option<Vec<RepoId>>,
        /// MOD-125 D3: the workspace the run is started from, recorded as `run.workspace_id`;
        /// `None` (a test, an unscoped caller) is never gated by a workspace stop.
        workspace: Option<WorkspaceId>,
        /// MOD-43 M1 (P6): the box this run goes to, from the picker: that machine's `local`
        /// target ([`box_target`](htui_core::store::WriteStore::box_target)), recorded as
        /// [`Picked`](htui_core::model::TargetSource::Picked), and a refusal writes nothing to
        /// the item (P8). `None` resolves the cascade.
        on: Option<BoxId>,
    },
    /// §6.2's `approve` and `reject with note`: a human answers a parked gate.
    AnswerGate {
        /// The run the step belongs to (blueprint H-11).
        run: RunId,
        /// The parked step.
        step: StepId,
        /// What the human decided.
        answer: GateAnswer,
    },
    /// §6.2's `retry`: supersede the answered or failed step and create the next attempt.
    RetryStep {
        /// The run the step belongs to (blueprint H-11).
        run: RunId,
        /// The step to retry.
        step: StepId,
    },
    /// §6.2's `cancel run` (plan D45): every live step to `cancelled`, the run to `cancelled`, and
    /// then ANA-2 §4.6's run-terminal cleanup.
    CancelRun {
        /// The run to stop. It carries no step: every one of them goes.
        run: RunId,
    },
    /// §6.2's `select` (`docs/ANA-2.md:1566`, criterion 10, plan D65): a human picks the winner of
    /// a fan-out slot the walk parked for selection (plan D50), and the walk goes on from it.
    SelectFanout {
        /// The parked run.
        run: RunId,
        /// The slot's `run_step.position`.
        position: i32,
        /// The slot's `run_step.attempt`.
        attempt: i32,
        /// The candidate that wins: a `fanout_index >= 0` step of the slot.
        winner: StepId,
    },
    /// §4.8's `promote to chat` (MOD-4 plan D163, blueprint D191, D192): the step keeps its row,
    /// is parked `awaiting_approval` with `promoted_at` set, and the answer says how its chat
    /// opens. No `run(kind = 'chat')` row is written.
    PromoteStep {
        /// The run the step belongs to (blueprint H-11).
        run: RunId,
        /// The step to promote.
        step: StepId,
        /// Blueprint D185: a chat of this process is live. A fact only the caller can know; the
        /// worker overwrites whatever a view sent, and a headless caller passes `false`.
        chat_open: bool,
    },
    /// §4.8's `accept artifact` (plan D166, blueprint D194): the promoted step's stage 5 — verify,
    /// capture, settle — and then the `AnswerGate(Approved)` tail, walking on at `position + 1`.
    AcceptArtifact {
        /// The run the step belongs to (blueprint H-11).
        run: RunId,
        /// The promoted step.
        step: StepId,
        /// Blueprint D185: a chat of this process is live **on this step**.
        chat_live: bool,
    },
    /// §4.3 verdict 1's `unblock` (plan D161): one human action clears a held item, in one of
    /// [`UnblockCase`]'s four ways.
    Unblock {
        /// The item to unblock.
        item: ItemId,
    },
    /// `R-TUI-9`'s close-out (plan D167): one `summary` document and the item `closed` as
    /// `resolution` (MOD-38 PRD D2), with the re-confirmed citations re-stamped in the same
    /// transaction (MOD-135 M2 D2). The engine builds the summary; the caller names the item, the
    /// resolution and what it accepted on the checklist: the Runs pane's picker starts on the
    /// checklist's proposal and sends the one picked (MOD-39 plan P13, MOD-135 M2 D1). The
    /// follow-up drafts it accepted there are minted in that same transaction, each with an
    /// `origin` link to the item (MOD-135 M3 D6).
    CloseOut {
        /// The item to close.
        item: ItemId,
        /// Why it closes (ANA-11 §4.2).
        resolution: Resolution,
        /// MOD-150 M2 D7 (R-ENT-9): the key of the item a `duplicate` close-out duplicates or a
        /// `superseded` one is superseded by, as the person typed it; a qualified `slug:KEY` is
        /// accepted. The engine resolves it in the item's project and the store records the link
        /// (`WorkerStore::close_out_accepted`'s `accept.names`); `None` names no item.
        names: Option<String>,
        /// The suspect citations the person re-confirmed on the checklist, each at the version
        /// shown; written in the close-out's transaction (`WorkerStore::close_out_accepted`,
        /// MOD-135 M2 D2).
        reconfirm: Vec<AcceptedReconfirm>,
        /// The pending follow-up drafts the person accepted on the checklist; each is minted as
        /// proposed, in the close-out's transaction (`DraftStore::close_out_with_follow_ups`,
        /// MOD-135 M3 D6); empty accepts none.
        follow_ups: Vec<DraftId>,
    },
    /// MOD-132 M2 P10: a person's collect of a driven run waiting at its `collect` stage. Every
    /// repo of the run still to collect is requested, with its consent out of `consents`, and the
    /// run's driving box collects them ([`Engine::collect_run`](crate::Engine::collect_run)): at
    /// once when the process that serves the command drives it, else at that box's next command
    /// poll.
    Collect {
        /// The parked run.
        run: RunId,
        /// A person's consent to a repo's collect that needs one, by repo; a repo not named here
        /// is requested with none.
        consents: Vec<(RepoId, CollectConsent)>,
    },
}

/// A human's verdict on a parked gate (`docs/ANA-2.md:1559-1560`).
///
/// `Skipped` is §4.8's "accept artifact" shape — the gate passes without the agent having earned
/// it — and is admitted by [`answer_gate_enabled`] on the same terms as `Approved` minus the
/// document, because the human is the producer in that path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAnswer {
    /// The step's artefact is accepted; the walk advances to `position + 1`.
    Approved,
    /// The step's artefact is rejected, with the note that becomes the step's `gate_note` and,
    /// when the phase is loopable, the review loop's input (§4.4).
    Rejected {
        /// `run_step.gate_note`; ANA-2's `reject with note` action requires one.
        note: String,
    },
    /// The gate is passed without an approval verdict: the human supplied the artefact.
    Skipped,
}

/// Where a walk stopped, and why.
///
/// `position` is the snapshot position the walk was on when it stopped, and is `None` exactly when
/// the run finished — there is no position left to name.
///
/// **`failure` is populated only by the transition that caused the stop**, and is then the same
/// value that was written to `run.failure` (except on the escalation path, where a parked run's
/// `failure` stays NULL by blueprint A-4 and this is the only place the caller can read the
/// reason). It is `None` — even for a run whose `run.failure` is set — whenever the walk merely
/// *found* the run already terminal or already parked, from an earlier call or another process:
/// `RunFailure`'s `Display` is one-way by plan D12, so reconstructing the variant from the column
/// would mean a second copy of that grammar. `run.failure` is the durable record; this field is
/// what the call that ended the run reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rest {
    /// The run's status after the walk stopped.
    pub run: RunStatus,
    /// The position the walk rested on; `None` when every position is `done`.
    pub position: Option<i32>,
    /// Why, when the stop was a refusal or a failure.
    pub failure: Option<RunFailure>,
}

/// What a dispatched [`Command`] answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// [`Command::StartRun`]: the run that was created, and where its first walk stopped.
    Started {
        /// The new `run.id`.
        run: RunId,
        /// Where the walk rested.
        rest: Rest,
    },
    /// [`Command::AnswerGate`]: where the resumed walk stopped.
    Answered {
        /// Where the walk rested.
        rest: Rest,
    },
    /// [`Command::RetryStep`]: the step that was superseded, and where the resumed walk stopped.
    Retried {
        /// The step the retry replaced.
        step: StepId,
        /// Where the walk rested.
        rest: Rest,
    },
    /// [`Command::SelectFanout`]: where the walk stopped after the winner was reconciled.
    Selected {
        /// Where the walk rested.
        rest: Rest,
    },
    /// [`Command::CancelRun`]: where the run stopped, which is where it was.
    Cancelled {
        /// The run's last position, and `Cancelled` as its status.
        rest: Rest,
    },
    /// [`Command::PromoteStep`]: the promoted step, where its run is parked, and how its chat
    /// opens.
    Promoted {
        /// The step, which keeps its id (criterion 17).
        step: StepId,
        /// Where the run rests: parked, since a promoted step waits on a human.
        rest: Rest,
        /// How the chat opens (blueprint D192). Boxed: it is the largest arm by far.
        opening: Box<Opening>,
    },
    /// [`Command::AcceptArtifact`]: where the walk stopped after the step was approved.
    Accepted {
        /// Where the walk rested.
        rest: Rest,
    },
    /// [`Command::Unblock`]: which of the four cases cleared the item.
    Unblocked {
        /// The item.
        item: ItemId,
        /// What was done (plan D161).
        case: UnblockCase,
        /// Where the resumed walk rested, for [`UnblockCase::Resume`]; `None` otherwise.
        rest: Option<Rest>,
    },
    /// [`Command::CloseOut`]: the `summary` document written, and the version it landed at.
    ClosedOut {
        /// The item, now `closed`.
        item: ItemId,
        /// `document.id` of the summary.
        summary: DocumentId,
        /// `document.version` of the summary.
        version: i32,
    },
    /// [`Command::Collect`]: the run's repos are requested; its driving box collects them.
    CollectRequested {
        /// The run.
        run: RunId,
    },
}

/// How a promoted step's chat opens (MOD-4 plan D163, blueprint D192).
///
/// There is no `AssembledPrompt` here: it is not `Eq` (`CommandOutcome` is), and its trim record
/// must not be written over the step's. The text and its digest are all a chat needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    /// `run_step.agent_id`: the agent the step ran on, which the chat drives.
    pub agent_id: AgentId,
    /// `agent.name`, for the chat header.
    pub agent_name: String,
    /// `run_step.model`.
    pub model: Option<String>,
    /// `run_step.phase_name`.
    pub phase: String,
    /// The step's own primary tree, else its first (ANA-2 `:1208-1213`).
    pub cwd: PathBuf,
    /// Every other tree of the step.
    pub extra_dirs: Vec<PathBuf>,
    /// Resume the step's own session, or open a fresh one with the handoff prompt.
    pub path: OpeningPath,
}

/// Which of §4.8's two openings a promoted step gets (blueprint D192, D193).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpeningPath {
    /// The step's own agent session, resumed; `text` is `promote::RESUME_OPENING`, recorded as the
    /// chat's first `follow_up`. `fallback` is the handoff opening the same promotion would have
    /// built: what the chat opens with instead when the resume fails (MOD-37 M5).
    Resume {
        /// The session id the step's `session_started` banner recorded.
        session_ref: AgentSessionRef,
        /// The first message the chat sends.
        text: String,
        /// The handoff the chat falls back to. Best effort (MOD-37 review M-1): `None` when it
        /// could not be built, and a resume that fails then fails the chat, as before M5.
        fallback: Option<HandoffText>,
    },
    /// A fresh session opened with the `handoff` role's assembled prompt.
    Handoff {
        /// The assembled, scrubbed handoff prompt.
        text: String,
        /// Its digest, as `AssembledPrompt::digest` computes it.
        digest: String,
    },
}

/// A built handoff prompt: what a `Resume` opening falls back to (MOD-37 M5, review M-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffText {
    /// The assembled, scrubbed handoff prompt.
    pub text: String,
    /// Its digest, as `AssembledPrompt::digest` computes it.
    pub digest: String,
}

impl OpeningPath {
    /// The handoff prompt and its digest, whichever opening this is (MOD-37 M5); `None` for a
    /// `Resume` whose fallback could not be built (review M-1).
    #[must_use]
    pub fn handoff(&self) -> Option<(&str, &str)> {
        match self {
            Self::Resume { fallback, .. } => fallback
                .as_ref()
                .map(|handoff| (handoff.text.as_str(), handoff.digest.as_str())),
            Self::Handoff { text, digest } => Some((text, digest)),
        }
    }
}

/// Which of §4.3 verdict 1's ways `Unblock` clears an item (MOD-4 plan D161; the fourth is
/// MOD-133 M2 E6's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnblockCase {
    /// The item is `blocked` and no run of it is live: back to `open`, and a new run may start.
    Reopen,
    /// The item is `blocked` and this run is parked (an escalation, `gate.rs`'s `escalate`): the
    /// item goes back to `open` (`blocked → open`); the parked run's `awaiting_approval` carries
    /// *needs you*, so the run's gate verbs reach it (R-4, MOD-144).
    FollowRun(RunId),
    /// The item is `open` over this run, parked where a crashed command or a refused reconcile
    /// left it (R-7, plan D132): the run is resumed.
    Resume(RunId),
    /// MOD-133 M2 E6: the item is `open`, no run of it is live, and its latest graph run, this
    /// one, is `done` and holds a `refused` integration record: every refused record of the run
    /// goes back to `pending`, and the box's executing process lands them.
    RetryLanding(RunId),
}

/// MOD-130 M2 R1 F1: the note a target refusal writes on its item, and the tail of
/// [`EngineError::TargetRefused`]'s sentence: the refusal, then the level that chose the target
/// (`target dev docker is docker, …; chosen by its project`).
#[must_use]
pub fn target_refusal_note(
    refusal: &htui_core::model::TargetRefusal,
    level: htui_core::model::TargetSource,
) -> String {
    format!("{refusal}; chosen by {}", level.chosen_by())
}

/// Why the engine refused, or what it could not get past.
///
/// The transparent arms are the seams the walk borrows — the store, resolution, the isolator, the
/// prompt assembler, the recorder and the driver — and carry their own sentences. The named arms
/// are the walk's own refusals, and each of them is a row a human can read, per ANA-2 invariant 7
/// (`docs/ANA-2.md:132-135`).
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The store refused a read or a write.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The item's graph could not be resolved into a snapshot.
    #[error(transparent)]
    Resolve(#[from] ResolveError),
    /// The run is not in the status the command needs — a `queued` run handed to the walk, say.
    #[error("run {run} is `{status}`; expected `{expected}`")]
    RunStatus {
        /// The run read.
        run: RunId,
        /// What it actually is.
        status: RunStatus,
        /// What the command needs it to be.
        expected: &'static str,
    },
    /// The step is not in a status this command is enabled at (ANA-2 §6.2's "Enabled when").
    #[error("step {step} is `{status}`; expected `{expected}` (ANA-2 §6.2)")]
    NotGated {
        /// The step read.
        step: StepId,
        /// What it actually is.
        status: StepStatus,
        /// The statuses the command is enabled at.
        expected: &'static str,
    },
    /// Plan D65: a fan-out retry named a member of a slot a later attempt already replaced, so
    /// there is nothing for it to retry — the position's latest slot is the only one admitted.
    /// Plan D134 applies the same rule to a single step's retry.
    #[error("step {step} is in attempt {attempt}; retry names a member of the latest, {latest}")]
    StaleSlot {
        /// The step named.
        step: StepId,
        /// Its `attempt`.
        attempt: i32,
        /// The position's latest attempt, whose members a retry may name.
        latest: i32,
    },
    /// ANA-2 §12 criterion 5 (`docs/ANA-2.md:2096`): approving a step that produced no artefact.
    #[error("step {step} has no `{kind}` document; approve needs one (ANA-2 §6.2)")]
    MissingOutputForApproval {
        /// The step that would have been approved.
        step: StepId,
        /// `step_graph_phase.output_kind`, named so the human knows what to write.
        kind: String,
    },
    /// The retry budget is spent (plan D3's prospective predicate).
    #[error("step {step} is at attempt {attempt}; retry_limit {retry_limit} permits no more")]
    RetryExhausted {
        /// The step that would have been retried.
        step: StepId,
        /// Its current `attempt`.
        attempt: i32,
        /// `SnapshotPhase::retry_limit`, the number of *additional* attempts (`:485-487`).
        retry_limit: i32,
    },
    /// Blueprint F-J / R-4: a `blocked` item is not walked until [`Command::Unblock`] clears it
    /// (`docs/ANA-2.md:1568-1569`, MOD-4 plan D161).
    #[error("item {item} is blocked; `Unblock` (`u`) clears it (ANA-2 §4.3)")]
    ItemBlocked {
        /// The item holding the walk.
        item: ItemId,
    },
    /// Plan D83: why `claim_run` refused — the box is at `max_concurrent_items`, or the run's
    /// scope overlaps a live one under ANA-2 §4.7's rules L, I or P, or the run's workspace is
    /// stopped (MOD-125 D5). The run stays `queued`, and `Engine::claim` re-attempts it (plan
    /// D84).
    #[error("claim refused: {claim}")]
    ClaimRefused {
        /// The run that stayed queued.
        run: RunId,
        /// What `claim_run` answered; never [`Claim::Admitted`], and never
        /// [`Claim::MissingTags`], which is [`EngineError::MissingTags`] (MOD-7 milestone 3, D85).
        claim: Claim,
    },
    /// `R-ORCH-10` (MOD-7 milestone 3, D84): the item requires tags the run's target box has
    /// neither probed nor declared (MOD-130 M3 D9). At `StartRun`'s enqueue (`run: None`) no run
    /// row was written and the item is `blocked` with a note; at the claim (`run: Some`)
    /// `claim_run` failed the run and blocked its item inside the admission transaction, and the
    /// engine writes the note afterwards in a separate call, outside that transaction (D85, as rung
    /// 4 does). If the walk is preempted or a store call fails in between, the run stays `failed`
    /// and the item `blocked` without the note, and `run.failure` (`missing_tags_failure`'s
    /// sentence) is the lasting record. Permanent until the box gains the tags or the item drops
    /// them, so it is **not** [`EngineError::ClaimRefused`] and nothing re-queues it.
    #[error("item {item}: {}", htui_core::model::missing_tags_failure(.missing))]
    MissingTags {
        /// The item refused.
        item: ItemId,
        /// The run `claim_run` failed; `None` at enqueue, where no run exists.
        run: Option<RunId>,
        /// The missing tags: byte order, deduplicated, never empty.
        missing: Vec<String>,
    },
    /// MOD-130 M2 P10 (D1, D10): the target the cascade chose cannot run a run started here (a
    /// kind this build does not run, a retired target, a box elsewhere, a target not `ready`).
    /// Raised at enqueue, after resolution: no run row was written and the item is `blocked`
    /// with the refusal's sentence and the level that chose the target as a note
    /// (`Engine::refuse_target`; R1 F1: ``…; chosen by its project``). Permanent until the
    /// cascade or the target changes, so it is **not** [`EngineError::ClaimRefused`] and nothing
    /// re-queues it. A `Retired` refusal is the one soft case (R1 L2): only a race reaches it,
    /// so it writes no note and blocks nothing, and the next tick re-reads the cascade.
    #[error("item {item}: {}", target_refusal_note(.refusal, *.level))]
    TargetRefused {
        /// The item refused.
        item: ItemId,
        /// Why the run cannot start on the target.
        refusal: htui_core::model::TargetRefusal,
        /// MOD-130 M2 R1 F1: the cascade level that chose the target, named in the sentence
        /// ([`TargetSource::chosen_by`](htui_core::model::TargetSource::chosen_by)). Not `source`:
        /// `thiserror` takes a field of that name for the error's cause.
        level: htui_core::model::TargetSource,
    },
    /// Plan D86: a heartbeat's refresh touched zero rows, so another orchestrator took the lease
    /// and the walk was dropped where it stood, writing nothing further (ANA-2 `:1280-1282`).
    ///
    /// Plan D122 raises it too when refreshes kept failing until the lease was one interval from
    /// lapsing: past that point another box's sweep may take the lease at any moment, so the walk
    /// is treated as though it already had.
    #[error(
        "run {run}: its lease was taken by another orchestrator; this walk was abandoned (ANA-2 §4.9)"
    )]
    LeaseLost {
        /// The run whose walk was abandoned.
        run: RunId,
    },
    /// MOD-42 plan D10, I-6: the walk was asked to stop gracefully (a cancel, or a promote's
    /// preempt). Its session was cancelled with grace and every parked request answered
    /// `cancelled`; nothing was settled, so `cancel_leased` (or the promotion) owns every
    /// terminal status.
    #[error("run {run}: the walk was cancelled while it drove a session")]
    Cancelled {
        /// The run whose walk stopped.
        run: RunId,
    },
    /// Plan D87 (and blueprint A-1's resume): the run's lease is live and this process does not
    /// hold it, so nothing was written. A lease this process took before a write that then failed
    /// stays live until its TTL (blueprint H-7), and reads the same way meanwhile. Only a **live**
    /// lease reads this way (plan D130): a run no lease can be taken on for another reason — not
    /// `running`/`awaiting_approval`, or executing elsewhere with its lease lapsed — is
    /// [`EngineError::RunStatus`].
    #[error("run {run}: another orchestrator holds a live lease (ANA-2 §4.9)")]
    LeaseHeld {
        /// The run whose lease is held elsewhere.
        run: RunId,
    },
    /// Plan D125: a compare-and-set on the walk's path answered `Ok(false)`: the row was not in
    /// the status this walk last read, because another writer moved it (typically another box's
    /// sweep, after this walk's lease lapsed). The walk stops at once and writes nothing further,
    /// in particular no reconcile. This supersedes ANA-2's offline narrative ("the live session
    /// keeps running"): a walk that cannot prove its lease stops. A few failure and recovery
    /// writes are exempt, and the engine's `move_step` names them and why (plan D144).
    ///
    /// Built by [`stale_step`] and [`stale_run`], so the two row shapes read alike.
    #[error(
        "run {run}: {row} was not `{from}` when this walk moved it to `{to}`; another writer moved \
         it first, so the walk stopped (ANA-2 §4.9)"
    )]
    StaleWrite {
        /// The run the walk was driving.
        run: RunId,
        /// The row the compare-and-set named: `step <id>` or `the run`.
        row: String,
        /// The status the walk expected the row to hold.
        from: String,
        /// The status the walk tried to move it to.
        to: String,
    },
    /// The run carries a `graph_snapshot` at a version this engine does not read.
    #[error("run {run} snapshot v{v} is not readable by this engine")]
    SnapshotVersion {
        /// The run read.
        run: RunId,
        /// `GraphSnapshot::v` as stored.
        v: u32,
    },
    /// The run's own `graph_snapshot` cannot answer something the walk must ask of it: a position
    /// with no phase, or a step naming no agent.
    ///
    /// An **engine** invariant and not a store refusal. Invariant 2 makes the snapshot the single
    /// thing a live run reads (`docs/ANA-2.md:109-113`), so there is no second source to fall back
    /// to and nothing the store did wrong; reporting it as `StoreError::Constraint` would put an
    /// engine bug behind a variant milestone 6's `run_worker.rs` will be matching for store
    /// outages. The sentence is what a human reads, per invariant 7.
    #[error("run {run} snapshot: {reason}")]
    Snapshot {
        /// The run whose snapshot came up short.
        run: RunId,
        /// What was asked of it, in a readable sentence.
        reason: String,
    },
    /// The walk spent its whole iteration budget without reaching a rest.
    ///
    /// Every pass either creates a step, runs one, or stops, and both the retry budget and the
    /// review loop's are finite — so this is a net and not a bound: a row moved under the walk by
    /// another process (plan D17) ends in a refusal a human can read rather than in a spin.
    #[error("run {run}: the walk made {passes} passes without resting; a row moved under it")]
    Stalled {
        /// The run the walk could not rest.
        run: RunId,
        /// How many passes it made, which is the budget.
        passes: u32,
    },
    /// Stage 3 could not assemble the prompt.
    #[error(transparent)]
    Prompt(#[from] AssembleError),
    /// Scrub residue, or a refused write. **Two stages reach this variant**: stage 3, where
    /// [`htui_core::prompt::TrimRecord::to_value`] refuses the record before it is persisted, and
    /// stage 4, where the recorder refuses a payload. A reader of the run's failure reason cannot
    /// tell them apart — the variant is `#[error(transparent)]` and both are the same rule.
    #[error(transparent)]
    Record(#[from] htui_agent::RecordError),
    /// MOD-10 D13: the walk's secrets could not be resolved for the run's project. Its `Display`
    /// is the run's `secrets_refused: …` sentence; it never carries a value.
    #[error("{}", .0.refusal())]
    Secrets(htui_core::secret::SecretError),
    /// MOD-89 D3, D6: the session's trees hold env files on a provider project with
    /// `allow_env_files` off. Its `Display` is the run's `env_files_refused: …` sentence; it names
    /// the files, never a value.
    #[error("{}", crate::isolate::env_files::refused(.provider, .files))]
    EnvFiles {
        /// `project.secret_provider`.
        provider: String,
        /// What the scan found.
        files: crate::isolate::EnvFiles,
    },
    /// MOD-117 M3 D9: an `AcceptArtifact` refused because the run's components could not start
    /// (or nothing here can start them). Nothing was written; the accept can be tried again.
    #[error("{reason}")]
    Components {
        /// The run whose promoted step was to be accepted.
        run: RunId,
        /// The refusal's sentence, as the run's failure would read it.
        reason: String,
    },
    /// MOD-117 M3 R-D2: the walk's top found something the run's components need out of reach
    /// for now (the docker daemon, a docker or compose timeout, the keyring, Infisical). The run
    /// stays `running`, nothing is cancelled or cleaned up, and the runtime's back-off resumes it.
    #[error("{reason}")]
    ComponentsUnavailable {
        /// The run whose walk stopped.
        run: RunId,
        /// What is out of reach, as a sentence: `the run's components could not start: …`.
        reason: String,
    },
    /// The driver failed, or the session's stream closed before its `done`.
    #[error(transparent)]
    Driver(#[from] htui_agent::error::DriverError),
    /// Plan D65: `SelectFanout` on a slot holding one candidate — a `fan_out = 1` phase, whose one
    /// step is answered through `AnswerGate` instead.
    #[error(
        "run {run} position {position} attempt {attempt} holds one candidate; there is nothing to select"
    )]
    NotAFanout {
        /// The run named.
        run: RunId,
        /// The slot's position.
        position: i32,
        /// The slot's attempt.
        attempt: i32,
    },
    /// Plan D65: the slot already has a winner — a double click, or a judge that won the race.
    #[error("run {run} position {position} attempt {attempt} already selected step {selected}")]
    AlreadySelected {
        /// The run named.
        run: RunId,
        /// The slot's position.
        position: i32,
        /// The slot's attempt.
        attempt: i32,
        /// The candidate carrying `selected = true`.
        selected: StepId,
    },
    /// Plan D65: the named winner is not one of the slot's candidates — another slot's step, or
    /// the judge.
    #[error("step {step} is not a candidate of run {run} position {position} attempt {attempt}")]
    NotACandidate {
        /// The step named as the winner.
        step: StepId,
        /// The run named.
        run: RunId,
        /// The slot's position.
        position: i32,
        /// The slot's attempt.
        attempt: i32,
    },
    /// ANA-2 `:754-758`: a retried group starts from the base its retired slot started from, and
    /// that slot's `before_hash` rows do not name one — two bases for a repository, or a
    /// repository of the scope with none. Starting from `HEAD` instead would start the group
    /// from wherever a retired `shared_serialized` sibling left the checkout.
    #[error("run {run} position {position} attempt {attempt}: no base to start from: {reason}")]
    GroupBase {
        /// The run named.
        run: RunId,
        /// The group's position.
        position: i32,
        /// The attempt that would have started.
        attempt: i32,
        /// What the retired rows say, in a readable sentence.
        reason: String,
    },
    /// Stage 2 or stage 5's isolation verb refused. **Not in the blueprint's §5.1 list**, which
    /// leaves the engine no way to carry an `Isolator`'s own failure; added here.
    #[error(transparent)]
    Isolate(#[from] IsolateError),
    /// MOD-4 plan D161: `Unblock` found nothing it may clear. `why` names what holds the item —
    /// nothing, a walking run, or a gate a human answers instead.
    #[error("item {item} is `{}`; {why}", .state.word())]
    NotBlocked {
        /// The item named.
        item: ItemId,
        /// Its display state (MOD-144): the stored status over the latest graph run.
        state: ItemState,
        /// What holds it, in a sentence ([`nothing_is_blocked`], [`run_is_walking`],
        /// [`run_waits_at_a_gate`], [`nothing_is_refused`]).
        why: String,
    },
    /// Plan D166: `AcceptArtifact` on a step that was never promoted (ANA-2 §4.8).
    #[error(
        "step {step} was not promoted to chat; accept artifact needs a promoted step (ANA-2 §4.8)"
    )]
    NotPromoted {
        /// The step named.
        step: StepId,
    },
    /// Blueprint D191: a fan-out candidate is one of several; the slot's winner is chosen by
    /// `SelectFanout`, not by promoting one of them.
    #[error("step {step} is a fan-out candidate; select a winner instead of promoting one")]
    PromoteCandidate {
        /// The candidate named.
        step: StepId,
    },
    /// MOD-139 M2 D1: an operator verb named a part or a stage row, which no node maps to.
    #[error("{}", role_row(.step, .role))]
    RoleRow {
        /// The row named.
        step: StepId,
        /// Its role: `part` or `stage`.
        role: StepRole,
    },
    /// MOD-139 M3 D6 (Confirm 3, blueprint P-2, P-3): an answer that would land an integrate step
    /// parked on a part its capture does not hold. Retry, while the budget allows, or reject (the
    /// divided node's `fails` edge, else the run ends `rejected`) is the way on (ruling R-5).
    #[error(
        "step {step} is parked on integrate_incomplete: approving, skipping or promoting it would \
         land it without a part; retry or reject it instead"
    )]
    IntegrateIncomplete {
        /// The parked integrate step.
        step: StepId,
    },
    /// MOD-44 R1 O-H2: a driven run's step works in the run's place on its target (a container),
    /// whose paths and tools a chat on this box cannot reach, so it is not promoted. Carrying the
    /// place into the chat is MOD-186's.
    #[error(
        "step {step} ran in its run's container on the target, not on this box; a chat with it is \
         not supported yet"
    )]
    PromoteDriven {
        /// The driven run's step named.
        step: StepId,
    },
    /// MOD-139 M3 Confirm 3 (T3 repair 2): a landing answer on an integrate step whose park
    /// outranked its post-check (`missing_output`, a deadline, a cap, a crashed session), so its
    /// note does not say `integrate_incomplete`; the post-check, re-run over the step's recorded
    /// capture, still finds parts it does not hold. Retry or reject is the way on (ruling R-5).
    #[error(
        "step {step}: {}; approving or skipping it would land it without a part; retry or reject \
         it instead",
        crate::status::integrate_incomplete(.node, .parts)
    )]
    IntegrateUnmerged {
        /// The parked integrate step.
        step: StepId,
        /// The divided node's name.
        node: String,
        /// The parts' keys the capture does not hold, plan order.
        parts: Vec<String>,
    },
    /// MOD-139 M3 ruling R-1: a promoted integrate step could be accepted before its post-check,
    /// so no integrate row is promoted; a divided node lands only through its own settle.
    #[error(
        "step {step} is an integrate step: promoting it would land it without its post-check; \
         answer or retry it instead"
    )]
    PromoteIntegrate {
        /// The integrate step named.
        step: StepId,
    },
    /// Blueprint D185: a chat of this process is live. `None` for a promotion, which the one Chat
    /// tab cannot host beside another session; `Some` for an accept of the step being chatted with.
    #[error("{}", chat_is_live(.step))]
    ChatLive {
        /// The step whose chat is live, when the refusal is about one step.
        step: Option<StepId>,
    },
    /// Blueprint D194: the accepted artefact failed its `verify_command`. The outcome is recorded
    /// and the step stays promoted, so the fix belongs in the chat.
    #[error(
        "step {step}: the verify command failed (exit {}); fix it in the chat, then accept again",
        exit_code_text(.exit_code)
    )]
    AcceptVerifyFailed {
        /// The promoted step.
        step: StepId,
        /// The command's exit code, when it had one.
        exit_code: Option<i32>,
    },
    /// Plan D167, ANA-35 §7.1: close-out needs an item that is not `closed`.
    #[error(
        "item {item} is `{}`; close-out needs an `open` or `blocked` item (ANA-11 §4.2)",
        .state.word()
    )]
    NotClosable {
        /// The item named.
        item: ItemId,
        /// Its display state (MOD-144).
        state: ItemState,
    },
    /// Plan D177 (R-25): a manual cleanup retry is for a run that has finished.
    #[error("run {run} is `{status}`; a cleanup retry is for a finished run (R-25)")]
    NotTerminal {
        /// The run named.
        run: RunId,
        /// Its status.
        status: RunStatus,
    },
    /// MOD-132 M2 P9, P10: a collect asked of a run that is not waiting at its `collect` stage,
    /// or with nothing to collect. `NotBlocked` is not reused: it names an item and its state.
    #[error("run {run} cannot be collected: {why}")]
    NotCollecting {
        /// The run named.
        run: RunId,
        /// Why, in a sentence ([`not_driven`], [`not_waiting_to_collect`],
        /// [`nothing_to_collect`]).
        why: String,
    },
}

/// [`EngineError::RoleRow`]'s two sentences (MOD-139 M2 D1).
fn role_row(step: &StepId, role: &StepRole) -> String {
    match role {
        StepRole::Part => format!("step {step} is a part; a part is driven by its divided node"),
        other => format!("step {step} is a `{other}` row; htui drives it, not an operator verb"),
    }
}

/// [`EngineError::ChatLive`]'s two sentences.
fn chat_is_live(step: &Option<StepId>) -> String {
    match step {
        None => "end the open chat first (Chat tab, Esc Esc)".to_owned(),
        Some(step) => {
            format!("step {step} is being chatted with; end that chat first (Chat tab, Esc Esc)")
        }
    }
}

/// [`EngineError::AcceptVerifyFailed`]'s exit code, or `none` for a command that had none.
fn exit_code_text(code: &Option<i32>) -> String {
    code.map_or_else(|| "none".to_owned(), |code| code.to_string())
}

/// [`EngineError::NotCollecting`]'s `why` for a run whose target is this box: it has nothing
/// to collect (MOD-132 M2 P1).
#[must_use]
pub fn not_driven() -> String {
    "it runs on this box, so its work is here already".to_owned()
}

/// [`EngineError::NotCollecting`]'s `why` for a driven run that is not waiting at its `collect`
/// stage: it is still walking, or it ended (MOD-132 M2 P9).
#[must_use]
pub fn not_waiting_to_collect(status: RunStatus) -> String {
    format!("it is `{status}`, not waiting at its collect stage")
}

/// [`EngineError::NotCollecting`]'s `why` when every repo of the run is collected already, or
/// none was asked for (MOD-132 M2 P10).
#[must_use]
pub fn nothing_to_collect() -> String {
    "no repo of it is waiting to be collected".to_owned()
}

/// [`EngineError::NotBlocked`]'s `why` when the item is not held by anything `Unblock` clears.
#[must_use]
pub fn nothing_is_blocked() -> String {
    "nothing is blocked".to_owned()
}

/// [`EngineError::NotBlocked`]'s `why` when [`UnblockCase::RetryLanding`] found no `refused`
/// record left to retry: another press, or another process, retried it first (MOD-133 M2 E6).
#[must_use]
pub fn nothing_is_refused() -> String {
    "no landing is refused; it was retried already".to_owned()
}

/// [`EngineError::NotBlocked`]'s `why` when a run of the item is walking or queued.
#[must_use]
pub fn run_is_walking(run: RunId, status: RunStatus) -> String {
    format!("run {run} is `{status}`")
}

/// [`EngineError::NotBlocked`]'s `why` when the item's run waits at a gate a human answers.
#[must_use]
pub fn run_waits_at_a_gate(run: RunId) -> String {
    format!("run {run} is parked at a gate; answer it")
}

/// §6.2's "Enabled when" for `approve`, `reject with note` and `accept artifact`
/// (`docs/ANA-2.md:1559-1560`).
///
/// `has_output` is "a document of `phase.output_kind` produced by *this step* exists", which the
/// caller resolves with `ReadStore::documents_of_kinds`
/// (`crates/htui-core/src/store/traits.rs:100`) filtered on `produced_by_step_id`. It is passed
/// rather than read so that this stays a pure function of rows, and so that criterion 5's "and no
/// write happens" is structurally true: the guard cannot write, because it holds no store.
///
/// The `phase` argument is not in the blueprint's §4.4 sketch, which passes only the step: it is
/// needed because [`EngineError::MissingOutputForApproval`] names the missing `output_kind` and
/// `RunStep` carries `phase_name` but no kind. Its presence also makes the two guards symmetric.
///
/// # Errors
/// [`EngineError::NotGated`] when the step is not `awaiting_approval`;
/// [`EngineError::MissingOutputForApproval`] when [`GateAnswer::Approved`] meets a step with no
/// artefact.
pub fn answer_gate_enabled(
    step: &RunStep,
    phase: &SnapshotPhase,
    has_output: bool,
    answer: &GateAnswer,
) -> Result<(), EngineError> {
    if step.status != StepStatus::AwaitingApproval {
        return Err(EngineError::NotGated {
            step: step.id,
            status: step.status,
            expected: "awaiting_approval",
        });
    }
    // Only `Approved` needs the artefact. `Rejected` is a verdict on its absence as much as on its
    // content, and `Skipped` is §4.8's path where the human is the producer.
    if matches!(answer, GateAnswer::Approved) && !has_output {
        return Err(EngineError::MissingOutputForApproval {
            step: step.id,
            kind: phase.output_kind.clone(),
        });
    }
    Ok(())
}

/// MOD-139 M3 D6 (Confirm 3): `Err(IntegrateIncomplete)` for an `awaiting_approval` integrate
/// row `parked_unmerged` (`gate::parked_unmerged`) read true; `Ok(())` for every other row.
/// Called for the answers that land a step, `Approved` and `Skipped` (blueprint P-2); `Rejected`
/// and `RetryStep` stay open.
///
/// # Errors
/// [`EngineError::IntegrateIncomplete`].
pub fn unmerged_park(step: &RunStep, parked_unmerged: bool) -> Result<(), EngineError> {
    if step.role == StepRole::Integrate
        && step.status == StepStatus::AwaitingApproval
        && parked_unmerged
    {
        return Err(EngineError::IntegrateIncomplete { step: step.id });
    }
    Ok(())
}

/// MOD-139 M3 ruling R-1 (and Confirm 3, blueprint P-3): no integrate row is promoted. A park on
/// `integrate_incomplete` answers [`unmerged_park`]'s refusal; every other integrate row
/// [`EngineError::PromoteIntegrate`]. `Ok(())` for every other row.
///
/// # Errors
/// [`EngineError::IntegrateIncomplete`] or [`EngineError::PromoteIntegrate`].
pub fn integrate_promotion(step: &RunStep, parked_unmerged: bool) -> Result<(), EngineError> {
    if step.role != StepRole::Integrate {
        return Ok(());
    }
    unmerged_park(step, parked_unmerged)?;
    Err(EngineError::PromoteIntegrate { step: step.id })
}

/// §6.2's "Enabled when" for `retry` (`docs/ANA-2.md:1561`): the step is `awaiting_approval` or
/// `failed`, and the attempt about to be created is within budget.
///
/// The budget is [`may_attempt`] on `step.attempt + 1`, not on `step.attempt`: plan D3's
/// prospective reading, which is the only one under which the shipped `retry_limit = 1` permits the
/// two attempts `docs/ANA-2.md:487` says it does.
///
/// **An interrupted step is exempt from the budget** (blueprint A-8): a `failed` step whose
/// `gate_note` starts with `interrupted` was failed by the recovery sweep after a crash, which
/// plan D92 says "is not the agent's failed settle". The budget bounds automatic retries, and a
/// human choosing to retry after a crash is not one.
///
/// `steps` are the run's rows: only the position's latest attempt ([`latest_at`]) is retryable
/// (plan D134), as a fan-out retry names only a member of the latest slot.
///
/// Two things this guard deliberately does **not** check, because they need rows it is not given:
/// that the run is non-terminal, and that the item is not `blocked`
/// ([`EngineError::ItemBlocked`], blueprint F-J). Both are [`retry_admitted`]'s, the whole order
/// the engine and the Runs tab share (blueprint D184).
///
/// # Errors
/// [`EngineError::NotGated`] for any other step status; [`EngineError::StaleSlot`] for an attempt
/// a later one replaced; [`EngineError::RetryExhausted`] when the budget is spent.
pub fn retry_enabled(
    steps: &[RunStep],
    step: &RunStep,
    phase: &SnapshotPhase,
) -> Result<(), EngineError> {
    if !matches!(
        step.status,
        StepStatus::AwaitingApproval | StepStatus::Failed
    ) {
        return Err(EngineError::NotGated {
            step: step.id,
            status: step.status,
            expected: "awaiting_approval | failed",
        });
    }
    // Plan D134: a later attempt already replaced this one, so there is nothing for a retry to
    // replace — and A-8's exemption below must not reach an older interrupted row.
    latest_attempt(steps, step)?;
    if !may_attempt(step.attempt + 1, phase.retry_limit) && !interrupted(step) {
        return Err(EngineError::RetryExhausted {
            step: step.id,
            attempt: step.attempt,
            retry_limit: phase.retry_limit,
        });
    }
    Ok(())
}

/// Plan D134: `step` is its position's latest attempt ([`latest_at`] over the run's `steps`), so
/// a verb on it names the row the walk reads. An attempt a later one replaced is
/// [`EngineError::StaleSlot`].
fn latest_attempt(steps: &[RunStep], step: &RunStep) -> Result<(), EngineError> {
    match latest_at(steps, step.position) {
        Some(latest) if latest.attempt != step.attempt => Err(EngineError::StaleSlot {
            step: step.id,
            attempt: step.attempt,
            latest: latest.attempt,
        }),
        _ => Ok(()),
    }
}

/// Blueprint A-8: a `failed` step whose `gate_note` the sweep wrote (`interrupted`, or
/// `interrupted, tree not reset`, plan D115). The prefix is the whole rule, as the blueprint
/// states it; no settle of the walk's own writes a note that starts with it.
fn interrupted(step: &RunStep) -> bool {
    step.status == StepStatus::Failed
        && step
            .gate_note
            .as_deref()
            .is_some_and(|note| note.starts_with("interrupted"))
}

/// §6.2's "Enabled when" for `select` (`docs/ANA-2.md:1566`, plan D65).
///
/// `slot` is `status::group_at(steps, position, attempt)`: the slot's candidates, judge excluded.
/// The run is `awaiting_approval` — D50's park is the only way a group reaches a human — the slot
/// holds more than one candidate, none of them is `selected` yet, and `winner` is one of them at
/// `done | awaiting_approval`, which is exactly what `WriteStore::select_fanout` accepts
/// (`crates/htui-core/src/store/traits.rs:821-824`) — so a pick this guard admits is never refused
/// by the write.
///
/// **A group parked because its winner's reconcile was refused is not selected again** (blueprint
/// R-7): it carries `selected = true` and is refused here as [`EngineError::AlreadySelected`].
/// `Unblock` (`u`, MOD-4 plan D161 case 3) resumes that run and retries the reconcile.
///
/// # Errors
/// [`EngineError::RunStatus`], [`EngineError::NotAFanout`], [`EngineError::AlreadySelected`],
/// [`EngineError::NotACandidate`] or [`EngineError::NotGated`], in that order.
pub fn select_enabled(
    run: &Run,
    slot: &[&RunStep],
    winner: StepId,
    position: i32,
    attempt: i32,
) -> Result<(), EngineError> {
    parked(run)?;
    if slot.len() < 2 {
        return Err(EngineError::NotAFanout {
            run: run.id,
            position,
            attempt,
        });
    }
    unselected(run, slot, position, attempt)?;
    let Some(candidate) = slot.iter().find(|step| step.id == winner) else {
        return Err(EngineError::NotACandidate {
            step: winner,
            run: run.id,
            position,
            attempt,
        });
    };
    if !matches!(
        candidate.status,
        StepStatus::Done | StepStatus::AwaitingApproval
    ) {
        return Err(EngineError::NotGated {
            step: candidate.id,
            status: candidate.status,
            expected: "done | awaiting_approval",
        });
    }
    Ok(())
}

/// §6.2's `retry` on a member of a parked fan-out slot (plan D65, blueprint F-D): the whole group
/// is retired and admitted again at `attempt + 1`.
///
/// [`retry_enabled`] cannot answer it: a parked group's candidates are `done`, and a candidate is
/// never `awaiting_approval` (D50). So the guard reads the run — `awaiting_approval` — the slot —
/// nothing `selected` — and the budget, [`may_attempt`] on the slot's `attempt + 1`.
///
/// # Errors
/// [`EngineError::RunStatus`], [`EngineError::NotAFanout`] for an empty slot,
/// [`EngineError::AlreadySelected`] or [`EngineError::RetryExhausted`].
pub fn retry_group_enabled(
    run: &Run,
    slot: &[&RunStep],
    phase: &SnapshotPhase,
) -> Result<(), EngineError> {
    parked(run)?;
    let Some(first) = slot.first() else {
        return Err(EngineError::NotAFanout {
            run: run.id,
            position: phase.position,
            attempt: 0,
        });
    };
    unselected(run, slot, first.position, first.attempt)?;
    if !may_attempt(first.attempt + 1, phase.retry_limit) {
        return Err(EngineError::RetryExhausted {
            step: first.id,
            attempt: first.attempt,
            retry_limit: phase.retry_limit,
        });
    }
    Ok(())
}

/// Plan D125's refusal for a `transition_step` that answered `Ok(false)` on the walk's path.
#[must_use]
pub fn stale_step(run: RunId, step: StepId, from: StepStatus, to: StepStatus) -> EngineError {
    EngineError::StaleWrite {
        run,
        row: format!("step {step}"),
        from: from.to_string(),
        to: to.to_string(),
    }
}

/// Plan D125's refusal for a `transition_run` that answered `Ok(false)` on the walk's path.
#[must_use]
pub fn stale_run(run: RunId, from: RunStatus, to: RunStatus) -> EngineError {
    EngineError::StaleWrite {
        run,
        row: "the run".to_owned(),
        from: from.to_string(),
        to: to.to_string(),
    }
}

/// Both group guards' first clause: the run is parked for a human (plan D50).
fn parked(run: &Run) -> Result<(), EngineError> {
    if run.status == RunStatus::AwaitingApproval {
        return Ok(());
    }
    Err(EngineError::RunStatus {
        run: run.id,
        status: run.status,
        expected: "awaiting_approval",
    })
}

/// Both group guards' slot clause: no candidate carries `selected = true` yet.
fn unselected(
    run: &Run,
    slot: &[&RunStep],
    position: i32,
    attempt: i32,
) -> Result<(), EngineError> {
    match slot.iter().find(|step| step.selected == Some(true)) {
        None => Ok(()),
        Some(selected) => Err(EngineError::AlreadySelected {
            run: run.id,
            position,
            attempt,
            selected: selected.id,
        }),
    }
}

/// §6.2's "Enabled when" for `cancel run` (plan D45): the run has not finished.
///
/// The five live statuses: `queued`, `running`, `awaiting_approval`, `stopped` and `waiting`
/// (MOD-143 S1). `RunStatus::can_move_to` admits `cancelled` from all five of
/// [`RunStatus::is_active`]'s
/// statuses (`crates/htui-core/src/model/run.rs`), so the guard is stated against the table
/// rather than against a list. A `stopped` run's cancel is the way out of every stopped run
/// (MOD-125 M3 D6): the engine applies it on its executing box or on none
/// (`Engine::cancel_run`), and a stopped workspace still allows it (M2 D7).
///
/// A `queued` run has no steps and was never claimed; cancelling it is still legal and still ends
/// with a cleanup, because the run may have been claimed and crashed between the two reads.
///
/// **"Only if no session is live" is not checked here.** In this milestone's synchronous walk it
/// is true by construction — a step is `running` only inside one `dispatch` call, and a second
/// command cannot be dispatched while it is — and since milestone 6, where a session outlives a
/// dispatch, `run_worker` preempts the run's live walk before it dispatches the cancel (MOD-4
/// plan D157), and the engine takes the run's lease first (plan D179). A promoted step's chat is
/// no walk and outlives every one, so `run_worker` refuses the cancel while a chat is live on a
/// step of the run (plan D212).
///
/// # Errors
/// [`EngineError::RunStatus`] for a `done`, `failed` or `cancelled` run.
pub fn cancel_enabled(run: &Run) -> Result<(), EngineError> {
    if run.status.is_active() {
        return Ok(());
    }
    Err(EngineError::RunStatus {
        run: run.id,
        status: run.status,
        expected: "queued | running | awaiting_approval | stopped | waiting",
    })
}

/// The run's own snapshot, decoded. Invariant 2: the walk reads this and never the live graph.
///
/// Only a genuine version mismatch is [`EngineError::SnapshotVersion`]. A row with no snapshot
/// at all, or one whose blob does not decode, is [`EngineError::Snapshot`] with the serde error
/// kept, so the operator is not told the engine is too old to read a run it can read nothing of.
///
/// Public since milestone 6 (blueprint D184): the Runs tab's greying read decodes the same way.
///
/// MOD-138 D1, D4: reads `v` 1 and 2 ([`GraphSnapshot::V1`]`..=`[`GraphSnapshot::V`]) and lifts
/// a v1 snapshot ([`GraphSnapshot::lift_v1`]): its edges become the default edges of its own
/// phases, and it keeps `v == 1` so resume can tell a v1 run from a v2 one. This is the one
/// decoder every typed reader goes through, so the lift has one home.
///
/// # Errors
/// [`EngineError::Snapshot`] or [`EngineError::SnapshotVersion`].
pub fn snapshot_of(run: &Run) -> Result<GraphSnapshot, EngineError> {
    let value = run
        .graph_snapshot
        .clone()
        .ok_or_else(|| EngineError::Snapshot {
            run: run.id,
            reason: "the run carries no `graph_snapshot`; a graph run is created with one"
                .to_owned(),
        })?;
    let mut snapshot: GraphSnapshot =
        serde_json::from_value(value).map_err(|err| EngineError::Snapshot {
            run: run.id,
            reason: format!("`graph_snapshot` does not decode: {err}"),
        })?;
    if !(GraphSnapshot::V1..=GraphSnapshot::V).contains(&snapshot.v) {
        return Err(EngineError::SnapshotVersion {
            run: run.id,
            v: snapshot.v,
        });
    }
    snapshot.lift_v1();
    Ok(snapshot)
}

/// The snapshot phase at `position`.
///
/// A position the snapshot does not name is an engine invariant and not a store refusal:
/// invariant 2 makes the snapshot the only thing a live run reads, so there is no second source
/// to try and nothing the store did wrong (see [`EngineError::Snapshot`]).
///
/// # Errors
/// [`EngineError::Snapshot`] naming the position.
pub fn phase_at(
    run: RunId,
    snapshot: &GraphSnapshot,
    position: i32,
) -> Result<SnapshotPhase, EngineError> {
    snapshot
        .phases
        .iter()
        .find(|phase| phase.position == position)
        .cloned()
        .ok_or_else(|| EngineError::Snapshot {
            run,
            reason: format!("no phase at position {position}"),
        })
}

/// MOD-139 M2 D1: the node a row belongs to. `step`/`planner`/`integrate` (and every other
/// non-part, non-stage role) by `position`; a `part` by its `parent_step_id` row's position (its
/// planner node); a `stage` row by none. `None` too when a part's parent is not in `steps`.
#[must_use]
pub fn node_of<'s>(
    snapshot: &'s GraphSnapshot,
    steps: &[RunStep],
    step: &RunStep,
) -> Option<&'s SnapshotPhase> {
    let position = match step.role {
        StepRole::Stage => return None,
        StepRole::Part => {
            let parent = step.parent_step_id?;
            steps.iter().find(|row| row.id == parent)?.position
        }
        _ => step.position,
    };
    snapshot
        .phases
        .iter()
        .find(|phase| phase.position == position)
}

/// MOD-139 M2 D1: `Err(EngineError::RoleRow)` for a `part` or `stage` row, `Ok(())` otherwise.
/// The row-taking operator verbs (`answer_gate`, `retry_step`, `promote`, `accept_artifact`)
/// read it first: a part is driven by its divided node and a stage by htui.
///
/// # Errors
/// [`EngineError::RoleRow`] naming the row and its role.
pub fn operator_row(step: &RunStep) -> Result<(), EngineError> {
    match step.role {
        StepRole::Part | StepRole::Stage => Err(EngineError::RoleRow {
            step: step.id,
            role: step.role,
        }),
        _ => Ok(()),
    }
}

/// §6.2's `retry` as the engine admits it (blueprint D184): `retry_step`'s whole order before
/// its lease, over the rows it read.
///
/// 1. The run is `running` or `awaiting_approval` — on a terminal run every write would be a
///    no-op that still creates an orphan `pending` step ([`EngineError::RunStatus`]).
/// 2. The item is not `blocked` ([`EngineError::ItemBlocked`], blueprint F-J).
/// 3. A member of a fanned-out slot (plan D65) retries the whole group: only a member of the
///    position's latest slot ([`EngineError::StaleSlot`]), then [`retry_group_enabled`].
/// 4. Otherwise [`retry_enabled`].
///
/// # Errors
/// The first refusal in that order.
pub fn retry_admitted(
    run: &Run,
    item: Status,
    steps: &[RunStep],
    step: &RunStep,
    phase: &SnapshotPhase,
) -> Result<(), EngineError> {
    if !matches!(run.status, RunStatus::Running | RunStatus::AwaitingApproval) {
        return Err(EngineError::RunStatus {
            run: run.id,
            status: run.status,
            expected: "running | awaiting_approval",
        });
    }
    if item == Status::Blocked
        && let Some(item) = run.item_id
    {
        return Err(EngineError::ItemBlocked { item });
    }
    if phase.fan_out > 1 {
        // `retire_slot` retires the position's **latest** slot, so only a member of that one
        // names something a retry could replace.
        let latest = steps
            .iter()
            .filter(|row| row.position == step.position)
            .map(|row| row.attempt)
            .max()
            .unwrap_or(step.attempt);
        if step.attempt != latest {
            return Err(EngineError::StaleSlot {
                step: step.id,
                attempt: step.attempt,
                latest,
            });
        }
        return retry_group_enabled(run, &group_at(steps, step.position, step.attempt), phase);
    }
    retry_enabled(steps, step, phase)
}

/// §6.2's `promote to chat` (`docs/ANA-2.md:1563`, MOD-4 plan D163, blueprint D191).
///
/// The run has not finished and is not driven (MOD-44 R1 O-H2: its trees are in its place on the
/// target, which a chat on this box cannot reach), the step is `running`, `awaiting_approval` or
/// `failed`, the step is its position's latest attempt, the item is not `blocked` (an escalated
/// item needs `Unblock` first, plan D161 case 2), the step is not a fan-out candidate, and no chat
/// of this process is live (blueprint D185: the Chat tab hosts one session).
///
/// `steps` are the run's rows. Plan D134's rule, as [`retry_enabled`] applies it: a `failed`
/// attempt a retry replaced stays `failed` for good, and promoting it would park a second step
/// beside the position's real one, which the walk never reads ([`latest_at`]).
///
/// # Errors
/// [`EngineError::RunStatus`], [`EngineError::PromoteDriven`], [`EngineError::NotGated`],
/// [`EngineError::StaleSlot`], [`EngineError::ItemBlocked`], [`EngineError::PromoteCandidate`],
/// [`EngineError::PromoteIntegrate`] (MOD-139 M3 ruling R-1: no integrate row is promoted) or
/// [`EngineError::ChatLive`], in that order.
pub fn promote_enabled(
    run: &Run,
    item: Status,
    steps: &[RunStep],
    step: &RunStep,
    phase: &SnapshotPhase,
    chat_open: bool,
) -> Result<(), EngineError> {
    if !matches!(run.status, RunStatus::Running | RunStatus::AwaitingApproval) {
        return Err(EngineError::RunStatus {
            run: run.id,
            status: run.status,
            expected: "running | awaiting_approval",
        });
    }
    // MOD-44 R1 O-H2: a chat opens on this box, and a driven run's trees and tools are in its
    // place on the target; carrying the place into the chat is MOD-186's.
    // MOD-47 M3 D2: an enrolled worker's run is not driven by another box but works in a clone
    // too, and its stage rows say so.
    if run.is_driven()
        || steps
            .iter()
            .any(|row| row.is_stage(htui_core::model::PREPARE_KEY))
    {
        return Err(EngineError::PromoteDriven { step: step.id });
    }
    if !matches!(
        step.status,
        StepStatus::Running | StepStatus::AwaitingApproval | StepStatus::Failed
    ) {
        return Err(EngineError::NotGated {
            step: step.id,
            status: step.status,
            expected: "running | awaiting_approval | failed",
        });
    }
    latest_attempt(steps, step)?;
    if item == Status::Blocked
        && let Some(item) = run.item_id
    {
        return Err(EngineError::ItemBlocked { item });
    }
    if phase.fan_out > 1 {
        return Err(EngineError::PromoteCandidate { step: step.id });
    }
    // MOD-139 M3 ruling R-1 (T3 repair 2): here too, not only in the engine, so the worker's
    // views never enable a promote that would preempt a live integrate walk only to be refused.
    if step.role == StepRole::Integrate {
        return Err(EngineError::PromoteIntegrate { step: step.id });
    }
    if chat_open {
        return Err(EngineError::ChatLive { step: None });
    }
    Ok(())
}

/// §4.8's `accept artifact` (`docs/ANA-2.md:1223-1233`, MOD-4 plan D166).
///
/// The step is parked, is its position's latest attempt (plan D134, as [`promote_enabled`]
/// checks it: a second line of defence, since accepting a replaced attempt would merge its old
/// tree), was promoted, produced its `output_kind` document (`has_output`, resolved as
/// [`answer_gate_enabled`]'s is), and no chat of this process is live on it. `steps` are the
/// run's rows.
///
/// # Errors
/// [`EngineError::NotGated`], [`EngineError::StaleSlot`], [`EngineError::NotPromoted`],
/// [`EngineError::MissingOutputForApproval`] or [`EngineError::ChatLive`], in that order.
pub fn accept_enabled(
    steps: &[RunStep],
    step: &RunStep,
    phase: &SnapshotPhase,
    has_output: bool,
    chat_live: bool,
) -> Result<(), EngineError> {
    if step.status != StepStatus::AwaitingApproval {
        return Err(EngineError::NotGated {
            step: step.id,
            status: step.status,
            expected: "awaiting_approval",
        });
    }
    latest_attempt(steps, step)?;
    if step.promoted_at.is_none() {
        return Err(EngineError::NotPromoted { step: step.id });
    }
    if !has_output {
        return Err(EngineError::MissingOutputForApproval {
            step: step.id,
            kind: phase.output_kind.clone(),
        });
    }
    if chat_live {
        return Err(EngineError::ChatLive {
            step: Some(step.id),
        });
    }
    Ok(())
}

/// §4.3 verdict 1's `unblock` (MOD-4 plan D161, MOD-144, MOD-133 M2 E6): which of
/// [`UnblockCase`]'s four cases the item is in. `runs` is every run of the item, each paired with
/// whether it is resumable (`false` for a finished run). `refused` is the item's latest graph run
/// when it holds a `refused` integration record (the caller reads the records). Live runs decide
/// the first three cases; the latest graph run names the item's state in a refusal.
///
/// 1. `blocked` and no run is live: [`UnblockCase::Reopen`].
/// 2. `blocked` and a live run is parked: [`UnblockCase::FollowRun`].
/// 3. `open` over a parked run that is resumable: [`UnblockCase::Resume`].
/// 4. `open`, no run live, and `refused` names a run: [`UnblockCase::RetryLanding`].
///
/// An `open` item over a parked run that is not resumable waits at a gate; one over a `queued`,
/// `running` or `stopped` run is walking (a stopped run resumes through MOD-125's resume).
///
/// The bool is [`crate::status::resumable`] over the run's cursor and its steps (blueprint D196,
/// widened by MOD-37 R-31), and no other predicate computes it: a crashed rejection is told by the
/// step's `gate_outcome`, which the cursor alone cannot see, so the callers, who already hold the
/// steps, compute it.
///
/// # Errors
/// [`EngineError::NotBlocked`] for anything else, naming what holds the item.
pub fn unblock_enabled(
    item: &Item,
    runs: &[(Run, bool)],
    refused: Option<RunId>,
) -> Result<UnblockCase, EngineError> {
    let active: Vec<&(Run, bool)> = runs
        .iter()
        .filter(|(run, _)| run.status.is_active())
        .collect();
    let parked = active
        .iter()
        .find(|(run, _)| run.status == RunStatus::AwaitingApproval);
    let why = match (item.status, parked, active.first()) {
        (Status::Blocked, _, None) => return Ok(UnblockCase::Reopen),
        (Status::Blocked, Some((run, _)), _) => return Ok(UnblockCase::FollowRun(run.id)),
        (Status::Open, Some((run, true)), _) => return Ok(UnblockCase::Resume(run.id)),
        (Status::Open, None, None) if let Some(run) = refused => {
            return Ok(UnblockCase::RetryLanding(run));
        }
        (Status::Open, Some((run, _)), _) => run_waits_at_a_gate(run.id),
        (Status::Blocked | Status::Open, None, Some((run, _))) => {
            run_is_walking(run.id, run.status)
        }
        _ => nothing_is_blocked(),
    };
    let latest = latest_graph_run(runs.iter().map(|(run, _)| run)).map(|run| run.status);
    Err(EngineError::NotBlocked {
        item: item.id,
        state: ItemState::of(item.status, latest),
        why,
    })
}

/// `R-TUI-9`'s close-out (MOD-4 plan D167, ANA-35 §7.1's law): no run of the item is live and
/// the item is not `closed` — the refusals `WriteStore::close_out` re-checks inside its own
/// transaction, stated here so the Runs tab greys the key by them — and the resolution the Runs
/// pane's picker starts on, [`Resolution::default_for`] the latest graph run (MOD-39 plan P13):
/// `concluded` when it finished and its snapshot's last phase outputs `verdict`, `done` when it
/// finished otherwise, `withdrawn` when nothing finished (and for a `blocked` item, PD18).
///
/// The picker then offers every resolution that [`Resolution::closes_from`] the item's status and
/// finish, and [`Command::CloseOut`] sends the one picked; the store stays the authority on it.
///
/// Answers that resolution and whether the latest graph run finished `done`, the `finished` that
/// `closes_from` reads, computed once here. Since MOD-135 M2 D1 the preview starts on the
/// checklist's landed-aware proposal instead ([`closeout::preview`](crate::closeout::preview));
/// this resolution still greys the Runs pane's `C`.
///
/// # Errors
/// [`EngineError::RunStatus`] naming the first live run, then [`EngineError::NotClosable`] for a
/// `closed` item.
pub fn close_out_enabled<'a>(
    item: &Item,
    runs: impl IntoIterator<Item = &'a Run>,
) -> Result<(Resolution, bool), EngineError> {
    let runs: Vec<&Run> = runs.into_iter().collect();
    if let Some(live) = runs.iter().find(|run| run.status.is_active()) {
        return Err(EngineError::RunStatus {
            run: live.id,
            status: live.status,
            expected: "done | failed | cancelled",
        });
    }
    if item.status == Status::Closed {
        return Err(EngineError::NotClosable {
            item: item.id,
            state: ItemState::Closed,
        });
    }
    let finished =
        latest_graph_run(runs.iter().copied()).filter(|run| run.status == RunStatus::Done);
    let kind = finished.map(|run| {
        run.graph_snapshot
            .as_ref()
            .and_then(GraphSnapshot::last_output_kind)
            .unwrap_or_default()
    });
    Ok((
        Resolution::default_for(item.status, kind.as_deref()),
        finished.is_some(),
    ))
}

/// MOD-4 plan D177 (R-25): a manual cleanup retry is for a run that has finished.
///
/// MOD-138 M3 R1 (review finding 3): the retry ([`crate::Engine::cleanup_run`]) also settles the
/// rows a failed cut write stranded under the terminal run, so the one request covers both.
///
/// # Errors
/// [`EngineError::NotTerminal`] for a `queued`, `running`, `awaiting_approval` or `stopped` run
/// (a stopped run keeps its trees, MOD-125 D2).
pub fn cleanup_enabled(run: &Run) -> Result<(), EngineError> {
    if run.status.is_terminal() {
        return Ok(());
    }
    Err(EngineError::NotTerminal {
        run: run.id,
        status: run.status,
    })
}

/// MOD-132 M3 P3: whether `run` can be collected, over its steps. [`crate::Engine::collect_run`]
/// calls it before its lease, and the Runs pane's `collect` verdict reads it, so the two refuse
/// by one rule.
///
/// # Errors
/// [`EngineError::NotCollecting`] for a run that is not driven ([`not_driven`]), or that is not
/// `awaiting_approval` with its `collect` stage row `awaiting_approval`
/// ([`not_waiting_to_collect`]).
pub fn collect_enabled(run: &Run, steps: &[RunStep]) -> Result<(), EngineError> {
    // MOD-47 M3 D2: a run with a `collect` stage row is collectable even when no other box drives
    // it (an enrolled worker's parked run): the rows, not the box ids, say it is staged.
    let staged = steps.iter().any(|step| step.is_stage(COLLECT_KEY));
    if !run.is_driven() && !staged {
        return Err(EngineError::NotCollecting {
            run: run.id,
            why: not_driven(),
        });
    }
    let parked = run.status == RunStatus::AwaitingApproval
        && steps
            .iter()
            .find(|step| step.is_stage(COLLECT_KEY))
            .is_some_and(|step| step.status == StepStatus::AwaitingApproval);
    if parked {
        return Ok(());
    }
    Err(EngineError::NotCollecting {
        run: run.id,
        why: not_waiting_to_collect(run.status),
    })
}

/// §6.2's `run`/`queue` over the item row and its runs: the mirror of `create_run`'s own check
/// (MOD-144: `open` and no live graph run, [`htui_core::store::startable`]), so the Runs tab greys
/// `R` by the same law.
///
/// **The engine does not call it** for the decision: `create_run` refuses under the item lock and
/// stays the authority. `start_enabled_is_the_law` pins the two together.
///
/// Generic over [`RunFacts`], so the engine's `enqueue_with` passes the `RunSummary` rows it reads
/// and the worker's views the `Run` rows they hold, neither copied.
///
/// # Errors
/// [`EngineError::Store`] carrying `startable`'s own refusal.
pub fn start_enabled<'a, R: RunFacts + 'a>(
    item: &Item,
    runs: impl IntoIterator<Item = &'a R>,
) -> Result<(), EngineError> {
    let live = latest_live_graph_run(runs).map(RunFacts::run_status);
    htui_core::store::startable(&item.key, item.status, live).map_err(EngineError::Store)
}

#[cfg(test)]
mod tests;
