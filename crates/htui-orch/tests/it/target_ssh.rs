//! MOD-131 M1 T3: an ssh target end to end over the fake ssh CLI and real `git`.
//!
//! The engine runs over [`FakeOrchestrator::demo`]'s store with an `ssh` target bound to a
//! remote box through `bind_remote_box`, its runnable set widened to `ssh`. Its target
//! operations are [`ssh_targets`] over an [`SshHost`] driving [`FakeSsh`]: prepare opens the
//! run's directory under the remote's home and seeds the clone there, collect brings the run
//! branch home, and the run's end removes the run's directory. As in `target_run`, the graph's
//! steps commit nothing (decision B), so each case commits into the clone itself, in the fake's
//! directory that stands for the remote's home.
//!
//! MOD-131 M2 T4: with [`Fixture::with_sessions`] the host gives each session its place on the
//! remote ([`SshSessions`]): the [`Placing`] driver carries each session's launch there through
//! `placement::spawn_wrapped` (the stdin preamble crosses to the fake helper, which keeps it in
//! the remote's home), and runs a `command_run` through the same decorator.
//!
//! The fixture's directory is directly under `/tmp` with a one-letter prefix and the remote's host
//! is `h`, so the remote's home stays within the 36 bytes a run's sockets leave it (plan P23).
//!
//! Every case opens with [`skip_without_git`] and passes on a box without a usable `git`.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use htui_agent::driver::{
    AgentDriver, AgentSession, DriverCaps, DriverFuture, McpServerSpec, SessionSpec,
};
use htui_agent::launch::{ResolvedLaunch, Spawned};
use htui_agent::placement::spawn_wrapped;
use htui_agent::probe::ProbeEnv;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{HelperBinary, RUN_MARKER, SshHost, SshProgram, SshSessions};
use htui_agent::ssh::testkit::{FakeSsh, write_fake_helper};
use htui_agent::ssh::{
    SshDest, no_ssh_cli, ssh_auth_refused, ssh_unreachable, target_unreachable_from,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode, Isolation,
    ItemId, NewRemoteBox, NewRepo, NewStepGraph, NewTarget, OsFamily, PREPARE_KEY,
    PREPARE_POSITION, PhaseId, RepoBoxPath, RepoId, RunCollect, RunId, RunMode, RunStatus,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus, TargetBinding,
    TargetId, TargetKind,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome, EngineError, GateAnswer};
use htui_orch::engine::target::{CollectReport, prepare_refused};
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
use htui_orch::target::ssh::{SshProductionTargets, production_ssh_targets, ssh_targets};
use htui_orch::tools::ToolHost;
use htui_orch::verify::{CommandShell as _, PlacedShell, ShellVerifier, VERIFY_CLASS};

