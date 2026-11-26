//! MOD-44 M2 P32, P33: the run runtime's production docker targets, and the sweep's run-host arm,
//! end to end through the run runtime.
//!
//! A production runtime builds its docker targets beside the isolator, from the same repos and
//! box, at its first command (a worker's first sweep); an injected `with_targets` wins over them.
//! The run-host arm releases the place of every held run that is gone or terminal and keeps a
//! live one's, on a tracked task of its own, one at a time, in the box's executing process only.
//! A box with no docker gets `UnreachableTargets`: a driven run fails at prepare with its
//! sentence, and nothing warns.
//!
//! MOD-131 P29: the production targets are `KindTargets`, the docker targets beside the ssh
//! targets: a driven run on an ssh target goes to the ssh client and helper the runtime was given,
//! one on a docker target still to the docker CLI, and a box with neither refuses each run with
//! its own kind's sentence.
//!
//! MOD-131 M3 (plan P44): `KindTargets` has an ssh_docker side too, on the same ssh client and
//! helper: a driven run on an ssh_docker target runs in a container on the remote's docker,
//! reached through the ssh client, and the sweep releases that docker's terminal run containers.
//!
//! No docker daemon is needed: the docker CLI is `htui_agent`'s `FakeDocker`, whose state a case
//! writes directly; no sshd either: the ssh client is `FakeSsh`, its helper `FAKE_HELPER`, and a
//! remote's `docker` is another `FakeDocker` on its `PATH`. The ticker is one hour, so every sweep a case sees is an explicit
//! `sweep_with`. A case that builds the production isolator passes on a box without a usable
//! `git`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    LABEL_BOX, LABEL_ROLE, LABEL_RUN, LABEL_SERVER, ROLE_RUN, no_docker_cli, run_name,
};
use htui_agent::probe::ProbeEnv;
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::RUN_MARKER;
use htui_agent::ssh::no_ssh_cli;
use htui_agent::ssh::testkit::{FAKE_HELPER, FakeSsh, write_fake_helper};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, BoxProbe, Executor, NewRemoteBox, NewRemoteContainer, NewRepo, NewTarget,
    OsFamily, RepoBoxPath, RepoId, RunId, RunStatus, TargetBinding, TargetId, TargetKind,
    TargetProbe, TargetProbeOutcome,
};
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::Isolator;
use htui_orch::engine::enqueue_fake;
use htui_orch::engine::target::prepare_refused;
use htui_orch::fake::{FakeIsolator, FakeOrchestrator, FakeTargets, FakeVerifier};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::testkit::{repo_with_one_commit, usable_git};
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::docker::DockerProgram;
use htui_orch::target::ops::{CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, TargetOps};
use htui_orch::target::seed::{PrepareRefusal, Seeded};
use htui_orch::target::ssh::SshProgram;
use htui_store::Backend;
use htui_worker::{ReplySink, Role, RunReply, RunRuntime};
use tokio::sync::Semaphore;

/// How long a case waits for the runtime to settle.
const PATIENCE: Duration = Duration::from_secs(20);

/// The answers nobody reads: the sweep is unaddressed.
#[derive(Debug, Clone, Default)]
struct TestSink(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for TestSink {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0.lock().expect("the sink").push((*to, reply));
    }
}

/// A throwaway directory, removed with everything under it when the case ends.
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("a scratch directory"))
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

/// `store`'s box runs on `executor`.
async fn executor(store: &MemStore, executor: Executor) {
    let version = store
        .boxes()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("the demo's box")
        .row
        .edit_version;
    let edited = store
        .edit_box(
            ids::BOX,
            version,
            BoxEdit {
                executor: Some(executor),
                ..BoxEdit::default()
            },
        )
        .await
        .expect("the edit answers");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
}

/// The demo with its queued `RUN_2` cancelled, so no sweep claims anything; `RUN_3` is `done` and
/// `RUN_8` `stopped`.
async fn quiet_demo() -> MemStore {
    let store = MemStore::demo();
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
    store
}

