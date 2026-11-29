//! MOD-4 M5 recovery sweep; M6 carried fixes, the maintainer drives.

use super::*;

// -- MOD-4 milestone 5: the recovery sweep (plan D89-D98, blueprint A-2, A-3) -----------------------

/// A process killed mid-walk (plan D100, blueprint A-2): `StartRun` on `item` is polled until
/// `stalled` fires and then dropped, and the run it left `running` is handed back.
///
/// # Panics
/// When the walk finishes instead of stalling, or leaves no `running` run on the item.
pub(super) async fn crash<O: Orchestrate>(orch: &O, item: ItemId, stalled: &Notify) -> RunId {
    until_stalled(
        orch.dispatch(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        }),
        stalled,
    )
    .await;
    orch.store()
        .runs(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the crash left the run `running`")
        .id
}

/// Every phase of `FEAT-3` at `gate`, `mutate` applied after, and both review attempts scripted
/// to approve so an ungated walk reaches `done` (blueprint F-S: every seeded phase is `always`).
pub(super) async fn feat_3_gated<O: Orchestrate>(
    orch: &O,
    gate: Gate,
    mutate: impl Fn(&mut StepGraphPhase),
) {
    free_feat_3(orch).await;
    repoint(orch, ids::HTUI_FEAT_3, |phase| {
        phase.gate = gate;
        mutate(phase);
    })
    .await;
    for attempt in [1, 2] {
        orch.script("review", attempt, ScriptedStep::review("approve", "fine"));
    }
}

/// The step at `(position, attempt)` as the store has it now.
pub(super) async fn step_at<O: Orchestrate>(
    orch: &O,
    run: RunId,
    position: i32,
    attempt: i32,
) -> RunStep {
    at(&steps_of(orch, run).await, position, attempt).clone()
}

/// `{repo} {path} before_hash {base_ref}`, blueprint §9.3's `{tree}` for a tree with no label.
pub(super) async fn tree_text<O: Orchestrate>(orch: &O, step: StepId) -> String {
    orch.store()
        .step_trees(step)
        .await
        .expect("MemStore never fails a read")
        .iter()
        .map(|tree| {
            format!(
                "{} {} before_hash {}",
                tree.repo_id, tree.path, tree.base_ref
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The run's row and its steps, for "the sweep touched nothing".
pub(super) async fn rows_of<O: Orchestrate>(orch: &O, run: RunId) -> (Run, Vec<RunStep>) {
    (run_of(orch, run).await, steps_of(orch, run).await)
}

/// ANA-2 §12 criterion 18, first half (`docs/ANA-2.md:2135-2136`, plan D90, D91): a step whose
/// session finished and whose artefacts both landed — the document and every repo's
/// `after_hash` — is adopted through the gate table it would have met. Ungated it is `done` and
/// the run walks on; gated it parks, and is not `done`.
pub(super) async fn a_finished_step_is_adopted_through_its_gate<H: CaseHarness>(harness: &H) {
    for gate in [Gate::Never, Gate::Always] {
        let orch = harness.fresh();
        let repo = primary_repo(&orch).await;
        feat_3_gated(&orch, Gate::Never, |phase| {
            if phase.name == "prd" {
                phase.gate = gate;
            }
        })
        .await;
        let stalled = orch.stall_after_done("prd", 1, None, true);
        let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
        let prd = step_at(&orch, run, 0, 1).await;
        assert_eq!(prd.status, StepStatus::Running, "the crash left `prd` live");
        let before = orch
            .store()
            .step_commits(prd.id)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|row| row.repo_id == repo)
            .expect("stage 2 recorded the base")
            .before_hash;
        // The crash left the run leased to `orch`: the capture lands under its lease.
        orch.store()
            .record_commits(
                StepFence::Lease(orch.owner()),
                prd.id,
                &[htui_core::model::RunStepCommit {
                    run_step_id: prd.id,
                    repo_id: repo,
                    before_hash: before,
                    after_hash: Some("fake:after:x".to_owned()),
                }],
            )
            .await
            .expect("MemStore records the capture that landed");

        let other = orch.restarted();
        let adopted = other.sweep().await.expect("the sweep adopts");
        let prd = step_at(&other, run, 0, 1).await;
        if gate == Gate::Never {
            assert_eq!(
                adopted,
                [Adopted {
                    run,
                    next: Next::Walk
                }]
            );
            assert_eq!(prd.status, StepStatus::Done, "D91: re-settled and passed");
            assert_eq!(
                other.isolator().reconciles(),
                [(prd.id, Vec::new())],
                "D91's `Advance` merges the winner, and exactly once (blueprint A-3)"
            );
            let resumed = other.resume(run).await.expect("the adopter walks it");
            assert!(
                matches!(
                    resumed,
                    Resume::Walked(Rest {
                        run: RunStatus::Done,
                        ..
                    })
                ),
                "{resumed:?}"
            );
        } else {
            assert_eq!(adopted.len(), 1);
            assert!(
                matches!(
                    &adopted[0].next,
                    Next::Parked(Rest {
                        run: RunStatus::AwaitingApproval,
                        ..
                    })
                ),
                "{adopted:?}"
            );
            assert_eq!(
                prd.status,
                StepStatus::AwaitingApproval,
                "gated, so not `done`"
            );
            assert_eq!(
                run_of(&other, run).await.status,
                RunStatus::AwaitingApproval
            );
        }
    }
}

/// Criterion 18, second half (`:2136-2137`, plan D92): a step with no document is unfinished.
/// Its `worktree` tree is resettable (the reset touches nothing, OQ-8), so the step is failed
/// `interrupted`, a note names it and its tree, attempt 2 is admitted, and the walk finishes.
/// Base equality between the attempts is real git's to assert (blueprint F-D).
pub(super) async fn an_unfinished_step_is_reset_and_retried<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    let trees = tree_text(&orch, prd.id).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let steps = steps_of(&other, run).await;
    let first = at(&steps, 0, 1);
    assert_eq!(
        (first.status, first.gate_note.as_deref(), first.gate_outcome),
        (StepStatus::Failed, Some("interrupted"), None),
        "plan D89: a crash is not a gate answer"
    );
    assert_eq!(at(&steps, 0, 2).status, StepStatus::Pending);
    assert_eq!(other.isolator().resets(), 1);
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    let n1 = format!(
        "interrupted: step {} (`prd` attempt 1) did not finish; trees: {trees}; retrying as \
         attempt 2",
        prd.id
    );
    assert!(notes.contains(&n1), "{n1}\n{notes:?}");

    let resumed = other.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::Done,
                ..
            })
        ),
        "{resumed:?}"
    );
}

