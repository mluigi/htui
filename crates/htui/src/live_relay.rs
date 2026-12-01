//! The TUI's live relay client (MOD-47 M4 D10): one task that keeps a subscription to the
//! server's `GET /v1/live` and forwards what it hears to the store worker's loop.
//!
//! **Fail-open.** Nothing here ever reaches a tab as an error: the relay is a second path beside
//! the NOTIFY listener and `FOLLOW_POLL`, so a relay that is off, unusable or down only shows in
//! [`LiveLink`], which Settings reads. The task reads the URL setting before every connect
//! attempt, mints a fresh single-use ticket for each (only its hash leaves this process's memory),
//! and on any failure backs off from one second to a minute, with jitter.
//!
//! The task's collaborators sit behind [`LiveRelayIo`] so a test drives it over a fake; the
//! production one is [`PgLiveIo`].

use std::future::Future;
use std::hash::{BuildHasher as _, RandomState};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use htui_core::model::{
    LIVE_TICKET_TTL_SECONDS, LiveDelta, LiveRelayUrl, LiveTicketId, NewLiveTicket,
    live_relay_url_of,
};
use htui_core::store::LiveTicketStore as _;
use htui_server::live_protocol::{
    LiveConnectError, LiveConnection, LiveEvent, LivePermission, LiveServerFrame, LiveTicket,
    connect_live,
};
use htui_store::PgStore;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant;

/// How long the handshake, and the wait for the server's Hello, may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the task waits before it reads the URL setting again while the relay is off or
/// unusable (D9): the TUI also re-reads at once after it writes the setting (a nudge).
pub const OFF_RECHECK: Duration = Duration::from_secs(60);

/// The first wait after a failure.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);

/// The longest wait after a failure, before jitter.
pub const BACKOFF_CAP: Duration = Duration::from_secs(60);

/// How far the jitter moves a wait: +-20 %.
pub const JITTER_BOUND: f64 = 0.2;

/// A session this long resets the backoff: it was a working connection that ended, not a refusal.
pub const SESSION_RESETS_BACKOFF: Duration = Duration::from_secs(30);

/// What the relay task heard, forwarded to the store worker's loop (D10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveHeard {
    /// A subscription is open: whatever moved before it was not heard, so followers catch up.
    Up,
    /// A worker's open recorder row grew.
    Delta(LiveDelta),
    /// The server served a permission for a worker: a wake, like a hint.
    Permission(LivePermission),
    /// The subscriber fell behind the server's hub and missed this many events: catch up.
    Lagged(u64),
    /// The subscription ended or could not start; the sentence says why. Never a user error.
    Down(String),
}

/// Where the relay stands, for Settings > Live relay's status row (D10). Never shown elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveLink {
    /// No URL is set: the relay is off.
    Off,
    /// The slot is not running (the store is offline, or the worker keeps no listener), so no
    /// relay was asked for or refused: not the same as [`LiveLink::Off`].
    Stopped,
    /// The relay cannot run here; the sentence says why (a bad URL, no registered box).
    Unusable(String),
    /// Reading the setting, minting a ticket or connecting.
    Connecting,
    /// A subscription is open.
    Up {
        /// When it opened.
        since: Instant,
    },
    /// The last attempt or session failed; the next attempt is due after `retry_in`.
    Down {
        /// Why, as a sentence with no ticket in it.
        reason: String,
        /// The wait before the next attempt.
        retry_in: Duration,
    },
}

/// What reading the URL setting gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlRead {
    /// No row: the relay is off.
    Off,
    /// A usable URL.
    Url(LiveRelayUrl),
    /// A row that is not a usable URL; the sentence says why.
    Unusable(String),
    /// The setting could not be read (the store failed).
    Failed(String),
}

/// What minting a ticket gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Minted {
    /// The ticket's hash is stored.
    Done,
    /// This machine is no registered box: nothing was minted.
    NotABox,
}

/// A boxed future, so [`LiveRelayIo`] is object-safe.
pub type IoFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An open subscription's frames.
pub trait LiveStream: Send {
    /// The next frame; `None` once the server closed. An `Err` ends the stream too.
    fn next_frame(&mut self) -> IoFuture<'_, Option<Result<LiveServerFrame, LiveConnectError>>>;
}

impl LiveStream for LiveConnection {
    fn next_frame(&mut self) -> IoFuture<'_, Option<Result<LiveServerFrame, LiveConnectError>>> {
        Box::pin(self.next_event())
    }
}

