//! MOD-131 M3 T11: an `ssh_docker` target end to end against a **real** `sshd`, a **real** docker
//! daemon and real `git`, the twin of `target_ssh_docker`, which runs the same engine over the
//! fake ssh CLI with the fake docker CLI on the fake remote's `PATH`.
//!
//! `#[ignore]` by default: the case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and reaches it as
//! `localhost`, whose login drives this box's docker daemon through the `docker` CLI on its
//! `PATH`. A box without `sshd`, `ssh` or `ssh-keygen`, where `docker version` fails, or without
//! a usable `git` ([`skip_without_git`]) **skips** it with the reason printed. Run it where they
//! are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_docker_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest it shares the
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises it.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE` (a glibc image with `git`, by default
//! [`DEFAULT_IMAGE`], as `docker_live`'s), pulled when absent. The remote is this box and this
//! user: prepare opens `~/htui-runs/<run>` and the run's container on the daemon, and seeds the
//! clone in the container's run volume; each agent session runs in the container under the fake
//! helper (uploaded to `~/.cache/htui/helper`, bound at `HELPER_PATH`); collect brings the run
//! branch home; the run's end removes the container, its volume and the run's directories. The
//! fixture removes what is left even when the case fails.
#![cfg(target_os = "linux")]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use htui_agent::docker::{HELPER_PATH, RUN_ROOT, home_volume, run_name};
use htui_agent::driver::{
    AgentDriver, AgentSession, DriverCaps, DriverFuture, McpServerSpec, SessionSpec,
};
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::spawn_wrapped;
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::docker::SshDockerHost;
use htui_agent::ssh::host::{HELPER_DIR, HelperBinary, RUN_MARKER, RUNS_DIR, SshHost, SshSessions};
use htui_agent::ssh::testkit::{Sshd, write_fake_helper};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, BoxProbe, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode,
    Isolation, ItemId, NewRemoteContainer, NewRepo, NewStepGraph, NewTarget, OsFamily, PREPARE_KEY,
    PREPARE_POSITION, PhaseId, RepoBoxPath, RepoId, RunCollect, RunId, RunMode, RunStatus,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus, TargetId,
    TargetKind, TargetProbe, TargetProbeOutcome,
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
use htui_orch::target::ssh_docker::ssh_docker_targets;
use htui_orch::tools::ToolHost;
use htui_orch::verify::{CommandShell as _, PlacedShell, ShellVerifier, VERIFY_CLASS};

/// One case at a time under `cargo test`: each starts a daemon, makes containers on the docker
/// daemon, and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The variable naming the glibc image with `git` the run's container is made from.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: `docker_live`'s.
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3` (P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The ssh_docker target's name, as refusals show it.
const TARGET_NAME: &str = "live ssh docker";

/// The remote machine's host, as the locator names it: the daemon's clients send it to
/// `127.0.0.1`.
const HOST: &str = "localhost";

/// This box's hostname, as a host with sessions names it when a target cannot be reached.
const DRIVER: &str = "drv";

/// What the [`Placing`] driver writes as a session's CLI config, under the place's `mcp_dir`.
const CFG_TEXT: &str = "{\"mcpServers\":{}}";

/// The config's file name under `mcp_dir`.
const CFG_NAME: &str = "c.json";

/// How long the run's processes may take to disappear after its end.
const SETTLE: Duration = Duration::from_secs(15);

/// An `Engine` over `$fix`'s store, graphs and driver (behind [`Placing`]), the production
/// isolator and verifier, its tool host and its ssh_docker target operations, every kind
/// runnable, bound to `$engine` while `$body` is evaluated (`target_ssh_docker`'s).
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
            tools: Some(Arc::clone(&fix.tools) as Arc<dyn ToolHost>),
            targets: Some(fix.targets.as_ref()),
            components: None,
        })
        .with_runnable_kinds(TargetKind::ALL);
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and an `ssh_docker` target on [`HOST`] from the live
/// image over a real [`Sshd`], bound to a remote machine and its container, its probe recorded
/// with the image's ID, set at the project level. Dropping it removes, before the daemon stops,
/// what the case left on the docker daemon and in this user's home.
struct Fixture {
    host: Arc<SshDockerHost>,
    targets: Arc<dyn TargetOps>,
    orch: FakeOrchestrator,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The container box the target is bound to.
    container: BoxId,
    /// The ssh_docker target.
    target: TargetId,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    git: Cli,
    /// The engine's tool host, whose relay each session's forward reaches.
    tools: Arc<FakeToolHost>,
    /// The sessions the [`Placing`] driver started, in order.
    seen: Arc<Mutex<Vec<Seen>>>,
    /// This box's `docker`: the remote's daemon, since the remote is this box.
    docker: PathBuf,
    /// The remote's login directory, this user's home.
    home: PathBuf,
    /// Whether `htui-runs` was in the home before the case: if not, it goes after.
    had_runs_dir: bool,
    /// The directories the helper's upload may make in the home, innermost first.
    helper_dirs: Vec<PathBuf>,
    /// The runs the case started.
    runs: Mutex<Vec<RunId>>,
    /// The temporary directory, canonical.
    root: PathBuf,
    _sshd: Sshd,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let runs = self
            .runs
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for run in &runs {
            let name = run_name(*run);
            docker_quiet(&self.docker, &["rm", "-f", &name]);
            docker_quiet(&self.docker, &["volume", "rm", "-f", &name]);
            let _ = std::fs::remove_dir_all(self.run_dir(*run));
        }
        docker_quiet(
            &self.docker,
            &["volume", "rm", "-f", &home_volume(self.target)],
        );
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

impl Fixture {
    async fn new(git: &Cli, sshd: Sshd, docker: PathBuf) -> Self {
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
        let image = std::env::var(IMAGE_VAR)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE.to_owned());
        let digest = image_id(&docker, &image);
        let (container, target) = bind_ssh_docker_target(&orch, &image, &digest).await;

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
        let helper = write_fake_helper(&root.join("b"));
        let helper = HelperBinary::at(&helper).await.expect("the helper hashes");
        let home = remote_home(&sshd).await;
        let had_runs_dir = home.join(RUNS_DIR).exists();
        let helper_dirs = made_dirs(&home, &home.join(helper.remote_path()));
        let tools = Arc::new(
            FakeToolHost::default().with_relay_address(&root.join("r.sock").to_string_lossy()),
        );
        let ssh = SshHost::new(sshd.cli(), orch.box_id(), orch.store.server_id(), helper)
            .with_sessions(SshSessions {
                relay: Some(relay_source(Arc::clone(&tools) as Arc<dyn ToolHost>)),
                run_dirs: root.join("sessions"),
                driver: DRIVER.to_owned(),
            });
        let host = Arc::new(SshDockerHost::new(ssh));
        let targets = Arc::new(ssh_docker_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
        ));
        Self {
            host,
            targets,
            orch,
            core,
            path,
            head,
            container,
            target,
            isolator,
            verifier,
            git: git.clone(),
            tools,
            seen: Arc::default(),
            docker,
            home,
            had_runs_dir,
            helper_dirs,
            runs: Mutex::default(),
            root,
            _sshd: sshd,
            _dir: dir,
        }
    }

    /// The sessions the agent started, in order.
    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `FEAT-3` enqueued on the target and claimed; it parks at collect: prepare opened the
    /// run's place and container and seeded the clone, and the agent steps ran.
    async fn start(&self) -> RunId {
        let run = with_engine!(self, |engine| Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            None
        ))
        .await)
        .expect("the ssh_docker target is runnable in this engine");
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(run);
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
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

    /// The run's directory on the remote machine, on this box.
    fn run_dir(&self, run: RunId) -> PathBuf {
        self.home.join(RUNS_DIR).join(run.to_string())
    }

    /// `run`'s own directory on this box.
    fn local_dir(&self, run: RunId) -> PathBuf {
        self.root.join("sessions").join(format!("ssh-{run}"))
    }

    /// The clone's directory in the container's run volume, as the container names it.
    fn clone_in_container(&self, run: RunId) -> String {
        format!("{RUN_ROOT}/{}", target_dir(run, self.core))
    }

    /// `git <args>` in the clone, inside `run`'s container (as its user): stdout, trimmed.
    fn git_in_clone(&self, run: RunId, args: &[&str]) -> String {
        let clone = self.clone_in_container(run);
        let ctr = run_name(run);
        let mut argv = vec!["exec", "-w", clone.as_str(), ctr.as_str(), "git"];
        argv.extend_from_slice(args);
        docker_ok(&self.docker, &argv)
    }

    /// Commits `file` on the clone's run branch in the container, where a transport's step
    /// would (decision B), and returns the new tip.
    fn commit_in_clone(&self, run: RunId, file: &str) -> String {
        let clone = self.clone_in_container(run);
        let ctr = run_name(run);
        docker_ok(
            &self.docker,
            &[
                "exec",
                "-w",
                &clone,
                &ctr,
                "sh",
                "-c",
                "printf 'the work\\n' >\"$1\" && git add -- \"$1\" && git -c user.name=Agent \
                 -c user.email=agent@localhost commit --quiet -m 'the work'",
                "commit",
                file,
            ],
        );
        self.git_in_clone(run, &["rev-parse", "HEAD"])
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

/// An `ssh_docker` target on [`HOST`] from `image`, bound through `bind_remote_container` to a new
/// remote machine of this box's user and its container, its probe recorded with `digest`, set at
/// the demo project's level. The machine declares `docker` and the container every tag this box
/// has, so the target is ready and `FEAT-3` passes `R-ORCH-10` there.
async fn bind_ssh_docker_target(
    orch: &FakeOrchestrator,
    image: &str,
    digest: &str,
) -> (BoxId, TargetId) {
    let target = orch
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: TARGET_NAME.to_owned(),
            kind: TargetKind::SshDocker,
            locator: serde_json::json!({ "host": HOST, "image": image }),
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
                image_digest: Some(digest.to_owned()),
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
    (container, target.id)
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
            name: format!("{}-ssh-docker-live-{id}", row.key),
            description: "an ssh_docker_live case's edit of the live graph".to_owned(),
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
                reason: "an ssh_docker_live case's edit of the live graph".to_owned(),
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

/// `docker <args>` for a removal, its answer ignored.
fn docker_quiet(program: &Path, args: &[&str]) {
    let _ = Process::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// `image`'s ID, pulled first when it is absent.
fn image_id(program: &Path, image: &str) -> String {
    let inspect = ["image", "inspect", "--format", "{{.Id}}", image];
    let out = docker(program, &inspect);
    if out.status.success() {
        return String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    docker_ok(program, &["pull", "--quiet", image]);
    docker_ok(program, &inspect)
}

/// Whether docker has a container, or a volume, `name`.
fn has(program: &Path, what: &str, name: &str) -> bool {
    docker(program, &[what, "inspect", name]).status.success()
}

/// The daemon's login directory, as `printf %s "$HOME"` answers it over the real channel: the
/// read `SshHost::open` makes.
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

/// The processes of this box (the remote's and its containers' too: it is this box) whose
/// command line names `needle`, but this one.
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
    /// What the agent printed: `pwd -P` where it started in the container.
    agent: Option<String>,
    /// What `pwd -P` printed as a `command_run` through the place's decorator.
    command: Option<String>,
}

/// The agent as an adapter carries it (`target_ssh_docker`'s, over real ssh and docker): a
/// placed session's launch is wrapped by its place's decorator with stdin and spawned through
/// `placement::spawn_wrapped`, so its preamble crosses to the fake helper in the container (the
/// launch: `sh` printing where it started, with a CLI-style config argument under the place's
/// `mcp_dir`); then a `pwd -P` runs as a `command_run` through the same decorator
/// ([`PlacedShell`]); then the scripted session plays.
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
                    .expect("the launch is carried into the container");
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

/// Plan P42, P44 over a real sshd and docker daemon: prepare opens the run's place on the
/// remote machine and its container on the daemon there and seeds the clone in the container's
/// run volume; two agent steps or more run in the container under the fake helper (each in its
/// step's tree under `/htui/htui-runs/<run>/steps/`, htui's server relayed to `HELPER_PATH` and a
/// `.addr` of its own under `/opt/htui/.htui`, a `command_run` through the same decorator); the
/// run parks at collect, collects, and at its end no container, volume, `htui-runs/<run>`,
/// directory here, socket or process of the run is left.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn a_run_is_prepared_works_two_agent_steps_in_its_container_and_is_released() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let case = "a_run_is_prepared_works_two_agent_steps_in_its_container_and_is_released";
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(docker) = docker_or_skip(case) else {
        return;
    };
    let scratch = tempfile::tempdir().expect("scratch");
    let sshd = match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => sshd,
        Err(why) => {
            eprintln!("{case}: skipped: {why}");
            return;
        }
    };
    let fix = Fixture::new(&git, sshd, docker).await;
    let run = fix.start().await;
    let ctr = run_name(run);

    // Prepare: the run's place on the remote machine, its marker naming this box; its container
    // runs, and its run volume holds the clone at this box's `main` on the run branch.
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
    assert_eq!(
        docker_ok(
            &fix.docker,
            &[
                "container",
                "inspect",
                "--format",
                "{{.State.Status}}",
                &ctr
            ]
        ),
        "running"
    );
    assert!(has(&fix.docker, "volume", &ctr), "the run's volume");
    assert_eq!(
        fix.git_in_clone(run, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(fix.git_in_clone(run, &["rev-parse", "HEAD"]), fix.head);
    let paths = fix
        .orch
        .store
        .repo_box_paths(fix.core)
        .await
        .expect("MemStore never fails a read");
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == fix.container
                && path.local_path == fix.clone_in_container(run)),
        "{paths:?}"
    );
    assert_eq!(fix.host.held().await, Ok(vec![run]));
    assert_eq!(fix.targets.held().await, Ok(vec![run]));

    // The sessions ran in the container, each in its step's tree.
    let steps = format!("{RUN_ROOT}/{RUNS_DIR}/{run}/steps/");
    let place = format!("container {ctr} on {HOST} over ssh");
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
        assert_eq!(own.command, HELPER_PATH, "{session:?}");
        let address = own.env.get(FAKE_ADDR_ENV).expect("relayed");
        assert!(
            address.starts_with("/opt/htui/.htui/") && address.ends_with(".addr"),
            "{address}"
        );
        assert!(addresses.insert(address.clone()), "each session its own");
    }
    assert!(fix.local_dir(run).is_dir());
    assert_eq!(fix.collect_row(run).await.state, CollectState::Waiting);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    // Collect, then the run's end: nothing of the run is left, there or here.
    let tip = fix.commit_in_clone(run, "feature.txt");
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    assert!(
        !has(&fix.docker, "container", &ctr),
        "the container is gone"
    );
    assert!(!has(&fix.docker, "volume", &ctr), "its volume is gone");
    assert!(!fix.run_dir(run).exists(), "htui-runs/<run> is gone");
    assert!(!fix.local_dir(run).exists(), "the run's own directory");
    assert_eq!(fix.host.held().await, Ok(Vec::new()));
    assert_eq!(fix.targets.held().await, Ok(Vec::new()));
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
    let deadline = std::time::Instant::now() + SETTLE;
    loop {
        let left = processes_naming(&ctr);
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
