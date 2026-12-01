//! Worker-side WebSocket RPC client, TLS connector, reconnect loop, and in-memory event
//! buffer (MOD-47 M2, PRD D3).

use core::fmt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use crate::ws_server::WS_MAX_MESSAGE_BYTES;
use futures_util::{SinkExt as _, StreamExt as _};
use http::Request;
use htui_core::model::{
    BoxId, LIVE_DELTA_MAX_TEXT, LiveDelta, LiveSink, SessionEvent, StepId, UserId,
    WORKER_LIVE_PROTOCOL_MIN, WORKER_PROTOCOL_MAX, WORKER_PROTOCOL_MIN, WorkerCredentialId,
};
use htui_core::store::{StepFence, StoreError};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};
use tokio_util::sync::CancellationToken;
use url::Url;
use zeroize::Zeroizing;

use crate::rpc::WorkerRpc;
use crate::tls::{TlsError, install_crypto_provider, validate_server_url};
use crate::ws_protocol::{
    ClientFrame, HelloPayload, PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER, RpcResult, ServerFrame,
    ServerPush, WORKER_WS_PATH, WS_CLOSE_REVOKED,
};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_RECONNECT_BASE: Duration = Duration::from_millis(250);
const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(5);
const DEFAULT_MAX_BUFFERED_EVENTS: usize = 8_192;
const DEFAULT_MAX_BUFFERED_BYTES: usize = 16 * 1024 * 1024;
const OUTBOUND_QUEUE_CAP: usize = 256;

/// How long the live pump merges deltas before it sends what it holds (D5).
pub(crate) const LIVE_PUMP_INTERVAL: Duration = Duration::from_millis(100);
/// Deltas the pump's channel holds; a full channel drops the offer (D5).
const LIVE_PUMP_QUEUE_CAP: usize = 256;
/// Steps the pump merges at once; a delta of a further step is dropped.
const LIVE_PUMP_MAX_STEPS: usize = 256;
/// Most text one step's merged delta holds before it is replaced by the newest.
const LIVE_PUMP_MAX_PENDING_TEXT: usize = 1 << 20;
/// Live frames the writer holds ahead of the wire: a second queue, apart from the RPC and
/// heartbeat one, so a delta is never queued ahead of an RPC (D5). A full queue drops the frame.
const LIVE_OUT_QUEUE_CAP: usize = 16;
pub(crate) const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Configuration for [`crate::RemoteWorkerStore::connect`].
#[derive(Clone)]
pub struct RemoteWorkerConfig {
    /// Control-plane base URL (`https://...` or loopback `http://...`).
    pub server_url: Url,
    /// Raw worker bearer secret (`htui_wk_...`). Redacted in `Debug`.
    pub worker_key: Zeroizing<String>,
    /// Optional custom CA PEM certificate file for self-signed/private CAs.
    pub ca_cert: Option<PathBuf>,
    /// Minimum worker protocol version supported by this client.
    pub protocol_min: u16,
    /// Maximum worker protocol version supported by this client.
    pub protocol_max: u16,
    /// Timeout waiting for an RPC response or initial `Hello`.
    pub request_timeout: Duration,
    /// Initial delay before reconnecting after an unexpected disconnect.
    pub reconnect_base: Duration,
    /// Maximum exponential backoff between reconnect attempts.
    pub reconnect_max: Duration,
    /// Maximum `SessionEvent` count buffered in memory while disconnected (`8_192` default).
    pub max_buffered_events: usize,
    /// Maximum serialized byte size buffered in memory while disconnected (`16 MiB` default).
    pub max_buffered_bytes: usize,
}

impl RemoteWorkerConfig {
    /// Creates a [`RemoteWorkerConfig`] with production defaults for protocol versions,
    /// timeouts, reconnect backoff, and in-memory buffer caps.
    #[must_use]
    pub fn new(server_url: Url, worker_key: Zeroizing<String>) -> Self {
        Self {
            server_url,
            worker_key,
            ca_cert: None,
            protocol_min: WORKER_PROTOCOL_MIN,
            protocol_max: WORKER_PROTOCOL_MAX,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            reconnect_base: DEFAULT_RECONNECT_BASE,
            reconnect_max: DEFAULT_RECONNECT_MAX,
            max_buffered_events: DEFAULT_MAX_BUFFERED_EVENTS,
            max_buffered_bytes: DEFAULT_MAX_BUFFERED_BYTES,
        }
    }
}

impl fmt::Debug for RemoteWorkerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteWorkerConfig")
            .field("server_url", &self.server_url.as_str())
            .field("worker_key", &"[REDACTED]")
            .field("ca_cert", &self.ca_cert)
            .field("protocol_min", &self.protocol_min)
            .field("protocol_max", &self.protocol_max)
            .field("request_timeout", &self.request_timeout)
            .field("reconnect_base", &self.reconnect_base)
            .field("reconnect_max", &self.reconnect_max)
            .field("max_buffered_events", &self.max_buffered_events)
            .field("max_buffered_bytes", &self.max_buffered_bytes)
            .finish()
    }
}

/// Failure during initial worker WebSocket connection or TLS/auth handshake.
#[derive(Debug, thiserror::Error)]
pub enum RemoteConnectError {
    /// TLS configuration or handshake failed.
    #[error("TLS error: {0}")]
    Tls(String),
    /// Custom CA PEM certificate loading failed.
    #[error("CA certificate error: {0}")]
    CaCert(String),
    /// Server rejected worker credential (`401 Unauthorized` or closed `4401`).
    #[error("worker credential rejected by control plane: {0}")]
    Unauthorized(String),
    /// Protocol negotiation failed (`426 Upgrade Required` or version range mismatch).
    #[error("protocol version mismatch: {0}")]
    ProtocolMismatch(String),
    /// Invalid URL, socket connection failure, or unexpected handshake close.
    #[error("transport error: {0}")]
    Transport(String),
}

