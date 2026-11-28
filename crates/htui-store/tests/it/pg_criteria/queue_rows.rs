//! The `queue_rows` topic of `pg_criteria`.

use super::*;

/// MOD-150 D6 (blueprint deviation 3): the inherent `ready_items` and `queue_rows` read only
/// `blocked_by`, so a `parent`, a `duplicates` and an `implements` link to a running or blocked
/// item change neither, on Postgres (before and after a raw insert) or on `MemStore` (a store
/// loaded with the three links against one without).
#[tokio::test(flavor = "multi_thread")]
async fn new_link_kinds_never_gate_ready_items_or_queue_rows() {
    use htui_core::model::{ItemLink, LinkKind};
    use htui_core::store::MemStore;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let links = [
        (ids::AGY_FEAT_1, LinkKind::Parent, ids::HTUI_FEAT_1),
        (ids::AGY_FIX_1, LinkKind::Duplicates, ids::HTUI_FEAT_2),
        (ids::HTUI_ANA_2, LinkKind::Implements, ids::HTUI_FEAT_1),
    ];
    let bare = MemStore::demo();
    let mut data = htui_core::fixtures::demo_data();
    for (from, kind, to) in links {
        data.links.push(ItemLink {
            from_item_id: from,
            to_item_id: to,
            kind,
            proposed_by_step_id: None,
            created_at: at,
            updated_at: at,
            deleted_at: None,
        });
    }
    let linked = MemStore::from_demo(data);
    let queued = [ids::AGY_FEAT_1, ids::AGY_FIX_1, ids::HTUI_ANA_2];
    for item in queued {
        pg.queue_item(item, ids::BOX, None, ids::USER, at)
            .await
            .expect("queue on Postgres");
        for mem in [&bare, &linked] {
            mem.queue_item(item, ids::BOX, None, ids::USER, at)
                .await
                .expect("queue on MemStore");
        }
    }
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    let ready_before = pg.ready_items(&scope, ids::BOX).await.expect("ready_items");
    let rows_before = pg.queue_rows(ids::BOX).await.expect("queue_rows");
    assert_eq!(
        rows_before.len(),
        queued.len(),
        "the three queued items are the box's queue"
    );
    for (from, kind, to) in links {
        sqlx::query(
            "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(from.as_uuid())
        .bind(to.as_uuid())
        .bind(kind.as_str())
        .bind(at)
        .execute(&db.pool)
        .await
        .unwrap_or_else(|err| panic!("insert {from} {kind} {to}: {err}"));
    }
    assert_eq!(
        pg.ready_items(&scope, ids::BOX).await.expect("ready_items"),
        ready_before,
        "Postgres: the new kinds leave ready_items alone"
    );
    assert_eq!(
        pg.queue_rows(ids::BOX).await.expect("queue_rows"),
        rows_before,
        "Postgres: the new kinds leave queue_rows, open_blockers included, alone"
    );

    assert_eq!(
        linked
            .ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items"),
        bare.ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items"),
        "MemStore: the new kinds leave ready_items alone"
    );
    let bare_rows = bare.queue_rows(ids::BOX).await.expect("queue_rows");
    let linked_rows = linked.queue_rows(ids::BOX).await.expect("queue_rows");
    assert_eq!(
        linked_rows
            .iter()
            .map(|row| &row.open_blockers)
            .collect::<Vec<_>>(),
        bare_rows
            .iter()
            .map(|row| &row.open_blockers)
            .collect::<Vec<_>>(),
        "MemStore: no new kind is an open blocker"
    );
    assert_eq!(
        linked_rows, bare_rows,
        "MemStore: the new kinds leave queue_rows alone"
    );

    db.drop_db().await;
}

/// MOD-12 M3 D6: the same planted runs, steps, notes and edges answer the same `queue_rows` on
/// both stores, fixture rows included: the latest graph run with its target hostname and first
/// parked step, the latest note, the open blockers in byte order, all in D2 order.
#[tokio::test(flavor = "multi_thread")]
async fn queue_rows_answer_alike_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let facts = QueueFacts::new();
    let mem = queue_facts_mem(&facts);
    queue_facts_pg(&db.pool, &facts).await;
    plant_queue_facts(pg, &facts).await;
    plant_queue_facts(&mem, &facts).await;
    for item in [
        ids::HTUI_ANA_2,
        ids::AGY_FIX_1,
        ids::HTUI_FEAT_2,
        ids::HTUI_FEAT_1,
        ids::HTUI_FEAT_3,
        ids::HTUI_CLEAN_1,
    ] {
        pg.queue_item(item, ids::BOX, None, ids::USER, facts.at)
            .await
            .expect("queue on Postgres");
        mem.queue_item(item, ids::BOX, None, ids::USER, facts.at)
            .await
            .expect("queue on MemStore");
    }

    let rows = pg
        .queue_rows(ids::BOX)
        .await
        .expect("queue_rows on Postgres");
    assert_eq!(
        rows,
        mem.queue_rows(ids::BOX)
            .await
            .expect("queue_rows on MemStore"),
        "one answer, both stores"
    );
    assert_eq!(
        rows.iter().map(|row| row.entry.item_id).collect::<Vec<_>>(),
        [
            ids::HTUI_FEAT_1,
            ids::HTUI_FEAT_3,
            ids::HTUI_ANA_2,
            ids::HTUI_FEAT_2,
            ids::HTUI_CLEAN_1,
            ids::AGY_FIX_1,
        ],
        "priority 2, 1, then created_at"
    );
    let ana = &rows[2];
    assert_eq!(
        ana.latest_run.as_ref().map(|run| (run.id, run.status)),
        Some((facts.latest, RunStatus::Queued)),
        "the latest graph run, not the later chat run"
    );
    assert_eq!(
        ana.latest_run_status,
        Some(RunStatus::Queued),
        "MOD-144: the item's state derives from the same graph run here, the cancel being older"
    );
    assert_eq!(ana.latest_note.as_deref(), Some("the later note"));
    assert_eq!(
        ana.open_blockers,
        ["FEAT-1", "TOOL-1"],
        "`htui` and `agy` `FEAT-1` list one key"
    );
    assert_eq!(
        rows[3].open_blockers,
        ["FEAT-1"],
        "the fixture's FEAT-2 edge"
    );
    let laptop = rows[5].latest_run.as_ref().expect("the LAPTOP-B run");
    assert_eq!(
        (
            laptop.target_box_id,
            laptop.target_hostname.as_deref(),
            laptop.parked_step
        ),
        (facts.laptop, Some("LAPTOP-B"), Some(facts.steps[2]))
    );
    assert_eq!(
        (laptop.driver_box_id, laptop.driver_hostname.as_deref()),
        (facts.laptop, Some("LAPTOP-B")),
        "MOD-130 M3 P5: no driver, so the target box drives it, on both stores"
    );
    assert!(
        pg.queue_rows(facts.laptop)
            .await
            .expect("an empty queue")
            .is_empty()
    );

    db.drop_db().await;
}

