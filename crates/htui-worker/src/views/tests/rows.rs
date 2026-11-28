//! Tests of the waiting rows of parked runs and items.
#![cfg(test)]

use super::*;

/// MOD-139 M2 D1 (P-20): a part row's verbs carry the engine's part sentence, a stage row's
/// its own, never "no phase at position N".
#[test]
fn a_part_row_reports_its_verdicts_refused_with_the_part_sentence() {
    use htui_core::model::StepRole;
    let mut gate = over_a_gate(Status::Open);
    let planner = step_of(&gate, 0).clone();
    let mut part = step(2, run_of(&gate), (0, 1, 0), StepStatus::Pending);
    part.position = 7;
    part.role = StepRole::Part;
    part.parent_step_id = Some(planner.id);
    part.node_key = Some("prd/api".to_owned());
    let mut stage = step(3, run_of(&gate), (0, 1, 0), StepStatus::Pending);
    stage.position = -1;
    stage.role = StepRole::Stage;
    stage.node_key = Some("collect".to_owned());
    gate.runs[0].1.extend([part.clone(), stage.clone()]);
    let actions = verdict(&gate);
    let sentence = format!(
        "step {} is a part; a part is driven by its divided node",
        part.id
    );
    let verdicts = &actions.steps[&part.id];
    for refused in [
        &verdicts.approve,
        &verdicts.reject,
        &verdicts.retry,
        &verdicts.promote,
        &verdicts.accept,
        &verdicts.select,
    ] {
        assert_eq!(refused, &Err(sentence.clone()));
    }
    assert_eq!(
        actions.steps[&stage.id].retry,
        Err(format!(
            "step {} is a `stage` row; htui drives it, not an operator verb",
            stage.id
        ))
    );
}

#[test]
fn a_parked_gate_without_output_is_one_gate_row() {
    let gate = over_a_gate(Status::Open);
    let step = step_of(&gate, 0);

    let view = one(&gate);

    assert_eq!(
        view.rows,
        [row(
            &gate,
            Some(run_of(&gate).id),
            Some(step.id),
            "prd 0.1",
            WaitingReason::Gate,
            GATE_TEXT
        )]
    );
    assert_eq!(view.working, 1, "two active runs, one of them owns a row");
    assert!(
        verdict(&gate).steps[&step.id].approve.is_err(),
        "approve greys without the output, and the gate still waits on a person"
    );
}

#[test]
fn a_judge_failed_slot_is_a_judge_row_not_a_selection_row() {
    let slot = slot(Some((Some(GateOutcome::Rejected), "judge: tie")));
    let judge = step_of(&slot, 2);

    assert_eq!(
        one(&slot).rows,
        [row(
            &slot,
            Some(run_of(&slot).id),
            Some(judge.id),
            "prd 0.1/j",
            WaitingReason::JudgeFailed,
            "judge: tie - pick a candidate"
        )]
    );
}

#[test]
fn an_interrupted_judge_is_a_judge_row() {
    let slot = slot(Some((None, "interrupted")));
    let judge = step_of(&slot, 2);

    assert_eq!(
        one(&slot).rows,
        [row(
            &slot,
            Some(run_of(&slot).id),
            Some(judge.id),
            "prd 0.1/j",
            WaitingReason::JudgeFailed,
            "interrupted - pick a candidate"
        )]
    );
}

#[test]
fn an_unjudged_parked_slot_is_a_selection_row_on_its_first_candidate() {
    let slot = slot(None);
    let first = step_of(&slot, 0);

    assert_eq!(
        one(&slot).rows,
        [row(
            &slot,
            Some(run_of(&slot).id),
            Some(first.id),
            "prd 0.1/0",
            WaitingReason::Selection,
            SELECTION_TEXT
        )]
    );
    let verdict = verdict(&slot);
    assert!(
        slot.runs[0]
            .1
            .iter()
            .any(|step| verdict.steps[&step.id].select.is_ok()),
        "the pane enables `select` on the slot"
    );
}

#[test]
fn a_resolved_selection_is_no_row() {
    let resolved = resolved_selection(true);

    assert_eq!(
        one(&resolved).rows,
        [row(
            &resolved,
            Some(run_of(&resolved).id),
            Some(step_of(&resolved, 2).id),
            "plan 1.1",
            WaitingReason::Gate,
            GATE_TEXT
        )]
    );

    // The run still parked with no step parked, so the slot is read: decided, it is no
    // Selection row, and only the interrupted run's Resume row is left.
    let unparked = resolved_selection(false);
    assert_eq!(
        one(&unparked).rows,
        [row(
            &unparked,
            Some(run_of(&unparked).id),
            None,
            "",
            WaitingReason::Unblock,
            RESUME_TEXT
        )]
    );
}

