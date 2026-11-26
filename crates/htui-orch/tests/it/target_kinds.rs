//! MOD-131 M2 T4 (plan P29): [`KindTargets`] routes each verb to the docker or the ssh side.
//! MOD-131 M3 T7 (plan P44): with [`KindTargets::with_ssh_docker`], `ssh_docker` targets to a
//! third side.
//!
//! Each side is a [`Side`], a recording [`TargetOps`] whose `held` answers what the case sets and
//! whose places and sessions name it, so a case reads which side a verb reached.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::Utc;
use htui_agent::error::DriverError;
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::{LaunchDecorator, TargetSession, Wrapped};
use htui_agent::target_channel::ChannelError;
use htui_core::model::{RepoId, RunId, Target, TargetBinding, TargetId, TargetKind};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::kinds::KindTargets;
use htui_orch::target::ops::{
    CollectRepo, NoSnapshots, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, TargetOps,
};
use htui_orch::target::seed::{PrepareRefusal, Seeded};

/// A decorator that only names itself: what a case reads of a session.
#[derive(Debug)]
struct Named(&'static str);

impl LaunchDecorator for Named {
    fn describe(&self) -> String {
        self.0.to_owned()
    }

    fn wrap(
        &self,
        _launch: &ResolvedLaunch,
        _cwd: &Path,
        _stdin: bool,
    ) -> Result<Wrapped, DriverError> {
        Err(DriverError::Spawn(format!("{} carries nothing", self.0)))
    }
}

/// A session named `name`.
fn session(name: &'static str) -> TargetSession {
    TargetSession {
        decorator: Arc::new(Named(name)),
        mcp_dir: None,
        relay: None,
    }
}

/// A place whose session is `session`.
fn place(session: Option<TargetSession>) -> RunPlace {
    RunPlace {
        isolator: Arc::new(FakeIsolator::new()),
        verifier: Arc::new(FakeVerifier::new()),
        snapshots: Arc::new(NoSnapshots),
        session,
    }
}

/// The described session of `place`, if any.
fn described(session: Option<TargetSession>) -> Option<String> {
    session.map(|session| session.decorator.describe())
}

/// One side: every verb is recorded as `<verb> <run>`; `place` answers a place with this side's
/// session, `place_held` one without, `session` this side's.
#[derive(Debug)]
struct Side {
    name: &'static str,
    calls: Mutex<Vec<String>>,
    held: Mutex<Result<Vec<RunId>, String>>,
}

impl Side {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            calls: Mutex::new(Vec::new()),
            held: Mutex::new(Ok(Vec::new())),
        })
    }

    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }

    /// Every call so far, oldest first.
    fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `held` answers `answer` from now on.
    fn set_held(&self, answer: Result<Vec<RunId>, String>) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = answer;
    }
}

impl TargetOps for Side {
    fn clone_path(&self, _binding: &TargetBinding, dir: &str) -> PathBuf {
        self.record(format!("clone_path {dir}"));
        PathBuf::from(self.name).join(dir)
    }

    fn prepare<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        self.record(format!("prepare {}", req.run));
        Box::pin(std::future::ready(Err(PrepareRefusal::Channel(
            ChannelError::Unreachable(self.name.to_owned()),
        ))))
    }

    fn collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        self.record(format!("collect {}", req.run));
        Box::pin(std::future::ready(Err(CollectRefusal::Channel(
            ChannelError::Unreachable(self.name.to_owned()),
        ))))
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
        self.record("held".to_owned());
        let answer = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(std::future::ready(answer))
    }

    fn place<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.record(format!("place {run}"));
        Box::pin(std::future::ready(Ok(Some(place(Some(session(
            self.name,
        )))))))
    }

    fn place_held<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.record(format!("place_held {run}"));
        Box::pin(std::future::ready(Ok(Some(place(None)))))
    }

    fn session(&self, run: RunId, _place: &RunPlace) -> Option<TargetSession> {
        self.record(format!("session {run}"));
        Some(session(self.name))
    }
}

/// A binding of a target of `kind`.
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