/// Plan D92's out-of-budget branch and blueprint A-8: with `retry_limit = 0` the interrupted
/// step parks the run `interrupted: prd` rather than failing it, and a human's `RetryStep`
/// admits attempt 2 anyway — the budget bounds automatic retries, and a crash is not one.
pub(super) async fn an_interrupted_step_out_of_budget_parks<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| phase.retry_limit = 0).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    let trees = tree_text(&orch, prd.id).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Parked(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                failure: Some(RunFailure::Interrupted {
                    phase: "prd".to_owned(),
                    reset: true,
                }),
            }),
        }]
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        run_of(&other, run).await.failure,
        None,
        "R-3: parked, not failed"
    );
    assert_eq!(
        state_of(&other, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );
    let n3 = format!(
        "interrupted: retry budget spent: step {} (`prd` attempt 1); trees: {trees}; the run is \
         parked",
        prd.id
    );
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    assert!(notes.contains(&n3), "{n3}\n{notes:?}");

    let outcome = other
        .dispatch(Command::RetryStep { run, step: prd.id })
        .await
        .expect("A-8: an interrupted step is retryable past its budget");
    assert!(
        matches!(outcome, CommandOutcome::Retried { step, .. } if step == prd.id),
        "{outcome:?}"
    );
    assert_eq!(
        step_at(&other, run, 0, 2).await.status,
        StepStatus::AwaitingApproval,
        "attempt 2 was admitted and walked to its `always` gate"
    );
}

/// ANA-2 §12 criterion 12, the fake's half (`:2118-2119`, plan D93): a `local` tree recorded
/// dirty at step start is never reset. The step fails `interrupted, tree not reset`, the run
/// parks, the isolator is never asked, and the note names the tree's path and `before_hash`.
pub(super) async fn a_dirty_tree_is_never_reset<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.isolation = Some(Isolation::Local);
        }
    })
    .await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    let mut trees = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert!(!trees.is_empty(), "stage 2 recorded the tree");
    for tree in &mut trees {
        tree.dirty = true;
    }
    orch.store()
        .upsert_step_tree(StepFence::Lease(orch.owner()), prd.id, &trees)
        .await
        .expect("MemStore rewrites the rows");
    let listed = tree_text(&orch, prd.id).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1);
    assert!(
        matches!(
            &adopted[0].next,
            Next::Parked(Rest {
                run: RunStatus::AwaitingApproval,
                failure: Some(RunFailure::Interrupted { reset: false, .. }),
                ..
            })
        ),
        "{adopted:?}"
    );
    let prd = step_at(&other, run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted, tree not reset"))
    );
    assert_eq!(other.isolator().resets(), 0, "no `git` write on this path");
    let n2 = format!(
        "interrupted, tree not reset: step {} (`prd` attempt 1); trees: {listed}; reason: dirty \
         at step start; the run is parked for a human",
        prd.id
    );
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    assert!(notes.contains(&n2), "{n2}\n{notes:?}");
    assert!(n2.contains(&trees[0].path) && n2.contains(&trees[0].base_ref));
}

/// Plan D97 (blueprint F-A, A-3): a crash between stage 6's `done` and the merge leaves an
/// unmerged winner the cursor would walk past. The adopter reconciles it exactly once before
/// the walk goes on.
pub(super) async fn a_crash_before_reconcile_is_reconciled_on_adoption<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    let stalled = orch.isolator().stall_nth_reconcile(1);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Done, "stage 6 moved it `done`");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Running);

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    assert_eq!(
        other.isolator().reconciles(),
        [(prd.id, Vec::new())],
        "exactly one reconcile of the winner (blueprint A-3)"
    );
}

/// Plan D97 as redefined (C129): after a review rejection the retired review of attempt 1 sits
/// at the next position, and the frontier is still implement attempt 2. The adopter reconciles
/// it once, and the walk runs review attempt 2 over it.
pub(super) async fn a_crash_between_done_and_reconcile_after_a_review_rejection_is_reconciled<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    // prd, plan and implement 1 each reconcile once; review 1 does not, because stage 6's
    // automatic rejection retires it through the loop and lands `Retired` (plan D135), which
    // merges nothing. Implement 2's is the fourth.
    let stalled = orch.isolator().stall_nth_reconcile(4);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let steps = steps_of(&orch, run).await;
    let implement = at(&steps, 2, 2).clone();
    assert_eq!(implement.status, StepStatus::Done);
    assert_eq!(at(&steps, 3, 1).status, StepStatus::Cancelled);
    assert_eq!(
        orch.isolator().reconciles().last(),
        Some(&(implement.id, Vec::new())),
        "the stalled reconcile is implement attempt 2's"
    );

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    assert_eq!(other.isolator().reconciles(), [(implement.id, Vec::new())]);

    let resumed = other.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::Done,
                ..
            })
        ),
        "{resumed:?}"
    );
    assert_eq!(step_at(&other, run, 3, 2).await.status, StepStatus::Done);
}

/// Plan D95: a `running` candidate with no document fails alone, `interrupted`, with no reset
/// and no park, and the judge then compares the two survivors.
pub(super) async fn an_interrupted_candidate_fails_alone<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 0, "complete");
    let stalled = orch.stall_after_done("research", 1, Some((1, 0)), false);
    let run = crash(&orch, ids::HTUI_ANA_2, &stalled).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let steps = steps_of(&other, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1)
            .into_iter()
            .map(|(index, status, _)| (index, status))
            .collect::<Vec<_>>(),
        [
            (0, StepStatus::Done),
            (1, StepStatus::Failed),
            (2, StepStatus::Done),
        ]
    );
    assert_eq!(
        candidate(&steps, 0, 1, 1).gate_note.as_deref(),
        Some("interrupted")
    );
    assert_eq!(
        other.isolator().resets(),
        0,
        "D95: no reset for a candidate"
    );

    other.resume(run).await.expect("the adopter walks it");
    let steps = steps_of(&other, run).await;
    let judge = judge_of(&steps, 0, 1).expect("two survived, so the judge ran");
    let sections = prompt_sections(&other, judge.id).await;
    for (index, expected) in [(0, true), (1, false), (2, true)] {
        assert_eq!(
            sections
                .iter()
                .any(|section| *section == format!("judge_candidate:{index}")),
            expected,
            "candidate {index}: {sections:?}"
        );
    }
}

