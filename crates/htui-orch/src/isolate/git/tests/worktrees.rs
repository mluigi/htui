//! The `worktrees` topic of `tests`.
#![cfg(test)]

use super::*;

/// D23's post-conditions, checked by both oracles: `gix`'s `worktrees()` and the very binary
/// that wrote the entry.
#[tokio::test]
async fn add_worktree_is_listed_by_gix_and_by_git() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);

    let run = htui_core::model::RunId::new();
    let step = htui_core::model::StepId::new();
    let tree = dir.path().join("trees").join("core");
    git.add_worktree(&repo, &tree, step, run, &before)
        .await
        .expect("the worktree is added");

    let entry = super::super::worktree_by_path(&repo, &tree)
        .expect("the read succeeds")
        .expect("gix lists the entry");
    assert!(entry.locked, "--lock wrote the locked file");
    assert_eq!(
        entry.lock_reason.as_deref(),
        Some(&*format!("htui run {run}"))
    );
    assert_eq!(
        super::super::head(&tree).expect("the tree has a HEAD"),
        before
    );
    assert_eq!(
        super::super::branch_target(&repo, &format!("htui/{step}")).expect("the read succeeds"),
        Some(before.clone()),
        "-b created the branch at the start point"
    );

    let listed = super::super::testkit::worktree_list(&git, &repo).await;
    let ours = listed
        .iter()
        .find(|entry| entry.path == tree)
        .expect("git worktree list names the tree it made");
    assert_eq!(ours.head.as_deref(), Some(&*before));
    assert_eq!(
        ours.branch.as_deref(),
        Some(&*format!("refs/heads/htui/{step}"))
    );
    assert_eq!(ours.locked.as_deref(), Some(&*format!("htui run {run}")));

    // D23's own failure mode, unreachable in production because of D38's reuse.
    let again = dir.path().join("trees").join("core-again");
    let err = git
        .add_worktree(&repo, &again, step, run, &before)
        .await
        .expect_err("the branch already exists");
    assert_eq!(
        err.to_string(),
        format!("git: git worktree add: fatal: a branch named 'htui/{step}' already exists")
    );
}

/// MOD-133 M3 D3: the landing tree is added detached at `at` and locked; no branch is made
/// and none is checked out there.
#[tokio::test]
async fn add_detached_worktree_holds_its_post_condition() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let first = repo_with_one_commit(&repo);
    let second = commit_file(&repo, "g", "second\n", "two");
    let run = htui_core::model::RunId::new();
    let tree = dir.path().join("landing").join("core");

    git.add_detached_worktree(&repo, &tree, run, &first)
        .await
        .expect("the landing tree is added");
    assert_eq!(
        super::super::head(&tree).expect("the tree has a HEAD"),
        first
    );
    assert_eq!(
        super::super::head(&repo).expect("HEAD reads"),
        second,
        "the primary stays"
    );
    let entry = super::super::worktree_by_path(&repo, &tree)
        .expect("the read succeeds")
        .expect("gix lists the entry");
    assert!(entry.locked);
    assert_eq!(
        entry.lock_reason.as_deref(),
        Some(&*format!("htui run {run}"))
    );
    let listed = super::super::testkit::worktree_list(&git, &repo).await;
    let ours = listed
        .iter()
        .find(|entry| entry.path == super::super::canonical(&tree))
        .expect("git worktree list names the tree it made");
    assert_eq!(ours.head.as_deref(), Some(&*first));
    assert_eq!(ours.branch, None, "detached");
}

