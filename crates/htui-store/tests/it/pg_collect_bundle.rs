//! The branch-bundle seam of an enrolled run (`CollectBundleAccess`, MOD-47 M3 T2,
//! `0067_run_collect_bundle.sql`) over Postgres: the `COLLECT_BUNDLE_CASES` against `PgStore`, then
//! what only Postgres shows (a bundle that outlives its pool, two begins of one pair racing, the
//! `chk_` constraints, the cascade from the run, the hand-over's user check).
//!
//! Each conformance case gets its own `demo_db`: every case writes, and the cases read the
//! fixture's project and box. Raw statements are `sqlx::query`, unchecked, so the file adds nothing
//! to `.sqlx`. With `HTUI_TEST_DATABASE_URL` unset each case prints `common::SKIP` and passes.
#![cfg(feature = "demo")]

use htui_core::fixtures::ids;
use htui_core::model::{COLLECT_BUNDLE_CHUNK, CollectBundleMeta, NewCollectBundle, RepoId, RunId};
use htui_core::store::enrolled::conformance::{COLLECT_BUNDLE_CASES, run_collect_bundle_case};
use htui_core::store::{StepFence, WorkerHost};
use htui_store::testkit as common;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

const TIP: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "1111111111111111111111111111111111111111";

#[tokio::test]
async fn collect_bundle_cases_pass_on_pg() {
    assert_eq!(
        COLLECT_BUNDLE_CASES.len(),
        10,
        "T1b's ten collect-bundle cases"
    );
    for name in COLLECT_BUNDLE_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return; // `common` printed the skip line already.
        };
        println!("collect bundle case {name}");
        Box::pin(run_collect_bundle_case(name, &db.store)).await;
        db.drop_db().await;
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn announce(run: RunId, repo: RepoId, bytes: &[u8]) -> NewCollectBundle {
    NewCollectBundle {
        run,
        repo,
        tip: TIP.to_owned(),
        base: BASE.to_owned(),
        size: bytes.len() as u64,
        sha256: digest(bytes),
    }
}

/// A run row written raw, leased to `owner`: the fixture box runs it for the fixture user.
async fn raw_run(pool: &PgPool, status: &str, owner: Uuid, target: Option<Uuid>) -> RunId {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, executing_box_id, \
                          started_by, lease_owner, target_id, target_source) \
         VALUES ($1, $2, 'chat', 'manual', $3, $4, $4, $5, $6, $7, \
                 CASE WHEN $7::uuid IS NULL THEN NULL ELSE 'item' END)",
    )
    .bind(id)
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(status)
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(owner)
    .bind(target)
    .execute(pool)
    .await
    .expect("insert a run");
    RunId::from_uuid(id)
}

/// A repo of the fixture project (the demo fixture holds none).
async fn any_repo(pool: &PgPool) -> RepoId {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO repo (id, project_id, name, vcs, is_primary) \
         VALUES ($1, $2, 'bundle-repo', 'git', true)",
    )
    .bind(id)
    .bind(ids::PROJECT_HTUI.as_uuid())
    .execute(pool)
    .await
    .expect("insert a repo");
    RepoId::from_uuid(id)
}

async fn raw_run_collect(pool: &PgPool, run: RunId, repo: RepoId) {
    sqlx::query(
        "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch) \
         VALUES ($1, $2, 'dir', 'htui/run/x', $3, 'htui/run/x')",
    )
    .bind(run.as_uuid())
    .bind(repo.as_uuid())
    .bind(BASE)
    .execute(pool)
    .await
    .expect("insert a run_collect row");
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .expect("count")
}

