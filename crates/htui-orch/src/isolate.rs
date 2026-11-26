//! The two seams the walk holds beside the store: stage 2's [`Isolator`] (plan D6) and plan D8's
//! [`Clock`].
//!
//! `Isolator` is the whole of this milestone's stage 2: ANA-2 §4.6's four verbs behind a trait, so
//! that milestone 3's `gix` implementation lands without re-cutting `engine.rs`, and so that the
//! conformance suite can drive a walk that touches no filesystem at all. The four `R-ORCH-8`
//! isolation modes are milestone 3's; nothing here knows what a worktree is.
//!
//! `Clock` and `SystemClock` live in `htui_core::clock` since MOD-40 plan D11 and are re-exported
//! here, so every path that named them still does.

use core::fmt;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use htui_core::model::{
    Isolation, LandOutcome, PremergeReport, RepoId, RunId, RunStepCommit, RunStepTree, StepId, Vcs,
};
use htui_core::prompt::DiffBlock;

pub mod copy;
pub mod env_files;
pub mod folder;
pub mod git;
pub mod real;

pub use env_files::EnvFiles;
pub use htui_core::clock::{Clock, SystemClock};
pub use real::{GixIsolator, IsolatorConfig, RepoCheckout};

/// The boxed future every [`Isolator`] method returns.
///
/// The shape of `htui_agent::driver::DriverFuture` (`crates/htui-agent/src/driver.rs:37`) and for
/// the same reason: an `Isolator` is held as `&dyn Isolator` — milestone 3's `gix` implementation
/// and `fake::FakeIsolator` must be swappable behind one borrow — and a plain `async fn`
/// in a trait is not dyn-compatible. `async_trait` is not used anywhere in this workspace.
pub type IsolatorFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, IsolateError>> + Send + 'a>>;

/// Why an isolation verb refused.
///
/// Deliberately not a `StoreError`: an isolator touches no store (ANA-2 §4.6's verbs are about
/// trees and commits, and the engine is what persists what they return), so its failures are about
/// git and the filesystem and nothing else.
#[derive(Debug, thiserror::Error)]
pub enum IsolateError {
    /// ANA-2 §4.6's "Refused when" column (`docs/ANA-2.md:912`): a mode the repo cannot satisfy —
    /// a dirty tree under `local`, a second claimant under `shared_serialized`, a repo with no
    /// checkout on this box.
    #[error("isolation refused: {0}")]
    Refused(String),
    /// Milestone 3's `gix` layer, which is the only thing that will ever construct this.
    #[error("git: {0}")]
    Git(String),
    /// A path could not be created, read or removed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One tree the step will work in, with the hash the step starts from.
///
/// `tree` is persisted verbatim by `WriteStore::upsert_step_tree` and `before_hash` becomes the
/// `before_hash` of the step's `run_step_commit` row, so the pair is exactly what stage 2 owes the
/// store and nothing more.
// `RunStepTree` derives `PartialEq` and not `Eq` (`crates/htui-core/src/model/run.rs:424-426`), so
// neither of these two can derive `Eq` either; the blueprint's §4.1 sketch says `Eq` and is wrong.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTree {
    /// The `run_step_tree` row, ready for `upsert_step_tree`.
    pub tree: RunStepTree,
    /// The repo's `HEAD` at the moment the tree was prepared; a folder's sentinel base
    /// (MOD-145 P2), the same as `tree.base_ref`.
    pub before_hash: String,
    /// MOD-145 P7: the repo's kind, so the engine leaves a folder out of the commit rows without
    /// a store read.
    pub vcs: Vcs,
}

/// MOD-145 P13: what [`Isolator::sync_folders`] copied back for one folder `copy` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderSync {
    /// The folder.
    pub repo: RepoId,
    /// How many paths the step changed in its copy (added, changed or deleted), all now in the
    /// source: `run_step_tree.files_changed`.
    pub files_changed: u32,
}

