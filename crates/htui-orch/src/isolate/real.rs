//! `GixIsolator`: the production [`Isolator`], four modes over `gix` reads and
//! six `git` verbs (plan D22–D47; MOD-4 milestone 4 D54–D57 for fan-out).
//!
//! This is the first place ANA-2 §4.6's four isolation modes exist as *behaviour* rather than as
//! pieces: `isolate/git.rs` knows what a worktree is, `isolate/copy.rs` knows what a copy is, and
//! neither knows which of them a step wants. Every mode is one private `async fn` per verb, and
//! every call into the two sync modules runs through `git::blocking` (`spawn_blocking`) with
//! owned paths — no `gix::Repository` crosses an `.await` (blueprint H-17), and no `.await` happens
//! under a `std` lock (`crates/htui-core/src/store/mem.rs:3-7` is the precedent). The `git` verbs
//! are the one exception by design: they are `async` process supervision, and the `gix`
//! post-conditions inside them go through the same helper.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use htui_core::model::{
    BoxId, FOLDER_LOCAL_BASE, Isolation, LandOutcome, PartMerge, PartPremerge, PremergeReport,
    RepoId, RepoPremerge, RunId, RunStepCommit, RunStepTree, StepId, Vcs, folder_copy_base,
    folder_needs_git, is_folder_base,
};
use htui_core::prompt::DiffBlock;
use tokio::sync::OwnedMutexGuard;

use super::copy;
use super::env_files::{self, EnvFiles};
use super::folder;
use super::git::{self, Cli, MergeAttempt, blocking};
use super::{
    ChangedPaths, FanoutSlot, FolderSync, IsolateError, Isolator, IsolatorFuture, LandRequest,
    PartTip, PinView, Prepared, PreparedTree, ResetReport, RunBranches,
};
use crate::{infer, land};

// One named free function per refusal sentence, the house style of `htui_core`'s store refusals
// (`crates/htui-core/src/store/traits.rs:1053-1160`). The two `copy` refusals and the unborn-HEAD
// one are *not* here: they live in `isolate/copy.rs` and `isolate/git.rs` beside the code that
// detects them, and this module passes them through rather than spelling them a second time.

/// The scope names a repository this box has no checkout of (plan D34).
///
/// The text `engine.rs:2606` pins for the fake, so the real isolator's refusal reads identically.
#[must_use]
pub fn no_checkout_for_repo() -> String {
    "no checkout for this repo on this box".to_owned()
}

/// ANA-2 invariant 4: trees live outside every managed repository, and a scratch root *under* one
/// would put every tree inside the repository it is isolating from.
#[must_use]
pub fn root_inside_repo(root: &Path, repo: &Path) -> String {
    format!(
        "scratch root {} is inside a managed repository ({})",
        root.display(),
        repo.display()
    )
}

/// The same invariant from the other side: a checkout under the scratch root would be deleted by
/// the run-terminal `remove_dir_all` of its own parent.
#[must_use]
pub fn repo_inside_root(repo: &Path, root: &Path) -> String {
    format!(
        "managed repository {} is inside the scratch root {}",
        repo.display(),
        root.display()
    )
}

/// Two repositories of one scope share a directory name, so their trees would be one directory.
#[must_use]
pub fn duplicate_repo_name(name: &str) -> String {
    format!("duplicate repo name {name}")
}

/// The `worktree` mode over a repository with submodules (the plan's mode table).
///
/// `git worktree add` checks the gitlink out and leaves the submodule uninitialised, so the agent
/// would be handed a tree that does not build.
#[must_use]
pub fn submodules_refused() -> String {
    "submodules: worktree isolation is not supported".to_owned()
}

/// D46: an administrative entry that survived `worktree remove`, named rather than pruned.
///
/// Not a refusal — the payload of an [`IsolateError::Git`] — because cleanup is run-terminal and
/// nothing is left to refuse; it is a sentence for the operator, who owns the `prune` we never run.
#[must_use]
pub fn stale_worktree(path: &Path) -> String {
    format!(
        "stale worktree entry {}; run `git worktree prune` yourself",
        path.display()
    )
}

/// Blueprint H-4 for the `copy` mode: the tree a row names is not there any more.
///
/// A copy is never removed before the run is terminal, so — unlike a `worktree` row, whose branch
/// survives every removal and answers for it — there is nothing left to read the step's work from.
#[must_use]
pub fn copy_tree_vanished(path: &Path) -> String {
    format!("the copy at {} is gone", path.display())
}

/// How many conflicting paths [`folder_conflict`] names before it counts the rest.
const FOLDER_CONFLICT_NAMED: usize = 20;

/// MOD-145 P8: the folder's copy and its source both changed `paths` since the copy was made, each
/// to something else, so the copy-back refuses and writes nothing. The copy is named (F2 O-M2),
/// since that is where the agent's version of each path waits; then the first 20 paths, then
/// `and <n> more`.
#[must_use]
pub fn folder_conflict(repo: &str, copy: &Path, paths: &[String]) -> String {
    let named = paths
        .iter()
        .take(FOLDER_CONFLICT_NAMED)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match paths.len().checked_sub(FOLDER_CONFLICT_NAMED) {
        Some(more) if more > 0 => format!(
            "folder_conflict: {repo} (copy at {}): {named}, and {more} more",
            copy.display()
        ),
        _ => format!(
            "folder_conflict: {repo} (copy at {}): {named}",
            copy.display()
        ),
    }
}

/// MOD-145 F2 O-L1: a copy-back's filesystem failure with the folder's name ahead of its text;
/// a refusal already names it.
fn in_folder(repo: &str, err: IsolateError) -> IsolateError {
    match err {
        IsolateError::Io(io) => {
            IsolateError::Io(std::io::Error::new(io.kind(), format!("{repo}: {io}")))
        }
        other => other,
    }
}

/// MOD-145 F2 O-M1: the copy's manifest is not the one written when the copy was made (its digest
/// is not the row's base): the agent can reach it from its `cwd`, so nothing is copied back.
#[must_use]
pub fn folder_manifest_changed(repo: &str) -> String {
    format!(
        "folder_manifest_changed: {repo}: the copy's manifest is not the one written when the \
         copy was made, so nothing is copied back"
    )
}

/// MOD-145 P8: the folder's copy has no manifest, so what the step changed in it is unknown and
/// nothing is copied back.
#[must_use]
pub fn folder_manifest_missing(repo: &str) -> String {
    format!(
        "folder_manifest_missing: {repo}: the copy's manifest is gone, so nothing is copied back"
    )
}

/// MOD-145 P2: the phase name [`folder_needs_git`] is given here: the isolator is handed a mode,
/// never the phase (the snapshot refused the phase by name already; this is the defensive half).
const THIS_PHASE: &str = "this phase";

/// MOD-139 M3 D2: a `copy` part committed in a repository but has no `copy` tree row of it, so
/// there is no object database its range could be copied out of.
#[must_use]
pub fn no_part_copy(part: StepId, name: &str) -> String {
    format!("part {part} committed in {name} but has no copy of it")
}

/// MOD-139 M3 D3, D6: `part`'s tip in `repo` — its `after_hash` there — or `None` when it committed
/// nothing there (no row, `after_hash` `None`, or `after_hash == before_hash`).
pub(crate) fn committed_tip(part: &PartTip, repo: RepoId) -> Option<(&RunStepCommit, String)> {
    let commit = part.commits.iter().find(|commit| commit.repo_id == repo)?;
    let tip = commit
        .after_hash
        .clone()
        .filter(|after| *after != commit.before_hash)?;
    Some((commit, tip))
}

/// MOD-4 milestone 4 D54(a): the slot's base names no entry for a repository of the scope, so
/// there is no commit the candidate could start from.
#[must_use]
pub fn no_slot_base(name: &str) -> String {
    format!("no fan-out base for {name}")
}

/// `local` works in the user's own checkout with no guard, so its candidates could not be
/// compared; `fan_out > 1` is refused at snapshot time for it (`graph.rs`), and this is the
/// isolator's own answer should a slot reach it anyway.
#[must_use]
pub fn local_cannot_fan_out() -> String {
    "local isolation cannot fan out".to_owned()
}

/// D56, D72: a `shared_serialized` candidate would have to reset a checkout that holds
/// uncommitted work, which is either the user's or a sibling's (ANA-2 `:916`).
#[must_use]
pub fn dirty_tree_not_reset(path: &Path) -> String {
    format!("dirty_tree_not_reset: {}", path.display())
}

/// D114 (blueprint F-T): the step's `htui/<step>` label already names a commit other than the
/// checkout's `HEAD`, so labelling `HEAD` would move it and resetting would strand one of the two.
#[must_use]
pub fn label_conflict(label: &str, target: &str, head: &str) -> String {
    format!("label_conflict: {label} names {target}, HEAD is {head}")
}

/// Blueprint A-6: a `local` checkout is the maintainer's own tree and branch, so a `HEAD` that moved
/// during the run is not reset under them — even with the commits labelled, `reset --hard` would
/// move their branch backwards.
#[must_use]
pub fn local_moved(path: &Path, head: &str, base: &str) -> String {
    format!(
        "local_moved: {} at {head}, before_hash {base}",
        path.display()
    )
}

/// MOD-125 M3 D5a: a stopped step's `shared_serialized` checkout was moved by another walk while
/// it was stopped — its `HEAD` no longer descends from the step's `base_ref`, or another step's
/// `htui/<step>` label lies on `base_ref..HEAD` — so the resumed step is refused rather than
/// work on, or reset, someone else's tree.
#[must_use]
pub fn moved_while_stopped(path: &Path, head: &str, base: &str) -> String {
    format!(
        "moved_while_stopped: {} at {head}, base_ref {base}",
        path.display()
    )
}

/// Plan D138 (review L1): `reset` failed on a later row after these rows were already labelled and
/// `reset --hard`, as `(repo, path, head, base)`. Appended to that failure, so the sweep's
/// `never_reset` reason says which trees *were* moved and where their work is.
#[must_use]
pub fn already_reset(rows: &[(RepoId, &Path, &str, &str)]) -> String {
    let rows = rows
        .iter()
        .map(|(repo, path, head, base)| format!("{repo} {} from {head} to {base}", path.display()))
        .collect::<Vec<_>>();
    format!("already reset: {}", rows.join(", "))
}

/// D138: `err` in its own variant with [`already_reset`] appended, when `done` names any row; an
/// `Io` failure keeps its kind (`git::is_lock_error` reads it), with the text appended.
pub(crate) fn part_way(
    err: IsolateError,
    done: &[(RepoId, PathBuf, String, String)],
) -> IsolateError {
    if done.is_empty() {
        return err;
    }
    let rows = done
        .iter()
        .map(|(repo, path, head, base)| (*repo, path.as_path(), head.as_str(), base.as_str()))
        .collect::<Vec<_>>();
    let named = already_reset(&rows);
    match err {
        IsolateError::Refused(text) => IsolateError::Refused(format!("{text}; {named}")),
        IsolateError::Git(text) => IsolateError::Git(format!("{text}; {named}")),
        IsolateError::Io(io) => {
            IsolateError::Io(std::io::Error::new(io.kind(), format!("{io}; {named}")))
        }
    }
}

