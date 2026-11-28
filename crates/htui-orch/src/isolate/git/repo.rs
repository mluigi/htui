//! The `repo` topic of `git`.

use super::*;

// ---------------------------------------------------------------------------------------------
// The `gix` half: every read and every ref write.
//
// Synchronous, over `&Path`, returning owned values. Every async caller — `isolate/real.rs` and
// the verbs above — calls each of these through [`blocking`] with an owned `PathBuf`, so no
// `gix::Repository` — `Send` but not `Sync` (`gix-0.87.1/src/types.rs:148`) — is ever held across
// an `.await` (blueprint H-17).
// ---------------------------------------------------------------------------------------------

/// A repository at `path` has no commit, so there is no `before_hash` to record (blueprint A-4).
///
/// ANA-2 `:962-963` makes `run_step_commit.before_hash` `NOT NULL`, so there is no row to write
/// and the mode refuses rather than inventing one. `isolate/real.rs` reaches for this one too,
/// with the repo's name rather than its path, so the sentence has a single home.
pub fn unborn_head(name: &str) -> String {
    format!("unborn HEAD: {name} has no commit to record as before_hash")
}

/// `gix::open` (`gix-0.87.1/src/lib.rs:418`).
///
/// # Errors
/// [`IsolateError::Git`] when there is no repository at `path` or it cannot be read.
pub fn open(path: &Path) -> Result<gix::Repository, IsolateError> {
    #[cfg(test)]
    OPENS.set(OPENS.get() + 1);
    gix::open(path)
        .map_err(|err| IsolateError::Git(format!("cannot open {}: {err}", path.display())))
}

/// `HEAD`'s peeled commit as lowercase hex (`gix-0.87.1/src/repository/reference.rs:211`).
///
/// # Errors
/// [`IsolateError::Refused`] with [`unborn_head`] for a repository with no commit;
/// [`IsolateError::Git`] for anything else.
pub fn head(path: &Path) -> Result<String, IsolateError> {
    head_in(&open(path)?, path)
}

/// [`head`] over an open `repo`; `path` names it in the messages only (R-37).
pub(super) fn head_in(repo: &gix::Repository, path: &Path) -> Result<String, IsolateError> {
    let head = repo.head().map_err(|err| {
        IsolateError::Git(format!("cannot read HEAD of {}: {err}", path.display()))
    })?;
    if head.is_unborn() {
        return Err(IsolateError::Refused(unborn_head(
            &path.display().to_string(),
        )));
    }
    let id = head.into_peeled_id().map_err(|err| {
        IsolateError::Git(format!("cannot peel HEAD of {}: {err}", path.display()))
    })?;
    Ok(id.detach().to_hex().to_string())
}

/// MOD-116 M3 D8: [`RepoFacts`] of the repository at `path`. `None` when no repository is at
/// `path`: `gix::open` does not discover upward, so a folder inside a repository is `None` too.
///
/// # Errors
/// [`IsolateError::Git`] when a repository is there but cannot be opened or read.
pub fn repo_facts(path: &Path) -> Result<Option<RepoFacts>, IsolateError> {
    let repo = match gix::open(path) {
        Ok(repo) => repo,
        Err(gix::open::Error::NotARepository { .. }) => return Ok(None),
        Err(err) => {
            return Err(IsolateError::Git(format!(
                "cannot open {}: {err}",
                path.display()
            )));
        }
    };
    let branch = repo
        .head_name()
        .map_err(|err| IsolateError::Git(format!("cannot read HEAD of {}: {err}", path.display())))?
        .map(|name| name.shorten().to_string());
    let head = repo.head().map_err(|err| {
        IsolateError::Git(format!("cannot read HEAD of {}: {err}", path.display()))
    })?;
    let head = if head.is_unborn() {
        None
    } else {
        let id = head.into_peeled_id().map_err(|err| {
            IsolateError::Git(format!("cannot peel HEAD of {}: {err}", path.display()))
        })?;
        Some(id.detach().to_hex().to_string())
    };
    let origin = match repo.try_find_remote("origin") {
        None => None,
        Some(Ok(remote)) => remote
            .url(gix::remote::Direction::Fetch)
            .map(|url| url.to_bstring().to_string()),
        Some(Err(err)) => {
            return Err(IsolateError::Git(format!(
                "cannot read the origin of {}: {err}",
                path.display()
            )));
        }
    };
    let workdir = repo.workdir().map(Path::to_path_buf);
    Ok(Some(RepoFacts {
        branch,
        origin,
        head,
        bare: workdir.is_none(),
        workdir,
    }))
}