/// MOD-130 M3 T3 (D8, P5): a queued child-box run's queue fact names both boxes: the machine
/// that drives it (`driver_box_id`, `driver_hostname`) and the child its work runs on
/// (`target_box_id`, `target_hostname`). The `MemStore` half is `queue_rows_name_the_driving_box`
/// in `store::mem`.
#[tokio::test(flavor = "multi_thread")]
async fn queue_rows_name_the_driving_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;
    let child = child_box_of_the_fixture(store, "queue-child").await;
    let item = store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "driven from the machine"))
        .await
        .expect("the mint lands")
        .id;
    let run = store
        .create_run(NewRun {
            target_box_id: child,
            executing_box_id: Some(ids::BOX),
            ..race_run(item)
        })
        .await
        .expect("a run on the child, driven by the machine")
        .id;
    store
        .queue_item(item, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("queue");

    let rows = store.queue_rows(ids::BOX).await.expect("read");
    let fact = rows
        .iter()
        .find(|row| row.entry.item_id == item)
        .and_then(|row| row.latest_run.as_ref())
        .expect("the run");
    assert_eq!(fact.id, run);
    assert_eq!(
        (
            fact.driver_box_id,
            fact.driver_hostname.as_deref(),
            fact.target_box_id,
            fact.target_hostname.as_deref()
        ),
        (ids::BOX, Some("DESKTOP-HTUI"), child, Some("queue-child")),
        "driven by the machine, its work on the child"
    );

    db.drop_db().await;
}

// ---- MOD-144 PD5: the inherent queue reads and writes, Postgres against MemStore ----------------

/// Runs one graph run of `item` (in `project`) to `to` through the trait, so both stores take the
/// same id and instant. A `done` run is claimed first: only a running run finishes `done`.
async fn run_item_to<S: htui_core::store::WriteStore>(
    store: &S,
    (project, item): (ProjectId, ItemId),
    run: RunId,
    to: RunStatus,
    at: DateTime<Utc>,
) {
    store
        .create_run(NewRun {
            id: run,
            project_id: project,
            queued_at: at,
            ..race_run(item)
        })
        .await
        .expect("the run is created");
    if to == RunStatus::Done {
        assert_eq!(
            store
                .claim_run(
                    run,
                    ids::BOX,
                    uuid::Uuid::now_v7(),
                    at,
                    TimeDelta::minutes(5)
                )
                .await
                .expect("the claim is answered"),
            Claim::Admitted,
            "the fixture box has a free slot"
        );
    }
    store
        .finish_run(run, to, None, at)
        .await
        .expect("the run finishes");
}

/// The Platform workspace's two projects, `htui` and `agy`.
fn platform_scope() -> htui_core::model::Scope {
    htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    }
}