/// MOD-133 M3 D1: `checked_out_at` names the primary when its `HEAD` is on the branch, the
/// linked worktree whose `HEAD` is, and nothing for a branch no tree holds.
#[tokio::test]
async fn checked_out_at_names_the_primary_a_linked_worktree_or_none() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let first = repo_with_one_commit(&repo);
    let primary = super::super::open(&repo)
        .expect("the repository opens")
        .head_name()
        .expect("HEAD reads")
        .expect("the primary is on a branch")
        .as_bstr()
        .to_string();
    assert_eq!(
        super::super::checked_out_at(&repo, &primary).expect("the read succeeds"),
        Some(repo.clone())
    );

    let step = htui_core::model::StepId::new();
    let tree = dir.path().join("linked");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &first)
        .await
        .expect("the worktree is added");
    assert_eq!(
        super::super::checked_out_at(&repo, &format!("refs/heads/htui/{step}"))
            .expect("the read succeeds"),
        Some(super::super::canonical(&tree))
    );

    super::super::create_branch(&repo, "free", &first).expect("the branch is written");
    assert_eq!(
        super::super::checked_out_at(&repo, "refs/heads/free").expect("the read succeeds"),
        None
    );
}

/// MOD-133 M3 D1, D3: a branch being rebased is checked out even though `HEAD` is detached,
/// as git's own `is_worktree_being_rebased` reads it: `rebase-merge/head-name` in the primary,
/// `rebase-apply/head-name` in a linked worktree; `BISECT_START` names a branch being
/// bisected.
#[tokio::test]
async fn checked_out_at_reads_a_rebase_or_bisect_in_progress() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let first = repo_with_one_commit(&repo);
    for name in ["merged", "applied", "bisected"] {
        super::super::create_branch(&repo, name, &first).expect("the branch is written");
    }
    let admin = super::super::open(&repo)
        .expect("the repository opens")
        .git_dir()
        .to_path_buf();
    std::fs::create_dir(admin.join("rebase-merge")).expect("the rebase state is made");
    std::fs::write(
        admin.join("rebase-merge").join("head-name"),
        "refs/heads/merged\n",
    )
    .expect("the rebased branch is named");
    assert_eq!(
        super::super::checked_out_at(&repo, "refs/heads/merged").expect("the read succeeds"),
        Some(repo.clone())
    );

    let tree = dir.path().join("linked");
    git.add_detached_worktree(&repo, &tree, htui_core::model::RunId::new(), &first)
        .await
        .expect("the worktree is added");
    let linked = super::super::open(&tree)
        .expect("the linked tree opens")
        .git_dir()
        .to_path_buf();
    std::fs::create_dir(linked.join("rebase-apply")).expect("the rebase state is made");
    std::fs::write(
        linked.join("rebase-apply").join("head-name"),
        "refs/heads/applied\n",
    )
    .expect("the rebased branch is named");
    assert_eq!(
        super::super::checked_out_at(&repo, "refs/heads/applied").expect("the read succeeds"),
        Some(super::super::canonical(&tree))
    );

    std::fs::write(linked.join("BISECT_START"), "bisected\n").expect("the bisect is started");
    assert_eq!(
        super::super::checked_out_at(&repo, "refs/heads/bisected").expect("the read succeeds"),
        Some(super::super::canonical(&tree))
    );
    assert_eq!(
        super::super::checked_out_at(&repo, "refs/heads/elsewhere").expect("the read succeeds"),
        None
    );
}

/// MOD-133 M3 D3 step 9: the compare-and-swap moves a branch only from where it is; a stale
/// `from` is a `Git` error that leaves the branch alone, and an absent branch is refused, not
/// created.
#[test]
fn move_branch_is_a_compare_and_swap() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let first = repo_with_one_commit(dir.path());
    let second = commit_file(dir.path(), "g", "second\n", "two");
    let third = commit_file(dir.path(), "h", "third\n", "three");
    super::super::create_branch(dir.path(), "run", &first).expect("the branch is written");

    let err = super::super::move_branch(dir.path(), "run", &second, &third)
        .expect_err("a stale `from` is refused");
    assert!(matches!(&err, IsolateError::Git(_)), "{err}");
    assert_eq!(
        super::super::branch_target(dir.path(), "run").expect("the read succeeds"),
        Some(first.clone()),
        "the branch did not move"
    );

    let err = super::super::move_branch(dir.path(), "absent", &first, &third)
        .expect_err("an absent branch is refused");
    assert!(matches!(&err, IsolateError::Git(_)), "{err}");
    assert_eq!(
        super::super::branch_target(dir.path(), "absent").expect("the read succeeds"),
        None,
        "and not created"
    );

    super::super::move_branch(dir.path(), "run", &first, &third)
        .expect("a current `from` moves it");
    assert_eq!(
        super::super::branch_target(dir.path(), "run").expect("the read succeeds"),
        Some(third)
    );
}