/// A real repository `name` with one commit under `root`, a non-primary repo of the demo project
/// whose checkout on this box is it.
async fn checkout(store: &MemStore, root: &Path, name: &str) -> RepoId {
    let path = root.join(name);
    std::fs::create_dir_all(&path).expect("the repository directory");
    repo_with_one_commit(&path);
    let id = RepoId::new();
    store
        .create_repo(NewRepo {
            id,
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project holds no repo of this name");
    attach(store, id, &path).await;
    id
}

/// `repo`'s checkout on this box is `path`.
async fn attach(store: &MemStore, repo: RepoId, path: &Path) {
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo,
            box_id: ids::BOX,
            local_path: path.to_string_lossy().into_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("both ids name rows");
}

/// Writes one of the fake's state files whole.
fn state(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a state file has a directory"))
        .expect("the state directory");
    std::fs::write(path, text).expect("the fake docker's state");
}

/// `run`'s container and run volume on the fake, labelled for this box and `server_id` (or
/// unlabelled when `None`), as `open` leaves them.
fn held_on(fake: &FakeDocker, server_id: Option<&str>, run: RunId) {
    let name = run_name(run);
    let server = server_id.map_or_else(String::new, |id| format!("label {LABEL_SERVER}={id}\n"));
    let labels = format!(
        "label {LABEL_BOX}={}\n{server}label {LABEL_ROLE}={ROLE_RUN}\nlabel {LABEL_RUN}={run}\n",
        ids::BOX
    );
    state(
        &fake.root().join("containers").join(&name),
        &format!("status running\nimage fake\n{labels}volume {name} /htui\n"),
    );
    state(&fake.root().join("volumes").join(&name), &labels);
    std::fs::create_dir_all(fake.container_dir(&name).join("htui")).expect("its filesystem");
}

/// One explicit sweep of `runtime`, settled.
async fn sweep(runtime: &mut RunRuntime<Backend, TestSink>, store: &MemStore) {
    sweep_within(runtime, store, PATIENCE).await;
}

/// MOD-131 P29: the bound on a sweep that prepares a run over the fake ssh, past which the case
/// fails as hung. It is not how long one takes: its some thirty calls, each a few shells, end
/// within a second on an idle box and within ten under a loaded gate.
const SSH_PATIENCE: Duration = Duration::from_secs(90);

/// One explicit sweep of `runtime`, settled within `patience`.
async fn sweep_within(
    runtime: &mut RunRuntime<Backend, TestSink>,
    store: &MemStore,
    patience: Duration,
) {
    runtime.sweep_with(&Backend::memory(store.clone()), &TestSink::default());
    assert!(
        runtime.settle(patience).await.is_empty(),
        "no task is stuck"
    );
}

/// A production runtime of `role`: its isolator's scratch under `scratch`, its ticker an hour.
/// Its ssh client is looked for on a `PATH` of one missing directory (MOD-131 review O-L5), so a
/// case never reaches this box's `ssh`; a case that drives ssh targets gives its fake.
fn production(role: Role, scratch: &Path) -> RunRuntime<Backend, TestSink> {
    let mut env = ProbeEnv::host(scratch.to_path_buf());
    env.vars.retain(|name, _| !name.starts_with("HTUI_TOOL_"));
    env.vars.insert(
        "PATH".to_owned(),
        scratch.join("no-ssh").to_string_lossy().into_owned(),
    );
    RunRuntime::new(DriverFactory::new())
        .with_role(role)
        .with_sweep_every(Duration::from_secs(3600))
        .with_scratch_root(scratch.join("trees"))
        .with_ssh_program(SshProgram::OnPath(env))
}

/// Whether `calls` lists this box's and `server_id`'s run containers (`held`'s first verb).
fn lists_run_containers(calls: &[Vec<String>], server_id: &str) -> bool {
    calls.iter().any(|call| {
        call.starts_with(&["ps".to_owned(), "-a".to_owned()])
            && call.contains(&format!("label={LABEL_BOX}={}", ids::BOX))
            && call.contains(&format!("label={LABEL_SERVER}={server_id}"))
    })
}

/// P32, P33: a worker's production parts with `with_docker_cli` build docker targets at its first
/// command, its first sweep, and nothing before; the sweep's run-host arm then lists this box's
/// run containers on that CLI, removes the place of `RUN_3` (`done`) and keeps `RUN_8`'s
/// (`stopped`, so live).
#[tokio::test]
async fn production_parts_build_docker_targets_and_the_sweep_releases_a_terminal_run() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = quiet_demo().await;
    executor(&store, Executor::Worker).await;
    checkout(&store, scratch.path(), "alpha").await;
    let fake = FakeDocker::new(scratch.path().join("docker"));
    held_on(&fake, Some(store.server_id()), ids::RUN_3);
    held_on(&fake, Some(store.server_id()), ids::RUN_8);
    let mut runtime =
        production(Role::Worker, scratch.path()).with_docker_cli(DockerCli::at(fake.program()));
    assert!(fake.calls().is_empty(), "nothing is built before a command");

    sweep(&mut runtime, &store).await;

    assert_eq!(runtime.isolator_builds(), 1);
    assert!(
        lists_run_containers(&fake.calls(), store.server_id()),
        "{:?}",
        fake.calls()
    );
    assert_eq!(
        fake.status(&run_name(ids::RUN_3)),
        None,
        "the done run's place goes"
    );
    assert!(!fake.volumes().contains(&run_name(ids::RUN_3)));
    assert_eq!(
        fake.status(&run_name(ids::RUN_8)).as_deref(),
        Some("running"),
        "the stopped run's place stays"
    );
    assert!(fake.volumes().contains(&run_name(ids::RUN_8)));
}

/// MOD-44 R1 C-H1: two stores sharing one box id never delete each other's containers or run
/// volumes during a production run-host sweep, and an unlabelled run is also left alone, while
/// each server still releases its own terminal or missing runs.
#[tokio::test]
async fn the_sweep_ignores_runs_of_another_server_on_the_same_box() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store_a = quiet_demo().await;
    executor(&store_a, Executor::Worker).await;
    checkout(&store_a, scratch.path(), "alpha").await;

    let store_b = quiet_demo().await;
    executor(&store_b, Executor::Worker).await;
    checkout(&store_b, scratch.path(), "beta").await;
    assert_ne!(store_a.server_id(), store_b.server_id());

    let fake = FakeDocker::new(scratch.path().join("docker"));
    // Server A owns RUN_3 (`done`) and RUN_8 (`stopped`, live).
    held_on(&fake, Some(store_a.server_id()), ids::RUN_3);
    held_on(&fake, Some(store_a.server_id()), ids::RUN_8);
    // Server B owns RUN_1 (`done` in B, missing from A) and an unknown run (missing from both).
    let unknown_b = RunId::new();
    held_on(&fake, Some(store_b.server_id()), ids::RUN_1);
    held_on(&fake, Some(store_b.server_id()), unknown_b);
    // An unlabelled run on the same box is also left alone.
    let legacy = RunId::new();
    held_on(&fake, None, legacy);

    let mut runtime =
        production(Role::Worker, scratch.path()).with_docker_cli(DockerCli::at(fake.program()));
    sweep(&mut runtime, &store_a).await;

    assert_eq!(fake.status(&run_name(ids::RUN_3)), None);
    assert!(!fake.volumes().contains(&run_name(ids::RUN_3)));
    for kept in [ids::RUN_8, ids::RUN_1, unknown_b, legacy] {
        assert_eq!(
            fake.status(&run_name(kept)).as_deref(),
            Some("running"),
            "server A sweep must keep {kept}"
        );
        assert!(
            fake.volumes().contains(&run_name(kept)),
            "server A sweep must keep volume {kept}"
        );
    }

    // Switching to server B (even with or without forget_server) releases B's own runs only.
    runtime.forget_server();
    sweep(&mut runtime, &store_b).await;

    for gone in [ids::RUN_1, unknown_b] {
        assert_eq!(fake.status(&run_name(gone)), None);
        assert!(!fake.volumes().contains(&run_name(gone)));
    }
    for kept in [ids::RUN_8, legacy] {
        assert_eq!(
            fake.status(&run_name(kept)).as_deref(),
            Some("running"),
            "server B sweep must keep {kept}"
        );
        assert!(
            fake.volumes().contains(&run_name(kept)),
            "server B sweep must keep volume {kept}"
        );
    }
}

