//! The `close_outs` topic of `pg_criteria`.

use super::*;

/// MOD-150 D3: two pools propose `a parent b` and `b parent a` at once. The advisory lock
/// serialises the two walks, so exactly one lands and the other is refused with its own
/// `parent_cycle`; exactly one live parent link joins the pair. Without the lock both walks would
/// read a graph with neither link under READ COMMITTED and both rows would land, a cycle. Ten
/// rounds, each on two fresh items with an unleased run and one step each.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_opposite_parents_close_no_cycle() {
    use htui_core::model::LinkKind;
    use htui_core::model::link::ProposeLink;
    use htui_core::store::{StoreError, parent_cycle};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let left = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let right = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    for round in 0..10 {
        let mut pair = Vec::new();
        for side in ["a", "b"] {
            let item = db
                .store
                .mint_item(race_item(
                    ids::KIND_HTUI_FEAT,
                    &format!("round {round} {side}"),
                ))
                .await
                .expect("mint the round's item")
                .id;
            let run = db
                .store
                .create_run(race_run(item))
                .await
                .expect("queue a graph run")
                .id;
            let step = db
                .store
                .create_step(htui_core::model::NewRunStep {
                    id: StepId::new(),
                    run_id: run,
                    position: 0,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "implement".to_owned(),
                    agent_id: Some(ids::AGENT_CLAUDE),
                    model: None,
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                })
                .await
                .expect("create the round's step")
                .id;
            pair.push((item, step));
        }
        let [(a, step_a), (b, step_b)] = pair[..] else {
            unreachable!("round {round}: two items")
        };
        let up = ProposeLink {
            from: a,
            to: b,
            kind: LinkKind::Parent,
            step: step_a,
        };
        let down = ProposeLink {
            from: b,
            to: a,
            kind: LinkKind::Parent,
            step: step_b,
        };

        let (first, second) = tokio::join!(
            left.propose_link(StepFence::Unleased, up),
            right.propose_link(StepFence::Unleased, down),
        );
        match (&first, &second) {
            (Ok(_), Err(StoreError::Constraint(refusal))) => assert_eq!(
                *refusal,
                parent_cycle(b, a),
                "round {round}: b parent a lost and names its own cycle"
            ),
            (Err(StoreError::Constraint(refusal)), Ok(_)) => assert_eq!(
                *refusal,
                parent_cycle(a, b),
                "round {round}: a parent b lost and names its own cycle"
            ),
            other => panic!("round {round}: exactly one parent lands, got {other:?}"),
        }
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM item_link WHERE kind = 'parent' AND deleted_at IS NULL \
             AND from_item_id = ANY($1)",
        )
        .bind(vec![a.as_uuid(), b.as_uuid()])
        .fetch_one(&db.pool)
        .await
        .expect("count the pair's live parent links");
        assert_eq!(live, 1, "round {round}: one live parent link, no cycle");
    }

    left.close().await;
    right.close().await;
    db.drop_db().await;
}

