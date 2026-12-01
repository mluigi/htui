//! MOD-47 M4 T6a: the live relay's slot over a fake [`LiveRelayIo`], and what the loop does with
//! what it hears. Paused time throughout: no test sleeps for real.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use htui_core::model::{LiveDelta, LiveRelayUrl, PermissionId, RunId};
use htui_server::live_protocol::{
    LiveConnectError, LiveEvent, LivePermission, LiveServerFrame, LiveTicket,
};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::*;
use crate::follow::{Follower, Followers, HintGate};
use crate::live_relay::{
    IoFuture, LiveHeard, LiveLink, LiveRelayIo, LiveSlot, LiveStream, Minted, UrlRead, run_live,
};

/// One scripted connect: a refusal, or a session that serves `frames` and then stays open for
/// `hold` before the server closes it.
type Script = Result<(Vec<LiveServerFrame>, Duration), LiveConnectError>;

struct FakeStream {
    frames: VecDeque<LiveServerFrame>,
    hold: Duration,
}

impl LiveStream for FakeStream {
    fn next_frame(&mut self) -> IoFuture<'_, Option<Result<LiveServerFrame, LiveConnectError>>> {
        Box::pin(async move {
            if let Some(frame) = self.frames.pop_front() {
                return Some(Ok(frame));
            }
            tokio::time::sleep(self.hold).await;
            None
        })
    }
}

/// A [`LiveRelayIo`] that answers from a script and records what it was asked.
struct Fake {
    url: Mutex<UrlRead>,
    ticket_fails: AtomicBool,
    mint: Mutex<Result<Minted, String>>,
    script: Mutex<VecDeque<Script>>,
    /// The hash of every ticket it was asked to store, in order.
    minted: Mutex<Vec<String>>,
    /// When, and with which ticket's hash, every connect was made.
    connects: Mutex<Vec<(Instant, String)>>,
    jitter: f64,
}

impl Fake {
    fn new(url: UrlRead) -> Arc<Self> {
        Arc::new(Self {
            url: Mutex::new(url),
            ticket_fails: AtomicBool::new(false),
            mint: Mutex::new(Ok(Minted::Done)),
            script: Mutex::new(VecDeque::new()),
            minted: Mutex::new(Vec::new()),
            connects: Mutex::new(Vec::new()),
            jitter: 0.0,
        })
    }

    fn usable() -> Arc<Self> {
        Self::new(UrlRead::Url(
            LiveRelayUrl::parse("https://relay.example:7433").expect("a usable URL"),
        ))
    }

    fn script(&self, steps: impl IntoIterator<Item = Script>) {
        self.script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(steps);
    }

    fn connect_times(&self) -> Vec<Instant> {
        self.connects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(at, _)| *at)
            .collect()
    }

    fn connect_gaps(&self) -> Vec<u64> {
        self.connect_times()
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).as_secs())
            .collect()
    }

    fn minted(&self) -> Vec<String> {
        self.minted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl LiveRelayIo for Fake {
    fn relay_url(&self) -> IoFuture<'_, UrlRead> {
        let url = self
            .url
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Box::pin(async move { url })
    }

    fn new_ticket(&self) -> Result<LiveTicket, String> {
        if self.ticket_fails.load(Ordering::SeqCst) {
            return Err("the OS random bytes could not be read".to_owned());
        }
        htui_server::crypto::generate_live_ticket().map_err(|err| err.to_string())
    }

    fn mint(&self, ticket_hash: String) -> IoFuture<'_, Result<Minted, String>> {
        let answer = self
            .mint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if matches!(answer, Ok(Minted::Done)) {
            self.minted
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(ticket_hash);
        }
        Box::pin(async move { answer })
    }

    fn connect<'a>(
        &'a self,
        _url: &'a LiveRelayUrl,
        ticket: &'a LiveTicket,
    ) -> IoFuture<'a, Result<Box<dyn LiveStream>, LiveConnectError>> {
        self.connects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((Instant::now(), ticket.hash()));
        let step = self
            .script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        Box::pin(async move {
            match step {
                None => Err(LiveConnectError::Transport("connection refused".to_owned())),
                Some(Err(err)) => Err(err),
                Some(Ok((frames, hold))) => Ok(Box::new(FakeStream {
                    frames: frames.into(),
                    hold,
                }) as Box<dyn LiveStream>),
            }
        })
    }

    fn jitter(&self, _attempt: u32) -> f64 {
        self.jitter
    }
}

