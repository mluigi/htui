//! The `numbering` topic of `pg_criteria`.

use super::*;

/// §11.2, first clause: two independent pools minting the same prefix produce consecutive numbers.
///
/// Two `PgStore::connect` calls against the same database are two independent pools (plan D13's
/// "a second connection in the race tests"), so the only thing serialising the hundred mints is
/// the row lock the `ON CONFLICT DO UPDATE` of §7.1 takes on the counter row.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_mints_produce_consecutive_numbers() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;

    let left = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let right = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    let mints = join_all((0..100).map(|n| {
        let store = if n % 2 == 0 { &left } else { &right };
        async move { store.mint_item(race_item(kind, &format!("race {n}"))).await }
    }))
    .await;

    let mut numbers: Vec<i32> = mints
        .into_iter()
        .map(|minted| minted.expect("every mint lands").key_number)
        .collect();
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        (1..=100).collect::<Vec<i32>>(),
        "a hundred concurrent mints are exactly 1..=100: no duplicate, no gap (§11.2)"
    );
    assert_eq!(
        counter(&db.pool, ids::PROJECT_HTUI, RACE_PREFIX).await,
        Some(100),
        "the counter ends at the highest number minted"
    );

    db.drop_db().await;
}

/// §11.2's first clause for `requirement_key_counter` (MOD-38 plan D8, blueprint F9): two
/// independent pools minting in one area produce consecutive numbers.
///
/// The fixture has minted `R-ENT-1` and `R-ENT-2`, so the counter row exists and every mint here
/// takes the `DO UPDATE` branch of `mint_requirement`'s CTE; its row lock is the only thing
/// serialising them, exactly as it is for [`concurrent_mints_produce_consecutive_numbers`].
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requirement_mints_produce_consecutive_numbers() {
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

    let mints = join_all((0..100).map(|n| {
        let store = if n % 2 == 0 { &left } else { &right };
        let new = NewRequirement {
            id: RequirementId::new(),
            body: format!("race {n}"),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            refines_id: None,
        };
        async move { store.mint_requirement(ids::AREA_ENT, new).await }
    }))
    .await;

    let mut numbers: Vec<i32> = mints
        .into_iter()
        .map(|minted| {
            minted
                .expect("every mint lands")
                .number
                .expect("a top-level mint has a number")
        })
        .collect();
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        (3..103).collect::<Vec<i32>>(),
        "a hundred concurrent mints after the fixture's two are exactly 3..=102: no duplicate, \
         no gap"
    );
    // Runtime-checked, as `rows_of` is: a test's `query!` would need its own `.sqlx` entry.
    let last = sqlx::query_scalar::<_, i32>(
        "SELECT last_value FROM requirement_key_counter WHERE area_id = $1",
    )
    .bind(ids::AREA_ENT.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read requirement_key_counter");
    assert_eq!(last, 102, "the counter ends at the highest number minted");

    db.drop_db().await;
}

/// MOD-149 plan D5: eight mints from two pools nesting under one parent at once take `.1` to
/// `.8`. The first inserts the `requirement_child_counter` row and the rest take its `DO UPDATE`
/// branch, so none sees `23505` on the counter's primary key or on `uq_requirement_child`.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_children_take_distinct_numbers() {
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

    let mints = join_all((0..8).map(|n| {
        let store = if n % 2 == 0 { &left } else { &right };
        let new = NewRequirement {
            id: RequirementId::new(),
            body: format!("child {n}"),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            refines_id: Some(ids::REQ_ENT_1),
        };
        async move { store.mint_requirement(ids::AREA_ENT, new).await }
    }))
    .await;

    let rows: Vec<_> = mints
        .into_iter()
        .map(|minted| minted.expect("every nested mint lands, none on 23505"))
        .collect();
    assert!(
        rows.iter().all(|row| row.number.is_none()),
        "a nested child takes no top-level number"
    );
    let mut numbers: Vec<i32> = rows
        .iter()
        .map(|row| row.child_number.expect("a nested mint has a child number"))
        .collect();
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        (1..=8).collect::<Vec<i32>>(),
        "eight concurrent children of R-ENT-1 are exactly .1 to .8: no duplicate, no gap"
    );
    let mut keys: Vec<String> = rows.into_iter().map(|row| row.key).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(
        keys,
        {
            let mut expected: Vec<String> = (1..=8).map(|n| format!("R-ENT-1.{n}")).collect();
            expected.sort_unstable();
            expected
        },
        "eight distinct keys, R-ENT-1.1 to R-ENT-1.8"
    );

    db.drop_db().await;
}

