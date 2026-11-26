//! A promoted graph step: attach, resume, fallback and handoff.

use super::*;

/// Blueprint D192, R-48: a CLI step with a `session_started` banner is resumed — the spec the
/// driver starts carries the banner's session ref, the step's own id and the step's trees —
/// and the chat records against that step, past its log.
#[tokio::test]
async fn attach_promoted_resumes_a_cli_step_with_its_banner() {
    let (store, backend, mut runtime, agent_id, spec) =
        fixture_with_spec_spy(Script::one_turn(vec![ends(StopReason::EndTurn)]), None).await;
    let tail = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("the fixture's step has a log");
    let promotion = promoted(
        agent_id,
        OpeningPath::Resume {
            session_ref: AgentSessionRef::new("banner-1"),
            text: htui_orch::promote::RESUME_OPENING.to_owned(),
            fallback: Some(htui_orch::HandoffText {
                text: "the handoff".to_owned(),
                digest: "d".to_owned(),
            }),
        },
    );

    let replies = attach_and_end(&mut runtime, &backend, promotion, async |_| {}).await;

    let seen = spec
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .expect("the driver was started");
    assert_eq!(seen.resume, Some(AgentSessionRef::new("banner-1")));
    assert_eq!(seen.step_id, ids::STEP_PLAN, "the step keeps its id");
    assert_eq!(seen.cwd, std::env::temp_dir());
    assert_eq!(
        seen.extra_dirs,
        vec![std::env::temp_dir().join("second-tree")]
    );
    assert!(
        matches!(replies[0].reply, StoreReply::ChatAccepted { step_id, .. } if step_id == ids::STEP_PLAN)
            && replies[0].seq == 7,
        "the promotion's own address hears the acceptance: {:?}",
        replies[0]
    );

    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("a log");
    let follow_up = log
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("the opening is recorded");
    let last = tail.iter().map(|row| row.seq).max().expect("a tail");
    assert_eq!(
        follow_up.seq,
        last + 1,
        "the log continues past its last row"
    );
    assert_eq!(follow_up.turn, 1, "the opening opens the step's next turn");
    assert_eq!(
        follow_up.payload.get("text").and_then(Value::as_str),
        Some(htui_orch::promote::RESUME_OPENING)
    );
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::Resumed),
        "a resume that started is recorded as one (MOD-37 M5)"
    );
    assert!(
        !log.iter().any(is_resume_failed),
        "and no `resume_failed` row is written: {log:?}"
    );
}

/// Whether `row` is `htui`'s `resume_failed` notice.
fn is_resume_failed(row: &SessionEvent) -> bool {
    row.kind == EventKind::Other
        && row.payload.get("update").and_then(Value::as_str)
            == Some(htui_agent::event::RESUME_FAILED)
}

/// Whether `reply` is the tab's copy of a `follow_up` row.
fn is_follow_up_frame(reply: &ReplyEnvelope) -> bool {
    matches!(
        &reply.reply,
        StoreReply::Chat(ChatFrame::Event(envelope))
            if matches!(&envelope.event, DriverEvent::Other(other) if other.update == "follow_up")
    )
}

/// MOD-37 M5: the opening a resume would try, with its handoff fallback.
fn resume_path() -> OpeningPath {
    OpeningPath::Resume {
        session_ref: AgentSessionRef::new("banner-1"),
        text: htui_orch::promote::RESUME_OPENING.to_owned(),
        fallback: Some(htui_orch::HandoffText {
            text: "HANDOFF TEXT".to_owned(),
            digest: "d".to_owned(),
        }),
    }
}

/// MOD-37 review M-1: a resume whose handoff the engine could not build.
fn resume_path_without_fallback() -> OpeningPath {
    OpeningPath::Resume {
        session_ref: AgentSessionRef::new("banner-1"),
        text: htui_orch::promote::RESUME_OPENING.to_owned(),
        fallback: None,
    }
}

