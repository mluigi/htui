//! The seams an enrolled worker (MOD-47 M3) reaches through: the branch-bundle store its run
//! returns work through, and the sink for its own probe report.
//!
//! Kept off `WriteStore`/`WorkerStore` (D7): one dyn-compatible trait reached through
//! [`WorkerHost::collect_bundles`](crate::store::WorkerHost::collect_bundles), so no other
//! store implementation changes.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;

use crate::model::{
    BoxId, CollectBundleMeta, EnrolledProbeReport, NewCollectBundle, RepoId, RunId,
};
use crate::store::error::Result;
use crate::store::traits::StepFence;

#[cfg(feature = "test-support")]
pub mod conformance;

/// A boxed future, so [`CollectBundleAccess`] is dyn-compatible (as `TargetOps` is).
pub type CollectBundleFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// Where a worker stages the bundle of a run branch and where the collecting box reads it (D3).
///
/// One bundle per `(run, repo)`. The contract every implementation keeps:
///
/// - `begin` validates [`NewCollectBundle::refusal`] (`Constraint` on a refusal), replaces any
///   earlier upload of the pair, complete or not, and answers `false`, writing nothing, when
///   `fence` no longer holds the run's lease. An unknown run is `NotFound`.
/// - `put_chunk` takes chunks in order: `seq` is contiguous from 0, each chunk is at most
///   `COLLECT_BUNDLE_CHUNK` bytes and the total never passes the announced size; anything else is
///   `Constraint` (`collect_bundle_bad_chunk`) and writes nothing. A stale fence is
///   `StoreError::Fenced`; a pair nobody began, or a finished one, is refused.
/// - `finish` checks the chunk count, the total size and the sha256 and only then sets
///   `complete` (a failed check is `Constraint` and leaves `complete = false`). It answers
///   `true` when the bundle is complete (also when it already was), `false` for a stale fence.
///   The "nothing to collect" marker (size 0, `tip == base`) finishes with zero chunks.
/// - `meta` and `read_chunk` are unfenced reads. `read_chunk` answers `None` for an unknown or
///   incomplete bundle and for a `seq` past the end.
/// - `drop_bundle` is idempotent.
/// - `hand_over_collect` answers `true` when the run ends up with `executing_box_id == to`, also
///   when it already was, and `false` when there is nothing to hand over: the run is not
///   `awaiting_approval` on an `enrolled` target, or has no `run_collect` row. A `false` is not a
///   refusal; the caller carries on.
pub trait CollectBundleAccess: Send + Sync + Debug {
    /// Opens (or reopens) the upload of `new`; `true` when it was opened.
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool>;

    /// Stores chunk `seq` of the open upload.
    fn put_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> CollectBundleFuture<'_, ()>;

    /// Verifies the upload and marks it complete.
    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool>;

    /// What is stored of the pair's bundle.
    fn meta(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, Option<CollectBundleMeta>>;

    /// Chunk `seq` of a complete bundle.
    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>>;

    /// Deletes the pair's bundle and its chunks.
    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()>;

    /// Makes `to` the box that drives the parked enrolled run (D3).
    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool>;
}

/// Where an enrolled worker sends the report of its own probe (D5).
pub trait EnrolledProbeSink: Send + Sync {
    /// Reports one probe of the worker's own box.
    ///
    /// # Errors
    ///
    /// The store's refusal of the report (a box scope mismatch, an unknown agent) or its own
    /// failures.
    fn report_probe(&self, report: &EnrolledProbeReport)
    -> impl Future<Output = Result<()>> + Send;
}
