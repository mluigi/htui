//! The `implement_attempts` topic of `gix_isolator`.

use super::*;

/// ANA-2 §12 criterion 7 (`docs/ANA-2.md:2103`) over real git (plan D66, R-8): two `implement`
/// attempts that commit nothing leave two `NULL` `after_hash`es, and the loop stops on
/// `no_progress_hash` although `retry_limit = 3` would allow a third.
#[tokio::test]
async fn two_no_commit_implement_attempts_stop_the_loop_in_worktree_mode() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.three_implement_attempts().await;
    // `prd` and `plan` commit, so the primary moves before the loop starts; `implement` does not.
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["prd", "plan"],
    };

    let run = fix.start(&sink).await;
    fix.answer(&sink, run, GateAnswer::Approved).await; // prd
    fix.answer(&sink, run, GateAnswer::Approved).await; // plan
    let implement_1 = fix.answer(&sink, run, GateAnswer::Approved).await;
    let merged = head_of(&git, &fix.core.path).await;
    assert_ne!(merged, fix.core.head, "prd and plan reached the primary");
    fix.answer(&sink, run, rejected("attempt 1 is no better"))
        .await;
    let implement_2 = fix.answer(&sink, run, GateAnswer::Approved).await;
    assert_eq!(
        (implement_2.phase_name.as_str(), implement_2.attempt),
        ("implement", 2)
    );
    fix.answer(&sink, run, rejected("attempt 2 is no better"))
        .await;

    for step in [&implement_1, &implement_2] {
        let row = fix.core_commit(step).await;
        assert_eq!(
            (row.before_hash.as_str(), row.after_hash),
            (merged.as_str(), None),
            "attempt {} committed nothing on the primary",
            step.attempt
        );
    }
    let notes = fix
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes.iter().any(|note| {
            note.body.contains("review loop exhausted after 2 attempts")
                && note.body.contains("stop reason `no_progress_hash`")
        }),
        "the predicate stopped the loop, not the budget: {notes:?}"
    );
    assert!(
        !fix.steps(run).await.iter().any(|step| step.attempt == 3),
        "no third attempt"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(head_of(&git, &fix.core.path).await, merged);
}

/// Plan D66's other half, which is what closes R-8: two `implement` attempts that **do** commit
/// can never agree on `after_hash` in `worktree` mode, because attempt 2 branches from a primary
/// that already holds attempt 1's merge. The loop goes on to a third attempt.
///
/// The two reviews say different things (CLEAN-4 plan D3). The fake's default output is one fixed
/// string, so two default reviews would stop the loop on `no_progress_review` at attempt 2, and
/// the third attempt would stop proving anything about the hash half.
#[tokio::test]
async fn two_committing_implement_attempts_never_look_identical_in_worktree_mode() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.three_implement_attempts().await;
    fix.orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    fix.orch.script(
        "review",
        2,
        ScriptedStep::review("request-changes", "second"),
    );
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["prd", "plan", "implement"],
    };

    let run = fix.start(&sink).await;
    fix.answer(&sink, run, GateAnswer::Approved).await; // prd
    fix.answer(&sink, run, GateAnswer::Approved).await; // plan
    let implement_1 = fix.answer(&sink, run, GateAnswer::Approved).await;
    let merged_1 = head_of(&git, &fix.core.path).await;
    fix.answer(&sink, run, rejected("attempt 1 is no better"))
        .await;
    let implement_2 = fix.answer(&sink, run, GateAnswer::Approved).await;
    fix.answer(&sink, run, rejected("attempt 2 is no better"))
        .await;

    let first = fix.core_commit(&implement_1).await;
    let second = fix.core_commit(&implement_2).await;
    assert_eq!(
        second.before_hash, merged_1,
        "attempt 2 starts from the primary that holds attempt 1's merge"
    );
    let (Some(first_after), Some(second_after)) = (&first.after_hash, &second.after_hash) else {
        panic!("both attempts committed: {first:?} {second:?}");
    };
    assert_ne!(first_after, second_after);
    git_out(
        &git,
        &fix.core.path,
        &["merge-base", "--is-ancestor", first_after, second_after],
    )
    .await;

    let parked = fix.parked(run).await;
    assert_eq!(
        (parked.phase_name.as_str(), parked.attempt),
        ("implement", 3),
        "the hash predicate did not fire, so the budget's third attempt ran"
    );
}

/// Plan D135 (review K2) over real git: a `review` under a `never` gate that commits and then
/// says `request-changes` is retired by the loop, and its commit never reaches the primary. The
/// review's branch keeps its label at that commit; only the approving review is merged.
#[tokio::test]
async fn a_rejected_reviews_commits_never_reach_the_primary() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let isolation = fix.isolation;
    repoint(&fix.orch.store, ids::HTUI_FEAT_3, |phase| {
        phase.isolation = Some(isolation);
        phase.gate = Gate::Never;
    })
    .await;
    fix.orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "no tests"),
    );
    fix.orch
        .script("review", 2, ScriptedStep::review("approve", "tests added"));
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["review"],
    };

    let run = fix.start(&sink).await;
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    let steps = fix.steps(run).await;
    let review = |attempt: i32| {
        steps
            .iter()
            .find(|step| step.phase_name == "review" && step.attempt == attempt)
            .unwrap_or_else(|| panic!("review attempt {attempt} ran"))
    };
    assert_eq!(
        review(1).status,
        StepStatus::Cancelled,
        "the loop retired it"
    );
    let rejected = fix
        .core_commit(review(1))
        .await
        .after_hash
        .expect("review attempt 1 committed on the primary's tree");
    let head = head_of(&git, &fix.core.path).await;
    let exited = git
        .run(
            "oracle",
            &fix.core.path,
            &[
                OsStr::new("merge-base"),
                OsStr::new("--is-ancestor"),
                OsStr::new(&rejected),
                OsStr::new(&head),
            ],
            &[],
        )
        .await
        .expect("git runs");
    assert!(
        !exited.ok(),
        "the rejected review's commit {rejected} reached the primary at {head}"
    );
    assert_eq!(
        label_of(&git, &fix.core.path, review(1)).await,
        rejected,
        "the rejected review's branch stays labelled at its own commit"
    );
    assert_eq!(review(2).status, StepStatus::Done);
    let approved = fix
        .core_commit(review(2))
        .await
        .after_hash
        .expect("review attempt 2 committed and was merged");
    assert_eq!(
        approved, head,
        "the approving review is the primary's merge"
    );
}
