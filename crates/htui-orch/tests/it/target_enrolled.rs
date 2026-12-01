//! MOD-47 M3 T5b (D2-D4): an enrolled box's own targets ([`enrolled_targets`]) over a real `git`,
//! a [`LocalChannel`] rooted in a temporary directory and `MemStore` as the bundle store.
//!
//! Every case opens with [`skip_without_git`] and passes on a box without one.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use htui_agent::target_channel::STAND_IN_MARKER;
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    BoxId, CollectBundleMeta, EMPTY_SHA256, GraphSnapshot, NewCollectBundle, NewRepo, NewRun,
    NewRunCollect, RepoId, RunId, RunMode, Target, TargetBinding, TargetId, TargetKind, Vcs,
};
use htui_core::store::{
    CollectBundleAccess, CollectBundleFuture, MemStore, ReadStore as _, StepFence, StoreError,
    WriteStore as _,
};
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::git::{Cli, SCRUBBED_ENV, branch_target};
use htui_orch::skip_without_git;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::enrolled::{
    EnrolledParts, EnrolledTargets, UPLOAD_ONLY_REFUSAL, enrolled_targets,
};
use htui_orch::target::ops::{
    CollectRepo, PlaceRepo, PrepareRepo, StagedCollect, TargetOps, run_branch, target_dir,
};
use htui_orch::target::seed::{PUSH_REFUSED, PrepareRefusal};

fn binding() -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: TargetId::new(),
            name: "an enrolled target".to_owned(),
            kind: TargetKind::Enrolled,
            locator: serde_json::json!({}),
            box_id: None,
            probed_at: Some(now),
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now,
            updated_at: now,
        },
        bound: None,
        host: None,
    }
}

/// One test's directories and rows.
struct World {
    _root: tempfile::TempDir,
    /// The enrolled box's own checkout of the repo.
    host: PathBuf,
    /// The directory the enrolled targets work under.
    run_root: PathBuf,
    /// A home with no configuration, for the oracle `git`.
    oracle_home: PathBuf,
    base: String,
    store: Arc<MemStore>,
    repo: RepoId,
    run: RunId,
    owner: uuid::Uuid,
    cli: Cli,
}

async fn world() -> Option<World> {
    let cli = skip_without_git!()?;
    let root = tempfile::tempdir().expect("a temporary directory");
    let host = root.path().join("host");
    let run_root = root.path().join("run-root");
    let oracle_home = root.path().join("oracle-home");
    std::fs::create_dir_all(&oracle_home).expect("a directory");
    let base = repo_with_one_commit(&host);
    let store = Arc::new(MemStore::demo());
    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "enrolled".to_owned(),
            vcs: Vcs::Git,
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
        })
        .await
        .expect("a repo")
        .id;
    let (run, owner) = claimed_run(&store).await;
    // The bundle references the repo's `run_collect` row, which prepare writes (F1).
    store
        .record_prepared(
            StepFence::Lease(owner),
            &NewRunCollect {
                run_id: run,
                repo_id: repo,
                target_dir: target_dir(run, repo),
                run_branch: run_branch(run),
                base: base.clone(),
                local_branch: run_branch(run),
            },
        )
        .await
        .expect("the run's collect row");
    Some(World {
        _root: root,
        host,
        run_root,
        oracle_home,
        base,
        store,
        repo,
        run,
        owner,
        cli,
    })
}

/// A claimed run of the seeded item, and the lease owner its worker holds.
async fn claimed_run(store: &MemStore) -> (RunId, uuid::Uuid) {
    let snapshot: GraphSnapshot = serde_json::from_value(
        demo_data()
            .runs
            .into_iter()
            .find(|row| row.id == ids::RUN_1)
            .expect("the fixture holds RUN_1")
            .graph_snapshot
            .expect("RUN_1 carries a snapshot"),
    )
    .expect("a snapshot");
    let item = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("a read")
        .expect("the seeded item");
    let run = store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
            project_id: item.project_id,
            item_id: item.id,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: item.created_by,
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: Utc::now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the item queues")
        .id;
    let owner = uuid::Uuid::now_v7();
    let claim = store
        .claim_run(
            run,
            ids::BOX,
            owner,
            Utc::now(),
            chrono::TimeDelta::hours(1),
        )
        .await
        .expect("a claim");
    assert!(claim.is_admitted(), "{claim}");
    (run, owner)
}

