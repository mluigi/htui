//! Live Postgres 18 E2E tests for `htui worker --enrolled` / [`RemoteWorkerStore`] and
//! `htui server`'s `LISTEN htui_hint` wake bridge (MOD-47 M2).
#![cfg(feature = "testkit")]

use std::io::Cursor;
use std::process::Command;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use htui::cli::EnrollArgs;
use htui::server_cmd::{
    connect_headless_with_dsn, create_token_with_store, enroll_worker_with_reader,
    revoke_worker_with_store, spawn_hint_bridge,
};
use htui_core::model::ids::{PermissionId, RelaySessionId};
use htui_core::model::{
    BoxId, BoxProbe, Claim, EventKind, EventRole, Executor, GraphSnapshot, ItemFilter, NewRun,
    NewRunStep, OpenPermission, RelayOption, RelayOptionKind, RunId, RunMode, Scope, SessionEvent,
    StepId, StepRole,
};
use htui_core::store::{
    BoxHeartbeat as _, ReadStore, RecorderStore as _, RelayStore as _, StepFence, WorkerHost,
    WorkerStore, WriteStore,
};
use htui_server::{
    EnrolledBoxConfig, RemoteConnectError, RemoteWorkerConfig, RemoteWorkerStore, ServerState,
    WorkerKeyStore, router, serve,
};
use htui_store::PgStore;
use htui_store::pg::PoolSize;
use htui_store::testkit;
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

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

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_worker_operates_without_pg_dsn_receives_hint_wakes_and_stops_on_revoke() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let server_root = tempfile::tempdir().expect("server root");
    let worker_dir = tempfile::tempdir().expect("worker dir");

    let control_pg =
        connect_headless_with_dsn(&db.url, server_root.path(), PoolSize::WORKER_DEFAULT)
            .await
            .expect("connect control-plane pg");

    let created = create_token_with_store(
        &control_pg,
        "remote-pg-e2e".to_owned(),
        60,
        control_pg.this_user(),
    )
    .await
    .expect("create enrolment token");

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = CancellationToken::new();
    let state = ServerState::new(control_pg.clone())
        .with_shutdown(shutdown.clone())
        .with_revocation_check_interval(Duration::from_millis(100));
    let sessions = state.sessions.clone();
    let (hint_listener, hint_forwarder) =
        spawn_hint_bridge(control_pg.clone(), sessions.clone(), shutdown.clone());
    let server_task = tokio::spawn(serve(listener, None, router(state), shutdown.clone()));

    let base_url = format!("http://{addr}");
    let key_path = worker_dir.path().join("worker.key");
    let config_path = worker_dir.path().join("enrolled.toml");

    let enroll_args = EnrollArgs {
        server: base_url.clone(),
        token_stdin: true,
        target_name: Some("remote-pg-target".to_owned()),
        key_file: Some(key_path.clone()),
        ca_cert: None,
        config_path: Some(config_path.clone()),
        json: false,
    };
    let mut token_stdin = Cursor::new(format!("{}\n", *created.token).into_bytes());
    let enrolled = enroll_worker_with_reader(
        &enroll_args,
        &mut token_stdin,
        false,
        Some(worker_dir.path()),
        |_| panic!("keyring must not be touched when --key-file is passed"),
    )
    .await
    .expect("enrol worker");

    let cfg = EnrolledBoxConfig::load(&config_path).expect("load enrolled config");
    let worker_key = WorkerKeyStore::load_key_file(&key_path).expect("load worker key");

    let remote = RemoteWorkerStore::connect(RemoteWorkerConfig::new(
        Url::parse(&cfg.server_url).expect("valid server URL"),
        worker_key.clone(),
    ))
    .await
    .expect("connect RemoteWorkerStore without Postgres DSN");

    assert_eq!(remote.box_id(), enrolled.box_id);
    assert_ne!(remote.box_id(), control_pg.this_box());

    let box_info = remote
        .box_info()
        .await
        .expect("remote box_info")
        .expect("enrolled box info");
    assert_eq!(box_info.box_id, enrolled.box_id);

    let before_box = WorkerHost::box_row(&db.store, enrolled.box_id)
        .await
        .expect("box_row")
        .expect("box exists in PG");
    assert!(
        remote
            .touch_box(&Executor::Worker)
            .await
            .expect("touch enrolled box"),
        "touch_box should update enrolled box row"
    );
    let updated_info = remote
        .box_info()
        .await
        .expect("box_info after touch")
        .expect("enrolled box info after touch");
    assert_eq!(updated_info.box_id, enrolled.box_id);
    let pg_box = WorkerHost::box_row(&db.store, enrolled.box_id)
        .await
        .expect("box_row")
        .expect("box exists in PG");
    assert!(pg_box.last_seen_at >= before_box.last_seen_at);

    // Drain any initial `Heard::Listening` wake, then register/enable the waiter before `create_run`
    // so the subsequent `NOTIFY htui_hint` wake is captured cleanly without racing.
    let _ = tokio::time::timeout(Duration::from_millis(100), remote.wake_notify().notified()).await;
    assert_eq!(sessions.connected_count(), 1);
    let wake = remote.wake_notify();
    let wake_notified = wake.notified();
    tokio::pin!(wake_notified);
    wake_notified.as_mut().enable();

    let (run_id, step_id) =
        prepare_run_and_step(&control_pg, enrolled.box_id, db.store.this_box()).await;
    tokio::time::timeout(Duration::from_secs(5), wake_notified)
        .await
        .expect("Postgres NOTIFY htui_hint should wake connected RemoteWorkerStore");

    let queued = remote
        .queued_runs_on_box(enrolled.box_id)
        .await
        .expect("queued_runs_on_box");
    assert!(queued.iter().any(|(id, _)| *id == run_id));

    let owner = Uuid::new_v4();
    let claim = remote
        .claim_run(
            run_id,
            enrolled.box_id,
            owner,
            Utc::now(),
            ChronoDuration::seconds(60),
        )
        .await
        .expect("claim_run");
    assert_eq!(claim, Claim::Admitted);
    assert!(
        remote
            .refresh_lease(run_id, owner, ChronoDuration::seconds(60))
            .await
            .expect("refresh_lease")
    );

    let ev0 = SessionEvent {
        run_step_id: step_id,
        seq: 0,
        turn: 1,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": "hello from remote worker" }),
        raw: None,
        at: Utc::now(),
    };
    assert_eq!(
        remote
            .append_events(StepFence::Lease(owner), std::slice::from_ref(&ev0))
            .await
            .expect("append event"),
        1
    );
    assert_eq!(
        remote
            .append_events(StepFence::Lease(owner), &[ev0])
            .await
            .expect("idempotent duplicate append"),
        0
    );

    let stored_events = ReadStore::step_events(&db.store, step_id)
        .await
        .expect("read step_events from PG")
        .expect("events exist in PG");
    assert_eq!(stored_events.len(), 1);
    assert_eq!(stored_events[0].seq, 0);

    // Permission relay: remote opens permission, control-plane Postgres writer answers it.
    let perm_id = PermissionId::new();
    let returned = remote
        .open_permission(OpenPermission {
            id: perm_id,
            run_id,
            run_step_id: step_id,
            session: RelaySessionId::new(),
            request_id: "pg-req-1".to_owned(),
            tool_call_id: None,
            summary: Some("approve remote step?".to_owned()),
            options: vec![RelayOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: RelayOptionKind::AllowOnce,
            }],
            owner,
        })
        .await
        .expect("open_permission");
    assert_eq!(returned, perm_id);

    let observer_user = db.store.this_user();
    let observer_box = db.store.this_box();
    let _outcome = db
        .store
        .answer_permission(perm_id, "allow", observer_user, observer_box)
        .await
        .expect("answer_permission on PG");
    let choice = remote
        .apply_permission(perm_id, owner)
        .await
        .expect("apply_permission")
        .expect("answered permission choice");
    assert_eq!(choice.option_id, "allow");

    // Revoking the credential must close the active WebSocket session and block reconnects.
    let revoked_token = remote.revoked_token();
    revoke_worker_with_store(&control_pg, &enrolled.box_id.to_string())
        .await
        .expect("revoke worker");
    tokio::time::timeout(Duration::from_secs(5), revoked_token.cancelled())
        .await
        .expect("active remote worker must receive revocation close");

    let reconnect_err = RemoteWorkerStore::connect(RemoteWorkerConfig::new(
        Url::parse(&cfg.server_url).expect("valid server URL"),
        worker_key,
    ))
    .await
    .expect_err("revoked credential must fail reconnect");
    assert!(
        matches!(reconnect_err, RemoteConnectError::Unauthorized(_)),
        "{reconnect_err:?}"
    );

    remote.close();
    shutdown.cancel();
    let _ = tokio::join!(hint_listener, hint_forwarder);
    server_task
        .await
        .expect("join server task")
        .expect("clean server shutdown");
    control_pg.pool().close().await;
    db.drop_db().await;
}

