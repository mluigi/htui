//! The scripted transport (feature `test-support`, plan MOD-2 D7).
//!
//! [`FakeDriver`] is a real implementation of the [`AgentDriver`] / [`AgentSession`] seam whose
//! wire is a [`Script`]. It exists so [`crate::conformance`]'s one `CASES` list has something to
//! run against in milestone 1, and so milestone 3's ACP transport inherits a *behavioural*
//! specification rather than a prose one: everything the fake does here that is not a plain
//! "replay the next scripted event" is a rule the real transports owe too.
//!
//! Those rules, in one place:
//!
//! 1. **A session banner.** The first event of every session is
//!    `other { update: "session_started" }` carrying the agent-side session id (`docs/ANA-4.md`
//!    §4.4, `docs/ANA-2.md` §4.8: resuming a promoted step is a query for that row). A resumed
//!    session (`SessionSpec.resume`) reports the id it was resumed from, as a real agent's
//!    restored session does (MOD-125 M3).
//! 2. **Permission requests park.** After a [`ScriptEvent::ParkPermission`] the session emits
//!    nothing further until [`AgentSession::answer_permission`] or [`AgentSession::cancel`]. A
//!    real transport *awaits* at that point; the fake returns [`DriverError::Transport`] instead,
//!    because a test that pulls while parked would otherwise hang rather than fail.
//! 3. **A denied or cancelled call gets a synthesized result.** ACP emits no `tool_result` for a
//!    rejected call, so the driver invents one - `failed` plus a `terminal_reason` - and the
//!    scripted result for that call, if any, is dropped (`docs/ANA-4.md` §4.3 "Tool-call terminal
//!    states", §11 criterion 5). It makes no difference *who* refused: a
//!    [`ScriptEvent::PolicyDenied`] arrives already decided, with no request to answer, and
//!    settles its call the same way (plan D85, D93).
//! 4. **`cancel` answers everything.** Every parked request is answered `cancelled`, every tool
//!    call still open gets its synthesized `failed` result, and the turn closes with
//!    `done { stop_reason: "cancelled" }`.
//! 5. **One `done` per turn precedes the next follow-up.** [`AgentSession::send_follow_up`]
//!    before the turn's `done` is a protocol error, not a queued prompt.
//! 6. **A transport plays the wire its [`DriverCaps`] declare**, wherever a capability changes the
//!    *shape of the recorded rows*. The script says what the agent did; what reaches the wire is
//!    what this transport is able to say about it. A driver built from a registry row carries that
//!    row's profile (plan D12), so the same script degrades the way `docs/ANA-4.md` §4.3 and §7
//!    say it does: with no `edit_proposals` a write is a post-hoc `Edit` tool call and its result
//!    (§4.3 `:545-546`), and with no `usage_mid_turn` the turn's cost reports are held and leave as
//!    one, ahead of the `done` they belong to (§7, plan D91). This is what makes
//!    `tests/extensibility.rs` — which drives the whole conformance list over a **CLI** row — a
//!    statement about the degraded contract rather than about a fake that ignores its own
//!    capabilities.
//!
//!    `permission_requests` is deliberately **not** on that list. A scripted
//!    [`ScriptEvent::ParkPermission`] is played whatever the profile says, because the pipeline it
//!    drives is `htui`'s own (`crate::permission`'s three stages, `agent_worker`'s parking and
//!    answering) and those cases must run over a `cli/fake` row — `R-AGT-5` leaves them no real
//!    agent to name. A fake that refused to park would leave the code under test with no transport
//!    at all, which is a worse falsehood than a script asking for a request this profile would not
//!    have produced. The refusal that *is* enforced is the other direction: a
//!    [`ScriptEvent::PolicyDenied`] on a transport that **has** a permission channel, because that
//!    would write a row claiming a policy settled something nobody ever asked.
//!
//! **Deterministic by construction.** The capture time of the *n*-th envelope is
//! [`crate::conformance::epoch`] plus *n* milliseconds and the agent-side session id is
//! `SessionSpec.resume` when the spec resumes, else derived from `SessionSpec.step_id`, so
//! replaying one script twice produces one byte-identical row set - the property
//! `docs/ANA-4.md` §11 criterion 2 asks for. A wall-clock reading anywhere in here would silently
//! cost that criterion.
//!
//! **Scripted start failures.** [`FakeDriver::failing_starts`] (and
//! [`FakeAdapter::fail_next_starts`] for a driver the registry builds) answers the next `start`s
//! with queued errors, without consuming the script, so a test can drive a resume that fails on
//! the wire and the fresh start that follows on the same driver (MOD-125 M3).

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::TimeDelta;
use htui_core::model::{Agent, AgentBox, EventKind};
use serde_json::{Value, json};