/// A top-level requirement request by the fixture user on the fixture box.
fn race_requirement(body: String, refines_id: Option<RequirementId>) -> NewRequirement {
    NewRequirement {
        id: RequirementId::new(),
        body,
        rationale: String::new(),
        priority: Priority::Must,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        refines_id,
    }
}

/// MOD-118 M3 D3: a batch splitting an existing `W-` requirement races a withdraw of that
/// requirement, twenty times. Each element reads its parent `FOR SHARE`, so either the batch
/// lands first and the withdraw waits for it, or the withdraw lands first and the batch is
/// refused whole: all three parts or none, never a part refining a withdrawn requirement.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_and_a_withdraw_of_its_parent_never_half_land() {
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

    let mut landed = 0;
    for round in 0..20 {
        let head = left
            .mint_requirement(
                ids::AREA_PLT,
                race_requirement(format!("head {round}"), None),
            )
            .await
            .expect("the head lands");
        let batch = vec![
            (
                ids::AREA_ENT,
                race_requirement(format!("htui {round}"), Some(head.id)),
            ),
            (
                ids::AREA_DRV,
                race_requirement(format!("agy {round}"), Some(head.id)),
            ),
            (
                ids::AREA_PLT,
                race_requirement(format!("nested {round}"), Some(head.id)),
            ),
        ];
        let asked: Vec<RequirementId> = batch.iter().map(|(_, new)| new.id).collect();

        let (minted, withdrawn) = futures::future::join(
            left.mint_requirements(batch),
            right.withdraw_requirement(head.id, 1, ids::HTUI_ANA_2, ids::USER, Some(ids::BOX)),
        )
        .await;
        withdrawn.expect("the withdraw lands either way");

        let mut found = Vec::new();
        for id in &asked {
            found.push(right.requirement(*id).await.expect("a read").is_some());
        }
        match minted {
            Ok(rows) => {
                landed += 1;
                assert_eq!(
                    rows.iter().map(|row| row.id).collect::<Vec<_>>(),
                    asked,
                    "round {round}: the batch answers its rows in order"
                );
                assert_eq!(found, [true; 3], "round {round}: all three parts landed");
            }
            Err(htui_core::store::StoreError::Constraint(message)) => {
                assert_eq!(
                    message,
                    requirement_withdrawn(&head.key),
                    "round {round}: the batch is refused on the withdrawn parent"
                );
                assert_eq!(found, [false; 3], "round {round}: and none of it landed");
            }
            Err(other) => panic!("round {round}: the batch lands or is refused, got {other:?}"),
        }
        assert_eq!(
            right
                .requirement_refinements(head.id)
                .await
                .expect("a read")
                .len(),
            if found[0] { 3 } else { 0 },
            "round {round}: the parent lists all three parts or none"
        );
    }
    // The split is printed, not asserted: scheduling may make the race one-sided (every batch
    // before the withdraw, or every one after), and a flaky test is worse than none. The refused
    // path is pinned deterministically by the conformance case
    // `requirement_batch_is_all_or_nothing`.
    println!("{landed} of 20 batches landed before the withdraw");

    db.drop_db().await;
}

