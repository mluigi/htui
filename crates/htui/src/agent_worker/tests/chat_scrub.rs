//! The scrub of a chat's prompts and follow-ups (MOD-86).

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-86: a chat's text is scrubbed before it is sent (D5-D9)
// -----------------------------------------------------------------------------------------

/// A key the `github_token` rule refuses.
fn github_key() -> String {
    format!("ghp_{}", "A1b2".repeat(9))
}

/// A value seeded into the session's env, long enough to be masked.
const MASKED: &str = "hunter2-secret-value";

/// The text of the stream's local `prompt` frame.
fn prompt_frame_text(replies: &[ReplyEnvelope]) -> Option<&str> {
    replies.iter().find_map(|reply| match &reply.reply {
        StoreReply::Chat(ChatFrame::Event(envelope)) if reply.seq == 7 => match &envelope.event {
            DriverEvent::Other(other) if other.update == "prompt" => other.body["text"].as_str(),
            _ => None,
        },
        _ => None,
    })
}

/// The `text` of every `kind` row in `step`'s log.
async fn texts_of(store: &MemStore, step: StepId, kind: EventKind) -> Vec<String> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .filter(|row| row.kind == kind)
        .filter_map(|row| row.payload["text"].as_str().map(str::to_owned))
        .collect()
}

/// MOD-86 D6: a credential in a chat's opening refuses the chat before anything exists: no
/// step, no run, no driver start, and a `Failed` naming the section and the rule that never
/// carries the text (help's MOD-55 P2 shape).
#[tokio::test]
async fn a_chat_prompt_with_a_credential_is_refused_before_anything_is_minted() {
    let (store, backend, mut runtime, agent_id, slot) =
        fixture_with_spec_spy(Script::one_turn(vec![ends(StopReason::EndTurn)]), None).await;
    let before = store.active_runs(&scope()).await.expect("count");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(7, start(agent_id, &format!("use {}", github_key()))),
        )
        .await;

    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "chat_start");
            assert_eq!(
                message,
                "not sent: the prompt matches the github_token rule"
            );
            assert!(!message.contains("ghp_"), "the key leaked: {message}");
        }
        other => panic!("a key is refused before the start: {other:?}"),
    }
    assert!(runtime.steps().is_empty(), "no step: {:?}", runtime.steps());
    assert!(runtime.live_steps().is_empty());
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "no run was minted"
    );
    assert!(
        slot.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none(),
        "no driver was started"
    );
    drop(tx);
    assert!(rx.recv().await.is_none(), "nothing else is sent");
}

/// MOD-86 D6, D7: what the driver opens with is the masked prompt, and the `prompt` row and
/// the tab's local `prompt` frame carry the same masked copy.
#[tokio::test]
async fn the_chat_driver_is_sent_the_masked_prompt() {
    let (store, backend, runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        Vec::new(),
    )
    .await;
    let mut runtime = runtime.with_session_env(BTreeMap::from([(
        "HTUI_TEST_SECRET".to_owned(),
        MASKED.to_owned(),
    )]));

    let (step_id, replies) = run(
        &mut runtime,
        &backend,
        start(agent_id, &format!("use {MASKED}")),
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start");
    assert_eq!(starts[0].1, "use [REDACTED]");
    assert_eq!(
        texts_of(&store, step_id, EventKind::Prompt).await,
        ["use [REDACTED]"]
    );
    assert_eq!(prompt_frame_text(&replies), Some("use [REDACTED]"));
    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    assert!(
        !format!("{log:?}{replies:?}").contains(MASKED),
        "nothing carries the secret"
    );
}

/// MOD-86 D8: a follow-up is masked before it is sent; the driver, the `follow_up` row and
/// the reply frame all carry the masked copy.
#[tokio::test]
async fn a_follow_up_is_masked_before_it_is_sent() {
    let (store, backend, runtime, agent_id, _starts, sends) =
        fixture_with_send_log(Script::turns(vec![
            vec![ends(StopReason::EndTurn)],
            vec![ends(StopReason::EndTurn)],
        ]))
        .await;
    let mut runtime = runtime.with_session_env(BTreeMap::from([(
        "HTUI_TEST_SECRET".to_owned(),
        MASKED.to_owned(),
    )]));
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };

    let replies = converse(
        &mut runtime,
        &backend,
        (tx, rx),
        task,
        vec![
            vec![send_at(8, step_id, &format!("use {MASKED}"))],
            vec![cancel_at(9, step_id)],
        ],
    )
    .await;

    assert_eq!(sends_of(&sends), ["use [REDACTED]"]);
    assert_eq!(
        texts_of(&store, step_id, EventKind::FollowUp).await,
        ["use [REDACTED]"]
    );
    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [reply] if follow_up_text(reply) == Some("use [REDACTED]")
        ),
        "{replies:?}"
    );
    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    assert!(
        !format!("{log:?}{replies:?}").contains(MASKED),
        "nothing carries the secret"
    );
}

