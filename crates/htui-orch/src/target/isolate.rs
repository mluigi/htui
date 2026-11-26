//! MOD-44 M2 P26: a driven run's step trees in its clones on the target.
//!
//! [`ChannelIsolator`] is the [`Isolator`] of one run's place ([`RunPlace`](super::ops::RunPlace)):
//! every verb is argv-only `git` (and `find`, `test`, `mkdir`) through the run's
//! [`TargetChannel`], so it reads and writes the clones a driven run's prepare seeded
//! (`htui-runs/<run>/<repo>`, on `htui/run/<run>`) and nothing on this box.
//!
//! **Paths.** Every path in an argv is relative to the target's run root, which the channel runs
//! in (`-w /htui` for docker, the stand-in's home); a `git -C <clone>` verb names a tree relative
//! to the clone. `root` — [`TargetOps::clone_path`](super::ops::TargetOps::clone_path)'s root —
//! is joined only onto what is recorded and handed to a session: [`RunStepTree::path`] and
//! [`Prepared::cwd`]. A path handed back is mapped to its relative form by stripping `root`, and
//! one that is not under it is refused ([`not_under_root`]).
//!
//! **Layout.** A step's `worktree` tree of a repo is `htui-runs/<run>/steps/<step>/<repo name>`,
//! on `htui/<step>`, and its base is recorded in the clone as `refs/htui-base/<step>`; the
//! session's cwd is `htui-runs/<run>/steps/<step>`.
//!
//! **In place (P26b).** `local` and `shared_serialized` work in the run's clone itself: the row's
//! path is the clone and the steps commit on `htui/run/<run>`, which is the run's private primary
//! checkout. `shared_serialized` holds a per-repo guard from its `prepare` to its `capture`, which
//! covers the run's own concurrent steps (fan-out siblings, divided parts): nothing else shares
//! the clone. Integrate's `premerge`/`unmerged` are `real.rs`'s over the channel.
//!
//! `pin_view`, `run_branches` and `land` never reach a run's isolator (they stay on this box), so
//! they answer `None` or [`not_on_target`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use htui_agent::target_channel::{
    ExecOutput, ExecSpec, OUTPUT_TAIL, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::model::{
    Isolation, LandOutcome, PartMerge, PartPremerge, PremergeReport, RepoId, RepoPremerge, RunId,
    RunStepCommit, RunStepTree, StepId, Vcs,
};
use htui_core::prompt::DiffBlock;
use tokio::sync::OwnedMutexGuard;

use super::ops::PlaceRepo;
use super::seed::{RUNS_DIR, target_git_failed};
use super::util::{escape_controls, git_in, last_stderr_line};
use crate::isolate::copy::{DEFAULT_COPY_EXCLUDE, Exclude};
use crate::isolate::env_files::{self, EnvFiles, SCAN_CAP};
use crate::isolate::git::{
    DIFF_CAP, VERB_TIMEOUT, merge_conflict, premerge_message, reconcile_message,
};
use crate::isolate::real::{
    committed_tip, dirty_primary_tree, dirty_tree_not_reset, label_conflict, local_cannot_fan_out,
    local_moved, moved_while_stopped, no_slot_base, part_way, primary_moved, submodules_refused,
};
use crate::isolate::{
    ChangedPaths, FanoutSlot, IsolateError, Isolator, IsolatorFuture, LandRequest, PartTip,
    PinView, Prepared, PreparedTree, ResetReport, RunBranches,
};

// One named function per sentence (plan P36).

/// The run's place has no clone of `repo` on the target.
#[must_use]
pub fn clone_missing(repo: RepoId) -> String {
    format!("repo {repo} has no clone on this run's target")
}

/// `verb` is not done on a run's target (yet): it stays on this box.
#[must_use]
pub fn not_on_target(verb: &str) -> String {
    format!("{verb} is not done on a run's target")
}

/// `path` is not under the target's run root, so it names nothing on the target.
#[must_use]
pub fn not_under_root(path: &Path) -> String {
    format!("{} is not under the target's run root", path.display())
}

/// Q-3: a `copy` step on a target works in a `worktree` tree, and its row says so.
#[must_use]
pub fn copy_ran_as_worktree() -> String {
    "copy isolation runs as a worktree on a target: the clone is the run's own".to_owned()
}

/// `path` relative to `root`, `/`-separated, `.` for `root` itself; `None` when `path` is not
/// under `root`, climbs out of it, or is not UTF-8.
pub(crate) fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rest.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    })
}

/// `rel` (run-root-relative) as `git -C <clone>` reads it: climbed out of the clone first.
fn from_clone(clone: &str, rel: &str) -> String {
    let depth = clone
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .count();
    format!("{}{rel}", "../".repeat(depth))
}

/// The config every `git` verb runs under: no hook of the clone runs on this box's behalf.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

/// `git.rs`'s `IDENTITY_ENV` as an `env` prefix: no environment travels on a channel, and an
/// identity in the target's own environment would outrank [`COMMIT_CONFIG`]'s.
const IDENTITY_ARGV: [&str; 5] = [
    "env",
    "GIT_AUTHOR_NAME=htui",
    "GIT_AUTHOR_EMAIL=htui@localhost",
    "GIT_COMMITTER_NAME=htui",
    "GIT_COMMITTER_EMAIL=htui@localhost",
];

/// What a commit or merge adds (`git.rs`'s identity, as config: no environment travels on a
/// channel). `merge.log` is off so the message is D25's exactly (D148).
const COMMIT_CONFIG: [&str; 8] = [
    "-c",
    "commit.gpgsign=false",
    "-c",
    "user.name=htui",
    "-c",
    "user.email=htui@localhost",
    "-c",
    "merge.log=false",
];

/// A step's label branch: `htui/<step>`.
fn label(step: StepId) -> String {
    format!("htui/{step}")
}

/// Where a step's base is recorded in each clone: `refs/htui-base/<step>`.
fn base_ref(step: StepId) -> String {
    format!("refs/htui-base/{step}")
}

/// One `tokio` mutex per repo, minted on first use and never removed (`real.rs`'s `Guards` and
/// `AdminLocks`, keyed by the repo alone: the isolator is one run's).
type Locks = Mutex<BTreeMap<RepoId, Arc<tokio::sync::Mutex<()>>>>;

/// The guards a `shared_serialized` step holds from its `prepare` to its `capture` (A-1).
type Held = Mutex<BTreeMap<(RunId, StepId), Vec<OwnedMutexGuard<()>>>>;

/// What one `merge --no-ff` did: the merge commit, or the conflicted paths after `--abort`.
enum Merge {
    Merged(String),
    Conflicted(Vec<String>),
}

/// MOD-9 D119: one committed row's range, as `real.rs`'s `range_of` chooses it.
#[derive(Debug)]
struct Range {
    clone: String,
    name: String,
    before: String,
    after: String,
}

/// P26's isolator: one run's step trees in its clones on the target, through its channel.
pub struct ChannelIsolator {
    channel: Arc<dyn TargetChannel>,
    run: RunId,
    root: PathBuf,
    repos: BTreeMap<RepoId, PlaceRepo>,
    copy_exclude: Vec<String>,
    /// D70's admin lock per clone: worktree adds and removals and merges into the clone never
    /// interleave.
    admin: Locks,
    /// D43's guard per clone, which a `shared_serialized` step holds from `prepare` to `capture`.
    guards: Locks,
    /// The guards each step holds; [`release`](Isolator::release) drops the run's.
    held: Held,
}

impl fmt::Debug for ChannelIsolator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelIsolator")
            .field("channel", &self.channel.describe())
            .field("run", &self.run)
            .field("root", &self.root)
            .field("repos", &self.repos)
            .finish_non_exhaustive()
    }
}

impl ChannelIsolator {
    /// `run`'s trees through `channel`, whose run root is `root` on the target (absolute: what
    /// rows and sessions are given), over `repos`' clones. The env-file scan prunes
    /// [`DEFAULT_COPY_EXCLUDE`] until [`with_copy_exclude`](Self::with_copy_exclude) says
    /// otherwise.
    #[must_use]
    pub fn new(
        channel: Arc<dyn TargetChannel>,
        run: RunId,
        root: PathBuf,
        repos: Vec<PlaceRepo>,
    ) -> Self {
        Self {
            channel,
            run,
            root,
            repos: repos.into_iter().map(|repo| (repo.repo, repo)).collect(),
            copy_exclude: Vec::new(),
            admin: Mutex::default(),
            guards: Mutex::default(),
            held: Mutex::default(),
        }
    }

