//! Shared conformance suite for [`CollectBundleAccess`] across `MemStore` and `PgStore`
//! (MOD-47 M3 T1b, T2): the branch bundle of an enrolled run, in chunks, and the hand-over of the
//! parked run to the box that collects it.

use std::future::Future;
use std::sync::Arc;

use chrono::{Duration, SubsecRound as _, TimeDelta, Utc};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::fixtures::ids;
use crate::model::{
    BoxId, COLLECT_BUNDLE_CHUNK, COLLECT_KEY, COLLECT_POSITION, Claim, EMPTY_SHA256,
    ENROLLED_BUNDLE_CAP, EnrolWorkerRequest, EnrolmentTokenId, GraphSnapshot, Isolation, ItemId,
    NewChildBox, NewCollectBundle, NewItem, NewRemoteBox, NewRepo, NewRun, NewRunCollect,
    NewRunStep, NewTarget, OsFamily, PREPARE_KEY, PREPARE_POSITION, RepoId, ResolvedTarget, Run,
    RunId, RunMode, RunStatus, SnapshotGraph, SnapshotSettings, StepId, StepRole, StepStatus,
    TIMESTAMPTZ_DIGITS, TargetId, TargetKind, TargetSource, Vcs,
};
use crate::store::enrolled::CollectBundleAccess;
use crate::store::traits::{ParkOutcome, ReadStore, StepFence, WriteStore};
use crate::store::{ServerStore, StoreError, WorkerHost};

/// Every [`CollectBundleAccess`] conformance case name.
pub const COLLECT_BUNDLE_CASES: &[&str] = &[
    "bundle_round_trips_in_three_chunks",
    "finish_refuses_a_wrong_digest_and_a_missing_chunk",
    "put_chunk_refuses_a_repeat_a_gap_an_oversize_chunk_and_an_unopened_upload",
    "a_stale_fence_writes_nothing",
    "begin_twice_replaces_the_first",
    "drop_bundle_is_idempotent",
    "empty_marker_finishes_without_chunks",
    "begin_refuses_a_bad_announcement",
    "hand_over_collect_moves_a_parked_enrolled_run",
    "hand_over_collect_answers_false_for_every_other_run",
    "hand_over_collect_answers_false_for_a_run_parked_at_a_gate",
    "hand_over_collect_answers_false_for_an_unknown_box",
];

/// Runs a single named [`CollectBundleAccess`] conformance case.
///
/// # Panics
///
/// Panics on the first failed assertion or an unknown `name`.
pub async fn run_collect_bundle_case<S>(name: &str, store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    match name {
        "bundle_round_trips_in_three_chunks" => bundle_round_trips_in_three_chunks(store).await,
        "finish_refuses_a_wrong_digest_and_a_missing_chunk" => {
            finish_refuses_a_wrong_digest_and_a_missing_chunk(store).await;
        }
        "put_chunk_refuses_a_repeat_a_gap_an_oversize_chunk_and_an_unopened_upload" => {
            put_chunk_refuses_a_repeat_a_gap_an_oversize_chunk_and_an_unopened_upload(store).await;
        }
        "a_stale_fence_writes_nothing" => a_stale_fence_writes_nothing(store).await,
        "begin_twice_replaces_the_first" => begin_twice_replaces_the_first(store).await,
        "drop_bundle_is_idempotent" => drop_bundle_is_idempotent(store).await,
        "empty_marker_finishes_without_chunks" => {
            empty_marker_finishes_without_chunks(store).await;
        }
        "begin_refuses_a_bad_announcement" => begin_refuses_a_bad_announcement(store).await,
        "hand_over_collect_moves_a_parked_enrolled_run" => {
            hand_over_collect_moves_a_parked_enrolled_run(store).await;
        }
        "hand_over_collect_answers_false_for_every_other_run" => {
            hand_over_collect_answers_false_for_every_other_run(store).await;
        }
        "hand_over_collect_answers_false_for_a_run_parked_at_a_gate" => {
            hand_over_collect_answers_false_for_a_run_parked_at_a_gate(store).await;
        }
        "hand_over_collect_answers_false_for_an_unknown_box" => {
            hand_over_collect_answers_false_for_an_unknown_box(store).await;
        }
        other => panic!(
            "unknown collect-bundle case `{other}`; COLLECT_BUNDLE_CASES and \
             run_collect_bundle_case disagree"
        ),
    }
}

