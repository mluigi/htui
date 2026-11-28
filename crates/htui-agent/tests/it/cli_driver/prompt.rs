//! Permission prompts bridged from the CLI: requests, answers, cancel and ordering.

use super::*;

// ---------------------------------------------------------------------------------------------
// MOD-11 D18: the permission bridge
// ---------------------------------------------------------------------------------------------

/// The probe's prompt call for [`TOOL_USE_ID`], or one with no id when `id` is `None`.
#[cfg(unix)]
fn prompt_call(id: Option<&str>) -> PromptCall {
    PromptCall {
        tool_name: "mcp__htui__hello".to_owned(),
        input: json!({}),
        tool_use_id: id.map(str::to_owned),
    }
}

/// The request the session announces for a prompt whose id is `request_id`.
#[cfg(unix)]
fn prompt_request(request_id: &str, tool_call_id: Option<&str>) -> DriverEvent {
    DriverEvent::PermissionRequest(PermissionRequestEvent {
        request_id: PermissionRequestId::new(request_id),
        tool_call_id: tool_call_id.map(str::to_owned),
        options: vec![
            PermissionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: "reject".to_owned(),
                label: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    })
}

/// A session over [`PROMPT_SCRIPT`] with a prompt port, pulled up to its announced tool call; the
/// tool end of the bridge and the script's go-file come back with it.
#[cfg(unix)]
async fn prompting(dir: &Path) -> (Box<dyn AgentSession>, PromptAsk, PathBuf) {
    prompting_over(dir, PROMPT_SCRIPT).await
}

/// [`prompting`] over `body` rather than [`PROMPT_SCRIPT`].
#[cfg(unix)]
async fn prompting_over(dir: &Path, body: &str) -> (Box<dyn AgentSession>, PromptAsk, PathBuf) {
    let scripted = scripted(dir, body);
    let (port, ask) = bridge();
    let mut spec = spec(dir.to_path_buf());
    spec.prompt = Some(port.clone());
    let mut session = start_with(&scripted.row, spec).await;
    assert!(
        port.take().is_none(),
        "H-17: the transport took the receiver; a clone gets no second stream"
    );
    let _banner = next(&mut session, "the banner").await;
    let call = next(&mut session, "the gated call").await;
    assert!(
        matches!(&call, DriverEvent::ToolCall(call) if call.tool_call_id == TOOL_USE_ID),
        "{call:?}"
    );
    (session, ask, dir.join("go"))
}

/// Asks `call` on its own task, as the MCP tool does while the session runs.
#[cfg(unix)]
fn asking(
    ask: &PromptAsk,
    call: PromptCall,
) -> tokio::task::JoinHandle<Result<PromptVerdict, PromptClosed>> {
    let ask = ask.clone();
    htui_agent::contained::spawn(async move { ask.ask(call).await })
}

/// The verdict an asking task got, within the window.
#[cfg(unix)]
async fn verdict(
    task: tokio::task::JoinHandle<Result<PromptVerdict, PromptClosed>>,
) -> Result<PromptVerdict, PromptClosed> {
    tokio::time::timeout(EVENT_WINDOW, task)
        .await
        .expect("the ask resolved within the window")
        .expect("the asking task did not panic")
}

#[tokio::test]
#[cfg(unix)]
async fn a_prompt_request_becomes_a_permission_request_event() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, _go) = prompting(tmp.path()).await;

    let first = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    assert_eq!(
        next(&mut session, "the first prompt").await,
        prompt_request(TOOL_USE_ID, Some(TOOL_USE_ID)),
        "the CLI's tool-use id is the request id, and the call it gates"
    );

    let second = asking(&ask, prompt_call(None));
    let minted = next(&mut session, "the second prompt").await;
    let DriverEvent::PermissionRequest(request) = &minted else {
        panic!("a prompt is a permission request: {minted:?}")
    };
    assert!(
        request.request_id.as_str().starts_with("prompt-"),
        "no tool-use id, a minted request id: {minted:?}"
    );
    assert_eq!(
        minted,
        prompt_request(request.request_id.as_str(), None),
        "the same two options, no call named"
    );
    assert!(
        !first.is_finished() && !second.is_finished(),
        "both asks wait for an answer"
    );

    session.cancel(Duration::ZERO).await.expect("cancel");
    for task in [first, second] {
        assert!(matches!(
            verdict(task).await,
            Ok(PromptVerdict::Deny { .. })
        ));
    }
}

