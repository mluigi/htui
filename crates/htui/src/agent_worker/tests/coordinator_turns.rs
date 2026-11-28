//! MOD-136 M3 T5: the TUI hosts a person's coordinator turn (S8, S10): a message opens a turn or
//! follows the live one, a re-ask names the checklist, an answer reaches the parked request, and
//! `ChatCancel` closes the turn `cancelled`.

use super::*;
use crate::store_worker::{CoordinatorTarget, NO_COORDINATOR, TurnVia};
use htui_agent::driver::PermissionRequestId;
use htui_agent::event::{PermissionOption, PermissionOptionKind, PermissionRequestEvent};
use htui_core::model::{
    CoordinatorOwner, CoordinatorRunSpec, FollowUpRefusal, PermissionStatus, TurnLease, TurnStart,
};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// The whole of one test's world: the store, the runtime that hosts turns, the fake's script slot
/// and the reply channel the runtime answers on.
struct Rig {
    store: MemStore,
    backend: Backend,
    runtime: AgentRuntime,
    adapter: Arc<FakeAdapter>,
    spec: SpecSlot,
    agent: AgentId,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    rx: mpsc::UnboundedReceiver<ReplyEnvelope>,
    _root: tempfile::TempDir,
}

/// The demo store with the coordinator setting on `htui` and on the platform workspace's scope row
/// (when `set`), the fake agent row, and a runtime rooted in a temp directory.
async fn rig(script: Script, set: bool) -> Rig {
    let agent = AgentId::new();
    let mut data = htui_core::fixtures::demo_data();
    if set {
        for project in &mut data.projects {
            if project.id == ids::PROJECT_HTUI || project.id == ids::PROJECT_SCOPE_PLATFORM {
                project.settings =
                    json!({ "coordinator": { "agent_id": agent, "model": "scripted-model" } });
            }
        }
    }
    let store = MemStore::from_demo(data);
    store
        .upsert_agent(&fake_row(agent), None)
        .await
        .expect("the fake row lands");
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let spec: SpecSlot = Arc::new(Mutex::new(None));
    let mut factory = DriverFactory::new();
    factory.register(
        "cli/fake",
        Box::new(FakeBuilder(Arc::clone(&adapter), Arc::clone(&spec))),
    );
    let root = tempfile::tempdir().expect("a root");
    let runtime = AgentRuntime::new(factory)
        .with_grace(Duration::from_millis(0))
        .with_coordinator_root(root.path().to_path_buf());
    let (tx, rx) = mpsc::unbounded_channel();
    Rig {
        backend: Backend::memory(store.clone()),
        store,
        runtime,
        adapter,
        spec,
        agent,
        tx,
        rx,
        _root: root,
    }
}

fn htui() -> CoordinatorTarget {
    CoordinatorTarget::Owner(CoordinatorOwner::Project(ids::PROJECT_HTUI))
}

impl Rig {
    async fn serve(&mut self, seq: Seq, request: StoreRequest) -> Served {
        self.runtime
            .serve(&self.backend, &self.tx, &envelope(seq, request))
            .await
    }

    async fn send(&mut self, seq: Seq, target: CoordinatorTarget, text: &str) -> Served {
        self.serve(
            seq,
            StoreRequest::CoordinatorSend {
                target,
                text: text.to_owned(),
            },
        )
        .await
    }

    /// Serves a send that must open a turn, and spawns the turn's task.
    async fn open(
        &mut self,
        seq: Seq,
        target: CoordinatorTarget,
        text: &str,
    ) -> (StepId, JoinHandle<()>) {
        match self.send(seq, target, text).await {
            Served::Start { step_id, task } => {
                let handle = tokio::spawn(task);
                (step_id, handle)
            }
            other => panic!("a send with no live turn opens one: {other:?}"),
        }
    }