/// MOD-150 M3 D6: two pools propose `x implements` v1 and v2 of one document at once. Both take
/// the per-item advisory lock before the single-pin check, so exactly one lands and the loser is
/// refused with `document_already_pinned` naming the winner's version, never a 23505 and never two
/// live pins. Without the lock both checks would read no live link under READ COMMITTED and both
/// rows would land (they differ in `to_document_id`, so the unique does not stop them). Twenty
/// rounds, each on a fresh item and owner with an unleased run, released together by a barrier.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_versions_of_one_document_pin_one() {
    use htui_core::model::{ArtifactLinkKind, DocumentRef, NewDocument, ProposeDocumentLink};
    use htui_core::store::StoreError;
    use htui_core::store::traits::document_already_pinned;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..2 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }

    for round in 0..20 {
        let mut minted = Vec::new();
        for side in ["x", "owner"] {
            minted.push(
                db.store
                    .mint_item(race_item(
                        ids::KIND_HTUI_FEAT,
                        &format!("round {round} {side}"),
                    ))
                    .await
                    .expect("mint the round's item"),
            );
        }
        let [ref x, ref owner] = minted[..] else {
            unreachable!("round {round}: two items")
        };
        for _ in 0..2 {
            db.store
                .write_document(NewDocument {
                    id: htui_core::model::DocumentId::new(),
                    item_id: owner.id,
                    kind: "verdict".to_owned(),
                    title: format!("round {round} verdict"),
                    body: String::new(),
                    produced_by_step_id: None,
                    created_by: ids::USER,
                    created_at: Utc::now(),
                })
                .await
                .expect("write a verdict version");
        }
        let run = db
            .store
            .create_run(race_run(x.id))
            .await
            .expect("queue a graph run")
            .id;
        let step = db
            .store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create the round's step")
            .id;

        let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let mut tasks = Vec::new();
        for (pool, version) in pools.iter().zip([1, 2]) {
            let (pool, start) = (pool.clone(), std::sync::Arc::clone(&start));
            let link = ProposeDocumentLink {
                from: x.id,
                kind: ArtifactLinkKind::Implements,
                to: DocumentRef {
                    owner: owner.key.clone(),
                    kind: "verdict".to_owned(),
                    version: Some(version),
                },
                step,
            };
            tasks.push(tokio::spawn(async move {
                start.wait().await;
                pool.propose_document_link(StepFence::Unleased, link).await
            }));
        }
        let mut outcomes = Vec::new();
        for task in tasks {
            outcomes.push(task.await.expect("the proposal task completes"));
        }
        let winner = match (&outcomes[0], &outcomes[1]) {
            (Ok(_), Err(StoreError::Constraint(refusal))) => {
                assert_eq!(
                    *refusal,
                    document_already_pinned(x.id, ArtifactLinkKind::Implements, 1),
                    "round {round}: v2 lost to the pinned v1"
                );
                1
            }
            (Err(StoreError::Constraint(refusal)), Ok(_)) => {
                assert_eq!(
                    *refusal,
                    document_already_pinned(x.id, ArtifactLinkKind::Implements, 2),
                    "round {round}: v1 lost to the pinned v2"
                );
                2
            }
            other => panic!("round {round}: exactly one version is pinned, got {other:?}"),
        };
        let live: Vec<i32> = sqlx::query_scalar(
            "SELECT d.version FROM item_artifact_link l JOIN document d ON d.id = l.to_document_id \
              WHERE l.from_item_id = $1 AND l.deleted_at IS NULL",
        )
        .bind(x.id.as_uuid())
        .fetch_all(&db.pool)
        .await
        .expect("read the item's live document links");
        assert_eq!(live, [winner], "round {round}: one live pin, the winner's");
    }

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}

/// MOD-150 D3 (review R1, LOW-1): identical first-time `x duplicates y` proposals race from four
/// pools at once. `ON CONFLICT (from, to, kind)` absorbs only a primary-key conflict: a loser that
/// passed the pre-check beside the winner trips `uq_item_link_one_canonical` instead and answers
/// 23505, a constraint refusal for what D4 calls an idempotent upsert. The per-item advisory lock
/// serialises the proposals, so every one succeeds and exactly one live row lands. A hundred
/// rounds of eight proposals, each round on two fresh items with an unleased run and one step; the
/// eight run as spawned tasks released together by a barrier, so a missing lock fails nearly every
/// run (review R1 repair: twenty-five `join_all` rounds still passed one run in three).
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_identical_duplicates_all_land_one_row() {
    use htui_core::model::LinkKind;
    use htui_core::model::link::ProposeLink;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..4 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }

    for round in 0..100 {
        let x = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} x")))
            .await
            .expect("mint the duplicate")
            .id;
        let y = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} y")))
            .await
            .expect("mint the canonical")
            .id;
        let run = db
            .store
            .create_run(race_run(x))
            .await
            .expect("queue a graph run")
            .id;
        let step = db
            .store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create the round's step")
            .id;
        let link = ProposeLink {
            from: x,
            to: y,
            kind: LinkKind::Duplicates,
            step,
        };

        let start = std::sync::Arc::new(tokio::sync::Barrier::new(8));
        let racers: Vec<_> = pools
            .iter()
            .cycle()
            .take(8)
            .map(|pool| {
                let (pool, start) = (pool.clone(), std::sync::Arc::clone(&start));
                tokio::spawn(async move {
                    start.wait().await;
                    pool.propose_link(StepFence::Unleased, link).await
                })
            })
            .collect();
        for racer in join_all(racers).await {
            let answer = racer.expect("a racing proposal task completes");
            let row = answer.unwrap_or_else(|error| {
                panic!("round {round}: every identical proposal is an upsert, got {error:?}")
            });
            assert_eq!(
                (row.from_item_id, row.to_item_id, row.kind, row.deleted_at),
                (x, y, LinkKind::Duplicates, None),
                "round {round}: each answer is the one live row"
            );
        }
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM item_link WHERE kind = 'duplicates' AND deleted_at IS NULL \
             AND from_item_id = $1",
        )
        .bind(x.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the item's live canonical links");
        assert_eq!(live, 1, "round {round}: one live canonical link");
    }

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}

/// Waits, polling from `pool`, until `n` backends of this database wait on an advisory lock.
async fn advisory_waiters_reach(pool: &PgPool, n: i64) {
    for _ in 0..400 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks \
              WHERE locktype = 'advisory' AND NOT granted \
                AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_locks");
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{n} backends never came to wait on an advisory lock");
}