/// MOD-144 PD6: `queue_rows` keeps two latest runs apart. An item whose `done` run is followed
/// by a cancelled one shows the cancel as its latest run (`QueueRunFact`, cancels included) and
/// `done` as `latest_run_status` (the run its state derives from, cancels skipped), so it reads
/// `done`; on both stores alike.
#[tokio::test(flavor = "multi_thread")]
async fn queue_rows_keep_a_cancelled_latest_run_beside_the_latest_status() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let item = (ids::PROJECT_HTUI, ids::HTUI_ANA_2);
    let (done, cancelled) = (RunId::new(), RunId::new());
    for (run, to, queued) in [
        (done, RunStatus::Done, at),
        (cancelled, RunStatus::Cancelled, at + TimeDelta::seconds(1)),
    ] {
        run_item_to(pg, item, run, to, queued).await;
        run_item_to(&mem, item, run, to, queued).await;
    }
    pg.queue_item(item.1, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue on Postgres");
    mem.queue_item(item.1, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue on MemStore");

    let rows = pg
        .queue_rows(ids::BOX)
        .await
        .expect("queue_rows on Postgres");
    assert_eq!(
        rows,
        mem.queue_rows(ids::BOX)
            .await
            .expect("queue_rows on MemStore"),
        "one answer, both stores"
    );
    let row = rows
        .iter()
        .find(|row| row.entry.item_id == item.1)
        .expect("ANA-2 is queued");
    assert_eq!(
        row.latest_run.as_ref().map(|run| (run.id, run.status)),
        Some((cancelled, RunStatus::Cancelled)),
        "the queue overlay's latest run keeps the cancel"
    );
    assert_eq!(
        row.latest_run_status,
        Some(RunStatus::Done),
        "the state's latest run skips it"
    );
    assert_eq!(row.state(), ItemState::Done, "so the item reads finished");

    db.drop_db().await;
}

/// MOD-144's readiness on both stores' `ready_items`: `open` with no non-cancelled graph run, and
/// every `blocked_by` target released (closed, or its latest graph run `done`). A queued run
/// holds an item, its cancel hands it back; a target whose rework run is running holds its
/// dependent until that run finishes `done`; a target whose latest run failed holds it too.
#[tokio::test(flavor = "multi_thread")]
async fn ready_items_skip_cancelled_runs_and_wait_on_a_rework_run() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    // ANA-2 waits on FEAT-1 (`done` RUN_1, then the running rework RUN_4); agy FEAT-1 on CLEAN-1
    // (latest `failed`). agy FIX-1 already waits on agy ANA-1 (latest `done`) in the fixture.
    let edges = [
        (ids::HTUI_ANA_2, ids::HTUI_FEAT_1),
        (ids::AGY_FEAT_1, ids::HTUI_CLEAN_1),
    ];
    let mut data = htui_core::fixtures::demo_data();
    for (from, to) in edges {
        data.links.push(htui_core::model::ItemLink {
            from_item_id: from,
            to_item_id: to,
            kind: htui_core::model::LinkKind::BlockedBy,
            proposed_by_step_id: None,
            created_at: at,
            updated_at: at,
            deleted_at: None,
        });
        sqlx::query(
            "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
             VALUES ($1, $2, 'blocked_by', $3, $3)",
        )
        .bind(from.as_uuid())
        .bind(to.as_uuid())
        .bind(at)
        .execute(&db.pool)
        .await
        .expect("plant an edge");
    }
    let mem = htui_core::store::MemStore::from_demo(data);
    let pg = &db.store;
    let scope = platform_scope();
    let ready = async || -> Vec<ItemId> {
        let on_pg: Vec<ItemId> = pg
            .ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items on Postgres")
            .into_iter()
            .map(|row| row.id)
            .collect();
        let on_mem: Vec<ItemId> = mem
            .ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items on MemStore")
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(on_pg, on_mem, "one answer, both stores");
        on_pg
    };

    assert_eq!(
        ready().await,
        [ids::AGY_FIX_1],
        "agy FIX-1's target is finished; ANA-2's is reworking and agy FEAT-1's failed"
    );

    let queued = RunId::new();
    let new = NewRun {
        id: queued,
        project_id: ids::PROJECT_AGY,
        queued_at: at,
        ..race_run(ids::AGY_FIX_1)
    };
    pg.create_run(new.clone()).await.expect("queue on Postgres");
    mem.create_run(new).await.expect("queue on MemStore");
    assert_eq!(ready().await, [], "a queued run holds its item");
    pg.finish_run(queued, RunStatus::Cancelled, None, at)
        .await
        .expect("cancel on Postgres");
    mem.finish_run(queued, RunStatus::Cancelled, None, at)
        .await
        .expect("cancel on MemStore");
    assert_eq!(
        ready().await,
        [ids::AGY_FIX_1],
        "its cancel hands the item back: the latest-run rule skips a cancelled run"
    );

    pg.finish_run(ids::RUN_4, RunStatus::Done, None, at)
        .await
        .expect("finish the rework on Postgres");
    mem.finish_run(ids::RUN_4, RunStatus::Done, None, at)
        .await
        .expect("finish the rework on MemStore");
    assert_eq!(
        ready().await,
        [ids::HTUI_ANA_2, ids::AGY_FIX_1],
        "the rework run finishing `done` releases ANA-2"
    );

    db.drop_db().await;
}

