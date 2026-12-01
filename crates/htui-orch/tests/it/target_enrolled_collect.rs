//! MOD-47 M3 T5a: an enrolled run's branch comes back as a bundle through the store
//! ([`collect_uploaded`], D3), settled by the same checks as `collect` over a file; and the
//! enrolled side of [`KindTargets`] ([`TargetOps::stage_collect`]).
//!
//! The bundle is made by real `git` in a clone of this box's checkout and uploaded through
//! `MemStore` as [`CollectBundleAccess`]. Every case opens with [`skip_without_git`] and
//! passes on a box without one, and every case ends on [`World::assert_clean`]: nothing of the
//! download or the object quarantine remains in the scratch.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::Utc;
use htui_agent::target_channel::{ChannelError, STAND_IN_MARKER};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    BoxId, COLLECT_BUNDLE_CHUNK, CollectBundleMeta, EMPTY_SHA256, GraphSnapshot, NewCollectBundle,
    NewRepo, NewRun, NewRunCollect, RepoId, RunId, RunMode, Target, TargetBinding, TargetId,
    TargetKind, Vcs,
};
use htui_core::prompt::digest::sha256_hex_bytes;
use htui_core::store::{
    CollectBundleAccess, CollectBundleFuture, MemStore, ReadStore as _, StepFence, WriteStore as _,
};
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::git::{Cli, SCRUBBED_ENV, branch_target, has_commit};
use htui_orch::skip_without_git;
use htui_orch::target::bundle::BundleRefusal;
use htui_orch::target::collect::{
    COLLECT_CAP, CollectOutcome, CollectRefusal, Consent, bundle_too_large, missing_prerequisite,
    no_bundle,
};
use htui_orch::target::enrolled_collect::collect_uploaded;
use htui_orch::target::kinds::KindTargets;
use htui_orch::target::ops::{
    CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, StagedCollect, TargetOps, target_dir,
};
use htui_orch::target::seed::{PrepareRefusal, Seeded};

const RUN_BRANCH: &str = "htui/run/one";

/// One test's directories: this box's checkout, the clone the worker made its commits in, the
/// scratch the download goes to, and an empty home the oracle `git` runs under.
struct World {
    _root: tempfile::TempDir,
    host: PathBuf,
    work: PathBuf,
    scratch: PathBuf,
    oracle_home: PathBuf,
    base: String,
    store: Arc<MemStore>,
    repo: RepoId,
    run: RunId,
    fence: StepFence,
}

async fn world() -> Option<(Cli, World)> {
    let cli = skip_without_git!()?;
    let root = tempfile::tempdir().expect("a temporary directory");
    let host = root.path().join("host");
    let work = root.path().join("work");
    let scratch = root.path().join("scratch");
    let oracle_home = root.path().join("oracle-home");
    for dir in [&scratch, &oracle_home] {
        std::fs::create_dir_all(dir).expect("a directory");
    }
    let base = repo_with_one_commit(&host);
    let store = Arc::new(MemStore::demo());
    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "enrolled-collect".to_owned(),
            vcs: Vcs::Git,
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
        })
        .await
        .expect("a repo")
        .id;
    let (run, fence) = claimed_run(&store).await;
    // A bundle is keyed to the repo's `run_collect` row, which prepare writes (F1).
    store
        .record_prepared(
            fence,
            &NewRunCollect {
                run_id: run,
                repo_id: repo,
                target_dir: target_dir(run, repo),
                run_branch: RUN_BRANCH.to_owned(),
                base: base.clone(),
                local_branch: RUN_BRANCH.to_owned(),
            },
        )
        .await
        .expect("the run's collect row");
    let world = World {
        _root: root,
        host,
        work,
        scratch,
        oracle_home,
        base,
        store,
        repo,
        run,
        fence,
    };
    let host = world.host.display().to_string();
    let work = world.work.display().to_string();
    let out = world.git(&world.host, &["clone", "--quiet", &host, &work]);
    assert!(out.status.success(), "clone: {out:?}");
    world.stdout(&world.work, &["checkout", "--quiet", "-b", RUN_BRANCH]);
    Some((cli, world))
}

/// A claimed run of the seeded item, and the fence its worker holds.
async fn claimed_run(store: &MemStore) -> (RunId, StepFence) {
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
    (run, StepFence::Lease(owner))
}

impl World {
    /// The oracle: `git` in `dir`, location variables scrubbed, an empty home.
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