#[tokio::test]
#[cfg(unix)]
async fn answering_allow_completes_the_prompt_with_allow() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, go) = prompting(tmp.path()).await;

    let task = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    let _request = next(&mut session, "the prompt").await;
    session
        .answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("allow".to_owned()),
        )
        .await
        .expect("a parked prompt is answerable");
    assert_eq!(verdict(task).await, Ok(PromptVerdict::Allow));

    let again = session
        .answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("allow".to_owned()),
        )
        .await;
    assert!(
        matches!(&again, Err(DriverError::Transport(why)) if why.contains("no parked")),
        "an answered prompt is no longer parked: {again:?}"
    );

    std::fs::write(&go, b"").expect("go");
    let rest = drain(&mut session).await;
    assert!(
        matches!(rest.last(), Some(DriverEvent::Done(done)) if done.stop_reason == StopReason::EndTurn),
        "{rest:?}"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn answering_reject_completes_it_with_deny() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, _go) = prompting(tmp.path()).await;

    let rejected = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    let _request = next(&mut session, "the first prompt").await;
    session
        .answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("reject".to_owned()),
        )
        .await
        .expect("a parked prompt is answerable");
    assert_eq!(
        verdict(rejected).await,
        Ok(PromptVerdict::Deny {
            message: "denied in htui".to_owned()
        })
    );

    let cancelled = asking(&ask, prompt_call(Some("toolu_second")));
    let _request = next(&mut session, "the second prompt").await;
    session
        .answer_permission(
            PermissionRequestId::new("toolu_second"),
            PermissionAnswer::Cancelled,
        )
        .await
        .expect("a parked prompt is answerable");
    assert_eq!(
        verdict(cancelled).await,
        Ok(PromptVerdict::Deny {
            message: "the session was cancelled".to_owned()
        })
    );

    session.cancel(Duration::ZERO).await.expect("cancel");
}

#[tokio::test]
#[cfg(unix)]
async fn a_cancel_denies_every_pending_prompt() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, _go) = prompting(tmp.path()).await;

    let first = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    let _request = next(&mut session, "the first prompt").await;
    let second = asking(&ask, prompt_call(None));
    let _request = next(&mut session, "the second prompt").await;

    session.cancel(Duration::ZERO).await.expect("cancel");
    for task in [first, second] {
        assert_eq!(
            verdict(task).await,
            Ok(PromptVerdict::Deny {
                message: "the session was cancelled".to_owned()
            })
        );
    }
    assert_eq!(
        ask.ask(prompt_call(None)).await,
        Err(PromptClosed),
        "nobody is left to ask"
    );
}

/// D18 dedup: the terminal `result` repeats a prompt-denied call in `permission_denials[]`; the
/// prompt's own answer already settled it, so the replay adds no `permission_answer`.
#[tokio::test]
#[cfg(unix)]
async fn a_prompt_denial_is_reported_once() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, go) = prompting(tmp.path()).await;

    let task = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    let _request = next(&mut session, "the prompt").await;
    session
        .answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("reject".to_owned()),
        )
        .await
        .expect("a parked prompt is answerable");
    assert!(matches!(
        verdict(task).await,
        Ok(PromptVerdict::Deny { .. })
    ));

    std::fs::write(&go, b"").expect("go");
    let rest = drain(&mut session).await;
    assert!(
        !rest
            .iter()
            .any(|event| matches!(event, DriverEvent::PermissionAnswer(_))),
        "the answered prompt is not reported again: {rest:?}"
    );
    assert!(
        matches!(rest.last(), Some(DriverEvent::Done(_))),
        "{rest:?}"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn without_a_port_answer_permission_stays_unsupported() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), TURN_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;
    let refused = session
        .answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("allow".to_owned()),
        )
        .await;
    assert!(
        matches!(refused, Err(DriverError::Unsupported("answer_permission"))),
        "{refused:?}"
    );
    let argv = std::fs::read_to_string(&scripted.argv).expect("the script recorded its argv");
    assert!(!argv.contains("--permission-prompt-tool"), "{argv}");
    session.cancel(Duration::ZERO).await.expect("cancel");
}

/// Adversarial review T9-ADV-1: an answer must not depend on the caller pulling events. A CLI that
/// keeps streaming while one call waits fills the event channel; the session task then sits in
/// `emit`, and a handle that only awaited the task's reply would wait on a task waiting on it.
#[tokio::test]
#[cfg(unix)]
async fn an_answer_lands_while_the_event_channel_is_full() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, go) = prompting_over(tmp.path(), FLOOD_PROMPT_SCRIPT).await;

    let task = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    assert_eq!(
        next(&mut session, "the prompt").await,
        prompt_request(TOOL_USE_ID, Some(TOOL_USE_ID))
    );
    std::fs::write(&go, b"").expect("go");
    // Long enough for the flood to fill the channel behind the parked prompt.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let answered = tokio::time::timeout(
        EVENT_WINDOW,
        session.answer_permission(
            PermissionRequestId::new(TOOL_USE_ID),
            PermissionAnswer::Selected("allow".to_owned()),
        ),
    )
    .await;
    assert!(
        matches!(answered, Ok(Ok(()))),
        "the answer lands with nobody pulling: {answered:?}"
    );
    assert_eq!(verdict(task).await, Ok(PromptVerdict::Allow));

    std::fs::write(go.with_extension("end"), b"").expect("end");
    let rest = drain(&mut session).await;
    assert!(
        rest.len() >= FLOOD,
        "nothing the answer drained is lost: {} events",
        rest.len()
    );
    assert!(
        matches!(rest.last(), Some(DriverEvent::Done(done)) if done.stop_reason == StopReason::EndTurn),
        "{:?}",
        rest.last()
    );
}

