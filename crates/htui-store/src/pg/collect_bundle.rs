//! `impl CollectBundleAccess for PgStore` (MOD-47 M3 D3, `0067_run_collect_bundle.sql`): the branch
//! bundle of an enrolled run, in chunks, in Postgres, and the hand-over of the parked run to the
//! box that collects it.
//!
//! Runtime `sqlx::query`, so `.sqlx/` is unchanged; `tests/it/pg_collect_bundle.rs` pins every
//! statement against Postgres. Every upload step runs in one transaction that starts with the
//! run's fence, and that read takes the run row `FOR NO KEY UPDATE`: two steps of one run (two
//! `begin`s of one pair, a chunk and a finish) are serialised, and an adoption of the lease
//! cannot commit between the check and the write.

use chrono::{DateTime, Utc};
use htui_core::model::{
    COLLECT_BUNDLE_CHUNK, CollectBundleMeta, NewCollectBundle, RepoId, RunId, StepId,
    collect_bundle_bad_chunk, collect_bundle_hash_mismatch, collect_bundle_incomplete,
    collect_bundle_not_begun,
};
use htui_core::store::traits::{StepFence, references_no_row};
use htui_core::store::{CollectBundleAccess, CollectBundleFuture, Result, StoreError};
use sha2::{Digest as _, Sha256};
use sqlx::{PgConnection, Row as _};
use uuid::Uuid;

use super::PgStore;
use crate::error::map_sqlx;

/// The `node_key` of the stage a stale fence names, as `run_collect`'s writes name theirs.
const COLLECT_KEY: &str = htui_core::model::COLLECT_KEY;

/// How many chunks `finish` reads per statement while it hashes.
const HASH_BATCH: i32 = 4;

fn not_begun(run: RunId, repo: RepoId) -> StoreError {
    StoreError::NotFound {
        entity: "run_collect_bundle",
        id: collect_bundle_not_begun(run, repo),
    }
}

