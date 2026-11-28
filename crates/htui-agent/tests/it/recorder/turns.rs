//! The `turns` topic of `recorder`.

use super::*;

// ---------------------------------------------------------------------------------------------
// Criterion 2: coalescing and replay equality
// ---------------------------------------------------------------------------------------------

/// Twenty `assistant_message_chunk` values across two `message_id` groups, interleaved with one
/// `tool_call`, persist as exactly three `assistant_text` rows and one `tool_call` row in `seq`
/// order; replaying the identical vector into a second store yields byte-identical rows
/// (`docs/ANA-4.md` §11 criterion 2).
#[tokio::test]
async fn coalesces_chunks_and_replays_byte_identically() {
    let script: Vec<DriverEnvelope> = (0..10)
        .map(|i| chunk(&format!("a{i} "), "msg-a"))
        .chain(std::iter::once(tool_call("call-1")))
        .chain((10..15).map(|i| chunk(&format!("a{i} "), "msg-a")))
        .chain((15..20).map(|i| chunk(&format!("b{i} "), "msg-b")))
        .collect();
    assert_eq!(
        script
            .iter()
            .filter(|e| matches!(e.event, DriverEvent::AssistantChunk(_)))
            .count(),
        20,
        "the script is the criterion's twenty chunks"
    );

    let chat = chat_spec();
    let scrubber = scrubber();

    let first = open_chat(&chat).await;
    let mut recorder = Recorder::new(&first, &scrubber, chat.step_id, false, None);
    for envelope in script.clone() {
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
    }
    recorder
        .finish()
        .await
        .expect("the recorder must close cleanly");
    let a = rows(&first, chat.step_id).await;

    let kinds: Vec<EventKind> = a.iter().map(|row| row.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::AssistantText,
            EventKind::ToolCall,
            EventKind::AssistantText,
            EventKind::AssistantText
        ],
        "one row per contiguous run, the tool call between them"
    );
    assert_eq!(
        a.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1, 2, 3],
        "seq is gapless from 0 in emission order"
    );
    assert_eq!(text_of(&a[0]), "a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 ");
    assert_eq!(text_of(&a[2]), "a10 a11 a12 a13 a14 ");
    assert_eq!(text_of(&a[3]), "b15 b16 b17 b18 b19 ");
    assert_eq!(
        a[1].tool_call_id.as_deref(),
        Some("call-1"),
        "the tool call id reaches its own column, which idx_session_event_tool joins on"
    );

    let second = open_chat(&chat).await;
    let mut recorder = Recorder::new(&second, &scrubber, chat.step_id, false, None);
    for envelope in script {
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
    }
    recorder
        .finish()
        .await
        .expect("the recorder must close cleanly");
    let b = rows(&second, chat.step_id).await;

    assert_eq!(
        a, b,
        "the same fixture replayed twice yields identical rows"
    );
    assert_eq!(
        serde_json::to_string(&a).expect("rows serialise"),
        serde_json::to_string(&b).expect("rows serialise"),
        "byte-identical, not merely equal: no wall-clock and no scheduling dependency"
    );
}

// ---------------------------------------------------------------------------------------------
// Criterion 3: `seq`, `turn` and the prompt digest
// ---------------------------------------------------------------------------------------------

