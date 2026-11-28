//! MOD-136 M4 S2: `WorkerStore::latest_graph_runs`, the batch read of the runs below a coordinator.

use super::*;
use crate::model::{LATEST_GRAPH_RUNS_MAX, latest_graph_runs_too_many};

/// MOD-136 M4 S2: for each item asked, its newest non-cancelled graph run as `runs(item)` answers
/// it, with `integrations(run)`'s records, in the order of the ask. An item with no such run (none
/// at all, or only cancelled ones) and an unknown item are omitted; a newer queued run hides an
/// older run's records, and a cancelled newest run is skipped.
pub(super) async fn latest_graph_runs_answer_each_items_newest_run_with_its_records<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "latest_graph_runs_answer_each_items_newest_run_with_its_records";
    let first = integration_repo(CASE, store, "latest-a").await;
    let second = integration_repo(CASE, store, "latest-b").await;
    let entries = [
        (&first, IntegrateMode::Push),
        (&second, IntegrateMode::PullRequest),
    ];
    let both = [first.id, second.id];

    // A failed run, then a done one with two records: the done run is the newest.
    let failed_then_done = minted(CASE, store, "failed then done").await;
    integrated_run(
        CASE,
        store,
        failed_then_done,
        &entries,
        &both,
        &[],
        Uuid::now_v7(),
        RunStatus::Failed,
    )
    .await;
    let done = integrated_run(
        CASE,
        store,
        failed_then_done,
        &entries,
        &both,
        &[],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;

    // A done run with a record, then a newer queued one: the queued run answers, with no records.
    let queued_over_done = minted(CASE, store, "queued over done").await;
    integrated_run(
        CASE,
        store,
        queued_over_done,
        &[(&first, IntegrateMode::Push)],
        &[first.id],
        &[],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;
    let queued = WriteStore::create_run(
        store,
        new_run(ids::PROJECT_HTUI, queued_over_done, both.to_vec()),
    )
    .await
    .expect(CASE)
    .id;

    // A done run with a record, then a newer run that ends cancelled: the done run answers.
    let cancelled_over_done = minted(CASE, store, "cancelled over done").await;
    let kept = integrated_run(
        CASE,
        store,
        cancelled_over_done,
        &[(&second, IntegrateMode::Push)],
        &[second.id],
        &[],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;
    let cancelled = WriteStore::create_run(
        store,
        new_run(ids::PROJECT_HTUI, cancelled_over_done, both.to_vec()),
    )
    .await
    .expect(CASE)
    .id;
    WriteStore::finish_run(store, cancelled, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);

    // An item with only a cancelled run, one with none, and one nobody minted.
    let only_cancelled = minted(CASE, store, "only cancelled").await;
    let gone = WriteStore::create_run(
        store,
        new_run(ids::PROJECT_HTUI, only_cancelled, both.to_vec()),
    )
    .await
    .expect(CASE)
    .id;
    WriteStore::finish_run(store, gone, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let none = minted(CASE, store, "no run").await;

    let asked = [
        cancelled_over_done,
        none,
        failed_then_done,
        only_cancelled,
        ItemId::new(),
        queued_over_done,
    ];
    let rows = crate::store::WorkerStore::latest_graph_runs(store, &asked)
        .await
        .expect(CASE);
    assert_eq!(
        rows.iter()
            .map(|row| (row.item, row.run.id, row.run.status))
            .collect::<Vec<_>>(),
        [
            (cancelled_over_done, kept, RunStatus::Done),
            (failed_then_done, done, RunStatus::Done),
            (queued_over_done, queued, RunStatus::Queued),
        ],
        "{CASE}: the newest non-cancelled graph run of each item that has one, in the order asked"
    );
    for row in &rows {
        let summaries = ReadStore::runs(store, row.item).await.expect(CASE);
        assert_eq!(
            Some(&row.run),
            latest_graph_run(&summaries),
            "{CASE}: {} is the run runs() answers as the item's latest",
            row.item
        );
        assert_eq!(
            row.integrations,
            WriteStore::integrations(store, row.run.id)
                .await
                .expect(CASE),
            "{CASE}: {} carries integrations() of its run",
            row.item
        );
    }
    assert_eq!(
        rows.iter()
            .map(|row| row.integrations.len())
            .collect::<Vec<_>>(),
        [1, 2, 0],
        "{CASE}: a run's own records, none from the older run under a queued one"
    );
    assert!(
        crate::store::WorkerStore::latest_graph_runs(store, &[])
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no item, no row"
    );
}

/// MOD-136 M4 S2: more than `LATEST_GRAPH_RUNS_MAX` items is a `Constraint` with
/// `latest_graph_runs_too_many()`, and exactly the bound is read.
pub(super) async fn latest_graph_runs_refuses_more_than_a_hundred_items<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "latest_graph_runs_refuses_more_than_a_hundred_items";
    let items: Vec<ItemId> = (0..=LATEST_GRAPH_RUNS_MAX).map(|_| ItemId::new()).collect();
    let refused = crate::store::WorkerStore::latest_graph_runs(store, &items).await;
    assert!(
        matches!(
            &refused,
            Err(StoreError::Constraint(sentence)) if *sentence == latest_graph_runs_too_many()
        ),
        "{CASE}: 101 items are refused with the sentence, got {refused:?}"
    );
    let allowed =
        crate::store::WorkerStore::latest_graph_runs(store, &items[..LATEST_GRAPH_RUNS_MAX])
            .await
            .expect(CASE);
    assert!(
        allowed.is_empty(),
        "{CASE}: exactly 100 unknown items are read, and none has a run"
    );
}
