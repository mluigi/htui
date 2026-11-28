//! The `permissions` topic of `conformance`.

use super::*;

// ---------------------------------------------------------------------------------------------
// Criterion 5: cancellation and tool-call terminal states
// ---------------------------------------------------------------------------------------------

/// A cancel answers every parked permission request, writes a `permission_answer` row per parked
/// request, and leaves no `tool_call` without a synthesized `tool_result`
/// (`docs/ANA-4.md` §11 criterion 5, §4.3).
///
/// **Two arms, one case** (plan D80). The gate is `caps.permission_requests`, and the script is
/// gated with the assertions: a transport with no permission channel would refuse a scripted park
/// by name, and a harness that fabricated one would be proving the harness. Without the capability
/// the case asserts the *negative* — no permission row of either kind reaches the log — and then
/// every clause of criterion 5 that does not mention a permission, which is most of it. Skipping
/// instead would keep the name in `CASES` and drop the coverage; this way `CASES` stays at fifteen
/// and a transport that claims no permission channel but writes a permission row still fails.
pub(super) async fn cancel_answers_parked_permissions<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    if !harness.caps().permission_requests {
        cancel_without_a_permission_channel(harness, store).await;
        return;
    }
    let script = Script::one_turn(vec![
        chunk("about to read ", "m1"),
        tool_call("call-1"),
        park("req-1", "call-1"),
        // The turn has no `done` of its own: the cancel is what ends it.
        ScriptEvent::ExpectCancel,
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("cancel_answers_parked_permissions: the prompt row must land");

    let request = pump_to_permission(session.as_mut(), &mut recorder).await;
    let stalled = session.next_event().await;
    assert!(
        matches!(stalled, Err(DriverError::Transport(_))),
        "cancel_answers_parked_permissions: a parked request stalls the session until it is \
         answered, got {stalled:?}"
    );

    session
        .cancel(Duration::from_millis(0))
        .await
        .expect("cancel_answers_parked_permissions: cancel must succeed");
    recorder
        .record_permission_answer(&request, None, AnsweredBy::Policy, true, epoch())
        .await
        .expect("cancel_answers_parked_permissions: the answer row must land");
    let stop = pump(session.as_mut(), &mut recorder)
        .await
        .expect("cancel_answers_parked_permissions: the cancelled turn still reaches done");
    recorder
        .finish()
        .await
        .expect("cancel_answers_parked_permissions: the recorder must close cleanly");

    assert_eq!(
        stop.stop_reason,
        StopReason::Cancelled,
        "cancel_answers_parked_permissions: a cancelled turn ends `cancelled`"
    );
    let log = rows(store, chat.step_id).await;
    let answers: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::PermissionAnswer)
        .collect();
    assert_eq!(
        answers.len(),
        1,
        "cancel_answers_parked_permissions: one permission_answer row per parked request"
    );
    assert_eq!(
        answers[0].payload.get("option_id"),
        Some(&Value::Null),
        "cancel_answers_parked_permissions: a cancelled request selects no option"
    );
    assert_eq!(
        answers[0].payload.get("cancelled").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        answers[0].role,
        EventRole::Htui,
        "cancel_answers_parked_permissions: a policy answer is `htui`'s row"
    );

    let calls: Vec<&str> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolCall)
        .filter_map(|row| row.tool_call_id.as_deref())
        .collect();
    let results: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolResult)
        .collect();
    assert_eq!(calls, vec!["call-1"]);
    for call in &calls {
        let result = results
            .iter()
            .find(|row| row.tool_call_id.as_deref() == Some(*call))
            .expect("cancel_answers_parked_permissions: every tool_call gets a tool_result");
        assert_eq!(
            str_at(result, "status"),
            Some(ToolResultStatus::Failed.as_str()),
            "cancel_answers_parked_permissions: a cancelled call fails"
        );
        assert_eq!(
            str_at(result, "terminal_reason"),
            Some(TerminalReason::Cancelled.as_str()),
            "cancel_answers_parked_permissions: the synthesized row says why"
        );
    }
    assert_eq!(
        log.last().map(|row| row.kind),
        Some(EventKind::Done),
        "cancel_answers_parked_permissions: `done` closes the log"
    );
}

