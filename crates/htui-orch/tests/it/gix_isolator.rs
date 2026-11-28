//! `GixIsolator` and `ShellVerifier` under the real `Engine` (plan D41).
//!
//! The fake suite pins the walk's *decisions* over a double that touches no filesystem; this
//! binary pins the three validation criteria that are about a filesystem — ANA-2 §12's 11, 12 and
//! 13 (`docs/ANA-2.md:2115-2121`) — by assembling `EngineParts` over the production isolator and
//! the production verifier and driving them through the same commands.
//!
//! Every git-backed case opens with [`skip_without_git`] and **passes** on a box without a `git`
//! at or above 2.33.0 (plan D40): the sentence is printed and the case returns. Criterion 12 needs
//! no `git` at all — `local` isolation reads a checkout and creates nothing — so it is not skipped
//! anywhere.
//!
//! The oracle for what `git` believes is `git worktree list --porcelain`, run through the same
//! binary that wrote the administrative entries (`isolate::git::testkit::worktree_list`). The
//! `gix` side of the same question is asserted inside `isolate/real.rs`'s own tests, which can
//! reach the crate-private readers this binary cannot.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use htui_core::fixtures::ids;
use htui_core::model::{
    Gate, IntegrateMode, IntegrationState, Isolation, ItemId, ItemPatch, LandOutcome, NewRepo,
    NewStepGraph, PhaseId, PhasePart, PremergeReport, RepoBoxPath, RepoId, RepoPatch, RunId,
    RunMode, RunStatus, RunStep, RunStepCommit, RunStepTree, SnapshotCandidate, SnapshotPhase,
    Split, StepGraphId, StepGraphPhase, StepId, StepRole, StepStatus, VerifyOutcome,
};
use htui_core::prompt::DiffBlock;
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CasOutcome, MemStore, ReadStore as _, StepFence, StoreError, WriteStore as _,
};
use htui_orch::command::{Command, CommandOutcome, EngineError, GateAnswer, Rest};
use htui_orch::conformance::until_stalled;
use htui_orch::engine::{
    Adopted, DeadWalks, Engine, EngineParts, FirstCandidate, Next, NoSink, Resume, SessionKey,
    SessionSink,
};
use htui_orch::fake::{FakeOrchestrator, RESTART_GAP, ScriptedStep, TestClock};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::copy;
use htui_orch::isolate::git::testkit::{
    commit_file, repo_with_one_commit, usable_git, worktree_list,
};
use htui_orch::isolate::git::{
    Cli, IDENTITY_ENV, PIN_VIEW_DIFF_MAX, merge_conflict, premerge_message,
};
use htui_orch::isolate::real::{
    dirty_landing_tree, dirty_tree_not_reset, local_moved, no_collected_branch,
    run_branch_checked_out, run_branch_in_place,
};
use htui_orch::isolate::{
    ChangedPaths, EnvFiles, FanoutSlot, GixIsolator, IsolateError, Isolator, IsolatorConfig,
    IsolatorFuture, LandRequest, PartTip, PinView, Prepared, RepoCheckout, ResetReport,
    RunBranches,
};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::status::RunFailure;
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

/// An `Engine` over `$fix`'s graphs, driver and verifier with `$store`, `$isolator`, `$clock`,
/// `$owner` and `$sink` swapped in, bound to `$engine` while `$body` is evaluated.
///
/// `$store` is the process's own handle on the fixture's rows: `&fix.orch.store` for the
/// fixture's process, the fourth item of [`Fixture::second_process`] for a second one, whose
/// handle reads that process's clock (MOD-40 blueprint B23).
///
/// A macro because the parts it borrows — the graph source, the driver closure, the scrubber —
/// are built here and must outlive the `Engine`, and the driver is a closure whose type no helper
/// can name. [`Fixture::dispatch`] is this with the fixture's own process; blueprint §10's
/// `engine_as` is this with a [`Fixture::second_process`]'s, or with a wrapping isolator.
///
/// Each engine gets an empty [`DeadWalks`] of its own (plan D140). No case here needs a dead walk
/// to outlive the engine that saw it die.
macro_rules! engine_as {
    ($fix:expr, $store:expr, $isolator:expr, $clock:expr, $owner:expr, $sink:expr, |$engine:ident| $body:expr) => {{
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
            store: $store,
            graphs: &graphs,
            isolator: $isolator,
            verifier: &fix.verifier,
            clock: $clock,
            selector: &FirstCandidate,
            sink: $sink,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id: fix.orch.box_id(),
            owner: $owner,
            dead_walks: &dead_walks,
            user: fix.orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: None,
            components: None,
        });
        $body
    }};
}

/// Everything one case drives: the store and the doubles a `FakeOrchestrator` already owns, plus
/// the two production pieces this binary exists to exercise.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes the repositories and the scratch root.
    _dir: tempfile::TempDir,
    root: PathBuf,
    core: Checkout,
    docs: Checkout,
    /// The mode every phase this fixture repoints runs in.
    isolation: Isolation,
    isolator: GixIsolator,
    /// What `isolator` was built from, so a second process can build its own over the same repos
    /// (blueprint §10's `second_process`).
    config: IsolatorConfig,
    verifier: ShellVerifier,
}

/// One repository as both halves name it: the store's id and the isolator's path.
struct Checkout {
    id: RepoId,
    path: PathBuf,
    /// `HEAD` at the moment the fixture was built, which is every step's `before_hash`.
    head: String,
}

impl Fixture {
    /// Two repositories, `core` (primary) and `docs`, a scratch root beside them, and every phase
    /// of `FEAT-3`'s graph pinned to `isolation` with `verify` as its `verify_command`.
    ///
    /// The isolation is set on the **phase** and not on the project: `ProjectPatch` has no
    /// `settings` field (`crates/htui-core/src/model/kind.rs`), so the project rung is not
    /// reachable through a writer, and `phase.isolation` is the rung above it anyway
    /// (`graph.rs`'s `phase.isolation.unwrap_or(settings.default_isolation)`).
    async fn new(isolation: Isolation, verify: Option<&str>) -> Self {
        Self::with_copy_cap(isolation, verify, 1 << 30).await
    }

    /// [`new`](Self::new) with `copy_max_total_bytes` set to `cap` (plan D57).
    async fn with_copy_cap(isolation: Isolation, verify: Option<&str>, cap: u64) -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");

