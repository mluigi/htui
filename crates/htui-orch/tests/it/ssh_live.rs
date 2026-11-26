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
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises it.
//!
//! The remote is this box and this user: prepare opens the run's directory under this user's
//! home, where a real login shell starts, and seeds the clone there over the real channel;
//! collect brings the run branch home; the run's end removes the directory. The fixture removes
//! what is left of it even when the case fails, and `htui-runs` itself when the case made it.
//!
//! MOD-131 M2 T8: with [`Fixture::with_sessions`] the host gives each session its place on the
//! remote, and the [`Placing`] driver carries each agent session there over real ssh, under the
//! fake helper (so this module needs no `htui` binary), the twin of `target_ssh`'s sessions case.
//! The fixture also removes the helper's upload and the preambles the fake helper kept in the
//! home.
#![cfg(target_os = "linux")]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use htui_agent::driver::{
    AgentDriver, AgentSession, DriverCaps, DriverFuture, McpServerSpec, SessionSpec,
};
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::spawn_wrapped;
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::host::{
    HELPER_DIR, HelperBinary, RUN_MARKER, RUNS_DIR, SESSION_DIR, SshHost, SshSessions,
};
use htui_agent::ssh::testkit::{Sshd, write_fake_helper};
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
use htui_orch::fake::{FAKE_ADDR_ENV, FakeOrchestrator, FakeToolHost, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::docker::relay_source;
use htui_orch::target::ops::{TargetOps, run_branch, target_dir};
use htui_orch::target::ssh::ssh_targets;
use htui_orch::tools::ToolHost;
use htui_orch::verify::{CommandShell as _, PlacedShell, ShellVerifier, VERIFY_CLASS};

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

/// This box's hostname, as a host with sessions names it when a target cannot be reached.
const DRIVER: &str = "drv";

/// What the [`Placing`] driver writes as a session's CLI config, under the place's `mcp_dir`.
const CFG_TEXT: &str = "{\"mcpServers\":{}}";

/// The config's file name under `mcp_dir`.
const CFG_NAME: &str = "c.json";

/// An `Engine` over `$fix`'s store, graphs and driver (behind [`Placing`]), the production
/// isolator and verifier, its tool host and its ssh target operations, its runnable set
/// [`KINDS`], bound to `$engine` while `$body` is evaluated (`target_run`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
            Box::new(Placing {
                inner: fix.orch.driver_for_key(key),
                seen: Arc::clone(&fix.seen),
            }) as Box<dyn AgentDriver>
        };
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
            tools: fix
                .tools
                .as_ref()
                .map(|tools| Arc::clone(tools) as Arc<dyn ToolHost>),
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
    /// The engine's tool host with [`SshSessions`]; `None` is M1's fixture.
    tools: Option<Arc<FakeToolHost>>,
    /// The sessions the [`Placing`] driver started, in order.
    seen: Arc<Mutex<Vec<Seen>>>,
    /// The fake helper's preambles in the home before the case: the others go after it.
    preambles: BTreeSet<PathBuf>,
    /// The directories the helper's upload may make in the home, innermost first.
    helper_dirs: Vec<PathBuf>,
}

impl Fixture {
    /// M1's fixture: the host gives no session a place, and every session runs on this box.
    async fn new(git: &Cli, sshd: Sshd) -> Self {
        Self::build(git, sshd, false).await
    }

    /// [`Self::new`], its host with [`SshSessions`] (MOD-131 M2): the relay over the fixture's
    /// tool host, answering `<tmp>/r.sock`, the run directories under `<tmp>/sessions`,
    /// [`DRIVER`] as this box's name, and the fake helper uploaded.
    async fn with_sessions(git: &Cli, sshd: Sshd) -> Self {
        Self::build(git, sshd, true).await
    }