/// D23's remove: two `--force`es clear a locked *and* dirty tree, and a directory that is
/// already gone — the crash-recovery case — is not an error either.
#[tokio::test]
async fn remove_clears_a_locked_dirty_worktree_and_a_vanished_one() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let run = htui_core::model::RunId::new();

    let dirty = dir.path().join("dirty");
    git.add_worktree(&repo, &dirty, htui_core::model::StepId::new(), run, &before)
        .await
        .expect("the worktree is added");
    std::fs::write(dirty.join("f"), "edited by the agent\n").expect("the file is written");
    git.remove_worktree(&repo, &dirty)
        .await
        .expect("locked and dirty is still removable with two forces");
    assert!(!dirty.exists(), "the directory is gone");
    assert_eq!(
        super::super::worktree_by_path(&repo, &dirty).expect("the read succeeds"),
        None,
        "and so is the administrative entry"
    );

    let vanished = dir.path().join("vanished");
    git.add_worktree(
        &repo,
        &vanished,
        htui_core::model::StepId::new(),
        run,
        &before,
    )
    .await
    .expect("the worktree is added");
    std::fs::remove_dir_all(&vanished).expect("the directory is deleted behind git's back");
    git.remove_worktree(&repo, &vanished)
        .await
        .expect("a vanished tree removes cleanly");

    git.remove_worktree(&repo, &dir.path().join("never-existed"))
        .await
        .expect("`is not a working tree` reads as already removed");
}

/// D46: an entry that outlives its directory is **reported**, never pruned.
#[tokio::test]
async fn a_stale_entry_that_survives_remove_is_reported_and_never_pruned() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    let root = dir.path().join("trees");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let run = htui_core::model::RunId::new();

    let removed = root.join("removed");
    let stale = root.join("stale");
    for tree in [&removed, &stale] {
        git.add_worktree(&repo, tree, htui_core::model::StepId::new(), run, &before)
            .await
            .expect("the worktree is added");
    }
    git.remove_worktree(&repo, &removed)
        .await
        .expect("the first is removed properly");
    std::fs::remove_dir_all(&stale).expect("the second's directory disappears");

    let surviving = super::super::worktrees_under(&repo, &root).expect("the read succeeds");
    assert_eq!(
        surviving,
        vec![super::super::canonical(&stale)],
        "exactly the entry whose directory went away, which is what cleanup reports"
    );
    assert!(
        super::super::testkit::worktree_list(&git, &repo)
            .await
            .iter()
            .any(|entry| entry.path == stale),
        "git itself still lists it: nothing pruned it"
    );
}

/// D47: the fifth verb, replacing the hand-composed `gix` checkout.
#[tokio::test]
async fn reset_hard_restores_a_deleted_and_a_modified_tracked_file() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    repo_with_one_commit(&repo);
    let target = commit_file(&repo, "g", "second\n", "two");

    std::fs::remove_file(repo.join("f")).expect("a tracked file is deleted");
    std::fs::write(repo.join("g"), "mangled\n").expect("another is modified");
    std::fs::write(repo.join("untracked"), "kept\n").expect("an untracked file is written");
    assert!(super::super::is_dirty(&repo).expect("status reads"));

    git.reset_hard(&repo, &target)
        .await
        .expect("the reset succeeds");
    assert_eq!(super::super::head(&repo).expect("HEAD reads"), target);
    assert!(
        !super::super::is_dirty(&repo).expect("status reads"),
        "the tree is clean again"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("g")).expect("g is back"),
        "second\n"
    );
    assert!(repo.join("f").exists(), "the deleted file is restored");
    assert!(
        repo.join("untracked").exists(),
        "reset --hard never removes an untracked file, which is why D24 ignores them"
    );
}

