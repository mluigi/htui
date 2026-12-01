//! WebSocket session registry, upgrade handler, RPC loop, and active-session revocation (MOD-47 M2).

use core::fmt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::{AuthenticatedWorker, BoxId, WorkerCredentialId, invalid_sha256_hash};
use htui_core::store::{ServerStore, StoreError, WorkerHost, WorkerStore};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use crate::app::{ServerState, bearer_token, err_response};
use crate::crypto::sha256_hex;
use crate::live_hub::{LiveGate, publish_permission};
use crate::rpc::WorkerRpc;
use crate::rpc::dispatch_rpc;
use crate::ws_protocol::{
    ClientFrame, HelloPayload, RpcResult, ServerFrame, ServerPush, WS_CLOSE_REVOKED, WakeKind,
    WireStoreError, negotiate_ws_headers,
};

/// The largest WebSocket message or frame either end accepts: 1 MiB. A 256 KiB bundle chunk is
/// about 350 KB of JSON, one frame under this cap (MOD-47 M3 T3).
pub const WS_MAX_MESSAGE_BYTES: usize = 1 << 20;

const MAX_IN_FLIGHT_RPCS: usize = 64;
const OUTBOUND_PUSH_CAP: usize = 64;
const WS_CLOSE_INVALID_PAYLOAD: u16 = 1007;

struct RegisteredSession {
    box_id: BoxId,
    credential_id: WorkerCredentialId,
    tx: mpsc::Sender<ServerPush>,
    revoke_tx: watch::Sender<Option<String>>,
}

/// Thread-safe registry of currently open worker WebSocket sessions (MOD-47 M2).
#[derive(Clone, Default)]
pub struct SessionRegistry {
    inner: Arc<RwLock<RegistryState>>,
}

#[derive(Default)]
struct RegistryState {
    next_id: AtomicU64,
    sessions: HashMap<u64, RegisteredSession>,
}

impl fmt::Debug for SessionRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.connected_count();
        f.debug_struct("SessionRegistry")
            .field("connected_count", &count)
            .finish()
    }
}

impl SessionRegistry {
    /// Creates an empty session registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn register(
        &self,
        box_id: BoxId,
        credential_id: WorkerCredentialId,
        tx: mpsc::Sender<ServerPush>,
        revoke_tx: watch::Sender<Option<String>>,
    ) -> u64 {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = guard.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        guard.sessions.insert(
            id,
            RegisteredSession {
                box_id,
                credential_id,
                tx,
                revoke_tx,
            },
        );
        id
    }

    fn unregister(&self, session_id: u64) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sessions.remove(&session_id);
    }

    /// Number of currently connected worker sessions.
    #[must_use]
    pub fn connected_count(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .len()
    }

    /// Sends `Wake { kind }` to every connected worker session, returning how many received it.
    #[must_use]
    pub fn broadcast_wake(&self, kind: WakeKind) -> usize {
        self.send_matching(|_| true, || ServerPush::Wake { kind })
    }

    /// Sends `Wake { kind }` to every connected session belonging to `box_id`.
    #[must_use]
    pub fn wake_box(&self, box_id: BoxId, kind: WakeKind) -> usize {
        self.send_matching(|s| s.box_id == box_id, || ServerPush::Wake { kind })
    }

    /// Notifies and disconnects all open sessions for `box_id` with close code `4401`.
    #[must_use]
    pub fn disconnect_box(&self, box_id: BoxId, reason: &str) -> usize {
        self.revoke_matching(|s| s.box_id == box_id, reason)
    }

    /// Notifies and disconnects all open sessions authenticated with `credential_id`.
    #[must_use]
    pub fn disconnect_credential(&self, credential_id: WorkerCredentialId, reason: &str) -> usize {
        self.revoke_matching(|s| s.credential_id == credential_id, reason)
    }

    fn send_matching(
        &self,
        pred: impl Fn(&RegisteredSession) -> bool,
        make: impl Fn() -> ServerPush,
    ) -> usize {
        let senders: Vec<mpsc::Sender<ServerPush>> = {
            let guard = self
                .inner
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .sessions
                .values()
                .filter(|s| pred(s))
                .map(|s| s.tx.clone())
                .collect()
        };
        let mut delivered = 0_usize;
        for tx in senders {
            if tx.try_send(make()).is_ok() {
                delivered += 1;
            }
        }
        delivered
    }

    fn revoke_matching(&self, pred: impl Fn(&RegisteredSession) -> bool, reason: &str) -> usize {
        let senders: Vec<watch::Sender<Option<String>>> = {
            let guard = self
                .inner
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .sessions
                .values()
                .filter(|s| pred(s))
                .map(|s| s.revoke_tx.clone())
                .collect()
        };
        let mut delivered = 0_usize;
        for tx in senders {
            if tx.send_if_modified(|cur| {
                if cur.is_none() {
                    *cur = Some(reason.to_owned());
                    true
                } else {
                    false
                }
            }) {
                delivered += 1;
            }
        }
        delivered
    }
}

