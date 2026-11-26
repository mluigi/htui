//! A panicking task, chat or probe answers with its last word (MOD-53).

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-53: a task that panics still answers its request, and leaves the terminal alone
// -----------------------------------------------------------------------------------------

/// Hardware whose read panics: the box probe's own seam, used to put a panic inside the task.
#[derive(Debug)]
struct PanickingHardware;

impl HardwareSource for PanickingHardware {
    fn read<'a>(&'a self, _env: &'a ProbeEnv) -> box_probe::hardware::HardwareFuture<'a> {
        Box::pin(async { panic!("the hardware read blew up") })
    }
}

/// A transport whose sessions panic as they start.
#[derive(Debug)]
struct PanickingDriver;

impl AgentDriver for PanickingDriver {
    fn name(&self) -> &str {
        "panicking-fixture"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }

    fn start<'a>(
        &'a self,
        _spec: SessionSpec,
        _prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        Box::pin(async { panic!("the adapter blew up on start") })
    }
}

#[derive(Debug)]
struct PanickingBuilder;

impl htui_agent::registry::TransportBuilder for PanickingBuilder {
    fn build(
        &self,
        _agent: &Agent,
        _on_box: Option<&AgentBox>,
        _caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        Ok(Box::new(PanickingDriver))
    }
}

fn settings_addr(seq: Seq) -> ReplyAddr {
    ReplyAddr {
        seq,
        origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
    }
}

/// The wrapper's whole contract: a panic becomes the task's last word, at the stream's address
/// as it is when the panic lands, and the terminal is not given back on the way.
#[tokio::test]
async fn a_panicking_task_answers_with_its_last_word_at_the_stream_s_address() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let frames = Frames::new(tx, settings_addr(3));
    let answer = frames.answer(probe_agents_failed);
    let contained = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&contained);

    answering(
        "agent probe",
        async move {
            // The stream moves, as a chat's does when a later request adopts it.
            frames.stream.lock().addr = settings_addr(9);
            *seen.lock().expect("unpoisoned") = Some(!crate::terminal::restores_the_terminal());
            tokio::task::yield_now().await;
            panic!("probe went sideways");
        },
        Some(answer),
    )
    .await;

    let replies = sent(&mut rx);
    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    assert_eq!(replies[0].seq, 9, "at the moved address");
    match &replies[0].reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(*request, "probe_agents");
            assert_eq!(
                message,
                "the agent probe task panicked: probe went sideways"
            );
        }
        other => panic!("the last word: {other:?}"),
    }
    assert_eq!(
        *contained.lock().expect("unpoisoned"),
        Some(true),
        "the hook would have left the terminal alone"
    );
    assert!(
        crate::terminal::restores_the_terminal(),
        "and the window closed again"
    );
}

/// A task that ends normally owes no last word, and a `String` payload reads as itself.
#[tokio::test]
async fn only_a_panic_sends_the_last_word() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let answer = Answer::at(tx.clone(), settings_addr(1), install_failed);
    answering("install", async {}, Some(answer)).await;
    assert!(sent(&mut rx).is_empty(), "a clean exit adds nothing");

    let answer = Answer::at(tx, settings_addr(2), install_failed);
    let code = 7;
    answering(
        "install",
        async move { panic!("exit code {code}") },
        Some(answer),
    )
    .await;
    let replies = sent(&mut rx);
    assert!(
        matches!(
            &replies[..],
            [ReplyEnvelope { seq: 2, reply: StoreReply::Install(InstallFrame::Failed { message, manual: None }), .. }]
                if message == "the install task panicked: exit code 7"
        ),
        "{replies:?}"
    );
}