/// Plan D95 for the judge: a `running` judge is failed `interrupted`, never re-judged, and the
/// walk's `Select` arm parks the slot for a human with that reason (M4 D59).
pub(super) async fn an_interrupted_judge_parks_for_selection<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 0, "complete");
    let stalled = orch.stall_after_done("research:judge", 1, Some((-1, 0)), false);
    let run = crash(&orch, ids::HTUI_ANA_2, &stalled).await;

    let other = orch.restarted();
    other.sweep().await.expect("the sweep adopts");
    let steps = steps_of(&other, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge is a step");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted"))
    );

    let resumed = other.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "{resumed:?}"
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    let parks = selection_parks(&other, ids::HTUI_ANA_2).await;
    assert!(
        parks
            .iter()
            .any(|body| body.contains(" awaits selection: interrupted; ")),
        "{parks:?}"
    );
}

/// Plan D96: a park written before R-5's one-transaction writer could leave a waiting step under
/// a `running` run. The sweep completes the park — run, then item — and moves no step.
pub(super) async fn a_half_written_park_is_completed<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let stalled = orch.stall_after_done("prd", 1, None, true);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert!(
        orch.store()
            .transition_step(
                prd.id,
                StepStatus::Running,
                StepStatus::AwaitingApproval,
                orch.clock().now()
            )
            .await
            .expect("MemStore takes the move"),
        "the park's first write landed"
    );
    let before = steps_of(&orch, run).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1);
    assert!(
        matches!(
            &adopted[0].next,
            Next::Parked(Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "{adopted:?}"
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        state_of(&other, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );
    assert_eq!(steps_of(&other, run).await, before, "no step moved");
}

/// ANA-2 §4.9 `:1306` and plan D88: the sweep adopts only an expired lease on a `running` run.
/// A parked run and a live lease are untouched, row for row — and a process never adopts its
/// own lease, however stale.
pub(super) async fn the_sweep_never_touches_a_parked_run_or_a_live_lease<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    touch(&orch, ids::HTUI_FEAT_3, &["src/**"]).await;
    touch(&orch, ids::HTUI_ANA_2, &["docs/**"]).await;
    let (parked, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let stalled = orch.stall_after_done("research", 1, None, false);
    let live = crash(&orch, ids::HTUI_ANA_2, &stalled).await;

    let other = orch.restarted();
    assert!(
        orch.store()
            .refresh_lease(live, orch.owner(), TimeDelta::days(1) + RESTART_GAP)
            .await
            .expect("MemStore refreshes"),
        "the first process's heartbeat is still beating"
    );
    let before = (rows_of(&orch, parked).await, rows_of(&orch, live).await);

    assert_eq!(other.sweep().await.expect("the sweep runs"), []);
    assert_eq!(
        (rows_of(&orch, parked).await, rows_of(&orch, live).await),
        before
    );

    orch.clock().advance(TimeDelta::days(2));
    assert_eq!(
        orch.sweep().await.expect("the sweep runs"),
        [],
        "plan D88: never this process's own lease"
    );
    assert_eq!(
        (rows_of(&orch, parked).await, rows_of(&orch, live).await),
        before
    );
}

// -- MOD-4 milestone 6: the carried engine fixes (plan D159, D162, D179) ---------------------------

/// The sentence `assemble` refuses [`crate::fake::REFUSED_TEMPLATE_BODY`] with.
pub(super) const REFUSED_PROMPT: &str = "unknown prompt placeholder: {{no_such_placeholder}}";

/// ANA-5 criterion 3 (`docs/ANA-5.md:2271-2273`, MOD-4 plan D162) at `walk_step`: stage 3's
/// assembler refuses `prd`'s own prompt. The step fails with no `gate_note`, the item is
/// `blocked` — not `failed`: the block lands before `finish_run`, which writes no item — the
/// run fails with the refusal, one note says so, and no session ever started.
pub(super) async fn a_prompt_refusal_blocks_the_item_and_starts_no_session<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.refuse_prompt("prd");

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    let expected = RunFailure::PromptRefused {
        phase: "prd".to_owned(),
        reason: REFUSED_PROMPT.to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(0), Some(&expected))
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        row.failure.as_deref(),
        Some("prompt refused at `prd`: unknown prompt placeholder: {{no_such_placeholder}}")
    );
    assert!(row.finished_at.is_some());
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "ANA-5 criterion 3: the item is blocked"
    );

    // MOD-164 D11: the run ends with its capture row, skipped (no light model).
    let steps = without_capture(steps_of(&orch, run).await);
    assert_eq!(steps.len(), 1, "stage 3 fails the one step it reached");
    assert_eq!(steps[0].status, StepStatus::Failed);
    assert_eq!(
        steps[0].gate_note, None,
        "the reason is the run's and the note's, not a gate note"
    );
    assert!(steps[0].prompt_digest.is_none(), "no prompt was recorded");
    assert!(
        orch.store()
            .step_events(steps[0].id)
            .await
            .expect("MemStore never fails a read")
            .unwrap_or_default()
            .is_empty(),
        "and no session started: zero `session_event` rows"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        notes
            .iter()
            .filter(|body| **body == expected.to_string())
            .count(),
        1,
        "one note a human reads: {notes:?}"
    );
    assert_eq!(
        harness_cleanups(&orch),
        1,
        "plan D36: a failed run is cleaned up"
    );
}

/// ANA-5 criterion 3 at `drive_group` (blueprint D195): the group's one prompt is refused before
/// any candidate is live, so every candidate goes `pending -> running -> failed`, the item is
/// `blocked`, the run fails with the refusal, and no candidate started a session.
pub(super) async fn a_prompt_refusal_in_a_fan_out_blocks_the_item<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 2;
        }
    })
    .await;
    orch.refuse_prompt("research");

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    let expected = RunFailure::PromptRefused {
        phase: "research".to_owned(),
        reason: REFUSED_PROMPT.to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(0), Some(&expected))
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [(0, StepStatus::Failed, None), (1, StepStatus::Failed, None)],
        "both candidates failed before a token"
    );
    for step in &steps {
        assert!(step.prompt_digest.is_none());
        assert!(
            orch.store()
                .step_events(step.id)
                .await
                .expect("MemStore never fails a read")
                .unwrap_or_default()
                .is_empty(),
            "no candidate started a session"
        );
    }
    assert_eq!(
        item_of(&orch, ids::HTUI_ANA_2).await.status,
        Status::Blocked
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some(expected.to_string().as_str())
    );
    assert!(
        notes_of(&orch, ids::HTUI_ANA_2)
            .await
            .contains(&expected.to_string()),
        "the item's note names the refusal"
    );
}