/// MOD-116 M3 R1a A3 (`R-ID-4`): the nearest **proper** ancestor of `path` that opens as a git
/// repository (a work tree's top, a `.git` directory, a bare repository), as that ancestor's
/// path; `None` when no ancestor does. Beside [`repo_facts`], which never discovers upward: this
/// is the walk a folder htui writes into is refused by when it lies inside a repository. `path`
/// itself is not asked; pass a canonical path so `..` and links cannot hide an ancestor.
///
/// # Errors
/// [`IsolateError::Git`] when an ancestor looks like a repository but cannot be opened.
pub fn enclosing_repository(path: &Path) -> Result<Option<PathBuf>, IsolateError> {
    // A relative path's last ancestor is the empty path, which would open the working directory.
    let ancestors = path.ancestors().skip(1);
    for ancestor in ancestors.filter(|ancestor| !ancestor.as_os_str().is_empty()) {
        match gix::open(ancestor) {
            Ok(_) => return Ok(Some(ancestor.to_path_buf())),
            Err(gix::open::Error::NotARepository { .. }) => {}
            Err(err) => {
                return Err(IsolateError::Git(format!(
                    "cannot open {}: {err}",
                    ancestor.display()
                )));
            }
        }
    }
    Ok(None)
}

/// Whether `path`'s object database holds `hex` as a commit (MOD-4 milestone 4 A-3, plan D74).
///
/// A `gix` read, not a verb: [`Cli::diff`] must run in a repository that holds the range's `after`,
/// and after a `copy` reconcile that is the merge commit, which only the primary holds.
///
/// # Errors
/// [`IsolateError::Git`] when the repository cannot be opened, `hex` is not a hash, or the lookup
/// fails.
pub fn has_commit(path: &Path, hex: &str) -> Result<bool, IsolateError> {
    has_commit_in(&open(path)?, hex)
}

/// [`has_commit`] over an open `repo` (R-37).
pub(super) fn has_commit_in(repo: &gix::Repository, hex: &str) -> Result<bool, IsolateError> {
    let id = parse_oid(hex)?;
    let object = repo
        .try_find_object(id)
        .map_err(|err| IsolateError::Git(format!("cannot look up {hex}: {err}")))?;
    Ok(object.is_some_and(|object| object.kind == gix::object::Kind::Commit))
}

/// MOD-166 D7: those of `paths` that `commit`'s tree holds, as a file, a directory or a link, in
/// the order given. Each path is repo-relative with `/` separators (`normalise_pin_path`'s); one
/// that runs on below a file is not held. A commit this repository does not hold answers none.
///
/// A `gix` read beside [`has_commit`]: no `git` child, no lock.
///
/// # Errors
/// [`IsolateError::Git`] when the repository cannot be opened, `commit` is not a hash, or a
/// lookup fails.
pub fn paths_at(path: &Path, commit: &str, paths: &[String]) -> Result<Vec<String>, IsolateError> {
    let repo = open(path)?;
    if !has_commit_in(&repo, commit)? {
        return Ok(Vec::new());
    }
    let fail = |err: &dyn std::fmt::Display| {
        IsolateError::Git(format!("cannot read the tree of {commit}: {err}"))
    };
    let tree = repo
        .find_commit(parse_oid(commit)?)
        .map_err(|err| fail(&err))?
        .tree()
        .map_err(|err| fail(&err))?;
    let mut held = Vec::new();
    'paths: for wanted in paths {
        let parts: Vec<&[u8]> = wanted.as_bytes().split(|byte| *byte == b'/').collect();
        if parts.iter().any(|part| part.is_empty()) {
            continue;
        }
        // Each leading component must be a directory: a lookup never descends through a file.
        for depth in 1..=parts.len() {
            let Some(entry) = tree
                .lookup_entry(parts[..depth].iter().copied())
                .map_err(|err| fail(&err))?
            else {
                continue 'paths;
            };
            if depth < parts.len() && !entry.mode().is_tree() {
                continue 'paths;
            }
        }
        held.push(wanted.clone());
    }
    Ok(held)
}

