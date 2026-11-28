//! MOD-42 T2: `drive`, the permission relay and the run's control (plan D6, D8, I-5, I-7, I-8;
//! blueprint B-2, B-11, B-14, B-15, B-16).
//!
//! Every case drives a [`FakeSession`] through `drive` into a `MemStore::demo()` whose run was
//! created and claimed with an owner, as the store conformance's `leased_step` does. The "second
//! client" is a future joined with `drive` on the same task: it polls `relay_view(item)` on the
//! same store until a row appears and then answers, cancels or supersedes it, which is all a
//! Runs pane on another box can do (I-1: it writes no `session_event`). Waits run on a paused
//! clock with `Relay.poll` at 10 ms, so no case sleeps for real.
//!
//! MOD-70 T2 (plan D6, D7; blueprint §5.4) adds the follow-up loop's cases: a client queues a
//! follow-up while turn 0 is parked on a request (B-9's rendezvous), and two doubles reach the
//! edges no client can time — [`CancelAtDone`] and [`Hooked`]. Review M-4 gives [`Hooked`] a
//! failure switch per follow-up method and adds [`FailingSend`], for the loop's failure and retry
//! paths.

#![cfg(feature = "test-support")]

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent, epoch};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverFuture, PermissionAnswer, PermissionDefault,
    PermissionPolicy, PermissionRequestId, SessionSpec, ToolExposure,
};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DoneEvent, DriverEnvelope, DriverEvent, PermissionOption, PermissionOptionKind,
    PermissionRequestEvent, StopReason, ToolCallEvent, ToolKind, ToolResultEvent, ToolResultStatus,
    UsageEvent,
};
use htui_agent::fake::FakeDriver;
use htui_agent::permission::{PolicyStage, evaluate};
use htui_agent::persona::narrow;
use htui_agent::record::{
    CapBasis, Control, NoRelay, RELAY_GRACE, Recorder, Relay, RunCap, Signal, control_channel,
    drive, pump,
};
use htui_core::fixtures::ids;
use htui_core::model::persona::SnapshotPersona;
use htui_core::model::{
    AnswerOutcome, Claim, EventKind, FOLLOW_UP_SESSION_CANCELLED, FOLLOW_UP_SESSION_ENDED,
    FollowUpRefusal, FollowUpRequest, FollowUpSettle, FollowUpText, GraphSnapshot, Isolation,
    NewFollowUp, NewRun, NewRunStep, OpenPermission, PermissionChoice, PermissionId,
    PermissionStatus, QueuedFollowUp, RelayOptionKind, RelaySessionId, RunCommandId,
    RunCommandStatus, RunId, RunMode, SessionEvent, SettleOutcome, SnapshotGraph, SnapshotSettings,
    StepId, StepPermission, StepRole, StepStatus, executor_scrub_refusal,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    MemStore, ReadStore, Result as StoreResult, StepFence, StoreError, WriteStore,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The secret every case's scrubber masks.
const SECRET: &str = "fake-secret-9f8e7d";

/// A credential no secret list can mask: the scrubber refuses it (`Unmasked`, fail-closed).
const RESIDUE: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwx";

/// `Relay.poll` in every case (B-18: a field so these cases can shorten it).
const POLL: Duration = Duration::from_millis(10);

/// How long a case lets `drive`, or a client, run on the paused clock before it calls it stuck.
const LIMIT: Duration = Duration::from_secs(60);

/// The gated call, its request and the two options it offers.
const CALL: &str = "call-1";
const REQUEST: &str = "perm-1";
const ALLOW: &str = "allow-once";
const REJECT: &str = "reject-once";

/// The instant every `htui`-authored row is stamped with.
fn at() -> DateTime<Utc> {
    epoch()
}

fn scrubber() -> MinimalScrubber {
    MinimalScrubber::new([SECRET.to_owned()])
}

/// The smallest snapshot `create_run` accepts (the store conformance's `run_snapshot`).
fn snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:relay".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: htui_core::model::RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        source: None,
        edges: Vec::new(),
        integrate: BTreeMap::new(),
        toolbox: None,
    }
}

/// A run of `HTUI_ANA_2` claimed by `owner` for five minutes, with one step.
#[derive(Debug)]
struct Leased {
    store: MemStore,
    run: RunId,
    step: StepId,
    owner: Uuid,
}