impl From<TlsError> for RemoteConnectError {
    fn from(err: TlsError) -> Self {
        match err {
            TlsError::InvalidPem(_, _) => Self::Tls(err.to_string()),
            other => Self::Transport(other.to_string()),
        }
    }
}

/// What the envelope of an `AppendEvents` request (id, fence, tags) may take of a frame: a batch's
/// events are packed up to the cap less this.
const FRAME_ENVELOPE_ROOM: usize = 8 * 1024;

/// The serialized size of `value` in bytes, counted without keeping the text.
fn json_len<T: Serialize>(value: &T) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    if serde_json::to_writer(&mut count, value).is_err() {
        return usize::MAX;
    }
    count.0
}

/// `events` cut, in order, into batches whose frames stay under [`WS_MAX_MESSAGE_BYTES`].
///
/// # Errors
///
/// [`StoreError::Constraint`] when one event alone is over the room a frame has for events.
fn split_events(events: Vec<SessionEvent>) -> Result<Vec<Vec<SessionEvent>>, StoreError> {
    const ROOM: usize = WS_MAX_MESSAGE_BYTES - FRAME_ENVELOPE_ROOM;
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = 0_usize;
    for event in events {
        let bytes = json_len(&event).saturating_add(1);
        if bytes > ROOM {
            return Err(StoreError::Constraint(format!(
                "an event of {bytes} bytes does not fit a {WS_MAX_MESSAGE_BYTES}-byte WebSocket frame"
            )));
        }
        if current_bytes + bytes > ROOM && !current.is_empty() {
            batches.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current_bytes += bytes;
        current.push(event);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    Ok(batches)
}

#[derive(Debug)]
struct BufferedBatch {
    fence: StepFence,
    events: Vec<SessionEvent>,
    byte_len: usize,
}

#[derive(Debug)]
struct EventBuffer {
    batches: VecDeque<BufferedBatch>,
    total_events: usize,
    total_bytes: usize,
    max_events: usize,
    max_bytes: usize,
    fenced_steps: HashSet<StepId>,
}

impl EventBuffer {
    fn new(max_events: usize, max_bytes: usize) -> Self {
        Self {
            batches: VecDeque::new(),
            total_events: 0,
            total_bytes: 0,
            max_events,
            max_bytes,
            fenced_steps: HashSet::new(),
        }
    }

    fn first_fenced_step(&self, events: &[SessionEvent]) -> Option<StepId> {
        events
            .iter()
            .map(|e| e.run_step_id)
            .find(|step| self.fenced_steps.contains(step))
    }

    fn mark_fenced_and_drop_step(&mut self, step: StepId) {
        self.fenced_steps.insert(step);
        let mut retained = VecDeque::with_capacity(self.batches.len());
        let mut events_count = 0_usize;
        let mut bytes_count = 0_usize;
        for batch in self.batches.drain(..) {
            if batch.events.iter().any(|e| e.run_step_id == step) {
                continue;
            }
            events_count += batch.events.len();
            bytes_count += batch.byte_len;
            retained.push_back(batch);
        }
        self.batches = retained;
        self.total_events = events_count;
        self.total_bytes = bytes_count;
    }

    fn push(&mut self, fence: StepFence, events: Vec<SessionEvent>) -> Result<(), StoreError> {
        let byte_len = serde_json::to_vec(&events)
            .map(|v| v.len())
            .map_err(|err| StoreError::Backend(format!("serialize event batch: {err}")))?;
        let add_events = events.len();
        if self.total_events.saturating_add(add_events) > self.max_events
            || self.total_bytes.saturating_add(byte_len) > self.max_bytes
        {
            return Err(StoreError::Unreachable(
                "in-memory event buffer full while disconnected".to_owned(),
            ));
        }
        self.total_events += add_events;
        self.total_bytes += byte_len;
        self.batches.push_back(BufferedBatch {
            fence,
            events,
            byte_len,
        });
        Ok(())
    }

    fn pop_front(&mut self) -> Option<BufferedBatch> {
        let front = self.batches.pop_front()?;
        self.total_events = self.total_events.saturating_sub(front.events.len());
        self.total_bytes = self.total_bytes.saturating_sub(front.byte_len);
        Some(front)
    }

    fn clear_all(&mut self) {
        self.batches.clear();
        self.total_events = 0;
        self.total_bytes = 0;
    }
}

struct PendingGuard<'a> {
    pending: &'a StdMutex<HashMap<u64, oneshot::Sender<Result<Value, StoreError>>>>,
    id: u64,
    armed: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.id);
        }
    }
}

