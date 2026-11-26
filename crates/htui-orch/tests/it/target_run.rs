//! MOD-132 M2 T6: a driven run end to end over the stand-in target and real `git`.
//!
//! The engine runs over [`FakeOrchestrator::driven`]'s store with [`ChannelTargets`] over a
//! [`StandInChannel`] as its target operations and the production [`GixIsolator`] for its walk
//! and its landing. The graph's steps commit nothing: a driven run's agent steps do not run in
//! the target's clone in M2 (decision B), so each case commits into the clone itself, through
//! the stand-in, where a transport's step would.
//!
//! Every case opens with [`skip_without_git`] and passes on a box without a usable `git`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use htui_agent::target_channel::{
    ExecOutput, ExecSpec, STAND_IN_MARKER, StandInChannel, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    COLLECT_KEY, COLLECT_POSITION, CollectConsent, CollectState, Gate, IntegrateMode,
    IntegrationState, Isolation, ItemId, ItemPatch, NewRepo, NewStepGraph, PREPARE_KEY,
    PREPARE_POSITION, PhaseId, RepoBoxPath, RepoId, RunCollect, RunId, RunStatus, RunStepCommit,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome, EngineError, run_waits_at_a_gate};
use htui_orch::engine::target::{CollectReport, collected_local, waiting_to_collect};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::ops::{ChannelTargets, run_branch, target_dir};
use htui_orch::target::seed::PUSH_REFUSED;
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

