//! `impl CollectBundleAccess for MemStore` (MOD-47 M3 D3): the branch bundle of an enrolled run,
//! in chunks, over `State`.

use chrono::{DateTime, Utc};
use sha2::{Digest as _, Sha256};

use crate::model::BoxId;
use crate::model::{
    COLLECT_BUNDLE_CHUNK, COLLECT_KEY, CollectBundleMeta, NewCollectBundle, RepoId, RunId,
    RunStatus, StepRole, StepStatus, TargetKind, collect_bundle_bad_chunk,
    collect_bundle_hash_mismatch, collect_bundle_incomplete, collect_bundle_not_begun,
};
use crate::store::MemStore;
use crate::store::enrolled::{CollectBundleAccess, CollectBundleFuture};
use crate::store::error::{Result, StoreError};
use crate::store::traits::{StepFence, references_no_row};

use super::State;

/// One stored bundle: the announcement, the chunks so far and whether `finish` verified them.
#[derive(Debug, Clone)]
pub(super) struct StoredCollectBundle {
    new: NewCollectBundle,
    chunks: Vec<Vec<u8>>,
    received: u64,
    complete: bool,
    uploaded_at: DateTime<Utc>,
}

impl StoredCollectBundle {
    fn meta(&self) -> CollectBundleMeta {
        CollectBundleMeta {
            run: self.new.run,
            repo: self.new.repo,
            tip: self.new.tip.clone(),
            base: self.new.base.clone(),
            size: self.new.size,
            sha256: self.new.sha256.clone(),
            chunks: u32::try_from(self.chunks.len()).unwrap_or(u32::MAX),
            complete: self.complete,
            uploaded_at: self.uploaded_at,
        }
    }
}

fn not_begun(run: RunId, repo: RepoId) -> StoreError {
    StoreError::NotFound {
        entity: "run_collect_bundle",
        id: collect_bundle_not_begun(run, repo),
    }
}

impl State {
    /// [`CollectBundleAccess::begin`]: the shape, the run, the fence (a stale one is `false`), the
    /// run's `run_collect` row for that repo (the bundle's foreign key in Postgres), then the insert
    /// that replaces an earlier upload.
    fn begin_collect_bundle(
        &mut self,
        fence: StepFence,
        new: &NewCollectBundle,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = new.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        match self.collect_fence(fence, new.run, COLLECT_KEY) {
            Ok(()) => {}
            Err(StoreError::Fenced { .. }) => return Ok(false),
            Err(other) => return Err(other),
        }
        if !self.run_collects.contains_key(&(new.run, new.repo)) {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect_bundle.(run_id, repo_id)",
                format!("({}, {})", new.run, new.repo),
                "run_collect",
            )));
        }
        self.collect_bundles.insert(
            (new.run, new.repo),
            StoredCollectBundle {
                new: new.clone(),
                chunks: Vec::new(),
                received: 0,
                complete: false,
                uploaded_at: now,
            },
        );
        Ok(true)
    }

    /// [`CollectBundleAccess::put_chunk`]: every refusal is decided before the chunk is kept.
    fn put_collect_bundle_chunk(
        &mut self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> Result<()> {
        self.collect_fence(fence, run, COLLECT_KEY)?;
        let bundle = self
            .collect_bundles
            .get_mut(&(run, repo))
            .ok_or_else(|| not_begun(run, repo))?;
        let expected = u32::try_from(bundle.chunks.len()).unwrap_or(u32::MAX);
        let len = data.len();
        if bundle.complete
            || seq != expected
            || len > COLLECT_BUNDLE_CHUNK
            || bundle.received + len as u64 > bundle.new.size
        {
            return Err(StoreError::Constraint(collect_bundle_bad_chunk(
                seq, expected, len,
            )));
        }
        bundle.received += len as u64;
        bundle.chunks.push(data);
        Ok(())
    }

    /// [`CollectBundleAccess::finish`]: the size, then the digest, then `complete`.
    fn finish_collect_bundle(
        &mut self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
    ) -> Result<bool> {
        match self.collect_fence(fence, run, COLLECT_KEY) {
            Ok(()) => {}
            Err(StoreError::Fenced { .. }) => return Ok(false),
            Err(other) => return Err(other),
        }
        let bundle = self
            .collect_bundles
            .get_mut(&(run, repo))
            .ok_or_else(|| not_begun(run, repo))?;
        if bundle.complete {
            return Ok(true);
        }
        let chunks = u32::try_from(bundle.chunks.len()).unwrap_or(u32::MAX);
        if bundle.received != bundle.new.size {
            return Err(StoreError::Constraint(collect_bundle_incomplete(
                bundle.received,
                bundle.new.size,
                chunks,
            )));
        }
        let mut hasher = Sha256::new();
        for chunk in &bundle.chunks {
            hasher.update(chunk);
        }
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if digest != bundle.new.sha256 {
            return Err(StoreError::Constraint(collect_bundle_hash_mismatch()));
        }
        bundle.complete = true;
        Ok(true)
    }

    /// [`CollectBundleAccess::hand_over_collect`], in Postgres's terms: only a run of an enrolled
    /// target that is parked at its `collect` stage (a stage row of that key is
    /// `awaiting_approval`, not an ordinary step approval gate) and holds a `run_collect` row is
    /// handed over, and only to a box of the run's own user. A box that is not one, or is another
    /// user's, answers `false`.
    fn hand_over_collect(&mut self, run: RunId, to: BoxId, now: DateTime<Utc>) -> Result<bool> {
        let Some(row) = self.runs.get(&run) else {
            return Ok(false);
        };
        let enrolled = row
            .target_id
            .and_then(|id| self.targets.get(&id))
            .is_some_and(|target| target.kind == TargetKind::Enrolled);
        let at_collect = self.steps.values().any(|step| {
            step.run_id == run
                && step.role == StepRole::Stage
                && step.node_key.as_deref() == Some(COLLECT_KEY)
                && step.status == StepStatus::AwaitingApproval
        });
        let own_box = self
            .boxes
            .get(&to)
            .is_some_and(|candidate| candidate.user_id == row.started_by);
        if row.status != RunStatus::AwaitingApproval
            || !enrolled
            || !at_collect
            || !own_box
            || self.run_collect_rows(run).is_empty()
        {
            return Ok(false);
        }
        let row = self
            .runs
            .get_mut(&run)
            .expect("the run was read above, under the same lock");
        if row.executing_box_id != Some(to) {
            row.executing_box_id = Some(to);
            row.updated_at = now;
        }
        Ok(true)
    }
}

