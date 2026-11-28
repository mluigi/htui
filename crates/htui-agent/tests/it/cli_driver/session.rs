//! A session over a scripted agent: turns, follow-ups, EOF, cancel and the init timeout.

use super::*;

/// A turn, start to finish, in the order §4.4 and §6.2 fix: the banner first, then whatever came
/// before it, then the reply, then the turn's one `usage`, then exactly one `done`.
#[tokio::test]
#[cfg(unix)]
async fn a_session_over_a_scripted_agent_streams_a_turn_and_then_a_follow_up() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), TURN_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let banner = next(&mut session, "the banner").await;
    let body = banner_body(&banner);
    assert_eq!(
        body["session_id"],
        json!(
            session
                .session_ref()
                .expect("a CLI session has an id")
                .as_str()
        ),
        "the id is `htui`'s mint, not the one the script reported (D84, blueprint H-17): {body}"
    );
    assert_eq!(
        body["protocol_version"],
        json!(null),
        "the stream negotiates nothing, and a `1` copied from ACP would claim a handshake that \
         never happened: {body}"
    );
    assert_eq!(body["agent_name"], json!("scripted-cli"), "{body}");
    assert_eq!(
        body["agent_version"],
        json!("9.9.9"),
        "`system/init.claude_code_version`, which is the key the wire actually carries: {body}"
    );
    assert_eq!(
        body["models"],
        json!(["scripted-model"]),
        "the stream says which model it selected, and that beats the row's list: {body}"
    );

    assert!(
        matches!(
            next(&mut session, "the buffered hook line").await,
            DriverEvent::Other(other) if other.update == "system/hook_started"
        ),
        "F-9: a hook envelope that arrived before `init` is released *behind* the banner, so the \
         banner is still the step's first `other` row"
    );

    let follow_up_too_early = session.send_follow_up("again".to_owned()).await;
    assert!(
        matches!(
            follow_up_too_early,
            Err(DriverError::Transport(ref message))
                if message.contains("would interleave two turns")
        ),
        "a follow-up before the turn's `done` is refused: {follow_up_too_early:?}"
    );

    assert!(matches!(
        next(&mut session, "the reply").await,
        DriverEvent::AssistantChunk(chunk) if chunk.text == "ok"
    ));
    let usage = next(&mut session, "the turn's usage").await;
    assert!(
        matches!(&usage, DriverEvent::Usage(usage) if usage.cost_micros == Some(2)),
        "the turn's one `usage` row, cost as micros: {usage:?}"
    );
    assert!(matches!(
        next(&mut session, "the turn's done").await,
        DriverEvent::Done(done) if done.stop_reason == StopReason::EndTurn
    ));

    session
        .send_follow_up("again".to_owned())
        .await
        .expect("after the `done` a follow-up opens the next turn");
    assert!(matches!(
        next(&mut session, "the second turn's reply").await,
        DriverEvent::AssistantChunk(_)
    ));
    let _usage = next(&mut session, "the second turn's usage").await;
    assert!(matches!(
        next(&mut session, "the second turn's done").await,
        DriverEvent::Done(_)
    ));

    let argv = std::fs::read_to_string(&scripted.argv).expect("the script recorded its argv");
    let seen: Vec<&str> = argv.lines().collect();
    assert!(
        seen.windows(2)
            .any(|pair| pair == ["--output-format", "stream-json"]),
        "the argv the kernel saw is §4.4's line: {argv}"
    );
    let minted = session
        .session_ref()
        .expect("a CLI session has an id")
        .as_str()
        .to_owned();
    assert!(
        seen.windows(2)
            .any(|pair| pair == ["--session-id", minted.as_str()]),
        "D84 end to end: the id `session_ref` hands a later step's `--resume` is the one this \
         process was started with, not one the agent reported back: {argv}"
    );
    assert!(
        !argv.contains("hello"),
        "and the prompt is not on it — it went out on stdin (blueprint P-2): {argv}"
    );

    // Between turns, so there is no turn to cancel: this ends the session.
    session.cancel(Duration::ZERO).await.expect("cancel");
    assert!(
        matches!(
            tokio::time::timeout(EVENT_WINDOW, session.next_event()).await,
            Ok(Ok(None))
        ),
        "a cancel between turns ends the session rather than synthesizing a turn's `done`"
    );
}