    /// Every reply until the stream at `seq` has ended.
    async fn until_ended(&mut self, seq: Seq) -> Vec<ReplyEnvelope> {
        tokio::time::timeout(Duration::from_secs(120), async {
            let mut out = Vec::new();
            loop {
                let reply = self.rx.recv().await.expect("the channel is open");
                let ended = reply.seq == seq
                    && matches!(reply.reply, StoreReply::Chat(ChatFrame::Ended { .. }));
                out.push(reply);
                if ended {
                    return out;
                }
            }
        })
        .await
        .expect("the stream ends")
    }

    /// The first pending permission row, once the fake has parked one.
    async fn pending(&self) -> htui_core::model::StepPermission {
        for _ in 0..600 {
            if let Some(row) = self
                .store
                .relay_rows()
                .into_iter()
                .find(|row| row.status == PermissionStatus::Pending)
            {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no request was parked");
    }

    async fn last_turn(&self, project: ProjectId) -> Option<htui_core::model::CoordinatorTurn> {
        htui_core::store::WorkerStore::last_coordinator_turn(&self.store, project)
            .await
            .expect("the last turn reads")
    }

    async fn slug(&self, project: ProjectId) -> String {
        self.store
            .project(project)
            .await
            .expect("the project reads")
            .expect("the project exists")
            .slug
    }
}

fn say(body: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: body.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn finished() -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

fn park(request: &str) -> ScriptEvent {
    ScriptEvent::ParkPermission(PermissionRequestEvent {
        request_id: PermissionRequestId::new(request),
        tool_call_id: Some("call-1".to_owned()),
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

fn one_turn(body: &str) -> Script {
    Script::one_turn(vec![say(body), finished()])
}

async fn prompt_text(store: &MemStore, step: StepId) -> String {
    let rows = store
        .step_events(step)
        .await
        .expect("the events read")
        .unwrap_or_default();
    rows.iter()
        .find(|row| row.kind == EventKind::Prompt)
        .and_then(|row| row.payload["text"].as_str().map(str::to_owned))
        .expect("the turn recorded its opening")
}

#[tokio::test(start_paused = true)]
async fn a_message_opens_a_turn_that_streams_and_closes_done() {
    let mut rig = rig(one_turn("on it"), true).await;
    let (step, handle) = rig.open(7, htui(), "what is blocked?").await;
    let replies = rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");

    let slug = rig.slug(ids::PROJECT_HTUI).await;
    match &replies[0].reply {
        StoreReply::CoordinatorTurn {
            owner,
            key,
            step: named,
            via,
            ..
        } => {
            assert_eq!(*owner, CoordinatorOwner::Project(ids::PROJECT_HTUI));
            assert_eq!(key, &format!("{slug} coordinator"));
            assert_eq!(*named, step);
            assert_eq!(*via, TurnVia::Opened);
        }
        other => panic!("the first reply names the turn: {other:?}"),
    }
    assert!(
        replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Event(_)))),
        "the turn's rows stream as frames"
    );
    assert!(
        replies.iter().all(|reply| reply.seq == 7),
        "every reply answers the send's own address"
    );

    let turn = rig
        .last_turn(ids::PROJECT_HTUI)
        .await
        .expect("a turn was stored");
    assert_eq!(turn.step, step);
    assert_eq!(turn.status, RunStatus::Done);
    assert_eq!(turn.agent_id, Some(rig.agent));
    let run = rig
        .store
        .run(turn.run)
        .await
        .expect("the run reads")
        .expect("the run is stored");
    assert_eq!(run.kind, htui_core::model::RunKind::Coordinator);

    let opening = prompt_text(&rig.store, step).await;
    assert!(
        opening.contains(&format!("You are the {slug} coordinator of htui")),
        "the seed's header: {opening}"
    );
    assert!(
        opening.contains("what is blocked?"),
        "and the message: {opening}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_message_while_the_turn_is_held_is_a_follow_up_of_the_same_step() {
    let script = Script::turns(vec![
        vec![park("req-1"), say("first"), finished()],
        vec![say("answered"), finished()],
    ]);
    let mut rig = rig(script, true).await;
    let (step, handle) = rig.open(7, htui(), "first question").await;
    let row = rig.pending().await;
    assert_eq!(row.run_step_id, step);

    // The turn is minted under this runtime's lease.
    assert!(
        rig.store
            .refresh_lease(
                row.run_id,
                rig.runtime.lease_owner,
                chrono::TimeDelta::seconds(60)
            )
            .await
            .expect("the refresh answers"),
        "the live turn holds this process's lease"
    );

    // A message always opens a turn; the driver is built before the start is decided, so the fake
    // is given a script this call does not use.
    rig.adapter.load(Script::one_turn(Vec::new()));
    let served = rig.send(8, htui(), "and another thing").await;
    match served {
        Served::Reply(StoreReply::CoordinatorTurn {
            run,
            step: named,
            via,
            ..
        }) => {
            assert_eq!(via, TurnVia::FollowUp);
            assert_eq!(named, step);
            assert_eq!(run, row.run_id);
        }
        other => panic!("the live turn takes the text as a follow-up: {other:?}"),
    }
    let answered = rig
        .store
        .answer_permission(row.id, "allow-once", ids::USER, ids::BOX)
        .await
        .expect("the answer is read");
    assert_eq!(answered, htui_core::model::AnswerOutcome::Answered);
    rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");

    assert_eq!(
        rig.last_turn(ids::PROJECT_HTUI).await.expect("a turn").step,
        step,
        "no second run was minted"
    );
    let rows = rig
        .store
        .step_events(step)
        .await
        .expect("events")
        .unwrap_or_default();
    let follow_up = rows
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("the follow-up is a row of the same step");
    assert_eq!(follow_up.payload["text"], "and another thing");
}

#[tokio::test(start_paused = true)]
async fn a_send_after_the_turn_ended_opens_a_new_turn_that_resumes_the_first_session() {
    let mut rig = rig(one_turn("first"), true).await;
    let (first, handle) = rig.open(7, htui(), "one").await;
    rig.until_ended(7).await;
    handle.await.expect("the first turn's task returns");

    rig.adapter.load(one_turn("second"));
    let (second, handle) = rig.open(8, htui(), "two").await;
    assert_ne!(first, second, "a new turn, not the old one");
    rig.until_ended(8).await;
    handle.await.expect("the second turn's task returns");

    let seen = rig
        .spec
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .expect("the driver saw the second session's spec");
    assert!(
        seen.resume.is_some(),
        "the second turn resumes the first's session"
    );
    let turn = rig.last_turn(ids::PROJECT_HTUI).await.expect("a turn");
    assert_eq!(turn.step, second);
    assert_eq!(turn.status, RunStatus::Done);
}

#[tokio::test(start_paused = true)]
async fn a_live_turn_of_another_process_with_no_window_is_retried_then_refused() {
    let mut rig = rig(one_turn("unused"), true).await;
    let planted = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        rig.agent,
        "m".to_owned(),
    );
    let lease = TurnLease {
        owner: Uuid::now_v7(),
        box_id: ids::BOX,
        ttl: chrono::TimeDelta::seconds(600),
    };
    assert_eq!(
        rig.store
            .start_coordinator_turn(&planted, lease, None)
            .await
            .expect("the planted turn starts"),
        TurnStart::Started
    );

    let served = rig.send(7, htui(), "hello?").await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "coordinator_send");
            assert_eq!(message, FollowUpRefusal::NotStarted.to_string());
        }
        other => panic!("a turn with no open window refuses after its retries: {other:?}"),
    }
    assert_eq!(
        rig.last_turn(ids::PROJECT_HTUI).await.map(|turn| turn.step),
        None,
        "the planted turn is live, not terminal, and no other was minted"
    );
}