#[test]
fn an_escalation_is_one_follow_run_row_and_no_gate_row() {
    let escalation = escalation();

    assert_eq!(
        one(&escalation).rows,
        [row(
            &escalation,
            Some(run_of(&escalation).id),
            None,
            "",
            WaitingReason::Unblock,
            FOLLOW_TEXT
        )]
    );
    assert_eq!(verdict(&escalation).unblock, Ok(()));
}

#[test]
fn a_person_blocked_item_over_a_parked_gate_is_a_gate_row_and_an_unblock_row() {
    let blocked = over_a_gate(Status::Blocked);
    let run = run_of(&blocked).id;

    assert_eq!(
        one(&blocked).rows,
        [
            row(
                &blocked,
                Some(run),
                Some(step_of(&blocked, 0).id),
                "prd 0.1",
                WaitingReason::Gate,
                GATE_TEXT
            ),
            row(
                &blocked,
                Some(run),
                None,
                "",
                WaitingReason::Unblock,
                FOLLOW_TEXT
            ),
        ]
    );
}

#[test]
fn an_open_item_under_a_parked_gate_is_a_gate_row_only() {
    let open = over_a_gate(Status::Open);

    assert_eq!(
        one(&open).rows,
        [row(
            &open,
            Some(run_of(&open).id),
            Some(step_of(&open, 0).id),
            "prd 0.1",
            WaitingReason::Gate,
            GATE_TEXT
        )]
    );
    assert!(verdict(&open).unblock.is_err());
}

#[test]
fn a_blocked_item_with_no_run_is_a_reopen_row() {
    let reopen = reopen();

    assert_eq!(
        one(&reopen).rows,
        [row(
            &reopen,
            None,
            None,
            "",
            WaitingReason::Unblock,
            REOPEN_TEXT
        )]
    );
}

/// MOD-133 M2 E4: one `landing` row per run, never one per record: every refused repo in its
/// text, then the Unblock hint; `u` retries it. Its run is the done one, which is not active,
/// so the row takes nothing from the working count.
#[test]
fn a_refused_landing_is_one_landing_row_naming_every_repo() {
    let landing = landing_refused();
    let run = landing.refused[0].run;

    let view = one(&landing);
    assert_eq!(
        view.rows,
        [row(
            &landing,
            Some(run),
            None,
            "",
            WaitingReason::Landing,
            &format!(
                "`api` (push to main): non_fast_forward: main moved; `web` (push to release): \
                     not_on_target: release lacks the work{LANDING_HINT}"
            )
        )]
    );
    assert_eq!(view.working, 2, "a done run is not a working one");
    assert_eq!(verdict(&landing).unblock, Ok(()));
    assert_eq!(
        unblock_case(&landing.item, &landing.runs, refused_run(&landing)),
        Ok(UnblockCase::RetryLanding(run))
    );
}

/// MOD-135 S2: a finished, settled item is one `close-out` row over its done latest graph
/// run, with no step, since `close.since`. The run is not active, so the row takes nothing
/// from the working count.
#[test]
fn a_finished_settled_item_is_one_close_out_row() {
    let finished = close_out_waiting();
    let close = finished
        .close_out
        .expect("the fixture waits for its close-out");

    let view = one(&finished);
    assert_eq!(
        view.rows,
        [row(
            &finished,
            Some(close.run),
            None,
            "",
            WaitingReason::CloseOut,
            CLOSE_OUT_TEXT
        )]
    );
    assert_eq!(view.rows[0].since, close.since);
    assert_eq!(view.rows[0].text, "finished: close it out");
    assert_eq!(WaitingReason::CloseOut.label(), "close-out");
    assert_eq!(view.working, 2, "a done run is not a working one");
}

