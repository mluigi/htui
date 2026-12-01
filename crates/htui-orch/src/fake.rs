//! Deterministic test doubles behind `test-support`: [`FakeIsolator`], [`TestClock`],
//! `FakeGraphSource` and `FakeOrchestrator` over `MemStore` + `FakeDriver` + `FakeIsolator`.
//!
//! The determinism rules are `htui_agent::fake`'s (`crates/htui-agent/src/fake.rs:99-286`): nothing
//! reads the wall clock, nothing reads the filesystem, and every value a double hands back is a
//! function of what a test scripted into it. ANA-2 asks for this in as many words — the fake
//! orchestrator is what the Runs tab's `insta` snapshots run against, "so snapshots stay
//! byte-stable with no sleeps" (`docs/ANA-2.md:1764-1768`).
//!
//! Note for whoever reads `FakeGraphSource`: the demo fixture seeds no `phase_agent` row, so
//! `MemStore::phase_agents` answers empty until something calls `create_phase_agents` (MOD-37
//! R-6), and it seeds no `agent_box` row either. Rungs 1 and 3 of ANA-2 §4.1's candidate chain
//! are both empty on `MemStore::demo()`, so the fake carries an explicit per-phase candidates map
//! as its documented stand-in (plan D20, blueprint A-1).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::TimeDelta;
use htui_agent::conformance::{Script, ScriptEvent, epoch};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, McpServerSpec,
    PermissionPolicy, SessionSpec,
};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DoneEvent, DriverEvent, ErrorEvent, PermissionRequestEvent, SESSION_STARTED, StopReason,
    ToolCallEvent, ToolKind, UsageEvent,
};
use htui_agent::fake::{FAKE_AGENT_NAME, FakeDriver, SpecSlot};
use htui_agent::record::{Control, Signal};
use htui_agent::target_channel::ExecOutput;
use htui_core::fixtures::ids;
use htui_core::model::Transport;
use htui_core::model::{
    Agent, AgentBox, AgentId, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill, BoxId,
    BoxProfile, Document, DocumentId, GraphSnapshot, Isolation, Item, ItemId, ItemState,
    LandOutcome, NewDocument, PartMerge, PartPremerge, PhaseAgent, PhaseId, PremergeReport,
    ProjectId, PromptTemplate, RepoId, RepoPremerge, ResolveScope, ResolvedGraph, Run, RunId,
    RunStep, RunStepCommit, RunStepTree, SnapshotPhase, StepGraphId, StepId, TargetBinding,
    TargetId, UserId, VerifyOutcome, latest_graph_run,
};
use htui_core::model::{
    FOLDER_LOCAL_BASE, Vcs, folder_copy_base, folder_needs_git, is_folder_base,
};
use htui_core::prompt::DiffBlock;
use htui_core::secret::SecretSource;
use htui_core::store::{MemStore, ReadStore, Result, StoreError, WriteStore};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

pub use htui_core::clock::TestClock;

/// MOD-144: the item's derived display state, its stored status over its latest graph run
/// ([`ItemState::of`], [`latest_graph_run`]).
///
/// # Panics
/// When the item is not there; `MemStore` never fails a read.
pub async fn state_in(store: &MemStore, id: ItemId) -> ItemState {
    let item = store
        .item(id)
        .await
        .expect("MemStore never fails a read")
        .expect("the item exists");
    let runs = store.runs(id).await.expect("MemStore never fails a read");
    ItemState::of(item.status, latest_graph_run(&runs).map(|run| run.status))
}

use crate::command::{Command, CommandOutcome, EngineError};
use crate::components::{
    BringUp, BringUpError, ComponentOps, ComponentsUp, ComposeCall, ComposeCli, ComposeError,
};
use crate::engine::{ControlFor, DeadWalks, PolicyFor, SessionKey, Tails};
use crate::graph::GraphSource;
use crate::isolate::{
    ChangedPaths, Clock, EnvFiles, FanoutSlot, FolderSync, IsolateError, Isolator, IsolatorFuture,
    LandRequest, PartTip, PinView, Prepared, PreparedTree, ResetReport, RunBranches,
};
use crate::secrets::ComponentLayer;
use crate::target::collect::{CollectOutcome, CollectRefusal};
use crate::target::ops::{
    CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, StagedCollect, TargetOps,
};
use crate::target::seed::{PrepareRefusal, Seeded};
use crate::tools::{ToolHost, ToolHostError, ToolLease, ToolScope};
use crate::verify::{Verifier, VerifierFuture, VerifyReport, VerifyRequest};

/// The root every synthetic tree path hangs from. Nothing ever creates it.
const FAKE_TREE_ROOT: &str = "/fake/trees";

/// The body a [`FakeOrchestrator::refuse_prompt`] template carries: a placeholder no role has,
/// which `assemble` refuses as `TemplateError::UnknownPlaceholder` (ANA-5 criterion 3's literal
/// case, MOD-4 plan D162).
pub const REFUSED_TEMPLATE_BODY: &str = "{{no_such_placeholder}}";

/// A reconcile stall: the 1-based call it takes, the signal that call raises, and the resume it
/// waits for — `None` for a call that never answers (blueprint F-A, plan D145).
type ReconcileStall = (u32, Arc<Notify>, Option<Arc<Notify>>);

