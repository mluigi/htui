//! Prepare, capture and cleanup of worktree, copy and local steps.
#![cfg(test)]

use super::*;

/// Invariant 4, the first half: a scratch root under a managed checkout would put every tree
/// inside the repository the trees are isolating from.
#[test]
fn a_scratch_root_inside_a_repo_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, _) = repo(dir.path(), "core", true);
    let root = checkout.local_path.join("trees");

    let err = GixIsolator::new(config(&root, &[(id, checkout)]))
        .expect_err("a root inside a repository is refused");
    let text = err.to_string();
    assert!(
        text.starts_with("isolation refused: scratch root ")
            && text.contains("is inside a managed repository"),
        "{text}"
    );
}

/// Invariant 4, the other half: a checkout under the scratch root would be removed by the
/// run-terminal `remove_dir_all` of its own parent.
#[test]
fn a_repo_inside_the_scratch_root_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let root = dir.path().join("trees");
    std::fs::create_dir_all(&root).expect("the scratch root is made");
    let (id, checkout, _) = repo(&root, "core", true);

    let err = GixIsolator::new(config(&root, &[(id, checkout)]))
        .expect_err("a repository inside the root is refused");
    let text = err.to_string();
    assert!(
        text.starts_with("isolation refused: managed repository ")
            && text.contains("is inside the scratch root"),
        "{text}"
    );
}

/// The sentence `engine.rs:2606` already pins, produced by the real isolator now.
#[tokio::test]
async fn a_repo_missing_from_the_map_is_refused_with_the_pinned_sentence() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, _) = repo(dir.path(), "core", true);
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
        .expect("the config validates");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[RepoId::new()],
            Isolation::Local,
            None,
        )
        .await
        .expect_err("a repo with no checkout is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: no checkout for this repo on this box"
    );
}

/// Two repositories of one project whose directory names collide would be one directory under
/// `<root>/<run>/<step>/`, so the collision is refused before any tree is made.
#[tokio::test]
async fn two_repos_sharing_a_name_are_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (one, first, _) = repo(&dir.path().join("a"), "core", true);
    let (two, mut second, _) = repo(&dir.path().join("b"), "core", false);
    second.name = "core".to_owned();
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(one, first), (two, second)],
    ))
    .expect("the config validates");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[one, two],
            Isolation::Local,
            None,
        )
        .await
        .expect_err("the name collision is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: duplicate repo name core"
    );
}

/// Criterion 12's record half (D24): `local` works in the checkout itself, reports its `HEAD`
/// as `before_hash` and records the dirtiness rather than acting on it.
#[tokio::test]
async fn local_records_dirty_true_and_head_as_before_hash() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, head) = repo(dir.path(), "core", true);
    std::fs::write(checkout.local_path.join("f"), "edited\n").expect("the file is edited");
    let local_path = checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
        .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[id], Isolation::Local, None)
        .await
        .expect("local prepares");

    assert_eq!(prepared.trees.len(), 1);
    let row = &prepared.trees[0];
    assert_eq!(row.before_hash, head);
    assert_eq!(row.tree.base_ref, head);
    assert_eq!(row.tree.mode, Isolation::Local);
    assert_eq!(row.tree.run_step_id, step);
    assert!(
        row.tree.dirty,
        "a modified tracked file is recorded, not reset"
    );
    assert_eq!(
        PathBuf::from(&row.tree.path),
        std::fs::canonicalize(&local_path).expect("the checkout canonicalises"),
        "the tree is the checkout itself"
    );
}

/// D28: a `local` step runs in the primary's own checkout, and the other repository of its
/// scope is somewhere else on the box entirely — which is what `extra_dirs` is for.
#[tokio::test]
async fn local_cwd_is_the_primary_and_the_other_repo_is_an_extra_dir() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let docs_path = docs_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    // Scope order names `docs` first; the primary is still the `cwd` (blueprint H-13).
    let prepared = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[docs, core],
            Isolation::Local,
            None,
        )
        .await
        .expect("local prepares");

    assert_eq!(
        prepared
            .trees
            .iter()
            .map(|t| t.tree.repo_id)
            .collect::<Vec<_>>(),
        vec![docs, core],
        "the rows are in scope order"
    );
    assert_eq!(
        prepared.cwd,
        std::fs::canonicalize(&core_path).expect("the checkout canonicalises")
    );
    assert_eq!(
        prepared.extra_dirs,
        vec![std::fs::canonicalize(&docs_path).expect("the checkout canonicalises")]
    );
}