/// A prompt, two follow-ups and their turns: `seq` gapless `0..n`, `turn` `0,1,2`, the `prompt`
/// row at `seq = 0` / `turn = 0` / `role = htui`, and its payload `digest` equal to the digest the
/// recorder wrote through `set_step_usage` (`docs/ANA-4.md` §11 criterion 3).
#[tokio::test]
async fn seq_is_gapless_turns_count_and_digest_reaches_the_step() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt(
            "summarise the backlog",
            json!([{"name": "task", "tokens": 4, "trimmed": false}]),
            at(),
        )
        .await
        .expect("the prompt row must land");
    recorder
        .record(chunk("first answer", "m1"))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    recorder
        .record_follow_up("and the risks?", at())
        .await
        .expect("the follow-up row must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    recorder
        .record_follow_up("thanks, stop there", at())
        .await
        .expect("the follow-up row must land");
    let summary = recorder
        .finish()
        .await
        .expect("the recorder must close cleanly");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("the log is short")).collect::<Vec<_>>(),
        "seq is gapless 0..n with exactly one writer"
    );
    assert_eq!(log[0].seq, 0, "the prompt is seq 0");
    assert_eq!(log[0].turn, 0, "the prompt is turn 0");
    assert_eq!(log[0].kind, EventKind::Prompt);
    assert_eq!(
        log[0].role,
        EventRole::Htui,
        "`htui` authors the prompt row"
    );

    let turns: Vec<i32> = log
        .iter()
        .filter(|row| matches!(row.kind, EventKind::Prompt | EventKind::FollowUp))
        .map(|row| row.turn)
        .collect();
    assert_eq!(turns, vec![0, 1, 2], "turn increments once per follow-up");
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::FollowUp)
            .map(|row| row.role)
            .collect::<Vec<_>>(),
        vec![EventRole::User, EventRole::User],
        "a follow-up is the user's row"
    );

    let expected = htui_core::prompt::digest::sha256_hex_bytes(b"summarise the backlog");
    let digest = log[0]
        .payload
        .get("digest")
        .and_then(Value::as_str)
        .expect("the prompt payload carries a digest");
    assert_eq!(digest, expected, "sha256 over the assembled prompt text");
    assert_eq!(
        summary.prompt_digest.as_deref(),
        Some(expected.as_str()),
        "the summary reports the same digest"
    );

    let carried: Vec<Option<String>> = store
        .usage_calls()
        .into_iter()
        .map(|call| call.prompt_digest)
        .collect();
    assert_eq!(
        carried.iter().filter(|d| d.is_some()).count(),
        1,
        "the digest is computed once and written once; later usage writes pass None"
    );
    assert_eq!(
        carried.into_iter().flatten().next(),
        Some(expected),
        "run_step.prompt_digest is the payload digest (X8: Some until milestone 9)"
    );
}

/// `sha256` of a string, as the lowercase hex the recorder writes.
fn sha256_hex(text: &str) -> String {
    htui_core::prompt::digest::sha256_hex(text)
}

/// `payload.digest` of a row.
fn digest_of(row: &SessionEvent) -> &str {
    row.payload
        .get("digest")
        .and_then(Value::as_str)
        .expect("the prompt payload carries a digest")
}

/// MOD-33 D271: the payload stores the text that was sent, and the digest is over the text ANA-5
/// supplies for digesting. The one digest is the payload's, the summary's and `run_step`'s.
#[tokio::test]
async fn a_split_prompt_stores_the_sent_text_and_digests_the_digest_text() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt_digesting("A x Z", "A [s] Z", json!([]), at())
        .await
        .expect("the prompt row must land");
    let summary = recorder
        .finish()
        .await
        .expect("the recorder must close cleanly");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log[0].seq, 0);
    assert_eq!(log[0].kind, EventKind::Prompt);
    assert_eq!(
        text_of(&log[0]),
        "A x Z",
        "the payload stores the sent text"
    );
    let expected = sha256_hex("A [s] Z");
    assert_eq!(
        digest_of(&log[0]),
        expected,
        "the digest is over the digest text"
    );
    assert_ne!(
        digest_of(&log[0]),
        sha256_hex("A x Z"),
        "the digest is not over the sent text"
    );
    assert!(
        log[0].payload.get("digest_text").is_none(),
        "the digest text is never persisted"
    );
    assert_eq!(
        summary.prompt_digest.as_deref(),
        Some(expected.as_str()),
        "the summary reports the same digest"
    );
    let carried: Vec<String> = store
        .usage_calls()
        .into_iter()
        .filter_map(|call| call.prompt_digest)
        .collect();
    assert_eq!(
        carried,
        vec![expected],
        "run_step.prompt_digest is the digest-text digest, written once"
    );
}

