//! The enrolled worker's two new RPC families over a live loopback WebSocket (MOD-47 M3 T3): the
//! probe report and the branch-bundle upload, both box-scoped, on a 1 MiB frame cap.
#![cfg(feature = "test-support")]

use std::net::SocketAddr;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::{SinkExt as _, StreamExt as _};
use htui_core::model::{
    AgentBox, BoxId, BoxProbe, COLLECT_BUNDLE_CHUNK, Claim, EnrolWorkerRequest,
    EnrolledProbeReport, EnrolledWorker, EnrolmentTokenId, EventKind, EventRole, GraphSnapshot,
    ItemFilter, ItemId, NewCollectBundle, NewEnrolmentToken, NewItem, NewRepo, NewRun,
    NewRunCollect, NewRunStep, OsFamily, ProbedTool, RepoId, RunId, RunMode, Scope, SessionEvent,
    StepId, StepRole, TargetStatus, Vcs, WORKER_PROTOCOL_MAX, WORKER_PROTOCOL_MIN,
};
use htui_core::store::{
    CollectBundleAccess, EnrolledProbeSink, MemStore, ReadStore, RecorderStore, ServerStore,
    StepFence, StoreError, WorkerHost, WorkerStore, WriteStore,
};
use htui_server::{
    ClientFrame, PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER, RemoteWorkerConfig, RemoteWorkerStore,
    RpcResult, ServerFrame, ServerState, WorkerRpc, generate_enrolment_token, generate_worker_key,
    router, serve, sha256_hex,
};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const TIP: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "1111111111111111111111111111111111111111";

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

async fn enrol(store: &MemStore, hostname: &str) -> (EnrolledWorker, String) {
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
    (worker, (*raw_key).clone())
}

async fn spawn_server_on(
    listener: TcpListener,
    state: ServerState<MemStore>,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let shutdown = CancellationToken::new();
    let app = router(state.with_shutdown(shutdown.clone()));
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            serve(listener, None, app, shutdown).await.expect("serve");
        }
    });
    (shutdown, task)
}

async fn start(store: &MemStore) -> (SocketAddr, CancellationToken, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state =
        ServerState::new(store.clone()).with_revocation_check_interval(Duration::from_millis(30));
    let (shutdown, task) = spawn_server_on(listener, state).await;
    (addr, shutdown, task)
}

fn config(addr: SocketAddr, key: &str) -> RemoteWorkerConfig {
    let mut cfg = RemoteWorkerConfig::new(
        Url::parse(&format!("http://{addr}")).expect("url"),
        key.to_owned().into(),
    );
    cfg.reconnect_base = Duration::from_millis(30);
    cfg
}

/// A run queued for `box_id` and a run of the fixture machine, each with a repo to upload against.
struct Runs {
    /// Claimed by the box, so it runs there under `owner`, with a `run_collect` row for `repo`.
    own: RunId,
    owner: Uuid,
    /// A run of the fixture machine.
    foreign: RunId,
    /// The box's own target, but claimed and driven by another box (a hand-over's shape).
    handed: RunId,
    handed_owner: Uuid,
    repo: RepoId,
}