/// An [`Isolator`] that creates **no filesystem state at all**.
///
/// The plan asks for a fake "creating no directory tree that outlives the test"; this one creates
/// none in the first place, which is strictly stronger and means a case can be run on a box with no
/// git, no repos and no write permission anywhere. Paths are strings of the shape
/// `/fake/trees/<run>/<step>/<repo>` and hashes are `fake:base:<n>` / `fake:after:<step>:<n>`,
/// where `n` is a per-isolator call counter — so two isolators never collide and one isolator never
/// repeats itself by accident, which is exactly what criterion 7's *deliberate* repeat
/// ([`script_after`](FakeIsolator::script_after)) has to be distinguishable from.
#[derive(Debug, Default)]
pub struct FakeIsolator {
    /// Scripted `after_hash` values, FIFO, one entry consumed per `capture`/`reconcile` call and
    /// applied to every repo of that call. `Some(None)` is "this step committed nothing".
    after: Mutex<VecDeque<Option<String>>>,
    /// The synthetic-hash counter, shared by `prepare` and the unscripted `capture` path.
    calls: Mutex<u32>,
    /// Scripted [`prepare`](Isolator::prepare) refusals, FIFO, one consumed per call.
    refusals: Mutex<VecDeque<String>>,
    /// Scripted [`reconcile`](Isolator::reconcile) failures, FIFO, one consumed per call.
    reconcile_failures: Mutex<VecDeque<IsolateError>>,
    /// How many times [`prepare`](Isolator::prepare) has been called, refusals included.
    prepares: Mutex<u32>,
    /// How many times [`cleanup`](Isolator::cleanup) has been called (plan D36: once per run, at
    /// the end).
    cleanups: Mutex<u32>,
    /// What [`prepare`](Isolator::prepare) reports as `Prepared.extra_dirs` (plan D28).
    extra_dirs: Mutex<Vec<PathBuf>>,
    /// What [`capture`](Isolator::capture) last reported per step, which is what the identity
    /// [`reconcile`](Isolator::reconcile) echoes.
    captured: Mutex<BTreeMap<StepId, Vec<RunStepCommit>>>,
    /// Scripted [`diff`](Isolator::diff) answers, FIFO, one consumed per call; unscripted is
    /// `None` (MOD-4 milestone 4 D54(c)); `Err` is a scripted [`fail_diff`](Self::fail_diff).
    diffs: Mutex<VecDeque<std::result::Result<Option<DiffBlock>, IsolateError>>>,
    /// The `run_step_id`s of the tree and commit rows each [`diff`](Isolator::diff) call was
    /// handed, in call order — so a case can tell *whose* rows plan D67 diffed.
    diff_requests: Mutex<Vec<DiffRequest>>,
    /// Scripted [`changed_paths`](Isolator::changed_paths) answers, FIFO, one consumed per call;
    /// unscripted is `ChangedPaths::default()` (MOD-9 D119); `Err` is a scripted
    /// [`fail_changed_paths`](Self::fail_changed_paths).
    changed: Mutex<VecDeque<std::result::Result<ChangedPaths, IsolateError>>>,
    /// The rows each [`changed_paths`](Isolator::changed_paths) call was handed, in call order, in
    /// [`DiffRequest`]'s shape (MOD-9 D135), so a case can tell *whose* rows a retry read.
    changed_path_requests: Mutex<Vec<DiffRequest>>,
    /// Every [`reconcile`](Isolator::reconcile) call, as `(winner, siblings)`, in call order — so a
    /// case can tell which siblings plan D54(d) handed the isolator.
    reconciles: Mutex<Vec<(StepId, Vec<StepId>)>>,
    /// Plan D28's per-repo lock, one for the whole fake: a `shared_serialized`
    /// [`prepare`](Isolator::prepare) waits on it, and holds it until that step's
    /// [`capture`](Isolator::capture), the run's [`cleanup`](Isolator::cleanup) or its
    /// [`release`](Isolator::release).
    serial: Arc<tokio::sync::Mutex<()>>,
    /// The `shared_serialized` guard per step that holds [`serial`](Self::serial), keyed by the
    /// run too (blueprint F-I) so [`release`](Isolator::release) can find a run's steps.
    held: Mutex<BTreeMap<(RunId, StepId), tokio::sync::OwnedMutexGuard<()>>>,
    /// Scripted [`reset`](Isolator::reset) refusals, FIFO, one consumed per call.
    reset_refusals: Mutex<VecDeque<String>>,
    /// How many times [`reset`](Isolator::reset) has been called, refusals included.
    resets: Mutex<u32>,
    /// How many times [`release`](Isolator::release) has been called.
    releases: Mutex<u32>,
    /// Blueprint F-A: the 1-based [`reconcile`](Isolator::reconcile) call that never returns, and
    /// the signal it raises first; with a resume signal (plan D145), the call that waits for it
    /// instead. One-shot each; MOD-138 M3 T4: several may be pending at once, one per call.
    reconcile_stall: Mutex<Vec<ReconcileStall>>,
    /// Where `prepare` roots its trees, when a case points it at a real directory (MOD-7
    /// milestone 4); `None` keeps `FAKE_TREE_ROOT/<run>/<step>`.
    tree_root: Mutex<Option<PathBuf>>,
    /// MOD-89: scripted [`env_files`](Isolator::env_files) answers, FIFO, one consumed per call;
    /// unscripted is `EnvFiles::default()`; `Err` is a scripted
    /// [`fail_env_files`](Self::fail_env_files). Not named `env_files`: a field and the trait
    /// method of one name read badly.
    env_file_answers: Mutex<VecDeque<std::result::Result<EnvFiles, IsolateError>>>,
    /// Every [`env_files`](Isolator::env_files) call's `(cwd, extra_dirs)`, in call order.
    env_file_requests: Mutex<Vec<(PathBuf, Vec<PathBuf>)>>,
    /// MOD-89 review L5: the signal the next [`env_files`](Isolator::env_files) call sends, and
    /// the grace of the cancel it sends, before it answers. One-shot.
    cancel_at_env_files: Mutex<Option<(watch::Sender<Signal>, std::time::Duration)>>,
    /// MOD-138 M3 T3: every `prepare`, `capture`, `reconcile`, `reset`, `cleanup` and `release`,
    /// in call order, refusals included, for the linear call-order case.
    call_log: Mutex<Vec<IsolatorCall>>,
    /// MOD-138 M3 T3 (F14): whether each `reconcile` yields once after it records itself, so two
    /// landings in flight interleave rather than each running to completion in one poll.
    interleave_reconciles: AtomicBool,
    /// MOD-138 M3 T3: the `reconcile` calls in progress now, and the most there ever were.
    reconciling: Mutex<(u32, u32)>,
    /// MOD-138 M3 T3: each step's open window, by `(step, Window)`, and whether it is in place:
    /// `prepare`..`capture` for a tree, the call itself for a `reconcile`.
    windows: Mutex<BTreeMap<(StepId, Window), bool>>,
    /// MOD-138 M3 T3: how many windows opened beside another step's open window while either of
    /// the two was in place (`local` or `shared_serialized`).
    in_place_overlaps: Mutex<u32>,
    /// MOD-139 M3 T1: scripted `premerge` answers, FIFO, one consumed per call.
    premerge_answers: Mutex<VecDeque<PremergeScript>>,
    /// `(integrate step, part steps in the order handed)` per `premerge` call.
    premerge_requests: Mutex<Vec<(StepId, Vec<StepId>)>>,
    /// `premerge` calls so far, refusals and stalls included.
    premerges: Mutex<u32>,
    /// 1-based `premerge` calls that never return, with their signal (one-shot each).
    premerge_stall: Mutex<Vec<(u32, Arc<Notify>)>>,
    /// Scripted `unmerged` answers by part key, or an error, FIFO, one consumed per call.
    unmerged_answers: Mutex<VecDeque<std::result::Result<Vec<String>, IsolateError>>>,
    /// `(integrate step, part steps)` per `unmerged` call.
    unmerged_requests: Mutex<Vec<(StepId, Vec<StepId>)>>,
    /// 1-based `reset` calls that never return (counted by `resets`), with their signal.
    reset_stall: Mutex<Vec<(u32, Arc<Notify>)>>,
    /// MOD-125 M3 D4: 1-based `prepare` calls that never return (counted by `prepares`), with
    /// their signal (one-shot each): a stop before the step's session opened.
    prepare_stall: Mutex<Vec<(u32, Arc<Notify>)>>,
    /// MOD-125 M3 D5a: how many times [`reacquire`](Isolator::reacquire) has been called,
    /// refusals included.
    reacquires: Mutex<u32>,
    /// MOD-125 M3 D5a: scripted [`reacquire`](Isolator::reacquire) refusals, FIFO, one consumed
    /// per call.
    reacquire_refusals: Mutex<VecDeque<String>>,
    /// MOD-133 D8: scripted [`land`](Isolator::land) answers, FIFO, one consumed per call;
    /// unscripted is `Landed` at the request's last commit, or forty `0`s.
    land_answers: Mutex<VecDeque<std::result::Result<LandOutcome, IsolateError>>>,
    /// MOD-133 D8: every [`land`](Isolator::land) request, in call order.
    land_requests: Mutex<Vec<LandRequest>>,
    /// MOD-133 M3 D3: every [`reconcile_onto`](Isolator::reconcile_onto) call's winner and run
    /// branches (`None` for a plain `reconcile`), in call order; kept apart from
    /// [`reconciles`](Self::reconciles) and the call log so their shapes do not change.
    reconcile_onto_log: Mutex<Vec<ReconcileOnto>>,
    /// MOD-166 D7: the paths [`paths_at`](Isolator::paths_at) answers missing, at any commit of
    /// any repo; every other path is held.
    missing_paths: Mutex<BTreeSet<String>>,
    /// MOD-166 M1 F2: the paths [`paths_at`](Isolator::paths_at) answers missing in one repo
    /// only, at any of its commits.
    missing_paths_in: Mutex<BTreeMap<RepoId, BTreeSet<String>>>,
    /// MOD-166 M1 F2: when set, every [`paths_at`](Isolator::paths_at) call answers
    /// `Err(IsolateError::Git(reason))` (still recorded).
    paths_at_error: Mutex<Option<String>>,
    /// MOD-166 M1 F2: when set, every [`paths_at`](Isolator::paths_at) call answers these paths,
    /// whatever it was asked (still recorded), so a case can hand the engine a pin the store
    /// refuses.
    paths_at_answer: Mutex<Option<Vec<String>>>,
    /// MOD-166 D7: every [`paths_at`](Isolator::paths_at) call's `(repo, commit, paths)`, in call
    /// order.
    paths_at_requests: Mutex<Vec<(RepoId, String, Vec<String>)>>,
    /// MOD-166 D8: the view [`pin_view`](Isolator::pin_view) answers, whatever it was asked;
    /// unscripted the fake has no checkout and answers `None`.
    pin_view_answer: Mutex<Option<PinView>>,
    /// MOD-166 D8: every [`pin_view`](Isolator::pin_view) call's `(repo, default branch, pinned
    /// commit, paths)`, in call order.
    pin_view_requests: Mutex<Vec<PinViewRequest>>,
    /// MOD-145 P7: the repos [`script_folders`](Self::script_folders) made plain folders.
    folders: Mutex<BTreeSet<RepoId>>,
    /// MOD-145 P13: scripted [`sync_folders`](Isolator::sync_folders) answers, FIFO, one consumed
    /// per logged call; `Err` is a scripted refusal.
    folder_syncs: Mutex<VecDeque<std::result::Result<Vec<FolderSync>, String>>>,
}

/// One [`pin_view`](Isolator::pin_view) call as [`FakeIsolator`] saw it: `(repo, default branch,
/// pinned commit, paths)`.
pub type PinViewRequest = (RepoId, String, String, Vec<String>);

/// One [`reconcile_onto`](Isolator::reconcile_onto) call as [`FakeIsolator`] saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOnto {
    /// The winner.
    pub winner: StepId,
    /// `onto`, owned: the run and its run branch per repo; `None` for a plain `reconcile`.
    pub onto: Option<(RunId, BTreeMap<RepoId, String>)>,
}

/// One scripted `premerge` answer (by part key, blueprint P-15: part step ids are minted at
/// admission, after a case starts its run).
#[derive(Debug, Clone)]
enum PremergeScript {
    /// The default report, with `key` `Conflicted { paths }` in every repo it committed in and
    /// the later parts that committed there `NotAttempted`.
    Conflict { key: String, paths: Vec<String> },
    /// `Err(IsolateError::Refused(reason))`.
    Refuse(String),
}

/// Takes the entry for the 1-based `call` out of `stalls` (one-shot), answering its signal.
fn stall_at(stalls: &Mutex<Vec<(u32, Arc<Notify>)>>, call: u32) -> Option<Arc<Notify>> {
    let mut stalls = stalls
        .lock()
        .expect("no panic holds the fake isolator's lock");
    let at = stalls.iter().position(|(n, _)| *n == call)?;
    Some(stalls.remove(at).1)
}

/// One [`FakeIsolator`] call, as [`FakeIsolator::call_log`] records it (MOD-138 M3 T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolatorCall {
    /// `prepare` for the step.
    Prepare(StepId),
    /// `capture` for the step.
    Capture(StepId),
    /// `reconcile` with the step as the winner.
    Reconcile(StepId),
    /// `reset` of the step's trees.
    Reset(StepId),
    /// The run-terminal `cleanup`.
    Cleanup(RunId),
    /// `release` of the run's guards.
    Release(RunId),
    /// MOD-139 M3: `premerge` of the **integrate** step's trees.
    Premerge(StepId),
    /// MOD-139 M3: `unmerged`, the post-check of the **integrate** step.
    Unmerged(StepId),
    /// MOD-125 M3 D5a: `reacquire` of a stopped step's trees.
    Reacquire(StepId),
    /// MOD-133 D8: `land` of one integration record, by its repo.
    Land(RepoId),
    /// MOD-145 P13: `sync_folders` of a step that has a folder row.
    SyncFolders(StepId),
    /// MOD-133 M3 D1: `run_branches`, the ensure of a `pull_request` run's run branches.
    RunBranches,
}

