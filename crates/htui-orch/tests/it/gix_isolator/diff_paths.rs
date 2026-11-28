//! The `diff_paths` topic of `gix_isolator`.

use super::*;

/// Plan D136 (review H4): rule P admits two isolated runs on one repository when their paths are
/// disjoint, so both start from the same base and the second to reconcile finds the primary
/// already moved — by the first one's merge. The base is an ancestor of that `HEAD` and the
/// primary is clean, so the second is merged on top: two merges on the primary, each run's file
/// in its tree.
#[tokio::test]
async fn two_disjoint_isolated_runs_on_one_repo_both_reconcile() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, a_tip, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, b_tip, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    assert_eq!(a_rows[0].base_ref, fix.core.head);
    assert_eq!(
        b_rows[0].base_ref, fix.core.head,
        "both runs start from one base"
    );

    let first = fix
        .isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let m1 = head_of(&git, &fix.core.path).await;
    let second = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles on top of the first one's merge");
    let m2 = head_of(&git, &fix.core.path).await;

    assert_eq!(first[0].after_hash.as_deref(), Some(m1.as_str()));
    assert_eq!(second[0].after_hash.as_deref(), Some(m2.as_str()));
    assert_eq!(
        second[0].before_hash, fix.core.head,
        "the row's base is unchanged"
    );
    assert_eq!(
        merges(&git, &fix.core.path).await,
        vec![
            vec![m2.clone(), m1.clone(), b_tip],
            vec![m1, fix.core.head.clone(), a_tip],
        ],
        "two merges, the second on top of the first"
    );
    assert_eq!(
        std::fs::read_to_string(fix.core.path.join("a.txt")).expect("run a's file"),
        "run a\n"
    );
    assert_eq!(
        std::fs::read_to_string(fix.core.path.join("b.txt")).expect("run b's file"),
        "run b\n"
    );
    assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
}

/// Plan D141 (review M-A): the second run's merge sits on the first one's, so its row reads
/// `(base, merge)` and `base..merge` holds both runs' files. The diff a retry reads as its
/// `previous_diff` is this step's own: the merge against its first parent, naming `b.txt` only.
#[tokio::test]
async fn a_merge_onto_a_moved_primary_diffs_only_its_own_paths() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let m1 = head_of(&git, &fix.core.path).await;
    let second = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles on top of the first one's merge");
    let m2 = head_of(&git, &fix.core.path).await;

    let diff = fix
        .isolator
        .diff(&b_rows, &second)
        .await
        .expect("the diff reads")
        .expect("the second run committed");
    assert_eq!(diff.range, format!("{m1}..{m2}"), "the merge's own range");
    assert!(diff.stat.contains("b.txt"), "its own path: {}", diff.stat);
    assert!(
        !diff.stat.contains("a.txt") && !diff.diff.contains("a.txt"),
        "never the other run's path: {}",
        diff.diff
    );
}

/// MOD-9 D119: a worktree step's committed paths, one row per file, keyed by the repo.
#[tokio::test]
async fn changed_paths_of_a_worktree_step_names_its_committed_paths() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let step = StepId::new();
    let prepared = fix
        .isolator
        .prepare(
            RunId::new(),
            step,
            &[fix.core.id],
            Isolation::Worktree,
            None,
        )
        .await
        .expect("the worktree mode prepares");
    let rows: Vec<RunStepTree> = prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect();
    commit_file(
        Path::new(&rows[0].path),
        "a.txt",
        "a\n",
        "the step commits a",
    );
    commit_file(
        Path::new(&rows[0].path),
        "b.txt",
        "b\n",
        "the step commits b",
    );
    let commits = fix
        .isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");

    assert_eq!(
        fix.isolator
            .changed_paths(&rows, &commits)
            .await
            .expect("the changed paths read"),
        ChangedPaths {
            paths: vec![
                (fix.core.id, "a.txt".to_owned()),
                (fix.core.id, "b.txt".to_owned()),
            ],
            truncated: false,
        }
    );
}

/// MOD-9 D119 over plan D141: a reconcile merge onto a moved primary names only its own paths,
/// read from the merge's first parent exactly as `diff` reads it.
#[tokio::test]
async fn changed_paths_of_a_reconcile_merge_uses_the_first_parent() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let second = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles on top of the first one's merge");

    assert_eq!(
        fix.isolator
            .changed_paths(&b_rows, &second)
            .await
            .expect("the changed paths read"),
        ChangedPaths {
            paths: vec![(fix.core.id, "b.txt".to_owned())],
            truncated: false,
        },
        "the merge's own path, never the other run's `a.txt`"
    );
}

