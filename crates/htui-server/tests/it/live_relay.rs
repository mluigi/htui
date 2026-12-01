//! The live relay: `GET /v1/live`, the hub, and what a worker session publishes into it
//! (MOD-47 M4 T4). Live `ws://` on loopback over `MemStore`.
#![cfg(feature = "test-support")]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::{
    BoxId, Claim, EnrolWorkerRequest, EnrolmentTokenId, GraphSnapshot, ItemFilter, ItemId,
    LIVE_DELTA_MAX_TEXT, LiveDelta, LiveTicketId, NewEnrolmentToken, NewItem, NewLiveTicket,
    NewRun, NewRunStep, OpenPermission, OsFamily, PermissionId, RelaySessionId, RunId, RunMode,
    Scope, StepId, StepRole,
};
use htui_core::store::{
    LiveTicketStore, MemStore, ServerStore, WorkerHost, WorkerStore, WriteStore,
};
use htui_server::{
    ClientFrame, LIVE_HUB_CAPACITY, LIVE_MAX_SUBSCRIBERS, LIVE_WS_PATH, LiveConnectError,
    LiveConnection, LiveEvent, LiveHub, LivePermission, LiveServerFrame, LiveTicket,
    PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER, RpcResult, ServerFrame, ServerState, WorkerRpc,
    connect_live, generate_enrolment_token, generate_live_ticket, generate_worker_key, router,
    serve, sha256_hex,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const WAIT: Duration = Duration::from_secs(5);

struct Server {
    addr: SocketAddr,
    state: ServerState<MemStore>,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn start(store: &MemStore) -> Self {
        Self::start_with(store, LiveHub::new()).await
    }

    async fn start_with(store: &MemStore, live: LiveHub) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let shutdown = CancellationToken::new();
        let state = ServerState::new(store.clone())
            .with_live_hub(live)
            .with_shutdown(shutdown.clone())
            .with_revocation_check_interval(Duration::from_secs(30));
        let app = router(state.clone());
        let task = tokio::spawn({
            let shutdown = shutdown.clone();
            async move {
                serve(listener, None, app, shutdown).await.expect("serve");
            }
        });
        Self {
            addr,
            state,
            shutdown,
            task,
        }
    }

    fn url(&self) -> Url {
        Url::parse(&format!("http://{}", self.addr)).expect("url")
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.expect("server task");
    }
}

fn enrol_req(token_hash: String, key_hash: String, hostname: &str) -> EnrolWorkerRequest {
    EnrolWorkerRequest {
        token_hash,
        worker_key_hash: key_hash,
        hostname: hostname.to_owned(),
        os_family: OsFamily::Linux,
        os_version: "24.04".to_owned(),
        arch: "x86_64".to_owned(),
        cpu: "x86_64".to_owned(),
        ram_mb: Some(8192),
        gpu_present: false,
        gpu_vendor: None,
        htui_version: "0.2.0".to_owned(),
        target_name: None,
        machine_fingerprint: None,
    }
}

/// Enrols a worker and returns its box and raw key.
async fn enrol(store: &MemStore, hostname: &str) -> (BoxId, String) {
    let actor = store.boxes().await.expect("boxes")[0].row.user_id;
    let raw_token = generate_enrolment_token().expect("token");
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: sha256_hex(&raw_token),
            label: hostname.to_owned(),
            expires_at: Utc::now() + ChronoDuration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");
    let raw_key = generate_worker_key().expect("key");
    let worker = store
        .redeem_enrolment_token(enrol_req(
            sha256_hex(&raw_token),
            sha256_hex(&raw_key),
            hostname,
        ))
        .await
        .expect("redeem");
    (worker.box_id, (*raw_key).clone())
}

/// A run claimed by `box_id`, with one step.
struct Claimed {
    run: RunId,
    step: StepId,
    item: ItemId,
    owner: Uuid,
}

