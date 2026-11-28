//! MOD-136 M3 T3: the coordinator turn driver, the opening plan, the late run starter and the
//! pure helpers, over `MemStore::demo()`, `FakeDriver` scripts and `FakeToolHost`.
#![cfg(test)]

use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{DriverCaps, PermissionPolicy, PermissionRequestId};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DoneEvent, DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent,
    StopReason, TextChunk, ToolCallEvent, ToolKind,
};
use htui_agent::fake::FakeDriver;
use htui_agent::record::Control;
use htui_core::fixtures::ids;
use htui_core::model::{
    AgentSummary, CoordinatorOwner, CoordinatorRunSpec, EventKind, FollowUpRefusal,
    FollowUpRequest, FollowUpText, ItemId, NewFollowUp, PermissionStatus, ReachProject, ReadReach,
    RunCommandId, RunId, RunStatus, Scope, SessionEvent, StepId, StepStatus, TurnLease, TurnStart,
    WaitingSubject, WorkspaceId,
};
use htui_core::prompt::coordinator::CoordinatorAsk;
use htui_core::prompt::render::HostnameLine;
use htui_core::scrub::MinimalScrubber;
use htui_core::store::mem::MemFault;
use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};
use uuid::Uuid;

use super::{
    TurnHost, TurnOpening, TurnOutcome, coordinator_dir, coordinator_exposure, drive_turn,
    plan_opening,
};
use crate::fake::FakeToolHost;
use crate::tools::{LateStarter, RunStarter, STARTER_NOT_READY, StartFuture};

/// The secret the turn's scrubber masks.
const SECRET: &str = "coordinator-secret-4f2a9c";
/// A credential no secret list can mask: the scrubber refuses it whole.
const RESIDUE: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwx";

fn owner() -> CoordinatorOwner {
    CoordinatorOwner::Project(ids::PROJECT_HTUI)
}

/// A turn minted under its host's lease.
struct Minted {
    spec: CoordinatorRunSpec,
    lease: TurnLease,
}

