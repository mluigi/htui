//! The `history` topic of `tests`.
#![cfg(test)]

use super::*;

/// A repository this crate made with `gix` alone reads back through this crate's own `head`.
#[test]
fn init_commit_and_head_round_trip() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let first = repo_with_one_commit(dir.path());
    assert_eq!(first.len(), 40, "a hex sha1: {first}");
    assert_eq!(super::super::head(dir.path()).expect("HEAD reads"), first);

    let second = commit_file(dir.path(), "g", "second\n", "two");
    assert_ne!(second, first);
    assert_eq!(super::super::head(dir.path()).expect("HEAD reads"), second);
    assert_eq!(
        super::super::head_parents(dir.path()).expect("the parents read"),
        vec![first],
        "one parent, the commit before it"
    );
}

/// Plan D136's ancestor read: a commit is its own ancestor, a parent is one, and a child is
/// not; neither is a commit on a line that never met this one.
#[test]
fn is_ancestor_follows_the_parents_only() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let first = repo_with_one_commit(dir.path());
    let second = commit_file(dir.path(), "g", "second\n", "two");
    let other = tempfile::tempdir().expect("a temporary directory");
    empty_repo(other.path());
    let unrelated = commit_file(other.path(), "x", "elsewhere\n", "a line of its own");

    let ancestor =
        |a: &str, d: &str| super::super::is_ancestor(dir.path(), a, d).expect("the walk");
    assert!(ancestor(&first, &second));
    assert!(ancestor(&second, &second));
    assert!(ancestor(&first, &first));
    assert!(!ancestor(&second, &first));
    // `unrelated` is not an object of this repository; the walk from `second` never meets it.
    assert!(!ancestor(&unrelated, &second));
}

/// Forty commits in a line, each a minute after the last; the last one is returned.
fn long_history(dir: &std::path::Path) -> String {
    empty_repo(dir);
    let mut tip = commit_at(dir, &[], 0);
    for minute in 1..40 {
        tip = commit_at(dir, &[&tip], minute);
    }
    tip
}

/// Plan D142 (review M-B): `is_ancestor` runs under the repository's admin lock, so it must
/// not walk the history below the ancestor it looks for. Two commits sit above `base`, forty
/// below; the walk yields the two, whether `base` is on the line or beside it. The side
/// commit is the case that walked to the root before; on the line, the old walk stopped on
/// meeting `base`. The count is of commits the walk yields: gix's paint of the hidden
/// frontier reads a little further, and stops once every queued commit is stale.
#[test]
fn is_ancestor_never_walks_below_the_ancestor() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let base = long_history(dir.path());
    let side = commit_at(dir.path(), &[&base], 41);
    let above = commit_at(dir.path(), &[&base], 42);
    let head = commit_at(dir.path(), &[&above], 43);
    let repo = super::super::open(dir.path()).expect("the repository opens");

    let (found, yielded) = ancestor_walk(&repo, &base, &head).expect("the walk");
    assert!(found, "the base is under HEAD");
    assert!(
        yielded <= 2,
        "the walk stopped at the base: {yielded} commits"
    );
    let (found, yielded) = ancestor_walk(&repo, &side, &head).expect("the walk");
    assert!(!found, "a commit beside HEAD's line is not under it");
    assert!(
        yielded <= 2,
        "the walk stopped at the fork: {yielded} commits"
    );
}

/// Plan D142 (review M-B): `merge_of` walks `HEAD`'s first-parent line down to `base`, and a
/// `base` that is not on that line — `HEAD` went a way of its own from an older commit — must
/// stop the walk where the two lines meet, not at the root forty commits further down.
#[test]
fn merge_of_never_walks_below_the_base() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let fork = long_history(dir.path());
    let base = commit_at(dir.path(), &[&fork], 41);
    let tip = commit_at(dir.path(), &[&base], 42);
    let head = commit_at(dir.path(), &[&fork], 43);
    let merge = commit_at(dir.path(), &[&base, &tip], 44);
    let repo = super::super::open(dir.path()).expect("the repository opens");

    let (found, read) = merge_walk(&repo, &head, &base, &tip).expect("the walk");
    assert_eq!(found, None, "HEAD's line holds no merge of the tip");
    assert!(read <= 1, "the walk stopped at the fork: {read} commits");
    let (found, read) = merge_walk(&repo, &merge, &base, &tip).expect("the walk");
    assert_eq!(found.as_deref(), Some(merge.as_str()), "the merge is found");
    assert!(read <= 1, "and nothing under it is read: {read} commits");
}

