//! The `refs` topic of `git`.

use super::*;

/// Creates `refs/heads/<name>` at `target`, refusing to move an existing one
/// (`gix-0.87.1/src/repository/reference.rs:79`, `PreviousValue::MustNotExist`).
///
/// D26's label for `shared_serialized` and A-2's for `copy`. Called through [`with_retry`],
/// because the ref store takes a `.lock` file and `gix` acquires it with `Fail::Immediately`.
///
/// # Errors
/// [`IsolateError::Git`] when the name is invalid, the target is not a hash, or the reference
/// already exists.
pub fn create_branch(path: &Path, name: &str, target: &str) -> Result<(), IsolateError> {
    let repo = open(path)?;
    let id = parse_oid(target)?;
    repo.reference(
        format!("refs/heads/{name}"),
        id,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "htui: label",
    )
    .map(|_| ())
    .map_err(|err| IsolateError::Git(format!("cannot create refs/heads/{name}: {err}")))
}

/// MOD-133 M3 D1, D3: moves `refs/heads/<name>` from `from` to `to` by compare-and-swap
/// (`PreviousValue::MustExistAndMatch`): a branch that is absent, or no longer at `from`, is
/// refused and left where it is. Called through [`with_retry`], as [`create_branch`] is.
///
/// # Errors
/// [`IsolateError::Git`] when a hash is not a hash, the repository cannot be opened, or the
/// compare-and-swap fails.
pub fn move_branch(path: &Path, name: &str, from: &str, to: &str) -> Result<(), IsolateError> {
    let (from, to) = (parse_oid(from)?, parse_oid(to)?);
    let repo = open(path)?;
    repo.reference(
        format!("refs/heads/{name}"),
        to,
        gix::refs::transaction::PreviousValue::MustExistAndMatch(gix::refs::Target::Object(from)),
        "htui: run branch",
    )
    .map(|_| ())
    .map_err(|err| IsolateError::Git(format!("cannot move refs/heads/{name} from {from}: {err}")))
}

/// MOD-133 M3 D1: where `full_ref` (`refs/heads/<name>`) is checked out: `main` itself when its
/// `HEAD` names it, else the base of the first linked worktree whose `HEAD` file names it, else
/// `None`. A tree mid-rebase or mid-bisect of the branch holds it too, its `HEAD` detached
/// (`busy_with`). A run branch checked out anywhere must not be moved by `update-ref` (probe
/// C12): that tree's index and files would be left behind its `HEAD`.
///
/// # Errors
/// [`IsolateError::Git`] when the repository cannot be opened, its `HEAD` read, or its
/// `worktrees/` directory listed.
pub fn checked_out_at(main: &Path, full_ref: &str) -> Result<Option<PathBuf>, IsolateError> {
    let repo = open(main)?;
    let head = repo.head_name().map_err(|err| {
        IsolateError::Git(format!("cannot read HEAD of {}: {err}", main.display()))
    })?;
    if head.is_some_and(|name| name.as_bstr() == full_ref) || busy_with(repo.git_dir(), full_ref) {
        return Ok(Some(main.to_path_buf()));
    }
    let proxies = repo.worktrees().map_err(|err| {
        IsolateError::Git(format!(
            "cannot list the worktrees of {}: {err}",
            main.display()
        ))
    })?;
    for proxy in proxies {
        // A worktree's `HEAD` is a file in its administrative entry: `ref: <name>` when it is on
        // a branch, a hash when detached. An entry whose file cannot be read checks nothing out.
        let on_branch = std::fs::read_to_string(proxy.git_dir().join("HEAD"))
            .is_ok_and(|text| text.trim().strip_prefix("ref:").map(str::trim) == Some(full_ref));
        if on_branch || busy_with(proxy.git_dir(), full_ref) {
            let base = proxy
                .base()
                .unwrap_or_else(|_| proxy.git_dir().to_path_buf());
            return Ok(Some(canonical(&base)));
        }
    }
    Ok(None)
}

