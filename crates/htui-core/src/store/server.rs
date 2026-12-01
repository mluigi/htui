//! Control-plane enrolment and worker-authentication store trait (MOD-47 M1).
//!
//! Kept narrow beside [`WriteStore`](crate::store::WriteStore), mirroring
//! [`BundleStore`](crate::store::BundleStore), so `WriteStore` stays untouched and offline-only
//! backends (`CacheStore`) do not implement online-only server tables.

use std::future::Future;

use crate::model::{
    AuthenticatedWorker, BoxId, EnrolWorkerRequest, EnrolledProbeReport, EnrolledWorker,
    EnrolmentTokenId, EnrolmentTokenRecord, Executor, LiveTicketRedeemed, NewEnrolmentToken, RunId,
    StepId, Target, WorkerCredentialId,
};
use crate::store::error::Result;

#[cfg(feature = "test-support")]
pub mod conformance;

/// The `target.probe_error` a revoked worker credential leaves on the box's enrolled target
/// (MOD-47 M3, D5): the target reads `unreachable` and new runs are refused `NotReady`.
#[must_use]
pub fn worker_revoked_probe_error() -> String {
    "worker credential revoked".to_owned()
}

/// The sentence for a probe report that names a box other than the reporting worker's.
#[must_use]
pub fn box_scope_mismatch(what: &str, named: BoxId, own: BoxId) -> String {
    format!("box scope mismatch: {what} names box {named}, but the worker is box {own}")
}

/// The sentence for a probe report from a box that holds no live worker credential: a probe that
/// lands after a revoke would clear the revoked marker the revoke left on the target.
#[must_use]
pub fn no_active_worker_credential(box_id: BoxId) -> String {
    format!("box {box_id} holds no active worker credential: its probe is refused")
}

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

    /// Revokes one `worker_credential` by its id. A newly revoked credential also sets its
    /// enrolled target's `probe_error` to [`worker_revoked_probe_error`] (MOD-47 M3, D5).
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

    /// Revokes all active credentials belonging to `box_id`, returning how many were revoked; when
    /// any was, the box's enrolled target takes [`worker_revoked_probe_error`] as its
    /// `probe_error` (MOD-47 M3, D5).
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

    /// Stamps `box.last_seen_at` (and `box.executor_seen_at` when `executor == role`) for `box_id`.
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

    /// Applies what an enrolled worker's own probe found (MOD-47 M3, D5): the box probe
    /// (`record_box_probe`), the `agent_box` rows, and the box's enrolled target's probe
    /// (`record_target_probe(Probed)`, `by = box_id`), as one write or none. Answers the target.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) `box scope mismatch: ..`
    /// when `report.probe.box_id` or an agent row names a box other than `box_id`, or whatever
    /// the probe writes refuse; [`StoreError::NotFound`](crate::store::StoreError::NotFound) when
    /// the box has no non-retired enrolled target.
    fn apply_enrolled_probe(
        &self,
        box_id: BoxId,
        report: &EnrolledProbeReport,
    ) -> impl Future<Output = Result<Target>> + Send;

    /// Redeems a live relay ticket (MOD-47 M4 D7) by its SHA-256 hex digest: one atomic step marks
    /// it consumed and answers it, so two concurrent redeems give one `Some`.
    ///
    /// An unknown, already consumed or expired ticket answers `Ok(None)`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`invalid_sha256_hash`](crate::model::invalid_sha256_hash) when `ticket_hash` is not a
    /// 64-char lowercase hex digest, as [`Self::authenticate_worker`] does.
    fn redeem_live_ticket(
        &self,
        ticket_hash: &str,
    ) -> impl Future<Output = Result<Option<LiveTicketRedeemed>>> + Send;
}
