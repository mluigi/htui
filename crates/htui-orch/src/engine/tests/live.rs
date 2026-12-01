//! MOD-47 M4 T5a (D1, D8): the engine attaches the store's live sink to every recorder it opens,
//! so a walked step offers the text of its open row before the row is written.

use std::sync::{Arc, Mutex};

use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::{
    EventKind, Gate, LiveDelta, LiveSink, RunId, RunMode, SessionEvent, StepId,
};
use htui_core::store::ReadStore as _;
use serde_json::Value;

use super::Harness;
use crate::command::{Command, CommandOutcome};
use crate::fake::{FakeOrchestrator, ScriptedStep};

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

/// The chunks every case's `prd` step emits: three 600-byte pieces of one text, then `done`.
/// 1800 bytes is past the scrubber's hold-back plus two scan steps, so the tap offers something.
fn chunked_text() -> String {
    "the quick brown fox jumps over a lazy dog. ".repeat(60)[..1800].to_owned()
}

fn writes_prd(body: &str) -> ScriptedStep {
    let text = chunked_text();
    let mut events: Vec<ScriptEvent> = (0..3)
        .map(|part| {
            ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
                text: text[part * 600..(part + 1) * 600].to_owned(),
                message_id: None,
            }))
        })
        .collect();
    events.push(ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    })));
    ScriptedStep {
        script: Script::one_turn(events),
        output: Some(body.to_owned()),
        spawn_failure: None,
    }
}

/// `FEAT-3` freed and `prd` ungated, so the walk runs the step and settles it.
async fn feat_3_with_prd_ungated(harness: &Harness) {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
}

fn start_feat_3() -> Command {
    Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }
}

/// The `prd` step of the run the walk started, and its stored log.
async fn prd_log(orch: &FakeOrchestrator, run: RunId) -> (StepId, Vec<SessionEvent>) {
    let step = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.position == 0 && step.fanout_index == 0)
        .expect("the walk created the step");
    let log = orch
        .store
        .step_events(step.id)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default();
    (step.id, log)
}

fn text_of(row: &SessionEvent) -> &str {
    row.payload
        .get("text")
        .and_then(Value::as_str)
        .expect("the row carries a `text` key")
}

/// A walked step's recorder is tapped into the store's sink: what it offers is a non-empty
/// prefix of the text the step then stores, at the row's own seq.
#[tokio::test(start_paused = true)]
async fn a_walked_step_offers_its_text_through_the_stores_sink() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, writes_prd("the prd"));
    let capture = Arc::new(Capture::default());
    harness.orch.store.set_live_sink(Some(capture.clone()));

    let Ok(CommandOutcome::Started { run, .. }) = harness.dispatch(start_feat_3()).await else {
        panic!("the walk started");
    };

    let (step, log) = prd_log(&harness.orch, run).await;
    let row = log
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("the step stored its text");
    assert_eq!(text_of(row), chunked_text());
    let deltas = capture.deltas();
    assert!(!deltas.is_empty(), "the step offered text");
    let mut offered = String::new();
    for delta in &deltas {
        assert_eq!((delta.run_id, delta.step_id), (run, step));
        assert_eq!(delta.base_seq, row.seq, "the offers carry the row's seq");
        assert_eq!(usize::try_from(delta.offset).expect("fits"), offered.len());
        offered.push_str(&delta.text);
    }
    assert!(!offered.is_empty());
    assert!(
        text_of(row).starts_with(&offered),
        "the offers are a prefix of the row"
    );
}

/// The stored rows of the `prd` step after a walk, as (kind, seq, payload), with the store's
/// sink set to `sink`.
/// `detach` takes the sink away again before the walk.
async fn walked_rows(sink: Option<Arc<Capture>>, detach: bool) -> Vec<(EventKind, i32, Value)> {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, writes_prd("the prd"));
    harness
        .orch
        .store
        .set_live_sink(sink.map(|sink| sink as Arc<dyn LiveSink>));
    if detach {
        harness.orch.store.set_live_sink(None);
    }
    let Ok(CommandOutcome::Started { run, .. }) = harness.dispatch(start_feat_3()).await else {
        panic!("the walk started");
    };
    let (_, log) = prd_log(&harness.orch, run).await;
    // The session-started row carries a random session id; every other row is deterministic.
    log.iter()
        .map(|row| {
            let payload = if row.kind == EventKind::Other {
                Value::Null
            } else {
                row.payload.clone()
            };
            (row.kind, row.seq, payload)
        })
        .collect()
}

/// A store with no sink (the default): the same walk stores the same rows as one with a sink,
/// and a sink that is taken away again hears nothing.
#[tokio::test(start_paused = true)]
async fn no_sink_no_offer() {
    let capture = Arc::new(Capture::default());
    let with_sink = walked_rows(Some(capture.clone()), false).await;
    assert!(
        !capture.deltas().is_empty(),
        "the walk with a sink offers text, so the comparison below is not vacuous"
    );
    assert!(
        with_sink
            .iter()
            .any(|(kind, ..)| *kind == EventKind::AssistantText),
        "the step stored its text"
    );

    let removed = Arc::new(Capture::default());
    let without_sink = walked_rows(Some(removed.clone()), true).await;
    assert_eq!(
        without_sink, with_sink,
        "a sink changes nothing a walk stores"
    );
    assert!(
        removed.deltas().is_empty(),
        "a removed sink is never offered"
    );
}