    /// Commits `files` on the worker's run branch and returns the new tip.
    fn commit(&self, files: &[(&str, &str)], message: &str) -> String {
        for (path, body) in files {
            let file = self.work.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            self.stdout(&self.work, &["add", "--", path]);
        }
        self.stdout(
            &self.work,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                message,
            ],
        );
        self.tip()
    }

    fn reset(&self, to: &str) {
        self.stdout(&self.work, &["reset", "--quiet", "--hard", to]);
    }

    /// `git bundle create - refs/heads/<run> ^<base>` in the worker's clone.
    fn bundle_over(&self, base: &str) -> Vec<u8> {
        let out = self.git(
            &self.work,
            &[
                "bundle",
                "create",
                "-",
                &format!("refs/heads/{RUN_BRANCH}"),
                &format!("^{base}"),
            ],
        );
        assert!(out.status.success(), "bundle create: {out:?}");
        out.stdout
    }

    fn bundle(&self) -> Vec<u8> {
        self.bundle_over(&self.base)
    }

    fn tip(&self) -> String {
        self.stdout(&self.work, &["rev-parse", "HEAD"])
    }

    fn announce(&self, base: &str, tip: &str, bytes: &[u8]) -> NewCollectBundle {
        NewCollectBundle {
            run: self.run,
            repo: self.repo,
            tip: tip.to_owned(),
            base: base.to_owned(),
            size: bytes.len() as u64,
            sha256: sha256_hex_bytes(bytes),
        }
    }

    /// Uploads `bytes` as the pair's bundle, finished, the way the worker does.
    async fn upload(&self, base: &str, tip: &str, bytes: &[u8]) {
        let new = self.announce(base, tip, bytes);
        assert!(self.store.begin(self.fence, &new).await.expect("begin"));
        for (seq, part) in bytes.chunks(COLLECT_BUNDLE_CHUNK).enumerate() {
            self.store
                .put_chunk(
                    self.fence,
                    self.run,
                    self.repo,
                    u32::try_from(seq).expect("seq"),
                    part.to_vec(),
                )
                .await
                .expect("a chunk");
        }
        assert!(
            self.store
                .finish(self.fence, self.run, self.repo)
                .await
                .expect("finish")
        );
    }

    /// The real bundle of everything on the run branch since the base, uploaded.
    async fn upload_branch(&self) {
        let tip = self.tip();
        self.upload(&self.base, &tip, &self.bundle()).await;
    }

    fn repo_req(&self) -> CollectRepo {
        CollectRepo {
            run: self.run,
            repo: self.repo,
            target_dir: "htui-runs/r/repo".to_owned(),
            run_branch: RUN_BRANCH.to_owned(),
            base: self.base.clone(),
            local_branch: RUN_BRANCH.to_owned(),
            extra_confirm_paths: Vec::new(),
            consent: None,
        }
    }

    async fn collect(
        &self,
        cli: &Cli,
        req: &CollectRepo,
    ) -> Result<CollectOutcome, CollectRefusal> {
        let access: &dyn CollectBundleAccess = self.store.as_ref();
        collect_uploaded(access, cli, req, &self.host, &self.scratch, COLLECT_CAP).await
    }

    async fn meta(&self) -> Option<CollectBundleMeta> {
        self.store.meta(self.run, self.repo).await.expect("meta")
    }

    fn local(&self) -> Option<String> {
        branch_target(&self.host, RUN_BRANCH).expect("the branch reads")
    }

    fn packs(&self) -> usize {
        std::fs::read_dir(self.host.join(".git/objects/pack")).map_or(0, |entries| {
            entries
                .filter(|entry| {
                    entry
                        .as_ref()
                        .expect("an entry")
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "pack")
                })
                .count()
        })
    }

    /// Nothing of the download or the object quarantine is left in the scratch.
    fn assert_clean(&self) {
        let left: Vec<_> = std::fs::read_dir(&self.scratch)
            .expect("the scratch reads")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert!(left.is_empty(), "the scratch still holds {left:?}");
    }
}

fn consent(tip: &str, from: Option<&str>, force: bool, config_paths: &[&str]) -> Option<Consent> {
    Some(Consent {
        tip: tip.to_owned(),
        from: from.map(str::to_owned),
        force,
        config_paths: config_paths.iter().map(|path| (*path).to_owned()).collect(),
    })
}

