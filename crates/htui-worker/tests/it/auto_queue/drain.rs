//! The `drain` topic of `auto_queue`.

use super::*;

/// (f) D3: an entry whose item is closed is pruned, and a batch with no entry and no live run
/// closes `drained`.
#[tokio::test]
async fn a_drained_batch_closes_drained() {
    let h = Harness::open().await;
    let item = mint_ana(&h.store, "drains", 0).await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    let run = h.only_run(item).await;
    assert_eq!(run.status, RunStatus::AwaitingApproval, "parked at verdict");

    h.store
        .finish_run(run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    assert_eq!(
        h.status(item).await,
        Status::Open,
        "a run never moves the item"
    );
    // VERIFY (blueprint §C.4 f): `transition(.., Closed)` is refused from every status (MOD-38
    // PRD D1); close-out is the only way in, and an `open` item closes `withdrawn`.
    h.store
        .close_out(
            item,
            Resolution::Withdrawn,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: "summary".to_owned(),
                title: "withdrawn".to_owned(),
                body: "withdrawn".to_owned(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("an open item closes withdrawn");

    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert!(
        h.store
            .queue_entries(ids::BOX)
            .await
            .expect("the read answers")
            .is_empty(),
        "the closed item's entry is pruned"
    );
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "the batch closed"
    );
    // Nothing else closes a batch here: a pause now finds none open, and the batch kept its run.
    // No `MemStore` read returns a closed batch; (pg-f) reads its `drained` reason.
    assert_eq!(
        h.store
            .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
            .await
            .expect("the write answers"),
        None
    );
    assert_eq!(
        h.store.batch_runs(batch).await.expect("the read answers"),
        vec![(run.id, RunStatus::Cancelled)]
    );
}

/// (f3) D3: a batch with no entry left stays open while a run of its own is live (parked at
/// `verdict`), and closes once that run is finished.
#[tokio::test]
async fn a_live_batch_run_keeps_the_drained_batch_open() {
    let h = Harness::open().await;
    let item = mint_ana(&h.store, "parks", 0).await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    let run = h.only_run(item).await;
    assert_eq!(run.status, RunStatus::AwaitingApproval, "parked at verdict");

    assert!(
        h.store.dequeue_item(item).await.expect("the write answers"),
        "the entry leaves the queue; its run is untouched (D9)"
    );
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers")
            .map(|open| open.id),
        Some(batch),
        "no entry is left, but the parked run is the batch's and live"
    );

    h.store
        .finish_run(run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "the batch's last run finished, so it drained"
    );
}

/// (f2) D3, M3 D4 (L4): a `blocked` entry keeps its place, but not the batch: with nothing
/// admissible and no live run of its own, the batch closes `drained`.
#[tokio::test]
async fn a_blocked_entry_keeps_its_place_and_its_stalled_batch_closes() {
    let h = Harness::open().await;
    let item = mint_ana(&h.store, "blocked", 0).await;
    assert!(
        h.store
            .transition(item, Status::Open, Status::Blocked)
            .await
            .expect("open -> blocked is legal")
    );
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "the stalled batch closed"
    );
    assert!(
        h.store
            .batch_runs(batch)
            .await
            .expect("the read answers")
            .is_empty(),
        "it admitted nothing"
    );
    let entries = h
        .store
        .queue_entries(ids::BOX)
        .await
        .expect("the read answers");
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.item_id)
            .collect::<Vec<_>>(),
        [item]
    );
}
