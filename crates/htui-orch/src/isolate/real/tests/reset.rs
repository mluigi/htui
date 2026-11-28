//! Reset of a run's trees back to a base.
#![cfg(test)]

use super::*;

/// OQ-8: a `worktree` or `copy` retry prepares a tree of its own, so `reset` touches neither —
/// not the agent's commit, not the branch, not a file, not a ref.
#[tokio::test]
async fn reset_leaves_worktree_and_copy_trees_untouched() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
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

    let (run, step) = (RunId::new(), StepId::new());
    let worktree = isolator
        .prepare(run, step, &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let copy = isolator
        .prepare(run, step, &[docs], Isolation::Copy, None)
        .await
        .expect("the copy mode prepares");
    let mut trees = rows(&worktree);
    trees.extend(rows(&copy));
    let worktree_path = PathBuf::from(&trees[0].path);
    let copy_path = PathBuf::from(&trees[1].path);
    let worktree_tip = commit_file(&worktree_path, "g", "agent\n", "the agent commits");
    let copy_tip = commit_file(&copy_path, "g", "agent\n", "the agent commits");
    std::fs::write(worktree_path.join("f"), "unfinished\n").expect("the tree is edited");

    let before = [
        htui_refs(&core_path),
        htui_refs(&docs_path),
        htui_refs(&copy_path),
    ];
    let report = isolator.reset(step, &trees).await.expect("reset answers");

    assert_eq!(report, ResetReport::default());
    assert_eq!(
        crate::isolate::git::head(&worktree_path).expect("the worktree has a HEAD"),
        worktree_tip
    );
    assert_eq!(
        crate::isolate::git::head(&copy_path).expect("the copy has a HEAD"),
        copy_tip
    );
    assert_eq!(
        std::fs::read_to_string(worktree_path.join("f")).expect("the file reads"),
        "unfinished\n",
        "the agent's edit survives"
    );
    assert_eq!(
        std::fs::read_to_string(copy_path.join("g")).expect("the file reads"),
        "agent\n"
    );
    assert_eq!(
        [
            htui_refs(&core_path),
            htui_refs(&docs_path),
            htui_refs(&copy_path),
        ],
        before,
        "no `htui/` ref was added or moved"
    );
}

/// D92: a clean `shared_serialized` checkout the agent committed on is labelled at its `HEAD`
/// first and only then reset to the step's `base_ref`, so the commit stays reachable.
#[tokio::test]
async fn reset_labels_then_resets_a_clean_shared_checkout() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");

    let report = isolator
        .reset(step, &rows(&prepared))
        .await
        .expect("reset answers");

    assert_eq!(
        report,
        ResetReport {
            labelled: vec![(core, commit.clone())],
            refused: Vec::new(),
        }
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the checkout is back at base_ref"
    );
    assert!(!core_path.join("g").exists(), "the agent's file is gone");
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{step}"))
            .expect("the ref store reads"),
        Some(commit.clone()),
        "the label names the agent's commit"
    );
    assert!(
        crate::isolate::git::testkit::has_object(&core_path, &commit),
        "and the commit is still there to be read"
    );
    isolator.release(run).await.expect("release answers");
}

/// D121: the agent deleted a file `base_ref` tracks and an untracked file now sits at that
/// path. `is_dirty` reads the checkout as clean, but `reset --hard <base_ref>` would write the
/// base's blob over the untracked file — so the row is refused and nothing is written.
#[tokio::test]
async fn reset_refuses_an_untracked_file_at_a_path_base_ref_tracks() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let trees = rows(&prepared);
    let commit = commit_removal(&core_path, "f", "the agent deletes f");
    std::fs::write(core_path.join("f"), "the maintainer's notes\n")
        .expect("an untracked file is written at the deleted path");
    assert!(
        !crate::isolate::git::is_dirty(&core_path).expect("the status reads"),
        "the checkout reads as clean to is_dirty"
    );

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    assert_eq!(
        report,
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(
                core,
                format!(
                    "dirty_tree_not_reset: {}",
                    Path::new(&trees[0].path).display()
                )
            )],
        }
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("the file reads"),
        "the maintainer's notes\n",
        "the untracked file survives byte for byte"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        commit,
        "HEAD is unmoved"
    );
    assert!(htui_refs(&core_path).is_empty(), "no label was written");
    isolator.release(run).await.expect("release answers");
}

/// D121's other half: an untracked file at a path `base_ref` does not track survives
/// `reset --hard`, so it refuses nothing and is still there afterwards.
#[tokio::test]
async fn reset_keeps_an_untracked_file_at_a_path_base_ref_does_not_track() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");
    std::fs::write(core_path.join("notes"), "the maintainer's notes\n")
        .expect("an untracked file is written");

    let report = isolator
        .reset(step, &rows(&prepared))
        .await
        .expect("reset answers");

    assert_eq!(
        report,
        ResetReport {
            labelled: vec![(core, commit)],
            refused: Vec::new(),
        }
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head,
        "the checkout is back at base_ref"
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("notes")).expect("the file reads"),
        "the maintainer's notes\n",
        "the untracked file survives the reset"
    );
    isolator.release(run).await.expect("release answers");
}