    async fn build(git: &Cli, sshd: Sshd, sessions: bool) -> Self {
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
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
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
                    vcs: htui_core::model::Vcs::Git,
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
        let helper = if sessions {
            write_fake_helper(&root.join("b"))
        } else {
            let helper = root.join("bin").join("htui");
            write_executable(&helper, "#!/bin/sh\necho 'htui 0.0.0-test'\n");
            helper
        };
        let helper = HelperBinary::at(&helper).await.expect("the helper hashes");
        let remote_helper = helper.remote_path();
        let tools = sessions.then(|| {
            Arc::new(
                FakeToolHost::default().with_relay_address(&root.join("r.sock").to_string_lossy()),
            )
        });
        let mut host = SshHost::new(sshd.cli(), orch.box_id(), orch.store.server_id(), helper);
        if let Some(tools) = &tools {
            host = host.with_sessions(SshSessions {
                relay: Some(relay_source(Arc::clone(tools) as Arc<dyn ToolHost>)),
                run_dirs: root.join("sessions"),
                driver: DRIVER.to_owned(),
            });
        }
        let host = Arc::new(host);
        let targets = Arc::new(ssh_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
        ));
        let home = remote_home(&sshd).await;
        let had_runs_dir = home.join(RUNS_DIR).exists();
        let helper_dirs = made_dirs(&home, &home.join(remote_helper));
        let preambles = preamble_files(&home);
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
            tools,
            seen: Arc::default(),
            preambles,
            helper_dirs,
        }
    }

    /// The sessions the agent started, in order.
    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The fake helper's preambles the case's sessions left, oldest first.
    fn preambles(&self) -> Vec<serde_json::Value> {
        let mut found = Vec::new();
        for n in 0.. {
            let path = self.home.join(format!(".htui-test-preamble-{n}.json"));
            if self.preambles.contains(&path) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                break;
            };
            found.push(serde_json::from_str(&text).expect("a preamble is JSON"));
        }
        found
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
            // A case that failed midway may leave a session's group running there.
            for group in recorded_groups(&self.run_dir(run).join(SESSION_DIR)) {
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", "--", &format!("-{group}")])
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = std::fs::remove_dir_all(self.run_dir(run));
        }
        for file in preamble_files(&self.home).difference(&self.preambles) {
            let _ = std::fs::remove_file(file);
        }
        if let Some(first) = self.helper_dirs.first() {
            let _ = std::fs::remove_dir_all(first);
        }
        for dir in self.helper_dirs.iter().skip(1) {
            let _ = std::fs::remove_dir(dir);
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
            timeout: Duration::from_secs(60),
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

/// The groups the session wrapper recorded in `dir`'s `htui-exec-<token>.pid` files.
fn recorded_groups(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("htui-exec-") && name.ends_with(".pid")
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .map(|group| group.trim().to_owned())
        .filter(|group| !group.is_empty() && group.bytes().all(|byte| byte.is_ascii_digit()))
        .collect()
}

/// The fake helper's preambles in `home`.
fn preamble_files(home: &Path) -> BTreeSet<PathBuf> {
    std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".htui-test-preamble-"))
        })
        .collect()
}

/// The directories above `file`, innermost first, up to (not with) `~/.cache`, that are not
/// there yet: what the helper's upload makes and the fixture removes.
fn made_dirs(home: &Path, file: &Path) -> Vec<PathBuf> {
    let stop = Path::new(HELPER_DIR)
        .components()
        .next()
        .map(|first| home.join(first));
    let mut made = Vec::new();
    let mut dir = file.parent().map(Path::to_path_buf);
    while let Some(at) = dir {
        if at.exists() || Some(&at) == stop.as_ref() || !at.starts_with(home) {
            break;
        }
        made.push(at.clone());
        dir = at.parent().map(Path::to_path_buf);
    }
    made
}

/// The processes of this box (the remote's too: it is this box) whose command line names
/// `needle`, but this one.
fn processes_naming(needle: &str) -> Vec<String> {
    let own = std::process::id().to_string();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(Result::ok)
    {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if pid == own || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let zombie = stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'));
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if !zombie && cmdline.contains(needle) {
            found.push(format!("{pid}: {cmdline}"));
        }
    }
    found
}

/// Every `*.sock` (file or link) under `dir`, recursively.
fn sockets_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            found.extend(sockets_under(&path));
        } else if path.extension().is_some_and(|ext| ext == "sock") {
            found.push(path);
        }
    }
    found
}

/// What the [`Placing`] driver saw of one session.
#[derive(Debug, Clone)]
struct Seen {
    /// The place's decorator, described; `None` for a session on this box.
    place: Option<String>,
    /// The session's working directory, as the engine hands it.
    cwd: PathBuf,
    /// htui's own server, as the spec carries it.
    own: Option<McpServerSpec>,
    /// What the agent printed: `pwd -P` where it started on the remote.
    agent: Option<String>,
    /// What `pwd -P` printed as a `command_run` through the place's decorator.
    command: Option<String>,
}