/// Everything the relay task touches outside itself.
pub trait LiveRelayIo: Send + Sync {
    /// The URL setting, read fresh.
    fn relay_url(&self) -> IoFuture<'_, UrlRead>;

    /// A new single-use ticket. The error is a sentence (the OS randomness failed).
    fn new_ticket(&self) -> Result<LiveTicket, String>;

    /// Stores `ticket_hash` for this machine's box, or says it is no registered box.
    fn mint(&self, ticket_hash: String) -> IoFuture<'_, Result<Minted, String>>;

    /// Opens the subscription.
    fn connect<'a>(
        &'a self,
        url: &'a LiveRelayUrl,
        ticket: &'a LiveTicket,
    ) -> IoFuture<'a, Result<Box<dyn LiveStream>, LiveConnectError>>;

    /// The jitter factor for the wait after failure number `attempt`, in
    /// [-[`JITTER_BOUND`], [`JITTER_BOUND`]].
    fn jitter(&self, attempt: u32) -> f64;
}

/// The wait after failure number `attempt` (0 first): one second doubling to a minute, then
/// moved by `jitter` (clamped to +-20 %). Pure.
#[must_use]
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    let doubled =
        BACKOFF_FIRST.as_secs_f64() * 2_f64.powi(i32::try_from(attempt.min(16)).unwrap_or(16));
    let base = doubled.min(BACKOFF_CAP.as_secs_f64());
    let jitter = if jitter.is_nan() {
        0.0
    } else {
        jitter.clamp(-JITTER_BOUND, JITTER_BOUND)
    };
    Duration::from_secs_f64(base * (1.0 + jitter))
}

/// The production jitter: no new dependency, the factor comes from a randomly seeded
/// [`RandomState`] hashing the attempt and a call counter.
#[derive(Debug)]
pub struct RandomJitter {
    state: RandomState,
    calls: AtomicU64,
}

impl RandomJitter {
    /// A source seeded for this process.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: RandomState::new(),
            calls: AtomicU64::new(0),
        }
    }

    /// The factor for failure number `attempt`, in [-0.2, 0.2].
    #[must_use]
    pub fn factor(&self, attempt: u32) -> f64 {
        let call = self.calls.fetch_add(1, Ordering::Relaxed);
        let bits = self.state.hash_one((attempt, call));
        let unit = f64::from(u32::try_from(bits >> 32).unwrap_or(0)) / f64::from(u32::MAX);
        (unit * 2.0 - 1.0) * JITTER_BOUND
    }
}

impl Default for RandomJitter {
    fn default() -> Self {
        Self::new()
    }
}

/// The production [`LiveRelayIo`]: the settings and the ticket mint over the TUI's own DSN, the
/// connection through [`connect_live`].
#[derive(Debug)]
pub struct PgLiveIo {
    pg: PgStore,
    jitter: RandomJitter,
}

impl PgLiveIo {
    /// The production seam over `pg`.
    #[must_use]
    pub fn new(pg: PgStore) -> Self {
        Self {
            pg,
            jitter: RandomJitter::new(),
        }
    }
}

impl LiveRelayIo for PgLiveIo {
    fn relay_url(&self) -> IoFuture<'_, UrlRead> {
        Box::pin(async move {
            match self.pg.app_settings().await {
                Ok(app) => match live_relay_url_of(&app) {
                    None => UrlRead::Off,
                    Some(Ok(url)) => UrlRead::Url(url),
                    Some(Err(why)) => UrlRead::Unusable(why.to_string()),
                },
                Err(err) => UrlRead::Failed(format!("the live relay setting was not read: {err}")),
            }
        })
    }

    fn new_ticket(&self) -> Result<LiveTicket, String> {
        htui_server::crypto::generate_live_ticket().map_err(|err| err.to_string())
    }

    fn mint(&self, ticket_hash: String) -> IoFuture<'_, Result<Minted, String>> {
        Box::pin(async move {
            let info = self
                .pg
                .box_info()
                .await
                .map_err(|err| format!("this box was not read: {err}"))?;
            let Some(info) = info else {
                return Ok(Minted::NotABox);
            };
            self.pg
                .mint_live_ticket(NewLiveTicket {
                    id: LiveTicketId::new(),
                    ticket_hash,
                    box_id: info.box_id,
                    ttl_seconds: LIVE_TICKET_TTL_SECONDS,
                })
                .await
                .map_err(|err| format!("a live relay ticket was not minted: {err}"))?;
            Ok(Minted::Done)
        })
    }

    fn connect<'a>(
        &'a self,
        url: &'a LiveRelayUrl,
        ticket: &'a LiveTicket,
    ) -> IoFuture<'a, Result<Box<dyn LiveStream>, LiveConnectError>> {
        Box::pin(async move {
            let url = url::Url::parse(url.as_str()).map_err(|_| {
                LiveConnectError::Transport("the live relay URL is not a URL".to_owned())
            })?;
            let connection = connect_live(&url, ticket, CONNECT_TIMEOUT).await?;
            Ok(Box::new(connection) as Box<dyn LiveStream>)
        })
    }

    fn jitter(&self, attempt: u32) -> f64 {
        self.jitter.factor(attempt)
    }
}

