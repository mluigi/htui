//! MOD-131 M1 T6: an ssh target end to end against a **real** `sshd` and real `git`, the twin
//! of `target_ssh`, which runs the same engine over the fake ssh CLI.
//!
//! `#[ignore]` by default: the case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and reaches it as
//! `localhost` with `ssh`. A box without `sshd`, `ssh` or `ssh-keygen` **skips** it with the
//! reason printed, as one without `git` does ([`skip_without_git`]). Run it where they are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest it shares the
//! single-thread `live-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises it.
//!
//! The remote is this box and this user: prepare opens the run's directory under this user's
//! home, where a real login shell starts, and seeds the clone there over the real channel;
//! collect brings the run branch home; the run's end removes the directory. The fixture removes
//! what is left of it even when the case fails, and `htui-runs` itself when the case made it.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::host::{HelperBinary, RUN_MARKER, RUNS_DIR, SshHost};
use htui_agent::ssh::testkit::Sshd;
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode, Isolation,
    ItemId, NewRemoteBox, NewRepo, NewStepGraph, NewTarget, OsFamily, PREPARE_KEY,
    PREPARE_POSITION, PhaseId, RepoBoxPath, RepoId, RunCollect, RunId, RunMode, RunStatus,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus, TargetId,
    TargetKind,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome, EngineError};
use htui_orch::engine::target::CollectReport;
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::ops::{TargetOps, run_branch, target_dir};
use htui_orch::target::ssh::ssh_targets;
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

use crate::write_executable::write_executable;

/// One case at a time under `cargo test`: each starts a daemon and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3` (P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The ssh target's name, as refusals show it.
const TARGET_NAME: &str = "live ssh";

/// The remote's host, as the locator names it: the daemon's clients send it to `127.0.0.1`.
const HOST: &str = "localhost";