#[cfg(unix)]
use crate::write_executable::write_executable;

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3` (P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo, as notes and sentences show it.
const REPO_NAME: &str = "core";

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and the stand-in's [`ChannelTargets`], bound to `$engine` while `$body` is evaluated
/// (`run_branch`'s `with_engine`, with `targets` lent).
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
            targets: Some(&fix.targets),
            components: None,
        });
        $body
    }};
}

/// One repository `core` (primary, with a bare remote), this box's checkout of it, the
/// stand-in's home, and `FEAT-3` ungated in `worktree` isolation.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The bare remote `core` names.
    remote: PathBuf,
    /// The stand-in's home: its run root.
    home: PathBuf,
    /// Whether the stand-in answers; a case clears it to make the target unreachable.
    reachable: Arc<AtomicBool>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: ChannelTargets,
    git: Cli,
}

impl Fixture {
    async fn new(git: &Cli, mode: IntegrateMode) -> Self {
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
        let home = root.join("target-home");
        let scratch = root.join("scratch");
        for made in [&home, &scratch] {
            std::fs::create_dir_all(made).expect("a directory");
        }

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
        set_mode(&orch.store, core, mode).await;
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
        let reachable = Arc::new(AtomicBool::new(true));
        let answers = Arc::clone(&reachable);
        let stand_in = home.clone();
        let run_root = home.clone();
        let targets = ChannelTargets::new(
            Box::new(move |_, _| {
                let channel = StandInChannel::new(&stand_in);
                let channel = if answers.load(Ordering::SeqCst) {
                    channel
                } else {
                    channel.unreachable()
                };
                Ok(Arc::new(channel) as Arc<dyn TargetChannel>)
            }),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
            move |_| run_root.clone(),
        );
        Self {
            orch,
            dir,
            core,
            path,
            head,
            remote,
            home,
            reachable,
            isolator,
            verifier,
            targets,
            git: git.clone(),
        }
    }

    /// `FEAT-3` enqueued on the driven target and claimed through the stand-in: prepare seeds
    /// the clone, the graph walks, and the run parks at `collect`.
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
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
        let row = self.orch.run(run).await;
        assert!(row.is_driven(), "{row:?}");
        run
    }

    /// `Command::Collect` with `consents`, then the driving box's collect (this box drives).
    async fn collect(&self, run: RunId, consents: Vec<(RepoId, CollectConsent)>) -> CollectReport {
        let outcome = with_engine!(self, |engine| engine
            .dispatch(Command::Collect { run, consents })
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

    /// The clone's directory, relative to the stand-in's home (P4).
    fn dir(&self, run: RunId) -> String {
        target_dir(run, self.core)
    }

    /// The clone's absolute path on this box.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.home.join(self.dir(run))
    }

    /// `git -C <clone> <args>` on the target, through the stand-in, as a transport's step runs
    /// it.
    async fn on_target(&self, run: RunId, args: &[&str]) -> ExecOutput {
        let mut argv = vec!["git".to_owned(), "-C".to_owned(), self.dir(run)];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        StandInChannel::new(&self.home)
            .exec(&ExecSpec {
                verb: "test step",
                argv,
                stdin: StdinFrom::Null,
                stdout: StdoutTo::Tail,
                timeout: Duration::from_secs(60),
            })
            .await
            .expect("the stand-in runs git")
    }

    /// [`Self::on_target`], which must exit 0: its stdout, trimmed.
    async fn on_target_ok(&self, run: RunId, args: &[&str]) -> String {
        let out = self.on_target(run, args).await;
        assert!(out.ok(), "git {args:?} on the target: {out:?}");
        out.stdout.trim().to_owned()
    }

    /// Commits `files` on the clone's run branch on the target, where a transport's step would
    /// (decision B), and returns the new tip.
    async fn commit_in_clone(&self, run: RunId, files: &[(&str, &str)], message: &str) -> String {
        let clone = self.clone_dir(run);
        for (path, body) in files {
            let file = clone.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            self.on_target_ok(run, &["add", "--", path]).await;
        }
        self.on_target_ok(
            run,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "-m",
                message,
            ],
        )
        .await;
        self.on_target_ok(run, &["rev-parse", "HEAD"]).await
    }

    /// The run's `run_collect` rows.
    async fn collects(&self, run: RunId) -> Vec<RunCollect> {
        self.orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read")
    }

    /// The run's only `run_collect` row, `core`'s.
    async fn collect_row(&self, run: RunId) -> RunCollect {
        let rows = self.collects(run).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].repo_id, self.core);
        rows.into_iter().next().expect("one row")
    }

    /// `FEAT-3`'s note bodies.
    async fn notes(&self) -> Vec<String> {
        self.orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .collect()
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
    assert!(
        matches!(outcome, htui_core::store::CasOutcome::Applied(_)),
        "{outcome:?}"
    );
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`run_branch`'s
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
            name: format!("{}-target-run-{id}", row.key),
            description: "a target_run case's edit of the live graph".to_owned(),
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
                reason: "a target_run case's edit of the live graph".to_owned(),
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

/// The happy path on a `push` repo: prepare seeds a push-disabled clone whose origin is the
/// remote and records its base; the run parks at collect; the test commits in the clone and
/// `Command::Collect` brings it home onto `htui/item/FEAT-3`; the run is `done` and the
/// integration lands the tip on the bare remote's `main`.
#[tokio::test]
async fn target_run_a_push_run_is_prepared_collected_and_landed() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Push).await;
    let (child, _) = fix.orch.driven().await;

    let run = fix.start().await;

    // Prepare: the clone is seeded on the target at this box's `main`, on the run branch.
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    assert_eq!(
        fix.on_target_ok(run, &["symbolic-ref", "HEAD"]).await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        fix.on_target_ok(run, &["rev-parse", "HEAD"]).await,
        fix.head
    );
    assert_eq!(
        fix.on_target_ok(run, &["config", "--get", "htui.seededBase"])
            .await,
        fix.head
    );
    // Its origin is the remote, and a push from it fails.
    assert_eq!(
        fix.on_target_ok(run, &["remote", "get-url", "origin"])
            .await,
        fix.remote.to_string_lossy()
    );
    assert_eq!(
        fix.on_target_ok(run, &["remote", "get-url", "--push", "origin"])
            .await,
        PUSH_REFUSED
    );
    let push = fix
        .on_target(
            run,
            &["push", "--quiet", "origin", "HEAD:refs/heads/escape"],
        )
        .await;
    assert!(!push.ok(), "a push from the clone fails: {push:?}");
    assert_eq!(
        git_out(&git, &fix.remote, &["for-each-ref", "--format=%(refname)"]).await,
        "refs/heads/main",
        "nothing reached the remote from the clone"
    );
    // The base is recorded, and the clone is the target box's checkout of the repo (D3).
    let row = fix.collect_row(run).await;
    assert_eq!(
        (
            row.state,
            row.base.as_str(),
            row.target_dir.as_str(),
            row.run_branch.as_str(),
            row.local_branch.as_str(),
        ),
        (
            CollectState::Waiting,
            fix.head.as_str(),
            fix.dir(run).as_str(),
            run_branch(run).as_str(),
            LOCAL_BRANCH,
        )
    );
    let paths = fix
        .orch
        .store
        .repo_box_paths(fix.core)
        .await
        .expect("MemStore never fails a read");
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == child && Path::new(&path.local_path) == fix.clone_dir(run)),
        "{paths:?}"
    );

    // Parked at collect, with nothing moved on this box yet.
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );
    // MOD-132 M3 R1: the park waits on a person's collect, never `u`'s resume.
    let unblock = with_engine!(&fix, |engine| engine.unblock_case(ids::HTUI_FEAT_3).await);
    assert!(
        matches!(&unblock, Err(EngineError::NotBlocked { why, .. }) if *why == run_waits_at_a_gate(run)),
        "{unblock:?}"
    );
    assert!(
        fix.notes().await.contains(&waiting_to_collect(
            &[REPO_NAME.to_owned()],
            "driven docker"
        )),
        "{:?}",
        fix.notes().await
    );
    assert_eq!(fix.local(LOCAL_BRANCH).await, None);

    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(
        report
            .repos
            .iter()
            .map(|row| (row.state, row.tip.clone()))
            .collect::<Vec<_>>(),
        [(CollectState::Collected, Some(tip.clone()))]
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::Done))
    );

    // Home on this box, the primary untouched.
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip.clone()));
    assert_eq!(
        git_out(&git, &fix.path, &["rev-parse", "refs/heads/main"]).await,
        fix.head
    );
    assert_eq!(
        git_out(&git, &fix.path, &["status", "--porcelain"]).await,
        ""
    );

    // Landed: the remote's `main` is the tip, and the record says so.
    assert_eq!(
        git_out(&git, &fix.remote, &["rev-parse", "refs/heads/main"]).await,
        tip
    );
    let records = fix
        .orch
        .store
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| (record.repo_id, record.state, record.landed_hash.clone()))
            .collect::<Vec<_>>(),
        [(fix.core, IntegrationState::Landed, Some(tip))]
    );
}

/// A `local` repo: the branch comes home, no integration record is written, and the note says
/// merging it is the person's step.
#[tokio::test]
async fn target_run_a_local_repo_comes_home_and_is_left_to_merge() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Local).await;
    let run = fix.start().await;
    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;

    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    assert!(
        fix.orch
            .store
            .integrations(run)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "a `local` repo writes no integration record"
    );
    assert_eq!(
        git_out(&git, &fix.remote, &["rev-parse", "refs/heads/main"]).await,
        fix.head,
        "nothing was pushed"
    );
    assert_eq!(
        git_out(&git, &fix.path, &["rev-parse", "refs/heads/main"]).await,
        fix.head,
        "nothing was merged"
    );
    let notes = fix.notes().await;
    assert!(
        notes.contains(&collected_local(REPO_NAME, LOCAL_BRANCH)),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|note| note.ends_with("merge it when you are ready")),
        "{notes:?}"
    );
}

/// A change under `.claude/` is `needs_consent` with the path listed, and nothing moves; a
/// collect with the listed consent completes it.
#[tokio::test]
async fn target_run_a_config_path_waits_for_consent() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Local).await;
    let run = fix.start().await;
    let tip = fix
        .commit_in_clone(
            run,
            &[(".claude/settings.json", "{}\n"), ("feature.txt", "work\n")],
            "settings",
        )
        .await;

    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval, "{report:?}");
    let row = fix.collect_row(run).await;
    assert_eq!(
        (
            row.state,
            row.tip.as_deref(),
            row.rewritten_from.as_deref(),
            row.config_paths.clone(),
        ),
        (
            CollectState::NeedsConsent,
            Some(tip.as_str()),
            None,
            vec![".claude/settings.json".to_owned()],
        )
    );
    assert_eq!(fix.local(LOCAL_BRANCH).await, None, "nothing moved");
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    let report = fix
        .collect(
            run,
            vec![(
                fix.core,
                CollectConsent {
                    tip: tip.clone(),
                    from: None,
                    force: false,
                    config_paths: row.config_paths,
                },
            )],
        )
        .await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
}

/// MOD-132 M3 P1: a host-executing path over an existing local `htui/item/FEAT-3` (no rewrite)
/// is `needs_consent` with the branch's tip as `local_tip`. A consent that leaves the local tip
/// out is not the one asked for; the one [`CollectConsent::asked`] builds from the row completes
/// the collect, and the branch moves.
#[tokio::test]
async fn target_run_a_config_path_over_an_existing_branch_is_consented_from_its_row() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Local).await;
    git_out(
        &git,
        &fix.path,
        &[
            "update-ref",
            &format!("refs/heads/{LOCAL_BRANCH}"),
            &fix.head,
        ],
    )
    .await;

    let run = fix.start().await;
    let tip = fix
        .commit_in_clone(run, &[(".claude/settings.json", "{}\n")], "settings")
        .await;
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval, "{report:?}");
    let row = fix.collect_row(run).await;
    assert_eq!(
        (
            row.state,
            row.tip.as_deref(),
            row.rewritten_from.as_deref(),
            row.local_tip.as_deref(),
            row.config_paths.clone(),
        ),
        (
            CollectState::NeedsConsent,
            Some(tip.as_str()),
            None,
            Some(fix.head.as_str()),
            vec![".claude/settings.json".to_owned()],
        )
    );

    let asked = CollectConsent::asked(&row).expect("a needs_consent row asks a consent");
    let without_local = CollectConsent {
        from: None,
        ..asked.clone()
    };
    let report = fix.collect(run, vec![(fix.core, without_local)]).await;
    assert_eq!(
        report.rest.run,
        RunStatus::AwaitingApproval,
        "a consent over no branch does not answer: {report:?}"
    );
    assert_eq!(
        fix.local(LOCAL_BRANCH).await.as_deref(),
        Some(fix.head.as_str()),
        "nothing moved"
    );

    let row = fix.collect_row(run).await;
    assert_eq!(CollectConsent::asked(&row), Some(asked.clone()));
    let report = fix.collect(run, vec![(fix.core, asked)]).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip), "the branch moved");
}

/// An existing local `htui/item/FEAT-3` that is not an ancestor of the tip is `needs_consent`
/// with `rewritten_from`; a consent with `force` completes the collect over it.
#[tokio::test]
async fn target_run_a_rewritten_branch_needs_a_forced_consent() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Local).await;
    // A side commit on this box's `htui/item/FEAT-3`, off `main`: never an ancestor of the
    // clone's work.
    let tree = git_out(&git, &fix.path, &["rev-parse", "HEAD^{tree}"]).await;
    let side = git_out(
        &git,
        &fix.path,
        &[
            "-c",
            "user.name=Person",
            "-c",
            "user.email=person@localhost",
            "commit-tree",
            &tree,
            "-p",
            &fix.head,
            "-m",
            "a person's own commit",
        ],
    )
    .await;
    git_out(
        &git,
        &fix.path,
        &["update-ref", &format!("refs/heads/{LOCAL_BRANCH}"), &side],
    )
    .await;

    let run = fix.start().await;
    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval, "{report:?}");
    let row = fix.collect_row(run).await;
    assert_eq!(
        (
            row.state,
            row.tip.as_deref(),
            row.rewritten_from.as_deref(),
            row.config_paths.is_empty(),
        ),
        (
            CollectState::NeedsConsent,
            Some(tip.as_str()),
            Some(side.as_str()),
            true,
        )
    );
    assert_eq!(
        fix.local(LOCAL_BRANCH).await,
        Some(side.clone()),
        "the person's branch is left where it was"
    );

    let report = fix
        .collect(
            run,
            vec![(
                fix.core,
                CollectConsent {
                    tip: tip.clone(),
                    from: Some(side),
                    force: true,
                    config_paths: Vec::new(),
                },
            )],
        )
        .await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
}

/// A hostile target (M1's sentinel fixture: a `~/.gitconfig` in the stand-in's home with hooks
/// and a credential helper, then a clone whose config carries hooks, `core.fsmonitor`,
/// `uploadpack.packObjectsHook` and an `[include]`): each drops a sentinel only when
/// [`STAND_IN_MARKER`] is unset. They fire on the target, and never on this box through prepare,
/// collect and landing.
#[cfg(unix)]
#[tokio::test]
async fn target_run_a_hostile_clone_never_runs_on_this_box() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Push).await;
    let root = fix.dir.path();
    let sentinel = root.join("sentinel");
    std::fs::create_dir_all(&sentinel).expect("the sentinel directory");
    let tools = root.join("hostile");
    let hooks = tools.join("hooks");
    std::fs::create_dir_all(&hooks).expect("the hooks directory");
    let script = |name: &str| {
        format!(
            "#!/bin/sh\nif [ -n \"${STAND_IN_MARKER}\" ]; then\n  touch '{dir}/on-target-{name}'\nelse\n  touch '{dir}/{name}'\nfi\nexit 0\n",
            dir = sentinel.display(),
        )
    };
    for hook in [
        "post-checkout",
        "pre-push",
        "pre-commit",
        "post-commit",
        "reference-transaction",
        "post-index-change",
        "pre-auto-gc",
    ] {
        write_executable(&hooks.join(hook), script(hook));
    }
    let fsmonitor = tools.join("fsmonitor");
    write_executable(&fsmonitor, script("fsmonitor"));
    let pack_hook = tools.join("pack-objects-hook");
    write_executable(&pack_hook, script("pack-objects-hook"));
    let included = tools.join("included.config");
    std::fs::write(
        &included,
        format!("[core]\n\tfsmonitor = {}\n", fsmonitor.display()),
    )
    .expect("the included config");
    // Before prepare: the target's own global config.
    std::fs::write(
        fix.home.join(".gitconfig"),
        format!(
            "[core]\n\thooksPath = {}\n[credential]\n\thelper = !touch '{}/credential-helper'\n",
            hooks.display(),
            sentinel.display()
        ),
    )
    .expect("the hostile gitconfig");

    let run = fix.start().await;
    assert!(
        sentinel.join("on-target-post-checkout").exists(),
        "the fixture is live: the target ran its own hook at prepare"
    );

    // After prepare: the clone's config turns hostile too.
    let config = fix.clone_dir(run).join(".git/config");
    let mut text = std::fs::read_to_string(&config).expect("the clone's config");
    text.push_str(&format!(
        "[core]\n\thooksPath = {}\n[uploadpack]\n\tpackObjectsHook = {}\n[include]\n\tpath = {}\n",
        hooks.display(),
        pack_hook.display(),
        included.display(),
    ));
    std::fs::write(&config, text).expect("the hostile config");

    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;
    assert!(
        sentinel.join("on-target-fsmonitor").exists(),
        "the fixture is live: the target ran the clone's fsmonitor"
    );
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip.clone()));
    assert_eq!(
        git_out(&git, &fix.remote, &["rev-parse", "refs/heads/main"]).await,
        tip,
        "landed"
    );

    let fired: Vec<String> = std::fs::read_dir(&sentinel)
        .expect("the sentinel directory reads")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| !name.starts_with("on-target-"))
        .collect();
    assert!(fired.is_empty(), "this box ran target code: {fired:?}");
}

/// An unreachable stand-in at collect: the row is `refused` with the channel's sentence and the
/// run stays parked; reachable again, the retry collects.
#[tokio::test]
async fn target_run_an_unreachable_target_is_refused_then_retried() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Local).await;
    let run = fix.start().await;
    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;

    fix.reachable.store(false, Ordering::SeqCst);
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval, "{report:?}");
    let row = fix.collect_row(run).await;
    assert_eq!(row.state, CollectState::Refused);
    let refusal = row.refusal.expect("a refused row has its reason");
    let unreachable = format!(
        "{} is unreachable: ",
        StandInChannel::new(&fix.home).describe()
    );
    assert!(
        refusal.starts_with(&unreachable),
        "the channel's sentence: {refusal}"
    );
    let notes = fix.notes().await;
    assert!(
        notes.iter().any(|note| note.ends_with(&refusal)),
        "the item is told why: {notes:?}"
    );
    assert_eq!(fix.local(LOCAL_BRANCH).await, None);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    fix.reachable.store(true, Ordering::SeqCst);
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
}

/// MOD-132 M2 R1 F1: a driven run's walk works on this box's checkout (decision B), so a commit
/// a walk step records is never on the collected branch. Here the step's commit is made on the
/// checkout's `main` and recorded on a `done` step row while the run waits at collect. The
/// landing hands over the collect's tip alone, so the production isolator lands it rather than
/// refusing the walk's commit as `not_on_target`.
#[tokio::test]
async fn target_run_a_walk_commit_off_the_collected_branch_is_not_landed() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::Push).await;
    let run = fix.start().await;

    std::fs::write(fix.path.join("walk.txt"), "the walk's work\n").expect("the file is written");
    git_out(&git, &fix.path, &["add", "--", "walk.txt"]).await;
    git_out(
        &git,
        &fix.path,
        &[
            "-c",
            "user.name=Walk",
            "-c",
            "user.email=walk@localhost",
            "commit",
            "--quiet",
            "--no-verify",
            "-m",
            "the walk's work",
        ],
    )
    .await;
    let walked = git_out(&git, &fix.path, &["rev-parse", "HEAD"]).await;
    let step = fix
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.role == StepRole::Step && step.status == StepStatus::Done)
        .expect("the walk has a done step");
    fix.orch
        .store
        .record_commits(
            StepFence::Unleased,
            step.id,
            &[RunStepCommit {
                run_step_id: step.id,
                repo_id: fix.core,
                before_hash: fix.head.clone(),
                after_hash: Some(walked.clone()),
            }],
        )
        .await
        .expect("the parked run holds no lease");

    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip.clone()));

    let records = fix
        .orch
        .store
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| (
                record.state,
                record.landed_hash.clone(),
                record.refusal.clone()
            ))
            .collect::<Vec<_>>(),
        [(IntegrationState::Landed, Some(tip.clone()), None)]
    );
    assert_eq!(
        git_out(&git, &fix.remote, &["rev-parse", "refs/heads/main"]).await,
        tip,
        "the collected tip landed, not the walk's commit"
    );
}

/// MOD-132 M2 R1 F4: a driven `pull_request` run's walk makes no run branch on this box: the
/// local `htui/item/FEAT-3` is the collect's to create (P4). The collect creates it at the
/// tip, and the landing pushes it to the remote under the same name.
#[tokio::test]
async fn target_run_a_pull_request_repo_is_collected_onto_a_new_branch_and_pushed() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, IntegrateMode::PullRequest).await;
    let run = fix.start().await;
    assert_eq!(
        fix.local(LOCAL_BRANCH).await,
        None,
        "the walk made no run branch on this box"
    );

    let tip = fix
        .commit_in_clone(run, &[("feature.txt", "the work\n")], "the work")
        .await;
    let report = fix.collect(run, Vec::new()).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.collect_row(run).await.rewritten_from, None);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip.clone()));
    assert_eq!(
        git_out(&git, &fix.path, &["rev-parse", "refs/heads/main"]).await,
        fix.head,
        "the primary is untouched"
    );

    assert_eq!(
        git_out(
            &git,
            &fix.remote,
            &["rev-parse", &format!("refs/heads/{LOCAL_BRANCH}")]
        )
        .await,
        tip,
        "the landing pushed the collected branch"
    );
    assert_eq!(
        git_out(&git, &fix.remote, &["rev-parse", "refs/heads/main"]).await,
        fix.head,
        "a pull request never pushes the target branch"
    );
    let records = fix
        .orch
        .store
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| (
                record.mode,
                record.landed_hash.clone(),
                record.refusal.clone()
            ))
            .collect::<Vec<_>>(),
        [(IntegrateMode::PullRequest, Some(tip), None)]
    );
}
