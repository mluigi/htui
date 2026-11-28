//! Tests of `record`.
#![cfg(all(test, feature = "test-support"))]

use core::sync::atomic::{AtomicUsize, Ordering};

use chrono::TimeDelta;
use chrono::{DateTime, Utc};
use htui_core::fixtures::ids;
use htui_core::model::{
    ChatRunSpec, EventKind, EventRole, RunStep, SessionEvent, StepId, UsageTotals,
};
use htui_core::scrub::{MinimalScrubber, Scrubber, Unmasked};
use htui_core::store::{MemStore, ReadStore, StepFence, WriteStore};
use serde_json::{Value, json};

use super::{
    CHUNK_FLUSH_BYTES, ChunkMark, MarkSplit, Recorder, RecorderSummary, joined_raw_leaves,
    scrubbed_text, seam_cut, split_marks,
};
use crate::event::{DoneEvent, DriverEnvelope, DriverEvent, StopReason, TextChunk, UsageEvent};

/// A fixed capture time, so a persisted row is a function of the script alone.
fn at() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_788_393_600_000).expect("the demo epoch is a valid instant")
}

fn scrubber() -> MinimalScrubber {
    MinimalScrubber::new(["fake-secret-9f8e7d".to_owned()])
}

fn env(event: DriverEvent) -> DriverEnvelope {
    DriverEnvelope {
        event,
        raw: None,
        at: at(),
    }
}

fn chunk(text: &str) -> DriverEnvelope {
    env(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m-continued".to_owned()),
    }))
}

