//! The `adoption` topic of `gix_isolator`.

use super::*;

/// ANA-2 §12 criterion 12, the sweep's half (`docs/ANA-2.md:2118-2119`, plan D93): a `local` step
/// that started on a dirty checkout and never finished is **never reset**. The maintainer's edit
/// is byte-identical after the sweep, `HEAD` did not move, no label was written, and the run is
/// parked `interrupted, tree not reset` with a note naming the checkout and its `before_hash`.
///
/// Like its record half, this needs no `git` to walk and sweep — `local` creates nothing and the
/// dirty path writes nothing — so it is not skipped; only the `git` oracle is.
#[tokio::test]
async fn criterion_12_the_sweep_parks_a_dirty_local_step_without_resetting() {
    let fix = Fixture::new(Isolation::Local, None).await;
    let edited = fix.core.path.join("f");
    std::fs::write(&edited, "edited by a human\n").expect("the tracked file is writable");
    // No repo named: the agent commits nothing, so `HEAD` is `before_hash` throughout.
    let sink = StallingSink::new(&fix.orch, &[], "prd", false);
    let run = fix.crash(fix.start(&sink), &sink.stalled).await;
    let prd = fix.step_at(run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Running, "the crash left `prd` live");
    let listed = fix.trees_text(prd.id, &[]).await;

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
    assert_eq!(adopted, parked_not_reset(run));

    assert_eq!(
        std::fs::read_to_string(&edited).expect("the edited file is still there"),
        "edited by a human\n",
        "OQ-7: the maintainer's edit is byte-identical"
    );
    let prd = fix.step_at(run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_note.as_deref(), prd.gate_outcome),
        (
            StepStatus::Failed,
            Some("interrupted, tree not reset"),
            None
        )
    );
    let n2 = format!(
        "interrupted, tree not reset: step {} (`prd` attempt 1); trees: {listed}; reason: dirty \
         at step start; the run is parked for a human",
        prd.id
    );
    assert!(
        fix.feat_notes().await.contains(&n2),
        "{n2}\n{:?}",
        fix.feat_notes().await
    );
    let core_path = fix.core.path.to_string_lossy();
    assert!(
        n2.contains(&format!("{core_path} before_hash {}", fix.core.head)),
        "N2 names the checkout and its `before_hash`: {n2}"
    );
    assert_eq!(
        fix.orch
            .store
            .run(run)
            .await
            .expect("MemStore never fails a read")
            .expect("the run exists")
            .status,
        RunStatus::AwaitingApproval
    );

    if let Ok(git) = usable_git() {
        assert_eq!(
            head_of(&git, &fix.core.path).await,
            fix.core.head,
            "nothing moved `HEAD`"
        );
        assert!(
            htui_branches(&git, &fix.core.path).await.is_empty(),
            "no `htui/` label on the never-reset path"
        );
    }
}

