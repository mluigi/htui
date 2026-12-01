//! Axum router, endpoint handlers, and HTTP/TLS listener loop (MOD-47 M1).

use core::fmt;
use std::future::poll_fn;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use htui_core::model::{
    EnrolWorkerRequest, WORKER_PROTOCOL_MAX, WORKER_PROTOCOL_MIN, enrolment_field_nul,
    enrolment_hostname_empty, enrolment_token_consumed, enrolment_token_expired,
    enrolment_token_invalid, enrolment_token_revoked, invalid_sha256_hash, negotiate_protocol,
};
use htui_core::store::{ServerStore, StoreError, WorkerHost};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tower::Service as _;

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DRAIN_GRACE: Duration = Duration::from_secs(10);
const ACCEPT_ERR_BACKOFF: Duration = Duration::from_millis(50);

use crate::crypto::{generate_worker_key, sha256_hex};
use crate::live_hub::{LiveHub, live_upgrade};
use crate::live_protocol::LIVE_WS_PATH;
use crate::protocol::{
    EnrollRequest, EnrollResponse, ErrorBody, HealthResponse, WhoamiResponse,
    validate_protocol_header,
};
use crate::ws_protocol::WORKER_WS_PATH;
use crate::ws_server::{SessionRegistry, ws_upgrade};

/// Default interval between active-session credential revocation checks.
const DEFAULT_REVOCATION_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Shared application state for the control-plane HTTP/TLS server.
#[derive(Clone)]
pub struct ServerState<S> {
    /// Backing [`ServerStore`] (`PgStore` in production, `MemStore` in unit tests).
    pub store: S,
    /// Minimum supported worker protocol version.
    pub protocol_min: u16,
    /// Maximum supported worker protocol version.
    pub protocol_max: u16,
    /// Registry of open worker WebSocket sessions.
    pub sessions: SessionRegistry,
    /// How often open WebSocket sessions re-check credential revocation.
    pub revocation_check_interval: Duration,
    /// Cancellation token signalling open WebSocket sessions to close on server shutdown.
    pub shutdown: CancellationToken,
    /// The live relay hub worker sessions publish into and `/v1/live` subscribers read.
    pub live: LiveHub,
}

impl<S> fmt::Debug for ServerState<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerState")
            .field("protocol_min", &self.protocol_min)
            .field("protocol_max", &self.protocol_max)
            .field("sessions", &self.sessions)
            .field("revocation_check_interval", &self.revocation_check_interval)
            .field("shutdown_cancelled", &self.shutdown.is_cancelled())
            .field("live", &self.live)
            .finish_non_exhaustive()
    }
}

impl<S> ServerState<S> {
    /// Builds [`ServerState`] with the build's default protocol range (`WORKER_PROTOCOL_MIN..=MAX`).
    pub fn new(store: S) -> Self {
        Self {
            store,
            protocol_min: WORKER_PROTOCOL_MIN,
            protocol_max: WORKER_PROTOCOL_MAX,
            sessions: SessionRegistry::new(),
            revocation_check_interval: DEFAULT_REVOCATION_CHECK_INTERVAL,
            shutdown: CancellationToken::new(),
            live: LiveHub::new(),
        }
    }

    /// Binds the server shutdown token so active WebSocket sessions close cleanly on shutdown.
    #[must_use]
    pub fn with_shutdown(mut self, shutdown: CancellationToken) -> Self {
        self.shutdown = shutdown;
        self
    }

    /// Overrides the periodic credential revocation check interval for active WebSocket sessions.
    #[must_use]
    pub fn with_revocation_check_interval(mut self, interval: Duration) -> Self {
        self.revocation_check_interval = interval;
        self
    }

    /// Replaces the live relay hub, for example one with a shorter idle limit or verdict TTL.
    #[must_use]
    pub fn with_live_hub(mut self, live: LiveHub) -> Self {
        self.live = live;
        self
    }