use crate::write_executable::write_executable;

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3` (P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The ssh target's name, as refusals show it.
const TARGET_NAME: &str = "driven ssh";

/// The remote's host, as the locator and the fake name it: one letter, so the home stays short.
const HOST: &str = "h";

/// This box's hostname, as a host with sessions names it when a target cannot be reached.
const DRIVER: &str = "drv";

/// What the [`Placing`] driver writes as a session's CLI config, under the place's `mcp_dir`.
const CFG_TEXT: &str = "{\"mcpServers\":{}}";

/// The config's file name under `mcp_dir`.
const CFG_NAME: &str = "c.json";

/// The kinds the fixture's engines start a run on.
const KINDS: &[TargetKind] = &[TargetKind::Local, TargetKind::Docker, TargetKind::Ssh];

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and its ssh target operations, its runnable set [`KINDS`], bound to `$engine` while `$body`
/// is evaluated (`target_run`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
            Box::new(Placing {
                inner: fix.orch.driver_for_key(key),
                seen: Arc::clone(&fix.seen),
                keep: Arc::clone(&fix.keep),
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
            .box_profile(fix.driving.0)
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
            box_id: fix.driving.0,
            owner: fix.driving.1,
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
/// `FEAT-3` ungated in `worktree` isolation, and an `ssh` target on [`HOST`] over [`FakeSsh`],
/// bound to a remote box and set at the project level.
struct Fixture {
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
    fake: FakeSsh,
    host: Arc<SshHost>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: Arc<dyn TargetOps>,
    git: Cli,
    /// The temporary directory, canonical.
    root: PathBuf,
    /// The targets' scratch directory on this box.
    scratch: PathBuf,
    /// The helper this box uploads.
    helper: PathBuf,
    /// The engine's tool host with [`SshSessions`]; `None` is M1's fixture.
    tools: Option<Arc<FakeToolHost>>,
    /// The sessions the [`Placing`] driver started, in order.
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Whether the [`Placing`] driver leaves one more session running on the remote, and the
    /// clients it left so.
    keep: Arc<Keep>,
    /// The box the engines and the host run as, and its claim owner: this box unless a case
    /// drives from another (D1).
    driving: (BoxId, uuid::Uuid),
}

impl Fixture {
    /// M1's fixture: the host gives no session a place, and every session runs on this box.
    async fn new(git: &Cli) -> Self {
        Self::build(git, false).await
    }

    /// [`Self::new`], its host with [`SshSessions`] (MOD-131 M2): the relay over the fixture's
    /// tool host, answering `<tmp>/r.sock`, the run directories under `<tmp>/sessions`, [`DRIVER`]
    /// as this box's name, and the fake helper uploaded.
    async fn with_sessions(git: &Cli) -> Self {
        Self::build(git, true).await
    }

    async fn build(git: &Cli, sessions: bool) -> Self {
        let mut orch = FakeOrchestrator::demo();
        orch.store = demo_with_second_box().with_clock(Arc::new(orch.clock.clone()));
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));

        let dir = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("a temporary directory");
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
        let fake = FakeSsh::new(root.join("ssh"));
        let helper = if sessions {
            write_fake_helper(&root.join("b"))
        } else {
            let helper = root.join("bin").join("htui");
            write_executable(&helper, "#!/bin/sh\necho 'htui 0.0.0-test'\n");
            helper
        };
        let tools = sessions.then(|| {
            Arc::new(
                FakeToolHost::default().with_relay_address(&root.join("r.sock").to_string_lossy()),
            )
        });
        let (host, targets) = hosted(
            (orch.box_id(), orch.store.server_id()),
            SshCli::at(fake.program()).with_control_dir(root.join("ctl")),
            &helper,
            tools.as_ref(),
            git,
            BTreeMap::from([(core, path.clone())]),
            &scratch,
        )
        .await;
        Self {
            _dir: dir,
            core,
            path,
            head,
            remote,
            target,
            fake,
            host,
            isolator,
            verifier,
            targets,
            git: git.clone(),
            root,
            scratch,
            helper,
            tools,
            seen: Arc::default(),
            keep: Arc::default(),
            driving: (orch.box_id(), orch.owner()),
            orch,
        }
    }

    /// This process restarted (or another box's): a fresh host and targets over the same fake and
    /// helper, as the box [`driving`](Self::driving), which know no home and no run.
    async fn restart(&mut self) {
        let (host, targets) = hosted(
            (self.driving.0, self.orch.store.server_id()),
            SshCli::at(self.fake.program()).with_control_dir(self.root.join("ctl")),
            &self.helper,
            self.tools.as_ref(),
            &self.git,
            BTreeMap::from([(self.core, self.path.clone())]),
            &self.scratch,
        )
        .await;
        self.host = host;
        self.targets = targets;
    }

    /// The sessions the agent started, in order.
    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The remote's home as its `$HOME` answers it, a string.
    fn home_str(&self) -> String {
        self.home().to_string_lossy().into_owned()
    }

    /// `run`'s `.htui` directory on the remote, as the launcher names it.
    fn session_dir(&self, run: RunId) -> String {
        format!("{}/htui-runs/{run}/.htui", self.home_str())
    }

    /// `run`'s own directory on this box.
    fn local_dir(&self, run: RunId) -> PathBuf {
        self.root.join("sessions").join(format!("ssh-{run}"))
    }

    /// The helper's absolute path on the remote.
    async fn remote_helper(&self) -> String {
        let helper = HelperBinary::at(&self.helper)
            .await
            .expect("the helper hashes");
        format!("{}/{}", self.home_str(), helper.remote_path())
    }

    /// Every preamble the fake helper kept, oldest first.
    fn preambles(&self) -> Vec<serde_json::Value> {
        let mut found = Vec::new();
        for n in 0.. {
            let path = self
                .fake
                .home(HOST)
                .join(format!(".htui-test-preamble-{n}.json"));
            let Ok(text) = std::fs::read_to_string(&path) else {
                break;
            };
            found.push(serde_json::from_str(&text).expect("a preamble is JSON"));
        }
        found
    }

    /// Every working directory an agent on the remote started in, oldest first.
    fn remote_cwds(&self) -> Vec<String> {
        std::fs::read_to_string(self.fake.home(HOST).join(".htui-test-cwds"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The step the walk parked on for its gate.
    async fn gated(&self, run: RunId) -> htui_core::model::StepId {
        self.orch
            .steps(run)
            .await
            .into_iter()
            .find(|step| step.role == StepRole::Step && step.status == StepStatus::AwaitingApproval)
            .map(|step| step.id)
            .expect("a step awaits its gate")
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

    /// The remote's home on this box, canonical: what its `$HOME` answers.
    fn home(&self) -> PathBuf {
        std::fs::canonicalize(self.fake.home(HOST)).expect("the remote's home exists")
    }

    /// The run's directory on the remote, on this box.
    fn run_dir(&self, run: RunId) -> PathBuf {
        self.fake.home(HOST).join("htui-runs").join(run.to_string())
    }

    /// The clone's directory on the remote, on this box.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.fake.home(HOST).join(target_dir(run, self.core))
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

/// The demo store with a second machine box of this user, [`second_box`]: no store writer makes
/// one, and D1's case drives from it.
fn demo_with_second_box() -> MemStore {
    let mut data = htui_core::fixtures::demo_data();
    let mut second = data.boxes[0].clone();
    second.id = second_box();
    second.hostname = "LAPTOP-HTUI".to_owned();
    data.boxes.push(second);
    MemStore::from_demo(data)
}

/// The second machine box of [`demo_with_second_box`].
fn second_box() -> BoxId {
    BoxId::from_uuid(uuid::Uuid::from_u128(0x5ec0))
}

/// The host of box `who.0` and server `who.1` over `cli` uploading `helper`, with
/// [`SshSessions`] when `tools` is given (the relay over it, the run directories in `sessions`
/// beside `scratch`, [`DRIVER`]), and its targets.
async fn hosted(
    who: (BoxId, &str),
    cli: SshCli,
    helper: &Path,
    tools: Option<&Arc<FakeToolHost>>,
    git: &Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: &Path,
) -> (Arc<SshHost>, Arc<dyn TargetOps>) {
    let mut host = SshHost::new(
        cli,
        who.0,
        who.1,
        HelperBinary::at(helper).await.expect("the helper hashes"),
    );
    if let Some(tools) = tools {
        host = host.with_sessions(SshSessions {
            relay: Some(relay_source(Arc::clone(tools) as Arc<dyn ToolHost>)),
            run_dirs: scratch.with_file_name("sessions"),
            driver: DRIVER.to_owned(),
        });
    }
    let host = Arc::new(host);
    let targets = Arc::new(ssh_targets(
        Arc::clone(&host),
        git.clone(),
        checkouts,
        scratch.to_path_buf(),
    ));
    (host, targets)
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
    /// What `pwd -P` printed as a `command_run` through the place's decorator.
    command: Option<String>,
}

/// Whether the [`Placing`] driver leaves one more session running on the remote (once), and the
/// clients of those it left.
#[derive(Debug, Default)]
struct Keep {
    on: std::sync::atomic::AtomicBool,
    clients: Mutex<Vec<Spawned>>,
}

/// The agent as an adapter carries it: a placed session's launch is wrapped by its place's
/// decorator with stdin and spawned through `placement::spawn_wrapped`, so its preamble crosses
/// to the fake helper (the launch: `sh` recording its working directory in the remote's
/// `~/.htui-test-cwds`, with a CLI-style config argument under the place's `mcp_dir`); then a
/// `pwd -P` runs as a `command_run` through the same decorator ([`PlacedShell`]); then the
/// scripted session plays.
#[derive(Debug)]
struct Placing {
    inner: Box<dyn AgentDriver>,
    seen: Arc<Mutex<Vec<Seen>>>,
    keep: Arc<Keep>,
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
                command: None,
            };
            if let Some(place) = &spec.place {
                let mut args = vec![
                    "-c".to_owned(),
                    "pwd -P >>\"$HOME/.htui-test-cwds\"".to_owned(),
                    "agent".to_owned(),
                ];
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
                let status = client.wait().await.expect("the client ends");
                assert!(
                    status.success(),
                    "the session's client: {status}: {:?}",
                    client.stderr_tail()
                );
                if self
                    .keep
                    .on
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    let sleeping = ResolvedLaunch {
                        command: "sleep".to_owned(),
                        args: vec!["1000".to_owned()],
                        env: BTreeMap::new(),
                        env_remove: Vec::new(),
                    };
                    let wrapped = place
                        .decorator
                        .wrap(&sleeping, &spec.cwd, true)
                        .expect("the launch is carried to the remote");
                    let client = spawn_wrapped(wrapped).await.expect("the ssh client runs");
                    self.keep
                        .clients
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(client);
                }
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
            name: format!("{}-target-ssh-{id}", row.key),
            description: "a target_ssh case's edit of the live graph".to_owned(),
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
                reason: "a target_ssh case's edit of the live graph".to_owned(),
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

/// The happy path: prepare opens `htui-runs/<run>` under the remote's home with its marker and
/// seeds the clone at `htui-runs/<run>/<repo>`, which the remote box records as the absolute
/// remote path; the run parks at collect; the test commits in the clone, collect brings
/// `htui/item/FEAT-3` home, the run is `done`, and its end removes the run's directory.
#[tokio::test]
async fn target_ssh_a_run_is_prepared_on_the_remote_collected_and_released() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;

    let run = fix.start().await;

    // Prepare: the run's directory and its marker, under the remote's home.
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
        .home()
        .join(target_dir(run, fix.core))
        .to_string_lossy()
        .into_owned();
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == fix.remote && path.local_path == on_remote),
        "{paths:?}"
    );
    let row = fix.collect_row(run).await;
    assert_eq!(
        (row.state, row.target_dir.as_str()),
        (CollectState::Waiting, target_dir(run, fix.core).as_str())
    );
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
    assert!(fix.home().join("htui-runs").is_dir(), "only the run's");
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
    // Every call went to the locator's destination.
    let calls = fix.fake.calls();
    assert!(!calls.is_empty());
    for call in &calls {
        let at = call.iter().position(|word| word == "--").expect("a `--`");
        assert_eq!(call.get(at + 1).map(String::as_str), Some(HOST), "{call:?}");
    }
}

/// A remote that cannot be reached before prepare fails the run with a prepare refusal that
/// names the destination, and nothing is held.
#[tokio::test]
async fn target_ssh_an_unreachable_remote_fails_the_run_at_prepare() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    fix.fake.unreachable(HOST);

    let (run, outcome) = fix.claim().await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    let dest = SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    };
    let row = fix.orch.run(run).await;
    assert_eq!(
        row.failure,
        Some(prepare_refused(
            TARGET_NAME,
            &ssh_unreachable(
                &dest,
                &format!("ssh: connect to host {HOST} port 22: Connection refused")
            )
        ))
    );
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
    assert!(!fix.run_dir(run).exists());
    assert_eq!(fix.local(LOCAL_BRANCH).await, None);
}

/// R1 (F3): the engine reads a run's place for a release without an open (`place_held`, a
/// process that never opened the run, as after a restart). Before any open the run root is the
/// login directory, where every exec starts, so the place answers relative paths there and
/// nothing panics; nothing is reached on the remote to answer it.
#[tokio::test]
async fn target_ssh_a_place_held_before_any_open_is_under_the_login_directory() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    let binding = TargetBinding {
        target: fix
            .orch
            .store
            .target(fix.target)
            .await
            .expect("the ssh target"),
        bound: None,
        host: None,
    };
    assert_eq!(fix.host.home_of(fix.target), None, "never opened");

    let place = fix
        .targets
        .place_held(&binding, RunId::new(), &[])
        .await
        .expect("a place, not a refusal");
    assert!(place.is_some());
    assert!(place.and_then(|place| place.session).is_none(), "no relay");
    assert_eq!(
        fix.targets.clone_path(&binding, "htui-runs/r/core"),
        PathBuf::from("htui-runs/r/core")
    );
    assert!(fix.fake.calls().is_empty(), "{:?}", fix.fake.calls());
}

/// The remote's destination, as the locator names it.
fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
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

/// The processes of group `pgid` that are still running (not zombies).
fn running_in_group(pgid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(Result::ok)
    {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let running = !matches!(fields.first(), Some(&("Z" | "X")));
        if running && fields.get(2).and_then(|pgrp| pgrp.parse::<u32>().ok()) == Some(pgid) {
            found.push(pid);
        }
    }
    found
}

/// Waits up to ten seconds for group `pgid` to be gone.
async fn await_group_gone(pgid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = running_in_group(pgid);
        if left.is_empty() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "group {pgid} still runs {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// MOD-131 M2 (P22-P25): a driven run on an ssh target with sessions works two agent steps or
/// more in worktrees under `<home>/htui-runs/<run>/steps/` on the remote. Each session's place is
/// `<host> over ssh`; htui's server is relayed to the uploaded helper and a `.addr` of its own
/// under `.htui`; the preamble carries the relay link and the CLI config staged from `mcp_dir`;
/// a `command_run` goes through the same decorator. The run parks at collect, collects, and at
/// its end the remote run directory, every `.sock` and the run's own directory here are gone.
#[tokio::test]
async fn target_ssh_a_run_with_sessions_works_on_the_remote() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::with_sessions(&git).await;
    let run = fix.start().await;
    let home = fix.home_str();
    assert!(home.len() <= 36, "{home}");
    let dir = fix.session_dir(run);
    let steps = format!("{home}/htui-runs/{run}/steps/");
    let helper = fix.remote_helper().await;
    let place = format!("{} over ssh", dest());

    let seen = fix.seen();
    assert!(seen.len() >= 2, "two sessions or more: {seen:?}");
    let mut addresses = std::collections::BTreeSet::new();
    for session in &seen {
        assert_eq!(
            session.place.as_deref(),
            Some(place.as_str()),
            "{session:?}"
        );
        let cwd = session.cwd.to_string_lossy().into_owned();
        assert!(cwd.starts_with(&steps), "{session:?}");
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(own.command, helper, "{session:?}");
        let address = own.env.get(FAKE_ADDR_ENV).expect("relayed");
        assert!(
            address.starts_with(&format!("{dir}/")) && address.ends_with(".addr"),
            "{address}"
        );
        assert!(addresses.insert(address.clone()), "each session its own");
        assert_eq!(session.command, Some(format!("{cwd}\n")), "{session:?}");
    }
    // Each agent started in its step's tree on the remote.
    let cwds: Vec<String> = seen
        .iter()
        .map(|session| session.cwd.to_string_lossy().into_owned())
        .collect();
    assert_eq!(fix.remote_cwds(), cwds);
    // What crossed in each session's preamble: its relay link and its staged config.
    let preambles = fix.preambles();
    assert_eq!(preambles.len(), seen.len(), "{preambles:?}");
    for (preamble, session) in preambles.iter().zip(&seen) {
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(
            preamble["link"]["address"].as_str(),
            own.env.get(FAKE_ADDR_ENV).map(String::as_str),
            "{preamble}"
        );
        let socket = preamble["link"]["socket"].as_str().expect("a socket");
        assert!(
            socket.starts_with(&format!("{dir}/")) && socket.ends_with(".sock"),
            "{preamble}"
        );
        let files = preamble["files"].as_array().expect("files");
        assert_eq!(files.len(), 1, "{preamble}");
        assert_eq!(
            (files[0]["there"].as_str(), files[0]["text"].as_str()),
            (
                Some(format!("{dir}/cfg/{CFG_NAME}").as_str()),
                Some(CFG_TEXT)
            ),
            "{preamble}"
        );
    }
    let tools = fix.tools.as_ref().expect("sessions");
    let relayed = tools.relayed_calls();
    assert_eq!(relayed.len(), seen.len(), "{relayed:?}");
    assert!(
        relayed.iter().all(|call| call.binary == helper),
        "{relayed:?}"
    );
    assert!(fix.local_dir(run).is_dir());

    // Collect, then the run's end: nothing of the run is left, there or here.
    let tip = fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    assert!(!fix.run_dir(run).exists(), "the run's directory is gone");
    assert_eq!(sockets_under(&fix.fake.home(HOST)), Vec::<PathBuf>::new());
    assert!(
        !fix.local_dir(run).exists(),
        "the run's own directory is gone"
    );
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
}

/// MOD-131 M2 P27, P28: a run cancelled while a process of one of its sessions still runs on the
/// remote: the release kills its group and removes the run's directory there and its own here.
#[tokio::test]
async fn target_ssh_cancelling_a_run_kills_its_remote_group_and_removes_the_run_dir() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::with_sessions(&git).await;
    fix.keep.on.store(true, std::sync::atomic::Ordering::SeqCst);
    let run = fix.start().await;

    // The one group still recorded under `.htui` and running: the kept session's.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let group = loop {
        let groups: Vec<u32> = std::fs::read_dir(fix.run_dir(run).join(".htui"))
            .expect("the run's .htui")
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("htui-exec-") && name.ends_with(".pid")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .filter_map(|text| text.trim().parse().ok())
            .filter(|group| !running_in_group(*group).is_empty())
            .collect();
        if groups.len() == 1 {
            break groups[0];
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "one running group: {groups:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    let outcome = with_engine!(&fix, |engine| engine
        .dispatch(Command::CancelRun { run })
        .await)
    .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Cancelled);
    await_group_gone(group).await;
    assert!(!fix.run_dir(run).exists(), "the run's directory is gone");
    assert!(
        !fix.local_dir(run).exists(),
        "the run's own directory is gone"
    );
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
}

/// MOD-131 M2 P22 (restart): a fresh host meets a run whose prepare is `Done`. The engine places
/// the run before it opens it, while the host knows no home, so the place hands a `cwd` relative
/// to the login directory; the session wrapper enters it from there, and the agent starts in
/// `<home>/htui-runs/<run>/steps/…`.
#[tokio::test]
async fn target_ssh_a_restarted_host_places_a_prepared_run_relative_to_the_home() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::with_sessions(&git).await;
    let gated = "prd";
    repoint(&fix.orch.store, ids::HTUI_FEAT_3, |phase| {
        phase.isolation = Some(Isolation::Worktree);
        phase.gate = if phase.name == gated {
            Gate::Always
        } else {
            Gate::Never
        };
    })
    .await;
    let (run, outcome) = fix.claim().await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "parked at {gated}'s gate"
    );
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    let step = fix.gated(run).await;
    let before = fix.seen().len();

    fix.restart().await;
    assert_eq!(fix.host.home_of(fix.target), None, "a fresh host");
    with_engine!(&fix, |engine| engine
        .dispatch(Command::AnswerGate {
            run,
            step,
            answer: GateAnswer::Approved,
        })
        .await)
    .expect("the gate is answered");

    let after: Vec<Seen> = fix.seen().split_off(before);
    assert!(!after.is_empty(), "sessions after the restart");
    let relative = format!("htui-runs/{run}/steps/");
    assert!(
        after
            .iter()
            .any(|session| session.cwd.is_relative() && session.cwd.starts_with(&relative)),
        "{after:?}"
    );
    let steps = format!("{}/htui-runs/{run}/steps/", fix.home_str());
    let cwds = fix.remote_cwds();
    assert_eq!(cwds.len(), fix.seen().len(), "{cwds:?}");
    for cwd in &cwds[before..] {
        assert!(cwd.starts_with(&steps), "{cwd}");
    }
    // A `command_run` through the same decorator starts there too.
    for session in &after {
        let ran = session.command.as_deref().expect("a command ran");
        assert!(ran.starts_with(&steps), "{session:?}");
    }
}

/// MOD-131 D1: a target whose host refuses this box's key fails prepare with the host's own
/// sentence: not reachable from this box, by its name.
#[tokio::test]
async fn target_ssh_a_host_refusing_this_boxs_key_fails_prepare_unreachable_from_here() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::with_sessions(&git).await;
    fix.fake
        .fail_next(HOST, 255, "dev@h: Permission denied (publickey).\n");

    let (run, outcome) = fix.claim().await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    let failure = fix.orch.run(run).await.failure.expect("a failure");
    assert_eq!(
        failure,
        prepare_refused(
            TARGET_NAME,
            &target_unreachable_from(DRIVER, &ssh_auth_refused(&dest()))
        )
    );
    assert!(
        failure.starts_with(&format!(
            "prepare could not reach target `{TARGET_NAME}`: unreachable from {DRIVER}: "
        )),
        "{failure}"
    );
    assert_eq!(fix.host.held(), Vec::<RunId>::new());
    assert!(fix.seen().is_empty());
}

/// MOD-131 P29: on a box with no `ssh` on its `PATH` the production ssh targets are
/// unreachable with [`no_ssh_cli`]: a run on an ssh target fails at prepare with it.
#[tokio::test]
async fn target_ssh_a_box_without_ssh_refuses_with_no_ssh_cli() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::new(&git).await;
    let empty = fix.root.join("empty-path");
    std::fs::create_dir_all(&empty).expect("a directory");
    let mut env = ProbeEnv::host(fix.root.clone());
    env.vars.retain(|name, _| !name.starts_with("HTUI_TOOL_"));
    env.vars
        .insert("PATH".to_owned(), empty.to_string_lossy().into_owned());
    fix.targets = production_ssh_targets(
        SshProductionTargets {
            box_id: fix.orch.box_id(),
            server_id: fix.orch.store.server_id().to_owned(),
            driver: DRIVER.to_owned(),
            scratch: fix.scratch.clone(),
            tools: None,
            ssh: SshProgram::OnPath(env),
            helper: Some(fix.helper.clone()),
        },
        BTreeMap::from([(fix.core, fix.path.clone())]),
    )
    .await;

    let (run, outcome) = fix.claim().await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(
        fix.orch.run(run).await.failure,
        Some(prepare_refused(
            TARGET_NAME,
            &no_ssh_cli("no `ssh` on PATH")
        ))
    );
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
    assert!(fix.fake.calls().is_empty(), "{:?}", fix.fake.calls());
}

/// MOD-131 P29: the production ssh targets over a client given to them carry sessions: the
/// relay over the tool host, the helper given, the run directories under `<scratch>/sessions`.
#[tokio::test]
async fn target_ssh_production_targets_carry_sessions() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::with_sessions(&git).await;
    let tools = Arc::clone(fix.tools.as_ref().expect("sessions"));
    fix.targets = production_ssh_targets(
        SshProductionTargets {
            box_id: fix.orch.box_id(),
            server_id: fix.orch.store.server_id().to_owned(),
            driver: DRIVER.to_owned(),
            scratch: fix.scratch.clone(),
            tools: Some(tools as Arc<dyn ToolHost>),
            ssh: SshProgram::At(
                SshCli::at(fix.fake.program()).with_control_dir(fix.root.join("c2")),
            ),
            helper: Some(fix.helper.clone()),
        },
        BTreeMap::from([(fix.core, fix.path.clone())]),
    )
    .await;
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));

    let run = fix.start().await;
    let seen = fix.seen();
    assert!(!seen.is_empty());
    let place = format!("{} over ssh", dest());
    assert!(
        seen.iter()
            .all(|session| session.place.as_deref() == Some(place.as_str())),
        "{seen:?}"
    );
    let local = fix.scratch.join("sessions").join(format!("ssh-{run}"));
    assert!(local.is_dir(), "{}", local.display());
    assert_eq!(fix.targets.held().await, Ok(vec![run]));

    fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert!(!fix.run_dir(run).exists());
    assert!(!local.exists());
}

/// MOD-131 D1: a run started from a second box on a target the first box bound is driven by the
/// second: the run records it as its executing box, the run marker on the remote names it, and
/// its sessions run on the remote as from the first.
#[tokio::test]
async fn target_ssh_a_second_box_drives_a_run_on_a_target_the_first_bound() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::with_sessions(&git).await;
    let second = second_box();
    assert_ne!(second, fix.orch.box_id());
    fix.driving = (second, uuid::Uuid::now_v7());
    fix.orch
        .store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: fix.core,
            box_id: second,
            local_path: fix.path.to_string_lossy().into_owned(),
            updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
        })
        .await
        .expect("both ids name rows");
    fix.restart().await;

    let run = fix.start().await;
    let row = fix.orch.run(run).await;
    assert_eq!(row.executing_box_id, Some(second), "{row:?}");
    assert_eq!(row.target_box_id, fix.remote, "the work runs on the remote");
    let marker: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fix.run_dir(run).join(RUN_MARKER)).expect("the marker"),
    )
    .expect("JSON");
    assert_eq!(marker["driver"], second.to_string());
    let place = format!("{} over ssh", dest());
    let seen = fix.seen();
    assert!(seen.len() >= 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|session| session.place.as_deref() == Some(place.as_str())),
        "{seen:?}"
    );

    fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert!(!fix.run_dir(run).exists());
}
