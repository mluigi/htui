//! MOD-47 M4 T7: the live relay, end to end over Postgres.
//!
//! One real Postgres 18 (the demo database), a live `htui server` on loopback `ws://` over a
//! `PgStore`, and an enrolled worker that holds **no DSN**: a `RemoteWorkerStore` whose recorder
//! taps its open text row into the store's live sink. The TUI is a second `PgStore` client
//! running `run_live` over `PgLiveIo`, with the URL row written through `set_live_relay_url`.
//!
//! Each case returns without running when `HTUI_TEST_DATABASE_URL` is unset (`testkit::demo_db`).
#![cfg(feature = "testkit")]

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use htui::agent_worker::AgentRuntime;
use htui::cli::EnrollArgs;
use htui::live_relay::{LiveHeard, LiveLink, PgLiveIo, run_live};
use htui::run_worker::RunRuntime;
use htui::server_cmd::{
    connect_headless_with_dsn, create_token_with_store, enroll_worker_with_reader,
};
use htui::store_worker::{self, Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};
use htui::ui::tabs::TabId;
use htui_agent::event::{DoneEvent, DriverEnvelope, DriverEvent, StopReason, TextChunk};
use htui_agent::record::Recorder;
use htui_agent::registry::DriverFactory;
use htui_core::model::ids::{PermissionId, RelaySessionId};
use htui_core::model::{
    BoxId, BoxProbe, Claim, EventKind, EventRole, GraphSnapshot, ItemFilter, ItemId, LiveDelta,
    LiveRelayUrl, LiveSink, LiveTicketId, NewLiveTicket, NewRun, NewRunStep, OpenPermission,
    RelayOption, RelayOptionKind, RunId, RunMode, Scope, SessionEvent, StepId, StepRole,
};
use htui_core::scrub::{Scrubber, Unmasked};
use htui_core::store::{
    CasOutcome, LiveTicketStore as _, ReadStore, RecorderStore as _, RelayStore as _, StepFence,
    WorkerHost, WorkerStore, WriteStore,
};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_server::live_protocol::{LiveConnectError, LiveTicket, connect_live};
use htui_server::{
    EnrolledBoxConfig, RemoteWorkerConfig, RemoteWorkerStore, ServerState, WorkerKeyStore, router,
    serve,
};
use htui_store::hints::{self, Heard, Hint};
use htui_store::pg::PoolSize;
use htui_store::{Backend, CacheStore, PgStore, Started, testkit};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

/// How long a case waits for something it is sure to get.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long a case listens for something that must not come.
const SILENCE: Duration = Duration::from_millis(800);

/// The handshake budget of a direct `connect_live`.
const CONNECT: Duration = Duration::from_secs(10);

async fn prepare_run_and_step(
    store: &PgStore,
    box_id: BoxId,
    seed_box_id: BoxId,
) -> (RunId, StepId) {
    let default_box = WriteStore::boxes(store)
        .await
        .expect("boxes")
        .into_iter()
        .find(|b| b.row.id == seed_box_id)
        .expect("seeded demo box present")
        .row;
    WriteStore::record_box_probe(
        store,
        &BoxProbe {
            box_id,
            os_version: "24.04".to_owned(),
            cpu: "x86_64".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: vec![],
            probed_tags: default_box.probed_tags,
            htui_version: "0.2.0".to_owned(),
            spec_digest: "00".repeat(32),
            probed_at: Utc::now(),
        },
    )
    .await
    .expect("probe enrolled box");

    let user_id = WorkerHost::box_row(store, box_id)
        .await
        .expect("box_row")
        .expect("enrolled box exists")
        .user_id;
    let ws_summary = WorkerHost::workspaces(store)
        .await
        .expect("workspaces")
        .into_iter()
        .next()
        .expect("demo workspace");
    let project_id = ws_summary.projects[0].project_id;
    let scope = Scope {
        workspace_id: ws_summary.workspace_id,
        project_ids: vec![project_id],
    };
    let items = WorkerStore::items(store, &scope, &ItemFilter::default())
        .await
        .expect("items");

    let mut snapshot = None;
    let mut free_item = None;
    for candidate in &items {
        let runs = WorkerStore::runs(store, candidate.id).await.expect("runs");
        if snapshot.is_none()
            && let Some(summary) = runs.first()
            && let Some(full) = WorkerStore::run(store, summary.id).await.expect("run")
            && let Some(raw_snap) = full.graph_snapshot
        {
            snapshot = Some(serde_json::from_value::<GraphSnapshot>(raw_snap).expect("snapshot"));
        }
        if free_item.is_none() && runs.iter().all(|r| r.finished_at.is_some()) {
            free_item = Some(candidate.id);
        }
    }
    let item_id = free_item.expect("free demo item");
    let snapshot = snapshot.expect("demo snapshot");

    let run_id = RunId::new();
    WorkerStore::create_run(
        store,
        NewRun {
            id: run_id,
            project_id,
            item_id,
            mode: RunMode::Manual,
            target_box_id: box_id,
            executing_box_id: None,
            started_by: user_id,
            graph_snapshot: snapshot,
            repo_scope: vec![],
            queued_at: Utc::now(),
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        },
    )
    .await
    .expect("create_run");

    let step_id = StepId::new();
    WorkerStore::create_step(
        store,
        NewRunStep {
            id: step_id,
            run_id,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "execute".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        },
    )
    .await
    .expect("create_step");

    (run_id, step_id)
}