/// [`Leased`] at the ids given, so two stores can hold the same run and step.
async fn leased_at(run: RunId, step: StepId) -> Leased {
    let store = MemStore::demo();
    let owner = Uuid::new_v4();
    store
        .create_run(NewRun {
            workspace_id: None,
            id: run,
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot(),
            repo_scope: Vec::new(),
            queued_at: at(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the run is created");
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at(), TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the executor claims the run"
    );
    store
        .create_step(NewRunStep {
            id: step,
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step is created");
    Leased {
        store,
        run,
        step,
        owner,
    }
}

async fn leased() -> Leased {
    leased_at(RunId::new(), StepId::new()).await
}

/// The relay every case drives with: the fixture's run and step, a fresh session, `policy`.
fn relay<'a>(fx: &'a Leased, policy: &'a PermissionPolicy) -> Relay<'a, MemStore> {
    relay_over(&fx.store, fx, policy)
}

/// [`relay`] over another relay store.
fn relay_over<'a, R: htui_core::store::RelayStore>(
    store: &'a R,
    fx: &Leased,
    policy: &'a PermissionPolicy,
) -> Relay<'a, R> {
    Relay {
        store,
        owner: fx.owner,
        run: fx.run,
        step: fx.step,
        session: RelaySessionId::new(),
        policy,
        poll: POLL,
        grace: RELAY_GRACE,
        now: &at,
        follow_ups: false,
    }
}

/// The step's recorder, writing under the executor's lease (MOD-40 D1), as `drive_once`'s does.
fn fenced_recorder<'a>(fx: &'a Leased, scrubber: &'a MinimalScrubber) -> Recorder<'a, MemStore> {
    Recorder::new(&fx.store, scrubber, fx.step, false, None).with_fence(StepFence::Lease(fx.owner))
}

fn spec(step: StepId) -> SessionSpec {
    SessionSpec {
        agent_id: ids::AGENT_CLAUDE,
        step_id: step,
        cwd: PathBuf::from("."),
        extra_dirs: Vec::new(),
        env: BTreeMap::new(),
        model: None,
        tools: ToolExposure::default(),
        mcp: Vec::new(),
        permission: PermissionPolicy::default(),
        retain_raw: false,
        resume: None,
        budget_micros: None,
        prompt: None,
        place: None,
    }
}

/// The gated call: an `execute` whose title carries `secret`.
fn call(title: &str) -> ScriptEvent {
    call_of(title, ToolKind::Execute)
}

/// [`call`] of another kind (MOD-26: a persona denies by kind).
fn call_of(title: &str, kind: ToolKind) -> ScriptEvent {
    ScriptEvent::Emit(call_event_of(title, kind))
}

/// [`call`]'s event.
fn call_event(title: &str) -> DriverEvent {
    call_event_of(title, ToolKind::Execute)
}

/// [`call_of`]'s event.
fn call_event_of(title: &str, kind: ToolKind) -> DriverEvent {
    DriverEvent::ToolCall(ToolCallEvent {
        tool_call_id: CALL.to_owned(),
        title: title.to_owned(),
        tool_kind: kind,
        input: json!({ "command": "cargo test" }),
        locations: Vec::new(),
    })
}

/// The `reviewer` seed persona as a run freezes it (MOD-26 D7, D9): it denies `edit`.
fn reviewer() -> SnapshotPersona {
    let row = htui_core::model::persona::seed_rows(at())
        .into_iter()
        .find(|row| row.name == "reviewer")
        .expect("the reviewer seed");
    SnapshotPersona::freeze(&row).expect("a seed freezes")
}

/// The request for [`CALL`], with an allow and a reject option labelled `allow_label`/"Reject".
fn park(allow_label: &str) -> ScriptEvent {
    ScriptEvent::ParkPermission(permission_request(REQUEST, allow_label))
}

/// [`park`]'s request under `request_id`.
fn permission_request(request_id: &str, allow_label: &str) -> PermissionRequestEvent {
    PermissionRequestEvent {
        request_id: PermissionRequestId::new(request_id),
        tool_call_id: Some(CALL.to_owned()),
        options: vec![
            PermissionOption {
                id: ALLOW.to_owned(),
                label: allow_label.to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: REJECT.to_owned(),
                label: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    }
}

fn finished() -> Vec<ScriptEvent> {
    vec![
        ScriptEvent::Emit(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: CALL.to_owned(),
            status: ToolResultStatus::Completed,
            output: None,
            locations: Vec::new(),
            terminal_reason: None,
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]
}

/// A turn that asks for [`CALL`] and finishes once it is answered.
fn answered_script() -> Script {
    let mut events = vec![call(&format!("run the suite with {SECRET}")), park("Allow")];
    events.extend(finished());
    Script::one_turn(events)
}

/// A turn that asks for [`CALL`] and ends only by `cancel`.
fn cancelled_script() -> Script {
    Script::one_turn(vec![
        call("run the suite"),
        park("Allow"),
        ScriptEvent::ExpectCancel,
    ])
}

async fn fake(script: Script, step: StepId) -> Box<dyn AgentSession> {
    FakeDriver::scripted(script)
        .start(spec(step), "summarise the backlog".to_owned())
        .await
        .expect("the fake starts")
}

// ---------------------------------------------------------------------------------------------
// A recording wrapper over the session
// ---------------------------------------------------------------------------------------------

/// What [`Watched`] saw: every `cancel` grace and every answer it was sent.
#[derive(Debug, Default)]
struct Seen {
    cancels: Mutex<Vec<Duration>>,
    answers: Mutex<Vec<(PermissionRequestId, PermissionAnswer)>>,
}

impl Seen {
    fn cancels(&self) -> Vec<Duration> {
        self.cancels.lock().expect("not poisoned").clone()
    }

    fn answers(&self) -> Vec<(PermissionRequestId, PermissionAnswer)> {
        self.answers.lock().expect("not poisoned").clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Forward everything to the fake.
    Forward,
    /// Forward, except that every `answer_permission` answers `Closed`.
    FailAnswers,
    /// No fake: `next_event` pends until `cancel`, then a `done { cancelled }` and the end.
    Stall,
    /// No fake: `next_event` pends for ever, `cancel` or not (a turn that never ends).
    Hang,
    /// No fake: `next_event` pends until `cancel`, then a `done { cancelled }`, then pends for
    /// ever: ACP's stream outlives the turn.
    Linger,
}

#[derive(Debug)]
struct Watched {
    inner: Option<Box<dyn AgentSession>>,
    mode: Mode,
    seen: Arc<Seen>,
    cancelled: bool,
    closing: Option<DriverEnvelope>,
}

fn watched(inner: Option<Box<dyn AgentSession>>, mode: Mode) -> (Watched, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let session = Watched {
        inner,
        mode,
        seen: Arc::clone(&seen),
        cancelled: false,
        closing: None,
    };
    (session, seen)
}

impl AgentSession for Watched {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.as_ref().and_then(|inner| inner.session_ref())
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if let Some(inner) = &mut self.inner {
                return inner.next_event().await;
            }
            if self.cancelled {
                match (self.mode, self.closing.take()) {
                    (Mode::Stall, closing) => return Ok(closing),
                    (Mode::Linger, Some(closing)) => return Ok(Some(closing)),
                    _ => {}
                }
            }
            std::future::pending::<Result<Option<DriverEnvelope>, DriverError>>().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            match &mut self.inner {
                Some(inner) => inner.send_follow_up(text).await,
                None => Err(DriverError::Closed),
            }
        })
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            self.seen
                .answers
                .lock()
                .expect("not poisoned")
                .push((request_id.clone(), answer.clone()));
            match (&mut self.inner, self.mode) {
                (Some(inner), Mode::Forward) => inner.answer_permission(request_id, answer).await,
                _ => Err(DriverError::Closed),
            }
        })
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            self.seen.cancels.lock().expect("not poisoned").push(grace);
            if let Some(inner) = &mut self.inner {
                return inner.cancel(grace).await;
            }
            if !self.cancelled {
                self.cancelled = true;
                self.closing = Some(DriverEnvelope {
                    event: DriverEvent::Done(DoneEvent {
                        stop_reason: StopReason::Cancelled,
                    }),
                    raw: None,
                    at: at(),
                });
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------------------------
// A relay store whose reads fail
// ---------------------------------------------------------------------------------------------

/// `MemStore`'s relay surface, except that `permission` fails: for ever ([`FailingReads::always`],
/// `Unreachable`), or its first `n` reads ([`FailingReads::times`], `Backend` and `Unreachable`
/// alternating), the transient errors a lease heartbeat also survives (D123).
#[derive(Debug)]
struct FailingReads {
    store: MemStore,
    /// Failures left; `usize::MAX` is "for ever".
    left: AtomicUsize,
}

impl FailingReads {
    fn always(store: MemStore) -> Self {
        Self {
            store,
            left: AtomicUsize::new(usize::MAX),
        }
    }

    fn times(store: MemStore, n: usize) -> Self {
        Self {
            store,
            left: AtomicUsize::new(n),
        }
    }
}

impl htui_core::store::RelayStore for FailingReads {
    async fn open_permission(&self, open: OpenPermission) -> StoreResult<PermissionId> {
        WriteStore::open_permission(&self.store, open).await
    }

    async fn permission(&self, id: PermissionId) -> StoreResult<Option<StepPermission>> {
        let left = self.left.load(Ordering::SeqCst);
        if left == 0 {
            return htui_core::store::RelayStore::permission(&self.store, id).await;
        }
        if left != usize::MAX {
            self.left.store(left - 1, Ordering::SeqCst);
        }
        if left.is_multiple_of(2) {
            Err(StoreError::Backend("deadlock detected".to_owned()))
        } else {
            Err(StoreError::Unreachable(
                "the relay read is switched off".to_owned(),
            ))
        }
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> StoreResult<Option<PermissionChoice>> {
        WriteStore::apply_permission(&self.store, id, owner).await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> StoreResult<u64> {
        WriteStore::settle_permissions(&self.store, session, to).await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> StoreResult<bool> {
        WriteStore::open_follow_ups(&self.store, run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> StoreResult<Option<QueuedFollowUp>> {
        WriteStore::next_follow_up(&self.store, step, session).await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> StoreResult<SettleOutcome> {
        WriteStore::settle_follow_up(&self.store, id, owner, to).await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> StoreResult<u64> {
        WriteStore::close_follow_ups(&self.store, step, session, reason).await
    }

    async fn close_dropped_follow_ups(
        &self,
        run: RunId,
        owner: Uuid,
        reason: &str,
    ) -> StoreResult<u64> {
        WriteStore::close_dropped_follow_ups(&self.store, run, owner, reason).await
    }
}

/// `MemStore`'s relay surface, except that `settle_permissions` answers `Unreachable`.
#[derive(Debug)]
struct FailingSettles(MemStore);

impl htui_core::store::RelayStore for FailingSettles {
    async fn open_permission(&self, open: OpenPermission) -> StoreResult<PermissionId> {
        WriteStore::open_permission(&self.0, open).await
    }

    async fn permission(&self, id: PermissionId) -> StoreResult<Option<StepPermission>> {
        htui_core::store::RelayStore::permission(&self.0, id).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> StoreResult<Option<PermissionChoice>> {
        WriteStore::apply_permission(&self.0, id, owner).await
    }

    async fn settle_permissions(
        &self,
        _session: RelaySessionId,
        _to: PermissionStatus,
    ) -> StoreResult<u64> {
        Err(StoreError::Unreachable(
            "the settle is switched off".to_owned(),
        ))
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> StoreResult<bool> {
        WriteStore::open_follow_ups(&self.0, run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> StoreResult<Option<QueuedFollowUp>> {
        WriteStore::next_follow_up(&self.0, step, session).await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> StoreResult<SettleOutcome> {
        WriteStore::settle_follow_up(&self.0, id, owner, to).await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> StoreResult<u64> {
        WriteStore::close_follow_ups(&self.0, step, session, reason).await
    }

    async fn close_dropped_follow_ups(
        &self,
        run: RunId,
        owner: Uuid,
        reason: &str,
    ) -> StoreResult<u64> {
        WriteStore::close_dropped_follow_ups(&self.0, run, owner, reason).await
    }
}

/// `MemStore`'s recorder surface, except that every `append_events` answers `Unreachable` while
/// `down` is set. The recorder keeps the refused rows owed (MOD-40 D3), so a later flush lands
/// them.
#[derive(Debug)]
struct FlakyAppends<'a> {
    store: &'a MemStore,
    down: Arc<AtomicBool>,
}

impl htui_core::store::RecorderStore for FlakyAppends<'_> {
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> StoreResult<usize> {
        if self.down.load(Ordering::SeqCst) {
            return Err(StoreError::Unreachable(
                "the log is switched off".to_owned(),
            ));
        }
        htui_core::store::RecorderStore::append_events(self.store, fence, events).await
    }

    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        htui_core::store::RecorderStore::set_step_usage(
            self.store,
            fence,
            step,
            usage,
            prompt_digest,
        )
        .await
    }

    async fn set_agent_box_quota(
        &self,
        agent_id: htui_core::model::AgentId,
        box_id: htui_core::model::BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        htui_core::store::RecorderStore::set_agent_box_quota(
            self.store, agent_id, box_id, quota, quota_at,
        )
        .await
    }
}

// ---------------------------------------------------------------------------------------------
// The client and the readers
// ---------------------------------------------------------------------------------------------

/// `drive` within [`LIMIT`] of the paused clock.
async fn within<T>(drive: impl Future<Output = T>) -> T {
    tokio::time::timeout(LIMIT, drive)
        .await
        .expect("drive ended within the limit")
}

/// The client's view: the first row `relay_view` lists for the run's item, polled until one
/// appears; `None` when none appeared within half the [`LIMIT`].
async fn parked_row(store: &MemStore) -> Option<StepPermission> {
    let poll = async {
        loop {
            let view = store
                .relay_view(ids::HTUI_ANA_2)
                .await
                .expect("the relay view reads");
            if let Some(row) = view.permissions.into_iter().next() {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LIMIT / 2, poll).await.ok()
}

/// The client answers `option` as the demo user from the demo box.
async fn answer(store: &MemStore, row: &StepPermission, option: &str) {
    assert_eq!(
        store
            .answer_permission(row.id, option, ids::USER, ids::BOX)
            .await
            .expect("the answer is accepted"),
        AnswerOutcome::Answered,
        "the client's answer wins"
    );
}

async fn log(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
}

/// The `permission_answer` payloads of a log, in `seq` order.
fn answers_in(log: &[SessionEvent]) -> Vec<Value> {
    log.iter()
        .filter(|row| row.kind == EventKind::PermissionAnswer)
        .map(|row| row.payload.clone())
        .collect()
}

fn position(log: &[SessionEvent], kind: EventKind) -> Option<usize> {
    log.iter().position(|row| row.kind == kind)
}

fn the_one_row(store: &MemStore) -> StepPermission {
    let rows = store.relay_rows();
    assert_eq!(rows.len(), 1, "exactly one relay row: {rows:?}");
    rows.into_iter().next().expect("one row")
}

// ---------------------------------------------------------------------------------------------
// MOD-70 T2: follow-ups for engine steps (plan D6, D7; blueprint B-9 to B-12, B-15)
// ---------------------------------------------------------------------------------------------

/// The text every happy path queues: the executor masks [`SECRET`] when it records it (R-HIS-1).
fn follow_up_text() -> String {
    format!("also run {SECRET} checks")
}

/// The request a follow-up turn parks on, so a client can act while that turn is live (B-9).
const SECOND: &str = "perm-again";

/// Moves the fixture's step `pending → running`, which [`leased_at`] leaves `pending`: only a
/// running step takes a follow-up (D3).
async fn running(fx: &Leased) {
    assert!(
        fx.store
            .transition_step(fx.step, StepStatus::Pending, StepStatus::Running, at())
            .await
            .expect("the step moves"),
        "the step is running"
    );
}

/// [`relay`] with a follow-up window (D6).
fn relay_with_follow_ups<'a>(fx: &'a Leased, policy: &'a PermissionPolicy) -> Relay<'a, MemStore> {
    Relay {
        follow_ups: true,
        ..relay(fx, policy)
    }
}

/// The client queues `text` for `step` as the demo user from the demo box (D3).
async fn enqueue(store: &MemStore, step: StepId, text: &str) -> FollowUpRequest {
    store
        .request_follow_up(NewFollowUp {
            id: RunCommandId::new(),
            run_step_id: step,
            text: FollowUpText::new(text.to_owned()).expect("the client accepts the text"),
            issued_by: ids::USER,
            issued_box: ids::BOX,
        })
        .await
        .expect("the enqueue is answered")
}

/// [`enqueue`], which must be queued; the row's id.
async fn queued(store: &MemStore, step: StepId, text: &str) -> RunCommandId {
    match enqueue(store, step, text).await {
        FollowUpRequest::Queued(id) => id,
        refused @ FollowUpRequest::Refused(_) => {
            panic!("the follow-up was not queued: {refused:?}")
        }
    }
}

/// [`answered_script`]'s turn: a call parked on [`REQUEST`], finished once answered.
fn parked_turn() -> Vec<ScriptEvent> {
    let mut events = vec![call(&format!("run the suite with {SECRET}")), park("Allow")];
    events.extend(finished());
    events
}

/// A turn that parks on `request_id` and finishes once answered.
fn parked_again(request_id: &str) -> Vec<ScriptEvent> {
    let mut events = vec![
        call("run the suite again"),
        ScriptEvent::ParkPermission(permission_request(request_id, "Allow")),
    ];
    events.extend(finished());
    events
}

/// A turn that ends at once.
fn ends() -> Vec<ScriptEvent> {
    vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))]
}

/// Turn 0 parks (the client's rendezvous, B-9); `turn1` is what a follow-up would start.
fn two_turns(turn1: Vec<ScriptEvent>) -> Script {
    Script::turns(vec![parked_turn(), turn1])
}

/// One turn that asks nothing: a call, its result and the `done`.
fn plain_script() -> Script {
    let mut events = vec![call("run the suite")];
    events.extend(finished());
    Script::one_turn(events)
}

/// The `follow_up` rows of a log as `(turn, payload)`, in `seq` order.
fn follow_ups_in(log: &[SessionEvent]) -> Vec<(i32, Value)> {
    log.iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .map(|row| (row.turn, row.payload.clone()))
        .collect()
}

/// How many `done` rows a log holds: one per turn.
fn dones_in(log: &[SessionEvent]) -> usize {
    log.iter().filter(|row| row.kind == EventKind::Done).count()
}

/// Follow-up `id`'s status, resolution and whether its text is still stored (B-1).
fn the_follow_up(store: &MemStore, id: RunCommandId) -> (RunCommandStatus, Option<String>, bool) {
    store
        .follow_up_rows()
        .into_iter()
        .find(|(row, _)| row.id == id)
        .map(|(row, text)| (row.status, row.resolution, text))
        .expect("the follow-up row exists")
}

/// Every follow-up row's status, resolution and stored-text flag, in id order.
fn follow_ups(store: &MemStore) -> Vec<(RunCommandStatus, Option<String>, bool)> {
    store
        .follow_up_rows()
        .into_iter()
        .map(|(row, text)| (row.status, row.resolution, text))
        .collect()
}

/// The client's view of the pending request `request_id`, polled as [`parked_row`] polls.
async fn parked_row_for(store: &MemStore, request_id: &str) -> Option<StepPermission> {
    let poll = async {
        loop {
            let view = store
                .relay_view(ids::HTUI_ANA_2)
                .await
                .expect("the relay view reads");
            if let Some(row) = view
                .permissions
                .into_iter()
                .find(|row| row.request_id == request_id)
            {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LIMIT / 2, poll).await.ok()
}

/// Takes the run's lease away from the executor: a zero-TTL refresh, then a stranger's take.
async fn steal_lease(store: &MemStore, run: RunId, owner: Uuid) {
    assert!(
        store
            .refresh_lease(run, owner, TimeDelta::zero())
            .await
            .expect("the refresh is answered"),
        "the executor's lease expires now"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, Uuid::new_v4(), TimeDelta::minutes(5))
            .await
            .expect("the take is answered"),
        "a stranger takes the lapsed lease"
    );
}

/// A session that signals a cancel on `sender` as it hands out each `done`: the cancel lands
/// between the turn's end and `drive`'s look for a follow-up (D6 step 3).
#[derive(Debug)]
struct CancelAtDone {
    inner: Box<dyn AgentSession>,
    sender: watch::Sender<Signal>,
    grace: Duration,
}

impl AgentSession for CancelAtDone {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            let next = self.inner.next_event().await;
            if let Ok(Some(envelope)) = &next
                && matches!(envelope.event, DriverEvent::Done(_))
            {
                self.sender
                    .send_replace(Signal::Cancel { grace: self.grace });
            }
            next
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        self.inner.cancel(grace)
    }
}

/// What [`FailingSend`]'s `send_follow_up` answers.
const SEND_FAILED: &str = "the follow-up's send is switched off";

/// A session whose `send_follow_up` fails ([`SEND_FAILED`]) and which forwards everything else:
/// a follow-up claimed and recorded but never delivered (review M-4).
#[derive(Debug)]
struct FailingSend {
    inner: Box<dyn AgentSession>,
}

impl AgentSession for FailingSend {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        self.inner.next_event()
    }

    fn send_follow_up<'a>(&'a mut self, _text: String) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Transport(SEND_FAILED.to_owned())) })
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        self.inner.cancel(grace)
    }
}

/// [`Hooked`]'s counters, one per follow-up method.
const OPEN: usize = 0;

const NEXT: usize = 1;

const SETTLE: usize = 2;

const CLOSE: usize = 3;

const DROPPED: usize = 4;

/// What a [`Hooked`] runs inside its first `next_follow_up`, against its store.
type Hook = Box<dyn FnOnce(MemStore) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// Where a [`Hook`] runs relative to the read it rides on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// The hook, then the read: the caller sees what the hook wrote.
    BeforeRead,
    /// The read, then the hook, then the read's answer: the caller misses what the hook wrote.
    AfterRead,
}

/// `record/relay.rs`'s private `TRANSIENT_READS`: how many reads of the step's follow-up, and how
/// many closes of an open window, `drive` attempts before it gives up (B-10, B-11).
const TRANSIENT_READS: usize = 30;

/// A [`Hooked`] failure switch that never runs out.
const ALWAYS: usize = usize::MAX;

/// `MemStore`'s relay surface, counting the five follow-up methods, running `on_next` once inside
/// the first `next_follow_up` (a [`When::BeforeRead`] hook runs even when that read then fails),
/// and failing each follow-up method `Unreachable` its switch's number of times first
/// ([`Hooked::failing`]; [`ALWAYS`] for ever). `claimed`, when set, goes `true` once a
/// `settle_follow_up` answers `Settled`: a recorder store watching it fails after a claim
/// (B-9, review M-4).
struct Hooked {
    store: MemStore,
    calls: [AtomicUsize; 5],
    on_next: Mutex<Option<(When, Hook)>>,
    /// Failures left per method; [`ALWAYS`] is for ever.
    fails: [AtomicUsize; 5],
    claimed: Option<Arc<AtomicBool>>,
}

impl std::fmt::Debug for Hooked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hooked")
            .field("calls", &self.calls)
            .field("fails", &self.fails)
            .finish_non_exhaustive()
    }
}

impl Hooked {
    fn new(store: MemStore) -> Self {
        Self {
            store,
            calls: Default::default(),
            on_next: Mutex::new(None),
            fails: Default::default(),
            claimed: None,
        }
    }

    /// `method` answers `Unreachable` its next `times` calls ([`ALWAYS`]: every call).
    fn failing(self, method: usize, times: usize) -> Self {
        self.fails[method].store(times, Ordering::SeqCst);
        self
    }

    /// `claimed` goes `true` at the first `Settled` claim.
    fn tripping(self, claimed: Arc<AtomicBool>) -> Self {
        Self {
            claimed: Some(claimed),
            ..self
        }
    }

    /// The switch of `method`: an `Unreachable` while failures are left (one spent), else `None`.
    fn fail(&self, method: usize) -> Option<StoreError> {
        let left = self.fails[method].load(Ordering::SeqCst);
        if left == 0 {
            return None;
        }
        if left != ALWAYS {
            self.fails[method].store(left - 1, Ordering::SeqCst);
        }
        Some(StoreError::Unreachable(format!(
            "follow-up method {method} is switched off"
        )))
    }

    fn with_hook(store: MemStore, when: When, hook: Hook) -> Self {
        Self {
            on_next: Mutex::new(Some((when, hook))),
            ..Self::new(store)
        }
    }

    fn count(&self, method: usize) {
        self.calls[method].fetch_add(1, Ordering::SeqCst);
    }

    /// `[open, next, settle, close, close_dropped]`.
    fn counts(&self) -> [usize; 5] {
        std::array::from_fn(|method| self.calls[method].load(Ordering::SeqCst))
    }
}

impl htui_core::store::RelayStore for Hooked {
    async fn open_permission(&self, open: OpenPermission) -> StoreResult<PermissionId> {
        WriteStore::open_permission(&self.store, open).await
    }

    async fn permission(&self, id: PermissionId) -> StoreResult<Option<StepPermission>> {
        htui_core::store::RelayStore::permission(&self.store, id).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> StoreResult<Option<PermissionChoice>> {
        WriteStore::apply_permission(&self.store, id, owner).await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> StoreResult<u64> {
        WriteStore::settle_permissions(&self.store, session, to).await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> StoreResult<bool> {
        self.count(OPEN);
        if let Some(err) = self.fail(OPEN) {
            return Err(err);
        }
        WriteStore::open_follow_ups(&self.store, run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> StoreResult<Option<QueuedFollowUp>> {
        self.count(NEXT);
        let hook = self.on_next.lock().expect("not poisoned").take();
        let hook = match hook {
            Some((When::BeforeRead, hook)) => {
                hook(self.store.clone()).await;
                None
            }
            other => other,
        };
        if let Some(err) = self.fail(NEXT) {
            // An `AfterRead` hook rides the first read that is answered.
            *self.on_next.lock().expect("not poisoned") = hook;
            return Err(err);
        }
        match hook {
            Some((_, hook)) => {
                let read = WriteStore::next_follow_up(&self.store, step, session).await;
                hook(self.store.clone()).await;
                read
            }
            None => WriteStore::next_follow_up(&self.store, step, session).await,
        }
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> StoreResult<SettleOutcome> {
        self.count(SETTLE);
        if let Some(err) = self.fail(SETTLE) {
            return Err(err);
        }
        let settled = WriteStore::settle_follow_up(&self.store, id, owner, to).await;
        if let (Ok(SettleOutcome::Settled), Some(claimed)) = (&settled, &self.claimed) {
            claimed.store(true, Ordering::SeqCst);
        }
        settled
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> StoreResult<u64> {
        self.count(CLOSE);
        if let Some(err) = self.fail(CLOSE) {
            return Err(err);
        }
        WriteStore::close_follow_ups(&self.store, step, session, reason).await
    }

    async fn close_dropped_follow_ups(
        &self,
        run: RunId,
        owner: Uuid,
        reason: &str,
    ) -> StoreResult<u64> {
        self.count(DROPPED);
        if let Some(err) = self.fail(DROPPED) {
            return Err(err);
        }
        WriteStore::close_dropped_follow_ups(&self.store, run, owner, reason).await
    }
}

// ---------------------------------------------------------------------------------------------
// ACP's shape: requests queued behind the parked one
// ---------------------------------------------------------------------------------------------

/// The request queued behind [`REQUEST`].
const QUEUED: &str = "perm-2";

/// ACP's shape (`acp/mod.rs`): the transport parks every request it emits, before `drive` pulls
/// it, so its cancel answers a request still queued in the channel `cancelled` on the wire with
/// the rest; the handle's `cancel` keeps the queued events and the turn then ends with `done
/// { cancelled }`. `next_event` hands `queue` out in order and pends once it is empty.
#[derive(Debug)]
struct Queued {
    queue: VecDeque<DriverEvent>,
    cancelled: bool,
}

impl Queued {
    fn new(events: impl IntoIterator<Item = DriverEvent>) -> Self {
        Self {
            queue: events.into_iter().collect(),
            cancelled: false,
        }
    }
}

impl AgentSession for Queued {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        None
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            match self.queue.pop_front() {
                Some(event) => Ok(Some(DriverEnvelope {
                    event,
                    raw: None,
                    at: at(),
                })),
                None => std::future::pending().await,
            }
        })
    }

    fn send_follow_up<'a>(&'a mut self, _text: String) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn answer_permission<'a>(
        &'a mut self,
        _request_id: PermissionRequestId,
        _answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn cancel<'a>(&'a mut self, _grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            if !self.cancelled {
                self.cancelled = true;
                self.queue.push_back(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::Cancelled,
                }));
            }
            Ok(())
        })
    }
}

mod cancel;
mod cli_prompt;
mod follow_up;
mod parked;
mod policy;
mod queued;
mod window;