    /// Overrides the server's accepted worker protocol version range (`min..=max`).
    #[must_use]
    pub fn with_protocol_range(mut self, min: u16, max: u16) -> Self {
        self.protocol_min = min;
        self.protocol_max = max;
        self
    }
}

/// Constructs the M1/M2 control-plane [`Router`].
pub fn router<S>(state: ServerState<S>) -> Router
where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/healthz", get(healthz::<S>))
        .route("/v1/enroll", post(enroll::<S>))
        .route("/v1/whoami", get(whoami::<S>))
        .route(WORKER_WS_PATH, get(ws_upgrade::<S>))
        .route(LIVE_WS_PATH, get(live_upgrade::<S>))
        .with_state(Arc::new(state))
}

/// Serves `router` over `listener`, optionally wrapping accepted TCP streams in `tls`, until `shutdown`.
///
/// # Errors
///
/// Returns any fatal listener accept or HTTP server error.
pub async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    router: Router,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let Some(acceptor) = tls else {
        return axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await;
    };

    let builder = Arc::new(auto::Builder::new(TokioExecutor::new()));
    let mut conns: JoinSet<()> = JoinSet::new();
    loop {
        while conns.try_join_next().is_some() {}
        let accepted = tokio::select! {
            () = shutdown.cancelled() => break,
            res = listener.accept() => res,
        };
        let (tcp, peer) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(%err, "TLS accept error; retrying after brief backoff");
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = tokio::time::sleep(ACCEPT_ERR_BACKOFF) => continue,
                }
            }
        };
        let acceptor = acceptor.clone();
        let router = router.clone();
        let builder = builder.clone();
        let conn_shutdown = shutdown.clone();
        conns.spawn(async move {
            let accept_res = tokio::select! {
                () = conn_shutdown.cancelled() => return,
                res = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp)) => res,
            };
            let tls_stream = match accept_res {
                Ok(Ok(s)) => s,
                Ok(Err(err)) => {
                    tracing::debug!(%peer, "TLS handshake failed: {err}");
                    return;
                }
                Err(_) => {
                    tracing::debug!(%peer, "TLS handshake timed out");
                    return;
                }
            };
            let io = TokioIo::new(tls_stream);
            let service =
                hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let mut svc = router.clone();
                    async move {
                        let req = req.map(axum::body::Body::new);
                        let _ = poll_fn(|cx| {
                            <Router as tower::Service<http::Request<axum::body::Body>>>::poll_ready(
                                &mut svc, cx,
                            )
                        })
                        .await;
                        svc.call(req).await
                    }
                });
            let conn = builder.serve_connection_with_upgrades(io, service);
            tokio::pin!(conn);
            tokio::select! {
                () = conn_shutdown.cancelled() => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.await;
                }
                res = conn.as_mut() => {
                    if let Err(err) = res {
                        tracing::debug!(%peer, "HTTPS connection ended: {err}");
                    }
                }
            }
        });
    }

    let drain = tokio::time::timeout(DRAIN_GRACE, async {
        while conns.join_next().await.is_some() {}
    })
    .await;
    if drain.is_err() {
        tracing::warn!(
            "timed out waiting for HTTPS connections to drain; aborting remaining tasks"
        );
        conns.abort_all();
    }
    Ok(())
}

async fn healthz<S>(State(state): State<Arc<ServerState<S>>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        protocol_min: state.protocol_min,
        protocol_max: state.protocol_max,
    })
}