/// A scrubber that masks nothing and keeps nothing back (`hold_back() == 0`), so the recorder's
/// tap offers whole text.
#[derive(Debug)]
struct Plain;

impl Scrubber for Plain {
    fn scrub(&self, _: &mut Value) -> Result<(), Unmasked> {
        Ok(())
    }
}

/// `len` bytes of clean prose from byte `from` of one endless text.
fn prose(from: usize, len: usize) -> String {
    const WORDS: [&str; 8] = [
        "alpha ", "bravo ", "carrot ", "delta ", "echo ", "fox ", "golf ", "hotel ",
    ];
    let mut whole = String::new();
    let mut index = 0;
    while whole.len() < from + len {
        whole.push_str(WORDS[index % WORDS.len()]);
        index += 1;
    }
    whole[from..from + len].to_owned()
}

fn chunk(text: &str) -> DriverEnvelope {
    DriverEnvelope {
        event: DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some("m1".to_owned()),
        }),
        raw: None,
        at: Utc::now(),
    }
}

fn done() -> DriverEnvelope {
    DriverEnvelope {
        event: DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
        raw: None,
        at: Utc::now(),
    }
}

/// What a consumer rebuilds from the deltas of one `base_seq` (D3: truncate at `offset`, then
/// append).
fn rebuilt(deltas: &[LiveDelta], base_seq: i32) -> String {
    let mut text = String::new();
    for delta in deltas.iter().filter(|delta| delta.base_seq == base_seq) {
        let offset = usize::try_from(delta.offset).expect("an offset fits usize");
        assert!(offset <= text.len(), "a delta never skips ahead: {delta:?}");
        text.truncate(offset);
        text.push_str(&delta.text);
    }
    text
}

/// The server, the enrolled worker and the run it holds.
struct Stack {
    db: testkit::TestDb,
    control: PgStore,
    /// The server's base URL.
    base: Url,
    shutdown: CancellationToken,
    server: Option<JoinHandle<std::io::Result<()>>>,
    remote: RemoteWorkerStore,
    item: ItemId,
    run: RunId,
    step: StepId,
    owner: Uuid,
    _roots: (tempfile::TempDir, tempfile::TempDir),
}