fn done() -> DriverEnvelope {
    env(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

fn usage(input: i64) -> DriverEnvelope {
    env(DriverEvent::Usage(UsageEvent {
        input_tokens: Some(input),
        ..UsageEvent::default()
    }))
}

/// A demo store with one run and one step minted: the step a promotion continues.
async fn open_step() -> (MemStore, ChatRunSpec) {
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    let store = MemStore::demo();
    store
        .start_chat_run(&chat)
        .await
        .expect("the run and its step must mint");
    (store, chat)
}

fn row(step: StepId, seq: i32, turn: i32, kind: EventKind, payload: Value) -> SessionEvent {
    let role = match kind {
        EventKind::Prompt => EventRole::Htui,
        EventKind::FollowUp => EventRole::User,
        _ => EventRole::Agent,
    };
    SessionEvent {
        run_step_id: step,
        seq,
        turn,
        kind,
        role,
        tool_call_id: None,
        payload,
        raw: None,
        at: at(),
    }
}

/// The pre-promotion log of a graph step: seq `0..=5`, turns 0 and 1.
fn earlier_log(step: StepId) -> Vec<SessionEvent> {
    vec![
        row(
            step,
            0,
            0,
            EventKind::Prompt,
            json!({ "text": "implement it", "digest": "d0" }),
        ),
        row(
            step,
            1,
            0,
            EventKind::AssistantText,
            json!({ "text": "on it" }),
        ),
        row(
            step,
            2,
            0,
            EventKind::Done,
            json!({ "stop_reason": "end_turn" }),
        ),
        row(
            step,
            3,
            1,
            EventKind::FollowUp,
            json!({ "text": "and the tests" }),
        ),
        row(
            step,
            4,
            1,
            EventKind::AssistantText,
            json!({ "text": "added" }),
        ),
        row(
            step,
            5,
            1,
            EventKind::Done,
            json!({ "stop_reason": "end_turn" }),
        ),
    ]
}

/// Writes `rows` as the step's log and reads it back the way a caller would: through
/// `ReadStore::step_events`.
async fn seed(store: &MemStore, step: StepId, rows: &[SessionEvent]) -> Vec<SessionEvent> {
    store
        .append_events(StepFence::Unleased, rows)
        .await
        .expect("the earlier log must land");
    log(store, step).await
}

async fn log(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("reading the log must not fail")
        .expect("the step has a log")
}

async fn step_row(store: &MemStore, chat: &ChatRunSpec) -> RunStep {
    store
        .run_steps(chat.run_id)
        .await
        .expect("reading the steps must not fail")
        .into_iter()
        .find(|step| step.id == chat.step_id)
        .expect("the minted step is there")
}

async fn finish(recorder: Recorder<'_, MemStore>) -> RecorderSummary {
    recorder
        .finish()
        .await
        .expect("the recorder must close cleanly")
}

/// `seq` resumes past the last persisted row and `turn` stays the last turn's: the log stays
/// gapless with one writer (module doc item 2).
#[tokio::test]
async fn a_continued_recorder_starts_after_the_last_seq_and_turn() {
    let (store, chat) = open_step().await;
    let scrubber = scrubber();
    let tail = seed(&store, chat.step_id, &earlier_log(chat.step_id)).await;

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    recorder
        .record(chunk("one more thing"))
        .await
        .expect("recording must land");
    let summary = finish(recorder).await;

    let rows = log(&store, chat.step_id).await;
    assert_eq!(
        rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..=6).collect::<Vec<_>>(),
        "the continuation's first row is seq 6, with no gap and no overwrite"
    );
    assert_eq!(rows[6].kind, EventKind::AssistantText);
    assert_eq!(
        rows[6].turn, 1,
        "a row before any follow-up is the last turn's"
    );
    assert_eq!(summary.seq, 7, "the next unused seq");
    assert_eq!(summary.turns, 2, "turns is the last turn plus one");
}

/// `record_follow_up` on a continued recorder opens the turn after the log's last one, and the
/// rows that answer it carry that turn.
#[tokio::test]
async fn a_continued_follow_up_opens_the_next_turn() {
    let (store, chat) = open_step().await;
    let scrubber = scrubber();
    let tail = seed(&store, chat.step_id, &earlier_log(chat.step_id)).await;

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    recorder
        .record_follow_up("keep going", at())
        .await
        .expect("the follow-up row must land");
    recorder
        .record(chunk("continuing"))
        .await
        .expect("recording must land");
    recorder.record(done()).await.expect("recording must land");
    let summary = finish(recorder).await;

    let rows = log(&store, chat.step_id).await;
    let new: Vec<&SessionEvent> = rows.iter().filter(|row| row.seq > 5).collect();
    assert_eq!(new.len(), 3, "follow-up, answer, done");
    assert_eq!(new[0].kind, EventKind::FollowUp);
    assert_eq!(new[0].role, EventRole::User);
    assert_eq!(new[0].seq, 6);
    assert_eq!(new[0].turn, 2, "the turn after the log's last");
    assert_eq!(
        new.iter().map(|row| row.turn).collect::<Vec<_>>(),
        vec![2, 2, 2],
        "every row of the new turn carries its number"
    );
    assert_eq!(new[1].kind, EventKind::AssistantText);
    assert_eq!(summary.turns, 3);
}

/// A continued recorder owes no digest: its usage writes pass `None`, so the digest the
/// original prompt wrote survives `finish` (module doc item 3).
#[tokio::test]
async fn a_continued_recorder_never_writes_prompt_digest() {
    let (store, chat) = open_step().await;
    let scrubber = scrubber();
    store
        .set_step_prompt(StepFence::Unleased, chat.step_id, "d0", &json!({}))
        .await
        .expect("the original prompt's digest must land");
    let tail = seed(&store, chat.step_id, &earlier_log(chat.step_id)).await;

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    recorder
        .record(usage(5))
        .await
        .expect("recording must land");
    recorder.record(done()).await.expect("recording must land");
    let summary = finish(recorder).await;

    let step = step_row(&store, &chat).await;
    assert!(step.usage.is_some(), "a usage write did happen");
    assert_eq!(
        step.prompt_digest.as_deref(),
        Some("d0"),
        "the continuation leaves run_step.prompt_digest as the prompt wrote it"
    );
    assert_eq!(summary.prompt_digest, None, "no prompt was recorded here");
}

/// With nothing to continue, a continued recorder starts where a new one would.
#[tokio::test]
async fn continuing_an_empty_log_is_seq_zero_turn_zero() {
    let (store, chat) = open_step().await;
    let scrubber = scrubber();

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &[]);
    recorder
        .record(chunk("first words"))
        .await
        .expect("recording must land");
    recorder.record(done()).await.expect("recording must land");
    let summary = finish(recorder).await;

    let rows = log(&store, chat.step_id).await;
    assert_eq!(
        rows.iter()
            .map(|row| (row.seq, row.turn))
            .collect::<Vec<_>>(),
        vec![(0, 0), (1, 0)],
        "seq from 0, turn 0"
    );
    assert_eq!(summary.seq, 2);
    assert_eq!(
        summary.turns, 0,
        "no turn was opened: no prompt, no follow-up"
    );
}