/// The docker side, the ssh side and the targets over both.
fn rig() -> (Arc<Side>, Arc<Side>, KindTargets) {
    let docker = Side::new("docker");
    let ssh = Side::new("ssh");
    let targets = KindTargets::new(
        Arc::clone(&docker) as Arc<dyn TargetOps>,
        Arc::clone(&ssh) as Arc<dyn TargetOps>,
    );
    (docker, ssh, targets)
}

/// An ssh binding reaches the ssh side; a docker and a local one the docker side. `place` records
/// the run's side, so its `session` and `release` reach that side alone.
#[tokio::test]
async fn ssh_bindings_reach_the_ssh_side_and_every_other_kind_the_docker_side() {
    let (docker, ssh, targets) = rig();
    let (on_ssh, on_docker, on_local) = (RunId::new(), RunId::new(), RunId::new());

    assert_eq!(
        targets.clone_path(&binding(TargetKind::Ssh), "d"),
        PathBuf::from("ssh/d")
    );
    assert_eq!(
        targets.clone_path(&binding(TargetKind::Docker), "d"),
        PathBuf::from("docker/d")
    );
    assert_eq!(
        targets.open(&binding(TargetKind::Ssh), on_ssh).await,
        Ok(())
    );
    let placed = targets
        .place(&binding(TargetKind::Ssh), on_ssh, &[])
        .await
        .expect("a place")
        .expect("some place");
    assert_eq!(described(placed.session.clone()).as_deref(), Some("ssh"));
    let docker_place = targets
        .place(&binding(TargetKind::Docker), on_docker, &[])
        .await
        .expect("a place")
        .expect("some place");
    assert_eq!(described(docker_place.session).as_deref(), Some("docker"));
    targets
        .place(&binding(TargetKind::Local), on_local, &[])
        .await
        .expect("a place");

    assert_eq!(
        described(targets.session(on_ssh, &place(None))).as_deref(),
        Some("ssh")
    );
    assert_eq!(targets.release(on_ssh).await, Ok(()));
    assert_eq!(targets.release(on_docker).await, Ok(()));
    assert_eq!(
        ssh.calls(),
        [
            "clone_path d".to_owned(),
            format!("open {on_ssh}"),
            format!("place {on_ssh}"),
            format!("session {on_ssh}"),
            format!("release {on_ssh}"),
        ]
    );
    assert_eq!(
        docker.calls(),
        [
            "clone_path d".to_owned(),
            format!("place {on_docker}"),
            format!("place {on_local}"),
            format!("release {on_docker}"),
        ]
    );
}

/// `prepare` and `collect` go by the binding too, and record the request's run.
#[tokio::test]
async fn prepare_and_collect_go_by_the_binding_and_record_the_run() {
    let (docker, ssh, targets) = rig();
    let run = RunId::new();
    let refused = targets
        .prepare(
            &binding(TargetKind::Ssh),
            &PrepareRepo {
                run,
                ..prepare_repo()
            },
        )
        .await;
    assert!(
        matches!(&refused, Err(PrepareRefusal::Channel(ChannelError::Unreachable(side))) if side == "ssh"),
        "{refused:?}"
    );
    let refused = targets
        .collect(
            &binding(TargetKind::Docker),
            &CollectRepo {
                run,
                ..collect_repo()
            },
        )
        .await;
    assert!(
        matches!(&refused, Err(CollectRefusal::Channel(ChannelError::Unreachable(side))) if side == "docker"),
        "{refused:?}"
    );
    // The last verb that named the run recorded the docker side.
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(ssh.calls(), [format!("prepare {run}")]);
    assert_eq!(
        docker.calls(),
        [format!("collect {run}"), format!("release {run}")]
    );
}

/// `place_held` reaches the side's own `place_held`, never its `place`: the place has no session
/// (MOD-44 R1 O-M1). It records the run's side.
#[tokio::test]
async fn place_held_never_makes_a_session() {
    let (docker, ssh, targets) = rig();
    let run = RunId::new();
    let held = targets
        .place_held(&binding(TargetKind::Ssh), run, &[])
        .await
        .expect("a place")
        .expect("some place");
    assert!(held.session.is_none(), "no session for a release");
    assert_eq!(ssh.calls(), [format!("place_held {run}")]);
    assert!(docker.calls().is_empty(), "{:?}", docker.calls());
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(docker.calls(), Vec::<String>::new());
}