/// D26 and D43 read through blueprint A-1: the `(box, repo)` guard is taken at `prepare` and
/// released at the `capture` of the *same* step, and the label names what the step committed.
#[tokio::test]
async fn shared_serialized_labels_after_hash_and_holds_the_lock_until_capture() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, head) = repo(dir.path(), "core", true);
    let local_path = checkout.local_path.clone();
    let isolator = Arc::new(
        GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
            .expect("the config validates"),
    );

    let run = RunId::new();
    let first = StepId::new();
    let prepared = isolator
        .prepare(run, first, &[id], Isolation::SharedSerialized, None)
        .await
        .expect("the first step prepares");
    assert_eq!(prepared.trees[0].before_hash, head);

    let waiting = {
        let isolator = Arc::clone(&isolator);
        let scope = vec![id];
        tokio::spawn(async move {
            isolator
                .prepare(
                    run,
                    StepId::new(),
                    &scope,
                    Isolation::SharedSerialized,
                    None,
                )
                .await
                .map(|prepared| prepared.trees.len())
        })
    };
    let mut waiting = waiting;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut waiting)
            .await
            .is_err(),
        "a second step on the same (box, repo) waits"
    );

    let after = commit_file(&local_path, "g", "second\n", "two");
    let rows = prepared
        .trees
        .iter()
        .map(|prepared| prepared.tree.clone())
        .collect::<Vec<_>>();
    let commits = isolator
        .capture(first, &rows)
        .await
        .expect("the first step captures");
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].before_hash, head);
    assert_eq!(commits[0].after_hash.as_deref(), Some(&*after));
    assert_eq!(
        crate::isolate::git::branch_target(&local_path, &format!("htui/{first}"))
            .expect("the ref store reads"),
        Some(after),
        "D26's label names the step's own tip"
    );

    let admitted = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the second step is admitted at the first one's capture")
        .expect("the task did not panic")
        .expect("the second step prepares");
    assert_eq!(admitted, 1);
}

/// A `prepare` that refuses **after** taking D43's guard has no `run_step_tree` row to its
/// name, so no `cleanup` would ever be handed it: the guard has to go back where it was taken.
#[tokio::test]
async fn a_refused_shared_serialized_prepare_releases_what_it_took() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let unborn_path = dir.path().join("unborn");
    std::fs::create_dir_all(&unborn_path).expect("the repository directory is made");
    empty_repo(&unborn_path);
    let unborn = RepoId::new();
    let unborn_checkout = RepoCheckout {
        name: "unborn".to_owned(),
        local_path: unborn_path,
        is_primary: false,
        vcs: htui_core::model::Vcs::Git,
    };
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (unborn, unborn_checkout)],
    ))
    .expect("the config validates");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core, unborn],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect_err("the unborn repository is refused");
    assert!(err.to_string().contains("unborn HEAD"), "{err}");

    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .expect("the refused step holds nothing")
    .expect("the next step prepares");
}

/// Blueprint H-15: a step killed between `prepare` and `capture` leaves its guard behind, and
/// the run-terminal `cleanup` is what frees it.
#[tokio::test]
async fn cleanup_releases_a_lock_a_crashed_step_never_captured() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, _) = repo(dir.path(), "core", true);
    let isolator = Arc::new(
        GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
            .expect("the config validates"),
    );

    let run = RunId::new();
    let crashed = StepId::new();
    let prepared = isolator
        .prepare(run, crashed, &[id], Isolation::SharedSerialized, None)
        .await
        .expect("the crashed step prepared");
    let rows = prepared
        .trees
        .iter()
        .map(|prepared| prepared.tree.clone())
        .collect::<Vec<_>>();

    isolator
        .cleanup(run, &rows)
        .await
        .expect("the run cleans up");

    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(run, StepId::new(), &[id], Isolation::SharedSerialized, None),
    )
    .await
    .expect("the guard was released by cleanup")
    .expect("the next step prepares");
}