/// Runs every case in [`COLLECT_BUNDLE_CASES`], each against a fresh store from `make`.
///
/// # Panics
///
/// Panics on the first failed assertion.
pub async fn run_all_collect_bundle<S, F, Fut>(make: F)
where
    S: WriteStore + ServerStore + WorkerHost,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in COLLECT_BUNDLE_CASES {
        run_collect_bundle_case(name, &make().await).await;
    }
}

const TIP: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "1111111111111111111111111111111111111111";
const LEASE: TimeDelta = TimeDelta::minutes(5);

fn access<S: WorkerHost>(store: &S) -> Arc<dyn CollectBundleAccess> {
    store
        .collect_bundles()
        .expect("the store answers a collect-bundle seam")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 31 % 251).unwrap_or(0))
        .collect()
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn announce(run: RunId, repo: RepoId, bytes: &[u8]) -> NewCollectBundle {
    NewCollectBundle {
        run,
        repo,
        tip: TIP.to_owned(),
        base: BASE.to_owned(),
        size: bytes.len() as u64,
        sha256: digest(bytes),
    }
}

fn is_constraint<T: std::fmt::Debug>(result: &Result<T, StoreError>) -> bool {
    matches!(result, Err(StoreError::Constraint(_)))
}

// ---- fixtures ---------------------------------------------------------------------------------

/// A freshly enrolled worker's box and its enrolled target.
async fn enrolled_box<S: WriteStore + ServerStore>(store: &S, name: &str) -> (BoxId, TargetId) {
    let actor = store
        .boxes()
        .await
        .expect("list boxes")
        .into_iter()
        .next()
        .expect("the fixture holds a box")
        .row
        .user_id;
    let token = Uuid::now_v7();
    let token_hash = digest(token.as_bytes());
    let key_hash = digest(name.as_bytes());
    store
        .create_enrolment_token(crate::model::NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: name.to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");
    let worker = store
        .redeem_enrolment_token(EnrolWorkerRequest {
            token_hash,
            worker_key_hash: key_hash,
            hostname: name.to_owned(),
            os_family: OsFamily::Linux,
            os_version: "24.04".to_owned(),
            arch: "x86_64".to_owned(),
            cpu: "x86_64".to_owned(),
            ram_mb: Some(16_384),
            gpu_present: false,
            gpu_vendor: None,
            htui_version: "0.2.0".to_owned(),
            target_name: None,
            machine_fingerprint: None,
        })
        .await
        .expect("redeem");
    (worker.box_id, worker.target_id)
}

fn run_snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:conformance".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: crate::model::RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        source: None,
        edges: Vec::new(),
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    }
}

async fn fresh_repo<S: WriteStore>(store: &S, name: &str) -> RepoId {
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            vcs: Vcs::Git,
            remote_url: Some(format!("git@example.invalid:{name}.git")),
            default_branch: Some("main".to_owned()),
            is_primary: false,
        })
        .await
        .expect("create repo")
        .id
}

async fn fresh_item<S: WriteStore>(store: &S, title: &str) -> ItemId {
    store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("mint item")
        .id
}

