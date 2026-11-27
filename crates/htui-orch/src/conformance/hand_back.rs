//! MOD-41 T9 hand-back; MOD-26 M1 personas.

use super::*;

// -- MOD-41 T9: the hand-back (plan D12, OQ-1, OQ-6) ---------------------------------------------

/// A step as the hand-back cases compare two runs' rows: `(position, attempt, fanout_index,
/// phase_name, status)`. Ids, instants and notes differ between two harnesses by construction.
pub(super) type Shape = (i32, i32, i32, String, StepStatus);

/// The run's rows as [`Shape`]s, in `(position, attempt, fanout_index)` order.
pub(super) fn shape(steps: &[RunStep]) -> Vec<Shape> {
    steps
        .iter()
        .map(|step| {
            (
                step.position,
                step.attempt,
                step.fanout_index,
                step.phase_name.clone(),
                step.status,
            )
        })
        .collect()
}

/// The command a hand-back case compares (MOD-41 plan D12's table).
#[derive(Debug, Clone, Copy)]
pub(super) enum Act {
    /// `a`: the one parked step approved.
    Approve,
    /// `x`: the one parked step rejected.
    Reject,
    /// `s`: candidate `index` of the parked slot at `position`, attempt 1.
    Select { position: i32, index: i32 },
    /// `r`: the latest attempt at `position` (fan-out index 0 of a group).
    Retry { position: i32 },
    /// `u` in its resume case, on `item`.
    Unblock(ItemId),
    /// `A`: the promoted step at position 0, attempt 1.
    Accept,
}

/// `what` on `run`, unwrapped to the rest its answer carries.
///
/// # Panics
/// When the command is refused, which no hand-back case expects.
pub(super) async fn act<O: Orchestrate>(orch: &O, run: RunId, what: Act) -> Rest {
    match what {
        Act::Approve => answer(orch, run, GateAnswer::Approved).await.1,
        Act::Reject => {
            answer(
                orch,
                run,
                GateAnswer::Rejected {
                    note: "not this".to_owned(),
                },
            )
            .await
            .1
        }
        Act::Select { position, index } => {
            let winner = candidate(&steps_of(orch, run).await, position, 1, index).id;
            let outcome = orch
                .dispatch(Command::SelectFanout {
                    run,
                    position,
                    attempt: 1,
                    winner,
                })
                .await
                .expect("the parked slot is selectable");
            let CommandOutcome::Selected { rest } = outcome else {
                panic!("`SelectFanout` answers `Selected`, not {outcome:?}");
            };
            rest
        }
        Act::Retry { position } => {
            let steps = steps_of(orch, run).await;
            let latest = steps
                .iter()
                .filter(|step| step.position == position && step.fanout_index >= 0)
                .max_by_key(|step| (step.attempt, std::cmp::Reverse(step.fanout_index)))
                .expect("the position has a step to retry");
            let outcome = orch
                .dispatch(Command::RetryStep {
                    run,
                    step: latest.id,
                })
                .await
                .expect("the step is retryable");
            let CommandOutcome::Retried { rest, .. } = outcome else {
                panic!("`RetryStep` answers `Retried`, not {outcome:?}");
            };
            rest
        }
        Act::Unblock(item) => {
            let (case, rest) = unblock(orch, item).await;
            assert_eq!(case, UnblockCase::Resume(run));
            rest.expect("the resume case answers a rest")
        }
        Act::Accept => {
            let prd = step_at(orch, run, 0, 1).await;
            let outcome = accept(orch, run, prd.id)
                .await
                .expect("a promoted step with its document");
            let CommandOutcome::Accepted { rest } = outcome else {
                panic!("`AcceptArtifact` answers `Accepted`, not {outcome:?}");
            };
            rest
        }
    }
}