/// MOD-144: `prune_finished_entries` drops the entries of closed items and of finished ones
/// (latest graph run `done`, a later cancel skipped), and keeps every other, alike on both
/// stores.
#[tokio::test(flavor = "multi_thread")]
async fn prune_drops_finished_and_closed_entries_alike() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let ana_2 = (ids::PROJECT_HTUI, ids::HTUI_ANA_2);
    let (done, cancelled) = (RunId::new(), RunId::new());
    for (run, to, queued) in [
        (done, RunStatus::Done, at),
        (cancelled, RunStatus::Cancelled, at + TimeDelta::seconds(1)),
    ] {
        run_item_to(pg, ana_2, run, to, queued).await;
        run_item_to(&mem, ana_2, run, to, queued).await;
    }
    let pruned = [
        ids::HTUI_ANA_2, // `done`, then a cancel
        ids::HTUI_ANA_1, // `done`
        ids::AGY_ANA_1,  // `done`
        ids::HTUI_FIX_1, // closed
    ];
    let kept = [
        ids::HTUI_FEAT_1,  // `done`, then a running rework
        ids::HTUI_FEAT_3,  // queued
        ids::HTUI_CLEAN_1, // failed
        ids::HTUI_TOOL_1,  // needs you
        ids::HTUI_FEAT_2,  // blocked
        ids::AGY_FIX_1,    // open, no run
    ];
    for item in pruned.iter().chain(&kept) {
        pg.queue_item(*item, ids::BOX, None, ids::USER, at)
            .await
            .expect("queue on Postgres");
        mem.queue_item(*item, ids::BOX, None, ids::USER, at)
            .await
            .expect("queue on MemStore");
    }

    let on_pg = pg
        .prune_finished_entries(ids::BOX)
        .await
        .expect("prune on Postgres");
    let on_mem = mem
        .prune_finished_entries(ids::BOX)
        .await
        .expect("prune on MemStore");
    assert_eq!(on_pg, on_mem, "both stores drop as many entries");
    let left = |rows: Vec<htui_core::model::QueueRow>| -> std::collections::BTreeSet<ItemId> {
        rows.into_iter().map(|row| row.entry.item_id).collect()
    };
    let left_pg = left(
        pg.queue_rows(ids::BOX)
            .await
            .expect("queue_rows on Postgres"),
    );
    assert_eq!(
        left_pg,
        left(
            mem.queue_rows(ids::BOX)
                .await
                .expect("queue_rows on MemStore")
        ),
        "and keep the same ones"
    );
    for item in pruned {
        assert!(!left_pg.contains(&item), "{item} is closed or finished");
    }
    for item in kept {
        assert!(
            left_pg.contains(&item),
            "{item} is neither closed nor finished"
        );
    }

    db.drop_db().await;
}