async fn enroll<S>(
    State(state): State<Arc<ServerState<S>>>,
    Json(req): Json<EnrollRequest>,
) -> Response
where
    S: ServerStore + Clone + Send + Sync + 'static,
{
    let Some(negotiated) = negotiate_protocol(
        req.protocol_min,
        req.protocol_max,
        state.protocol_min,
        state.protocol_max,
    ) else {
        return err_response(
            StatusCode::UPGRADE_REQUIRED,
            "protocol_mismatch",
            format!(
                "worker protocol {}..={} incompatible with server {}..={}",
                req.protocol_min, req.protocol_max, state.protocol_min, state.protocol_max
            ),
        );
    };

    if req.token.trim().is_empty() {
        return err_response(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            enrolment_token_invalid(),
        );
    }

    let worker_key = match generate_worker_key() {
        Ok(k) => k,
        Err(err) => {
            tracing::error!(%err, "failed to generate worker key");
            return err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "crypto_error",
                "internal server error",
            );
        }
    };

    let store_req = EnrolWorkerRequest {
        token_hash: sha256_hex(req.token.trim()),
        worker_key_hash: sha256_hex(&worker_key),
        hostname: req.hostname,
        os_family: req.os_family,
        os_version: req.os_version,
        arch: req.arch,
        cpu: req.cpu,
        ram_mb: req.ram_mb,
        gpu_present: req.gpu_present,
        gpu_vendor: req.gpu_vendor,
        htui_version: req.htui_version,
        target_name: req.target_name,
        machine_fingerprint: req.machine_fingerprint,
    };

    match state.store.redeem_enrolment_token(store_req).await {
        Ok(enrolled) => (
            StatusCode::CREATED,
            Json(EnrollResponse {
                protocol_version: negotiated,
                box_id: enrolled.box_id,
                target_id: enrolled.target_id,
                target_name: enrolled.target_name,
                credential_id: enrolled.credential_id,
                worker_key,
            }),
        )
            .into_response(),
        Err(StoreError::Constraint(msg)) => map_enroll_constraint(&msg),
        Err(err) => {
            tracing::error!(%err, "store error during /v1/enroll");
            err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "internal server error",
            )
        }
    }
}

async fn whoami<S>(State(state): State<Arc<ServerState<S>>>, headers: HeaderMap) -> Response
where
    S: ServerStore + Clone + Send + Sync + 'static,
{
    let protocol_version =
        match validate_protocol_header(&headers, state.protocol_min, state.protocol_max) {
            Ok(v) => v,
            Err(msg) => {
                return err_response(StatusCode::UPGRADE_REQUIRED, "protocol_mismatch", msg);
            }
        };

    let Some(token) = bearer_token(&headers) else {
        return err_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or malformed Authorization Bearer token",
        );
    };

    let key_hash = sha256_hex(token);
    match state.store.authenticate_worker(&key_hash).await {
        Ok(Some(authed)) => (
            StatusCode::OK,
            Json(WhoamiResponse {
                protocol_version,
                box_id: authed.box_id,
                credential_id: authed.credential_id,
                hostname: authed.hostname,
            }),
        )
            .into_response(),
        Ok(None) => err_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "worker credential is invalid or revoked",
        ),
        Err(StoreError::Constraint(msg)) => {
            if msg == invalid_sha256_hash() {
                err_response(StatusCode::BAD_REQUEST, "bad_request", msg)
            } else {
                tracing::warn!(%msg, "unexpected constraint error in /v1/whoami");
                err_response(StatusCode::BAD_REQUEST, "bad_request", "invalid request")
            }
        }
        Err(err) => {
            tracing::error!(%err, "store error during /v1/whoami");
            err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "internal server error",
            )
        }
    }
}

pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    Some(token)
}

fn map_enroll_constraint(msg: &str) -> Response {
    if msg == enrolment_token_invalid()
        || msg == enrolment_token_expired()
        || msg == enrolment_token_revoked()
    {
        return err_response(StatusCode::UNAUTHORIZED, "token_rejected", msg);
    }
    if msg == enrolment_token_consumed() {
        return err_response(StatusCode::CONFLICT, "token_consumed", msg);
    }
    if msg == enrolment_hostname_empty()
        || msg == enrolment_field_nul()
        || msg == invalid_sha256_hash()
    {
        return err_response(StatusCode::BAD_REQUEST, "bad_request", msg);
    }
    tracing::warn!(%msg, "unmapped store constraint during /v1/enroll");
    err_response(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "enrolment request rejected",
    )
}

pub(crate) fn err_response(status: StatusCode, code: &str, msg: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            code: code.to_owned(),
            error: msg.into(),
        }),
    )
        .into_response()
}