/// R-TUI-6: a message always opens a turn. The old turn's window is closed (its session ended) but
/// its run turns terminal a beat later (the recorder's finish and the finish commit come after
/// `drive` returns), so the restart waits for it rather than refusing at the first look.
#[tokio::test(start_paused = true)]
async fn a_send_just_after_a_turn_ended_waits_for_its_run_to_turn_terminal() {
    let mut rig = rig(one_turn("again"), true).await;
    let planted = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        rig.agent,
        "m".to_owned(),
    );
    let owner = Uuid::now_v7();
    let lease = TurnLease {
        owner,
        box_id: ids::BOX,
        ttl: chrono::TimeDelta::seconds(600),
    };
    assert_eq!(
        rig.store
            .start_coordinator_turn(&planted, lease, None)
            .await
            .expect("the planted turn starts"),
        TurnStart::Started
    );
    let session = htui_core::model::RelaySessionId::new();
    assert!(
        rig.store
            .open_follow_ups(planted.run_id, planted.step_id, session, owner)
            .await
            .expect("the window opens")
    );
    rig.store
        .close_follow_ups(planted.step_id, session, "the session ended")
        .await
        .expect("the window closes");
    let store = rig.store.clone();
    let (run, step) = (planted.run_id, planted.step_id);
    let finisher = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        store
            .finish_coordinator_turn(run, owner, RunStatus::Done, None)
            .await
            .expect("the old turn finishes");
    });

    let (second, handle) = rig.open(7, htui(), "one more").await;
    assert_ne!(second, step, "a new turn, not the old one");
    finisher.await.expect("the finisher returns");
    rig.until_ended(7).await;
    handle.await.expect("the new turn's task returns");
}