impl Stack {
    /// A server over the demo database and a worker enrolled against it, which has claimed a
    /// fresh run for an hour. `range` narrows the worker's protocol range (an M3 worker is
    /// `(1, 1)`); `None` is the build's own.
    async fn new(range: Option<(u16, u16)>) -> Option<Self> {
        let db = testkit::demo_db().await?;
        let server_root = tempfile::tempdir().expect("server root");
        let worker_dir = tempfile::tempdir().expect("worker dir");
        let control =
            connect_headless_with_dsn(&db.url, server_root.path(), PoolSize::WORKER_DEFAULT)
                .await
                .expect("connect the control plane");
        let created = create_token_with_store(
            &control,
            "live-relay-pg".to_owned(),
            60,
            control.this_user(),
        )
        .await
        .expect("create an enrolment token");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let shutdown = CancellationToken::new();
        let state = ServerState::new(control.clone()).with_shutdown(shutdown.clone());
        let server = tokio::spawn(serve(listener, None, router(state), shutdown.clone()));

        let base = Url::parse(&format!("http://{addr}")).expect("a base URL");
        let key_path = worker_dir.path().join("worker.key");
        let config_path = worker_dir.path().join("enrolled.toml");
        let args = EnrollArgs {
            server: base.to_string(),
            token_stdin: true,
            target_name: Some("live-relay-target".to_owned()),
            key_file: Some(key_path.clone()),
            ca_cert: None,
            config_path: Some(config_path.clone()),
            json: false,
        };
        let mut stdin = Cursor::new(format!("{}\n", *created.token).into_bytes());
        let enrolled =
            enroll_worker_with_reader(&args, &mut stdin, false, Some(worker_dir.path()), |_| {
                panic!("the keyring must not be touched with --key-file")
            })
            .await
            .expect("enrol the worker");
        let cfg = EnrolledBoxConfig::load(&config_path).expect("the enrolled config");
        let key = WorkerKeyStore::load_key_file(&key_path).expect("the worker key");
        let mut config = RemoteWorkerConfig::new(Url::parse(&cfg.server_url).expect("a URL"), key);
        if let Some((min, max)) = range {
            config.protocol_min = min;
            config.protocol_max = max;
        }
        let remote = RemoteWorkerStore::connect(config)
            .await
            .expect("the worker connects without a DSN");

        let (run, step) =
            prepare_run_and_step(&control, enrolled.box_id, db.store.this_box()).await;
        let item: Uuid = sqlx::query_scalar("SELECT item_id FROM run WHERE id = $1")
            .bind(run.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("the run's item");
        let owner = Uuid::new_v4();
        let claim = remote
            .claim_run(
                run,
                enrolled.box_id,
                owner,
                Utc::now(),
                ChronoDuration::hours(1),
            )
            .await
            .expect("claim the run");
        assert_eq!(claim, Claim::Admitted);
        sqlx::query(
            "UPDATE run_step SET status = 'running', started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(step.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the step runs");
        Some(Self {
            db,
            control,
            base,
            shutdown,
            server: Some(server),
            remote,
            item: ItemId::from_uuid(item),
            run,
            step,
            owner,
            _roots: (server_root, worker_dir),
        })
    }

    /// Stops the server and waits for its task: the link every client holds to it ends.
    async fn kill_server(&mut self) {
        self.shutdown.cancel();
        if let Some(server) = self.server.take() {
            tokio::time::timeout(PATIENCE, server)
                .await
                .expect("the server stops")
                .expect("the server task joins")
                .expect("a clean server shutdown");
        }
    }

    /// A recorder over the worker's store for the step, tapped into the store's live sink.
    fn recorder(&self) -> Recorder<'_, RemoteWorkerStore> {
        let sink: Arc<dyn LiveSink> = self
            .remote
            .live_sink()
            .expect("an enrolled worker's store has a live sink");
        Recorder::new(&self.remote, &Plain, self.step, false, None)
            .with_fence(StepFence::Lease(self.owner))
            .with_live(sink, self.run)
    }

    async fn finish(mut self) {
        self.remote.close();
        self.kill_server().await;
        self.control.pool().close().await;
        self.db.drop_db().await;
    }
}

/// The TUI's relay task over `store`'s DSN, with the URL row written.
struct Tui {
    heard: mpsc::Receiver<LiveHeard>,
    link: watch::Receiver<LiveLink>,
    task: JoinHandle<()>,
}

impl Tui {
    async fn start(store: &PgStore, base: &Url) -> Self {
        let url = LiveRelayUrl::parse(base.as_str()).expect("a loopback http URL is a relay URL");
        let written = store
            .set_live_relay_url(&url, None)
            .await
            .expect("the URL row is written");
        assert!(matches!(written, CasOutcome::Applied(_)), "{written:?}");
        let (tx, heard) = mpsc::channel(htui::live_relay::LIVE_QUEUE);
        let (publisher, link) = htui::live_relay::Publisher::standalone(LiveLink::Off);
        let task = tokio::spawn(run_live(
            Arc::new(PgLiveIo::new(store.clone())),
            tx,
            publisher,
            Arc::new(Notify::new()),
        ));
        Self { heard, link, task }
    }

