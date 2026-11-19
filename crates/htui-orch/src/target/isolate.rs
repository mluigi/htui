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
//! **What is not here yet.** The in-place modes (`local`, `shared_serialized`) and integrate's
//! `premerge`/`unmerged` answer [`not_on_target`]; `pin_view`, `run_branches` and `land` never
//! reach a run's isolator (they stay on this box), so they answer `None` or [`not_on_target`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use htui_agent::target_channel::{
    ExecOutput, ExecSpec, OUTPUT_TAIL, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::model::{
    Isolation, LandOutcome, PremergeReport, RepoId, RunId, RunStepCommit, RunStepTree, StepId,
};
use htui_core::prompt::DiffBlock;

use super::ops::PlaceRepo;
use super::seed::{RUNS_DIR, target_git_failed};
use super::util::{escape_controls, git_in, last_stderr_line};
use crate::isolate::copy::{DEFAULT_COPY_EXCLUDE, Exclude};
use crate::isolate::env_files::{self, EnvFiles, SCAN_CAP};
use crate::isolate::git::{DIFF_CAP, VERB_TIMEOUT, merge_conflict, reconcile_message};
use crate::isolate::real::{dirty_primary_tree, no_slot_base, primary_moved, submodules_refused};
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
    /// D70's admin lock, one for the run's clones: worktree adds and merges never interleave.
    admin: tokio::sync::Mutex<()>,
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
            admin: tokio::sync::Mutex::new(()),
        }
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
        match isolation {
            Isolation::Local | Isolation::SharedSerialized => {
                return Err(IsolateError::Refused(not_on_target(&format!(
                    "{isolation:?} isolation"
                ))));
            }
            Isolation::Copy => tracing::info!(%step, "{}", copy_ran_as_worktree()),
            Isolation::Worktree => {}
        }
        let places = scope
            .iter()
            .map(|repo| self.clone_of(*repo))
            .collect::<Result<Vec<_>, _>>()?;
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

        let _admin = self.admin.lock().await;
        let mut trees = Vec::with_capacity(places.len());
        for place in places {
            let (tree, base) = self.worktree_at(run, step, place, slot).await?;
            trees.push(PreparedTree {
                tree: RunStepTree {
                    run_step_id: step,
                    repo_id: place.repo,
                    mode: Isolation::Worktree,
                    path: self.root.join(&tree).to_string_lossy().into_owned(),
                    base_ref: base.clone(),
                    dirty: false,
                },
                before_hash: base,
            });
        }
        Ok(Prepared {
            trees,
            cwd: self.root.join(steps),
            extra_dirs: Vec::new(),
        })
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
            let _admin = self.admin.lock().await;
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
        let _admin = self.admin.lock().await;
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

        let message = reconcile_message(winner);
        let mut args: Vec<&str> = NO_HOOKS.iter().chain(&COMMIT_CONFIG).copied().collect();
        args.extend(["merge", "--no-ff", "--no-edit", "-m", &message, &tip]);
        let argv = IDENTITY_ARGV
            .iter()
            .map(|arg| (*arg).to_owned())
            .chain(git_in(&clone, &args))
            .collect();
        let merged = self.exec("merge", argv).await?;
        if merged.ok() {
            let read = self
                .git_ok(
                    "rev-parse",
                    &clone,
                    &["rev-parse", "HEAD", "HEAD^1", "HEAD^2"],
                )
                .await?;
            let ids: Vec<&str> = read.lines().map(str::trim).collect();
            return match ids.as_slice() {
                [merge, first, second] if *first == head && *second == tip => {
                    Ok(Some((*merge).to_owned()))
                }
                _ => Err(IsolateError::Git(format!(
                    "merge in {clone} on the target broke its post-condition: the merge \
                     commit's parents are not [HEAD, after_hash]"
                ))),
            };
        }

        // Read the conflicted paths before `--abort` throws the stage entries away.
        let conflicted = if merged.code == Some(1) {
            let out = self
                .git(
                    "diff",
                    &clone,
                    &["diff", "--name-only", "-z", "--diff-filter=U"],
                )
                .await?;
            if out.ok() {
                nul_names(&out.stdout, false)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let aborted = self
            .git("merge --abort", &clone, &["merge", "--abort"])
            .await?;
        if !aborted.ok() && !aborted.stderr.contains("There is no merge to abort") {
            return Err(IsolateError::Git(target_git_failed(
                "merge --abort",
                &clone,
                &last_stderr_line(&aborted),
            )));
        }
        if conflicted.is_empty() {
            return Err(IsolateError::Git(target_git_failed(
                "merge",
                &clone,
                &last_stderr_line(&merged),
            )));
        }
        Err(IsolateError::Refused(merge_conflict(&conflicted)))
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

    /// The refusal of a row this isolator does not handle yet: the in-place modes (T5).
    fn refuse_in_place(trees: &[RunStepTree], verb: &str) -> Result<(), IsolateError> {
        if trees
            .iter()
            .any(|tree| matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized))
        {
            return Err(IsolateError::Refused(not_on_target(verb)));
        }
        Ok(())
    }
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
        Box::pin(self.prepare_trees(run, step, scope, isolation, slot))
    }

    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            Self::refuse_in_place(trees, "capture in place")?;
            let mut commits = Vec::with_capacity(trees.len());
            for tree in trees {
                commits.push(RunStepCommit {
                    run_step_id: step,
                    repo_id: tree.repo_id,
                    before_hash: tree.base_ref.clone(),
                    after_hash: self.capture_worktree(step, tree).await?,
                });
            }
            Ok(commits)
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
        _siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            if onto.is_some() {
                return Err(IsolateError::Refused(not_on_target("reconcile_onto")));
            }
            Self::refuse_in_place(trees, "reconcile in place")?;
            let mut commits = Vec::with_capacity(trees.len());
            for tree in trees {
                commits.push(RunStepCommit {
                    run_step_id: winner,
                    repo_id: tree.repo_id,
                    before_hash: tree.base_ref.clone(),
                    after_hash: self.reconcile_worktree(winner, tree).await?,
                });
            }
            Ok(commits)
        })
    }

    fn premerge<'a>(
        &'a self,
        _step: StepId,
        _trees: &'a [RunStepTree],
        _parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        Box::pin(std::future::ready(Err(IsolateError::Refused(
            not_on_target("premerge"),
        ))))
    }

    fn unmerged<'a>(
        &'a self,
        _step: StepId,
        _trees: &'a [RunStepTree],
        _heads: &'a [RunStepCommit],
        _parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        Box::pin(std::future::ready(Err(IsolateError::Refused(
            not_on_target("unmerged"),
        ))))
    }

    /// `Ok`: the run's `release` removes the container and its volume next.
    fn cleanup<'a>(&'a self, _run: RunId, _trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// OQ-8: `worktree` rows are never touched; the in-place rows are not the target's yet.
    fn reset<'a>(
        &'a self,
        _step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        Box::pin(std::future::ready(
            Self::refuse_in_place(trees, "reset in place").map(|()| ResetReport::default()),
        ))
    }

    /// No guard is held for a `worktree` row.
    fn release<'a>(&'a self, _run: RunId) -> IsolatorFuture<'a, ()> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// No guard is held for a `worktree` row; the in-place rows are not the target's yet.
    fn reacquire<'a>(
        &'a self,
        _run: RunId,
        _step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        Box::pin(std::future::ready(Self::refuse_in_place(
            trees,
            "reacquire in place",
        )))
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
}