#[tokio::test(start_paused = true)]
async fn a_scope_with_no_project_opens_the_workspaces_own_coordinator() {
    let mut rig = rig(one_turn("hello"), true).await;
    let target = CoordinatorTarget::Scope {
        workspace: ids::WORKSPACE_PLATFORM,
        project: None,
    };
    let (_, handle) = rig.open(7, target, "status?").await;
    let replies = rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");

    let slug = rig.slug(ids::PROJECT_SCOPE_PLATFORM).await;
    assert!(slug.starts_with('@'), "a scope row's slug: {slug}");
    match &replies[0].reply {
        StoreReply::CoordinatorTurn { owner, key, .. } => {
            assert_eq!(
                *owner,
                CoordinatorOwner::Workspace {
                    workspace: ids::WORKSPACE_PLATFORM,
                    scope_row: ids::PROJECT_SCOPE_PLATFORM,
                }
            );
            assert_eq!(key, &format!("{slug} coordinator"));
        }
        other => panic!("the first reply names the turn: {other:?}"),
    }
    assert_eq!(
        rig.last_turn(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .map(|turn| turn.status),
        Some(RunStatus::Done)
    );
}

#[tokio::test(start_paused = true)]
async fn a_scope_naming_the_scope_row_or_a_project_maps_to_its_owner() {
    let mut rig = rig(one_turn("hello"), true).await;
    let target = CoordinatorTarget::Scope {
        workspace: ids::WORKSPACE_PLATFORM,
        project: Some(ids::PROJECT_SCOPE_PLATFORM),
    };
    let (_, handle) = rig.open(7, target, "a").await;
    let replies = rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");
    assert!(matches!(
        &replies[0].reply,
        StoreReply::CoordinatorTurn {
            owner: CoordinatorOwner::Workspace { .. },
            ..
        }
    ));

    rig.adapter.load(one_turn("hello"));
    let target = CoordinatorTarget::Scope {
        workspace: ids::WORKSPACE_PLATFORM,
        project: Some(ids::PROJECT_HTUI),
    };
    let (_, handle) = rig.open(8, target, "b").await;
    let replies = rig.until_ended(8).await;
    handle.await.expect("the turn's task returns");
    assert!(matches!(
        &replies[0].reply,
        StoreReply::CoordinatorTurn {
            owner: CoordinatorOwner::Project(project),
            ..
        } if *project == ids::PROJECT_HTUI
    ));
}

#[tokio::test(start_paused = true)]
async fn a_project_with_no_coordinator_setting_refuses_and_starts_no_run() {
    let mut rig = rig(one_turn("unused"), false).await;
    let slug = rig.slug(ids::PROJECT_HTUI).await;
    match rig.send(7, htui(), "hello?").await {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "coordinator_send");
            assert_eq!(message, format!("{slug} has {NO_COORDINATOR}"));
            assert_eq!(
                message,
                format!("{slug} has no coordinator agent: Settings sets one")
            );
        }
        other => panic!("no setting is a refusal: {other:?}"),
    }
    assert!(
        rig.last_turn(ids::PROJECT_HTUI).await.is_none(),
        "no run was written"
    );
}