/// A run with no side recorded: `session` answers the place's own, asking neither side.
#[tokio::test]
async fn a_session_with_no_side_recorded_is_the_places_own() {
    let (docker, ssh, targets) = rig();
    let run = RunId::new();
    assert_eq!(
        described(targets.session(run, &place(Some(session("given"))))).as_deref(),
        Some("given")
    );
    assert_eq!(targets.session(run, &place(None)).map(|_| ()), None);
    assert!(docker.calls().is_empty() && ssh.calls().is_empty());
}

/// `held` is both sides' runs, deduplicated and sorted, each recorded on its side: a release of
/// one goes to its side alone; a run held on both, or one never seen, is released on both.
#[tokio::test]
async fn held_is_the_deduplicated_union_and_records_each_runs_side() {
    let (docker, ssh, targets) = rig();
    let (a, both, c, unknown) = (RunId::new(), RunId::new(), RunId::new(), RunId::new());
    docker.set_held(Ok(vec![a, both]));
    ssh.set_held(Ok(vec![c, both]));

    let mut want = vec![a, both, c];
    want.sort_unstable();
    assert_eq!(targets.held().await, Ok(want));

    for run in [a, c, both, unknown] {
        assert_eq!(targets.release(run).await, Ok(()));
    }
    let releases = |side: &Side| -> Vec<String> {
        side.calls()
            .into_iter()
            .filter(|call| call.starts_with("release "))
            .collect()
    };
    assert_eq!(
        releases(&docker),
        [
            format!("release {a}"),
            format!("release {both}"),
            format!("release {unknown}")
        ]
    );
    assert_eq!(
        releases(&ssh),
        [
            format!("release {c}"),
            format!("release {both}"),
            format!("release {unknown}")
        ]
    );
    // Forgotten once released: the next release of `a` goes to both.
    assert_eq!(targets.release(a).await, Ok(()));
    assert_eq!(releases(&ssh).last(), Some(&format!("release {a}")));
}

/// Both sides failing: the docker side's error.
#[tokio::test]
async fn both_sides_failing_answer_the_docker_sides_error() {
    let (docker, ssh, targets) = rig();
    docker.set_held(Err("docker cannot list".to_owned()));
    ssh.set_held(Err("ssh cannot list".to_owned()));
    assert_eq!(targets.held().await, Err("docker cannot list".to_owned()));
}

/// The captured log, shared with the subscriber that writes it.
#[derive(Debug, Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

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
    /// The captured lines at `level` (` WARN `, ` DEBUG `).
    fn lines_at(&self, level: &str) -> Vec<String> {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| line.contains(level))
            .map(str::to_owned)
            .collect()
    }
}

/// Set in the child [`a_failing_side_warns_once_per_streak`] runs itself in.
const STREAK_CHILD: &str = "HTUI_TARGET_KINDS_STREAK_CHILD";