use crate::conformance::{Script, ScriptEvent, Turn, epoch};
use crate::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, PermissionAnswer,
    PermissionRequestId, SessionSpec,
};
use crate::error::DriverError;
use crate::event::{
    DoneEvent, DriverEnvelope, DriverEvent, EditProposalEvent, OtherEvent, PermissionAnswerEvent,
    PermissionOptionKind, PermissionRequestEvent, StopReason, TerminalReason, ToolCallEvent,
    ToolKind, ToolLocation, ToolResultEvent, ToolResultStatus, UsageEvent,
};
use crate::record::AnsweredBy;
use crate::registry::{DriverFactory, TransportBuilder};

// The banner's `other.update`, published here too: the fake writes the same banner every transport
// writes, and it is one string with one definition (`crate::event`).
pub use crate::event::SESSION_STARTED;

/// The name [`FakeDriver::scripted`] gives its driver, and the `cli.stream` value milestone 2
/// registers it under (adapter id `cli/fake`, plan D12 / assumption A2).
pub const FAKE_AGENT_NAME: &str = "fake";

/// The version the banner reports, so a snapshot of the banner never moves with the crate.
const FAKE_AGENT_VERSION: &str = "0.0.0-fake";

// ---------------------------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------------------------

/// The [`SessionSpec`] a fake was last started with, shared with whoever took the handle
/// (MOD-11 D9).
///
/// A driver is boxed into `dyn AgentDriver` before anything starts it, so a test that wants to
/// assert on what the engine handed the transport — `spec.mcp`, the prompt port — takes this handle
/// first ([`FakeDriver::spec_handle`], [`FakeAdapter::spec_handle`]) and reads it after.
#[derive(Debug, Clone, Default)]
pub struct SpecSlot(Arc<Mutex<Option<SessionSpec>>>);

impl SpecSlot {
    /// The spec of the latest `start`, or `None` before the first one.
    ///
    /// A poisoned lock still answers: the slot holds a plain value, and an earlier panic is the
    /// failing case's own report.
    #[must_use]
    pub fn get(&self) -> Option<SessionSpec> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Records `spec`; the guard drops before this returns.
    fn set(&self, spec: SessionSpec) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(spec);
    }
}

/// A transport whose wire is a [`Script`].
///
/// The script sits in a slot rather than in a field because milestone 2's `FakeAdapter` loads it
/// through an `Arc<Mutex<Option<Script>>>` and [`AgentDriver::start`] drains it (plan D12): one
/// driver plays one script exactly once, which is what a real process does.
#[derive(Debug)]
pub struct FakeDriver {
    name: String,
    caps: DriverCaps,
    script: Mutex<Option<Script>>,
    /// What [`AgentDriver::start`] was handed (MOD-11 D9).
    spec: SpecSlot,
    /// Start failures still to answer, one per [`AgentDriver::start`], in order (MOD-125 M3 D9).
    start_failures: Mutex<VecDeque<DriverError>>,
}

impl FakeDriver {
    /// A driver named `fake` that advertises every capability, for the conformance suite.
    #[must_use]
    pub fn scripted(script: Script) -> Self {
        Self::new(FAKE_AGENT_NAME, Self::full_caps(), script)
    }

    /// A driver with a caller-chosen name and capability profile.
    ///
    /// Milestone 2's registry proof builds one of these from an `agent` row, so the caps are the
    /// row's and not the fake's (plan D12).
    #[must_use]
    pub fn new(name: impl Into<String>, caps: DriverCaps, script: Script) -> Self {
        Self {
            name: name.into(),
            caps,
            script: Mutex::new(Some(script)),
            spec: SpecSlot::default(),
            start_failures: Mutex::new(VecDeque::new()),
        }
    }

    /// This driver, answering its next `start`s with `errors`, one each and in order, before it
    /// plays its script (MOD-125 M3 D9). A refused `start` still records its spec and leaves the
    /// script in place, so the next `start` on the same driver plays it: the shape of a resume
    /// that fails on the wire and falls back to a fresh session.
    #[must_use]
    pub fn failing_starts(self, errors: impl IntoIterator<Item = DriverError>) -> Self {
        self.start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(errors);
        self
    }

    /// The handle on the spec this driver's [`AgentDriver::start`] records. Take it before the
    /// driver is boxed.
    #[must_use]
    pub fn spec_handle(&self) -> SpecSlot {
        self.spec.clone()
    }

    /// This driver, recording into `slot` instead of a slot of its own.
    #[must_use]
    pub fn with_spec_slot(mut self, slot: SpecSlot) -> Self {
        self.spec = slot;
        self
    }

    /// Every session predicate true: the fake is the reference transport, so a case is never
    /// skipped for want of a capability.
    #[must_use]
    pub const fn full_caps() -> DriverCaps {
        DriverCaps {
            permission_requests: true,
            edit_proposals: true,
            plans: true,
            thoughts: true,
            follow_up_in_session: true,
            resume: true,
            usage: true,
            // A script puts a `usage` event wherever it likes, including mid-turn, so no case is
            // skipped for want of this one (plan D91).
            usage_mid_turn: true,
            // The one exception: the fake is the reference transport for *sessions*, and
            // `authenticate` is proven through the refusing default body instead (plan MOD-21
            // D10). A fake that claimed a login it does not perform would make the contract
            // case that compares predicate against operation pass for the wrong reason.
            authenticate: false,
            // The fake launches no server, so it declares none (MOD-127 M2 D7): a test that wants
            // the "agent can use servers" case turns the two on with `..full_caps()`.
            mcp_stdio: false,
            mcp_http: false,
        }
    }
}