/// The recorder writes `run_step.usage` whole from its own running total, so a continuation
/// must start from the step's earlier spend rather than from zero (plan D164, amended at
/// fact-check).
#[tokio::test]
async fn a_continued_recorder_keeps_the_step_s_earlier_usage() {
    let (store, chat) = open_step().await;
    let scrubber = scrubber();
    let mut earlier = earlier_log(chat.step_id);
    earlier.push(row(
        chat.step_id,
        6,
        1,
        EventKind::Usage,
        json!({ "input_tokens": 10, "output_tokens": 5, "cost_micros": 40 }),
    ));
    earlier.push(row(
        chat.step_id,
        7,
        1,
        EventKind::Usage,
        json!({ "input_tokens": 20, "output_tokens": 7, "cost_micros": 60 }),
    ));
    let tail = seed(&store, chat.step_id, &earlier).await;
    // The pre-promotion recorder left the column at the earlier spend.
    store
        .set_step_usage(
            StepFence::Unleased,
            chat.step_id,
            UsageTotals::from_rows(&tail).to_value(),
            None,
        )
        .await
        .expect("the earlier spend must land");

    let mut recorder = Recorder::continuing(&store, &scrubber, chat.step_id, false, None, &tail);
    recorder
        .record(usage(5))
        .await
        .expect("recording must land");
    recorder.record(done()).await.expect("recording must land");
    let summary = finish(recorder).await;

    let expected = json!({
        "input_tokens": 35,
        "output_tokens": 12,
        "cache_read_tokens": Value::Null,
        "cache_write_tokens": Value::Null,
        "cost_micros": 100,
    });
    let step = step_row(&store, &chat).await;
    assert_eq!(
        step.usage.as_ref(),
        Some(&expected),
        "run_step.usage is the earlier spend plus the continuation's"
    );
    assert_eq!(summary.usage, expected, "the summary carries the same sum");
}

/// MOD-10 D8 (blueprint A-1): the join is **per JSON pointer**, so the protocol leaves a real
/// wire message carries around its text never land between the two halves of a split value.
/// Keys only address a leaf; their text is never part of the output. The output is ordered by
/// pointer, never by insertion (H-11), which is why the second chunk's keys are out of order.
#[test]
fn joined_raw_leaves_joins_per_pointer_in_chunk_order_and_excludes_keys() {
    let chunks = [
        json!({ "a": "x1", "b": { "c": "y1" } }),
        json!({ "b": { "c": "y2" }, "a": "x2", "k-key": "z" }),
    ];

    let joined = joined_raw_leaves(&chunks);

    assert_eq!(
        joined,
        json!(["x1x2", "y1y2", "z"]),
        "one joined string per pointer, chunk order within a pointer, pointer order overall"
    );
    let rendered = joined.to_string();
    for key in ["\"a\"", "\"b\"", "\"c\"", "k-key"] {
        assert!(
            !rendered.contains(key),
            "a key is never joined text: {key} in {rendered}"
        );
    }
}

/// Array indices are pointer tokens too, and numbers, booleans and nulls are structural: a
/// leaf that is not a string joins nothing.
#[test]
fn joined_raw_leaves_addresses_array_elements_and_skips_non_strings() {
    let chunks = [
        json!({ "list": ["p1", 1, true], "n": null }),
        json!({ "list": ["p2", "q2"], "n": 7 }),
    ];

    assert_eq!(joined_raw_leaves(&chunks), json!(["p1p2", "q2"]));
}

// -----------------------------------------------------------------------------------------
// MOD-10 D18: the flush seam (blueprint §B.2, §D.2 item 16)
// -----------------------------------------------------------------------------------------