/// Shared inner state backing [`crate::RemoteWorkerStore`].
pub(crate) struct RemoteClientInner {
    hello: HelloPayload,
    ws_uri: String,
    connector: Connector,
    config: RemoteWorkerConfig,
    connected: AtomicBool,
    /// The protocol version of the current connection, refreshed by every `Hello` (D4).
    negotiated: AtomicU16,
    /// The live delta pump's front (D5).
    live: Arc<LivePump>,
    /// The writer's live queue, kept across reconnects; the writer drains it only while the RPC
    /// queue is empty.
    live_out: mpsc::Sender<LiveDelta>,
    /// How many times the supervisor has reopened the link after a drop (not the first connect).
    reconnects: AtomicU64,
    buffered_events: AtomicUsize,
    next_id: AtomicU64,
    revoked_token: CancellationToken,
    shutdown_token: CancellationToken,
    wake_notify: Arc<Notify>,
    outbound_tx: RwLock<Option<mpsc::Sender<ClientFrame>>>,
    pending: StdMutex<HashMap<u64, oneshot::Sender<Result<Value, StoreError>>>>,
    buffer: AsyncMutex<EventBuffer>,
    supervisor: StdMutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for RemoteClientInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteClientInner")
            .field("box_id", &self.hello.box_id)
            .field("server_id", &self.hello.server_id)
            .field("protocol_version", &self.hello.protocol_version)
            .field("connected", &self.connected.load(Ordering::Relaxed))
            .field(
                "buffered_events",
                &self.buffered_events.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl RemoteClientInner {
    pub(crate) async fn connect(
        config: RemoteWorkerConfig,
    ) -> Result<Arc<Self>, RemoteConnectError> {
        validate_server_url(&config.server_url)?;
        if config.protocol_min > config.protocol_max {
            return Err(RemoteConnectError::ProtocolMismatch(format!(
                "invalid protocol range {}..={}",
                config.protocol_min, config.protocol_max
            )));
        }
        let ws_uri = build_ws_uri(&config.server_url)?;
        let connector = build_tls_connector(config.ca_cert.as_deref())?;
        let (ws_stream, hello) = establish_connection(&ws_uri, &config, connector.clone()).await?;

        let (outbound_tx, outbound_rx) = mpsc::channel::<ClientFrame>(OUTBOUND_QUEUE_CAP);
        let (live_tx, live_rx) = mpsc::channel::<LiveDelta>(LIVE_PUMP_QUEUE_CAP);
        let (live_out, live_out_rx) = mpsc::channel::<LiveDelta>(LIVE_OUT_QUEUE_CAP);
        let first_version = hello.protocol_version;
        let negotiated = AtomicU16::new(hello.protocol_version);
        let buffer = EventBuffer::new(config.max_buffered_events, config.max_buffered_bytes);
        let inner = Arc::new(Self {
            hello,
            ws_uri,
            connector,
            config,
            connected: AtomicBool::new(true),
            negotiated,
            live: Arc::new(LivePump { tx: live_tx }),
            live_out,
            reconnects: AtomicU64::new(0),
            buffered_events: AtomicUsize::new(0),
            next_id: AtomicU64::new(1),
            revoked_token: CancellationToken::new(),
            shutdown_token: CancellationToken::new(),
            wake_notify: Arc::new(Notify::new()),
            outbound_tx: RwLock::new(Some(outbound_tx)),
            pending: StdMutex::new(HashMap::new()),
            buffer: AsyncMutex::new(buffer),
            supervisor: StdMutex::new(None),
        });

        tokio::spawn(run_live_pump(
            Arc::downgrade(&inner),
            live_rx,
            inner.shutdown_token.clone(),
        ));
        let handle = tokio::spawn(run_supervisor(
            inner.clone(),
            ws_stream,
            outbound_rx,
            live_out_rx,
            first_version,
        ));
        *inner
            .supervisor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        Ok(inner)
    }

    pub(crate) fn box_id(&self) -> BoxId {
        self.hello.box_id
    }

    pub(crate) fn user_id(&self) -> UserId {
        self.hello.user_id
    }

    pub(crate) fn credential_id(&self) -> WorkerCredentialId {
        self.hello.credential_id
    }

    pub(crate) fn protocol_version(&self) -> u16 {
        self.hello.protocol_version
    }

    /// The sink the recorder offers live deltas to.
    pub(crate) fn live_sink(&self) -> Arc<dyn LiveSink> {
        self.live.clone()
    }

    /// Queues one live frame when the link is up, negotiated v2 or later and not closed; a full
    /// live queue drops it. Never waits, never buffers, never retries. The check here only spares
    /// the queue: the writer decides again against the version of the connection it writes to.
    pub(crate) fn try_send_live(&self, delta: LiveDelta) -> bool {
        if !self.connected.load(Ordering::Acquire)
            || self.negotiated.load(Ordering::Acquire) < WORKER_LIVE_PROTOCOL_MIN
            || self.revoked_token.is_cancelled()
            || self.shutdown_token.is_cancelled()
        {
            return false;
        }
        queue_live(&self.live_out, delta)
    }

    /// Sends `delta` in frames of at most [`LIVE_DELTA_MAX_TEXT`], cutting at char boundaries;
    /// the first frame that is dropped drops the rest (a consumer discards a gapped tail).
    fn send_live_split(&self, mut delta: LiveDelta) {
        while delta.text.len() > LIVE_DELTA_MAX_TEXT {
            let mut cut = LIVE_DELTA_MAX_TEXT;
            while !delta.text.is_char_boundary(cut) {
                cut -= 1;
            }
            let rest = delta.text.split_off(cut);
            let next_offset = u32::try_from(cut)
                .ok()
                .and_then(|cut| delta.offset.checked_add(cut));
            let head = LiveDelta {
                text: std::mem::take(&mut delta.text),
                ..delta.clone()
            };
            if !self.try_send_live(head) {
                return;
            }
            let Some(offset) = next_offset else { return };
            delta.offset = offset;
            delta.text = rest;
        }
        if !delta.text.is_empty() {
            self.try_send_live(delta);
        }
    }

    pub(crate) fn server_id(&self) -> &str {
        &self.hello.server_id
    }

    pub(crate) fn wake_notify(&self) -> Arc<Notify> {
        self.wake_notify.clone()
    }

    pub(crate) fn revoked_token(&self) -> CancellationToken {
        self.revoked_token.clone()
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    pub(crate) fn reconnect_count(&self) -> u64 {
        self.reconnects.load(Ordering::Acquire)
    }

    pub(crate) fn buffered_event_count(&self) -> usize {
        self.buffered_events.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        self.shutdown_token.cancel();
        self.connected.store(false, Ordering::Release);
        *self
            .outbound_tx
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.fail_pending("remote worker store closed");
        if let Some(handle) = self
            .supervisor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    fn fail_pending(&self, reason: &str) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(StoreError::Unreachable(reason.to_owned())));
        }
    }

    async fn raw_rpc(&self, op: WorkerRpc) -> Result<Value, StoreError> {
        if self.revoked_token.is_cancelled() {
            return Err(StoreError::Unreachable(
                "worker credential was revoked".to_owned(),
            ));
        }
        if self.shutdown_token.is_cancelled() {
            return Err(StoreError::Unreachable(
                "remote worker store closed".to_owned(),
            ));
        }
        let sender = self
            .outbound_tx
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| StoreError::Unreachable("websocket disconnected".to_owned()))?;

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = ClientFrame::Request {
            id,
            op: Box::new(op),
        };
        // A frame over the cap would close the connection at the server's reader: refuse it here,
        // as a `Constraint` (an event buffer drops such a batch rather than send it again).
        let len = json_len(&frame);
        if len > WS_MAX_MESSAGE_BYTES {
            return Err(StoreError::Constraint(format!(
                "worker RPC frame is {len} bytes, over the {WS_MAX_MESSAGE_BYTES}-byte WebSocket cap"
            )));
        }
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);
        let mut guard = PendingGuard {
            pending: &self.pending,
            id,
            armed: true,
        };

