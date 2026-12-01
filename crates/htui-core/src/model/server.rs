//! Server control-plane domain types, protocol negotiation, and enrolment DTOs (MOD-47 M1).
//!
//! `htui server` keeps no durable state of its own (`R-ID-3`); Postgres holds single-use
//! `enrolment_token` rows and revocable `worker_credential` rows as SHA-256 hex hashes only.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{BoxId, EnrolmentTokenId, OsFamily, TargetId, UserId, WorkerCredentialId};

/// Minimum worker control-plane protocol version accepted by this build (`R-STO-5`, `N-1` rule).
pub const WORKER_PROTOCOL_MIN: u16 = 1;

/// Maximum worker control-plane protocol version supported by this build (`R-STO-5`).
///
/// - 1: MOD-47 M2/M3, the request/reply frames.
/// - 2: MOD-47 M4, the server also accepts `ClientFrame::Live`; a worker sends one only on a
///   connection negotiated at 2 (N-1: against a version 1 server it sends none).
pub const WORKER_PROTOCOL_MAX: u16 = 2;

/// The first worker protocol version whose server accepts `ClientFrame::Live` and whose client
/// sends it (MOD-47 M4 D4). A session negotiated below it carries no live frame in either direction.
pub const WORKER_LIVE_PROTOCOL_MIN: u16 = 2;

/// Negotiates the highest mutually supported protocol version between a worker and the server.
///
/// Returns `None` when the ranges do not overlap or either range is inverted (`min > max`).
#[must_use]
pub const fn negotiate_protocol(
    client_min: u16,
    client_max: u16,
    server_min: u16,
    server_max: u16,
) -> Option<u16> {
    if client_min > client_max || server_min > server_max {
        return None;
    }
    let lo = if client_min > server_min {
        client_min
    } else {
        server_min
    };
    let hi = if client_max < server_max {
        client_max
    } else {
        server_max
    };
    if lo <= hi { Some(hi) } else { None }
}

/// Returns `true` when `s` is exactly 64 lowercase ASCII hexadecimal characters (`^[0-9a-f]{64}$`).
#[must_use]
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Stored metadata for one `enrolment_token` row (never holds the raw secret token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolmentTokenRecord {
    /// `enrolment_token.id`.
    pub id: EnrolmentTokenId,
    /// Operator-supplied label for auditing.
    pub label: String,
    /// Expiration timestamp; tokens past `expires_at` cannot be redeemed.
    pub expires_at: DateTime<Utc>,
    /// When the token was redeemed, if consumed.
    pub consumed_at: Option<DateTime<Utc>>,
    /// The box minted by redeeming this token, if consumed.
    pub consumed_by_box_id: Option<BoxId>,
    /// When the token was revoked before use, if revoked.
    pub revoked_at: Option<DateTime<Utc>>,
    /// `app_user.id` of the creator; enrolled boxes inherit this user.
    pub created_by: UserId,
    /// `enrolment_token.created_at`.
    pub created_at: DateTime<Utc>,
}

/// Parameters for creating a new single-use `enrolment_token` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewEnrolmentToken {
    /// `enrolment_token.id`.
    pub id: EnrolmentTokenId,
    /// Lowercase 64-char SHA-256 hex digest of the raw enrolment token.
    pub token_hash: String,
    /// Human-readable label for the operator.
    pub label: String,
    /// Expiration instant.
    pub expires_at: DateTime<Utc>,
    /// `app_user.id` creating the token.
    pub created_by: UserId,
}

/// Store-level request to atomically redeem an enrolment token and provision a box + target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolWorkerRequest {
    /// Lowercase 64-char SHA-256 hex digest of the presented single-use enrolment token.
    pub token_hash: String,
    /// Lowercase 64-char SHA-256 hex digest of the newly generated worker bearer key.
    pub worker_key_hash: String,
    /// Hostname reported by the enrolling worker.
    pub hostname: String,
    /// Operating system family reported by the worker.
    pub os_family: OsFamily,
    /// Operating system version string.
    pub os_version: String,
    /// CPU architecture string.
    pub arch: String,
    /// CPU model string.
    pub cpu: String,
    /// Total RAM in MiB, if known.
    pub ram_mb: Option<i32>,
    /// Whether a GPU is present on the box.
    pub gpu_present: bool,
    /// GPU vendor string, if known.
    pub gpu_vendor: Option<String>,
    /// `htui` binary version running on the enrolling box.
    pub htui_version: String,
    /// Optional target name requested by the operator; defaults to `hostname`.
    pub target_name: Option<String>,
    /// Optional 64-char lowercase hex machine fingerprint.
    pub machine_fingerprint: Option<String>,
}

