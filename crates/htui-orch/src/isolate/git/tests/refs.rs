//! The `refs` topic of `tests`.
#![cfg(test)]

use super::*;

/// D26's label: written once with `MustNotExist`, read back by name, `None` for one that is
/// not there (D38's idempotence check reads exactly this).
#[test]
fn branch_label_is_created_once_and_read_back() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let base = repo_with_one_commit(dir.path());

    assert_eq!(
        super::super::branch_target(dir.path(), "htui/absent").expect("the read succeeds"),
        None,
        "a branch that was never made reads as None, not as an error"
    );

    super::super::create_branch(dir.path(), "htui/step", &base).expect("the label is written");
    assert_eq!(
        super::super::branch_target(dir.path(), "htui/step").expect("the read succeeds"),
        Some(base.clone())
    );

    // `gix-ref-0.67.1/src/store/file/transaction/prepare.rs:157-165`: `MustNotExist` tolerates
    // a reference that already points exactly where the write would have put it, and refuses
    // only a move. Capture relies on the first half — a `shared_serialized` step whose capture
    // runs twice writes the same label twice (blueprint §6.4).
    super::super::create_branch(dir.path(), "htui/step", &base)
        .expect("relabelling the same commit is not an error");

    let moved = commit_file(dir.path(), "g", "second\n", "two");
    let err = super::super::create_branch(dir.path(), "htui/step", &moved)
        .expect_err("MustNotExist refuses a move");
    assert!(
        matches!(err, IsolateError::Git(_)),
        "moving an existing label is a git error, not a refusal: {err}"
    );
    assert_eq!(
        super::super::branch_target(dir.path(), "htui/step").expect("the read succeeds"),
        Some(base),
        "and the label did not move"
    );
}

/// MOD-125 M3 D5a: the `htui/<s>` labels on `base..head` — reachable from `head`, not from
/// `base` — by `s`, in name order; a label at `base` itself, one off the line, and a branch
/// outside `htui/` are not on it.
#[test]
fn labels_between_reads_the_htui_labels_on_the_range() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let base = repo_with_one_commit(dir.path());
    let middle = commit_file(dir.path(), "g", "second\n", "two");
    let tip = commit_file(dir.path(), "h", "third\n", "three");
    for (name, target) in [
        ("htui/at-base", &base),
        ("htui/middle", &middle),
        ("htui/tip", &tip),
        ("other", &middle),
        ("htuix", &tip),
    ] {
        super::super::create_branch(dir.path(), name, target).expect("the branch is written");
    }

    assert_eq!(
        super::super::labels_between(dir.path(), &base, &tip).expect("the labels read"),
        vec!["middle".to_owned(), "tip".to_owned()]
    );
    assert_eq!(
        super::super::labels_between(dir.path(), &middle, &tip).expect("the labels read"),
        vec!["tip".to_owned()],
        "a label at the base is not above it"
    );
    assert_eq!(
        super::super::labels_between(dir.path(), &tip, &tip).expect("the labels read"),
        Vec::<String>::new(),
        "an empty range holds no label"
    );
    assert_eq!(
        super::super::labels_between(dir.path(), &tip, &middle).expect("the labels read"),
        Vec::<String>::new(),
        "a head below the base has nothing above the base"
    );
}

/// MOD-125 M3 D5a: a label on a merge's second parent — a part tip integrate's pre-merge took
/// in — is not on the first-parent line of the range, and does not count; a label on the
/// merge itself does.
#[test]
fn labels_between_skips_a_label_on_a_merged_in_second_parent() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let base = repo_with_one_commit(dir.path());
    let part = commit_at(dir.path(), &[&base], 5);
    let merge = commit_on_head(dir.path(), &[&base, &part], "htui: premerge part");
    for (name, target) in [("htui/part", &part), ("htui/merge", &merge)] {
        super::super::create_branch(dir.path(), name, target).expect("the branch is written");
    }

    assert_eq!(
        super::super::labels_between(dir.path(), &base, &merge).expect("the labels read"),
        vec!["merge".to_owned()]
    );
}