/// `cancel_answers_parked_permissions` over a transport that reports
/// `caps.permission_requests: false` (plan D80, `docs/ANA-4.md` §4.3).
///
/// Nothing is parked, so nothing is answered — and that is the assertion, not the excuse: the log
/// must carry **no** `permission_request` row and **no** `permission_answer` row, which is what
/// turns the capability from a banner string into something the suite enforces. What survives of
/// criterion 5 is everything else it says: a cancel still closes every open tool call with a
/// synthesized `failed` result naming `cancelled`, and the turn still ends with exactly one
/// `done { stop_reason: "cancelled" }` as the log's last row.
pub(super) async fn cancel_without_a_permission_channel<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::one_turn(vec![
        chunk("about to read ", "m1"),
        tool_call("call-1"),
        // The turn has no `done` of its own: the cancel is what ends it. No park — a transport
        // that cannot park has nothing to park, and scripting one would ask the harness to invent
        // a request the dialect has no shape for.
        ScriptEvent::ExpectCancel,
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("cancel_answers_parked_permissions: the prompt row must land");

    // Stopping on the `tool_call` is what leaves a call open for the cancel to close, which is the
    // clause of criterion 5 this arm still measures.
    pump_to_kind(session.as_mut(), &mut recorder, EventKind::ToolCall).await;
    session
        .cancel(Duration::from_millis(0))
        .await
        .expect("cancel_answers_parked_permissions: cancel must succeed");
    let stop = pump(session.as_mut(), &mut recorder)
        .await
        .expect("cancel_answers_parked_permissions: the cancelled turn still reaches done");
    recorder
        .finish()
        .await
        .expect("cancel_answers_parked_permissions: the recorder must close cleanly");

    assert_eq!(
        stop.stop_reason,
        StopReason::Cancelled,
        "cancel_answers_parked_permissions: a cancelled turn ends `cancelled`"
    );
    let log = rows(store, chat.step_id).await;
    assert!(
        !log.iter().any(|row| matches!(
            row.kind,
            EventKind::PermissionRequest | EventKind::PermissionAnswer
        )),
        "cancel_answers_parked_permissions: a transport that reports no permission channel puts \
         no permission row in the log, cancel included: {:?}",
        kinds(&log)
    );

    let results: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolResult)
        .collect();
    assert_eq!(
        results
            .iter()
            .filter_map(|row| row.tool_call_id.as_deref())
            .collect::<Vec<_>>(),
        vec!["call-1"],
        "cancel_answers_parked_permissions: the open call gets exactly one synthesized result"
    );
    assert_eq!(
        str_at(results[0], "status"),
        Some(ToolResultStatus::Failed.as_str()),
        "cancel_answers_parked_permissions: a cancelled call fails"
    );
    assert_eq!(
        str_at(results[0], "terminal_reason"),
        Some(TerminalReason::Cancelled.as_str()),
        "cancel_answers_parked_permissions: the synthesized row says why"
    );

    assert_eq!(
        log.iter().filter(|row| row.kind == EventKind::Done).count(),
        1,
        "cancel_answers_parked_permissions: exactly one `done` per turn (§4.1): {:?}",
        kinds(&log)
    );
    assert_eq!(
        log.last().map(|row| row.kind),
        Some(EventKind::Done),
        "cancel_answers_parked_permissions: `done` closes the log"
    );
    assert_eq!(
        log.last().and_then(|row| str_at(row, "stop_reason")),
        Some(StopReason::Cancelled.as_str()),
        "cancel_answers_parked_permissions: and it says `cancelled`"
    );
}

