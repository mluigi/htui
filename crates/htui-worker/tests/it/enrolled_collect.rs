//! MOD-47 M3 T7a: an enrolled run's branch comes back to the person's box through the run runtime.
//!
//! The worker's engine (box A, an enrolled box) claims and parks an enrolled run over a real
//! [EnrolledTargets](htui_orch::target::enrolled::EnrolledTargets): a clone of A's checkout in a
//! tempdir, a commit made in it where the agent would make it, and the branch's bundle uploaded
//! through a [MemStore] that is also the [CollectBundleAccess]. A second runtime (this box, the
//! person's, with its own checkout of the repo) then handles `Command::Collect`: it takes the run
//! over ([CollectBundleAccess::hand_over_collect]) and the unchanged driven pipeline collects. Every
//! case opens with [skip_without_git] and passes on a box without one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::Duration as Span;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, CollectState, EnrolWorkerRequest, EnrolmentTokenId, Executor,
    NewEnrolmentToken, NewRepo, OsFamily, RepoId, Run, RunId, RunMode, RunStatus,
    SnapshotCandidate, TargetBinding, TargetKind, Vcs,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CasOutcome, CollectBundleAccess, ReadStore as _, ServerStore as _, WriteStore as _,
};
use htui_orch::fake::{FakeIsolator, FakeOrchestrator, FakeVerifier, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::SCRUBBED_ENV;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::skip_without_git;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::enrolled::{EnrolledParts, enrolled_targets};
use htui_orch::target::ops::{
    CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, StagedCollect, TargetOps,
};
use htui_orch::target::seed::{PrepareRefusal, Seeded};
use htui_orch::{
    Command, CommandOutcome, DeadWalks, Engine, EngineParts, FirstCandidate, Isolator, RunSecrets,
    SessionKey,
};
use htui_store::Backend;
use htui_worker::{LiveChats, OrchReply, OrchRequest, Role, RunReply, RunRequest, RunRuntime};

use super::target_collect::{PATIENCE, TestSink, ungate};

/// The address a `Collect` request is answered at.
const ADDR: u64 = 17;

/// An engine over the world's store and fakes as the box `$box_id`, its targets `$targets`, bound to
/// `$engine` while `$body` is evaluated.
macro_rules! with_engine {
    ($world:expr, $box_id:expr, $targets:expr, |$engine:ident| $body:expr) => {{
        let orch = &$world.orch;
        let box_id: BoxId = $box_id;
        let targets: &dyn TargetOps = $targets;
        let graphs = orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
        let scrubber = MinimalScrubber::new([]);
        let secrets = RunSecrets::none();
        let dead_walks = DeadWalks::new();
        let app = orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = orch
            .store
            .box_profile(box_id)
            .await
            .expect("MemStore never fails a read")
            .expect("the box has a row");
        let $engine = Engine::new(EngineParts {
            store: &orch.store,
            graphs: &graphs,
            isolator: &orch.isolator,
            verifier: &orch.verifier,
            clock: &orch.clock,
            selector: &FirstCandidate,
            sink: orch,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id,
            owner: orch.owner(),
            dead_walks: &dead_walks,
            user: orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: Some(targets),
            components: None,
        })
        .with_runnable_kinds(TargetKind::ALL);
        $body
    }};
}

/// `git` in `dir`, location variables scrubbed, an empty home.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(dir).args(args);
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    let out = command
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

/// What the agent would leave in the clone: the real enrolled targets, with a commit made on the
/// run branch just before the branch is staged.
#[derive(Debug)]
struct Committing {
    inner: Arc<dyn TargetOps>,
    /// The worker's run root, which `target_dir` is relative to.
    root: PathBuf,
    files: Vec<(&'static str, &'static str)>,
    tips: Mutex<Vec<String>>,
}

impl Committing {
    fn commit(&self, req: &CollectRepo) {
        let clone = self.root.join(&req.target_dir);
        for (path, body) in &self.files {
            let file = clone.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            git(&clone, &["add", "--", path]);
        }
        git(
            &clone,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                "the agent's work",
            ],
        );
        let tip = git(&clone, &["rev-parse", "HEAD"]);
        self.tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tip);
    }

    fn tip(&self) -> String {
        self.tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .cloned()
            .expect("the run branch was staged")
    }
}

impl TargetOps for Committing {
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

    fn stage_collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        Box::pin(async move {
            self.commit(req);
            self.inner.stage_collect(binding, req).await
        })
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
        self.inner.held()
    }

    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place(binding, run, repos)
    }

    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place_held(binding, run, repos)
    }
}