/// MOD-150 M2 D4: a close-out naming `x`'s canonical `b` races an agent's `x duplicates c`. Both
/// take the per-item advisory lock, so exactly one canonical lands live and the loser answers
/// `second_canonical` naming it, never 23505 from `uq_item_link_one_canonical` and never a
/// deadlock between the close-out's item row lock and the proposal's foreign-key lock on it. A
/// close-out that lost leaves `x` open. Fifty-two rounds, each on three fresh items and a
/// cancelled run of `x` (its step still proposes under the unleased fence). Rounds 0 and 1 fix
/// the order (review L3): a third connection holds the advisory lock while the first racer and
/// then the second queue on it, and Postgres grants it in queue order on release, so the
/// close-out wins round 0 and the proposal round 1 and both sides are seen to win. The other
/// rounds release the pair together by a barrier. Started at once the close-out nearly always
/// takes the lock first, so it starts up to 0.9 ms late, the lag cycling with the round.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_naming_a_canonical_races_an_agent_proposal() {
    use htui_core::model::link::ProposeLink;
    use htui_core::model::{LinkKind, Resolution};
    use htui_core::store::second_canonical;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..2 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }
    let mut wins = [0_u32; 2];

    for round in 0_u64..52 {
        let mut minted = Vec::new();
        for name in ["x", "b", "c"] {
            minted.push(
                db.store
                    .mint_item(race_item(
                        ids::KIND_HTUI_FEAT,
                        &format!("round {round} {name}"),
                    ))
                    .await
                    .expect("mint a race item")
                    .id,
            );
        }
        let [x, b, c] = minted[..] else {
            unreachable!("three items")
        };
        let run = db
            .store
            .create_run(race_run(x))
            .await
            .expect("queue a graph run")
            .id;
        let step = db
            .store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create the round's step")
            .id;
        db.store
            .finish_run(run, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("cancel the run, so it refuses no close-out");
        let summary = htui_core::model::NewDocument {
            id: htui_core::model::DocumentId::new(),
            item_id: x,
            kind: "summary".to_owned(),
            title: format!("round {round} summary"),
            body: String::new(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: Utc::now(),
        };

        // Round 0: the close-out queues first; round 1: the proposal does.
        let forced = match round {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        let holder = match forced {
            Some(_) => {
                let mut holder = db.pool.begin().await.expect("begin the lock holder");
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                    .bind(format!("item_link:duplicates:{x}"))
                    .execute(&mut *holder)
                    .await
                    .expect("hold the item's `duplicates` advisory lock");
                Some(holder)
            }
            None => None,
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(if forced.is_some() {
            1
        } else {
            2
        }));
        let lag = if forced.is_some() {
            std::time::Duration::ZERO
        } else {
            std::time::Duration::from_micros(round % 10 * 100)
        };
        let spawn_close = {
            let (pool, start) = (pools[0].clone(), std::sync::Arc::clone(&start));
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    // A spin, not `tokio::time::sleep`: the timer's millisecond grain overshoots.
                    let until = std::time::Instant::now() + lag;
                    while std::time::Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    pool.close_out(x, Resolution::Duplicate, Some(b), summary, &[])
                        .await
                        .map(|_| ())
                })
            }
        };
        let spawn_propose = {
            let (pool, start) = (pools[1].clone(), std::sync::Arc::clone(&start));
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    pool.propose_link(
                        StepFence::Unleased,
                        ProposeLink {
                            from: x,
                            to: c,
                            kind: LinkKind::Duplicates,
                            step,
                        },
                    )
                    .await
                    .map(|_| ())
                })
            }
        };
        let (close, propose) = match forced {
            None => (spawn_close(), spawn_propose()),
            Some(true) => {
                let close = spawn_close();
                advisory_waiters_reach(&db.pool, 1).await;
                let propose = spawn_propose();
                advisory_waiters_reach(&db.pool, 2).await;
                (close, propose)
            }
            Some(false) => {
                let propose = spawn_propose();
                advisory_waiters_reach(&db.pool, 1).await;
                let close = spawn_close();
                advisory_waiters_reach(&db.pool, 2).await;
                (close, propose)
            }
        };
        if let Some(holder) = holder {
            holder.commit().await.expect("release the advisory lock");
        }
        let closed = close.await.expect("the close-out task completes");
        let proposed = propose.await.expect("the proposal task completes");
        let canonical = match (&closed, &proposed) {
            (Ok(()), Err(htui_core::store::StoreError::Constraint(sentence))) => {
                assert_eq!(
                    *sentence,
                    second_canonical(x, b),
                    "round {round}: the proposal lost to the close-out's canonical"
                );
                wins[0] += 1;
                b
            }
            (Err(htui_core::store::StoreError::Constraint(sentence)), Ok(())) => {
                assert_eq!(
                    *sentence,
                    second_canonical(x, c),
                    "round {round}: the close-out lost to the agent's canonical"
                );
                wins[1] += 1;
                c
            }
            _ => panic!(
                "round {round}: exactly one canonical wins, the loser `second_canonical`; got \
                 close-out {closed:?}, proposal {proposed:?}"
            ),
        };
        let live: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT to_item_id FROM item_link WHERE kind = 'duplicates' AND deleted_at IS NULL \
             AND from_item_id = $1",
        )
        .bind(x.as_uuid())
        .fetch_all(&db.pool)
        .await
        .expect("read the item's live canonical links");
        assert_eq!(
            live,
            [canonical.as_uuid()],
            "round {round}: one live canonical link, the winner's"
        );
        let status: String = sqlx::query_scalar("SELECT status::text FROM item WHERE id = $1")
            .bind(x.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the item's status");
        assert_eq!(
            status,
            if canonical == b { "closed" } else { "open" },
            "round {round}: the item is closed exactly when the close-out won"
        );
    }
    eprintln!("close-out won {} rounds, the proposal {}", wins[0], wins[1]);
    assert!(
        wins[0] > 0 && wins[1] > 0,
        "both sides win a round (rounds 0 and 1 fix the order): {wins:?}"
    );

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}