/// P32: an injected `with_targets` wins over the production docker targets: the sweep releases
/// through it, and the docker CLI is never called.
#[tokio::test]
async fn an_injected_with_targets_wins_over_the_production_docker_targets() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = quiet_demo().await;
    executor(&store, Executor::Worker).await;
    checkout(&store, scratch.path(), "alpha").await;
    let fake = FakeDocker::new(scratch.path().join("docker"));
    held_on(&fake, Some(store.server_id()), ids::RUN_3);
    let targets = Arc::new(FakeTargets::new());
    targets.hold(ids::RUN_3);
    targets.hold(ids::RUN_8);
    let mut runtime = production(Role::Worker, scratch.path())
        .with_docker_cli(DockerCli::at(fake.program()))
        .with_targets(Arc::clone(&targets) as Arc<dyn TargetOps>);

    sweep(&mut runtime, &store).await;

    assert_eq!(runtime.isolator_builds(), 1);
    assert_eq!(targets.released(), [ids::RUN_3]);
    assert_eq!(fake.calls(), Vec::<Vec<String>>::new(), "no docker call");
    assert_eq!(
        fake.status(&run_name(ids::RUN_3)).as_deref(),
        Some("running")
    );
}

/// [`FakeTargets`] whose `held` waits for a permit, counting its calls.
#[derive(Debug)]
struct GatedHeld {
    inner: FakeTargets,
    gate: Semaphore,
    helds: AtomicUsize,
}

impl GatedHeld {
    fn new() -> Self {
        Self {
            inner: FakeTargets::new(),
            gate: Semaphore::new(0),
            helds: AtomicUsize::new(0),
        }
    }

    fn helds(&self) -> usize {
        self.helds.load(Ordering::SeqCst)
    }
}

impl TargetOps for GatedHeld {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.inner.clone_path(binding, dir)
    }

    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        self.inner.prepare(binding, req)
    }

    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        self.inner.collect(binding, req)
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.inner.open(binding, run)
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.inner.release(run)
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        self.helds.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            self.gate
                .acquire()
                .await
                .expect("the gate is never closed")
                .forget();
            self.inner.held().await
        })
    }

    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place(binding, run, repos)
    }
}

/// Polls until `done` answers true, or panics with `what` after [`PATIENCE`].
async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(PATIENCE, async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} within {PATIENCE:?}"));
}

/// P33: the run-host arm runs in the box's executing process only, on a tracked task of its own
/// and one at a time. A TUI sweeping a worker's box lists nothing. The worker's sweep lists the
/// held runs while its own claim scan goes on (the queued `RUN_2` leaves `queued` while `held`
/// still waits), a second sweep starts no second listing, and once `held` answers, `RUN_3`
/// (`done`) is released and `RUN_8` (`stopped`) kept.
#[tokio::test]
async fn the_run_host_arm_runs_on_its_own_task_in_the_executing_role_only() {
    let store = MemStore::demo();
    executor(&store, Executor::Worker).await;
    let targets = Arc::new(GatedHeld::new());
    targets.inner.hold(ids::RUN_3);
    targets.inner.hold(ids::RUN_8);
    let runtime = |role: Role| -> RunRuntime<Backend, TestSink> {
        RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        )
        .with_role(role)
        .with_sweep_every(Duration::from_secs(3600))
        .with_targets(Arc::clone(&targets) as Arc<dyn TargetOps>)
    };

    let mut tui = runtime(Role::Tui);
    sweep(&mut tui, &store).await;
    assert_eq!(
        targets.helds(),
        0,
        "the TUI does not execute a worker's box"
    );

    let mut worker = runtime(Role::Worker);
    let backend = Backend::memory(store.clone());
    worker.sweep_with(&backend, &TestSink::default());
    until("the worker lists the held runs", async || {
        targets.helds() == 1
    })
    .await;
    until(
        "the claim scan claims RUN_2 while `held` waits",
        async || {
            store
                .run(ids::RUN_2)
                .await
                .expect("MemStore never fails a read")
                .is_some_and(|row| row.status != RunStatus::Queued)
        },
    )
    .await;
    worker.sweep_with(&backend, &TestSink::default());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(targets.helds(), 1, "one run-host sweep at a time");
    assert!(
        targets.inner.released().is_empty(),
        "nothing before `held` answers"
    );

    targets.gate.add_permits(1);
    assert!(worker.settle(PATIENCE).await.is_empty(), "no task is stuck");
    assert_eq!(targets.inner.released(), [ids::RUN_3]);
    assert_eq!(targets.inner.held().await, Ok(vec![ids::RUN_8]));
}