/// MOD-44 R1 C-M2 on one side: a failing docker side answers the ssh side's runs, WARNs on the
/// first failure of its streak and logs at DEBUG after; a success ends the streak, and the next
/// failure WARNs again. Run in a child of its own, as `run_hosts`' streak case, so the
/// subscriber it sets sees every callsite.
#[test]
fn a_failing_side_warns_once_per_streak() {
    const NAME: &str = "target_kinds::a_failing_side_warns_once_per_streak";
    if std::env::var_os(STREAK_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(STREAK_CHILD, "1")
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
        .block_on(failing_side_case());
}

async fn failing_side_case() {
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

    let (docker, ssh, targets) = rig();
    let run = RunId::new();
    ssh.set_held(Ok(vec![run]));
    docker.set_held(Err("cannot connect to the Docker daemon".to_owned()));

    assert_eq!(targets.held().await, Ok(vec![run]), "the ssh side's runs");
    assert_eq!(logs.lines_at(" WARN ").len(), 1, "the first failure warns");
    assert!(
        logs.lines_at(" WARN ")[0].contains("cannot connect to the Docker daemon"),
        "{:?}",
        logs.lines_at(" WARN ")
    );

    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(logs.lines_at(" WARN ").len(), 1, "the second does not");
    assert_eq!(logs.lines_at(" DEBUG ").len(), 1, "it is logged at debug");

    docker.set_held(Ok(Vec::new()));
    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(logs.lines_at(" WARN ").len(), 1, "a success warns nothing");

    docker.set_held(Err("cannot connect to the Docker daemon".to_owned()));
    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(
        logs.lines_at(" WARN ").len(),
        2,
        "a failure after a success warns again"
    );
    // The released run goes to the side that holds it.
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(ssh.calls().last(), Some(&format!("release {run}")));
    assert!(!docker.calls().contains(&format!("release {run}")));
}

/// A `PrepareRepo` with placeholder fields; a case sets the run.
fn prepare_repo() -> PrepareRepo {
    PrepareRepo {
        run: RunId::new(),
        repo: RepoId::new(),
        base_branch: "main".to_owned(),
        remote_url: None,
        target_dir: "htui-runs/r/repo".to_owned(),
        run_branch: "htui/run".to_owned(),
    }
}

/// A `CollectRepo` with placeholder fields; a case sets the run.
fn collect_repo() -> CollectRepo {
    CollectRepo {
        run: RunId::new(),
        repo: RepoId::new(),
        target_dir: "htui-runs/r/repo".to_owned(),
        run_branch: "htui/run".to_owned(),
        base: "0".repeat(40),
        local_branch: "htui/run".to_owned(),
        extra_confirm_paths: Vec::new(),
        consent: None,
    }
}

/// The docker side, the ssh side, the ssh_docker side and the targets over the three
/// (MOD-131 M3 P44).
fn rig3() -> (Arc<Side>, Arc<Side>, Arc<Side>, KindTargets) {
    let docker = Side::new("docker");
    let ssh = Side::new("ssh");
    let ssh_docker = Side::new("ssh_docker");
    let targets = KindTargets::new(
        Arc::clone(&docker) as Arc<dyn TargetOps>,
        Arc::clone(&ssh) as Arc<dyn TargetOps>,
    )
    .with_ssh_docker(Arc::clone(&ssh_docker) as Arc<dyn TargetOps>);
    (docker, ssh, ssh_docker, targets)
}

/// The `release <run>` calls `side` saw, oldest first.
fn releases(side: &Side) -> Vec<String> {
    side.calls()
        .into_iter()
        .filter(|call| call.starts_with("release "))
        .collect()
}

/// MOD-131 M3 P44: without an ssh_docker side an `ssh_docker` binding goes to the docker side,
/// as before M3.
#[tokio::test]
async fn ssh_docker_bindings_reach_the_docker_side_without_a_third() {
    let (docker, ssh, targets) = rig();
    let run = RunId::new();
    assert_eq!(
        targets.clone_path(&binding(TargetKind::SshDocker), "d"),
        PathBuf::from("docker/d")
    );
    assert_eq!(
        targets.open(&binding(TargetKind::SshDocker), run).await,
        Ok(())
    );
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(
        docker.calls(),
        [
            "clone_path d".to_owned(),
            format!("open {run}"),
            format!("release {run}")
        ]
    );
    assert!(ssh.calls().is_empty(), "{:?}", ssh.calls());
}

/// MOD-131 M3 P44: with one, an `ssh_docker` binding reaches the ssh_docker side for every verb
/// that has a binding, and the verbs that take only the run follow it there; `ssh` and `docker`
/// bindings still reach their own sides.
#[tokio::test]
async fn ssh_docker_bindings_reach_the_third_side_once_set() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let (on_third, on_ssh, on_docker) = (RunId::new(), RunId::new(), RunId::new());

    assert_eq!(
        targets.clone_path(&binding(TargetKind::SshDocker), "d"),
        PathBuf::from("ssh_docker/d")
    );
    assert_eq!(
        targets
            .open(&binding(TargetKind::SshDocker), on_third)
            .await,
        Ok(())
    );
    let placed = targets
        .place(&binding(TargetKind::SshDocker), on_third, &[])
        .await
        .expect("a place")
        .expect("some place");
    assert_eq!(described(placed.session).as_deref(), Some("ssh_docker"));
    assert_eq!(
        described(targets.session(on_third, &place(None))).as_deref(),
        Some("ssh_docker")
    );
    let refused = targets
        .prepare(
            &binding(TargetKind::SshDocker),
            &PrepareRepo {
                run: on_third,
                ..prepare_repo()
            },
        )
        .await;
    assert!(
        matches!(&refused, Err(PrepareRefusal::Channel(ChannelError::Unreachable(side))) if side == "ssh_docker"),
        "{refused:?}"
    );
    let refused = targets
        .collect(
            &binding(TargetKind::SshDocker),
            &CollectRepo {
                run: on_third,
                ..collect_repo()
            },
        )
        .await;
    assert!(
        matches!(&refused, Err(CollectRefusal::Channel(ChannelError::Unreachable(side))) if side == "ssh_docker"),
        "{refused:?}"
    );
    targets
        .place_held(&binding(TargetKind::SshDocker), on_third, &[])
        .await
        .expect("a place");
    assert_eq!(
        targets.open(&binding(TargetKind::Ssh), on_ssh).await,
        Ok(())
    );
    assert_eq!(
        targets.open(&binding(TargetKind::Docker), on_docker).await,
        Ok(())
    );
    for run in [on_third, on_ssh, on_docker] {
        assert_eq!(targets.release(run).await, Ok(()));
    }

    assert_eq!(
        ssh_docker.calls(),
        [
            "clone_path d".to_owned(),
            format!("open {on_third}"),
            format!("place {on_third}"),
            format!("session {on_third}"),
            format!("prepare {on_third}"),
            format!("collect {on_third}"),
            format!("place_held {on_third}"),
            format!("release {on_third}"),
        ]
    );
    assert_eq!(
        ssh.calls(),
        [format!("open {on_ssh}"), format!("release {on_ssh}")]
    );
    assert_eq!(
        docker.calls(),
        [format!("open {on_docker}"), format!("release {on_docker}")]
    );
}