/// The engine's `upsert_step_tree` can fail after `prepare` took the guard, and then the run's
/// `cleanup` is handed no row for that step at all. Releasing by row alone would leak the guard
/// until restart, so `cleanup(run, _)` drops every guard of the run whatever the rows say.
#[tokio::test]
async fn cleanup_releases_a_guard_whose_step_has_no_row() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, _) = repo(dir.path(), "core", true);
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    isolator
        .prepare(run, StepId::new(), &[id], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepared, and its row was never written");

    isolator
        .cleanup(run, &[])
        .await
        .expect("the run cleans up with no rows");

    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(
            RunId::new(),
            StepId::new(),
            &[id],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .expect("the run's cleanup released the rowless guard")
    .expect("the next step prepares");
}

/// Blueprint A-4: `run_step_commit.before_hash` is `NOT NULL`, so a repository with no commit
/// has no row to write and every mode refuses it by name.
#[tokio::test]
async fn an_unborn_repo_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let local_path = dir.path().join("core");
    std::fs::create_dir_all(&local_path).expect("the repository directory is made");
    empty_repo(&local_path);
    let id = RepoId::new();
    let checkout = RepoCheckout {
        name: "core".to_owned(),
        local_path,
        is_primary: true,
        vcs: htui_core::model::Vcs::Git,
    };
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(id, checkout)]))
        .expect("the config validates");

    let err = isolator
        .prepare(RunId::new(), StepId::new(), &[id], Isolation::Local, None)
        .await
        .expect_err("an unborn HEAD is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: unborn HEAD: core has no commit to record as before_hash",
        "the refusal names the repo, not the path"
    );
}

/// D40: a box with no usable `git` still runs `local` steps, and the two modes that shell out
/// refuse with the sentence the probe produced — never with a panic and never with a tree.
#[tokio::test]
async fn worktree_prepare_is_refused_without_git() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (id, checkout, _) = repo(dir.path(), "core", true);
    let isolator = GixIsolator::with_git(
        config(&dir.path().join("trees"), &[(id, checkout)]),
        Err(crate::isolate::git::not_on_path()),
    )
    .expect("the config validates");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[id],
            Isolation::Worktree,
            None,
        )
        .await
        .expect_err("the worktree mode needs git");
    assert_eq!(err.to_string(), "isolation refused: git not on PATH");

    isolator
        .prepare(RunId::new(), StepId::new(), &[id], Isolation::Local, None)
        .await
        .expect("local needs no git at all");
}

/// The demo fixture's own shape: a project with no repository still runs sessions, so an empty
/// scope yields no trees and a `cwd` the session can start in.
#[tokio::test]
async fn an_empty_scope_prepares_a_cwd_and_no_trees() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let root = dir.path().join("trees");
    let isolator = GixIsolator::new(config(&root, &[])).expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(run, step, &[], Isolation::Local, None)
        .await
        .expect("an empty scope prepares");

    assert!(prepared.trees.is_empty());
    assert!(prepared.extra_dirs.is_empty());
    assert!(prepared.cwd.is_dir(), "the session directory exists");
    assert!(
        prepared.cwd.ends_with(format!("{run}/{step}")),
        "{}",
        prepared.cwd.display()
    );
}