/// Blueprint F-T: `capture` already wrote `htui/<step>` at `HEAD` (D26), and `create_branch` is
/// `MustNotExist` — `reset` finds the label rather than failing on it.
#[tokio::test]
async fn reset_finds_a_label_capture_already_wrote() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");
    let trees = rows(&prepared);
    isolator
        .capture(step, &trees)
        .await
        .expect("the step captures, writing the label");

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    assert_eq!(report.labelled, vec![(core, commit.clone())]);
    assert!(report.refused.is_empty(), "{:?}", report.refused);
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head
    );
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{step}"))
            .expect("the ref store reads"),
        Some(commit)
    );
}

/// D114: a label that already names some other commit is a refusal, and nothing is written —
/// not the label, not the reset.
#[tokio::test]
async fn reset_refuses_a_label_that_names_another_commit() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let label = format!("htui/{step}");
    crate::isolate::git::create_branch(&core_path, &label, &head)
        .expect("the label is pre-created at base_ref");
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");

    let report = isolator
        .reset(step, &rows(&prepared))
        .await
        .expect("reset answers");

    assert_eq!(
        report,
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(core, label_conflict(&label, &head, &commit))],
        }
    );
    assert_eq!(
        label_conflict(&label, &head, &commit),
        format!("label_conflict: {label} names {head}, HEAD is {commit}")
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        commit,
        "HEAD is unmoved"
    );
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &label).expect("the ref store reads"),
        Some(head),
        "and the label is where it was"
    );
    isolator.release(run).await.expect("release answers");
}

/// D92: a checkout still at its `base_ref` has nothing to put back and nothing to label.
#[tokio::test]
async fn reset_of_a_shared_checkout_at_before_hash_writes_no_label() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");

    let report = isolator
        .reset(step, &rows(&prepared))
        .await
        .expect("reset answers");

    assert_eq!(report, ResetReport::default());
    assert!(
        htui_refs(&core_path).is_empty(),
        "no `htui/` ref was written"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head
    );
    isolator.release(run).await.expect("release answers");
}

/// OQ-7: a `local` checkout that is dirty **now** may hold the maintainer's edits, and is
/// refused before anything is read further — no `git` binary needed to say so.
#[tokio::test]
async fn reset_refuses_a_live_dirty_local_checkout_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = without_git(&dir.path().join("trees"), &[(core, core_checkout)]);

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Local, None)
        .await
        .expect("local prepares");
    let trees = rows(&prepared);
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");
    std::fs::write(core_path.join("f"), "the maintainer is mid-edit\n")
        .expect("the checkout is dirtied");

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    assert_eq!(
        report,
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(
                core,
                format!(
                    "dirty_tree_not_reset: {}",
                    Path::new(&trees[0].path).display()
                )
            )],
        }
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("the file reads"),
        "the maintainer is mid-edit\n",
        "the edit survives byte for byte"
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        commit,
        "HEAD is unmoved"
    );
    assert!(htui_refs(&core_path).is_empty(), "no label was written");
}

/// Blueprint A-6: a clean `local` checkout whose `HEAD` moved is the maintainer's own branch,
/// and `reset --hard` would move it backwards under them — refused, and nothing written.
#[tokio::test]
async fn reset_refuses_a_local_checkout_whose_head_moved() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = without_git(&dir.path().join("trees"), &[(core, core_checkout)]);

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Local, None)
        .await
        .expect("local prepares");
    let trees = rows(&prepared);
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    let path = PathBuf::from(&trees[0].path);
    assert_eq!(
        report,
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(core, local_moved(&path, &commit, &head))],
        }
    );
    assert_eq!(
        local_moved(&path, &commit, &head),
        format!(
            "local_moved: {} at {commit}, before_hash {head}",
            path.display()
        )
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        commit,
        "HEAD is unmoved"
    );
    assert!(htui_refs(&core_path).is_empty(), "no label was written");
}

/// A clean `local` checkout still at its `base_ref` is vacuously reset: nothing to do, and no
/// binary needed to find that out.
#[tokio::test]
async fn reset_of_a_local_checkout_at_before_hash_is_empty() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = without_git(&dir.path().join("trees"), &[(core, core_checkout)]);

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Local, None)
        .await
        .expect("local prepares");

    let report = isolator
        .reset(step, &rows(&prepared))
        .await
        .expect("reset answers");

    assert_eq!(report, ResetReport::default());
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head
    );
}

/// D92's all-or-nothing: one dirty repository refuses the whole reset, so the clean, moved one
/// beside it is neither labelled nor reset.
#[tokio::test]
async fn reset_is_all_or_nothing_across_repos() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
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

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core, docs], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let trees = rows(&prepared);
    let commit = commit_file(&core_path, "g", "agent\n", "the agent commits");
    std::fs::write(docs_path.join("f"), "uncommitted\n").expect("docs is dirtied");

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    let docs_row = trees
        .iter()
        .find(|row| row.repo_id == docs)
        .expect("docs has a row");
    assert_eq!(
        report,
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(
                docs,
                format!(
                    "dirty_tree_not_reset: {}",
                    Path::new(&docs_row.path).display()
                )
            )],
        }
    );
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        commit,
        "the clean repository was not reset"
    );
    assert!(htui_refs(&core_path).is_empty(), "nor labelled");
    assert_eq!(
        std::fs::read_to_string(docs_path.join("f")).expect("the file reads"),
        "uncommitted\n"
    );
    isolator.release(run).await.expect("release answers");
}