/// Axum handler for `GET /v1/ws` upgrading authenticated enrolled workers to the RPC channel.
pub(crate) async fn ws_upgrade<S>(
    ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState<S>>>,
    headers: HeaderMap,
) -> Response
where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    let protocol_version =
        match negotiate_ws_headers(&headers, state.protocol_min, state.protocol_max) {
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
    let authed = match state.store.authenticate_worker(&key_hash).await {
        Ok(Some(worker)) => worker,
        Ok(None) => {
            return err_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "worker credential is invalid or revoked",
            );
        }
        Err(StoreError::Constraint(msg)) => {
            if msg == invalid_sha256_hash() {
                return err_response(StatusCode::BAD_REQUEST, "bad_request", msg);
            }
            tracing::warn!(%msg, "unexpected constraint error in /v1/ws");
            return err_response(StatusCode::BAD_REQUEST, "bad_request", "invalid request");
        }
        Err(err) => {
            tracing::error!(%err, "store error during /v1/ws upgrade");
            return err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "internal server error",
            );
        }
    };

    ws.max_message_size(WS_MAX_MESSAGE_BYTES)
        .max_frame_size(WS_MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_ws_session(socket, state, authed, protocol_version))
}

async fn handle_ws_session<S>(
    socket: WebSocket,
    state: Arc<ServerState<S>>,
    authed: AuthenticatedWorker,
    protocol_version: u16,
) where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    let (mut sink, mut stream) = socket.split();
    let server_id = state
        .store
        .writer()
        .map(|w| w.server_id().to_owned())
        .unwrap_or_default();

    let hello = ServerFrame::Hello(HelloPayload {
        protocol_version,
        server_id,
        box_id: authed.box_id,
        user_id: authed.user_id,
        hostname: authed.hostname.clone(),
        credential_id: authed.credential_id,
    });
    let hello_sent = tokio::select! {
        () = state.shutdown.cancelled() => return,
        res = tokio::time::timeout(std::time::Duration::from_secs(5), send_frame(&mut sink, &hello)) => res,
    };
    if !matches!(hello_sent, Ok(Ok(()))) {
        return;
    }

    let (push_tx, mut push_rx) = mpsc::channel::<ServerPush>(OUTBOUND_PUSH_CAP);
    let (revoke_tx, mut revoke_rx) = watch::channel::<Option<String>>(None);
    let session_id =
        state
            .sessions
            .register(authed.box_id, authed.credential_id, push_tx, revoke_tx);
    let _unregister = SessionGuard {
        registry: state.sessions.clone(),
        session_id,
    };

    let (resp_tx, mut resp_rx) = mpsc::channel::<ServerFrame>(MAX_IN_FLIGHT_RPCS * 2);
    let semaphore = Arc::new(Semaphore::new(MAX_IN_FLIGHT_RPCS));
    let mut next_permit: Option<OwnedSemaphorePermit> = None;
    let mut workers: JoinSet<()> = JoinSet::new();
    let live_gate = LiveGate::new(state.live.verdict_ttl());

    let check_interval = state
        .revocation_check_interval
        .max(std::time::Duration::from_millis(20));
    let mut ticker = tokio::time::interval(check_interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Skip the immediate first tick so connect doesn't re-query right after authenticate_worker.
    ticker.tick().await;

    loop {
        while workers.try_join_next().is_some() {}
        let revoked = revoke_rx.borrow().clone();
        if let Some(reason) = revoked {
            let _ = close_revoked(&mut sink, WS_CLOSE_REVOKED, &reason).await;
            break;
        }
        tokio::select! {
            () = state.shutdown.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                let _ = sink.close().await;
                break;
            }
            changed = revoke_rx.changed() => {
                let revoked = revoke_rx.borrow().clone();
                if let Some(reason) = revoked {
                    let _ = close_revoked(&mut sink, WS_CLOSE_REVOKED, &reason).await;
                    break;
                }
                if changed.is_err() {
                    break;
                }
            }
            permit_res = semaphore.clone().acquire_owned(), if next_permit.is_none() => {
                match permit_res {
                    Ok(permit) => next_permit = Some(permit),
                    Err(_) => break,
                }
            }
            maybe_msg = stream.next(), if next_permit.is_some() => {
                match maybe_msg {
                    Some(Ok(Message::Text(text))) => {
                        let frame: ClientFrame = match serde_json::from_str(text.as_str()) {
                            Ok(f) => f,
                            Err(err) => {
                                tracing::debug!(box_id = %authed.box_id, %err, "malformed WS client frame");
                                let _ = sink
                                    .send(Message::Close(Some(CloseFrame {
                                        code: WS_CLOSE_INVALID_PAYLOAD,
                                        reason: "malformed request frame".into(),
                                    })))
                                    .await;
                                let _ = sink.close().await;
                                break;
                            }
                        };
                        match frame {
                            ClientFrame::Ping { seq } => {
                                if send_frame(&mut sink, &ServerFrame::Pong { seq }).await.is_err() {
                                    break;
                                }
                            }
                            ClientFrame::Live(delta) => {
                                // No RPC permit: the permit stays for the next frame.
                                live_gate.publish_delta(&state, &authed, protocol_version, delta, &mut workers);
                            }
                            ClientFrame::Request { id, op } => {
                                let Some(permit) = next_permit.take() else {
                                    unreachable!("stream.next() arm only enabled with next_permit.is_some()");
                                };
                                let state = state.clone();
                                let authed = authed.clone();
                                let resp_tx = resp_tx.clone();
                                // A served `OpenPermission` is announced to live subscribers (D1).
                                let permission = match &*op {
                                    WorkerRpc::OpenPermission { open } => {
                                        Some((open.run_id, open.run_step_id, open.id))
                                    }
                                    _ => None,
                                };
                                workers.spawn(async move {
                                    let _permit = permit;
                                    match state.store.is_credential_active(authed.credential_id).await {
                                        Ok(true) => {}
                                        Ok(false) => {
                                            let _ = state.sessions.disconnect_credential(
                                                authed.credential_id,
                                                "worker credential revoked",
                                            );
                                            return;
                                        }
                                        Err(err) => {
                                            tracing::warn!(%err, "credential activity check failed before RPC");
                                            let _ = resp_tx
                                                .send(ServerFrame::Response {
                                                    id,
                                                    result: RpcResult::Err(WireStoreError::from(&err)),
                                                })
                                                .await;
                                            return;
                                        }
                                    }
                                    let outcome = dispatch_rpc(&state.store, &authed, *op).await;
                                    let announce = permission.filter(|_| outcome.is_ok());
                                    let result = match outcome {
                                        Ok(val) => RpcResult::Ok(val),
                                        Err(err) => RpcResult::Err(WireStoreError::from(&err)),
                                    };
                                    let _ = resp_tx.send(ServerFrame::Response { id, result }).await;
                                    if let Some((run_id, step_id, permission_id)) = announce {
                                        publish_permission(&state, run_id, step_id, permission_id).await;
                                    }
                                });
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(_))) => {
                        tracing::debug!(box_id = %authed.box_id, "unexpected binary WS frame");
                        break;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(err)) => {
                        tracing::debug!(box_id = %authed.box_id, %err, "WS stream error");
                        break;
                    }
                }
            }
            Some(frame) = resp_rx.recv() => {
                if send_frame(&mut sink, &frame).await.is_err() {
                    break;
                }
            }
            Some(push) = push_rx.recv() => {
                if send_frame(&mut sink, &ServerFrame::Push(push)).await.is_err() {
                    break;
                }
            }
            _ = ticker.tick() => {
                match state.store.is_credential_active(authed.credential_id).await {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = close_revoked(
                            &mut sink,
                            WS_CLOSE_REVOKED,
                            "worker credential revoked",
                        )
                        .await;
                        break;
                    }
                    Err(err) => {
                        tracing::warn!(%err, "periodic credential check failed");
                    }
                }
            }
        }
    }

    workers.abort_all();
    while workers.join_next().await.is_some() {}
}

struct SessionGuard {
    registry: SessionRegistry,
    session_id: u64,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.registry.unregister(self.session_id);
    }
}

async fn send_frame<S>(sink: &mut S, frame: &ServerFrame) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let json = serde_json::to_string(frame).map_err(|_| ())?;
    sink.send(Message::Text(json.into())).await.map_err(|_| ())
}

async fn close_revoked<S>(sink: &mut S, code: u16, reason: &str) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let _ = send_frame(
        sink,
        &ServerFrame::Push(ServerPush::Revoked {
            reason: reason.to_owned(),
        }),
    )
    .await;
    let _ = sink
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.to_owned().into(),
        })))
        .await;
    sink.close().await.map_err(|_| ())
}