/// The kinds the fixture's engines start a run on.
const KINDS: &[TargetKind] = &[TargetKind::Local, TargetKind::Docker, TargetKind::Ssh];

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and its ssh target operations, its runnable set [`KINDS`], bound to `$engine` while `$body`
/// is evaluated (`target_run`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| fix.orch.driver_for_key(key);
        let scrubber = MinimalScrubber::new([]);
        let secrets = RunSecrets::none();
        let dead_walks = DeadWalks::new();
        let app = fix
            .orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = fix
            .orch
            .store
            .box_profile(fix.orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box");
        let $engine = Engine::new(EngineParts {
            store: &fix.orch.store,
            graphs: &graphs,
            isolator: &fix.isolator,
            verifier: &fix.verifier,
            clock: &fix.orch.clock,
            selector: &FirstCandidate,
            sink: &fix.orch,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id: fix.orch.box_id(),
            owner: fix.orch.owner(),
            dead_walks: &dead_walks,
            user: fix.orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: Some(fix.targets.as_ref()),
            components: None,
        })
        .with_runnable_kinds(KINDS);
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and an `ssh` target on [`HOST`] over a real
/// [`Sshd`], bound to a remote box and set at the project level. Dropping it stops the daemon
/// first, then removes what the case made in this user's home.
struct Fixture {
    /// Dropped first: its client sockets live in `_dir`.
    _sshd: Sshd,
    /// The remote's login directory, this user's home, canonical.
    home: PathBuf,
    /// Whether `htui-runs` was in the home before the case: if not, it goes after.
    had_runs_dir: bool,
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The remote box the target is bound to.
    remote: BoxId,
    /// The ssh target.
    target: TargetId,
    host: Arc<SshHost>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: Arc<dyn TargetOps>,
    git: Cli,
}

impl Fixture {
    async fn new(git: &Cli, sshd: Sshd) -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));

        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
        let path = root.join(REPO_NAME);
        std::fs::create_dir_all(&path).expect("the repository directory is made");
        let head = repo_with_one_commit(&path);
        let bare = root.join("core.git");
        git_out(
            git,
            &root,
            &["init", "--quiet", "--bare", &bare.to_string_lossy()],
        )
        .await;
        git_out(
            git,
            &path,
            &[
                "push",
                "--quiet",
                "--",
                &bare.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
        )
        .await;
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).expect("a directory");

        let core = RepoId::new();
        orch.store
            .create_repo(NewRepo {
                id: core,
                project_id: ids::PROJECT_HTUI,
                name: REPO_NAME.to_owned(),
                remote_url: Some(bare.to_string_lossy().into_owned()),
                default_branch: "main".to_owned(),
                is_primary: true,
            })
            .await
            .expect("the demo project has no repo yet");
        set_mode(&orch.store, core, IntegrateMode::Local).await;
        orch.store
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: path.to_string_lossy().into_owned(),
                updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
            })
            .await
            .expect("both ids name rows");
        repoint(&orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(Isolation::Worktree);
            phase.gate = Gate::Never;
        })
        .await;
        let (remote, target) = bind_ssh_target(&orch).await;

        let isolator = GixIsolator::new(IsolatorConfig {
            repos: BTreeMap::from([(
                core,
                RepoCheckout {
                    name: REPO_NAME.to_owned(),
                    local_path: path.clone(),
                    is_primary: true,
                },
            )]),
            scratch_root: root.join("trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: orch.box_id(),
        })
        .expect("the scratch root is outside the checkout");
        let verifier = ShellVerifier::new(
            &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );
        let helper = root.join("bin").join("htui");
        write_executable(&helper, "#!/bin/sh\necho 'htui 0.0.0-test'\n");
        let host = Arc::new(SshHost::new(
            sshd.cli(),
            orch.box_id(),
            orch.store.server_id(),
            HelperBinary::at(&helper).await.expect("the helper hashes"),
        ));
        let targets = Arc::new(ssh_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
        ));
        let home = remote_home(&sshd).await;
        let had_runs_dir = home.join(RUNS_DIR).exists();
        Self {
            _sshd: sshd,
            home,
            had_runs_dir,
            orch,
            _dir: dir,
            core,
            path,
            head,
            remote,
            target,
            host,
            isolator,
            verifier,
            targets,
            git: git.clone(),
        }
    }

    /// `FEAT-3` enqueued on the ssh target and claimed: the outcome of the claim.
    async fn claim(&self) -> (RunId, CommandOutcome) {
        let run = with_engine!(self, |engine| Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            None
        ))
        .await)
        .expect("the ssh target is runnable in this engine");
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        (run, outcome)
    }

    /// [`Self::claim`], which parks at collect: prepare opened the run's directory and seeded the
    /// clone.
    async fn start(&self) -> RunId {
        let (run, outcome) = self.claim().await;
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
        assert!(self.orch.run(run).await.is_driven());
        run
    }

    /// `Command::Collect`, then the driving box's collect (this box drives).
    async fn collect(&self, run: RunId) -> CollectReport {
        let outcome = with_engine!(self, |engine| engine
            .dispatch(Command::Collect {
                run,
                consents: Vec::new()
            })
            .await)
        .expect("the run waits at collect");
        assert!(
            matches!(outcome, CommandOutcome::CollectRequested { run: requested } if requested == run),
            "{outcome:?}"
        );
        self.collect_run(run)
            .await
            .expect("the driving box collects")
    }

    /// The driving box's collect alone.
    async fn collect_run(&self, run: RunId) -> Result<CollectReport, EngineError> {
        with_engine!(self, |engine| Box::pin(engine.collect_run(run)).await)
    }

    /// The run's directory on the remote, on this box.
    fn run_dir(&self, run: RunId) -> PathBuf {
        self.home.join(RUNS_DIR).join(run.to_string())
    }

    /// The clone's directory on the remote, on this box.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.home.join(target_dir(run, self.core))
    }

    /// Commits `file` on the clone's run branch, where a transport's step would (decision B),
    /// and returns the new tip.
    async fn commit_in_clone(&self, run: RunId, file: &str) -> String {
        let clone = self.clone_dir(run);
        std::fs::write(clone.join(file), "the work\n").expect("the file is written");
        git_out(&self.git, &clone, &["add", "--", file]).await;
        git_out(
            &self.git,
            &clone,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "-m",
                "the work",
            ],
        )
        .await;
        git_out(&self.git, &clone, &["rev-parse", "HEAD"]).await
    }

    /// The run's only `run_collect` row, `core`'s.
    async fn collect_row(&self, run: RunId) -> RunCollect {
        let rows = self
            .orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.into_iter().next().expect("one row")
    }

    /// The branch `name` of this box's checkout, if it exists.
    async fn local(&self, name: &str) -> Option<String> {
        let argv = [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ];
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        let exited = self
            .git
            .run("oracle", &self.path, &argv, &[])
            .await
            .expect("git runs");
        exited.ok().then(|| exited.stdout.trim().to_owned())
    }

    /// The status of the run's stage row `key`, and its position.
    async fn stage(&self, run: RunId, key: &str) -> Option<(i32, StepStatus)> {
        self.orch
            .steps(run)
            .await
            .into_iter()
            .find(|step| step.role == StepRole::Stage && step.node_key.as_deref() == Some(key))
            .map(|step| (step.position, step.status))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for run in self.host.held() {
            let _ = std::fs::remove_dir_all(self.run_dir(run));
        }
        if !self.had_runs_dir {
            // Only when empty: another process's runs are never touched.
            let _ = std::fs::remove_dir(self.home.join(RUNS_DIR));
        }
    }
}