/// MOD-37 M5 (a): a handoff opening starts once, with no resume, and records `handoff`.
#[tokio::test]
async fn a_handoff_promotion_records_handoff() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        Vec::new(),
    )
    .await;
    let promotion = promoted(
        agent_id,
        OpeningPath::Handoff {
            text: "pick up where the step stopped".to_owned(),
            digest: "d-handoff".to_owned(),
        },
    );

    let replies = attach_and_end(&mut runtime, &backend, promotion, async |_| {}).await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start: {starts:?}");
    assert_eq!(starts[0].0.resume, None, "a handoff resumes nothing");
    assert!(
        !replies.iter().any(is_resume_failed_frame),
        "no notice: {replies:?}"
    );
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::Handoff)
    );
}

/// MOD-37 M5 (c): a resume that fails is reported, then the chat opens with the handoff in
/// the same bind. The notice is `htui`'s `other` row in the step's current turn, the handoff
/// is the next turn's `follow_up`, and the tab hears the notice after the acceptance and
/// before the opening.
#[tokio::test]
async fn a_failed_resume_reports_then_opens_the_handoff() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        vec![DriverError::Transport(
            "session/load failed: no such session".to_owned(),
        )],
    )
    .await;
    let tail = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("the fixture's step has a log");
    let last_seq = tail.iter().map(|row| row.seq).max().expect("a tail");
    let last_turn = tail.iter().map(|row| row.turn).max().expect("a tail");

    let replies = attach_and_end(
        &mut runtime,
        &backend,
        promoted(agent_id, resume_path()),
        async |_| {},
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 2, "the resume, then the handoff: {starts:?}");
    let (first, first_prompt) = &starts[0];
    let (second, second_prompt) = &starts[1];
    assert_eq!(first.resume, Some(AgentSessionRef::new("banner-1")));
    assert_eq!(first_prompt, htui_orch::promote::RESUME_OPENING);
    assert_eq!(second.resume, None, "the fallback resumes nothing");
    assert_eq!(second_prompt, "HANDOFF TEXT");
    assert_eq!(second.step_id, first.step_id, "the same step");
    assert_eq!(second.cwd, first.cwd, "in the same tree");
    assert_eq!(second.extra_dirs, first.extra_dirs);

    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("a log");
    let past: Vec<&SessionEvent> = log.iter().filter(|row| row.seq > last_seq).collect();
    assert!(past.len() >= 2, "the notice and the opening: {past:?}");
    let notice = past[0];
    assert!(
        is_resume_failed(notice),
        "the notice comes first: {notice:?}"
    );
    assert_eq!(
        (notice.seq, notice.turn),
        (last_seq + 1, last_turn),
        "in the step's current turn"
    );
    assert_eq!(notice.role, EventRole::Htui, "`htui` authors the notice");
    let body = notice.payload.get("body").expect("a body");
    assert_eq!(body.get("session_id"), Some(&json!("banner-1")));
    assert!(
        body.get("reason")
            .and_then(Value::as_str)
            .is_some_and(|reason| reason.contains("no such session")),
        "the reason quotes the failure: {body}"
    );
    assert_eq!(
        body.get("note").and_then(Value::as_str),
        Some(htui_orch::promote::CONTEXT_NOT_CARRIED)
    );
    let follow_up = past[1];
    assert_eq!(follow_up.kind, EventKind::FollowUp);
    assert_eq!(
        (follow_up.seq, follow_up.turn),
        (last_seq + 2, last_turn + 1),
        "the handoff opens the next turn"
    );
    assert_eq!(
        follow_up.payload.get("text").and_then(Value::as_str),
        Some("HANDOFF TEXT")
    );
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::ResumeFailed)
    );

    let accepted = replies
        .iter()
        .position(|reply| matches!(reply.reply, StoreReply::ChatAccepted { .. }) && reply.seq == 7)
        .unwrap_or_else(|| panic!("the chat was accepted: {replies:?}"));
    let reported = replies
        .iter()
        .position(is_resume_failed_frame)
        .unwrap_or_else(|| panic!("the tab hears the notice: {replies:?}"));
    let opened = replies
        .iter()
        .position(is_follow_up_frame)
        .unwrap_or_else(|| panic!("the tab hears the opening: {replies:?}"));
    assert!(
        accepted < reported && reported < opened,
        "acceptance, notice, opening: {replies:?}"
    );
    assert!(
        !replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::Failed { .. })),
        "nothing failed: {replies:?}"
    );
}