/// Mints an item and a run of it targeting `box_id`, claims the run for `box_id` and adds a step.
async fn claimed_run(store: &MemStore, box_id: BoxId) -> Claimed {
    let user_id = WorkerHost::box_row(store, box_id)
        .await
        .expect("box row")
        .expect("the box")
        .user_id;
    let ws = store
        .workspaces()
        .await
        .expect("workspaces")
        .into_iter()
        .next()
        .expect("a workspace");
    let project_id = ws.projects[0].project_id;
    let scope = Scope {
        workspace_id: ws.workspace_id,
        project_ids: vec![project_id],
    };
    let items = WorkerStore::items(store, &scope, &ItemFilter::default())
        .await
        .expect("items");
    let mut snapshot = None;
    for candidate in &items {
        let runs = WorkerStore::runs(store, candidate.id).await.expect("runs");
        if let Some(summary) = runs.first()
            && let Some(full) = WorkerStore::run(store, summary.id).await.expect("run")
            && let Some(raw) = full.graph_snapshot
        {
            snapshot = Some(serde_json::from_value::<GraphSnapshot>(raw).expect("snapshot"));
            break;
        }
    }
    let snapshot = snapshot.expect("a demo snapshot");
    let item = WriteStore::mint_item(
        store,
        NewItem {
            id: ItemId::new(),
            project_id,
            kind_id: items[0].kind_id,
            title: "a live run".to_owned(),
            body: String::new(),
            required_tags: vec![],
            touched_paths: vec![],
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: user_id,
            box_id: None,
        },
    )
    .await
    .expect("mint an item")
    .id;
    let run = RunId::new();
    WorkerStore::create_run(
        store,
        NewRun {
            id: run,
            project_id,
            item_id: item,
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
    .expect("create run");
    let owner = Uuid::now_v7();
    assert_eq!(
        WriteStore::claim_run(
            store,
            run,
            box_id,
            owner,
            Utc::now(),
            ChronoDuration::seconds(600)
        )
        .await
        .expect("claim"),
        Claim::Admitted
    );
    let step = StepId::new();
    WorkerStore::create_step(
        store,
        NewRunStep {
            id: step,
            run_id: run,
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
    .expect("create step");
    Claimed {
        run,
        step,
        item,
        owner,
    }
}

async fn mint(store: &MemStore, box_id: BoxId, ttl_seconds: u32) -> LiveTicket {
    let ticket = generate_live_ticket().expect("ticket");
    store
        .mint_live_ticket(NewLiveTicket {
            id: LiveTicketId::new(),
            ticket_hash: ticket.hash(),
            box_id,
            ttl_seconds,
        })
        .await
        .expect("mint");
    ticket
}

async fn subscribe(server: &Server, store: &MemStore, box_id: BoxId) -> LiveConnection {
    let ticket = mint(store, box_id, 60).await;
    connect_live(&server.url(), &ticket, WAIT)
        .await
        .expect("subscribe")
}

fn live_request(addr: SocketAddr, bearer: Option<&str>, range: (u16, u16)) -> http::Request<()> {
    let mut req = format!("ws://{addr}{LIVE_WS_PATH}")
        .into_client_request()
        .expect("req");
    if let Some(bearer) = bearer {
        req.headers_mut().insert(
            http::header::AUTHORIZATION,
            format!("Bearer {bearer}").parse().expect("header"),
        );
    }
    req.headers_mut()
        .insert(PROTOCOL_MIN_HEADER, range.0.to_string().parse().unwrap());
    req.headers_mut()
        .insert(PROTOCOL_MAX_HEADER, range.1.to_string().parse().unwrap());
    req
}

/// The HTTP status a failed raw live upgrade answers.
async fn refusal_status(req: http::Request<()>) -> u16 {
    match tokio_tungstenite::connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => resp.status().as_u16(),
        other => panic!("expected an HTTP refusal, got {other:?}"),
    }
}

/// A worker session negotiated at `range`, past its Hello.
async fn worker_session(addr: SocketAddr, key: &str, range: (u16, u16)) -> Ws {
    let mut req = format!("ws://{addr}/v1/ws")
        .into_client_request()
        .expect("req");
    req.headers_mut().insert(
        http::header::AUTHORIZATION,
        format!("Bearer {key}").parse().expect("header"),
    );
    req.headers_mut()
        .insert(PROTOCOL_MIN_HEADER, range.0.to_string().parse().unwrap());
    req.headers_mut()
        .insert(PROTOCOL_MAX_HEADER, range.1.to_string().parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect");
    let hello = ws.next().await.expect("a frame").expect("ok");
    assert!(matches!(hello, Message::Text(_)), "the Hello frame");
    ws
}

async fn send_frame(ws: &mut Ws, frame: &ClientFrame) {
    let text = serde_json::to_string(frame).expect("frame json");
    ws.send(Message::Text(text.into())).await.expect("send");
}

fn delta(c: &Claimed, base_seq: i32, offset: u32, text: &str) -> LiveDelta {
    LiveDelta {
        run_id: c.run,
        step_id: c.step,
        base_seq,
        message_id: None,
        thought: false,
        offset,
        text: text.to_owned(),
    }
}

/// One request on a worker session and its answer.
async fn call(ws: &mut Ws, id: u64, op: WorkerRpc) -> RpcResult {
    send_frame(
        ws,
        &ClientFrame::Request {
            id,
            op: Box::new(op),
        },
    )
    .await;
    loop {
        let Message::Text(text) = ws.next().await.expect("a frame").expect("ok") else {
            continue;
        };
        if let ServerFrame::Response { id: got, result } =
            serde_json::from_str::<ServerFrame>(text.as_str()).expect("server frame")
            && got == id
        {
            return result;
        }
    }
}

/// The next relayed event of `sub`, within [`WAIT`].
async fn next_event(sub: &mut LiveConnection) -> LiveServerFrame {
    tokio::time::timeout(WAIT, sub.next_event())
        .await
        .expect("an event in time")
        .expect("the stream is open")
        .expect("a frame")
}

async fn expect_silence(sub: &mut LiveConnection) {
    let waited = tokio::time::timeout(Duration::from_millis(400), sub.next_event()).await;
    assert!(waited.is_err(), "nothing was relayed: {waited:?}");
}

#[tokio::test]
async fn a_valid_ticket_subscribes_and_gets_hello() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let mut sub = subscribe(&server, &store, box_id).await;
    assert_eq!(server.state.live.subscriber_count(), 1);
    // Nothing is relayed to a subscriber that has not asked for anything.
    expect_silence(&mut sub).await;
    drop(sub);
    server.stop().await;
}

#[tokio::test]
async fn a_replayed_ticket_is_refused() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let ticket = mint(&store, box_id, 60).await;
    let _first = connect_live(&server.url(), &ticket, WAIT)
        .await
        .expect("the first use");
    let second = connect_live(&server.url(), &ticket, WAIT).await;
    assert!(
        matches!(second, Err(LiveConnectError::Unauthorized)),
        "{second:?}"
    );
    server.stop().await;
}

#[tokio::test]
async fn an_unknown_ticket_and_no_header_are_refused() {
    let store = MemStore::demo();
    let server = Server::start(&store).await;
    let unknown = generate_live_ticket().expect("ticket");
    let refused = connect_live(&server.url(), &unknown, WAIT).await;
    assert!(
        matches!(refused, Err(LiveConnectError::Unauthorized)),
        "{refused:?}"
    );
    assert_eq!(
        refusal_status(live_request(server.addr, None, (1, 1))).await,
        401
    );
    // A malformed token is hashed like any other and is simply unknown.
    assert_eq!(
        refusal_status(live_request(server.addr, Some("not-a-ticket"), (1, 1))).await,
        401
    );
    assert_eq!(server.state.live.subscriber_count(), 0);
    server.stop().await;
}

#[tokio::test]
async fn an_expired_ticket_is_refused() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let ticket = mint(&store, box_id, 0).await;
    let refused = connect_live(&server.url(), &ticket, WAIT).await;
    assert!(
        matches!(refused, Err(LiveConnectError::Unauthorized)),
        "{refused:?}"
    );
    server.stop().await;
}

#[tokio::test]
async fn a_live_range_mismatch_is_426() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let ticket = mint(&store, box_id, 60).await;
    assert_eq!(
        refusal_status(live_request(server.addr, Some(ticket.as_str()), (2, 2))).await,
        426
    );
    // The mismatch is decided before the ticket is looked at: it still redeems.
    let mut sub = connect_live(&server.url(), &ticket, WAIT)
        .await
        .expect("the ticket was not spent by the 426");
    expect_silence(&mut sub).await;
    server.stop().await;
}

