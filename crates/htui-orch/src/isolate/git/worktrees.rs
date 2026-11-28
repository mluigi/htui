//! The `worktrees` topic of `git`.

use super::*;

/// The linked worktree of `main` whose base is `path`, or `None`
/// (`gix-0.87.1/src/repository/worktree.rs:46`, `src/worktree/proxy.rs:48-103`).
///
/// Both sides are canonicalised before the comparison (blueprint H-11): `git` writes the base into
/// its `gitdir` file in its own spelling, and a symlinked checkout — `/var` under `/private/var`
/// on a mac, a `TempDir` under a symlinked `TMPDIR` — differs from ours byte for byte otherwise.
///
/// # Errors
/// [`IsolateError::Git`] when the `worktrees/` directory cannot be read.
pub fn worktree_by_path(main: &Path, path: &Path) -> Result<Option<WorktreeEntry>, IsolateError> {
    let wanted = canonical(path);
    Ok(worktree_entries(main)?
        .into_iter()
        .find(|entry| entry.path == wanted))
}

/// Every linked worktree of `main` whose base is under `root`.
///
/// D46's report: cleanup runs `worktree remove` per tree and then reads this. A non-empty answer
/// is named in the cleanup error; `git worktree prune` is never run, because it would also clear
/// the maintainer's own stale entries and cannot be scoped to ours (blueprint F-B).
///
/// # Errors
/// [`IsolateError::Git`] when the `worktrees/` directory cannot be read.
pub fn worktrees_under(main: &Path, root: &Path) -> Result<Vec<PathBuf>, IsolateError> {
    let root = canonical(root);
    Ok(worktree_entries(main)?
        .into_iter()
        .filter(|entry| entry.path.starts_with(&root))
        .map(|entry| entry.path)
        .collect())
}

/// Every linked worktree of `main`, flattened and canonicalised once.
pub(super) fn worktree_entries(main: &Path) -> Result<Vec<WorktreeEntry>, IsolateError> {
    let repo = open(main)?;
    let proxies = repo.worktrees().map_err(|err| {
        IsolateError::Git(format!(
            "cannot list the worktrees of {}: {err}",
            main.display()
        ))
    })?;
    let mut entries = Vec::with_capacity(proxies.len());
    for proxy in proxies {
        // A base that cannot be read belongs to an entry whose `gitdir` file is gone; it is still
        // an entry `git worktree list` shows, so D46's report must not drop it.
        let Ok(base) = proxy.base() else { continue };
        entries.push(WorktreeEntry {
            path: canonical(&base),
            locked: proxy.is_locked(),
            lock_reason: proxy.lock_reason().map(|reason| reason.to_string()),
        });
    }
    Ok(entries)
}