/// `record_prompt(t, …)` and `record_prompt_digesting(t, t, …)` write the same row and the same
/// digest, and that digest is the fixed `sha256` over the **masked** text
/// (`use [REDACTED] for the backlog`), so a prompt whose text the scrubber masks still digests as
/// the chat path always did. What this pins is the observable output; that `record_prompt`
/// *delegates* to `record_prompt_digesting` is structural (`record.rs`), and a copy with the same
/// output would pass too.
#[tokio::test]
async fn record_prompt_is_the_split_with_one_string() {
    let text = format!("use {SECRET} for the backlog");
    let sections = json!([{"name": "task", "tokens": 4, "trimmed": false}]);
    let scrubber = scrubber();

    let plain_chat = chat_spec();
    let plain_store = open_chat(&plain_chat).await;
    let mut plain = Recorder::new(&plain_store, &scrubber, plain_chat.step_id, false, None);
    plain
        .record_prompt(&text, sections.clone(), at())
        .await
        .expect("the prompt row must land");
    let plain_summary = plain.finish().await.expect("the recorder must close");

    let split_chat = chat_spec();
    let split_store = open_chat(&split_chat).await;
    let mut split = Recorder::new(&split_store, &scrubber, split_chat.step_id, false, None);
    split
        .record_prompt_digesting(&text, &text, sections, at())
        .await
        .expect("the prompt row must land");
    let split_summary = split.finish().await.expect("the recorder must close");

    let plain_log = rows(&plain_store, plain_chat.step_id).await;
    let split_log = rows(&split_store, split_chat.step_id).await;
    assert_eq!(plain_log.len(), 1);
    assert_eq!(split_log.len(), 1);
    let (a, b) = (&plain_log[0], &split_log[0]);
    assert_eq!(a.seq, b.seq);
    assert_eq!(a.turn, b.turn);
    assert_eq!(a.kind, b.kind);
    assert_eq!(a.role, b.role);
    assert_eq!(
        a.payload, b.payload,
        "same masked text, sections and digest"
    );
    assert_eq!(a.at, b.at);
    assert_eq!(
        text_of(a),
        "use [REDACTED] for the backlog",
        "the secret is masked in the stored text"
    );
    assert_eq!(
        digest_of(a),
        sha256_hex("use [REDACTED] for the backlog"),
        "the digest is over the scrubbed text"
    );
    assert_eq!(plain_summary.prompt_digest, split_summary.prompt_digest);
    assert_eq!(
        plain_summary.prompt_digest.as_deref(),
        Some(digest_of(a)),
        "the summary carries the payload digest"
    );
}

/// The digest text goes through the same scrubber before it is hashed (ANA-5 §4.7's "scrub before
/// digest"), so a known secret in it never shapes the digest.
#[tokio::test]
async fn a_secret_in_the_digest_text_is_masked_before_the_hash() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt_digesting("A x Z", &format!("A {SECRET} Z"), json!([]), at())
        .await
        .expect("the prompt row must land");
    let summary = recorder
        .finish()
        .await
        .expect("the recorder must close cleanly");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        text_of(&log[0]),
        "A x Z",
        "the payload stores the sent text"
    );
    let expected = sha256_hex("A [REDACTED] Z");
    assert_eq!(
        digest_of(&log[0]),
        expected,
        "the digest is over the masked digest text"
    );
    assert_eq!(summary.prompt_digest.as_deref(), Some(expected.as_str()));
}

/// A credential-shaped digest text refuses the prompt through the same `refuse` path a
/// credential-shaped prompt payload takes: no prompt row, one `scrub_residue` row naming
/// `/digest_text`, no digest anywhere. Unreachable in production (the stand-in is fixed); the case
/// pins the path the refusal names.
#[tokio::test]
async fn residue_in_the_digest_text_refuses_the_prompt() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt_digesting(
            "A x Z",
            "A sk-ant-api03-abcdefghijklmnopqrstuvwx Z",
            json!([]),
            at(),
        )
        .await
        .expect("a refused prompt is not a recording failure");
    let outcome = recorder.finish().await;

    assert!(
        matches!(outcome, Err(RecordError::Unmasked(_))),
        "finish reports the residue, got {outcome:?}"
    );
    let log = rows(&store, chat.step_id).await;
    assert!(
        log.iter().all(|row| row.kind != EventKind::Prompt),
        "no prompt row is written"
    );
    assert_eq!(log.len(), 1, "exactly one row: the refusal");
    assert_eq!(log[0].seq, 0);
    assert_eq!(log[0].kind, EventKind::Error);
    assert_eq!(
        log[0].payload.get("code").and_then(Value::as_str),
        Some("scrub_residue")
    );
    assert_eq!(
        log[0].payload.get("message").and_then(Value::as_str),
        Some("anthropic_api_key at /digest_text"),
        "the refusal names the digest text"
    );
    assert_eq!(
        step_digest(&store, &chat).await,
        None,
        "no digest reaches the step"
    );
    assert!(
        store
            .usage_calls()
            .into_iter()
            .all(|call| call.prompt_digest.is_none()),
        "no usage write carries a digest"
    );
    assert!(
        !serde_json::to_string(&log)
            .expect("the log serialises")
            .contains("sk-ant-"),
        "the credential never reaches the store"
    );
}

