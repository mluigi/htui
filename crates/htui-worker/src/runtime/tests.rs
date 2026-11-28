//! Tests of `runtime`.
#![cfg(test)]

use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{BatchId, BatchStop, CapError, ItemId, PER_TOKEN_CAP_BATCH};
use htui_core::store::{MemStore, StoreError};
use htui_store::Backend;

use super::{RunRuntime, first_of};
use crate::address::Publish as _;
use crate::{FrameKind, LiveChats, ReplySink, RunFrame, RunReply, RunRequest, RunServed};

/// A sink that records every reply at its address. An address's tens digit is its subscriber,
/// so `10` and `11` are one subscriber at two addresses.
#[derive(Debug, Clone, Default)]
struct Recording(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for Recording {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        addr / 10
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((*to, reply));
    }
}

impl Recording {
    /// The addresses a frame of `item` reached since the last call, in order; any other reply
    /// fails the test.
    fn frames_of(&self, item: ItemId) -> Vec<u64> {
        let replies = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        replies
            .into_iter()
            .map(|(addr, reply)| match reply {
                RunReply::Frame(frame) if frame.item == item => addr,
                other => {
                    panic!("only frames of {item} were published, got {other:?} at {addr}")
                }
            })
            .collect()
    }
}

fn runtime() -> RunRuntime<Backend, Recording> {
    RunRuntime::new(DriverFactory::new())
}

/// Subscribes `addr` to `item` through `serve_request`, which acknowledges it at once.
async fn subscribe(
    runtime: &mut RunRuntime<Backend, Recording>,
    backend: &Backend,
    sink: &Recording,
    addr: u64,
    item: ItemId,
) {
    let served = runtime
        .serve_request(
            backend,
            sink,
            addr,
            RunRequest::Stream { item },
            &LiveChats::default(),
        )
        .await;
    assert!(
        matches!(&served, RunServed::Reply(RunReply::Frame(RunFrame { item: of, run: None, kind: FrameKind::Subscribed })) if *of == item),
        "{served:?}"
    );
}

fn changed(item: ItemId) -> RunFrame {
    RunFrame {
        item,
        run: None,
        kind: FrameKind::Changed,
    }
}

/// MOD-12 review M2: a queue read that keeps failing is warned about once per streak, not once
/// per sweep, and the sweep that reads past it again says so once.
#[test]
fn a_failing_queue_read_warns_once_per_streak() {
    let runtime = runtime();
    let shared = &runtime.shared;
    let err = StoreError::ReadOnly("a test");
    assert!(!shared.queue_reads_ok(), "no streak to end yet");
    assert!(
        shared.queue_read_failed("its entries", &err),
        "the first failure warns"
    );
    assert!(
        !shared.queue_read_failed("the ready items", &err),
        "the next one, at any step, does not"
    );
    assert!(shared.queue_reads_ok(), "the streak's end is noted");
    assert!(!shared.queue_reads_ok(), "once");
    assert!(
        shared.queue_read_failed("its entries", &err),
        "a new streak warns again"
    );
}

/// MOD-12 M2 D4 (review R1 L4): `first_of` answers true for a batch it was not last told,
/// and remembers only the last one.
#[test]
fn first_of_is_true_once_per_batch() {
    let noted = StdMutex::new(None);
    let (a, b) = (BatchId::new(), BatchId::new());
    assert!(first_of(&noted, a), "a new batch");
    assert!(!first_of(&noted, a), "the same batch again");
    assert!(first_of(&noted, b), "the next batch");
    assert!(first_of(&noted, a), "only the last batch is remembered");
}