        let dir = tempfile::tempdir().expect("a temporary directory");
        let core = make_repo(&orch.store, dir.path(), "core", true).await;
        let docs = make_repo(&orch.store, dir.path(), "docs", false).await;

        let verify = verify.map(str::to_owned);
        repoint(&orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(isolation);
            phase.verify_command = verify.clone();
        })
        .await;

        let root = dir.path().join("trees");
        let config = IsolatorConfig {
            repos: BTreeMap::from([
                (
                    core.id,
                    RepoCheckout {
                        name: "core".to_owned(),
                        local_path: core.path.clone(),
                        is_primary: true,
                        vcs: htui_core::model::Vcs::Git,
                    },
                ),
                (
                    docs.id,
                    RepoCheckout {
                        name: "docs".to_owned(),
                        local_path: docs.path.clone(),
                        is_primary: false,
                        vcs: htui_core::model::Vcs::Git,
                    },
                ),
            ]),
            scratch_root: root.clone(),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: cap,
            box_id: orch.box_id(),
        };
        let isolator =
            GixIsolator::new(config.clone()).expect("the scratch root is outside both checkouts");

        let verifier = ShellVerifier::new(
            &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );

        Self {
            orch,
            _dir: dir,
            root,
            core,
            docs,
            isolation,
            isolator,
            config,
            verifier,
        }
    }

    /// One command through an `Engine` built over the production isolator and verifier.
    ///
    /// `EngineParts`' fields are all public, which is what plan D41 relies on: a test assembles the
    /// walk out of whichever halves it wants to be real, and nothing in `engine.rs` is generic over
    /// a harness.
    async fn dispatch<K: SessionSink>(
        &self,
        sink: &K,
        command: Command,
    ) -> Result<CommandOutcome, EngineError> {
        engine_as!(
            self,
            &self.orch.store,
            &self.isolator,
            &self.orch.clock,
            self.orch.owner(),
            sink,
            |engine| engine.dispatch(command).await
        )
    }

    /// `StartRun` on `FEAT-3` over both repositories, in `core, docs` order.
    async fn start<K: SessionSink>(&self, sink: &K) -> RunId {
        self.start_item(sink, ids::HTUI_FEAT_3).await
    }

    /// `StartRun` on `item` over both repositories, in `core, docs` order.
    async fn start_item<K: SessionSink>(&self, sink: &K, item: ItemId) -> RunId {
        let outcome = self
            .dispatch(
                sink,
                Command::StartRun {
                    item,
                    mode: RunMode::Manual,
                    repo_scope: Some(vec![self.core.id, self.docs.id]),
                    workspace: None,
                    on: None,
                },
            )
            .await
            .expect("the graph resolves and the box has a slot");
        let CommandOutcome::Started { run, .. } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        run
    }

    async fn steps(&self, run: RunId) -> Vec<RunStep> {
        self.orch
            .store
            .run_steps(run)
            .await
            .expect("MemStore never fails a read")
    }

    /// The scratch root as `git` and `std::fs` both spell it, which is what a `starts_with`
    /// against a porcelain path has to be compared to (blueprint H-11).
    fn canonical_root(&self) -> PathBuf {
        std::fs::canonicalize(&self.root).expect("`GixIsolator::new` created the scratch root")
    }

    /// The step the walk parked at, which every case asserts it reached.
    async fn parked(&self, run: RunId) -> RunStep {
        self.steps(run)
            .await
            .into_iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("the walk parked at a gate")
    }
}

/// A repository with one commit, registered with the store as `name` on this box.
async fn make_repo(store: &MemStore, dir: &Path, name: &str, is_primary: bool) -> Checkout {
    let path = dir.join(name);
    std::fs::create_dir_all(&path).expect("the repository directory is made");
    let head = repo_with_one_commit(&path);

    let id = RepoId::new();
    store
        .create_repo(NewRepo {
            id,
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project holds no repo of this name");
    // Not read by the walk — the isolator is handed its paths (plan D34) — but this is the row
    // milestone 6's worker builds `IsolatorConfig` out of, and writing it keeps the two halves of
    // the fixture saying the same thing.
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: id,
            box_id: ids::BOX,
            local_path: path.to_string_lossy().into_owned(),
            updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
        })
        .await
        .expect("both ids name rows");

    Checkout {
        id,
        path: std::fs::canonicalize(&path).expect("the repository directory exists"),
        head,
    }
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited.
///
/// The conformance suite's own helper, copied rather than shared because `conformance.rs`'s is
/// written against its `Orchestrate` trait and this binary holds a store.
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
    // The id is in the name so a case can repoint one item twice: a graph name is unique per
    // project.
    let id = StepGraphId::new();
    let clone = store
        .create_step_graph(NewStepGraph {
            id,
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-isolated-{id}", row.key),
            description: "a gix_isolator case's edit of the live graph".to_owned(),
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
        // ck_phase_split_fan_out (MOD-137 D7): `split` follows the edited `fan_out`.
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
                reason: "a gix_isolator case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `git status --porcelain` in `repo`, which is the only reading of "dirty" this binary can make:
/// `isolate::git::is_dirty` is crate-private and `real.rs`'s own tests are where `gix`'s answer is
/// asserted.
async fn porcelain_status(git: &Cli, repo: &Path) -> String {
    let exited = git
        .run(
            "status",
            repo,
            &[OsStr::new("status"), OsStr::new("--porcelain")],
            &[],
        )
        .await
        .expect("git status runs");
    assert!(exited.ok(), "git status failed: {}", exited.stderr);
    exited.stdout
}

/// `HEAD` of `repo`, read through `git` rather than through the crate's private `gix` half.
async fn head_of(git: &Cli, repo: &Path) -> String {
    let exited = git
        .run(
            "rev-parse",
            repo,
            &[OsStr::new("rev-parse"), OsStr::new("HEAD")],
            &[],
        )
        .await
        .expect("git rev-parse runs");
    assert!(exited.ok(), "git rev-parse failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// A [`SessionSink`] that commits a file into the step's primary tree and then lets the fake
/// orchestrator write the output document.
///
/// This is the only way a case can make a step produce a *commit*: the walk's agent is a
/// `FakeDriver` and a fake agent edits nothing. Criterion 13 needs one, because a run whose steps
/// committed nothing has nothing for `reconcile` to merge and nothing for cleanup to be
/// interesting about.
struct CommittingSink<'a> {
    orch: &'a FakeOrchestrator,
    /// The repository directory names to commit in; a tree not named here is left clean, which is
    /// what D27 removes at `capture`.
    repos: &'a [&'a str],
    /// The phases that commit; empty means every phase. A phase not named here leaves its trees
    /// clean, so a fan-out case can park on a later phase without that phase's tree in the way.
    phases: &'a [&'a str],
}

impl CommittingSink<'_> {
    /// The commit half of [`after_done`](SessionSink::after_done): one file into every named tree
    /// of a committing phase, and no document.
    async fn commit(
        &self,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
    ) -> Result<(), StoreError> {
        let commits = self.phases.is_empty() || self.phases.contains(&phase.name.as_str());
        let trees = self.orch.store.step_trees(step.id).await?;
        for tree in trees.iter().filter(|_| commits) {
            if !self
                .repos
                .iter()
                .any(|name| tree.path.ends_with(&format!("/{name}")))
            {
                continue;
            }
            commit_file(
                Path::new(&tree.path),
                // One file per candidate (plan T8): siblings of a group commit different trees,
                // so a merge or a reset that picked the wrong one shows in the checkout.
                &format!("agent-{}.txt", key.fanout_index),
                &format!(
                    "{} attempt {} candidate {}\n",
                    phase.name, step.attempt, key.fanout_index
                ),
                &format!("htui test: {}", phase.name),
            );
        }
        Ok(())
    }
}

impl SessionSink for CommittingSink<'_> {
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        _done: &htui_agent::event::DoneEvent,
    ) -> Result<(), StoreError> {
        self.commit(step, phase, key).await?;
        // `after_done` answers the document it wrote; the seam wants a unit.
        FakeOrchestrator::after_done(self.orch, item, step, phase, key).await?;
        Ok(())
    }
}