/// MOD-86 D5, D8: a follow-up that does not scrub clean is refused at its own address with
/// the section and the rule: nothing is sent, recorded or framed, the chat goes on, and the
/// next clean follow-up is sent as usual.
#[tokio::test]
async fn a_refused_follow_up_is_not_sent_and_the_chat_goes_on() {
    let (store, backend, mut runtime, agent_id, _starts, sends) =
        fixture_with_send_log(Script::turns(vec![
            vec![ends(StopReason::EndTurn)],
            vec![ends(StopReason::EndTurn)],
        ]))
        .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };

    let replies = converse(
        &mut runtime,
        &backend,
        (tx, rx),
        task,
        vec![
            vec![
                send_at(8, step_id, &format!("use {}", github_key())),
                send_at(9, step_id, "clean"),
            ],
            vec![cancel_at(10, step_id)],
        ],
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Failed { request: "chat_send", message }]
                if message == "not sent: the follow-up matches the github_token rule"
        ),
        "{replies:?}"
    );
    assert!(
        !format!("{replies:?}").contains("ghp_"),
        "no reply carries the key"
    );
    assert_eq!(sends_of(&sends), ["clean"]);
    assert_eq!(
        texts_of(&store, step_id, EventKind::FollowUp).await,
        ["clean"]
    );
    assert!(
        matches!(
            at_seq(&replies, 9).as_slice(),
            [reply] if follow_up_text(reply) == Some("clean")
        ),
        "{replies:?}"
    );
    assert!(
        matches!(
            at_seq(&replies, 10).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "{replies:?}"
    );
    assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
}

/// MOD-86 D7, D9: a promoted step's opening that does not scrub clean fails the promotion
/// before any driver starts: the stream is the refusal and the failure, the step's log is
/// its tail, and the engine's run is untouched.
#[tokio::test]
async fn a_promoted_opening_with_a_credential_is_refused() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        Vec::new(),
    )
    .await;
    let tail = kinds_of(&store, ids::STEP_PLAN).await;
    let run_before = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");

    // Bounded: an opening that wrongly starts opens a chat nobody ends.
    let replies = tokio::time::timeout(
        Duration::from_secs(30),
        attach_and_await(
            &mut runtime,
            &backend,
            promoted(
                agent_id,
                OpeningPath::Handoff {
                    text: format!("use {}", github_key()),
                    digest: "d-handoff".to_owned(),
                },
            ),
        ),
    )
    .await
    .expect("the promotion fails without a session");

    let sentence = "not sent: the opening matches the github_token rule";
    assert!(
        matches!(
            replies.iter().map(|reply| &reply.reply).collect::<Vec<_>>().as_slice(),
            [
                StoreReply::Failed { request, message },
                StoreReply::Chat(ChatFrame::Failed { message: streamed }),
            ] if *request == PROMOTE_STEP && message == sentence && streamed == sentence
        ),
        "{replies:?}"
    );
    assert!(starts_of(&starts).is_empty(), "no driver started");
    assert_eq!(
        kinds_of(&store, ids::STEP_PLAN).await,
        tail,
        "nothing written"
    );
    let run_after = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    assert_eq!(run_after.status, run_before.status, "the run is untouched");
}

/// MOD-86 D7: a failed resume's handoff that does not scrub clean fails the chat before the
/// second start, after the `resume_failed` notice (MOD-37 H-7: the resume did fail).
#[tokio::test]
async fn a_handoff_with_a_credential_fails_the_chat_after_the_notice() {
    let (store, backend, mut runtime, agent_id, starts) = fixture_with_failing_starts(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        vec![DriverError::Transport("gone".to_owned())],
    )
    .await;
    let tail_len = kinds_of(&store, ids::STEP_PLAN).await.len();
    let path = OpeningPath::Resume {
        session_ref: AgentSessionRef::new("banner-1"),
        text: htui_orch::promote::RESUME_OPENING.to_owned(),
        fallback: Some(htui_orch::HandoffText {
            text: format!("use {}", github_key()),
            digest: "d".to_owned(),
        }),
    };

    // Bounded: a handoff that wrongly starts opens a chat nobody ends.
    let replies = tokio::time::timeout(
        Duration::from_secs(30),
        attach_and_await(&mut runtime, &backend, promoted(agent_id, path)),
    )
    .await
    .expect("the chat fails without a second session");

    assert_eq!(starts_of(&starts).len(), 1, "the resume only");
    let reported = replies
        .iter()
        .position(is_resume_failed_frame)
        .unwrap_or_else(|| panic!("the tab hears the notice: {replies:?}"));
    let refused = replies
        .iter()
        .position(|reply| {
            matches!(&reply.reply, StoreReply::Failed { request, message }
                if *request == PROMOTE_STEP
                    && message == "not sent: the handoff matches the github_token rule")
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
    assert!(
        !format!("{replies:?}").contains("ghp_"),
        "no reply carries the key"
    );
    let kinds = kinds_of(&store, ids::STEP_PLAN).await;
    assert_eq!(kinds.len(), tail_len + 1, "the notice and nothing else");
    assert!(!kinds.contains(&EventKind::FollowUp), "no opening recorded");
    assert_eq!(
        opening_of(&store, ids::STEP_PLAN).await,
        Some(StepOpening::ResumeFailed)
    );
}