/// A 600 KiB bundle uploaded through one store is whole through a second one, connected after the
/// first pool is closed.
#[tokio::test]
async fn a_600_kib_bundle_survives_a_pool_restart() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let owner = Uuid::now_v7();
    let run = raw_run(&db.pool, "running", owner, None).await;
    let repo = any_repo(&db.pool).await;
    let bytes: Vec<u8> = (0..600 * 1024)
        .map(|i| u8::try_from(i * 31 % 251).unwrap_or(0))
        .collect();
    let fence = StepFence::Lease(owner);
    let access = db.store.collect_bundles().expect("the seam");
    assert!(
        access
            .begin(fence, &announce(run, repo, &bytes))
            .await
            .expect("begin")
    );
    for (seq, part) in bytes.chunks(COLLECT_BUNDLE_CHUNK).enumerate() {
        access
            .put_chunk(
                fence,
                run,
                repo,
                u32::try_from(seq).expect("seq"),
                part.to_vec(),
            )
            .await
            .expect("put chunk");
    }
    assert!(access.finish(fence, run, repo).await.expect("finish"));
    db.pool.close().await;
    drop(access);

    let second = common::fixture_box_store(&db.url).await;
    let access = second.collect_bundles().expect("the seam");
    let meta: CollectBundleMeta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!(
        (meta.chunks, meta.complete, meta.size),
        (3, true, 600 * 1024)
    );
    let mut joined = Vec::new();
    for seq in 0..3 {
        joined.extend(
            access
                .read_chunk(run, repo, seq)
                .await
                .expect("read")
                .expect("chunk"),
        );
    }
    assert_eq!(joined, bytes);
    drop(second);
    db.drop_db().await;
}

/// Two `begin`s of one pair, at once, both open and leave one row, the later one's.
#[tokio::test]
async fn two_concurrent_begins_of_one_pair_leave_one_row() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let owner = Uuid::now_v7();
    let run = raw_run(&db.pool, "running", owner, None).await;
    let repo = any_repo(&db.pool).await;
    let first = announce(run, repo, b"first");
    let second = announce(run, repo, b"second bundle");
    let access = db.store.collect_bundles().expect("the seam");
    let fence = StepFence::Lease(owner);
    let (one, two) = tokio::join!(access.begin(fence, &first), access.begin(fence, &second));
    assert!(one.expect("first begin"));
    assert!(two.expect("second begin"));
    assert_eq!(count(&db.pool, "run_collect_bundle").await, 1);
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert!(
        meta.size == 5 || meta.size == 13,
        "one of the two uploads: {meta:?}"
    );
    assert_eq!((meta.chunks, meta.complete), (0, false));
    db.drop_db().await;
}

/// The table refuses what the model refuses: a short hash, a size that disagrees with the tip, a
/// chunk over 256 KiB, a negative seq.
#[tokio::test]
async fn the_chk_constraints_refuse_a_short_hash() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let owner = Uuid::now_v7();
    let run = raw_run(&db.pool, "running", owner, None).await;
    let repo = any_repo(&db.pool).await;
    let sha = "ab".repeat(32);
    let insert = |tip: &'static str, base: &'static str, size: i64, sha: String| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO run_collect_bundle (run_id, repo_id, tip, base, size, sha256) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(run.as_uuid())
            .bind(repo.as_uuid())
            .bind(tip)
            .bind(base)
            .bind(size)
            .bind(sha)
            .execute(&pool)
            .await
        }
    };
    let constraint = |result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>| match result {
        Err(sqlx::Error::Database(db)) => db.constraint().map(str::to_owned),
        other => panic!("expected a constraint refusal, got {other:?}"),
    };
    assert_eq!(
        constraint(insert("abc", BASE, 10, sha.clone()).await).as_deref(),
        Some("chk_run_collect_bundle_tip")
    );
    assert_eq!(
        constraint(insert(TIP, "abc", 10, sha.clone()).await).as_deref(),
        Some("chk_run_collect_bundle_base")
    );
    assert_eq!(
        constraint(insert(TIP, BASE, 10, "abc".to_owned()).await).as_deref(),
        Some("chk_run_collect_bundle_sha256")
    );
    assert_eq!(
        constraint(insert(TIP, BASE, 0, sha.clone()).await).as_deref(),
        Some("chk_run_collect_bundle_size"),
        "no bytes with a tip past the base"
    );
    assert_eq!(
        constraint(insert(TIP, TIP, 10, sha.clone()).await).as_deref(),
        Some("chk_run_collect_bundle_size"),
        "bytes with a tip equal to the base"
    );
    insert(TIP, BASE, 10, sha)
        .await
        .expect("a whole row inserts");
    let chunk = |seq: i32, len: usize| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO run_collect_bundle_chunk (run_id, repo_id, seq, data) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(run.as_uuid())
            .bind(repo.as_uuid())
            .bind(seq)
            .bind(vec![0_u8; len])
            .execute(&pool)
            .await
        }
    };
    assert_eq!(
        constraint(chunk(0, COLLECT_BUNDLE_CHUNK + 1).await).as_deref(),
        Some("chk_run_collect_bundle_chunk_len")
    );
    assert_eq!(
        constraint(chunk(-1, 1).await).as_deref(),
        Some("chk_run_collect_bundle_chunk_seq")
    );
    chunk(0, COLLECT_BUNDLE_CHUNK)
        .await
        .expect("a whole chunk inserts");
    db.drop_db().await;
}