impl AgentDriver for FakeDriver {
    fn name(&self) -> &str {
        &self.name
    }

    fn caps(&self) -> DriverCaps {
        self.caps
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        // The guard is taken and dropped before the future is built: a `MutexGuard` is not `Send`
        // and `DriverFuture` is, so holding one across the `async move` would not compile. The
        // "never hold a lock across an await" rule is enforced here by the type system. The spec
        // slot follows the same rule: recorded, and its guard dropped, before the future.
        self.spec.set(spec.clone());
        // A queued failure answers before the script is touched, so it stays for the next start.
        let failure = self
            .start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        if let Some(err) = failure {
            return Box::pin(async move { Err(err) });
        }
        let taken =
            self.script.lock().map(|mut slot| slot.take()).map_err(|_| {
                DriverError::Transport("the fake's script slot is poisoned".to_owned())
            });
        let name = self.name.clone();
        let caps = self.caps;
        Box::pin(async move {
            if prompt.is_empty() {
                return Err(DriverError::Transport(
                    "a session starts with a prompt".to_owned(),
                ));
            }
            let script = taken?.ok_or_else(|| {
                DriverError::Transport("the fake's script has already been played".to_owned())
            })?;
            Ok(Box::new(FakeSession::open(&name, caps, &spec, script)) as Box<dyn AgentSession>)
        })
    }
}

// ---------------------------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------------------------

/// One playthrough of one [`Script`]: a [`Turn`] per prompt or follow-up.
#[derive(Debug)]
pub struct FakeSession {
    session_ref: AgentSessionRef,
    retain_raw: bool,
    /// What this session's driver declared, and therefore what it is allowed to put on the wire
    /// (rule 6). [`FakeDriver::scripted`] passes [`FakeDriver::full_caps`]; a registry row passes
    /// its own, which is how `tests/extensibility.rs` drives the whole suite over a transport that
    /// answers `false` to three of them.
    caps: DriverCaps,
    /// Turns not yet opened; [`AgentSession::send_follow_up`] opens the next one.
    turns: VecDeque<Turn>,
    /// The open turn's remaining script.
    queue: VecDeque<ScriptEvent>,
    /// Events the session owes the caller before it reads the script again: the banner, and every
    /// result and `done` the transport synthesized.
    pending: VecDeque<DriverEvent>,
    /// Requests emitted and not yet answered. Non-empty means the session is stalled.
    parked: Vec<PermissionRequestEvent>,
    /// Tool calls emitted with no result yet, in emission order.
    open_calls: Vec<String>,
    /// Tool calls that already have a result, scripted or synthesized. A second one is dropped.
    settled_calls: BTreeSet<String>,
    /// Envelopes handed out so far: the deterministic clock, and the `raw` sequence number.
    clock: i64,
    /// Whether the open turn is still short of its `done`.
    turn_open: bool,
    /// Whether the session is finished: no further event, no further accepted call.
    ended: bool,
    /// The open turn's cost, accumulated rather than reported, when `caps.usage_mid_turn` is
    /// `false` (rule 6). Emitted as one report just before the turn's `done`.
    held_usage: Option<UsageEvent>,
    /// The session's cumulative cost in micros, which the held report carries as
    /// `cost_micros_total`. A session total and not a turn's, because that is what the key means
    /// (`docs/ANA-4.md` §7).
    spent_micros: i64,
    /// Ids minted for the tool calls a transport with no `edit_proposals` surfaces a write as.
    edits: u32,
}

impl FakeSession {
    /// Opens a session on turn 0 of the script, with the banner already queued.
    fn open(name: &str, caps: DriverCaps, spec: &SessionSpec, script: Script) -> Self {
        // The resumed session's own id, as a real agent reports it (MOD-125 M3 D9); otherwise
        // derived from the step, never minted: two replays of one script must agree on every
        // persisted byte, and the banner carries this id into a row (§11 criterion 2).
        let session_ref = spec
            .resume
            .clone()
            .unwrap_or_else(|| AgentSessionRef::new(format!("fake-{}", spec.step_id)));
        let mut turns: VecDeque<Turn> = script.turns.into();
        let queue: VecDeque<ScriptEvent> = turns
            .pop_front()
            .map(|turn| turn.events.into())
            .unwrap_or_default();
        let banner = DriverEvent::Other(OtherEvent {
            update: SESSION_STARTED.to_owned(),
            body: json!({
                "session_id": session_ref.as_str(),
                "protocol_version": 1,
                "agent_name": name,
                "agent_version": FAKE_AGENT_VERSION,
                "models": [],
            }),
        });
        Self {
            session_ref,
            retain_raw: spec.retain_raw,
            caps,
            turns,
            queue,
            pending: VecDeque::from(vec![banner]),
            parked: Vec::new(),
            open_calls: Vec::new(),
            settled_calls: BTreeSet::new(),
            clock: 0,
            turn_open: true,
            ended: false,
            held_usage: None,
            spent_micros: 0,
            edits: 0,
        }
    }