/// How many relay messages may wait for the loop. A full queue drops deltas and remembers a lag.
pub const LIVE_QUEUE: usize = 256;

/// How one pass of [`run_live`] ended.
enum Pass {
    /// The loop's receiver is gone, or this task is no longer the slot's: end the task.
    Quit,
    /// Nothing to connect to (off, unusable, no box): read the setting again after
    /// [`OFF_RECHECK`].
    Park,
    /// The URL moved under an open session: connect again at once, with no backoff.
    Restart,
    /// A failure before a session opened.
    Failed(String),
    /// A session opened and ended.
    Ended {
        /// Why it ended.
        reason: String,
        /// How long it was open.
        lasted: Duration,
    },
}

/// Where one task generation publishes [`LiveLink`]. Every start of the slot is a new generation:
/// an older task, aborted but still running to its next await, publishes nothing (the check and
/// the write are one step under the watch's lock, and [`LiveSlot::stop`] raises the generation
/// before it writes).
#[derive(Debug, Clone)]
pub struct Publisher {
    link: Arc<watch::Sender<LiveLink>>,
    generation: Arc<AtomicU64>,
    mine: u64,
}

impl Publisher {
    /// A publisher that is always current, over a fresh link channel: for a task run by hand.
    #[must_use]
    pub fn standalone(initial: LiveLink) -> (Self, watch::Receiver<LiveLink>) {
        let (link, rx) = watch::channel(initial);
        let publisher = Self {
            link: Arc::new(link),
            generation: Arc::new(AtomicU64::new(0)),
            mine: 0,
        };
        (publisher, rx)
    }

    /// Whether no later start or stop has superseded this generation.
    fn current(&self) -> bool {
        self.generation.load(Ordering::SeqCst) == self.mine
    }

    /// Publishes `link`, unless this generation is stale.
    pub fn publish(&self, link: LiveLink) {
        self.link.send_if_modified(|slot| {
            if self.current() {
                *slot = link;
                true
            } else {
                false
            }
        });
    }
}

/// The task's way to the loop: a bounded queue it never waits on. A delta that finds the queue
/// full is dropped and a lag is remembered; the session loop turns the lag into one
/// [`LiveHeard::Lagged`] as soon as the queue has room, which makes the loop catch up from
/// Postgres. Nothing here blocks the relay on the loop.
struct Sink {
    tx: mpsc::Sender<LiveHeard>,
    publisher: Publisher,
    lagged: bool,
}