        if sender.send(frame).await.is_err() {
            return Err(StoreError::Unreachable("websocket disconnected".to_owned()));
        }

        match tokio::time::timeout(self.config.request_timeout, rx).await {
            Ok(Ok(res)) => {
                guard.armed = false;
                res
            }
            Ok(Err(_)) => Err(StoreError::Unreachable("websocket disconnected".to_owned())),
            Err(_) => Err(StoreError::Unreachable(format!(
                "worker RPC {id} timed out after {:?}",
                self.config.request_timeout
            ))),
        }
    }

    pub(crate) async fn call<T: DeserializeOwned>(&self, op: WorkerRpc) -> Result<T, StoreError> {
        let val = self.raw_rpc(op).await?;
        serde_json::from_value(val)
            .map_err(|err| StoreError::Backend(format!("rpc decode failed: {err}")))
    }

    pub(crate) async fn call_unit(&self, op: WorkerRpc) -> Result<(), StoreError> {
        let _: Value = self.raw_rpc(op).await?;
        Ok(())
    }

    async fn drain_buf_locked(
        &self,
        buf: &mut EventBuffer,
        check_fenced_for: Option<&[SessionEvent]>,
    ) -> Result<(), StoreError> {
        while let Some(front) = buf.batches.front() {
            if self.revoked_token.is_cancelled() {
                buf.clear_all();
                self.buffered_events.store(0, Ordering::Release);
                return Err(StoreError::Unreachable(
                    "worker credential was revoked".to_owned(),
                ));
            }
            if self.shutdown_token.is_cancelled() {
                return Err(StoreError::Unreachable(
                    "remote worker store closed".to_owned(),
                ));
            }
            if let Some(step) = buf.first_fenced_step(&front.events) {
                let _ = buf.pop_front();
                self.buffered_events
                    .store(buf.total_events, Ordering::Release);
                tracing::debug!(%step, "dropping buffered events for fenced step");
                continue;
            }
            if !self.is_connected() {
                self.buffered_events
                    .store(buf.total_events, Ordering::Release);
                return Err(StoreError::Unreachable("websocket disconnected".to_owned()));
            }
            let fence = front.fence;
            let events_clone = front.events.clone();
            match self
                .raw_rpc(WorkerRpc::AppendEvents {
                    fence,
                    events: events_clone,
                })
                .await
            {
                Ok(_) => {
                    let _ = buf.pop_front();
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                }
                Err(StoreError::Fenced { step }) => {
                    buf.mark_fenced_and_drop_step(step);
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    if let Some(target) = check_fenced_for
                        && target.iter().any(|e| e.run_step_id == step)
                    {
                        return Err(StoreError::Fenced { step });
                    }
                }
                Err(err @ StoreError::Unreachable(_)) => {
                    if self.revoked_token.is_cancelled() {
                        buf.clear_all();
                        self.buffered_events.store(0, Ordering::Release);
                    } else {
                        self.buffered_events
                            .store(buf.total_events, Ordering::Release);
                    }
                    return Err(err);
                }
                Err(err @ (StoreError::NotFound { .. } | StoreError::Constraint(_))) => {
                    let _ = buf.pop_front();
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    tracing::warn!(%err, "dropping unrecoverable buffered event batch");
                }
                Err(other) => {
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    return Err(other);
                }
            }
        }
        self.buffered_events
            .store(buf.total_events, Ordering::Release);
        Ok(())
    }

    /// Drains any buffered event batches FIFO before issuing `finish_step` / `set_step_usage` or
    /// subsequent event appends.
    pub(crate) async fn drain_buffered_events(&self) -> Result<(), StoreError> {
        let mut buf = self.buffer.lock().await;
        self.drain_buf_locked(&mut buf, None).await
    }

    /// Appends `events` in order, in batches that each fit one WebSocket frame (see
    /// [`split_events`]): a batch over the frame cap would be refused by the server's reader, which
    /// closes the connection, and a buffered one would be sent again after every reconnect.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for one event that alone does not fit a frame (nothing is sent or
    /// buffered), then whatever the first failing batch answers.
    pub(crate) async fn append_events_buffered(
        &self,
        fence: StepFence,
        events: Vec<SessionEvent>,
    ) -> Result<usize, StoreError> {
        if events.is_empty() {
            return Ok(0);
        }
        let batches = split_events(events)?;
        let mut buf = self.buffer.lock().await;
        let mut appended = 0;
        for batch in batches {
            appended += self.append_batch_locked(&mut buf, fence, batch).await?;
        }
        Ok(appended)
    }

    /// One frame-sized batch of [`Self::append_events_buffered`], with `buf` locked.
    async fn append_batch_locked(
        &self,
        buf: &mut EventBuffer,
        fence: StepFence,
        events: Vec<SessionEvent>,
    ) -> Result<usize, StoreError> {
        if self.revoked_token.is_cancelled() {
            buf.clear_all();
            self.buffered_events.store(0, Ordering::Release);
            return Err(StoreError::Unreachable(
                "worker credential was revoked".to_owned(),
            ));
        }
        if self.shutdown_token.is_cancelled() {
            return Err(StoreError::Unreachable(
                "remote worker store closed".to_owned(),
            ));
        }
        if let Some(step) = buf.first_fenced_step(&events) {
            return Err(StoreError::Fenced { step });
        }

        if self.is_connected() {
            // Drain earlier buffered batches FIFO first so `seq` order stays intact.
            match self.drain_buf_locked(buf, Some(&events)).await {
                Ok(()) => {}
                Err(err @ StoreError::Unreachable(_)) => {
                    if self.revoked_token.is_cancelled() {
                        buf.clear_all();
                        self.buffered_events.store(0, Ordering::Release);
                        return Err(err);
                    }
                    if self.shutdown_token.is_cancelled() {
                        return Err(err);
                    }
                    let count = events.len();
                    buf.push(fence, events)?;
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    return Ok(count);
                }
                Err(other) => return Err(other),
            }

            let count = events.len();
            match self
                .raw_rpc(WorkerRpc::AppendEvents {
                    fence,
                    events: events.clone(),
                })
                .await
            {
                Ok(val) => {
                    return serde_json::from_value(val).map_err(|err| {
                        StoreError::Backend(format!("rpc decode append_events: {err}"))
                    });
                }
                Err(StoreError::Fenced { step }) => {
                    buf.mark_fenced_and_drop_step(step);
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    return Err(StoreError::Fenced { step });
                }
                Err(err @ StoreError::Unreachable(_)) => {
                    if self.revoked_token.is_cancelled() {
                        buf.clear_all();
                        self.buffered_events.store(0, Ordering::Release);
                        return Err(err);
                    }
                    if self.shutdown_token.is_cancelled() {
                        return Err(err);
                    }
                    buf.push(fence, events)?;
                    self.buffered_events
                        .store(buf.total_events, Ordering::Release);
                    return Ok(count);
                }
                Err(other) => return Err(other),
            }
        }

        let count = events.len();
        buf.push(fence, events)?;
        self.buffered_events
            .store(buf.total_events, Ordering::Release);
        Ok(count)
    }

    async fn handle_server_frame(&self, frame: ServerFrame) -> Option<String> {
        match frame {
            ServerFrame::Hello(_) | ServerFrame::Pong { .. } => None,
            ServerFrame::Response { id, result } => {
                let decoded = match result {
                    RpcResult::Ok(val) => Ok(val),
                    RpcResult::Err(wire) => Err(wire.into_store_error()),
                };
                if let Some(tx) = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id)
                {
                    let _ = tx.send(decoded);
                }
                None
            }
            ServerFrame::Push(ServerPush::Wake { kind: _ }) => {
                self.wake_notify.notify_one();
                None
            }
            ServerFrame::Push(ServerPush::Revoked { reason }) => Some(reason),
        }
    }

    async fn mark_revoked(&self, reason: &str) {
        tracing::warn!(box_id = %self.hello.box_id, %reason, "worker credential revoked; stopping reconnects");
        self.connected.store(false, Ordering::Release);
        *self
            .outbound_tx
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.revoked_token.cancel();
        self.fail_pending("worker credential was revoked");
        let mut buf = self.buffer.lock().await;
        buf.clear_all();
        self.buffered_events.store(0, Ordering::Release);
    }
}