/// Whether the worktree whose administrative directory is `admin` holds `full_ref` while its
/// `HEAD` is detached, as git's own `is_worktree_being_rebased` and `is_worktree_being_bisected`
/// (`worktree.c`) read it: `rebase-merge/head-name` or `rebase-apply/head-name` names the full
/// ref being rebased, `BISECT_START` the short name of the branch being bisected. A file that
/// cannot be read names nothing.
pub(super) fn busy_with(admin: &Path, full_ref: &str) -> bool {
    let read = |path: PathBuf| std::fs::read_to_string(path).ok();
    let rebased = ["rebase-merge", "rebase-apply"]
        .into_iter()
        .filter_map(|state| read(admin.join(state).join("head-name")))
        .any(|text| text.trim() == full_ref);
    rebased
        || read(admin.join("BISECT_START")).is_some_and(|text| {
            full_ref
                .strip_prefix("refs/heads/")
                .is_some_and(|name| text.trim() == name)
        })
}

/// What `refs/heads/<name>` points at, or `None` when it does not exist
/// (`gix-0.87.1/src/repository/reference.rs:323`).
///
/// D38 reads this to decide whether a tree already prepared for this step can be reused, and D25
/// reads it to find the winner's tip after the worktree itself was removed at capture.
///
/// # Errors
/// [`IsolateError::Git`] when the ref store cannot be read or the reference does not peel.
pub fn branch_target(path: &Path, name: &str) -> Result<Option<String>, IsolateError> {
    ref_target(path, &format!("refs/heads/{name}"))
}

/// MOD-132: what the full ref `full_ref` points at, peeled, or `None` when it does not exist:
/// [`branch_target`] for any ref, collect's temp ref (`refs/htui-collect/…`) among them.
///
/// # Errors
/// [`IsolateError::Git`] when the ref store cannot be read or the reference does not peel.
pub fn ref_target(path: &Path, full_ref: &str) -> Result<Option<String>, IsolateError> {
    let repo = open(path)?;
    let Some(mut reference) = repo
        .try_find_reference(full_ref)
        .map_err(|err| IsolateError::Git(format!("cannot look up {full_ref}: {err}")))?
    else {
        return Ok(None);
    };
    let id = reference
        .peel_to_id()
        .map_err(|err| IsolateError::Git(format!("cannot peel {full_ref}: {err}")))?;
    Ok(Some(id.detach().to_hex().to_string()))
}

/// MOD-132 plan P6: creates the full ref `full_ref` at `target`, refusing one that exists
/// (`PreviousValue::MustNotExist`): [`create_branch`] for any ref, collect's temp ref among
/// them. Called through [`with_retry`], as [`create_branch`] is.
///
/// # Errors
/// [`IsolateError::Git`] when the name is invalid, the target is not a hash, or the reference
/// already exists.
pub fn create_ref(path: &Path, full_ref: &str, target: &str) -> Result<(), IsolateError> {
    let id = parse_oid(target)?;
    let repo = open(path)?;
    repo.reference(
        full_ref,
        id,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "htui: collect",
    )
    .map(|_| ())
    .map_err(|err| {
        IsolateError::Git(format!(
            "cannot create {full_ref} in {}: {err}",
            path.display()
        ))
    })
}

/// MOD-132 plan P6: deletes the full ref `full_ref`: `true` when it was there, `false` when it
/// was already absent. The delete is a compare-and-swap on the target just read, so a ref
/// moved in between is refused rather than deleted. Called through [`with_retry`].
///
/// # Errors
/// [`IsolateError::Git`] when the ref store cannot be read or the delete fails.
pub fn delete_ref(path: &Path, full_ref: &str) -> Result<bool, IsolateError> {
    let repo = open(path)?;
    let Some(reference) = repo
        .try_find_reference(full_ref)
        .map_err(|err| IsolateError::Git(format!("cannot look up {full_ref}: {err}")))?
    else {
        return Ok(false);
    };
    reference.delete().map_err(|err| {
        IsolateError::Git(format!(
            "cannot delete {full_ref} in {}: {err}",
            path.display()
        ))
    })?;
    Ok(true)
}