#[test]
fn enrolled_worker_cli_refuses_non_loopback_http_and_missing_key_with_exit_2() {
    let temp = tempfile::tempdir().expect("temp dir");
    let present_key = temp.path().join("present.key");
    WorkerKeyStore::save_key_file(&present_key, "htui_wk_dummy").expect("write dummy key file");

    let mut cmd1 = Command::new(env!("CARGO_BIN_EXE_htui"));
    #[cfg(unix)]
    cmd1.env_clear();
    let bad_url_out = cmd1
        .env_remove("CREDENTIALS_DIRECTORY")
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path())
        .args([
            "worker",
            "--enrolled",
            "--server",
            "http://control.example.com:7433",
            "--key-file",
        ])
        .arg(&present_key)
        .output()
        .expect("run htui worker --enrolled with plaintext remote URL");
    assert_eq!(bad_url_out.status.code(), Some(2));
    let stderr1 = String::from_utf8_lossy(&bad_url_out.stderr);
    assert!(
        stderr1.contains("loopback") || stderr1.contains("https"),
        "expected TLS/loopback refusal, got: {stderr1}"
    );

    let missing_key = temp.path().join("does-not-exist.key");
    let mut cmd2 = Command::new(env!("CARGO_BIN_EXE_htui"));
    #[cfg(unix)]
    cmd2.env_clear();
    let missing_key_out = cmd2
        .env_remove("CREDENTIALS_DIRECTORY")
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path())
        .args([
            "worker",
            "--enrolled",
            "--server",
            "https://127.0.0.1:7433",
            "--key-file",
        ])
        .arg(&missing_key)
        .output()
        .expect("run htui worker --enrolled with missing key file");
    assert_eq!(missing_key_out.status.code(), Some(2));
    let stderr2 = String::from_utf8_lossy(&missing_key_out.stderr);
    assert!(
        stderr2.contains("does-not-exist.key") || stderr2.contains("I/O error"),
        "expected key file refusal, got: {stderr2}"
    );
}