/// A bundle and its chunks go with the run (`ON DELETE CASCADE`), and with the pair's
/// `run_collect` row's run, not with the row alone: the upload may begin before the row is seen.
#[tokio::test]
async fn the_bundle_and_its_chunks_go_with_the_run() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let owner = Uuid::now_v7();
    let run = raw_run(&db.pool, "running", owner, None).await;
    let repo = any_repo(&db.pool).await;
    raw_run_collect(&db.pool, run, repo).await;
    let access = db.store.collect_bundles().expect("the seam");
    let fence = StepFence::Lease(owner);
    let bytes = b"some bundle bytes".to_vec();
    assert!(
        access
            .begin(fence, &announce(run, repo, &bytes))
            .await
            .expect("begin")
    );
    access
        .put_chunk(fence, run, repo, 0, bytes)
        .await
        .expect("chunk");
    assert_eq!(count(&db.pool, "run_collect_bundle").await, 1);
    assert_eq!(count(&db.pool, "run_collect_bundle_chunk").await, 1);

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .execute(&db.pool)
        .await
        .expect("delete the run");
    assert_eq!(count(&db.pool, "run_collect_bundle").await, 0);
    assert_eq!(count(&db.pool, "run_collect_bundle_chunk").await, 0);
    db.drop_db().await;
}

/// `hand_over_collect` moves a parked enrolled run only to a box of the run's own user.
#[tokio::test]
async fn hand_over_collect_refuses_a_box_of_another_user() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let worker = Uuid::now_v7();
    let stranger = Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'stranger')")
        .bind(stranger)
        .execute(&db.pool)
        .await
        .expect("insert a user");
    let other_box = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'other-box', 'linux', '24.04', 'x86_64', '0.2.0')",
    )
    .bind(other_box)
    .bind(stranger)
    .execute(&db.pool)
    .await
    .expect("insert a box of another user");
    let target = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO target (id, name, kind, box_id) VALUES ($1, 'hand-over-enrolled', 'enrolled', $2)",
    )
    .bind(target)
    .bind(ids::BOX.as_uuid())
    .execute(&db.pool)
    .await
    .expect("insert an enrolled target");
    let run = raw_run(&db.pool, "awaiting_approval", worker, Some(target)).await;
    let repo = any_repo(&db.pool).await;
    raw_run_collect(&db.pool, run, repo).await;

    let access = db.store.collect_bundles().expect("the seam");
    assert!(
        !access
            .hand_over_collect(run, htui_core::model::BoxId::from_uuid(other_box))
            .await
            .expect("hand over"),
        "another user's box takes nothing"
    );
    let driver: Option<Uuid> = sqlx::query_scalar("SELECT executing_box_id FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the run");
    assert_eq!(driver, Some(ids::BOX.as_uuid()), "the run did not move");
    assert!(
        access
            .hand_over_collect(run, ids::BOX)
            .await
            .expect("hand over to own box")
    );
    db.drop_db().await;
}