/// The `<s>` of every `refs/heads/htui/<s>` label whose target lies on the first-parent line of
/// `base..head` — followed from `head` while not reachable from `base` — in name order (MOD-125
/// M3 D5a).
///
/// `reacquire`'s second check: a `shared_serialized` checkout carrying another step's label above
/// the stopped step's base was walked by that step while this one was stopped. A label at `base`
/// itself is not on the range, so the previous step's own label never counts. A label on a
/// merge's second parent does not count either: integrate's pre-merge takes each part tip in
/// that way, labelled by its part, and a walk's capture labels its first-parent line. Nor does a
/// `worktree` step's branch point that nothing moved (`unmoved_branch_point`, MOD-125 M3 F1):
/// `worktree add -b` makes `htui/<W>` at the checkout's `HEAD` whoever's work that is. A `gix`
/// read: the walk hides `base`, as [`is_ancestor`]'s does, and the label set is read once.
///
/// # Errors
/// [`IsolateError::Git`] when a hash is not a hash, the repository cannot be opened, the walk
/// cannot read a commit, or a label cannot be read or peeled.
pub fn labels_between(path: &Path, base: &str, head: &str) -> Result<Vec<String>, IsolateError> {
    let (hidden, tip) = (parse_oid(base)?, parse_oid(head)?);
    if hidden == tip {
        return Ok(Vec::new());
    }
    let repo = open(path)?;
    let fail =
        |err: &dyn std::fmt::Display| IsolateError::Git(format!("cannot walk from {head}: {err}"));
    let mut walk = repo.rev_walk([tip]);
    // A base this repository does not hold is not hidden (`ancestor_walk`'s own check first);
    // `reacquire` refuses such a row on its first check anyway.
    if has_commit_in(&repo, base)? {
        walk = walk.with_hidden([hidden]);
    }
    let mut reachable = BTreeSet::new();
    for info in walk.all().map_err(|err| fail(&err))? {
        reachable.insert(info.map_err(|err| fail(&err))?.id);
    }
    // Only the first-parent line of the range counts: a merge's second parent (a part tip
    // integrate's pre-merge took in, labelled by that part) is merged-in work, not a walk.
    let mut range = BTreeSet::new();
    let mut at = Some(tip);
    while let Some(id) = at.filter(|id| reachable.contains(id)) {
        range.insert(id);
        at = repo
            .find_commit(id)
            .map_err(|err| IsolateError::Git(format!("cannot find commit {id}: {err}")))?
            .parent_ids()
            .next()
            .map(gix::Id::detach);
    }

    let refs = repo.references().map_err(|err| {
        IsolateError::Git(format!("cannot read the refs of {}: {err}", path.display()))
    })?;
    let branches = refs.local_branches().map_err(|err| {
        IsolateError::Git(format!(
            "cannot list the branches of {}: {err}",
            path.display()
        ))
    })?;
    let mut labels = Vec::new();
    for branch in branches {
        let mut branch = branch.map_err(|err| {
            IsolateError::Git(format!("cannot read a branch of {}: {err}", path.display()))
        })?;
        let name = branch.name().as_bstr().to_string();
        let Some(step) = name.strip_prefix("refs/heads/htui/") else {
            continue;
        };
        let step = step.to_owned();
        let target = branch
            .peel_to_id()
            .map_err(|err| IsolateError::Git(format!("cannot peel {name}: {err}")))?
            .detach();
        if range.contains(&target) && !unmoved_branch_point(&branch, target)? {
            labels.push(step);
        }
    }
    labels.sort();
    Ok(labels)
}

/// Whether `branch`, pointing at `target`, is a `worktree` step's branch point nothing moved
/// (MOD-125 M3 F1): its newest reflog line is the `branch: Created from` one `worktree add -b`
/// wrote, and it still points where that line put it. Such a branch is made at the checkout's
/// `HEAD` and kept after a tree that committed nothing is removed, so it marks where that step
/// started, not a walk of the checkout. A branch with no reflog, or one `htui`'s own label writer
/// made ([`create_branch`], `htui: label`), is not one.
pub(super) fn unmoved_branch_point(
    branch: &gix::Reference<'_>,
    target: gix::ObjectId,
) -> Result<bool, IsolateError> {
    let name = branch.name().as_bstr().to_string();
    let fail = |err: &dyn std::fmt::Display| {
        IsolateError::Git(format!("cannot read the reflog of {name}: {err}"))
    };
    let mut log = branch.log_iter();
    let Some(mut newest_first) = log.rev().map_err(|err| fail(&err))? else {
        return Ok(false);
    };
    let Some(newest) = newest_first.next() else {
        return Ok(false);
    };
    let newest = newest.map_err(|err| fail(&err))?;
    Ok(newest.new_oid == target && newest.message.starts_with(b"branch: Created from"))
}