/// ANA-2 §12 criterion 3 (`docs/ANA-2.md:2090-2091`, MOD-4 plan D159): a run another process's
/// sweep adopted as `Walk`, whose graph moved meanwhile, **parks** on resume — run and item
/// `awaiting_approval` — rather than being handed back to the next sweep as a `running` run
/// (R-36). It replaces milestone 5's engine test of the release-only answer. A **v1** run
/// (MOD-138 D5); `a_running_v2_run_walks_on_after_a_live_edit` is the v2 twin.
pub(super) async fn a_topology_mismatch_parks_a_running_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    rewrite_as_v1(orch.store(), run).await;

    let other = orch.restarted();
    set_input_kinds(&other, ids::HTUI_FEAT_3, 0, &["spec"]).await;
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );

    let resumed = other.resume(run).await.expect("the run is readable");
    let Resume::TopologyChanged {
        snapshot,
        live,
        rest,
    } = resumed
    else {
        panic!("the live graph moved: {resumed:?}");
    };
    assert_ne!(snapshot, live);
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "parked, not left running"
    );
    let row = run_of(&other, run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.lease_expires_at,
        Some(other.clock().now()),
        "a parked run holds no lease"
    );
    assert_eq!(
        state_of(&other, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );
    assert!(
        notes_of(&other, ids::HTUI_FEAT_3)
            .await
            .iter()
            .any(|body| body.contains("topology mismatch")),
        "the human reads why"
    );
    assert_eq!(
        other.sweep().await.expect("the sweep runs"),
        [],
        "R-36: no sweep adopts the parked run again"
    );
}

/// R-28 (MOD-4 plan D179): `CancelRun` takes the run's lease after its guard and before its first
/// write, so a live lease another process holds refuses it with `LeaseHeld` and nothing moves.
pub(super) async fn cancel_meets_a_live_lease_and_writes_nothing<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let other = orch.restarted();
    assert!(
        orch.store()
            .take_lease(
                run,
                ids::BOX,
                orch.owner(),
                TimeDelta::days(1) + RESTART_GAP
            )
            .await
            .expect("MemStore takes the lease"),
        "the first process takes its released lease back, for a day"
    );
    let before = rows_of(&orch, run).await;

    let refused = other
        .dispatch(Command::CancelRun { run })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    assert_eq!(
        rows_of(&orch, run).await,
        before,
        "every step and the run are unchanged"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    assert_eq!(harness_cleanups(&other), 0, "nothing was cleaned up");
}

/// MOD-24 D3 under a lapsing lease: a cancel is pending on a crashed run, and the lease lapses
/// after the tick's pending rows were read but before the adoption (`cancels_first` saw none).
/// The adoption applies the cancel itself, under the lease it just took: the run ends `cancelled`
/// with its interrupted step cancelled in place, no second attempt, nothing reset or done, and
/// the cancel's row resolved.
pub(super) async fn a_pending_cancel_ends_an_adopted_run_before_its_recovery<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;

    let other = orch.restarted();
    other
        .store()
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect("MemStore queues the cancel");
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert!(
        matches!(
            adopted.as_slice(),
            [Adopted {
                run: adopted_run,
                next: Next::Finished(Rest {
                    run: RunStatus::Cancelled,
                    ..
                }),
            }] if *adopted_run == run
        ),
        "the adoption cancelled it: {adopted:?}"
    );
    let steps = steps_of(&other, run).await;
    assert!(
        steps.iter().all(|step| step.attempt == 1),
        "no attempt was started: {steps:?}"
    );
    assert_eq!(at(&steps, 0, 1).status, StepStatus::Cancelled);
    assert_eq!(other.isolator().resets(), 0, "no recovery reset a tree");
    assert_eq!(run_of(&other, run).await.status, RunStatus::Cancelled);
    assert!(
        other
            .store()
            .pending_commands(other.owner(), ids::BOX)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "the cancel's row is resolved"
    );
}

// -- MOD-4 milestone 6: the maintainer drives it (plan D161, D163, D166, D167) -------------------

/// The HTUI project's active runs, graph and chat alike: a chat run is created `running`, so a
/// promotion that minted one would show here.
pub(super) async fn active_runs_of<O: Orchestrate>(orch: &O) -> usize {
    orch.store()
        .active_runs(&Scope {
            workspace_id: WorkspaceId::new(),
            project_ids: vec![ids::PROJECT_HTUI],
        })
        .await
        .expect("MemStore never fails a read")
}

/// `PromoteStep` on `step`, unwrapped to its answer.
///
/// # Panics
/// When the promotion is refused, which every caller of this helper expects not to be.
pub(super) async fn promote<O: Orchestrate>(
    orch: &O,
    run: RunId,
    step: StepId,
) -> (StepId, Rest, crate::command::Opening) {
    let outcome = orch
        .dispatch(Command::PromoteStep {
            run,
            step,
            chat_open: false,
        })
        .await
        .expect("the step is promotable");
    let CommandOutcome::Promoted {
        step,
        rest,
        opening,
    } = outcome
    else {
        panic!("`PromoteStep` answers `Promoted`, not {outcome:?}");
    };
    (step, rest, *opening)
}

