//! Versioned WebSocket protocol frames, negotiation headers, and wire error mapping (MOD-47 M2).

use std::fmt;

use http::HeaderMap;
use htui_core::model::{
    BoxId, LiveDelta, ParseEnumError, StepId, UserId, WorkerCredentialId, negotiate_protocol,
};
use htui_core::store::StoreError;
use serde::{Deserialize, Serialize};

use crate::protocol::validate_protocol_header;
use crate::rpc::WorkerRpc;

/// Request header carrying the worker's minimum supported protocol version (`N-1` negotiation).
pub const PROTOCOL_MIN_HEADER: &str = "x-htui-protocol-min";

/// Request header carrying the worker's maximum supported protocol version (`N-1` negotiation).
pub const PROTOCOL_MAX_HEADER: &str = "x-htui-protocol-max";

/// Custom WebSocket close code sent when the server revokes an active session's credential.
pub const WS_CLOSE_REVOKED: u16 = 4401;

/// WebSocket endpoint path for enrolled workers.
pub const WORKER_WS_PATH: &str = "/v1/ws";

/// Known [`StoreError::NotFound`] table names reconstructed without leaking static strings.
const KNOWN_NOT_FOUND_ENTITIES: &[&str] = &[
    "agent",
    "agent_box",
    "app_setting",
    "box",
    "command_run",
    "component",
    "component_kind",
    "document",
    "document_link",
    "enrolment_token",
    "item",
    "item_draft",
    "item_kind",
    "item_link",
    "item_requirement",
    "memory_entry",
    "persona",
    "project",
    "prompt_template",
    "repo",
    "requirement",
    "requirement_area",
    "requirement_draft",
    "requirement_spec",
    "run",
    "run_command",
    "run_step",
    "status_request",
    "step_graph",
    "step_graph_edge",
    "step_graph_phase",
    "step_permission",
    "worker_credential",
    "workspace",
    "workspace_project",
];

/// Known [`StoreError::ReadOnly`] labels reconstructed without leaking static strings.
const KNOWN_READ_ONLY_REASONS: &[&str] = &[
    "mirror",
    "read-only",
    "read only",
    "offline",
    "local mirror",
    "replica",
    "read-only pool",
    "worker is disconnected",
];

/// Known `str_enum!` / custom enum names for [`ParseEnumError`].
const KNOWN_ENUM_NAMES: &[&str] = &[
    "ActivityClass",
    "ActivityKind",
    "ArtifactLinkKind",
    "Billing",
    "BindingKind",
    "BoxKind",
    "BundlePartKind",
    "BundleRole",
    "CitationAction",
    "CitationKind",
    "CollectState",
    "CommandRunStatus",
    "ComponentType",
    "CoordinatorOwner",
    "DraftStatus",
    "EventKind",
    "EventRole",
    "LandStatus",
    "LinkKind",
    "LogShipLevel",
    "MemoryKind",
    "MemoryRevisionReason",
    "MemoryState",
    "OsFamily",
    "PermissionStatus",
    "PlanScope",
    "PlanStatus",
    "Priority",
    "RequirementDraftOp",
    "RequirementStatus",
    "Resolution",
    "RunCommandKind",
    "RunCommandStatus",
    "RunKind",
    "RunMode",
    "RunStatus",
    "Status",
    "StepRole",
    "StepStatus",
    "StopMode",
    "SuspectReason",
    "TargetKind",
    "TargetSource",
    "Transport",
];

/// Negotiates a WebSocket handshake's protocol version using either
/// (`x-htui-protocol-min`, `x-htui-protocol-max`) range headers or legacy
/// `X-Htui-Protocol-Version`.
///
/// # Errors
///
/// Returns a descriptive failure message when headers are missing, malformed, inverted (`min > max`),
/// or outside `server_min..=server_max`.
pub fn negotiate_ws_headers(
    headers: &HeaderMap,
    server_min: u16,
    server_max: u16,
) -> Result<u16, String> {
    let has_min = headers.contains_key(PROTOCOL_MIN_HEADER);
    let has_max = headers.contains_key(PROTOCOL_MAX_HEADER);
    match (has_min, has_max) {
        (true, true) => {
            let w_min = parse_u16_header(headers, PROTOCOL_MIN_HEADER)?;
            let w_max = parse_u16_header(headers, PROTOCOL_MAX_HEADER)?;
            if w_min > w_max {
                return Err(format!(
                    "invalid `{PROTOCOL_MIN_HEADER}`/`{PROTOCOL_MAX_HEADER}` range: {w_min} > {w_max}"
                ));
            }
            negotiate_protocol(w_min, w_max, server_min, server_max).ok_or_else(|| {
                format!(
                    "worker protocol {w_min}..={w_max} incompatible with server \
                     {server_min}..={server_max}"
                )
            })
        }
        (true, false) => Err(format!("missing `{PROTOCOL_MAX_HEADER}` header")),
        (false, true) => Err(format!("missing `{PROTOCOL_MIN_HEADER}` header")),
        (false, false) => validate_protocol_header(headers, server_min, server_max),
    }
}