    /// Wraps one event as the envelope the recorder consumes, stamping the deterministic clock and
    /// synthesizing a wire message when the spec asked for one.
    fn envelope(&mut self, event: DriverEvent) -> DriverEnvelope {
        let n = self.clock;
        self.clock += 1;
        self.note(&event);
        let raw = self.retain_raw.then(|| {
            json!({
                "fake_wire": EventKind::from(&event).as_str(),
                "n": n,
                "body": payload_of(&event),
            })
        });
        DriverEnvelope {
            event,
            raw,
            at: epoch() + TimeDelta::milliseconds(n),
        }
    }

    /// Updates the call and turn bookkeeping an emitted event implies.
    fn note(&mut self, event: &DriverEvent) {
        match event {
            DriverEvent::ToolCall(call) => {
                if !self.open_calls.contains(&call.tool_call_id)
                    && !self.settled_calls.contains(&call.tool_call_id)
                {
                    self.open_calls.push(call.tool_call_id.clone());
                }
            }
            DriverEvent::ToolResult(result) => self.settle_bookkeeping(&result.tool_call_id),
            DriverEvent::Done(_) => self.turn_open = false,
            _ => {}
        }
    }

    /// Marks a call answered without emitting anything.
    fn settle_bookkeeping(&mut self, call: &str) {
        self.settled_calls.insert(call.to_owned());
        self.open_calls.retain(|open| open != call);
    }

    /// Folds one scripted cost report into the turn's single held one (rule 6,
    /// `caps.usage_mid_turn: false`).
    ///
    /// Deltas are summed, the running session total is carried, and the context figures are the
    /// last report's — a context window is a level, not an increment. The vendor blob is the last
    /// one the turn carried, which is the shape §7 describes and what the real dialect does with a
    /// `rate_limit_event` that arrives before the turn's `result`.
    fn hold_usage(&mut self, report: &UsageEvent) {
        let held = self.held_usage.get_or_insert_with(UsageEvent::default);
        let sum = |carried: Option<i64>, added: Option<i64>| match (carried, added) {
            (None, None) => None,
            (carried, added) => Some(carried.unwrap_or_default() + added.unwrap_or_default()),
        };
        held.input_tokens = sum(held.input_tokens, report.input_tokens);
        held.output_tokens = sum(held.output_tokens, report.output_tokens);
        held.cache_read_tokens = sum(held.cache_read_tokens, report.cache_read_tokens);
        held.cache_write_tokens = sum(held.cache_write_tokens, report.cache_write_tokens);
        held.cost_micros = sum(held.cost_micros, report.cost_micros);
        held.context_used = report.context_used.or(held.context_used);
        held.context_size = report.context_size.or(held.context_size);
        held.quota = report.quota.clone().or_else(|| held.quota.take());
        held.usage_scope = report
            .usage_scope
            .clone()
            .or_else(|| held.usage_scope.take());
        self.spent_micros += report.cost_micros.unwrap_or_default();
        held.cost_micros_total = Some(self.spent_micros);
    }

    /// The `tool_call` a transport with no `edit_proposals` surfaces a write as (rule 6,
    /// `docs/ANA-4.md` §4.3 `:545-546`: "surfaces them only as post-hoc `Edit`/`Write` tool
    /// calls").
    ///
    /// A fresh id per write, because a write that already happened is not a pending change waiting
    /// to be superseded: two writes to one path are two calls, and the id is what says so.
    fn post_hoc_edit(&mut self, proposal: &EditProposalEvent) -> DriverEvent {
        self.edits += 1;
        let tool_call_id = format!("edit-{}", self.edits);
        self.pending
            .push_back(DriverEvent::ToolResult(ToolResultEvent {
                tool_call_id: tool_call_id.clone(),
                status: ToolResultStatus::Completed,
                output: None,
                locations: Vec::new(),
                terminal_reason: None,
            }));
        DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id,
            title: format!("Write {}", proposal.path),
            tool_kind: ToolKind::Edit,
            input: json!({ "path": proposal.path }),
            locations: vec![ToolLocation {
                path: proposal.path.clone(),
                line: None,
            }],
        })
    }

    /// Queues the `failed` result `htui` invents for a call the protocol will never answer
    /// (`docs/ANA-4.md` §4.3). A call that already has a result is left alone.
    fn synthesize_result(&mut self, call: &str, reason: TerminalReason) {
        if self.settled_calls.contains(call) {
            return;
        }
        self.settle_bookkeeping(call);
        self.pending
            .push_back(DriverEvent::ToolResult(ToolResultEvent {
                tool_call_id: call.to_owned(),
                status: ToolResultStatus::Failed,
                output: None,
                locations: Vec::new(),
                terminal_reason: Some(reason),
            }));
    }
}

