//! Self-hosted `htui server` control plane, enrolment client, and worker key store (MOD-47 M1).
//!
//! Keeps no durable state of its own (`R-ID-3`): every token and worker credential persists in
//! Postgres through [`htui_core::store::ServerStore`] as a SHA-256 hex digest only.
//! Must never link terminal crates (`ratatui`, `crossterm`), pinned by `tests/it/deps.rs`.

pub mod app;
pub mod client;
pub mod crypto;
pub mod key_store;
pub mod live_hub;
pub mod live_protocol;
pub mod protocol;
pub mod remote_store;
pub mod rpc;
pub mod tls;
pub mod ws_client;
pub mod ws_protocol;
pub mod ws_server;

pub use app::{ServerState, router, serve};
pub use client::{ClientError, EnrolClient};
pub use crypto::{
    CryptoError, LIVE_TICKET_PREFIX, constant_time_eq, generate_enrolment_token,
    generate_live_ticket, generate_worker_key, sha256_hex,
};
pub use key_store::{
    EnrolledBoxConfig, KeyStoreError, WORKER_CREDENTIAL_NAME, WORKER_KEY_SERVICE, WORKER_KEY_USER,
    WorkerKeySource, WorkerKeyStore,
};
pub use live_hub::LiveHub;
pub use live_protocol::{
    LIVE_HUB_CAPACITY, LIVE_MAX_SUBSCRIBERS, LIVE_PROTOCOL_MAX, LIVE_PROTOCOL_MIN, LIVE_WS_PATH,
    LiveConnectError, LiveConnection, LiveEvent, LivePermission, LiveServerFrame,
    LiveSubscriberFrame, LiveTicket, connect_live, live_ws_uri,
};
pub use protocol::{
    EnrollRequest, EnrollResponse, ErrorBody, HealthResponse, PROTOCOL_VERSION_HEADER,
    WhoamiResponse,
};
pub use remote_store::RemoteWorkerStore;
pub use rpc::{WireMemoryRevalidation, WireNewRunMemory, WorkerRpc, dispatch_rpc};
pub use tls::{
    TlsAcceptor, TlsError, TlsMode, load_tls_acceptor, prepare_tls, validate_bind,
    validate_server_url,
};
pub use ws_client::{RemoteConnectError, RemoteWorkerConfig};
pub use ws_protocol::{
    ClientFrame, HelloPayload, PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER, RpcResult, ServerFrame,
    ServerPush, WORKER_WS_PATH, WS_CLOSE_REVOKED, WakeKind, WireStoreError, negotiate_ws_headers,
};
pub use ws_server::{SessionRegistry, WS_MAX_MESSAGE_BYTES};