/// A run of a fresh item over `repo` whose work runs on `on` (bound to `target`) and which
/// `driver` drives (`None`: `on` does), claimed by `claimer` under a fresh owner.
async fn claimed_run<S: WriteStore>(
    store: &S,
    name: &str,
    repo: RepoId,
    (on, target): (BoxId, TargetId),
    driver: Option<BoxId>,
    claimer: BoxId,
) -> (RunId, Uuid) {
    let item = fresh_item(store, name).await;
    let run = store
        .create_run(NewRun {
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: on,
            executing_box_id: driver,
            started_by: ids::USER,
            graph_snapshot: run_snapshot(),
            repo_scope: vec![repo],
            queued_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
            batch_id: None,
            workspace_id: None,
            target: Some(ResolvedTarget {
                target,
                source: TargetSource::Item,
            }),
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create run")
        .id;
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .claim_run(
                run,
                claimer,
                owner,
                Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
                LEASE
            )
            .await
            .expect("claim run"),
        Claim::Admitted,
        "{name}: the run is claimed"
    );
    (run, owner)
}

async fn running_stage<S: WriteStore>(store: &S, run: RunId, position: i32, key: &str) -> StepId {
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: key.to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Stage,
            parent_step_id: None,
            node_key: Some(key.to_owned()),
        })
        .await
        .expect("create stage")
        .id;
    assert!(
        store
            .transition_step(
                step,
                StepStatus::Pending,
                StepStatus::Running,
                Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
            )
            .await
            .expect("start stage"),
        "the `{key}` stage runs"
    );
    step
}

/// Writes the `run_collect` row prepare writes for `repo` (nothing when the run has it already).
async fn record_row<S: WriteStore>(store: &S, run: RunId, repo: RepoId, fence: StepFence) {
    store
        .record_prepared(
            fence,
            &NewRunCollect {
                run_id: run,
                repo_id: repo,
                target_dir: format!("htui-runs/{run}/{repo}"),
                run_branch: format!("htui/run/{run}"),
                base: BASE.to_owned(),
                local_branch: format!("htui/run/{run}"),
            },
        )
        .await
        .expect("record prepared");
}

/// Walks `run` to its collect stage and parks it: prepare records `repo` (when `with_rows`)
/// and passes, the collect stage parks the run.
async fn park_at_collect<S: WriteStore>(
    store: &S,
    run: RunId,
    repo: RepoId,
    owner: Uuid,
    with_rows: bool,
) {
    let fence = StepFence::Lease(owner);
    if with_rows {
        let prepare = running_stage(store, run, PREPARE_POSITION, PREPARE_KEY).await;
        record_row(store, run, repo, fence).await;
        assert!(
            store
                .pass_step(
                    fence,
                    prepare,
                    None,
                    Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS)
                )
                .await
                .expect("pass prepare")
        );
    }
    let collect = running_stage(store, run, COLLECT_POSITION, COLLECT_KEY).await;
    if with_rows {
        assert_eq!(store.await_collect(fence, run).await.expect("await"), 1);
    }
    assert_eq!(
        store.park_step(fence, collect).await.expect("park"),
        ParkOutcome::Parked
    );
}

/// An enrolled worker's running run over a fresh repo, and the fence it holds. The run has its
/// `run_collect` row (prepare writes it before any upload), `prepared` and with no stage rows.
async fn enrolled_running_run<S: WriteStore + ServerStore>(
    store: &S,
    name: &str,
) -> (RunId, RepoId, StepFence, (BoxId, TargetId)) {
    let (run, repo, fence, worker) = enrolled_bare_run(store, name).await;
    record_row(store, run, repo, fence).await;
    (run, repo, fence, worker)
}

/// [`enrolled_running_run`] with no `run_collect` row.
async fn enrolled_bare_run<S: WriteStore + ServerStore>(
    store: &S,
    name: &str,
) -> (RunId, RepoId, StepFence, (BoxId, TargetId)) {
    let worker = enrolled_box(store, name).await;
    let repo = fresh_repo(store, name).await;
    let (run, owner) = claimed_run(store, name, repo, worker, None, worker.0).await;
    (run, repo, StepFence::Lease(owner), worker)
}