/// Criterion 11's isolator half (`docs/ANA-2.md:2115`): one tree per repository, all of them
/// under the scratch root and none of them inside any managed checkout, both branches at the
/// base, and `git` itself agreeing that the entries are locked.
#[tokio::test]
async fn worktree_prepare_writes_one_tree_per_repo_outside_every_repo() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, core_head) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, docs_head) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let docs_path = docs_checkout.local_path.clone();
    let root = dir.path().join("trees");
    let isolator = GixIsolator::new(config(
        &root,
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(run, step, &[core, docs], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");

    assert_eq!(prepared.trees.len(), 2);
    assert_eq!(
        prepared.cwd,
        std::fs::canonicalize(&root)
            .expect("the root canonicalises")
            .join(run.to_string())
            .join(step.to_string())
    );
    assert!(
        prepared.extra_dirs.is_empty(),
        "every tree is under the session directory"
    );

    for (row, (source, head)) in prepared
        .trees
        .iter()
        .zip([(&core_path, &core_head), (&docs_path, &docs_head)])
    {
        let path = PathBuf::from(&row.tree.path);
        assert_eq!(&row.before_hash, head);
        assert_eq!(&row.tree.base_ref, head);
        assert_eq!(row.tree.mode, Isolation::Worktree);
        assert!(!row.tree.dirty, "a fresh worktree is clean");
        assert!(path.starts_with(&prepared.cwd), "{}", path.display());
        assert!(!path.starts_with(source), "{}", path.display());
        assert_eq!(
            crate::isolate::git::head(&path).expect("the tree has a HEAD"),
            **head
        );
        assert_eq!(
            crate::isolate::git::branch_target(source, &format!("htui/{step}"))
                .expect("the ref store reads"),
            Some((*head).clone()),
            "D23's -b branched the step from the base"
        );
        let listed = crate::isolate::git::testkit::worktree_list(&git, source).await;
        let ours = listed
            .iter()
            .find(|entry| entry.path == path)
            .expect("git worktree list names the tree");
        assert_eq!(ours.locked.as_deref(), Some(&*format!("htui run {run}")));
        assert_eq!(
            ours.branch.as_deref(),
            Some(&*format!("refs/heads/htui/{step}"))
        );
    }
}

/// Stage 5's own question: what did the step commit? The tree it committed in answers
/// `Some(head)`, the one it did not answers `None`.
#[tokio::test]
async fn worktree_capture_reports_the_new_head_or_none() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, core_head) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, docs_head) = repo(dir.path(), "docs", false);
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core, docs], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    // The agent commits in `core`'s tree and leaves `docs`'s alone, but dirties it so D27
    // does not remove it under this test's feet.
    let core_tree = PathBuf::from(&prepared.trees[0].tree.path);
    let docs_tree = PathBuf::from(&prepared.trees[1].tree.path);
    let after = commit_file(&core_tree, "g", "second\n", "two");
    std::fs::write(docs_tree.join("f"), "edited\n").expect("the file is edited");

    let commits = isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("the step captures");

    let core_row = commits
        .iter()
        .find(|commit| commit.repo_id == core)
        .expect("core is captured");
    assert_eq!(core_row.before_hash, core_head);
    assert_eq!(core_row.after_hash.as_deref(), Some(&*after));
    let docs_row = commits
        .iter()
        .find(|commit| commit.repo_id == docs)
        .expect("docs is captured");
    assert_eq!(docs_row.before_hash, docs_head);
    assert_eq!(docs_row.after_hash, None, "nothing was committed there");
}

/// D27: the clean no-commit tree is litter and goes at capture; the dirty one is the agent's
/// unfinished work and stays, because milestone 5's sweep is what reads it.
#[tokio::test]
async fn a_no_commit_clean_worktree_is_removed_at_capture_and_a_dirty_one_is_kept() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, core_head) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core, docs], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let clean = PathBuf::from(&prepared.trees[0].tree.path);
    let dirty = PathBuf::from(&prepared.trees[1].tree.path);
    std::fs::write(dirty.join("f"), "edited\n").expect("the file is edited");

    let commits = isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("the step captures");
    assert!(commits.iter().all(|commit| commit.after_hash.is_none()));

    assert!(!clean.exists(), "the clean no-commit tree is gone");
    assert_eq!(
        crate::isolate::git::worktree_by_path(&core_path, &clean).expect("the worktrees read"),
        None,
        "and so is its administrative entry"
    );
    assert!(dirty.is_dir(), "the dirty tree is kept for milestone 5");
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{step}"))
            .expect("the ref store reads"),
        Some(core_head),
        "the branch survives the removal, which is what reconcile reads"
    );
}

/// D27 read against ANA-2 `:2065` risk 2: a tree whose only change is a new, never-staged file
/// is not "clean" in the sense that licenses `worktree remove --force --force`. D24's
/// `is_dirty` excludes untracked files by design, so the removal guard asks both questions.
#[tokio::test]
async fn a_no_commit_worktree_holding_only_an_untracked_file_survives_capture() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let tree = PathBuf::from(&prepared.trees[0].tree.path);
    std::fs::write(tree.join("notes.md"), "the agent's only work\n")
        .expect("an untracked file is written");
    assert!(
        !crate::isolate::git::is_dirty(&tree).expect("the status reads"),
        "the premise: D24 does not count it"
    );

    let commits = isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("the step captures");
    assert_eq!(commits[0].after_hash, None);
    assert_eq!(
        std::fs::read_to_string(tree.join("notes.md")).expect("the file survives"),
        "the agent's only work\n",
        "an untracked file is work, and the tree holding it is kept"
    );
}