/// Which of a step's two isolator windows is open (MOD-138 M3 T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Window {
    /// `prepare` to `capture`: the step's agent may be working in its trees.
    Tree,
    /// Inside `reconcile`: the step is landing.
    Landing,
}

/// Closes a `reconcile`'s window and its in-progress count on every exit, the stall's drop
/// included.
struct Reconciling<'a> {
    isolator: &'a FakeIsolator,
    winner: StepId,
}

impl Drop for Reconciling<'_> {
    fn drop(&mut self) {
        self.isolator.close_window(self.winner, Window::Landing);
        let mut reconciling = self
            .isolator
            .reconciling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reconciling.0 = reconciling.0.saturating_sub(1);
    }
}

/// One [`diff`](Isolator::diff) call as [`FakeIsolator`] saw it: the `run_step_id` of every tree
/// row, then of every commit row, in the order the engine passed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRequest {
    /// `RunStepTree::run_step_id` per tree row.
    pub trees: Vec<StepId>,
    /// `RunStepCommit::run_step_id` per commit row.
    pub commits: Vec<StepId>,
}

impl Isolator for FakeIsolator {
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        self.prepare_impl(run, step, scope, isolation, slot)
    }

    fn sync_folders<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<FolderSync>> {
        self.sync_folders_impl(step, trees)
    }

    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        self.capture_impl(step, trees)
    }

    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        self.reconcile_onto_impl(winner, trees, siblings, onto)
    }

    fn premerge<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        self.premerge_impl(step, trees, parts)
    }

    fn unmerged<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        self.unmerged_impl(step, trees, heads, parts)
    }

    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        self.base_impl(scope)
    }

    fn run_branches<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        self.run_branches_impl(branches)
    }

    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        self.diff_impl(trees, commits)
    }

    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        self.changed_paths_impl(trees, commits)
    }

    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        self.env_files_impl(cwd, extra_dirs)
    }

    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        self.paths_at_impl(repo, commit, paths)
    }

    fn pin_view<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        self.pin_view_impl(repo, default_branch, pinned, paths)
    }

    fn cleanup<'a>(&'a self, run: RunId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        self.cleanup_impl(run, trees)
    }

    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        self.reset_impl(step, trees)
    }

    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        self.release_impl(run)
    }

    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        self.reacquire_impl(run, step, trees)
    }

    fn land<'a>(&'a self, request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome> {
        self.land_impl(request)
    }
}

/// A [`Verifier`] that spawns nothing and answers what a case queued (plan D41).
///
/// The three outcomes of `docs/ANA-2.md:508-515` are what stage 5 has to be able to be shown, and
/// the only way to show them with a real [`ShellVerifier`](crate::verify::ShellVerifier) is to run
/// a process — which the suite's determinism rules forbid. So a case queues a report and the walk
/// consumes it.
///
/// **An unscripted call answers `None`**, which is not one of the three outcomes: it is "the phase
/// named no `verify_command`", the seeded shape of every phase (`crates/htui-core/src/seed.rs`)
/// and the reason fifteen of the seventeen cases never touch this double. A `None` report writes
/// no `command_run` row and leaves both columns `NULL`, which is exactly what `unavailable` is
/// **not** (T3's finding; `crate::verify`'s module doc).
#[derive(Debug, Default)]
pub struct FakeVerifier {
    /// Scripted reports, FIFO, one consumed per [`run`](Verifier::run) call.
    reports: Mutex<VecDeque<VerifyReport>>,
    /// How many times [`run`](Verifier::run) has been called, unscripted calls included.
    runs: Mutex<u32>,
    /// Every request's step and deadline remainder, in call order.
    remaining: Mutex<Vec<(StepId, Option<std::time::Duration>)>>,
    /// MOD-117 M3 D8: every request's step env names, in call order (names only, never a value).
    envs: Mutex<Vec<Vec<String>>>,
}

impl FakeVerifier {
    /// A fresh verifier: nothing scripted, counter at zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the report the next [`run`](Verifier::run) answers.
    ///
    /// **The blueprint's §7.1 signature takes `Option<VerifyReport>`** and its §7.6 case bodies
    /// pass a bare `VerifyReport`; the two cannot both be right. The bare report wins, because
    /// scripting `None` is indistinguishable from scripting nothing — an unscripted call already
    /// answers `None` — so the `Option` would be a parameter with one reachable meaning.
    pub fn script_report(&self, report: VerifyReport) {
        self.reports
            .lock()
            .expect("no panic holds the fake verifier's lock")
            .push_back(report);
    }

    /// How many times the walk asked this verifier for a report.
    #[must_use]
    pub fn runs(&self) -> u32 {
        *self
            .runs
            .lock()
            .expect("no panic holds the fake verifier's lock")
    }

    /// What was left of each asked step's deadline when its verify started (plan D30), as
    /// `(step, remaining)` in call order: the budget the real verifier would have run under.
    #[must_use]
    pub fn remaining(&self) -> Vec<(StepId, Option<std::time::Duration>)> {
        self.remaining
            .lock()
            .expect("no panic holds the fake verifier's lock")
            .clone()
    }

    /// MOD-117 M3 D8: the names of each request's step env, in call order (empty for a run
    /// without components). Names only: the fake never keeps a value.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn env_names(&self) -> Vec<Vec<String>> {
        self.envs
            .lock()
            .expect("no panic holds the fake verifier's lock")
            .clone()
    }

    /// A `pass` at exit `0`, stamped at the fake driver's own origin so a report and a session row
    /// share one timeline (the [`TestClock`] convention).
    #[must_use]
    pub fn pass() -> VerifyReport {
        Self::report(VerifyOutcome::Pass, Some(0), "ok")
    }

    /// A `fail` at `code`.
    #[must_use]
    pub fn fail(code: i32) -> VerifyReport {
        Self::report(VerifyOutcome::Fail, Some(code), "failed")
    }

    /// An `unavailable` carrying the reason the operator reads out of `command_run.output`.
    #[must_use]
    pub fn unavailable(reason: &str) -> VerifyReport {
        Self::report(VerifyOutcome::Unavailable, None, reason)
    }

    /// The three constructors above, written once.
    fn report(outcome: VerifyOutcome, exit_code: Option<i32>, output: &str) -> VerifyReport {
        VerifyReport {
            outcome,
            exit_code,
            output: output.to_owned(),
            started_at: epoch(),
            finished_at: epoch(),
            truncated: false,
        }
    }
}

impl Verifier for FakeVerifier {
    fn run<'a>(&'a self, request: VerifyRequest) -> VerifierFuture<'a, Option<VerifyReport>> {
        Box::pin(async move {
            self.remaining
                .lock()
                .expect("no panic holds the fake verifier's lock")
                .push((request.step, request.remaining));
            self.envs
                .lock()
                .expect("no panic holds the fake verifier's lock")
                .push(request.env.as_map().keys().cloned().collect());
            *self
                .runs
                .lock()
                .expect("no panic holds the fake verifier's lock") += 1;
            self.reports
                .lock()
                .expect("no panic holds the fake verifier's lock")
                .pop_front()
        })
    }
}

/// The model the fake's stand-in candidate names (plan D20, blueprint A-1).
///
/// `(AGENT_CLAUDE, "sonnet")` is the pair the fixture's own `RUN_1` steps carry
/// (`crates/htui-core/src/fixtures.rs:1428-1438`), so a snapshot resolved by the fake matches the
/// recorded one. It has to be spelled out because `SnapshotCandidate::model` is **not** nullable
/// while `agent.default_model` is, and the seeded `claude` row's is `null` with an empty `models`
/// list (`crates/htui-core/seeds/agent_claude.json`): `graph::candidates` falls through to
/// `NoCandidate` rather than hand a driver an empty string, so a fake that did not name a model
/// would refuse every phase.
const STAND_IN_MODEL: &str = "sonnet";

/// The seven inherent orchestration reads of `MemStore`, as the trait `graph.rs` defines
/// (blueprint F-N).
///
/// Implemented on `MemStore` itself rather than on `&MemStore`: a trait impl on the reference would
/// make the engine's `G` be `&MemStore` and every call site `&&MemStore`. The engine borrows `&G`,
/// so the source is used "over `&MemStore`" exactly as plan D19 says either way. Local trait,
/// foreign type — the orphan rule permits it, and it lives behind `test-support` because
/// `MemStore` is the fake harness's store. Milestone 6's source over a host is
/// `htui_worker::HostGraphs`, a newtype (MOD-41 T6; it was `htui`'s `run_worker::BackendGraphs`):
/// `impl GraphSource for Backend` outside `htui-store` would be an orphan impl (E0117, MOD-4 plan
/// D155).
///
/// Each body calls the *inherent* method of the same name. Method resolution prefers inherent
/// candidates over trait ones, so this is delegation and not recursion — and
/// [`the trait's own unit test`](self) calls all seven through the trait to prove it.
impl GraphSource for MemStore {
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        self.resolve_graph(item).await
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        self.resolve_graph_by_id(graph).await
    }

    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        self.phase_agents(phase).await
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        self.prompt_template(project, name, version).await
    }

    async fn agent(&self, id: AgentId) -> Result<Option<Agent>> {
        Ok(self
            .agents()
            .await?
            .into_iter()
            .map(|summary| summary.agent)
            .find(|agent| agent.id == id))
    }

    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        self.agent_boxes(box_id).await
    }

    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        self.bound_skills(scope).await
    }

    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        self.bound_mcp_servers(scope).await
    }

    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        self.bound_commands(scope).await
    }

    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        self.bound_env_presets(scope).await
    }

    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        self.missing_tags(item, box_id).await
    }

    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        self.box_profile(id).await
    }
}

