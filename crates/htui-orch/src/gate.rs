//! The gate: the three-valued settle outcome (plan D2), ANA-2 §4.2's gate table, the `review`
//! front-matter verdict parser (plan D10, ANA-5 §12 criterion 16) and the loops over edges
//! (MOD-138 M2 D7: `R-ORCH-3`'s review loop is the `changes_requested` one) with their
//! no-progress predicate (plan D4, D5, D11).
//!
//! Stage 6 of the walk is the only place a gate is evaluated, and it is evaluated against a value
//! rather than against a driver: [`settle`] is a pure function of what the session produced, so the
//! whole of ANA-2 `:436-441` is table-testable without a store, a clock or an agent, and
//! [`apply`] is the only half that writes.

use chrono::{DateTime, TimeDelta, Utc};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, StopReason};
use htui_agent::record::CapBreach;
use htui_core::model::{
    BatchId, BoxId, Document, EdgeKind, Gate, GateOutcome, GraphSnapshot, ItemId, NewNote, Note,
    NoteId, Run, RunId, RunStatus, RunStep, SnapshotEdge, SnapshotPhase, Status, StepId, StepRole,
    StepStatus, UserId, VerifyOutcome,
};
use htui_core::prompt::digest::{canonical, sha256_hex};
use htui_core::store::{ParkOutcome, StepFence, StoreError};

use crate::command::{EngineError, Rest, stale_run, stale_step};
use crate::isolate::Clock;
use crate::status::{RunFailure, latest_at, may_attempt, winner_at};

// ---------------------------------------------------------------------------------------------
// The verdict parser (plan D10, ANA-5 `:1322-1336`)
// ---------------------------------------------------------------------------------------------

/// What a `review` document's front matter says (ANA-5 `:1327-1331`, plan D10).
///
/// The grammar is exactly three lines at the very start of the body — `---`, `verdict: <value>`,
/// `---` — with no other keys.
///
/// **Only [`RequestChanges`](Verdict::RequestChanges) rejects.** ANA-5 `:1334-1336` says the
/// opposite in as many words ("a document whose first line is not `---` … is treated as
/// `request-changes` by MOD-4 with a note"), and plan **D10 overrides it**: treating silence as a
/// rejection burns `R-ORCH-3`'s retry budget on a parse bug, which is the expensive side of a coin
/// the document did not call. The unexpected value is not lost — it is recorded on the step's
/// `gate_note` by [`settle`], so an operator reading the Runs tab sees exactly what the agent
/// wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// `verdict: approve`.
    Approve,
    /// `verdict: request-changes`, the one value that rejects.
    RequestChanges,
    /// Three well-formed lines naming a value in neither vocabulary; carried verbatim (trimmed).
    Other(String),
    /// No front matter at all, or one that does not parse.
    Absent,
}

/// Line 2 of a well-formed three-line front matter, trimmed of its line ending, or `None`.
///
/// CRLF is folded here rather than by a caller: a review written on Windows is the same review,
/// and `document.body` is stored verbatim.
fn front_matter(body: &str) -> Option<&str> {
    let mut lines = body
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    // Exactly `---`, with no trailing whitespace: ANA-5 fixes the fence bytes, and a fence that is
    // "almost" right is a document whose author meant something this parser must not guess at.
    if lines.next()? != "---" {
        return None;
    }
    let verdict = lines.next()?;
    if lines.next()? != "---" {
        return None;
    }
    Some(verdict)
}

/// Parses a `review` document body's front matter (ANA-5 `:1327-1331`).
///
/// The `verdict:` key is matched case-insensitively — `VERDICT: Approve` is an approval — while the
/// *value* is trimmed and compared lowercased. [`Verdict::Other`] keeps the value as the agent
/// wrote it (trimmed only), because that string is what an operator reads back.
#[must_use]
pub fn parse_verdict(body: &str) -> Verdict {
    let Some(line) = front_matter(body) else {
        return Verdict::Absent;
    };
    let Some((key, value)) = line.split_once(':') else {
        return Verdict::Absent;
    };
    if !key.trim().eq_ignore_ascii_case("verdict") {
        return Verdict::Absent;
    }
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        "approve" => Verdict::Approve,
        "request-changes" => Verdict::RequestChanges,
        _ => Verdict::Other(value.to_owned()),
    }
}

// ---------------------------------------------------------------------------------------------
// The settle outcome (plan D2, ANA-2 `:436-441`)
// ---------------------------------------------------------------------------------------------

/// Why a step settled `failed`, in the vocabulary of the step's own `gate_note`.
///
/// Distinct from [`RunFailure`] on purpose: `RunFailure` is `run.failure`'s vocabulary (plan D12)
/// and ANA-2 gives it no word for a refusal, a cap breach or an elapsed deadline, because those are
/// facts about *this step* and a later attempt may not repeat them. Only
/// [`MissingOutput`](StepFailure::MissingOutput) is both, which is why it is the one variant that
/// maps across ([`StepFailure::run_failure`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepFailure {
    /// The driver failed, or the stream closed before its `done` (`DriverError::Closed`).
    Driver(String),
    /// `done` with `refusal`, `max_tokens` or `max_turn_requests` (`docs/ANA-2.md:439`).
    Stopped(StopReason),
    /// `R-AGT-7`'s cap was reached and the recorder cancelled the turn. `batch` names the queue
    /// batch when its remainder was the binding term of the session's allowance (MOD-12 M2 D6).
    CapBreached {
        /// The binding batch, or `None` for the run's own cap.
        batch: Option<BatchId>,
    },
    /// The step outlived `SnapshotPhase::deadline_seconds` (plan D8's *step* deadline; the verify
    /// deadline of `:515` is milestone 3's and is a different clock).
    DeadlineElapsed,
    /// No document of the phase's `output_kind` was produced by this step (`:430`).
    MissingOutput,
    /// `run_step.verify_outcome = 'fail'`. Produced since milestone 3: `crate::verify` runs the
    /// phase's `verify_command` between stage 4 and stage 5 and the engine hands its outcome here.
    /// Milestone 2 matched it with no writer, which is why milestone 3 added one and no branch.
    VerifyFailed,
    /// MOD-139 M3 D6: integrate's post-check (Confirm 2(a) included) refused its capture: done
    /// parts whose tips its branch does not hold, or whose changed paths it does not change.
    IntegrateIncomplete {
        /// The divided node's name.
        node: String,
        /// The failing parts' keys, plan order.
        parts: Vec<String>,
    },
}

impl core::fmt::Display for StepFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Driver(message) => write!(f, "driver: {message}"),
            Self::Stopped(reason) => write!(f, "stop_reason: {reason}"),
            Self::CapBreached { batch: None } => f.write_str("cap breached"),
            Self::CapBreached { batch: Some(batch) } => write!(f, "cap breached (batch {batch})"),
            Self::DeadlineElapsed => f.write_str("deadline elapsed"),
            Self::MissingOutput => f.write_str("missing_output"),
            Self::VerifyFailed => f.write_str("verify_outcome: fail"),
            Self::IntegrateIncomplete { node, parts } => {
                f.write_str(&crate::status::integrate_incomplete(node, parts))
            }
        }
    }
}

impl StepFailure {
    /// The `run.failure` vocabulary word for this failure, when D12 has one.
    #[must_use]
    pub fn run_failure(&self) -> Option<RunFailure> {
        match self {
            Self::MissingOutput => Some(RunFailure::MissingOutput),
            Self::IntegrateIncomplete { node, parts } => Some(RunFailure::IntegrateIncomplete {
                node: node.clone(),
                parts: parts.clone(),
            }),
            _ => None,
        }
    }

    /// What `run.failure` is written with when this failure ends the run.
    ///
    /// D12's word when there is one, this failure's own sentence otherwise: `finish_run` refuses a
    /// `failed` move with no text (blueprint A-3), so "no word for it" cannot mean "no text".
    #[must_use]
    pub fn run_failure_text(&self) -> String {
        self.run_failure()
            .map_or_else(|| self.to_string(), |failure| failure.to_string())
    }
}