/// MOD-166 D8: [`Isolator::pin_view`](super::super::Isolator::pin_view) over the checkout at `path`:
/// `default_branch`'s local head and, through `cli`, the three-dot diff of `paths` from `pinned`
/// to it. `None` when the checkout has no such branch or lacks the `pinned` commit.
///
/// # Errors
/// [`IsolateError::Git`] when the checkout cannot be read, `pinned` is not a hash, or the diff
/// fails; [`IsolateError::Refused`] as [`Cli::unified_diff_since`]'s.
pub async fn pin_view(
    cli: &Cli,
    path: &Path,
    default_branch: &str,
    pinned: &str,
    paths: &[String],
) -> Result<Option<super::super::PinView>, IsolateError> {
    let (local, branch, commit) = (
        path.to_path_buf(),
        default_branch.to_owned(),
        pinned.to_owned(),
    );
    let head = blocking(move || {
        let Some(head) = branch_target(&local, &branch)? else {
            return Ok(None);
        };
        Ok(has_commit(&local, &commit)?.then_some(head))
    })
    .await?;
    let Some(head) = head else {
        return Ok(None);
    };
    let (diff, truncated) = cli.unified_diff_since(path, pinned, &head, paths).await?;
    Ok(Some(super::super::PinView {
        head,
        diff,
        truncated,
    }))
}

/// `HEAD`'s parents as hex, in order (`gix-0.87.1/src/object/commit.rs:154`).
///
/// D25's post-condition after `merge --no-ff`: exactly `[before, after]`.
///
/// # Errors
/// [`IsolateError::Git`] when `HEAD` has no commit or cannot be read.
pub fn head_parents(path: &Path) -> Result<Vec<String>, IsolateError> {
    let repo = open(path)?;
    let commit = repo.head_commit().map_err(|err| {
        IsolateError::Git(format!(
            "cannot read the HEAD commit of {}: {err}",
            path.display()
        ))
    })?;
    Ok(commit
        .parent_ids()
        .map(|id| id.detach().to_hex().to_string())
        .collect())
}

/// Whether `ancestor` is `descendant` itself or one of its ancestors (plan D136): some commit the
/// walk from `descendant` yields names it as a parent.
///
/// A `gix` read (`gix-0.87.1/src/repository/revision.rs:174`); `merge_base` would answer the
/// same question but sits behind the `revision` feature this workspace does not enable. The
/// walk hides `ancestor` (plan D142), because it runs under the repository's admin lock: it
/// yields only the commits above it, or above the point where the two lines meet. `gix` still
/// reads until the two histories meet, so an `ancestor` that shares no history with
/// `descendant` is read to its root. An `ancestor` this repository does not hold is not one.
///
/// # Errors
/// [`IsolateError::Git`] when either hash is not a hash, the repository cannot be opened, or the
/// walk cannot read a commit.
pub fn is_ancestor(path: &Path, ancestor: &str, descendant: &str) -> Result<bool, IsolateError> {
    // Both hashes parse, and a commit is its own ancestor, before the repository opens: a bad
    // hash outranks a bad path, and equal hashes need no repository.
    if parse_oid(ancestor)? == parse_oid(descendant)? {
        return Ok(true);
    }
    ancestor_walk(&open(path)?, ancestor, descendant).map(|(found, _)| found)
}

/// [`is_ancestor`]'s answer and the number of commits its walk yielded (plan D142's pin).
pub(super) fn ancestor_walk(
    repo: &gix::Repository,
    ancestor: &str,
    descendant: &str,
) -> Result<(bool, usize), IsolateError> {
    let (wanted, tip) = (parse_oid(ancestor)?, parse_oid(descendant)?);
    if wanted == tip {
        return Ok((true, 0));
    }
    if !has_commit_in(repo, ancestor)? {
        return Ok((false, 0));
    }
    let fail = |err: &dyn std::fmt::Display| {
        IsolateError::Git(format!("cannot walk from {descendant}: {err}"))
    };
    // D142: the hidden `ancestor` is never yielded, but the commit above it on the way down is,
    // and that commit names it as a parent.
    let walk = repo
        .rev_walk([tip])
        .with_hidden([wanted])
        .all()
        .map_err(|err| fail(&err))?;
    let mut yielded = 0;
    for info in walk {
        let info = info.map_err(|err| fail(&err))?;
        yielded += 1;
        if info.parent_ids.contains(&wanted) {
            return Ok((true, yielded));
        }
    }
    Ok((false, yielded))
}