impl AgentSession for FakeSession {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        Some(&self.session_ref)
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if let Some(event) = self.pending.pop_front() {
                return Ok(Some(self.envelope(event)));
            }
            if self.ended {
                return Ok(None);
            }
            if let Some(parked) = self.parked.first() {
                return Err(DriverError::Transport(format!(
                    "permission request `{}` is parked: answer or cancel it before pulling again",
                    parked.request_id
                )));
            }
            if !self.turn_open {
                return Ok(None);
            }
            loop {
                // Rule 6: the turn's one held cost report leaves **ahead** of the `done` it belongs
                // to and the `done` stays in the queue, so the recorder sees the figure while the
                // turn is still open and a cancel that follows still has a turn to clear. That
                // ordering is what lets a per-run cap answer a breach whose number only exists at
                // the end of the turn (plan D91, `run_cap_breach_cancels_within_one_event`).
                if self.held_usage.is_some()
                    && matches!(
                        self.queue.front(),
                        Some(ScriptEvent::Emit(DriverEvent::Done(_)))
                    )
                {
                    let held = self.held_usage.take().expect("the guard just checked it");
                    return Ok(Some(self.envelope(DriverEvent::Usage(held))));
                }
                let Some(step) = self.queue.pop_front() else {
                    return Err(DriverError::Transport(
                        "the script's turn ran out before its `done`".to_owned(),
                    ));
                };
                match step {
                    ScriptEvent::Emit(DriverEvent::ToolResult(result))
                        if self.settled_calls.contains(&result.tool_call_id) =>
                    {
                        // The call was already answered by a rejection or a cancel, and a
                        // protocol that then sent its own result would be sending a second one.
                    }
                    // Rule 6, the two reshaping arms. Each is the degradation `docs/ANA-4.md` §4.3
                    // and §7 *name*, played rather than described: a script says what the agent
                    // did, and a transport puts on the wire what it is able to say about it.
                    ScriptEvent::Emit(DriverEvent::Usage(report)) if !self.caps.usage_mid_turn => {
                        self.hold_usage(&report);
                    }
                    ScriptEvent::Emit(DriverEvent::EditProposal(proposal))
                        if !self.caps.edit_proposals =>
                    {
                        let call = self.post_hoc_edit(&proposal);
                        return Ok(Some(self.envelope(call)));
                    }
                    ScriptEvent::Emit(event) => return Ok(Some(self.envelope(event))),
                    ScriptEvent::ParkPermission(request) => {
                        self.parked.push(request.clone());
                        return Ok(Some(self.envelope(DriverEvent::PermissionRequest(request))));
                    }
                    ScriptEvent::PolicyDenied(call) if self.caps.permission_requests => {
                        return Err(DriverError::Transport(format!(
                            "script marker `policy_denied({call})`: this transport has a \
                             permission channel and asks rather than being told"
                        )));
                    }
                    ScriptEvent::ExpectCancel => {
                        return Err(DriverError::Transport(
                            "script marker `expect_cancel`: this turn ends only by `cancel`"
                                .to_owned(),
                        ));
                    }
                    ScriptEvent::PolicyDenied(call) => {
                        // Rule 3 by the other route (plan D85, D93). The refusal *is* the answer,
                        // so the call is settled here and now: its synthesized `failed` result is
                        // queued behind the answer, and the script's own later result for it is
                        // dropped by the arm above. The answer is a typed event and goes on the
                        // wire as itself — a transport whose policy refused a call has nothing to
                        // ask and nobody to wait for, so there is no request to park and no string
                        // for the recorder to recognize.
                        self.synthesize_result(&call, TerminalReason::Rejected);
                        return Ok(Some(self.envelope(DriverEvent::PermissionAnswer(
                            PermissionAnswerEvent {
                                // With no request to name, the refused call names itself: the two
                                // ids are one string, which is what makes the pair joinable from
                                // either side (`PermissionAnswerEvent::request_id`).
                                request_id: PermissionRequestId::new(call.clone()),
                                tool_call_id: Some(call),
                                option_id: None,
                                by: AnsweredBy::Policy,
                                cancelled: false,
                                denied: true,
                            },
                        ))));
                    }
                }
            }
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            if self.ended {
                return Err(DriverError::Closed);
            }
            if text.is_empty() {
                return Err(DriverError::Transport(
                    "a follow-up carries text".to_owned(),
                ));
            }
            if self.turn_open {
                return Err(DriverError::Transport(
                    "a follow-up before the turn's `done`: exactly one `done` per turn precedes \
                     the next accepted follow-up"
                        .to_owned(),
                ));
            }
            let Some(turn) = self.turns.pop_front() else {
                self.ended = true;
                return Err(DriverError::Closed);
            };
            self.queue = turn.events.into();
            self.turn_open = true;
            Ok(())
        })
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            if self.ended {
                return Err(DriverError::Closed);
            }
            let Some(index) = self
                .parked
                .iter()
                .position(|parked| parked.request_id == request_id)
            else {
                return Err(DriverError::Transport(format!(
                    "no parked permission request `{request_id}`"
                )));
            };
            let request = self.parked.remove(index);
            let reason = match &answer {
                PermissionAnswer::Cancelled => Some(TerminalReason::Cancelled),
                PermissionAnswer::Selected(option_id) => {
                    let Some(option) = request.options.iter().find(|o| &o.id == option_id) else {
                        return Err(DriverError::Transport(format!(
                            "`{request_id}` offers no option `{option_id}`"
                        )));
                    };
                    matches!(
                        option.kind,
                        PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
                    )
                    .then_some(TerminalReason::Rejected)
                }
            };
            if let Some(reason) = reason
                && let Some(call) = request.tool_call_id.clone()
            {
                self.synthesize_result(&call, reason);
            }
            Ok(())
        })
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            // The fake owns no child process, so the grace window has nothing to wait for: a real
            // transport sends `session/cancel` (or SIGINT) and kills the tree once it elapses.
            let _ = grace;
            if self.ended {
                return Ok(());
            }
            for request in core::mem::take(&mut self.parked) {
                if let Some(call) = request.tool_call_id {
                    self.synthesize_result(&call, TerminalReason::Cancelled);
                }
            }
            for call in core::mem::take(&mut self.open_calls) {
                self.synthesize_result(&call, TerminalReason::Cancelled);
            }
            // A cancelled turn reports no cost (rule 6; plan finding F-2 measured exactly this on
            // the real binary — an aborted turn's envelope carries `total_cost_usd: 0` and an
            // empty `modelUsage`). Held reports are dropped rather than flushed: the turn is over
            // before the figure it would have carried was ever settled.
            self.held_usage = None;
            self.queue.clear();
            self.turns.clear();
            // Only a turn that is **open** is owed a `done`. Cancelling between turns ends the
            // session, not a turn, and a second `done` would be a row for a turn that never
            // started — `docs/ANA-4.md` §4.1 says exactly one per turn. (Milestone 3: the ACP
            // transport guards this the same way, and the two transports must not differ about
            // what the rows say.)
            if self.turn_open {
                self.pending.push_back(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::Cancelled,
                }));
                self.turn_open = false;
            }
            self.ended = true;
            Ok(())
        })
    }
}

