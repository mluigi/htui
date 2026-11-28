//! Slot bases, candidates and shared-serialized siblings.
#![cfg(test)]

use super::*;

/// D54(b): the group's base is each repository's `HEAD`, read once, and an empty scope reads
/// nothing.
#[tokio::test]
async fn base_reads_each_repo_s_head() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, core_head) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let docs_head = commit_file(&docs_checkout.local_path, "g", "second\n", "two");
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let base = isolator.base(&[docs, core]).await.expect("both heads read");
    assert_eq!(
        base,
        BTreeMap::from([(core, core_head), (docs, docs_head)]),
        "one entry per repo of the scope, keyed by repo"
    );
    assert!(
        isolator
            .base(&[])
            .await
            .expect("an empty scope reads nothing")
            .is_empty()
    );
    let err = isolator
        .base(&[RepoId::new()])
        .await
        .expect_err("a repo with no checkout is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: no checkout for this repo on this box"
    );
}

/// D54(a): every `worktree` candidate starts from the group's base, even when the primary
/// moved between the base read and the candidate's `prepare`; a scope repo the base does not
/// name is refused rather than guessed.
#[tokio::test]
async fn worktree_candidates_all_start_from_the_slot_base_even_after_the_primary_moved() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let base = isolator.base(&[core]).await.expect("the base reads");
    let moved = commit_file(&core_path, "h", "meanwhile\n", "the primary moves");
    assert_ne!(moved, head);

    let run = RunId::new();
    for index in 0..3 {
        let prepared = isolator
            .prepare(
                run,
                StepId::new(),
                &[core],
                Isolation::Worktree,
                Some(slot(index, 3, &base)),
            )
            .await
            .expect("the candidate prepares");
        let tree = PathBuf::from(&prepared.trees[0].tree.path);
        assert_eq!(prepared.trees[0].before_hash, head, "candidate {index}");
        assert_eq!(prepared.trees[0].tree.base_ref, head);
        assert_eq!(
            crate::isolate::git::head(&tree).expect("the tree has a HEAD"),
            head,
            "candidate {index} checked out the base, not the moved primary"
        );
    }

    let empty = BTreeMap::new();
    let err = isolator
        .prepare(
            run,
            StepId::new(),
            &[core],
            Isolation::Worktree,
            Some(slot(0, 3, &empty)),
        )
        .await
        .expect_err("a base with no entry for the repo is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: no fan-out base for core"
    );
}

/// D57: each `copy` candidate is its own copy, reset to the group base; the cap counts the
/// size once per candidate.
#[tokio::test]
async fn copy_candidates_reset_to_the_slot_base() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let base = isolator.base(&[core]).await.expect("the base reads");
    commit_file(&core_path, "h", "meanwhile\n", "the primary moves");

    let run = RunId::new();
    let mut paths = Vec::new();
    for index in 0..2 {
        let prepared = isolator
            .prepare(
                run,
                StepId::new(),
                &[core],
                Isolation::Copy,
                Some(slot(index, 2, &base)),
            )
            .await
            .expect("the candidate prepares");
        let copy = PathBuf::from(&prepared.trees[0].tree.path);
        assert_eq!(prepared.trees[0].before_hash, head);
        assert_eq!(
            crate::isolate::git::head(&copy).expect("the copy has a HEAD"),
            head,
            "candidate {index} was reset to the base"
        );
        assert!(
            !copy.join("h").exists(),
            "the moved primary's file is not in it"
        );
        paths.push(copy);
    }
    assert_ne!(paths[0], paths[1], "every candidate has its own copy");

    // One copy fits the cap, `width` of them do not.
    let need = crate::isolate::copy::measure(&core_path, &crate::isolate::copy::excludes(&[]))
        .expect("the source measures");
    let mut tight = config(&dir.path().join("trees"), &[]);
    tight.repos = isolator.config.repos.clone();
    tight.copy_max_total_bytes = need * 2;
    let tight = GixIsolator::new(tight).expect("the config validates");
    let err = tight
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::Copy,
            Some(slot(0, 3, &base)),
        )
        .await
        .expect_err("three copies are over the cap");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: copy would need {need} bytes × 3 copies = {}; cap is {}",
            need * 3,
            need * 2
        )
    );
}