/// MOD-12 M3 D3: the same moves answer the same booleans and leave the same queue, positions
/// included, on both stores; an entry queued after the moves goes last.
#[tokio::test(flavor = "multi_thread")]
async fn move_queue_entry_answers_alike_on_both_stores() {
    use htui_core::model::QueueMove;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now();
    // Priority 0 each: created_at decides, ANA-2, FEAT-2, CLEAN-1.
    let (a, b, c) = (ids::HTUI_ANA_2, ids::HTUI_FEAT_2, ids::HTUI_CLEAN_1);
    for item in [c, b, a] {
        pg.queue_item(item, ids::BOX, None, ids::USER, at)
            .await
            .expect("queue on Postgres");
        mem.queue_item(item, ids::BOX, None, ids::USER, at)
            .await
            .expect("queue on MemStore");
    }

    for (item, to, moved, order) in [
        (a, QueueMove::Up, false, [a, b, c]),
        (c, QueueMove::Down, false, [a, b, c]),
        (ids::HTUI_FIX_1, QueueMove::Up, false, [a, b, c]),
        (b, QueueMove::Up, true, [b, a, c]),
        (b, QueueMove::Up, false, [b, a, c]),
        (a, QueueMove::Down, true, [b, c, a]),
    ] {
        let on_pg = pg
            .move_queue_entry(ids::BOX, item, to)
            .await
            .expect("the Postgres move");
        let on_mem = mem
            .move_queue_entry(ids::BOX, item, to)
            .await
            .expect("the MemStore move");
        assert_eq!((on_pg, on_mem), (moved, moved), "{item} {to:?}");
        assert_eq!(queue_alike(pg, &mem, ids::BOX).await, order);
    }
    let positions: Vec<Option<i32>> = pg
        .queue_entries(ids::BOX)
        .await
        .expect("read")
        .into_iter()
        .map(|entry| entry.position)
        .collect();
    assert_eq!(positions, [Some(1), Some(2), Some(3)]);

    let d = ItemId::new();
    queue_feat(pg, d, 9).await;
    queue_feat(&mem, d, 9).await;
    pg.queue_item(d, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue on Postgres");
    mem.queue_item(d, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue on MemStore");
    assert_eq!(
        queue_alike(pg, &mem, ids::BOX).await,
        [b, c, a, d],
        "an entry queued after a move goes last, whatever its priority"
    );
    let item = pg.item(b).await.expect("read").expect("FEAT-2");
    assert_eq!(
        (item.priority, item.version),
        {
            let mem_item = mem.item(b).await.expect("read").expect("FEAT-2");
            (mem_item.priority, mem_item.version)
        },
        "a move never touches the item"
    );

    db.drop_db().await;
}

// ---- MOD-12 M3 R1 L1: the queue's writers lock its entries in `item_id` order --------------------

/// Three fresh FEATs queued on `ids::BOX`, their heap order the reverse of their `item_id` order
/// (the highest id is queued first), answered as `[lowest, middle, highest]`. A writer that locks
/// in heap order takes the highest first; one that locks in `item_id` order, the lowest.
async fn queued_against_id_order(db: &common::TestDb) -> [ItemId; 3] {
    let mut items = [ItemId::new(), ItemId::new(), ItemId::new()];
    items.sort();
    let at = Utc::now();
    for &item in items.iter().rev() {
        queue_feat(&db.store, item, 0).await;
        db.store
            .queue_item(item, ids::BOX, None, ids::USER, at)
            .await
            .expect("the item queues");
    }
    items
}

/// Whether `item`'s entry can be locked right now, from a transaction of its own (`NOWAIT`, so a
/// lock another transaction holds answers `false` at once).
async fn entry_lockable(pool: &PgPool, item: ItemId) -> bool {
    let mut probe = pool.begin().await.expect("begin the probe");
    let locked = sqlx::query("SELECT 1 FROM queue_entry WHERE item_id = $1 FOR UPDATE NOWAIT")
        .bind(item.as_uuid())
        .execute(&mut *probe)
        .await;
    probe.rollback().await.expect("release the probe");
    match locked {
        Ok(_) => true,
        Err(sqlx::Error::Database(err)) if err.code().as_deref() == Some("55P03") => false,
        Err(err) => panic!("the probe failed: {err}"),
    }
}

/// A transaction holding `item`'s entry row lock until it is rolled back.
async fn hold_entry(pool: &PgPool, item: ItemId) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut holder = pool.begin().await.expect("begin the holder");
    sqlx::query("SELECT 1 FROM queue_entry WHERE item_id = $1 FOR UPDATE")
        .bind(item.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the entry");
    holder
}

/// MOD-12 M3 R1 L1 (Postgres only): `move_queue_entry` locks the box's entries in `item_id`
/// order. With the lowest id's entry held elsewhere, the move waits on it holding nothing, so the
/// highest id's entry is still free; a move locking in heap order would already hold it.
#[tokio::test(flavor = "multi_thread")]
async fn move_queue_entry_locks_the_entries_in_item_id_order() {
    use htui_core::model::QueueMove;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let [lowest, middle, highest] = queued_against_id_order(&db).await;
    let holder = hold_entry(&db.pool, lowest).await;
    let mover = tokio::spawn({
        let store = db.store.clone();
        async move {
            store
                .move_queue_entry(ids::BOX, middle, QueueMove::Up)
                .await
        }
    });
    lock_waiters(&db.pool, 1).await;
    let free = entry_lockable(&db.pool, highest).await;
    holder.rollback().await.expect("release the lowest entry");

    assert!(
        mover.await.expect("the move task").expect("the move"),
        "the move lands once the lowest entry is released"
    );
    assert!(
        free,
        "the move waits on the lowest id before it locks any higher one"
    );

    db.drop_db().await;
}

/// MOD-12 M3 R1 L1 (Postgres only): `prune_finished_entries` locks the entries it deletes in
/// `item_id` order, as `move_queue_entry` does, so the two never wait on each other in a cycle.
#[tokio::test(flavor = "multi_thread")]
async fn prune_finished_entries_locks_the_entries_in_item_id_order() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let items = queued_against_id_order(&db).await;
    let [lowest, _, highest] = items;
    // The fixture's own finished entries are pruned first, so only the three are left to delete.
    db.store
        .prune_finished_entries(ids::BOX)
        .await
        .expect("prune");
    let finished: Vec<uuid::Uuid> = items.iter().map(|item| item.as_uuid()).collect();
    sqlx::query(
        "UPDATE item SET status = 'closed', resolution = 'done', closed_at = now() \
          WHERE id = ANY($1)",
    )
    .bind(&finished[..])
    .execute(&db.pool)
    .await
    .expect("close the three items");
    let holder = hold_entry(&db.pool, lowest).await;
    let pruner = tokio::spawn({
        let store = db.store.clone();
        async move { store.prune_finished_entries(ids::BOX).await }
    });
    lock_waiters(&db.pool, 1).await;
    let free = entry_lockable(&db.pool, highest).await;
    holder.rollback().await.expect("release the lowest entry");

    assert_eq!(
        pruner.await.expect("the prune task").expect("the prune"),
        3,
        "the prune deletes all three once the lowest entry is released"
    );
    assert!(
        free,
        "the prune waits on the lowest id before it locks any higher one"
    );

    db.drop_db().await;
}

/// MOD-12 M3 R1 L1 (Postgres only): moves and prunes racing on one box's queue all answer; none
/// is aborted as a deadlock victim (40P01). Each round re-queues six items, half of them
/// finished, and runs four moves and two prunes at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_moves_and_prunes_never_deadlock() {
    use htui_core::model::QueueMove;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut items: Vec<ItemId> = (0..6).map(|_| ItemId::new()).collect();
    items.sort();
    for &item in items.iter().rev() {
        queue_feat(&db.store, item, 0).await;
    }
    let finished: Vec<uuid::Uuid> = items.iter().step_by(2).map(|item| item.as_uuid()).collect();
    for round in 0..20 {
        sqlx::query(
            "UPDATE item SET status = 'open', resolution = NULL, closed_at = NULL \
              WHERE id = ANY($1)",
        )
        .bind(&finished[..])
        .execute(&db.pool)
        .await
        .expect("reopen the closed items");
        for &item in items.iter().rev() {
            db.store
                .queue_item(item, ids::BOX, None, ids::USER, Utc::now())
                .await
                .expect("the item queues");
        }
        sqlx::query(
            "UPDATE item SET status = 'closed', resolution = 'done', closed_at = now() \
              WHERE id = ANY($1)",
        )
        .bind(&finished[..])
        .execute(&db.pool)
        .await
        .expect("close half the items");
        let moves = (0..4).map(|n| {
            let store = db.store.clone();
            let item = items[(round + n) % items.len()];
            let to = if n % 2 == 0 {
                QueueMove::Up
            } else {
                QueueMove::Down
            };
            tokio::spawn(async move { store.move_queue_entry(ids::BOX, item, to).await.map(drop) })
        });
        let prunes = (0..2).map(|_| {
            let store = db.store.clone();
            tokio::spawn(async move { store.prune_finished_entries(ids::BOX).await.map(drop) })
        });
        for answer in join_all(moves.chain(prunes).collect::<Vec<_>>()).await {
            answer
                .expect("the task")
                .unwrap_or_else(|err| panic!("round {round}: a racing queue write failed: {err}"));
        }
    }

    db.drop_db().await;
}

