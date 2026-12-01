//! The six-stage walk of ANA-2 §4.2, in its fixed order, plus the [`AgentSelector`] and
//! [`SessionSink`] seams (plan D6, D13) and the stage-1 capability interlock
//! (`docs/ANA-2.md:475-483`).
//!
//! Two rules the whole file is written against. The engine **holds no state across a call** and
//! re-derives position, attempt and completion from the store on every one (plan D16) — milestone
//! 5's recovery sweep is only correct if this milestone never introduced any, and it is much
//! cheaper to not add the state than to remove it later. And it **never assumes a `run` row passed
//! through `can_move_to`** (plan D17): MOD-2's chat path inserts `run` and `run_step` rows outside
//! §4.3 on purpose, so every status read from a row is matched exhaustively and an unexpected one
//! parks rather than panicking.
//!
//! The engine also never writes a `document` (plan D13). Stage 5 requires one and validation
//! criterion 1 asserts four, but `document_write` is MOD-11's and MOD-11 is blocked on MOD-4 — so
//! the producer sits behind [`SessionSink`], which production answers with [`NoSink`] and a test
//! harness answers with a scripted document. Nothing here will have to be removed when MOD-11
//! lands.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::Either;

use chrono::{DateTime, TimeDelta, Utc};
use htui_agent::driver::{AgentDriver, PermissionPolicy, SessionSpec, ToolExposure};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, StopReason};
use htui_agent::excerpt::{PassInput, step_pass, touched_prefixes};
use htui_agent::record::{
    CapBasis, Control, RELAY_GRACE, RELAY_POLL, Recorder, Relay, RunCap, Signal, control_channel,
    drive,
};
use htui_core::model::{
    AcceptedReconfirm, AgentId, BatchId, BoundSkill, BoxId, BoxProfile, BranchFacts, Claim,
    CloseOutAccept, CloseOutFollowUps, CommandRunId, CommandRunStatus, Document, DocumentId,
    DraftId, EdgeKind, EventKind, FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_ENDED, Gate,
    GateOutcome, GraphSnapshot, IfPredicate, Integration, Isolation, Item, ItemId, ItemKindId,
    LandOutcome, NewCommandRun, NewNote, NewRun, NewRunPlan, NewRunStep, NodeRole, NoteId,
    PlanAdmission, PlanScope, PlanStatus, PlanToAdmit, Project, ProjectId, ProjectSettings,
    PromptScope, RelaySessionId, Repo, RepoId, Resolution, ResolveScope, Run, RunId, RunPlanId,
    RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, SessionEvent, SnapshotCandidate,
    SnapshotEdge, SnapshotPersona, SnapshotPhase, SnapshotTemplate, Status, StepFiles, StepId,
    StepOpening, StepOutcome, StepRole, StepStatus, TIMESTAMPTZ_DIGITS, Transport, UserId,
    VerifyOutcome, WorkspaceId, min_budget_micros, missing_tags_failure,
};
use htui_core::prompt::excerpt::{
    BUILTIN_ID, ExcerptAudit, ExcerptSet, RepoPath, RepoRoot, RootSource,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::prompt::{
    AssembledPrompt, DiffBlock, InputDocument, JudgeCandidate, PersonaBlock, PromptSpec,
    SectionName, TemplateRef, TemplateRole, TokenEstimator, TrimStrategy, VerifyFailure, assemble,
    settings, withhold_unmaskable_notes,
};
use htui_core::scrub::Scrubber;
use htui_core::secret::SecretError;
use htui_core::store::{StepFence, StoreError};
use serde_json::Value;
use tokio::sync::watch;
use uuid::Uuid;

use crate::closeout;
use crate::command::{
    Command, CommandOutcome, EngineError, GateAnswer, HandoffText, Opening, OpeningPath, Rest,
    UnblockCase, stale_run, stale_step,
};
use crate::fanout::{
    AUTO_WIN_REASON, CandidateView, HUMAN_PICK_REASON, HumanReason, JUDGE_KIND, JudgeFailure,
    Route, judge_candidate, judge_inputs, judge_phase, judge_phase_name, parse_judge_verdict,
    prefilter, route,
};
use crate::gate::{self, GateContext, Landing, LoopOutcome, Settle, SettleInput, Unmerged};
use crate::graph::{self, GraphSource, ResolveError};
use crate::isolate::{
    Clock, EnvFiles, FanoutSlot, IsolateError, Isolator, LandRequest, PartTip, RunBranches,
    env_files,
};
use crate::kill_point::{KillPoint, Site};
use crate::land;
use crate::promote::{self, OpeningKind};
use crate::recover::{self, Adjudication, Heartbeat, LeaseTimes, NOT_RESET, StepKind};
use crate::schedule;
use crate::secrets::RunSecrets;
use crate::select::{self, SelectInput, Skipped, Walk};
use crate::status::{
    Cursor, RunFailure, crashed_rejection, cursor, group_at, judge_at, latest_at, may_attempt,
    next_attempt, run_resumable, winner_at,
};
use crate::verify::{Verifier, VerifyReport, VerifyRequest};

/// The `prompt_template.name` of the judge role (`crates/htui-core/src/prompt/template.rs:54`),
/// read when the snapshot pinned no judge template (plan D53).
const JUDGE_TEMPLATE: &str = "judge";

/// The `prompt_template.name` of the handoff role, which a promoted step's fresh chat opens with
/// (MOD-4 plan D163, `crates/htui-core/src/prompt/defaults.rs`).
const HANDOFF_TEMPLATE: &str = "handoff";

/// A handoff's `failure_reason` when neither the run nor the step recorded one: the maintainer
/// promoted a step that was waiting at its gate (blueprint §7.5).
const PROMOTED_AT_A_GATE: &str = "promoted by the maintainer at a gate";

/// MOD-138 M2 D8, blueprint A3: whether a human's reject of `node` may decline its `asks_you`
/// edges (`answer_gate(Skipped)`, the work lands) rather than failing the step. A reject's
/// precedence is `changes_requested` (the loop), then `asks_you` (this decline), then `fails`
/// (the loop), then the end of the run, so a node that also reads its verdict still loops. It
/// declines only when the park is the `asks_you` stop of an `ok` settle
/// (`gate::stopped_to_ask`), which `answer_guarded` reads next; a failed settle's park keeps the
/// node's own gate (plan D8).
fn declines_on_reject(snapshot: &GraphSnapshot, node: &str) -> bool {
    gate::asks_you(snapshot, node) && !snapshot.reads_verdict(node)
}

/// `run_step.fanout_index` of a slot's judge row (`docs/ANA-2.md` §4.5, plan D51).
const JUDGE_FANOUT_INDEX: i32 = -1;

/// A failed judge's park reason when its row carries no `gate_note` — a crash between D51's two
/// failure writes left it `awaiting_approval`, or another writer failed it.
const JUDGE_FAILED: &str = "judge failed";

/// `run_step.gate_note` of a step the sweep failed after resetting its trees, or of a fan-out row
/// it failed without a reset (ANA-2 `:1298`, plan D115).
const INTERRUPTED: &str = "interrupted";

/// MOD-143 S12: the code a subgraph row's `gate_note` starts with when its child runs did not all
/// end `done` ([`RunFailure::SubgraphChildrenFailed`]): a failure of the node, which its `fails`
/// edge or its retry takes. Any other note on a `failed` subgraph row is a refusal.
const CHILDREN_FAILED: &str = "children_failed:";

/// N2's reason for a tree stage 2 recorded dirty (plan D115).
const DIRTY_AT_START: &str = "dirty at step start";

/// N2's reason when plan D131 completes a D93 park a crash cut short: the reason the sweep had
/// was in the note it never wrote, and a clean tree says it was a refusal, not a dirty start.
const PARK_CUT_SHORT: &str = "the sweep that failed the step stopped before it parked the run";

/// `no_candidate_agent`'s detail when the walk skipped nothing and the selector still declined
/// every eligible candidate (plan D62).
const SELECTOR_DECLINED: &str = "the selector declined every eligible candidate";

/// A ceiling on iterations of one [`Engine::run_to_rest`] call.
///
/// Every iteration either creates a step, runs one, or stops, and both the retry budget and the
/// review loop's are finite — so this is a net and not a bound. It exists because the walk is a
/// loop over rows the engine does not own: a row moved under it by another process (plan D17) must
/// end in a refusal a human can read, never in a spin.
const MAX_ITERATIONS: u32 = 512;

// ---------------------------------------------------------------------------------------------
// Seams
// ---------------------------------------------------------------------------------------------

/// Stage 1's third duty (plan D6): which surviving candidate runs.
///
/// Fan-out picks `fan_out` of them and a judge compares the results; that is milestone 4's, and
/// this seam is what keeps `select.rs` landable without re-cutting the walk. The interlock that
/// decides *eligibility* is the engine's and is not behind this trait — a selector that could
/// re-admit a CLI-only agent to a gated phase would be a selector that can break `R-ORCH`'s
/// refusal (`docs/ANA-4.md:554`).
pub trait AgentSelector: Send + Sync {
    /// The candidate to run as `fanout_index`, or `None` to refuse the phase.
    ///
    /// `eligible` has already survived stage 1's `R-AGT-8` walk and is in `phase_agent.position`
    /// order, so "the first one" is "the highest-preference one".
    ///
    /// Asked once per candidate of a group, with that candidate's `fanout_index` (plan D71): each
    /// candidate's agent, model, driver and session key come from its own answer, never from a
    /// group-level one, so a selector that spreads a group across agents needs no other change. A
    /// `fan_out = 1` phase asks with `0`; the judge (`-1`) is never asked, because its agent is the
    /// project's judge (plan D51).
    fn select<'c>(
        &self,
        phase: &SnapshotPhase,
        eligible: &'c [SnapshotCandidate],
        fanout_index: i32,
    ) -> Option<&'c SnapshotCandidate>;
}

/// The only selector this milestone: the first candidate that survived stage 1, whatever the
/// index — every candidate of a group runs on the same agent until MOD-36's weighted selector
/// (plan D71, OQ-7).
#[derive(Debug, Default, Clone, Copy)]
pub struct FirstCandidate;

impl AgentSelector for FirstCandidate {
    fn select<'c>(
        &self,
        _phase: &SnapshotPhase,
        eligible: &'c [SnapshotCandidate],
        _fanout_index: i32,
    ) -> Option<&'c SnapshotCandidate> {
        eligible.first()
    }
}

/// Called once between stage 4 and stage 5, after the session's `done` (plan D13).
///
/// **The blueprint's §5.1 signature has no `item_id`**, and `RunStep` carries only `run_id`
/// (`crates/htui-core/src/model/run.rs:216-217`), so a sink drawn that way cannot construct a
/// `NewDocument` — `document.item_id` is not nullable. The engine holds the run at this point and
/// therefore holds the item, so it passes it. That is the one change to the drawn shape, and it is
/// what makes the seam able to do the only job it has.
///
/// Production is [`NoSink`]: MOD-11's `document_write` is the real producer and it calls
/// `WriteStore::write_document` itself, so the engine's sink stays empty forever.
#[allow(
    async_fn_in_trait,
    reason = "no `dyn SessionSink` is formed: the engine is generic over `K` (`store/traits.rs:62`)"
)]
pub trait SessionSink: Sync {
    /// A step went live: its `pending -> running` move just succeeded (R-40).
    ///
    /// Sync, defaulted and infallible: a sink that only wants `after_done` needs no edit, and a
    /// signal cannot refuse a walk. It is called before the step's session starts.
    fn started(&self, _item: ItemId, _run: RunId, _step: StepId) {}