impl World {
    fn git(&self, dir: &Path, args: &[&str]) -> Output {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(dir).args(args);
        for key in SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .env_remove(STAND_IN_MARKER)
            .env("HOME", &self.oracle_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("git runs")
    }

    fn stdout(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git(dir, args);
        assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
        String::from_utf8(out.stdout)
            .expect("utf-8")
            .trim()
            .to_owned()
    }

    fn parts(&self, checkouts: &[(RepoId, &Path)], bundle_cap: u64) -> EnrolledParts {
        EnrolledParts {
            box_id: ids::BOX,
            server_id: "a-server".to_owned(),
            checkouts: checkouts
                .iter()
                .map(|(repo, path)| (*repo, path.to_path_buf()))
                .collect(),
            run_root: self.run_root.clone(),
            tools: None,
            bundles: Some(Arc::clone(&self.store) as Arc<dyn CollectBundleAccess>),
            bundle_cap,
            owner: self.owner,
        }
    }

    /// The worker's targets, cloning from this box's checkout.
    fn worker(&self) -> Arc<dyn TargetOps> {
        enrolled_targets(self.parts(&[(self.repo, &self.host)], 1 << 20))
    }

    fn prepare_req(&self, remote_url: Option<String>) -> PrepareRepo {
        PrepareRepo {
            run: self.run,
            repo: self.repo,
            base_branch: "main".to_owned(),
            remote_url,
            target_dir: target_dir(self.run, self.repo),
            run_branch: run_branch(self.run),
        }
    }

    fn clone_dir(&self) -> PathBuf {
        self.run_root.join(target_dir(self.run, self.repo))
    }

    fn collect_req(&self, base: &str) -> CollectRepo {
        CollectRepo {
            run: self.run,
            repo: self.repo,
            target_dir: target_dir(self.run, self.repo),
            run_branch: run_branch(self.run),
            base: base.to_owned(),
            local_branch: run_branch(self.run),
            extra_confirm_paths: Vec::new(),
            consent: None,
        }
    }

    /// A commit on the run branch of the worker's clone.
    fn commit(&self, name: &str, body: &str) -> String {
        let dir = self.clone_dir();
        std::fs::write(dir.join(name), body).expect("the file is written");
        self.stdout(&dir, &["add", "--", name]);
        self.stdout(
            &dir,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                name,
            ],
        );
        self.stdout(&dir, &["rev-parse", "HEAD"])
    }

    async fn meta(&self) -> Option<CollectBundleMeta> {
        self.store.meta(self.run, self.repo).await.expect("meta")
    }