/// Where a tree of this repository starts: the slot's base when there is a slot (D54(a)), the
/// checkout's `HEAD` otherwise.
fn slot_base(
    slot: Option<FanoutSlot<'_>>,
    repo: RepoId,
    checkout: &RepoCheckout,
) -> Option<Result<String, IsolateError>> {
    slot.map(|slot| {
        slot.base
            .get(&repo)
            .cloned()
            .ok_or_else(|| IsolateError::Refused(no_slot_base(&checkout.name)))
    })
}

/// D54(c): each repository's text under a `# repo <name>` line of its own.
///
/// A part that does not end in a newline — a patch D55 cut at its cap ends in the truncation
/// marker — is given one, or the next header would share its line.
fn under_repo_headers<'a>(parts: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut joined = String::new();
    for (name, text) in parts {
        if !joined.is_empty() && !joined.ends_with('\n') {
            joined.push('\n');
        }
        joined.push_str("# repo ");
        joined.push_str(name);
        joined.push('\n');
        joined.push_str(text);
    }
    joined
}

/// `<root>/<run_id>/<step_id>/`: the common parent of a step's trees and the `cwd` of its session
/// under the two isolating modes (plan D28).
fn session_dir(root: &Path, run: RunId, step: StepId) -> PathBuf {
    root.join(run.to_string()).join(step.to_string())
}

/// `path` resolved through the filesystem, or `path` itself when it does not exist yet.
///
/// Every path this module compares or persists goes through here (blueprint H-11): a symlinked
/// checkout, a `TempDir` under a symlinked `TMPDIR` and a relative `local_path` all spell the same
/// directory differently, and `RunStepTree.path` is a `String` that later gets compared.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One repository's checkout on this box, resolved by the caller (plan D34).
///
/// `htui-orch` never depends on `htui-store` (ANA-2 invariant 10), so the `repo` and
/// `repo_box_path` rows are read by the caller and handed over as this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoCheckout {
    /// `repo.name`: the directory name a tree of this repository takes under `<root>/<run>/<step>/`.
    pub name: String,
    /// `repo_box_path.local_path`, canonicalised by [`GixIsolator::new`].
    pub local_path: PathBuf,
    /// `repo.is_primary`: the checkout a `local` session runs in and the one `reconcile` merges
    /// into.
    pub is_primary: bool,
    /// MOD-145 P7: `repo.vcs`. A folder is copied (`worktree`, `copy`) or worked in place
    /// (`local`), never read through git.
    pub vcs: Vcs,
}

/// Everything [`GixIsolator`] needs that is not a `git` fact (plan D34).
#[derive(Debug, Clone)]
pub struct IsolatorConfig {
    /// Every repository this box can isolate, by id.
    pub repos: BTreeMap<RepoId, RepoCheckout>,
    /// `identity::config_root()/trees` (ANA-2 `:905`). Passed, not read: this crate never depends
    /// on `htui-store`, which is where `identity.rs` lives.
    pub scratch_root: PathBuf,
    /// `ProjectSettings.copy_exclude`; empty falls back to [`super::copy::DEFAULT_COPY_EXCLUDE`].
    pub copy_exclude: Vec<String>,
    /// `app_setting.copy_max_total_bytes` (`0003:134`), the cap `copy` measures against.
    pub copy_max_total_bytes: u64,
    /// `box.id`, half of D43's guard key.
    pub box_id: BoxId,
}

/// D43's guard table: one `tokio` mutex per `(box, repo)`, minted on first use and never removed.
type Guards = Mutex<BTreeMap<(BoxId, RepoId), Arc<tokio::sync::Mutex<()>>>>;

/// D70 and D73's admin locks: one `tokio` mutex per repository, minted on first use and never
/// removed, held around one `git worktree add`/`remove` child at a time.
type AdminLocks = Mutex<BTreeMap<RepoId, Arc<tokio::sync::Mutex<()>>>>;

/// The guards a step is holding between its own `prepare` and its own `capture` (blueprint A-1),
/// keyed by the run too so the run's `cleanup` can reach a guard no row names.
type Held = Mutex<BTreeMap<(RunId, StepId), Vec<OwnedMutexGuard<()>>>>;

/// The production [`Isolator`]: four modes over `gix` reads and six `git` verbs (plan D22–D47).
#[derive(Debug)]
pub struct GixIsolator {
    /// Validated and canonicalised once by [`GixIsolator::new`].
    config: IsolatorConfig,
    /// [`Cli::locate`]'s answer, taken once (plan D40): the refusal sentence is what the two modes
    /// that shell out answer with, so a test can never pass on a box where production would refuse.
    git: Result<Cli, String>,
    /// D43: one guard per `(box, repo)`, minted on first use and never removed — a `BTreeMap` of
    /// `Arc`s, not of guards.
    locks: Guards,
    /// Blueprint A-1: the guards a step is holding, from its `prepare` to its own `capture`.
    ///
    /// The guard is the *step*'s, released at its own `capture`: every phase of a run resolves to
    /// the project's `default_isolation` (`model/kind.rs:256`), so a guard held to the run's
    /// `cleanup` would deadlock the second step of any multi-step `shared_serialized` run against
    /// the first. The key carries the run as well because [`cleanup`](Isolator::cleanup) must
    /// release what a crashed step left **without** a row to name it: the engine's
    /// `upsert_step_tree` can fail after `prepare` took the guard, and then no row exists.
    held: Held,
    /// MOD-4 milestone 4 D70 and D73 (blueprint A-2): every `git worktree add` and
    /// `git worktree remove` on one repository runs under that repository's lock.
    ///
    /// Two concurrent `add`s on one repository fail about one time in 250 with `fatal: failed to
    /// read .git/worktrees/<id>/commondir` (the plan's probe on git 2.43.0), a wording no retry
    /// recognises, after already creating the branch; `remove` mutates the same directory. The
    /// lock is keyed by repository alone, independent of D43's `(box, repo)` step guard, and is
    /// held for the one child and nothing else — never across another lock or an agent session —
    /// so it cannot take part in a deadlock.
    admin: AdminLocks,
    /// How many admin-locked children are running right now; test instrumentation only.
    #[cfg(test)]
    in_flight: std::sync::atomic::AtomicU32,
    /// The most that ever ran at once; `max_admin_in_flight` reads it.
    #[cfg(test)]
    max_in_flight: std::sync::atomic::AtomicU32,
    /// How many of `reconcile_isolated`'s D136 probes found the repository's admin lock held;
    /// test instrumentation only.
    #[cfg(test)]
    reconcile_held: std::sync::atomic::AtomicU32,
    /// How many of those probes found it free.
    #[cfg(test)]
    reconcile_unheld: std::sync::atomic::AtomicU32,
}

impl GixIsolator {
    /// Validates the configuration against ANA-2 invariant 4 and probes `git` once.
    ///
    /// Synchronous, because it spawns `git --version` and creates the scratch root: milestone 6's
    /// run runtime calls it on a blocking thread (`spawn_blocking`) at the first orchestrator
    /// command of a process, and again only when a `StartRun` finds the repo map changed or the
    /// session moved to another server (MOD-4 plan D156, D202, D213). A box with no usable `git` is **not** an error here — `local` and
    /// `shared_serialized` never shell out, so the isolator is built and the two modes that do
    /// refuse with the sentence the probe produced.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`root_inside_repo`] or [`repo_inside_root`];
    /// [`IsolateError::Io`] when the scratch root cannot be created.
    pub fn new(config: IsolatorConfig) -> Result<Self, IsolateError> {
        let git = Cli::locate().map_err(|err| match err {
            IsolateError::Refused(reason) => reason,
            other => other.to_string(),
        });
        Self::assembled(config, git)
    }

