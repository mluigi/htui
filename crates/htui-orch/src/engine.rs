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

/// MOD-117 M3 D9: a run's components brought up before its first step, [`Engine::components_ready`].
mod components;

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

    /// §6.2's `run`/`queue` up to the claim (MOD-4 plan D186, blueprint F-I): read the item's
    /// graph once, resolve the target cascade and refuse a target that cannot run here (MOD-130
    /// M2 P10, P11), then refuse tags missing on the box the work runs on, then resolve the graph
    /// against that box and refuse rung 4, each refusal onto the item (MOD-130 M3 P2, D9), and
    /// create the run `queued` on the target, naming this box its driver when the work runs on
    /// another box (D8, P1). `create_run` moves the item `open | failed -> queued` in its own
    /// transaction, so it admits one run per item and no item lock is needed.
    ///
    /// `pub` so milestone 6's `run_worker` can take the run's lock between this and
    /// [`Self::claim`]: `StartRun` is exactly the two, in that order.
    ///
    /// `workspace` is recorded as `run.workspace_id` (MOD-125 D3): the workspace the run is
    /// started from, which a workspace stop gates at the claim.
    ///
    /// # Errors
    /// [`EngineError::TargetRefused`] (MOD-130 M2 P10: the cascade's target cannot run here, after
    /// its note on the item, before the tags and rung 4 (M3 P2); R1 L2: a retired one with no
    /// note), [`EngineError::MissingTags`] (`R-ORCH-10` on the target box, after its note on the
    /// item, before resolution), [`EngineError::Resolve`] (rung 4, after its note on the item; or
    /// `NoGraph`, before the target is resolved), the store's
    /// `Constraint` ([`scope_row_run_workspace`](htui_core::store::scope_row_run_workspace)) for a
    /// scope-row item started from another workspace (R1 L3: before the tags, nothing written),
    /// and the store's refusals, among them `create_run`'s for a target retired since it was read
    /// (P8).
    pub async fn enqueue(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError> {
        Box::pin(self.enqueue_on(item, mode, repo_scope, workspace, None))
            .await
            .map(|run| run.id)
    }

    /// [`Self::enqueue`] with [`Command::StartRun`]'s `on` (MOD-43 M1, P6): `Some(b)` skips the
    /// cascade and takes machine `b`'s `local` target
    /// ([`box_target`](htui_core::store::WorkerStore::box_target)), recorded as
    /// [`Picked`](htui_core::model::TargetSource::Picked), and its refusals write nothing to the
    /// item (P8). `None` is [`Self::enqueue`].
    ///
    /// Answers the run row `create_run` wrote (MOD-43 M1 R1b): its
    /// [`driver`](htui_core::model::Run::driver) and `queued_at` decide what a start does next
    /// without a read after the write, whose failure would read a run queued for another box as
    /// this box's to claim.
    ///
    /// # Errors
    /// [`Self::enqueue`]'s, and `box_target`'s refusal of a box that is not this user's machine
    /// (unknown or another user's: `NotFound`; a container: `Constraint`), before anything is
    /// written.
    pub async fn enqueue_on(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
        on: Option<BoxId>,
    ) -> Result<Run, EngineError> {
        Box::pin(self.enqueue_with(item, mode, repo_scope, None, workspace, on)).await
    }

    /// MOD-12 D6, D7: [`Self::enqueue`] for the queue runner — an `auto` run over the item's
    /// default scope, recorded under `batch`. `create_run` refuses a closed or unknown batch.
    ///
    /// # Errors
    /// [`Self::enqueue`]'s.
    pub async fn enqueue_in_batch(
        &self,
        item: ItemId,
        batch: BatchId,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError> {
        Box::pin(self.enqueue_with(
            item,
            htui_core::model::RunMode::Auto,
            None,
            Some(batch),
            workspace,
            None,
        ))
        .await
        .map(|run| run.id)
    }

    /// MOD-133 F2 L5: the queue runner could not start a run of `item` for `reason` (an
    /// `IntegrateRefused` sentence, which writes nothing itself and leaves the item `open` and
    /// queued): one note on the item, ``the queue cannot start a run: <reason>``, by this engine's
    /// user on this box. The runner calls it once per batch and reason.
    ///
    /// # Errors
    /// The store's own.
    pub async fn note_queue_refusal(&self, item: ItemId, reason: &str) -> Result<(), EngineError> {
        self.note(
            item,
            format!("the queue cannot start a run: {reason}"),
            None,
            self.now(),
        )
        .await
    }

    /// The body `enqueue` had, with `batch_id` threaded into `NewRun` (MOD-12 D7) and the
    /// picker's box `picked` (MOD-43 M1, P6): `Some` takes that machine's `local` target in place
    /// of the cascade, and its refusals write nothing (P8): the target row is created
    /// ([`box_target`](htui_core::store::WorkerStore::box_target)) only once every refusal has
    /// passed, right before `create_run` (R1b). Answers the row `create_run` wrote.
    async fn enqueue_with(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        batch: Option<BatchId>,
        workspace: Option<WorkspaceId>,
        picked: Option<BoxId>,
    ) -> Result<Run, EngineError> {
        let item = self.item(item).await?;
        // MOD-144 (PD1): `create_run`'s own law first (`startable`: `open` and no live graph run),
        // so neither the tag check nor rung 4 writes a note on, or blocks, an item some live run
        // already holds, and a refused item writes no note (D98). `create_run` re-checks it under
        // the item lock and stays the authority (MOD-7 D98). This read takes no lock; a run
        // another box creates after it is caught by the refusals' own `block_if_idle`.
        crate::command::start_enabled(&item, &self.parts.store.runs(item.id).await?)?;
        // MOD-130 M2 R1 L3: a scope row's runs carry its own workspace (MOD-147 D8). Another one is
        // `create_run`'s refusal, answered here before anything writes, so the cascade never
        // resolves (or refuses) a target for a run that could not be created.
        let project = self.project_row(item.project_id).await?;
        htui_core::store::run_workspace_for(project.owner_workspace_id, workspace).map_err(
            |asked| {
                StoreError::Constraint(htui_core::store::scope_row_run_workspace(
                    &project.slug,
                    asked,
                ))
            },
        )?;
        // MOD-130 M3 P3: the graph is read once. Its `target_id` is the workflow level of the
        // cascade, and the same read is resolved below, so the two never come from different
        // graph revisions.
        let graph = graph::read_graph(self.parts.graphs, &item).await?;
        // MOD-130 M2 P2, P11: before the tags and resolution (M3 P2), and before `create_run`,
        // which re-reads the chosen target under its own lock (P8). MOD-43 M1 (P6): a box from
        // the picker names its machine's `local` target instead, read or built in memory here
        // and written only once nothing refused the start (R1b).
        let (mut chosen, binding) = match picked {
            Some(machine) => {
                let binding = self.picked_binding(machine).await?;
                let chosen = htui_core::model::ResolvedTarget {
                    target: binding.target.id,
                    source: htui_core::model::TargetSource::Picked,
                };
                (chosen, binding)
            }
            None => {
                let chosen = self
                    .cascade_target(&item, &project, workspace, graph.graph.target_id)
                    .await?;
                let binding =
                    htui_core::store::WorkerStore::target_binding(self.parts.store, chosen.target)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "target",
                            id: chosen.target.to_string(),
                        })?;
                (chosen, binding)
            }
        };
        let machine = picked;
        let picked = machine.is_some();
        if let Some(refusal) =
            htui_core::model::run_start_refusal(&binding, self.parts.box_id, self.runnable)
        {
            return Err(self
                .refuse_target(&item, refusal, chosen.source, picked)
                .await?);
        }
        // MOD-130 M3 D9: the box the work runs on, whose tags and `agent_box` rows decide.
        let on = htui_core::model::runs_on(&binding, self.parts.box_id);
        // R-ORCH-10 at queue time (MOD-7 milestone 3, D79): before resolution, so an item that
        // lacks tags *and* has no candidate is refused for the tags, the cheaper fact, read on
        // the target box (MOD-130 M3 D9).
        let missing = self.parts.graphs.missing_tags(item.id, on).await?;
        if !missing.is_empty() {
            return Err(self.refuse_missing_tags(&item, missing, picked).await?);
        }
        let resolved = match graph::resolve_with(
            self.parts.store,
            self.parts.graphs,
            &item,
            graph,
            mode,
            &self.parts.app,
            repo_scope.as_deref(),
            on,
            workspace,
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(ResolveError::NoCandidate { phase }) => {
                return Err(self.refuse_rung_four(&item, phase, picked).await?.into());
            }
            Err(err) => return Err(err.into()),
        };
        // MOD-43 M1 (P7): a `local` target on another machine runs in that machine's checkout of
        // every repo of the scope. A local run on this box is not checked: its isolator refuses.
        if binding.target.kind == htui_core::model::TargetKind::Local
            && on != self.parts.box_id
            && let Some(refusal) = self
                .no_checkout(&binding, on, item.project_id, &resolved.repo_scope)
                .await?
        {
            return Err(self
                .refuse_target(&item, refusal, chosen.source, picked)
                .await?);
        }

        // MOD-43 M1 R1b (P8): every refusal passed, so the picked machine's `local` target is
        // written now (or read, when it was bound already). `create_run` re-reads it under its
        // own lock, as any chosen target.
        if let Some(machine) = machine {
            chosen.target = htui_core::store::WorkerStore::box_target(self.parts.store, machine)
                .await?
                .id;
        }

        let now = self.now();
        let id = RunId::new();
        // `create_run` refuses an item that is not `open` or has a live graph run, under its lock
        // (MOD-144); the check above is its mirror.
        let run = self
            .parts
            .store
            .create_run(NewRun {
                workspace_id: workspace,
                id,
                project_id: item.project_id,
                item_id: item.id,
                mode,
                target_box_id: on,
                executing_box_id: htui_core::model::driver_of(&binding, self.parts.box_id),
                started_by: self.parts.user,
                graph_snapshot: resolved.snapshot,
                repo_scope: resolved.repo_scope,
                queued_at: now,
                batch_id: batch,
                target: Some(chosen),
                parent_run_id: None,
                parent_step_id: None,
            })
            .await?;
        Ok(run)
    }

    /// MOD-43 M1 R1b (P6, P8): the binding of machine `machine`'s `local` target, for a picked
    /// start's refusals, with nothing written: the bound row when there is one, else the row
    /// [`box_target`](htui_core::store::WorkerStore::box_target) would create, in memory (a fresh
    /// id, the first of [`box_target_names`](htui_core::model::box_target_names)). `bound` and
    /// `host` are the machine's row.
    ///
    /// # Errors
    /// `box_target`'s refusals: `NotFound` for a box that is not this user's, `Constraint` with
    /// [`box_target_refused`](htui_core::store::traits::box_target_refused)'s sentence for a
    /// container; the store's own.
    async fn picked_binding(
        &self,
        machine: BoxId,
    ) -> Result<htui_core::model::TargetBinding, EngineError> {
        let store = self.parts.store;
        let row = htui_core::store::WorkerStore::box_row(store, machine)
            .await?
            .filter(|row| row.user_id == self.parts.user)
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: machine.to_string(),
            })?;
        if row.kind == htui_core::model::BoxKind::Container {
            return Err(
                StoreError::Constraint(htui_core::store::traits::box_target_refused(&row.hostname))
                    .into(),
            );
        }
        let target = match htui_core::store::WorkerStore::local_target(store, machine).await? {
            Some(target) => target,
            None => {
                let now = self.now();
                let [name, _] = htui_core::model::box_target_names(&row.hostname, machine);
                htui_core::model::Target {
                    id: htui_core::model::TargetId::new(),
                    name,
                    kind: htui_core::model::TargetKind::Local,
                    locator: Value::Object(serde_json::Map::new()),
                    box_id: Some(machine),
                    probed_at: None,
                    probed_by: None,
                    probe_error: None,
                    image_digest: None,
                    retired_at: None,
                    created_at: now,
                    updated_at: now,
                }
            }
        };
        Ok(htui_core::model::TargetBinding {
            target,
            bound: Some(row.clone()),
            host: Some(row),
        })
    }

    /// MOD-43 M1 (P7): [`TargetRefusal::NoCheckout`](htui_core::model::TargetRefusal::NoCheckout)
    /// when some repo of `scope` has no `repo_box_path` row on machine `on`, the missing repos
    /// named through the project's repos in scope order (a repo of another project by its id),
    /// else `None`.
    async fn no_checkout(
        &self,
        binding: &htui_core::model::TargetBinding,
        on: BoxId,
        project: ProjectId,
        scope: &[RepoId],
    ) -> Result<Option<htui_core::model::TargetRefusal>, EngineError> {
        // R1b: the box's checkouts in one read, not one read per repo of the scope.
        let paths = htui_core::store::WorkerStore::repo_paths(self.parts.store, on).await?;
        let missing: Vec<RepoId> = scope
            .iter()
            .copied()
            .filter(|&repo| !paths.iter().any(|path| path.repo_id == repo))
            .collect();
        if missing.is_empty() {
            return Ok(None);
        }
        let repos = htui_core::store::WorkerStore::repos(self.parts.store, project).await?;
        let name = |id: RepoId| {
            repos
                .iter()
                .find(|repo| repo.id == id)
                .map_or_else(|| id.to_string(), |repo| repo.name.clone())
        };
        let host = binding
            .host
            .as_ref()
            .or(binding.bound.as_ref())
            .map_or_else(|| on.to_string(), |machine| machine.hostname.clone());
        Ok(Some(htui_core::model::TargetRefusal::NoCheckout {
            name: binding.target.name.clone(),
            host,
            repos: missing.into_iter().map(name).collect(),
        }))
    }

    /// §6.2's `run`/`queue`: [`Self::enqueue_on`], then [`Self::claim`] (MOD-4 plan D186). A run
    /// another box drives (a machine picked or cascaded to, MOD-43 M1, P9) is answered `queued`
    /// and never claimed here: its machine claims it. The driver is the enqueued row's, so no
    /// read after the write decides it (R1b).
    async fn start_run(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
        on: Option<BoxId>,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self
            .enqueue_on(item, mode, repo_scope, workspace, on)
            .await?;
        if run.driver() != self.parts.box_id {
            return Ok(CommandOutcome::Started {
                run: run.id,
                rest: Rest {
                    run: RunStatus::Queued,
                    position: None,
                    failure: None,
                },
            });
        }
        self.claim(run.id).await
    }

    /// Plan D84: `claim_run`, then the leased walk — `start_run`'s tail, factored out so a run a
    /// refusal left `queued` can be re-attempted. No [`Command`] variant carries it (ANA-2 §6.2
    /// has none): `htui`'s `run_worker` calls it after [`Self::enqueue`] for `StartRun`, and again
    /// for a run a refusal left `queued` once a walk of that process rests (MOD-4 plan D186).
    ///
    /// The walk runs under the lease's heartbeat, which sleeps on `tokio::time`: the caller needs
    /// a Tokio runtime with the time driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// [`EngineError::ClaimRefused`] naming the rule when the box is full or the scope overlaps, or
    /// the run's workspace is stopped (MOD-125 D5), the run then left `queued` with nothing
    /// written; [`EngineError::MissingTags`] when the run's item needs tags the run's target box
    /// lacks (MOD-130 M3 D9), after `claim_run` failed the run and blocked its item in its
    /// transaction and this engine wrote the note afterwards in a separate call, outside that
    /// transaction (`R-ORCH-10`, MOD-7 milestone 3 D85, as rung 4 does). If the walk is preempted
    /// or a store call fails in between, the run stays `failed` and the item `blocked` without the
    /// note, and `run.failure` (`missing_tags_failure`'s sentence) is the lasting record;
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn claim(&self, run: RunId) -> Result<CommandOutcome, EngineError> {
        let now = self.now();
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        // Anything but `Admitted` is a refusal. `MissingTags` is `R-ORCH-10`'s: `claim_run`
        // already failed the run and blocked its item, and the engine adds the note (D78). The
        // four verdicts named in the last arm are ANA-2 §4.7's admission, not claimable, box full
        // or overlap (plan D83), and MOD-125 D5's stopped workspace, which wrote nothing and left
        // the run as it was.
        let claim = self
            .parts
            .store
            .claim_run(run, self.parts.box_id, self.parts.owner, now, ttl)
            .await?;
        match claim {
            Claim::Admitted => {}
            // Its own arm, never `ClaimRefused`, so it can never reach the worker as a refusal
            // and be re-queued (`htui/src/run_worker.rs`'s two re-queue arms, blueprint H-3).
            Claim::MissingTags { missing } => {
                let item = Self::item_of(&self.run(run).await?)?;
                self.note(item, missing_tags_failure(&missing), None, now)
                    .await?;
                return Err(EngineError::MissingTags {
                    item,
                    run: Some(run),
                    missing,
                });
            }
            // Named, not a catch-all: a new `Claim` verdict is a compile error here until it is
            // sorted into a refusal or not (blueprint R-43).
            claim @ (Claim::NotClaimable
            | Claim::WorkspaceStopped { .. }
            | Claim::SlotFull { .. }
            | Claim::Overlaps { .. }) => {
                return Err(EngineError::ClaimRefused { run, claim });
            }
        }

        // `sent` was read before the claim was sent, so `sent + ttl` is a fence the store's
        // expiry cannot precede (MOD-40 plan OQ-2), on tokio's monotonic clock, which no
        // wall-clock step moves (MOD-41 plan D3). `now` only stamps the rows.
        let rest = self
            .walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
            .await?;
        Ok(CommandOutcome::Started { run, rest })
    }

    /// Plan D62's rung 4 at `StartRun`: no run row exists, so the refusal is written to the item —
    /// ``no_candidate_agent: phase `<p>` `` as a note and `open -> blocked` — and handed back for
    /// the caller to raise. One [`block_if_idle`](htui_core::store::WriteStore::block_if_idle)
    /// call (MOD-144 R1): it takes the item's lock before it reads the item's runs, so a live run
    /// another box created since `startable`'s lock-free read (`create_run` no longer writes the
    /// item) makes it write nothing (D98: the run holds the item), and the refusal is still
    /// raised here. An item another writer moved since (a close, a block) keeps its status and
    /// still gets the note: a refusal nobody can read is what invariant 7 forbids.
    ///
    /// MOD-43 M1 (P8): `picked` (a box from the picker) writes nothing; the refusal is still
    /// handed back.
    async fn refuse_rung_four(
        &self,
        item: &Item,
        phase: String,
        picked: bool,
    ) -> Result<ResolveError, EngineError> {
        if !picked {
            let failure = RunFailure::NoCandidateAgent {
                phase: phase.clone(),
                detail: String::new(),
            };
            self.block_if_idle(item.id, failure.to_string()).await?;
        }
        Ok(ResolveError::NoCandidate { phase })
    }

    /// `R-ORCH-10` at `StartRun` (MOD-7 milestone 3, D79, D82): no run row exists, so the refusal
    /// is written to the item, `missing tags: a, b` as a note on this box and `open -> blocked`,
    /// and handed back. The write is [`Self::refuse_rung_four`]'s one `block_if_idle` call, with
    /// its rules: nothing over a live run another box created since `startable`'s read (D98), the
    /// note on an item another writer moved (invariant 7).
    ///
    /// MOD-43 M1 (P8): `picked` writes nothing, as [`Self::refuse_rung_four`].
    async fn refuse_missing_tags(
        &self,
        item: &Item,
        missing: Vec<String>,
        picked: bool,
    ) -> Result<EngineError, EngineError> {
        if !picked {
            self.block_if_idle(item.id, missing_tags_failure(&missing))
                .await?;
        }
        Ok(EngineError::MissingTags {
            item: item.id,
            run: None,
            missing,
        })
    }

    /// MOD-130 M2 P11: the target cascade's levels for a run of `item` (filed on `project`)
    /// started from `workspace`, resolved by [`htui_core::model::resolve_target`]. An item filed
    /// on a scope row answers its project row as `workspace` and has no project level (D5); any
    /// other item's workspace level is the scope row of `workspace`, the level skipped when it is
    /// `None` (D6). Settings is `app_setting.default_target` (P5).
    ///
    /// # Errors
    /// `NotFound` for a scope row gone since `scope_project` read it, the store's own, and
    /// `default_target_in`'s for a malformed Settings value.
    async fn cascade_target(
        &self,
        item: &Item,
        project: &Project,
        workspace: Option<WorkspaceId>,
        workflow: Option<htui_core::model::TargetId>,
    ) -> Result<htui_core::model::ResolvedTarget, EngineError> {
        // MOD-44 M3 P46: the one cascade, so the pre-enqueue filters never disagree with it.
        crate::target::resolve::cascade(
            self.parts.store,
            &self.parts.app,
            item,
            project,
            workspace,
            workflow,
        )
        .await
    }

    /// MOD-130 M2 P11: the project row `id`, `NotFound` when it is gone.
    async fn project_row(&self, id: ProjectId) -> Result<Project, EngineError> {
        htui_core::store::WorkerStore::project(self.parts.store, id)
            .await?
            .ok_or_else(|| {
                StoreError::NotFound {
                    entity: "project",
                    id: id.to_string(),
                }
                .into()
            })
    }

    /// MOD-130 M2 P10 at `StartRun`: the target `level` chose cannot run here, and no run row
    /// exists, so the refusal's sentence and its level (R1 F1: ``…; chosen by its project``) are
    /// written to the item as a note and `open -> blocked`, and [`EngineError::TargetRefused`] is
    /// handed back. The write is [`Self::refuse_missing_tags`]'s one `block_if_idle` call, with
    /// its rules: nothing over a live run another box created since `startable`'s read (D98), the
    /// note on an item another writer moved (invariant 7).
    ///
    /// R1 L2: a [`Retired`](htui_core::model::TargetRefusal::Retired) refusal is soft: it writes
    /// no note and blocks nothing. Retiring refuses a target any level names, so only a race
    /// reaches it (a stale `app` map, or a retire between the reads), and the next tick re-reads
    /// the cascade. Every other refusal blocks.
    ///
    /// MOD-43 M1 (P8): `picked` writes nothing, as [`Self::refuse_rung_four`].
    async fn refuse_target(
        &self,
        item: &Item,
        refusal: htui_core::model::TargetRefusal,
        level: htui_core::model::TargetSource,
        picked: bool,
    ) -> Result<EngineError, EngineError> {
        if !picked && !matches!(refusal, htui_core::model::TargetRefusal::Retired { .. }) {
            self.block_if_idle(
                item.id,
                crate::command::target_refusal_note(&refusal, level),
            )
            .await?;
        }
        Ok(EngineError::TargetRefused {
            item: item.id,
            refusal,
            level,
        })
    }

    /// §6.2's `approve` / `reject with note` / `accept artifact`.
    async fn answer_gate(
        &self,
        run: RunId,
        step: StepId,
        answer: GateAnswer,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let step = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&step)?;
        let phase = Self::phase_at(run.id, &snapshot, step.position)?;
        let item = Self::item_of(&run)?;

        let has_output = self.output_of(item, &phase, step.id).await?.is_some();
        crate::command::answer_gate_enabled(&step, &phase, has_output, &answer)?;
        // MOD-139 M3 Confirm 3 (P-1, P-2): an approve or a skip would land an integrate parked on
        // a part its capture does not hold; the park's reason is the item note (boxed read).
        if step.role == StepRole::Integrate
            && matches!(answer, GateAnswer::Approved | GateAnswer::Skipped)
        {
            let notes = Box::pin(self.parts.store.notes(item)).await?;
            crate::command::unmerged_park(&step, gate::parked_unmerged(&notes, &step))?;
            // T3 repair 2: a settle that outranks the post-check (`missing_output`, a deadline, a
            // cap, a crashed session) parks without naming the part, so the post-check re-runs
            // over the step's recorded capture (a read; boxed, the stack rule).
            Box::pin(self.unmerged_answer(&run, &snapshot, &phase, &step)).await?;
        }
        self.answer_guarded(&run, &snapshot, &step, &phase, answer)
            .await
            .map(|rest| CommandOutcome::Answered { rest })
    }

    /// [`Self::answer_gate`] past its guard, over the rows the guard read: the lease, the answer,
    /// the unpark and the leased walk.
    async fn answer_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        answer: GateAnswer,
    ) -> Result<Rest, EngineError> {
        // MOD-138 M2 D8: the pre-answer read. A reject declines only the `asks_you` stop of an
        // `ok` settle, whose stop note names this step; a failed settle parked at the node's own
        // gate is rejected as ever. Read before the lease, so a store error leaves none behind.
        // Boxed (the engine's stack rule).
        let declines = match &answer {
            GateAnswer::Rejected { .. } if declines_on_reject(snapshot, &phase.name) => {
                let item = Self::item_of(run)?;
                let notes = Box::pin(self.parts.store.notes(item)).await?;
                gate::stopped_to_ask(&notes, step)
            }
            _ => false,
        };

        // Plan D108: after the pure guard and before the first write, so a live lease elsewhere
        // refuses with the gate still unanswered (blueprint F-N).
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        let (outcome, note, to) = match &answer {
            GateAnswer::Approved => (GateOutcome::Approved, None, StepStatus::Done),
            GateAnswer::Skipped => (GateOutcome::Skipped, None, StepStatus::Done),
            // MOD-138 M2 D8 (plan Q-B), blueprint A3: a human's reject of a node's `asks_you`
            // stop declines its edges: `skipped`, `done`, the note kept, and the work lands
            // below as for any done step. A `changes_requested` edge still wins (the loop).
            GateAnswer::Rejected { note } if declines => {
                (GateOutcome::Skipped, Some(note.clone()), StepStatus::Done)
            }
            GateAnswer::Rejected { note } => (
                GateOutcome::Rejected,
                Some(note.clone()),
                StepStatus::Failed,
            ),
        };
        self.leased_window(run.id, async {
            // Plan D133: `Ok(false)` is another command's answer landing between the guard and
            // this write. Unparking now would walk on whatever gate the run is parked at by then.
            if !self
                .parts
                .store
                .answer_gate(step.id, outcome, note.clone(), now)
                .await?
            {
                return Err(stale_step(
                    run.id,
                    step.id,
                    StepStatus::AwaitingApproval,
                    to,
                ));
            }

            // Both answers unpark the run first. For a rejection that is blueprint A-5's order
            // and it is not cosmetic: the escalation's `move_run(Running -> AwaitingApproval)`
            // (gate.rs `escalate`) needs the run `running`, so the unpark comes first.
            self.unpark(run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: on a `worker` box the TUI hands the tail back. The adopter finishes an
        // approval by the frontier reconcile (plan D97) and a rejection by D131's `settle_failed`.
        if self.parts.tails == Tails::HandBack {
            return self.hand_back(run.id).await;
        }

        // Blueprint F-M: everything after the unpark writes to a `running` run, so all of it —
        // the review loop or the reconcile, not only `run_to_rest` — runs under the heartbeat.
        let tail = async {
            // MOD-138 M3 A10 (F12): another answered step a crash left unmerged (its command
            // died between `answer_gate` and the unpark) lands first, each boxed (D10), before
            // either tail: a looping rejection walks on too, and the join it creates would
            // otherwise count as proof that member landed (A8). The first refusal parks the run
            // again, the answer's own tail left to the next resume. A linear run has no member.
            if let Some(rest) = Box::pin(self.land_other_frontiers(run, snapshot, step.id)).await? {
                return Ok(rest);
            }
            // The mapped outcome, not the human's verb: a declined `asks_you` reject is `done`.
            if outcome == GateOutcome::Rejected {
                return self.after_rejection(run, snapshot, step, phase, now).await;
            }
            // `answer_gate` moved the step `awaiting_approval -> done`
            // (`store/traits.rs:788-791`), so this is the human's half of plan D25's "after a step
            // reaches `done`". A refusal parks the run again, with the reason on the item.
            let step = self.step(run.id, step.id).await?;
            match self.reconcile_done_step(run, &step, &[]).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        self.walk_leased(run.id, until, tail).await
    }

    /// MOD-138 M3 A10 (blueprint §4.3): every [`recover::frontiers`] member of `run` but
    /// `answered`, in topological order, reconciled before the answer's tail runs: before the
    /// answered step lands, or before a rejection's end or loop (T4 repair 1). `Some(rest)` is
    /// the first refusal's park; the members after it wait for the next answer or recovery.
    async fn land_other_frontiers(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        answered: StepId,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        for winner in recover::frontiers(snapshot, &steps) {
            if winner == answered {
                continue;
            }
            let Some(done) = steps.iter().find(|step| step.id == winner) else {
                continue;
            };
            let siblings = Self::siblings(&group_at(&steps, done.position, done.attempt), winner);
            if let Some(rest) = Box::pin(self.reconcile_done_step(run, done, &siblings)).await? {
                return Ok(Some(rest));
            }
        }
        Ok(None)
    }

    /// What a human's rejection means: the review loop when the phase can loop, the end of the run
    /// when it cannot (ANA-2 `:577-578`, blueprint A-8).
    ///
    /// MOD-138 M3 (blueprint §3.6 step 4, T3 repair 2): a drain can leave the run parked on two
    /// steps, and the answer to one is not a walk, so `settle_walk` never sees a rejection that
    /// ends the run here (`finish_run(failed)`, or a loop with no target). This tail owes its
    /// cut writes instead: every row still waiting is cancelled with a note naming the rejected
    /// node. A linear run has no such row and writes nothing.
    async fn after_rejection(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        now: DateTime<Utc>,
    ) -> Result<Rest, EngineError> {
        match self.rejection(run, snapshot, step, phase, now).await? {
            Some(rest) => {
                if rest.run.is_terminal() {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(step.position))).await?;
                }
                Ok(rest)
            }
            None => self.run_to_rest(run.id).await,
        }
    }

    /// [`Self::after_rejection`] up to the walk: `None` is the loop's `Resumed`, and the caller
    /// walks on. Plan D131 reaches it for a rejection a crash left unfinished, with the step
    /// already `failed`.
    ///
    /// MOD-138 M2 D7, blueprint A3: the node's edges decide, never its name. A
    /// `changes_requested` edge loops over it (the review loop); else a `fails` edge loops over
    /// it; else the run ends `rejected: <phase>` (ANA-2 `:577-578`, blueprint A-8). A human's
    /// reject reaches here from an `asks_you` node only when it also reads its verdict or when
    /// the park is a failed settle's at the node's own gate; the reject of any other `asks_you`
    /// stop declines its edges instead (D8, `answer_guarded`).
    async fn rejection(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        now: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let edge = {
            let graph = crate::walk::Graph::of(snapshot);
            graph
                .loop_edge(&phase.name, EdgeKind::ChangesRequested)
                .or_else(|| graph.loop_edge(&phase.name, EdgeKind::Fails))
                .cloned()
        };
        let Some(edge) = edge else {
            self.end_run(
                run.id,
                RunStatus::Failed,
                Some(
                    &RunFailure::Rejected {
                        phase: phase.name.clone(),
                    }
                    .to_string(),
                ),
                now,
            )
            .await?;
            self.cleanup_walk(run.id).await?;
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(step.position),
                failure: Some(RunFailure::Rejected {
                    phase: phase.name.clone(),
                }),
            }));
        };
        Box::pin(self.loop_over(run.id, snapshot, step, &edge)).await
    }

    /// MOD-138 M2 D7: one turn of `gate::edge_loop` over `edge` out of `step`, under a re-read
    /// run, mapped as `gate::apply`'s landing maps it: `Resumed` is `None` and the caller walks on;
    /// `Escalated` rests parked with `gate::loop_failure`; `NoTarget` rests `failed`, and since the
    /// loop wrote that `finish_run` itself (`gate::edge_loop`'s `NoTarget` sites) the engine still
    /// owes its cleanup (plan D36).
    async fn loop_over(
        &self,
        run: RunId,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        edge: &SnapshotEdge,
    ) -> Result<Option<Rest>, EngineError> {
        let run = self.run(run).await?;
        let ctx = self.gate_context(&run, snapshot);
        match gate::edge_loop(&ctx, step, edge).await? {
            LoopOutcome::Resumed { .. } => Ok(None),
            LoopOutcome::Escalated { attempts, .. } => Ok(Some(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(step.position),
                failure: Some(gate::loop_failure(edge, attempts)),
            })),
            LoopOutcome::NoTarget => {
                self.cleanup_walk(run.id).await?;
                Ok(Some(Rest {
                    run: RunStatus::Failed,
                    position: Some(step.position),
                    failure: Some(RunFailure::NoLoopTarget),
                }))
            }
        }
    }

    /// MOD-138 M2 D6 (plan Q-A), blueprint §2.2: the walk's `Decide` cursor. `winner` is `done`
    /// and its node's `if` edges are undecided, so every one is evaluated now, once, and the
    /// answer written to `run_step.branch` as `{"<to>": bool}` under the walk's lease. Every
    /// later reader, a restarted process or an offline view, reads the row and never decides
    /// again; `record_branch`'s `Ok(false)` (a replay, or the step moved) writes nothing and the
    /// walk re-derives from the rows either way.
    ///
    /// The facts (D3): the winner's changed paths over its recorded ranges (the ranges `diff`
    /// reads), by scope name, with the primary repo's name for a bare glob (blueprint F12); its
    /// `verify_outcome`; the item's `key_prefix` and `required_tags`. The isolator is asked only
    /// when some predicate needs paths (F13). A decision is never guessed: an isolator error
    /// writes no `branch` and parks the run (`park_on_resume`: the note ``branch undecided:
    /// `<node>`: changed paths unavailable: <err>``, run `running -> awaiting_approval`, the item
    /// unwritten). `Decide` is a resumable park, so `Unblock` resumes the run and this runs again.
    ///
    /// A predicate outside the closed set, or an `if` edge with none, is a snapshot no resolve
    /// wrote (W4 refuses both at save and at resolve), so it is [`EngineError::Snapshot`].
    async fn decide(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        winner: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let phase = Self::phase_at(run.id, snapshot, winner.position)?;
        let mut edges = Vec::new();
        for edge in crate::walk::Graph::of(snapshot).if_edges(&phase.name) {
            let refused = |reason: String| EngineError::Snapshot {
                run: run.id,
                reason: format!(
                    "the `if` edge from `{}` to `{}` has no predicate of the closed set: {reason}",
                    edge.from, edge.to
                ),
            };
            let predicate = edge
                .predicate
                .as_ref()
                .ok_or_else(|| refused("it has none".to_owned()))?;
            let predicate =
                IfPredicate::parse(&predicate.0).map_err(|err| refused(err.to_string()))?;
            edges.push((edge.to.clone(), predicate));
        }
        let item = self.item(Self::item_of(run)?).await?;
        let mut facts = BranchFacts {
            verify: winner.verify_outcome,
            item_prefix: item.key_prefix.clone(),
            item_tags: item.required_tags.clone(),
            ..BranchFacts::default()
        };
        if edges.iter().any(|(_, predicate)| predicate.needs_paths()) {
            let repos = self.parts.store.repos(run.project_id).await?;
            let trees = self.parts.store.step_trees(winner.id).await?;
            let commits = self.parts.store.step_commits(winner.id).await?;
            let changed = match self
                .place_of(run)
                .await?
                .trees
                .changed_paths(&trees, &commits)
                .await
            {
                Ok(changed) => changed,
                Err(err) => {
                    let body = format!(
                        "branch undecided: `{}`: changed paths unavailable: {err}",
                        phase.name
                    );
                    return Box::pin(self.park_on_resume(run.clone(), item.id, body))
                        .await
                        .map(Some);
                }
            };
            // By scope name, as `Self::changed_paths` maps them: a path in a repo outside the
            // run's scope is dropped.
            let scoped = |id: &RepoId| {
                repos
                    .iter()
                    .find(|repo| repo.id == *id && run.repo_scope.contains(id))
            };
            facts.paths = changed
                .paths
                .into_iter()
                .filter_map(|(id, path)| scoped(&id).map(|repo| (repo.name.clone(), path)))
                .collect();
            facts.truncated = changed.truncated;
            facts.primary = run
                .repo_scope
                .iter()
                .filter_map(scoped)
                .find(|repo| repo.is_primary)
                .map(|repo| repo.name.clone());
        }
        let branch: serde_json::Map<String, Value> = edges
            .iter()
            .map(|(to, predicate)| (to.clone(), Value::Bool(predicate.evaluate(&facts))))
            .collect();
        self.parts
            .store
            .record_branch(
                StepFence::Lease(self.parts.owner),
                winner.id,
                &Value::Object(branch),
            )
            .await?;
        Ok(None)
    }

    /// MOD-138 M2 D7, blueprint §2.4: the walk's `Loop` cursor. `source` is `done` + `approved`
    /// and its back `asks_you` edge to `to` has budget, so one turn of `gate::edge_loop` runs
    /// over it ([`Self::loop_over`]): budget only (blueprint A5), then the region retired target
    /// first and source last (A6), so a crash part-way through replays the retirement. An edge
    /// the snapshot does not carry is a snapshot no walk wrote: [`EngineError::Snapshot`].
    async fn loop_back(
        &self,
        run: RunId,
        snapshot: &GraphSnapshot,
        source: &RunStep,
        to: &str,
    ) -> Result<Option<Rest>, EngineError> {
        let phase = Self::phase_at(run, snapshot, source.position)?;
        let edge = crate::walk::Graph::of(snapshot)
            .back_asks_you(&phase.name)
            .find(|edge| edge.to == to)
            .cloned();
        let Some(edge) = edge else {
            return Err(EngineError::Snapshot {
                run,
                reason: format!(
                    "cursor `loop` names no back `asks_you` edge from `{}` to `{to}`",
                    phase.name
                ),
            });
        };
        Box::pin(self.loop_over(run, snapshot, source, &edge)).await
    }

    /// §6.2's `retry`: supersede the answered step (or leave the failed one) and admit the next
    /// attempt.
    async fn retry_step(&self, run: RunId, step: StepId) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = self.item(Self::item_of(&run)?).await?;
        let steps = self.parts.store.run_steps(run.id).await?;
        // Blueprint D184: the whole order — the run's status (a terminal run would gain an orphan
        // `pending` step, `docs/ANA-2.md:614`), the blocked item (F-J, R-4), the fan-out route
        // (plan D65) and `retry_enabled` — is `command::retry_admitted`, which the Runs tab's
        // greying read calls over the same rows.
        crate::command::retry_admitted(&run, item.status, &steps, &row, &phase)?;
        // Plan D65, blueprint F-D: any member of a fanned-out slot retries the whole group: every
        // member of the slot is retired (candidates and judge, plan D66's `retire_slot`), the run
        // unparks, and stage 1 admits the whole group at `attempt + 1`.
        if phase.fan_out > 1 {
            return self
                .retry_group_guarded(&run, &snapshot, &row, &phase, &steps)
                .await;
        }
        self.retry_guarded(&run, &snapshot, &row, &phase).await
    }

    /// [`Self::retry_step`] past its guards, over the rows they read: the lease, the answer, the
    /// unpark and the leased walk.
    async fn retry_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        row: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<CommandOutcome, EngineError> {
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        self.leased_window(run.id, async {
            match row.status {
                // `retried -> superseded` is `answer_gate`'s own arm (`store/traits.rs:786-791`).
                StepStatus::AwaitingApproval => {
                    // Plan D133: the step was answered between the guard and this write.
                    if !self
                        .parts
                        .store
                        .answer_gate(row.id, GateOutcome::Retried, None, now)
                        .await?
                    {
                        return Err(stale_step(
                            run.id,
                            row.id,
                            StepStatus::AwaitingApproval,
                            StepStatus::Superseded,
                        ));
                    }
                }
                // A `failed` step is left alone: `failed` reaches only `awaiting_approval` and
                // `cancelled` (`model/run.rs:126`), so superseding it is a `Constraint` (plan D5).
                StepStatus::Failed => {}
                _ => {
                    return Err(EngineError::NotGated {
                        step: row.id,
                        status: row.status,
                        expected: "awaiting_approval | failed",
                    });
                }
            }
            // Plan D133: for a `failed` step nothing above wrote, so the unpark is the first
            // compare-and-set, and a parked run that is no longer parked was moved by another
            // command.
            if !self.unpark(run, now).await? && run.status == RunStatus::AwaitingApproval {
                return Err(stale_run(
                    run.id,
                    RunStatus::AwaitingApproval,
                    RunStatus::Running,
                ));
            }
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: the hand-back admits the next attempt in a window of its own, so the
        // adopter walks a `pending` row rather than reading D131's unfinished failure or
        // reconciling the previous winner again. Blueprint F-34: that window runs without the
        // heartbeat; `admit` is bounded (stage-1 reads and `create_step`s), and any error of it
        // gives the lease back (plan D149).
        if self.parts.tails == Tails::HandBack {
            let admitted = self
                .leased_window(run.id, async {
                    let run = self.run(run.id).await?;
                    let steps = self.parts.store.run_steps(run.id).await?;
                    let attempt = next_attempt(&steps, row.position);
                    self.admit(&run, snapshot, phase, attempt).await
                })
                .await?;
            let handed = self.hand_back(run.id).await?;
            return Ok(CommandOutcome::Retried {
                step: row.id,
                rest: admitted.unwrap_or(handed),
            });
        }

        // Admitted rather than created outright, so the next attempt passes through the capability
        // interlock like any other — a phase whose only candidate lost its inline-approval
        // capability since the last attempt must not be retried onto it.
        let tail = async {
            let run = self.run(run.id).await?;
            let steps = self.parts.store.run_steps(run.id).await?;
            let attempt = next_attempt(&steps, row.position);
            match self.admit(&run, snapshot, phase, attempt).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Retried { step: row.id, rest })
    }

    /// [`Self::retry_step`]'s group route past its guards, over the `steps` they read: the lease, the slot's
    /// retirement, the unpark and the leased walk.
    async fn retry_group_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        row: &RunStep,
        phase: &SnapshotPhase,
        steps: &[RunStep],
    ) -> Result<CommandOutcome, EngineError> {
        let attempt = row.attempt;
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        self.leased_window(run.id, async {
            // Plan D133: a member moved between the guard and its retirement stops the retry,
            // and the lease is given back (plan D149, as for every error of the window).
            gate::retire_slot(&self.gate_context(run, snapshot), steps, row.position, now).await?;
            self.unpark(run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: as `retry_guarded`'s hand-back, the whole next group admitted.
        if self.parts.tails == Tails::HandBack {
            let admitted = self
                .leased_window(run.id, async {
                    let run = self.run(run.id).await?;
                    self.admit(&run, snapshot, phase, attempt + 1).await
                })
                .await?;
            let handed = self.hand_back(run.id).await?;
            return Ok(CommandOutcome::Retried {
                step: row.id,
                rest: admitted.unwrap_or(handed),
            });
        }

        let tail = async {
            let run = self.run(run.id).await?;
            match self.admit(&run, snapshot, phase, attempt + 1).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Retried { step: row.id, rest })
    }

    /// §6.2's `select` (plan D65, criterion 10): a human's pick of a parked slot's winner.
    ///
    /// `select_fanout` settles the slot in one transaction — the winner `selected`, the losers
    /// superseded, a live judge `done` — and leaves a judge that already failed alone, with its
    /// reason (`store/traits.rs:808-813`). The reason is also an `item_note` (plan D77): with no
    /// judge, or a failed one, `select_fanout` has nowhere to write it. Then the run unparks, the
    /// winner is reconciled with its siblings, and the walk goes on.
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let phase = Self::phase_at(run.id, &snapshot, position)?;
        let steps = self.parts.store.run_steps(run.id).await?;
        let slot = group_at(&steps, position, attempt);
        crate::command::select_enabled(&run, &slot, winner, position, attempt)?;
        let siblings = Self::siblings(&slot, winner);
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        let index = slot
            .iter()
            .find(|step| step.id == winner)
            .map_or(0, |step| step.fanout_index);
        self.leased_window(run.id, async {
            self.parts
                .store
                .select_fanout(
                    run.id,
                    position,
                    attempt,
                    winner,
                    Some(HUMAN_PICK_REASON.to_owned()),
                )
                .await?;
            self.note_selection(
                &run,
                winner,
                format!(
                    "fan-out `{}` attempt {attempt}: candidate {index} {HUMAN_PICK_REASON}",
                    phase.name
                ),
                now,
            )
            .await?;
            self.unpark(&run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: the adopter's frontier reconcile merges the same siblings
        // (`group_at(&steps, position, attempt)` minus the winner).
        if self.parts.tails == Tails::HandBack {
            return Ok(CommandOutcome::Selected {
                rest: self.hand_back(run.id).await?,
            });
        }

        let tail = async {
            let run = self.run(run.id).await?;
            let winner = self.step(run.id, winner).await?;
            match self.reconcile_done_step(&run, &winner, &siblings).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Selected { rest })
    }

    /// Plan D77: the reason a winner was chosen, as an `item_note` naming the winner.
    async fn note_selection(
        &self,
        run: &Run,
        winner: StepId,
        body: String,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        match run.item_id {
            Some(item) => self.note(item, body, Some(winner), now).await,
            None => Ok(()),
        }
    }

    /// The slot's candidates other than `winner`, for the isolator's reconcile (plan D54(d)).
    fn siblings(slot: &[&RunStep], winner: StepId) -> Vec<StepId> {
        slot.iter()
            .map(|step| step.id)
            .filter(|id| *id != winner)
            .collect()
    }

    /// §4.8's `promote to chat` (MOD-4 plan D163, blueprint D191, D192).
    ///
    /// The guard ([`crate::command::promote_enabled`]) over the rows read, the lease, then in its
    /// window: a `running` step (reached only after the worker preempted its walk) moves to
    /// `awaiting_approval`, `promote_step` stamps `promoted_at` and parks the run in one
    /// transaction (MOD-144: no item write), and a note says so. The lease is given back — a parked
    /// run holds none (plan D87) — and the answer says how the chat opens ([`Self::opening`]). No
    /// `run(kind = 'chat')` row is written, and the step's `prompt_digest` and `trim_record` are
    /// never touched.
    async fn promote(
        &self,
        run: RunId,
        step: StepId,
        chat_open: bool,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = self.item(Self::item_of(&run)?).await?;
        // MOD-139 M3 Confirm 3 (P-3) and ruling R-1: no integrate row is promoted, since an
        // accepted promotion would land it before its post-check; a park on
        // `integrate_incomplete` says so in its own words (boxed read). Before `promote_enabled`,
        // which refuses every integrate row in the words the worker's views show (T3 repair 2).
        if row.role == StepRole::Integrate {
            let notes = Box::pin(self.parts.store.notes(item.id)).await?;
            crate::command::integrate_promotion(&row, gate::parked_unmerged(&notes, &row))?;
        }
        let steps = self.parts.store.run_steps(run.id).await?;
        crate::command::promote_enabled(&run, item.status, &steps, &row, &phase, chat_open)?;

        // Plan D108's order: after the pure guard and before the first write.
        self.take_lease(run.id).await?;
        let now = self.now();
        self.leased_window(run.id, async {
            if row.status == StepStatus::Running {
                self.move_step(
                    run.id,
                    row.id,
                    StepStatus::Running,
                    StepStatus::AwaitingApproval,
                    now,
                )
                .await?;
            }
            self.parts.store.promote_step(row.id, now).await?;
            self.note(
                item.id,
                format!(
                    "step {} (`{}` attempt {}) promoted to chat",
                    row.id, phase.name, row.attempt
                ),
                Some(row.id),
                now,
            )
            .await
        })
        .await?;
        // A parked run holds no lease (plan D87).
        self.release_lease(run.id).await;

        let rest = self.resting(&self.run(run.id).await?).await?;
        // The promotion is written by now: an opening that cannot be built is raised with the
        // step promoted, and the chat is simply not opened (the worker reports the sentence).
        let opening = self.opening(&run, &snapshot, &row, &phase, item.id).await?;
        Ok(CommandOutcome::Promoted {
            step: row.id,
            rest,
            opening: Box::new(opening),
        })
    }

    /// How a promoted step's chat opens (MOD-4 plan D163, blueprint D192, D193).
    ///
    /// The step's agent row decides with [`promote::opening_kind`]: its own session is resumed on
    /// either transport when the agent's caps say `resume` and the log has a `session_started`
    /// banner (MOD-37 M5); otherwise a fresh session opens with the `handoff` role's prompt, built
    /// from the phase's own spec ([`Self::phase_spec`]) with the step's summary, its diff so far
    /// and why it stopped. The handoff is built in both cases ([`Self::handoff_opening`]): a
    /// `Resume` carries it as the fallback a failed resume opens with, on a best-effort basis
    /// (MOD-37 review M-1): a handoff that cannot be built is logged and the resume goes ahead
    /// with no fallback, as it did before M5. A `Handoff` opening refuses. `cwd` is the step's
    /// primary tree, else its first; every other tree is an extra directory (ANA-2
    /// `:1208-1213`). Nothing here writes.
    async fn opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
    ) -> Result<Opening, EngineError> {
        let candidate = Self::candidate_of(step, phase)?;
        let agent = self
            .parts
            .graphs
            .agent(candidate.agent_id)
            .await?
            .ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: format!(
                    "step {} names agent {}, which has no row",
                    step.id, candidate.agent_id
                ),
            })?;
        let events = self
            .parts
            .store
            .step_events(step.id)
            .await?
            .unwrap_or_default();
        let trees = self.parts.store.step_trees(step.id).await?;
        let repos = self.parts.store.repos(run.project_id).await?;
        // MOD-145 P15: a repo-less step chats in the session folder its walk recorded.
        let (cwd, extra_dirs) = chat_dirs(&trees, &repos)
            .or_else(|| {
                step.isolation_path
                    .as_ref()
                    .map(|path| (PathBuf::from(path), Vec::new()))
            })
            .ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: "the step has no tree to chat in".to_owned(),
            })?;

        let caps = htui_agent::registry::caps_for(&agent);
        // MOD-37 M5: the handoff is built for both openings. A `Resume` carries it as the fallback
        // the worker opens with when the resume fails. Boxed: this future sits in every dispatch
        // future (`every_case_name_dispatches`, H-9).
        let handoff = Box::pin(self.handoff_opening(
            run, snapshot, step, phase, item, &events, &trees, &repos, None,
        ))
        .await;
        let path = match promote::opening_kind(caps, &events) {
            // Review M-1: best effort. Whatever refused the handoff (a template, the assembler, a
            // store read) did not block a resume before M5, and does not now.
            OpeningKind::Resume(session_ref) => OpeningPath::Resume {
                session_ref,
                text: promote::RESUME_OPENING.to_owned(),
                fallback: handoff
                    .inspect_err(|err| {
                        tracing::warn!(
                            step = %step.id,
                            %err,
                            "the resume opens with no handoff fallback"
                        );
                    })
                    .ok()
                    .map(|(text, digest)| HandoffText { text, digest }),
            },
            OpeningKind::Handoff => {
                let (text, digest) = handoff?;
                OpeningPath::Handoff { text, digest }
            }
        };
        Ok(Opening {
            agent_id: agent.id,
            agent_name: agent.name,
            model: step.model.clone(),
            phase: step.phase_name.clone(),
            cwd,
            extra_dirs,
            path,
        })
    }

    /// §4.6(c)'s handoff text and digest for a promoted `step` (MOD-4 D193): what a `Handoff`
    /// opening sends, and what a `Resume` opening falls back to (MOD-37 M5). Nothing here writes.
    ///
    /// MOD-125 M3 D7: a resumed stopped step's fallback is this text too, with `reason`
    /// ([`promote::STOP_REASON`]); `None` reads the run's failure, else the gate's note.
    #[expect(
        clippy::too_many_arguments,
        reason = "the step's run, snapshot, row and phase, its item, and the three reads `opening` \
                  already made; re-reading them here would double the promotion's store round \
                  trips; and the stop's reason (MOD-125 M3 D7)"
    )]
    async fn handoff_opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &[RunStepTree],
        repos: &[Repo],
        reason: Option<String>,
    ) -> Result<(String, String), EngineError> {
        let spec = match self
            // MOD-139 M2 D13: a handoff opens a chat, no session beside a live sibling.
            .phase_spec(run, snapshot, step, phase, item, false, false)
            .await?
        {
            Ok(spec) => spec,
            // Not reachable with `strict = false`: a missing input is a note there.
            Err(StageThree::MissingInput(kind)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt found no `{kind}` document"),
                });
            }
            // Not reachable with `strict = false` either: a handoff opens without a
            // persona it cannot find (MOD-26 OQ-5), and `phase_spec` never assembles.
            // Each carries its own sentence, never a `Debug` rendering (review N2).
            Err(StageThree::Refused(err)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt was refused: {err}"),
                });
            }
            Err(StageThree::NoPersona(refusal)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt was refused: {refusal}"),
                });
            }
        };
        let template = self
            .parts
            .graphs
            .prompt_template(run.project_id, HANDOFF_TEMPLATE, None)
            .await?
            .ok_or_else(|| ResolveError::NoTemplate {
                phase: phase.name.clone(),
                name: HANDOFF_TEMPLATE.to_owned(),
                project: run.project_id,
            })?;
        let roots: Vec<RepoRoot> = trees
            .iter()
            .map(|tree| RepoRoot {
                repo: repos
                    .iter()
                    .find(|repo| repo.id == tree.repo_id)
                    .map_or_else(|| tree.repo_id.to_string(), |repo| repo.name.clone()),
                root: PathBuf::from(&tree.path),
                source: RootSource::RunStepTree,
            })
            .collect();
        let commits = self.parts.store.step_commits(step.id).await?;
        // The diff is advisory (plan D55): a failed one opens the chat without it.
        let diff_so_far = match self.place_of(run).await?.trees.diff(trees, &commits).await {
            Ok(diff) => diff,
            Err(err) => {
                tracing::warn!(step = %step.id, %err, "the handoff opens without a diff");
                None
            }
        };
        // MOD-125 M3 D7: a resumed stopped step names its own reason (`run.failure` is NULL
        // while the run is stopped); a promotion reads the run's failure or the gate's note.
        let failure_reason = reason.unwrap_or_else(|| {
            run.failure
                .clone()
                .or_else(|| step.gate_note.clone())
                .unwrap_or_else(|| PROMOTED_AT_A_GATE.to_owned())
        });
        let spec =
            promote::handoff_spec(spec, &template, events, &roots, diff_so_far, failure_reason);
        let assembled = assemble(&spec, self.parts.scrubber)?;
        Ok((assembled.text, assembled.digest))
    }

    /// §4.8's `accept artifact` (MOD-4 plan D166, blueprint D194, `docs/ANA-2.md:1223-1233`).
    ///
    /// The guard ([`crate::command::accept_enabled`]), the lease, then the promoted step's stage
    /// 5 in the lease's window, under the heartbeat ([`Self::heartbeaten`], plan D86): the verify,
    /// as after a session that ended `EndTurn`; the capture and its commits; the settle columns.
    /// MOD-4 plan D211 (review H2): the verify's deadline is a fresh copy of the phase's, measured
    /// from the accept — a promoted step's `started_at` is its agent attempt's, often hours before
    /// the human accepts, and measured from it the verify would be `unavailable` without running.
    /// A `fail` verify refuses with [`EngineError::AcceptVerifyFailed`] — the outcome is recorded,
    /// a note says so, and the step stays promoted and parked. An `unavailable` one is not refused
    /// (plan D30: it never fails a step, and some of its causes are permanent); it is recorded and
    /// a note `accept: verify unavailable: <reason>` says the merge goes in unverified (D211).
    /// MOD-10 (blueprint A-11, amended A-1, `842a4ef0`): the walk's secrets are resolved after
    /// the guard and before the lease, unconditionally and on purpose. It is the accept's only
    /// way to re-mask the verify's output with them, and a refusal ([`EngineError::Secrets`],
    /// nothing written) refuses the accept while the promoted step can still be accepted again,
    /// instead of letting the walk the accept continues `fail_hard` at its next live step.
    /// Otherwise the `AnswerGate(Approved)` tail: the step `done` with `approved`, the unpark,
    /// the merge, and the walk from `position + 1`. On a node with an `asks_you` edge the tail is
    /// `AnswerGate(Skipped)`'s instead (MOD-138 M2 blueprint A2): the accept declines the edges.
    async fn accept_artifact(
        &self,
        run: RunId,
        step: StepId,
        chat_live: bool,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = Self::item_of(&run)?;
        let has_output = self.output_of(item, &phase, row.id).await?.is_some();
        let steps = self.parts.store.run_steps(run.id).await?;
        crate::command::accept_enabled(&steps, &row, &phase, has_output, chat_live)?;
        // MOD-10 (blueprint A-11, amended A-1): deliberate, whatever the phase. The verify below
        // re-masks its output with this walk's scrubber, which masks resolved values only once
        // they are resolved (a provider-less project reads nothing). And a refusal here refuses
        // the accept before the lease and the first write, so the step stays promoted and
        // parked and the human can accept again once the project's secrets resolve; resolving
        // later would let the walk the accept continues fail the run at its next live step.
        // Boxed (blueprint H-1).
        Box::pin(self.secrets_ready(&run))
            .await?
            .map_err(EngineError::Secrets)?;
        // MOD-117 M3 D9: the walk the accept continues needs the run's components; a refusal
        // here writes nothing, so the accept can be tried again.
        // R-D2: a passing failure (`Unavailable`) is this same refusal: retryable by design.
        if let Err(why) = Box::pin(self.components_ready(&run)).await? {
            return Err(EngineError::Components {
                run: run.id,
                reason: why.reason().to_owned(),
            });
        }

        // Plan D108's order: after the pure guard and before the first write.
        let until = self.take_lease(run.id).await?;
        let now = self.now();
        // Plan D86: the verify is unbounded when the phase has no deadline, so the window runs
        // under the heartbeat. A lease lost mid-verify drops the window before its capture and
        // settle writes, and the caller reads `LeaseLost`; any other `Err` of the window gives the
        // lease back (plan D149).
        let window = self.leased_window(run.id, async {
            let trees = self.parts.store.step_trees(row.id).await?;
            let repos = self.parts.store.repos(run.project_id).await?;
            let cwd = chat_dirs(&trees, &repos)
                .map(|(cwd, _)| cwd)
                .unwrap_or_default();
            // The chat's session ended as a session does: `EndTurn`. A verify runs only after a
            // `Done` (blueprint A-3), and this one's is the human's. MOD-4 plan D211: its deadline
            // is measured from the accept, not from the step's own start (review H2).
            let verify = self
                .verify(VerifyStage {
                    run: &run,
                    step: &row,
                    phase: &phase,
                    trees: &trees,
                    started_at: now,
                    session_cwd: &cwd,
                    result: &Ok(DoneEvent {
                        stop_reason: StopReason::EndTurn,
                    }),
                    // A human's chat runs under no timer (MOD-37 M4 D1 times walk sessions).
                    deadline_cut: false,
                })
                .await?;
            let after = self
                .place_of(&run)
                .await?
                .trees
                .capture(row.id, &trees)
                .await?;
            self.parts
                .store
                .record_commits(StepFence::Lease(self.parts.owner), row.id, &after)
                .await?;
            let verify_outcome = verify.as_ref().map(|report| report.outcome);
            let verify_exit_code = verify.as_ref().and_then(|report| report.exit_code);
            self.parts
                .store
                .finish_step(
                    StepFence::Lease(self.parts.owner),
                    row.id,
                    StepOutcome {
                        exit_code: None,
                        usage: None,
                        trim_record: None,
                        verify_outcome,
                        verify_exit_code,
                        finished_at: now,
                    },
                )
                .await?;
            // Blueprint D194: a failed verify is recorded and refused; the step stays promoted,
            // and the window gives the lease back.
            if verify_outcome == Some(VerifyOutcome::Fail) {
                let refusal = EngineError::AcceptVerifyFailed {
                    step: row.id,
                    exit_code: verify_exit_code,
                };
                self.note(
                    item,
                    format!("accept refused: {refusal}"),
                    Some(row.id),
                    now,
                )
                .await?;
                return Err(refusal);
            }
            // MOD-4 plan D211: `unavailable` is not refused, but a human reads that the merge
            // goes in unverified, and why. Only the reason: `ShellVerifier` writes it on the first
            // line and the command's captured tail after it, and that tail is already in
            // `command_run.output`.
            if let Some(report) = verify
                .as_ref()
                .filter(|report| report.outcome == VerifyOutcome::Unavailable)
            {
                let reason = report.output.lines().next().unwrap_or_default();
                self.note(
                    item,
                    format!("accept: verify unavailable: {reason}"),
                    Some(row.id),
                    now,
                )
                .await?;
            }
            Ok(())
        });
        self.heartbeaten(run.id, until, window).await??;

        // `AnswerGate(Approved)`'s tail: its lease take is a renewal of the one held here. Every
        // `Err` past that take already gave the lease back; one of the take itself (a store
        // error) did not, so the lease this command took is released here rather than left to
        // its TTL. The release is owner-guarded, so a second one, or one of a lease another
        // process holds, answers `Ok(false)`. A lost lease is never ours to give back (plan D128).
        // Blueprint A2 (plan Q-B over D8): on a node with an `asks_you` edge the accept declines
        // it, as a reject does: `skipped`, and the accepted work lands all the same.
        let answer = if gate::asks_you(&snapshot, &phase.name) {
            GateAnswer::Skipped
        } else {
            GateAnswer::Approved
        };
        match self
            .answer_guarded(&run, &snapshot, &row, &phase, answer)
            .await
        {
            Ok(rest) => Ok(CommandOutcome::Accepted { rest }),
            Err(err) => {
                if !matches!(err, EngineError::LeaseLost { .. }) {
                    self.release_lease(run.id).await;
                }
                Err(err)
            }
        }
    }

    /// §4.3 verdict 1's `unblock` (MOD-4 plan D161): one human action clears a held item.
    ///
    /// [`Self::unblock_case`] decides, then: [`UnblockCase::Reopen`] moves the item
    /// `blocked -> open`; [`UnblockCase::FollowRun`] moves it `blocked -> open` too, and its
    /// parked run's `awaiting_approval` is what reads *needs you*, so the run's gate verbs reach
    /// it (R-4, MOD-144); [`UnblockCase::Resume`]
    /// resumes the parked run through [`Self::resume`] under [`Tails::Walk`] (R-7), and on a
    /// worker box ([`Tails::HandBack`]) only unparks it through [`Self::hand_back_resume`] and
    /// hands it to the box's worker (MOD-41 plan D12); [`UnblockCase::RetryLanding`] puts the
    /// run's `refused` integration records back to `pending` ([`Self::retry_landing`], MOD-133 M2
    /// E6) and lands nothing itself: the caller, or the box's sweep, does. Each writes a note.
    async fn unblock(&self, item: ItemId) -> Result<CommandOutcome, EngineError> {
        let case = self.unblock_case(item).await?;
        let now = self.now();
        let rest = match case {
            UnblockCase::Reopen => {
                if !self
                    .parts
                    .store
                    .transition(item, Status::Blocked, Status::Open)
                    .await?
                {
                    // Another writer moved the item after it was read, so it is no longer
                    // blocked: the refusal names where it is now, its latest graph run included.
                    let row = self.item(item).await?;
                    let runs = self.parts.store.runs(item).await?;
                    let latest = htui_core::model::latest_graph_run(&runs).map(|run| run.status);
                    return Err(EngineError::NotBlocked {
                        item,
                        state: htui_core::model::ItemState::of(row.status, latest),
                        why: crate::command::nothing_is_blocked(),
                    });
                }
                self.note(item, "unblocked: back to `open`".to_owned(), None, now)
                    .await?;
                None
            }
            UnblockCase::FollowRun(run) => {
                // MOD-144: the item goes back to `open`, and its parked run's
                // `awaiting_approval` is what reads *needs you*.
                if !self
                    .parts
                    .store
                    .transition(item, Status::Blocked, Status::Open)
                    .await?
                {
                    return Err(EngineError::StaleWrite {
                        run,
                        row: format!("item {item}"),
                        from: Status::Blocked.to_string(),
                        to: Status::Open.to_string(),
                    });
                }
                self.note(
                    item,
                    format!("unblocked: follows run {run}, parked at `awaiting_approval`"),
                    None,
                    now,
                )
                .await?;
                None
            }
            UnblockCase::Resume(run) => {
                self.note(item, format!("unblocked: resuming run {run}"), None, now)
                    .await?;
                Some(match self.parts.tails {
                    Tails::Walk => match self.resume(run).await? {
                        Resume::Walked(rest)
                        | Resume::TopologyChanged { rest, .. }
                        | Resume::SnapshotTampered { rest, .. } => rest,
                    },
                    Tails::HandBack => self.hand_back_resume(run).await?,
                })
            }
            UnblockCase::RetryLanding(run) => {
                self.retry_landing(item, run).await?;
                None
            }
        };
        Ok(CommandOutcome::Unblocked { item, case, rest })
    }

    /// MOD-133 M2 E6: [`UnblockCase::RetryLanding`]'s write. Every `refused` record of `run` goes
    /// back to `pending` in one compare-and-set (`WorkerStore::retry_landing`), and the item is
    /// noted with how many. None moved is a stale press (another press or process retried them
    /// first): [`EngineError::NotBlocked`] with [`crate::command::nothing_is_refused`], and no
    /// note.
    ///
    /// Public for the worker's `Unblock` task (MOD-133 M2 R1): once [`Self::unblock_case`] named
    /// the case, it retries exactly that run, so no second derivation can turn the press into a
    /// case that needs the run lock.
    pub async fn retry_landing(&self, item: ItemId, run: RunId) -> Result<(), EngineError> {
        let now = self.now();
        let moved = self.parts.store.retry_landing(run).await?;
        if moved == 0 {
            let row = self.item(item).await?;
            let runs = self.parts.store.runs(item).await?;
            let latest = htui_core::model::latest_graph_run(&runs).map(|run| run.status);
            return Err(EngineError::NotBlocked {
                item,
                state: htui_core::model::ItemState::of(row.status, latest),
                why: crate::command::nothing_is_refused(),
            });
        }
        let id = run.to_string();
        let short = &id[id.len().saturating_sub(8)..];
        self.note(
            item,
            format!("unblocked: retrying the landing of {moved} repo(s) of run {short}"),
            None,
            now,
        )
        .await
    }

    /// `R-TUI-9`'s close-out (MOD-4 plan D167, blueprint D208, ANA-2 §4.10).
    ///
    /// The reads [`Self::close_out_preview`] counts over, the guard
    /// ([`crate::command::close_out_enabled`]), then one `summary` document built by
    /// [`closeout::summary`] and written by `WorkerStore::close_out_accepted` with the item's move
    /// to `closed` as `resolution`, in one transaction that also re-stamps each citation in
    /// `reconfirm` at the version the person saw (MOD-135 M2 D2). No run lease is involved: the
    /// store re-checks a live run, the item's status, `Resolution::closes_from`, the landed work
    /// and each accepted citation inside that transaction (its S8 guard order), so a run started
    /// since, a landing moved since or a requirement amended since
    /// (`reconfirm_saw_another_version`) is refused there with nothing written. The commit rows
    /// already exist, so none are passed.
    ///
    /// MOD-135 M3 D6: with `follow_ups` accepted on the checklist, the same write goes through
    /// `DraftStore::close_out_with_follow_ups` instead, which also mints each draft as proposed
    /// (a fresh item id each, by this engine's user, from its box), marks it accepted and links
    /// the new item `origin` to this one; the store decides the drafts first (unknown, decided,
    /// another item's, kind deleted) and writes nothing on a refusal. With none, the write is
    /// `close_out_accepted`'s, as before. `ClosedOut` names the summary either way. The guard admits an open or blocked item; `default_for`
    /// reads the latest graph run (MOD-144); `resolution` is the one the Runs pane's picker sent.
    ///
    /// MOD-150 M2 D7: `names`, the key the person typed (`slug:KEY` accepted), is resolved in the
    /// item's project after the guard, and its id handed to the store, which decides whether the
    /// resolution records a link and refuses everything else (R-ENT-9). A key no item holds is
    /// `Store(NotFound { entity: "item", id: <key> })`, with nothing written. A name on a
    /// resolution that records no link is the store's `close_out_names_no_link`, answered before
    /// the lookup (review L5) and after the close-out law's `resolution_not_closable` and then
    /// MOD-135 S4's landed-work refusal (`close_out_landed_refusal` over the latest graph run's
    /// records), as the store orders them: law, landed, then the name. So an unknown key does not
    /// turn either refusal into `NotFound`.
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<&str>,
        reconfirm: Vec<AcceptedReconfirm>,
        follow_ups: Vec<DraftId>,
    ) -> Result<CommandOutcome, EngineError> {
        let reads = self.close_out_reads(item).await?;
        let (_, finished) = crate::command::close_out_enabled(&reads.item, &reads.runs)?;
        if names.is_some() && !matches!(resolution, Resolution::Duplicate | Resolution::Superseded)
        {
            // D2's store order: the close-out law refuses first, then the name on a linkless
            // resolution (R1 verifier).
            if !resolution.closes_from(reads.item.status, finished) {
                let latest = htui_core::model::latest_graph_run(&reads.runs).map(|run| run.status);
                return Err(EngineError::Store(StoreError::Constraint(
                    htui_core::store::traits::resolution_not_closable(
                        item,
                        htui_core::model::ItemState::of(reads.item.status, latest),
                        resolution,
                    ),
                )));
            }
            // MOD-135 S4: then the landed-work law, before the name.
            if resolution.needs_landed_work()
                && let Some(latest) = htui_core::model::latest_graph_run(&reads.runs)
            {
                let records = self.parts.store.integrations(latest.id).await?;
                if let Some(why) = htui_core::store::traits::close_out_landed_refusal(
                    item,
                    resolution,
                    latest.id,
                    records.iter().map(|record| (record.repo_id, record.state)),
                ) {
                    return Err(EngineError::Store(StoreError::Constraint(why)));
                }
            }
            return Err(EngineError::Store(StoreError::Constraint(
                htui_core::store::traits::close_out_names_no_link(resolution),
            )));
        }
        let names = match names {
            None => None,
            Some(key) => Some(
                self.parts
                    .store
                    .item_by_key(reads.item.project_id, key)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "item",
                        id: key.to_owned(),
                    })?,
            ),
        };
        // MOD-106, MOD-145 P17: names from every repo, archived ones included, and the folder trees.
        let repos = &reads.repos;
        // MOD-133 D11: every run's integration records, for the summary's section.
        let mut integrations = Vec::new();
        for run in &reads.summaries {
            integrations.extend(self.parts.store.integrations(run.id).await?);
        }
        let summary = closeout::summary(
            &reads.item,
            &reads.summaries,
            &reads.commits,
            &reads.folders,
            repos,
            DocumentId::new(),
            self.parts.user,
            self.now(),
            &integrations,
        );
        let accept = CloseOutAccept {
            resolution,
            names,
            reconfirm,
        };
        let written = if follow_ups.is_empty() {
            self.parts
                .store
                .close_out_accepted(item, &accept, summary, &[])
                .await?
        } else {
            // MOD-135 M3 D5, D6: minted by the person who closes, from this box; a repeated
            // draft collapses into one key of the map.
            let follow_ups = CloseOutFollowUps {
                accepted: follow_ups
                    .into_iter()
                    .map(|draft| (draft, ItemId::new()))
                    .collect(),
                decided_by: self.parts.user,
                box_id: Some(self.parts.box_id),
            };
            htui_core::store::DraftStore::close_out_with_follow_ups(
                self.parts.store,
                item,
                &accept,
                &follow_ups,
                summary,
                &[],
            )
            .await?
            .summary
        };
        Ok(CommandOutcome::ClosedOut {
            item,
            summary: written.id,
            version: written.version,
        })
    }

    /// §6.2's `cancel run` (plan D45, ANA-2 §12 criterion 13).
    ///
    /// Every step that has not settled moves to `cancelled` — `pending`, `running`,
    /// `awaiting_approval` and `failed` all reach it (`model/run.rs`) — then the run does, then
    /// plan D36's cleanup runs. `Ok(false)` from a step move is ignored for plan D17's reason:
    /// another process settling a step under this call is not this call's to report, and the run
    /// is ending either way.
    ///
    /// The position is read **before** the moves, because after them there is no live step left
    /// for `cursor` to name and a caller would be told `None` — "the run finished" — about a run
    /// that was stopped at position 2.
    ///
    /// `pub` for the same reason [`cleanup_run`](Self::cleanup_run) is: `htui`'s `run_worker`, on
    /// the Runs tab's behalf, is the caller ANA-2 §6.2 writes this row for. It preempts a live
    /// walk of the run before it cancels (MOD-4 plan D157).
    ///
    /// Since MOD-4 plan D179 (R-28) a `running` or parked run's lease is taken first, as every
    /// other command's is, and given back once the run is cancelled and cleaned up. Since MOD-41
    /// OQ-4 a `queued` run's cancel is a compare-and-set on `queued` (another process's worker may
    /// claim it at any time), which falls back to the leased path when the claim won.
    ///
    /// # Errors
    /// [`EngineError::RunStatus`] for a run that has already finished; [`EngineError::LeaseHeld`]
    /// for a live lease another process holds, with nothing written; the store's own refusals.
    pub async fn cancel_run(&self, run: RunId) -> Result<CommandOutcome, EngineError> {
        let row = self.run(run).await?;
        crate::command::cancel_enabled(&row)?;
        match row.status {
            RunStatus::Queued => self.cancel_from_queued(&row).await,
            RunStatus::Stopped => Box::pin(self.cancel_stopped(&row)).await,
            RunStatus::Waiting => Box::pin(self.cancel_waiting(&row)).await,
            _ => self.cancel_leased(&row).await,
        }
    }

    /// MOD-143 S12: [`Self::cancel_stopped`] of a run read `waiting`, over the store's
    /// [`cancel_waiting_run`](htui_core::store::WorkerStore::cancel_waiting_run): a waiting run
    /// holds no lease either, and its subgraph step is cancelled with the run. Its live child runs
    /// are cancelled once its own CAS has ([`Self::cancel_live_children`]).
    async fn cancel_waiting(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        self.cancel_lease_less(row).await
    }

    /// MOD-143 S12: the cascade of a parent's end. Every live run of `child_runs(run)`: a `queued`
    /// one is cancelled at once (`queued -> cancelled`, a compare-and-set); any other, or a queued
    /// one a claim took first, gets a pending cancel row its driving box applies
    /// (`request_cancel`, idempotent on a pending one).
    async fn cancel_live_children(&self, run: RunId) -> Result<(), EngineError> {
        for child in Box::pin(self.parts.store.child_runs(run)).await? {
            if !child.status.is_active() {
                continue;
            }
            if child.status == RunStatus::Queued
                && self
                    .parts
                    .store
                    .transition_run(
                        child.id,
                        RunStatus::Queued,
                        RunStatus::Cancelled,
                        self.now(),
                    )
                    .await?
            {
                continue;
            }
            self.parts
                .store
                .request_cancel(child.id, self.parts.user, child.driver())
                .await?;
        }
        Ok(())
    }

    /// MOD-125 M3 D6: [`Self::cancel_run`] of a run read `stopped`, by its executing box: with
    /// none, the store's CAS alone (`cancel_stopped_run(None)`: no tree is this box's); on this
    /// box, the CAS then plan D36's cleanup, lease-less, as [`Self::cancel_queued`]; on another
    /// box, [`EngineError::RunStatus`] with nothing written (that box's trees and sessions are
    /// its own). The CAS cancels every unsettled step, refuses the pending follow-ups and
    /// resolves a pending cancel row in one transaction (D2). A `false` CAS means a resume or
    /// another cancel won: the run is read again and takes the guard and the leased path, as
    /// [`Self::cancel_from_queued`] does.
    async fn cancel_stopped(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        self.cancel_lease_less(row).await
    }

    /// [`Self::cancel_stopped`]'s and [`Self::cancel_waiting`]'s one body, over the store CAS of
    /// `row.status` (`stopped` or, MOD-143 S12, `waiting`). After a successful CAS, the run's
    /// live child runs are cancelled ([`Self::cancel_live_children`]; a stopped run with children
    /// was waiting at a subgraph node when its workspace stopped it); a refused CAS cascades
    /// nothing (R1 F6).
    async fn cancel_lease_less(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        let parked = row.status;
        let position = self.resting(row).await?.position;
        let on_another_box = |run: RunId| EngineError::RunStatus {
            run,
            status: parked,
            expected: if parked == RunStatus::Waiting {
                "waiting on this box or on none"
            } else {
                "stopped on this box or on none"
            },
        };
        let on = match row.executing_box_id {
            None => None,
            Some(box_id) if box_id == self.parts.box_id => Some(box_id),
            Some(_) => return Err(on_another_box(row.id)),
        };
        let now = self.now();
        let cancelled = if parked == RunStatus::Waiting {
            self.parts.store.cancel_waiting_run(row.id, on, now).await?
        } else {
            self.parts.store.cancel_stopped_run(row.id, on, now).await?
        };
        if !cancelled {
            let row = self.run(row.id).await?;
            crate::command::cancel_enabled(&row)?;
            // Still parked so yet refused: its box moved under this call, and nothing was written.
            if row.status == parked {
                return Err(on_another_box(row.id));
            }
            return self.cancel_leased(&row).await;
        }
        Box::pin(self.cancel_live_children(row.id)).await?;
        if on.is_some() {
            self.cleanup_walk(row.id).await?;
        }
        Ok(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        })
    }

    /// [`Self::cancel_run`] of a run read `queued` (OQ-4): the compare-and-set first. When a
    /// claim won between the read and it, the run is leased now: it is read again and takes the
    /// leased path, which refuses a live lease with `LeaseHeld`, writing nothing.
    async fn cancel_from_queued(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        if let Some(outcome) = self.cancel_queued(row).await? {
            return Ok(outcome);
        }
        let row = self.run(row.id).await?;
        crate::command::cancel_enabled(&row)?;
        self.cancel_leased(&row).await
    }

    /// OQ-4, B-6: `queued → cancelled` as a compare-and-set, then plan D36's cleanup. The item is
    /// not written (MOD-144): its state is derived from its runs, and the cancelled run is
    /// skipped. `None` when the run left `queued` first: another process claimed it, and nothing
    /// is written. A `queued` run was never claimed, so it has no step and no lease to take.
    async fn cancel_queued(&self, row: &Run) -> Result<Option<CommandOutcome>, EngineError> {
        let position = self.resting(row).await?.position;
        let now = self.now();
        if !self
            .parts
            .store
            .transition_run(row.id, RunStatus::Queued, RunStatus::Cancelled, now)
            .await?
        {
            return Ok(None);
        }
        self.cleanup_walk(row.id).await?;
        Ok(Some(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        }))
    }

    /// [`Self::cancel_run`] of a `running` or parked run (MOD-4 plan D179, R-28): its lease is
    /// taken after the guard and before the first write, so a live stranger's lease refuses the
    /// cancel with nothing written (`LeaseHeld`). Then every unsettled step moves to `cancelled`,
    /// the run does, plan D36's cleanup runs, and the lease is given back.
    async fn cancel_leased(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        let run = row.id;
        let position = self.resting(row).await?.position;
        self.take_lease(run).await?;
        let window = async {
            let now = self.now();
            let steps = self.parts.store.run_steps(run).await?;
            for step in &steps {
                if step.status.is_terminal() {
                    continue;
                }
                self.parts
                    .store
                    .transition_step(step.id, step.status, StepStatus::Cancelled, now)
                    .await?;
            }
            // `finish_run` ends the live run, which frees the item for a second run; `failure`
            // stays NULL because a cancel is a human's decision and not a failure.
            self.end_run(run, RunStatus::Cancelled, None, now).await?;
            self.cleanup_walk(run).await
        };
        self.leased_window(run, window).await?;
        // MOD-70 review M-3: under the lease still held, before it goes back.
        self.close_finished_follow_ups(run, FOLLOW_UP_RUN_CANCELLED)
            .await;
        self.release_lease(run).await;
        Ok(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        })
    }

    /// MOD-125 M2 D3: settles `run` as `stopped` once this process's walk of it is quiesced —
    /// preempted and abandoned, ended on the run's cancel signal, or never live here (a sweep
    /// adoption before the walk began, a [`DeadWalks`] entry). `cancel_leased`'s shape minus
    /// everything terminal: no `finish_run`, no `cleanup_walk`, so the trees, the branch and the
    /// session banner stay and the item stays `in_progress` (M1 D2).
    ///
    /// 1. `Self::take_lease`: the preempted walk released the lease (`walk_leased`'s error arm,
    ///    or [`Self::abandoned`]); a take also drops a dead walk's entry and guards (plan D140,
    ///    D210). A run that is not `running`/parked, runs on another box, or whose lease a live
    ///    stranger holds answers `Ok(false)` with nothing written.
    /// 2. Under the lease: every follow-up window closes and a pending follow-up is refused with
    ///    [`FOLLOW_UP_SESSION_ENDED`] (D12; idempotent, best-effort), then the store's
    ///    [`stop_run`](htui_core::store::WorkerStore::stop_run): `running → stopped`, the running
    ///    steps `stopped`, the lease released in the same transaction.
    /// 3. `true`: the run's guards are released once more (touching no tree). `false` (it parked
    ///    meanwhile, or another writer settled it): the lease this call took goes back.
    ///
    /// The caller holds the run's lock (MOD-4 plan D157). Writes no activity row, as
    /// `cancel_leased` writes none; the runtime logs the stop with its mode.
    ///
    /// # Errors
    /// The store's own failures and an unknown run (`NotFound`); every "not this stop's to write"
    /// answer is `Ok(false)`.
    pub async fn settle_stop(&self, run: RunId) -> Result<bool, EngineError> {
        match self.take_lease(run).await {
            Ok(_) => {}
            Err(EngineError::RunStatus { .. } | EngineError::LeaseHeld { .. }) => return Ok(false),
            Err(err) => return Err(err),
        }
        let stopped = self
            .leased_window(run, async {
                self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
                    .await;
                Ok(self.parts.store.stop_run(run, self.parts.owner).await?)
            })
            .await?;
        if stopped {
            self.release_guards(run, "releasing a stopped run's guards failed")
                .await;
        } else {
            self.release_lease(run).await;
        }
        Ok(stopped)
    }

    // -- the lease (ANA-2 §4.9, plan D86, D87, D107, D108) ---------------------------------------

    /// Plan D86/D107: `walk` raced against [`crate::recover::heartbeat`] in this task.
    ///
    /// `until` is tokio's monotonic instant the caller's lease take (`claim_run`, `take_lease` or
    /// the sweep's renewal) lapses by at the earliest: the instant it was sent plus the TTL (MOD-40
    /// plan D10, OQ-2; MOD-41 plan D3). The heartbeat's first fence is that `until` less one refresh (plan D143),
    /// not a lease the heartbeat assumes from its own start.
    ///
    /// On the walk's answer, the lease is released when the run rests anywhere but `running`
    /// (D87), and also when the re-read that decides it fails (D129: warned, and the walk's `Ok`
    /// stands). An `Err` writes nothing more, because the store may be what failed, except the
    /// best-effort release of the lease (D127, D139), so a run whose walk raised is adoptable by
    /// any process's sweep, this one's included. On
    /// [`crate::recover::Heartbeat::Abandoned`], and on [`crate::recover::Heartbeat::Expired`]
    /// (plan D122: refreshes kept failing until the lease was one interval from lapsing), the
    /// walk is dropped where it stands, **before** anything else. An expired run then enters
    /// [`DeadWalks`] (plan D140), so the next sweep gives its lease back. Then
    /// `Isolator::release` drops this process's guards for the run (D99), and the caller gets
    /// [`EngineError::LeaseLost`]. A walk's own `Err` that is the store's `Fenced` (MOD-40 plan
    /// D2: another process adopted the run before the heartbeat saw it) is an abandon too: the
    /// guards are released, no lease is given back, and the caller gets `LeaseLost`. Generic
    /// over the walk's output, so one wrapper serves every command's post-unpark tail
    /// (blueprint F-M).
    ///
    /// **A runtime with a time driver is required** (blueprint H-3): the heartbeat sleeps on
    /// `tokio::time::sleep`, so every engine entry that walks — [`Self::dispatch`],
    /// [`Self::claim`] and [`Self::resume`] — panics outside a Tokio runtime built with the time
    /// driver enabled. Every shipped harness is `#[tokio::test]`; milestone 6's caller must build
    /// its runtime with `enable_time` (or `enable_all`).
    async fn walk_leased<T, F>(
        &self,
        run: RunId,
        until: tokio::time::Instant,
        walk: F,
    ) -> Result<T, EngineError>
    where
        F: Future<Output = Result<T, EngineError>>,
    {
        let out = match self.heartbeaten(run, until, walk).await? {
            Ok(out) => out,
            Err(err) => {
                // Plan D127/D139: nothing else is written, but the lease is given back,
                // best-effort, so any process's sweep adopts the run, this one's too. A
                // release that fails is warned and the lease lapses.
                self.release_lease(run).await;
                return Err(err);
            }
        };
        self.release_after_walk(run, self.run(run).await).await;
        Ok(out)
    }

    /// [`Self::walk_leased`]'s race of `walk` against the heartbeat, without its releases: the
    /// outer `Err` is [`EngineError::LeaseLost`], the heartbeat's or a fenced walk's, with the
    /// walk already dropped, [`DeadWalks`] and the guards handled as `walk_leased` documents; the
    /// inner `Result` is the walk's own answer, which the caller settles. `AcceptArtifact`'s
    /// window uses it directly (plan D86): its run is parked, so a walk's release on `Ok` would
    /// give back the lease its `AnswerGate(Approved)` tail is about to renew.
    async fn heartbeaten<T, F>(
        &self,
        run: RunId,
        until: tokio::time::Instant,
        walk: F,
    ) -> Result<Result<T, EngineError>, EngineError>
    where
        F: Future<Output = Result<T, EngineError>>,
    {
        let times = self.lease_times();
        let (store, owner) = (self.parts.store, self.parts.owner);
        let beat = async move {
            let beat =
                recover::heartbeat(|ttl| store.refresh_lease(run, owner, ttl), until, times).await;
            // MOD-143 R1 F5: the walk's own `wait_the_run` releases the lease in `wait_run`, so a
            // refresh queued behind that write answers `false`. A run read `waiting` is that park,
            // not a taken lease: the beat goes quiet, and the walk that wrote it ends on its own
            // (`Left` below). A stranger's writes would still fence the walk there.
            if beat == Heartbeat::Abandoned
                && matches!(store.run(run).await, Ok(Some(row)) if row.status == RunStatus::Waiting)
            {
                std::future::pending::<()>().await;
            }
            beat
        };
        // Both boxed: `select` needs `Unpin`, and dropping `select`'s output does not drop a
        // stack-pinned walk (blueprint H-11). A boxed one goes when its box does.
        match futures::future::select(Box::pin(walk), Box::pin(beat)).await {
            // MOD-40 review: a walk the store fenced (`Fenced`, from its recorder or its settle)
            // wrote under a lease another process adopted before this heartbeat noticed. It is
            // the abandon below, reached by the walk rather than the beat: the guards go, and
            // the lease is a stranger's, so nothing gives it back.
            Either::Left((Err(err), beat)) if is_fenced(&err) => {
                drop(beat);
                self.release_guards(
                    run,
                    "releasing the run's guards after a fenced write failed",
                )
                .await;
                Err(EngineError::LeaseLost { run })
            }
            Either::Left((out, beat)) => {
                drop(beat);
                Ok(out)
            }
            // Plan D122: a heartbeat that fenced itself is treated exactly as a taken lease.
            Either::Right((beat @ (Heartbeat::Abandoned | Heartbeat::Expired), walk)) => {
                // Before anything else (plan D86): the walk must not write once the lease is gone.
                drop(walk);
                // Plan D140: an expired lease may still name this process, and the store that
                // failed the refreshes would fail a release too, so the sweep gives it back. An
                // abandoned lease is a stranger's and is never ours to release.
                if beat == Heartbeat::Expired {
                    self.parts.dead_walks.insert(run);
                }
                if let Err(err) = self.place_held(run).await.trees.release(run).await {
                    tracing::warn!(%run, %err, "releasing the run's guards after an abandon failed");
                }
                Err(EngineError::LeaseLost { run })
            }
        }
    }

    /// Plan D87/D129: after a walk's `Ok`, `reread` (the run as read once the walk returned)
    /// decides the release: a run still `running` keeps its lease, any other status gives it back.
    /// The re-read only decides that, so its failure is warned and the release is tried anyway;
    /// the walk's answer stands either way.
    ///
    /// MOD-70 review M-3, R2 P-1: a run the walk gives back (settled terminal, or parked at a
    /// gate) has its follow-up windows closed first, under the lease still held
    /// ([`Self::close_finished_follow_ups`]). A failed re-read closes nothing: the run's status
    /// is unknown, and nothing else is written.
    async fn release_after_walk(&self, run: RunId, reread: Result<Run, EngineError>) {
        match reread {
            Ok(row) if row.status == RunStatus::Running => {}
            // MOD-143 S12: `wait_the_run` closed the follow-ups under the lease, and the store's
            // `wait_run` released it in its own statement: nothing is owed, and a release here
            // would only warn.
            Ok(row) if row.status == RunStatus::Waiting => {}
            Ok(_) => {
                self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
                    .await;
                self.release_lease(run).await;
            }
            Err(err) => {
                tracing::warn!(%run, %err, "re-reading the run after its walk failed");
                self.release_lease(run).await;
            }
        }
    }

    /// MOD-70 review M-3, R2 P-1: every follow-up window of `run` closes and every follow-up
    /// still pending on it is refused with `reason`, its text nulled. Called where this process
    /// gives the run back with no session live on it (it settled the run terminal, cancelled it,
    /// or its walk parked it at a gate) and still holds its lease, before releasing it: a
    /// follow-up whose window close gave up (D6 step 8, R-3) would otherwise keep its text, for
    /// ever on a finished run (no lease is re-taken on it, D9, and `relay_view` lists no terminal
    /// run) and for as long as a parked run waits (its next take runs D9 only for `DeadWalks`).
    /// The store fences it on this owner's lease, and it is idempotent.
    ///
    /// Best-effort: a failure is a `warn`, and the rows stay as they were. Boxed: it is awaited on
    /// the walk's path (the 2 MiB stack).
    async fn close_finished_follow_ups(&self, run: RunId, reason: &str) {
        let closed = Box::pin(self.parts.store.close_dropped_follow_ups(
            run,
            self.parts.owner,
            reason,
        ))
        .await;
        if let Err(err) = closed {
            tracing::warn!(%run, %err, "closing the follow-up windows of a run given back failed; what they hold stays pending");
        }
    }

    /// Plan D87/D108: `take_lease(run, box, owner, ttl)`, after a command's pure guard and before
    /// its first write.
    /// Answers tokio's monotonic instant its lease lapses by at the earliest (the send instant
    /// plus the TTL), which the command's [`Self::walk_leased`] fences from (plan D143; MOD-41
    /// plan D3).
    ///
    /// Plan D130: a zero-row answer re-reads the run to say why. Not `running` or
    /// `awaiting_approval` → [`EngineError::RunStatus`] naming the status; a run on this box →
    /// [`EngineError::LeaseHeld`] (the store's only remaining refusal is a live foreign lease;
    /// never this process's, which the take would have renewed); a run on another box →
    /// [`EngineError::RunStatus`] saying so, whatever its lease (MOD-40 blueprint B26).
    async fn take_lease(&self, run: RunId) -> Result<tokio::time::Instant, EngineError> {
        if let Some(until) = self.renew_lease(run).await? {
            return Ok(until);
        }
        let row = self.run(run).await?;
        if !matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval) {
            return Err(EngineError::RunStatus {
                run,
                status: row.status,
                expected: "running | awaiting_approval",
            });
        }
        // MOD-40 blueprint B26: no clock is read. A take on a `running` or parked run is refused
        // for one of two reasons only: the run executes on another box, or another owner's lease
        // had not lapsed by the store's clock. The expiry is the store's, and comparing it with
        // this process's clock would reintroduce the skew D10 removed.
        if row.executing_box_id == Some(self.parts.box_id) {
            return Err(EngineError::LeaseHeld { run });
        }
        Err(EngineError::RunStatus {
            run,
            status: row.status,
            expected: "running | awaiting_approval, executing on this box",
        })
    }

    /// The store's `take_lease(run, box, owner, ttl)` and its bare answer: tokio's monotonic
    /// instant the lease lapses by at the earliest, `sent + ttl` with `sent` read before the take
    /// (plan D143; MOD-41 plan D3), `None` for "not takeable here", which [`Self::take_lease`] words and the sweep skips (plan
    /// D126).
    ///
    /// Plan D140: a run taken here is about to be walked, so it leaves [`DeadWalks`]. The sweep
    /// must not give back the lease of a live walk.
    ///
    /// MOD-4 plan D210 (review H1): a run that leaves the set here has its guards released
    /// first, best-effort (a `warn`), since no later pre-pass will. Every caller holds the run's
    /// lock (a command, MOD-4 plan D157) or the sweep's fence (plan D189), so no walk of the run is
    /// live in this process and the guards are a dead walk's.
    async fn renew_lease(&self, run: RunId) -> Result<Option<tokio::time::Instant>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        let taken = self
            .parts
            .store
            .take_lease(run, self.parts.box_id, self.parts.owner, ttl)
            .await?;
        if taken && self.parts.dead_walks.remove(run) {
            self.release_guards(run, "releasing a dead walk's guards at a lease take failed")
                .await;
            // MOD-42 L-1: the dead walk's parked requests, under the lease just taken.
            self.stale_dropped_requests_of(run).await;
        }
        Ok(taken.then(|| self.lease_until(sent)))
    }

    /// `Isolator::release(run)`, best-effort: a failure is a `warn` saying `what`, and nothing
    /// raises (MOD-4 plan D188, D210).
    async fn release_guards(&self, run: RunId, what: &'static str) {
        if let Err(err) = self.place_held(run).await.trees.release(run).await {
            tracing::warn!(%run, %err, "{what}");
        }
    }

    /// Plan D149 (R-34): a command's window between its lease take and its
    /// [`Self::walk_leased`], run so that any `Err` it answers gives the lease back, once
    /// (best-effort, as [`Self::release_lease`]). A failed release enters [`DeadWalks`] (plan
    /// D140). Either way this process's next sweep may adopt the run, which plan D88 would
    /// otherwise keep it off while its lease names this process. Plan D133's `StaleWrite` on a
    /// command's first compare-and-set is one such `Err`.
    ///
    /// Two commands on one run in one process share the owner, so one's window error could release
    /// the other's live lease (R-27); `run_worker`'s per-run lock keeps two commands of one
    /// process off one run at once (MOD-4 plan D157).
    async fn leased_window<T>(
        &self,
        run: RunId,
        window: impl Future<Output = Result<T, EngineError>>,
    ) -> Result<T, EngineError> {
        let out = window.await;
        if out.is_err() {
            self.release_lease(run).await;
        }
        out
    }

    /// The `until` a lease taken at this instant runs to: what a test hands
    /// [`Self::walk_leased`] as the lease its caller has just written.
    #[cfg(test)]
    fn fresh_until(&self) -> tokio::time::Instant {
        self.lease_until(tokio::time::Instant::now())
    }

    /// MOD-4 plan D188 (blueprint F-D): a walk the worker dropped mid-flight — a preempting
    /// `CancelRun` or `PromoteStep`, or a token cancelled while it walked — ran neither of
    /// `walk_leased`'s release arms. This is what they would have done: the run's
    /// `shared_serialized` guards dropped through `Isolator::release`, then the lease given back.
    ///
    /// Best-effort, and it never raises: a failed guard release is a `warn`, and a failed lease
    /// release puts the run in [`DeadWalks`] as every lease release of the engine does.
    pub async fn abandoned(&self, run: RunId) {
        if let Err(err) = self.place_held(run).await.trees.release(run).await {
            tracing::warn!(%run, %err, "releasing an abandoned walk's guards failed");
        }
        // MOD-42 L-1: only while the lease is provably this owner's, since `relay_view` lists the
        // rows of whoever holds it; a refresh that answers `false` leaves a stranger's rows alone.
        match self
            .parts
            .store
            .refresh_lease(run, self.parts.owner, self.lease_times().ttl)
            .await
        {
            Ok(true) => self.stale_dropped_requests_of(run).await,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%run, %err, "checking an abandoned walk's lease before staling its relay rows failed");
            }
        }
        self.release_lease(run).await;
    }

    /// MOD-42 L-1 (extends plan D5): every `pending` relay row of `run` that this owner's lease
    /// shows goes `stale`. Called only where this process holds the run's lease and no walk of the
    /// run is live here — a lease just taken under the run's lock or the sweep's fence, or an
    /// abandoned walk's before its release — so every such row is a dropped session's: its walk
    /// was hard-dropped while parked (a panic, a preempt past its grace) and nothing will ever
    /// apply an answer to it. The owner is fixed per process, so without this the row would be
    /// listed and answerable again the moment this process holds the lease once more. D5's
    /// `open_permission` staling only reaches it if a new session parks on the same step, and
    /// recovery opens none.
    ///
    /// MOD-70 D9: the dropped walk's follow-up windows close first, under the same lease, and
    /// every follow-up still pending on the run is refused with
    /// [`FOLLOW_UP_SESSION_ENDED`]: no session will ever send it (OQ-5). The sweep can reach
    /// this twice for one run (its `renew_lease`, then its recovery); the close is idempotent.
    ///
    /// Best-effort: a failure is a `warn`, and the row stays the ghost it was.
    async fn stale_dropped_requests(&self, run: RunId, item: ItemId) {
        // MOD-70 D9: the dropped walk's follow-up windows close first, under the same lease: a
        // follow-up queued for a session nobody drives is refused, not stranded (OQ-5).
        if let Err(err) = self
            .parts
            .store
            .close_dropped_follow_ups(run, self.parts.owner, FOLLOW_UP_SESSION_ENDED)
            .await
        {
            tracing::warn!(%run, %err, "closing a dropped walk's follow-up windows failed; a cancel or the next re-take refuses what they hold");
        }
        let view = match self.parts.store.relay_view(item).await {
            Ok(view) => view,
            Err(err) => {
                tracing::warn!(%run, %err, "reading a dropped walk's relay rows failed; they stay pending");
                return;
            }
        };
        let mut sessions: Vec<RelaySessionId> = Vec::new();
        for row in view.permissions {
            if row.run_id == run && !sessions.contains(&row.session) {
                sessions.push(row.session);
            }
        }
        for session in sessions {
            if let Err(err) = self
                .parts
                .store
                .settle_permissions(session, htui_core::model::PermissionStatus::Stale)
                .await
            {
                tracing::warn!(%run, %err, "staling a dropped session's relay rows failed");
            }
        }
    }

    /// [`Self::stale_dropped_requests`] for a run known only by its id: its item is read first.
    async fn stale_dropped_requests_of(&self, run: RunId) {
        match self.run(run).await {
            Ok(Run {
                item_id: Some(item),
                ..
            }) => self.stale_dropped_requests(run, item).await,
            // A chat run never parks a walk's request (MOD-2).
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%run, %err, "reading a dropped walk's run before staling its relay rows failed");
            }
        }
    }

    /// MOD-41 plan D12: the command's window is written; the lease goes back, and the answer is
    /// the run's rest as read now (the box's worker adopts it at its next poll). A release that
    /// fails puts the run in [`DeadWalks`], and the worker adopts it once the lease lapses.
    async fn hand_back(&self, run: RunId) -> Result<Rest, EngineError> {
        self.release_lease(run).await;
        self.resting(&self.run(run).await?).await
    }

    /// MOD-41 plan D12's `u` on a worker box: the lease, then only `walk_resumed_from`'s unpark
    /// (MOD-4 plan D180's compare-and-set), then the lease back. The adopter's `resume` runs
    /// `resume_window` once; running it here too would resolve the live graph twice (plan D12).
    async fn hand_back_resume(&self, run: RunId) -> Result<Rest, EngineError> {
        self.take_lease(run).await?;
        self.leased_window(run, async {
            let row = self.run(run).await?;
            if row.status == RunStatus::AwaitingApproval {
                let snapshot = Self::snapshot_of(&row)?;
                let steps = self.parts.store.run_steps(run).await?;
                // MOD-138 M3 A6: every cursor of `ready`, not the first alone.
                if run_resumable(&snapshot, &steps) && !self.unpark(&row, self.now()).await? {
                    return Err(stale_run(
                        run,
                        RunStatus::AwaitingApproval,
                        RunStatus::Running,
                    ));
                }
            }
            Ok(())
        })
        .await?;
        self.hand_back(run).await
    }

    /// Plan D87/D139: the store's `release_lease(run, owner)`. The lease reads as expired at once,
    /// by the store's clock, and has no owner, so every process's sweep may adopt the run, this
    /// one's included (plan D88 skips only a row this process still owns). A heartbeat refresh
    /// that hung and commits after the release matches no row, so it cannot take the lease back.
    /// A zero-row answer is ignored and an error is warned; neither is raised.
    ///
    /// Plan D140: a release that fails puts the run in [`DeadWalks`], and the next
    /// [`Self::sweep`] tries again. Any answer from the store takes the run out. Plan D151:
    /// `NotFound { entity: "run" }` is such an answer: the row is gone, so no lease is left to
    /// give back, and the run leaves the set with a `warn`.
    async fn release_lease(&self, run: RunId) {
        match self.parts.store.release_lease(run, self.parts.owner).await {
            // `false`: the lease is no longer ours, so there is nothing of ours to give back.
            Ok(_) => {
                self.parts.dead_walks.remove(run);
            }
            Err(err @ StoreError::NotFound { entity: "run", .. }) => {
                tracing::warn!(%run, %err, "releasing the lease found no run; nothing to give back");
                self.parts.dead_walks.remove(run);
            }
            Err(err) => {
                tracing::warn!(%run, %err, "releasing the lease failed; the next sweep retries it");
                self.parts.dead_walks.insert(run);
            }
        }
    }

    // -- the recovery sweep (ANA-2 §4.9, plan D89-D98, blueprint A-3, A-4, A-7) -----------------

    /// ANA-2 §4.9 `:1284-1307`, plan D98: adopt every `running` run on this box whose lease
    /// expired (never one this process still owns, D88; a released lease has no owner, D139),
    /// adjudicate each one's rows, and **walk nothing**:
    /// the caller walks each [`Next::Walk`] run through [`Self::resume`].
    ///
    /// Runs are recovered one at a time in `queued_at` order, each inside the leased walk
    /// (blueprint A-7), so another orchestrator taking the lease mid-recovery abandons it like any
    /// walk: that run is [`Next::Error`] with the `LeaseLost` text and a `warn`, and nothing else
    /// (plan D128). A recovery that finds a row moved by another writer is the same for the note
    /// (plan D145): [`Next::Error`] with the `StaleWrite` text and a `warn`, and no `item_note`.
    /// Unlike D128 its lease is still given back, once, by `walk_leased`'s `Err` arm (plan D127,
    /// D139): the release is owner-guarded, so it clears only a lease this process still holds.
    /// Each run's lease is taken again just before its recovery (plan D126), because the adoption
    /// leased them all at once; a run whose lease another process took meanwhile is skipped and
    /// absent from the answer. A run left parked or finished has its lease released.
    /// Any other failure of one run does not stop the sweep (blueprint A-4): it is
    /// [`Next::Error`], a `warn`, an `item_note` and a released lease, and the next run is
    /// recovered.
    ///
    /// Plan D140: before adopting, the sweep gives back the lease of every run in [`DeadWalks`].
    /// Those runs' walks died in this process, and the release clears the owner, so
    /// `adopt_runs` sees them as free. A release that fails again leaves the run in the set.
    /// MOD-4 plan D210: each such run's `shared_serialized` guards are released first
    /// (`Isolator::release`, best-effort), as plan D188's [`Self::abandoned`] does.
    ///
    /// The heartbeat sleeps on `tokio::time`, so the caller needs a Tokio runtime with the time
    /// driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// Only `adopt_runs`' own store error: nothing was adopted then.
    pub async fn sweep(&self) -> Result<Vec<Adopted>, EngineError> {
        self.sweep_fenced(&NoFence).await
    }

    /// [`Self::sweep`] under a [`RunFence`] (MOD-4 plan D189, blueprint F-E): the dead-walk
    /// pre-pass releases no guard and gives back no lease of a run the fence holds (plan D210), and an adopted run the fence holds
    /// is skipped with a `debug!` — the adopted lease is this owner's, and the holder's own
    /// `take_lease` renews it. The skipped run also enters [`DeadWalks`], so a holder that never
    /// takes the lease does not strand the run under it: the next sweep whose fence is free gives
    /// it back and adopts the run. Every other run is recovered as [`Self::sweep`] does, with its
    /// fence held through the recovery.
    ///
    /// # Errors
    /// As [`Self::sweep`].
    pub async fn sweep_fenced<F: RunFence>(&self, fence: &F) -> Result<Vec<Adopted>, EngineError> {
        for run in self.parts.dead_walks.runs() {
            // Plan D189: a run a live command of this process holds keeps its lease; it is that
            // command's.
            let Some(_held) = fence.hold(run) else {
                tracing::debug!(%run, "the sweep leaves a held dead walk's lease alone");
                continue;
            };
            // MOD-4 plan D210 (review H1): the dead walk's guards first, as plan D188's
            // `abandoned` does. Under the fence no walk of the run is live here, so any guard
            // still held for it is stale; once the lease is given back another box's sweep may
            // take the run, and this is the last place of this process that can free them.
            self.release_guards(run, "releasing a dead walk's guards in the sweep failed")
                .await;
            self.release_lease(run).await;
        }
        let times = self.lease_times();
        let adopted = self
            .parts
            .store
            .adopt_runs(self.parts.box_id, self.parts.owner, times.ttl)
            .await?;
        let mut swept = Vec::with_capacity(adopted.len());
        for run in adopted {
            // Plan D189: a run a command of this process holds is that command's to walk. The
            // lease the adoption took is this owner's, and the holder's own `take_lease` renews it.
            // A holder may never take it, though: a command its guard refuses, or a walk past its
            // release. Plan D88 would then keep every later sweep of this process off the lapsed
            // lease, so the run joins the dead walks: the next pre-pass gives the lease back once
            // the fence is free, and a holder that took it meanwhile left the set in
            // `renew_lease`.
            let Some(_held) = fence.hold(run.id) else {
                tracing::debug!(run = %run.id, "the sweep skips an adopted run a command holds");
                self.parts.dead_walks.insert(run.id);
                continue;
            };
            // Plan D126: `adopt_runs` leased every run at once, and only the one being recovered
            // is heartbeaten, so a later run's lease may have lapsed and been taken meanwhile.
            // Renew it first; a run that is no longer ours is skipped, with nothing written.
            let until = match self.renew_lease(run.id).await {
                Ok(Some(until)) => until,
                Ok(None) => {
                    tracing::warn!(run = %run.id, "the sweep's lease was taken before recovery; skipped");
                    continue;
                }
                Err(err) => {
                    swept.push(Adopted {
                        run: run.id,
                        next: self.unrecovered(&run, &err).await,
                    });
                    continue;
                }
            };
            // MOD-42 L-1: the fence holds the run, so no session of this process is live on it,
            // and the lease just renewed is this owner's: any request it lists is a dropped
            // walk's (a dead walk the pre-pass released, re-adopted under the same owner).
            if let Some(item) = run.item_id {
                self.stale_dropped_requests(run.id, item).await;
            }
            // Blueprint A-7: under the heartbeat, so a stranger taking the lease mid-recovery
            // abandons it like any walk. `walk_leased` releases the lease of a run it leaves
            // anywhere but `running`, which is every `Parked` and `Finished`.
            let next = match self
                .walk_leased(run.id, until, self.recover_run(&run))
                .await
            {
                Ok(next) => next,
                // Plan D128: the lease is gone, so nothing more is this process's to write — no
                // note and no release; the warn is all.
                Err(err @ EngineError::LeaseLost { .. }) => {
                    tracing::warn!(run = %run.id, %err, "the sweep lost an adopted run's lease");
                    Next::Error(err.to_string())
                }
                // Plan D145: another writer moved a row the recovery read, so the run is being
                // written by someone else. As D128, no note; `walk_leased` already gave the lease
                // back (D139), so nothing is released twice. The warn is all.
                Err(err @ EngineError::StaleWrite { .. }) => {
                    tracing::warn!(run = %run.id, %err, "the sweep's recovery found a row moved");
                    Next::Error(err.to_string())
                }
                Err(err) => self.unrecovered(&run, &err).await,
            };
            swept.push(Adopted { run: run.id, next });
        }
        Ok(swept)
    }

    /// MOD-4 plan D161: which of `Unblock`'s four cases `item` is in, read-only — the item, then
    /// every run of it (MOD-144, PD9: a finished one names the item's state in a refusal), each
    /// live one with whether it is [`resumable`] (over its cursor and its steps, MOD-37 R-31) and
    /// each finished one `false`, and the latest graph run when it is `done` and holds a `refused`
    /// integration record (MOD-133 M2 E6), handed to [`crate::command::unblock_enabled`].
    ///
    /// # Errors
    /// [`EngineError::NotBlocked`], and the store's and the snapshot's own.
    ///
    /// [`resumable`]: crate::status::resumable
    pub async fn unblock_case(&self, item: ItemId) -> Result<UnblockCase, EngineError> {
        let row = self.item(item).await?;
        let mut runs = Vec::new();
        for summary in self.parts.store.runs(item).await? {
            let run = self.run(summary.id).await?;
            let resumable = if run.status.is_active() {
                let snapshot = Self::snapshot_of(&run)?;
                let steps = self.parts.store.run_steps(run.id).await?;
                // MOD-138 M3 A6: every cursor of `ready`, as the Runs pane reads it.
                run_resumable(&snapshot, &steps)
            } else {
                false
            };
            runs.push((run, resumable));
        }
        let refused = self.refused_landing(&runs).await?;
        crate::command::unblock_enabled(&row, &runs, refused)
    }

    /// MOD-133 M2 E6: the latest graph run of `runs` when it is `done` and holds a `refused`
    /// integration record; `None` otherwise (and without a read when it is not `done`: records
    /// are written by `finish_run(Done)` only).
    async fn refused_landing(&self, runs: &[(Run, bool)]) -> Result<Option<RunId>, EngineError> {
        let Some(latest) = htui_core::model::latest_graph_run(runs.iter().map(|(run, _)| run))
            .filter(|run| run.status == RunStatus::Done)
        else {
            return Ok(None);
        };
        let records = self.parts.store.integrations(latest.id).await?;
        Ok(records
            .iter()
            .any(|record| record.state == htui_core::model::IntegrationState::Refused)
            .then_some(latest.id))
    }

    /// MOD-4 plan D167's first confirmation, read-only: [`crate::command::close_out_enabled`],
    /// then [`closeout::preview`] over exactly the rows `CloseOut` would write the summary from,
    /// the item's standing `duplicates` and `supersedes` links read from its one-hop link graph
    /// (MOD-150 M2 D7), and its close-out checklist (MOD-135 M2 D1), whose landed-aware proposal
    /// the Runs pane's picker starts on (MOD-38 plan D6, MOD-39 plan P13). The guard decides
    /// refusals only: its resolution is not read. MOD-135 M3 D1: the item's pending follow-up
    /// drafts ride along, read after the checklist through `DraftStore::run_drafts`.
    ///
    /// # Errors
    /// [`EngineError::RunStatus`] or [`EngineError::NotClosable`], and the store's own.
    pub async fn close_out_preview(&self, item: ItemId) -> Result<closeout::Preview, EngineError> {
        let reads = self.close_out_reads(item).await?;
        crate::command::close_out_enabled(&reads.item, &reads.runs)?;
        let heads = self.parts.store.documents(item).await?;
        let links = self.parts.store.links(item, 1).await?;
        let checklist = self.parts.store.close_out_checklist(item).await?;
        let follow_ups = self.follow_ups(&reads).await?;
        let pending_requests =
            htui_core::store::DraftStore::item_pending_status_requests(self.parts.store, item)
                .await?;
        let mut preview = closeout::Preview {
            follow_ups,
            ..closeout::preview(
                &reads.item,
                checklist,
                &reads.summaries,
                &reads.commits,
                &reads.folders,
                &heads,
                &links,
            )
        };
        // MOD-154 D6: newest pending `closed` request rides along and overrides `resolution` only
        // when `checklist.closable` allows it (never bypassing close-out law).
        if let Some(req) = pending_requests
            .into_iter()
            .rfind(|req| req.requested_status == Status::Closed)
        {
            if let Some(res) = req.resolution
                && preview.checklist.closable.contains(&res)
            {
                preview.resolution = res;
            }
            let step_label = req
                .step_id
                .and_then(|sid| closeout::step_label(&reads.summaries, sid));
            preview.status_request = Some(closeout::ProposedStatus {
                id: req.id,
                resolution: req.resolution,
                reason: req.reason,
                step_label,
            });
        }
        Ok(preview)
    }

    /// MOD-135 M3 D1: the item's pending follow-up drafts, by number: every run's
    /// [`DraftStore::run_drafts`](htui_core::store::DraftStore::run_drafts) (never a `ReadStore`
    /// read, MOD-112 D8), kept `pending`, each with its target project's slug (the project id's
    /// text when the project is gone) and its kind's prefix (`None` once the kind is deleted).
    /// The project and its kinds are read once per distinct target project.
    async fn follow_ups(
        &self,
        reads: &CloseOutReads,
    ) -> Result<Vec<closeout::FollowUp>, EngineError> {
        let mut drafts = Vec::new();
        for run in &reads.summaries {
            drafts.extend(
                htui_core::store::DraftStore::run_drafts(self.parts.store, run.id)
                    .await?
                    .into_iter()
                    .filter(|draft| draft.status == htui_core::model::DraftStatus::Pending),
            );
        }
        drafts.sort_by_key(|draft| draft.number);
        let mut targets: BTreeMap<ProjectId, (String, BTreeMap<ItemKindId, String>)> =
            BTreeMap::new();
        for draft in &drafts {
            if targets.contains_key(&draft.project_id) {
                continue;
            }
            let slug = self
                .parts
                .store
                .project(draft.project_id)
                .await?
                .map_or_else(|| draft.project_id.to_string(), |project| project.slug);
            let kinds = self
                .parts
                .store
                .item_kinds(draft.project_id)
                .await?
                .into_iter()
                .map(|kind| (kind.id, kind.prefix))
                .collect();
            targets.insert(draft.project_id, (slug, kinds));
        }
        Ok(drafts
            .into_iter()
            .map(|draft| {
                let (slug, kinds) = &targets[&draft.project_id];
                closeout::FollowUp {
                    target_slug: slug.clone(),
                    kind_prefix: draft.kind_id.and_then(|kind| kinds.get(&kind).cloned()),
                    draft,
                }
            })
            .collect())
    }

    /// Close-out's reads, shared by the preview and the command so both count the same rows: the
    /// item, its runs as summaries and as rows, and every step's commit rows.
    async fn close_out_reads(&self, item: ItemId) -> Result<CloseOutReads, EngineError> {
        let row = self.item(item).await?;
        let summaries = self.parts.store.runs(item).await?;
        let repos = self.parts.store.repos_with_archived(row.project_id).await?;
        let is_folder = |repo: RepoId| {
            repos
                .iter()
                .any(|row| row.id == repo && row.vcs == htui_core::model::Vcs::Folder)
        };
        let any_folder = repos
            .iter()
            .any(|repo| repo.vcs == htui_core::model::Vcs::Folder);
        let mut runs = Vec::with_capacity(summaries.len());
        let mut commits = Vec::new();
        let mut folders = Vec::new();
        for summary in &summaries {
            runs.push(self.run(summary.id).await?);
            for step in &summary.steps {
                commits.push((step.id, self.parts.store.step_commits(step.id).await?));
                // MOD-145 P17: only a project with a folder pays for the tree reads.
                if any_folder {
                    let trees: Vec<RunStepTree> = self
                        .parts
                        .store
                        .step_trees(step.id)
                        .await?
                        .into_iter()
                        .filter(|tree| is_folder(tree.repo_id))
                        .collect();
                    if !trees.is_empty() {
                        folders.push((step.id, trees));
                    }
                }
            }
        }
        Ok(CloseOutReads {
            item: row,
            summaries,
            runs,
            commits,
            folders,
            repos,
        })
    }

    // -- MOD-133 D9: landing -------------------------------------------------------------------

    /// MOD-133 D9: the land pass. Takes every `pending` integration record of a run this box
    /// executed (only `run`'s, when given) under this engine's owner and the lease TTL
    /// ([`WorkerStore::take_integrations`](htui_core::store::WorkerStore::take_integrations)),
    /// then lands them ([`Self::land_taken`]). Called by the walk right after a run ends `done`,
    /// for that run; the worker's sweep lands the whole box. A `refused` record is never taken:
    /// it waits for a human, whose `Unblock` puts it back to `pending` (MOD-133 M2 E6).
    ///
    /// # Errors
    /// The store's own; an isolator's failure leaves its record `pending` and is logged.
    pub async fn land(&self, run: Option<RunId>) -> Result<usize, EngineError> {
        let records = self
            .parts
            .store
            .take_integrations(
                self.parts.box_id,
                self.parts.owner,
                self.lease_times().ttl,
                run,
            )
            .await?;
        if records.is_empty() {
            return Ok(0);
        }
        Box::pin(self.land_taken(records)).await
    }

    /// MOD-133 D9: lands records already taken under this engine's owner, one at a time. Per
    /// record: the run's steps and commit rows are read, its landed commits in the record's repo
    /// computed ([`land::landed_commits`]), [`Isolator::land`] called, and the answer settled
    /// under this owner. When the settle wrote (`true`), the item is noted:
    /// ``integration landed: repo `<repo>` <target> at <short hash>``, or
    /// ``integration refused for repo `<repo>` (<mode> to <target>): <reason>; the run's work has
    /// not landed``. An `Err` from the isolator leaves the record `pending` (its lease lapses and
    /// the next sweep retries it), is logged, and the loop goes on; F2 M1: the pass's later
    /// records for the same remote are skipped (they stay `pending`, and this owner takes them
    /// again next pass), so a remote that does not answer costs one verb budget a pass, not one
    /// per record. MOD-133 M3 D5: a `pull_request` record whose run's snapshot names no run
    /// branch is never landed on its target: it is settled refused (`real::no_run_branch`)
    /// without asking the isolator. Answers how many records were settled.
    ///
    /// # Errors
    /// The store's own.
    pub async fn land_taken(&self, records: Vec<Integration>) -> Result<usize, EngineError> {
        let mut settled = 0;
        let mut read: Option<LandReads> = None;
        let mut repos: BTreeMap<ProjectId, Vec<Repo>> = BTreeMap::new();
        let mut unreachable: BTreeSet<String> = BTreeSet::new();
        for record in records {
            if unreachable.contains(&record.remote) {
                tracing::debug!(run = %record.run_id, repo = %record.repo_id, "the record's remote failed earlier in this pass; it stays pending");
                continue;
            }
            if !matches!(&read, Some(reads) if reads.run == record.run_id) {
                read = Some(self.land_reads(record.run_id).await?);
            }
            let Some(reads) = read.as_ref() else {
                continue;
            };
            let run_branch = reads.run_branches.get(&record.repo_id).cloned();
            let unbranched =
                record.mode == htui_core::model::IntegrateMode::PullRequest && run_branch.is_none();
            // MOD-132 M2 P9 step 6: a driven run lands what its collect brought home, the collect
            // row's tip alone (R1 F1: its walk worked on this box's checkout under decision B,
            // so the walk's commits are never on the collected branch); for a `push` record, the
            // local branch collect moved is where the tip is read from. A local run lands its
            // walk's commits.
            let collected = reads.collected.get(&record.repo_id);
            let commits = if reads.driven {
                collected
                    .and_then(|repo| repo.tip.clone())
                    .into_iter()
                    .collect()
            } else {
                land::landed_commits(&reads.steps, &reads.commits, record.repo_id)
            };
            let source_branch = collected
                .filter(|_| run_branch.is_none())
                .map(|repo| repo.branch.clone());
            let request = LandRequest {
                repo: record.repo_id,
                remote: record.remote.clone(),
                target_branch: record.target_branch.clone(),
                commits,
                run_branch,
                source_branch,
            };
            let outcome = if unbranched {
                // MOD-133 M3 D5: never M1's push of the target branch for a pull request; the
                // record is refused, so it waits for a human in Unblock rather than silently.
                tracing::warn!(run = %record.run_id, repo = %record.repo_id, "the run's snapshot names no run branch for this pull_request record; it is refused");
                LandOutcome::Refused {
                    reason: crate::isolate::real::no_run_branch("(none in the run's snapshot)"),
                }
            } else {
                match self.parts.isolator.land(&request).await {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        tracing::warn!(run = %record.run_id, repo = %record.repo_id, %err, "landing failed; the integration record, and this pass's later ones for the same remote, stay pending for the next sweep");
                        unreachable.insert(record.remote.clone());
                        continue;
                    }
                }
            };
            if !self
                .parts
                .store
                .settle_integration(record.run_id, record.repo_id, self.parts.owner, &outcome)
                .await?
            {
                tracing::warn!(run = %record.run_id, repo = %record.repo_id, "the integration record is no longer this owner's to settle; nothing is noted");
                continue;
            }
            settled += 1;
            let Some(item) = reads.item else {
                continue;
            };
            if let std::collections::btree_map::Entry::Vacant(slot) = repos.entry(record.project_id)
            {
                // C73: an archived repo still prints its name.
                slot.insert(
                    self.parts
                        .store
                        .repos_with_archived(record.project_id)
                        .await?,
                );
            }
            let repo = repos
                .get(&record.project_id)
                .and_then(|rows| rows.iter().find(|row| row.id == record.repo_id))
                .map_or_else(|| record.repo_id.to_string(), |row| row.name.clone());
            let target = &record.target_branch;
            let body = match &outcome {
                LandOutcome::Landed { hash } => format!(
                    "integration landed: repo `{repo}` {target} at {}",
                    land::short_hash(hash)
                ),
                LandOutcome::Pushed { hash } => format!(
                    "integration pushed: repo `{repo}` run branch {} at {}; its pull request \
                     against {target} waits for MOD-134",
                    request.run_branch.as_deref().unwrap_or_default(),
                    land::short_hash(hash)
                ),
                LandOutcome::Refused { reason } => format!(
                    "integration refused for repo `{repo}` ({} to {target}): {reason}; the run's \
                     work has not landed",
                    record.mode
                ),
            };
            self.note(item, body, None, self.now()).await?;
        }
        Ok(settled)
    }

    /// MOD-133 D9: what landing reads of one run: its item, its steps and their commit rows (as
    /// [`Self::close_out_reads`] reads them), and (M3 D5) its snapshot's run branches. A snapshot
    /// that does not decode is warned and read as naming none, which refuses the run's
    /// `pull_request` records ([`Self::land_taken`]) rather than failing the pass. MOD-132 M2 P9:
    /// a driven run also reads each repo's `run_collect` row (the local branch its collect moved)
    /// and its `collect` stage row's tip; a local run reads neither.
    async fn land_reads(&self, run: RunId) -> Result<LandReads, EngineError> {
        let row = self.run(run).await?;
        let run_branches = match Self::snapshot_of(&row) {
            Ok(snapshot) => land::run_branches(&snapshot),
            Err(err) => {
                tracing::warn!(%run, %err, "landing could not read the run's snapshot; it names no run branch");
                BTreeMap::new()
            }
        };
        let steps = self.parts.store.run_steps(run).await?;
        let mut commits = Vec::with_capacity(steps.len());
        for step in &steps {
            commits.push((step.id, self.parts.store.step_commits(step.id).await?));
        }
        let collected = if row.is_driven() {
            let tips: BTreeMap<RepoId, String> = steps
                .iter()
                .filter(|step| {
                    step.role == StepRole::Stage
                        && step.node_key.as_deref() == Some(htui_core::model::COLLECT_KEY)
                })
                .filter_map(|step| commits.iter().find(|(id, _)| *id == step.id))
                .flat_map(|(_, rows)| rows)
                .filter_map(|commit| Some((commit.repo_id, commit.after_hash.clone()?)))
                .collect();
            self.parts
                .store
                .run_collects(run)
                .await?
                .into_iter()
                .map(|collect| {
                    let tip = tips.get(&collect.repo_id).cloned();
                    (
                        collect.repo_id,
                        CollectedRepo {
                            branch: collect.local_branch,
                            tip,
                        },
                    )
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(LandReads {
            run,
            item: row.item_id,
            steps,
            commits,
            run_branches,
            driven: row.is_driven(),
            collected,
        })
    }

    /// Blueprint A-4: one run's recovery failed. Warned, noted on the item, and the lease given
    /// back so any process adopts the run at once. Since plan D139 the release clears the owner,
    /// so that includes this process's next sweep. The sweep goes on. Nothing here raises: a note
    /// or a release that fails is warned too.
    async fn unrecovered(&self, run: &Run, err: &EngineError) -> Next {
        let error = err.to_string();
        tracing::warn!(run = %run.id, %err, "the sweep could not recover an adopted run");
        if let Some(item) = run.item_id {
            let body = format!("sweep could not recover run {}: {error}", run.id);
            if let Err(err) = self.note(item, body, None, self.now()).await {
                tracing::warn!(run = %run.id, %err, "the sweep's note on an unrecovered run failed");
            }
        }
        self.release_lease(run.id).await;
        Next::Error(error)
    }

    /// Plan D117: one adopted run's adjudication, in blueprint A-3's order.
    ///
    /// 1. **The frontiers first** (MOD-138 M3 D6, Q-1), over the rows as adopted: every done
    ///    winner that may not have landed ([`recover::frontiers`]), in topological order, each
    ///    re-reconciled (boxed, D10). A-3 is per node: a successor row that started after the
    ///    winner finished, a `running` one included, keeps it off, so a re-settled winner is never
    ///    merged twice. The first refusal parks the run and the members after it wait for the
    ///    next recovery.
    /// 2. Every `running` step in `(position, attempt, fanout_index)` order (D90-D95). M3 A7:
    ///    with concurrent nodes several rows can be live at the crash, so a park no longer ends
    ///    the adjudication: the first park is kept and the next row is adjudicated over the run
    ///    the recovery parked (its own parks are tolerated, [`WalkScopes::open_recovery`]; a run
    ///    another writer parked is still `StaleWrite`, plan D145). An outcome that ends the run
    ///    stops it: every row still unsettled is cancelled with the cut's note
    ///    ([`Self::cancel_unsettled`]) and that end is the answer. Otherwise the first park is.
    ///    MOD-139 M2 D14, per role: a stage row is skipped; a planner row is admitted on the same
    ///    row ([`Self::admit_parts`]: admission never ran, so no attempt is spent); a part is
    ///    [`recover::StepKind::Part`] in [`Self::recover_step`], never landed.
    /// 3. The run's status re-derived from its steps (D96): a waiting step under a `running` run
    ///    completes the park. A rejection handed back beside it, or beside an A7 recovery's
    ///    interrupted park (R1), (`Tails::HandBack`) is finished
    ///    first, as the in-process answer's tail finishes it: an end cancels the waiting rows,
    ///    and a loop that resumed is walked ([`Next::Walk`]) before anything re-parks.
    /// 4. A `failed` latest step under a `running` run is finished as unfinished gate work
    ///    (D131, [`Self::settle_failed`]); an end cancels every unsettled row with the cut's note
    ///    (MOD-139 M2 F-1: the parts an exhausted divided step never started).
    ///
    /// An `interrupt_step` that answers `Ok(false)` found the step moved by another writer; that
    /// step is skipped and step 3 re-derives.
    async fn recover_run(&self, run: &Run) -> Result<Next, EngineError> {
        let snapshot = Self::snapshot_of(run)?;
        let item = Self::item_of(run)?;
        let steps = self.parts.store.run_steps(run.id).await?;
        let _scope = self.walks.open_recovery(run.id);
        let mut parked: Option<Next> = None;

        for winner in recover::frontiers(&snapshot, &steps) {
            let Some(row) = steps.iter().find(|step| step.id == winner) else {
                continue;
            };
            let siblings = Self::siblings(&group_at(&steps, row.position, row.attempt), winner);
            if let Some(rest) = Box::pin(self.reconcile_done_step(run, row, &siblings)).await? {
                self.walks.mark_parked(run.id);
                parked = Some(Next::Parked(rest));
                break;
            }
        }

        for step in steps
            .iter()
            .filter(|step| step.status == StepStatus::Running)
        {
            // MOD-139 M2 D14: htui's own stage rows are not the walk's to recover. MOD-143 S12: a
            // running subgraph row runs no session, so nothing died with the process; the walk
            // re-drives it (`Cursor::Children`), and it is never interrupted.
            if matches!(step.role, StepRole::Stage | StepRole::Subgraph) {
                continue;
            }
            let phase = Self::node_at(run.id, &snapshot, &steps, step)?;
            // MOD-139 M2 D14: a `running` planner is a crash before admission, which never ran:
            // it is admitted now on the same row (no new row, no `interrupt_step`, no attempt
            // spent). Boxed, the stack rule.
            let recovered = if step.role == StepRole::Planner {
                Box::pin(self.admit_parts(run, &snapshot, &phase, step))
                    .await?
                    .map(Self::landed)
            } else {
                self.recover_step(run, &snapshot, &phase, item, step)
                    .await?
            };
            match recovered {
                None => {}
                Some(Next::Finished(rest)) => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(step.position))).await?;
                    return Ok(Next::Finished(rest));
                }
                Some(next) => {
                    self.walks.mark_parked(run.id);
                    parked.get_or_insert(next);
                }
            }
        }
        if let Some(next) = parked {
            return Ok(next);
        }

        let row = self.run(run.id).await?;
        let steps = self.parts.store.run_steps(run.id).await?;
        // MOD-138 M3 T4 (T3 repair 2's hand-back twin): a rejection a `worker` box's answer
        // handed back while a sibling's step still waits. The in-process tail finishes it
        // (`after_rejection`) before anything re-parks, so this does too, before D96: a
        // rejection that ends the run cancels the waiting rows with the cut's note, and a loop
        // that resumed is the walk's (T4 repair 2), as the tail's `run_to_rest`: the walk runs
        // the loop target and re-parks over the other step (A6), where D96 would re-park over an
        // unwalked loop. A linear run never has a waiting row beside its rejected one, and D131
        // below finishes that as ever.
        //
        // MOD-138 M3 R1 (review finding 6): a waiting step is also an A7 recovery's park, the
        // latest row of a reached node `failed` as interrupted (D94, D93) with no gate answer.
        // Otherwise D131 below reads the lower-position interrupted row first and re-parks on it,
        // where the in-process answer ends the run.
        let ready = crate::walk::ready(&snapshot, &steps);
        let interrupted_park = |at: &Cursor| {
            matches!(at, Cursor::Rest { step, status: StepStatus::Failed }
            if steps.iter().any(|row| {
                row.id == *step
                    && row.gate_outcome.is_none()
                    && row
                        .gate_note
                        .as_deref()
                        .is_some_and(|note| note.starts_with(INTERRUPTED))
            }))
        };
        if row.status == RunStatus::Running
            && (steps
                .iter()
                .any(|step| step.status == StepStatus::AwaitingApproval)
                || ready.iter().any(interrupted_park))
            && let Some(rejected) = ready
                .iter()
                .find_map(|at| crashed_rejection(at, &steps))
                .cloned()
        {
            match Box::pin(self.settle_failed(&row, &snapshot, &rejected)).await? {
                Some(rest) if rest.run.is_terminal() => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(rejected.position))).await?;
                    return Ok(Next::Finished(rest));
                }
                Some(rest) => return Ok(Self::landed(rest)),
                None => return Ok(Next::Walk),
            }
        }
        // MOD-132 M3 R1: a `collect` stage row `awaiting_approval` under a `running` run is no
        // gate's half-written park (`park_step` parks both rows at once) but a collect that died
        // after its unpark. The walk finishes it (`arrive_at_collect`: every repo home ends the
        // run, else it parks again); a park here would leave it waiting, since `run_resumable`
        // refuses a run parked at collect.
        if row.status == RunStatus::Running
            && !steps.iter().any(|step| step.status == StepStatus::Running)
            && steps.iter().any(|step| {
                step.status == StepStatus::AwaitingApproval
                    && !step.is_stage(htui_core::model::COLLECT_KEY)
            })
        {
            // D96: `gate::park`'s run write, the step's having landed before the crash.
            let now = self.now();
            self.move_run(run.id, RunStatus::Running, RunStatus::AwaitingApproval, now)
                .await?;
            let row = self.run(run.id).await?;
            return Ok(Next::Parked(self.resting(&row).await?));
        }
        // Plan D131: a `failed` latest step under a `running` run is a failure whose next write
        // (`admit`, the park, `finish_run`) a crash cut off; the walk would only rest on it.
        if row.status == RunStatus::Running
            && let Cursor::Rest {
                step,
                status: StepStatus::Failed,
            } = cursor(&snapshot, &steps)
            && let Some(failed) = steps.iter().find(|candidate| candidate.id == step)
        {
            // MOD-139 M2 T4 (ruling F-1): a part recovery failed `interrupted` with no attempt
            // left exhausts the divided step here, beside siblings the parts round never started.
            // An end cancels every unsettled row with the cut's note, as the rejection branch
            // above does; a linear run has none and the cut moves nothing.
            return match Box::pin(self.settle_failed(&row, &snapshot, failed)).await? {
                Some(rest) if rest.run.is_terminal() => {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(failed.position))).await?;
                    Ok(Next::Finished(rest))
                }
                Some(rest) => Ok(Self::landed(rest)),
                None => Ok(Next::Walk),
            };
        }
        Ok(Next::Walk)
    }

    /// D90-D95 for one `running` step. `Some(next)` ends the run's recovery; `None` goes on.
    async fn recover_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        item: ItemId,
        step: &RunStep,
    ) -> Result<Option<Next>, EngineError> {
        let now = self.now();
        let kind = StepKind::of(step, phase);
        if kind == StepKind::Judge {
            // D95: never re-judged; the walk's `Select` arm re-parks the slot for a human with
            // this `gate_note` as the reason (M4 D59).
            self.parts
                .store
                .interrupt_step(step.id, INTERRUPTED, now)
                .await?;
            return Ok(None);
        }
        let trees = self.parts.store.step_trees(step.id).await?;
        let commits = self.parts.store.step_commits(step.id).await?;
        let output = self.output_of(item, phase, step.id).await?;
        let command_runs = self.parts.store.command_runs(step.id).await?;
        // MOD-145 P16: a folder writes no commit row, so only the scope's git repos can prove a
        // capture landed; a folder-only scope is vacuous, as an empty one is.
        let folders: BTreeSet<RepoId> = self
            .parts
            .store
            .repos_with_archived(run.project_id)
            .await?
            .into_iter()
            .filter(|repo| !repo.vcs.is_git())
            .map(|repo| repo.id)
            .collect();
        let git_scope: Vec<RepoId> = run
            .repo_scope
            .iter()
            .filter(|repo| !folders.contains(repo))
            .copied()
            .collect();
        let (_, adjudication) = recover::classify(
            step,
            phase,
            &git_scope,
            &trees,
            &commits,
            output.is_some(),
            &command_runs,
        );
        match (kind, adjudication) {
            (
                StepKind::Candidate,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                // M4 D48's candidate settle: the verify is recorded, not applied.
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                Ok(None)
            }
            (StepKind::Candidate, Adjudication::Reset | Adjudication::NeverReset { .. }) => {
                // D95: no reset and no park; the group routes over its survivors.
                self.parts
                    .store
                    .interrupt_step(step.id, INTERRUPTED, now)
                    .await?;
                Ok(None)
            }
            // MOD-139 M2 D14: a part, before the `(_, …)` arms that would land it (blueprint
            // G-6). Finished, it is `done` with its settle columns and never landed (D4: no gate,
            // no landing); unfinished, its trees are reset and it fails `interrupted`, which the
            // next parts round retries (or, out of attempts, the divided step fails, ruling F-1);
            // a tree that must not be reset parks the run (D93).
            (StepKind::Part, Adjudication::Finished { .. }) => {
                self.finish_recovered(step, None, None, now).await?;
                self.move_step(run.id, step.id, StepStatus::Running, StepStatus::Done, now)
                    .await?;
                Ok(None)
            }
            (StepKind::Part, Adjudication::Reset) => {
                self.reset_part(run, phase, step, &trees).await
            }
            (StepKind::Part, Adjudication::NeverReset { .. }) => {
                self.never_reset(run, phase, step, &trees, &[], DIRTY_AT_START)
                    .await
            }
            // MOD-139 M3 D8: a finished integrate, before the `(_, Finished)` arm that would land
            // it unchecked (M2 G-6's lesson): its post-check over the recorded commits feeds the
            // re-settle, so an unmerged part fails it rather than lands it. Each await boxed (the
            // stack rule). Reset and NeverReset stay on the plain arms.
            //
            // MOD-139 M3 R1 (ruling R-6): an isolator or snapshot error reading the stage or the
            // post-check fails the step and the run as the walk's `fail_hard` does (D3: no
            // retry). Propagated, it would note the item, release the lease and fail every later
            // sweep's adoption again. A store, lease or stale error still propagates (A-4's
            // transient class).
            (
                StepKind::Integrate,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                let read = match Box::pin(self.integrate_stage(run, snapshot, phase)).await {
                    Ok(stage) => Box::pin(self.unmerged_keys(step, &stage, &trees, &commits)).await,
                    Err(err) => Err(err),
                };
                let parts = match read {
                    Ok(parts) => parts,
                    Err(err @ (EngineError::Isolate(_) | EngineError::Snapshot { .. })) => {
                        let reason = failure_text(&phase.name, &err);
                        if !Box::pin(self.fail_hard(run, step, &reason)).await? {
                            return Ok(None);
                        }
                        return Ok(Some(Next::Finished(Rest {
                            run: RunStatus::Failed,
                            position: Some(phase.position),
                            failure: None,
                        })));
                    }
                    Err(err) => return Err(err),
                };
                let settled = recover::resettle(
                    output.as_ref(),
                    verify,
                    snapshot.reads_verdict(&phase.name),
                    step.started_at.unwrap_or(now),
                    now,
                    Some(Unmerged {
                        node: crate::divide::divided_name(phase),
                        parts: &parts,
                    }),
                );
                Box::pin(self.land_recovered(run, snapshot, phase, step, settled)).await
            }
            (
                _,
                Adjudication::Finished {
                    verify,
                    verify_exit_code,
                },
            ) => {
                self.finish_recovered(step, verify, verify_exit_code, now)
                    .await?;
                let settled = recover::resettle(
                    output.as_ref(),
                    verify,
                    snapshot.reads_verdict(&phase.name),
                    step.started_at.unwrap_or(now),
                    now,
                    None,
                );
                self.land_recovered(run, snapshot, phase, step, settled)
                    .await
            }
            (_, Adjudication::Reset) => {
                self.reset_interrupted(run, snapshot, phase, step, &trees)
                    .await
            }
            (_, Adjudication::NeverReset { .. }) => {
                self.never_reset(run, phase, step, &trees, &[], DIRTY_AT_START)
                    .await
            }
        }
    }

    /// D90: a finished step's settle columns, written only when the crash beat `finish_step`.
    async fn finish_recovered(
        &self,
        step: &RunStep,
        verify: Option<VerifyOutcome>,
        verify_exit_code: Option<i32>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        if step.finished_at.is_some() {
            return Ok(());
        }
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    usage: None,
                    trim_record: None,
                    verify_outcome: verify,
                    verify_exit_code,
                    finished_at: now,
                },
            )
            .await?;
        Ok(())
    }

    /// D91: the re-settled step through the gate table, exactly the tail of `walk_live_step`.
    async fn land_recovered(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: &RunStep,
        settled: Settle,
    ) -> Result<Option<Next>, EngineError> {
        let row = self.run(run.id).await?;
        let ctx = self.gate_context(&row, snapshot);
        match gate::apply(&ctx, step, phase, settled).await? {
            Landing::Advance => {
                let step = self.step(run.id, step.id).await?;
                Ok(self
                    .reconcile_done_step(&row, &step, &[])
                    .await?
                    .map(Next::Parked))
            }
            // Plan D135: the retired review is not merged; the sweep hands the run to the walk.
            Landing::Retired => Ok(None),
            // MOD-139 M2 (P-6): a `Landing::Retry` position is a node's, by construction.
            Landing::Retry { position, attempt } => {
                let phase = Self::phase_at(run.id, snapshot, position)?;
                Ok(self
                    .admit(&row, snapshot, &phase, attempt)
                    .await?
                    .map(Self::landed))
            }
            Landing::Rest(rest) => {
                if rest.run.is_terminal() {
                    self.cleanup_walk(run.id).await?;
                }
                Ok(Some(Self::landed(rest)))
            }
        }
    }

    /// A rest the sweep reached: [`Next::Finished`] when terminal, else [`Next::Parked`].
    fn landed(rest: Rest) -> Next {
        if rest.run.is_terminal() {
            Next::Finished(rest)
        } else {
            Next::Parked(rest)
        }
    }

    /// D92: an unfinished step whose trees are resettable. The isolator resets them (all or
    /// nothing, D99), the step fails `interrupted`, and the next attempt is admitted while the
    /// budget holds — else the run parks (D94). A refusal or an error from the reset is D93's
    /// path with its text as the reason.
    async fn reset_interrupted(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
    ) -> Result<Option<Next>, EngineError> {
        let report = match self.place_of(run).await?.trees.reset(step.id, trees).await {
            Ok(report) if report.refused.is_empty() => report,
            Ok(report) => {
                let reason = report
                    .refused
                    .iter()
                    .map(|(_, refusal)| refusal.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return self
                    .never_reset(run, phase, step, trees, &report.labelled, &reason)
                    .await;
            }
            Err(err) => {
                return self
                    .never_reset(run, phase, step, trees, &[], &err.to_string())
                    .await;
            }
        };
        let now = self.now();
        if !self
            .parts
            .store
            .interrupt_step(step.id, INTERRUPTED, now)
            .await?
        {
            return Ok(None);
        }
        let listed = trees_text(step.id, trees, &report.labelled);
        let (name, attempt) = (&phase.name, step.attempt);
        if may_attempt(attempt + 1, phase.retry_limit) {
            if let Some(item) = run.item_id {
                let body = format!(
                    "{INTERRUPTED}: step {} (`{name}` attempt {attempt}) did not finish; trees: \
                     {listed}; retrying as attempt {}",
                    step.id,
                    attempt + 1
                );
                self.note(item, body, Some(step.id), now).await?;
            }
            let row = self.run(run.id).await?;
            return Ok(self
                .admit(&row, snapshot, phase, attempt + 1)
                .await?
                .map(Self::landed));
        }
        let body = spent_note(step, phase, &listed);
        let rest = self.park_interrupted(run, step, phase, true, body).await?;
        Ok(Some(Next::Parked(rest)))
    }

    /// MOD-139 M2 D14: [`Self::reset_interrupted`] for a part. The isolator resets its trees (a
    /// refusal or an error is [`Self::never_reset`]'s park, as there), and the part fails
    /// `interrupted`. Nothing is admitted here: the node's next parts round creates the retry row
    /// (`part_retries`, D6), and a part out of attempts fails the divided step (ruling F-1).
    async fn reset_part(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
    ) -> Result<Option<Next>, EngineError> {
        match self.place_of(run).await?.trees.reset(step.id, trees).await {
            Ok(report) if report.refused.is_empty() => {}
            Ok(report) => {
                let reason = report
                    .refused
                    .iter()
                    .map(|(_, refusal)| refusal.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return self
                    .never_reset(run, node, step, trees, &report.labelled, &reason)
                    .await;
            }
            Err(err) => {
                return self
                    .never_reset(run, node, step, trees, &[], &err.to_string())
                    .await;
            }
        }
        self.parts
            .store
            .interrupt_step(step.id, INTERRUPTED, self.now())
            .await?;
        Ok(None)
    }

    /// D93: a tree that must not be reset is never touched. The step fails `interrupted, tree not
    /// reset`, and the run parks with every tree's path and `before_hash` in the note.
    async fn never_reset(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        step: &RunStep,
        trees: &[RunStepTree],
        labelled: &[(RepoId, String)],
        reason: &str,
    ) -> Result<Option<Next>, EngineError> {
        if !self
            .parts
            .store
            .interrupt_step(step.id, NOT_RESET, self.now())
            .await?
        {
            // Another writer moved the step; D96's re-derivation owns what is left.
            return Ok(None);
        }
        let body = not_reset_note(step, phase, &trees_text(step.id, trees, labelled), reason);
        let rest = self.park_interrupted(run, step, phase, false, body).await?;
        Ok(Some(Next::Parked(rest)))
    }

    /// Plan D131 (review H2): the gate work a crash cut short after `step`, the latest step at
    /// the cursor of a `running` run, was failed — `retry_or_fail`'s and the sweep's
    /// `running -> failed` are each followed by a write (`admit`, the park, `finish_run`) that
    /// the crash never made, and without this the cursor rests on the `failed` row with the run
    /// `running` for ever. What the step's own columns say decides, in this order:
    ///
    /// 1. `gate_outcome = rejected`: a human's (or a review's) rejection, which ends the run or
    ///    runs the node's loop exactly as `answer_gate` does ([`Self::rejection`]). Retrying a
    ///    step a human turned down would be the one wrong answer.
    /// 2. MOD-138 M2 D7 (blueprint F8): a node with a `fails` edge, failed by anything but an
    ///    interruption, runs its `fails` loop: the crash fell between `gate::apply`'s
    ///    `running -> failed` and its `edge_loop`.
    /// 3. `gate_note = interrupted, tree not reset`: D93's park, whatever the budget says; a tree
    ///    the sweep left alone is never walked over.
    /// 4. Budget left: `admit` the next attempt, as `retry_or_fail` and D92 both would have.
    /// 5. `gate_note = interrupted`: D94's out-of-budget park.
    /// 6. Otherwise `finish_run(failed)` and plan D36's cleanup.
    ///
    /// `Some(rest)` is where the run came to rest; `None` means the walk goes on.
    async fn settle_failed(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-143 S12: a `failed` subgraph row whose note is not a `children_failed:` outcome is a
        // refusal whose `block_and_fail` a crash cut off: no `fails` edge and no retry may repeat
        // it, so the run ends with the note, the refusal's sentence.
        if step.role == StepRole::Subgraph
            && step.status == StepStatus::Failed
            && let Some(note) = step
                .gate_note
                .as_deref()
                .filter(|note| !note.is_empty() && !note.starts_with(CHILDREN_FAILED))
        {
            self.block_and_fail_text(run, note, Some(step.id), self.now())
                .await?;
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(step.position),
                failure: None,
            }));
        }
        // MOD-139 M2 D1: the row's node by its role (a part's is its planner's).
        let steps = if step.role == StepRole::Part {
            self.parts.store.run_steps(run.id).await?
        } else {
            Vec::new()
        };
        let phase = Self::node_at(run.id, snapshot, &steps, step)?;
        // MOD-139 M2 D6 (T4): a planner row is its divided step. `done`, it rests `failed` because
        // a part ran out of attempts (`walk::parts_state`); `failed`, it is an admission refusal
        // whose `block_and_fail` a crash cut off, which no `fails` edge and no retry may repeat
        // (every refusal is deterministic, blueprint P-8), so it ends on the last rule below.
        if step.role == StepRole::Planner && step.status == StepStatus::Done {
            return Box::pin(self.settle_exhausted_part(run, snapshot, &phase, step)).await;
        }
        let planner = step.role == StepRole::Planner;
        let now = self.now();
        if step.gate_outcome == Some(GateOutcome::Rejected) {
            return self.rejection(run, snapshot, step, &phase, now).await;
        }
        let note = step.gate_note.as_deref().unwrap_or_default();
        // MOD-138 M2 D7 (blueprint F8): a node with a `fails` edge loops over it, in place of its
        // own `retry_limit`, on a failure of its own; an interrupted step (D92, D93) is a crash,
        // not a failure, and keeps the retry below. A planner's own name sources no `fails` edge
        // (`graph::expand_divide` keeps a divided node's out-edges on its integrate node), and
        // `!planner` keeps it that way should the lookup move to `divide::divided_name`.
        if !planner && !note.starts_with(INTERRUPTED) {
            let fails = crate::walk::Graph::of(snapshot)
                .loop_edge(&phase.name, EdgeKind::Fails)
                .cloned();
            if let Some(edge) = fails {
                return Box::pin(self.loop_over(run.id, snapshot, step, &edge)).await;
            }
        }
        let not_reset = note == NOT_RESET;
        if !planner && !not_reset && may_attempt(step.attempt + 1, phase.retry_limit) {
            return self.admit(run, snapshot, &phase, step.attempt + 1).await;
        }
        if !planner && note.starts_with(INTERRUPTED) {
            let trees = self.parts.store.step_trees(step.id).await?;
            let listed = trees_text(step.id, &trees, &[]);
            let body = if not_reset {
                let reason = if trees.iter().any(|tree| tree.dirty) {
                    DIRTY_AT_START
                } else {
                    PARK_CUT_SHORT
                };
                not_reset_note(step, &phase, &listed, reason)
            } else {
                spent_note(step, &phase, &listed)
            };
            return self
                .park_interrupted(run, step, &phase, !not_reset, body)
                .await
                .map(Some);
        }
        let failure = RunFailure::RetryBudgetSpent {
            phase: phase.name.clone(),
            attempt: step.attempt,
        };
        self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
            .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Some(Rest {
            run: RunStatus::Failed,
            position: Some(step.position),
            failure: Some(failure),
        }))
    }

    /// MOD-139 M2 D6 (T4): `settle_failed` on a `done` planner row whose node rests `failed`: a
    /// part of the planner's latest attempt is out of attempts, so the divided step failed. The
    /// first such part in position order decides (none: the rows moved since the walk read them,
    /// and the walk re-derives). A `fails` edge on the divided node, looked up on its integrate
    /// node's name, loops with the planner row as its source (`gate::edge_loop` retires the
    /// region, the planner's parts and plan with it, D11); otherwise the run fails
    /// `part_exhausted` at the planner's position. The planner is never re-admitted here: a loop's
    /// next planner attempt admits the next revision.
    async fn settle_exhausted_part(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        planner: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let Some(part) = crate::divide::latest_parts(&steps, planner.id)
            .into_iter()
            .find(|part| crate::divide::exhausted(part, node.retry_limit))
        else {
            return Ok(None);
        };
        let divided = crate::divide::divided_name(node);
        let fails = crate::walk::Graph::of(snapshot)
            .loop_edge(divided, EdgeKind::Fails)
            .cloned();
        if let Some(edge) = fails {
            return Box::pin(self.loop_over(run.id, snapshot, planner, &edge)).await;
        }
        let failure = RunFailure::PartExhausted {
            node: divided.to_owned(),
            part: part
                .node_key
                .as_deref()
                .and_then(crate::divide::part_key)
                .unwrap_or_default()
                .to_owned(),
            attempts: part.attempt,
        };
        self.end_run(
            run.id,
            RunStatus::Failed,
            Some(&failure.to_string()),
            self.now(),
        )
        .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Some(Rest {
            run: RunStatus::Failed,
            position: Some(planner.position),
            failure: Some(failure),
        }))
    }

    /// Plan D94: park a run whose `step` the sweep already failed — `park_run`'s order: the run
    /// `running -> awaiting_approval`, then the note (MOD-144: the item is not written).
    /// `run.failure` stays NULL (R-3); the typed reason is the [`Rest`]'s.
    async fn park_interrupted(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
        reset: bool,
        note: String,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        // MOD-138 M3 F6: a sibling may have parked the run first.
        self.park_the_run(run.id, now).await?;
        if let Some(item) = run.item_id {
            self.note(item, note, Some(step.id), now).await?;
        }
        // MOD-139 M2 (T4 repair 2): a part's park stands on its divided node, the planner's
        // position (`status::position_of`), and names the part, never the planner node.
        let position = if step.role == StepRole::Part {
            phase.position
        } else {
            step.position
        };
        Ok(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(position),
            failure: Some(RunFailure::Interrupted {
                phase: interrupted_name(step, phase).to_owned(),
                reset,
            }),
        })
    }

    // -- the walk ------------------------------------------------------------------------------

    /// Stages 1–6 per position until the run rests: parked, terminal, or refused.
    ///
    /// Every iteration re-reads the run, its snapshot and its steps (plan D16). That is more store
    /// reads than a cached walk would make and it is the point: there is no cursor to be stale, so
    /// a row another process moved is seen on the next pass rather than overwritten.
    ///
    /// Call only under `walk_leased`: its step writes carry this process's lease
    /// (`StepFence::Lease(parts.owner)`, MOD-41 plan D2), so a walk without that lease meets
    /// [`StoreError::Fenced`] at its first prompt, tree or commit write.
    ///
    /// # Errors
    /// Every [`EngineError`].
    pub async fn run_to_rest(&self, run: RunId) -> Result<Rest, EngineError> {
        let _scope = self.walks.open(run);
        // MOD-132 M2 P6: a driven run's prepare stage, before its first node and on every walk
        // after (claim, resume, recovery, a gate answer); a no-op once its row is `done`.
        if let Some(rest) = Box::pin(self.prepare_stage(run)).await? {
            return Ok(rest);
        }
        // MOD-117 M3 D9: a running local run's components up before its first step, once per
        // walk's secrets; a refusal ends the run and settles what a resumed walk left. R-D2: a
        // passing failure ends the walk, not the run: `ComponentsUnavailable`, which the
        // runtime's back-off resumes, with nothing cancelled or cleaned up. A driven run starts
        // none here, and its walk is still refused over another project's bound layer (B-L1).
        // Scoped, so the row is not held across the walk below.
        {
            let row = self.run(run).await?;
            if row.status == RunStatus::Running {
                if row.is_driven() {
                    Box::pin(self.warn_driven_components(&row)).await;
                }
                match Box::pin(self.components_ready(&row)).await? {
                    Ok(()) => {}
                    Err(crate::components::BringUpError::Refused(sentence)) => {
                        return Box::pin(self.components_refusal(&row, &sentence)).await;
                    }
                    Err(crate::components::BringUpError::Unavailable(reason)) => {
                        return Err(EngineError::ComponentsUnavailable { run, reason });
                    }
                }
            }
        }
        // The run's own control, watched for a cancel to forward into the walk (F18). One for the
        // walk: a fresh lookup per wake would read a cancel already seen as a change again.
        let mut watched = (self.parts.control)(run);
        let mut flights: BTreeMap<i32, schedule::Flight> = BTreeMap::new();
        let mut in_flight = futures::stream::FuturesUnordered::new();
        let mut end = WalkEnd::default();
        let mut passes = 0_u32;
        loop {
            self.walks.forward(run, &watched);
            self.walks.forward(run, &(self.parts.control)(run));
            // MOD-164 F1: a capture cut the walk from inside a node future (the run's outcome is
            // decided); the futures in flight drain, and nothing more is admitted.
            if self.walks.is_cut(run) {
                end.drained = true;
            }
            if end.admits() {
                passes += 1;
                let siblings = !flights.is_empty();
                if passes > MAX_ITERATIONS {
                    end.error(
                        EngineError::Stalled {
                            run,
                            passes: MAX_ITERATIONS,
                        },
                        run,
                    );
                    end.end_at(None, siblings, &self.walks, run);
                } else {
                    // F17: a scheduler read that fails with futures in flight ends the walk like
                    // a future's error: cut, await, raise.
                    match Box::pin(self.pass(run, &flights, &mut end)).await {
                        Ok(Pass::Finished) => {
                            // MOD-132 M2 P8: a driven run waits at its collect stage instead.
                            let row = self.run(run).await?;
                            if row.is_driven() {
                                return Box::pin(self.arrive_at_collect(&row)).await;
                            }
                            let now = self.now();
                            self.end_run(run, RunStatus::Done, None, now).await?;
                            self.cleanup_walk(run).await?;
                            // MOD-133 D9: the run's integration records, landed now; a failure
                            // is the sweep's to retry and never turns a finished walk into an
                            // error.
                            if let Err(err) = Box::pin(self.land(Some(run))).await {
                                tracing::warn!(%run, %err, "landing the finished run failed; the sweep retries it");
                            }
                            return Ok(Rest {
                                run: RunStatus::Done,
                                position: None,
                                failure: None,
                            });
                        }
                        // V20, A6: a `running` run over a parked step, nothing in flight.
                        Ok(Pass::RePark) => {
                            self.park_the_run(run, self.now()).await?;
                            return self.resting(&self.run(run).await?).await;
                        }
                        Ok(Pass::Rest(row)) => return self.resting(&row).await,
                        Ok(Pass::Admit {
                            row,
                            snapshot,
                            steps,
                            admitted,
                        }) => {
                            for (cursor, position, flight) in admitted {
                                flights.insert(position, flight);
                                // D10: every node future boxed at its push.
                                in_flight.push(Box::pin(self.drive_node(
                                    row.clone(),
                                    Arc::clone(&snapshot),
                                    Arc::clone(&steps),
                                    cursor,
                                    position,
                                )));
                            }
                            self.walks.set_in_flight(run, flights.len());
                            end.concurrent |= flights.len() > 1;
                        }
                        Ok(Pass::Wait) => {}
                        Err(err) if !siblings => return Err(err),
                        Err(err) => {
                            end.error(err, run);
                            end.end_at(None, siblings, &self.walks, run);
                        }
                    }
                }
            }
            if in_flight.is_empty() {
                let rest = Box::pin(self.settle_walk(run, end)).await?;
                // MOD-143 S12: a subgraph node's rest is a park the store writes `waiting`.
                if rest.run == RunStatus::Waiting {
                    return Box::pin(self.wait_the_run(run, rest)).await;
                }
                return Ok(rest);
            }
            tokio::select! {
                biased;
                // F18: a run cancel is forwarded at the loop's top; admission is unchanged.
                () = watched.changed() => {}
                Some((position, out)) = futures::StreamExt::next(&mut in_flight) => {
                    flights.remove(&position);
                    self.walks.set_in_flight(run, flights.len());
                    let siblings = !flights.is_empty();
                    match out {
                        Ok(None) => {}
                        Ok(Some(rest)) if rest.run.is_terminal() => {
                            if let Some(rest) =
                                end.terminal_at(rest, position, siblings, &self.walks, run)
                            {
                                tracing::warn!(%run, position, ?rest, "a further terminal rest is dropped; the first ended the run");
                            }
                        }
                        // D3: a park drains the walk; `admits` turns false.
                        Ok(Some(rest)) => {
                            self.walks.mark_parked(run);
                            if end.park.is_none() {
                                end.park = Some(rest);
                            }
                        }
                        Err(err) => {
                            end.error(err, run);
                            end.end_at(Some(position), siblings, &self.walks, run);
                        }
                    }
                }
            }
        }
    }

    /// One reading pass of [`Self::run_to_rest`] (blueprint §3.4): the run, its snapshot and its
    /// steps, `ready_masked` over the positions in flight, and [`schedule::plan_pass`].
    async fn pass(
        &self,
        run: RunId,
        flights: &BTreeMap<i32, schedule::Flight>,
        end: &mut WalkEnd,
    ) -> Result<Pass, EngineError> {
        let row = self.run(run).await?;
        match row.status {
            RunStatus::Running => {}
            // A `queued` run has not been claimed, and claiming is `claim_run`'s (plan D6).
            RunStatus::Queued if flights.is_empty() => {
                return Err(EngineError::RunStatus {
                    run,
                    status: row.status,
                    expected: "running",
                });
            }
            // MOD-125 D2: a `stopped` run is at rest like a parked one; `resting` writes
            // nothing and answers `Rest { run: Stopped, .. }`, which no caller cleans up.
            _ if flights.is_empty() => return Ok(Pass::Rest(row)),
            // F21: another writer moved the run under live futures; they run on, and nothing
            // more is admitted.
            _ => {
                end.drained = true;
                end.concurrent = true;
                return Ok(Pass::Wait);
            }
        }
        let snapshot = Arc::new(Self::snapshot_of(&row)?);
        let steps: Arc<[RunStep]> = self.parts.store.run_steps(run).await?.into();
        let cursors =
            crate::walk::ready_masked(&snapshot, &steps, &flights.keys().copied().collect());
        Ok(
            match schedule::plan_pass(&snapshot, &steps, row.status, &cursors, flights) {
                schedule::PassPlan::Admit(admitted) => Pass::Admit {
                    row,
                    snapshot,
                    steps,
                    admitted,
                },
                schedule::PassPlan::Wait => Pass::Wait,
                schedule::PassPlan::Finished => Pass::Finished,
                schedule::PassPlan::RePark => Pass::RePark,
                schedule::PassPlan::Rest => Pass::Rest(row),
            },
        )
    }

    /// D1 (blueprint F1): one node's future, the unit `run_to_rest` keeps in flight. Its inputs
    /// are owned, so it borrows `&self` only; every one is boxed at its push (D10).
    async fn drive_node(
        &self,
        row: Run,
        snapshot: Arc<GraphSnapshot>,
        steps: Arc<[RunStep]>,
        cursor: Cursor,
        position: i32,
    ) -> (i32, Result<Option<Rest>, EngineError>) {
        (
            position,
            self.drive_cursor(&row, &snapshot, &steps, cursor).await,
        )
    }

    /// D1: the serial walk's `match` arm for `cursor`, moved unchanged. A step the pass's rows do
    /// not hold answers `Ok(None)`, the serial walk's `continue`: the next pass re-derives.
    /// `Finished` and a non-`failed` `Rest` never reach here ([`schedule::plan_pass`] answers
    /// them).
    async fn drive_cursor(
        &self,
        row: &Run,
        snapshot: &GraphSnapshot,
        steps: &[RunStep],
        cursor: Cursor,
    ) -> Result<Option<Rest>, EngineError> {
        let run = row.id;
        let find = |step: StepId| steps.iter().find(|candidate| candidate.id == step).cloned();
        match cursor {
            // Plan D131: a `failed` latest step under a `running` run is gate work a crash
            // cut short, not a rest.
            Cursor::Rest {
                step,
                status: StepStatus::Failed,
            } => match find(step) {
                Some(step) => self.settle_failed(row, snapshot, &step).await,
                None => Ok(None),
            },
            Cursor::Create { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.admit(row, snapshot, &phase, attempt).await
            }
            Cursor::Fan { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.drive_group(row, snapshot, &phase, attempt).await
            }
            Cursor::Select { position, attempt } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                self.select_stage(row, snapshot, &phase, attempt).await
            }
            // MOD-125 M3 D4: a stopped step resumes as a pending one runs; `walk_step` and
            // `admit_planner` move it from the status it holds.
            Cursor::Run(step) | Cursor::Resume(step) => match find(step) {
                // MOD-139 M2 D1, D2: a row maps to its node by role; a planner node runs admission,
                // not a session (boxed, the stack rule).
                Some(step) => {
                    let phase = Self::node_at(run, snapshot, steps, &step)?;
                    match phase.role {
                        NodeRole::Planner => {
                            Box::pin(self.admit_planner(row, snapshot, &phase, step)).await
                        }
                        // MOD-139 M3 D1: integrate is a session step on the plain path, its
                        // hooks inside `walk_live_step`.
                        NodeRole::Integrate | NodeRole::Step => {
                            self.walk_step(row, snapshot, step, &phase).await
                        }
                        // MOD-143 S12: a guard. `walk::node_state` names a subgraph row by
                        // `Cursor::Children` only, never by `Run` or `Resume`.
                        NodeRole::Subgraph => Err(StoreError::Constraint(
                            "a subgraph row is driven by its children, never as a session".into(),
                        )
                        .into()),
                    }
                }
                None => Ok(None),
            },
            // MOD-138 M2 D6, D7: writes the engine owes, which `ready` orders first (blueprint
            // A6). No lifted graph yields either (the parity oracle in `walk.rs`). Both are
            // boxed (D12): this frame sits under `settle_failed` and `walk_resumed_from`.
            Cursor::Decide { step } => match find(step) {
                Some(step) => Box::pin(self.decide(row, snapshot, &step)).await,
                None => Ok(None),
            },
            Cursor::Loop { step, to } => match find(step) {
                Some(step) => Box::pin(self.loop_back(run, snapshot, &step, &to)).await,
                None => Ok(None),
            },
            // MOD-139 M2 D4: one future drives a divided node's parts round (boxed, the stack rule).
            Cursor::Parts { position } => {
                let phase = Self::phase_at(run, snapshot, position)?;
                Box::pin(self.drive_parts(row, snapshot, &phase)).await
            }
            // MOD-143 S12: a subgraph node's children (boxed, the stack rule).
            Cursor::Children { step } => match find(step) {
                Some(step) => {
                    let phase = Self::node_at(run, snapshot, steps, &step)?;
                    Box::pin(self.drive_children(row, snapshot, &phase, step)).await
                }
                None => Ok(None),
            },
            Cursor::Rest { .. } | Cursor::Finished => {
                debug_assert!(false, "plan_pass answers {cursor:?} itself");
                Ok(None)
            }
        }
    }

    /// Blueprint §3.6: how a walk ends once nothing is in flight and nothing more is admitted.
    ///
    /// 1. A fenced error is raised, nothing else written (`heartbeaten` makes it `LeaseLost`).
    /// 2. A cleanup a terminal path deferred (A4) runs.
    /// 3. A run cancel (the run's own control, not the walk's cut) raises `Cancelled`: I-6 writes
    ///    nothing, and `cancel_leased` owns the rows.
    /// 4. The cut writes: when the run (re-read) is terminal and the walk was cut, parked, or
    ///    ever had two futures in flight or drained ([`WalkEnd::concurrent`], T3 repair 1), every
    ///    unsettled row of the run is `cancelled` with a note naming the node that ended it. Keyed
    ///    on the row, not on a terminal rest: a node that ends the run and then answers an error
    ///    still leaves its cut siblings' rows to this step. A linear walk never reaches them.
    /// 5. The first terminal rest, else the first error, else the first park's rest, exactly as
    ///    its future answered it (A11). Later errors were logged and dropped.
    ///
    /// MOD-138 M3 R1 (review finding 3): steps 2 and 4 are best-effort. A store error in the owed
    /// cleanup's reads does not stop the cut writes, and one cut write's error does not stop the
    /// next ([`Self::cancel_unsettled`]); each is warned, and the first is raised once both ran.
    /// Rows a failure still strands under the terminal run are settled by the manual `Cleanup`
    /// retry ([`Self::cleanup_run`], R-25).
    async fn settle_walk(&self, run: RunId, end: WalkEnd) -> Result<Rest, EngineError> {
        if let Some(fenced) = end.fenced {
            return Err(fenced);
        }
        let mut failed: Option<EngineError> = None;
        if self.walks.take_cleanup_owed(run)
            && let Err(err) = self.cleanup_now(run).await
        {
            tracing::warn!(%run, %err, "the walk's owed cleanup failed; the cut writes still run, and the manual Cleanup retries both (R-25)");
            failed = Some(err);
        }
        if end.terminal.is_none()
            && end.cancelled.is_some()
            && (self.parts.control)(run).signal().is_cancel()
        {
            return Err(failed
                .or(end.cancelled)
                .unwrap_or(EngineError::Cancelled { run }));
        }
        if end.cut || end.park.is_some() || end.concurrent {
            match self.run(run).await {
                Ok(row) if row.status.is_terminal() => {
                    if let Err(err) = Box::pin(self.cancel_unsettled(&row, end.ender)).await {
                        failed.get_or_insert(err);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%run, %err, "the cut could not read its run; the manual Cleanup settles its rows (R-25)");
                    failed.get_or_insert(err);
                }
            }
        }
        if let Some(err) = failed {
            return Err(err);
        }
        if let Some(terminal) = end.terminal {
            return Ok(terminal);
        }
        if let Some(err) = end.error.or(end.cancelled) {
            return Err(err);
        }
        match end.park {
            Some(park) => Ok(park),
            None => self.resting(&self.run(run).await?).await,
        }
    }

    /// Blueprint §3.6 step 4, `cancel_leased`'s loop narrowed to unsettled rows: every row of the
    /// ended `run` at `pending`, `running` or `awaiting_approval` moves to `cancelled` (a row
    /// another writer moved first is skipped), and each moved row gets one note naming the node
    /// at `ender` that ended the run. A `failed` row keeps its failure.
    ///
    /// MOD-138 M3 R1 (review finding 3): best-effort past its one read. A row whose move or note
    /// fails is warned and the loop goes on, so one store error strands no other row; the first
    /// error is raised after the loop, and the manual `Cleanup` ([`Self::cleanup_run`]) retries.
    /// The snapshot only names the ender: one that does not decode (or no `ender` at all, the
    /// manual `Cleanup`'s case) names "an earlier node", and refuses nothing.
    async fn cancel_unsettled(&self, run: &Run, ender: Option<i32>) -> Result<(), EngineError> {
        let ender = ender
            .and_then(|position| match Self::snapshot_of(run) {
                Ok(snapshot) => snapshot
                    .phases
                    .into_iter()
                    .find(|phase| phase.position == position)
                    // MOD-139 M2 (P-19): a planner ender is named by its divided node.
                    .map(|phase| crate::divide::divided_name(&phase).to_owned()),
                Err(err) => {
                    tracing::warn!(run = %run.id, %err, "the cut cannot read the run's snapshot to name its ender");
                    None
                }
            })
            .map_or_else(|| "an earlier node".to_owned(), |name| format!("`{name}`"));
        let now = self.now();
        let mut failed: Option<EngineError> = None;
        for step in self.parts.store.run_steps(run.id).await? {
            // MOD-139 M2 (P-19): htui's own stage rows are not the walk's to cut. MOD-164 D11:
            // but a `capture` row left `pending` or `running` is cancelled with its siblings (so
            // is MOD-166 M2's `revalidate` row), and so (MOD-132 M2 P9) are a driven run's
            // `prepare` and `collect` rows.
            if (step.role == StepRole::Stage
                && !matches!(
                    step.node_key.as_deref(),
                    Some(
                        htui_core::model::CAPTURE_KEY
                            | htui_core::model::REVALIDATE_KEY
                            | htui_core::model::PREPARE_KEY
                            | htui_core::model::COLLECT_KEY
                    )
                ))
                || !matches!(
                    step.status,
                    StepStatus::Pending | StepStatus::Running | StepStatus::AwaitingApproval
                )
            {
                continue;
            }
            match self
                .parts
                .store
                .transition_step(step.id, step.status, StepStatus::Cancelled, now)
                .await
            {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    let err = EngineError::from(err);
                    tracing::warn!(run = %run.id, step = %step.id, %err, "a cut row was not cancelled; the manual Cleanup retries it (R-25)");
                    failed.get_or_insert(err);
                    continue;
                }
            }
            if let Some(item) = run.item_id
                && let Err(err) = self
                    .note(
                        item,
                        format!(
                            "step `{}` attempt {} cancelled: the run ended at {ender}",
                            step.phase_name, step.attempt
                        ),
                        Some(step.id),
                        now,
                    )
                    .await
            {
                tracing::warn!(run = %run.id, step = %step.id, %err, "a cut row's note was not written");
                failed.get_or_insert(err);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// ANA-2 §12 criterion 3 (`docs/ANA-2.md:2090`): what §4.9's sweep does before it advances a
    /// run it did not start.
    ///
    /// MOD-138 D5 splits on the snapshot's `v`. A **v2** run is pinned: its [`graph::topology_v2`]
    /// is recomputed from the snapshot's own phases and edges, and the live graph is never read;
    /// a recomputed digest that differs from the stored one is [`Resume::SnapshotTampered`].
    ///
    /// A **v1** run re-resolves the item's **live** graph and compares its phases on the v1
    /// phase-only digest with the run's own (MOD-138 M2 D11, blueprint A6): a v1 run walks its
    /// lift, which its phases alone decide, so the live graph's edges are not compared, whether
    /// it resolves or is refused once its phases are built (D9's validator, a divide or palette
    /// node). On a mismatch the walk is not advanced and an `item_note` records both digests;
    /// invariant 2 means the run *could* keep walking its snapshot, and §4.9 says the divergence
    /// is a human's decision rather than the engine's. One refused before any phase could be built
    /// is a mismatch.
    ///
    /// A v1 run's live graph that **refuses to resolve** for a reason that is a rule about starting a run —
    /// a cap an app setting lowered since (plan D63), a phase fanned out where it may not (D64,
    /// ANA-2 §4.6), a phase left with no candidate (§4.1 rung 4), a `touched_paths` entry naming a
    /// repo the project does not carry (plan D81) — has no topology to compare.
    /// That is not this run's business: invariant 2 says it walks its snapshot, so an `item_note`
    /// says the live graph could not be compared and the walk runs. Every other resolution error
    /// is raised.
    ///
    /// **The lease is taken first** (blueprint A-1): for a run the sweep adopted it is a renewal,
    /// for a released parked run it is harmless, and for a run a live stranger holds it is
    /// [`EngineError::LeaseHeld`] with nothing resolved or walked. Any error after the take and
    /// before the walk gives that lease back (plan D149). The walk itself runs under the
    /// heartbeat, and first unparks a run a command left parked over an answered step (plan D132,
    /// `walk_resumed`). Milestone 5's sweep adopts and adjudicates but does not walk; this is the
    /// walk it hands a `Walk` run off to, and `htui`'s `run_worker` is the caller that does, on
    /// the run's own task under its lock (MOD-4 plan D157, D158). `Unblock`'s third case calls it
    /// too (plan D161) under [`Tails::Walk`]; under [`Tails::HandBack`] that case only unparks
    /// the run instead, and the box's worker runs this on adoption (MOD-41
    /// plan D12).
    /// That heartbeat sleeps on `tokio::time`, so the caller needs a Tokio runtime with the time
    /// driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// [`EngineError::LeaseHeld`] for a live foreign lease, [`EngineError::RunStatus`] for a run
    /// no lease can be taken on otherwise (plan D130), [`EngineError::LeaseLost`], and every other
    /// [`EngineError`].
    pub async fn resume(&self, run: RunId) -> Result<Resume, EngineError> {
        let until = self.take_lease(run).await?;
        // Plan D149: the reads, the live graph's resolve and both notes give the lease back on
        // any error. `Some` is the topology mismatch, which walks nothing.
        if let Some(changed) = self.leased_window(run, self.resume_window(run)).await? {
            // Plan D150: the lease just taken is given back whatever the run's status. A run that
            // was `running` was parked first (MOD-4 plan D159), so no sweep adopts it again.
            self.release_lease(run).await;
            return Ok(changed);
        }
        let rest = self.walk_leased(run, until, self.walk_resumed(run)).await?;
        Ok(Resume::Walked(rest))
    }

    /// MOD-125 M3 D3: a `stopped` run of this box resumed and walked on (the `claim` shape): the
    /// store's `stopped → running` CAS takes the lease ([`resume_run`]), then the run walks to
    /// rest under the heartbeat, as [`Self::claim`] and [`Self::resume`] walk. The walk meets each
    /// stopped step as [`Cursor::Resume`] and reopens it on its own row (D4).
    ///
    /// `None` when the CAS refused: the run is not `stopped`, runs on another box, its workspace
    /// is stopped again, or a cancel of it is pending; nothing is written. `Some` carries the rest
    /// the runtime publishes, as it does for [`Self::resume`].
    ///
    /// [`resume_run`]: htui_core::store::WorkerStore::resume_run
    ///
    /// # Errors
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn resume_stopped(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        if !self
            .parts
            .store
            .resume_run(run, self.parts.box_id, self.parts.owner, ttl)
            .await?
        {
            return Ok(None);
        }
        tracing::info!(%run, "run {run} resumed");
        Ok(Some(
            self.walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
                .await?,
        ))
    }

    /// MOD-143 S12: a `waiting` run of this box woken and walked on, [`Self::resume_stopped`]'s
    /// shape over the store's [`wake_run`]: its `waiting -> running` CAS takes the lease, then the
    /// run walks to rest under the heartbeat. The walk meets the subgraph row as
    /// [`Cursor::Children`] and settles it by its children's outcome.
    ///
    /// `None` when the store answered anything but [`Claim::Admitted`] (the run is not `waiting`,
    /// runs on another box, a child is still live, a cancel is pending, its workspace is stopped,
    /// or the box is full); nothing is written.
    ///
    /// [`wake_run`]: htui_core::store::WorkerStore::wake_run
    ///
    /// # Errors
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn wake_waiting(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        match self
            .parts
            .store
            .wake_run(run, self.parts.box_id, self.parts.owner, ttl)
            .await?
        {
            Claim::Admitted => {}
            Claim::NotClaimable
            | Claim::WorkspaceStopped { .. }
            | Claim::SlotFull { .. }
            | Claim::Overlaps { .. }
            | Claim::MissingTags { .. } => return Ok(None),
        }
        tracing::info!(%run, "run {run} woken");
        Ok(Some(
            self.walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
                .await?,
        ))
    }

    /// MOD-143 S12: the walk's `Waiting` rest written. The run is read again; still `running`, its
    /// follow-up windows close under the lease ([`Self::close_finished_follow_ups`]), then the
    /// store's `wait_run` moves it `running -> waiting` and releases the lease in one statement.
    /// `true` answers `rest`; a refused `wait_run` (a pending cancel, a lease lost) or a run
    /// another writer moved first answers where the run is ([`Self::resting`]).
    async fn wait_the_run(&self, run: RunId, rest: Rest) -> Result<Rest, EngineError> {
        let row = self.run(run).await?;
        if row.status != RunStatus::Running {
            return self.resting(&row).await;
        }
        self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
            .await;
        if self.parts.store.wait_run(run, self.parts.owner).await? {
            tracing::info!(%run, "run {run} waits for its child runs");
            return Ok(rest);
        }
        self.resting(&self.run(run).await?).await
    }

    /// MOD-143 S12: a subgraph node's one row at `attempt`: no agent, no model, role `subgraph`.
    async fn create_subgraph_step(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        self.parts
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run.id,
                position: phase.position,
                attempt,
                fanout_index: 0,
                phase_name: phase.name.clone(),
                agent_id: None,
                model: None,
                role: StepRole::Subgraph,
                parent_step_id: None,
                node_key: None,
            })
            .await?;
        Ok(None)
    }

    /// MOD-143 S11, S12: one pass over a subgraph row (`Cursor::Children`).
    /// 1. A `pending` or `stopped` row moves to `running`.
    /// 2. The parent item's children are classified ([`crate::subgraph::classify`]) against the
    ///    run's child runs and the node's earlier rows, and refused in S11's order
    ///    ([`crate::subgraph::refusal`]). A re-entry with nothing to create whose earlier rows'
    ///    children ended `done` is no refusal: it reads no run under the row, so 5 settles it
    ///    `done` (R1 F1).
    /// 3. Every missing child's `NewRun` is built before any is written
    ///    ([`graph::child_run`]); a child that cannot be built refuses the node
    ///    ([`RunFailure::SubgraphChildRefused`]). Then each is created; a refusal of an item that
    ///    now has a run under the row is a race this walk lost and is skipped, any other
    ///    `Constraint` refuses the node ([`Self::create_children`]).
    /// 4. A refusal fails the row with its sentence (`interrupt_step`), then blocks the item and
    ///    fails the run ([`Self::block_and_fail`]): `Rest { Failed }`.
    /// 5. The step's child runs are read again ([`crate::subgraph::outcome`]): any live is
    ///    `Rest { Waiting }`, the run's park; all `done` moves the row `done`; otherwise the row
    ///    fails with [`RunFailure::SubgraphChildrenFailed`], whose `failed` row the next pass
    ///    settles as any failed node ([`Self::settle_failed`]: a `fails` edge, a retry, else
    ///    `RetryBudgetSpent`).
    async fn drive_children(
        &self,
        row: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        step: RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let run = row.id;
        if matches!(step.status, StepStatus::Pending | StepStatus::Stopped) {
            self.move_step(run, step.id, step.status, StepStatus::Running, self.now())
                .await?;
        }
        let frozen = phase
            .subgraph
            .as_ref()
            .ok_or_else(|| EngineError::Snapshot {
                run,
                reason: format!(
                    "subgraph node `{}` carries no frozen child graph",
                    phase.name
                ),
            })?;
        let item = Self::item_of(row)?;
        let children = self.parts.store.item_children(item).await?;
        let runs = self.parts.store.child_runs(run).await?;
        // MOD-143 R1 F1: the node's earlier rows, whose `done` children keep a re-entry (a loop
        // back through the node, a retry) from reading as a node with no children.
        let earlier: Vec<StepId> = self
            .parts
            .store
            .run_steps(run)
            .await?
            .into_iter()
            .filter(|row| {
                row.role == StepRole::Subgraph
                    && row.position == phase.position
                    && row.id != step.id
            })
            .map(|row| row.id)
            .collect();
        let classified =
            crate::subgraph::classify(&children, &runs, step.id, &earlier, row.project_id);
        let mut refused =
            crate::subgraph::refusal(&phase.name, &classified, snapshot.settings.max_child_runs);
        if refused.is_none() {
            let mut built = Vec::with_capacity(classified.create.len());
            for child in &classified.create {
                match Box::pin(self.child_new_run(row, &frozen.graph, &step, child.id)).await? {
                    Ok(new) => built.push((child.key.clone(), new)),
                    Err(reason) => {
                        refused = Some(RunFailure::SubgraphChildRefused {
                            node: phase.name.clone(),
                            item: child.key.clone(),
                            reason,
                        });
                        break;
                    }
                }
            }
            if refused.is_none() {
                refused = self.create_children(phase, &step, built).await?;
            }
        }
        if let Some(failure) = refused {
            return Box::pin(self.refuse_children(row, &step, failure))
                .await
                .map(Some);
        }
        let under: Vec<Run> = self
            .parts
            .store
            .child_runs(run)
            .await?
            .into_iter()
            .filter(|child| child.parent_step_id == Some(step.id))
            .collect();
        match crate::subgraph::outcome(&under) {
            crate::subgraph::ChildrenOutcome::Live => Ok(Some(Rest {
                run: RunStatus::Waiting,
                position: Some(phase.position),
                failure: None,
            })),
            crate::subgraph::ChildrenOutcome::Done => {
                self.move_step(
                    run,
                    step.id,
                    StepStatus::Running,
                    StepStatus::Done,
                    self.now(),
                )
                .await?;
                Ok(None)
            }
            crate::subgraph::ChildrenOutcome::Failed(items) => {
                let mut keys = Vec::with_capacity(items.len());
                for item in &items {
                    keys.push(self.child_key(&children, *item).await?);
                }
                // `item_children` order, then any child no longer linked.
                keys.sort_by_key(|(at, _)| *at);
                let failure = RunFailure::SubgraphChildrenFailed {
                    node: phase.name.clone(),
                    items: keys.into_iter().map(|(_, key)| key).collect(),
                };
                if !self
                    .parts
                    .store
                    .interrupt_step(step.id, &failure.to_string(), self.now())
                    .await?
                {
                    return Err(stale_step(
                        run,
                        step.id,
                        StepStatus::Running,
                        StepStatus::Failed,
                    ));
                }
                Ok(None)
            }
        }
    }

    /// MOD-143 S12: `item`'s key and its place in `children` (`usize::MAX` for an item no longer
    /// linked, read from the store; its id when it is gone).
    async fn child_key(
        &self,
        children: &[htui_core::model::ItemSummary],
        item: ItemId,
    ) -> Result<(usize, String), EngineError> {
        if let Some(at) = children.iter().position(|child| child.id == item) {
            return Ok((at, children[at].key.clone()));
        }
        let key = self
            .parts
            .store
            .item(item)
            .await?
            .map_or_else(|| item.to_string(), |row| row.key);
        Ok((usize::MAX, key))
    }

    /// MOD-143 S10: the child run of `child` under `step`, built: its full row read
    /// (`item_children` answers summaries), then [`graph::child_run`]. The inner `Err` is the
    /// refusal's reason: `the item is gone`, or the resolve's refusal for the child. A store error
    /// stays outer.
    async fn child_new_run(
        &self,
        parent: &Run,
        frozen: &GraphSnapshot,
        step: &RunStep,
        child: ItemId,
    ) -> Result<Result<NewRun, String>, EngineError> {
        let Some(item) = self.parts.store.item(child).await? else {
            return Ok(Err("the item is gone".to_owned()));
        };
        match graph::child_run(self.parts.store, frozen, parent, step, &item, self.now()).await {
            Ok(new) => Ok(Ok(new)),
            Err(ResolveError::Store(err)) => Err(err.into()),
            Err(refused) => Ok(Err(refused.to_string())),
        }
    }

    /// MOD-143 S12: `built` created in order. A race another walk of this node won is skipped:
    /// a `child_run_exists` refusal, or (R1 F4) any `Constraint` on an item the step's child runs,
    /// read again, now hold (`create_run` checks the item startable before the parent link, so
    /// the winner's live run reads as "not startable" first). Any other `Constraint` is the
    /// node's refusal, which the caller writes (the children created before it are cancelled
    /// with the run, `end_run`).
    async fn create_children(
        &self,
        phase: &SnapshotPhase,
        step: &RunStep,
        built: Vec<(String, NewRun)>,
    ) -> Result<Option<RunFailure>, EngineError> {
        for (key, new) in built {
            let item = new.item_id;
            match self.parts.store.create_run(new).await {
                Ok(_) => {}
                Err(StoreError::Constraint(sentence))
                    if sentence == htui_core::store::traits::child_run_exists(step.id, item) => {}
                Err(StoreError::Constraint(reason)) => {
                    let raced = self
                        .parts
                        .store
                        .child_runs(step.run_id)
                        .await?
                        .iter()
                        .any(|run| {
                            run.parent_step_id == Some(step.id) && run.item_id == Some(item)
                        });
                    if raced {
                        continue;
                    }
                    return Ok(Some(RunFailure::SubgraphChildRefused {
                        node: phase.name.clone(),
                        item: key,
                        reason,
                    }));
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(None)
    }

    /// MOD-143 S12: a subgraph node refused. Its row fails with the refusal's sentence
    /// (`interrupt_step`, the copy recovery ends the run from should the next write be cut off,
    /// [`Self::settle_failed`]), then the item is blocked and the run failed
    /// ([`Self::block_and_fail`]).
    async fn refuse_children(
        &self,
        row: &Run,
        step: &RunStep,
        failure: RunFailure,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        if !self
            .parts
            .store
            .interrupt_step(step.id, &failure.to_string(), now)
            .await?
        {
            return Err(stale_step(
                row.id,
                step.id,
                StepStatus::Running,
                StepStatus::Failed,
            ));
        }
        self.block_and_fail(row, &failure, Some(step.id), now)
            .await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(step.position),
            failure: Some(failure),
        })
    }

    /// [`Self::resume`] between its lease take and its walk: `None` walks the run, and `Some` is
    /// a [`Resume::TopologyChanged`] or [`Resume::SnapshotTampered`] park, with its note written.
    ///
    /// MOD-138 D5 splits on the snapshot's `v`. A **v2** run is pinned: its digest is recomputed
    /// from its own phases and edges ([`graph::topology_v2`]) and the live graph is never read.
    /// A **v1** run (lifted by [`Self::snapshot_of`]) keeps the live compare on phases alone
    /// (MOD-138 M2 D11): the v1 phase-only digest of the live phases against the run's own
    /// ([`v1_topology`]), whether the live graph resolves or is refused as not yet runnable or
    /// invalid once its phases are built (blueprint A6), since a v1 run always walks the lift of
    /// its phases: equal walks on, different parks with the topology note. A refusal raised
    /// before any phase could be built has nothing to compare, and is a mismatch.
    async fn resume_window(&self, run: RunId) -> Result<Option<Resume>, EngineError> {
        let row = self.run(run).await?;
        let snapshot = Self::snapshot_of(&row)?;
        let item = self.item(Self::item_of(&row)?).await?;
        if snapshot.v >= GraphSnapshot::V {
            // D5 v2: pinned; the live graph is never read.
            let recomputed = graph::topology_v2(&snapshot.phases, &snapshot.edges)?;
            if recomputed == snapshot.topology {
                return Ok(None);
            }
            let body = format!(
                "snapshot tampered: run {run} carries topology `{}`, but its own phases and edges \
                 hash to `{recomputed}`; the walk is not advanced (ANA-33 §7.2, invariant 2)",
                snapshot.topology
            );
            let rest = Box::pin(self.park_on_resume(row, item.id, body)).await?;
            return Ok(Some(Resume::SnapshotTampered {
                stored: snapshot.topology,
                recomputed,
                rest,
            }));
        }

        // D5 v1: the live compare, on phases alone (M2 D11). `lifted` names the snapshot this run
        // walks in the `live graph not comparable` note.
        let lifted = graph::topology_v2(&snapshot.phases, &snapshot.edges)?;
        let (walks, live) = match Box::pin(graph::resolve_or_refused(
            self.parts.store,
            self.parts.graphs,
            &item,
            row.mode,
            &self.parts.app,
            Some(&row.repo_scope),
            // MOD-44 M3 P47: the box the run works on, so rung 3 reads its rows.
            row.target_box_id,
        ))
        .await
        {
            // MOD-138 M2 D11: a v1 run always walks its lift, which is derived from its phases,
            // so it is compared on the v1 phase-only digest whether the live graph resolves or
            // is refused once its phases are built (blueprint A6). For every graph M1 could
            // resolve this is M1's answer: its edges were the default edges of its phases. With
            // D6(c) lifted, an edge-aware compare would park runs M1 walked on.
            Ok(graph::Resolution::Resolved(live)) => (
                v1_topology(&snapshot.phases)?,
                v1_topology(&live.snapshot.phases)?,
            ),
            Ok(graph::Resolution::Refused { phases, .. }) => {
                (v1_topology(&snapshot.phases)?, v1_topology(&phases)?)
            }
            // A6: refused before a phase could be built, so nothing compares; it did change.
            Err(
                err @ (ResolveError::NotYetRunnable { .. } | ResolveError::InvalidGraph { .. }),
            ) => (
                v1_topology(&snapshot.phases)?,
                format!("not runnable: {err}"),
            ),
            Err(err @ ResolveError::ProjectCaps { .. }) => {
                // A malformed cap would otherwise add an item note on every resume; the run keeps
                // walking its snapshot, and the cause is logged instead.
                tracing::warn!(
                    %run,
                    project = %item.project_id,
                    %err,
                    "live graph not comparable: the project caps do not resolve; walking the snapshot"
                );
                return Ok(None);
            }
            Err(
                err @ (ResolveError::FanOutCap { .. }
                | ResolveError::AgentCap { .. }
                | ResolveError::ReviewFanOut { .. }
                | ResolveError::LocalFanOut { .. }
                | ResolveError::NoCandidate { .. }
                | ResolveError::UnknownTouchedRepo { .. }
                | ResolveError::DivideRefused { .. }
                | ResolveError::NeedsRepo { .. }
                | ResolveError::FolderNeedsGit { .. }
                | ResolveError::FolderFanOut { .. }
                | ResolveError::FolderDivide { .. }),
            ) => {
                let body = format!(
                    "live graph not comparable: run {run} walks its snapshot `{lifted}` \
                     (invariant 2); the live graph does not resolve: {err}"
                );
                self.note(item.id, body, None, self.now()).await?;
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        };

        if live != walks {
            let body = format!(
                "topology mismatch: run {run} walks `{walks}`, the live graph is `{live}`; \
                 the walk is not advanced (ANA-2 §4.9, invariant 2)"
            );
            let rest = Box::pin(self.park_on_resume(row, item.id, body)).await?;
            return Ok(Some(Resume::TopologyChanged {
                snapshot: walks,
                live,
                rest,
            }));
        }
        Ok(None)
    }

    /// [`Self::resume_window`]'s park: the item note `body` first, then a `running` run moves to
    /// `awaiting_approval`, run then item (MOD-4 plan D159); the rest is the run's as it now is.
    async fn park_on_resume(
        &self,
        row: Run,
        item: ItemId,
        body: String,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        self.parts
            .store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id: None,
                created_at: now,
            })
            .await?;
        // MOD-4 plan D159 (R-36, criterion 3): a `running` run parks for the human the mismatch
        // is addressed to — the run — rather than being handed back to every sweep as a
        // `running` run. A run already parked is left as it is. The item is not written
        // (MOD-144): its state is derived from the run.
        let row = if row.status == RunStatus::Running {
            // MOD-138 M3 F6: `row` may be stale under a concurrent walk (`decide`'s pass read).
            self.park_the_run(row.id, now).await?;
            self.run(row.id).await?
        } else {
            row
        };
        self.resting(&row).await
    }

    /// [`Self::resume`]'s walk. Plan D132 (review H3): an `awaiting_approval` run whose cursor
    /// is not a rest — `Create`, `Run` or `Finished`, which is a `done`, `superseded` or
    /// `selected` parked step — is a command that crashed between its first write and its
    /// `unpark`. Every guard refuses it, so the run is unparked here, the frontier that command
    /// would have reconciled is reconciled (plan D97; a refusal parks the run again), and the walk
    /// goes on. MOD-138 M3 D6: every member of [`recover::frontiers`], in topological order, since
    /// a drain can leave several answered steps unmerged. A run parked at a real rest (`Rest`), or at a fan-out slot a human has to route
    /// (`Fan`, `Select`), is left where it is.
    ///
    /// MOD-37 R-31: a `Rest` at a `failed` + `rejected` step ([`crashed_rejection`]) is a
    /// rejection whose unpark a crash cut off. It is unparked the same way and its tail is
    /// `settle_failed`'s (plan D131), which is the rejection's own: the end of the run, or the
    /// review loop. The rejected step merges nothing, but another answer a crash cut off beside
    /// it may have left a winner unmerged (MOD-138 M3 A10, T4 repair 1), so the frontiers land
    /// first, as `recover_run` orders them.
    async fn walk_resumed(&self, run: RunId) -> Result<Rest, EngineError> {
        let row = self.run(run).await?;
        self.walk_resumed_from(&row).await
    }

    /// [`Self::walk_resumed`] over the run row it read.
    async fn walk_resumed_from(&self, row: &Run) -> Result<Rest, EngineError> {
        let run = row.id;
        if row.status == RunStatus::AwaitingApproval {
            let snapshot = Self::snapshot_of(row)?;
            let steps = self.parts.store.run_steps(run).await?;
            // Blueprint D196 (widened by MOD-37 R-31): the one predicate `Unblock`'s third case
            // reads too. MOD-138 M3 A6: over every cursor of `ready`; a sibling's owed `Decide`
            // sorts first, and a run parked beside it on a real gate is not resumable.
            if run_resumable(&snapshot, &steps) {
                // MOD-4 plan D180 (R-31): the unpark is this walk's first compare-and-set, and a
                // run another command unparked first is not this walk's to merge or walk.
                if !self.unpark(row, self.now()).await? {
                    return Err(stale_run(
                        run,
                        RunStatus::AwaitingApproval,
                        RunStatus::Running,
                    ));
                }
                // MOD-138 M3 D6: every frontier member, in topological order, each boxed (D10);
                // the first refusal parks the run again and the members after it wait. First,
                // before a crashed rejection's tail too (A10, T4 repair 1): a loop walks on, and
                // the join it creates would otherwise count as proof the member landed (A8).
                let row = self.run(run).await?;
                for winner in recover::frontiers(&snapshot, &steps) {
                    let Some(done) = steps.iter().find(|step| step.id == winner) else {
                        continue;
                    };
                    let siblings =
                        Self::siblings(&group_at(&steps, done.position, done.attempt), winner);
                    if let Some(rest) =
                        Box::pin(self.reconcile_done_step(&row, done, &siblings)).await?
                    {
                        return Ok(rest);
                    }
                }
                // MOD-37 R-31: the tail `answer_guarded` would have run, by plan D131's settle.
                // Boxed: `settle_failed` holds `admit`'s and `edge_loop`'s futures, and this
                // walk sits under `resume`, under `Unblock`. MOD-138 M3 T4: read from the first
                // `failed` rest of `ready`, which a sibling's owed write may sort behind.
                if let Some(rejected) = crate::walk::ready(&snapshot, &steps)
                    .iter()
                    .find(|cursor| {
                        matches!(
                            cursor,
                            Cursor::Rest {
                                status: StepStatus::Failed,
                                ..
                            }
                        )
                    })
                    .and_then(|at| crashed_rejection(at, &steps))
                {
                    let row = self.run(run).await?;
                    return match Box::pin(self.settle_failed(&row, &snapshot, rejected)).await? {
                        Some(rest) => Ok(rest),
                        None => self.run_to_rest(run).await,
                    };
                }
            }
        }
        self.run_to_rest(run).await
    }

    // -- stage 1 -------------------------------------------------------------------------------

    /// **Stage 1 — admit.** `R-AGT-8`'s walk, the selection, the substitution note, the step
    /// rows: one per `fanout_index` of `0..fan_out` (plan D71), so a `fan_out = 1` phase is the
    /// case of a single index.
    ///
    /// `Some(rest)` is the refusal: the walk left nothing the selector would take, the item goes to
    /// `blocked` **before** the run is failed (blueprint H-16 — blocking first keeps the refusal
    /// readable if a crash cuts the tail off: an open item over a failed run reads `failed`, not
    /// `blocked`), and an `item_note` records the reason (plan D62). `None` means the `pending`
    /// rows exist and the walk may run them.
    async fn admit(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
    ) -> Result<Option<Rest>, EngineError> {
        // MOD-143 S12: a subgraph node runs no session, so no candidate is selected; its one row
        // is created here, for `Create` and for `settle_failed`'s retry alike.
        if phase.role == NodeRole::Subgraph {
            return self.create_subgraph_step(run, phase, attempt).await;
        }
        let indices: Vec<i32> = (0..phase.fan_out.max(1)).collect();
        self.admit_indices(run, snapshot, phase, attempt, &indices)
            .await
    }

    /// [`admit`](Self::admit) for the named `fanout_index`es only: `drive_group` creates the
    /// indices a slot is missing through this, after a crash between two `create_step`s.
    ///
    /// **Every index is selected before any row is written** (blueprint F-K): the selector is
    /// pure, and a `None` for index `i > 0` after index 0 was chosen must refuse the phase through
    /// plan D62's path with no partial group left behind. Each candidate's agent and model are its
    /// own answer's, never a group-level one (plan D71), and D60's substitution note is written per
    /// candidate whose choice passed over a higher-priority row (blueprint H-23).
    async fn admit_indices(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
        attempt: i32,
        indices: &[i32],
    ) -> Result<Option<Rest>, EngineError> {
        let walk = self.stage_one(run, snapshot, phase).await?;
        let mut picks = Vec::with_capacity(indices.len());
        for &index in indices {
            let Some(chosen) = self
                .parts
                .selector
                .select(phase, &walk.eligible, index)
                .cloned()
            else {
                return self.refuse_no_candidate(run, phase, &walk).await.map(Some);
            };
            picks.push((index, chosen));
        }

        for (index, chosen) in picks {
            self.note_substitution(run, phase, attempt, index, &chosen, &walk)
                .await?;
            self.parts
                .store
                .create_step(NewRunStep {
                    id: StepId::new(),
                    run_id: run.id,
                    position: phase.position,
                    attempt,
                    fanout_index: index,
                    phase_name: phase.name.clone(),
                    agent_id: Some(chosen.agent_id),
                    model: Some(chosen.model),
                    // MOD-139 M2 D2: a planner node's row is a `planner` row keyed by its node.
                    role: crate::divide::row_role(phase.role),
                    parent_step_id: None,
                    node_key: (phase.role == NodeRole::Planner).then(|| phase.name.clone()),
                })
                .await?;
        }
        Ok(None)
    }

    /// Plan D60: `select::walk` over the phase's candidates, with its inputs read **fresh on every
    /// call** — the recorder latches quota mid-run (`crates/htui-core/src/model/agent.rs:79-85`),
    /// so a listing taken when the run started would be stale by its second step.
    ///
    /// The `agent` rows come from [`GraphSource::agent`] and the `agent_box` rows from
    /// [`GraphSource::agent_boxes`] for this engine's box; the spend is the run's own
    /// (`select::run_spend`), the cap the snapshot's `per_token_cap_run`, and the minimum
    /// `app_setting.min_budget_for_new_attempt` (`htui_core::model::queue::min_budget_micros`, the
    /// runner's reading too); and, for a run admitted under a batch, the batch's spend against the
    /// snapshot's `per_token_cap_batch` (MOD-12 M2 D5). The inline-approval interlock is rule 3 of the
    /// walk and still reads `registry::caps_for` from the **agent row**, never from a built driver
    /// (ANA-4 `:554`, plan D6).
    async fn stage_one(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        phase: &SnapshotPhase,
    ) -> Result<Walk, EngineError> {
        self.walk_candidates(run, snapshot, &phase.candidates, phase.gate_effective)
            .await
    }

    /// `select::walk` over `candidates` under `gate`, read fresh: [`stage_one`](Self::stage_one)'s
    /// body, which the judge's own walk (plan D51) shares with `gate` fixed at `never` — the judge
    /// answers no permission, so the inline-approval interlock does not apply to it.
    async fn walk_candidates(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        candidates: &[SnapshotCandidate],
        gate: Gate,
    ) -> Result<Walk, EngineError> {
        let mut agents = BTreeMap::new();
        for candidate in candidates {
            if agents.contains_key(&candidate.agent_id) {
                continue;
            }
            if let Some(agent) = self.parts.graphs.agent(candidate.agent_id).await? {
                agents.insert(candidate.agent_id, agent);
            }
        }
        // MOD-44 M3 P47: the rows of the box the session runs on: this box's for a run that is not
        // driven, its target box's for a driven one.
        let boxes: BTreeMap<_, _> = self
            .parts
            .graphs
            .agent_boxes(run.target_box_id)
            .await?
            .into_iter()
            .map(|row| (row.agent_id, row))
            .collect();
        let steps = self.parts.store.run_steps(run.id).await?;
        // MOD-12 M2 D5: a batch run is walked against its batch too; a manual or chat run is not.
        let batch = self.parts.store.run_batch_spend(run.id).await?;
        Ok(select::walk(&SelectInput {
            candidates,
            agents: &agents,
            boxes: &boxes,
            gate_effective: gate,
            // MOD-11 D18: a host lends a CLI session a prompt port (guarded in `open_tools`).
            inline_prompt: self.parts.tools.is_some(),
            spent_micros: select::run_spend(&steps),
            cap_micros: snapshot.settings.per_token_cap_run,
            min_budget_micros: min_budget_micros(&self.parts.app),
            batch_spent_micros: batch.and_then(|(_, spent)| spent),
            batch_cap_micros: batch.and(snapshot.settings.per_token_cap_batch),
        }))
    }

    /// Plan D62's stage-1 refusal, in blueprint H-16's order: the item `open -> blocked`, the
    /// note, then `finish_run(Failed)` and plan D36's cleanup.
    ///
    /// Two sentences. A walk whose every skip was the inline-approval interlock keeps the shipped
    /// `missing_capability: inline_approval` (`docs/ANA-2.md:482`), noted with its phase exactly as
    /// before. Anything else is ``no_candidate_agent: phase `<p>`; <agent> (<reason>), …``, or, when
    /// the walk skipped nothing and the selector itself declined, that sentence.
    async fn refuse_no_candidate(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        walk: &Walk,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        let (failure, note) = if walk.only_inline_approval() {
            let failure = RunFailure::MissingCapability;
            let note = format!("{failure} (phase `{}`)", phase.name);
            (failure, note)
        } else {
            let summary = walk.summary();
            let failure = RunFailure::NoCandidateAgent {
                phase: phase.name.clone(),
                detail: if summary.is_empty() {
                    SELECTOR_DECLINED.to_owned()
                } else {
                    summary
                },
            };
            let note = failure.to_string();
            (failure, note)
        };
        if let Some(item) = run.item_id {
            self.parts
                .store
                .transition(item, Status::Open, Status::Blocked)
                .await?;
            self.note(item, note, None, now).await?;
        }
        // `finish_run` no longer writes the item (MOD-144). The order (item, note, run) stays so
        // a crash leaves the refusal readable first.
        self.end_run(run.id, RunStatus::Failed, Some(&failure.to_string()), now)
            .await?;
        self.cleanup_walk(run.id).await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: Some(phase.position),
            failure: Some(failure),
        })
    }

    /// Plan D60's "never substitute silently" (`R-ORCH-10`): when the selector's choice ranks below
    /// candidates the walk skipped, one `item_note` names each of them with its reason, and the row
    /// that ran instead. Nothing is written when no skipped row outranked the choice.
    ///
    /// Written per candidate of a group (plan D71, blueprint H-23), so `fanout_index` is in the
    /// sentence.
    async fn note_substitution(
        &self,
        run: &Run,
        phase: &SnapshotPhase,
        attempt: i32,
        fanout_index: i32,
        chosen: &SnapshotCandidate,
        walk: &Walk,
    ) -> Result<(), EngineError> {
        let Some(item) = run.item_id else {
            return Ok(());
        };
        let passed_over = skipped_above(phase, walk, chosen);
        if passed_over.is_empty() {
            return Ok(());
        }
        let skipped = passed_over
            .iter()
            .map(|skipped| format!("{} ({})", skipped.agent_name, skipped.cause))
            .collect::<Vec<_>>()
            .join(", ");
        let body = format!(
            "stage 1 at `{}` attempt {attempt} (candidate {fanout_index}): skipped {skipped}; \
             chose {}/{}",
            phase.name, chosen.agent_name, chosen.model
        );
        self.note(item, body, None, self.now()).await
    }

    /// A `StartRun` refusal written by [`WorkerStore::block_if_idle`]: `body` as an `item_note` by
    /// this engine's user on this engine's box and `open -> blocked`, unless a live graph run
    /// holds the item by the time the store has its lock, which writes nothing (MOD-144 R1, D98).
    /// `Ok(false)` is that case; the callers raise their refusal either way.
    async fn block_if_idle(&self, item: ItemId, body: String) -> Result<bool, EngineError> {
        Ok(self
            .parts
            .store
            .block_if_idle(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id: None,
                created_at: self.now(),
            })
            .await?)
    }

    /// One `item_note` by this engine's user on this engine's box.
    async fn note(
        &self,
        item: ItemId,
        body: String,
        via_step_id: Option<StepId>,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.parts
            .store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body,
                created_by: self.parts.user,
                box_id: Some(self.parts.box_id),
                via_step_id,
                created_at: now,
            })
            .await?;
        Ok(())
    }

    // -- stages 2 to 6 -------------------------------------------------------------------------

    /// Stages 2 to 6 for one `pending` step. `Some(rest)` stops the walk.
    ///
    /// The `pending -> running` move is made here and everything past it is delegated, because
    /// once the step is live **no error may simply propagate**. ANA-2 §4.3 gives a `running` step
    /// exactly one orchestrator-owned exit for "driver error, cap breach, deadline elapsed, spawn
    /// failure": `failed` (`docs/ANA-2.md:639`). A `?` that escaped instead would leave the step
    /// `running` and the run `running` with nothing able to move either — `cursor` rests on a
    /// `running` step, both §6.2 guards refuse one, and no sweep adopts a run whose lease this
    /// process still holds (plan D88). So [`Self::fail_hard`] settles first and the error is
    /// re-raised after. The move itself answering `Ok(false)` is plan D144's
    /// [`EngineError::StaleWrite`]: the step never went live, so nothing needs settling.
    async fn walk_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: RunStep,
        phase: &SnapshotPhase,
    ) -> Result<Option<Rest>, EngineError> {
        let now = self.now();

        // -- stage 2: prepare, beginning with the move that makes the step live ---------------
        // Plan D144: another writer moved the row this walk read, so the walk stops (D125).
        // MOD-125 M3 D4: a resumed stopped step moves `stopped -> running` on its own row (same
        // row and attempt, so no retry budget is spent), and `now` restarts its deadline.
        let from = step.status;
        self.move_step(run.id, step.id, from, StepStatus::Running, now)
            .await?;
        self.step_started(run, step.id);

        // `transition_step` stamps `started_at = COALESCE(started_at, at)`, so this instant *is*
        // the step's start. Read from the row the walk holds, it would still be `NULL` — the row
        // was read before the move — and the step deadline would be measured from the settle.
        let walked = if from == StepStatus::Stopped {
            Box::pin(self.resume_live_step(run, snapshot, &step, phase, now)).await
        } else {
            self.walk_live_step(run, snapshot, &step, phase, now).await
        };
        match walked {
            Ok(rest) => Ok(rest),
            Err(err) => {
                // MOD-42 I-6 (plan D10): a graceful cancel settles nothing; `cancel_leased` owns
                // every terminal status. The walk ends and `walk_leased` gives the lease back.
                // MOD-42 D4 (MOD-40 D1, plan D86): nor does a lost fence. The run is a stranger's
                // now and `fail_hard`'s writes are not fenced, so the walk writes nothing more and
                // `heartbeaten`'s `is_fenced` arm makes it `LeaseLost`.
                if matches!(err, EngineError::Cancelled { .. }) || is_fenced(&err) {
                    return Err(err);
                }
                // `?` and not "report the original": if the settle write itself refused, the step
                // is *still* `running`, and a caller handed the original error would believe a row
                // that does not exist.
                self.fail_hard(run, &step, &failure_text(&phase.name, &err))
                    .await?;
                Err(err)
            }
        }
    }

    /// Stages 2 to 6 of a step that is already `running`, so every error here is [`fail_hard`]'s.
    ///
    /// MOD-125 M3 D4: the prepare-and-prompt half (secrets, integrate's stage, `prepare`, the tree
    /// rows, the pre-merge, the `before` commits, the prompt and `set_step_prompt`); the session
    /// onward is [`Self::walk_live_session`], which a resumed stopped step enters directly.
    ///
    /// [`fail_hard`]: Self::fail_hard
    async fn walk_live_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let item = Self::item_of(run)?;
        // MOD-10 D11, D13 (blueprint A-1, A-2): the walk's secrets before anything of the session
        // is persisted; a refusal is `walk_step`'s `fail_hard`, before a tree or a driver exists.
        Box::pin(self.secrets_ready(run))
            .await?
            .map_err(EngineError::Secrets)?;
        // MOD-139 M3 D1: integrate's inputs, read once and shared by its hooks; every hook below is
        // a no-op for any other node. Prepared from the plan's `base_refs` (no slot under `local`).
        let integrate = if phase.role == NodeRole::Integrate {
            Some(Box::pin(self.integrate_stage(run, snapshot, phase)).await?)
        } else {
            None
        };
        let integrate_slot = integrate
            .as_ref()
            .and_then(|stage| stage.slot(phase.isolation));
        // MOD-133 M3 D2: any other step of a `pull_request` run starts from its run branch, through
        // a width-1 slot; a `local` or `push` run reads nothing more and prepares with no slot.
        let run_branch_base = match integrate_slot {
            Some(_) => None,
            None => self.run_branch_base(run, snapshot).await?,
        };
        let place = self.place_of(run).await?;
        let prepared = place
            .trees
            .prepare(
                run.id,
                step.id,
                &run.repo_scope,
                phase.isolation,
                integrate_slot.or_else(|| {
                    run_branch_base.as_ref().map(|base| FanoutSlot {
                        index: 0,
                        width: 1,
                        base,
                    })
                }),
            )
            .await?;
        self.note_copy_on_target(run, &place, phase.isolation, step.id)
            .await?;
        drop(place);
        let trees: Vec<_> = prepared
            .trees
            .iter()
            .map(|tree| tree.tree.clone())
            .collect();
        self.parts
            .store
            .upsert_step_tree(StepFence::Lease(self.parts.owner), step.id, &trees)
            .await?;
        // MOD-145 P15: a repo-less step has no tree to name its folder, so the session's own is
        // recorded: a promoted chat and the Runs pane open it.
        if trees.is_empty() {
            self.parts
                .store
                .set_isolation_path(
                    StepFence::Lease(self.parts.owner),
                    step.id,
                    &prepared.cwd.to_string_lossy(),
                )
                .await?;
        }
        // MOD-139 M3 D3, D4: the deterministic pre-merge of the done parts, after the tree rows and
        // before the commits are recorded (P-21); its report is the item note and stage 3's.
        let premerge = match &integrate {
            Some(stage) => Some(Box::pin(self.premerge(run, step, phase, stage, &trees)).await?),
            None => None,
        };
        // MOD-145 P7: a folder has no commit to start from, so it has no commit row.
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

        // -- stage 3: prompt ------------------------------------------------------------------
        // MOD-139 M3 D5: integrate's `premerge` and `parts` sections.
        let integrate_prompt = match (&integrate, premerge) {
            (Some(stage), Some(report)) => {
                Some(Box::pin(self.integrate_prompt(run, phase, stage, report)).await?)
            }
            _ => None,
        };
        // MOD-139 M2 D13: read once, so the prompt's section and the session's exposure agree.
        let live =
            crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
        let prompt = match self
            .assemble_prompt(
                run,
                snapshot,
                step,
                phase,
                item,
                None,
                live,
                integrate_prompt.as_ref(),
            )
            .await?
        {
            Ok(prompt) => prompt,
            Err(StageThree::MissingInput(missing)) => {
                return self
                    .fail_before_a_token(run, step, phase, missing)
                    .await
                    .map(Some);
            }
            // MOD-4 plan D162: the step fails before a token and the item is blocked.
            Err(StageThree::Refused(err)) => {
                return self
                    .refuse_prompt(run, step, phase, err.to_string())
                    .await
                    .map(Some);
            }
            // MOD-26 I-4: the step fails before a token, the item is blocked, the run settles.
            Err(StageThree::NoPersona(refusal)) => {
                return self
                    .refuse_prompt(run, step, phase, refusal.to_string())
                    .await
                    .map(Some);
            }
        };
        // `unwrap_or(Value::Null)` here once wrote a **null** `trim_record` and said nothing: the
        // row that records which sections were dropped and why would silently become "there was
        // no record", which is the one thing `run_step.trim_record` exists to rule out. That is
        // inside `to_value` now, and it is unreachable for this record.
        // `serde_json::to_value` fails in exactly two ways: a `Serialize` impl that returns `Err`,
        // or a map whose keys are not strings. The record graph has the one hand-written impl,
        // `SectionName` (`prompt/mod.rs:309-313`), which only ever calls `serialize_str`, and no
        // map at all — a `HashMap` field is the one way to break the second case, which is what
        // `the_prompt_module_reads_no_clock` (`tests/prompt_digest.rs`) rules out for `prompt/`'s
        // shipped source. `reserve` is an `f64` and `serde_json` writes a non-finite float as
        // `null` rather than failing, so it cannot fail either. A `Null` that did appear would
        // scrub clean (no string leaf) and would be the one thing this row must never hold, which
        // is why it is argued here rather than left implied.
        // The `map_err` is one hop of the two and is not optional: `?` applies exactly one
        // `From`, and `EngineError` has one for `RecordError` (`command.rs:490`), not for the
        // `Unmasked` behind it.
        let trim = prompt
            .trim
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

        Box::pin(self.walk_live_session(
            run,
            snapshot,
            step,
            phase,
            started_at,
            LiveSession {
                trees,
                cwd: prepared.cwd,
                extra_dirs: prepared.extra_dirs,
                integrate,
                live,
                start: RecorderStart::Prompt(&prompt),
                opening: SessionOpening::Fresh(&prompt.text),
            },
        ))
        .await
    }

    /// MOD-125 M3 D4: stages 4 to 6 of a `running` step whose trees exist: the persona, the
    /// session ([`Self::session`], opened as `live` says), `after_done`, verify, the capture and
    /// its commits, integrate's post-check, the output, the settle, `finish_step` and the gate.
    /// [`Self::walk_live_step`] enters it after its prompt; a resumed stopped step
    /// ([`Self::resume_live_step`]) after reopening its trees, never preparing them again. Every
    /// error is `walk_step`'s [`fail_hard`](Self::fail_hard), as the first half's are.
    async fn walk_live_session(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
        live: LiveSession<'_>,
    ) -> Result<Option<Rest>, EngineError> {
        let item = Self::item_of(run)?;
        let LiveSession {
            trees,
            cwd,
            extra_dirs,
            integrate,
            live,
            start,
            opening,
        } = live;
        // MOD-26 D12: stage 3 passed, so the snapshot carries the persona; `Err` is unreachable
        // and refuses rather than run un-narrowed. A resumed step's stage 3 passed when it first
        // ran, on the same snapshot.
        let persona = snapshot
            .persona_for(phase)
            .map_err(|refusal| EngineError::Snapshot {
                run: run.id,
                reason: refusal.to_string(),
            })?;

        // -- stage 4: session -----------------------------------------------------------------
        let session_cwd = cwd.clone();
        let (
            Driven {
                result,
                cut: deadline_cut,
            },
            cap_breach,
            cap_batch,
        ) = self
            .session(
                run, snapshot, step, phase, persona, start, &opening, cwd, extra_dirs, started_at,
                live,
            )
            .await?;
        if let Ok(done) = &result {
            self.parts
                .sink
                .after_done(item, step, phase, &SessionKey::of(step), done)
                .await?;
            // MOD-24 D1 (K3): the output document is written; the trees are not captured.
            crate::kill_point::reached(KillPoint::Documented, Site::step(step));
        }

        // -- between stage 4 and stage 5: verify (plan D30, blueprint A-3) ---------------------
        let verify = self
            .verify(VerifyStage {
                run,
                step,
                phase,
                trees: &trees,
                started_at,
                session_cwd: &session_cwd,
                result: &result,
                deadline_cut,
            })
            .await?;

        // -- stage 5: settle ------------------------------------------------------------------
        let after = self
            .place_of(run)
            .await?
            .trees
            .capture(step.id, &trees)
            .await?;
        self.parts
            .store
            .record_commits(StepFence::Lease(self.parts.owner), step.id, &after)
            .await?;
        // MOD-24 D1 (K4): the `after` commits are recorded; `finish_step` is not.
        crate::kill_point::reached(KillPoint::Captured, Site::step(step));
        // MOD-139 M3 D6: integrate's post-check over its capture, only when the session returned
        // `Ok` (as verify runs): its answer outranks verify's in `settle`.
        let unmerged = match &integrate {
            Some(stage) if result.is_ok() => {
                Some(Box::pin(self.unmerged_keys(step, stage, &trees, &after)).await?)
            }
            _ => None,
        };
        let output = self.output_of(item, phase, step.id).await?;
        let now = self.now();
        let settled = gate::settle(&SettleInput {
            driver: &result,
            cap_breach,
            cap_batch,
            started_at,
            now,
            deadline_seconds: phase.deadline_seconds,
            deadline_cut,
            output: output.as_ref(),
            verify_outcome: verify.as_ref().map(|report| report.outcome),
            reads_verdict: snapshot.reads_verdict(&phase.name),
            unmerged: unmerged.as_deref().map(|parts| Unmerged {
                node: crate::divide::divided_name(phase),
                parts,
            }),
        });
        self.parts
            .store
            .finish_step(
                StepFence::Lease(self.parts.owner),
                step.id,
                StepOutcome {
                    exit_code: None,
                    // `usage` and `trim_record` are `None` because `None` **leaves** the column
                    // (`model/run.rs:406-407`) and both are already written — the recorder summed
                    // the usage, `set_step_prompt` wrote the trim record.
                    usage: None,
                    trim_record: None,
                    // `None` leaves these two columns as well, which is what a phase with no
                    // `verify_command` owes: `NULL`, and not `unavailable`.
                    verify_outcome: verify.as_ref().map(|report| report.outcome),
                    verify_exit_code: verify.as_ref().and_then(|report| report.exit_code),
                    finished_at: now,
                },
            )
            .await?;

        // -- stage 6: gate --------------------------------------------------------------------
        let row = self.run(run.id).await?;
        let ctx = self.gate_context(&row, snapshot);
        match gate::apply(&ctx, step, phase, settled).await? {
            // Plan D25: the step is `done`, so the winner's tree is merged into the primary before
            // the walk advances. A refusal parks the run (blueprint H-2, R-7).
            Landing::Advance => {
                let step = self.step(run.id, step.id).await?;
                Ok(self.reconcile_done_step(&row, &step, &[]).await?)
            }
            // Plan D135: the loop retired the review, so there is no winner to merge; the next
            // pass creates the loop's next attempt.
            Landing::Retired => Ok(None),
            // MOD-139 M2 (P-6): a `Landing::Retry` position is a node's, by construction.
            Landing::Retry { position, attempt } => {
                let phase = Self::phase_at(run.id, snapshot, position)?;
                self.admit(&row, snapshot, &phase, attempt).await
            }
            Landing::Rest(rest) => {
                // `gate.rs` writes its own terminal `finish_run` — `retry_or_fail`'s exhausted
                // budget and `edge_loop`'s `NoTarget` — and holds no isolator, so the cleanup
                // that owes it is here (plan D36). A park is not terminal and is not cleaned up.
                if rest.run.is_terminal() {
                    self.cleanup_walk(run.id).await?;
                }
                Ok(Some(rest))
            }
        }
    }

    /// MOD-125 M3 D4: stages 2 to 6 of a stopped step the walk just moved `stopped -> running`
    /// on its own row, chosen by what its log holds:
    ///
    /// 1. **No session row** (stopped before its recorder opened): [`Self::walk_live_step`], from
    ///    stage 2 again. Its trees are still at their base, so `prepare` and integrate's
    ///    pre-merge are safe to repeat.
    /// 2. **Rows** (with no banner, or an agent without session caps) and 3. **a banner and
    ///    `DriverCaps.resume`**: the trees reopened ([`Self::reopen_trees`], never prepared,
    ///    pre-merged, or recorded again), the opening decided ([`Self::stopped_opening`]),
    ///    integrate's stage and `live_siblings` read again, then [`Self::walk_live_session`] on a
    ///    continuing recorder. The checks rerun after the session; the deadline counts from
    ///    `started_at`, the resume.
    async fn resume_live_step(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let events = self
            .parts
            .store
            .step_events(step.id)
            .await?
            .unwrap_or_default();
        if events.is_empty() {
            return self
                .walk_live_step(run, snapshot, step, phase, started_at)
                .await;
        }
        let item = Self::item_of(run)?;
        // MOD-10 D11, D13: the walk's secrets before anything of the session is written (the
        // handoff assembles under the scrubber, `drive_once` reads the env from the cell).
        Box::pin(self.secrets_ready(run))
            .await?
            .map_err(EngineError::Secrets)?;
        let (trees, cwd, extra_dirs) = self.reopen_trees(run, step, phase).await?;
        let opening =
            Box::pin(self.stopped_opening(run, snapshot, step, phase, item, &events, &trees))
                .await?;
        // MOD-139 M3 D1: `integrate_stage` only reads, so a resume reads it again.
        let integrate = if phase.role == NodeRole::Integrate {
            Some(Box::pin(self.integrate_stage(run, snapshot, phase)).await?)
        } else {
            None
        };
        let live =
            crate::divide::live_siblings(&self.parts.store.run_steps(run.id).await?, step.id);
        Box::pin(self.walk_live_session(
            run,
            snapshot,
            step,
            phase,
            started_at,
            LiveSession {
                trees,
                cwd,
                extra_dirs,
                integrate,
                live,
                start: RecorderStart::Tail(events),
                opening,
            },
        ))
        .await
    }

    /// MOD-125 M3 D4, D5a: a stopped step's trees as stage 2 recorded them, its guards retaken
    /// ([`Isolator::reacquire`], which refuses a `shared_serialized` checkout another walk moved),
    /// and the session's `cwd` and extra directories rebuilt from them as a promotion's chat does
    /// ([`chat_dirs`]). A step with no tree (an empty repo scope) has nothing to reset, so its
    /// `cwd` is an empty-scope `prepare`'s. Nothing is reset, created or recorded.
    ///
    /// Every fallible read comes before the `reacquire` (MOD-125 M3 F1): the caller is handed the
    /// trees only once this answers, so a read failing after the guard was retaken would leave
    /// it held, and a `shared_serialized` sibling's `prepare` waiting on it forever. The
    /// empty-scope `prepare` after it holds no guard: it has no repository to take one on.
    async fn reopen_trees(
        &self,
        run: &Run,
        step: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<(Vec<RunStepTree>, PathBuf, Vec<PathBuf>), EngineError> {
        let trees = self.parts.store.step_trees(step.id).await?;
        let repos = self.parts.store.repos(run.project_id).await?;
        let dirs = chat_dirs(&trees, &repos);
        let place = self.place_of(run).await?;
        place.trees.reacquire(run.id, step.id, &trees).await?;
        let (cwd, extra_dirs) = match dirs {
            Some(dirs) => dirs,
            None => {
                let prepared = place
                    .trees
                    .prepare(run.id, step.id, &[], phase.isolation, None)
                    .await?;
                (prepared.cwd, prepared.extra_dirs)
            }
        };
        Ok((trees, cwd, extra_dirs))
    }

    /// MOD-125 M3 D4, D5, D7: how a stopped step with session rows reopens. The step's agent row
    /// decides with [`promote::opening_kind`] over `events`: a banner and `DriverCaps.resume`
    /// reopen the session with [`promote::STOP_RESUME_OPENING`], the handoff riding along as the
    /// fallback (best effort: one that cannot be built is logged and the resume goes on without
    /// it); otherwise a fresh session opens with the handoff, which then must build. The handoff
    /// carries [`promote::STOP_REASON`]. An agent with no row has no caps, so it opens fresh.
    #[expect(
        clippy::too_many_arguments,
        reason = "the step's run, snapshot, row and phase, its item, and the log and trees the \
                  resume already read, all handed to `handoff_opening`"
    )]
    async fn stopped_opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &[RunStepTree],
    ) -> Result<SessionOpening<'static>, EngineError> {
        let candidate = Self::candidate_of(step, phase)?;
        let caps = self
            .parts
            .graphs
            .agent(candidate.agent_id)
            .await?
            .map(|agent| htui_agent::registry::caps_for(&agent))
            .unwrap_or_default();
        let repos = self.parts.store.repos(run.project_id).await?;
        let handoff = Box::pin(self.handoff_opening(
            run,
            snapshot,
            step,
            phase,
            item,
            events,
            trees,
            &repos,
            Some(promote::STOP_REASON.to_owned()),
        ))
        .await;
        Ok(match promote::opening_kind(caps, events) {
            OpeningKind::Resume(session_ref) => SessionOpening::Resume {
                session_ref,
                text: promote::STOP_RESUME_OPENING.to_owned(),
                fallback: handoff
                    .inspect_err(|err| {
                        tracing::warn!(
                            step = %step.id,
                            %err,
                            "the stopped step resumes with no handoff fallback"
                        );
                    })
                    .ok()
                    .map(|(text, _digest)| text),
            },
            OpeningKind::Handoff => SessionOpening::Continue { text: handoff?.0 },
        })
    }

    /// MOD-125 M3 D4: a fan-out candidate or a part, moved `stopped -> running` by its round,
    /// whose log holds session rows: its trees reopened ([`Self::reopen_trees`]: its guards
    /// retaken, nothing prepared, recorded or reset) and handed to the caller's `trees` at once,
    /// so a failure from here releases them as a prepared member's are; then its opening
    /// ([`Self::stopped_opening`]). The member's prompt, `before` commits and tree rows stand as
    /// its first run wrote them. Answers the trees, the session's `cwd` and extra directories,
    /// and the opening.
    #[expect(
        clippy::too_many_arguments,
        reason = "the member's run, snapshot, row and phase, its item and log, all handed to \
                  `stopped_opening`, and the caller's slot for the trees it must release"
    )]
    async fn resumed_member(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &mut Option<Vec<RunStepTree>>,
    ) -> Result<ReopenedMember, EngineError> {
        let (rows, cwd, extra_dirs) = self.reopen_trees(run, step, phase).await?;
        *trees = Some(rows.clone());
        let opening =
            Box::pin(self.stopped_opening(run, snapshot, step, phase, item, events, &rows)).await?;
        Ok((rows, cwd, extra_dirs, opening))
    }

    /// MOD-139 M3 D1: what one integrate attempt reads, read once and shared by its hooks: the
    /// divided node's latest done planner, its admitted plan (decoded by [`plan_parts`], the parts
    /// round's own decode) and a [`PartTip`] per latest done part, in plan order.
    ///
    /// # Errors
    /// [`EngineError::Snapshot`] when [`crate::divide::integrate_inputs`] finds nothing: integrate
    /// is reached only after the parts round read the node `Done`, so that is an engine error and
    /// never a fallback; a store read's failure.
    async fn integrate_stage(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
    ) -> Result<IntegrateStage, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        let plans = self.parts.store.run_plans(run.id).await?;
        let inputs =
            crate::divide::integrate_inputs(snapshot, node, &steps, &plans).ok_or_else(|| {
                EngineError::Snapshot {
                    run: run.id,
                    reason: format!(
                        "integrate node `{}` has no done planner, admitted plan or done parts",
                        node.name
                    ),
                }
            })?;
        let (base, planned) = plan_parts(run.id, &inputs.plan)?;
        let mut tips = Vec::with_capacity(inputs.parts.len());
        for part in &inputs.parts {
            tips.push(PartTip {
                step: part.id,
                key: part
                    .node_key
                    .as_deref()
                    .and_then(crate::divide::part_key)
                    .unwrap_or_default()
                    .to_owned(),
                trees: self.parts.store.step_trees(part.id).await?,
                commits: self.parts.store.step_commits(part.id).await?,
            });
        }
        Ok(IntegrateStage {
            base,
            planned,
            tips,
        })
    }

    /// MOD-139 M3 D3, D4: the isolator's pre-merge of `stage`'s parts into integrate's `trees`,
    /// and its item note via the step, written once per attempt (recovery re-runs included) and
    /// skipped for a report with no repo (blueprint P-10). A conflict is the agent's work; every
    /// `Err` fails the step and the run through `walk_step`'s `fail_hard` (D3).
    async fn premerge(
        &self,
        run: &Run,
        step: &RunStep,
        node: &SnapshotPhase,
        stage: &IntegrateStage,
        trees: &[RunStepTree],
    ) -> Result<htui_core::model::PremergeReport, EngineError> {
        let report = self
            .place_of(run)
            .await?
            .trees
            .premerge(step.id, trees, &stage.tips)
            .await?;
        if let Some(body) = htui_core::prompt::premerge_note(
            crate::divide::divided_name(node),
            step.attempt,
            &report,
        ) {
            self.note(Self::item_of(run)?, body, Some(step.id), self.now())
                .await?;
        }
        Ok(report)
    }

    /// MOD-139 M3 D5 (P-17): integrate's two prompt sections. Per part, in plan order: its key and
    /// title, its tip per repo it committed to (by the project's repo name, the id when there is
    /// none), its diffstat (`Isolator::diff`; an error is a withheld-if-unmaskable trim note and
    /// no stat, `forwarded`'s shape) and its highest-version output document's body.
    async fn integrate_prompt(
        &self,
        run: &Run,
        node: &SnapshotPhase,
        stage: &IntegrateStage,
        premerge: htui_core::model::PremergeReport,
    ) -> Result<IntegratePrompt, EngineError> {
        let item = Self::item_of(run)?;
        let repos = self.parts.store.repos(run.project_id).await?;
        let name_of = |repo: RepoId| {
            repos
                .iter()
                .find(|row| row.id == repo)
                .map_or_else(|| repo.to_string(), |row| row.name.clone())
        };
        let mut notes = Vec::new();
        let mut parts = Vec::with_capacity(stage.tips.len());
        for tip in &stage.tips {
            let tips = tip
                .commits
                .iter()
                .filter_map(|commit| {
                    commit
                        .after_hash
                        .as_ref()
                        .filter(|after| **after != commit.before_hash)
                        .map(|after| (name_of(commit.repo_id), after.clone()))
                })
                .collect();
            let diff = match self
                .place_of(run)
                .await?
                .trees
                .diff(&tip.trees, &tip.commits)
                .await
            {
                Ok(diff) => diff,
                Err(err) => {
                    // MOD-9 D132's rule: git's stderr can name a checkout path.
                    let mut note = [format!(
                        "parts: diffstat of part `{}` unavailable: {err}",
                        tip.key
                    )];
                    withhold_unmaskable_notes(&mut note, self.parts.scrubber);
                    notes.extend(note);
                    None
                }
            };
            let body = self
                .output_of(item, node, tip.step)
                .await?
                .map(|document| document.body);
            let title = stage
                .planned
                .iter()
                .find(|part| part.key == tip.key)
                .map_or_else(|| tip.key.clone(), |part| part.title.clone());
            parts.push(htui_core::prompt::IntegratePart {
                key: tip.key.clone(),
                title,
                tips,
                diff,
                body,
            });
        }
        Ok(IntegratePrompt {
            premerge,
            parts,
            notes,
        })
    }

    /// MOD-139 M3 D6 (Confirm 2(a)): the keys of the parts integrate's capture `heads` does not
    /// hold, in plan order (`Isolator::unmerged`, a read).
    async fn unmerged_keys(
        &self,
        step: &RunStep,
        stage: &IntegrateStage,
        trees: &[RunStepTree],
        heads: &[RunStepCommit],
    ) -> Result<Vec<String>, EngineError> {
        let steps = self
            .place_for(step.run_id)
            .await?
            .trees
            .unmerged(step.id, trees, heads, &stage.tips)
            .await?;
        Ok(stage.keys(&steps))
    }

    /// MOD-139 M3 Confirm 3 (T3 repair 2): the guard of an answer that would land the parked
    /// integrate `step`. Its post-check re-runs over the trees and commits the step recorded (the
    /// walk records them before it settles, a recovery before it re-settles), as the recovery arm
    /// runs it; nothing is written.
    ///
    /// # Errors
    /// [`EngineError::IntegrateUnmerged`] naming the parts the capture does not hold; a store,
    /// stage or isolator read's failure.
    async fn unmerged_answer(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        node: &SnapshotPhase,
        step: &RunStep,
    ) -> Result<(), EngineError> {
        let stage = Box::pin(self.integrate_stage(run, snapshot, node)).await?;
        let trees = self.parts.store.step_trees(step.id).await?;
        let heads = self.parts.store.step_commits(step.id).await?;
        let parts = Box::pin(self.unmerged_keys(step, &stage, &trees, &heads)).await?;
        if parts.is_empty() {
            return Ok(());
        }
        Err(EngineError::IntegrateUnmerged {
            step: step.id,
            node: crate::divide::divided_name(node).to_owned(),
            parts,
        })
    }

    /// `verify_command`, between the session and the settle (`docs/ANA-2.md:491-493`, plan D30).
    ///
    /// **It runs only when the session produced a `Done`** (blueprint A-3). A crashed session is
    /// already `Failed` by settle's first rule, so spending a `cargo test` on a tree the agent
    /// never finished editing records nothing a human wants and delays the failure; on that path
    /// both columns stay `NULL` and no `command_run` row is written, which `run_step.verify_outcome
    /// IS NULL` tells apart from `unavailable`.
    ///
    /// The three outcomes differ only in what they are *recorded as*. `pass` and `fail` are both
    /// `CommandRunStatus::Done` — the command ran, and `run_step.verify_outcome` is where the two
    /// are told apart — while `unavailable` is `CommandRunStatus::Failed`, the row behind a command
    /// that never ran (`:515`). A `fail` is the only one that moves the settle
    /// (`crate::gate::settle`); `unavailable` never fails a step (`:443`).
    ///
    /// `None` — the phase named no command — writes nothing at all. That is the seeded shape of
    /// every phase and it is **not** `unavailable`.
    async fn verify(&self, stage: VerifyStage<'_>) -> Result<Option<VerifyReport>, EngineError> {
        let VerifyStage {
            run,
            step,
            phase,
            trees,
            started_at,
            session_cwd,
            result,
            deadline_cut,
        } = stage;
        if result.is_err() {
            return Ok(None);
        }
        // The primary repo's tree, which is the one ANA-2 `:491-493` names. `repos` is read here
        // rather than carried down the frame because `is_primary` is a property of the repo row
        // and `RunStepTree` carries only the id (blueprint §7.2).
        let repos = self.parts.store.repos(run.project_id).await?;
        let primary = trees.iter().find(|tree| {
            repos
                .iter()
                .any(|repo| repo.id == tree.repo_id && repo.is_primary)
        });

        let report = self
            .place_of(run)
            .await?
            .verify
            .run(VerifyRequest {
                command: phase.verify_command.clone(),
                // MOD-145 P15: a repo-less step verifies in its session folder.
                cwd: primary.map_or_else(
                    || trees.is_empty().then(|| session_cwd.to_path_buf()),
                    |tree| Some(PathBuf::from(&tree.path)),
                ),
                remaining: if deadline_cut {
                    Some(std::time::Duration::ZERO)
                } else {
                    Self::remaining(phase, started_at, self.now())
                },
                step: step.id,
                // MOD-117 D8: the walk's component layer; empty for a run without components.
                env: self.parts.secrets.component_env(),
            })
            .await;
        let Some(report) = report else {
            return Ok(None);
        };
        // MOD-10 (blueprint A-11): the verifier masks with the pattern rules only (D19); a
        // command that printed a file holding a resolved value is masked here with the walk's
        // scrubber before the output is persisted or read. A refusal drops the text, as the
        // verifier's own `scrubbed` withholds it. R1 L2: a tail the 64 KiB cap cut can open with
        // the end of a value, which no mask matches; its first hold-back bytes are dropped first.
        let output = if report.truncated {
            crate::verify::without_cut_head(
                &report.output,
                report.outcome,
                self.parts.scrubber.hold_back(),
            )
        } else {
            report.output
        };
        let report = VerifyReport {
            output: remasked(self.parts.scrubber, output),
            ..report
        };

        self.parts
            .store
            .record_command_run(NewCommandRun {
                id: CommandRunId::new(),
                run_step_id: step.id,
                box_id: self.parts.box_id,
                class: crate::verify::VERIFY_CLASS.to_owned(),
                command: phase.verify_command.clone().unwrap_or_default(),
                // `command_run.cwd` is `NOT NULL` and an `unavailable` report for `no primary
                // tree` has no tree to name, so the session's own directory stands in
                // (blueprint H-23).
                cwd: primary.map_or_else(
                    || session_cwd.to_string_lossy().into_owned(),
                    |tree| tree.path.clone(),
                ),
                status: match report.outcome {
                    VerifyOutcome::Unavailable => CommandRunStatus::Failed,
                    VerifyOutcome::Pass | VerifyOutcome::Fail => CommandRunStatus::Done,
                },
                exit_code: report.exit_code,
                output: Some(report.output.clone()),
                // Every instant is the report's: this milestone writes finished rows only, so the
                // command was queued at the moment it started (plan D31, blueprint §11).
                queued_at: report.started_at,
                started_at: Some(report.started_at),
                finished_at: Some(report.finished_at),
            })
            .await?;
        Ok(Some(report))
    }

    /// What is left of the step deadline at the moment the verify starts (plan D30).
    ///
    /// `None` is "no deadline"; a deadline that has already passed is `Some(ZERO)`, which the
    /// verifier answers `unavailable` to without spawning. A `deadline_seconds` too large for a
    /// `TimeDelta` reads as no deadline, which is `gate::settle`'s own reading of the same column.
    fn remaining(
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Option<std::time::Duration> {
        let seconds = phase.deadline_seconds?;
        let deadline = started_at + TimeDelta::try_seconds(i64::from(seconds))?;
        Some(
            (deadline - now)
                .to_std()
                .unwrap_or(std::time::Duration::ZERO),
        )
    }

    /// MOD-37 M4 D1 (review L3): [`Self::remaining`] as an instant on tokio's monotonic clock,
    /// fixed when the remainder is read, so the session's start counts against it. A remainder
    /// past the platform's last instant reads as no deadline, as `remaining` reads one too large
    /// for a `TimeDelta`.
    fn deadline_at(
        &self,
        phase: &SnapshotPhase,
        started_at: DateTime<Utc>,
    ) -> Option<tokio::time::Instant> {
        let left = Self::remaining(phase, started_at, self.now())?;
        tokio::time::Instant::now().checked_add(left)
    }

    /// `running -> failed`, then the run, with `reason` as `run.failure` (`docs/ANA-2.md:639`).
    ///
    /// The one shape both of the walk's hard failures use: stage 3's missing input, and any error
    /// escaping the region where a step is live. `false` means the compare-and-set found the step
    /// somewhere other than `running` — another process settled it — and the run is then **not**
    /// failed, because it is no longer this call's to end (plan D17).
    async fn fail_hard(
        &self,
        run: &Run,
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
        self.end_run(run.id, RunStatus::Failed, Some(reason), now)
            .await?;
        // Plan D36's rule is "after every terminal `finish_run`", and this is the one both of the
        // walk's hard failures pass through — stage 3's missing input and any error escaping the
        // region where a step is live. Putting it here rather than at the two call sites is what
        // makes "every" true.
        self.cleanup_walk(run.id).await?;
        Ok(true)
    }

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
    async fn drive_group(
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
    async fn group_base(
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
    fn walk_run_branches(run: &Run, snapshot: &GraphSnapshot) -> BTreeMap<RepoId, String> {
        if run.is_driven() {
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
    async fn run_branch_base(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
    ) -> Result<Option<BTreeMap<RepoId, String>>, EngineError> {
        let branches = Self::walk_run_branches(run, snapshot);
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
    async fn fail_group_before_a_token(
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
    async fn fail_refused_group(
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
    async fn run_candidate(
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
    async fn release_trees(&self, step: &RunStep, trees: &[RunStepTree]) {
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
    async fn candidate_live(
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
    async fn fail_candidate(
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
    async fn admit_planner(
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
    async fn admit_parts(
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
    async fn refuse_admission(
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
    async fn drive_parts(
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
    async fn run_part(&self, stage: PartStage<'_>) -> Result<PartOutcome, EngineError> {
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
    async fn part_live(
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
    async fn cancel_parts(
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
    async fn refuse_part(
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
    async fn fail_part(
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

    /// Plan D59's `Select`: route a settled group (plan D49) and land it.
    ///
    /// A judge row already in the slot is a crash's leftover: a `failed` one re-parks with its
    /// own reason and is **not** re-run (D59), and a `pending` one is run with the passing set
    /// recomputed. Otherwise `fanout::route` decides — the group's retry or failure under `never`,
    /// D50's park, the one passing candidate's win (with plan D77's note), or the judge.
    async fn select_stage(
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
    async fn reconcile_winner(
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
    async fn park_selection(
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
    async fn shared_checkout_note(&self, slot: &[RunStep]) -> Result<String, EngineError> {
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
    async fn run_judge(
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
    async fn settle_judge(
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
    async fn judge_prompts(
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
    async fn judge_row(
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
    async fn create_judge(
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
    async fn judge_sessions(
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
    async fn judge_calls(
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
    async fn fail_judge(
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
    async fn refuse_judge_secrets(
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
    async fn reconcile_done_step(
        &self,
        run: &Run,
        step: &RunStep,
        siblings: &[StepId],
    ) -> Result<Option<Rest>, EngineError> {
        let trees = self.parts.store.step_trees(step.id).await?;
        let branches = match Self::snapshot_of(run) {
            Ok(snapshot) => Self::walk_run_branches(run, &snapshot),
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
    async fn sync_folders(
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
    async fn park_run(&self, run: &Run, step: &RunStep, reason: &str) -> Result<Rest, EngineError> {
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
    async fn cleanup_walk(&self, run: RunId) -> Result<(), EngineError> {
        if self.walks.defer_cleanup(run) {
            return Ok(());
        }
        self.cleanup_now(run).await
    }

    /// [`Self::cleanup_run`]'s body: every step's trees handed to `isolator.cleanup`.
    async fn cleanup_now(&self, run: RunId) -> Result<(), EngineError> {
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
            if row.is_driven() && row.status.is_terminal() {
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
    async fn fail_before_a_token(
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
    async fn refuse_prompt(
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
    async fn block_and_fail(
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
    async fn block_and_fail_text(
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
    async fn assemble_prompt(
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
    async fn toolbox_choices(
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
    fn caps_of(&self, candidate: &SnapshotCandidate) -> htui_agent::driver::DriverCaps {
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
    async fn with_excerpts(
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
    fn command_run_exposed(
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
    async fn phase_spec(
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
    async fn phase_skills(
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
    async fn forwarded(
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
    async fn changed_paths(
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
    async fn session(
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
    async fn open_recorder(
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
    async fn allowance(&self, run: &Run) -> Result<Option<Allowance>, EngineError> {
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
    async fn secrets_ready(&self, run: &Run) -> Result<Result<(), SecretError>, EngineError> {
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
    async fn check_env_files(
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
    async fn warn_env_files(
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
    async fn drive_once(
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
    async fn start_session(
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
    async fn note_opening(&self, step: StepId, opening: StepOpening) {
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
    async fn open_tools(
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
    fn now(&self) -> DateTime<Utc> {
        self.parts.clock.now()
    }

    /// MOD-44 M3 P48: the prompt's `box` section: the box `run`'s sessions run on. A run whose
    /// target box is this box makes no read; a driven run's is read through the graph source,
    /// falling back to this box's when the source reads no boxes or the row is gone.
    async fn work_box_profile(&self, run: &Run) -> Result<BoxProfile, EngineError> {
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
    fn lease_times(&self) -> LeaseTimes {
        LeaseTimes::from_app(&self.parts.app)
    }

    /// The instant a lease sent at `sent` lapses by at the earliest, on tokio's monotonic clock
    /// (MOD-41 plan D3): `sent` plus the TTL. A TTL that is not a positive span adds nothing, and
    /// one past the platform's last instant answers `sent`, so the heartbeat fences at once
    /// rather than panicking (blueprint F-4).
    fn lease_until(&self, sent: tokio::time::Instant) -> tokio::time::Instant {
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
    const fn gate_context<'r>(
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
    async fn unpark(&self, run: &Run, now: DateTime<Utc>) -> Result<bool, EngineError> {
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
    async fn move_step(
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
    async fn park_the_run(&self, run: RunId, now: DateTime<Utc>) -> Result<(), EngineError> {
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
    async fn move_run(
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
    async fn resting(&self, run: &Run) -> Result<Rest, EngineError> {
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
    fn snapshot_of(run: &Run) -> Result<GraphSnapshot, EngineError> {
        crate::command::snapshot_of(run)
    }

    /// Tell the sink a step just went live (R-40). A chat run has no item and is never walked.
    fn step_started(&self, run: &Run, step: StepId) {
        if let Ok(item) = Self::item_of(run) {
            self.parts.sink.started(item, run.id, step);
        }
    }

    /// A graph run always has an item; a chat run (`item_id IS NULL`) is MOD-2's and never reaches
    /// the walk.
    fn item_of(run: &Run) -> Result<ItemId, EngineError> {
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
    fn phase_at(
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
    fn node_at(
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
    fn candidate_of(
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
    async fn output_of(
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
    async fn item(&self, id: ItemId) -> Result<Item, EngineError> {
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
    async fn run(&self, id: RunId) -> Result<Run, EngineError> {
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
    async fn project(&self, id: ProjectId) -> Result<Project, EngineError> {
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
    async fn step(&self, run: RunId, step: StepId) -> Result<RunStep, EngineError> {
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
    async fn item_kind_name(&self, item: &Item) -> Result<String, EngineError> {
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
    fn project_settings(project: &Project) -> ProjectSettings {
        serde_json::from_value(project.settings.clone()).unwrap_or_default()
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
