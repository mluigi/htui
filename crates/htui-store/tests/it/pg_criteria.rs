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

mod agents;
mod cas_tokens;
mod claims;
mod close_outs;
mod deletes;
mod follow_ups;
mod graph_races;
mod leases;
mod liveness;
mod memory;
mod numbering;
mod personas;
mod queue_rows;
mod queue_surface;
mod queued_runs;
mod relay;
mod run_admission;
mod run_reads;
mod seeds;
mod settings_blobs;
mod step_locks;
mod stops;
mod targets;