    /// The files of the run root that are bundles.
    fn bundle_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.run_root)
            .map(|entries| {
                entries
                    .map(|entry| entry.expect("an entry").path())
                    .filter(|path| path.extension().is_some_and(|ext| ext == "bundle"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A second checkout of the repo, as the person's box holds it.
    fn second_checkout(&self) -> PathBuf {
        let second = self.run_root.parent().expect("a parent").join("second");
        let host = self.host.display().to_string();
        let out = self.git(
            self.run_root.parent().expect("a parent"),
            &["clone", "--quiet", &host, &second.display().to_string()],
        );
        assert!(out.status.success(), "clone: {out:?}");
        second
    }
}

fn assert_a_run_clone(world: &World, base: &str) {
    let dir = world.clone_dir();
    assert_eq!(
        world.stdout(
            &dir,
            &[
                "rev-parse",
                &format!("refs/heads/{}", run_branch(world.run))
            ]
        ),
        base
    );
    assert_eq!(
        world.stdout(&dir, &["symbolic-ref", "--short", "HEAD"]),
        run_branch(world.run)
    );
    assert_eq!(
        world.stdout(&dir, &["config", "remote.origin.pushurl"]),
        PUSH_REFUSED
    );
    assert_eq!(world.stdout(&dir, &["config", "htui.seededBase"]), base);
    assert_eq!(
        std::fs::read_to_string(dir.join("f")).expect("the tree is checked out"),
        "first\n"
    );
    let push = world.git(&dir, &["push", "origin", "HEAD"]);
    assert!(!push.status.success(), "a push left the clone: {push:?}");
}

#[tokio::test]
async fn prepare_clones_the_boxs_own_checkout() {
    let Some(world) = world().await else { return };
    let seeded = world
        .worker()
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    assert_eq!(seeded.base, world.base);
    assert!(!seeded.reused);
    assert_a_run_clone(&world, &world.base);
}

#[tokio::test]
async fn prepare_clones_the_remote_when_the_box_has_no_checkout() {
    let Some(world) = world().await else { return };
    let remote = world
        .run_root
        .parent()
        .expect("a parent")
        .join("remote.git");
    let out = world.git(
        &world.host,
        &[
            "clone",
            "--quiet",
            "--bare",
            ".",
            &remote.display().to_string(),
        ],
    );
    assert!(out.status.success(), "bare clone: {out:?}");
    let url = format!("file://{}", remote.display());
    let targets = enrolled_targets(world.parts(&[], 1 << 20));
    let seeded = targets
        .prepare(&binding(), &world.prepare_req(Some(url.clone())))
        .await
        .expect("prepare");
    assert_eq!(seeded.base, world.base);
    assert_a_run_clone(&world, &world.base);
    assert_eq!(
        world.stdout(&world.clone_dir(), &["remote", "get-url", "origin"]),
        url
    );
}

#[tokio::test]
async fn prepare_without_a_checkout_or_a_remote_names_both() {
    let Some(world) = world().await else { return };
    let targets = enrolled_targets(world.parts(&[], 1 << 20));
    let err = targets
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect_err("nothing to clone from");
    assert!(
        matches!(err, PrepareRefusal::NoSource { repo } if repo == world.repo),
        "{err:?}"
    );
    let sentence = err.to_string();
    assert!(
        sentence.contains("checkout") && sentence.contains("remote URL"),
        "{sentence}"
    );
    assert!(!world.clone_dir().exists());
}

#[tokio::test]
async fn prepare_refuses_a_remote_url_with_a_token() {
    let Some(world) = world().await else { return };
    let err = world
        .worker()
        .prepare(
            &binding(),
            &world.prepare_req(Some(
                "https://token@example.invalid/org/repo.git".to_owned(),
            )),
        )
        .await
        .expect_err("a credential in the URL");
    assert!(
        matches!(&err, PrepareRefusal::CredentialInUrl { host } if host == "example.invalid"),
        "{err:?}"
    );
    assert!(!world.clone_dir().exists());
}

#[tokio::test]
async fn a_failing_clone_is_a_clone_failure() {
    let Some(world) = world().await else { return };
    let missing = world.run_root.parent().expect("a parent").join("nowhere");
    let targets = enrolled_targets(world.parts(&[(world.repo, &missing)], 1 << 20));
    let err = targets
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect_err("no such checkout");
    assert!(
        matches!(err, PrepareRefusal::CloneFailed { repo, .. } if repo == world.repo),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_second_prepare_reuses_the_clone_and_an_unfinished_one_is_cleared() {
    let Some(world) = world().await else { return };
    let targets = world.worker();
    let req = world.prepare_req(None);
    targets.prepare(&binding(), &req).await.expect("prepare");
    let tip = world.commit("g", "second\n");
    let again = targets
        .prepare(&binding(), &req)
        .await
        .expect("prepare again");
    assert!(again.reused);
    assert_eq!(again.base, world.base);
    assert_eq!(
        world.stdout(&world.clone_dir(), &["rev-parse", "HEAD"]),
        tip,
        "work is kept"
    );

    // A clone that never got its marker: cleared once, made again.
    world.stdout(
        &world.clone_dir(),
        &["config", "--unset", "htui.seededBase"],
    );
    let remade = targets
        .prepare(&binding(), &req)
        .await
        .expect("prepare over an unfinished one");
    assert!(!remade.reused);
    assert_a_run_clone(&world, &world.base);
}

#[tokio::test]
async fn open_release_and_held_keep_the_runs_directory() {
    let Some(world) = world().await else { return };
    let targets = world.worker();
    let binding = binding();
    assert!(targets.held().await.expect("held").is_empty());
    targets.open(&binding, world.run).await.expect("open");
    targets.open(&binding, world.run).await.expect("open again");
    assert!(
        world
            .run_root
            .join("htui-runs")
            .join(world.run.to_string())
            .is_dir()
    );
    assert_eq!(targets.held().await.expect("held"), [world.run]);
    assert_eq!(
        targets.clone_path(&binding, "htui-runs/a/b"),
        world.run_root.join("htui-runs/a/b")
    );
    targets.release(world.run).await.expect("release");
    targets.release(world.run).await.expect("release again");
    assert!(targets.held().await.expect("held").is_empty());
    assert!(
        !world
            .run_root
            .join("htui-runs")
            .join(world.run.to_string())
            .exists()
    );
}

#[tokio::test]
async fn place_is_the_box_itself() {
    let Some(world) = world().await else { return };
    let targets = world.worker();
    let place = targets
        .place(
            &binding(),
            world.run,
            &[PlaceRepo {
                repo: world.repo,
                name: "enrolled".to_owned(),
                clone: target_dir(world.run, world.repo),
            }],
        )
        .await
        .expect("a place")
        .expect("always Some");
    assert!(place.session.is_none());
}

#[tokio::test]
async fn a_staged_branch_collects_into_a_second_checkout() {
    let Some(world) = world().await else { return };
    let worker = world.worker();
    worker
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    let tip = world.commit("g", "second\n");
    let req = world.collect_req(&world.base);

    let staged = worker
        .stage_collect(&binding(), &req)
        .await
        .expect("staged");
    let StagedCollect::Staged {
        tip: staged_tip,
        size,
    } = staged
    else {
        panic!("expected a staged bundle, got {staged:?}");
    };
    assert_eq!(staged_tip, tip);
    let meta = world.meta().await.expect("the bundle is stored");
    assert!(meta.complete);
    assert_eq!(
        (meta.size, meta.tip.as_str(), meta.base.as_str()),
        (size, tip.as_str(), world.base.as_str())
    );
    assert!(world.bundle_files().is_empty(), "the quarantine file stays");

    let second = world.second_checkout();
    let person = enrolled_targets(world.parts(&[(world.repo, &second)], 1 << 20));
    let outcome = person.collect(&binding(), &req).await.expect("collect");
    assert_eq!(outcome, CollectOutcome::Created { tip: tip.clone() });
    assert_eq!(
        branch_target(&second, &run_branch(world.run)).expect("reads"),
        Some(tip)
    );
    assert!(world.meta().await.is_none(), "the rows go with the collect");
    assert!(world.bundle_files().is_empty());
}

#[tokio::test]
async fn no_commits_uploads_only_the_marker() {
    let Some(world) = world().await else { return };
    let worker = world.worker();
    worker
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    let req = world.collect_req(&world.base);

    let staged = worker
        .stage_collect(&binding(), &req)
        .await
        .expect("staged");
    assert_eq!(staged, StagedCollect::Nothing);
    let meta = world.meta().await.expect("the marker is stored");
    assert!(meta.complete);
    assert_eq!(
        (meta.size, meta.chunks, meta.sha256.as_str()),
        (0, 0, EMPTY_SHA256)
    );
    assert_eq!(meta.tip, world.base);

    let second = world.second_checkout();
    let person = enrolled_targets(world.parts(&[(world.repo, &second)], 1 << 20));
    assert_eq!(
        person.collect(&binding(), &req).await.expect("collect"),
        CollectOutcome::Nothing
    );
    assert!(world.meta().await.is_none());
}

#[tokio::test]
async fn an_oversize_branch_is_refused_and_nothing_is_uploaded() {
    let Some(world) = world().await else { return };
    let worker = enrolled_targets(world.parts(&[(world.repo, &world.host)], 100));
    worker
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    world.commit("g", &"x".repeat(4096));
    let err = worker
        .stage_collect(&binding(), &world.collect_req(&world.base))
        .await
        .expect_err("over the cap");
    assert!(
        matches!(err, CollectRefusal::BundleTooLarge { cap: 100, .. }),
        "{err:?}"
    );
    assert!(world.meta().await.is_none());
    assert!(world.bundle_files().is_empty());
}

#[tokio::test]
async fn a_host_with_no_store_refuses_both_verbs_as_no_bundle() {
    let Some(world) = world().await else { return };
    let mut parts = world.parts(&[(world.repo, &world.host)], 1 << 20);
    parts.bundles = None;
    let targets = enrolled_targets(parts);
    let req = world.collect_req(&world.base);
    let staged = targets
        .stage_collect(&binding(), &req)
        .await
        .expect_err("no store");
    let collected = targets
        .collect(&binding(), &req)
        .await
        .expect_err("no store");
    assert!(
        matches!(staged, CollectRefusal::NoBundle { .. }),
        "{staged:?}"
    );
    assert!(
        matches!(collected, CollectRefusal::NoBundle { .. }),
        "{collected:?}"
    );
}

#[tokio::test]
async fn a_branch_that_is_not_there_is_refused() {
    let Some(world) = world().await else { return };
    let worker = world.worker();
    worker
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    let mut req = world.collect_req(&world.base);
    req.run_branch = "htui/run/other".to_owned();
    let err = worker
        .stage_collect(&binding(), &req)
        .await
        .expect_err("no branch");
    assert!(matches!(err, CollectRefusal::NoBranch { .. }), "{err:?}");
}

/// The store, except that `begin` never answers.
#[derive(Debug)]
struct StuckBegin {
    inner: Arc<MemStore>,
    reached: Arc<AtomicBool>,
}

impl CollectBundleAccess for StuckBegin {
    fn begin(&self, _fence: StepFence, _new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        self.reached.store(true, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }

    fn put_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> CollectBundleFuture<'_, ()> {
        self.inner.put_chunk(fence, run, repo, seq, data)
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        self.inner.finish(fence, run, repo)
    }

    fn meta(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        self.inner.meta(run, repo)
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        self.inner.read_chunk(run, repo, seq)
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        self.inner.drop_bundle(run, repo)
    }

    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool> {
        self.inner.hand_over_collect(run, to)
    }
}

#[tokio::test]
async fn the_quarantine_file_is_gone_after_a_dropped_future() {
    let Some(world) = world().await else { return };
    let reached = Arc::new(AtomicBool::new(false));
    let mut parts = world.parts(&[(world.repo, &world.host)], 1 << 20);
    parts.bundles = Some(Arc::new(StuckBegin {
        inner: Arc::clone(&world.store),
        reached: Arc::clone(&reached),
    }));
    let targets = EnrolledTargets::new(parts, world.cli.clone());
    targets
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect("prepare");
    world.commit("g", "second\n");
    let req = world.collect_req(&world.base);

    let stuck = tokio::time::timeout(
        Duration::from_secs(2),
        targets.stage_collect(&binding(), &req),
    )
    .await;
    assert!(stuck.is_err(), "the upload cannot finish");
    assert!(
        reached.load(Ordering::SeqCst),
        "the bundle was made before it stuck"
    );
    assert!(
        world.bundle_files().is_empty(),
        "{:?}",
        world.bundle_files()
    );
}

/// The store, except that `meta` answers a `Constraint` of `answer`.
#[derive(Debug)]
struct MetaConstraint {
    inner: Arc<MemStore>,
    answer: String,
}

impl CollectBundleAccess for MetaConstraint {
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        self.inner.begin(fence, new)
    }

    fn put_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> CollectBundleFuture<'_, ()> {
        self.inner.put_chunk(fence, run, repo, seq, data)
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        self.inner.finish(fence, run, repo)
    }

    fn meta(
        &self,
        _run: RunId,
        _repo: RepoId,
    ) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        let answer = self.answer.clone();
        Box::pin(async move { Err(StoreError::Constraint(answer)) })
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        self.inner.read_chunk(run, repo, seq)
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        self.inner.drop_bundle(run, repo)
    }

    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool> {
        self.inner.hand_over_collect(run, to)
    }
}

/// F2: only the upload-only adapter's own sentence reads as "no bundle"; any other
/// `Constraint` of `meta` is a real refusal and is not hidden.
#[tokio::test]
async fn only_the_upload_only_marker_reads_as_no_bundle() {
    let Some(world) = world().await else { return };
    assert_eq!(UPLOAD_ONLY_REFUSAL, "not available to an enrolled worker");
    let collect_with = async |answer: &str| {
        let mut parts = world.parts(&[(world.repo, &world.host)], 1 << 20);
        parts.bundles = Some(Arc::new(MetaConstraint {
            inner: Arc::clone(&world.store),
            answer: answer.to_owned(),
        }));
        enrolled_targets(parts)
            .collect(&binding(), &world.collect_req(&world.base))
            .await
            .expect_err("no bundle to collect")
    };
    let marker = collect_with(UPLOAD_ONLY_REFUSAL).await;
    assert!(
        matches!(marker, CollectRefusal::NoBundle { .. }),
        "{marker:?}"
    );
    let real = collect_with("a real constraint failed").await;
    assert!(!matches!(real, CollectRefusal::NoBundle { .. }), "{real:?}");
    assert!(
        real.to_string().contains("a real constraint failed"),
        "{real}"
    );
}

/// F2: a run's directory (and `htui-runs` above it) is made private to its user.
#[cfg(unix)]
#[tokio::test]
async fn the_runs_directory_is_made_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(world) = world().await else { return };
    world
        .worker()
        .open(&binding(), world.run)
        .await
        .expect("open");
    let runs = world.run_root.join("htui-runs");
    for dir in [runs.clone(), runs.join(world.run.to_string())] {
        let mode = std::fs::metadata(&dir)
            .expect("the directory is there")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "{dir:?}");
    }
}

