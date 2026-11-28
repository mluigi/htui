//! Tests of the coordinator rows.
#![cfg(test)]

use super::*;

/// A coordinator turn's open permission over `step` of `run` (MOD-136 S8): its subject is the
/// owner's, its phase the coordinator's.
fn coordinator_permission(
    owner: CoordinatorOwner,
    run: &Run,
    step: &RunStep,
    summary: &str,
    created_minute: i64,
) -> WaitingPermission {
    let anchor = item("FEAT", 1, owner.project(), Status::Open);
    WaitingPermission {
        subject: WaitingSubject::Coordinator(owner),
        project: owner.project(),
        phase_name: "coordinator".to_owned(),
        ..permission(&anchor, run, step, Some(summary), created_minute)
    }
}

/// A coordinator turn's run: item-less, running.
fn coordinator_run(n: u128, owner: CoordinatorOwner, hour: i64) -> Run {
    let anchor = item("FEAT", 1, owner.project(), Status::Open);
    let mut run = run(n, &anchor, RunStatus::Running, None, hour);
    run.item_id = None;
    run
}

/// MOD-136 S9: a coordinator permission is a `Permission` row of the `Coordinator` subject, keyed
/// `<slug> coordinator`, labelled by its run's step as any permission is.
#[test]
fn a_coordinator_permission_is_a_coordinator_row() {
    let api = ids::PROJECT_HTUI;
    let owner = CoordinatorOwner::Project(api);
    let run = coordinator_run(1, owner, 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let perms = [coordinator_permission(owner, &run, &live, "edit: a", 0)];
    let keys = KeyQualifier::new([(api, "api".to_owned(), vec!["FEAT".to_owned()])]);

    let view = waiting(&scope(&[api]), 0, &[], Some(&perms), &[], &[], &keys);

    assert_eq!(
        view.rows,
        [WaitingRow {
            subject: WaitingSubject::Coordinator(owner),
            project: api,
            display_key: "api coordinator".to_owned(),
            run: Some(run.id),
            step: Some(live.id),
            step_label: "coordinator 0.1".to_owned(),
            reason: WaitingReason::Permission,
            text: "edit: a".to_owned(),
            since: perms[0].permission.created_at,
        }]
    );
    assert_eq!(view.rows[0].item(), None);
    assert_eq!(view.rows[0].item_key(), "");
    assert_eq!(view.waiting(), 1, "a coordinator row waits on a person");
}

/// MOD-136 S9: a workspace coordinator's key names the scope row's slug, and its row sits in
/// the scope row's project.
#[test]
fn a_workspace_coordinator_row_reads_at_platform_coordinator() {
    let scope_row = ProjectId::from_uuid(Uuid::from_u128(0x5c0));
    let owner = CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row,
    };
    let run = coordinator_run(1, owner, 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let perms = [coordinator_permission(owner, &run, &live, "edit: a", 0)];
    let keys = KeyQualifier::new([(scope_row, "@platform".to_owned(), Vec::new())]);

    let view = waiting(
        &scope(&[ids::PROJECT_HTUI, scope_row]),
        0,
        &[],
        Some(&perms),
        &[],
        &[],
        &keys,
    );

    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].display_key, "@platform coordinator");
    assert_eq!(view.rows[0].project, scope_row);
    assert_eq!(
        view.rows[0].subject,
        WaitingSubject::Coordinator(owner),
        "the subject names the owner, scope row and workspace"
    );
}