/// D38 and blueprint H-1: a second `prepare` for the same `(run, step)` finds the tree it made
/// and reports the same `before_hash`, even after the source moved on underneath it.
#[tokio::test]
async fn prepare_is_idempotent_for_worktree() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let first = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the first call prepares");
    // The crash window of H-1: the source moves before the retry.
    commit_file(&core_path, "h", "moved\n", "the source moves on");

    let second = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the second call reuses");

    assert_eq!(
        second.trees[0].before_hash, head,
        "the base is the branch's"
    );
    assert_eq!(second.trees[0].tree.path, first.trees[0].tree.path);
    assert_eq!(
        crate::isolate::git::worktrees_under(&core_path, &PathBuf::from(&first.trees[0].tree.path))
            .expect("the worktrees read")
            .len(),
        1,
        "one tree, not two"
    );
}

/// Blueprint H-5: a `worktree add` killed mid-checkout leaves a tree that is not at its own
/// branch. It is repaired in place with D47's `reset --hard`, because `git worktree add -b`
/// cannot re-create a branch that already exists.
#[tokio::test]
async fn a_half_made_worktree_is_reset_and_reused() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let first = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the first call prepares");
    let tree = PathBuf::from(&first.trees[0].tree.path);
    std::fs::remove_file(tree.join("f")).expect("a tracked file is deleted");

    let second = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the second call repairs and reuses");

    assert_eq!(second.trees[0].before_hash, head);
    assert_eq!(second.trees[0].tree.path, first.trees[0].tree.path);
    assert!(tree.join("f").is_file(), "the tree was reset to its base");
    assert!(
        !crate::isolate::git::is_dirty(&tree).expect("the status reads"),
        "and is clean again"
    );
    assert_eq!(
        crate::isolate::git::worktrees_under(&core_path, &tree)
            .expect("the worktrees read")
            .len(),
        1
    );
}

/// A tree whose `.git` file points at an administrative entry somebody pruned has a branch but
/// no readable `HEAD`, and `reset --hard` inside it is a command run outside any repository.
/// It is re-made instead — removed, and re-added onto the existing branch without `-b`.
#[tokio::test]
async fn a_worktree_whose_admin_entry_was_pruned_is_re_added_onto_its_branch() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let first = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the first call prepares");
    let tree = PathBuf::from(&first.trees[0].tree.path);

    // The prune: the administrative entry goes, the tree's `.git` file still points at it.
    let admin = core_path.join(".git").join("worktrees");
    for entry in std::fs::read_dir(&admin).expect("the worktrees directory reads") {
        std::fs::remove_dir_all(entry.expect("an entry").path()).expect("the entry is pruned");
    }
    assert!(
        tree.join(".git").is_file(),
        "the gitfile survives the prune"
    );
    assert!(crate::isolate::git::head(&tree).is_err(), "the premise");

    let second = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the second call re-makes the tree");

    assert_eq!(
        second.trees[0].before_hash, head,
        "the base is the branch's"
    );
    assert_eq!(second.trees[0].tree.path, first.trees[0].tree.path);
    assert_eq!(
        crate::isolate::git::head(&tree).expect("the tree has a HEAD again"),
        head
    );
    let listed = crate::isolate::git::testkit::worktree_list(&git, &core_path).await;
    let ours = listed
        .iter()
        .find(|entry| entry.path == tree)
        .expect("git lists the re-made tree");
    assert_eq!(
        ours.branch.as_deref(),
        Some(&*format!("refs/heads/htui/{step}")),
        "on the step's own branch"
    );
    assert_eq!(ours.locked.as_deref(), Some(&*format!("htui run {run}")));
}

/// The mode table's own refusal: `git worktree add` checks out the gitlink and leaves the
/// submodule uninitialised, which is a tree the agent cannot build in.
#[tokio::test]
async fn a_repo_with_submodules_is_refused_for_worktree() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    commit_file(
        &core_checkout.local_path,
        ".gitmodules",
        "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n",
        "declare a submodule",
    );
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::Worktree,
            None,
        )
        .await
        .expect_err("a repository with submodules is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: submodules: worktree isolation is not supported"
    );
}

