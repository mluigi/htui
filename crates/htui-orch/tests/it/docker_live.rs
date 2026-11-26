//! MOD-44 M1 T8: a docker target end to end against **real** docker and real `git`, the twin of
//! `target_docker`, which runs the same engine over the fake docker CLI.
//!
//! `#[ignore]` by default: every case needs a docker daemon this box can drive, and pulls its
//! image when it is absent. A box where `docker version` fails **skips** each case with the reason
//! printed, as one without `git` does ([`skip_without_git`]). Run them on a host with docker:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'
//! ```
//!
//! Under nextest they share the single-thread `live-docker-ssh` group (`.config/nextest.toml`);
//! under `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE` (a glibc image with `git`, by default
//! [`DEFAULT_IMAGE`]), read and never set. The target's probe is recorded with the image's real
//! ID through `record_target_probe`, as `target_docker` records the fake's; the helper the run
//! container binds is a stand-in that is never run. The graph's steps commit nothing (decision B),
//! so a case commits in the clone itself, through the run's channel into the container. A guard
//! removes every container and volume labelled with the case's target, even when the case fails.
//!
//! MOD-44 M2 T11: [`Fixture::with_sessions`] gives the host [`SessionMounts`] (a relay socket of
//! this box, bound by a listener the fixture holds, through a [`FakeToolHost`]) and the engine a
//! [`Live`] agent. A placed session's launch is wrapped by its place's decorator and the docker
//! client this box would spawn is run for real, as an adapter would: [`Agent::Commit`] writes
//! and commits one file in each repository under the session's directory in the container,
//! [`Agent::Hang`] runs a `sleep` there until the walk is cancelled. The cases run a whole run
//! with a `worktree` and a `local` phase, check who owns the run volume's files, cancel a run
//! mid-session, and make a run's container again under a changed relay.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser, RELAY_SOCKET, SessionMounts};
use htui_agent::docker::{
    HELPER_PATH, LABEL_RELAY, LABEL_RUN, LABEL_TARGET, RUN_ROOT, home_volume, run_name,
};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, McpServerSpec,
    PermissionAnswer, PermissionRequestId, SessionSpec,
};
use htui_agent::error::DriverError;
use htui_agent::event::DriverEnvelope;
use htui_agent::launch::{ResolvedLaunch, Spawned, StopSignal};
use htui_agent::record::{Control, Signal, control_channel};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxProbe, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode, Isolation, ItemId,
    ItemPatch, NewRepo, NewStepGraph, OsFamily, PREPARE_KEY, PREPARE_POSITION, PhaseId,
    RepoBoxPath, RepoId, RunCollect, RunId, RunStatus, SnapshotCandidate, Split, StepGraphId,
    StepGraphPhase, StepId, StepRole, StepStatus, TargetEdit, TargetId, TargetProbe,
    TargetProbeOutcome,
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
use htui_orch::target::docker::{docker_targets, relay_source};
use htui_orch::target::ops::{ChannelTargets, run_branch, target_dir};
use htui_orch::target::snapshot::snapshots_dir;
use htui_orch::tools::{ToolHost, ToolHostError, ToolLease, ToolScope};
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

use crate::write_executable::write_executable;