    /// [`new`](GixIsolator::new) with the `git` decision made by the caller.
    ///
    /// The seam D40's "refused without git" case needs: a test cannot remove `git` from the box it
    /// runs on, and the refusal has to be provable on a box that has one.
    ///
    /// # Errors
    /// As [`new`](GixIsolator::new).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_git(
        config: IsolatorConfig,
        git: Result<Cli, String>,
    ) -> Result<Self, IsolateError> {
        Self::assembled(config, git)
    }

    /// The common body: canonicalise every path, then check invariant 4 both ways.
    fn assembled(
        mut config: IsolatorConfig,
        git: Result<Cli, String>,
    ) -> Result<Self, IsolateError> {
        std::fs::create_dir_all(&config.scratch_root)?;
        config.scratch_root = canonical(&config.scratch_root);
        for checkout in config.repos.values_mut() {
            checkout.local_path = canonical(&checkout.local_path);
        }
        for checkout in config.repos.values() {
            if config.scratch_root.starts_with(&checkout.local_path) {
                return Err(IsolateError::Refused(root_inside_repo(
                    &config.scratch_root,
                    &checkout.local_path,
                )));
            }
            if checkout.local_path.starts_with(&config.scratch_root) {
                return Err(IsolateError::Refused(repo_inside_root(
                    &checkout.local_path,
                    &config.scratch_root,
                )));
            }
        }
        Ok(Self {
            config,
            git,
            locks: Mutex::default(),
            held: Mutex::default(),
            admin: Mutex::default(),
            #[cfg(test)]
            in_flight: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            max_in_flight: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            reconcile_held: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            reconcile_unheld: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// The located `git`, or the refusal the probe produced (plan D40).
    fn cli(&self) -> Result<&Cli, IsolateError> {
        self.git
            .as_ref()
            .map_err(|reason| IsolateError::Refused(reason.clone()))
    }

    /// The scope as checkouts, in scope order.
    ///
    /// The prologue of every mode (blueprint §6.3): a repository with no checkout on this box and
    /// two repositories with one name are both refused before anything is created.
    fn resolve_scope(&self, scope: &[RepoId]) -> Result<Vec<(RepoId, RepoCheckout)>, IsolateError> {
        let mut resolved = Vec::with_capacity(scope.len());
        let mut names: Vec<&str> = Vec::with_capacity(scope.len());
        for repo in scope {
            let checkout = self
                .config
                .repos
                .get(repo)
                .ok_or_else(|| IsolateError::Refused(no_checkout_for_repo()))?;
            if names.contains(&checkout.name.as_str()) {
                return Err(IsolateError::Refused(duplicate_repo_name(&checkout.name)));
            }
            names.push(&checkout.name);
            resolved.push((*repo, checkout.clone()));
        }
        Ok(resolved)
    }

    /// The checkout a row was made from, by `repo_id`.
    ///
    /// `capture`, `reconcile` and `cleanup` are handed `step_trees` rows in `repo_id` order rather
    /// than the `Prepared` they came from (blueprint H-13), so every per-row action keys on the id.
    fn checkout_of(&self, tree: &RunStepTree) -> Result<&RepoCheckout, IsolateError> {
        self.config
            .repos
            .get(&tree.repo_id)
            .ok_or_else(|| IsolateError::Refused(no_checkout_for_repo()))
    }

    /// MOD-145 P14: whether a row is a folder's — its base is a folder sentinel, or its repo is a
    /// folder here. Every git-only verb skips such a row without reading its path.
    fn is_folder_row(&self, tree: &RunStepTree) -> bool {
        is_folder_base(&tree.base_ref)
            || self
                .config
                .repos
                .get(&tree.repo_id)
                .is_some_and(|checkout| !checkout.vcs.is_git())
    }

    /// `HEAD` of a checkout, with A-4's refusal reworded in the repository's own name.
    ///
    /// [`git::head`] names the path it was given, because it has nothing else; a step's refusal
    /// reads better with `core` in it than with `/home/…/core`.
    async fn head_of(&self, checkout: &RepoCheckout) -> Result<String, IsolateError> {
        let path = checkout.local_path.clone();
        match blocking(move || git::head(&path)).await {
            // `head`'s only refusal is the unborn one.
            Err(IsolateError::Refused(_)) => {
                Err(IsolateError::Refused(git::unborn_head(&checkout.name)))
            }
            other => other,
        }
    }

    /// The commit a tree of `repo` starts from: `slot.base[repo]`, or the checkout's `HEAD` when
    /// there is no slot.
    async fn start_of(
        &self,
        slot: Option<FanoutSlot<'_>>,
        repo: RepoId,
        checkout: &RepoCheckout,
    ) -> Result<String, IsolateError> {
        match slot_base(slot, repo, checkout) {
            Some(base) => base,
            None => self.head_of(checkout).await,
        }
    }

    /// D56 and D72: a `shared_serialized` candidate's checkouts, each put at the group base.
    ///
    /// Every checkout's dirtiness is read **before** anything is reset, so a refusal leaves the
    /// whole scope where it was: a dirty checkout is the user's work or a sibling's, and neither
    /// may be destroyed. A clean checkout off the base — where the previous sibling left it — is
    /// `reset --hard` to it (M3 D47's verb). "Clean" includes plan D121's half, which `is_dirty`
    /// leaves out (D137): no untracked file at a path the base tracks, which the reset would write
    /// over.
    async fn reset_to_slot_base(
        &self,
        checkouts: &[(RepoId, RepoCheckout)],
        slot: FanoutSlot<'_>,
    ) -> Result<(), IsolateError> {
        let mut targets = Vec::with_capacity(checkouts.len());
        for (repo, checkout) in checkouts {
            let base =
                slot_base(Some(slot), *repo, checkout).expect("a slot always yields an answer")?;
            let path = checkout.local_path.clone();
            if blocking(move || git::is_dirty(&path)).await? {
                return Err(IsolateError::Refused(dirty_tree_not_reset(
                    &checkout.local_path,
                )));
            }
            if self.head_of(checkout).await? == base {
                continue;
            }
            self.refuse_untracked_under(&checkout.local_path, &base)
                .await?;
            targets.push((checkout, base));
        }
        for (checkout, base) in targets {
            let git = self.cli()?.clone();
            let local = checkout.local_path.clone();
            git::with_retry("reset --hard", || git.reset_hard(&local, &base)).await?;
        }
        Ok(())
    }

    /// Plan D121's guard, as D137 applies it before every other `reset --hard`: `dirty_tree_not_reset`
    /// when `path` holds an untracked, not-ignored file at a path `target` tracks.
    async fn refuse_untracked_under(&self, path: &Path, target: &str) -> Result<(), IsolateError> {
        let (read, base) = (path.to_path_buf(), target.to_owned());
        if blocking(move || git::untracked_paths_base_tracks(&read, &base))
            .await?
            .is_empty()
        {
            Ok(())
        } else {
            Err(IsolateError::Refused(dirty_tree_not_reset(path)))
        }
    }

    /// D43's guard for every repository of the scope, taken **before** the mode's reads (A-1).
    ///
    /// The `std` lock is released before the `tokio` one is awaited: an `.await` under a `std`
    /// guard is what `mem.rs:3-7` forbids, and here it would also deadlock the next `prepare`.
    /// The guards are taken in `RepoId` order, never scope order: two steps whose scopes name the
    /// same repositories in opposite orders would otherwise each hold one and wait on the other.
    async fn acquire(&self, run: RunId, step: StepId, checkouts: &[(RepoId, RepoCheckout)]) {
        self.acquire_repos(run, step, checkouts.iter().map(|(repo, _)| *repo).collect())
            .await;
    }

    /// [`acquire`](GixIsolator::acquire) by repository id alone: `reacquire` (MOD-125 M3 D5a)
    /// holds rows, not checkouts.
    async fn acquire_repos(&self, run: RunId, step: StepId, mut repos: Vec<RepoId>) {
        repos.sort_unstable();
        repos.dedup();
        for repo in &repos {
            let lock = {
                let mut locks = self
                    .locks
                    .lock()
                    .expect("no panic holds the isolator's locks");
                Arc::clone(locks.entry((self.config.box_id, *repo)).or_default())
            };
            let guard = lock.lock_owned().await;
            self.held
                .lock()
                .expect("no panic holds the isolator's held guards")
                .entry((run, step))
                .or_default()
                .push(guard);
        }
    }

    /// D70's lock for `repo`, awaited.
    ///
    /// The shape of [`acquire`](GixIsolator::acquire): the `Arc` is cloned under the `std` lock,
    /// that lock is dropped, and only then is the `tokio` one awaited.
    async fn admin_guard(&self, repo: RepoId) -> OwnedMutexGuard<()> {
        let lock = {
            let mut admin = self
                .admin
                .lock()
                .expect("no panic holds the isolator's admin locks");
            Arc::clone(admin.entry(repo).or_default())
        };
        lock.lock_owned().await
    }

    /// Runs one `worktree add`/`remove` (with its D39 retries) under `repo`'s admin lock (D70,
    /// D73), and holds the lock for nothing else.
    async fn under_admin<T, Fut>(
        &self,
        repo: RepoId,
        verb: impl FnOnce() -> Fut,
    ) -> Result<T, IsolateError>
    where
        Fut: Future<Output = Result<T, IsolateError>>,
    {
        let guard = self.admin_guard(repo).await;
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering;
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        }
        let result = verb().await;
        #[cfg(test)]
        self.in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        drop(guard);
        result
    }

    /// The most admin-locked `git` children that were ever in flight at once.
    #[cfg(test)]
    fn max_admin_in_flight(&self) -> u32 {
        self.max_in_flight.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// D136's probe: records whether `repo`'s admin lock is held at this point of an isolated
    /// `reconcile`. Only meaningful while nothing else could hold that lock.
    #[cfg(test)]
    fn probe_reconcile_admin(&self, repo: RepoId) {
        use std::sync::atomic::Ordering;
        let held = self
            .admin
            .lock()
            .expect("no panic holds the isolator's admin locks")
            .get(&repo)
            .is_some_and(|lock| lock.try_lock().is_err());
        let counter = if held {
            &self.reconcile_held
        } else {
            &self.reconcile_unheld
        };
        counter.fetch_add(1, Ordering::SeqCst);
    }

    /// `(held, unheld)`: how often `reconcile_isolated`'s probes found the admin lock held, and
    /// free.
    #[cfg(test)]
    fn reconcile_admin_probes(&self) -> (u32, u32) {
        use std::sync::atomic::Ordering;
        (
            self.reconcile_held.load(Ordering::SeqCst),
            self.reconcile_unheld.load(Ordering::SeqCst),
        )
    }

    /// MOD-125 M3 D5a: each `shared_serialized` row of a stopped step, read under its guard, is
    /// where the step left it: `HEAD` is `base_ref` or descends from it, and no other step's
    /// `htui/<s>` label lies on the first-parent line of `base_ref..HEAD`; the step's own label
    /// may, since it names the step's own work, and so may a part tip integrate's own pre-merge
    /// took in as a merge's second parent. Reads only, through `gix`.
    async fn refuse_moved(&self, step: StepId, rows: &[&RunStepTree]) -> Result<(), IsolateError> {
        let own = step.to_string();
        for tree in rows {
            let path = PathBuf::from(&tree.path);
            let read = path.clone();
            let head = blocking(move || git::head(&read)).await?;
            let (read, base, tip) = (path.clone(), tree.base_ref.clone(), head.clone());
            let mut moved = !blocking(move || git::is_ancestor(&read, &base, &tip)).await?;
            if !moved {
                let (read, base, tip) = (path.clone(), tree.base_ref.clone(), head.clone());
                moved = blocking(move || git::labels_between(&read, &base, &tip))
                    .await?
                    .iter()
                    .any(|label| *label != own);
            }
            if moved {
                return Err(IsolateError::Refused(moved_while_stopped(
                    &path,
                    &head,
                    &tree.base_ref,
                )));
            }
        }
        Ok(())
    }

    /// Drops every guard `step` is holding; a step that holds none is not an error.
    fn release_step(&self, step: StepId) {
        let mut held = self
            .held
            .lock()
            .expect("no panic holds the isolator's held guards");
        let mut released = Vec::new();
        held.retain(|(_, held_step), guards| {
            if *held_step == step {
                released.append(guards);
                false
            } else {
                true
            }
        });
        drop(held);
        drop(released);
    }

    /// Drops every guard any step of `run` is holding, whether or not a row names that step.
    fn release_run(&self, run: RunId) {
        let mut held = self
            .held
            .lock()
            .expect("no panic holds the isolator's held guards");
        let mut released = Vec::new();
        held.retain(|(held_run, _), guards| {
            if *held_run == run {
                released.append(guards);
                false
            } else {
                true
            }
        });
        drop(held);
        drop(released);
    }

    /// `local` and `shared_serialized`: the checkout itself is the tree (plan D24, D29).
    ///
    /// The two modes differ by exactly one thing at `prepare` — the guard — so they share a body
    /// rather than a copy of it.
    ///
    /// A fan-out slot changes the `shared_serialized` half only (D56, D72): after the guard, every
    /// checkout is refused if dirty and otherwise reset to the group base, so the body below
    /// records `before = base` and `dirty = false`. `local` refuses a slot outright.
    async fn prepare_in_place(
        &self,
        run: RunId,
        step: StepId,
        checkouts: &[(RepoId, RepoCheckout)],
        mode: Isolation,
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        if mode == Isolation::SharedSerialized {
            self.acquire(run, step, checkouts).await;
        }
        if let Some(slot) = slot {
            if mode == Isolation::Local {
                return Err(IsolateError::Refused(local_cannot_fan_out()));
            }
            self.reset_to_slot_base(checkouts, slot).await?;
        }

        let mut trees = Vec::with_capacity(checkouts.len());
        for (repo, checkout) in checkouts {
            // MOD-145 P14: a folder in place has no `HEAD` and no dirt to read (`prepare`
            // refused it under `shared_serialized` before any guard was taken).
            let (before, dirty) = if checkout.vcs.is_git() {
                let before = self.start_of(slot, *repo, checkout).await?;
                let path = checkout.local_path.clone();
                (before, blocking(move || git::is_dirty(&path)).await?)
            } else {
                (FOLDER_LOCAL_BASE.to_owned(), false)
            };
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: *repo,
                    mode,
                    path: checkout.local_path.to_string_lossy().into_owned(),
                    base_ref: before.clone(),
                    dirty,
                    files_changed: None,
                },
                before_hash: before,
                vcs: checkout.vcs,
            });
        }

        // D28: the session runs in the primary's own checkout, and every other tree of the scope is
        // somewhere else on the box entirely.
        let cwd = match checkouts
            .iter()
            .find(|(_, checkout)| checkout.is_primary)
            .or_else(|| checkouts.first())
        {
            Some((_, checkout)) => checkout.local_path.clone(),
            None => {
                let cwd = session_dir(&self.config.scratch_root, run, step);
                create_directory(&cwd).await?;
                cwd
            }
        };
        let extra_dirs = trees
            .iter()
            .map(|prepared| PathBuf::from(&prepared.tree.path))
            .filter(|path| !path.starts_with(&cwd))
            .collect();
        Ok(Prepared {
            trees,
            cwd,
            extra_dirs,
        })
    }

    /// `worktree` (plan D23, D38): one locked linked worktree per repository under
    /// `<root>/<run>/<step>/`, each on its own `htui/<step>` branch at the source's `HEAD` — or at
    /// the slot's base for a fan-out candidate (D54(a)).
    async fn prepare_worktree(
        &self,
        run: RunId,
        step: StepId,
        checkouts: &[(RepoId, RepoCheckout)],
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        let git = self.cli()?.clone();
        let cwd = session_dir(&self.config.scratch_root, run, step);
        create_directory(&cwd).await?;
        let branch = format!("htui/{step}");

        let mut trees = Vec::with_capacity(checkouts.len());
        for (repo, checkout) in checkouts {
            let local = checkout.local_path.clone();
            if blocking(move || git::has_submodules(&local)).await? {
                return Err(IsolateError::Refused(submodules_refused()));
            }
            let source_head = self.start_of(slot, *repo, checkout).await?;
            let path = cwd.join(&checkout.name);
            let before = self
                .worktree_at(
                    &git,
                    *repo,
                    checkout,
                    &path,
                    &branch,
                    &source_head,
                    step,
                    run,
                )
                .await?;
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: *repo,
                    mode: Isolation::Worktree,
                    path: path.to_string_lossy().into_owned(),
                    base_ref: before.clone(),
                    dirty: false,
                    files_changed: None,
                },
                before_hash: before,
                vcs: Vcs::Git,
            });
        }
        // D28: every tree of this mode is under one common parent, so the session needs no
        // `extra_dirs` to reach any of them.
        Ok(Prepared {
            trees,
            cwd,
            extra_dirs: Vec::new(),
        })
    }

    /// The tree at `path`, made or found, and the `before_hash` that goes with it.
    ///
    /// D38's idempotence, and blueprint H-1's crash window with it: a second `prepare` for the same
    /// `(run, step)` finds the tree it made, and the branch — not the source's `HEAD`, which may
    /// have moved in between — is what says where the step started.
    ///
    /// H-5's half-made tree is **repaired** with D47's `reset --hard` rather than removed and
    /// re-added, which is a departure from blueprint §6.3 with a reason: `git worktree add -b`
    /// refuses a branch that already exists (`git.rs`'s own
    /// `add_worktree_on_an_existing_branch_is_a_git_error_naming_the_branch` pins that), and the
    /// remove-then-add path leaves exactly that branch behind. A tree whose `HEAD` cannot even be
    /// read — a `.git` file pointing at a `worktrees/<id>` entry somebody pruned — is not a
    /// repository any more, so `reset --hard` inside it could only fail, forever: it is removed and
    /// re-added onto the existing branch **without** `-b` ([`Cli::add_worktree_on_branch`]). The
    /// remove-and-re-add with `-b` survives for the one case where `-b` is legal: a tree with no
    /// branch at all.
    #[expect(
        clippy::too_many_arguments,
        reason = "every one of them is a fact of the tree being made; a struct for them would be \
                  named once and read once"
    )]
    async fn worktree_at(
        &self,
        git: &Cli,
        repo_id: RepoId,
        checkout: &RepoCheckout,
        path: &Path,
        branch: &str,
        source_head: &str,
        step: StepId,
        run: RunId,
    ) -> Result<String, IsolateError> {
        let local = checkout.local_path.clone();
        if path.join(".git").exists() {
            let (repo, name) = (local.clone(), branch.to_owned());
            match blocking(move || git::branch_target(&repo, &name)).await? {
                Some(base) => {
                    let tree = path.to_path_buf();
                    let Ok(head) = blocking(move || git::head(&tree)).await else {
                        self.under_admin(repo_id, || {
                            git::with_retry("worktree remove", || git.remove_worktree(&local, path))
                        })
                        .await?;
                        remove_directory(path).await?;
                        self.under_admin(repo_id, || {
                            git::with_retry("worktree add", || {
                                git.add_worktree_on_branch(&local, path, step, run, &base)
                            })
                        })
                        .await?;
                        return Ok(base);
                    };
                    let at_base = head == base;
                    let tree = path.to_path_buf();
                    let clean = at_base
                        && matches!(blocking(move || git::is_dirty(&tree)).await, Ok(false));
                    if !clean {
                        git::with_retry("reset --hard", || git.reset_hard(path, &base)).await?;
                    }
                    return Ok(base);
                }
                None => {
                    self.under_admin(repo_id, || {
                        git::with_retry("worktree remove", || git.remove_worktree(&local, path))
                    })
                    .await?;
                    remove_directory(path).await?;
                }
            }
        }
        self.under_admin(repo_id, || {
            git::with_retry("worktree add", || {
                git.add_worktree(&local, path, step, run, source_head)
            })
        })
        .await?;
        Ok(source_head.to_owned())
    }

    /// `copy` (plan D35, D47; blueprint A-2): a whole filesystem copy of the checkout per
    /// repository, reset to the source's `HEAD` — or to the slot's base for a fan-out candidate
    /// (D54(a), D57) — and labelled with the base it was taken from.
    async fn prepare_copy(
        &self,
        run: RunId,
        step: StepId,
        checkouts: &[(RepoId, RepoCheckout)],
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        let git = self.cli()?.clone();
        let cwd = session_dir(&self.config.scratch_root, run, step);
        create_directory(&cwd).await?;
        let branch = format!("htui/{step}");
        let excludes = copy::excludes(&self.config.copy_exclude);

        let mut trees = Vec::with_capacity(checkouts.len());
        for (repo, checkout) in checkouts {
            // Blueprint §6.3's order: D35's two `.git` refusals answer before anything is
            // measured and before the reuse branch is even consulted.
            let source = checkout.local_path.clone();
            blocking(move || copy::check_source(&source)).await?;
            let source_head = self.start_of(slot, *repo, checkout).await?;
            let path = cwd.join(&checkout.name);
            // D57: every candidate of the group makes its own copy of this tree.
            let copies = slot.map_or(1, |slot| u64::try_from(slot.width).unwrap_or(1).max(1));
            let before = self
                .copy_at(
                    &git,
                    checkout,
                    &path,
                    &branch,
                    &source_head,
                    &excludes,
                    copies,
                )
                .await?;
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: *repo,
                    mode: Isolation::Copy,
                    path: path.to_string_lossy().into_owned(),
                    base_ref: before.clone(),
                    dirty: false,
                    files_changed: None,
                },
                before_hash: before,
                vcs: Vcs::Git,
            });
        }
        Ok(Prepared {
            trees,
            cwd,
            extra_dirs: Vec::new(),
        })
    }

    /// The copy at `path`, made or found, and the `before_hash` that goes with it.
    ///
    /// D38's reuse reads the `htui/<step>` label **inside the copy** (blueprint A-2): `copy` never
    /// writes a ref into the source, so the label in the scratch tree is the only durable record of
    /// the base once the agent has committed over the copy's `HEAD`.
    ///
    /// The order of the last four steps is this module's, and it is load-bearing (T4's third
    /// finding): the copy is built as `<name>.partial`, then reset, then labelled, and only then
    /// renamed. An interruption anywhere before the rename leaves nothing the reuse branch above
    /// will look at, so the next `prepare` starts the copy again rather than handing an agent a
    /// tree that was never reset.
    #[expect(
        clippy::too_many_arguments,
        reason = "every one of them is a fact of the copy being made; a struct for them would be \
                  named once and read once"
    )]
    async fn copy_at(
        &self,
        git: &Cli,
        checkout: &RepoCheckout,
        path: &Path,
        branch: &str,
        source_head: &str,
        excludes: &[copy::Exclude],
        copies: u64,
    ) -> Result<String, IsolateError> {
        if path.exists() {
            let (tree, name) = (path.to_path_buf(), branch.to_owned());
            if path.join(".git").is_dir()
                && let Some(base) = blocking(move || git::branch_target(&tree, &name)).await?
            {
                return Ok(base);
            }
            // Anything else standing where the copy goes was not finished by us — the rename is
            // what makes a copy visible, and it runs after the label.
            remove_directory(path).await?;
        }

        let (source, owned) = (checkout.local_path.clone(), excludes.to_vec());
        let cap = self.config.copy_max_total_bytes;
        blocking(move || {
            copy::measure_within_cap(&source, &owned, cap, copies, copy::CopySource::Checkout)
        })
        .await?;

        let (source, owned, destination) = (
            checkout.local_path.clone(),
            excludes.to_vec(),
            path.to_path_buf(),
        );
        let partial = blocking(move || {
            copy::copy_into_partial(&source, &destination, &owned, copy::CopySource::Checkout)
        })
        .await?;

        // D47: the reset is `git reset --hard` and nothing is composed out of `gix` primitives.
        git::with_retry("reset --hard", || git.reset_hard(&partial, source_head)).await?;
        let (tree, name, target) = (partial.clone(), branch.to_owned(), source_head.to_owned());
        git::with_retry("create branch", move || {
            let (tree, name, target) = (tree.clone(), name.clone(), target.clone());
            async move { blocking(move || git::create_branch(&tree, &name, &target)).await }
        })
        .await?;

        let destination = path.to_path_buf();
        blocking(move || copy::finish_partial(&destination)).await?;
        Ok(source_head.to_owned())
    }

    /// MOD-145 P7, P15: `worktree` and `copy` over a scope partitioned by kind. The git
    /// checkouts go through [`prepare_worktree`](Self::prepare_worktree) or
    /// [`prepare_copy`](Self::prepare_copy) **only when there are any** — a folder-only or empty
    /// scope never asks for `git` — and every folder is copied with its manifest
    /// ([`prepare_folder_copy`](Self::prepare_folder_copy)), all under the one session directory.
    /// The trees come back in scope order.
    async fn prepare_isolated(
        &self,
        run: RunId,
        step: StepId,
        checkouts: &[(RepoId, RepoCheckout)],
        isolation: Isolation,
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        let (repos, folders): (Vec<_>, Vec<_>) = checkouts
            .iter()
            .cloned()
            .partition(|(_, checkout)| checkout.vcs.is_git());
        let mut prepared = if repos.is_empty() {
            let cwd = session_dir(&self.config.scratch_root, run, step);
            create_directory(&cwd).await?;
            Prepared {
                trees: Vec::new(),
                cwd,
                extra_dirs: Vec::new(),
            }
        } else if isolation == Isolation::Worktree {
            self.prepare_worktree(run, step, &repos, slot).await?
        } else {
            self.prepare_copy(run, step, &repos, slot).await?
        };
        for (repo, checkout) in &folders {
            let tree = self
                .prepare_folder_copy(step, &prepared.cwd, *repo, checkout)
                .await?;
            prepared.trees.push(tree);
        }
        prepared.trees.sort_by_key(|tree| {
            checkouts
                .iter()
                .position(|(repo, _)| *repo == tree.tree.repo_id)
        });
        Ok(prepared)
    }

    /// MOD-145 P8: a folder's copy at `<cwd>/<name>`, with its manifest written beside the run's
    /// trees ([`folder::manifest_path_for`]) before the copy is renamed into place. The base is
    /// [`folder_copy_base`] of the manifest's sha256; the copy is never dirty.
    ///
    /// D38: a copy found with its manifest is reused and answers the same base; one without is
    /// rebuilt. The manifest is taken over the partial copy itself, so it is exactly what the copy
    /// started with even when the source changes while it is copied.
    async fn prepare_folder_copy(
        &self,
        step: StepId,
        cwd: &Path,
        repo: RepoId,
        checkout: &RepoCheckout,
    ) -> Result<PreparedTree, IsolateError> {
        let path = cwd.join(&checkout.name);
        let manifest = folder::manifest_path_for(&path)
            .ok_or_else(|| IsolateError::Refused(folder_manifest_missing(&checkout.name)))?;
        let excludes = copy::excludes_for(&self.config.copy_exclude, copy::CopySource::Folder);

        let found = if path.exists() {
            let read = manifest.clone();
            match blocking(move || folder::read_manifest(&read)).await {
                Ok(Some((_, hex))) => Some(hex),
                Ok(None) | Err(_) => {
                    remove_directory(&path).await?;
                    None
                }
            }
        } else {
            None
        };
        let hex = match found {
            Some(hex) => hex,
            None => {
                let (source, owned, destination, cap) = (
                    checkout.local_path.clone(),
                    excludes.clone(),
                    path.clone(),
                    self.config.copy_max_total_bytes,
                );
                let manifest = manifest.clone();
                blocking(move || {
                    copy::measure_within_cap(&source, &owned, cap, 1, copy::CopySource::Folder)?;
                    let partial = copy::copy_into_partial(
                        &source,
                        &destination,
                        &owned,
                        copy::CopySource::Folder,
                    )?;
                    let taken = folder::manifest_of(&partial, &owned)?;
                    let hex = folder::write_manifest(&manifest, &taken)?;
                    copy::finish_partial(&destination)?;
                    Ok(hex)
                })
                .await?
            }
        };
        let base = folder_copy_base(&hex);
        Ok(PreparedTree {
            tree: RunStepTree {
                run_step_id: step,
                repo_id: repo,
                mode: Isolation::Copy,
                path: path.to_string_lossy().into_owned(),
                base_ref: base.clone(),
                dirty: false,
                files_changed: None,
            },
            before_hash: base,
            vcs: Vcs::Folder,
        })
    }

    /// MOD-145 P8: one folder `copy` row's plan, read on the blocking pool: its manifest, the
    /// copy now and the source now. A missing copy or manifest refuses, and so does a manifest
    /// whose digest is not the row's base (F2 O-M1): it sits one `..` from the agent's `cwd`.
    async fn folder_plan(
        &self,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
    ) -> Result<folder::SyncPlan, IsolateError> {
        let copy_path = PathBuf::from(&tree.path);
        if !copy_path.is_dir() {
            return Err(IsolateError::Refused(copy_tree_vanished(&copy_path)));
        }
        let manifest = folder::manifest_path_for(&copy_path)
            .ok_or_else(|| IsolateError::Refused(folder_manifest_missing(&checkout.name)))?;
        let (source_root, owned) = (
            checkout.local_path.clone(),
            copy::excludes_for(&self.config.copy_exclude, copy::CopySource::Folder),
        );
        let (repo, base) = (checkout.name.clone(), tree.base_ref.clone());
        blocking(move || {
            let Some((manifest, hex)) = folder::read_manifest(&manifest)? else {
                return Err(IsolateError::Refused(folder_manifest_missing(&repo)));
            };
            if folder_copy_base(&hex) != base {
                return Err(IsolateError::Refused(folder_manifest_changed(&repo)));
            }
            let copy = folder::manifest_of(&copy_path, &owned)?;
            let source = folder::manifest_of(&source_root, &owned)?;
            let mut plan = folder::plan_sync(&manifest, &copy, &source);
            // A write the source cannot take inside the folder refuses like a conflict, so it
            // too is caught before any folder of the step is written.
            let blocked = folder::blocked_writes(&plan, &source_root)?;
            if !blocked.is_empty() {
                plan.conflicts.extend(blocked);
                plan.conflicts.sort();
            }
            Ok(plan)
        })
        .await
    }

    /// `capture` for one row, without the guard release the caller owns.
    async fn capture_rows(
        &self,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<Vec<RunStepCommit>, IsolateError> {
        let mut commits = Vec::with_capacity(trees.len());
        for tree in trees {
            // MOD-145 P8: a folder has no commits; its changes go back through `sync_folders`.
            if self.is_folder_row(tree) {
                continue;
            }
            let checkout = self.checkout_of(tree)?.clone();
            let after = match tree.mode {
                Isolation::Local | Isolation::SharedSerialized => {
                    self.capture_in_place(step, tree, &checkout).await?
                }
                Isolation::Worktree => self.capture_worktree(step, tree, &checkout).await?,
                Isolation::Copy => self.capture_copy(tree).await?,
            };
            commits.push(RunStepCommit {
                run_step_id: step,
                repo_id: tree.repo_id,
                before_hash: tree.base_ref.clone(),
                after_hash: after,
            });
        }
        Ok(commits)
    }

    /// `capture` for a tree that is the checkout itself: `HEAD`, and D26's label for the serialised
    /// mode.
    async fn capture_in_place(
        &self,
        step: StepId,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
    ) -> Result<Option<String>, IsolateError> {
        let after = self.head_of(checkout).await?;
        if after == tree.base_ref {
            return Ok(None);
        }
        if tree.mode == Isolation::SharedSerialized {
            // D26: the label is the only durable record that this step is what moved the shared
            // checkout. `PreviousValue::MustNotExist` tolerates a label already at exactly this
            // target and refuses only a move, which is what makes a `capture` that runs twice safe.
            let path = checkout.local_path.clone();
            let name = format!("htui/{step}");
            let target = after.clone();
            git::with_retry("create branch", move || {
                let (path, name, target) = (path.clone(), name.clone(), target.clone());
                async move { blocking(move || git::create_branch(&path, &name, &target)).await }
            })
            .await?;
        }
        Ok(Some(after))
    }

    /// `capture` for a linked worktree: its `HEAD`, and D27's removal of the tree that earned
    /// nothing.
    ///
    /// A tree that is no longer there is blueprint H-4: an earlier `capture` removed it and the
    /// crash happened before `record_commits`. The branch survives every removal, so it — not the
    /// vanished tree — is what answers the second time.
    async fn capture_worktree(
        &self,
        step: StepId,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
    ) -> Result<Option<String>, IsolateError> {
        let path = PathBuf::from(&tree.path);
        if !path.join(".git").exists() {
            let (repo, name) = (checkout.local_path.clone(), format!("htui/{step}"));
            let label = blocking(move || git::branch_target(&repo, &name)).await?;
            return Ok(label.filter(|target| *target != tree.base_ref));
        }

        let read = path.clone();
        let after = blocking(move || git::head(&read)).await?;
        if after != tree.base_ref {
            return Ok(Some(after));
        }

        // D27: a clean tree the step committed nothing to is litter, and the run may hold dozens
        // of them. A dirty one is the agent's unfinished work and stays for milestone 5's sweep.
        // "Clean" here is stricter than D24's: an untracked file is work too, and the double
        // `--force` below would delete it for good (ANA-2 `:2065`, risk 2).
        let read = path.clone();
        let litter =
            blocking(move || Ok(!git::is_dirty(&read)? && !git::has_untracked_files(&read)?))
                .await?;
        if litter {
            let git = self.cli()?.clone();
            let local = checkout.local_path.clone();
            self.under_admin(tree.repo_id, || {
                git::with_retry("worktree remove", || git.remove_worktree(&local, &path))
            })
            .await?;
        }
        Ok(None)
    }

    /// `capture` for a copy: its `HEAD`, and nothing else.
    ///
    /// Cleanup is run-terminal, so a copy is never removed at capture (D27 is the `worktree`
    /// mode's rule alone) and a copy that is gone is a tree somebody else deleted — blueprint H-4's
    /// refusal, because there is no branch in the source to read the answer from.
    async fn capture_copy(&self, tree: &RunStepTree) -> Result<Option<String>, IsolateError> {
        let path = PathBuf::from(&tree.path);
        if !path.join(".git").is_dir() {
            return Err(IsolateError::Refused(copy_tree_vanished(&path)));
        }
        let after = blocking(move || git::head(&path)).await?;
        Ok((after != tree.base_ref).then_some(after))
    }

    /// `git worktree remove --force --force` for one row, through D39's retry.
    async fn remove_worktree_of(&self, tree: &RunStepTree) -> Result<(), IsolateError> {
        let local = self.checkout_of(tree)?.local_path.clone();
        let git = self.cli()?.clone();
        let path = PathBuf::from(&tree.path);
        self.under_admin(tree.repo_id, || {
            git::with_retry("worktree remove", || git.remove_worktree(&local, &path))
        })
        .await
    }

    /// D46's report: every entry a `worktrees()` read still lists under `run_dir`, as errors.
    async fn stale_entries(&self, repo: RepoId, run_dir: &Path) -> Vec<IsolateError> {
        let Some(checkout) = self.config.repos.get(&repo) else {
            return vec![IsolateError::Refused(no_checkout_for_repo())];
        };
        let (local, root) = (checkout.local_path.clone(), run_dir.to_path_buf());
        match blocking(move || git::worktrees_under(&local, &root)).await {
            Ok(paths) => paths
                .iter()
                .map(|path| IsolateError::Git(stale_worktree(path)))
                .collect(),
            Err(err) => vec![err],
        }
    }

    /// One repository's slice of [`Isolator::diff`]: its name, its range and both texts, or `None`
    /// when the row committed nothing. The range is [`range_of`](Self::range_of)'s.
    async fn diff_of(
        &self,
        git: &Cli,
        trees: &[RunStepTree],
        commit: &RunStepCommit,
    ) -> Result<Option<(String, String, String, String)>, IsolateError> {
        let Some(range) = self.range_of(trees, commit).await? else {
            return Ok(None);
        };
        let stat = git
            .diff(&range.repo, &range.before, &range.after, true)
            .await?;
        let patch = git
            .diff(&range.repo, &range.before, &range.after, false)
            .await?;
        Ok(Some((
            range.name,
            format!("{}..{}", range.before, range.after),
            stat,
            patch,
        )))
    }

    /// MOD-9 D119: the repository and range `diff` reads for one committed row — the copy tree or
    /// the checkout (D74), the reconcile merge from its first parent (D141, D146) — or `None` when
    /// the row committed nothing. [`diff_of`](Self::diff_of) and
    /// [`changed_paths`](Isolator::changed_paths) both read it, so they never disagree on a range.
    ///
    /// D74 (blueprint A-3) chooses the repository that holds `after`: a `copy` tree's own object
    /// database until reconcile, and the checkout after it, because the merge commit exists only
    /// there; every other mode shares the checkout's object database.
    ///
    /// The range is the row's `before..after`, except for a step's own reconcile merge (plan
    /// D141, [`git::reconcile_parent`]): that is diffed from its first parent, which is the base
    /// itself unless another run's merge moved the primary first (D136). Plan D146: whether
    /// `after` is that merge is always asked of the checkout, where the merge lives, never of a
    /// `copy` tree, and only for a `worktree` or `copy` row: the in-place modes never merge.
    async fn range_of(
        &self,
        trees: &[RunStepTree],
        commit: &RunStepCommit,
    ) -> Result<Option<Range>, IsolateError> {
        let before = commit.before_hash.as_str();
        let Some(after) = commit
            .after_hash
            .as_deref()
            .filter(|after| *after != before)
        else {
            return Ok(None);
        };
        let checkout = self
            .config
            .repos
            .get(&commit.repo_id)
            .ok_or_else(|| IsolateError::Refused(no_checkout_for_repo()))?;
        // A copy that is gone, or does not hold the commit, falls back to the checkout; a commit
        // neither holds is `git diff`'s own refusal.
        let repo = self.repo_holding(trees, commit.repo_id, after).await?;
        // D141: a merge onto a primary another run moved is diffed against its first parent, so
        // the range holds this step's change and never the other run's. D146: the merge is
        // recognised on the checkout only, tied to its first-parent line, and only for a tree
        // whose reconcile merges: under `local` and `shared_serialized` the agent commits onto
        // that line itself, so a two-parent commit there is never htui's.
        let merges = trees.iter().any(|tree| {
            tree.repo_id == commit.repo_id
                && matches!(tree.mode, Isolation::Worktree | Isolation::Copy)
        });
        let mut merged_onto = None;
        if merges {
            let (probe, base, hex, step) = (
                checkout.local_path.clone(),
                before.to_owned(),
                after.to_owned(),
                commit.run_step_id,
            );
            merged_onto =
                blocking(move || git::reconcile_parent(&probe, &base, &hex, step)).await?;
        }
        let before = merged_onto.as_deref().unwrap_or(before);
        Ok(Some(Range {
            repo,
            name: checkout.name.clone(),
            before: before.to_owned(),
            after: after.to_owned(),
        }))
    }
}

