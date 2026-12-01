//! The live relay hub, the subscriber endpoint `GET /v1/live` and what a worker session publishes
//! into it (MOD-47 M4 D1, D6).
//!
//! One global [`tokio::sync::broadcast`] channel carries [`LiveEvent`]s. Publishing never awaits a
//! subscriber: a slow one lags ([`broadcast::error::RecvError::Lagged`]) and is told, so a worker is
//! never back-pressured by a viewer. Nothing here is durable.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::{AuthenticatedWorker, BoxId, LIVE_DELTA_MAX_TEXT, LiveDelta, RunId, StepId};
use htui_core::model::{PermissionId, invalid_sha256_hash};
use htui_core::store::{ServerStore, StoreError, WorkerHost, WorkerStore};
use tokio::sync::{Semaphore, broadcast};
use tokio::task::JoinSet;

use crate::app::{ServerState, bearer_token, err_response};
use crate::crypto::sha256_hex;
use crate::live_protocol::{
    LIVE_HUB_CAPACITY, LIVE_MAX_SUBSCRIBERS, LIVE_PROTOCOL_MAX, LIVE_PROTOCOL_MIN, LiveEvent,
    LivePermission, LiveServerFrame, LiveSubscriberFrame,
};
use crate::ws_protocol::negotiate_ws_headers;
use crate::ws_server::WS_MAX_MESSAGE_BYTES;

/// How long a write to one subscriber may take before the subscriber is closed.
const SUBSCRIBER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Most steps one worker session remembers the ownership check of.
const STEP_CACHE_CAP: usize = 256;

/// Most ownership checks of one worker session in flight at once; a delta beyond it is dropped.
const MAX_PENDING_CHECKS: usize = 8;

/// The server's one broadcast hub (D6).
#[derive(Clone)]
pub struct LiveHub {
    tx: broadcast::Sender<Arc<LiveEvent>>,
    subscribers: Arc<AtomicUsize>,
}

impl std::fmt::Debug for LiveHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveHub")
            .field("subscribers", &self.subscriber_count())
            .finish_non_exhaustive()
    }
}

impl Default for LiveHub {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveHub {
    /// A hub with [`LIVE_HUB_CAPACITY`] slots and no subscriber.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(LIVE_HUB_CAPACITY);
        Self {
            tx,
            subscribers: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Publishes `event` to every subscriber and answers how many hold a receiver; no receiver
    /// is 0. Never awaits.
    pub fn publish(&self, event: LiveEvent) -> usize {
        self.tx.send(Arc::new(event)).unwrap_or(0)
    }

    /// A receiver of every event published from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<LiveEvent>> {
        self.tx.subscribe()
    }

    /// Subscriber sessions currently open (slots taken, whether or not yet subscribed).
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.load(Ordering::Acquire)
    }