/// One case at a time under `cargo test`: the cases share the daemon and this box's id.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The variable naming the glibc image with `git` the cases run in.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: Ubuntu 26.04 with `git` (resolute, as `htui`'s live probe
/// needs for a helper built on Ubuntu 26.04's glibc 2.43).
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3`.
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The deadline of the case's own execs in the container.
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

fn image() -> String {
    std::env::var(IMAGE_VAR)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_IMAGE.to_owned())
}

/// `docker` on `PATH` when `docker version` answers; `None`, with the reason printed, otherwise.
fn docker_or_skip(case: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = std::env::split_paths(&path)
        .map(|dir| dir.join("docker"))
        .find(|candidate| candidate.is_file())
    else {
        eprintln!("{case}: skipped: no `docker` on PATH");
        return None;
    };
    match Process::new(&program)
        .arg("version")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(program),
        Ok(out) => {
            eprintln!(
                "{case}: skipped: `docker version` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(err) => {
            eprintln!("{case}: skipped: `docker version` did not run: {err}");
            None
        }
    }
}

/// `docker <args>` on this box, its output whatever it is.
fn docker(program: &Path, args: &[&str]) -> Output {
    Process::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("docker {args:?} did not run: {err}"))
}

/// `docker <args>`, which must succeed: its stdout, trimmed.
fn docker_ok(program: &Path, args: &[&str]) -> String {
    let out = docker(program, args);
    assert!(
        out.status.success(),
        "docker {args:?} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `image`'s ID, pulled first when it is absent from this box.
fn image_id(program: &Path, image: &str) -> String {
    let inspect = ["image", "inspect", "--format", "{{.Id}}", image];
    let out = docker(program, &inspect);
    if out.status.success() {
        return String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    docker_ok(program, &["pull", "--quiet", image]);
    docker_ok(program, &inspect)
}

/// An `Engine` over `$fix`'s store, graphs and the [`Live`] agent, the production isolator and
/// verifier, its tool host and its control, and the docker [`ChannelTargets`], bound to
/// `$engine` while `$body` is evaluated (`target_docker`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
            Box::new(Live {
                inner: fix.orch.driver_for_key(key),
                // A part's phase reads `<node>/<part>`: the label names a file.
                label: (key.fanout_index >= 0).then(|| {
                    format!("{}-{}-{}", key.phase, key.attempt, key.fanout_index)
                        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
                }),
                agent: fix.agent,
                program: fix.program.clone(),
                sessions: Arc::clone(&fix.sessions),
                hung: Arc::clone(&fix.hung),
            }) as Box<dyn AgentDriver>
        };
        let control = |_run: RunId| fix.control.clone();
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
            control: &control,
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
            targets: Some(&fix.targets),
            components: None,
        });
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and the driven docker target over real docker,
/// probed into the live image.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The driven docker target.
    target: TargetId,
    program: PathBuf,
    host: Arc<DockerHost>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: ChannelTargets,
    git: Cli,
    /// The temporary directory, canonical.
    root: PathBuf,
    /// The targets' scratch directory on this box: the snapshots are under it.
    scratch: PathBuf,
    /// The engine's tool host with [`SessionMounts`] (MOD-44 M2); `None` is M1's fixture.
    tools: Option<Arc<Tools>>,
    /// The relay sockets the tool host answers, bound so docker can mount them.
    _relays: Vec<UnixListener>,
    /// What a placed session does.
    agent: Agent,
    /// The sessions the [`Live`] agent started, in order.
    sessions: Arc<Mutex<Vec<Session>>>,
    /// What the [`Agent::Hang`] session saw of its cancel.
    hung: Arc<Mutex<Hung>>,
    /// The walks' signal: [`Signal::Cancel`] stops them.
    signal: tokio::sync::watch::Sender<Signal>,
    control: Control,
}

/// The relay socket the fixture's tool host answers first: `<tmp>/mcp/s`.
const RELAY_ONE: &str = "mcp/s";

/// The relay socket [`Fixture::set_relay`] moves it to: `<tmp>/mcp2/s`.
const RELAY_TWO: &str = "mcp2/s";

/// Every phase in `worktree` isolation.
fn all_worktree(phase: &mut StepGraphPhase) {
    phase.isolation = Some(Isolation::Worktree);
}

/// The phases at an odd position in `local` isolation, the others in `worktree`.
fn worktree_and_local(phase: &mut StepGraphPhase) {
    phase.isolation = Some(if phase.position % 2 == 1 {
        Isolation::Local
    } else {
        Isolation::Worktree
    });
}

impl Fixture {
    /// M1's fixture: no [`SessionMounts`], so the run's sessions run on this box.
    async fn new(git: &Cli, program: PathBuf) -> Self {
        Self::build(git, program, None, all_worktree).await
    }

    /// The fixture whose host has [`SessionMounts`] (MOD-44 M2): the relay over a
    /// [`FakeToolHost`] answering `<tmp>/`[`RELAY_ONE`], a socket the fixture binds, and the run
    /// directories under `<tmp>/sessions`. A placed session is `agent`'s; `phases` edits each
    /// phase of `FEAT-3`'s graph.
    async fn with_sessions(
        git: &Cli,
        program: PathBuf,
        agent: Agent,
        phases: fn(&mut StepGraphPhase),
    ) -> Self {
        Self::build(git, program, Some(agent), phases).await
    }

    async fn build(
        git: &Cli,
        program: PathBuf,
        sessions: Option<Agent>,
        phases: fn(&mut StepGraphPhase),
    ) -> Self {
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
        let remote = root.join("core.git");
        git_out(
            git,
            &root,
            &["init", "--quiet", "--bare", &remote.to_string_lossy()],
        )
        .await;
        git_out(
            git,
            &path,
            &[
                "push",
                "--quiet",
                "--",
                &remote.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
        )
        .await;
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).expect("a directory");
        // The run container binds a helper at `/opt/htui/bin/htui`; these cases never run it.
        let helper = root.join("bin").join("htui");
        write_executable(&helper, "#!/bin/sh\necho 'htui stand-in'\n");

        let core = RepoId::new();
        orch.store
            .create_repo(NewRepo {
                id: core,
                project_id: ids::PROJECT_HTUI,
                name: REPO_NAME.to_owned(),
                remote_url: Some(remote.to_string_lossy().into_owned()),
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
            phases(phase);
            phase.gate = Gate::Never;
        })
        .await;

        let image = image();
        let digest = image_id(&program, &image);
        let (child, target) = orch.driven().await;
        let row = orch
            .store
            .target(target)
            .await
            .expect("MemStore never fails a read");
        let edited = orch
            .store
            .edit_target(
                target,
                row.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(serde_json::json!({ "image": image })),
                },
            )
            .await
            .expect("the target takes an image");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
        let at = orch.clock.now();
        orch.store
            .record_target_probe(&TargetProbe {
                target,
                at,
                by: ids::BOX,
                outcome: TargetProbeOutcome::Probed {
                    child: BoxProbe {
                        box_id: child,
                        os_version: "live linux".to_owned(),
                        cpu: "live cpu".to_owned(),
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
                    arch: std::env::consts::ARCH.to_owned(),
                    image_digest: Some(digest),
                },
            })
            .await
            .expect("the bound child takes the probe");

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
        let mut host = DockerHost::new(
            DockerCli::at(&program),
            orch.box_id(),
            orch.store.server_id(),
            HostUser::current().expect("linux"),
            helper,
        );
        let mut relays = Vec::new();
        let tools = sessions.map(|_| {
            for socket in [RELAY_ONE, RELAY_TWO] {
                let socket = root.join(socket);
                std::fs::create_dir_all(socket.parent().expect("a parent")).expect("a directory");
                relays.push(UnixListener::bind(&socket).expect("the relay socket binds"));
            }
            Arc::new(Tools::new(&root.join(RELAY_ONE).to_string_lossy()))
        });
        if let Some(tools) = &tools {
            host = host.with_sessions(SessionMounts {
                relay: Some(relay_source(Arc::clone(tools) as Arc<dyn ToolHost>)),
                run_dirs: root.join("sessions"),
            });
        }
        let host = Arc::new(host);
        let targets = docker_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch.clone(),
        );
        let (signal, control) = control_channel();
        Self {
            orch,
            _dir: dir,
            core,
            path,
            head,
            target,
            program,
            host,
            isolator,
            verifier,
            targets,
            git: git.clone(),
            root,
            scratch,
            tools,
            _relays: relays,
            agent: sessions.unwrap_or(Agent::Commit),
            sessions: Arc::new(Mutex::new(Vec::new())),
            hung: Arc::new(Mutex::new(Hung::default())),
            signal,
            control,
        }
    }

    /// The tool host's relay address from now on: `<tmp>/`[`RELAY_TWO`].
    fn set_relay(&self) -> String {
        let tools = self.tools.as_ref().expect("a fixture with sessions");
        let address = self.root.join(RELAY_TWO).to_string_lossy().into_owned();
        *tools.current.lock().unwrap_or_else(PoisonError::into_inner) =
            Arc::new(FakeToolHost::default().with_relay_address(&address));
        address
    }

    /// The sessions the agent started, in order.
    fn sessions(&self) -> Vec<Session> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `run`'s directory on this box, which its container mounts at `RUN_DIR`.
    fn run_dir(&self, run: RunId) -> PathBuf {
        self.root.join("sessions").join(run_name(run))
    }

    /// The clone of `core` in the run's container, absolute.
    fn clone_there(&self, run: RunId) -> PathBuf {
        Path::new(RUN_ROOT).join(target_dir(run, self.core))
    }

    /// `docker container inspect -f <format>` of the run's container, which must exist.
    fn inspect(&self, run: RunId, format: &str) -> String {
        docker_ok(
            &self.program,
            &["container", "inspect", "-f", format, &run_name(run)],
        )
    }

    /// Every `run_step_tree` path of the run's agent steps.
    async fn tree_paths(&self, run: RunId) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in self.orch.steps(run).await {
            if step.role == StepRole::Stage {
                continue;
            }
            for tree in self
                .orch
                .store
                .step_trees(step.id)
                .await
                .expect("MemStore never fails a read")
            {
                paths.push(PathBuf::from(tree.path));
            }
        }
        paths
    }

    /// The `(repo, source)` of every excerpt root the run's prompts recorded.
    async fn excerpt_roots(&self, run: RunId) -> Vec<(String, String)> {
        let mut roots = Vec::new();
        for step in self.orch.steps(run).await {
            let Some(record) = step.trim_record else {
                continue;
            };
            let Some(listed) = record["excerpts"]["roots"].as_array() else {
                continue;
            };
            roots.extend(listed.iter().map(|root| {
                (
                    root["repo"].as_str().unwrap_or_default().to_owned(),
                    root["source"].as_str().unwrap_or_default().to_owned(),
                )
            }));
        }
        roots
    }

    /// Waits until the [`Agent::Hang`] session's `sleep` runs in `run`'s container, then cancels
    /// every walk; whether it was seen running. The cancel is sent even when it was not, so the
    /// walk never hangs the case.
    async fn cancel_once_running(&self, run: RunId) -> bool {
        let needle = lock(&self.hung).needle.clone();
        let deadline = tokio::time::Instant::now() + HANG_LIMIT;
        let mut seen = false;
        while tokio::time::Instant::now() < deadline {
            if processes_inside(&self.program, &run_name(run), &needle)
                .await
                .is_ok_and(|found| !found.is_empty())
            {
                seen = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        self.signal.send_replace(Signal::Cancel { grace: GRACE });
        seen
    }

    /// `FEAT-3` enqueued on the driven target and claimed, parked at collect: prepare made the
    /// container and seeded the clone.
    async fn start(&self) -> RunId {
        let run = self
            .orch
            .enqueue_driven(ids::HTUI_FEAT_3)
            .await
            .expect("the driven target is runnable in tests");
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(
            rest.run,
            RunStatus::AwaitingApproval,
            "parked at collect: {:?}",
            self.orch.run(run).await
        );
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
        with_engine!(self, |engine| Box::pin(engine.collect_run(run)).await)
            .expect("the driving box collects")
    }

    /// `sh -c <script> sh <args…>` in the run's container, at `/htui`, which must exit 0:
    /// its stdout, trimmed.
    async fn sh_in(&self, run: RunId, script: &str, args: &[&str]) -> String {
        let mut argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
        ];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        let spec = ExecSpec {
            verb: "live",
            argv,
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: EXEC_TIMEOUT,
        };
        let out = self
            .host
            .channel(run)
            .exec(&spec)
            .await
            .expect("the exec runs");
        assert!(out.ok(), "{script}: {out:?}");
        out.stdout.trim().to_owned()
    }

    /// Commits `feature.txt` on the clone's run branch inside the container, where a
    /// transport's step would (decision B), and returns the new tip.
    async fn commit_in_clone(&self, run: RunId) -> String {
        self.sh_in(
            run,
            "cd \"$1\" && echo 'the work' > feature.txt && git add -- feature.txt && \
             git -c user.name=Agent -c user.email=agent@localhost commit --quiet -m 'the work' && \
             git rev-parse HEAD",
            &[&target_dir(run, self.core)],
        )
        .await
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

    /// This box's checkout as "nothing changed here" compares it: every ref but the walk's own
    /// step branches (`htui/<step>`, the isolator's, decision B), and its status with ignored
    /// files.
    async fn checkout_state(&self) -> (Vec<String>, String) {
        let refs = git_out(
            &self.git,
            &self.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
        .await;
        let refs = refs
            .lines()
            .filter(|line| {
                line.strip_prefix("refs/heads/htui/")
                    .and_then(|rest| rest.split_once(' '))
                    .is_none_or(|(name, _)| name.parse::<StepId>().is_err())
            })
            .map(str::to_owned)
            .collect();
        let status = git_out(
            &self.git,
            &self.path,
            &["status", "--porcelain", "--ignored"],
        )
        .await;
        (refs, status)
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

    /// The run container's state, or `None` when docker has no such container.
    fn status(&self, run: RunId) -> Option<String> {
        let out = docker(
            &self.program,
            &[
                "container",
                "inspect",
                "--format",
                "{{.State.Status}}",
                &run_name(run),
            ],
        );
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Whether docker has the volume `name`.
    fn has_volume(&self, name: &str) -> bool {
        docker(&self.program, &["volume", "inspect", name])
            .status
            .success()
    }
}

impl Drop for Fixture {
    /// Removes every container, then every volume, labelled with the case's target.
    fn drop(&mut self) {
        let filter = format!("label={LABEL_TARGET}={}", self.target);
        for (list, remove) in [
            (&["ps", "-aq", "--filter"][..], &["rm", "-f"][..]),
            (&["volume", "ls", "-q", "--filter"], &["volume", "rm", "-f"]),
        ] {
            let mut args: Vec<&str> = list.to_vec();
            args.push(&filter);
            let Ok(out) = Process::new(&self.program)
                .args(&args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            else {
                continue;
            };
            let listed = String::from_utf8_lossy(&out.stdout).into_owned();
            for name in listed.split_whitespace() {
                let _ = Process::new(&self.program)
                    .args(remove)
                    .arg(name)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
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

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`target_docker`'s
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
            name: format!("{}-docker-live-{id}", row.key),
            description: "a docker_live case's edit of the live graph".to_owned(),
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
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a docker_live case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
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

/// The whole run in a real container: prepare makes `htui-run-<run>` and seeds the clone in its
/// run volume on the run branch at this box's `main`; this box's checkout is unchanged before
/// collect; a commit made through the channel comes home with collect; the run is `done`; and
/// its end removes the container and its volume, keeping the target's home volume.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_run_is_prepared_in_its_container_collected_and_removed() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("a_run_is_prepared_in_its_container_collected_and_removed")
    else {
        return;
    };
    let fix = Fixture::new(&git, program).await;
    let before = fix.checkout_state().await;

    let run = fix.start().await;
    let name = run_name(run);
    assert_eq!(fix.status(run).as_deref(), Some("running"));
    assert!(fix.has_volume(&name));
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    let dir = target_dir(run, fix.core);
    assert_eq!(
        fix.sh_in(run, "git -C \"$1\" symbolic-ref HEAD", &[&dir])
            .await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        fix.sh_in(run, "git -C \"$1\" rev-parse HEAD", &[&dir])
            .await,
        fix.head
    );
    let row = fix.collect_row(run).await;
    assert_eq!(
        (row.state, row.target_dir.as_str()),
        (CollectState::Waiting, dir.as_str())
    );

    // Nothing in this box's checkout changed before collect.
    assert_eq!(fix.checkout_state().await, before);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    let tip = fix.commit_in_clone(run).await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));

    // The run's end: no container, no run volume; the home volume stays for logins.
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert!(fix.has_volume(&home_volume(fix.target)));
    assert_eq!(fix.host.held_runs().await.expect("held"), Vec::new());
}

/// Cancelling a run parked at collect removes its real container and its volume.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn cancelling_a_parked_run_leaves_no_container() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("cancelling_a_parked_run_leaves_no_container") else {
        return;
    };
    let fix = Fixture::new(&git, program).await;
    let before = fix.checkout_state().await;
    let run = fix.start().await;
    let name = run_name(run);
    assert_eq!(fix.status(run).as_deref(), Some("running"));

    let outcome = with_engine!(&fix, |engine| engine
        .dispatch(Command::CancelRun { run })
        .await)
    .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert_eq!(fix.checkout_state().await, before);
    // The guard's listing is the oracle too: nothing of the run is labelled any more.
    let left = docker_ok(
        &fix.program,
        &["ps", "-aq", "--filter", &format!("label={LABEL_RUN}={run}")],
    );
    assert_eq!(left, "", "no container of the run is left");
}

// -- MOD-44 M2 T11: agents in the container ------------------------------------------------------

/// How long a case waits for the hanging session's `sleep` to show in the container: prepare
/// makes the container and seeds the clone first.
const HANG_LIMIT: Duration = Duration::from_secs(180);

/// The grace a cancel gives the hanging session before its tree is killed.
const GRACE: Duration = Duration::from_secs(10);

/// How long the processes of a killed group may take to leave `/proc`.
const SETTLE: Duration = Duration::from_secs(10);

/// What [`Agent::Commit`] runs in a session's directory in the container: `$1` the label, one
/// file `<label>.txt` written and committed in the directory when it is a repository, else in
/// each repository directly under it; each one's directory printed.
const COMMIT_SCRIPT: &str = r#"l=$1
if [ -e .git ]; then set -- .; else set -- *; fi
for d in "$@"; do
  [ -e "$d/.git" ] || continue
  printf '%s\n' "$l" >"$d/$l.txt" || exit 1
  git -C "$d" add -- . || exit 1
  git -C "$d" -c user.name=Agent -c user.email=agent@localhost -c commit.gpgsign=false commit --quiet -m "$l" || exit 1
  echo "$d"
done"#;

/// Every process's command line in a container, one per line, its arguments joined by spaces.
const LIST_SCRIPT: &str =
    r#"for f in /proc/[0-9]*/cmdline; do tr '\000' ' ' <"$f" 2>/dev/null; echo; done"#;

/// What a placed session's agent does in the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Agent {
    /// [`COMMIT_SCRIPT`] with the session's label (a judge call, with none, runs `true`), then
    /// the scripted session plays.
    Commit,
    /// `sleep` until the walk is cancelled: a session that never ends on its own.
    Hang,
}

/// The engine's tool host, a [`FakeToolHost`] that [`Fixture::set_relay`] swaps for one with
/// another relay address (`target_docker`'s).
#[derive(Debug)]
struct Tools {
    current: Mutex<Arc<FakeToolHost>>,
}

impl Tools {
    fn new(address: &str) -> Self {
        Self {
            current: Mutex::new(Arc::new(
                FakeToolHost::default().with_relay_address(address),
            )),
        }
    }

    /// The host serving now.
    fn host(&self) -> Arc<FakeToolHost> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ToolHost for Tools {
    fn open(&self, scope: ToolScope) -> Result<ToolLease, ToolHostError> {
        self.host().open(scope)
    }

    fn open_placed(
        &self,
        scope: ToolScope,
        shell: Option<Arc<dyn htui_orch::verify::CommandShell>>,
    ) -> Result<ToolLease, ToolHostError> {
        self.host().open_placed(scope, shell)
    }

    fn close(&self) {
        self.host().close();
    }

    fn relay_address(&self) -> Result<Option<String>, ToolHostError> {
        self.host().relay_address()
    }

    fn relayed(&self, spec: &McpServerSpec, binary: &str, address: &str) -> McpServerSpec {
        self.host().relayed(spec, binary, address)
    }
}

/// What the [`Live`] agent saw of one session.
#[derive(Debug, Clone)]
struct Session {
    /// The session's label; `None` for a judge call.
    label: Option<String>,
    /// The place's decorator, described; `None` for a session on this box.
    place: Option<String>,
    /// The session's working directory, as the agent sees it.
    cwd: PathBuf,
    /// htui's own server, as the spec carries it.
    own: Option<McpServerSpec>,
    /// The repositories [`COMMIT_SCRIPT`] committed in, relative to `cwd`.
    committed: Vec<String>,
}

/// What the [`Agent::Hang`] session saw of its cancel.
#[derive(Debug, Default)]
struct Hung {
    /// How long its `sleep` asks for: unique to the case, so its command line is too.
    secs: u64,
    /// `sleep <secs>`: in the wrapper's, the `sleep`'s and the client's command lines.
    needle: String,
    /// The docker client's pid on this box.
    client: Option<u32>,
    /// Whether the client exited within the grace, after the interrupt alone.
    interrupted: Option<bool>,
    /// The container's processes still holding [`Self::needle`] after the kill; `Err` when they
    /// could not be listed.
    left_inside: Option<Result<Vec<String>, String>>,
}

/// `lock`'s guard, a poisoned lock read through.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The agent as an adapter carries it: a placed session's launch is wrapped by its place's
/// decorator and the docker client this box would spawn runs for real (see [`Agent`]). A session
/// on this box is the scripted one alone.
#[derive(Debug)]
struct Live {
    inner: Box<dyn AgentDriver>,
    label: Option<String>,
    agent: Agent,
    /// The docker CLI, for the hanging session's own look into the container.
    program: PathBuf,
    sessions: Arc<Mutex<Vec<Session>>>,
    hung: Arc<Mutex<Hung>>,
}

impl AgentDriver for Live {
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
            let mut seen = Session {
                label: self.label.clone(),
                place: None,
                cwd: spec.cwd.clone(),
                own: spec.mcp.first().cloned(),
                committed: Vec::new(),
            };
            let Some(place) = &spec.place else {
                lock(&self.sessions).push(seen);
                return self.inner.start(spec, prompt).await;
            };
            let described = place.decorator.describe();
            let container = described
                .strip_prefix("container ")
                .expect("a docker place describes its container")
                .to_owned();
            seen.place = Some(described);
            match self.agent {
                Agent::Commit => {
                    let launch = match &self.label {
                        Some(label) => launch(
                            "sh",
                            &["-c", COMMIT_SCRIPT, "htui-live-agent", label.as_str()],
                        ),
                        None => launch("true", &[]),
                    };
                    let wrapped = place
                        .decorator
                        .wrap(&launch, &spec.cwd, true)
                        .expect("the launch is carried into the container");
                    let out = tokio::process::Command::new(&wrapped.local.command)
                        .args(&wrapped.local.args)
                        .envs(&wrapped.local.env)
                        .current_dir(&wrapped.local_cwd)
                        .stdin(Stdio::null())
                        .output()
                        .await
                        .expect("the docker client runs");
                    assert!(
                        out.status.success(),
                        "the session's exec in {}: {}: {}",
                        spec.cwd.display(),
                        out.status,
                        String::from_utf8_lossy(&out.stderr)
                    );
                    seen.committed = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .map(str::to_owned)
                        .collect();
                    lock(&self.sessions).push(seen);
                    self.inner.start(spec, prompt).await
                }
                Agent::Hang => {
                    let (secs, needle) = {
                        let hung = lock(&self.hung);
                        (hung.secs, hung.needle.clone())
                    };
                    let wrapped = place
                        .decorator
                        .wrap(&launch("sleep", &[&secs.to_string()]), &spec.cwd, true)
                        .expect("the launch is carried into the container");
                    let spawned = htui_agent::launch::spawn(&wrapped.local, &wrapped.local_cwd)
                        .await
                        .expect("the docker client spawns")
                        .with_remote(Arc::clone(&wrapped.remote));
                    lock(&self.hung).client = spawned.pid();
                    lock(&self.sessions).push(seen);
                    Ok(Box::new(Hanging {
                        spawned,
                        program: self.program.clone(),
                        container,
                        needle,
                        hung: Arc::clone(&self.hung),
                        ended: false,
                    }) as Box<dyn AgentSession>)
                }
            }
        })
    }
}

/// A launch of `command` with `args` and no environment of its own.
fn launch(command: &str, args: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: command.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

/// The [`Agent::Hang`] session: no event until it is cancelled. Its cancel is an adapter's:
/// the interrupt first, the tree killed after the grace; then it lists what is left of its
/// `sleep` in the container, before the run's end removes the container.
#[derive(Debug)]
struct Hanging {
    spawned: Spawned,
    program: PathBuf,
    container: String,
    needle: String,
    hung: Arc<Mutex<Hung>>,
    ended: bool,
}

impl AgentSession for Hanging {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        None
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if self.ended {
                return Ok(None);
            }
            std::future::pending().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, _text: String) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn answer_permission<'a>(
        &'a mut self,
        _request_id: PermissionRequestId,
        _answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.spawned.signal(StopSignal::Interrupt);
            let interrupted = matches!(
                tokio::time::timeout(grace, self.spawned.wait()).await,
                Ok(Ok(_))
            );
            let _ = self.spawned.kill_tree().await;
            let left = settled_inside(&self.program, &self.container, &self.needle).await;
            let mut hung = lock(&self.hung);
            hung.interrupted = Some(interrupted);
            hung.left_inside = Some(left);
            drop(hung);
            self.ended = true;
            Ok(())
        })
    }
}

/// The command lines in `container` that hold `needle`.
async fn processes_inside(
    program: &Path,
    container: &str,
    needle: &str,
) -> Result<Vec<String>, String> {
    let out = tokio::process::Command::new(program)
        .args(["exec", container, "sh", "-c", LIST_SCRIPT])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|err| format!("docker exec did not run: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "docker exec failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(needle))
        .map(str::to_owned)
        .collect())
}

/// [`processes_inside`], polled for [`SETTLE`] until none is left: a killed group leaves
/// `/proc` once its parent reaps it.
async fn settled_inside(
    program: &Path,
    container: &str,
    needle: &str,
) -> Result<Vec<String>, String> {
    let deadline = tokio::time::Instant::now() + SETTLE;
    loop {
        let left = processes_inside(program, container, needle).await;
        if left.as_ref().is_ok_and(Vec::is_empty) || tokio::time::Instant::now() >= deadline {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The command lines on this box that hold `needle`: the docker client's, and, under a docker
/// whose containers share this box's kernel, the container's processes as this box sees them.
fn processes_here(needle: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .map(|bytes| {
            let line: Vec<u8> = bytes
                .into_iter()
                .map(|b| if b == 0 { b' ' } else { b })
                .collect();
            String::from_utf8_lossy(&line).into_owned()
        })
        .filter(|line| line.contains(needle))
        .collect()
}

/// A `sleep` length no other process on this box asks for: a day and a few seconds more.
fn unique_secs() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::from(since.subsec_nanos()));
    86_400 + nanos % 100_000
}

/// MOD-44 M2: a whole run on a host with [`SessionMounts`], one phase in `worktree` and the next
/// in `local`. Every session runs in the container with htui's server relayed, and its agent
/// commits through the decorator: in a tree under the run's steps for a `worktree` phase, in the
/// clone itself for a `local` one. The prompts' excerpts are read from snapshots copied to this
/// box. Collect brings the work home, the run is `done`, and its end removes the container, the
/// volume, the run's directory and its snapshots.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_run_with_sessions_commits_through_the_decorator_and_comes_home() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) =
        docker_or_skip("a_run_with_sessions_commits_through_the_decorator_and_comes_home")
    else {
        return;
    };
    let fix = Fixture::with_sessions(&git, program, Agent::Commit, worktree_and_local).await;
    let before = fix.checkout_state().await;
    let run = fix.start().await;
    let name = run_name(run);

    // The container: the relay labelled with this box's socket.
    let socket = fix.root.join(RELAY_ONE).to_string_lossy().into_owned();
    assert_eq!(
        fix.inspect(
            run,
            &format!("{{{{index .Config.Labels \"{LABEL_RELAY}\"}}}}")
        ),
        socket
    );

    // Every session ran in the container with htui's server relayed.
    let sessions = fix.sessions();
    assert!(sessions.len() >= 2, "two sessions or more: {sessions:?}");
    for session in &sessions {
        assert_eq!(
            session.place.as_deref(),
            Some(format!("container {name}").as_str()),
            "{session:?}"
        );
        assert!(session.cwd.starts_with(RUN_ROOT), "{session:?}");
        let own = session.own.as_ref().expect("htui's own server");
        assert_eq!(
            (
                own.command.as_str(),
                own.env.get(FAKE_ADDR_ENV).map(String::as_str)
            ),
            (HELPER_PATH, Some(RELAY_SOCKET)),
            "{session:?}"
        );
    }

    // A `worktree` phase worked in a tree under the run's steps, a `local` one in the clone.
    let clone = fix.clone_there(run);
    let steps = Path::new(RUN_ROOT).join(format!("htui-runs/{run}/steps"));
    let trees = fix.tree_paths(run).await;
    assert!(
        trees.iter().any(|tree| tree.starts_with(&steps)),
        "a worktree phase's tree: {trees:?}"
    );
    assert!(
        trees.contains(&clone),
        "a local phase's tree is the clone: {trees:?}"
    );
    let labels: Vec<String> = sessions
        .iter()
        .filter(|session| !session.committed.is_empty())
        .filter_map(|session| session.label.clone())
        .collect();
    assert!(
        labels.len() >= 2,
        "two phases or more committed: {labels:?}"
    );
    let subjects = fix
        .sh_in(
            run,
            "git -C \"$1\" log --format=%s \"$2\"",
            &[&clone.to_string_lossy(), &run_branch(run)],
        )
        .await;
    for label in &labels {
        assert!(
            subjects.lines().any(|subject| subject == label),
            "{label} on the run branch: {subjects}"
        );
    }

    // The excerpts were read from snapshots of the trees, copied to this box.
    let roots = fix.excerpt_roots(run).await;
    let core: Vec<&(String, String)> = roots.iter().filter(|(repo, _)| repo == REPO_NAME).collect();
    assert!(
        !core.is_empty(),
        "the prompts recorded core's roots: {roots:?}"
    );
    assert!(
        core.iter().all(|(_, source)| source != "no_path"),
        "every root of core was copied: {roots:?}"
    );
    let snapshots = snapshots_dir(&fix.scratch, run);
    assert!(
        std::fs::read_dir(&snapshots).is_ok_and(|mut entries| entries.next().is_some()),
        "{} holds the snapshots",
        snapshots.display()
    );

    // Nothing in this box's checkout changed before collect.
    assert_eq!(fix.checkout_state().await, before);

    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    let files = git_out(
        &fix.git,
        &fix.path,
        &["ls-tree", "--name-only", LOCAL_BRANCH],
    )
    .await;
    for label in &labels {
        assert!(
            files.lines().any(|file| file == format!("{label}.txt")),
            "{label} came home: {files}"
        );
    }

    // The run's end: no container, no run volume, no run directory, no snapshots.
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert!(!fix.run_dir(run).exists(), "the run's directory is gone");
    assert!(!snapshots.exists(), "the run's snapshots are gone");
    assert!(fix.has_volume(&home_volume(fix.target)));
    assert_eq!(fix.host.held_runs().await.expect("held"), Vec::new());
}

/// MOD-44 P3, P8: every file of the run volume, the clone the seed made and the files and
/// commits the sessions made, is owned by this box's user and group.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn the_run_volumes_files_are_owned_by_this_boxs_user() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("the_run_volumes_files_are_owned_by_this_boxs_user") else {
        return;
    };
    let fix = Fixture::with_sessions(&git, program, Agent::Commit, all_worktree).await;
    let run = fix.start().await;
    let user = HostUser::current().expect("linux");
    let (uid, gid) = (user.uid.to_string(), user.gid.to_string());

    let others = fix
        .sh_in(
            run,
            "find \"$1\" -mindepth 1 \\( ! -uid \"$2\" -o ! -gid \"$3\" \\) -print",
            &[RUN_ROOT, &uid, &gid],
        )
        .await;
    assert_eq!(others, "", "files of another owner in the run volume");
    let mine = fix
        .sh_in(
            run,
            "find \"$1\" -mindepth 1 -uid \"$2\" -print | wc -l",
            &[RUN_ROOT, &uid],
        )
        .await;
    assert!(
        mine.parse::<u64>().is_ok_and(|count| count > 0),
        "the volume holds the clone: {mine}"
    );
    let clone = fix.clone_there(run);
    let owner = fix
        .sh_in(run, "stat -c '%u:%g' \"$1\"", &[&clone.to_string_lossy()])
        .await;
    assert_eq!(owner, format!("{uid}:{gid}"));

    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
}

/// MOD-44 P20: a run cancelled while its session's agent runs in the container. The session's
/// cancel interrupts the agent and kills its tree, inside the container through the remote
/// stop and here through the client; then nothing of the agent is left in the container or on
/// this box, and the run's cancel removes the container and its volume.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_cancel_mid_session_leaves_no_process_there_or_here() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("a_cancel_mid_session_leaves_no_process_there_or_here")
    else {
        return;
    };
    let fix = Fixture::with_sessions(&git, program, Agent::Hang, all_worktree).await;
    let secs = unique_secs();
    {
        let mut hung = lock(&fix.hung);
        hung.secs = secs;
        hung.needle = format!("sleep {secs}");
    }
    let needle = lock(&fix.hung).needle.clone();
    let run = fix
        .orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    let name = run_name(run);

    let (claimed, seen) = tokio::join!(
        async { with_engine!(&fix, |engine| engine.claim(run).await) },
        fix.cancel_once_running(run)
    );
    assert!(seen, "the agent ran in the container before the cancel");
    assert!(
        matches!(claimed, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {claimed:?}"
    );

    let (client, interrupted, left) = {
        let hung = lock(&fix.hung);
        (hung.client, hung.interrupted, hung.left_inside.clone())
    };
    eprintln!("the interrupt alone ended the client: {interrupted:?}");
    assert_eq!(
        left,
        Some(Ok(Vec::new())),
        "nothing of the agent is left in the container"
    );
    let client = client.expect("the client had a pid");
    assert!(
        !Path::new(&format!("/proc/{client}")).exists(),
        "the docker client is gone"
    );
    assert_eq!(processes_here(&needle), Vec::<String>::new());

    let outcome = with_engine!(&fix, |engine| engine
        .dispatch(Command::CancelRun { run })
        .await)
    .expect("the cancel takes the released lease");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert_eq!(processes_here(&needle), Vec::<String>::new());
}

/// MOD-44 P24: a relay that moved under a parked run makes its container again: a new
/// container, labelled with the new socket, whose run volume still holds the clone with the
/// work committed in it; collect brings that work home.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_recreated_container_keeps_the_clone() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("a_recreated_container_keeps_the_clone") else {
        return;
    };
    let fix = Fixture::with_sessions(&git, program, Agent::Commit, all_worktree).await;
    let run = fix.start().await;
    let name = run_name(run);
    let first = fix.inspect(run, "{{.Id}}");
    let tip = fix.commit_in_clone(run).await;

    let socket = fix.set_relay();
    let binding = htui_core::store::WorkerStore::target_binding(&fix.orch.store, fix.target)
        .await
        .expect("MemStore never fails a read")
        .expect("the target is there");
    fix.host
        .ensure_run(&binding, run)
        .await
        .expect("the container is made again");
    let second = fix.inspect(run, "{{.Id}}");
    assert_ne!(first, second, "a new container");
    assert_eq!(
        fix.inspect(
            run,
            &format!("{{{{index .Config.Labels \"{LABEL_RELAY}\"}}}}")
        ),
        socket
    );
    assert_eq!(fix.status(run).as_deref(), Some("running"));
    assert_eq!(
        fix.sh_in(
            run,
            "git -C \"$1\" rev-parse HEAD",
            &[&target_dir(run, fix.core)]
        )
        .await,
        tip,
        "the clone survived in the volume"
    );

    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
}