/// The case the item was found on: a box probe that panics clears the section's `probing`,
/// because the `probe_box` failure arrives, and the slot is free for the next `p`.
#[tokio::test]
async fn a_box_probe_that_panics_answers_probe_box_and_frees_the_slot() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(DriverFactory::production())
        .with_probe_env(fake_env(tmp.path()), Arc::new(PanickingHardware));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let request = RequestEnvelope {
        seq: 7,
        origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
        request: StoreRequest::ProbeBox,
    };

    let served = runtime.serve(&backend, &tx, &request).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let first = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("the panicked probe answers")
        .expect("the channel is open");
    // Not `finish_background`, which takes the slot itself: the task has to finish on its
    // own for the sweep inside the next `serve` to release it.
    for _ in 0..1_000 {
        if !runtime.box_probe_running() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!runtime.box_probe_running(), "the panicked task finished");

    let mut replies = vec![first];
    replies.extend(sent(&mut rx));
    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    assert_eq!(replies[0].seq, 7);
    match &replies[0].reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(*request, StoreRequest::ProbeBox.name());
            assert!(
                message.contains("the hardware read blew up"),
                "the panic is named: {message}"
            );
        }
        other => panic!("a panicked box probe answers probe_box: {other:?}"),
    }

    let again = RequestEnvelope { seq: 8, ..request };
    let served = runtime.serve(&backend, &tx, &again).await;
    assert!(
        matches!(served, Served::Deferred),
        "the slot was released, so a second probe starts: {served:?}"
    );
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// MOD-10 D6: a chat whose recorder refused a payload ends with its run `failed` and the
/// typed scrub sentence as `run.failure` (phase `chat`), and its step closed with it. Pins the
/// blueprint's order: `fail_run` first, then `finish_chat_run`, so both writes land (H-9).
#[tokio::test]
async fn a_chat_whose_recorder_refuses_fails_its_run_with_the_scrub_sentence() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "sk-ant-api03-abcdefghijklmnopqrstuvwx".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;

    let (step_id, _) = run(&mut runtime, &backend, start(agent_id, "leak")).await;

    let run = run_of(step_id);
    let row = store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the chat's run");
    assert_eq!(
        (row.status, row.failure),
        (
            RunStatus::Failed,
            Some(
                htui_orch::RunFailure::ScrubRefused {
                    phase: "chat".into(),
                    rule: "anthropic_api_key".into(),
                }
                .to_string()
            )
        )
    );
    assert!(row.finished_at.is_some(), "the run's `finished_at` is set");
    let steps = store.run_steps(run).await.expect("the read answers");
    let chat_step = steps
        .iter()
        .find(|row| row.id == step_id)
        .expect("the run's step is the chat's");
    assert_eq!(
        chat_step.status,
        StepStatus::Failed,
        "the step closed with it"
    );
    assert!(
        chat_step.finished_at.is_some(),
        "and its `finished_at` is set"
    );
    let events = store
        .step_events(step_id)
        .await
        .expect("the read answers")
        .unwrap_or_default();
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::Error
                && event.payload["code"] == "scrub_residue"),
        "the refused chunk left a scrub_residue row"
    );
    let logged = format!("{events:?}");
    assert!(!logged.contains("sk-ant-"), "no stored row holds the key");
}

/// MOD-10 D6: only the recorder's `Unmasked` is typed; a store or encode failure closes the
/// chat `failed` with no text, as before.
#[test]
fn chat_failure_types_only_unmasked() {
    let unmasked = htui_core::scrub::Unmasked {
        path: "/text".into(),
        rule: "anthropic_api_key",
    };
    assert_eq!(
        chat_failure(&RecordError::Unmasked(unmasked)),
        Some(
            htui_orch::RunFailure::ScrubRefused {
                phase: "chat".into(),
                rule: "anthropic_api_key".into(),
            }
            .to_string()
        )
    );
    assert_eq!(
        chat_failure(&RecordError::Store(StoreError::Backend("x".into()))),
        None
    );
    assert_eq!(chat_failure(&RecordError::Encode("x".into())), None);
}

/// MOD-24 review L1: `task` spawned, its stream received up to and including its `Failed`
/// frame, and at that moment the chat's run already closed: `run` `failed` with `finished_at`
/// set, and `step` with it. Then the task's end and the rest of its stream; every reply.
async fn closed_before_failed(
    store: &MemStore,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    task: ChatTask,
    step: StepId,
) -> Vec<ReplyEnvelope> {
    let run = run_of(step);
    let handle = tokio::spawn(task);
    let mut replies = Vec::new();
    loop {
        let reply = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the stream's `Failed` arrives")
            .expect("the stream stays open until its last word");
        let failed = matches!(reply.reply, StoreReply::Chat(ChatFrame::Failed { .. }));
        replies.push(reply);
        if failed {
            break;
        }
    }
    let row = store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the chat's run");
    assert_eq!(
        row.status,
        RunStatus::Failed,
        "the run was closed before the `Failed` frame went out"
    );
    assert!(row.finished_at.is_some(), "and its `finished_at` is set");
    let steps = store.run_steps(run).await.expect("the read answers");
    let chat_step = steps
        .iter()
        .find(|row| row.id == step)
        .expect("the run's step is the chat's");
    assert_eq!(
        chat_step.status,
        StepStatus::Failed,
        "the step closed with it"
    );
    handle.await.expect("the wrapper caught the panic");
    replies.extend(sent(rx));
    replies
}