/// ANA-2 §12 criterion 17, first half (`docs/ANA-2.md:2131-2134`, MOD-4 plan D163): `prd`
/// parked at its gate is promoted. The step keeps its id and its `prompt_digest`, gains
/// `promoted_at`, and waits `awaiting_approval` under a parked run (the item reads `needs you`).
/// No chat run is
/// minted, and the opening is a handoff — the fake's `claude` row does not resume (blueprint
/// D192) — in the step's own tree.
pub(super) async fn promote_keeps_the_step_and_writes_no_chat_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    let (runs_before, active_before) = (
        orch.store()
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        active_runs_of(&orch).await,
    );

    let (step, rest, opening) = promote(&orch, run, prd.id).await;
    assert_eq!(step, prd.id, "the same `run_step` (criterion 17)");
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let after = step_at(&orch, run, 0, 1).await;
    assert_eq!(after.id, prd.id);
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(after.promoted_at.is_some(), "`promote_step` stamped it");
    assert_eq!(
        after.prompt_digest, prd.prompt_digest,
        "the step's own prompt is never rewritten"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    let runs = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(runs.len(), runs_before);
    assert!(runs.iter().all(|row| row.kind == RunKind::Graph));
    assert_eq!(
        active_runs_of(&orch).await,
        active_before,
        "zero `run(kind = 'chat')` rows: no run was minted"
    );
    assert_eq!(
        run_of(&orch, run).await.lease_expires_at,
        Some(orch.clock().now()),
        "a parked run holds no lease"
    );
    assert!(
        notes_of(&orch, ids::HTUI_FEAT_3).await.contains(&format!(
            "step {} (`prd` attempt 1) promoted to chat",
            prd.id
        )),
        "the promotion is a note"
    );

    let tree = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|tree| tree.repo_id == repo)
        .expect("stage 2 recorded the primary's tree");
    assert_eq!(
        (
            opening.agent_id,
            opening.agent_name.as_str(),
            opening.model.as_deref(),
            opening.phase.as_str()
        ),
        (ids::AGENT_CLAUDE, "claude", Some("sonnet"), "prd")
    );
    assert_eq!(opening.cwd, std::path::PathBuf::from(&tree.path));
    assert!(opening.extra_dirs.is_empty());
    // MOD-37 M5 (R-48): the seed `claude` row is ACP with `acp.session.resume`, so a step whose
    // log holds a banner resumes its own session, and the handoff rides along as the fallback.
    let banner = promote::banner(
        &orch
            .store()
            .step_events(prd.id)
            .await
            .expect("MemStore never fails a read")
            .unwrap_or_default(),
    );
    assert_eq!(
        banner,
        Some(AgentSessionRef::new(format!("fake-{}", prd.id))),
        "the fake walk recorded its banner"
    );
    assert!(
        matches!(
            &opening.path,
            OpeningPath::Resume { session_ref, text, .. }
                if session_ref.as_str() == format!("fake-{}", prd.id)
                    && text == promote::RESUME_OPENING
        ),
        "{:?}",
        opening.path
    );
    let (text, digest) = opening.path.handoff().expect("the fallback is built");
    assert!(!text.is_empty() && !digest.is_empty());
}

/// MOD-37 M4, R-49 closed by admission (maintainer amendment, 2026-10-03): a promoted
/// `shared_serialized` step's run is `awaiting_approval` for its chat's whole life, and
/// `claim_run`'s rule I (`NotIsolated`) refuses every other run on that repo of the box, in any
/// process. The second item declares disjoint paths, so rule P would admit it: the refusal is the
/// shared checkout's. The promoted run stays parked. What an in-process hold would add (a same-run
/// command between `Promoted` and the chat bind, a second promotion of the step, an isolator
/// rebuild) is recorded LOW in HANDOFF.
pub(super) async fn a_promoted_shared_serialized_step_keeps_other_runs_off_its_repo<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.isolation = Some(Isolation::SharedSerialized);
        }
    })
    .await;
    touch(&orch, ids::HTUI_FEAT_3, &["src/**"]).await;
    touch(&orch, ids::HTUI_ANA_2, &["docs/**"]).await;

    let (first, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "`prd` parks at its gate"
    );
    let prd = step_at(&orch, first, 0, 1).await;
    let trees = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !trees.is_empty()
            && trees
                .iter()
                .all(|tree| tree.mode == Isolation::SharedSerialized),
        "the parked step works in the shared checkout: {trees:?}"
    );
    let (step, rest, _) = promote(&orch, first, prd.id).await;
    assert_eq!(step, prd.id);
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    orch.clock().advance(TimeDelta::seconds(1));

    let (second, claim) = start_refused(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        claim,
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::NotIsolated,
        },
        "the promoted step's shared checkout keeps the second run off the repo"
    );
    assert_eq!(run_of(&orch, second).await.status, RunStatus::Queued);
    assert_eq!(
        run_of(&orch, first).await.status,
        RunStatus::AwaitingApproval,
        "the promoted run is still parked"
    );
    assert!(
        step_at(&orch, first, 0, 1).await.promoted_at.is_some(),
        "the step is still promoted"
    );
}

/// `docs/ANA-2.md:1563`: a `failed` step under a parked run is promotable. Here it is a step the
/// sweep failed `interrupted` and parked out of budget (plan D92, D94); the promotion moves it
/// `failed -> awaiting_approval`, and the handoff says why it stopped.
pub(super) async fn promote_a_failed_step_of_a_parked_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| phase.retry_limit = 0).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let other = orch.restarted();
    other.sweep().await.expect("the sweep adopts");
    let prd = step_at(&other, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Failed);
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );

    let (step, rest, opening) = promote(&other, run, prd.id).await;
    assert_eq!(step, prd.id);
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let after = step_at(&other, run, 0, 1).await;
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(after.promoted_at.is_some());
    let (text, _) = opening.path.handoff().expect("the handoff is built");
    assert!(
        text.contains("interrupted"),
        "the failure reason is the step's gate note: {text}"
    );
}

/// `docs/ANA-2.md:1563`: a finished run has no step to chat with. The refusal names the run, and
/// nothing is written.
pub(super) async fn promote_refuses_a_terminal_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Failed);
    let before = rows_of(&orch, run).await;
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;

    let refused = orch
        .dispatch(Command::PromoteStep {
            run,
            step: prd.id,
            chat_open: false,
        })
        .await
        .expect_err("a finished run");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                status: RunStatus::Failed,
                ..
            }
        ),
        "{refused}"
    );
    assert_eq!(rows_of(&orch, run).await, before, "nothing was written");
    assert_eq!(notes_of(&orch, ids::HTUI_FEAT_3).await, notes);
}