/// The captured log, shared with the subscriber that writes it.
#[derive(Debug, Clone, Default)]
struct LogBuffer(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    /// The captured lines at `level` (` WARN `, ` ERROR `).
    fn lines_at(&self, level: &str) -> Vec<String> {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| line.contains(level))
            .map(str::to_owned)
            .collect()
    }
}

/// Set in the child [`a_missing_docker_gives_unreachable_targets_and_no_warn`] runs itself in.
const QUIET_CHILD: &str = "HTUI_RUN_HOSTS_QUIET_CHILD";

/// P32: on a box with no `docker` on its `PATH`, a worker's production targets are
/// `UnreachableTargets`: its sweep claims a driven run, which fails at prepare with
/// `no_docker_cli`, and nothing is warned (the run-host arm finds nothing held).
///
/// The log capture is a tracing dispatcher, whose callsite interest is process-wide: beside the
/// binary's other cases it misses events, so the case runs alone, in a child of this binary.
#[test]
fn a_missing_docker_gives_unreachable_targets_and_no_warn() {
    const NAME: &str = "run_hosts::a_missing_docker_gives_unreachable_targets_and_no_warn";
    if std::env::var_os(QUIET_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(QUIET_CHILD, "1")
            .output()
            .expect("the child runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed"),
            "the child: {}\n{stdout}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(missing_docker_case());
}

/// [`a_missing_docker_gives_unreachable_targets_and_no_warn`]'s body, in the child.
async fn missing_docker_case() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let repo = RepoId::new();
    orch.store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let path = scratch.path().join("htui");
    std::fs::create_dir_all(&path).expect("the repository directory");
    repo_with_one_commit(&path);
    attach(&orch.store, repo, &path).await;
    executor(&orch.store, Executor::Worker).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    let empty = scratch.path().join("empty-path");
    std::fs::create_dir_all(&empty).expect("a directory");
    let mut env = ProbeEnv::host(scratch.path().to_path_buf());
    env.vars.retain(|name, _| !name.starts_with("HTUI_TOOL_"));
    env.vars
        .insert("PATH".to_owned(), empty.to_string_lossy().into_owned());
    let mut runtime =
        production(Role::Worker, scratch.path()).with_docker_program(DockerProgram::OnPath(env));
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    sweep(&mut runtime, &orch.store).await;
    sweep(&mut runtime, &orch.store).await;

    let row = orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run is there");
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert_eq!(
        row.failure,
        Some(prepare_refused(
            "driven docker",
            &no_docker_cli("no `docker` on PATH")
        ))
    );
    assert!(
        !logs.lines_at(" DEBUG ").is_empty(),
        "control: the capture sees the runtime's tasks"
    );
    assert_eq!(logs.lines_at(" WARN "), Vec::<String>::new());
    assert_eq!(logs.lines_at(" ERROR "), Vec::<String>::new());
}

/// Set in the child [`a_failing_held_warns_once_then_debugs`] runs itself in.
const WARN_STREAK_CHILD: &str = "HTUI_RUN_HOSTS_WARN_STREAK_CHILD";

/// MOD-44 R1 C-M2: a failing `held()` (such as a docker CLI on a box with no daemon) warns once
/// per streak and logs subsequent failures at `debug`, warning again only after `held()` succeeds.
#[test]
fn a_failing_held_warns_once_then_debugs() {
    const NAME: &str = "run_hosts::a_failing_held_warns_once_then_debugs";
    if std::env::var_os(WARN_STREAK_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(WARN_STREAK_CHILD, "1")
            .output()
            .expect("the child runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed"),
            "the child: {}\n{stdout}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(failing_held_warn_streak_case());
}

async fn failing_held_warn_streak_case() {
    let store = quiet_demo().await;
    executor(&store, Executor::Worker).await;
    let targets = Arc::new(FakeTargets::new());
    let mut runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
    .with_role(Role::Worker)
    .with_sweep_every(Duration::from_secs(3600))
    .with_targets(Arc::clone(&targets) as Arc<dyn TargetOps>);

    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    targets.refuse_held("cannot connect to the Docker daemon");
    sweep(&mut runtime, &store).await;
    assert_eq!(logs.lines_at(" WARN ").len(), 1, "first failure warns");

    targets.refuse_held("cannot connect to the Docker daemon");
    sweep(&mut runtime, &store).await;
    assert_eq!(
        logs.lines_at(" WARN ").len(),
        1,
        "second failure in the same streak stays at debug: {:?}",
        logs.lines_at(" WARN ")
    );
    assert!(
        logs.lines_at(" DEBUG ")
            .iter()
            .any(|line| line.contains("cannot connect to the Docker daemon")),
        "subsequent failure goes to debug: {:?}",
        logs.lines_at(" DEBUG ")
    );

    // Recovery ends the streak, so a later failure warns once more.
    sweep(&mut runtime, &store).await;
    assert_eq!(logs.lines_at(" WARN ").len(), 1);
    targets.refuse_held("cannot connect to the Docker daemon");
    sweep(&mut runtime, &store).await;
    assert_eq!(
        logs.lines_at(" WARN ").len(),
        2,
        "a new outage warns once again"
    );
}

/// MOD-131 P29: the ssh target's name.
const SSH_TARGET: &str = "driven ssh";

/// MOD-131 P29: the fake remote's host; one letter, so its home stays short (plan P33).
const SSH_HOST: &str = "h";

/// MOD-131 P33: a directory directly under `/tmp` with a one-letter prefix, so the fake remote's
/// home under it stays within the 36 bytes a run's sockets leave (plan P23).
fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("w")
        .tempdir_in("/tmp")
        .expect("a temporary directory")
}

