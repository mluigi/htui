//! The per-repo admin lock and concurrent prepares.
#![cfg(test)]

use super::*;

/// Every M3 path is what `None` reaches: a no-slot `shared_serialized` prepare still records a
/// dirty checkout at its `HEAD` rather than refusing it, and `local` refuses a slot outright.
#[tokio::test]
async fn a_no_slot_prepare_is_unchanged() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let base = isolator.base(&[core]).await.expect("the base reads");
    let moved = commit_file(&core_path, "g", "second\n", "two");
    std::fs::write(core_path.join("f"), "mid-edit\n").expect("the checkout is dirtied");

    let step = StepId::new();
    let prepared = isolator
        .prepare(
            RunId::new(),
            step,
            &[core],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("M3 records a dirty checkout rather than refusing it");
    assert_eq!(prepared.trees[0].before_hash, moved, "the HEAD, not a base");
    assert!(prepared.trees[0].tree.dirty);
    isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("the step captures");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::Local,
            Some(slot(0, 2, &base)),
        )
        .await
        .expect_err("local never fans out");
    assert_eq!(
        err.to_string(),
        "isolation refused: local isolation cannot fan out"
    );
}

/// D70 and D73: 24 slotted `worktree` prepares of distinct steps on one repository, under a
/// multi-thread runtime, all succeed — and the per-repository admin lock never lets two
/// `worktree add`/`remove` children run at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_worktree_prepares_on_one_repo_never_overlap_their_adds() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let isolator = Arc::new(
        GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
            .expect("the config validates"),
    );
    let base = Arc::new(isolator.base(&[core]).await.expect("the base reads"));
    let run = RunId::new();

    let tasks: Vec<_> = (0..24)
        .map(|index| {
            let (isolator, base) = (Arc::clone(&isolator), Arc::clone(&base));
            tokio::spawn(async move {
                let prepared = isolator
                    .prepare(
                        run,
                        StepId::new(),
                        &[core],
                        Isolation::Worktree,
                        Some(slot(index, 24, &base)),
                    )
                    .await?;
                Ok::<_, crate::isolate::IsolateError>(prepared.trees[0].before_hash.clone())
            })
        })
        .collect();
    for task in tasks {
        let before = task
            .await
            .expect("the task did not panic")
            .expect("every candidate prepares");
        assert_eq!(before, head);
    }
    assert_eq!(
        isolator.max_admin_in_flight(),
        1,
        "the adds ran, one at a time"
    );
}

/// D70: the admin lock is per repository — a held lock on one repository does not hold up a
/// `worktree add` on another, and does hold up one on itself.
#[tokio::test]
async fn adds_on_two_repositories_do_not_wait_for_each_other() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let isolator = Arc::new(
        GixIsolator::new(config(
            &dir.path().join("trees"),
            &[(core, core_checkout), (docs, docs_checkout)],
        ))
        .expect("the config validates"),
    );
    let run = RunId::new();

    for (held, free) in [(core, docs), (docs, core)] {
        let guard = isolator.admin_guard(held).await;
        tokio::time::timeout(
            Duration::from_secs(10),
            isolator.prepare(run, StepId::new(), &[free], Isolation::Worktree, None),
        )
        .await
        .expect("the other repository's add does not wait")
        .expect("the other repository prepares");

        let mut blocked = {
            let isolator = Arc::clone(&isolator);
            tokio::spawn(async move {
                isolator
                    .prepare(run, StepId::new(), &[held], Isolation::Worktree, None)
                    .await
                    .map(|prepared| prepared.trees.len())
            })
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut blocked)
                .await
                .is_err(),
            "an add on the held repository waits for its lock"
        );
        drop(guard);
        let prepared = tokio::time::timeout(Duration::from_secs(10), blocked)
            .await
            .expect("the add proceeds once the lock is free")
            .expect("the task did not panic")
            .expect("the held repository prepares");
        assert_eq!(prepared, 1);
    }
}

