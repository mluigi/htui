//! WebSocket protocol, `N-1` negotiation, TLS upgrade, box-scoping, idempotent replay,
//! active-session revocation (`4401`), and `SessionRegistry::broadcast_wake` tests (MOD-47 M2).
#![cfg(feature = "test-support")]

use std::fs::File;
use std::io::BufReader;
use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::{SinkExt as _, StreamExt as _};
use http::Request;
use htui_core::model::{
    BoxId, EnrolWorkerRequest, EnrolmentTokenId, EventKind, EventRole, Executor, GraphSnapshot,
    ItemFilter, NewEnrolmentToken, NewRun, NewRunStep, OsFamily, RunId, RunMode, Scope,
    SessionEvent, StepId, StepOutcome, StepRole,
};
use htui_core::store::{MemStore, ServerStore, StepFence, WorkerHost, WorkerStore, WriteStore};
use htui_server::{
    ClientFrame, PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER, RpcResult, ServerFrame, ServerPush,
    ServerState, SessionRegistry, WS_CLOSE_REVOKED, WakeKind, WorkerRpc, generate_enrolment_token,
    load_tls_acceptor, router, serve, sha256_hex,
};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject as _;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};
use tokio_util::sync::CancellationToken;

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

async fn enrol_test_worker(
    store: &MemStore,
    hostname: &str,
) -> (BoxId, htui_core::model::WorkerCredentialId, String) {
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
    let raw_key = htui_server::generate_worker_key().expect("key");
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

async fn spawn_ws_server(
    state: ServerState<MemStore>,
    tls_cert_key: Option<(&std::path::Path, &std::path::Path)>,
) -> (
    SocketAddr,
    SessionRegistry,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let sessions = state.sessions.clone();
    let tls = tls_cert_key.map(|(cert, key)| load_tls_acceptor(cert, key).expect("tls"));
    let app = router(state);
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            serve(listener, tls, app, shutdown).await.expect("serve");
        }
    });
    (addr, sessions, shutdown, task)
}

fn ws_request(uri: &str, bearer: &str, min: u16, max: u16) -> Request<()> {
    let mut req = uri.into_client_request().expect("ws req");
    req.headers_mut().insert(
        http::header::AUTHORIZATION,
        format!("Bearer {bearer}").parse().unwrap(),
    );
    req.headers_mut()
        .insert(PROTOCOL_MIN_HEADER, min.to_string().parse().unwrap());
    req.headers_mut()
        .insert(PROTOCOL_MAX_HEADER, max.to_string().parse().unwrap());
    req
}