// ---- MOD-12 M3 review R1: the overlay's batched tag read (M2) and its last close (L4) ----------

/// Review R1 M2: `missing_tags_of` answers alike on both stores, and for every known item exactly
/// what `missing_tags` answers for it; an unknown item is left out, and an unknown box is refused
/// as `missing_tags` refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn missing_tags_of_answers_missing_tags_per_item_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let (tagged, covered) = (ItemId::new(), ItemId::new());
    for (id, tags) in [
        (
            tagged,
            ["zulu", "cuda", "rust", "gpu", "cuda", "Alpha"].as_slice(),
        ),
        (covered, ["gpu", "rust"].as_slice()),
    ] {
        let new = NewItem {
            id,
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "tagged".to_owned(),
            body: String::new(),
            required_tags: tags.iter().map(|&tag| tag.to_owned()).collect(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        };
        pg.mint_item(new.clone()).await.expect("mint on Postgres");
        mem.mint_item(new).await.expect("mint on MemStore");
    }
    let unknown = ItemId::new();
    let items = [
        tagged,
        covered,
        ids::HTUI_ANA_2,
        ids::HTUI_TOOL_1,
        unknown,
        tagged,
    ];
    let batched = pg
        .missing_tags_of(&items, ids::BOX)
        .await
        .expect("the Postgres read");
    assert_eq!(
        batched,
        mem.missing_tags_of(&items, ids::BOX)
            .await
            .expect("the MemStore read"),
        "same answer on both stores"
    );
    for item in items {
        match pg.missing_tags(item, ids::BOX).await {
            Ok(tags) => assert_eq!(batched.get(&item), Some(&tags), "{item}"),
            Err(htui_core::store::StoreError::NotFound { entity: "item", .. }) => {
                assert!(!batched.contains_key(&item), "{item} is unknown");
            }
            Err(err) => panic!("missing_tags({item}): {err}"),
        }
    }
    assert_eq!(batched.len(), 4);
    assert_eq!(
        batched[&tagged],
        ["Alpha", "cuda", "zulu"],
        "bytes order, deduplicated"
    );
    assert!(batched[&covered].is_empty());
    for answer in [
        pg.missing_tags_of(&[], ids::BOX).await,
        mem.missing_tags_of(&[], ids::BOX).await,
    ] {
        assert!(answer.expect("the read answers").is_empty());
    }
    for answer in [
        pg.missing_tags_of(&items, BoxId::new()).await,
        mem.missing_tags_of(&items, BoxId::new()).await,
    ] {
        assert!(matches!(
            answer,
            Err(htui_core::store::StoreError::NotFound { entity: "box", .. })
        ));
    }

    db.drop_db().await;
}