/// The merge on `head`'s first-parent history whose second parent is `after`, walking from
/// `head` back to `base` (which is not itself read), or `None` when there is none (plan D136).
///
/// That is what "this step is already merged" means once the primary may move past a merge:
/// another run's later merge sits on top of it, so `HEAD`'s own parents no longer name it. The
/// walk hides `base` (plan D142): when `base` is not on the first-parent line it stops where the
/// line meets `base`'s history, not at a root commit, because it runs under the repository's
/// admin lock. `gix` reads until the two histories meet, so a `base` that shares no history with
/// `head` is still read to its root.
///
/// # Errors
/// [`IsolateError::Git`] when a hash is not a hash, the repository cannot be opened, or a commit on
/// the walk cannot be read.
pub fn merge_of(
    path: &Path,
    head: &str,
    base: &str,
    after: &str,
) -> Result<Option<String>, IsolateError> {
    // Every hash parses before the repository opens: a bad hash outranks a bad path.
    for hex in [head, base, after] {
        parse_oid(hex)?;
    }
    merge_walk(&open(path)?, head, base, after).map(|(merge, _)| merge)
}

/// [`merge_of`]'s answer and the number of commits its walk read (plan D142's pin).
pub(super) fn merge_walk(
    repo: &gix::Repository,
    head: &str,
    base: &str,
    after: &str,
) -> Result<(Option<String>, usize), IsolateError> {
    let (tip, base, after) = (parse_oid(head)?, parse_oid(base)?, parse_oid(after)?);
    let fail =
        |err: &dyn std::fmt::Display| IsolateError::Git(format!("cannot walk from {head}: {err}"));
    let walk = repo
        .rev_walk([tip])
        .first_parent_only()
        .with_hidden([base])
        .all()
        .map_err(|err| fail(&err))?;
    let mut read = 0;
    for info in walk {
        let at = info.map_err(|err| fail(&err))?.id;
        // A first-parent walk lists the first parent only; the second is read off the commit.
        let commit = repo
            .find_commit(at)
            .map_err(|err| IsolateError::Git(format!("cannot find commit {at}: {err}")))?;
        read += 1;
        if commit
            .parent_ids()
            .nth(1)
            .is_some_and(|parent| parent == after)
        {
            return Ok((Some(at.to_hex().to_string()), read));
        }
    }
    Ok((None, read))
}

/// D25's merge message for `step`: what names a merge commit as that step's reconcile.
pub(crate) fn reconcile_message(step: StepId) -> String {
    format!("htui: reconcile {step}")
}

/// MOD-139 M3 D3: a pre-merge commit's message names the part step it merged. Never D25's
/// reconcile subject, so [`reconcile_parent`] cannot misread a pre-merge as a reconcile.
#[must_use]
pub fn premerge_message(part: StepId) -> String {
    format!("htui: premerge {part}")
}

