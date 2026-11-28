//! The `fan_out` topic of `gix_isolator`.

use super::*;

/// Plan D54, D55 and D57 end to end: three `worktree` candidates from one base, a judge that reads
/// their real `git diff`s, and a reconcile that merges only the winner. `CancelRun` then removes
/// every tree and leaves every label.
#[tokio::test]
async fn a_three_way_worktree_fan_out_merges_only_the_winner() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.fan_research(Gate::Never).await;
    fix.judge_research(1).await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let verdict = fix.parked(run).await;
    assert_eq!(
        verdict.position, 1,
        "the group was decided and the walk went on"
    );

    let slot = fix.research_slot(run).await;
    assert_eq!(
        slot.iter()
            .map(|step| (step.status, step.selected))
            .collect::<Vec<_>>(),
        [
            (StepStatus::Superseded, Some(false)),
            (StepStatus::Done, Some(true)),
            (StepStatus::Superseded, Some(false)),
        ],
        "the judge picked candidate 1"
    );
    let steps = fix.steps(run).await;
    let judge = steps
        .iter()
        .find(|step| step.fanout_index == -1)
        .expect("two passing candidates, so the judge ran");
    assert_eq!(judge.status, StepStatus::Done);

    // D55 over real git: the judge's prompt carries each candidate's own patch.
    let events = fix
        .orch
        .store
        .step_events(judge.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the judge recorded its session");
    let prompt = events
        .iter()
        .find(|event| event.seq == 0)
        .and_then(|event| event.payload["text"].as_str())
        .expect("seq 0 is the judge's prompt");
    for index in 0..3 {
        assert!(
            prompt.contains(&format!(
                "diff --git a/agent-{index}.txt b/agent-{index}.txt"
            )),
            "candidate {index}'s patch reached the judge: {prompt}"
        );
    }

    // D54(a): one base. Every label is one commit on top of the fixture's `HEAD`.
    let mut tips = Vec::new();
    for step in &slot {
        let commits = fix
            .orch
            .store
            .step_commits(step.id)
            .await
            .expect("MemStore never fails a read");
        let core = commits
            .iter()
            .find(|row| row.repo_id == fix.core.id)
            .expect("the candidate recorded the primary");
        assert_eq!(
            core.before_hash, fix.core.head,
            "every candidate starts from the base"
        );
        let tip = label_of(&git, &fix.core.path, step).await;
        assert_eq!(
            git_out(&git, &fix.core.path, &["rev-parse", &format!("{tip}^")]).await,
            fix.core.head,
            "candidate {}'s commit sits on the base",
            step.fanout_index
        );
        tips.push(tip);
    }
    tips.dedup();
    assert_eq!(tips.len(), 3, "three different commits: {tips:?}");

    // `git` itself: three candidate trees under the scratch root, plus the primary.
    let listed = worktree_list(&git, &fix.core.path).await;
    assert_eq!(listed.len(), 4, "three trees plus the primary: {listed:?}");
    let mut listed_branches: Vec<String> = listed
        .iter()
        .filter(|entry| entry.path.starts_with(fix.canonical_root()))
        .filter_map(|entry| entry.branch.clone())
        .collect();
    listed_branches.sort();
    assert_eq!(
        listed_branches,
        labels(&slot)
            .iter()
            .map(|label| format!("refs/heads/{label}"))
            .collect::<Vec<_>>()
    );

    // D25 over a group: the primary gains one two-parent merge whose second parent is the winner.
    let parents = git_out(
        &git,
        &fix.core.path,
        &["rev-list", "--parents", "-n", "1", "HEAD"],
    )
    .await;
    let parents: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(
        parents[1..],
        [fix.core.head.as_str(), tips[1].as_str()],
        "a --no-ff merge of the winner's label onto the base"
    );
    assert!(fix.core.path.join("agent-1.txt").exists());
    assert!(
        !fix.core.path.join("agent-0.txt").exists() && !fix.core.path.join("agent-2.txt").exists(),
        "no loser's change reached the primary"
    );
    assert_eq!(head_of(&git, &fix.docs.path).await, fix.docs.head);

    let outcome = fix
        .dispatch(&sink, Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    for checkout in [&fix.core, &fix.docs] {
        let listed = worktree_list(&git, &checkout.path).await;
        assert_eq!(
            listed.len(),
            1,
            "only the checkout itself is left: {listed:?}"
        );
    }
    // `verdict`'s own clean tree was removed at its capture (D27) and its label stays too, so the
    // candidates' labels are looked for rather than being the whole list.
    let left = htui_branches(&git, &fix.core.path).await;
    for label in labels(&slot) {
        assert!(
            left.contains(&label),
            "cleanup removes trees, never labels: the losers stay reachable: {left:?}"
        );
    }
}

/// Plan D56 and the Risks row: `shared_serialized` siblings take the checkout one after another,
/// each from the base; the park note says where the checkout was left and names every label; a
/// human's pick moves the checked-out branch to the winner's label.
#[tokio::test]
async fn shared_serialized_siblings_run_in_turn_and_the_branch_ends_on_the_winner() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Always).await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let slot = fix.research_slot(run).await;
    assert!(
        slot.iter().all(|step| step.status == StepStatus::Done),
        "{slot:?}"
    );

    // Siblings 1 and 2 found the checkout at the previous sibling's commit and reset it to the
    // base first: every label is one commit on the base, and none contains another's file.
    let mut tips = Vec::new();
    for step in &slot {
        let tip = label_of(&git, &fix.core.path, step).await;
        assert_eq!(
            git_out(&git, &fix.core.path, &["rev-parse", &format!("{tip}^")]).await,
            fix.core.head,
            "sibling {} started from the base",
            step.fanout_index
        );
        tips.push(tip);
    }
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        tips[2],
        "an undecided group leaves the checkout at the last sibling's commit"
    );
    assert_eq!(porcelain_status(&git, &fix.core.path).await, "");

    let park = fix.selection_park().await;
    assert!(
        park.contains("; the shared checkout stays at the last sibling's commit (base "),
        "{park}"
    );
    for checkout in [&fix.core, &fix.docs] {
        assert!(
            park.contains(&format!("{}@{}", checkout.id, checkout.head)),
            "the base of every repo is named: {park}"
        );
    }
    let named = slot
        .iter()
        .map(|step| format!("htui/{}", step.id))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(park.ends_with(&format!("; labels {named})")), "{park}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::AwaitingApproval);

    let outcome = fix
        .dispatch(
            &sink,
            Command::SelectFanout {
                run,
                position: 0,
                attempt: 1,
                winner: slot[1].id,
            },
        )
        .await
        .expect("a parked group takes a human's pick");
    assert!(
        matches!(outcome, CommandOutcome::Selected { .. }),
        "{outcome:?}"
    );

    assert_eq!(
        head_of(&git, &fix.core.path).await,
        tips[1],
        "D56: the checked-out branch moved to the winner's label"
    );
    assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
    assert!(fix.core.path.join("agent-1.txt").exists());
    assert!(!fix.core.path.join("agent-2.txt").exists());
    let after = fix
        .orch
        .store
        .step_commits(slot[1].id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.repo_id == fix.core.id)
        .and_then(|row| row.after_hash);
    assert_eq!(after.as_deref(), Some(tips[1].as_str()));
    assert_eq!(
        htui_branches(&git, &fix.core.path).await,
        labels(&slot),
        "the losers' labels stay"
    );
    assert_eq!(fix.parked(run).await.position, 1, "and the walk went on");
}