/// MOD-135 S2: a `close-out` row sorts by its run's `(queued_at, id)` exactly where a
/// `landing` row over the same done run sorts: before a newer parked run's gate though its
/// run id is the higher, and after an earlier item's rows. Neither row's run is counted
/// working.
#[test]
fn a_close_out_row_sorts_by_its_run_like_a_landing_row() {
    let ana = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
    let ana_run = parked(10, &ana, 1, 3);
    let ana_gate = step(10, &ana_run, (0, 1, 0), StepStatus::AwaitingApproval);

    let feat = item("FEAT", 2, ids::PROJECT_HTUI, Status::Open);
    // The done run is the older one but takes the higher id: a sort by run id alone fails.
    let done = run(21, &feat, RunStatus::Done, Some(snapshot(1)), 1);
    let newer = parked(20, &feat, 1, 2);
    let newer_gate = step(20, &newer, (0, 1, 0), StepStatus::AwaitingApproval);

    let gated = candidate(&ana, vec![(ana_run.clone(), vec![ana_gate])]);
    let mut closing = candidate(&feat, vec![(newer.clone(), vec![newer_gate])]);
    closing.close_out = Some(CloseOutWaiting {
        run: done.id,
        run_queued_at: done.queued_at,
        since: demo_at(2, 9),
    });
    let mut landing = candidate(&feat, vec![(newer.clone(), closing.runs[0].1.clone())]);
    landing.refused = vec![RefusedLanding {
        run: done.id,
        repo: RepoId::new(),
        repo_name: "api".to_owned(),
        mode: IntegrateMode::Push,
        target_branch: "main".to_owned(),
        refusal: "non_fast_forward: main moved".to_owned(),
        since: demo_at(2, 9),
        run_queued_at: done.queued_at,
    }];

    let keys = |last: &WaitingCandidate| {
        let candidates = [last.clone(), gated.clone()];
        let view = waiting(
            &scope(&[ids::PROJECT_HTUI]),
            2,
            &candidates,
            Some(&[]),
            &[],
            &[],
            &KeyQualifier::default(),
        );
        assert_parked_runs_own_rows(&candidates, &view);
        assert_eq!(
            view.working, 0,
            "the two parked runs own rows; the done one is not active"
        );
        view.rows
            .into_iter()
            .map(|row| (row.item_key().to_owned(), row.run, row.reason))
            .collect::<Vec<_>>()
    };
    let expected = |reason| {
        vec![
            ("ANA-1".to_owned(), Some(ana_run.id), WaitingReason::Gate),
            ("FEAT-2".to_owned(), Some(done.id), reason),
            ("FEAT-2".to_owned(), Some(newer.id), WaitingReason::Gate),
        ]
    };
    assert_eq!(keys(&landing), expected(WaitingReason::Landing));
    assert_eq!(keys(&closing), expected(WaitingReason::CloseOut));
}

#[test]
fn a_crashed_rejection_is_a_resume_row() {
    let crashed = crashed_rejection();

    assert_eq!(
        one(&crashed).rows,
        [row(
            &crashed,
            Some(run_of(&crashed).id),
            None,
            "",
            WaitingReason::Unblock,
            RESUME_TEXT
        )]
    );
}

#[test]
fn a_snapshot_that_does_not_decode_keeps_its_gate_row_and_loses_the_rest() {
    let undecodable =
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]);

    assert_eq!(
        one(&undecodable).rows,
        [row(
            &undecodable,
            Some(run_of(&undecodable).id),
            Some(step_of(&undecodable, 0).id),
            "prd 0.1",
            WaitingReason::Gate,
            GATE_TEXT
        )]
    );
    assert!(verdict(&undecodable).unblock.is_err());
}

/// MOD-69 review H1: `park_interrupted` leaves the run `awaiting_approval` over a `failed`
/// step with no gate outcome. No gate, slot or `u` lists it, so the fallback does, on the
/// cursor's rest step with its note.
#[test]
fn an_interrupted_park_is_a_row() {
    let parked = interrupted_park(Some("interrupted"));
    let view = one(&parked);

    assert_eq!(
        view.rows,
        [row(
            &parked,
            Some(run_of(&parked).id),
            Some(step_of(&parked, 1).id),
            "plan 1.1",
            WaitingReason::Interrupted,
            "interrupted"
        )]
    );
    assert_eq!(view.working, 1, "the parked run is not working");
    assert!(
        verdict(&parked).unblock.is_err(),
        "`u` refuses it: the list's row is not an Unblock row"
    );

    let not_reset = interrupted_park(Some("interrupted, tree not reset"));
    assert_eq!(one(&not_reset).rows[0].text, "interrupted, tree not reset");
    let silent = interrupted_park(None);
    assert_eq!(one(&silent).rows[0].text, super::super::INTERRUPTED_TEXT);
    assert_eq!(WaitingReason::Interrupted.label(), "interrupted");
}