/// MOD-136 S9: a coordinator row sorts first in its project, before the item rows whatever
/// its run's age, and by run, step and reason among its own; `working` is unchanged by it
/// (S5: `active` counts item work only, and a coordinator row owns no run).
#[test]
fn a_coordinator_row_sorts_first_in_its_project_and_does_not_move_working() {
    let api = ids::PROJECT_HTUI;
    let owner = CoordinatorOwner::Project(api);
    let blocked = item("FEAT", 1, api, Status::Blocked);
    let tool = item("TOOL", 1, api, Status::Blocked);
    let tool_run = run(5, &tool, RunStatus::Running, Some(snapshot(1)), 3);
    let tool_step = step(5, &tool_run, (0, 1, 0), StepStatus::Running);
    // The coordinator's run is the newest, its permission the latest: only its subject
    // puts it first.
    let coord_run = coordinator_run(9, owner, 20);
    let coord_step = step(9, &coord_run, (0, 1, 0), StepStatus::Running);
    let perms = [
        permission(&tool, &tool_run, &tool_step, Some("edit: b"), 1),
        coordinator_permission(owner, &coord_run, &coord_step, "edit: a", 30),
    ];
    let candidates = [candidate(&blocked, Vec::new())];

    let view = waiting(
        &scope(&[api]),
        2,
        &candidates,
        Some(&perms),
        &[],
        &[],
        &KeyQualifier::default(),
    );

    let order: Vec<(Option<ItemId>, &str, WaitingReason)> = view
        .rows
        .iter()
        .map(|row| (row.item(), row.item_key(), row.reason))
        .collect();
    assert_eq!(
        order,
        [
            (None, "", WaitingReason::Permission),
            (Some(blocked.id), "FEAT-1", WaitingReason::Unblock),
            (Some(tool.id), "TOOL-1", WaitingReason::Permission),
        ]
    );
    // Two active runs: the item run's permission owns one; the coordinator's owns none, so the
    // other is still working.
    assert_eq!(view.working, 1, "a coordinator row owns no run");
    assert_eq!(view.waiting(), 3);

    let without = waiting(
        &scope(&[api]),
        2,
        &candidates,
        Some(&perms[..1]),
        &[],
        &[],
        &KeyQualifier::default(),
    );
    assert_eq!(
        without.working, view.working,
        "a coordinator row adds nothing"
    );
    assert_eq!(
        view.rows[1..],
        without.rows[..],
        "the item rows do not move"
    );
}

/// `proposed`, proposed by the coordinator turn of `owner` instead (MOD-136 M2 S6): the turn's
/// subject, its project, and the coordinator's phase.
fn by_coordinator(owner: CoordinatorOwner, proposed: WaitingDraft) -> WaitingDraft {
    WaitingDraft {
        proposer: WaitingSubject::Coordinator(owner),
        project: owner.project(),
        phase_name: "coordinator".to_owned(),
        ..proposed
    }
}

/// MOD-136 M2 S6: a coordinator turn's item draft and requirement draft are `Draft` and
/// `RequirementDraft` rows of the `Coordinator` subject, keyed `<slug> coordinator`, labelled
/// by the turn's step, their text as an item run's draft's; they own no run.
#[test]
fn a_coordinator_draft_is_a_coordinator_row() {
    let api = ids::PROJECT_HTUI;
    let owner = CoordinatorOwner::Project(api);
    let anchor = item("FEAT", 1, api, Status::Open);
    let run = coordinator_run(1, owner, 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let on = (&anchor, &run, &live);
    let proposed = by_coordinator(
        owner,
        draft(&anchor, &run, &live, 3, ("agy", Some("FEAT"), "Title"), 30),
    );
    let amend = by_coordinator(
        owner,
        requirement_draft(
            on,
            9,
            "@platform",
            (RequirementDraftOp::Amend, "W-PLT-1"),
            ("Tighten the wording.", 31),
        ),
    );
    let keys = KeyQualifier::new([(api, "api".to_owned(), vec!["FEAT".to_owned()])]);

    let view = waiting(
        &scope(&[api]),
        1,
        &[],
        Some(&[]),
        &[amend.clone(), proposed.clone()],
        &[],
        &keys,
    );

    let row = |proposed: &WaitingDraft, reason, text: &str| WaitingRow {
        subject: WaitingSubject::Coordinator(owner),
        project: api,
        display_key: "api coordinator".to_owned(),
        run: Some(run.id),
        step: Some(live.id),
        step_label: "coordinator 0.1".to_owned(),
        reason,
        text: text.to_owned(),
        since: proposed.created_at,
    };
    assert_eq!(
        view.rows,
        [
            row(
                &proposed,
                WaitingReason::Draft(proposed.draft),
                "draft:3 · agy · FEAT · Title",
            ),
            row(
                &amend,
                WaitingReason::RequirementDraft(amend.draft),
                "draft:9 · @platform · amend W-PLT-1 · Tighten the wording.",
            ),
        ]
    );
    assert_eq!(view.rows[0].item(), None);
    assert_eq!(view.rows[0].item_key(), "");
    assert_eq!(view.waiting(), 2, "a coordinator draft waits on a person");
    assert_eq!(view.working, 1, "a coordinator draft owns no run");
}

/// MOD-136 M2 S6: a workspace coordinator's draft reads `@platform coordinator` and sits in
/// the scope row's project.
#[test]
fn a_workspace_coordinator_draft_reads_at_platform_coordinator() {
    let scope_row = ProjectId::from_uuid(Uuid::from_u128(0x5c0));
    let owner = CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row,
    };
    let anchor = item("FEAT", 1, scope_row, Status::Open);
    let run = coordinator_run(1, owner, 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = by_coordinator(
        owner,
        draft(&anchor, &run, &live, 4, ("htui", Some("FEAT"), "Title"), 0),
    );
    let keys = KeyQualifier::new([(scope_row, "@platform".to_owned(), Vec::new())]);

    let view = waiting(
        &scope(&[ids::PROJECT_HTUI, scope_row]),
        0,
        &[],
        Some(&[]),
        std::slice::from_ref(&proposed),
        &[],
        &keys,
    );

    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].display_key, "@platform coordinator");
    assert_eq!(view.rows[0].project, scope_row);
    assert_eq!(
        view.rows[0].subject,
        WaitingSubject::Coordinator(owner),
        "the subject names the owner, scope row and workspace"
    );
    assert_eq!(view.rows[0].reason, WaitingReason::Draft(proposed.draft));
}