/// MOD-4 plan D163's engine half: a walk dropped mid-session (the worker's preemption, a crash
/// here) leaves `prd` `running` under this process's own live lease. The promotion renews that
/// lease, parks the step `running -> awaiting_approval`, and stamps it.
pub(super) async fn promote_moves_a_dropped_running_step_to_awaiting<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let stalled = orch.stall_after_done("prd", 1, None, true);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    assert_eq!(step_at(&orch, run, 0, 1).await.status, StepStatus::Running);

    let prd = step_at(&orch, run, 0, 1).await;
    let (step, rest, _) = promote(&orch, run, prd.id).await;
    assert_eq!(step, prd.id);
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let after = step_at(&orch, run, 0, 1).await;
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(after.promoted_at.is_some());
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
}

/// `AcceptArtifact` on `step`, from a chat that has ended.
pub(super) async fn accept<O: Orchestrate>(
    orch: &O,
    run: RunId,
    step: StepId,
) -> Result<CommandOutcome, EngineError> {
    orch.dispatch(Command::AcceptArtifact {
        run,
        step,
        chat_live: false,
    })
    .await
}

/// ANA-2 §12 criterion 17, second half (`docs/ANA-2.md:1223-1233`, MOD-4 plan D166): a promoted
/// `prd` is accepted. Its verify runs and is recorded, its tree is captured into one commit row,
/// the step is `done` with `approved`, the merge runs, and the walk goes on to `plan` at
/// `position + 1`, which parks at its gate.
pub(super) async fn accept_artifact_verifies_captures_and_resumes_at_the_next_position<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    promote(&orch, run, prd.id).await;
    orch.verifier().script_report(FakeVerifier::pass());

    let outcome = accept(&orch, run, prd.id)
        .await
        .expect("a promoted step with its document");
    let CommandOutcome::Accepted { rest } = outcome else {
        panic!("`AcceptArtifact` answers `Accepted`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk went on to `plan` and parked at its gate"
    );

    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_outcome, prd.verify_outcome),
        (
            StepStatus::Done,
            Some(GateOutcome::Approved),
            Some(VerifyOutcome::Pass)
        )
    );
    assert!(prd.promoted_at.is_some(), "it stays a promoted step");
    let commits = orch
        .store()
        .step_commits(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(commits.len(), 1, "one repo, one commit row");
    assert_eq!(commits[0].repo_id, repo);
    assert!(commits[0].after_hash.is_some(), "the capture landed");
    assert_eq!(
        command_runs_of(&orch, prd.id)
            .await
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [CommandRunStatus::Done],
        "the verify is recorded"
    );
    assert_eq!(
        step_at(&orch, run, 1, 1).await.status,
        StepStatus::AwaitingApproval,
        "`plan` exists at position + 1"
    );
    assert!(
        orch.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == prd.id),
        "the accepted step was merged"
    );
}

/// `docs/ANA-2.md:1229-1231` (MOD-4 plan D166): accept is refused for a step that was never
/// promoted, for a promoted step with no document, and while a chat is live on the step — and
/// none of the three writes anything. Once the chat wrote the document (blueprint D203's author)
/// and ended, the same accept goes through.
pub(super) async fn accept_artifact_needs_the_document_and_the_promotion<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    orch.script("prd", 1, ScriptedStep::done_without_output());
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::AwaitingApproval);

    let before = rows_of(&orch, run).await;
    let refused = accept(&orch, run, prd.id)
        .await
        .expect_err("never promoted");
    assert!(
        matches!(refused, EngineError::NotPromoted { step } if step == prd.id),
        "{refused}"
    );
    assert_eq!(rows_of(&orch, run).await, before, "nothing written");

    promote(&orch, run, prd.id).await;
    let before = rows_of(&orch, run).await;
    let refused = accept(&orch, run, prd.id)
        .await
        .expect_err("no `prd` document");
    assert!(
        matches!(&refused, EngineError::MissingOutputForApproval { kind, .. } if kind == "prd"),
        "{refused}"
    );
    assert_eq!(rows_of(&orch, run).await, before, "nothing written");

    orch.author(ids::HTUI_FEAT_3, &prd, "prd", "written in the chat")
        .await
        .expect("the store takes the document");
    let before = rows_of(&orch, run).await;
    let refused = orch
        .dispatch(Command::AcceptArtifact {
            run,
            step: prd.id,
            chat_live: true,
        })
        .await
        .expect_err("the chat on the step is live");
    assert!(
        matches!(refused, EngineError::ChatLive { step: Some(step) } if step == prd.id),
        "{refused}"
    );
    assert_eq!(rows_of(&orch, run).await, before, "nothing written");

    let outcome = accept(&orch, run, prd.id)
        .await
        .expect("the chat ended and left its document");
    assert!(
        matches!(outcome, CommandOutcome::Accepted { .. }),
        "{outcome:?}"
    );
    assert_eq!(step_at(&orch, run, 0, 1).await.status, StepStatus::Done);
}

/// Blueprint D194: an accept whose verify fails is refused with the exit code. The outcome is
/// recorded, a note says so, the step stays promoted and parked, the lease is given back, and
/// the walk does not go on.
pub(super) async fn accept_artifact_refuses_a_failed_verify<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    promote(&orch, run, prd.id).await;
    orch.verifier().script_report(FakeVerifier::fail(1));

    let refused = accept(&orch, run, prd.id)
        .await
        .expect_err("the verify failed");
    assert!(
        matches!(
            refused,
            EngineError::AcceptVerifyFailed {
                step,
                exit_code: Some(1)
            } if step == prd.id
        ),
        "{refused}"
    );
    let after = step_at(&orch, run, 0, 1).await;
    assert_eq!(
        (after.status, after.verify_outcome, after.gate_outcome),
        (
            StepStatus::AwaitingApproval,
            Some(VerifyOutcome::Fail),
            None
        )
    );
    assert!(after.promoted_at.is_some(), "the step stays promoted");
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.lease_expires_at,
        Some(orch.clock().now()),
        "the lease was given back"
    );
    assert_eq!(
        steps_of(&orch, run).await.len(),
        1,
        "the walk did not go on"
    );
    assert!(
        notes_of(&orch, ids::HTUI_FEAT_3)
            .await
            .iter()
            .any(|body| body.starts_with("accept refused: ")),
        "a human reads why"
    );
}

