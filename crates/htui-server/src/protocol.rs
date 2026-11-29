//! HTTP/JSON protocol wire types and version negotiation helpers (MOD-47 M1, `R-STO-5`).

use core::fmt;

use htui_core::model::{BoxId, OsFamily, TargetId, WorkerCredentialId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

mod zeroizing_serde {
    use super::*;

    pub(super) fn serialize<S: Serializer>(
        val: &Zeroizing<String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(val.as_str())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Zeroizing<String>, D::Error> {
        String::deserialize(deserializer).map(Zeroizing::new)
    }
}

/// HTTP header carrying the worker protocol version (`1`, `2`, ...).
pub const PROTOCOL_VERSION_HEADER: &str = "x-htui-protocol-version";

/// Response body returned by `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Service status (`"ok"`).
    pub status: String,
    /// Minimum worker protocol version accepted by this server.
    pub protocol_min: u16,
    /// Maximum worker protocol version supported by this server.
    pub protocol_max: u16,
}

/// Request body sent to `POST /v1/enroll`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollRequest {
    /// Minimum protocol version supported by the enrolling worker.
    pub protocol_min: u16,
    /// Maximum protocol version supported by the enrolling worker.
    pub protocol_max: u16,
    /// Raw single-use enrolment token (`htui_et_...`). Redacted in `Debug`.
    #[serde(with = "zeroizing_serde")]
    pub token: Zeroizing<String>,
    /// Worker hostname.
    pub hostname: String,
    /// Worker operating system family.
    pub os_family: OsFamily,
    /// Worker operating system version.
    pub os_version: String,
    /// Worker CPU architecture.
    pub arch: String,
    /// Worker CPU model.
    pub cpu: String,
    /// Total RAM in MiB, if known.
    pub ram_mb: Option<i32>,
    /// Whether a GPU is present.
    pub gpu_present: bool,
    /// GPU vendor string, if known.
    pub gpu_vendor: Option<String>,
    /// `htui` binary version on the worker.
    pub htui_version: String,
    /// Optional operator-specified target name; defaults to `hostname`.
    pub target_name: Option<String>,
    /// Optional 64-char lowercase hex machine fingerprint.
    pub machine_fingerprint: Option<String>,
}

impl fmt::Debug for EnrollRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollRequest")
            .field("protocol_min", &self.protocol_min)
            .field("protocol_max", &self.protocol_max)
            .field("token", &"[REDACTED]")
            .field("hostname", &self.hostname)
            .field("os_family", &self.os_family)
            .field("os_version", &self.os_version)
            .field("arch", &self.arch)
            .field("cpu", &self.cpu)
            .field("ram_mb", &self.ram_mb)
            .field("gpu_present", &self.gpu_present)
            .field("gpu_vendor", &self.gpu_vendor)
            .field("htui_version", &self.htui_version)
            .field("target_name", &self.target_name)
            .field("machine_fingerprint", &self.machine_fingerprint)
            .finish()
    }
}

/// Response body returned by `POST /v1/enroll` (`201 Created`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollResponse {
    /// Negotiated worker protocol version.
    pub protocol_version: u16,
    /// Server-minted `box.id`.
    pub box_id: BoxId,
    /// Bound `target.id` (`kind = enrolled`).
    pub target_id: TargetId,
    /// Unique `target.name`.
    pub target_name: String,
    /// Active `worker_credential.id`.
    pub credential_id: WorkerCredentialId,
    /// Raw opaque bearer key (`htui_wk_...`) returned once to the enrolling worker. Redacted in `Debug`.
    #[serde(with = "zeroizing_serde")]
    pub worker_key: Zeroizing<String>,
}

impl fmt::Debug for EnrollResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollResponse")
            .field("protocol_version", &self.protocol_version)
            .field("box_id", &self.box_id)
            .field("target_id", &self.target_id)
            .field("target_name", &self.target_name)
            .field("credential_id", &self.credential_id)
            .field("worker_key", &"[REDACTED]")
            .finish()
    }
}

/// Response body returned by `GET /v1/whoami` (`200 OK`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoamiResponse {
    /// Negotiated/validated protocol version for this request.
    pub protocol_version: u16,
    /// Authorized `box.id`.
    pub box_id: BoxId,
    /// Active `worker_credential.id`.
    pub credential_id: WorkerCredentialId,
    /// Stored box hostname.
    pub hostname: String,
}

/// Structured JSON error body returned by server endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable explanation (never contains raw tokens or keys).
    pub error: String,
}

/// Parses and checks `X-Htui-Protocol-Version` against `[min, max]`.
pub(crate) fn validate_protocol_header(
    headers: &http::HeaderMap,
    min: u16,
    max: u16,
) -> Result<u16, String> {
    let raw = headers
        .get(PROTOCOL_VERSION_HEADER)
        .ok_or_else(|| format!("missing `{PROTOCOL_VERSION_HEADER}` header"))?
        .to_str()
        .map_err(|_| format!("invalid `{PROTOCOL_VERSION_HEADER}` header encoding"))?;
    let ver: u16 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid `{PROTOCOL_VERSION_HEADER}` value `{raw}`"))?;
    if ver < min || ver > max {
        return Err(format!(
            "unsupported worker protocol version {ver}; server accepts {min}..={max}"
        ));
    }
    Ok(ver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::{BoxId, OsFamily, TargetId, WorkerCredentialId};

    #[test]
    fn debug_impls_redact_raw_secrets() {
        let req = EnrollRequest {
            protocol_min: 1,
            protocol_max: 1,
            token: Zeroizing::new("htui_et_super_secret_token_value".to_owned()),
            hostname: "node-1".to_owned(),
            os_family: OsFamily::Linux,
            os_version: "24.04".to_owned(),
            arch: "x86_64".to_owned(),
            cpu: "cpu".to_owned(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            htui_version: "0.2.0".to_owned(),
            target_name: None,
            machine_fingerprint: None,
        };
        let req_dbg = format!("{req:?}");
        assert!(!req_dbg.contains("htui_et_super_secret_token_value"));
        assert!(req_dbg.contains("[REDACTED]"));

        let resp = EnrollResponse {
            protocol_version: 1,
            box_id: BoxId::new(),
            target_id: TargetId::new(),
            target_name: "node-1".to_owned(),
            credential_id: WorkerCredentialId::new(),
            worker_key: Zeroizing::new("htui_wk_super_secret_key_value".to_owned()),
        };
        let resp_dbg = format!("{resp:?}");
        assert!(!resp_dbg.contains("htui_wk_super_secret_key_value"));
        assert!(resp_dbg.contains("[REDACTED]"));
    }
}