/// MOD-9 D119: one committed row's range, as [`GixIsolator::range_of`] chose it.
#[derive(Debug)]
struct Range {
    /// The repository that holds `after` (D74).
    repo: PathBuf,
    /// The checkout's name, for a multi-repo diff's headers.
    name: String,
    /// The range's start: the row's `before_hash`, or a reconcile merge's first parent (D141).
    before: String,
    /// The row's `after_hash`.
    after: String,
}

/// The primary checkout is not where `reconcile` left it, so there is nothing safe to merge into.
#[must_use]
pub fn primary_moved(head: &str) -> String {
    format!("primary_moved: {head}")
}

/// ANA-2 `:978-979`: the primary tree carries uncommitted work, so a merge into it would mix the
/// step's changes with somebody else's.
#[must_use]
pub fn dirty_primary_tree() -> String {
    "dirty_primary_tree".to_owned()
}

/// MOD-133 M3 D1, D3 (probe C12): `Refused(run_branch_checked_out)` when `branch` is checked out
/// in `local` or one of its linked worktrees ([`git::checked_out_at`]). The caller holds the
/// repository's admin lock.
async fn refuse_checked_out(local: &Path, branch: &str) -> Result<(), IsolateError> {
    let (read, full) = (local.to_path_buf(), format!("refs/heads/{branch}"));
    match blocking(move || git::checked_out_at(&read, &full)).await? {
        Some(path) => Err(IsolateError::Refused(run_branch_checked_out(branch, &path))),
        None => Ok(()),
    }
}