/// ANA-2 §4.2's three-valued settle outcome (`docs/ANA-2.md:436-441`).
///
/// `ok` is **plan D2's** reading: the output document is present and `verify_outcome` is anything
/// but `fail`. §4.2's own table writes it as `verify_outcome IN ('pass','unavailable')`, which
/// excludes `NULL` — and `NULL` is the normal case, because every seeded phase has
/// `verify_command: None` (`crates/htui-core/src/seed.rs:233`). Read literally, §4.2 settles every
/// seeded phase `failed` and validation criterion 1 becomes unreachable; §4.3's step table states
/// the same guard as `verify_outcome != 'fail'` (`:637`) and is the form adopted here.
///
/// `stop_reason = cancelled` is deliberately **not** a settle outcome (`:441`): a cancelled step is
/// `cancelled`, which is a status and not a verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settle {
    /// The step produced its artefact and nothing failed.
    Ok {
        /// A `gate_note` the step earned without failing: the "unrecognised verdict" record of
        /// plan D10. `None` for every other `ok`.
        ///
        /// **Not in the blueprint's §5.4 sketch**, which returns a unit `Ok` and leaves D10's
        /// "recorded verbatim in `gate_note`" with nowhere to travel. One value out of `settle` is
        /// cheaper than a second return channel.
        note: Option<String>,
    },
    /// Any of `:439`'s six conditions, first hit winning.
    Failed(StepFailure),
    /// A `review` phase whose front matter said `request-changes` (`:440`).
    Rejected {
        /// The review's own verdict line, which ANA-2 `:748` makes the step's `gate_note`.
        verdict_line: String,
    },
}

/// Everything [`settle`] reads. A struct rather than eight arguments so the order of the checks is
/// stated once, in the function, and not re-stated at every call site.
#[derive(Debug)]
pub struct SettleInput<'a> {
    /// What stage 4's `pump` answered. A closed stream is an `Err`, not a `done`.
    pub driver: &'a Result<DoneEvent, DriverError>,
    /// `RecorderSummary::cap_breach` (`R-AGT-7`).
    pub cap_breach: Option<CapBreach>,
    /// MOD-12 M2 D6: the batch whose remainder bound the session's allowance; read only with
    /// `cap_breach`.
    pub cap_batch: Option<BatchId>,
    /// When the step's own clock started: `run_step.started_at`, the `running` move, for a
    /// `fan_out = 1` step; the moment `prepare` answered for a fan-out candidate (plan D48), so a
    /// `shared_serialized` sibling is not charged for the per-repo lock wait.
    pub started_at: DateTime<Utc>,
    /// The clock's instant at stage 5.
    pub now: DateTime<Utc>,
    /// `SnapshotPhase::deadline_seconds`; `None` is "no step deadline".
    pub deadline_seconds: Option<u32>,
    /// MOD-37 M4 D1: the step deadline's timer cut the session (`Engine::drive_once`). Settles
    /// `DeadlineElapsed` whatever `now` says: the timer runs on tokio's clock and `now` on the
    /// engine's, and the two need not agree at the boundary (`deadline_elapsed` is a strict `>`).
    pub deadline_cut: bool,
    /// The document of the phase's `output_kind` produced by **this step**, if there is one.
    pub output: Option<&'a Document>,
    /// `run_step.verify_outcome`, from `crate::verify` (milestone 3, plan D30).
    ///
    /// `None` when the phase named no `verify_command` — the seeded shape, and the normal case —
    /// or when the session did not finish, which is blueprint A-3: a crashed session is already
    /// `Failed` by this function's first rule and a verify on it would record nothing. `None` is
    /// **not** `unavailable`: the latter is a command that was asked for and could not run.
    pub verify_outcome: Option<VerifyOutcome>,
    /// Whether the phase's front matter is read at all: the node has an outgoing
    /// `changes_requested` edge (`GraphSnapshot::reads_verdict`, MOD-138 M2 D7), which is what the
    /// walk passes (`crate::engine`'s stage 5). Not the node's name and not its `output_kind`: a
    /// node called `review` with no such edge passes its verdict unread (plan Q-D), and one called
    /// anything else with the edge reads it. On every lifted v1 graph the two readings agree but
    /// for a review placed first, which the lift gives no loop edge.
    pub reads_verdict: bool,
    /// MOD-139 M3 D6: integrate's post-check answer. `None` for every step but an integrate
    /// whose session returned `Ok`; an empty `parts` is a check that passed.
    pub unmerged: Option<Unmerged<'a>>,
}

/// MOD-139 M3 D6: the post-check's answer [`settle`] reads.
#[derive(Debug, Clone, Copy)]
pub struct Unmerged<'a> {
    /// The divided node (`divide::divided_name`).
    pub node: &'a str,
    /// The parts that failed, by key; empty = the check passed.
    pub parts: &'a [String],
}

/// MOD-139 M3 D6 (Confirm 3): the word a parked integrate's settle note carries.
pub const INTEGRATE_INCOMPLETE: &str = "integrate_incomplete";

/// ANA-2 §4.2's settle, first hit winning (`docs/ANA-2.md:436-441`).
///
/// The order is the table's own and is load-bearing twice over: a driver error outranks a missing
/// document, so a crashed session is not reported as an agent that forgot to write; and the
/// deadline outranks the document, so a step that produced its artefact an hour late still fails.
#[must_use]
pub fn settle(input: &SettleInput<'_>) -> Settle {
    let done = match input.driver {
        Ok(done) => done,
        Err(error) => return Settle::Failed(StepFailure::Driver(error.to_string())),
    };
    match done.stop_reason {
        StopReason::Refusal | StopReason::MaxTokens | StopReason::MaxTurnRequests => {
            return Settle::Failed(StepFailure::Stopped(done.stop_reason));
        }
        // `end_turn` is the happy path; `cancelled` is a status, not a verdict (`:441`).
        StopReason::EndTurn | StopReason::Cancelled => {}
    }
    if input.cap_breach.is_some() {
        return Settle::Failed(StepFailure::CapBreached {
            batch: input.cap_batch,
        });
    }
    if input.deadline_cut || deadline_elapsed(input) {
        return Settle::Failed(StepFailure::DeadlineElapsed);
    }
    let Some(output) = input.output else {
        return Settle::Failed(StepFailure::MissingOutput);
    };
    // MOD-139 M3 D6: the post-check outranks verify (ANA-33's post-check-then-verify) but never
    // a driver error, a stop, a cap, a deadline or a missing document.
    if let Some(found) = input.unmerged.filter(|found| !found.parts.is_empty()) {
        return Settle::Failed(StepFailure::IntegrateIncomplete {
            node: found.node.to_owned(),
            parts: found.parts.to_vec(),
        });
    }
    if input.verify_outcome == Some(VerifyOutcome::Fail) {
        return Settle::Failed(StepFailure::VerifyFailed);
    }
    if !input.reads_verdict {
        return Settle::Ok { note: None };
    }
    match parse_verdict(&output.body) {
        Verdict::RequestChanges => Settle::Rejected {
            verdict_line: front_matter(&output.body)
                .unwrap_or("verdict: request-changes")
                .trim()
                .to_owned(),
        },
        Verdict::Approve | Verdict::Absent => Settle::Ok { note: None },
        Verdict::Other(value) => Settle::Ok {
            note: Some(format!("verdict: {value} (unrecognised)")),
        },
    }
}

/// `now > started_at + deadline_seconds`, with a deadline that does not fit a `TimeDelta` read as
/// "no deadline" rather than as an instant failure.
fn deadline_elapsed(input: &SettleInput<'_>) -> bool {
    let Some(seconds) = input.deadline_seconds else {
        return false;
    };
    let Some(window) = TimeDelta::try_seconds(i64::from(seconds)) else {
        return false;
    };
    input.now > input.started_at + window
}

// ---------------------------------------------------------------------------------------------
// The gate table and its writes (ANA-2 `:446-452`, blueprint §5.5)
// ---------------------------------------------------------------------------------------------

