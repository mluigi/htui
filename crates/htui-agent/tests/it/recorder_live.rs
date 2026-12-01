//! The recorder's live tap (MOD-47 M4 T5a, D2, D3): what `Recorder::with_live` offers to a
//! `LiveSink` while a text row is still open.
//!
//! Every case drives scripted chunks through a `Recorder` into a `MemStore::demo()` and reads
//! the persisted rows back, so an offered text is always compared with the row the recorder then
//! wrote. Chunk sizes are stated in each case: the tap works once per `LIVE_SCAN_STEP` (512) new
//! bytes of the open row, and a scrubber with a `hold_back` keeps that many bytes at the end of
//! the row back as well.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use htui_agent::event::{
    DoneEvent, DriverEnvelope, DriverEvent, StopReason, TextChunk, ToolCallEvent, ToolKind,
};
use htui_agent::record::{CHUNK_FLUSH_BYTES, Recorder};
use htui_core::fixtures::ids;
use htui_core::model::{
    ChatRunSpec, EventKind, LIVE_SCAN_STEP, LiveDelta, LiveSink, SessionEvent, StepId,
};
use htui_core::scrub::{MinimalScrubber, Scrubber, Unmasked};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use serde_json::{Value, json};

/// The one secret the masking cases use.
const SECRET: &str = "fake-secret-9f8e7d";

fn at() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_788_393_600_000).expect("the demo epoch is a valid instant")
}

/// A scrubber that masks nothing and keeps nothing back (`hold_back() == 0`, the trait's
/// default), so the tap offers whole text.
#[derive(Debug)]
struct Plain;

impl Scrubber for Plain {
    fn scrub(&self, _: &mut Value) -> Result<(), Unmasked> {
        Ok(())
    }
}

/// The production scrubber over one secret: `hold_back() == 75`.
fn masking() -> MinimalScrubber {
    MinimalScrubber::new([SECRET.to_owned()])
}

/// A `LiveSink` that keeps every delta offered to it.
#[derive(Debug, Default)]
struct Capture(Mutex<Vec<LiveDelta>>);

impl Capture {
    fn deltas(&self) -> Vec<LiveDelta> {
        self.0
            .lock()
            .expect("the capture lock is never poisoned")
            .clone()
    }
}

impl LiveSink for Capture {
    fn offer(&self, delta: LiveDelta) {
        self.0
            .lock()
            .expect("the capture lock is never poisoned")
            .push(delta);
    }
}

fn env(event: DriverEvent) -> DriverEnvelope {
    DriverEnvelope {
        event,
        raw: None,
        at: at(),
    }
}