/// An enrolled run parked at its collect stage with its `run_collect` rows `waiting`: what a
/// hand-over takes. For a test of another store seam that needs one.
pub(crate) async fn parked_enrolled_run<S: WriteStore + ServerStore>(
    store: &S,
    name: &str,
) -> RunId {
    let (run, repo, fence, _) = enrolled_bare_run(store, name).await;
    let StepFence::Lease(owner) = fence else {
        unreachable!("the fixture leases its run");
    };
    park_at_collect(store, run, repo, owner, true).await;
    run
}

async fn run_of<S: ReadStore>(store: &S, run: RunId) -> Run {
    ReadStore::run(store, run)
        .await
        .expect("read run")
        .expect("the run exists")
}

// ---- cases ------------------------------------------------------------------------------------

async fn bundle_round_trips_in_three_chunks<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-round-trip").await;
    let bytes = payload(600 * 1024);
    let new = announce(run, repo, &bytes);
    assert!(access.begin(fence, &new).await.expect("begin"));
    let begun = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!(
        (begun.chunks, begun.complete, begun.size),
        (0, false, new.size)
    );
    assert_eq!((begun.tip.as_str(), begun.base.as_str()), (TIP, BASE));

    let parts: Vec<&[u8]> = bytes.chunks(COLLECT_BUNDLE_CHUNK).collect();
    assert_eq!(parts.len(), 3, "600 KiB is three chunks");
    for (seq, part) in parts.iter().enumerate() {
        access
            .put_chunk(
                fence,
                run,
                repo,
                u32::try_from(seq).expect("seq"),
                part.to_vec(),
            )
            .await
            .expect("put chunk");
    }
    let uploaded = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((uploaded.chunks, uploaded.complete), (3, false));
    assert_eq!(
        access.read_chunk(run, repo, 0).await.expect("read"),
        None,
        "an incomplete bundle is not readable"
    );

    assert!(access.finish(fence, run, repo).await.expect("finish"));
    assert!(
        access.finish(fence, run, repo).await.expect("finish again"),
        "finish is idempotent"
    );
    let done = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((done.chunks, done.complete), (3, true));
    let mut joined = Vec::new();
    for seq in 0..3 {
        joined.extend(
            access
                .read_chunk(run, repo, seq)
                .await
                .expect("read")
                .expect("a stored chunk"),
        );
    }
    assert_eq!(joined, bytes);
    assert_eq!(access.read_chunk(run, repo, 3).await.expect("read"), None);
}

async fn finish_refuses_a_wrong_digest_and_a_missing_chunk<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-refused-finish").await;
    let bytes = payload(600 * 1024);

    // A digest of other bytes.
    let wrong = NewCollectBundle {
        sha256: digest(b"not the bundle"),
        ..announce(run, repo, &bytes)
    };
    assert!(access.begin(fence, &wrong).await.expect("begin"));
    for (seq, part) in bytes.chunks(COLLECT_BUNDLE_CHUNK).enumerate() {
        access
            .put_chunk(
                fence,
                run,
                repo,
                u32::try_from(seq).expect("seq"),
                part.to_vec(),
            )
            .await
            .expect("put chunk");
    }
    assert!(is_constraint(&access.finish(fence, run, repo).await));
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert!(!meta.complete, "a wrong digest completes nothing");

    // A chunk short: 2 of 3 arrive.
    let new = announce(run, repo, &bytes);
    assert!(access.begin(fence, &new).await.expect("begin"));
    let parts: Vec<&[u8]> = bytes.chunks(COLLECT_BUNDLE_CHUNK).collect();
    for (seq, part) in parts.iter().take(2).enumerate() {
        access
            .put_chunk(
                fence,
                run,
                repo,
                u32::try_from(seq).expect("seq"),
                part.to_vec(),
            )
            .await
            .expect("put chunk");
    }
    assert!(is_constraint(&access.finish(fence, run, repo).await));
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((meta.chunks, meta.complete), (2, false));

    // The missing chunk lands and the same upload completes.
    access
        .put_chunk(fence, run, repo, 2, parts[2].to_vec())
        .await
        .expect("put the last chunk");
    assert!(access.finish(fence, run, repo).await.expect("finish"));
}