/// What the walk holds while it writes a gate answer or runs the loop.
///
/// A borrowed bundle rather than eight arguments repeated across [`apply`] and [`edge_loop`]:
/// both need the same seven things, and the engine builds it once per iteration.
#[derive(Debug)]
pub struct GateContext<'a, S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd> {
    /// The store every write goes through.
    pub store: &'a S,
    /// Plan D8's clock: every instant below comes from here and from nowhere else.
    pub clock: &'a C,
    /// The run row as it was read at the top of this iteration.
    pub run: &'a Run,
    /// The run's own `graph_snapshot`, decoded. Invariant 2: never the live graph.
    pub snapshot: &'a GraphSnapshot,
    /// `item_note.created_by` for the notes the escalation writes.
    pub user: UserId,
    /// `item_note.box_id`.
    pub box_id: BoxId,
    /// The walk's lease, `StepFence::Lease(parts.owner)`, which the gate's pass and park write
    /// under (MOD-37 R-5).
    pub fence: StepFence,
    /// MOD-138 M3 D3 (F6, T3 repair 1): the walk this gate write runs in, which says whether a
    /// sibling node of it may have parked the run; `None` outside a walk. Only then does a park
    /// accept a run that already reads `awaiting_approval`: any other parked run is another
    /// writer's, and plan D125/D145's `StaleWrite` stands.
    pub walk: Option<&'a dyn WalkPark>,
    /// MOD-164 D11: who writes the run's terminal `finish_run` when the gate ends it — the
    /// engine's `end_run`, which captures first. `None` writes `finish_run` here directly.
    pub end: Option<&'a E>,
}

/// MOD-164 D11: the run end a [`GateContext`] hands its terminal `finish_run` to. The engine
/// implements it with `end_run`, so a run the gate ends gets its capture step first.
pub trait RunEnd: Sync {
    /// Ends `run` at `to` with `failure` at `at`: whatever the end owes, then `finish_run`.
    ///
    /// # Errors
    /// What the end and `finish_run` raise.
    fn end(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<(), EngineError>>;
}

/// The [`RunEnd`] of a [`GateContext`] with `end: None`, which names none: never built.
#[derive(Debug)]
pub enum NoEnd {}

impl RunEnd for NoEnd {
    async fn end(
        &self,
        _run: RunId,
        _to: RunStatus,
        _failure: Option<&str>,
        _at: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        match *self {}
    }
}

/// The run's terminal write from the gate: through [`GateContext::end`] when the engine named
/// one (MOD-164 D11), else `finish_run` directly.
async fn finish<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    to: RunStatus,
    failure: &str,
    at: DateTime<Utc>,
) -> Result<(), EngineError> {
    match ctx.end {
        Some(end) => end.end(ctx.run.id, to, Some(failure), at).await,
        None => Ok(ctx
            .store
            .finish_run(ctx.run.id, to, Some(failure), at)
            .await?),
    }
}

/// MOD-138 M3 D3 (F6): the open walk a [`GateContext`] runs in, asked by a park whether the run it
/// finds parked may be a sibling's park. The engine's walk registry answers it.
pub trait WalkPark: core::fmt::Debug + Sync {
    /// Whether a sibling of the caller's node future may have parked `run`: a walk of it is open
    /// with another future in flight, or one of its futures parked already.
    fn shares_park(&self, run: RunId) -> bool;
}

impl<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd> GateContext<'_, S, C, E> {
    /// The run's item, or `None` for a chat run (which the walk never produces).
    const fn item(&self) -> Option<ItemId> {
        self.run.item_id
    }

    /// One item compare-and-set, with a stale `from` treated as "already moved" (plan D17).
    ///
    /// Every pair passed to this is checked against `Status::can_move_to` (`open ↔ blocked`,
    /// MOD-144) at its call site, because an illegal pair is a `Constraint` and not an `Ok(false)`
    /// (blueprint H-1).
    async fn move_item(&self, from: Status, to: Status) -> Result<bool, EngineError> {
        let Some(item) = self.item() else {
            return Ok(false);
        };
        Ok(self.store.transition(item, from, to).await?)
    }
}

/// Where the gate left the walk.
///
/// **The blueprint's §5.5 signature returns a bare `Rest`**, which cannot express either of the
/// two outcomes that are not rests: a `never`/`on_failure` pass leaves the run `running` with more
/// positions to walk, and a `never` failure inside budget owes a *new attempt* that only stage 1
/// may create — the capability interlock has to run again, and `gate.rs` holds no selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// The step is `done`; the walk moves on.
    Advance,
    /// A loop retired its region (plan D5, MOD-138 M2 D7) and the walk re-derives from the rows, where
    /// the cursor creates the loop's next attempt. **Nothing is reconciled** (plan D135): the
    /// retired review's commits stay on its labelled branch and never reach the primary.
    Retired,
    /// The step is `failed` and the budget holds: stage 1 admits `(position, attempt)`.
    Retry {
        /// The step's own position.
        position: i32,
        /// The attempt to create.
        attempt: i32,
    },
    /// The walk stops here.
    Rest(Rest),
}

/// ANA-2 §4.2's gate table (`docs/ANA-2.md:446-452`), and the only half of the gate that writes.
///
/// Three rows of the table and their writes:
///
/// - **park** — `park_step`, under the walk's fence: the step and the run `running ->
///   awaiting_approval`, one transaction (MOD-37 R-5, which closes blueprint F-K and H-10);
///   `park_step` writes no item (MOD-144: the parked run is what reads *needs you*). A refused
///   park writes nothing. A park written before R-5 could stop between its moves, which is what
///   recovery's D96 branch repairs.
/// - **done + skipped** — `pass_step`, under the walk's fence: `running -> done` with
///   `gate_outcome = 'skipped'` and the settle's note as `gate_note` (MOD-37 R-5, which closes
///   blueprint H-9).
/// - **fail run** — `transition_step(Running -> Failed)` then `finish_run(run, Failed, …)` (plan
///   D7), which writes no item (MOD-144).
///
/// Every step and run compare-and-set honours `Ok(false)` (plan D125): the row was moved by
/// another writer, so the answer is [`EngineError::StaleWrite`] and nothing after the refused move
/// is written. The item moves keep plan D17's "already moved" reading.
///
/// # Errors
/// [`EngineError::StaleWrite`], and every [`EngineError`] the writes can raise.
pub async fn apply<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    phase: &SnapshotPhase,
    settle: Settle,
) -> Result<Landing, EngineError> {
    let now = ctx.clock.now();
    match (phase.gate_effective, settle) {
        // MOD-138 M2 D8 (plan Q-B): a node with an outgoing `asks_you` edge stops after every
        // `ok` settle, whatever its own gate says (auto mode's downgrade included). A failed or
        // rejected settle keeps the node's own gate, below.
        (_, Settle::Ok { note }) if asks_you(ctx.snapshot, &phase.name) => {
            Box::pin(asks_you_stop(ctx, step, phase, note.as_deref(), now)).await
        }
        // `always` parks on every outcome; `on_failure` and `never` park on none of the three
        // without first being told which one it is, so the two arms below split on the outcome.
        (Gate::Always, outcome) => {
            note_step(ctx, step, gate_note(&outcome).as_deref(), now).await?;
            park(ctx, step, phase).await
        }
        (Gate::OnFailure | Gate::Never, Settle::Ok { note }) => {
            note_step(ctx, step, note.as_deref(), now).await?;
            if !ctx
                .store
                .pass_step(ctx.fence, step.id, note.as_deref(), now)
                .await?
            {
                return Err(stale_step(
                    ctx.run.id,
                    step.id,
                    StepStatus::Running,
                    StepStatus::Done,
                ));
            }
            Ok(Landing::Advance)
        }
        (Gate::OnFailure, outcome @ (Settle::Failed(_) | Settle::Rejected { .. })) => {
            note_step(ctx, step, gate_note(&outcome).as_deref(), now).await?;
            park(ctx, step, phase).await
        }
        (Gate::Never, Settle::Failed(failure)) => {
            note_step(ctx, step, Some(&failure.to_string()), now).await?;
            // MOD-138 M2 D7: a node with a `fails` edge loops over it instead of retrying itself.
            // MOD-139 M2 D6 (blueprint P-7): a divided node's edge sits on its integrate node,
            // whose name `divided_name` gives; every other phase's is its own.
            let fails = crate::walk::Graph::of(ctx.snapshot)
                .loop_edge(crate::divide::divided_name(phase), EdgeKind::Fails)
                .cloned();
            let Some(edge) = fails else {
                return retry_or_fail(ctx, step, phase, &failure, now).await;
            };
            move_step(ctx, step.id, StepStatus::Running, StepStatus::Failed, now).await?;
            let step = reread(ctx, step).await?;
            let outcome = Box::pin(edge_loop(ctx, &step, &edge)).await?;
            Ok(landing(outcome, &edge, &step))
        }
        (Gate::Never, Settle::Rejected { verdict_line }) => {
            // Both entry points converge on `edge_loop` with identical rows, which is what plan
            // D4's "one routine" costs: the automatic path parks the step first, because
            // `answer_gate` is a compare-and-set on `awaiting_approval` and there is no other
            // writer that records `gate_outcome = 'rejected'` with the note.
            move_step(
                ctx,
                step.id,
                StepStatus::Running,
                StepStatus::AwaitingApproval,
                now,
            )
            .await?;
            reject_step(ctx.store, ctx.run.id, step.id, verdict_line.clone(), now).await?;
            let step = reread(ctx, step).await?;
            // `Rejected` is settled only by a node that reads its verdict, which is having this
            // edge (MOD-138 M2 D7), so `None` is a snapshot no resolve wrote.
            let changes = crate::walk::Graph::of(ctx.snapshot)
                .loop_edge(&phase.name, EdgeKind::ChangesRequested)
                .cloned();
            let Some(edge) = changes else {
                no_target(ctx, now).await?;
                return Ok(Landing::Rest(Rest {
                    run: RunStatus::Failed,
                    position: Some(step.position),
                    failure: Some(RunFailure::NoLoopTarget),
                }));
            };
            let outcome = Box::pin(edge_loop(ctx, &step, &edge)).await?;
            Ok(landing(outcome, &edge, &step))
        }
    }
}