fn parse_u16_header(headers: &HeaderMap, name: &str) -> Result<u16, String> {
    let raw = headers
        .get(name)
        .ok_or_else(|| format!("missing `{name}` header"))?
        .to_str()
        .map_err(|_| format!("invalid `{name}` header encoding"))?;
    raw.trim()
        .parse::<u16>()
        .map_err(|_| format!("invalid `{name}` header value `{raw}`"))
}

/// Client-to-server WebSocket JSON text frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientFrame {
    /// Store RPC request expecting a correlated [`ServerFrame::Response`].
    Request {
        /// Connection-unique correlation id.
        id: u64,
        /// Remote store operation and serialized arguments.
        op: Box<WorkerRpc>,
    },
    /// Application-level keepalive heartbeat.
    Ping {
        /// Monotonic client sequence number echoed in [`ServerFrame::Pong`].
        seq: u64,
    },
    /// A live text delta of the worker's open recorder row (MOD-47 M4 D4/D5). Fire and forget:
    /// never answered, droppable. Sent only on a connection negotiated at protocol 2 or more;
    /// a v1 server would close the session on this frame.
    Live(LiveDelta),
}

/// Server-to-client WebSocket JSON text frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerFrame {
    /// Initial handshake frame pushed immediately after WebSocket upgrade completes.
    Hello(HelloPayload),
    /// Reply to a [`ClientFrame::Request`] with matching `id`.
    Response {
        /// Request id echoed from [`ClientFrame::Request`].
        id: u64,
        /// Success JSON value or typed store error.
        result: RpcResult,
    },
    /// Asynchronous server notification or terminal revocation notice.
    Push(ServerPush),
    /// Reply to [`ClientFrame::Ping`].
    Pong {
        /// Sequence number echoed from [`ClientFrame::Ping`].
        seq: u64,
    },
}

/// Session metadata sent by the server on connect in [`ServerFrame::Hello`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    /// Negotiated protocol version for this connection.
    pub protocol_version: u16,
    /// Server store identifier matching `WorkerStore::server_id()`.
    pub server_id: String,
    /// Authorized worker `box.id`.
    pub box_id: BoxId,
    /// Owning `app_user.id` for this worker box.
    pub user_id: UserId,
    /// Stored `box.hostname`.
    pub hostname: String,
    /// Active `worker_credential.id` bound to this session.
    pub credential_id: WorkerCredentialId,
}

/// Asynchronous notification categories pushed to connected workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WakeKind {
    /// A new run was queued or resumed for this box.
    RunQueued,
    /// A step command/follow-up/cancel arrived.
    Command,
    /// A permission request or answer settled.
    Permission,
    /// Generic wake hint (e.g. Postgres `LISTEN htui_hint`).
    Hint,
}

/// Asynchronous server push events delivered over an open worker WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerPush {
    /// Hints the worker to wake its runtime/sweep loop without waiting for the next poll tick.
    Wake {
        /// Cause of the wake signal.
        kind: WakeKind,
    },
    /// Credential was revoked while the session was active; connection closes with code `4401`.
    Revoked {
        /// Human-readable reason for operators/logs.
        reason: String,
    },
}

/// Serialized result payload inside [`ServerFrame::Response`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RpcResult {
    /// JSON-serialized method return value.
    Ok(serde_json::Value),
    /// Serialized [`StoreError`] preserving variant semantics across the wire.
    Err(WireStoreError),
}

/// Serializable wire representation covering all 7 variants of [`StoreError`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireStoreError {
    /// [`StoreError::NotFound`]
    NotFound {
        /// Table/entity name.
        entity: String,
        /// Missing identifier text.
        id: String,
    },
    /// [`StoreError::Constraint`]
    Constraint(String),
    /// [`StoreError::Fenced`]
    Fenced {
        /// Conflicting/fenced step id.
        step: StepId,
    },
    /// [`StoreError::ReadOnly`]
    ReadOnly(String),
    /// [`StoreError::Unreachable`]
    Unreachable(String),
    /// [`StoreError::Backend`]
    Backend(String),
    /// [`StoreError::ParseEnum`]
    ParseEnum {
        /// Target Rust enum name.
        enum_name: String,
        /// Rejected database text.
        value: String,
    },
}

impl From<&StoreError> for WireStoreError {
    fn from(err: &StoreError) -> Self {
        match err {
            StoreError::NotFound { entity, id } => Self::NotFound {
                entity: (*entity).to_owned(),
                id: id.clone(),
            },
            StoreError::Constraint(msg) => Self::Constraint(msg.clone()),
            StoreError::Fenced { step } => Self::Fenced { step: *step },
            StoreError::ReadOnly(reason) => Self::ReadOnly((*reason).to_owned()),
            StoreError::Unreachable(msg) => Self::Unreachable(msg.clone()),
            StoreError::Backend(msg) => Self::Backend(msg.clone()),
            StoreError::ParseEnum(parse) => Self::ParseEnum {
                enum_name: parse.enum_name.to_owned(),
                value: parse.value.clone(),
            },
        }
    }
}