#[tokio::test]
async fn an_uploaded_bundle_creates_then_moves_the_local_branch_and_is_dropped() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let first = world.commit(&[("a.txt", "a\n")], "a");
    world.upload_branch().await;
    let outcome = world.collect(&cli, &world.repo_req()).await;
    assert_eq!(
        outcome.expect("collect"),
        CollectOutcome::Created { tip: first.clone() }
    );
    assert_eq!(world.local(), Some(first.clone()));
    assert!(has_commit(&world.host, &first).expect("lookup"));
    assert_eq!(world.meta().await, None, "the rows go once collected");
    world.assert_clean();

    let second = world.commit(&[("b.txt", "b\n")], "b");
    world.upload_branch().await;
    let outcome = world.collect(&cli, &world.repo_req()).await;
    assert_eq!(
        outcome.expect("collect"),
        CollectOutcome::Moved {
            from: first,
            tip: second.clone(),
        }
    );
    assert_eq!(world.local(), Some(second));
    assert_eq!(world.meta().await, None);
    world.assert_clean();
}

#[tokio::test]
async fn a_rewrite_needs_consent_and_keeps_the_rows_until_it_is_given() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let first = world.commit(&[("a.txt", "a\n")], "a");
    world.upload_branch().await;
    world.collect(&cli, &world.repo_req()).await.expect("first");

    world.reset(&world.base);
    let rewritten = world.commit(&[("c.txt", "c\n")], "c");
    world.upload_branch().await;
    let needs = CollectOutcome::NeedsConsent {
        tip: rewritten.clone(),
        rewritten_from: Some(first.clone()),
        local_tip: Some(first.clone()),
        config_paths: Vec::new(),
    };
    let outcome = world.collect(&cli, &world.repo_req()).await;
    assert_eq!(outcome.expect("collect"), needs);
    assert_eq!(world.local(), Some(first.clone()), "nothing moved");
    assert!(
        world.meta().await.is_some_and(|meta| meta.complete),
        "the rows stay so the person can answer and retry"
    );
    world.assert_clean();

    let mut req = world.repo_req();
    req.consent = consent(&rewritten, Some(&first), true, &[]);
    let outcome = world.collect(&cli, &req).await;
    assert_eq!(
        outcome.expect("collect"),
        CollectOutcome::Forced {
            from: first,
            tip: rewritten.clone(),
        }
    );
    assert_eq!(world.local(), Some(rewritten));
    assert_eq!(world.meta().await, None, "dropped only after success");
    world.assert_clean();
}

#[tokio::test]
async fn a_host_executing_path_needs_consent_and_nothing_moves_without_it() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let tip = world.commit(
        &[(".claude/settings.json", "{}\n"), ("AGENTS.md", "hi\n")],
        "config",
    );
    world.upload_branch().await;
    let packs = world.packs();
    let outcome = world.collect(&cli, &world.repo_req()).await;
    assert_eq!(
        outcome.expect("collect"),
        CollectOutcome::NeedsConsent {
            tip: tip.clone(),
            rewritten_from: None,
            local_tip: None,
            config_paths: vec![".claude/settings.json".to_owned(), "AGENTS.md".to_owned()],
        }
    );
    assert_eq!(world.local(), None);
    assert_eq!(world.packs(), packs, "no object reached the repository");
    assert!(world.meta().await.is_some(), "the rows stay");
    world.assert_clean();

    let mut req = world.repo_req();
    req.consent = consent(&tip, None, false, &[".claude/settings.json", "AGENTS.md"]);
    let outcome = world.collect(&cli, &req).await;
    assert_eq!(outcome.expect("collect"), CollectOutcome::Created { tip });
    assert_eq!(world.meta().await, None);
    world.assert_clean();
}

#[tokio::test]
async fn a_prerequisite_this_box_lacks_is_refused_with_its_sentence() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let unseen = world.commit(&[("a.txt", "a\n")], "a");
    let tip = world.commit(&[("b.txt", "b\n")], "b");
    world
        .upload(&unseen, &tip, &world.bundle_over(&unseen))
        .await;
    let mut req = world.repo_req();
    req.base.clone_from(&unseen);

    let err = world.collect(&cli, &req).await.expect_err("refused");
    assert!(
        matches!(&err, CollectRefusal::MissingPrerequisite { hash } if *hash == unseen),
        "{err:?}"
    );
    assert_eq!(err.to_string(), missing_prerequisite(&unseen));
    assert_eq!(world.local(), None);
    assert!(world.meta().await.is_some(), "the rows stay");
    world.assert_clean();
}