/// Plan D146 (review M2): a later run's merge moves `HEAD` past the middle one's, which is then
/// neither `HEAD` nor its first parent. The middle run's diff is still its own merge against that
/// merge's first parent, naming `b.txt` only, and so it stays on a detached `HEAD` as well.
#[tokio::test]
async fn a_merge_with_head_moved_past_it_diffs_only_its_own_paths() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    let (c, _, c_rows) = committed_worktree_step(&fix, "c.txt", "run c\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let m1 = head_of(&git, &fix.core.path).await;
    let second = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles on top of the first one's merge");
    let m2 = head_of(&git, &fix.core.path).await;
    fix.isolator
        .reconcile(c, &c_rows, &[])
        .await
        .expect("the third run reconciles on top of the second one's merge");
    let m3 = head_of(&git, &fix.core.path).await;
    assert_ne!(m3, m2, "HEAD moved past the second run's merge");

    for head in ["on the branch", "detached"] {
        if head == "detached" {
            git_out(&git, &fix.core.path, &["checkout", "-q", "--detach"]).await;
        }
        let diff = fix
            .isolator
            .diff(&b_rows, &second)
            .await
            .expect("the diff reads")
            .expect("the second run committed");
        assert_eq!(
            diff.range,
            format!("{m1}..{m2}"),
            "the merge's own range, HEAD {head}"
        );
        assert!(diff.stat.contains("b.txt"), "its own path: {}", diff.stat);
        assert!(
            !diff.stat.contains("a.txt") && !diff.diff.contains("a.txt"),
            "never the earlier run's path, HEAD {head}: {}",
            diff.diff
        );
        assert!(
            !diff.stat.contains("c.txt") && !diff.diff.contains("c.txt"),
            "never the later run's path, HEAD {head}: {}",
            diff.diff
        );
    }
}

/// Plan D146 (R-33): an agent's branch that ends in a two-parent commit it made itself, with D25's
/// `htui: reconcile <step>` message, is not htui's merge: it is not on the primary's first-parent
/// line. Its row still diffs `before..after`, so the agent's earlier commit stays in the diff.
#[tokio::test]
async fn an_agent_branch_ending_in_a_spoofed_reconcile_merge_still_diffs_from_its_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let step = StepId::new();
    let prepared = fix
        .isolator
        .prepare(
            RunId::new(),
            step,
            &[fix.core.id],
            Isolation::Worktree,
            None,
        )
        .await
        .expect("the worktree mode prepares");
    let rows: Vec<RunStepTree> = prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect();
    let tree = Path::new(&rows[0].path);
    commit_file(tree, "agent.txt", "the agent's work\n", "the agent commits");
    let message = format!("htui: reconcile {step}");
    let spoof = git_out(
        &git,
        tree,
        &[
            "-c",
            "user.name=agent",
            "-c",
            "user.email=agent@example.invalid",
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-p",
            &fix.core.head,
            "-m",
            &message,
        ],
    )
    .await;
    git_out(&git, tree, &["update-ref", "HEAD", &spoof]).await;
    let commits = fix
        .isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    assert_eq!(
        commits[0].after_hash.as_deref(),
        Some(spoof.as_str()),
        "the branch ends in the spoofed merge"
    );

    let diff = fix
        .isolator
        .diff(&rows, &commits)
        .await
        .expect("the diff reads")
        .expect("the step committed");
    assert_eq!(
        diff.range,
        format!("{}..{spoof}", fix.core.head),
        "the row's own range, not the spoof's first parent"
    );
    assert!(
        diff.stat.contains("agent.txt"),
        "the agent's earlier commit stays in the diff: {}",
        diff.stat
    );
}