/// A [`GraphSource`] over `MemStore` with a per-phase candidates map (plan D20).
///
/// **Rungs 1 and 3 of ANA-2 §4.1's candidate chain are both empty on the demo fixture**, which is
/// why this type exists. Rung 1 is `phase_agent`: `MemStore` holds the table since MOD-37 R-6, but
/// the fixture seeds no row, and this source answers rung 1 from its own map regardless. Rung 3 is
/// "the single enabled agent on the box" (plan D62), read from `agent_box`, and the demo fixture
/// seeds no `agent_box` row at all, so a resolution finds no enabled agent on the box.
/// Rung 2 — `project.settings.default_agent_id` — stays real in `graph.rs` and is empty on the
/// fixture too. A resolution with no stand-in would therefore refuse every phase with
/// `NoCandidate`, for a reason that is about the fixture and not about the walk.
///
/// The map is keyed by **phase name** because that is what a case knows; the `PhaseId -> name`
/// index is built as a side effect of [`resolve_graph`](GraphSource::resolve_graph), which
/// `graph::resolve` always calls before it asks for any phase's candidates.
#[derive(Debug)]
pub struct FakeGraphSource<'a> {
    store: &'a MemStore,
    /// Explicit per-phase candidates; an empty vec is "this phase has none" (the rung-4 case).
    candidates: BTreeMap<String, Vec<(AgentId, String)>>,
    /// What every phase the map does not name resolves to.
    fallback: Vec<(AgentId, String)>,
    /// Learned from `resolve_graph`, so `phase_agents` can answer by name.
    names: Mutex<BTreeMap<PhaseId, String>>,
    /// Template names whose body answers [`REFUSED_TEMPLATE_BODY`] (MOD-4 plan D162).
    refused: BTreeSet<String>,
    /// Template names this source answers `None` for, as if the project had no such row.
    missing: BTreeSet<String>,
    /// MOD-44 M3 P48: every [`box_profile`](GraphSource::box_profile) read, counted. Shared with
    /// the [`FakeOrchestrator`] that built this source.
    profile_reads: Arc<AtomicUsize>,
}

impl<'a> FakeGraphSource<'a> {
    /// A source over `store` where every phase resolves to `(AGENT_CLAUDE, "sonnet")`.
    #[must_use]
    pub fn new(store: &'a MemStore) -> Self {
        Self {
            store,
            candidates: BTreeMap::new(),
            fallback: vec![(ids::AGENT_CLAUDE, STAND_IN_MODEL.to_owned())],
            names: Mutex::new(BTreeMap::new()),
            refused: BTreeSet::new(),
            missing: BTreeSet::new(),
            profile_reads: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Name `phase`'s candidates explicitly, in preference order.
    #[must_use]
    pub fn with_candidates(mut self, phase: &str, agents: Vec<(AgentId, &str)>) -> Self {
        self.candidates.insert(
            phase.to_owned(),
            agents
                .into_iter()
                .map(|(id, model)| (id, model.to_owned()))
                .collect(),
        );
        self
    }

    /// Give `phase` no candidate at all: `graph::resolve` then walks to rung 2, finds the demo
    /// project names no `default_agent_id` either, and refuses with `ResolveError::NoCandidate` —
    /// ANA-2 §4.1's rung 4 (`docs/ANA-2.md:288`).
    #[must_use]
    pub fn without_candidates(mut self, phase: &str) -> Self {
        self.candidates.insert(phase.to_owned(), Vec::new());
        self
    }

    /// The candidates registered for a phase id, by the name `resolve_graph` learned for it.
    ///
    /// A phase id this source has never seen answers the fallback: the alternative is a silent
    /// empty walk, which is the failure mode plan D20 exists to prevent.
    fn registered(&self, phase: PhaseId) -> Vec<(AgentId, String)> {
        let names = self
            .names
            .lock()
            .expect("no panic holds the fake source's lock");
        names
            .get(&phase)
            .and_then(|name| self.candidates.get(name))
            .unwrap_or(&self.fallback)
            .clone()
    }
}

impl GraphSource for FakeGraphSource<'_> {
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        let resolved = GraphSource::resolve_graph(self.store, item).await?;
        if let Some(graph) = &resolved {
            let mut names = self
                .names
                .lock()
                .expect("no panic holds the fake source's lock");
            for row in &graph.phases {
                names.insert(row.phase.id, row.phase.name.clone());
            }
        }
        Ok(resolved)
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        let resolved = GraphSource::resolve_graph_by_id(self.store, graph).await?;
        if let Some(graph) = &resolved {
            let mut names = self
                .names
                .lock()
                .expect("no panic holds the fake source's lock");
            for row in &graph.phases {
                names.insert(row.phase.id, row.phase.name.clone());
            }
        }
        Ok(resolved)
    }

    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        Ok(self
            .registered(phase)
            .into_iter()
            .enumerate()
            .map(|(position, (agent_id, model))| PhaseAgent {
                phase_id: phase,
                position: i32::try_from(position).expect("a handful of candidates"),
                agent_id,
                model,
            })
            .collect())
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        if self.missing.contains(name) {
            return Ok(None);
        }
        let template = GraphSource::prompt_template(self.store, project, name, version).await?;
        Ok(template.map(|mut template| {
            if self.refused.contains(name) {
                REFUSED_TEMPLATE_BODY.clone_into(&mut template.body);
            }
            template
        }))
    }

    async fn agent(&self, id: AgentId) -> Result<Option<Agent>> {
        GraphSource::agent(self.store, id).await
    }

    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        GraphSource::agent_boxes(self.store, box_id).await
    }

    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        GraphSource::bound_skills(self.store, scope).await
    }

    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        GraphSource::bound_mcp_servers(self.store, scope).await
    }

    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        GraphSource::bound_commands(self.store, scope).await
    }

    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        GraphSource::bound_env_presets(self.store, scope).await
    }

    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        GraphSource::missing_tags(self.store, item, box_id).await
    }

    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        self.profile_reads.fetch_add(1, Ordering::SeqCst);
        GraphSource::box_profile(self.store, id).await
    }
}

/// One phase attempt's scripted behaviour: what the driver plays, and what the step "produced".
///
/// The `output` half is plan D13's, and it is the reason the engine writes no document ever: stage
/// 5 requires one and criterion 1 asserts four, but `document_write` is MOD-11's and MOD-11 is
/// blocked on MOD-4 (ANA-2 risk 4, `docs/ANA-2.md:2067`). Putting the stand-in producer in the
/// harness rather than in `engine.rs` keeps that gap honest: nothing in the engine will have to be
/// removed when MOD-11 lands.
#[derive(Debug, Clone)]
pub struct ScriptedStep {
    /// What `FakeDriver` plays for this attempt's session.
    pub script: Script,
    /// The body of the document written after `Done`, or `None` for a step that produced nothing.
    pub output: Option<String>,
    /// When set, no session is opened at all: [`FakeOrchestrator::driver_for`] hands out a driver
    /// whose `start` refuses with `DriverError::Spawn(reason)` (ANA-2 `:639`'s "spawn failure").
    pub spawn_failure: Option<String>,
}

impl ScriptedStep {
    /// The happy path: one turn ending `Done { EndTurn }`, and a document with `body`.
    #[must_use]
    pub fn done_with_output(body: &str) -> Self {
        Self {
            script: Self::ends(StopReason::EndTurn),
            output: Some(body.to_owned()),
            spawn_failure: None,
        }
    }

    /// MOD-42: one turn that asks for `request`'s call and parks on it — `ToolCall`, then
    /// `ParkPermission(request)`, then `Done { EndTurn }` once answered — and a document with
    /// `body`. The `ToolCall` (an `execute`) carries `request.tool_call_id`, or `call-1`.
    #[must_use]
    pub fn parks(request: PermissionRequestEvent, body: &str) -> Self {
        let call = request
            .tool_call_id
            .clone()
            .unwrap_or_else(|| "call-1".to_owned());
        Self::parks_on(
            ToolCallEvent {
                tool_call_id: call,
                title: "run the suite".to_owned(),
                tool_kind: ToolKind::Execute,
                input: serde_json::json!({ "command": "cargo test" }),
                locations: Vec::new(),
            },
            request,
            body,
        )
    }

