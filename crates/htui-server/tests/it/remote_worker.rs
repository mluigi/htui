//! End-to-end tests for [`RemoteWorkerStore`] over `ws://` and `wss://`, disconnect event
//! buffering and FIFO replay, lease self-fencing (`htui_orch::recover::heartbeat`), active
//! revocation, and buffer capacity limits (MOD-47 M2).
#![cfg(feature = "test-support")]

use std::net::SocketAddr;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::ids::{PermissionId, RelaySessionId};
use htui_core::model::{
    BoxId, BoxProbe, Claim, EnrolWorkerRequest, EnrolmentTokenId, EventKind, EventRole, Executor,
    GraphSnapshot, ItemFilter, LiveDelta, LiveTicketId, NewEnrolmentToken, NewLiveTicket, NewRun,
    NewRunStep, OpenPermission, OsFamily, RelayOption, RelayOptionKind, RunCommandStatus, RunId,
    RunMode, Scope, SessionEvent, StepId, StepOutcome, StepRole, UserId, WorkerCredentialId,
};
use htui_core::store::{
    BoxHeartbeat, LiveTicketStore, MemStore, RecorderStore, RelayStore, ServerStore, StepFence,
    StoreError, WorkerHost, WorkerStore, WriteStore,
};
use htui_orch::recover::{Heartbeat, LeaseTimes, heartbeat};
use htui_server::{
    ClientFrame, HelloPayload, LiveConnection, LiveEvent, RemoteWorkerConfig, RemoteWorkerStore,
    RpcResult, ServerFrame, ServerState, connect_live, generate_enrolment_token,
    generate_live_ticket, generate_worker_key, load_tls_acceptor, router, serve, sha256_hex,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{Notify, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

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

async fn enrol_worker(store: &MemStore, hostname: &str) -> (BoxId, WorkerCredentialId, String) {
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
    let enrolled = store
        .redeem_enrolment_token(enrol_req(
            sha256_hex(&raw_token),
            sha256_hex(&raw_key),
            hostname,
        ))
        .await
        .expect("redeem");
    (enrolled.box_id, enrolled.credential_id, (*raw_key).clone())
}

async fn spawn_server_on(
    listener: TcpListener,
    state: ServerState<MemStore>,
    tls_cert_key: Option<(&std::path::Path, &std::path::Path)>,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let tls = tls_cert_key.map(|(cert, key)| load_tls_acceptor(cert, key).expect("tls"));
    let shutdown = CancellationToken::new();
    let app = router(state.with_shutdown(shutdown.clone()));
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            serve(listener, tls, app, shutdown).await.expect("serve");
        }
    });
    (shutdown, task)
}