/// Plan D146 (R-33, verifier round): under `local` and `shared_serialized` the agent commits
/// onto the checkout itself, so a spoofed `htui: reconcile <step>` merge it makes *is* on the
/// primary's first-parent line. Those modes never merge at reconcile, so no row of theirs is
/// htui's merge and each still diffs `before..after`.
#[tokio::test]
async fn an_in_place_spoofed_reconcile_merge_still_diffs_from_its_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    for mode in [Isolation::Local, Isolation::SharedSerialized] {
        let fix = Fixture::new(mode, None).await;
        let step = StepId::new();
        let prepared = fix
            .isolator
            .prepare(RunId::new(), step, &[fix.core.id], mode, None)
            .await
            .expect("the in-place mode prepares");
        let rows: Vec<RunStepTree> = prepared
            .trees
            .iter()
            .map(|tree| tree.tree.clone())
            .collect();
        let tree = Path::new(&rows[0].path);
        commit_file(tree, "agent.txt", "the agent's work\n", "the agent commits");
        let message = format!("htui: reconcile {step}");
        let spoof = git_out(
            &git,
            tree,
            &[
                "-c",
                "user.name=agent",
                "-c",
                "user.email=agent@example.invalid",
                "commit-tree",
                "HEAD^{tree}",
                "-p",
                "HEAD",
                "-p",
                &fix.core.head,
                "-m",
                &message,
            ],
        )
        .await;
        git_out(&git, tree, &["update-ref", "HEAD", &spoof]).await;
        let commits = fix
            .isolator
            .capture(step, &rows)
            .await
            .expect("the step captures");
        assert_eq!(
            commits[0].after_hash.as_deref(),
            Some(spoof.as_str()),
            "{mode:?}: the checkout ends in the spoofed merge"
        );

        let diff = fix
            .isolator
            .diff(&rows, &commits)
            .await
            .expect("the diff reads")
            .expect("the step committed");
        assert_eq!(
            diff.range,
            format!("{}..{spoof}", fix.core.head),
            "{mode:?}: the row's own range, not the spoof's first parent"
        );
        assert!(
            diff.stat.contains("agent.txt"),
            "{mode:?}: the agent's earlier commit stays in the diff: {}",
            diff.stat
        );
    }
}

/// Plan D147/D148 (R-33): a primary whose own config sets `merge.log=true` would have `git merge`
/// append a shortlog body to D25's message. `merge_no_ff` turns it off, so the merge's message is
/// exactly `htui: reconcile <step>`, and the second run's merge still diffs from its first parent.
#[tokio::test]
async fn a_primary_with_merge_log_still_diffs_a_moved_primary_merge_from_its_first_parent() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    git_out(&git, &fix.core.path, &["config", "merge.log", "true"]).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let m1 = head_of(&git, &fix.core.path).await;
    let second = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles on top of the first one's merge");
    let m2 = head_of(&git, &fix.core.path).await;

    let diff = fix
        .isolator
        .diff(&b_rows, &second)
        .await
        .expect("the diff reads")
        .expect("the second run committed");
    assert_eq!(diff.range, format!("{m1}..{m2}"), "the merge's own range");
    assert!(
        !diff.stat.contains("a.txt"),
        "never the other run's path: {}",
        diff.stat
    );
    assert_eq!(
        git_out(&git, &fix.core.path, &["log", "-1", "--format=%B", &m2]).await,
        format!("htui: reconcile {b}"),
        "D25's message, with no shortlog body"
    );
}

/// Plan D136's in-process race: rule P admits two isolated runs on one repository, and one
/// process may reconcile both at once. Without D70's admin lock held from the `HEAD` read to the
/// merge's post-condition, B can read `HEAD` at the base, A merge, and B's merge land on A's — B's
/// `[HEAD read, after]` post-condition then fails and B parks although its merge is on the
/// primary. Driven concurrently many times, both reconciles answer, and every round adds exactly
/// two merges, one on top of the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_disjoint_isolated_runs_reconciled_concurrently_both_merge() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    for round in 0..20 {
        let base = head_of(&git, &fix.core.path).await;
        let (a, a_tip, a_rows) =
            committed_worktree_step(&fix, &format!("a{round}.txt"), "run a\n").await;
        let (b, b_tip, b_rows) =
            committed_worktree_step(&fix, &format!("b{round}.txt"), "run b\n").await;
        let before = merges(&git, &fix.core.path).await;

        let (first, second) = tokio::join!(
            fix.isolator.reconcile(a, &a_rows, &[]),
            fix.isolator.reconcile(b, &b_rows, &[]),
        );
        let first = first.unwrap_or_else(|err| panic!("round {round}: run a reconciles: {err}"));
        let second = second.unwrap_or_else(|err| panic!("round {round}: run b reconciles: {err}"));

        let merged = merges(&git, &fix.core.path).await;
        assert_eq!(merged.len(), before.len() + 2, "round {round}: two merges");
        assert_eq!(merged[2..], before[..], "round {round}: on top of the last");
        let (top, under) = (&merged[0], &merged[1]);
        assert_eq!(
            top[1], under[0],
            "round {round}: one merge on top of the other"
        );
        assert_eq!(under[1], base, "round {round}: the lower one on the base");
        let mut tips = vec![top[2].clone(), under[2].clone()];
        tips.sort();
        let mut expected = vec![a_tip, b_tip];
        expected.sort();
        assert_eq!(tips, expected, "round {round}: one merge per run");
        let mut answered = vec![
            first[0].after_hash.clone().expect("run a merged"),
            second[0].after_hash.clone().expect("run b merged"),
        ];
        answered.sort();
        let mut made = vec![top[0].clone(), under[0].clone()];
        made.sort();
        assert_eq!(
            answered, made,
            "round {round}: each run answers its own merge"
        );
        assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
    }
}

