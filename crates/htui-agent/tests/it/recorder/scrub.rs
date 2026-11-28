//! The `scrub` topic of `recorder`.

use super::*;

/// A secret from `SessionSpec.env` that reaches a tool result is `[REDACTED]` in the persisted row
/// (`R-SEC-3`, ANA-4 §9: scrub before either write path).
#[tokio::test]
async fn env_values_are_masked_in_persisted_rows() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, true, None);

    recorder
        .record(raw_env(
            DriverEvent::ToolResult(ToolResultEvent {
                tool_call_id: "call-1".to_owned(),
                status: ToolResultStatus::Completed,
                output: Some(json!({ "text": format!("export TOKEN={SECRET} && run") })),
                locations: Vec::new(),
                terminal_reason: None,
            }),
            json!({ "wire": format!("...{SECRET}...") }),
        ))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log.len(), 1);
    let rendered = serde_json::to_string(&log[0]).expect("the row serialises");
    assert!(
        !rendered.contains(SECRET),
        "no persisted row may carry an env value, payload or raw"
    );
    assert!(
        rendered.contains("[REDACTED]"),
        "the occurrence is masked, not dropped: {rendered}"
    );
}

/// Fail-closed (`R-SEC-3`, plan D6): a credential the scrubber could not mask blocks that row's
/// write entirely, leaves one `error { code: "scrub_residue" }` in its place, and makes `finish`
/// report `RecordError::Unmasked`. The recorder does **not** touch the step's status: that is the
/// step owner's write (`finish_chat_run` in milestone 3, MOD-4 for graph steps).
#[tokio::test]
async fn scrub_residue_refuses_the_write() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record(chunk("before", "m1"))
        .await
        .expect("recording must land");
    recorder
        .record(tool_result(
            "call-1",
            json!({ "output": "leaked sk-ant-api03-abcdefghijklmnopqrstuvwx here" }),
        ))
        .await
        .expect("a refused row is not a recording failure");
    recorder
        .record(chunk("after", "m2"))
        .await
        .expect("recording must land");
    let outcome = recorder.finish().await;

    assert!(
        matches!(outcome, Err(RecordError::Unmasked(_))),
        "finish reports the residue, got {outcome:?}"
    );

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::ToolResult)
            .count(),
        0,
        "the offending row is dropped entirely"
    );
    let errors: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Error)
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "exactly one scrub_residue row in its place"
    );
    assert_eq!(errors[0].role, EventRole::Htui);
    assert_eq!(
        errors[0].payload.get("code").and_then(Value::as_str),
        Some("scrub_residue")
    );
    let message = errors[0]
        .payload
        .get("message")
        .and_then(Value::as_str)
        .expect("the error row carries a message");
    assert!(
        message.starts_with("anthropic_api_key at "),
        "the message is `<rule> at <path>`, got {message}"
    );
    assert!(
        !serde_json::to_string(&log)
            .expect("the log serialises")
            .contains("sk-ant-"),
        "the offending text never reaches the store, not even through the error row"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("short")).collect::<Vec<_>>(),
        "dropping a row does not open a gap in seq"
    );
}