/// The hand-back's own half (MOD-41 plan D12): the command's window is written and its answer is
/// the run `running` with its lease released, so no process holds it and A's owner is gone.
pub(super) async fn assert_handed_back<O: Orchestrate>(a: &O, run: RunId, rest: &Rest) {
    assert_eq!(
        rest.run,
        RunStatus::Running,
        "plan D12: the hand-back walks no tail; the run is left `running` for the box's worker"
    );
    let row = run_of(a, run).await;
    assert_eq!(row.status, RunStatus::Running);
    assert!(
        row.lease_expires_at
            .is_some_and(|until| until <= a.clock().now()),
        "the lease was released: {:?}",
        row.lease_expires_at
    );
    assert!(
        !a.store()
            .refresh_lease(run, a.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "and it is no longer the handing process's"
    );
}

/// The adopter's half (MOD-41 plan D12): `b.sweep()` adopts `run`, and a [`Next::Walk`] is
/// walked through `b.resume(run)`, as the runtime does (`sweep` alone never walks). A recovery
/// that lands the run itself — a park or a finish — answers [`Resume::Walked`] with that rest.
///
/// # Panics
/// When the sweep does not adopt the run, or its recovery errs.
pub(super) async fn adopted<O: Orchestrate>(b: &O, run: RunId) -> Resume {
    let adopted = b.sweep().await.expect("the sweep adopts");
    let next = adopted
        .into_iter()
        .find(|adopted| adopted.run == run)
        .unwrap_or_else(|| panic!("the handed-back run {run} was adopted"))
        .next;
    match next {
        Next::Walk => b.resume(run).await.expect("the adopter walks it"),
        Next::Parked(rest) | Next::Finished(rest) => Resume::Walked(rest),
        Next::Error(err) => panic!("the adopter could not recover the handed-back run: {err}"),
    }
}

/// MOD-41 plan D12, R-1: `what` in-process on `control`, and handed back on `a` then adopted and
/// walked by `a.restarted()`, rest where they rest and write the same rows. Answers the adopter.
pub(super) async fn hand_back_matches<O: Orchestrate>(
    control: (&O, RunId),
    handed: (&O, RunId),
    what: Act,
) -> O {
    let (c, c_run) = control;
    let expected = act(c, c_run, what).await;
    let expected_steps = shape(&steps_of(c, c_run).await);

    let (a, run) = handed;
    a.set_tails(Tails::HandBack);
    let rest = act(a, run, what).await;
    assert_handed_back(a, run, &rest).await;

    let b = a.restarted();
    let Resume::Walked(rest) = adopted(&b, run).await else {
        panic!("{what:?}: the live graph did not move, so the adopter walks its snapshot");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (expected.run, expected.position, expected.failure),
        "{what:?}: the adopter rests the run where the in-process command did"
    );
    assert_eq!(
        shape(&steps_of(&b, run).await),
        expected_steps,
        "{what:?}: and writes the same rows"
    );
    b
}

/// `FEAT-3` started and parked at `prd`'s gate.
pub(super) async fn parked_at_prd<O: Orchestrate>(orch: &O) -> RunId {
    free_feat_3(orch).await;
    start(orch, ids::HTUI_FEAT_3).await.0
}

/// How many merges of `step` the two processes' isolators recorded between them.
pub(super) fn merges_of<O: Orchestrate>(a: &O, b: &O, step: StepId) -> usize {
    a.isolator()
        .reconciles()
        .iter()
        .chain(b.isolator().reconciles().iter())
        .filter(|(winner, _)| *winner == step)
        .count()
}

/// MOD-41 plan D12 (`a`): an approval handed back is finished by the adopter's frontier
/// reconcile, which merges `prd`, and its walk parks at `plan`'s gate, as the in-process tail did.
pub(super) async fn an_approval_handed_back_is_walked_by_the_adopter<H: CaseHarness>(harness: &H) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_at_prd(&control).await;
    let run = parked_at_prd(&a).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Approve,
    ))
    .await;
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        b.isolator().reconciles(),
        [(prd.id, Vec::new())],
        "the adopter's frontier reconcile finished the approval (plan D97)"
    );
}