/// Plan D138's sentence, byte for byte: one `(repo, path, head, base)` per row already reset.
#[test]
fn already_reset_names_every_row_and_where_it_was() {
    let (a, b) = (RepoId::new(), RepoId::new());
    assert_eq!(
        already_reset(&[
            (a, Path::new("/src/core"), "h1", "b1"),
            (b, Path::new("/src/docs"), "h2", "b2"),
        ]),
        format!("already reset: {a} /src/core from h1 to b1, {b} /src/docs from h2 to b2")
    );
}

/// R-32b: an `Io` failure part way through keeps its variant and kind, so
/// `git::is_lock_error` still reads a held lock as one, with the rows appended to its text.
#[test]
fn part_way_keeps_an_io_error_as_io() {
    use std::io::{Error, ErrorKind};

    use crate::isolate::IsolateError;

    let repo = RepoId::new();
    let done = [(
        repo,
        PathBuf::from("/src/core"),
        "h1".to_owned(),
        "b1".to_owned(),
    )];
    let err = part_way(
        IsolateError::Io(Error::new(ErrorKind::AlreadyExists, "held")),
        &done,
    );
    let IsolateError::Io(io) = &err else {
        panic!("an `Io` failure stays `Io`: {err:?}");
    };
    assert_eq!(io.kind(), ErrorKind::AlreadyExists);
    let named = already_reset(&[(repo, Path::new("/src/core"), "h1", "b1")]);
    assert!(
        io.to_string().ends_with(&named),
        "the rows are appended: {io}"
    );
    assert!(crate::isolate::git::is_lock_error(&err));

    // Nothing reset yet: the error comes back untouched.
    let err = part_way(
        IsolateError::Io(Error::new(ErrorKind::AlreadyExists, "held")),
        &[],
    );
    let IsolateError::Io(io) = &err else {
        panic!("an `Io` failure stays `Io`: {err:?}");
    };
    assert_eq!(io.kind(), ErrorKind::AlreadyExists);
    assert_eq!(io.to_string(), "held");
}

/// Plan D138 (review L1): `core` is labelled and reset, then `docs`'s `reset --hard` fails on
/// a held `index.lock`. The error still fails the call — the engine takes D93's path with its
/// text — but it now names `core` as already reset, from its commit to its base, rather than
/// letting the note say no tree was touched.
#[tokio::test]
async fn a_reset_that_fails_part_way_names_the_rows_already_reset() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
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

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core, docs], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let trees = rows(&prepared);
    let core_commit = commit_file(&core_path, "g", "agent\n", "the agent commits");
    let docs_commit = commit_file(&docs_path, "g", "agent\n", "the agent commits");
    assert_eq!(trees[0].repo_id, core, "core's row is reset first");
    let lock = docs_path.join(".git").join("index.lock");
    std::fs::write(&lock, "").expect("docs's index is held");

    let err = isolator
        .reset(step, &trees)
        .await
        .expect_err("docs's reset --hard fails");
    std::fs::remove_file(&lock).expect("the index is let go");

    let text = err.to_string();
    let named = already_reset(&[(
        core,
        Path::new(&trees[0].path),
        &core_commit,
        &trees[0].base_ref,
    )]);
    assert!(text.starts_with("git: "), "still a git failure: {text}");
    assert!(text.contains("index.lock"), "the cause is kept: {text}");
    assert!(text.ends_with(&format!("; {named}")), "{text}");
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        trees[0].base_ref,
        "core was reset"
    );
    assert_eq!(
        crate::isolate::git::head(&docs_path).expect("the checkout has a HEAD"),
        docs_commit,
        "docs was not"
    );
    isolator.release(run).await.expect("release answers");
}

/// OQ-8, scoped: `reset` never reads a `worktree`/`copy` row's path, so a tree that vanished —
/// or a repository this box has no checkout of — is not an error.
#[tokio::test]
async fn reset_never_reads_a_worktree_or_copy_path() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let isolator = without_git(&dir.path().join("trees"), &[]);
    let step = StepId::new();
    let trees = [Isolation::Worktree, Isolation::Copy].map(|mode| RunStepTree {
        run_step_id: step,
        repo_id: RepoId::new(),
        mode,
        path: dir
            .path()
            .join("vanished")
            .join(format!("{mode:?}"))
            .to_string_lossy()
            .into_owned(),
        base_ref: "0".repeat(40),
        dirty: false,
        files_changed: None,
    });

    let report = isolator.reset(step, &trees).await.expect("reset answers");

    assert_eq!(report, ResetReport::default());
}