/// A resolved value 70 bytes long and not pattern-shaped, so only masking can hide it.
const SECRET70: &str = "zq7-resolved-value-0123456789-abcdefghijklmnopqrstuvwxyz-0123456789ABC";

/// A scrubber that keeps the default `hold_back` (0) has no seam: the caller flushes whole at
/// the bound, as before MOD-10 M3.
#[test]
fn seam_cut_is_none_without_hold_back() {
    let text = "x".repeat(CHUNK_FLUSH_BYTES);
    assert_eq!(seam_cut(&scrubber(), &text, 0), None);
}

/// A complete credential already in the run refuses every prefix that reaches `first`, so no
/// cut can hide it and carrying would only move it: the run is flushed whole (one
/// `scrub_residue` row, as before MOD-10 M3).
#[test]
fn seam_cut_is_none_when_every_prefix_reaching_first_is_refused() {
    let scrubber = scrubber();
    let text = format!(
        "{} sk-ant-api03-abcdefghijklmnopqrstuvwx {}",
        "x".repeat(200),
        "y".repeat(200)
    );
    assert_eq!(seam_cut(&scrubber, &text, scrubber.hold_back()), None);
}

/// A resolved secret that is itself pattern-shaped, still incomplete at the end with 40 bytes
/// (over `anthropic_api_key`'s minimum of 27) in the text: the text is refused whole only
/// because the value is not complete yet. The reference is the longest prefix not refused
/// (it ends 26 bytes into the occurrence), and the cut keeps `hold_back` bytes of that open,
/// so the occurrence lands whole in the tail.
#[test]
fn seam_cut_checks_against_the_longest_clean_prefix_when_the_end_is_refused() {
    let secret = format!("sk-ant-api03-{}", "Q7w9".repeat(20));
    let scrubber = Counting::new(&secret);
    let hold_back = scrubber.hold_back();
    assert_eq!(hold_back, 92);
    let text = format!("{} {}", "x".repeat(300), &secret[..40]);
    assert_eq!(text.len(), 341);
    assert_eq!(scrubbed_text(&scrubber, &text), None, "refused whole");
    let before = scrubber.scrubs();

    let cut = seam_cut(&scrubber, &text, hold_back);

    assert_eq!(cut, Some(327 - hold_back), "the reach is text[..327]");
    assert_eq!(
        scrubber.scrubs() - before,
        1 + 2 + 4 + 2,
        "341, the strides 329 and 317 (12 bytes: 92 / 8), the bisection 323, 326, 327 and 328, \
             then the first candidate's head and tail (R1 M1)"
    );
    let (head, tail) = text.split_at(235);
    assert!(
        !head.contains("sk-"),
        "the occurrence is wholly in the tail"
    );
    assert!(tail.ends_with(&secret[..40]));
}

/// MOD-10 R1 M1: a long pattern-shaped resolved secret (2313 bytes, so `hold_back` is 2312),
/// still incomplete at the bound with 1000 bytes in the run: every end from `len` down to 26
/// bytes into the occurrence is refused. One scrub per char boundary would be about 970
/// scrubs; the strided search and its bisection find the same reference in a bounded few.
#[test]
fn seam_reach_finds_the_reference_in_a_bounded_number_of_scrubs() {
    let secret = format!("sk-ant-api03-{}", &long_secret()[..2300]);
    let scrubber = Counting::new(&secret);
    let hold_back = scrubber.hold_back();
    assert_eq!(hold_back, 2312);
    let text = format!("{} {}", "x".repeat(3000), &secret[..1000]);
    let first = text.floor_char_boundary(text.len() - hold_back);
    // One scrub per char boundary, as before R1: the longest clean prefix.
    let longest = (first..=text.len())
        .rev()
        .find(|&end| scrubbed_text(&scrubber.inner, &text[..end]).is_some())
        .expect("the text before the occurrence is clean");
    assert_eq!(
        longest, 3027,
        "26 bytes into the occurrence, under the rule's 27"
    );
    let before = scrubber.scrubs();

    let (reach, whole) = super::seam_reach(&scrubber, &text, first).expect("a clean prefix");

    assert_eq!(reach.len(), longest);
    assert_eq!(
        scrubbed_text(&scrubber.inner, reach).as_deref(),
        Some(whole.as_str())
    );
    let scrubs = scrubber.scrubs() - before;
    assert!(
        scrubs <= super::SEAM_REACH_STRIDES + 12,
        "{scrubs} scrubs: `len`, the strides and a bisection of one stride"
    );
}