async fn put_chunk_refuses_a_repeat_a_gap_an_oversize_chunk_and_an_unopened_upload<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-refused-chunk").await;
    let bytes = payload(600 * 1024);
    let parts: Vec<&[u8]> = bytes.chunks(COLLECT_BUNDLE_CHUNK).collect();

    assert!(
        matches!(
            access
                .put_chunk(fence, run, repo, 0, parts[0].to_vec())
                .await,
            Err(StoreError::NotFound { .. }) | Err(StoreError::Constraint(_))
        ),
        "a chunk before `begin` is refused"
    );
    assert!(
        access
            .begin(fence, &announce(run, repo, &bytes))
            .await
            .expect("begin")
    );

    assert!(
        is_constraint(
            &access
                .put_chunk(fence, run, repo, 1, parts[1].to_vec())
                .await
        ),
        "a chunk past the next one is refused"
    );
    access
        .put_chunk(fence, run, repo, 0, parts[0].to_vec())
        .await
        .expect("chunk 0");
    assert!(
        is_constraint(
            &access
                .put_chunk(fence, run, repo, 0, parts[0].to_vec())
                .await
        ),
        "a repeated seq is refused"
    );
    assert!(
        is_constraint(
            &access
                .put_chunk(fence, run, repo, 1, vec![0; COLLECT_BUNDLE_CHUNK + 1])
                .await
        ),
        "an oversize chunk is refused"
    );
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!(
        (meta.chunks, meta.complete),
        (1, false),
        "refusals write nothing"
    );
}

async fn a_stale_fence_writes_nothing<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-stale-fence").await;
    let stale = StepFence::Lease(Uuid::now_v7());
    let bytes = payload(1000);
    let new = announce(run, repo, &bytes);

    assert!(!access.begin(stale, &new).await.expect("stale begin"));
    assert_eq!(access.meta(run, repo).await.expect("meta"), None);

    assert!(access.begin(fence, &new).await.expect("begin"));
    assert!(
        matches!(
            access.put_chunk(stale, run, repo, 0, bytes.clone()).await,
            Err(StoreError::Fenced { .. })
        ),
        "a stale chunk is fenced"
    );
    access
        .put_chunk(fence, run, repo, 0, bytes.clone())
        .await
        .expect("chunk 0");
    assert!(!access.finish(stale, run, repo).await.expect("stale finish"));
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((meta.chunks, meta.complete), (1, false));
    assert!(access.finish(fence, run, repo).await.expect("finish"));
}

async fn begin_twice_replaces_the_first<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-replaced").await;
    let first = payload(2000);
    assert!(
        access
            .begin(fence, &announce(run, repo, &first))
            .await
            .expect("begin")
    );
    access
        .put_chunk(fence, run, repo, 0, first.clone())
        .await
        .expect("chunk");

    let second = payload(3000);
    let new = NewCollectBundle {
        tip: "3333333333333333333333333333333333333333".to_owned(),
        ..announce(run, repo, &second)
    };
    assert!(access.begin(fence, &new).await.expect("begin again"));
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((meta.chunks, meta.complete, meta.size), (0, false, 3000));
    assert_eq!(meta.tip, new.tip);
    access
        .put_chunk(fence, run, repo, 0, second)
        .await
        .expect("chunk of the second upload");
    assert!(access.finish(fence, run, repo).await.expect("finish"));
}

async fn drop_bundle_is_idempotent<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-dropped").await;
    let bytes = payload(500);
    assert!(
        access
            .begin(fence, &announce(run, repo, &bytes))
            .await
            .expect("begin")
    );
    access
        .put_chunk(fence, run, repo, 0, bytes)
        .await
        .expect("chunk");
    assert!(access.finish(fence, run, repo).await.expect("finish"));
    access.drop_bundle(run, repo).await.expect("drop");
    assert_eq!(access.meta(run, repo).await.expect("meta"), None);
    assert_eq!(access.read_chunk(run, repo, 0).await.expect("read"), None);
    access.drop_bundle(run, repo).await.expect("drop again");
    access
        .drop_bundle(RunId::new(), RepoId::new())
        .await
        .expect("drop an unknown pair");
}