/// MOD-133 M3 D1 (probe C12): the run branch is checked out at `path`, so moving it by
/// `update-ref` would leave that tree's index and files behind its `HEAD`.
#[must_use]
pub fn run_branch_checked_out(branch: &str, path: &Path) -> String {
    format!(
        "run_branch_checked_out: `{branch}` is checked out at {}; switch that tree off it",
        path.display()
    )
}

/// MOD-133 M3 D3, D5: the checkout has no `refs/heads/<branch>` to land onto or to push.
#[must_use]
pub fn no_run_branch(branch: &str) -> String {
    format!("no_run_branch: `{branch}`")
}

/// MOD-132 M2 P9: the checkout has no `refs/heads/<branch>` a driven run's collect moved, so
/// there is no collected tip to land.
#[must_use]
pub fn no_collected_branch(branch: &str) -> String {
    format!("no_collected_branch: `{branch}` is not in this checkout; collect the run again")
}

/// MOD-133 M3 D3: the run's landing tree at `path` carries uncommitted work. Never
/// [`dirty_primary_tree`], which would blame the person's own checkout.
#[must_use]
pub fn dirty_landing_tree(path: &Path) -> String {
    format!("dirty_landing_tree: {}", path.display())
}

/// MOD-133 M3 D3: the run branch is not on the step's base line (or already holds the step with
/// no merge naming it), so there is nothing safe to merge onto; [`primary_moved`]'s run-branch
/// twin.
#[must_use]
pub fn run_branch_moved(branch: &str, tip: &str) -> String {
    format!(
        "run_branch_moved: `{branch}` is at {}",
        land::short_hash(tip)
    )
}

