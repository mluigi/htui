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
mod tests {
    use chrono::TimeDelta;
    use htui_agent::conformance::epoch;
    use htui_agent::error::DriverError;
    use htui_agent::event::{DoneEvent, StopReason};
    use htui_agent::record::CapBreach;
    use htui_core::fixtures::{demo_data, ids};
    use htui_core::model::{Document, GraphSnapshot, StepRole, VerifyOutcome};

    use htui_core::model::{
        BatchId, DocumentId, GateOutcome, NewDocument, NewRepo, NewRunStep, RepoId, Run, RunStep,
        RunStepCommit, StepStatus,
    };
    use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};

    use super::{
        GateContext, LoopOutcome, LoopStop, Settle, SettleInput, StepFailure, Verdict, edge_loop,
        loop_failure, no_progress, parse_verdict, retire_slot, settle,
    };
    use crate::isolate::SystemClock;
    use crate::status::RunFailure;

    /// A `review` document body, since `settle` reads the front matter off one.
    fn document(body: &str) -> Document {
        let mut document = demo_data()
            .documents
            .into_iter()
            .next()
            .expect("the fixture seeds documents");
        document.body = body.to_owned();
        document
    }

    /// A settle input that settles `ok`, which every case below then spoils in exactly one way.
    fn ok_input<'a>(
        driver: &'a Result<DoneEvent, DriverError>,
        output: Option<&'a Document>,
    ) -> SettleInput<'a> {
        SettleInput {
            driver,
            cap_breach: None,
            cap_batch: None,
            started_at: epoch(),
            now: epoch(),
            deadline_seconds: Some(7200),
            deadline_cut: false,
            output,
            verify_outcome: None,
            reads_verdict: false,
            unmerged: None,
        }
    }

    fn done(stop: StopReason) -> Result<DoneEvent, DriverError> {
        Ok(DoneEvent { stop_reason: stop })
    }

    /// ANA-5 `:1327-1331`'s grammar, arm by arm, plus the two shapes that are *almost* it.
    #[test]
    fn the_verdict_parser_reads_ana5s_three_lines() {
        assert_eq!(
            parse_verdict("---\nverdict: approve\n---\nlooks good"),
            Verdict::Approve
        );
        assert_eq!(
            parse_verdict("---\nverdict: request-changes\n---\nno tests"),
            Verdict::RequestChanges
        );
        assert_eq!(
            parse_verdict("---\r\nverdict: approve\r\n---\r\nbody"),
            Verdict::Approve,
            "a review written on Windows is the same review"
        );
        assert_eq!(
            parse_verdict("---\nVERDICT: Approve\n---\n"),
            Verdict::Approve,
            "the key is matched case-insensitively and the value lowercased"
        );
        assert_eq!(
            parse_verdict("---\nverdict:   request-changes  \n---\n"),
            Verdict::RequestChanges,
            "the value is trimmed"
        );
    }

    /// Plan D10: only the exact value rejects, and the two "nearly" shapes are `Absent`, not
    /// rejections. ANA-5 `:1334-1336` says the opposite and D10 overrides it; this is that test.
    #[test]
    fn only_an_exact_request_changes_is_a_rejection() {
        for body in [
            "",
            "no front matter at all",
            "--- \nverdict: request-changes\n---\n", // trailing space on the fence
            "---\nverdict: request-changes\n--\n",   // a two-dash closing fence
            "---\nsummary: request-changes\n---\n",  // the wrong key
            "---\nrequest-changes\n---\n",           // no key at all
            "---\nverdict: approve\n",               // no closing fence
        ] {
            assert_eq!(
                parse_verdict(body),
                Verdict::Absent,
                "`{body:?}` is not a rejection (plan D10)"
            );
        }
        assert_eq!(
            parse_verdict("---\nverdict: Block\n---\n"),
            Verdict::Other("Block".to_owned()),
            "an unrecognised value is carried verbatim for the `gate_note`"
        );
    }

    /// ANA-2 `:436-441`'s table, one assertion per row, on a driver result that would otherwise
    /// settle `ok`.
    #[test]
    fn settle_reads_ana2s_three_values() {
        let output = document("body");

        let ended = done(StopReason::EndTurn);
        assert_eq!(
            settle(&ok_input(&ended, Some(&output))),
            Settle::Ok { note: None }
        );

        for stop in [
            StopReason::Refusal,
            StopReason::MaxTokens,
            StopReason::MaxTurnRequests,
        ] {
            let result = done(stop);
            assert_eq!(
                settle(&ok_input(&result, Some(&output))),
                Settle::Failed(StepFailure::Stopped(stop)),
                "`{stop}` settles failed"
            );
        }

        let cancelled = done(StopReason::Cancelled);
        assert_eq!(
            settle(&ok_input(&cancelled, Some(&output))),
            Settle::Ok { note: None },
            "`cancelled` is a status, not a settle outcome (`docs/ANA-2.md:441`)"
        );

        let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
        assert!(matches!(
            settle(&ok_input(&closed, Some(&output))),
            Settle::Failed(StepFailure::Driver(_))
        ));

        assert_eq!(
            settle(&ok_input(&ended, None)),
            Settle::Failed(StepFailure::MissingOutput),
            "`docs/ANA-2.md:430`"
        );
    }

    /// Plan D2's whole content: `NULL` is the normal case and must settle `ok`, because every
    /// seeded phase has `verify_command: None` and §4.2's literal `IN ('pass','unavailable')`
    /// would make validation criterion 1 unreachable.
    #[test]
    fn a_null_verify_outcome_settles_ok() {
        let output = document("body");
        let ended = done(StopReason::EndTurn);

        for outcome in [
            None,
            Some(VerifyOutcome::Pass),
            Some(VerifyOutcome::Unavailable),
        ] {
            let input = SettleInput {
                verify_outcome: outcome,
                ..ok_input(&ended, Some(&output))
            };
            assert_eq!(
                settle(&input),
                Settle::Ok { note: None },
                "{outcome:?} is not a failure (plan D2)"
            );
        }

        let failed = SettleInput {
            verify_outcome: Some(VerifyOutcome::Fail),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(settle(&failed), Settle::Failed(StepFailure::VerifyFailed));
    }

    /// MOD-139 M3 D6: the post-check sits after `MissingOutput` and before `VerifyFailed`:
    /// driver error > stop > cap > deadline > `MissingOutput` > `IntegrateIncomplete` >
    /// `VerifyFailed`.
    #[test]
    fn integrate_incomplete_outranks_verify_not_missing_output() {
        let output = document("body");
        let ended = done(StopReason::EndTurn);
        let parts = vec!["ui".to_owned()];
        let unmerged = Some(super::Unmerged {
            node: "implement",
            parts: &parts,
        });
        let incomplete = Settle::Failed(StepFailure::IntegrateIncomplete {
            node: "implement".to_owned(),
            parts: parts.clone(),
        });

        let alone = SettleInput {
            unmerged,
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(settle(&alone), incomplete);

        let verify_failed = SettleInput {
            unmerged,
            verify_outcome: Some(VerifyOutcome::Fail),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&verify_failed),
            incomplete,
            "the post-check outranks verify"
        );

        let no_output = SettleInput {
            unmerged,
            ..ok_input(&ended, None)
        };
        assert_eq!(
            settle(&no_output),
            Settle::Failed(StepFailure::MissingOutput),
            "a missing document outranks the post-check"
        );

        let late = SettleInput {
            unmerged,
            deadline_seconds: Some(1),
            now: epoch() + TimeDelta::seconds(2),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&late),
            Settle::Failed(StepFailure::DeadlineElapsed),
            "the deadline outranks the post-check"
        );

        let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
        let crashed = SettleInput {
            unmerged,
            ..ok_input(&closed, Some(&output))
        };
        assert!(
            matches!(settle(&crashed), Settle::Failed(StepFailure::Driver(_))),
            "the driver's own error outranks the post-check"
        );
    }

    /// MOD-139 M3 D6: a post-check that found nothing settles as if it never ran.
    #[test]
    fn an_empty_unmerged_list_settles_ok() {
        let output = document("body");
        let ended = done(StopReason::EndTurn);
        let input = SettleInput {
            unmerged: Some(super::Unmerged {
                node: "implement",
                parts: &[],
            }),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(settle(&input), Settle::Ok { note: None });
    }

    /// MOD-139 M3 Confirm 3 (blueprint P-1): only the step's own `integrate_incomplete` settle
    /// note, of its own attempt, reads as that park.
    #[tokio::test]
    async fn parked_unmerged_reads_the_steps_own_note() {
        let store = MemStore::demo();
        let step = step_at(&store, 30, "implement", 1, 0, &[]).await;
        let other = step_at(&store, 31, "review", 1, 0, &[]).await;
        let note = |body: &str, via: Option<htui_core::model::StepId>| htui_core::model::Note {
            id: htui_core::model::NoteId::new(),
            item_id: ids::HTUI_ANA_1,
            body: body.to_owned(),
            created_by: ids::USER,
            box_id: None,
            via_step_id: via,
            created_at: epoch(),
        };
        let own = "step `implement` attempt 1: integrate_incomplete: part `ui` of `implement` is \
                   not merged";
        assert!(super::parked_unmerged(&[note(own, Some(step.id))], &step));
        assert!(
            !super::parked_unmerged(&[note(own, Some(other.id))], &step),
            "another step's note"
        );
        assert!(
            !super::parked_unmerged(
                &[note(
                    "step `implement` attempt 2: integrate_incomplete: part `ui` of `implement` \
                     is not merged",
                    Some(step.id)
                )],
                &step
            ),
            "another attempt's note"
        );
        assert!(
            !super::parked_unmerged(
                &[note(
                    "step `implement` attempt 1: verify_outcome: fail",
                    Some(step.id)
                )],
                &step
            ),
            "a note that is not the post-check's"
        );
        assert!(!super::parked_unmerged(&[], &step));
    }

    /// Plan D8's step deadline, evaluated against the clock and never against a sleep.
    #[test]
    fn a_step_that_outlives_its_deadline_settles_failed() {
        let output = document("body");
        let ended = done(StopReason::EndTurn);

        let late = SettleInput {
            deadline_seconds: Some(1),
            now: epoch() + TimeDelta::seconds(2),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&late),
            Settle::Failed(StepFailure::DeadlineElapsed),
            "`docs/ANA-2.md:439`"
        );

        let exact = SettleInput {
            deadline_seconds: Some(1),
            now: epoch() + TimeDelta::seconds(1),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&exact),
            Settle::Ok { note: None },
            "the deadline is exclusive: elapsed means past, not at"
        );

        let none = SettleInput {
            deadline_seconds: None,
            now: epoch() + TimeDelta::days(400),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(settle(&none), Settle::Ok { note: None });
    }

    /// `R-AGT-7`'s cap outranks the document but not the driver: a session the recorder cancelled
    /// wrote no artefact either, and reporting it as `missing_output` would hide the reason.
    #[test]
    fn a_cap_breach_settles_failed_before_the_document_is_looked_at() {
        let ended = done(StopReason::EndTurn);
        let breached = SettleInput {
            cap_breach: Some(CapBreach {
                cap_micros: 1_000,
                spent_micros: 2_000,
                at: epoch(),
            }),
            ..ok_input(&ended, None)
        };
        assert_eq!(
            settle(&breached),
            Settle::Failed(StepFailure::CapBreached { batch: None })
        );
    }

    /// MOD-12 M2 D6: a breach whose binding term was the batch's remainder settles `CapBreached`
    /// naming the batch. That sentence lands in the item note `note_step` writes
    /// (``step `<phase>` attempt N: cap breached (batch <id>)``), and in `run.failure` when the
    /// failure ends the run; `run_step.gate_note` is not written on a failed settle.
    #[test]
    fn a_batch_bound_breach_names_the_batch() {
        let ended = done(StopReason::EndTurn);
        let batch = BatchId::new();
        let breached = SettleInput {
            cap_breach: Some(CapBreach {
                cap_micros: 400,
                spent_micros: 600,
                at: epoch(),
            }),
            cap_batch: Some(batch),
            ..ok_input(&ended, None)
        };
        let failure = StepFailure::CapBreached { batch: Some(batch) };
        assert_eq!(settle(&breached), Settle::Failed(failure.clone()));
        assert_eq!(failure.to_string(), format!("cap breached (batch {batch})"));
        assert_eq!(
            failure.run_failure_text(),
            format!("cap breached (batch {batch})")
        );

        let output = document("body");
        let unbreached = SettleInput {
            cap_batch: Some(batch),
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&unbreached),
            Settle::Ok { note: None },
            "the batch is read only with a breach"
        );
    }

    /// MOD-37 M4 D1: a session the step deadline's timer cut settles `DeadlineElapsed` with the
    /// engine clock still inside the deadline (the two clocks need not agree), and the rule keeps
    /// its rank: below the driver's own error and the cap breach.
    #[test]
    fn a_cut_session_settles_deadline_elapsed_whatever_the_clock_says() {
        let output = document("body");
        let cancelled = done(StopReason::Cancelled);
        let cut = SettleInput {
            deadline_cut: true,
            ..ok_input(&cancelled, Some(&output))
        };
        assert_eq!(cut.now, cut.started_at, "the engine clock has not moved");
        assert_eq!(settle(&cut), Settle::Failed(StepFailure::DeadlineElapsed));

        let breached = SettleInput {
            cap_breach: Some(CapBreach {
                cap_micros: 1_000,
                spent_micros: 2_000,
                at: epoch(),
            }),
            deadline_cut: true,
            ..ok_input(&cancelled, Some(&output))
        };
        assert_eq!(
            settle(&breached),
            Settle::Failed(StepFailure::CapBreached { batch: None }),
            "the cap breach outranks the cut"
        );

        let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
        let failed = SettleInput {
            deadline_cut: true,
            ..ok_input(&closed, Some(&output))
        };
        assert!(
            matches!(settle(&failed), Settle::Failed(StepFailure::Driver(_))),
            "the driver's own error outranks the cut"
        );

        let uncut = SettleInput {
            deadline_cut: false,
            ..ok_input(&cancelled, Some(&output))
        };
        assert_eq!(settle(&uncut), Settle::Ok { note: None });
    }

    /// The front matter is read only for a `review` phase, and only `request-changes` rejects.
    #[test]
    fn a_review_verdict_decides_rejected_and_nothing_else_does() {
        let ended = done(StopReason::EndTurn);

        let rejecting = document("---\nverdict: request-changes\n---\nno tests");
        let input = SettleInput {
            reads_verdict: true,
            ..ok_input(&ended, Some(&rejecting))
        };
        assert_eq!(
            settle(&input),
            Settle::Rejected {
                verdict_line: "verdict: request-changes".to_owned()
            }
        );

        let same_body_not_a_review = ok_input(&ended, Some(&rejecting));
        assert_eq!(
            settle(&same_body_not_a_review),
            Settle::Ok { note: None },
            "a non-review phase never reads front matter"
        );

        let odd = document("---\nverdict: Block\n---\nhmm");
        let input = SettleInput {
            reads_verdict: true,
            ..ok_input(&ended, Some(&odd))
        };
        assert_eq!(
            settle(&input),
            Settle::Ok {
                note: Some("verdict: Block (unrecognised)".to_owned())
            },
            "plan D10: recorded, not rejected"
        );

        let silent = document("no front matter");
        let input = SettleInput {
            reads_verdict: true,
            ..ok_input(&ended, Some(&silent))
        };
        assert_eq!(
            settle(&input),
            Settle::Ok { note: None },
            "silence is not a rejection (plan D10)"
        );
    }

    /// The step's `gate_note` vocabulary, which the blueprint fixes verbatim (§5.4).
    #[test]
    fn step_failure_display_is_the_gate_notes_vocabulary() {
        assert_eq!(
            StepFailure::Stopped(StopReason::Refusal).to_string(),
            "stop_reason: refusal"
        );
        assert_eq!(
            StepFailure::CapBreached { batch: None }.to_string(),
            "cap breached"
        );
        assert_eq!(StepFailure::DeadlineElapsed.to_string(), "deadline elapsed");
        assert_eq!(StepFailure::MissingOutput.to_string(), "missing_output");
        assert_eq!(
            StepFailure::Driver("boom".to_owned()).to_string(),
            "driver: boom"
        );

        // Only `missing_output` has a `run.failure` word (plan D12); the rest fall back to their
        // own sentence, because `finish_run` refuses a `failed` move with no text (A-3).
        assert_eq!(
            StepFailure::MissingOutput.run_failure_text(),
            "missing_output"
        );
        assert!(
            StepFailure::CapBreached { batch: None }
                .run_failure()
                .is_none()
        );
        assert_eq!(
            StepFailure::CapBreached { batch: None }.run_failure_text(),
            "cap breached"
        );

        // MOD-139 M3 D6: the post-check's note and its `run.failure` are one sentence.
        let incomplete = StepFailure::IntegrateIncomplete {
            node: "implement".to_owned(),
            parts: vec!["ui".to_owned()],
        };
        assert_eq!(
            incomplete.to_string(),
            "integrate_incomplete: part `ui` of `implement` is not merged"
        );
        assert_eq!(
            incomplete.run_failure_text(),
            "integrate_incomplete: part `ui` of `implement` is not merged"
        );
        assert_eq!(
            incomplete.run_failure(),
            Some(RunFailure::IntegrateIncomplete {
                node: "implement".to_owned(),
                parts: vec!["ui".to_owned()],
            })
        );
    }

    /// A loop edge `from → to` of `kind`, with `loop_limit`.
    fn loop_edge(
        from: &str,
        to: &str,
        kind: htui_core::model::EdgeKind,
        loop_limit: Option<i32>,
    ) -> htui_core::model::SnapshotEdge {
        htui_core::model::SnapshotEdge {
            from: from.to_owned(),
            to: to.to_owned(),
            kind,
            predicate: None,
            loop_limit,
        }
    }

    /// MOD-138 M2 D7: a `changes_requested` loop's escalation keeps the review loop's bytes; a
    /// `fails` or `asks_you` loop's names its kind and both ends.
    #[test]
    fn loop_failure_is_review_for_changes_requested() {
        use htui_core::model::EdgeKind;
        assert_eq!(
            loop_failure(
                &loop_edge("audit", "implement", EdgeKind::ChangesRequested, Some(1)),
                2
            ),
            RunFailure::ReviewLoopExhausted(2)
        );
        assert_eq!(
            loop_failure(&loop_edge("test", "implement", EdgeKind::Fails, Some(1)), 2),
            RunFailure::LoopExhausted {
                kind: EdgeKind::Fails,
                from: "test".to_owned(),
                to: "implement".to_owned(),
                attempts: 2,
            }
        );
        assert_eq!(
            loop_failure(&loop_edge("review", "plan", EdgeKind::AsksYou, None), 1),
            RunFailure::LoopExhausted {
                kind: EdgeKind::AsksYou,
                from: "review".to_owned(),
                to: "plan".to_owned(),
                attempts: 1,
            }
        );
    }

    /// MOD-138 M2 D7 on a diamond `a → {b, c} → d` with `d → b` `changes_requested`: the region is
    /// every node on a forward path from `b` to `d`, so `b` is superseded and the rejecting `d`
    /// cancelled, while `a` and the side branch `c` keep their `done` rows. The nodes sit at
    /// positions 10 to 13 so `RUN_3`'s own rows (position 0) are never in the way.
    #[tokio::test]
    async fn edge_loop_retires_only_rows_in_the_region() {
        use htui_core::model::EdgeKind;
        let store = MemStore::demo();
        let (run, mut snapshot) = run_3();
        let template = snapshot.phases[0].clone();
        snapshot.v = GraphSnapshot::V;
        snapshot.phases = [("a", 10), ("b", 11), ("c", 12), ("d", 13)]
            .into_iter()
            .map(|(name, position)| {
                let mut phase = template.clone();
                phase.name = name.to_owned();
                phase.output_kind = name.to_owned();
                phase.position = position;
                phase.fan_out = 1;
                phase.retry_limit = 1;
                phase
            })
            .collect();
        let next = |from: &str, to: &str| loop_edge(from, to, EdgeKind::Next, None);
        let back = loop_edge("d", "b", EdgeKind::ChangesRequested, Some(1));
        snapshot.edges = vec![
            next("a", "b"),
            next("a", "c"),
            next("b", "d"),
            next("c", "d"),
            back.clone(),
        ];
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let done = [StepStatus::Running, StepStatus::Done];
        let a = step_at(&store, 10, "a", 1, 0, &done).await;
        let b = step_at(&store, 11, "b", 1, 0, &done).await;
        let c = step_at(&store, 12, "c", 1, 0, &done).await;
        let d = step_at(
            &store,
            13,
            "d",
            1,
            0,
            &[StepStatus::Running, StepStatus::Failed],
        )
        .await;

        let outcome = edge_loop(&ctx, &d, &back)
            .await
            .expect("the loop reads rows and retires them");
        assert_eq!(
            outcome,
            LoopOutcome::Resumed {
                position: 11,
                attempt: 2
            }
        );
        assert_eq!(status_of(&store, b.id).await, StepStatus::Superseded);
        assert_eq!(status_of(&store, d.id).await, StepStatus::Cancelled);
        assert_eq!(
            status_of(&store, a.id).await,
            StepStatus::Done,
            "upstream of the target"
        );
        assert_eq!(
            status_of(&store, c.id).await,
            StepStatus::Done,
            "`c` is on no path from `b` to `d`: rows win (ANA-33 §7.3)"
        );
    }

    /// Blueprint A5: a back `asks_you` loop is bounded by its budget alone, because a human
    /// approves every turn. The same rows that stop a `changes_requested` loop on
    /// `no_progress_review` let an `asks_you` loop over the same ends retire and resume.
    #[tokio::test]
    async fn an_asks_you_loop_skips_the_no_progress_test() {
        use htui_core::model::EdgeKind;
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let implement = step_at(
            &store,
            2,
            "implement",
            2,
            0,
            &[StepStatus::Running, StepStatus::Done],
        )
        .await;
        let first = review_at(&store, 1, GateOutcome::Rejected).await;
        let second = review_at(&store, 2, GateOutcome::Rejected).await;
        for by in [&first, &second] {
            produce(
                &store,
                "review",
                Some(by),
                "---\nverdict: request-changes\n---\nno tests\n",
            )
            .await;
        }
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            Some(LoopStop::NoProgressReview),
            "the control: these rows stop a review loop"
        );

        let asks = loop_edge("review", "implement", EdgeKind::AsksYou, Some(5));
        let second = steps
            .iter()
            .find(|row| row.id == second.id)
            .expect("the review row");
        let outcome = edge_loop(&ctx, second, &asks)
            .await
            .expect("the loop reads rows and retires them");
        assert_eq!(
            outcome,
            LoopOutcome::Resumed {
                position: 2,
                attempt: 3
            }
        );
        assert_eq!(
            status_of(&store, implement.id).await,
            StepStatus::Superseded
        );
    }

    /// Blueprint A4, both of `edge_loop`'s `NoTarget` sites, on the `running` `RUN_4` (`RUN_3` is
    /// `done`, so its `finish_run` would be refused): a target that has **no row** (`plan` never
    /// ran) and a key the snapshot does not name (`audit`). Either way the run fails
    /// `no_loop_target` and no row is retired.
    #[tokio::test]
    async fn edge_loop_to_a_rowless_target_is_no_target() {
        use htui_core::model::{EdgeKind, RunStatus};
        for (to, why) in [
            ("plan", "a target with no row never ran"),
            ("audit", "a key the snapshot does not name"),
        ] {
            let store = MemStore::demo();
            let run = store
                .run(ids::RUN_4)
                .await
                .expect("MemStore never fails a read")
                .expect("RUN_4 exists");
            assert_eq!(run.status, RunStatus::Running, "the fixture's live run");
            let snapshot: GraphSnapshot =
                serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
                    .expect("the fixture snapshot is a `GraphSnapshot`");
            assert!(
                snapshot.phases.iter().any(|phase| phase.name == "plan"),
                "the FEAT graph has a `plan` phase"
            );
            let ctx = GateContext {
                store: &store,
                clock: &SystemClock,
                run: &run,
                snapshot: &snapshot,
                user: ids::USER,
                box_id: ids::BOX,
                fence: StepFence::Unleased,
                walk: None,
                end: None::<&super::NoEnd>,
            };
            let prd = step_of(
                &store,
                ids::RUN_4,
                (0, 1, 0),
                "prd",
                &[StepStatus::Running, StepStatus::Done],
            )
            .await;
            let review = step_of(
                &store,
                ids::RUN_4,
                (3, 1, 0),
                "review",
                &[StepStatus::Running, StepStatus::Failed],
            )
            .await;

            let edge = loop_edge("review", to, EdgeKind::ChangesRequested, Some(2));
            let outcome = edge_loop(&ctx, &review, &edge)
                .await
                .expect("the loop reads rows and fails the run");
            assert_eq!(outcome, LoopOutcome::NoTarget, "{why}");

            let row = store
                .run(ids::RUN_4)
                .await
                .expect("MemStore never fails a read")
                .expect("RUN_4 exists");
            assert_eq!(row.status, RunStatus::Failed, "{why}");
            assert_eq!(row.failure.as_deref(), Some("no_loop_target"), "{why}");
            let steps = store.run_steps(ids::RUN_4).await.expect("RUN_4 exists");
            let status = |id| {
                steps
                    .iter()
                    .find(|step| step.id == id)
                    .expect("the row exists")
                    .status
            };
            assert_eq!(status(prd.id), StepStatus::Done, "{why}: nothing retired");
            assert_eq!(
                status(review.id),
                StepStatus::Failed,
                "{why}: nothing retired"
            );
            assert_eq!(steps.len(), 2, "{why}: no successor row");
        }
    }

    /// `RUN_4` (the fixture's `running` FEAT run) and its snapshot, made v2 with `edges` in place
    /// of its lift: the gate's park needs a `running` run, which `RUN_3` is not.
    async fn run_4_with(
        store: &MemStore,
        edges: Vec<htui_core::model::SnapshotEdge>,
    ) -> (Run, GraphSnapshot) {
        let run = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        let mut snapshot: GraphSnapshot =
            serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
                .expect("the fixture snapshot is a `GraphSnapshot`");
        snapshot.v = GraphSnapshot::V;
        snapshot.edges = edges;
        (run, snapshot)
    }

    /// FEAT's chain `prd → plan → implement → review` over `next`, with `swap` in place of the
    /// `prd → plan` link when it is `Some`, and `extra` after.
    fn feat_edges(
        swap: Option<htui_core::model::SnapshotEdge>,
        extra: &[htui_core::model::SnapshotEdge],
    ) -> Vec<htui_core::model::SnapshotEdge> {
        use htui_core::model::EdgeKind;
        let mut edges = vec![
            swap.unwrap_or_else(|| loop_edge("prd", "plan", EdgeKind::Next, None)),
            loop_edge("plan", "implement", EdgeKind::Next, None),
            loop_edge("implement", "review", EdgeKind::Next, None),
        ];
        edges.extend_from_slice(extra);
        edges
    }

    /// The bodies of `RUN_4`'s item's notes.
    async fn notes_of_run_4(store: &MemStore, run: &Run) -> Vec<String> {
        store
            .notes(run.item_id.expect("a graph run has an item"))
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .collect()
    }

    /// MOD-138 M2 D8 (plan Q-B): a node with an outgoing `asks_you` edge parks an `ok` settle
    /// whatever its own gate says, `never` and `on_failure` included, and writes the stop note
    /// naming what approve takes and what reject declines. Auto mode's downgrade is a
    /// `gate_effective` of `never`, so this is also why auto mode never skips the stop.
    #[tokio::test]
    async fn an_asks_you_node_parks_an_ok_settle_whatever_its_gate() {
        use crate::command::Rest;
        use htui_core::model::{EdgeKind, Gate, RunStatus};
        for gate in [Gate::Always, Gate::OnFailure, Gate::Never] {
            let store = MemStore::demo();
            let asks = loop_edge("prd", "plan", EdgeKind::AsksYou, None);
            let (run, snapshot) = run_4_with(&store, feat_edges(Some(asks), &[])).await;
            let mut phase = snapshot
                .phases
                .iter()
                .find(|phase| phase.name == "prd")
                .expect("the FEAT graph has a `prd` phase")
                .clone();
            phase.gate_effective = gate;
            let ctx = GateContext {
                store: &store,
                clock: &SystemClock,
                run: &run,
                snapshot: &snapshot,
                user: ids::USER,
                box_id: ids::BOX,
                fence: StepFence::Unleased,
                walk: None,
                end: None::<&super::NoEnd>,
            };
            let prd = step_of(&store, ids::RUN_4, (0, 1, 0), "prd", &[StepStatus::Running]).await;

            let landing = super::apply(
                &ctx,
                &prd,
                &phase,
                Settle::Ok {
                    note: Some("fine".to_owned()),
                },
            )
            .await
            .expect("the park is written");
            assert_eq!(
                landing,
                super::Landing::Rest(Rest {
                    run: RunStatus::AwaitingApproval,
                    position: Some(0),
                    failure: None,
                }),
                "{gate:?}"
            );
            let steps = store.run_steps(ids::RUN_4).await.expect("RUN_4 exists");
            let row = steps
                .iter()
                .find(|row| row.id == prd.id)
                .expect("the row exists");
            assert_eq!(row.status, StepStatus::AwaitingApproval, "{gate:?}");
            let parked = store
                .run(ids::RUN_4)
                .await
                .expect("MemStore never fails a read")
                .expect("RUN_4 exists");
            assert_eq!(parked.status, RunStatus::AwaitingApproval, "{gate:?}");
            let notes = notes_of_run_4(&store, &run).await;
            assert!(
                notes
                    .iter()
                    .any(|body| body == "step `prd` attempt 1: fine"),
                "{gate:?}: the settle's own note: {notes:?}"
            );
            assert!(
                notes.iter().any(|body| body
                    == "step `prd` attempt 1 waits on you: approve takes `plan`; reject or \
                        accept artifact declines it, and the step's work lands either way; \
                        retry redoes the step"),
                "{gate:?}: the stop note: {notes:?}"
            );
        }
    }

    /// MOD-138 M2 D7, blueprint A9: once a back `asks_you` edge's budget is spent, the source
    /// still stops at its gate, now as the escalation: the `LoopExhausted` note and failure, the
    /// run `awaiting_approval`, and the item **not** blocked, because the stop is the checkpoint
    /// and `answer_gate` has no item guard.
    #[tokio::test]
    async fn a_spent_back_asks_you_stop_writes_the_escalation_without_blocking() {
        use crate::command::Rest;
        use htui_core::model::{EdgeKind, Gate, RunStatus};
        let store = MemStore::demo();
        let back = loop_edge("review", "plan", EdgeKind::AsksYou, Some(1));
        let (run, snapshot) = run_4_with(&store, feat_edges(None, &[back])).await;
        let mut phase = snapshot
            .phases
            .iter()
            .find(|phase| phase.name == "review")
            .expect("the FEAT graph has a `review` phase")
            .clone();
        phase.gate_effective = Gate::Never;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let item = run.item_id.expect("a graph run has an item");
        let before = store
            .item(item)
            .await
            .expect("MemStore never fails a read")
            .expect("the item exists")
            .status;
        // `plan` ran twice already: `may_attempt(3, 1)` is spent.
        step_of(
            &store,
            ids::RUN_4,
            (1, 2, 0),
            "plan",
            &[StepStatus::Running, StepStatus::Done],
        )
        .await;
        let review = step_of(
            &store,
            ids::RUN_4,
            (3, 2, 0),
            "review",
            &[StepStatus::Running],
        )
        .await;

        let landing = super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
            .await
            .expect("the park and the notes are written");
        assert_eq!(
            landing,
            super::Landing::Rest(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(3),
                failure: Some(RunFailure::LoopExhausted {
                    kind: EdgeKind::AsksYou,
                    from: "review".to_owned(),
                    to: "plan".to_owned(),
                    attempts: 2,
                }),
            })
        );
        let parked = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        assert_eq!(parked.status, RunStatus::AwaitingApproval);
        let after = store
            .item(item)
            .await
            .expect("MemStore never fails a read")
            .expect("the item exists")
            .status;
        assert_eq!(after, before, "A9: the item is not moved");
        assert_ne!(after, htui_core::model::Status::Blocked);
        let notes = notes_of_run_4(&store, &run).await;
        assert!(
            notes.iter().any(|body| body
                == "asks_you loop exhausted after 2 attempts: `review` to `plan`: phase `plan`, \
                    attempt 2, stop reason `exhausted`"),
            "{notes:?}"
        );
        assert!(
            notes.iter().any(|body| body
                == "step `review` attempt 2 waits on you: approve walks on (the loop back to \
                    `plan` is spent); reject or accept artifact declines it, and the step's work \
                    lands either way; retry redoes the step"),
            "the spent loop is not offered as approve's target: {notes:?}"
        );
    }

    /// MOD-138 M2 D7, blueprint A4 (T5 repair 2): a back `asks_you` edge whose target has no
    /// row (an `if` decision skipped it, or it never ran) is neither open nor spent. The walk
    /// owes no `Loop` over it and `edge_loop` reads it as `NoTarget`, so the stop is no
    /// escalation: no `LoopExhausted` failure or note, and the stop note says the target never
    /// ran instead of calling its loop spent.
    #[tokio::test]
    async fn a_back_asks_you_stop_over_a_target_that_never_ran_does_not_escalate() {
        use crate::command::Rest;
        use htui_core::model::{EdgeKind, Gate, RunStatus};
        let store = MemStore::demo();
        let back = loop_edge("review", "plan", EdgeKind::AsksYou, Some(3));
        let (run, snapshot) = run_4_with(&store, feat_edges(None, &[back])).await;
        let mut phase = snapshot
            .phases
            .iter()
            .find(|phase| phase.name == "review")
            .expect("the FEAT graph has a `review` phase")
            .clone();
        phase.gate_effective = Gate::Never;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        // `plan` has no row: a decision skipped it.
        let review = step_of(
            &store,
            ids::RUN_4,
            (3, 1, 0),
            "review",
            &[StepStatus::Running],
        )
        .await;

        let landing = super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
            .await
            .expect("the park and the note are written");
        assert_eq!(
            landing,
            super::Landing::Rest(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(3),
                failure: None,
            }),
            "a loop that never ran is not exhausted"
        );
        let notes = notes_of_run_4(&store, &run).await;
        assert!(
            !notes.iter().any(|body| body.contains("loop exhausted")),
            "no escalation note: {notes:?}"
        );
        assert!(
            notes.iter().any(|body| body
                == "step `review` attempt 1 waits on you: approve walks on (`plan` never ran, \
                    so there is no loop back to it); reject or accept artifact declines it, and \
                    the step's work lands either way; retry redoes the step"),
            "{notes:?}"
        );
    }

    /// R1 (E1): with two forward `asks_you` edges and no back one (resolve refuses a back edge
    /// beside another `asks_you` edge), the stop note names both targets and says reject
    /// declines them; nothing escalates.
    #[tokio::test]
    async fn two_forward_asks_you_targets_are_both_named_in_the_stop_note() {
        use crate::command::Rest;
        use htui_core::model::{EdgeKind, Gate, RunStatus};
        let store = MemStore::demo();
        let extra = [
            loop_edge("prd", "implement", EdgeKind::AsksYou, None),
            loop_edge("prd", "review", EdgeKind::AsksYou, None),
        ];
        let (run, snapshot) = run_4_with(&store, feat_edges(None, &extra)).await;
        let mut phase = snapshot
            .phases
            .iter()
            .find(|phase| phase.name == "prd")
            .expect("the FEAT graph has a `prd` phase")
            .clone();
        phase.gate_effective = Gate::Never;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let prd = step_of(&store, ids::RUN_4, (0, 1, 0), "prd", &[StepStatus::Running]).await;

        let landing = super::apply(&ctx, &prd, &phase, Settle::Ok { note: None })
            .await
            .expect("the park and the note are written");
        assert_eq!(
            landing,
            super::Landing::Rest(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                failure: None,
            })
        );
        let notes = notes_of_run_4(&store, &run).await;
        assert!(
            notes.iter().any(|body| body
                == "step `prd` attempt 1 waits on you: approve takes `implement`, `review`; \
                    reject or accept artifact declines them, and the step's work lands either \
                    way; retry redoes the step"),
            "{notes:?}"
        );
    }

    /// MOD-138 M2 blueprint A3 and §3.4: on a node that reads its verdict (it has a
    /// `changes_requested` edge) a reject loops over that edge and never declines, so the stop
    /// note says so: accept artifact declines, reject loops back to the `changes_requested`
    /// target.
    #[tokio::test]
    async fn a_verdict_reading_asks_you_stop_says_that_reject_loops() {
        use htui_core::model::{EdgeKind, Gate};
        let store = MemStore::demo();
        let extra = [
            loop_edge("review", "implement", EdgeKind::ChangesRequested, Some(2)),
            loop_edge("review", "plan", EdgeKind::AsksYou, Some(2)),
        ];
        let (run, snapshot) = run_4_with(&store, feat_edges(None, &extra)).await;
        let mut phase = snapshot
            .phases
            .iter()
            .find(|phase| phase.name == "review")
            .expect("the FEAT graph has a `review` phase")
            .clone();
        phase.gate_effective = Gate::Never;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        step_of(
            &store,
            ids::RUN_4,
            (1, 1, 0),
            "plan",
            &[StepStatus::Running, StepStatus::Done],
        )
        .await;
        let review = step_of(
            &store,
            ids::RUN_4,
            (3, 1, 0),
            "review",
            &[StepStatus::Running],
        )
        .await;

        super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
            .await
            .expect("the park and the note are written");
        let notes = notes_of_run_4(&store, &run).await;
        assert!(
            notes.iter().any(|body| body
                == "step `review` attempt 1 waits on you: approve takes `plan` (loops back); \
                    accept artifact declines it, and the step's work lands; reject loops back \
                    to `implement`; retry redoes the step"),
            "{notes:?}"
        );
    }

    /// The stop reasons are read out of an `item_note` by a human and asserted by criterion 7.
    #[test]
    fn loop_stop_display_is_what_the_note_carries() {
        assert_eq!(LoopStop::Exhausted.to_string(), "exhausted");
        assert_eq!(LoopStop::NoProgressHash.to_string(), "no_progress_hash");
        assert_eq!(LoopStop::NoProgressReview.to_string(), "no_progress_review");
    }

    /// A walk whose answer to [`super::WalkPark::shares_park`] a case sets.
    #[derive(Debug)]
    struct Walk(bool);

    impl super::WalkPark for Walk {
        fn shares_park(&self, _run: htui_core::model::RunId) -> bool {
            self.0
        }
    }

    /// `RUN_4`, the fixture's live run, as read, with its snapshot; then parked by another
    /// writer: the shape a gate park meets when a sibling, or a stranger, parked the run first.
    async fn parked_by_another_writer(store: &MemStore) -> (Run, GraphSnapshot) {
        use htui_core::model::RunStatus;
        let run = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        let snapshot = serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
            .expect("the fixture snapshot is a `GraphSnapshot`");
        assert!(
            store
                .transition_run(
                    ids::RUN_4,
                    RunStatus::Running,
                    RunStatus::AwaitingApproval,
                    epoch()
                )
                .await
                .expect("RUN_4 exists"),
            "RUN_4 is `running` in the fixture"
        );
        (run, snapshot)
    }

    /// The status of `RUN_4`'s row `id`.
    async fn status_of_4(store: &MemStore, id: htui_core::model::StepId) -> StepStatus {
        store
            .run_steps(ids::RUN_4)
            .await
            .expect("RUN_4 exists")
            .into_iter()
            .find(|row| row.id == id)
            .expect("the row exists")
            .status
    }

    /// MOD-138 M3 D3 (F6, T3 repair 1): a gate park over a run that already reads
    /// `awaiting_approval`. Only a walk whose sibling may have parked it moves the step alone;
    /// outside a walk, or in one with no sibling to have parked it, the run is another writer's
    /// and plan D125's `StaleWrite` stands, the step unmoved.
    #[tokio::test]
    async fn a_park_over_a_run_another_writer_parked_is_stale_unless_a_sibling_may_have() {
        use crate::command::{EngineError, Rest};
        use htui_core::model::{Gate, RunStatus};

        for (walk, parks) in [
            (None, false),
            (Some(Walk(false)), false),
            (Some(Walk(true)), true),
        ] {
            let store = MemStore::demo();
            let (run, snapshot) = parked_by_another_writer(&store).await;
            let mut phase = snapshot.phases[0].clone();
            phase.gate_effective = Gate::Always;
            phase.retry_limit = 0;
            let ctx = GateContext {
                store: &store,
                clock: &SystemClock,
                run: &run,
                snapshot: &snapshot,
                user: ids::USER,
                box_id: ids::BOX,
                fence: StepFence::Unleased,
                walk: walk.as_ref().map(|walk| walk as &dyn super::WalkPark),
                end: None::<&super::NoEnd>,
            };
            let running = step_of(
                &store,
                ids::RUN_4,
                (phase.position, 1, 0),
                &phase.name,
                &[StepStatus::Running],
            )
            .await;
            let landed = super::apply(&ctx, &running, &phase, Settle::Ok { note: None }).await;
            if parks {
                assert!(
                    matches!(
                        landed,
                        Ok(super::Landing::Rest(Rest {
                            run: RunStatus::AwaitingApproval,
                            ..
                        }))
                    ),
                    "{landed:?}"
                );
                assert_eq!(
                    status_of_4(&store, running.id).await,
                    StepStatus::AwaitingApproval
                );
            } else {
                assert!(
                    matches!(
                        &landed,
                        Err(EngineError::StaleWrite { row, from, to, .. })
                            if row == "the run" && from == "running" && to == "awaiting_approval"
                    ),
                    "{walk:?}: {landed:?}"
                );
                assert_eq!(status_of_4(&store, running.id).await, StepStatus::Running);
            }
        }
    }

    /// MOD-138 M3 D3 (F6, T3 repair 1), plan D125: an escalation over a run another writer
    /// parked stops with `StaleWrite` outside a walk that shares the park, with no item move and
    /// no note; inside one it blocks the item and writes its note.
    #[tokio::test]
    async fn an_escalation_over_a_run_another_writer_parked_is_stale_outside_a_walk() {
        use crate::command::EngineError;
        use htui_core::model::{EdgeKind, SnapshotEdge, Status};

        for (walk, escalates) in [(None, false), (Some(Walk(true)), true)] {
            let store = MemStore::demo();
            let (run, snapshot) = parked_by_another_writer(&store).await;
            let item_id = run.item_id.expect("RUN_4 has an item");
            let target = snapshot.phases[0].clone();
            let edge = SnapshotEdge {
                from: snapshot.phases[1].name.clone(),
                to: target.name.clone(),
                kind: EdgeKind::Fails,
                predicate: None,
                loop_limit: Some(1),
            };
            let item = |store: &MemStore| {
                let store = store.clone();
                async move {
                    store
                        .item(item_id)
                        .await
                        .expect("MemStore never fails a read")
                        .expect("the fixture holds the item")
                        .status
                }
            };
            let before = item(&store).await;
            let notes = store
                .notes(item_id)
                .await
                .expect("MemStore never fails a read")
                .len();
            let ctx = GateContext {
                store: &store,
                clock: &SystemClock,
                run: &run,
                snapshot: &snapshot,
                user: ids::USER,
                box_id: ids::BOX,
                fence: StepFence::Unleased,
                walk: walk.as_ref().map(|walk| walk as &dyn super::WalkPark),
                end: None::<&super::NoEnd>,
            };
            let source = step_of(
                &store,
                ids::RUN_4,
                (snapshot.phases[1].position, 1, 0),
                &edge.from,
                &[StepStatus::Running, StepStatus::Failed],
            )
            .await;
            let escalated = super::escalate(
                &ctx,
                &source,
                &target,
                &edge,
                1,
                LoopStop::Exhausted,
                epoch(),
            )
            .await;
            let after = store
                .notes(item_id)
                .await
                .expect("MemStore never fails a read")
                .len();
            if escalates {
                assert!(
                    matches!(escalated, Ok(LoopOutcome::Escalated { .. })),
                    "{escalated:?}"
                );
                assert_eq!(after, notes + 1, "the escalation's note");
                if before == Status::Open {
                    assert_eq!(item(&store).await, Status::Blocked);
                }
            } else {
                assert!(
                    matches!(&escalated, Err(EngineError::StaleWrite { row, .. }) if row == "the run"),
                    "{escalated:?}"
                );
                assert_eq!(after, notes, "no note after the refused move");
                assert_eq!(item(&store).await, before, "no item move");
            }
        }
    }

    /// `RUN_3` as the demo fixture holds it, and its decoded snapshot.
    fn run_3() -> (Run, GraphSnapshot) {
        let run = demo_data()
            .runs
            .into_iter()
            .find(|row| row.id == ids::RUN_3)
            .expect("the fixture holds RUN_3");
        let snapshot = serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
            .expect("the fixture snapshot is a `GraphSnapshot`");
        (run, snapshot)
    }

    /// Inserts a `phase_name` row of `RUN_3` at `(position, attempt, fanout_index)` and walks it
    /// through `path` with legal compare-and-sets, starting from `pending`.
    async fn step_at(
        store: &MemStore,
        position: i32,
        phase_name: &str,
        attempt: i32,
        fanout_index: i32,
        path: &[StepStatus],
    ) -> RunStep {
        step_of(
            store,
            ids::RUN_3,
            (position, attempt, fanout_index),
            phase_name,
            path,
        )
        .await
    }

    /// [`step_at`] on any fixture run: a `phase_name` row of `run_id` at `(position, attempt,
    /// fanout_index)`, walked through `path` from `pending`.
    async fn step_of(
        store: &MemStore,
        run_id: htui_core::model::RunId,
        (position, attempt, fanout_index): (i32, i32, i32),
        phase_name: &str,
        path: &[StepStatus],
    ) -> RunStep {
        let row = store
            .create_step(NewRunStep {
                id: htui_core::model::StepId::new(),
                run_id,
                position,
                attempt,
                fanout_index,
                phase_name: phase_name.to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("the slot has room for this row");
        let mut from = StepStatus::Pending;
        for &to in path {
            assert!(
                store
                    .transition_step(row.id, from, to, epoch())
                    .await
                    .expect("a legal move"),
                "`{from} -> {to}` applied"
            );
            from = to;
        }
        row
    }

    /// A `research` row of `RUN_3` at `(0, attempt, fanout_index)`: [`step_at`] at position 0.
    async fn step(
        store: &MemStore,
        attempt: i32,
        fanout_index: i32,
        path: &[StepStatus],
    ) -> RunStep {
        step_at(store, 0, "research", attempt, fanout_index, path).await
    }

    /// Writes `body` as a `kind` document of `RUN_3`'s item (`HTUI_ANA_1`), produced by `by` or
    /// by hand. The store allocates the version, so write order is version order.
    async fn produce(store: &MemStore, kind: &str, by: Option<&RunStep>, body: &str) {
        store
            .write_document(NewDocument {
                id: DocumentId::new(),
                item_id: ids::HTUI_ANA_1,
                kind: kind.to_owned(),
                title: kind.to_owned(),
                body: body.to_owned(),
                produced_by_step_id: by.map(|step| step.id),
                created_by: ids::USER,
                created_at: epoch(),
            })
            .await
            .expect("the item, the step and the user exist");
    }

    /// A `review` row of `RUN_3` at `(3, attempt, 0)`, parked and then answered `outcome`, which is
    /// how every review that reaches the loop is marked (`Rejected`) and how a retried one is
    /// (`Retried`).
    async fn review_at(store: &MemStore, attempt: i32, outcome: GateOutcome) -> RunStep {
        let row = step_at(
            store,
            3,
            "review",
            attempt,
            0,
            &[StepStatus::Running, StepStatus::AwaitingApproval],
        )
        .await;
        assert!(
            store
                .answer_gate(row.id, outcome, None, epoch())
                .await
                .expect("the row exists"),
            "the row was awaiting an answer"
        );
        row
    }

    /// The status of every `RUN_3` row, by id.
    async fn status_of(store: &MemStore, id: htui_core::model::StepId) -> StepStatus {
        store
            .run_steps(ids::RUN_3)
            .await
            .expect("RUN_3 exists")
            .into_iter()
            .find(|row| row.id == id)
            .expect("the row exists")
            .status
    }

    /// Plan D66: `RUN_3`'s slot `(0, 1)` retires whole — the `done` winner, a third candidate
    /// still `pending`, and the `done` judge are superseded; the loser that is already
    /// `superseded` is left as it is.
    #[tokio::test]
    async fn retire_supersedes_every_candidate_and_the_judge_of_the_slot() {
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let third = step(&store, 1, 2, &[]).await;
        let judge = step(&store, 1, -1, &[StepStatus::Running, StepStatus::Done]).await;

        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        retire_slot(&ctx, &steps, 0, epoch())
            .await
            .expect("every move is legal");

        for id in [
            ids::STEP_R3_RESEARCH_A,
            ids::STEP_R3_RESEARCH_B,
            third.id,
            judge.id,
        ] {
            assert_eq!(status_of(&store, id).await, StepStatus::Superseded);
        }
        retire_slot(&ctx, &steps, 7, epoch())
            .await
            .expect("a position with no rows is nothing to retire");
    }

    /// M2 D5's split, applied to a group: `running` and `failed` rows — candidates and the judge —
    /// are cancelled, and only the latest attempt's slot is touched.
    #[tokio::test]
    async fn retire_cancels_a_failed_candidate_and_a_failed_judge() {
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let live = step(&store, 2, 0, &[StepStatus::Running]).await;
        let failed = step(&store, 2, 1, &[StepStatus::Running, StepStatus::Failed]).await;
        let judge = step(&store, 2, -1, &[StepStatus::Running, StepStatus::Failed]).await;

        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        retire_slot(&ctx, &steps, 0, epoch())
            .await
            .expect("every move is legal");

        for id in [live.id, failed.id, judge.id] {
            assert_eq!(status_of(&store, id).await, StepStatus::Cancelled);
        }
        assert_eq!(
            status_of(&store, ids::STEP_R3_RESEARCH_A).await,
            StepStatus::Done,
            "attempt 1 is not the latest slot and is left alone"
        );
        assert_eq!(
            status_of(&store, ids::STEP_R3_RESEARCH_B).await,
            StepStatus::Superseded
        );
    }

    /// MOD-139 M2 D11 (ANA-33 §7.3: "That includes their parts and plans"): retiring a planner's
    /// slot retires its parts' latest attempts by the same status split and abandons its plans;
    /// an older attempt of a part stays as it is.
    #[tokio::test]
    async fn retire_takes_a_planners_parts_and_abandons_its_plans() {
        use htui_core::model::{
            NewRunPlan, PlanAdmission, PlanScope, PlanStatus, PlanToAdmit, RunPlanId, StepId,
        };

        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let row = |position: i32, attempt: i32, name: &str, role, parent| NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_3,
            position,
            attempt,
            fanout_index: 0,
            phase_name: name.to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role,
            parent_step_id: parent,
            node_key: Some(name.to_owned()),
        };
        let planner = store
            .create_step(row(20, 1, "implement:plan", StepRole::Planner, None))
            .await
            .expect("the slot has room for the planner");
        assert!(
            store
                .transition_step(
                    planner.id,
                    StepStatus::Pending,
                    StepStatus::Running,
                    epoch()
                )
                .await
                .expect("a legal move")
        );
        let (done, failed) = (
            row(21, 1, "implement/api", StepRole::Part, Some(planner.id)),
            row(22, 1, "implement/ui", StepRole::Part, Some(planner.id)),
        );
        let (done_id, older_id) = (done.id, failed.id);
        let body = crate::divide::plan_body(&[]);
        store
            .admit_plan(
                StepFence::Unleased,
                PlanAdmission {
                    run_id: ids::RUN_3,
                    planner_step_id: planner.id,
                    plan: PlanToAdmit::New(NewRunPlan {
                        id: RunPlanId::new(),
                        run_id: ids::RUN_3,
                        revision: 0,
                        planner_step_id: planner.id,
                        scope: PlanScope::Parts,
                        base_position: 21,
                        digest: crate::divide::plan_digest(&body),
                        body,
                    }),
                    base_refs: serde_json::json!({}),
                    parts: vec![done, failed],
                    at: epoch(),
                },
            )
            .await
            .expect("the planner is running and the parts are well formed");
        let walk = |id, path: &'static [StepStatus]| {
            let store = &store;
            async move {
                let mut from = StepStatus::Pending;
                for &to in path {
                    assert!(
                        store
                            .transition_step(id, from, to, epoch())
                            .await
                            .expect("a legal move")
                    );
                    from = to;
                }
            }
        };
        walk(done_id, &[StepStatus::Running, StepStatus::Done]).await;
        walk(older_id, &[StepStatus::Running, StepStatus::Failed]).await;
        let latest = store
            .create_step(row(22, 2, "implement/ui", StepRole::Part, Some(planner.id)))
            .await
            .expect("attempt 2 has room");
        walk(latest.id, &[StepStatus::Running, StepStatus::Failed]).await;

        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        retire_slot(&ctx, &steps, 20, epoch())
            .await
            .expect("every move is legal");

        assert_eq!(status_of(&store, planner.id).await, StepStatus::Superseded);
        assert_eq!(status_of(&store, done_id).await, StepStatus::Superseded);
        assert_eq!(status_of(&store, latest.id).await, StepStatus::Cancelled);
        assert_eq!(
            status_of(&store, older_id).await,
            StepStatus::Failed,
            "an older attempt stays as it is"
        );
        let plans = store.run_plans(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            plans.iter().map(|plan| plan.status).collect::<Vec<_>>(),
            [PlanStatus::Abandoned]
        );
    }

    /// MOD-139 M2 R1 (F-8, blueprint A6): a planner's slot retires its parts and abandons its plans
    /// **before** the planner row, so a retirement a store error cut short leaves the planner
    /// `done` (still the loop's source, read `failed` by its exhausted part) and the next call
    /// replays it whole; a third call over retired rows is a no-op.
    #[tokio::test]
    async fn a_cut_short_planner_retirement_replays() {
        use htui_core::model::{
            NewRunPlan, PlanAdmission, PlanScope, PlanStatus, PlanToAdmit, RunPlanId, StepId,
        };
        use htui_core::store::mem::MemFault;

        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let row = |position: i32, name: &str, role, parent| NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_3,
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: name.to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role,
            parent_step_id: parent,
            node_key: Some(name.to_owned()),
        };
        let planner = store
            .create_step(row(20, "implement:plan", StepRole::Planner, None))
            .await
            .expect("the slot has room for the planner");
        assert!(
            store
                .transition_step(
                    planner.id,
                    StepStatus::Pending,
                    StepStatus::Running,
                    epoch()
                )
                .await
                .expect("a legal move")
        );
        let (done, failed) = (
            row(21, "implement/api", StepRole::Part, Some(planner.id)),
            row(22, "implement/ui", StepRole::Part, Some(planner.id)),
        );
        let (done_id, failed_id) = (done.id, failed.id);
        let body = crate::divide::plan_body(&[]);
        store
            .admit_plan(
                StepFence::Unleased,
                PlanAdmission {
                    run_id: ids::RUN_3,
                    planner_step_id: planner.id,
                    plan: PlanToAdmit::New(NewRunPlan {
                        id: RunPlanId::new(),
                        run_id: ids::RUN_3,
                        revision: 0,
                        planner_step_id: planner.id,
                        scope: PlanScope::Parts,
                        base_position: 21,
                        digest: crate::divide::plan_digest(&body),
                        body,
                    }),
                    base_refs: serde_json::json!({}),
                    parts: vec![done, failed],
                    at: epoch(),
                },
            )
            .await
            .expect("the planner is running and the parts are well formed");
        for (id, path) in [
            (done_id, [StepStatus::Running, StepStatus::Done]),
            (failed_id, [StepStatus::Running, StepStatus::Failed]),
        ] {
            let mut from = StepStatus::Pending;
            for to in path {
                assert!(
                    store
                        .transition_step(id, from, to, epoch())
                        .await
                        .expect("a legal move")
                );
                from = to;
            }
        }
        let plan_statuses = async || {
            store
                .run_plans(ids::RUN_3)
                .await
                .expect("RUN_3 exists")
                .iter()
                .map(|plan| plan.status)
                .collect::<Vec<_>>()
        };

        store.set_fault(MemFault::TransitionStep(failed_id), true);
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        let cut = retire_slot(&ctx, &steps, 20, epoch()).await;
        assert!(
            matches!(
                cut,
                Err(crate::command::EngineError::Store(
                    htui_core::store::StoreError::Unreachable(_)
                ))
            ),
            "{cut:?}"
        );
        assert_eq!(
            status_of(&store, planner.id).await,
            StepStatus::Done,
            "the planner, the loop's source, is retired last"
        );
        assert_eq!(status_of(&store, failed_id).await, StepStatus::Failed);
        assert_eq!(plan_statuses().await, [PlanStatus::Admitted]);
        store.set_fault(MemFault::TransitionStep(failed_id), false);

        for replay in 0..2 {
            let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
            retire_slot(&ctx, &steps, 20, epoch())
                .await
                .unwrap_or_else(|err| panic!("replay {replay} retires: {err}"));
            assert_eq!(status_of(&store, planner.id).await, StepStatus::Superseded);
            assert_eq!(status_of(&store, done_id).await, StepStatus::Superseded);
            assert_eq!(status_of(&store, failed_id).await, StepStatus::Cancelled);
            assert_eq!(plan_statuses().await, [PlanStatus::Abandoned]);
        }
    }

    /// Plan D66: the hash half compares the winners of attempts 1 and 2. Attempt 2's winner sits
    /// at index 1, so reading index 0 — the pre-fan-out `at()` — would answer the opposite in both
    /// halves of this case.
    #[tokio::test]
    async fn no_progress_compares_the_two_winners_not_index_zero() {
        let store = MemStore::demo();
        let (mut run, snapshot) = run_3();
        let repo = RepoId::new();
        store
            .create_repo(NewRepo {
                id: repo,
                project_id: run.project_id,
                name: "htui".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
        run.repo_scope = vec![repo];
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let settled = [StepStatus::Running, StepStatus::Done];
        let loser = step(&store, 2, 0, &settled).await;
        let winner = step(&store, 2, 1, &settled).await;
        store
            .select_fanout(ids::RUN_3, 0, 2, winner.id, None)
            .await
            .expect("index 1 is a settled candidate of (0, 2)");
        let record = |step, after: &str| {
            let rows = [RunStepCommit {
                run_step_id: step,
                repo_id: repo,
                before_hash: "base".to_owned(),
                after_hash: Some(after.to_owned()),
            }];
            let store = &store;
            async move {
                store
                    .record_commits(StepFence::Unleased, step, &rows)
                    .await
                    .expect("recorded")
            }
        };
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

        // Attempt 1's winner (index 0, `selected`) and attempt 2's loser agree; the winner moved.
        record(ids::STEP_R3_RESEARCH_A, "same").await;
        record(loser.id, "same").await;
        record(winner.id, "moved").await;
        assert_eq!(
            no_progress(&ctx, &steps, 0, 1, 2).await.expect("reads"),
            None,
            "the winner made progress, whatever index 0 did"
        );

        // And the other way round: the winner repeats attempt 1, index 0 does not.
        record(loser.id, "moved").await;
        record(winner.id, "same").await;
        assert_eq!(
            no_progress(&ctx, &steps, 0, 1, 2).await.expect("reads"),
            Some(LoopStop::NoProgressHash),
            "the winner repeated attempt 1's winner"
        );
    }

    /// CLEAN-4 (plan D5): the review half reads every version, not the latest per kind. Two
    /// reviews of this loop that differ only in `\r\n` against `\n` are one review after
    /// `canonical`, so the loop stops on `no_progress_review`. `RUN_3` holds no repo, so the hash
    /// half cannot decide, and the review half is the one that answers.
    #[tokio::test]
    async fn no_progress_review_fires_on_reviews_equal_after_canonicalisation() {
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        assert!(
            run.repo_scope.is_empty(),
            "the hash half answers false on an empty scope, so it cannot be what fires"
        );
        let review = snapshot
            .phases
            .iter()
            .find(|phase| phase.position == 3)
            .expect("the FEAT snapshot has a position 3");
        assert_eq!(
            (review.name.as_str(), review.output_kind.as_str()),
            ("review", "review")
        );
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let first = review_at(&store, 1, GateOutcome::Rejected).await;
        let second = review_at(&store, 2, GateOutcome::Rejected).await;
        produce(
            &store,
            "review",
            Some(&first),
            "---\r\nverdict: request-changes\r\n---\r\nno tests\r\n",
        )
        .await;
        produce(
            &store,
            "review",
            Some(&second),
            "---\nverdict: request-changes\n---\nno tests\n",
        )
        .await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            Some(LoopStop::NoProgressReview),
            "the two reviews differ only in line endings, which `canonical` erases"
        );
    }

    /// CLEAN-4 (plan D5), the two ways the review half must still answer no: two reviews of this
    /// loop that say different things, and `review`-kind documents from outside `review_position`
    /// (the implement at position 2, and one written by hand) whose body would make the top two
    /// identical if they were counted. The last leg is the control: a third review of this loop
    /// that repeats the second *is* read, so the `None`s above come from the filter and not from
    /// an empty read.
    #[tokio::test]
    async fn no_progress_review_counts_only_this_loops_reviews() {
        const SECOND: &str = "---\nverdict: request-changes\n---\nstill no tests\n";
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let first = review_at(&store, 1, GateOutcome::Rejected).await;
        let second = review_at(&store, 2, GateOutcome::Rejected).await;
        produce(
            &store,
            "review",
            Some(&first),
            "---\nverdict: request-changes\n---\nno tests\n",
        )
        .await;
        produce(&store, "review", Some(&second), SECOND).await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            None,
            "the second review says something the first did not"
        );

        // A newer document of another kind by the second review, repeating the first review: the
        // review half reads the review phase's `output_kind`, not whatever the row wrote last.
        produce(
            &store,
            "plan",
            Some(&second),
            "---\nverdict: request-changes\n---\nno tests\n",
        )
        .await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            None,
            "a document of another kind is not the review"
        );

        // Two higher versions of kind `review` repeating the second: one by the implement at
        // position 2, one by hand. Neither is a review of this loop.
        let implement = step_at(
            &store,
            2,
            "implement",
            2,
            0,
            &[StepStatus::Running, StepStatus::Done],
        )
        .await;
        produce(&store, "review", Some(&implement), SECOND).await;
        produce(&store, "review", None, SECOND).await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            None,
            "a `review`-kind document from outside `review_position` is not a review of this loop"
        );

        // The control: a third review of this loop that repeats the second.
        let third = review_at(&store, 3, GateOutcome::Rejected).await;
        produce(&store, "review", Some(&third), SECOND).await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 3).await.expect("reads"),
            Some(LoopStop::NoProgressReview),
            "the two latest reviews of this loop repeat each other, whatever lies between them"
        );
    }

    /// CLEAN-4 review M-1: the review half compares the reviews of two loop turns, not the two
    /// latest review documents. A review answered `Retried` sits between them here and repeats the
    /// last one, so reading the two latest documents would compare that pair and stop a loop that
    /// made progress; only the rows answered `Rejected` are loop turns.
    #[tokio::test]
    async fn no_progress_review_skips_a_retried_review() {
        let store = MemStore::demo();
        let (run, snapshot) = run_3();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let first = review_at(&store, 1, GateOutcome::Rejected).await;
        produce(&store, "review", Some(&first), "no tests").await;
        let retried = review_at(&store, 2, GateOutcome::Retried).await;
        produce(&store, "review", Some(&retried), "tests added").await;
        let last = review_at(&store, 3, GateOutcome::Rejected).await;
        produce(&store, "review", Some(&last), "tests added").await;
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            None,
            "the two rejected reviews differ; the retried one between them is not a loop turn"
        );

        // A promoted review's chat rewrites the first turn's review to repeat the last one: the
        // turn is read through its newest version, so the two turns now agree.
        produce(&store, "review", Some(&first), "tests added").await;
        assert_eq!(
            no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
            Some(LoopStop::NoProgressReview),
            "each turn is read through the newest review it produced"
        );
    }

    /// Plan D125 (review H1): every compare-and-set of the gate honours `Ok(false)`. A row another
    /// writer moved first — the stranger's sweep failing attempt 1 after this walk's lease lapsed —
    /// is a `StaleWrite`, and the gate writes nothing past the refused move: no `done`, no park,
    /// no `finish_run`.
    #[tokio::test]
    async fn a_stale_compare_and_set_in_the_gate_is_a_stale_write() {
        use crate::command::EngineError;
        use htui_core::model::{Gate, RunStatus};

        let (run, snapshot) = run_3();
        let phase_with = |gate: Gate| {
            let mut phase = snapshot.phases[0].clone();
            phase.gate_effective = gate;
            phase.retry_limit = 0;
            phase
        };
        let stale = |refused: &EngineError, row: &str, from: &str, to: &str| {
            assert!(
                matches!(
                    refused,
                    EngineError::StaleWrite { run: stale, row: got, from: f, to: t }
                        if *stale == ids::RUN_3 && got == row && f == from && t == to
                ),
                "{refused}"
            );
        };

        // `never` + ok on a step another writer failed: `running -> done` is refused.
        let store = MemStore::demo();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let failed = step(&store, 2, 0, &[StepStatus::Running, StepStatus::Failed]).await;
        let refused = super::apply(
            &ctx,
            &failed,
            &phase_with(Gate::Never),
            Settle::Ok { note: None },
        )
        .await
        .expect_err("the step is not `running`");
        stale(&refused, &format!("step {}", failed.id), "running", "done");
        assert_eq!(status_of(&store, failed.id).await, StepStatus::Failed);

        // `always` on the same step: the park's first move is refused.
        let refused = super::apply(
            &ctx,
            &failed,
            &phase_with(Gate::Always),
            Settle::Ok { note: None },
        )
        .await
        .expect_err("the step is not `running`");
        stale(
            &refused,
            &format!("step {}", failed.id),
            "running",
            "awaiting_approval",
        );
        assert_eq!(status_of(&store, failed.id).await, StepStatus::Failed);

        // `never` + a verdict: the automatic rejection's park is refused, and nothing is answered.
        let refused = super::apply(
            &ctx,
            &failed,
            &phase_with(Gate::Never),
            Settle::Rejected {
                verdict_line: "verdict: request-changes".to_owned(),
            },
        )
        .await
        .expect_err("the step is not `running`");
        stale(
            &refused,
            &format!("step {}", failed.id),
            "running",
            "awaiting_approval",
        );

        // `never` + failed out of budget on a step another writer finished: no `finish_run`.
        let done = step(&store, 3, 0, &[StepStatus::Running, StepStatus::Done]).await;
        let refused = super::apply(
            &ctx,
            &done,
            &phase_with(Gate::Never),
            Settle::Failed(StepFailure::MissingOutput),
        )
        .await
        .expect_err("the step is not `running`");
        stale(&refused, &format!("step {}", done.id), "running", "failed");
        assert_eq!(status_of(&store, done.id).await, StepStatus::Done);
        let row = store
            .run(ids::RUN_3)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_3 exists");
        assert_eq!(row.status, RunStatus::Done, "no `finish_run` was written");
        assert_eq!(row.failure, None);

        // A park of a running step whose run another writer moved: `RUN_3` is `done`, not
        // `running`, so the park is refused on the run, and being one transaction (R-5) it
        // writes nothing, the step included.
        let live = step(&store, 4, 0, &[StepStatus::Running]).await;
        let refused = super::apply(
            &ctx,
            &live,
            &phase_with(Gate::Always),
            Settle::Ok { note: None },
        )
        .await
        .expect_err("the run is not `running`");
        stale(&refused, "the run", "running", "awaiting_approval");
        assert_eq!(
            status_of(&store, live.id).await,
            StepStatus::Running,
            "a refused park writes nothing"
        );
    }

    /// Plan D144 (review L-c): the automatic rejection's `answer_gate` is a compare-and-set on
    /// `awaiting_approval` like any other. A step another writer moved off `awaiting_approval`
    /// between the park and the answer answers `Ok(false)`, and that is a `StaleWrite`: no
    /// `gate_note`, and nothing after it. The test drives `reject_step` itself: no seam lands
    /// another writer between `apply`'s park and its answer, nor inside the engine's
    /// `fail_judge`, so that both call `reject_step` rests on reading them.
    #[tokio::test]
    async fn a_stale_automatic_rejection_is_a_stale_write() {
        use crate::command::EngineError;

        let store = MemStore::demo();
        let done = step(&store, 2, 0, &[StepStatus::Running, StepStatus::Done]).await;
        let refused = super::reject_step(
            &store,
            ids::RUN_3,
            done.id,
            "verdict: request-changes".to_owned(),
            chrono::Utc::now(),
        )
        .await
        .expect_err("the step is not `awaiting_approval`");
        assert!(
            matches!(
                &refused,
                EngineError::StaleWrite { run, row, from, to }
                    if *run == ids::RUN_3
                        && *row == format!("step {}", done.id)
                        && from == "awaiting_approval"
                        && to == "failed"
            ),
            "{refused}"
        );
        assert_eq!(status_of(&store, done.id).await, StepStatus::Done);
    }
}