/// Plan D72 (blueprint A-1): with a slot, a dirty shared checkout is refused for **every**
/// sibling, including sibling 0 at `HEAD == base`. Nothing is reset and the dirt survives.
#[tokio::test]
async fn a_dirty_shared_checkout_fails_every_sibling_and_parks() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Always).await;
    std::fs::write(fix.core.path.join("f"), "edited by a human\n")
        .expect("the tracked file is writable");
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let slot = fix.research_slot(run).await;
    assert!(
        slot.iter().all(|step| step.status == StepStatus::Failed),
        "{slot:?}"
    );
    let notes = fix.notes().await;
    let refusal = dirty_tree_not_reset(&fix.core.path);
    for index in 0..3 {
        assert!(
            notes.iter().any(|body| {
                body.starts_with(&format!(
                    "fan-out candidate {index} of `research` attempt 1: "
                )) && body.contains(&refusal)
            }),
            "candidate {index} failed on the dirty checkout: {notes:?}"
        );
    }
    assert_eq!(fix.orch.run(run).await.status, RunStatus::AwaitingApproval);
    let park = fix.selection_park().await;
    assert!(park.contains("0 failed"), "{park}");

    assert_eq!(
        head_of(&git, &fix.core.path).await,
        fix.core.head,
        "no reset"
    );
    assert_eq!(porcelain_status(&git, &fix.core.path).await, " M f\n");
    assert_eq!(
        std::fs::read_to_string(fix.core.path.join("f")).expect("the file is there"),
        "edited by a human\n",
        "the maintainer's work survives"
    );
    assert!(
        htui_branches(&git, &fix.core.path).await.is_empty(),
        "no sibling got as far as a label"
    );
    assert!(
        park.ends_with("; no sibling moved the shared checkout"),
        "the note names no label `git` does not have, and no commit the checkout is not at: {park}"
    );
}