/// F2: a remote URL that starts with `-` is stored as the origin's URL, never parsed as an
/// option of `git remote set-url`.
#[tokio::test]
async fn a_remote_url_that_starts_with_a_dash_is_not_an_option() {
    let Some(world) = world().await else { return };
    let url = "-oProxyCommand=false".to_owned();
    world
        .worker()
        .prepare(&binding(), &world.prepare_req(Some(url.clone())))
        .await
        .expect("prepare");
    assert_eq!(
        world.stdout(&world.clone_dir(), &["remote", "get-url", "origin"]),
        url
    );
}

/// F2: a base branch the box's checkout holds only as a remote-tracking ref is not in the clone:
/// the refusal names it.
#[tokio::test]
async fn a_base_held_only_as_a_remote_ref_is_named_in_the_refusal() {
    let Some(world) = world().await else { return };
    let second = world.second_checkout();
    let detached = world.git(&second, &["checkout", "--quiet", "--detach"]);
    assert!(detached.status.success(), "{detached:?}");
    let dropped = world.git(&second, &["branch", "-D", "main"]);
    assert!(dropped.status.success(), "{dropped:?}");
    let targets = enrolled_targets(world.parts(&[(world.repo, &second)], 1 << 20));
    let err = targets
        .prepare(&binding(), &world.prepare_req(None))
        .await
        .expect_err("the base is not in the clone");
    assert!(matches!(err, PrepareRefusal::CloneFailed { .. }), "{err:?}");
    assert!(err.to_string().contains("`main`"), "{err}");
}