/// The payload document of one event, for the synthesized `raw` blob.
///
/// A real transport carries the message it actually received; the fake carries the payload it is
/// about to produce, which is enough for `docs/ANA-4.md` §11 criterion 4 ("the same rows with
/// `raw` populated") and gives the scrubber something in `raw` to mask.
fn payload_of(event: &DriverEvent) -> Value {
    let encoded = match event {
        DriverEvent::AssistantChunk(inner) | DriverEvent::ThoughtChunk(inner) => {
            serde_json::to_value(inner)
        }
        DriverEvent::ToolCall(inner) => serde_json::to_value(inner),
        DriverEvent::ToolResult(inner) => serde_json::to_value(inner),
        DriverEvent::EditProposal(inner) => serde_json::to_value(inner),
        DriverEvent::PermissionRequest(inner) => serde_json::to_value(inner),
        DriverEvent::PermissionAnswer(inner) => serde_json::to_value(inner),
        DriverEvent::Plan(inner) => serde_json::to_value(inner),
        DriverEvent::Usage(inner) => serde_json::to_value(inner),
        DriverEvent::Error(inner) => serde_json::to_value(inner),
        DriverEvent::Done(inner) => serde_json::to_value(inner),
        DriverEvent::Other(inner) => serde_json::to_value(inner),
    };
    encoded.unwrap_or(Value::Null)
}

// ---------------------------------------------------------------------------------------------
// The registry adapter (plan D12, assumption A2)
// ---------------------------------------------------------------------------------------------

/// The fake reached through the **production** factory, as adapter id `cli/fake`.
///
/// A registry row asks for it the same way it would ask for a real stream adapter — by naming
/// `settings.cli.stream` — which is what makes milestone 2's `R-AGT-5` proof structural rather
/// than decorative: the unknown agent's row travels the production path, and only the last hop
/// differs. `fake` extends `docs/ANA-4.md` §5.2's `cli.stream` vocabulary under `test-support`
/// alone, so no shipped build can be pointed at it (assumption A2).
///
/// The script lives in a shared slot: the harness loads one, [`TransportBuilder::build`] hands it
/// to a fresh [`FakeDriver`], and the driver drains it on `start`.
#[derive(Debug, Clone, Default)]
pub struct FakeAdapter {
    script: Arc<Mutex<Option<Script>>>,
    /// Handed to every driver [`TransportBuilder::build`] produces (MOD-11 D9).
    spec: SpecSlot,
    /// Start failures the next driver [`TransportBuilder::build`] produces answers first
    /// ([`FakeDriver::failing_starts`]); the build drains them (MOD-125 M3 D9).
    start_failures: Arc<Mutex<VecDeque<DriverError>>>,
}