impl WireStoreError {
    /// Reconstructs the local [`StoreError`] from its wire representation using static lookup tables.
    #[must_use]
    pub fn into_store_error(self) -> StoreError {
        match self {
            Self::NotFound { entity, id } => {
                if let Some(&known) = KNOWN_NOT_FOUND_ENTITIES.iter().find(|&&e| e == entity) {
                    StoreError::NotFound { entity: known, id }
                } else {
                    StoreError::Backend(format!("{entity} `{id}` not found"))
                }
            }
            Self::Constraint(msg) => StoreError::Constraint(msg),
            Self::Fenced { step } => StoreError::Fenced { step },
            Self::ReadOnly(reason) => {
                if let Some(&known) = KNOWN_READ_ONLY_REASONS.iter().find(|&&r| r == reason) {
                    StoreError::ReadOnly(known)
                } else {
                    StoreError::Backend(format!("read-only ({reason})"))
                }
            }
            Self::Unreachable(msg) => StoreError::Unreachable(msg),
            Self::Backend(msg) => StoreError::Backend(msg),
            Self::ParseEnum { enum_name, value } => {
                if let Some(&known) = KNOWN_ENUM_NAMES.iter().find(|&&e| e == enum_name) {
                    StoreError::ParseEnum(ParseEnumError {
                        enum_name: known,
                        value,
                    })
                } else {
                    StoreError::Backend(format!("`{value}` is not a valid {enum_name}"))
                }
            }
        }
    }
}

impl fmt::Display for WireStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { entity, id } => write!(f, "{entity} `{id}` not found"),
            Self::Constraint(msg) => write!(f, "constraint violated: {msg}"),
            Self::Fenced { step } => write!(f, "run_step {step} is not writable under this lease"),
            Self::ReadOnly(reason) => write!(f, "this backend is read-only ({reason})"),
            Self::Unreachable(msg) => write!(f, "store unreachable: {msg}"),
            Self::Backend(msg) => write!(f, "store backend error: {msg}"),
            Self::ParseEnum { enum_name, value } => {
                write!(f, "`{value}` is not a valid {enum_name}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_store_error_round_trips_all_seven_variants() {
        let step = StepId::new();
        let cases = vec![
            StoreError::NotFound {
                entity: "item",
                id: "item-1".to_owned(),
            },
            StoreError::Constraint("duplicate key".to_owned()),
            StoreError::Fenced { step },
            StoreError::ReadOnly("mirror"),
            StoreError::Unreachable("connection reset".to_owned()),
            StoreError::Backend("query failed".to_owned()),
            StoreError::ParseEnum(ParseEnumError {
                enum_name: "Status",
                value: "bogus".to_owned(),
            }),
        ];
        for err in cases {
            let wire = WireStoreError::from(&err);
            let json = serde_json::to_string(&wire).expect("serialize");
            let back: WireStoreError = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back.into_store_error(), err);
        }
    }

    #[test]
    fn a_live_client_frame_round_trips() {
        let frame = ClientFrame::Live(LiveDelta {
            run_id: htui_core::model::RunId::new(),
            step_id: StepId::new(),
            base_seq: 7,
            message_id: Some("m-1".to_owned()),
            thought: true,
            offset: 12,
            text: "hello \u{1F600} world".to_owned(),
        });
        let json = serde_json::to_string(&frame).expect("serialize");
        assert!(json.starts_with("{\"Live\":{"), "externally tagged: {json}");
        let back: ClientFrame = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, frame);
    }

    #[test]
    fn negotiate_ws_headers_handles_min_max_and_legacy() {
        let mut headers = HeaderMap::new();
        headers.insert(PROTOCOL_MIN_HEADER, "1".parse().unwrap());
        headers.insert(PROTOCOL_MAX_HEADER, "2".parse().unwrap());
        assert_eq!(negotiate_ws_headers(&headers, 1, 1), Ok(1));
        assert_eq!(negotiate_ws_headers(&headers, 1, 2), Ok(2));
        assert!(negotiate_ws_headers(&headers, 3, 4).is_err());

        let mut half = HeaderMap::new();
        half.insert(PROTOCOL_MIN_HEADER, "1".parse().unwrap());
        assert!(negotiate_ws_headers(&half, 1, 2).is_err());

        let mut inverted = HeaderMap::new();
        inverted.insert(PROTOCOL_MIN_HEADER, "3".parse().unwrap());
        inverted.insert(PROTOCOL_MAX_HEADER, "1".parse().unwrap());
        assert!(negotiate_ws_headers(&inverted, 1, 4).is_err());
    }
}