/// Stage 2's result: the trees, and the directory the agent session runs in.
///
/// `cwd` is separate from any tree's `path` because a run whose `repo_scope` names two repos has
/// two trees and one session: the session's working directory is their common parent, and a run
/// with an empty scope (the demo fixture holds no repos) has no trees at all but still needs one.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// One entry per repo in the run's `repo_scope`, in the order the scope names them.
    pub trees: Vec<PreparedTree>,
    /// `SessionSpec.cwd` for the step's session.
    pub cwd: PathBuf,
    /// `SessionSpec.extra_dirs` (`crates/htui-agent/src/driver.rs:257-258`): every tree that is
    /// not under [`cwd`](Prepared::cwd).
    ///
    /// A `worktree` or `copy` step puts all of its trees under one common parent and leaves this
    /// empty; a `shared_serialized` or `local` step runs in the primary repo's own checkout, and
    /// the second repo of its scope is somewhere else on the box entirely (plan D28). An agent
    /// that cannot read that tree cannot work in it.
    pub extra_dirs: Vec<PathBuf>,
}

/// MOD-4 milestone 4 D54(a): the candidate of a fan-out group a [`prepare`](Isolator::prepare) is
/// for.
///
/// `base` is the group's `HEAD` per repo, read once by the engine through [`Isolator::base`] before
/// the first candidate of the group is prepared, or re-derived from the group's own
/// `run_step_commit` rows once one has them (M2 D16). Every candidate starts from it, never from
/// the repository's current `HEAD`: a comparison between candidates that started from different
/// commits compares nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanoutSlot<'a> {
    /// The candidate's `fanout_index`, `0..width`.
    pub index: i32,
    /// The phase's `fan_out`: how many candidates the group holds.
    pub width: i32,
    /// The group's base per repo of the scope.
    ///
    /// MOD-133 M3 D2: a `pull_request` step's width-1 slot holds the run branches' tips
    /// ([`Isolator::run_branches`]), so its trees start from the run branch, not from `HEAD`.
    pub base: &'a BTreeMap<RepoId, String>,
}

/// MOD-133 M3 D3: where [`Isolator::reconcile_onto`] lands a `pull_request` run's steps: the run,
/// whose landing trees live under its scratch directory, and the run branch per repo
/// (`IntegrateSnapshot::run_branch`). A repo not in `branches` reconciles into its primary as
/// [`Isolator::reconcile`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunBranches<'a> {
    /// The run the step belongs to.
    pub run: RunId,
    /// `refs/heads/<branch>` per repo, the branch name without `refs/heads/`.
    pub branches: &'a BTreeMap<RepoId, String>,
}

/// Plan D92/D99: what [`Isolator::reset`] did. **`refused` non-empty ⇒ nothing was reset.**
///
/// A refusal is not an [`IsolateError`]: the sweep reads it as "this tree must not be touched" and
/// takes D93's park, which names every refused tree, rather than failing the adjudication of the
/// run it was recovering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResetReport {
    /// `(repo, head)`: `htui/<step>` names `head` after the call, written now or found there.
    pub labelled: Vec<(RepoId, String)>,
    /// `(repo, reason)`: `dirty_tree_not_reset: <path>`, `label_conflict: …` (D114) or
    /// `local_moved: …` (blueprint A-6).
    pub refused: Vec<(RepoId, String)>,
}

/// MOD-9 D119: the paths a step's committed ranges touched, for the next attempt's `glob` file
/// set and excerpt tier 2. `(repo, path)` repo-relative and `/`-separated, sorted by `(repo id,
/// path bytes)`, deduplicated; a rename appears under both names (`--no-renames`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedPaths {
    /// The paths.
    pub paths: Vec<(RepoId, String)>,
    /// Some repo's list was cut at [`git::DIFF_CAP`]; its partial last entry was dropped.
    pub truncated: bool,
}