/// MOD-131 M3 P44: `held` is the three sides' runs, deduplicated and sorted, each recorded on
/// the side that holds it: a run held on two sides is released on those two, never the third; a
/// run never seen is released on all three.
#[tokio::test]
async fn held_over_three_sides_is_deduplicated_and_a_run_on_two_is_released_on_both() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let (a, b, c, two, unknown) = (
        RunId::new(),
        RunId::new(),
        RunId::new(),
        RunId::new(),
        RunId::new(),
    );
    docker.set_held(Ok(vec![a]));
    ssh.set_held(Ok(vec![b, two]));
    ssh_docker.set_held(Ok(vec![c, two, c]));

    let mut want = vec![a, b, c, two];
    want.sort_unstable();
    assert_eq!(targets.held().await, Ok(want));

    for run in [a, b, c, two, unknown] {
        assert_eq!(targets.release(run).await, Ok(()));
    }
    assert_eq!(
        releases(&docker),
        [format!("release {a}"), format!("release {unknown}")]
    );
    assert_eq!(
        releases(&ssh),
        [
            format!("release {b}"),
            format!("release {two}"),
            format!("release {unknown}")
        ]
    );
    assert_eq!(
        releases(&ssh_docker),
        [
            format!("release {c}"),
            format!("release {two}"),
            format!("release {unknown}")
        ]
    );
}

/// MOD-131 M3 P44: a release of a run no verb named reaches all three sides.
#[tokio::test]
async fn release_of_an_unknown_run_reaches_all_three_sides() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let run = RunId::new();
    assert_eq!(targets.release(run).await, Ok(()));
    for side in [&docker, &ssh, &ssh_docker] {
        assert_eq!(releases(side), [format!("release {run}")], "{}", side.name);
    }
}

/// MOD-131 M3 P44: all three sides failing answer the docker side's error; one answering is
/// enough for its runs.
#[tokio::test]
async fn three_sides_failing_answer_the_docker_sides_error() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let run = RunId::new();
    docker.set_held(Err("docker cannot list".to_owned()));
    ssh.set_held(Err("ssh cannot list".to_owned()));
    ssh_docker.set_held(Err("ssh_docker cannot list".to_owned()));
    assert_eq!(targets.held().await, Err("docker cannot list".to_owned()));
    ssh_docker.set_held(Ok(vec![run]));
    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(releases(&ssh_docker), [format!("release {run}")]);
    assert!(releases(&docker).is_empty() && releases(&ssh).is_empty());
}