async fn recv_frame(ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> ServerFrame {
    loop {
        match ws.next().await.expect("stream open").expect("ws frame") {
            Message::Text(txt) => {
                return serde_json::from_str(txt.as_str()).expect("server frame json");
            }
            Message::Ping(p) => {
                ws.send(Message::Pong(p)).await.expect("pong");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

#[tokio::test]
async fn ws_n_minus_1_negotiation_and_401_426_rejections() {
    let store = MemStore::demo();
    let (box_id, cred_id, key) = enrol_test_worker(&store, "proto-box").await;
    let state = ServerState::new(store.clone()).with_protocol_range(1, 2);
    let (addr, sessions, shutdown, task) = spawn_ws_server(state, None).await;
    let uri = format!("ws://{addr}/v1/ws");

    // 1. Worker 1..=1 against server 1..=2 succeeds with protocol_version = 1.
    let (mut ws, _) =
        connect_async_tls_with_config(ws_request(&uri, &key, 1, 1), None, false, None)
            .await
            .expect("v1..=1 accepted");
    match recv_frame(&mut ws).await {
        ServerFrame::Hello(hello) => {
            assert_eq!(hello.protocol_version, 1);
            assert_eq!(hello.box_id, box_id);
            assert_eq!(hello.credential_id, cred_id);
        }
        other => panic!("expected Hello, got {other:?}"),
    }
    assert_eq!(sessions.connected_count(), 1);
    ws.close(None).await.expect("close");

    // 2. Incompatible version 3..=3 returns HTTP 426 Upgrade Required.
    let err_426 = connect_async_tls_with_config(ws_request(&uri, &key, 3, 3), None, false, None)
        .await
        .expect_err("3..=3 must fail");
    match err_426 {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status().as_u16(), 426);
        }
        other => panic!("expected HTTP 426, got {other:?}"),
    }

    // 3. Invalid key returns HTTP 401 Unauthorized.
    let err_401 = connect_async_tls_with_config(
        ws_request(&uri, "htui_wk_wrong_secret", 1, 2),
        None,
        false,
        None,
    )
    .await
    .expect_err("bad key must fail");
    match err_401 {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status().as_u16(), 401);
        }
        other => panic!("expected HTTP 401, got {other:?}"),
    }

    shutdown.cancel();
    task.await.expect("shutdown");
}

#[tokio::test]
async fn wss_direct_tls_upgrade_and_box_scoped_rpc_dispatch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ca_key_path = dir.path().join("ca.key");
    let ca_cert_path = dir.path().join("ca.pem");
    let csr_path = dir.path().join("server.csr");
    let ext_path = dir.path().join("server.ext");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");

    let ca_out = match Command::new("openssl")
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
            "/CN=htui-ws-ca",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("openssl failed: {err}"),
    };
    assert!(ca_out.status.success());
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
            .expect("csr")
            .success()
    );
    std::fs::write(
        &ext_path,
        "basicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature,keyEncipherment\n\
         extendedKeyUsage=serverAuth\n\
         subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .expect("ext");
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
            .expect("sign")
            .success()
    );

    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    let mut reader = BufReader::new(File::open(&ca_cert_path).expect("ca open"));
    for cert in rustls_pemfile_like(&mut reader) {
        roots.add(cert).expect("add ca");
    }
    let mut client_cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = Connector::Rustls(Arc::new(client_cfg));

    let store = MemStore::demo();
    let (box_id, _, key) = enrol_test_worker(&store, "tls-worker").await;
    let server_box = store.boxes().await.expect("boxes")[0].row.id;
    let (addr, _, shutdown, task) = spawn_ws_server(
        ServerState::new(store.clone()),
        Some((&cert_path, &key_path)),
    )
    .await;

    let uri = format!("wss://127.0.0.1:{}/v1/ws", addr.port());
    let (mut ws, _) =
        connect_async_tls_with_config(ws_request(&uri, &key, 1, 1), None, false, Some(connector))
            .await
            .expect("wss connect");
    assert!(matches!(recv_frame(&mut ws).await, ServerFrame::Hello(_)));

    // 1. BoxInfo returns enrolled box, NOT the server's own box.
    ws.send(Message::Text(
        serde_json::to_string(&ClientFrame::Request {
            id: 1,
            op: Box::new(WorkerRpc::BoxInfo),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    match recv_frame(&mut ws).await {
        ServerFrame::Response {
            id: 1,
            result: RpcResult::Ok(val),
        } => {
            let info: Option<htui_core::model::BoxInfo> = serde_json::from_value(val).unwrap();
            assert_eq!(info.unwrap().box_id, box_id);
        }
        other => panic!("expected BoxInfo Ok, got {other:?}"),
    }

    // 2. Cross-box request targeting server_box must be refused with box scope mismatch.
    ws.send(Message::Text(
        serde_json::to_string(&ClientFrame::Request {
            id: 2,
            op: Box::new(WorkerRpc::QueuedRunsOnBox { box_id: server_box }),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    match recv_frame(&mut ws).await {
        ServerFrame::Response {
            id: 2,
            result: RpcResult::Err(err),
        } => {
            assert!(
                err.to_string().contains("box scope mismatch"),
                "unexpected error: {err}"
            );
        }
        other => panic!("expected cross-box Err, got {other:?}"),
    }

    // 3. TouchBox succeeds and updates executor_seen_at.
    ws.send(Message::Text(
        serde_json::to_string(&ClientFrame::Request {
            id: 3,
            op: Box::new(WorkerRpc::TouchBox {
                role: Executor::Worker,
            }),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    match recv_frame(&mut ws).await {
        ServerFrame::Response {
            id: 3,
            result: RpcResult::Ok(val),
        } => {
            assert_eq!(serde_json::from_value::<bool>(val).unwrap(), true);
        }
        other => panic!("expected TouchBox Ok, got {other:?}"),
    }

    shutdown.cancel();
    task.await.expect("shutdown");
}

#[tokio::test]
async fn idempotent_append_events_wake_push_and_active_revocation_closes_4401() {
    let store = MemStore::demo();
    let (box_id, cred_id, key) = enrol_test_worker(&store, "live-worker").await;
    let items = WorkerHost::box_row(&store, box_id).await.unwrap().unwrap();
    let user_id = items.user_id;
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
    let all_items = WorkerStore::items(&store, &scope, &ItemFilter::default())
        .await
        .unwrap();
    let mut snapshot = None;
    let mut own_item_id = None;
    let other_box_id = store.boxes().await.unwrap()[0].row.id;
    for candidate in &all_items {
        let candidate_runs = WorkerStore::runs(&store, candidate.id).await.unwrap();
        if snapshot.is_none()
            && let Some(summary) = candidate_runs.first()
            && let Some(run_row) = WorkerStore::run(&store, summary.id).await.unwrap()
            && let Some(raw_snap) = run_row.graph_snapshot
        {
            snapshot = Some(serde_json::from_value::<GraphSnapshot>(raw_snap).expect("snapshot"));
        }
        if own_item_id.is_none() && candidate_runs.iter().all(|r| r.finished_at.is_some()) {
            own_item_id = Some(candidate.id);
        }
    }
    let own_item_id = own_item_id.expect("free demo item");
    let snapshot = snapshot.expect("demo snapshot");

    // Create a coordinator turn step on `other_box_id` to verify step-fenced cross-box rejection.
    let agent_id = store.agents().await.unwrap()[0].agent.id;
    let other_run_id = RunId::new();
    let other_step_id = StepId::new();
    WorkerStore::start_coordinator_turn(
        &store,
        &htui_core::model::CoordinatorRunSpec {
            run_id: other_run_id,
            step_id: other_step_id,
            owner: htui_core::model::CoordinatorOwner::Project(project_id),
            target_box_id: other_box_id,
            started_by: user_id,
            agent_id,
            model: "test-model".to_owned(),
            started_at: Utc::now(),
            relayed_from: None,
        },
        htui_core::model::TurnLease {
            owner: uuid::Uuid::new_v4(),
            box_id: other_box_id,
            ttl: ChronoDuration::seconds(60),
        },
        None,
    )
    .await
    .unwrap();

    // Create an unleased run + step owned by `box_id` to verify idempotent append_events.
    let own_run_id = RunId::new();
    WorkerStore::create_run(
        &store,
        NewRun {
            id: own_run_id,
            project_id,
            item_id: own_item_id,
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
    let own_step_id = StepId::new();
    WorkerStore::create_step(
        &store,
        NewRunStep {
            id: own_step_id,
            run_id: own_run_id,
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

    let state =
        ServerState::new(store.clone()).with_revocation_check_interval(Duration::from_millis(40));
    let (addr, sessions, shutdown, task) = spawn_ws_server(state, None).await;
    let uri = format!("ws://{addr}/v1/ws");
    let (mut ws, _) =
        connect_async_tls_with_config(ws_request(&uri, &key, 1, 1), None, false, None)
            .await
            .expect("ws connect");
    assert!(matches!(recv_frame(&mut ws).await, ServerFrame::Hello(_)));

    // 1. Idempotent append_events on own step.
    let ev = SessionEvent {
        run_step_id: own_step_id,
        seq: 0,
        turn: 1,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({"text": "hello"}),
        raw: None,
        at: Utc::now(),
    };
    for (req_id, expected) in [(10_u64, 1_usize), (11_u64, 0_usize)] {
        ws.send(Message::Text(
            serde_json::to_string(&ClientFrame::Request {
                id: req_id,
                op: Box::new(WorkerRpc::AppendEvents {
                    fence: StepFence::Unleased,
                    events: vec![ev.clone()],
                }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        match recv_frame(&mut ws).await {
            ServerFrame::Response {
                id,
                result: RpcResult::Ok(val),
            } => {
                assert_eq!(id, req_id);
                assert_eq!(serde_json::from_value::<usize>(val).unwrap(), expected);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    // 2. Step-fenced write targeting another box's step fails with box scope mismatch.
    ws.send(Message::Text(
        serde_json::to_string(&ClientFrame::Request {
            id: 12,
            op: Box::new(WorkerRpc::FinishStep {
                fence: StepFence::Unleased,
                step: other_step_id,
                outcome: StepOutcome {
                    exit_code: Some(0),
                    finished_at: Utc::now(),
                    ..StepOutcome::default()
                },
            }),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    match recv_frame(&mut ws).await {
        ServerFrame::Response {
            id: 12,
            result: RpcResult::Err(err),
        } => assert!(err.to_string().contains("box scope mismatch"), "{err}"),
        other => panic!("expected box scope mismatch, got {other:?}"),
    }

    // 3. Spoofed UserId & cross-box EnqueueCommand step are rejected with scope mismatch.
    for (req_id, op) in [
        (
            13_u64,
            WorkerRpc::EnqueueCommand {
                new: htui_core::model::NewCommandRun {
                    id: htui_core::model::ids::CommandRunId::new(),
                    run_step_id: other_step_id,
                    box_id,
                    class: "build".to_owned(),
                    command: "true".to_owned(),
                    cwd: "/tmp".to_owned(),
                    status: htui_core::model::CommandRunStatus::Queued,
                    exit_code: None,
                    output: None,
                    queued_at: Utc::now(),
                    started_at: None,
                    finished_at: None,
                },
            },
        ),
        (
            14_u64,
            WorkerRpc::RejectDraft {
                id: htui_core::model::ids::DraftId::new(),
                by: htui_core::model::UserId::new(),
                reason: Some("spoof".to_owned()),
            },
        ),
    ] {
        ws.send(Message::Text(
            serde_json::to_string(&ClientFrame::Request {
                id: req_id,
                op: Box::new(op),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        match recv_frame(&mut ws).await {
            ServerFrame::Response {
                id,
                result: RpcResult::Err(err),
            } => {
                assert_eq!(id, req_id);
                let msg = err.to_string();
                assert!(
                    msg.contains("box scope mismatch") || msg.contains("user scope mismatch"),
                    "{msg}"
                );
            }
            other => panic!("expected scope mismatch, got {other:?}"),
        }
    }

    // 4. Malformed JSON client frame closes with 1007 without revoking the credential.
    let (mut bad_ws, _) =
        connect_async_tls_with_config(ws_request(&uri, &key, 1, 1), None, false, None)
            .await
            .expect("second ws connect");
    assert!(matches!(
        recv_frame(&mut bad_ws).await,
        ServerFrame::Hello(_)
    ));
    bad_ws
        .send(Message::Text("{not valid json".into()))
        .await
        .unwrap();
    let mut bad_saw_revoked = false;
    let mut bad_close_code = None;
    while let Some(msg) = tokio::time::timeout(Duration::from_secs(2), bad_ws.next())
        .await
        .expect("malformed close timeout")
    {
        match msg {
            Ok(Message::Text(txt)) => {
                if matches!(
                    serde_json::from_str::<ServerFrame>(txt.as_str()),
                    Ok(ServerFrame::Push(ServerPush::Revoked { .. }))
                ) {
                    bad_saw_revoked = true;
                }
            }
            Ok(Message::Close(frame)) => {
                bad_close_code = frame.map(|f| u16::from(f.code));
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(!bad_saw_revoked, "malformed frame must NOT emit Revoked");
    assert_eq!(bad_close_code, Some(1007));

    // 5. SessionRegistry::broadcast_wake delivers ServerPush::Wake.
    assert_eq!(sessions.broadcast_wake(WakeKind::Hint), 1);
    match recv_frame(&mut ws).await {
        ServerFrame::Push(ServerPush::Wake { kind }) => assert_eq!(kind, WakeKind::Hint),
        other => panic!("expected Wake push, got {other:?}"),
    }

    // 4. Revoking the credential forces active WS session close with ServerPush::Revoked + 4401.
    assert!(store.revoke_worker_credential(cred_id).await.unwrap());
    let mut saw_revoked_push = false;
    let mut close_code = None;
    let deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for active revocation close"),
            msg = ws.next() => match msg {
                Some(Ok(Message::Text(txt))) => {
                    if let Ok(ServerFrame::Push(ServerPush::Revoked { .. })) = serde_json::from_str(txt.as_str()) {
                        saw_revoked_push = true;
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    close_code = frame.map(|f| u16::from(f.code));
                    break;
                }
                None => break,
                _ => {}
            }
        }
    }
    assert!(saw_revoked_push, "server should push ServerPush::Revoked");
    assert_eq!(close_code, Some(WS_CLOSE_REVOKED));

    shutdown.cancel();
    task.await.expect("shutdown");
}

fn rustls_pemfile_like(reader: &mut BufReader<File>) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_reader_iter(reader)
        .collect::<Result<Vec<_>, _>>()
        .expect("parse pem certs")
}