    /// [`parks`](Self::parks) on a call of the case's own (MOD-11 R1 M2: one of htui's tools):
    /// `call`, then `request`, then `Done { EndTurn }`, and a document with `body`.
    #[must_use]
    pub fn parks_on(call: ToolCallEvent, request: PermissionRequestEvent, body: &str) -> Self {
        Self {
            script: Script::one_turn(vec![
                ScriptEvent::Emit(DriverEvent::ToolCall(call)),
                ScriptEvent::ParkPermission(request),
                ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                })),
            ]),
            output: Some(body.to_owned()),
            spawn_failure: None,
        }
    }

    /// The happy path with a price: one `usage` report of `cost_micros` USD micros, then `Done {
    /// EndTurn }`, and a document with `body`.
    ///
    /// The recorder sums the report into `run_step.usage["cost_micros"]`, which is the figure
    /// `select::run_spend` reads back — so this is how a case gives a run a spend for stage 1's
    /// cap and budget rules (plan D60 rules 2 and 5) to compare against.
    #[must_use]
    pub fn done_costing(body: &str, cost_micros: i64) -> Self {
        Self {
            script: Script::one_turn(vec![
                ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
                    cost_micros: Some(cost_micros),
                    ..UsageEvent::default()
                })),
                ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                })),
            ]),
            output: Some(body.to_owned()),
            spawn_failure: None,
        }
    }

    /// A step whose driver never starts: ANA-2 `:639`'s **spawn failure**.
    ///
    /// `FakeDriver` cannot express this — its `start` refuses only for an empty prompt or a script
    /// it has already played (`crates/htui-agent/src/fake.rs:166-180`), and neither is reachable
    /// from a walk — so the orchestrator hands out a [`RefusingDriver`] instead. The script is
    /// still carried and is simply never pulled, which is what a process that failed to spawn
    /// leaves behind.
    #[must_use]
    pub fn refusing_to_start(reason: &str) -> Self {
        Self {
            script: Self::ends(StopReason::EndTurn),
            output: None,
            spawn_failure: Some(reason.to_owned()),
        }
    }

    /// A judge call's verdict (plan D52): a paragraph, then exactly one fenced `json` block
    /// `{ "winner": <winner>, "reasons": { "<i>": "<reason>" } }`, and nothing after it — the
    /// shape the seeded judge body asks for (`crates/htui-core/src/prompt/defaults.rs:189-190`).
    #[must_use]
    pub fn judge(winner: i32, reasons: &[(i32, &str)]) -> Self {
        let reasons: serde_json::Map<String, serde_json::Value> = reasons
            .iter()
            .map(|(index, reason)| (index.to_string(), serde_json::Value::from(*reason)))
            .collect();
        let verdict = serde_json::json!({ "winner": winner, "reasons": reasons });
        Self::done_with_output(&format!(
            "The candidates were compared on the task, their verification and their diffs.\n\n\
             ```json\n{verdict}\n```"
        ))
    }

    /// A turn that ends cleanly and writes nothing: the `missing_output` path (`:430`).
    #[must_use]
    pub fn done_without_output() -> Self {
        Self {
            script: Self::ends(StopReason::EndTurn),
            output: None,
            spawn_failure: None,
        }
    }

    /// A `review` document whose body opens with ANA-5's three-line front matter.
    ///
    /// The grammar is fixed by `docs/ANA-5.md:1327-1331` and is exactly three lines — `---`,
    /// `verdict: <approve|request-changes>`, `---` — at the very start of the body, with no other
    /// keys. `verdict` is taken as given rather than typed, so a case can script a malformed one
    /// and pin plan D10's rule, which is that **only an exact `request-changes` rejects**: front
    /// matter that is absent, unparseable or carries any other value settles `ok` and the value is
    /// recorded verbatim for the operator. Silence is not a rejection — treating it as one would
    /// spend `R-ORCH-3`'s retry budget on a parse bug.
    #[must_use]
    pub fn review(verdict: &str, body: &str) -> Self {
        Self {
            script: Self::ends(StopReason::EndTurn),
            output: Some(format!("---\nverdict: {verdict}\n---\n{body}")),
            spawn_failure: None,
        }
    }

    /// A turn that ends on a stop reason ANA-2 `:439` settles `failed`: `Refusal`, `MaxTokens` or
    /// `MaxTurnRequests`.
    #[must_use]
    pub fn failing(stop: StopReason) -> Self {
        Self {
            script: Self::ends(stop),
            output: None,
            spawn_failure: None,
        }
    }

    /// A turn that emits `DriverEvent::Error` and then **no** `done`.
    ///
    /// The missing `done` is deliberate: `FakeDriver` answers the pull past the end of a turn with
    /// `DriverError::Transport` (`crates/htui-agent/src/fake.rs:426-428`), so this drives settle's
    /// first rule — a driver result that is `Err`, which §5.3 says a closed stream is — as well as
    /// leaving the error row ANA-2 `:439` names.
    #[must_use]
    pub fn erroring(code: &str, message: &str) -> Self {
        Self {
            script: Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Error(ErrorEvent {
                code: code.to_owned(),
                message: message.to_owned(),
            }))]),
            output: None,
            spawn_failure: None,
        }
    }

    /// One turn whose only event is `done`.
    fn ends(stop: StopReason) -> Script {
        Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: stop,
        }))])
    }
}

/// An [`AgentDriver`] that refuses to open a session at all (ANA-2 `:639`, "spawn failure").
///
/// It exists because `FakeDriver` cannot be made to refuse a *first* `start` from inside a walk,
/// and because `crates/htui-agent` is not this milestone's to edit. Everything but `start` is the
/// fake's: the name and the capability profile, so stage 1's interlock reads the same profile it
/// would have read for a driver that works.
#[derive(Debug)]
pub struct RefusingDriver {
    name: String,
    caps: DriverCaps,
    reason: String,
}

impl AgentDriver for RefusingDriver {
    fn name(&self) -> &str {
        &self.name
    }

    fn caps(&self) -> DriverCaps {
        self.caps
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        let reason = self.reason.clone();
        Box::pin(async move {
            drop((spec, prompt));
            Err(DriverError::Spawn(reason))
        })
    }
}

/// MOD-11 B-9: the engine tests' [`ToolHost`]. It speaks no MCP and does no I/O (H-20): `open`
/// records the [`ToolScope`], counts the lease live until it drops, and lends a spec whose
/// [`FAKE_TOKEN_ENV`] names the scope ([`scope_for_token`](Self::scope_for_token)); a
/// `Transport::Cli` scope also gets a prompt port (B-21), whose asking end is dropped.
#[derive(Debug, Default)]
pub struct FakeToolHost {
    opened: Mutex<Vec<ToolScope>>,
    live: Arc<AtomicUsize>,
    fail: Mutex<Option<ToolHostError>>,
    closed: AtomicBool,
    portless: AtomicBool,
    advertised: Mutex<Vec<String>>,
    relay: Mutex<Option<String>>,
    relayed: Mutex<Vec<RelayedCall>>,
    shells: Mutex<Vec<bool>>,
    steps: Mutex<Vec<StepEnvSeen>>,
}

/// MOD-117 M3 D8: what one [`ToolHost::open_step`] call the [`FakeToolHost`] saw of its env.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepEnvSeen {
    /// The env's names, sorted; never a value.
    pub names: Vec<String>,
    /// Whether the env came with a mask over its passwords.
    pub masked: bool,
}

/// MOD-44 M2 P24: one [`ToolHost::relayed`] call the [`FakeToolHost`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayedCall {
    /// The spec's server name.
    pub server: String,
    /// The binary the agent on the target starts.
    pub binary: String,
    /// The address it dials.
    pub address: String,
}

impl ToolHost for FakeToolHost {
    fn open(&self, scope: ToolScope) -> std::result::Result<ToolLease, ToolHostError> {
        self.open_impl(scope)
    }

    fn open_placed(
        &self,
        scope: ToolScope,
        shell: Option<Arc<dyn crate::verify::CommandShell>>,
    ) -> std::result::Result<ToolLease, ToolHostError> {
        self.open_placed_impl(scope, shell)
    }

    fn open_step(
        &self,
        scope: ToolScope,
        shell: Option<Arc<dyn crate::verify::CommandShell>>,
        env: crate::secrets::StepEnv,
    ) -> std::result::Result<ToolLease, ToolHostError> {
        self.open_step_impl(scope, shell, env)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    fn relay_address(&self) -> std::result::Result<Option<String>, ToolHostError> {
        self.relay_address_impl()
    }

    fn relayed(&self, spec: &McpServerSpec, binary: &str, address: &str) -> McpServerSpec {
        self.relayed_impl(spec, binary, address)
    }
}

/// MOD-11 B-9: a session that writes its output document **through its scope's fence** when it
/// starts — what the agent's `document_write` call does — then plays its script.
///
/// The scope is the one the lease's token names on the [`FakeToolHost`]; a spec with no server
/// (no host) writes nothing and records a refusal. With `steal`, the run's lease is first lapsed and
/// taken by a stranger, so the write is fenced (I-3).
#[derive(Debug)]
struct ToolWriting {
    inner: FakeDriver,
    store: MemStore,
    clock: TestClock,
    host: Option<Arc<FakeToolHost>>,
    body: String,
    steal: Option<Uuid>,
    outcomes: Arc<Mutex<Vec<ToolWrite>>>,
}

impl ToolWriting {
    /// The write `document_write` would make for `spec`'s session.
    async fn write(&self, spec: &SessionSpec) -> ToolWrite {
        let scope = spec
            .mcp
            .first()
            .and_then(|server| server.env.get(FAKE_TOKEN_ENV))
            .zip(self.host.as_ref())
            .and_then(|(token, host)| host.scope_for_token(token))
            .ok_or_else(|| StoreError::Constraint("no htui server on this session".to_owned()))?;
        let (Some(item), Some(kind)) = (scope.item_id, scope.output_kind.clone()) else {
            return Err(StoreError::Constraint(
                "document_write is not advertised to this session".to_owned(),
            ));
        };
        if let Some(owner) = self.steal {
            let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
            self.store
                .refresh_lease(scope.run_id, owner, TimeDelta::zero())
                .await?;
            self.store
                .take_lease(scope.run_id, scope.box_id, Uuid::now_v7(), ttl)
                .await?;
        }
        self.store
            .write_step_document(
                scope.fence,
                NewDocument {
                    id: DocumentId::new(),
                    item_id: item,
                    kind: kind.clone(),
                    title: kind,
                    body: self.body.clone(),
                    produced_by_step_id: Some(scope.step_id),
                    created_by: scope.user,
                    created_at: self.clock.now(),
                },
            )
            .await
    }
}

impl AgentDriver for ToolWriting {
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
            let outcome = self.write(&spec).await;
            self.outcomes
                .lock()
                .expect("no panic holds the fake orchestrator's lock")
                .push(outcome);
            self.inner.start(spec, prompt).await
        })
    }
}

/// How far [`FakeOrchestrator::restarted`] moves the clock past the crashed process's: ten
/// minutes, above every seeded (`lease_ttl_seconds = 120`) and fallback TTL, so every lease the
/// first process wrote has expired when the second one looks (plan D118).
pub const RESTART_GAP: TimeDelta = TimeDelta::minutes(10);

/// What [`FakeOrchestrator`] scripts by: `(phase, attempt)` and, for one session of a group,
/// `(fanout_index, call)` (plan D68).
type ScriptKey = (String, i32, Option<(i32, u32)>);

/// A [`SessionKey`] owned: `(phase, attempt, fanout_index, call)` (MOD-11 D9's per-key handles).
type OwnedKey = (String, i32, i32, u32);