/// Plan D136 across processes, where D70's lock does not reach: a second process merged run A
/// between this process's `HEAD` read and its merge of run B, so B's merge landed on A's and its
/// post-condition failed — B parked with its merge on the primary. That landed merge is built
/// here by hand (the interleaving has no deterministic seam across processes); B's later
/// reconcile, in a process of its own as a sweep's would be, finds it through `merge_of` as
/// `HEAD`'s merge of B's tip and answers it instead of merging again.
#[tokio::test]
async fn a_merge_that_landed_on_another_process_merge_is_recognised_later() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, b_tip, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the other process merges run a");
    let m1 = head_of(&git, &fix.core.path).await;
    git_out(
        &git,
        &fix.core.path,
        &[
            "-c",
            "user.name=htui",
            "-c",
            "user.email=htui@localhost",
            "merge",
            "--no-ff",
            "--no-edit",
            "-q",
            "-m",
            &format!("htui: reconcile {b}"),
            &format!("htui/{b}"),
        ],
    )
    .await;
    let m2 = head_of(&git, &fix.core.path).await;
    let merged = merges(&git, &fix.core.path).await;
    assert_eq!(
        merged[0],
        [m2.clone(), m1, b_tip],
        "run b's merge landed on a's"
    );

    let (isolator, _, _, _) = fix.second_process();
    let again = isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the landed merge is recognised");
    assert_eq!(again[0].after_hash.as_deref(), Some(m2.as_str()));
    assert_eq!(again[0].before_hash, fix.core.head);
    assert_eq!(merges(&git, &fix.core.path).await, merged, "no third merge");
    assert_eq!(head_of(&git, &fix.core.path).await, m2, "HEAD did not move");
}

/// Plan D136, blueprint H-3 generalised: run A merged and crashed before `record_commits`, then
/// run B merged on top. A's recovery reconciles again; its merge is no longer `HEAD`, but it is on
/// `HEAD`'s first-parent history with A's tip as its second parent, so it is recognised and
/// reported — never merged a second time.
#[tokio::test]
async fn a_lost_merge_beneath_a_later_merge_is_recognised_not_repeated() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "b.txt", "run b\n").await;
    let first = fix
        .isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    fix.isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect("the second run reconciles");
    let (head, merged) = (
        head_of(&git, &fix.core.path).await,
        merges(&git, &fix.core.path).await,
    );

    let again = fix
        .isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the lost merge is recognised");
    assert_eq!(again, first, "A's merge is reported again, not a new one");
    assert_eq!(merges(&git, &fix.core.path).await, merged, "no third merge");
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        head,
        "HEAD did not move"
    );
}

/// Plan D136's boundary: a primary whose `HEAD` no longer has the step's base in its history
/// (the branch was rewound and rebuilt) is not merged into; it still refuses `primary_moved`, and
/// nothing is written.
#[tokio::test]
async fn a_primary_that_diverged_from_the_base_still_refuses() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let root = fix.core.head.clone();
    // The step's base must have a parent to rewind to.
    commit_file(&fix.core.path, "c.txt", "the base\n", "the base");
    let (step, _, rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    assert_ne!(rows[0].base_ref, root);
    git_out(&git, &fix.core.path, &["reset", "--hard", "-q", &root]).await;
    let diverged = commit_file(
        &fix.core.path,
        "d.txt",
        "elsewhere\n",
        "a line without the base",
    );

    let err = fix
        .isolator
        .reconcile(step, &rows, &[])
        .await
        .expect_err("a diverged primary is refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: primary_moved: {diverged}")
    );
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        diverged,
        "nothing was merged"
    );
    assert!(merges(&git, &fix.core.path).await.is_empty());
}