/// MOD-125 M3 F1 (review M2): a worktree step's `htui/<W>` branch that `worktree add -b`
/// made at the checkout's `HEAD` and nothing moved since marks only where that tree branched
/// off, so it does not count. A label `htui` wrote ([`super::create_branch`]) does, and so
/// does a branch moved after it was made.
#[tokio::test]
async fn labels_between_skips_an_unmoved_worktree_branch_point() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("the repository directory is made");
    let base = repo_with_one_commit(&repo);
    let middle = commit_file(&repo, "g", "second\n", "two");
    let tip = commit_file(&repo, "h", "third\n", "three");
    git.add_worktree(
        &repo,
        &dir.path().join("tree"),
        htui_core::model::StepId::new(),
        htui_core::model::RunId::new(),
        &middle,
    )
    .await
    .expect("the worktree step's tree is added");
    super::super::create_branch(&repo, "htui/label", &middle).expect("the label is written");
    git_in(
        &git,
        &repo,
        &[
            OsStr::new("branch"),
            OsStr::new("htui/moved"),
            OsStr::new(&base),
        ],
    );
    git_in(
        &git,
        &repo,
        &[
            OsStr::new("branch"),
            OsStr::new("-f"),
            OsStr::new("htui/moved"),
            OsStr::new(&tip),
        ],
    );

    assert_eq!(
        super::super::labels_between(&repo, &base, &tip).expect("the labels read"),
        vec!["label".to_owned(), "moved".to_owned()]
    );
}

/// OQ-5: a `copy` reconcile needs `<after_hash>` to resolve in the primary before `git merge`
/// runs, so the range's objects move first.
#[test]
fn copy_range_moves_every_object_between_odbs() {
    let source = tempfile::tempdir().expect("a temporary directory");
    let target = tempfile::tempdir().expect("a temporary directory");
    let base = repo_with_one_commit(source.path());
    let tip = commit_file(source.path(), "added", "by the agent\n", "the step's work");
    empty_repo(target.path());

    assert!(
        !has_object(target.path(), &tip),
        "the target starts without it"
    );
    let copied = super::super::copy_range(source.path(), target.path(), &base, &tip)
        .expect("the range copies");
    assert!(
        copied >= 3,
        "the commit, its tree and the new blob at least: {copied}"
    );
    assert!(
        has_object(target.path(), &tip),
        "the tip resolves in the target"
    );
    assert!(
        !has_object(target.path(), &base),
        "the hidden base is not walked: it is already in the primary in production"
    );

    // Idempotent: a second copy of the same range writes nothing new.
    assert_eq!(
        super::super::copy_range(source.path(), target.path(), &base, &tip)
            .expect("the range copies"),
        0,
        "every object of the range is already there"
    );
}

/// The three reads whose interesting half needs a real `git` still have to answer for a plain
/// repository, which is the state every `prepare` starts from.
#[test]
fn a_plain_repo_has_no_submodules_no_conflicts_and_no_linked_worktrees() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    repo_with_one_commit(dir.path());

    assert!(!super::super::has_submodules(dir.path()).expect("the read succeeds"));
    assert_eq!(
        super::super::conflicted_paths(dir.path()).expect("the index reads"),
        Vec::<String>::new()
    );
    assert_eq!(
        super::super::worktrees_under(dir.path(), dir.path()).expect("the read succeeds"),
        Vec::<PathBuf>::new()
    );
    assert_eq!(
        super::super::worktree_by_path(dir.path(), &dir.path().join("nowhere"))
            .expect("the read succeeds"),
        None
    );

    let err =
        super::super::open(&dir.path().join("not-a-repo")).expect_err("there is no repo there");
    assert!(
        err.to_string().starts_with("git: cannot open "),
        "unexpected sentence: {err}"
    );
}
