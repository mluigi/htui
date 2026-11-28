//! The `queue_surface` topic of `pg_criteria`.

use super::*;

/// MOD-12 D1-D6: the same calls with the same `at` answer alike on Postgres and on
/// `MemStore::demo()`: entries, membership, prunes, the slot count, the batch's shape and the
/// error variants for an unknown item and an unknown box.
#[tokio::test(flavor = "multi_thread")]
async fn queue_surface_answers_alike_on_both_stores() {
    use htui_core::model::BatchClose;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    // Sub-microsecond digits on purpose: both stores keep the microsecond.
    let at = Utc::now();
    let later = at + TimeDelta::seconds(1);

    for (item, when) in [
        (ids::HTUI_ANA_2, at),
        (ids::HTUI_ANA_1, later),
        (ids::HTUI_FIX_1, later),
    ] {
        let on_pg = pg
            .queue_item(item, ids::BOX, None, ids::USER, when)
            .await
            .expect("the Postgres queue_item lands");
        let on_mem = mem
            .queue_item(item, ids::BOX, None, ids::USER, when)
            .await
            .expect("the MemStore queue_item lands");
        assert_eq!(on_pg, on_mem, "one entry, both stores");
        assert_eq!(on_pg.queued_at, when.trunc_subsecs(TIMESTAMPTZ_DIGITS));
    }
    let repeat = pg
        .queue_item(ids::HTUI_ANA_2, BoxId::new(), None, ids::USER, later)
        .await
        .expect("a repeat on Postgres answers the stored entry");
    assert_eq!(
        repeat,
        mem.queue_item(ids::HTUI_ANA_2, BoxId::new(), None, ids::USER, later)
            .await
            .expect("a repeat on MemStore answers the stored entry"),
    );
    assert_eq!(
        (repeat.box_id, repeat.queued_at),
        (ids::BOX, at.trunc_subsecs(TIMESTAMPTZ_DIGITS))
    );
    let entries = pg.queue_entries(ids::BOX).await.expect("queue_entries");
    assert_eq!(
        entries,
        mem.queue_entries(ids::BOX).await.expect("queue_entries"),
        "same entries, same order"
    );
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0].item_id,
        ids::HTUI_ANA_1,
        "priority, then created_at (M3 D2)"
    );

    assert!(matches!(
        pg.queue_item(ItemId::new(), ids::BOX, None, ids::USER, at)
            .await,
        Err(htui_core::store::StoreError::NotFound { entity: "item", .. })
    ));
    assert!(matches!(
        mem.queue_item(ItemId::new(), ids::BOX, None, ids::USER, at)
            .await,
        Err(htui_core::store::StoreError::NotFound { entity: "item", .. })
    ));
    assert!(matches!(
        pg.queue_item(ids::HTUI_CLEAN_1, BoxId::new(), None, ids::USER, at)
            .await,
        Err(htui_core::store::StoreError::Constraint(_))
    ));
    assert!(matches!(
        mem.queue_item(ids::HTUI_CLEAN_1, BoxId::new(), None, ids::USER, at)
            .await,
        Err(htui_core::store::StoreError::Constraint(_))
    ));

    assert_eq!(
        pg.prune_finished_entries(ids::BOX).await.expect("prune"),
        mem.prune_finished_entries(ids::BOX).await.expect("prune"),
    );
    assert_eq!(
        pg.queue_entries(ids::BOX).await.expect("queue_entries"),
        mem.queue_entries(ids::BOX).await.expect("queue_entries"),
        "ANA-1 (done) and FIX-1 (closed) went on both"
    );
    for _ in 0..2 {
        assert_eq!(
            pg.dequeue_item(ids::HTUI_ANA_2).await.expect("dequeue"),
            mem.dequeue_item(ids::HTUI_ANA_2).await.expect("dequeue"),
        );
    }
    assert!(pg.queue_entries(ids::BOX).await.expect("read").is_empty());

    assert_eq!(
        pg.open_batch_of(ids::BOX).await.expect("read"),
        mem.open_batch_of(ids::BOX).await.expect("read"),
        "no batch is open in the fixture"
    );
    let (pg_batch, mem_batch) = (
        pg.open_batch(ids::BOX, ids::USER, at).await.expect("open"),
        mem.open_batch(ids::BOX, ids::USER, at).await.expect("open"),
    );
    assert_eq!(batch_shape(&pg_batch), batch_shape(&mem_batch));
    let (pg_closed, mem_closed) = (
        pg.close_batch(ids::BOX, BatchClose::Drained, later)
            .await
            .expect("close")
            .expect("one was open"),
        mem.close_batch(ids::BOX, BatchClose::Drained, later)
            .await
            .expect("close")
            .expect("one was open"),
    );
    assert_eq!(pg_closed.id, pg_batch.id);
    assert_eq!(batch_shape(&pg_closed), batch_shape(&mem_closed));
    assert_eq!(pg_closed.closed_reason, Some(BatchClose::Drained));
    assert_eq!(
        pg.close_batch(ids::BOX, BatchClose::Paused, later)
            .await
            .expect("close"),
        None
    );
    assert_eq!(
        mem.close_batch(ids::BOX, BatchClose::Paused, later)
            .await
            .expect("close"),
        None
    );

    let base = pg.running_runs_on_box(ids::BOX).await.expect("read");
    assert_eq!(base, mem.running_runs_on_box(ids::BOX).await.expect("read"));
    let run = race_run(ids::HTUI_ANA_2);
    let (owner, ttl) = (uuid::Uuid::now_v7(), TimeDelta::minutes(5));
    pg.create_run(run.clone()).await.expect("create_run");
    mem.create_run(run.clone()).await.expect("create_run");
    assert_eq!(
        pg.claim_run(run.id, ids::BOX, owner, at, ttl)
            .await
            .expect("claim"),
        mem.claim_run(run.id, ids::BOX, owner, at, ttl)
            .await
            .expect("claim"),
    );
    assert_eq!(
        pg.running_runs_on_box(ids::BOX).await.expect("read"),
        mem.running_runs_on_box(ids::BOX).await.expect("read"),
    );
    assert!(
        pg.transition_run(run.id, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect("park")
    );
    assert!(
        mem.transition_run(run.id, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect("park")
    );
    let parked = pg.running_runs_on_box(ids::BOX).await.expect("read");
    assert_eq!(
        parked,
        mem.running_runs_on_box(ids::BOX).await.expect("read")
    );
    assert_eq!(parked, base, "a parked run holds no slot (H-5)");
    assert_eq!(
        pg.active_runs_on_box(ids::BOX).await.expect("read"),
        mem.active_runs_on_box(ids::BOX).await.expect("read"),
    );

    db.drop_db().await;
}

/// MOD-12 M3 D2: both stores read one queue order, `position NULLS LAST, priority DESC,
/// created_at, id`: priorities 0/2/1 queued in that order read 2, 1, then the fixture's priority-0
/// `ANA-1` and `ANA-2` by `created_at`, then the minted priority-0 FEAT.
#[tokio::test(flavor = "multi_thread")]
async fn queue_entries_follow_one_order_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let (p0, p2, p1) = (ItemId::new(), ItemId::new(), ItemId::new());
    for (id, priority) in [(p0, 0), (p2, 2), (p1, 1)] {
        queue_feat(pg, id, priority).await;
        queue_feat(&mem, id, priority).await;
    }
    let at = Utc::now();
    for (seconds, item) in [p0, p2, p1, ids::HTUI_ANA_2, ids::HTUI_ANA_1]
        .into_iter()
        .enumerate()
    {
        let when = at + TimeDelta::seconds(i64::try_from(seconds).expect("small"));
        pg.queue_item(item, ids::BOX, None, ids::USER, when)
            .await
            .expect("queue on Postgres");
        mem.queue_item(item, ids::BOX, None, ids::USER, when)
            .await
            .expect("queue on MemStore");
    }

    assert_eq!(
        queue_alike(pg, &mem, ids::BOX).await,
        [p2, p1, ids::HTUI_ANA_1, ids::HTUI_ANA_2, p0],
        "priority, then created_at; never queued_at"
    );

    db.drop_db().await;
}