/// Plan D78 (blueprint A-7): sibling 0 fails after its `prepare` took the checkout; the
/// best-effort capture on its failure path releases the guard, so siblings 1 and 2 still run
/// instead of waiting on it inside `join_all` forever.
#[tokio::test]
async fn a_failed_shared_sibling_releases_the_checkout_for_the_next() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Always).await;
    fix.orch.script_candidate(
        "research",
        1,
        0,
        0,
        ScriptedStep::refusing_to_start("no agent binary here"),
    );
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        fix.start_item(&sink, ids::HTUI_ANA_2),
    )
    .await
    .expect("a leaked guard would hang the group here");
    let slot = fix.research_slot(run).await;
    assert_eq!(
        slot.iter().map(|step| step.status).collect::<Vec<_>>(),
        [StepStatus::Failed, StepStatus::Done, StepStatus::Done]
    );
    let notes = fix.notes().await;
    assert!(
        notes.iter().any(|body| {
            body.starts_with("fan-out candidate 0 of `research` attempt 1: ")
                && body.contains("no agent binary here")
        }),
        "{notes:?}"
    );
    for step in &slot[1..] {
        let tip = label_of(&git, &fix.core.path, step).await;
        assert_eq!(
            git_out(&git, &fix.core.path, &["rev-parse", &format!("{tip}^")]).await,
            fix.core.head,
            "sibling {} ran from the base",
            step.fanout_index
        );
    }
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        label_of(&git, &fix.core.path, &slot[2]).await
    );
    assert_eq!(
        htui_branches(&git, &fix.core.path).await,
        labels(&slot[1..]),
        "sibling 0 moved nothing, so it has no label"
    );
    let park = fix.selection_park().await;
    assert!(park.contains("0 failed"), "{park}");
    assert!(
        park.ends_with(&format!(
            "; labels htui/{}, htui/{})",
            slot[1].id, slot[2].id
        )),
        "only the labels `git` has are named: {park}"
    );
}