/// D25's happy path: always `--no-ff`, always two parents, always the `htui` identity.
#[tokio::test]
async fn merge_no_ff_of_a_descendant_makes_a_two_parent_commit() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let step = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &before)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "written", "by the agent\n", "the step's work");

    let merged = git
        .merge_no_ff(&repo, step, &before, &after)
        .await
        .expect("a descendant merges");
    assert_eq!(
        super::super::head(&repo).expect("HEAD reads"),
        merged.commit
    );
    assert_eq!(
        super::super::head_parents(&repo).expect("the parents read"),
        vec![before, after],
        "--no-ff makes a merge commit even of a descendant (ANA-2 :980)"
    );
    assert!(
        repo.join("written").exists(),
        "the merge updated the primary working tree"
    );
    assert!(
        !repo.join(".git").join("MERGE_HEAD").exists(),
        "and concluded it"
    );
    assert!(!super::super::is_dirty(&repo).expect("status reads"));
}

/// MOD-139 M3 D3: the detached merge under any message — a pre-merge's subject names the part
/// step it merged, and the post-condition is D25's two parents.
#[tokio::test]
async fn merge_no_ff_as_writes_the_given_message() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let part = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, part, htui_core::model::RunId::new(), &before)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "written", "by the part\n", "the part's work");

    let attempt = git
        .merge_no_ff_as(
            &repo,
            &super::super::premerge_message(part),
            &before,
            &after,
        )
        .await
        .expect("a descendant merges");
    let MergeAttempt::Merged(merged) = attempt else {
        panic!("a descendant never conflicts: {attempt:?}");
    };
    assert_eq!(
        super::super::head(&repo).expect("HEAD reads"),
        merged.commit
    );
    assert_eq!(
        super::super::head_parents(&repo).expect("the parents read"),
        vec![before, after],
        "--no-ff, two parents [HEAD, after]"
    );
    let repository = super::super::open(&repo).expect("the repository opens");
    let commit = repository.head_commit().expect("HEAD has a commit");
    assert_eq!(
        super::super::subject(commit.message_raw_sloppy()),
        format!("htui: premerge {part}").as_bytes(),
        "the subject is the message handed in, not D25's reconcile subject"
    );
    assert!(!repo.join(".git").join("MERGE_HEAD").exists());
    assert!(!super::super::is_dirty(&repo).expect("status reads"));
}

/// MOD-139 M3 D3: a conflict is an answer, not an error — its paths, after `--abort` put the
/// tree back where it was.
#[tokio::test]
async fn merge_no_ff_as_reports_conflicted_paths_and_aborts() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let base = repo_with_one_commit(&repo);
    let part = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, part, htui_core::model::RunId::new(), &base)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "f", "the part's line\n", "the part's work");
    let before = commit_file(&repo, "f", "another part's line\n", "meanwhile");

    let attempt = git
        .merge_no_ff_as(
            &repo,
            &super::super::premerge_message(part),
            &before,
            &after,
        )
        .await
        .expect("a conflict is not an error");
    assert_eq!(attempt, MergeAttempt::Conflicted(vec!["f".to_owned()]));
    assert!(
        !repo.join(".git").join("MERGE_HEAD").exists(),
        "--abort ran before the answer"
    );
    assert_eq!(super::super::head(&repo).expect("HEAD reads"), before);
    assert!(
        !super::super::is_dirty(&repo).expect("status reads"),
        "and clean"
    );
}

/// MOD-139 M3 D3: `merge_no_ff` keeps reconcile's refusal byte for byte, now built from the
/// paths `merge_no_ff_as` answers rather than recovered from a string.
#[tokio::test]
async fn merge_no_ff_keeps_its_conflict_refusal() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let base = repo_with_one_commit(&repo);
    let step = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &base)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "f", "the agent's line\n", "the step's work");
    let before = commit_file(&repo, "f", "the human's line\n", "meanwhile");

    let err = git
        .merge_no_ff(&repo, step, &before, &after)
        .await
        .expect_err("the two edits of `f` conflict");
    let IsolateError::Refused(reason) = err else {
        panic!("a conflict is a refusal: {err:?}");
    };
    assert_eq!(reason, super::super::merge_conflict(&["f".to_owned()]));
    assert_eq!(reason, "merge_conflict: f");
    assert_eq!(super::super::head(&repo).expect("HEAD reads"), before);
}