/// The first candidate (`len - hold_back`) lands inside a complete secret, which `whole` masks
/// and neither half does: the cut moves back by one more `hold_back`, past the secret's start.
#[test]
fn seam_cut_moves_back_over_a_complete_secret() {
    let scrubber = MinimalScrubber::new([SECRET70.to_owned()]);
    let hold_back = scrubber.hold_back();
    assert_eq!(hold_back, 75, "max(70, PATTERN_HOLD_BACK) - 1");
    let text = format!("{}{SECRET70}{}", "x".repeat(200), "x".repeat(10));
    assert_eq!(text.len(), 280);

    let cut = seam_cut(&scrubber, &text, hold_back);

    assert_eq!(
        cut,
        Some(280 - 2 * hold_back),
        "205 is inside the secret at [200, 270); 130 is before it"
    );
}

/// A secret echoed in lines so short that every stepped candidate lands inside a complete
/// occurrence, with the last occurrence still incomplete at the end. Flushing whole would cut
/// that occurrence at the bound; the descent finds the start of the occurrence the first
/// candidate fell in, which is the largest safe cut.
#[test]
fn seam_cut_finds_an_occurrence_start_when_every_stepped_candidate_is_inside_one() {
    let scrubber = MinimalScrubber::new([SECRET70.to_owned()]);
    let hold_back = scrubber.hold_back();
    assert_eq!(hold_back, 75);
    let line = format!("{SECRET70}\n");
    let text = format!("{}{}", line.repeat(10), &SECRET70[..30]);
    assert_eq!(text.len(), 740);
    for attempt in 1..=super::SEAM_ATTEMPTS {
        let into = (text.len() - attempt * hold_back) % line.len();
        assert!(
            (1..SECRET70.len()).contains(&into),
            "candidate {attempt} is {into} bytes into an occurrence"
        );
    }

    let cut = seam_cut(&scrubber, &text, hold_back);

    assert_eq!(
        cut,
        Some(9 * line.len()),
        "665 is 26 bytes into the occurrence at [639, 709); 639 is its start"
    );
}

/// A resolved value 10000 bytes long: lowercase letters from a fixed LCG, so no pattern rule
/// matches it and it has no newline. `hold_back` (9999) is over half the bound, so an
/// occurrence that opens the run can hold the first candidate.
fn long_secret() -> String {
    let mut state: u32 = 0x2545_f491;
    (0..10_000)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            char::from(b'a' + u8::try_from((state >> 16) % 26).expect("below 26"))
        })
        .collect()
}

/// A [`MinimalScrubber`] that counts its scrubs, so a test can pin what one cut costs.
#[derive(Debug)]
struct Counting {
    inner: MinimalScrubber,
    scrubs: AtomicUsize,
}

impl Counting {
    fn new(secret: &str) -> Self {
        Self {
            inner: MinimalScrubber::new([secret.to_owned()]),
            scrubs: AtomicUsize::new(0),
        }
    }

    fn scrubs(&self) -> usize {
        self.scrubs.load(Ordering::Relaxed)
    }
}

impl Scrubber for Counting {
    fn scrub(&self, value: &mut Value) -> Result<(), Unmasked> {
        self.scrubs.fetch_add(1, Ordering::Relaxed);
        self.inner.scrub(value)
    }

    fn hold_back(&self) -> usize {
        self.inner.hold_back()
    }
}

/// A run no longer than `hold_back` (a resolved secret longer than the run) has no cut that
/// keeps `hold_back` bytes open but 0: the caller keeps it open.
#[test]
fn seam_cut_is_zero_for_a_run_no_longer_than_hold_back() {
    let secret = long_secret();
    let scrubber = MinimalScrubber::new([secret.clone()]);
    let hold_back = scrubber.hold_back();

    assert_eq!(
        seam_cut(&scrubber, &secret[..hold_back], hold_back),
        Some(0)
    );
    assert_eq!(seam_cut(&scrubber, &secret[..100], hold_back), Some(0));
}

