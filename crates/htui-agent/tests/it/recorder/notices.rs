//! The `notices` topic of `recorder`.

use super::*;

// ---------------------------------------------------------------------------------------------
// MOD-4 plan D164: a recorder that continues a step's log
// ---------------------------------------------------------------------------------------------

/// ANA-5 criterion 18's persistence half: a promoted step's handoff is recorded as a `follow_up`
/// at the next turn of the **same** log, never as a second `prompt`, and the step's
/// `prompt_digest` is the original prompt's before and after.
#[tokio::test]
async fn a_handoff_is_a_follow_up_at_the_next_turn_not_a_second_prompt() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;

    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt("implement the item", json!([]), at())
        .await
        .expect("the prompt row must land");
    recorder
        .record(chunk("done, with tests", "m1"))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    let before = recorder.finish().await.expect("close");
    let digest = before
        .prompt_digest
        .clone()
        .expect("the original prompt has a digest");
    let digest_before = step_digest(&store, &chat).await;
    assert_eq!(digest_before.as_deref(), Some(digest.as_str()));

    let tail = rows(&store, chat.step_id).await;
    let last_seq = tail
        .iter()
        .map(|row| row.seq)
        .max()
        .expect("a non-empty log");
    let last_turn = tail
        .iter()
        .map(|row| row.turn)
        .max()
        .expect("a non-empty log");
    let calls_before = store.usage_calls().len();

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    recorder
        .record_follow_up("the handoff: continue from the accepted plan", at())
        .await
        .expect("the handoff row must land");
    recorder
        .record(chunk("continuing", "m2"))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Usage(UsageEvent {
            input_tokens: Some(3),
            ..UsageEvent::default()
        })))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("the log is short")).collect::<Vec<_>>(),
        "one gapless log across both recorders"
    );
    let prompts: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Prompt)
        .collect();
    assert_eq!(prompts.len(), 1, "exactly one prompt row, before and after");
    assert_eq!(prompts[0].seq, 0, "and it is still seq 0");

    let follow_ups: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .collect();
    assert_eq!(follow_ups.len(), 1, "the handoff is one follow_up row");
    assert_eq!(
        follow_ups[0].seq,
        last_seq + 1,
        "right after the log's last row"
    );
    assert_eq!(follow_ups[0].turn, last_turn + 1, "at the next turn");
    assert_eq!(
        text_of(follow_ups[0]),
        "the handoff: continue from the accepted plan"
    );

    assert_eq!(
        step_digest(&store, &chat).await,
        digest_before,
        "run_step.prompt_digest is unchanged"
    );
    let continued = &store.usage_calls()[calls_before..];
    assert!(
        !continued.is_empty(),
        "the continuation wrote run_step.usage"
    );
    assert!(
        continued.iter().all(|call| call.prompt_digest.is_none()),
        "and never offered a digest with it"
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-37 M5: `htui`'s own `other` rows
// ---------------------------------------------------------------------------------------------

/// MOD-37 review L-1: `record_notice` answers what it wrote. A reason quoting the env secret is
/// masked in the row and in the answer alike; a credential-shaped one writes the residue row and
/// answers its `error`, never the notice.
#[tokio::test]
async fn a_notice_answers_the_scrubbed_row_it_wrote() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let notice = |reason: String| OtherEvent {
        update: htui_agent::event::RESUME_FAILED.to_owned(),
        body: json!({ "session_id": "banner-1", "reason": reason }),
    };
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    let masked = recorder
        .record_notice(&notice(format!("token {SECRET} rejected")), at())
        .await
        .expect("the notice row must land");
    let credential = "sk-ant-api03-abcdefghijklmnopqrstuvwx";
    let refused = recorder
        .record_notice(&notice(format!("key {credential}")), at())
        .await
        .expect("a refused notice is not a recording failure");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log.len(), 2, "the masked notice and the residue: {log:?}");
    for (row, answer) in log.iter().zip([&masked, &refused]) {
        assert_eq!(
            *answer,
            htui_agent::replay::envelope_from_row(row).expect("the row replays"),
            "the answer is the row"
        );
        for leaked in [SECRET, credential] {
            assert!(!format!("{answer:?}").contains(leaked), "{answer:?}");
            assert!(!row.payload.to_string().contains(leaked), "{row:?}");
        }
    }
    assert!(
        matches!(&masked.event, DriverEvent::Other(other) if other.update == "resume_failed"),
        "{masked:?}"
    );
    assert!(
        matches!(&refused.event, DriverEvent::Error(error) if error.code == "scrub_residue"),
        "{refused:?}"
    );
}

/// A notice is an `other` row `htui` authors (`role = htui`) in the **current** turn, right after
/// the tail; the next follow-up opens the next turn. Its payload is `{ update, body }`, so the
/// replay reads it back as the same `Other` event the tab was sent.
#[tokio::test]
async fn a_notice_is_htuis_other_row_in_the_current_turn() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;

    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt("implement the item", json!([]), at())
        .await
        .expect("the prompt row must land");
    recorder
        .record(chunk("reading first", "m1"))
        .await
        .expect("recording must land");
    recorder
        .record(tool_call("call-1"))
        .await
        .expect("recording must land");
    recorder
        .record(tool_result("call-1", json!("contents")))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let tail = rows(&store, chat.step_id).await;
    assert_eq!(
        tail.iter().map(|row| (row.seq, row.turn)).max(),
        Some((4, 0)),
        "the fixture: a tail ending at seq 4, turn 0"
    );

    let notice = OtherEvent {
        update: htui_agent::event::RESUME_FAILED.to_owned(),
        body: json!({
            "session_id": "banner-1",
            "reason": "session/load failed: no such session",
            "note": "context not carried; handoff prompt only",
        }),
    };
    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    let written = recorder
        .record_notice(&notice, at())
        .await
        .expect("the notice row must land");
    recorder
        .record_follow_up("the handoff", at())
        .await
        .expect("the follow-up row must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    let past: Vec<&SessionEvent> = log.iter().filter(|row| row.seq > 4).collect();
    assert_eq!(past.len(), 2, "the notice and the follow-up, nothing else");

    let row = past[0];
    assert_eq!(
        (row.seq, row.turn),
        (5, 0),
        "the notice is in the current turn"
    );
    assert_eq!(row.kind, EventKind::Other);
    assert_eq!(row.role, EventRole::Htui, "`htui` authors the notice");
    assert_eq!(
        row.payload,
        json!({ "update": "resume_failed", "body": notice.body }),
        "the payload is the `OtherEvent` itself"
    );
    assert_eq!(
        htui_agent::replay::envelope_from_row(row)
            .expect("the notice replays")
            .event,
        DriverEvent::Other(notice),
        "the replay reads back the event the tab was sent"
    );
    assert_eq!(
        written,
        htui_agent::replay::envelope_from_row(row).expect("the notice replays"),
        "`record_notice` answers the row it wrote (review L-1)"
    );

    let follow_up = past[1];
    assert_eq!(follow_up.kind, EventKind::FollowUp);
    assert_eq!(
        (follow_up.seq, follow_up.turn),
        (6, 1),
        "the next follow-up opens the next turn"
    );
}