/// A chat whose session panics ends its stream with a `Failed` frame, which is what clears the
/// chat tab's pending start, and closes the run it opened first (MOD-24 D4).
#[tokio::test]
async fn a_chat_that_panics_ends_its_stream_with_failed_then_ended() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&fake_row(agent_id), None)
        .await
        .expect("the fake row lands");
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(PanickingBuilder));
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let before = store.active_runs(&scope()).await.expect("count");

    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hi")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    let replies = closed_before_failed(&store, &mut rx, task, step_id).await;

    let [.., failed, ended] = &replies[..] else {
        panic!("the stream ends with two frames: {replies:?}")
    };
    assert_eq!((failed.seq, ended.seq), (7, 7));
    assert!(
        matches!(
            &failed.reply,
            StoreReply::Chat(ChatFrame::Failed { message })
                if message.contains("the adapter blew up on start")
        ),
        "{replies:?}"
    );
    // And then `Ended`, as a transport failure ends it: an accepted session in the tab would
    // otherwise go on sending to a chat the runtime has already swept.
    assert!(
        matches!(
            &ended.reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })
        ),
        "{replies:?}"
    );
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "the panicked chat's run is closed"
    );
}

/// A transport whose sessions start cleanly and panic on their first pull: a panic **mid-turn**,
/// past `run_chat`'s own close of a failed start, so only the wrapper is left to close the run
/// (MOD-24 D4).
#[derive(Debug)]
struct PanicsMidTurn;

impl AgentDriver for PanicsMidTurn {
    fn name(&self) -> &str {
        "panics-mid-turn-fixture"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }

    fn start<'a>(
        &'a self,
        _spec: SessionSpec,
        _prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        Box::pin(async { Ok(Box::new(PanicsOnPull) as Box<dyn AgentSession>) })
    }
}

/// [`PanicsMidTurn`]'s session: accepted, then a panic on the turn's first `next_event`.
#[derive(Debug)]
struct PanicsOnPull;

impl AgentSession for PanicsOnPull {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        None
    }

    fn next_event<'a>(
        &'a mut self,
    ) -> htui_agent::driver::DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async { panic!("the adapter blew up mid-turn") })
    }

    fn send_follow_up<'a>(&'a mut self, _text: String) -> htui_agent::driver::DriverFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn answer_permission<'a>(
        &'a mut self,
        _request_id: PermissionRequestId,
        _answer: PermissionAnswer,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn cancel<'a>(&'a mut self, _grace: Duration) -> htui_agent::driver::DriverFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct PanicsMidTurnBuilder;

impl htui_agent::registry::TransportBuilder for PanicsMidTurnBuilder {
    fn build(
        &self,
        _agent: &Agent,
        _on_box: Option<&AgentBox>,
        _caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        Ok(Box::new(PanicsMidTurn))
    }
}

/// The demo store plus the fake row, and a runtime whose `cli/fake` sessions panic mid-turn.
async fn panics_mid_turn() -> (MemStore, Backend, AgentRuntime, AgentId) {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&fake_row(agent_id), None)
        .await
        .expect("the fake row lands");
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(PanicsMidTurnBuilder));
    let backend = Backend::memory(store.clone());
    let runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));
    (store, backend, runtime, agent_id)
}

/// The stream's last two frames: a `Failed` naming `panic`, then `Ended { Cancelled }`, both
/// at seq 7.
fn ends_failed_then_ended(replies: &[ReplyEnvelope], panic: &str) {
    let [.., failed, ended] = replies else {
        panic!("the stream ends with two frames: {replies:?}")
    };
    assert_eq!((failed.seq, ended.seq), (7, 7), "{replies:?}");
    assert!(
        matches!(
            &failed.reply,
            StoreReply::Chat(ChatFrame::Failed { message }) if message.contains(panic)
        ),
        "{replies:?}"
    );
    assert!(
        matches!(
            &ended.reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })
        ),
        "{replies:?}"
    );
}

/// MOD-24 D4: a fresh chat whose session panics mid-turn closes its `run(kind='chat')` pair
/// before its stream ends, so a tab that re-reads runs on `Ended` finds no chat still running.
#[tokio::test]
async fn a_chat_that_panics_mid_turn_closes_its_run_then_ends_its_stream() {
    let (store, backend, mut runtime, agent_id) = panics_mid_turn().await;
    let before = store.active_runs(&scope()).await.expect("count");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hi")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before + 1,
        "the start opened the chat's run"
    );
    let replies = closed_before_failed(&store, &mut rx, task, step_id).await;

    assert!(
        replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::ChatAccepted { .. })),
        "the session was accepted before it panicked: {replies:?}"
    );
    ends_failed_then_ended(&replies, "the adapter blew up mid-turn");
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "the panicked chat's run is closed"
    );
}