#[tokio::test]
async fn an_offline_backend_refuses_every_coordinator_request_as_chat_start_is() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "coordinator-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let mut runtime =
        AgentRuntime::new(DriverFactory::new()).with_coordinator_root(root.path().to_path_buf());
    let (tx, _rx) = mpsc::unbounded_channel();
    let sentence = format!("store unreachable: {}", htui_store::DATABASE_UNREACHABLE);
    for (request, name) in [
        (
            StoreRequest::CoordinatorSend {
                target: htui(),
                text: "hi".to_owned(),
            },
            "coordinator_send",
        ),
        (
            StoreRequest::CoordinatorAsk {
                item: ids::HTUI_ANA_1,
            },
            "coordinator_ask",
        ),
        (
            StoreRequest::CoordinatorAnswer {
                owner: CoordinatorOwner::Project(ids::PROJECT_HTUI),
                step_id: StepId::new(),
                option_id: "allow-once".to_owned(),
            },
            "coordinator_answer",
        ),
    ] {
        match runtime.serve(&backend, &tx, &envelope(1, request)).await {
            Served::Reply(StoreReply::Failed {
                request: answered,
                message,
            }) => {
                assert_eq!(answered, name);
                assert_eq!(message, sentence);
            }
            other => panic!("an offline {name} is refused: {other:?}"),
        }
    }
    cache.close().await;
}

#[tokio::test(start_paused = true)]
async fn chat_cancel_of_the_hosted_step_closes_it_cancelled_and_chat_send_is_refused() {
    // A parked permission request holds the turn open until it is answered or cancelled.
    let script = Script::one_turn(vec![park("req-1"), say("never"), finished()]);
    let mut rig = rig(script, true).await;
    let (step, handle) = rig.open(7, htui(), "go").await;
    rig.pending().await;

    match rig
        .serve(
            8,
            StoreRequest::ChatSend {
                step_id: step,
                text: "more".to_owned(),
            },
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "chat_send");
            assert_eq!(
                message,
                "a coordinator conversation takes messages through chat.coordinator"
            );
        }
        other => panic!("a chat send to a coordinator turn is refused: {other:?}"),
    }
    match rig
        .serve(
            9,
            StoreRequest::ChatAnswer {
                step_id: step,
                request_id: PermissionRequestId::new("req-1"),
                answer: PermissionAnswer::Cancelled,
            },
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "chat_answer");
            assert_eq!(
                message,
                "answer it through the waiting list or the Chat tab's digits"
            );
        }
        other => panic!("a chat answer to a coordinator turn is refused: {other:?}"),
    }

    assert!(matches!(
        rig.serve(10, StoreRequest::ChatCancel { step_id: step })
            .await,
        Served::Deferred
    ));
    let replies = rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");
    assert!(
        replies.iter().any(|reply| reply.seq == 10
            && matches!(
                reply.reply,
                StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::Cancelled
                })
            )),
        "the cancel is answered at its own address: {replies:?}"
    );
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            }))
        ),
        "and the stream ends cancelled"
    );
    assert_eq!(
        rig.last_turn(ids::PROJECT_HTUI)
            .await
            .map(|turn| turn.status),
        Some(RunStatus::Cancelled)
    );
}

