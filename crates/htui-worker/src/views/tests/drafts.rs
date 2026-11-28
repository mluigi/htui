//! Tests of the permission and draft rows of a step.
#![cfg(test)]

use super::*;

#[test]
fn a_promoted_step_without_a_note_reads_promoted_to_chat() {
    let mut promoted = over_a_gate(Status::Open);
    promoted.runs[0].1[0].promoted_at = Some(demo_at(2, 3));

    assert_eq!(one(&promoted).rows[0].text, super::super::PROMOTED_TEXT);

    promoted.runs[0].1[0].gate_note = Some("look at the tests".to_owned());
    assert_eq!(one(&promoted).rows[0].text, "look at the tests");
}

#[test]
fn permissions_are_rows_online_and_unknown_offline() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let perms = [
        permission(&item, &run, &live, None, 0),
        permission(&item, &run, &live, Some("edit: src/main.rs"), 1),
    ];
    let scope = scope(&[ids::PROJECT_HTUI]);

    let online = waiting(
        &scope,
        1,
        &[],
        Some(&perms),
        &[],
        &[],
        &KeyQualifier::default(),
    );
    let expected = |text: &str, since: DateTime<Utc>| WaitingRow {
        subject: item_subject(&item),
        project: ids::PROJECT_HTUI,
        display_key: "FEAT-1".to_owned(),
        run: Some(run.id),
        step: Some(live.id),
        step_label: "prd 0.1".to_owned(),
        reason: WaitingReason::Permission,
        text: text.to_owned(),
        since,
    };
    assert_eq!(
        online.rows,
        [
            expected("edit: src/main.rs", perms[1].permission.created_at),
            expected(PERMISSION_TEXT, perms[0].permission.created_at),
        ]
    );
    assert!(online.permissions_known);
    assert_eq!(online.working, 0);

    let offline = waiting(&scope, 1, &[], None, &[], &[], &KeyQualifier::default());
    assert!(offline.rows.is_empty());
    assert!(!offline.permissions_known);
    assert_eq!(offline.working, 1);
}

/// Review L1: the Runs pane labels candidate 0 of a fanned slot `/0`, and so does its
/// permission row; an unfanned step stays bare.
#[test]
fn a_permission_on_candidate_zero_of_a_fanned_slot_reads_its_index() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(2)), 1);
    let first = step(1, &run, (0, 1, 0), StepStatus::Running);
    let mut fanned = permission(&item, &run, &first, None, 0);
    fanned.step_fanned = true;
    let bare = permission(&item, &run, &first, Some("bare"), 1);
    let scope = scope(&[ids::PROJECT_HTUI]);

    let labels: Vec<String> = waiting(
        &scope,
        1,
        &[],
        Some(&[fanned, bare]),
        &[],
        &[],
        &KeyQualifier::default(),
    )
    .rows
    .into_iter()
    .map(|row| format!("{} {}", row.step_label, row.text))
    .collect();
    assert_eq!(labels, ["prd 0.1 bare", "prd 0.1/0 permission"]);
}

/// The list of `drafts` alone over `htui`, online, under `active` active runs.
fn drafted(active: usize, drafts: &[WaitingDraft]) -> WaitingView {
    waiting(
        &scope(&[ids::PROJECT_HTUI]),
        active,
        &[],
        Some(&[]),
        drafts,
        &[],
        &KeyQualifier::default(),
    )
}

/// MOD-112 M5 D11: a draft is a row of the proposing item and step, its target in the text.
#[test]
fn a_draft_is_a_row_of_its_proposing_step() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = draft(&item, &run, &live, 3, ("agy", Some("FEAT"), "Title"), 30);

    let view = drafted(1, std::slice::from_ref(&proposed));

    assert_eq!(
        view.rows,
        [WaitingRow {
            subject: item_subject(&item),
            project: ids::PROJECT_HTUI,
            display_key: "FEAT-1".to_owned(),
            run: Some(run.id),
            step: Some(live.id),
            step_label: "prd 0.1".to_owned(),
            reason: WaitingReason::Draft(proposed.draft),
            text: "draft:3 · agy · FEAT · Title".to_owned(),
            since: demo_at(2, 0) + Duration::minutes(30),
        }]
    );
    assert_eq!(view.rows[0].reason.label(), "draft");
}

/// D11: the reference keeps two drafts of one step two rows, ordered by number whatever
/// their creation order.
#[test]
fn two_drafts_of_one_step_are_two_rows_by_number() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let drafts = [
        draft(&item, &run, &live, 5, ("htui", Some("FIX"), "Later"), 1),
        draft(&item, &run, &live, 4, ("htui", Some("FEAT"), "Earlier"), 2),
    ];

    let texts: Vec<String> = drafted(1, &drafts)
        .rows
        .into_iter()
        .map(|row| row.text)
        .collect();
    assert_eq!(
        texts,
        [
            "draft:4 · htui · FEAT · Earlier",
            "draft:5 · htui · FIX · Later"
        ]
    );
}

/// D11: `Draft` is declared last, so on one step the permission row comes first.
#[test]
fn a_draft_row_sorts_after_the_steps_permission() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 0);
    let asked = permission(&item, &run, &live, Some("edit"), 5);

    let reasons: Vec<WaitingReason> = waiting(
        &scope(&[ids::PROJECT_HTUI]),
        1,
        &[],
        Some(&[asked]),
        std::slice::from_ref(&proposed),
        &[],
        &KeyQualifier::default(),
    )
    .rows
    .into_iter()
    .map(|row| row.reason)
    .collect();
    assert_eq!(
        reasons,
        [
            WaitingReason::Permission,
            WaitingReason::Draft(proposed.draft)
        ]
    );
}