/// Plan D136's other boundary (review finding D136-already-contained): the maintainer
/// fast-forwarded the primary onto the step's branch, so `after` is already in `HEAD`'s history
/// but no merge names it. `merge --no-ff` would answer "Already up to date." and make no commit;
/// the reconcile refuses `primary_moved` as before D136 instead of failing a post-condition.
#[tokio::test]
async fn a_primary_fast_forwarded_onto_the_step_still_refuses() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (step, after, rows) = committed_worktree_step(&fix, "a.txt", "run a\n").await;
    git_out(
        &git,
        &fix.core.path,
        &["merge", "--ff-only", "-q", &format!("htui/{step}")],
    )
    .await;
    assert_eq!(head_of(&git, &fix.core.path).await, after);

    let err = fix
        .isolator
        .reconcile(step, &rows, &[])
        .await
        .expect_err("a primary that already holds the step is refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: primary_moved: {after}")
    );
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        after,
        "nothing was merged"
    );
    assert!(merges(&git, &fix.core.path).await.is_empty());
}

/// Plan D136: a second isolated run whose change collides with the first one's merge takes the
/// existing merge-conflict path — refused with the conflicted paths, the half-merge aborted, the
/// primary left at the first run's merge and clean.
#[tokio::test]
async fn a_second_isolated_run_that_conflicts_takes_the_merge_conflict_path() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let (a, _, a_rows) = committed_worktree_step(&fix, "f", "run a\n").await;
    let (b, _, b_rows) = committed_worktree_step(&fix, "f", "run b\n").await;
    fix.isolator
        .reconcile(a, &a_rows, &[])
        .await
        .expect("the first run reconciles");
    let m1 = head_of(&git, &fix.core.path).await;

    let err = fix
        .isolator
        .reconcile(b, &b_rows, &[])
        .await
        .expect_err("the collision is refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: {}", merge_conflict(&["f".to_owned()]))
    );
    assert_eq!(head_of(&git, &fix.core.path).await, m1);
    assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
}

/// Plan D160 (R-26): a verb that changes the primary outlives the future that asked for it. A walk
/// that is preempted or abandoned mid-merge drops that future; before D160 the drop reached the
/// child's `kill_on_drop` handle and SIGKILLed `git` inside its `pre-merge-commit` hook, leaving
/// the primary mid-merge. Now the merge finishes on its own task: it lands with D25's parents, and
/// neither `index.lock` nor `MERGE_HEAD` is left in the user's tree.
#[cfg(unix)]
#[tokio::test]
async fn a_merge_dropped_mid_hook_still_lands_and_leaves_no_merge_head() {
    use std::time::Duration;

    let Some(git) = skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let primary = dir.path().join("primary");
    std::fs::create_dir(&primary).expect("the primary directory is made");
    let before = repo_with_one_commit(&primary);
    let step = StepId::new();
    let tree = dir.path().join("tree");
    git.add_worktree(&primary, &tree, step, RunId::new(), &before)
        .await
        .expect("the worktree is added");
    let after = commit_file(&tree, "written", "by the agent\n", "the step's work");

    // An absolute `sleep`: the hook must not depend on the `PATH` `git` hands it.
    let sleep = which::which("sleep").expect("a box that can run a test suite has `sleep`");
    let hooks = primary.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).expect("the hooks directory is made");
    let hook = hooks.join("pre-merge-commit");
    crate::write_executable::write_executable(
        &hook,
        format!("#!/bin/sh\n'{}' 2\n", sleep.display()),
    );

    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        git.merge_no_ff(&primary, step, &before, &after),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the merge was still inside its hook when its future was dropped: {dropped:?}"
    );
    // The dropped `git merge` keeps running after its future is dropped, and the 2 s hook it is
    // inside can outlast any fixed wait under load (CLEAN-5). Poll for the state the assertions
    // below check rather than guessing a sleep, and carry the failure on a deadline so a real
    // hang stays loud instead of being mistaken for a slow merge.
    let dot_git = primary.join(".git");
    let want_parents = format!("{before} {after}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let parents = git_out(&git, &primary, &["log", "-1", "--format=%P", "HEAD"]).await;
        let index_lock = dot_git.join("index.lock").exists();
        let merge_head = dot_git.join("MERGE_HEAD").exists();
        if parents == want_parents && !index_lock && !merge_head {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the dropped merge did not land within 30s: HEAD parents {parents:?}, want \
             {want_parents:?}, index.lock {index_lock}, MERGE_HEAD {merge_head}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(
        !dot_git.join("index.lock").exists(),
        "no index.lock is left behind"
    );
    assert!(
        !dot_git.join("MERGE_HEAD").exists(),
        "the primary is not left mid-merge"
    );
    assert_eq!(
        git_out(&git, &primary, &["log", "-1", "--format=%P", "HEAD"]).await,
        want_parents,
        "the merge landed with D25's parents [before, after]"
    );
    assert_eq!(porcelain_status(&git, &primary).await, "", "and clean");
}