/// `FEAT-3` walked to its first `review` gate, both review attempts scripted to approve.
pub(super) async fn parked_at_review<O: Orchestrate>(orch: &O) -> RunId {
    free_feat_3(orch).await;
    orch.script("review", 1, ScriptedStep::review("approve", "first"));
    orch.script("review", 2, ScriptedStep::review("approve", "second"));
    let run = start(orch, ids::HTUI_FEAT_3).await.0;
    approve(orch, run, 3).await;
    run
}

/// MOD-41 plan D12 (`x`): a rejection handed back is finished by D131's `settle_failed`. A
/// loopable review's rejection runs the review loop and parks the next `implement`; a rejection
/// with no loop fails the run `rejected`. Both as the in-process tail.
pub(super) async fn a_rejection_handed_back_is_walked_by_the_adopter<H: CaseHarness>(harness: &H) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_at_review(&control).await;
    let run = parked_at_review(&a).await;
    let b = hand_back_matches((&control, c_run), (&a, run), Act::Reject).await;
    assert_eq!(
        step_at(&b, run, 2, 2).await.status,
        StepStatus::AwaitingApproval,
        "the loop resumed and parked the re-run implement"
    );

    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_at_prd(&control).await;
    let run = parked_at_prd(&a).await;
    let b = hand_back_matches((&control, c_run), (&a, run), Act::Reject).await;
    let row = run_of(&b, run).await;
    assert_eq!(row.status, RunStatus::Failed, "no loop: the run ends");
    assert_eq!(
        row.failure,
        Some(
            RunFailure::Rejected {
                phase: "prd".to_owned()
            }
            .to_string()
        )
    );
}

/// `ANA-2`'s `research` fanned out three ways with no judge, parked for a human's selection.
pub(super) async fn selection_parked<O: Orchestrate>(orch: &O) -> RunId {
    fan_research(orch, Gate::Never, false).await;
    research_candidates(orch, 1);
    let (run, rest) = start(orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    run
}

/// MOD-41 plan D12 (`s`): a selection handed back is finished by the adopter's frontier
/// reconcile, which merges the winner over its siblings, and the walk finishes the run.
pub(super) async fn a_selection_handed_back_is_walked_by_the_adopter<H: CaseHarness>(harness: &H) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = selection_parked(&control).await;
    let run = selection_parked(&a).await;
    let what = Act::Select {
        position: 0,
        index: 1,
    };

    let b = hand_back_matches((&control, c_run), (&a, run), what).await;
    let winner = candidate(&steps_of(&b, run).await, 0, 1, 1).id;
    let merges: Vec<_> = b
        .isolator()
        .reconciles()
        .into_iter()
        .filter(|(merged, _)| *merged == winner)
        .collect();
    assert_eq!(
        merges.len(),
        1,
        "the human's pick was merged once: {merges:?}"
    );
    assert_eq!(merges[0].1.len(), 2, "over its two siblings");
}

/// `FEAT-3`'s `prd` crashed with a `local` tree recorded dirty, and a second process's sweep
/// parked the run over the failed step (plan D93): the process that acts next, and the run.
pub(super) async fn parked_over_a_dirty_tree<H: CaseHarness>(harness: &H) -> (H::Orch, RunId) {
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
    for tree in &mut trees {
        tree.dirty = true;
    }
    orch.store()
        .upsert_step_tree(StepFence::Lease(orch.owner()), prd.id, &trees)
        .await
        .expect("MemStore rewrites the rows");
    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert!(
        matches!(
            &adopted[..],
            [Adopted {
                next: Next::Parked(_),
                ..
            }]
        ),
        "{adopted:?}"
    );
    assert_eq!(step_at(&other, run, 0, 1).await.status, StepStatus::Failed);
    (other, run)
}

/// MOD-41 plan D12 (`r` on a `failed` step): the retry's `admit` is in the handed-back window,
/// so the adopter walks the new attempt rather than reading D131's unfinished failure.
pub(super) async fn a_retry_of_a_failed_step_handed_back_is_walked_by_the_adopter<
    H: CaseHarness,