/// Criterion 13's isolator half (`:2120`): after the run-terminal cleanup neither `gix` nor
/// `git` lists anything under the scratch root, the maintainer's own linked worktree is
/// untouched, and every checkout is exactly where it was.
#[tokio::test]
async fn cleanup_removes_every_tree_and_leaves_the_repo_untouched() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, core_head) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, docs_head) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let docs_path = docs_checkout.local_path.clone();
    let root = dir.path().join("trees");
    let isolator = GixIsolator::new(config(
        &root,
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    // The maintainer's own linked worktree, made outside the scratch root and never ours.
    let theirs = dir.path().join("their-own-tree");
    git.add_worktree(&core_path, &theirs, StepId::new(), RunId::new(), &core_head)
        .await
        .expect("their worktree is added");

    let run = RunId::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(run, step, &[core, docs], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let trees: Vec<PathBuf> = prepared
        .trees
        .iter()
        .map(|prepared| PathBuf::from(&prepared.tree.path))
        .collect();

    isolator
        .cleanup(run, &rows(&prepared))
        .await
        .expect("the run cleans up");

    let canonical_root = std::fs::canonicalize(&root).expect("the root canonicalises");
    for source in [&core_path, &docs_path] {
        assert!(
            crate::isolate::git::worktrees_under(source, &canonical_root)
                .expect("the worktrees read")
                .is_empty(),
            "gix lists no entry under the scratch root"
        );
        let listed = crate::isolate::git::testkit::worktree_list(&git, source).await;
        assert!(
            listed
                .iter()
                .all(|entry| !entry.path.starts_with(&canonical_root)),
            "and neither does git"
        );
        assert!(
            listed
                .iter()
                .all(|entry| entry.branch.as_deref() != Some(&*format!("refs/heads/htui/{step}"))),
            "no htui branch is left checked out anywhere"
        );
        assert!(
            crate::isolate::git::branch_target(source, &format!("htui/{step}"))
                .expect("the ref store reads")
                .is_some(),
            "the branches themselves survive"
        );
    }
    for tree in &trees {
        assert!(!tree.exists(), "{}", tree.display());
    }
    assert!(
        !canonical_root.join(run.to_string()).exists(),
        "the run's own directory is gone (F-Q)"
    );

    assert!(theirs.is_dir(), "the maintainer's worktree survives");
    assert!(
        crate::isolate::git::worktree_by_path(&core_path, &theirs)
            .expect("the worktrees read")
            .is_some()
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        core_head
    );
    assert_eq!(
        crate::isolate::git::head(&docs_path).expect("the checkout has a HEAD"),
        docs_head
    );
    for source in [&core_path, &docs_path] {
        assert!(!crate::isolate::git::is_dirty(source).expect("the status reads"));
    }
}

/// D46: `git worktree prune` is never spawned, so an entry that survives `remove` is named in
/// the cleanup error and left for the operator.
#[tokio::test]
async fn a_stale_entry_is_reported_not_pruned() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let root = dir.path().join("trees");
    let isolator =
        GixIsolator::new(config(&root, &[(core, core_checkout)])).expect("the config validates");

    let run = RunId::new();
    let prepared = isolator
        .prepare(run, StepId::new(), &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");

    // Blueprint H-1's crash window, from the other end: a tree whose `run_step_tree` row was
    // never written is a tree `cleanup` is never handed, so no `remove` clears its entry. Its
    // directory goes with `<root>/<run>/`; its administrative entry is what D46 reports.
    let orphan = std::fs::canonicalize(&root)
        .expect("the root canonicalises")
        .join(run.to_string())
        .join(StepId::new().to_string())
        .join("core");
    git.add_worktree(
        &core_path,
        &orphan,
        StepId::new(),
        run,
        &crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
    )
    .await
    .expect("the orphaned worktree is added");
    let tree = orphan;

    let err = isolator
        .cleanup(run, &rows(&prepared))
        .await
        .expect_err("a surviving entry is reported");
    assert_eq!(
        err.to_string(),
        format!(
            "git: stale worktree entry {}; run `git worktree prune` yourself",
            tree.display()
        )
    );
    assert!(
        crate::isolate::git::testkit::worktree_list(&git, &core_path)
            .await
            .iter()
            .any(|entry| entry.path == tree),
        "and is still there afterwards: nothing pruned it"
    );
}

/// D35, D47 and blueprint A-2: the copy is a whole checkout, `git reset --hard` erases the
/// source's dirtiness inside it, and the `htui/<step>` label that records the base is written
/// **in the copy** — `copy` never writes a ref into the source.
#[tokio::test]
async fn copy_resets_a_dirty_source_and_labels_the_base() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    std::fs::write(core_path.join("f"), "edited\n").expect("the source is dirtied");
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::Copy, None)
        .await
        .expect("the copy mode prepares");

    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    assert_eq!(prepared.trees[0].before_hash, head);
    assert!(
        !prepared.trees[0].tree.dirty,
        "the reset erased the source's dirtiness (the mode table)"
    );
    assert_eq!(copy, prepared.cwd.join("core"));
    assert_eq!(
        std::fs::read_to_string(copy.join("f")).expect("the copied file reads"),
        "first\n",
        "the copy is at the base, not at the source's edit"
    );
    assert_eq!(
        crate::isolate::git::branch_target(&copy, &format!("htui/{step}"))
            .expect("the ref store reads"),
        Some(head.clone()),
        "A-2: the label is inside the copy"
    );
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{step}"))
            .expect("the ref store reads"),
        None,
        "and never in the source"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("the source file reads"),
        "edited\n",
        "the source itself was not touched"
    );

    let after = commit_file(&copy, "g", "second\n", "two");
    let commits = isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("the step captures");
    assert_eq!(commits[0].after_hash.as_deref(), Some(&*after));
    assert!(copy.is_dir(), "a copy is never removed at capture");

    isolator
        .cleanup(run, &rows(&prepared))
        .await
        .expect("the run cleans up");
    assert!(!copy.exists(), "the copy goes at run end");
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head
    );
}

