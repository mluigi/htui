//! End-to-end tests for [`RemoteWorkerStore`] over `ws://` and `wss://`, disconnect event
//! buffering and FIFO replay, lease self-fencing (`htui_orch::recover::heartbeat`), active
//! revocation, and buffer capacity limits (MOD-47 M2).
#![cfg(feature = "test-support")]

use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use htui_core::model::ids::{PermissionId, RelaySessionId};
use htui_core::model::{
    BoxId, BoxProbe, Claim, EnrolWorkerRequest, EnrolmentTokenId, EventKind, EventRole, Executor,
    GraphSnapshot, ItemFilter, NewEnrolmentToken, NewRun, NewRunStep, OpenPermission, OsFamily,
    RelayOption, RelayOptionKind, RunCommandStatus, RunId, RunMode, Scope, SessionEvent, StepId,
    StepOutcome, StepRole, WorkerCredentialId,
};
use htui_core::store::{
    BoxHeartbeat, MemStore, RecorderStore, RelayStore, ServerStore, StepFence, StoreError,
    WorkerHost, WorkerStore, WriteStore,
};
use htui_orch::recover::{Heartbeat, LeaseTimes, heartbeat};
use htui_server::{
    RemoteWorkerConfig, RemoteWorkerStore, ServerState, generate_enrolment_token,
    generate_worker_key, load_tls_acceptor, router, serve, sha256_hex,
};
use serde_json::json;
use tokio::net::TcpListener;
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