/// MOD-12 M2 D4 (review R1 L4): a batch's first spend stop and its first malformed cap are each
/// said once at their own level, independently, and again under a new batch.
#[test]
fn a_batch_says_its_first_stop_and_its_first_bad_cap_once_each() {
    let runtime = runtime();
    let shared = &runtime.shared;
    let (a, b) = (BatchId::new(), BatchId::new());
    let stop = BatchStop::CapReached {
        spent: 600,
        cap: 500,
    };
    let err = CapError::at_key(PER_TOKEN_CAP_BATCH, "\"lots\"".to_owned());
    assert!(shared.note_batch_stop(a, ids::HTUI_ANA_2, &stop), "info");
    assert!(
        !shared.note_batch_stop(a, ids::HTUI_FEAT_1, &stop),
        "debug: another entry of the same batch"
    );
    assert!(
        shared.note_bad_cap(a, ids::PROJECT_HTUI, &err),
        "the bad cap has its own once"
    );
    assert!(!shared.note_bad_cap(a, ids::PROJECT_HTUI, &err));
    assert!(
        shared.note_batch_stop(b, ids::HTUI_ANA_2, &stop),
        "a new batch"
    );
    assert!(shared.note_bad_cap(b, ids::PROJECT_HTUI, &err));
}

/// A `tracing` writer into a shared buffer, for a case that asserts a line was logged.
#[derive(Clone, Default)]
struct LogBuffer(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    /// The captured lines that mention `needle`.
    fn lines_with(&self, needle: &str) -> Vec<String> {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| line.contains(needle))
            .map(str::to_owned)
            .collect()
    }
}

/// CLEAN-11 (CLEAN-9 review): the bool says "first"; this pins the level it was said at. A
/// batch's first stop is `info`, its first malformed cap `warn`, and every later one `debug`.
#[test]
fn a_batch_says_its_first_stop_at_info_its_first_bad_cap_at_warn_and_the_rest_at_debug() {
    let runtime = runtime();
    let shared = &runtime.shared;
    let batch = BatchId::new();
    let stop = BatchStop::CapReached {
        spent: 600,
        cap: 500,
    };
    let err = CapError::at_key(PER_TOKEN_CAP_BATCH, "\"lots\"".to_owned());
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    {
        let _guard = tracing::subscriber::set_default(subscriber);
        shared.note_batch_stop(batch, ids::HTUI_ANA_2, &stop);
        shared.note_batch_stop(batch, ids::HTUI_FEAT_1, &stop);
        shared.note_bad_cap(batch, ids::PROJECT_HTUI, &err);
        shared.note_bad_cap(batch, ids::PROJECT_HTUI, &err);
    }

    for (needle, level) in [
        ("admits no more under its spend cap", " INFO "),
        ("admits no further entry", " DEBUG "),
        ("queue cap is malformed", " WARN "),
        ("queue cap is still malformed", " DEBUG "),
    ] {
        let lines = logs.lines_with(needle);
        assert_eq!(lines.len(), 1, "{needle}: said once: {lines:?}");
        assert!(lines[0].contains(level), "{needle} at{level}: {lines:?}");
    }
}

/// MOD-125 M2 R1 (review L-3): the stopped-workspace check fails closed. A run row that could
/// not be read refuses; a readable row of a workspace that is not stopped, and a run with no
/// workspace at all, pass.
#[tokio::test]
async fn the_stopped_workspace_check_refuses_an_unreadable_run_only() {
    let backend = Backend::memory(MemStore::demo());
    let writer = htui_core::store::WorkerHost::writer(&backend).expect("the memory backend writes");
    assert_eq!(
        super::stopped_workspace_refusal(&backend, &writer, None).await,
        Some(super::RUN_UNREADABLE.to_owned()),
        "an unreadable row refuses"
    );
    let mut row = htui_core::store::WorkerStore::run(&writer, ids::RUN_8)
        .await
        .expect("the demo's store answers")
        .expect("the demo has RUN_8");
    assert!(row.workspace_id.is_some(), "RUN_8 records its workspace");
    assert_eq!(
        super::stopped_workspace_refusal(&backend, &writer, Some(&row)).await,
        None,
        "a workspace with no stop row passes"
    );
    row.workspace_id = None;
    assert_eq!(
        super::stopped_workspace_refusal(&backend, &writer, Some(&row)).await,
        None,
        "a run with no workspace passes"
    );
}