type WsConn = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The front of the live pump: [`LiveSink::offer`] is a `try_send`, a full channel drops (D5).
#[derive(Debug)]
pub(crate) struct LivePump {
    tx: mpsc::Sender<LiveDelta>,
}

impl LiveSink for LivePump {
    fn offer(&self, delta: LiveDelta) {
        let _ = self.tx.try_send(delta);
    }
}

/// Queues one live frame on `tx` without waiting; a full queue drops it.
fn queue_live(tx: &mpsc::Sender<LiveDelta>, delta: LiveDelta) -> bool {
    tx.try_send(delta).is_ok()
}

/// The deltas the pump holds between two sends: at most one per step.
#[derive(Debug, Default)]
struct LivePending {
    steps: HashMap<StepId, LiveDelta>,
}

impl LivePending {
    /// Folds `delta` into the step's pending one. Same `base_seq`, same row and an offset inside
    /// or at the end of the pending text: truncate to it and append (a contiguous offset just
    /// appends). A higher `base_seq`, a reset or any other offset replaces; a lower `base_seq`
    /// is stale and ignored.
    fn merge(&mut self, delta: LiveDelta) {
        let Some(cur) = self.steps.get_mut(&delta.step_id) else {
            if self.steps.len() < LIVE_PUMP_MAX_STEPS {
                self.steps.insert(delta.step_id, delta);
            }
            return;
        };
        if delta.base_seq < cur.base_seq {
            return;
        }
        let keep = (delta.offset as usize).checked_sub(cur.offset as usize);
        let same_row = delta.base_seq == cur.base_seq
            && delta.run_id == cur.run_id
            && delta.thought == cur.thought
            && delta.offset != 0;
        match keep {
            Some(keep)
                if same_row
                    && keep <= cur.text.len()
                    && cur.text.is_char_boundary(keep)
                    && keep + delta.text.len() <= LIVE_PUMP_MAX_PENDING_TEXT =>
            {
                cur.text.truncate(keep);
                cur.text.push_str(&delta.text);
            }
            _ => *cur = delta,
        }
    }

    fn take(&mut self) -> Vec<LiveDelta> {
        self.steps.drain().map(|(_, delta)| delta).collect()
    }
}

/// Merges what the sink is offered and sends each step's pending delta once per
/// [`LIVE_PUMP_INTERVAL`] (D5); ends with the client.
async fn run_live_pump(
    inner: Weak<RemoteClientInner>,
    mut rx: mpsc::Receiver<LiveDelta>,
    shutdown: CancellationToken,
) {
    let mut pending = LivePending::default();
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        let due = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = shutdown.cancelled() => return,
            got = rx.recv() => {
                let Some(delta) = got else { return };
                pending.merge(delta);
                deadline.get_or_insert_with(|| tokio::time::Instant::now() + LIVE_PUMP_INTERVAL);
            }
            () = due => {
                deadline = None;
                let Some(inner) = inner.upgrade() else { return };
                for delta in pending.take() {
                    inner.send_live_split(delta);
                }
            }
        }
    }
}