    /// Takes one of the [`LIVE_MAX_SUBSCRIBERS`] slots; `None` when all are taken. The slot is
    /// released when the guard drops.
    fn reserve(&self) -> Option<SubscriberSlot> {
        let before = self.subscribers.fetch_add(1, Ordering::AcqRel);
        if before >= LIVE_MAX_SUBSCRIBERS {
            self.subscribers.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(SubscriberSlot {
            subscribers: self.subscribers.clone(),
        })
    }
}

struct SubscriberSlot {
    subscribers: Arc<AtomicUsize>,
}

impl Drop for SubscriberSlot {
    fn drop(&mut self) {
        self.subscribers.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Axum handler for `GET /v1/live`: a ticket holder subscribes to the hub.
pub(crate) async fn live_upgrade<S>(
    ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState<S>>>,
    headers: HeaderMap,
) -> Response
where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    let protocol_version =
        match negotiate_ws_headers(&headers, LIVE_PROTOCOL_MIN, LIVE_PROTOCOL_MAX) {
            Ok(v) => v,
            Err(msg) => {
                return err_response(StatusCode::UPGRADE_REQUIRED, "protocol_mismatch", msg);
            }
        };
    // The ticket is read from the header only and never logged: no refusal below names it.
    let Some(token) = bearer_token(&headers) else {
        return err_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or malformed Authorization Bearer token",
        );
    };
    let redeemed = match state.store.redeem_live_ticket(&sha256_hex(token)).await {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => {
            return err_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "live relay ticket is invalid, used or expired",
            );
        }
        Err(StoreError::Constraint(msg)) => {
            if msg == invalid_sha256_hash() {
                return err_response(StatusCode::BAD_REQUEST, "bad_request", msg);
            }
            tracing::warn!(%msg, "unexpected constraint error in /v1/live");
            return err_response(StatusCode::BAD_REQUEST, "bad_request", "invalid request");
        }
        Err(err) => {
            tracing::error!(%err, "store error during /v1/live upgrade");
            return err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "internal server error",
            );
        }
    };
    let Some(slot) = state.live.reserve() else {
        tracing::debug!(box_id = %redeemed.box_id, "live relay is at its subscriber cap");
        return err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "too_many_subscribers",
            "too many live relay subscribers",
        );
    };
    // Subscribed before the upgrade completes, so nothing published after the Hello is missed.
    let rx = state.live.subscribe();
    ws.max_message_size(WS_MAX_MESSAGE_BYTES)
        .max_frame_size(WS_MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| {
            handle_live_session(socket, state, redeemed.box_id, protocol_version, rx, slot)
        })
}

/// Writes one frame, closing the subscriber (`Err`) when it cannot be written within the timeout.
async fn send_live<K>(sink: &mut K, frame: &LiveServerFrame) -> Result<(), ()>
where
    K: futures_util::Sink<Message> + Unpin,
{
    let json = serde_json::to_string(frame).map_err(|_| ())?;
    match tokio::time::timeout(
        SUBSCRIBER_WRITE_TIMEOUT,
        sink.send(Message::Text(json.into())),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

async fn handle_live_session<S>(
    socket: WebSocket,
    state: Arc<ServerState<S>>,
    box_id: BoxId,
    protocol_version: u16,
    mut rx: broadcast::Receiver<Arc<LiveEvent>>,
    _slot: SubscriberSlot,
) where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    let (mut sink, mut stream) = socket.split();
    let server_id = state
        .store
        .writer()
        .map(|w| w.server_id().to_owned())
        .unwrap_or_default();
    let hello = LiveServerFrame::Hello {
        protocol_version,
        server_id,
    };
    let sent = tokio::select! {
        () = state.shutdown.cancelled() => return,
        sent = send_live(&mut sink, &hello) => sent,
    };
    if sent.is_err() {
        return;
    }
    tracing::debug!(%box_id, "live relay subscriber connected");
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                let _ = sink.close().await;
                break;
            }
            event = rx.recv() => {
                let frame = match event {
                    Ok(event) => LiveServerFrame::Event((*event).clone()),
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        LiveServerFrame::Lagged { missed }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if send_live(&mut sink, &frame).await.is_err() {
                    tracing::debug!(%box_id, "live relay subscriber closed: unwritable");
                    break;
                }
            }
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(LiveSubscriberFrame::Ping { seq }) =
                            serde_json::from_str::<LiveSubscriberFrame>(text.as_str())
                            && send_live(&mut sink, &LiveServerFrame::Pong { seq }).await.is_err()
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_) | Message::Binary(_))) => {}
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                }
            }
        }
    }
    tracing::debug!(%box_id, "live relay subscriber disconnected");
}

/// What one worker session knows about the steps it may publish for (D6): once per step, the
/// server checks the step belongs to a run this session's box is executing.
pub(crate) struct LiveGate {
    /// `Some(run)`: the step belongs to that run and this box executes it; `None`: it does not.
    verdicts: Mutex<HashMap<StepId, Option<RunId>>>,
    pending: Arc<Semaphore>,
}