    /// Whatever has to happen between the session ending and the settle reading its artefact.
    ///
    /// `key` is the session's [`SessionKey`] (plan D68): three candidates share `(phase, attempt)`
    /// and a judge's two calls share its `fanout_index`, so a sink that produces a different
    /// document per session needs all four parts.
    ///
    /// # Errors
    /// The store's own refusals, which the walk raises as [`EngineError::Store`].
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        done: &DoneEvent,
    ) -> Result<(), StoreError>;
}

/// The production [`SessionSink`]: MOD-11 writes the document, not the orchestrator (plan D13).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSink;

impl SessionSink for NoSink {
    async fn after_done(
        &self,
        _item: ItemId,
        _step: &RunStep,
        _phase: &SnapshotPhase,
        _key: &SessionKey<'_>,
        _done: &DoneEvent,
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

/// What one agent session is (plan D68), for the driver factory and the [`SessionSink`].
///
/// `(phase, attempt)` alone named a session until fan-out: three candidates share it, and the
/// judge's two orderings share `(phase, attempt, -1)`, while `FakeDriver` refuses a second `start`
/// (`crates/htui-agent/src/fake.rs:178-180`) — so a harness that must play each a different script
/// needs the whole key. Production's registry ignores it and builds per `(agent, box)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionKey<'a> {
    /// `run_step.phase_name`: the phase's own name, or `<phase>:judge` for a judge.
    pub phase: &'a str,
    /// `run_step.attempt`, 1-based.
    pub attempt: i32,
    /// `run_step.fanout_index`: `0..fan_out` for a candidate, `-1` for the judge.
    pub fanout_index: i32,
    /// The judge's ordering, `0` forward and `1` reversed (plan D52); `0` for every other session.
    pub call: u32,
}

impl<'a> SessionKey<'a> {
    /// The key of `step`'s first (for a judge, forward) session.
    #[must_use]
    pub fn of(step: &'a RunStep) -> Self {
        Self {
            phase: &step.phase_name,
            attempt: step.attempt,
            fanout_index: step.fanout_index,
            call: 0,
        }
    }
}

/// What one pumped session answered: its `done`, or the driver error a closed stream is.
type SessionResult = Result<DoneEvent, DriverError>;

/// What [`Engine::drive_once`] answers (MOD-37 M4 D1): the session's result, and whether the step
/// deadline cut it. `cut` is `true` only with `result == Ok(done {cancelled})` after the
/// deadline's own cancel, which no run cancel overtook.
#[derive(Debug)]
struct Driven {
    result: SessionResult,
    cut: bool,
}

/// MOD-125 M3 D5: what [`Engine::drive_once`] starts its session with.
#[derive(Debug)]
pub(crate) enum SessionOpening<'t> {
    /// A first run: the session starts with the step's prompt, which the caller's recorder
    /// already wrote as its seq-0 row.
    Fresh(&'t str),
    /// A fresh session on a continuing recorder (D4 branch 2): it starts with `text`, which
    /// `drive_once` records as a `follow_up` once the session started. No opening is recorded.
    Continue {
        /// The handoff (D7).
        text: String,
    },
    /// The step's own session reopened (D4 branch 3): `spec.resume` is `session_ref`, `text` the
    /// follow-up it is sent. A resume that fails on the wire (`promote::falls_back`) opens a
    /// fresh session with `fallback` instead; with none, the failure is the start's.
    Resume {
        /// The banner's agent-side id.
        session_ref: htui_agent::driver::AgentSessionRef,
        /// [`promote::STOP_RESUME_OPENING`].
        text: String,
        /// The handoff, best effort (D7).
        fallback: Option<String>,
    },
}

impl SessionOpening<'_> {
    /// The text the first `start` is sent.
    fn text(&self) -> &str {
        match self {
            Self::Fresh(text) => text,
            Self::Continue { text } | Self::Resume { text, .. } => text,
        }
    }
}

/// MOD-125 M3 D4: what [`Engine::resumed_member`] answers: the member's trees, its session's `cwd`
/// and extra directories, and how its session opens.
type ReopenedMember = (
    Vec<RunStepTree>,
    PathBuf,
    Vec<PathBuf>,
    SessionOpening<'static>,
);

/// MOD-125 M3 D5: what [`Engine::open_recorder`] opens on.
#[derive(Debug)]
pub(crate) enum RecorderStart<'p> {
    /// A new log: the prompt is its seq-0 row (and its digest the step's).
    Prompt(&'p AssembledPrompt),
    /// A step's existing log, continued (`Recorder::continuing`): no prompt row is written.
    Tail(Vec<SessionEvent>),
}

/// MOD-125 M3 D4: what [`Engine::walk_live_session`] runs a step's session on, from the session
/// onward: stage 2's trees and directories, integrate's inputs, MOD-139 M2 D13's `live_siblings`,
/// and how the recorder and the session open.
#[derive(Debug)]
pub(crate) struct LiveSession<'p> {
    /// The step's trees, as `upsert_step_tree` recorded them.
    trees: Vec<RunStepTree>,
    /// The session's working directory.
    cwd: PathBuf,
    /// Every tree not under `cwd`.
    extra_dirs: Vec<PathBuf>,
    /// Integrate's inputs, read once; `None` for any other node.
    integrate: Option<IntegrateStage>,
    /// Whether a sibling of the step is live.
    live: bool,
    /// How the recorder opens.
    start: RecorderStart<'p>,
    /// How the session opens.
    opening: SessionOpening<'p>,
}

/// How the walk gets a driver for one session.
///
/// **The blueprint's §5.1 factory was `Fn(&SnapshotCandidate) -> Box<dyn AgentDriver>` and could
/// not work**: `FakeDriver` plays its script once and refuses a second `start`, and a harness that
/// scripts per session has no way to answer a factory that is handed nothing about the session. The
/// [`SessionKey`] travels here (plan D68). Milestone 3's registry ignores it and builds per
/// `(agent, box)` as it already does (`registry.rs:132`).
///
/// A closure bound to this type must annotate **both** parameter types (blueprint H-18), e.g.
/// `|_c: &SnapshotCandidate, key: &SessionKey<'_>| …`: the key's lifetime is higher-ranked, and
/// inference does not generalise an unannotated closure over it.
pub type DriverFor<'a> =
    &'a (dyn Fn(&SnapshotCandidate, &SessionKey<'_>) -> Box<dyn AgentDriver> + Sync);

/// MOD-42 plan D9: the permission policy of an agent, for the session spec and the relay.
/// `+ Sync` is load-bearing: walks are spawned (`a_dispatch_future_is_send`, probe A2).
pub type PolicyFor<'a> = &'a (dyn Fn(AgentId) -> PermissionPolicy + Sync);

/// MOD-42 plan D10: a run's [`Control`], looked up per session (the run's walk token may not exist
/// when the engine is built, `runtime.rs:1849` vs `:1860`).
pub type ControlFor<'a> = &'a (dyn Fn(RunId) -> Control + Sync);

/// [`PolicyFor`] for an engine with no registry (tests, harness literals): every agent asks.
#[must_use]
pub fn ask_policy(_agent: AgentId) -> PermissionPolicy {
    PermissionPolicy::default()
}

/// [`ControlFor`] for an engine no cancel reaches.
#[must_use]
pub fn never_cancelled(_run: RunId) -> Control {
    Control::never()
}

// ---------------------------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------------------------

/// Plan D140: the runs whose walk died in this process while its lease may still name this
/// process.
///
/// A run enters it when its walk ended on [`Heartbeat::Expired`] (plan D122: the store stopped
/// answering, so the lease could not be given back), when a release of its lease failed, or when
/// its walk task panicked ([`DeadWalks::mark`], MOD-4 plan D158), or when a fenced sweep adopted
/// it and skipped it for the command holding it ([`Engine::sweep_fenced`], plan D189).
/// [`Heartbeat::Abandoned`] never enters it: another process holds that lease. [`Engine::sweep`]
/// first retries the release of every run in it and drops each one the store answers, so
/// `adopt_runs` then sees the run as free. Plan D88 still keeps the sweep off every lease a live
/// walk of this process holds, and a run this process takes again leaves the set.
///
/// MOD-4 plan D210 (review H1): a dead walk's `shared_serialized` guards live in the isolator,
/// not on the walk's stack, so a panic does not drop them. Wherever a run leaves the set its
/// guards are released through `Isolator::release` (as plan D188's [`Engine::abandoned`] does):
/// by the sweep's pre-pass before it gives the lease back, and by `Engine::renew_lease` when a
/// command of this process takes the lease first. Both hold the run's fence, so no walk of the run
/// is live in this process and every guard still held for it is stale. A release that finds none
/// (the `Expired` arm already released them, or a skipped adopted run never took any) does
/// nothing. Milestone 6's
/// worker fences commands of one process against each other with a lock per run (MOD-4 plan
/// D157), and [`Engine::sweep_fenced`] asks that fence before it gives a dead walk's lease back or
/// recovers a run (plan D189), so a sweep can no longer race a resume of the same run (R-27).
///
/// It belongs to the process, not to an [`Engine`]: an engine is built per command (plan D16)
/// and only borrows it. A restarted process starts with an empty set, and its old owner's leases
/// are adopted as any stranger's once they lapse. The lock is never held across an `.await`.
#[derive(Debug, Default)]
pub struct DeadWalks(std::sync::Mutex<BTreeSet<RunId>>);

impl DeadWalks {
    /// An empty set, for a process that has just started.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `run` is waiting for its lease to be given back.
    #[must_use]
    pub fn contains(&self, run: RunId) -> bool {
        self.lock().contains(&run)
    }

    /// The runs waiting for a release, in id order.
    #[must_use]
    pub fn runs(&self) -> Vec<RunId> {
        self.lock().iter().copied().collect()
    }

    /// A walk task of this process died (a panic), so the next sweep releases its guards and its
    /// lease and adopts it (MOD-4 plan D158, R-12, D210). `pub` because the task's supervisor in `run_worker` is the one
    /// place that sees the `JoinError`.
    pub fn mark(&self, run: RunId) {
        self.insert(run);
    }

    fn insert(&self, run: RunId) {
        self.lock().insert(run);
    }

    /// Whether `run` was in the set (MOD-4 plan D210: a run leaving it in
    /// [`Engine::renew_lease`] has its guards released there).
    fn remove(&self, run: RunId) -> bool {
        self.lock().remove(&run)
    }

    /// A poisoned lock is recovered: every change is one set operation, so a panic elsewhere
    /// cannot leave the set half-written.
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<RunId>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// MOD-4 plan D189 (blueprint F-E): the per-run fence a sweep has to respect.
///
/// Milestone 6's worker holds one lock per run across every command and walk of it (plan D157).
/// [`Engine::sweep_fenced`] asks the fence before it touches a run: a run whose `hold` answers
/// `None` is held by a live command of this process, so the sweep neither gives its lease back
/// nor recovers it. The guard is held for as long as the sweep works on the run.
pub trait RunFence: Sync {
    /// What holding a run is; dropping it frees the run again.
    type Guard: Send;

    /// The run's fence when nobody holds it, or `None` when a command or walk does.
    fn hold(&self, run: RunId) -> Option<Self::Guard>;