async fn run_supervisor(
    inner: Arc<RemoteClientInner>,
    initial_ws: WsConn,
    initial_rx: mpsc::Receiver<ClientFrame>,
    mut live_rx: mpsc::Receiver<LiveDelta>,
    first_version: u16,
) {
    let mut current = Some((initial_ws, initial_rx, first_version));
    let mut backoff = inner.config.reconnect_base.max(Duration::from_millis(10));

    loop {
        if let Some((ws, rx, version)) = current.take() {
            let outcome = drive_connection(&inner, ws, rx, &mut live_rx, version).await;
            inner.connected.store(false, Ordering::Release);
            *inner
                .outbound_tx
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            inner.fail_pending("websocket connection closed");
            match outcome {
                DriveExit::Shutdown => return,
                DriveExit::Revoked(reason) => {
                    inner.mark_revoked(&reason).await;
                    return;
                }
                DriveExit::Disconnected => {
                    backoff = inner.config.reconnect_base.max(Duration::from_millis(10));
                }
            }
        }

        tokio::select! {
            () = inner.shutdown_token.cancelled() => return,
            () = inner.revoked_token.cancelled() => return,
            () = tokio::time::sleep(backoff) => {}
        }

        match establish_connection(&inner.ws_uri, &inner.config, inner.connector.clone()).await {
            Ok((ws, hello)) => {
                let (tx, rx) = mpsc::channel(OUTBOUND_QUEUE_CAP);
                inner
                    .negotiated
                    .store(hello.protocol_version, Ordering::Release);
                *inner
                    .outbound_tx
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
                inner.reconnects.fetch_add(1, Ordering::AcqRel);
                inner.connected.store(true, Ordering::Release);

                // Drain buffered events FIFO right after reconnect while driving the connection
                // concurrently so RPC responses return, then notify runtime waiters.
                let inner_drain = inner.clone();
                tokio::spawn(async move {
                    let _ = inner_drain.drain_buffered_events().await;
                    inner_drain.wake_notify.notify_one();
                });

                let outcome =
                    drive_connection(&inner, ws, rx, &mut live_rx, hello.protocol_version).await;
                inner.connected.store(false, Ordering::Release);
                *inner
                    .outbound_tx
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                inner.fail_pending("websocket connection closed");
                match outcome {
                    DriveExit::Shutdown => return,
                    DriveExit::Revoked(reason) => {
                        inner.mark_revoked(&reason).await;
                        return;
                    }
                    DriveExit::Disconnected => {
                        backoff = inner.config.reconnect_base.max(Duration::from_millis(10));
                    }
                }
            }
            Err(RemoteConnectError::Unauthorized(reason)) => {
                inner.mark_revoked(&reason).await;
                return;
            }
            Err(err) => {
                tracing::debug!(%err, ?backoff, "worker WS reconnect attempt failed");
                backoff = backoff.saturating_mul(2).min(inner.config.reconnect_max);
            }
        }
    }
}

enum DriveExit {
    Disconnected,
    Revoked(String),
    Shutdown,
}

/// Drives one connection. `version` is what this connection negotiated: a live frame is written
/// only when it is at least [`WORKER_LIVE_PROTOCOL_MIN`], and only while the RPC queue is empty.
async fn drive_connection(
    inner: &RemoteClientInner,
    ws: WsConn,
    mut outbound_rx: mpsc::Receiver<ClientFrame>,
    live_rx: &mut mpsc::Receiver<LiveDelta>,
    version: u16,
) -> DriveExit {
    // What an earlier connection left queued is stale: a consumer discards a gapped tail anyway.
    while live_rx.try_recv().is_ok() {}
    let live_ok = version >= WORKER_LIVE_PROTOCOL_MIN;
    let (mut sink, mut stream) = ws.split();
    let pong_timeout = inner.config.request_timeout.max(Duration::from_secs(1));
    let mut ping_interval = tokio::time::interval(KEEPALIVE_INTERVAL.min(pong_timeout));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_interval.tick().await;
    let mut last_rx = tokio::time::Instant::now();
    let mut awaiting_pong_since: Option<tokio::time::Instant> = None;
    let mut next_ping_seq = 1_u64;

    loop {
        tokio::select! {
            () = inner.shutdown_token.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                return DriveExit::Shutdown;
            }
            () = inner.revoked_token.cancelled() => {
                return DriveExit::Revoked("revoked".to_owned());
            }
            _ = ping_interval.tick() => {
                if let Some(sent_at) = awaiting_pong_since {
                    if sent_at.elapsed() >= pong_timeout {
                        tracing::debug!("WS keepalive pong timed out; reconnecting");
                        return DriveExit::Disconnected;
                    }
                } else if last_rx.elapsed() >= KEEPALIVE_INTERVAL {
                    let seq = next_ping_seq;
                    next_ping_seq = next_ping_seq.wrapping_add(1);
                    if let Ok(txt) = serde_json::to_string(&ClientFrame::Ping { seq }) {
                        if sink.send(Message::Text(txt.into())).await.is_err() {
                            return DriveExit::Disconnected;
                        }
                        awaiting_pong_since = Some(tokio::time::Instant::now());
                    }
                }
            }
            maybe_out = outbound_rx.recv() => {
                let Some(frame) = maybe_out else {
                    return DriveExit::Disconnected;
                };
                match serde_json::to_string(&frame) {
                    Ok(txt) => {
                        if sink.send(Message::Text(txt.into())).await.is_err() {
                            return DriveExit::Disconnected;
                        }
                    }
                    Err(err) => {
                        tracing::error!(%err, "failed to serialize WS client frame");
                    }
                }
            }
            // After the RPC queue: a live frame is never written while an RPC waits.
            Some(delta) = live_rx.recv(), if outbound_rx.is_empty() => {
                if !live_ok {
                    continue;
                }
                match serde_json::to_string(&ClientFrame::Live(delta)) {
                    Ok(txt) => {
                        if sink.send(Message::Text(txt.into())).await.is_err() {
                            return DriveExit::Disconnected;
                        }
                    }
                    Err(err) => {
                        tracing::error!(%err, "failed to serialize WS live frame");
                    }
                }
            }
            maybe_in = stream.next() => {
                if matches!(maybe_in, Some(Ok(_))) {
                    last_rx = tokio::time::Instant::now();
                    awaiting_pong_since = None;
                }
                match maybe_in {
                    Some(Ok(Message::Text(txt))) => {
                        match serde_json::from_str::<ServerFrame>(txt.as_str()) {
                            Ok(frame) => {
                                if let Some(reason) = inner.handle_server_frame(frame).await {
                                    return DriveExit::Revoked(reason);
                                }
                            }
                            Err(err) => {
                                tracing::debug!(%err, "ignoring malformed server WS frame");
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        if sink.send(Message::Pong(p)).await.is_err() {
                            return DriveExit::Disconnected;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(Some(cf)))) if u16::from(cf.code) == WS_CLOSE_REVOKED => {
                        return DriveExit::Revoked(cf.reason.to_string());
                    }
                    Some(Ok(Message::Close(_))) | None => return DriveExit::Disconnected,
                    Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Frame(_))) => {}
                    Some(Err(err)) => {
                        tracing::debug!(%err, "WS stream error");
                        return DriveExit::Disconnected;
                    }
                }
            }
        }
    }
}