async fn mint(store: &MemStore) -> Minted {
    let spec = CoordinatorRunSpec::mint(
        owner(),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    let lease = TurnLease {
        owner: Uuid::now_v7(),
        box_id: ids::BOX,
        ttl: TimeDelta::seconds(120),
    };
    assert_eq!(
        store
            .start_coordinator_turn(&spec, lease, None)
            .await
            .expect("the turn starts"),
        TurnStart::Started
    );
    Minted { spec, lease }
}

async fn claude(store: &MemStore) -> AgentSummary {
    store
        .agents()
        .await
        .expect("the agents read")
        .into_iter()
        .find(|row| row.agent.id == ids::AGENT_CLAUDE)
        .expect("the demo has claude")
}

fn reach() -> ReadReach {
    ReadReach::assemble(
        ReachProject {
            id: ids::PROJECT_HTUI,
            slug: "htui".to_owned(),
        },
        Vec::<WorkspaceId>::new(),
        Vec::new(),
    )
}

fn scrubber() -> MinimalScrubber {
    MinimalScrubber::new([SECRET.to_owned()])
}

fn driver(script: Script) -> FakeDriver {
    FakeDriver::new("fake", FakeDriver::full_caps(), script)
}

fn text(body: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: body.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn done() -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

fn park(request: &str, call: &str) -> ScriptEvent {
    ScriptEvent::ParkPermission(PermissionRequestEvent {
        request_id: PermissionRequestId::new(request),
        tool_call_id: Some(call.to_owned()),
        options: vec![
            PermissionOption {
                id: "allow-once".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: "reject-once".to_owned(),
                label: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    })
}

fn host<'a>(
    store: &'a MemStore,
    tools: Option<&'a FakeToolHost>,
    agent: &'a AgentSummary,
    scrubber: &'a MinimalScrubber,
    turn: &Minted,
    cwd: &std::path::Path,
    driver: FakeDriver,
) -> TurnHost<'a, MemStore> {
    TurnHost {
        store,
        tools: tools.map(|tools| tools as &dyn crate::tools::ToolHost),
        driver: Box::new(driver),
        agent,
        policy: PermissionPolicy::default(),
        box_id: ids::BOX,
        user: ids::USER,
        lease: turn.lease,
        heartbeat: Duration::from_secs(1),
        cwd: cwd.to_path_buf(),
        scrubber,
        run_cap: None,
        hostname: HostnameLine::Omitted,
        ui: None,
        control: Control::never(),
    }
}

async fn events(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("the events read")
        .unwrap_or_default()
}

/// Waits (in paused time) for the first pending relay row.
async fn pending(store: &MemStore) -> htui_core::model::StepPermission {
    for _ in 0..600 {
        if let Some(row) = store
            .relay_rows()
            .into_iter()
            .find(|row| row.status == PermissionStatus::Pending)
        {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no request was relayed");
}

async fn request_follow_up(store: &MemStore, step: StepId, body: &str) -> FollowUpRequest {
    store
        .request_follow_up(NewFollowUp {
            id: RunCommandId::new(),
            run_step_id: step,
            text: FollowUpText::new(body.to_owned()).expect("the text is accepted"),
            issued_by: ids::USER,
            issued_box: ids::BOX,
        })
        .await
        .expect("the follow-up is answered")
}

/// Drives a first turn to its end (text `said`, done) and answers its step.
async fn first_turn(store: &MemStore, said: &str) -> (Minted, StepId) {
    let agent = claude(store).await;
    let scrub = scrubber();
    let turn = mint(store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let outcome = drive_turn(
        host(
            store,
            None,
            &agent,
            &scrub,
            &turn,
            dir.path(),
            driver(Script::one_turn(vec![text(said), done()])),
        ),
        &turn.spec,
        TurnOpening::Reseed("first".to_owned()),
    )
    .await;
    assert_eq!(outcome, TurnOutcome::Done);
    let step = turn.spec.step_id;
    (turn, step)
}

#[tokio::test(start_paused = true)]
async fn a_scripted_turn_ends_done_with_its_lease_released_and_its_tools_closed() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let tools = FakeToolHost::default();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");

    let outcome = drive_turn(
        host(
            &store,
            Some(&tools),
            &agent,
            &scrub,
            &turn,
            dir.path(),
            driver(Script::one_turn(vec![text("hello"), done()])),
        ),
        &turn.spec,
        TurnOpening::Reseed("say hello".to_owned()),
    )
    .await;

    assert_eq!(outcome, TurnOutcome::Done);
    let run = store
        .run(turn.spec.run_id)
        .await
        .expect("the run reads")
        .expect("the run is stored");
    assert_eq!(run.status, RunStatus::Done);
    let steps = store.run_steps(turn.spec.run_id).await.expect("steps read");
    assert_eq!(
        steps.iter().map(|step| step.status).collect::<Vec<_>>(),
        [StepStatus::Done]
    );
    assert!(
        !store
            .refresh_lease(turn.spec.run_id, turn.lease.owner, turn.lease.ttl)
            .await
            .expect("the refresh is answered"),
        "the finish released the lease"
    );
    let opened = tools.opened();
    assert_eq!(opened.len(), 1, "the tool lease was opened once");
    assert_eq!(opened[0].coordinator, Some(owner()));
    assert_eq!(opened[0].item_id, None);
    assert_eq!(opened[0].fence, StepFence::Lease(turn.lease.owner));
    assert_eq!(tools.live(), 0, "and closed");
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_queued_mid_turn_is_answered_in_the_same_session() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let script = Script::turns(vec![
        vec![park("req-1", "call-1"), text("first"), done()],
        vec![text("answered"), done()],
    ]);
    let step = turn.spec.step_id;
    let client = async {
        let row = pending(&store).await;
        let queued = request_follow_up(&store, step, "one more thing").await;
        assert!(
            matches!(queued, FollowUpRequest::Queued(_)),
            "queued: {queued:?}"
        );
        let answered = store
            .answer_permission(row.id, "allow-once", ids::USER, ids::BOX)
            .await
            .expect("the answer is read");
        assert_eq!(answered, htui_core::model::AnswerOutcome::Answered);
    };
    let (outcome, ()) = tokio::join!(
        drive_turn(
            host(
                &store,
                None,
                &agent,
                &scrub,
                &turn,
                dir.path(),
                driver(script)
            ),
            &turn.spec,
            TurnOpening::Reseed("go".to_owned()),
        ),
        client
    );

    assert_eq!(outcome, TurnOutcome::Done);
    let rows = events(&store, step).await;
    let follow_up = rows
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("the follow-up is a row");
    assert_eq!(follow_up.payload["text"], "one more thing");
    assert!(
        rows.iter()
            .any(|row| row.kind == EventKind::AssistantText && row.payload["text"] == "answered"),
        "the same session answered it"
    );
    // The run is closed once the session has ended, which the store reads before the window.
    assert!(
        matches!(
            request_follow_up(&store, step, "too late").await,
            FollowUpRequest::Refused(FollowUpRefusal::SessionEnded | FollowUpRefusal::NotRunning)
        ),
        "the session ended"
    );
}

/// Drives a turn whose agent asks to run `item_enqueue` (never pre-approved) with `title` and an
/// input holding `input_credential`; a person answers the one request. Answers the outcome, the
/// relay row, how many waiting rows the owner's read listed while it was open, and the step.
async fn asked_to_enqueue(
    store: &MemStore,
    title: &str,
    input_credential: &str,
) -> (TurnOutcome, htui_core::model::StepPermission, usize, StepId) {
    let agent = claude(store).await;
    let scrub = scrubber();
    let tools = FakeToolHost::default().advertising(&["run_query", "item_enqueue"]);
    let turn = mint(store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let call = ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
        tool_call_id: "call-1".to_owned(),
        title: title.to_owned(),
        tool_kind: ToolKind::Other,
        input: serde_json::json!({ "item": "HTUI-1", "reason": input_credential }),
        locations: Vec::new(),
    }));
    let script = Script::one_turn(vec![call, park("req-1", "call-1"), text("ok"), done()]);
    let client = async {
        let row = pending(store).await;
        let listed = store
            .open_permissions(&Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI],
            })
            .await
            .expect("the open requests read");
        let coordinator_rows = listed
            .iter()
            .filter(|listed| listed.subject == WaitingSubject::Coordinator(owner()))
            .count();
        store
            .answer_permission(row.id, "allow-once", ids::USER, ids::BOX)
            .await
            .expect("the answer is read");
        (row, coordinator_rows)
    };
    let (outcome, (row, waiting)) = tokio::join!(
        drive_turn(
            host(
                store,
                Some(&tools),
                &agent,
                &scrub,
                &turn,
                dir.path(),
                driver(script)
            ),
            &turn.spec,
            TurnOpening::Reseed("go".to_owned()),
        ),
        client
    );
    (outcome, row, waiting, turn.spec.step_id)
}

