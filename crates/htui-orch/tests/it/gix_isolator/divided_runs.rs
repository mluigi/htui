//! The `divided_runs` topic of `gix_isolator`.

use super::*;

/// MOD-139 M3 D1-D3, D7 over real git, `worktree`: a divided run's two parts, on disjoint files,
/// are pre-merged into integrate's tree and land on the primary as **one** reconcile merge, of
/// integrate; no part is reconciled on its own.
#[tokio::test]
async fn a_divided_run_lands_one_integrate_merge_in_worktree_mode() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.divided(&["api", "ui"]).await;
    let sink = MergingSink {
        orch: &fix.orch,
        git: &git,
        core: fix.core.id,
        shared: false,
    };

    let (_, parts, integrate) = fix.divided_run(&sink).await;
    assert_eq!(
        parts
            .iter()
            .map(|part| part.phase_name.as_str())
            .collect::<Vec<_>>(),
        ["implement/api", "implement/ui"]
    );
    fix.assert_one_landing(&git, &parts, &integrate).await;
    assert_eq!(
        git_out(
            &git,
            &fix.core.path,
            &["ls-tree", "-r", "--name-only", "HEAD", "src"]
        )
        .await,
        "src/api/lib.rs\nsrc/ui/lib.rs",
        "both parts' files reached the primary"
    );
}

/// MOD-139 M3 D2, D7 over real git, `copy`: the pre-merge copies each part's range into
/// integrate's copy first, and reconcile's `copy_range` walks every parent, so the part commits
/// reach the primary on the reconcile merge's second-parent side.
#[tokio::test]
async fn a_divided_run_lands_one_integrate_merge_in_copy_mode() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Copy, None).await;
    fix.divided(&["api", "ui"]).await;
    let sink = MergingSink {
        orch: &fix.orch,
        git: &git,
        core: fix.core.id,
        shared: false,
    };

    let (_, parts, integrate) = fix.divided_run(&sink).await;
    for part in &parts {
        assert_eq!(fix.core_commit(part).await.before_hash, fix.core.head);
    }
    fix.assert_one_landing(&git, &parts, &integrate).await;
    assert_eq!(
        git_out(
            &git,
            &fix.core.path,
            &["ls-tree", "-r", "--name-only", "HEAD", "src"]
        )
        .await,
        "src/api/lib.rs\nsrc/ui/lib.rs",
        "both parts' files reached the primary"
    );
}

/// MOD-139 M3 D3-D6 over real git, `worktree`: both parts change `src/shared.rs`, so the
/// pre-merge merges `api`, aborts `ui` and says so in its note; the integrate agent finishes the
/// merge from the note's tip, and the post-check passes on attempt 1.
#[tokio::test]
async fn a_conflicting_premerge_is_resolved_by_the_agent() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.divided(&["api", "ui"]).await;
    let sink = MergingSink {
        orch: &fix.orch,
        git: &git,
        core: fix.core.id,
        shared: true,
    };

    let (_, parts, integrate) = fix.divided_run(&sink).await;
    assert_eq!(
        (integrate.attempt, integrate.status),
        (1, StepStatus::Done),
        "the post-check passed on the first attempt"
    );
    let core = &fix.core.path;
    let head = head_of(&git, core).await;
    let mut tips = Vec::new();
    for part in &parts {
        let tip = fix
            .core_commit(part)
            .await
            .after_hash
            .expect("the part committed on `core`");
        git_out(&git, core, &["merge-base", "--is-ancestor", &tip, &head]).await;
        tips.push(tip);
    }
    let [api, ui] = tips.as_slice() else {
        panic!("two parts: {tips:?}");
    };

    let notes: Vec<String> = fix
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|note| note.via_step_id == Some(integrate.id))
        .map(|note| note.body)
        .filter(|body| body.starts_with("premerge `implement` attempt 1:\n"))
        .collect();
    assert_eq!(notes.len(), 1, "one premerge note: {notes:?}");
    let note = &notes[0];
    assert!(
        note.contains(&format!("\n- part `api` {api}: merged as ")),
        "`api` merged first: {note}"
    );
    assert!(
        note.contains(&format!(
            "\n- part `ui` {ui}: conflicted, merge aborted; conflicted paths:\n  - src/shared.rs"
        )),
        "the note names `ui` conflicted on `src/shared.rs`: {note}"
    );
    assert_eq!(
        git_out(&git, core, &["log", "-1", "--format=%s"]).await,
        format!("htui: reconcile {}", integrate.id)
    );
    let subjects = git_out(&git, core, &["log", "--format=%s", &head]).await;
    assert_eq!(
        subjects
            .lines()
            .filter(|subject| subject.starts_with("htui: premerge "))
            .collect::<Vec<_>>(),
        [premerge_message(parts[0].id)],
        "only `api` was pre-merged; the agent merged `ui`"
    );
    assert_eq!(
        git_out(&git, core, &["show", "HEAD:src/shared.rs"]).await,
        "// written by api\n// written by ui",
        "the agent's union of both sides landed"
    );
}