/// `key`, owned.
fn owned(key: &SessionKey<'_>) -> OwnedKey {
    (
        key.phase.to_owned(),
        key.attempt,
        key.fanout_index,
        key.call,
    )
}

/// What [`FakeOrchestrator::writes_through_tools`] recorded: one `Ok` per landed write, the
/// store's refusal otherwise.
pub type ToolWrite = std::result::Result<Document, StoreError>;

/// The env key the [`FakeToolHost`]'s lease carries its token under, as `htui_mcp`'s does.
pub const FAKE_TOKEN_ENV: &str = "HTUI_MCP_TOKEN";

/// The env key the [`FakeToolHost`]'s lease carries its address under, as `htui_mcp`'s does.
pub const FAKE_ADDR_ENV: &str = "HTUI_MCP_ADDR";

/// One session's stall (blueprint A-2; MOD-40 T2): whether the document is written first, the
/// signal raised when the session stalls, and, for a suspend, the signal that wakes it.
type Stall = (bool, Arc<Notify>, Option<Arc<Notify>>);

/// MOD-42: the engines' policy and control lookups (plan D9, D10), owned so `fake_parts` can lend
/// them for `'a`.
struct Relays {
    signal: watch::Sender<Signal>,
    policies: Arc<Mutex<BTreeMap<AgentId, PermissionPolicy>>>,
    policy: Box<dyn Fn(AgentId) -> PermissionPolicy + Send + Sync>,
    control: Box<dyn Fn(RunId) -> Control + Send + Sync>,
}

impl Relays {
    /// One process's lookups over `policies`, with no signal sent.
    fn new(policies: Arc<Mutex<BTreeMap<AgentId, PermissionPolicy>>>) -> Self {
        let (signal, receiver) = watch::channel(Signal::Run);
        let read = Arc::clone(&policies);
        Self {
            signal,
            policies,
            policy: Box::new(move |agent| {
                read.lock()
                    .expect("no panic holds the fake orchestrator's lock")
                    .get(&agent)
                    .cloned()
                    .unwrap_or_default()
            }),
            control: Box::new(move |_run| Control::new(receiver.clone())),
        }
    }
}

impl core::fmt::Debug for Relays {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Relays")
            .field("signal", &*self.signal.borrow())
            .field("policies", &self.policies)
            .finish_non_exhaustive()
    }
}

/// The root [`FakeTargets::clone_path`] hangs a target's run root from. Nothing ever creates it.
const FAKE_TARGET_ROOT: &str = "/fake/targets";

/// One [`FakeTargets`] call, as [`FakeTargets::calls`] records it (MOD-132 M2 P3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetCall {
    /// `prepare` on the target, with its request.
    Prepare {
        /// `binding.target.id`.
        target: TargetId,
        /// The request.
        req: PrepareRepo,
    },
    /// `collect` from the target, with its request.
    Collect {
        /// `binding.target.id`.
        target: TargetId,
        /// The request.
        req: CollectRepo,
    },
}

/// One lifecycle call of [`FakeTargets`], as [`FakeTargets::lifecycle`] records it (MOD-44 P10).
/// Kept apart from [`TargetCall`], so every exact [`FakeTargets::calls`] assertion holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCall {
    /// `open` of the run's place on the target.
    Open {
        /// `binding.target.id`.
        target: TargetId,
        /// The run.
        run: RunId,
        /// [`FakeTargets::calls`]`.len()` when it was made: `0` is before the first prepare.
        after_calls: usize,
    },
    /// `release` of the run's place.
    Release {
        /// The run.
        run: RunId,
    },
}

/// What [`FakeTargets`]' lifecycle answers next (MOD-44 P10).
#[derive(Debug, Default)]
struct HostScript {
    /// One-shot refusals of the next `open`s, FIFO.
    open: VecDeque<String>,
    /// One-shot refusals of the next `release`s, FIFO.
    release: VecDeque<String>,
    /// One-shot refusals of the next `held`s, FIFO.
    held_refusals: VecDeque<String>,
    /// What `held` answers: every opened or [`FakeTargets::hold`] run not released since, with
    /// the server id (`htui.server`) of the handle that opened or held it when scoped.
    held: Vec<(RunId, Option<String>)>,
}

/// One repo's script in [`FakeTargets`].
#[derive(Debug, Clone, Default)]
struct TargetScript {
    /// What every `prepare` of the repo answers; `None` is [`FakeTargets::base_of`].
    prepare: Option<std::result::Result<Seeded, String>>,
    /// What the next `collect`s answer, FIFO; empty is `Created` at [`FakeTargets::tip_of`].
    collects: VecDeque<std::result::Result<CollectOutcome, String>>,
}

/// A [`ComposeCli`] that runs nothing (MOD-117 M3): it answers from a script per verb (`up`,
/// `stop`, `ps`, `ps-labels`, `rm`) and records every call, its env values included.
///
/// A verb's answers are FIFO, and its last one stays: once a verb has one answer left, every
/// later call gets it. An unscripted verb exits 0 with nothing said. [`missing`](Self::missing)
/// is a box with no docker CLI: every call answers [`ComposeError::NoDocker`].
#[derive(Debug, Default)]
pub struct FakeCompose {
    answers: Mutex<BTreeMap<&'static str, VecDeque<std::result::Result<ExecOutput, ComposeError>>>>,
    calls: Mutex<Vec<ComposeCall>>,
    missing: bool,
}

impl FakeCompose {
    /// A fresh fake: nothing scripted, nothing called, docker present.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A box without docker: every call is [`ComposeError::NoDocker`] with
    /// [`no_docker_cli`](htui_agent::docker::no_docker_cli)'s sentence.
    #[must_use]
    pub fn missing() -> Self {
        Self {
            missing: true,
            ..Self::default()
        }
    }

    /// Queue `answer` for the next call of `verb`.
    pub fn answer(
        &self,
        verb: &'static str,
        answer: std::result::Result<ExecOutput, ComposeError>,
    ) {
        self.answers
            .lock()
            .expect("no panic holds the fake compose's lock")
            .entry(verb)
            .or_default()
            .push_back(answer);
    }

    /// Every call, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<ComposeCall> {
        self.calls
            .lock()
            .expect("no panic holds the fake compose's lock")
            .clone()
    }

    /// The value call `index` added to the environment as `name`; `None` when it added none, or
    /// there is no such call.
    #[must_use]
    pub fn env_of(&self, index: usize, name: &str) -> Option<String> {
        let calls = self
            .calls
            .lock()
            .expect("no panic holds the fake compose's lock");
        calls
            .get(index)?
            .env
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str().to_owned())
    }
}

impl ComposeCli for FakeCompose {
    fn run<'a>(
        &'a self,
        call: &'a ComposeCall,
    ) -> OpsFuture<'a, std::result::Result<ExecOutput, ComposeError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .expect("no panic holds the fake compose's lock")
                .push(call.clone());
            if self.missing {
                return Err(ComposeError::NoDocker(htui_agent::docker::no_docker_cli(
                    "no `docker` on PATH",
                )));
            }
            let mut answers = self
                .answers
                .lock()
                .expect("no panic holds the fake compose's lock");
            let Some(queue) = answers.get_mut(call.verb) else {
                return Ok(ExecOutput {
                    code: Some(0),
                    ..ExecOutput::default()
                });
            };
            if queue.len() > 1 {
                queue.pop_front().expect("more than one answer")
            } else {
                queue
                    .front()
                    .cloned()
                    .expect("a verb's queue is never empty")
            }
        })
    }
}

/// What a [`FakeComponentOps`] answers: the layer's vars and passwords, or the refusal
/// ([`BringUpError::Refused`]) or the passing failure ([`BringUpError::Unavailable`]).
pub type ScriptedComponents =
    std::result::Result<(BTreeMap<String, String>, BTreeMap<String, String>), BringUpError>;

/// A [`ComponentOps`] that starts nothing (MOD-117 M3): every call answers its one scripted
/// answer, a fresh [`ComponentsUp`] each time (`ResolvedSecrets` is not `Clone`) whose `started`
/// is the request's instance labels, and records `(run, project, services)`. The default answers
/// an empty layer.
#[derive(Debug)]
pub struct FakeComponentOps {
    answer: Mutex<ScriptedComponents>,
    calls: Mutex<Vec<(RunId, ProjectId, Vec<String>)>>,
    /// MOD-117 M3 T4a: each call's member projects (by id) and folder row, in call order.
    lent: Mutex<Vec<(Vec<ProjectId>, Option<htui_core::model::WorkspaceBoxPath>)>>,
}

impl Default for FakeComponentOps {
    fn default() -> Self {
        Self::script(Ok((BTreeMap::new(), BTreeMap::new())))
    }
}

impl FakeComponentOps {
    /// A fake that answers an empty layer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A fake that answers `answer` on every call.
    #[must_use]
    pub fn script(answer: ScriptedComponents) -> Self {
        Self {
            answer: Mutex::new(answer),
            calls: Mutex::new(Vec::new()),
            lent: Mutex::new(Vec::new()),
        }
    }

    /// A fake whose layer is `vars` and the passwords `secrets`.
    #[must_use]
    pub fn answering(vars: BTreeMap<String, String>, secrets: BTreeMap<String, String>) -> Self {
        Self::script(Ok((vars, secrets)))
    }

    /// A fake that refuses every bring-up with `reason` ([`BringUpError::Refused`]).
    #[must_use]
    pub fn refusing(reason: &str) -> Self {
        Self::script(Err(BringUpError::Refused(reason.to_owned())))
    }

    /// A fake whose every bring-up finds something out of reach, `reason`
    /// ([`BringUpError::Unavailable`]): the walk is retried later (MOD-117 M3 R-D2).
    #[must_use]
    pub fn unavailable(reason: &str) -> Self {
        Self::script(Err(BringUpError::Unavailable(reason.to_owned())))
    }