/// MOD-133 M3 D3 (defence in depth behind the snapshot's D4 refusal): a `local` or
/// `shared_serialized` tree of a repo that integrates by `pull_request` committed into the
/// primary checkout itself, which a run branch never holds.
#[must_use]
pub fn run_branch_in_place() -> String {
    "run_branch_in_place".to_owned()
}

/// The winner's tip of an isolated tree, `None` when it is the base (nothing committed): read
/// from the `htui/<step>` branch for a `worktree` (the tree itself may be gone — D27 removed it),
/// and from the copy's own `HEAD` for a `copy`, whose label never moved past the base
/// (blueprint A-2).
async fn isolated_tip(
    step: StepId,
    tree: &RunStepTree,
    local: &Path,
) -> Result<Option<String>, IsolateError> {
    let tip = match tree.mode {
        Isolation::Copy => {
            let path = PathBuf::from(&tree.path);
            if !path.join(".git").is_dir() {
                return Err(IsolateError::Refused(copy_tree_vanished(&path)));
            }
            Some(blocking(move || git::head(&path)).await?)
        }
        _ => {
            let (repo, name) = (local.to_path_buf(), format!("htui/{step}"));
            blocking(move || git::branch_target(&repo, &name)).await?
        }
    };
    Ok(tip.filter(|tip| *tip != tree.base_ref))
}

/// `remove_dir_all` where an absent directory is the outcome asked for, not a failure.
///
/// On the blocking pool, like every other filesystem walk here: a tree under the scratch root can
/// hold a whole `target/`, and deleting it is not work for a runtime worker.
async fn remove_directory(path: &Path) -> Result<(), IsolateError> {
    let path = path.to_path_buf();
    blocking(move || match std::fs::remove_dir_all(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(IsolateError::Io(err)),
    })
    .await
}

/// `create_dir_all` on the blocking pool, for the same reason as [`remove_directory`].
async fn create_directory(path: &Path) -> Result<(), IsolateError> {
    let path = path.to_path_buf();
    blocking(move || Ok(std::fs::create_dir_all(&path)?)).await
}