>(
    harness: &H,
) {
    let (control, c_run) = parked_over_a_dirty_tree(harness).await;
    let (a, run) = parked_over_a_dirty_tree(harness).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Retry { position: 0 },
    ))
    .await;
    assert_eq!(
        step_at(&b, run, 0, 2).await.status,
        StepStatus::AwaitingApproval,
        "attempt 2 was walked to its gate"
    );
}

/// `FEAT-3` parked over a reconcile its isolator refused (R-7): `prd` is `done`, unmerged.
pub(super) async fn parked_over_a_refused_reconcile<O: Orchestrate>(orch: &O) -> RunId {
    primary_repo(orch).await;
    free_feat_3(orch).await;
    repoint(orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    orch.isolator().refuse_reconcile("dirty_primary_tree");
    let (run, rest) = start(orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    run
}

/// MOD-41 plan D12 (`u`, resume case): the handed-back unblock only unparks, and the adopter's
/// `resume` merges `prd` and walks on to `plan`'s gate, as the in-process resume did.
pub(super) async fn a_resume_handed_back_is_walked_by_the_adopter<H: CaseHarness>(harness: &H) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_over_a_refused_reconcile(&control).await;
    let run = parked_over_a_refused_reconcile(&a).await;
    assert_eq!(state_of(&a, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Unblock(ids::HTUI_FEAT_3),
    ))
    .await;
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        b.isolator().reconciles(),
        [(prd.id, Vec::new())],
        "the adopter merged `prd` once"
    );
}

/// `FEAT-3` parked at `prd`'s gate and rejected by a process that crashed before its unpark
/// (MOD-37 R-31): `prd` is `failed` + `rejected`, the run still `awaiting_approval` (the item
/// reads `needs you`).
pub(super) async fn parked_over_a_crashed_rejection<O: Orchestrate>(orch: &O) -> RunId {
    let run = parked_at_prd(orch).await;
    let prd = step_at(orch, run, 0, 1).await;
    assert!(
        orch.store()
            .answer_gate(
                prd.id,
                GateOutcome::Rejected,
                Some("not like this".to_owned()),
                orch.clock().now()
            )
            .await
            .expect("MemStore takes the answer"),
        "the rejection's first write landed and its unpark did not"
    );
    assert_eq!(run_of(orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(state_of(orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    run
}

/// MOD-37 R-31 (review L1): `u` handed back over a rejection a crash left parked unparks it
/// (`hand_back_resume` reads `resumable`, not only `resumable_park`), and the adopter's recovery
/// owes the rejection through plan D131's `settle_failed`: `prd` cannot loop, so the run fails
/// `Rejected`, as the in-process resume did.
pub(super) async fn a_crashed_rejection_handed_back_is_failed_by_the_adopter<H: CaseHarness>(
    harness: &H,
) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_over_a_crashed_rejection(&control).await;
    let run = parked_over_a_crashed_rejection(&a).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Unblock(ids::HTUI_FEAT_3),
    ))
    .await;
    let row = run_of(&b, run).await;
    assert_eq!(
        row.status,
        RunStatus::Failed,
        "the adopter owed the rejection"
    );
    assert_eq!(
        row.failure,
        Some(
            RunFailure::Rejected {
                phase: "prd".to_owned()
            }
            .to_string()
        )
    );
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_outcome, prd.gate_note.as_deref()),
        (
            StepStatus::Failed,
            Some(GateOutcome::Rejected),
            Some("not like this")
        ),
        "the crashed rejection's row is kept"
    );
    assert_eq!(
        state_of(&b, ids::HTUI_FEAT_3).await,
        ItemState::Failed,
        "the item reads the run's `failed` after the unpark (MOD-144)"
    );
}

/// `FEAT-3`'s `prd` promoted at its gate, with a passing verify scripted for the accept.
pub(super) async fn promoted_prd<O: Orchestrate>(orch: &O) -> RunId {
    primary_repo(orch).await;
    let run = parked_at_prd(orch).await;
    let prd = step_at(orch, run, 0, 1).await;
    promote(orch, run, prd.id).await;
    orch.verifier().script_report(FakeVerifier::pass());
    run
}