async fn empty_marker_finishes_without_chunks<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-empty-marker").await;
    let marker = NewCollectBundle {
        run,
        repo,
        tip: BASE.to_owned(),
        base: BASE.to_owned(),
        size: 0,
        sha256: EMPTY_SHA256.to_owned(),
    };
    assert!(access.begin(fence, &marker).await.expect("begin"));
    assert!(access.finish(fence, run, repo).await.expect("finish"));
    let meta = access.meta(run, repo).await.expect("meta").expect("a row");
    assert_eq!((meta.chunks, meta.complete, meta.size), (0, true, 0));
    assert_eq!(access.read_chunk(run, repo, 0).await.expect("read"), None);
}

async fn begin_refuses_a_bad_announcement<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, _) = enrolled_running_run(store, "bundle-bad-announcement").await;
    let bytes = payload(100);
    let good = announce(run, repo, &bytes);
    let bad = [
        // Zero bytes with a tip past the base.
        NewCollectBundle {
            size: 0,
            sha256: EMPTY_SHA256.to_owned(),
            ..good.clone()
        },
        // Bytes with a tip equal to the base.
        NewCollectBundle {
            tip: BASE.to_owned(),
            ..good.clone()
        },
        // Over the cap.
        NewCollectBundle {
            size: ENROLLED_BUNDLE_CAP + 1,
            ..good.clone()
        },
        // Malformed hashes.
        NewCollectBundle {
            tip: "abc".to_owned(),
            ..good.clone()
        },
        NewCollectBundle {
            sha256: "abc".to_owned(),
            ..good.clone()
        },
        // A repo that is not one.
        NewCollectBundle {
            repo: RepoId::new(),
            ..good.clone()
        },
        // A real repo the run's prepare never recorded: the bundle belongs to a run_collect row.
        NewCollectBundle {
            repo: fresh_repo(store, "bundle-unprepared").await,
            ..good.clone()
        },
    ];
    for new in &bad {
        assert!(
            is_constraint(&access.begin(fence, new).await),
            "{new:?} is refused"
        );
        assert_eq!(access.meta(new.run, new.repo).await.expect("meta"), None);
    }
    assert!(
        access
            .begin(fence, &good)
            .await
            .expect("the good one opens")
    );
}

async fn hand_over_collect_moves_a_parked_enrolled_run<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let (run, repo, fence, (worker_box, _)) = enrolled_running_run(store, "hand-over-parked").await;
    let StepFence::Lease(owner) = fence else {
        unreachable!("the fixture leases its run");
    };
    park_at_collect(store, run, repo, owner, true).await;
    let parked = run_of(store, run).await;
    assert_eq!(parked.status, RunStatus::AwaitingApproval);
    assert_eq!(parked.executing_box_id, Some(worker_box));
    assert!(!parked.is_driven(), "the worker holds the parked run");

    assert!(
        access
            .hand_over_collect(run, ids::BOX)
            .await
            .expect("hand over")
    );
    let handed = run_of(store, run).await;
    assert_eq!(handed.executing_box_id, Some(ids::BOX));
    assert!(handed.is_driven(), "the collecting box now drives the run");
    assert_eq!(handed.status, RunStatus::AwaitingApproval);

    assert!(
        access
            .hand_over_collect(run, ids::BOX)
            .await
            .expect("hand over again"),
        "a repeat answers true"
    );
    assert_eq!(run_of(store, run).await, handed, "and changes nothing");
}