/// MOD-139 M3 D2, D3: one done part as integrate's pre-merge and post-check read it. The engine
/// builds one per latest done part of the admitted plan, in plan (position) order.
#[derive(Debug, Clone, PartialEq)]
pub struct PartTip {
    /// The part's step.
    pub step: StepId,
    /// Its key (`divide::part_key` of its `node_key`).
    pub key: String,
    /// Its `run_step_tree` rows: under `copy` the copy holding its commits (D2).
    pub trees: Vec<RunStepTree>,
    /// Its `run_step_commit` rows (one per repo; `after_hash` `None` = nothing committed).
    pub commits: Vec<RunStepCommit>,
}

/// MOD-166 D8: what [`Isolator::pin_view`] read for one pinned entry: the default branch's head
/// and the diff of the pinned paths since the pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinView {
    /// The local default branch's head, as a full hash.
    pub head: String,
    /// The unified diff of the pinned paths from the pin to `head`, three-dot (from their
    /// merge-base): empty when none of them changed. At most [`git::PIN_VIEW_DIFF_MAX`] bytes.
    pub diff: String,
    /// The diff was longer than the cap and was cut.
    pub truncated: bool,
}

/// MOD-133 D8: one `integration` record as [`Isolator::land`] lands it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandRequest {
    /// `integration.repo_id`: the checkout on this box to land from.
    pub repo: RepoId,
    /// `integration.remote`: the URL `git ls-remote` and `git push` are handed.
    pub remote: String,
    /// `integration.target_branch`: `refs/heads/<target>` locally and on the remote.
    pub target_branch: String,
    /// The run's landed commits in the repo ([`crate::land::landed_commits`]), each of which must
    /// be an ancestor of the local target branch; empty pushes the target branch as it is.
    pub commits: Vec<String>,
    /// MOD-133 M3 D5: a `pull_request` record's run branch (`IntegrateSnapshot::run_branch`).
    /// `Some` pushes `refs/heads/<run branch>` instead of the target branch, whose commits must be
    /// its ancestors; `None` is M1's `push` landing.
    pub run_branch: Option<String>,
    /// MOD-132 M2 P9: a driven run's `push` landing reads its tip from this local branch (the one
    /// its collect moved, `run_collect.local_branch`) instead of the target branch: the commits
    /// must be its ancestors, and the tip still goes to `refs/heads/<target>` on the remote,
    /// never forced. Ignored when `run_branch` is `Some`; `None` for every local run.
    pub source_branch: Option<String>,
}

/// ANA-2 §4.6's four verbs plus four reads (milestone 4's two, `changed_paths`, MOD-9 D119, and
/// `env_files`, MOD-89), milestone 5's two recovery verbs, MOD-139 M3's pre-merge verb and
/// post-check read, MOD-125 M3's `reacquire`, MOD-133's `land` and MOD-133 M3's `run_branches`
/// and `reconcile_onto`; the four are named there verbatim (`docs/ANA-2.md:1769`), and all sit
/// behind plan D6's seam.
///
/// **An isolator touches no store.** The engine persists what these return —
/// `upsert_step_tree` after [`prepare`](Isolator::prepare), `record_commits` after
/// [`capture`](Isolator::capture) and [`reconcile`](Isolator::reconcile) — which is what keeps the
/// trait implementable by a fake that creates no filesystem state and by milestone 3's `gix` layer
/// that creates a great deal of it, without either learning what a `WriteStore` is.
///
/// `Debug` is required because the engine derives it and because a refusal that cannot name its
/// isolator is a worse bug report.
pub trait Isolator: Send + Sync + fmt::Debug {
    /// Stage 2: one tree per repo in `scope` under `isolation`, each carrying its repo's `HEAD` as
    /// `before_hash`.
    ///
    /// An empty `scope` is not an error — it is the demo fixture's own shape — and yields no trees
    /// and a `cwd` the session can still start in.
    ///
    /// A real isolator makes this idempotent for `worktree` and `copy` (plan D38): a second call
    /// for the same `(run, step)` finds the tree it made and reports the same `before_hash`. The
    /// trait does not promise it — the fake mints a fresh one per call — and the engine calls it
    /// once (`crates/htui-orch/src/engine.rs:1069-1073`).
    ///
    /// `slot` is `None` for a `fan_out = 1` phase and for the judge. A slot fixes `before_hash` to
    /// `slot.base[repo]` rather than to the repository's `HEAD` (MOD-4 milestone 4 D54(a)); a
    /// `shared_serialized` candidate is reset to it first, and refused on a dirty checkout (D56,
    /// D72); `local` never sees one, because `fan_out > 1` is refused at snapshot time.
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared>;

