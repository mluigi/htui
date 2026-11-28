//! Tests of the status-request rows.
#![cfg(test)]

use super::*;

fn status_request_row(
    item: &Item,
    run: &Run,
    step: Option<&RunStep>,
    requested_status: Status,
    resolution: Option<Resolution>,
    reason: &str,
    created_minute: i64,
) -> WaitingStatusRequest {
    WaitingStatusRequest {
        item: item.id,
        project: item.project_id,
        item_key: item.key.clone(),
        key_prefix: item.key_prefix.clone(),
        key_number: item.key_number,
        run_id: run.id,
        run_queued_at: run.queued_at,
        step_id: step.map(|s| s.id),
        step_position: step.map(|s| s.position),
        step_attempt: step.map(|s| s.attempt),
        step_fanout_index: step.map(|s| s.fanout_index),
        step_fanned: step.is_some_and(|s| s.fanout_index != 0),
        phase_name: step.map(|s| s.phase_name.clone()).unwrap_or_default(),
        request: StatusRequestId::new(),
        requested_status,
        resolution,
        reason: reason.to_owned(),
        created_at: demo_at(2, 0) + Duration::minutes(created_minute),
    }
}

/// MOD-154 D7: a pending status request is a `status request` row with formatted text
/// (`request {status}[ ({resolution})]: {single-line reason}`), `since` = `created_at`,
/// `step_label` = slot label when `step_id` is `Some` else `""`, and leaves `working`
/// unaffected.
#[test]
fn a_status_request_is_a_row_with_collapsed_text_and_no_run_ownership() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let with_res = status_request_row(
        &item,
        &run,
        Some(&live),
        Status::Closed,
        Some(Resolution::Done),
        "all\n  checks\tpass",
        15,
    );
    let without_step =
        status_request_row(&item, &run, None, Status::Blocked, None, "needs  token", 20);

    let view = waiting(
        &scope(&[ids::PROJECT_HTUI]),
        1,
        &[],
        Some(&[]),
        &[],
        &[with_res.clone(), without_step.clone()],
        &KeyQualifier::default(),
    );

    assert_eq!(view.working, 1, "status requests do not own their run");
    assert_eq!(
        view.rows,
        [
            WaitingRow {
                subject: item_subject(&item),
                project: ids::PROJECT_HTUI,
                display_key: "FEAT-1".to_owned(),
                run: Some(run.id),
                step: Some(live.id),
                step_label: "prd 0.1".to_owned(),
                reason: WaitingReason::StatusRequest(with_res.request),
                text: "request closed (done): all checks pass".to_owned(),
                since: with_res.created_at,
            },
            WaitingRow {
                subject: item_subject(&item),
                project: ids::PROJECT_HTUI,
                display_key: "FEAT-1".to_owned(),
                run: Some(run.id),
                step: None,
                step_label: String::new(),
                reason: WaitingReason::StatusRequest(without_step.request),
                text: "request blocked: needs token".to_owned(),
                since: without_step.created_at,
            },
        ]
    );
    assert_eq!(view.rows[0].reason.label(), "status request");
}

/// MOD-154 D7: on one step, `StatusRequest` sorts after `Permission`, `Draft`, and
/// `RequirementDraft`; a step-less `StatusRequest` (`step_missing = true`) sorts after step
/// rows of the same run.
#[test]
fn status_request_sorts_after_drafts_on_step_and_last_when_stepless() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let asked = permission(&item, &run, &live, Some("edit"), 1);
    let item_draft = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 2);
    let req_draft = requirement_draft(
        (&item, &run, &live),
        2,
        "@platform",
        (RequirementDraftOp::New, "ENT"),
        ("B", 3),
    );
    let step_req = status_request_row(&item, &run, Some(&live), Status::Open, None, "on step", 4);
    let stepless_req = status_request_row(
        &item,
        &run,
        None,
        Status::Closed,
        Some(Resolution::Withdrawn),
        "stepless",
        5,
    );

    let reasons: Vec<(Option<StepId>, WaitingReason)> = waiting(
        &scope(&[ids::PROJECT_HTUI]),
        1,
        &[],
        Some(&[asked]),
        &[req_draft.clone(), item_draft.clone()],
        &[stepless_req.clone(), step_req.clone()],
        &KeyQualifier::default(),
    )
    .rows
    .into_iter()
    .map(|row| (row.step, row.reason))
    .collect();

    assert_eq!(
        reasons,
        [
            (Some(live.id), WaitingReason::Permission),
            (Some(live.id), WaitingReason::Draft(item_draft.draft)),
            (
                Some(live.id),
                WaitingReason::RequirementDraft(req_draft.draft)
            ),
            (
                Some(live.id),
                WaitingReason::StatusRequest(step_req.request)
            ),
            (None, WaitingReason::StatusRequest(stepless_req.request)),
        ]
    );
}