/// MOD-118 M3 D1, D3: twenty two-element batches from two pools into one area take exactly
/// consecutive numbers, each batch a consecutive pair (the counter row stays locked until its
/// transaction commits), and the counter ends at the last.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_batches_take_consecutive_numbers() {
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

    let batches = join_all((0..20).map(|n| {
        let store = if n % 2 == 0 { &left } else { &right };
        let batch = vec![
            (
                ids::AREA_ENT,
                race_requirement(format!("batch {n} first"), None),
            ),
            (
                ids::AREA_ENT,
                race_requirement(format!("batch {n} second"), None),
            ),
        ];
        async move { store.mint_requirements(batch).await }
    }))
    .await;

    let mut numbers = Vec::new();
    for batch in batches {
        let rows = batch.expect("every batch lands");
        let pair: Vec<i32> = rows
            .iter()
            .map(|row| row.number.expect("a top-level mint has a number"))
            .collect();
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "a batch's two mints are consecutive: {pair:?}"
        );
        numbers.extend(pair);
    }
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        (3..43).collect::<Vec<i32>>(),
        "forty batched mints after the fixture's two are exactly 3..=42: no duplicate, no gap"
    );
    // Runtime-checked, as `rows_of` is: a test's `query!` would need its own `.sqlx` entry.
    let last = sqlx::query_scalar::<_, i32>(
        "SELECT last_value FROM requirement_key_counter WHERE area_id = $1",
    )
    .bind(ids::AREA_ENT.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read requirement_key_counter");
    assert_eq!(last, 42, "the counter ends at the highest number minted");

    db.drop_db().await;
}

/// §11.2, second clause: a mint inside a rolled-back transaction leaves no gap.
///
/// The §7.1 statement is one CTE, so the counter upsert and the `item` insert share the enclosing
/// transaction: rolling it back takes the counter back with it and the next mint reuses the
/// number. The statement text below is `write.rs`'s, spelled out here so the test pins the
/// property of the SQL rather than of the Rust wrapper.
#[tokio::test(flavor = "multi_thread")]
async fn a_rolled_back_mint_leaves_no_gap() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;
    let rolled_back = ItemId::new();

    let mut tx = db.pool.begin().await.expect("begin");
    let number = sqlx::query_scalar!(
        r#"
        WITH c AS (
            INSERT INTO item_key_counter (project_id, prefix, last_value)
            SELECT $2, k.prefix, 1 FROM item_kind k WHERE k.id = $3 AND k.project_id = $2
            ON CONFLICT (project_id, prefix)
            DO UPDATE SET last_value = item_key_counter.last_value + 1
            RETURNING prefix, last_value
        ), i AS (
            INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, body,
                              priority, required_tags, touched_paths, step_graph_id, created_by)
            SELECT $1, $2, $3, c.prefix, c.last_value, 'rolled back', '', 0,
                   '{}'::text[], '{}'::text[], NULL::uuid, $4 FROM c
            RETURNING id, version, title, body, required_tags, key_number
        ), r AS (
            INSERT INTO item_revision (item_id, version, title, body, required_tags,
                                       author_id, box_id, reason)
            SELECT id, version, title, body, required_tags, $4, $5, 'created' FROM i
            RETURNING item_id
        )
        SELECT i.key_number AS "key_number!" FROM i, r
        "#,
        rolled_back.as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        kind.as_uuid(),
        ids::USER.as_uuid(),
        ids::BOX.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .expect("the in-transaction mint lands");
    assert_eq!(number, 1, "the first mint of a fresh prefix is number 1");
    tx.rollback().await.expect("rollback");

    assert_eq!(
        counter(&db.pool, ids::PROJECT_HTUI, RACE_PREFIX).await,
        None,
        "the rollback took the counter row with it"
    );
    assert!(
        db.store
            .item(rolled_back)
            .await
            .expect("read must not fail")
            .is_none(),
        "the rollback left no item row behind"
    );

    let landed = db
        .store
        .mint_item(race_item(kind, "after the rollback"))
        .await
        .expect("the next mint must land");
    assert_eq!(
        landed.key_number, 1,
        "the next mint reuses the rolled-back number: no gap (§11.2)"
    );
    assert_eq!(landed.key, "RACE-1", "and the key is assembled from it");

    db.drop_db().await;
}