/// An `ssh` target on [`HOST`], bound to a new remote box of this box's user through
/// `bind_remote_box`, probed, set at the demo project's level; the remote declares every tag
/// this box has, so `FEAT-3` passes `R-ORCH-10` there (`FakeOrchestrator::driven`'s shape).
async fn bind_ssh_target(orch: &FakeOrchestrator) -> (BoxId, TargetId) {
    let target = orch
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: TARGET_NAME.to_owned(),
            kind: TargetKind::Ssh,
            locator: serde_json::json!({ "host": HOST }),
        })
        .await
        .expect("the ssh target is created");
    let remote = BoxId::new();
    orch.store
        .bind_remote_box(NewRemoteBox {
            id: remote,
            owner: orch.box_id(),
            hostname: HOST.to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("the ssh target takes a remote box");
    assert!(
        orch.store.set_target_probed(target.id, orch.clock.now()),
        "the ssh target exists"
    );
    let here = orch
        .store
        .boxes()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|record| record.row.id == orch.box_id())
        .expect("this box is the user's")
        .row;
    let mut tags: Vec<String> = here.declared_tags.clone();
    tags.extend(here.probed_tags.iter().cloned());
    tags.sort();
    tags.dedup();
    let edited = orch
        .store
        .edit_box(
            remote,
            0,
            BoxEdit {
                declared_tags: Some(tags),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the remote box accepts the edit");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    let project = orch
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the demo project");
    let set = orch
        .store
        .set_project_target(ids::PROJECT_HTUI, project.updated_at, Some(target.id))
        .await
        .expect("the project takes the target");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
    (remote, target.id)
}

/// `repo.integrate` written through the store's own writer.
async fn set_mode(store: &MemStore, repo: RepoId, mode: IntegrateMode) {
    let row = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == repo)
        .expect("the fixture made the repo");
    let outcome = store
        .update_repo(
            repo,
            row.updated_at,
            htui_core::model::RepoPatch {
                integrate: Some(Some(mode)),
                ..htui_core::model::RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`target_run`'s
/// helper, copied: that module's is private to it).
async fn repoint(store: &MemStore, item: ItemId, mutate: impl Fn(&mut StepGraphPhase)) {
    let row = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    let graph = store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let id = StepGraphId::new();
    let clone = store
        .create_step_graph(NewStepGraph {
            id,
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-ssh-live-{id}", row.key),
            description: "an ssh_live case's edit of the live graph".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        mutate(&mut edited);
        if edited.split != Split::Divide {
            edited.split = Split::for_fan_out(edited.fan_out);
        }
        store
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    store
        .update_item(
            item,
            row.version,
            htui_core::model::ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "an ssh_live case's edit of the live graph".to_owned(),
                ..htui_core::model::ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `git <args>` in `repo` on this box, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// The daemon's login directory, as `printf %s "$HOME"` answers it over the real channel: the
/// read `SshHost::open` makes, so the two cannot differ on a home reached through a symlink.
async fn remote_home(sshd: &Sshd) -> PathBuf {
    let channel = SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned());
    let out = channel
        .exec(&ExecSpec {
            verb: "home",
            argv: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "printf %s \"$HOME\"".to_owned(),
            ],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: std::time::Duration::from_secs(60),
        })
        .await
        .unwrap_or_else(|err| panic!("the login directory: {err}\n{}", sshd.log()));
    assert!(out.ok(), "{out:?}");
    PathBuf::from(out.stdout)
}

/// Prepare opens `htui-runs/<run>` under the real login directory with its marker and seeds
/// the clone there; the run parks at collect; the case commits in the clone, collect brings
/// `htui/item/FEAT-3` home, the run is `done`, and its end removes the run's directory.
#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_run_is_prepared_collected_and_released_over_real_ssh() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let scratch = tempfile::tempdir().expect("scratch");
    let sshd = match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => sshd,
        Err(why) => {
            eprintln!("a_run_is_prepared_collected_and_released_over_real_ssh: skipped: {why}");
            return;
        }
    };
    let fix = Fixture::new(&git, sshd).await;

    let run = fix.start().await;

    // Prepare: the run's directory and its marker, under the login directory.
    let marker: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fix.run_dir(run).join(RUN_MARKER)).expect("the marker"),
    )
    .expect("JSON");
    assert_eq!(
        marker,
        serde_json::json!({
            "server": fix.orch.store.server_id(),
            "driver": fix.orch.box_id().to_string(),
            "run": run.to_string(),
            "target": fix.target.to_string(),
        })
    );
    assert_eq!(
        fix.host.home_of(fix.target).map(PathBuf::from),
        Some(fix.home.clone())
    );
    assert_eq!(fix.host.held(), [run]);
    assert_eq!(fix.targets.held().await, Ok(vec![run]));
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    // The clone is seeded at this box's `main`, on the run branch.
    let clone = fix.clone_dir(run);
    assert_eq!(
        git_out(&git, &clone, &["symbolic-ref", "HEAD"]).await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        git_out(&git, &clone, &["rev-parse", "HEAD"]).await,
        fix.head
    );
    // The remote box's checkout of the repo is the absolute path on the remote.
    let paths = fix
        .orch
        .store
        .repo_box_paths(fix.core)
        .await
        .expect("MemStore never fails a read");
    let on_remote = fix
        .home
        .join(target_dir(run, fix.core))
        .to_string_lossy()
        .into_owned();
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == fix.remote && path.local_path == on_remote),
        "{paths:?}"
    );
    assert_eq!(fix.collect_row(run).await.state, CollectState::Waiting);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );
    assert_eq!(
        fix.local(LOCAL_BRANCH).await,
        None,
        "nothing moved here yet"
    );

    let tip = fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));

    // The run's end removes its directory on the remote, and the host forgets it.
    assert!(!fix.run_dir(run).exists(), "the run's directory is gone");
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
}