async fn prepare_run_and_step(store: &MemStore, box_id: BoxId) -> (RunId, StepId) {
    let default_box = store.boxes().await.unwrap()[0].row.clone();
    store
        .record_box_probe(&BoxProbe {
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
        })
        .await
        .expect("probe enrolled box");
    let user_id = WorkerHost::box_row(store, box_id)
        .await
        .unwrap()
        .unwrap()
        .user_id;
    let ws_summary = store
        .workspaces()
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("ws");
    let project_id = ws_summary.projects[0].project_id;
    let scope = Scope {
        workspace_id: ws_summary.workspace_id,
        project_ids: vec![project_id],
    };
    let items = WorkerStore::items(store, &scope, &ItemFilter::default())
        .await
        .unwrap();
    let mut snapshot = None;
    let mut free_item = None;
    for candidate in &items {
        let runs = WorkerStore::runs(store, candidate.id).await.unwrap();
        if snapshot.is_none()
            && let Some(summary) = runs.first()
            && let Some(full) = WorkerStore::run(store, summary.id).await.unwrap()
            && let Some(raw_snap) = full.graph_snapshot
        {
            snapshot = Some(serde_json::from_value::<GraphSnapshot>(raw_snap).unwrap());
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
    .unwrap();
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
    .unwrap();
    (run_id, step_id)
}

fn event(step_id: StepId, seq: i32, text: &str) -> SessionEvent {
    SessionEvent {
        run_step_id: step_id,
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

#[tokio::test]
async fn remote_store_round_trips_ws_and_wss_tls() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "remote-ws").await;
    let (run_id, step_id) = prepare_run_and_step(&store, box_id).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown, task) = spawn_server_on(listener, ServerState::new(store.clone()), None).await;

    let remote = RemoteWorkerStore::connect(RemoteWorkerConfig::new(
        Url::parse(&format!("http://{addr}")).unwrap(),
        key.clone().into(),
    ))
    .await
    .expect("remote connect");
    assert_eq!(remote.box_id(), box_id);
    assert!(remote.is_connected());

    let info = remote.box_info().await.unwrap().expect("box_info");
    assert_eq!(info.box_id, box_id);
    let user_id = remote.this_user().await.unwrap();
    assert!(
        BoxHeartbeat::touch_box(&remote, &Executor::Worker)
            .await
            .unwrap()
    );

    let queued = remote.queued_runs_on_box(box_id).await.unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].0, run_id);

    let owner = Uuid::new_v4();
    let claim = remote
        .claim_run(
            run_id,
            box_id,
            owner,
            Utc::now(),
            ChronoDuration::seconds(60),
        )
        .await
        .unwrap();
    assert_eq!(claim, Claim::Admitted);
    assert!(
        remote
            .refresh_lease(run_id, owner, ChronoDuration::seconds(60))
            .await
            .unwrap()
    );

    let ev0 = event(step_id, 0, "first");
    assert_eq!(
        remote
            .append_events(StepFence::Lease(owner), std::slice::from_ref(&ev0))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        remote
            .append_events(StepFence::Lease(owner), &[ev0])
            .await
            .unwrap(),
        0
    );

    // Permission relay round-trip
    let perm_id = PermissionId::new();
    let returned_id = remote
        .open_permission(OpenPermission {
            id: perm_id,
            run_id,
            run_step_id: step_id,
            session: RelaySessionId::new(),
            request_id: "req-1".to_owned(),
            tool_call_id: None,
            summary: Some("allow read?".to_owned()),
            options: vec![RelayOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: RelayOptionKind::AllowOnce,
            }],
            owner,
        })
        .await
        .unwrap();
    assert_eq!(returned_id, perm_id);
    let perm = remote.permission(perm_id).await.unwrap().expect("perm");
    assert_eq!(perm.run_id, run_id);
    assert!(
        remote
            .apply_permission(perm_id, owner)
            .await
            .unwrap()
            .is_none()
    );

    // Commands round-trip: request_cancel -> pending_commands -> resolve_command -> NotFound on missing.
    let cancel_res = remote
        .request_cancel(run_id, user_id, box_id)
        .await
        .unwrap();
    let cmd_id = match cancel_res {
        htui_core::model::CancelRequest::Inserted(id)
        | htui_core::model::CancelRequest::AlreadyPending(id) => id,
    };
    let cmds = remote.pending_commands(owner, box_id).await.unwrap();
    assert!(cmds.iter().any(|c| c.id == cmd_id));
    assert!(
        remote
            .resolve_command(cmd_id, RunCommandStatus::Refused, Some("test".to_owned()))
            .await
            .unwrap()
    );
    let missing_err = remote
        .resolve_command(
            htui_core::model::ids::RunCommandId::new(),
            RunCommandStatus::Refused,
            None,
        )
        .await
        .expect_err("unknown run_command returns NotFound");
    assert!(matches!(
        missing_err,
        StoreError::NotFound {
            entity: "run_command",
            ..
        }
    ));

    remote.close();
    shutdown.cancel();
    task.await.unwrap();

    // Now verify real wss:// over ephemeral TLS + custom CA cert.
    let dir = tempfile::tempdir().unwrap();
    let ca_key_path = dir.path().join("ca.key");
    let ca_cert_path = dir.path().join("ca.pem");
    let csr_path = dir.path().join("server.csr");
    let ext_path = dir.path().join("server.ext");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    let ca_status = match Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            ca_key_path.to_str().unwrap(),
            "-out",
            ca_cert_path.to_str().unwrap(),
            "-days",
            "1",
            "-subj",
            "/CN=htui-remote-ca",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])
        .status()
    {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("openssl failed: {err}"),
    };
    assert!(ca_status.success());
    assert!(
        Command::new("openssl")
            .args([
                "req",
                "-new",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
                key_path.to_str().unwrap(),
                "-out",
                csr_path.to_str().unwrap(),
                "-subj",
                "/CN=localhost",
            ])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        &ext_path,
        "basicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature,keyEncipherment\n\
         extendedKeyUsage=serverAuth\n\
         subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .unwrap();
    assert!(
        Command::new("openssl")
            .args([
                "x509",
                "-req",
                "-in",
                csr_path.to_str().unwrap(),
                "-CA",
                ca_cert_path.to_str().unwrap(),
                "-CAkey",
                ca_key_path.to_str().unwrap(),
                "-CAcreateserial",
                "-out",
                cert_path.to_str().unwrap(),
                "-days",
                "1",
                "-extfile",
                ext_path.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let tls_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();
    let (tls_shutdown, tls_task) = spawn_server_on(
        tls_listener,
        ServerState::new(store),
        Some((&cert_path, &key_path)),
    )
    .await;

    let mut cfg = RemoteWorkerConfig::new(
        Url::parse(&format!("https://127.0.0.1:{}", tls_addr.port())).unwrap(),
        key.into(),
    );
    cfg.ca_cert = Some(ca_cert_path);
    let tls_remote = RemoteWorkerStore::connect(cfg)
        .await
        .expect("wss connect with custom CA");
    assert_eq!(tls_remote.box_info().await.unwrap().unwrap().box_id, box_id);
    tls_remote.close();
    tls_shutdown.cancel();
    tls_task.await.unwrap();
}

#[tokio::test]
async fn disconnect_buffers_events_in_memory_and_replays_fifo_on_reconnect() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "buf-worker").await;
    let (_run_id, step_id) = prepare_run_and_step(&store, box_id).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let (shutdown1, task1) = spawn_server_on(listener, ServerState::new(store.clone()), None).await;

    let mut cfg =
        RemoteWorkerConfig::new(Url::parse(&format!("http://{addr}")).unwrap(), key.into());
    cfg.reconnect_base = Duration::from_millis(30);
    cfg.reconnect_max = Duration::from_millis(80);
    let remote = RemoteWorkerStore::connect(cfg).await.expect("connect");

    // Append seq 0 while connected.
    assert_eq!(
        remote
            .append_events(StepFence::Unleased, &[event(step_id, 0, "online-0")])
            .await
            .unwrap(),
        1
    );

    // Take server offline mid-step.
    shutdown1.cancel();
    task1.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while remote.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("client notices disconnect");

    // Appends while disconnected buffer in memory cleanly without blocking or disk spool.
    assert_eq!(
        remote
            .append_events(StepFence::Unleased, &[event(step_id, 1, "buf-1")])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        remote
            .append_events(StepFence::Unleased, &[event(step_id, 2, "buf-2")])
            .await
            .unwrap(),
        1
    );
    assert_eq!(remote.buffered_event_count(), 2);

    // Restart server on the exact same port.
    let wake = remote.wake_notify();
    let notified = wake.notified();
    let listener2 = TcpListener::bind(addr).await.unwrap();
    let (shutdown2, task2) =
        spawn_server_on(listener2, ServerState::new(store.clone()), None).await;

    tokio::time::timeout(Duration::from_secs(3), notified)
        .await
        .expect("reconnect wake");

    // `finish_step` drains buffered batches FIFO before settling the step.
    remote
        .finish_step(
            StepFence::Unleased,
            step_id,
            StepOutcome {
                exit_code: Some(0),
                finished_at: Utc::now(),
                ..StepOutcome::default()
            },
        )
        .await
        .expect("finish_step succeeds after drain");

    assert_eq!(remote.buffered_event_count(), 0);
    let stored = store.step_events(step_id).await.unwrap().expect("events");
    let seqs: Vec<i32> = stored.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![0, 1, 2]);

    remote.close();
    shutdown2.cancel();
    task2.await.unwrap();
}