/// §11.2, third clause: the importer variant leaves `last_value >= max(key_number)`.
///
/// The importer statement itself is MOD-8's; what this pins is the counter rule it relies on, so
/// the ordinary mint that follows an import cannot collide with an imported number.
#[tokio::test(flavor = "multi_thread")]
async fn the_importer_variant_keeps_the_counter_above_max() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;

    let imported = sqlx::query_scalar!(
        r#"
        WITH c AS (
            INSERT INTO item_key_counter (project_id, prefix, last_value)
            SELECT $2, k.prefix, $4 FROM item_kind k WHERE k.id = $3 AND k.project_id = $2
            ON CONFLICT (project_id, prefix)
            DO UPDATE SET last_value = GREATEST(item_key_counter.last_value, $4)
            RETURNING prefix, last_value
        ), i AS (
            INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, body,
                              priority, required_tags, touched_paths, step_graph_id, created_by)
            SELECT $1, $2, $3, c.prefix, $4, 'imported', '', 0,
                   '{}'::text[], '{}'::text[], NULL::uuid, $5 FROM c
            RETURNING key_number
        )
        SELECT i.key_number AS "key_number!" FROM i
        "#,
        ItemId::new().as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        kind.as_uuid(),
        500_i32,
        ids::USER.as_uuid(),
    )
    .fetch_one(&db.pool)
    .await
    .expect("the importer mint lands");
    assert_eq!(imported, 500, "the importer supplies the number");
    assert_eq!(
        counter(&db.pool, ids::PROJECT_HTUI, RACE_PREFIX).await,
        Some(500),
        "GREATEST keeps the counter at or above the imported number (§11.2)"
    );

    let next = db
        .store
        .mint_item(race_item(kind, "after the import"))
        .await
        .expect("the next ordinary mint must land");
    assert_eq!(
        next.key_number, 501,
        "the next ordinary mint continues above the imported number"
    );

    db.drop_db().await;
}

/// §11.3: two compare-and-set edits from one version yield exactly one `Updated` and one
/// `Diverged`, and the loser is handed the head and the ancestor it edited from (§4.2).
#[tokio::test(flavor = "multi_thread")]
async fn two_edits_from_one_version_diverge_exactly_once() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let before = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read must not fail")
        .expect("the fixture item exists");
    let start = before.version;

    let left = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let right = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    let patch = |title: &str| ItemPatch {
        title: Some(title.to_owned()),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    };
    let (one, two) = tokio::join!(
        left.update_item(before.id, start, patch("Left")),
        right.update_item(before.id, start, patch("Right")),
    );

    let outcomes = [
        one.expect("the first edit must not fail"),
        two.expect("the second edit must not fail"),
    ];
    let updated: Vec<_> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            UpdateOutcome::Updated(head) => Some(head),
            UpdateOutcome::Diverged { .. } => None,
        })
        .collect();
    let diverged: Vec<_> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            UpdateOutcome::Diverged { head, ancestor } => Some((head, ancestor)),
            UpdateOutcome::Updated(_) => None,
        })
        .collect();

    assert_eq!(updated.len(), 1, "exactly one edit lands (§11.3)");
    assert_eq!(diverged.len(), 1, "exactly one edit diverges (§11.3)");
    assert_eq!(
        updated[0].version,
        start + 1,
        "the winner bumped the version once"
    );

    let (head, ancestor) = diverged[0];
    assert_eq!(
        head.version,
        start + 1,
        "the loser is shown the committed head (§11.3)"
    );
    assert_eq!(
        head.title, updated[0].title,
        "the head the loser sees is the winner's row"
    );
    assert_eq!(
        ancestor.version, start,
        "the ancestor is the revision the loser edited from (§11.3)"
    );
    assert_eq!(
        ancestor.item_id, before.id,
        "the ancestor belongs to the edited item"
    );
    assert_eq!(
        ancestor.title, before.title,
        "the ancestor carries the pre-race title"
    );

    db.drop_db().await;
}