/// R-37 (lease blueprint §23.4): `reconcile_parent` opens the primary once per diff row, not
/// six times. The primary moved under the step (another run's commit sits on `before`), so
/// every check runs: the lookup, the ancestor walk past `before`, `HEAD`, the merge walk.
#[test]
fn reconcile_parent_opens_the_checkout_once() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let before = repo_with_one_commit(dir.path());
    let moved = commit_file(dir.path(), "g", "other run\n", "another run's work");
    let tip = commit_at(dir.path(), &[&before], 1);
    let step = htui_core::model::StepId::new();
    let merge = commit_on_head(
        dir.path(),
        &[&moved, &tip],
        &super::super::reconcile_message(step),
    );
    assert_eq!(
        super::super::head(dir.path()).expect("HEAD reads"),
        merge,
        "HEAD is on the merge"
    );

    super::super::OPENS.set(0);
    let parent =
        super::super::reconcile_parent(dir.path(), &before, &merge, step).expect("it reads");
    assert_eq!(
        parent.as_deref(),
        Some(moved.as_str()),
        "the merge's first parent"
    );
    assert_eq!(super::super::OPENS.get(), 1, "one open of the checkout");
}

/// R-37: a commit the checkout does not hold answers `None` before any commit is read (the
/// early `None`: a `find_commit` first would be an error), after the one open.
#[test]
fn reconcile_parent_opens_once_for_a_commit_it_does_not_hold() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let before = repo_with_one_commit(dir.path());
    let other = tempfile::tempdir().expect("a temporary directory");
    empty_repo(other.path());
    let elsewhere = commit_file(other.path(), "x", "elsewhere\n", "a line of its own");
    let step = htui_core::model::StepId::new();

    super::super::OPENS.set(0);
    let parent =
        super::super::reconcile_parent(dir.path(), &before, &elsewhere, step).expect("it reads");
    assert_eq!(parent, None, "the checkout does not hold it");
    assert_eq!(
        super::super::OPENS.get(),
        1,
        "one open, then the early None"
    );
}

/// R-37: `is_ancestor` and `merge_of` parse their hashes before they open the repository, so a
/// commit is its own ancestor without one and a bad hash outranks a bad path.
#[test]
fn hashes_are_read_before_the_repository_opens() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let missing = dir.path().join("no-repository-here");
    let hex = "0123456789abcdef0123456789abcdef01234567";

    assert!(super::super::is_ancestor(&missing, hex, hex).expect("no repository is needed"));
    for err in [
        super::super::is_ancestor(&missing, "zz", hex).expect_err("a bad hash"),
        super::super::merge_of(&missing, hex, hex, "zz").expect_err("a bad hash"),
    ] {
        assert!(
            matches!(&err, IsolateError::Git(text) if text.contains("is not an object id")),
            "the hash is refused before the path: {err:?}"
        );
    }
}

/// `gix::init` alone makes a repository with an unborn `HEAD`, and `before_hash` is `NOT NULL`
/// (ANA-2 `:962-963`), so there is no row to write and the mode refuses (blueprint A-4).
#[test]
fn head_of_an_unborn_repo_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    empty_repo(dir.path());
    let err = super::super::head(dir.path()).expect_err("an unborn HEAD has no hash");
    assert!(
        err.to_string()
            .starts_with("isolation refused: unborn HEAD: ")
            && err
                .to_string()
                .ends_with(" has no commit to record as before_hash"),
        "unexpected sentence: {err}"
    );
}
