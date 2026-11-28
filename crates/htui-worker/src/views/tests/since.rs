//! Tests of the `since` stamp of each waiting row.
#![cfg(test)]

use super::*;

#[test]
fn a_gate_row_is_since_its_steps_last_change() {
    let gate = stamped(over_a_gate(Status::Open));

    assert_eq!(
        sinces(&gate),
        [(WaitingReason::Gate, GATE_TEXT.to_owned(), demo_at(2, 6))]
    );
}

#[test]
fn a_judge_failed_row_is_since_the_judges_last_change() {
    let slot = stamped(slot(Some((Some(GateOutcome::Rejected), "judge: tie"))));

    assert_eq!(
        sinces(&slot),
        [(
            WaitingReason::JudgeFailed,
            "judge: tie - pick a candidate".to_owned(),
            demo_at(2, 7)
        )]
    );
}

#[test]
fn a_selection_row_is_since_its_runs_last_change() {
    let slot = stamped(slot(None));

    assert_eq!(
        sinces(&slot),
        [(
            WaitingReason::Selection,
            SELECTION_TEXT.to_owned(),
            demo_at(2, 5)
        )]
    );
}

#[test]
fn an_unblock_row_over_a_run_is_since_the_runs_last_change() {
    let follow = stamped(escalation());
    assert_eq!(
        sinces(&follow),
        [(
            WaitingReason::Unblock,
            FOLLOW_TEXT.to_owned(),
            demo_at(2, 5)
        )]
    );

    let resume = stamped(crashed_rejection());
    assert_eq!(
        sinces(&resume),
        [(
            WaitingReason::Unblock,
            RESUME_TEXT.to_owned(),
            demo_at(2, 5)
        )]
    );
}

/// MOD-133 M2 E4: a `landing` row is since its newest refusal.
#[test]
fn a_landing_row_is_since_its_newest_refusal() {
    let landing = stamped(landing_refused());
    let rows = sinces(&landing);

    assert_eq!(
        rows.iter()
            .map(|(reason, _, since)| (*reason, *since))
            .collect::<Vec<_>>(),
        [(WaitingReason::Landing, demo_at(2, 9))]
    );
}

#[test]
fn a_reopen_row_is_since_the_items_last_change() {
    let reopen = stamped(reopen());

    assert_eq!(
        sinces(&reopen),
        [(
            WaitingReason::Unblock,
            REOPEN_TEXT.to_owned(),
            demo_at(1, 0)
        )]
    );
}

#[test]
fn an_interrupted_row_is_since_its_runs_last_change() {
    let rested = stamped(interrupted_park(Some("interrupted")));
    let view = one(&rested);
    assert!(view.rows[0].step.is_some(), "the row sits on the rest step");
    assert_eq!(
        sinces(&rested),
        [(
            WaitingReason::Interrupted,
            "interrupted".to_owned(),
            demo_at(2, 5)
        )]
    );

    let unrested = stamped(undecodable(|run| {
        vec![
            step(1, run, (0, 1, 0), StepStatus::Done),
            step(2, run, (1, 1, 0), StepStatus::Failed),
        ]
    }));
    assert_eq!(one(&unrested).rows[0].step, None, "no rest step");
    assert_eq!(
        sinces(&unrested),
        [(
            WaitingReason::Interrupted,
            super::super::INTERRUPTED_TEXT.to_owned(),
            demo_at(2, 5)
        )]
    );
}

#[test]
fn a_permission_row_is_since_the_request_was_opened() {
    let mut item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    item.updated_at = demo_at(1, 0);
    let mut run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    run.updated_at = demo_at(2, 5);
    let mut live = step(1, &run, (0, 1, 0), StepStatus::Running);
    live.updated_at = demo_at(2, 6);
    let asked = permission(&item, &run, &live, Some("edit"), 30);

    let view = waiting(
        &scope(&[ids::PROJECT_HTUI]),
        1,
        &[],
        Some(&[asked]),
        &[],
        &[],
        &KeyQualifier::default(),
    );

    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].reason, WaitingReason::Permission);
    assert_eq!(view.rows[0].since, demo_at(2, 0) + Duration::minutes(30));
}