/// A step of a fresh graph run of `item`, the run then cancelled: its step still proposes and
/// withdraws under the unleased fence, and the run refuses no close-out.
async fn cancelled_run_step(db: &common::TestDb, item: ItemId) -> StepId {
    let run = db
        .store
        .create_run(race_run(item))
        .await
        .expect("queue a graph run")
        .id;
    let step = db
        .store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create the run's step")
        .id;
    db.store
        .finish_run(run, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("cancel the run");
    step
}

/// Waits, polling from `pool`, until `n` backends of this database wait on a heavyweight lock
/// (a row lock's transaction or tuple lock included).
async fn lock_waiters_reach(pool: &PgPool, n: i64) {
    for _ in 0..400 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{n} backends never came to wait on a lock");
}

/// One `amend_requirement` of `id` from `expected`, decided by `amender`.
async fn race_amend(
    store: &PgStore,
    id: RequirementId,
    expected: i32,
    amender: ItemId,
) -> htui_core::store::Result<htui_core::model::RequirementUpdate> {
    store
        .amend_requirement(
            id,
            expected,
            htui_core::model::RequirementPatch {
                body: Some(format!("amended from {expected}")),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: None,
                reason: "amended".to_owned(),
            },
            amender,
        )
        .await
}

/// MOD-135 M1 S8: a `close_out_accepted` re-confirming citation `C` at the version `v` the
/// checklist showed races an `amend_requirement` of `C`'s requirement. The close-out reads the
/// requirement `FOR SHARE` (before its item lock, R1a) and the amend takes it `FOR UPDATE`, so
/// the two serialise and neither deadlocks (`40P01`): either the close-out commits first (the item
/// closed, `C` stamped `v`, and suspect again once the amend lands at `v + 1`), or the amend does
/// and the close-out answers `reconfirm_saw_another_version` with nothing written. Twenty-four
/// rounds, each on a fresh item over a `done` graph run and a fresh requirement amended once (so
/// `C` is suspect at `v = 2`). Rounds 0 and 1 fix the order: a third connection holds the
/// requirement row `FOR UPDATE` while the first racer and then the second queue on it, and
/// Postgres grants the row in queue order on release, so the close-out wins round 0 and the amend
/// round 1. The other rounds release the pair together by a barrier, the amend up to 0.9 ms late.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_reconfirm_and_an_amend_serialise() {
    close_out_amend_race(false).await;
}

/// MOD-135 R1a (review F1): [`a_close_out_reconfirm_and_an_amend_serialise`] with the racing amend
/// decided by **the item being closed**. The amend locks the requirement `FOR UPDATE` and then its
/// revision's and citation's foreign keys take `FOR KEY SHARE` on that item; a close-out that held
/// the item `FOR UPDATE` while it waited on the requirement closed a cycle (`40P01`) whenever the
/// amend reached the requirement first. The close-out now share-locks its requirements before the
/// item, so the same two outcomes, in the same forced orders, hold here too.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_reconfirm_and_its_own_amend_serialise() {
    close_out_amend_race(true).await;
}