/// MOD-37 M5 (d): a fallback whose own start fails fails the chat as before, after the notice.
/// The step keeps `resume_failed` and its notice row, and has no opening.
#[tokio::test]
async fn a_failed_resume_whose_handoff_fails_too_fails_the_chat() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        vec![
            DriverError::Transport("a".to_owned()),
            DriverError::Transport("second refusal".to_owned()),
        ],
    )
    .await;
    let tail_len = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("the fixture's step has a log")
        .len();

    let replies = attach_and_await(&mut runtime, &backend, promoted(agent_id, resume_path())).await;

    assert_eq!(starts_of(&starts).len(), 2, "the resume, then the handoff");
    let reported = replies
        .iter()
        .position(is_resume_failed_frame)
        .unwrap_or_else(|| panic!("the tab hears the notice: {replies:?}"));
    let refused = replies
        .iter()
        .position(|reply| {
            matches!(&reply.reply, StoreReply::Failed { request, message }
                if *request == PROMOTE_STEP && message.contains("second refusal"))
        })
        .unwrap_or_else(|| panic!("the promotion is refused: {replies:?}"));
    let ended = replies
        .iter()
        .position(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Failed { .. })))
        .unwrap_or_else(|| panic!("the chat failed: {replies:?}"));
    assert!(
        reported < refused && refused < ended,
        "notice, refusal, failure: {replies:?}"
    );

    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("a log");
    assert_eq!(
        log.len(),
        tail_len + 1,
        "the notice and nothing else: {log:?}"
    );
    assert!(log.iter().any(is_resume_failed));
    assert!(
        !log.iter().any(|row| row.kind == EventKind::FollowUp),
        "no opening was recorded"
    );
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::ResumeFailed)
    );
}