// -- milestone 4: fan-out over real git (plan D54-D57, D72, D78) -------------------------------

impl Fixture {
    /// `ANA-2` on the `analysis` graph with `research` fanned out three ways under `gate`, running
    /// `verify_command = "true"` through the real verifier, and `verdict` gated `always`: the walk
    /// parks on `verdict` once the group is decided, with every tree the group left still in place
    /// for the oracle. Both phases run in this fixture's isolation.
    ///
    /// `analysis` rather than `feature` because it is the smaller graph: `research` at 3 plans at
    /// most five agents, judged or not. (Under ANA-2's original `max_agents_per_run = 6` a judged
    /// 3-way phase on `feature` planned seven and was refused; the default is 8 now, which admits
    /// it.)
    async fn fan_research(&self, gate: Gate) {
        let isolation = self.isolation;
        repoint(&self.orch.store, ids::HTUI_ANA_2, |phase| {
            phase.isolation = Some(isolation);
            if phase.name == "research" {
                phase.fan_out = 3;
                phase.gate = gate;
                phase.verify_command = Some("true".to_owned());
            } else {
                phase.gate = Gate::Always;
            }
        })
        .await;
    }

    /// Plan D69: `agy` is the project's judge (the seeded agent with a model to run), and both of
    /// its ordering calls at attempt 1 answer `winner`.
    async fn judge_research(&self, winner: i32) {
        let project = self
            .orch
            .store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("MemStore never fails a read")
            .expect("the fixture holds the item")
            .project_id;
        self.orch
            .store
            .set_project_settings(project, json!({ "judge_agent_id": ids::AGENT_AGY }));
        for call in 0..2 {
            self.orch.script_candidate(
                "research:judge",
                1,
                -1,
                call,
                ScriptedStep::judge(winner, &[(winner, "the change the task asked for")]),
            );
        }
    }

    /// The candidates of `research`'s attempt 1, in `fanout_index` order.
    async fn research_slot(&self, run: RunId) -> Vec<RunStep> {
        self.research_attempt(run, 1).await
    }

    /// The candidates of `research`'s `attempt`, in `fanout_index` order.
    async fn research_attempt(&self, run: RunId, attempt: i32) -> Vec<RunStep> {
        let mut slot: Vec<RunStep> = self
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.position == 0 && step.attempt == attempt && step.fanout_index >= 0)
            .collect();
        slot.sort_by_key(|step| step.fanout_index);
        assert_eq!(slot.len(), 3, "a 3-way group: {slot:?}");
        slot
    }

    /// Every `item_note` body on `ANA-2`, oldest first.
    async fn notes(&self) -> Vec<String> {
        self.orch
            .store
            .notes(ids::HTUI_ANA_2)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .collect()
    }

    /// The one D50 park note the group wrote.
    async fn selection_park(&self) -> String {
        let parks: Vec<String> = self
            .notes()
            .await
            .into_iter()
            .filter(|body| body.starts_with("fan-out `research` attempt 1 awaits selection: "))
            .collect();
        assert_eq!(parks.len(), 1, "one park, one note: {parks:?}");
        parks.into_iter().next().expect("checked above")
    }
}

/// `git <args>` in `repo`, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// The commit `htui/<step>` names in `repo`.
async fn label_of(git: &Cli, repo: &Path, step: &RunStep) -> String {
    git_out(git, repo, &["rev-parse", &format!("htui/{}", step.id)]).await
}

/// Every `htui/` branch of `repo`, short names, sorted.
async fn htui_branches(git: &Cli, repo: &Path) -> Vec<String> {
    let listed = git_out(
        git,
        repo,
        &["branch", "--list", "--format=%(refname:short)", "htui/*"],
    )
    .await;
    let mut branches: Vec<String> = listed.lines().map(str::to_owned).collect();
    branches.sort();
    branches
}

/// The `htui/<step>` names of `steps`, sorted.
fn labels(steps: &[RunStep]) -> Vec<String> {
    let mut labels: Vec<String> = steps
        .iter()
        .map(|step| format!("htui/{}", step.id))
        .collect();
    labels.sort();
    labels
}