    /// Whether a chat of this process is live on one of `steps`, a run's steps (B-10): a cancel
    /// pending on such a run is the chat's to refuse, so the sweep leaves it pending rather than
    /// apply it. Every run is free of chats by default.
    fn chat_live(&self, _steps: &[RunStep]) -> bool {
        false
    }
}

/// The fence of a caller that runs one command at a time: every run is free.
#[derive(Debug, Default, Clone, Copy)]
struct NoFence;

impl RunFence for NoFence {
    type Guard = ();

    fn hold(&self, _run: RunId) -> Option<()> {
        Some(())
    }
}

/// Who walks a command's tail (MOD-41 plan D12, OQ-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tails {
    /// This engine walks every tail: the TUI on a `tui` box, and `htui worker` always.
    Walk,
    /// The command's leased window is written, then the lease is released and the run's rest is
    /// read: the box's worker adopts the run at its next poll (the TUI on a `worker` box).
    HandBack,
}

/// Everything [`Engine::new`] borrows, as a struct literal rather than a builder.
///
/// A builder would let a caller forget one of eighteen fields and find out at run time; a literal
/// cannot compile until every one of them is named.
pub struct EngineParts<'a, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    /// The store. The engine names no concrete one (ANA-2 invariant 10).
    pub store: &'a S,
    /// Resolution's source for the four reads no `ReadStore` method answers (plan D19).
    pub graphs: &'a G,
    /// Stage 2 and stage 5's trees (plan D6).
    pub isolator: &'a I,
    /// Stage 5's `verify_command` (plan D30, D41). Production is a `ShellVerifier` built once per
    /// process — the `verify` class semaphore is per verifier, so one per step would serialise
    /// nothing (blueprint H-22).
    pub verifier: &'a V,
    /// Plan D8: the one place an instant enters the walk.
    pub clock: &'a C,
    /// Stage 1's selection.
    pub selector: &'a A,
    /// Plan D13's document producer, or [`NoSink`].
    pub sink: &'a K,
    /// One driver per session (see [`DriverFor`]).
    pub driver: DriverFor<'a>,
    /// MOD-42 plan D9: each agent's own permission policy.
    pub policy: PolicyFor<'a>,
    /// MOD-42 plan D10: each run's control.
    pub control: ControlFor<'a>,
    /// `R-SEC-3`'s masker, handed to both the assembler and the recorder so they cannot disagree
    /// about what two identical prompts are (blueprint H-13).
    pub scrubber: &'a dyn Scrubber,
    /// MOD-10 D11: the walk's secrets. In production (`htui-worker`'s `Kit::engine`) the same
    /// object is `scrubber`, so the env a session gets and the mask its log is written through are
    /// one map. `RunSecrets::none()` resolves nothing.
    pub secrets: &'a RunSecrets,
    /// The resolved `app_setting` map (blueprint A-2, H-11): those reads are inherent on both
    /// stores, so they are passed rather than read through a trait.
    pub app: BTreeMap<String, Value>,
    /// ANA-5 §4.2's box projection for the prompt (blueprint H-11: `box_profile` is inherent too):
    /// this box's. A driven run's prompt describes its target box instead, read through
    /// [`GraphSource::box_profile`] (MOD-44 M3 P48).
    pub box_profile: BoxProfile,
    /// This box: the driver of the runs it enqueues and the box `claim_run` admits on (MOD-130
    /// M3, D8).
    pub box_id: BoxId,
    /// `claim_run`'s liveness token (ANA-2 §4.9).
    pub owner: Uuid,
    /// Plan D140: the process's [`DeadWalks`], shared by every engine built with this `owner`.
    pub dead_walks: &'a DeadWalks,
    /// `run.started_by` and `item_note.created_by`.
    pub user: UserId,
    /// Plan D12 (MOD-41): walk command tails, or hand them back to the box's worker.
    pub tails: Tails,
    /// MOD-11 D4: htui's MCP host; `None` keeps `mcp: Vec::new()` exactly.
    pub tools: Option<Arc<dyn crate::tools::ToolHost>>,
    /// MOD-132 M2 P3: how a driven run's target is prepared and collected. A worker's engines
    /// carry its docker targets (MOD-44 P32), or the ones a test injects; `None` refuses a driven
    /// run at prepare with [`no_target_ops`](crate::target::ops::no_target_ops).
    pub targets: Option<&'a dyn crate::target::ops::TargetOps>,
    /// MOD-117 M3 D9: how a run's components come up on this box; `None` refuses a run that has some.
    pub components: Option<&'a dyn crate::components::ComponentOps>,
}

/// `Debug` is hand written for one field: a driver factory is a `dyn Fn` and `dyn Fn` is not
/// `Debug`, while `missing_debug_implementations` is a workspace lint. The same shape
/// `SessionSpec` uses (`crates/htui-agent/src/driver.rs:281-298`), for the same reason.
impl<S, G, I, V, C, A, K> core::fmt::Debug for EngineParts<'_, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EngineParts")
            .field("isolator", &self.isolator)
            .field("verifier", &self.verifier)
            .field("scrubber", &self.scrubber)
            .field("secrets", &self.secrets)
            .field("app", &self.app)
            .field("box_profile", &self.box_profile)
            .field("box_id", &self.box_id)
            .field("owner", &self.owner)
            .field("user", &self.user)
            .field("tails", &self.tails)
            .field("tools", &self.tools)
            .field("targets", &self.targets)
            .field("components", &self.components)
            .finish_non_exhaustive()
    }
}

/// ANA-2 §4.2's walk, generic over everything it touches and holding nothing between calls.
#[derive(Debug)]
pub struct Engine<'a, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    parts: EngineParts<'a, S, G, I, V, C, A, K>,
    /// MOD-138 M3 D3 (blueprint A5): the walks [`Engine::run_to_rest`] has open, by run.
    walks: WalkScopes,
    /// MOD-130 M3 P7: the target kinds `enqueue` lets a run start on,
    /// [`RUNNABLE_KINDS`](htui_core::model::RUNNABLE_KINDS) in production (`local`, and `docker`,
    /// `ssh` and `ssh_docker` on Linux, MOD-44 P34 and MOD-131 M2 P30 and M3 P45). Engine tests
    /// widen it through `with_runnable_kinds` to start a run on a target of a kind this build
    /// does not run yet.
    runnable: &'static [htui_core::model::TargetKind],
    /// MOD-44 P28: each run's place as [`Engine::place_of`] read it, `None` for a run worked on
    /// this box; dropped when the run's place is released. A `std` lock, never held across an
    /// `.await`.
    places: std::sync::Mutex<BTreeMap<RunId, Option<crate::target::ops::RunPlace>>>,
    /// MOD-47 M3 D2: whether each run's target is `enrolled`, read once per run
    /// ([`Engine::staged`]); dropped with the run's place. A `std` lock, never held across an
    /// `.await`.
    enrolled: std::sync::Mutex<BTreeMap<RunId, bool>>,
}

/// MOD-138 M3 D3 (blueprint §3.1, A4, A5): the state of every walk [`Engine::run_to_rest`] has
/// open in this engine, by run. A `std` lock, never held across an `.await` (the [`DeadWalks`]
/// shape).
///
/// Each walk has its own `watch` channel. Every session of the walk drives under it
/// ([`Engine::session_control`]): the run's own cancel is copied in (cancel-once, at each read and
/// whenever the scheduler wakes on it), and the walk's **cut** is sent on it when a node's future
/// ends the run while siblings are live. Inside a future a cut is a cancel (I-6: nothing
/// written); the scheduler writes the cut rows itself ([`Engine::settle_walk`]).
#[derive(Debug, Default)]
struct WalkScopes {
    /// The open walks, by run.
    scopes: std::sync::Mutex<BTreeMap<RunId, WalkScope>>,
    /// MOD-138 M3 R1 (review finding 5): how many scopes were closed with a deferred cleanup
    /// still owed (a walk `heartbeaten` abandoned, or one that raised before it drained), each
    /// warned with the manual `Cleanup` retry (R-25) named.
    owed_dropped: std::sync::atomic::AtomicU32,
    /// MOD-164 F1 (review H2): the runs [`Engine::end_run`] is ending in this engine, its capture
    /// and its `finish_run` included. Each sender is dropped when that end returns, which wakes
    /// every later end of the run waiting on it ([`Self::end`]).
    ends: std::sync::Mutex<BTreeMap<RunId, watch::Sender<()>>>,
}

/// MOD-164 F1 (review H2): one run end in progress in this engine ([`WalkScopes::end`]); removes
/// it on drop, which wakes the ends waiting on it.
struct EndGuard<'e> {
    scopes: &'e WalkScopes,
    run: RunId,
}

impl Drop for EndGuard<'_> {
    fn drop(&mut self) {
        self.scopes
            .ends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.run);
    }
}

/// One open walk (blueprint §3.1).
#[derive(Debug)]
struct WalkScope {
    /// The walk's control: the run's cancel forwarded into it, and the walk's own cut.
    signal: watch::Sender<Signal>,
    /// Node futures in flight; `cleanup_walk` defers while this is above 1 (A4).
    in_flight: usize,
    /// A terminal path's cleanup was deferred while a sibling was live (A4).
    cleanup_owed: bool,
    /// A node future of the walk parked the run (D3).
    parked: bool,
    /// The walk's cut was sent ([`WalkScopes::cut`]), by the scheduler or by a node future's
    /// run-end capture (MOD-164 F1): the scheduler admits nothing more ([`WalkScopes::is_cut`]).
    cut: bool,
}

/// Removes its run's [`WalkScope`] on drop, the drop of a walk `heartbeaten` abandons included.
/// A guard over a scope it did not open (a nested walk of the same run) removes nothing.
struct ScopeGuard<'e> {
    scopes: &'e WalkScopes,
    run: RunId,
    opened: bool,
}

impl Drop for ScopeGuard<'_> {
    fn drop(&mut self) {
        if self.opened && self.scopes.close(self.run) {
            // MOD-138 M3 R1 (review finding 5): a cleanup A4 deferred was never run. Nothing
            // retries a terminal run's cleanup on its own; the manual `Cleanup` does (R-25).
            tracing::warn!(
                run = %self.run,
                "a walk ended with its run's deferred cleanup still owed: the run's trees stay \
                 until the manual Cleanup retries it (R-25)"
            );
        }
    }
}

impl gate::WalkPark for WalkScopes {
    fn shares_park(&self, run: RunId) -> bool {
        Self::shares_park(self, run)
    }
}