/// The `gate_note` a settled outcome earns, if any.
fn gate_note(settle: &Settle) -> Option<String> {
    match settle {
        Settle::Ok { note } => note.clone(),
        Settle::Failed(failure) => Some(failure.to_string()),
        Settle::Rejected { verdict_line } => Some(verdict_line.clone()),
    }
}

/// Records why a step settled the way it did, on the **item**: the row a human is already
/// reading, so a parked step never lacks a readable reason (ANA-2 invariant 7,
/// `docs/ANA-2.md:132-135`).
///
/// **Blueprint H-9.** A pass also writes the note to `run_step.gate_note` through `pass_step`
/// (MOD-37 R-5); the item note stays. A park leaves `gate_note` NULL until a human answers:
/// `park_step` writes no note, and `answer_gate` is the gate's answer, not its question.
///
/// A settle with nothing to say writes nothing: the happy path adds no rows.
async fn note_step<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    note: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    let (Some(note), Some(item)) = (note, ctx.item()) else {
        return Ok(());
    };
    ctx.store
        .add_note(NewNote {
            id: NoteId::new(),
            item_id: item,
            body: format!(
                "step `{}` attempt {}: {note}",
                step.phase_name, step.attempt
            ),
            created_by: ctx.user,
            box_id: Some(ctx.box_id),
            via_step_id: Some(step.id),
            created_at: now,
        })
        .await?;
    Ok(())
}

/// A gate park: the step, the run and the item in one transaction under the walk's fence (MOD-37
/// R-5, closing blueprint H-10). A step or run another writer moved first is
/// [`EngineError::StaleWrite`], and nothing is written. The store's future is boxed so the
/// Postgres transaction stays out of [`apply`]'s frame.
///
/// MOD-138 M3 D3 (V15, blueprint §3.7): a run a sibling node of the walk parked first is parked
/// already, so only the step moves (`running -> awaiting_approval`); the store's `park_step`
/// moves both or neither, so the move is made here. Its note was written before the park.
async fn park<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    phase: &SnapshotPhase,
) -> Result<Landing, EngineError> {
    match Box::pin(ctx.store.park_step(ctx.fence, step.id)).await? {
        ParkOutcome::Parked => {}
        ParkOutcome::StepMoved => {
            return Err(stale_step(
                ctx.run.id,
                step.id,
                StepStatus::Running,
                StepStatus::AwaitingApproval,
            ));
        }
        ParkOutcome::RunMoved => {
            if !sibling_parked(ctx).await? {
                return Err(stale_run(
                    ctx.run.id,
                    RunStatus::Running,
                    RunStatus::AwaitingApproval,
                ));
            }
            move_step(
                ctx,
                step.id,
                StepStatus::Running,
                StepStatus::AwaitingApproval,
                ctx.clock.now(),
            )
            .await?;
        }
    }
    Ok(Landing::Rest(Rest {
        run: RunStatus::AwaitingApproval,
        position: Some(phase.position),
        failure: None,
    }))
}

/// MOD-138 M2 D8: whether `node` has any outgoing `asks_you` edge, forward or back.
#[must_use]
pub fn asks_you(snapshot: &GraphSnapshot, node: &str) -> bool {
    snapshot
        .walk_edges()
        .iter()
        .any(|edge| edge.from == node && edge.kind == EdgeKind::AsksYou)
}

/// MOD-138 M2 D8 (plan Q-B), blueprint §1.5: the stop of a node with an outgoing `asks_you`
/// edge after an `ok` settle.
///
/// 1. The settle's own note, as every gate writes it ([`note_step`]).
/// 2. The stop note (blueprint §3.4, [`stop_note`]): what approve takes, what reject or accept
///    artifact declines, and that the work lands either way. It is also the marker
///    [`stopped_to_ask`] reads: a human's reject declines only this stop, never the park of a
///    failed settle at the node's own gate (plan D8).
/// 3. The park ([`park`]), whatever `gate_effective` says.
/// 4. When the node's back `asks_you` edge has a target that ran and no budget left
///    ([`crate::walk::loop_budget_left`]), the stop is also the loop's escalation (D7): the
///    [`loop_failure`] note and failure. A back edge whose target has no row (a decision skipped
///    it, or it never ran) is set aside (blueprint A4, T5 repair 2): no `Loop` is owed over it
///    and it never escalates. The item is **not** blocked (blueprint A9): the stop is already
///    the checkpoint a human answers, and approve then walks on, since no `Loop` is owed.
///
/// The shared validator refuses a back `asks_you` edge beside another `asks_you` edge (rule W5 of
/// `walk_refusal`, MOD-138 M3 D8: at save and at resolve), so the node has forward `asks_you`
/// edges only, or exactly one back one; only the first back edge is read.
async fn asks_you_stop<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    phase: &SnapshotPhase,
    note: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Landing, EngineError> {
    note_step(ctx, step, note, now).await?;
    let graph = crate::walk::Graph::of(ctx.snapshot);
    let forward: Vec<&SnapshotEdge> = graph.forward_asks_you(&phase.name).collect();
    // R1 (E1): resolve refuses a back `asks_you` edge beside another `asks_you` edge, so a node
    // that stops here has forward edges only, or exactly this one back edge.
    let back_edge = graph.back_asks_you(&phase.name).next();
    let steps = match back_edge {
        Some(_) => ctx.store.run_steps(ctx.run.id).await?,
        None => Vec::new(),
    };
    let back = back_edge.map(|edge| {
        let ran = ctx
            .snapshot
            .phases
            .iter()
            .find(|phase| phase.name == edge.to)
            .is_some_and(|target| latest_at(&steps, target.position).is_some());
        // Blueprint A4: a back edge whose target has no row (a decision skipped it, or it never
        // ran) is neither open nor spent: the walk owes no `Loop` over it, `edge_loop` reads it
        // as `NoTarget`, and it is never the loop's escalation.
        if !ran {
            BackAsksYou::NeverRan(edge)
        } else if crate::walk::loop_budget_left(ctx.snapshot, &steps, edge) {
            BackAsksYou::Open(edge)
        } else {
            BackAsksYou::Spent(edge)
        }
    });
    // Blueprint A3: a node that reads its verdict loops a reject over `changes_requested`.
    let changes = graph
        .loop_edge(&phase.name, EdgeKind::ChangesRequested)
        .map(|edge| edge.to.as_str());
    if let Some(item) = ctx.item() {
        ctx.store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body: stop_note(step, &forward, back, changes),
                created_by: ctx.user,
                box_id: Some(ctx.box_id),
                via_step_id: Some(step.id),
                created_at: now,
            })
            .await?;
    }
    let landing = park(ctx, step, phase).await?;
    let Some(BackAsksYou::Spent(edge)) = back else {
        return Ok(landing);
    };
    let target = ctx
        .snapshot
        .phases
        .iter()
        .find(|candidate| candidate.name == edge.to);
    let attempts = target
        .and_then(|target| latest_at(&steps, target.position))
        .map_or(0, |row| row.attempt);
    if let Some(item) = ctx.item() {
        ctx.store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body: escalation_note(edge, &edge.to, attempts, LoopStop::Exhausted),
                created_by: ctx.user,
                box_id: Some(ctx.box_id),
                via_step_id: Some(step.id),
                created_at: now,
            })
            .await?;
    }
    Ok(Landing::Rest(Rest {
        run: RunStatus::AwaitingApproval,
        position: Some(phase.position),
        failure: Some(loop_failure(edge, attempts)),
    }))
}