/// A `CollectBundleAccess` over a `MemStore` that damages or stalls what it reads.
#[derive(Debug)]
struct Tampered {
    inner: Arc<MemStore>,
    mode: Mode,
}

#[derive(Debug, Clone, Copy)]
enum Mode {
    /// Flips one byte of every chunk.
    Flip,
    /// Never answers a chunk.
    Hang,
}

impl CollectBundleAccess for Tampered {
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

    fn meta(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, Option<CollectBundleMeta>> {
        self.inner.meta(run, repo)
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        let mode = self.mode;
        let inner = self.inner.read_chunk(run, repo, seq);
        Box::pin(async move {
            match mode {
                Mode::Hang => std::future::pending().await,
                Mode::Flip => {
                    let mut chunk = inner.await?;
                    if let Some(byte) = chunk.as_mut().and_then(|bytes| bytes.last_mut()) {
                        *byte ^= 0x01;
                    }
                    Ok(chunk)
                }
            }
        })
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        self.inner.drop_bundle(run, repo)
    }

    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool> {
        self.inner.hand_over_collect(run, to)
    }
}

#[tokio::test]
async fn a_flipped_byte_is_a_corrupt_bundle_and_nothing_reaches_the_repository() {
    let Some((cli, world)) = world().await else {
        return;
    };
    world.commit(&[("a.txt", "a\n")], "a");
    world.upload_branch().await;
    let packs = world.packs();
    let access = Tampered {
        inner: Arc::clone(&world.store),
        mode: Mode::Flip,
    };
    let err = collect_uploaded(
        &access,
        &cli,
        &world.repo_req(),
        &world.host,
        &world.scratch,
        COLLECT_CAP,
    )
    .await
    .expect_err("refused");
    assert!(
        matches!(&err, CollectRefusal::BundleCorrupt { .. }),
        "{err:?}"
    );
    assert_eq!(world.local(), None);
    assert_eq!(world.packs(), packs);
    assert!(world.meta().await.is_some(), "the rows stay");
    world.assert_clean();
}

/// A header with two refs, or a `@filter` capability, meets the existing header rules.
#[tokio::test]
async fn a_two_ref_or_filtered_header_is_refused_by_the_header_rules() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let tip = world.commit(&[("a.txt", "a\n")], "a");
    let pack = b"PACK-not-read";

    let mut two = format!(
        "# v2 git bundle\n-{base}\n{tip} refs/heads/{RUN_BRANCH}\n{tip} refs/heads/other\n\n",
        base = world.base
    )
    .into_bytes();
    two.extend_from_slice(pack);
    world.upload(&world.base, &tip, &two).await;
    let err = world
        .collect(&cli, &world.repo_req())
        .await
        .expect_err("two refs");
    assert!(matches!(&err, CollectRefusal::Changed { .. }), "{err:?}");
    world.assert_clean();

    let mut filtered = format!(
        "# v3 git bundle\n@filter=blob:none\n-{base}\n{tip} refs/heads/{RUN_BRANCH}\n\n",
        base = world.base
    )
    .into_bytes();
    filtered.extend_from_slice(pack);
    world.upload(&world.base, &tip, &filtered).await;
    let err = world
        .collect(&cli, &world.repo_req())
        .await
        .expect_err("a filter");
    assert!(
        matches!(&err, CollectRefusal::Bundle(BundleRefusal::Filter(_))),
        "{err:?}"
    );
    assert_eq!(world.local(), None);
    world.assert_clean();
}

#[tokio::test]
async fn a_size_zero_marker_collects_as_nothing_and_is_dropped() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let new = NewCollectBundle {
        run: world.run,
        repo: world.repo,
        tip: world.base.clone(),
        base: world.base.clone(),
        size: 0,
        sha256: EMPTY_SHA256.to_owned(),
    };
    assert!(world.store.begin(world.fence, &new).await.expect("begin"));
    assert!(
        world
            .store
            .finish(world.fence, world.run, world.repo)
            .await
            .expect("finish")
    );
    let outcome = world.collect(&cli, &world.repo_req()).await;
    assert_eq!(outcome.expect("collect"), CollectOutcome::Nothing);
    assert_eq!(world.local(), None);
    assert_eq!(world.meta().await, None);
    world.assert_clean();
}