/// No recorded event and no relay row of the store carries `secret`.
async fn assert_nowhere(store: &MemStore, step: StepId, secret: &str) {
    let recorded = serde_json::to_string(&events(store, step).await).expect("the rows serialise");
    assert!(!recorded.contains(secret), "a recorded row carries it");
    for stored in store.relay_rows() {
        assert!(
            !format!("{stored:?}").contains(secret),
            "a relay row carries it"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn item_enqueue_asks_a_person_and_a_credential_in_its_input_is_not_recorded() {
    let store = MemStore::demo();
    let (outcome, row, waiting, step) =
        asked_to_enqueue(&store, "mcp__htui__item_enqueue", RESIDUE).await;

    assert_eq!(
        waiting, 1,
        "the open request is a waiting row of the coordinator"
    );
    assert_ne!(outcome, TurnOutcome::Fenced);
    assert_eq!(
        row.summary.as_deref(),
        Some("other: mcp__htui__item_enqueue"),
        "the card is the kind and the title: the input never reaches it"
    );
    assert_nowhere(&store, step, RESIDUE).await;
}

#[tokio::test(start_paused = true)]
async fn a_request_whose_title_does_not_scrub_opens_with_no_summary_and_kind_words() {
    let store = MemStore::demo();
    let title = format!("mcp__htui__item_enqueue {RESIDUE}");
    let (outcome, row, waiting, step) = asked_to_enqueue(&store, &title, "fine").await;

    assert_eq!(waiting, 1, "the request still opens");
    assert_ne!(outcome, TurnOutcome::Fenced);
    assert_eq!(row.summary, None, "fails closed: no summary");
    for option in &row.options {
        assert_eq!(
            option.label,
            option.kind.as_str(),
            "each label falls back to the kind's words"
        );
    }
    assert_nowhere(&store, step, RESIDUE).await;
}

#[tokio::test(start_paused = true)]
async fn plan_opening_without_a_previous_turn_reseeds_with_no_tail() {
    let store = MemStore::demo();
    let agent = ids::AGENT_CLAUDE;
    let opening = plan_opening(
        &store,
        &reach(),
        owner(),
        ids::BOX,
        agent,
        FakeDriver::full_caps(),
        &CoordinatorAsk::Message("what is open".to_owned()),
    )
    .await
    .expect("the plan reads");
    let TurnOpening::Reseed(text) = opening else {
        panic!("no previous turn: {opening:?}");
    };
    assert!(text.contains("what is open"));
    assert!(!text.contains("- coordinator:"), "no tail lines: {text}");
}

#[tokio::test(start_paused = true)]
async fn plan_opening_resumes_on_the_same_box_and_agent_and_reseeds_otherwise() {
    let store = MemStore::demo();
    let (_, step) = first_turn(&store, "an earlier answer").await;
    let banner = crate::promote::banner(&events(&store, step).await).expect("the banner");
    let ask = CoordinatorAsk::Message("next".to_owned());
    let plan = |box_id, agent, caps| {
        let store = &store;
        let ask = &ask;
        async move {
            plan_opening(store, &reach(), owner(), box_id, agent, caps, ask)
                .await
                .expect("the plan reads")
        }
    };

    let resumed = plan(ids::BOX, ids::AGENT_CLAUDE, FakeDriver::full_caps()).await;
    let TurnOpening::Resume {
        session_ref,
        delta,
        fallback,
    } = resumed
    else {
        panic!("the same box and agent resume: {resumed:?}");
    };
    assert_eq!(session_ref, banner);
    assert!(
        !delta.contains("an earlier answer"),
        "the delta has no tail"
    );
    assert!(
        fallback.contains("an earlier answer"),
        "the fallback is the reseed"
    );

    let other_box = htui_core::model::BoxId::new();
    let no_resume = DriverCaps {
        resume: false,
        ..FakeDriver::full_caps()
    };
    for reseeded in [
        plan(other_box, ids::AGENT_CLAUDE, FakeDriver::full_caps()).await,
        plan(ids::BOX, ids::AGENT_AGY, FakeDriver::full_caps()).await,
        plan(ids::BOX, ids::AGENT_CLAUDE, no_resume).await,
    ] {
        let TurnOpening::Reseed(text) = reseeded else {
            panic!("these reseed: {reseeded:?}");
        };
        assert!(
            text.contains("- coordinator: an earlier answer"),
            "the previous turn's tail is in the seed: {text}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_resume_records_resume_failed_then_opens_with_the_reseed() {
    let store = MemStore::demo();
    first_turn(&store, "an earlier answer").await;
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let opening = plan_opening(
        &store,
        &reach(),
        owner(),
        ids::BOX,
        ids::AGENT_CLAUDE,
        FakeDriver::full_caps(),
        &CoordinatorAsk::Message("again".to_owned()),
    )
    .await
    .expect("the plan reads");
    assert!(matches!(opening, TurnOpening::Resume { .. }));
    let fake = driver(Script::one_turn(vec![text("fresh"), done()]))
        .failing_starts([DriverError::Transport("the session is gone".to_owned())]);
    let slot = fake.spec_handle();

    let outcome = drive_turn(
        host(&store, None, &agent, &scrub, &turn, dir.path(), fake),
        &turn.spec,
        opening,
    )
    .await;

    assert_eq!(outcome, TurnOutcome::Done);
    assert_eq!(
        slot.get().expect("the second start").resume,
        None,
        "the fallback opens a fresh session"
    );
    let rows = events(&store, turn.spec.step_id).await;
    assert!(
        rows.windows(2).all(|pair| pair[0].seq < pair[1].seq),
        "one recorder: seq strictly increases"
    );
    let failed = rows
        .iter()
        .position(|row| row.kind == EventKind::Other && row.payload["update"] == "resume_failed")
        .expect("resume_failed is recorded");
    let prompt = rows
        .iter()
        .position(|row| row.kind == EventKind::Prompt)
        .expect("the reseed is the prompt");
    assert!(failed < prompt, "resume_failed comes first");
}

#[tokio::test(start_paused = true)]
async fn a_lease_taken_over_mid_turn_ends_fenced_and_writes_no_finish() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let script = Script::one_turn(vec![park("req-1", "call-1"), text("never"), done()]);
    let client = async {
        pending(&store).await;
        // Another process holds the lease from here: this host's next refresh is refused.
        assert!(
            store
                .release_lease(turn.spec.run_id, turn.lease.owner)
                .await
                .expect("the release is answered")
        );
    };
    let (outcome, ()) = tokio::join!(
        drive_turn(
            host(
                &store,
                None,
                &agent,
                &scrub,
                &turn,
                dir.path(),
                driver(script)
            ),
            &turn.spec,
            TurnOpening::Reseed("go".to_owned()),
        ),
        client
    );

    assert_eq!(outcome, TurnOutcome::Fenced);
    let run = store
        .run(turn.spec.run_id)
        .await
        .expect("the run reads")
        .expect("the run is stored");
    assert_eq!(run.status, RunStatus::Running, "no finish was written");
}

#[tokio::test(start_paused = true)]
async fn an_opening_that_does_not_scrub_clean_is_not_sent() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let fake = driver(Script::one_turn(vec![text("never"), done()]));
    let slot = fake.spec_handle();

    let outcome = drive_turn(
        host(&store, None, &agent, &scrub, &turn, dir.path(), fake),
        &turn.spec,
        TurnOpening::Reseed(format!("use {RESIDUE}")),
    )
    .await;

    let TurnOutcome::Failed(message) = outcome else {
        panic!("a refused opening fails the turn: {outcome:?}");
    };
    assert!(message.starts_with("not sent: "), "{message}");
    assert!(!message.contains(RESIDUE));
    assert_eq!(slot.get(), None, "the driver never started");
    let run = store
        .run(turn.spec.run_id)
        .await
        .expect("the run reads")
        .expect("the run is stored");
    assert_eq!(run.status, RunStatus::Failed);
}

#[tokio::test(start_paused = true)]
async fn a_refused_lease_refresh_is_ridden_out_until_one_answers() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    store.set_fault(MemFault::RefreshLease, true);
    let script = Script::one_turn(vec![park("req-1", "call-1"), text("done"), done()]);
    let client = async {
        let row = pending(&store).await;
        // Two beats fail with a store error, then the store answers again.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        store.set_fault(MemFault::RefreshLease, false);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        store
            .answer_permission(row.id, "allow-once", ids::USER, ids::BOX)
            .await
            .expect("the answer is read");
    };
    let (outcome, ()) = tokio::join!(
        drive_turn(
            host(
                &store,
                None,
                &agent,
                &scrub,
                &turn,
                dir.path(),
                driver(script)
            ),
            &turn.spec,
            TurnOpening::Reseed("go".to_owned()),
        ),
        client
    );
    assert_eq!(outcome, TurnOutcome::Done, "a store blip is not a fence");
}

/// A driver whose `start` takes `delay` before it reaches the wrapped fake.
#[derive(Debug)]
struct SlowStart {
    inner: FakeDriver,
    delay: Duration,
}

impl htui_agent::driver::AgentDriver for SlowStart {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            self.inner.start(spec, prompt).await
        })
    }
}