/// MOD-41 plan D12 (`A`): the accept's verify runs in the handing process (its window), then its
/// approval is handed back and finished by the adopter.
pub(super) async fn an_accept_handed_back_is_walked_by_the_adopter<H: CaseHarness>(harness: &H) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = promoted_prd(&control).await;
    let run = promoted_prd(&a).await;

    let b = hand_back_matches((&control, c_run), (&a, run), Act::Accept).await;
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        (prd.gate_outcome, prd.verify_outcome),
        (Some(GateOutcome::Approved), Some(VerifyOutcome::Pass)),
        "the verify ran in the handing process"
    );
    assert!(
        b.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == prd.id),
        "the adopter merged the accepted step"
    );
}

/// MOD-41 plan D12 (`r` on an `awaiting_approval` step): the new attempt is admitted inside the
/// window, so the adopter walks it and never reconciles the previous winner a second time.
pub(super) async fn a_retry_of_an_awaiting_step_handed_back_is_walked_by_the_adopter<
    H: CaseHarness,
>(
    harness: &H,
) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = parked_at_prd(&control).await;
    approve(&control, c_run, 1).await;
    let run = parked_at_prd(&a).await;
    approve(&a, run, 1).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Retry { position: 1 },
    ))
    .await;
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        merges_of(&a, &b, prd.id),
        1,
        "the previous winner was merged once, by its own approval"
    );
}

/// `ANA-2` with `research` ungated and `verdict` fanned out three ways with no judge: the walk
/// merges `research` and parks the `verdict` slot for a human.
pub(super) async fn verdict_slot_parked<O: Orchestrate>(orch: &O) -> RunId {
    repoint(orch, ids::HTUI_ANA_2, |phase| {
        phase.gate = Gate::Never;
        if phase.name == "verdict" {
            phase.fan_out = 3;
        }
    })
    .await;
    let (run, rest) = start(orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the `verdict` slot awaits a human"
    );
    run
}

/// MOD-41 plan D12 (`r` on a group): the slot is retired and the next group admitted inside the
/// window, so the adopter walks it and never reconciles the previous winner a second time.
pub(super) async fn a_group_retry_handed_back_is_walked_by_the_adopter<H: CaseHarness>(
    harness: &H,
) {
    let (control, a) = (harness.fresh(), harness.fresh());
    let c_run = verdict_slot_parked(&control).await;
    let run = verdict_slot_parked(&a).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Retry { position: 1 },
    ))
    .await;
    let research = step_at(&b, run, 0, 1).await;
    assert_eq!(
        merges_of(&a, &b, research.id),
        1,
        "the previous winner was merged once, by its own walk"
    );
    assert_eq!(
        slot_of(&steps_of(&b, run).await, 1, 2).len(),
        3,
        "the next group was admitted whole"
    );
}

/// `FEAT-3` with no retry budget, whose `prd` crashed unfinished and was parked `interrupted` by
/// a second process's sweep (plan D92, blueprint A-8): the process that acts next, and the run.
pub(super) async fn parked_interrupted_out_of_budget<H: CaseHarness>(
    harness: &H,
) -> (H::Orch, RunId) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| phase.retry_limit = 0).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert!(
        matches!(
            &adopted[..],
            [Adopted {
                next: Next::Parked(Rest {
                    failure: Some(RunFailure::Interrupted { .. }),
                    ..
                }),
                ..
            }]
        ),
        "{adopted:?}"
    );
    (other, run)
}