/// The race of [`a_close_out_reconfirm_and_an_amend_serialise`]; with `own`, the racing amend is
/// decided by the item the close-out closes rather than by a separate amender.
async fn close_out_amend_race(own: bool) {
    use htui_core::model::{
        AcceptedReconfirm, CitationKind, CloseOutAccept, RequirementUpdate, Resolution,
    };
    use htui_core::store::StoreError;
    use htui_core::store::traits::reconfirm_saw_another_version;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..2 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }
    let amender = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "the amender"))
        .await
        .expect("mint the amender")
        .id;
    let mut wins = [0_u32; 2];

    for round in 0_u64..24 {
        let item = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round}")))
            .await
            .expect("mint a race item")
            .id;
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("queue a graph run")
            .id;
        assert!(
            db.store
                .transition_run(run, RunStatus::Queued, RunStatus::Running, Utc::now())
                .await
                .expect("start the run"),
            "round {round}: the run starts"
        );
        db.store
            .finish_run(run, RunStatus::Done, None, Utc::now())
            .await
            .expect("finish the run, so `done` closes the item");
        let cited = db
            .store
            .mint_requirement(
                ids::AREA_ENT,
                NewRequirement {
                    id: RequirementId::new(),
                    body: format!("round {round}"),
                    rationale: String::new(),
                    priority: Priority::Must,
                    created_by: ids::USER,
                    box_id: None,
                    refines_id: None,
                },
            )
            .await
            .expect("mint the cited requirement");
        db.store
            .cite(item, cited.id, CitationKind::Addresses, None)
            .await
            .expect("cite it");
        let seen = match race_amend(&db.store, cited.id, cited.version, amender)
            .await
            .expect("the first amend")
        {
            RequirementUpdate::Updated(head) => head.version,
            other => panic!("round {round}: the first amend diverged: {other:?}"),
        };
        let accept = CloseOutAccept {
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![AcceptedReconfirm {
                requirement: cited.id,
                kind: CitationKind::Addresses,
                version: seen,
            }],
        };
        let summary = race_summary(item, format!("round {round} summary"));

        // Round 0: the close-out queues first; round 1: the amend does.
        let forced = match round {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        let holder = match forced {
            Some(_) => {
                let mut holder = db.pool.begin().await.expect("begin the lock holder");
                sqlx::query("SELECT 1 FROM requirement WHERE id = $1 FOR UPDATE")
                    .bind(cited.id.as_uuid())
                    .execute(&mut *holder)
                    .await
                    .expect("hold the requirement row");
                Some(holder)
            }
            None => None,
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(if forced.is_some() {
            1
        } else {
            2
        }));
        let lag = if forced.is_some() {
            std::time::Duration::ZERO
        } else {
            std::time::Duration::from_micros(round % 10 * 100)
        };
        let spawn_close = {
            let (pool, start) = (pools[0].clone(), std::sync::Arc::clone(&start));
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    pool.close_out_accepted(item, &accept, summary, &[])
                        .await
                        .map(|_| ())
                })
            }
        };
        let decider = if own { item } else { amender };
        let spawn_amend = {
            let (pool, start) = (pools[1].clone(), std::sync::Arc::clone(&start));
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    // A spin, not `tokio::time::sleep`: the timer's millisecond grain overshoots.
                    let until = std::time::Instant::now() + lag;
                    while std::time::Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    race_amend(&pool, cited.id, seen, decider).await
                })
            }
        };
        let (close, amend) = match forced {
            None => (spawn_close(), spawn_amend()),
            Some(true) => {
                let close = spawn_close();
                lock_waiters_reach(&db.pool, 1).await;
                let amend = spawn_amend();
                lock_waiters_reach(&db.pool, 2).await;
                (close, amend)
            }
            Some(false) => {
                let amend = spawn_amend();
                lock_waiters_reach(&db.pool, 1).await;
                let close = spawn_close();
                lock_waiters_reach(&db.pool, 2).await;
                (close, amend)
            }
        };
        if let Some(holder) = holder {
            holder.commit().await.expect("release the requirement row");
        }
        let closed = close.await.expect("the close-out task completes");
        let amended = amend.await.expect("the amend task completes");
        match &amended {
            Ok(RequirementUpdate::Updated(head)) => assert_eq!(
                head.version,
                seen + 1,
                "round {round}: the amend lands at v + 1"
            ),
            other => panic!("round {round}: the amend must land, got {other:?}"),
        }

        let row = db
            .store
            .item(item)
            .await
            .expect("read the item")
            .expect("the item exists");
        let citation = db
            .store
            .item_requirements(item)
            .await
            .expect("read the citations")
            .into_iter()
            .find(|row| row.requirement.id == cited.id)
            .expect("the citation is live");
        let summaries: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM document WHERE item_id = $1 AND kind = 'summary'",
        )
        .bind(item.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the item's summaries");
        let close_won = match &closed {
            Ok(()) => {
                assert_eq!(
                    (row.status, row.resolution),
                    (Status::Closed, Some(Resolution::Done)),
                    "round {round}: the close-out closed the item"
                );
                assert_eq!(
                    (citation.requirement_version, citation.suspect),
                    (seen, true),
                    "round {round}: stamped at v, and suspect again after the amend"
                );
                assert_eq!(summaries, 1, "round {round}: the summary is written");
                wins[0] += 1;
                true
            }
            Err(StoreError::Constraint(sentence)) => {
                assert_eq!(
                    *sentence,
                    reconfirm_saw_another_version(
                        &cited.key,
                        CitationKind::Addresses,
                        seen,
                        seen + 1
                    ),
                    "round {round}: the close-out lost to the amend"
                );
                assert_eq!(
                    (row.status, row.resolution),
                    (Status::Open, None),
                    "round {round}: a refused close-out leaves the item open"
                );
                assert_eq!(
                    (citation.requirement_version, citation.suspect),
                    (cited.version, true),
                    "round {round}: and the stamp as it was"
                );
                assert_eq!(summaries, 0, "round {round}: and no summary");
                wins[1] += 1;
                false
            }
            Err(other) => panic!("round {round}: the close-out failed otherwise: {other:?}"),
        };
        if let Some(close_first) = forced {
            assert_eq!(
                close_won, close_first,
                "round {round}: the racer that queued first on the row wins"
            );
        }
    }
    assert!(
        wins.iter().all(|won| *won > 0),
        "both orders were seen: {wins:?}"
    );

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}