/// The demo under a `FakeOrchestrator` with its queued `RUN_2` cancelled, a primary repo `htui`
/// whose checkout on this box is a real repository under `root`, and its box a worker's.
async fn driven_demo(root: &Path) -> FakeOrchestrator {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let repo = RepoId::new();
    orch.store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let path = root.join("htui");
    std::fs::create_dir_all(&path).expect("the repository directory");
    repo_with_one_commit(&path);
    attach(&orch.store, repo, &path).await;
    executor(&orch.store, Executor::Worker).await;
    orch
}

/// MOD-131 P29: an `ssh` target on [`SSH_HOST`], bound to a new remote box of this box's user,
/// probed, and set at the demo project's level; the remote declares every tag this box has, so
/// `FEAT-3` passes `R-ORCH-10` there.
async fn bind_ssh_target(orch: &FakeOrchestrator) -> TargetId {
    let target = orch
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: SSH_TARGET.to_owned(),
            kind: TargetKind::Ssh,
            locator: serde_json::json!({ "host": SSH_HOST }),
        })
        .await
        .expect("the ssh target is created");
    let remote = BoxId::new();
    orch.store
        .bind_remote_box(NewRemoteBox {
            id: remote,
            owner: orch.box_id(),
            hostname: SSH_HOST.to_owned(),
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
                ..BoxEdit::default()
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
    target.id
}

/// `run`'s directory on the fake remote [`SSH_HOST`].
fn remote_run_dir(fake: &FakeSsh, run: RunId) -> PathBuf {
    fake.home(SSH_HOST).join("htui-runs").join(run.to_string())
}

/// MOD-131 P28: `run`'s directory on the fake remote with its marker for `server_id` and this
/// box, as a process that crashed before the run's end leaves it.
fn left_on_remote(fake: &FakeSsh, server_id: &str, target: TargetId, run: RunId) {
    let dir = remote_run_dir(fake, run);
    std::fs::create_dir_all(dir.join(".htui")).expect("the run's directory");
    let marker = serde_json::json!({
        "server": server_id,
        "driver": ids::BOX.to_string(),
        "run": run.to_string(),
        "target": target.to_string(),
    });
    std::fs::write(dir.join(RUN_MARKER), marker.to_string()).expect("the run's marker");
}

/// `run`'s row.
async fn run_row(store: &MemStore, run: RunId) -> htui_core::model::Run {
    store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run is there")
}

/// MOD-131 P29: a worker's production parts with `with_ssh_cli` and `with_ssh_helper` build
/// `KindTargets` at its first command: a driven run on an ssh target is prepared on the fake
/// remote through the given helper (and its end, a failed first session, releases its directory
/// there), the runs of this server another process left on that remote are held, and the sweep releases the terminal one (`RUN_7`, `done`) and keeps the live one
/// (`RUN_5`, `awaiting_approval`); in the same worker the docker side still answers through the
/// fake docker, releasing `RUN_3` (`done`) and keeping `RUN_8` (`stopped`).
#[tokio::test]
async fn production_parts_build_kind_targets_and_the_sweep_releases_terminal_ssh_and_docker_runs() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let dir = short_dir();
    let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
    let orch = driven_demo(&root).await;
    let server = orch.store.server_id().to_owned();
    let target = bind_ssh_target(&orch).await;
    let ssh = FakeSsh::new(root.join("ssh"));
    let helper = write_fake_helper(&root.join("b"));
    left_on_remote(&ssh, &server, target, ids::RUN_7);
    left_on_remote(&ssh, &server, target, ids::RUN_5);
    let docker = FakeDocker::new(root.join("docker"));
    held_on(&docker, Some(&server), ids::RUN_3);
    held_on(&docker, Some(&server), ids::RUN_8);
    let run = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh target is runnable on Linux");
    let mut runtime = production(Role::Worker, &root)
        .with_docker_cli(DockerCli::at(docker.program()))
        .with_ssh_cli(SshCli::at(ssh.program()).with_control_dir(root.join("c")))
        .with_ssh_helper(helper);
    assert!(ssh.calls().is_empty(), "nothing is built before a command");

    // The first sweep claims the run, whose prepare opens it on the remote and finds the runs
    // left there; the second's run-host arm then lists them.
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;

    assert_eq!(runtime.isolator_builds(), 1);
    // The run was prepared on the remote through the given helper, then failed at its first
    // session (this worker registers no agent), and its end removed its directory there.
    let in_run_dir = format!("htui-runs/{run}/");
    assert!(
        ssh.calls().iter().any(|call| call
            .last()
            .is_some_and(|command| command.contains(&in_run_dir))),
        "{:?}",
        ssh.calls()
    );
    let uploaded = std::fs::read_dir(ssh.home(SSH_HOST).join(".cache/htui/helper"))
        .expect("the helper directory")
        .map(|entry| entry.expect("an entry").path().join("htui"))
        .collect::<Vec<_>>();
    assert_eq!(uploaded.len(), 1, "{uploaded:?}");
    assert_eq!(
        std::fs::read_to_string(&uploaded[0]).expect("the uploaded helper"),
        FAKE_HELPER,
        "the given helper is uploaded"
    );
    let row = run_row(&orch.store, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert!(
        !row.failure
            .as_deref()
            .is_some_and(|failure| failure.starts_with("prepare")),
        "{row:?}"
    );
    assert!(
        !remote_run_dir(&ssh, run).exists(),
        "the run's end released it"
    );
    assert!(
        !remote_run_dir(&ssh, ids::RUN_7).exists(),
        "the done run's directory goes"
    );
    assert!(
        remote_run_dir(&ssh, ids::RUN_5).join(RUN_MARKER).is_file(),
        "the live run's directory stays"
    );
    assert!(
        lists_run_containers(&docker.calls(), &server),
        "{:?}",
        docker.calls()
    );
    assert_eq!(docker.status(&run_name(ids::RUN_3)), None);
    assert_eq!(
        docker.status(&run_name(ids::RUN_8)).as_deref(),
        Some("running")
    );
}

/// MOD-131 review O-M1, O-M2: a worker's ssh host is built once per server and outlives a
/// repo-map rebuild. Its helper is hashed at the first open of a run on an ssh target and never
/// before (the sweep that builds the parts on a box with no ssh target hashes nothing), and not
/// again at a rebuild. `RUN_5`, a run of this server another process left on the remote, found by
/// that open and live at the rebuild, is still held after it, so once cancelled the next sweep
/// removes its directory there.
#[tokio::test]
async fn the_ssh_host_hashes_its_helper_once_at_first_use_and_outlives_a_repo_map_rebuild() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let dir = short_dir();
    let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
    let orch = driven_demo(&root).await;
    let server = orch.store.server_id().to_owned();
    let ssh = FakeSsh::new(root.join("ssh"));
    let helper = write_fake_helper(&root.join("b"));
    let docker = FakeDocker::new(root.join("docker"));
    let mut runtime = production(Role::Worker, &root)
        .with_docker_cli(DockerCli::at(docker.program()))
        .with_ssh_cli(SshCli::at(ssh.program()).with_control_dir(root.join("c")))
        .with_ssh_helper(helper);

    // The first sweep builds the parts while no target is an ssh one.
    sweep(&mut runtime, &orch.store).await;
    assert_eq!(runtime.isolator_builds(), 1);
    assert_eq!(runtime.ssh_helper_hashes().await, 0, "no ssh use, no hash");
    assert!(ssh.calls().is_empty(), "{:?}", ssh.calls());

    // A run on an ssh target opens it: the helper is hashed then, and `RUN_5` is found there.
    let target = bind_ssh_target(&orch).await;
    left_on_remote(&ssh, &server, target, ids::RUN_5);
    let run = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh target is runnable on Linux");
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert_eq!(runtime.ssh_helper_hashes().await, 1);
    let row = run_row(&orch.store, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");

    // A new repo moves the repo map: the next sweep rebuilds the parts.
    checkout(&orch.store, &root, "beta").await;
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert_eq!(runtime.isolator_builds(), 2);
    assert!(
        remote_run_dir(&ssh, ids::RUN_5).join(RUN_MARKER).is_file(),
        "the live run's directory stays"
    );

    // `RUN_5` cancelled: the host the rebuild kept still holds it, so the sweep releases it.
    orch.store
        .finish_run(ids::RUN_5, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the parked run is cancellable");
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert!(
        !remote_run_dir(&ssh, ids::RUN_5).exists(),
        "the cancelled run's directory goes"
    );
    assert_eq!(
        runtime.ssh_helper_hashes().await,
        1,
        "a rebuild hashes nothing"
    );
}

/// MOD-131 P29: on a box with neither a `docker` nor an `ssh` on its `PATH`, a worker's
/// production targets refuse per kind: a driven run on the docker target fails at prepare with
/// `no_docker_cli`, one on the ssh target with `no_ssh_cli`.
#[tokio::test]
async fn a_box_with_neither_cli_refuses_docker_and_ssh_runs_per_kind() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let dir = short_dir();
    let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
    let orch = driven_demo(&root).await;
    let empty = root.join("empty-path");
    std::fs::create_dir_all(&empty).expect("a directory");
    let mut env = ProbeEnv::host(root.clone());
    env.vars.retain(|name, _| !name.starts_with("HTUI_TOOL_"));
    env.vars
        .insert("PATH".to_owned(), empty.to_string_lossy().into_owned());
    let mut runtime = production(Role::Worker, &root)
        .with_docker_program(DockerProgram::OnPath(env.clone()))
        .with_ssh_program(SshProgram::OnPath(env));

    let on_docker = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    sweep(&mut runtime, &orch.store).await;
    let row = run_row(&orch.store, on_docker).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert_eq!(
        row.failure,
        Some(prepare_refused(
            "driven docker",
            &no_docker_cli("no `docker` on PATH")
        ))
    );

    bind_ssh_target(&orch).await;
    let on_ssh = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh target is runnable on Linux");
    sweep(&mut runtime, &orch.store).await;
    let row = run_row(&orch.store, on_ssh).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert_eq!(
        row.failure,
        Some(prepare_refused(SSH_TARGET, &no_ssh_cli("no `ssh` on PATH")))
    );
}

/// MOD-131 M3 (plan P44): the ssh_docker target's name.
const SSH_DOCKER_TARGET: &str = "driven ssh docker";

/// MOD-131 M3: the fake remote machine of the ssh_docker target; one letter, so its home stays
/// short (plan P33), and not [`SSH_HOST`], so the ssh target's remote box is another machine.
const SSH_DOCKER_HOST: &str = "d";

/// MOD-131 M3: the image the ssh_docker target's locator names.
const IMAGE: &str = "example/dev:1";

/// MOD-131 M3: the digest the ssh_docker target's probe recorded, the image its run containers
/// are made from.
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// MOD-131 M3: removes, when dropped, the pid directory each run's sweep made in its container,
/// `/tmp/pids-<container>`, which under the fake docker is this box's `/tmp` (plan A2).
struct PidDirs(Vec<RunId>);

impl Drop for PidDirs {
    fn drop(&mut self) {
        for run in &self.0 {
            let _ = std::fs::remove_dir_all(format!("/tmp/pids-{}", run_name(*run)));
        }
    }
}

/// MOD-131 M3: an `ssh_docker` target on [`SSH_DOCKER_HOST`] from [`IMAGE`], bound through
/// `bind_remote_container` to a new remote machine of this box's user and its container, its
/// probe recorded with [`DIGEST`], and set at the demo project's level. The machine declares
/// `docker` and both declare every tag this box has, so `FEAT-3` passes `R-ORCH-10` there.
async fn bind_ssh_docker_target(orch: &FakeOrchestrator) -> TargetId {
    let target = orch
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: SSH_DOCKER_TARGET.to_owned(),
            kind: TargetKind::SshDocker,
            locator: serde_json::json!({ "host": SSH_DOCKER_HOST, "image": IMAGE }),
        })
        .await
        .expect("the ssh_docker target is created");
    let (machine, container) = (BoxId::new(), BoxId::new());
    orch.store
        .bind_remote_container(NewRemoteContainer {
            machine,
            container,
            owner: orch.box_id(),
            hostname: SSH_DOCKER_HOST.to_owned(),
            os_family: OsFamily::Linux,
            arch: std::env::consts::ARCH.to_owned(),
            container_hostname: format!("{SSH_DOCKER_HOST}-container"),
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
                    ..BoxEdit::default()
                },
            )
            .await
            .expect("the remote box accepts the edit");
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
    target.id
}