impl Fixture {
    /// Every `research` candidate of `attempt` recorded both repositories at the fixture's `HEAD`
    /// — the base the group of attempt 1 started from — and its label sits on it.
    async fn assert_attempt_started_from_the_base(&self, git: &Cli, run: RunId, attempt: i32) {
        for step in self.research_attempt(run, attempt).await {
            let commits = self
                .orch
                .store
                .step_commits(step.id)
                .await
                .expect("MemStore never fails a read");
            let bases: BTreeMap<RepoId, String> = commits
                .into_iter()
                .map(|row| (row.repo_id, row.before_hash))
                .collect();
            assert_eq!(
                bases,
                BTreeMap::from([
                    (self.core.id, self.core.head.clone()),
                    (self.docs.id, self.docs.head.clone()),
                ]),
                "attempt {attempt} candidate {} starts from the retired attempt's base, not from \
                 the commit a retired sibling left the checkout at",
                step.fanout_index
            );
            let tip = label_of(git, &self.core.path, &step).await;
            assert_eq!(
                git_out(git, &self.core.path, &["rev-parse", &format!("{tip}^")]).await,
                self.core.head,
                "attempt {attempt} candidate {}'s commit sits on the base",
                step.fanout_index
            );
        }
    }
}

impl Fixture {
    /// Answers the gate the walk parked at.
    async fn answer<K: SessionSink>(&self, sink: &K, run: RunId, answer: GateAnswer) -> RunStep {
        let step = self.parked(run).await;
        self.dispatch(
            sink,
            Command::AnswerGate {
                run,
                step: step.id,
                answer,
            },
        )
        .await
        .expect("the parked step takes an answer");
        step
    }

    /// `FEAT-3`'s `implement` given `retry_limit = 3`, so the budget alone would allow a third
    /// attempt and only the no-progress predicate can stop the loop after two.
    async fn three_implement_attempts(&self) {
        let isolation = self.isolation;
        repoint(&self.orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(isolation);
            if phase.name == "implement" {
                phase.retry_limit = 3;
            }
        })
        .await;
    }

    /// The primary repo's `run_step_commit` row of `step`.
    async fn core_commit(&self, step: &RunStep) -> RunStepCommit {
        self.orch
            .store
            .step_commits(step.id)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|row| row.repo_id == self.core.id)
            .expect("the step recorded the primary")
    }

    /// The `docs` repo's `run_step_commit` row of `step`.
    async fn docs_commit(&self, step: &RunStep) -> RunStepCommit {
        self.orch
            .store
            .step_commits(step.id)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|row| row.repo_id == self.docs.id)
            .expect("the step recorded `docs`")
    }
}

/// A `review` rejection, as a human gives it.
fn rejected(note: &str) -> GateAnswer {
    GateAnswer::Rejected {
        note: note.to_owned(),
    }
}

// -- milestone 5: the recovery sweep over real git (plan D89-D98, blueprint §10) --------------

/// A [`CommittingSink`] whose session of `key` = `(phase, attempt)` commits as usual and then
/// never returns (blueprint A-2, F-B): the document is written first only when `write_output`,
/// then `stalled` is raised. Every other session is the inner sink's.
///
/// This is the crash: [`until_stalled`] drops the walk on the signal, so nothing the walk would
/// have written after the session — `capture`'s `record_commits`, the settle, the gate — lands.
/// `FakeOrchestrator::stall_after_done` cannot stand in for it: it would stall inside the
/// fake's own `after_done`, after this sink's commit but with no say over the document.
struct StallingSink<'a> {
    inner: CommittingSink<'a>,
    key: (String, i32),
    write_output: bool,
    stalled: Arc<Notify>,
}

impl<'a> StallingSink<'a> {
    /// Commits into `repos` on every phase, and stalls `phase` attempt 1.
    fn new(
        orch: &'a FakeOrchestrator,
        repos: &'a [&'a str],
        phase: &str,
        write_output: bool,
    ) -> Self {
        Self {
            inner: CommittingSink {
                orch,
                repos,
                phases: &[],
            },
            key: (phase.to_owned(), 1),
            write_output,
            stalled: Arc::new(Notify::new()),
        }
    }
}

impl SessionSink for StallingSink<'_> {
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        done: &htui_agent::event::DoneEvent,
    ) -> Result<(), StoreError> {
        if (phase.name.as_str(), step.attempt) != (self.key.0.as_str(), self.key.1) {
            return self.inner.after_done(item, step, phase, key, done).await;
        }
        self.inner.commit(step, phase, key).await?;
        if self.write_output {
            FakeOrchestrator::after_done(self.inner.orch, item, step, phase, key).await?;
        }
        self.stalled.notify_one();
        std::future::pending().await
    }
}

/// An [`Isolator`] that is [`GixIsolator`] in every verb except that its `nth` `reconcile` call
/// (1-based) runs the real merge, raises `stalled` and never returns (blueprint F-A): "the merge
/// happened, `record_commits` did not". With `nth = u32::MAX` it never stalls and only counts the
/// `reconcile` calls, which is how a sweep is shown to reconcile a recovered winner exactly once
/// (blueprint A-3): over real git a repeated reconcile writes no second merge, so the merges alone
/// cannot tell one call from two.
#[derive(Debug)]
struct StallAfterReconcile<'g> {
    inner: &'g GixIsolator,
    nth: u32,
    calls: Mutex<u32>,
    stalled: Arc<Notify>,
}

impl<'g> StallAfterReconcile<'g> {
    fn new(inner: &'g GixIsolator, nth: u32) -> Self {
        Self {
            inner,
            nth,
            calls: Mutex::new(0),
            stalled: Arc::new(Notify::new()),
        }
    }

    /// A delegate that never stalls and only counts `reconcile` calls.
    fn counting(inner: &'g GixIsolator) -> Self {
        Self::new(inner, u32::MAX)
    }

    /// How many `reconcile` calls reached [`GixIsolator`] so far.
    fn reconciles(&self) -> u32 {
        *self
            .calls
            .lock()
            .expect("no panic holds the reconcile counter")
    }
}