impl Sink {
    /// Queues `heard`; `false` when the task must end (the loop is gone, or a newer task owns
    /// the slot). A message that does not fit is dropped: a `Down` is only logged, and anything
    /// else is covered by a catch-up.
    fn send(&mut self, heard: LiveHeard) -> bool {
        if !self.publisher.current() {
            return false;
        }
        let droppable = !matches!(heard, LiveHeard::Down(_));
        match self.tx.try_send(heard) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.lagged |= droppable;
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

/// Waits `wait`, or less when `nudge` fires.
async fn pause(wait: Duration, nudge: &Notify) {
    tokio::select! {
        () = tokio::time::sleep(wait) => {}
        () = nudge.notified() => {}
    }
}

/// The relay task: reads the URL, mints a ticket, connects, forwards what it hears, and starts
/// again after a wait, for as long as `tx`'s receiver lives (D10).
///
/// `link` publishes where it stands; `nudge` cuts the current wait short and makes an open
/// session read the URL again.
pub async fn run_live(
    io: Arc<dyn LiveRelayIo>,
    tx: mpsc::Sender<LiveHeard>,
    link: Publisher,
    nudge: Arc<Notify>,
) {
    let mut sink = Sink {
        tx,
        publisher: link,
        lagged: false,
    };
    let mut attempt: u32 = 0;
    loop {
        let wait = match pass(io.as_ref(), &mut sink, &nudge).await {
            Pass::Quit => return,
            Pass::Park => {
                // A relay that is switched on again starts from the first, short wait.
                attempt = 0;
                pause(OFF_RECHECK, &nudge).await;
                continue;
            }
            Pass::Restart => continue,
            Pass::Failed(reason) => {
                if !sink.send(LiveHeard::Down(reason.clone())) {
                    return;
                }
                (reason, backoff(attempt, io.jitter(attempt)))
            }
            Pass::Ended { reason, lasted } => {
                if lasted >= SESSION_RESETS_BACKOFF {
                    attempt = 0;
                }
                if !sink.send(LiveHeard::Down(reason.clone())) {
                    return;
                }
                (reason, backoff(attempt, io.jitter(attempt)))
            }
        };
        attempt = attempt.saturating_add(1);
        let (reason, retry_in) = wait;
        sink.publisher.publish(LiveLink::Down { reason, retry_in });
        pause(retry_in, &nudge).await;
    }
}

/// One attempt: setting, ticket, connect, then the session until it ends.
async fn pass(io: &dyn LiveRelayIo, sink: &mut Sink, nudge: &Notify) -> Pass {
    let url = match io.relay_url().await {
        UrlRead::Off => {
            sink.publisher.publish(LiveLink::Off);
            return Pass::Park;
        }
        UrlRead::Unusable(why) => {
            sink.publisher.publish(LiveLink::Unusable(why));
            return Pass::Park;
        }
        UrlRead::Failed(why) => return Pass::Failed(why),
        UrlRead::Url(url) => url,
    };
    sink.publisher.publish(LiveLink::Connecting);
    let ticket = match io.new_ticket() {
        Ok(ticket) => ticket,
        Err(why) => return Pass::Failed(why),
    };
    match io.mint(ticket.hash()).await {
        Ok(Minted::Done) => {}
        Ok(Minted::NotABox) => {
            sink.publisher.publish(LiveLink::Unusable(
                "this machine is not a registered box".to_owned(),
            ));
            return Pass::Park;
        }
        Err(why) => return Pass::Failed(why),
    }
    let mut stream = match io.connect(&url, &ticket).await {
        Ok(stream) => stream,
        Err(err) => return Pass::Failed(err.to_string()),
    };
    drop(ticket);
    let since = Instant::now();
    sink.publisher.publish(LiveLink::Up { since });
    if !sink.send(LiveHeard::Up) {
        return Pass::Quit;
    }
    let reason = loop {
        let frame = tokio::select! {
            frame = stream.next_frame() => frame,
            // The setting was written (or the slot nudged): a session to a URL that is off,
            // unusable or no longer the one set ends now, with no backoff.
            () = nudge.notified() => {
                match io.relay_url().await {
                    UrlRead::Url(now) if now == url => continue,
                    UrlRead::Off => {
                        sink.publisher.publish(LiveLink::Off);
                        return Pass::Park;
                    }
                    UrlRead::Unusable(why) => {
                        sink.publisher.publish(LiveLink::Unusable(why));
                        return Pass::Park;
                    }
                    UrlRead::Url(_) => return Pass::Restart,
                    // The setting could not be read: the session is not the reason to end it.
                    UrlRead::Failed(_) => continue,
                }
            }
            // A lag remembered while the queue was full: say so once there is room.
            permit = sink.tx.reserve(), if sink.lagged => {
                let Ok(permit) = permit else { return Pass::Quit };
                permit.send(LiveHeard::Lagged(0));
                sink.lagged = false;
                continue;
            }
        };
        let heard = match frame {
            None => break "the live relay closed the connection".to_owned(),
            Some(Err(err)) => break err.to_string(),
            Some(Ok(LiveServerFrame::Event(LiveEvent::Delta(delta)))) => LiveHeard::Delta(delta),
            Some(Ok(LiveServerFrame::Event(LiveEvent::Permission(p)))) => LiveHeard::Permission(p),
            Some(Ok(LiveServerFrame::Lagged { missed })) => LiveHeard::Lagged(missed),
            Some(Ok(LiveServerFrame::Hello { .. } | LiveServerFrame::Pong { .. })) => continue,
        };
        if !sink.send(heard) {
            return Pass::Quit;
        }
    };
    Pass::Ended {
        reason,
        lasted: since.elapsed(),
    }
}

/// The relay task's slot: started and stopped with the hint listener (D10), so every place the
/// loop (re)starts or drops its listener does the same to the relay.
#[derive(Debug)]
pub struct LiveSlot {
    task: Option<tokio::task::JoinHandle<()>>,
    link_tx: Arc<watch::Sender<LiveLink>>,
    link: watch::Receiver<LiveLink>,
    nudge: Arc<Notify>,
    /// Raised by every start and stop; a task publishes only while its own is the current one.
    generation: Arc<AtomicU64>,
}

impl LiveSlot {
    /// An idle slot: [`LiveLink::Stopped`].
    #[must_use]
    pub fn new() -> Self {
        let (link_tx, link) = watch::channel(LiveLink::Stopped);
        Self {
            task: None,
            link_tx: Arc::new(link_tx),
            link,
            nudge: Arc::new(Notify::new()),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// (Re)starts the task over `pg`, forwarding on `tx`; stops the previous one.
    pub fn start(&mut self, pg: PgStore, tx: mpsc::Sender<LiveHeard>) {
        self.start_with(Arc::new(PgLiveIo::new(pg)), tx);
    }

    /// [`Self::start`] over any [`LiveRelayIo`].
    pub fn start_with(&mut self, io: Arc<dyn LiveRelayIo>, tx: mpsc::Sender<LiveHeard>) {
        // `stop` raises the generation: whatever an older task still publishes is refused.
        self.stop();
        let publisher = self.publisher();
        publisher.publish(LiveLink::Connecting);
        self.task = Some(tokio::spawn(run_live(
            io,
            tx,
            publisher,
            Arc::clone(&self.nudge),
        )));
    }

    /// Aborts the task, if one runs, and reads [`LiveLink::Stopped`].
    pub fn stop(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.link_tx.send_replace(LiveLink::Stopped);
    }

    /// The publisher of the current generation.
    #[must_use]
    pub fn publisher(&self) -> Publisher {
        Publisher {
            link: Arc::clone(&self.link_tx),
            generation: Arc::clone(&self.generation),
            mine: self.generation.load(Ordering::SeqCst),
        }
    }

    /// Whether a task runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.is_finished())
    }

    /// Where the relay stands; the receiver outlives restarts.
    #[must_use]
    pub fn link(&self) -> watch::Receiver<LiveLink> {
        self.link.clone()
    }

    /// Cuts the task's current wait short, and has an open session read the URL again (the
    /// setting was just written).
    #[must_use]
    pub fn nudge(&self) -> Arc<Notify> {
        Arc::clone(&self.nudge)
    }
}

impl Default for LiveSlot {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded() {
        let secs = |attempt, jitter| backoff(attempt, jitter).as_secs_f64();
        let doubling: Vec<f64> = (0..9).map(|n| secs(n, 0.0)).collect();
        assert_eq!(doubling, [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0, 60.0]);
        for attempt in [0, 7, 30, u32::MAX] {
            for jitter in [-5.0, -0.2, 0.0, 0.2, 5.0, f64::NAN, f64::INFINITY] {
                let wait = secs(attempt, jitter);
                assert!(wait >= 0.8, "{attempt} {jitter}: {wait}");
                assert!(wait <= 72.0 + 1e-9, "{attempt} {jitter}: {wait}");
            }
        }
        assert!((secs(2, 0.2) - 4.8).abs() < 1e-9);
        assert!((secs(2, -0.2) - 3.2).abs() < 1e-9);
    }

    #[test]
    fn jitter_stays_within_twenty_percent() {
        let source = RandomJitter::new();
        let mut seen = std::collections::BTreeSet::new();
        for attempt in 0..200 {
            let factor = source.factor(attempt % 8);
            assert!((-JITTER_BOUND..=JITTER_BOUND).contains(&factor), "{factor}");
            seen.insert(factor.to_bits());
        }
        assert!(
            seen.len() > 100,
            "the factor moves: {} distinct",
            seen.len()
        );
    }
}