/// Review R1 L4: `last_closed_batch` answers the box's most recently closed batch alike on both
/// stores (its close reason and instant are what the overlay's header shows), whatever is open
/// now; `None` before any batch closed.
#[tokio::test(flavor = "multi_thread")]
async fn last_closed_batch_answers_alike_on_both_stores() {
    use htui_core::model::BatchClose;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);

    assert_eq!(pg.last_closed_batch(ids::BOX).await.expect("read"), None);
    assert_eq!(mem.last_closed_batch(ids::BOX).await.expect("read"), None);
    let pg_first = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    assert_eq!(
        pg.last_closed_batch(ids::BOX).await.expect("read"),
        None,
        "an open batch is not closed"
    );
    pg.close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("pause");
    mem.close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("pause");
    let (pg_paused, mem_paused) = (
        pg.last_closed_batch(ids::BOX)
            .await
            .expect("read")
            .expect("one closed"),
        mem.last_closed_batch(ids::BOX)
            .await
            .expect("read")
            .expect("one closed"),
    );
    assert_eq!(pg_paused.id, pg_first.id);
    assert_eq!(batch_shape(&pg_paused), batch_shape(&mem_paused));
    assert_eq!(pg_paused.closed_reason, Some(BatchClose::Paused));

    let pg_second = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_second = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    pg.close_drained_batch(pg_second.id, &[], later)
        .await
        .expect("drain")
        .expect("nothing keeps it open");
    mem.close_drained_batch(mem_second.id, &[], later)
        .await
        .expect("drain")
        .expect("nothing keeps it open");
    pg.open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    mem.open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    let (pg_drained, mem_drained) = (
        pg.last_closed_batch(ids::BOX)
            .await
            .expect("read")
            .expect("two closed"),
        mem.last_closed_batch(ids::BOX)
            .await
            .expect("read")
            .expect("two closed"),
    );
    assert_eq!(
        pg_drained.id, pg_second.id,
        "the latest close, a third batch open"
    );
    assert_eq!(batch_shape(&pg_drained), batch_shape(&mem_drained));
    assert_eq!(
        (pg_drained.closed_reason, pg_drained.closed_at),
        (Some(BatchClose::Drained), Some(later))
    );
    assert_eq!(
        pg.last_closed_batch(BoxId::new()).await.expect("read"),
        None,
        "another box has none"
    );

    db.drop_db().await;
}

/// MOD-125 M2 D10 (M1 review L-3): `fk_queue_entry_workspace`'s refusal reads in
/// [`workspace_gone`]'s sentence, `MemStore`'s
/// (`mem.rs::queue_item_naming_a_gone_workspace_reads_switch_workspace`); nothing is queued.
#[tokio::test(flavor = "multi_thread")]
async fn queue_item_naming_a_gone_workspace_reads_switch_workspace() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let workspace = pg
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "gone".to_owned(),
            name: "Gone".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    pg.delete_workspace(workspace)
        .await
        .expect("the workspace is deleted");

    let refused = pg
        .queue_item(
            ids::HTUI_CLEAN_1,
            ids::BOX,
            Some(workspace),
            ids::USER,
            Utc::now(),
        )
        .await;
    assert_eq!(
        refused,
        Err(htui_core::store::StoreError::Constraint(workspace_gone())),
        "a gone workspace reads \"switch workspace\""
    );
    assert!(
        pg.queue_entries(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .all(|entry| entry.item_id != ids::HTUI_CLEAN_1),
        "the refusal queued nothing"
    );

    db.drop_db().await;
}

