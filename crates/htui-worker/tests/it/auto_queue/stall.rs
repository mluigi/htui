//! The `stall` topic of `auto_queue`.

use super::*;

/// Mints an ANA item and moves it `open -> blocked`.
async fn mint_blocked(h: &Harness, title: &str) -> ItemId {
    let item = mint_ana(&h.store, title, 0).await;
    assert!(
        h.store
            .transition(item, Status::Open, Status::Blocked)
            .await
            .expect("open -> blocked is legal")
    );
    item
}

/// M3 (a) D4: a batch whose only entry is `blocked` and which has no live run closes `drained`
/// and keeps the entry; a ready item queued afterwards is not admitted until a resume opens a new
/// batch.
#[tokio::test]
async fn a_stalled_batch_closes_and_a_later_queue_waits_for_resume() {
    let h = Harness::open().await;
    let blocked = mint_blocked(&h, "blocked").await;
    h.queue(blocked).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    assert_eq!(open_batch(&h).await, None, "the stalled batch closed");
    assert_eq!(queued(&h).await, [blocked], "its entry is kept");
    assert!(
        h.store
            .batch_runs(batch)
            .await
            .expect("the read answers")
            .is_empty(),
        "it admitted nothing"
    );

    let ready = mint_ana(&h.store, "ready", 0).await;
    h.queue(ready).await;
    h.sweep(&mut runtime).await;
    assert!(
        h.runs(ready).await.is_empty(),
        "a Q after the close spends nothing without a P"
    );

    let next = h.resume().await;
    assert_ne!(next, batch);
    h.sweep(&mut runtime).await;
    assert!(
        h.admitted_under(ready, next).await,
        "the resume's new batch admits it"
    );
    assert!(h.runs(blocked).await.is_empty());
}

/// M3 (b) D4: a parked auto run is live, so the batch it parks in stays open even though its
/// item (`open`, its run parks it at *needs you*) is not ready and nothing else is queued.
#[tokio::test]
async fn a_parked_auto_run_keeps_a_stalled_batch_open() {
    let h = Harness::open().await;
    let a = mint_ana(&h.store, "a", 0).await;
    h.queue(a).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    let run = h.only_run(a).await;
    assert_eq!(run.status, RunStatus::AwaitingApproval, "parked at verdict");
    let runs = h.runs(a).await;
    assert_eq!(
        htui_core::model::ItemState::of(
            h.status(a).await,
            htui_core::model::latest_graph_run(&runs).map(|run| run.status)
        ),
        htui_core::model::ItemState::NeedsYou,
        "its run parks it (*needs you*), so not ready"
    );

    h.sweep(&mut runtime).await;
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "nothing is admissible, but the batch's parked run is live"
    );
    assert_eq!(queued(&h).await, [a]);
}

/// M3 (c) D4: a sweep with free slots whose every ready entry is held by the batch's spend gate
/// closes the batch `drained`; the held entry keeps its place and nothing more is spent.
#[tokio::test]
async fn a_batch_whose_every_entry_is_held_closes() {
    let (h, mut runtime, batch) = spent_batch().await;
    let members = h.store.batch_runs(batch).await.expect("the read answers");
    let [(a1, RunStatus::AwaitingApproval)] = members[..] else {
        panic!("A1's parked run is the batch's only run: {members:?}");
    };
    h.store
        .finish_run(a1, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    h.cap_batch(ids::PROJECT_HTUI, json!(PARKED_SPEND)).await;
    let a2 = mint_ana(&h.store, "a2", 0).await;
    h.queue(a2).await;
    h.sweep(&mut runtime).await;
    assert!(h.runs(a2).await.is_empty(), "held by the batch's cap");
    assert_eq!(open_batch(&h).await, None, "every entry held: it closed");
    assert!(queued(&h).await.contains(&a2), "the held entry is kept");
    assert_eq!(h.batch_spend(batch).await, Some(PARKED_SPEND));
}

/// M3 (d) D4: with no free slot (a manual run holds the box's one) a batch with an admissible
/// entry stays open; once the manual run parks, the wake admits the entry under that batch.
#[tokio::test]
async fn zero_free_slots_never_close_a_batch_with_admissible_entries() {
    let h = Harness::with_box_settings(json!({ "max_concurrent_items": 1 })).await;
    let (x, batch, mut runtime) = slot_held_by_a_manual_run(&h, false).await;
    assert!(h.runs(x).await.is_empty(), "no free slot");
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "zero free slots never close"
    );

    h.parts.open();
    settle(&mut runtime).await;
    assert!(
        h.admitted_under(x, batch).await,
        "the manual run parked, and the wake admitted X under the same batch"
    );
}

/// M3 (d2) D4, blueprint §B.2.2 step 8: with no free slot a stalled batch stays open too; once
/// the manual run parks and frees the slot, the wake's sweep closes it.
#[tokio::test]
async fn zero_free_slots_never_close_a_stalled_batch() {
    let h = Harness::with_box_settings(json!({ "max_concurrent_items": 1 })).await;
    let (x, batch, mut runtime) = slot_held_by_a_manual_run(&h, true).await;
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "zero free slots return before the stall close"
    );

    h.parts.open();
    settle(&mut runtime).await;
    assert_eq!(
        open_batch(&h).await,
        None,
        "a free slot and nothing admissible: the wake's sweep closed it"
    );
    assert!(h.runs(x).await.is_empty());
    assert_eq!(queued(&h).await, [x]);
}

/// (d), (d2): a manual run of a fresh item holds the box's one slot `running` (sessions held),
/// then X (`blocked` when `blocked_x`) is queued, a batch opened and one sweep made. The sweep
/// is not settled, since the manual walk is held; a pause covers the sweep's few store reads.
async fn slot_held_by_a_manual_run(
    h: &Harness,
    blocked_x: bool,
) -> (ItemId, BatchId, RunRuntime<Backend, TestSink>) {
    let backend = h.backend();
    let sink = TestSink::default();
    let mut runtime = h.runtime();
    let manual = mint_ana(&h.store, "manual", 0).await;
    let _ = runtime
        .serve_request(&backend, &sink, 1, start_run(manual), &LiveChats::default())
        .await;
    eventually("the manual run runs", || {
        has_run_at(&h.store, manual, RunStatus::Running)
    })
    .await;
    let x = if blocked_x {
        mint_blocked(h, "x").await
    } else {
        mint_ana(&h.store, "x", 0).await
    };
    h.queue(x).await;
    let batch = h.resume().await;
    runtime.sweep_with(&backend, &sink);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        h.only_run(manual).await.status,
        RunStatus::Running,
        "the manual run still holds the slot"
    );
    (x, batch, runtime)
}

/// M3 (f) D4: an enqueue refusal is transient, so a batch whose only entry the engine refuses
/// stays open, sweep after sweep.
#[tokio::test]
async fn an_enqueue_refusal_never_closes_the_batch() {
    let h = Harness::open().await;
    let broken = mint_ana(&h.store, "broken", 0).await;
    repoint_at_no_template(&h.store, broken).await;
    h.queue(broken).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    h.sweep(&mut runtime).await;
    assert!(h.runs(broken).await.is_empty(), "the engine refused it");
    assert_eq!(h.status(broken).await, Status::Open);
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "a refusal never closes the batch"
    );
}