/// The park note's `shared_serialized` sentence names the commit the checkout is at. When the
/// last sibling fails after its `prepare` reset the checkout to the base, it commits nothing, so
/// the checkout is at the base — not at the earlier siblings' labels, which the note still names.
#[tokio::test]
async fn a_failed_last_shared_sibling_leaves_the_checkout_at_the_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Always).await;
    fix.orch.script_candidate(
        "research",
        1,
        2,
        0,
        ScriptedStep::refusing_to_start("no agent binary here"),
    );
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        fix.start_item(&sink, ids::HTUI_ANA_2),
    )
    .await
    .expect("the group settles");
    let slot = fix.research_slot(run).await;
    assert_eq!(
        slot.iter().map(|step| step.status).collect::<Vec<_>>(),
        [StepStatus::Done, StepStatus::Done, StepStatus::Failed]
    );
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        fix.core.head,
        "sibling 2's prepare reset the checkout to the base and it committed nothing"
    );
    assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
    assert_eq!(
        htui_branches(&git, &fix.core.path).await,
        labels(&slot[..2]),
        "sibling 2 moved nothing, so it has no label"
    );

    let park = fix.selection_park().await;
    assert!(park.contains("2 failed"), "{park}");
    assert!(
        !park.contains("the last sibling's commit"),
        "the checkout is not at any sibling's commit: {park}"
    );
    assert!(
        park.contains("; the shared checkout is back at the base (base "),
        "{park}"
    );
    assert!(
        park.contains(&format!("{}@{}", fix.core.id, fix.core.head)),
        "{park}"
    );
    assert!(
        park.ends_with(&format!(
            "; labels htui/{}, htui/{})",
            slot[0].id, slot[1].id
        )),
        "the labels `git` has are still named: {park}"
    );
}

/// ANA-2 `:754-758` under plan D65's group retry: the retired slot's winner and losers are all
/// superseded, so attempt 2 starts from the base attempt 1 started from — not from the last
/// retired sibling's commit, which is where `shared_serialized` left the checkout.
#[tokio::test]
async fn a_group_retry_after_a_shared_fan_out_starts_from_the_original_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Always).await;
    repoint(&fix.orch.store, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.retry_limit = 1;
        }
    })
    .await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let slot = fix.research_slot(run).await;
    let last = label_of(&git, &fix.core.path, &slot[2]).await;
    assert_eq!(
        head_of(&git, &fix.core.path).await,
        last,
        "the parked group left the checkout at the last sibling's commit"
    );
    assert_ne!(last, fix.core.head);

    let outcome = fix
        .dispatch(
            &sink,
            Command::RetryStep {
                run,
                step: slot[0].id,
            },
        )
        .await
        .expect("a parked group retries as a whole");
    assert!(
        matches!(outcome, CommandOutcome::Retried { .. }),
        "{outcome:?}"
    );
    assert!(
        fix.research_attempt(run, 2)
            .await
            .iter()
            .all(|step| step.status == StepStatus::Done),
        "attempt 2's group ran"
    );
    fix.assert_attempt_started_from_the_base(&git, run, 2).await;
}

/// Plan D49(1)'s `never` × `failed` cell over `shared_serialized`: every sibling committed and
/// failed its verification, the group is retired by the walk itself, and attempt 2 starts from
/// the base attempt 1 started from.
#[tokio::test]
async fn a_failed_shared_group_retries_from_the_original_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::SharedSerialized, None).await;
    fix.fan_research(Gate::Never).await;
    repoint(&fix.orch.store, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.retry_limit = 1;
            phase.verify_command = Some("false".to_owned());
        }
    })
    .await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let slot = fix.research_slot(run).await;
    assert!(
        slot.iter()
            .all(|step| step.verify_outcome == Some(VerifyOutcome::Fail)),
        "{slot:?}"
    );
    assert_eq!(
        fix.orch.run(run).await.status,
        RunStatus::Failed,
        "attempt 2 failed the same way and the budget is spent"
    );
    fix.assert_attempt_started_from_the_base(&git, run, 2).await;
}