/// D56: siblings run one after another in the checkout, and each one after the first finds
/// the previous sibling's commit and is reset to the group base before it starts.
#[tokio::test]
async fn shared_serialized_siblings_reset_a_clean_checkout_to_base() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let base = isolator.base(&[core]).await.expect("the base reads");
    let run = RunId::new();

    let first = StepId::new();
    let prepared = isolator
        .prepare(
            run,
            first,
            &[core],
            Isolation::SharedSerialized,
            Some(slot(0, 2, &base)),
        )
        .await
        .expect("sibling 0 prepares");
    assert_eq!(prepared.trees[0].before_hash, head);
    let first_tip = commit_file(&core_path, "g", "sibling 0\n", "sibling 0 commits");
    isolator
        .capture(first, &rows(&prepared))
        .await
        .expect("sibling 0 captures");

    let second = StepId::new();
    let prepared = isolator
        .prepare(
            run,
            second,
            &[core],
            Isolation::SharedSerialized,
            Some(slot(1, 2, &base)),
        )
        .await
        .expect("sibling 1 prepares");
    assert_eq!(prepared.trees[0].before_hash, head);
    assert_eq!(prepared.trees[0].tree.base_ref, head);
    assert!(!prepared.trees[0].tree.dirty);
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the checkout was reset to the base"
    );
    assert!(!core_path.join("g").exists(), "sibling 0's file is gone");
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{first}"))
            .expect("the ref store reads"),
        Some(first_tip),
        "and sibling 0's work survives under its label"
    );
    isolator
        .capture(second, &rows(&prepared))
        .await
        .expect("sibling 1 captures");
}

/// D72 (blueprint A-1): with a slot, a dirty checkout is refused for **every** sibling — the
/// first one too, at `HEAD == base` — and the refusal gives the guard back.
#[tokio::test]
async fn shared_serialized_refuses_a_dirty_checkout_with_a_slot() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let base = isolator.base(&[core]).await.expect("the base reads");
    std::fs::write(core_path.join("f"), "the maintainer is mid-edit\n")
        .expect("the checkout is dirtied");

    for index in 0..2 {
        let err = tokio::time::timeout(
            Duration::from_secs(5),
            isolator.prepare(
                RunId::new(),
                StepId::new(),
                &[core],
                Isolation::SharedSerialized,
                Some(slot(index, 2, &base)),
            ),
        )
        .await
        .expect("the refused sibling before it held nothing")
        .expect_err("a dirty checkout is refused");
        assert_eq!(
            err.to_string(),
            format!(
                "isolation refused: dirty_tree_not_reset: {}",
                core_path.display()
            )
        );
    }
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("the file reads"),
        "the maintainer is mid-edit\n",
        "nothing was reset"
    );
}

/// Plan D137 (review K1), D121's guard on the slot reset: a sibling removed `f` and left the
/// checkout there, and the maintainer then created an untracked `f`. `is_dirty` does not see
/// it, but `reset --hard <base>` would write the base's `f` over it, so the next sibling's
/// `prepare` refuses `dirty_tree_not_reset` and leaves both the file and `HEAD` alone.
#[tokio::test]
async fn a_slot_reset_refuses_an_untracked_file_at_a_path_the_base_tracks() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let base = isolator.base(&[core]).await.expect("the base reads");
    let moved = commit_removal(&core_path, "f", "a sibling removes f");
    std::fs::write(core_path.join("f"), "the maintainer's new f\n")
        .expect("an untracked f is written");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::SharedSerialized,
            Some(slot(1, 2, &base)),
        )
        .await
        .expect_err("the untracked file is not overwritten");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: dirty_tree_not_reset: {}",
            core_path.display()
        )
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("the file reads"),
        "the maintainer's new f\n",
        "the untracked file survives"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        moved,
        "and nothing was reset"
    );
}

/// D72: every checkout of the scope is read for dirtiness before any is reset, so a dirty
/// second repository leaves the first — clean, but off the base — exactly where it was.
#[tokio::test]
async fn a_dirty_repo_refuses_the_slot_before_any_repo_is_reset() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let (core_path, docs_path) = (
        core_checkout.local_path.clone(),
        docs_checkout.local_path.clone(),
    );
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");
    let base = isolator.base(&[core, docs]).await.expect("the base reads");
    let moved = commit_file(&core_path, "g", "a sibling's work\n", "moved off the base");
    std::fs::write(docs_path.join("f"), "the maintainer is mid-edit\n")
        .expect("the checkout is dirtied");

    let err = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core, docs],
            Isolation::SharedSerialized,
            Some(slot(1, 2, &base)),
        )
        .await
        .expect_err("a dirty checkout is refused");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: dirty_tree_not_reset: {}",
            docs_path.display()
        )
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        moved,
        "the clean repository ahead of the dirty one was not reset"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the file reads"),
        "a sibling's work\n"
    );
}

/// Two siblings that both committed, and a winner that is not the last one: the checked-out
/// branch moves to the winner's label, and that label is the winner's `after_hash`.
async fn two_shared_siblings(
    dir: &Path,
) -> (
    GixIsolator,
    PathBuf,
    String,
    [(StepId, String, Vec<RunStepTree>); 2],
) {
    shared_siblings(dir, [true, true]).await
}