/// MOD-4 plan D211 (review H2): the accept's verify runs on a fresh copy of the phase deadline,
/// measured from the accept. A promoted step accepted three hours after its agent started —
/// past the seeded two-hour deadline — still hands the verifier the whole window; measured from
/// the step's `started_at` the remainder would be zero, which the real verifier answers
/// `unavailable` to without running the command, and the chat's edits would merge unverified.
pub(super) async fn accept_artifact_verifies_on_a_deadline_from_the_accept<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    promote(&orch, run, prd.id).await;
    orch.clock().advance(TimeDelta::hours(3));
    orch.verifier().script_report(FakeVerifier::pass());

    let outcome = accept(&orch, run, prd.id)
        .await
        .expect("a promoted step with its document");
    assert!(
        matches!(outcome, CommandOutcome::Accepted { .. }),
        "{outcome:?}"
    );
    let windows = orch
        .verifier()
        .remaining()
        .into_iter()
        .filter(|(step, _)| *step == prd.id)
        .map(|(_, remaining)| remaining)
        .collect::<Vec<_>>();
    assert_eq!(windows.len(), 2, "the walk's verify, then the accept's");
    assert!(
        windows[0].is_some_and(|window| window > std::time::Duration::ZERO),
        "the phase has a deadline, whole when the walk verified: {windows:?}"
    );
    assert_eq!(
        windows[1], windows[0],
        "the accept's verify gets the whole deadline again, measured from the accept"
    );
    assert_eq!(
        step_at(&orch, run, 0, 1).await.verify_outcome,
        Some(VerifyOutcome::Pass)
    );
}

/// MOD-4 plan D211: an accept whose verify comes back `unavailable` is not refused — plan D30's
/// `unavailable` never fails a step, and some of its causes (`no primary tree`) are permanent —
/// but it is recorded, and a note tells the human the merge went in unverified.
pub(super) async fn accept_artifact_notes_an_unavailable_verify<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    promote(&orch, run, prd.id).await;
    // `ShellVerifier`'s timed-out, signalled and cannot-wait reports carry the reason line and
    // then the command's captured tail; the tail belongs to `command_run.output`, not the note.
    let mut report = FakeVerifier::unavailable("verify_command timed out");
    report.output = format!("{}\nrunning 12 tests\ntest parse ... ok", report.output);
    orch.verifier().script_report(report);

    let outcome = accept(&orch, run, prd.id)
        .await
        .expect("an unavailable verify does not refuse the accept");
    let CommandOutcome::Accepted { rest } = outcome else {
        panic!("`AcceptArtifact` answers `Accepted`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk went on to `plan`"
    );
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_outcome, prd.verify_outcome),
        (
            StepStatus::Done,
            Some(GateOutcome::Approved),
            Some(VerifyOutcome::Unavailable)
        )
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.contains(&"accept: verify unavailable: verify_command timed out".to_owned()),
        "a human reads that the merge went in unverified, and only the reason: {notes:?}"
    );
    assert!(
        !notes.iter().any(|note| note.contains("running 12 tests")),
        "the command's tail stays in `command_run.output`: {notes:?}"
    );
}

/// `Unblock` on `item`, unwrapped to its case and rest.
///
/// # Panics
/// When the command is refused, which every caller of this helper expects not to be.
pub(super) async fn unblock<O: Orchestrate>(orch: &O, item: ItemId) -> (UnblockCase, Option<Rest>) {
    let outcome = orch
        .dispatch(Command::Unblock { item })
        .await
        .expect("the item is held by something `Unblock` clears");
    let CommandOutcome::Unblocked {
        item: unblocked,
        case,
        rest,
    } = outcome
    else {
        panic!("`Unblock` answers `Unblocked`, not {outcome:?}");
    };
    assert_eq!(unblocked, item);
    (case, rest)
}

/// Rung 4's `Unblock` round trip (MOD-4 plan D161 case 1): rung 4 at `StartRun` leaves the item
/// `blocked` with no run; `Unblock` reopens it, and once the phase has a candidate again
/// `StartRun` walks it. Criterion 14 itself is
/// `a_capability_refusal_writes_no_run_and_unblock_reopens` (MOD-7 milestone 3, D86).
pub(super) async fn unblock_opens_a_blocked_item_with_no_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.with_candidates("prd", Vec::new());
    orch.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    })
    .await
    .expect_err("rung 4 refuses before a run row exists");
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );

    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((case, rest), (UnblockCase::Reopen, None));
    assert_eq!(item_of(&orch, ids::HTUI_FEAT_3).await.status, Status::Open);
    assert!(
        notes_of(&orch, ids::HTUI_FEAT_3)
            .await
            .contains(&"unblocked: back to `open`".to_owned())
    );
    let refused = orch
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect_err("an open item is not blocked");
    assert!(
        matches!(
            refused,
            EngineError::NotBlocked {
                state: ItemState::Open,
                ..
            }
        ),
        "{refused}"
    );

    orch.with_candidates("prd", vec![(ids::AGENT_CLAUDE, "sonnet")]);
    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "`R` starts a new run on the reopened item"
    );
}

/// R-4 (MOD-4 plan D161 case 2, `docs/ANA-2.md:551`): the review loop escalates — the item
/// `blocked`, the run parked over the rejected review — and no gate verb reaches the run. `Unblock`
/// moves the item back to `open`, where its parked run reads `needs you` (MOD-144); the review is
/// then promoted and approved, and the run finishes.
pub(super) async fn unblock_lets_an_escalated_run_be_promoted_and_approved<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    primary_repo(&orch).await;
    orch.script("review", 1, ScriptedStep::review("approve", "first"));
    orch.script("review", 2, ScriptedStep::review("approve", "second"));
    for hash in ["prd", "plan", "h1", "review-1", "h2", "review-2"] {
        orch.isolator().script_after(Some(hash));
    }
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve(&orch, run, 3).await;
    for note in ["no tests", "still no tests"] {
        answer(
            &orch,
            run,
            GateAnswer::Rejected {
                note: note.to_owned(),
            },
        )
        .await;
        if note == "no tests" {
            approve(&orch, run, 1).await;
        }
    }
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the loop escalated"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let review = step_at(&orch, run, 3, 2).await;
    assert_eq!(review.status, StepStatus::Failed);

    let refused = orch
        .dispatch(Command::PromoteStep {
            run,
            step: review.id,
            chat_open: false,
        })
        .await
        .expect_err("a blocked item is not walked on");
    assert!(
        matches!(refused, EngineError::ItemBlocked { .. }),
        "{refused}"
    );

    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((case, rest), (UnblockCase::FollowRun(run), None));
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "MOD-144: FollowRun moves the item `blocked -> open`"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "its parked run reads `needs you`"
    );

    let (step, _, _) = promote(&orch, run, review.id).await;
    assert_eq!(step, review.id);
    let outcome = orch
        .dispatch(Command::AnswerGate {
            run,
            step: review.id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect("the promoted review has its document");
    let CommandOutcome::Answered { rest } = outcome else {
        panic!("`AnswerGate` answers `Answered`, not {outcome:?}");
    };
    assert_eq!(
        rest.run,
        RunStatus::Done,
        "the review was the last position"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);
}

/// R-7 (MOD-4 plan D161 case 3): a refused reconcile parks the run over a `done` step, which
/// no gate verb reaches. `Unblock` resumes it: the merge is tried again, and the walk goes on to
/// `plan`'s gate.
pub(super) async fn unblock_resumes_a_reconcile_refused_park<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    orch.isolator().refuse_reconcile("dirty_primary_tree");
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Done);
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);

    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(case, UnblockCase::Resume(run));
    assert_eq!(
        rest,
        Some(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: None,
        }),
        "the walk went on to `plan`'s gate"
    );
    assert_eq!(
        orch.isolator().reconciles(),
        [(prd.id, Vec::new()), (prd.id, Vec::new())],
        "refused once, merged on the resume"
    );
    assert_eq!(
        step_at(&orch, run, 1, 1).await.status,
        StepStatus::AwaitingApproval
    );
    assert!(
        notes_of(&orch, ids::HTUI_FEAT_3)
            .await
            .contains(&format!("unblocked: resuming run {run}"))
    );
}