/// Plan D172, MOD-41 plan D7: a frame reaches every subscriber of its item, each at its own
/// subscription's address, and no subscriber of another item.
#[tokio::test]
async fn publisher_sends_each_frame_to_its_items_subscribers_only() {
    let backend = Backend::memory(MemStore::demo());
    let sink = Recording::default();
    let mut runtime = runtime();
    subscribe(&mut runtime, &backend, &sink, 10, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 20, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 30, ids::HTUI_FEAT_1).await;
    assert!(
        sink.frames_of(ids::HTUI_ANA_2).is_empty(),
        "a subscription is answered, not sent"
    );

    runtime.shared.publisher.publish(&changed(ids::HTUI_ANA_2));
    let mut reached = sink.frames_of(ids::HTUI_ANA_2);
    reached.sort_unstable();
    assert_eq!(
        reached,
        [10, 20],
        "both subscribers of the item, and only they"
    );

    runtime.shared.publisher.publish(&changed(ids::HTUI_FEAT_1));
    assert_eq!(sink.frames_of(ids::HTUI_FEAT_1), [30]);
}

/// MOD-11 D15: with no box value the limits are `app_setting.command_limits`; a box's own
/// `settings.command_limits` overlays them key by key; a box value that does not parse
/// leaves the app's; with neither, nothing (every class then reads 1).
#[tokio::test]
async fn command_limits_falls_back_to_the_app_setting() {
    use std::collections::BTreeMap;

    use htui_core::model::BoxId;
    use serde_json::json;

    let with_box = |stored: Option<serde_json::Value>| {
        let mut data = htui_core::fixtures::demo_data();
        let row = data
            .boxes
            .iter_mut()
            .find(|row| row.id == ids::BOX)
            .expect("the demo box");
        match stored {
            Some(limits) => row.settings["command_limits"] = limits,
            None => row.settings = json!({}),
        }
        MemStore::from_demo(data)
    };
    let seeded = json!({"build": 1, "test": 4, "verify": 1});
    let app = BTreeMap::from([
        ("build".to_owned(), 1),
        ("test".to_owned(), 4),
        ("verify".to_owned(), 1),
    ]);

    let store = with_box(None);
    store.set_app_setting("command_limits", seeded.clone());
    let backend = Backend::memory(store);
    assert_eq!(
        super::testing::command_limits(&backend, BoxId::new())
            .await
            .expect("the read answers"),
        app,
        "no box row: the app setting"
    );
    assert_eq!(
        super::testing::command_limits(&backend, ids::BOX)
            .await
            .expect("the read answers"),
        app,
        "no box value: the app setting"
    );

    let store = with_box(Some(json!({"test": 2, "run": 3})));
    store.set_app_setting("command_limits", seeded.clone());
    assert_eq!(
        super::testing::command_limits(&Backend::memory(store), ids::BOX)
            .await
            .expect("the read answers"),
        BTreeMap::from([
            ("build".to_owned(), 1),
            ("run".to_owned(), 3),
            ("test".to_owned(), 2),
            ("verify".to_owned(), 1),
        ]),
        "the box overlays the app key by key"
    );

    let store = with_box(Some(json!("many")));
    store.set_app_setting("command_limits", seeded);
    assert_eq!(
        super::testing::command_limits(&Backend::memory(store), ids::BOX)
            .await
            .expect("the read answers"),
        app,
        "a box value that does not parse leaves the app's"
    );

    assert_eq!(
        super::testing::command_limits(&Backend::memory(with_box(None)), ids::BOX)
            .await
            .expect("the read answers"),
        BTreeMap::new(),
        "neither: nothing, and every class reads 1"
    );
}