impl WalkScopes {
    /// An empty registry; `const` so [`Engine::new`] stays a `const fn`.
    const fn new() -> Self {
        Self {
            scopes: std::sync::Mutex::new(BTreeMap::new()),
            owed_dropped: std::sync::atomic::AtomicU32::new(0),
            ends: std::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// MOD-164 F1 (review H2): `run`'s end, once no other end of it is in progress in this
    /// engine: a later end waits for the earlier one (its capture and its `finish_run`) to
    /// return, so it never interrupts a live capture nor finishes the run under it.
    async fn end(&self, run: RunId) -> EndGuard<'_> {
        loop {
            let mut earlier = {
                let mut ends = self
                    .ends
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match ends.get(&run) {
                    Some(end) => end.subscribe(),
                    None => {
                        ends.insert(run, watch::channel(()).0);
                        return EndGuard { scopes: self, run };
                    }
                }
            };
            // Only a closed channel answers: the earlier end's guard dropped its sender.
            while earlier.changed().await.is_ok() {}
        }
    }

    /// A poisoned lock is recovered: every change is one map operation.
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, WalkScope>> {
        self.scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Removes `run`'s scope ([`ScopeGuard`]'s drop); whether a deferred cleanup was still owed
    /// (R1, review finding 5), which is then counted in `owed_dropped`.
    fn close(&self, run: RunId) -> bool {
        let owed = self
            .lock()
            .remove(&run)
            .is_some_and(|scope| scope.cleanup_owed);
        if owed {
            self.owed_dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        owed
    }

    /// How many scopes were closed with a cleanup owed.
    #[cfg(test)]
    fn owed_dropped(&self) -> u32 {
        self.owed_dropped.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Opens `run`'s scope for one walk. No walk of a run nests another in one engine; if one
    /// did, it shares the outer scope and its guard removes nothing.
    fn open(&self, run: RunId) -> ScopeGuard<'_> {
        let guard = self.open_shared(run);
        debug_assert!(guard.opened, "one walk per run per engine");
        guard
    }

    /// MOD-138 M3 T4 (A7, T3's narrowed §3.7): `run`'s scope for one recovery
    /// ([`Engine::recover_run`]), which drives no session. Its one use is [`Self::mark_parked`]
    /// once the recovery itself parked the run, so that the recovery's own later parks find the
    /// run it parked and are tolerated, while a run another writer parked first is still
    /// `StaleWrite` (plan D145). A scope a walk already holds is shared and left in place.
    fn open_recovery(&self, run: RunId) -> ScopeGuard<'_> {
        self.open_shared(run)
    }

    /// [`Self::open`] without its assertion: a scope already open is shared, and its guard
    /// removes nothing.
    fn open_shared(&self, run: RunId) -> ScopeGuard<'_> {
        let mut scopes = self.lock();
        let opened = !scopes.contains_key(&run);
        if opened {
            scopes.insert(
                run,
                WalkScope {
                    signal: watch::channel(Signal::Run).0,
                    in_flight: 0,
                    cleanup_owed: false,
                    parked: false,
                    cut: false,
                },
            );
        }
        ScopeGuard {
            scopes: self,
            run,
            opened,
        }
    }

    /// The walk's control, when a walk of `run` is open.
    fn control(&self, run: RunId) -> Option<Control> {
        self.lock()
            .get(&run)
            .map(|scope| Control::new(scope.signal.subscribe()))
    }

    /// Copies a cancel on the run's own `control` into the walk's channel, once.
    fn forward(&self, run: RunId, control: &Control) {
        let signal = control.signal();
        if signal.is_cancel() {
            self.send_cancel(run, signal);
        }
    }

    /// The walk's cut (blueprint A5): `Cancel { grace: RELAY_GRACE }` on its channel, once, and
    /// the walk marked cut, so its scheduler admits nothing more ([`Self::is_cut`]).
    fn cut(&self, run: RunId) {
        if let Some(scope) = self.lock().get_mut(&run) {
            scope.cut = true;
        }
        self.send_cancel(run, Signal::Cancel { grace: RELAY_GRACE });
    }

    /// MOD-164 F1 (review: the capture's cut admits nothing): whether `run`'s walk was cut. A
    /// node future's run-end capture cuts the walk from inside it, where the scheduler's own
    /// [`WalkEnd`] cannot see it; the scheduler reads this before it admits. A run cancel
    /// forwarded into the walk's channel is not a cut.
    fn is_cut(&self, run: RunId) -> bool {
        self.lock().get(&run).is_some_and(|scope| scope.cut)
    }

    fn send_cancel(&self, run: RunId, signal: Signal) {
        if let Some(scope) = self.lock().get(&run) {
            scope.signal.send_if_modified(|seen| {
                if seen.is_cancel() {
                    false
                } else {
                    *seen = signal;
                    true
                }
            });
        }
    }

    /// D3: a node future of `run`'s walk parked the run.
    fn mark_parked(&self, run: RunId) {
        if let Some(scope) = self.lock().get_mut(&run) {
            scope.parked = true;
        }
    }

    /// D3 (F6): whether a sibling of the caller's future may have parked `run`: a walk of it is
    /// open with another future in flight, or one of its futures parked already.
    fn shares_park(&self, run: RunId) -> bool {
        self.lock()
            .get(&run)
            .is_some_and(|scope| scope.in_flight > 1 || scope.parked)
    }

    /// How many node futures of `run`'s walk are in flight.
    fn set_in_flight(&self, run: RunId, in_flight: usize) {
        if let Some(scope) = self.lock().get_mut(&run) {
            scope.in_flight = in_flight;
        }
    }

    /// A4: `true` when a walk of `run` has a sibling in flight beside the caller's future, which
    /// owes the cleanup to the walk's end; `false` (cleanup now) otherwise, and any cleanup owed
    /// is then this one.
    fn defer_cleanup(&self, run: RunId) -> bool {
        self.lock().get_mut(&run).is_some_and(|scope| {
            scope.cleanup_owed = scope.in_flight > 1;
            scope.cleanup_owed
        })
    }

    /// Whether a walk (or a recovery) of `run` is open in this engine.
    fn is_open(&self, run: RunId) -> bool {
        self.lock().contains_key(&run)
    }

    /// Whether a deferred cleanup is still owed, clearing it.
    fn take_cleanup_owed(&self, run: RunId) -> bool {
        self.lock()
            .get_mut(&run)
            .is_some_and(|scope| core::mem::take(&mut scope.cleanup_owed))
    }
}

/// MOD-164 D11: the run-end capture step, [`Engine::capture`].
mod capture;

/// MOD-166 M2: the run-end re-validation step, [`Engine::revalidate`].
mod revalidate;

// MOD-132 M2: a driven run's `prepare` and `collect` stages and its collect verb (the module's
// own docs, so its links resolve there).
pub mod target;

mod commands;
/// MOD-117 M3 D9: a run's components brought up before its first step, [`Engine::components_ready`].
mod components;
mod fanout;
mod judge;
mod step_session;
mod sweep;
mod walk;

#[cfg(test)]
mod walk_scopes;

/// How one walk ended so far (blueprint §3.4, §3.6, A11): the first of each kind, kept for
/// [`Engine::settle_walk`].
#[derive(Debug, Default)]
struct WalkEnd {
    /// The first rest that finished the run.
    terminal: Option<Rest>,
    /// The first park's rest, as its future answered it (A11).
    park: Option<Rest>,
    /// The first fenced error.
    fenced: Option<EngineError>,
    /// The first [`EngineError::Cancelled`].
    cancelled: Option<EngineError>,
    /// The first other error.
    error: Option<EngineError>,
    /// The position whose future first ended the walk (a terminal rest or an error).
    ender: Option<i32>,
    /// The walk's cut was sent.
    cut: bool,
    /// The run was read away from `running` with futures in flight (F21), or a node future's
    /// run-end capture cut the walk (MOD-164 F1, [`WalkScopes::is_cut`]): admit nothing more.
    drained: bool,
    /// More than one future was ever in flight at once, or the walk drained (T3 repair 1): a
    /// terminal end may leave a sibling's unsettled row behind with nothing in flight to cut. A
    /// linear walk never sets it.
    concurrent: bool,
}

/// What one reading pass of [`Engine::run_to_rest`] answered (blueprint §3.4).
#[derive(Debug)]
enum Pass {
    /// Nothing in flight and every node done or skipped: finish the run.
    Finished,
    /// Nothing in flight; a `running` run over a parked step parks again (V20, A6).
    RePark,
    /// Nothing in flight; the run rests as `row` reads.
    Rest(Run),
    /// Push one future per admitted cursor, over the pass's reads.
    Admit {
        row: Run,
        snapshot: Arc<GraphSnapshot>,
        steps: Arc<[RunStep]>,
        admitted: Vec<(Cursor, i32, schedule::Flight)>,
    },
    /// Nothing to admit while something is in flight.
    Wait,
}

impl WalkEnd {
    /// Whether the walk may admit more: nothing parked, ended, failed or drained it yet.
    const fn admits(&self) -> bool {
        self.terminal.is_none()
            && self.park.is_none()
            && self.fenced.is_none()
            && self.cancelled.is_none()
            && self.error.is_none()
            && !self.drained
    }

    /// Records a future's error, the first of its kind kept (`group_error`'s classes).
    fn error(&mut self, err: EngineError, run: RunId) {
        let slot = if is_fenced(&err) {
            &mut self.fenced
        } else if matches!(err, EngineError::Cancelled { .. }) {
            &mut self.cancelled
        } else {
            &mut self.error
        };
        if slot.is_none() {
            *slot = Some(err);
        } else {
            tracing::warn!(%run, %err, "a further node's error is dropped; the first of its kind is raised");
        }
    }

    /// Records a node future's terminal rest from `position`; a second one is handed back, the
    /// first having ended the run. R1 (review finding 2): the terminal rest names the ender even
    /// when a sibling's error (a stale write, say) came back first and named its own node.
    fn terminal_at(
        &mut self,
        rest: Rest,
        position: i32,
        siblings: bool,
        walks: &WalkScopes,
        run: RunId,
    ) -> Option<Rest> {
        if self.terminal.is_some() {
            return Some(rest);
        }
        self.terminal = Some(rest);
        self.ender = Some(position);
        self.end_at(Some(position), siblings, walks, run);
        None
    }

    /// Ends the walk at `position`, which names the ender in the cut notes unless one is named
    /// already: with siblings live, cut them (blueprint A5).
    fn end_at(&mut self, position: Option<i32>, siblings: bool, walks: &WalkScopes, run: RunId) {
        if self.ender.is_none() {
            self.ender = position;
        }
        if siblings && !self.cut {
            self.cut = true;
            walks.cut(run);
        }
    }
}

/// What [`Engine::resume`] found (ANA-2 §12 criterion 3, `docs/ANA-2.md:2090`).
///
/// **Not in the blueprint**, which names `Engine::resume` in §6.3 and gives it no return type. A
/// bare `Rest` cannot say *why* a walk did not advance, and "the graph moved under a parked run"
/// is exactly the fact criterion 3 is about, so it is a value rather than a note the caller has to
/// go looking for. The note is still written — it is what an operator reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    /// The snapshot was walked: a v2 run whose snapshot recomputes to its own `topology`
    /// (MOD-138 D5), or a v1 run whose live phases, resolved or refused once built (blueprint
    /// A6), still hash to the run's own v1 phase-only digest (MOD-138 M2 D11: a v1 run walks its
    /// lift, which its phases alone decide). A v1 run whose live graph no longer
    /// resolves under a start-time rule (a fan-out or agent cap, a review or local fan-out, no
    /// candidate) was not compared at all: the item's `live graph not comparable` note says
    /// which rule refused it.
    Walked(Rest),
    /// A v1 run's live graph moved (MOD-138 D5). **Nothing was advanced**: invariant 2 says a run
    /// walks its snapshot, and §4.9's resume says a mismatch is a human's decision, not the
    /// engine's.
    TopologyChanged {
        /// The run's v1 phase-only digest ([`graph::topology`] over its phases as a pre-MOD-138
        /// binary froze them), the graph this run walks (MOD-138 M2 D11, blueprint A6).
        snapshot: String,
        /// The live phases' v1 digest, whether the live graph resolves or is refused once its
        /// phases are built (D11, A6); when it is refused before (D9's validator, with a phase
        /// that then fails to build), `not runnable: <refusal>`.
        live: String,
        /// Where the run is, unchanged.
        rest: Rest,
    },
    /// MOD-138 D5: a v2 run whose snapshot no longer hashes to its own `topology`. Nothing
    /// advanced; parked like [`Resume::TopologyChanged`], and the live graph was never read.
    SnapshotTampered {
        /// `run.graph_snapshot.topology`, as stored.
        stored: String,
        /// [`graph::topology_v2`] over the snapshot's own phases and edges.
        recomputed: String,
        /// Where the run is, unchanged.
        rest: Rest,
    },
}