/// Two `shared_serialized` siblings of one group, prepared, worked and captured in turn;
/// sibling `i` commits only when `commits[i]`, and its tip is the base when it does not.
async fn shared_siblings(
    dir: &Path,
    commits: [bool; 2],
) -> (
    GixIsolator,
    PathBuf,
    String,
    [(StepId, String, Vec<RunStepTree>); 2],
) {
    let (core, core_checkout, head) = repo(dir, "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let base = isolator.base(&[core]).await.expect("the base reads");
    let run = RunId::new();
    let mut done = Vec::new();
    for index in 0..2 {
        let step = StepId::new();
        let prepared = isolator
            .prepare(
                run,
                step,
                &[core],
                Isolation::SharedSerialized,
                Some(slot(index, 2, &base)),
            )
            .await
            .expect("the sibling prepares");
        let tip = if commits[usize::try_from(index).expect("a small index")] {
            commit_file(
                &core_path,
                "g",
                &format!("sibling {index}\n"),
                "the sibling commits",
            )
        } else {
            head.clone()
        };
        let rows = rows(&prepared);
        isolator
            .capture(step, &rows)
            .await
            .expect("the sibling captures");
        done.push((step, tip, rows));
    }
    let [zero, one]: [_; 2] = done.try_into().expect("two siblings");
    (isolator, core_path, head, [zero, one])
}

/// D56: `HEAD` at the last sibling's label → reset to the winner's label.
#[tokio::test]
async fn shared_serialized_reconcile_moves_the_branch_to_the_winner() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core_path, head, [zero, one]) = two_shared_siblings(dir.path()).await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        one.1,
        "the last sibling left the checkout at its own tip"
    );

    let commits = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect("the winner reconciles");
    assert_eq!(commits[0].before_hash, head);
    assert_eq!(commits[0].after_hash.as_deref(), Some(&*zero.1));
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        zero.1,
        "the checked-out branch moved to the winner's label"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the file reads"),
        "sibling 0\n"
    );

    // Idempotent: the checkout is now at the winner's label, which is M3's identity case.
    let again = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect("a second reconcile is the identity");
    assert_eq!(again, commits);
}

/// D56: the last sibling committed nothing, so `HEAD` is the group base — which no sibling
/// label names — and the move to an earlier winner's label is still taken.
#[tokio::test]
async fn shared_serialized_reconcile_moves_from_the_base_to_an_earlier_winner() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core_path, head, [zero, one]) = shared_siblings(dir.path(), [true, false]).await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the last sibling left the checkout at the base"
    );

    let commits = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect("the winner reconciles");
    assert_eq!(commits[0].before_hash, head);
    assert_eq!(commits[0].after_hash.as_deref(), Some(&*zero.1));
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        zero.1,
        "the checked-out branch moved to the winner's label"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the file reads"),
        "sibling 0\n"
    );
}

/// D56: a winner that committed nothing has no label, so the checkout a later sibling moved
/// goes back to the group base and the winner's answer is `None`.
#[tokio::test]
async fn shared_serialized_reconcile_of_an_empty_winner_resets_to_the_base() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core_path, head, [zero, one]) = shared_siblings(dir.path(), [false, true]).await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        one.1,
        "the last sibling left the checkout at its own tip"
    );

    let commits = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect("the winner reconciles");
    assert_eq!(commits[0].before_hash, head);
    assert_eq!(commits[0].after_hash, None);
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the checked-out branch went back to the base"
    );
    assert!(!core_path.join("g").exists(), "sibling 1's file is gone");
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{}", one.0))
            .expect("the ref store reads"),
        Some(one.1),
        "and the loser's work survives under its label"
    );
}

/// D56: a `HEAD` that is neither the base nor any sibling's label was moved by somebody else,
/// and a dirty checkout is not reset either.
#[tokio::test]
async fn shared_serialized_reconcile_refuses_a_head_no_sibling_left() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core_path, _head, [zero, one]) = two_shared_siblings(dir.path()).await;

    std::fs::write(core_path.join("g"), "mid-edit\n").expect("the checkout is dirtied");
    let err = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect_err("a dirty checkout is not reset");
    assert_eq!(err.to_string(), "isolation refused: dirty_primary_tree");
    std::fs::write(core_path.join("g"), "sibling 1\n").expect("the edit is undone");

    let moved = commit_file(&core_path, "h", "somebody else\n", "the checkout moves");
    let err = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect_err("a head no sibling left is refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: primary_moved: {moved}")
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        moved,
        "and nothing was reset"
    );
}

/// Plan D137 (review K1), D121's guard on the in-place reconcile: sibling 0 won with `g`,
/// sibling 1 committed nothing and left the checkout at the base, and the maintainer then
/// created an untracked `g`. Moving the branch to the winner's label would write the label's
/// `g` over it, so the reconcile refuses `dirty_tree_not_reset` and moves nothing.
#[tokio::test]
async fn shared_serialized_reconcile_refuses_an_untracked_file_the_winners_label_tracks() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, core_path, head, [zero, one]) = shared_siblings(dir.path(), [true, false]).await;
    std::fs::write(core_path.join("g"), "the maintainer's own g\n")
        .expect("an untracked g is written");

    let err = isolator
        .reconcile(zero.0, &zero.2, &[one.0])
        .await
        .expect_err("the untracked file is not overwritten");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: dirty_tree_not_reset: {}",
            core_path.display()
        )
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("g")).expect("the file reads"),
        "the maintainer's own g\n",
        "the untracked file survives"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "and the branch did not move"
    );
}