#[tokio::test]
async fn an_unfinished_or_missing_upload_is_no_bundle_and_keeps_its_rows() {
    let Some((cli, world)) = world().await else {
        return;
    };
    let err = world
        .collect(&cli, &world.repo_req())
        .await
        .expect_err("no upload");
    assert!(matches!(&err, CollectRefusal::NoBundle { .. }), "{err:?}");
    assert_eq!(err.to_string(), no_bundle(world.repo));

    let tip = world.commit(&[("a.txt", "a\n")], "a");
    let bytes = world.bundle();
    let new = world.announce(&world.base, &tip, &bytes);
    assert!(world.store.begin(world.fence, &new).await.expect("begin"));
    world
        .store
        .put_chunk(
            world.fence,
            world.run,
            world.repo,
            0,
            bytes[..bytes.len() / 2].to_vec(),
        )
        .await
        .expect("half");
    let err = world
        .collect(&cli, &world.repo_req())
        .await
        .expect_err("unfinished");
    assert!(matches!(&err, CollectRefusal::NoBundle { .. }), "{err:?}");
    assert!(world.meta().await.is_some(), "the half upload stays");
    assert_eq!(world.local(), None);
    world.assert_clean();
}

#[tokio::test]
async fn a_bundle_over_the_cap_is_refused_before_any_download() {
    let Some((cli, world)) = world().await else {
        return;
    };
    world.commit(&[("a.txt", "a\n")], "a");
    world.upload_branch().await;
    let size = world.meta().await.expect("meta").size;
    let access: &dyn CollectBundleAccess = world.store.as_ref();
    let err = collect_uploaded(
        access,
        &cli,
        &world.repo_req(),
        &world.host,
        &world.scratch,
        size - 1,
    )
    .await
    .expect_err("over the cap");
    assert!(
        matches!(&err, CollectRefusal::BundleTooLarge { size: got, cap } if *got == size && *cap == size - 1),
        "{err:?}"
    );
    assert_eq!(err.to_string(), bundle_too_large(size, size - 1));
    assert!(world.meta().await.is_some());
    world.assert_clean();
}

#[tokio::test]
async fn a_collect_dropped_mid_download_leaves_nothing_behind() {
    let Some((cli, world)) = world().await else {
        return;
    };
    world.commit(&[("a.txt", "a\n")], "a");
    world.upload_branch().await;
    let access = Tampered {
        inner: Arc::clone(&world.store),
        mode: Mode::Hang,
    };
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        collect_uploaded(
            &access,
            &cli,
            &world.repo_req(),
            &world.host,
            &world.scratch,
            COLLECT_CAP,
        ),
    )
    .await;
    assert!(dropped.is_err(), "the download never answers");
    assert_eq!(world.local(), None);
    world.assert_clean();
}

// ---- KindTargets ------------------------------------------------------------------------------

/// A side that answers a staged tip naming itself and records the verbs it saw.
#[derive(Debug)]
struct Side {
    name: &'static str,
    calls: Mutex<Vec<String>>,
}

impl Side {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl TargetOps for Side {
    fn clone_path(&self, _binding: &TargetBinding, dir: &str) -> PathBuf {
        PathBuf::from(self.name).join(dir)
    }

    fn prepare<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        Box::pin(std::future::ready(Err(PrepareRefusal::Channel(
            ChannelError::Unreachable(self.name.to_owned()),
        ))))
    }

    fn collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        Box::pin(std::future::ready(Err(CollectRefusal::Channel(
            ChannelError::Unreachable(self.name.to_owned()),
        ))))
    }

    fn stage_collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        self.record(format!("stage_collect {}", req.run));
        Box::pin(std::future::ready(Ok(StagedCollect::Staged {
            tip: self.name.to_owned(),
            size: 7,
        })))
    }

    fn open<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.record(format!("open {run}"));
        Box::pin(std::future::ready(Ok(())))
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.record(format!("release {run}"));
        Box::pin(std::future::ready(Ok(())))
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn place<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.record(format!("place {run}"));
        Box::pin(std::future::ready(Ok(None)))
    }
}

fn binding(kind: TargetKind) -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: TargetId::new(),
            name: format!("a {kind:?} target"),
            kind,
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

fn four() -> (Arc<Side>, Arc<Side>, Arc<Side>, KindTargets) {
    let (docker, ssh, ssh_docker, enrolled) = (
        Side::new("docker"),
        Side::new("ssh"),
        Side::new("ssh_docker"),
        Side::new("enrolled"),
    );
    let targets = KindTargets::new(
        Arc::clone(&docker) as Arc<dyn TargetOps>,
        Arc::clone(&ssh) as Arc<dyn TargetOps>,
    )
    .with_ssh_docker(ssh_docker as Arc<dyn TargetOps>)
    .with_enrolled(Arc::clone(&enrolled) as Arc<dyn TargetOps>);
    (docker, ssh, enrolled, targets)
}