/// MOD-138 blueprint A6: the v1 phase-only digest ([`graph::topology`]) of `phases` as a
/// pre-MOD-138 binary froze them, without D1's four node fields (`role`, `palette`, `plan_scope`,
/// `divide`), which it never recorded. So a v1 run frozen on a phase since marked palette, or
/// given a plan scope, still hashes to the live graph's phases. A v1 snapshot's own phases carry
/// those fields at their defaults already, so its digest is the one it stored.
fn v1_topology(phases: &[SnapshotPhase]) -> Result<String, ResolveError> {
    let phases: Vec<SnapshotPhase> = phases
        .iter()
        .map(|phase| SnapshotPhase {
            role: NodeRole::default(),
            palette: false,
            plan_scope: None,
            divide: None,
            ..phase.clone()
        })
        .collect();
    graph::topology(&phases)
}

/// One run [`Engine::sweep`] adopted, and what it left the run owing (plan D98, D117).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    /// The adopted run.
    pub run: RunId,
    /// What the caller does next with it.
    pub next: Next,
}

/// What the sweep's adjudication left an adopted run owing (plan D98, blueprint A-4).
///
/// The sweep **walks nothing**: a [`Next::Walk`] run is walked by the caller through
/// [`Engine::resume`], which is criterion 3's topology check and D86's heartbeat. `htui`'s
/// `run_worker` is that caller: it resumes each `Walk` run on its own task, under the run's lock,
/// so one run's sessions never wait on another's (MOD-4 plan D157, D158).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The run is `running` with its rows adjudicated: walk it on through [`Engine::resume`].
    Walk,
    /// The sweep parked the run for a human, and released its lease (plan D87, D94, D96).
    Parked(Rest),
    /// A re-settled step ended the run, and it was cleaned up (plan D36, D91).
    Finished(Rest),
    /// Blueprint A-4: this run's recovery failed with the error's `Display`. The failure is a
    /// `warn`, an `item_note` and a released lease, so another process may adopt the run at once,
    /// and the sweep went on with the next run. A lease lost mid-recovery is a `warn` only, with
    /// no note and no release (plan D128): the run is another process's by then. A `StaleWrite`
    /// mid-recovery (plan D145), where another writer moved one of the run's rows, has no note
    /// either, and its lease was given back by the leased walk's own `Err` release (plan D139).
    Error(String),
}

/// MOD-164 D11: the gate's terminal `finish_run` goes through `Engine::end_run`.
impl<S, G, I, V, C, A, K> gate::RunEnd for Engine<'_, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    fn end(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<(), EngineError>> {
        self.end_run(run, to, failure, at)
    }
}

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
    /// The walk over one set of borrowed parts.
    #[must_use]
    pub const fn new(parts: EngineParts<'a, S, G, I, V, C, A, K>) -> Self {
        Self {
            parts,
            walks: WalkScopes::new(),
            runnable: htui_core::model::RUNNABLE_KINDS,
            places: std::sync::Mutex::new(BTreeMap::new()),
            enrolled: std::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// MOD-130 M3 P7: this engine with `kinds` as its runnable set, so an engine test can start a
    /// run on a child-box target, which no production build runs before MOD-44 (D1). MOD-132 M2
    /// P2: `test-support` too, so `FakeOrchestrator::enqueue_driven` starts a driven run.
    /// `runnable` is read at enqueue only.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn with_runnable_kinds(
        mut self,
        kinds: &'static [htui_core::model::TargetKind],
    ) -> Self {
        self.runnable = kinds;
        self
    }

    /// MOD-138 M3 D3 (blueprint §3.1): the control a session of `run` drives under: its open
    /// walk's, with the run's own cancel copied in first, or the run's when no walk is open.
    fn session_control(&self, run: RunId) -> Control {
        let own = (self.parts.control)(run);
        self.walks.forward(run, &own);
        self.walks.control(run).unwrap_or(own)
    }

    /// Whether `control` (from [`Self::session_control`]) reads a cancel, the run's own copied in
    /// first: a cancel that reached the run inside this future, with no yield for the scheduler
    /// to forward it, is still seen.
    fn cancel_read(&self, run: RunId, control: &Control) -> bool {
        self.walks.forward(run, &(self.parts.control)(run));
        control.signal().is_cancel()
    }

    // -- commands (ANA-2 §6.2, blueprint §5.2) ------------------------------------------------

    /// Answers one of ANA-2 §6.2's three verbs and walks the run to its next rest.
    ///
    /// The walk runs under the lease's heartbeat, which sleeps on `tokio::time`: the caller needs
    /// a Tokio runtime with the time driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// Every [`EngineError`]: the enabling guards of [`crate::command`], the store's refusals, the
    /// resolver's, the assembler's, the recorder's and the driver's.
    pub async fn dispatch(&self, command: Command) -> Result<CommandOutcome, EngineError> {
        // Every arm boxed: debug-build stack headroom (MOD-10 M3). Inline, each verb's walk is a
        // slot of this future, so every poll frame that builds or holds it (`htui-worker`'s
        // `walked` and `run_request`) carried copies of the largest; with M3's secrets paths on
        // the walk that took three `htui` walk tests past the 2 MiB test and worker stacks
        // (~2.07 MiB). Boxed, this future holds one box and the same walks need ~1.15 MiB.
        match command {
            Command::StartRun {
                item,
                mode,
                repo_scope,
                workspace,
                on,
            } => Box::pin(self.start_run(item, mode, repo_scope, workspace, on)).await,
            Command::AnswerGate { run, step, answer } => {
                Box::pin(self.answer_gate(run, step, answer)).await
            }
            Command::RetryStep { run, step } => Box::pin(self.retry_step(run, step)).await,
            Command::CancelRun { run } => Box::pin(self.cancel_run(run)).await,
            Command::SelectFanout {
                run,
                position,
                attempt,
                winner,
            } => Box::pin(self.select_fanout(run, position, attempt, winner)).await,
            Command::PromoteStep {
                run,
                step,
                chat_open,
            } => Box::pin(self.promote(run, step, chat_open)).await,
            Command::AcceptArtifact {
                run,
                step,
                chat_live,
            } => Box::pin(self.accept_artifact(run, step, chat_live)).await,
            Command::Unblock { item } => Box::pin(self.unblock(item)).await,
            Command::CloseOut {
                item,
                resolution,
                names,
                reconfirm,
                follow_ups,
            } => {
                Box::pin(self.close_out(item, resolution, names.as_deref(), reconfirm, follow_ups))
                    .await
            }
            // MOD-132 M2 P10: the request alone. The driving box collects, under the run's lease
            // (`collect_run`): the worker at once when it drives the run, else at its poll.
            Command::Collect { run, consents } => {
                Box::pin(self.request_collect(run, &consents, self.parts.user)).await?;
                Ok(CommandOutcome::CollectRequested { run })
            }
        }
    }
}

/// The levels above a phase that decide which skill attachments reach a step (MOD-127 D5): the
/// run's workspace (`None` for a chat run or a project in none or several workspaces), the
/// project, and the item's kind.
#[derive(Debug, Clone, Copy)]
struct SkillReach {
    /// `Run.workspace_id`.
    workspace: Option<WorkspaceId>,
    /// The item's project.
    project: ProjectId,
    /// The item's `kind_id`.
    item_kind: ItemKindId,
}

/// What close-out reads (MOD-4 plan D167), once, for the preview and the command alike.
#[derive(Debug)]
struct CloseOutReads {
    /// The item row.
    item: Item,
    /// `ReadStore::runs(item)`: what the summary lists.
    summaries: Vec<RunSummary>,
    /// The same runs as rows, for [`crate::command::close_out_enabled`].
    runs: Vec<Run>,
    /// Every step's `run_step_commit` rows.
    commits: Vec<(StepId, Vec<RunStepCommit>)>,
    /// MOD-145 P17: every step's `run_step_tree` rows whose repo is a plain folder.
    folders: Vec<(StepId, Vec<RunStepTree>)>,
    /// MOD-106: the project's repos, archived ones included, so a repo archived since its run
    /// still names its rows.
    repos: Vec<Repo>,
}

/// What landing reads of one run (MOD-133 D9), once for all of its records.
#[derive(Debug)]
struct LandReads {
    /// The run.
    run: RunId,
    /// `run.item_id`: the item the landing's note is written on.
    item: Option<ItemId>,
    /// `run_steps(run)`.
    steps: Vec<RunStep>,
    /// Every step's `run_step_commit` rows.
    commits: Vec<(StepId, Vec<RunStepCommit>)>,
    /// MOD-133 M3 D5: the run branch of each `pull_request` repo ([`land::run_branches`]).
    run_branches: BTreeMap<RepoId, String>,
    /// MOD-132 M2 R1 F1: [`Run::is_driven`]: the run lands its collected tips alone.
    driven: bool,
    /// MOD-132 M2 P9: a driven run's repos as its collect left them; empty for a local run.
    collected: BTreeMap<RepoId, CollectedRepo>,
}

/// One repo of a driven run as landing reads it (MOD-132 M2 P9 step 6).
#[derive(Debug)]
struct CollectedRepo {
    /// `run_collect.local_branch`: the branch on this box the collect moved.
    branch: String,
    /// The `collect` stage row's `after_hash` for the repo; `None` when it brought nothing.
    tip: Option<String>,
}

/// Stage 3's two outcomes that are the run's own rather than an engine fault (blueprint D195).
#[derive(Debug)]
enum StageThree {
    /// A required input resolved to no document (`docs/ANA-2.md:412-414`).
    MissingInput(String),
    /// `assemble` refused the phase's own prompt (MOD-4 plan D162, ANA-5 criterion 3).
    Refused(htui_core::prompt::AssembleError),
    /// MOD-26 I-4: the phase names a persona the run's snapshot does not carry; carries the typed
    /// refusal (M2 D16); its `Display` is the stored sentence.
    NoPersona(htui_core::model::persona::PersonaNotInSnapshot),
}

/// One fan-out candidate's inputs to [`Engine::run_candidate`]: everything its stages 2 to 5 read
/// that the group shares (plan D58).
#[derive(Debug, Clone, Copy)]
struct CandidateStage<'s> {
    /// The run, re-read by the group's pass.
    run: &'s Run,
    /// The run's snapshot (MOD-125 M3 D7: a resumed candidate's handoff reads it).
    snapshot: &'s GraphSnapshot,
    /// The fanned-out phase.
    phase: &'s SnapshotPhase,
    /// The candidate, still `pending`, or `stopped` (MOD-125 M3 D4) as the group read it.
    step: &'s RunStep,
    /// The group's one assembled prompt; `None` when every member reopens its session (MOD-125
    /// M3 F1), so none sends it.
    prompt: Option<&'s AssembledPrompt>,
    /// The group's base per repo (plan D54(a)).
    base: &'s BTreeMap<RepoId, String>,
    /// MOD-26 D12: the phase's frozen persona.
    persona: Option<&'s SnapshotPersona>,
    /// MOD-138 M2 D7: the node reads its verdict (`GraphSnapshot::reads_verdict`). Resolve
    /// refuses a verdict-reading node that fans out (D10), so this is `false` on every snapshot
    /// a resolve wrote; it is carried rather than assumed so settle reads one rule everywhere.
    reads_verdict: bool,
    /// MOD-139 M2 D13: whether the group's first candidate had a live sibling as its prompt was
    /// assembled, so every candidate's exposure matches the group's one section.
    live_siblings: bool,
}