/// Whether any of `calls` names `run`'s container or volume.
fn names_run(calls: &[Vec<String>], run: RunId) -> bool {
    let name = run_name(run);
    calls
        .iter()
        .any(|call| call.iter().any(|arg| arg.contains(&name)))
}

/// MOD-131 M3 (plan P44): a worker's production parts with `with_ssh_cli` and `with_ssh_helper`
/// build `KindTargets` with an ssh_docker side. A driven run on an ssh_docker target is prepared
/// in a container on the fake remote's docker (reached through the fake ssh), never on this
/// box's docker, and its end, a failed first session, removes that container. The run containers
/// of this server another process left on that remote's docker are held: the sweep releases the
/// terminal one (`RUN_7`, `done`) and keeps the live one (`RUN_5`, `awaiting_approval`). In the
/// same worker the docker side still answers through this box's fake docker, releasing `RUN_3`
/// (`done`) and keeping `RUN_8` (`stopped`), and a later driven run on an ssh target still goes
/// to the ssh side, touching neither docker.
#[tokio::test]
async fn production_parts_give_ssh_docker_runs_their_side_beside_ssh_and_docker_runs() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let dir = short_dir();
    let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
    let orch = driven_demo(&root).await;
    let server = orch.store.server_id().to_owned();
    let ssh = FakeSsh::new(root.join("ssh"));
    let helper = write_fake_helper(&root.join("b"));
    let remote = FakeDocker::new(root.join("rd"));
    remote.add_image(IMAGE, DIGEST);
    ssh.docker(SSH_DOCKER_HOST, &remote.program());
    held_on(&remote, Some(&server), ids::RUN_7);
    held_on(&remote, Some(&server), ids::RUN_5);
    let docker = FakeDocker::new(root.join("docker"));
    held_on(&docker, Some(&server), ids::RUN_3);
    held_on(&docker, Some(&server), ids::RUN_8);
    bind_ssh_docker_target(&orch).await;
    let run = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh_docker target is runnable on Linux");
    let mut pids = PidDirs(vec![run]);
    let mut runtime = production(Role::Worker, &root)
        .with_docker_cli(DockerCli::at(docker.program()))
        .with_ssh_cli(SshCli::at(ssh.program()).with_control_dir(root.join("c")))
        .with_ssh_helper(helper);

    // The first sweep claims the run, whose prepare opens its container on the remote and so
    // builds the remote's docker host; the second's run-host arm then lists that docker's run
    // containers.
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;

    assert_eq!(runtime.isolator_builds(), 1);
    let row = run_row(&orch.store, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert!(
        !row.failure
            .as_deref()
            .is_some_and(|failure| failure.starts_with("prepare")),
        "{row:?}"
    );
    assert!(
        remote
            .calls()
            .iter()
            .any(|call| call.first().is_some_and(|verb| verb == "run")
                && names_run(std::slice::from_ref(call), run)),
        "the run's container is made on the remote: {:?}",
        remote.calls()
    );
    assert!(
        !names_run(&docker.calls(), run),
        "this box's docker never sees the run: {:?}",
        docker.calls()
    );
    assert_eq!(
        remote.status(&run_name(run)),
        None,
        "the run's end removed it"
    );
    assert_eq!(
        remote.status(&run_name(ids::RUN_7)),
        None,
        "the done run's container goes"
    );
    assert_eq!(
        remote.status(&run_name(ids::RUN_5)).as_deref(),
        Some("running"),
        "the live run's container stays"
    );
    assert_eq!(docker.status(&run_name(ids::RUN_3)), None);
    assert_eq!(
        docker.status(&run_name(ids::RUN_8)).as_deref(),
        Some("running")
    );
    assert_eq!(
        runtime.ssh_helper_hashes().await,
        1,
        "the ssh_docker host's"
    );

    // A driven run on an ssh target in the same worker goes to the ssh side.
    bind_ssh_target(&orch).await;
    let on_ssh = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh target is runnable on Linux");
    pids.0.push(on_ssh);
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    let row = run_row(&orch.store, on_ssh).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert!(
        !row.failure
            .as_deref()
            .is_some_and(|failure| failure.starts_with("prepare")),
        "{row:?}"
    );
    let in_run_dir = format!("htui-runs/{on_ssh}/");
    assert!(
        ssh.calls().iter().any(|call| call
            .last()
            .is_some_and(|command| command.contains(&in_run_dir))),
        "{:?}",
        ssh.calls()
    );
    assert!(
        !remote_run_dir(&ssh, on_ssh).exists(),
        "its end released it"
    );
    assert!(!names_run(&remote.calls(), on_ssh), "{:?}", remote.calls());
    assert!(!names_run(&docker.calls(), on_ssh), "{:?}", docker.calls());
    assert_eq!(
        runtime.ssh_helper_hashes().await,
        2,
        "the ssh host's beside the ssh_docker host's"
    );
}