async fn establish_connection(
    ws_uri: &str,
    config: &RemoteWorkerConfig,
    connector: Connector,
) -> Result<(WsConn, HelloPayload), RemoteConnectError> {
    let mut req: Request<()> = ws_uri
        .into_client_request()
        .map_err(|err| RemoteConnectError::Transport(err.to_string()))?;
    // The header text is wiped when it drops; the `HeaderValue` copy is marked sensitive.
    let bearer = Zeroizing::new(format!("Bearer {}", config.worker_key.as_str()));
    let mut auth = http::HeaderValue::from_str(bearer.as_str())
        .map_err(|err| RemoteConnectError::Transport(format!("auth header: {err}")))?;
    auth.set_sensitive(true);
    req.headers_mut().insert(http::header::AUTHORIZATION, auth);
    req.headers_mut().insert(
        PROTOCOL_MIN_HEADER,
        config
            .protocol_min
            .to_string()
            .parse()
            .map_err(|err| RemoteConnectError::Transport(format!("min header: {err}")))?,
    );
    req.headers_mut().insert(
        PROTOCOL_MAX_HEADER,
        config
            .protocol_max
            .to_string()
            .parse()
            .map_err(|err| RemoteConnectError::Transport(format!("max header: {err}")))?,
    );

    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(WS_MAX_MESSAGE_BYTES))
        .max_frame_size(Some(WS_MAX_MESSAGE_BYTES));
    let connect_fut = connect_async_tls_with_config(req, Some(ws_config), false, Some(connector));
    let (mut ws, _) = tokio::time::timeout(config.request_timeout, connect_fut)
        .await
        .map_err(|_| RemoteConnectError::Transport("WebSocket connect timed out".to_owned()))?
        .map_err(map_ws_connect_err)?;

    let hello_fut = async {
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(Message::Text(txt)) => {
                    let frame: ServerFrame = serde_json::from_str(txt.as_str()).map_err(|err| {
                        RemoteConnectError::Transport(format!("malformed Hello frame: {err}"))
                    })?;
                    match frame {
                        ServerFrame::Hello(hello) => return Ok(hello),
                        other => {
                            return Err(RemoteConnectError::Transport(format!(
                                "expected Hello frame first, received {other:?}"
                            )));
                        }
                    }
                }
                Ok(Message::Ping(p)) => {
                    ws.send(Message::Pong(p))
                        .await
                        .map_err(|err| RemoteConnectError::Transport(err.to_string()))?;
                }
                Ok(Message::Close(cf)) => {
                    if let Some(frame) = cf
                        && u16::from(frame.code) == WS_CLOSE_REVOKED
                    {
                        return Err(RemoteConnectError::Unauthorized(frame.reason.to_string()));
                    }
                    return Err(RemoteConnectError::Transport(
                        "server closed before Hello".to_owned(),
                    ));
                }
                Ok(_) => {}
                Err(err) => return Err(RemoteConnectError::Transport(err.to_string())),
            }
        }
        Err(RemoteConnectError::Transport(
            "server closed before sending Hello".to_owned(),
        ))
    };

    let hello = tokio::time::timeout(config.request_timeout, hello_fut)
        .await
        .map_err(|_| RemoteConnectError::Transport("timed out waiting for Hello".to_owned()))??;
    if hello.protocol_version < config.protocol_min || hello.protocol_version > config.protocol_max
    {
        return Err(RemoteConnectError::ProtocolMismatch(format!(
            "server chose protocol {}, expected {}..={}",
            hello.protocol_version, config.protocol_min, config.protocol_max
        )));
    }
    Ok((ws, hello))
}

fn map_ws_connect_err(err: tokio_tungstenite::tungstenite::Error) -> RemoteConnectError {
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            let status = resp.status();
            let msg = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| status.to_string());
            match status.as_u16() {
                401 | 403 => RemoteConnectError::Unauthorized(msg),
                426 => RemoteConnectError::ProtocolMismatch(msg),
                _ => RemoteConnectError::Transport(format!("HTTP {}: {msg}", status.as_u16())),
            }
        }
        tokio_tungstenite::tungstenite::Error::Tls(tls) => RemoteConnectError::Tls(tls.to_string()),
        other => RemoteConnectError::Transport(other.to_string()),
    }
}