/// D11: an agent still running after it proposed is working; a draft row is no owner.
#[test]
fn a_draft_row_leaves_its_run_working() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = draft(&item, &run, &live, 1, ("htui", Some("FEAT"), "A"), 0);

    let view = drafted(1, std::slice::from_ref(&proposed));
    assert_eq!((view.working, view.waiting()), (1, 1));

    let asked = permission(&item, &run, &live, None, 1);
    let view = waiting(
        &scope(&[ids::PROJECT_HTUI]),
        1,
        &[],
        Some(&[asked]),
        std::slice::from_ref(&proposed),
        &[],
        &KeyQualifier::default(),
    );
    assert_eq!(
        (view.working, view.waiting()),
        (0, 2),
        "a permission still owns the run"
    );
}

/// D11: a deleted kind prints `?`, and the title is collapsed onto one line.
#[test]
fn a_draft_of_a_deleted_kind_prints_a_question_mark() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = draft(&item, &run, &live, 2, ("agy", None, "Two\n  lines\r\n"), 0);

    let view = drafted(1, std::slice::from_ref(&proposed));
    assert_eq!(view.rows[0].text, "draft:2 · agy · ? · Two lines");
}

/// MOD-118 M4 D11: a requirement draft is a `draft` row of the proposing item and step, worded
/// with its owner, its op and its place, and its reason is its own variant.
#[test]
fn a_requirement_draft_is_a_draft_row_on_its_proposing_step() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = requirement_draft(
        (&item, &run, &live),
        9,
        "@platform",
        (RequirementDraftOp::Amend, "W-PLT-1"),
        ("Tighten the wording.", 30),
    );

    let view = drafted(1, std::slice::from_ref(&proposed));

    assert_eq!(
        view.rows,
        [WaitingRow {
            subject: item_subject(&item),
            project: ids::PROJECT_HTUI,
            display_key: "FEAT-1".to_owned(),
            run: Some(run.id),
            step: Some(live.id),
            step_label: "prd 0.1".to_owned(),
            reason: WaitingReason::RequirementDraft(proposed.draft),
            text: "draft:9 · @platform · amend W-PLT-1 · Tighten the wording.".to_owned(),
            since: proposed.created_at,
        }]
    );
    assert_eq!(view.rows[0].reason.label(), "draft");
}

/// D11: each op words its place its own way, and the why collapses onto one line.
#[test]
fn a_requirement_draft_row_words_each_op() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let on = (&item, &run, &live);
    let drafts = [
        requirement_draft(
            on,
            1,
            "agy",
            (RequirementDraftOp::New, "DRV"),
            ("Two\n  words\r\n", 1),
        ),
        requirement_draft(
            on,
            2,
            "agy",
            (RequirementDraftOp::Withdraw, "R-DRV-3"),
            ("Gone", 2),
        ),
        requirement_draft(
            on,
            3,
            "@platform",
            (RequirementDraftOp::Split, "W-PLT-1"),
            ("Per project", 3),
        ),
    ];

    let texts: Vec<String> = drafted(1, &drafts)
        .rows
        .into_iter()
        .map(|row| row.text)
        .collect();
    assert_eq!(
        texts,
        [
            "draft:1 · agy · new in DRV · Two words",
            "draft:2 · agy · withdraw R-DRV-3 · Gone",
            "draft:3 · @platform · split W-PLT-1 · Per project",
        ]
    );
}

/// D11, fact-check amendment: `RowKey` ends in the reason, so one step's two draft kinds do not
/// interleave by number: item drafts first by number, then requirement drafts by number,
/// whatever the creation order or the order the store listed them in.
#[test]
fn item_and_requirement_drafts_of_one_step_are_two_rows_by_number() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let on = (&item, &run, &live);
    let items = [
        draft(&item, &run, &live, 7, ("htui", Some("FEAT"), "Seventh"), 1),
        draft(&item, &run, &live, 2, ("htui", Some("FIX"), "Second"), 9),
    ];
    let requirements = [
        requirement_draft(
            on,
            6,
            "htui",
            (RequirementDraftOp::Withdraw, "R-ENT-2"),
            ("Sixth", 2),
        ),
        requirement_draft(
            on,
            3,
            "htui",
            (RequirementDraftOp::Amend, "R-ENT-1"),
            ("Third", 8),
        ),
    ];

    let mut listed: Vec<WaitingDraft> = requirements.to_vec();
    listed.extend(items);
    let texts: Vec<String> = drafted(1, &listed)
        .rows
        .into_iter()
        .map(|row| row.text)
        .collect();
    assert_eq!(
        texts,
        [
            "draft:2 · htui · FIX · Second",
            "draft:7 · htui · FEAT · Seventh",
            "draft:3 · htui · amend R-ENT-1 · Third",
            "draft:6 · htui · withdraw R-ENT-2 · Sixth",
        ]
    );
}

/// D11: an agent still running after it proposed a requirement is working; the row owns no run.
#[test]
fn a_requirement_draft_row_owns_no_run() {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = run(1, &item, RunStatus::Running, Some(snapshot(1)), 1);
    let live = step(1, &run, (0, 1, 0), StepStatus::Running);
    let proposed = requirement_draft(
        (&item, &run, &live),
        1,
        "htui",
        (RequirementDraftOp::New, "ENT"),
        ("A", 0),
    );

    let view = drafted(1, std::slice::from_ref(&proposed));
    assert_eq!((view.working, view.waiting()), (1, 1));
}
