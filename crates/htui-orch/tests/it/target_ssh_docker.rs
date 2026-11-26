//! MOD-131 M3 T7: an `ssh_docker` target end to end over the fake ssh CLI, the fake docker CLI
//! on the fake remote's `PATH`, and real `git`.
//!
//! The engine runs over [`FakeOrchestrator::demo`]'s store with an `ssh_docker` target bound to a
//! remote machine and its container through `bind_remote_container`, its probe recorded with the
//! image's digest, its runnable set every kind. Its target operations are [`ssh_docker_targets`]
//! over an [`SshDockerHost`] driving [`FakeSsh`], whose host `h` runs [`FakeDocker`]: prepare
//! opens the run's place on the remote and its container there and seeds the clone in the
//! container's run volume (`/htui/htui-runs/<run>/<repo>`); the [`Placing`] driver carries each
//! session's launch into the container through `placement::spawn_wrapped` (the stdin preamble
//! crosses to the fake helper standing in for `/opt/htui/bin/htui`, which keeps it in the
//! container's home) and runs a `command_run` through the same decorator; collect brings the run
//! branch home, and the run's end removes the container, its volume, the remote `htui-runs/<run>`
//! and the run's directory here. As in `target_ssh`, the graph's steps commit nothing
//! (decision B), so each case commits into the clone itself, in the fake container's directory.
//!
//! The fake docker's `rm` ends no process, as a real `docker rm -f` does: the remote's `docker`
//! is [`KILLING_DOCKER`], which kills each group the container's sessions recorded before it
//! hands `rm` to the fake. The fake container's `/tmp` is this box's, so a run's pid directory
//! (`/tmp/pids-htui-run-<run>`) lands here; the fixture removes it.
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

use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{HELPER_PATH, LABEL_BOX, RUN_ROOT, run_name};
use htui_agent::driver::{
    AgentDriver, AgentSession, DriverCaps, DriverFuture, McpServerSpec, SessionSpec,
};
use htui_agent::launch::{ResolvedLaunch, Spawned};
use htui_agent::placement::spawn_wrapped;
use htui_agent::probe::ProbeEnv;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::docker::SshDockerHost;
use htui_agent::ssh::host::{HelperBinary, RUN_MARKER, SshHost, SshProgram, SshSessions};
use htui_agent::ssh::testkit::{FAKE_HELPER, FakeSsh, write_fake_helper};
use htui_agent::ssh::{SshDest, no_ssh_cli, ssh_auth_refused, target_unreachable_from};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, BoxProbe, COLLECT_KEY, COLLECT_POSITION, CollectState, ComponentId,
    ComponentPort, Gate, IntegrateMode, Isolation, ItemId, NewComponent, NewRemoteContainer,
    NewRepo, NewStepGraph, NewTarget, OsFamily, PREPARE_KEY, PREPARE_POSITION, PhaseId,
    RepoBoxPath, RepoId, RunCollect, RunId, RunMode, RunStatus, SnapshotCandidate, Split,
    StepGraphId, StepGraphPhase, StepRole, StepStatus, TargetId, TargetKind, TargetProbe,
    TargetProbeOutcome,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CasOutcome, ComponentKindStore as _, ComponentStore as _, MemStore, ReadStore as _,
    WriteStore as _,
};
use htui_orch::command::{Command, CommandOutcome, EngineError};
use htui_orch::components::components_not_on_target;
use htui_orch::engine::target::{CollectReport, prepare_refused};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FAKE_ADDR_ENV, FakeOrchestrator, FakeToolHost, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::docker::{UnreachableTargets, relay_source};
use htui_orch::target::kinds::KindTargets;
use htui_orch::target::ops::{TargetOps, run_branch, target_dir};
use htui_orch::target::ssh::{SshProductionHost, SshProductionTargets};
use htui_orch::target::ssh_docker::ssh_docker_targets;
use htui_orch::tools::ToolHost;
use htui_orch::verify::{CommandShell as _, PlacedShell, ShellVerifier, VERIFY_CLASS};

