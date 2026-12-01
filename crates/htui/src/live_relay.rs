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
    /// No URL is set (or the slot is not running): the relay is off.
    Off,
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

/// How one pass of [`run_live`] ended.
enum Pass {
    /// The loop's receiver is gone: end the task.
    Quit,
    /// Nothing to connect to (off, unusable, no box): read the setting again after
    /// [`OFF_RECHECK`].
    Park,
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
/// `link` publishes where it stands; `nudge` cuts the current wait short.
pub async fn run_live(
    io: Arc<dyn LiveRelayIo>,
    tx: mpsc::UnboundedSender<LiveHeard>,
    link: Arc<watch::Sender<LiveLink>>,
    nudge: Arc<Notify>,
) {
    let mut attempt: u32 = 0;
    loop {
        let wait = match pass(io.as_ref(), &tx, &link).await {
            Pass::Quit => return,
            Pass::Park => {
                pause(OFF_RECHECK, &nudge).await;
                continue;
            }
            Pass::Failed(reason) => {
                if tx.send(LiveHeard::Down(reason.clone())).is_err() {
                    return;
                }
                (reason, backoff(attempt, io.jitter(attempt)))
            }
            Pass::Ended { reason, lasted } => {
                if lasted >= SESSION_RESETS_BACKOFF {
                    attempt = 0;
                }
                if tx.send(LiveHeard::Down(reason.clone())).is_err() {
                    return;
                }
                (reason, backoff(attempt, io.jitter(attempt)))
            }
        };
        attempt = attempt.saturating_add(1);
        let (reason, retry_in) = wait;
        link.send_replace(LiveLink::Down { reason, retry_in });
        pause(retry_in, &nudge).await;
    }
}

/// One attempt: setting, ticket, connect, then the session until it ends.
async fn pass(
    io: &dyn LiveRelayIo,
    tx: &mpsc::UnboundedSender<LiveHeard>,
    link: &watch::Sender<LiveLink>,
) -> Pass {
    let url = match io.relay_url().await {
        UrlRead::Off => {
            link.send_replace(LiveLink::Off);
            return Pass::Park;
        }
        UrlRead::Unusable(why) => {
            link.send_replace(LiveLink::Unusable(why));
            return Pass::Park;
        }
        UrlRead::Failed(why) => return Pass::Failed(why),
        UrlRead::Url(url) => url,
    };
    link.send_replace(LiveLink::Connecting);
    let ticket = match io.new_ticket() {
        Ok(ticket) => ticket,
        Err(why) => return Pass::Failed(why),
    };
    match io.mint(ticket.hash()).await {
        Ok(Minted::Done) => {}
        Ok(Minted::NotABox) => {
            link.send_replace(LiveLink::Unusable(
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
    link.send_replace(LiveLink::Up { since });
    if tx.send(LiveHeard::Up).is_err() {
        return Pass::Quit;
    }
    let reason = loop {
        let heard = match stream.next_frame().await {
            None => break "the live relay closed the connection".to_owned(),
            Some(Err(err)) => break err.to_string(),
            Some(Ok(LiveServerFrame::Event(LiveEvent::Delta(delta)))) => LiveHeard::Delta(delta),
            Some(Ok(LiveServerFrame::Event(LiveEvent::Permission(p)))) => LiveHeard::Permission(p),
            Some(Ok(LiveServerFrame::Lagged { missed })) => LiveHeard::Lagged(missed),
            Some(Ok(LiveServerFrame::Hello { .. } | LiveServerFrame::Pong { .. })) => continue,
        };
        if tx.send(heard).is_err() {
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
}

impl LiveSlot {
    /// An idle slot: [`LiveLink::Off`].
    #[must_use]
    pub fn new() -> Self {
        let (link_tx, link) = watch::channel(LiveLink::Off);
        Self {
            task: None,
            link_tx: Arc::new(link_tx),
            link,
            nudge: Arc::new(Notify::new()),
        }
    }

    /// (Re)starts the task over `pg`, forwarding on `tx`; stops the previous one.
    pub fn start(&mut self, pg: PgStore, tx: mpsc::UnboundedSender<LiveHeard>) {
        self.start_with(Arc::new(PgLiveIo::new(pg)), tx);
    }

    /// [`Self::start`] over any [`LiveRelayIo`].
    pub fn start_with(&mut self, io: Arc<dyn LiveRelayIo>, tx: mpsc::UnboundedSender<LiveHeard>) {
        self.stop();
        self.link_tx.send_replace(LiveLink::Connecting);
        self.task = Some(tokio::spawn(run_live(
            io,
            tx,
            Arc::clone(&self.link_tx),
            Arc::clone(&self.nudge),
        )));
    }

    /// Aborts the task, if one runs, and reads [`LiveLink::Off`] again.
    pub fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.link_tx.send_replace(LiveLink::Off);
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

    /// Cuts the task's current wait short (the setting was just written).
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