/// Plan D25, D92 over a `shared_serialized` checkout: the unfinished step's commit sits on the
/// checkout itself, so the sweep labels it `htui/<step>` and `reset --hard`s the checkout to its
/// `before_hash` before retrying — the work stays reachable, the retry starts clean from the
/// base.
///
/// Blueprint A-6's leg: the same crash over a `local` checkout is **not** reset, because a
/// `local` checkout is the maintainer's own branch. The step fails `interrupted, tree not reset`
/// with `local_moved` as the reason, and nothing is labelled or moved.
#[tokio::test]
async fn a_clean_shared_checkout_is_labelled_then_reset_and_retried() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    for isolation in [Isolation::SharedSerialized, Isolation::Local] {
        let fix = Fixture::new(isolation, None).await;
        let sink = StallingSink::new(&fix.orch, &["core"], "prd", false);
        let run = fix.crash(fix.start(&sink), &sink.stalled).await;
        let first = fix.step_at(run, 0, 1).await;
        let agent = head_of(&git, &fix.core.path).await;
        assert_ne!(
            agent, fix.core.head,
            "the dead agent committed on the checkout"
        );

        let (isolator, owner, clock, store) = fix.second_process();
        let adopted = engine_as!(
            &fix,
            &store,
            &isolator,
            &clock,
            owner,
            &fix.orch,
            |engine| engine.sweep().await
        )
        .expect("the sweep adopts");
        let first_now = fix.step_at(run, 0, 1).await;

        if isolation == Isolation::Local {
            assert_eq!(adopted, parked_not_reset(run), "blueprint A-6");
            assert_eq!(
                (first_now.status, first_now.gate_note.as_deref()),
                (StepStatus::Failed, Some("interrupted, tree not reset"))
            );
            assert_eq!(
                head_of(&git, &fix.core.path).await,
                agent,
                "the maintainer's branch is not moved backwards"
            );
            assert!(htui_branches(&git, &fix.core.path).await.is_empty());
            let listed = fix.trees_text(first.id, &[]).await;
            let reason = local_moved(&fix.core.path, &agent, &fix.core.head);
            let n2 = format!(
                "interrupted, tree not reset: step {} (`prd` attempt 1); trees: {listed}; \
                 reason: {reason}; the run is parked for a human",
                first.id
            );
            assert!(
                fix.feat_notes().await.contains(&n2),
                "{n2}\n{:?}",
                fix.feat_notes().await
            );
            continue;
        }

        assert_eq!(
            adopted,
            [Adopted {
                run,
                next: Next::Walk
            }]
        );
        assert_eq!(
            (first_now.status, first_now.gate_note.as_deref()),
            (StepStatus::Failed, Some("interrupted"))
        );
        assert_eq!(
            label_of(&git, &fix.core.path, &first).await,
            agent,
            "D92: the label keeps the dead attempt's work reachable"
        );
        assert_eq!(
            head_of(&git, &fix.core.path).await,
            fix.core.head,
            "and the checkout is back at `before_hash`"
        );
        assert_eq!(porcelain_status(&git, &fix.core.path).await, "");
        let listed = fix
            .trees_text(first.id, &[(fix.core.id, agent.clone())])
            .await;
        let n1 = format!(
            "interrupted: step {} (`prd` attempt 1) did not finish; trees: {listed}; retrying as \
             attempt 2",
            first.id
        );
        assert!(
            fix.feat_notes().await.contains(&n1),
            "{n1}\n{:?}",
            fix.feat_notes().await
        );
        assert_eq!(fix.step_at(run, 0, 2).await.status, StepStatus::Pending);

        let resumed = engine_as!(
            &fix,
            &store,
            &isolator,
            &clock,
            owner,
            &fix.orch,
            |engine| engine.resume(run).await
        )
        .expect("the adopter walks it");
        assert!(
            matches!(
                resumed,
                Resume::Walked(Rest {
                    run: RunStatus::AwaitingApproval,
                    position: Some(0),
                    ..
                })
            ),
            "{resumed:?}"
        );
        let second = fix.step_at(run, 0, 2).await;
        assert_eq!(second.status, StepStatus::AwaitingApproval);
        assert_eq!(
            fix.core_commit(&second).await.before_hash,
            fix.core.head,
            "attempt 2 is prepared from the base"
        );
    }
}