    /// Stage 5: the `after_hash` of each tree, `None` for a tree the step committed nothing to.
    ///
    /// The `before_hash` of each returned row is the one [`prepare`](Isolator::prepare) reported,
    /// so `record_commits` can be handed the result verbatim.
    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>>;

    /// MOD-4 milestone 4 D54(b): the `HEAD` of every repo in `scope`, keyed by repo; an empty
    /// scope is an empty map.
    ///
    /// Read once per fan-out group, before any candidate is prepared, because
    /// `shared_serialized`'s sibling 1 cannot prepare until sibling 0 captures — so the base cannot
    /// come from candidate 0's own `prepare`.
    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>>;

    /// MOD-166 D8: the local `default_branch` head of `repo`'s checkout and the unified diff of
    /// `paths` from `pinned` to it (three-dot, as the freshness sweep reads a pin, so a lagging
    /// checkout only delays), for a memory re-validation's evidence. `None` when this isolator
    /// has no checkout of `repo`, the checkout lacks the `default_branch` ref, or it lacks the
    /// `pinned` commit: a pin that cannot be checked is never given a fresh stamp. A read: no
    /// guard, no store, no fetch. The engine reads an `Err` as "no view".
    fn pin_view<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>>;

    /// MOD-133 M3 D1: makes sure each `refs/heads/<branch>` of `branches` exists in its repo's
    /// checkout, and answers its tip, keyed by repo. Per repo, under that repo's admin lock: a
    /// branch checked out in any worktree, the primary included, is refused
    /// (`real::run_branch_checked_out`); an absent one is created at the checkout's `HEAD`; one
    /// that is an ancestor of `HEAD` is fast-forwarded to it by compare-and-swap; a diverged one
    /// is kept as it is (a re-run continues the same pull request). The checkout's `HEAD`, index
    /// and files are never touched. All the state is in git, so a crash or an adoption simply
    /// ensures again.
    fn run_branches<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>>;

    /// MOD-4 milestone 4 D54(c), D55: the step's work as a [`DiffBlock`], over its `run_step_tree`
    /// rows and the `run_step_commit` rows recorded for them.
    ///
    /// `None` when no row committed anything, and when `git` is unusable on this box: the diff is
    /// advisory input to the judge and to the loop's `previous_diff`, so its absence degrades a
    /// prompt rather than failing anything. One committed repo gives its range, stat and patch;
    /// several give `<name>:<before>..<after>` ranges joined by `, ` and the stats and patches
    /// concatenated under a `# repo <name>` line each, in the order of `commits`.
    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>>;

    /// MOD-9 D119: the paths [`diff`](Isolator::diff)'s ranges changed, over the same rows and the
    /// same range choice. No usable `git` is `Ok(ChangedPaths::default())`, as `diff` is `Ok(None)`.
    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths>;

    /// MOD-89 D1, D2: the env files a session started in `cwd` with `extra_dirs` could read, by
    /// root-relative name; never their contents. A read: no guard, no `git` child, no store. A
    /// missing root answers nothing and an unreadable entry is skipped, so a real isolator fails
    /// open; the engine also reads an `Err` as "nothing found" (D2).
    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles>;

    /// MOD-166 D7: those of `paths` that `commit`'s tree in `repo` holds, as a file, a directory
    /// or a link, in the order given: the paths a capture's pin may name. A repo this isolator has
    /// no checkout of, or a commit its checkout lacks, answers none. A read: no guard, no `git`
    /// child, no store. The engine reads an `Err` as "no pin", never as a failed capture.
    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>>;