// ---------------------------------------------------------------------------------------------
// Criterion 4: raw retention
// ---------------------------------------------------------------------------------------------

/// `retain_raw = false` leaves every `raw` NULL; the same script with `retain_raw = true`
/// produces the same rows with `raw` populated (`docs/ANA-4.md` §11 criterion 4).
#[tokio::test]
async fn raw_is_null_unless_retained() {
    let script = || {
        vec![
            raw_env(
                DriverEvent::AssistantChunk(TextChunk {
                    text: "hello ".to_owned(),
                    message_id: Some("m1".to_owned()),
                }),
                json!({ "sessionUpdate": "agent_message_chunk", "n": 1 }),
            ),
            raw_env(
                DriverEvent::AssistantChunk(TextChunk {
                    text: "world".to_owned(),
                    message_id: Some("m1".to_owned()),
                }),
                json!({ "sessionUpdate": "agent_message_chunk", "n": 2 }),
            ),
            raw_env(
                DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                }),
                json!({ "stopReason": "end_turn" }),
            ),
        ]
    };

    let chat = chat_spec();
    let scrubber = scrubber();

    let bare = open_chat(&chat).await;
    let mut recorder = Recorder::new(&bare, &scrubber, chat.step_id, false, None);
    for envelope in script() {
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
    }
    recorder.finish().await.expect("close");
    let without = rows(&bare, chat.step_id).await;

    let kept = open_chat(&chat).await;
    let mut recorder = Recorder::new(&kept, &scrubber, chat.step_id, true, None);
    for envelope in script() {
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
    }
    recorder.finish().await.expect("close");
    let with = rows(&kept, chat.step_id).await;

    assert!(
        without.iter().all(|row| row.raw.is_none()),
        "keep_raw_events = false means every row has raw IS NULL"
    );
    assert!(
        with.iter().all(|row| row.raw.is_some()),
        "keep_raw_events = true populates raw on every row"
    );
    assert_eq!(
        without,
        with.iter()
            .map(|row| SessionEvent {
                raw: None,
                ..row.clone()
            })
            .collect::<Vec<_>>(),
        "flipping the flag changes raw and nothing else"
    );
}

// ---------------------------------------------------------------------------------------------
// The remaining D6 obligations
// ---------------------------------------------------------------------------------------------

/// Trigger 4: a run that reaches the 16 KiB bound is cut rather than buffered unboundedly, and
/// the cut is a function of byte counts alone (no timer, `docs/ANA-4.md` §4.1). Since MOD-10 D18
/// it cuts a hold-back before the bound: the scrubber's `hold_back()` trailing bytes are carried
/// into the next row.
#[tokio::test]
async fn chunks_flush_at_the_16_kib_bound() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    let piece = "x".repeat(1024);
    for _ in 0..17 {
        recorder
            .record(chunk(&piece, "m1"))
            .await
            .expect("recording must land");
    }
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    let hold = scrubber.hold_back();
    assert_eq!(log.len(), 2, "17 KiB of chunks is cut once at the bound");
    assert_eq!(
        text_of(&log[0]).len(),
        CHUNK_FLUSH_BYTES - hold,
        "the open run is cut a hold-back before the bound as soon as it reaches 16 KiB"
    );
    assert_eq!(
        text_of(&log[1]).len(),
        1024 + hold,
        "the carried tail and the remainder open a new run"
    );
    assert_eq!(log[0].seq, 0);
    assert_eq!(log[1].seq, 1);
}