impl LiveGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            verdicts: Mutex::new(HashMap::new()),
            pending: Arc::new(Semaphore::new(MAX_PENDING_CHECKS)),
        })
    }

    fn verdict(&self, step: StepId) -> Option<Option<RunId>> {
        self.verdicts
            .lock()
            .ok()
            .and_then(|verdicts| verdicts.get(&step).copied())
    }

    fn remember(&self, step: StepId, verdict: Option<RunId>) {
        if let Ok(mut verdicts) = self.verdicts.lock() {
            if verdicts.len() >= STEP_CACHE_CAP {
                verdicts.clear();
            }
            verdicts.insert(step, verdict);
        }
    }

    /// Handles one `ClientFrame::Live` of a session negotiated at `protocol_version`: publishes
    /// `delta` when the session's box owns its run, drops it otherwise. A cache miss is checked in
    /// `workers`, off the read loop, and consumes no RPC permit.
    pub(crate) fn relay<S>(
        self: &Arc<Self>,
        state: &Arc<ServerState<S>>,
        authed: &AuthenticatedWorker,
        protocol_version: u16,
        delta: LiveDelta,
        workers: &mut JoinSet<()>,
    ) where
        S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
    {
        // A v1 session negotiated no Live frames (D4); nobody listening costs no work.
        if protocol_version < 2 || state.live.subscriber_count() == 0 {
            return;
        }
        if delta.text.len() > LIVE_DELTA_MAX_TEXT {
            tracing::debug!(box_id = %authed.box_id, "dropping a live delta: text over the cap");
            return;
        }
        match self.verdict(delta.step_id) {
            Some(Some(run)) if run == delta.run_id => {
                state.live.publish(LiveEvent::Delta(delta));
            }
            Some(_) => {
                tracing::debug!(box_id = %authed.box_id, "dropping a live delta: not this box's run");
            }
            None => {
                let Ok(permit) = self.pending.clone().try_acquire_owned() else {
                    return;
                };
                let gate = self.clone();
                let state = state.clone();
                let box_id = authed.box_id;
                workers.spawn(async move {
                    let _permit = permit;
                    let step = delta.step_id;
                    let checked = match step_owner(&state.store, box_id, step).await {
                        Ok(checked) => checked,
                        Err(err) => {
                            tracing::debug!(%box_id, %err, "live delta ownership check failed");
                            return;
                        }
                    };
                    // An unknown step may exist a moment later: it is not remembered.
                    let Some((run, owned)) = checked else {
                        tracing::debug!(%box_id, "dropping a live delta: unknown step");
                        return;
                    };
                    gate.remember(step, owned.then_some(run));
                    if owned && run == delta.run_id {
                        state.live.publish(LiveEvent::Delta(delta));
                    } else {
                        tracing::debug!(%box_id, "dropping a live delta: not this box's run");
                    }
                });
            }
        }
    }
}

/// The run `step` belongs to and whether `box_id` is executing it (the `bundle_access` rule);
/// `None` for a step that does not exist.
async fn step_owner<S>(
    store: &S,
    box_id: BoxId,
    step: StepId,
) -> Result<Option<(RunId, bool)>, StoreError>
where
    S: ServerStore + WorkerHost,
{
    let Some(run_id) = store.step_run(step).await? else {
        return Ok(None);
    };
    let run = store.run(run_id).await?;
    let owned = run.is_some_and(|run| run.executing_box_id == Some(box_id));
    Ok(Some((run_id, owned)))
}

/// Publishes the wake for a permission the server just served (D1). A failed read of the run
/// still publishes, with no item.
pub(crate) async fn publish_permission<S>(
    state: &ServerState<S>,
    run_id: RunId,
    step_id: StepId,
    permission_id: PermissionId,
) where
    S: ServerStore + WorkerHost,
{
    if state.live.subscriber_count() == 0 {
        return;
    }
    let item_id = match state.store.run(run_id).await {
        Ok(run) => run.and_then(|run| run.item_id),
        Err(err) => {
            tracing::debug!(%err, "live permission notice: the run could not be read");
            None
        }
    };
    state.live.publish(LiveEvent::Permission(LivePermission {
        run_id,
        step_id,
        item_id,
        permission_id,
    }));
}