/// The paths of every index entry left at a conflicted stage, sorted and deduplicated
/// (`gix-0.87.1/src/repository/index.rs:25`; `gix-index-0.55.0/src/entry/mod.rs:3-11`).
///
/// D25's conflict branch reads this after `git merge` exits 1 and before `git merge --abort`
/// throws the stage entries away.
///
/// # Errors
/// [`IsolateError::Git`] when the index cannot be opened.
pub fn conflicted_paths(path: &Path) -> Result<Vec<String>, IsolateError> {
    let repo = open(path)?;
    let index = match repo.open_index() {
        Ok(index) => index,
        // A repository whose index file was never written has no conflicts to report.
        Err(gix::worktree::open_index::Error::IndexFile(_)) => return Ok(Vec::new()),
        Err(err) => {
            return Err(IsolateError::Git(format!(
                "cannot open the index of {}: {err}",
                path.display()
            )));
        }
    };
    let mut paths: Vec<String> = index
        .entries()
        .iter()
        .filter(|entry| entry.stage() != gix::index::entry::Stage::Unconflicted)
        .map(|entry| entry.path(&index).to_string())
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Copies every object of `base..tip` that `to` lacks out of `from`'s object database, and reports
/// how many it wrote (plan OQ-5).
///
/// `rev_walk([tip]).with_hidden([base])` (`gix-0.87.1/src/repository/revision.rs:174`) is the
/// range; per commit the commit itself, its tree and every tree and blob reachable from it that
/// `to` does not already have. A `copy` reconcile runs this before `merge_no_ff`, so `<after_hash>`
/// resolves in the primary. Writes take loose-object locks, which is why this too goes through
/// [`with_retry`].
///
/// # Errors
/// [`IsolateError::Git`] when either repository cannot be read or an object cannot be written.
pub fn copy_range(from: &Path, to: &Path, base: &str, tip: &str) -> Result<u32, IsolateError> {
    let source = open(from)?;
    let target = open(to)?;
    let tip_id = parse_oid(tip)?;
    let base_id = parse_oid(base)?;

    let walk = source
        .rev_walk([tip_id])
        .with_hidden([base_id])
        .all()
        .map_err(|err| IsolateError::Git(format!("cannot walk {base}..{tip}: {err}")))?;

    let mut copied = 0;
    for info in walk {
        let info =
            info.map_err(|err| IsolateError::Git(format!("cannot walk {base}..{tip}: {err}")))?;
        let commit = source
            .find_object(info.id)
            .map_err(|err| IsolateError::Git(format!("cannot read commit {}: {err}", info.id)))?
            .into_commit();
        let tree_id = commit
            .tree_id()
            .map_err(|err| IsolateError::Git(format!("commit {} has no tree: {err}", info.id)))?
            .detach();
        copy_tree_objects(&source, &target, tree_id, &mut copied)?;
        copy_object(&source, &target, info.id, &mut copied)?;
    }
    Ok(copied)
}

/// `id` and everything reachable from it, skipping a subtree the target already has.
///
/// A git object store that holds a tree holds everything under it, so a present tree ends the
/// recursion — which is what makes a second `copy_range` of the same range cost one lookup.
pub(super) fn copy_tree_objects(
    source: &gix::Repository,
    target: &gix::Repository,
    id: gix::ObjectId,
    copied: &mut u32,
) -> Result<(), IsolateError> {
    if !copy_object(source, target, id, copied)? {
        return Ok(());
    }
    let tree = source
        .find_object(id)
        .map_err(|err| IsolateError::Git(format!("cannot read tree {id}: {err}")))?
        .into_tree();
    let entries = tree
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| IsolateError::Git(format!("cannot decode tree {id}: {err}")))?;
    for entry in entries {
        let child = entry.oid().to_owned();
        match entry.mode().kind() {
            gix::objs::tree::EntryKind::Tree => {
                copy_tree_objects(source, target, child, copied)?;
            }
            // A gitlink names a commit in *another* repository; the `worktree` mode refuses
            // submodules outright and `copy` copies the directory wholesale, so there is nothing
            // of ours on the other side of one.
            gix::objs::tree::EntryKind::Commit => {}
            _ => {
                copy_object(source, target, child, copied)?;
            }
        }
    }
    Ok(())
}

/// Writes one object into `target` if it is not already there; reports whether it wrote.
pub(super) fn copy_object(
    source: &gix::Repository,
    target: &gix::Repository,
    id: gix::ObjectId,
    copied: &mut u32,
) -> Result<bool, IsolateError> {
    use gix::objs::Write as _;

    if target.has_object(id) {
        return Ok(false);
    }
    let object = source
        .find_object(id)
        .map_err(|err| IsolateError::Git(format!("cannot read object {id}: {err}")))?;
    // The bytes verbatim, not a re-encode: the hash is the contract and a round trip through a
    // decoded type is one more place it could change.
    target
        .objects
        .write_buf(object.kind, &object.data)
        .map_err(|err| IsolateError::Git(format!("cannot write object {id}: {err}")))?;
    *copied += 1;
    Ok(true)
}

/// A hex hash as an [`gix::ObjectId`].
pub(super) fn parse_oid(hex: &str) -> Result<gix::ObjectId, IsolateError> {
    gix::ObjectId::from_hex(hex.as_bytes())
        .map_err(|err| IsolateError::Git(format!("{hex} is not an object id: {err}")))
}

/// `path` resolved through the filesystem, or `path` itself when it does not exist.
///
/// A vanished worktree still has an administrative entry to report, and that entry's base cannot
/// be canonicalised; falling back to the literal path keeps it comparable with the one we asked
/// for, which is how it was spelled when we created it.
pub(super) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Printed byte for byte by every git-backed test on a box with no `git` on `PATH` (plan D40).
///
/// The convention is `htui_store::testkit::SKIP`'s (`crates/htui-store/src/testkit.rs:35`): a
/// missing external is a skip the suite prints and passes, not a failure.
pub const SKIP_GIT: &str = "skipped: git not on PATH";