/// MOD-139 M2 D4: one part's inputs to [`Engine::run_part`].
#[derive(Debug, Clone, Copy)]
struct PartStage<'s> {
    /// The run, re-read by the round's pass.
    run: &'s Run,
    /// The run's snapshot.
    snapshot: &'s GraphSnapshot,
    /// The planner node ([`crate::command::node_of`] the part).
    node: &'s SnapshotPhase,
    /// The part row, still `pending`.
    step: &'s RunStep,
    /// Its part of the admitted plan, by key (`part_key(step.node_key)`).
    part: &'s htui_core::model::SnapshotPart,
    /// `None` under `local` (D7: the real isolator refuses any slot there); else the part's index
    /// in its plan, the plan's width, and the plan's `base_refs`, so its tree branches from them.
    slot: Option<FanoutSlot<'s>>,
}

/// What one part of a round answered (MOD-139 M2 D4).
#[derive(Debug)]
enum PartOutcome {
    /// `done`, or `failed` on its own terms (retried by T4's next round); also a refusal whose
    /// row another process already moved, which is not this round's to end the run on.
    Settled,
    /// A deterministic pre-session refusal (blueprint P-11): the part row is already `failed`
    /// with `text` as its note, and the round ends the run on it.
    Refused {
        /// The part.
        step: StepId,
        /// The run's failure text.
        text: String,
        /// The typed failure, when the refusal has one (a prepare refusal does not).
        failure: Option<RunFailure>,
        /// The item is blocked too (a prompt refusal, a missing persona), as at a plain step.
        block: bool,
    },
}

/// MOD-139 M3 D1: one integrate attempt's inputs, read once ([`Engine::integrate_stage`]) and
/// shared by its hooks.
#[derive(Debug)]
struct IntegrateStage {
    /// The admitted plan's `base_refs`, decoded by [`plan_parts`].
    base: BTreeMap<RepoId, String>,
    /// The admitted plan's parts, decoded by [`plan_parts`] (for their titles).
    planned: Vec<htui_core::model::SnapshotPart>,
    /// One per latest done part of the plan, plan order.
    tips: Vec<PartTip>,
}

impl IntegrateStage {
    /// `FanoutSlot { index: 0, width: 1, base }`; `None` under `local`, where the real isolator
    /// refuses any slot (integrate prepares in place on the part's tip, plan D2).
    fn slot(&self, isolation: Isolation) -> Option<FanoutSlot<'_>> {
        (isolation != Isolation::Local).then_some(FanoutSlot {
            index: 0,
            width: 1,
            base: &self.base,
        })
    }

    /// The keys of `steps`, in plan order (a step that is no part here is skipped).
    fn keys(&self, steps: &[StepId]) -> Vec<String> {
        self.tips
            .iter()
            .filter(|tip| steps.contains(&tip.step))
            .map(|tip| tip.key.clone())
            .collect()
    }
}

/// MOD-139 M3 D5: what stage 3 adds to integrate's spec.
#[derive(Debug, Clone)]
struct IntegratePrompt {
    /// The pre-merge's report: the protected `premerge` section.
    premerge: htui_core::model::PremergeReport,
    /// The done parts: the trimmable `parts` section.
    parts: Vec<htui_core::prompt::IntegratePart>,
    /// Diff-error trim notes, already withheld when unmaskable.
    notes: Vec<String>,
}

/// MOD-139 M2 D6 (T4): the retry rows a parts round owes under `planner`. Unless some latest
/// part is out of attempts ([`crate::divide::exhausted`]: the divided step failed, and its
/// settle is not a retry), every latest part `failed`, `cancelled` or `superseded` with
/// [`may_attempt`]`(attempt + 1, retry_limit)` gets its next attempt: the same position (so the
/// same `base_refs` slot), `fanout_index` 0, phase name, agent, model, parent and `node_key`
/// (blueprint §1.8). No note: the failed attempt carries `fail_part`'s.
fn part_retries(steps: &[RunStep], planner: StepId, retry_limit: i32) -> Vec<NewRunStep> {
    let latest = crate::divide::latest_parts(steps, planner);
    if latest
        .iter()
        .any(|part| crate::divide::exhausted(part, retry_limit))
    {
        return Vec::new();
    }
    latest
        .into_iter()
        .filter(|part| {
            matches!(
                part.status,
                StepStatus::Failed | StepStatus::Cancelled | StepStatus::Superseded
            ) && may_attempt(part.attempt + 1, retry_limit)
        })
        .map(|part| NewRunStep {
            id: StepId::new(),
            run_id: part.run_id,
            position: part.position,
            attempt: part.attempt + 1,
            fanout_index: 0,
            phase_name: part.phase_name.clone(),
            agent_id: part.agent_id,
            model: part.model.clone(),
            role: StepRole::Part,
            parent_step_id: part.parent_step_id,
            node_key: part.node_key.clone(),
        })
        .collect()
}

/// An admitted plan's two decoded halves, `base_refs` and `body.parts`, with the two `Snapshot`
/// sentences: one decode shared by the parts round and integrate (MOD-139 M3 D1), so the two
/// cannot diverge.
///
/// # Errors
/// [`EngineError::Snapshot`] when either half does not decode.
fn plan_parts(
    run: RunId,
    plan: &htui_core::model::RunPlan,
) -> Result<
    (
        BTreeMap<RepoId, String>,
        Vec<htui_core::model::SnapshotPart>,
    ),
    EngineError,
> {
    let base: BTreeMap<RepoId, String> = serde_json::from_value(
        plan.base_refs
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
    )
    .map_err(|err| EngineError::Snapshot {
        run,
        reason: format!("plan {} has unreadable base refs: {err}", plan.id),
    })?;
    let planned: Vec<htui_core::model::SnapshotPart> = serde_json::from_value(
        plan.body
            .get("parts")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    )
    .map_err(|err| EngineError::Snapshot {
        run,
        reason: format!("plan {} has an unreadable parts body: {err}", plan.id),
    })?;
    Ok((base, planned))
}

/// The judge's two orderings and the template they were assembled from (plan D52, D53).
#[derive(Debug)]
struct JudgePrompts {
    /// Call 0: the survivors in `fanout_index` order.
    forward: AssembledPrompt,
    /// Call 1: the same survivors reversed.
    reversed: AssembledPrompt,
    /// The `judge` row the prompts rendered, as the judge phase's template.
    template: SnapshotTemplate,
}

/// MOD-10 D5: the text a live-step failure writes. A scrub refusal becomes
/// [`RunFailure::ScrubRefused`]'s sentence, which names the phase and the rule and never the JSON
/// pointer; every other error keeps its own `Display`. `DriverError::Scrub` is deliberately not
/// mapped: its one producer is unreachable from a live step (MOD-10 plan, verified claims).
fn failure_text(phase: &str, err: &EngineError) -> String {
    match err {
        EngineError::Record(htui_agent::RecordError::Unmasked(unmasked)) => {
            RunFailure::scrub_refused(phase, unmasked).to_string()
        }
        EngineError::Secrets(cause) => RunFailure::SecretsRefused {
            cause: cause.clone(),
        }
        .to_string(),
        // MOD-89 D6: the same bytes as the variant's own `Display`, typed for the record.
        EngineError::EnvFiles { provider, files } => RunFailure::EnvFilesRefused {
            provider: provider.clone(),
            files: files.clone(),
        }
        .to_string(),
        // MOD-117 M3 D9: the refusal's own sentence.
        EngineError::Components { reason, .. } => reason.clone(),
        other => other.to_string(),
    }
}

/// MOD-10 (blueprint A-11): a verify's `output` through `scrubber`, as a JSON string leaf; a
/// refusal replaces the text with the verifier's own `<scrub refused: N bytes withheld>` sentence
/// (R1) rather than persist what the scrubber would not mask.
fn remasked(scrubber: &dyn Scrubber, output: String) -> String {
    let bytes = output.len();
    remasked_or(scrubber, output, "verify output", || {
        crate::verify::scrub_refused(bytes)
    })
}

/// `text` through `scrubber`, as a JSON string leaf, or `withheld()` when it refused (MOD-10:
/// fail-closed, and never an empty string, MOD-9 D132). `what` names the text in the warning.
fn remasked_or(
    scrubber: &dyn Scrubber,
    text: String,
    what: &str,
    withheld: impl FnOnce() -> String,
) -> String {
    let mut value = Value::String(text);
    match scrubber.scrub(&mut value) {
        Ok(()) => match value {
            Value::String(text) => text,
            _ => withheld(),
        },
        Err(refusal) => {
            tracing::warn!(%refusal, "{what} withheld: the walk's scrubber refused it");
            withheld()
        }
    }
}

/// MOD-10 R1 H1: what replaces a transport error's text (a CLI or ACP agent's stderr tail) that
/// the walk's scrubber refused.
const STDERR_WITHHELD: &str = "stderr withheld: the walk's scrubber refused it";

/// MOD-10 R1 H1: what replaces any other driver error's text that the walk's scrubber refused.
const CAUSE_WITHHELD: &str = "cause withheld: the walk's scrubber refused it";

/// MOD-10 R1 H1: `err`'s text through the walk's `scrubber`. A transport error carries the agent's
/// stderr tail (`cli/mod.rs` `with_stderr`, the ACP handshake), which reaches `run.failure`
/// (`fail_hard` via [`failure_text`]), a candidate's or a judge's note and settle's
/// `StepFailure::Driver`; [`Engine::drive_once`] passes both its start error and its session's
/// result through here, so every one of those is masked. A refusal keeps the variant and replaces
/// the text with a fixed sentence. Variants without text are returned as they are.
fn remasked_driver(scrubber: &dyn Scrubber, err: DriverError) -> DriverError {
    let masked = |text: String, withheld: &'static str| {
        remasked_or(scrubber, text, "a driver error", || withheld.to_owned())
    };
    match err {
        DriverError::Transport(text) => DriverError::Transport(masked(text, STDERR_WITHHELD)),
        DriverError::Spawn(text) => DriverError::Spawn(masked(text, CAUSE_WITHHELD)),
        DriverError::Unresolved(text) => DriverError::Unresolved(masked(text, CAUSE_WITHHELD)),
        DriverError::UnknownAdapter(text) => {
            DriverError::UnknownAdapter(masked(text, CAUSE_WITHHELD))
        }
        other => other,
    }
}

/// MOD-40 review: whether `err` is the store's [`StoreError::Fenced`], however the walk carried
/// it: a settle write's own, or the recorder's through [`htui_agent::RecordError`] or
/// [`htui_agent::error::DriverError`].
const fn is_fenced(err: &EngineError) -> bool {
    matches!(
        err,
        EngineError::Store(StoreError::Fenced { .. })
            | EngineError::Record(htui_agent::RecordError::Store(StoreError::Fenced { .. }))
            | EngineError::Driver(DriverError::Store(StoreError::Fenced { .. }))
    )
}