impl FakeAdapter {
    /// An adapter with no script loaded.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads the script the next [`TransportBuilder::build`] will hand to its driver.
    ///
    /// # Panics
    /// If the slot's lock is poisoned, which in a test means an earlier case panicked while
    /// holding it — reporting that here beats reporting an empty script three assertions later.
    pub fn load(&self, script: Script) {
        *self.script.lock().expect("the script slot is not poisoned") = Some(script);
    }

    /// Queues `errors` for the next driver [`TransportBuilder::build`] produces: its `start`s
    /// answer them one each, in order, before it plays its script ([`FakeDriver::failing_starts`],
    /// MOD-125 M3 D9). The build drains the queue, so a later driver starts clean.
    pub fn fail_next_starts(&self, errors: impl IntoIterator<Item = DriverError>) {
        self.start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(errors);
    }

    /// The handle on the spec the latest driver this adapter built was started with.
    #[must_use]
    pub fn spec_handle(&self) -> SpecSlot {
        self.spec.clone()
    }
}

impl TransportBuilder for FakeAdapter {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        let script = self
            .script
            .lock()
            .map_err(|_| DriverError::Transport("the fake's script slot is poisoned".to_owned()))?
            .take()
            .ok_or_else(|| {
                DriverError::Transport("no script was loaded for this session".to_owned())
            })?;
        // The driver takes its name and capabilities from the **row**, not from the fake, so a
        // test asserting on `driver.name()` is asserting about the registry rather than about a
        // constant in this file. (This comment deliberately does not name the agent that test
        // uses: `tests/extensibility.rs` sweeps the tree for it, and a mention here would make the
        // proof circular.)
        let failures = std::mem::take(
            &mut *self
                .start_failures
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        Ok(Box::new(
            FakeDriver::new(agent.name.clone(), caps, script)
                .with_spec_slot(self.spec.clone())
                .failing_starts(failures),
        ))
    }
}