async fn runs_for(store: &MemStore, box_id: BoxId) -> Runs {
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
    let mut foreign = None;
    let mut free_items = Vec::new();
    for candidate in &items {
        let runs = WorkerStore::runs(store, candidate.id).await.expect("runs");
        if snapshot.is_none()
            && let Some(summary) = runs.first()
            && let Some(full) = WorkerStore::run(store, summary.id).await.expect("run")
            && let Some(raw) = full.graph_snapshot
        {
            snapshot = Some(serde_json::from_value::<GraphSnapshot>(raw).expect("snapshot"));
            foreign = Some(full.id);
        }
        if free_items.is_empty() && runs.iter().all(|r| r.finished_at.is_some()) {
            free_items.push((candidate.id, candidate.kind_id));
        }
    }
    let snapshot = snapshot.expect("a demo snapshot");
    // One live run per item: the handed run needs an item of its own.
    // Items of their own with no tag a fresh box lacks: the demo's free item needs `cmake`.
    let (_, kind_id) = free_items[0];
    let mut minted = Vec::new();
    for title in ["an upload", "a hand-over"] {
        minted.push(
            WriteStore::mint_item(
                store,
                NewItem {
                    id: ItemId::new(),
                    project_id,
                    kind_id,
                    title: title.to_owned(),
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
            .id,
        );
    }
    let (own_item, handed_item) = (minted[0], minted[1]);
    let new_run = |id: RunId, item_id: ItemId, executing: Option<BoxId>| NewRun {
        id,
        project_id,
        item_id,
        mode: RunMode::Manual,
        target_box_id: box_id,
        executing_box_id: executing,
        started_by: user_id,
        graph_snapshot: snapshot.clone(),
        repo_scope: vec![],
        queued_at: Utc::now(),
        batch_id: None,
        workspace_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    let foreign = foreign.expect("a demo run");
    let row = WorkerStore::run(store, foreign)
        .await
        .expect("run")
        .expect("row");
    assert_ne!(row.target_box_id, box_id, "the demo run is another box's");
    let collector = row.target_box_id;
    let own = RunId::new();
    let handed = RunId::new();
    WorkerStore::create_run(store, new_run(own, own_item, None))
        .await
        .expect("create run");
    WorkerStore::create_run(store, new_run(handed, handed_item, Some(collector)))
        .await
        .expect("create the handed run");
    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id,
            name: "enrolled-rpc".to_owned(),
            vcs: Vcs::Git,
            remote_url: Some("git@example.invalid:enrolled-rpc.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: false,
        })
        .await
        .expect("create repo")
        .id;
    // The claim makes the box the run's executor and gives it the lease the walk uploads under.
    let ttl = ChronoDuration::seconds(600);
    let owner = Uuid::now_v7();
    let handed_owner = Uuid::now_v7();
    for (run, by, lease) in [(own, box_id, owner), (handed, collector, handed_owner)] {
        assert_eq!(
            WriteStore::claim_run(store, run, by, lease, Utc::now(), ttl)
                .await
                .expect("claim"),
            Claim::Admitted
        );
    }
    for run in [own, handed] {
        let prepared = NewRunCollect {
            run_id: run,
            repo_id: repo,
            target_dir: format!("htui-runs/{run}/{repo}"),
            run_branch: format!("htui/run/{run}"),
            base: BASE.to_owned(),
            local_branch: format!("htui/run/{run}"),
        };
        let lease = if run == own { owner } else { handed_owner };
        assert!(
            WriteStore::record_prepared(store, StepFence::Lease(lease), &prepared)
                .await
                .expect("prepared"),
            "a run_collect row for the bundle's foreign key"
        );
    }
    Runs {
        own,
        owner,
        foreign,
        handed,
        handed_owner,
        repo,
    }
}

fn payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 31 % 251).unwrap_or(0))
        .collect()
}

fn announce(run: RunId, repo: RepoId, bytes: &[u8]) -> NewCollectBundle {
    NewCollectBundle {
        run,
        repo,
        tip: TIP.to_owned(),
        base: BASE.to_owned(),
        size: bytes.len() as u64,
        sha256: Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    }
}

fn report(
    box_id: BoxId,
    agent_box: BoxId,
    agent: htui_core::model::AgentId,
) -> EnrolledProbeReport {
    EnrolledProbeReport {
        probe: BoxProbe {
            box_id,
            os_version: "24.04".to_owned(),
            cpu: "test cpu".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: vec![ProbedTool {
                name: "git".to_owned(),
                version: "2.50".to_owned(),
                path: "/usr/bin/git".to_owned(),
            }],
            probed_tags: vec!["git".to_owned(), "rust".to_owned()],
            htui_version: "0.2.1".to_owned(),
            spec_digest: "77".repeat(32),
            probed_at: Utc::now(),
        },
        agents: vec![AgentBox {
            agent_id: agent,
            box_id: agent_box,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("/usr/bin/claude".to_owned()),
            probed_at: Some(Utc::now()),
            quota: None,
            quota_at: None,
            updated_at: Utc::now(),
            probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
        }],
        os_family: OsFamily::Linux,
        arch: "aarch64".to_owned(),
    }
}