#[tokio::test]
async fn the_sixty_fifth_subscriber_is_503() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let mut held = Vec::new();
    for _ in 0..LIVE_MAX_SUBSCRIBERS {
        held.push(subscribe(&server, &store, box_id).await);
    }
    assert_eq!(server.state.live.subscriber_count(), LIVE_MAX_SUBSCRIBERS);
    let ticket = mint(&store, box_id, 60).await;
    let refused = connect_live(&server.url(), &ticket, WAIT).await;
    assert!(
        matches!(refused, Err(LiveConnectError::TooManySubscribers)),
        "{refused:?}"
    );
    assert_eq!(
        refusal_status(live_request(server.addr, Some(ticket.as_str()), (1, 1))).await,
        // The refused attempt above spent the ticket, so the answer is now 401: a ticket is
        // minted afresh for every connect attempt.
        401
    );
    // A slot frees when a subscriber goes away.
    drop(held.pop());
    let mut freed = false;
    for _ in 0..50 {
        if server.state.live.subscriber_count() < LIVE_MAX_SUBSCRIBERS {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(freed, "the dropped subscriber's slot is released");
    let _again = subscribe(&server, &store, box_id).await;
    drop(held);
    server.stop().await;
}

#[tokio::test]
async fn a_workers_delta_for_its_own_run_reaches_every_subscriber() {
    let store = MemStore::demo();
    let (box_id, key) = enrol(&store, "live-worker").await;
    let own = claimed_run(&store, box_id).await;
    let server = Server::start(&store).await;
    let viewer = store.boxes().await.expect("boxes")[0].row.id;
    let mut a = subscribe(&server, &store, viewer).await;
    let mut b = subscribe(&server, &store, viewer).await;
    let mut ws = worker_session(server.addr, &key, (1, 2)).await;

    let first = delta(&own, 7, 0, "hello ");
    let second = delta(&own, 7, 6, "world");
    send_frame(&mut ws, &ClientFrame::Live(first.clone())).await;
    for sub in [&mut a, &mut b] {
        assert_eq!(
            next_event(sub).await,
            LiveServerFrame::Event(LiveEvent::Delta(first.clone()))
        );
    }
    // The step is checked once; the next delta is relayed from the session's cache.
    send_frame(&mut ws, &ClientFrame::Live(second.clone())).await;
    for sub in [&mut a, &mut b] {
        assert_eq!(
            next_event(sub).await,
            LiveServerFrame::Event(LiveEvent::Delta(second.clone()))
        );
    }
    // A text over the cap is dropped, and the session stays up.
    let huge = "x".repeat(LIVE_DELTA_MAX_TEXT + 1);
    send_frame(&mut ws, &ClientFrame::Live(delta(&own, 7, 11, &huge))).await;
    assert!(matches!(
        call(&mut ws, 1, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    expect_silence(&mut a).await;
    server.stop().await;
}

#[tokio::test]
async fn a_delta_for_another_boxs_run_is_dropped_and_the_session_stays_up() {
    let store = MemStore::demo();
    let (box_id, key) = enrol(&store, "live-own").await;
    let (other_box, _) = enrol(&store, "live-other").await;
    let own = claimed_run(&store, box_id).await;
    let foreign = claimed_run(&store, other_box).await;
    let server = Server::start(&store).await;
    let viewer = store.boxes().await.expect("boxes")[0].row.id;
    let mut sub = subscribe(&server, &store, viewer).await;
    let mut ws = worker_session(server.addr, &key, (1, 2)).await;

    send_frame(
        &mut ws,
        &ClientFrame::Live(delta(&foreign, 1, 0, "not yours")),
    )
    .await;
    // The right step with another run's id is not the run the step belongs to either.
    let mut lying = delta(&own, 1, 0, "wrong run");
    lying.run_id = foreign.run;
    send_frame(&mut ws, &ClientFrame::Live(lying)).await;
    // The session still answers.
    assert!(matches!(
        call(&mut ws, 1, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    // Its own delta is the first thing a subscriber hears.
    let mine = delta(&own, 1, 0, "mine");
    send_frame(&mut ws, &ClientFrame::Live(mine.clone())).await;
    assert_eq!(
        next_event(&mut sub).await,
        LiveServerFrame::Event(LiveEvent::Delta(mine))
    );
    // So does an unknown step: nothing, and no close.
    let mut ghost = delta(&own, 1, 0, "ghost");
    ghost.step_id = StepId::new();
    send_frame(&mut ws, &ClientFrame::Live(ghost)).await;
    assert!(matches!(
        call(&mut ws, 2, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    expect_silence(&mut sub).await;
    server.stop().await;
}

#[tokio::test]
async fn a_v1_worker_session_is_unchanged() {
    let store = MemStore::demo();
    let (box_id, key) = enrol(&store, "live-v1").await;
    let own = claimed_run(&store, box_id).await;
    let server = Server::start(&store).await;
    let viewer = store.boxes().await.expect("boxes")[0].row.id;
    let mut sub = subscribe(&server, &store, viewer).await;
    let mut ws = worker_session(server.addr, &key, (1, 1)).await;
    assert!(matches!(
        call(&mut ws, 1, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    // A v1 session negotiated no Live frames: one that arrives anyway is dropped.
    send_frame(&mut ws, &ClientFrame::Live(delta(&own, 1, 0, "v1"))).await;
    assert!(matches!(
        call(&mut ws, 2, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    expect_silence(&mut sub).await;
    server.stop().await;
}

#[tokio::test]
async fn open_permission_publishes_a_notice_with_the_item() {
    let store = MemStore::demo();
    let (box_id, key) = enrol(&store, "live-perm").await;
    let own = claimed_run(&store, box_id).await;
    let server = Server::start(&store).await;
    let viewer = store.boxes().await.expect("boxes")[0].row.id;
    let mut sub = subscribe(&server, &store, viewer).await;
    // A v1 worker's permission is announced too (no worker change).
    let mut ws = worker_session(server.addr, &key, (1, 1)).await;
    let permission = PermissionId::new();
    let open = |id: PermissionId, request: &str, step: StepId| OpenPermission {
        id,
        run_id: own.run,
        run_step_id: step,
        session: RelaySessionId::new(),
        request_id: request.to_owned(),
        tool_call_id: None,
        summary: None,
        options: vec![],
        owner: own.owner,
    };
    let result = call(
        &mut ws,
        1,
        WorkerRpc::OpenPermission {
            open: open(permission, "req-1", own.step),
        },
    )
    .await;
    assert!(matches!(result, RpcResult::Ok(_)), "{result:?}");
    assert_eq!(
        next_event(&mut sub).await,
        LiveServerFrame::Event(LiveEvent::Permission(LivePermission {
            run_id: own.run,
            step_id: own.step,
            item_id: Some(own.item),
            permission_id: permission,
        }))
    );
    // A refused open announces nothing.
    let refused = call(
        &mut ws,
        2,
        WorkerRpc::OpenPermission {
            open: open(PermissionId::new(), "req-2", StepId::new()),
        },
    )
    .await;
    assert!(matches!(refused, RpcResult::Err(_)), "{refused:?}");
    expect_silence(&mut sub).await;
    server.stop().await;
}

#[tokio::test]
async fn a_subscriber_that_never_reads_lags_and_never_slows_the_worker() {
    let store = MemStore::demo();
    let (box_id, key) = enrol(&store, "live-lag").await;
    let own = claimed_run(&store, box_id).await;
    let server = Server::start(&store).await;
    let viewer = store.boxes().await.expect("boxes")[0].row.id;
    let mut sub = subscribe(&server, &store, viewer).await;
    let mut ws = worker_session(server.addr, &key, (1, 2)).await;
    let first = delta(&own, 1, 0, "first");
    send_frame(&mut ws, &ClientFrame::Live(first.clone())).await;
    assert_eq!(
        next_event(&mut sub).await,
        LiveServerFrame::Event(LiveEvent::Delta(first))
    );

    // Publishing never awaits: this loop has no await, so the subscriber's session cannot run
    // while it does, and the hub overflows its capacity by exactly ten.
    let started = Instant::now();
    for n in 0..LIVE_HUB_CAPACITY + 10 {
        server
            .state
            .live
            .publish(LiveEvent::Delta(delta(&own, 2, 0, &format!("burst {n}"))));
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    let asked = Instant::now();
    assert!(matches!(
        call(&mut ws, 1, WorkerRpc::BoxInfo).await,
        RpcResult::Ok(_)
    ));
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the worker is not back-pressured"
    );

    assert_eq!(
        next_event(&mut sub).await,
        LiveServerFrame::Lagged { missed: 10 }
    );
    // Then the newest LIVE_HUB_CAPACITY events, in order.
    for n in 10..LIVE_HUB_CAPACITY + 10 {
        let LiveServerFrame::Event(LiveEvent::Delta(got)) = next_event(&mut sub).await else {
            panic!("a delta");
        };
        assert_eq!(got.text, format!("burst {n}"));
    }
    server.stop().await;
}

#[tokio::test]
async fn shutdown_closes_live_sessions() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let mut sub = subscribe(&server, &store, box_id).await;
    server.shutdown.cancel();
    let closed = tokio::time::timeout(WAIT, sub.next_event())
        .await
        .expect("the session ends");
    assert!(closed.is_none(), "{closed:?}");
    server.task.await.expect("server task");
}

/// A raw subscriber past its Hello: it reads and writes frames by hand, so the test controls
/// exactly what the server hears from it.
async fn raw_subscriber(server: &Server, store: &MemStore, box_id: BoxId) -> Ws {
    let ticket = mint(store, box_id, 60).await;
    let (mut ws, _) =
        tokio_tungstenite::connect_async(live_request(server.addr, Some(ticket.as_str()), (1, 1)))
            .await
            .expect("connect");
    let hello = ws.next().await.expect("a frame").expect("ok");
    assert!(matches!(hello, Message::Text(_)), "the Hello frame");
    ws
}

async fn subscribers_settle_at(server: &Server, want: usize, within: Duration) -> bool {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if server.state.live.subscriber_count() == want {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.state.live.subscriber_count() == want
}

#[tokio::test]
async fn a_silent_subscriber_is_dropped_and_its_slot_freed() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let idle = Duration::from_millis(300);
    let server = Server::start_with(&store, LiveHub::new().with_idle_limit(idle)).await;
    // Neither of these ever reads again after the Hello; only the second one writes.
    let _silent = raw_subscriber(&server, &store, box_id).await;
    let mut talking = raw_subscriber(&server, &store, box_id).await;
    assert_eq!(server.state.live.subscriber_count(), 2);

    // The talker pings well inside the limit for more than twice the limit.
    let until = Instant::now() + idle * 3;
    let mut seq = 0_u64;
    while Instant::now() < until {
        let ping = format!(r#"{{"Ping":{{"seq":{seq}}}}}"#);
        talking
            .send(Message::Text(ping.into()))
            .await
            .expect("ping");
        seq += 1;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    assert!(
        subscribers_settle_at(&server, 1, WAIT).await,
        "the silent subscriber's slot is freed, the talking one keeps its own"
    );
    drop(talking);
    assert!(subscribers_settle_at(&server, 0, WAIT).await);
    server.stop().await;
}

#[tokio::test]
async fn the_server_answers_a_subscriber_ping_with_a_pong() {
    let store = MemStore::demo();
    let box_id = store.boxes().await.expect("boxes")[0].row.id;
    let server = Server::start(&store).await;
    let mut ws = raw_subscriber(&server, &store, box_id).await;
    ws.send(Message::Text(r#"{"Ping":{"seq":7}}"#.into()))
        .await
        .expect("ping");
    let answer = tokio::time::timeout(WAIT, async {
        loop {
            let Message::Text(text) = ws.next().await.expect("a frame").expect("ok") else {
                continue;
            };
            return serde_json::from_str::<LiveServerFrame>(text.as_str()).expect("live frame");
        }
    })
    .await
    .expect("an answer in time");
    assert_eq!(answer, LiveServerFrame::Pong { seq: 7 });
    server.stop().await;
}