/// [`a_failing_side_warns_once_per_streak`]'s twin over three sides, run in a child of its own:
/// each side keeps a streak of its own, so the ssh_docker side's first failure warns while the
/// docker side's streak goes on at debug.
#[test]
fn each_side_warns_once_per_streak_of_its_own() {
    const NAME: &str = "target_kinds::each_side_warns_once_per_streak_of_its_own";
    if std::env::var_os(STREAK_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(STREAK_CHILD, "1")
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
        .block_on(three_sides_streak_case());
}

async fn three_sides_streak_case() {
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

    let (docker, ssh, ssh_docker, targets) = rig3();
    let run = RunId::new();
    ssh.set_held(Ok(vec![run]));
    docker.set_held(Err("cannot connect to the Docker daemon".to_owned()));

    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(logs.lines_at(" WARN ").len(), 1, "docker's first failure");

    ssh_docker.set_held(Err("the remote docker is down".to_owned()));
    assert_eq!(targets.held().await, Ok(vec![run]));
    let warns = logs.lines_at(" WARN ");
    assert_eq!(
        warns.len(),
        2,
        "ssh_docker's first failure warns: {warns:?}"
    );
    assert!(
        warns[1].contains("the remote docker is down") && warns[1].contains("ssh_docker"),
        "{warns:?}"
    );
    assert_eq!(logs.lines_at(" DEBUG ").len(), 1, "docker's streak goes on");

    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(logs.lines_at(" WARN ").len(), 2, "neither warns again");
    assert_eq!(logs.lines_at(" DEBUG ").len(), 3);

    ssh_docker.set_held(Ok(Vec::new()));
    assert_eq!(targets.held().await, Ok(vec![run]));
    ssh_docker.set_held(Err("the remote docker is down".to_owned()));
    assert_eq!(targets.held().await, Ok(vec![run]));
    assert_eq!(
        logs.lines_at(" WARN ").len(),
        3,
        "ssh_docker's failure after a success warns again"
    );
}

/// MOD-131 M3 review B-M1: a sweep that records a run on two sides (a remote login shared by an
/// ssh and an ssh_docker target) leaves its `session` with the side that opened it, asking no
/// other side and never answering the place's stale copy; a release reaches every side.
#[tokio::test]
async fn a_run_held_on_two_sides_keeps_the_opening_sides_session() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let run = RunId::new();
    assert_eq!(
        targets.open(&binding(TargetKind::SshDocker), run).await,
        Ok(())
    );
    ssh.set_held(Ok(vec![run]));
    ssh_docker.set_held(Ok(vec![run]));
    assert_eq!(targets.held().await, Ok(vec![run]));

    assert_eq!(
        described(targets.session(run, &place(Some(session("stale"))))).as_deref(),
        Some("ssh_docker")
    );
    assert_eq!(
        described(targets.session(run, &place(None))).as_deref(),
        Some("ssh_docker")
    );
    let sessions = |side: &Side| -> Vec<String> {
        side.calls()
            .into_iter()
            .filter(|call| call.starts_with("session "))
            .collect()
    };
    assert!(sessions(&ssh).is_empty(), "{:?}", ssh.calls());
    assert!(sessions(&docker).is_empty(), "{:?}", docker.calls());

    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(releases(&ssh), [format!("release {run}")]);
    assert_eq!(releases(&ssh_docker), [format!("release {run}")]);
    assert!(releases(&docker).is_empty(), "{:?}", docker.calls());
}

/// MOD-131 M3 review B-M1: a run no verb with a binding named yet (resumed after a restart) and
/// held on two sides answers the first of them with a session, never the place's copy.
#[tokio::test]
async fn a_run_only_held_on_two_sides_answers_a_holders_session() {
    let (docker, ssh, ssh_docker, targets) = rig3();
    let run = RunId::new();
    ssh.set_held(Ok(vec![run]));
    ssh_docker.set_held(Ok(vec![run]));
    assert_eq!(targets.held().await, Ok(vec![run]));

    assert_eq!(
        described(targets.session(run, &place(Some(session("stale"))))).as_deref(),
        Some("ssh")
    );
    assert!(
        !docker
            .calls()
            .iter()
            .any(|call| call.starts_with("session ")),
        "{:?}",
        docker.calls()
    );
    assert!(
        !ssh_docker
            .calls()
            .iter()
            .any(|call| call.starts_with("session ")),
        "{:?}",
        ssh_docker.calls()
    );
}
