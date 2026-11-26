//! The box queue's requests: state, pause, resume and queueing an item.

use super::*;

/// MOD-12 D9: `QueueState` answers this box's entries and whether its queue runs. The demo
/// box has no entry and no open batch, so it is paused (D2); a queued item is listed.
#[tokio::test]
async fn queue_state_answers_the_box_queue() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
        panic!("`QueueState` answers `Queue`");
    };
    assert_eq!(
        view,
        QueueView {
            entries: Vec::new(),
            open_batch: None,
            demo: true,
        }
    );

    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item is queued");
    let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
        panic!("`QueueState` answers `Queue`");
    };
    assert_eq!(view.entries, vec![ids::HTUI_ANA_2]);
    assert_eq!(view.open_batch, None, "queueing never resumes (D2)");
}

/// MOD-12 D9: a pause with no open batch writes nothing and says so.
#[tokio::test]
async fn pause_on_a_paused_box_says_already() {
    match serve(&demo(), &StoreRequest::PauseQueue { expect: None }).await {
        StoreReply::QueueWritten { write, view } => {
            assert_eq!(
                write,
                QueueWrite::Paused {
                    live: 0,
                    already: true,
                }
            );
            assert_eq!(view.open_batch, None);
        }
        other => panic!("a pause answers `QueueWritten`: {other:?}"),
    }
}

/// One queue write through `serve`: what it wrote and the queue it answered.
async fn written(backend: &Backend, request: StoreRequest) -> (QueueWrite, QueueView) {
    match serve(backend, &request).await {
        StoreReply::QueueWritten { write, view } => (write, view),
        other => panic!("{request:?} answers `QueueWritten`: {other:?}"),
    }
}

/// MOD-12 M3 review R1 M1: a pause names the batch its sender saw open. When that batch closed
/// since (a stalled batch closes on its own, L4) nothing is written and nothing opens: the
/// answer is `Stale` with the queue as it is now, so the sender redraws it.
#[tokio::test]
async fn a_pause_naming_a_batch_that_closed_is_refused_with_the_queue_now() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let seen = store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens")
        .id;
    store
        .close_drained_batch(seen, &[], Utc::now())
        .await
        .expect("the store answers")
        .expect("the stalled batch closed");

    let (write, view) = written(&backend, StoreRequest::PauseQueue { expect: Some(seen) }).await;

    assert_eq!(write, QueueWrite::Stale { pause: true });
    assert_eq!(view.open_batch, None, "the queue as it is now");
    assert_eq!(
        store.open_batch_of(ids::BOX).await.expect("reads"),
        None,
        "nothing opened"
    );
    let last = store
        .last_closed_batch(ids::BOX)
        .await
        .expect("reads")
        .expect("a batch closed");
    assert_eq!(
        (last.id, last.closed_reason),
        (seen, Some(BatchClose::Drained)),
        "the close is the runner's, not a pause"
    );
}

/// MOD-12 M3 review R1 M1: a pause naming a batch that is no longer the open one leaves the
/// open one (a resume since) running; a pause naming the open one closes it as before.
#[tokio::test]
async fn a_pause_closes_only_the_batch_its_sender_saw() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let seen = store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens")
        .id;
    store
        .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
        .await
        .expect("the batch closes");
    let now = store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("another opens")
        .id;

    let (write, view) = written(&backend, StoreRequest::PauseQueue { expect: Some(seen) }).await;
    assert_eq!(write, QueueWrite::Stale { pause: true });
    assert_eq!(
        view.open_batch,
        Some(now),
        "the resumed batch is left running"
    );

    let (write, view) = written(&backend, StoreRequest::PauseQueue { expect: Some(now) }).await;
    assert_eq!(
        write,
        QueueWrite::Paused {
            live: 0,
            already: false
        }
    );
    assert_eq!(view.open_batch, None);
}

/// MOD-12 M3 review R1 M1: a resume from a view that saw the queue paused is refused when a
/// batch is open by the time it arrives; nothing new opens. Over a paused queue it resumes.
#[tokio::test]
async fn a_resume_expecting_a_paused_queue_is_refused_over_a_running_one() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let open = store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens")
        .id;

    let (write, view) = written(
        &backend,
        StoreRequest::ResumeQueue {
            expect_paused: true,
        },
    )
    .await;
    assert_eq!(write, QueueWrite::Stale { pause: false });
    assert_eq!(view.open_batch, Some(open), "the same batch, none new");

    // Unconditional, as before M3 R1: idempotent.
    let (write, view) = written(
        &backend,
        StoreRequest::ResumeQueue {
            expect_paused: false,
        },
    )
    .await;
    assert_eq!(write, QueueWrite::Resumed { already: true });
    assert_eq!(view.open_batch, Some(open));

    store
        .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
        .await
        .expect("the batch closes");
    let (write, view) = written(
        &backend,
        StoreRequest::ResumeQueue {
            expect_paused: true,
        },
    )
    .await;
    assert_eq!(write, QueueWrite::Resumed { already: false });
    assert!(view.open_batch.is_some_and(|batch| batch != open));
}

/// MOD-125 D3: `QueueItem` records the scope's workspace on the entry it writes, so the run
/// `admit` creates from it is gated by that workspace's stop.
#[tokio::test]
async fn queue_item_records_the_scope_workspace() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let (write, view) = written(
        &backend,
        StoreRequest::QueueItem {
            item: ids::HTUI_ANA_2,
            workspace: ids::WORKSPACE_PLATFORM,
        },
    )
    .await;
    assert_eq!(
        write,
        QueueWrite::Queued {
            item: ids::HTUI_ANA_2
        }
    );
    assert!(view.entries.contains(&ids::HTUI_ANA_2), "{view:?}");
    let entries = store.queue_entries(ids::BOX).await.expect("reads");
    assert_eq!(
        entries
            .iter()
            .map(|entry| (entry.item_id, entry.workspace_id))
            .collect::<Vec<_>>(),
        [(ids::HTUI_ANA_2, Some(ids::WORKSPACE_PLATFORM))],
        "the entry carries the workspace the request named"
    );
}

/// MOD-12 D9 (review L1): an item queued on another box stays there (one box per item, D1),
/// so `Q` from this box is refused with where to dequeue it rather than answered `Queued`
/// with a count that leaves it out. This box's view still lacks it.
#[tokio::test]
async fn queueing_an_item_queued_on_another_box_is_refused() {
    let mut data = demo_data();
    let mut elsewhere = data.boxes[0].clone();
    elsewhere.id = BoxId::new();
    elsewhere.hostname = "elsewhere".to_owned();
    let other = elsewhere.id;
    data.boxes.push(elsewhere);
    let store = MemStore::from_demo(data);
    store
        .queue_item(ids::HTUI_ANA_2, other, None, ids::USER, Utc::now())
        .await
        .expect("the item is queued on the other box");
    let backend = Backend::memory(store);

    match serve(
        &backend,
        &StoreRequest::QueueItem {
            item: ids::HTUI_ANA_2,
            workspace: ids::WORKSPACE_PLATFORM,
        },
    )
    .await
    {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "queue_item");
            assert_eq!(
                message,
                "the item is queued on another box; dequeue it there"
            );
        }
        other => panic!("an item queued elsewhere is refused: {other:?}"),
    }
    let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
        panic!("`QueueState` answers `Queue`");
    };
    assert!(
        !view.entries.contains(&ids::HTUI_ANA_2),
        "the entry stays on the other box: {view:?}"
    );
}