    /// The first heard item `pick` takes, skipping the rest; panics after [`PATIENCE`].
    async fn hear<T>(&mut self, what: &str, mut pick: impl FnMut(&LiveHeard) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let heard = tokio::time::timeout_at(deadline, self.heard.recv())
                .await
                .unwrap_or_else(|_| panic!("{what}: nothing within {PATIENCE:?}"))
                .expect("the relay task is alive");
            if let Some(found) = pick(&heard) {
                return found;
            }
        }
    }

    /// Waits for the subscription to open.
    async fn up(&mut self) {
        self.hear("the subscription", |heard| {
            matches!(heard, LiveHeard::Up).then_some(())
        })
        .await;
    }

    /// Everything heard in [`SILENCE`].
    async fn quiet(&mut self) -> Vec<LiveHeard> {
        let mut seen = Vec::new();
        while let Ok(Some(heard)) = tokio::time::timeout(SILENCE, self.heard.recv()).await {
            seen.push(heard);
        }
        seen
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// A fresh ticket whose hash is stored in `store`'s database for its own box.
async fn minted(store: &PgStore, ttl_seconds: u32) -> LiveTicket {
    let ticket = htui_server::crypto::generate_live_ticket().expect("the OS randomness works");
    store
        .mint_live_ticket(NewLiveTicket {
            id: LiveTicketId::new(),
            ticket_hash: ticket.hash(),
            box_id: store.this_box(),
            ttl_seconds,
        })
        .await
        .expect("the ticket is minted");
    ticket
}

fn open_permission(stack: &Stack, request_id: &str) -> OpenPermission {
    OpenPermission {
        id: PermissionId::new(),
        run_id: stack.run,
        run_step_id: stack.step,
        session: RelaySessionId::new(),
        request_id: request_id.to_owned(),
        tool_call_id: None,
        summary: Some("approve the step?".to_owned()),
        options: vec![RelayOption {
            id: "allow".to_owned(),
            label: "Allow".to_owned(),
            kind: RelayOptionKind::AllowOnce,
        }],
        owner: stack.owner,
    }
}

fn text_row(step: StepId, seq: i32, text: &str) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn: 1,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": text }),
        raw: None,
        at: Utc::now(),
    }
}

// ---------------------------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------------------------

/// Three 600-byte chunks, no `Done`: the TUI hears the text through the relay while the TUI's own
/// DSN still reads no row; the flushed row then carries the deltas' `base_seq` as its `seq`.
#[tokio::test(flavor = "multi_thread")]
async fn a_delta_reaches_the_tui_before_the_flush() {
    let Some(stack) = Stack::new(None).await else {
        return;
    };
    assert_eq!(
        stack.remote.protocol_version(),
        2,
        "a v2 worker on a v2 server"
    );
    let mut tui = Tui::start(&stack.db.store, &stack.base).await;
    tui.up().await;

    let joined = prose(0, 1800);
    let mut recorder = stack.recorder();
    for part in 0..3 {
        recorder
            .record(chunk(&joined[part * 600..(part + 1) * 600]))
            .await
            .expect("the chunk records");
    }

    let mut deltas = Vec::new();
    let heard = tui
        .hear("the whole text", |heard| {
            if let LiveHeard::Delta(delta) = heard {
                deltas.push(delta.clone());
                let text = rebuilt(&deltas, delta.base_seq);
                (text.len() >= joined.len()).then_some(text)
            } else {
                None
            }
        })
        .await;
    assert!(!heard.is_empty() && joined.starts_with(&heard), "{heard:?}");
    assert!(
        deltas
            .iter()
            .all(|d| d.run_id == stack.run && d.step_id == stack.step && !d.thought),
        "{deltas:?}"
    );
    let on_the_tui = ReadStore::step_events(&stack.db.store, stack.step)
        .await
        .expect("the TUI reads the step")
        .unwrap_or_default();
    assert!(
        on_the_tui.is_empty(),
        "nothing is durable before the flush: {on_the_tui:?}"
    );

    recorder.record(done()).await.expect("done records");
    recorder.finish().await.expect("the recorder finishes");
    let stored = ReadStore::step_events(&stack.db.store, stack.step)
        .await
        .expect("the TUI reads the step")
        .unwrap_or_default();
    let row = stored
        .iter()
        .find(|row| row.kind == EventKind::AssistantText)
        .expect("the row is flushed at done");
    assert_eq!(
        row.payload.get("text").and_then(Value::as_str),
        Some(joined.as_str())
    );
    assert_eq!(row.seq, deltas[0].base_seq, "the delta named the row's seq");

    tui.stop().await;
    stack.finish().await;
}

/// A permission the worker opens is pushed: the TUI hears its run, step and item.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_is_pushed() {
    let Some(stack) = Stack::new(None).await else {
        return;
    };
    let mut tui = Tui::start(&stack.db.store, &stack.base).await;
    tui.up().await;

    let request = open_permission(&stack, "live-req-1");
    let id = stack
        .remote
        .open_permission(request)
        .await
        .expect("open the permission");
    let heard = tui
        .hear("a permission notice", |heard| match heard {
            LiveHeard::Permission(p) => Some(p.clone()),
            _ => None,
        })
        .await;
    assert_eq!(heard.run_id, stack.run);
    assert_eq!(heard.step_id, stack.step);
    assert_eq!(heard.item_id, Some(stack.item));
    assert_eq!(heard.permission_id, id);

    tui.stop().await;
    stack.finish().await;
}