/// The head of every stop note of `step`, which [`stopped_to_ask`] matches.
fn stop_head(step: &RunStep) -> String {
    format!(
        "step `{}` attempt {} waits on you: ",
        step.phase_name, step.attempt
    )
}

/// The one back `asks_you` edge of a node that stops to ask (R1, E1), by what approve does over
/// it.
#[derive(Debug, Clone, Copy)]
enum BackAsksYou<'e> {
    /// Its target ran and has budget left: approve loops back to it.
    Open(&'e SnapshotEdge),
    /// Its target ran and its budget is spent: no target; the stop is the escalation (D7, A9).
    Spent(&'e SnapshotEdge),
    /// Its target has no row (a decision skipped it, or it never ran): no target, no escalation
    /// (blueprint A4).
    NeverRan(&'e SnapshotEdge),
}

/// Blueprint §3.4's stop note: ``step `{name}` attempt {attempt} waits on you: approve takes
/// {targets}; reject or accept artifact declines {it|them}, and the step's work lands either way;
/// retry redoes the step``. The targets are the forward ones, or the one back edge with budget
/// left marked `(loops back)`: resolve refuses a back `asks_you` edge beside another (R1, E1).
///
/// Three shapes say something else, because approve or reject does something else there:
/// - a back edge whose budget is spent is no target (approve walks on, D7, blueprint A9):
///   ``approve walks on (the loop back to `plan` is spent)``;
/// - a back edge whose target has no row is no target either: ``approve walks on (`plan` never
///   ran, so there is no loop back to it)``;
/// - on a node that reads its verdict (`changes` names its `changes_requested` target, blueprint
///   A3) a reject loops and never declines: ``accept artifact declines {it|them}, and the step's
///   work lands; reject loops back to `{changes}`; retry redoes the step``.
fn stop_note(
    step: &RunStep,
    forward: &[&SnapshotEdge],
    back: Option<BackAsksYou<'_>>,
    changes: Option<&str>,
) -> String {
    let mut targets: Vec<String> = forward
        .iter()
        .map(|edge| format!("`{}`", edge.to))
        .collect();
    if let Some(BackAsksYou::Open(edge)) = back {
        targets.push(format!("`{}` (loops back)", edge.to));
    }
    let mut approve = if targets.is_empty() {
        "approve walks on".to_owned()
    } else {
        format!("approve takes {}", targets.join(", "))
    };
    match back {
        Some(BackAsksYou::Spent(edge)) => {
            approve.push_str(&format!(" (the loop back to `{}` is spent)", edge.to));
        }
        Some(BackAsksYou::NeverRan(edge)) => {
            approve.push_str(&format!(
                " (`{}` never ran, so there is no loop back to it)",
                edge.to
            ));
        }
        Some(BackAsksYou::Open(_)) | None => {}
    }
    let edges = forward.len() + usize::from(back.is_some());
    let them = if edges == 1 { "it" } else { "them" };
    let answers = match changes {
        Some(to) => format!(
            "accept artifact declines {them}, and the step's work lands; reject loops back to \
             `{to}`"
        ),
        None => format!(
            "reject or accept artifact declines {them}, and the step's work lands either way"
        ),
    };
    format!(
        "{}{approve}; {answers}; retry redoes the step",
        stop_head(step)
    )
}

/// MOD-138 M2 D8: whether `step`'s park is the `asks_you` stop of an `ok` settle, read from the
/// item's `notes`: `asks_you_stop` writes its stop note via the step before it parks, and no
/// other park does. A failed settle parks at the node's own gate with no stop note, and a human's
/// reject of that park is the ordinary one ([`crate::engine`]'s `rejection`), never a decline.
#[must_use]
pub fn stopped_to_ask(notes: &[Note], step: &RunStep) -> bool {
    let head = stop_head(step);
    notes
        .iter()
        .any(|note| note.via_step_id == Some(step.id) && note.body.starts_with(&head))
}

/// MOD-139 M3 D6 (Confirm 3, blueprint P-1): whether `step` is parked on its own
/// `integrate_incomplete` settle: the item note `note_step` wrote via the step,
/// ``step `<phase>` attempt <n>: integrate_incomplete:``. A park writes no `gate_note`.
#[must_use]
pub fn parked_unmerged(notes: &[Note], step: &RunStep) -> bool {
    let head = format!(
        "step `{}` attempt {}: {INTEGRATE_INCOMPLETE}:",
        step.phase_name, step.attempt
    );
    notes
        .iter()
        .any(|note| note.via_step_id == Some(step.id) && note.body.starts_with(&head))
}

/// The escalation's item note (blueprint §3.4), byte-identical to the review loop's for a
/// `changes_requested` edge: ``{loop_failure}: phase `{target}`, attempt {attempts}, stop reason
/// `{reason}` ``.
fn escalation_note(edge: &SnapshotEdge, target: &str, attempts: i32, reason: LoopStop) -> String {
    format!(
        "{}: phase `{target}`, attempt {attempts}, stop reason `{reason}`",
        loop_failure(edge, attempts)
    )
}

/// §4.2's `never` + `failed` cell: retry while the budget holds, else end the run.
///
/// The step is failed either way; what differs is whether a successor is created. The successor is
/// **not** created here — the walk's cursor creates it at `next_attempt`, which is the one place
/// that reads `max(attempt) + 1` from rows and therefore the one place that cannot trip
/// `UNIQUE (run_id, position, attempt, fanout_index)` (blueprint H-4).
async fn retry_or_fail<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    phase: &SnapshotPhase,
    failure: &StepFailure,
    now: DateTime<Utc>,
) -> Result<Landing, EngineError> {
    move_step(ctx, step.id, StepStatus::Running, StepStatus::Failed, now).await?;
    // The successor is named rather than created: `cursor` reads a `failed` latest attempt as a
    // rest (`crate::status::cursor`), so the walk would stop here — and only stage 1 may create a
    // step, because the capability interlock has to run for every attempt (plan D6).
    if may_attempt(step.attempt + 1, phase.retry_limit) {
        return Ok(Landing::Retry {
            position: phase.position,
            attempt: step.attempt + 1,
        });
    }
    finish(ctx, RunStatus::Failed, &failure.run_failure_text(), now).await?;
    Ok(Landing::Rest(Rest {
        run: RunStatus::Failed,
        position: Some(phase.position),
        failure: failure.run_failure(),
    }))
}

/// One step compare-and-set on the walk's path. `Ok(false)` is plan D125's
/// [`EngineError::StaleWrite`]: another writer moved the row first, and the walk writes nothing
/// further.
async fn move_step<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: StepId,
    from: StepStatus,
    to: StepStatus,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    if ctx.store.transition_step(step, from, to, now).await? {
        Ok(())
    } else {
        Err(stale_step(ctx.run.id, step, from, to))
    }
}

/// An automatic rejection's `answer_gate(Rejected, note)` on a step the walk has just parked:
/// `awaiting_approval -> failed`, with `note` as its `gate_note`. The gate's review rejection and
/// the engine's judge failure (plan D51) both write it.
///
/// Plan D144: `answer_gate` is a compare-and-set on `awaiting_approval`, so `Ok(false)` is plan
/// D125's [`EngineError::StaleWrite`]. Another writer answered or moved the step between the park
/// and this write, and the walk writes nothing further.
pub(crate) async fn reject_step<S: htui_core::store::WorkerStore + ?Sized>(
    store: &S,
    run: RunId,
    step: StepId,
    note: String,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    if store
        .answer_gate(step, GateOutcome::Rejected, Some(note), now)
        .await?
    {
        Ok(())
    } else {
        Err(stale_step(
            run,
            step,
            StepStatus::AwaitingApproval,
            StepStatus::Failed,
        ))
    }
}