/// MOD-41 plan D12 (`r` past the budget): without the window's `admit`, the adopter would read
/// the retried step as D131's unfinished failure and re-park it `interrupted`. With it, the new
/// attempt walks, as in-process.
pub(super) async fn a_retry_past_the_budget_handed_back_is_walked_not_reparked<H: CaseHarness>(
    harness: &H,
) {
    let (control, c_run) = parked_interrupted_out_of_budget(harness).await;
    let (a, run) = parked_interrupted_out_of_budget(harness).await;

    let b = Box::pin(hand_back_matches(
        (&control, c_run),
        (&a, run),
        Act::Retry { position: 0 },
    ))
    .await;
    assert_eq!(
        step_at(&b, run, 0, 2).await.status,
        StepStatus::AwaitingApproval,
        "attempt 2 walked to its gate; the run was not re-parked `interrupted`"
    );
    assert_eq!(run_of(&b, run).await.failure, None);
}

/// MOD-41 OQ-6, blueprint F-24: the adopter's tail is the crash path. A handed-back approval
/// whose item's graph gained a phase meanwhile is merged by the frontier reconcile first, and
/// then the resume's topology gate parks the run and the item with one `topology mismatch` note.
/// A **v1** run (MOD-138 D5); `a_handed_back_v2_run_on_a_changed_graph_walks_on` is the v2 twin.
pub(super) async fn a_handed_back_run_on_a_changed_graph_parks_with_the_topology_note<
    H: CaseHarness,