/// MOD-131 M3 review B-L2: the ssh host's rebuild case
/// ([`the_ssh_host_hashes_its_helper_once_at_first_use_and_outlives_a_repo_map_rebuild`]) for
/// the ssh_docker host. Its helper is hashed at the first open of a run on an
/// ssh_docker target and not again at a repo-map rebuild. `RUN_5`'s container, which another
/// process of this server left on the remote's docker and which is live at the rebuild, stays,
/// and once the run is cancelled the next sweep removes it: the host the rebuild kept still
/// reaches that docker.
#[tokio::test]
async fn the_ssh_docker_host_hashes_its_helper_once_and_outlives_a_repo_map_rebuild() {
    if let Err(skip) = usable_git() {
        println!("{skip}");
        return;
    }
    let dir = short_dir();
    let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
    let orch = driven_demo(&root).await;
    let server = orch.store.server_id().to_owned();
    let ssh = FakeSsh::new(root.join("ssh"));
    let helper = write_fake_helper(&root.join("b"));
    let remote = FakeDocker::new(root.join("rd"));
    remote.add_image(IMAGE, DIGEST);
    ssh.docker(SSH_DOCKER_HOST, &remote.program());
    held_on(&remote, Some(&server), ids::RUN_5);
    let docker = FakeDocker::new(root.join("docker"));
    let mut runtime = production(Role::Worker, &root)
        .with_docker_cli(DockerCli::at(docker.program()))
        .with_ssh_cli(SshCli::at(ssh.program()).with_control_dir(root.join("c")))
        .with_ssh_helper(helper);

    // The first sweep builds the parts while no target is an ssh_docker one.
    sweep(&mut runtime, &orch.store).await;
    assert_eq!(runtime.isolator_builds(), 1);
    assert_eq!(runtime.ssh_helper_hashes().await, 0, "no ssh use, no hash");

    // A run on an ssh_docker target opens the remote's docker: the helper is hashed then, and
    // the next sweep finds `RUN_5`'s container there, live.
    bind_ssh_docker_target(&orch).await;
    let run = enqueue_fake(&orch, ids::HTUI_FEAT_3)
        .await
        .expect("an ssh_docker target is runnable on Linux");
    let _pids = PidDirs(vec![run]);
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert_eq!(runtime.ssh_helper_hashes().await, 1);
    let row = run_row(&orch.store, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert_eq!(
        remote.status(&run_name(run)),
        None,
        "the run's end removed it"
    );

    // A new repo moves the repo map: the next sweep rebuilds the parts.
    checkout(&orch.store, &root, "beta").await;
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert_eq!(runtime.isolator_builds(), 2);
    assert_eq!(
        remote.status(&run_name(ids::RUN_5)).as_deref(),
        Some("running"),
        "the live run's container stays"
    );

    // `RUN_5` cancelled: the host the rebuild kept still holds it, so the sweep releases it.
    orch.store
        .finish_run(ids::RUN_5, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the parked run is cancellable");
    sweep_within(&mut runtime, &orch.store, SSH_PATIENCE).await;
    assert_eq!(
        remote.status(&run_name(ids::RUN_5)),
        None,
        "the cancelled run's container goes"
    );
    assert!(
        !names_run(&docker.calls(), ids::RUN_5),
        "this box's docker never sees it: {:?}",
        docker.calls()
    );
    assert_eq!(
        runtime.ssh_helper_hashes().await,
        1,
        "a rebuild hashes nothing"
    );
}