/// An unknown ticket, a redeemed one used twice and one minted with a zero TTL are all refused,
/// and no error says the ticket.
///
/// Everything logged at `trace` while it runs is captured by a subscriber scoped to this thread,
/// and no ticket is in it: the runtime is the current-thread one, so the server's tasks and this
/// test share that thread.
#[tokio::test]
async fn bad_replayed_and_expired_tickets_are_refused() {
    let logged = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let _capture = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer({
                let logged = Arc::clone(&logged);
                move || CaptureWriter(Arc::clone(&logged))
            })
            .finish(),
    );
    let Some(stack) = Stack::new(None).await else {
        return;
    };
    let store = &stack.db.store;

    let unknown = htui_server::crypto::generate_live_ticket().expect("a ticket");
    let reused = minted(store, 60).await;
    let expired = minted(store, 0).await;
    let good = minted(store, 60).await;
    let first = connect_live(&stack.base, &reused, CONNECT).await;
    assert!(first.is_ok(), "a fresh ticket redeems once: {first:?}");
    drop(first);

    for (name, ticket) in [
        ("unknown", &unknown),
        ("replayed", &reused),
        ("expired", &expired),
    ] {
        let refused = connect_live(&stack.base, ticket, CONNECT)
            .await
            .map(drop)
            .expect_err(name);
        assert_eq!(refused, LiveConnectError::Unauthorized, "{name}");
        let said = format!("{refused} {refused:?}");
        assert!(!said.contains(ticket.as_str()), "{name}: {said}");
        assert!(!said.contains("htui_lt_"), "{name}: {said}");
    }

    stack.finish().await;
    let logs = String::from_utf8_lossy(&logged.lock().expect("the capture")).into_owned();
    assert!(!logs.is_empty(), "the capture saw the run's own logs");
    for ticket in [&unknown, &reused, &expired, &good] {
        assert!(!logs.contains(ticket.as_str()), "a ticket was logged");
    }
    assert!(!logs.contains("htui_lt_"), "a ticket was logged");
}

/// A log writer into a shared buffer, for a test's scoped subscriber.
struct CaptureWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the capture").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A ticket minted in another database is not known to this server.
#[tokio::test(flavor = "multi_thread")]
async fn a_tui_on_another_database_is_refused() {
    let Some(stack) = Stack::new(None).await else {
        return;
    };
    let Some(other) = testkit::demo_db().await else {
        stack.finish().await;
        return;
    };
    let ticket = minted(&other.store, 60).await;
    let refused = connect_live(&stack.base, &ticket, CONNECT)
        .await
        .map(drop)
        .expect_err("a foreign ticket is refused");
    assert_eq!(refused, LiveConnectError::Unauthorized);

    other.drop_db().await;
    stack.finish().await;
}