>(
    harness: &H,
) {
    let a = harness.fresh();
    let run = parked_at_prd(&a).await;
    rewrite_as_v1(a.store(), run).await;
    a.set_tails(Tails::HandBack);
    let rest = act(&a, run, Act::Approve).await;
    assert_handed_back(&a, run, &rest).await;
    insert_verify_phase(&a, ids::HTUI_FEAT_3).await;

    let b = a.restarted();
    let resumed = adopted(&b, run).await;
    assert!(
        matches!(
            resumed,
            Resume::TopologyChanged {
                rest: Rest {
                    run: RunStatus::AwaitingApproval,
                    ..
                },
                ..
            }
        ),
        "{resumed:?}"
    );
    assert_eq!(run_of(&b, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(state_of(&b, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    let notes = notes_of(&b, ids::HTUI_FEAT_3).await;
    assert_eq!(
        notes
            .iter()
            .filter(|body| body.starts_with("topology mismatch"))
            .count(),
        1,
        "{notes:?}"
    );
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        b.isolator().reconciles(),
        [(prd.id, Vec::new())],
        "F-24: the frontier merge happened before the topology gate"
    );
}

/// MOD-41 plan D12: a hand-back writes its window and nothing past it. After the approval the
/// rows are the ones before with the answered step moved, no step exists at a later position,
/// and the run is `running` with its lease released.
pub(super) async fn a_hand_back_writes_no_step_past_the_window<H: CaseHarness>(harness: &H) {
    let a = harness.fresh();
    let run = parked_at_prd(&a).await;
    let before = shape(&steps_of(&a, run).await);
    assert_eq!(
        before,
        [(0, 1, 0, "prd".to_owned(), StepStatus::AwaitingApproval)]
    );

    a.set_tails(Tails::HandBack);
    let rest = act(&a, run, Act::Approve).await;
    assert_handed_back(&a, run, &rest).await;
    assert_eq!(
        shape(&steps_of(&a, run).await),
        [(0, 1, 0, "prd".to_owned(), StepStatus::Done)],
        "the answered step moved, and nothing else was written"
    );
    assert!(
        a.isolator().reconciles().is_empty(),
        "the merge is the adopter's"
    );
}

// -- MOD-26 milestone 1: personas reach the walk (plan D9, D12, D13, OQ-2) -----------------------

/// MOD-26: binds `persona` (by name, read through `personas()`) to `item`'s phase `phase` with
/// `update_phase`, [`repoint`]'s shape; answers the persona row.
///
/// # Panics
/// When the persona or the phase is not there, or the write is refused.
pub(super) async fn bind_persona<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    phase: &str,
    persona: &str,
) -> Persona {
    let row = orch
        .store()
        .personas()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.name == persona)
        .unwrap_or_else(|| panic!("the store holds the `{persona}` persona"));
    let graph = orch
        .store()
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let target = &graph
        .phases
        .iter()
        .find(|candidate| candidate.phase.name == phase)
        .unwrap_or_else(|| panic!("the graph names a `{phase}` phase"))
        .phase;
    let outcome = orch
        .store()
        .update_phase(
            target.id,
            target.updated_at,
            PhasePatch {
                persona: Some(Some(row.id)),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the persona names a row");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the phase's version is current: {outcome:?}"
    );
    row
}

/// The frame a persona section opens with (MOD-26 B-20).
pub(super) fn frame_of(persona: &str) -> String {
    format!("<section name=\"persona\" persona=\"{persona}\">\n")
}

/// The run's stored snapshot, decoded.
///
/// # Panics
/// When the run carries no snapshot, which the walk always writes.
pub(super) async fn snapshot_of<O: Orchestrate>(orch: &O, run: RunId) -> GraphSnapshot {
    serde_json::from_value(
        run_of(orch, run)
            .await
            .graph_snapshot
            .expect("the walk created the run with a snapshot"),
    )
    .expect("the engine wrote a `GraphSnapshot`")
}

/// MOD-26 D13: `reviewer` bound to `FEAT-3`'s first phase. The step's prompt sections are
/// `template`, then `persona` (`template` keeps `sections[0]`), and its recorded text opens with
/// the persona's frame.
pub(super) async fn a_persona_bound_phase_prompt_carries_the_persona_section<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let reviewer = bind_persona(&orch, ids::HTUI_FEAT_3, "prd", "reviewer").await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let prd = at(&steps_of(&orch, run).await, 0, 1).clone();
    let sections = prompt_sections(&orch, prd.id).await;
    assert_eq!(
        sections.get(..2),
        Some(["template".to_owned(), "persona".to_owned()].as_slice()),
        "{sections:?}"
    );
    let text = prompt_text(&orch, prd.id).await;
    assert!(
        text.starts_with(&format!("{}{}", frame_of("reviewer"), reviewer.body)),
        "the prompt opens with the persona frame and its body:\n{text}"
    );
}

/// MOD-26 I-3 (D9): `reviewer` bound to `FEAT-3`'s second phase, edited after `StartRun`. The
/// second step's prompt carries the body frozen at `StartRun` and the snapshot keeps the
/// pre-edit digest.
pub(super) async fn a_persona_edit_after_start_run_does_not_reach_the_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let reviewer = bind_persona(&orch, ids::HTUI_FEAT_3, "plan", "reviewer").await;
    let frozen = SnapshotPersona::freeze(&reviewer).expect("a seed persona freezes");

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.position, Some(0), "the run parks at `prd`");
    let edited = orch
        .store()
        .update_persona(
            reviewer.id,
            reviewer.updated_at,
            PersonaPatch {
                body: Some("changed\n".to_owned()),
                ..PersonaPatch::default()
            },
        )
        .await
        .expect("the edit is valid");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");

    let (parked, _) = answer(&orch, run, GateAnswer::Approved).await;
    assert_eq!(parked.position, 0);
    let plan = at(&steps_of(&orch, run).await, 1, 1).clone();
    let text = prompt_text(&orch, plan.id).await;
    assert!(
        text.starts_with(&format!("{}{}", frame_of("reviewer"), reviewer.body)),
        "the second step reads the body frozen at `StartRun`:\n{text}"
    );
    assert!(!text.contains("changed\n</section>"), "{text}");
    let snapshot = snapshot_of(&orch, run).await;
    assert_eq!(
        snapshot
            .personas
            .iter()
            .map(|persona| (persona.name.as_str(), persona.digest.as_str()))
            .collect::<Vec<_>>(),
        [("reviewer", frozen.digest.as_str())],
        "the snapshot keeps the pre-edit digest"
    );
}