/// Plan D57: `copy` measures once per candidate against the cap, so a tree that fits once is
/// refused three times over, and the refusal names both figures.
#[tokio::test]
async fn copy_refuses_n_copies_above_the_cap() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    // A throwaway fixture only to learn the checkouts' sizes, which the real one's cap is set by.
    let probe = Fixture::new(Isolation::Copy, None).await;
    let need = |path: &Path| copy::measure(path, &copy::excludes(&[])).expect("the tree is walked");
    let largest = need(&probe.core.path).max(need(&probe.docs.path));
    drop(probe);

    let cap = largest * 2;
    let fix = Fixture::with_copy_cap(Isolation::Copy, None, cap).await;
    fix.fan_research(Gate::Always).await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &["research"],
    };

    let run = fix.start_item(&sink, ids::HTUI_ANA_2).await;
    let slot = fix.research_slot(run).await;
    assert!(
        slot.iter().all(|step| step.status == StepStatus::Failed),
        "{slot:?}"
    );
    let refusal = copy::copy_over_cap_copies(need(&fix.core.path), 3, cap);
    let notes = fix.notes().await;
    for index in 0..3 {
        assert!(
            notes.iter().any(|body| {
                body.starts_with(&format!(
                    "fan-out candidate {index} of `research` attempt 1: "
                )) && body.contains(&refusal)
            }),
            "candidate {index} was refused with `{refusal}`: {notes:?}"
        );
    }
    for step in &slot {
        assert!(
            !fix.root
                .join(run.to_string())
                .join(step.id.to_string())
                .join("core")
                .exists(),
            "no copy was made"
        );
    }
    fix.selection_park().await;
}

/// Plan D70: `git worktree add` is serialised per repository, so a 3-way `worktree` group
/// prepares without a failure, round after round, on nothing but the lock.
///
/// The fact-check's probe saw ≈ 1 % of unserialised 3-way groups fail with `failed to read
/// .git/worktrees/<id>/commondir`, which `with_retry` does not classify as retryable; fifty
/// rounds would then fail about 40 % of the time. Each round is a fresh repository, so no round
/// inherits an administrative entry from another, and every round is torn down through
/// `cleanup` like a run's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_three_way_worktree_fan_out_is_deterministic_over_many_rounds() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    for round in 0..50 {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("core");
        std::fs::create_dir_all(&path).expect("the repository directory is made");
        let head = repo_with_one_commit(&path);
        let path = std::fs::canonicalize(&path).expect("the repository directory exists");
        let repo = RepoId::new();
        let isolator = GixIsolator::new(IsolatorConfig {
            repos: BTreeMap::from([(
                repo,
                RepoCheckout {
                    name: "core".to_owned(),
                    local_path: path.clone(),
                    is_primary: true,
                    vcs: htui_core::model::Vcs::Git,
                },
            )]),
            scratch_root: dir.path().join("trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: ids::BOX,
        })
        .expect("the scratch root is outside the checkout");

        let scope = [repo];
        let base = isolator.base(&scope).await.expect("the base is read");
        assert_eq!(base, BTreeMap::from([(repo, head.clone())]));
        let run = RunId::new();
        let steps = [StepId::new(), StepId::new(), StepId::new()];
        let prepared = futures::future::join_all(steps.iter().zip(0..).map(|(step, index)| {
            isolator.prepare(
                run,
                *step,
                &scope,
                Isolation::Worktree,
                Some(FanoutSlot {
                    index,
                    width: 3,
                    base: &base,
                }),
            )
        }))
        .await;

        let mut trees = Vec::new();
        for (index, result) in prepared.into_iter().enumerate() {
            let prepared = result
                .unwrap_or_else(|err| panic!("round {round}: candidate {index} failed: {err}"));
            for tree in prepared.trees {
                assert_eq!(tree.before_hash, head, "round {round}: one base");
                trees.push(tree.tree);
            }
        }
        let listed = worktree_list(&git, &path).await;
        assert_eq!(
            listed.len(),
            4,
            "round {round}: three trees plus the primary: {listed:?}"
        );
        isolator
            .cleanup(run, &trees)
            .await
            .unwrap_or_else(|err| panic!("round {round}: cleanup failed: {err}"));
        assert_eq!(worktree_list(&git, &path).await.len(), 1, "round {round}");
    }
}