/// The item's `summary` document heads.
pub(super) async fn summaries_of<O: Orchestrate>(
    orch: &O,
    item: ItemId,
) -> Vec<htui_core::model::DocumentHead> {
    orch.store()
        .documents(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|head| head.kind == "summary")
        .collect()
}

/// ANA-2 §12 criterion 20 (`docs/ANA-2.md:2141-2143`, MOD-4 plan D167): a `done` item is closed
/// out. One `summary` document lands at version 1, produced by no step, with a table row per
/// `(repo, step)` that committed; the item is `closed` as the command's resolution with
/// `closed_at` set.
pub(super) async fn close_out_writes_one_summary_and_closes_the_item<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let rest = approve(&orch, run, 4).await;
    assert_eq!(rest.run, RunStatus::Done);
    let key = item_of(&orch, ids::HTUI_FEAT_3).await.key;

    let outcome = orch
        .dispatch(Command::CloseOut {
            item: ids::HTUI_FEAT_3,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect("a done item with no live run");
    let CommandOutcome::ClosedOut {
        item,
        summary,
        version,
    } = outcome
    else {
        panic!("`CloseOut` answers `ClosedOut`, not {outcome:?}");
    };
    assert_eq!((item, version), (ids::HTUI_FEAT_3, 1));
    let document = orch
        .store()
        .document(summary)
        .await
        .expect("MemStore never fails a read")
        .expect("the summary was written");
    assert_eq!(
        (
            document.kind.as_str(),
            document.version,
            document.produced_by_step_id
        ),
        ("summary", 1, None)
    );
    assert_eq!(document.title, format!("Close-out {key}"));
    assert_eq!(
        document
            .body
            .lines()
            .filter(|line| line.starts_with("| htui | "))
            .count(),
        4,
        "one row per step, each committed to the primary:\n{}",
        document.body
    );
    assert_eq!(summaries_of(&orch, ids::HTUI_FEAT_3).await.len(), 1);
    let row = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(row.status, Status::Closed);
    assert_eq!(
        row.resolution,
        Some(Resolution::Done),
        "the command's resolution (MOD-38 D2)"
    );
    assert!(row.closed_at.is_some());
}

/// Criterion 20's refusal: a run of the item is live, so close-out names it, and neither a
/// document nor a move is written.
pub(super) async fn close_out_is_refused_while_a_run_is_live<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;

    let refused = orch
        .dispatch(Command::CloseOut {
            item: ids::HTUI_FEAT_3,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect_err("a live run");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run: live,
                status: RunStatus::AwaitingApproval,
                ..
            } if live == run
        ),
        "{refused}"
    );
    assert!(summaries_of(&orch, ids::HTUI_FEAT_3).await.is_empty());
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
}

/// MOD-150 M2 D7 (R-ENT-9): a `duplicate` close-out with no canonical standing and none named is
/// refused with nothing written; naming the canonical by its key closes the item and records
/// `item -duplicates-> canonical`.
pub(super) async fn close_out_records_the_named_canonical<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let close = |names: Option<&str>| Command::CloseOut {
        item: ids::HTUI_ANA_2,
        resolution: Resolution::Duplicate,
        names: names.map(str::to_owned),
        reconfirm: Vec::new(),
        follow_ups: Vec::new(),
    };
    let refused = orch
        .dispatch(close(None))
        .await
        .expect_err("no canonical stands or is named");
    assert!(
        matches!(
            &refused,
            EngineError::Store(StoreError::Constraint(why))
                if *why == close_out_needs_a_link(ids::HTUI_ANA_2, Resolution::Duplicate)
        ),
        "{refused}"
    );
    assert!(summaries_of(&orch, ids::HTUI_ANA_2).await.is_empty());
    assert_eq!(item_of(&orch, ids::HTUI_ANA_2).await.status, Status::Open);

    let outcome = orch
        .dispatch(close(Some("FEAT-1")))
        .await
        .expect("`FEAT-1` is an item of `htui`");
    let CommandOutcome::ClosedOut { item, version, .. } = outcome else {
        panic!("`CloseOut` answers `ClosedOut`, not {outcome:?}");
    };
    assert_eq!((item, version), (ids::HTUI_ANA_2, 1));
    let canonicals: Vec<(ItemId, ItemId)> = orch
        .store()
        .links(ids::HTUI_ANA_2, 1)
        .await
        .expect("MemStore never fails a read")
        .edges
        .into_iter()
        .filter(|edge| edge.kind == LinkKind::Duplicates)
        .map(|edge| (edge.from_item_id, edge.to_item_id))
        .collect();
    assert_eq!(canonicals, [(ids::HTUI_ANA_2, ids::HTUI_FEAT_1)]);
    let row = item_of(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (row.status, row.resolution),
        (Status::Closed, Some(Resolution::Duplicate))
    );
}