/// Once the session has ended, every operation but a pull answers `Closed` — including the one this
/// transport does not have at all.
#[tokio::test]
#[cfg(unix)]
async fn answer_permission_is_unsupported_and_closed_first_once_the_session_has_ended() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), TURN_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let refused = session
        .answer_permission(
            PermissionRequestId::new("whatever"),
            PermissionAnswer::Cancelled,
        )
        .await;
    assert!(
        matches!(refused, Err(DriverError::Unsupported("answer_permission"))),
        "this transport has no permission channel at all, which is a statement about the \
         *operation* rather than about the id (§4.3): {refused:?}"
    );

    session.cancel(Duration::ZERO).await.expect("cancel");
    while let Ok(Ok(Some(_))) = tokio::time::timeout(EVENT_WINDOW, session.next_event()).await {}

    let closed = session
        .answer_permission(
            PermissionRequestId::new("whatever"),
            PermissionAnswer::Cancelled,
        )
        .await;
    assert!(
        matches!(closed, Err(DriverError::Closed)),
        "a session that is over should not be arguing about an operation it never had the chance \
         to refuse: {closed:?}"
    );
}

/// **The milestone-3 defect class, closed** (`682a423`: "a stream ending before its `done` was
/// recorded as a finished turn"). A child that dies with a turn open owes three things, in this
/// order: an `error` naming the transport, a synthesized `failed` result for every call still
/// open, and exactly one `done { cancelled }`.
///
/// The order is the assertion. A `done` before the `error` would let a replay read the turn as
/// having ended cleanly and then met some unrelated trouble; a missing `tool_result` leaves the
/// call spinning in the transcript forever; a second `done` breaks "exactly one per turn", which
/// is what `send_follow_up` gates on.
#[tokio::test]
#[cfg(unix)]
async fn an_eof_mid_turn_is_an_error_a_closed_call_and_one_cancelled_done() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), EOF_MID_TURN_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let _banner = next(&mut session, "the banner").await;
    assert!(matches!(
        next(&mut session, "the tool call").await,
        DriverEvent::ToolCall(call) if call.tool_call_id == "call-1"
    ));

    let rest = drain(&mut session).await;
    let kinds: Vec<&str> = rest
        .iter()
        .map(|event| match event {
            DriverEvent::Error(_) => "error",
            DriverEvent::ToolResult(_) => "tool_result",
            DriverEvent::Done(_) => "done",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["error", "tool_result", "done"],
        "an EOF mid-turn is an error, then the open call closed, then one `done`: {rest:?}"
    );
    assert!(matches!(
        &rest[0],
        DriverEvent::Error(error) if error.code == "transport_closed"
    ));
    assert!(matches!(
        &rest[1],
        DriverEvent::ToolResult(result)
            if result.tool_call_id == "call-1"
                && result.status == ToolResultStatus::Failed
                && result.terminal_reason == Some(TerminalReason::Cancelled)
    ));
    assert!(matches!(
        &rest[2],
        DriverEvent::Done(done) if done.stop_reason == StopReason::Cancelled
    ));
}

/// The other half of F-1: a stream that stops when **nothing is open** is a session that finished,
/// not a turn that broke. The CLI runs its open turn to completion and exits 0 once its stdin
/// closes, so an EOF here owes no `error` and no second `done` — only `Ok(None)`.
#[tokio::test]
#[cfg(unix)]
async fn an_eof_between_turns_ends_the_session_and_says_nothing_else() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), EOF_BETWEEN_TURNS_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let _banner = next(&mut session, "the banner").await;
    let rest = drain(&mut session).await;

    assert_eq!(
        rest.iter()
            .filter(|event| matches!(event, DriverEvent::Done(_)))
            .count(),
        1,
        "one turn, one `done`: {rest:?}"
    );
    assert!(
        !rest
            .iter()
            .any(|event| matches!(event, DriverEvent::Error(_))),
        "a clean exit between turns is not a transport failure: {rest:?}"
    );
}

/// **D-2's ordering, and the reason the drain comes before anything is synthesized.**
///
/// The cancel closes stdin, interrupts the group and then *reads* for the grace window. A `result`
/// that arrives in that window is the turn's real ending and is reported as such — here the script
/// answers its interrupt 200 ms late with a `completed` result, so the `done` the caller sees
/// carries **the script's** stop reason and could not have been invented on this side. And there is
/// exactly one: `close_turn` is a no-op on a turn the drain already closed.
///
/// The pid assertion is §11 criterion 11's CLI half: `cancel` returning means the tree is gone,
/// not that a kill is on its way.
#[tokio::test]
#[cfg(unix)]
async fn a_cancel_drains_a_late_result_and_reports_its_done_rather_than_a_second_one() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), SLOW_CANCEL_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let _banner = next(&mut session, "the banner").await;
    assert!(matches!(
        next(&mut session, "the first chunk").await,
        DriverEvent::AssistantChunk(_)
    ));
    let pid = recorded_pid(&scripted.pid);

    session
        .cancel(Duration::from_secs(5))
        .await
        .expect("cancel");
    assert_reaped(pid, "the cancelled session's child").await;

    let rest = drain(&mut session).await;
    let dones: Vec<StopReason> = rest
        .iter()
        .filter_map(|event| match event {
            DriverEvent::Done(done) => Some(done.stop_reason),
            _ => None,
        })
        .collect();
    assert_eq!(
        dones,
        vec![StopReason::EndTurn],
        "the drained `result` is the turn's real end, and nothing synthesized a second one: \
         {rest:?}"
    );
    assert!(
        rest.iter()
            .any(|event| matches!(event, DriverEvent::Usage(_))),
        "and its usage came with it: {rest:?}"
    );
}

