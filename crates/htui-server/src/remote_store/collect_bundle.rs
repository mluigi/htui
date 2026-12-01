//! The upload-only [`CollectBundleAccess`] of an enrolled worker over RPC (MOD-47 M3 T3).
//!
//! An upload is never buffered across a disconnect (PRD D3, no spool): a transport error ends it
//! with [`StoreError::Unreachable`] and the caller restarts from `begin`, which replaces the
//! incomplete row. The read, drop and hand-over verbs belong to the collecting box, which reaches
//! Postgres itself, so they answer a `Constraint` here.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use htui_core::model::{
    BoxId, COLLECT_BUNDLE_CHUNK, CollectBundleMeta, NewCollectBundle, RepoId, RunId,
};
use htui_core::store::{CollectBundleAccess, CollectBundleFuture, StepFence, StoreError};

use super::ClientDropGuard;
use crate::rpc::WorkerRpc;

/// What every verb that is not an upload answers.
const NOT_AVAILABLE: &str = "not available to an enrolled worker";

/// `begin`, `put_chunk` and `finish` over the worker's RPC session.
#[derive(Debug)]
pub(super) struct RemoteCollectBundles {
    inner: Arc<ClientDropGuard>,
}

impl RemoteCollectBundles {
    pub(super) fn new(inner: Arc<ClientDropGuard>) -> Self {
        Self { inner }
    }
}

fn not_available<T: Send + 'static>() -> CollectBundleFuture<'static, T> {
    Box::pin(async { Err(StoreError::Constraint(NOT_AVAILABLE.to_owned())) })
}

impl CollectBundleAccess for RemoteCollectBundles {
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        let new = new.clone();
        Box::pin(async move { self.inner.call(WorkerRpc::BundleBegin { fence, new }).await })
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
            if data.len() > COLLECT_BUNDLE_CHUNK {
                return Err(StoreError::Constraint(format!(
                    "a bundle chunk is at most {COLLECT_BUNDLE_CHUNK} bytes"
                )));
            }
            self.inner
                .call_unit(WorkerRpc::BundleChunk {
                    fence,
                    run,
                    repo,
                    seq,
                    data_b64: BASE64.encode(&data),
                })
                .await
        })
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        Box::pin(async move {
            self.inner
                .call(WorkerRpc::BundleFinish { fence, run, repo })
                .await
        })
    }

    fn meta(
        &self,
        _run: RunId,
        _repo: RepoId,
    ) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        not_available()
    }

    fn read_chunk(
        &self,
        _run: RunId,
        _repo: RepoId,
        _seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        not_available()
    }

    fn drop_bundle(&self, _run: RunId, _repo: RepoId) -> CollectBundleFuture<'_, ()> {
        not_available()
    }

    fn hand_over_collect(&self, _run: RunId, _to: BoxId) -> CollectBundleFuture<'_, bool> {
        not_available()
    }
}