    /// §4.6 step 4: the winning candidate's branch merged into the primary tree, one commit row
    /// per repo.
    ///
    /// What a winner's reconciliation *is* depends on the mode it ran under (plan D25): for
    /// `worktree` and `copy` it is a real `git merge --no-ff` into the primary checkout and the
    /// returned `after_hash` is the merge commit; for `shared_serialized` and `local` it is the
    /// identity, because the step committed into the primary tree as it went.
    ///
    /// `siblings` are the other candidates of the winner's fan-out group, and empty for
    /// `fan_out = 1` (MOD-4 milestone 4 D54(d)). For a fan-out winner, `worktree` and `copy` merge
    /// the winner alone and leave the losers' `htui/<step>` labels where they are;
    /// `shared_serialized` moves the checked-out branch to the winner's label, which is safe only
    /// when the checkout is clean and sits at the group's base or at a sibling's label (D56).
    ///
    /// [`reconcile_onto`](Isolator::reconcile_onto) with no run branches.
    fn reconcile<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        self.reconcile_onto(winner, trees, siblings, None)
    }

    /// [`reconcile`](Isolator::reconcile), with MOD-133 M3 D3's run branches: a `worktree` or
    /// `copy` tree whose repo is in `onto` is merged `--no-ff` onto that repo's run branch in a
    /// detached landing worktree of the run (`<scratch root>/<run>/landing/<repo name>`), and the
    /// branch moves to the merge by compare-and-swap; the primary's `HEAD`, index and files are
    /// never touched. A merge the run branch already holds is answered, not repeated (D136). An
    /// in-place tree of such a repo is refused (`real::run_branch_in_place`). Every other tree
    /// reconciles as `reconcile` does.
    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>>;

    /// MOD-139 M3 D2, D3: integrate's pre-merge. Per tree row (repo), in plan order: a part with
    /// no `after_hash` here is `NoCommits`; a tip already an ancestor of the tree's `HEAD` is
    /// `Contained`; otherwise it is merged `--no-ff` onto the `HEAD` re-read before it, subject
    /// `htui: premerge <part step>`. The repo's first conflict is aborted and reported
    /// `Conflicted`, and every later part of **that** repo is `NotAttempted`; repos are
    /// independent. Under `copy` every part's range is first copied into the integrate copy and
    /// labelled `htui/<part step>` there (D2). In-place trees take the repo's admin lock around
    /// each part (D70's lock, as `reconcile` does). A conflict is not an error; every `Err` fails
    /// the step (D3).
    fn premerge<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport>;

    /// MOD-139 M3 D6 (Confirm 2(a), blueprint P-4..P-6): the parts integrate's capture does not
    /// hold, in plan order, deduplicated across repos. `heads` are integrate's own capture rows.
    ///
    /// Per head row, the descendant is `after_hash`, else `before_hash`; a part with a commit in
    /// that repo fails when its tip is not an ancestor of the descendant, or when the paths its
    /// own range changed do not meet the paths `<part before>..<descendant>` changed. A part with
    /// no commits is exempt from both halves; one whose own range changed no path, or whose
    /// either list was cut at [`git::DIFF_CAP`], is exempt from the path half only. A read: no
    /// guard, no write.
    fn unmerged<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>>;

    /// Run-terminal cleanup, **never** at step end (ANA-2 invariant 6, `docs/ANA-2.md:128-131`,
    /// and §4.6's own cleanup rule, `:994-996`): the next attempt of a superseded step reads the
    /// tree the last one left.
    fn cleanup<'a>(&'a self, run: RunId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()>;

    /// ANA-2 §4.9 `:1298` as plan D92 reads it: an unfinished step's trees put back at their
    /// `base_ref` so the retry starts where the step did. `worktree`/`copy` rows are never touched
    /// (OQ-8): the retry prepares a tree of its own.
    ///
    /// `shared_serialized`/`local` rows are checked **all first** (OQ-7: live dirt refuses), then
    /// a `shared_serialized` row whose `HEAD` moved is labelled `htui/<step>` and
    /// `reset --hard <base_ref>`; a `local` row whose `HEAD` moved is refused (`local_moved`,
    /// blueprint A-6) and never labelled or reset. The check is
    /// all-or-nothing across rows: a [`ResetReport`] with a refusal in it reset nothing anywhere.
    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport>;

    /// D99: drop every guard any step of `run` holds and touch no tree; an abandoning walk's
    /// release.
    ///
    /// [`cleanup`](Isolator::cleanup) also releases them, but it removes trees, which would
    /// destroy what the process that adopts the run has to read.
    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()>;

    /// MOD-125 M3 D5a: a stopped step resuming on its own row takes back the guards
    /// [`prepare`](Isolator::prepare) took for `trees` — which `settle_stop`'s
    /// [`release`](Isolator::release) gave up — and **never** resets, creates or labels anything:
    /// the trees hold the step's work as the stop left it.
    ///
    /// Only `shared_serialized` holds a guard, so `local`, `worktree` and `copy` rows answer `Ok`
    /// unread. A `shared_serialized` row is checked once its guard is held: its `HEAD` must be
    /// its `base_ref` or descend from it, and no `htui/<s>` label of another step may lie on
    /// `base_ref..HEAD` (a `worktree` step's branch point that nothing moved is not one: it marks
    /// where that step started, MOD-125 M3 F1). Otherwise another walk moved the checkout while
    /// the step was stopped,
    /// and the call refuses (`real::moved_while_stopped`) with every guard it took released, so
    /// the step fails rather than work on someone else's tree. The guards are held to the step's
    /// own [`capture`](Isolator::capture), as `prepare`'s are.
    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()>;

    /// MOD-133 D8: lands one `push` record from this box's checkout of `request.repo`, with the
    /// box's own credentials, and never with `--force`.
    ///
    /// Local reads first, under the repo's admin lock (released before any network verb): no
    /// checkout here is `Refused("repo_unavailable: …")`, no local `refs/heads/<target>` is
    /// `Refused("no_target_branch: <target>")`, and a commit of `request.commits` that is not an
    /// ancestor of it is `Refused("not_on_target: …")`. Then the remote: a target branch already
    /// at the local tip is `Landed` with nothing pushed (a crash after a push re-lands nothing);
    /// otherwise `git push --porcelain <remote> <tip>:refs/heads/<target>` is `Landed { tip }` on
    /// exit 0, `Refused("non_fast_forward: …")` when the remote moved, and
    /// `Refused("push_failed: …")` for any other failure. Remote URLs in a reason carry no
    /// userinfo.
    ///
    /// MOD-133 M3 D5: with `request.run_branch` set, the run branch is what lands: no local
    /// `refs/heads/<run branch>` is `Refused("no_run_branch: …")`, a commit not on it is
    /// `not_on_target` naming it, a run branch the local target branch already holds is `Landed`
    /// at its tip with nothing pushed, a remote that already holds it is `Pushed` with nothing
    /// pushed, and otherwise it is pushed (created, never forced) and answered `Pushed { tip }`;
    /// a remote run branch with commits this box lacks is `Refused("non_fast_forward: …")`.
    ///
    /// An `Err` (no usable `git`, a verb past its budget) is not a refusal: the engine leaves the
    /// record `pending` for the next sweep.
    fn land<'a>(&'a self, request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome>;

    /// MOD-145 P8, P13: each folder `copy` row of `trees` copied back into its source, one
    /// [`FolderSync`] per such row in the order of `trees`; every other row is ignored.
    ///
    /// Per row, the copy's changes against its manifest go back to the source unless the source
    /// changed the same path to something else meanwhile. Every folder is checked before any byte
    /// is written: one conflict anywhere refuses (`real::folder_conflict`) and writes nothing in
    /// any folder. A path the source already holds as the copy does is not a conflict, so a sync
    /// interrupted part-way is run again. An isolator that holds no folders keeps this default.
    fn sync_folders<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<FolderSync>> {
        let _ = (step, trees);
        Box::pin(async { Ok(Vec::new()) })
    }
}