/// An unmapped protocol update lands as kind `other` with its body verbatim, which is what makes
/// "every event" hold without a schema change per protocol revision.
#[tokio::test]
async fn other_event_keeps_its_verbatim_body() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    let body = json!({ "sessionId": "sess-1", "modes": ["default", "plan"], "n": 7 });
    recorder
        .record(env(DriverEvent::Other(OtherEvent {
            update: "session_info_update".to_owned(),
            body: body.clone(),
        })))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].kind, EventKind::Other);
    assert_eq!(log[0].role, EventRole::Agent);
    assert_eq!(
        log[0].payload.get("update").and_then(Value::as_str),
        Some("session_info_update")
    );
    assert_eq!(
        log[0].payload.get("body"),
        Some(&body),
        "the body is stored verbatim"
    );
}

/// `usage` rows are deltas; `run_step.usage` is their sum (`docs/ANA-4.md` §4.1, §7).
#[tokio::test]
async fn usage_deltas_sum_into_step_usage() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    for (input, output, cost) in [(10, 5, 100), (20, 7, 250), (0, 3, 1)] {
        recorder
            .record(env(DriverEvent::Usage(UsageEvent {
                input_tokens: Some(input),
                output_tokens: Some(output),
                cost_micros: Some(cost),
                ..UsageEvent::default()
            })))
            .await
            .expect("recording must land");
    }
    let summary = recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log.len(), 3, "each usage report is its own row");
    assert!(log.iter().all(|row| row.kind == EventKind::Usage));

    let expected = json!({
        "input_tokens": 30,
        "output_tokens": 15,
        "cache_read_tokens": Value::Null,
        "cache_write_tokens": Value::Null,
        "cost_micros": 351,
    });
    assert_eq!(summary.usage, expected, "the summary carries the sum");
    let last = store
        .usage_calls()
        .pop()
        .expect("the recorder wrote run_step.usage");
    assert_eq!(
        last.usage, expected,
        "run_step.usage is the sum of the step's usage rows"
    );
}

/// A `usage` row masking made unreadable is **still summed**, because it is still persisted.
///
/// `UsageTotals::from_rows` re-derives `run_step.usage` from every persisted `usage` row (a
/// continued step's starting total, MOD-4 plan D164), so a row the recorder persisted but skipped
/// would make the recorder's document and the log's disagree - for exactly one row shape, which is
/// the kind of divergence nobody finds twice (MOD-2 plan D36). The last assertion is that property
/// stated directly: the recorder's document and `from_rows`' over the very same rows.
#[tokio::test]
async fn an_unreadable_usage_row_is_still_summed_into_step_usage() {
    let chat = chat_spec();
    // A masked `output_tokens` is a string where an `Option<i64>` belongs, so the payload no longer
    // reads back as a `UsageEvent` and the row takes the recorder's unreadable path.
    let scrubber = MaskKey("output_tokens");
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    for (input, output, cost) in [(10, 5, 100), (20, 7, 250)] {
        recorder
            .record(env(DriverEvent::Usage(UsageEvent {
                input_tokens: Some(input),
                output_tokens: Some(output),
                cost_micros: Some(cost),
                ..UsageEvent::default()
            })))
            .await
            .expect("a masked usage key is not a recording failure");
    }
    let summary = recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Usage, EventKind::Usage],
        "each row keeps the kind the unscrubbed event decided"
    );
    assert_eq!(
        log[0].payload.get("output_tokens"),
        Some(&json!("[REDACTED]")),
        "and the masked document is what was persisted"
    );

    let expected = json!({
        "input_tokens": 30,
        "output_tokens": Value::Null,
        "cache_read_tokens": Value::Null,
        "cache_write_tokens": Value::Null,
        "cost_micros": 350,
    });
    assert_eq!(
        summary.usage, expected,
        "the keys masking left readable still count; the masked one adds nothing"
    );
    assert_eq!(
        store
            .usage_calls()
            .pop()
            .expect("an unreadable usage row still dirties run_step.usage")
            .usage,
        expected,
        "and the number reached run_step.usage"
    );
    assert_eq!(
        htui_core::model::UsageTotals::from_rows(&log).to_value(),
        summary.usage,
        "the recorder's sum and a fresh sum over the same persisted rows are one document"
    );
}