/// D25's conflict branch: the path list, then `--abort`, then the refusal.
#[tokio::test]
async fn a_conflicting_merge_is_refused_with_the_path_and_aborted() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let base = repo_with_one_commit(&repo);
    let step = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &base)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "f", "the agent's line\n", "the step's work");
    let before = commit_file(&repo, "f", "the human's line\n", "meanwhile");

    let err = git
        .merge_no_ff(&repo, step, &before, &after)
        .await
        .expect_err("the two edits of `f` conflict");
    assert_eq!(err.to_string(), "isolation refused: merge_conflict: f");

    assert_eq!(
        super::super::head(&repo).expect("HEAD reads"),
        before,
        "the primary is where it was"
    );
    assert!(
        !super::super::is_dirty(&repo).expect("status reads"),
        "and clean"
    );
    assert!(
        !repo.join(".git").join("MERGE_HEAD").exists(),
        "--abort ran before the refusal"
    );
}

/// The doc of `merge_no_ff` promises every failing path aborts the half-merge. A conflicted-
/// paths read that fails must not skip the abort and leave `MERGE_HEAD` and the stage entries
/// in the user's primary tree; its error surfaces only after the primary is restored.
#[tokio::test]
async fn a_failed_conflict_read_still_aborts_the_merge() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let base = repo_with_one_commit(&repo);
    let step = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &base)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "f", "the agent's line\n", "the step's work");
    let before = commit_file(&repo, "f", "the human's line\n", "meanwhile");

    let err = git
        .merge_no_ff_reading(
            &repo,
            &super::super::reconcile_message(step),
            &before,
            &after,
            |_| Err(IsolateError::Git("the index could not be read".to_owned())),
        )
        .await
        .expect_err("the read failed");
    assert_eq!(err.to_string(), "git: the index could not be read");
    assert!(
        !repo.join(".git").join("MERGE_HEAD").exists(),
        "--abort ran although the read failed"
    );
    assert_eq!(super::super::head(&repo).expect("HEAD reads"), before);
    assert!(
        !super::super::is_dirty(&repo).expect("status reads"),
        "and clean"
    );
}

/// Blueprint H-8: exit 1 is both "conflict" and "`index.lock` held", and only the second is
/// worth sleeping over.
#[tokio::test]
async fn a_held_index_lock_inside_merge_is_aborted_and_retried() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let step = htui_core::model::StepId::new();

    let tree = dir.path().join("tree");
    git.add_worktree(&repo, &tree, step, htui_core::model::RunId::new(), &before)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "written", "by the agent\n", "the step's work");

    // An index `gix` wrote from a tree carries no stat data, so `git` treats every path as
    // possibly modified and reaches for its stash path rather than for the index directly —
    // which produces `fatal: stash failed` instead of the lock wording this case is about.
    // One `reset --hard` gives the primary the fully stat-ed index a real checkout has.
    git.reset_hard(&repo, &before)
        .await
        .expect("the index is refreshed");

    let lock = repo.join(".git").join("index.lock");
    std::fs::write(&lock, "").expect("somebody else holds the index");
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        std::fs::remove_file(&lock).expect("the lock is released");
    });

    let merged =
        super::super::with_retry("merge", || git.merge_no_ff(&repo, step, &before, &after))
            .await
            .expect("a later attempt found the index free");
    releaser.await.expect("the releaser finished");

    assert_eq!(
        super::super::head(&repo).expect("HEAD reads"),
        merged.commit
    );
    assert_eq!(
        super::super::head_parents(&repo).expect("the parents read"),
        vec![before, after]
    );
    assert!(
        !repo.join(".git").join("MERGE_HEAD").exists(),
        "each failed attempt aborted its own half-merge"
    );
}
