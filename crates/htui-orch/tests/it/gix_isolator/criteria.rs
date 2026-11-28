//! The `criteria` topic of `gix_isolator`.

use super::*;

/// ANA-2 §12 criterion 11 (`docs/ANA-2.md:2115`): a `worktree` step over two repositories gets one
/// tree per repository, both outside every managed checkout, both recorded.
#[tokio::test]
async fn criterion_11_a_worktree_step_on_two_repos() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    // Both trees are committed to, which is what keeps both alive past `capture`: D27 removes a
    // `worktree` tree the step left clean and without a commit, and the criterion asks `git
    // worktree list` to show them.
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core", "docs"],
        phases: &[],
    };
    let run = fix.start(&sink).await;
    let step = fix.parked(run).await;

    let trees = fix
        .orch
        .store
        .step_trees(step.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(trees.len(), 2, "one tree per repo in scope: {trees:?}");
    for tree in &trees {
        assert_eq!(tree.mode, Isolation::Worktree);
        let path = PathBuf::from(&tree.path);
        assert!(
            path.starts_with(fix.canonical_root()),
            "every tree is under the scratch root: {path:?}"
        );
        assert!(
            !path.starts_with(&fix.core.path) && !path.starts_with(&fix.docs.path),
            "and inside neither managed checkout (invariant 4): {path:?}"
        );
        assert!(path.join(".git").exists(), "the tree checked out: {path:?}");
    }

    let commits = fix
        .orch
        .store
        .step_commits(step.id)
        .await
        .expect("MemStore never fails a read");
    let mut bases: Vec<(RepoId, String)> = commits
        .iter()
        .map(|row| (row.repo_id, row.before_hash.clone()))
        .collect();
    bases.sort();
    let mut expected = vec![
        (fix.core.id, fix.core.head.clone()),
        (fix.docs.id, fix.docs.head.clone()),
    ];
    expected.sort();
    assert_eq!(
        bases, expected,
        "each `before_hash` is its repository's own `HEAD`"
    );

    // Plan D33: `upsert_step_tree` writes the primary's path to `run_step.isolation_path`.
    let primary = trees
        .iter()
        .find(|tree| tree.repo_id == fix.core.id)
        .expect("the primary has a tree");
    assert_eq!(
        fix.steps(run)
            .await
            .into_iter()
            .find(|row| row.id == step.id)
            .and_then(|row| row.isolation_path),
        Some(primary.path.clone())
    );

    // The oracle: the binary that wrote the entries, asked what it believes.
    for (checkout, repo_name) in [(&fix.core, "core"), (&fix.docs, "docs")] {
        let listed = worktree_list(&git, &checkout.path).await;
        // The main checkout's own directory is also named `core`/`docs`, so the entry is found by
        // "under the scratch root" and not by its last component.
        let entry = listed
            .iter()
            .find(|entry| {
                entry.path.starts_with(fix.canonical_root()) && entry.path.ends_with(repo_name)
            })
            .unwrap_or_else(|| panic!("`git` lists the tree it made: {listed:?}"));
        assert_eq!(
            entry.branch.as_deref(),
            Some(format!("refs/heads/htui/{}", step.id).as_str()),
            "D23 branches the tree at `htui/<step_id>`"
        );
        assert_eq!(
            entry.locked.as_deref(),
            Some(format!("htui run {run}").as_str()),
            "D23 locks it with the run in the reason"
        );
    }
}

/// ANA-2 §12 criterion 12 (`docs/ANA-2.md:2118`), its record half: a `local` step over a dirty
/// checkout records `dirty = true` and the checkout's own `HEAD`.
///
/// **No `git` needed**: `local` reads the checkout and creates nothing, which is exactly what
/// makes it the mode a box without `git` can still walk. The sweep that acts on `dirty = true` is
/// milestone 5's and is not asserted here.
#[tokio::test]
async fn criterion_12_a_local_step_on_a_dirty_tree() {
    let fix = Fixture::new(Isolation::Local, None).await;
    std::fs::write(fix.core.path.join("f"), "edited by a human\n")
        .expect("the tracked file is writable");

    let run = fix.start(&fix.orch).await;
    let step = fix.parked(run).await;

    let trees = fix
        .orch
        .store
        .step_trees(step.id)
        .await
        .expect("MemStore never fails a read");
    let core = trees
        .iter()
        .find(|tree| tree.repo_id == fix.core.id)
        .expect("the primary has a row");
    assert_eq!(core.mode, Isolation::Local);
    assert_eq!(
        PathBuf::from(&core.path),
        fix.core.path,
        "`local` is the maintainer's own checkout, not a scratch tree"
    );
    assert!(
        core.dirty,
        "a modified tracked file is recorded, never reset"
    );
    assert_eq!(core.base_ref, fix.core.head);

    let docs = trees
        .iter()
        .find(|tree| tree.repo_id == fix.docs.id)
        .expect("the second repo has a row");
    assert!(!docs.dirty, "nothing touched `docs`");

    let commits = fix
        .orch
        .store
        .step_commits(step.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        commits
            .iter()
            .find(|row| row.repo_id == fix.core.id)
            .map(|row| row.before_hash.clone()),
        Some(fix.core.head.clone())
    );
    assert!(
        !fix.root.join(run.to_string()).exists(),
        "`local` creates nothing under the scratch root"
    );
}