/// MOD-37 review L-1: the tab's `resume_failed` frame is the row the recorder wrote, scrubbed,
/// never the raw notice. The failure reason quotes a secret from the spec's env (the one the
/// chat's scrubber masks); neither the stored row nor the frame carries it. Driven through
/// [`run_chat`] itself, because a promotion's spec carries no env until MOD-10.
#[tokio::test]
async fn the_resume_failed_frame_is_the_scrubbed_row() {
    const SECRET: &str = "hunter2-env-secret-value";
    let (store, backend, runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        vec![
            DriverError::Transport(format!("session/load failed: token {SECRET} rejected")),
            DriverError::Transport("second refusal".to_owned()),
        ],
    )
    .await;
    let agent = fake_row(agent_id);
    let driver = runtime
        .factory
        .driver_for(&agent, None)
        .expect("the fake row builds a driver");
    let writer = backend.writer().expect("a memory backend writes");
    let tail = writer
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("the fixture's step has a log");
    let tail_len = tail.len();
    let box_id = registered_box(&backend).await.expect("the box registers");
    let settings = AgentSettings::default();
    let session_ref = AgentSessionRef::new("banner-1");
    let spec = SessionSpec {
        agent_id,
        step_id: ids::STEP_PLAN,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        env: BTreeMap::from([("API_TOKEN".to_owned(), SECRET.to_owned())]),
        model: None,
        tools: ToolExposure::default(),
        mcp: Vec::new(),
        permission: settings.permission.clone(),
        retain_raw: false,
        resume: Some(session_ref.clone()),
        budget_micros: None,
        prompt: None,
        place: None,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_commands_tx, commands) = mpsc::unbounded_channel();
    let caps = driver.caps();
    run_chat(ChatArgs {
        driver,
        writer,
        binding: ChatBinding::Promoted {
            step_id: ids::STEP_PLAN,
            tail,
            fallback: Some(ResumeFallback {
                session_ref,
                handoff: "HANDOFF TEXT".to_owned(),
            }),
        },
        spec,
        prompt: htui_orch::promote::RESUME_OPENING.to_owned(),
        policy: settings.permission,
        caps,
        commands,
        frames: Frames::new(tx, promote_addr()),
        grace: Duration::from_millis(0),
        reprobe: None,
        project_caps: project_caps_for(
            ids::PROJECT_HTUI,
            backend
                .project_settings(ids::PROJECT_HTUI)
                .await
                .expect("the settings read"),
        )
        .expect("the demo project's caps"),
        quota_latch: quota_latch_for(&agent, box_id, settings.quota.source),
        lease: None,
        mode: ChatMode::Conversation,
        secrets: None,
    })
    .await;
    let mut replies = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        replies.push(reply);
    }

    assert_eq!(starts_of(&starts).len(), 2, "the resume, then the handoff");
    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("a log");
    assert_eq!(log.len(), tail_len + 1, "the notice: {log:?}");
    let row = log
        .iter()
        .find(|row| is_resume_failed(row))
        .expect("the notice row");
    assert!(
        !row.payload.to_string().contains(SECRET),
        "the row is scrubbed: {row:?}"
    );
    let frame = replies
        .iter()
        .find(|reply| is_resume_failed_frame(reply))
        .unwrap_or_else(|| panic!("the tab hears the notice: {replies:?}"));
    assert!(
        !format!("{frame:?}").contains(SECRET),
        "the frame is scrubbed: {frame:?}"
    );
    let StoreReply::Chat(ChatFrame::Event(envelope)) = &frame.reply else {
        panic!("an event frame: {frame:?}");
    };
    assert_eq!(
        htui_agent::replay::envelope_from_row(row)
            .expect("the notice replays")
            .event,
        envelope.event,
        "the frame is the row the tab would replay"
    );
}

/// MOD-37 review L-2: the two wire failures, `Transport` and `Closed`, fall back: two starts,
/// the notice row and frame, and `resume_failed`.
#[tokio::test]
async fn a_resume_that_fails_on_the_wire_falls_back() {
    for failure in [
        DriverError::Transport("session/load failed: gone".to_owned()),
        DriverError::Closed,
    ] {
        let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
            Script::one_turn(vec![ends(StopReason::EndTurn)]),
            vec![failure.clone()],
        )
        .await;

        let replies = attach_and_end(
            &mut runtime,
            &backend,
            promoted(agent_id, resume_path()),
            async |_| {},
        )
        .await;

        assert_eq!(starts_of(&starts).len(), 2, "{failure:?}: two starts");
        assert!(
            replies.iter().any(is_resume_failed_frame),
            "{failure:?}: the notice: {replies:?}"
        );
        let log = store
            .step_events(ids::STEP_PLAN)
            .await
            .expect("the log reads")
            .expect("a log");
        assert!(log.iter().any(is_resume_failed), "{failure:?}: the row");
        assert_eq!(
            opening_of(&store, ids::STEP_PLAN).await,
            Some(StepOpening::ResumeFailed),
            "{failure:?}"
        );
    }
}

/// A `tracing` writer into a shared buffer, for a case that asserts a line was logged.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