/// MOD-24 review L3 (blueprint H-19): a chat task that panics **after** its session closed its
/// run normally (`run_chat`'s last `binding.close`) leaves the run as that close left it. The
/// binding and the answer share one closed flag, so the answer's own close is skipped and
/// `done` is never rewritten as `failed`; the last word still goes out. No transport can panic
/// past that close today (only `frames.ended` follows it), so the case drives the two halves
/// directly: the binding's close, then the answer a panic would send.
#[tokio::test]
async fn a_panic_after_a_normal_close_leaves_the_chat_run_as_closed() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let writer = backend
        .writer()
        .expect("a memory backend hands out a writer");
    let chat = ChatRunSpec::mint(ids::PROJECT_HTUI, ids::BOX, ids::USER, None, None);
    writer
        .start_chat_run(&chat)
        .await
        .expect("the chat's run lands");
    let closed = Arc::new(AtomicBool::new(false));
    let binding = ChatBinding::Fresh(chat.clone(), Arc::clone(&closed));
    binding.close(&writer, RunStatus::Done).await;
    let (tx, mut rx) = mpsc::unbounded_channel();

    Frames::new(tx, promote_addr())
        .answer(chat_failed)
        .closing(writer, chat.clone(), closed)
        .send("the chat task panicked: past its close".to_owned())
        .await;

    let row = store
        .run(chat.run_id)
        .await
        .expect("the read answers")
        .expect("the chat's run");
    assert_eq!(row.status, RunStatus::Done, "the normal close stands");
    let steps = store
        .run_steps(chat.run_id)
        .await
        .expect("the read answers");
    assert_eq!(
        steps.iter().map(|step| step.status).collect::<Vec<_>>(),
        [StepStatus::Done],
        "and so does its step's"
    );
    ends_failed_then_ended(&sent(&mut rx), "past its close");
}

/// MOD-24 D4 leaves MOD-4 D165 alone: a promoted step's chat opened no run, so its panic closes
/// nothing; the step and its run stay as the promotion left them.
#[tokio::test]
async fn a_promoted_chat_that_panics_closes_nothing() {
    let (store, backend, mut runtime, agent_id) = panics_mid_turn().await;
    let run_before = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    let step_of = async |store: &MemStore| {
        store
            .run_steps(ids::RUN_1)
            .await
            .expect("the read answers")
            .into_iter()
            .find(|step| step.id == ids::STEP_PLAN)
            .expect("the fixture's step")
    };
    let step_before = step_of(&store).await;
    let active = store.active_runs(&scope()).await.expect("count");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let promotion = promoted(
        agent_id,
        OpeningPath::Handoff {
            text: "pick up where the step stopped".to_owned(),
            digest: "d-handoff".to_owned(),
        },
    );
    let Served::Start { task, .. } = runtime
        .attach_promoted(&backend, &tx, promote_addr(), promotion)
        .await
    else {
        panic!("a promotion over a registered row opens a session")
    };
    task.await;

    ends_failed_then_ended(&sent(&mut rx), "the adapter blew up mid-turn");
    let run_after = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    assert_eq!(run_after.status, run_before.status, "the run is untouched");
    assert_eq!(run_after.finished_at, run_before.finished_at);
    assert_eq!(
        step_of(&store).await.status,
        step_before.status,
        "so is the step"
    );
    assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
}

/// The registration probe answers at `UNSOLICITED`, where only a `BoxProbed` is rendered, so a
/// panic there is a report with `box_failed` set rather than a `Failed` the gate would drop.
#[tokio::test]
async fn a_registration_probe_that_panics_reports_box_failed() {
    let tmp = tempfile::tempdir().expect("temp box");
    let backend = Backend::memory(never_probed().await);
    let mut runtime = AgentRuntime::new(DriverFactory::production())
        .with_registration_probe()
        .with_probe_env(fake_env(tmp.path()), Arc::new(PanickingHardware));
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    let report = the_report(&sent(&mut rx));
    assert!(
        report
            .box_failed
            .as_deref()
            .is_some_and(|message| message.contains("the hardware read blew up")),
        "{report:?}"
    );
    assert!(
        report.status_line().contains("the hardware read blew up"),
        "the status line says so: {}",
        report.status_line()
    );
}
