//! MOD-44 M2 T8: a driven run's steps work in its clone on the target (plan P26, P26b, P28, P30).
//!
//! The engine runs over [`FakeOrchestrator::driven`]'s store with [`ChannelTargets`] over a
//! [`StandInChannel`] as its target operations, so every driven run is placed: its trees are
//! [`ChannelIsolator`](htui_orch::target::isolate::ChannelIsolator)'s, in the clone under the
//! stand-in's home. This box's [`GixIsolator`] is the engine's own, and no driven step may touch
//! it. The agent is [`Committing`]: before the scripted session plays, it writes one file per
//! session in every repository under `spec.cwd` and commits it there, as an agent would.
//!
//! Every case opens with [`skip_without_git`] and passes on a box without a usable `git`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use htui_agent::driver::{AgentDriver, AgentSession, DriverCaps, DriverFuture, SessionSpec};
use htui_agent::target_channel::{StandInChannel, TargetChannel};
use htui_core::fixtures::ids;
use htui_core::model::{
    COLLECT_KEY, COLLECT_POSITION, Gate, GraphBody, IntegrateMode, Isolation, ItemId, ItemPatch,
    NewRepo, NewStepGraph, PhaseId, RepoBoxPath, RepoId, RunId, RunStatus, RunStep,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome};
use htui_orch::engine::target::CollectReport;
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::ops::{ChannelTargets, run_branch, target_dir};
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

/// The branch collect moves on this box: `htui/item/FEAT-3` (MOD-132 P4).
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The fixture's one repository.
const REPO_NAME: &str = "core";

/// An `Engine` over `$fix`'s store, graphs and the [`Committing`] driver, this box's isolator
/// and verifier, and the stand-in's [`ChannelTargets`], bound to `$engine` while `$body` runs.
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
            Box::new(Committing {
                inner: fix.orch.driver_for_key(key),
                // A part's phase reads `<node>/<part>`: the label names a file.
                label: (key.fanout_index >= 0).then(|| {
                    format!("{}-{}-{}", key.phase, key.attempt, key.fanout_index)
                        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
                }),
                sessions: Arc::clone(&fix.sessions),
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
            tools: None,
            targets: Some(&fix.targets),
        });
        $body
    }};
}

/// One session the [`Committing`] driver started: its label (none for a judge call), its cwd,
/// and the repositories it committed in.
#[derive(Debug, Clone)]
struct Session {
    label: Option<String>,
    cwd: PathBuf,
    committed: Vec<PathBuf>,
}

/// The agent: before the scripted session plays, one file `<label>.txt` written and committed in
/// every repository under `spec.cwd` (the cwd itself, or its children), as an agent would. A
/// judge call (`label` `None`) writes nothing.
#[derive(Debug)]
struct Committing {
    inner: Box<dyn AgentDriver>,
    label: Option<String>,
    sessions: Arc<Mutex<Vec<Session>>>,
}

impl AgentDriver for Committing {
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
        let committed = match &self.label {
            Some(label) => repos_under(&spec.cwd)
                .into_iter()
                .inspect(|repo| commit_file(repo, label))
                .collect(),
            None => Vec::new(),
        };
        self.sessions
            .lock()
            .expect("no panic holds the sessions' lock")
            .push(Session {
                label: self.label.clone(),
                cwd: spec.cwd.clone(),
                committed,
            });
        self.inner.start(spec, prompt)
    }
}

/// The git work trees at or directly under `dir`.
fn repos_under(dir: &Path) -> Vec<PathBuf> {
    if dir.join(".git").exists() {
        return vec![dir.to_path_buf()];
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut repos: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join(".git").exists())
        .collect();
    repos.sort();
    repos
}