/// Plan D97 over real git (blueprint F-A): the first process's reconcile **merged** and died
/// before `record_commits`, so the primary holds merge M while `prd`'s `after_hash` still names
/// the branch tip. The adopter's frontier reconcile recognises M by its parents
/// (`[before_hash, tip]`) instead of merging again, and records it.
#[tokio::test]
async fn a_lost_merge_is_recognised_not_repeated() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.ungate_prd().await;
    let sink = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &[],
    };
    let stalling = StallAfterReconcile::new(&fix.isolator, 1);
    let dispatched = async {
        engine_as!(
            &fix,
            &fix.orch.store,
            &stalling,
            &fix.orch.clock,
            fix.orch.owner(),
            &sink,
            |engine| engine
                .dispatch(Command::StartRun {
                    item: ids::HTUI_FEAT_3,
                    mode: RunMode::Manual,
                    repo_scope: Some(vec![fix.core.id, fix.docs.id]),
                    workspace: None,
                    on: None,
                })
                .await
        )
    };
    let run = fix.crash(dispatched, &stalling.stalled).await;
    let prd = fix.step_at(run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Done, "stage 6 moved it `done`");
    let tip = label_of(&git, &fix.core.path, &prd).await;
    let merged = merges(&git, &fix.core.path).await;
    assert_eq!(merged.len(), 1, "the dead process merged: {merged:?}");
    assert_eq!(merged[0][1..], [fix.core.head.clone(), tip.clone()]);
    let m = merged[0][0].clone();
    assert_eq!(
        fix.core_commit(&prd).await.after_hash.as_deref(),
        Some(tip.as_str()),
        "the merge was lost: `after_hash` is still capture's"
    );

    let (isolator, owner, clock, store) = fix.second_process();
    let counting = StallAfterReconcile::counting(&isolator);
    let adopted = engine_as!(
        &fix,
        &store,
        &counting,
        &clock,
        owner,
        &fix.orch,
        |engine| engine.sweep().await
    )
    .expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    assert_eq!(
        counting.reconciles(),
        1,
        "blueprint A-3: the frontier reconcile runs once for the recovered winner"
    );
    assert_eq!(
        merges(&git, &fix.core.path).await,
        merged,
        "one merge: recognised, not repeated"
    );
    assert_eq!(head_of(&git, &fix.core.path).await, m);
    assert_eq!(
        fix.core_commit(&prd).await.after_hash.as_deref(),
        Some(m.as_str()),
        "and `record_commits` now names M"
    );
}