/// The fallback over a run whose snapshot does not decode names the run and no step.
#[test]
fn an_undecodable_park_without_a_gate_is_an_interrupted_run_row() {
    let undecodable = undecodable(|run| {
        vec![
            step(1, run, (0, 1, 0), StepStatus::Done),
            step(2, run, (1, 1, 0), StepStatus::Failed),
        ]
    });

    assert_eq!(
        one(&undecodable).rows,
        [row(
            &undecodable,
            Some(run_of(&undecodable).id),
            None,
            "",
            WaitingReason::Interrupted,
            super::super::INTERRUPTED_TEXT
        )]
    );
}

/// MOD-69 review H1's invariant over every fixture: an active run parked at
/// `awaiting_approval` always owns at least one row, so the top bar never counts it working.
#[test]
fn every_parked_run_owns_a_row() {
    let mut promoted = over_a_gate(Status::Open);
    promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));
    let fixtures = [
        escalation(),
        crashed_rejection(),
        reopen(),
        over_a_gate(Status::Blocked),
        over_a_gate(Status::Open),
        slot(None),
        slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
        slot(Some((None, "interrupted"))),
        resolved_selection(true),
        resolved_selection(false),
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]),
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Failed)]),
        undecodable(|_| Vec::new()),
        promoted,
        interrupted_park(Some("interrupted")),
        interrupted_park(Some("interrupted, tree not reset")),
        interrupted_park(None),
        collect_parked(),
    ];

    for candidate in &fixtures {
        assert_parked_runs_own_rows(std::slice::from_ref(candidate), &one(candidate));
    }
}