#[tokio::test(start_paused = true)]
async fn a_re_ask_opens_the_item_projects_turn_with_the_checklist_sentence() {
    let mut rig = rig(one_turn("proposed"), true).await;
    let item = rig
        .store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the item reads")
        .expect("the demo item exists");
    let step = match rig
        .serve(7, StoreRequest::CoordinatorAsk { item: item.id })
        .await
    {
        Served::Start { step_id, task } => {
            let handle = tokio::spawn(task);
            let replies = rig.until_ended(7).await;
            handle.await.expect("the turn's task returns");
            assert!(matches!(
                &replies[0].reply,
                StoreReply::CoordinatorTurn {
                    via: TurnVia::Opened,
                    ..
                }
            ));
            step_id
        }
        other => panic!("a re-ask opens a turn: {other:?}"),
    };
    let opening = prompt_text(&rig.store, step).await;
    assert!(
        opening.contains(&htui_core::prompt::coordinator::checklist_ask(&item.key)),
        "the checklist sentence for {}: {opening}",
        item.key
    );
    assert!(opening.contains(&format!("{} (item {})", item.key, item.id)));
}

#[tokio::test(start_paused = true)]
async fn an_answer_reaches_the_parked_request_and_with_none_open_is_refused() {
    let script = Script::one_turn(vec![park("req-1"), say("went on"), finished()]);
    let mut rig = rig(script, true).await;
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);

    // None open yet.
    match rig
        .serve(
            6,
            StoreRequest::CoordinatorAnswer {
                owner,
                step_id: StepId::new(),
                option_id: "allow-once".to_owned(),
            },
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "coordinator_answer");
            assert_eq!(message, "no permission request is waiting on this turn");
        }
        other => panic!("nothing is waiting: {other:?}"),
    }

    let (step, handle) = rig.open(7, htui(), "go").await;
    let row = rig.pending().await;
    assert_eq!(row.run_step_id, step);
    match rig
        .serve(
            8,
            StoreRequest::CoordinatorAnswer {
                owner,
                step_id: step,
                option_id: "allow-once".to_owned(),
            },
        )
        .await
    {
        Served::Reply(StoreReply::PermissionAnswered { permission }) => {
            assert_eq!(permission, row.id);
        }
        other => panic!("the parked request is answered: {other:?}"),
    }
    rig.until_ended(7).await;
    handle.await.expect("the turn's task returns");

    let answered = rig
        .store
        .relay_rows()
        .into_iter()
        .find(|candidate| candidate.id == row.id)
        .expect("the row stays");
    assert_eq!(answered.option_id.as_deref(), Some("allow-once"));
    let rows = rig
        .store
        .step_events(step)
        .await
        .expect("events")
        .unwrap_or_default();
    assert!(
        rows.iter()
            .any(|row| row.kind == EventKind::AssistantText && row.payload["text"] == "went on"),
        "the session resumed after the answer"
    );
}

#[test]
fn the_three_coordinator_requests_are_named() {
    assert_eq!(
        StoreRequest::CoordinatorSend {
            target: htui(),
            text: String::new()
        }
        .name(),
        "coordinator_send"
    );
    assert_eq!(
        StoreRequest::CoordinatorAsk {
            item: ids::HTUI_ANA_1
        }
        .name(),
        "coordinator_ask"
    );
    assert_eq!(
        StoreRequest::CoordinatorAnswer {
            owner: CoordinatorOwner::Project(ids::PROJECT_HTUI),
            step_id: StepId::new(),
            option_id: String::new(),
        }
        .name(),
        "coordinator_answer"
    );
}
