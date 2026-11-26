//! ANA-9 §11 criteria 2, 3 and the Postgres half of 4, against a real server (blueprint E.3).
//!
//! Criterion 2 (§11.2) is the key counter under concurrency: two independent pools minting the
//! same `(project, prefix)` produce consecutive numbers, a rolled-back mint leaves no gap, and the
//! importer variant keeps `last_value` at or above the highest explicit number.
//! Criterion 3 (§11.3) is the compare-and-set race: two edits from one version, exactly one
//! `Updated` and one `Diverged`.
//! Criterion 4 (§11.4), Postgres half: 5 000 `session_event` rows replay in `seq` order with
//! identical payloads.
//!
//! Every case creates and drops its own database; with `HTUI_TEST_DATABASE_URL` unset each one
//! prints `common::SKIP` and passes (plan D13).
#![cfg(feature = "demo")]

use htui_store::testkit as common;

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use futures::future::join_all;
use htui_core::fixtures::ids;
use htui_core::model::{
    Agent, AgentBox, AgentId, AnswerOutcome, AnswerRefusal, Billing, BoxId, CancelRequest,
    ChatRunSpec, Claim, CommandRunId, CommandRunStatus, EventKind, EventRole,
    FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_ENDED, FollowUpRefusal, FollowUpRequest,
    FollowUpSettle, FollowUpText, GraphSnapshot, Isolation, ItemFilter, ItemId, ItemKindId,
    ItemKindPatch, ItemPatch, ItemState, MemoryBody, MemoryEntryId, MemoryKind, MemoryPatch,
    MemoryState, MemorySubject, MemorySupersede, MemoryUpdate, NewCommandRun, NewFollowUp, NewItem,
    NewMemoryEntry, NewProject, NewRepo, NewRequirement, NewRun, NewWorkspace, OpenPermission,
    PermissionId, PermissionStatus, Priority, ProjectId, QueuedFollowUp, RelayOption,
    RelayOptionKind, RelaySessionId, RepoId, RequirementId, ResolveScope, RunCommandId,
    RunCommandStatus, RunId, RunMode, RunStatus, RunStepCommit, RunStepTree, SessionEvent,
    SettleOutcome, SnapshotGraph, SnapshotSettings, Status, StepId, StepOutcome, StepRole,
    StopMode, TIMESTAMPTZ_DIGITS, Transport, UserId, WorkspaceBoxPath, WorkspaceId, WorkspacePatch,
};
use htui_core::model::{NewChildBox, NewTarget, TargetId, TargetKind};
use htui_core::prompt::settings::SettingKey;
use htui_core::prompt::{DEFAULT_TEMPLATES, body_of};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::conformance::assert_leased_for;
use htui_core::store::traits::{box_not_a_child_of, target_has_runs, target_retired};
use htui_core::store::{
    CasOutcome, DeleteReach, DeleteTarget, ReadStore as _, SettingRung, StepFence, UpdateOutcome,
    WriteStore as _, already_exists, memory_entry_closed, memory_subject_taken,
    requirement_withdrawn, workspace_gone, workspace_has_stopped_run,
};
use htui_store::PgStore;
use sqlx::Row as _;
use sqlx::postgres::PgPool;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};

/// The prefix the concurrency cases mint under: its own `item_kind`, so the counter starts empty
/// and the expected numbers are `1..=n` rather than "whatever the fixture left".
const RACE_PREFIX: &str = "RACE";

/// Inserts an `item_kind` with [`RACE_PREFIX`] into the fixture's `htui` project.
///
/// A fresh kind means a fresh `(project, prefix)` counter: no `item_key_counter` row exists for it
/// until the first mint, which is the branch of the §7.1 `ON CONFLICT` the fixture's kinds never
/// take.
async fn race_kind(pool: &PgPool) -> ItemKindId {
    let id = ItemKindId::new();
    sqlx::query!(
        "INSERT INTO item_kind (id, project_id, prefix, name, description, default_graph_id, \
         position) VALUES ($1, $2, $3, 'race', '', $4, 99)",
        id.as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        RACE_PREFIX,
        ids::GRAPH_HTUI_FEAT.as_uuid(),
    )
    .execute(pool)
    .await
    .expect("insert the race item_kind");
    id
}

/// A mint request for [`race_kind`]'s kind, authored by the fixture user.
fn race_item(kind_id: ItemKindId, title: &str) -> NewItem {
    NewItem {
        id: ItemId::new(),
        project_id: ids::PROJECT_HTUI,
        kind_id,
        title: title.to_owned(),
        body: String::new(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// `item_key_counter.last_value` for `(project, prefix)`, or `None` when no row exists yet.
async fn counter(pool: &PgPool, project: ProjectId, prefix: &str) -> Option<i32> {
    sqlx::query_scalar!(
        "SELECT last_value FROM item_key_counter WHERE project_id = $1 AND prefix = $2",
        project.as_uuid(),
        prefix,
    )
    .fetch_optional(pool)
    .await
    .expect("read item_key_counter")
}

/// A fresh project authored by the fixture user, the one `app_user` the demo database keeps.
///
/// `demo_db` deletes the seeded user (`testkit.rs:170-193`), so `ids::USER` is the only value
/// `project.created_by` can take here without a `23503`.
fn fresh_project(slug: &str) -> NewProject {
    NewProject {
        id: ProjectId::new(),
        slug: slug.to_owned(),
        name: slug.to_uppercase(),
        description: String::new(),
        created_by: ids::USER,
    }
}

/// How many rows of `table` carry `project_id = project`.
///
/// Runtime-checked rather than `query!`, like the other reads this file adds: a new `query!`
/// string would need a `cargo sqlx prepare` pass, and `.sqlx/` belongs to the crate, not to a
/// test. `table` is one of four literals from the bodies below and never comes from input.
async fn rows_of(pool: &PgPool, table: &str, project: ProjectId) -> i64 {
    let sql = format!("SELECT count(*) FROM \"{table}\" WHERE project_id = $1");
    sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql))
        .bind(project.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("count {table}: {error}"))
}

/// How many `item_revision` rows one item has.
async fn revision_count(pool: &PgPool, item: ItemId) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM item_revision WHERE item_id = $1"#,
        item.as_uuid(),
    )
    .fetch_one(pool)
    .await
    .expect("count item_revision")
}

/// `run_step.prompt_digest` and `run_step.usage`, the two columns §6.1 does not return.
///
/// Runtime-checked rather than `query!`, like the other reads this file adds: a new `query!` string
/// would need a `cargo sqlx prepare` pass, and `.sqlx/` belongs to the crate, not to a test.
async fn step_usage(pool: &PgPool, step: StepId) -> (Option<String>, Option<serde_json::Value>) {
    let row = sqlx::query("SELECT prompt_digest, usage FROM run_step WHERE id = $1")
        .bind(step.as_uuid())
        .fetch_one(pool)
        .await
        .expect("read run_step");
    (row.get("prompt_digest"), row.get("usage"))
}

/// One registry row by id, out of the inherent `agents()` read (MOD-2 plan D3).
async fn agent_row(store: &PgStore, id: AgentId) -> Agent {
    store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|row| row.agent.id == id)
        .expect("the agent is in the registry")
        .agent
}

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

/// ANA-2 §4.7's critical section, and the one thing about it no `MemStore` case can show: two
/// concurrent `claim_run`s against a box with a single free slot, and exactly one `true`.
///
/// The rules of admission are decided by `conformance.rs::claim_run_admits_one_and_refuses_the_second`
/// and `mem.rs::claim_run_refuses_an_overlapping_scope_and_a_full_box`. What is decided *here* is
/// that the decision is **serialised**: the slot count is a read followed by a write, and under
/// `READ COMMITTED` without the `SELECT ... FOR UPDATE` on the `box` row (§4.7,
/// `docs/ANA-2.md:1094`) both claimers count zero `running` runs — neither has committed one yet —
/// and both take the last slot. The lock is what makes the second claimer block until the first
/// commits and then count the run the first started.
///
/// Two independent pools, as §11.3's race cases use: one pool would only serialise the claims if
/// it happened to be size 1, which is not a property this case may lean on.
#[tokio::test(flavor = "multi_thread")]
async fn admission_is_serialised_by_the_box_row_lock() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    // One slot, so "both won" and "one won" are answers that differ. The fixture box seeds two.
    sqlx::query!(
        r#"UPDATE box SET settings = '{"max_concurrent_items": 1}'::jsonb WHERE id = $1"#,
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("narrow the box to one slot");

    // Empty `repo_scope` on both, so the only thing that can refuse the second claim is the slot
    // count: a scope overlap would make the case pass for the wrong reason (hazard H-10).
    let mut queued = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        queued.push(
            db.store
                .create_run(race_run(item))
                .await
                .expect("queue a graph run")
                .id,
        );
    }
    let [first, second] = queued[..] else {
        panic!("two runs were queued")
    };

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let at = Utc::now();
    let ttl = TimeDelta::minutes(5);
    let (one, two) = tokio::join!(
        db.store
            .claim_run(first, ids::BOX, uuid::Uuid::now_v7(), at, ttl),
        other.claim_run(second, ids::BOX, uuid::Uuid::now_v7(), at, ttl),
    );
    let one = one.expect("the first claim must not fail");
    let two = two.expect("the second claim must not fail");

    assert_eq!(
        usize::from(one.is_admitted()) + usize::from(two.is_admitted()),
        1,
        "exactly one claim may take the last slot, got ({one}, {two})"
    );
    let refusal = if one.is_admitted() { &two } else { &one };
    assert_eq!(
        refusal,
        &Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the loser counted the winner's run against the one slot"
    );
    assert_eq!(
        count_running_on_box(&db.pool, ids::BOX).await,
        1,
        "the box that was allowed one concurrent run holds one"
    );

    let loser = if one.is_admitted() { second } else { first };
    let refused = db
        .store
        .run(loser)
        .await
        .expect("read must not fail")
        .expect("the refused run still exists");
    assert_eq!(
        refused.status,
        RunStatus::Queued,
        "the refused claim left its run queued"
    );
    assert_eq!(
        (
            refused.executing_box_id,
            refused.started_at,
            refused.lease_expires_at
        ),
        (None, None, None),
        "and wrote neither the box, the start nor the lease"
    );

    db.drop_db().await;
}

/// MOD-144 R1 (M1): `block_if_idle` takes the item lock before it reads the live runs, so it
/// cannot block an item whose run another box is creating. Session A plays `create_run`'s
/// transaction (the item's `FOR UPDATE`, then the `run` insert) and holds it open; session B's
/// `block_if_idle`, on its own pool, must wait on that lock, and once A commits it must read A's
/// run and answer `false` with nothing written. A single
/// `UPDATE item ... WHERE status = 'open' AND NOT EXISTS (live run)` fails this: Postgres
/// re-checks only the row after the wait, not the subquery, and blocks the item.
#[tokio::test(flavor = "multi_thread")]
async fn block_if_idle_waits_for_a_create_run_and_then_blocks_nothing() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;

    let mut a = db.pool.begin().await.expect("session A");
    sqlx::query("SELECT status FROM item WHERE id = $1 FOR UPDATE")
        .bind(item.as_uuid())
        .execute(&mut *a)
        .await
        .expect("A locks the item, as create_run does first");
    let run = RunId::new();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         graph_snapshot, started_by, queued_at, repo_scope) \
         SELECT $1, project_id, $2, 'graph', 'manual', 'queued', target_box_id, graph_snapshot, \
                started_by, clock_timestamp(), '{}'::uuid[] \
           FROM run WHERE id = $3",
    )
    .bind(run.as_uuid())
    .bind(item.as_uuid())
    .bind(ids::RUN_1.as_uuid())
    .execute(&mut *a)
    .await
    .expect("A inserts its queued graph run");

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let note = htui_core::model::NewNote {
        id: htui_core::model::NoteId::new(),
        item_id: item,
        body: "no_candidate_agent: phase `implement`".to_owned(),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        via_step_id: None,
        created_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let note_id = note.id;
    let b = tokio::spawn(async move { other.block_if_idle(note).await });

    // B is parked on A's row lock, not merely slow: wait until Postgres says so.
    lock_waiters(&db.pool, 1).await;
    assert!(!b.is_finished(), "and must not answer while A holds it");

    a.commit().await.expect("A commits its run");
    let blocked = b
        .await
        .expect("B's task")
        .expect("block_if_idle must not fail");
    assert!(
        !blocked,
        "after the wait B reads A's live run and blocks nothing"
    );
    let row = db
        .store
        .item(item)
        .await
        .expect("read the item")
        .expect("the item exists");
    assert_eq!(
        row.status,
        Status::Open,
        "the item stays open under its queued run"
    );
    assert!(
        db.store
            .notes(item)
            .await
            .expect("read the notes")
            .iter()
            .all(|n| n.id != note_id),
        "and no note is written over a live run (D98)"
    );

    db.drop_db().await;
}

/// ANA-2 §4.9's sweep, raced: two processes sweeping one box at once adopt every expired run
/// exactly once between them.
///
/// `adopt_runs` locks its candidates in `(queued_at, id)` order with `FOR UPDATE SKIP LOCKED`
/// (blueprint A-5), so neither sweep waits on the other's row locks, and a row the other already
/// took is re-checked against its new, live lease rather than adopted a second time. Two pools, as
/// in [`admission_is_serialised_by_the_box_row_lock`].
#[tokio::test(flavor = "multi_thread")]
async fn two_sweeps_adopt_each_expired_run_once() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let crashed = uuid::Uuid::now_v7();
    let mut expired = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("queue a graph run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, crashed, at, TimeDelta::zero())
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "both runs fit the fixture box's two slots, under a lease that lapses at once"
        );
        expired.push(run);
    }

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (a, b) = tokio::join!(
        db.store
            .adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::minutes(5)),
        other.adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::minutes(5)),
    );
    let a: Vec<RunId> = a
        .expect("the first sweep must not fail")
        .iter()
        .map(|row| row.id)
        .collect();
    let b: Vec<RunId> = b
        .expect("the second sweep must not fail")
        .iter()
        .map(|row| row.id)
        .collect();

    assert_eq!(
        a.len() + b.len(),
        2,
        "two expired runs are adopted twice in all, got {a:?} and {b:?}"
    );
    assert!(
        a.iter().all(|run| !b.contains(run)),
        "no run is adopted by both sweeps, got {a:?} and {b:?}"
    );
    let mut union: Vec<RunId> = a.into_iter().chain(b).collect();
    union.sort_unstable();
    expired.sort_unstable();
    assert_eq!(
        union, expired,
        "and between them every expired run is adopted"
    );

    db.drop_db().await;
}

/// Plan D87's take, raced (blueprint F-F): two processes answering one parked run whose lease was
/// released both try to take it, and exactly one does.
///
/// `take_lease` is one compare-and-set `UPDATE`. The loser blocks on the winner's row lock, and
/// READ COMMITTED re-checks its `WHERE` against the committed row, which by then carries the
/// winner's live lease.
#[tokio::test(flavor = "multi_thread")]
async fn two_takes_of_one_released_lease_admit_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let first_owner = uuid::Uuid::now_v7();
    let run = db
        .store
        .create_run(race_run(ids::HTUI_ANA_2))
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, first_owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "the run is admitted"
    );
    assert!(
        db.store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect("the park must not fail"),
        "the run parks at a gate"
    );
    assert!(
        db.store
            .release_lease(run, first_owner)
            .await
            .expect("the release must not fail"),
        "the walk that parked it releases its lease (owner cleared, lease_expires_at = now: plan D139)"
    );

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (one_ttl, two_ttl) = (TimeDelta::minutes(10), TimeDelta::minutes(20));
    let (one, two) = tokio::join!(
        db.store
            .take_lease(run, ids::BOX, uuid::Uuid::now_v7(), one_ttl),
        other.take_lease(run, ids::BOX, uuid::Uuid::now_v7(), two_ttl),
    );
    let one = one.expect("the first take must not fail");
    let two = two.expect("the second take must not fail");

    assert_eq!(
        usize::from(one) + usize::from(two),
        1,
        "exactly one take may win a released lease, got ({one}, {two})"
    );
    // The two TTLs are ten minutes apart, so the helper's one-second window tells them apart.
    let winner = if one { one_ttl } else { two_ttl };
    assert_leased_for(
        "two_takes_of_one_released_lease_admit_one",
        &db.store
            .run(run)
            .await
            .expect("read must not fail")
            .expect("the run exists"),
        winner,
        "the stored expiry is the winner's",
    );

    db.drop_db().await;
}

/// MOD-40 plan D10 (C2): every lease a lease method writes, and every expiry one compares, is
/// the database's `clock_timestamp()`. The caller's clock is a day slow and enters nothing but
/// `started_at` (blueprint B25). Each expiry lies between two `clock_timestamp()` reads taken
/// around its write, plus the TTL.
#[tokio::test(flavor = "multi_thread")]
async fn lease_times_are_the_databases() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let slow = (Utc::now() - TimeDelta::days(1)).trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let (pool, store) = (&db.pool, &db.store);
    let db_now = || async move {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(pool)
            .await
            .expect("read the database's clock")
    };
    let row = || async move {
        store
            .run(ids::RUN_2)
            .await
            .expect("read must not fail")
            .expect("the run exists")
    };
    let bracketed = |lease: Option<DateTime<Utc>>,
                     from: DateTime<Utc>,
                     to: DateTime<Utc>,
                     ttl: TimeDelta,
                     what: &str| {
        let lease = lease.unwrap_or_else(|| panic!("{what}: no lease"));
        assert!(
            from + ttl <= lease && lease <= to + ttl,
            "{what}: {lease} is not the database's clock plus {ttl} (read {from} .. {to})"
        );
    };

    let from = db_now().await;
    assert_eq!(
        store
            .claim_run(ids::RUN_2, ids::BOX, a, slow, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "A claims the queued fixture run"
    );
    let to = db_now().await;
    let claimed = row().await;
    assert_eq!(
        claimed.started_at,
        Some(slow),
        "started_at is the caller's clock (B25)"
    );
    bracketed(
        claimed.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(5),
        "the claim",
    );

    let from = db_now().await;
    assert!(
        store
            .refresh_lease(ids::RUN_2, a, TimeDelta::minutes(10))
            .await
            .expect("the refresh must not fail"),
        "A refreshes its own lease"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(10),
        "the refresh",
    );

    let from = db_now().await;
    assert!(
        store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(15))
            .await
            .expect("the take must not fail"),
        "A renews its own lease"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(15),
        "the renewal",
    );

    let from = db_now().await;
    assert!(
        store
            .release_lease(ids::RUN_2, a)
            .await
            .expect("the release must not fail"),
        "A gives its lease back"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::zero(),
        "the release",
    );

    let from = db_now().await;
    let adopted = store
        .adopt_runs(ids::BOX, b, TimeDelta::minutes(7))
        .await
        .expect("the sweep must not fail");
    let to = db_now().await;
    assert_eq!(
        adopted.iter().map(|run| run.id).collect::<Vec<_>>(),
        [ids::RUN_2],
        "B's sweep adopts the released run"
    );
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(7),
        "the adoption",
    );

    // Expiry is compared on the database's clock too: a lease planted 1 s in the past is a
    // stranger's to take, one planted an hour ahead is not, whatever the caller's clock says.
    let plant = |seconds: i64, owner: uuid::Uuid| async move {
        sqlx::query(
            "UPDATE run SET lease_owner = $1, \
                            lease_expires_at = clock_timestamp() + $2 * interval '1 second' \
              WHERE id = $3",
        )
        .bind(owner)
        .bind(seconds)
        .bind(ids::RUN_2.as_uuid())
        .execute(pool)
        .await
        .expect("plant a lease");
    };
    plant(-1, b).await;
    assert!(
        store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the take must not fail"),
        "a lease lapsed by the database's clock is taken"
    );
    plant(60 * 60, b).await;
    assert!(
        !store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the take must not fail"),
        "a lease live by the database's clock is refused"
    );
    assert!(
        store
            .adopt_runs(ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the sweep must not fail")
            .is_empty(),
        "and not swept"
    );

    db.drop_db().await;
}

/// MOD-143 T3: `wake_run` counts the box's slots under the box row's lock, as `claim_run` does.
/// The box has one slot and two `waiting` runs (a waiting run holds none, so both were claimed
/// one after the other); woken at once from two pools, exactly one is `Admitted` and the other
/// is `SlotFull` and stays `waiting`.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_wakes_take_one_slot() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    sqlx::query!(
        r#"UPDATE box SET settings = '{"max_concurrent_items": 1}'::jsonb WHERE id = $1"#,
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("narrow the box to one slot");

    let owner = uuid::Uuid::now_v7();
    let ttl = TimeDelta::minutes(5);
    let mut waiting = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("queue a graph run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, owner, Utc::now(), ttl)
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "the run takes the one slot"
        );
        assert!(
            db.store
                .wait_run(run, owner)
                .await
                .expect("wait_run must not fail"),
            "the run waits, and frees the slot"
        );
        waiting.push(run);
    }
    let [first, second] = waiting[..] else {
        panic!("two runs wait")
    };

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (one, two) = tokio::join!(
        db.store
            .wake_run(first, ids::BOX, uuid::Uuid::now_v7(), ttl),
        other.wake_run(second, ids::BOX, uuid::Uuid::now_v7(), ttl),
    );
    let one = one.expect("the first wake must not fail");
    let two = two.expect("the second wake must not fail");
    assert_eq!(
        usize::from(one.is_admitted()) + usize::from(two.is_admitted()),
        1,
        "exactly one wake may take the one slot, got ({one}, {two})"
    );
    let refusal = if one.is_admitted() { &two } else { &one };
    assert_eq!(
        refusal,
        &Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the loser counted the winner's run against the one slot"
    );
    assert_eq!(
        count_running_on_box(&db.pool, ids::BOX).await,
        1,
        "the box that was allowed one concurrent run holds one"
    );
    let loser = if one.is_admitted() { second } else { first };
    assert_eq!(
        db.store
            .run(loser)
            .await
            .expect("read must not fail")
            .expect("the loser still exists")
            .status,
        RunStatus::Waiting,
        "the refused wake left its run waiting"
    );

    db.drop_db().await;
}

/// The `running` runs of one box, counted straight from the table so the assertion does not rest
/// on the reader under test.
async fn count_running_on_box(pool: &PgPool, box_id: BoxId) -> i64 {
    sqlx::query_scalar!(
        "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
        box_id.as_uuid(),
    )
    .fetch_one(pool)
    .await
    .expect("count the running runs")
    .unwrap_or(0)
}

/// A graph-run request for `item` with an empty `repo_scope`, on the fixture's box and user.
///
/// The snapshot is the shortest value `ck_run_graph_snapshot` accepts and §5.1 decodes: this case
/// never reads it back, so there is nothing to gain from the fixture's fuller one.
fn race_run(item: ItemId) -> NewRun {
    NewRun {
        workspace_id: None,
        id: RunId::new(),
        project_id: ids::PROJECT_HTUI,
        item_id: item,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: GraphSnapshot {
            v: GraphSnapshot::V,
            graph: SnapshotGraph {
                id: ids::GRAPH_HTUI_FEAT,
                name: "feature".to_owned(),
                is_override: false,
                scope: None,
                revision: None,
            },
            topology: "sha256:pg_criteria".to_owned(),
            mode: RunMode::Manual,
            phases: Vec::new(),
            settings: SnapshotSettings {
                default_isolation: Isolation::Worktree,
                per_token_cap_run: None,
                per_token_cap_batch: None,
                max_fan_out: 4,
                max_agents_per_run: 6,
                max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
                max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
                max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
                runtime_changes: htui_core::model::RuntimeChanges::Ask,
            },
            scope: None,
            personas: Vec::new(),
            memory: None,
            capture: None,
            source: None,
            edges: Vec::new(),
            integrate: std::collections::BTreeMap::new(),
            toolbox: None,
        },
        repo_scope: Vec::new(),
        queued_at: Utc::now(),
        batch_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    }
}

/// §11.4, Postgres half: 5 000 events inserted out of order replay in `seq` order, content equal.
#[tokio::test(flavor = "multi_thread")]
async fn five_thousand_events_replay_in_seq_order() {
    const COUNT: i32 = 5_000;
    /// Coprime with [`COUNT`] (5 000 = 2^3 * 5^4), so `n * STRIDE mod COUNT` is a permutation.
    const STRIDE: i64 = 2_777;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;
    assert!(
        db.store
            .step_events(step)
            .await
            .expect("read must not fail")
            .is_none(),
        "the fixture caches no log for the implement step"
    );

    let shuffled: Vec<i32> = (0..i64::from(COUNT))
        .map(|n| i32::try_from(n * STRIDE % i64::from(COUNT)).expect("in range"))
        .collect();
    sqlx::query!(
        "INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id, payload, at) \
         SELECT $1, s, s / 100, 'assistant_text', 'agent', NULL, \
                jsonb_build_object('seq', s, 'text', 'event ' || s), now() \
           FROM UNNEST($2::int[]) AS s",
        step.as_uuid(),
        &shuffled[..],
    )
    .execute(&db.pool)
    .await
    .expect("insert 5 000 session_event rows");

    let events = db
        .store
        .step_events(step)
        .await
        .expect("read must not fail")
        .expect("the step now has a cached log");
    assert_eq!(
        events.len(),
        usize::try_from(COUNT).expect("in range"),
        "every inserted event comes back (§11.4)"
    );
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<i32>>(),
        (0..COUNT).collect::<Vec<i32>>(),
        "events replay in seq order regardless of insert order (§11.4)"
    );
    for event in &events {
        assert_eq!(
            event.payload,
            serde_json::json!({ "seq": event.seq, "text": format!("event {}", event.seq) }),
            "payload content survives the round trip (§11.4)"
        );
        assert_eq!(event.run_step_id, step, "only the step's own events");
        assert_eq!(event.turn, event.seq / 100, "turn survives too");
        assert!(event.raw.is_none(), "raw is off");
    }

    db.drop_db().await;
}

/// Plan D15(b) on Postgres: `set_step_usage` overwrites `run_step.usage` on every call, and
/// `COALESCE($3, prompt_digest)` keeps the stored digest when the caller supplies `None`.
///
/// `store::conformance`'s `set_step_usage_writes_usage_and_digest` can assert only the `Ok` /
/// `NotFound` shape, because §6.1 returns neither column (plan D15(a)); `store::mem`'s
/// `set_step_usage_writes_usage_every_time_and_the_digest_only_when_supplied` is the memory half of
/// the rule and this is the Postgres half. The third write is what keeps the second honest: the
/// column *is* writable, so surviving a `None` is a property of `COALESCE`, not of a frozen column.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_keeps_the_digest_a_none_call_does_not_supply() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 11 }),
            Some("d1ge57".to_owned()),
        )
        .await
        .expect("the first write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (
            Some("d1ge57".to_owned()),
            Some(serde_json::json!({ "input_tokens": 11 })),
        ),
        "a write that supplies a digest stores both columns"
    );

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 30, "output_tokens": 40 }),
            None,
        )
        .await
        .expect("a digest-free write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (
            Some("d1ge57".to_owned()),
            Some(serde_json::json!({ "input_tokens": 30, "output_tokens": 40 })),
        ),
        "`COALESCE($3, prompt_digest)`: usage is replaced, the digest a `None` does not supply \
         survives (D15(b))"
    );

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({}),
            Some("f00d".to_owned()),
        )
        .await
        .expect("a second digest write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (Some("f00d".to_owned()), Some(serde_json::json!({}))),
        "a supplied digest does overwrite: the column is not merely immutable"
    );

    db.drop_db().await;
}

/// `set_step_prompt` writes `prompt_digest` and `trim_record` and **nothing else** on the row, the
/// `updated_at` trigger aside (`docs/ANA-5.md` §4.4).
///
/// `store::conformance::set_step_prompt_writes_digest_and_trim` observes the write through
/// `ReadStore::runs`, which §6.1 gives two derived figures and neither column, so it cannot say
/// what was *not* written; `store::mem`'s `set_step_prompt_writes_both_columns` is the memory half
/// of that claim and this is the Postgres half its doc comment names (T68, F-52 review, M2).
///
/// The whole row is compared as `jsonb` rather than a chosen column list, so a column added to
/// `run_step` later is covered without anyone remembering to extend this: the assertion is the
/// **set of keys that changed**, and a new column that `set_step_prompt` learns to write shows up
/// in it. The pre-write state is deliberately non-empty — a usage write and a first prompt write —
/// because a column that is `NULL` on both sides proves nothing about whether it was touched.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_writes_only_the_digest_and_the_record() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;

    /// The `run_step` row as a JSON object, so two of them can be diffed key by key.
    async fn row(pool: &PgPool, step: StepId) -> serde_json::Map<String, serde_json::Value> {
        let row = sqlx::query("SELECT to_jsonb(s) AS row FROM run_step s WHERE s.id = $1")
            .bind(step.as_uuid())
            .fetch_one(pool)
            .await
            .expect("the fixture step is there");
        match row.get::<serde_json::Value, _>("row") {
            serde_json::Value::Object(map) => map,
            other => panic!("to_jsonb of a row is an object, got {other}"),
        }
    }

    // Something in every column the write must not disturb, so "unchanged" is a real claim.
    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 7 }),
            None,
        )
        .await
        .expect("the usage write lands");
    db.store
        .set_step_prompt(
            StepFence::Unleased,
            step,
            "9f8e",
            &serde_json::json!({ "v": 1 }),
        )
        .await
        .expect("the first prompt write lands");

    let before = row(&db.pool, step).await;
    let record = serde_json::json!({ "estimated_after": 34_000, "sections": [], "v": 1 });
    db.store
        .set_step_prompt(StepFence::Unleased, step, "0a1b", &record)
        .await
        .expect("the second prompt write lands");
    let after = row(&db.pool, step).await;

    let mut changed: Vec<&str> = before
        .keys()
        .chain(after.keys())
        .map(String::as_str)
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    assert_eq!(
        changed,
        vec!["prompt_digest", "trim_record", "updated_at"],
        "the two columns §4.4 names, plus the migration's `BEFORE UPDATE` trigger's own"
    );

    assert_eq!(
        after.get("prompt_digest"),
        Some(&serde_json::json!("0a1b")),
        "the digest is overwritten unconditionally, unlike `set_step_usage`'s optional one"
    );
    assert_eq!(
        after.get("trim_record"),
        Some(&record),
        "the record is stored whole, not a projection of it"
    );
    assert_eq!(
        after.get("usage"),
        Some(&serde_json::json!({ "input_tokens": 7 })),
        "the pre-flight audit does not touch the post-flight figure"
    );

    let unknown = db
        .store
        .set_step_prompt(
            StepFence::Unleased,
            StepId::new(),
            "9f8e",
            &serde_json::json!({}),
        )
        .await;
    assert!(
        matches!(
            unknown,
            Err(htui_core::store::StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "a step no row has is NotFound, not a silent no-op, got {unknown:?}"
    );

    db.drop_db().await;
}

/// `PgStore::upsert_agent` read back through the inherent `agents()` (MOD-2 plan D3): a second
/// write of the same `agent.id` updates the row **in place** - one row, the new column values - and
/// `created_at` survives it, because the insert supplies it and the edit's `SET` list does not
/// (§5.7). `updated_at` is the migration's `BEFORE UPDATE` trigger's, not the caller's.
///
/// `store::conformance`'s `upsert_agent_by_id_name_unique` reads the row back from the outcome
/// (MOD-40 plan D5); this is the registry read-back, a second reader of the same row.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_agent_updates_in_place_and_keeps_created_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = AgentId::new();
    let created: DateTime<Utc> = "2020-01-02T03:04:05.000006Z"
        .parse()
        .expect("a microsecond-precision literal, which is `timestamptz`'s resolution");
    let inserted = Agent {
        id,
        name: "tester".to_owned(),
        transport: Transport::Cli,
        launch: serde_json::json!({ "argv": ["tester"], "env": {} }),
        models: vec!["small".to_owned()],
        default_model: Some("small".to_owned()),
        billing: Billing::PerToken,
        enabled: true,
        settings: serde_json::json!({ "cli": { "stream": "fake" } }),
        created_at: created,
        updated_at: created,
    };
    match db
        .store
        .upsert_agent(&inserted, None)
        .await
        .expect("the insert must land")
    {
        CasOutcome::Applied(row) => assert_eq!(
            row, inserted,
            "the create answers the row as stored, which is the row given: the literal is µs"
        ),
        stale @ CasOutcome::Stale(_) => panic!("a fresh id cannot be Stale, got {stale:?}"),
    }
    assert_eq!(
        agent_row(&db.store, id).await,
        inserted,
        "the insert round-trips column for column, both stamps included: the trigger is \
         `BEFORE UPDATE` only"
    );

    // Postgres' own clock, so the trigger's stamp is compared against the server that set it.
    let before: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&db.pool)
        .await
        .expect("read the server clock");

    let far_future: DateTime<Utc> = "2030-11-12T13:14:15.000016Z"
        .parse()
        .expect("a literal timestamp");
    let updated = Agent {
        name: "tester-renamed".to_owned(),
        transport: Transport::Acp,
        launch: serde_json::json!({ "argv": ["tester", "--acp"], "env": { "HTUI": "1" } }),
        models: vec!["small".to_owned(), "large".to_owned()],
        default_model: Some("large".to_owned()),
        billing: Billing::Subscription,
        enabled: false,
        settings: serde_json::json!({ "acp": { "permission_modes": true } }),
        created_at: far_future,
        updated_at: far_future,
        ..inserted.clone()
    };
    let edited = db
        .store
        .upsert_agent(&updated, Some(inserted.updated_at))
        .await
        .expect("the update must land");
    assert!(
        matches!(edited, CasOutcome::Applied(_)),
        "the insert's own stamp is the current token, got {edited:?}"
    );

    let registry = db.store.agents().await.expect("agents must not fail");
    assert_eq!(
        registry.iter().filter(|row| row.agent.id == id).count(),
        1,
        "the second write updated the row in place: an `UPDATE` by id, no second row"
    );
    assert_eq!(
        registry.len(),
        4,
        "the fixture's agents plus this one, and the rename took no other row with it"
    );
    let after = registry
        .into_iter()
        .find(|row| row.agent.id == id)
        .expect("the agent is in the registry");
    assert!(
        after.on_box.is_none(),
        "upsert_agent writes no agent_box row"
    );

    assert_eq!(
        after.agent,
        Agent {
            created_at: created,
            updated_at: after.agent.updated_at,
            ..updated.clone()
        },
        "every column in the edit's `SET` list took the second write's value, and `created_at` is \
         still the insert's"
    );
    assert_ne!(
        after.agent.created_at, far_future,
        "`created_at` is not in the `SET` list, so the update could not move it"
    );
    assert!(
        after.agent.updated_at > inserted.updated_at
            && after.agent.updated_at >= before
            && after.agent.updated_at != far_future,
        "the `BEFORE UPDATE` trigger owns `updated_at`: it is this write's server clock, not the \
         {far_future} the caller supplied, got {}",
        after.agent.updated_at
    );

    db.drop_db().await;
}

/// The `PgStore` inherent reads T4's `Backend` dispatches over, against the fixture.
#[tokio::test(flavor = "multi_thread")]
async fn inherent_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspaces = db
        .store
        .workspaces()
        .await
        .expect("workspaces must not fail");
    assert_eq!(
        workspaces
            .iter()
            .map(|ws| ws.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Graphics", "Platform"],
        "workspaces are ordered by name"
    );
    let platform = workspaces
        .iter()
        .find(|ws| ws.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("the Platform workspace is here");
    assert_eq!(
        platform
            .projects
            .iter()
            .map(|p| p.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["htui", "agy"],
        "a workspace's projects are ordered by workspace_project.position"
    );

    let scope = htui_core::model::Scope::from_workspace(platform);
    assert_eq!(
        db.store
            .projects(&scope)
            .await
            .expect("projects must not fail")
            .iter()
            .map(|p| p.project_id)
            .collect::<Vec<_>>(),
        scope.project_ids,
        "the scope's projects come back in scope order"
    );
    assert_eq!(
        db.store
            .active_runs(&scope)
            .await
            .expect("active_runs must not fail"),
        3,
        "the Platform fixture's runs on the top bar: RUN_2 queued and, since MOD-144's fixture, \
         RUN_4 running and RUN_5 awaiting approval"
    );

    let info = db
        .store
        .box_info()
        .await
        .expect("box_info must not fail")
        .expect("this box is registered");
    assert_eq!(
        info.box_id,
        db.store.this_box(),
        "box_info answers for this box"
    );
    // MOD-4 milestone 1, T1 audit A-5: `probed_tags` and `declared_tags` are adjacent
    // `Vec<String>` fields of `BoxInfo` and `query_as!` binds **positionally**, so transposing
    // them in the select list type-checks and binds silently. The fixture seeds two deliberately
    // different sets, and this names which is which.
    assert_eq!(
        (info.probed_tags.as_slice(), info.declared_tags.as_slice()),
        (
            ["rust".to_owned(), "msvc".to_owned(), "cmake".to_owned()].as_slice(),
            ["gpu".to_owned()].as_slice()
        ),
        "the probe wrote the toolchain tags and the human declared `gpu`; the two are not swapped"
    );
    assert_eq!(
        info.settings,
        serde_json::json!({ "max_concurrent_items": 2 }),
        "box.settings comes back whole (ANA-2 §4.7)"
    );

    // MOD-2 plan D3: the registry read is inherent too, because `agent` / `agent_box` are not
    // mirrored. The demo loader inserts the seed's `agent` rows and no `agent_box` row at all, so
    // every summary is unprobed on this box.
    let agents = db.store.agents().await.expect("agents must not fail");
    assert_eq!(
        agents
            .iter()
            .map(|row| row.agent.name.as_str())
            .collect::<Vec<_>>(),
        vec!["agy", "claude", "claude-cli"],
        "the registry comes back ordered by agent.name"
    );
    assert!(
        agents.iter().all(|row| row.on_box.is_none()),
        "no agent_box row exists for this box, so every summary is unprobed"
    );
    assert_eq!(
        agents
            .iter()
            .find(|row| row.agent.name == "claude")
            .expect("claude is registered")
            .agent
            .id,
        ids::AGENT_CLAUDE,
        "the summary carries the whole agent row, id included"
    );

    // `ItemFilter::text` is a literal substring, not a pattern: `MemStore` uses `contains` and the
    // mirror uses `instr`, so `%` and `_` must not act as LIKE wildcards here either.
    let text_filter = |needle: &str| ItemFilter {
        text: Some(needle.to_owned()),
        ..ItemFilter::default()
    };
    assert!(
        !db.store
            .items(&scope, &text_filter("EAT-"))
            .await
            .expect("items must not fail")
            .is_empty(),
        "a literal substring of a key still matches"
    );
    for wildcard in ["_", "%", "%EAT%", "F_AT-1"] {
        assert!(
            db.store
                .items(&scope, &text_filter(wildcard))
                .await
                .expect("items must not fail")
                .is_empty(),
            "`{wildcard}` is a literal needle, and no fixture key or title contains it"
        );
    }

    db.drop_db().await;
}

/// MOD-2 D44: the ANA-4 §4.6 snapshot survives `agent_box.probe` unchanged, and MOD-4's skip
/// predicate can read `probe->>'status'` straight out of SQL (`docs/ANA-2.md` §7).
///
/// `htui-store` cannot name `htui_agent::probe::ProbeSnapshot` - the dependency runs the other way
/// (D44) - so the document is hand-written here in the shape that type serialises to. That is the
/// point of the case: the column is opaque to this crate, and anything the driver writes has to
/// come back byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_snapshot_round_trips_through_agent_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let snapshot = serde_json::json!({
        "transport": "acp",
        "resolved": {
            "command": "/usr/bin/node",
            "args": ["/opt/claude-code-acp/dist/index.js"],
            "env": { "CLAUDE_CODE_EXECUTABLE": "/usr/bin/claude" },
        },
        "tools": { "claude": "2.1.263", "claude_agent_acp": null, "node": "22.19.0" },
        "handshake": {
            "at": "2026-09-08T12:00:00Z",
            "protocol_version": 1,
            "agent_name": "claude-code-acp",
            "agent_version": "0.7.1",
            "capabilities": { "loadSession": false },
            "auth_methods": [],
        },
        "status": "ready",
        "stderr_tail": null,
        "source": "probe",
    });
    let row = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: db.store.this_box(),
        enabled: true,
        version: Some("0.7.1".to_owned()),
        path: Some("/usr/bin/node".to_owned()),
        probed_at: Some(Utc::now()),
        quota: None,
        quota_at: None,
        updated_at: Utc::now(),
        probe: Some(snapshot.clone()),
    };
    db.store
        .upsert_agent_box(&row)
        .await
        .expect("the probe row lands");

    let on_box = db
        .store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
        .expect("claude is registered")
        .on_box
        .expect("this box now has an agent_box row");
    assert_eq!(
        on_box.probe.as_ref(),
        Some(&snapshot),
        "the JSONB document comes back exactly as it went in"
    );

    let status: Option<String> =
        sqlx::query_scalar("SELECT probe->>'status' FROM agent_box WHERE agent_id = $1")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read probe->>'status'");
    assert_eq!(
        status.as_deref(),
        Some("ready"),
        "MOD-4's skip condition reads the status out of SQL, not out of Rust"
    );

    db.store
        .upsert_agent_box(&AgentBox { probe: None, ..row })
        .await
        .expect("the cleared row lands");
    let cleared: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT probe FROM agent_box WHERE agent_id = $1")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read probe");
    assert_eq!(cleared, None, "a `None` probe writes SQL NULL, not `null`");
    assert_eq!(
        db.store
            .agents()
            .await
            .expect("agents must not fail")
            .into_iter()
            .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
            .and_then(|summary| summary.on_box)
            .and_then(|on_box| on_box.probe),
        None,
        "and the read comes back `None`"
    );

    db.drop_db().await;
}

/// MOD-2 plan D67: `set_agent_box_quota` writes the two quota columns of an existing row and
/// leaves `agent_box.probe` byte-identical.
///
/// The claim the narrow setter exists for, asserted in SQL rather than assumed: a latch runs
/// inside a chat while a re-probe of the same row may be running beside it, so the statement that
/// writes the allowance must not be the statement that writes the §4.6 snapshot. `updated_at` is
/// read too, because the two backends have to agree on it - `MemStore` bumps it by hand and
/// Postgres has `agent_box` in the `BEFORE UPDATE` trigger loop (`0001_init.sql:577`), so no
/// `SET updated_at` is needed here.
#[tokio::test(flavor = "multi_thread")]
async fn set_agent_box_quota_leaves_probe_byte_identical() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    // A document big enough that "byte-identical" is a claim about a payload and not about a
    // two-key object JSONB might normalise either way.
    let snapshot = serde_json::json!({
        "transport": "acp",
        "resolved": {
            "command": "/usr/bin/node",
            "args": ["/opt/claude-code-acp/dist/index.js", "--stdio"],
            "env": { "CLAUDE_CODE_EXECUTABLE": "/usr/bin/claude" },
        },
        "tools": { "claude": "2.1.263", "claude_agent_acp": null, "node": "22.19.0" },
        "handshake": {
            "at": "2026-09-08T12:00:00Z",
            "protocol_version": 1,
            "agent_name": "claude-code-acp",
            "agent_version": "0.7.1",
            "capabilities": { "loadSession": false },
            "auth_methods": [],
        },
        "status": "ready",
        "stderr_tail": null,
        "source": "probe",
    });
    // Microsecond-precision literals, `timestamptz`'s resolution — the
    // `upsert_agent_updates_in_place_and_keeps_created_at` precedent above. `Utc::now()` carries
    // nanoseconds Postgres rounds away, and this case compares stamps for equality.
    let probed_at: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: db.store.this_box(),
            enabled: true,
            version: Some("0.7.1".to_owned()),
            path: Some("/usr/bin/node".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(snapshot.clone()),
        })
        .await
        .expect("the probe row lands");
    let before: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(db.store.this_box().as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");

    let quota = serde_json::json!({
        "source": "acp_meta_rate_limit",
        "billing": "subscription",
        "status": "allowed",
        "exhausted": false,
        "windows": [{ "id": "five_hour", "utilization": 0.11 }],
        "spend": { "session_micros": 351, "currency": "USD" },
        "observed_at": "2026-09-10T09:00:00Z",
    });
    let quota_at: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    assert!(
        db.store
            .set_agent_box_quota(
                ids::AGENT_CLAUDE,
                db.store.this_box(),
                quota.clone(),
                quota_at,
            )
            .await
            .expect("the latch lands on the probed row"),
        "a first latch writes"
    );

    let row = sqlx::query(
        "SELECT probe, quota, quota_at, updated_at, enabled, version, path, probed_at \
         FROM agent_box WHERE agent_id = $1 AND box_id = $2",
    )
    .bind(ids::AGENT_CLAUDE.as_uuid())
    .bind(db.store.this_box().as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the latched row");
    assert_eq!(
        row.get::<Option<serde_json::Value>, _>("probe").as_ref(),
        Some(&snapshot),
        "the §4.6 snapshot survives the latch byte for byte (D67)"
    );
    assert_eq!(
        row.get::<Option<serde_json::Value>, _>("quota").as_ref(),
        Some(&quota),
        "the document is what the call passed"
    );
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("quota_at"),
        Some(quota_at),
        "and `quota_at` with it"
    );
    assert!(
        row.get::<bool, _>("enabled"),
        "`enabled` is not one of the two columns"
    );
    assert_eq!(
        row.get::<Option<String>, _>("version").as_deref(),
        Some("0.7.1"),
        "nor is `version`"
    );
    assert_eq!(
        row.get::<Option<String>, _>("path").as_deref(),
        Some("/usr/bin/node"),
        "nor is `path`"
    );
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("probed_at"),
        Some(probed_at),
        "nor is `probed_at`: a latch is not a probe"
    );
    assert!(
        row.get::<DateTime<Utc>, _>("updated_at") > before,
        "`updated_at` moved, and the `BEFORE UPDATE` trigger - not the statement - moved it"
    );

    let missing = db
        .store
        .set_agent_box_quota(AgentId::new(), db.store.this_box(), quota, quota_at)
        .await;
    assert!(
        matches!(
            missing,
            Err(htui_core::store::StoreError::NotFound {
                entity: "agent_box",
                ..
            })
        ),
        "a key no row has is the `NotFound`; there is no insert path, got {missing:?}"
    );

    db.drop_db().await;
}

/// MOD-2 plan D74: `upsert_agent_box` can neither **set** nor **clear** `agent_box.quota` /
/// `quota_at`. `set_agent_box_quota` is their only writer.
///
/// The proof has to be SQL-level, not trait-level: what is being removed is a
/// `quota = EXCLUDED.quota` line out of an `ON CONFLICT ... DO UPDATE SET` list and a column out
/// of an `INSERT` list, and no `WriteStore` call can see either. Both paths are read back with a
/// raw `SELECT`.
///
/// The bug this closes is not a race that needs unlucky timing. `probe::agent_box_row` used to
/// read `quota` off a row fetched at chat start and hand it to a statement whose `SET` list wrote
/// it back, so every latch that landed in between was discarded - a lost update by construction.
/// `COALESCE(EXCLUDED.quota, agent_box.quota)` was considered and rejected: it would still let an
/// upsert *set* the column, and it would make clearing it impossible.
#[tokio::test(flavor = "multi_thread")]
async fn an_upsert_can_neither_set_nor_clear_the_quota_columns() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    /// `quota`, `quota_at` and the one probe column, straight out of SQL.
    async fn columns(
        pool: &PgPool,
        box_id: BoxId,
    ) -> (
        Option<serde_json::Value>,
        Option<DateTime<Utc>>,
        Option<String>,
    ) {
        let row = sqlx::query(
            "SELECT quota, quota_at, version FROM agent_box WHERE agent_id = $1 AND box_id = $2",
        )
        .bind(ids::AGENT_CLAUDE.as_uuid())
        .bind(box_id.as_uuid())
        .fetch_one(pool)
        .await
        .expect("read the agent_box row");
        (row.get("quota"), row.get("quota_at"), row.get("version"))
    }

    let stamp: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    let probed = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: db.store.this_box(),
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/claude".to_owned()),
        probed_at: Some(stamp),
        // The insert path.
        quota: Some(serde_json::json!({ "invented": "by the probe" })),
        quota_at: Some(stamp),
        updated_at: stamp,
        probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
    };
    db.store
        .upsert_agent_box(&probed)
        .await
        .expect("an `AgentBox` carrying a quota is accepted, not refused");
    let (quota, quota_at, _) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        (quota, quota_at),
        (None, None),
        "the two columns left the INSERT list, so a fresh row is NULL/NULL - the column default \
         and the honest value: a row nobody has latched has no observed allowance"
    );

    let latched = serde_json::json!({
        "source": "acp_meta_rate_limit",
        "spend": { "session_micros": 351, "currency": "USD" },
    });
    let latched_at: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            db.store.this_box(),
            latched.clone(),
            latched_at,
        )
        .await
        .expect("the only writer writes");

    // The conflict path, first half: a re-probe handing back the row it read before the latch.
    db.store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            quota: Some(serde_json::json!({ "stale": "read before the latch" })),
            quota_at: None,
            ..probed.clone()
        })
        .await
        .expect("the update lands");
    let (quota, quota_at, version) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        quota.as_ref(),
        Some(&latched),
        "`quota = EXCLUDED.quota` is gone from the SET list: the latch stands"
    );
    assert_eq!(quota_at, Some(latched_at), "and `quota_at` with it");
    assert_eq!(
        version.as_deref(),
        Some("1.3.0"),
        "the columns still in the SET list took the second write's value, so this is a row the \
         upsert really did update"
    );

    // Second half: a `None` cannot clear them either, the way a `None` probe clears its own.
    db.store
        .upsert_agent_box(&AgentBox {
            quota: None,
            quota_at: None,
            ..probed
        })
        .await
        .expect("the second update lands");
    let (quota, quota_at, _) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        quota.as_ref(),
        Some(&latched),
        "clearing a latch is `set_agent_box_quota`'s too; an upsert has no way to do it"
    );
    assert_eq!(quota_at, Some(latched_at));

    db.drop_db().await;
}

/// MOD-23 (plan D242): a probed `agent_box` row for `agent_id` on `box_id`, as the probe writes
/// one, stamped with microsecond literals so a read-back compares stamps for equality.
fn switch_probed_row(
    agent_id: AgentId,
    box_id: BoxId,
    probe: serde_json::Value,
    enabled: bool,
) -> AgentBox {
    let probed_at: DateTime<Utc> = "2026-09-29T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    AgentBox {
        agent_id,
        box_id,
        enabled,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/agent".to_owned()),
        probed_at: Some(probed_at),
        quota: None,
        quota_at: None,
        updated_at: probed_at,
        probe: Some(probe),
    }
}

/// MOD-23 (plan D242): this box's summary of one agent through the inherent `PgStore::agents`,
/// the read the Settings tab gets.
async fn switch_summary(store: &PgStore, agent_id: AgentId) -> htui_core::model::AgentSummary {
    store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|row| row.agent.id == agent_id)
        .expect("the agent is registered")
}

/// MOD-23 plan D242: the Postgres half of
/// `mem.rs::a_switched_off_row_stays_off_under_an_upsert_that_says_enabled`. A re-probe's
/// `upsert_agent_box` that says `enabled: true` over a switched-off row writes every other column
/// it owns and leaves `enabled` false: `enabled = EXCLUDED.enabled AND NOT agent_box.user_off`.
#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_row_survives_a_re_probe_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    let ready = switch_probed_row(
        ids::AGENT_CLAUDE,
        this_box,
        serde_json::json!({ "status": "ready", "source": "probe" }),
        true,
    );
    db.store
        .upsert_agent_box(&ready)
        .await
        .expect("the probe row lands");
    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, false)
        .await
        .expect("the switch lands");

    db.store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            ..ready
        })
        .await
        .expect("a re-probe lands on a switched-off row");

    let summary = switch_summary(&db.store, ids::AGENT_CLAUDE).await;
    let row = summary.on_box.expect("this box has an agent_box row");
    assert!(!row.enabled, "the re-probe cannot switch the row back on");
    assert!(summary.user_off, "`ab.user_off` is projected");
    assert_eq!(
        row.version.as_deref(),
        Some("1.3.0"),
        "the upsert still wrote the columns it owns: only `enabled` is vetoed"
    );

    db.drop_db().await;
}

/// MOD-23 plan D242, blueprint D249: switching on clears `user_off` and re-derives `enabled` from
/// the stored probe. `ready` is enabled, `unauthenticated` is not, and a probe document without
/// `status` is not either, **without** the `23502` the plan's arm raised (`true AND NULL`).
#[tokio::test(flavor = "multi_thread")]
async fn switching_on_restores_the_probe_verdict_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    for (agent_id, probe, enabled) in [
        (
            ids::AGENT_CLAUDE,
            serde_json::json!({ "status": "ready", "source": "probe" }),
            true,
        ),
        (
            ids::AGENT_AGY,
            serde_json::json!({ "status": "unauthenticated", "source": "probe" }),
            false,
        ),
        (
            ids::AGENT_CLAUDE_CLI,
            serde_json::json!({ "source": "probe" }),
            false,
        ),
    ] {
        db.store
            .upsert_agent_box(&switch_probed_row(agent_id, this_box, probe, enabled))
            .await
            .expect("the probe row lands");
        db.store
            .set_agent_box_enabled(agent_id, this_box, false)
            .await
            .expect("switched off");
        db.store
            .set_agent_box_enabled(agent_id, this_box, true)
            .await
            .expect("switched back on, a status-less probe included");
    }

    let ready = switch_summary(&db.store, ids::AGENT_CLAUDE).await;
    assert!(
        ready.on_box.as_ref().expect("a row").enabled,
        "a `ready` row switched back on is enabled"
    );
    assert!(!ready.user_off, "and the veto is gone");

    let unauthenticated = switch_summary(&db.store, ids::AGENT_AGY).await;
    assert!(
        !unauthenticated.on_box.as_ref().expect("a row").enabled,
        "an `unauthenticated` row switched back on is still unavailable"
    );
    assert!(
        !unauthenticated.user_off,
        "but it is the probe that says so now, not the switch"
    );

    let status_less = switch_summary(&db.store, ids::AGENT_CLAUDE_CLI).await;
    assert!(
        !status_less.on_box.as_ref().expect("a row").enabled,
        "a probe document without `status` is not ready (D249's COALESCE)"
    );
    assert!(!status_less.user_off, "and the switch-on landed");

    db.drop_db().await;
}

/// MOD-23 plan D242: the switch is one statement two columns wide. `probe` (compared as a JSON
/// value), `version`, `path`, `probed_at`, `quota` and `quota_at` read back identical across an
/// off and an on, and `updated_at` is moved by the `BEFORE UPDATE` trigger.
#[tokio::test(flavor = "multi_thread")]
async fn the_switch_leaves_the_probe_columns_byte_identical_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    db.store
        .upsert_agent_box(&switch_probed_row(
            ids::AGENT_CLAUDE,
            this_box,
            serde_json::json!({
                "status": "ready",
                "source": "probe",
                "tools": { "claude": "2.1.263", "node": "22.19.0" },
                "stderr_tail": null,
            }),
            true,
        ))
        .await
        .expect("the probe row lands");
    let quota_at: DateTime<Utc> = "2026-09-29T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            this_box,
            serde_json::json!({ "source": "acp_meta_rate_limit", "spend": { "session_micros": 351 } }),
            quota_at,
        )
        .await
        .expect("the latch lands");
    let before = switch_summary(&db.store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");
    let stamped_before: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");

    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, false)
        .await
        .expect("switched off");
    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, true)
        .await
        .expect("switched on");

    let after = switch_summary(&db.store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");
    assert_eq!(
        AgentBox {
            updated_at: before.updated_at,
            ..after.clone()
        },
        before,
        "`probe`, `version`, `path`, `probed_at`, `quota` and `quota_at` are untouched, and a \
         `ready` row switched off and on is enabled again"
    );
    let stamped_after: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert!(
        stamped_after > stamped_before,
        "`updated_at` is the trigger's, and the switch moved it"
    );

    db.drop_db().await;
}

/// MOD-23 plan D242: the switch on an agent this box has never probed inserts a bare row, every
/// probe column `NULL` and `user_off` true, so the setting survives until the first probe.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_on_an_unprobed_agent_inserts_a_bare_row_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    assert!(
        switch_summary(&db.store, ids::AGENT_AGY)
            .await
            .on_box
            .is_none(),
        "the demo holds no agent_box row"
    );

    db.store
        .set_agent_box_enabled(ids::AGENT_AGY, this_box, false)
        .await
        .expect("an absent pair is written, not refused");

    let summary = switch_summary(&db.store, ids::AGENT_AGY).await;
    assert!(summary.user_off, "the switch is reported");
    let row = summary.on_box.expect("the switch inserted a row");
    assert_eq!(
        AgentBox {
            agent_id: ids::AGENT_AGY,
            box_id: this_box,
            enabled: false,
            version: None,
            path: None,
            probed_at: None,
            quota: None,
            quota_at: None,
            updated_at: row.updated_at,
            probe: None,
        },
        row,
        "a bare row: switched off, and never probed"
    );
    let user_off: bool =
        sqlx::query_scalar("SELECT user_off FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_AGY.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read user_off");
    assert!(user_off, "the column itself holds the veto");

    db.drop_db().await;
}

/// MOD-40 plan D4: a latch older than the stored `quota_at` writes **nothing** — the whole row,
/// read as `jsonb`, is byte-identical across it, `updated_at` included: a guarded `UPDATE` that
/// matched no row fires no `BEFORE UPDATE` trigger. The conformance case
/// `an_older_quota_is_a_no_op` pins the order through the seam; this is the SQL-level read-back.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_quota_leaves_the_row_byte_identical() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    // Microsecond literals, `timestamptz`'s resolution, as the latch case above.
    let probed_at: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    let t2: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    let t1 = t2 - TimeDelta::minutes(1);
    let box_id = db.store.this_box();
    db.store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id,
            enabled: true,
            version: Some("0.7.1".to_owned()),
            path: Some("/usr/bin/node".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the probe row lands");
    assert!(
        db.store
            .set_agent_box_quota(ids::AGENT_CLAUDE, box_id, serde_json::json!({ "v": 2 }), t2)
            .await
            .expect("the newer latch finds its row"),
        "the first latch writes"
    );
    let row = || async {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT to_jsonb(ab) FROM agent_box ab WHERE agent_id = $1 AND box_id = $2",
        )
        .bind(ids::AGENT_CLAUDE.as_uuid())
        .bind(box_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the latched row")
    };
    let before = row().await;

    assert!(
        !db.store
            .set_agent_box_quota(ids::AGENT_CLAUDE, box_id, serde_json::json!({ "v": 1 }), t1)
            .await
            .expect("the older latch finds its row"),
        "an older latch is refused"
    );
    assert_eq!(
        row().await,
        before,
        "a refused latch leaves the whole row byte-identical, `updated_at` included"
    );

    db.drop_db().await;
}

/// MOD-40 plan D7 (C4), MOD-43 M3 (P3): the box heartbeat stamps `last_seen_at` with the server's
/// clock and touches nothing else a person, the probe or registration owns. The registered box's
/// `settings` is `{}`, a `tui` box, so a `Tui` beat also stamps `executor_seen_at`: the beat moves
/// three columns (`last_seen_at`, `executor_seen_at`, and `updated_at` through its trigger). The
/// rest of the row is read as `jsonb` minus those three and compared whole.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_advances_last_seen_at() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let id = db.store.this_box();
    let row = || async {
        let row = sqlx::query(
            "SELECT last_seen_at, \
                    to_jsonb(b) - 'last_seen_at' - 'updated_at' - 'executor_seen_at' AS rest \
             FROM box b WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the registered box row");
        (
            row.get::<DateTime<Utc>, _>("last_seen_at"),
            row.get::<serde_json::Value, _>("rest"),
        )
    };
    let (seen0, rest0) = row().await;
    let server: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&db.pool)
        .await
        .expect("read the server clock");

    assert!(
        db.store
            .touch_box(id, &htui_core::model::Executor::Tui)
            .await
            .expect("the heartbeat reaches the server"),
        "the registered box has a row to touch"
    );
    let (seen1, rest1) = row().await;
    assert!(
        seen1 > seen0,
        "the beat moved `last_seen_at`: {seen0} -> {seen1}"
    );
    assert!(
        seen1 >= server,
        "the stamp is the server's, taken after the read: {seen1} < {server}"
    );
    assert_eq!(
        rest1, rest0,
        "a heartbeat writes `last_seen_at` and nothing a person, the probe or registration owns; \
         `edit_version` included"
    );

    db.drop_db().await;
}

/// MOD-43 M3 (P3): a beat stamps `executor_seen_at` only when the beating role is the box's
/// executor by `Executor::of`'s reading (a missing key is `tui`; JSON `null`, a number or a
/// non-object blob is nobody), and always moves `last_seen_at`.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_stamps_the_executor_only_for_its_own_role() {
    use htui_core::model::Executor;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let id = db.store.this_box();
    let set = |settings: serde_json::Value| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "UPDATE box SET settings = $2, executor_seen_at = NULL, \
                        last_seen_at = '2000-01-01T00:00:00Z' WHERE id = $1",
            )
            .bind(id.as_uuid())
            .bind(settings)
            .execute(&pool)
            .await
            .expect("plant the box's settings");
        }
    };
    let read = || async {
        sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(
            "SELECT last_seen_at, executor_seen_at FROM box WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the box's stamps")
    };
    let planted: DateTime<Utc> = "2000-01-01T00:00:00Z".parse().expect("a timestamp");

    // (settings, role, executor_seen_at stamped)
    let cases = [
        (serde_json::json!({}), Executor::Tui, true),
        (serde_json::json!({}), Executor::Worker, false),
        (
            serde_json::json!({ "executor": "tui" }),
            Executor::Tui,
            true,
        ),
        (
            serde_json::json!({ "executor": "worker" }),
            Executor::Worker,
            true,
        ),
        (
            serde_json::json!({ "executor": "worker" }),
            Executor::Tui,
            false,
        ),
        (
            serde_json::json!({ "executor": "Worker" }),
            Executor::Worker,
            false,
        ),
        (
            serde_json::json!({ "executor": null }),
            Executor::Tui,
            false,
        ),
        (
            serde_json::json!({ "executor": null }),
            Executor::Worker,
            false,
        ),
        (serde_json::json!({ "executor": 7 }), Executor::Tui, false),
        (
            serde_json::json!({ "executor": 7 }),
            Executor::Worker,
            false,
        ),
        (serde_json::json!([]), Executor::Tui, false),
        (serde_json::json!([]), Executor::Worker, false),
    ];
    for (settings, role, stamped) in cases {
        let case = format!("{settings} beaten by {role}");
        set(settings).await;
        assert!(
            db.store
                .touch_box(id, &role)
                .await
                .unwrap_or_else(|err| panic!("{case}: the beat reaches the server: {err}")),
            "{case}: the registered box has a row to touch"
        );
        let (seen, executor_seen) = read().await;
        assert!(seen > planted, "{case}: `last_seen_at` always moves");
        assert_eq!(
            executor_seen.is_some(),
            stamped,
            "{case}: `executor_seen_at` is stamped only by the box's own executor"
        );
        if let Some(at) = executor_seen {
            assert!(
                at > planted,
                "{case}: the executor's stamp is the server's clock"
            );
        }
    }

    db.drop_db().await;
}

/// MOD-40 plan D7: a heartbeat for an id with no row answers `false` and inserts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_on_an_unknown_box_is_false() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let before = common::count(&db.pool, "box").await;

    assert!(
        !db.store
            .touch_box(BoxId::new(), &htui_core::model::Executor::Worker)
            .await
            .expect("a heartbeat for an unknown id is not an error"),
        "an unknown id has no row to touch"
    );
    assert_eq!(
        common::count(&db.pool, "box").await,
        before,
        "no insert path: an unknown id is `false`, never a row"
    );

    db.drop_db().await;
}

/// MOD-43 M3 (P4): `liveness` over Postgres. A run queued for another box (`{"executor":
/// "worker"}`) reads that box's own check-in once its worker beats. A step running there reads
/// the newest `stored_at` among its 64 highest `seq`s: a later row with no stamp (`NULL`, as a
/// row from before migration 0048 reads) does not hide it while it is inside that window, and
/// once 64 later rows push it out the step reads none. A snapshot whose `phases` is not an array,
/// or whose deadline is not a whole number in `u32` (`1e20`, `1.5`, `-1`), reads no deadline
/// instead of failing (P-FC 2).
#[tokio::test(flavor = "multi_thread")]
async fn liveness_reads_another_boxs_check_in_and_a_remote_steps_stored_event() {
    use htui_core::model::{Executor, WaitBox};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                          settings) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0', $2)",
    )
    .bind(other.as_uuid())
    .bind(serde_json::json!({ "executor": "worker" }))
    .execute(&db.pool)
    .await
    .expect("plant the worker box");
    let read = |item: ItemId| {
        let store = &db.store;
        async move { store.liveness(item).await.expect("the liveness read") }
    };

    // A run queued for the worker box: never seen, then its worker's beat.
    let waiting = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "queued for elsewhere"))
        .await
        .expect("the mint lands")
        .id;
    db.store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(waiting)
        })
        .await
        .expect("the run is queued");
    let unseen = WaitBox {
        box_id: other,
        hostname: "elsewhere".to_owned(),
        executor: Executor::Worker,
        executor_seen_at: None,
    };
    assert_eq!(
        read(waiting).await.runs[0].waits_on,
        unseen,
        "the worker box, never seen"
    );
    assert!(
        db.store
            .touch_box(other, &Executor::Worker)
            .await
            .expect("the beat reaches the server"),
        "the worker box has a row"
    );
    let seen: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT executor_seen_at FROM box WHERE id = $1")
            .bind(other.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the check-in");
    assert!(seen.is_some(), "the worker's own beat stamps its check-in");
    let after = read(waiting).await;
    assert_eq!(
        after.runs[0].waits_on,
        WaitBox {
            executor_seen_at: seen,
            ..unseen
        },
        "the queued run reads its box's check-in"
    );
    assert!(
        seen <= Some(after.at),
        "`at` is read after the stamp it shows"
    );

    // A step running on the worker box.
    let item = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "runs elsewhere"))
        .await
        .expect("the mint lands")
        .id;
    let run = db
        .store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(item)
        })
        .await
        .expect("the run is queued")
        .id;
    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(run, other, owner, Utc::now(), TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the worker box claims the run"
    );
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
        .expect("create the step")
        .id;
    assert!(
        db.store
            .transition_step(
                step,
                htui_core::model::StepStatus::Pending,
                htui_core::model::StepStatus::Running,
                Utc::now()
            )
            .await
            .expect("the move"),
        "pending -> running"
    );
    let stored = |seq: i32| SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "remote" }),
        raw: None,
        at: Utc::now(),
    };
    assert_eq!(
        db.store
            .append_events(StepFence::Lease(owner), &[stored(0)])
            .await
            .expect("the row lands"),
        1
    );
    let stamped: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT stored_at FROM session_event WHERE run_step_id = $1 AND seq = 0",
    )
    .bind(step.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the stamp");
    assert!(stamped.is_some(), "the column default stamps the insert");
    let unstamped = |from: i32, to: i32| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO session_event (run_step_id, seq, kind, role, payload, at, stored_at) \
                 SELECT $1, s, 'assistant_text', 'agent', '{}'::jsonb, now(), NULL \
                   FROM generate_series($2::int, $3::int) AS s",
            )
            .bind(step.as_uuid())
            .bind(from)
            .bind(to)
            .execute(&pool)
            .await
            .expect("insert rows with no stamp");
        }
    };
    let last_stored = || async {
        let read = read(item).await;
        assert_eq!(
            read.runs
                .iter()
                .map(|evidence| (evidence.run, evidence.steps.len()))
                .collect::<Vec<_>>(),
            vec![(run, 1)],
            "the running run and its running step"
        );
        read.runs[0].steps[0].last_stored_at
    };
    unstamped(1, 63).await;
    assert_eq!(
        last_stored().await,
        stamped,
        "seq 0 is still among the 64 highest: later unstamped rows do not hide it"
    );
    unstamped(64, 64).await;
    assert_eq!(
        last_stored().await,
        None,
        "64 later rows push seq 0 out of the window"
    );

    // The deadline: a whole number in `u32` at the step's position, else none, never an error.
    let snapshot = |phases: serde_json::Value| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "UPDATE run SET graph_snapshot = jsonb_set(graph_snapshot, '{phases}', $2) \
                 WHERE id = $1",
            )
            .bind(run.as_uuid())
            .bind(phases)
            .execute(&pool)
            .await
            .expect("plant the snapshot's phases");
        }
    };
    let deadline = || async { read(item).await.runs[0].steps[0].deadline_seconds };
    let phase = |deadline: serde_json::Value| {
        serde_json::json!([{ "position": 1, "deadline_seconds": 60 },
                           { "position": 0, "deadline_seconds": deadline }])
    };
    let cases = [
        (phase(serde_json::json!(600)), Some(600)),
        (phase(serde_json::json!(600.0)), Some(600)),
        (phase(serde_json::json!(0)), Some(0)),
        (phase(serde_json::json!(4_294_967_295_u64)), Some(u32::MAX)),
        (phase(serde_json::json!(4_294_967_296_u64)), None),
        (phase(serde_json::json!(1e20)), None),
        (phase(serde_json::json!(1.5)), None),
        (phase(serde_json::json!(-1)), None),
        (phase(serde_json::json!("600")), None),
        (phase(serde_json::Value::Null), None),
        (
            serde_json::json!([{ "position": 1, "deadline_seconds": 60 }]),
            None,
        ),
        (serde_json::json!("oops"), None),
        (
            serde_json::json!({ "position": 0, "deadline_seconds": 600 }),
            None,
        ),
        (
            serde_json::json!([[{ "position": 0, "deadline_seconds": 600 }]]),
            None,
        ),
        (
            serde_json::json!([{ "position": 0, "deadline_seconds": 1.5 },
                               { "position": 0, "deadline_seconds": 600 }]),
            None,
        ),
    ];
    for (phases, expected) in cases {
        let case = phases.to_string();
        snapshot(phases).await;
        assert_eq!(deadline().await, expected, "phases {case}");
    }
    for whole in [
        serde_json::json!("oops"),
        serde_json::json!([1, 2]),
        serde_json::Value::Null,
    ] {
        sqlx::query("UPDATE run SET graph_snapshot = $2 WHERE id = $1")
            .bind(run.as_uuid())
            .bind(&whole)
            .execute(&db.pool)
            .await
            .expect("plant the whole snapshot");
        assert_eq!(deadline().await, None, "snapshot {whole}");
    }

    db.drop_db().await;
}

/// MOD-2 milestone 9's five inherent prompt reads (blueprint B.13), against the fixture.
///
/// `prompt_template`, `skill`, `skill_version`, `skill_binding` and `box_tool` are the prompt
/// inputs `docs/ANA-9.md` §4.4 does **not** mirror, so these five never became `ReadStore`
/// methods and `Backend`'s offline arm refuses them (plan D109). What they cannot get from the
/// conformance suite they get here: the fixture's own rows, read through Postgres, compared
/// against the `MemStore` that the suite pins — which is only possible because `load_demo` now
/// inserts those four tables too (blueprint E-7).
#[tokio::test(flavor = "multi_thread")]
async fn inherent_prompt_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    // Ten names, one version each, ordered by `(name, version)` in byte order (ANA-5 §4.6).
    let templates = db
        .store
        .prompt_templates(ids::PROJECT_HTUI)
        .await
        .expect("prompt_templates must not fail");
    assert_eq!(
        templates.len(),
        10,
        "the fixture seeds one version of each of the ten default templates per project"
    );
    assert_eq!(
        templates,
        mem.prompt_templates(ids::PROJECT_HTUI)
            .await
            .expect("MemStore::prompt_templates"),
        "Postgres and the reference store answer the same rows in the same order"
    );
    assert!(
        templates
            .iter()
            .all(|row| row.project_id == ids::PROJECT_HTUI),
        "a project's templates and no other project's"
    );

    // `R-SKL-2`: the phase binding overrides the project binding of the same skill, **once**, at
    // the phase binding's pinned version and position.
    let project_level = db
        .store
        .bound_skills(ResolveScope::project(ids::PROJECT_HTUI, None))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        project_level
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(2), 1)],
        "with no phase the project bindings stand, ordered by (position, name bytes), and an \
         unpinned binding follows the latest version"
    );

    let phase_level = db
        .store
        .bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT),
        ))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        phase_level
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(1), 2)],
        "the `implement` phase pins rust-style at v1 and the collapse renders it once, at the \
         phase binding's position"
    );
    assert_eq!(
        phase_level
            .iter()
            .filter(|skill| skill.name == "rust-style")
            .count(),
        1,
        "a skill bound at both levels is rendered exactly once (R-SKL-2)"
    );
    assert_eq!(
        phase_level,
        mem.bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT)
        ))
        .await
        .expect("MemStore::bound_skills"),
        "the collapse is `BoundSkill::collapse` on both backends, bodies included"
    );

    // The box section: the probe's tools in name byte order, versions kept, `path` dropped.
    let profile = db
        .store
        .box_profile(db.store.this_box())
        .await
        .expect("box_profile must not fail")
        .expect("the fixture registers this box");
    assert_eq!(
        profile.tools,
        vec![
            ("cargo".to_owned(), "1.98.0".to_owned()),
            ("cmake".to_owned(), String::new()),
            ("git".to_owned(), "2.51.0".to_owned()),
            ("rustc".to_owned(), "1.98.0".to_owned()),
        ],
        "the fixture's four `box_tool` rows, name-byte-sorted, the version-less one kept"
    );
    assert_eq!(
        profile.more_tools, 0,
        "four tools is under the cap, so nothing is reported as dropped"
    );
    assert_eq!(
        profile,
        mem.box_profile(db.store.this_box())
            .await
            .expect("MemStore::box_profile")
            .expect("the fixture registers this box"),
        "the projection is `BoxProfile::project` on both backends"
    );
    assert!(
        db.store
            .box_profile(BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .is_none(),
        "an id nothing has is None, not a default profile"
    );

    // ANA-5 §9's ten `app_setting` defaults, as migration `0002` seeded them.
    let settings = db
        .store
        .app_settings()
        .await
        .expect("app_settings must not fail");
    for (key, expected) in [
        ("token_budget", 120_000_i64),
        ("prompt_upstream_hops", 2),
        ("max_skill_tokens", 20_000),
        ("excerpt_max_files", 12),
        ("excerpt_file_line_cap", 400),
        ("excerpt_head_lines", 200),
        ("excerpt_max_file_bytes", 524_288),
        ("excerpt_max_scan_files", 20_000),
        ("excerpt_provider_deadline_ms", 1_500),
    ] {
        assert_eq!(
            settings.get(key).and_then(serde_json::Value::as_i64),
            Some(expected),
            "app_setting.{key} is the ANA-5 §9 default the migration seeded"
        );
    }
    assert_eq!(
        settings
            .get("prompt_reserve_fraction")
            .and_then(serde_json::Value::as_f64),
        Some(0.10),
        "the tenth key is the one fractional default"
    );

    // `item_kind`, the read `{{item_kind}}` needs and §6.1 returns nowhere (blueprint E-6).
    let item = db
        .store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("item must not fail")
        .expect("the fixture holds FEAT-1");
    let kind = db
        .store
        .item_kind(item.kind_id)
        .await
        .expect("item_kind must not fail")
        .expect("every item's kind_id references a row");
    assert_eq!(
        (kind.prefix.as_str(), kind.name.as_str()),
        ("FEAT", "feature"),
        "the kind behind FEAT-1 is the one the key prefix names"
    );
    assert_eq!(
        Some(kind),
        mem.item_kind(item.kind_id)
            .await
            .expect("MemStore::item_kind"),
        "the two backends answer the same row"
    );

    db.drop_db().await;
}

/// D3's token is the migration's `BEFORE UPDATE` trigger's, and nothing a caller sends can become
/// one.
///
/// `store::conformance`'s `workspace_round_trip_and_cas` can say the token *advanced*; only SQL can
/// say **who advanced it**. Three claims Postgres alone can carry: the stamp a write leaves lies
/// strictly between two server-side `clock_timestamp()` readings taken around it, so it is the
/// server's clock rather than the client's; two writes in a row leave two distinct, strictly
/// increasing stamps; and an `updated_at` the caller puts in the row it hands to
/// `upsert_workspace_box_path` is discarded rather than stored - which is what "no write path may
/// set `updated_at` by hand" (`0001_init.sql:567`) means from the outside.
///
/// The App settings rung is included because its `UPDATE app_setting SET value = $2` names one
/// column and still moves the token: `app_setting` is in the trigger loop (`0001_init.sql:577`).
#[tokio::test(flavor = "multi_thread")]
async fn cas_tokens_advance_by_the_trigger_alone() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    /// The server's wall clock, read on a pooled connection of its own.
    async fn server_now(pool: &PgPool) -> DateTime<Utc> {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(pool)
            .await
            .expect("the server answers its own clock")
    }

    /// `CasOutcome::Applied`'s row, or a panic naming what came back instead.
    fn applied<T: std::fmt::Debug>(outcome: CasOutcome<T>) -> T {
        match outcome {
            CasOutcome::Applied(row) => row,
            CasOutcome::Stale(row) => panic!("expected Applied, got Stale({row:?})"),
        }
    }

    let created = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "trigger".to_owned(),
            name: "Trigger".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the create lands");

    let rename = |name: &str| WorkspacePatch {
        name: Some(name.to_owned()),
        ..WorkspacePatch::default()
    };

    let opened = server_now(&db.pool).await;
    let first = applied(
        db.store
            .update_workspace(created.id, created.updated_at, rename("First"))
            .await
            .expect("the first edit lands"),
    );
    let closed = server_now(&db.pool).await;

    assert!(
        first.updated_at > opened && first.updated_at < closed,
        "the token is the server's clock_timestamp(), taken while the statement ran: \
         {opened} < {} < {closed}",
        first.updated_at
    );
    assert_ne!(
        first.updated_at, created.updated_at,
        "the token the caller edited from is not the token it edits into"
    );

    let second = applied(
        db.store
            .update_workspace(first.id, first.updated_at, rename("Second"))
            .await
            .expect("the second edit lands"),
    );
    assert!(
        second.updated_at > first.updated_at,
        "two writes in a row leave two distinct tokens, so neither can be replayed"
    );

    // A caller that fills `updated_at` in the row it hands over is writing into a column the
    // trigger and the column default own; the year 2000 is there to be conspicuous if it landed.
    let caller_stamp =
        DateTime::<Utc>::from_timestamp(946_684_800, 0).expect("2000-01-01 is a date");
    let before_path = server_now(&db.pool).await;
    db.store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: second.id,
            box_id: ids::BOX,
            folder_path: "/srv/trigger".to_owned(),
            updated_at: caller_stamp,
        })
        .await
        .expect("the path insert lands");
    let stored = db
        .store
        .workspace_box_paths(second.id)
        .await
        .expect("the read-back")
        .pop()
        .expect("the row that was just written");
    assert!(
        stored.updated_at > before_path,
        "the caller's {caller_stamp} was discarded for the server's own stamp, got {}",
        stored.updated_at
    );

    let token = db
        .store
        .setting(SettingRung::App, SettingKey::TokenBudget)
        .await
        .expect("the App rung read")
        .expect("migration 0002 seeds token_budget");
    let opened = server_now(&db.pool).await;
    let written = applied(
        db.store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                serde_json::json!(90_000),
                Some(token.updated_at),
            )
            .await
            .expect("the App rung write lands"),
    );
    let closed = server_now(&db.pool).await;
    assert!(
        written.updated_at > opened && written.updated_at < closed,
        "`UPDATE app_setting SET value = $2` names one column and the trigger still moves the \
         token: {opened} < {} < {closed}",
        written.updated_at
    );

    db.drop_db().await;
}

/// The `Project` rung merges **one key** and touches **one other column**: the whole `project` row
/// is diffed as `jsonb` before and after, and only `settings` and `updated_at` may differ (D7, D8).
///
/// `store::conformance`'s `settings_project_rung_merges_keys` asserts per-key equality of the
/// settings document, because JSONB's own normalisation makes byte identity unassertable across
/// `MemStore` and `PgStore`; `store::mem`'s
/// `set_setting_project_rung_leaves_unknown_keys_byte_identical` is the memory half. This is the
/// Postgres half, and it can say two things neither of those can: that no **other column** of
/// `project` moved - `slug`, `name`, `secret_provider`, `created_by` and the rest - and that a
/// clear puts the document back to the same JSONB it found, which is byte identity on this side of
/// the seam.
///
/// The whole row rather than a chosen column list, for the reason
/// `set_step_prompt_writes_only_the_digest_and_the_record` gives: a column a later migration adds
/// is covered without anyone remembering to extend this.
#[tokio::test(flavor = "multi_thread")]
async fn set_setting_project_rung_changes_only_settings_and_updated_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = ids::PROJECT_HTUI;
    let rung = SettingRung::Project(id);

    /// The `project` row as a JSON object, so two of them can be diffed key by key.
    async fn row(pool: &PgPool, id: ProjectId) -> serde_json::Map<String, serde_json::Value> {
        let row = sqlx::query("SELECT to_jsonb(p) AS row FROM project p WHERE p.id = $1")
            .bind(id.as_uuid())
            .fetch_one(pool)
            .await
            .expect("the fixture project is there");
        match row.get::<serde_json::Value, _>("row") {
            serde_json::Value::Object(map) => map,
            other => panic!("to_jsonb of a row is an object, got {other}"),
        }
    }

    /// The `settings` column of such a row, which every fixture project seeds as an object.
    fn settings(row: &serde_json::Map<String, serde_json::Value>) -> &serde_json::Value {
        row.get("settings").expect("project.settings is a column")
    }

    let project = db
        .store
        .project(id)
        .await
        .expect("the project read")
        .expect("the fixture project");
    let before = row(&db.pool, id).await;
    assert!(
        settings(&before)
            .as_object()
            .is_some_and(|map| !map.is_empty()),
        "the fixture seeds keys this write must not disturb"
    );

    let written = match db
        .store
        .set_setting(
            rung,
            SettingKey::UpstreamHops,
            serde_json::json!(2),
            Some(project.updated_at),
        )
        .await
        .expect("the merge lands")
    {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("expected Applied, got Stale({row:?})"),
    };
    let after = row(&db.pool, id).await;

    let mut changed: Vec<&str> = before
        .keys()
        .chain(after.keys())
        .map(String::as_str)
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    assert_eq!(
        changed,
        vec!["settings", "updated_at"],
        "the one column D7 writes, plus the migration's `BEFORE UPDATE` trigger's own"
    );

    let before_keys = settings(&before).as_object().expect("an object").clone();
    let after_keys = settings(&after).as_object().expect("an object").clone();
    assert_eq!(
        after_keys.get("upstream_hops"),
        Some(&serde_json::json!(2)),
        "the project rung writes the key `resolve_hops` reads, not the App key (flag A)"
    );
    assert_eq!(
        after_keys.len(),
        before_keys.len() + 1,
        "one key was added and none was replaced"
    );
    for (key, value) in &before_keys {
        assert_eq!(
            after_keys.get(key),
            Some(value),
            "`{key}` survived the merge unchanged"
        );
    }

    db.store
        .clear_setting(rung, SettingKey::UpstreamHops, written.updated_at)
        .await
        .expect("the clear lands");
    let cleared = row(&db.pool, id).await;
    assert_eq!(
        settings(&cleared),
        settings(&before),
        "`settings - key` puts the document back to the JSONB it found, byte for byte"
    );

    db.drop_db().await;
}

/// Review M1: `delete_project` counts and deletes in one **snapshot**, not merely in one
/// transaction.
///
/// At `READ COMMITTED` every statement of a transaction takes its own snapshot and the counting
/// `SELECT` takes no row lock, so a child row committed between `project_reach`'s `count(*)` and
/// the `DELETE FROM project` is cascaded away without ever having been counted. That is PRD D13's
/// success metric - "the counts shown match what the cascade removes" - failing on the one
/// operation that destroys history, which is why it is worth a deterministic case rather than a
/// raced one.
///
/// Deterministic, and it does not need `delete_project` to pause anywhere: a second connection
/// inserts a `session_event` under one of the project's steps and **holds the transaction open**.
/// The count runs first and cannot see an uncommitted row, and the insert has taken a
/// `FOR KEY SHARE` lock on its `run_step` row, so the cascade blocks there until the commit -
/// which lands strictly between the count and the delete, every run.
///
/// Either answer is honest and the case accepts both: a report that names the extra row, or a
/// refusal that leaves the project standing. What it refuses is a report that is one short of what
/// the cascade took.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_committed_mid_delete_is_never_missing_from_the_count() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    /// How many `session_event` rows a project delete reaches, by `project_reach`'s own predicate.
    async fn events_of(pool: &PgPool, project: ProjectId) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM session_event e \
               JOIN run_step s ON s.id = e.run_step_id \
               JOIN run r ON r.id = s.run_id \
              WHERE r.project_id = $1 \
                 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1)",
        )
        .bind(project.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count session_event")
    }

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");

    let before = events_of(&db.pool, project).await;
    assert!(
        before > 0,
        "the fixture seeds the project events, so a short count has something to be short of"
    );

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO session_event (run_step_id, seq, kind, role, payload, at) \
         VALUES ($1, 2147483647, 'other', 'htui', '{}'::jsonb, now())",
    )
    .bind(step)
    .execute(&mut racer)
    .await
    .expect("the racing insert");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_project(project).await });
    // The counting statement is behind us and the cascade is parked on the `run_step` row lock.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Ok(reach) => {
            assert_eq!(
                events_of(&db.pool, project).await,
                0,
                "the cascade ran, so the project keeps no event"
            );
            assert_eq!(
                reach.session_events,
                u64::try_from(before + 1).expect("a count is not negative"),
                "the report names the row committed mid-delete: the counts shown are the counts \
                 the act took (PRD D13)"
            );
        }
        Err(err) => {
            assert!(
                db.store
                    .project(project)
                    .await
                    .expect("the project read")
                    .is_some(),
                "a refused delete took nothing, so the project stands: {err}"
            );
            assert_eq!(
                events_of(&db.pool, project).await,
                before + 1,
                "and so do its events, the racing one included"
            );
        }
    }

    db.drop_db().await;
}

/// Review L1: `command_run` cascades from `run_step` (`0001_init.sql:537-544`) and belongs in the
/// count.
///
/// Plan V11 pinned the cascade list and this table is not on it; nothing in the tree writes it yet,
/// so `store::conformance`'s case would report `0` and be right by accident for as long as that
/// holds. The row is therefore inserted here by hand - the only way to tell "counted and zero" from
/// "not counted at all" before MOD-16's queue exists.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_run_is_counted_and_taken_by_the_project_delete() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");

    sqlx::query(
        "INSERT INTO command_run (run_step_id, box_id, class, command, cwd) \
         VALUES ($1, $2, 'test', 'cargo test', '/srv/htui')",
    )
    .bind(step)
    .bind(ids::BOX.as_uuid())
    .execute(&db.pool)
    .await
    .expect("queue one command_run under the project");

    let reach = db
        .store
        .delete_reach(DeleteTarget::Project(project))
        .await
        .expect("the reach read")
        .expect("the fixture project has a reach");
    assert_eq!(
        reach.command_runs, 1,
        "the queued command is part of what the delete would take (review L1)"
    );

    let report = db
        .store
        .delete_project(project)
        .await
        .expect("the delete lands");
    assert_eq!(
        report.command_runs, 1,
        "and part of what it says it took (PRD D13)"
    );
    assert_eq!(
        common::count(&db.pool, "command_run").await,
        0,
        "the cascade from run_step took it, counted or not"
    );

    db.drop_db().await;
}

/// Review M3: the cascade is **measured**, not re-derived.
///
/// `store::conformance`'s `project_delete_takes_everything_and_says_so` compares `delete_reach`
/// with `delete_project` - two outputs of the same counting query - so a table missing from both
/// the counter and [`DeleteReach`](htui_core::store::DeleteReach) passes it unnoticed. That is how
/// `command_run` survived plan V11's own fact-check (review L1), and it is why this twin exists:
/// it never asks the counter what the cascade removed. It `count(*)`s every table of the chain
/// before and after and asserts the difference equals the report, field by field.
///
/// The fixture leaves five of those tables empty for this project - `repo`, `repo_box_path`,
/// `phase_agent`, `run_step_commit`, `command_run` - and `0 == 0` would pass for any of them, so
/// each is seeded with one row first. The rows go in through SQL rather than through the seam:
/// a case that measured `WriteStore` with `WriteStore` would be self-confirming in exactly the way
/// this one is written to stop being.
///
/// MOD-163's two memory tables are the exception (blueprint P-6): one entry and one amend go in
/// through the store, which is safe because the case still measures them with `count(*)`.
/// MOD-139's `run_plan` is seeded by SQL like the first five.
///
/// `workspace_box_path` is in the list and must **not** move: a project is not a workspace.
#[tokio::test(flavor = "multi_thread")]
async fn every_cascade_table_loses_exactly_what_the_report_names() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");
    let phase: uuid::Uuid = sqlx::query_scalar(
        "SELECT p.id FROM step_graph_phase p JOIN step_graph g ON g.id = p.graph_id \
          WHERE g.project_id = $1 ORDER BY p.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a phase");

    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) \
         VALUES ($1, 'measured', NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) RETURNING id",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("seed a repo");
    sqlx::query("INSERT INTO repo_box_path (repo_id, box_id, local_path) VALUES ($1, $2, '/src')")
        .bind(repo)
        .bind(ids::BOX.as_uuid())
        .execute(&db.pool)
        .await
        .expect("seed a repo_box_path");
    sqlx::query(
        "INSERT INTO phase_agent (phase_id, position, agent_id, model) VALUES ($1, 99, $2, 'm')",
    )
    .bind(phase)
    .bind(ids::AGENT_CLAUDE.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed a phase_agent");
    // The commit's repo is the **sibling** project's, and deliberately so: `run_step_commit.repo_id`
    // has no cascade (`0001_init.sql:503`), and Postgres runs that check while the `repo` row is
    // being cascaded away rather than at the end of the statement, so a project holding a commit
    // against one of its *own* repos cannot be deleted at all - a raw `23503` where PRD D13
    // promises a delete. Nothing in the tree writes `run_step_commit` yet, so the case is latent
    // and is reported rather than papered over here; this case is about the counting, and it takes
    // the one shape that isolates it.
    let sibling_repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) \
         VALUES ($1, 'sibling', NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) RETURNING id",
    )
    .bind(ids::PROJECT_AGY.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("seed the sibling project's repo");
    sqlx::query(
        "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash) VALUES ($1, $2, 'abc')",
    )
    .bind(step)
    .bind(sibling_repo)
    .execute(&db.pool)
    .await
    .expect("seed a run_step_commit");
    // `run_step_tree.repo_id` has no cascade either (`0003_orchestration.sql:94`), so it takes the
    // sibling project's repo for the reason spelled out above. Seeded rather than left at zero so
    // the `run_step_trees` entry below cannot pass on `0 == 0` (blueprint §3.9(b)).
    sqlx::query(
        "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
         VALUES ($1, $2, 'worktree', '/trees/abc', 'main', true)",
    )
    .bind(step)
    .bind(sibling_repo)
    .execute(&db.pool)
    .await
    .expect("seed a run_step_tree");
    sqlx::query(
        "INSERT INTO command_run (run_step_id, box_id, class, command, cwd) \
         VALUES ($1, $2, 'test', 'cargo test', '/src')",
    )
    .bind(step)
    .bind(ids::BOX.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed a command_run");
    // MOD-163 plan D8 (blueprint P-6): one memory entry with one amend, written through the store,
    // so `memory_entries` / `memory_revisions` below are 1 and 2 rather than `0 == 0`.
    let scrubber = MinimalScrubber::new([]);
    let entry = db
        .store
        .create_memory_entry(
            project,
            NewMemoryEntry {
                id: MemoryEntryId::new(),
                kind: MemoryKind::Fact,
                subject: MemorySubject::new("Cascade", &scrubber).expect("subject"),
                body: MemoryBody::new("A project delete takes its memory.", &scrubber)
                    .expect("body"),
                created_by: ids::USER,
                box_id: None,
            },
        )
        .await
        .expect("seed a memory entry");
    let amended = db
        .store
        .amend_memory_entry(
            entry.id,
            entry.version,
            MemoryPatch {
                author_id: ids::USER,
                ..MemoryPatch::default()
            },
        )
        .await
        .expect("amend the memory entry");
    assert!(
        matches!(amended, MemoryUpdate::Updated(ref head) if head.version == 2),
        "the re-confirming amend lands at version 2, got {amended:?}"
    );
    // MOD-139 plan D5: one plan revision on the fixture step, so `run_plans` below is 1 rather than
    // `0 == 0`.
    sqlx::query(
        "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                               body, digest) \
         SELECT gen_random_uuid(), s.run_id, 0, s.id, 'parts', 0, '{}'::jsonb, 'sha256:measured' \
           FROM run_step s WHERE s.id = $1",
    )
    .bind(step)
    .execute(&db.pool)
    .await
    .expect("seed a run_plan");
    // MOD-150 M3 D8: one document link inside the project, so `document_links` below is 1 rather
    // than `0 == 0`.
    sqlx::query(
        "INSERT INTO item_artifact_link (from_item_id, kind, to_document_id) \
         SELECT d.item_id, 'relates', d.id FROM document d \
          WHERE d.project_id = $1 AND d.item_id IS NOT NULL ORDER BY d.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed an item_artifact_link");
    // MOD-149 plan D5: one nested child of `R-ENT-1`, so `requirement_child_counters` below is 1
    // rather than `0 == 0`.
    db.store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                id: RequirementId::new(),
                body: "A nested child goes with its parent.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: Some(ids::REQ_ENT_1),
            },
        )
        .await
        .expect("seed a nested requirement");

    /// Every table of PRD D13's chain, paired with the [`DeleteReach`] field that claims it.
    ///
    /// Thirty-three entries for thirty-three fields: a field added without an entry leaves the struct
    /// literal below incomplete and the crate does not compile. MOD-38's six requirement tables
    /// follow, in `DeleteReach` field order with MOD-149's `requirement_child_counter` after the
    /// key counter, then MOD-163's two memory tables (plan D8), and MOD-139's `run_plan` closes it.
    /// MOD-150 M3's `item_artifact_link` sits after `document`, as `document_links` does in
    /// `DeleteReach`.
    ///
    /// `TABLES` and `claimed` are zipped **positionally**, so a new name goes where its field sits
    /// in `DeleteReach` and never simply at the end: `run_step_trees` is struct index 16, between
    /// `run_step_commits` and `command_runs`, and appending it to both arrays would compile while
    /// comparing every later field against the wrong table (T1 audit A-3).
    const TABLES: [&str; 33] = [
        "workspace_project",
        "workspace_box_path",
        "item",
        "item_key_counter",
        "item_kind",
        "step_graph",
        "step_graph_phase",
        "phase_agent",
        "prompt_template",
        "repo",
        "repo_box_path",
        "toolbox_binding",
        "run",
        "run_step",
        "session_event",
        "run_step_commit",
        "run_step_tree",
        "command_run",
        "item_note",
        "item_revision",
        "item_link",
        "document",
        "item_artifact_link",
        "requirement_spec",
        "requirement_area",
        "requirement_key_counter",
        "requirement_child_counter",
        "requirement",
        "requirement_revision",
        "item_requirement",
        "memory_entry",
        "memory_entry_revision",
        "run_plan",
    ];

    let mut before = Vec::with_capacity(TABLES.len());
    for table in TABLES {
        before.push(common::count(&db.pool, table).await);
    }

    let report = db
        .store
        .delete_project(project)
        .await
        .expect("the delete lands");

    // Destructured rather than read through `report.field`, so a field added to `DeleteReach`
    // without a line here is a compile error rather than a silent gap - which is the whole
    // complaint this case answers.
    let DeleteReach {
        workspace_links,
        workspace_box_paths,
        items,
        item_key_counters,
        item_kinds,
        step_graphs,
        phases,
        phase_agents,
        prompt_templates,
        repos,
        repo_box_paths,
        skill_bindings,
        runs,
        run_steps,
        session_events,
        run_step_commits,
        run_step_trees,
        command_runs,
        notes,
        revisions,
        links,
        documents,
        document_links,
        requirement_specs,
        requirement_areas,
        requirement_key_counters,
        requirement_child_counters,
        requirements,
        requirement_revisions,
        item_requirements,
        memory_entries,
        memory_revisions,
        run_plans,
    } = report;
    let claimed: [u64; 33] = [
        workspace_links,
        workspace_box_paths,
        items,
        item_key_counters,
        item_kinds,
        step_graphs,
        phases,
        phase_agents,
        prompt_templates,
        repos,
        repo_box_paths,
        skill_bindings,
        runs,
        run_steps,
        session_events,
        run_step_commits,
        run_step_trees,
        command_runs,
        notes,
        revisions,
        links,
        documents,
        document_links,
        requirement_specs,
        requirement_areas,
        requirement_key_counters,
        requirement_child_counters,
        requirements,
        requirement_revisions,
        item_requirements,
        memory_entries,
        memory_revisions,
        run_plans,
    ];

    for ((table, was), says) in TABLES.into_iter().zip(before).zip(claimed) {
        let now = common::count(&db.pool, table).await;
        let took = u64::try_from(was - now).expect("a cascade removes rows, it does not add them");
        assert_eq!(
            took, says,
            "`{table}` lost {took} rows and the report claims {says}: the counts shown are the \
             counts the act took, measured rather than re-counted (PRD D13, review M3)"
        );
    }
    assert_eq!(
        workspace_box_paths, 0,
        "a project is not a workspace, so no box path of one moves"
    );
    assert!(
        (
            phase_agents,
            run_step_commits,
            run_step_trees,
            command_runs,
            repo_box_paths,
            memory_entries,
            memory_revisions,
            run_plans,
            document_links,
            requirement_child_counters
        ) == (1, 1, 1, 1, 1, 1, 2, 1, 1, 1),
        "the eleven seeded tables are non-zero, so none of them passed on `0 == 0`"
    );

    db.drop_db().await;
}

/// A [`MemorySubject`] for the MOD-163 cases; the fixtures hold no secret.
fn memory_subject(raw: &str) -> MemorySubject {
    MemorySubject::new(raw, &MinimalScrubber::new([])).expect("plain memory subject")
}

/// A [`MemoryBody`] for the MOD-163 cases; the fixtures hold no secret.
fn memory_body(raw: &str) -> MemoryBody {
    MemoryBody::new(raw, &MinimalScrubber::new([])).expect("plain memory body")
}

/// A [`NewMemoryEntry`] by [`ids::USER`] with no box, for the MOD-163 cases.
fn new_memory(subject: &str) -> NewMemoryEntry {
    NewMemoryEntry {
        id: MemoryEntryId::new(),
        kind: MemoryKind::Fact,
        subject: memory_subject(subject),
        body: memory_body("body"),
        created_by: ids::USER,
        box_id: None,
    }
}

/// MOD-163 plan D4 (blueprint P-4, T3.4): Postgres's `23505` names only the folded key, so
/// `PgStore` rolls back and reads the live holder. A clash on create or on an amend's subject
/// names the holder's stored subject and id, and leaves nothing written; the primary key's
/// `23505` is the duplicate id; an unknown project is `NotFound`. Once the holder is retired its
/// subject is free, and another project never clashes. `pg_conformance` holds the
/// backend-neutral cases; this one pins the Postgres-only mapping.
#[tokio::test]
async fn pg_memory_refusals_name_the_live_holder() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;
    let holder = db
        .store
        .create_memory_entry(project, new_memory("Foo"))
        .await
        .expect("create 'Foo'");
    assert_eq!(
        (holder.version, holder.confirmed_at, holder.superseded_by),
        (1, holder.created_at, None),
        "a create is version 1, confirmed when it was created, superseded by nothing"
    );
    assert_eq!(holder.updated_at, holder.created_at);

    let refused = db
        .store
        .create_memory_entry(project, new_memory("FOO"))
        .await
        .expect_err("a second live 'foo' is refused");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(memory_subject_taken("Foo", holder.id)),
        "the refusal names the holder's stored subject and id"
    );

    let mut twin = new_memory("Bar");
    twin.id = holder.id;
    let refused = db
        .store
        .create_memory_entry(project, twin)
        .await
        .expect_err("a duplicate id is refused");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(already_exists("memory_entry", holder.id))
    );

    let refused = db
        .store
        .create_memory_entry(ProjectId::new(), new_memory("Baz"))
        .await
        .expect_err("an unknown project is refused");
    assert!(
        matches!(
            refused,
            htui_core::store::StoreError::NotFound {
                entity: "project",
                ..
            }
        ),
        "got {refused:?}"
    );

    let bar = db
        .store
        .create_memory_entry(project, new_memory("Bar"))
        .await
        .expect("create 'Bar'");
    let refused = db
        .store
        .amend_memory_entry(
            bar.id,
            1,
            MemoryPatch {
                subject: Some(memory_subject("foo")),
                author_id: ids::USER,
                ..MemoryPatch::default()
            },
        )
        .await
        .expect_err("an amend onto a taken subject is refused");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(memory_subject_taken("Foo", holder.id))
    );
    assert_eq!(
        db.store
            .memory_revisions(bar.id)
            .await
            .expect("read revisions")
            .map(|history| history.len()),
        Some(1),
        "the refused amend wrote no revision"
    );

    let retired = db
        .store
        .retire_memory_entry(holder.id, 1, ids::USER, Some(ids::BOX))
        .await
        .expect("retire 'Foo'");
    let MemoryUpdate::Updated(retired) = retired else {
        panic!("retire diverged: {retired:?}");
    };
    assert_eq!(
        (retired.state, retired.version, retired.confirmed_at),
        (MemoryState::Retired, 2, holder.confirmed_at),
        "retire moves the state and the version, not confirmed_at"
    );
    let refused = db
        .store
        .retire_memory_entry(holder.id, 2, ids::USER, None)
        .await
        .expect_err("a second retire is refused");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(memory_entry_closed(
            holder.id,
            MemoryState::Retired
        ))
    );

    let MemoryUpdate::Updated(amended) = db
        .store
        .amend_memory_entry(
            bar.id,
            1,
            MemoryPatch {
                kind: Some(MemoryKind::Gotcha),
                subject: Some(memory_subject("foo")),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                ..MemoryPatch::default()
            },
        )
        .await
        .expect("the freed subject can be taken")
    else {
        panic!("amend diverged");
    };
    assert_eq!(
        (
            amended.kind,
            amended.subject.as_str(),
            amended.body.as_str(),
            amended.version
        ),
        (MemoryKind::Gotcha, "foo", "body", 2)
    );
    assert!(
        amended.confirmed_at > bar.confirmed_at,
        "an amend re-stamps confirmed_at"
    );
    db.store
        .create_memory_entry(ids::PROJECT_AGY, new_memory("FOO"))
        .await
        .expect("another project's 'FOO' never clashes");

    let history = db
        .store
        .memory_revisions(bar.id)
        .await
        .expect("read revisions")
        .expect("Postgres holds every revision");
    assert_eq!(
        history
            .iter()
            .map(|r| (r.version, r.reason.as_str(), r.subject.as_str(), r.box_id))
            .collect::<Vec<_>>(),
        vec![
            (1, "created", "Bar", None),
            (2, "amended", "foo", Some(ids::BOX))
        ]
    );
    assert_eq!(
        db.store
            .memory_revisions(MemoryEntryId::new())
            .await
            .expect("read revisions"),
        Some(vec![]),
        "an unknown id is an empty history"
    );

    let live = db
        .store
        .memory_entries(
            project,
            Some(vec![MemoryState::Active, MemoryState::Suspect]),
        )
        .await
        .expect("list live")
        .expect("Postgres lists memory");
    assert_eq!(
        live.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![bar.id],
        "the state filter keeps live entries only"
    );
    let all = db
        .store
        .memory_entries(project, None)
        .await
        .expect("list all")
        .expect("Postgres lists memory");
    assert_eq!(
        all.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![bar.id, holder.id],
        "newest update first"
    );
    assert_eq!(
        db.store
            .memory_entries(project, Some(vec![]))
            .await
            .expect("list none"),
        Some(vec![]),
        "an empty state filter lists nothing"
    );

    db.drop_db().await;
}

/// MOD-163 plan D6 (blueprint P-2, T3.4): a supersede moves the old entry first and inserts its
/// successor second, in one transaction, so the successor may reuse the old subject. A stale
/// version is `Diverged` with the ancestor and nothing written; a closed old entry is refused; a
/// successor clashing with a third live entry rolls the whole supersede back and names that entry.
#[tokio::test]
async fn pg_memory_supersede_is_one_transaction() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;
    let old = db
        .store
        .create_memory_entry(project, new_memory("Foo"))
        .await
        .expect("create 'Foo'");
    let third = db
        .store
        .create_memory_entry(project, new_memory("Bar"))
        .await
        .expect("create 'Bar'");

    let refused = db
        .store
        .supersede_memory_entry(MemoryEntryId::new(), 1, new_memory("Baz"))
        .await
        .expect_err("an unknown old entry is refused");
    assert!(
        matches!(
            refused,
            htui_core::store::StoreError::NotFound {
                entity: "memory_entry",
                ..
            }
        ),
        "got {refused:?}"
    );

    let refused = db
        .store
        .supersede_memory_entry(old.id, 1, new_memory("bar"))
        .await
        .expect_err("a successor onto a third live entry's subject is refused");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(memory_subject_taken("Bar", third.id))
    );
    assert_eq!(
        db.store
            .memory_revisions(old.id)
            .await
            .expect("read revisions")
            .map(|history| history.len()),
        Some(1),
        "the refused supersede rolled the old entry's move back"
    );

    let stale = db
        .store
        .supersede_memory_entry(old.id, 7, new_memory("Baz"))
        .await;
    assert!(
        matches!(
            stale,
            Err(htui_core::store::StoreError::NotFound {
                entity: "memory_entry_revision",
                ..
            })
        ),
        "a token newer than the head names no revision, got {stale:?}"
    );

    let successor = new_memory(" foo ");
    let successor_id = successor.id;
    let MemorySupersede::Superseded { old: moved, new } = db
        .store
        .supersede_memory_entry(old.id, 1, successor)
        .await
        .expect("supersede 'Foo' with 'foo'")
    else {
        panic!("supersede diverged");
    };
    assert_eq!(
        (
            moved.state,
            moved.superseded_by,
            moved.version,
            moved.confirmed_at
        ),
        (
            MemoryState::Superseded,
            Some(successor_id),
            2,
            old.confirmed_at
        )
    );
    assert_eq!(
        (new.id, new.subject.as_str(), new.state, new.version),
        (successor_id, "foo", MemoryState::Active, 1)
    );
    let history = db
        .store
        .memory_revisions(old.id)
        .await
        .expect("read revisions")
        .expect("Postgres holds every revision");
    assert_eq!(
        history
            .iter()
            .map(|r| (r.version, r.reason.as_str(), r.state))
            .collect::<Vec<_>>(),
        vec![
            (1, "created", MemoryState::Active),
            (2, "superseded", MemoryState::Superseded)
        ]
    );

    let refused = db
        .store
        .supersede_memory_entry(old.id, 2, new_memory("Qux"))
        .await
        .expect_err("a superseded entry is closed");
    assert_eq!(
        refused,
        htui_core::store::StoreError::Constraint(memory_entry_closed(
            old.id,
            MemoryState::Superseded
        ))
    );

    let MemoryUpdate::Updated(_) = db
        .store
        .amend_memory_entry(
            third.id,
            1,
            MemoryPatch {
                author_id: ids::USER,
                ..MemoryPatch::default()
            },
        )
        .await
        .expect("re-confirm 'Bar'")
    else {
        panic!("amend diverged");
    };
    let MemorySupersede::Diverged { head, ancestor } = db
        .store
        .supersede_memory_entry(third.id, 1, new_memory("Qux"))
        .await
        .expect("a stale supersede is no error")
    else {
        panic!("a stale supersede must diverge");
    };
    assert_eq!(
        (head.version, ancestor.version, ancestor.reason.as_str()),
        (2, 1, "created")
    );
    assert_eq!(
        db.store
            .memory_entries(project, None)
            .await
            .expect("list")
            .map(|all| all.len()),
        Some(3),
        "the diverged supersede wrote nothing"
    );

    db.drop_db().await;
}

/// Review L2: a mint that lands while `delete_item_kind` is deciding must still get D6's sentence.
///
/// The two statements the delete used to be - `count(*)` the holders, then `DELETE` - are two
/// autocommit round trips, so an item minted between them is invisible to the count and present by
/// the time the `item.kind_id` foreign key is checked. PRD D6 asks the refusal to "name what holds
/// it" and what came back instead was the constraint name and Postgres's own wording.
///
/// Deterministic by the same device `a_child_committed_mid_delete_is_never_missing_from_the_count`
/// uses: the racing insert takes a `FOR KEY SHARE` lock on the `item_kind` row, so the delete
/// parks on it until the commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_racing_a_kind_delete_still_names_what_holds_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, created_by) \
         VALUES ($1, $2, $3, 1, 'raced in', $4)",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(kind.as_uuid())
    .bind(RACE_PREFIX)
    .bind(ids::USER.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing mint");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_item_kind(kind).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert!(
            text.contains("is held by 1 items"),
            "the refusal names what holds it (PRD D6), got `{text}`"
        ),
        other => panic!("a kind an item holds is Constraint, got {other:?}"),
    }
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM item_kind WHERE id = $1")
        .bind(kind.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the kind");
    assert_eq!(
        still_there, 1,
        "the refused delete removed nothing, so the item that holds it still has its kind"
    );

    db.drop_db().await;
}

/// The fixture phase `name` of the `htui` `feature` graph.
async fn htui_feature_phase(store: &PgStore, name: &str) -> htui_core::model::StepGraphPhase {
    store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("read the feature graph's phases")
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("the feature graph has a `{name}` phase"))
}

/// MOD-26 milestone 2 D14 (I-9): a bind that commits while `delete_persona` waits on it is seen
/// by the guarded `DELETE`, so the deleter reads the "bound to" sentence, never a raw `23503`.
///
/// The racing `UPDATE` takes `FOR KEY SHARE` on the persona row through
/// `fk_step_graph_phase_persona`; the delete's `SELECT ... FOR UPDATE` parks on it until the
/// commit, the `a_mint_racing_a_kind_delete_still_names_what_holds_it` device.
#[tokio::test(flavor = "multi_thread")]
async fn a_bind_racing_a_persona_delete_still_names_the_phase() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bind");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_persona(reviewer).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            "persona `reviewer` is bound to 1 phase (`htui/feature/review`); clear it in \
             Settings \u{203a} Kinds first",
            "the refusal names the phase the racing bind wrote (I-9)"
        ),
        other => panic!("a persona a phase binds is Constraint, got {other:?}"),
    }
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(still_there, 1, "the refused delete removed nothing");

    db.drop_db().await;
}

/// MOD-26 milestone 2 D14: a bind that arrives while a persona delete holds the row waits behind
/// it and, once the delete commits, is refused with `references_no_row`'s sentence (the bind's
/// own `23503` mapping), never a raw foreign-key error.
#[tokio::test(flavor = "multi_thread")]
async fn a_bind_behind_a_persona_delete_gets_references_no_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let architect = ids::PERSONA_ARCHITECT;
    let plan = htui_feature_phase(&db.store, "plan").await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("DELETE FROM persona WHERE id = $1")
        .bind(architect.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing delete of an unbound persona");

    let store = db.store.clone();
    let binding = tokio::spawn(async move {
        store
            .update_phase(
                plan.id,
                plan.updated_at,
                htui_core::model::PhasePatch {
                    persona: Some(Some(architect)),
                    ..htui_core::model::PhasePatch::default()
                },
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match binding.await.expect("the bind task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            htui_core::store::references_no_row(
                "step_graph_phase.persona_id",
                architect,
                "persona"
            ),
            "the losing bind reads the store's sentence, never a raw 23503"
        ),
        other => panic!("a bind to a deleted persona is Constraint, got {other:?}"),
    }

    db.drop_db().await;
}

/// MOD-26 milestone 2 D14 (I-9): an unbind that commits after the guarded `DELETE` fired but
/// before the holders are read leaves nothing to name, so `delete_persona` deletes rather than
/// refusing with "bound to 0 phases ()".
///
/// The racer holds `ACCESS EXCLUSIVE` on `project` with its unbind uncommitted: the guard still
/// sees the bind, and the holders query (which joins `project`) parks on the lock until the unbind
/// commits, so its fresh `READ COMMITTED` snapshot sees no holder.
#[tokio::test(flavor = "multi_thread")]
async fn an_unbind_racing_a_persona_delete_lets_it_delete() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("bind reviewer to the review phase");

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN; LOCK TABLE project IN ACCESS EXCLUSIVE MODE")
        .execute(&mut racer)
        .await
        .expect("BEGIN and lock project on the racing connection");
    sqlx::query("UPDATE step_graph_phase SET persona_id = NULL WHERE id = $1")
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing unbind");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_persona(reviewer).await });

    // Commit only once the delete is parked on the `project` lock, i.e. past its guard.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let parked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND query LIKE '%JOIN project pr%'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if parked == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the delete never reached the holders query"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Ok(()) => {}
        other => panic!("a persona no phase binds any more is deleted, got {other:?}"),
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(left, 0, "the delete removed the persona");

    db.drop_db().await;
}

/// MOD-26 M2 R1 L-3: the guard-then-holders loop is bounded. A holder the guard sees but the
/// holders read cannot name - here a phase whose graph points at no project, which only a session
/// that skips the FK triggers can write - would spin it forever; after three passes it gives up
/// with a `Backend` error and deletes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_persona_delete_gives_up_after_three_passes() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("bind reviewer to the review phase");
    let mut skipper = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql(
        "SET session_replication_role = replica; \
         UPDATE step_graph SET project_id = gen_random_uuid() \
          WHERE id = (SELECT graph_id FROM step_graph_phase WHERE persona_id IS NOT NULL LIMIT 1)",
    )
    .execute(&mut skipper)
    .await
    .expect("orphan the holder's graph past its FK");
    skipper.close().await.expect("close the second connection");

    let deleted = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        db.store.delete_persona(reviewer),
    )
    .await
    .expect("delete_persona ends rather than spinning");

    assert_eq!(
        deleted,
        Err(htui_core::store::StoreError::Backend(
            "delete_persona: holders kept changing".to_owned()
        ))
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(left, 1, "nothing was deleted");

    db.drop_db().await;
}

/// MOD-15 D4's template rows, which no `WriteStore` reader returns: ten per project, named by
/// `DEFAULT_TEMPLATES`, body `body_of(name)`, version 1, `created_by` the creator's.
///
/// The Postgres twin of `store::mem`'s test of the same name. `project_create_seeds_the_catalogue`
/// counts the ten through `delete_reach`; what it cannot see is the *content*, and on this backend
/// it also cannot see that `created_at` and `updated_at` are the server's - both default in one
/// statement, so an equal pair is what says the seeder bound neither.
#[tokio::test(flavor = "multi_thread")]
async fn seeded_templates_carry_the_shipped_bodies() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = db
        .store
        .create_project(fresh_project("seeded"))
        .await
        .expect("the create lands");

    // `step_graph_phase` has no `project_id`; its fifteen are the conformance case's (e).
    assert_eq!(
        rows_of(&db.pool, "prompt_template", project.id).await,
        10,
        "ten template rows on the table itself"
    );
    assert_eq!(rows_of(&db.pool, "step_graph", project.id).await, 5);
    assert_eq!(rows_of(&db.pool, "item_kind", project.id).await, 5);

    let rows = db
        .store
        .prompt_templates(project.id)
        .await
        .expect("the inherent reader answers");
    let mut expected: Vec<&str> = DEFAULT_TEMPLATES.iter().map(|(name, ..)| *name).collect();
    expected.sort_unstable();
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        expected,
        "ten rows, one per default template, in the reader's name-byte order"
    );
    for row in &rows {
        assert_eq!(
            Some(row.body.as_str()),
            body_of(&row.name),
            "`{}` body",
            row.name
        );
        assert_eq!(row.version, 1, "`{}` is version 1", row.name);
        assert_eq!(row.created_by, ids::USER, "`{}` is the creator's", row.name);
        assert_eq!(row.project_id, project.id);
        assert_eq!(
            row.created_at, row.updated_at,
            "`{}` untouched since the insert, both columns the server's",
            row.name
        );
    }

    db.drop_db().await;
}

/// MOD-15 D5 on the table itself: `item_key_counter` has no row for a project until its first
/// mint, and then exactly one, for the prefix that minted.
///
/// The Postgres twin of `store::mem`'s test of the same name. `FEAT-1` rather than `FEAT-2` is the
/// user-visible half and the conformance case pins it; the row count is what says the seeder never
/// took §7.1's `ON CONFLICT` path on its own.
#[tokio::test(flavor = "multi_thread")]
async fn seed_never_writes_a_counter_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = db
        .store
        .create_project(fresh_project("lazy"))
        .await
        .expect("the create lands");

    assert_eq!(
        rows_of(&db.pool, "item_key_counter", project.id).await,
        0,
        "no counter row of any prefix after the create"
    );
    assert_eq!(counter(&db.pool, project.id, "FEAT").await, None);

    let feat = db
        .store
        .item_kinds(project.id)
        .await
        .expect("kinds read")
        .into_iter()
        .find(|kind| kind.prefix == "FEAT")
        .expect("the seeded FEAT kind");
    let minted = db
        .store
        .mint_item(NewItem {
            project_id: project.id,
            kind_id: feat.id,
            ..race_item(feat.id, "first")
        })
        .await
        .expect("the first mint lands");
    assert_eq!(minted.key, "FEAT-1");
    assert_eq!(
        counter(&db.pool, project.id, "FEAT").await,
        Some(1),
        "the row exists only after the mint"
    );
    assert_eq!(
        rows_of(&db.pool, "item_key_counter", project.id).await,
        1,
        "and only for the prefix that minted"
    );

    db.drop_db().await;
}

/// PRD D12's third fact: the counter row of the **old** prefix survives a rename.
///
/// The Postgres twin of `store::mem`'s test of the same name.
/// `item_kind_round_trip_and_prefix_rules` pins the other two (old key text kept, `ANL-1` next) on
/// both stores; no trait reader sees `item_key_counter`, so this one is per backend. It runs on
/// the fixture's `htui` project, whose `ANA` counter stands at 2.
#[tokio::test(flavor = "multi_thread")]
async fn renamed_prefix_leaves_the_old_counter_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;
    assert_eq!(
        counter(&db.pool, project, "ANA").await,
        Some(2),
        "the fixture minted ANA-1 and ANA-2"
    );

    let ana = db
        .store
        .item_kinds(project)
        .await
        .expect("kinds read")
        .into_iter()
        .find(|kind| kind.id == ids::KIND_HTUI_ANA)
        .expect("the fixture kind");
    let renamed = db
        .store
        .update_item_kind(
            ana.id,
            ana.updated_at,
            ItemKindPatch {
                prefix: Some("ANL".to_owned()),
                ..ItemKindPatch::default()
            },
        )
        .await
        .expect("the rename lands");
    assert!(matches!(renamed, CasOutcome::Applied(_)));
    assert_eq!(
        counter(&db.pool, project, "ANA").await,
        Some(2),
        "the old row is history, not garbage"
    );
    assert_eq!(
        counter(&db.pool, project, "ANL").await,
        None,
        "nothing minted under the new prefix yet"
    );

    let minted = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_ANA, "after the rename"))
        .await
        .expect("the mint lands");
    assert_eq!(minted.key, "ANL-1");
    assert_eq!(counter(&db.pool, project, "ANL").await, Some(1));
    assert_eq!(counter(&db.pool, project, "ANA").await, Some(2), "still");

    db.drop_db().await;
}

/// `run_step_tree` rows go with their step when the run above them is deleted (ANA-2 §4.6).
///
/// The Postgres-only twin the `store::conformance` case
/// `trees_and_commits_round_trip` names: `MemStore` keeps its trees in a map it clears by hand, so
/// nothing in `htui-core` can show that `0003_orchestration.sql:93`'s
/// `REFERENCES run_step(id) ON DELETE CASCADE` is what actually takes them here. The delete is the
/// **run**, not the step, so both links of the chain - `run_step.run_id` from `0001_init.sql` and
/// `run_step_tree.run_step_id` from `0003` - are exercised at once.
///
/// `run_step_tree.repo_id` deliberately has **no** cascade (a tree outlives a repo rename, never a
/// step), so the repo is expected to stand afterwards; the case asserts that too, because a
/// cascade that reached it would be a silent data loss the conformance suite cannot see.
#[tokio::test(flavor = "multi_thread")]
async fn step_tree_rows_cascade_with_their_step() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "cascade".to_owned(),
            default_branch: Some("main".to_owned()),
            is_primary: false,
            remote_url: None,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the repo lands")
        .id;
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[RunStepTree {
                run_step_id: ids::STEP_R2_PRD,
                repo_id: repo,
                mode: Isolation::Worktree,
                path: "/srv/trees/prd".to_owned(),
                base_ref: "main".to_owned(),
                dirty: false,
                files_changed: None,
            }],
        )
        .await
        .expect("the tree row lands");

    /// How many `run_step_tree` rows hang off the fixture's `RUN_2`.
    async fn trees_of(pool: &PgPool, run: RunId) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM run_step_tree t \
               JOIN run_step s ON s.id = t.run_step_id WHERE s.run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count run_step_tree")
    }

    assert_eq!(
        trees_of(&db.pool, ids::RUN_2).await,
        1,
        "the writer wrote the row this case is about to lose"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(ids::RUN_2.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the run is deleted");

    assert_eq!(
        trees_of(&db.pool, ids::RUN_2).await,
        0,
        "the tree rows went with the run's steps (0003_orchestration.sql:93)"
    );
    assert_eq!(
        db.store
            .step_trees(ids::STEP_R2_PRD)
            .await
            .expect("the read stands"),
        Vec::new(),
        "and the reader agrees"
    );
    assert!(
        db.store
            .repos(ids::PROJECT_HTUI)
            .await
            .expect("the repo read")
            .iter()
            .any(|row| row.id == repo),
        "run_step_tree.repo_id has no cascade: the repo outlives the tree"
    );

    db.drop_db().await;
}

/// MOD-4 milestone 1's eleven inherent orchestration reads (blueprint §3.5, F-N), against the
/// fixture.
///
/// `phase_agent`, `agent_box`, `repo_box_path` and the whole `box` row are outside the mirrored
/// table list of `docs/ANA-9.md` §4.4, so these eleven never became `ReadStore` methods and
/// `Backend`'s offline arm refuses them (plan D1). The conformance suite reaches only the traits,
/// so this is the **only** thing in the tree that pins Postgres's answers against the `MemStore`
/// the suite pins — which is what makes them one seam rather than two implementations.
///
/// Three reads are compared against written rows, because the fixture has no `phase_agent`,
/// `agent_box` or `repo_box_path` row and equality on two empty vectors pins nothing.
/// `phase_agents` is no longer divergent (MOD-37 R-6): the same two rows go through
/// `create_phase_agents` on both stores, and `phase_agents` and `resolve_graph` answer them alike.
/// `agent_box` and `repo_box_path` are seeded on Postgres alone.
#[tokio::test(flavor = "multi_thread")]
async fn inherent_orchestration_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    // ---- step_graph, prompt_template, resolve_graph: the fixture's own rows -------------------
    assert_eq!(
        db.store
            .step_graph(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("step_graph must not fail"),
        mem.step_graph(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("MemStore::step_graph"),
        "one step_graph row, byte for byte"
    );
    assert_eq!(
        db.store
            .step_graph(htui_core::model::StepGraphId::new())
            .await
            .expect("an unknown graph is None, not an error"),
        None
    );

    let highest = db
        .store
        .prompt_template(ids::PROJECT_HTUI, "implement", None)
        .await
        .expect("prompt_template must not fail");
    assert_eq!(
        highest,
        mem.prompt_template(ids::PROJECT_HTUI, "implement", None)
            .await
            .expect("MemStore::prompt_template"),
        "the highest version of a name, on both backends"
    );
    let version = highest
        .as_ref()
        .expect("the fixture seeds `implement`")
        .version;
    assert_eq!(
        db.store
            .prompt_template(ids::PROJECT_HTUI, "implement", Some(version))
            .await
            .expect("the pin resolves"),
        highest,
        "a pin that names the highest version is the same row"
    );
    assert_eq!(
        db.store
            .prompt_template(ids::PROJECT_HTUI, "implement", Some(version + 99))
            .await
            .expect("an unhonourable pin is None, not an error"),
        None,
        "a pin that names no row does not fall back to the highest"
    );

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_1)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-1's kind has a default graph");
    assert_eq!(
        Some(&resolved),
        mem.resolve_graph(ids::HTUI_FEAT_1)
            .await
            .expect("MemStore::resolve_graph")
            .as_ref(),
        "the graph and its phases, in position order, on both backends"
    );
    assert!(
        resolved
            .phases
            .windows(2)
            .all(|pair| pair[0].phase.position < pair[1].phase.position),
        "phases are in `position` order"
    );
    assert_eq!(
        db.store
            .resolve_graph(ItemId::new())
            .await
            .expect("an unknown item is None, not an error"),
        None
    );

    // ---- box_row, active_runs_on_box, overlapping_runs, ready_items, missing_tags -------------
    assert_eq!(
        db.store
            .box_row(ids::BOX)
            .await
            .expect("box_row must not fail"),
        mem.box_row(ids::BOX).await.expect("MemStore::box_row"),
        "the whole box row, both tag lists and `settings` included"
    );
    let this_box = db
        .store
        .box_row(ids::BOX)
        .await
        .expect("box_row")
        .expect("the fixture's one box");
    assert_eq!(
        (
            this_box.probed_tags.as_slice(),
            this_box.declared_tags.as_slice()
        ),
        (
            ["rust", "msvc", "cmake"].map(str::to_owned).as_slice(),
            ["gpu"].map(str::to_owned).as_slice()
        ),
        "the two `Vec<String>` columns are adjacent in the struct and a transposed select list \
         would type-check (T1 audit A-5)"
    );

    assert_eq!(
        db.store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("active_runs_on_box must not fail"),
        mem.active_runs_on_box(ids::BOX)
            .await
            .expect("MemStore::active_runs_on_box"),
        "§4.7's slot count: `running` and `awaiting_approval`, never `queued`"
    );

    // Every fixture run has an empty `repo_scope` — the fixture has no `repo` row — so the
    // overlap read is given one by hand rather than asserted vacuously. `RUN_2` is `queued`,
    // which is active.
    let scoped = RepoId::new();
    let elsewhere = RepoId::new();
    assert_eq!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs must not fail"),
        mem.overlapping_runs(&[scoped])
            .await
            .expect("MemStore::overlapping_runs"),
        "with no run in the scope both backends answer the same nothing"
    );
    sqlx::query!(
        "UPDATE run SET repo_scope = $2::uuid[] WHERE id = $1",
        ids::RUN_2.as_uuid(),
        &[scoped.as_uuid()][..],
    )
    .execute(&db.pool)
    .await
    .expect("give the queued run a scope");
    assert_eq!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs")
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![ids::RUN_2],
        "an active run whose scope intersects is named"
    );
    assert!(
        db.store
            .overlapping_runs(&[elsewhere])
            .await
            .expect("overlapping_runs")
            .is_empty(),
        "a disjoint scope names nothing"
    );
    assert!(
        db.store
            .overlapping_runs(&[])
            .await
            .expect("an empty scope is not an error")
            .is_empty(),
        "an empty scope intersects nothing (hazard H-10)"
    );
    db.store
        .fail_run(ids::RUN_2, "no longer wanted", Utc::now())
        .await
        .expect("terminate the run");
    assert!(
        db.store
            .overlapping_runs(&[scoped])
            .await
            .expect("overlapping_runs")
            .is_empty(),
        "and a terminal run holds no scope at all"
    );

    let ready = db
        .store
        .ready_items(&scope, ids::BOX)
        .await
        .expect("ready_items must not fail");
    assert_eq!(
        ready,
        mem.ready_items(&scope, ids::BOX)
            .await
            .expect("MemStore::ready_items"),
        "§7.4's readiness and `R-ORCH-10`'s capability half agree on both backends"
    );
    assert!(
        ready.iter().all(|row| row
            .required_tags
            .iter()
            .all(|tag| this_box.probed_tags.contains(tag) || this_box.declared_tags.contains(tag))),
        "nothing this box cannot run is offered"
    );
    assert!(
        db.store
            .ready_items(&scope, BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .iter()
            .all(|row| row.required_tags.is_empty()),
        "a box with no row has no capabilities, so only untagged items are ready"
    );

    // `docker` is neither probed nor declared; `cmake` is probed and `gpu` declared.
    assert_eq!(
        db.store
            .missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("missing_tags must not fail"),
        mem.missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("MemStore::missing_tags"),
        "the tags this box cannot cover, in byte order"
    );
    assert_eq!(
        db.store
            .missing_tags(ids::HTUI_TOOL_1, ids::BOX)
            .await
            .expect("missing_tags"),
        vec!["docker".to_owned()],
        "and they are the right ones"
    );
    assert!(
        db.store
            .missing_tags(ids::HTUI_FEAT_1, ids::BOX)
            .await
            .expect("missing_tags")
            .is_empty(),
        "an item this box can take is missing nothing"
    );
    assert!(
        matches!(
            db.store.missing_tags(ItemId::new(), ids::BOX).await,
            Err(htui_core::store::StoreError::NotFound { entity: "item", .. })
        ),
        "an empty answer means `this box can take it`, so an unknown item cannot be spelled alike"
    );
    assert!(
        matches!(
            db.store.missing_tags(ids::HTUI_FEAT_1, BoxId::new()).await,
            Err(htui_core::store::StoreError::NotFound { entity: "box", .. })
        ),
        "nor an unknown box"
    );

    // ---- phase_agents, agent_boxes, repo_paths: written, because the fixture has no such row --
    let written = [
        (1, ids::AGENT_AGY, "opus"),
        (0, ids::AGENT_CLAUDE, "sonnet"),
    ]
    .map(|(position, agent_id, model)| htui_core::model::PhaseAgent {
        phase_id: ids::PHASE_HTUI_IMPLEMENT,
        position,
        agent_id,
        model: model.to_owned(),
    });
    db.store
        .create_phase_agents(ids::PHASE_HTUI_IMPLEMENT, &written)
        .await
        .expect("write two phase_agent rows out of position order");
    mem.create_phase_agents(ids::PHASE_HTUI_IMPLEMENT, &written)
        .await
        .expect("and the same two on MemStore");

    let candidates = db
        .store
        .phase_agents(ids::PHASE_HTUI_IMPLEMENT)
        .await
        .expect("phase_agents must not fail");
    assert_eq!(
        candidates
            .iter()
            .map(|row| (row.position, row.agent_id, row.model.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, ids::AGENT_CLAUDE, "sonnet"),
            (1, ids::AGENT_AGY, "opus")
        ],
        "candidates come back in `position` order, not insertion order"
    );
    assert_eq!(
        mem.phase_agents(ids::PHASE_HTUI_IMPLEMENT)
            .await
            .expect("MemStore::phase_agents"),
        candidates,
        "`MemStore` answers the same rows in the same order (MOD-37 R-6)"
    );
    let implement_agents = |graph: Option<htui_core::model::ResolvedGraph>| {
        graph
            .expect("the graph")
            .phases
            .into_iter()
            .find(|row| row.phase.id == ids::PHASE_HTUI_IMPLEMENT)
            .map(|row| row.agents)
    };
    let pg_resolved = implement_agents(
        db.store
            .resolve_graph(ids::HTUI_FEAT_1)
            .await
            .expect("resolve_graph"),
    );
    assert_eq!(
        pg_resolved.as_deref(),
        Some(&candidates[..]),
        "and `resolve_graph` carries the candidates it now has"
    );
    assert_eq!(
        implement_agents(
            mem.resolve_graph(ids::HTUI_FEAT_1)
                .await
                .expect("MemStore::resolve_graph")
        ),
        pg_resolved,
        "on both stores"
    );

    sqlx::query!(
        "INSERT INTO agent_box (agent_id, box_id, enabled, version, path) \
         VALUES ($1, $2, true, '1.2.3', '/usr/bin/claude')",
        ids::AGENT_CLAUDE.as_uuid(),
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("seed one agent_box row");
    let installed = db
        .store
        .agent_boxes(ids::BOX)
        .await
        .expect("agent_boxes must not fail");
    assert_eq!(
        installed
            .iter()
            .map(|row| (row.agent_id, row.enabled, row.version.as_deref()))
            .collect::<Vec<_>>(),
        vec![(ids::AGENT_CLAUDE, true, Some("1.2.3"))],
        "the box's own agent rows, and no other box's"
    );
    assert!(
        db.store
            .agent_boxes(BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .is_empty()
    );

    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create the repo the path hangs off")
        .id;
    sqlx::query!(
        "INSERT INTO repo_box_path (repo_id, box_id, local_path) VALUES ($1, $2, 'C:/src/core')",
        repo.as_uuid(),
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("seed one repo_box_path row");
    assert_eq!(
        db.store
            .repo_paths(ids::BOX)
            .await
            .expect("repo_paths must not fail")
            .iter()
            .map(|row| (row.repo_id, row.local_path.as_str()))
            .collect::<Vec<_>>(),
        vec![(repo, "C:/src/core")],
        "every checkout path on one box (`R-BOX-4`), the mirror image of `repo_box_path_rows`"
    );

    db.drop_db().await;
}

/// MOD-12 D4, ANA-2 criterion 22: `ready_items` is queue order on both stores,
/// `priority DESC, created_at, id`, and not the Backlog's key order.
///
/// The same three untagged FEATs (priorities 0, 1, 0) land on Postgres and on `MemStore::demo()`.
/// `HTUI_ANA_2` is priority 0 and older than every mint. The first priority-0 mint carries the
/// larger id, so on Postgres `created_at` alone puts it first; once the two share a `created_at`
/// the id puts it last. `MemStore` mints all three at one frozen instant, so its tie is the same
/// one and the two stores answer the same rows in the same order.
#[tokio::test(flavor = "multi_thread")]
async fn ready_items_order_by_priority_then_created_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem =
        htui_core::store::MemStore::demo().handle_at(Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS));
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let (low, high) = {
        let (a, b) = (ItemId::new(), ItemId::new());
        if a < b { (a, b) } else { (b, a) }
    };
    let feat = |id: ItemId, priority: i16| NewItem {
        id,
        priority,
        ..race_item(ids::KIND_HTUI_FEAT, "queue order")
    };
    let p1 = ItemId::new();
    for new in [feat(high, 0), feat(p1, 1), feat(low, 0)] {
        db.store
            .mint_item(new.clone())
            .await
            .expect("the Postgres mint lands");
        mem.mint_item(new).await.expect("the MemStore mint lands");
    }
    let ready = |rows: Vec<htui_core::model::ItemSummary>| -> Vec<ItemId> {
        rows.into_iter().map(|row| row.id).collect()
    };

    assert_eq!(
        ready(
            db.store
                .ready_items(&scope, ids::BOX)
                .await
                .expect("ready_items must not fail")
        ),
        [p1, ids::HTUI_ANA_2, high, low],
        "priority first, then `created_at`: the older priority-0 mint precedes the newer"
    );

    sqlx::query("UPDATE item SET created_at = $1 WHERE id = ANY($2)")
        .bind(Utc::now())
        .bind([high.as_uuid(), low.as_uuid()])
        .execute(&db.pool)
        .await
        .expect("tie the two priority-0 mints");
    let tied = ready(
        db.store
            .ready_items(&scope, ids::BOX)
            .await
            .expect("ready_items must not fail"),
    );
    assert_eq!(
        tied,
        [p1, ids::HTUI_ANA_2, low, high],
        "a `created_at` tie breaks by id, in uuid order"
    );
    assert_eq!(
        ready(
            mem.ready_items(&scope, ids::BOX)
                .await
                .expect("MemStore::ready_items")
        ),
        tied,
        "MemStore sorts as Postgres does"
    );

    db.drop_db().await;
}

/// `0003`'s `ck_run_graph_snapshot` is `NOT VALID`: it is checked for every new row and for no
/// row that was already there (ANA-2 §5.1, plan D7).
///
/// `run_create_moves_the_item` in the conformance suite delegates the column's own guard here,
/// because `MemStore` has no `CHECK` to show. Two halves: the constraint is still unvalidated in
/// the catalogue — which is what lets a database with pre-MOD-4 `graph` runs take the migration at
/// all — and a fresh `kind = 'graph'` row with no snapshot is refused by it.
#[tokio::test(flavor = "multi_thread")]
async fn ck_run_graph_snapshot_is_not_valid_for_old_rows_and_checked_for_new() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let validated = sqlx::query_scalar!(
        "SELECT convalidated FROM pg_constraint WHERE conname = 'ck_run_graph_snapshot'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("the constraint exists");
    assert!(
        !validated,
        "`NOT VALID` is the whole point: a validated constraint would have had to scan `run` on \
         upgrade and would have refused a database holding pre-MOD-4 `graph` runs"
    );

    // The fixture's own rows loaded under it, which is the "new row" path already exercised.
    let graph_runs = sqlx::query_scalar!(
        "SELECT COUNT(*) AS \"count!\" FROM run WHERE kind = 'graph' AND graph_snapshot IS NOT NULL",
    )
    .fetch_one(&db.pool)
    .await
    .expect("count the fixture's graph runs");
    assert!(
        graph_runs > 0,
        "the fixture carries graph runs and every one of them has a snapshot (D13)"
    );

    let refused = sqlx::query!(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at) \
         VALUES ($1, $2, NULL, 'graph', 'manual', 'queued', $3, NULL, $4, now())",
        RunId::new().as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        ids::BOX.as_uuid(),
        ids::USER.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect_err("a graph run with no snapshot is refused");
    assert_eq!(
        refused
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514"),
        "and refused by the `CHECK`, not by anything else: {refused}"
    );

    // The same insert as a `chat` run is accepted: the constraint is implication, not NOT NULL.
    sqlx::query!(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at) \
         VALUES ($1, $2, NULL, 'chat', 'manual', 'queued', $3, NULL, $4, now())",
        RunId::new().as_uuid(),
        ids::PROJECT_HTUI.as_uuid(),
        ids::BOX.as_uuid(),
        ids::USER.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("a chat run needs no snapshot");

    db.drop_db().await;
}

/// Plan D6: two writers arriving together at one `(item, kind)` get consecutive versions, never
/// the same one.
///
/// The conformance case `write_document_allocates_its_version` delegates this here: `MemStore`
/// holds a `RwLock` and cannot show it. What makes it hold on Postgres is the
/// `SELECT 1 FROM item ... FOR UPDATE` `write_document` takes before its
/// `COALESCE(MAX(version), 0) + 1` — the row the second writer would otherwise have to wait for
/// does not exist in `document` yet, so the parent is the only row both contend on. Without that
/// lock both statements read `MAX(version) = 2` and both write `3`.
#[tokio::test(flavor = "multi_thread")]
async fn document_versions_do_not_collide_under_contention() {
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

    let plan = |title: &str| htui_core::model::NewDocument {
        id: htui_core::model::DocumentId::new(),
        item_id: ids::HTUI_FEAT_1,
        kind: "plan".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    };

    let (one, two) = tokio::join!(
        left.write_document(plan("Left")),
        right.write_document(plan("Right")),
    );
    let mut versions = [
        one.expect("the first write must not fail").version,
        two.expect("the second write must not fail").version,
    ];
    versions.sort_unstable();
    assert_eq!(
        versions,
        [3, 4],
        "the fixture holds plan v1 and v2, so the two concurrent writers take 3 and 4 - never 3 \
         twice (plan D6)"
    );

    let stored = sqlx::query_scalar!(
        "SELECT version FROM document WHERE item_id = $1 AND kind = 'plan' ORDER BY version",
        ids::HTUI_FEAT_1.as_uuid(),
    )
    .fetch_all(&db.pool)
    .await
    .expect("read the versions back");
    assert_eq!(
        stored,
        vec![1, 2, 3, 4],
        "and the table agrees: no gap, no repeat"
    );

    db.drop_db().await;
}

/// MOD-144 Δ8 (Postgres only): "one live graph run per item" is `create_run`'s check under the
/// item's `FOR UPDATE`, backed by `uq_run_item_live`. Two creates for one item queued behind a
/// held item lock serialise on it: the first in line admits, the second reads the first's run
/// and is refused with `startable`'s sentence, and the item holds exactly one live graph run.
#[tokio::test(flavor = "multi_thread")]
async fn two_creates_racing_on_one_item_admit_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let mut holder = db.pool.begin().await.expect("begin the item holder");
    sqlx::query("SELECT 1 FROM item WHERE id = $1 FOR UPDATE")
        .bind(item.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the item row");
    let spawn_create = || {
        let store = db.store.clone();
        tokio::spawn(async move { store.create_run(race_run(item)).await })
    };
    let first = spawn_create();
    lock_waiters(&db.pool, 1).await;
    let second = spawn_create();
    lock_waiters(&db.pool, 2).await;
    holder.rollback().await.expect("release the item row");

    let first = first.await.expect("the first create task");
    let second = second.await.expect("the second create task");
    let admitted = first.expect("the first in line admits");
    match second {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            htui_core::store::not_startable("ANA-2", ItemState::Queued),
            "the second create names the item and the run the first one queued"
        ),
        other => panic!("the second create is refused by the live-run check, got {other:?}"),
    }
    let live: Vec<RunId> = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM run WHERE item_id = $1 AND kind = 'graph' \
            AND status IN ('queued','running','awaiting_approval','stopped')",
    )
    .bind(item.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the item's live graph runs")
    .into_iter()
    .map(RunId::from)
    .collect();
    assert_eq!(
        live,
        vec![admitted.id],
        "one live graph run, the admitted one"
    );

    db.drop_db().await;
}

/// MOD-144: `finish_run` moves the run only. Finishing `done`, `failed` or `cancelled` leaves
/// the item row byte-identical: its status, its `updated_at` (no write fired the trigger) and its
/// `closed_at` (only `close_out` stamps it). Read raw, so a store read cannot hide a write.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_a_run_never_writes_its_item() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let owner = uuid::Uuid::now_v7();
    let raw = async || -> (String, String, Option<String>) {
        sqlx::query_as("SELECT status, updated_at::text, closed_at::text FROM item WHERE id = $1")
            .bind(item.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the item row raw")
    };

    for (to, failure) in [
        (RunStatus::Done, None),
        (RunStatus::Failed, Some("boom")),
        (RunStatus::Cancelled, None),
    ] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("the item is open with no live run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(5))
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "the fixture box has a free slot"
        );
        let before = raw().await;
        db.store
            .finish_run(run, to, failure, Utc::now())
            .await
            .expect("the finish must not fail");
        assert_eq!(
            raw().await,
            before,
            "finishing a run `{to}` writes nothing to its item"
        );
        assert_eq!(before.0, "open", "the item stays `open` throughout");
    }

    db.drop_db().await;
}

/// R-ORCH-10's claim-time check (MOD-7 milestone 3, D80, D81) and MOD-58 plan D3: a run aimed at
/// another box is `NotClaimable` even when its item needs a tag the claiming box lacks, and the
/// refusal writes nothing. `claim_run` decides claimability before the tag check, so an armed tag
/// rule never gets a turn.
///
/// The second box is a real row, planted raw because no `WriteStore` method creates one (plan D1,
/// D2), and `create_run` needs it to exist for the run's `target_box_id` foreign key. The untyped
/// form keeps `.sqlx/` where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_tags_run_aimed_at_another_box_is_not_claimable() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second box");

    let item = db
        .store
        .mint_item(NewItem {
            required_tags: vec!["cuda".to_owned()],
            ..race_item(ids::KIND_HTUI_FEAT, "needs a GPU toolchain")
        })
        .await
        .expect("the mint lands")
        .id;
    // The tag rule has to be armed for this case to mean anything: without it the run would
    // answer `NotClaimable` for the same reason whether or not the rule is ordered first.
    assert_eq!(
        db.store
            .missing_tags(item, ids::BOX)
            .await
            .expect("the tags read back"),
        vec!["cuda".to_owned()],
        "the tag rule is armed: the claiming box probes rust/msvc/cmake and declares gpu"
    );

    let run = db
        .store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(item)
        })
        .await
        .expect("the run is queued");
    assert_eq!(
        run.target_box_id, other,
        "the run is aimed at the second box, so this cannot pass by aiming at `ids::BOX`"
    );

    let at = Utc::now();
    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(run.id, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::NotClaimable,
        "a run aimed at another box is not claimable, and that outranks the tag rule"
    );
    assert_eq!(
        db.store.run(run.id).await.expect("the run reads back"),
        Some(run.clone()),
        "the refusal wrote nothing to the run: not even the `MissingTags` failure row"
    );
    // `lease_owner` is a column the `Run` struct does not carry, so the row comparison above
    // cannot see it: the refused branch has to be pinned through the CAS it would have gone
    // through, which is `Ok(false)` when no lease owner matches.
    assert!(
        !db.store
            .refresh_lease(run.id, owner, TimeDelta::minutes(5))
            .await
            .expect("the lease refresh is answered"),
        "the refusal took no lease"
    );
    assert_eq!(
        db.store
            .item(item)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "the refusal wrote nothing to the item either: it is not blocked"
    );

    db.drop_db().await;
}

/// Blueprint D94: a run with no item has no tags to check, so the tag rule is never reached and
/// the claim is admitted. The tag query joins through `run.item_id`, so a `NULL` one finds no row
/// and `missing` stays empty.
///
/// The run is planted raw because `NewRun.item_id` is a non-optional `ItemId`, so `create_run`
/// cannot mint this shape (plan D4). `repo_scope` is written out as an explicit empty array rather
/// than left to the column's `'{}'` default, so a future migration moving that default cannot
/// change what this case plants. An empty scope shares no repo (hazard H-10), so the live-rows
/// query returns nothing and the claim cannot be refused for overlap - the tag rule is the only
/// rule left, and the tag rule is what this case says is never reached.
///
/// It leans on the fixture box being free: nothing is `running` on `ids::BOX` when the case
/// starts, so §4.7's slot rule admits the claim. The first slot is enough, but a fixture that
/// started a run on the box would answer `SlotFull` and blame the tag rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_no_item_is_never_refused_for_tags() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = RunId::new();
    let at = Utc::now();
    assert_eq!(
        db.store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("the slot count is answered"),
        0,
        "the precondition: the fixture box starts free, or this case would answer `SlotFull`"
    );
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         graph_snapshot, started_by, queued_at, repo_scope) \
         VALUES ($1, $2, NULL, 'graph', 'manual', 'queued', $3, '{}'::jsonb, $4, $5, '{}'::uuid[])",
    )
    .bind(id.as_uuid())
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(at)
    .execute(&db.pool)
    .await
    .expect("plant a queued run with no item");

    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(id, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "no item, no tags, no refusal: the tag rule is never reached"
    );
    let claimed = db
        .store
        .run(id)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(claimed.status, RunStatus::Running);
    assert_eq!(claimed.executing_box_id, Some(ids::BOX));
    assert_leased_for(
        "a_run_with_no_item_is_never_refused_for_tags",
        &claimed,
        TimeDelta::minutes(5),
        "the admitted claim wrote the lease its TTL asked for",
    );

    db.drop_db().await;
}

/// Plan D31's row against a real server: what `store::conformance`'s `verify_run_is_recorded`
/// asserts of both stores, plus the two things only Postgres can answer.
///
/// The first is `command_run.output`. ANA-2 §4.2 caps a verify's captured output at 64 KiB per
/// stream before it reaches the seam, so a row can carry ~128 KiB plus the command's own text.
/// `TEXT` has no declared limit and the column is not `VARCHAR(n)`, but that is a claim about the
/// DDL rather than about the round trip: a driver that truncated, re-encoded or normalised line
/// endings would pass every `MemStore` assertion and lose the tail of the one artefact a human
/// reads after a failed verify. So this writes 70 KiB - the cap plus slack - of text chosen to
/// exercise the encoder rather than the allocator, and compares it byte for byte.
///
/// The second is the ordering. `MemStore` sorts in Rust; Postgres sorts in the statement, and
/// `ORDER BY queued_at, id` over a `timestamptz` and a `uuid` is a different comparison from
/// `chrono`'s and `Uuid`'s. Three rows queued out of insertion order, two of them sharing a
/// `queued_at` to the microsecond, pin that the tiebreak is the `id` and not the heap.
#[tokio::test(flavor = "multi_thread")]
async fn command_run_round_trips_and_orders_by_queued_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);

    // 70 KiB: the 64 KiB tail cap plus slack, and not one repeated byte — a `TEXT` round trip that
    // survives 70 000 `a`s says less about the encoder than one that survives multi-byte
    // characters, embedded newlines and a NUL-adjacent control character.
    let output: String = "error: `λ` unresolved\r\n\ttest \u{1}line\n"
        .repeat(2_000)
        .chars()
        .take(70 * 1024)
        .collect();

    let base = NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "verify".to_owned(),
        command: "cargo test --all-features".to_owned(),
        cwd: "/srv/trees/prd/core".to_owned(),
        status: CommandRunStatus::Done,
        exit_code: Some(101),
        output: Some(output.clone()),
        queued_at: t0,
        started_at: Some(t0),
        finished_at: Some(t0 + TimeDelta::seconds(3)),
    };

    let written = db
        .store
        .record_command_run(base.clone())
        .await
        .expect("the row lands");
    assert_eq!(
        written.output.as_deref(),
        Some(output.as_str()),
        "the writer hands back exactly what it was given"
    );

    // Two more rows: one queued a second earlier, one sharing `queued_at` with the first. Written
    // last-first, so insertion order and `queued_at` order disagree.
    let earlier = NewCommandRun {
        id: CommandRunId::new(),
        status: CommandRunStatus::Failed,
        exit_code: None,
        output: Some("no `sh` on PATH".to_owned()),
        queued_at: t0 - TimeDelta::seconds(1),
        started_at: None,
        finished_at: None,
        ..base.clone()
    };
    db.store
        .record_command_run(earlier.clone())
        .await
        .expect("the earlier row lands");
    let tied = NewCommandRun {
        id: CommandRunId::new(),
        output: None,
        ..base.clone()
    };
    assert!(
        tied.id > base.id,
        "UUIDv7 ids are minted in order, so the tie must break towards the later row"
    );
    db.store
        .record_command_run(tied.clone())
        .await
        .expect("the tied row lands");

    let rows = db
        .store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect("the read");
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![earlier.id, base.id, tied.id],
        "`ORDER BY queued_at, id`: the earlier row first, then the tie broken by id"
    );
    assert_eq!(
        rows.get(1).and_then(|row| row.output.as_deref()),
        Some(output.as_str()),
        "and 70 KiB of `TEXT` comes back byte for byte"
    );
    assert_eq!(
        rows.first().map(|row| row.status),
        Some(CommandRunStatus::Failed),
        "the `status` column decodes through the `CHECK` list's text"
    );
    assert_eq!(
        rows.first().and_then(|row| row.exit_code),
        None,
        "a command that never ran has no exit code"
    );
    assert_eq!(
        rows.get(2).map(|row| row.queued_at),
        Some(t0),
        "the caller's instant survives the round trip at microsecond precision"
    );

    // An unknown box is the foreign key's refusal, not the step's.
    let no_box = db
        .store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            box_id: BoxId::new(),
            ..base.clone()
        })
        .await;
    assert!(
        matches!(&no_box, Err(htui_core::store::StoreError::Constraint(text)) if text.contains("command_run")),
        "an unknown box is a 23503 naming the table, got {no_box:?}"
    );
    let no_step = db
        .store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            run_step_id: StepId::new(),
            box_id: BoxId::new(),
            ..base.clone()
        })
        .await;
    assert!(
        matches!(
            no_step,
            Err(htui_core::store::StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "and the step is checked before the box, got {no_step:?}"
    );
    assert_eq!(
        common::count(&db.pool, "command_run").await,
        3,
        "neither refusal left a row behind — the insert is its own transaction"
    );

    db.drop_db().await;
}

/// Plan D33's column, read as a column rather than through the projection that carries it.
///
/// `store::conformance`'s `trees_and_commits_round_trip` asserts `run_step.isolation_path` through
/// `run_steps`, which is a `SELECT` this crate also owns: a batch that wrote the wrong path and a
/// projection that read the wrong column would agree with each other. This reads the column
/// directly, and it reads `updated_at` either side of the write - the one thing the seam cannot
/// show, because nothing sets it by hand. `trg_run_step_updated_at` (`0001_init.sql:574-580`) is
/// what has to move it, and the §4.4 cache cursor rides on its doing so.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_writes_the_primary_isolation_path() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let repo = async |name: &str, is_primary: bool| -> RepoId {
        db.store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                default_branch: Some("main".to_owned()),
                is_primary,
                remote_url: None,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo lands")
            .id
    };
    let core = repo("core", true).await;
    let docs = repo("docs", false).await;

    let column = async || -> (Option<String>, DateTime<Utc>) {
        let row = sqlx::query!(
            "SELECT isolation_path, updated_at FROM run_step WHERE id = $1",
            ids::STEP_R2_PRD.as_uuid(),
        )
        .fetch_one(&db.pool)
        .await
        .expect("the fixture step exists");
        (row.isolation_path, row.updated_at)
    };

    let (before, stamped_before) = column().await;
    assert_eq!(before, None, "nothing has written the column yet");

    let tree = |repo_id: RepoId, path: &str| RunStepTree {
        run_step_id: ids::STEP_R2_PRD,
        repo_id,
        mode: Isolation::Worktree,
        path: path.to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    // `docs` first, so batch order and the rule disagree.
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[
                tree(docs, "/srv/trees/prd/docs"),
                tree(core, "/srv/trees/prd/core"),
            ],
        )
        .await
        .expect("the two-row batch lands");

    let (after, stamped_after) = column().await;
    assert_eq!(
        after.as_deref(),
        Some("/srv/trees/prd/core"),
        "the primary repo's path is the step's, whatever order the batch listed"
    );
    assert!(
        stamped_after > stamped_before,
        "the `UPDATE` fired `trg_run_step_updated_at`, which is what the cache cursor rides on"
    );

    // A batch with no primary in it falls back to the lowest `repo_id`, which is a batch of one.
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[tree(docs, "/srv/trees/prd/docs")],
        )
        .await
        .expect("the one-row batch lands");
    assert_eq!(
        column().await.0.as_deref(),
        Some("/srv/trees/prd/docs"),
        "a batch with no primary chooses its lowest `repo_id`"
    );

    db.store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[])
        .await
        .expect("the empty batch is a check, not a write");
    assert_eq!(
        column().await.0.as_deref(),
        Some("/srv/trees/prd/docs"),
        "an empty batch names no tree, so it leaves the column alone"
    );

    db.drop_db().await;
}

/// MOD-40 blueprint B2: `a` claims the queued fixture run, then `b`'s take of its lease is written
/// in a transaction left open, standing in for a `take_lease` or `adopt_runs` whose commit has not
/// landed yet. The caller commits it once its racing write is seen waiting.
async fn an_uncommitted_take(
    db: &common::TestDb,
    a: uuid::Uuid,
    b: uuid::Uuid,
    now: DateTime<Utc>,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    assert_eq!(
        db.store
            .claim_run(ids::RUN_2, ids::BOX, a, now, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "A claims the queued fixture run"
    );
    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("UPDATE run SET lease_owner = $1 WHERE id = $2")
        .bind(b)
        .bind(ids::RUN_2.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("B's take, uncommitted");
    tx
}

/// Waits until a backend of this database waits on a lock, bounded, then checks `write` has not
/// answered: the proof that it is blocked on the take's row lock (`FOR SHARE`) and not merely
/// slow.
async fn wait_for_the_take<T>(db: &common::TestDb, write: &mut tokio::task::JoinHandle<T>) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the write never waited on the take's row lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut *write)
            .await
            .is_err(),
        "the write answered while the take was uncommitted"
    );
}

/// MOD-40 blueprint B2: a step write racing an uncommitted lease take waits for it, then answers
/// `Fenced`, and writes nothing.
///
/// Under `READ COMMITTED` a join reads `run` and does not lock it, so without the `FOR SHARE` in
/// the append's `lease` CTE the write would see the pre-take row and commit after the take. The
/// write must still be waiting on its row lock when checked, and must re-read the committed owner
/// once the take commits.
#[tokio::test(flavor = "multi_thread")]
async fn a_lease_take_committed_mid_write_fences_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let now = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let tx = an_uncommitted_take(&db, a, b, now).await;

    let store = db.store.clone();
    let row = SessionEvent {
        run_step_id: ids::STEP_R2_PRD,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "A, asleep through its lease" }),
        raw: None,
        at: now,
    };
    let mut handle =
        tokio::spawn(async move { store.append_events(StepFence::Lease(a), &[row]).await });
    wait_for_the_take(&db, &mut handle).await;

    tx.commit().await.expect("B's take commits");
    let answer = handle.await.expect("the write task must not panic");
    assert!(
        matches!(answer, Err(htui_core::store::StoreError::Fenced { step }) if step == ids::STEP_R2_PRD),
        "the write re-reads the committed owner and is fenced, got {answer:?}"
    );
    assert!(
        db.store
            .step_events(ids::STEP_R2_PRD)
            .await
            .expect("read must not fail")
            .is_none(),
        "the fenced write left no row"
    );

    db.drop_db().await;
}

/// MOD-40 blueprint B2, the settle's shape: `finish_step`'s fence is a locking CTE (`FOR NO KEY
/// UPDATE OF s FOR SHARE OF r`, MOD-77) rather than the append's `lease` CTE, and a take committed
/// while it waits fences it the same way. The step's settle columns are left as they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_lease_take_committed_mid_settle_fences_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let now = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let settle_columns = || async {
        sqlx::query_as::<_, (Option<DateTime<Utc>>, Option<i32>)>(
            "SELECT finished_at, verify_exit_code FROM run_step WHERE id = $1",
        )
        .bind(ids::STEP_R2_PRD.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the step's settle columns")
    };
    let before = settle_columns().await;
    let tx = an_uncommitted_take(&db, a, b, now).await;

    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: now,
    };
    let mut handle = tokio::spawn(async move {
        store
            .finish_step(StepFence::Lease(a), ids::STEP_R2_PRD, outcome)
            .await
    });
    wait_for_the_take(&db, &mut handle).await;

    tx.commit().await.expect("B's take commits");
    let answer = handle.await.expect("the settle task must not panic");
    assert!(
        matches!(answer, Err(htui_core::store::StoreError::Fenced { step }) if step == ids::STEP_R2_PRD),
        "the settle re-reads the committed owner and is fenced, got {answer:?}"
    );
    assert_eq!(
        settle_columns().await,
        before,
        "the fenced settle wrote nothing"
    );

    db.drop_db().await;
}

/// Replaces the fixture box's `box.settings` with `settings`, raw: nothing on `WriteStore` writes
/// an arbitrary key (MOD-41 blueprint F-37). The untyped form keeps `.sqlx/` where it is.
async fn plant_box_settings(pool: &PgPool, settings: &serde_json::Value) {
    sqlx::query("UPDATE box SET settings = $2 WHERE id = $1")
        .bind(ids::BOX.as_uuid())
        .bind(settings)
        .execute(pool)
        .await
        .expect("plant the box settings");
}

/// The fixture box as `PgStore` reads it.
async fn fixture_box_row(store: &PgStore) -> htui_core::model::BoxRow {
    store
        .box_row(ids::BOX)
        .await
        .expect("the box reads back")
        .expect("the fixture box exists")
}

/// A [`BoxEdit`](htui_core::model::BoxEdit) naming only the executor.
fn executor_edit(executor: htui_core::model::Executor) -> htui_core::model::BoxEdit {
    htui_core::model::BoxEdit {
        executor: Some(executor),
        ..htui_core::model::BoxEdit::default()
    }
}

/// MOD-41 plan D10: `edit_box`'s `jsonb_set` writes the `executor` key alone; every other key of
/// the blob, known or not, survives. The `MemStore` half is
/// `edit_box_keeps_every_other_settings_key_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn edit_box_keeps_every_other_settings_key() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    plant_box_settings(
        &db.pool,
        &serde_json::json!({"max_concurrent_items": 1, "command_limits": {"verify": 2}, "x": true}),
    )
    .await;
    let token = fixture_box_row(&db.store).await.edit_version;

    let written = db
        .store
        .edit_box(
            ids::BOX,
            token,
            executor_edit(htui_core::model::Executor::Worker),
        )
        .await
        .expect("the edit is answered");
    let CasOutcome::Applied(row) = written else {
        panic!("an executor edit on the current token applies, got {written:?}");
    };
    assert_eq!(
        row.settings,
        serde_json::json!({
            "max_concurrent_items": 1,
            "command_limits": {"verify": 2},
            "x": true,
            "executor": "worker",
        }),
        "all four keys are present"
    );
    assert_eq!(row.edit_version, token + 1, "the edit moves the token");
    assert_eq!(
        fixture_box_row(&db.store).await,
        row,
        "the applied row is what a read answers"
    );

    db.drop_db().await;
}

/// MOD-41 plan D10 (blueprint B-5): a blob that is not a JSON object cannot take the executor
/// key, which `jsonb_set` would answer with `22023`. The edit is
/// `Constraint(BOX_SETTINGS_NOT_AN_OBJECT)` and writes nothing, the token included; a quirks-only
/// edit on the same row still applies. The `MemStore` half is
/// `edit_box_refuses_a_non_object_settings_blob_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn edit_box_refuses_a_non_object_settings_blob() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_box_settings(&db.pool, &blob).await;
        let before = fixture_box_row(&db.store).await;

        let refused = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await;
        match refused {
            Err(htui_core::store::StoreError::Constraint(said)) => {
                assert_eq!(
                    said,
                    htui_core::store::traits::BOX_SETTINGS_NOT_AN_OBJECT,
                    "{blob}"
                )
            }
            other => panic!("{blob}: a non-object blob is a Constraint, got {other:?}"),
        }
        assert_eq!(
            fixture_box_row(&db.store).await,
            before,
            "{blob}: the refused edit wrote nothing, the token included"
        );

        let quirks = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                htui_core::model::BoxEdit {
                    quirks: Some("no executor named".to_owned()),
                    ..htui_core::model::BoxEdit::default()
                },
            )
            .await
            .expect("the edit is answered");
        let CasOutcome::Applied(row) = quirks else {
            panic!("{blob}: a quirks-only edit applies, got {quirks:?}");
        };
        assert_eq!(row.quirks, "no executor named", "{blob}");
        assert_eq!(row.settings, blob, "{blob}: the blob is left as it was");

        // Precedence (trait doc): `NotFound`, then `Stale`, before the blob's `Constraint`.
        let spent = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await;
        assert_eq!(
            spent,
            Ok(CasOutcome::Stale(row.clone())),
            "{blob}: a spent token is Stale before the non-object blob refuses"
        );
        let unknown = BoxId::new();
        match db
            .store
            .edit_box(
                unknown,
                row.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await
        {
            Err(htui_core::store::StoreError::NotFound { entity: "box", id }) => {
                assert_eq!(id, unknown.to_string(), "{blob}");
            }
            other => panic!("{blob}: an unknown box is NotFound, got {other:?}"),
        }
        assert_eq!(
            fixture_box_row(&db.store).await,
            row,
            "{blob}: neither refusal wrote anything"
        );
    }

    db.drop_db().await;
}

/// Plants `settings` as the htui project's whole `settings` blob, around every writer.
async fn plant_project_settings(pool: &PgPool, settings: &serde_json::Value) {
    sqlx::query("UPDATE project SET settings = $2 WHERE id = $1")
        .bind(ids::PROJECT_HTUI.as_uuid())
        .bind(settings)
        .execute(pool)
        .await
        .expect("plant the project settings");
}

/// MOD-12 M2 R1 L2: a key cannot be merged into a `project.settings` blob that is not a JSON
/// object. `settings || jsonb_build_object(..)` would turn a scalar or an array into an array and
/// answer `Applied` with a cap nothing reads; both writers of the merge (`set_queue_setting` and
/// `set_setting`'s project rung) refuse it with `MemStore`'s sentence and write nothing, the token
/// included. A spent token is still `Stale` first. The `MemStore` halves are
/// `clear_setting_refuses_a_project_settings_that_is_not_an_object` and
/// `set_queue_setting_refuses_a_project_settings_that_is_not_an_object`.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_merge_refuses_a_non_object_settings_blob() {
    use htui_core::model::QueueSetting;
    use htui_core::store::StoreError;
    use htui_core::store::traits::{QueueTarget, QueueToken, project_settings_not_an_object};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap = QueueSetting::PerTokenCapBatch;
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let hops = SettingKey::UpstreamHops;
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_project_settings(&db.pool, &blob).await;
        let read = db
            .store
            .queue_setting(target, cap)
            .await
            .expect("the read answers")
            .expect("the project exists");

        assert_eq!(
            db.store
                .set_queue_setting(target, cap, serde_json::json!(1_000), read.token)
                .await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                cap
            ))),
            "{blob}: the cap write is refused"
        );
        let QueueToken::Stamp(Some(token)) = read.token else {
            panic!(
                "{blob}: a project's token is its updated_at, got {:?}",
                read.token
            );
        };
        assert_eq!(
            db.store
                .set_setting(rung, hops, serde_json::json!(1), Some(token))
                .await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                hops
            ))),
            "{blob}: set_setting's project rung shares the statement and the refusal"
        );
        assert_eq!(
            db.store.queue_setting(target, cap).await.expect("read"),
            Some(read.clone()),
            "{blob}: neither refusal wrote anything, the token included"
        );
        let settings: serde_json::Value =
            sqlx::query_scalar("SELECT settings FROM project WHERE id = $1")
                .bind(ids::PROJECT_HTUI.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("the blob reads back");
        assert_eq!(settings, blob, "{blob}: the blob is left as it was");

        let spent = QueueToken::Stamp(Some(token - TimeDelta::seconds(1)));
        assert_eq!(
            db.store
                .set_queue_setting(target, cap, serde_json::json!(1_000), spent)
                .await,
            Ok(CasOutcome::Stale(read)),
            "{blob}: a spent token is Stale before the non-object blob refuses"
        );
    }

    db.drop_db().await;
}

/// MOD-12 M2 residual: the clearing writers share the merge's guard. `clear_setting`'s project
/// rung and `clear_queue_setting` refuse a non-object `project.settings` blob with `MemStore`'s
/// sentence and write nothing, the token included; a spent token is `Stale` first.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_clear_refuses_a_non_object_settings_blob() {
    use htui_core::model::QueueSetting;
    use htui_core::store::StoreError;
    use htui_core::store::traits::{QueueTarget, QueueToken, project_settings_not_an_object};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap = QueueSetting::PerTokenCapBatch;
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let hops = SettingKey::UpstreamHops;
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_project_settings(&db.pool, &blob).await;
        let read = db
            .store
            .queue_setting(target, cap)
            .await
            .expect("the read answers")
            .expect("the project exists");
        let QueueToken::Stamp(Some(token)) = read.token else {
            panic!(
                "{blob}: a project's token is its updated_at, got {:?}",
                read.token
            );
        };

        assert_eq!(
            db.store.clear_setting(rung, hops, token).await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                hops
            ))),
            "{blob}: clear_setting's project rung is refused"
        );
        assert_eq!(
            db.store.clear_queue_setting(target, cap, read.token).await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                cap
            ))),
            "{blob}: the cap clear is refused"
        );
        assert_eq!(
            db.store.queue_setting(target, cap).await.expect("read"),
            Some(read.clone()),
            "{blob}: neither refusal wrote anything, the token included"
        );
        let settings: serde_json::Value =
            sqlx::query_scalar("SELECT settings FROM project WHERE id = $1")
                .bind(ids::PROJECT_HTUI.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("the blob reads back");
        assert_eq!(settings, blob, "{blob}: the blob is left as it was");

        let spent = token - TimeDelta::seconds(1);
        let stale = db.store.clear_setting(rung, hops, spent).await;
        assert!(
            matches!(stale, Ok(CasOutcome::Stale(_))),
            "{blob}: a spent token is Stale before the blob refuses, got {stale:?}"
        );
        let stale = db
            .store
            .clear_queue_setting(target, cap, QueueToken::Stamp(Some(spent)))
            .await;
        assert_eq!(
            stale,
            Ok(CasOutcome::Stale(read)),
            "{blob}: the queue clear is Stale first too"
        );
    }

    db.drop_db().await;
}

/// MOD-41 plan D9: an executor this build does not know never fails `BoxSettings`' decode, so
/// `claim_run`'s admission still reads the box's `max_concurrent_items`: with one slot, the
/// second claim is `SlotFull`.
#[tokio::test(flavor = "multi_thread")]
async fn claim_run_honours_the_limit_beside_an_unknown_executor() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    plant_box_settings(
        &db.pool,
        &serde_json::json!({"executor": 7, "max_concurrent_items": 1}),
    )
    .await;
    // Empty `repo_scope` on both, so only the slot count can refuse (hazard H-10).
    let mut queued = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        queued.push(
            db.store
                .create_run(race_run(item))
                .await
                .expect("queue a graph run")
                .id,
        );
    }
    let [first, second] = queued[..] else {
        panic!("two runs were queued")
    };
    let at = Utc::now();
    let ttl = TimeDelta::minutes(5);
    assert_eq!(
        db.store
            .claim_run(first, ids::BOX, uuid::Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the first run takes the one slot"
    );
    assert_eq!(
        db.store
            .claim_run(second, ids::BOX, uuid::Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the unknown executor left `max_concurrent_items: 1` in force"
    );

    db.drop_db().await;
}

/// MOD-41 plan D11: `queued_runs_on_box` answers this box's `queued` runs alone, by
/// `(queued_at, id)`: not another box's queued run, not this box's running one. The `MemStore`
/// half is `queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order` in `store::mem`.
///
/// The second box is planted raw (no `WriteStore` method creates one), untyped so `.sqlx/` stays
/// where it is.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second box");

    // The fixture already queues a run on this box, stamped at the fixture's clock: it leads.
    let fixture = db
        .store
        .queued_runs_on_box(ids::BOX)
        .await
        .expect("the read is answered");
    let early = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    assert!(
        fixture.iter().all(|(_, at)| *at < early),
        "the fixture's queued runs predate this case's, got {fixture:?}"
    );
    let late = early + TimeDelta::seconds(1);
    let queue = |id: RunId, title: &'static str, target: BoxId, queued_at: DateTime<Utc>| {
        let store = &db.store;
        async move {
            let item = store
                .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    id,
                    target_box_id: target,
                    queued_at,
                    ..race_run(item)
                })
                .await
                .expect("the run is queued")
                .id
        }
    };
    // The tied pair is inserted larger id first, so heap order disagrees with `id` order and only
    // the `id` tie-break puts the smaller one first.
    let (first, second) = {
        let (a, b) = (RunId::new(), RunId::new());
        if a < b { (a, b) } else { (b, a) }
    };
    let running = queue(RunId::new(), "running on this box", ids::BOX, early).await;
    let last = queue(RunId::new(), "queued last", ids::BOX, late).await;
    queue(second, "queued first, tied, larger id", ids::BOX, early).await;
    queue(first, "queued first, tied, smaller id", ids::BOX, early).await;
    let _theirs = queue(RunId::new(), "queued on another box", other, early).await;
    assert_eq!(
        db.store
            .claim_run(
                running,
                ids::BOX,
                uuid::Uuid::now_v7(),
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "one run on this box is running, not queued"
    );

    let mut expected = fixture;
    expected.extend([(first, early), (second, early), (last, late)]);
    assert_eq!(
        db.store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered"),
        expected,
        "this box's queued runs, the fixture's then this case's three, by `(queued_at, id)`"
    );

    db.drop_db().await;
}

/// A docker target and a child box of the fixture machine bound to it, hostname `hostname`
/// (MOD-130 M3 T3): a box whose work the machine drives.
async fn child_box_of_the_fixture(store: &PgStore, hostname: &str) -> BoxId {
    let docker = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: format!("{hostname} docker"),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("the target is created");
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: hostname.to_owned(),
            target: docker.id,
        })
        .await
        .expect("the child box is attached");
    child
}

/// MOD-130 M3 T3 (D8, P5): `queued_runs_on_box` answers the queued runs `box_id` drives,
/// `COALESCE(executing_box_id, target_box_id)`: a child-box run the machine drives is the
/// machine's, not the child's; a run of another machine with no driver (MOD-43's shape) is that
/// machine's, not this one's; a local run is this box's. The `MemStore` half is
/// `queued_runs_on_box_lists_the_runs_this_box_drives` in `store::mem`.
///
/// The second machine is planted raw (no `WriteStore` method creates one), untyped so `.sqlx/`
/// stays where it is.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_lists_the_runs_this_box_drives() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second machine");
    let child = child_box_of_the_fixture(&db.store, "driven-child").await;

    let queue = |title: &'static str, target: BoxId, driver: Option<BoxId>| {
        let store = &db.store;
        async move {
            let item = store
                .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    target_box_id: target,
                    executing_box_id: driver,
                    ..race_run(item)
                })
                .await
                .expect("the run is queued")
                .id
        }
    };
    let driven = queue("driven here, works on the child", child, Some(ids::BOX)).await;
    let theirs = queue("another machine's, no driver", other, None).await;
    let local = queue("local to this box", ids::BOX, None).await;

    let listed = |box_id: BoxId| {
        let store = &db.store;
        async move {
            store
                .queued_runs_on_box(box_id)
                .await
                .expect("the read is answered")
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        }
    };
    let here = listed(ids::BOX).await;
    assert!(
        here.contains(&driven),
        "the machine drives the child-box run"
    );
    assert!(here.contains(&local), "a local run is this box's");
    assert!(
        !here.contains(&theirs),
        "another machine's run is not this box's"
    );
    assert_eq!(listed(child).await, [], "the child drives nothing");
    assert_eq!(
        listed(other).await,
        [theirs],
        "no driver: its target box drives it"
    );

    db.drop_db().await;
}

/// MOD-125 M2 D8: `queued_runs_on_box` leaves out the queued runs of a stopped workspace, keeps
/// a run without a workspace, and lists the held run again once the workspace resumes. The
/// `MemStore` half is `queued_runs_on_box_skips_a_stopped_workspaces_runs` in `store::mem`.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_skips_a_stopped_workspaces_runs() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "held".to_owned(),
            name: "Held".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    // The fixture already queues a run on this box (of another workspace): it leads.
    let fixture = db
        .store
        .queued_runs_on_box(ids::BOX)
        .await
        .expect("the read is answered");
    let early = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let late = early + TimeDelta::seconds(1);
    let mut queued = Vec::new();
    for (title, scoped, queued_at) in [
        ("queued in the workspace", Some(workspace), early),
        ("queued without a workspace", None, late),
    ] {
        let item = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
            .await
            .expect("the mint lands")
            .id;
        let run = db
            .store
            .create_run(NewRun {
                workspace_id: scoped,
                queued_at,
                ..race_run(item)
            })
            .await
            .expect("the run is queued")
            .id;
        queued.push((run, queued_at));
    }
    let [scoped, unscoped] = queued[..] else {
        panic!("two runs were queued")
    };
    let both = [fixture.clone(), vec![scoped, unscoped]].concat();
    let read = || async {
        db.store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered")
    };
    assert_eq!(
        read().await,
        both,
        "control: both runs are queued on the box"
    );

    db.store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, Utc::now())
        .await
        .expect("the stop is recorded");
    assert_eq!(
        read().await,
        [fixture.clone(), vec![unscoped]].concat(),
        "the stopped workspace's queued run is left out; the unscoped one stays"
    );

    assert!(
        db.store
            .resume_workspace(workspace)
            .await
            .expect("the resume is answered"),
        "the workspace resumes"
    );
    assert_eq!(
        read().await,
        both,
        "the held run is listed again after the resume"
    );

    db.drop_db().await;
}

// ------------------------------------------------------------------------------------------------
// MOD-42 (plan D1-D5, D12-D14, I-1, I-3, I-4; blueprint §4.3): the permission and control relay
// across two boxes of one database.
// ------------------------------------------------------------------------------------------------

/// The two options every relay row here offers.
fn relay_options() -> Vec<RelayOption> {
    vec![
        RelayOption {
            id: "allow".to_owned(),
            label: "Allow once".to_owned(),
            kind: RelayOptionKind::AllowOnce,
        },
        RelayOption {
            id: "reject".to_owned(),
            label: "Reject once".to_owned(),
            kind: RelayOptionKind::RejectOnce,
        },
    ]
}

/// A row of the fixture's `RUN_2` / `STEP_R2_PRD`, parked by `owner` in `session`.
fn relay_open(session: RelaySessionId, request_id: &str, owner: uuid::Uuid) -> OpenPermission {
    OpenPermission {
        id: PermissionId::new(),
        run_id: ids::RUN_2,
        run_step_id: ids::STEP_R2_PRD,
        session,
        request_id: request_id.to_owned(),
        tool_call_id: Some(format!("call-{request_id}")),
        summary: Some(format!("edit: {request_id}")),
        options: relay_options(),
        owner,
    }
}

/// A claims the fixture's queued `RUN_2` on `ids::BOX` for five minutes.
async fn relay_claim(db: &common::TestDb, a: uuid::Uuid) {
    assert_eq!(
        db.store
            .claim_run(ids::RUN_2, ids::BOX, a, Utc::now(), TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "A claims the queued fixture run"
    );
}

/// A second client of the same database: its own pool and its own `box.toml` under a temporary
/// root (never the real config root), so it registers a second box under the fixture user.
async fn second_box(db: &common::TestDb) -> (PgStore, tempfile::TempDir) {
    let root = tempfile::tempdir().expect("a temporary config root");
    let identity =
        htui_store::identity::load_or_mint(root.path()).expect("mint the second box.toml");
    let store = PgStore::connect(&db.url, &identity)
        .await
        .expect("the second box connects")
        .store;
    assert_ne!(
        store.this_box(),
        db.store.this_box(),
        "the second client is another box"
    );
    (store, root)
}

/// MOD-42 D3, D4, I-1: B answers a row A parked; only A applies it. B's answer writes nothing but
/// the row: no `session_event`, no lease move.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_box_answers_and_the_executor_applies() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let open = relay_open(RelaySessionId::new(), "r1", a);
    let id = db
        .store
        .open_permission(open)
        .await
        .expect("A parks the request");

    let view = b
        .relay_view(ids::HTUI_FEAT_3)
        .await
        .expect("B reads the item");
    assert_eq!(
        view.permissions.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![id],
        "B sees A's pending request"
    );

    let events_before = common::count(&db.pool, "session_event").await;
    let lease_before: (Option<uuid::Uuid>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT lease_owner, lease_expires_at FROM run WHERE id = $1")
            .bind(ids::RUN_2.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the lease");
    assert_eq!(
        b.answer_permission(id, "reject", b.this_user(), b.this_box())
            .await
            .expect("B's answer is answered"),
        AnswerOutcome::Answered,
        "B wins the compare-and-set"
    );
    assert_eq!(
        common::count(&db.pool, "session_event").await,
        events_before,
        "I-1: the answering box wrote no session_event"
    );
    let lease_after: (Option<uuid::Uuid>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT lease_owner, lease_expires_at FROM run WHERE id = $1")
            .bind(ids::RUN_2.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the lease");
    assert_eq!(
        lease_after, lease_before,
        "I-1: the answer never touches the lease"
    );

    assert_eq!(
        b.apply_permission(id, uuid::Uuid::now_v7())
            .await
            .expect("an apply by a stranger is answered"),
        None,
        "only the row's owner applies it"
    );
    let choice = db
        .store
        .apply_permission(id, a)
        .await
        .expect("A's apply is answered")
        .expect("A applies B's answer");
    assert_eq!(
        choice.option_id, "reject",
        "the applied choice is B's option"
    );

    let row = db
        .store
        .permission(id)
        .await
        .expect("the read is answered")
        .expect("the row exists");
    assert_eq!(row.status, PermissionStatus::Applied);
    assert_eq!(row.option_id.as_deref(), Some("reject"));
    assert_eq!(
        row.answered_box,
        Some(b.this_box()),
        "the answering box is B"
    );
    assert_eq!(row.answered_by, Some(b.this_user()));
    assert!(row.answered_at.is_some() && row.resolved_at.is_some());
    assert_eq!(
        common::count(&db.pool, "session_event").await,
        events_before,
        "the relay itself wrote no session_event"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-42 D3: once the parking process's lease lapses, or another owner took the run, an answer
/// from another box is refused `ExecutorGone` and the row stays `pending`.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_box_cannot_answer_after_adoption_or_expiry() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let session = RelaySessionId::new();
    let lapsed = db
        .store
        .open_permission(relay_open(session, "r1", a))
        .await
        .expect("A parks the first request");
    assert!(
        db.store
            .refresh_lease(ids::RUN_2, a, TimeDelta::zero())
            .await
            .expect("the refresh is answered"),
        "A's lease lapses, as a suspended holder's does"
    );
    assert_eq!(
        b.answer_permission(lapsed, "allow", b.this_user(), b.this_box())
            .await
            .expect("the answer is answered"),
        AnswerOutcome::Refused(AnswerRefusal::ExecutorGone),
        "a lapsed lease cannot be answered"
    );

    // The fence of `open_permission` is the owner only (B-9): A still names the run's owner.
    let adopted = db
        .store
        .open_permission(relay_open(session, "r2", a))
        .await
        .expect("A parks the second request under its lapsed lease");
    let x = uuid::Uuid::now_v7();
    assert!(
        db.store
            .take_lease(ids::RUN_2, ids::BOX, x, TimeDelta::minutes(5))
            .await
            .expect("the take is answered"),
        "X adopts the lapsed run"
    );
    assert_eq!(
        b.answer_permission(adopted, "allow", b.this_user(), b.this_box())
            .await
            .expect("the answer is answered"),
        AnswerOutcome::Refused(AnswerRefusal::ExecutorGone),
        "a row of an adopted run cannot be answered"
    );

    for id in [lapsed, adopted] {
        let row = db
            .store
            .permission(id)
            .await
            .expect("the read is answered")
            .expect("the row exists");
        assert_eq!(
            row.status,
            PermissionStatus::Pending,
            "a refusal writes nothing"
        );
        assert!(row.option_id.is_none() && row.answered_box.is_none());
    }
    assert!(
        b.relay_view(ids::HTUI_FEAT_3)
            .await
            .expect("the view is answered")
            .permissions
            .is_empty(),
        "neither row is live"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-42 I-3: two boxes answering one row at once, twenty times: exactly one `Answered` per
/// round, the other `Refused(Answered)`, and the row names the winner's option.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_answers_admit_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let session = RelaySessionId::new();
    for round in 0..20 {
        let id = db
            .store
            .open_permission(relay_open(session, &format!("r{round}"), a))
            .await
            .expect("A parks the request");
        let (left, right) = tokio::join!(
            db.store.answer_permission(id, "allow", ids::USER, ids::BOX),
            b.answer_permission(id, "reject", b.this_user(), b.this_box()),
        );
        let (left, right) = (left.expect("A's answer"), right.expect("B's answer"));
        let winner = match (left, right) {
            (AnswerOutcome::Answered, AnswerOutcome::Refused(AnswerRefusal::Answered)) => "allow",
            (AnswerOutcome::Refused(AnswerRefusal::Answered), AnswerOutcome::Answered) => "reject",
            other => panic!("round {round}: exactly one answer wins, got {other:?}"),
        };
        let row = db
            .store
            .permission(id)
            .await
            .expect("the read is answered")
            .expect("the row exists");
        assert_eq!(row.status, PermissionStatus::Answered, "round {round}");
        assert_eq!(
            row.option_id.as_deref(),
            Some(winner),
            "round {round}: the row keeps the winner's option"
        );
    }

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-42 D1, D12: two boxes requesting a cancel of one run at once insert one row; the other is
/// told which row is pending. Ten rounds, each resolved before the next.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_cancel_requests_insert_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    relay_claim(&db, uuid::Uuid::now_v7()).await;
    for round in 0..10 {
        let (left, right) = tokio::join!(
            db.store.request_cancel(ids::RUN_2, ids::USER, ids::BOX),
            b.request_cancel(ids::RUN_2, b.this_user(), b.this_box()),
        );
        let (left, right) = (left.expect("A's request"), right.expect("B's request"));
        let id = match (left, right) {
            (CancelRequest::Inserted(x), CancelRequest::AlreadyPending(y))
            | (CancelRequest::AlreadyPending(y), CancelRequest::Inserted(x))
                if x == y =>
            {
                x
            }
            other => panic!("round {round}: one insert, one already pending, got {other:?}"),
        };
        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM run_command WHERE run_id = $1 AND status = 'pending'",
        )
        .bind(ids::RUN_2.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the pending rows");
        assert_eq!(pending, 1, "round {round}: one pending row");
        assert!(
            db.store
                .resolve_command(id, RunCommandStatus::Applied, None)
                .await
                .expect("the resolve is answered"),
            "round {round}: the pending row resolves"
        );
    }
    assert_eq!(
        common::count(&db.pool, "run_command").await,
        10,
        "one row per round"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-42 I-4: every relay instant is the database's clock, between two `clock_timestamp()`
/// readings taken around the writes.
#[tokio::test(flavor = "multi_thread")]
async fn relay_times_are_the_databases() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let clock = || async {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(&db.pool)
            .await
            .expect("read the database clock")
    };
    let before = clock().await;
    let id = db
        .store
        .open_permission(relay_open(RelaySessionId::new(), "r1", a))
        .await
        .expect("open");
    assert_eq!(
        db.store
            .answer_permission(id, "allow", ids::USER, ids::BOX)
            .await
            .expect("answer"),
        AnswerOutcome::Answered
    );
    db.store
        .apply_permission(id, a)
        .await
        .expect("apply")
        .expect("applied");
    let CancelRequest::Inserted(command) = db
        .store
        .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
        .await
        .expect("request")
    else {
        panic!("a first cancel request inserts");
    };
    assert!(
        db.store
            .resolve_command(command, RunCommandStatus::Refused, Some("no".to_owned()))
            .await
            .expect("resolve")
    );
    let after = clock().await;

    let row = db
        .store
        .permission(id)
        .await
        .expect("read")
        .expect("the row exists");
    let (issued_at, resolved_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT issued_at, resolved_at FROM run_command WHERE id = $1")
            .bind(command.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the command");
    let stamps = [
        ("created_at", Some(row.created_at)),
        ("answered_at", row.answered_at),
        ("resolved_at", row.resolved_at),
        ("issued_at", Some(issued_at)),
        ("run_command.resolved_at", resolved_at),
    ];
    for (name, stamp) in stamps {
        let stamp = stamp.unwrap_or_else(|| panic!("{name} is set"));
        assert!(
            before <= stamp && stamp <= after,
            "{name} {stamp} lies between the database's {before} and {after}"
        );
    }
    assert!(
        row.created_at <= row.answered_at.expect("set")
            && row.answered_at <= row.resolved_at
            && issued_at <= resolved_at.expect("set"),
        "the database clock runs forward through the writes"
    );

    db.drop_db().await;
}

/// MOD-42 D1: both tables go with their run (`ON DELETE CASCADE`), which `delete_project` relies
/// on.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_project_holding_relay_rows_succeeds() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let session = RelaySessionId::new();
    let answered = db
        .store
        .open_permission(relay_open(session, "r1", a))
        .await
        .expect("open");
    db.store
        .answer_permission(answered, "allow", ids::USER, ids::BOX)
        .await
        .expect("answer");
    db.store
        .open_permission(relay_open(session, "r2", a))
        .await
        .expect("open a pending one");
    db.store
        .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
        .await
        .expect("request");
    assert_eq!(common::count(&db.pool, "step_permission").await, 2);
    assert_eq!(common::count(&db.pool, "run_command").await, 1);

    db.store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete takes the relay rows with its runs");
    assert_eq!(common::count(&db.pool, "step_permission").await, 0);
    assert_eq!(common::count(&db.pool, "run_command").await, 0);

    db.drop_db().await;
}

/// MOD-42 B-4 on Postgres: a pending cancel of a run that finished before its executor saw it is
/// still handed to its box (which refuses it with the status), and the Runs pane no longer lists
/// it.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_runs_pending_cancel_is_listed_for_its_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let CancelRequest::Inserted(command) = db
        .store
        .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
        .await
        .expect("request")
    else {
        panic!("a first cancel request inserts");
    };
    assert_eq!(
        db.store
            .relay_view(ids::HTUI_FEAT_3)
            .await
            .expect("view")
            .cancels,
        vec![ids::RUN_2],
        "a running run's pending cancel is shown"
    );
    let stranger = uuid::Uuid::now_v7();
    assert!(
        db.store
            .pending_commands(stranger, ids::BOX)
            .await
            .expect("poll")
            .is_empty(),
        "a live lease of another owner hides the command"
    );

    db.store
        .finish_run(ids::RUN_2, RunStatus::Done, None, Utc::now())
        .await
        .expect("the run finishes");
    let listed = db
        .store
        .pending_commands(stranger, ids::BOX)
        .await
        .expect("poll");
    assert_eq!(
        listed.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![command],
        "a terminal run's pending cancel is listed for its executing box"
    );
    assert!(
        db.store
            .pending_commands(stranger, BoxId::new())
            .await
            .expect("poll")
            .is_empty(),
        "and for no other box"
    );
    assert!(
        db.store
            .relay_view(ids::HTUI_FEAT_3)
            .await
            .expect("view")
            .cancels
            .is_empty(),
        "relay_view hides a terminal run's cancel"
    );

    db.drop_db().await;
}

/// MOD-42 B-7, the main thread's order: the actor is checked before the status, so an unknown
/// user or box is a `Constraint` on a row already answered and on a run already holding a pending
/// cancel, as in `MemStore` — never `Refused(Answered)` or `AlreadyPending`. An unknown row or run
/// is `NotFound` first. Nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_actor_is_refused_before_the_status() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let a = uuid::Uuid::now_v7();
    relay_claim(&db, a).await;
    let id = db
        .store
        .open_permission(relay_open(RelaySessionId::new(), "r1", a))
        .await
        .expect("open");
    assert_eq!(
        db.store
            .answer_permission(id, "allow", ids::USER, ids::BOX)
            .await
            .expect("answer"),
        AnswerOutcome::Answered
    );
    let constraint = |what: &str, got: Result<_, htui_core::store::StoreError>| {
        assert!(
            matches!(got, Err(htui_core::store::StoreError::Constraint(_))),
            "{what}: an unknown actor is a Constraint, got {got:?}"
        );
    };
    constraint(
        "answer by an unknown user",
        db.store
            .answer_permission(id, "reject", UserId::new(), ids::BOX)
            .await
            .map(|o| format!("{o:?}")),
    );
    constraint(
        "answer from an unknown box",
        db.store
            .answer_permission(id, "reject", ids::USER, BoxId::new())
            .await
            .map(|o| format!("{o:?}")),
    );
    let row = db
        .store
        .permission(id)
        .await
        .expect("read")
        .expect("the row exists");
    assert_eq!(
        row.option_id.as_deref(),
        Some("allow"),
        "the refusals wrote nothing"
    );
    assert_eq!(row.answered_box, Some(ids::BOX));
    assert!(
        matches!(
            db.store
                .answer_permission(PermissionId::new(), "allow", UserId::new(), BoxId::new())
                .await,
            Err(htui_core::store::StoreError::NotFound {
                entity: "step_permission",
                ..
            })
        ),
        "an unknown row is NotFound before the actor"
    );

    let CancelRequest::Inserted(command) = db
        .store
        .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
        .await
        .expect("request")
    else {
        panic!("a first cancel request inserts");
    };
    constraint(
        "cancel by an unknown user",
        db.store
            .request_cancel(ids::RUN_2, UserId::new(), ids::BOX)
            .await
            .map(|o| format!("{o:?}")),
    );
    constraint(
        "cancel from an unknown box",
        db.store
            .request_cancel(ids::RUN_2, ids::USER, BoxId::new())
            .await
            .map(|o| format!("{o:?}")),
    );
    assert!(
        matches!(
            db.store
                .request_cancel(RunId::new(), UserId::new(), BoxId::new())
                .await,
            Err(htui_core::store::StoreError::NotFound { entity: "run", .. })
        ),
        "an unknown run is NotFound before the actor"
    );
    assert_eq!(
        common::count(&db.pool, "run_command").await,
        1,
        "only the first request wrote a row"
    );
    assert_eq!(
        db.store
            .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
            .await
            .expect("request"),
        CancelRequest::AlreadyPending(command),
        "a known actor is told the pending row"
    );

    db.drop_db().await;
}

/// The `step_graph_phase` row at `position` 0 of the FEAT graph, bound to `persona` through
/// [`update_phase`](htui_core::store::WriteStore::update_phase) on `store`.
async fn bind_feat_first_phase<S: htui_core::store::WriteStore>(
    store: &S,
    persona: htui_core::model::PersonaId,
) -> htui_core::model::StepGraphPhase {
    let first = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("the FEAT graph's phases read")
        .into_iter()
        .next()
        .expect("the FEAT graph has phases");
    match store
        .update_phase(
            first.id,
            first.updated_at,
            htui_core::model::PhasePatch {
                persona: Some(Some(persona)),
                ..htui_core::model::PhasePatch::default()
            },
        )
        .await
        .expect("binding a fixture persona is a valid edit")
    {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("the token was read a statement ago, got Stale({row:?})"),
    }
}

/// MOD-26 plan D6 (blueprint B-14): `resolve_graph` is inherent on both stores, so the store
/// conformance suite cannot reach it. The same binding on Postgres and on `MemStore::demo()`
/// resolves to the same graph: the bound phase carries the `persona` row, byte for byte, and
/// every other phase carries none.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_carries_the_bound_persona_as_mem_store_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    let on_pg = bind_feat_first_phase(&db.store, ids::PERSONA_REVIEWER).await;
    let on_mem = bind_feat_first_phase(&mem, ids::PERSONA_REVIEWER).await;
    assert_eq!(
        (on_pg.id, on_pg.persona_id),
        (on_mem.id, on_mem.persona_id),
        "the same phase is bound to the same persona on both stores"
    );
    assert_eq!(on_pg.persona_id, Some(ids::PERSONA_REVIEWER));

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let reference = mem
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore::resolve_graph")
        .expect("FEAT-3's kind has a default graph");
    let personas = |graph: &htui_core::model::ResolvedGraph| {
        graph
            .phases
            .iter()
            .map(|row| (row.phase.persona_id, row.persona.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        personas(&resolved),
        personas(&reference),
        "phase.persona_id and ResolvedPhase.persona agree on both backends"
    );
    let reviewer = resolved.phases[0]
        .persona
        .as_ref()
        .expect("the bound phase carries its persona");
    assert_eq!(
        (reviewer.id, reviewer.name.as_str()),
        (ids::PERSONA_REVIEWER, "reviewer"),
        "the row the binding names"
    );
    assert!(
        resolved.phases[1..].iter().all(|row| row.persona.is_none()),
        "every other phase carries none"
    );

    db.drop_db().await;
}

/// MOD-138 D10, F7: PgStore's `resolve_graph` carries the graph's edges in `graph_edges` order,
/// the same rows `MemStore::demo()` answers, and each phase's `phase_part` rows, all read in one
/// `REPEATABLE READ` transaction.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_carries_edges_and_parts_as_mem_store_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let reference = mem
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore::resolve_graph")
        .expect("FEAT-3's kind has a default graph");
    let body = db
        .store
        .graph_body(resolved.graph.id)
        .await
        .expect("graph_body must not fail")
        .expect("the graph exists");
    assert!(!resolved.edges.is_empty(), "the seeded graph has edges");
    assert_eq!(
        resolved.edges, body.edges,
        "the edges as `graph_edges` reads them"
    );
    assert_eq!(
        resolved.edges, reference.edges,
        "PgStore and MemStore carry the same edges"
    );
    assert!(
        resolved.phases.iter().all(|row| row.parts.is_empty()),
        "no seeded phase divides"
    );

    // A part planted on one phase is carried on that phase alone.
    let phase = resolved.phases[1].phase.id;
    sqlx::query(
        "INSERT INTO phase_part (phase_id, position, key, title, owned_paths) \
         VALUES ($1, 0, 'api', 'The API', '{src/api}')",
    )
    .bind(phase.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant a phase_part");
    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    assert_eq!(
        resolved.phases[1].parts,
        vec![htui_core::model::PhasePart {
            phase_id: phase,
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: String::new(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }],
        "the planted part"
    );
    assert!(
        resolved
            .phases
            .iter()
            .enumerate()
            .all(|(at, row)| at == 1 || row.parts.is_empty()),
        "every other phase carries none"
    );

    db.drop_db().await;
}

/// MOD-26 plan D1, D5: `fk_step_graph_phase_persona` is `ON DELETE RESTRICT`, so a persona a
/// phase is bound to cannot vanish under the graph (milestone 1 has no delete; this is the raw
/// statement M2's delete will meet).
///
/// The SQLSTATE depends on the server: `23503` (*foreign key violation*) up to Postgres 17, `23001`
/// (*restrict violation*) from 18 on. Both are class `23`, which `map_sqlx` turns into
/// `StoreError::Constraint` either way.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_persona_cannot_be_deleted() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    bind_feat_first_phase(&db.store, ids::PERSONA_REVIEWER).await;

    let refused = sqlx::query("DELETE FROM persona WHERE id = $1")
        .bind(ids::PERSONA_REVIEWER.as_uuid())
        .execute(&db.pool)
        .await
        .expect_err("a bound persona is not deleted");
    let sqlx::Error::Database(error) = &refused else {
        panic!("a constraint refusal, got {refused:?}");
    };
    assert!(
        matches!(error.code().as_deref(), Some("23503" | "23001")),
        "a foreign key refusal, got {:?}",
        error.code()
    );
    assert_eq!(
        error.constraint(),
        Some("fk_step_graph_phase_persona"),
        "the foreign key refuses, by name"
    );
    let survivors: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(ids::PERSONA_REVIEWER.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the row");
    assert_eq!(survivors, 1, "the row survives");

    db.drop_db().await;
}

/// MOD-11 plan D13, R-12: `write_step_document` and `park_step` take their locks in one order,
/// step → run → item, so a step's document racing its own park never deadlocks (`40P01`).
///
/// `park_step` locks the step and its run `FOR UPDATE` (and, since MOD-144, writes no item); the
/// document write locks the step and its run `FOR SHARE`, locks the item `FOR UPDATE` and inserts
/// a row whose foreign key takes `FOR KEY SHARE` on the step. Fifty rounds, each on a fresh
/// running step of
/// one leased run, with the two writes on two independent pools (`admission_is_serialised_by_the_box_row_lock`'s
/// reason). Both always land — a park does not release the lease, so the fence still holds after
/// it — and every round ends in the one state both orders reach: the step and the run parked,
/// the item left `open` (its `needs you` is the run's), and the document stored under the step.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_document_racing_a_park_never_deadlocks() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let owner = uuid::Uuid::now_v7();
    let fence = StepFence::Lease(owner);
    let run = db
        .store
        .create_run(race_run(item))
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(30))
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the owner leases the run"
    );
    let parker = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let writer = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    for round in 0..50 {
        let step = db
            .store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: round,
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
        assert!(
            db.store
                .transition_step(
                    step,
                    htui_core::model::StepStatus::Pending,
                    htui_core::model::StepStatus::Running,
                    Utc::now(),
                )
                .await
                .expect("start the step"),
            "round {round}: the step starts"
        );
        let document = htui_core::model::NewDocument {
            id: htui_core::model::DocumentId::new(),
            item_id: item,
            kind: "judge".to_owned(),
            title: format!("round {round}"),
            body: String::new(),
            produced_by_step_id: Some(step),
            created_by: ids::USER,
            created_at: Utc::now(),
        };
        let id = document.id;

        let (parked, written) = tokio::join!(
            parker.park_step(fence, step),
            writer.write_step_document(fence, document),
        );
        for (what, outcome) in [
            ("park", parked.as_ref().map(|_| ())),
            ("document", written.as_ref().map(|_| ())),
        ] {
            if let Err(error) = outcome {
                assert!(
                    !error.to_string().contains("deadlock"),
                    "round {round}: the {what} deadlocked: {error}"
                );
                panic!("round {round}: the {what} must not fail, got {error}");
            }
        }
        assert_eq!(
            parked.expect("checked above"),
            htui_core::store::ParkOutcome::Parked,
            "round {round}: the park lands whichever write commits first"
        );
        assert_eq!(
            written.expect("checked above").produced_by_step_id,
            Some(step),
            "round {round}: the document lands under the step, before or after the park"
        );

        let stored = db
            .store
            .document(id)
            .await
            .expect("read the document back")
            .map(|row| row.produced_by_step_id);
        let step_status = db
            .store
            .run_steps(run)
            .await
            .expect("read the steps")
            .into_iter()
            .find(|row| row.id == step)
            .map(|row| row.status);
        let run_status = db
            .store
            .run(run)
            .await
            .expect("read the run")
            .map(|r| r.status);
        let item_status = db
            .store
            .item(item)
            .await
            .expect("read the item")
            .map(|i| i.status);
        assert_eq!(
            (stored, step_status, run_status, item_status),
            (
                Some(Some(step)),
                Some(htui_core::model::StepStatus::AwaitingApproval),
                Some(RunStatus::AwaitingApproval),
                Some(Status::Open),
            ),
            "round {round}: either order ends with the document stored and everything parked"
        );

        // The next round races a running step of a running run again.
        assert!(
            db.store
                .transition_run(
                    run,
                    RunStatus::AwaitingApproval,
                    RunStatus::Running,
                    Utc::now()
                )
                .await
                .expect("resume the run"),
            "round {round}: the run resumes"
        );
    }

    db.drop_db().await;
}

// ------------------------------------------------------------------------------------------------
// MOD-77 (plan D1-D6): every fenced step writer locks the step before its run, `park_step`'s order.
// ------------------------------------------------------------------------------------------------

/// MOD-77: a graph run on `HTUI_ANA_2` leased by a fresh owner, and one running step of it:
/// `a_step_document_racing_a_park_never_deadlocks`' round, once.
async fn leased_running_step(db: &common::TestDb) -> (RunId, StepId, uuid::Uuid) {
    let owner = uuid::Uuid::now_v7();
    let run = db
        .store
        .create_run(race_run(ids::HTUI_ANA_2))
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(30))
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the owner leases the run"
    );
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
        .expect("create the step")
        .id;
    assert!(
        db.store
            .transition_step(
                step,
                htui_core::model::StepStatus::Pending,
                htui_core::model::StepStatus::Running,
                Utc::now(),
            )
            .await
            .expect("start the step"),
        "the step starts"
    );
    (run, step, owner)
}

/// MOD-77: one repo of the fixture's `htui` project, for the tree and commit writers.
async fn mod_77_repo(db: &common::TestDb) -> RepoId {
    db.store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "mod-77".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create the repo")
        .id
}

/// MOD-77: the shared body of [`assert_takes_the_step_first`] and
/// [`assert_locks_the_step_for_update_up_front`].
///
/// A raw transaction runs `hold` (bound to `step`), `write` is spawned, and once a backend of this
/// database waits on a lock the holder owns, the holder runs `probe` (a `NOWAIT` statement bound
/// to `probe_id`). The holder then rolls back and `write` is joined **before** the caller asserts,
/// so a red run never leaves the writer hanging on a dropped transaction. Answers the probe's
/// outcome (`Err` carries its SQLSTATE) and `write`'s answer.
async fn probe_while_the_write_waits<T: Send + 'static>(
    db: &common::TestDb,
    step: StepId,
    hold: &'static str,
    probe: &'static str,
    probe_id: uuid::Uuid,
    write: impl Future<Output = T> + Send + 'static,
) -> (Result<(), Option<String>>, T) {
    let mut holder = db.pool.begin().await.expect("begin the holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query(hold)
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the holder locks the step");

    let handle = tokio::spawn(write);
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the write never waited on the held step"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !handle.is_finished(),
        "the write answered while the step was held"
    );

    let probed = sqlx::query(probe)
        .bind(probe_id)
        .fetch_one(&mut *holder)
        .await
        .map(|_| ())
        .map_err(|error| {
            error
                .as_database_error()
                .and_then(|error| error.code())
                .map(std::borrow::Cow::into_owned)
        });
    holder.rollback().await.expect("roll back the holder");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("the write lands once the step is free")
        .expect("the write task must not panic");
    (probed, answer)
}

/// MOD-77 plan D6: `write` must wait on a held step while holding **nothing** on its run.
///
/// A raw transaction takes the step `FOR UPDATE`, the first half of a `park_step`. `write` is
/// spawned, and once a backend of this database waits on a lock the holder owns, the holder asks
/// for the run `FOR UPDATE NOWAIT`, the second half of the park. If `write` held the run while it
/// waited, that is `55P03`, and a real park would have closed a cycle with it (`40P01`). The
/// holder then rolls back and `write`'s answer is returned for the caller's own assertion.
async fn assert_takes_the_step_first<T: Send + 'static>(
    db: &common::TestDb,
    run: RunId,
    step: StepId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let (nowait, answer) = probe_while_the_write_waits(
        db,
        step,
        "SELECT 1 FROM run_step WHERE id = $1 FOR UPDATE",
        "SELECT 1 FROM run WHERE id = $1 FOR UPDATE NOWAIT",
        run.as_uuid(),
        write,
    )
    .await;
    if let Err(code) = nowait {
        panic!(
            "the write held the run while it waited on the step (SQLSTATE {code:?}); a park \
             holding this step would deadlock against it"
        );
    }
    answer
}

/// MOD-77 plan D1/D2/D5: `write`, which goes on to `UPDATE run_step`, must take the step's update
/// lock **up front**, never a share lock upgraded later in its transaction.
///
/// A raw transaction share-locks the step. A writer asking for `FOR NO KEY UPDATE` up front
/// queues behind it holding nothing on the step; a writer that share-locked the step first (which
/// the holder's `FOR SHARE` admits) and then reached its `UPDATE` waits there **holding** that
/// share lock. The holder then upgrades its own lock `FOR NO KEY UPDATE NOWAIT`: a queued waiter
/// does not stop that, a second share holder does (`55P03`, both probed on PG 16). Two such
/// writers of one step would each hold a share lock and wait for the other's to go: `40P01`. The
/// holder then rolls back and `write`'s answer is returned for the caller's own assertion.
async fn assert_locks_the_step_for_update_up_front<T: Send + 'static>(
    db: &common::TestDb,
    step: StepId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let (nowait, answer) = probe_while_the_write_waits(
        db,
        step,
        "SELECT 1 FROM run_step WHERE id = $1 FOR SHARE",
        "SELECT 1 FROM run_step WHERE id = $1 FOR NO KEY UPDATE NOWAIT",
        step.as_uuid(),
        write,
    )
    .await;
    if let Err(code) = nowait {
        panic!(
            "the write held a share lock on the step while it waited to update it (SQLSTATE \
             {code:?}); two such writers of one step would deadlock"
        );
    }
    answer
}

/// MOD-77 plan D3: `append_events` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn append_events_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let row = SessionEvent {
        run_step_id: step,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "MOD-77" }),
        raw: None,
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store.append_events(StepFence::Lease(owner), &[row]).await
    })
    .await;
    assert_eq!(answer.expect("the append lands"), 1, "one row appended");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_usage` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .set_step_usage(
                StepFence::Lease(owner),
                step,
                serde_json::json!({ "input_tokens": 1 }),
                None,
            )
            .await
    })
    .await;
    answer.expect("the usage write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_prompt` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        let trim = serde_json::json!({});
        store
            .set_step_prompt(StepFence::Lease(owner), step, "sha256:mod-77", &trim)
            .await
    })
    .await;
    answer.expect("the prompt write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `finish_step` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_step_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .finish_step(StepFence::Lease(owner), step, outcome)
            .await
    })
    .await;
    answer.expect("the settle lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `pass_step` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn pass_step_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
    })
    .await;
    assert!(answer.expect("the pass lands"), "the running step passes");

    db.drop_db().await;
}

/// MOD-138 M2: a leased running step passed to `done`, so `record_branch` has a step to decide.
async fn leased_done_step(db: &common::TestDb) -> (RunId, StepId, uuid::Uuid) {
    let (run, step, owner) = leased_running_step(db).await;
    assert!(
        db.store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
            .expect("pass the step"),
        "the running step passes to done"
    );
    (run, step, owner)
}

/// The step's stored `branch`, read past the store.
async fn stored_branch(db: &common::TestDb, step: StepId) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT branch FROM run_step WHERE id = $1")
        .bind(step.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the branch")
}

/// MOD-138 M2 D5: `record_branch` (MOD-77's order, as `pass_step`) waits on a held step holding
/// nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_branch_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_done_step(&db).await;
    let store = db.store.clone();
    let decision = serde_json::json!({"deploy": true, "docs": false});
    let written = decision.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .record_branch(StepFence::Lease(owner), step, &written)
            .await
    })
    .await;
    assert!(answer.expect("the decision lands"), "the done step decides");
    assert_eq!(stored_branch(&db, step).await, Some(decision));

    db.drop_db().await;
}

/// MOD-77 plan D1: `upsert_step_tree` waits on a held step holding nothing on its run, then lands
/// and writes the primary's `isolation_path`.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let tree = RunStepTree {
        run_step_id: step,
        repo_id,
        mode: Isolation::Worktree,
        path: "/srv/trees/mod-77".to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .upsert_step_tree(StepFence::Lease(owner), step, &[tree])
            .await
    })
    .await;
    answer.expect("the tree write lands");
    let path: Option<String> =
        sqlx::query_scalar("SELECT isolation_path FROM run_step WHERE id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the isolation path");
    assert_eq!(
        path.as_deref(),
        Some("/srv/trees/mod-77"),
        "the primary's tree is the step's isolation path"
    );

    db.drop_db().await;
}

/// MOD-125 D7 (blueprint F5): `stop_run` is the first writer that updates a run **and** its
/// steps, so it takes MOD-77's step → run order: it waits on a held running step holding nothing
/// on the run (a park holding the step then takes the run without `40P01`), then lands and stops
/// both.
#[tokio::test(flavor = "multi_thread")]
async fn stop_run_takes_the_steps_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer =
        assert_takes_the_step_first(
            &db,
            run,
            step,
            async move { store.stop_run(run, owner).await },
        )
        .await;
    assert!(
        answer.expect("the stop lands"),
        "the owner's running run stops"
    );
    let (run_status, step_status): (String, String) = sqlx::query_as(
        "SELECT r.status, s.status FROM run r JOIN run_step s ON s.run_id = r.id WHERE s.id = $1",
    )
    .bind(step.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the statuses");
    assert_eq!(
        (run_status.as_str(), step_status.as_str()),
        ("stopped", "stopped"),
        "the run and its running step are stopped together"
    );

    db.drop_db().await;
}

/// MOD-125 M2 D9, DV-1: `delete_workspace` locks no `workspace_stop` row; a member run stopped
/// after the delete's snapshot conflicts with the `ON DELETE SET NULL` cascade, the `40001`
/// retries the attempt, and the recount refuses. A raw transaction stops the run uncommitted; the
/// delete counts it `running` (no stop record), reaches the cascade and waits on the run; the
/// holder commits; the delete answers the stopped-run refusal (never a `40P01`) and the
/// workspace stays.
#[tokio::test(flavor = "multi_thread")]
async fn delete_workspace_recounts_a_run_stopped_under_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "recount".to_owned(),
            name: "Recount".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(workspace),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("queue a member run of the workspace")
        .id;
    assert_eq!(
        db.store
            .claim_run(
                run,
                ids::BOX,
                uuid::Uuid::now_v7(),
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the member run is running"
    );

    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read holder's pid");
    sqlx::query("UPDATE run SET status = 'stopped', lease_owner = NULL WHERE id = $1")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder stops the run, uncommitted");

    let store = db.store.clone();
    let delete = tokio::spawn(async move { store.delete_workspace(workspace).await });
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock' \
             AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the delete never reached the cascade on the held run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !delete.is_finished(),
        "the delete answered while the run was held"
    );
    holder.commit().await.expect("the holder commits the stop");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), delete)
        .await
        .expect("the delete answers within 5 s")
        .expect("the delete task joins");
    assert_eq!(
        answer,
        Err(htui_core::store::StoreError::Constraint(
            workspace_has_stopped_run("recount", 1)
        )),
        "the retried attempt recounts and refuses the stopped run"
    );
    assert!(
        db.store
            .workspace(workspace)
            .await
            .expect("read the workspace")
            .is_some(),
        "the workspace stays"
    );

    db.drop_db().await;
}

/// MOD-125 M2 R1: waits until a session is blocked on a lock `holder_pid` holds, so a test knows
/// the racing writer reached the held row before the holder commits.
async fn wait_blocked_on(db: &common::TestDb, holder_pid: i32, what: &str) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{what} never waited on the held run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// MOD-125 M2 R1 (review M-1), reworked for M3 D6: a cancel requested while a stop of the run is
/// in flight waits on the stop's run lock (`request_cancel` reads the run `FOR SHARE`) and, once
/// the stop commits, writes its row on the `stopped` run, which the box's poll lists (the run
/// holds no lease) and `cancel_stopped_run` applies. A raw transaction holds the run as
/// `stop_run` does (`FOR NO KEY UPDATE`, then the move), uncommitted. MOD-125 M3 F2: the step's
/// open follow-up window closes when `cancel_stopped_run` applies the cancel. The pending
/// follow-up is refused with [`FOLLOW_UP_RUN_CANCELLED`] already by `request_cancel`'s insert;
/// `cancel_stopped_run`'s own refusal is pinned by
/// `a_direct_cancel_of_a_stopped_run_closes_its_window_and_refuses_its_follow_up`.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_racing_a_stop_waits_for_it_and_lands_for_the_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _owner, _session) = follow_up_window(&db).await;
    let follow_up = follow_up_from(&db.store, step, "use the smaller fixture");
    let follow_up_id = follow_up.id;
    assert_eq!(
        db.store
            .request_follow_up(follow_up)
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Queued(follow_up_id),
        "a follow-up is pending on the running step"
    );
    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM run WHERE id = $1 FOR NO KEY UPDATE")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder locks the run as stop_run does");
    sqlx::query("UPDATE run SET status = 'stopped', lease_owner = NULL WHERE id = $1")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder stops the run, uncommitted");
    let store = db.store.clone();
    let cancel = tokio::spawn(async move { store.request_cancel(run, ids::USER, ids::BOX).await });
    wait_blocked_on(&db, holder_pid, "the cancel").await;
    assert!(
        !cancel.is_finished(),
        "the cancel answered while the stop was in flight"
    );
    holder.commit().await.expect("the holder commits the stop");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), cancel)
        .await
        .expect("the cancel answers within 5 s")
        .expect("the cancel task joins");
    let Ok(CancelRequest::Inserted(row)) = answer else {
        panic!("the cancel lands on the stopped run, got {answer:?}");
    };
    let listed: Vec<RunCommandId> = db
        .store
        .pending_commands(uuid::Uuid::now_v7(), ids::BOX)
        .await
        .expect("read the box's commands")
        .into_iter()
        .map(|command| command.id)
        .collect();
    assert_eq!(listed, vec![row], "the box's poll lists it");
    assert!(
        db.store
            .cancel_stopped_run(run, Some(ids::BOX), Utc::now())
            .await
            .expect("apply the cancel"),
        "the box applies it"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM run_command WHERE id = $1")
        .bind(row.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the cancel row");
    assert_eq!(status, "applied", "the cancel row is applied with the run");
    let (windows, open): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE closed_at IS NULL) \
           FROM follow_up_window WHERE run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the run's follow-up windows");
    assert_eq!(
        (windows, open),
        (1, 0),
        "the cancel closes the run's follow-up window"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_RUN_CANCELLED.to_owned()),
            true
        )],
        "the pending follow-up is refused as the run was cancelled, and keeps no text"
    );
    db.drop_db().await;
}

/// MOD-125 M3 F2: the direct cancel of a stopped run (no `request_cancel` first, so nothing has
/// refused the follow-up yet) closes the step's open follow-up window and refuses its pending
/// follow-up with [`FOLLOW_UP_RUN_CANCELLED`], in `cancel_stopped_run`'s own transaction. The
/// follow-up is queued while the step runs: once the run is stopped, `request_follow_up` needs a
/// running step and a live lease, so this is the only way one reaches the cancel unrefused.
#[tokio::test(flavor = "multi_thread")]
async fn a_direct_cancel_of_a_stopped_run_closes_its_window_and_refuses_its_follow_up() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner, _session) = follow_up_window(&db).await;
    let follow_up = follow_up_from(&db.store, step, "use the smaller fixture");
    let follow_up_id = follow_up.id;
    assert_eq!(
        db.store
            .request_follow_up(follow_up)
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Queued(follow_up_id),
        "a follow-up is pending on the running step"
    );
    assert!(
        db.store.stop_run(run, owner).await.expect("stop the run"),
        "the poll stops the run"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![("pending".to_owned(), None, false)],
        "the stop leaves the follow-up pending"
    );
    assert!(
        db.store
            .cancel_stopped_run(run, Some(ids::BOX), Utc::now())
            .await
            .expect("apply the cancel"),
        "the box cancels the stopped run directly"
    );
    let (windows, open): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE closed_at IS NULL) \
           FROM follow_up_window WHERE run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the run's follow-up windows");
    assert_eq!(
        (windows, open),
        (1, 0),
        "the cancel closes the run's follow-up window"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_RUN_CANCELLED.to_owned()),
            true
        )],
        "the cancel refuses the pending follow-up as the run was cancelled, and drops its text"
    );
    db.drop_db().await;
}

/// MOD-125 M3 D2: a stopped run of a stopped workspace, leased by nobody, for the resume races.
async fn stopped_in_a_stopped_workspace(db: &common::TestDb) -> RunId {
    let owner = uuid::Uuid::now_v7();
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(30))
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the owner leases the run"
    );
    db.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("stop the workspace");
    assert!(
        db.store.stop_run(run, owner).await.expect("stop the run"),
        "the poll stops the run"
    );
    run
}

/// MOD-125 M3 D2, the race twin of a resume and a stop: `resume_run` reads the stop row `FOR
/// SHARE`, so a workspace resume (`DELETE`) in flight holds it until it ends. Rolled back, the
/// stop stands and the resume is refused; committed, the resume goes through.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_waits_for_a_workspace_resume_in_flight_and_reads_its_outcome() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = stopped_in_a_stopped_workspace(&db).await;
    let resumer = uuid::Uuid::now_v7();
    for commit in [false, true] {
        let mut holder = db.pool.begin().await.expect("begin holder");
        let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .expect("read the holder's pid");
        sqlx::query("DELETE FROM workspace_stop WHERE workspace_id = $1")
            .bind(ids::WORKSPACE_PLATFORM.as_uuid())
            .execute(&mut *holder)
            .await
            .expect("the holder resumes the workspace, uncommitted");
        let store = db.store.clone();
        let resume = tokio::spawn(async move {
            store
                .resume_run(run, ids::BOX, resumer, TimeDelta::minutes(5))
                .await
        });
        wait_blocked_on(&db, holder_pid, "the resume").await;
        assert!(
            !resume.is_finished(),
            "the resume answered while the workspace resume was in flight"
        );
        if commit {
            holder.commit().await.expect("the holder commits");
        } else {
            holder.rollback().await.expect("the holder rolls back");
        }
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), resume)
            .await
            .expect("the resume answers within 5 s")
            .expect("the resume task joins")
            .expect("the resume reads");
        assert_eq!(
            answer, commit,
            "the resume follows the workspace resume's outcome (committed: {commit})"
        );
        let status = db
            .store
            .run(run)
            .await
            .expect("read the run")
            .expect("the run exists")
            .status;
        let expected = if commit {
            RunStatus::Running
        } else {
            RunStatus::Stopped
        };
        assert_eq!(status, expected, "the run (committed: {commit})");
    }
    db.drop_db().await;
}

/// MOD-125 M3 D2, the other half of the twin: a stop inserted after the resume's gate read (the
/// insert uncommitted, so the read sees no row and takes no lock on it) does not hold the resume
/// off. The run comes back `running` under the resumer's lease, and once the stop commits
/// `pending_stops` lists it for that owner, so M2 stops it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_committed_after_a_resume_finds_the_run_running_and_listed() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = stopped_in_a_stopped_workspace(&db).await;
    assert!(
        db.store
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("resume the workspace"),
        "the workspace resumes"
    );
    let mut holder = db.pool.begin().await.expect("begin holder");
    sqlx::query(
        "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at)
         VALUES ($1, 'forced', $2, clock_timestamp())",
    )
    .bind(ids::WORKSPACE_PLATFORM.as_uuid())
    .bind(ids::USER.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the holder stops the workspace, uncommitted");
    let resumer = uuid::Uuid::now_v7();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            db.store
                .resume_run(run, ids::BOX, resumer, TimeDelta::minutes(5)),
        )
        .await
        .expect("the resume does not wait on an uncommitted insert")
        .expect("the resume reads"),
        "the resume goes through"
    );
    holder.commit().await.expect("the holder commits the stop");
    assert_eq!(
        db.store
            .pending_stops(resumer)
            .await
            .expect("read the stops"),
        vec![htui_core::model::PendingStop {
            run,
            mode: StopMode::Forced
        }],
        "the resumed run is the resumer's to stop"
    );
    db.drop_db().await;
}

/// MOD-125 M2 R1 (review M-1): the reverse order. A cancel in flight (the run share-locked as
/// `request_cancel` locks it, its row inserted, uncommitted) holds a stop off: `stop_run` waits on
/// the run and, once the cancel commits, reads the pending cancel and answers `false` (the cancel
/// wins, D4); the run stays `running` and its owner's, for the cancel's executor to apply.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_racing_a_cancel_waits_for_it_and_leaves_the_run_to_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, _step, owner) = leased_running_step(&db).await;
    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM run WHERE id = $1 FOR SHARE")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder share-locks the run as request_cancel does");
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, issued_by, issued_box)
         VALUES ($1, $2, 'cancel', $3, $4)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(run.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the holder writes the cancel, uncommitted");
    let store = db.store.clone();
    let stop = tokio::spawn(async move { store.stop_run(run, owner).await });
    wait_blocked_on(&db, holder_pid, "the stop").await;
    assert!(
        !stop.is_finished(),
        "the stop answered while the cancel was in flight"
    );
    holder
        .commit()
        .await
        .expect("the holder commits the cancel");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), stop)
        .await
        .expect("the stop answers within 5 s")
        .expect("the stop task joins");
    assert_eq!(
        answer,
        Ok(false),
        "the stop reads the committed cancel and leaves the run to it"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the run's status");
    assert_eq!(status, "running", "the run still runs");
    assert!(
        db.store
            .refresh_lease(run, owner, TimeDelta::minutes(30))
            .await
            .expect("refresh the lease"),
        "and is still the owner's"
    );
    db.drop_db().await;
}

/// MOD-125 D6 (blueprint F5 and T3.3, as amended by review round R1): under its run locks the
/// sweep reads a stopped workspace's running steps plainly, then locks them `SKIP LOCKED`, so a run
/// whose step another transaction holds is **deferred**: the sweep answers promptly, neither
/// settling nor adopting it, and the next sweep after the holder commits settles it as `stopped`,
/// its lease released. X's claim takes a zero TTL, so its lease lapses at once while X still owns
/// it: the run is abandoned without a `release_lease`.
#[tokio::test(flavor = "multi_thread")]
async fn adopt_runs_defers_a_stopped_run_whose_step_is_held() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (x, y) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let lease = TimeDelta::minutes(30);
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("queue a scoped graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, x, Utc::now(), TimeDelta::zero())
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "X leases the run, for no time at all"
    );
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
        .expect("create the step")
        .id;
    assert!(
        db.store
            .transition_step(
                step,
                htui_core::model::StepStatus::Pending,
                htui_core::model::StepStatus::Running,
                Utc::now(),
            )
            .await
            .expect("start the step"),
        "the step starts"
    );
    db.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("stop the workspace");

    let mut holder = db.pool.begin().await.expect("begin the holder");
    sqlx::query("SELECT 1 FROM run_step WHERE id = $1 FOR UPDATE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the holder locks the step");
    let swept = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        db.store.adopt_runs(ids::BOX, y, lease),
    )
    .await
    .expect("the sweep never waits on the held step")
    .expect("the sweep answers");
    assert!(swept.is_empty(), "the deferred run is not adopted");
    let status: String = sqlx::query_scalar("SELECT status FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the run");
    assert_eq!(status, "running", "nor settled while its step is held");
    holder.commit().await.expect("the holder commits");

    let swept = db
        .store
        .adopt_runs(ids::BOX, y, lease)
        .await
        .expect("the next sweep answers");
    assert!(swept.is_empty(), "the settled run is not adopted either");
    let (run_status, step_status): (String, String) = sqlx::query_as(
        "SELECT r.status, s.status FROM run r JOIN run_step s ON s.run_id = r.id WHERE s.id = $1",
    )
    .bind(step.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the statuses");
    assert_eq!(
        (run_status.as_str(), step_status.as_str()),
        ("stopped", "stopped"),
        "the next sweep settles the run and its step"
    );
    let lease_owner: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT lease_owner FROM run WHERE id = $1")
            .bind(run.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the lease owner");
    assert_eq!(lease_owner, None, "and releases X's lapsed lease");

    db.drop_db().await;
}

/// MOD-77 plan D1: `record_commits` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_commits_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let commit = RunStepCommit {
        run_step_id: step,
        repo_id,
        before_hash: "a".repeat(40),
        after_hash: None,
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .record_commits(StepFence::Lease(owner), step, &[commit])
            .await
    })
    .await;
    answer.expect("the commit write lands");

    db.drop_db().await;
}

/// MOD-77 plan D4: `open_permission` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn open_permission_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let id = PermissionId::new();
    let open = OpenPermission {
        id,
        run_id: run,
        run_step_id: step,
        session: RelaySessionId::new(),
        request_id: "r1".to_owned(),
        tool_call_id: None,
        summary: None,
        options: relay_options(),
        owner,
    };
    let answer =
        assert_takes_the_step_first(
            &db,
            run,
            step,
            async move { store.open_permission(open).await },
        )
        .await;
    assert_eq!(answer.expect("the permission opens"), id, "the row is ours");

    db.drop_db().await;
}

/// MOD-77 plan D5: `finish_chat_run` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_chat_run_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    db.store
        .start_chat_run(&chat)
        .await
        .expect("start the chat");
    let (run, step) = (chat.run_id, chat.step_id);
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .finish_chat_run(run, step, RunStatus::Done, Utc::now())
            .await
    })
    .await;
    answer.expect("the close lands");
    assert_eq!(
        db.store.run(run).await.expect("read the run").map(|r| (
            r.status,
            r.target_id,
            r.target_source
        )),
        Some((RunStatus::Done, None, None)),
        "the chat run is closed, and records no target (MOD-130 M2 D17)"
    );

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_usage` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .set_step_usage(
                StepFence::Lease(owner),
                step,
                serde_json::json!({ "input_tokens": 1 }),
                None,
            )
            .await
    })
    .await;
    answer.expect("the usage write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_prompt` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        let trim = serde_json::json!({});
        store
            .set_step_prompt(StepFence::Lease(owner), step, "sha256:mod-77", &trim)
            .await
    })
    .await;
    answer.expect("the prompt write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `finish_step` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_step_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .finish_step(StepFence::Lease(owner), step, outcome)
            .await
    })
    .await;
    answer.expect("the settle lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `pass_step` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn pass_step_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
    })
    .await;
    assert!(answer.expect("the pass lands"), "the running step passes");

    db.drop_db().await;
}

/// MOD-139 M2 D9: an admission of one part (at position 50, `implement/api`) under `planner`,
/// a `New` revision 0 with an empty `base_refs` (an empty repo scope's).
fn one_part_admission(run: RunId, planner: StepId) -> htui_core::model::PlanAdmission {
    use htui_core::model::{
        NewRunPlan, NewRunStep, PlanAdmission, PlanScope, PlanToAdmit, RunPlanId,
    };
    PlanAdmission {
        run_id: run,
        planner_step_id: planner,
        plan: PlanToAdmit::New(NewRunPlan {
            id: RunPlanId::new(),
            run_id: run,
            revision: 0,
            planner_step_id: planner,
            scope: PlanScope::Parts,
            base_position: 50,
            body: serde_json::json!({"scope": "parts", "parts": [{"key": "api"}]}),
            digest: "sha256:criteria".to_owned(),
        }),
        base_refs: serde_json::json!({}),
        parts: vec![NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 50,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement/api".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Part,
            parent_step_id: Some(planner),
            node_key: Some("implement/api".to_owned()),
        }],
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    }
}

/// The admission landed: the plan is admitted and the planner reads `done`.
async fn assert_admitted(
    db: &common::TestDb,
    run: RunId,
    planner: StepId,
    answer: htui_core::store::Result<htui_core::model::RunPlan>,
) {
    assert_eq!(
        answer.expect("the admission lands").status,
        htui_core::model::PlanStatus::Admitted,
        "the plan is admitted"
    );
    let status = db
        .store
        .run_steps(run)
        .await
        .expect("read the steps")
        .into_iter()
        .find(|row| row.id == planner)
        .expect("the planner is listed")
        .status;
    assert_eq!(
        status,
        htui_core::model::StepStatus::Done,
        "the planner is done"
    );
}

/// MOD-139 M2 D9 (blueprint §1.5): `admit_plan` waits on a held planner holding nothing on its
/// run (its first statement locks the planner alone), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn admit_plan_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let admission = one_part_admission(run, step);
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store.admit_plan(StepFence::Lease(owner), admission).await
    })
    .await;
    assert_admitted(&db, run, step, answer).await;

    db.drop_db().await;
}

/// MOD-139 M2 D9 (blueprint §1.5): `admit_plan` takes the planner's update lock up front (it
/// moves the planner to `done` later in the transaction), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn admit_plan_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let admission = one_part_admission(run, step);
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store.admit_plan(StepFence::Lease(owner), admission).await
    })
    .await;
    assert_admitted(&db, run, step, answer).await;

    db.drop_db().await;
}

/// MOD-138 M2 D5: `record_branch` takes the step's update lock up front (its locking CTE's
/// `FOR NO KEY UPDATE OF s`), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_branch_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_done_step(&db).await;
    let store = db.store.clone();
    let decision = serde_json::json!({"deploy": false});
    let written = decision.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .record_branch(StepFence::Lease(owner), step, &written)
            .await
    })
    .await;
    assert!(answer.expect("the decision lands"), "the done step decides");
    assert_eq!(stored_branch(&db, step).await, Some(decision));

    db.drop_db().await;
}

/// MOD-77 plan D1: `upsert_step_tree` with a one-row batch, so its `isolation_path` update runs,
/// takes the step's update lock up front (`StepLock::Update`), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let tree = RunStepTree {
        run_step_id: step,
        repo_id,
        mode: Isolation::Worktree,
        path: "/srv/trees/mod-77".to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .upsert_step_tree(StepFence::Lease(owner), step, &[tree])
            .await
    })
    .await;
    answer.expect("the tree write lands");
    let path: Option<String> =
        sqlx::query_scalar("SELECT isolation_path FROM run_step WHERE id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the isolation path");
    assert_eq!(
        path.as_deref(),
        Some("/srv/trees/mod-77"),
        "the primary's tree is the step's isolation path"
    );

    db.drop_db().await;
}

/// MOD-77 plan D5: `finish_chat_run` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_chat_run_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    db.store
        .start_chat_run(&chat)
        .await
        .expect("start the chat");
    let (run, step) = (chat.run_id, chat.step_id);
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .finish_chat_run(run, step, RunStatus::Done, Utc::now())
            .await
    })
    .await;
    answer.expect("the close lands");
    assert_eq!(
        db.store
            .run(run)
            .await
            .expect("read the run")
            .map(|r| r.status),
        Some(RunStatus::Done),
        "the chat run is closed"
    );

    db.drop_db().await;
}

/// MOD-11 D14: a `queued` `build` row on the fixture's `R2/prd` step and box, queued at `at`.
fn queued_build(at: DateTime<Utc>) -> NewCommandRun {
    NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "build".to_owned(),
        command: "make".to_owned(),
        cwd: "/srv/trees/prd/core".to_owned(),
        status: CommandRunStatus::Queued,
        exit_code: None,
        output: None,
        queued_at: at,
        started_at: None,
        finished_at: None,
    }
}

/// MOD-11 D14, R-3: claims racing on two pools never run more than the class limit. Eight
/// tasks own three `build` commands each (task `i` owns rows `i`, `i + 8`, `i + 16` of the
/// queue) and loop claim → sleep 20 ms → finish; a sampler on a third connection counts the
/// `running` rows throughout. The `pg_advisory_xact_lock` per `(box, class)` serialises the
/// count-then-admit, so the count never passes 2, and every command ends `done`.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_claims_never_exceed_the_class_limit() {
    const LIMIT: u32 = 2;
    let Some(db) = common::demo_db().await else {
        return;
    };
    let second = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let mut rows = Vec::new();
    for n in 0..24 {
        let new = queued_build(t0 + TimeDelta::milliseconds(n));
        db.store.enqueue_command(new.clone()).await.expect("queue");
        rows.push(new.id);
    }

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler = {
        let pool = db.pool.clone();
        let done = done.clone();
        tokio::spawn(async move {
            let mut most = 0_i64;
            let mut samples = 0_u32;
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let running: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM command_run WHERE box_id = $1 AND class = 'build' \
                     AND status = 'running'",
                )
                .bind(ids::BOX.as_uuid())
                .fetch_one(&pool)
                .await
                .expect("sample the running rows");
                most = most.max(running);
                samples += 1;
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            (most, samples)
        })
    };

    let tasks = (0..8_usize).map(|task| {
        let store = if task % 2 == 0 {
            db.store.clone()
        } else {
            second.clone()
        };
        let mine: Vec<CommandRunId> = rows.iter().copied().skip(task).step_by(8).collect();
        tokio::spawn(async move {
            for id in mine {
                let claimant = uuid::Uuid::now_v7();
                loop {
                    match store.claim_command(id, claimant, LIMIT).await {
                        Ok(Some(_)) => break,
                        Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
                        Err(err) => panic!("task {task}: claim {id}: {err}"),
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                assert!(
                    store
                        .finish_command(
                            id,
                            claimant,
                            CommandRunStatus::Done,
                            Some(0),
                            Some("ok".to_owned())
                        )
                        .await
                        .expect("finish"),
                    "task {task}: the claimant finishes {id}"
                );
            }
        })
    });
    for task in join_all(tasks).await {
        task.expect("a claiming task");
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let (most, samples) = sampler.await.expect("the sampler");

    assert!(samples > 0, "the sampler ran");
    assert!(
        most <= i64::from(LIMIT),
        "at most {LIMIT} build rows ran at once, saw {most}"
    );
    let statuses = db
        .store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect("read back");
    assert_eq!(statuses.len(), 24, "all 24 rows read back");
    assert!(
        statuses
            .iter()
            .all(|row| row.status == CommandRunStatus::Done && row.finished_at.is_some()),
        "all 24 end done: {statuses:?}"
    );

    db.drop_db().await;
}

/// MOD-11 OQ-3: a `running` row whose heartbeat is older than three beats is reaped by the next
/// claim of its `(box, class)`: `failed`, finished, the reaping note appended to what it had
/// printed, and the next row admitted. The heartbeat is backdated by raw SQL, the one way to
/// stage a stale row on a server that stamps with `clock_timestamp()` (F-22).
#[tokio::test]
async fn a_stale_heartbeat_is_reaped_by_the_next_claim() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let stuck = queued_build(t0);
    let next = queued_build(t0 + TimeDelta::seconds(1));
    for new in [&stuck, &next] {
        db.store.enqueue_command(new.clone()).await.expect("queue");
    }
    let gone = uuid::Uuid::now_v7();
    assert!(
        db.store
            .claim_command(stuck.id, gone, 1)
            .await
            .expect("claim")
            .is_some(),
        "the first row is admitted"
    );
    let claimed: (Option<uuid::Uuid>, bool) = sqlx::query_as(
        "SELECT claimed_by, heartbeat_at IS NOT NULL FROM command_run WHERE id = $1",
    )
    .bind(stuck.id.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the claim");
    assert_eq!(
        claimed,
        (Some(gone), true),
        "the claim stamps claimed_by and heartbeat_at"
    );
    assert!(
        db.store.beat_command(stuck.id, gone).await.expect("beat"),
        "the claimant beats"
    );
    assert_eq!(
        db.store
            .claim_command(next.id, gone, 1)
            .await
            .expect("claim"),
        None,
        "a live row holds the one slot"
    );

    sqlx::query(
        "UPDATE command_run SET heartbeat_at = now() - interval '1 minute', output = 'partial' \
         WHERE id = $1",
    )
    .bind(stuck.id.as_uuid())
    .execute(&db.pool)
    .await
    .expect("backdate the heartbeat");

    let admitted = db
        .store
        .claim_command(next.id, uuid::Uuid::now_v7(), 1)
        .await
        .expect("claim");
    assert_eq!(
        admitted.map(|row| (row.id, row.status)),
        Some((next.id, CommandRunStatus::Running)),
        "the stale row is reaped and the next admitted"
    );
    let rows = db
        .store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect("read back");
    let reaped = rows
        .iter()
        .find(|row| row.id == stuck.id)
        .expect("the stuck row");
    assert_eq!(
        (
            reaped.status,
            reaped.finished_at.is_some(),
            reaped.output.clone()
        ),
        (
            CommandRunStatus::Failed,
            true,
            Some(format!(
                "partial\n{}",
                htui_core::store::traits::reaped_note()
            ))
        ),
        "failed, finished, the note appended to its output"
    );
    assert!(
        !db.store.beat_command(stuck.id, gone).await.expect("beat"),
        "the reaped claimant's beat answers false"
    );

    db.drop_db().await;
}

/// MOD-11 OQ-3 for a `queued` row (R-3): `enqueue_command` stamps the heartbeat and each claim of
/// the row beats it, so a row whose waiter died — a host killed outright, a call dropped before
/// its guard existed — is cancelled by the next claim of its `(box, class)` once its heartbeat is
/// older than three beats, instead of standing first in line for ever. The heartbeat is
/// backdated by raw SQL (F-22). Memory's half: `mem.rs::an_orphaned_queued_row_is_reaped_by_the_next_claim`.
#[tokio::test]
async fn an_orphaned_queued_row_is_reaped_by_the_next_claim() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let orphan = queued_build(t0);
    let next = queued_build(t0 + TimeDelta::seconds(1));
    for new in [&orphan, &next] {
        db.store.enqueue_command(new.clone()).await.expect("queue");
    }
    let stamped: (Option<uuid::Uuid>, bool) = sqlx::query_as(
        "SELECT claimed_by, heartbeat_at IS NOT NULL FROM command_run WHERE id = $1",
    )
    .bind(orphan.id.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the stamp");
    assert_eq!(
        stamped,
        (None, true),
        "the enqueue stamps the heartbeat, and no claimant"
    );
    let claimant = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_command(next.id, claimant, 1)
            .await
            .expect("claim"),
        None,
        "a live queued row ahead holds the line"
    );

    sqlx::query("UPDATE command_run SET heartbeat_at = now() - interval '1 minute' WHERE id = $1")
        .bind(orphan.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("backdate the heartbeat");
    sqlx::query("UPDATE command_run SET heartbeat_at = now() - interval '1 minute' WHERE id = $1")
        .bind(next.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("backdate the asking row too: its own claim beats it first");

    let admitted = db
        .store
        .claim_command(next.id, claimant, 1)
        .await
        .expect("claim");
    assert_eq!(
        admitted.map(|row| (row.id, row.status)),
        Some((next.id, CommandRunStatus::Running)),
        "the orphan is reaped and the asking row admitted"
    );
    let rows = db
        .store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect("read back");
    let reaped = rows
        .iter()
        .find(|row| row.id == orphan.id)
        .expect("the orphan");
    assert_eq!(
        (
            reaped.status,
            reaped.finished_at.is_some(),
            reaped.output.clone()
        ),
        (
            CommandRunStatus::Cancelled,
            true,
            Some(htui_core::store::traits::reaped_note())
        ),
        "cancelled, finished, with the note"
    );
    assert!(
        matches!(
            db.store
                .claim_command(orphan.id, uuid::Uuid::now_v7(), 1)
                .await,
            Err(htui_core::store::StoreError::Constraint(_))
        ),
        "the reaped row is no longer claimable"
    );

    db.drop_db().await;
}

// ---- MOD-12 M1: the queue store surface (blueprint §C.3) -------------------------------------

/// [`race_run`] admitted under `batch`.
fn batch_run(item: ItemId, batch: Option<htui_core::model::BatchId>) -> NewRun {
    NewRun {
        batch_id: batch,
        ..race_run(item)
    }
}

/// The shape of a batch both stores agree on: each mints its own id.
fn batch_shape(
    batch: &htui_core::model::QueueBatch,
) -> (
    BoxId,
    DateTime<Utc>,
    UserId,
    Option<DateTime<Utc>>,
    Option<htui_core::model::BatchClose>,
) {
    (
        batch.box_id,
        batch.opened_at,
        batch.opened_by,
        batch.closed_at,
        batch.closed_reason,
    )
}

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

// ---- MOD-12 M2: batch spend (blueprint §C.1) ---------------------------------------------------

/// A step of `run` at `position` whose `usage` is `usage`, on either store.
macro_rules! step_with_usage {
    ($store:expr, $run:expr, $position:expr, $usage:expr) => {{
        let step = $store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: $run,
                position: $position,
                attempt: 0,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("the step lands");
        $store
            .set_step_usage(StepFence::Unleased, step.id, $usage, None)
            .await
            .expect("the usage lands");
    }};
}

/// `store::mem`'s `spend_fixture` on either store: batch A (two runs across projects, costs 700
/// and 250, plus a `"x"` and a `1.5` cost that are skipped), batch B (1 000), batch C (one step
/// without a cost) and a manual run costing 5 000. Answers `(a, b, c, a_run, manual)`.
macro_rules! spend_fixture {
    ($store:expr) => {{
        use htui_core::model::BatchClose;
        let store = $store;
        let at = Utc::now();
        let a = store
            .open_batch(ids::BOX, ids::USER, at)
            .await
            .expect("batch A opens");
        let a_run = store
            .create_run(batch_run(ids::HTUI_ANA_2, Some(a.id)))
            .await
            .expect("A admits ANA-2");
        let a_other = store
            .create_run(NewRun {
                project_id: ids::PROJECT_AGY,
                ..batch_run(ids::AGY_FEAT_1, Some(a.id))
            })
            .await
            .expect("A admits another project's item");
        step_with_usage!(store, a_run.id, 0, serde_json::json!({"cost_micros": 700, "input_tokens": 9}));
        step_with_usage!(store, a_run.id, 1, serde_json::json!({"cost_micros": "x"}));
        step_with_usage!(store, a_other.id, 0, serde_json::json!({"cost_micros": 250}));
        step_with_usage!(store, a_other.id, 1, serde_json::json!({"cost_micros": 1.5}));
        store
            .close_batch(ids::BOX, BatchClose::Paused, at)
            .await
            .expect("the close")
            .expect("A was open");

        let b = store
            .open_batch(ids::BOX, ids::USER, at)
            .await
            .expect("batch B opens");
        let b_run = store
            .create_run(NewRun {
                project_id: ids::PROJECT_AGY,
                ..batch_run(ids::AGY_FIX_1, Some(b.id))
            })
            .await
            .expect("B admits");
        step_with_usage!(store, b_run.id, 0, serde_json::json!({"cost_micros": 1_000}));
        store
            .close_batch(ids::BOX, BatchClose::Paused, at)
            .await
            .expect("the close")
            .expect("B was open");

        let c = store
            .open_batch(ids::BOX, ids::USER, at)
            .await
            .expect("batch C opens");
        let c_run = store
            .create_run(batch_run(ids::HTUI_CLEAN_1, Some(c.id)))
            .await
            .expect("C admits");
        step_with_usage!(store, c_run.id, 0, serde_json::json!({"input_tokens": 3}));

        let manual = store
            .create_run(NewRun {
                project_id: ids::PROJECT_VULKAN,
                ..race_run(ids::VULKAN_TOOL_1)
            })
            .await
            .expect("a manual run");
        step_with_usage!(store, manual.id, 0, serde_json::json!({"cost_micros": 5_000}));
        (a.id, b.id, c.id, a_run.id, manual.id)
    }};
}

/// MOD-12 M2 D1 (PRD metric "batch spend overshoot", the Pg half): `SUM(run_step.usage)` over a
/// batch's runs answers what `MemStore` answers, the non-integer costs are skipped on Postgres
/// too (no `22P02` from the cast), and a batch with no costed step is `None`.
#[tokio::test(flavor = "multi_thread")]
async fn batch_spend_answers_alike_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let (pg_a, pg_b, pg_c, _, _) = spend_fixture!(pg);
    let (mem_a, mem_b, mem_c, _, _) = spend_fixture!(&mem);

    for (pg_batch, mem_batch, expected) in [
        (pg_a, mem_a, Some(950)),
        (pg_b, mem_b, Some(1_000)),
        (pg_c, mem_c, None),
    ] {
        let on_pg = pg.batch_spend(pg_batch).await.expect("the Postgres read");
        assert_eq!(
            on_pg,
            mem.batch_spend(mem_batch).await.expect("the MemStore read"),
            "one figure, both stores"
        );
        assert_eq!(on_pg, expected);
    }
    let unknown = htui_core::model::BatchId::new();
    assert_eq!(pg.batch_spend(unknown).await.expect("read"), None);
    assert_eq!(mem.batch_spend(unknown).await.expect("read"), None);

    db.drop_db().await;
}

/// MOD-12 M2 D5: on both stores a manual run is in no batch and a batch run answers its own
/// store's batch id with that batch's spend; an unknown run is `None`.
#[tokio::test(flavor = "multi_thread")]
async fn run_batch_spend_answers_alike_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let (pg_a, _, _, pg_run, pg_manual) = spend_fixture!(pg);
    let (mem_a, _, _, mem_run, mem_manual) = spend_fixture!(&mem);

    assert_eq!(pg.run_batch_spend(pg_manual).await.expect("read"), None);
    assert_eq!(mem.run_batch_spend(mem_manual).await.expect("read"), None);
    assert_eq!(
        pg.run_batch_spend(pg_run).await.expect("read"),
        Some((pg_a, Some(950)))
    );
    assert_eq!(
        mem.run_batch_spend(mem_run).await.expect("read"),
        Some((mem_a, Some(950)))
    );
    let unknown = RunId::new();
    assert_eq!(pg.run_batch_spend(unknown).await.expect("read"), None);
    assert_eq!(mem.run_batch_spend(unknown).await.expect("read"), None);

    db.drop_db().await;
}

/// Two batches of costs only one store used to count, on either store: `D` holds a `100` beside a
/// digit string (`"700"`), a digit string past `bigint`, an integer past `bigint` (`u64::MAX`) and
/// a float written as `1e3` (serde sends `1000.0`); `E` holds two `i64::MAX` and a `-10`. Answers
/// `(d, e)`.
macro_rules! odd_spend_fixture {
    ($store:expr) => {{
        use htui_core::model::BatchClose;
        let store = $store;
        let at = Utc::now();
        let d = store
            .open_batch(ids::BOX, ids::USER, at)
            .await
            .expect("batch D opens");
        let d_run = store
            .create_run(batch_run(ids::HTUI_ANA_2, Some(d.id)))
            .await
            .expect("D admits");
        step_with_usage!(store, d_run.id, 0, serde_json::json!({"cost_micros": 100}));
        step_with_usage!(store, d_run.id, 1, serde_json::json!({"cost_micros": "700"}));
        step_with_usage!(
            store,
            d_run.id,
            2,
            serde_json::json!({"cost_micros": "99999999999999999999"})
        );
        step_with_usage!(store, d_run.id, 3, serde_json::json!({"cost_micros": u64::MAX}));
        step_with_usage!(store, d_run.id, 4, serde_json::json!({"cost_micros": 1e3}));
        store
            .close_batch(ids::BOX, BatchClose::Paused, at)
            .await
            .expect("the close")
            .expect("D was open");

        let e = store
            .open_batch(ids::BOX, ids::USER, at)
            .await
            .expect("batch E opens");
        let e_run = store
            .create_run(NewRun {
                project_id: ids::PROJECT_AGY,
                ..batch_run(ids::AGY_FIX_1, Some(e.id))
            })
            .await
            .expect("E admits");
        step_with_usage!(store, e_run.id, 0, serde_json::json!({"cost_micros": i64::MAX}));
        step_with_usage!(store, e_run.id, 1, serde_json::json!({"cost_micros": i64::MAX}));
        step_with_usage!(store, e_run.id, 2, serde_json::json!({"cost_micros": -10}));
        (d.id, e.id)
    }};
}

/// MOD-12 M2 R1 L1: one counting rule on both stores. A cost counts when it is a JSON number
/// that is an integer within `bigint` (`jsonb_typeof = 'number'` on Postgres, `as_i64` here), so
/// a digit string, an integer past `bigint` and a float are skipped alike; and the batch's figure
/// is the exact sum clamped into `i64`, so a sum past `i64::MAX` answers `i64::MAX` on both
/// instead of `22003` on Postgres (which would fail admission and every batch walk).
#[tokio::test(flavor = "multi_thread")]
async fn batch_spend_counts_one_rule_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let (pg_d, pg_e) = odd_spend_fixture!(pg);
    let (mem_d, mem_e) = odd_spend_fixture!(&mem);

    for (pg_batch, mem_batch, expected, what) in [
        (
            pg_d,
            mem_d,
            Some(100),
            "only the in-range integer number counts",
        ),
        (
            pg_e,
            mem_e,
            Some(i64::MAX),
            "the exact sum, clamped into i64",
        ),
    ] {
        let on_pg = pg.batch_spend(pg_batch).await.expect("the Postgres read");
        assert_eq!(
            on_pg,
            mem.batch_spend(mem_batch).await.expect("the MemStore read"),
            "{what}: one figure, both stores"
        );
        assert_eq!(on_pg, expected, "{what}");
    }

    db.drop_db().await;
}

/// MOD-12 D7, H-6: on both stores a run records its batch (`batch_runs`), a closed batch refuses
/// the run with `Constraint` and an unknown one with `NotFound { entity: "queue_batch" }`.
#[tokio::test(flavor = "multi_thread")]
async fn create_run_round_trips_its_batch() {
    use htui_core::model::BatchClose;
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now();

    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let pg_run = pg
        .create_run(batch_run(ids::HTUI_ANA_2, Some(pg_batch.id)))
        .await
        .expect("an open batch admits on Postgres");
    let mem_run = mem
        .create_run(batch_run(ids::HTUI_ANA_2, Some(mem_batch.id)))
        .await
        .expect("an open batch admits on MemStore");
    assert_eq!(
        pg.batch_runs(pg_batch.id).await.expect("read"),
        [(pg_run.id, RunStatus::Queued)]
    );
    assert_eq!(
        mem.batch_runs(mem_batch.id).await.expect("read"),
        [(mem_run.id, RunStatus::Queued)]
    );
    let column: Option<uuid::Uuid> = sqlx::query_scalar("SELECT batch_id FROM run WHERE id = $1")
        .bind(pg_run.id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read run.batch_id");
    assert_eq!(column, Some(pg_batch.id.as_uuid()), "the column is written");

    pg.close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("close");
    mem.close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("close");
    let runs_before = common::count(&db.pool, "run").await;
    let closed = |batch| batch_run(ids::HTUI_CLEAN_1, Some(batch));
    for answer in [
        pg.create_run(closed(pg_batch.id)).await,
        mem.create_run(closed(mem_batch.id)).await,
    ] {
        assert!(
            matches!(&answer, Err(StoreError::Constraint(message)) if message.contains("is closed")),
            "a closed batch refuses: {answer:?}"
        );
    }
    let unknown = htui_core::model::BatchId::new();
    for answer in [
        pg.create_run(closed(unknown)).await,
        mem.create_run(closed(unknown)).await,
    ] {
        assert!(
            matches!(
                &answer,
                Err(StoreError::NotFound {
                    entity: "queue_batch",
                    ..
                })
            ),
            "an unknown batch is NotFound: {answer:?}"
        );
    }
    assert_eq!(
        common::count(&db.pool, "run").await,
        runs_before,
        "no refusal wrote a run"
    );
    assert_eq!(pg.batch_runs(pg_batch.id).await.expect("read").len(), 1);
    assert_eq!(mem.batch_runs(mem_batch.id).await.expect("read").len(), 1);

    db.drop_db().await;
}

/// Review H2, M1: on both stores a close cancels the batch's runs still `queued` (item back to
/// `open`, entry kept) and nothing else, `batch_cancelled_items` names their items, and the
/// drain's close is of exactly the batch it names, held open only by a live run of its own: an
/// entry does not keep it open (MOD-12 M3 D4, L4).
#[tokio::test(flavor = "multi_thread")]
async fn close_batch_cancels_its_queued_runs_and_the_drain_closes_only_its_batch() {
    use htui_core::model::BatchClose;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);
    let ttl = TimeDelta::minutes(5);

    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    pg.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    mem.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    let waiting = batch_run(ids::HTUI_ANA_2, Some(pg_batch.id));
    let claimed = batch_run(ids::HTUI_CLEAN_1, Some(pg_batch.id));
    for run in [&waiting, &claimed] {
        pg.create_run(run.clone()).await.expect("pg admits");
        mem.create_run(NewRun {
            batch_id: Some(mem_batch.id),
            ..run.clone()
        })
        .await
        .expect("mem admits");
    }
    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        pg.claim_run(claimed.id, ids::BOX, owner, at, ttl)
            .await
            .expect("claim"),
        Claim::Admitted
    );
    assert_eq!(
        mem.claim_run(claimed.id, ids::BOX, owner, at, ttl)
            .await
            .expect("claim"),
        Claim::Admitted
    );

    let (pg_closed, mem_closed) = (
        pg.close_batch(ids::BOX, BatchClose::Paused, later)
            .await
            .expect("close")
            .expect("one was open"),
        mem.close_batch(ids::BOX, BatchClose::Paused, later)
            .await
            .expect("close")
            .expect("one was open"),
    );
    assert_eq!(batch_shape(&pg_closed), batch_shape(&mem_closed));
    let pg_runs = pg.batch_runs(pg_batch.id).await.expect("read");
    assert_eq!(
        pg_runs,
        mem.batch_runs(mem_batch.id).await.expect("read"),
        "same runs, same statuses"
    );
    let mut expected = vec![
        (waiting.id, RunStatus::Cancelled),
        (claimed.id, RunStatus::Running),
    ];
    expected.sort_by_key(|(id, _)| *id);
    let mut sorted = pg_runs.clone();
    sorted.sort_by_key(|(id, _)| *id);
    assert_eq!(sorted, expected, "only the queued run was cancelled");
    for store_run in [
        pg.run(waiting.id).await.expect("read"),
        mem.run(waiting.id).await.expect("read"),
    ] {
        assert_eq!(
            store_run.expect("the run").finished_at,
            Some(later),
            "the close's instant"
        );
    }
    for status in [
        pg.item(ids::HTUI_ANA_2)
            .await
            .expect("read")
            .map(|item| item.status),
        mem.item(ids::HTUI_ANA_2)
            .await
            .expect("read")
            .map(|item| item.status),
    ] {
        assert_eq!(status, Some(Status::Open), "finish_run's mirror");
    }
    assert_eq!(
        pg.queue_entries(ids::BOX).await.expect("read"),
        mem.queue_entries(ids::BOX).await.expect("read"),
        "the entry stays on both"
    );
    assert_eq!(
        pg.run(ids::RUN_2)
            .await
            .expect("read")
            .map(|run| run.status),
        Some(RunStatus::Queued),
        "a run outside the batch is not the close's"
    );
    assert_eq!(
        pg.batch_cancelled_items(pg_batch.id).await.expect("read"),
        [ids::HTUI_ANA_2]
    );
    assert_eq!(
        mem.batch_cancelled_items(mem_batch.id).await.expect("read"),
        [ids::HTUI_ANA_2]
    );
    assert_eq!(
        pg.claim_run(waiting.id, ids::BOX, owner, later, ttl)
            .await
            .expect("claim"),
        mem.claim_run(waiting.id, ids::BOX, owner, later, ttl)
            .await
            .expect("claim"),
    );

    let pg_next = pg
        .open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    let mem_next = mem
        .open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    assert_eq!(
        pg.close_drained_batch(pg_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None
    );
    assert_eq!(
        mem.close_drained_batch(mem_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None
    );
    assert_eq!(
        pg.open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|b| b.id),
        Some(pg_next.id),
        "the resume's batch survives the old batch's drain"
    );
    let live = batch_run(ids::HTUI_ANA_2, Some(pg_next.id));
    pg.create_run(live.clone()).await.expect("pg admits");
    mem.create_run(NewRun {
        batch_id: Some(mem_next.id),
        ..live.clone()
    })
    .await
    .expect("mem admits");
    assert_eq!(
        pg.close_drained_batch(pg_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None,
        "a live run of its own keeps it open"
    );
    assert_eq!(
        mem.close_drained_batch(mem_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None
    );
    pg.finish_run(live.id, RunStatus::Cancelled, None, later)
        .await
        .expect("cancel");
    mem.finish_run(live.id, RunStatus::Cancelled, None, later)
        .await
        .expect("cancel");
    let (pg_drained, mem_drained) = (
        pg.close_drained_batch(pg_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("drained"),
        mem.close_drained_batch(mem_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("drained"),
    );
    assert_eq!(pg_drained.id, pg_next.id);
    assert_eq!(batch_shape(&pg_drained), batch_shape(&mem_drained));
    assert_eq!(pg_drained.closed_reason, Some(BatchClose::Drained));
    let pg_entries = pg.queue_entries(ids::BOX).await.expect("read");
    assert_eq!(
        pg_entries,
        mem.queue_entries(ids::BOX).await.expect("read"),
        "the drain closed over the entry on both, and kept it"
    );
    assert_eq!(
        pg_entries
            .iter()
            .map(|entry| entry.item_id)
            .collect::<Vec<_>>(),
        [ids::HTUI_ANA_2]
    );

    db.drop_db().await;
}

/// MOD-12 M3 review R1 L2: the drain's close skips a batch whose box has an entry for an item
/// outside those the runner read (`seen`), any entry when it read none, alike on both stores; the
/// entries it did read never keep it open.
#[tokio::test(flavor = "multi_thread")]
async fn a_drain_skips_a_batch_with_an_entry_it_never_read_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);

    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    pg.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    mem.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    for (seen, why) in [
        (&[][..], "an entry after an empty read keeps it open"),
        (
            &[ids::HTUI_FEAT_2][..],
            "an entry for an item it did not read keeps it open",
        ),
    ] {
        assert_eq!(
            pg.close_drained_batch(pg_batch.id, seen, later)
                .await
                .expect("close"),
            None,
            "Postgres: {why}"
        );
        assert_eq!(
            mem.close_drained_batch(mem_batch.id, seen, later)
                .await
                .expect("close"),
            None,
            "MemStore: {why}"
        );
    }
    assert_eq!(
        pg.open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| open.id),
        Some(pg_batch.id)
    );

    let (pg_closed, mem_closed) = (
        pg.close_drained_batch(pg_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("an entry it read does not keep it open"),
        mem.close_drained_batch(mem_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("an entry it read does not keep it open"),
    );
    assert_eq!(pg_closed.id, pg_batch.id);
    assert_eq!(batch_shape(&pg_closed), batch_shape(&mem_closed));

    db.drop_db().await;
}

/// MOD-12 M3 review R1 L2 (verify): `queued_at` is the queuing client's clock, not commit order,
/// so an entry the runner never read can be stamped before every entry it did read; it keeps the
/// batch open all the same, alike on both stores.
#[tokio::test(flavor = "multi_thread")]
async fn a_drain_skips_a_batch_with_an_unread_entry_stamped_earlier_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let (earlier, later) = (at - TimeDelta::seconds(1), at + TimeDelta::seconds(1));

    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    // The runner reads ANA_2; FEAT_2 commits after its read, stamped by a clock behind.
    for (item, stamp) in [(ids::HTUI_ANA_2, at), (ids::HTUI_FEAT_2, earlier)] {
        pg.queue_item(item, ids::BOX, None, ids::USER, stamp)
            .await
            .expect("queue");
        mem.queue_item(item, ids::BOX, None, ids::USER, stamp)
            .await
            .expect("queue");
    }
    assert_eq!(
        pg.close_drained_batch(pg_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None,
        "Postgres: the unread entry keeps it open, however old its instant"
    );
    assert_eq!(
        mem.close_drained_batch(mem_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None,
        "MemStore: the unread entry keeps it open, however old its instant"
    );

    db.drop_db().await;
}

/// MOD-12 M3 D4 (L4): a stalled batch, open with an entry and no run of its own live, closes
/// `drained` alike on both stores; a `queued` run of its own keeps the next one open on both.
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_batch_closes_alike_on_both_stores() {
    use htui_core::model::BatchClose;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);

    pg.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    mem.queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let (pg_closed, mem_closed) = (
        pg.close_drained_batch(pg_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("an entry does not keep it open"),
        mem.close_drained_batch(mem_batch.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close")
            .expect("an entry does not keep it open"),
    );
    assert_eq!(pg_closed.id, pg_batch.id);
    assert_eq!(batch_shape(&pg_closed), batch_shape(&mem_closed));
    assert_eq!(pg_closed.closed_reason, Some(BatchClose::Drained));
    assert_eq!(pg_closed.closed_at, Some(later));
    assert_eq!(pg.open_batch_of(ids::BOX).await.expect("read"), None);
    assert_eq!(mem.open_batch_of(ids::BOX).await.expect("read"), None);
    assert_eq!(
        pg.queue_entries(ids::BOX).await.expect("read"),
        mem.queue_entries(ids::BOX).await.expect("read"),
        "the entry stays on both"
    );

    let pg_next = pg
        .open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    let mem_next = mem
        .open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("open");
    let live = batch_run(ids::HTUI_ANA_2, Some(pg_next.id));
    pg.create_run(live.clone()).await.expect("pg admits");
    mem.create_run(NewRun {
        batch_id: Some(mem_next.id),
        ..live.clone()
    })
    .await
    .expect("mem admits");
    assert_eq!(
        pg.close_drained_batch(pg_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None,
        "a queued run of its own keeps it open"
    );
    assert_eq!(
        mem.close_drained_batch(mem_next.id, &[ids::HTUI_ANA_2], later)
            .await
            .expect("close"),
        None,
        "a queued run of its own keeps it open"
    );
    assert_eq!(
        pg.open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| batch_shape(&open)),
        mem.open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| batch_shape(&open)),
    );
    assert_eq!(
        pg.open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| open.id),
        Some(pg_next.id)
    );

    db.drop_db().await;
}

/// MOD-125 D2 on both stores: a `stopped` run is live, so it keeps its scope and its batch, but it
/// leaves the top bar. Each of Postgres' run-status lists below names `stopped` (or, for the top
/// bar, leaves it out), and `MemStore`'s predicates agree: `active_runs` drops the run,
/// `overlapping_runs` and `claim_run`'s overlap refusal still see it, and its auto batch is not
/// drained until the run ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_is_live_everywhere_but_the_top_bar_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pg = &db.store;
    let mem = htui_core::store::MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);
    let owner = uuid::Uuid::now_v7();
    let lease = TimeDelta::minutes(30);
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let repo = NewRepo {
        id: RepoId::new(),
        project_id: ids::PROJECT_HTUI,
        name: "mod-125".to_owned(),
        remote_url: None,
        default_branch: Some("main".to_owned()),
        is_primary: true,
        vcs: htui_core::model::Vcs::Git,
    };
    pg.create_repo(repo.clone()).await.expect("pg repo");
    mem.create_repo(repo.clone()).await.expect("mem repo");

    let pg_batch = pg.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let mem_batch = mem.open_batch(ids::BOX, ids::USER, at).await.expect("open");
    let stopped = NewRun {
        repo_scope: vec![repo.id],
        ..batch_run(ids::HTUI_ANA_2, Some(pg_batch.id))
    };
    let run = stopped.id;
    pg.create_run(stopped.clone()).await.expect("pg admits");
    mem.create_run(NewRun {
        batch_id: Some(mem_batch.id),
        ..stopped
    })
    .await
    .expect("mem admits");
    assert_eq!(
        pg.claim_run(run, ids::BOX, owner, at, lease)
            .await
            .expect("claim"),
        Claim::Admitted
    );
    assert_eq!(
        mem.claim_run(run, ids::BOX, owner, at, lease)
            .await
            .expect("claim"),
        Claim::Admitted
    );
    assert_eq!(
        (
            pg.active_runs(&scope).await.expect("read"),
            mem.active_runs(&scope).await.expect("read"),
        ),
        (4, 4),
        "the fixture's queued RUN_2, running RUN_4 and parked RUN_5 and the running run are on \
         the top bar"
    );
    for store_moved in [
        pg.transition_run(run, RunStatus::Running, RunStatus::Stopped, at)
            .await
            .expect("stop"),
        mem.transition_run(run, RunStatus::Running, RunStatus::Stopped, at)
            .await
            .expect("stop"),
    ] {
        assert!(store_moved, "running -> stopped (MOD-125 D1)");
    }

    assert_eq!(
        (
            pg.active_runs(&scope).await.expect("read"),
            mem.active_runs(&scope).await.expect("read"),
        ),
        (3, 3),
        "a stopped run leaves the top bar (D2 exclusion), on both stores"
    );
    let overlapping =
        |runs: Vec<htui_core::model::Run>| runs.into_iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(
        (
            overlapping(pg.overlapping_runs(&[repo.id]).await.expect("read")),
            overlapping(mem.overlapping_runs(&[repo.id]).await.expect("read")),
        ),
        (vec![run], vec![run]),
        "a stopped run still holds its scope"
    );

    let rival = NewRun {
        repo_scope: vec![repo.id],
        ..race_run(ids::HTUI_CLEAN_1)
    };
    pg.create_run(rival.clone()).await.expect("pg queues");
    mem.create_run(rival.clone()).await.expect("mem queues");
    let (pg_claim, mem_claim) = (
        pg.claim_run(rival.id, ids::BOX, owner, at, lease)
            .await
            .expect("claim"),
        mem.claim_run(rival.id, ids::BOX, owner, at, lease)
            .await
            .expect("claim"),
    );
    assert!(
        matches!(&pg_claim, Claim::Overlaps { with, .. } if *with == run),
        "a stopped run's scope refuses an overlapping claim, got {pg_claim:?}"
    );
    assert_eq!(pg_claim, mem_claim, "and MemStore refuses it alike");

    assert_eq!(
        (
            pg.close_drained_batch(pg_batch.id, &[], later)
                .await
                .expect("close"),
            mem.close_drained_batch(mem_batch.id, &[], later)
                .await
                .expect("close"),
        ),
        (None, None),
        "a stopped run of its own keeps the batch open"
    );
    pg.fail_run(run, "abandoned", later).await.expect("fail");
    mem.fail_run(run, "abandoned", later).await.expect("fail");
    let (pg_closed, mem_closed) = (
        pg.close_drained_batch(pg_batch.id, &[], later)
            .await
            .expect("close")
            .expect("the run ended, so the batch drains"),
        mem.close_drained_batch(mem_batch.id, &[], later)
            .await
            .expect("close")
            .expect("the run ended, so the batch drains"),
    );
    assert_eq!(batch_shape(&pg_closed), batch_shape(&mem_closed));

    db.drop_db().await;
}

/// Review H2 (Postgres only): a claim racing a pause either admits first, and the run stays
/// `running`, or finds the run cancelled and answers `NotClaimable`; never a claimed run of a
/// paused batch that the pause also cancelled, nor a queued one left behind. Both orders are
/// forced (review G1): whichever of the two queues first on the held run row takes it first.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_racing_a_pause_admits_first_or_finds_the_run_cancelled() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    // The close first: the claim finds the run cancelled, which leaves no live run, so the same
    // item can be raced once more with the claim first. The item's state is derived (MOD-144):
    // a cancelled run is skipped, so it reads `open`; an admitted one reads `running`.
    assert_eq!(
        claim_racing_a_pause(&db, false).await,
        (Claim::NotClaimable, RunStatus::Cancelled, ItemState::Open),
        "the close won: the claim found the run cancelled"
    );
    assert_eq!(
        claim_racing_a_pause(&db, true).await,
        (Claim::Admitted, RunStatus::Running, ItemState::Running),
        "the claim won: the close found no queued run"
    );

    db.drop_db().await;
}

/// One round of [`a_claim_racing_a_pause_admits_first_or_finds_the_run_cancelled`] on a fresh
/// batch and run: the run row is held, the first of the two (the claim when `claim_first`)
/// queues on it, then the other, then the row is released. Answers the claim, the run's status
/// and the item's derived state after both have ended.
async fn claim_racing_a_pause(
    db: &common::TestDb,
    claim_first: bool,
) -> (Claim, RunStatus, ItemState) {
    use htui_core::model::BatchClose;

    let at = Utc::now();
    let batch = db
        .store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("open");
    let run = db
        .store
        .create_run(batch_run(ids::HTUI_ANA_2, Some(batch.id)))
        .await
        .expect("an open batch admits");

    let mut holder = db.pool.begin().await.expect("begin the run holder");
    sqlx::query("SELECT 1 FROM run WHERE id = $1 FOR UPDATE")
        .bind(run.id.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the run row");
    let spawn_close = || {
        let store = db.store.clone();
        tokio::spawn(async move { store.close_batch(ids::BOX, BatchClose::Paused, at).await })
    };
    let spawn_claim = || {
        let store = db.store.clone();
        tokio::spawn(async move {
            store
                .claim_run(
                    run.id,
                    ids::BOX,
                    uuid::Uuid::now_v7(),
                    at,
                    TimeDelta::minutes(5),
                )
                .await
        })
    };
    let (close, claim) = if claim_first {
        let claim = spawn_claim();
        lock_waiters(&db.pool, 1).await;
        let close = spawn_close();
        lock_waiters(&db.pool, 2).await;
        (close, claim)
    } else {
        let close = spawn_close();
        lock_waiters(&db.pool, 1).await;
        let claim = spawn_claim();
        lock_waiters(&db.pool, 2).await;
        (close, claim)
    };
    holder.rollback().await.expect("release the run row");

    close
        .await
        .expect("the close task")
        .expect("close")
        .expect("the batch was open");
    let claim = claim.await.expect("the claim task").expect("claim");
    let status = db
        .store
        .run(run.id)
        .await
        .expect("read")
        .expect("the run")
        .status;
    (claim, status, item_state(&db.pool, ids::HTUI_ANA_2).await)
}

/// The item's [`ItemState`] read straight from the rows: its stored status over its latest graph
/// run, `cancelled` skipped (MOD-144's rule, spelled out here rather than through a store read).
async fn item_state(pool: &PgPool, item: ItemId) -> ItemState {
    let (status, latest): (String, Option<String>) = sqlx::query_as(
        "SELECT i.status, \
                (SELECT r.status FROM run r \
                  WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled' \
                  ORDER BY r.queued_at DESC, r.id DESC LIMIT 1) \
           FROM item i WHERE i.id = $1",
    )
    .bind(item.as_uuid())
    .fetch_one(pool)
    .await
    .expect("read the item and its latest graph run");
    ItemState::of(
        status.parse::<Status>().expect("a stored status"),
        latest.map(|run| run.parse::<RunStatus>().expect("a stored run status")),
    )
}

/// MOD-12 D2: two racing resumes on two handles open one batch, and both answer it.
#[tokio::test(flavor = "multi_thread")]
async fn two_resumes_open_one_batch() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = common::fixture_box_store(&db.url).await;
    let at = Utc::now();
    let (left, right) = tokio::join!(
        db.store.open_batch(ids::BOX, ids::USER, at),
        other.open_batch(ids::BOX, ids::USER, at),
    );
    let (left, right) = (left.expect("open"), right.expect("open"));
    assert_eq!(left.id, right.id, "both resumes answer the one open batch");
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM queue_batch WHERE box_id = $1 AND closed_at IS NULL",
    )
    .bind(ids::BOX.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("count open batches");
    assert_eq!(open, 1);

    db.drop_db().await;
}

/// Waits until `n` backends of this database wait on a lock, or panics after five seconds.
async fn lock_waiters(pool: &PgPool, n: i64) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{n} backends never waited on a lock");
}

/// MOD-12 H-6 (Postgres only): a pause and an admission serialise on the batch row.
///
/// Admission first: `create_run` is held mid-transaction (after its `FOR SHARE` on the batch,
/// blocked on the box row's foreign-key lock a third transaction holds), and a `close_batch`
/// issued then waits for it, so the run lands in the batch and the close commits after it. Close
/// first: the admission reads a closed batch and refuses with `Constraint`. A run never joins a
/// batch that had closed when the run was inserted.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_and_an_admission_serialise_on_the_batch_row() {
    use htui_core::model::BatchClose;
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let at = Utc::now();
    let batch = db
        .store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("open");

    let mut holder = db.pool.begin().await.expect("begin the box holder");
    sqlx::query("SELECT 1 FROM box WHERE id = $1 FOR UPDATE")
        .bind(ids::BOX.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the box row");
    let admit = tokio::spawn({
        let store = db.store.clone();
        let run = batch_run(ids::HTUI_ANA_2, Some(batch.id));
        async move { store.create_run(run).await }
    });
    lock_waiters(&db.pool, 1).await;
    let close = tokio::spawn({
        let store = db.store.clone();
        async move { store.close_batch(ids::BOX, BatchClose::Paused, at).await }
    });
    lock_waiters(&db.pool, 2).await;
    assert!(
        !close.is_finished(),
        "the close waits on the admission's FOR SHARE"
    );
    holder.rollback().await.expect("release the box row");

    let run = admit
        .await
        .expect("the admission task")
        .expect("the batch was open when the run was inserted");
    let closed = close
        .await
        .expect("the close task")
        .expect("close")
        .expect("the batch was open");
    assert_eq!(closed.id, batch.id);
    assert_eq!(
        db.store.batch_runs(batch.id).await.expect("read"),
        [(run.id, RunStatus::Cancelled)],
        "the run joined before the close committed, and the close cancelled it as still queued \
         (review H2)"
    );

    let late = db
        .store
        .create_run(batch_run(ids::HTUI_CLEAN_1, Some(batch.id)))
        .await;
    assert!(
        matches!(&late, Err(StoreError::Constraint(message)) if message.contains("is closed")),
        "an admission after the close is refused: {late:?}"
    );
    assert_eq!(db.store.batch_runs(batch.id).await.expect("read").len(), 1);

    db.drop_db().await;
}

/// MOD-12 M3 D4 (L4, Postgres only): the runner's drain and another runner's admission into the
/// same batch serialise on the batch row, and the drain counts the admitted run.
///
/// Since an entry no longer keeps a batch open, only a live run of its own does; so an admission
/// in flight - `create_run` held after its `FOR SHARE` on the batch, blocked on the box row's
/// foreign-key lock a third transaction holds - must keep a `close_drained_batch` issued then
/// from closing the batch over the run it is about to commit. A drain that waited on the lock and
/// then judged "no live run" by its statement's start would close a batch that owns a `queued`
/// auto run: no pause would cancel it, and no later batch would count it.
#[tokio::test(flavor = "multi_thread")]
async fn a_drain_racing_an_admission_counts_the_admitted_run() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let at = Utc::now();
    let batch = db
        .store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("open");

    let mut holder = db.pool.begin().await.expect("begin the box holder");
    sqlx::query("SELECT 1 FROM box WHERE id = $1 FOR UPDATE")
        .bind(ids::BOX.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the box row");
    let admit = tokio::spawn({
        let store = db.store.clone();
        let run = batch_run(ids::HTUI_ANA_2, Some(batch.id));
        async move { store.create_run(run).await }
    });
    lock_waiters(&db.pool, 1).await;
    let drain = tokio::spawn({
        let store = db.store.clone();
        async move { store.close_drained_batch(batch.id, &[], at).await }
    });
    lock_waiters(&db.pool, 2).await;
    assert!(
        !drain.is_finished(),
        "the drain waits on the admission's FOR SHARE"
    );
    holder.rollback().await.expect("release the box row");

    let run = admit
        .await
        .expect("the admission task")
        .expect("the batch was open when the run was inserted");
    assert_eq!(
        drain.await.expect("the drain task").expect("close"),
        None,
        "the run committed while the drain waited keeps the batch open"
    );
    assert_eq!(
        db.store
            .open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| open.id),
        Some(batch.id),
        "the batch is still open"
    );
    assert_eq!(
        db.store.batch_runs(batch.id).await.expect("read"),
        [(run.id, RunStatus::Queued)],
        "and owns its queued run"
    );

    db.drop_db().await;
}

// ------------------------------------------------------------------------------------------------
// MOD-70 (plan D1-D5, I-1, I-3, I-4, I-5; blueprint §4.3, B-4, B-15, B-16): follow-ups for engine
// steps across two boxes of one database.
// ------------------------------------------------------------------------------------------------

/// MOD-70: [`leased_running_step`] with its follow-up window opened by the owner under a fresh
/// session.
async fn follow_up_window(db: &common::TestDb) -> (RunId, StepId, uuid::Uuid, RelaySessionId) {
    let (run, step, owner) = leased_running_step(db).await;
    let session = RelaySessionId::new();
    assert!(
        db.store
            .open_follow_ups(run, step, session, owner)
            .await
            .expect("the open is answered"),
        "the lease owner opens the step's window"
    );
    (run, step, owner, session)
}

/// MOD-70 D3: a follow-up for `step` with `text`, issued by `store`'s own user and box.
fn follow_up_from(store: &PgStore, step: StepId, text: &str) -> NewFollowUp {
    NewFollowUp {
        id: RunCommandId::new(),
        run_step_id: step,
        text: FollowUpText::new(text.to_owned()).expect("a plain follow-up text"),
        issued_by: store.this_user(),
        issued_box: store.this_box(),
    }
}

/// MOD-70: the step's `follow_up` rows by status, for the "nothing was written" assertions.
async fn follow_up_rows_of(pool: &PgPool, step: StepId) -> Vec<(String, Option<String>, bool)> {
    sqlx::query_as(
        "SELECT status, resolution, text IS NULL FROM run_command \
          WHERE run_step_id = $1 AND kind = 'follow_up' ORDER BY issued_at, id",
    )
    .bind(step.as_uuid())
    .fetch_all(pool)
    .await
    .expect("read the step's follow-up rows")
}

/// MOD-70 B-16: waits until a backend of this database is blocked on a lock `holder_pid` holds,
/// then asserts the spawned store call has not answered.
async fn wait_until_blocked_on<T>(
    db: &common::TestDb,
    holder_pid: i32,
    handle: &tokio::task::JoinHandle<T>,
) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the store call never waited on the held window row"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // A little longer, as the blueprint's 300 ms timeout: still blocked, still unanswered.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !handle.is_finished(),
        "the store call answered while the window row was held"
    );
}

/// MOD-70 D3, D4, I-1, PRD metric 3: B queues a follow-up for a step A walks; only A reads and
/// applies it, the applied row keeps no text, and B wrote no `session_event`.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_from_another_box_is_applied_by_the_executor() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, a, session) = follow_up_window(&db).await;
    let events_before = common::count(&db.pool, "session_event").await;

    let new = follow_up_from(&b, step, "use the smaller fixture");
    let id = new.id;
    assert_eq!(
        b.request_follow_up(new)
            .await
            .expect("B's enqueue is answered"),
        FollowUpRequest::Queued(id),
        "B queues the follow-up"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, session)
            .await
            .expect("A's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "use the smaller fixture".to_owned(),
        }),
        "A reads B's text at its turn end"
    );
    assert_eq!(
        db.store
            .settle_follow_up(id, a, FollowUpSettle::Applied)
            .await
            .expect("A's settle is answered"),
        SettleOutcome::Settled,
        "A claims the follow-up"
    );

    let (cleared, issued_box): (bool, uuid::Uuid) =
        sqlx::query_as("SELECT text IS NULL, issued_box FROM run_command WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the row");
    assert!(cleared, "I-5: an applied follow-up keeps no text");
    assert_eq!(issued_box, b.this_box().as_uuid(), "the issuing box is B");
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_command \
          WHERE kind = 'follow_up' AND text IS NOT NULL AND status <> 'pending'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("count resolved rows holding text");
    assert_eq!(leaked, 0, "PRD metric 3: no resolved follow-up holds text");
    assert_eq!(
        common::count(&db.pool, "session_event").await,
        events_before,
        "I-1: the enqueueing box wrote no session_event"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 B-6, B-15, B-16, enqueue first: an enqueue that holds the window row `FOR SHARE` and
/// commits while the close waits is refused by the close's second statement, which reads a fresh
/// `READ COMMITTED` snapshot. One CTE would answer 0 and leave the row pending.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_waits_for_an_enqueue_holding_the_window_and_refuses_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _a, session) = follow_up_window(&db).await;

    let mut holder = db.pool.begin().await.expect("begin the enqueue");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM follow_up_window WHERE run_step_id = $1 FOR SHARE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the enqueue share-locks the window row");
    let id = RunCommandId::new();
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, run_step_id, text, issued_by, issued_box) \
         VALUES ($1, $2, 'follow_up', $3, 'by hand', $4, $5)",
    )
    .bind(id.as_uuid())
    .bind(run.as_uuid())
    .bind(step.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the enqueue inserts its pending row");

    let store = db.store.clone();
    let close = tokio::spawn(async move {
        store
            .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
            .await
    });
    wait_until_blocked_on(&db, holder_pid, &close).await;
    holder.commit().await.expect("the enqueue commits");

    let refused = tokio::time::timeout(std::time::Duration::from_secs(10), close)
        .await
        .expect("the close lands once the window row is free")
        .expect("the close task must not panic")
        .expect("the close is answered");
    assert_eq!(refused, 1, "the close refuses the enqueue it waited for");
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            true
        )],
        "the row is refused with the session-ended sentence and its text is gone"
    );

    db.drop_db().await;
}

/// MOD-70 D3, B-16, close first: an enqueue that arrives while a close holds the window row waits
/// on its `FOR SHARE OF w`, then reads the window closed and is refused `SessionEnded`. Without the
/// lock it would be `Queued` at once into a window nobody reads.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_behind_a_close_reads_the_window_closed() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, _a, _session) = follow_up_window(&db).await;

    let mut holder = db.pool.begin().await.expect("begin the close");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    let closed = sqlx::query(
        "UPDATE follow_up_window SET closed_at = clock_timestamp() WHERE run_step_id = $1",
    )
    .bind(step.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the close updates the window row")
    .rows_affected();
    assert_eq!(closed, 1, "the window row is held");

    let new = follow_up_from(&b, step, "one more thing");
    let enqueuer = b.clone();
    let enqueue = tokio::spawn(async move { enqueuer.request_follow_up(new).await });
    wait_until_blocked_on(&db, holder_pid, &enqueue).await;
    holder.commit().await.expect("the close commits");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), enqueue)
        .await
        .expect("the enqueue lands once the window row is free")
        .expect("the enqueue task must not panic")
        .expect("the enqueue is answered");
    assert_eq!(
        answer,
        FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
        "the enqueue reads the committed close"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "a refusal writes nothing"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review M-2 (F-18): the race of [`a_close_waits_for_an_enqueue_holding_the_window_and_refuses_it`]
/// on a database whose `default_transaction_isolation` is `repeatable read`. The closes pin
/// `READ COMMITTED` themselves: an inherited `REPEATABLE READ` would give the second statement the
/// first's snapshot, taken before the enqueue committed, and leave the row pending with its text.
/// `dropped` races [`close_dropped_follow_ups`](htui_core::store::WriteStore::close_dropped_follow_ups)
/// instead of `close_follow_ups`.
async fn a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(dropped: bool) {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, a, session) = follow_up_window(&db).await;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ALTER DATABASE \"{}\" SET default_transaction_isolation = 'repeatable read'",
        db.name
    )))
    .execute(&db.pool)
    .await
    .expect("set the database's default isolation");
    // A store connected after the ALTER: every connection of its pool starts at the new default.
    let (closer, _root) = second_box(&db).await;
    let default: String = sqlx::query_scalar("SHOW default_transaction_isolation")
        .fetch_one(closer.pool())
        .await
        .expect("read the closer's default isolation");
    assert_eq!(
        default, "repeatable read",
        "the closer inherits the default"
    );

    let mut holder = db.pool.begin().await.expect("begin the enqueue");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM follow_up_window WHERE run_step_id = $1 FOR SHARE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the enqueue share-locks the window row");
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, run_step_id, text, issued_by, issued_box) \
         VALUES ($1, $2, 'follow_up', $3, 'by hand', $4, $5)",
    )
    .bind(RunCommandId::new().as_uuid())
    .bind(run.as_uuid())
    .bind(step.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the enqueue inserts its pending row");

    let store = closer.clone();
    let close = tokio::spawn(async move {
        if dropped {
            store
                .close_dropped_follow_ups(run, a, FOLLOW_UP_SESSION_ENDED)
                .await
        } else {
            store
                .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
                .await
        }
    });
    wait_until_blocked_on(&db, holder_pid, &close).await;
    holder.commit().await.expect("the enqueue commits");

    let refused = tokio::time::timeout(std::time::Duration::from_secs(10), close)
        .await
        .expect("the close lands once the window row is free")
        .expect("the close task must not panic")
        .expect("the close is answered");
    assert_eq!(
        refused, 1,
        "the close reads committed rows whatever the database's default isolation"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            true
        )],
        "the row is refused and its text is gone"
    );

    closer.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review M-2: `close_follow_ups` under a `repeatable read` default.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_under_a_repeatable_read_default_still_refuses_a_racing_enqueue() {
    a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(false).await;
}

/// MOD-70 review M-2: `close_dropped_follow_ups` under a `repeatable read` default.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_close_under_a_repeatable_read_default_still_refuses_a_racing_enqueue() {
    a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(true).await;
}

/// MOD-70 review L-3, open first: an enqueue that arrives while a re-open holds the window row
/// (its upsert's row lock, as `open_follow_ups` takes it) **over a window still open** waits on
/// its `FOR SHARE OF w`, then re-checks the committed row: open, under the lease owner, so the
/// follow-up is admitted to the **new** window. The open's own refusal ran before the insert and
/// does not touch it; the new session reads it at its next turn end, the old one never does. A
/// re-open over a window already closed does not make the enqueue wait:
/// [`an_enqueue_during_a_reopen_of_a_closed_window_is_refused_session_ended`].
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_behind_a_reopen_is_admitted_to_the_new_window() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, old) = follow_up_window(&db).await;
    let new_session = RelaySessionId::new();

    let mut holder = db.pool.begin().await.expect("begin the open");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    let upserted = sqlx::query(
        "INSERT INTO follow_up_window (run_step_id, run_id, session, owner) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (run_step_id) DO UPDATE \
            SET session = EXCLUDED.session, owner = EXCLUDED.owner, \
                opened_at = clock_timestamp(), closed_at = NULL",
    )
    .bind(step.as_uuid())
    .bind(run.as_uuid())
    .bind(new_session.as_uuid())
    .bind(a)
    .execute(&mut *holder)
    .await
    .expect("the open upserts the window row")
    .rows_affected();
    assert_eq!(upserted, 1, "the window row is held");

    let new = follow_up_from(&b, step, "after the re-open");
    let id = new.id;
    let enqueuer = b.clone();
    let enqueue = tokio::spawn(async move { enqueuer.request_follow_up(new).await });
    wait_until_blocked_on(&db, holder_pid, &enqueue).await;
    holder.commit().await.expect("the open commits");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), enqueue)
        .await
        .expect("the enqueue lands once the window row is free")
        .expect("the enqueue task must not panic")
        .expect("the enqueue is answered");
    assert_eq!(
        answer,
        FollowUpRequest::Queued(id),
        "the enqueue re-checks the committed, open window and is admitted to it"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, old)
            .await
            .expect("the old session's read is answered"),
        None,
        "the superseded session never reads it"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, new_session)
            .await
            .expect("the new session's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "after the re-open".to_owned(),
        }),
        "the new session reads it at its next turn end"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review R2 P-3, closed first: the old window is closed (its session ended) when a
/// re-open holds the window row. The enqueue's `INSERT .. SELECT` reads the committed version,
/// which `w.closed_at IS NULL` filters out before `FOR SHARE OF w` would lock it, so it does
/// **not** wait on the upsert: it inserts nothing, its re-read sees the committed closed window,
/// and it is refused `SessionEnded` while the re-open is still uncommitted. Nothing is written;
/// once the re-open commits, the same text is admitted to the new window.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_during_a_reopen_of_a_closed_window_is_refused_session_ended() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, old) = follow_up_window(&db).await;
    let new_session = RelaySessionId::new();
    assert_eq!(
        db.store
            .close_follow_ups(step, old, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("the old session's close is answered"),
        0,
        "the old window closes over nothing"
    );

    let mut holder = db.pool.begin().await.expect("begin the open");
    let upserted = sqlx::query(
        "INSERT INTO follow_up_window (run_step_id, run_id, session, owner) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (run_step_id) DO UPDATE \
            SET session = EXCLUDED.session, owner = EXCLUDED.owner, \
                opened_at = clock_timestamp(), closed_at = NULL",
    )
    .bind(step.as_uuid())
    .bind(run.as_uuid())
    .bind(new_session.as_uuid())
    .bind(a)
    .execute(&mut *holder)
    .await
    .expect("the open upserts the window row")
    .rows_affected();
    assert_eq!(upserted, 1, "the window row is held");

    let during = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        b.request_follow_up(follow_up_from(&b, step, "during the re-open")),
    )
    .await
    .expect("the enqueue does not wait on the held window row")
    .expect("the enqueue is answered");
    assert_eq!(
        during,
        FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
        "the enqueue reads the committed, closed window"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "the refused enqueue wrote nothing"
    );

    holder.commit().await.expect("the open commits");
    let after = follow_up_from(&b, step, "during the re-open");
    let id = after.id;
    assert_eq!(
        b.request_follow_up(after)
            .await
            .expect("the retry is answered"),
        FollowUpRequest::Queued(id),
        "once the re-open commits, the retry is admitted to the new window"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, new_session)
            .await
            .expect("the new session's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "during the re-open".to_owned(),
        }),
        "the new session reads it at its next turn end"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 D3 step 7, B-4: a lapsed lease, and then a lease taken by another owner while the
/// window is still the dead walk's, both refuse an enqueue `ExecutorGone`.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_without_a_live_executor_is_refused_executor_gone() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, _session) = follow_up_window(&db).await;

    assert!(
        db.store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect("the refresh is answered"),
        "A's lease lapses"
    );
    assert_eq!(
        b.request_follow_up(follow_up_from(&b, step, "still there?"))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "a lapsed lease takes no follow-up"
    );

    let x = uuid::Uuid::now_v7();
    assert!(
        db.store
            .take_lease(run, ids::BOX, x, TimeDelta::minutes(5))
            .await
            .expect("the take is answered"),
        "X takes the lapsed run"
    );
    assert_eq!(
        b.request_follow_up(follow_up_from(&b, step, "still there?"))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "B-4: a live lease under another owner than the window's takes no follow-up"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "a refusal writes nothing"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// The SQLSTATE `sql` fails with on `pool`, bound to `binds` in order.
async fn sqlstate_of(pool: &PgPool, sql: &'static str, binds: &[uuid::Uuid]) -> Option<String> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.err().and_then(|err| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(Into::into)
    })
}

/// MOD-70 D1, I-5: `chk_run_command_follow_up` keeps a follow-up's text exactly while it is
/// pending, demands its step, and refuses text on a cancel; `resolve_command` still resolves a
/// cancel.
#[tokio::test(flavor = "multi_thread")]
async fn the_check_keeps_text_only_while_pending() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _a, _session) = follow_up_window(&db).await;
    let new = follow_up_from(&db.store, step, "keep it short");
    let id = new.id;
    assert_eq!(
        db.store.request_follow_up(new).await.expect("enqueue"),
        FollowUpRequest::Queued(id)
    );
    let user = ids::USER.as_uuid();
    let box_id = ids::BOX.as_uuid();

    assert_eq!(
        sqlstate_of(
            &db.pool,
            "UPDATE run_command SET status = 'applied', resolved_at = clock_timestamp() \
              WHERE id = $1",
            &[id.as_uuid()],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a resolved follow-up cannot keep its text"
    );
    assert_eq!(
        sqlstate_of(
            &db.pool,
            "INSERT INTO run_command (id, run_id, kind, text, issued_by, issued_box) \
             VALUES ($1, $2, 'follow_up', 'no step', $3, $4)",
            &[uuid::Uuid::now_v7(), run.as_uuid(), user, box_id],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a follow-up names its step"
    );
    assert_eq!(
        sqlstate_of(
            &db.pool,
            "INSERT INTO run_command (id, run_id, kind, text, issued_by, issued_box) \
             VALUES ($1, $2, 'cancel', 'why', $3, $4)",
            &[uuid::Uuid::now_v7(), run.as_uuid(), user, box_id],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a cancel carries no text"
    );

    let CancelRequest::Inserted(cancel) = db
        .store
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect("request")
    else {
        panic!("a first cancel request inserts");
    };
    assert!(
        db.store
            .resolve_command(cancel, RunCommandStatus::Applied, None)
            .await
            .expect("the resolve is answered"),
        "a cancel still resolves under the new CHECK"
    );
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT status, text IS NULL FROM run_command WHERE run_id = $1 ORDER BY kind",
    )
    .bind(run.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the run's commands");
    assert_eq!(
        rows,
        vec![("applied".to_owned(), true), ("refused".to_owned(), true)],
        "the cancel applied; the follow-up the cancel refused lost its text"
    );

    db.drop_db().await;
}

/// MOD-70 D1, I-3: two boxes queueing a follow-up for one step at once queue one, twenty rounds;
/// the other is told one is already queued, and the step never holds two pending rows.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_follow_ups_on_one_step_queue_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, a, _session) = follow_up_window(&db).await;
    for round in 0..20 {
        let (left, right) = tokio::join!(
            db.store
                .request_follow_up(follow_up_from(&db.store, step, &format!("a{round}"))),
            b.request_follow_up(follow_up_from(&b, step, &format!("b{round}"))),
        );
        let (left, right) = (left.expect("A's enqueue"), right.expect("B's enqueue"));
        let id = match (left, right) {
            (
                FollowUpRequest::Queued(x),
                FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
            )
            | (
                FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
                FollowUpRequest::Queued(x),
            ) => x,
            other => panic!("round {round}: one queued, one already queued, got {other:?}"),
        };
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM run_command \
              WHERE run_step_id = $1 AND kind = 'follow_up' AND status = 'pending'",
        )
        .bind(step.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the pending rows");
        assert_eq!(pending, 1, "round {round}: one pending row");
        assert_eq!(
            db.store
                .settle_follow_up(id, a, FollowUpSettle::Applied)
                .await
                .expect("the settle is answered"),
            SettleOutcome::Settled,
            "round {round}: the executor takes it"
        );
    }
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await.len(),
        20,
        "one row per round"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 I-4: every follow-up instant is the database's clock, between two `clock_timestamp()`
/// readings taken around the writes.
#[tokio::test(flavor = "multi_thread")]
async fn follow_up_times_are_the_databases() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let clock = || async {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(&db.pool)
            .await
            .expect("read the database clock")
    };
    let before = clock().await;
    let (_run, step, a, session) = follow_up_window(&db).await;
    let applied = follow_up_from(&db.store, step, "first");
    let applied_id = applied.id;
    db.store.request_follow_up(applied).await.expect("enqueue");
    assert_eq!(
        db.store
            .settle_follow_up(applied_id, a, FollowUpSettle::Applied)
            .await
            .expect("settle"),
        SettleOutcome::Settled
    );
    let closed = follow_up_from(&db.store, step, "second");
    let closed_id = closed.id;
    db.store.request_follow_up(closed).await.expect("enqueue");
    assert_eq!(
        db.store
            .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("close"),
        1
    );
    let after = clock().await;

    let (opened_at, closed_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT opened_at, closed_at FROM follow_up_window WHERE run_step_id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the window");
    let mut stamps = vec![
        ("opened_at".to_owned(), Some(opened_at)),
        ("closed_at".to_owned(), closed_at),
    ];
    for id in [applied_id, closed_id] {
        let (issued_at, resolved_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
            sqlx::query_as("SELECT issued_at, resolved_at FROM run_command WHERE id = $1")
                .bind(id.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("read the follow-up");
        stamps.push((format!("{id} issued_at"), Some(issued_at)));
        stamps.push((format!("{id} resolved_at"), resolved_at));
    }
    for (name, stamp) in stamps {
        let stamp = stamp.unwrap_or_else(|| panic!("{name} is set"));
        assert!(
            before <= stamp && stamp <= after,
            "{name} {stamp} lies between the database's {before} and {after}"
        );
    }

    db.drop_db().await;
}

/// MOD-70 D1: the window and the follow-up go with their run and step (`ON DELETE CASCADE`),
/// which `delete_project` relies on.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_project_holding_follow_ups_succeeds() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_run, step, _a, _session) = follow_up_window(&db).await;
    let new = follow_up_from(&db.store, step, "pending at the delete");
    let id = new.id;
    assert_eq!(
        db.store.request_follow_up(new).await.expect("enqueue"),
        FollowUpRequest::Queued(id)
    );
    assert_eq!(common::count(&db.pool, "follow_up_window").await, 1);
    assert_eq!(common::count(&db.pool, "run_command").await, 1);

    db.store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete takes the follow-up rows with its runs");
    assert_eq!(common::count(&db.pool, "follow_up_window").await, 0);
    assert_eq!(common::count(&db.pool, "run_command").await, 0);

    db.drop_db().await;
}

/// MOD-70 D3, MOD-42 A-1's order: an unknown user or box on a step that is not running is a
/// `Constraint`, never `NotRunning`; a known actor is told `NotRunning`. Nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_actor_on_a_follow_up_is_refused_before_the_status() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, _running, _a, _session) = follow_up_window(&db).await;
    let pending = db
        .store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "review".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create a pending step")
        .id;
    let with = |user: UserId, box_id: BoxId| NewFollowUp {
        id: RunCommandId::new(),
        run_step_id: pending,
        text: FollowUpText::new("too early".to_owned()).expect("a plain text"),
        issued_by: user,
        issued_box: box_id,
    };
    for (what, new) in [
        ("an unknown user", with(UserId::new(), ids::BOX)),
        ("an unknown box", with(ids::USER, BoxId::new())),
    ] {
        let got = db.store.request_follow_up(new).await;
        assert!(
            matches!(got, Err(htui_core::store::StoreError::Constraint(_))),
            "{what}: the actor is checked before the status, got {got:?}"
        );
    }
    assert_eq!(
        db.store
            .request_follow_up(with(ids::USER, ids::BOX))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::NotRunning),
        "a known actor is told the step is not running"
    );
    assert_eq!(
        common::count(&db.pool, "run_command").await,
        0,
        "nothing was written"
    );

    db.drop_db().await;
}

// ---- MOD-12 M3: D2 order, queue_rows, move_queue_entry (blueprint §C.3) ------------------------

/// A ready, untagged `htui` FEAT at `priority` under the id `id`, minted on `store`.
async fn queue_feat<S: htui_core::store::WriteStore>(store: &S, id: ItemId, priority: i16) {
    store
        .mint_item(NewItem {
            id,
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: format!("queue order at priority {priority}"),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands");
}

/// `box_id`'s queue on Postgres and on `mem`, asserted equal (positions included), as item ids.
async fn queue_alike(pg: &PgStore, mem: &htui_core::store::MemStore, box_id: BoxId) -> Vec<ItemId> {
    let entries = pg.queue_entries(box_id).await.expect("queue_entries");
    assert_eq!(
        entries,
        mem.queue_entries(box_id).await.expect("queue_entries"),
        "same entries, same order, same positions"
    );
    entries.into_iter().map(|entry| entry.item_id).collect()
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

/// The ids and instant [`plant_queue_facts`] writes under, shared by both stores.
struct QueueFacts {
    at: DateTime<Utc>,
    laptop: BoxId,
    cancelled: RunId,
    latest: RunId,
    chat: RunId,
    laptop_run: RunId,
    steps: [StepId; 3],
    notes: [htui_core::model::NoteId; 2],
}

impl QueueFacts {
    fn new() -> Self {
        Self {
            at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
            laptop: BoxId::new(),
            cancelled: RunId::new(),
            latest: RunId::new(),
            chat: RunId::new(),
            laptop_run: RunId::new(),
            steps: [StepId::new(), StepId::new(), StepId::new()],
            notes: [
                htui_core::model::NoteId::new(),
                htui_core::model::NoteId::new(),
            ],
        }
    }
}

/// The edges out of `HTUI_ANA_2` both stores plant: `(to, kind, tombstoned)`. `TOOL-1` (awaiting
/// approval) and `FEAT-1` (in progress) are its open blockers, and so is `agy` `FEAT-1` (open):
/// another project's item with the same key, which lists `FEAT-1` once, not twice. `ANA-1` is
/// done, the `FEAT-3` edge is tombstoned and `FEAT-2`'s is `relates`.
const QUEUE_EDGES: [(ItemId, htui_core::model::LinkKind, bool); 6] = [
    (
        ids::HTUI_TOOL_1,
        htui_core::model::LinkKind::BlockedBy,
        false,
    ),
    (
        ids::HTUI_FEAT_1,
        htui_core::model::LinkKind::BlockedBy,
        false,
    ),
    (
        ids::AGY_FEAT_1,
        htui_core::model::LinkKind::BlockedBy,
        false,
    ),
    (
        ids::HTUI_ANA_1,
        htui_core::model::LinkKind::BlockedBy,
        false,
    ),
    (
        ids::HTUI_FEAT_3,
        htui_core::model::LinkKind::BlockedBy,
        true,
    ),
    (ids::HTUI_FEAT_2, htui_core::model::LinkKind::Relates, false),
];

/// `MemStore::demo()` plus `facts.laptop` (`LAPTOP-B`), [`QUEUE_EDGES`] and `facts.chat`: a chat
/// run on `HTUI_ANA_2` queued after every graph run [`plant_queue_facts`] writes, which
/// `queue_rows` must take neither for the latest run nor for `latest_run_status` (MOD-144: both
/// are graph runs only). `NewRun` has no kind, so it is planted here, already `done`.
fn queue_facts_mem(facts: &QueueFacts) -> htui_core::store::MemStore {
    let mut data = htui_core::fixtures::demo_data();
    let mut laptop = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the demo box")
        .clone();
    laptop.id = facts.laptop;
    laptop.hostname = "LAPTOP-B".to_owned();
    data.boxes.push(laptop);
    for (to, kind, tombstoned) in QUEUE_EDGES {
        data.links.push(htui_core::model::ItemLink {
            from_item_id: ids::HTUI_ANA_2,
            to_item_id: to,
            kind,
            proposed_by_step_id: None,
            created_at: facts.at,
            updated_at: facts.at,
            deleted_at: tombstoned.then_some(facts.at),
        });
    }
    let chat_at = facts.at + TimeDelta::seconds(2);
    data.runs.push(htui_core::model::Run {
        workspace_id: None,
        id: facts.chat,
        project_id: ids::PROJECT_HTUI,
        item_id: Some(ids::HTUI_ANA_2),
        kind: htui_core::model::RunKind::Chat,
        mode: RunMode::Manual,
        status: RunStatus::Done,
        target_box_id: ids::BOX,
        executing_box_id: None,
        graph_snapshot: None,
        started_by: ids::USER,
        queued_at: chat_at,
        started_at: Some(chat_at),
        finished_at: Some(chat_at),
        failure: None,
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: chat_at,
        target_id: None,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    });
    htui_core::store::MemStore::from_demo(data)
}

/// The Postgres twin of [`queue_facts_mem`]'s additions, by raw inserts.
async fn queue_facts_pg(pool: &PgPool, facts: &QueueFacts) {
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'LAPTOP-B', 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(facts.laptop.as_uuid())
    .bind(ids::USER.as_uuid())
    .execute(pool)
    .await
    .expect("plant LAPTOP-B");
    for (to, kind, tombstoned) in QUEUE_EDGES {
        sqlx::query(
            "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at, \
             deleted_at) VALUES ($1, $2, $3, $4, $4, $5)",
        )
        .bind(ids::HTUI_ANA_2.as_uuid())
        .bind(to.as_uuid())
        .bind(kind.as_str())
        .bind(facts.at)
        .bind(tombstoned.then_some(facts.at))
        .execute(pool)
        .await
        .expect("plant an edge");
    }
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         graph_snapshot, started_by, queued_at, started_at, finished_at, updated_at) \
         VALUES ($1, $2, $3, 'chat', 'manual', 'done', $4, NULL, $5, $6, $6, $6, $6)",
    )
    .bind(facts.chat.as_uuid())
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(ids::HTUI_ANA_2.as_uuid())
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(facts.at + TimeDelta::seconds(2))
    .execute(pool)
    .await
    .expect("plant the chat run");
}

/// The runs, steps and notes `queue_rows` reads, through the trait so both stores take the same
/// ids and instants: on `HTUI_ANA_2` a cancelled graph run then a later queued one, and two
/// notes; on `AGY_FIX_1` a run targeted at `LAPTOP-B` with steps at positions 0 (pending), 2 and 1
/// (both parked).
async fn plant_queue_facts<S: htui_core::store::WriteStore>(store: &S, facts: &QueueFacts) {
    use htui_core::model::{NewNote, NewRunStep, StepStatus};

    let at = facts.at;
    store
        .create_run(NewRun {
            id: facts.cancelled,
            queued_at: at,
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("the first run");
    store
        .finish_run(facts.cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect("cancel it");
    store
        .create_run(NewRun {
            id: facts.latest,
            queued_at: at + TimeDelta::seconds(1),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("the latest run");
    for (index, (id, body)) in facts
        .notes
        .into_iter()
        .zip(["the earlier note", "the later note"])
        .enumerate()
    {
        store
            .add_note(NewNote {
                id,
                item_id: ids::HTUI_ANA_2,
                body: body.to_owned(),
                created_by: ids::USER,
                box_id: None,
                via_step_id: None,
                created_at: at + TimeDelta::seconds(i64::try_from(index).expect("small")),
            })
            .await
            .expect("the note lands");
    }
    store
        .create_run(NewRun {
            id: facts.laptop_run,
            project_id: ids::PROJECT_AGY,
            target_box_id: facts.laptop,
            queued_at: at,
            ..race_run(ids::AGY_FIX_1)
        })
        .await
        .expect("the LAPTOP-B run");
    for (step, (position, park)) in facts
        .steps
        .into_iter()
        .zip([(0, false), (2, true), (1, true)])
    {
        store
            .create_step(NewRunStep {
                id: step,
                run_id: facts.laptop_run,
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("the step");
        if park {
            for (from, to) in [
                (StepStatus::Pending, StepStatus::Running),
                (StepStatus::Running, StepStatus::AwaitingApproval),
            ] {
                assert!(
                    store
                        .transition_step(step, from, to, at)
                        .await
                        .expect("the step moves")
                );
            }
        }
    }
}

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

/// MOD-137 D3, blueprint F6: a graph whose owner names no row, or an override outside a project,
/// is refused in `MemStore`'s sentence, owner first, never as a raw `23503`/`23514`.
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_owner_refusal_reads_as_mem_store_words_it() {
    use htui_core::model::{GraphScope, NewStepGraph, StepGraphId};
    use htui_core::store::MemStore;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = MemStore::demo();
    let new = |scope: GraphScope, is_override: bool| NewStepGraph {
        id: StepGraphId::new(),
        scope,
        name: "owned".to_owned(),
        description: String::new(),
        is_override,
    };
    let (project, workspace) = (ProjectId::new(), WorkspaceId::new());
    for (case, graph) in [
        ("unknown project", new(GraphScope::Project(project), false)),
        (
            "unknown workspace",
            new(GraphScope::Workspace(workspace), false),
        ),
        (
            "override in an unknown workspace",
            new(GraphScope::Workspace(workspace), true),
        ),
        (
            "override in a workspace",
            new(GraphScope::Workspace(ids::WORKSPACE_PLATFORM), true),
        ),
        ("override in the library", new(GraphScope::Library, true)),
    ] {
        let pg = db.store.create_step_graph(graph.clone()).await;
        let expected = mem.create_step_graph(graph).await;
        assert!(
            matches!(expected, Err(htui_core::store::StoreError::Constraint(_))),
            "{case}: MemStore refuses ({expected:?})"
        );
        assert_eq!(pg, expected, "{case}: both stores word it the same");
    }

    db.drop_db().await;
}

/// MOD-137 blueprint F7 (§T3.6): every graph-content writer bumps `revision` as the first
/// statement of its transaction, so a `replace_graph` that arrives while a phase write holds the
/// graph row waits on that row lock and, once the phase write commits, answers `Stale` (its
/// revision moved), never a deadlock (`40P01`) or a write over the other.
#[tokio::test(flavor = "multi_thread")]
async fn replace_graph_waits_for_a_concurrent_phase_write() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let review = htui_feature_phase(&db.store, "review").await;
    let before = db
        .store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("read the feature graph")
        .expect("the fixture's feature graph");
    let revision = before.graph.revision;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "UPDATE step_graph g SET revision = g.revision + 1 FROM step_graph_phase p \
         WHERE p.id = $1 AND g.id = p.graph_id",
    )
    .bind(review.id.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing bump, graph row first");
    sqlx::query("UPDATE step_graph_phase SET gate_hard = true WHERE id = $1")
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing phase write");

    let store = db.store.clone();
    let mut written = before.clone();
    written.graph.description = "never written".to_owned();
    let replacing = tokio::spawn(async move {
        store
            .replace_graph(ids::GRAPH_HTUI_FEAT, revision, written)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !replacing.is_finished(),
        "replace_graph waits on the graph row the phase write holds"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), replacing)
        .await
        .expect("replace_graph finishes once the phase write commits")
        .expect("the replace task");
    match answer {
        Ok(CasOutcome::Stale(current)) => {
            assert_eq!(
                current.graph.revision,
                revision + 1,
                "Stale carries the revision the phase write moved"
            );
            assert_eq!(
                current.graph.description, before.graph.description,
                "the stale replace wrote nothing"
            );
            assert!(
                current
                    .nodes
                    .iter()
                    .any(|node| node.phase.id == review.id && node.phase.gate_hard),
                "Stale carries the committed phase write"
            );
        }
        other => panic!("a replace behind a phase write is Stale, got {other:?}"),
    }

    db.drop_db().await;
}

/// The graph `revision` as `graph_body` reads it.
async fn graph_revision(store: &PgStore, graph: htui_core::model::StepGraphId) -> i64 {
    store
        .graph_body(graph)
        .await
        .expect("read the graph")
        .expect("the graph exists")
        .graph
        .revision
}

/// A new phase of `graph` at `position`, every other column copied from `like`, written through
/// `create_phase`.
async fn scratch_phase(
    store: &PgStore,
    like: &htui_core::model::StepGraphPhase,
    position: i32,
) -> htui_core::model::StepGraphPhase {
    store
        .create_phase(&htui_core::model::StepGraphPhase {
            id: htui_core::model::PhaseId::new(),
            position,
            name: format!("race-{position}"),
            ..like.clone()
        })
        .await
        .expect("create a scratch phase")
}

/// MOD-137 review R1 A-M1: a second connection bumps `graph` (holding its row) and runs `sql`
/// with `row` bound, the concurrent delete; then `write` starts, and once it waits on the graph
/// row the second connection commits. Answers what `write` answered.
async fn behind_a_concurrent_graph_delete<T: Send + 'static>(
    url: &str,
    graph: htui_core::model::StepGraphId,
    sql: &'static str,
    row: uuid::Uuid,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let mut racer = PgConnection::connect(url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump, graph row first");
    sqlx::query(sql)
        .bind(row)
        .execute(&mut racer)
        .await
        .expect("the racing delete");
    let writing = tokio::spawn(write);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !writing.is_finished(),
        "the writer waits on the graph row the racer holds"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");
    tokio::time::timeout(std::time::Duration::from_secs(5), writing)
        .await
        .expect("the writer finishes once the racer commits")
        .expect("the writer task")
}

/// MOD-137 review R1 A-M1: the bump's `UPDATE step_graph ... FROM step_graph_phase` (or
/// `step_graph_edge`) re-checks only the graph row after waiting on its lock and reuses the
/// joined row it read before the wait, so the bump lands for a phase or edge a concurrent
/// transaction deleted. A new statement after the bump decides existence: each writer answers
/// `NotFound` for its own entity and rolls its bump back (the revision moved once, the racer's).
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_write_behind_a_concurrent_delete_answers_not_found() {
    use htui_core::model::PhasePatch;
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let like = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases")
        .into_iter()
        .next()
        .expect("the feature graph has phases");
    let not_found = |answer: &Result<(), StoreError>, entity: &str| matches!(answer, Err(StoreError::NotFound { entity: e, .. }) if *e == entity);

    // delete_edge
    let edge = db
        .store
        .graph_edges(graph)
        .await
        .expect("read the feature graph's edges")
        .first()
        .map(|edge| edge.id)
        .expect("the feature graph has edges");
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_edge WHERE id = $1",
        edge.as_uuid(),
        async move { store.delete_edge(edge).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_edge"),
        "delete_edge behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_edge rolled its bump back"
    );

    // delete_phase_agents
    let phase = scratch_phase(&db.store, &like, 101).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move { store.delete_phase_agents(phase.id).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_phase"),
        "delete_phase_agents behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_phase_agents rolled its bump back"
    );

    // delete_phase
    let phase = scratch_phase(&db.store, &like, 102).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move { store.delete_phase(phase.id).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_phase"),
        "delete_phase behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_phase rolled its bump back"
    );

    // update_phase
    let phase = scratch_phase(&db.store, &like, 103).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move {
            store
                .update_phase(
                    phase.id,
                    phase.updated_at,
                    PhasePatch {
                        gate_hard: Some(!phase.gate_hard),
                        ..PhasePatch::default()
                    },
                )
                .await
        },
    )
    .await;
    assert!(
        matches!(
            answer,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "update_phase behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "update_phase rolled its bump back"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L1: a second connection holds `graph`'s row `FOR NO KEY UPDATE`; `write`
/// starts and must wait on it; then, under a short `lock_timeout`, the second connection takes
/// `phase`'s row `FOR UPDATE`, which succeeds only if the writer has not touched the phase before
/// its bump (blueprint §1.4, F7: graph row first). Answers what `write` answered once the second
/// connection commits.
async fn the_writer_bumps_before_it_touches_the_phase<T: Send + 'static>(
    url: &str,
    graph: htui_core::model::StepGraphId,
    phase: htui_core::model::PhaseId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let mut racer = PgConnection::connect(url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("SELECT 1 FROM step_graph WHERE id = $1 FOR NO KEY UPDATE")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("hold the graph row");
    let writing = tokio::spawn(write);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !writing.is_finished(),
        "the writer waits on the graph row the racer holds"
    );
    sqlx::raw_sql("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut racer)
        .await
        .expect("a short lock_timeout");
    let locked = sqlx::query("SELECT 1 FROM step_graph_phase WHERE id = $1 FOR UPDATE")
        .bind(phase.as_uuid())
        .fetch_optional(&mut racer)
        .await;
    assert!(
        matches!(locked, Ok(Some(_))),
        "the phase row is free while the writer waits on the graph row, got {locked:?}"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");
    tokio::time::timeout(std::time::Duration::from_secs(5), writing)
        .await
        .expect("the writer finishes once the racer commits")
        .expect("the writer task")
}

/// MOD-137 review R1 A-L1: the real writers keep F7's lock order, graph row before phase row,
/// which `replace_graph_waits_for_a_concurrent_phase_write` only plays with raw SQL.
#[tokio::test(flavor = "multi_thread")]
async fn graph_writers_lock_the_graph_row_before_the_phase_row() {
    use htui_core::model::{PhaseAgent, PhasePatch};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let like = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases")
        .into_iter()
        .next()
        .expect("the feature graph has phases");

    let phase = scratch_phase(&db.store, &like, 111).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store
                .update_phase(
                    phase.id,
                    phase.updated_at,
                    PhasePatch {
                        gate_hard: Some(!phase.gate_hard),
                        ..PhasePatch::default()
                    },
                )
                .await
        })
        .await;
    assert!(
        matches!(answer, Ok(CasOutcome::Applied(_))),
        "update_phase lands after the wait, got {answer:?}"
    );

    let phase = scratch_phase(&db.store, &like, 112).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store
                .create_phase_agents(
                    phase.id,
                    &[PhaseAgent {
                        phase_id: phase.id,
                        position: 0,
                        agent_id: ids::AGENT_CLAUDE,
                        model: "opus".to_owned(),
                    }],
                )
                .await
        })
        .await;
    assert!(
        answer.is_ok(),
        "create_phase_agents lands after the wait, got {answer:?}"
    );

    let phase = scratch_phase(&db.store, &like, 113).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store.delete_phase(phase.id).await
        })
        .await;
    assert!(
        answer.is_ok(),
        "delete_phase lands after the wait, got {answer:?}"
    );

    db.drop_db().await;
}

/// Waits, polling from `pool` (outside any racer transaction, whose `pg_stat_activity` view would
/// be frozen at its first read), until another backend of this database waits on a lock in a
/// statement containing `statement`.
async fn a_backend_waits_on_a_lock_in(pool: &PgPool, statement: &str) {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND pid <> pg_backend_pid() \
                AND wait_event_type = 'Lock' AND strpos(query, $1) > 0",
        )
        .bind(statement)
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("no backend came to wait on a lock in `{statement}`");
}

/// On `racer`, a new phase `id` of `from`'s graph at `position` named `name`, every other column
/// copied from `from`, and never a palette node.
async fn racer_copies_phase(
    racer: &mut PgConnection,
    from: htui_core::model::PhaseId,
    id: htui_core::model::PhaseId,
    position: i32,
    name: &str,
) {
    sqlx::query(
        "INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, gate_hard, \
                retry_limit, input_kinds, output_kind, isolation, command_queue, verify_command, \
                template_name, template_version, token_budget, persona_id, split, palette, \
                plan_scope, planner_persona_id, planner_agent_id, planner_model, \
                integrate_persona_id, integrate_agent_id, integrate_model, max_parts, \
                deadline_seconds, judge_agent_id, judge_model) \
         SELECT $1, graph_id, $2, $3, fan_out, gate, gate_hard, retry_limit, input_kinds, \
                output_kind, isolation, command_queue, verify_command, template_name, \
                template_version, token_budget, persona_id, split, false, plan_scope, \
                planner_persona_id, planner_agent_id, planner_model, integrate_persona_id, \
                integrate_agent_id, integrate_model, max_parts, deadline_seconds, \
                judge_agent_id, judge_model \
           FROM step_graph_phase WHERE id = $4",
    )
    .bind(id.as_uuid())
    .bind(position)
    .bind(name)
    .bind(from.as_uuid())
    .execute(racer)
    .await
    .expect("the racing phase insert");
}

/// On `racer`, one `step_graph_edge` row as `edge` carries it (a default edge: no predicate).
async fn racer_inserts_edge(racer: &mut PgConnection, edge: &htui_core::model::StepGraphEdge) {
    assert!(edge.predicate.is_none(), "the racer writes default edges");
    sqlx::query(
        "INSERT INTO step_graph_edge (id, graph_id, from_phase_id, to_phase_id, kind, loop_limit) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(edge.id.as_uuid())
    .bind(edge.graph_id.as_uuid())
    .bind(edge.from.as_uuid())
    .bind(edge.to.as_uuid())
    .bind(edge.kind.as_str())
    .bind(edge.loop_limit)
    .execute(racer)
    .await
    .expect("the racing edge insert");
}

/// MOD-138 D7's edge shape, `(from, to, kind, loop_limit, predicate is none)`, as a sorted
/// multiset so two edge lists compare without their ids.
fn edge_shapes(
    edges: &[htui_core::model::StepGraphEdge],
) -> Vec<(String, String, &'static str, Option<i32>, bool)> {
    let mut shapes: Vec<_> = edges
        .iter()
        .map(|edge| {
            (
                edge.from.to_string(),
                edge.to.to_string(),
                edge.kind.as_str(),
                edge.loop_limit,
                edge.predicate.is_none(),
            )
        })
        .collect();
    shapes.sort();
    shapes
}

/// MOD-138 D7: the default edges of `phases`' non-palette nodes, the rule `create_phase` follows.
fn default_edges_of(
    phases: &[htui_core::model::StepGraphPhase],
) -> Vec<htui_core::model::StepGraphEdge> {
    let mut linear: Vec<_> = phases
        .iter()
        .filter(|phase| !phase.palette)
        .cloned()
        .collect();
    linear.sort_by_key(|phase| phase.position);
    htui_core::seed::default_edges(&linear, htui_core::model::EdgeId::new)
}

/// MOD-138 M1 review R1 P3, F7: `resolve_graph` reads phases and edges in one `REPEATABLE READ`
/// snapshot. A racer holds `step_graph_edge` `ACCESS EXCLUSIVE`, so `resolve_graph` takes its
/// snapshot (the item, graph and phase reads) and then blocks at the edge read; the racer then
/// moves a phase (a copy under a new id and position, the original deleted) and re-points its
/// edges to the copy, consistently, and commits. The resolve answers the graph as it stood
/// before that commit, phases and edges of one read, never edges naming a phase the read lacks
/// (what `htui_orch::graph::live_graph_refusal` refuses as "moved while it was being resolved").
/// At `READ COMMITTED` the edge read would see the racer's edges, which name the copy.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_reads_phases_and_edges_in_one_snapshot() {
    use htui_core::model::{PhaseId, StepGraphEdge};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    let start = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let like = start
        .phases
        .iter()
        .map(|row| &row.phase)
        .find(|phase| !phase.palette)
        .cloned()
        .expect("the graph has a linear phase");
    // A fresh phase, so nothing outside the graph references the one the racer deletes; D7 links
    // it into the default chain.
    let moving = scratch_phase(&db.store, &like, 131).await;
    let before = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let graph = before.graph.id;
    let moving_edges: Vec<StepGraphEdge> = before
        .edges
        .iter()
        .filter(|edge| edge.from == moving.id || edge.to == moving.id)
        .cloned()
        .collect();
    assert!(
        !moving_edges.is_empty(),
        "the scratch phase is linked by the default edges"
    );

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::raw_sql("LOCK TABLE step_graph_edge IN ACCESS EXCLUSIVE MODE")
        .execute(&mut racer)
        .await
        .expect("hold step_graph_edge on the racing connection");
    let store = db.store.clone();
    let resolving = tokio::spawn(async move { store.resolve_graph(item).await });
    a_backend_waits_on_a_lock_in(&db.pool, "step_graph_edge").await;
    assert!(
        !resolving.is_finished(),
        "resolve_graph waits at the edge read, its snapshot already taken"
    );

    // The move, as a graph writer would make it: graph row first, then the phase, then the edges.
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump");
    let moved = PhaseId::new();
    racer_copies_phase(&mut racer, moving.id, moved, 132, "race-moved").await;
    sqlx::query("DELETE FROM step_graph_phase WHERE id = $1")
        .bind(moving.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing delete, its edges cascading");
    let re_point = |id: PhaseId| if id == moving.id { moved } else { id };
    for edge in &moving_edges {
        racer_inserts_edge(
            &mut racer,
            &StepGraphEdge {
                id: htui_core::model::EdgeId::new(),
                from: re_point(edge.from),
                to: re_point(edge.to),
                ..edge.clone()
            },
        )
        .await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), resolving)
        .await
        .expect("resolve_graph finishes once the racer commits")
        .expect("the resolve task")
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let read = |id: PhaseId| answer.phases.iter().any(|row| row.phase.id == id);
    assert!(
        answer
            .edges
            .iter()
            .all(|edge| read(edge.from) && read(edge.to)),
        "every edge names a phase of the same read (never `moved while it was being resolved`), \
         got {answer:?}"
    );
    assert_eq!(
        answer, before,
        "resolve_graph answers the graph as its snapshot saw it, before the racer's commit"
    );

    // The racer's move did land: a fresh resolve sees the copy, not the original.
    let after = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    assert!(
        after.phases.iter().any(|row| row.phase.id == moved)
            && after.phases.iter().all(|row| row.phase.id != moving.id),
        "the racer moved the phase"
    );
    assert!(
        after
            .edges
            .iter()
            .any(|edge| edge.from == moved || edge.to == moved),
        "the racer re-pointed the edges to the moved phase"
    );

    db.drop_db().await;
}

/// MOD-138 M1 review R1 P3, D7: `create_phase` keeps F7's lock order (graph row first, no phase
/// row touched before its bump) and derives the default edges from the phases as they stand once
/// it holds the graph row. A racer bumps the graph (holding its row), and while `create_phase`
/// waits on it inserts a phase of its own and re-derives the default edges over it, then commits:
/// the waiting `create_phase` re-reads that shape, so the graph ends default-edged over both new
/// phases, never over a shape read before the wait.
#[tokio::test(flavor = "multi_thread")]
async fn create_phase_behind_a_racing_phase_insert_derives_edges_from_the_final_phases() {
    use htui_core::model::{PhaseId, StepGraphPhase};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let phases = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases");
    let like = phases
        .iter()
        .find(|phase| !phase.palette)
        .cloned()
        .expect("the feature graph has a linear phase");
    assert_eq!(
        edge_shapes(
            &db.store
                .graph_edges(graph)
                .await
                .expect("read the feature graph's edges")
        ),
        edge_shapes(&default_edges_of(&phases)),
        "the feature graph starts default-edged"
    );
    let racing = StepGraphPhase {
        id: PhaseId::new(),
        position: 121,
        name: "race-121".to_owned(),
        palette: false,
        ..like.clone()
    };
    let waiting = StepGraphPhase {
        id: PhaseId::new(),
        position: 122,
        name: "race-122".to_owned(),
        palette: false,
        ..like.clone()
    };

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump, graph row first");
    let store = db.store.clone();
    let creating = {
        let waiting = waiting.clone();
        tokio::spawn(async move { store.create_phase(&waiting).await })
    };
    a_backend_waits_on_a_lock_in(&db.pool, "UPDATE step_graph SET revision").await;
    assert!(
        !creating.is_finished(),
        "create_phase waits on the graph row the racer holds"
    );
    sqlx::raw_sql("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut racer)
        .await
        .expect("a short lock_timeout");
    let locked = sqlx::query("SELECT 1 FROM step_graph_phase WHERE id = $1 FOR UPDATE")
        .bind(like.id.as_uuid())
        .fetch_optional(&mut racer)
        .await;
    assert!(
        matches!(locked, Ok(Some(_))),
        "no phase row is held while create_phase waits on the graph row, got {locked:?}"
    );

    racer_copies_phase(
        &mut racer,
        like.id,
        racing.id,
        racing.position,
        &racing.name,
    )
    .await;
    let mut raced = phases.clone();
    raced.push(racing.clone());
    sqlx::query("DELETE FROM step_graph_edge WHERE graph_id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racer clears the edges");
    for edge in default_edges_of(&raced) {
        racer_inserts_edge(&mut racer, &edge).await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), creating)
        .await
        .expect("create_phase finishes once the racer commits")
        .expect("the create task");
    assert!(
        answer.is_ok(),
        "create_phase lands after the wait, got {answer:?}"
    );

    let after = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases");
    assert!(
        after.iter().any(|phase| phase.id == racing.id)
            && after.iter().any(|phase| phase.id == waiting.id),
        "both new phases are stored"
    );
    let edges = db
        .store
        .graph_edges(graph)
        .await
        .expect("read the feature graph's edges");
    assert_eq!(
        edge_shapes(&edges),
        edge_shapes(&default_edges_of(&after)),
        "create_phase re-derived the default edges from the final phases, the racer's included"
    );
    assert!(
        edges
            .iter()
            .any(|edge| edge.from == racing.id && edge.to == waiting.id),
        "the chain runs through the racer's phase into the waiting writer's"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L3: a graph name committed after `replace_graph`'s name pre-read (step 3)
/// reaches step 7's `UPDATE` as the scope unique's `23505`, and is worded as the pre-read words
/// it, never as raw driver text.
#[tokio::test(flavor = "multi_thread")]
async fn replace_graph_words_a_name_taken_behind_its_pre_read() {
    use htui_core::model::GraphScope;
    use htui_core::store::{StoreError, graph_name_is_taken};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let mut body = db
        .store
        .graph_body(graph)
        .await
        .expect("read the feature graph")
        .expect("the fixture's feature graph");
    let revision = body.graph.revision;
    body.graph.name = "taken-late".to_owned();

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO step_graph (id, project_id, name, description) VALUES ($1, $2, 'taken-late', '')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(ids::PROJECT_HTUI.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing graph, not yet committed");

    let store = db.store.clone();
    let replacing = tokio::spawn(async move { store.replace_graph(graph, revision, body).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !replacing.is_finished(),
        "the rename waits on the uncommitted name in the scope's unique index"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), replacing)
        .await
        .expect("replace_graph finishes once the racer commits")
        .expect("the replace task");
    assert_eq!(
        answer,
        Err(StoreError::Constraint(graph_name_is_taken(
            "taken-late",
            GraphScope::Project(ids::PROJECT_HTUI),
        ))),
        "the lost race reads as the pre-read's sentence"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        revision,
        "the refused replace wrote nothing"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L5: `load_demo` writes every column a fixture graph and phase carry, so a
/// demo with MOD-137 D7's node columns (or a moved revision) loads as `MemStore::from_demo` holds
/// it, never with those columns silently at their defaults.
#[tokio::test(flavor = "multi_thread")]
async fn load_demo_keeps_every_graph_and_phase_column() {
    use htui_core::model::{PlanScope, Split};

    let Some(mut db) = common::fresh_db().await else {
        return;
    };
    let mut data = htui_core::fixtures::demo_data();
    let phase = data
        .phases
        .iter_mut()
        .find(|row| row.id == ids::PHASE_HTUI_IMPLEMENT)
        .expect("the fixture's implement phase");
    phase.split = Split::Divide;
    phase.fan_out = 1;
    phase.palette = true;
    phase.plan_scope = Some(PlanScope::Graph);
    phase.planner_persona_id = Some(ids::PERSONA_REVIEWER);
    phase.planner_agent_id = Some(ids::AGENT_CLAUDE);
    phase.planner_model = Some("opus".to_owned());
    phase.integrate_persona_id = Some(ids::PERSONA_ARCHITECT);
    phase.integrate_agent_id = Some(ids::AGENT_AGY);
    phase.integrate_model = Some("sonnet".to_owned());
    phase.max_parts = Some(3);
    phase.deadline_seconds = Some(900);
    // Review R1 A-L1: an agent and a model no other column holds, so a swapped bind reads back
    // wrong.
    phase.judge_agent_id = Some(ids::AGENT_CLAUDE_CLI);
    phase.judge_model = Some("haiku".to_owned());
    let phase = phase.clone();
    let graph = data
        .graphs
        .iter_mut()
        .find(|row| row.id == phase.graph_id)
        .expect("the implement phase's graph");
    graph.revision = 7;
    graph.is_override = true;
    let graph = graph.clone();

    db.store.load_demo(&data).await.expect("load the demo");
    let body = db
        .store
        .graph_body(graph.id)
        .await
        .expect("read the graph")
        .expect("the graph loaded");
    assert_eq!(body.graph, graph, "every step_graph column loaded");
    assert_eq!(
        body.nodes
            .iter()
            .find(|node| node.phase.id == phase.id)
            .map(|node| &node.phase),
        Some(&phase),
        "every step_graph_phase column loaded"
    );

    db.drop_db().await;
}

/// MOD-141 M2 D2: `phase_fk_refused` maps the judge's foreign key by the name Postgres gave
/// it (0003 declared `REFERENCES agent(id)` with no `CONSTRAINT`); a renamed key fails here.
#[tokio::test(flavor = "multi_thread")]
async fn the_judge_agent_foreign_key_has_the_name_the_writer_maps() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let name: String = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint \
          WHERE conrelid = 'step_graph_phase'::regclass AND contype = 'f' \
            AND conkey = ARRAY[(SELECT attnum FROM pg_attribute \
                                 WHERE attrelid = 'step_graph_phase'::regclass \
                                   AND attname = 'judge_agent_id')]",
    )
    .fetch_one(&db.pool)
    .await
    .expect("one foreign key on judge_agent_id");
    assert_eq!(name, "step_graph_phase_judge_agent_id_fkey");
    db.drop_db().await;
}

/// MOD-147 V3: the two inherent listers read through membership, so neither lists a scope row:
/// `workspaces()` gives Platform its two member projects and Graphics its one, and `projects`
/// over a workspace's scope answers its members only, while the scope row is still a `project`.
#[tokio::test]
async fn workspaces_and_projects_never_list_a_scope_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let scope_rows = [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS];
    let workspaces = db.store.workspaces().await.expect("workspaces");
    for workspace in &workspaces {
        assert!(
            workspace
                .projects
                .iter()
                .all(|project| !scope_rows.contains(&project.project_id)
                    && !project.slug.starts_with('@')),
            "`{}` lists no scope row: {:?}",
            workspace.slug,
            workspace.projects
        );
        let scope = htui_core::model::Scope::from_workspace(workspace);
        let listed = db.store.projects(&scope).await.expect("projects");
        assert!(
            listed
                .iter()
                .all(|project| !scope_rows.contains(&project.project_id)),
            "`{}`'s scope lists no scope row: {listed:?}",
            workspace.slug
        );
    }
    let platform = workspaces
        .iter()
        .find(|ws| ws.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("Platform");
    assert_eq!(
        platform
            .projects
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "Platform's members, and nothing else"
    );
    // Asked about the scope row directly, `projects` still answers members only: it reads
    // through `workspace_project`, and the scope row is never a member.
    let asked = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![
            ids::PROJECT_HTUI,
            ids::PROJECT_AGY,
            ids::PROJECT_SCOPE_PLATFORM,
        ],
    };
    assert_eq!(
        db.store
            .projects(&asked)
            .await
            .expect("projects")
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "a scope naming the scope row still lists Platform's members only"
    );
    for (workspace, scope) in [
        (ids::WORKSPACE_PLATFORM, ids::PROJECT_SCOPE_PLATFORM),
        (ids::WORKSPACE_GRAPHICS, ids::PROJECT_SCOPE_GRAPHICS),
    ] {
        let row = db
            .store
            .project(scope)
            .await
            .expect("project")
            .expect("the scope row is a project");
        assert_eq!(row.owner_workspace_id, Some(workspace));
        assert_eq!(
            db.store
                .scope_project(workspace)
                .await
                .expect("scope_project"),
            Some(scope)
        );
    }

    db.drop_db().await;
}

/// MOD-147 D2 (the `document_versions_do_not_collide_under_contention` pattern): two writers
/// arriving together at one `(project, kind)` owner document get consecutive versions, never the
/// same one. `write_owner_document` takes the project row `FOR NO KEY UPDATE` before its
/// `COALESCE(MAX(version), 0) + 1`; without it both read `MAX = 0` and the second insert hits
/// `uq_document_owner_kind_version`.
#[tokio::test(flavor = "multi_thread")]
async fn owner_document_versions_do_not_collide_under_contention() {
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

    let goals = |title: &str| htui_core::model::NewOwnerDocument {
        id: htui_core::model::DocumentId::new(),
        project_id: ids::PROJECT_SCOPE_PLATFORM,
        kind: "goals".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        created_by: ids::USER,
        created_at: Utc::now(),
    };

    let (one, two) = tokio::join!(
        left.write_owner_document(goals("Left")),
        right.write_owner_document(goals("Right")),
    );
    let mut versions = [
        one.expect("the first write must not fail").version,
        two.expect("the second write must not fail").version,
    ];
    versions.sort_unstable();
    assert_eq!(versions, [1, 2], "never 1 twice");

    let stored: Vec<i32> = sqlx::query_scalar(
        "SELECT version FROM document WHERE project_id = $1 AND item_id IS NULL \
         AND kind = 'goals' ORDER BY version",
    )
    .bind(ids::PROJECT_SCOPE_PLATFORM.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the versions back");
    assert_eq!(stored, [1, 2], "and the table agrees: no gap, no repeat");
    assert_eq!(
        db.store
            .owner_documents(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect("owner_documents")
            .iter()
            .map(|doc| doc.version)
            .collect::<Vec<_>>(),
        [1, 2]
    );

    db.drop_db().await;
}

/// MOD-147 M1 R1 (L3): a workspace whose scope row is missing — a rename that raced the bootstrap,
/// or a row deleted by hand — gets it back on its next slug or name edit, in the edit's own
/// transaction: the scope-row `UPDATE` matches nothing, so `insert_scope_row` runs instead and the
/// row carries the new `@<slug>` and name, with its `WS` seed.
#[tokio::test]
async fn workspace_rename_restores_a_missing_scope_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let created = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "healer".to_owned(),
            name: "Healer".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the create lands");
    sqlx::query("DELETE FROM project WHERE owner_workspace_id = $1")
        .bind(created.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("drop the scope row by hand");
    assert_eq!(
        db.store
            .scope_project(created.id)
            .await
            .expect("scope_project"),
        None,
        "the scope row is gone"
    );

    let CasOutcome::Applied(renamed) = db
        .store
        .update_workspace(
            created.id,
            created.updated_at,
            WorkspacePatch {
                slug: Some("mended".to_owned()),
                name: Some("Mended".to_owned()),
                ..WorkspacePatch::default()
            },
        )
        .await
        .expect("the rename lands")
    else {
        panic!("the rename applies");
    };
    assert_eq!(renamed.slug, "mended");

    let scope = db
        .store
        .scope_project(created.id)
        .await
        .expect("scope_project")
        .expect("the rename put the scope row back");
    let row = db
        .store
        .project(scope)
        .await
        .expect("project")
        .expect("the scope row is a project");
    assert_eq!(
        (row.slug.as_str(), row.name.as_str(), row.owner_workspace_id),
        ("@mended", "Mended", Some(created.id)),
        "the restored scope row follows the new slug and name"
    );
    assert_eq!(
        db.store
            .item_kinds(scope)
            .await
            .expect("item_kinds")
            .iter()
            .map(|kind| kind.prefix.as_str())
            .collect::<Vec<_>>(),
        ["WS"],
        "with its `WS` seed"
    );

    db.drop_db().await;
}

/// MOD-130 M1 T4 (D14, P8): a target a run references is never deleted. The run is planted with
/// `target_id` and `target_source = 'item'` through SQL (M2 writes them); `delete_target` answers
/// `target_has_runs` before the statement, so no `23503`/`23001` reaches the caller, and the row
/// stays.
#[tokio::test(flavor = "multi_thread")]
async fn delete_target_refuses_one_with_run_history() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "history docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");
    let run = db
        .store
        .create_run(race_run(ids::HTUI_ANA_2))
        .await
        .expect("queue a graph run");
    sqlx::query("UPDATE run SET target_id = $1, target_source = 'item' WHERE id = $2")
        .bind(target.id.as_uuid())
        .bind(run.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("plant the run's target");

    match db.store.delete_target(target.id).await {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_has_runs("history docker", 1));
        }
        other => panic!("a target with run history is refused, got {other:?}"),
    }
    assert_eq!(
        db.store.target(target.id).await.expect("the row stays"),
        target,
        "the refusal deleted nothing"
    );
    db.drop_db().await;
}

/// MOD-130 M1 T4 (blueprint B7): a level setter that waits behind a retire holding the target's
/// row lock sees the retire, and answers `target_retired` rather than naming a retired target.
#[tokio::test(flavor = "multi_thread")]
async fn a_level_set_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "racing docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");
    let project = db
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("project")
        .expect("the fixture holds htui");

    // The retire's transaction, held open with the row locked as `retire_target` locks it.
    let mut retire = PgConnection::connect(&db.url)
        .await
        .expect("the retiring connection");
    sqlx::query("BEGIN")
        .execute(&mut retire)
        .await
        .expect("begin");
    sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
        .bind(target.id.as_uuid())
        .execute(&mut retire)
        .await
        .expect("lock the target");
    sqlx::query("UPDATE target SET retired_at = now() WHERE id = $1")
        .bind(target.id.as_uuid())
        .execute(&mut retire)
        .await
        .expect("retire it");

    let setter = {
        let store = db.store.clone();
        tokio::spawn(async move {
            store
                .set_project_target(project.id, project.updated_at, Some(target.id))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !setter.is_finished(),
        "the setter waits on the retire's row lock"
    );
    sqlx::query("COMMIT")
        .execute(&mut retire)
        .await
        .expect("commit the retire");

    match setter.await.expect("the setter task") {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_retired("racing docker"));
        }
        other => panic!("a set behind a retire is refused, got {other:?}"),
    }
    assert_eq!(
        db.store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("project")
            .expect("htui"),
        project,
        "the refused set wrote nothing"
    );
    db.drop_db().await;
}

/// MOD-130 M2 R1 F2: `create_run` behind a retire or a delete holding the target's row lock.
/// Opens the racing transaction, locks the target as `retire_target` and `delete_target` lock
/// it, runs `statement` on it, spawns a `create_run` naming the target, checks it waits, commits,
/// and answers what `create_run` answered, after checking it wrote no run.
async fn create_run_behind(
    db: &common::TestDb,
    target: TargetId,
    statement: &str,
) -> htui_core::store::Result<htui_core::model::Run> {
    let runs_before = db.store.runs(ids::HTUI_ANA_2).await.expect("runs").len();
    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("the racing connection");
    sqlx::query("BEGIN")
        .execute(&mut racer)
        .await
        .expect("begin");
    sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
        .bind(target.as_uuid())
        .execute(&mut racer)
        .await
        .expect("lock the target");
    sqlx::query(AssertSqlSafe(statement.to_owned()))
        .bind(target.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing statement");

    let creator = {
        let store = db.store.clone();
        let new = NewRun {
            target: Some(htui_core::model::ResolvedTarget {
                target,
                source: htui_core::model::TargetSource::Item,
            }),
            ..race_run(ids::HTUI_ANA_2)
        };
        tokio::spawn(async move { store.create_run(new).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !creator.is_finished(),
        "create_run waits on the target's row lock ({statement})"
    );
    sqlx::query("COMMIT")
        .execute(&mut racer)
        .await
        .expect("commit the race");
    racer.close().await.expect("close the racing connection");

    let answer = creator.await.expect("the create_run task");
    assert_eq!(
        db.store.runs(ids::HTUI_ANA_2).await.expect("runs").len(),
        runs_before,
        "a refused create_run writes no run ({statement})"
    );
    answer
}

/// MOD-130 M2 R1 F2 (P8): a `create_run` that waits behind a retire holding the target's row
/// lock sees the retire, and answers `target_retired`; no run is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_run_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "racing run docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");

    match create_run_behind(
        &db,
        target.id,
        "UPDATE target SET retired_at = now() WHERE id = $1",
    )
    .await
    {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_retired("racing run docker"));
        }
        other => panic!("a create_run behind a retire is refused, got {other:?}"),
    }
    db.drop_db().await;
}

/// MOD-130 M2 R1 F2 (P8): a `create_run` that waits behind a delete holding the target's row
/// lock sees no row, and answers `references_no_row("run.target_id", ..)`, never a raw `23503`;
/// no run is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_run_behind_a_delete_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "deleted run docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");

    match create_run_behind(&db, target.id, "DELETE FROM target WHERE id = $1").await {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(
                sentence,
                htui_core::store::references_no_row("run.target_id", target.id, "target")
            );
        }
        other => panic!("a create_run behind a delete is refused, got {other:?}"),
    }
    db.drop_db().await;
}

/// MOD-130 M1 R1 (blueprint B7): an item writer naming a target reads it `FOR SHARE`, so an
/// `update_item` or a `mint_item` that waits behind a retire holding the target's row lock sees
/// the retire and answers `target_retired`, never storing a retired target.
#[tokio::test(flavor = "multi_thread")]
async fn an_item_write_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;
    let before = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read must not fail")
        .expect("the fixture item exists");
    let (edited, version) = (before.id, before.version);

    for writer in ["update_item", "mint_item"] {
        let name = format!("racing {writer}");
        let target = db
            .store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: name.clone(),
                kind: TargetKind::Docker,
                locator: serde_json::json!({}),
            })
            .await
            .expect("create a target");

        // The retire's transaction, held open with the row locked as `retire_target` locks it.
        let mut retire = PgConnection::connect(&db.url)
            .await
            .expect("the retiring connection");
        sqlx::query("BEGIN")
            .execute(&mut retire)
            .await
            .expect("begin");
        sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
            .bind(target.id.as_uuid())
            .execute(&mut retire)
            .await
            .expect("lock the target");
        sqlx::query("UPDATE target SET retired_at = now() WHERE id = $1")
            .bind(target.id.as_uuid())
            .execute(&mut retire)
            .await
            .expect("retire it");

        let store = db.store.clone();
        let item = ItemId::new();
        let write = tokio::spawn(async move {
            if writer == "update_item" {
                store
                    .update_item(
                        edited,
                        version,
                        ItemPatch {
                            target_id: Some(Some(target.id)),
                            author_id: ids::USER,
                            box_id: Some(ids::BOX),
                            reason: "pinned".to_owned(),
                            ..ItemPatch::default()
                        },
                    )
                    .await
                    .map(|_| ())
            } else {
                store
                    .mint_item(NewItem {
                        id: item,
                        target_id: Some(target.id),
                        ..race_item(kind, "racing mint")
                    })
                    .await
                    .map(|_| ())
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !write.is_finished(),
            "the {writer} waits on the retire's row lock"
        );
        sqlx::query("COMMIT")
            .execute(&mut retire)
            .await
            .expect("commit the retire");

        match write.await.expect("the writer task") {
            Err(htui_core::store::StoreError::Constraint(sentence)) => {
                assert_eq!(sentence, target_retired(&name), "{writer}");
            }
            other => panic!("an {writer} behind a retire is refused, got {other:?}"),
        }
        let pinned: i64 = sqlx::query_scalar("SELECT count(*) FROM item WHERE target_id = $1")
            .bind(target.id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("count the target's items");
        assert_eq!(pinned, 0, "the refused {writer} stored no retired target");
    }
    assert_eq!(
        db.store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("read must not fail")
            .expect("the fixture item exists"),
        before,
        "the refused edit wrote nothing"
    );
    assert_eq!(
        counter(&db.pool, ids::PROJECT_HTUI, RACE_PREFIX).await,
        None,
        "the refused mint spent no key number"
    );
    db.drop_db().await;
}

/// MOD-130 M1 R1 (blueprint B3, refusal 6): a stored container attached again under a second
/// machine is `box_not_a_child_of`, and writes nothing. The conformance case cannot reach this
/// arm: no `WriteStore` verb creates a machine, so the second one is planted.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_attached_under_another_machine_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let second = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'second', 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(second.as_uuid())
    .bind(db.store.this_user().as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant a second machine");
    let target = |name: &str| NewTarget {
        id: TargetId::new(),
        name: name.to_owned(),
        kind: TargetKind::Docker,
        locator: serde_json::json!({}),
    };
    let docker = db
        .store
        .create_target(target("dev docker"))
        .await
        .expect("create");
    let spare = db
        .store
        .create_target(target("spare docker"))
        .await
        .expect("create");
    let child = BoxId::new();
    let attach = |parent: BoxId, target: TargetId| NewChildBox {
        id: child,
        parent,
        hostname: "dev-rust".to_owned(),
        target,
    };
    db.store
        .attach_child_box(attach(ids::BOX, docker.id))
        .await
        .expect("attach under the fixture machine");
    let before = db.store.boxes().await.expect("boxes");

    for target in [docker.id, spare.id] {
        match db.store.attach_child_box(attach(second, target)).await {
            Err(htui_core::store::StoreError::Constraint(sentence)) => {
                assert_eq!(sentence, box_not_a_child_of(child, second));
            }
            other => panic!("a container under another machine is refused, got {other:?}"),
        }
    }
    assert_eq!(
        db.store.boxes().await.expect("boxes"),
        before,
        "nothing written"
    );
    assert_eq!(
        db.store.target(spare.id).await.expect("read"),
        spare,
        "the spare target stays unbound"
    );
    db.drop_db().await;
}

/// MOD-130 M2 P4: the worker's `target_binding` on Postgres answers the target row, the child box
/// its `box_id` names, and the machine that child runs on; an unbound target has neither box, and
/// an unknown id is `None`. There is no `WorkerStore` conformance path (C12), so it is pinned here.
#[tokio::test(flavor = "multi_thread")]
async fn worker_target_binding_reads_the_target_its_box_and_its_machine() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let docker = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "bound docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create");
    let child = BoxId::new();
    db.store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "dev-rust".to_owned(),
            target: docker.id,
        })
        .await
        .expect("attach under the fixture machine");

    let binding = htui_core::store::WorkerStore::target_binding(&db.store, docker.id)
        .await
        .expect("read must not fail")
        .expect("the target exists");
    assert_eq!(
        binding.target,
        db.store.target(docker.id).await.expect("the target row"),
        "the target row, as the read store has it"
    );
    let bound = binding.bound.expect("the child box is read");
    assert_eq!(bound.id, child);
    assert_eq!(
        Some(bound),
        db.store.box_row(child).await.expect("the child row"),
        "the bound row is the box row"
    );
    assert_eq!(
        binding.host,
        db.store.box_row(ids::BOX).await.expect("the machine row"),
        "a container's host is its parent machine"
    );
    assert!(binding.host.is_some(), "the fixture machine exists");

    let spare = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "spare ssh".to_owned(),
            kind: TargetKind::Ssh,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create");
    let unbound = htui_core::store::WorkerStore::target_binding(&db.store, spare.id)
        .await
        .expect("read must not fail")
        .expect("the target exists");
    assert_eq!(unbound.target, spare);
    assert_eq!(
        (unbound.bound, unbound.host),
        (None, None),
        "an unbound target"
    );

    let local =
        htui_core::store::WorkerStore::target_binding(&db.store, htui_core::seed::LOCAL_TARGET_ID)
            .await
            .expect("read must not fail")
            .expect("the seeded local target exists");
    assert_eq!(local.target.kind, TargetKind::Local);
    assert_eq!(
        (local.bound, local.host),
        (None, None),
        "local binds no box"
    );

    assert_eq!(
        htui_core::store::WorkerStore::target_binding(&db.store, TargetId::new())
            .await
            .expect("read must not fail"),
        None,
        "an unknown id"
    );
    db.drop_db().await;
}

/// MOD-130 M2 P4: the worker's `scope_project` on Postgres answers as the `ReadStore` one: a
/// workspace's scope row, and `None` for an unknown workspace.
#[tokio::test(flavor = "multi_thread")]
async fn worker_scope_project_answers_as_the_read_store() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "scoped".to_owned(),
            name: "Scoped".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    for id in [workspace, WorkspaceId::new()] {
        assert_eq!(
            htui_core::store::WorkerStore::scope_project(&db.store, id)
                .await
                .expect("read must not fail"),
            db.store
                .scope_project(id)
                .await
                .expect("read must not fail"),
            "workspace {id}"
        );
    }
    assert!(
        htui_core::store::WorkerStore::scope_project(&db.store, workspace)
            .await
            .expect("read must not fail")
            .is_some(),
        "a workspace has its scope row"
    );
    db.drop_db().await;
}

/// MOD-43 M1 (P2, P4): a second registered machine gets its own `local` row from `box_target`,
/// under its hostname suffixed with the first 8 hex of its id when a docker target already
/// holds the hostname, and the same row on a later ask; `box_choices` lists it with the executor
/// `edit_box` set. The Memory half is `mem.rs`'s
/// `box_target_and_box_choices_see_a_second_machine_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn box_target_and_box_choices_see_another_machine() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let other = b.this_box();
    let row = db
        .store
        .boxes()
        .await
        .expect("A lists the boxes")
        .into_iter()
        .find(|record| record.row.id == other)
        .expect("B's box is one of this user's")
        .row;
    db.store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: row.hostname.chars().take(64).collect(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("a docker target named like B's hostname");

    let bound = db
        .store
        .box_target(other)
        .await
        .expect("A asks for B's local target");
    let hex = other.as_uuid().simple().to_string();
    let host: String = row.hostname.chars().take(53).collect();
    assert_eq!(
        (bound.kind, bound.box_id, bound.name.clone()),
        (
            TargetKind::Local,
            Some(other),
            format!("{host} ({})", &hex[..8])
        ),
        "B's own local row, its taken hostname suffixed with its id"
    );
    assert_eq!(
        b.box_target(other).await.expect("B asks for it too"),
        bound,
        "the same row on a later ask, from either box"
    );
    let here = db
        .store
        .box_target(db.store.this_box())
        .await
        .expect("A's own local target");
    assert_ne!(here.id, bound.id, "one row per machine");
    let locals: i64 = sqlx::query_scalar("SELECT count(*) FROM target WHERE kind = 'local'")
        .fetch_one(&db.pool)
        .await
        .expect("count the local targets");
    assert_eq!(locals, 3, "the seeded row, A's and B's");

    let edited = db
        .store
        .edit_box(
            other,
            row.edit_version,
            htui_core::model::BoxEdit {
                executor: Some(htui_core::model::Executor::Worker),
                ..htui_core::model::BoxEdit::default()
            },
        )
        .await
        .expect("set B's executor");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    let choices = db
        .store
        .box_choices(ids::HTUI_ANA_2)
        .await
        .expect("the box choices");
    let listed: Vec<_> = choices
        .boxes
        .iter()
        .map(|choice| (choice.box_id, choice.executor.clone()))
        .collect();
    assert!(
        listed.contains(&(other, htui_core::model::Executor::Worker))
            && listed.contains(&(db.store.this_box(), htui_core::model::Executor::Tui)),
        "both machines, B with the executor edit_box set, got {listed:?}"
    );
    assert!(
        choices
            .boxes
            .windows(2)
            .all(|pair| pair[0].hostname.as_bytes() <= pair[1].hostname.as_bytes()),
        "by hostname bytes"
    );
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choices.at >= choice.last_seen_at),
        "at is the database clock, not before any last_seen_at"
    );

    // MOD-43 M1 R1a: the item's primary repo, checked out nowhere. B names it; A, this box, is
    // never asked (its isolator answers a local run). A checkout on B empties the list.
    let project = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read the item")
        .expect("the item exists")
        .project_id;
    let core = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: project,
            name: "m43-core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a primary repo");
    let no_checkout = async || -> Vec<(BoxId, Vec<String>)> {
        db.store
            .box_choices(ids::HTUI_ANA_2)
            .await
            .expect("the box choices")
            .boxes
            .into_iter()
            .map(|choice| (choice.box_id, choice.no_checkout))
            .collect()
    };
    let found = no_checkout().await;
    assert!(
        found.contains(&(other, vec!["m43-core".to_owned()]))
            && found.contains(&(db.store.this_box(), Vec::new())),
        "B has no checkout of the primary; A is not asked: {found:?}"
    );
    db.store
        .upsert_repo_box_path(&htui_core::model::RepoBoxPath {
            repo_id: core.id,
            box_id: other,
            local_path: "/src/m43-core".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("a checkout on B");
    assert!(
        no_checkout()
            .await
            .iter()
            .all(|(_, repos)| repos.is_empty()),
        "a checkout on B empties the list"
    );
    db.drop_db().await;
}

/// MOD-43 M1 R1a (P2): two machines of one hostname asking at once. A's first ask holds the plain
/// name uncommitted, so B's ask reads it free and its insert waits on A's row; once A commits,
/// B's insert hits `uq_target_name` and is retried once under the suffixed name, as `MemStore`
/// picks it, instead of failing `target_name_taken`.
#[tokio::test(flavor = "multi_thread")]
async fn box_target_retries_a_name_a_concurrent_first_ask_took() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let here = db.store.this_box();
    let other = b.this_box();
    let hostname = db
        .store
        .boxes()
        .await
        .expect("A lists the boxes")
        .into_iter()
        .find(|record| record.row.id == other)
        .expect("B's box is one of this user's")
        .row
        .hostname;
    let [plain, suffixed] = htui_core::model::box_target_names(&hostname, other);

    let mut holder = db.pool.begin().await.expect("A's first ask begins");
    sqlx::query("INSERT INTO target (name, kind, box_id) VALUES ($1, 'local', $2)")
        .bind(&plain)
        .bind(here.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("A's local row under the plain name, not committed");
    let asking = tokio::spawn(async move { b.box_target(other).await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'
                AND query LIKE '%INSERT INTO target%'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read the waiting backends");
        if waiting > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B's insert never waited on A's row"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    holder.commit().await.expect("A's first ask commits");

    let bound = asking
        .await
        .expect("B's ask does not panic")
        .expect("B's ask takes the suffixed name");
    assert_eq!(
        (bound.kind, bound.box_id, bound.name),
        (TargetKind::Local, Some(other), suffixed),
        "the plain name lost the race, so the suffixed one is taken"
    );
    db.drop_db().await;
}