/// MOD-135 R2a: a `close_out_accepted` carrying a re-confirm races a `delete_project` of the
/// closing item's project. R1a's order holds the accepted requirement `FOR SHARE` before the item
/// `FOR UPDATE`; the delete holds every item of the project `FOR NO KEY UPDATE`
/// (`lock_activity_sources`) and then its cascade needs the requirement `FOR UPDATE`. That is a
/// cycle, and Postgres aborts the close-out (it has waited longest) with `40P01`; the close-out
/// now re-runs its transaction, so the delete takes everything and the close-out answers
/// `NotFound` for the item, as it did before R1a.
///
/// The interleaving is forced: a third connection holds the project row `FOR KEY SHARE`, so the
/// delete, past its counts and its item locks, waits at `DELETE FROM project`. The close-out is
/// started next and comes to wait on the item row, its requirement already share-locked; then the
/// holder lets go and the cascade reaches the requirement. Both waits are well inside one
/// `deadlock_timeout`, so the close-out's check is the one that finds the cycle.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_reconfirm_and_a_project_delete_serialise() {
    use htui_core::model::{
        AcceptedReconfirm, CitationKind, CloseOutAccept, RequirementUpdate, Resolution,
    };
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let racer = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a racing pool")
        .store;
    let deleter = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a deleting pool")
        .store;
    let amender = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "the amender"))
        .await
        .expect("mint the amender")
        .id;
    let item = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "the closing item"))
        .await
        .expect("mint the closing item")
        .id;
    let run = db
        .store
        .create_run(race_run(item))
        .await
        .expect("queue a graph run")
        .id;
    assert!(
        db.store
            .transition_run(run, RunStatus::Queued, RunStatus::Running, Utc::now())
            .await
            .expect("start the run"),
        "the run starts"
    );
    db.store
        .finish_run(run, RunStatus::Done, None, Utc::now())
        .await
        .expect("finish the run, so `done` closes the item");
    let cited = db
        .store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                id: RequirementId::new(),
                body: "cited by the closing item".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("mint the cited requirement");
    db.store
        .cite(item, cited.id, CitationKind::Addresses, None)
        .await
        .expect("cite it");
    let seen = match race_amend(&db.store, cited.id, cited.version, amender)
        .await
        .expect("the amend that makes the citation suspect")
    {
        RequirementUpdate::Updated(head) => head.version,
        other => panic!("the amend diverged: {other:?}"),
    };
    let accept = CloseOutAccept {
        resolution: Resolution::Done,
        names: None,
        reconfirm: vec![AcceptedReconfirm {
            requirement: cited.id,
            kind: CitationKind::Addresses,
            version: seen,
        }],
    };
    let summary = race_summary(item, "closed under a project delete".to_owned());

    let mut holder = db.pool.begin().await.expect("begin the lock holder");
    sqlx::query("SELECT 1 FROM project WHERE id = $1 FOR KEY SHARE")
        .bind(ids::PROJECT_HTUI.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("hold the project row");
    let deleting = {
        let deleter = deleter.clone();
        tokio::spawn(async move { deleter.delete_project(ids::PROJECT_HTUI).await })
    };
    lock_waiters_reach(&db.pool, 1).await;
    let closing = {
        let racer = racer.clone();
        tokio::spawn(async move {
            racer
                .close_out_accepted(item, &accept, summary, &[])
                .await
                .map(|_| ())
        })
    };
    lock_waiters_reach(&db.pool, 2).await;
    holder.rollback().await.expect("release the project row");

    let deleted = deleting.await.expect("the delete task completes");
    let closed = closing.await.expect("the close-out task completes");
    assert!(deleted.is_ok(), "the delete takes the project: {deleted:?}");
    match closed {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!(
                (entity, id),
                ("item", item.to_string()),
                "the close-out finds its item gone"
            );
        }
        other => panic!("the close-out must answer NotFound for the item, got {other:?}"),
    }
    assert!(
        db.store.item(item).await.expect("read the item").is_none(),
        "the item went with its project"
    );

    racer.close().await;
    deleter.close().await;
    db.drop_db().await;
}