/// `<label>.txt` written in `repo` and committed with the message `label`.
fn commit_file(repo: &Path, label: &str) {
    std::fs::write(repo.join(format!("{label}.txt")), format!("{label}\n"))
        .expect("the agent's file is written");
    for args in [
        vec!["add", "--", "."],
        vec![
            "-c",
            "user.name=Agent",
            "-c",
            "user.email=agent@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            label,
        ],
    ] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(&args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// One repository `core` (primary, `local` integration), this box's checkout of it, the
/// stand-in's home, and `FEAT-3` ungated with `mutate` applied to each phase.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The stand-in's home: its run root.
    home: PathBuf,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: ChannelTargets,
    git: Cli,
    sessions: Arc<Mutex<Vec<Session>>>,
}

impl Fixture {
    async fn new(git: &Cli, mutate: impl Fn(&mut StepGraphPhase)) -> Self {
        Self::over(git, FakeOrchestrator::demo(), ids::HTUI_FEAT_3, mutate).await
    }

    /// The fixture over `orch`, with `item` repointed at its graph's clone edited by `mutate`.
    async fn over(
        git: &Cli,
        orch: FakeOrchestrator,
        item: ItemId,
        mutate: impl Fn(&mut StepGraphPhase),
    ) -> Self {
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        for attempt in [1, 2] {
            orch.script("review", attempt, ScriptedStep::review("approve", "fine"));
        }

        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
        let path = root.join(REPO_NAME);
        std::fs::create_dir_all(&path).expect("the repository directory is made");
        let head = repo_with_one_commit(&path);
        let home = root.join("target-home");
        let scratch = root.join("scratch");
        for made in [&home, &scratch] {
            std::fs::create_dir_all(made).expect("a directory");
        }

        let core = RepoId::new();
        let repo = orch
            .store
            .create_repo(NewRepo {
                id: core,
                project_id: ids::PROJECT_HTUI,
                name: REPO_NAME.to_owned(),
                remote_url: None,
                default_branch: "main".to_owned(),
                is_primary: true,
            })
            .await
            .expect("the demo project has no repo yet");
        let outcome = orch
            .store
            .update_repo(
                core,
                repo.updated_at,
                htui_core::model::RepoPatch {
                    integrate: Some(Some(IntegrateMode::Local)),
                    ..htui_core::model::RepoPatch::default()
                },
            )
            .await
            .expect("the repo is there");
        assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
        orch.store
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: path.to_string_lossy().into_owned(),
                updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
            })
            .await
            .expect("both ids name rows");
        repoint(&orch.store, item, |phase| {
            phase.gate = Gate::Never;
            phase.isolation = Some(Isolation::Worktree);
            mutate(phase);
        })
        .await;

        let isolator = GixIsolator::new(IsolatorConfig {
            repos: BTreeMap::from([(
                core,
                RepoCheckout {
                    name: REPO_NAME.to_owned(),
                    local_path: path.clone(),
                    is_primary: true,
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
        let stand_in = home.clone();
        let run_root = home.clone();
        let targets = ChannelTargets::new(
            Box::new(move |_, _| {
                Ok(Arc::new(StandInChannel::new(&stand_in)) as Arc<dyn TargetChannel>)
            }),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
            move |_| run_root.clone(),
        );
        Self {
            orch,
            _dir: dir,
            core,
            path,
            head,
            home,
            isolator,
            verifier,
            targets,
            git: git.clone(),
            sessions: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// `item` enqueued on the driven target, then claimed: the claim's rest.
    async fn start_item(&self, item: ItemId) -> (RunId, RunStatus) {
        let run = self
            .orch
            .enqueue_driven(item)
            .await
            .expect("the driven target is runnable in tests");
        (run, self.claim(run).await)
    }

    /// `run` claimed and walked to its rest.
    async fn claim(&self, run: RunId) -> RunStatus {
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        rest.run
    }

    /// `FEAT-3` enqueued on the driven target and claimed: it parks at `collect`.
    async fn start(&self) -> RunId {
        let (run, rest) = self.start_item(ids::HTUI_FEAT_3).await;
        assert_eq!(rest, RunStatus::AwaitingApproval, "parked at collect");
        assert_eq!(
            self.stage(run, COLLECT_KEY).await,
            Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
        );
        run
    }

    /// `Command::Collect` with no consent, then the driving box's collect.
    async fn collect(&self, run: RunId) -> CollectReport {
        let outcome = with_engine!(self, |engine| engine
            .dispatch(Command::Collect {
                run,
                consents: Vec::new(),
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

    /// The run's clone on this box (the stand-in's paths are this box's).
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.home.join(target_dir(run, self.core))
    }

    /// `git <args>` in the run's clone, its stdout trimmed.
    async fn in_clone(&self, run: RunId, args: &[&str]) -> String {
        git_out(&self.git, &self.clone_dir(run), args).await
    }

    /// The subjects of `branch`'s history in the run's clone, newest first.
    async fn subjects(&self, run: RunId, branch: &str) -> Vec<String> {
        self.in_clone(run, &["log", "--format=%s", branch])
            .await
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The files at `rev` of `repo`.
    async fn files_at(&self, repo: &Path, rev: &str) -> Vec<String> {
        git_out(&self.git, repo, &["ls-tree", "--name-only", rev])
            .await
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The run's agent rows (no stage row).
    async fn agent_steps(&self, run: RunId) -> Vec<RunStep> {
        self.orch
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.role != StepRole::Stage)
            .collect()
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

    /// Every `run_step_tree` row of the run's agent steps.
    async fn tree_paths(&self, run: RunId) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in self.agent_steps(run).await {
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

    /// The sessions the agent started, in order.
    fn sessions(&self) -> Vec<Session> {
        self.sessions
            .lock()
            .expect("no panic holds the sessions' lock")
            .clone()
    }

    /// The labels of the sessions that committed.
    fn labels(&self) -> Vec<String> {
        self.sessions()
            .into_iter()
            .filter(|session| !session.committed.is_empty())
            .filter_map(|session| session.label)
            .collect()
    }

    /// P35: every tree row and every session cwd of `run` is under the stand-in's home, and
    /// this box's checkout is untouched: `main` at the fixture's head, clean, no `htui/` branch.
    async fn untouched_here(&self, run: RunId) {
        let trees = self.tree_paths(run).await;
        assert!(!trees.is_empty(), "the run recorded trees");
        for path in &trees {
            assert!(
                path.starts_with(&self.home),
                "{} under the stand-in",
                path.display()
            );
        }
        for session in self.sessions() {
            assert!(session.cwd.starts_with(&self.home), "{session:?}");
        }
        assert_eq!(
            git_out(&self.git, &self.path, &["rev-parse", "refs/heads/main"]).await,
            self.head
        );
        assert_eq!(
            git_out(&self.git, &self.path, &["status", "--porcelain"]).await,
            ""
        );
        assert_eq!(
            git_out(
                &self.git,
                &self.path,
                &["for-each-ref", "--format=%(refname)", "refs/heads/htui/"]
            )
            .await,
            "",
            "no branch was made on this box"
        );
    }

    /// Collect brings the run's work home onto `htui/item/FEAT-3`, holding every label's file,
    /// and the run ends `done`.
    async fn collected_home(&self, run: RunId, labels: &[String]) {
        let tip = self
            .in_clone(
                run,
                &["rev-parse", &format!("refs/heads/{}", run_branch(run))],
            )
            .await;
        let report = self.collect(run).await;
        assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
        assert_eq!(self.orch.run(run).await.status, RunStatus::Done);
        assert_eq!(
            git_out(&self.git, &self.path, &["rev-parse", LOCAL_BRANCH]).await,
            tip,
            "the run branch came home"
        );
        let files = self.files_at(&self.path, LOCAL_BRANCH).await;
        for label in labels {
            assert!(
                files.contains(&format!("{label}.txt")),
                "{label} in {files:?}"
            );
        }
    }
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited.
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
            name: format!("{}-target-steps-{id}", row.key),
            description: "a target_steps case's edit of the live graph".to_owned(),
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
                reason: "a target_steps case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Rewrites `item`'s live graph through `replace_graph` after `edit`.
async fn edit_graph(store: &MemStore, item: ItemId, edit: impl FnOnce(&mut GraphBody)) {
    let graph = store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph")
        .graph
        .id;
    let mut body = store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("the item's graph is there");
    edit(&mut body);
    let outcome = store
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes the edited graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// `git <args>` in `repo` on this box, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// A multi-phase `worktree` item: every step works in its own tree under the run's directory on
/// the target, each is reconciled into the clone's `htui/run/<run>`, the run parks at collect
/// with this box untouched, and collect brings every commit home before the run is `done`.
#[tokio::test]
async fn target_steps_worktree_steps_work_in_trees_of_the_clone() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, |_| {}).await;
    let run = fix.start().await;

    let steps_dir = fix.home.join(format!("htui-runs/{run}/steps"));
    for path in fix.tree_paths(run).await {
        assert!(
            path.starts_with(&steps_dir),
            "{} is a step's tree",
            path.display()
        );
    }
    let labels = fix.labels();
    assert!(
        labels.len() >= 2,
        "two phases or more committed: {labels:?}"
    );
    for session in fix.sessions() {
        for repo in &session.committed {
            assert!(repo.starts_with(&steps_dir), "{session:?}");
        }
    }
    let subjects = fix.subjects(run, &run_branch(run)).await;
    for label in &labels {
        assert!(subjects.contains(label), "{label} reconciled: {subjects:?}");
        assert!(
            subjects
                .iter()
                .any(|subject| subject.starts_with("htui: reconcile ")),
            "{subjects:?}"
        );
    }
    assert_eq!(
        fix.in_clone(run, &["symbolic-ref", "HEAD"]).await,
        format!("refs/heads/{}", run_branch(run)),
        "the clone's checkout is the run branch"
    );
    fix.untouched_here(run).await;
    fix.collected_home(run, &labels).await;
}

/// A `local` phase works directly in the run's clone: its tree is the clone and its commits go
/// straight onto `htui/run/<run>`, no merge.
#[tokio::test]
async fn target_steps_a_local_phase_commits_on_the_run_branch() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, |phase| phase.isolation = Some(Isolation::Local)).await;
    let run = fix.start().await;

    let clone = fix.clone_dir(run);
    for path in fix.tree_paths(run).await {
        assert_eq!(path, clone, "an in-place tree is the clone");
    }
    let labels = fix.labels();
    assert!(labels.len() >= 2, "{labels:?}");
    let subjects = fix.subjects(run, &run_branch(run)).await;
    for label in &labels {
        assert!(subjects.contains(label), "{label}: {subjects:?}");
    }
    assert_eq!(
        fix.in_clone(run, &["rev-list", "--merges", &run_branch(run)])
            .await,
        "",
        "no merge on the run branch"
    );
    fix.untouched_here(run).await;
    fix.collected_home(run, &labels).await;
}

/// A fan-out with a judge: both candidates start from one base of the clone, in trees of their
/// own, and only the winner's commit is merged onto the run branch.
#[tokio::test]
async fn target_steps_a_judged_fan_out_merges_the_winner_alone() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, |phase| {
        if phase.name == "implement" {
            phase.fan_out = 2;
        }
    })
    .await;
    set_judge(&fix.orch.store).await;
    for call in 0..2 {
        fix.orch.script_candidate(
            "implement:judge",
            1,
            -1,
            call,
            ScriptedStep::judge(1, &[(1, "the better one")]),
        );
    }
    let run = fix.start().await;

    let steps = fix.agent_steps(run).await;
    let mut candidates: Vec<&RunStep> = steps
        .iter()
        .filter(|step| step.phase_name == "implement" && step.fanout_index >= 0)
        .collect();
    candidates.sort_by_key(|step| step.fanout_index);
    assert_eq!(candidates.len(), 2, "{steps:?}");
    let mut bases = Vec::new();
    for candidate in &candidates {
        let trees = fix
            .orch
            .store
            .step_trees(candidate.id)
            .await
            .expect("MemStore never fails a read");
        let [tree] = trees.as_slice() else {
            panic!("one tree per candidate: {trees:?}");
        };
        assert!(Path::new(&tree.path).starts_with(&fix.home), "{tree:?}");
        bases.push(tree.base_ref.clone());
    }
    assert_eq!(bases[0], bases[1], "one clone base for both candidates");
    assert_eq!(
        candidates
            .iter()
            .map(|step| (step.status, step.selected))
            .collect::<Vec<_>>(),
        [
            (StepStatus::Superseded, Some(false)),
            (StepStatus::Done, Some(true))
        ]
    );
    let subjects = fix.subjects(run, &run_branch(run)).await;
    assert!(
        subjects.contains(&"implement-1-1".to_owned()),
        "{subjects:?}"
    );
    assert!(
        !subjects.contains(&"implement-1-0".to_owned()),
        "{subjects:?}"
    );
    fix.untouched_here(run).await;
}

/// A divided node in the clone: the planner, two parts and the integrate run on the target, and
/// the integrate's premerge holds both parts' commits on the run branch.
#[tokio::test]
async fn target_steps_a_divided_node_integrates_both_parts_in_the_clone() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, |phase| phase.input_kinds.clear()).await;
    edit_graph(&fix.orch.store, ids::HTUI_FEAT_3, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("FEAT-3's graph has `implement`");
        node.phase.split = Split::Divide;
        node.phase.fan_out = 1;
        let phase = node.phase.id;
        node.parts = ["api", "ui"]
            .iter()
            .enumerate()
            .map(|(position, key)| htui_core::model::PhasePart {
                phase_id: phase,
                position: i32::try_from(position).expect("two parts"),
                key: (*key).to_owned(),
                title: format!("The {key}"),
                brief: format!("Build the {key} part."),
                owned_paths: vec![format!("src/{key}/**")],
                acceptance: Some(format!("the {key} tests pass")),
                agent_id: None,
                model: None,
                persona_id: None,
            })
            .collect();
    })
    .await;
    let run = fix.start().await;

    let steps = fix.agent_steps(run).await;
    let parts: Vec<&RunStep> = steps
        .iter()
        .filter(|step| step.role == StepRole::Part)
        .collect();
    assert_eq!(parts.len(), 2, "{steps:?}");
    let part_labels: Vec<String> = fix
        .sessions()
        .into_iter()
        .filter(|session| !session.committed.is_empty())
        .filter_map(|session| session.label)
        .filter(|label| label.starts_with("implement"))
        .collect();
    assert!(
        part_labels.len() >= 3,
        "planner, parts, integrate: {part_labels:?}"
    );
    let subjects = fix.subjects(run, &run_branch(run)).await;
    let premerges: Vec<&String> = subjects
        .iter()
        .filter(|subject| subject.starts_with("htui: premerge "))
        .collect();
    assert_eq!(premerges.len(), 2, "both parts premerged: {subjects:?}");
    for label in &part_labels {
        assert!(subjects.contains(label), "{label}: {subjects:?}");
    }
    fix.untouched_here(run).await;
    fix.collected_home(run, &fix.labels()).await;
}

/// `agy` judges `FEAT-3`'s fan-outs (the seeded agent with a model to run).
async fn set_judge(store: &MemStore) {
    let mut settings = store
        .project_settings(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["judge_agent_id"] = serde_json::json!(ids::AGENT_AGY);
    store.set_project_settings(ids::PROJECT_HTUI, settings);
}