/// Blueprint §0a point 3: a later subscription of the same subscriber replaces the earlier
/// one, item and address both.
#[tokio::test]
async fn a_later_subscription_replaces_the_earlier_one() {
    let backend = Backend::memory(MemStore::demo());
    let sink = Recording::default();
    let mut runtime = runtime();
    subscribe(&mut runtime, &backend, &sink, 10, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 20, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 11, ids::HTUI_FEAT_1).await;

    runtime.shared.publisher.publish(&changed(ids::HTUI_ANA_2));
    assert_eq!(
        sink.frames_of(ids::HTUI_ANA_2),
        [20],
        "subscriber 1 left the item when it followed another"
    );
    runtime.shared.publisher.publish(&changed(ids::HTUI_FEAT_1));
    assert_eq!(
        sink.frames_of(ids::HTUI_FEAT_1),
        [11],
        "at its later subscription's address"
    );
}

/// MOD-43 M2 P6: a hint goes out through `publish`, so it reaches the subscribers of its
/// item, each at its own address, and nobody else; its run rides along.
#[tokio::test]
async fn publish_hint_reaches_only_the_items_subscribers() {
    let backend = Backend::memory(MemStore::demo());
    let sink = Recording::default();
    let mut runtime = runtime();
    subscribe(&mut runtime, &backend, &sink, 10, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 20, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 30, ids::HTUI_FEAT_1).await;

    runtime.publish_hint(&RunFrame {
        item: ids::HTUI_ANA_2,
        run: Some(ids::RUN_8),
        kind: FrameKind::Hinted,
    });
    let replies = std::mem::take(&mut *sink.0.lock().unwrap_or_else(PoisonError::into_inner));
    let mut reached: Vec<u64> = replies
        .iter()
        .map(|(addr, reply)| {
            assert!(
                matches!(reply, RunReply::Frame(RunFrame { item, run: Some(run), kind: FrameKind::Hinted })
                    if *item == ids::HTUI_ANA_2 && *run == ids::RUN_8),
                "{reply:?} at {addr}"
            );
            *addr
        })
        .collect();
    reached.sort_unstable();
    assert_eq!(reached, [10, 20], "the item's subscribers, and only they");

    runtime.publish_hint(&RunFrame {
        item: ids::HTUI_FEAT_1,
        run: None,
        kind: FrameKind::Events {
            step: ids::STEP_PLAN,
        },
    });
    assert_eq!(sink.frames_of(ids::HTUI_FEAT_1), [30]);
}

/// MOD-43 M2 P6: the catch-up sends every subscriber one `Hinted` frame of its own item, with
/// no run; with nobody subscribed it sends nothing.
#[tokio::test]
async fn hint_every_subscriber_sends_each_its_own_item() {
    let backend = Backend::memory(MemStore::demo());
    let sink = Recording::default();
    let mut runtime = runtime();
    runtime.hint_every_subscriber();
    assert!(sink.frames_of(ids::HTUI_ANA_2).is_empty(), "nobody to hint");

    subscribe(&mut runtime, &backend, &sink, 10, ids::HTUI_ANA_2).await;
    subscribe(&mut runtime, &backend, &sink, 20, ids::HTUI_FEAT_1).await;
    runtime.hint_every_subscriber();
    let mut replies = std::mem::take(&mut *sink.0.lock().unwrap_or_else(PoisonError::into_inner));
    replies.sort_unstable_by_key(|(addr, _)| *addr);
    let reached: Vec<(u64, ItemId)> = replies
        .into_iter()
        .map(|(addr, reply)| match reply {
            RunReply::Frame(RunFrame {
                item,
                run: None,
                kind: FrameKind::Hinted,
            }) => (addr, item),
            other => panic!("only run-less `Hinted` frames, got {other:?} at {addr}"),
        })
        .collect();
    assert_eq!(
        reached,
        [(10, ids::HTUI_ANA_2), (20, ids::HTUI_FEAT_1)],
        "one frame each, of its own item"
    );
}