async fn box_row(store: &MemStore, id: BoxId) -> htui_core::model::BoxRow {
    store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is listed")
        .row
}

async fn status_of(store: &MemStore, worker: &EnrolledWorker) -> TargetStatus {
    let target = ReadStore::target(store, worker.target_id)
        .await
        .expect("target");
    target.status(Some(&box_row(store, worker.box_id).await), None)
}

fn upload_seam(remote: &RemoteWorkerStore) -> std::sync::Arc<dyn CollectBundleAccess> {
    remote
        .collect_bundles()
        .expect("a remote worker answers an upload seam")
}

async fn upload_all(
    access: &dyn CollectBundleAccess,
    fence: StepFence,
    run: RunId,
    repo: RepoId,
    bytes: &[u8],
) -> Result<bool, StoreError> {
    assert!(access.begin(fence, &announce(run, repo, bytes)).await?);
    for (seq, part) in bytes.chunks(COLLECT_BUNDLE_CHUNK).enumerate() {
        access
            .put_chunk(
                fence,
                run,
                repo,
                u32::try_from(seq).expect("seq"),
                part.to_vec(),
            )
            .await?;
    }
    access.finish(fence, run, repo).await
}

#[tokio::test]
async fn probe_report_round_trip_makes_the_enrolled_target_ready() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "probe-rpc").await;
    assert_eq!(
        status_of(&store, &worker).await,
        TargetStatus::Unprepared,
        "an enrolled target is unprepared until its worker reports"
    );
    let agent = store.agents().await.expect("agents")[0].agent.id;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");

    remote
        .report_probe(&report(worker.box_id, worker.box_id, agent))
        .await
        .expect("report the probe");

    assert_eq!(status_of(&store, &worker).await, TargetStatus::Ready);
    let row = box_row(&store, worker.box_id).await;
    assert_eq!(row.probed_tags, ["git", "rust"]);
    assert_eq!(row.arch, "aarch64");
    let agents = WorkerHost::agent_boxes(&store, worker.box_id)
        .await
        .expect("agent rows");
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].agent_id, agent);
    assert_eq!(agents[0].version.as_deref(), Some("1.2.3"));

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn a_probe_report_naming_another_box_is_refused_and_writes_nothing() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "probe-scope").await;
    let other = store.boxes().await.expect("boxes")[0].row.id;
    let agent = store.agents().await.expect("agents")[0].agent.id;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");

    for bad in [
        report(other, worker.box_id, agent),
        report(worker.box_id, other, agent),
    ] {
        let err = remote
            .report_probe(&bad)
            .await
            .expect_err("a report naming another box is refused");
        match err {
            StoreError::Constraint(message) => assert!(
                message.starts_with("box scope mismatch"),
                "the sentence names the scope: {message}"
            ),
            other => panic!("expected a scope Constraint, got {other:?}"),
        }
    }
    assert_eq!(status_of(&store, &worker).await, TargetStatus::Unprepared);
    assert!(box_row(&store, worker.box_id).await.probed_tags.is_empty());
    assert!(
        WorkerHost::agent_boxes(&store, worker.box_id)
            .await
            .expect("agent rows")
            .is_empty()
    );

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn a_600_kib_bundle_uploads_in_three_chunks_and_the_servers_store_holds_it() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "upload-rpc").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);

    let bytes = payload(600 * 1024);
    assert!(
        upload_all(
            &*access,
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            &bytes
        )
        .await
        .expect("upload"),
        "finish answers true"
    );

    let server_side = store.collect_bundles().expect("the server's own seam");
    let meta = server_side
        .meta(runs.own, runs.repo)
        .await
        .expect("meta")
        .expect("a row");
    assert_eq!(
        (meta.chunks, meta.complete, meta.size),
        (3, true, 600 * 1024)
    );
    let mut joined = Vec::new();
    for seq in 0..3 {
        joined.extend(
            server_side
                .read_chunk(runs.own, runs.repo, seq)
                .await
                .expect("read")
                .expect("a stored chunk"),
        );
    }
    assert_eq!(joined, bytes);

    // An enrolled worker only uploads: the read, drop and hand-over verbs are not its.
    for refused in [
        access.meta(runs.own, runs.repo).await.map(|_| ()),
        access.read_chunk(runs.own, runs.repo, 0).await.map(|_| ()),
        access.drop_bundle(runs.own, runs.repo).await,
        access
            .hand_over_collect(runs.own, worker.box_id)
            .await
            .map(|_| ()),
    ] {
        match refused {
            Err(StoreError::Constraint(message)) => {
                assert_eq!(message, "not available to an enrolled worker");
            }
            other => panic!("expected the upload-only Constraint, got {other:?}"),
        }
    }

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn every_bundle_verb_refuses_another_boxs_run_and_an_unknown_run() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "scope-rpc").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);
    let bytes = payload(10);

    let announced = announce(runs.foreign, runs.repo, &bytes);
    for result in [
        access
            .begin(StepFence::Lease(runs.owner), &announced)
            .await
            .map(|_| ()),
        access
            .put_chunk(
                StepFence::Lease(runs.owner),
                runs.foreign,
                runs.repo,
                0,
                bytes.clone(),
            )
            .await,
        access
            .finish(StepFence::Lease(runs.owner), runs.foreign, runs.repo)
            .await
            .map(|_| ()),
    ] {
        match result {
            Err(StoreError::Constraint(message)) => assert!(
                message.starts_with("box scope mismatch"),
                "the sentence names the scope: {message}"
            ),
            other => panic!("expected a scope Constraint, got {other:?}"),
        }
    }
    assert_eq!(
        store
            .collect_bundles()
            .expect("seam")
            .meta(runs.foreign, runs.repo)
            .await
            .expect("meta"),
        None,
        "the refused verbs wrote nothing"
    );

    // A run that does not exist reads as another box's: one sentence, naming no box.
    let ghost = RunId::new();
    let sentence = format!("box scope mismatch: run {ghost} is not one this box is executing");
    let err = access
        .begin(
            StepFence::Lease(runs.owner),
            &announce(ghost, runs.repo, &bytes),
        )
        .await
        .expect_err("an unknown run");
    assert_eq!(err, StoreError::Constraint(sentence.clone()), "{err:?}");
    let err = access
        .finish(StepFence::Lease(runs.owner), ghost, runs.repo)
        .await
        .expect_err("an unknown run");
    assert_eq!(err, StoreError::Constraint(sentence), "{err:?}");

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn revoking_while_uploading_closes_the_session_and_the_client_stops() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "revoke-upload").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);

    let bytes = payload(600 * 1024);
    assert!(
        access
            .begin(
                StepFence::Lease(runs.owner),
                &announce(runs.own, runs.repo, &bytes)
            )
            .await
            .expect("begin")
    );
    access
        .put_chunk(
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            0,
            bytes[..COLLECT_BUNDLE_CHUNK].to_vec(),
        )
        .await
        .expect("first chunk");

    assert!(
        store
            .revoke_worker_credential(worker.credential_id)
            .await
            .expect("revoke")
    );
    tokio::time::timeout(Duration::from_secs(2), remote.revoked_token().cancelled())
        .await
        .expect("the 4401 close reaches the client");
    assert!(!remote.is_connected());
    let err = access
        .put_chunk(
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            1,
            bytes[COLLECT_BUNDLE_CHUNK..2 * COLLECT_BUNDLE_CHUNK].to_vec(),
        )
        .await
        .expect_err("a revoked worker uploads nothing more");
    assert!(
        matches!(&err, StoreError::Unreachable(reason) if reason.contains("revoked")),
        "{err:?}"
    );
    let meta = store
        .collect_bundles()
        .expect("seam")
        .meta(runs.own, runs.repo)
        .await
        .expect("meta")
        .expect("the partial row");
    assert_eq!((meta.chunks, meta.complete), (1, false));

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn a_server_restart_mid_upload_ends_it_and_a_second_begin_finishes_correctly() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "restart-upload").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);

    let bytes = payload(600 * 1024);
    assert!(
        access
            .begin(
                StepFence::Lease(runs.owner),
                &announce(runs.own, runs.repo, &bytes)
            )
            .await
            .expect("begin")
    );
    access
        .put_chunk(
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            0,
            bytes[..COLLECT_BUNDLE_CHUNK].to_vec(),
        )
        .await
        .expect("first chunk");

    shutdown.cancel();
    task.await.expect("server task");
    tokio::time::timeout(Duration::from_secs(2), async {
        while remote.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the client notices the restart");
    let err = access
        .put_chunk(
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            1,
            bytes[COLLECT_BUNDLE_CHUNK..2 * COLLECT_BUNDLE_CHUNK].to_vec(),
        )
        .await
        .expect_err("nothing is buffered across a disconnect");
    assert!(matches!(err, StoreError::Unreachable(_)), "{err:?}");

    let wake = remote.wake_notify();
    let notified = wake.notified();
    let listener = TcpListener::bind(addr).await.expect("rebind");
    let (shutdown2, task2) = spawn_server_on(listener, ServerState::new(store.clone())).await;
    tokio::time::timeout(Duration::from_secs(3), notified)
        .await
        .expect("reconnect wake");

    assert!(
        upload_all(
            &*access,
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            &bytes
        )
        .await
        .expect("the restarted upload finishes")
    );
    let meta = store
        .collect_bundles()
        .expect("seam")
        .meta(runs.own, runs.repo)
        .await
        .expect("meta")
        .expect("a row");
    assert_eq!((meta.chunks, meta.complete), (3, true));

    remote.close();
    shutdown2.cancel();
    task2.await.expect("server task");
}

#[tokio::test]
async fn a_frame_over_one_mib_closes_the_session_while_a_full_chunk_fits() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "frame-cap").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;

    // A full 256 KiB chunk (about 350 KB of JSON) is one frame under the cap.
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);
    let bytes = payload(COLLECT_BUNDLE_CHUNK);
    assert!(
        upload_all(
            &*access,
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            &bytes
        )
        .await
        .expect("a full chunk goes through")
    );
    remote.close();

    // A raw client sending 1.5 MiB in one frame is cut off.
    let mut req = format!("ws://{addr}/v1/ws")
        .into_client_request()
        .expect("req");
    req.headers_mut().insert(
        http::header::AUTHORIZATION,
        format!("Bearer {key}").parse().expect("header"),
    );
    req.headers_mut().insert(
        PROTOCOL_MIN_HEADER,
        WORKER_PROTOCOL_MIN.to_string().parse().expect("header"),
    );
    req.headers_mut().insert(
        PROTOCOL_MAX_HEADER,
        WORKER_PROTOCOL_MAX.to_string().parse().expect("header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect");
    let hello = ws.next().await.expect("a frame").expect("ok");
    assert!(matches!(hello, Message::Text(_)), "the Hello frame");
    // A small, valid ping is answered; the same ping padded to 1.5 MiB is not: the session ends.
    let ping = serde_json::to_string(&ClientFrame::Ping { seq: 1 }).expect("ping json");
    ws.send(Message::Text(ping.clone().into()))
        .await
        .expect("send ping");
    let pong = ws.next().await.expect("a frame").expect("ok");
    let Message::Text(pong) = pong else {
        panic!("expected a text frame, got {pong:?}");
    };
    assert!(matches!(
        serde_json::from_str::<ServerFrame>(pong.as_str()).expect("server frame"),
        ServerFrame::Pong { seq: 1 }
    ));
    let padded = format!("{ping}{}", " ".repeat(3 << 19));
    let _ = ws.send(Message::Text(padded.into())).await;
    let ended = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match ws.next().await {
                None | Some(Err(_) | Ok(Message::Close(_))) => return true,
                Some(Ok(Message::Text(_))) => return false,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert_eq!(
        ended,
        Ok(true),
        "the server drops an oversize frame unanswered"
    );

    shutdown.cancel();
    task.await.expect("server task");
}

/// A raw client past the `Hello`, for the frames the typed client never sends.
async fn raw_session(
    addr: SocketAddr,
    key: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut req = format!("ws://{addr}/v1/ws")
        .into_client_request()
        .expect("req");
    req.headers_mut().insert(
        http::header::AUTHORIZATION,
        format!("Bearer {key}").parse().expect("header"),
    );
    req.headers_mut().insert(
        PROTOCOL_MIN_HEADER,
        WORKER_PROTOCOL_MIN.to_string().parse().expect("header"),
    );
    req.headers_mut().insert(
        PROTOCOL_MAX_HEADER,
        WORKER_PROTOCOL_MAX.to_string().parse().expect("header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect");
    let hello = ws.next().await.expect("a frame").expect("ok");
    assert!(matches!(hello, Message::Text(_)), "the Hello frame");
    ws
}

/// One request on a raw session and the store error it answers (the call must fail).
async fn raw_refusal(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: u64,
    op: WorkerRpc,
) -> StoreError {
    let text = serde_json::to_string(&ClientFrame::Request {
        id,
        op: Box::new(op),
    })
    .expect("request json");
    ws.send(Message::Text(text.into())).await.expect("send");
    loop {
        let Message::Text(text) = ws.next().await.expect("a frame").expect("ok") else {
            continue;
        };
        match serde_json::from_str::<ServerFrame>(text.as_str()).expect("server frame") {
            ServerFrame::Response {
                id: answered,
                result: RpcResult::Err(err),
            } if answered == id => return err.into_store_error(),
            ServerFrame::Response {
                id: answered,
                result,
            } if answered == id => {
                panic!("expected a refusal, got {result:?}")
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_bundle_write_needs_the_lease_a_live_run_and_the_box_that_executes_it() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "bundle-guard").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let access = upload_seam(&remote);
    let bytes = payload(10);
    let server_side = store.collect_bundles().expect("the server's own seam");

    // No lease: the run is the box's and live, but an unleased write is refused.
    let err = access
        .begin(StepFence::Unleased, &announce(runs.own, runs.repo, &bytes))
        .await
        .expect_err("an unleased begin");
    match err {
        StoreError::Constraint(message) => {
            assert!(message.contains("needs the run's lease"), "{message}");
        }
        other => panic!("expected a Constraint, got {other:?}"),
    }
    let err = access
        .put_chunk(StepFence::Unleased, runs.own, runs.repo, 0, bytes.clone())
        .await
        .expect_err("an unleased chunk");
    assert!(matches!(err, StoreError::Constraint(_)), "{err:?}");
    let err = access
        .finish(StepFence::Unleased, runs.own, runs.repo)
        .await
        .expect_err("an unleased finish");
    assert!(matches!(err, StoreError::Constraint(_)), "{err:?}");
    assert_eq!(
        server_side.meta(runs.own, runs.repo).await.expect("meta"),
        None,
        "no unleased verb wrote anything"
    );

    // A run another box executes (the shape after a hand-over to the collector): refused even
    // with the lease it was claimed under, and with the worker's own.
    for lease in [runs.handed_owner, runs.owner] {
        let err = access
            .begin(
                StepFence::Lease(lease),
                &announce(runs.handed, runs.repo, &bytes),
            )
            .await
            .expect_err("a run another box executes");
        assert_eq!(
            err,
            StoreError::Constraint(format!(
                "box scope mismatch: run {} is not one this box is executing",
                runs.handed
            ))
        );
    }
    assert_eq!(
        server_side
            .meta(runs.handed, runs.repo)
            .await
            .expect("meta"),
        None
    );

    // The lease, the box and a live run: the upload begins.
    assert!(
        access
            .begin(
                StepFence::Lease(runs.owner),
                &announce(runs.own, runs.repo, &bytes)
            )
            .await
            .expect("begin")
    );
    // Once the run is no longer live it takes no more.
    WriteStore::fail_run(&store, runs.own, "ended elsewhere", Utc::now())
        .await
        .expect("fail the run");
    let err = access
        .put_chunk(
            StepFence::Lease(runs.owner),
            runs.own,
            runs.repo,
            0,
            bytes.clone(),
        )
        .await
        .expect_err("a finished run");
    match err {
        StoreError::Constraint(message) => {
            assert!(message.contains("takes no bundle"), "{message}")
        }
        other => panic!("expected a Constraint, got {other:?}"),
    }
    let meta = server_side
        .meta(runs.own, runs.repo)
        .await
        .expect("meta")
        .expect("the begun row");
    assert_eq!(meta.chunks, 0, "the refused chunk was not kept");

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn a_chunk_that_is_not_base64_or_over_the_chunk_size_is_refused_on_the_text() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "chunk-text").await;
    let runs = runs_for(&store, worker.box_id).await;
    let (addr, shutdown, task) = start(&store).await;
    let mut ws = raw_session(addr, &key).await;
    let chunk = |run: RunId, data_b64: String| WorkerRpc::BundleChunk {
        fence: StepFence::Lease(runs.owner),
        run,
        repo: runs.repo,
        seq: 0,
        data_b64,
    };

    // Not base64: refused, and before the run is read (an unknown run reads the same).
    for (id, run) in [(1_u64, runs.own), (2, RunId::new())] {
        match raw_refusal(&mut ws, id, chunk(run, "!!! not base64 !!!".to_owned())).await {
            StoreError::Constraint(message) => {
                assert!(message.contains("not base64"), "{message}");
            }
            other => panic!("expected a Constraint, got {other:?}"),
        }
    }

    // 400 KiB of text is under the 1 MiB frame cap but could not hold a 256 KiB chunk.
    match raw_refusal(&mut ws, 3, chunk(runs.own, "A".repeat(400 * 1024))).await {
        StoreError::Constraint(message) => {
            assert!(
                message.contains(&format!("at most {COLLECT_BUNDLE_CHUNK} bytes")),
                "{message}"
            );
        }
        other => panic!("expected a Constraint, got {other:?}"),
    }

    // The session is still open: a refusal is an answer, not a cut. A well-formed chunk gets
    // as far as the store, which has no upload open for it.
    let err = raw_refusal(&mut ws, 4, chunk(runs.own, "AAAA".to_owned())).await;
    assert!(
        err.to_string().contains("no branch bundle upload is open"),
        "{err}"
    );

    shutdown.cancel();
    task.await.expect("server task");
}

#[tokio::test]
async fn an_event_batch_over_the_frame_cap_is_split_and_one_oversized_event_is_refused() {
    let store = MemStore::demo();
    let (worker, key) = enrol(&store, "event-cap").await;
    let runs = runs_for(&store, worker.box_id).await;
    let step = StepId::new();
    WriteStore::create_step(
        &store,
        NewRunStep {
            id: step,
            run_id: runs.own,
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
    let (addr, shutdown, task) = start(&store).await;
    let remote = RemoteWorkerStore::connect(config(addr, &key))
        .await
        .expect("connect");
    let fence = StepFence::Lease(runs.owner);
    let event = |seq: i32, kib: usize| SessionEvent {
        run_step_id: step,
        seq,
        turn: 1,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "x".repeat(kib * 1024) }),
        raw: None,
        at: Utc::now(),
    };

    // Four 400 KiB events are 1.6 MiB: more than one frame, so they go as several, in order.
    let batch: Vec<SessionEvent> = (0..4).map(|seq| event(seq, 400)).collect();
    assert_eq!(
        RecorderStore::append_events(&remote, fence, &batch)
            .await
            .expect("a batch over the cap goes as several frames"),
        4
    );
    assert!(remote.is_connected());
    assert_eq!(remote.reconnect_count(), 0, "no frame cut the session");

    // One event that cannot fit a frame at all is refused, not buffered and not sent: it would
    // cut the session on every reconnect.
    let err = RecorderStore::append_events(&remote, fence, &[event(4, 2048)])
        .await
        .expect_err("an event over the cap");
    assert!(matches!(err, StoreError::Constraint(_)), "{err:?}");
    assert_eq!(remote.buffered_event_count(), 0);
    assert!(remote.is_connected());
    assert_eq!(remote.reconnect_count(), 0);

    // The session still works.
    assert_eq!(
        RecorderStore::append_events(&remote, fence, &[event(4, 1)])
            .await
            .expect("a small batch"),
        1
    );

    remote.close();
    shutdown.cancel();
    task.await.expect("server task");
}
