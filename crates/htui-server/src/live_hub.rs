//! The live relay hub, the subscriber endpoint `GET /v1/live` and what a worker session publishes
//! into it (MOD-47 M4 D1, D6).
//!
//! One global [`tokio::sync::broadcast`] channel carries [`LiveEvent`]s. Publishing never awaits a
//! subscriber: a slow one lags ([`broadcast::error::RecvError::Lagged`]) and is told, so a worker is
//! never back-pressured by a viewer. Nothing here is durable.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::{
    AuthenticatedWorker, BoxId, LIVE_DELTA_MAX_TEXT, LiveDelta, RunId, StepId,
    WORKER_LIVE_PROTOCOL_MIN,
};
use htui_core::model::{PermissionId, invalid_sha256_hash};
use htui_core::store::{ServerStore, StoreError, WorkerHost, WorkerStore};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};
use tokio::task::JoinSet;

use crate::app::{ServerState, bearer_token, err_response};
use crate::crypto::sha256_hex;
use crate::live_protocol::{
    LIVE_HUB_CAPACITY, LIVE_IDLE_LIMIT, LIVE_MAX_SUBSCRIBERS, LIVE_PROTOCOL_MAX, LIVE_PROTOCOL_MIN,
    LiveEvent, LivePermission, LiveServerFrame, LiveSubscriberFrame,
};
use crate::ws_protocol::negotiate_ws_headers;
use crate::ws_server::WS_MAX_MESSAGE_BYTES;

/// How long a write to one subscriber may take before the subscriber is closed.
const SUBSCRIBER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a cached ownership verdict holds before the step is checked again: a run that another
/// box adopted, or a credential revoked since, stops publishing within this long.
pub const LIVE_VERDICT_TTL: Duration = Duration::from_secs(30);

/// Most steps one worker session remembers the ownership check of.
const STEP_CACHE_CAP: usize = 256;

/// Most ownership checks of one worker session in flight at once; a delta beyond it is dropped.
const MAX_PENDING_CHECKS: usize = 8;