/// MOD-138 M3 D3 (V15, F6): whether the walk's run reads `awaiting_approval` now **and** a
/// sibling node of the walk may have parked it ([`WalkPark::shares_park`], the engine twin's
/// rule). Outside a walk, or in one with no sibling to have parked it, a parked run is another
/// writer's (T3 repair 1), and the caller's `StaleWrite` stands (plan D125, D145).
async fn sibling_parked<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
) -> Result<bool, EngineError> {
    if !ctx.walk.is_some_and(|walk| walk.shares_park(ctx.run.id)) {
        return Ok(false);
    }
    Ok(ctx
        .store
        .run(ctx.run.id)
        .await?
        .is_some_and(|run| run.status == RunStatus::AwaitingApproval))
}

/// MOD-138 M3 D3 (blueprint §3.7): the run `running -> awaiting_approval`, or already there
/// because a sibling parked it first ([`sibling_parked`]). Any other status, and a run another
/// writer parked, is `stale_run`, as before.
async fn park_the_run<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    if ctx
        .store
        .transition_run(
            ctx.run.id,
            RunStatus::Running,
            RunStatus::AwaitingApproval,
            now,
        )
        .await?
        || sibling_parked(ctx).await?
    {
        return Ok(());
    }
    Err(stale_run(
        ctx.run.id,
        RunStatus::Running,
        RunStatus::AwaitingApproval,
    ))
}

/// Re-reads one step row after a write moved it (plan D16: nothing is remembered across a write).
async fn reread<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
) -> Result<RunStep, EngineError> {
    let steps = ctx.store.run_steps(ctx.run.id).await?;
    steps
        .into_iter()
        .find(|row| row.id == step.id)
        .ok_or(EngineError::Store(StoreError::NotFound {
            entity: "run_step",
            id: step.id.to_string(),
        }))
}

// ---------------------------------------------------------------------------------------------
// The loops over edges (plan D4, D5, D11; ANA-2 §4.4 `:712-753`; MOD-138 M2 D7)
// ---------------------------------------------------------------------------------------------

/// Why a loop stopped instead of running another iteration.
///
/// **Named `LoopStop` and not `StopReason`**, which is what the blueprint's §5.6 calls it: this
/// module already matches on `htui_agent::event::StopReason` inside [`settle`], and two types with
/// one name in one file is how a later milestone imports the wrong one — the same reason plan D15
/// refused a second `ResolvedPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopStop {
    /// The loop edge's budget is spent (`docs/ANA-2.md:716`): its `loop_limit`, else the
    /// target's `retry_limit` (MOD-138 M2 D7).
    Exhausted,
    /// Two consecutive attempts of the loop's target produced an identical `after_hash` per repo, "both
    /// `NULL`" included (`:735-739`).
    NoProgressHash,
    /// Two consecutive review documents are byte-identical after canonicalisation (`:735-739`).
    NoProgressReview,
}

impl core::fmt::Display for LoopStop {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Exhausted => "exhausted",
            Self::NoProgressHash => "no_progress_hash",
            Self::NoProgressReview => "no_progress_review",
        })
    }
}

/// What one turn of a loop decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopOutcome {
    /// The region was retired; the walk resumes at `(position, attempt)`, which the cursor
    /// creates.
    Resumed {
        /// The loop target's position.
        position: i32,
        /// The attempt the cursor will create there.
        attempt: i32,
    },
    /// Parked for a human: run `awaiting_approval`, item `blocked` (not for an `asks_you` loop,
    /// blueprint A9), note written.
    Escalated {
        /// `N` of `review loop exhausted after N attempts`: the target's attempt just judged.
        attempts: i32,
        /// Which predicate stopped it.
        reason: LoopStop,
    },
    /// The edge's target is not in the snapshot or never ran (blueprint A4); the run failed with
    /// `no_loop_target`.
    NoTarget,
}

/// MOD-138 M2 D7: one turn of a loop over `edge` (`changes_requested`, `fails` or a back
/// `asks_you`) out of `source`, the step the loop judges. `R-ORCH-3`'s review loop is the
/// `changes_requested` case, one routine for both of plan D4's entry points
/// (`docs/ANA-2.md:712-753`).
///
/// The caller has already left `source` where the loop finds it: `failed` (with `gate_outcome =
/// 'rejected'` and its `gate_note` for a verdict or a human's reject), or `done` + `approved` for
/// a back `asks_you`, with the run `running` (blueprint A-5) — so every entry point arrives here
/// with identical rows and this function never asks which one it was.
///
/// 1. **Target**: the phase whose key is `edge.to`, looked up by name and never by index. A key
///    the snapshot does not name, or a target with **no row** (it never ran: unreached or
///    skipped, blueprint A4), is [`LoopOutcome::NoTarget`], and the run fails `no_loop_target`.
/// 2. **No progress** (`no_progress`, plan D11), except on an `asks_you` edge (blueprint A5):
///    a human approves every turn of that one, so its budget alone bounds it.
/// 3. **Budget**: [`crate::walk::loop_budget_left`], `edge.loop_limit` or else the target's
///    `retry_limit`. On a lifted v1 graph the lift's `loop_limit` *is* the target's `retry_limit`
///    (V4), so this is the review loop's budget.
/// 4. **Region**: every node on a forward path from the target to the source, both included
///    ([`crate::walk::Graph::region`]), retired target first and source last (blueprint A6), each
///    slot through `retire_slot`. A node off every such path keeps its rows (ANA-33 §7.3: rows
///    win), so a side branch of a diamond is not re-run.
///
/// **Retiring is status by status** (plan D5, fact-check F14b/F15): `pending`,
/// `awaiting_approval` and `done` are superseded; a `running` step is **cancelled**, because
/// `running -> superseded` is illegal and earns `StoreError::Constraint`
/// (`crates/htui-core/src/model/run.rs:114-117`); a `failed` step — the rejecting review itself —
/// is cancelled too, since `failed -> superseded` is illegal as well, and `transition_step` moves
/// only `status`, so its `gate_outcome` and `gate_note` survive (`retire_slot` explains why
/// plan D5's "left alone" cannot work); `superseded` and `cancelled` are already retired.
///
/// The successor step is **not** created here, unlike the blueprint's §5.6 step 6: retiring the
/// target makes the walker answer `Create { target, next_attempt }` on its own
/// (`crate::walk::ready`), so the new attempt goes through stage 1's capability interlock and
/// the selector like any other, and `next_attempt` stays the single reader of
/// `UNIQUE (run_id, position, attempt, fanout_index)`.
///
/// # Errors
/// Every [`EngineError`] the writes can raise, and [`EngineError::StaleWrite`] when a retired row
/// or, on escalation, the run was moved by another writer first (plan D125).
pub async fn edge_loop<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    source: &RunStep,
    edge: &SnapshotEdge,
) -> Result<LoopOutcome, EngineError> {
    let now = ctx.clock.now();
    // By key, never by index: nothing promises a dense, sorted array (`graph::resolve`'s
    // renumbering is the only thing that makes one, and milestone 5's sweep adopts runs this
    // process did not mint). Read positionally, a snapshot with a hole in it indexes past the
    // array — a panic, not a refusal — and an unsorted one reads another phase's budget and name.
    let Some(target) = ctx
        .snapshot
        .phases
        .iter()
        .find(|phase| phase.name == edge.to)
    else {
        return no_target(ctx, now).await;
    };

    let steps = ctx.store.run_steps(ctx.run.id).await?;
    // Blueprint A4: a target with no row never ran. Its attempt would read as 0, the budget
    // would always hold, and a skipped target is never re-run (its in-edges are outside the
    // region), so the loop could not end.
    let Some(attempt) = latest_at(&steps, target.position).map(|step| step.attempt) else {
        return no_target(ctx, now).await;
    };

    if edge.kind != EdgeKind::AsksYou
        && let Some(reason) =
            no_progress(ctx, &steps, target.position, source.position, attempt).await?
    {
        return escalate(ctx, source, target, edge, attempt, reason, now).await;
    }
    if !crate::walk::loop_budget_left(ctx.snapshot, &steps, edge) {
        return escalate(ctx, source, target, edge, attempt, LoopStop::Exhausted, now).await;
    }

    let mut region = crate::walk::Graph::of(ctx.snapshot).region(&edge.to, &source.phase_name);
    if region.is_empty() {
        // Only a hand-built snapshot gets here: the validator refuses a loop edge whose target
        // does not reach its source (W3). Its two ends are still the loop's, target first.
        region = vec![target.position, source.position];
    }
    retire(ctx, &steps, &region, now).await?;
    Ok(LoopOutcome::Resumed {
        position: target.position,
        attempt: attempt + 1,
    })
}