/// `item`'s close-out summary, by the fixture user.
fn race_summary(item: ItemId, title: String) -> htui_core::model::NewDocument {
    htui_core::model::NewDocument {
        id: htui_core::model::DocumentId::new(),
        item_id: item,
        kind: "summary".to_owned(),
        title,
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    }
}

/// MOD-150 M2 review M1: an unnamed `duplicate` close-out rests on the item's live
/// `duplicates` link, and an unnamed `superseded` one on a live `supersedes` to it; a step of a
/// finished run can still withdraw either (the unleased fence), and `withdraw_link` takes no item
/// lock. The close-out share-locks the link row it rests on, so the withdrawal waits for its
/// commit: the item is never closed on a link already tombstoned.
///
/// Rounds 0 and 1 (`duplicates`, then `supersedes`) fix the order: a third connection holds the
/// fixture user's row `FOR UPDATE`, so the close-out, past its link check, waits at the summary
/// insert (its foreign key takes `FOR KEY SHARE` on the user). The withdrawal is then started and
/// must come to wait on a lock rather than answer; once the holder lets go both land, the item
/// `closed` and the link tombstoned. The order is read from that wait, not from the
/// timestamps: the withdrawal's `SET deleted_at = clock_timestamp()` is evaluated before its
/// row-lock wait, so its `deleted_at` precedes a `closed_at` it committed after.
///
/// The other thirty rounds race an unnamed `duplicate` close-out against the withdrawal of the
/// item's only canonical, released by a barrier, the withdrawal up to 4.5 ms late (started at
/// once it nearly always lands before the close-out's link check): either the item
/// closed (the withdrawal landed after it) or the close-out was refused with
/// `close_out_needs_a_link` and the item is still open; the withdrawal always lands.
#[tokio::test(flavor = "multi_thread")]
async fn an_unnamed_close_out_holds_its_link_against_a_withdrawal() {
    use htui_core::model::link::{ProposeLink, WithdrawLink};
    use htui_core::model::{LinkKind, Resolution};
    use htui_core::store::StoreError;
    use htui_core::store::traits::close_out_needs_a_link;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..2 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }
    let mut outcomes = [0_u32; 2];

    for round in 0_u64..32 {
        let x = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} x")))
            .await
            .expect("mint the closing item")
            .id;
        let b = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} b")))
            .await
            .expect("mint the linked item")
            .id;
        // Round 1 is `b supersedes x`, proposed and withdrawn by a step of `b`'s run; every other
        // round is `x duplicates b`, by a step of `x`'s.
        let (kind, resolution, from, to) = if round == 1 {
            (LinkKind::Supersedes, Resolution::Superseded, b, x)
        } else {
            (LinkKind::Duplicates, Resolution::Duplicate, x, b)
        };
        let step = cancelled_run_step(&db, from).await;
        db.store
            .propose_link(
                StepFence::Unleased,
                ProposeLink {
                    from,
                    to,
                    kind,
                    step,
                },
            )
            .await
            .expect("the step proposes the link");
        let summary = race_summary(x, format!("round {round} summary"));
        let withdrawal = WithdrawLink {
            from,
            to,
            kind,
            step,
        };

        let (closed, withdrawn) = if round < 2 {
            let mut holder = db.pool.begin().await.expect("begin the user-row holder");
            sqlx::query("SELECT 1 FROM app_user WHERE id = $1 FOR UPDATE")
                .bind(ids::USER.as_uuid())
                .execute(&mut *holder)
                .await
                .expect("hold the fixture user's row");
            let close = {
                let pool = pools[0].clone();
                tokio::spawn(async move { pool.close_out(x, resolution, None, summary, &[]).await })
            };
            a_backend_waits_on_a_lock_in(&db.pool, "INSERT INTO document").await;
            let withdraw = {
                let pool = pools[1].clone();
                tokio::spawn(
                    async move { pool.withdraw_link(StepFence::Unleased, withdrawal).await },
                )
            };
            let mut waited = false;
            for _ in 0..200 {
                assert!(
                    !withdraw.is_finished(),
                    "round {round}: the withdrawal landed while the close-out stood on its link"
                );
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity \
                      WHERE datname = current_database() AND pid <> pg_backend_pid() \
                        AND wait_event_type = 'Lock' AND strpos(query, 'UPDATE item_link') > 0",
                )
                .fetch_one(&db.pool)
                .await
                .expect("read pg_stat_activity");
                if waiting > 0 {
                    waited = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            assert!(
                waited,
                "round {round}: the withdrawal never waited on a lock"
            );
            holder.commit().await.expect("release the user row");
            let closed = close.await.expect("the close-out task completes");
            assert!(
                closed.is_ok(),
                "round {round}: the close-out found its link live, got {closed:?}"
            );
            (
                closed,
                withdraw.await.expect("the withdrawal task completes"),
            )
        } else {
            let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let lag = std::time::Duration::from_micros(round % 10 * 500);
            let close = {
                let (pool, start) = (pools[0].clone(), std::sync::Arc::clone(&start));
                tokio::spawn(async move {
                    start.wait().await;
                    pool.close_out(x, resolution, None, summary, &[]).await
                })
            };
            let withdraw = {
                let (pool, start) = (pools[1].clone(), std::sync::Arc::clone(&start));
                tokio::spawn(async move {
                    start.wait().await;
                    // A spin, not `tokio::time::sleep`: the timer's millisecond grain overshoots.
                    let until = std::time::Instant::now() + lag;
                    while std::time::Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    pool.withdraw_link(StepFence::Unleased, withdrawal).await
                })
            };
            (
                close.await.expect("the close-out task completes"),
                withdraw.await.expect("the withdrawal task completes"),
            )
        };

        let tombstone = withdrawn
            .unwrap_or_else(|error| panic!("round {round}: the withdrawal lands, got {error:?}"));
        assert!(
            tombstone.deleted_at.is_some(),
            "round {round}: the withdrawal tombstones the link"
        );
        let status: String = sqlx::query_scalar("SELECT status::text FROM item WHERE id = $1")
            .bind(x.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the item's status");
        match closed {
            Ok(_) => {
                assert_eq!(status, "closed", "round {round}: the close-out closed it");
                outcomes[0] += 1;
            }
            Err(StoreError::Constraint(sentence)) => {
                assert_eq!(
                    sentence,
                    close_out_needs_a_link(x, resolution),
                    "round {round}: the withdrawal landed first"
                );
                assert_eq!(
                    status, "open",
                    "round {round}: a refused close-out writes nothing"
                );
                outcomes[1] += 1;
            }
            Err(error) => panic!("round {round}: closed or refused, got {error:?}"),
        }
    }
    eprintln!("closed {} rounds, refused {}", outcomes[0], outcomes[1]);

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}