/// The server's one broadcast hub (D6).
#[derive(Clone)]
pub struct LiveHub {
    tx: broadcast::Sender<Arc<LiveEvent>>,
    subscribers: Arc<AtomicUsize>,
    idle_limit: Duration,
    verdict_ttl: Duration,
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
            idle_limit: LIVE_IDLE_LIMIT,
            verdict_ttl: LIVE_VERDICT_TTL,
        }
    }

    /// Sets how long a subscriber session may send nothing before it is closed and its slot freed
    /// (default [`LIVE_IDLE_LIMIT`]).
    #[must_use]
    pub fn with_idle_limit(mut self, idle_limit: Duration) -> Self {
        self.idle_limit = idle_limit;
        self
    }

    /// Sets how long a worker session trusts an ownership verdict (default [`LIVE_VERDICT_TTL`]).
    #[must_use]
    pub fn with_verdict_ttl(mut self, verdict_ttl: Duration) -> Self {
        self.verdict_ttl = verdict_ttl;
        self
    }

    /// Publishes `event` to every subscriber and answers how many hold a receiver; no receiver
    /// is 0. Never awaits.
    pub fn publish(&self, event: LiveEvent) -> usize {
        self.tx.send(Arc::new(event)).unwrap_or(0)
    }

    /// A receiver of every event published from now on. It is **not counted** in
    /// [`Self::subscriber_count`]: while no `/v1/live` session exists, worker frames are dropped
    /// before they are published, so an in-process receiver hears nothing unless a real session
    /// is open too.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<LiveEvent>> {
        self.tx.subscribe()
    }

    /// How long a worker session trusts an ownership verdict.
    pub(crate) fn verdict_ttl(&self) -> Duration {
        self.verdict_ttl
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
    let idle_limit = state.live.idle_limit;
    let mut last_heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                let _ = sink.close().await;
                break;
            }
            // A subscriber pings every keepalive interval; one that sends nothing for
            // `idle_limit` is gone (a half-open link would otherwise hold its slot for good).
            () = tokio::time::sleep_until(last_heard + idle_limit) => {
                tracing::debug!(%box_id, "live relay subscriber closed: idle");
                let _ = tokio::time::timeout(SUBSCRIBER_WRITE_TIMEOUT, sink.send(Message::Close(None))).await;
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
                if matches!(msg, Some(Ok(_))) {
                    last_heard = tokio::time::Instant::now();
                }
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
/// server checks the step belongs to a run this session's box is executing, and again once the
/// verdict is older than the TTL.
pub(crate) struct LiveGate {
    state: Mutex<GateState>,
    pending: Arc<Semaphore>,
    ttl: Duration,
}

#[derive(Default)]
struct GateState {
    verdicts: HashMap<StepId, Verdict>,
    /// Steps with an ownership check in flight: their further deltas are dropped, so what one
    /// check publishes is never overtaken by a later delta of the same step.
    checking: HashSet<StepId>,
}

#[derive(Clone, Copy)]
struct Verdict {
    /// `Some(run)`: the step belongs to that run and this box executes it; `None`: it does not.
    owner: Option<RunId>,
    at: Instant,
}

/// The right to check one step: held for the whole check, it keeps the step marked in flight and
/// holds one of the session's [`MAX_PENDING_CHECKS`] slots.
struct CheckGuard {
    gate: Arc<LiveGate>,
    step: StepId,
    _permit: OwnedSemaphorePermit,
}

impl CheckGuard {
    fn remember(&self, verdict: Option<RunId>) {
        self.gate.remember(self.step, verdict);
    }
}

impl Drop for CheckGuard {
    fn drop(&mut self) {
        self.gate.lock().checking.remove(&self.step);
    }
}

impl LiveGate {
    /// A gate whose verdicts hold for `ttl`.
    pub(crate) fn new(ttl: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState::default()),
            pending: Arc::new(Semaphore::new(MAX_PENDING_CHECKS)),
            ttl,
        })
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cached verdict of `step`, unless it is older than the TTL.
    fn verdict(&self, step: StepId) -> Option<Option<RunId>> {
        self.lock()
            .verdicts
            .get(&step)
            .filter(|verdict| verdict.at.elapsed() < self.ttl)
            .map(|verdict| verdict.owner)
    }

    fn remember(&self, step: StepId, owner: Option<RunId>) {
        let mut state = self.lock();
        if state.verdicts.len() >= STEP_CACHE_CAP {
            state.verdicts.clear();
        }
        state.verdicts.insert(
            step,
            Verdict {
                owner,
                at: Instant::now(),
            },
        );
    }

    /// Starts a check of `step`: `None` when one is already in flight for it or the session has
    /// [`MAX_PENDING_CHECKS`] running; the delta in hand is then dropped.
    fn begin_check(self: &Arc<Self>, step: StepId) -> Option<CheckGuard> {
        let mut state = self.lock();
        if state.checking.contains(&step) {
            return None;
        }
        let permit = self.pending.clone().try_acquire_owned().ok()?;
        state.checking.insert(step);
        Some(CheckGuard {
            gate: self.clone(),
            step,
            _permit: permit,
        })
    }

    /// Handles one `ClientFrame::Live` of a session negotiated at `protocol_version`: publishes
    /// `delta` when the session's box owns its run, drops it otherwise. A cache miss is checked in
    /// `workers`, off the read loop, and consumes no RPC permit; the delta that started the check
    /// is published when it passes, and deltas of the step that arrive meanwhile are dropped.
    pub(crate) fn publish_delta<S>(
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
        if protocol_version < WORKER_LIVE_PROTOCOL_MIN || state.live.subscriber_count() == 0 {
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
                let Some(guard) = self.begin_check(delta.step_id) else {
                    return;
                };
                let state = state.clone();
                let box_id = authed.box_id;
                workers.spawn(async move {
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
                    let owner = owned.then_some(run);
                    // Published before the verdict is cached and the step is released: a later
                    // delta of the step is dropped until then, so it cannot overtake this one.
                    if owner == Some(delta.run_id) {
                        state.live.publish(LiveEvent::Delta(delta));
                    } else {
                        tracing::debug!(%box_id, "dropping a live delta: not this box's run");
                    }
                    guard.remember(owner);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_in_flight_admits_no_second_check() {
        let gate = LiveGate::new(LIVE_VERDICT_TTL);
        let step = StepId::new();
        let first = gate.begin_check(step).expect("the first check starts");
        assert!(
            gate.begin_check(step).is_none(),
            "no second check of the step"
        );
        assert!(
            gate.begin_check(StepId::new()).is_some(),
            "another step is checked on its own"
        );
        drop(first);
        assert!(
            gate.begin_check(step).is_some(),
            "free again once the check ends"
        );
    }

    #[test]
    fn checks_in_flight_are_capped_per_session() {
        let gate = LiveGate::new(LIVE_VERDICT_TTL);
        let held: Vec<_> = (0..MAX_PENDING_CHECKS)
            .map(|_| gate.begin_check(StepId::new()).expect("within the cap"))
            .collect();
        assert!(gate.begin_check(StepId::new()).is_none(), "over the cap");
        drop(held);
        assert!(gate.begin_check(StepId::new()).is_some());
    }

    #[test]
    fn a_verdict_expires_after_its_ttl() {
        let step = StepId::new();
        let run = RunId::new();
        let long = LiveGate::new(Duration::from_secs(3600));
        long.remember(step, Some(run));
        assert_eq!(long.verdict(step), Some(Some(run)));

        let short = LiveGate::new(Duration::from_millis(30));
        short.remember(step, Some(run));
        assert_eq!(short.verdict(step), Some(Some(run)));
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(short.verdict(step), None, "the verdict is checked again");
    }
}