/// MOD-125 D3: `queue_item` records the workspace the item was queued from on Postgres, as on
/// `MemStore` (`mem.rs::queue_item_records_its_workspace`): stored and returned, read back by
/// `queue_entries` and `queue_rows`; a repeat with another workspace answers the stored entry
/// unchanged; an unknown workspace is `fk_queue_entry_workspace`'s refusal and stores nothing.
#[tokio::test(flavor = "multi_thread")]
async fn queue_item_records_its_workspace() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let at = Utc::now();

    let refused = pg
        .queue_item(
            ids::HTUI_CLEAN_1,
            ids::BOX,
            Some(WorkspaceId::new()),
            ids::USER,
            at,
        )
        .await;
    assert!(
        matches!(refused, Err(htui_core::store::StoreError::Constraint(_))),
        "an unknown workspace is refused: {refused:?}"
    );
    assert!(
        pg.queue_entries(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .all(|entry| entry.item_id != ids::HTUI_CLEAN_1),
        "the refusal stored nothing"
    );

    let entry = pg
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            Some(ids::WORKSPACE_PLATFORM),
            ids::USER,
            at,
        )
        .await
        .expect("an open item queues");
    assert_eq!(entry.workspace_id, Some(ids::WORKSPACE_PLATFORM));
    let stored = pg.queue_entries(ids::BOX).await.expect("the read answers");
    assert!(stored.contains(&entry), "{stored:?}");
    let rows = pg.queue_rows(ids::BOX).await.expect("the read answers");
    assert_eq!(
        rows.iter()
            .find(|row| row.entry.item_id == ids::HTUI_ANA_2)
            .map(|row| row.entry.workspace_id),
        Some(Some(ids::WORKSPACE_PLATFORM)),
        "queue_rows carries the workspace too"
    );

    let again = pg
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            None,
            ids::USER,
            at + TimeDelta::minutes(1),
        )
        .await
        .expect("a repeat is answered");
    assert_eq!(
        again, entry,
        "a repeat answers the stored entry, its workspace included"
    );

    db.drop_db().await;
}

/// MOD-147 D8 (blueprint V2): a scope row's queue entry carries its workspace on Postgres as on
/// `MemStore` (`mem.rs::queue_item_fills_a_scope_rows_workspace_and_refuses_another`): `None` is
/// filled with the owner; another workspace is refused in the same sentence and queues nothing,
/// also on a re-queue of an item already queued (checked before `ON CONFLICT DO NOTHING`); a
/// re-queue with `None` answers the stored entry unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn queue_item_fills_a_scope_rows_workspace_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(6);
    let first_id = ItemId::new();
    let second_id = ItemId::new();
    let new_ws = |id: ItemId, title: &str| NewItem {
        id,
        project_id: ids::PROJECT_SCOPE_PLATFORM,
        kind_id: ids::KIND_SCOPE_PLATFORM_WS,
        title: title.to_owned(),
        body: String::new(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    };
    for (id, title) in [(first_id, "first"), (second_id, "second")] {
        pg.mint_item(new_ws(id, title))
            .await
            .expect("a WS item mints on Postgres");
        mem.mint_item(new_ws(id, title))
            .await
            .expect("a WS item mints on MemStore");
    }
    let refusal = htui_core::store::scope_row_run_workspace("@platform", ids::WORKSPACE_GRAPHICS);

    let pg_entry = pg
        .queue_item(first_id, ids::BOX, None, ids::USER, at)
        .await
        .expect("a scope-row item queues on Postgres");
    let mem_entry = mem
        .queue_item(first_id, ids::BOX, None, ids::USER, at)
        .await
        .expect("a scope-row item queues on MemStore");
    assert_eq!(pg_entry.workspace_id, Some(ids::WORKSPACE_PLATFORM));
    assert_eq!(pg_entry, mem_entry, "both stores store the same entry");

    let pg_before = pg.queue_entries(ids::BOX).await.expect("the read answers");
    let mem_before = mem.queue_entries(ids::BOX).await.expect("the read answers");
    for item in [second_id, first_id] {
        let pg_refused = pg
            .queue_item(item, ids::BOX, Some(ids::WORKSPACE_GRAPHICS), ids::USER, at)
            .await;
        let mem_refused = mem
            .queue_item(item, ids::BOX, Some(ids::WORKSPACE_GRAPHICS), ids::USER, at)
            .await;
        assert_eq!(
            pg_refused,
            Err(htui_core::store::StoreError::Constraint(refusal.clone())),
            "another workspace is refused on Postgres (re-queue: {})",
            item == first_id
        );
        assert_eq!(pg_refused, mem_refused, "both stores refuse alike");
    }
    assert_eq!(
        pg.queue_entries(ids::BOX).await.expect("the read answers"),
        pg_before,
        "the refusals queued nothing on Postgres"
    );
    assert_eq!(
        mem.queue_entries(ids::BOX).await.expect("the read answers"),
        mem_before,
        "the refusals queued nothing on MemStore"
    );

    let later = at + TimeDelta::minutes(1);
    let pg_again = pg
        .queue_item(first_id, ids::BOX, None, ids::USER, later)
        .await
        .expect("a repeat is answered on Postgres");
    let mem_again = mem
        .queue_item(first_id, ids::BOX, None, ids::USER, later)
        .await
        .expect("a repeat is answered on MemStore");
    assert_eq!(pg_again, pg_entry, "the stored entry, unchanged");
    assert_eq!(mem_again, mem_entry, "the stored entry, unchanged");

    db.drop_db().await;
}
