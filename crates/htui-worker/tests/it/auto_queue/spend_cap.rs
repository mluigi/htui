//! The `spend_cap` topic of `auto_queue`.

use super::*;

/// M2 (a) D2, D4: a batch whose spend reached the htui project's `per_token_cap_batch` admits
/// no further htui entry, and the loop goes on: an agy entry (no cap) behind it is admitted in
/// the same sweep.
#[tokio::test]
async fn a_batch_at_a_projects_cap_admits_only_other_projects() {
    let (h, mut runtime, batch) = spent_batch().await;
    h.cap_batch(ids::PROJECT_HTUI, json!(PARKED_SPEND)).await;
    let a2 = mint_ana(&h.store, "a2", 1).await;
    let b1 = mint_agy(&h.store, "b1", 0).await;
    h.queue(a2).await;
    h.queue(b1).await;
    h.sweep(&mut runtime).await;
    assert!(
        h.runs(a2).await.is_empty(),
        "the batch has spent the htui cap"
    );
    assert!(
        h.admitted_under(b1, batch).await,
        "agy has no cap, so its entry is admitted under the batch"
    );
}

/// M2 (b) D3, D4: what the batch has left under the cap is below `min_budget_for_new_attempt`,
/// so nothing is admitted.
#[tokio::test]
async fn a_remainder_below_the_minimum_admits_nothing() {
    let (h, mut runtime, _batch) = spent_batch().await;
    h.cap_batch(ids::PROJECT_HTUI, json!(PARKED_SPEND + 100))
        .await;
    h.store
        .set_app_setting(MIN_BUDGET_FOR_NEW_ATTEMPT, json!(200));
    let a2 = mint_ana(&h.store, "a2", 0).await;
    h.queue(a2).await;
    h.sweep(&mut runtime).await;
    assert!(
        h.runs(a2).await.is_empty(),
        "100 micros left is below the 200 a new attempt needs"
    );

    h.store
        .set_app_setting(MIN_BUDGET_FOR_NEW_ATTEMPT, json!(100));
    h.sweep(&mut runtime).await;
    assert!(
        !h.runs(a2).await.is_empty(),
        "exactly the minimum left is enough"
    );
}

/// M2 (c) D4: a stopped batch is left behind by a pause and a resume; the new batch has no spend
/// yet (unbounded), so the entry is admitted under it. Admission only (H-6).
#[tokio::test]
async fn a_pause_and_a_resume_open_a_batch_that_admits_again() {
    let (h, mut runtime, batch) = spent_batch().await;
    h.cap_batch(ids::PROJECT_HTUI, json!(PARKED_SPEND)).await;
    let a2 = mint_ana(&h.store, "a2", 0).await;
    h.queue(a2).await;
    h.sweep(&mut runtime).await;
    assert!(h.runs(a2).await.is_empty(), "stopped by the batch's cap");

    h.store
        .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
        .await
        .expect("the write answers")
        .expect("the batch was open");
    let next = h.resume().await;
    assert_ne!(next, batch);
    assert_eq!(
        h.batch_spend(next).await,
        None,
        "a new batch has spent nothing"
    );
    h.sweep(&mut runtime).await;
    assert!(
        h.admitted_under(a2, next).await,
        "the new batch admits the entry"
    );
}

/// M2 (d) D4: a malformed cap fails its project's entries closed, and the next project's entry
/// is admitted in the same sweep.
#[tokio::test]
async fn a_malformed_cap_skips_its_project_and_admits_the_next() {
    let h = Harness::costing(300).await;
    h.cap_batch(ids::PROJECT_HTUI, json!("lots")).await;
    let a1 = mint_ana(&h.store, "a1", 1).await;
    let b1 = mint_agy(&h.store, "b1", 0).await;
    h.queue(a1).await;
    h.queue(b1).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    assert!(
        h.runs(a1).await.is_empty(),
        "a cap that cannot be read admits nothing of its project"
    );
    assert!(h.admitted_under(b1, batch).await);
}

/// M2 (e) D4: a batch every entry of which is stopped keeps its entries and stays open while
/// A1's parked run is live (M3 L4: without it the stalled batch closes, as
/// `a_batch_whose_every_entry_is_held_closes` shows), sweep after sweep.
#[tokio::test]
async fn a_stopped_batch_stays_open_and_keeps_its_entries() {
    let (h, mut runtime, batch) = spent_batch().await;
    h.cap_batch(ids::PROJECT_HTUI, json!(PARKED_SPEND)).await;
    let a2 = mint_ana(&h.store, "a2", 0).await;
    h.queue(a2).await;
    h.sweep(&mut runtime).await;
    h.sweep(&mut runtime).await;
    assert!(h.runs(a2).await.is_empty(), "stopped by the batch's cap");
    let open = h
        .store
        .open_batch_of(ids::BOX)
        .await
        .expect("the read answers")
        .expect("the stopped batch is still open");
    assert_eq!(open.id, batch);
    assert_eq!(open.closed_at, None);
    assert!(
        h.store
            .queue_entries(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .any(|entry| entry.item_id == a2),
        "the stopped entry keeps its place"
    );
}

/// M2 (f) D1, D4: a manual run's spend is outside every batch, so a cap equal to it does not stop
/// the batch's first admission.
#[tokio::test]
async fn a_manual_runs_spend_does_not_count_against_the_batch() {
    let h = Harness::costing(300).await;
    let backend = h.backend();
    let sink = TestSink::default();
    let mut runtime = h.runtime();
    let manual = mint_ana(&h.store, "manual", 0).await;
    let _ = runtime
        .serve_request(&backend, &sink, 1, start_run(manual), &LiveChats::default())
        .await;
    settle(&mut runtime).await;
    assert_eq!(
        h.only_run(manual).await.status,
        RunStatus::AwaitingApproval,
        "a manual run keeps every gate, so it parks after its first session"
    );
    let manual_run = h.only_run(manual).await;
    let spent: i64 = h
        .store
        .run_steps(manual_run.id)
        .await
        .expect("the read answers")
        .iter()
        .filter_map(|step| step.usage.as_ref()?.get("cost_micros")?.as_i64())
        .sum();
    assert_eq!(spent, 300, "the manual run spent outside any batch");

    h.cap_batch(ids::PROJECT_HTUI, json!(300)).await;
    let a1 = mint_ana(&h.store, "a1", 0).await;
    h.queue(a1).await;
    let batch = h.resume().await;
    assert_eq!(h.batch_spend(batch).await, None, "no run of the batch yet");
    h.sweep(&mut runtime).await;
    assert!(
        h.admitted_under(a1, batch).await,
        "the manual run's 300 micros are not the batch's"
    );
}