/// S3: the lease is refreshed from the turn's first line, not from the start of `drive`: a lease
/// another process takes while the session is still starting is found at the next beat, the
/// turn ends `Fenced` with no finish, and the slow start is never let through.
#[tokio::test(start_paused = true)]
async fn the_lease_is_refreshed_while_the_session_is_still_starting() {
    let store = MemStore::demo();
    let agent = claude(&store).await;
    let scrub = scrubber();
    let turn = mint(&store).await;
    let dir = tempfile::tempdir().expect("a directory");
    let fake = driver(Script::one_turn(vec![text("never"), done()]));
    let slot = fake.spec_handle();
    let mut turn_host = host(
        &store,
        None,
        &agent,
        &scrub,
        &turn,
        dir.path(),
        driver(Script::one_turn(Vec::new())),
    );
    turn_host.driver = Box::new(SlowStart {
        inner: fake,
        delay: Duration::from_secs(10),
    });
    let client = async {
        // Past the first beat (1 s), before the start would answer: another process holds the
        // lease, so the next beat's refresh is refused.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            store
                .release_lease(turn.spec.run_id, turn.lease.owner)
                .await
                .expect("the release is answered")
        );
    };
    let (outcome, ()) = tokio::join!(
        drive_turn(turn_host, &turn.spec, TurnOpening::Reseed("go".to_owned())),
        client
    );

    assert_eq!(outcome, TurnOutcome::Fenced);
    assert_eq!(slot.get(), None, "the slow start was dropped, not awaited");
    let run = store
        .run(turn.spec.run_id)
        .await
        .expect("the run reads")
        .expect("the run is stored");
    assert_eq!(run.status, RunStatus::Running, "no finish was written");
}