    /// Every call's `(run, project, services)`, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<(RunId, ProjectId, Vec<String>)> {
        self.calls
            .lock()
            .expect("no panic holds the fake component ops' lock")
            .clone()
    }

    /// Every call's bound member projects (by id) and this box's folder row, in call order
    /// (MOD-117 M3 D9: what the engine lends [`BringUp`]).
    #[must_use]
    pub fn lent(&self) -> Vec<(Vec<ProjectId>, Option<htui_core::model::WorkspaceBoxPath>)> {
        self.lent
            .lock()
            .expect("no panic holds the fake component ops' lock")
            .clone()
    }
}

impl ComponentOps for FakeComponentOps {
    fn bring_up<'a>(
        &'a self,
        req: &'a BringUp<'a>,
    ) -> OpsFuture<'a, std::result::Result<ComponentsUp, BringUpError>> {
        Box::pin(async move {
            let services = req
                .instances
                .iter()
                .flat_map(|instance| instance.services.iter().cloned())
                .collect();
            self.calls
                .lock()
                .expect("no panic holds the fake component ops' lock")
                .push((req.run, req.project.id, services));
            self.lent
                .lock()
                .expect("no panic holds the fake component ops' lock")
                .push((
                    req.members.iter().map(|member| member.id).collect(),
                    req.folder_row.cloned(),
                ));
            let (vars, secrets) = self
                .answer
                .lock()
                .expect("no panic holds the fake component ops' lock")
                .clone()?;
            Ok(ComponentsUp {
                layer: ComponentLayer {
                    vars,
                    secrets: htui_core::secret::ResolvedSecrets::new(secrets),
                },
                started: req
                    .instances
                    .iter()
                    .map(|instance| instance.label(req.set))
                    .collect(),
            })
        })
    }
}

/// A [`TargetOps`] that touches no target (MOD-132 M2 P3): it answers from a script per repo and
/// logs every call.
///
/// Unscripted, `prepare` seeds at [`base_of`](Self::base_of) and `collect` creates the local
/// branch at [`tip_of`](Self::tip_of): a driven run's happy path. A scripted refusal is
/// [`ChannelError::Unreachable`](htui_agent::target_channel::ChannelError::Unreachable) of the
/// reason, so its sentence is the reason exactly.
///
/// MOD-44 P10: `open`, `release` and `held` are logged apart, in [`lifecycle`](Self::lifecycle).
/// Unscripted, `open` and `release` answer `Ok`; an opened run is held until released.
///
/// MOD-44 P28: `place` answers `None` (the run's trees and sessions are on this box), so
/// MOD-132's and M1's cases keep their meaning, unless [`with_place`](Self::with_place) gives it
/// one.
#[derive(Debug, Default)]
pub struct FakeTargets {
    scripts: Mutex<BTreeMap<RepoId, TargetScript>>,
    calls: Mutex<Vec<TargetCall>>,
    host: Arc<Mutex<HostScript>>,
    server: Option<String>,
    lifecycle: Mutex<Vec<HostCall>>,
    place: Option<RunPlace>,
    /// One-shot refusals of the next `place`s, FIFO (MOD-44 P28).
    place_refusals: Mutex<VecDeque<String>>,
    /// MOD-47 M3 T6: what the next `stage_collect`s answer, FIFO; empty is `NotNeeded`.
    staged: Mutex<VecDeque<std::result::Result<StagedCollect, CollectRefusal>>>,
    /// MOD-47 M3 T6: every `stage_collect`, kept apart from [`TargetCall`] so every exact
    /// [`calls`](Self::calls) assertion (and every exhaustive match on it) holds.
    stage_calls: Mutex<Vec<(TargetId, CollectRepo)>>,
}

impl TargetOps for FakeTargets {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.clone_path_impl(binding, dir)
    }

    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, std::result::Result<Seeded, PrepareRefusal>> {
        Box::pin(std::future::ready(self.answer_prepare(binding, req)))
    }

    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, std::result::Result<CollectOutcome, CollectRefusal>> {
        Box::pin(std::future::ready(self.answer_collect(binding, req)))
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, std::result::Result<(), String>> {
        Box::pin(std::future::ready(self.answer_open(binding, run)))
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, std::result::Result<(), String>> {
        Box::pin(std::future::ready(self.answer_release(run)))
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, std::result::Result<Vec<RunId>, String>> {
        Box::pin(std::future::ready(self.answer_held()))
    }

    fn place<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, std::result::Result<Option<RunPlace>, String>> {
        self.place_impl(_binding, _run, _repos)
    }

    fn stage_collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, std::result::Result<StagedCollect, CollectRefusal>> {
        Box::pin(std::future::ready(self.answer_stage(binding, req)))
    }
}

/// `MemStore` + `FakeDriver` + [`FakeIsolator`] + [`TestClock`] + [`FakeGraphSource`], which is
/// ANA-2's own description of the fake orchestrator (`docs/ANA-2.md:1764-1766`).
///
/// The store handle reads [`clock`](Self::clock) (MOD-40 plan D11), so a lease the walk takes
/// expires by the clock the case moves.
///
/// **`dispatch` is T4's.** Everything the walk needs from the harness is here and is public —
/// [`graphs`](Self::graphs), [`driver_for`](Self::driver_for), [`after_done`](Self::after_done),
/// [`box_id`](Self::box_id), [`user`](Self::user), [`owner`](Self::owner) — so T4 builds an
/// `Engine` over borrowed parts and forwards to it, rather than re-deciding any of this.
#[derive(Debug)]
pub struct FakeOrchestrator {
    /// The store every case asserts against. Fresh per case, so `claim_run`'s per-box concurrency
    /// cap (`max_concurrent_items`, 2 on the fixture box) never leaks between them (blueprint
    /// H-15).
    pub store: MemStore,
    /// The isolator, so a case can script `after_hash` values.
    pub isolator: FakeIsolator,
    /// The verifier, so a case can script stage 5's outcome without a process (plan D41).
    pub verifier: FakeVerifier,
    /// The clock, so a case can elapse a step deadline without sleeping.
    pub clock: TestClock,
    /// Plan D140: this process's dead walks, borrowed by every engine built over it. A
    /// [`restarted`](Self::restarted) process starts with an empty set.
    pub dead_walks: DeadWalks,
    /// Keyed `(phase, attempt, None)` for a `(phase, attempt)` script and
    /// `(phase, attempt, Some((fanout_index, call)))` for one session's (plan D68).
    scripts: Mutex<BTreeMap<ScriptKey, ScriptedStep>>,
    candidates: Mutex<BTreeMap<String, Vec<(AgentId, String)>>>,
    after_done_advance: Mutex<Option<TimeDelta>>,
    /// Blueprint A-2, F-O: the sessions whose `after_done` never returns, keyed like `scripts`,
    /// each with whether the document is written first and the signal raised, and, for a suspend
    /// ([`suspend_after_done`](Self::suspend_after_done)), the signal that wakes it. Never carried
    /// by [`restarted`](Self::restarted).
    stalls: Mutex<BTreeMap<ScriptKey, Stall>>,
    /// MOD-125 M3 D9: the start failures the next driver of a key answers first
    /// ([`refuse_resume`](Self::refuse_resume)), keyed like `scripts` and taken by that driver.
    /// Never carried by [`restarted`](Self::restarted).
    resume_refusals: Mutex<BTreeMap<ScriptKey, Vec<DriverError>>>,
    /// MOD-125 M3 F1 (review L4): the session id the next driver of a key reports in its banner
    /// in place of the fake's derived `fake-<step>` ([`rename_banner`](Self::rename_banner)),
    /// keyed like `scripts` and taken by that driver. Never carried by
    /// [`restarted`](Self::restarted).
    banners: Mutex<BTreeMap<ScriptKey, String>>,
    /// MOD-4 plan D162: the phases whose pinned template stage 3 refuses. Carried by
    /// [`restarted`](Self::restarted): it is the graph's, not the process's.
    refused_prompts: Mutex<BTreeSet<String>>,
    /// MOD-37 review M-1: the template names the graph source answers `None` for. Carried by
    /// [`restarted`](Self::restarted), like `refused_prompts`.
    missing_templates: Mutex<BTreeSet<String>>,
    /// MOD-41 plan D12: who walks a command's tail in the engines built over this harness.
    /// [`Tails::Walk`] in [`demo`](Self::demo) and in [`restarted`](Self::restarted).
    tails: Mutex<Tails>,
    default_script: ScriptedStep,
    caps: DriverCaps,
    box_id: BoxId,
    user: UserId,
    owner: Uuid,
    /// MOD-42 plan D9, D10: the policy and control lookups every engine over this harness
    /// borrows. A [`restarted`](Self::restarted) process carries the policies (they are the
    /// agents') and none of the signal (it is the process's).
    relays: Relays,
    /// MOD-11 D4, B-9: the tool host every engine over this harness opens leases on, or none.
    /// Not carried by [`restarted`](Self::restarted): a listener is the process's.
    tools: Option<Arc<FakeToolHost>>,
    /// MOD-11 D9: each session's spec handle, taken before its driver is boxed.
    specs: Mutex<BTreeMap<OwnedKey, SpecSlot>>,
    /// MOD-11 B-9: the sessions that write their document through the tool, by exact key.
    tool_bodies: Mutex<BTreeMap<OwnedKey, String>>,
    /// Whether a tool write first lets a stranger take the run's lease.
    steal_before_tool_writes: AtomicBool,
    /// Every tool write's outcome, in order.
    tool_writes: Arc<Mutex<Vec<ToolWrite>>>,
    /// MOD-10 D15: the secret source every `*_fake` engine's `RunSecrets` resolves through, or
    /// none (a provider project is then refused). Carried by [`restarted`](Self::restarted): a
    /// source is the machine's, like the keyring.
    secret_source: Mutex<Option<Arc<dyn SecretSource>>>,
    /// MOD-138 M3 T3 (F14): every session's gauge, the holds and the interleaving switch. A
    /// [`restarted`](Self::restarted) process starts with a fresh one.
    sessions: Arc<Sessions>,
    /// MOD-132 M2 P3: the targets a driven run is prepared on and collected from. Shared with a
    /// [`restarted`](Self::restarted) process: a target's clones outlive the process that drove
    /// them.
    pub targets: Arc<FakeTargets>,
    /// MOD-132 M2 P2: the child box and the `docker` target [`driven`](Self::driven) seeded, and
    /// with them whether `fake_parts` lends [`targets`](Self::targets). Carried by
    /// [`restarted`](Self::restarted): the rows are the store's.
    driven: Mutex<Option<(BoxId, TargetId)>>,
    /// MOD-44 M3 P48: the box-profile reads of every [`graphs`](Self::graphs) source. A
    /// [`restarted`](Self::restarted) process counts afresh.
    profile_reads: Arc<AtomicUsize>,
    /// MOD-117 M3 D9: how a run's components come up in the engines built over this harness, or
    /// none (production's `--demo` value: a run with components is refused). Carried by
    /// [`restarted`](Self::restarted): the fake stands for the machine's docker.
    components: Option<Arc<FakeComponentOps>>,
}

/// MOD-138 M3 T3 (F14): what [`FakeOrchestrator`] counts of its sessions. Counting adds no
/// await, so no case that does not ask for a hold or the interleaving changes.
#[derive(Debug, Default)]
struct Sessions {
    /// Sessions started and not yet dropped.
    live: AtomicUsize,
    /// The most that were ever live at once.
    high_water: AtomicUsize,
    /// Whether each session yields once before its first event.
    interleave: AtomicBool,
    /// The holds a case asked for, each matching `(phase, attempt)` sessions.
    holds: Mutex<Vec<Arc<HoldState>>>,
}

/// One [`FakeOrchestrator::hold_sessions`]: the keys it holds, how many held sessions are live
/// at their hold, and whether it was released.
#[derive(Debug)]
struct HoldState {
    keys: Vec<(String, i32)>,
    live: watch::Sender<usize>,
    released: watch::Sender<bool>,
    /// How many held sessions were cancelled after reaching their hold (a cut reached them).
    cancels: watch::Sender<usize>,
    /// [`SessionHold::hold_cancels`]: a held session's cancel waits for the release.
    hold_cancels: AtomicBool,
}

/// MOD-138 M3 T3 (F14): sessions held open before their first event, so a case can see them live
/// together. A cancel releases a held session, as a cut must. A serial walk never has two live,
/// so a case awaiting [`live`](Self::live) runs under `tokio::time::timeout`.
#[derive(Debug, Clone)]
pub struct SessionHold(Arc<HoldState>);

impl SessionHold {
    /// Returns once `n` held sessions have reached their hold.
    pub async fn live(&self, n: usize) {
        let mut seen = self.0.live.subscribe();
        // A closed channel cannot happen: `self` holds the sender.
        let _ = seen.wait_for(|live| *live >= n).await;
    }

    /// How many held sessions have reached their hold so far.
    #[must_use]
    pub fn reached(&self) -> usize {
        *self.0.live.borrow()
    }

    /// Lets every held session, now and later, play its script, and lets a held cancel through.
    pub fn release(&self) {
        self.0.released.send_replace(true);
    }

    /// From now on the cancel of a session that reached its hold (a cut) waits for
    /// [`release`](Self::release) before it drains, so a case can look at the walk while a cut
    /// sibling is still in flight (T3 repair 1).
    pub fn hold_cancels(&self) {
        self.0.hold_cancels.store(true, Ordering::SeqCst);
    }

    /// Returns once `n` sessions that reached their hold were cancelled.
    pub async fn cancelled(&self, n: usize) {
        let mut seen = self.0.cancels.subscribe();
        // A closed channel cannot happen: `self` holds the sender.
        let _ = seen.wait_for(|cancels| *cancels >= n).await;
    }
}

/// The driver [`FakeOrchestrator::driver_for_key`] hands out: the scripted one, its sessions
/// counted (MOD-138 M3 T3), the shape of [`ToolWriting`].
#[derive(Debug)]
struct Counted {
    inner: Box<dyn AgentDriver>,
    sessions: Arc<Sessions>,
    hold: Option<Arc<HoldState>>,
    /// MOD-125 M3 F1: the session id its session reports in place of the fake's own.
    banner: Option<AgentSessionRef>,
}

impl AgentDriver for Counted {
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
            let inner = self.inner.start(spec, prompt).await?;
            let live = self.sessions.live.fetch_add(1, Ordering::SeqCst) + 1;
            self.sessions.high_water.fetch_max(live, Ordering::SeqCst);
            Ok(Box::new(CountedSession {
                inner,
                sessions: Arc::clone(&self.sessions),
                hold: self.hold.clone(),
                banner: self.banner.clone(),
                first: true,
                arrived: false,
                cancelled: false,
            }) as Box<dyn AgentSession>)
        })
    }
}