#[tokio::test]
async fn long_disconnect_causes_heartbeat_to_self_fence_before_ttl() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "fence-worker").await;
    let (run_id, _step_id) = prepare_run_and_step(&store, box_id).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown, task) = spawn_server_on(listener, ServerState::new(store.clone()), None).await;

    let remote = RemoteWorkerStore::connect(RemoteWorkerConfig::new(
        Url::parse(&format!("http://{addr}")).unwrap(),
        key.into(),
    ))
    .await
    .expect("connect");

    let owner = Uuid::new_v4();
    let times = LeaseTimes {
        ttl: ChronoDuration::milliseconds(300),
        refresh: Duration::from_millis(80),
    };
    let written = tokio::time::Instant::now();
    assert_eq!(
        remote
            .claim_run(run_id, box_id, owner, Utc::now(), times.ttl)
            .await
            .unwrap(),
        Claim::Admitted
    );

    // Bring server down; refresh_lease MUST NOT buffer and MUST return StoreError::Unreachable
    // so `heartbeat` returns `Heartbeat::Expired` before the 300ms TTL lapses.
    shutdown.cancel();
    task.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while remote.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let verdict = tokio::time::timeout(
        Duration::from_secs(2),
        heartbeat(
            |ttl| {
                let remote = remote.clone();
                async move { remote.refresh_lease(run_id, owner, ttl).await }
            },
            written,
            times,
        ),
    )
    .await
    .expect("heartbeat must self-fence rapidly");
    assert_eq!(verdict, Heartbeat::Expired);
    remote.close();
}