impl CollectBundleAccess for MemStore {
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        let new = new.clone();
        Box::pin(async move {
            let now = self.now();
            self.write(|state| state.begin_collect_bundle(fence, &new, now))
        })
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
            self.write(|state| state.put_collect_bundle_chunk(fence, run, repo, seq, data))
        })
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        Box::pin(async move { self.write(|state| state.finish_collect_bundle(fence, run, repo)) })
    }

    fn meta(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        Box::pin(async move {
            Ok(self.read(|state| {
                state
                    .collect_bundles
                    .get(&(run, repo))
                    .map(StoredCollectBundle::meta)
            }))
        })
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            Ok(self.read(|state| {
                state
                    .collect_bundles
                    .get(&(run, repo))
                    .filter(|bundle| bundle.complete)
                    .and_then(|bundle| bundle.chunks.get(usize::try_from(seq).ok()?))
                    .cloned()
            }))
        })
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        Box::pin(async move {
            self.write(|state| state.collect_bundles.remove(&(run, repo)));
            Ok(())
        })
    }

    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool> {
        Box::pin(async move {
            let now = self.now();
            self.write(|state| state.hand_over_collect(run, to, now))
        })
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use crate::store::enrolled::conformance::{COLLECT_BUNDLE_CASES, run_all_collect_bundle};
    use crate::store::{MemStore, WorkerHost};

    #[tokio::test]
    async fn collect_bundle_cases_pass_on_mem_store() {
        run_all_collect_bundle(|| async { MemStore::demo() }).await;
    }

    /// The conformance suite has one user, so the cross-user answer is pinned here: a parked
    /// enrolled run is handed only to a box of the user who started it (Postgres joins on it).
    #[tokio::test]
    async fn mem_store_hands_over_only_to_a_box_of_the_runs_user() {
        use crate::fixtures::ids;
        use crate::model::UserId;
        use crate::store::enrolled::conformance::parked_enrolled_run;

        let store = MemStore::demo();
        let run = parked_enrolled_run(&store, "mem-cross-user").await;
        let access = store.collect_bundles().expect("the seam");
        store.write(|state| {
            state
                .boxes
                .get_mut(&ids::BOX)
                .expect("the fixture box")
                .user_id = UserId::new();
        });
        assert!(
            !access
                .hand_over_collect(run, ids::BOX)
                .await
                .expect("hand over"),
            "another user's box takes nothing"
        );
        store.write(|state| {
            let owner = state.runs.get(&run).expect("the run").started_by;
            state
                .boxes
                .get_mut(&ids::BOX)
                .expect("the fixture box")
                .user_id = owner;
        });
        assert!(
            access
                .hand_over_collect(run, ids::BOX)
                .await
                .expect("hand over")
        );
    }

    #[test]
    fn collect_bundle_case_names_are_unique() {
        let mut names: Vec<_> = COLLECT_BUNDLE_CASES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COLLECT_BUNDLE_CASES.len());
    }

    #[test]
    fn mem_store_answers_a_collect_bundle_seam() {
        assert!(MemStore::demo().collect_bundles().is_some());
    }
}