impl Isolator for GixIsolator {
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        Box::pin(async move {
            let checkouts = self.resolve_scope(scope)?;
            // MOD-145 P2: `shared_serialized` needs git. The snapshot refused the phase already;
            // this refuses before any guard is taken or anything is made.
            if isolation == Isolation::SharedSerialized
                && let Some((_, folder)) = checkouts.iter().find(|(_, c)| !c.vcs.is_git())
            {
                return Err(IsolateError::Refused(folder_needs_git(
                    &folder.name,
                    THIS_PHASE,
                )));
            }
            match isolation {
                Isolation::Local | Isolation::SharedSerialized => {
                    let prepared = self
                        .prepare_in_place(run, step, &checkouts, isolation, slot)
                        .await;
                    if prepared.is_err() {
                        // A refusal after the guard was taken has no `run_step_tree` row to its
                        // name, so no `cleanup` would ever be handed it (blueprint A-1 releases
                        // by row): the guard goes back here or it never goes back at all.
                        self.release_step(step);
                    }
                    prepared
                }
                // D40: the two modes that shell out answer with the probe's own sentence before
                // they touch a filesystem — when the scope holds a git repo at all (P15).
                Isolation::Worktree | Isolation::Copy => {
                    self.prepare_isolated(run, step, &checkouts, isolation, slot)
                        .await
                }
            }
        })
    }

    /// Blueprint A-1: this is where a `shared_serialized` step's guard is released — at the
    /// `capture` of the step that took it, not at the run's `cleanup`.
    ///
    /// Released on the error path too: a step whose capture failed is over, and the next step of
    /// the same run must not wait for a `cleanup` that only runs when the whole run is terminal.
    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            let captured = self.capture_rows(step, trees).await;
            self.release_step(step);
            captured
        })
    }

    /// D54(b): `resolve_scope`'s refusals, then each checkout's
    /// `HEAD`. A read: no guard, no `git` child.
    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(async move {
            let mut base = BTreeMap::new();
            for (repo, checkout) in self.resolve_scope(scope)? {
                // MOD-145 P14: a folder has no `HEAD`, so no entry.
                if !checkout.vcs.is_git() {
                    continue;
                }
                base.insert(repo, self.head_of(&checkout).await?);
            }
            Ok(base)
        })
    }

    /// MOD-133 M3 D1: `GixIsolator::ensure_run_branch` per repo, in `RepoId` order. `gix`
    /// reads and ref edits only: no `git` child, no tree touched.
    fn run_branches<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(async move {
            let mut tips = BTreeMap::new();
            for (repo, branch) in branches {
                let checkout = self
                    .config
                    .repos
                    .get(repo)
                    .ok_or_else(|| IsolateError::Refused(no_checkout_for_repo()))?;
                // MOD-145 P14: a folder integrates locally and is never named a run branch.
                if !checkout.vcs.is_git() {
                    continue;
                }
                tips.insert(
                    *repo,
                    self.ensure_run_branch(*repo, checkout, branch).await?,
                );
            }
            Ok(tips)
        })
    }

    /// D55: two `git diff`s per committed row (stat, then patch), in the order of `commits`
    /// (blueprint F-J: `repo_id` order, which is what the engine hands). No usable `git` is
    /// `Ok(None)`: the diff is advisory, and its absence degrades a prompt rather than failing it.
    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        Box::pin(async move {
            let Ok(git) = self.cli() else {
                return Ok(None);
            };
            let git = git.clone();
            let mut parts = Vec::new();
            for commit in commits {
                if let Some(part) = self.diff_of(&git, trees, commit).await? {
                    parts.push(part);
                }
            }
            Ok(match parts.as_slice() {
                [] => None,
                [(_, range, stat, patch)] => Some(DiffBlock {
                    range: range.clone(),
                    stat: stat.clone(),
                    diff: patch.clone(),
                }),
                several => Some(DiffBlock {
                    range: several
                        .iter()
                        .map(|(name, range, _, _)| format!("{name}:{range}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    stat: under_repo_headers(
                        several
                            .iter()
                            .map(|(name, _, stat, _)| (name.as_str(), stat.as_str())),
                    ),
                    diff: under_repo_headers(
                        several
                            .iter()
                            .map(|(name, _, _, patch)| (name.as_str(), patch.as_str())),
                    ),
                }),
            })
        })
    }

    /// MOD-9 D119: one `git diff --name-only` per committed row, over `range_of`'s range — the
    /// one `diff` reads. No usable `git` is the empty set, as `diff` is `Ok(None)`.
    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        Box::pin(async move {
            let Ok(git) = self.cli() else {
                return Ok(ChangedPaths::default());
            };
            let git = git.clone();
            let mut changed = ChangedPaths::default();
            for commit in commits {
                let Some(range) = self.range_of(trees, commit).await? else {
                    continue;
                };
                let part = git
                    .name_only(&range.repo, &range.before, &range.after)
                    .await?;
                changed.truncated |= part.truncated;
                changed
                    .paths
                    .extend(part.paths.into_iter().map(|path| (commit.repo_id, path)));
            }
            changed.paths.sort();
            changed.paths.dedup();
            Ok(changed)
        })
    }

    /// MOD-89 D2: [`env_files::scan`] on the blocking pool, pruning `.git` and
    /// [`copy::excludes`] of the configured list — `copy`'s own, so a `local` step on a large
    /// checkout skips `target/` and `node_modules/`. Only a blocking task that did not finish is
    /// an `Err`; the scan itself fails open.
    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        Box::pin(async move {
            let excludes = copy::excludes(&self.config.copy_exclude);
            let (cwd, extra_dirs) = (cwd.to_path_buf(), extra_dirs.to_vec());
            blocking(move || {
                Ok(env_files::scan(
                    &cwd,
                    &extra_dirs,
                    &excludes,
                    env_files::SCAN_CAP,
                ))
            })
            .await
        })
    }

    /// MOD-166 D7: [`git::paths_at`] in the repo's checkout on this box, on the blocking pool. A
    /// repo with no checkout here, or a commit the checkout lacks, answers none.
    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        Box::pin(async move {
            let Some(checkout) = self.config.repos.get(&repo).filter(|c| c.vcs.is_git()) else {
                return Ok(Vec::new());
            };
            let (local, commit, paths) = (
                checkout.local_path.clone(),
                commit.to_owned(),
                paths.to_vec(),
            );
            blocking(move || git::paths_at(&local, &commit, &paths)).await
        })
    }

    /// MOD-166 D8: [`git::pin_view`] over the repo's checkout on this box. A repo with no
    /// checkout here answers `None`, as does a checkout without the branch or the commit.
    fn pin_view<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        Box::pin(async move {
            let Some(checkout) = self.config.repos.get(&repo).filter(|c| c.vcs.is_git()) else {
                return Ok(None);
            };
            git::pin_view(
                self.cli()?,
                &checkout.local_path,
                default_branch,
                pinned,
                paths,
            )
            .await
        })
    }

    /// MOD-133 M3 D3: an in-place tree of a repo with a run branch refuses before any tree is
    /// read or merged; then per tree, a `worktree`/`copy` tree with a run branch lands onto it
    /// (`GixIsolator::reconcile_onto_branch`) and every other tree as before.
    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            let branch_of = |tree: &RunStepTree| {
                onto.and_then(|onto| {
                    onto.branches
                        .get(&tree.repo_id)
                        .map(|branch| (onto.run, branch.as_str()))
                })
            };
            // MOD-145 P14: a folder has no commits to land.
            let trees: Vec<&RunStepTree> = trees
                .iter()
                .filter(|tree| !self.is_folder_row(tree))
                .collect();
            if trees.iter().any(|tree| {
                matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized)
                    && branch_of(tree).is_some()
            }) {
                return Err(IsolateError::Refused(run_branch_in_place()));
            }
            let mut commits = Vec::with_capacity(trees.len());
            for tree in trees {
                let checkout = self.checkout_of(tree)?.clone();
                let after = match (tree.mode, branch_of(tree)) {
                    (Isolation::Local | Isolation::SharedSerialized, _) => {
                        self.reconcile_in_place(winner, tree, &checkout, siblings)
                            .await?
                    }
                    (Isolation::Worktree | Isolation::Copy, Some((run, branch))) => {
                        self.reconcile_onto_branch(winner, tree, &checkout, run, branch)
                            .await?
                    }
                    // D54(d): a fan-out winner is merged alone; the losers' labels stay.
                    (Isolation::Worktree | Isolation::Copy, None) => {
                        self.reconcile_isolated(winner, tree, &checkout).await?
                    }
                };
                commits.push(RunStepCommit {
                    run_step_id: winner,
                    repo_id: tree.repo_id,
                    before_hash: tree.base_ref.clone(),
                    after_hash: after,
                });
            }
            Ok(commits)
        })
    }

    fn premerge<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        Box::pin(async move {
            let _ = step;
            // MOD-145 P14: a folder has no part ranges to merge.
            let trees: Vec<&RunStepTree> = trees
                .iter()
                .filter(|tree| !self.is_folder_row(tree))
                .collect();
            // D40's rule: a repo-less run needs no `git`.
            if trees.is_empty() {
                return Ok(PremergeReport::default());
            }
            let git = self.cli()?.clone();
            let mut repos = Vec::with_capacity(trees.len());
            for tree in trees {
                repos.push(self.premerge_repo(&git, tree, parts).await?);
            }
            Ok(PremergeReport { repos })
        })
    }

    fn unmerged<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        Box::pin(async move {
            let _ = step;
            if heads.is_empty() {
                return Ok(Vec::new());
            }
            // MOD-145 P14: a folder row is never read for a range.
            let trees: Vec<RunStepTree> = trees
                .iter()
                .filter(|tree| !self.is_folder_row(tree))
                .cloned()
                .collect();
            let git = self.cli()?.clone();
            let mut failing = BTreeSet::new();
            for head in heads {
                self.unmerged_in(&git, &trees, head, parts, &mut failing)
                    .await?;
            }
            Ok(parts
                .iter()
                .map(|part| part.step)
                .filter(|step| failing.contains(step))
                .collect())
        })
    }

    /// D36: run-terminal, never at step end, and every row is processed before the first failure
    /// is returned — a tree left behind because another one refused to go is a tree nobody
    /// removes; no sweep retries a terminal run's cleanup (milestone 6).
    fn cleanup<'a>(&'a self, run: RunId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            let mut failures: Vec<IsolateError> = Vec::new();
            let mut worktree_repos: Vec<RepoId> = Vec::new();

            for tree in trees {
                match tree.mode {
                    Isolation::Worktree => {
                        if !worktree_repos.contains(&tree.repo_id) {
                            worktree_repos.push(tree.repo_id);
                        }
                        if let Err(err) = self.remove_worktree_of(tree).await {
                            failures.push(err);
                        }
                    }
                    // The copy is a plain directory under the scratch root; `git` knows nothing
                    // about it, so there is nothing to tell it.
                    Isolation::Copy => {
                        if let Err(err) = remove_directory(Path::new(&tree.path)).await {
                            failures.push(err);
                        }
                    }
                    // D43's guards are released for the whole run below, rows or not.
                    // Nothing was created, so nothing is removed.
                    Isolation::SharedSerialized | Isolation::Local => {}
                }
            }

            // D43: whatever a step's own `capture` never released (blueprint H-15) — including
            // the guard of a step whose `run_step_tree` row was never written, which no loop over
            // the rows could reach.
            self.release_run(run);

            // F-Q: `prepare` made `<root>/<run>/<step>/` and no per-tree verb names it.
            let run_dir = self.config.scratch_root.join(run.to_string());

            // MOD-133 M3 D3: the run's landing trees, one per repo a step landed onto its run
            // branch, go through `git worktree remove` before their directory does; the run
            // branch itself stays. A tree whose directory is already gone still has its entry
            // removed (`worktree remove` tolerates the missing directory).
            let landing = run_dir.join("landing");
            for (repo, checkout) in &self.config.repos {
                // MOD-145 P14: a folder never has a landing tree, and `worktree_by_path` on a
                // plain folder would push a failure every run.
                if !checkout.vcs.is_git() {
                    continue;
                }
                let path = landing.join(&checkout.name);
                let present = if path.exists() {
                    Ok(true)
                } else {
                    let (main, tree) = (checkout.local_path.clone(), path.clone());
                    blocking(move || git::worktree_by_path(&main, &tree))
                        .await
                        .map(|entry| entry.is_some())
                };
                match present {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(err) => {
                        failures.push(err);
                        continue;
                    }
                }
                if !worktree_repos.contains(repo) {
                    worktree_repos.push(*repo);
                }
                let git = match self.cli() {
                    Ok(git) => git.clone(),
                    Err(err) => {
                        failures.push(err);
                        continue;
                    }
                };
                let local = checkout.local_path.clone();
                if let Err(err) = self
                    .under_admin(*repo, || {
                        git::with_retry("worktree remove", || git.remove_worktree(&local, &path))
                    })
                    .await
                {
                    failures.push(err);
                }
            }

            if let Err(err) = remove_directory(&run_dir).await {
                failures.push(err);
            }

            // D46, last: `git worktree prune` is never spawned, so an entry that survived its
            // `remove` is reported here and left exactly where it is.
            for repo in worktree_repos {
                failures.extend(self.stale_entries(repo, &run_dir).await);
            }

            let mut failures = failures.into_iter();
            let Some(first) = failures.next() else {
                return Ok(());
            };
            for rest in failures {
                tracing::warn!(%run, err = %rest, "a further cleanup failure of the same run");
            }
            Err(first)
        })
    }

    /// D92, D114, D121: every in-place row checked before any is written; `worktree`/`copy` rows
    /// are skipped without their path being read.
    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        Box::pin(async move {
            let label = format!("htui/{step}");
            let mut report = ResetReport::default();
            let mut planned = Vec::new();
            // Every read first (D114): a refusal found at the last row must leave the first one
            // exactly where it was.
            for tree in trees {
                if !matches!(tree.mode, Isolation::SharedSerialized | Isolation::Local) {
                    // OQ-8: the path is not even read, so a vanished tree is not an error.
                    continue;
                }
                // MOD-145 P14: a folder in place has no `HEAD` to put back; it is never read.
                if self.is_folder_row(tree) {
                    continue;
                }
                let path = PathBuf::from(&tree.path);
                let read = path.clone();
                if blocking(move || git::is_dirty(&read)).await? {
                    // OQ-7: dirty *now* may be the maintainer's own edit.
                    report
                        .refused
                        .push((tree.repo_id, dirty_tree_not_reset(&path)));
                    continue;
                }
                let read = path.clone();
                let head = blocking(move || git::head(&read)).await?;
                if head == tree.base_ref {
                    continue;
                }
                if tree.mode == Isolation::Local {
                    report
                        .refused
                        .push((tree.repo_id, local_moved(&path, &head, &tree.base_ref)));
                    continue;
                }
                // D121: `is_dirty` leaves untracked files out, and `reset --hard` writes the
                // base's blob over one whose path `base_ref` tracks.
                let (read, base) = (path.clone(), tree.base_ref.clone());
                if !blocking(move || git::untracked_paths_base_tracks(&read, &base))
                    .await?
                    .is_empty()
                {
                    report
                        .refused
                        .push((tree.repo_id, dirty_tree_not_reset(&path)));
                    continue;
                }
                let (read, name) = (path.clone(), label.clone());
                match blocking(move || git::branch_target(&read, &name)).await? {
                    Some(target) if target != head => report
                        .refused
                        .push((tree.repo_id, label_conflict(&label, &target, &head))),
                    found => planned.push((tree, path, head, found.is_none())),
                }
            }
            if !report.refused.is_empty() || planned.is_empty() {
                return Ok(report);
            }

            // D40: the probe's refusal answers before the first write, not between two.
            let git = self.cli()?.clone();
            // D138: what a later row's failure must still say was moved.
            let mut done = Vec::new();
            for (tree, path, head, create) in planned {
                if create {
                    let (at, name, target) = (path.clone(), label.clone(), head.clone());
                    git::with_retry("create branch", move || {
                        let (at, name, target) = (at.clone(), name.clone(), target.clone());
                        async move { blocking(move || git::create_branch(&at, &name, &target)).await }
                    })
                    .await
                    .map_err(|err| part_way(err, &done))?;
                }
                report.labelled.push((tree.repo_id, head.clone()));
                git::with_retry("reset --hard", || git.reset_hard(&path, &tree.base_ref))
                    .await
                    .map_err(|err| part_way(err, &done))?;
                done.push((tree.repo_id, path, head, tree.base_ref.clone()));
            }
            Ok(report)
        })
    }

    /// MOD-145 P8: every folder `copy` row planned first (manifest, copy now, source now); any
    /// conflict refuses with every conflicting folder named and nothing written; then each plan
    /// is applied. A row of another mode or kind is ignored; no `git` is involved. A row whose
    /// `files_changed` is set was copied back already (F2 O-L6: recovery re-runs reconcile) and is
    /// skipped. A filesystem failure names the folder (F2 O-L1).
    fn sync_folders<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<FolderSync>> {
        Box::pin(async move {
            let _ = step;
            let mut planned = Vec::new();
            let mut conflicts = Vec::new();
            for tree in trees.iter().filter(|tree| {
                tree.mode == Isolation::Copy
                    && tree.files_changed.is_none()
                    && self.is_folder_row(tree)
            }) {
                let checkout = self.checkout_of(tree)?.clone();
                let plan = self
                    .folder_plan(tree, &checkout)
                    .await
                    .map_err(|err| in_folder(&checkout.name, err))?;
                if !plan.conflicts.is_empty() {
                    conflicts.push(folder_conflict(
                        &checkout.name,
                        Path::new(&tree.path),
                        &plan.conflicts,
                    ));
                }
                planned.push((tree, checkout, plan));
            }
            if !conflicts.is_empty() {
                return Err(IsolateError::Refused(conflicts.join("; ")));
            }
            let mut synced = Vec::with_capacity(planned.len());
            for (tree, checkout, plan) in planned {
                let files_changed = u32::try_from(plan.changed.len()).unwrap_or(u32::MAX);
                let (copy_path, source) = (PathBuf::from(&tree.path), checkout.local_path);
                blocking(move || folder::apply_sync(&plan, &copy_path, &source))
                    .await
                    .map_err(|err| in_folder(&checkout.name, err))?;
                synced.push(FolderSync {
                    repo: tree.repo_id,
                    files_changed,
                });
            }
            Ok(synced)
        })
    }

    /// D99: `release_run` alone — no tree is touched.
    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            self.release_run(run);
            Ok(())
        })
    }

    /// MOD-125 M3 D5a: `prepare_in_place`'s guard for the `shared_serialized` rows, then
    /// `refuse_moved` under it. Nothing is reset, created or
    /// labelled; `local`, `worktree` and `copy` rows are not read. A refusal or a failed read
    /// releases what the call took, as a refused `prepare` does: the step fails, and its trees'
    /// rows reach no `capture`.
    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            let shared: Vec<&RunStepTree> = trees
                .iter()
                .filter(|tree| {
                    tree.mode == Isolation::SharedSerialized && !self.is_folder_row(tree)
                })
                .collect();
            if shared.is_empty() {
                return Ok(());
            }
            // A step reacquired while it still holds its guard must not wait on itself.
            self.release_step(step);
            self.acquire_repos(run, step, shared.iter().map(|tree| tree.repo_id).collect())
                .await;
            let checked = self.refuse_moved(step, &shared).await;
            if checked.is_err() {
                self.release_step(step);
            }
            checked
        })
    }

    /// MOD-133 D8: the trait's contract over this box's checkout (`GixIsolator::landing_tip`,
    /// then the two network verbs with no lock held). A remote that already holds the tip, at it
    /// or past it (F2 L3: a crash between the push and the settle, then someone else's push), has
    /// it landed with nothing pushed; a push that never reached the remote (F2 L1) is an `Err`,
    /// so the record stays `pending` and is retried.
    fn land<'a>(&'a self, request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome> {
        Box::pin(async move {
            let Some(checkout) = self.config.repos.get(&request.repo) else {
                return Ok(refused(land::repo_unavailable(&no_checkout_for_repo())));
            };
            let git = self.cli()?.clone();
            let tip = match self.landing_tip(request, checkout).await? {
                Ok(LandingTip::Push(tip)) => tip,
                Ok(LandingTip::Held(tip)) => return Ok(LandOutcome::Landed { hash: tip }),
                Err(reason) => return Ok(refused(reason)),
            };
            let cwd = &checkout.local_path;
            let remote = request.remote.as_str();
            // MOD-133 M3 D5: a `pull_request` record pushes its run branch, never the target.
            let target = request
                .run_branch
                .as_deref()
                .unwrap_or(&request.target_branch);
            let landed = |hash: String| {
                if request.run_branch.is_some() {
                    LandOutcome::Pushed { hash }
                } else {
                    LandOutcome::Landed { hash }
                }
            };
            if let Some(remote_tip) = git.ls_remote(cwd, remote, target).await?
                && (remote_tip == tip
                    || self
                        .holds_past(request.repo, checkout, &tip, remote_tip)
                        .await?)
            {
                return Ok(landed(tip));
            }
            match git.push(cwd, remote, &tip, target).await? {
                git::Pushed::Done => Ok(landed(tip)),
                git::Pushed::NonFastForward => Ok(refused(if request.run_branch.is_some() {
                    land::run_branch_non_fast_forward(target)
                } else {
                    land::non_fast_forward(target)
                })),
                git::Pushed::Failed(line) => {
                    Ok(refused(land::push_failed(&scrub_remote(&line, remote))))
                }
                git::Pushed::Unreachable(line) => Err(IsolateError::Git(unreachable_remote(
                    &scrub_remote(&line, remote),
                ))),
            }
        })
    }
}