/// Adversarial review T9-ADV-2: a cancel denies the parked prompt, and the caller records that
/// request's `cancelled` answer itself (the relay's `answer_cancelled`, chat's `Cancel` arm). The
/// `result` the interrupt buys repeats the denied call in `permission_denials[]`; it is the same
/// refusal and adds no second `permission_answer`.
#[tokio::test]
#[cfg(unix)]
async fn a_cancelled_prompt_is_not_reported_again() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (mut session, ask, _go) = prompting_over(tmp.path(), PROMPT_CANCEL_SCRIPT).await;

    let task = asking(&ask, prompt_call(Some(TOOL_USE_ID)));
    let _request = next(&mut session, "the prompt").await;

    session.cancel(EVENT_WINDOW).await.expect("cancel");
    assert_eq!(
        verdict(task).await,
        Ok(PromptVerdict::Deny {
            message: "the session was cancelled".to_owned()
        })
    );
    let rest = drain(&mut session).await;
    assert!(
        matches!(rest.last(), Some(DriverEvent::Done(_))),
        "the interrupt's `result` was drained: {rest:?}"
    );
    assert!(
        !rest
            .iter()
            .any(|event| matches!(event, DriverEvent::PermissionAnswer(_))),
        "the cancelled prompt is not reported again: {rest:?}"
    );
}

/// Adversarial review T9-ADV-ORDER-1: a prompt can overtake the `tool_use` line it gates when the
/// session task is behind stdout. The call is announced from the prompt itself, ahead of the
/// request, so a policy matcher and the relay's summary see it; the stream's later line adds no
/// second `tool_call`.
#[tokio::test]
#[cfg(unix)]
async fn a_prompt_ahead_of_its_tool_use_line_still_follows_its_call() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), LATE_CALL_PROMPT_SCRIPT);
    let (port, ask) = bridge();
    let mut spec = spec(tmp.path().to_path_buf());
    spec.prompt = Some(port);
    let mut session = start_with(&scripted.row, spec).await;
    let _banner = next(&mut session, "the banner").await;

    let go = tmp.path().join("go");
    let sent = go.with_extension("sent");
    let deadline = tokio::time::Instant::now() + EVENT_WINDOW;
    while !sent.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the script never streamed its call"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let input = json!({"file_path": "/tmp/late.txt", "content": "x"});
    let task = asking(
        &ask,
        PromptCall {
            tool_name: "Write".to_owned(),
            input,
            tool_use_id: Some("toolu_late".to_owned()),
        },
    );
    let expected = htui_agent::cli::claude::Mapper::new(htui_agent::launch::UsageScope::ModelUsage)
        .map(&serde_json::from_str(LATE_TOOL_USE).expect("the fixture is JSON"));

    let mut before = Vec::new();
    loop {
        let event = next(&mut session, "the prompt").await;
        if matches!(event, DriverEvent::PermissionRequest(_)) {
            assert_eq!(event, prompt_request("toolu_late", Some("toolu_late")));
            break;
        }
        before.push(event);
    }
    let calls: Vec<_> = before
        .iter()
        .filter(|event| matches!(event, DriverEvent::ToolCall(_)))
        .cloned()
        .collect();
    assert_eq!(
        calls, expected,
        "the gated call is announced, as the stream would, before its request"
    );

    session
        .answer_permission(
            PermissionRequestId::new("toolu_late"),
            PermissionAnswer::Selected("allow".to_owned()),
        )
        .await
        .expect("a parked prompt is answerable");
    assert_eq!(verdict(task).await, Ok(PromptVerdict::Allow));

    std::fs::write(&go, b"").expect("go");
    let rest = drain(&mut session).await;
    assert!(
        !rest
            .iter()
            .any(|event| matches!(event, DriverEvent::ToolCall(_))),
        "the stream's own line for the call adds no second `tool_call`: {:?}",
        rest.iter()
            .filter(|event| matches!(event, DriverEvent::ToolCall(_)))
            .collect::<Vec<_>>()
    );
    assert!(
        matches!(rest.last(), Some(DriverEvent::Done(done)) if done.stop_reason == StopReason::EndTurn),
        "{:?}",
        rest.last()
    );
}