#[tokio::test]
async fn active_revocation_stops_reconnect_and_buffer_cap_fails_fast() {
    let store = MemStore::demo();
    let (box_id, cred_id, key) = enrol_worker(&store, "cap-revoke-worker").await;
    let (_run_id, step_id) = prepare_run_and_step(&store, box_id).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state =
        ServerState::new(store.clone()).with_revocation_check_interval(Duration::from_millis(30));
    let (shutdown, task) = spawn_server_on(listener, state, None).await;

    let mut cfg = RemoteWorkerConfig::new(
        Url::parse(&format!("http://{addr}")).unwrap(),
        key.clone().into(),
    );
    cfg.max_buffered_events = 2;
    cfg.reconnect_base = Duration::from_millis(30);
    let remote = RemoteWorkerStore::connect(cfg).await.expect("connect");

    // 1. Revoke while connected -> revoked_token fires permanently and stops reconnect.
    assert!(store.revoke_worker_credential(cred_id).await.unwrap());
    tokio::time::timeout(Duration::from_secs(2), remote.revoked_token().cancelled())
        .await
        .expect("revoked_token cancels");
    assert!(!remote.is_connected());
    let err = remote
        .append_events(StepFence::Unleased, &[event(step_id, 0, "after-revoke")])
        .await
        .expect_err("append after revocation fails");
    assert!(matches!(err, StoreError::Unreachable(_)));
    remote.close();
    shutdown.cancel();
    task.await.unwrap();

    // 2. Fresh store/credential testing the 2-event buffer cap while disconnected.
    let store2 = MemStore::demo();
    let (box_id2, _, key2) = enrol_worker(&store2, "cap-only-worker").await;
    let (_run2, step2) = prepare_run_and_step(&store2, box_id2).await;
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let (shutdown2, task2) = spawn_server_on(listener2, ServerState::new(store2), None).await;

    let mut cfg2 =
        RemoteWorkerConfig::new(Url::parse(&format!("http://{addr2}")).unwrap(), key2.into());
    cfg2.max_buffered_events = 2;
    let remote2 = RemoteWorkerStore::connect(cfg2).await.expect("connect 2");

    shutdown2.cancel();
    task2.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while remote2.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    assert_eq!(
        remote2
            .append_events(
                StepFence::Unleased,
                &[event(step2, 0, "a"), event(step2, 1, "b")]
            )
            .await
            .unwrap(),
        2
    );
    let cap_err = remote2
        .append_events(StepFence::Unleased, &[event(step2, 2, "overflow")])
        .await
        .expect_err("overflow past cap must return Unreachable");
    assert!(matches!(cap_err, StoreError::Unreachable(_)));
    remote2.close();
}

// ---- MOD-47 M4 T5b: the worker's live delta pump -------------------------------------------

/// A run claimed by `box_id` with one step: the shape the server's ownership check accepts.
async fn claimed_step(store: &MemStore, box_id: BoxId) -> (RunId, StepId) {
    let (run, step) = prepare_run_and_step(store, box_id).await;
    assert_eq!(
        WriteStore::claim_run(
            store,
            run,
            box_id,
            Uuid::now_v7(),
            Utc::now(),
            ChronoDuration::seconds(600)
        )
        .await
        .expect("claim"),
        Claim::Admitted
    );
    (run, step)
}