fn build_ws_uri(server_url: &Url) -> Result<String, RemoteConnectError> {
    let mut url = server_url.clone();
    let ws_scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        other => {
            return Err(RemoteConnectError::Transport(format!(
                "unsupported server scheme `{other}`"
            )));
        }
    };
    url.set_scheme(ws_scheme)
        .map_err(|()| RemoteConnectError::Transport("failed to set WebSocket scheme".to_owned()))?;
    url.set_path(WORKER_WS_PATH);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.into())
}

/// The connector for the system roots alone (no extra CA): built once, since loading the native
/// roots reads files and every live connect attempt asks for it.
static DEFAULT_CONNECTOR: OnceLock<Connector> = OnceLock::new();

pub(crate) fn build_tls_connector(ca_cert: Option<&Path>) -> Result<Connector, RemoteConnectError> {
    install_crypto_provider();
    if ca_cert.is_none()
        && let Some(cached) = DEFAULT_CONNECTOR.get()
    {
        return Ok(cached.clone());
    }
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    // A bad `SSL_CERT_FILE` leaves no roots; name why at debug (no secret is in these errors).
    for err in &native.errors {
        tracing::debug!(%err, "native root certificate error");
    }
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    if let Some(path) = ca_cert {
        let iter = CertificateDer::pem_file_iter(path)
            .map_err(|err| RemoteConnectError::CaCert(format!("{}: {err}", path.display())))?;
        let mut added = 0_usize;
        for item in iter {
            let der = item
                .map_err(|err| RemoteConnectError::CaCert(format!("{}: {err}", path.display())))?;
            roots
                .add(der)
                .map_err(|err| RemoteConnectError::CaCert(format!("{}: {err}", path.display())))?;
            added += 1;
        }
        if added == 0 {
            return Err(RemoteConnectError::CaCert(format!(
                "{}: no PEM certificates found",
                path.display()
            )));
        }
    }
    let mut cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = Connector::Rustls(Arc::new(cfg));
    if ca_cert.is_none() {
        let _ = DEFAULT_CONNECTOR.set(connector.clone());
    }
    Ok(connector)
}

#[cfg(test)]
mod tests {
    use htui_core::model::RunId;

    use super::*;

    fn delta(step: StepId, base_seq: i32, offset: u32, text: &str) -> LiveDelta {
        LiveDelta {
            run_id: RunId::new(),
            step_id: step,
            base_seq,
            message_id: None,
            thought: false,
            offset,
            text: text.to_owned(),
        }
    }

    fn only(pending: &mut LivePending) -> LiveDelta {
        let mut all = pending.take();
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    #[test]
    fn contiguous_offsets_of_one_row_concatenate() {
        let step = StepId::new();
        let mut pending = LivePending::default();
        let first = delta(step, 4, 10, "ab");
        let mut second = delta(step, 4, 12, "cd");
        second.run_id = first.run_id;
        pending.merge(first);
        pending.merge(second);
        let got = only(&mut pending);
        assert_eq!((got.offset, got.text.as_str()), (10, "abcd"));
        assert!(pending.take().is_empty(), "take empties the pending set");
    }

    #[test]
    fn a_reset_a_higher_base_seq_or_a_gap_replaces_and_a_lower_one_is_ignored() {
        let step = StepId::new();
        let run = RunId::new();
        let at = |base_seq, offset, text: &str| LiveDelta {
            run_id: run,
            ..delta(step, base_seq, offset, text)
        };
        let mut pending = LivePending::default();
        pending.merge(at(4, 0, "abc"));
        pending.merge(at(4, 0, "xy"));
        assert_eq!(only(&mut pending).text, "xy", "a reset replaces");
        pending.merge(at(4, 0, "abc"));
        pending.merge(at(5, 0, "next"));
        let got = only(&mut pending);
        assert_eq!((got.base_seq, got.text.as_str()), (5, "next"));
        pending.merge(at(5, 0, "abc"));
        pending.merge(at(4, 3, "stale"));
        assert_eq!(only(&mut pending).text, "abc", "a lower base_seq is stale");
        pending.merge(at(5, 0, "abc"));
        pending.merge(at(5, 9, "gap"));
        let got = only(&mut pending);
        assert_eq!((got.offset, got.text.as_str()), (9, "gap"));
    }

    #[test]
    fn an_offset_inside_the_pending_text_truncates_then_appends() {
        let step = StepId::new();
        let run = RunId::new();
        let at = |offset, text: &str| LiveDelta {
            run_id: run,
            ..delta(step, 1, offset, text)
        };
        let mut pending = LivePending::default();
        pending.merge(at(2, "abcdef"));
        pending.merge(at(5, "XY"));
        let got = only(&mut pending);
        assert_eq!((got.offset, got.text.as_str()), (2, "abcXY"));
    }

    #[test]
    fn steps_merge_apart_and_the_step_count_is_capped() {
        let mut pending = LivePending::default();
        for _ in 0..LIVE_PUMP_MAX_STEPS + 10 {
            pending.merge(delta(StepId::new(), 1, 0, "x"));
        }
        assert_eq!(pending.take().len(), LIVE_PUMP_MAX_STEPS);
    }

    #[test]
    fn a_full_outbound_queue_drops_the_frame_and_keeps_what_is_queued() {
        let (tx, mut rx) = mpsc::channel::<LiveDelta>(1);
        let step = StepId::new();
        assert!(queue_live(&tx, delta(step, 1, 0, "first")));
        assert!(!queue_live(&tx, delta(step, 1, 5, "second")));
        match rx.try_recv() {
            Ok(got) => assert_eq!(got.text, "first"),
            other => panic!("expected the first frame, got {other:?}"),
        }
        assert!(rx.try_recv().is_err(), "the dropped frame is gone");
        assert!(queue_live(&tx, delta(step, 1, 5, "third")), "room again");
    }
}