fn assistant(text: &str) -> DriverEnvelope {
    env(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn thought(text: &str) -> DriverEnvelope {
    env(DriverEvent::ThoughtChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn tool_call() -> DriverEnvelope {
    env(DriverEvent::ToolCall(ToolCallEvent {
        tool_call_id: "call-1".to_owned(),
        title: "read a file".to_owned(),
        tool_kind: ToolKind::Read,
        input: json!({ "path": "README.md" }),
        locations: Vec::new(),
    }))
}

fn done() -> DriverEnvelope {
    env(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

/// `len` bytes of clean prose, starting `from` bytes into one endless text, so any two
/// consecutive calls read as one run and no credential rule can match it.
fn prose(from: usize, len: usize) -> String {
    const WORDS: [&str; 8] = [
        "alpha ", "bravo ", "carrot ", "delta ", "echo ", "fox ", "golf ", "hotel ",
    ];
    let mut whole = String::new();
    let mut index = 0;
    while whole.len() < from + len {
        whole.push_str(WORDS[index % WORDS.len()]);
        index += 1;
    }
    whole[from..from + len].to_owned()
}

/// The chat run and step every case records into.
fn chat() -> ChatRunSpec {
    ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    )
}

async fn open(chat: &ChatRunSpec) -> MemStore {
    let store = MemStore::demo();
    store
        .start_chat_run(chat)
        .await
        .expect("the chat run and step must mint");
    store
}

async fn rows(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("reading the log must not fail")
        .unwrap_or_default()
}

fn text_of(row: &SessionEvent) -> &str {
    row.payload
        .get("text")
        .and_then(Value::as_str)
        .expect("the row carries a `text` key")
}

/// Records `script` through a recorder over `store`, tapped into `sink` when one is given.
async fn record(
    store: &MemStore,
    chat: &ChatRunSpec,
    scrubber: &dyn Scrubber,
    sink: Option<&Arc<Capture>>,
    script: Vec<DriverEnvelope>,
) {
    let mut recorder = Recorder::new(store, scrubber, chat.step_id, false, None);
    if let Some(sink) = sink {
        let sink: Arc<dyn LiveSink> = sink.clone();
        recorder = recorder.with_live(sink, chat.run_id);
    }
    for envelope in script {
        recorder
            .record(envelope)
            .await
            .expect("the recorder takes the envelope");
    }
    recorder.finish().await.expect("the recorder finishes");
}

/// What a consumer rebuilds from `base_seq`'s deltas, applying D3's rule for the same
/// `base_seq`: an append at `offset == len`, a truncation first at `offset < len`.
fn rebuilt(deltas: &[LiveDelta], base_seq: i32) -> String {
    let mut text = String::new();
    for delta in deltas.iter().filter(|delta| delta.base_seq == base_seq) {
        let offset = usize::try_from(delta.offset).expect("an offset fits usize");
        assert!(offset <= text.len(), "a delta never skips ahead: {delta:?}");
        text.truncate(offset);
        text.push_str(&delta.text);
    }
    text
}

/// Three 600-byte chunks, no `hold_back`: each chunk is more than one scan step, so each is
/// offered whole, before a single row exists.
#[tokio::test]
async fn chunks_are_offered_before_any_row_is_written() {
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let sink: Arc<dyn LiveSink> = capture.clone();
    let mut recorder =
        Recorder::new(&store, &Plain, chat.step_id, false, None).with_live(sink, chat.run_id);
    let joined = prose(0, 1800);
    for part in 0..3 {
        recorder
            .record(assistant(&joined[part * 600..(part + 1) * 600]))
            .await
            .expect("the chunk records");
    }

    assert!(
        rows(&store, chat.step_id).await.is_empty(),
        "no `session_event` is written while the row is open"
    );
    let deltas = capture.deltas();
    assert_eq!(deltas.len(), 3, "one delta per chunk: {deltas:?}");
    assert_eq!(
        deltas.iter().map(|d| d.text.as_str()).collect::<String>(),
        joined
    );

    recorder.record(done()).await.expect("done records");
    recorder.finish().await.expect("the recorder finishes");
    let stored = rows(&store, chat.step_id).await;
    let row = stored
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("the row is written at `done`");
    assert_eq!(text_of(row), joined);
    for delta in &deltas {
        assert_eq!(
            delta.base_seq, row.seq,
            "the offered `base_seq` is the row's seq"
        );
        assert_eq!(delta.run_id, chat.run_id);
        assert_eq!(delta.step_id, chat.step_id);
        assert!(!delta.thought);
        assert_eq!(delta.message_id.as_deref(), Some("m1"));
    }
}

/// Thirty 100-byte chunks (3000 bytes), no `hold_back`: the offsets are contiguous and rebuild
/// the flushed text.
#[tokio::test]
async fn offsets_are_contiguous_and_rebuild_the_flushed_text() {
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let joined = prose(0, 3000);
    let mut script: Vec<_> = (0..30)
        .map(|part| assistant(&joined[part * 100..(part + 1) * 100]))
        .collect();
    script.push(done());
    record(&store, &chat, &Plain, Some(&capture), script).await;

    let deltas = capture.deltas();
    assert!(deltas.len() >= 2, "several deltas: {deltas:?}");
    let mut end = 0;
    for delta in &deltas {
        assert_eq!(
            usize::try_from(delta.offset).expect("an offset fits usize"),
            end,
            "each delta starts where the last ended: {delta:?}"
        );
        assert!(
            delta.text.len() >= LIVE_SCAN_STEP,
            "one delta per scan step: {delta:?}"
        );
        end += delta.text.len();
    }
    let stored = rows(&store, chat.step_id).await;
    let row = stored
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("the row is written");
    assert_eq!(rebuilt(&deltas, row.seq), text_of(row));
}

/// 128-byte chunks (~3 KiB) with a `hold_back` of 75: the fourth chunk ends inside the secret
/// (nine of its eighteen bytes) exactly where the first scan runs, so the tap sees a cut secret.
/// What it offers holds neither the secret nor its beginning, and is a prefix of the masked row.
#[tokio::test]
async fn a_secret_split_across_two_chunks_is_never_offered() {
    assert!(
        masking().hold_back() > 0,
        "the case needs a scrubber that holds back"
    );
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let (head, tail) = SECRET.split_at(9);
    let mut script = Vec::new();
    for part in 0..24usize {
        let mut text = prose(part * 128, 128);
        if part == 3 {
            text.truncate(128 - head.len());
            text.push_str(head);
        } else if part == 4 {
            text.replace_range(..tail.len(), tail);
        }
        assert_eq!(text.len(), 128);
        script.push(assistant(&text));
    }
    script.push(done());
    record(&store, &chat, &masking(), Some(&capture), script).await;

    let deltas = capture.deltas();
    assert!(
        !deltas.is_empty(),
        "the 3 KiB row is offered in part: {deltas:?}"
    );
    let offered: String = deltas.iter().map(|delta| delta.text.as_str()).collect();
    assert!(!offered.contains(SECRET), "the secret is never offered");
    assert!(
        !offered.contains(head),
        "its beginning is never offered either"
    );
    let stored = rows(&store, chat.step_id).await;
    let row = stored
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("the row is written");
    assert!(!text_of(row).contains(SECRET), "the stored row is masked");
    let rebuilt = rebuilt(&deltas, row.seq);
    assert!(
        text_of(row).starts_with(&rebuilt),
        "the offered text is a prefix of the masked row"
    );
}

/// 100-byte chunks over 20 KB with a `hold_back` of 75: the size bound cuts a seam at
/// `CHUNK_FLUSH_BYTES`, and the tap restarts on the carry at the next `base_seq`, offset 0.
#[tokio::test]
async fn a_seam_flush_restarts_the_tap_on_the_carry() {
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let total = CHUNK_FLUSH_BYTES + 4000;
    let joined = prose(0, total);
    let mut script: Vec<_> = joined
        .as_bytes()
        .chunks(100)
        .map(|part| assistant(std::str::from_utf8(part).expect("prose is ASCII")))
        .collect();
    script.push(done());
    record(&store, &chat, &masking(), Some(&capture), script).await;

    let stored = rows(&store, chat.step_id).await;
    let texts: Vec<_> = stored
        .iter()
        .filter(|row| row.kind == EventKind::AssistantText)
        .collect();
    assert_eq!(
        texts.len(),
        2,
        "the bound split the run once: {}",
        texts.len()
    );
    let (head, carry) = (texts[0], texts[1]);
    assert_eq!(carry.seq, head.seq + 1);
    assert_eq!(format!("{}{}", text_of(head), text_of(carry)), joined);

    let deltas = capture.deltas();
    let first_carry = deltas
        .iter()
        .find(|delta| delta.base_seq == carry.seq)
        .expect("the carry is offered once it is long enough");
    assert_eq!(first_carry.offset, 0, "the tap restarts at offset 0");
    assert!(
        text_of(head).starts_with(&rebuilt(&deltas, head.seq)),
        "the head's offers are a prefix of the head row"
    );
    assert!(!rebuilt(&deltas, head.seq).is_empty());
    assert!(
        text_of(carry).starts_with(&rebuilt(&deltas, carry.seq)),
        "the carry's offers are a prefix of the carried row"
    );
}

/// 600-byte chunks, no `hold_back`: a tool call flushes the open row and the next text opens a
/// new one at the next seq, from offset 0.
#[tokio::test]
async fn a_kind_change_closes_the_tap() {
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let script = vec![
        assistant(&prose(0, 600)),
        assistant(&prose(600, 600)),
        tool_call(),
        assistant(&prose(1200, 600)),
        done(),
    ];
    record(&store, &chat, &Plain, Some(&capture), script).await;

    let stored = rows(&store, chat.step_id).await;
    let kinds: Vec<_> = stored.iter().map(|row| (row.seq, row.kind)).collect();
    assert_eq!(
        kinds,
        [
            (0, EventKind::AssistantText),
            (1, EventKind::ToolCall),
            (2, EventKind::AssistantText),
            (3, EventKind::Done)
        ]
    );
    let deltas = capture.deltas();
    let shape: Vec<_> = deltas
        .iter()
        .map(|delta| (delta.base_seq, delta.offset, delta.text.len()))
        .collect();
    assert_eq!(shape, [(0, 0, 600), (0, 600, 600), (2, 0, 600)]);
}

/// 600-byte chunks, no `hold_back`: a thought chunk is flagged, the assistant text after it is
/// not.
#[tokio::test]
async fn thought_chunks_are_flagged() {
    let chat = chat();
    let store = open(&chat).await;
    let capture = Arc::new(Capture::default());
    let script = vec![thought(&prose(0, 600)), assistant(&prose(600, 600)), done()];
    record(&store, &chat, &Plain, Some(&capture), script).await;

    let deltas = capture.deltas();
    assert_eq!(
        deltas.iter().map(|delta| delta.thought).collect::<Vec<_>>(),
        [true, false]
    );
}

/// The same script through a recorder with a sink and one without: the rows are byte-identical,
/// and a recorder with no sink offers nothing anywhere.
#[tokio::test]
async fn no_sink_offers_nothing_and_rows_are_unchanged() {
    let chat = chat();
    let script = || {
        let mut script: Vec<_> = (0..12)
            .map(|part| assistant(&prose(part * 100, 100)))
            .collect();
        script.push(tool_call());
        script.push(done());
        script
    };
    let tapped = open(&chat).await;
    let capture = Arc::new(Capture::default());
    record(&tapped, &chat, &masking(), Some(&capture), script()).await;
    let bare = open(&chat).await;
    let unused = Arc::new(Capture::default());
    record(&bare, &chat, &masking(), None, script()).await;

    assert!(!capture.deltas().is_empty(), "the tapped recorder offered");
    assert!(
        unused.deltas().is_empty(),
        "the bare recorder has no sink to offer to"
    );
    let (with, without) = (
        rows(&tapped, chat.step_id).await,
        rows(&bare, chat.step_id).await,
    );
    assert!(!with.is_empty());
    assert_eq!(format!("{with:#?}"), format!("{without:#?}"));
}