fn collect_repo(run: RunId) -> CollectRepo {
    CollectRepo {
        run,
        repo: RepoId::new(),
        target_dir: "htui-runs/r/repo".to_owned(),
        run_branch: RUN_BRANCH.to_owned(),
        base: "0".repeat(40),
        local_branch: RUN_BRANCH.to_owned(),
        extra_confirm_paths: Vec::new(),
        consent: None,
    }
}

fn staged_by(name: &str) -> StagedCollect {
    StagedCollect::Staged {
        tip: name.to_owned(),
        size: 7,
    }
}

#[tokio::test]
async fn stage_collect_reaches_the_enrolled_side_and_the_run_follows_it() {
    let (docker, ssh, enrolled, targets) = four();
    let (on_enrolled, on_docker) = (RunId::new(), RunId::new());

    let staged = targets
        .stage_collect(&binding(TargetKind::Enrolled), &collect_repo(on_enrolled))
        .await;
    assert_eq!(staged.expect("staged"), staged_by("enrolled"));
    let staged = targets
        .stage_collect(&binding(TargetKind::Docker), &collect_repo(on_docker))
        .await;
    assert_eq!(staged.expect("staged"), staged_by("docker"));

    // The enrolled run was recorded as routed there: open, place and release follow it.
    assert_eq!(
        targets
            .open(&binding(TargetKind::Enrolled), on_enrolled)
            .await,
        Ok(())
    );
    assert_eq!(targets.release(on_enrolled).await, Ok(()));
    assert_eq!(
        enrolled.calls(),
        [
            format!("stage_collect {on_enrolled}"),
            format!("open {on_enrolled}"),
            format!("release {on_enrolled}")
        ]
    );
    assert_eq!(
        docker.calls(),
        [format!("stage_collect {on_docker}")],
        "the enrolled run never reached the docker side"
    );
    assert!(ssh.calls().is_empty(), "{:?}", ssh.calls());
}

#[tokio::test]
async fn an_enrolled_binding_goes_to_the_docker_side_without_an_enrolled_one() {
    let (docker, ssh) = (Side::new("docker"), Side::new("ssh"));
    let targets = KindTargets::new(
        Arc::clone(&docker) as Arc<dyn TargetOps>,
        Arc::clone(&ssh) as Arc<dyn TargetOps>,
    );
    let run = RunId::new();
    let staged = targets
        .stage_collect(&binding(TargetKind::Enrolled), &collect_repo(run))
        .await;
    assert_eq!(staged.expect("staged"), staged_by("docker"));
    assert_eq!(docker.calls(), [format!("stage_collect {run}")]);
    assert!(ssh.calls().is_empty());
}

#[tokio::test]
async fn the_default_stage_collect_needs_nothing_staged() {
    #[derive(Debug)]
    struct Plain;
    impl TargetOps for Plain {
        fn clone_path(&self, _binding: &TargetBinding, dir: &str) -> PathBuf {
            PathBuf::from(dir)
        }
        fn prepare<'a>(
            &'a self,
            _binding: &'a TargetBinding,
            _req: &'a PrepareRepo,
        ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
            unreachable!("not asked")
        }
        fn collect<'a>(
            &'a self,
            _binding: &'a TargetBinding,
            _req: &'a CollectRepo,
        ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
            unreachable!("not asked")
        }
        fn open<'a>(
            &'a self,
            _binding: &'a TargetBinding,
            _run: RunId,
        ) -> OpsFuture<'a, Result<(), String>> {
            unreachable!("not asked")
        }
        fn release<'a>(&'a self, _run: RunId) -> OpsFuture<'a, Result<(), String>> {
            unreachable!("not asked")
        }
        fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
            unreachable!("not asked")
        }
        fn place<'a>(
            &'a self,
            _binding: &'a TargetBinding,
            _run: RunId,
            _repos: &'a [PlaceRepo],
        ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
            unreachable!("not asked")
        }
    }
    let staged = Plain
        .stage_collect(&binding(TargetKind::Docker), &collect_repo(RunId::new()))
        .await;
    assert_eq!(staged.expect("default"), StagedCollect::NotNeeded);
}