/// A rejected permission answer terminates its tool call: the transport synthesizes one `failed`
/// `tool_result` with `terminal_reason = "rejected"`, and the protocol's own result for that call
/// never lands (`docs/ANA-4.md` §4.3 "Tool-call terminal states", §8 test strategy 2's "a tool call
/// whose result is a rejection").
///
/// **Two arms, one case** (plan D80), gated on `caps.permission_requests`. The rule under test is
/// about a *refusal* settling a call, and both transports have refusals — one asks `htui` and is
/// told no, the other is told no by its own `--permission-mode` and reports it. The second arm is
/// the same sentence with the refusal arriving already decided.
pub(super) async fn rejected_tool_gets_failed_result<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    if !harness.caps().permission_requests {
        policy_denial_gets_failed_result(harness, store).await;
        return;
    }
    let script = Script::one_turn(vec![
        tool_call("call-9"),
        park("req-9", "call-9"),
        tool_result("call-9", json!({ "text": "should never be recorded" })),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("rejected_tool_gets_failed_result: the prompt row must land");

    let request = pump_to_permission(session.as_mut(), &mut recorder).await;
    session
        .answer_permission(
            request.clone(),
            PermissionAnswer::Selected("reject-once".to_owned()),
        )
        .await
        .expect("rejected_tool_gets_failed_result: the answer must be accepted");
    recorder
        .record_permission_answer(
            &request,
            Some("reject-once"),
            AnsweredBy::User,
            false,
            epoch(),
        )
        .await
        .expect("rejected_tool_gets_failed_result: the answer row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("rejected_tool_gets_failed_result: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("rejected_tool_gets_failed_result: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let results: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolResult)
        .collect();
    assert_eq!(
        results.len(),
        1,
        "rejected_tool_gets_failed_result: exactly one result per call, the synthesized one"
    );
    assert_eq!(results[0].tool_call_id.as_deref(), Some("call-9"));
    assert_eq!(
        str_at(results[0], "status"),
        Some(ToolResultStatus::Failed.as_str())
    );
    assert_eq!(
        str_at(results[0], "terminal_reason"),
        Some(TerminalReason::Rejected.as_str())
    );
    assert!(
        !serde_json::to_string(&log)
            .expect("the log serialises")
            .contains("should never be recorded"),
        "rejected_tool_gets_failed_result: the protocol's own result for a rejected call is dropped"
    );

    let answer = log
        .iter()
        .find(|row| row.kind == EventKind::PermissionAnswer)
        .expect("rejected_tool_gets_failed_result: the answer is recorded");
    assert_eq!(str_at(answer, "option_id"), Some("reject-once"));
    assert_eq!(str_at(answer, "by"), Some(AnsweredBy::User.as_str()));
    assert_eq!(
        answer.role,
        EventRole::User,
        "rejected_tool_gets_failed_result: a user's answer is the user's row"
    );
}

/// `rejected_tool_gets_failed_result` over a transport that reports
/// `caps.permission_requests: false` (plan D80, D85, `docs/ANA-4.md` §4.3, §6.2).
///
/// The refusal arrives already decided: the transport's own policy declined the call and reports
/// the answer ([`ScriptEvent::PolicyDenied`], plan D93's typed event). Two negatives and two
/// positives:
///
/// - **no** `permission_request` row — nothing was ever asked, and a transport that wrote one
///   would be claiming a channel it says it does not have;
/// - the protocol's own late result for the settled call is still dropped (§4.3's rule survives
///   the change of who refused), which is what the `should never be recorded` string checks;
/// - exactly one `tool_result` for the call, `failed` — a refusal closes a call whoever made it;
/// - the denial is **in the log**, as `by: policy`, `role: htui`, no option, `denied: true`, and
///   joinable to the call from either side. That row is the whole reason the degradation is
///   visible in a transcript at all (D85), and `driver_rows` no longer filters the kind out.
pub(super) async fn policy_denial_gets_failed_result<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::one_turn(vec![
        tool_call("call-9"),
        ScriptEvent::PolicyDenied("call-9".to_owned()),
        tool_result("call-9", json!({ "text": "should never be recorded" })),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("rejected_tool_gets_failed_result: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("rejected_tool_gets_failed_result: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("rejected_tool_gets_failed_result: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    assert!(
        !log.iter()
            .any(|row| row.kind == EventKind::PermissionRequest),
        "rejected_tool_gets_failed_result: a transport with no permission channel asks nothing: \
         {:?}",
        kinds(&log)
    );
    let results: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolResult)
        .collect();
    assert_eq!(
        results.len(),
        1,
        "rejected_tool_gets_failed_result: exactly one result per call, the synthesized one"
    );
    assert_eq!(results[0].tool_call_id.as_deref(), Some("call-9"));
    assert_eq!(
        str_at(results[0], "status"),
        Some(ToolResultStatus::Failed.as_str())
    );
    assert!(
        !serde_json::to_string(&log)
            .expect("the log serialises")
            .contains("should never be recorded"),
        "rejected_tool_gets_failed_result: the transport's own result for a settled call is dropped"
    );

    let answers: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::PermissionAnswer)
        .collect();
    assert_eq!(
        answers.len(),
        1,
        "rejected_tool_gets_failed_result: one refusal is one `permission_answer` row"
    );
    assert_eq!(str_at(answers[0], "by"), Some(AnsweredBy::Policy.as_str()));
    assert_eq!(
        answers[0].role,
        EventRole::Htui,
        "rejected_tool_gets_failed_result: a policy answer is `htui`'s row whoever reported it"
    );
    assert_eq!(
        answers[0].payload.get("option_id"),
        Some(&Value::Null),
        "rejected_tool_gets_failed_result: a denial picks no option"
    );
    assert_eq!(
        answers[0].payload.get("denied").and_then(Value::as_bool),
        Some(true),
        "rejected_tool_gets_failed_result: the key that tells a denial from an answer somebody gave"
    );
    assert_eq!(
        str_at(answers[0], "request_id"),
        Some("call-9"),
        "rejected_tool_gets_failed_result: with no request to name, the refused call names itself"
    );
    assert_eq!(
        answers[0].tool_call_id.as_deref(),
        Some("call-9"),
        "rejected_tool_gets_failed_result: and it reaches the column `idx_session_event_tool` joins \
         on"
    );
}