fn live_delta(run: RunId, step: StepId, base_seq: i32, offset: u32, text: &str) -> LiveDelta {
    LiveDelta {
        run_id: run,
        step_id: step,
        base_seq,
        message_id: None,
        thought: false,
        offset,
        text: text.to_owned(),
    }
}

/// An in-process view of a server's hub plus one real subscriber session, which the hub needs
/// before it publishes anything.
struct Viewer {
    events: broadcast::Receiver<Arc<LiveEvent>>,
    _session: LiveConnection,
}

async fn viewer(store: &MemStore, state: &ServerState<MemStore>, addr: SocketAddr) -> Viewer {
    let events = state.live.subscribe();
    let ticket = generate_live_ticket().expect("ticket");
    store
        .mint_live_ticket(NewLiveTicket {
            id: LiveTicketId::new(),
            ticket_hash: ticket.hash(),
            box_id: store.boxes().await.expect("boxes")[0].row.id,
            ttl_seconds: 60,
        })
        .await
        .expect("mint");
    let url = Url::parse(&format!("http://{addr}")).expect("url");
    let session = connect_live(&url, &ticket, Duration::from_secs(5))
        .await
        .expect("subscribe");
    Viewer {
        events,
        _session: session,
    }
}

/// Every delta the hub carries within `window`.
async fn deltas_within(
    events: &mut broadcast::Receiver<Arc<LiveEvent>>,
    window: Duration,
) -> Vec<LiveDelta> {
    let mut out = Vec::new();
    let end = tokio::time::Instant::now() + window;
    while let Ok(Ok(event)) = tokio::time::timeout_at(end, events.recv()).await {
        if let LiveEvent::Delta(delta) = &*event {
            out.push(delta.clone());
        }
    }
    out
}

fn worker_config(addr: SocketAddr, key: String) -> RemoteWorkerConfig {
    let mut cfg =
        RemoteWorkerConfig::new(Url::parse(&format!("http://{addr}")).unwrap(), key.into());
    cfg.reconnect_base = Duration::from_millis(30);
    cfg.reconnect_max = Duration::from_millis(80);
    cfg
}

async fn wait_disconnected(remote: &RemoteWorkerStore) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while remote.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("client notices disconnect");
}

/// What a fake worker endpoint saw.
#[derive(Default)]
struct Seen {
    live: usize,
    requests: usize,
    /// Live frames that arrived after the first request frame.
    live_after_request: usize,
}

