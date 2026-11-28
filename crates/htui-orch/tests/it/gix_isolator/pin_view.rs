//! The `pin_view` topic of `gix_isolator`.

use super::*;

/// MOD-166 D7: `paths_at` answers those paths the commit's tree holds (a file, a nested file, a
/// directory), in the order asked; a path the commit lacks, one below a file and one the next
/// commit removed are dropped. A commit the checkout lacks, and a repo with no checkout here,
/// answer none.
#[tokio::test]
async fn paths_at_answers_the_paths_the_commit_holds() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let core = &fix.core.path;
    std::fs::create_dir_all(core.join("src/engine")).expect("the directories are made");
    std::fs::write(core.join("src/engine/capture.rs"), "fn capture() {}\n")
        .expect("the file is written");
    std::fs::write(core.join("gone.rs"), "gone\n").expect("the file is written");
    git_ok(&git, core, &["add", "src/engine/capture.rs", "gone.rs"]).await;
    git_ok(&git, core, &["commit", "-q", "-m", "nested"]).await;
    let pinned = head_of(&git, core).await;
    git_ok(&git, core, &["rm", "-q", "gone.rs"]).await;
    git_ok(&git, core, &["commit", "-q", "-m", "removed"]).await;
    let later = head_of(&git, core).await;

    let asked: Vec<String> = [
        "src/engine/capture.rs",
        "missing.rs",
        "f",
        "f/below_a_file.rs",
        "src/engine",
        "gone.rs",
    ]
    .map(str::to_owned)
    .to_vec();
    assert_eq!(
        fix.isolator
            .paths_at(fix.core.id, &pinned, &asked)
            .await
            .expect("the read runs"),
        ["src/engine/capture.rs", "f", "src/engine", "gone.rs"]
    );
    assert_eq!(
        fix.isolator
            .paths_at(fix.core.id, &later, &asked)
            .await
            .expect("the read runs"),
        ["src/engine/capture.rs", "f", "src/engine"],
        "the later commit removed `gone.rs`"
    );
    assert_eq!(
        fix.isolator
            .paths_at(fix.docs.id, &pinned, &asked)
            .await
            .expect("the read runs"),
        Vec::<String>::new(),
        "`docs` does not hold `core`'s commit"
    );
    assert_eq!(
        fix.isolator
            .paths_at(RepoId::new(), &pinned, &asked)
            .await
            .expect("no checkout is not an error"),
        Vec::<String>::new(),
        "a repo with no checkout here"
    );
}

/// MOD-166 D8: `pin_view` answers the default branch's head and the diff of the pinned paths
/// since the pin: empty while the paths are untouched (however far the branch moved elsewhere),
/// the unified patch once one changed.
#[tokio::test]
async fn pin_view_answers_the_head_and_the_diff_of_the_pinned_paths() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let core = &fix.core.path;
    let pinned = fix.core.head.clone();
    let paths = vec!["f".to_owned()];

    let same = fix
        .isolator
        .pin_view(fix.core.id, "main", &pinned, &paths)
        .await
        .expect("the read runs")
        .expect("the checkout holds the pin");
    assert_eq!(
        same,
        PinView {
            head: pinned.clone(),
            diff: String::new(),
            truncated: false
        }
    );

    let elsewhere = commit_file(core, "other.txt", "elsewhere\n", "another file");
    let moved = fix
        .isolator
        .pin_view(fix.core.id, "main", &pinned, &paths)
        .await
        .expect("the read runs")
        .expect("the checkout holds the pin");
    assert_eq!(moved.head, elsewhere, "the head moved");
    assert_eq!(moved.diff, "", "the pinned path did not");
    assert!(!moved.truncated);

    let changed = commit_file(core, "f", "second\n", "f changed");
    let view = fix
        .isolator
        .pin_view(fix.core.id, "main", &pinned, &paths)
        .await
        .expect("the read runs")
        .expect("the checkout holds the pin");
    assert_eq!(view.head, changed);
    assert!(view.diff.contains("diff --git a/f b/f"), "{}", view.diff);
    assert!(view.diff.contains("-first\n"), "{}", view.diff);
    assert!(view.diff.contains("+second\n"), "{}", view.diff);
    assert!(!view.diff.contains("other.txt"), "only the pinned paths");
    assert!(!view.truncated);
    assert_eq!(head_of(&git, core).await, changed);

    let none = fix
        .isolator
        .pin_view(fix.core.id, "main", &pinned, &[])
        .await
        .expect("the read runs")
        .expect("the checkout holds the pin");
    assert_eq!(
        (none.head.as_str(), none.diff.as_str()),
        (changed.as_str(), "")
    );
}

/// MOD-166 D8: a pinned commit the checkout lacks, a default branch it lacks and a repo with no
/// checkout here all answer `None`: the model never writes a stamp it could not check.
#[tokio::test]
async fn pin_view_is_none_without_a_checkout_the_commit_or_the_branch() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let paths = vec!["f".to_owned()];
    // The fixtures' first commits are the same commit, so pin a later one only `core` holds.
    let pinned = commit_file(&fix.core.path, "f", "second\n", "only core has it");
    let absent = "a".repeat(40);

    assert_eq!(
        fix.isolator
            .pin_view(fix.core.id, "main", &absent, &paths)
            .await
            .expect("a missing commit is not an error"),
        None
    );
    assert_eq!(
        fix.isolator
            .pin_view(fix.docs.id, "main", &pinned, &paths)
            .await
            .expect("`docs` does not hold `core`'s commit"),
        None
    );
    assert_eq!(
        fix.isolator
            .pin_view(RepoId::new(), "main", &pinned, &paths)
            .await
            .expect("no checkout is not an error"),
        None
    );
    assert_eq!(
        fix.isolator
            .pin_view(fix.core.id, "no-such-branch", &pinned, &paths)
            .await
            .expect("no such branch is not an error"),
        None
    );
}

/// MOD-166 D8: a diff over `PIN_VIEW_DIFF_MAX` is cut and says so.
#[tokio::test]
async fn pin_view_cuts_an_over_cap_diff_and_says_so() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let pinned = fix.core.head.clone();
    let big: String = (0..PIN_VIEW_DIFF_MAX)
        .map(|n| format!("line {n}\n"))
        .collect();
    commit_file(&fix.core.path, "big.txt", &big, "a big file");
    let paths = vec!["big.txt".to_owned()];

    let view = fix
        .isolator
        .pin_view(fix.core.id, "main", &pinned, &paths)
        .await
        .expect("the read runs")
        .expect("the checkout holds the pin");
    assert!(view.truncated);
    assert!(view.diff.len() <= PIN_VIEW_DIFF_MAX, "{}", view.diff.len());
    assert!(view.diff.starts_with("diff --git a/big.txt b/big.txt"));
}