/// MOD-37 review N-4: `run_step.opening` is a label. A write of it that fails is logged and the
/// chat goes on, whether the resume started (`resumed`) or fell back (`resume_failed`).
#[tokio::test]
async fn a_failing_opening_write_is_logged_and_the_chat_goes_on() {
    for failures in [
        Vec::new(),
        vec![DriverError::Transport(
            "session/load failed: gone".to_owned(),
        )],
    ] {
        let (store, backend, mut runtime, agent_id, _) = fixture_with_failing_starts(
            Script::one_turn(vec![ends(StopReason::EndTurn)]),
            failures.clone(),
        )
        .await;
        store.set_fault(htui_core::store::mem::MemFault::RecordOpening, true);
        let logs = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer({
                let logs = logs.clone();
                move || logs.clone()
            })
            .with_ansi(false)
            .finish();
        let replies = {
            let _guard = tracing::subscriber::set_default(subscriber);
            attach_and_end(
                &mut runtime,
                &backend,
                promoted(agent_id, resume_path()),
                async |_| {},
            )
            .await
        };

        assert!(
            replies
                .iter()
                .any(|reply| matches!(reply.reply, StoreReply::ChatAccepted { .. })),
            "{failures:?}: the chat opens: {replies:?}"
        );
        assert!(
            !replies.iter().any(|reply| matches!(
                reply.reply,
                StoreReply::Failed { .. } | StoreReply::Chat(ChatFrame::Failed { .. })
            )),
            "{failures:?}: nothing failed: {replies:?}"
        );
        let log = store
            .step_events(ids::STEP_PLAN)
            .await
            .expect("the log reads")
            .expect("a log");
        assert!(
            log.iter().any(|row| row.kind == EventKind::FollowUp),
            "{failures:?}: the opening is recorded"
        );
        assert_eq!(
            opening_of(&store, ids::STEP_PLAN).await,
            None,
            "{failures:?}: the label did not land"
        );
        assert!(
            logs.text()
                .contains("the chat's opening could not be recorded"),
            "{failures:?}: the failure is logged: {}",
            logs.text()
        );
    }
}

/// MOD-37 review M-1: a resume with no fallback that starts is still recorded as `resumed`:
/// the label is the opening's, not the fallback's.
#[tokio::test]
async fn a_resume_with_no_fallback_that_starts_records_resumed() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        Vec::new(),
    )
    .await;

    let replies = attach_and_end(
        &mut runtime,
        &backend,
        promoted(agent_id, resume_path_without_fallback()),
        async |_| {},
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start: {starts:?}");
    assert_eq!(starts[0].0.resume, Some(AgentSessionRef::new("banner-1")));
    assert!(
        !replies.iter().any(is_resume_failed_frame),
        "no notice: {replies:?}"
    );
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::Resumed)
    );
}

/// MOD-37 review M-1: a resume with no fallback whose start fails fails the chat as before M5:
/// one start, the refusal, no `resume_failed` row (there is no handoff to label) and no
/// opening, since nothing opened (H-8).
#[tokio::test]
async fn a_failed_resume_with_no_fallback_fails_the_chat() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        vec![DriverError::Transport(
            "session/resume failed: no such session".to_owned(),
        )],
    )
    .await;
    let tail_len = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("the fixture's step has a log")
        .len();

    let replies = attach_and_await(
        &mut runtime,
        &backend,
        promoted(agent_id, resume_path_without_fallback()),
    )
    .await;

    assert_eq!(starts_of(&starts).len(), 1, "one start");
    assert!(
        replies.iter().any(|reply| matches!(
            &reply.reply,
            StoreReply::Failed { request, message }
                if *request == PROMOTE_STEP && message.contains("no such session")
        )),
        "the promotion is refused: {replies:?}"
    );
    assert!(
        !replies.iter().any(is_resume_failed_frame),
        "no notice: {replies:?}"
    );
    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("the log reads")
        .expect("a log");
    assert_eq!(log.len(), tail_len, "nothing is written: {log:?}");
    assert_eq!(opening_of(&store, ids::STEP_PLAN).await, None, "no opening");
}