/// A bare WebSocket endpoint that greets with `protocol_version`, answers every request `true`
/// and counts what it receives. With `hold` it reads nothing until the notify fires.
fn spawn_spy(
    listener: TcpListener,
    protocol_version: u16,
    hold: Option<Arc<Notify>>,
) -> (Arc<Mutex<Seen>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let task = tokio::spawn({
        let seen = seen.clone();
        async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                let hello = ServerFrame::Hello(HelloPayload {
                    protocol_version,
                    server_id: "spy".to_owned(),
                    box_id: BoxId::new(),
                    user_id: UserId::new(),
                    hostname: "spy".to_owned(),
                    credential_id: WorkerCredentialId::new(),
                });
                let hello = serde_json::to_string(&hello).unwrap();
                if ws.send(Message::Text(hello.into())).await.is_err() {
                    continue;
                }
                if let Some(hold) = &hold {
                    hold.notified().await;
                }
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else { continue };
                    match serde_json::from_str::<ClientFrame>(text.as_str()) {
                        Ok(ClientFrame::Live(_)) => {
                            let mut seen = seen.lock().unwrap();
                            seen.live += 1;
                            if seen.requests > 0 {
                                seen.live_after_request += 1;
                            }
                        }
                        Ok(ClientFrame::Request { id, .. }) => {
                            seen.lock().unwrap().requests += 1;
                            let reply = ServerFrame::Response {
                                id,
                                result: RpcResult::Ok(json!(true)),
                            };
                            let reply = serde_json::to_string(&reply).unwrap();
                            if ws.send(Message::Text(reply.into())).await.is_err() {
                                break;
                            }
                        }
                        Ok(ClientFrame::Ping { seq }) => {
                            let pong = serde_json::to_string(&ServerFrame::Pong { seq }).unwrap();
                            if ws.send(Message::Text(pong.into())).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    });
    (seen, task)
}

#[tokio::test]
async fn deltas_offered_to_the_sink_reach_the_hub_coalesced() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "live-pump").await;
    let (run, step) = claimed_step(&store, box_id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ServerState::new(store.clone());
    let mut watch = viewer_after(&store, &state, listener, addr).await;
    let remote = RemoteWorkerStore::connect(worker_config(addr, key))
        .await
        .expect("connect");
    assert_eq!(remote.protocol_version(), 2);
    let sink = remote
        .live_sink()
        .expect("a remote worker store has a live sink");

    let mut expected = String::new();
    for i in 0..50_u32 {
        let piece = format!("{i:02}");
        sink.offer(live_delta(
            run,
            step,
            3,
            u32::try_from(expected.len()).unwrap(),
            &piece,
        ));
        expected.push_str(&piece);
    }
    let got = deltas_within(&mut watch.viewer.events, Duration::from_millis(700)).await;
    assert!(
        (1..=2).contains(&got.len()),
        "50 offers inside one pump interval coalesce, got {} events",
        got.len()
    );
    let mut joined = String::new();
    for delta in &got {
        assert_eq!(
            (delta.run_id, delta.step_id, delta.base_seq),
            (run, step, 3)
        );
        assert_eq!(delta.offset as usize, joined.len(), "contiguous offsets");
        joined.push_str(&delta.text);
    }
    assert_eq!(joined, expected);
    remote.close();
    watch.stop().await;
}

/// A running server plus its viewer.
struct Watch {
    viewer: Viewer,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl Watch {
    async fn stop(self) {
        drop(self.viewer);
        self.shutdown.cancel();
        self.task.await.unwrap();
    }
}

/// Serves `state` on `listener` and attaches a viewer to it.
async fn viewer_after(
    store: &MemStore,
    state: &ServerState<MemStore>,
    listener: TcpListener,
    addr: SocketAddr,
) -> Watch {
    let (shutdown, task) = spawn_server_on(listener, state.clone(), None).await;
    let viewer = viewer(store, state, addr).await;
    Watch {
        viewer,
        shutdown,
        task,
    }
}

#[tokio::test]
async fn a_v1_server_gets_no_live_frame_and_the_session_stays_up() {
    // A real server limited to v1: the offers go nowhere and every RPC still answers.
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "live-v1").await;
    let (run, step) = claimed_step(&store, box_id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ServerState::new(store.clone()).with_protocol_range(1, 1);
    let mut watch = viewer_after(&store, &state, listener, addr).await;
    let remote = RemoteWorkerStore::connect(worker_config(addr, key.clone()))
        .await
        .expect("connect");
    assert_eq!(remote.protocol_version(), 1);
    let sink = remote.live_sink().expect("sink");
    for i in 0..5_u32 {
        sink.offer(live_delta(run, step, 1, i, "x"));
    }
    assert!(
        deltas_within(&mut watch.viewer.events, Duration::from_millis(400))
            .await
            .is_empty()
    );
    BoxHeartbeat::touch_box(&remote, &Executor::Worker)
        .await
        .expect("an RPC still answers");
    assert!(remote.is_connected());
    assert_eq!(
        remote.reconnect_count(),
        0,
        "the server never closed the session"
    );
    remote.close();
    watch.stop().await;

    // The same against a bare endpoint that counts frames: none is a Live frame.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (seen, spy) = spawn_spy(listener, 1, None);
    let remote = RemoteWorkerStore::connect(worker_config(addr, key))
        .await
        .expect("connect spy");
    let sink = remote.live_sink().expect("sink");
    for i in 0..5_u32 {
        sink.offer(live_delta(run, step, 1, i, "x"));
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    BoxHeartbeat::touch_box(&remote, &Executor::Worker)
        .await
        .expect("an RPC still answers");
    assert_eq!(
        seen.lock().unwrap().live,
        0,
        "a v1 session sends no Live frame"
    );
    assert_eq!(seen.lock().unwrap().requests, 1);
    remote.close();
    spy.abort();
}

#[tokio::test]
async fn offers_while_disconnected_are_dropped_not_buffered() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "live-offline").await;
    let (run, step) = claimed_step(&store, box_id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ServerState::new(store.clone());
    let watch = viewer_after(&store, &state, listener, addr).await;
    let remote = RemoteWorkerStore::connect(worker_config(addr, key))
        .await
        .expect("connect");
    let sink = remote.live_sink().expect("sink");

    watch.stop().await;
    wait_disconnected(&remote).await;
    for i in 0..10_u32 {
        sink.offer(live_delta(run, step, 5, i, "x"));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        remote.buffered_event_count(),
        0,
        "a delta is never an event"
    );

    let wake = remote.wake_notify();
    let notified = wake.notified();
    let listener = TcpListener::bind(addr).await.unwrap();
    let state = ServerState::new(store.clone());
    let mut watch = viewer_after(&store, &state, listener, addr).await;
    tokio::time::timeout(Duration::from_secs(3), notified)
        .await
        .expect("reconnect wake");
    assert!(
        deltas_within(&mut watch.viewer.events, Duration::from_millis(500))
            .await
            .is_empty(),
        "nothing offered offline is replayed"
    );
    assert_eq!(remote.buffered_event_count(), 0);
    // The link carries live text again.
    sink.offer(live_delta(run, step, 6, 0, "back"));
    let got = deltas_within(&mut watch.viewer.events, Duration::from_millis(700)).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].text, "back");
    remote.close();
    watch.stop().await;
}

