//! Control-plane enrolment and worker-authentication store trait (MOD-47 M1).
//!
//! Kept narrow beside [`WriteStore`](crate::store::WriteStore), mirroring
//! [`BundleStore`](crate::store::BundleStore), so `WriteStore` stays untouched and offline-only
//! backends (`CacheStore`) do not implement online-only server tables.

use std::future::Future;

use crate::model::{
    AuthenticatedWorker, BoxId, EnrolWorkerRequest, EnrolledWorker, EnrolmentTokenId,
    EnrolmentTokenRecord, Executor, NewEnrolmentToken, RunId, StepId, WorkerCredentialId,
};
use crate::store::error::Result;

#[cfg(feature = "test-support")]
pub mod conformance;

/// Postgres-backed enrolment token and worker credential operations for `htui server` (MOD-47 M1).
pub trait ServerStore: Send + Sync {
    /// Persists a newly minted single-use enrolment token (hash only).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `token_hash` is
    /// malformed or already present, or `created_by` names no `app_user`.
    fn create_enrolment_token(
        &self,
        new: NewEnrolmentToken,
    ) -> impl Future<Output = Result<EnrolmentTokenRecord>> + Send;

    /// Lists all enrolment tokens ordered newest first (`created_at DESC, id DESC`).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn list_enrolment_tokens(
        &self,
    ) -> impl Future<Output = Result<Vec<EnrolmentTokenRecord>>> + Send;

    /// Revokes an unused, unrevoked enrolment token.
    ///
    /// Returns `Ok(true)` if revoked now, `Ok(false)` if already consumed or revoked, and
    /// `Err(StoreError::NotFound { entity: "enrolment_token", .. })` if `id` does not exist.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when `id` is unknown, or
    /// whatever the backend reports.
    fn revoke_enrolment_token(
        &self,
        id: EnrolmentTokenId,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// Atomically redeems a single-use enrolment token: marks the token consumed, mints a `box`
    /// row (`settings = {"executor":"worker"}`), creates a bound `enrolled` `target` row
    /// (disambiguating duplicate target names), and stores the active `worker_credential` hash.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a hash is malformed,
    /// the hostname is empty, or the token is unknown, revoked, consumed, or expired (writing
    /// nothing on refusal).
    fn redeem_enrolment_token(
        &self,
        req: EnrolWorkerRequest,
    ) -> impl Future<Output = Result<EnrolledWorker>> + Send;

    /// Looks up an active (`revoked_at IS NULL`) worker credential by its SHA-256 hex digest and,
    /// on hit, stamps `worker_credential.last_used_at` and `box.last_seen_at`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `worker_key_hash` is
    /// not a 64-char lowercase hex digest.
    fn authenticate_worker(
        &self,
        worker_key_hash: &str,
    ) -> impl Future<Output = Result<Option<AuthenticatedWorker>>> + Send;

    /// Lists all enrolled workers (active and revoked) ordered newest first (`enrolled_at DESC`).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn list_enrolled_workers(&self) -> impl Future<Output = Result<Vec<EnrolledWorker>>> + Send;

    /// Revokes one `worker_credential` by its id.
    ///
    /// Returns `Ok(true)` if newly revoked, `Ok(false)` if already revoked, and
    /// `Err(StoreError::NotFound { entity: "worker_credential", .. })` if unknown.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when `id` is unknown, or
    /// whatever the backend reports.
    fn revoke_worker_credential(
        &self,
        id: WorkerCredentialId,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// Revokes all active credentials belonging to `box_id`, returning how many were revoked.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn revoke_box_credentials(&self, box_id: BoxId) -> impl Future<Output = Result<u64>> + Send;

    /// Returns `true` if `id` exists and has not been revoked (`revoked_at IS NULL`).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn is_credential_active(
        &self,
        id: WorkerCredentialId,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// Stamps `box.last_seen_at` (and `box.executor_seen_at` when `executor == role`) for `box_id`.\n    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn touch_enrolled_box(
        &self,
        box_id: BoxId,
        role: &Executor,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// Returns the owning `run.id` of `step`, or `None` if no such `run_step` exists.
    ///
    /// Used by `htui-server` RPC dispatch to verify box ownership on step-targeted writes.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn step_run(&self, step: StepId) -> impl Future<Output = Result<Option<RunId>>> + Send;
}