impl DriverFactory {
    /// A factory with the test-only adapters registered: `cli/fake`, and nothing else.
    ///
    /// The production registrations are milestone 3's `acp` and milestone 8's
    /// `cli/claude_stream_json`.
    ///
    /// Its adapter is unreachable from outside, so this is the factory for asserting *routing* —
    /// which ids exist, which row is refused. A caller that needs to drive a session registers its
    /// own [`FakeAdapter`] so it can [`load`](FakeAdapter::load) a script into it.
    #[must_use]
    pub fn with_test_support() -> Self {
        let mut factory = Self::new();
        factory.register("cli/fake", Box::new(FakeAdapter::new()));
        factory
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use chrono::Utc;
    use htui_core::model::{Agent, AgentId, Billing, StepId, Transport};
    use serde_json::json;

    use super::{FakeAdapter, FakeDriver, SESSION_STARTED};
    use crate::conformance::Script;
    use crate::driver::{
        AgentDriver, AgentSessionRef, McpServerSpec, PermissionPolicy, SessionSpec, ToolExposure,
    };
    use crate::error::DriverError;
    use crate::event::DriverEvent;
    use crate::registry::TransportBuilder;

    /// A spec carrying one MCP server, so "the recorded spec" is visibly the one that was started.
    fn spec() -> SessionSpec {
        SessionSpec {
            agent_id: AgentId::new(),
            step_id: StepId::new(),
            cwd: PathBuf::from("/scratch"),
            extra_dirs: Vec::new(),
            env: BTreeMap::new(),
            model: None,
            tools: ToolExposure::default(),
            mcp: vec![McpServerSpec {
                name: "htui".to_owned(),
                command: "/abs/htui".to_owned(),
                args: vec!["mcp".to_owned()],
                env: BTreeMap::from([("HTUI_MCP_TOKEN".to_owned(), "token".to_owned())]),
                ..McpServerSpec::default()
            }],
            permission: PermissionPolicy::default(),
            retain_raw: false,
            resume: None,
            budget_micros: None,
            prompt: None,
            place: None,
        }
    }

    /// A `cli/fake` registry row: only the name and caps reach the driver.
    fn row() -> Agent {
        let now = Utc::now();
        Agent {
            id: AgentId::new(),
            name: "scripted-fake".to_owned(),
            transport: Transport::Cli,
            launch: json!({ "command": "unused", "args": [], "env": {} }),
            models: Vec::new(),
            default_model: None,
            billing: Billing::Subscription,
            enabled: true,
            settings: json!({ "cli": { "stream": "fake" } }),
            created_at: now,
            updated_at: now,
        }
    }

    /// MOD-11 D9: the handle is taken before the driver is boxed and sees what `start` was given,
    /// and a slot handed in with `with_spec_slot` is the one the driver writes.
    #[tokio::test]
    async fn the_spec_handle_sees_the_started_spec() {
        let driver = FakeDriver::scripted(Script::one_turn(Vec::new()));
        let handle = driver.spec_handle();
        assert_eq!(handle.get(), None, "nothing started yet");

        let started = spec();
        let _session = driver
            .start(started.clone(), "hi".to_owned())
            .await
            .expect("the fake starts");
        assert_eq!(handle.get(), Some(started));

        let shared = super::SpecSlot::default();
        let driver =
            FakeDriver::scripted(Script::one_turn(Vec::new())).with_spec_slot(shared.clone());
        let other = spec();
        let _session = driver
            .start(other.clone(), "hi".to_owned())
            .await
            .expect("the fake starts");
        assert_eq!(shared.get(), Some(other.clone()));
        assert_eq!(driver.spec_handle().get(), Some(other));
    }

    /// MOD-11 D9: the adapter's handle sees the spec of the driver its `build` produced.
    #[tokio::test]
    async fn the_adapter_handle_sees_the_built_drivers_spec() {
        let adapter = FakeAdapter::new();
        let handle = adapter.spec_handle();
        adapter.load(Script::one_turn(Vec::new()));
        let driver = adapter
            .build(&row(), None, FakeDriver::full_caps())
            .expect("a loaded script builds");
        assert_eq!(handle.get(), None, "built, not started");

        let spec = spec();
        let _session = driver
            .start(spec.clone(), "hi".to_owned())
            .await
            .expect("the fake starts");
        assert_eq!(handle.get(), Some(spec));
    }

    /// The banner's `session_id` of a started session, and the session's own ref.
    async fn banner_id(driver: &FakeDriver, spec: SessionSpec) -> (String, String) {
        let mut session = driver
            .start(spec, "hi".to_owned())
            .await
            .expect("the fake starts");
        let session_ref = session
            .session_ref()
            .expect("the fake names its session")
            .as_str()
            .to_owned();
        let banner = session
            .next_event()
            .await
            .expect("the banner is a well-formed event")
            .expect("the banner comes first");
        let DriverEvent::Other(other) = banner.event else {
            panic!("the first event is the banner: {:?}", banner.event);
        };
        assert_eq!(other.update, SESSION_STARTED);
        let id = other.body["session_id"]
            .as_str()
            .expect("the banner carries a string session id")
            .to_owned();
        (id, session_ref)
    }

    /// MOD-125 M3 (D9): a resumed session keeps the id it was resumed from, as a real agent does;
    /// a fresh one derives its id from the step.
    #[tokio::test]
    async fn the_banner_carries_the_resumed_session_id() {
        let fresh = spec();
        let derived = format!("fake-{}", fresh.step_id);
        let driver = FakeDriver::scripted(Script::one_turn(Vec::new()));
        assert_eq!(
            banner_id(&driver, fresh.clone()).await,
            (derived.clone(), derived)
        );

        let resumed = SessionSpec {
            resume: Some(AgentSessionRef::new("sess_7")),
            ..fresh
        };
        let driver = FakeDriver::scripted(Script::one_turn(Vec::new()));
        assert_eq!(
            banner_id(&driver, resumed).await,
            ("sess_7".to_owned(), "sess_7".to_owned())
        );
    }

    /// MOD-125 M3 (D9): a queued start failure is answered after the spec is recorded and without
    /// taking the script, so the next `start` on the same driver plays it. Failures answer in
    /// order, one per `start`.
    #[tokio::test]
    async fn a_queued_start_failure_answers_once_and_keeps_the_script() {
        let driver = FakeDriver::scripted(Script::one_turn(Vec::new())).failing_starts([
            DriverError::Closed,
            DriverError::Transport("refused".to_owned()),
        ]);
        let handle = driver.spec_handle();

        let first = spec();
        let refused = driver.start(first.clone(), "hi".to_owned()).await;
        assert_eq!(refused.err(), Some(DriverError::Closed));
        assert_eq!(handle.get(), Some(first), "the spec is recorded first");

        let refused = driver.start(spec(), "hi".to_owned()).await;
        assert_eq!(
            refused.err(),
            Some(DriverError::Transport("refused".to_owned()))
        );

        let second = spec();
        let _session = driver
            .start(second.clone(), "hi".to_owned())
            .await
            .expect("the script survives the refused starts");
        assert_eq!(handle.get(), Some(second));
    }

    /// MOD-125 M3 (D9): the adapter queues start failures for the next driver it builds, which
    /// drains them; a later build starts clean.
    #[tokio::test]
    async fn the_adapter_hands_its_queued_failures_to_the_next_driver() {
        let adapter = FakeAdapter::new();
        adapter.fail_next_starts([DriverError::Closed]);
        adapter.load(Script::one_turn(Vec::new()));
        let driver = adapter
            .build(&row(), None, FakeDriver::full_caps())
            .expect("a loaded script builds");
        let refused = driver.start(spec(), "hi".to_owned()).await;
        assert_eq!(refused.err(), Some(DriverError::Closed));
        let _session = driver
            .start(spec(), "hi".to_owned())
            .await
            .expect("the same driver plays its script on the next start");

        adapter.load(Script::one_turn(Vec::new()));
        let driver = adapter
            .build(&row(), None, FakeDriver::full_caps())
            .expect("a loaded script builds");
        let _session = driver
            .start(spec(), "hi".to_owned())
            .await
            .expect("the queue was drained into the first driver");
    }
}