/// The loop found nothing to go back to: the run fails `no_loop_target` (plan D5, blueprint A4).
async fn no_target<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    now: DateTime<Utc>,
) -> Result<LoopOutcome, EngineError> {
    finish(
        ctx,
        RunStatus::Failed,
        &RunFailure::NoLoopTarget.to_string(),
        now,
    )
    .await?;
    Ok(LoopOutcome::NoTarget)
}

/// MOD-138 M2 D7: what an escalated loop over `edge` reports. A `changes_requested` loop keeps
/// [`RunFailure::ReviewLoopExhausted`] and its bytes (`docs/ANA-2.md:746`); a `fails` or
/// `asks_you` loop is [`RunFailure::LoopExhausted`], naming its kind and both ends.
#[must_use]
pub fn loop_failure(edge: &SnapshotEdge, attempts: i32) -> RunFailure {
    match edge.kind {
        EdgeKind::ChangesRequested => RunFailure::ReviewLoopExhausted(attempts),
        kind => RunFailure::LoopExhausted {
            kind,
            from: edge.from.clone(),
            to: edge.to.clone(),
            attempts,
        },
    }
}

/// Where a loop over `edge` out of `source` leaves the walk: `Resumed` re-derives from the rows
/// ([`Landing::Retired`]), `Escalated` rests parked with [`loop_failure`], and `NoTarget` rests
/// `failed` with `no_loop_target` (the loop already wrote `finish_run`).
fn landing(outcome: LoopOutcome, edge: &SnapshotEdge, source: &RunStep) -> Landing {
    match outcome {
        LoopOutcome::Resumed { .. } => Landing::Retired,
        LoopOutcome::Escalated { attempts, .. } => Landing::Rest(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(source.position),
            failure: Some(loop_failure(edge, attempts)),
        }),
        LoopOutcome::NoTarget => Landing::Rest(Rest {
            run: RunStatus::Failed,
            position: Some(source.position),
            failure: Some(RunFailure::NoLoopTarget),
        }),
    }
}

/// Plan D11's predicate, evaluated only when there is a previous attempt to compare against.
///
/// Both halves are computed from rows the step already wrote. The hash half compares the two
/// implement attempts' `run_step_commit` rows per repo, with "both `None`" counting as identical —
/// two attempts that committed nothing are exactly the failure mode ANA-2 `:735-739` names. The
/// review half compares the reviews of the loop's last two turns — the two rows at
/// `review_position` answered `Rejected` — read from every version the item holds rather than
/// the latest per kind, and hashes them through `prompt::digest::canonical`, the workspace's one
/// normalisation, so a review re-emitted with different line endings does not read as progress.
/// The hash half is asked first, so a loop where both hold reports `no_progress_hash`.
async fn no_progress<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    target: i32,
    review_position: i32,
    attempt: i32,
) -> Result<Option<LoopStop>, EngineError> {
    if attempt < 2 {
        return Ok(None);
    }
    if commits_are_identical(ctx, steps, target, attempt).await? {
        return Ok(Some(LoopStop::NoProgressHash));
    }
    if reviews_are_identical(ctx, steps, review_position).await? {
        return Ok(Some(LoopStop::NoProgressReview));
    }
    Ok(None)
}

/// The `after_hash` of every repo in scope, identical across the winners of attempts `a` and
/// `a - 1`.
///
/// An empty `repo_scope` — the demo fixture's own shape, since it holds no repos — cannot decide
/// anything, so it answers `false` and leaves the verdict to the review-body half.
///
/// Each attempt is read through [`winner_at`] (plan D66): the `selected` candidate of a fanned-out
/// slot, else its `fanout_index 0`, which is the one row a `fan_out = 1` slot holds. Reading index
/// 0 regardless would compare a loser whenever the judge picked another index.
///
/// **R-8 is closed with no predicate change** (plan D66). The winner's `after_hash` is its
/// post-reconcile hash, and two consecutive attempts can only agree on it when both are `NULL`:
/// attempt `a + 1` branches from a primary `HEAD` that already contains attempt `a`'s merge, so any
/// commit it makes is a descendant of both of attempt `a`'s hashes, pre- and post-merge, and
/// differs from each. Keeping the pre-merge hash as well would therefore change no answer, and
/// reconcile keeps a `NULL` `after_hash` `NULL`.
async fn commits_are_identical<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    target: i32,
    attempt: i32,
) -> Result<bool, EngineError> {
    if ctx.run.repo_scope.is_empty() {
        return Ok(false);
    }
    let Some(this) = winner_at(steps, target, attempt).map(|step| step.id) else {
        return Ok(false);
    };
    let Some(previous) = winner_at(steps, target, attempt - 1).map(|step| step.id) else {
        return Ok(false);
    };
    let this = ctx.store.step_commits(this).await?;
    let previous = ctx.store.step_commits(previous).await?;
    Ok(ctx.run.repo_scope.iter().all(|repo| {
        let hash = |rows: &[htui_core::model::RunStepCommit]| {
            rows.iter()
                .find(|row| row.repo_id == *repo)
                .map(|row| row.after_hash.clone())
        };
        // The outer `Option` is "this attempt has a row for the repo"; the inner is `after_hash`.
        // Both-absent and both-`None` are the same answer — neither attempt committed anything.
        hash(&this).flatten() == hash(&previous).flatten()
    }))
}

/// The reviews of the loop's last two turns, byte-identical after canonicalisation.
///
/// A turn is a row at `review_position` answered `Rejected`, stamped before the loop reads the
/// steps on both of its entry points: [`reject_step`] in [`apply`]'s `never` × rejected arm, and
/// `Engine::answer_gate` for a human; the recovery sweep's `settle_failed` re-enters only on a row
/// already stamped. A review answered `Retried`, or one a crash
/// interrupted (`gate_outcome` NULL), is no turn, though it may have written a review too; reading
/// the two latest review documents instead would compare a retried review with its re-run and
/// stop a loop that made progress (CLEAN-4 review M-1). The two rejected rows with the highest
/// attempts are compared, each through the highest version of the review phase's `output_kind`
/// it produced — a promoted review's chat may have written more than one. One turn per attempt is
/// assumed: `review` never fans out (plan D64), and a candidate's rejection writes no
/// `gate_outcome`, so two rejected rows never share an attempt.
///
/// Reads [`ReadStore::documents`](htui_core::store::ReadStore::documents): heads of every version
/// of every kind, without bodies. `documents_of_kinds` answers only the latest version per kind,
/// so it can never hold two reviews, and reading through it left `LoopStop::NoProgressReview`
/// unreachable from MOD-4 milestone 2 until CLEAN-4. Only the two chosen bodies are read, through
/// [`ReadStore::document`](htui_core::store::ReadStore::document).
///
/// Every "cannot tell" answers `false`, so the loop is not stopped: a chat run, a snapshot with
/// no such position, fewer than two turns, a turn that wrote no review, or a head whose body read
/// answers `None` because the row went between the two reads.
async fn reviews_are_identical<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    review_position: i32,
) -> Result<bool, EngineError> {
    let Some(item) = ctx.item() else {
        return Ok(false);
    };
    let Some(kind) = ctx
        .snapshot
        .phases
        .iter()
        .find(|phase| phase.position == review_position)
        .map(|phase| phase.output_kind.as_str())
    else {
        return Ok(false);
    };
    let mut turns: Vec<&RunStep> = steps
        .iter()
        .filter(|step| {
            step.position == review_position && step.gate_outcome == Some(GateOutcome::Rejected)
        })
        .collect();
    turns.sort_by_key(|step| core::cmp::Reverse(step.attempt));
    let [newest, previous, ..] = turns.as_slice() else {
        return Ok(false);
    };
    let heads = ctx.store.documents(item).await?;
    let review_of = |step: StepId| {
        heads
            .iter()
            .filter(|head| head.kind == kind && head.produced_by_step_id == Some(step))
            .max_by_key(|head| head.version)
            .map(|head| head.id)
    };
    let (Some(newest), Some(previous)) = (review_of(newest.id), review_of(previous.id)) else {
        return Ok(false);
    };
    let (Some(newest), Some(previous)) = (
        ctx.store.document(newest).await?,
        ctx.store.document(previous).await?,
    ) else {
        return Ok(false);
    };
    Ok(sha256_hex(&canonical(&newest.body)) == sha256_hex(&canonical(&previous.body)))
}