/// The agent as an adapter carries it (`target_ssh`'s, over real ssh): a placed session's launch
/// is wrapped by its place's decorator with stdin and spawned through
/// `placement::spawn_wrapped`, so its preamble crosses to the fake helper (the launch: `sh`
/// printing where it started, with a CLI-style config argument under the place's `mcp_dir`);
/// then a `pwd -P` runs as a `command_run` through the same decorator ([`PlacedShell`]); then
/// the scripted session plays.
#[derive(Debug)]
struct Placing {
    inner: Box<dyn AgentDriver>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl AgentDriver for Placing {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        Box::pin(async move {
            let mut seen = Seen {
                place: None,
                cwd: spec.cwd.clone(),
                own: spec.mcp.first().cloned(),
                agent: None,
                command: None,
            };
            if let Some(place) = &spec.place {
                let mut args = vec!["-c".to_owned(), "pwd -P".to_owned(), "agent".to_owned()];
                if let Some(dir) = &place.mcp_dir {
                    std::fs::create_dir_all(&dir.here).expect("the run's own directory");
                    std::fs::write(dir.here.join(CFG_NAME), CFG_TEXT).expect("the config");
                    args.push(format!("--mcp-config={}/{CFG_NAME}", dir.there.display()));
                }
                let launch = ResolvedLaunch {
                    command: "sh".to_owned(),
                    args,
                    env: BTreeMap::new(),
                    env_remove: Vec::new(),
                };
                let wrapped = place
                    .decorator
                    .wrap(&launch, &spec.cwd, true)
                    .expect("the launch is carried to the remote");
                let mut client = spawn_wrapped(wrapped).await.expect("the ssh client runs");
                drop(client.take_stdin());
                let printed = client.read_stdout_to_end().await.expect("stdout");
                let status = client.wait().await.expect("the client ends");
                assert!(
                    status.success(),
                    "the session's client: {status}: {:?}",
                    client.stderr_tail()
                );
                seen.agent = Some(printed);
                let shell = PlacedShell::new(Arc::clone(&place.decorator));
                let ran = shell
                    .run(
                        "pwd -P",
                        &spec.cwd,
                        Duration::from_secs(60),
                        Box::pin(std::future::pending()),
                        &|_: &[u8]| {},
                    )
                    .await;
                seen.command = Some(ran.output);
                seen.place = Some(place.decorator.describe());
            }
            self.seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(seen);
            self.inner.start(spec, prompt).await
        })
    }
}

/// MOD-131 M2 (P22-P25) over real ssh: a driven run with sessions is prepared on the remote,
/// works two agent steps or more there (each session over its own connection, under the fake
/// helper, in its step's tree under `<home>/htui-runs/<run>/steps/`, its preamble carrying its
/// relay link and staged config; a `command_run` through the same decorator), is collected and
/// released; afterwards no process names the run and no socket is left in the home's
/// `htui-runs` or `.cache/htui`.
#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_run_with_sessions_works_two_agent_steps_over_real_ssh() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let scratch = tempfile::tempdir().expect("scratch");
    let sshd = match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => sshd,
        Err(why) => {
            eprintln!("a_run_with_sessions_works_two_agent_steps_over_real_ssh: skipped: {why}");
            return;
        }
    };
    let fix = Fixture::with_sessions(&git, sshd).await;
    let run = fix.start().await;
    let home = fix.home.to_string_lossy().into_owned();
    let dir = format!("{home}/{RUNS_DIR}/{run}/{SESSION_DIR}");
    let steps = format!("{home}/{RUNS_DIR}/{run}/steps/");
    let helper = format!("{home}/{}", fix.host.helper().remote_path());
    let place = format!("{HOST} over ssh");

    let seen = fix.seen();
    assert!(seen.len() >= 2, "two agent steps or more: {seen:?}");
    let mut addresses = BTreeSet::new();
    for session in &seen {
        assert_eq!(
            session.place.as_deref(),
            Some(place.as_str()),
            "{session:?}"
        );
        let cwd = session.cwd.to_string_lossy().into_owned();
        assert!(cwd.starts_with(&steps), "{session:?}");
        assert_eq!(session.agent, Some(format!("{cwd}\n")), "{session:?}");
        assert_eq!(session.command, Some(format!("{cwd}\n")), "{session:?}");
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(own.command, helper, "{session:?}");
        let address = own.env.get(FAKE_ADDR_ENV).expect("relayed");
        assert!(
            address.starts_with(&format!("{dir}/")) && address.ends_with(".addr"),
            "{address}"
        );
        assert!(addresses.insert(address.clone()), "each session its own");
    }
    let preambles = fix.preambles();
    assert_eq!(preambles.len(), seen.len(), "{preambles:?}");
    for (preamble, session) in preambles.iter().zip(&seen) {
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(
            preamble["link"]["address"].as_str(),
            own.env.get(FAKE_ADDR_ENV).map(String::as_str),
            "{preamble}"
        );
        let files = preamble["files"].as_array().expect("files");
        assert_eq!(
            (files[0]["there"].as_str(), files[0]["text"].as_str()),
            (
                Some(format!("{dir}/cfg/{CFG_NAME}").as_str()),
                Some(CFG_TEXT)
            ),
            "{preamble}"
        );
    }

    // Collect, then the run's end: nothing of the run is left on the remote.
    let tip = fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    assert!(!fix.run_dir(run).exists(), "the run's directory is gone");
    // The home is this user's own, so only the directories htui writes there for this run are
    // searched: another live case's run keeps its sockets under `htui-runs` too (review B-M2).
    for dir in [fix.run_dir(run), fix.home.join(".cache/htui")] {
        assert_eq!(
            sockets_under(&dir),
            Vec::<PathBuf>::new(),
            "{}",
            dir.display()
        );
    }
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = processes_naming(&run.to_string());
        if left.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "processes of the run outlived it: {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