/// The fence of a bundle write: the run exists and carries `fence`'s lease. Answers the box that
/// runs it, `Ok(None)` for a stale fence (the caller decides whether that is `false` or
/// `Fenced`), and `NotFound` for an unknown run.
async fn fenced(
    conn: &mut PgConnection,
    fence: StepFence,
    run: RunId,
) -> Result<std::result::Result<Option<Uuid>, StoreError>> {
    let row = sqlx::query(
        "SELECT lease_owner, executing_box_id FROM run WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    let owner: Option<Uuid> = row.get("lease_owner");
    if owner == fence.owner() {
        return Ok(Ok(row.get("executing_box_id")));
    }
    let step = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM run_step \
          WHERE run_id = $1 AND role = 'stage' AND node_key = $2 \
          ORDER BY attempt DESC, id LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(COLLECT_KEY)
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or_else(Uuid::nil);
    Ok(Err(StoreError::Fenced {
        step: StepId::from_uuid(step),
    }))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl PgStore {
    async fn begin_collect_bundle(&self, fence: StepFence, new: &NewCollectBundle) -> Result<bool> {
        if let Some(refusal) = new.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let uploaded_by = match fenced(&mut tx, fence, new.run).await? {
            Ok(by) => by,
            Err(StoreError::Fenced { .. }) => return Ok(false),
            Err(other) => return Err(other),
        };
        // The bundle's foreign key, checked here for the sentence (mem refuses the same way).
        let collect = sqlx::query_scalar::<_, Uuid>(
            "SELECT run_id FROM run_collect WHERE run_id = $1 AND repo_id = $2 FOR KEY SHARE",
        )
        .bind(new.run.as_uuid())
        .bind(new.repo.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if collect.is_none() {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect_bundle.(run_id, repo_id)",
                format!("({}, {})", new.run, new.repo),
                "run_collect",
            )));
        }
        sqlx::query("DELETE FROM run_collect_bundle WHERE run_id = $1 AND repo_id = $2")
            .bind(new.run.as_uuid())
            .bind(new.repo.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        sqlx::query(
            "INSERT INTO run_collect_bundle \
                 (run_id, repo_id, tip, base, size, sha256, uploaded_by, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp(), clock_timestamp())",
        )
        .bind(new.run.as_uuid())
        .bind(new.repo.as_uuid())
        .bind(&new.tip)
        .bind(&new.base)
        .bind(i64::try_from(new.size).unwrap_or(i64::MAX))
        .bind(&new.sha256)
        .bind(uploaded_by)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    async fn put_collect_bundle_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        fenced(&mut tx, fence, run).await??;
        let row = sqlx::query(
            "SELECT size, chunks, complete, \
                    (SELECT COALESCE(sum(octet_length(data)), 0)::BIGINT \
                       FROM run_collect_bundle_chunk c \
                      WHERE c.run_id = b.run_id AND c.repo_id = b.repo_id) AS received \
               FROM run_collect_bundle b \
              WHERE run_id = $1 AND repo_id = $2 FOR UPDATE",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| not_begun(run, repo))?;
        let size: i64 = row.get("size");
        let chunks: i32 = row.get("chunks");
        let complete: bool = row.get("complete");
        let received: i64 = row.get("received");
        let expected = u32::try_from(chunks).unwrap_or(u32::MAX);
        let len = data.len();
        if complete
            || seq != expected
            || len > COLLECT_BUNDLE_CHUNK
            || received.saturating_add(i64::try_from(len).unwrap_or(i64::MAX)) > size
        {
            return Err(StoreError::Constraint(collect_bundle_bad_chunk(
                seq, expected, len,
            )));
        }
        sqlx::query(
            "INSERT INTO run_collect_bundle_chunk (run_id, repo_id, seq, data) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .bind(chunks)
        .bind(data)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        sqlx::query(
            "UPDATE run_collect_bundle \
                SET chunks = chunks + 1, updated_at = clock_timestamp() \
              WHERE run_id = $1 AND repo_id = $2 AND chunks = $3 AND NOT complete",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .bind(chunks)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    async fn finish_collect_bundle(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
    ) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        match fenced(&mut tx, fence, run).await? {
            Ok(_) => {}
            Err(StoreError::Fenced { .. }) => return Ok(false),
            Err(other) => return Err(other),
        }
        let row = sqlx::query(
            "SELECT size, sha256, chunks, complete, \
                    (SELECT COALESCE(sum(octet_length(data)), 0)::BIGINT \
                       FROM run_collect_bundle_chunk c \
                      WHERE c.run_id = b.run_id AND c.repo_id = b.repo_id) AS received \
               FROM run_collect_bundle b \
              WHERE run_id = $1 AND repo_id = $2 FOR UPDATE",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| not_begun(run, repo))?;
        if row.get::<bool, _>("complete") {
            return Ok(true);
        }
        let size: i64 = row.get("size");
        let received: i64 = row.get("received");
        let chunks = u32::try_from(row.get::<i32, _>("chunks")).unwrap_or(u32::MAX);
        if received != size {
            return Err(StoreError::Constraint(collect_bundle_incomplete(
                u64::try_from(received).unwrap_or(0),
                u64::try_from(size).unwrap_or(0),
                chunks,
            )));
        }
        // Bounded memory: the chunks are read in seq order, `HASH_BATCH` of them (1 MiB) at a
        // time, and hashed as they come.
        let mut hasher = Sha256::new();
        let total = i32::try_from(chunks).unwrap_or(i32::MAX);
        let mut from = 0_i32;
        while from < total {
            let to = from.saturating_add(HASH_BATCH).min(total);
            let rows = sqlx::query(
                "SELECT data FROM run_collect_bundle_chunk \
                  WHERE run_id = $1 AND repo_id = $2 AND seq >= $3 AND seq < $4 ORDER BY seq",
            )
            .bind(run.as_uuid())
            .bind(repo.as_uuid())
            .bind(from)
            .bind(to)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            for row in &rows {
                hasher.update(row.get::<&[u8], _>("data"));
            }
            from = to;
        }
        if hex(&hasher.finalize()) != row.get::<String, _>("sha256") {
            return Err(StoreError::Constraint(collect_bundle_hash_mismatch()));
        }
        sqlx::query(
            "UPDATE run_collect_bundle SET complete = true, updated_at = clock_timestamp() \
              WHERE run_id = $1 AND repo_id = $2",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    async fn collect_bundle_meta(
        &self,
        run: RunId,
        repo: RepoId,
    ) -> Result<Option<CollectBundleMeta>> {
        let row = sqlx::query(
            "SELECT tip, base, size, sha256, chunks, complete, created_at \
               FROM run_collect_bundle WHERE run_id = $1 AND repo_id = $2",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| CollectBundleMeta {
            run,
            repo,
            tip: row.get("tip"),
            base: row.get("base"),
            size: u64::try_from(row.get::<i64, _>("size")).unwrap_or(0),
            sha256: row.get("sha256"),
            chunks: u32::try_from(row.get::<i32, _>("chunks")).unwrap_or(0),
            complete: row.get("complete"),
            uploaded_at: row.get::<DateTime<Utc>, _>("created_at"),
        }))
    }

    async fn read_collect_bundle_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> Result<Option<Vec<u8>>> {
        let Ok(seq) = i32::try_from(seq) else {
            return Ok(None);
        };
        sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT c.data FROM run_collect_bundle_chunk c \
               JOIN run_collect_bundle b ON b.run_id = c.run_id AND b.repo_id = c.repo_id \
              WHERE c.run_id = $1 AND c.repo_id = $2 AND c.seq = $3 AND b.complete",
        )
        .bind(run.as_uuid())
        .bind(repo.as_uuid())
        .bind(seq)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn hand_over_collect_run(&self, run: RunId, to: htui_core::model::BoxId) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query(
            "SELECT r.executing_box_id \
               FROM run r JOIN target t ON t.id = r.target_id \
              WHERE r.id = $1 AND r.status = 'awaiting_approval' AND t.kind = 'enrolled' \
                AND EXISTS (SELECT 1 FROM run_collect rc WHERE rc.run_id = r.id) \
                AND EXISTS (SELECT 1 FROM run_step s \
                             WHERE s.run_id = r.id AND s.role = 'stage' AND s.node_key = $3 \
                               AND s.status = 'awaiting_approval') \
                AND EXISTS (SELECT 1 FROM box b WHERE b.id = $2 AND b.user_id = r.started_by) \
                FOR NO KEY UPDATE OF r",
        )
        .bind(run.as_uuid())
        .bind(to.as_uuid())
        .bind(COLLECT_KEY)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else {
            return Ok(false);
        };
        let holder: Option<Uuid> = row.get("executing_box_id");
        if holder != Some(to.as_uuid()) {
            sqlx::query("UPDATE run SET executing_box_id = $2 WHERE id = $1")
                .bind(run.as_uuid())
                .bind(to.as_uuid())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }
}

impl CollectBundleAccess for PgStore {
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        let new = new.clone();
        Box::pin(async move { self.begin_collect_bundle(fence, &new).await })
    }

    fn put_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> CollectBundleFuture<'_, ()> {
        Box::pin(async move {
            self.put_collect_bundle_chunk(fence, run, repo, seq, data)
                .await
        })
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        Box::pin(async move { self.finish_collect_bundle(fence, run, repo).await })
    }

    fn meta(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        Box::pin(async move { self.collect_bundle_meta(run, repo).await })
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move { self.read_collect_bundle_chunk(run, repo, seq).await })
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        Box::pin(async move {
            sqlx::query("DELETE FROM run_collect_bundle WHERE run_id = $1 AND repo_id = $2")
                .bind(run.as_uuid())
                .bind(repo.as_uuid())
                .execute(&self.pool)
                .await
                .map_err(map_sqlx)?;
            Ok(())
        })
    }

    fn hand_over_collect(
        &self,
        run: RunId,
        to: htui_core::model::BoxId,
    ) -> CollectBundleFuture<'_, bool> {
        Box::pin(async move { self.hand_over_collect_run(run, to).await })
    }
}