/// A diverged edit writes nothing: after the race the item has one revision per landed version.
#[tokio::test(flavor = "multi_thread")]
async fn a_diverged_edit_writes_no_revision() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let before = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read must not fail")
        .expect("the fixture item exists");
    let start = before.version;
    assert_eq!(
        revision_count(&db.pool, before.id).await,
        i64::from(start),
        "the fixture wrote one revision per version"
    );

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let patch = |title: &str| ItemPatch {
        title: Some(title.to_owned()),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    };
    let (one, two) = tokio::join!(
        db.store.update_item(before.id, start, patch("Left")),
        other.update_item(before.id, start, patch("Right")),
    );
    one.expect("the first edit must not fail");
    two.expect("the second edit must not fail");

    assert_eq!(
        revision_count(&db.pool, before.id).await,
        i64::from(start) + 1,
        "the winner wrote one revision and the loser wrote none"
    );

    db.drop_db().await;
}

/// The status compare-and-set never touches `version` and, since MOD-144, never touches
/// `closed_at` either (only `close_out` stamps it).
///
/// MOD-144's table is `open ↔ blocked` only: `open -> closed` is [`StoreError::Constraint`] with
/// no write. The item goes `open -> blocked -> open`; a stale `blocked -> open` from a row at
/// `open` is a *stale* `from` on a *legal* pair, the `Ok(false)` this case tells apart from the
/// `Constraint`; and an unknown id is `NotFound` even on an illegal pair (plan D14).
#[tokio::test(flavor = "multi_thread")]
async fn status_cas_never_bumps_version() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let before = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read must not fail")
        .expect("the fixture item exists");
    assert_eq!(before.status, Status::Open, "fixture precondition");
    assert_eq!(before.closed_at, None, "fixture precondition");

    let illegal = db
        .store
        .transition(before.id, Status::Open, Status::Closed)
        .await;
    assert!(
        matches!(illegal, Err(htui_core::store::StoreError::Constraint(_))),
        "open -> closed is close-out's and is refused before the UPDATE, got {illegal:?}"
    );
    let untouched = db
        .store
        .item(before.id)
        .await
        .expect("read must not fail")
        .expect("the item still exists");
    assert_eq!(untouched, before, "a refused move writes nothing");

    assert!(
        db.store
            .transition(before.id, Status::Open, Status::Blocked)
            .await
            .expect("transition must not fail"),
        "open -> blocked matches"
    );
    let blocked = db
        .store
        .item(before.id)
        .await
        .expect("read must not fail")
        .expect("the item still exists");
    assert_eq!(blocked.status, Status::Blocked, "the status moved");
    assert_eq!(blocked.version, before.version, "version untouched");
    assert_eq!(blocked.closed_at, None, "transition never stamps closed_at");

    assert!(
        db.store
            .transition(before.id, Status::Blocked, Status::Open)
            .await
            .expect("transition must not fail"),
        "blocked -> open matches"
    );
    let reopened = db
        .store
        .item(before.id)
        .await
        .expect("read must not fail")
        .expect("the item still exists");
    assert_eq!(reopened.status, Status::Open);
    assert_eq!(
        reopened.closed_at, None,
        "transition never stamps closed_at"
    );
    assert_eq!(
        reopened.version, before.version,
        "neither move bumped the version"
    );
    assert_eq!(
        revision_count(&db.pool, before.id).await,
        i64::from(before.version),
        "no transition wrote a revision"
    );

    assert!(
        !db.store
            .transition(before.id, Status::Blocked, Status::Open)
            .await
            .expect("transition must not fail"),
        "a stale `from` is refused rather than applied"
    );
    // Plan D14's precedence: the id names nothing, so the answer is `NotFound` **even though**
    // `open -> closed` is also illegal.
    let missing = db
        .store
        .transition(ItemId::new(), Status::Open, Status::Closed)
        .await;
    assert!(
        matches!(missing, Err(htui_core::store::StoreError::NotFound { .. })),
        "an unknown item is NotFound, not `false` and not Constraint, got {missing:?}"
    );

    db.drop_db().await;
}
