//! The diff of a step across repos.
#![cfg(test)]

use super::*;

/// D54(c): several committed repos give one range per repo, `<name>:<before>..<after>`, and
/// their stats and patches under a `# repo <name>` line each, in the order of the rows.
#[tokio::test]
async fn diff_spans_every_repo_under_a_header_line() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let paths = BTreeMap::from([
        (core, core_checkout.local_path.clone()),
        (docs, docs_checkout.local_path.clone()),
    ]);
    let names = BTreeMap::from([(core, "core"), (docs, "docs")]);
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
    for tree in &prepared.trees {
        commit_file(Path::new(&tree.tree.path), "g", "the step's work\n", "work");
    }
    let rows = rows(&prepared);
    let commits = isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");

    let block = isolator
        .diff(&rows, &commits)
        .await
        .expect("the diff reads")
        .expect("both repos committed");
    let mut range = Vec::new();
    let (mut stat, mut patch) = (String::new(), String::new());
    for commit in &commits {
        let name = names[&commit.repo_id];
        let after = commit.after_hash.as_deref().expect("committed");
        let repo = &paths[&commit.repo_id];
        range.push(format!("{name}:{}..{after}", commit.before_hash));
        stat.push_str(&format!(
            "# repo {name}\n{}",
            git.diff(repo, &commit.before_hash, after, true)
                .await
                .expect("the stat reads")
        ));
        patch.push_str(&format!(
            "# repo {name}\n{}",
            git.diff(repo, &commit.before_hash, after, false)
                .await
                .expect("the patch reads")
        ));
    }
    assert_eq!(block.range, range.join(", "));
    assert_eq!(block.stat, stat);
    assert_eq!(block.diff, patch);
    assert!(block.diff.starts_with("# repo "), "{}", block.diff);

    // One committed repo is its bare range, with no header.
    let one = &commits[..1];
    let single = isolator
        .diff(&rows, one)
        .await
        .expect("the diff reads")
        .expect("one repo committed");
    assert_eq!(
        single.range,
        format!(
            "{}..{}",
            one[0].before_hash,
            one[0].after_hash.as_deref().expect("committed")
        )
    );
    assert!(
        single.diff.starts_with("diff --git a/g b/g\n"),
        "{}",
        single.diff
    );
}

/// D54(c) with D55's cap: a patch cut at 64 KiB ends in the truncation marker with no newline,
/// and the next repository's `# repo <name>` header still starts a line of its own.
#[tokio::test]
async fn a_truncated_patch_leaves_the_next_repo_header_on_its_own_line() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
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
    let big: String = (0..4096)
        .map(|line| format!("line {line} of a patch well past the cap\n"))
        .collect();
    assert!(big.len() > crate::isolate::git::DIFF_CAP);
    for tree in &prepared.trees {
        commit_file(Path::new(&tree.tree.path), "g", &big, "work");
    }
    let rows = rows(&prepared);
    let commits = isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");

    let block = isolator
        .diff(&rows, &commits)
        .await
        .expect("the diff reads")
        .expect("both repos committed");
    assert!(
        block.diff.contains("[diff truncated at 64 KiB]"),
        "the first patch overflowed the cap"
    );
    for text in [&block.stat, &block.diff] {
        let headers: Vec<usize> = text.match_indices("# repo ").map(|(at, _)| at).collect();
        assert_eq!(headers.len(), 2, "one header per repo");
        for at in headers {
            assert!(
                at == 0 || text.as_bytes()[at - 1] == b'\n',
                "a header shares a line with what precedes it: {:?}",
                &text[at.saturating_sub(40)..at + 12]
            );
        }
    }
}

/// D55: no committed row, or no usable `git`, is `None` — the diff is advisory.
#[tokio::test]
async fn diff_is_none_without_git() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let rows = vec![RunStepTree {
        run_step_id: StepId::new(),
        repo_id: core,
        mode: Isolation::Worktree,
        path: dir.path().join("nowhere").to_string_lossy().into_owned(),
        base_ref: head.clone(),
        dirty: false,
        files_changed: None,
    }];
    let committed = vec![RunStepCommit {
        run_step_id: rows[0].run_step_id,
        repo_id: core,
        before_hash: head.clone(),
        after_hash: Some(commit_file(&core_checkout.local_path, "g", "x\n", "x")),
    }];
    let without = GixIsolator::with_git(
        config(&dir.path().join("trees"), &[(core, core_checkout.clone())]),
        Err("git not on PATH".to_owned()),
    )
    .expect("the config validates");
    assert_eq!(
        without
            .diff(&rows, &committed)
            .await
            .expect("no git is not an error"),
        None
    );

    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let with = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");
    let nothing = vec![RunStepCommit {
        after_hash: None,
        ..committed[0].clone()
    }];
    assert_eq!(with.diff(&rows, &nothing).await.expect("reads"), None);
    assert_eq!(with.diff(&rows, &[]).await.expect("reads"), None);
    let unmoved = vec![RunStepCommit {
        after_hash: Some(head),
        ..committed[0].clone()
    }];
    assert_eq!(with.diff(&rows, &unmoved).await.expect("reads"), None);
}

/// D74 (blueprint A-3): a `copy` winner's post-reconcile `after_hash` is the merge commit,
/// which only the primary holds — the diff reads the copy before reconcile and the checkout
/// after.
#[tokio::test]
async fn copy_diff_after_reconcile_reads_the_checkout() {
    let Some(git) = crate::skip_without_git!() else {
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
    let captured = isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");

    let before_merge = isolator
        .diff(&rows, &captured)
        .await
        .expect("the copy holds the range")
        .expect("the step committed");
    assert_eq!(before_merge.range, format!("{head}..{after}"));
    assert_eq!(
        before_merge.diff,
        git.diff(&copy, &head, &after, false)
            .await
            .expect("the patch reads")
    );

    let reconciled = isolator
        .reconcile(step, &rows, &[])
        .await
        .expect("the copy reconciles");
    let merge = reconciled[0].after_hash.clone().expect("a merge commit");
    assert!(!crate::isolate::git::has_commit(&copy, &merge).expect("reads"));
    assert!(crate::isolate::git::has_commit(&core_path, &merge).expect("reads"));
    let after_merge = isolator
        .diff(&rows, &reconciled)
        .await
        .expect("the checkout holds the merge")
        .expect("the step committed");
    assert_eq!(after_merge.range, format!("{head}..{merge}"));
    assert_eq!(
        after_merge.diff, before_merge.diff,
        "before..merge carries the same patch as before..after"
    );
}