/// The first parent of `after` when `after` is `step`'s own reconcile merge on the primary
/// `checkout`, or `None` for any other commit (plan D141, D146).
///
/// D136 merges a step onto a primary that another run moved, so the row reads `(base, merge)`
/// and `base..merge` holds the other run's work too. The step's own change is the merge against
/// its first parent. Plan D146 ties the merge to the primary, git-only, and all four must hold:
/// `after` has exactly two parents `[first, second]`; its subject is D25's
/// `htui: reconcile <step>` (plan D147); `before` is `first` or an ancestor of it; and the merge
/// on the checkout's first-parent line, from its `HEAD` read now down to `before`, whose second
/// parent is `second` ([`merge_of`]) is `after` itself. The first two are cheap and checked first.
///
/// For a `worktree` or `copy` row, an agent's own two-parent commit with that message is never
/// on the primary's first-parent line (`merge --no-ff` puts the agent's tip on the second-parent
/// side), so it answers `None`, as does a step's own commit, an agent's merge, or a merge for
/// another step. Under `local` and `shared_serialized` the agent commits onto that line itself
/// and nothing merges, so the caller never asks for those rows. A commit `checkout` does not
/// hold answers `None` too: the merge exists only there, so this is always asked of the
/// checkout, never of a `copy` tree. A primary whose `HEAD` a user reset below the merge answers
/// `None` too, and the caller then diffs `before..after`, a superset (R-33's residual).
///
/// # Errors
/// [`IsolateError::Git`] when a hash is not a hash, the checkout cannot be opened, or a commit or
/// `HEAD` cannot be read; [`IsolateError::Refused`] with [`unborn_head`] when `HEAD` is unborn.
pub fn reconcile_parent(
    checkout: &Path,
    before: &str,
    after: &str,
    step: StepId,
) -> Result<Option<String>, IsolateError> {
    let id = parse_oid(after)?;
    let repo = open(checkout)?;
    if !has_commit_in(&repo, after)? {
        return Ok(None);
    }
    let commit = repo
        .find_commit(id)
        .map_err(|err| IsolateError::Git(format!("cannot find commit {after}: {err}")))?;
    let parents: Vec<gix::ObjectId> = commit.parent_ids().map(gix::Id::detach).collect();
    let [first, second] = parents.as_slice() else {
        return Ok(None);
    };
    if subject(commit.message_raw_sloppy()) != reconcile_message(step).as_bytes() {
        return Ok(None);
    }
    let (first, second) = (first.to_hex().to_string(), second.to_hex().to_string());
    let (held, _) = ancestor_walk(&repo, before, &first)?;
    if !held {
        return Ok(None);
    }
    let head = head_in(&repo, checkout)?;
    let (merge, _) = merge_walk(&repo, &head, before, &second)?;
    Ok((merge == Some(id.to_hex().to_string())).then_some(first))
}

/// Plan D147: a raw commit message's subject, up to its first `\n` and ASCII-trimmed, so a body
/// a `merge.log` shortlog or a commit-msg hook appends never hides D25's message.
pub(super) fn subject(message: &[u8]) -> &[u8] {
    message
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or(message)
        .trim_ascii()
}

/// `Repository::is_dirty()` (`gix-0.87.1/src/status/mod.rs:168`), which is plan D24's predicate.
///
/// A change in the index against `HEAD` or in the working tree against the index, submodules
/// included, **untracked files excluded**. A reset leaves most untracked files alone, but not one
/// whose path the target tracks: `reset --hard` writes the tracked blob over it. So milestone 5's
/// reset to `before_hash` asks [`untracked_paths_base_tracks`] as well (plan D121).
///
/// # Errors
/// [`IsolateError::Git`] when the status walk fails.
pub fn is_dirty(path: &Path) -> Result<bool, IsolateError> {
    let repo = open(path)?;
    repo.is_dirty().map_err(|err| {
        IsolateError::Git(format!("cannot read status of {}: {err}", path.display()))
    })
}

/// MOD-133 M3 D3 step 4: whether the tree at `path` is mid-merge, its git directory holding
/// `MERGE_HEAD` (a `git merge` killed before it committed or aborted).
///
/// # Errors
/// [`IsolateError::Git`] when the repository cannot be opened.
pub fn merge_in_progress(path: &Path) -> Result<bool, IsolateError> {
    Ok(open(path)?.git_dir().join("MERGE_HEAD").exists())
}