impl Isolator for StallAfterReconcile<'_> {
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        self.inner.prepare(run, step, scope, isolation, slot)
    }

    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        self.inner.capture(step, trees)
    }

    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        self.inner.base(scope)
    }

    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        self.inner.diff(trees, commits)
    }

    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        self.inner.changed_paths(trees, commits)
    }

    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        self.inner.env_files(cwd, extra_dirs)
    }

    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        self.inner.paths_at(repo, commit, paths)
    }

    fn pin_view<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        self.inner.pin_view(repo, default_branch, pinned, paths)
    }

    fn run_branches<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        self.inner.run_branches(branches)
    }

    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            let merged = self
                .inner
                .reconcile_onto(winner, trees, siblings, onto)
                .await?;
            let call = {
                let mut calls = self
                    .calls
                    .lock()
                    .expect("no panic holds the reconcile counter");
                *calls += 1;
                *calls
            };
            if call == self.nth {
                self.stalled.notify_one();
                return std::future::pending().await;
            }
            Ok(merged)
        })
    }

    fn premerge<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        self.inner.premerge(step, trees, parts)
    }

    fn unmerged<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        self.inner.unmerged(step, trees, heads, parts)
    }

    fn cleanup<'a>(&'a self, run: RunId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        self.inner.cleanup(run, trees)
    }

    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        self.inner.reset(step, trees)
    }

    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        self.inner.release(run)
    }

    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        self.inner.reacquire(run, step, trees)
    }

    fn land<'a>(&'a self, request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome> {
        self.inner.land(request)
    }
}

impl Fixture {
    /// The process started after the one that crashed (plan D118's shape over real git): a new
    /// [`GixIsolator`] over the same repositories — with its own D43 guard table, so nothing the
    /// dead process held is waited on (blueprint H-12) — a new `owner`, which makes the dead
    /// process's lease a stranger's, a clock [`RESTART_GAP`] later, past every TTL, and a store
    /// handle that reads that clock.
    fn second_process(&self) -> (GixIsolator, Uuid, TestClock, MemStore) {
        let isolator =
            GixIsolator::new(self.config.clone()).expect("the first process's config was accepted");
        let clock = TestClock::at(self.orch.clock.now() + RESTART_GAP);
        let store = self.orch.store.clone().with_clock(Arc::new(clock.clone()));
        (isolator, Uuid::now_v7(), clock, store)
    }