#[tokio::test]
async fn the_negotiated_version_follows_a_reconnect() {
    let store = MemStore::demo();
    let (box_id, _, key) = enrol_worker(&store, "live-renegotiate").await;
    let (run, step) = claimed_step(&store, box_id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ServerState::new(store.clone());
    let mut watch = viewer_after(&store, &state, listener, addr).await;
    let remote = RemoteWorkerStore::connect(worker_config(addr, key))
        .await
        .expect("connect");
    let sink = remote.live_sink().expect("sink");
    sink.offer(live_delta(run, step, 1, 0, "v2"));
    let got = deltas_within(&mut watch.viewer.events, Duration::from_millis(700)).await;
    assert_eq!(got.len(), 1, "the v2 server relays");

    // A v1 endpoint takes the port: the client renegotiates and sends no Live frame to it.
    watch.stop().await;
    wait_disconnected(&remote).await;
    let wake = remote.wake_notify();
    let notified = wake.notified();
    let listener = TcpListener::bind(addr).await.unwrap();
    let (seen, spy) = spawn_spy(listener, 1, None);
    tokio::time::timeout(Duration::from_secs(3), notified)
        .await
        .expect("reconnect wake");
    for i in 0..5_u32 {
        sink.offer(live_delta(run, step, 2, i, "x"));
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    BoxHeartbeat::touch_box(&remote, &Executor::Worker)
        .await
        .expect("an RPC answers on the v1 session");
    assert_eq!(
        seen.lock().unwrap().live,
        0,
        "no Live frame after the downgrade"
    );
    assert!(remote.is_connected());
    remote.close();
    spy.abort();
}

#[tokio::test]
async fn a_full_outbound_queue_drops_deltas_not_rpcs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hold = Arc::new(Notify::new());
    let (seen, spy) = spawn_spy(listener, 2, Some(hold.clone()));
    let remote = RemoteWorkerStore::connect(worker_config(addr, "htui_wk_spy".to_owned()))
        .await
        .expect("connect");
    let sink = remote.live_sink().expect("sink");

    // The endpoint reads nothing: the socket buffers fill, then the 256-frame outbound queue.
    let text = "y".repeat(60 * 1024);
    let rounds = 4;
    for _ in 0..rounds {
        for _ in 0..256 {
            sink.offer(live_delta(RunId::new(), StepId::new(), 1, 0, &text));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let rpc = tokio::spawn({
        let remote = remote.clone();
        async move { BoxHeartbeat::touch_box(&remote, &Executor::Worker).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    hold.notify_one();
    let touched = tokio::time::timeout(Duration::from_secs(20), rpc)
        .await
        .expect("the RPC is not starved")
        .expect("join");
    assert!(touched.expect("the RPC was queued, not dropped"));
    let (live, after_request) = {
        let seen = seen.lock().unwrap();
        (seen.live, seen.live_after_request)
    };
    assert!(live > 0, "deltas reached the endpoint before the stall");
    assert!(
        after_request > 0,
        "the RPC overtook the deltas still queued: it is never behind a delta"
    );
    assert!(
        live < rounds * 256,
        "a full queue dropped some deltas: {live} of {}",
        rounds * 256
    );
    assert!(remote.is_connected());
    assert_eq!(remote.reconnect_count(), 0);
    remote.close();
    spy.abort();
}