/// MOD-37 M4 D1: [`drive`] under the step deadline. `driving` runs against a step-local control
/// fed by `local`; [`forward_or_cut`] copies the run's cancel into it and, at `until`, sends the
/// deadline's own. Answers `drive`'s result and whether the deadline's cancel is the one `drive`
/// saw.
async fn drive_with_deadline<F>(
    driving: F,
    control: &mut Control,
    local: &watch::Sender<Signal>,
    until: tokio::time::Instant,
) -> (SessionResult, bool)
where
    F: Future<Output = SessionResult> + Unpin,
{
    let mut cut = false;
    let driven = tokio::select! {
        biased;
        driven = driving => driven,
        never = forward_or_cut(control, local, until, &mut cut) => match never {},
    };
    (driven, cut)
}

/// MOD-37 M4 D1: forwards the run's cancel into `local`, and at `until` sends `Cancel { grace:
/// RELAY_GRACE }` unless a cancel is there already; `cut` says the deadline's was the one sent.
/// Never ends: [`drive_with_deadline`] drops it when `drive` answers. `until` is absolute (review
/// L3): a timer started at this first poll would be late by the session's start.
async fn forward_or_cut(
    control: &mut Control,
    local: &watch::Sender<Signal>,
    until: tokio::time::Instant,
    cut: &mut bool,
) -> core::convert::Infallible {
    let mut timer = std::pin::pin!(tokio::time::sleep_until(until));
    // A finished `Sleep` polls `Ready` again, so the arm is disarmed after it fires (no spin).
    let mut armed = true;
    let cancel_once = |to: Signal| {
        local.send_if_modified(|seen| {
            if seen.is_cancel() {
                false
            } else {
                *seen = to;
                true
            }
        })
    };
    loop {
        tokio::select! {
            // The run first: a run cancel and the deadline in one instant end as the run's.
            biased;
            () = control.changed() => {
                let signal = control.signal();
                if signal.is_cancel() {
                    cancel_once(signal);
                }
            }
            () = &mut timer, if armed => {
                armed = false;
                *cut = cancel_once(Signal::Cancel { grace: RELAY_GRACE });
            }
        }
    }
}

/// MOD-42 M-2: the error a session raises when its `drive_once` refused with `refused` and its
/// recorder's `finish` then answered `finished`. A cancel or a lost fence wins over a failed
/// `finish` (logged at `warn`): an `Unmasked` residue or a store blip from the close-out would
/// otherwise reach the walk's catch-all `fail_hard` / `fail_candidate`, failing a cancelled run
/// (I-6) or writing unfenced on a run another process holds (A-7). Any other refusal keeps the
/// close-out's own error first, as before. `judge_sessions` orders its calls the same way.
fn refused_over_finish<T>(
    refused: EngineError,
    finished: Result<T, htui_agent::RecordError>,
    run: RunId,
    step: StepId,
) -> EngineError {
    match finished {
        Ok(_) => refused,
        Err(err) if matches!(refused, EngineError::Cancelled { .. }) || is_fenced(&refused) => {
            tracing::warn!(
                run = %run,
                step = %step,
                error = %err,
                "recorder finish failed on a cancelled or fenced session; raising the cancel or fence"
            );
            refused
        }
        Err(err) => err.into(),
    }
}

/// The error a group's `join_all` raises, if any of its candidates answered one.
///
/// Every candidate settled, so every failure is reported: one is raised, and the rest — which `?`
/// alone would drop — are logged against the run. MOD-42 I-6: a cancel is raised in preference
/// to any other error, so the caller sees `Cancelled` and settles nothing; D4: a lost fence next,
/// so the caller writes nothing on a stranger's run; otherwise the first failure write's error.
fn group_error(
    run: RunId,
    settled: impl IntoIterator<Item = Result<(), EngineError>>,
) -> Option<EngineError> {
    let (mut cancelled, mut fenced, mut first) = (None, None, None);
    for err in settled.into_iter().filter_map(Result::err) {
        let slot = if matches!(err, EngineError::Cancelled { .. }) {
            &mut cancelled
        } else if is_fenced(&err) {
            &mut fenced
        } else {
            &mut first
        };
        if slot.is_none() {
            *slot = Some(err);
        } else {
            tracing::warn!(run = %run, %err, "a further candidate's error is dropped; the first of its kind is raised");
        }
    }
    let raised = cancelled.or_else(|| fenced.take()).or_else(|| first.take());
    for err in [fenced, first].into_iter().flatten() {
        tracing::warn!(run = %run, %err, "a candidate's error is dropped for the run's cancel or lost fence");
    }
    raised
}

/// The `fanout_index` of a candidate the judge prompt's trimmer dropped outright (plan D53).
fn dropped_candidate(forward: &AssembledPrompt) -> Option<i32> {
    forward
        .trim
        .sections
        .iter()
        .find_map(|section| match section.name {
            SectionName::JudgeCandidate(index) if section.strategy == TrimStrategy::Dropped => {
                Some(index)
            }
            _ => None,
        })
}

/// Plan D52's verdict over the two calls' documents: each must parse, name one of `survivors`,
/// and agree with the other. The reason is call 0's for the winner, else `judge: <winner>`.
fn decide(documents: &[Document; 2], survivors: &[i32]) -> Result<(i32, String), JudgeFailure> {
    let [forward, reversed] = documents;
    let forward = parse_judge_verdict(&forward.body)?;
    let reversed = parse_judge_verdict(&reversed.body)?;
    for verdict in [&forward, &reversed] {
        if !survivors.contains(&verdict.winner) {
            return Err(JudgeFailure::OutOfRange {
                winner: verdict.winner,
                survivors: survivors.to_vec(),
            });
        }
    }
    if forward.winner != reversed.winner {
        return Err(JudgeFailure::Disagreement {
            forward: forward.winner,
            reversed: reversed.winner,
        });
    }
    let reason = forward
        .reasons
        .get(&forward.winner.to_string())
        .cloned()
        .unwrap_or_else(|| format!("judge: {}", forward.winner));
    Ok((forward.winner, reason))
}

/// Everything [`Engine::verify`] reads, as a struct rather than seven arguments.
///
/// [`crate::gate::SettleInput`]'s own reason, one stage earlier: the order the checks happen in is
/// stated once, in the function, and the call site names what it is handing over.
#[derive(Debug)]
struct VerifyStage<'a> {
    /// The run, for `project_id` — `repos` is what says which tree is the primary's.
    run: &'a Run,
    /// The step the report belongs to (`command_run.run_step_id`).
    step: &'a RunStep,
    /// The phase, for `verify_command` and `deadline_seconds`.
    phase: &'a SnapshotPhase,
    /// Stage 2's rows, in scope order.
    trees: &'a [RunStepTree],
    /// Where the deadline's remainder is measured from: `run_step.started_at` for a `fan_out = 1`
    /// step, the moment `prepare` answered for a fan-out candidate (plan D48), so a
    /// `shared_serialized` sibling is not charged for the per-repo lock wait.
    started_at: DateTime<Utc>,
    /// Stage 2's `cwd`, the `command_run.cwd` fallback when there is no primary tree (H-23).
    session_cwd: &'a Path,
    /// Stage 4's answer: a verify runs only on `Ok` (blueprint A-3).
    result: &'a Result<DoneEvent, DriverError>,
    /// MOD-37 M4 D1: the step deadline cut the session; the verify gets `Some(ZERO)` at once,
    /// whatever the engine clock says.
    deadline_cut: bool,
}

/// MOD-12 M2 D6: what one session may spend, and the batch when the batch's remainder was the
/// binding term (so a breach can name it, D6's last bullet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Allowance {
    /// The recorder's cap and the driver's `budget_micros`, USD micros, never below 0.
    micros: i64,
    /// `Some` only when the batch term is strictly smaller than the run term (or the only one).
    batch: Option<BatchId>,
}

/// MOD-12 M2 D6: `min(run_cap - run_spent, batch_cap - batch_spent)` over the caps that are known,
/// floored at 0; an unknown spend against a known cap reads as 0 (today's recorder starts every
/// session at zero, so a run with no costed step keeps its whole cap). No cap known: `None`, no cap
/// is set (unchanged). A tie names the run, so the shipped `cap breached` text is kept.
/// `batch` is `(id, per_token_cap_batch, batch_spend)`.
fn session_allowance(
    run_cap: Option<i64>,
    run_spent: Option<i64>,
    batch: Option<(BatchId, Option<i64>, Option<i64>)>,
) -> Option<Allowance> {
    let run = run_cap.map(|cap| cap.saturating_sub(run_spent.unwrap_or(0)).max(0));
    let batch_term = batch.and_then(|(id, cap, spent)| {
        cap.map(|cap| (id, cap.saturating_sub(spent.unwrap_or(0)).max(0)))
    });
    match (run, batch_term) {
        (None, None) => None,
        (Some(micros), None) => Some(Allowance {
            micros,
            batch: None,
        }),
        (None, Some((id, micros))) => Some(Allowance {
            micros,
            batch: Some(id),
        }),
        (Some(run), Some((id, batch))) => Some(if batch < run {
            Allowance {
                micros: batch,
                batch: Some(id),
            }
        } else {
            Allowance {
                micros: run,
                batch: None,
            }
        }),
    }
}

/// A promoted step's chat directories (ANA-2 `:1208-1213`): the primary repo's tree as `cwd`,
/// else the first tree, and every other tree beside it. `None` for a step with no tree.
fn chat_dirs(trees: &[RunStepTree], repos: &[Repo]) -> Option<(PathBuf, Vec<PathBuf>)> {
    let primary = trees
        .iter()
        .position(|tree| {
            repos
                .iter()
                .any(|repo| repo.id == tree.repo_id && repo.is_primary)
        })
        .unwrap_or(0);
    let cwd = PathBuf::from(&trees.get(primary)?.path);
    let extra_dirs = trees
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != primary)
        .map(|(_, tree)| PathBuf::from(&tree.path))
        .collect();
    Some((cwd, extra_dirs))
}

/// An excerpt set with no files, whose audit records the caps a pass *would* have run under.
///
/// Used where no pass runs: `phase_spec`, which the handoff path shares (D125), and the judge,
/// whose placeholder set cannot place `{{excerpts}}` (D109). A phase prompt's set is
/// `Self::with_excerpts`'.
fn no_excerpts(caps: htui_core::prompt::excerpt::ExcerptCaps) -> ExcerptSet {
    ExcerptSet {
        files: Vec::new(),
        audit: ExcerptAudit {
            provider_set: vec![BUILTIN_ID.to_owned()],
            roots: Vec::new(),
            considered: 0,
            selected: 0,
            caps,
            files: Vec::new(),
        },
        notes: Vec::new(),
    }
}

/// The rows `walk` skipped that rank above `chosen` in `phase.candidates` (plan D60).
///
/// The walk partitions the candidates in order, so pairing each candidate with the next eligible
/// row or else the next skipped one recovers every skipped row's rank exactly — even when one
/// agent is a candidate twice under two models.
fn skipped_above<'w>(
    phase: &SnapshotPhase,
    walk: &'w Walk,
    chosen: &SnapshotCandidate,
) -> Vec<&'w Skipped> {
    let mut eligible = walk.eligible.iter().peekable();
    let mut skipped = walk.skipped.iter();
    let mut above = Vec::new();
    for candidate in &phase.candidates {
        if eligible.next_if(|row| *row == candidate).is_some() {
            if candidate == chosen {
                break;
            }
        } else if let Some(row) = skipped.next() {
            above.push(row);
        }
    }
    above
}