async fn hand_over_collect_answers_false_for_every_other_run<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);

    // A running enrolled run.
    let (running, _, _, _) = enrolled_running_run(store, "hand-over-running").await;
    // An enrolled run parked with no `run_collect` row.
    let (bare, bare_repo, bare_fence, _) = enrolled_bare_run(store, "hand-over-bare").await;
    let StepFence::Lease(bare_owner) = bare_fence else {
        unreachable!("the fixture leases its run");
    };
    park_at_collect(store, bare, bare_repo, bare_owner, false).await;
    // A parked docker run driven by the fixture machine.
    let docker = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "hand-over-docker".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("docker target");
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "hand-over-docker-box".to_owned(),
            target: docker.id,
        })
        .await
        .expect("child box");
    let docker_repo = fresh_repo(store, "hand-over-docker").await;
    let (docker_run, docker_owner) = claimed_run(
        store,
        "hand-over-docker",
        docker_repo,
        (child, docker.id),
        Some(ids::BOX),
        ids::BOX,
    )
    .await;
    park_at_collect(store, docker_run, docker_repo, docker_owner, true).await;
    // A parked ssh run driven by the fixture machine.
    let ssh = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "hand-over-ssh".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({}),
        })
        .await
        .expect("ssh target");
    let remote = BoxId::new();
    store
        .bind_remote_box(NewRemoteBox {
            id: remote,
            owner: ids::BOX,
            hostname: "hand-over-ssh-host".to_owned(),
            os_family: OsFamily::Linux,
            target: ssh.id,
        })
        .await
        .expect("remote box");
    let ssh_repo = fresh_repo(store, "hand-over-ssh").await;
    let (ssh_run, ssh_owner) = claimed_run(
        store,
        "hand-over-ssh",
        ssh_repo,
        (remote, ssh.id),
        Some(ids::BOX),
        ids::BOX,
    )
    .await;
    park_at_collect(store, ssh_run, ssh_repo, ssh_owner, true).await;

    for (what, run) in [
        ("running", running),
        ("no run_collect", bare),
        ("docker", docker_run),
        ("ssh", ssh_run),
        ("unknown", RunId::new()),
    ] {
        let before = ReadStore::run(store, run).await.expect("read run");
        assert!(
            !access
                .hand_over_collect(run, ids::BOX)
                .await
                .expect("hand over"),
            "{what}: nothing to hand over"
        );
        assert_eq!(
            ReadStore::run(store, run).await.expect("read run"),
            before,
            "{what}: nothing changed"
        );
    }
}

async fn hand_over_collect_answers_false_for_a_run_parked_at_a_gate<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    // An enrolled run whose prepare recorded its `run_collect` row (`prepared`) and which an
    // ordinary step approval gate parks long before its collect stage.
    let (run, _, fence, _) = enrolled_running_run(store, "hand-over-gate").await;
    let gate = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "review".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create the gated step")
        .id;
    assert!(
        store
            .transition_step(
                gate,
                StepStatus::Pending,
                StepStatus::Running,
                Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
            )
            .await
            .expect("start the gated step")
    );
    assert_eq!(
        store.park_step(fence, gate).await.expect("park"),
        ParkOutcome::Parked
    );
    let parked = run_of(store, run).await;
    assert_eq!(parked.status, RunStatus::AwaitingApproval);

    assert!(
        !access
            .hand_over_collect(run, ids::BOX)
            .await
            .expect("hand over"),
        "a run parked at a step gate is not at its collect stage"
    );
    assert_eq!(run_of(store, run).await, parked, "and nothing changed");
}

async fn hand_over_collect_answers_false_for_an_unknown_box<S>(store: &S)
where
    S: WriteStore + ServerStore + WorkerHost,
{
    let access = access(store);
    let run = parked_enrolled_run(store, "hand-over-unknown-box").await;
    let parked = run_of(store, run).await;
    assert_eq!(parked.status, RunStatus::AwaitingApproval);

    assert!(
        !access
            .hand_over_collect(run, BoxId::new())
            .await
            .expect("an unknown box is an answer, not an error"),
        "a box that does not exist takes nothing"
    );
    assert_eq!(run_of(store, run).await, parked, "and nothing changed");
}