/// MOD-26 OQ-2: a judged fan-out phase with `reviewer` bound. Every candidate's prompt carries the
/// frame at `sections[1]`; the judge's prompt has no `persona` section, while its task replays a
/// candidate's prompt, frame included.
pub(super) async fn the_judge_step_runs_without_a_persona<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "the most thorough");
    let reviewer = bind_persona(&orch, ids::HTUI_ANA_2, "research", "reviewer").await;

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );
    let steps = steps_of(&orch, run).await;
    for index in 0..3 {
        let sections = prompt_sections(&orch, candidate(&steps, 0, 1, index).id).await;
        assert_eq!(
            sections.get(1).map(String::as_str),
            Some("persona"),
            "candidate {index}: {sections:?}"
        );
    }
    let judge = judge_of(&steps, 0, 1).expect("the judge is a step");
    let sections = prompt_sections(&orch, judge.id).await;
    assert!(
        !sections.iter().any(|section| section == "persona"),
        "the judge runs without a persona: {sections:?}"
    );
    assert!(
        sections.iter().any(|section| section == "judge_task"),
        "{sections:?}"
    );
    let first_line = reviewer
        .body
        .lines()
        .next()
        .expect("the seed body has a line");
    let text = prompt_text(&orch, judge.id).await;
    assert!(
        text.contains(first_line),
        "the judge's task replays the candidates' frame:\n{text}"
    );
}

/// MOD-26 D13: a persona with `command_run: false` bound to a phase whose `command_queue` is on
/// drops the `command_queue` section; the same phase unbound keeps it.
pub(super) async fn a_persona_without_command_run_drops_the_command_queue_section<
    H: CaseHarness,
>(
    harness: &H,
) {
    let queued = |phase: &mut StepGraphPhase| {
        if phase.name == "prd" {
            phase.command_queue = CommandQueue::Always;
        }
    };

    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, queued).await;
    orch.store()
        .create_persona(NewPersona {
            id: PersonaId::new(),
            name: "no-commands".to_owned(),
            description: "queues no command".to_owned(),
            body: "You queue no command.\n".to_owned(),
            tools: PersonaTools {
                command_run: false,
                ..PersonaTools::default()
            },
            permission: PersonaPermission::default(),
        })
        .await
        .expect("a valid persona");
    bind_persona(&orch, ids::HTUI_FEAT_3, "prd", "no-commands").await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let sections = prompt_sections(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(
        sections.iter().any(|section| section == "persona"),
        "the persona ran: {sections:?}"
    );
    assert!(
        !sections.iter().any(|section| section == "command_queue"),
        "a persona without `command_run` drops the section: {sections:?}"
    );

    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, queued).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let sections = prompt_sections(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(
        sections.iter().any(|section| section == "command_queue"),
        "the unbound phase keeps its section: {sections:?}"
    );
}

/// MOD-26 PRD metric "agent row untouched": a persona narrows the step, never the row. The
/// candidate agent's `updated_at` and `settings` are the same before and after a persona-bound
/// run walked to `done`.
pub(super) async fn a_persona_run_leaves_the_agent_row_untouched<H: CaseHarness>(harness: &H) {
    async fn claude<O: Orchestrate>(
        orch: &O,
    ) -> (chrono::DateTime<chrono::Utc>, serde_json::Value) {
        let agent = orch
            .store()
            .agents()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|row| row.agent)
            .find(|agent| agent.id == ids::AGENT_CLAUDE)
            .expect("the fixture seeds `claude`");
        (agent.updated_at, agent.settings)
    }

    let orch = harness.fresh();
    free_feat_3(&orch).await;
    bind_persona(&orch, ids::HTUI_FEAT_3, "prd", "reviewer").await;
    let before = claude(&orch).await;

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let rest = approve(&orch, run, 4).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, run).await;
    let prd = at(&steps, 0, 1);
    assert_eq!(
        prd.agent_id,
        Some(ids::AGENT_CLAUDE),
        "the candidate agent drove"
    );
    assert!(
        prompt_sections(&orch, prd.id)
            .await
            .iter()
            .any(|section| section == "persona"),
        "the persona ran"
    );
    assert_eq!(claude(&orch).await, before, "the agent row is untouched");
}