/// An enrolled worker's box (A) and this box (B, the person's), each with its own checkout of one
/// repo, and `FEAT-3` ungated, its project on the enrolled target.
struct World {
    _root: tempfile::TempDir,
    orch: FakeOrchestrator,
    worker: BoxId,
    repo: RepoId,
    /// The worker's run root and its targets.
    a_root: PathBuf,
    a_targets: Arc<Committing>,
    /// The person's checkout.
    b_host: PathBuf,
    b_root: PathBuf,
}

impl World {
    async fn new(files: &[(&'static str, &'static str)]) -> Option<Self> {
        Self::build(files, true).await
    }

    /// [`Self::new`], over the item's own graph (`ungated` false): its gate parks the run.
    async fn build(files: &[(&'static str, &'static str)], ungated: bool) -> Option<Self> {
        skip_without_git!()?;
        let root = tempfile::tempdir().expect("a temporary directory");
        let (a_host, b_host) = (root.path().join("a-host"), root.path().join("b-host"));
        let (a_root, b_root) = (root.path().join("a-root"), root.path().join("b-root"));
        for dir in [&a_root, &b_root] {
            std::fs::create_dir_all(dir).expect("a directory");
        }
        repo_with_one_commit(&a_host);
        let clone = std::process::Command::new("git")
            .arg("clone")
            .arg("--quiet")
            .arg(&a_host)
            .arg(&b_host)
            .output()
            .expect("git runs");
        assert!(clone.status.success(), "clone: {clone:?}");

        let orch = FakeOrchestrator::demo();
        let store = &orch.store;
        store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        if ungated {
            ungate(store, ids::HTUI_FEAT_3).await;
        }
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));
        let repo = RepoId::new();
        store
            .create_repo(NewRepo {
                id: repo,
                project_id: ids::PROJECT_HTUI,
                name: "htui".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");

        let token_hash = "a".repeat(64);
        store
            .create_enrolment_token(NewEnrolmentToken {
                id: EnrolmentTokenId::new(),
                token_hash: token_hash.clone(),
                label: "enrolled collect".to_owned(),
                expires_at: orch.clock.now() + Span::hours(1),
                created_by: orch.user(),
            })
            .await
            .expect("the token is new");
        let worker = store
            .redeem_enrolment_token(EnrolWorkerRequest {
                token_hash,
                worker_key_hash: "b".repeat(64),
                hostname: "enrolled-box".to_owned(),
                os_family: OsFamily::Linux,
                os_version: "24.04".to_owned(),
                arch: "x86_64".to_owned(),
                cpu: "x86_64".to_owned(),
                ram_mb: Some(16_384),
                gpu_present: false,
                gpu_vendor: None,
                htui_version: "0.2.0".to_owned(),
                target_name: None,
                machine_fingerprint: None,
            })
            .await
            .expect("the token redeems");
        assert!(
            store.set_target_probed(worker.target_id, orch.clock.now()),
            "the target exists"
        );
        // Its tags and agents are this box's, so an item startable here passes there.
        let here = store
            .boxes()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|record| record.row.id == orch.box_id())
            .expect("this box is the user's")
            .row;
        let mut tags: Vec<String> = here.declared_tags.clone();
        tags.extend(here.probed_tags.iter().cloned());
        tags.sort_unstable();
        tags.dedup();
        let edited = store
            .edit_box(
                worker.box_id,
                0,
                BoxEdit {
                    declared_tags: Some(tags),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect("the worker's box accepts the edit");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
        for row in store
            .agent_boxes(orch.box_id())
            .await
            .expect("MemStore never fails a read")
        {
            store
                .upsert_agent_box(&htui_core::model::AgentBox {
                    box_id: worker.box_id,
                    ..row
                })
                .await
                .expect("the worker's box takes the row");
        }
        let project = store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read")
            .expect("htui is there");
        let set = store
            .set_project_target(
                ids::PROJECT_HTUI,
                project.updated_at,
                Some(worker.target_id),
            )
            .await
            .expect("the project's version is current");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");

        let a_targets = Arc::new(Committing {
            inner: Self::targets(&orch, worker.box_id, repo, &a_host, &a_root),
            root: a_root.clone(),
            files: files.to_vec(),
            tips: Mutex::new(Vec::new()),
        });
        Some(Self {
            _root: root,
            orch,
            worker: worker.box_id,
            repo,
            a_root,
            a_targets,
            b_host,
            b_root,
        })
    }

    /// The enrolled targets of `box_id`, over its checkout and run root, uploading through the
    /// world's store.
    fn targets(
        orch: &FakeOrchestrator,
        box_id: BoxId,
        repo: RepoId,
        checkout: &Path,
        run_root: &Path,
    ) -> Arc<dyn TargetOps> {
        enrolled_targets(EnrolledParts {
            box_id,
            server_id: "test".to_owned(),
            checkouts: [(repo, checkout.to_path_buf())].into(),
            run_root: run_root.to_path_buf(),
            tools: None,
            bundles: Some(Arc::new(orch.store.clone()) as Arc<dyn CollectBundleAccess>),
            bundle_cap: htui_core::model::ENROLLED_BUNDLE_CAP,
            owner: orch.owner(),
        })
    }

    /// The person's box's targets: the checkout it collects into.
    fn b_targets(&self) -> Arc<dyn TargetOps> {
        Self::targets(
            &self.orch,
            self.orch.box_id(),
            self.repo,
            &self.b_host,
            &self.b_root,
        )
    }

    /// `FEAT-3` enqueued on the enrolled target by this box, claimed by the worker and parked at
    /// `collect`.
    async fn parked(&self) -> RunId {
        let run = with_engine!(self, self.orch.box_id(), &*self.a_targets, |engine| {
            Box::pin(engine.enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None))
                .await
                .expect("the enrolled target is runnable")
        });
        let outcome = with_engine!(self, self.worker, &*self.a_targets, |engine| {
            Box::pin(engine.claim(run))
                .await
                .expect("the worker claims the run")
        });
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
        let row = self.run(run).await;
        assert_eq!(
            row.executing_box_id,
            Some(self.worker),
            "the worker holds it"
        );
        assert!(self.meta(run).await, "the branch was staged");
        run
    }

    async fn run(&self, run: RunId) -> Run {
        self.orch.run(run).await
    }

    /// Whether the run's bundle rows are there.
    async fn meta(&self, run: RunId) -> bool {
        self.orch
            .store
            .meta(run, self.repo)
            .await
            .expect("MemStore never fails a read")
            .is_some()
    }

    async fn states(&self, run: RunId) -> Vec<CollectState> {
        self.orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|row| row.state)
            .collect()
    }

    async fn executor(&self, executor: Executor) {
        let version = self
            .orch
            .store
            .boxes()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|record| record.row.id == ids::BOX)
            .expect("this box is the user's")
            .row
            .edit_version;
        let edited = self
            .orch
            .store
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

    fn host(&self) -> Backend {
        Backend::memory(self.orch.store.clone())
    }

    /// A runtime of `role` over the fakes and `targets`, its ticker an hour.
    fn runtime(&self, role: Role, targets: Arc<dyn TargetOps>) -> RunRuntime<Backend, TestSink> {
        RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        )
        .with_targets(targets)
        .with_clock(Arc::new(self.orch.clock.clone()))
        .with_sweep_every(Duration::from_secs(3600))
        .with_role(role)
    }

    /// `Collect` of `run`, served by `runtime` and settled: the command's one answer.
    async fn collect(&self, runtime: &mut RunRuntime<Backend, TestSink>, run: RunId) -> RunReply {
        let sink = TestSink::default();
        let request = RunRequest::Orch(OrchRequest::Command(Command::Collect {
            run,
            consents: Vec::new(),
        }));
        let _ = runtime
            .serve_request(&self.host(), &sink, ADDR, request, &LiveChats::default())
            .await;
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
        let answers: Vec<RunReply> = sink
            .0
            .lock()
            .expect("the sink")
            .iter()
            .filter(|(to, _)| *to == ADDR)
            .map(|(_, reply)| reply.clone())
            .collect();
        let [answer] = &answers[..] else {
            panic!("one answer: {answers:?}");
        };
        answer.clone()
    }

    async fn poll(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.poll_commands_with(&self.host(), &TestSink::default(), LiveChats::default());
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
    }

    async fn sweep(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.sweep_with(&self.host(), &TestSink::default());
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
    }

    /// The tips of the person's checkout's `htui/` branches.
    fn local_tips(&self) -> Vec<String> {
        git(
            &self.b_host,
            &["for-each-ref", "--format=%(objectname)", "refs/heads/htui/"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    /// The directories of the worker's run root's `htui-runs` that still exist.
    fn clones(&self) -> usize {
        std::fs::read_dir(self.a_root.join("htui-runs")).map_or(0, |entries| {
            entries
                .filter(|entry| {
                    entry.as_ref().is_ok_and(|entry| {
                        std::fs::read_dir(entry.path()).is_ok_and(|mut dir| dir.next().is_some())
                    })
                })
                .count()
        })
    }
}

fn requested(answer: &RunReply, run: RunId) -> bool {
    matches!(
        answer,
        RunReply::Orch(OrchReply::Done(outcome))
            if matches!(**outcome, CommandOutcome::CollectRequested { run: id } if id == run)
    )
}

/// D3: the person's `Collect` takes the parked enrolled run over and collects it in the same
/// task: the branch lands in the person's checkout at the run's tip, the run ends `done`, the
/// bundle rows go, and the worker's sweep removes its clone.
#[tokio::test]
async fn a_collect_takes_an_enrolled_run_over_and_lands_its_branch() {
    let Some(world) = World::new(&[("agent.txt", "work\n")]).await else {
        return;
    };
    let run = world.parked().await;
    assert_eq!(
        world.local_tips(),
        Vec::<String>::new(),
        "nothing landed yet"
    );
    assert_eq!(world.clones(), 1, "the worker's clone exists");

    let mut person = world.runtime(Role::Tui, world.b_targets());
    let answer = world.collect(&mut person, run).await;

    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(world.local_tips(), [world.a_targets.tip()]);
    let row = world.run(run).await;
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(
        row.executing_box_id,
        Some(ids::BOX),
        "the person's box took it over"
    );
    assert_eq!(world.states(run).await, [CollectState::Collected]);
    assert!(!world.meta(run).await, "the bundle rows are dropped");

    // The worker's own sweep (this process now serves the worker's box).
    world.executor(Executor::Worker).await;
    let mut worker = world.runtime(
        Role::Worker,
        Arc::clone(&world.a_targets) as Arc<dyn TargetOps>,
    );
    world.sweep(&mut worker).await;
    assert_eq!(
        world.clones(),
        0,
        "the worker's clone is removed once the run is done"
    );
}

/// D3: a host-executing path needs consent; a collect without it leaves the rows `requested`,
/// the bundle kept and the run parked, with nothing in the person's checkout.
#[tokio::test]
async fn a_collect_without_consent_keeps_the_rows_and_the_bundle() {
    let Some(world) = World::new(&[(".claude/settings.json", "{}\n")]).await else {
        return;
    };
    let run = world.parked().await;

    let mut person = world.runtime(Role::Tui, world.b_targets());
    let answer = world.collect(&mut person, run).await;

    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(world.states(run).await, [CollectState::NeedsConsent]);
    assert_eq!(world.run(run).await.status, RunStatus::AwaitingApproval);
    assert!(world.meta(run).await, "the bundle is kept");
    assert_eq!(world.local_tips(), Vec::<String>::new(), "nothing landed");
}

/// A `Collect` served by a runtime that does not execute its box never hands over, and the
/// worker's own poll does not settle the run: no `requested` row exists before a hand-over.
#[tokio::test]
async fn a_collect_from_a_box_that_does_not_execute_never_hands_over() {
    let Some(world) = World::new(&[("agent.txt", "work\n")]).await else {
        return;
    };
    let run = world.parked().await;
    world.executor(Executor::Worker).await;

    let mut person = world.runtime(Role::Tui, world.b_targets());
    let _ = world.collect(&mut person, run).await;
    let row = world.run(run).await;
    assert_eq!(row.executing_box_id, Some(world.worker), "no hand-over");
    assert_eq!(row.status, RunStatus::AwaitingApproval);

    let mut worker = world.runtime(
        Role::Worker,
        Arc::clone(&world.a_targets) as Arc<dyn TargetOps>,
    );
    world.poll(&mut worker).await;
    let row = world.run(run).await;
    assert_eq!(
        row.status,
        RunStatus::AwaitingApproval,
        "the worker's poll settles nothing"
    );
    assert_eq!(row.executing_box_id, Some(world.worker));
    assert!(world.meta(run).await, "the bundle is kept");
    assert_eq!(world.local_tips(), Vec::<String>::new());
}

/// F2: a run parked at a phase gate, not at its `collect` stage, is not handed over by a
/// `Collect` that is stale or early: the store refuses the hand-over, the engine refuses the
/// collect, and the worker still holds the run.
#[tokio::test]
async fn a_collect_on_a_gate_parked_enrolled_run_hands_nothing_over() {
    let Some(world) = World::build(&[("agent.txt", "work\n")], false).await else {
        return;
    };
    let run = with_engine!(world, world.orch.box_id(), &*world.a_targets, |engine| {
        Box::pin(engine.enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None))
            .await
            .expect("the enrolled target is runnable")
    });
    let outcome = with_engine!(world, world.worker, &*world.a_targets, |engine| {
        Box::pin(engine.claim(run))
            .await
            .expect("the worker claims the run")
    });
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    let before = world.run(run).await;
    assert_eq!(before.executing_box_id, Some(world.worker));
    assert!(
        !world.meta(run).await,
        "nothing is staged before the collect stage"
    );

    let mut person = world.runtime(Role::Tui, world.b_targets());
    let answer = world.collect(&mut person, run).await;
    assert!(!requested(&answer, run), "{answer:?}");

    let row = world.run(run).await;
    assert_eq!(row.executing_box_id, Some(world.worker), "no hand-over");
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert!(
        world
            .states(run)
            .await
            .iter()
            .all(|state| *state == CollectState::Prepared)
    );
}