/// The server dies: the link goes down and backs off, and the NOTIFY paths still carry a row
/// appended through the TUI's DSN: a bare hint listener and a followed replay.
#[tokio::test(flavor = "multi_thread")]
async fn killing_the_server_leaves_the_tui_on_notify() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let mut tui = Tui::start(&stack.db.store, &stack.base).await;
    tui.up().await;

    // The store worker's loop over the TUI's DSN, with its hint listener, and a bare listener.
    let root = tempfile::tempdir().expect("a mirror root");
    let cache = CacheStore::open(root.path(), "live-relay-pg", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut started = Started::detached(Backend::Online {
        pg: stack.db.store.clone(),
        cache: cache.clone(),
    });
    started.reconnect = None;
    started.hints = true;
    let (requests, rx) = mpsc::unbounded_channel();
    let (tx, mut replies) = mpsc::unbounded_channel::<ReplyEnvelope>();
    let runs = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    );
    let worker = store_worker::spawn_with_runtimes(
        started,
        rx,
        tx,
        AgentRuntime::new(DriverFactory::new()),
        runs,
    );
    let (hint_tx, mut hints_heard) = mpsc::unbounded_channel();
    let listener = tokio::spawn(hints::listen(
        stack.db.store.clone(),
        hint_tx,
        hints::HINT_PROBE,
    ));
    loop {
        let heard = tokio::time::timeout(PATIENCE, hints_heard.recv())
            .await
            .expect("the listener starts")
            .expect("the listener lives");
        if heard == Heard::Listening {
            break;
        }
    }

    const CHAT: Origin = Origin::Tab(TabId("chat"));
    let step = stack.step;
    requests
        .send(RequestEnvelope {
            seq: 1,
            origin: CHAT,
            request: StoreRequest::StepEvents(step),
        })
        .expect("the loop is alive");
    let first = loop {
        let reply = tokio::time::timeout(PATIENCE, replies.recv())
            .await
            .expect("the replay's first tail")
            .expect("the loop is alive");
        if let StoreReply::StepTail {
            step_id,
            events,
            live,
        } = &reply.reply
            && *step_id == step
        {
            break (events.len(), *live);
        }
    };
    assert_eq!(
        first,
        (0, true),
        "a running step with no rows is followed live"
    );

    stack.kill_server().await;
    let down = tui
        .hear("the link ending", |heard| match heard {
            LiveHeard::Down(why) => Some(why.clone()),
            _ => None,
        })
        .await;
    assert!(!down.contains("htui_lt_"), "{down}");
    tokio::time::timeout(
        PATIENCE,
        tui.link
            .wait_for(|link| matches!(link, LiveLink::Down { .. })),
    )
    .await
    .expect("the link is published")
    .expect("the link channel lives");
    match &*tui.link.borrow() {
        LiveLink::Down { retry_in, .. } => {
            assert!(
                *retry_in > Duration::ZERO && *retry_in <= Duration::from_secs(2),
                "the first backoff is about a second: {retry_in:?}"
            );
        }
        other => panic!("the link should be down: {other:?}"),
    }

    WriteStore::append_events(
        &stack.control,
        StepFence::Lease(stack.owner),
        &[text_row(step, 0, "after the relay died")],
    )
    .await
    .expect("the row lands through Postgres");
    loop {
        let heard = tokio::time::timeout(PATIENCE, hints_heard.recv())
            .await
            .expect("the hint arrives")
            .expect("the listener lives");
        if matches!(heard, Heard::Hint(Hint::Events { step: s, .. }) if s == step) {
            break;
        }
    }
    loop {
        let reply = tokio::time::timeout(PATIENCE, replies.recv())
            .await
            .expect("the replay's next tail")
            .expect("the loop is alive");
        if let StoreReply::StepTail {
            step_id, events, ..
        } = &reply.reply
            && *step_id == step
            && events.iter().any(|row| row.seq == 0)
        {
            break;
        }
    }

    listener.abort();
    drop(requests);
    tokio::time::timeout(PATIENCE, worker)
        .await
        .expect("the loop stops with its channel")
        .expect("the loop did not panic");
    cache.close().await;
    tui.stop().await;
    stack.finish().await;
}

/// A worker that only speaks protocol 1 still claims and appends against a v2 server: its rows
/// land, it sends no delta, and the server still publishes its permission notices.
#[tokio::test(flavor = "multi_thread")]
async fn an_m3_worker_still_runs() {
    let Some(stack) = Stack::new(Some((1, 1))).await else {
        return;
    };
    assert_eq!(stack.remote.protocol_version(), 1, "negotiated down to M3");
    let mut tui = Tui::start(&stack.db.store, &stack.base).await;
    tui.up().await;

    let joined = prose(0, 1800);
    let mut recorder = stack.recorder();
    for part in 0..3 {
        recorder
            .record(chunk(&joined[part * 600..(part + 1) * 600]))
            .await
            .expect("the chunk records");
    }
    let seen = tui.quiet().await;
    assert!(
        !seen
            .iter()
            .any(|heard| matches!(heard, LiveHeard::Delta(_))),
        "a v1 worker sends no delta: {seen:?}"
    );
    recorder.record(done()).await.expect("done records");
    recorder.finish().await.expect("the recorder finishes");
    let stored = ReadStore::step_events(&stack.db.store, stack.step)
        .await
        .expect("the TUI reads the step")
        .unwrap_or_default();
    assert!(
        stored
            .iter()
            .any(|row| row.kind == EventKind::AssistantText),
        "the rows landed as before: {stored:?}"
    );

    let id = stack
        .remote
        .open_permission(open_permission(&stack, "live-req-m3"))
        .await
        .expect("open the permission");
    let heard = tui
        .hear("a permission notice", |heard| match heard {
            LiveHeard::Permission(p) => Some(p.clone()),
            _ => None,
        })
        .await;
    assert_eq!(heard.permission_id, id);

    tui.stop().await;
    stack.finish().await;
}