use crate::write_executable::write_executable;

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3` (P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The ssh_docker target's name, as refusals show it.
const TARGET_NAME: &str = "driven ssh docker";

/// The remote machine's host, as the locator and the fake name it: one letter, so the home
/// stays short.
const HOST: &str = "h";

/// The image the locator names.
const IMAGE: &str = "example/dev:1";

/// The digest the target's probe recorded: the image the run container is made from.
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// This box's hostname, as a host with sessions names it when a target cannot be reached.
const DRIVER: &str = "drv";

/// What the [`Placing`] driver writes as a session's CLI config, under the place's `mcp_dir`.
const CFG_TEXT: &str = "{\"mcpServers\":{}}";

/// The config's file name under `mcp_dir`.
const CFG_NAME: &str = "c.json";

/// The remote's `docker`: before the fake's `rm` removes a run container, it kills every group
/// that container's sessions recorded in its pid directory (`/tmp/pids-<container>`, this box's
/// `/tmp` under the fake), as a real `docker rm -f` ends every process of the container. `%s` is
/// the fake docker's path.
const KILLING_DOCKER: &str = r#"#!/bin/sh
if [ "$1" = rm ]; then
  for a do
    case $a in
      htui-run-*)
        for f in "/tmp/pids-$a"/htui-exec-*.pid; do
          [ -f "$f" ] || continue
          g=$(cat "$f")
          case $g in ''|*[!0-9]*) continue ;; esac
          kill -9 "-$g" 2>/dev/null
        done ;;
    esac
  done
fi
exec '%s' "$@"
"#;

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and its target operations, every kind runnable, bound to `$engine` while `$body` is evaluated
/// (`target_ssh`'s `with_engine`).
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
            tools: Some(Arc::clone(&fix.tools) as Arc<dyn ToolHost>),
            targets: Some(fix.targets.as_ref()),
            components: None,
        })
        .with_runnable_kinds(TargetKind::ALL);
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and an `ssh_docker` target on [`HOST`] from
/// [`IMAGE`], bound to a remote machine and its container, probed, set at the project level.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The remote machine the target's container is on.
    machine: BoxId,
    /// The container box the target is bound to.
    container: BoxId,
    /// The ssh_docker target.
    target: TargetId,
    fake: FakeSsh,
    docker: FakeDocker,
    host: Arc<SshDockerHost>,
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
    /// The engine's tool host, whose relay each session's forward reaches.
    tools: Arc<FakeToolHost>,
    /// The sessions the [`Placing`] driver started, in order.
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Whether the [`Placing`] driver leaves one more session running in the container, and the
    /// clients it left so.
    keep: Arc<Keep>,
    /// The box the engines and the host run as, and its claim owner: this box unless a case
    /// drives from another (D1).
    driving: (BoxId, uuid::Uuid),
    /// The runs whose pid directory under this box's `/tmp` the fixture removes.
    runs: Mutex<Vec<RunId>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let runs = self
            .runs
            .lock()
            .map(|runs| runs.clone())
            .unwrap_or_default();
        for run in runs {
            let _ = std::fs::remove_dir_all(pid_dir(run));
        }
    }
}

/// The pid directory of `run`'s sessions in its container: `/tmp/pids-<container>`, this box's
/// under the fake.
fn pid_dir(run: RunId) -> PathBuf {
    PathBuf::from(format!("/tmp/pids-{}", run_name(run)))
}

impl Fixture {
    async fn new(git: &Cli) -> Self {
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
        let (machine, container, target) = bind_ssh_docker_target(&orch).await;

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
        let docker = FakeDocker::new(root.join("d"));
        docker.add_image(IMAGE, DIGEST);
        docker.helper(FAKE_HELPER);
        let killing = root.join("kd").join("docker");
        write_executable(
            &killing,
            KILLING_DOCKER.replace("%s", &docker.program().to_string_lossy()),
        );
        fake.docker(HOST, &killing);
        let helper = write_fake_helper(&root.join("b"));
        let tools = Arc::new(
            FakeToolHost::default().with_relay_address(&root.join("r.sock").to_string_lossy()),
        );
        let (host, targets) = hosted(
            (orch.box_id(), orch.store.server_id()),
            SshCli::at(fake.program()).with_control_dir(root.join("ctl")),
            &helper,
            &tools,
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
            machine,
            container,
            target,
            fake,
            docker,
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
            runs: Mutex::default(),
            orch,
        }
    }

    /// This process restarted (or another box's): a fresh host and targets over the same fakes
    /// and helper, as the box [`driving`](Self::driving), which know no run.
    async fn restart(&mut self) {
        let (host, targets) = hosted(
            (self.driving.0, self.orch.store.server_id()),
            SshCli::at(self.fake.program()).with_control_dir(self.root.join("ctl")),
            &self.helper,
            &self.tools,
            &self.git,
            BTreeMap::from([(self.core, self.path.clone())]),
            &self.scratch,
        )
        .await;
        self.host = host;
        self.targets = targets;
    }

    /// `run` remembered, so the fixture removes its pid directory.
    fn mind(&self, run: RunId) -> RunId {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(run);
        run
    }

    /// The sessions the agent started, in order.
    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The remote's home on this box, canonical: what its `$HOME` answers.
    fn home(&self) -> PathBuf {
        std::fs::canonicalize(self.fake.home(HOST)).expect("the remote's home exists")
    }

    /// The run's directory on the remote machine, on this box.
    fn run_dir(&self, run: RunId) -> PathBuf {
        self.fake.home(HOST).join("htui-runs").join(run.to_string())
    }

    /// `run`'s own directory on this box.
    fn local_dir(&self, run: RunId) -> PathBuf {
        self.root.join("sessions").join(format!("ssh-{run}"))
    }

    /// `run`'s container's filesystem on this box: `<it><path>` is `<path>` in the container.
    fn container_dir(&self, run: RunId) -> PathBuf {
        self.docker.container_dir(&run_name(run))
    }

    /// `path` in `run`'s container as the container names it, from where the fake keeps it.
    fn inside(&self, run: RunId, path: &str) -> String {
        let fs = self.container_dir(run).to_string_lossy().into_owned();
        path.strip_prefix(&fs)
            .unwrap_or_else(|| panic!("{path} is not in {fs}"))
            .to_owned()
    }

    /// The clone's directory in the container's run volume, on this box.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.container_dir(run)
            .join(RUN_ROOT.trim_start_matches('/'))
            .join(target_dir(run, self.core))
    }

    /// The container's home on this box.
    fn container_home(&self, run: RunId) -> PathBuf {
        self.container_dir(run).join("home/htui")
    }

    /// Every preamble the fake helper kept in `run`'s container, oldest first.
    fn preambles(&self, run: RunId) -> Vec<serde_json::Value> {
        let mut found = Vec::new();
        for n in 0.. {
            let path = self
                .container_home(run)
                .join(format!(".htui-test-preamble-{n}.json"));
            let Ok(text) = std::fs::read_to_string(&path) else {
                break;
            };
            found.push(serde_json::from_str(&text).expect("a preamble is JSON"));
        }
        found
    }

    /// Every working directory an agent in `run`'s container started in, as the container
    /// names it, oldest first.
    fn container_cwds(&self, run: RunId) -> Vec<String> {
        std::fs::read_to_string(self.container_home(run).join(".htui-test-cwds"))
            .unwrap_or_default()
            .lines()
            .map(|line| self.inside(run, line))
            .collect()
    }

    /// `FEAT-3` enqueued on the target (in `workspace`, if any) and claimed: the outcome.
    async fn claim_in(
        &self,
        workspace: Option<htui_core::model::WorkspaceId>,
    ) -> (RunId, CommandOutcome) {
        let run = with_engine!(self, |engine| Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            workspace
        ))
        .await)
        .expect("the ssh_docker target is runnable in this engine");
        let run = self.mind(run);
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        (run, outcome)
    }

    /// `FEAT-3` enqueued on the target and claimed: the outcome of the claim.
    async fn claim(&self) -> (RunId, CommandOutcome) {
        self.claim_in(None).await
    }

    /// [`Self::claim`], which parks at collect: prepare opened the run's place and container
    /// and seeded the clone.
    async fn start(&self) -> RunId {
        let (run, outcome) = self.claim().await;
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
        assert!(self.orch.run(run).await.is_driven());
        run
    }

    /// [`Self::claim`], which fails: the run's failure.
    async fn fail(&self) -> (RunId, String) {
        let (run, outcome) = self.claim().await;
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
        let failure = self.orch.run(run).await.failure.expect("a failure");
        (run, failure)
    }

    /// `Command::Collect`, then the driving box's collect.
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

    /// Whether nothing of `run` is left: no container, no volume, no run directory on the
    /// remote, no directory here, and the host holds nothing.
    async fn assert_gone(&self, run: RunId) {
        let ctr = run_name(run);
        assert_eq!(self.docker.status(&ctr), None, "the container is gone");
        assert!(!self.container_dir(run).exists(), "its filesystem too");
        assert!(
            !self.docker.volumes().contains(&ctr),
            "its volume is gone: {:?}",
            self.docker.volumes()
        );
        assert!(!self.run_dir(run).exists(), "htui-runs/<run> is gone");
        assert!(!self.local_dir(run).exists(), "the run's own directory");
        assert_eq!(self.host.held().await, Ok(Vec::new()));
        assert_eq!(self.targets.held().await, Ok(Vec::new()));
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

/// The ssh side of box `who.0` and server `who.1` over `cli` uploading `helper`, with
/// [`SshSessions`] (the relay over `tools`, the run directories in `sessions` beside `scratch`,
/// [`DRIVER`]), its ssh_docker host and its targets.
async fn hosted(
    who: (BoxId, &str),
    cli: SshCli,
    helper: &Path,
    tools: &Arc<FakeToolHost>,
    git: &Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: &Path,
) -> (Arc<SshDockerHost>, Arc<dyn TargetOps>) {
    let ssh = SshHost::new(
        cli,
        who.0,
        who.1,
        HelperBinary::at(helper).await.expect("the helper hashes"),
    )
    .with_sessions(SshSessions {
        relay: Some(relay_source(Arc::clone(tools) as Arc<dyn ToolHost>)),
        run_dirs: scratch.with_file_name("sessions"),
        driver: DRIVER.to_owned(),
    });
    let host = Arc::new(SshDockerHost::new(ssh));
    let targets = Arc::new(ssh_docker_targets(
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

/// Whether the [`Placing`] driver leaves one more session running in the container (once), and
/// the clients of those it left.
#[derive(Debug, Default)]
struct Keep {
    on: std::sync::atomic::AtomicBool,
    clients: Mutex<Vec<Spawned>>,
}

/// The agent as an adapter carries it (`target_ssh`'s twin): a placed session's launch is
/// wrapped by its place's decorator with stdin and spawned through `placement::spawn_wrapped`,
/// so its preamble crosses to the fake helper in the container (the launch: `sh` recording its
/// working directory in the container's `~/.htui-test-cwds`, with a CLI-style config argument
/// under the place's `mcp_dir`); then a `pwd -P` runs as a `command_run` through the same
/// decorator ([`PlacedShell`]); then the scripted session plays.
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
                    .expect("the launch is carried into the container");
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
                        .expect("the launch is carried into the container");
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

/// An `ssh_docker` target on [`HOST`] from [`IMAGE`], bound through `bind_remote_container` to a
/// new remote machine of this box's user and its container, its probe recorded with
/// [`DIGEST`], set at the demo project's level. The machine declares `docker` and the container
/// every tag this box has, so the target is ready and `FEAT-3` passes `R-ORCH-10` there.
async fn bind_ssh_docker_target(orch: &FakeOrchestrator) -> (BoxId, BoxId, TargetId) {
    let target = orch
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: TARGET_NAME.to_owned(),
            kind: TargetKind::SshDocker,
            locator: serde_json::json!({ "host": HOST, "image": IMAGE }),
        })
        .await
        .expect("the ssh_docker target is created");
    let (machine, container) = (BoxId::new(), BoxId::new());
    orch.store
        .bind_remote_container(NewRemoteContainer {
            machine,
            container,
            owner: orch.box_id(),
            hostname: HOST.to_owned(),
            os_family: OsFamily::Linux,
            arch: std::env::consts::ARCH.to_owned(),
            container_hostname: format!("{HOST}-container"),
            target: target.id,
        })
        .await
        .expect("the ssh_docker target takes a remote container");
    let at = orch.clock.now();
    orch.store
        .record_target_probe(&TargetProbe {
            target: target.id,
            at,
            by: orch.box_id(),
            outcome: TargetProbeOutcome::Probed {
                child: BoxProbe {
                    box_id: container,
                    os_version: "test linux".to_owned(),
                    cpu: "test cpu".to_owned(),
                    ram_mb: None,
                    gpu_present: false,
                    gpu_vendor: None,
                    tools: Vec::new(),
                    probed_tags: Vec::new(),
                    htui_version: env!("CARGO_PKG_VERSION").to_owned(),
                    spec_digest: "0".repeat(64),
                    probed_at: at,
                },
                os_family: OsFamily::Linux,
                arch: "x86_64".to_owned(),
                image_digest: Some(DIGEST.to_owned()),
            },
        })
        .await
        .expect("the bound container takes the probe");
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
    tags.push("docker".to_owned());
    tags.sort();
    tags.dedup();
    for id in [machine, container] {
        let edited = orch
            .store
            .edit_box(
                id,
                0,
                BoxEdit {
                    declared_tags: Some(tags.clone()),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect("the box accepts the edit");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    }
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
    (machine, container, target.id)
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
            name: format!("{}-target-ssh-docker-{id}", row.key),
            description: "a target_ssh_docker case's edit of the live graph".to_owned(),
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
                reason: "a target_ssh_docker case's edit of the live graph".to_owned(),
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

/// The remote's destination, as the locator names it.
fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

/// The place every session of `run` is given.
fn place_of(run: RunId) -> String {
    format!("container {} on {} over ssh", run_name(run), dest())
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

/// MOD-117: a postgres component in the platform workspace, for every project of it.
async fn add_component(orch: &FakeOrchestrator) -> ComponentId {
    let kind = orch
        .store
        .component_kinds()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|kind| kind.slug == "postgres")
        .expect("the bundled catalogue holds postgres");
    let container = kind.spec.containers[0].clone();
    orch.store
        .add_component(NewComponent {
            id: ComponentId::new(),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: None,
            name: "db".to_owned(),
            kind_id: kind.id,
            version: kind.spec.default_version.clone(),
            containers: vec![container.key.clone()],
            services: kind
                .spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            ports: container
                .ports
                .iter()
                .map(|port| ComponentPort {
                    container: container.key.clone(),
                    port: port.name.clone(),
                    host: port.host,
                })
                .collect(),
        })
        .await
        .expect("the component is new")
        .id
}

/// The happy path (plan P42, P44): prepare opens the run's place on the remote machine and its
/// container there and seeds the clone in the container's run volume, which the container box
/// records as `/htui/htui-runs/<run>/<repo>`. Two agent steps or more work in worktrees there:
/// each session's place is the container on `h` over ssh, htui's server is relayed to the helper
/// at `/opt/htui/bin/htui` and a `.addr` of its own under `/opt/htui/.htui`, the preamble carries
/// the relay link and the CLI config staged from `mcp_dir`, and a `command_run` goes through the
/// same decorator. The run parks at collect, collects, and at its end the container, its volume,
/// the remote `htui-runs/<run>` and the run's own directory here are gone.
#[tokio::test]
async fn target_ssh_docker_a_run_works_in_its_container_on_the_remote_and_is_released() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    let run = fix.start().await;
    let ctr = run_name(run);

    // Prepare: the run's place on the remote machine, its marker naming this box.
    let marker: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fix.run_dir(run).join(RUN_MARKER)).expect("the marker"),
    )
    .expect("JSON");
    assert_eq!(marker["driver"], fix.orch.box_id().to_string());
    assert_eq!(marker["target"], fix.target.to_string());
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    // Its container runs, labelled with this box, and its run volume holds the clone, seeded at
    // this box's `main` on the run branch.
    assert_eq!(fix.docker.status(&ctr).as_deref(), Some("running"));
    assert!(
        fix.docker
            .labels(&ctr)
            .contains(&(LABEL_BOX.to_owned(), fix.orch.box_id().to_string())),
        "{:?}",
        fix.docker.labels(&ctr)
    );
    assert!(fix.docker.volumes().contains(&ctr));
    let clone = fix.clone_dir(run);
    assert_eq!(
        git_out(&git, &clone, &["symbolic-ref", "HEAD"]).await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        git_out(&git, &clone, &["rev-parse", "HEAD"]).await,
        fix.head
    );
    // The container box's checkout of the repo is the path in the container.
    let paths = fix
        .orch
        .store
        .repo_box_paths(fix.core)
        .await
        .expect("MemStore never fails a read");
    let in_container = format!("{RUN_ROOT}/{}", target_dir(run, fix.core));
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == fix.container && path.local_path == in_container),
        "{paths:?}"
    );
    assert!(
        paths.iter().all(|path| path.box_id != fix.machine),
        "the machine has no checkout: {paths:?}"
    );
    assert_eq!(fix.host.held().await, Ok(vec![run]));
    assert_eq!(fix.targets.held().await, Ok(vec![run]));

    // The sessions ran in the container, under its run volume.
    let steps = format!("{RUN_ROOT}/htui-runs/{run}/steps/");
    let session_dir = "/opt/htui/.htui";
    let seen = fix.seen();
    assert!(seen.len() >= 2, "two sessions or more: {seen:?}");
    let mut addresses = std::collections::BTreeSet::new();
    for session in &seen {
        assert_eq!(
            session.place.as_deref(),
            Some(place_of(run).as_str()),
            "{session:?}"
        );
        let cwd = session.cwd.to_string_lossy().into_owned();
        assert!(cwd.starts_with(&steps), "{session:?}");
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(own.command, HELPER_PATH, "{session:?}");
        let address = own.env.get(FAKE_ADDR_ENV).expect("relayed");
        assert!(
            address.starts_with(&format!("{session_dir}/")) && address.ends_with(".addr"),
            "{address}"
        );
        assert!(addresses.insert(address.clone()), "each session its own");
        let ran = session.command.as_deref().expect("a command ran");
        assert_eq!(
            fix.inside(run, ran.trim_end()),
            cwd,
            "the command ran in the step's tree: {session:?}"
        );
    }
    let cwds: Vec<String> = seen
        .iter()
        .map(|session| session.cwd.to_string_lossy().into_owned())
        .collect();
    assert_eq!(fix.container_cwds(run), cwds);
    // What crossed in each session's preamble: its relay link and its staged config, every path
    // the container's.
    let preambles = fix.preambles(run);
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
            socket.starts_with(&format!("{session_dir}/")) && socket.ends_with(".sock"),
            "{preamble}"
        );
        let files = preamble["files"].as_array().expect("files");
        assert_eq!(files.len(), 1, "{preamble}");
        assert_eq!(
            (files[0]["there"].as_str(), files[0]["text"].as_str()),
            (
                Some(format!("{session_dir}/cfg/{CFG_NAME}").as_str()),
                Some(CFG_TEXT)
            ),
            "{preamble}"
        );
    }
    let relayed = fix.tools.relayed_calls();
    assert_eq!(relayed.len(), seen.len(), "{relayed:?}");
    assert!(
        relayed.iter().all(|call| call.binary == HELPER_PATH),
        "{relayed:?}"
    );
    assert!(fix.local_dir(run).is_dir());
    assert_eq!(
        fix.collect_row(run).await.state,
        CollectState::Waiting,
        "parked"
    );
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    // Collect, then the run's end: nothing of the run is left, there or here.
    let tip = fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    fix.assert_gone(run).await;
    assert!(fix.home().join("htui-runs").is_dir(), "only the run's");
    // Every ssh call went to the locator's destination.
    let calls = fix.fake.calls();
    assert!(!calls.is_empty());
    for call in &calls {
        let at = call.iter().position(|word| word == "--").expect("a `--`");
        assert_eq!(call.get(at + 1).map(String::as_str), Some(HOST), "{call:?}");
    }
}

/// Plan P40, P42: a run cancelled while a process of one of its sessions still runs in its
/// container: the release removes the container with `docker rm -f` (which ends every process in
/// it on a real daemon), its volume, the run's directory on the remote and its own here.
///
/// The product's part is the `rm -f <container>` call. The group's end is the fixture's: the fake
/// docker's `rm` kills nothing, so [`KILLING_DOCKER`] kills the group on that call, and the check
/// only shows the call reached the remote's `docker` while the session still ran (review B-L1).
/// `ssh_docker_live` shows a real `rm -f` ending the group.
#[tokio::test]
async fn target_ssh_docker_cancelling_a_run_removes_its_container_with_rm_f_and_the_run() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    fix.keep.on.store(true, std::sync::atomic::Ordering::SeqCst);
    let run = fix.start().await;

    // The one group still recorded in the container's pid directory and running: the kept one.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let group = loop {
        let groups: Vec<u32> = std::fs::read_dir(pid_dir(run))
            .map(|entries| entries.filter_map(Result::ok).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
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
    // The product's part: the release forced the container's removal.
    let removed: Vec<Vec<String>> = fix
        .docker
        .calls()
        .into_iter()
        .filter(|call| call.first().map(String::as_str) == Some("rm"))
        .collect();
    assert!(
        removed
            .iter()
            .any(|call| call.contains(&"-f".to_owned()) && call.contains(&run_name(run))),
        "the release runs `docker rm -f <container>`: {removed:?}"
    );
    fix.assert_gone(run).await;
    // The fixture's part: KILLING_DOCKER ended the kept session's group on that `rm`.
    await_group_gone(group).await;
}

/// MOD-131 D1: a target whose machine refuses this box's key fails prepare with the host's own
/// sentence: not reachable from this box, by its name; nothing is made on the remote's docker.
#[tokio::test]
async fn target_ssh_docker_a_host_refusing_this_boxs_key_fails_prepare_unreachable_from_here() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    fix.fake
        .fail_next(HOST, 255, "dev@h: Permission denied (publickey).\n");

    let (run, failure) = fix.fail().await;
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
    assert_eq!(fix.host.held().await, Ok(Vec::new()));
    assert!(fix.seen().is_empty());
    assert_eq!(fix.docker.status(&run_name(run)), None);
    assert!(fix.docker.calls().is_empty(), "{:?}", fix.docker.calls());
}

/// MOD-131 D1: a run started from a second box on a target the first box bound is driven by the
/// second: the run records it as its executing box, the run marker on the remote and the
/// container's box label name it, and its sessions run in the container as from the first.
#[tokio::test]
async fn target_ssh_docker_a_second_box_drives_a_run_on_a_target_the_first_bound() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::new(&git).await;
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
    assert_eq!(
        row.target_box_id, fix.container,
        "the work runs in the container"
    );
    let marker: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fix.run_dir(run).join(RUN_MARKER)).expect("the marker"),
    )
    .expect("JSON");
    assert_eq!(marker["driver"], second.to_string());
    assert!(
        fix.docker
            .labels(&run_name(run))
            .contains(&(LABEL_BOX.to_owned(), second.to_string())),
        "{:?}",
        fix.docker.labels(&run_name(run))
    );
    let seen = fix.seen();
    assert!(seen.len() >= 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|session| session.place.as_deref() == Some(place_of(run).as_str())),
        "{seen:?}"
    );

    fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    fix.assert_gone(run).await;
}

/// MOD-117 D9: a driven run whose project uses components is refused at prepare, before the
/// target opens: nothing reaches the remote.
#[tokio::test]
async fn target_ssh_docker_a_run_with_components_is_refused() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git).await;
    add_component(&fix.orch).await;

    let (run, outcome) = fix.claim_in(Some(ids::WORKSPACE_PLATFORM)).await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(
        fix.orch.run(run).await.failure,
        Some(components_not_on_target(TargetKind::SshDocker))
    );
    assert!(fix.fake.calls().is_empty(), "{:?}", fix.fake.calls());
    assert!(fix.docker.calls().is_empty(), "{:?}", fix.docker.calls());
    assert!(fix.seen().is_empty());
}

/// The production parts of this fixture's box: the fake ssh, the fixture's helper and tool host,
/// the run directories under `<scratch>/sessions`.
fn production_parts(fix: &Fixture, ssh: SshProgram) -> SshProductionTargets {
    SshProductionTargets {
        box_id: fix.orch.box_id(),
        server_id: fix.orch.store.server_id().to_owned(),
        driver: DRIVER.to_owned(),
        scratch: fix.scratch.clone(),
        tools: Some(Arc::clone(&fix.tools) as Arc<dyn ToolHost>),
        ssh,
        helper: Some(fix.helper.clone()),
    }
}

/// Plan P44: on a box with no `ssh` on its `PATH` the production ssh_docker targets are
/// [`UnreachableTargets`] with [`no_ssh_cli`], the ssh side's own sentence: a run on an
/// ssh_docker target fails at prepare with it, and no helper is read.
#[tokio::test]
async fn target_ssh_docker_a_box_without_ssh_refuses_with_no_ssh_cli() {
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
    let production =
        SshProductionHost::on_this_box(production_parts(&fix, SshProgram::OnPath(env))).await;
    let why = no_ssh_cli("no `ssh` on PATH");
    let checkouts = BTreeMap::from([(fix.core, fix.path.clone())]);
    assert_eq!(
        format!("{:?}", production.docker_targets(checkouts.clone())),
        format!("{:?}", UnreachableTargets { why: why.clone() })
    );
    fix.targets = production.docker_targets(checkouts);

    let (_, failure) = fix.fail().await;
    assert_eq!(failure, prepare_refused(TARGET_NAME, &why));
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
    assert!(fix.fake.calls().is_empty(), "{:?}", fix.fake.calls());
    assert_eq!(production.helper_hashes(), 0);
}

/// Plan P44: a worker's targets with the production ssh_docker side (a [`KindTargets`] whose
/// docker and ssh sides cannot run): the side carries sessions (the relay over the tool host, the
/// helper given, the run directories under `<scratch>/sessions`), and reads its helper only at
/// the first open of an ssh_docker run, once, whichever side asks.
#[tokio::test]
async fn target_ssh_docker_production_targets_carry_sessions_and_read_the_helper_once() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let mut fix = Fixture::new(&git).await;
    let production = SshProductionHost::on_this_box(production_parts(
        &fix,
        SshProgram::At(SshCli::at(fix.fake.program()).with_control_dir(fix.root.join("c2"))),
    ))
    .await;
    let checkouts = BTreeMap::from([(fix.core, fix.path.clone())]);
    let none = |why: &str| {
        Arc::new(UnreachableTargets {
            why: why.to_owned(),
        }) as Arc<dyn TargetOps>
    };
    fix.targets = Arc::new(
        KindTargets::new(
            none("no docker here"),
            production.targets(checkouts.clone()),
        )
        .with_ssh_docker(production.docker_targets(checkouts)),
    );
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
    assert_eq!(production.helper_hashes(), 0, "nothing opened yet");

    let run = fix.start().await;
    assert_eq!(production.helper_hashes(), 1, "read at the first open");
    let seen = fix.seen();
    assert!(seen.len() >= 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|session| session.place.as_deref() == Some(place_of(run).as_str())),
        "{seen:?}"
    );
    let local = fix.scratch.join("sessions").join(format!("ssh-{run}"));
    assert!(local.is_dir(), "{}", local.display());
    assert_eq!(fix.targets.held().await, Ok(vec![run]));

    fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.docker.status(&run_name(run)), None);
    assert!(!fix.run_dir(run).exists());
    assert!(!local.exists());
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
    assert_eq!(production.helper_hashes(), 1, "read once");
}