/// ANA-2 §12 criterion 13 (`docs/ANA-2.md:2120`): cancelling a run removes every tree it made and
/// leaves the managed checkouts exactly as it found them — merge included.
#[tokio::test]
async fn criterion_13_cancel_removes_every_tree() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    // Only the primary is committed to, so `docs`'s clean no-commit tree is removed at `capture`
    // (D27) and its reconcile is the identity — the shape the criterion's "leaves the managed
    // repo's own tree untouched" half is easiest to read on.
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &[],
    };

    let run = fix.start(&sink).await;
    let prd = fix.parked(run).await;
    assert_eq!(prd.position, 0);

    // Approving `prd` runs plan D25's reconcile: the step's branch is merged `--no-ff` into the
    // primary checkout, which is the one thing in this milestone that moves a managed repository.
    fix.dispatch(
        &sink,
        Command::AnswerGate {
            run,
            step: prd.id,
            answer: GateAnswer::Approved,
        },
    )
    .await
    .expect("`prd` produced its document");

    let merged = head_of(&git, &fix.core.path).await;
    assert_ne!(
        merged, fix.core.head,
        "the winner's commit reached the primary checkout (ANA-2 `:987-988`)"
    );
    assert_eq!(
        head_of(&git, &fix.docs.path).await,
        fix.docs.head,
        "`docs` had no commit, so its reconcile was the identity"
    );

    let parked = fix.parked(run).await;
    assert_eq!(parked.position, 1, "the walk advanced and parked at `plan`");

    let outcome = fix
        .dispatch(&sink, Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );

    assert!(
        !fix.root.join(run.to_string()).exists(),
        "the run's whole scratch directory is gone (blueprint F-Q)"
    );
    for checkout in [&fix.core, &fix.docs] {
        let listed = worktree_list(&git, &checkout.path).await;
        for entry in &listed {
            assert!(
                !entry.path.starts_with(fix.canonical_root()),
                "no entry under the scratch root survives: {entry:?}"
            );
            assert!(
                entry
                    .branch
                    .as_deref()
                    .is_none_or(|branch| !branch.starts_with("refs/heads/htui/")),
                "and no `htui/` branch is left checked out anywhere: {entry:?}"
            );
        }
    }
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        merged,
        "cleanup moves no managed checkout"
    );
    assert_eq!(head_of(&git, &fix.docs.path).await, fix.docs.head);
    assert_eq!(
        porcelain_status(&git, &fix.core.path).await,
        "",
        "and leaves it clean"
    );
    assert_eq!(porcelain_status(&git, &fix.docs.path).await, "");
}

/// Plan D30 end to end: the phase's `verify_command` runs in the **primary repo's tree**, and the
/// `command_run` row names that tree.
#[tokio::test]
async fn a_verify_command_runs_in_the_primary_tree() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    // `f` is `repo_with_one_commit`'s file and exists only inside a checkout, so a `pass` proves
    // where the shell ran as well as that it ran.
    let fix = Fixture::new(Isolation::Worktree, Some("test -f f")).await;
    let run = fix.start(&fix.orch).await;
    let step = fix.parked(run).await;

    assert_eq!(step.verify_outcome, Some(VerifyOutcome::Pass));
    assert_eq!(step.verify_exit_code, Some(0));

    let rows = fix
        .orch
        .store
        .command_runs(step.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(rows.len(), 1, "one verify, one row: {rows:?}");
    let primary = fix
        .orch
        .store
        .step_trees(step.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|tree| tree.repo_id == fix.core.id)
        .expect("the primary has a tree");
    assert_eq!(
        (
            rows[0].class.as_str(),
            rows[0].cwd.as_str(),
            rows[0].exit_code
        ),
        (VERIFY_CLASS, primary.path.as_str(), Some(0)),
        "ANA-2 `:491-493`: the step's own tree for the project's primary repo"
    );
}