/// What [`GixIsolator::landing_tip`] found to land.
enum LandingTip {
    /// The tip to push (or find on the remote).
    Push(String),
    /// MOD-133 M3 D5: a run branch the local target branch already holds (every committing step
    /// lost a fan-out): `Landed` at it, with nothing pushed.
    Held(String),
}

/// A [`LandOutcome::Refused`] with `reason`.
fn refused(reason: String) -> LandOutcome {
    LandOutcome::Refused { reason }
}

/// MOD-133 F2 L1: the `Err` of a push that never reached its remote, with git's scrubbed line.
fn unreachable_remote(line: &str) -> String {
    format!("git push could not reach the remote: {line}")
}

/// MOD-133 D8: a `git` line shown in a reason, with `remote` and every other URL in it carrying
/// no userinfo ([`infer::redact_remote`], [`infer::redact_urls`]).
fn scrub_remote(line: &str, remote: &str) -> String {
    let line = if remote.is_empty() {
        line.to_owned()
    } else {
        line.replace(remote, &infer::redact_remote(remote))
    };
    infer::redact_urls(&line)
}

impl GixIsolator {
    /// MOD-133 D8's local half: the target branch's tip, or the refusal, read under the repo's
    /// admin lock (D70's "one child and nothing else": the guard is dropped on return, before any
    /// network verb). The `gix` reads run through `blocking`, as [`GixIsolator::head_of`]'s.
    ///
    /// MOD-133 M3 D5: with a run branch, the tip is the run branch's (`no_run_branch` when it is
    /// missing), the commits must be its ancestors (`not_on_target` naming it), and a run branch
    /// the local target branch already holds is [`LandingTip::Held`].
    ///
    /// MOD-132 M2 P9: without a run branch, a `source_branch` stands in for the target branch as
    /// the branch the tip is read from and the commits must be on (`no_collected_branch` when it
    /// is missing, `not_on_target` naming it); the push still goes to the target branch.
    async fn landing_tip(
        &self,
        request: &LandRequest,
        checkout: &RepoCheckout,
    ) -> Result<Result<LandingTip, String>, IsolateError> {
        let _admin = self.admin_guard(request.repo).await;
        let path = checkout.local_path.clone();
        let target = request.target_branch.clone();
        let commits = request.commits.clone();
        let run_branch = request.run_branch.clone();
        let source_branch = request.source_branch.clone();
        blocking(move || {
            let Some(run_branch) = run_branch else {
                let (from, missing) = match &source_branch {
                    Some(source) => (source, no_collected_branch(source)),
                    None => (&target, land::no_target_branch(&target)),
                };
                let Some(tip) = git::branch_target(&path, from)? else {
                    return Ok(Err(missing));
                };
                for commit in &commits {
                    if !git::is_ancestor(&path, commit, &tip)? {
                        return Ok(Err(land::not_on_target(commit, from)));
                    }
                }
                return Ok(Ok(LandingTip::Push(tip)));
            };
            let Some(tip) = git::branch_target(&path, &run_branch)? else {
                return Ok(Err(no_run_branch(&run_branch)));
            };
            for commit in &commits {
                if !git::is_ancestor(&path, commit, &tip)? {
                    return Ok(Err(land::not_on_target(commit, &run_branch)));
                }
            }
            if let Some(held) = git::branch_target(&path, &target)?
                && git::is_ancestor(&path, &tip, &held)?
            {
                return Ok(Ok(LandingTip::Held(tip)));
            }
            Ok(Ok(LandingTip::Push(tip)))
        })
        .await
    }

    /// MOD-133 F2 L3: whether the remote's `remote_tip` is a commit this checkout holds and
    /// `tip` is its ancestor, so the remote already holds the run's work and moved past it. Read
    /// under the repo's admin lock, as [`GixIsolator::landing_tip`]; a commit this checkout lacks,
    /// or a read that fails, answers `false`, and the push then decides.
    async fn holds_past(
        &self,
        repo: RepoId,
        checkout: &RepoCheckout,
        tip: &str,
        remote_tip: String,
    ) -> Result<bool, IsolateError> {
        let _admin = self.admin_guard(repo).await;
        let path = checkout.local_path.clone();
        let tip = tip.to_owned();
        blocking(move || {
            Ok(git::has_commit(&path, &remote_tip).unwrap_or(false)
                && git::is_ancestor(&path, &tip, &remote_tip).unwrap_or(false))
        })
        .await
    }
}

mod premerge;
mod reconcile;

#[cfg(test)]
mod tests;