struct Running {
    rx: mpsc::UnboundedReceiver<LiveHeard>,
    link: watch::Receiver<LiveLink>,
    nudge: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

fn launch(io: &Arc<Fake>) -> Running {
    let (tx, rx) = mpsc::unbounded_channel();
    let (link_tx, link) = watch::channel(LiveLink::Off);
    let nudge = Arc::new(Notify::new());
    let task = tokio::spawn(run_live(
        io.clone(),
        tx,
        Arc::new(link_tx),
        Arc::clone(&nudge),
    ));
    Running {
        rx,
        link,
        nudge,
        task,
    }
}

async fn settle(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

fn refused() -> Script {
    Err(LiveConnectError::Unauthorized)
}

fn delta(step_id: StepId, text: &str) -> LiveDelta {
    LiveDelta {
        run_id: ids::RUN_2,
        step_id,
        base_seq: 3,
        message_id: None,
        thought: false,
        offset: 0,
        text: text.to_owned(),
    }
}

fn permission(step_id: StepId) -> LivePermission {
    LivePermission {
        run_id: ids::RUN_2,
        step_id,
        item_id: Some(ids::HTUI_FEAT_3),
        permission_id: PermissionId::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn no_url_means_no_ticket_and_no_connect() {
    let io = Fake::new(UrlRead::Off);
    let run = launch(&io);
    settle(200).await;
    assert_eq!(*run.link.borrow(), LiveLink::Off);
    assert!(io.minted().is_empty());
    assert!(io.connect_times().is_empty());
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn an_unregistered_box_reads_unusable_and_mints_nothing() {
    let io = Fake::usable();
    *io.mint.lock().expect("lock") = Ok(Minted::NotABox);
    let run = launch(&io);
    settle(200).await;
    assert_eq!(
        *run.link.borrow(),
        LiveLink::Unusable("this machine is not a registered box".to_owned())
    );
    assert!(io.minted().is_empty());
    assert!(io.connect_times().is_empty());
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_ticket_generation_error_reads_down_and_backs_off() {
    let io = Fake::usable();
    io.ticket_fails.store(true, Ordering::SeqCst);
    let mut run = launch(&io);
    settle(2).await;
    assert!(
        matches!(
            &*run.link.borrow(),
            LiveLink::Down { reason, retry_in }
                if reason.contains("random bytes") && *retry_in == Duration::from_secs(2)
        ),
        "{:?}",
        run.link.borrow()
    );
    assert!(io.minted().is_empty() && io.connect_times().is_empty());
    assert!(matches!(run.rx.recv().await, Some(LiveHeard::Down(_))));
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn an_unusable_url_reads_unusable_and_never_connects() {
    let io = Fake::new(UrlRead::Unusable("the URL has no host".to_owned()));
    let run = launch(&io);
    settle(200).await;
    assert_eq!(
        *run.link.borrow(),
        LiveLink::Unusable("the URL has no host".to_owned())
    );
    assert!(io.minted().is_empty() && io.connect_times().is_empty());
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn every_attempt_mints_a_fresh_ticket() {
    let io = Fake::usable();
    let run = launch(&io);
    settle(40).await;
    let minted = io.minted();
    let used: Vec<String> = io
        .connects
        .lock()
        .expect("lock")
        .iter()
        .map(|(_, hash)| hash.clone())
        .collect();
    assert!(minted.len() >= 5, "{} attempts", minted.len());
    assert_eq!(minted, used, "the ticket minted is the ticket presented");
    let mut distinct = minted.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), minted.len(), "no ticket is used twice");
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_refused_or_failed_connect_backs_off_and_retries() {
    let io = Fake::usable();
    io.script([refused()]);
    let run = launch(&io);
    settle(400).await;
    assert_eq!(&io.connect_gaps()[..8], [1, 2, 4, 8, 16, 32, 60, 60]);
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_long_session_resets_the_backoff() {
    let io = Fake::usable();
    io.script([
        refused(),
        refused(),
        Ok((Vec::new(), Duration::from_secs(40))),
    ]);
    let run = launch(&io);
    settle(100).await;
    // 1 s, 2 s, then 40 s of session and the wait of a first failure again, then 2 s.
    assert_eq!(&io.connect_gaps()[..4], [1, 2, 41, 2]);
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_short_session_keeps_the_backoff() {
    let io = Fake::usable();
    io.script([
        refused(),
        refused(),
        Ok((Vec::new(), Duration::from_secs(10))),
    ]);
    let run = launch(&io);
    settle(100).await;
    assert_eq!(&io.connect_gaps()[..3], [1, 2, 14]);
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_nudge_cuts_the_wait() {
    let io = Fake::usable();
    let start = Instant::now();
    let run = launch(&io);
    // Connects at 0, 1 and 3 s; the next is due at 7 s.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert_eq!(io.connect_times().len(), 3);
    run.nudge.notify_one();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let times = io.connect_times();
    assert_eq!(times.len(), 4);
    assert_eq!(times[3] - start, Duration::from_millis(3500));
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn stop_ends_the_task() {
    let io = Fake::usable();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut slot = LiveSlot::new();
    let link = slot.link();
    slot.start_with(io.clone(), tx);
    settle(10).await;
    assert!(slot.is_running());
    assert!(matches!(*link.borrow(), LiveLink::Down { .. }));
    slot.stop();
    let seen = io.connect_times().len();
    settle(400).await;
    assert!(!slot.is_running());
    assert_eq!(
        io.connect_times().len(),
        seen,
        "nothing connects after a stop"
    );
    assert_eq!(*link.borrow(), LiveLink::Off);
}

#[tokio::test(start_paused = true)]
async fn a_session_forwards_what_it_hears_in_order() {
    let io = Fake::usable();
    let step = ids::STEP_R2_PRD;
    let frames = vec![
        LiveServerFrame::Hello {
            protocol_version: 1,
            server_id: "s".to_owned(),
        },
        LiveServerFrame::Event(LiveEvent::Delta(delta(step, "hel"))),
        LiveServerFrame::Event(LiveEvent::Permission(permission(step))),
        LiveServerFrame::Lagged { missed: 3 },
    ];
    io.script([Ok((frames, Duration::from_secs(1)))]);
    let mut run = launch(&io);
    let mut heard = Vec::new();
    for _ in 0..5 {
        heard.push(run.rx.recv().await.expect("the task forwards"));
    }
    assert_eq!(heard[0], LiveHeard::Up);
    assert!(matches!(&heard[1], LiveHeard::Delta(d) if d.text == "hel"));
    assert!(matches!(&heard[2], LiveHeard::Permission(p) if p.step_id == step));
    assert_eq!(heard[3], LiveHeard::Lagged(3));
    assert!(matches!(&heard[4], LiveHeard::Down(_)));
    run.task.abort();
}

#[tokio::test(start_paused = true)]
async fn the_task_ends_when_the_loop_is_gone() {
    let io = Fake::usable();
    io.script([Ok((Vec::new(), Duration::from_secs(5)))]);
    let run = launch(&io);
    drop(run.rx);
    settle(10).await;
    assert!(run.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn debug_of_every_relay_type_holds_no_ticket() {
    let io = Fake::usable();
    let ticket = htui_server::crypto::generate_live_ticket().expect("a ticket");
    let raw = ticket.as_str().to_owned();
    let mut shown = format!("{ticket:?}");
    let step = ids::STEP_R2_PRD;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut slot = LiveSlot::new();
    slot.start_with(io.clone(), tx);
    settle(5).await;
    shown += &format!("{slot:?} {:?}", slot.link().borrow());
    shown += &format!(
        "{:?}",
        LiveHeard::Down(LiveConnectError::Unauthorized.to_string())
    );
    shown += &format!("{:?}", LiveHeard::Delta(delta(step, "x")));
    shown += &format!("{:?}", LiveHeard::Permission(permission(step)));
    shown += &format!("{:?}", LiveConnectError::Transport("boom".to_owned()));
    for hash in io.minted() {
        assert!(!shown.contains(&hash));
    }
    assert!(!shown.contains(&raw), "{shown}");
    assert!(!shown.contains("htui_lt_"), "{shown}");
    slot.stop();
}

// ---- what the loop does with what the relay heard ----

fn follower(step: StepId, seq: Seq) -> Follower {
    Follower {
        seq,
        step,
        run: None,
        next: 0,
        above: BTreeMap::new(),
        status: None,
    }
}

fn runs() -> RunRuntime {
    use htui_agent::registry::DriverFactory;
    use htui_orch::fake::{FakeIsolator, FakeVerifier};
    RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
}

/// One `hear_live` over fresh gate and poll, collecting what it sent.
async fn hear(
    heard: LiveHeard,
    runtime: &RunRuntime,
    backend: &Backend,
    followers: &mut Followers,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) -> Vec<ReplyEnvelope> {
    let mut gate = HintGate::default();
    let mut poll = tokio::time::interval(Duration::from_secs(3600));
    hear_live(heard, &mut gate, runtime, backend, followers, &mut poll, tx).await;
    let mut out = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        out.push(reply);
    }
    out
}

#[tokio::test]
async fn a_delta_reaches_only_the_followers_of_its_step() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut followers = Followers::default();
    let replay = Origin::Tab(crate::ui::tabs::chat::ChatTab::ID);
    followers.start(replay.clone(), follower(ids::STEP_R2_PRD, 7));
    followers.start(Origin::App, follower(ids::STEP_PLAN, 9));
    let sent = hear(
        LiveHeard::Delta(delta(ids::STEP_R2_PRD, "hello")),
        &runs(),
        &demo(),
        &mut followers,
        &mut rx,
        &tx,
    )
    .await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((sent[0].seq, &sent[0].origin), (7, &replay));
    assert!(
        matches!(&sent[0].reply, StoreReply::StepLive { step_id, delta }
            if *step_id == ids::STEP_R2_PRD && delta.text == "hello"),
        "{:?}",
        sent[0].reply
    );
    // Nobody follows this step: dropped, nothing sent.
    let sent = hear(
        LiveHeard::Delta(delta(ids::STEP_IMPL, "lost")),
        &runs(),
        &demo(),
        &mut followers,
        &mut rx,
        &tx,
    )
    .await;
    assert!(sent.is_empty(), "{sent:?}");
}

/// A writable backend over the demo database, or `None` when this run has none.
async fn online() -> Option<(htui_store::testkit::TestDb, Backend, tempfile::TempDir)> {
    let db = htui_store::testkit::demo_db().await?;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "live-relay", PgStore::schema_version())
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Online {
        pg: db.store.clone(),
        cache,
    };
    Some((db, backend, root))
}

fn tails_of(replies: &[ReplyEnvelope], step: StepId) -> usize {
    replies
        .iter()
        .filter(|r| matches!(&r.reply, StoreReply::StepTail { step_id, .. } if *step_id == step))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permission_notice_wakes_like_a_hint() {
    let Some((_db, backend, _root)) = online().await else {
        return;
    };
    let step = ids::STEP_R2_PRD;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut runtime = runs();
    // A Runs pane subscribed to the notice's item.
    let pane = Origin::Tab(crate::ui::tabs::chat::ChatTab::ID);
    let _ = runtime
        .serve(
            &backend,
            &tx,
            &RequestEnvelope {
                seq: 40,
                origin: pane.clone(),
                request: StoreRequest::RunStream {
                    item: ids::HTUI_FEAT_3,
                },
            },
            &LiveChats::default(),
        )
        .await;
    while rx.try_recv().is_ok() {}
    let mut followers = Followers::default();
    // A follower whose run a read has named: the leading edge (the `Rows` hint) wakes it, and the
    // `Events` hint that follows waits for the throttle's trailing edge, as a NOTIFY pair does.
    let mut named = follower(step, 8);
    named.run = Some(ids::RUN_2);
    followers.start(Origin::App, named);
    let sent = hear(
        LiveHeard::Permission(permission(step)),
        &runtime,
        &backend,
        &mut followers,
        &mut rx,
        &tx,
    )
    .await;
    assert!(
        sent.iter().any(|r| r.seq == 40
            && r.origin == pane
            && matches!(&r.reply, StoreReply::RunStream(frame)
                if frame.item == ids::HTUI_FEAT_3
                    && matches!(frame.kind, crate::run_worker::FrameKind::Hinted))),
        "the Runs pane gets its Hinted frame: {sent:?}"
    );
    assert_eq!(tails_of(&sent, step), 1, "the follower re-reads: {sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn lagged_catches_the_followers_up() {
    let Some((_db, backend, _root)) = online().await else {
        return;
    };
    let step = ids::STEP_R2_PRD;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut followers = Followers::default();
    let mut already = follower(step, 8);
    already.status = Some(htui_core::model::StepStatus::Pending);
    followers.start(Origin::App, already);
    for heard in [LiveHeard::Lagged(5), LiveHeard::Up] {
        // The status is forgotten first, so the read sends even though nothing moved.
        let sent = hear(
            heard.clone(),
            &runs(),
            &backend,
            &mut followers,
            &mut rx,
            &tx,
        )
        .await;
        assert_eq!(tails_of(&sent, step), 1, "{heard:?}: {sent:?}");
        followers.start(Origin::App, {
            let mut again = follower(step, 8);
            again.status = Some(htui_core::model::StepStatus::Pending);
            again
        });
    }
    // A Down changes nothing.
    let sent = hear(
        LiveHeard::Down("the relay closed".to_owned()),
        &runs(),
        &backend,
        &mut followers,
        &mut rx,
        &tx,
    )
    .await;
    assert!(sent.is_empty(), "{sent:?}");
}

#[tokio::test(start_paused = true)]
async fn the_hint_listener_is_unaffected_by_a_dead_relay() {
    // The relay is down for good: every attempt is refused, and the loop hears a Down each time.
    let io = Fake::usable();
    let mut relay = launch(&io);
    let backend = demo();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut runtime = runs();
    let item = ids::HTUI_FEAT_3;
    let pane = Origin::Tab(crate::ui::tabs::chat::ChatTab::ID);
    let _ = runtime
        .serve(
            &backend,
            &tx,
            &RequestEnvelope {
                seq: 11,
                origin: pane.clone(),
                request: StoreRequest::RunStream { item },
            },
            &LiveChats::default(),
        )
        .await;
    while rx.try_recv().is_ok() {}
    let mut followers = Followers::default();
    let mut gate = HintGate::default();
    let mut poll = tokio::time::interval(Duration::from_secs(3600));
    settle(20).await;
    while let Ok(heard) = relay.rx.try_recv() {
        hear_live(
            heard,
            &mut gate,
            &runtime,
            &backend,
            &mut followers,
            &mut poll,
            &tx,
        )
        .await;
    }
    assert!(matches!(*relay.link.borrow(), LiveLink::Down { .. }));
    assert!(rx.try_recv().is_err(), "a dead relay says nothing to a tab");
    // A NOTIFY hint still flushes, on the same gate.
    let hint = htui_store::Hint::Rows {
        item: Some(item),
        run: RunId::new(),
    };
    let batch = gate
        .heard(hint, Instant::now())
        .expect("the leading edge flushes");
    flush_hints(&batch, &runtime, &backend, &mut followers, &tx).await;
    let frame = rx.try_recv().expect("the Runs pane hears the hint");
    assert!(
        matches!(frame.reply, StoreReply::RunStream(ref f)
            if matches!(f.kind, crate::run_worker::FrameKind::Hinted)),
        "{frame:?}"
    );
    relay.task.abort();
}