/// ANA-2 §12 criterion 18, second half (`docs/ANA-2.md:2136-2137`, plan D92, OQ-8) over real git:
/// a `worktree` step that committed and then died before its document is failed `interrupted`
/// and retried, and attempt 2 starts from **the same base** — which only real git can show
/// (blueprint F-D): the primary never merged attempt 1, so its `HEAD` is still attempt 1's
/// `before_hash`. Attempt 1's tree and label are left for a human to read, and `CancelRun`
/// removes both attempts' trees (criterion 13's path).
#[tokio::test]
async fn criterion_18_an_unfinished_worktree_step_is_retried_from_the_same_base() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let sink = StallingSink::new(&fix.orch, &["core"], "prd", false);
    let run = fix.crash(fix.start(&sink), &sink.stalled).await;
    let first = fix.step_at(run, 0, 1).await;
    let agent = label_of(&git, &fix.core.path, &first).await;
    assert_ne!(
        agent, fix.core.head,
        "the dead agent committed on its branch"
    );

    let (isolator, owner, clock, store) = fix.second_process();
    let committing = CommittingSink {
        orch: &fix.orch,
        repos: &["core"],
        phases: &[],
    };
    let adopted = engine_as!(
        &fix,
        &store,
        &isolator,
        &clock,
        owner,
        &committing,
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
    let first = fix.step_at(run, 0, 1).await;
    assert_eq!(
        (first.status, first.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted"))
    );

    let resumed = engine_as!(
        &fix,
        &store,
        &isolator,
        &clock,
        owner,
        &committing,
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
        "attempt 2 walked to `prd`'s `always` gate: {resumed:?}"
    );
    let second = fix.step_at(run, 0, 2).await;
    assert_eq!(second.status, StepStatus::AwaitingApproval);
    assert_eq!(fix.core_commit(&first).await.before_hash, fix.core.head);
    assert_eq!(
        fix.core_commit(&second).await.before_hash,
        fix.core.head,
        "attempt 2 starts where attempt 1 did (criterion 18, blueprint F-D)"
    );
    assert_eq!(
        label_of(&git, &fix.core.path, &first).await,
        agent,
        "OQ-8: the interrupted attempt's label still names its commit"
    );

    let listed = worktree_list(&git, &fix.core.path).await;
    for step in [&first, &second] {
        let branch = format!("refs/heads/htui/{}", step.id);
        assert!(
            listed.iter().any(|entry| {
                entry.path.starts_with(fix.canonical_root())
                    && entry.branch.as_deref() == Some(branch.as_str())
            }),
            "`git` lists attempt {}'s tree: {listed:?}",
            step.attempt
        );
    }

    let outcome = engine_as!(
        &fix,
        &store,
        &isolator,
        &clock,
        owner,
        &committing,
        |engine| engine.dispatch(Command::CancelRun { run }).await
    )
    .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    for checkout in [&fix.core, &fix.docs] {
        for entry in &worktree_list(&git, &checkout.path).await {
            assert!(
                !entry.path.starts_with(fix.canonical_root()),
                "cancel removed both attempts' trees: {entry:?}"
            );
        }
    }
    assert!(!fix.root.join(run.to_string()).exists());
    assert_eq!(head_of(&git, &fix.core.path).await, fix.core.head);
}

/// ANA-2 §12 criterion 18, first half (`docs/ANA-2.md:2135-2136`, plan D90, D91) over real git: a
/// `worktree` step whose document and capture both landed before the crash — only its settle was
/// lost — is adopted through its ungated gate, and its branch is merged into the primary exactly
/// once (blueprint A-3), with the parents a `--no-ff` merge of it has.
///
/// Both repositories are committed to, because D90 reads "finished" as every repo of the run's
/// scope having an `after_hash`: a repo the step left untouched captures as `None`, which the rows
/// cannot tell from "never captured".
#[tokio::test]
async fn criterion_18_a_finished_worktree_step_is_adopted_and_merged() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    fix.ungate_prd().await;
    let sink = StallingSink::new(&fix.orch, &["core", "docs"], "prd", true);
    let run = fix.crash(fix.start(&sink), &sink.stalled).await;
    let prd = fix.step_at(run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Running, "the crash left `prd` live");

    let (isolator, owner, clock, store) = fix.second_process();
    // "Capture landed, settle lost": stage 5's first two writes, by hand.
    let trees = fix
        .orch
        .store
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    let captured = isolator
        .capture(prd.id, &trees)
        .await
        .expect("both trees are where the dead walk left them");
    fix.orch
        .store
        .record_commits(StepFence::Lease(fix.orch.owner()), prd.id, &captured)
        .await
        .expect("MemStore records the capture");
    let after = fix
        .core_commit(&prd)
        .await
        .after_hash
        .expect("the agent committed on `core`");
    let docs_after = fix
        .docs_commit(&prd)
        .await
        .after_hash
        .expect("the agent committed on `docs`");
    assert!(merges(&git, &fix.core.path).await.is_empty());
    assert!(merges(&git, &fix.docs.path).await.is_empty());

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
        counting.reconciles(),
        1,
        "blueprint A-3: the recovered winner is reconciled exactly once"
    );
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    assert_eq!(
        fix.step_at(run, 0, 1).await.status,
        StepStatus::Done,
        "D91: re-settled and passed its `never` gate"
    );
    let merged = merges(&git, &fix.core.path).await;
    assert_eq!(merged.len(), 1, "merged exactly once: {merged:?}");
    assert_eq!(
        merged[0][1..],
        [fix.core.head.clone(), after],
        "a `--no-ff` merge of the step's branch into the base"
    );
    assert_eq!(head_of(&git, &fix.core.path).await, merged[0][0]);
    assert_eq!(
        fix.core_commit(&prd).await.after_hash.as_deref(),
        Some(merged[0][0].as_str()),
        "ANA-2 `:987-988`: the winner's `after_hash` is the merge"
    );
    let docs_merged = merges(&git, &fix.docs.path).await;
    assert_eq!(
        docs_merged.len(),
        1,
        "`docs` merged exactly once: {docs_merged:?}"
    );
    assert_eq!(
        docs_merged[0][1..],
        [fix.docs.head.clone(), docs_after],
        "every repo of the scope is merged, not only the primary"
    );
    assert_eq!(head_of(&git, &fix.docs.path).await, docs_merged[0][0]);
    assert_eq!(
        fix.docs_commit(&prd).await.after_hash.as_deref(),
        Some(docs_merged[0][0].as_str())
    );
}