/// The name an interrupted step's park and note give it: its node's, or (MOD-139 M2, T4 repair 2)
/// a part's own `phase_name` (`<divided>/<part_key>`), whose attempt is the part's, where its
/// node is the planner.
fn interrupted_name<'s>(step: &'s RunStep, phase: &'s SnapshotPhase) -> &'s str {
    if step.role == StepRole::Part {
        &step.phase_name
    } else {
        &phase.name
    }
}

/// N3 (plan D115): an interrupted step whose trees were reset, parked with its budget spent.
fn spent_note(step: &RunStep, phase: &SnapshotPhase, listed: &str) -> String {
    format!(
        "{INTERRUPTED}: retry budget spent: step {} (`{}` attempt {}); trees: {listed}; the run \
         is parked",
        step.id,
        interrupted_name(step, phase),
        step.attempt
    )
}

/// N2 (plan D115): an interrupted step whose trees were left exactly as found.
fn not_reset_note(step: &RunStep, phase: &SnapshotPhase, listed: &str, reason: &str) -> String {
    format!(
        "{NOT_RESET}: step {} (`{}` attempt {}); trees: {listed}; reason: {reason}; the run is \
         parked for a human",
        step.id,
        interrupted_name(step, phase),
        step.attempt
    )
}

/// Blueprint §9.3's `{tree}, …`: `{repo} {path} before_hash {base_ref}` per row, plus
/// ` labelled htui/{step} at {head}` when the reset named a label in that repo. A step with no
/// tree row (a crash before `upsert_step_tree`) reads `none`.
fn trees_text(step: StepId, trees: &[RunStepTree], labelled: &[(RepoId, String)]) -> String {
    if trees.is_empty() {
        return "none".to_owned();
    }
    trees
        .iter()
        .map(|tree| {
            let label = labelled
                .iter()
                .find(|(repo, _)| *repo == tree.repo_id)
                .map_or_else(String::new, |(_, head)| {
                    format!(" labelled htui/{step} at {head}")
                });
            format!(
                "{} {} before_hash {}{label}",
                tree.repo_id, tree.path, tree.base_ref
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a run has a live step at `position` this walk would have to wait on.
///
/// Exposed because milestone 6's Runs tab renders the same answer, which it would otherwise
/// re-derive from `run_steps`.
#[must_use]
pub fn live_step_at(steps: &[RunStep], position: i32) -> Option<&RunStep> {
    latest_at(steps, position).filter(|step| {
        matches!(
            step.status,
            StepStatus::Pending | StepStatus::Running | StepStatus::AwaitingApproval
        )
    })
}

/// The instant the production clock hands a writer, for a caller that has no [`Clock`] of its own.
#[must_use]
pub fn truncated(now: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::SubsecRound as _;
    now.trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// Builds an [`Engine`] over a `FakeOrchestrator`'s parts and dispatches one command.
///
/// **This is the wiring T3's `FakeOrchestrator::dispatch` left as a `todo!()`**, and it lives here
/// rather than in `fake.rs` for the reason the file itself gives: every part is already public on
/// the orchestrator, and what was missing was `engine.rs`. Putting it beside the `Engine` keeps
/// `fake.rs` exactly as T3 shipped it, and lets `conformance.rs`'s `impl Orchestrate for
/// FakeOrchestrator` call one function instead of re-deciding eighteen fields per case.
///
/// A fresh `Engine` per command is not a concession to the test: the engine holds nothing across a
/// call (plan D16), so this is the shape milestone 6's Runs tab has too.
///
/// # Errors
/// Every [`EngineError`] the walk raises.
#[cfg(feature = "test-support")]
pub async fn dispatch_fake(
    orch: &crate::fake::FakeOrchestrator,
    command: Command,
) -> Result<CommandOutcome, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.dispatch(command).await
}

/// [`Engine::claim`] over the same parts (plan D84).
///
/// # Errors
/// Every [`EngineError`] the claim and the walk raise.
#[cfg(feature = "test-support")]
pub async fn claim_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
) -> Result<CommandOutcome, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.claim(run).await
}

/// [`Engine::settle_stop`] over a `FakeOrchestrator`'s parts (MOD-125 M2 conformance).
///
/// # Errors
/// As [`Engine::settle_stop`].
#[cfg(feature = "test-support")]
pub async fn settle_stop_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
) -> Result<bool, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.settle_stop(run).await
}

/// MOD-139 M3 D11: [`Engine::enqueue`] over a `FakeOrchestrator`'s parts — `Manual`, the item's
/// default scope, no workspace — so `start_enabled`, `missing_tags` and the production resolve
/// run as for `StartRun`.
///
/// # Errors
/// [`Engine::enqueue`]'s.
#[cfg(feature = "test-support")]
pub async fn enqueue_fake(
    orch: &crate::fake::FakeOrchestrator,
    item: ItemId,
) -> Result<RunId, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    Box::pin(engine.enqueue(item, htui_core::model::RunMode::Manual, None, None)).await
}

/// [`Engine::enqueue_in_batch`] over a `FakeOrchestrator`'s parts (MOD-12 M2 conformance).
///
/// # Errors
/// [`Engine::enqueue`]'s.
#[cfg(feature = "test-support")]
pub async fn enqueue_in_batch_fake(
    orch: &crate::fake::FakeOrchestrator,
    item: ItemId,
    batch: BatchId,
    workspace: Option<WorkspaceId>,
) -> Result<RunId, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.enqueue_in_batch(item, batch, workspace).await
}

/// [`Engine::resume`] over the same parts (ANA-2 §12 criterion 3).
///
/// # Errors
/// Every [`EngineError`] the walk raises.
#[cfg(feature = "test-support")]
pub async fn resume_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
) -> Result<Resume, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.resume(run).await
}

/// [`Engine::resume_stopped`] over the same parts (MOD-125 M3 D3).
///
/// # Errors
/// As [`Engine::resume_stopped`].
#[cfg(feature = "test-support")]
pub async fn resume_stopped_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
) -> Result<Option<Rest>, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.resume_stopped(run).await
}

/// [`Engine::collect_run`] over the same parts (MOD-132 M2 P9).
///
/// # Errors
/// As [`Engine::collect_run`].
#[cfg(feature = "test-support")]
pub async fn collect_run_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
) -> Result<target::CollectReport, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    Box::pin(engine.collect_run(run)).await
}

/// [`Engine::request_collect`] over the same parts, as the harness's user (MOD-132 M2 P10).
///
/// # Errors
/// As [`Engine::request_collect`].
#[cfg(feature = "test-support")]
pub async fn request_collect_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: RunId,
    consents: &[(RepoId, htui_core::model::CollectConsent)],
) -> Result<usize, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.request_collect(run, consents, orch.user()).await
}

/// [`Engine::land`] over the same parts (MOD-133 D9).
///
/// # Errors
/// As [`Engine::land`].
#[cfg(feature = "test-support")]
pub async fn land_fake(
    orch: &crate::fake::FakeOrchestrator,
    run: Option<RunId>,
) -> Result<usize, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.land(run).await
}

/// [`Engine::sweep`] over the same parts (plan D98): the second process's sweep in every
/// recovery case, over a `FakeOrchestrator::restarted` harness.
///
/// # Errors
/// As [`Engine::sweep`].
#[cfg(feature = "test-support")]
pub async fn sweep_fake(orch: &crate::fake::FakeOrchestrator) -> Result<Vec<Adopted>, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = RunSecrets::new(orch.secret_source());
    let engine = Engine::new(fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.sweep().await
}

/// The eighteen fields, filled from the harness. `secrets` is lent as both the scrubber and the
/// secrets part, as `htui-worker`'s `Kit::engine` lends its `RunSecrets` (MOD-10 D11).
///
/// `app` is read here rather than cached because `MemStore::set_app_setting` (`mem.rs:430`) is the
/// only writer a case can reach for `step_deadline_seconds` — `SettingKey` is a closed enum of
/// eleven that does not carry it, and `ProjectPatch` has no `settings` field — so a map captured at
/// construction would silently ignore the one knob the deadline case has.
#[cfg(feature = "test-support")]
pub(crate) async fn fake_parts<'a>(
    orch: &'a crate::fake::FakeOrchestrator,
    graphs: &'a crate::fake::FakeGraphSource<'a>,
    driver: DriverFor<'a>,
    secrets: &'a RunSecrets,
) -> Result<
    EngineParts<
        'a,
        htui_core::store::MemStore,
        crate::fake::FakeGraphSource<'a>,
        crate::fake::FakeIsolator,
        crate::fake::FakeVerifier,
        crate::fake::TestClock,
        FirstCandidate,
        crate::fake::FakeOrchestrator,
    >,
    EngineError,
> {
    fake_parts_with(orch, graphs, driver, secrets, &FirstCandidate).await
}

/// [`fake_parts`] with the caller's `selector`, for a case that must spread one group over several
/// agents.
#[cfg(feature = "test-support")]
pub(crate) async fn fake_parts_with<'a, A: AgentSelector + ?Sized>(
    orch: &'a crate::fake::FakeOrchestrator,
    graphs: &'a crate::fake::FakeGraphSource<'a>,
    driver: DriverFor<'a>,
    secrets: &'a RunSecrets,
    selector: &'a A,
) -> Result<
    EngineParts<
        'a,
        htui_core::store::MemStore,
        crate::fake::FakeGraphSource<'a>,
        crate::fake::FakeIsolator,
        crate::fake::FakeVerifier,
        crate::fake::TestClock,
        A,
        crate::fake::FakeOrchestrator,
    >,
    EngineError,
> {
    let app = orch.store.app_settings().await?;
    let box_profile = orch
        .store
        .box_profile(orch.box_id())
        .await?
        .ok_or(EngineError::Store(StoreError::NotFound {
            entity: "box",
            id: orch.box_id().to_string(),
        }))?;
    Ok(EngineParts {
        store: &orch.store,
        graphs,
        isolator: &orch.isolator,
        verifier: &orch.verifier,
        clock: &orch.clock,
        selector,
        sink: orch,
        driver,
        policy: orch.policy_for(),
        control: orch.control_for(),
        scrubber: secrets,
        secrets,
        app,
        box_profile,
        box_id: orch.box_id(),
        owner: orch.owner(),
        dead_walks: &orch.dead_walks,
        user: orch.user(),
        tails: orch.tails(),
        tools: orch.tool_host(),
        targets: orch.target_ops(),
        components: orch.component_ops(),
    })
}

/// Plan D13's harness-side document producer, wired to the seam the engine calls.
///
/// It lives here rather than in `fake.rs` because [`SessionSink`] is `engine.rs`'s trait and T3
/// shipped `FakeOrchestrator::after_done` with the shape to satisfy it — the impl is the one line
/// that joins them, and putting it beside the trait keeps `fake.rs` as T3 left it.
#[cfg(feature = "test-support")]
impl SessionSink for crate::fake::FakeOrchestrator {
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        _done: &DoneEvent,
    ) -> Result<(), StoreError> {
        Self::after_done(self, item, step, phase, key).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// MOD-41 T9 (OQ-4, blueprint B-6, F-21): the queued cancel, white-box over `cancel_queued`, whose
/// race with another process's claim no conformance case can reach between the read and the write.
#[cfg(test)]
mod queued_cancel;

/// MOD-138 M3 T3 repair 1: [`Engine::settle_walk`]'s cut writes (blueprint §3.6 step 4), driven
/// over a walk end the scheduler would hand it.
#[cfg(test)]
mod settle_walk_writes;
