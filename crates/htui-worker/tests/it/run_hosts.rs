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
//! No docker daemon is needed: the docker CLI is `htui_agent`'s `FakeDocker`, whose state a case
//! writes directly. The ticker is one hour, so every sweep a case sees is an explicit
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
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, Executor, NewRepo, RepoBoxPath, RepoId, RunId, RunStatus, TargetBinding,
};
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::Isolator;
use htui_orch::engine::target::prepare_refused;
use htui_orch::fake::{FakeIsolator, FakeOrchestrator, FakeTargets, FakeVerifier};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::testkit::{repo_with_one_commit, usable_git};
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::docker::DockerProgram;
use htui_orch::target::ops::{CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, TargetOps};
use htui_orch::target::seed::{PrepareRefusal, Seeded};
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
            default_branch: "main".to_owned(),
            is_primary: false,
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
    runtime.sweep_with(&Backend::memory(store.clone()), &TestSink::default());
    assert!(
        runtime.settle(PATIENCE).await.is_empty(),
        "no task is stuck"
    );
}

/// A production runtime of `role`: its isolator's scratch under `scratch`, its ticker an hour.
fn production(role: Role, scratch: &Path) -> RunRuntime<Backend, TestSink> {
    RunRuntime::new(DriverFactory::new())
        .with_role(role)
        .with_sweep_every(Duration::from_secs(3600))
        .with_scratch_root(scratch.join("trees"))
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
            default_branch: "main".to_owned(),
            is_primary: true,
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