/// A live session of [`Counted`]: counted from its start to its drop.
#[derive(Debug)]
struct CountedSession {
    inner: Box<dyn AgentSession>,
    sessions: Arc<Sessions>,
    hold: Option<Arc<HoldState>>,
    /// MOD-125 M3 F1: the id its banner and `session_ref` report in place of the inner one's.
    banner: Option<AgentSessionRef>,
    /// Before the first event: the interleaving yield and the hold still apply.
    first: bool,
    /// The hold counted this session live.
    arrived: bool,
    /// `cancel` was called: no hold applies any more.
    cancelled: bool,
}

impl Drop for CountedSession {
    fn drop(&mut self) {
        self.sessions.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AgentSession for CountedSession {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.banner.as_ref().or_else(|| self.inner.session_ref())
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<htui_agent::event::DriverEnvelope>> {
        Box::pin(async move {
            if self.first {
                if self.sessions.interleave.load(Ordering::SeqCst) {
                    self.first = false;
                    tokio::task::yield_now().await;
                }
                if let Some(hold) = self.hold.clone()
                    && !self.cancelled
                {
                    if !self.arrived {
                        self.arrived = true;
                        hold.live.send_modify(|live| *live += 1);
                    }
                    let mut released = hold.released.subscribe();
                    // Dropped here by a cut (`drive` selects on its control): the next pull is
                    // the cancel's drain, which `cancelled` lets through.
                    let _ = released.wait_for(|released| *released).await;
                }
                self.first = false;
            }
            let mut envelope = self.inner.next_event().await?;
            if let (Some(banner), Some(envelope)) = (&self.banner, envelope.as_mut())
                && let DriverEvent::Other(other) = &mut envelope.event
                && other.update == SESSION_STARTED
            {
                other.body["session_id"] = serde_json::Value::from(banner.as_str());
            }
            Ok(envelope)
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: htui_agent::driver::PermissionRequestId,
        answer: htui_agent::driver::PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: std::time::Duration) -> DriverFuture<'a, ()> {
        self.cancelled = true;
        Box::pin(async move {
            if let Some(hold) = self.hold.clone()
                && self.arrived
            {
                hold.cancels.send_modify(|cancels| *cancels += 1);
                if hold.hold_cancels.load(Ordering::SeqCst) {
                    let mut released = hold.released.subscribe();
                    let _ = released.wait_for(|released| *released).await;
                }
            }
            self.inner.cancel(grace).await
        })
    }
}

/// The `settings` keys a v1 snapshot never carried: MOD-138 D1's bounds.
const V2_BOUND_KEYS: [&str; 4] = [
    "max_parallel_sessions",
    "max_plan_revisions",
    "max_child_runs",
    "runtime_changes",
];

/// MOD-138 T5: rewrites `run`'s stored snapshot as the v1 blob a pre-MOD-138 binary wrote: `v: 1`,
/// no `edges`, `source`, `graph.scope`/`revision`, the four bound keys removed from `settings`, and
/// `topology = graph::topology(&phases)` (the v1 digest). Through `MemStore::set_run_snapshot`.
///
/// `async` where the blueprint has it sync: `MemStore` reads a run only through `ReadStore::run`.
///
/// # Panics
/// When the run has no decodable snapshot, or a node that is not a linear `step` (v1 had none).
pub async fn rewrite_as_v1(store: &MemStore, run: RunId) {
    let blob = store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run exists")
        .graph_snapshot
        .expect("the run carries a snapshot");
    let mut snapshot: GraphSnapshot =
        serde_json::from_value(blob).expect("the run's snapshot decodes");
    assert!(
        snapshot.phases.iter().all(|phase| phase.role.is_step()
            && !phase.palette
            && phase.plan_scope.is_none()
            && phase.divide.is_none()),
        "a v1 snapshot holds linear `step` nodes only: {:?}",
        snapshot.phases
    );
    snapshot.v = GraphSnapshot::V1;
    snapshot.edges.clear();
    snapshot.source = None;
    snapshot.graph.scope = None;
    snapshot.graph.revision = None;
    snapshot.topology = crate::graph::topology(&snapshot.phases).expect("the phases serialise");
    let mut blob = serde_json::to_value(&snapshot).expect("a snapshot serialises");
    let settings = blob
        .get_mut("settings")
        .and_then(serde_json::Value::as_object_mut)
        .expect("a snapshot's settings are an object");
    for key in V2_BOUND_KEYS {
        settings.remove(key);
    }
    assert!(store.set_run_snapshot(run, blob), "the run exists");
}

mod isolator;
mod orchestrator;
mod targets;
mod tool_host;

#[cfg(test)]
mod tests;