/// The same cancel with **no** grace: there is nothing to drain, so the turn ends the only way it
/// can — one synthesized `done { cancelled }` — and the script's later `result` never lands,
/// because the kill took the choice away.
#[tokio::test]
#[cfg(unix)]
async fn a_cancel_with_no_grace_synthesizes_exactly_one_cancelled_done() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), SLOW_CANCEL_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let _banner = next(&mut session, "the banner").await;
    assert!(matches!(
        next(&mut session, "the first chunk").await,
        DriverEvent::AssistantChunk(_)
    ));
    let pid = recorded_pid(&scripted.pid);

    session.cancel(Duration::ZERO).await.expect("cancel");
    assert_reaped(pid, "the cancelled session's child").await;

    let rest = drain(&mut session).await;
    let dones: Vec<StopReason> = rest
        .iter()
        .filter_map(|event| match event {
            DriverEvent::Done(done) => Some(done.stop_reason),
            _ => None,
        })
        .collect();
    assert_eq!(dones, vec![StopReason::Cancelled], "{rest:?}");
    assert!(
        !rest
            .iter()
            .any(|event| matches!(event, DriverEvent::Usage(_))),
        "the script's late `result` never arrived, so nothing invented its cost: {rest:?}"
    );
}

/// **H-23.** A line that is not JSON is an event, not an ending, and a line that arrives CRLF is
/// the same line.
///
/// `lines()` would have ended this stream twice over — once on the unparseable line if the reader
/// had insisted on JSON, and once on the first non-UTF-8 byte it answers `InvalidData` for. Either
/// would have been recorded as a transport that closed mid-turn, which is the one failure this
/// transport must never invent.
#[tokio::test]
#[cfg(unix)]
async fn noise_and_a_carriage_return_do_not_end_the_stream() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), NOISY_SCRIPT);
    let mut session = start(&scripted.row, tmp.path()).await;

    let _banner = next(&mut session, "the banner").await;
    let rest = drain(&mut session).await;

    assert!(
        rest.iter().any(|event| matches!(
            event,
            DriverEvent::Other(other)
                if other.update == "<unparsed>"
                    && other.body["line"] == json!("npm warn: this is not an envelope")
        )),
        "the unparseable line is kept whole, which is the shape most worth keeping: {rest:?}"
    );
    assert!(
        rest.iter().any(|event| matches!(
            event,
            DriverEvent::AssistantChunk(chunk) if chunk.text == "ok"
        )),
        "the CRLF line parsed, so the `\\r` was stripped rather than handed to the decoder: \
         {rest:?}"
    );
    assert!(
        rest.iter()
            .any(|event| matches!(event, DriverEvent::Done(_))),
        "and the turn still ended: {rest:?}"
    );
}

/// An agent that opens its streams and never says `system/init` must not hold the tab that asked
/// for the chat — and must not be left running when the wait gives up.
///
/// The child is `sleep` and the streams are an in-process duplex nobody writes to: a session's
/// child and a session's byte streams are separable in [`ChildIo`], and separating them is what
/// makes this assertion about the child alone. `assert_not_running` and not `assert_reaped`,
/// because this is the one exit that runs no code of ours — the abort drops the `ChildGuard`, whose
/// `Drop` can only signal.
#[tokio::test]
#[cfg(unix)]
async fn a_stream_with_no_init_times_out_and_kills_its_child() {
    let tmp = tempfile::tempdir().expect("temp box");
    let child = htui_agent::launch::spawn(
        &htui_agent::launch::ResolvedLaunch {
            command: "sleep".to_owned(),
            args: vec!["1000".to_owned()],
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        },
        tmp.path(),
    )
    .await
    .expect("`sleep` is on this box");
    let pid = child.pid().expect("a freshly spawned child has a pid");

    // Held for the test's life on purpose: dropping the agent end is an EOF, and an EOF is the
    // *other* failing exit, not this one.
    let (client_end, _agent_end) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(client_end);
    let io = ChildIo {
        reader: Box::new(reader),
        writer: Box::new(writer),
        child: Some(child),
    };

    let opened = open_session(
        io,
        spec(tmp.path().to_path_buf()),
        "hi".to_owned(),
        short_init_options(),
        None,
    )
    .await;

    match &opened {
        Err(DriverError::Transport(message)) => assert!(
            message.contains("system/init"),
            "the error names what never arrived: {message}"
        ),
        Err(other) => panic!("expected a transport error, got {other:?}"),
        Ok(_) => panic!("a silent agent does not open a session"),
    }
    assert_not_running(pid, "the session's child").await;
}