/// MOD-122 M3 blueprint F1: the activity writer's run-level park rule
/// (`htui_core::model::park_kind`, which reads no snapshot and so can run in SQL) against
/// [`waiting`]'s run rules, over every fixture of `every_parked_run_owns_a_row` and one
/// more. A run parked with no step parked agrees on the reason and the step, or is one of the
/// named divergences, each pinned to both answers so any drift on either side fails here:
///
/// - an undecodable snapshot: `waiting` lists `Interrupted` with no rest step, `park_kind`
///   names the newest `failed` step (it reads no snapshot);
/// - a slot whose candidates all failed, with a failed noted judge: `waiting` has no
///   selectable slot and says `Interrupted`, `park_kind` says `JudgeFailed`;
/// - the interrupted step: `waiting` takes the cursor's rest step, `park_kind` the newest
///   `failed` one; they agree on `interrupted_park`;
/// - a run whose item already owns an `Unblock` row (`escalation`, `crashed_rejection`, a
///   decided slot): `waiting` adds no run row, while the store writes `interrupted` beside
///   the item's `unblock`.
#[test]
fn park_kind_agrees_with_waiting() {
    use htui_core::model::{ActivityKind, park_kind};

    /// What `waiting` and `park_kind` answer for one fixture's parked run.
    #[derive(Debug)]
    enum Parity {
        /// No run parked with no step parked: neither rule applies.
        NoRunRule,
        /// Both name the same reason and step.
        Agrees(ActivityKind, Option<StepId>),
        /// A named divergence: `waiting`'s run-level row (`None`: none) and `park_kind`'s
        /// answer.
        Diverges {
            waiting: Option<(WaitingReason, Option<StepId>)>,
            park_kind: (ActivityKind, Option<StepId>),
        },
    }

    let kind_of = |reason: WaitingReason| match reason {
        WaitingReason::JudgeFailed => Some(ActivityKind::JudgeFailed),
        WaitingReason::Selection => Some(ActivityKind::Selection),
        WaitingReason::Interrupted => Some(ActivityKind::Interrupted),
        WaitingReason::Gate
        | WaitingReason::Unblock
        | WaitingReason::Landing
        | WaitingReason::CloseOut
        | WaitingReason::Collect
        | WaitingReason::Permission
        | WaitingReason::Draft(_)
        | WaitingReason::RequirementDraft(_)
        | WaitingReason::StatusRequest(_) => None,
    };
    let id = |candidate: &WaitingCandidate, index: usize| Some(step_of(candidate, index).id);

    let mut promoted = over_a_gate(Status::Open);
    promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));
    let mut all_failed = slot(Some((Some(GateOutcome::Rejected), "judge: tie")));
    for step in &mut all_failed.runs[0].1 {
        step.status = StepStatus::Failed;
    }
    let mut fixtures: Vec<(&str, WaitingCandidate, Parity)> = Vec::new();
    let mut add =
        |name, candidate: WaitingCandidate, parity: &dyn Fn(&WaitingCandidate) -> Parity| {
            let parity = parity(&candidate);
            fixtures.push((name, candidate, parity));
        };
    add("escalation", escalation(), &|c| Parity::Diverges {
        waiting: None,
        park_kind: (ActivityKind::Interrupted, id(c, 1)),
    });
    add("crashed_rejection", crashed_rejection(), &|c| {
        Parity::Diverges {
            waiting: None,
            park_kind: (ActivityKind::Interrupted, id(c, 0)),
        }
    });
    add("reopen", reopen(), &|_| Parity::NoRunRule);
    add("landing_refused", landing_refused(), &|_| Parity::NoRunRule);
    add("close_out", close_out_waiting(), &|_| Parity::NoRunRule);
    add(
        "over_a_gate(blocked)",
        over_a_gate(Status::Blocked),
        &|_| Parity::NoRunRule,
    );
    add("over_a_gate(open)", over_a_gate(Status::Open), &|_| {
        Parity::NoRunRule
    });
    add("slot(none)", slot(None), &|c| {
        Parity::Agrees(ActivityKind::Selection, id(c, 0))
    });
    add(
        "slot(rejected judge)",
        slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
        &|c| Parity::Agrees(ActivityKind::JudgeFailed, id(c, 2)),
    );
    add(
        "slot(interrupted judge)",
        slot(Some((None, "interrupted"))),
        &|c| Parity::Agrees(ActivityKind::JudgeFailed, id(c, 2)),
    );
    add(
        "resolved_selection(gate)",
        resolved_selection(true),
        &|_| Parity::NoRunRule,
    );
    add("resolved_selection", resolved_selection(false), &|_| {
        Parity::Diverges {
            waiting: None,
            park_kind: (ActivityKind::Interrupted, None),
        }
    });
    add(
        "undecodable(gate)",
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::AwaitingApproval)]),
        &|_| Parity::NoRunRule,
    );
    add(
        "undecodable(failed)",
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Failed)]),
        &|c| Parity::Diverges {
            waiting: Some((WaitingReason::Interrupted, None)),
            park_kind: (ActivityKind::Interrupted, id(c, 0)),
        },
    );
    add("undecodable(empty)", undecodable(|_| Vec::new()), &|_| {
        Parity::Agrees(ActivityKind::Interrupted, None)
    });
    add("promoted", promoted, &|_| Parity::NoRunRule);
    for note in [
        Some("interrupted"),
        Some("interrupted, tree not reset"),
        None,
    ] {
        add("interrupted_park", interrupted_park(note), &|c| {
            Parity::Agrees(ActivityKind::Interrupted, id(c, 1))
        });
    }
    add("all candidates failed", all_failed, &|c| Parity::Diverges {
        waiting: Some((WaitingReason::Interrupted, None)),
        park_kind: (ActivityKind::JudgeFailed, id(c, 2)),
    });

    for (name, candidate, parity) in &fixtures {
        let view = one(candidate);
        let parked: Vec<&(Run, Vec<RunStep>)> = candidate
            .runs
            .iter()
            .filter(|(run, steps)| {
                run.status == RunStatus::AwaitingApproval
                    && !steps
                        .iter()
                        .any(|step| step.status == StepStatus::AwaitingApproval)
            })
            .collect();
        let [(run, steps)] = parked.as_slice() else {
            assert!(
                matches!(parity, Parity::NoRunRule) && parked.is_empty(),
                "{name}: {parity:?} over {} runs parked with no step parked",
                parked.len()
            );
            continue;
        };
        let row = view
            .rows
            .iter()
            .find(|row| row.run == Some(run.id) && kind_of(row.reason).is_some())
            .map(|row| (row.reason, row.step));
        let written = park_kind(steps);
        match parity {
            Parity::NoRunRule => panic!("{name}: a run is parked with no step parked"),
            Parity::Agrees(kind, step) => {
                let (reason, row_step) = row.unwrap_or_else(|| {
                    panic!("{name}: `waiting` lists no run row: {:?}", view.rows)
                });
                assert_eq!(
                    (kind_of(reason), row_step),
                    (Some(*kind), *step),
                    "{name}: `waiting`"
                );
                assert_eq!(written, (*kind, *step), "{name}: `park_kind`");
            }
            Parity::Diverges { waiting, park_kind } => {
                assert_eq!(row, *waiting, "{name}: `waiting`'s side of the divergence");
                assert_eq!(
                    written, *park_kind,
                    "{name}: `park_kind`'s side of the divergence"
                );
            }
        }
    }
}