/// Whether the working tree holds any untracked, not-ignored file — the half of `git status` that
/// [`is_dirty`] leaves out on purpose.
///
/// `Repository::is_dirty` runs its status walk with `dirwalk_options = None`
/// (`gix-0.87.1/src/status/mod.rs:196-198`), so a tree whose only change is a brand-new file reads
/// as clean. That is right for D24 and wrong for D27: `worktree remove --force --force` deletes an
/// untracked file for good (ANA-2 `:2065`, risk 2), so the removal guard asks this question too.
/// An ignored file is not counted — it is build output, and the ignore rules say so.
///
/// # Errors
/// [`IsolateError::Git`] when the status walk cannot be configured or fails part-way.
pub fn has_untracked_files(path: &Path) -> Result<bool, IsolateError> {
    let fail = |err: &dyn std::fmt::Display| {
        IsolateError::Git(format!(
            "cannot read untracked files of {}: {err}",
            path.display()
        ))
    };
    let repo = open(path)?;
    let items = repo
        .status(gix::progress::Discard)
        .map_err(|err| fail(&err))?
        // Explicit, so a `status.showUntrackedFiles=no` in the user's config cannot hide one.
        .untracked_files(gix::status::UntrackedFiles::Collapsed)
        .index_worktree_rewrites(None)
        .index_worktree_submodules(None)
        .into_index_worktree_iter(Vec::new())
        .map_err(|err| fail(&err))?;
    for item in items {
        if let gix::status::index_worktree::Item::DirectoryContents { entry, .. } =
            item.map_err(|err| fail(&err))?
            && entry.status == gix::dir::entry::Status::Untracked
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every untracked, not-ignored file in `path`'s working tree that `reset --hard <base>` would
/// overwrite or delete, as repo-relative paths in walk order (plan D121).
///
/// [`is_dirty`] leaves untracked files out, and most of them survive a reset. One whose path
/// `base`'s tree tracks does not: `git reset --hard` writes the tracked blob over it without a
/// word. So does one below a path `base` tracks as a file, because the directory holding it is
/// replaced. Each untracked file (the walk is not collapsed, so a new directory yields its files)
/// is looked up in `base`'s tree; a path `base` does not track is not reported.
///
/// # Errors
/// [`IsolateError::Git`] when `base` is not a commit of the repository, or the status walk or a
/// tree lookup fails.
pub fn untracked_paths_base_tracks(path: &Path, base: &str) -> Result<Vec<String>, IsolateError> {
    let fail = |err: &dyn std::fmt::Display| {
        IsolateError::Git(format!(
            "cannot read untracked files of {}: {err}",
            path.display()
        ))
    };
    let repo = open(path)?;
    let tree = repo
        .find_commit(parse_oid(base)?)
        .map_err(|err| IsolateError::Git(format!("cannot find commit {base}: {err}")))?
        .tree()
        .map_err(|err| IsolateError::Git(format!("cannot read the tree of {base}: {err}")))?;
    let items = repo
        .status(gix::progress::Discard)
        .map_err(|err| fail(&err))?
        // Every file, not one entry per new directory: the lookup below is per path.
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_rewrites(None)
        .index_worktree_submodules(None)
        .into_index_worktree_iter(Vec::new())
        .map_err(|err| fail(&err))?;
    let mut found = Vec::new();
    for item in items {
        let gix::status::index_worktree::Item::DirectoryContents { entry, .. } =
            item.map_err(|err| fail(&err))?
        else {
            continue;
        };
        if entry.status != gix::dir::entry::Status::Untracked {
            continue;
        }
        let parts: Vec<&[u8]> = entry.rela_path.split(|byte| *byte == b'/').collect();
        // The full path tracked as anything, or a leading directory tracked as a file.
        for depth in 1..=parts.len() {
            let Some(tracked) = tree
                .lookup_entry(parts[..depth].iter().copied())
                .map_err(|err| fail(&err))?
            else {
                break;
            };
            if depth == parts.len() || !tracked.mode().is_tree() {
                found.push(entry.rela_path.to_string());
                break;
            }
        }
    }
    Ok(found)
}

/// Whether the repository declares any submodule
/// (`gix-0.87.1/src/repository/submodule.rs:93`).
///
/// The `worktree` mode refuses one: `git worktree add` checks out the gitlink and leaves the
/// submodule uninitialised, which is a tree the agent cannot build in.
///
/// # Errors
/// [`IsolateError::Git`] when `.gitmodules` exists and cannot be parsed.
pub fn has_submodules(path: &Path) -> Result<bool, IsolateError> {
    let repo = open(path)?;
    let modules = repo.submodules().map_err(|err| {
        IsolateError::Git(format!(
            "cannot read the submodules of {}: {err}",
            path.display()
        ))
    })?;
    Ok(modules.is_some_and(|mut names| names.next().is_some()))
}