/// The occurrence the first candidate falls in starts the run, and the next one is still
/// incomplete at the end: every cut above 0 that keeps `hold_back` bytes open is inside the
/// first occurrence, and flushing whole would split the second. The answer is 0 (keep open),
/// and once the second occurrence is complete its start is the cut.
#[test]
fn seam_cut_keeps_the_run_open_when_the_first_candidate_is_in_an_occurrence_at_its_start() {
    let secret = long_secret();
    let scrubber = Counting::new(&secret);
    let hold_back = scrubber.hold_back();
    assert_eq!(hold_back, 9999);
    let bound = CHUNK_FLUSH_BYTES;

    for text in [
        format!("{secret}{}", &secret[..bound - secret.len()]),
        format!("{secret}\n{}", &secret[..bound - secret.len() - 1]),
    ] {
        assert_eq!(text.len(), bound);
        assert!(
            text.len() - hold_back < secret.len(),
            "first is in [0, 10000)"
        );
        let before = scrubber.scrubs();

        assert_eq!(seam_cut(&scrubber, &text, hold_back), Some(0), "kept open");
        assert_eq!(
            scrubber.scrubs() - before,
            3,
            "the whole, and the first candidate's head and tail: the jump lands on 0"
        );
    }

    let text = format!("{secret}{secret}");
    assert_eq!(seam_cut(&scrubber, &text, hold_back), Some(10_000));
    let text = format!("{secret}\n{secret}");
    assert_eq!(seam_cut(&scrubber, &text, hold_back), Some(10_001));
}

/// The descent jumps to where the first candidate's head stops agreeing with the whole scrub,
/// so a dense echo costs one probe past the stepped ones, not one per byte of reach.
#[test]
fn the_descent_jumps_to_the_occurrence_start_in_one_probe() {
    let scrubber = Counting::new(SECRET70);
    let hold_back = scrubber.hold_back();
    let line = format!("{SECRET70}\n");
    let text = format!("{}{}", line.repeat(10), &SECRET70[..30]);

    assert_eq!(seam_cut(&scrubber, &text, hold_back), Some(9 * line.len()));
    assert_eq!(
        scrubber.scrubs(),
        1 + 2 * (super::SEAM_ATTEMPTS + 1),
        "the whole, four stepped probes and one descent probe, two scrubs each"
    );
}

/// Both candidates go through `floor_char_boundary`, so a multi-byte character is never split
/// and `split_at` never panics.
#[test]
fn seam_cut_lands_on_a_char_boundary() {
    let scrubber = scrubber();
    let hold_back = scrubber.hold_back();
    for text in [
        "é".repeat(100),
        format!("a{}", "𝄞".repeat(50)),
        format!("{}{}", "𝄞".repeat(25), "é".repeat(50)),
    ] {
        let cut = seam_cut(&scrubber, &text, hold_back).expect("clean text has a seam");
        assert!(text.is_char_boundary(cut), "{cut} in {} bytes", text.len());
        assert!(
            text.len() - cut >= hold_back,
            "at least hold_back bytes stay open"
        );
        assert!(
            text.len() - cut < hold_back + 4,
            "the cut is the last boundary at or before len - hold_back"
        );
    }
}

/// The documented residual on [`seam_cut`]: `openai_api_key` is confirmed over the whole `sk-`
/// body, so a prose-shaped body longer than `hold_back` can be cut with both halves clean, and
/// a later non-prose segment makes only the concatenation refuse. The equality probe cannot see
/// bytes that have not arrived; this pins the behaviour so a fix has to flip it knowingly.
#[test]
fn seam_cut_can_split_a_prose_shaped_sk_body_longer_than_hold_back() {
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    let hold_back = scrubber.hold_back();
    let body = "learn-preprocessing-pipeline-standard-scaler-with-many-words-and-more-words-here";
    assert!(body.len() > hold_back);
    let text = format!("{} sk-{body}", "x".repeat(200));

    let cut = seam_cut(&scrubber, &text, hold_back).expect("the run is clean, so it has a seam");
    let (head, tail) = text.split_at(cut);
    let later = format!("{tail}-Q9Z");

    assert!(head.contains(" sk-"), "the cut falls inside the sk- body");
    assert!(
        scrubbed_text(&scrubber, head).is_some(),
        "the head row is clean"
    );
    assert!(
        scrubbed_text(&scrubber, &later).is_some(),
        "the carried row is clean"
    );
    assert!(
        scrubbed_text(&scrubber, &format!("{head}{later}")).is_none(),
        "only the concatenation refuses: a non-prose segment confirms the key"
    );
}