/// D73 (blueprint A-2): every `git worktree remove` takes the admin lock too — D27's removal of
/// a clean, empty tree at `capture`, and `cleanup`'s removal of every tree.
#[tokio::test]
async fn worktree_removals_wait_for_the_admin_lock() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let isolator = Arc::new(
        GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
            .expect("the config validates"),
    );
    let run = RunId::new();

    // `capture` of a step that committed nothing removes its tree.
    let step = StepId::new();
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let captured_rows = rows(&prepared);
    let tree = PathBuf::from(&captured_rows[0].path);
    let guard = isolator.admin_guard(core).await;
    let mut capture = {
        let (isolator, rows) = (Arc::clone(&isolator), captured_rows.clone());
        tokio::spawn(async move { isolator.capture(step, &rows).await })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut capture)
            .await
            .is_err(),
        "capture's removal waits for the lock"
    );
    assert!(tree.exists(), "and the tree is still there");
    drop(guard);
    let commits = tokio::time::timeout(Duration::from_secs(10), capture)
        .await
        .expect("the removal proceeds once the lock is free")
        .expect("the task did not panic")
        .expect("the step captures");
    assert_eq!(commits[0].after_hash, None);
    assert!(!tree.exists(), "the empty tree was removed");

    // `cleanup` removes a tree that is still there.
    let kept = isolator
        .prepare(run, StepId::new(), &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let kept_rows = rows(&kept);
    let tree = PathBuf::from(&kept_rows[0].path);
    let guard = isolator.admin_guard(core).await;
    let mut cleanup = {
        let isolator = Arc::clone(&isolator);
        tokio::spawn(async move { isolator.cleanup(run, &kept_rows).await })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut cleanup)
            .await
            .is_err(),
        "cleanup's removal waits for the lock"
    );
    assert!(tree.exists(), "and the tree is still there");
    drop(guard);
    tokio::time::timeout(Duration::from_secs(10), cleanup)
        .await
        .expect("the removal proceeds once the lock is free")
        .expect("the task did not panic")
        .expect("the run cleans up");
    assert!(!tree.exists(), "the tree was removed");
}

/// Plan D136: an isolated `reconcile` holds the repository's admin lock from its `HEAD` read
/// through the merge and its post-condition, so two runs of one process reconciling the same
/// repository cannot interleave a merge between the other's read and its merge.
#[tokio::test]
async fn an_isolated_reconcile_waits_for_the_admin_lock() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core, core_path, head, _, step, rows) = stepped(dir.path()).await;
    let isolator = Arc::new(isolator);

    let guard = isolator.admin_guard(core).await;
    let mut reconcile = {
        let isolator = Arc::clone(&isolator);
        tokio::spawn(async move { isolator.reconcile(step, &rows, &[]).await })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut reconcile)
            .await
            .is_err(),
        "the reconcile waits for the lock"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "and nothing was merged"
    );
    drop(guard);
    let commits = tokio::time::timeout(Duration::from_secs(10), reconcile)
        .await
        .expect("the reconcile proceeds once the lock is free")
        .expect("the task did not panic")
        .expect("the winner reconciles");
    assert_eq!(
        commits[0].after_hash,
        Some(crate::isolate::git::head(&core_path).expect("the checkout has a HEAD")),
        "the merge landed"
    );
}

/// Plan D136: the admin lock is not only awaited but *held* by an isolated `reconcile` at its
/// `HEAD` read and still after the merge's post-condition, so taking and dropping it at once,
/// or taking it only after the read, is caught here and not left to a race.
#[tokio::test]
async fn an_isolated_reconcile_holds_the_admin_lock_from_its_head_read_through_its_merge() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _core, core_path, _head, _, step, rows) = stepped(dir.path()).await;

    let commits = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the winner reconciles");
    assert_eq!(
        commits[0].after_hash,
        Some(crate::isolate::git::head(&core_path).expect("the checkout has a HEAD")),
        "the merge landed"
    );
    assert_eq!(
        isolator.reconcile_admin_probes(),
        (2, 0),
        "the lock was held at the HEAD read and after the post-condition"
    );
}