/// MOD-37 M5 (e, A-2, A-5), review L-2: only a wire failure falls back. A resume whose adapter
/// cannot run at all, that the transport cannot do, that was cancelled, or whose own write or
/// scrub failed does not: the handoff would fail the same way, or the failure is not the
/// resume's. One start, the failure as before, no notice, no opening.
#[tokio::test]
async fn a_resume_that_cannot_spawn_does_not_fall_back() {
    for failure in [
        DriverError::Spawn("gone".to_owned()),
        DriverError::Unresolved("node".to_owned()),
        DriverError::UnknownAdapter("nope".to_owned()),
        DriverError::Unsupported("resume"),
        DriverError::Cancelled,
        DriverError::Store(StoreError::Backend("the write failed".to_owned())),
        DriverError::Scrub(htui_core::scrub::Unmasked {
            path: "/payload".to_owned(),
            rule: "anthropic_api_key",
        }),
    ] {
        let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
            Script::one_turn(vec![ends(StopReason::EndTurn)]),
            vec![failure.clone()],
        )
        .await;

        // Bounded: a fallback that wrongly starts opens a chat nobody ends.
        let replies = tokio::time::timeout(
            Duration::from_secs(30),
            attach_and_await(&mut runtime, &backend, promoted(agent_id, resume_path())),
        )
        .await
        .unwrap_or_else(|_| panic!("{failure:?}: a second session opened and never ended"));

        assert_eq!(starts_of(&starts).len(), 1, "{failure:?}: one start");
        assert!(
            replies.iter().any(|reply| matches!(
                &reply.reply,
                StoreReply::Failed { request, .. } if *request == PROMOTE_STEP
            )),
            "{failure:?}: the promotion is refused: {replies:?}"
        );
        assert!(
            !replies.iter().any(is_resume_failed_frame),
            "{failure:?}: no notice: {replies:?}"
        );
        let log = store
            .step_events(ids::STEP_PLAN)
            .await
            .expect("the log reads")
            .expect("a log");
        assert!(
            !log.iter().any(is_resume_failed),
            "{failure:?}: no notice row"
        );
        assert_eq!(
            opening_of(&store, ids::STEP_PLAN).await,
            None,
            "{failure:?}: no opening"
        );
    }
}

/// Blueprint D205: a promoted session neither mints a `run(kind='chat')` nor closes one — the
/// step and its run are the engine's, and stay as the promotion left them.
#[tokio::test]
async fn a_promoted_chat_never_closes_a_run() {
    let (store, backend, mut runtime, agent_id) =
        fixture(Script::one_turn(vec![ends(StopReason::EndTurn)])).await;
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

    let promotion = promoted(
        agent_id,
        OpeningPath::Handoff {
            text: "pick up where the step stopped".to_owned(),
            digest: "d-handoff".to_owned(),
        },
    );
    let replies = attach_and_end(&mut runtime, &backend, promotion, async |_| {
        assert_eq!(
            store.active_runs(&scope()).await.expect("count"),
            active,
            "no chat run is minted for a promoted step"
        );
    })
    .await;
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended { .. }))
        ),
        "the session ended: {replies:?}"
    );

    let run_after = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    assert_eq!(run_after.status, run_before.status, "the run is untouched");
    assert_eq!(run_after.finished_at, run_before.finished_at);
    let step_after = step_of(&store).await;
    assert_eq!(step_after.status, step_before.status, "so is the step");
    assert_eq!(
        step_after.prompt_digest, step_before.prompt_digest,
        "and the step's prompt digest is the original prompt's"
    );
    assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
}

/// Blueprint D206 (F-H): a chat whose task has ended is not live, even while the runtime still
/// holds its entry — `caps` answers until the next `serve` sweeps it, `live_steps` does not.
#[tokio::test]
async fn live_steps_drops_an_ended_chat() {
    let (_store, backend, mut runtime, agent_id) =
        fixture(Script::one_turn(vec![ends(StopReason::EndTurn)])).await;
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    assert_eq!(
        runtime.live_steps(),
        vec![step_id],
        "a started chat is live"
    );

    end_after_turn(&mut runtime, &backend, (tx, rx), step_id, task).await;

    assert!(
        runtime.caps(step_id).is_some(),
        "the ended chat's entry is still held until the next serve"
    );
    assert!(
        runtime.live_steps().is_empty(),
        "but its command channel is closed, so it is not live"
    );
}
