//! The `transcript` topic of `conformance`.

use super::*;

// ---------------------------------------------------------------------------------------------
// Criterion 2: coalescing and replay equality
// ---------------------------------------------------------------------------------------------

/// The script criterion 2 names: twenty chunks across two `message_id` groups with one `tool_call`
/// in the middle.
pub(super) fn coalescing_script() -> Script {
    let mut events: Vec<ScriptEvent> = (0..10).map(|i| chunk(&format!("a{i} "), "msg-a")).collect();
    events.push(tool_call("call-1"));
    events.extend((10..15).map(|i| chunk(&format!("a{i} "), "msg-a")));
    events.extend((15..20).map(|i| chunk(&format!("b{i} "), "msg-b")));
    events.push(done(StopReason::EndTurn));
    Script::one_turn(events)
}

/// Twenty chunks across two `message_id` groups, interleaved with one `tool_call`, persist as
/// exactly three `assistant_text` rows and one `tool_call` row in `seq` order; the same script
/// replayed yields an identical row set (`docs/ANA-4.md` §11 criterion 2).
pub(super) async fn coalesce_across_message_id<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let scrubber = scrubber();

    let (first, mut session, _caps) = open_case(harness, store, coalescing_script(), false).await;
    let first_ref = session.session_ref().cloned();
    let mut recorder = Recorder::new(store, &scrubber, first.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("coalesce_across_message_id: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("coalesce_across_message_id: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("coalesce_across_message_id: the recorder must close cleanly");
    let a = rows(store, first.step_id).await;

    assert_eq!(
        kinds(&a),
        vec![
            EventKind::Prompt,
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::ToolCall,
            EventKind::AssistantText,
            EventKind::AssistantText,
            EventKind::Done,
        ],
        "coalesce_across_message_id: one row per contiguous run, the tool call between them"
    );
    assert_eq!(
        a.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..7).collect::<Vec<_>>(),
        "coalesce_across_message_id: seq is gapless from 0 in emission order"
    );
    assert_eq!(text_of(&a[2]), "a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 ");
    assert_eq!(text_of(&a[4]), "a10 a11 a12 a13 a14 ");
    assert_eq!(text_of(&a[5]), "b15 b16 b17 b18 b19 ");
    assert_eq!(
        a[3].tool_call_id.as_deref(),
        Some("call-1"),
        "coalesce_across_message_id: the call id reaches its own column, which \
         idx_session_event_tool joins on"
    );

    let (second, mut session, _caps) = open_case(harness, store, coalescing_script(), false).await;
    let second_ref = session.session_ref().cloned();
    let mut recorder = Recorder::new(store, &scrubber, second.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("coalesce_across_message_id: the replay's prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("coalesce_across_message_id: the replay must reach done");
    recorder
        .finish()
        .await
        .expect("coalesce_across_message_id: the replay must close cleanly");
    let b = rows(store, second.step_id).await;

    assert_eq!(
        without_identity(&a, first.step_id, first_ref.as_ref()),
        without_identity(&b, second.step_id, second_ref.as_ref()),
        "coalesce_across_message_id: the same fixture replayed twice yields identical rows - \
         `at` included, so no wall-clock and no scheduling dependency"
    );
}

// ---------------------------------------------------------------------------------------------
// Criterion 3: `seq`, `turn` and the prompt digest
// ---------------------------------------------------------------------------------------------

/// A prompt and two follow-ups: `seq` gapless `0..n`, `turn` `0,1,2`, the `prompt` row at
/// `seq = 0` / `turn = 0` / `role = htui` carrying the digest of its own text
/// (`docs/ANA-4.md` §11 criterion 3; that the digest also reaches `run_step.prompt_digest` is
/// `usage_deltas_sum_to_step_usage`, which can see the write).
pub(super) async fn seq_gapless_and_turns<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::turns(vec![
        vec![chunk("first answer", "m1"), done(StopReason::EndTurn)],
        vec![chunk("second answer", "m2"), done(StopReason::EndTurn)],
        vec![chunk("third answer", "m3"), done(StopReason::EndTurn)],
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("seq_gapless_and_turns: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("seq_gapless_and_turns: turn 0 must reach done");
    for text in ["and the risks?", "thanks, stop there"] {
        recorder
            .record_follow_up(text, epoch())
            .await
            .expect("seq_gapless_and_turns: the follow-up row must land");
        session
            .send_follow_up(text.to_owned())
            .await
            .expect("seq_gapless_and_turns: a follow-up after `done` is accepted");
        pump(session.as_mut(), &mut recorder)
            .await
            .expect("seq_gapless_and_turns: the turn must reach done");
    }
    let summary = recorder
        .finish()
        .await
        .expect("seq_gapless_and_turns: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("the log is short")).collect::<Vec<_>>(),
        "seq_gapless_and_turns: seq is gapless 0..n with exactly one writer"
    );
    assert_eq!(log[0].seq, 0, "seq_gapless_and_turns: the prompt is seq 0");
    assert_eq!(
        log[0].turn, 0,
        "seq_gapless_and_turns: the prompt is turn 0"
    );
    assert_eq!(log[0].kind, EventKind::Prompt);
    assert_eq!(
        log[0].role,
        EventRole::Htui,
        "seq_gapless_and_turns: `htui` authors the prompt row"
    );
    assert_eq!(
        log.iter()
            .filter(|row| matches!(row.kind, EventKind::Prompt | EventKind::FollowUp))
            .map(|row| row.turn)
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "seq_gapless_and_turns: turn increments once per follow-up"
    );
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::Done)
            .map(|row| row.turn)
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "seq_gapless_and_turns: every row of a turn carries that turn, the closing `done` included"
    );

    let expected = htui_core::prompt::digest::sha256_hex(PROMPT);
    assert_eq!(
        str_at(&log[0], "digest"),
        Some(expected.as_str()),
        "seq_gapless_and_turns: the prompt payload carries sha256 over the assembled text"
    );
    assert_eq!(
        summary.prompt_digest.as_deref(),
        Some(expected.as_str()),
        "seq_gapless_and_turns: the summary reports the same digest"
    );
    assert_eq!(summary.turns, 3, "seq_gapless_and_turns: three turns");
}

// ---------------------------------------------------------------------------------------------
// Criterion 4: raw retention
// ---------------------------------------------------------------------------------------------

/// `retain_raw = false` leaves every `raw` NULL; the same script with `retain_raw = true` produces
/// the same rows with `raw` populated (`docs/ANA-4.md` §11 criterion 4).
pub(super) async fn raw_iff_retain<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = || {
        Script::one_turn(vec![
            chunk("hello ", "m1"),
            chunk("world", "m1"),
            tool_call("call-1"),
            tool_result("call-1", json!({ "text": "ok" })),
            done(StopReason::EndTurn),
        ])
    };
    let scrubber = scrubber();

    let mut logs = Vec::new();
    for retain_raw in [false, true] {
        let (chat, mut session, _caps) = open_case(harness, store, script(), retain_raw).await;
        let session_ref = session.session_ref().cloned();
        let mut recorder = Recorder::new(store, &scrubber, chat.step_id, retain_raw, None);
        recorder
            .record_prompt(PROMPT, prompt_sections(), epoch())
            .await
            .expect("raw_iff_retain: the prompt row must land");
        pump(session.as_mut(), &mut recorder)
            .await
            .expect("raw_iff_retain: the turn must reach done");
        recorder
            .finish()
            .await
            .expect("raw_iff_retain: the recorder must close cleanly");
        logs.push((chat.step_id, session_ref, rows(store, chat.step_id).await));
    }
    let (bare_step, bare_ref, without) = &logs[0];
    let (kept_step, kept_ref, with) = &logs[1];

    assert!(
        without.iter().all(|row| row.raw.is_none()),
        "raw_iff_retain: keep_raw_events = false means every row has raw IS NULL"
    );
    assert!(
        driver_rows(with).iter().all(|row| row.raw.is_some()),
        "raw_iff_retain: keep_raw_events = true populates raw on every row the driver authored"
    );
    assert!(
        with.iter()
            .filter(|row| row.kind == EventKind::Prompt)
            .all(|row| row.raw.is_none()),
        "raw_iff_retain: a row `htui` authored has no wire message to keep"
    );

    let cleared: Vec<SessionEvent> = with
        .iter()
        .map(|row| SessionEvent {
            raw: None,
            ..row.clone()
        })
        .collect();
    assert_eq!(
        without_identity(without, *bare_step, bare_ref.as_ref()),
        without_identity(&cleared, *kept_step, kept_ref.as_ref()),
        "raw_iff_retain: flipping the flag changes `raw` and nothing else"
    );
}

/// Exactly one `done` per turn precedes the next accepted follow-up (`docs/ANA-4.md` §4.1): a
/// follow-up sent before it is a protocol error, not a queued prompt.
pub(super) async fn done_precedes_next_follow_up<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::turns(vec![
        vec![chunk("still working", "m1"), done(StopReason::EndTurn)],
        vec![chunk("second turn", "m2"), done(StopReason::EndTurn)],
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("done_precedes_next_follow_up: the prompt row must land");

    let banner = session
        .next_event()
        .await
        .expect("done_precedes_next_follow_up: the first pull must not fail")
        .expect("done_precedes_next_follow_up: the session opens with an event");
    recorder
        .record(banner)
        .await
        .expect("done_precedes_next_follow_up: recording must land");
    let early = session.send_follow_up("too early".to_owned()).await;
    assert!(
        matches!(early, Err(DriverError::Transport(_))),
        "done_precedes_next_follow_up: a follow-up before the turn's done is refused, got {early:?}"
    );

    pump(session.as_mut(), &mut recorder)
        .await
        .expect("done_precedes_next_follow_up: turn 0 must reach done");
    recorder
        .record_follow_up("now then", epoch())
        .await
        .expect("done_precedes_next_follow_up: the follow-up row must land");
    session
        .send_follow_up("now then".to_owned())
        .await
        .expect("done_precedes_next_follow_up: a follow-up after done is accepted");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("done_precedes_next_follow_up: turn 1 must reach done");
    recorder
        .finish()
        .await
        .expect("done_precedes_next_follow_up: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let dones: Vec<i32> = log
        .iter()
        .filter(|row| row.kind == EventKind::Done)
        .map(|row| row.seq)
        .collect();
    let follow_up = log
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("done_precedes_next_follow_up: the follow-up is recorded");
    assert_eq!(
        dones.len(),
        2,
        "done_precedes_next_follow_up: one done per turn"
    );
    assert!(
        dones[0] < follow_up.seq && follow_up.seq < dones[1],
        "done_precedes_next_follow_up: the follow-up sits between the two dones, got \
         {dones:?} and {}",
        follow_up.seq
    );
    assert_eq!(
        follow_up.turn, 1,
        "done_precedes_next_follow_up: the follow-up opens turn 1"
    );
    assert!(
        log.iter()
            .filter(|row| row.seq > follow_up.seq)
            .all(|row| row.turn == 1),
        "done_precedes_next_follow_up: every row after the follow-up belongs to turn 1"
    );
}

/// A protocol update this event model does not map lands as kind `other` with its body verbatim,
/// which is what makes "every event" hold without a schema change per protocol revision
/// (`docs/ANA-4.md` §6.1).
pub(super) async fn unknown_update_lands_in_other<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let body = json!({ "commands": ["compact", "review"], "n": 7 });
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::Other(OtherEvent {
            update: "available_commands_update".to_owned(),
            body: body.clone(),
        })),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("unknown_update_lands_in_other: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("unknown_update_lands_in_other: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("unknown_update_lands_in_other: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let row = log
        .iter()
        .find(|row| str_at(row, "update") == Some("available_commands_update"))
        .expect("unknown_update_lands_in_other: the unmapped update is persisted");
    assert_eq!(row.kind, EventKind::Other);
    assert_eq!(row.role, EventRole::Agent);
    assert_eq!(
        row.payload.get("body"),
        Some(&body),
        "unknown_update_lands_in_other: the body is stored verbatim"
    );
}

/// Edit proposals dedupe per `(tool_call_id, path)` **per step**, across a flush: one row for the
/// key, updated in place, never written twice (`docs/ANA-4.md` §4.3, §11 criterion 6, plan D6/D77).
///
/// The case name is unchanged and its **script is not** (T46). It used to write the same path twice
/// with nothing in between, which only ever exercised the buffer-scoped half of the rule — and a
/// fake that never flushes mid-call is precisely why a transport-neutral suite reported criterion 6
/// as holding while `agy` was leaving three rows for one file write in production. The assistant
/// chunk between the two writes is the flush: it forces the open buffer out on the kind change,
/// which is what used to clear the dedup index and open a second row.
///
/// The two writes to `src/a.rs` **differ**, so what is proved is the general rule and not the
/// suppression of a byte-identical repeat: the surviving row has to carry the *second* write's
/// content, at the *first* write's `seq` (plan D77 reserves the `seq` at announcement and holds only
/// the row). `src/b.rs` is the control — a different path under the same call is a different key and
/// keeps its own row.
///
/// **Two arms, one case** (plan D80), gated on `caps.edit_proposals`, and the **script is the
/// same**: a transport that cannot propose an edit still sees the three writes, it just surfaces
/// them the only way it can. §4.3 (`:545-546`) says what that is — "surfaces them only as post-hoc
/// `Edit`/`Write` tool calls" — so the second arm asserts zero `edit_proposal` rows and three
/// `tool_call` rows in script order. **Calls do not dedupe**, and that is the point of the arm:
/// the same file written twice is two things that happened, where two *proposals* for one file are
/// one pending change. A transport that deduped its calls to look like it had passed the first arm
/// would be losing a row the user needs.
pub(super) async fn edit_proposal_deduped_per_call_and_path<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let proposal = |path: &str, diff: &str, accepted: Option<bool>| {
        ScriptEvent::Emit(DriverEvent::EditProposal(EditProposalEvent {
            tool_call_id: Some("call-1".to_owned()),
            path: path.to_owned(),
            diff: diff.to_owned(),
            accepted,
        }))
    };
    let script = Script::one_turn(vec![
        proposal("src/a.rs", "@@ first", None),
        proposal("src/b.rs", "@@ other file", None),
        // The flush the live defect needed. Any of §4.1's triggers would do — live it was the
        // permission park/answer — and a kind change is the one every binding can produce.
        chunk("thinking about it ", "m1"),
        proposal("src/a.rs", "@@ second", Some(true)),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("edit_proposal_deduped_per_call_and_path: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("edit_proposal_deduped_per_call_and_path: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("edit_proposal_deduped_per_call_and_path: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    if !caps.edit_proposals {
        edits_surface_as_post_hoc_tool_calls(&log);
        return;
    }
    let edits: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::EditProposal)
        .collect();
    assert_eq!(
        edits.len(),
        2,
        "edit_proposal_deduped_per_call_and_path: one row per (tool_call_id, path), not one per \
         proposal"
    );
    assert_eq!(str_at(edits[0], "path"), Some("src/a.rs"));
    // `contains`, not `==` (amended in milestone 3). ANA-4 §4.3: no ACP shape carries a diff, so a
    // transport that speaks the protocol synthesizes the unified text from `oldText`/`newText` and
    // the script's marker survives *inside* it. Demanding equality would demand that a transport
    // put the script's string on the wire verbatim, which is a fact about the fake and not about
    // the contract. What the case is for — one row per `(tool_call_id, path)`, updated in place,
    // carrying the last proposal's content and its `accepted` — is unchanged.
    assert!(
        str_at(edits[0], "diff").is_some_and(|diff| diff.contains("@@ second")),
        "edit_proposal_deduped_per_call_and_path: the buffered row is updated in place: {:?}",
        str_at(edits[0], "diff")
    );
    assert_eq!(
        edits[0].payload.get("accepted").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(str_at(edits[1], "path"), Some("src/b.rs"));

    // The reservation, which is the half a row count cannot see: the surviving row sits where it
    // was **announced**, ahead of the row whose flush used to break the rule, even though it was
    // written after it. Replay reads by `seq`, so this is what keeps the transcript's order true.
    let flushed = log
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("edit_proposal_deduped_per_call_and_path: the chunk between the writes is a row");
    assert!(
        edits[0].seq < flushed.seq && edits[1].seq < flushed.seq,
        "edit_proposal_deduped_per_call_and_path: an `edit_proposal` reserves its `seq` at the \
         announcement: {} and {} against {}",
        edits[0].seq,
        edits[1].seq,
        flushed.seq
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("a case's log is short")).collect::<Vec<_>>(),
        "edit_proposal_deduped_per_call_and_path: and `seq` is still gapless 0..n"
    );
}

/// `edit_proposal_deduped_per_call_and_path` over a transport that reports
/// `caps.edit_proposals: false` (plan D80, `docs/ANA-4.md` §4.3 `:545-546`).
///
/// The same three writes, surfaced the only way a transport with no proposal channel can surface
/// them: as post-hoc `Edit`/`Write` tool calls, after the fact rather than before it. So the
/// dedup rule has nothing to apply to — **zero** `edit_proposal` rows, the negative this arm owes
/// — and what the log must carry instead is one `edit`-kinded call per write, in script order,
/// each with its result. Three, not two: a write that already happened is not a pending change
/// waiting to be superseded, so the second write to `src/a.rs` is its own row and a transport that
/// collapsed it would be hiding an edit from the user.
pub(super) fn edits_surface_as_post_hoc_tool_calls(log: &[SessionEvent]) {
    assert!(
        !log.iter().any(|row| row.kind == EventKind::EditProposal),
        "edit_proposal_deduped_per_call_and_path: a transport that reports no proposal channel \
         writes no `edit_proposal` row: {:?}",
        kinds(log)
    );

    let calls: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolCall)
        .collect();
    assert_eq!(
        calls.len(),
        3,
        "edit_proposal_deduped_per_call_and_path: one call per write, and calls do not dedupe: \
         {:?}",
        kinds(log)
    );
    assert!(
        calls
            .iter()
            .all(|row| str_at(row, "tool_kind") == Some(ToolKind::Edit.as_str())),
        "edit_proposal_deduped_per_call_and_path: a write is an `edit`-kinded call: {:?}",
        calls
            .iter()
            .map(|row| str_at(row, "tool_kind"))
            .collect::<Vec<_>>()
    );
    let paths: Vec<Option<&str>> = calls
        .iter()
        .map(|row| {
            row.payload
                .get("locations")
                .and_then(|locations| locations.get(0))
                .and_then(|location| location.get("path"))
                .and_then(Value::as_str)
        })
        .collect();
    assert_eq!(
        paths,
        vec![Some("src/a.rs"), Some("src/b.rs"), Some("src/a.rs")],
        "edit_proposal_deduped_per_call_and_path: each call names the file it wrote, in script \
         order"
    );

    let results: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::ToolResult)
        .collect();
    assert_eq!(
        results.len(),
        3,
        "edit_proposal_deduped_per_call_and_path: every call is closed by its own result"
    );
    assert!(
        calls.iter().all(|call| results
            .iter()
            .any(|result| result.tool_call_id == call.tool_call_id)),
        "edit_proposal_deduped_per_call_and_path: and each result names the call it closed"
    );

    let flushed = log
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("edit_proposal_deduped_per_call_and_path: the chunk between the writes is a row");
    assert!(
        calls[1].seq < flushed.seq && flushed.seq < calls[2].seq,
        "edit_proposal_deduped_per_call_and_path: the text the agent wrote between the second and \
         third write sits between them: {} < {} < {}",
        calls[1].seq,
        flushed.seq,
        calls[2].seq
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("a case's log is short")).collect::<Vec<_>>(),
        "edit_proposal_deduped_per_call_and_path: and `seq` is still gapless 0..n"
    );
    assert_eq!(
        log.last().map(|row| row.kind),
        Some(EventKind::Done),
        "edit_proposal_deduped_per_call_and_path: `done` closes the log"
    );
}

/// Flush trigger 4: a coalesced run is cut when it reaches [`CHUNK_FLUSH_BYTES`] rather than
/// buffered unboundedly, and the cut is a function of byte counts alone - no timer, so replay
/// stays deterministic (`docs/ANA-4.md` §4.1, §11 criterion 2). Since MOD-10 D18 the cut is a
/// hold-back before the bound: the scrubber's `hold_back()` trailing bytes are carried into the
/// next row, so a known secret still arriving is not split across two rows, nor is a credential
/// whose not-yet-matching prefix fits in the hold-back (`jwt` and a prose-shaped `sk-` body do
/// not; the residuals are documented on the recorder's seam).
pub(super) async fn chunk_flush_at_16kib<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let piece = "x".repeat(1024);
    let mut events: Vec<ScriptEvent> = (0..17).map(|_| chunk(&piece, "m1")).collect();
    events.push(done(StopReason::EndTurn));
    let scrubber = scrubber();
    let (chat, mut session, _caps) =
        open_case(harness, store, Script::one_turn(events), false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("chunk_flush_at_16kib: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("chunk_flush_at_16kib: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("chunk_flush_at_16kib: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let texts: Vec<usize> = log
        .iter()
        .filter(|row| row.kind == EventKind::AssistantText)
        .map(|row| text_of(row).len())
        .collect();
    let hold = scrubber.hold_back();
    assert_eq!(
        texts,
        vec![CHUNK_FLUSH_BYTES - hold, 1024 + hold],
        "chunk_flush_at_16kib: 17 KiB of chunks is cut once, a hold-back before the bound, and the \
         carried tail opens the next run"
    );
}

// ---------------------------------------------------------------------------------------------
// The session banner and the scrubber
// ---------------------------------------------------------------------------------------------

/// The step's first `other` row is the `session_started` banner and it carries the agent-side
/// session id.
///
/// A downstream contract, not an internal detail: `docs/ANA-2.md` §4.8 resumes a promoted step by
/// querying exactly this row, because the id has no column in ANA-9 and MOD-2 chose a row over a
/// migration (`docs/ANA-4.md` §4.4). The payload nests the banner under `body` because
/// `OtherEvent` is `{ update, body }`; ANA-4 §4.4 writes the same keys flat.
pub(super) async fn session_banner_is_first_other_row<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::one_turn(vec![
        chunk("hello", "m1"),
        ScriptEvent::Emit(DriverEvent::Other(OtherEvent {
            update: "config_option_update".to_owned(),
            body: json!({ "options": [] }),
        })),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let session_ref = session
        .session_ref()
        .cloned()
        .expect("session_banner_is_first_other_row: the transport reports a session id");
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("session_banner_is_first_other_row: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("session_banner_is_first_other_row: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("session_banner_is_first_other_row: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let banner = log
        .iter()
        .find(|row| row.kind == EventKind::Other)
        .expect("session_banner_is_first_other_row: the step has an `other` row");
    assert_eq!(
        str_at(banner, "update"),
        Some("session_started"),
        "session_banner_is_first_other_row: the first `other` row is the banner"
    );
    assert_eq!(
        banner.seq, 1,
        "session_banner_is_first_other_row: the banner is the session's first event, right after \
         the prompt"
    );
    assert_eq!(
        banner
            .payload
            .get("body")
            .and_then(|body| body.get("session_id"))
            .and_then(Value::as_str),
        Some(session_ref.as_str()),
        "session_banner_is_first_other_row: the row carries the id `session/load` needs \
         (ANA-2 §4.8)"
    );
    // **Present, and `null` or a positive integer** (blueprint E-5). Not `== 1`, which is what this
    // asserted while ACP was the only protocol in the tree: a transport that negotiates no version
    // — a CLI dialect has none to negotiate (plan D84) — would have failed a case about the
    // *banner*, for a key that is honestly absent. `null` is that transport saying so, which is a
    // different fact from a transport that forgot the key, and the presence check is what still
    // separates them. Both existing bindings report `1` and are unchanged by this.
    let version = banner
        .payload
        .get("body")
        .and_then(|body| body.get("protocol_version"))
        .expect(
            "session_banner_is_first_other_row: the banner carries `protocol_version`, whether or \
             not this transport negotiated one",
        );
    assert!(
        version.is_null() || version.as_i64().is_some_and(|version| version > 0),
        "session_banner_is_first_other_row: the banner reports the negotiated protocol version, or \
         `null` where the transport negotiates none: {version:?}"
    );
}

/// A value from `SessionSpec.env` that reaches a payload or a `raw` blob is `[REDACTED]` in the
/// persisted row (`R-SEC-3`, `docs/ANA-4.md` §9: scrub before either write path).
pub(super) async fn env_values_masked_in_rows<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::one_turn(vec![
        chunk(&format!("the token is {SECRET}"), "m1"),
        tool_call("call-1"),
        tool_result(
            "call-1",
            json!({ "text": format!("export {SECRET_ENV_KEY}={SECRET} && run") }),
        ),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    // `retain_raw`, so the `raw` column is under the same rule as the payload.
    let (chat, mut session, _caps) = open_case(harness, store, script, true).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, true, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("env_values_masked_in_rows: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("env_values_masked_in_rows: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("env_values_masked_in_rows: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let rendered = serde_json::to_string(&log).expect("the log serialises");
    assert!(
        !rendered.contains(SECRET),
        "env_values_masked_in_rows: no persisted row may carry an env value, payload or raw"
    );
    assert!(
        rendered.contains("[REDACTED]"),
        "env_values_masked_in_rows: the occurrence is masked, not dropped"
    );
    let text = log
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("env_values_masked_in_rows: the assistant row is persisted");
    assert_eq!(text_of(text), "the token is [REDACTED]");
    let result = log
        .iter()
        .find(|row| row.kind == EventKind::ToolResult)
        .expect("env_values_masked_in_rows: the tool result is persisted");
    assert!(
        result.raw.is_some(),
        "env_values_masked_in_rows: the wire message is kept, and masked with the payload"
    );
}

/// Fail-closed (`R-SEC-3`, plan D6): a credential the scrubber could not mask blocks that row's
/// write entirely, leaves one `error { code: "scrub_residue" }` in its place with no gap in `seq`,
/// and makes `finish` report [`RecordError::Unmasked`].
pub(super) async fn scrub_residue_refuses_write<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    let script = Script::one_turn(vec![
        chunk("before", "m1"),
        tool_call("call-1"),
        tool_result(
            "call-1",
            json!({ "output": format!("leaked {RESIDUE} here") }),
        ),
        chunk("after", "m2"),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let mut recorder = Recorder::new(store, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("scrub_residue_refuses_write: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("scrub_residue_refuses_write: a refused row is not a recording failure");
    let outcome = recorder.finish().await;

    assert!(
        matches!(outcome, Err(RecordError::Unmasked(_))),
        "scrub_residue_refuses_write: finish reports the residue, got {outcome:?}"
    );

    let log = rows(store, chat.step_id).await;
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::ToolResult)
            .count(),
        0,
        "scrub_residue_refuses_write: the offending row is dropped entirely"
    );
    let errors: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Error)
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "scrub_residue_refuses_write: exactly one scrub_residue row in its place"
    );
    assert_eq!(errors[0].role, EventRole::Htui);
    assert_eq!(str_at(errors[0], "code"), Some("scrub_residue"));
    assert!(
        !serde_json::to_string(&log)
            .expect("the log serialises")
            .contains("sk-ant-"),
        "scrub_residue_refuses_write: the offending text never reaches the store, not even through \
         the error row"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..i32::try_from(log.len()).expect("the log is short")).collect::<Vec<_>>(),
        "scrub_residue_refuses_write: dropping a row does not open a gap in seq"
    );
}