    /// `repo`'s lock in `locks`; the `std` lock is dropped before the caller awaits the `tokio`
    /// one.
    fn lock_of(locks: &Locks, repo: RepoId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(repo).or_default())
    }

    /// D70's admin lock for `repo`, awaited.
    async fn admin_guard(&self, repo: RepoId) -> OwnedMutexGuard<()> {
        Self::lock_of(&self.admin, repo).lock_owned().await
    }

    /// D43's guard for every repo of `repos`, in `RepoId` order (no two steps wait on each other),
    /// held for `(run, step)`.
    async fn acquire(&self, run: RunId, step: StepId, mut repos: Vec<RepoId>) {
        repos.sort_unstable();
        repos.dedup();
        for repo in repos {
            let guard = Self::lock_of(&self.guards, repo).lock_owned().await;
            self.held
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry((run, step))
                .or_default()
                .push(guard);
        }
    }

    /// Drops what `keep` rejects, outside the `std` lock.
    fn release_where(&self, keep: impl Fn(&(RunId, StepId)) -> bool) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let mut released = Vec::new();
        held.retain(|key, guards| {
            if keep(key) {
                true
            } else {
                released.append(guards);
                false
            }
        });
        drop(held);
        drop(released);
    }

    /// Drops every guard `step` holds; one that holds none is not an error.
    fn release_step(&self, step: StepId) {
        self.release_where(|(_, held)| *held != step);
    }

    /// Drops every guard any step of `run` holds.
    fn release_run(&self, run: RunId) {
        self.release_where(|(held, _)| *held != run);
    }

    /// The project's `copy_exclude`, which the env-file scan prunes as `GixIsolator`'s does.
    #[must_use]
    pub fn with_copy_exclude(mut self, copy_exclude: Vec<String>) -> Self {
        self.copy_exclude = copy_exclude;
        self
    }

    fn clone_of(&self, repo: RepoId) -> Result<&PlaceRepo, IsolateError> {
        self.repos
            .get(&repo)
            .ok_or_else(|| IsolateError::Refused(clone_missing(repo)))
    }

    /// `htui-runs/<run>/steps/<step>`.
    fn steps_dir(&self, step: StepId) -> String {
        format!("{RUNS_DIR}/{}/steps/{step}", self.run)
    }

    /// `path` relative to the root, or [`not_under_root`].
    fn rel(&self, path: &Path) -> Result<String, IsolateError> {
        relative_to(&self.root, path).ok_or_else(|| IsolateError::Refused(not_under_root(path)))
    }

    /// Runs `argv` with stdout as a tail; a channel failure is a `Git` error.
    async fn exec(
        &self,
        verb: &'static str,
        argv: Vec<String>,
    ) -> Result<ExecOutput, IsolateError> {
        let spec = ExecSpec {
            verb,
            argv,
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: VERB_TIMEOUT,
        };
        self.channel
            .exec(&spec)
            .await
            .map_err(|err| IsolateError::Git(escape_controls(&err.to_string())))
    }

    /// `git -C <dir> -c core.hooksPath=/dev/null <args>…`, whatever it exits with.
    async fn git(
        &self,
        verb: &'static str,
        dir: &str,
        args: &[&str],
    ) -> Result<ExecOutput, IsolateError> {
        let args: Vec<&str> = NO_HOOKS.iter().chain(args).copied().collect();
        self.exec(verb, git_in(dir, &args)).await
    }

    /// [`git`](Self::git), exit 0 required; its stdout, trimmed.
    async fn git_ok(
        &self,
        verb: &'static str,
        dir: &str,
        args: &[&str],
    ) -> Result<String, IsolateError> {
        let out = self.git(verb, dir, args).await?;
        if out.ok() {
            return Ok(out.stdout.trim().to_owned());
        }
        Err(IsolateError::Git(target_git_failed(
            verb,
            dir,
            &last_stderr_line(&out),
        )))
    }

    /// The commit `rev` names in `dir`, or `None` when it names none.
    async fn rev(&self, dir: &str, rev: &str) -> Result<Option<String>, IsolateError> {
        let spec = format!("{rev}^{{commit}}");
        let out = self
            .git(
                "rev-parse",
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &spec,
                ],
            )
            .await?;
        match out.code {
            Some(0) => Ok(Some(out.stdout.trim().to_owned())),
            Some(1) => Ok(None),
            _ => Err(IsolateError::Git(target_git_failed(
                "rev-parse",
                dir,
                &last_stderr_line(&out),
            ))),
        }
    }

    /// `HEAD` of `dir`.
    async fn head(&self, dir: &str) -> Result<String, IsolateError> {
        self.rev(dir, "HEAD")
            .await?
            .ok_or_else(|| IsolateError::Git(target_git_failed("rev-parse", dir, "HEAD is unborn")))
    }

    /// Whether `ancestor` is an ancestor of (or is) `of` in `dir`.
    async fn is_ancestor(&self, dir: &str, ancestor: &str, of: &str) -> Result<bool, IsolateError> {
        let out = self
            .git(
                "merge-base",
                dir,
                &["merge-base", "--is-ancestor", ancestor, of],
            )
            .await?;
        match out.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(IsolateError::Git(target_git_failed(
                "merge-base",
                dir,
                &last_stderr_line(&out),
            ))),
        }
    }

    /// Whether `rel` exists on the target.
    async fn exists(&self, rel: &str) -> Result<bool, IsolateError> {
        let out = self
            .exec(
                "test",
                vec!["test".to_owned(), "-e".to_owned(), rel.to_owned()],
            )
            .await?;
        match out.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(IsolateError::Git(format!(
                "test -e {rel} on the target failed: {}",
                escape_controls(&last_stderr_line(&out))
            ))),
        }
    }

    /// `rm -rf -- <rel>`: a half-made tree, nothing to keep.
    async fn remove_dir(&self, rel: &str) -> Result<(), IsolateError> {
        let out = self
            .exec(
                "rm",
                vec![
                    "rm".to_owned(),
                    "-rf".to_owned(),
                    "--".to_owned(),
                    rel.to_owned(),
                ],
            )
            .await?;
        if out.ok() {
            return Ok(());
        }
        Err(IsolateError::Git(format!(
            "rm -rf {rel} on the target failed: {}",
            escape_controls(&last_stderr_line(&out))
        )))
    }

    /// `real.rs`'s submodule refusal, asked of `base`'s `.gitmodules`.
    async fn refuse_submodules(&self, clone: &str, base: &str) -> Result<(), IsolateError> {
        let listed = self
            .git_ok(
                "ls-tree",
                clone,
                &["ls-tree", "-z", base, "--", ".gitmodules"],
            )
            .await?;
        if listed.is_empty() {
            return Ok(());
        }
        let blob = format!("{base}:.gitmodules");
        let out = self
            .git(
                "config",
                clone,
                &[
                    "config",
                    "--blob",
                    &blob,
                    "--name-only",
                    "--get-regexp",
                    r"^submodule\.",
                ],
            )
            .await?;
        if out.ok() && !out.stdout.trim().is_empty() {
            return Err(IsolateError::Refused(submodules_refused()));
        }
        Ok(())
    }

    /// P26's worktree prepare of one repo: the tree made or found, and its base.
    async fn worktree_at(
        &self,
        run: RunId,
        step: StepId,
        place: &PlaceRepo,
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<(String, String), IsolateError> {
        let clone = place.clone.as_str();
        let tree = format!("{}/{}", self.steps_dir(step), place.name);
        let seen = from_clone(clone, &tree);
        let recorded = base_ref(step);
        let mut checked = false;
        let base = match self.rev(clone, &recorded).await? {
            Some(base) => base,
            None => {
                let base = match slot {
                    Some(slot) => slot
                        .base
                        .get(&place.repo)
                        .cloned()
                        .ok_or_else(|| IsolateError::Refused(no_slot_base(&place.name)))?,
                    None => self.head(clone).await?,
                };
                self.refuse_submodules(clone, &base).await?;
                checked = true;
                self.git_ok("update-ref", clone, &["update-ref", &recorded, &base, ""])
                    .await?;
                base
            }
        };
        if self.exists(&format!("{tree}/.git")).await? {
            return Ok((tree, base));
        }
        if !checked {
            self.refuse_submodules(clone, &base).await?;
        }
        self.remove_dir(&tree).await?;
        let reason = format!("htui run {run}");
        let branch = label(step);
        if self
            .rev(clone, &format!("refs/heads/{branch}"))
            .await?
            .is_some()
        {
            // A gone tree: its locked administrative entry is cleared, then the tree is re-added
            // onto the branch that survived it, without `-b`. A path git never registered
            // answers "is not a working tree", which is the state asked for.
            let _ = self
                .git(
                    "worktree remove",
                    clone,
                    &["worktree", "remove", "--force", "--force", &seen],
                )
                .await?;
            self.git_ok(
                "worktree add",
                clone,
                &[
                    "worktree", "add", "--lock", "--reason", &reason, &seen, &branch,
                ],
            )
            .await?;
        } else {
            self.git_ok(
                "worktree add",
                clone,
                &[
                    "worktree", "add", "--lock", "--reason", &reason, "-b", &branch, &seen, &base,
                ],
            )
            .await?;
        }
        Ok((tree, base))
    }

    async fn prepare_trees(
        &self,
        run: RunId,
        step: StepId,
        scope: &[RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        if isolation == Isolation::Copy {
            tracing::info!(%step, "{}", copy_ran_as_worktree());
        }
        let places = scope
            .iter()
            .map(|repo| self.clone_of(*repo))
            .collect::<Result<Vec<_>, _>>()?;
        let steps = self.make_steps_dir(step).await?;

        let mut trees = Vec::with_capacity(places.len());
        for place in places {
            let admin = self.admin_guard(place.repo).await;
            let (tree, base) = self.worktree_at(run, step, place, slot).await?;
            drop(admin);
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: place.repo,
                    mode: Isolation::Worktree,
                    path: self.root.join(&tree).to_string_lossy().into_owned(),
                    base_ref: base.clone(),
                    dirty: false,
                    files_changed: None,
                },
                before_hash: base,
                // MOD-145 P19: a driven run never holds a folder.
                vcs: Vcs::Git,
            });
        }
        Ok(Prepared {
            trees,
            cwd: self.root.join(steps),
            extra_dirs: Vec::new(),
        })
    }

    /// `mkdir -p` of the step's session directory; its run-root-relative path.
    async fn make_steps_dir(&self, step: StepId) -> Result<String, IsolateError> {
        let steps = self.steps_dir(step);
        let made = self
            .exec(
                "mkdir",
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "--".to_owned(),
                    steps.clone(),
                ],
            )
            .await?;
        if !made.ok() {
            return Err(IsolateError::Git(format!(
                "mkdir {steps} on the target failed: {}",
                escape_controls(&last_stderr_line(&made))
            )));
        }
        Ok(steps)
    }

    /// `capture` of one worktree row: its tip, the label of a gone tree, D27's litter removal.
    async fn capture_worktree(
        &self,
        step: StepId,
        tree: &RunStepTree,
    ) -> Result<Option<String>, IsolateError> {
        let rel = self.rel(Path::new(&tree.path))?;
        let clone = self.clone_of(tree.repo_id)?.clone.clone();
        if !self.exists(&format!("{rel}/.git")).await? {
            let label = self
                .rev(&clone, &format!("refs/heads/{}", label(step)))
                .await?;
            return Ok(label.filter(|label| *label != tree.base_ref));
        }
        let after = self.head(&rel).await?;
        if after != tree.base_ref {
            return Ok(Some(after));
        }
        // D27: a clean tree that earned nothing is litter; an untracked file is work.
        let status = self
            .git_ok("status", &rel, &["status", "--porcelain"])
            .await?;
        if status.is_empty() {
            let _admin = self.admin_guard(tree.repo_id).await;
            self.git_ok(
                "worktree remove",
                &clone,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    "--force",
                    &from_clone(&clone, &rel),
                ],
            )
            .await?;
        }
        Ok(None)
    }

    /// The merge on `clone`'s first-parent line from `head` down to `base` whose second parent
    /// is `second`, newest first (`git.rs`'s `merge_walk`).
    async fn merge_on_line(
        &self,
        clone: &str,
        head: &str,
        base: &str,
        second: &str,
    ) -> Result<Option<String>, IsolateError> {
        let below = format!("^{base}");
        let lines = self
            .git_ok(
                "rev-list",
                clone,
                &[
                    "rev-list",
                    "--first-parent",
                    "--parents",
                    head,
                    &below,
                    "--",
                ],
            )
            .await?;
        Ok(lines.lines().find_map(|line| {
            let mut ids = line.split_whitespace();
            let commit = ids.next()?;
            let _first = ids.next()?;
            (ids.next()? == second).then(|| commit.to_owned())
        }))
    }

    /// `git.rs`'s `reconcile_parent` over the channel: `after`'s first parent when it is
    /// `step`'s own reconcile merge on the clone's first-parent line (D141, D146), else `None`.
    async fn reconcile_parent(
        &self,
        clone: &str,
        before: &str,
        after: &str,
        step: StepId,
    ) -> Result<Option<String>, IsolateError> {
        let out = self
            .git("cat-file", clone, &["cat-file", "commit", after])
            .await?;
        if !out.ok() {
            return Ok(None);
        }
        let (headers, message) = out.stdout.split_once("\n\n").unwrap_or((&out.stdout, ""));
        let parents: Vec<&str> = headers
            .lines()
            .filter_map(|line| line.strip_prefix("parent "))
            .collect();
        let [first, second] = parents.as_slice() else {
            return Ok(None);
        };
        let subject = message.lines().next().unwrap_or("").trim_ascii();
        if subject != reconcile_message(step) {
            return Ok(None);
        }
        if !self.is_ancestor(clone, before, first).await? {
            return Ok(None);
        }
        let head = self.head(clone).await?;
        let merge = self.merge_on_line(clone, &head, before, second).await?;
        Ok((merge.as_deref() == Some(after)).then(|| (*first).to_owned()))
    }

    /// `real.rs`'s `range_of` over the clone: `before..after`, or a reconcile merge from its
    /// first parent; `None` when the row committed nothing.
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
        let place = self.clone_of(commit.repo_id)?;
        let merges = trees.iter().any(|tree| {
            tree.repo_id == commit.repo_id
                && matches!(tree.mode, Isolation::Worktree | Isolation::Copy)
        });
        let mut merged_onto = None;
        if merges {
            merged_onto = self
                .reconcile_parent(&place.clone, before, after, commit.run_step_id)
                .await?;
        }
        Ok(Some(Range {
            clone: place.clone.clone(),
            name: place.name.clone(),
            before: merged_onto.unwrap_or_else(|| before.to_owned()),
            after: after.to_owned(),
        }))
    }

    /// `Cli::diff`'s flags over the channel; the tail kept, its cut marked.
    async fn diff_text(&self, range: &Range, stat: bool) -> Result<String, IsolateError> {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        if stat {
            // `COLUMNS=80` as a flag: no environment travels on a channel.
            args.push("--stat=80");
        }
        args.extend([range.before.as_str(), range.after.as_str(), "--"]);
        let out = self.git("diff", &range.clone, &args).await?;
        if !out.ok() {
            return Err(IsolateError::Git(target_git_failed(
                "diff",
                &range.clone,
                &last_stderr_line(&out),
            )));
        }
        if out.stdout_bytes > DIFF_CAP as u64 {
            return Ok(format!(
                "[diff truncated: its head was cut]\n{}",
                out.stdout
            ));
        }
        Ok(out.stdout)
    }

    async fn diff_block(
        &self,
        trees: &[RunStepTree],
        commits: &[RunStepCommit],
    ) -> Result<Option<DiffBlock>, IsolateError> {
        let mut parts = Vec::new();
        for commit in commits {
            let Some(range) = self.range_of(trees, commit).await? else {
                continue;
            };
            let stat = self.diff_text(&range, true).await?;
            let patch = self.diff_text(&range, false).await?;
            let span = format!("{}..{}", range.before, range.after);
            parts.push((range.name, span, stat, patch));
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
    }

    async fn changed(
        &self,
        trees: &[RunStepTree],
        commits: &[RunStepCommit],
    ) -> Result<ChangedPaths, IsolateError> {
        let mut changed = ChangedPaths::default();
        for commit in commits {
            let Some(range) = self.range_of(trees, commit).await? else {
                continue;
            };
            let out = self
                .git(
                    "diff",
                    &range.clone,
                    &[
                        "diff",
                        "--no-color",
                        "--name-only",
                        "-z",
                        "--no-renames",
                        "--no-ext-diff",
                        "--no-textconv",
                        &range.before,
                        &range.after,
                        "--",
                    ],
                )
                .await?;
            if !out.ok() {
                return Err(IsolateError::Git(target_git_failed(
                    "diff",
                    &range.clone,
                    &last_stderr_line(&out),
                )));
            }
            let cut = out.stdout_bytes > OUTPUT_TAIL as u64;
            changed.truncated |= cut;
            changed.paths.extend(
                nul_names(&out.stdout, cut)
                    .into_iter()
                    .map(|path| (commit.repo_id, path)),
            );
        }
        changed.paths.sort();
        changed.paths.dedup();
        Ok(changed)
    }

    /// D25 over the channel: the winner's label merged `--no-ff` into the clone's checkout, under
    /// the run's admin lock. A merge the clone already holds is answered (D136).
    async fn reconcile_worktree(
        &self,
        winner: StepId,
        tree: &RunStepTree,
    ) -> Result<Option<String>, IsolateError> {
        let clone = self.clone_of(tree.repo_id)?.clone.clone();
        let Some(tip) = self
            .rev(&clone, &format!("refs/heads/{}", label(winner)))
            .await?
            .filter(|tip| *tip != tree.base_ref)
        else {
            return Ok(None);
        };
        let _admin = self.admin_guard(tree.repo_id).await;
        let head = self.head(&clone).await?;
        if head != tree.base_ref
            && let Some(merge) = self
                .merge_on_line(&clone, &head, &tree.base_ref, &tip)
                .await?
        {
            return Ok(Some(merge));
        }
        let dirty = self
            .git_ok(
                "status",
                &clone,
                &["status", "--porcelain", "--untracked-files=no"],
            )
            .await?;
        if !dirty.is_empty() {
            return Err(IsolateError::Refused(dirty_primary_tree()));
        }
        if head != tree.base_ref
            && (!self.is_ancestor(&clone, &tree.base_ref, &head).await?
                || self.is_ancestor(&clone, &tip, &head).await?)
        {
            return Err(IsolateError::Refused(primary_moved(&head)));
        }

        match self
            .merge_no_ff(&clone, &reconcile_message(winner), &head, &tip)
            .await?
        {
            Merge::Merged(merge) => Ok(Some(merge)),
            Merge::Conflicted(paths) => Err(IsolateError::Refused(merge_conflict(&paths))),
        }
    }

    /// D25's merge over the channel: `merge --no-ff --no-edit -m <message> <tip>` in `dir`, onto
    /// `head`, as htui and with no hook, its post-condition the parents `[head, tip]`. A conflict
    /// is aborted and answers its paths; any other failure is a `Git` error, the half-merge
    /// aborted first.
    async fn merge_no_ff(
        &self,
        dir: &str,
        message: &str,
        head: &str,
        tip: &str,
    ) -> Result<Merge, IsolateError> {
        let mut args: Vec<&str> = NO_HOOKS.iter().chain(&COMMIT_CONFIG).copied().collect();
        args.extend(["merge", "--no-ff", "--no-edit", "-m", message, tip]);
        let argv = IDENTITY_ARGV
            .iter()
            .map(|arg| (*arg).to_owned())
            .chain(git_in(dir, &args))
            .collect();
        // R1 O-M3: a channel error may come after the merge ran on the target, so a half-merge
        // is aborted, best-effort, before the error is answered: no `MERGE_HEAD` is left behind.
        let merged = match self.exec("merge", argv).await {
            Ok(merged) => merged,
            Err(err) => {
                self.abort_merge_quietly(dir).await;
                return Err(err);
            }
        };
        if merged.ok() {
            let read = self
                .git_ok("rev-parse", dir, &["rev-parse", "HEAD", "HEAD^1", "HEAD^2"])
                .await?;
            let ids: Vec<&str> = read.lines().map(str::trim).collect();
            return match ids.as_slice() {
                [merge, first, second] if *first == head && *second == tip => {
                    Ok(Merge::Merged((*merge).to_owned()))
                }
                _ => Err(IsolateError::Git(format!(
                    "merge in {dir} on the target broke its post-condition: the merge \
                     commit's parents are not [HEAD, after_hash]"
                ))),
            };
        }

        // Read the conflicted paths before `--abort` throws the stage entries away.
        let conflicted = if merged.code == Some(1) {
            let out = match self
                .git(
                    "diff",
                    dir,
                    &["diff", "--name-only", "-z", "--diff-filter=U"],
                )
                .await
            {
                Ok(out) => out,
                Err(err) => {
                    self.abort_merge_quietly(dir).await;
                    return Err(err);
                }
            };
            if out.ok() {
                nul_names(&out.stdout, false)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let aborted = self
            .git("merge --abort", dir, &["merge", "--abort"])
            .await?;
        if !aborted.ok() && !aborted.stderr.contains("There is no merge to abort") {
            return Err(IsolateError::Git(target_git_failed(
                "merge --abort",
                dir,
                &last_stderr_line(&aborted),
            )));
        }
        if conflicted.is_empty() {
            return Err(IsolateError::Git(target_git_failed(
                "merge",
                dir,
                &last_stderr_line(&merged),
            )));
        }
        Ok(Merge::Conflicted(conflicted))
    }

    /// R1 O-M3: `merge --abort` in `dir` after a channel error, whatever it answers: there may be
    /// no merge to abort, and the error being answered says what went wrong.
    async fn abort_merge_quietly(&self, dir: &str) {
        match self.git("merge --abort", dir, &["merge", "--abort"]).await {
            Ok(out) if out.ok() || out.stderr.contains("There is no merge to abort") => {}
            Ok(out) => {
                tracing::warn!(dir, stderr = %last_stderr_line(&out), "a merge the channel interrupted could not be aborted");
            }
            Err(err) => {
                tracing::warn!(dir, %err, "a merge the channel interrupted could not be aborted");
            }
        }
    }

    /// The pruned names: the project's `copy_exclude`, or [`DEFAULT_COPY_EXCLUDE`].
    fn excludes(&self) -> Vec<String> {
        if self.copy_exclude.is_empty() {
            DEFAULT_COPY_EXCLUDE
                .iter()
                .map(|entry| (*entry).to_owned())
                .collect()
        } else {
            self.copy_exclude.clone()
        }
    }

    /// P26's `env_files`: one `find` over the roots, its names filtered here.
    async fn scan_env_files(
        &self,
        cwd: &Path,
        extra_dirs: &[PathBuf],
    ) -> Result<EnvFiles, IsolateError> {
        let mut roots = vec![(self.rel(cwd)?, None)];
        for dir in extra_dirs {
            let prefix = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            roots.push((self.rel(dir)?, prefix));
        }
        let excludes: Vec<Exclude> = self
            .excludes()
            .iter()
            .filter_map(|entry| Exclude::parse(entry))
            .collect();
        let patterns: Vec<String> = self
            .excludes()
            .iter()
            .filter(|entry| Exclude::parse(entry).is_some())
            .map(|entry| find_pattern(entry))
            .collect();

        let mut argv: Vec<String> = vec!["find".to_owned()];
        argv.extend(roots.iter().map(|(rel, _)| rel.clone()));
        argv.extend(["(", "-name", ".git"].map(str::to_owned));
        for pattern in &patterns {
            argv.extend(["-o", "-type", "d", "-name", pattern.as_str()].map(str::to_owned));
        }
        argv.extend(
            [
                ")", "-prune", "-o", "-type", "f", "(", "-iname", ".env*", "-o", "-iname",
                ".envrc", ")", "-print0",
            ]
            .map(str::to_owned),
        );
        let out = self.exec("find", argv).await?;
        let cut = out.stdout_bytes > OUTPUT_TAIL as u64;
        let mut found: Vec<String> = nul_names(&out.stdout, cut)
            .iter()
            .filter_map(|path| env_name(path, &roots, &excludes))
            .collect();
        if cut {
            tracing::warn!("the env-file scan on the target was cut at its output cap");
        }
        found.sort();
        found.dedup();
        Ok(EnvFiles {
            paths: found,
            truncated: cut.then_some(SCAN_CAP),
        })
    }

    async fn held_paths(
        &self,
        repo: RepoId,
        commit: &str,
        paths: &[String],
    ) -> Result<Vec<String>, IsolateError> {
        let Some(place) = self.repos.get(&repo) else {
            return Ok(Vec::new());
        };
        if commit.starts_with('-') {
            return Ok(Vec::new());
        }
        let asked: Vec<&String> = paths
            .iter()
            .filter(|path| path.split('/').all(|part| !part.is_empty()))
            .collect();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let probe = format!("{commit}^{{commit}}");
        let held = self
            .git("cat-file", &place.clone, &["cat-file", "-e", &probe])
            .await?;
        if !held.ok() {
            return Ok(Vec::new());
        }
        // `-t`: a directory asked beside a path below it is listed too.
        let mut args = vec!["--literal-pathspecs", "ls-tree", "-t", "-z", commit, "--"];
        args.extend(asked.iter().map(|path| path.as_str()));
        let out = self.git("ls-tree", &place.clone, &args).await?;
        if !out.ok() {
            return Err(IsolateError::Git(target_git_failed(
                "ls-tree",
                &place.clone,
                &last_stderr_line(&out),
            )));
        }
        let listed: BTreeSet<&str> = out
            .stdout
            .split('\0')
            .filter_map(|entry| entry.split_once('\t').map(|(_, name)| name))
            .collect();
        Ok(asked
            .into_iter()
            .filter(|path| listed.contains(path.as_str()))
            .cloned()
            .collect())
    }

    /// Whether `dir`'s index or tracked files differ from its `HEAD`: `git::is_dirty`'s predicate,
    /// untracked files excluded.
    async fn is_dirty(&self, dir: &str) -> Result<bool, IsolateError> {
        let status = self
            .git_ok(
                "status",
                dir,
                &["status", "--porcelain", "--untracked-files=no"],
            )
            .await?;
        Ok(!status.is_empty())
    }

    /// Plan D121 over the channel (`git::untracked_paths_base_tracks`): whether `dir` holds an
    /// untracked, not-ignored file at a path `base` tracks, or below a path it tracks as a file,
    /// which `reset --hard <base>` would write over. A list cut at the output cap answers `true`.
    async fn untracked_base_tracks(&self, dir: &str, base: &str) -> Result<bool, IsolateError> {
        let out = self
            .git(
                "ls-files",
                dir,
                &["ls-files", "-z", "--others", "--exclude-standard"],
            )
            .await?;
        if !out.ok() {
            return Err(IsolateError::Git(target_git_failed(
                "ls-files",
                dir,
                &last_stderr_line(&out),
            )));
        }
        if out.stdout_bytes > OUTPUT_TAIL as u64 {
            return Ok(true);
        }
        let untracked = nul_names(&out.stdout, false);
        if untracked.is_empty() {
            return Ok(false);
        }
        let mut prefixes = BTreeSet::new();
        for path in &untracked {
            let parts: Vec<&str> = path.split('/').collect();
            for depth in 1..=parts.len() {
                prefixes.insert(parts[..depth].join("/"));
            }
        }
        let mut args = vec!["--literal-pathspecs", "ls-tree", "-t", "-z", base, "--"];
        args.extend(prefixes.iter().map(String::as_str));
        let out = self.git("ls-tree", dir, &args).await?;
        if !out.ok() {
            return Err(IsolateError::Git(target_git_failed(
                "ls-tree",
                dir,
                &last_stderr_line(&out),
            )));
        }
        // `<mode> <type> <object>\t<name>`: whether each listed name is a tree.
        let listed: BTreeMap<&str, bool> = out
            .stdout
            .split('\0')
            .filter_map(|entry| {
                let (meta, name) = entry.split_once('\t')?;
                Some((name, meta.split(' ').nth(1) == Some("tree")))
            })
            .collect();
        for path in &untracked {
            let parts: Vec<&str> = path.split('/').collect();
            for depth in 1..=parts.len() {
                let Some(is_tree) = listed.get(parts[..depth].join("/").as_str()) else {
                    break;
                };
                if depth == parts.len() || !is_tree {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// D137: `dirty_tree_not_reset` when `dir` holds an untracked file `target` would overwrite.
    async fn refuse_untracked_under(
        &self,
        dir: &str,
        path: &Path,
        target: &str,
    ) -> Result<(), IsolateError> {
        if self.untracked_base_tracks(dir, target).await? {
            return Err(IsolateError::Refused(dirty_tree_not_reset(path)));
        }
        Ok(())
    }

    /// `git <args>…` in `dir` as htui (identity, no hook, no signing): a verb that writes a ref
    /// log or a commit. Exit 0 required.
    async fn git_as_htui(
        &self,
        verb: &'static str,
        dir: &str,
        args: &[&str],
    ) -> Result<(), IsolateError> {
        let mut all: Vec<&str> = NO_HOOKS.iter().chain(&COMMIT_CONFIG).copied().collect();
        all.extend(args);
        let argv = IDENTITY_ARGV
            .iter()
            .map(|arg| (*arg).to_owned())
            .chain(git_in(dir, &all))
            .collect();
        let out = self.exec(verb, argv).await?;
        if out.ok() {
            return Ok(());
        }
        Err(IsolateError::Git(target_git_failed(
            verb,
            dir,
            &last_stderr_line(&out),
        )))
    }

    /// `reset --hard <target>` in `dir`, with `Cli::reset_hard`'s post-condition: `HEAD` at the
    /// target and the tree clean.
    async fn reset_hard(&self, dir: &str, target: &str) -> Result<(), IsolateError> {
        self.git_as_htui("reset --hard", dir, &["reset", "--hard", "--quiet", target])
            .await?;
        if self.head(dir).await? != target || self.is_dirty(dir).await? {
            return Err(IsolateError::Git(format!(
                "reset --hard in {dir} on the target broke its post-condition: it left a tree \
                 that is not at the target or not clean"
            )));
        }
        Ok(())
    }

    /// Where `htui/<step>` points in `dir`, or `None` when the step never labelled it.
    async fn label_of(&self, dir: &str, step: StepId) -> Result<Option<String>, IsolateError> {
        self.rev(dir, &format!("refs/heads/{}", label(step))).await
    }

    /// D26's label, `git::create_branch` over the channel: `htui/<step>` made at `target`; one
    /// already there is tolerated (a `capture` that runs twice) and one elsewhere is a `Git`
    /// error.
    async fn create_label(
        &self,
        dir: &str,
        step: StepId,
        target: &str,
    ) -> Result<(), IsolateError> {
        let name = format!("refs/heads/{}", label(step));
        match self.label_of(dir, step).await? {
            Some(at) if at == target => return Ok(()),
            Some(at) => {
                return Err(IsolateError::Git(format!(
                    "cannot create {name} in {dir} on the target: it names {at}"
                )));
            }
            None => {}
        }
        self.git_as_htui(
            "update-ref",
            dir,
            &["update-ref", "-m", "htui: label", &name, target, ""],
        )
        .await
    }

    /// `git::labels_between` over the channel: the steps whose `htui/<s>` label lies on the
    /// first-parent line of `base..head` in `dir`, a `worktree` step's unmoved branch point
    /// excepted (MOD-125 M3 F1), and the run branch never counted.
    async fn labels_between(
        &self,
        dir: &str,
        base: &str,
        head: &str,
    ) -> Result<Vec<String>, IsolateError> {
        if base == head {
            return Ok(Vec::new());
        }
        let hidden = format!("^{base}");
        let line = self
            .git_ok(
                "rev-list",
                dir,
                &["rev-list", "--first-parent", head, &hidden, "--"],
            )
            .await?;
        let range: BTreeSet<&str> = line.lines().map(str::trim).collect();
        let refs = self
            .git_ok(
                "for-each-ref",
                dir,
                &[
                    "for-each-ref",
                    "--format=%(objectname) %(refname)",
                    "refs/heads/htui/",
                ],
            )
            .await?;
        let mut labels = Vec::new();
        for entry in refs.lines() {
            let Some((target, name)) = entry.trim().split_once(' ') else {
                continue;
            };
            // A step's label is `htui/<step>`; the clone's own checkout, `htui/run/<run>`, is
            // on every line and is no step's.
            let Some(step) = name
                .strip_prefix("refs/heads/htui/")
                .filter(|step| !step.contains('/'))
            else {
                continue;
            };
            if range.contains(target) && !self.unmoved_branch_point(dir, name, target).await? {
                labels.push(step.to_owned());
            }
        }
        labels.sort();
        Ok(labels)
    }

    /// `git.rs`'s `unmoved_branch_point`: the branch's newest reflog line is the `branch: Created
    /// from` one `worktree add -b` wrote, and it still points there. No reflog is not one.
    async fn unmoved_branch_point(
        &self,
        dir: &str,
        name: &str,
        target: &str,
    ) -> Result<bool, IsolateError> {
        let out = self
            .git(
                "log",
                dir,
                &[
                    "log",
                    "--walk-reflogs",
                    "-n1",
                    "--format=%H %gs",
                    name,
                    "--",
                ],
            )
            .await?;
        if !out.ok() {
            return Ok(false);
        }
        Ok(out
            .stdout
            .trim()
            .split_once(' ')
            .is_some_and(|(at, subject)| {
                at == target && subject.starts_with("branch: Created from")
            }))
    }

    /// `real.rs`'s `prepare_in_place` over the channel (plan D24, D29): the clone is the tree.
    /// `shared_serialized` takes D43's guard first, and a slot resets each clone to the group
    /// base (D56, D72); `local` refuses a slot and, on a target, a dirty clone (P26b).
    async fn prepare_in_place(
        &self,
        run: RunId,
        step: StepId,
        scope: &[RepoId],
        mode: Isolation,
        slot: Option<FanoutSlot<'_>>,
    ) -> Result<Prepared, IsolateError> {
        let places = scope
            .iter()
            .map(|repo| self.clone_of(*repo))
            .collect::<Result<Vec<_>, _>>()?;
        if mode == Isolation::SharedSerialized {
            self.acquire(run, step, scope.to_vec()).await;
        }
        if let Some(slot) = slot {
            if mode == Isolation::Local {
                return Err(IsolateError::Refused(local_cannot_fan_out()));
            }
            self.reset_to_slot_base(&places, slot).await?;
        }

        let mut trees = Vec::with_capacity(places.len());
        for place in &places {
            let before = match slot {
                Some(slot) => slot_base(slot, place)?,
                None => self.head(&place.clone).await?,
            };
            let dirty = self.is_dirty(&place.clone).await?;
            if dirty && mode == Isolation::Local {
                return Err(IsolateError::Refused(dirty_primary_tree()));
            }
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: place.repo,
                    mode,
                    path: self.root.join(&place.clone).to_string_lossy().into_owned(),
                    base_ref: before.clone(),
                    dirty,
                    files_changed: None,
                },
                before_hash: before,
                // MOD-145 P19: a driven run never holds a folder.
                vcs: Vcs::Git,
            });
        }

        // D28: the session runs in the first clone of the scope; every other one is an extra
        // directory beside it.
        let cwd = match places.first() {
            Some(place) => self.root.join(&place.clone),
            None => self.root.join(self.make_steps_dir(step).await?),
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

    /// `real.rs`'s `reset_to_slot_base`: every clone's dirtiness read before any is reset, then
    /// each clean clone off the base `reset --hard` to it.
    async fn reset_to_slot_base(
        &self,
        places: &[&PlaceRepo],
        slot: FanoutSlot<'_>,
    ) -> Result<(), IsolateError> {
        let mut targets = Vec::with_capacity(places.len());
        for place in places {
            let base = slot_base(slot, place)?;
            let path = self.root.join(&place.clone);
            if self.is_dirty(&place.clone).await? {
                return Err(IsolateError::Refused(dirty_tree_not_reset(&path)));
            }
            if self.head(&place.clone).await? == base {
                continue;
            }
            self.refuse_untracked_under(&place.clone, &path, &base)
                .await?;
            targets.push((place, base));
        }
        for (place, base) in targets {
            self.reset_hard(&place.clone, &base).await?;
        }
        Ok(())
    }

    /// `real.rs`'s `capture_in_place`: the clone's `HEAD`, and D26's label for the serialised
    /// mode.
    async fn capture_in_place(
        &self,
        step: StepId,
        tree: &RunStepTree,
    ) -> Result<Option<String>, IsolateError> {
        let clone = self.clone_of(tree.repo_id)?.clone.clone();
        let after = self.head(&clone).await?;
        if after == tree.base_ref {
            return Ok(None);
        }
        if tree.mode == Isolation::SharedSerialized {
            self.create_label(&clone, step, &after).await?;
        }
        Ok(Some(after))
    }

    async fn capture_rows(
        &self,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<Vec<RunStepCommit>, IsolateError> {
        let mut commits = Vec::with_capacity(trees.len());
        for tree in trees {
            let after = match tree.mode {
                Isolation::Local | Isolation::SharedSerialized => {
                    self.capture_in_place(step, tree).await?
                }
                Isolation::Worktree | Isolation::Copy => self.capture_worktree(step, tree).await?,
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

    /// `real.rs`'s `reconcile_in_place`: `local` is the identity; `shared_serialized` answers its
    /// label, and with siblings puts a clean clone a sibling left back at the winner's label.
    async fn reconcile_in_place(
        &self,
        step: StepId,
        tree: &RunStepTree,
        siblings: &[StepId],
    ) -> Result<Option<String>, IsolateError> {
        let clone = self.clone_of(tree.repo_id)?.clone.clone();
        let head = self.head(&clone).await?;
        if tree.mode == Isolation::Local {
            return Ok((head != tree.base_ref).then_some(head));
        }
        let label = self.label_of(&clone, step).await?;
        let target = label.clone().unwrap_or_else(|| tree.base_ref.clone());
        if head == target {
            return Ok((head != tree.base_ref).then_some(head));
        }
        if siblings.is_empty() {
            return Err(IsolateError::Refused(primary_moved(&head)));
        }
        if self.is_dirty(&clone).await? {
            return Err(IsolateError::Refused(dirty_primary_tree()));
        }
        let mut left_by_us = head == tree.base_ref;
        for sibling in siblings {
            if left_by_us {
                break;
            }
            left_by_us = self.label_of(&clone, *sibling).await?.as_deref() == Some(&*head);
        }
        if !left_by_us {
            return Err(IsolateError::Refused(primary_moved(&head)));
        }
        let path = self.root.join(&clone);
        self.refuse_untracked_under(&clone, &path, &target).await?;
        self.reset_hard(&clone, &target).await?;
        Ok(label.filter(|label| *label != tree.base_ref))
    }

    /// `real.rs`'s `premerge_repo` over the channel: every part in plan order.
    async fn premerge_repo(
        &self,
        tree: &RunStepTree,
        parts: &[PartTip],
    ) -> Result<RepoPremerge, IsolateError> {
        let place = self.clone_of(tree.repo_id)?;
        let in_place = matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized);
        let dir = if in_place {
            place.clone.clone()
        } else {
            self.rel(Path::new(&tree.path))?
        };
        let mut stopped = false;
        let mut entries = Vec::with_capacity(parts.len());
        for part in parts {
            let tip = committed_tip(part, tree.repo_id).map(|(_, tip)| tip);
            let merge = match &tip {
                None => PartMerge::NoCommits,
                Some(_) if stopped => PartMerge::NotAttempted,
                Some(tip) => {
                    let merge = self
                        .premerge_part(tree.repo_id, in_place, &dir, part.step, tip)
                        .await?;
                    stopped = matches!(merge, PartMerge::Conflicted { .. });
                    merge
                }
            };
            entries.push(PartPremerge {
                step: part.step,
                key: part.key.clone(),
                tip,
                merge,
            });
        }
        Ok(RepoPremerge {
            repo_id: tree.repo_id,
            name: place.name.clone(),
            head: self.head(&dir).await?,
            parts: entries,
        })
    }

    /// `real.rs`'s `premerge_part`: `Contained` when `tip` is already an ancestor of `dir`'s
    /// `HEAD`, else a `--no-ff` merge onto it; an in-place tree holds the clone's admin lock from
    /// the `HEAD` read through the merge's post-condition (D70, D136).
    async fn premerge_part(
        &self,
        repo: RepoId,
        in_place: bool,
        dir: &str,
        part: StepId,
        tip: &str,
    ) -> Result<PartMerge, IsolateError> {
        let _admin = if in_place {
            Some(self.admin_guard(repo).await)
        } else {
            None
        };
        let head = self.head(dir).await?;
        if self.is_ancestor(dir, tip, &head).await? {
            return Ok(PartMerge::Contained);
        }
        Ok(
            match self
                .merge_no_ff(dir, &premerge_message(part), &head, tip)
                .await?
            {
                Merge::Merged(commit) => PartMerge::Merged { commit },
                Merge::Conflicted(paths) => PartMerge::Conflicted { paths },
            },
        )
    }

    /// `Cli::name_only` over the channel: `before..after`'s names, and whether the list was cut
    /// at [`DIFF_CAP`].
    async fn name_only(
        &self,
        dir: &str,
        before: &str,
        after: &str,
    ) -> Result<(Vec<String>, bool), IsolateError> {
        let out = self
            .git(
                "diff",
                dir,
                &[
                    "diff",
                    "--no-color",
                    "--name-only",
                    "-z",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    before,
                    after,
                    "--",
                ],
            )
            .await?;
        if !out.ok() {
            return Err(IsolateError::Git(target_git_failed(
                "diff",
                dir,
                &last_stderr_line(&out),
            )));
        }
        let cut = out.stdout_bytes > OUTPUT_TAIL as u64;
        Ok((
            nul_names(&out.stdout, cut),
            out.stdout_bytes > DIFF_CAP as u64,
        ))
    }

    /// `real.rs`'s `unmerged_in` over the clone, which holds every tree's objects: a part fails
    /// when its tip is not an ancestor of the head's descendant, or when its own paths miss
    /// `<part before>..<descendant>`'s; an empty or cut own list, or a cut merged one, exempts
    /// the path half (P-6).
    async fn unmerged_in(
        &self,
        head: &RunStepCommit,
        parts: &[PartTip],
        failing: &mut BTreeSet<StepId>,
    ) -> Result<(), IsolateError> {
        let descendant = head
            .after_hash
            .clone()
            .unwrap_or_else(|| head.before_hash.clone());
        let clone = self.clone_of(head.repo_id)?.clone.clone();
        for part in parts {
            let Some((commit, tip)) = committed_tip(part, head.repo_id) else {
                continue;
            };
            if !self.is_ancestor(&clone, &tip, &descendant).await? {
                failing.insert(part.step);
                continue;
            }
            let (own, cut) = self.name_only(&clone, &commit.before_hash, &tip).await?;
            if own.is_empty() || cut {
                continue;
            }
            let (merged, cut) = self
                .name_only(&clone, &commit.before_hash, &descendant)
                .await?;
            if cut {
                continue;
            }
            let merged: BTreeSet<&str> = merged.iter().map(String::as_str).collect();
            if !own.iter().any(|path| merged.contains(path.as_str())) {
                failing.insert(part.step);
            }
        }
        Ok(())
    }

    /// `real.rs`'s `reset`: every in-place row checked before any is written (D114); a moved
    /// `shared_serialized` row is labelled and `reset --hard` to its base, a moved `local` one
    /// refused (A-6). `worktree` rows are skipped unread (OQ-8).
    async fn reset_rows(
        &self,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<ResetReport, IsolateError> {
        let name = label(step);
        let mut report = ResetReport::default();
        let mut planned = Vec::new();
        for tree in trees {
            if !matches!(tree.mode, Isolation::SharedSerialized | Isolation::Local) {
                continue;
            }
            let path = PathBuf::from(&tree.path);
            let clone = self.clone_of(tree.repo_id)?.clone.clone();
            if self.is_dirty(&clone).await? {
                report
                    .refused
                    .push((tree.repo_id, dirty_tree_not_reset(&path)));
                continue;
            }
            let head = self.head(&clone).await?;
            if head == tree.base_ref {
                continue;
            }
            if tree.mode == Isolation::Local {
                report
                    .refused
                    .push((tree.repo_id, local_moved(&path, &head, &tree.base_ref)));
                continue;
            }
            if self.untracked_base_tracks(&clone, &tree.base_ref).await? {
                report
                    .refused
                    .push((tree.repo_id, dirty_tree_not_reset(&path)));
                continue;
            }
            match self.label_of(&clone, step).await? {
                Some(target) if target != head => report
                    .refused
                    .push((tree.repo_id, label_conflict(&name, &target, &head))),
                found => planned.push((tree, clone, path, head, found.is_none())),
            }
        }
        if !report.refused.is_empty() || planned.is_empty() {
            return Ok(report);
        }

        // D138: what a later row's failure must still say was moved.
        let mut done = Vec::new();
        for (tree, clone, path, head, create) in planned {
            if create {
                self.create_label(&clone, step, &head)
                    .await
                    .map_err(|err| part_way(err, &done))?;
            }
            report.labelled.push((tree.repo_id, head.clone()));
            self.reset_hard(&clone, &tree.base_ref)
                .await
                .map_err(|err| part_way(err, &done))?;
            done.push((tree.repo_id, path, head, tree.base_ref.clone()));
        }
        Ok(report)
    }

    /// `real.rs`'s `refuse_moved`: each `shared_serialized` row of a stopped step is where the
    /// step left it: `HEAD` descends from `base_ref`, and no other step's label lies on the
    /// first-parent line of `base_ref..HEAD`.
    async fn refuse_moved(&self, step: StepId, rows: &[&RunStepTree]) -> Result<(), IsolateError> {
        let own = step.to_string();
        for tree in rows {
            let clone = self.clone_of(tree.repo_id)?.clone.clone();
            let head = self.head(&clone).await?;
            let mut moved = !self.is_ancestor(&clone, &tree.base_ref, &head).await?;
            if !moved {
                moved = self
                    .labels_between(&clone, &tree.base_ref, &head)
                    .await?
                    .iter()
                    .any(|label| *label != own);
            }
            if moved {
                return Err(IsolateError::Refused(moved_while_stopped(
                    Path::new(&tree.path),
                    &head,
                    &tree.base_ref,
                )));
            }
        }
        Ok(())
    }
}

/// The slot's base for `place`'s repo (D54(a)), or `no_slot_base`.
fn slot_base(slot: FanoutSlot<'_>, place: &PlaceRepo) -> Result<String, IsolateError> {
    slot.base
        .get(&place.repo)
        .cloned()
        .ok_or_else(|| IsolateError::Refused(no_slot_base(&place.name)))
}

/// D54(c): each repository's text under a `# repo <name>` line (`real.rs`'s helper).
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

/// NUL-terminated names: the last segment is never a whole one, and a tail `cut` at its start
/// drops the first; an empty name or one the lossy decode marked is dropped.
fn nul_names(stdout: &str, cut: bool) -> Vec<String> {
    let mut segments: Vec<&str> = stdout.split('\0').collect();
    segments.pop();
    if cut && !segments.is_empty() {
        segments.remove(0);
    }
    segments
        .into_iter()
        .filter(|name| !name.is_empty() && !name.contains(char::REPLACEMENT_CHARACTER))
        .map(str::to_owned)
        .collect()
}

/// A `copy_exclude` entry as a `find -name` pattern: a trailing `*` stays a wildcard and every
/// other glob character is literal.
fn find_pattern(entry: &str) -> String {
    let entry = entry.strip_suffix('/').unwrap_or(entry);
    let (literal, wildcard) = match entry.strip_suffix('*') {
        Some(prefix) => (prefix, true),
        None => (entry, false),
    };
    let mut pattern = String::with_capacity(entry.len() + 4);
    for c in literal.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    if wildcard {
        pattern.push('*');
    }
    pattern
}

/// One `find` line as `scan` names it: root-relative under its root (the longest that holds it),
/// an extra root's name first (D7); `None` for a name that is no env file or that sits under a
/// directory `scan` prunes (an env-file name, or an exclude).
fn env_name(
    path: &str,
    roots: &[(String, Option<String>)],
    excludes: &[Exclude],
) -> Option<String> {
    let (rest, prefix) = roots
        .iter()
        .filter_map(|(root, prefix)| {
            let rest = if root == "." {
                path.strip_prefix("./")
            } else {
                path.strip_prefix(root.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
            }?;
            Some((root.len(), rest, prefix))
        })
        .max_by_key(|(len, _, _)| *len)
        .map(|(_, rest, prefix)| (rest, prefix))?;
    let parts: Vec<&str> = rest.split('/').collect();
    let (name, dirs) = parts.split_last()?;
    if !env_files::is_env_file(name)
        || dirs.iter().any(|dir| {
            dir.is_empty()
                || env_files::is_env_file(dir)
                || excludes.iter().any(|exclude| exclude.matches(dir))
        })
    {
        return None;
    }
    Some(match prefix {
        Some(prefix) => format!("{prefix}/{rest}"),
        None => rest.to_owned(),
    })
}

impl Isolator for ChannelIsolator {
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        Box::pin(async move {
            match isolation {
                Isolation::Local | Isolation::SharedSerialized => {
                    let prepared = self
                        .prepare_in_place(run, step, scope, isolation, slot)
                        .await;
                    if prepared.is_err() {
                        // No row names a refused prepare, so no capture would release its guard.
                        self.release_step(step);
                    }
                    prepared
                }
                Isolation::Worktree | Isolation::Copy => {
                    self.prepare_trees(run, step, scope, isolation, slot).await
                }
            }
        })
    }

    /// A-1: a `shared_serialized` step's guard is released here, on the error path too.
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

    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(async move {
            let mut base = BTreeMap::new();
            for repo in scope {
                let place = self.clone_of(*repo)?;
                base.insert(*repo, self.head(&place.clone).await?);
            }
            Ok(base)
        })
    }

    /// Never reaches a run's isolator: re-validation reads this box's checkout.
    fn pin_view<'a>(
        &'a self,
        _repo: RepoId,
        _default_branch: &'a str,
        _pinned: &'a str,
        _paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    /// Never reaches a run's isolator: a driven run is never a pull request's.
    fn run_branches<'a>(
        &'a self,
        _branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(std::future::ready(Err(IsolateError::Refused(
            not_on_target("run_branches"),
        ))))
    }

    /// Advisory: a failure is logged and answers `None`.
    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        Box::pin(async move {
            Ok(self.diff_block(trees, commits).await.unwrap_or_else(|err| {
                tracing::warn!(%err, "the step's diff could not be read on the target");
                None
            }))
        })
    }

    /// Advisory: a failure is logged and answers nothing.
    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        Box::pin(async move {
            Ok(self.changed(trees, commits).await.unwrap_or_else(|err| {
                tracing::warn!(%err, "the step's changed paths could not be read on the target");
                ChangedPaths::default()
            }))
        })
    }

    /// Fails open: any failure answers nothing.
    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        Box::pin(async move {
            Ok(self
                .scan_env_files(cwd, extra_dirs)
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(%err, "the env-file scan on the target failed; nothing found");
                    EnvFiles::default()
                }))
        })
    }

    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        Box::pin(self.held_paths(repo, commit, paths))
    }

    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            if onto.is_some() {
                return Err(IsolateError::Refused(not_on_target("reconcile_onto")));
            }
            let mut commits = Vec::with_capacity(trees.len());
            for tree in trees {
                let after = match tree.mode {
                    Isolation::Local | Isolation::SharedSerialized => {
                        self.reconcile_in_place(winner, tree, siblings).await?
                    }
                    Isolation::Worktree | Isolation::Copy => {
                        self.reconcile_worktree(winner, tree).await?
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

    /// MOD-139 M3 D3: one entry per tree row, every part in plan order.
    fn premerge<'a>(
        &'a self,
        _step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        Box::pin(async move {
            let mut repos = Vec::with_capacity(trees.len());
            for tree in trees {
                repos.push(self.premerge_repo(tree, parts).await?);
            }
            Ok(PremergeReport { repos })
        })
    }

    /// MOD-139 M3 D6: the parts no head holds, in plan order.
    fn unmerged<'a>(
        &'a self,
        _step: StepId,
        _trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        Box::pin(async move {
            let mut failing = BTreeSet::new();
            for head in heads {
                self.unmerged_in(head, parts, &mut failing).await?;
            }
            Ok(parts
                .iter()
                .map(|part| part.step)
                .filter(|step| failing.contains(step))
                .collect())
        })
    }

    /// D43's guards of the run are released; the run's `release` removes the container and its
    /// volume next.
    fn cleanup<'a>(&'a self, run: RunId, _trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            self.release_run(run);
            Ok(())
        })
    }

    /// D92, D114, D121: every in-place row checked before any is written; `worktree` rows are
    /// never touched (OQ-8).
    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        Box::pin(self.reset_rows(step, trees))
    }

    /// D99: the run's guards dropped; no tree is touched.
    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            self.release_run(run);
            Ok(())
        })
    }

    /// MOD-125 M3 D5a: the guard for the `shared_serialized` rows, then `refuse_moved` under it;
    /// a refusal or a failed read releases what the call took. Other rows are not read.
    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            let shared: Vec<&RunStepTree> = trees
                .iter()
                .filter(|tree| tree.mode == Isolation::SharedSerialized)
                .collect();
            if shared.is_empty() {
                return Ok(());
            }
            // A step reacquired while it still holds its guard must not wait on itself.
            self.release_step(step);
            self.acquire(run, step, shared.iter().map(|tree| tree.repo_id).collect())
                .await;
            let checked = self.refuse_moved(step, &shared).await;
            if checked.is_err() {
                self.release_step(step);
            }
            checked
        })
    }

    /// Never reaches a run's isolator: a landing is pushed from this box.
    fn land<'a>(&'a self, _request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome> {
        Box::pin(std::future::ready(Err(IsolateError::Refused(
            not_on_target("land"),
        ))))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{env_name, find_pattern, from_clone, nul_names, relative_to};
    use crate::isolate::copy::Exclude;

    #[test]
    fn target_relative_to_maps_under_the_root_only() {
        let root = Path::new("/htui");
        assert_eq!(
            relative_to(root, Path::new("/htui/htui-runs/r/steps/s")).as_deref(),
            Some("htui-runs/r/steps/s")
        );
        assert_eq!(relative_to(root, root).as_deref(), Some("."));
        assert_eq!(relative_to(root, Path::new("/elsewhere/x")), None);
        assert_eq!(relative_to(root, Path::new("/htui/../etc")), None);
        assert_eq!(relative_to(root, Path::new("/htuix/a")), None);
    }

    #[test]
    fn target_from_clone_climbs_out_of_the_clone() {
        assert_eq!(
            from_clone("htui-runs/r/repo", "htui-runs/r/steps/s/core"),
            "../../../htui-runs/r/steps/s/core"
        );
    }

    #[test]
    fn target_nul_names_drop_the_partial_and_the_cut() {
        assert_eq!(nul_names("a\0b\0", false), ["a", "b"]);
        assert_eq!(nul_names("tial\0b\0c", true), ["b"]);
        assert!(nul_names("", false).is_empty());
    }

    #[test]
    fn target_find_pattern_keeps_a_trailing_star_only() {
        assert_eq!(find_pattern("target/"), "target");
        assert_eq!(find_pattern("cmake-build-*/"), "cmake-build-*");
        assert_eq!(find_pattern("we[i]rd?"), "we\\[i\\]rd\\?");
    }

    #[test]
    fn target_env_name_prefixes_extra_roots_and_prunes_like_scan() {
        let roots = vec![
            ("htui-runs/r/steps/s".to_owned(), None),
            ("htui-runs/x".to_owned(), Some("x".to_owned())),
        ];
        let excludes: Vec<Exclude> = ["node_modules/"]
            .iter()
            .filter_map(|entry| Exclude::parse(entry))
            .collect();
        let name = |path| env_name(path, &roots, &excludes);
        assert_eq!(
            name("htui-runs/r/steps/s/core/.env").as_deref(),
            Some("core/.env")
        );
        assert_eq!(name("htui-runs/x/.envrc").as_deref(), Some("x/.envrc"));
        assert_eq!(name("htui-runs/r/steps/s/.env.example"), None);
        assert_eq!(name("htui-runs/r/steps/s/.env/.env"), None);
        assert_eq!(name("htui-runs/r/steps/s/node_modules/.env"), None);
        assert_eq!(name("elsewhere/.env"), None);
        let dot = vec![(".".to_owned(), None)];
        assert_eq!(
            env_name("./sub/.env.local", &dot, &excludes).as_deref(),
            Some("sub/.env.local")
        );
    }

    #[tokio::test]
    async fn target_lock_and_held_recover_from_poison() {
        use std::sync::Arc;

        use htui_agent::target_channel::{
            ChannelError, ChannelFuture, ExecOutput, ExecSpec, TargetChannel,
        };

        #[derive(Debug)]
        struct UnusedChannel;
        impl TargetChannel for UnusedChannel {
            fn describe(&self) -> String {
                "unused".to_owned()
            }
            fn exec<'a>(&'a self, _spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
                Box::pin(std::future::ready(Err(ChannelError::Unreachable(
                    "unused".to_owned(),
                ))))
            }
        }

        let isolator = Arc::new(super::ChannelIsolator::new(
            Arc::new(UnusedChannel),
            super::RunId::new(),
            std::path::PathBuf::from("/htui"),
            Vec::new(),
        ));
        let poison = Arc::clone(&isolator);
        let _ = std::thread::spawn(move || {
            let _g = poison.guards.lock().expect("unpoisoned");
            let _h = poison.held.lock().expect("unpoisoned");
            panic!("poison both mutexes");
        })
        .join();
        assert!(isolator.guards.is_poisoned());
        assert!(isolator.held.is_poisoned());

        let run = super::RunId::new();
        let step = super::StepId::new();
        let repo = super::RepoId::new();
        isolator.acquire(run, step, vec![repo]).await;
        isolator.release_step(step);
    }
}
