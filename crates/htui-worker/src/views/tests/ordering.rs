//! Tests of the row counts and the row order.
#![cfg(test)]

use super::*;

#[test]
fn counts_split_working_from_waiting_and_never_count_a_run_twice() {
    let reopen = reopen();
    let blocked = over_a_gate(Status::Blocked);
    let busy = item("FIX", 1, ids::PROJECT_HTUI, Status::Open);
    let r2 = run(2, &busy, RunStatus::Running, Some(snapshot(1)), 2);
    let live = step(2, &r2, (0, 1, 0), StepStatus::Running);
    let perms = [permission(&busy, &r2, &live, Some("bash: ls"), 0)];
    let scope = scope(&[ids::PROJECT_HTUI]);
    let candidates = [reopen, blocked];

    let view = waiting(
        &scope,
        5,
        &candidates,
        Some(&perms),
        &[],
        &[],
        &KeyQualifier::default(),
    );
    assert_parked_runs_own_rows(&candidates, &view);
    assert_eq!(view.waiting(), 4, "Reopen, gate, FollowRun, permission");
    assert_eq!(view.working, 5 - 2, "R1 owns two rows and counts once");

    assert_eq!(
        waiting(
            &scope,
            1,
            &candidates,
            Some(&perms),
            &[],
            &[],
            &KeyQualifier::default()
        )
        .working,
        0,
        "saturating"
    );
}

#[test]
fn rows_sort_by_project_key_run_step_then_reason() {
    let agy = item("FEAT", 1, ids::PROJECT_AGY, Status::Open);
    let agy_run = parked(30, &agy, 1, 1);
    let agy_gate = step(30, &agy_run, (0, 1, 0), StepStatus::AwaitingApproval);

    let feat_10 = item("FEAT", 10, ids::PROJECT_HTUI, Status::Blocked);

    let feat_2 = item("FEAT", 2, ids::PROJECT_HTUI, Status::Open);
    // The older run takes the higher id, so a sort by run id alone fails.
    let old = parked(21, &feat_2, 1, 1);
    let old_steps = vec![
        step(20, &old, (0, 1, 0), StepStatus::Done),
        step(21, &old, (1, 1, 0), StepStatus::AwaitingApproval),
    ];
    let new = parked(20, &feat_2, 1, 2);
    let new_gate = step(22, &new, (0, 1, 0), StepStatus::AwaitingApproval);

    let ana = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
    let ana_run = run(10, &ana, RunStatus::Running, Some(snapshot(1)), 3);
    let ana_step = step(10, &ana_run, (0, 1, 0), StepStatus::Running);

    let candidates = [
        candidate(&agy, vec![(agy_run.clone(), vec![agy_gate])]),
        candidate(&feat_10, Vec::new()),
        candidate(
            &feat_2,
            vec![
                (new.clone(), vec![new_gate.clone()]),
                (old.clone(), old_steps),
            ],
        ),
    ];
    let perms = [
        permission(&feat_2, &new, &new_gate, Some("edit: a"), 0),
        permission(&ana, &ana_run, &ana_step, Some("edit: b"), 1),
    ];

    // `agy` first in the scope though its id sorts after `htui`'s: a sort by id fails.
    let view = waiting(
        &scope(&[ids::PROJECT_AGY, ids::PROJECT_HTUI]),
        4,
        &candidates,
        Some(&perms),
        &[],
        &[],
        &KeyQualifier::default(),
    );
    assert_parked_runs_own_rows(&candidates, &view);

    let keys: Vec<(ProjectId, &str, Option<RunId>, &str, WaitingReason)> = view
        .rows
        .iter()
        .map(|row| {
            let project = if row.item() == Some(agy.id) {
                ids::PROJECT_AGY
            } else {
                ids::PROJECT_HTUI
            };
            (
                project,
                row.item_key(),
                row.run,
                row.step_label.as_str(),
                row.reason,
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            (
                ids::PROJECT_AGY,
                "FEAT-1",
                Some(agy_run.id),
                "prd 0.1",
                WaitingReason::Gate
            ),
            (
                ids::PROJECT_HTUI,
                "ANA-1",
                Some(ana_run.id),
                "prd 0.1",
                WaitingReason::Permission
            ),
            (
                ids::PROJECT_HTUI,
                "FEAT-2",
                Some(old.id),
                "plan 1.1",
                WaitingReason::Gate
            ),
            (
                ids::PROJECT_HTUI,
                "FEAT-2",
                Some(new.id),
                "prd 0.1",
                WaitingReason::Gate
            ),
            (
                ids::PROJECT_HTUI,
                "FEAT-2",
                Some(new.id),
                "prd 0.1",
                WaitingReason::Permission
            ),
            (
                ids::PROJECT_HTUI,
                "FEAT-10",
                None,
                "",
                WaitingReason::Unblock
            ),
        ]
    );
}

/// MOD-147 D10, D11: each row names its item's project, and its display key is the
/// qualifier's: two projects sharing `FEAT` print `api:FEAT-1` and `web:FEAT-1`, a prefix only
/// one project holds prints bare. A permission row is qualified alike.
#[test]
fn rows_carry_their_project_and_display_key() {
    let (api, web) = (ids::PROJECT_HTUI, ids::PROJECT_AGY);
    let api_feat = item("FEAT", 1, api, Status::Blocked);
    let web_feat = item("FEAT", 1, web, Status::Blocked);
    let api_tool = item("TOOL", 1, api, Status::Blocked);
    let run = run(1, &api_tool, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let perms = [permission(&api_tool, &run, &live, Some("edit"), 0)];
    let candidates = [
        candidate(&api_feat, Vec::new()),
        candidate(&web_feat, Vec::new()),
        candidate(&api_tool, Vec::new()),
    ];
    let keys = KeyQualifier::new([
        (
            api,
            "api".to_owned(),
            vec!["FEAT".to_owned(), "TOOL".to_owned()],
        ),
        (web, "web".to_owned(), vec!["FEAT".to_owned()]),
    ]);

    let view = waiting(
        &scope(&[api, web]),
        1,
        &candidates,
        Some(&perms),
        &[],
        &[],
        &keys,
    );

    let shown: Vec<(ProjectId, &str, &str, WaitingReason)> = view
        .rows
        .iter()
        .map(|row| {
            (
                row.project,
                row.item_key(),
                row.display_key.as_str(),
                row.reason,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (api, "FEAT-1", "api:FEAT-1", WaitingReason::Unblock),
            (api, "TOOL-1", "TOOL-1", WaitingReason::Permission),
            (api, "TOOL-1", "TOOL-1", WaitingReason::Unblock),
            (web, "FEAT-1", "web:FEAT-1", WaitingReason::Unblock),
        ]
    );
}