/// ANA-2 `:930-932`: the tree is measured before the first byte is copied, and the refusal
/// names both numbers. The sentence is `copy.rs`'s own — there is no second spelling of it.
#[tokio::test]
async fn copy_refuses_over_the_cap() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let mut config = config(&dir.path().join("trees"), &[(core, core_checkout)]);
    config.copy_max_total_bytes = 1;
    let isolator = GixIsolator::new(config).expect("the config validates");

    let err = isolator
        .prepare(RunId::new(), StepId::new(), &[core], Isolation::Copy, None)
        .await
        .expect_err("the copy is over the cap");
    let text = err.to_string();
    assert!(
        text.starts_with("isolation refused: copy would need ")
            && text.ends_with(" bytes; cap is 1"),
        "{text}"
    );
}

/// T4's second finding and blueprint §6.3's order: the two `.git` refusals run before the
/// measure. A cap of one byte would refuse anything, and the sentence proves which check ran.
#[tokio::test]
async fn copy_refuses_a_source_that_is_not_a_checkout_before_it_measures() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let local_path = dir.path().join("core");
    std::fs::create_dir_all(&local_path).expect("the directory is made");
    std::fs::write(local_path.join("f"), "not a checkout\n").expect("the file is written");
    let core = RepoId::new();
    let checkout = RepoCheckout {
        name: "core".to_owned(),
        local_path,
        is_primary: true,
        vcs: htui_core::model::Vcs::Git,
    };
    let mut config = config(&dir.path().join("trees"), &[(core, checkout)]);
    config.copy_max_total_bytes = 1;
    let isolator = GixIsolator::new(config).expect("the config validates");

    let err = isolator
        .prepare(RunId::new(), StepId::new(), &[core], Isolation::Copy, None)
        .await
        .expect_err("a directory that is not a checkout is refused");
    assert_eq!(err.to_string(), "isolation refused: not a git checkout");
}

/// D38 through A-2: a copy's base is read from the label inside it, so a second `prepare`
/// reuses the copy and reports the same `before_hash` even after the source moved on.
#[tokio::test]
async fn prepare_is_idempotent_for_copy() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let run = RunId::new();
    let step = StepId::new();
    let first = isolator
        .prepare(run, step, &[core], Isolation::Copy, None)
        .await
        .expect("the first call prepares");
    let copy = PathBuf::from(&first.trees[0].tree.path);
    std::fs::write(copy.join("agent-work"), "in progress\n").expect("the agent writes");
    commit_file(&core_path, "h", "moved\n", "the source moves on");

    let second = isolator
        .prepare(run, step, &[core], Isolation::Copy, None)
        .await
        .expect("the second call reuses");

    assert_eq!(second.trees[0].before_hash, head, "the base is the label's");
    assert_eq!(second.trees[0].tree.path, first.trees[0].tree.path);
    assert!(
        copy.join("agent-work").is_file(),
        "the copy was reused, not remade"
    );
}