    /// The crash (blueprint A-2): `dispatched` is driven until `stalled` fires and then dropped,
    /// exactly as a killed process stops. Answers the `FEAT-3` run it left `running`.
    async fn crash(&self, dispatched: impl Future, stalled: &Notify) -> RunId {
        until_stalled(dispatched, stalled).await;
        self.orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|run| run.status == RunStatus::Running)
            .expect("the crash left the run `running`")
            .id
    }

    /// `FEAT-3`'s row at `(position, attempt)`.
    async fn step_at(&self, run: RunId, position: i32, attempt: i32) -> RunStep {
        self.steps(run)
            .await
            .into_iter()
            .find(|step| step.position == position && step.attempt == attempt)
            .unwrap_or_else(|| panic!("({position}, {attempt}) exists"))
    }

    /// Every `item_note` body on `FEAT-3`, oldest first.
    async fn feat_notes(&self) -> Vec<String> {
        self.orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .collect()
    }

    /// Blueprint §9.3's `{tree}, …` for `step`'s rows, with `labelled`'s `(repo, head)` appended
    /// as ` labelled htui/<step> at <head>`.
    async fn trees_text(&self, step: StepId, labelled: &[(RepoId, String)]) -> String {
        self.orch
            .store
            .step_trees(step)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .map(|tree| {
                let label = labelled
                    .iter()
                    .find(|(repo, _)| *repo == tree.repo_id)
                    .map_or_else(String::new, |(_, head)| {
                        format!(" labelled htui/{step} at {head}")
                    });
                format!(
                    "{} {} before_hash {}{label}",
                    tree.repo_id, tree.path, tree.base_ref
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Repoints `FEAT-3`'s `prd` to `gate = never`, keeping the fixture's isolation.
    async fn ungate_prd(&self) {
        repoint(&self.orch.store, ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
    }
}

/// Every merge commit on the primary's `HEAD`, as `[merge, parent, parent]`.
async fn merges(git: &Cli, repo: &Path) -> Vec<Vec<String>> {
    git_out(git, repo, &["log", "--merges", "--format=%H %P"])
        .await
        .lines()
        .map(|line| line.split(' ').map(str::to_owned).collect())
        .collect()
}

/// The `[Adopted]` of a sweep that parked `run` at `prd` because its tree was not reset.
fn parked_not_reset(run: RunId) -> Vec<Adopted> {
    vec![Adopted {
        run,
        next: Next::Parked(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(0),
            failure: Some(RunFailure::Interrupted {
                phase: "prd".to_owned(),
                reset: false,
            }),
        }),
    }]
}

// -- MOD-139 M3 T5: divided runs over real git (blueprint §T5.1) -------------------------------

/// Rewrites `item`'s live graph through `replace_graph`: `implement` divided (`split = divide`,
/// `fan_out` 1) into one default part per key, each owning `src/<key>/**`. The conformance
/// suite's `divided_feat_3` edit, over this binary's store.
async fn divide_implement(store: &MemStore, item: ItemId, parts: &[&str]) {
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
    let node = body
        .nodes
        .iter_mut()
        .find(|node| node.phase.name == "implement")
        .expect("FEAT-3's graph has `implement`");
    node.phase.split = Split::Divide;
    node.phase.fan_out = 1;
    let phase = node.phase.id;
    node.parts = parts
        .iter()
        .enumerate()
        .map(|(position, key)| PhasePart {
            phase_id: phase,
            position: i32::try_from(position).expect("a handful of parts"),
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
    let outcome = store
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes the divided graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// `git <args>` in `repo` under htui's merge identity, whatever it exits with: whether it
/// succeeded, then its stdout.
async fn git_as(git: &Cli, repo: &Path, args: &[&str]) -> (bool, String) {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git
        .run("oracle", repo, &argv, &IDENTITY_ENV)
        .await
        .expect("git runs");
    (exited.ok(), exited.stdout)
}

/// [`git_as`], failing the case on a non-zero exit.
async fn git_ok(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let (ok, stdout) = git_as(git, repo, args).await;
    assert!(ok, "git {args:?} failed in {repo:?}");
    stdout
}

/// The agent of a divided run over real git (blueprint §T5.1).
///
/// A part session (`implement/<key>`) commits `src/<key>/lib.rs` into its `core` tree, and also
/// `src/shared.rs` naming its key when `shared`, which is what makes two parts conflict. The
/// integrate session finishes what its pre-merge could not: it reads its own `premerge` note, and
/// for each part the note reports conflicted in `core` it runs `git merge --no-ff <tip>`, writes
/// the union of both sides of every conflicted path, adds them and commits. Every session then
/// lets the fake orchestrator write its output document.
///
/// `CommittingSink` cannot stand in for the parts: its `commit_file` writes one flat file named
/// by the fan-out index, and the parts own paths under `src/<key>/`.
struct MergingSink<'a> {
    orch: &'a FakeOrchestrator,
    git: &'a Cli,
    /// The repository the parts commit to and the integrate session resolves in.
    core: RepoId,
    /// Whether every part also writes `src/shared.rs`.
    shared: bool,
}

impl MergingSink<'_> {
    /// `step`'s tree of the `core` repository.
    async fn core_tree(&self, step: &RunStep) -> Result<PathBuf, StoreError> {
        let trees = self.orch.store.step_trees(step.id).await?;
        Ok(trees
            .into_iter()
            .find(|tree| tree.repo_id == self.core)
            .map(|tree| PathBuf::from(tree.path))
            .expect("the step holds a `core` tree"))
    }

    /// The part session's commit: its own file, and the shared one when `shared`.
    async fn commit_part(&self, step: &RunStep) -> Result<(), StoreError> {
        let key = step
            .phase_name
            .rsplit('/')
            .next()
            .expect("a part's phase is `<node>/<key>`");
        let tree = self.core_tree(step).await?;
        std::fs::create_dir_all(tree.join("src").join(key)).expect("the part's directory");
        std::fs::write(
            tree.join("src").join(key).join("lib.rs"),
            format!("pub fn {key}() {{}}\n"),
        )
        .expect("the part's file is written");
        if self.shared {
            std::fs::write(tree.join("src/shared.rs"), format!("// written by {key}\n"))
                .expect("the shared file is written");
        }
        git_ok(self.git, &tree, &["add", "-A"]).await;
        git_ok(
            self.git,
            &tree,
            &["commit", "-m", &format!("htui test: {}", step.phase_name)],
        )
        .await;
        Ok(())
    }

    /// The integrate session's merge of every part its `premerge` note reports conflicted in
    /// `core`, by tip.
    async fn finish_merge(&self, item: ItemId, step: &RunStep) -> Result<(), StoreError> {
        let notes = self.orch.store.notes(item).await?;
        let Some(note) = notes
            .iter()
            .rev()
            .find(|note| note.via_step_id == Some(step.id) && note.body.starts_with("premerge `"))
        else {
            return Ok(());
        };
        let mut repo = "";
        let mut tips = Vec::new();
        for line in note.body.lines() {
            if let Some(header) = line.strip_prefix("repo `") {
                repo = header.split('`').next().unwrap_or_default();
            } else if repo == "core"
                && let Some(rest) = line.strip_prefix("- part `")
                && let Some(head) =
                    rest.strip_suffix(": conflicted, merge aborted; conflicted paths:")
                && let Some((_, tip)) = head.split_once("` ")
            {
                tips.push(tip.to_owned());
            }
        }
        if tips.is_empty() {
            return Ok(());
        }
        let tree = self.core_tree(step).await?;
        for tip in &tips {
            let (merged, _) =
                git_as(self.git, &tree, &["merge", "--no-ff", "--no-edit", tip]).await;
            assert!(
                !merged,
                "the note said {tip} conflicts, so the agent's merge stops too"
            );
            let conflicted =
                git_ok(self.git, &tree, &["diff", "--name-only", "--diff-filter=U"]).await;
            for path in conflicted.lines() {
                let ours = git_ok(self.git, &tree, &["show", &format!(":2:{path}")]).await;
                let theirs = git_ok(self.git, &tree, &["show", &format!(":3:{path}")]).await;
                std::fs::write(tree.join(path), format!("{ours}{theirs}"))
                    .expect("the union is written");
                git_ok(self.git, &tree, &["add", path]).await;
            }
            git_ok(self.git, &tree, &["commit", "--no-edit"]).await;
        }
        Ok(())
    }
}

impl SessionSink for MergingSink<'_> {
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        _done: &htui_agent::event::DoneEvent,
    ) -> Result<(), StoreError> {
        match step.role {
            StepRole::Part => self.commit_part(step).await?,
            StepRole::Integrate => self.finish_merge(item, step).await?,
            _ => {}
        }
        FakeOrchestrator::after_done(self.orch, item, step, phase, key).await?;
        Ok(())
    }
}

impl Fixture {
    /// `FEAT-3` ungated in the fixture's isolation with every phase's `input_kinds` cleared,
    /// `review` attempt 1 approving, and `implement` divided into `parts`.
    async fn divided(&self, parts: &[&str]) {
        let isolation = self.isolation;
        repoint(&self.orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(isolation);
            phase.gate = Gate::Never;
            phase.input_kinds.clear();
        })
        .await;
        divide_implement(&self.orch.store, ids::HTUI_FEAT_3, parts).await;
        self.orch
            .script("review", 1, ScriptedStep::review("approve", "fine"));
    }

    /// The divided run started through `StartRun` with `sink`, walked to `done`: its part rows
    /// (plan order) and its one integrate row.
    async fn divided_run<K: SessionSink>(&self, sink: &K) -> (RunId, Vec<RunStep>, RunStep) {
        let run = self.start(sink).await;
        let row = self.orch.run(run).await;
        assert_eq!(
            (row.status, row.failure.as_ref()),
            (RunStatus::Done, None),
            "the divided run lands"
        );
        let steps = self.steps(run).await;
        let mut parts: Vec<RunStep> = steps
            .iter()
            .filter(|step| step.role == StepRole::Part)
            .cloned()
            .collect();
        parts.sort_by_key(|step| (step.position, step.attempt));
        let integrates: Vec<&RunStep> = steps
            .iter()
            .filter(|step| step.role == StepRole::Integrate)
            .collect();
        assert_eq!(integrates.len(), 1, "one integrate attempt: {integrates:?}");
        (run, parts, integrates[0].clone())
    }

    /// Blueprint §T5.1's landing, on `core`: `HEAD` is the one `htui: reconcile <integrate>`
    /// merge, its first parent the base and its second integrate's capture; every part tip is
    /// in its second parent's history; no part was reconciled anywhere; integrate's history
    /// holds one `htui: premerge <part>` merge per part. Answers the part tips, plan order.
    async fn assert_one_landing(
        &self,
        git: &Cli,
        parts: &[RunStep],
        integrate: &RunStep,
    ) -> Vec<String> {
        let core = &self.core.path;
        let head = head_of(git, core).await;
        assert_eq!(
            git_out(git, core, &["log", "-1", "--format=%s"]).await,
            format!("htui: reconcile {}", integrate.id),
            "the primary's `HEAD` is integrate's reconcile merge"
        );
        let parents: Vec<String> = git_out(git, core, &["log", "-1", "--format=%P"])
            .await
            .split(' ')
            .map(str::to_owned)
            .collect();
        let captured = self.core_commit(integrate).await;
        assert_eq!(
            captured.before_hash, self.core.head,
            "integrate prepared from the plan's base"
        );
        assert_eq!(parents.len(), 2, "a `--no-ff` merge: {parents:?}");
        assert_eq!(parents[0], self.core.head, "its first parent is the base");
        assert_eq!(
            captured.after_hash.as_deref(),
            Some(head.as_str()),
            "integrate's `after_hash` is the reconcile merge"
        );
        let mut tips = Vec::new();
        for part in parts {
            let tip = self
                .core_commit(part)
                .await
                .after_hash
                .unwrap_or_else(|| panic!("part `{}` committed on `core`", part.phase_name));
            for descendant in [&head, &parents[1]] {
                git_out(
                    git,
                    core,
                    &["merge-base", "--is-ancestor", &tip, descendant],
                )
                .await;
            }
            tips.push(tip);
        }
        let subjects = git_out(git, core, &["log", "--all", "--format=%s"]).await;
        for part in parts {
            let reconciled = format!("htui: reconcile {}", part.id);
            assert!(
                !subjects.lines().any(|subject| subject == reconciled),
                "a part is never reconciled: {subjects}"
            );
        }
        let history = git_out(git, core, &["log", "--merges", "--format=%s", &parents[1]]).await;
        for part in parts {
            let premerge = premerge_message(part.id);
            assert_eq!(
                history
                    .lines()
                    .filter(|subject| *subject == premerge)
                    .count(),
                1,
                "integrate's history holds `{premerge}` once: {history}"
            );
        }
        assert_eq!(
            merges(git, core).await.len(),
            1 + parts.len(),
            "the reconcile merge and one pre-merge per part, nothing else"
        );
        assert_eq!(
            head_of(git, &self.docs.path).await,
            self.docs.head,
            "no part committed on `docs`, so nothing landed there"
        );
        tips
    }
}

/// Plan D136: one `worktree` step of a run of its own over `core`, prepared from wherever `core`
/// is now, that commits `name` in its tree and is captured — what a run holds at reconcile. The
/// answer is the step, its tip and its rows.
async fn committed_worktree_step(
    fix: &Fixture,
    name: &str,
    body: &str,
) -> (StepId, String, Vec<RunStepTree>) {
    committed_worktree_step_in(fix, RunId::new(), name, body).await
}

/// [`committed_worktree_step`] as one step of `run`, so two calls give two steps of one run
/// (MOD-138 M3 D5): two nodes of one walk branched from one base.
async fn committed_worktree_step_in(
    fix: &Fixture,
    run: RunId,
    name: &str,
    body: &str,
) -> (StepId, String, Vec<RunStepTree>) {
    let step = StepId::new();
    let prepared = fix
        .isolator
        .prepare(run, step, &[fix.core.id], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let rows: Vec<RunStepTree> = prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect();
    let after = commit_file(Path::new(&rows[0].path), name, body, "the step commits");
    fix.isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    (step, after, rows)
}

/// The rows a prepared step holds, as the engine writes them before its session.
fn rows_of(prepared: &Prepared) -> Vec<RunStepTree> {
    prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect()
}

// -------------------------------------------------------------------------------------------------
// MOD-133 D8, D9: landing over real git, against a local bare remote (no network).
// -------------------------------------------------------------------------------------------------

/// A bare repository at `<dir>/<name>.git` whose `main` is `from`'s `HEAD`.
async fn bare_remote(git: &Cli, dir: &Path, name: &str, from: &Path) -> PathBuf {
    let remote = dir.join(format!("{name}.git"));
    git_out(
        git,
        dir,
        &["init", "--quiet", "--bare", &remote.to_string_lossy()],
    )
    .await;
    git_out(
        git,
        from,
        &[
            "push",
            "--quiet",
            "--",
            &remote.to_string_lossy(),
            "HEAD:refs/heads/main",
        ],
    )
    .await;
    remote
}

/// The remote's `main`.
async fn remote_main(git: &Cli, remote: &Path) -> String {
    git_out(git, remote, &["rev-parse", "refs/heads/main"]).await
}

impl Fixture {
    /// `core`'s row turned `push` to `remote`.
    async fn push_core_to(&self, remote: &Path) {
        let row = self
            .orch
            .store
            .repos(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|row| row.id == self.core.id)
            .expect("the fixture made `core`");
        let outcome = self
            .orch
            .store
            .update_repo(
                self.core.id,
                row.updated_at,
                RepoPatch {
                    remote_url: Some(Some(remote.to_string_lossy().into_owned())),
                    integrate: Some(Some(IntegrateMode::Push)),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect("the repo is there");
        assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
    }

    /// A request to land `core` to `remote`'s `target` with `commits`.
    fn core_request(&self, remote: &Path, target: &str, commits: Vec<String>) -> LandRequest {
        LandRequest {
            repo: self.core.id,
            remote: remote.to_string_lossy().into_owned(),
            target_branch: target.to_owned(),
            commits,
            run_branch: None,
            source_branch: None,
        }
    }

    /// MOD-132 M2 P9: a request landing `core`'s collected `branch` on `remote`'s `target`.
    fn collected_request(
        &self,
        remote: &Path,
        target: &str,
        branch: &str,
        commits: Vec<String>,
    ) -> LandRequest {
        LandRequest {
            source_branch: Some(branch.to_owned()),
            ..self.core_request(remote, target, commits)
        }
    }
}

// -------------------------------------------------------------------------------------------------
// MOD-133 M3 D1, D3, D5: a `pull_request` run's run branch over real git.
// -------------------------------------------------------------------------------------------------

/// The run branch every case below works on.
const RUN_BRANCH: &str = "htui/item/FEAT-3";

impl Fixture {
    /// `core`'s run branch, as the engine hands it to the isolator.
    fn core_branches(&self) -> BTreeMap<RepoId, String> {
        BTreeMap::from([(self.core.id, RUN_BRANCH.to_owned())])
    }

    /// [`Isolator::run_branches`] over `core`: the run branch's tip.
    async fn ensure_run_branch(&self) -> String {
        self.isolator
            .run_branches(&self.core_branches())
            .await
            .expect("the run branch is ensured")[&self.core.id]
            .clone()
    }

    /// `run`'s landing tree of `core` (D3 step 3).
    fn landing_tree(&self, run: RunId) -> PathBuf {
        self.canonical_root()
            .join(run.to_string())
            .join("landing")
            .join("core")
    }

    /// [`Isolator::reconcile_onto`] of `step`'s rows onto `core`'s run branch.
    async fn reconcile_onto(
        &self,
        run: RunId,
        step: StepId,
        rows: &[RunStepTree],
    ) -> Result<Vec<RunStepCommit>, IsolateError> {
        let branches = self.core_branches();
        self.isolator
            .reconcile_onto(
                step,
                rows,
                &[],
                Some(RunBranches {
                    run,
                    branches: &branches,
                }),
            )
            .await
    }

    /// [`Self::reconcile_onto`]'s merge, failing the case on anything else.
    async fn merged_onto(&self, run: RunId, step: StepId, rows: &[RunStepTree]) -> String {
        self.reconcile_onto(run, step, rows)
            .await
            .expect("the step reconciles onto the run branch")[0]
            .after_hash
            .clone()
            .expect("the step committed, so there is a merge")
    }

    /// A request landing `core`'s run branch to `remote` (the pull request's base is `main`).
    fn run_branch_request(&self, remote: &Path, commits: Vec<String>) -> LandRequest {
        LandRequest {
            run_branch: Some(RUN_BRANCH.to_owned()),
            ..self.core_request(remote, "main", commits)
        }
    }
}

/// `refs/heads/<branch>` of `repo` (a bare one too), or `None`.
async fn branch_at(git: &Cli, repo: &Path, branch: &str) -> Option<String> {
    let reference = format!("refs/heads/{branch}");
    let (ok, out) = git_as(
        git,
        repo,
        &["rev-parse", "--verify", "--quiet", reference.as_str()],
    )
    .await;
    ok.then(|| out.trim().to_owned())
}

/// `[commit, parents…]` of `commit` in `repo`.
async fn parents_of(git: &Cli, repo: &Path, commit: &str) -> Vec<String> {
    git_out(git, repo, &["rev-list", "--parents", "-n", "1", commit])
        .await
        .split(' ')
        .map(str::to_owned)
        .collect()
}

/// A step of `run` in the fixture's isolation that started from the run branch's `tip` (D2's
/// width-1 slot) and committed `name`.
async fn run_branch_step(
    fix: &Fixture,
    run: RunId,
    tip: &str,
    name: &str,
    body: &str,
) -> (StepId, String, Vec<RunStepTree>) {
    let step = StepId::new();
    let base = BTreeMap::from([(fix.core.id, tip.to_owned())]);
    let prepared = fix
        .isolator
        .prepare(
            run,
            step,
            &[fix.core.id],
            fix.isolation,
            Some(FanoutSlot {
                index: 0,
                width: 1,
                base: &base,
            }),
        )
        .await
        .expect("the step prepares on the run branch");
    let rows = rows_of(&prepared);
    assert_eq!(rows[0].base_ref, tip, "the step starts at the run branch");
    let after = commit_file(Path::new(&rows[0].path), name, body, "the step commits");
    fix.isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    (step, after, rows)
}

/// The primary is where the fixture left it: `HEAD` at its first commit, on `main`, clean.
async fn assert_primary_untouched(git: &Cli, fix: &Fixture) {
    assert_eq!(head_of(git, &fix.core.path).await, fix.core.head);
    assert_eq!(
        git_out(git, &fix.core.path, &["symbolic-ref", "HEAD"]).await,
        "refs/heads/main"
    );
    assert_eq!(porcelain_status(git, &fix.core.path).await, "");
}

// -------------------------------------------------------------------------------------------------
// MOD-132 M2 P9 step 6: a driven run lands from the local branch its collect moved.
// -------------------------------------------------------------------------------------------------

/// The local branch a collect moves (`htui/item/<key>`).
const COLLECTED: &str = "htui/item/FEAT-3";

/// `COLLECTED` made in `core` at its `HEAD`, with one commit of collected work on it; `core`
/// stays on `main`. Answers the branch's tip.
async fn collected_branch(git: &Cli, fix: &Fixture) -> String {
    git_out(
        git,
        &fix.core.path,
        &["checkout", "--quiet", "-b", COLLECTED],
    )
    .await;
    let tip = commit_file(
        &fix.core.path,
        "collected.txt",
        "collected\n",
        "collected work",
    );
    git_out(git, &fix.core.path, &["checkout", "--quiet", "main"]).await;
    tip
}

/// MOD-89: `core` ignores `.env` (a committed `.gitignore`) and holds one in its checkout — the
/// shape every project with a local `.env` has, and the one `local` reads directly.
fn ignore_env(fix: &Fixture) {
    commit_file(&fix.core.path, ".gitignore", ".env\n", "ignore env");
    std::fs::write(fix.core.path.join(".env"), "A=1\n").expect("the env file is written");
}

/// MOD-89: one step of a run of its own over `scope`, prepared directly under `isolation`, as
/// [`committed_worktree_step`] does — the trees a session would start in.
async fn prepared_step(fix: &Fixture, scope: &[RepoId], isolation: Isolation) -> Prepared {
    fix.isolator
        .prepare(RunId::new(), StepId::new(), scope, isolation, None)
        .await
        .expect("the mode prepares")
}

/// The env files [`GixIsolator::env_files`] finds in `prepared`'s trees, by path.
async fn env_files_of(fix: &Fixture, prepared: &Prepared) -> Vec<String> {
    fix.isolator
        .env_files(&prepared.cwd, &prepared.extra_dirs)
        .await
        .expect("the scan fails open")
        .paths
}

mod adoption;
mod collected;
mod criteria;
mod diff_paths;
mod divided_runs;
mod env_files;
mod fan_out;
mod implement_attempts;
mod landing_guards;
mod pin_view;
mod push_landing;
mod run_branches;
