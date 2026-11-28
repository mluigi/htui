//! Reconcile of a winner into the primary.
#![cfg(test)]

use super::*;

/// D25: the winner is merged into the primary tree with `--no-ff`, and the merge commit is
/// what the step's `after_hash` becomes (ANA-2 `:987-988`).
#[tokio::test]
async fn reconcile_merges_the_winner_no_ff_and_updates_the_primary_tree() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core, core_path, head, after, step, rows) = stepped(dir.path()).await;

    let commits = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the winner reconciles");

    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].repo_id, core);
    assert_eq!(commits[0].before_hash, head);
    let merge = commits[0]
        .after_hash
        .clone()
        .expect("the merge commit is the new after_hash");
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        merge
    );
    assert_eq!(
        crate::isolate::git::head_parents(&core_path).expect("the parents read"),
        vec![head, after],
        "--no-ff made a two-parent commit"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the merged file reads"),
        "the step's work\n",
        "the primary working tree carries the step's work"
    );
}

/// A step that committed nothing has nothing to merge, and `reconcile` must not invent a
/// commit for it.
#[tokio::test]
async fn reconcile_is_the_identity_for_a_no_commit_step() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let rows = rows(&prepared);
    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");

    let commits = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the identity reconciles");
    assert_eq!(commits[0].after_hash, None);
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the primary tree was not touched"
    );
}

/// ANA-2 `:978-979`: a dirty primary tree is refused by name, and the run is parked with it.
#[tokio::test]
async fn reconcile_refuses_a_dirty_primary() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _core, core_path, head, _after, step, rows) = stepped(dir.path()).await;
    std::fs::write(core_path.join("f"), "the maintainer is mid-edit\n")
        .expect("the primary is dirtied");

    let err = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect_err("a dirty primary is refused");
    assert_eq!(err.to_string(), "isolation refused: dirty_primary_tree");
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "and nothing was merged"
    );
}

/// Plan D136 (review H4): the primary moved *ahead* of the step's base — another run merged,
/// or the maintainer committed — so the base is an ancestor of `HEAD` and the step is merged
/// on top of it rather than refused. The merge's parents are the moved `HEAD` and the tip.
#[tokio::test]
async fn reconcile_merges_on_top_of_a_primary_that_moved_ahead() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _core, core_path, head, after, step, rows) = stepped(dir.path()).await;
    let moved = commit_file(&core_path, "h", "somebody else\n", "the primary moves");

    let commits = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("a primary ahead of the base is merged into");
    let merge = crate::isolate::git::head(&core_path).expect("the checkout has a HEAD");
    assert_eq!(commits[0].before_hash, head, "the row's base is unchanged");
    assert_eq!(commits[0].after_hash.as_deref(), Some(&*merge));
    assert_eq!(
        crate::isolate::git::head_parents(&core_path).expect("the parents read"),
        vec![moved, after],
        "merged on top of the moved HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("h")).expect("the file reads"),
        "somebody else\n",
        "the commit it moved to survives"
    );
}

/// Blueprint H-3: the crash between `git merge` and `record_commits` leaves the primary at a
/// merge commit the row does not know about; a re-run reads its parents and reports it rather
/// than refusing `primary_moved`.
#[tokio::test]
async fn reconcile_after_a_crash_between_merge_and_the_row_is_idempotent() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _core, core_path, _head, _after, step, rows) = stepped(dir.path()).await;

    let first = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the winner reconciles");
    let second = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the second reconcile reads the merge it already made");

    assert_eq!(first[0].after_hash, second[0].after_hash);
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        second[0]
            .after_hash
            .clone()
            .expect("the merge commit is reported"),
        "nothing was merged a second time"
    );
}

/// Plan OQ-5: a copy has its own object database, so the step's range is written into the
/// primary's before the merge can resolve the hash at all.
#[tokio::test]
async fn copy_reconcile_copies_the_range_then_merges() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Copy, None)
        .await
        .expect("the copy mode prepares");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    let after = commit_file(&copy, "g", "the step's work\n", "the step commits");
    let rows = rows(&prepared);
    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    assert!(
        !crate::isolate::git::testkit::has_object(&core_path, &after),
        "the source has never seen the copy's commit"
    );

    let commits = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the copy reconciles");

    assert!(
        crate::isolate::git::testkit::has_object(&core_path, &after),
        "the range was copied into the primary's object database"
    );
    let merge = commits[0]
        .after_hash
        .clone()
        .expect("the merge commit is the new after_hash");
    assert_eq!(
        crate::isolate::git::head_parents(&core_path).expect("the parents read"),
        vec![head, after]
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        merge
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the merged file reads"),
        "the step's work\n"
    );
}