/// A starter that answers one run.
struct Fixed(RunId);

impl RunStarter for Fixed {
    fn start_run(&self, _item: ItemId, _workspace: Option<WorkspaceId>) -> StartFuture<'_> {
        let run = self.0;
        Box::pin(async move { Ok(run) })
    }
}

#[tokio::test]
async fn a_late_starter_refuses_until_bound_then_delegates_and_keeps_the_first() {
    let late = LateStarter::default();
    assert_eq!(format!("{late:?}"), "LateStarter(\"unbound\")");
    assert_eq!(
        late.start_run(ids::HTUI_ANA_2, None).await,
        Err(STARTER_NOT_READY.to_owned())
    );
    let first = RunId::new();
    assert!(late.bind(Arc::new(Fixed(first))));
    assert_eq!(format!("{late:?}"), "LateStarter(\"bound\")");
    assert_eq!(late.start_run(ids::HTUI_ANA_2, None).await, Ok(first));
    assert!(!late.bind(Arc::new(Fixed(RunId::new()))), "a second bind");
    assert_eq!(
        late.start_run(ids::HTUI_ANA_2, None).await,
        Ok(first),
        "keeps the first"
    );
}

#[test]
fn the_exposure_denies_exactly_the_four_kinds_and_the_dir_is_per_owner() {
    let exposure = coordinator_exposure();
    assert_eq!(
        exposure.deny_kinds,
        [
            ToolKind::Edit,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Execute
        ]
    );
    assert!(!exposure.command_run && exposure.allow.is_empty() && !exposure.no_tools);
    let root = std::path::Path::new("/cfg");
    assert_eq!(
        coordinator_dir(root, ids::PROJECT_HTUI),
        root.join("coordinator").join(ids::PROJECT_HTUI.to_string())
    );
}