/// Summary of an enrolled box, its bound `enrolled` target, and its `worker_credential` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolledWorker {
    /// Server-minted `box.id`.
    pub box_id: BoxId,
    /// Bound `target.id` of kind `enrolled`.
    pub target_id: TargetId,
    /// Unique `target.name`.
    pub target_name: String,
    /// `worker_credential.id`.
    pub credential_id: WorkerCredentialId,
    /// `box.hostname`.
    pub hostname: String,
    /// `box.os_family`.
    pub os_family: OsFamily,
    /// `box.htui_version`.
    pub htui_version: String,
    /// `worker_credential.created_at`.
    pub enrolled_at: DateTime<Utc>,
    /// `worker_credential.last_used_at`.
    pub last_used_at: Option<DateTime<Utc>>,
    /// `worker_credential.revoked_at`.
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Verified worker identity returned by [`ServerStore::authenticate_worker`](crate::store::ServerStore::authenticate_worker).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedWorker {
    /// Active `worker_credential.id`.
    pub credential_id: WorkerCredentialId,
    /// Authorized `box.id`.
    pub box_id: BoxId,
    /// Owning `app_user.id`.
    pub user_id: UserId,
    /// Box hostname.
    pub hostname: String,
}

/// Refusal message when a token or key digest is not a 64-char lowercase SHA-256 hex string.
#[must_use]
pub fn invalid_sha256_hash() -> &'static str {
    "token or key digest must be a 64-character lowercase SHA-256 hex string"
}

/// Refusal message when an enrolment token digest matches no stored row.
#[must_use]
pub fn enrolment_token_invalid() -> &'static str {
    "enrolment token is invalid"
}

/// Refusal message when an enrolment token has passed its `expires_at` timestamp.
#[must_use]
pub fn enrolment_token_expired() -> &'static str {
    "enrolment token has expired"
}

/// Refusal message when a single-use enrolment token has already been redeemed.
#[must_use]
pub fn enrolment_token_consumed() -> &'static str {
    "enrolment token has already been consumed"
}

/// Refusal message when an enrolment token was revoked prior to redemption.
#[must_use]
pub fn enrolment_token_revoked() -> &'static str {
    "enrolment token has been revoked"
}

/// Refusal message when an enrolment request provides a blank or NUL-containing hostname.
#[must_use]
pub fn enrolment_hostname_empty() -> &'static str {
    "enrolling worker hostname must not be empty"
}

/// Refusal message when an enrolment text field contains an embedded NUL byte.
#[must_use]
pub fn enrolment_field_nul() -> &'static str {
    "enrolment request text fields must not contain NUL bytes"
}

/// Validates an [`EnrolWorkerRequest`] before hitting Postgres, returning the trimmed hostname.
///
/// # Errors
///
/// Returns a static refusal message when hashes are malformed, `hostname` is blank, or any text
/// field contains a NUL byte (`\0`).
pub fn validate_enrol_request(req: &EnrolWorkerRequest) -> Result<String, &'static str> {
    if !is_sha256_hex(&req.token_hash) || !is_sha256_hex(&req.worker_key_hash) {
        return Err(invalid_sha256_hash());
    }
    if let Some(fp) = req.machine_fingerprint.as_deref()
        && !is_sha256_hex(fp)
    {
        return Err(invalid_sha256_hash());
    }
    let hostname = req.hostname.trim();
    if hostname.is_empty() || req.hostname.contains('\0') {
        return Err(enrolment_hostname_empty());
    }
    let other_fields = [
        Some(req.os_version.as_str()),
        Some(req.arch.as_str()),
        Some(req.cpu.as_str()),
        Some(req.htui_version.as_str()),
        req.gpu_vendor.as_deref(),
        req.target_name.as_deref(),
    ];
    if other_fields.into_iter().flatten().any(|s| s.contains('\0')) {
        return Err(enrolment_field_nul());
    }
    Ok(hostname.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiate_protocol_handles_overlap_n_minus_1_and_mismatch() {
        assert_eq!(negotiate_protocol(1, 1, 1, 1), Some(1));
        assert_eq!(negotiate_protocol(1, 2, 2, 3), Some(2));
        assert_eq!(negotiate_protocol(1, 1, 1, 2), Some(1)); // N-1 worker against N=2 server
        assert_eq!(negotiate_protocol(1, 3, 2, 2), Some(2)); // N=3 worker against N=2 server
        assert_eq!(negotiate_protocol(1, 1, 2, 3), None);
        assert_eq!(negotiate_protocol(3, 2, 1, 3), None);
        assert_eq!(negotiate_protocol(1, 3, 3, 2), None);
    }

    #[test]
    fn is_sha256_hex_enforces_exact_lowercase_64_hex() {
        let valid = "0123456789abcdef".repeat(4);
        assert!(is_sha256_hex(&valid));
        assert!(!is_sha256_hex(&valid.to_uppercase()));
        assert!(!is_sha256_hex(&valid[..63]));
        assert!(!is_sha256_hex(&format!("{valid}a")));
        assert!(!is_sha256_hex(&format!("{}g", &valid[..63])));
    }
}
