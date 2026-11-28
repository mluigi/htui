//! A request answered by policy or persona, and the stage-three relay of one.

use super::*;

// ---------------------------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------------------------

/// D9 stages 1-2: a policy that allows answers at once, writes no relay row and records
/// `by: policy`.
#[tokio::test(start_paused = true)]
async fn a_policy_answer_writes_no_relay_row_and_records_by_policy() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(answered_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy {
        default: PermissionDefault::Allow,
        ..PermissionPolicy::default()
    };
    let relay = relay(&fx, &policy);

    let out = within(drive(
        &mut session,
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the policy's answer lets the turn finish"
    );
    assert!(
        fx.store.relay_rows().is_empty(),
        "a policy answer parks nothing"
    );
    assert_eq!(
        seen.answers(),
        vec![(
            PermissionRequestId::new(REQUEST),
            PermissionAnswer::Selected(ALLOW.to_owned())
        )],
        "the session got the allow option"
    );
    let answers = answers_in(&log(&fx.store, fx.step).await);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["option_id"], ALLOW);
    assert_eq!(answers[0]["cancelled"], false);
}

/// MOD-26 D10, D11 (I-1): under the `reviewer` persona a parked `edit` request is answered
/// `reject_once` by policy stage 1 — over a base that would have asked — so nothing is relayed and
/// the answer is recorded `by: policy`, the `a_policy_answer_writes_no_relay_row_and_records_by_policy`
/// shape. The recorded row carries no reason; the reason is the policy's, read back from it.
#[tokio::test(start_paused = true)]
async fn a_persona_denied_kind_is_rejected_by_policy() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut events = vec![call_of("edit the README", ToolKind::Edit), park("Allow")];
    events.extend(finished());
    let (mut session, seen) = watched(
        Some(fake(Script::one_turn(events), fx.step).await),
        Mode::Forward,
    );
    let base = PermissionPolicy::default();
    assert_eq!(base.default, PermissionDefault::Ask, "the base would ask");
    let policy = narrow(&ToolExposure::default(), &base, &reviewer()).1;
    let relay = relay(&fx, &policy);

    let out = within(drive(
        &mut session,
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the persona's answer lets the turn finish"
    );
    assert!(
        fx.store.relay_rows().is_empty(),
        "a persona's reject parks nothing"
    );
    assert_eq!(
        seen.answers(),
        vec![(
            PermissionRequestId::new(REQUEST),
            PermissionAnswer::Selected(REJECT.to_owned())
        )],
        "the session got the reject option"
    );
    let answers = answers_in(&log(&fx.store, fx.step).await);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["option_id"], REJECT);
    assert_eq!(answers[0]["cancelled"], false);

    let DriverEvent::ToolCall(edit) = call_event_of("edit the README", ToolKind::Edit) else {
        unreachable!("call_event_of builds a tool call")
    };
    let answer = evaluate(
        &policy,
        Some(&edit),
        &permission_request(REQUEST, "Allow").options,
    )
    .expect("the persona answers");
    assert_eq!(answer.stage, PolicyStage::Rule);
    assert_eq!(answer.reason, "persona reviewer denies edit");
}

/// D3, D4, I-5: a stage-3 request is relayed scrubbed, answered by a client, applied under the
/// lease, sent to the session and echoed `by: user` after its request.
#[tokio::test(start_paused = true)]
async fn a_stage_three_request_is_relayed_scrubbed_and_resumes_on_an_answer() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let script = {
        let mut events = vec![
            call(&format!("run the suite with {SECRET}")),
            park(&format!("Allow {SECRET}")),
        ];
        events.extend(finished());
        Script::one_turn(events)
    };
    let (mut session, seen) = watched(Some(fake(script, fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let mut control = Control::never();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            // §5.2: the request row is durable before a relay row names it; the recorder's
            // buffer is not what a parked row may point at.
            let stored = log(&fx.store, fx.step).await;
            let durable = (
                stored
                    .iter()
                    .any(|e| e.kind == EventKind::ToolCall && e.payload["tool_call_id"] == CALL),
                stored.iter().any(|e| {
                    e.kind == EventKind::PermissionRequest && e.payload["request_id"] == REQUEST
                }),
            );
            answer(&fx.store, &row, &row.options[0].id).await;
            Some((row, durable))
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the answered turn finishes"
    );
    let (parked, durable) = parked.expect("the client saw the parked request");
    assert_eq!(
        durable,
        (true, true),
        "the call and its request are stored before the relay row is visible"
    );
    let summary = parked
        .summary
        .clone()
        .expect("the call's summary is relayed");
    assert!(
        summary.starts_with("execute: run the suite with "),
        "the summary is `<tool_kind>: <title>`: {summary}"
    );
    assert!(
        !summary.contains(SECRET),
        "the summary is scrubbed (I-5): {summary}"
    );
    assert!(
        parked
            .options
            .iter()
            .all(|option| !option.label.contains(SECRET)),
        "the labels are scrubbed (I-5): {:?}",
        parked.options
    );
    assert_eq!(
        parked
            .options
            .iter()
            .map(|option| (option.id.as_str(), option.kind))
            .collect::<Vec<_>>(),
        vec![
            (ALLOW, RelayOptionKind::AllowOnce),
            (REJECT, RelayOptionKind::RejectOnce)
        ],
        "option ids and kinds are relayed verbatim, in the agent's order"
    );
    assert_eq!(parked.request_id, REQUEST);
    assert_eq!(parked.tool_call_id.as_deref(), Some(CALL));

    let row = the_one_row(&fx.store);
    assert_eq!(
        row.status,
        PermissionStatus::Applied,
        "the executor applied it (D4)"
    );
    assert!(row.resolved_at.is_some());
    assert_eq!(
        seen.answers(),
        vec![(
            PermissionRequestId::new(REQUEST),
            PermissionAnswer::Selected(ALLOW.to_owned())
        )],
        "the live session got the client's option"
    );

    let log = log(&fx.store, fx.step).await;
    let answers = answers_in(&log);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "user");
    assert_eq!(answers[0]["option_id"], ALLOW);
    assert!(
        position(&log, EventKind::PermissionRequest) < position(&log, EventKind::PermissionAnswer),
        "the echo follows its request"
    );
}

/// B-14: a summary the scrubber refuses is not relayed, and every label falls back to its kind's
/// text; the request stays answerable, because ids are never scrubbed.
#[tokio::test(start_paused = true)]
async fn a_summary_the_scrubber_refuses_is_not_relayed() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let script = {
        let mut events = vec![call(&format!("push with {RESIDUE}")), park("Allow")];
        events.extend(finished());
        Script::one_turn(events)
    };
    let (mut session, _seen) = watched(Some(fake(script, fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let mut control = Control::never();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            answer(&fx.store, &row, ALLOW).await;
            Some(row)
        }
    );
    // The recorder refused the `tool_call` row itself and says so at the close.
    let _ = recorder.finish().await;

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the refused summary does not cost the request"
    );
    let parked = parked.expect("the request was relayed");
    assert_eq!(
        parked.summary, None,
        "nothing unscrubbable is persisted (fail-closed)"
    );
    assert_eq!(
        parked
            .options
            .iter()
            .map(|option| (option.id.as_str(), option.label.as_str()))
            .collect::<Vec<_>>(),
        vec![(ALLOW, "allow_once"), (REJECT, "reject_once")],
        "each label is its kind's text"
    );
}