/// MOD-150 M2 review L1: two close-outs naming each other, `x` as `duplicate` of `y` while `y`
/// closes as `superseded` by `x` (and the `duplicate`/`duplicate`, `superseded`/`superseded`
/// pairings, cycling with the round). Each holds its own item `FOR UPDATE` and its link insert's
/// foreign key wants `FOR KEY SHARE` on the other's; taken in that order the pair deadlocks
/// (`40P01`). `close_out` takes the two row locks in id order, so the later one waits and each
/// answers a commit or a store-level refusal. Thirty rounds on two fresh items, released by a
/// barrier, `y`'s close-out up to 0.9 ms late.
#[tokio::test(flavor = "multi_thread")]
async fn close_outs_naming_each_other_do_not_deadlock() {
    use htui_core::model::Resolution;
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mut pools = Vec::new();
    for _ in 0..2 {
        pools.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }

    for round in 0_u64..30 {
        let x = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} x")))
            .await
            .expect("mint x")
            .id;
        let y = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, &format!("round {round} y")))
            .await
            .expect("mint y")
            .id;
        let (of_x, of_y) = match round % 3 {
            0 => (Resolution::Duplicate, Resolution::Superseded),
            1 => (Resolution::Duplicate, Resolution::Duplicate),
            _ => (Resolution::Superseded, Resolution::Superseded),
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let lag = std::time::Duration::from_micros(round % 10 * 100);
        let racers: Vec<_> = [(x, of_x, y, std::time::Duration::ZERO), (y, of_y, x, lag)]
            .into_iter()
            .zip(&pools)
            .map(|((item, resolution, names, lag), pool)| {
                let (pool, start) = (pool.clone(), std::sync::Arc::clone(&start));
                let summary = race_summary(item, format!("round {round} summary"));
                tokio::spawn(async move {
                    start.wait().await;
                    // A spin, not `tokio::time::sleep`: the timer's millisecond grain overshoots.
                    let until = std::time::Instant::now() + lag;
                    while std::time::Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    pool.close_out(item, resolution, Some(names), summary, &[])
                        .await
                })
            })
            .collect();
        for racer in join_all(racers).await {
            match racer.expect("a close-out task completes") {
                Ok(_) | Err(StoreError::Constraint(_) | StoreError::NotFound { .. }) => {}
                Err(error) => panic!(
                    "round {round} ({of_x}/{of_y}): a commit or a store-level refusal, got \
                     {error:?}"
                ),
            }
        }
    }

    for pool in pools {
        pool.close().await;
    }
    db.drop_db().await;
}