/// §4.4 step 3, widened to the whole chain by plan D5, split by status by fact-check F14b and
/// carried to the loop's region by MOD-138 M2 D7: every position of `region`, in its order
/// (target first, source last, blueprint A6), is retired through [`retire_slot`].
async fn retire<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    region: &[i32],
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    for &position in region {
        retire_slot(ctx, steps, position, now).await?;
    }
    Ok(())
}

/// Retires the latest slot at `position` (plan D66, blueprint F-C): every row at
/// `(position, max attempt over every row at position)`, candidates and judge alike.
///
/// A `fan_out = 1` slot is its one `fanout_index 0` row, so this is exactly the retirement the
/// loop has done since milestone 2. A fanned-out slot is retired whole — ANA-2 `:754-758`, "the
/// previous attempt's winner and losers are all `superseded`" — and its judge with it, so the
/// next attempt judges again. The attempt is the maximum over *all* rows rather than
/// [`latest_at`]'s index-0 reading, so a slot is never split across two attempts.
///
/// By M2 D5's status split: `pending`, `awaiting_approval` and `done` are superseded; `running`
/// and `failed` are cancelled; `superseded` and `cancelled` are already retired and left alone.
/// A position with no rows is skipped.
///
/// MOD-139 M2 D11 (ANA-33 §7.3, "That includes their parts and plans"): a slot whose row is a
/// planner (the planner node's latest attempt) retires its parts too ([`retire_parts`]: the
/// latest attempt of each, by the same split; older attempts stay as they are) and then abandons
/// every `proposed` or `admitted` plan of that planner, under the walk's fence. The parts sit
/// past the node list, so no region names their positions.
///
/// MOD-139 M2 R1 (F-8): parts and plans before the planner row, so a cut-short retirement replays
/// (A6). Every lookup keys on the planner row (`parts_state`, `latest_parts`, the plans by
/// `planner_step_id`), and a planner retired first would leave a crash with its parts and plan live
/// under a `superseded` row that the walk replaces with a new attempt and nothing revisits. Retired
/// last, the planner stays `done` until the rest is retired — still the loop's source, still read
/// `failed` by its exhausted part (a `cancelled` part keeps its attempt, so it stays exhausted) —
/// so the loop runs again and finishes. The replay is idempotent: a retired part is left alone,
/// and a second `abandon_plans` abandons nothing. It is not free: the walk re-creates the retired
/// target before it reads the planner node again, so the replay spends one more turn of the
/// loop's budget (MOD-138 M2 F6's hazard, which A6 cures only for `asks_you` loops). Pinned end
/// to end by the conformance cases `a_cut_short_part_retirement_replays_the_loop` and
/// `a_planner_left_done_replays_the_loop`.
///
/// # Errors
/// Every [`EngineError`] `supersede_step`, `transition_step` and `abandon_plans` can raise, and
/// [`EngineError::StaleWrite`] when a `running` or `failed` row was moved first (plan D125).
pub(crate) async fn retire_slot<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    position: i32,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    let Some(attempt) = steps
        .iter()
        .filter(|step| step.position == position)
        .map(|step| step.attempt)
        .max()
    else {
        return Ok(());
    };
    let slot = steps
        .iter()
        .filter(|step| step.position == position && step.attempt == attempt);
    // R1 (F-8): parts and plans before the planner row, so a cut-short retirement replays.
    for planner in slot.clone().filter(|step| step.role == StepRole::Planner) {
        retire_parts(ctx, steps, planner, now).await?;
        ctx.store.abandon_plans(ctx.fence, planner.id).await?;
    }
    for step in slot {
        retire_row(ctx, step, now).await?;
    }
    Ok(())
}

/// MOD-139 M2 D11: the latest attempt of each part under `planner`
/// ([`crate::divide::latest_parts`]), retired by [`retire_slot`]'s status split. Older attempts
/// of a part are left as they are.
///
/// # Errors
/// As [`retire_slot`].
async fn retire_parts<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    steps: &[RunStep],
    planner: &RunStep,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    for part in crate::divide::latest_parts(steps, planner.id) {
        retire_row(ctx, part, now).await?;
    }
    Ok(())
}

/// One row retired by M2 D5's status split, [`retire_slot`]'s rule.
///
/// # Errors
/// As [`retire_slot`].
async fn retire_row<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    step: &RunStep,
    now: DateTime<Utc>,
) -> Result<(), EngineError> {
    match step.status {
        StepStatus::Pending | StepStatus::AwaitingApproval | StepStatus::Done => {
            ctx.store.supersede_step(step.id).await?;
        }
        // `running -> superseded` and `failed -> superseded` are both illegal
        // (`crates/htui-core/src/model/run.rs:111-130`), and `cancelled` is the one legal
        // retirement either of them has. `transition_step` moves `status` and nothing else, so
        // the rejecting review keeps its `gate_outcome = 'rejected'` and its `gate_note` —
        // which is the half of ANA-2 §4.4 step 3 that matters (`:719`). A failed judge keeps
        // its `gate_note` the same way.
        //
        // **Plan D5 says a `failed` step is "left alone", and that reading cannot work**:
        // `cursor` reads a `failed` latest attempt as a rest, so the rejecting review at
        // `p_review` would stop the walk forever and the blueprint's own §7 rejection branch —
        // which creates `(3,2)` after `(2,2)` is approved — would be unreachable. D5's reason
        // for the exclusion was that `superseded` is illegal from `failed`, and it is; the
        // conclusion it drew from that is the part this corrects.
        // MOD-125 D1: a `stopped` step retires the same way; `superseded` is reserved for M3's
        // fresh rerun.
        StepStatus::Running | StepStatus::Stopped | StepStatus::Failed => {
            move_step(ctx, step.id, step.status, StepStatus::Cancelled, now).await?;
        }
        StepStatus::Superseded | StepStatus::Cancelled => {}
    }
    Ok(())
}

/// ANA-2 §4.4's escalation rows (`:741-753`), as blueprint A-4 amends them, for any loop edge
/// (MOD-138 M2 D7).
///
/// `run.failure` stays NULL: no shipped writer sets `failure` on a non-terminal run, and
/// `finish_run` is terminal-only by plan D7. The exact wording therefore lives in the `item_note`
/// — which is what criterion 6 asserts (`docs/ANA-2.md:2101-2102`) — and in the
/// [`loop_failure`] the caller receives, byte-identical to the review loop's for a
/// `changes_requested` edge. Carried as **R-3** for milestone 6 (milestone 5 left it open,
/// blueprint R-25).
///
/// The item is blocked. An `asks_you` edge never escalates here: `walk::ready` admits its
/// `Loop` only while `walk::loop_budget_left` holds, and `edge_loop` skips the no-progress test
/// for it (blueprint A5), so its budget-spent escalation is [`asks_you_stop`]'s (A9), which never
/// blocks the item. The `AsksYou` guard below only keeps a direct caller from blocking the item
/// over a source that is `done` + `approved`, which `answer_gate` (no item guard) would walk on.
async fn escalate<S: htui_core::store::WorkerStore, C: Clock + ?Sized, E: RunEnd>(
    ctx: &GateContext<'_, S, C, E>,
    source: &RunStep,
    target: &SnapshotPhase,
    edge: &SnapshotEdge,
    attempts: i32,
    reason: LoopStop,
    now: DateTime<Utc>,
) -> Result<LoopOutcome, EngineError> {
    // Plan D125: a run another writer moved first stops the escalation, with no item move and no
    // note after the refused move. MOD-138 M3 D3: a run a sibling parked first is parked.
    park_the_run(ctx, now).await?;
    // MOD-144: blocking writes are `open -> blocked`; D17's `Ok(false)` still reads "already
    // moved".
    if edge.kind != EdgeKind::AsksYou {
        ctx.move_item(Status::Open, Status::Blocked).await?;
    }
    if let Some(item) = ctx.item() {
        ctx.store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: item,
                body: escalation_note(edge, &target.name, attempts, reason),
                created_by: ctx.user,
                box_id: Some(ctx.box_id),
                via_step_id: Some(source.id),
                created_at: now,
            })
            .await?;
    }
    Ok(LoopOutcome::Escalated { attempts, reason })
}

#[cfg(test)]
mod tests;