/// MOD-136 M2 S6: a coordinator's drafts sort first in their project beside its permission
/// rows (permission, draft, requirement draft, one turn's step), before every item row; the
/// item rows and `working` do not move for them.
#[test]
fn coordinator_drafts_sort_first_in_their_project_beside_its_permissions() {
    let api = ids::PROJECT_HTUI;
    let owner = CoordinatorOwner::Project(api);
    let blocked = item("FEAT", 1, api, Status::Blocked);
    let tool = item("TOOL", 1, api, Status::Open);
    let tool_run = run(5, &tool, RunStatus::Running, Some(snapshot(1)), 3);
    let tool_step = step(5, &tool_run, (0, 1, 0), StepStatus::Running);
    // The coordinator's run is the newest, its drafts the latest: only its subject puts them
    // first.
    let coord_run = coordinator_run(9, owner, 20);
    let coord_step = step(9, &coord_run, (0, 1, 0), StepStatus::Running);
    let perms = [coordinator_permission(
        owner,
        &coord_run,
        &coord_step,
        "edit: a",
        30,
    )];
    let item_draft = draft(
        &tool,
        &tool_run,
        &tool_step,
        2,
        ("htui", Some("TOOL"), "Item"),
        1,
    );
    let coordinator_item_draft = by_coordinator(
        owner,
        draft(
            &tool,
            &coord_run,
            &coord_step,
            7,
            ("htui", Some("FEAT"), "Mine"),
            40,
        ),
    );
    let coordinator_requirement = by_coordinator(
        owner,
        requirement_draft(
            (&tool, &coord_run, &coord_step),
            1,
            "htui",
            (RequirementDraftOp::New, "ENT"),
            ("A", 41),
        ),
    );
    let candidates = [candidate(&blocked, Vec::new())];
    let all = [
        item_draft.clone(),
        coordinator_requirement.clone(),
        coordinator_item_draft.clone(),
    ];

    let view = waiting(
        &scope(&[api]),
        2,
        &candidates,
        Some(&perms),
        &all,
        &[],
        &KeyQualifier::default(),
    );

    let order: Vec<(Option<ItemId>, WaitingReason)> = view
        .rows
        .iter()
        .map(|row| (row.item(), row.reason))
        .collect();
    assert_eq!(
        order,
        [
            (None, WaitingReason::Permission),
            (None, WaitingReason::Draft(coordinator_item_draft.draft)),
            (
                None,
                WaitingReason::RequirementDraft(coordinator_requirement.draft)
            ),
            (Some(blocked.id), WaitingReason::Unblock),
            (Some(tool.id), WaitingReason::Draft(item_draft.draft)),
        ]
    );
    assert_eq!(view.working, 2, "no coordinator row owns a run");

    let without = waiting(
        &scope(&[api]),
        2,
        &candidates,
        Some(&[]),
        &all[..1],
        &[],
        &KeyQualifier::default(),
    );
    assert_eq!(without.working, view.working, "they add nothing");
    assert_eq!(
        view.rows[3..],
        without.rows[..],
        "the item rows do not move"
    );
}