/// The third documented residual on [`seam_cut`]: `jwt` only matches once its third segment
/// arrives, and its first two segments have no upper bound, so the not-yet-matching prefix of
/// a JWT is unbounded and a real header plus payload is well over `hold_back`. The run at the
/// bound is clean, the cut falls inside the payload, the head (header and payload start) and
/// the carried row (payload end and signature) are each clean, and only the concatenation
/// matches. This pins the behaviour so a fix has to flip it knowingly.
#[test]
fn seam_cut_can_split_a_jwt_whose_header_and_payload_exceed_hold_back() {
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    let hold_back = scrubber.hold_back();
    let header = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";
    let payload_so_far = format!("eyJ{}", "a".repeat(100));
    let text = format!("{} {header}.{payload_so_far}", "x".repeat(200));
    assert!(
        scrubbed_text(&scrubber, &text).is_some(),
        "no third segment yet: the run at the bound is clean"
    );

    let cut = seam_cut(&scrubber, &text, hold_back).expect("the run is clean, so it has a seam");
    let (head, tail) = text.split_at(cut);
    let later = format!("{tail}{}.{}", "b".repeat(16), "c".repeat(43));

    assert_eq!(cut, text.len() - hold_back, "the first candidate is taken");
    assert!(
        head.contains(&format!("{header}.eyJ")),
        "the cut falls inside the payload"
    );
    assert!(
        scrubbed_text(&scrubber, head).is_some(),
        "the head row is clean"
    );
    assert!(
        scrubbed_text(&scrubber, &later).is_some(),
        "the carried row is clean"
    );
    assert!(
        scrubbed_text(&scrubber, &format!("{head}{later}")).is_none(),
        "only the concatenation matches jwt"
    );
}

/// The pure split of the open run's chunks at a cut: the chunk the cut falls in rides both
/// halves (its raw on both rows), a chunk wholly after the cut moves to the carry only, and the
/// carry takes the straddling chunk's capture time.
#[test]
fn split_marks_puts_a_straddling_chunk_in_both_halves() {
    let t = |seconds: i64| at() + TimeDelta::seconds(seconds);
    let mark = |end: usize, raw: bool, seconds: i64| ChunkMark {
        end,
        at: t(seconds),
        raw,
    };
    let marks = [
        mark(10, true, 0),
        mark(20, false, 1),
        mark(30, true, 2),
        mark(40, true, 3),
    ];

    assert_eq!(
        split_marks(&marks, 25),
        Some(MarkSplit {
            head_raw: 2,
            carry_raw_from: 1,
            carry_at: t(2),
            carry: vec![mark(5, true, 2), mark(15, true, 3)],
        }),
        "chunk 2 spans [20, 30): its raw is the head's second and the carry's first"
    );
    assert_eq!(
        split_marks(&marks, 20),
        Some(MarkSplit {
            head_raw: 1,
            carry_raw_from: 1,
            carry_at: t(2),
            carry: vec![mark(10, true, 2), mark(20, true, 3)],
        }),
        "a cut on a chunk boundary shares nothing"
    );

    let with_empty = [
        mark(10, true, 0),
        mark(20, true, 1),
        mark(20, true, 2),
        mark(30, true, 3),
    ];
    assert_eq!(
        split_marks(&with_empty, 20),
        Some(MarkSplit {
            head_raw: 3,
            carry_raw_from: 3,
            carry_at: t(3),
            carry: vec![mark(10, true, 3)],
        }),
        "an empty chunk at the cut stays on the head, so its raw is never lost"
    );
    assert_eq!(
        split_marks(&marks, 40),
        None,
        "no chunk ends after a cut at the end"
    );
}
