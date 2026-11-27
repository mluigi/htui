//! The requirement-draft half of the store conformance suite (MOD-118 M4, plan D2-D9): the cases
//! every [`DraftStore`] shows for `propose_requirement_draft`, `accept_requirement_draft` and
//! their kin, written against the demo fixture and no concrete store, as
//! [`conformance`](super::conformance)'s item-draft cases are. `MemStore` runs them in
//! `htui-core`'s `draft_store` tests, `PgStore` and `Writer` in `htui-store`'s.
//!
//! The fixture is the item draft suite's: an item run of `htui` `ANA-2` claimed by a fresh owner,
//! with one `implement` step. The requirements a case reads or changes are the demo's: `htui`'s
//! `R-ENT-1`, `R-ENT-2` and `R-STO-1`, the Platform scope row's `W-PLT-1` and `agy`'s `R-DRV-1`
//! refining it.

use core::future::Future;

use uuid::Uuid;

use super::conformance::{
    Proposer, ana_2, assert_refused, new_draft as new_item_draft, proposed as proposed_item_draft,
    proposer, scope,
};
use crate::fixtures::ids;
use crate::model::draft::DRAFT_REASON_MAX;
use crate::model::{
    AcceptRequirementDraft, ChatRunSpec, CitationKind, DraftId, DraftStatus, DraftSubject,
    ItemFilter, NewRequirement, NewRequirementArea, NewRequirementDraft, NewRequirementDraftPart,
    Priority, REQUIREMENT_DRAFT_PARTS_MAX, REQUIREMENT_DRAFT_TEXT_MAX, REQUIREMENT_DRAFT_WHY_MAX,
    REQUIREMENT_DRAFTS_PER_RUN, Requirement, RequirementAreaId, RequirementDraftOp,
    RequirementDraftText, RequirementFilter, RequirementId, RequirementPatch, RequirementState,
    StepId, StoredRequirementDraft, WaitingDraft, WaitingSubject,
};
use crate::model::{DRAFT_TITLE_MAX, DRAFTS_PER_RUN, ProjectId};
use crate::store::draft::draft_reason_refusal;
use crate::store::traits::requirement_coverage_state;
use crate::store::{
    DraftStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore, draft_cap_reached,
    draft_decided, draft_needs_an_item_run, requirement_draft_cap_reached,
    requirement_draft_rationale_refusal, requirement_draft_shape, requirement_draft_stale,
    requirement_draft_text_refusal, requirement_draft_texts, requirement_draft_why_refusal,
    requirement_refines_outside_reach, requirement_withdrawn,
};

/// The requirement-draft cases (MOD-118 M4 plan D2-D9), in run order. A name never changes.
///
/// A list of its own beside [`DRAFT_CASES`](super::conformance::DRAFT_CASES), bound to
/// `WriteStore + WorkerStore + DraftStore`. Cases write, so [`run_all_requirement_drafts`]
/// builds a fresh store per case.
pub const REQUIREMENT_DRAFT_CASES: [&str; 22] = [
    "a_new_draft_is_stored_pending_and_numbered_after_an_item_draft",
    "the_shape_is_refused_per_op",
    "blank_why_body_and_over_cap_text_are_refused",
    "a_part_area_in_the_wrong_project_is_refused",
    "the_run_cap_counts_requirement_drafts_alone",
    "a_chat_run_cannot_propose",
    "a_fenced_step_cannot_propose",
    "a_pending_draft_changes_no_requirement_read",
    "accept_new_mints_exactly_the_draft",
    "accept_split_mints_the_kept_parts_or_none",
    "accept_amend_is_a_cas_with_the_proposing_item_deciding",
    "accept_after_the_head_moved_is_stale_and_writes_nothing",
    "accept_withdraw_withdraws_and_cites_withdraws",
    "accept_with_edited_text_writes_the_person_s_text_and_keeps_the_draft_s",
    "accept_with_the_wrong_number_of_texts_is_refused",
    "accept_texts_must_name_existing_distinct_positions",
    "accept_split_with_no_text_is_refused",
    "a_decided_draft_cannot_be_decided_again",
    "reject_keeps_it_in_the_run_s_list_with_its_reason",
    "pending_lists_the_scope_with_slot_and_subject",
    "touching_lists_a_split_in_its_parent_s_and_each_part_s_project",
    "drafts_go_with_their_run_and_project",
];

/// Runs one [`REQUIREMENT_DRAFT_CASES`] case by name against an already-loaded store. Every arm
/// is boxed, as `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_requirement_draft_case<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    Box::pin(run_requirement_draft_case_inline(name, store)).await;
}

async fn run_requirement_draft_case_inline<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    match name {
        "a_new_draft_is_stored_pending_and_numbered_after_an_item_draft" => {
            Box::pin(a_new_draft_is_stored_pending_and_numbered_after_an_item_draft(store)).await;
        }
        "the_shape_is_refused_per_op" => {
            Box::pin(the_shape_is_refused_per_op(store)).await;
        }
        "blank_why_body_and_over_cap_text_are_refused" => {
            Box::pin(blank_why_body_and_over_cap_text_are_refused(store)).await;
        }
        "a_part_area_in_the_wrong_project_is_refused" => {
            Box::pin(a_part_area_in_the_wrong_project_is_refused(store)).await;
        }
        "the_run_cap_counts_requirement_drafts_alone" => {
            Box::pin(the_run_cap_counts_requirement_drafts_alone(store)).await;
        }
        "a_chat_run_cannot_propose" => {
            Box::pin(a_chat_run_cannot_propose(store)).await;
        }
        "a_fenced_step_cannot_propose" => {
            Box::pin(a_fenced_step_cannot_propose(store)).await;
        }
        "a_pending_draft_changes_no_requirement_read" => {
            Box::pin(a_pending_draft_changes_no_requirement_read(store)).await;
        }
        "accept_new_mints_exactly_the_draft" => {
            Box::pin(accept_new_mints_exactly_the_draft(store)).await;
        }
        "accept_split_mints_the_kept_parts_or_none" => {
            Box::pin(accept_split_mints_the_kept_parts_or_none(store)).await;
        }
        "accept_amend_is_a_cas_with_the_proposing_item_deciding" => {
            Box::pin(accept_amend_is_a_cas_with_the_proposing_item_deciding(
                store,
            ))
            .await;
        }
        "accept_after_the_head_moved_is_stale_and_writes_nothing" => {
            Box::pin(accept_after_the_head_moved_is_stale_and_writes_nothing(
                store,
            ))
            .await;
        }
        "accept_withdraw_withdraws_and_cites_withdraws" => {
            Box::pin(accept_withdraw_withdraws_and_cites_withdraws(store)).await;
        }
        "accept_with_edited_text_writes_the_person_s_text_and_keeps_the_draft_s" => {
            Box::pin(accept_with_edited_text_writes_the_person_s_text_and_keeps_the_draft_s(store))
                .await;
        }
        "accept_with_the_wrong_number_of_texts_is_refused" => {
            Box::pin(accept_with_the_wrong_number_of_texts_is_refused(store)).await;
        }
        "accept_texts_must_name_existing_distinct_positions" => {
            Box::pin(accept_texts_must_name_existing_distinct_positions(store)).await;
        }
        "accept_split_with_no_text_is_refused" => {
            Box::pin(accept_split_with_no_text_is_refused(store)).await;
        }
        "a_decided_draft_cannot_be_decided_again" => {
            Box::pin(a_decided_draft_cannot_be_decided_again(store)).await;
        }
        "reject_keeps_it_in_the_run_s_list_with_its_reason" => {
            Box::pin(reject_keeps_it_in_the_run_s_list_with_its_reason(store)).await;
        }
        "pending_lists_the_scope_with_slot_and_subject" => {
            Box::pin(pending_lists_the_scope_with_slot_and_subject(store)).await;
        }
        "touching_lists_a_split_in_its_parent_s_and_each_part_s_project" => {
            Box::pin(touching_lists_a_split_in_its_parent_s_and_each_part_s_project(store)).await;
        }
        "drafts_go_with_their_run_and_project" => {
            Box::pin(drafts_go_with_their_run_and_project(store)).await;
        }
        other => panic!(
            "unknown requirement draft case `{other}`; REQUIREMENT_DRAFT_CASES and \
             run_requirement_draft_case disagree"
        ),
    }
}

/// Runs every case in [`REQUIREMENT_DRAFT_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_requirement_drafts<S, F, Fut>(make: F)
where
    S: WriteStore + WorkerStore + DraftStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in REQUIREMENT_DRAFT_CASES {
        run_requirement_draft_case(name, &make().await).await;
    }
}

// ------------------------------------------------------------------------------------------
// Fixture
// ------------------------------------------------------------------------------------------

/// A bare request of `op` under `project` from `by`: no target, no fields, no parts.
fn bare(by: Proposer, op: RequirementDraftOp, project: ProjectId) -> NewRequirementDraft {
    NewRequirementDraft {
        id: DraftId::new(),
        op,
        project_id: project,
        target_id: None,
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why: format!("why a {op} draft"),
        parts: Vec::new(),
        step: by.step,
    }
}

/// One part written in `area`: a body, its rationale and priority `must`.
fn part(area: RequirementAreaId, body: &str) -> NewRequirementDraftPart {
    NewRequirementDraftPart {
        area_id: area,
        body: body.to_owned(),
        rationale: format!("because {body}"),
        priority: Priority::Must,
    }
}

/// A `new` under `project`, its one part in `area`.
fn a_new(
    by: Proposer,
    project: ProjectId,
    area: RequirementAreaId,
    body: &str,
) -> NewRequirementDraft {
    NewRequirementDraft {
        parts: vec![part(area, body)],
        ..bare(by, RequirementDraftOp::New, project)
    }
}

/// An `amend` of `target` as the agent read it: a new body and rationale, the priority left.
fn an_amend(by: Proposer, target: &Requirement, body: &str) -> NewRequirementDraft {
    NewRequirementDraft {
        target_id: Some(target.id),
        base_version: Some(target.version),
        body: Some(body.to_owned()),
        rationale: Some(format!("because {body}")),
        ..bare(by, RequirementDraftOp::Amend, target.project_id)
    }
}

/// A `withdraw` of `target` as the agent read it.
fn a_withdraw(by: Proposer, target: &Requirement) -> NewRequirementDraft {
    NewRequirementDraft {
        target_id: Some(target.id),
        base_version: Some(target.version),
        ..bare(by, RequirementDraftOp::Withdraw, target.project_id)
    }
}

/// A `split` of `target`, one part per `(area, body)`.
fn a_split(
    by: Proposer,
    target: &Requirement,
    parts: &[(RequirementAreaId, &str)],
) -> NewRequirementDraft {
    NewRequirementDraft {
        target_id: Some(target.id),
        parts: parts.iter().map(|(area, body)| part(*area, body)).collect(),
        ..bare(by, RequirementDraftOp::Split, target.project_id)
    }
}

/// The proposal, written.
async fn propose<S>(
    case: &str,
    store: &S,
    by: Proposer,
    new: NewRequirementDraft,
) -> StoredRequirementDraft
where
    S: WriteStore + WorkerStore + DraftStore,
{
    store
        .propose_requirement_draft(by.fence, new)
        .await
        .expect(case)
}

/// A requirement as it is stored now.
async fn head<S>(case: &str, store: &S, id: RequirementId) -> Requirement
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::requirement(store, id)
        .await
        .expect(case)
        .expect(case)
}

/// The stored draft `id`.
async fn stored<S>(case: &str, store: &S, id: DraftId) -> StoredRequirementDraft
where
    S: WriteStore + WorkerStore + DraftStore,
{
    store.requirement_draft(id).await.expect(case).expect(case)
}

/// The number the next top-level mint in `area` takes, consumed by minting one.
async fn next_number<S>(case: &str, store: &S, area: RequirementAreaId) -> i32
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WriteStore::mint_requirement(
        store,
        area,
        NewRequirement {
            id: RequirementId::new(),
            body: "a probe of the key counter".to_owned(),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            refines_id: None,
        },
    )
    .await
    .expect(case)
    .number
    .expect(case)
}

/// The text of every part of `draft`, as an unedited acceptance of it sends them.
fn parts_as_proposed(draft: &StoredRequirementDraft) -> Vec<RequirementDraftText> {
    draft
        .parts
        .iter()
        .map(|part| RequirementDraftText {
            position: part.position,
            body: part.body.clone(),
            rationale: part.rationale.clone(),
            priority: part.priority,
        })
        .collect()
}

/// The one text an unedited acceptance of an `amend` sends: the head's fields overlaid with the
/// draft's.
fn amend_as_proposed(draft: &StoredRequirementDraft, head: &Requirement) -> RequirementDraftText {
    RequirementDraftText {
        position: 0,
        body: draft.body.clone().unwrap_or_else(|| head.body.clone()),
        rationale: draft
            .rationale
            .clone()
            .unwrap_or_else(|| head.rationale.clone()),
        priority: draft.priority.unwrap_or(head.priority),
    }
}

/// `draft` accepted by the fixture user, with `texts`.
fn accept_of(
    draft: &StoredRequirementDraft,
    texts: Vec<RequirementDraftText>,
) -> AcceptRequirementDraft {
    AcceptRequirementDraft {
        draft: draft.id,
        decided_by: ids::USER,
        box_id: Some(ids::BOX),
        texts,
    }
}

/// A text for `position`, with the part helper's rationale and priority.
fn text(position: i16, body: &str) -> RequirementDraftText {
    RequirementDraftText {
        position,
        body: body.to_owned(),
        rationale: format!("because {body}"),
        priority: Priority::Must,
    }
}

/// The citations of `ANA-2`, the item every case proposes from.
async fn ana_2_citations<S>(case: &str, store: &S) -> Vec<crate::model::ItemCitation>
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::item_requirements(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
}

/// A new area `code` in `project`, for a part the demo has no area for.
async fn area_in<S>(case: &str, store: &S, project: ProjectId, code: &str) -> RequirementAreaId
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WriteStore::create_requirement_area(
        store,
        NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: project,
            code: code.to_owned(),
            title: format!("area {code}"),
            description: String::new(),
            position: 5,
        },
    )
    .await
    .expect(case)
    .id
}

// ------------------------------------------------------------------------------------------
// Proposing
// ------------------------------------------------------------------------------------------

/// D2, D3: a requirement draft is stored pending, with its part, and takes the next number of the
/// space it shares with the item drafts, so `draft:<n>` names exactly one draft.
async fn a_new_draft_is_stored_pending_and_numbered_after_an_item_draft<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_new_draft_is_stored_pending_and_numbered_after_an_item_draft";
    let by = ana_2(CASE, store).await;
    let first = proposed_item_draft(CASE, store, by, "an item draft").await;
    let new = a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "Every key is unique.");
    let draft = propose(CASE, store, by, new.clone()).await;
    let last = proposed_item_draft(CASE, store, by, "another item draft").await;
    assert_eq!(
        draft.number,
        first.number + 1,
        "{CASE}: the requirement draft takes the next number of the shared space"
    );
    assert_eq!(
        last.number,
        draft.number + 1,
        "{CASE}: and the next item draft the one after"
    );

    assert_eq!(draft.id, new.id, "{CASE}: the caller's id is stored");
    assert_eq!(
        (
            draft.op,
            draft.project_id,
            draft.target_id,
            draft.base_version
        ),
        (RequirementDraftOp::New, ids::PROJECT_HTUI, None, None),
        "{CASE}: the operation and where it is written"
    );
    assert_eq!(
        (&draft.body, &draft.rationale, draft.priority),
        (&None, &None, None),
        "{CASE}: a new keeps its text in its part"
    );
    assert_eq!(draft.why, new.why, "{CASE}: the why is stored as written");
    assert_eq!(
        draft.status,
        DraftStatus::Pending,
        "{CASE}: a new draft is pending"
    );
    assert_eq!(
        (draft.run_id, draft.step_id),
        (by.run, Some(by.step)),
        "{CASE}: it names the proposing run and step"
    );
    assert!(
        draft.applied_version.is_none()
            && draft.decided_by.is_none()
            && draft.decided_at.is_none()
            && draft.reason.is_none(),
        "{CASE}: nothing is decided yet: {draft:?}"
    );
    assert_eq!(draft.parts.len(), 1, "{CASE}: one part");
    let part = &draft.parts[0];
    assert_eq!(
        (
            part.position,
            part.area_id,
            part.project_id,
            part.area_code.as_str(),
            part.body.as_str(),
            part.rationale.as_str(),
            part.priority,
            part.minted_id
        ),
        (
            0,
            ids::AREA_ENT,
            ids::PROJECT_HTUI,
            "ENT",
            "Every key is unique.",
            "because Every key is unique.",
            Priority::Must,
            None
        ),
        "{CASE}: the part is as proposed, with its area's project and code"
    );
    assert_eq!(
        store.requirement_draft(draft.id).await.expect(CASE),
        Some(draft.clone()),
        "{CASE}: it reads back as written"
    );
    assert_eq!(
        store.requirement_draft(DraftId::new()).await.expect(CASE),
        None,
        "{CASE}: an unknown id reads none"
    );
    assert_eq!(
        store.run_requirement_drafts(by.run).await.expect(CASE),
        vec![draft.clone()],
        "{CASE}: the run lists its requirement draft"
    );
    assert_eq!(
        store
            .run_drafts(by.run)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.number)
            .collect::<Vec<_>>(),
        vec![first.number, last.number],
        "{CASE}: and its item drafts list none of them"
    );

    // A `new` refining a requirement of another owner, written under that project.
    let refining = NewRequirementDraft {
        target_id: Some(ids::REQ_PLT_1),
        ..a_new(by, ids::PROJECT_AGY, ids::AREA_DRV, "The driver halts.")
    };
    let refining = propose(CASE, store, by, refining).await;
    assert_eq!(
        (refining.target_id, refining.project_id),
        (Some(ids::REQ_PLT_1), ids::PROJECT_AGY),
        "{CASE}: a new may name the requirement it refines"
    );
    assert_eq!(
        refining.number,
        last.number + 1,
        "{CASE}: numbers keep counting"
    );
}

/// D5: the shape is refused per operation, with `requirement_draft_shape`'s sentence; nothing is
/// written.
async fn the_shape_is_refused_per_op<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "the_shape_is_refused_per_op";
    let by = ana_2(CASE, store).await;
    let target = head(CASE, store, ids::REQ_ENT_2).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let htui = ids::PROJECT_HTUI;
    let area = ids::AREA_ENT;
    let some = |body: &str| Some(body.to_owned());

    let new_ok = || a_new(by, htui, area, "a body");
    let split_ok = || a_split(by, &plt, &[(ids::AREA_DRV, "a part")]);
    let amend_ok = || an_amend(by, &target, "a body");
    let withdraw_ok = || a_withdraw(by, &target);
    let cases: Vec<(&str, NewRequirementDraft, RequirementDraftOp, &str)> = vec![
        (
            "a new with no part",
            NewRequirementDraft {
                parts: Vec::new(),
                ..new_ok()
            },
            RequirementDraftOp::New,
            "needs exactly 1 part",
        ),
        (
            "a new with two parts",
            NewRequirementDraft {
                parts: vec![part(area, "one"), part(area, "two")],
                ..new_ok()
            },
            RequirementDraftOp::New,
            "needs exactly 1 part",
        ),
        (
            "a new with a base version",
            NewRequirementDraft {
                base_version: Some(1),
                ..new_ok()
            },
            RequirementDraftOp::New,
            "takes no base version",
        ),
        (
            "a new with a body beside its part",
            NewRequirementDraft {
                body: some("beside"),
                ..new_ok()
            },
            RequirementDraftOp::New,
            "keeps its text in its part, not beside it",
        ),
        (
            "a split with no part",
            NewRequirementDraft {
                parts: Vec::new(),
                ..split_ok()
            },
            RequirementDraftOp::Split,
            "needs 1 to 8 parts",
        ),
        (
            "a split with nine parts",
            NewRequirementDraft {
                parts: (0..=REQUIREMENT_DRAFT_PARTS_MAX)
                    .map(|n| part(ids::AREA_DRV, &format!("part {n}")))
                    .collect(),
                ..split_ok()
            },
            RequirementDraftOp::Split,
            "needs 1 to 8 parts",
        ),
        (
            "a split with no target",
            NewRequirementDraft {
                target_id: None,
                ..split_ok()
            },
            RequirementDraftOp::Split,
            "needs the requirement it splits",
        ),
        (
            "a split with a base version",
            NewRequirementDraft {
                base_version: Some(1),
                ..split_ok()
            },
            RequirementDraftOp::Split,
            "takes no base version",
        ),
        (
            "a split with a priority beside its parts",
            NewRequirementDraft {
                priority: Some(Priority::Later),
                ..split_ok()
            },
            RequirementDraftOp::Split,
            "keeps its text in its parts, not beside them",
        ),
        (
            "an amend with a part",
            NewRequirementDraft {
                parts: vec![part(area, "a part")],
                ..amend_ok()
            },
            RequirementDraftOp::Amend,
            "takes no parts",
        ),
        (
            "an amend with no target",
            NewRequirementDraft {
                target_id: None,
                ..amend_ok()
            },
            RequirementDraftOp::Amend,
            "needs the requirement it amends",
        ),
        (
            "an amend with no base version",
            NewRequirementDraft {
                base_version: None,
                ..amend_ok()
            },
            RequirementDraftOp::Amend,
            "needs the version it was written against",
        ),
        (
            "an amend with a base version of 0",
            NewRequirementDraft {
                base_version: Some(0),
                ..amend_ok()
            },
            RequirementDraftOp::Amend,
            "takes a base version of 1 or more",
        ),
        (
            "an amend that changes nothing",
            NewRequirementDraft {
                body: None,
                rationale: None,
                priority: None,
                ..amend_ok()
            },
            RequirementDraftOp::Amend,
            "needs a body, a rationale or a priority to change",
        ),
        (
            "a withdraw with a part",
            NewRequirementDraft {
                parts: vec![part(area, "a part")],
                ..withdraw_ok()
            },
            RequirementDraftOp::Withdraw,
            "takes no parts",
        ),
        (
            "a withdraw with no target",
            NewRequirementDraft {
                target_id: None,
                ..withdraw_ok()
            },
            RequirementDraftOp::Withdraw,
            "needs the requirement it withdraws",
        ),
        (
            "a withdraw with no base version",
            NewRequirementDraft {
                base_version: None,
                ..withdraw_ok()
            },
            RequirementDraftOp::Withdraw,
            "needs the version it was written against",
        ),
        (
            "a withdraw with a body",
            NewRequirementDraft {
                body: some("a body"),
                ..withdraw_ok()
            },
            RequirementDraftOp::Withdraw,
            "takes no body, rationale or priority",
        ),
    ];
    for (what, new, op, sentence) in cases {
        assert_refused(
            CASE,
            store.propose_requirement_draft(by.fence, new).await,
            &requirement_draft_shape(op, sentence),
            what,
        );
    }
    assert!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no refused proposal wrote a draft"
    );
    for ok in [
        new_ok(),
        split_ok(),
        amend_ok(),
        withdraw_ok(),
        NewRequirementDraft {
            parts: (0..REQUIREMENT_DRAFT_PARTS_MAX)
                .map(|n| part(ids::AREA_DRV, &format!("part {n}")))
                .collect(),
            ..split_ok()
        },
    ] {
        propose(CASE, store, by, ok).await;
    }
    assert_eq!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .len(),
        5,
        "{CASE}: a well-shaped draft of each operation is written, a split up to eight parts"
    );
}

/// D4, D5: a blank why or body, a NUL and a text over its cap are refused with the shared
/// refusers' words; a rationale may be empty; a text at its cap is kept; nothing refused is
/// written.
async fn blank_why_body_and_over_cap_text_are_refused<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "blank_why_body_and_over_cap_text_are_refused";
    let by = ana_2(CASE, store).await;
    let target = head(CASE, store, ids::REQ_ENT_2).await;
    let new_ok = || a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "a body");

    for (what, why) in [
        ("a blank why", " \t ".to_owned()),
        ("a why holding a NUL", "a\0b".to_owned()),
        (
            "a why over its cap",
            "x".repeat(REQUIREMENT_DRAFT_WHY_MAX + 1),
        ),
    ] {
        let expected = requirement_draft_why_refusal(&why).expect(what);
        assert_refused(
            CASE,
            store
                .propose_requirement_draft(by.fence, NewRequirementDraft { why, ..new_ok() })
                .await,
            &expected,
            what,
        );
    }
    let over = "x".repeat(REQUIREMENT_DRAFT_TEXT_MAX + 1);
    let with_part_body = |body: &str| NewRequirementDraft {
        parts: vec![part(ids::AREA_ENT, body)],
        ..new_ok()
    };
    for (what, body, field) in [
        ("a blank part body", " \n ", "part 0 body"),
        ("a part body holding a NUL", "a\0b", "part 0 body"),
        ("a part body over its cap", over.as_str(), "part 0 body"),
    ] {
        assert_refused(
            CASE,
            store
                .propose_requirement_draft(by.fence, with_part_body(body))
                .await,
            &requirement_draft_text_refusal(field, body).expect(what),
            what,
        );
    }
    for (what, rationale) in [
        ("a part rationale holding a NUL", "a\0b"),
        ("a part rationale over its cap", over.as_str()),
    ] {
        let mut new = new_ok();
        new.parts[0].rationale = rationale.to_owned();
        assert_refused(
            CASE,
            store.propose_requirement_draft(by.fence, new).await,
            &requirement_draft_rationale_refusal("part 0 rationale", rationale).expect(what),
            what,
        );
    }
    for (what, body, rationale) in [
        ("an amend's blank body", Some("  "), None),
        ("an amend's body over its cap", Some(over.as_str()), None),
        ("an amend's rationale holding a NUL", None, Some("a\0b")),
    ] {
        let mut new = an_amend(by, &target, "a body");
        new.body = body.map(str::to_owned);
        new.rationale = rationale.map(str::to_owned);
        let expected = new
            .body
            .as_deref()
            .and_then(|text| requirement_draft_text_refusal("body", text))
            .or_else(|| {
                new.rationale
                    .as_deref()
                    .and_then(|text| requirement_draft_rationale_refusal("rationale", text))
            })
            .expect(what);
        assert_refused(
            CASE,
            store.propose_requirement_draft(by.fence, new).await,
            &expected,
            what,
        );
    }
    assert!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no refused proposal wrote a draft"
    );

    // At the caps, and with an empty rationale, a draft is written whole.
    let mut at_cap = with_part_body(&"x".repeat(REQUIREMENT_DRAFT_TEXT_MAX));
    at_cap.why = "w".repeat(REQUIREMENT_DRAFT_WHY_MAX);
    at_cap.parts[0].rationale = String::new();
    let written = propose(CASE, store, by, at_cap).await;
    assert_eq!(
        (
            written.why.len(),
            written.parts[0].body.len(),
            written.parts[0].rationale.as_str()
        ),
        (REQUIREMENT_DRAFT_WHY_MAX, REQUIREMENT_DRAFT_TEXT_MAX, ""),
        "{CASE}: texts at their caps and an empty rationale are kept as written"
    );
}

/// D5: a `new`'s part lies in the draft's project and a `split`'s parts in projects, not in a
/// scope row; an unknown area is `NotFound`; nothing refused is written.
async fn a_part_area_in_the_wrong_project_is_refused<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_part_area_in_the_wrong_project_is_refused";
    let by = ana_2(CASE, store).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;

    assert_refused(
        CASE,
        store
            .propose_requirement_draft(
                by.fence,
                a_new(by, ids::PROJECT_HTUI, ids::AREA_DRV, "in agy's area"),
            )
            .await,
        &requirement_draft_shape(
            RequirementDraftOp::New,
            "needs its part in an area of the project it is written under; DRV is another \
             project's",
        ),
        "a new in htui whose part is in agy's area",
    );
    assert_refused(
        CASE,
        store
            .propose_requirement_draft(
                by.fence,
                a_split(
                    by,
                    &plt,
                    &[(ids::AREA_DRV, "fine"), (ids::AREA_PLT, "in the scope row")],
                ),
            )
            .await,
        &requirement_draft_shape(
            RequirementDraftOp::Split,
            "needs its parts in projects, not in a workspace's scope row; PLT is the scope \
             row's",
        ),
        "a split whose second part is in the scope row's area",
    );
    let missing = store
        .propose_requirement_draft(
            by.fence,
            a_new(
                by,
                ids::PROJECT_HTUI,
                RequirementAreaId::new(),
                "in no area",
            ),
        )
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "requirement_area",
                ..
            })
        ),
        "{CASE}: an unknown area is NotFound requirement_area, got {missing:?}"
    );
    assert!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no refused proposal wrote a draft"
    );

    // The scope row's own areas take a `new` under the scope row.
    let in_scope = propose(
        CASE,
        store,
        by,
        a_new(
            by,
            ids::PROJECT_SCOPE_PLATFORM,
            ids::AREA_PLT,
            "a workspace requirement",
        ),
    )
    .await;
    assert_eq!(
        in_scope.parts[0].project_id,
        ids::PROJECT_SCOPE_PLATFORM,
        "{CASE}: a new under the scope row lies in its area"
    );
}

/// D5: a run proposes at most twenty requirement drafts, of any status, and they are counted
/// apart from its item drafts: nineteen item drafts do not block twenty requirement drafts, and
/// twenty requirement drafts do not block the twentieth item draft.
async fn the_run_cap_counts_requirement_drafts_alone<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "the_run_cap_counts_requirement_drafts_alone";
    let by = ana_2(CASE, store).await;
    for n in 0..DRAFTS_PER_RUN - 1 {
        proposed_item_draft(CASE, store, by, &format!("item draft {n}")).await;
    }
    let mut written = Vec::new();
    for n in 0..REQUIREMENT_DRAFTS_PER_RUN {
        written.push(
            propose(
                CASE,
                store,
                by,
                a_new(
                    by,
                    ids::PROJECT_HTUI,
                    ids::AREA_ENT,
                    &format!("requirement {n}"),
                ),
            )
            .await,
        );
    }
    let one_too_many = a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "one too many");
    assert_refused(
        CASE,
        store
            .propose_requirement_draft(by.fence, one_too_many.clone())
            .await,
        &requirement_draft_cap_reached(),
        "the twenty-first requirement draft",
    );
    store
        .reject_requirement_draft(written[0].id, ids::USER, None)
        .await
        .expect(CASE);
    assert_refused(
        CASE,
        store
            .propose_requirement_draft(by.fence, one_too_many)
            .await,
        &requirement_draft_cap_reached(),
        "a requirement draft after one of twenty was rejected",
    );
    assert_eq!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .len(),
        REQUIREMENT_DRAFTS_PER_RUN,
        "{CASE}: the run holds exactly twenty"
    );

    proposed_item_draft(CASE, store, by, "the twentieth item draft").await;
    assert_refused(
        CASE,
        store
            .propose_draft(
                by.fence,
                new_item_draft(
                    by,
                    ids::PROJECT_HTUI,
                    ids::KIND_HTUI_FEAT,
                    "one item draft too many",
                ),
            )
            .await,
        &draft_cap_reached(),
        "the twenty-first item draft",
    );
}

/// D5: a chat run has no item, so its step proposes nothing.
async fn a_chat_run_cannot_propose<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_chat_run_cannot_propose";
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    WriteStore::start_chat_run(store, &chat).await.expect(CASE);
    let chat_by = Proposer {
        run: chat.run_id,
        step: chat.step_id,
        fence: StepFence::Unleased,
    };
    assert_refused(
        CASE,
        store
            .propose_requirement_draft(
                StepFence::Unleased,
                a_new(chat_by, ids::PROJECT_HTUI, ids::AREA_ENT, "from a chat"),
            )
            .await,
        &draft_needs_an_item_run(),
        "a chat run's step",
    );
    assert!(
        store
            .run_requirement_drafts(chat.run_id)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: nothing was written"
    );
}

/// D5: the step and its fence first: another owner's lease and no lease are `Fenced`, a step that
/// does not exist is `NotFound run_step`; the run's own lease writes.
async fn a_fenced_step_cannot_propose<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_fenced_step_cannot_propose";
    let by = ana_2(CASE, store).await;
    for fence in [StepFence::Lease(Uuid::now_v7()), StepFence::Unleased] {
        let fenced = store
            .propose_requirement_draft(fence, a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "fenced"))
            .await;
        assert!(
            matches!(fenced, Err(StoreError::Fenced { step }) if step == by.step),
            "{CASE}: {fence:?} on a leased run is Fenced, got {fenced:?}"
        );
    }
    let stray = Proposer {
        step: StepId::new(),
        ..by
    };
    let missing = store
        .propose_requirement_draft(
            by.fence,
            a_new(stray, ids::PROJECT_HTUI, ids::AREA_ENT, "stray"),
        )
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound run_step, got {missing:?}"
    );
    assert!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no refused proposal wrote a draft"
    );
    let written = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "under the lease"),
    )
    .await;
    assert_eq!(written.run_id, by.run, "{CASE}: the run's own lease writes");
}

/// D9: a pending requirement draft is not a requirement: no requirement read, coverage, version,
/// revision or citation changes when one of each operation is written.
async fn a_pending_draft_changes_no_requirement_read<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_pending_draft_changes_no_requirement_read";
    let by = ana_2(CASE, store).await;
    let projects = [
        ids::PROJECT_HTUI,
        ids::PROJECT_AGY,
        ids::PROJECT_SCOPE_PLATFORM,
    ];
    let every = [
        ids::REQ_ENT_1,
        ids::REQ_ENT_2,
        ids::REQ_STO_1,
        ids::REQ_PLT_1,
        ids::REQ_PLT_1_1,
        ids::REQ_DRV_1,
        ids::REQ_DRV_1_1,
        ids::REQ_DRV_1_2,
    ];
    let reach = scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let reads = || async {
        let mut lists = Vec::new();
        for project in projects {
            lists.push(
                WorkerStore::requirements(store, project, &RequirementFilter::default())
                    .await
                    .expect(CASE),
            );
        }
        let mut per_requirement = Vec::new();
        for id in every {
            per_requirement.push((
                WorkerStore::requirement(store, id).await.expect(CASE),
                WorkerStore::requirement_refinements(store, id)
                    .await
                    .expect(CASE),
                WorkerStore::requirement_coverage(store, id)
                    .await
                    .expect(CASE),
                requirement_coverage_state(store, id).await.expect(CASE),
                WorkerStore::requirement_revisions(store, id)
                    .await
                    .expect(CASE),
            ));
        }
        (
            lists,
            per_requirement,
            WorkerStore::requirement_versions(store, &every)
                .await
                .expect(CASE),
            WorkerStore::item_requirements(store, ids::HTUI_ANA_2)
                .await
                .expect(CASE),
            WorkerStore::items(store, &reach, &ItemFilter::default())
                .await
                .expect(CASE),
            ReadStore::waiting_candidates(store, &reach)
                .await
                .expect(CASE),
        )
    };
    let before = reads().await;

    let ent_2 = head(CASE, store, ids::REQ_ENT_2).await;
    let sto_1 = head(CASE, store, ids::REQ_STO_1).await;
    let plt_1 = head(CASE, store, ids::REQ_PLT_1).await;
    for new in [
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "a pending new"),
        an_amend(by, &ent_2, "a pending amend"),
        a_withdraw(by, &sto_1),
        a_split(
            by,
            &plt_1,
            &[(ids::AREA_DRV, "a pending split"), (ids::AREA_DRV, "again")],
        ),
    ] {
        let draft = propose(CASE, store, by, new).await;
        assert_eq!(
            draft.status,
            DraftStatus::Pending,
            "{CASE}: the draft is pending"
        );
    }
    let after = reads().await;
    assert_eq!(after.0, before.0, "{CASE}: requirements lists no draft");
    assert_eq!(
        after.1, before.1,
        "{CASE}: no requirement, refinement, coverage, coverage state or revision moved"
    );
    assert_eq!(after.2, before.2, "{CASE}: no version moved");
    assert_eq!(
        after.3, before.3,
        "{CASE}: the proposing item cites nothing new"
    );
    assert_eq!(after.4, before.4, "{CASE}: items lists no draft");
    assert_eq!(
        after.5, before.5,
        "{CASE}: waiting_candidates holds no draft"
    );
}

// ------------------------------------------------------------------------------------------
// Accepting
// ------------------------------------------------------------------------------------------

/// D7: an acceptance of a `new` mints exactly the draft's one part, refining the draft's target
/// when it has one, authored by the decider from their box; then marks the draft accepted with the
/// minted id on its part; the draft keeps what was proposed and leaves the lists.
async fn accept_new_mints_exactly_the_draft<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_new_mints_exactly_the_draft";
    let by = ana_2(CASE, store).await;
    let draft = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "Every key is unique."),
    )
    .await;
    let accepted = store
        .accept_requirement_draft(accept_of(&draft, parts_as_proposed(&draft)))
        .await
        .expect(CASE);

    assert_eq!(
        accepted.minted.len(),
        1,
        "{CASE}: one requirement is minted"
    );
    assert!(accepted.revised.is_none(), "{CASE}: none is revised");
    let row = &accepted.minted[0];
    assert_eq!(
        (
            row.project_id,
            row.area_id,
            row.key.as_str(),
            row.number,
            row.refines_id,
            row.body.as_str(),
            row.rationale.as_str(),
            row.priority,
            row.state,
            row.version,
            row.created_by
        ),
        (
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "R-ENT-3",
            Some(3),
            None,
            "Every key is unique.",
            "because Every key is unique.",
            Priority::Must,
            RequirementState::Active,
            1,
            ids::USER
        ),
        "{CASE}: the requirement is the draft's part, the next number of its area"
    );
    assert_eq!(
        WorkerStore::requirement(store, row.id).await.expect(CASE),
        Some(row.clone()),
        "{CASE}: it is stored"
    );
    let revisions = WorkerStore::requirement_revisions(store, row.id)
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(revisions.len(), 1, "{CASE}: one revision");
    assert_eq!(
        (
            revisions[0].version,
            revisions[0].reason.as_str(),
            revisions[0].author_id,
            revisions[0].box_id,
            revisions[0].amended_by_item_id
        ),
        (1, "created", ids::USER, Some(ids::BOX), None),
        "{CASE}: revision 1 is authored by the decider from their box, citing no item"
    );

    let marked = &accepted.draft;
    assert_eq!(
        (
            marked.id,
            marked.status,
            marked.decided_by,
            marked.applied_version,
            marked.reason.as_deref()
        ),
        (draft.id, DraftStatus::Accepted, Some(ids::USER), None, None),
        "{CASE}: the draft is accepted by the decider, with no applied version"
    );
    assert!(marked.decided_at.is_some(), "{CASE}: at a time");
    assert_eq!(
        marked.parts[0].minted_id,
        Some(row.id),
        "{CASE}: the part names what it minted"
    );
    let mut as_proposed = marked.clone();
    as_proposed.parts[0].minted_id = None;
    assert_eq!(
        (as_proposed.parts, marked.why.as_str(), marked.number),
        (draft.parts.clone(), draft.why.as_str(), draft.number),
        "{CASE}: the draft keeps what was proposed"
    );
    assert_eq!(
        store
            .requirement_draft(draft.id)
            .await
            .expect(CASE)
            .as_ref(),
        Some(marked),
        "{CASE}: the mark is stored"
    );
    assert!(
        store
            .pending_requirement_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE)
            .is_empty()
            && store
                .requirement_drafts_touching(&[ids::PROJECT_HTUI])
                .await
                .expect(CASE)
                .is_empty(),
        "{CASE}: an accepted draft leaves the waiting list and the sub-tab"
    );

    // A `new` that refines names its target as the parent of the mint.
    let refining = propose(
        CASE,
        store,
        by,
        NewRequirementDraft {
            target_id: Some(ids::REQ_PLT_1),
            ..a_new(by, ids::PROJECT_AGY, ids::AREA_DRV, "The driver halts.")
        },
    )
    .await;
    let refined = store
        .accept_requirement_draft(accept_of(&refining, parts_as_proposed(&refining)))
        .await
        .expect(CASE);
    assert_eq!(
        (
            refined.minted[0].refines_id,
            refined.minted[0].key.as_str(),
            refined.minted[0].project_id
        ),
        (Some(ids::REQ_PLT_1), "R-DRV-2", ids::PROJECT_AGY),
        "{CASE}: the mint refines the draft's target, across owners"
    );
}

/// D7, OQ2: an acceptance of a `split` mints one requirement per kept part, in position order,
/// each refining the draft's target; a dropped part is skipped and keeps `minted_id` NULL; and
/// when one mint is refused none is written, no counter moves and the draft stays pending.
async fn accept_split_mints_the_kept_parts_or_none<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_split_mints_the_kept_parts_or_none";
    let by = ana_2(CASE, store).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let drv = ids::AREA_DRV;
    let split = propose(
        CASE,
        store,
        by,
        a_split(
            by,
            &plt,
            &[(drv, "halt on request"), (drv, "dropped"), (drv, "resume")],
        ),
    )
    .await;
    assert_eq!(
        split
            .parts
            .iter()
            .map(|part| part.position)
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "{CASE}: parts are numbered in the order written"
    );
    let accepted = store
        .accept_requirement_draft(accept_of(
            &split,
            vec![text(0, "halt on request"), text(2, "resume")],
        ))
        .await
        .expect(CASE);
    assert_eq!(
        accepted
            .minted
            .iter()
            .map(|row| (row.key.as_str(), row.body.as_str(), row.refines_id))
            .collect::<Vec<_>>(),
        vec![
            ("R-DRV-2", "halt on request", Some(ids::REQ_PLT_1)),
            ("R-DRV-3", "resume", Some(ids::REQ_PLT_1))
        ],
        "{CASE}: two kept parts are two rows, in position order, each refining the target"
    );
    assert_eq!(
        accepted
            .draft
            .parts
            .iter()
            .map(|part| part.minted_id)
            .collect::<Vec<_>>(),
        vec![
            Some(accepted.minted[0].id),
            None,
            Some(accepted.minted[1].id)
        ],
        "{CASE}: the dropped part keeps minted_id NULL"
    );
    assert_eq!(
        accepted.draft.status,
        DraftStatus::Accepted,
        "{CASE}: the draft is accepted"
    );
    assert_eq!(
        WorkerStore::requirement_refinements(store, ids::REQ_PLT_1)
            .await
            .expect(CASE)
            .len(),
        4,
        "{CASE}: W-PLT-1 is refined by R-DRV-1, its nested W-PLT-1.1 and the two new rows"
    );

    // One kept part is one row.
    let single = propose(
        CASE,
        store,
        by,
        a_split(by, &plt, &[(drv, "only"), (drv, "never")]),
    )
    .await;
    let one = store
        .accept_requirement_draft(accept_of(&single, vec![text(1, "never")]))
        .await
        .expect(CASE);
    assert_eq!(
        (one.minted.len(), one.minted[0].body.as_str()),
        (1, "never"),
        "{CASE}: k kept parts are k rows"
    );
    assert_eq!(
        one.draft
            .parts
            .iter()
            .map(|part| part.minted_id)
            .collect::<Vec<_>>(),
        vec![None, Some(one.minted[0].id)],
        "{CASE}: position 0 was dropped"
    );

    // All or none: the second part lies outside the Platform workspace, so its mint is refused
    // after the first one wrote.
    let rnd = area_in(CASE, store, ids::PROJECT_VULKAN, "RND").await;
    let doomed = propose(
        CASE,
        store,
        by,
        a_split(
            by,
            &plt,
            &[(drv, "inside the workspace"), (rnd, "outside it")],
        ),
    )
    .await;
    let before = (
        WorkerStore::requirements(store, ids::PROJECT_AGY, &RequirementFilter::default())
            .await
            .expect(CASE),
        WorkerStore::requirements(store, ids::PROJECT_VULKAN, &RequirementFilter::default())
            .await
            .expect(CASE),
    );
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&doomed, parts_as_proposed(&doomed)))
            .await,
        &requirement_refines_outside_reach("W-PLT-1"),
        "a split with a part outside the workspace",
    );
    let after = (
        WorkerStore::requirements(store, ids::PROJECT_AGY, &RequirementFilter::default())
            .await
            .expect(CASE),
        WorkerStore::requirements(store, ids::PROJECT_VULKAN, &RequirementFilter::default())
            .await
            .expect(CASE),
    );
    assert_eq!(after, before, "{CASE}: nothing was minted");
    assert_eq!(
        next_number(CASE, store, drv).await,
        5,
        "{CASE}: the area's counter did not move (R-DRV-1 to R-DRV-4 were minted before)"
    );
    assert_eq!(
        stored(CASE, store, doomed.id).await,
        doomed,
        "{CASE}: the draft is still pending, no part marked"
    );
}

/// D7: an acceptance of an `amend` is the compare-and-set revise at the draft's base version,
/// authored by the decider, with the proposing run's item as the deciding item: the revision's
/// `amended_by_item_id` and the item's `amends` citation, reason `amended`.
async fn accept_amend_is_a_cas_with_the_proposing_item_deciding<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_amend_is_a_cas_with_the_proposing_item_deciding";
    let by = ana_2(CASE, store).await;
    let before = head(CASE, store, ids::REQ_STO_1).await;
    let draft = propose(
        CASE,
        store,
        by,
        an_amend(by, &before, "Postgres is the source of truth."),
    )
    .await;
    let accepted = store
        .accept_requirement_draft(accept_of(&draft, vec![amend_as_proposed(&draft, &before)]))
        .await
        .expect(CASE);

    assert!(accepted.minted.is_empty(), "{CASE}: nothing is minted");
    let revised = accepted.revised.as_ref().expect(CASE);
    assert_eq!(
        (
            revised.id,
            revised.version,
            revised.body.as_str(),
            revised.rationale.as_str(),
            revised.priority,
            revised.state
        ),
        (
            ids::REQ_STO_1,
            2,
            "Postgres is the source of truth.",
            "because Postgres is the source of truth.",
            before.priority,
            RequirementState::Active
        ),
        "{CASE}: the head moves to version 2 with the draft's text, the priority as it was"
    );
    assert_eq!(
        head(CASE, store, ids::REQ_STO_1).await,
        *revised,
        "{CASE}: it is stored"
    );
    let revisions = WorkerStore::requirement_revisions(store, ids::REQ_STO_1)
        .await
        .expect(CASE)
        .expect(CASE);
    let last = revisions.last().expect(CASE);
    assert_eq!(
        (
            last.version,
            last.reason.as_str(),
            last.author_id,
            last.box_id,
            last.amended_by_item_id
        ),
        (
            2,
            "amended",
            ids::USER,
            Some(ids::BOX),
            Some(ids::HTUI_ANA_2)
        ),
        "{CASE}: the revision is authored by the decider and names the proposing item"
    );
    let citations = ana_2_citations(CASE, store).await;
    let cited = citations
        .iter()
        .find(|row| row.requirement.id == ids::REQ_STO_1)
        .expect(CASE);
    assert_eq!(
        (cited.kind, cited.requirement_version, cited.suspect),
        (CitationKind::Amends, 2, false),
        "{CASE}: the proposing item cites it as `amends` at the new version"
    );
    let marked = &accepted.draft;
    assert_eq!(
        (marked.status, marked.applied_version, marked.decided_by),
        (DraftStatus::Accepted, Some(2), Some(ids::USER)),
        "{CASE}: the draft is accepted with the version it wrote"
    );
    assert_eq!(
        (marked.body.as_deref(), marked.base_version),
        (Some("Postgres is the source of truth."), Some(1)),
        "{CASE}: and keeps what was proposed"
    );
}

/// D7: when the head moved after the draft was written, the compare-and-set finds it and the
/// acceptance is a `Constraint` with `requirement_draft_stale`'s words, never an `Ok`; nothing is
/// written: no revision, no citation, no mark. The same for a `withdraw`.
async fn accept_after_the_head_moved_is_stale_and_writes_nothing<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_after_the_head_moved_is_stale_and_writes_nothing";
    let by = ana_2(CASE, store).await;
    let ent_2 = head(CASE, store, ids::REQ_ENT_2).await;
    let sto_1 = head(CASE, store, ids::REQ_STO_1).await;
    let amend = propose(CASE, store, by, an_amend(by, &ent_2, "a stale amend")).await;
    let withdraw = propose(CASE, store, by, a_withdraw(by, &sto_1)).await;

    for (id, body) in [(ids::REQ_ENT_2, "moved on"), (ids::REQ_STO_1, "moved too")] {
        let moved = WriteStore::amend_requirement(
            store,
            id,
            1,
            RequirementPatch {
                body: Some(body.to_owned()),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
                ..RequirementPatch::default()
            },
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
        assert!(
            matches!(moved, crate::model::RequirementUpdate::Updated(_)),
            "{CASE}: the head moves to version 2"
        );
    }
    let heads = (
        head(CASE, store, ids::REQ_ENT_2).await,
        head(CASE, store, ids::REQ_STO_1).await,
    );
    let revisions = (
        WorkerStore::requirement_revisions(store, ids::REQ_ENT_2)
            .await
            .expect(CASE),
        WorkerStore::requirement_revisions(store, ids::REQ_STO_1)
            .await
            .expect(CASE),
    );
    let citations = ana_2_citations(CASE, store).await;

    let texts = vec![amend_as_proposed(&amend, &heads.0)];
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&amend, texts))
            .await,
        &requirement_draft_stale(amend.reference(), "R-ENT-2", 1, 2),
        "an amend written against version 1 of a requirement now at 2",
    );
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&withdraw, Vec::new()))
            .await,
        &requirement_draft_stale(withdraw.reference(), "R-STO-1", 1, 2),
        "a withdraw written against version 1 of a requirement now at 2",
    );

    assert_eq!(
        (
            head(CASE, store, ids::REQ_ENT_2).await,
            head(CASE, store, ids::REQ_STO_1).await
        ),
        heads,
        "{CASE}: no head moved, nothing was withdrawn"
    );
    assert_eq!(
        (
            WorkerStore::requirement_revisions(store, ids::REQ_ENT_2)
                .await
                .expect(CASE),
            WorkerStore::requirement_revisions(store, ids::REQ_STO_1)
                .await
                .expect(CASE)
        ),
        revisions,
        "{CASE}: no revision was written"
    );
    assert_eq!(
        ana_2_citations(CASE, store).await,
        citations,
        "{CASE}: no citation was written"
    );
    assert_eq!(
        (
            stored(CASE, store, amend.id).await,
            stored(CASE, store, withdraw.id).await
        ),
        (amend, withdraw),
        "{CASE}: both drafts are still pending, unchanged"
    );
}

/// D7: an acceptance of a `withdraw` takes the text-less CAS revise to `withdrawn`: reason
/// `withdrawn`, the proposing item as the deciding item with its `withdraws` citation. A second
/// withdraw draft of the now-withdrawn requirement is refused by the revise's own refusal.
async fn accept_withdraw_withdraws_and_cites_withdraws<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_withdraw_withdraws_and_cites_withdraws";
    let by = ana_2(CASE, store).await;
    let before = head(CASE, store, ids::REQ_ENT_2).await;
    let draft = propose(CASE, store, by, a_withdraw(by, &before)).await;
    let again = propose(CASE, store, by, a_withdraw(by, &before)).await;
    let accepted = store
        .accept_requirement_draft(accept_of(&draft, Vec::new()))
        .await
        .expect(CASE);

    let revised = accepted.revised.as_ref().expect(CASE);
    assert_eq!(
        (
            revised.state,
            revised.version,
            revised.body.as_str(),
            revised.priority
        ),
        (
            RequirementState::Withdrawn,
            2,
            before.body.as_str(),
            before.priority
        ),
        "{CASE}: the requirement is withdrawn at version 2, its text as it was"
    );
    assert!(accepted.minted.is_empty(), "{CASE}: nothing is minted");
    let revisions = WorkerStore::requirement_revisions(store, ids::REQ_ENT_2)
        .await
        .expect(CASE)
        .expect(CASE);
    let last = revisions.last().expect(CASE);
    assert_eq!(
        (
            last.version,
            last.reason.as_str(),
            last.state,
            last.author_id,
            last.amended_by_item_id
        ),
        (
            2,
            "withdrawn",
            RequirementState::Withdrawn,
            ids::USER,
            Some(ids::HTUI_ANA_2)
        ),
        "{CASE}: the revision names the proposing item and the decider"
    );
    let citations = ana_2_citations(CASE, store).await;
    let cited = citations
        .iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_2)
        .expect(CASE);
    assert_eq!(
        (cited.kind, cited.requirement_version),
        (CitationKind::Withdraws, 2),
        "{CASE}: the proposing item cites it as `withdraws`"
    );
    assert_eq!(
        (accepted.draft.status, accepted.draft.applied_version),
        (DraftStatus::Accepted, Some(2)),
        "{CASE}: the draft is accepted with the version it wrote"
    );

    // The operation's own refusal: a withdrawn requirement is not withdrawn again.
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&again, Vec::new()))
            .await,
        &requirement_draft_stale(again.reference(), "R-ENT-2", 1, 2),
        "a second withdraw written against the old version",
    );
    assert_eq!(
        stored(CASE, store, again.id).await,
        again,
        "{CASE}: it stays pending"
    );
    let at_head = propose(
        CASE,
        store,
        by,
        a_withdraw(by, &head(CASE, store, ids::REQ_ENT_2).await),
    )
    .await;
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&at_head, Vec::new()))
            .await,
        &requirement_withdrawn("R-ENT-2"),
        "a withdraw of a requirement already withdrawn at the draft's own base version",
    );
}

/// D7, `R-ID-6`: the person may edit the text; the accept writes theirs, and the draft keeps the
/// agent's.
async fn accept_with_edited_text_writes_the_person_s_text_and_keeps_the_draft_s<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_with_edited_text_writes_the_person_s_text_and_keeps_the_draft_s";
    let by = ana_2(CASE, store).await;
    let edited = |priority| RequirementDraftText {
        position: 0,
        body: "The person's body.".to_owned(),
        rationale: "The person's rationale.".to_owned(),
        priority,
    };

    let new = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "The agent's body."),
    )
    .await;
    let minted = store
        .accept_requirement_draft(accept_of(&new, vec![edited(Priority::Later)]))
        .await
        .expect(CASE)
        .minted;
    assert_eq!(
        (
            minted[0].body.as_str(),
            minted[0].rationale.as_str(),
            minted[0].priority
        ),
        (
            "The person's body.",
            "The person's rationale.",
            Priority::Later
        ),
        "{CASE}: the mint is the person's text"
    );
    let kept = stored(CASE, store, new.id).await;
    assert_eq!(
        (
            kept.parts[0].body.as_str(),
            kept.parts[0].rationale.as_str(),
            kept.parts[0].priority
        ),
        (
            "The agent's body.",
            "because The agent's body.",
            Priority::Must
        ),
        "{CASE}: the draft keeps the agent's"
    );

    let before = head(CASE, store, ids::REQ_ENT_2).await;
    let amend = propose(CASE, store, by, an_amend(by, &before, "The agent's amend.")).await;
    let revised = store
        .accept_requirement_draft(accept_of(&amend, vec![edited(Priority::Must)]))
        .await
        .expect(CASE)
        .revised
        .expect(CASE);
    assert_eq!(
        (
            revised.body.as_str(),
            revised.rationale.as_str(),
            revised.priority
        ),
        (
            "The person's body.",
            "The person's rationale.",
            Priority::Must
        ),
        "{CASE}: the revision is the person's text, all three fields"
    );
    let kept = stored(CASE, store, amend.id).await;
    assert_eq!(
        (
            kept.body.as_deref(),
            kept.rationale.as_deref(),
            kept.priority
        ),
        (
            Some("The agent's amend."),
            Some("because The agent's amend."),
            None
        ),
        "{CASE}: the draft keeps the agent's"
    );

    // A person's text is judged as an agent's is.
    let blank = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "To be blanked."),
    )
    .await;
    for (what, body) in [("a blank body", "  "), ("a body holding a NUL", "a\0b")] {
        assert_refused(
            CASE,
            store
                .accept_requirement_draft(accept_of(&blank, vec![text(0, body)]))
                .await,
            &requirement_draft_text_refusal("part 0 body", body).expect(what),
            what,
        );
    }
    assert_eq!(
        stored(CASE, store, blank.id).await,
        blank,
        "{CASE}: a refused text leaves the draft pending"
    );
}

/// D7: the texts of an acceptance fit the operation: a `new` and an `amend` take exactly one, a
/// `withdraw` none. A refusal writes nothing.
async fn accept_with_the_wrong_number_of_texts_is_refused<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_with_the_wrong_number_of_texts_is_refused";
    let by = ana_2(CASE, store).await;
    let ent_2 = head(CASE, store, ids::REQ_ENT_2).await;
    let new = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "a body"),
    )
    .await;
    let amend = propose(CASE, store, by, an_amend(by, &ent_2, "an amend")).await;
    let withdraw = propose(CASE, store, by, a_withdraw(by, &ent_2)).await;
    let before = (
        WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
            .await
            .expect(CASE),
        ana_2_citations(CASE, store).await,
    );

    let new_words = "a new draft takes one text, for position 0";
    let amend_words = "an amend draft takes one text, for position 0";
    for (what, draft, texts, words) in [
        ("a new with no text", &new, vec![], new_words),
        (
            "a new with two texts",
            &new,
            vec![text(0, "one"), text(0, "two")],
            new_words,
        ),
        (
            "a new with its text at position 1",
            &new,
            vec![text(1, "one")],
            new_words,
        ),
        ("an amend with no text", &amend, vec![], amend_words),
        (
            "an amend with two texts",
            &amend,
            vec![text(0, "one"), text(1, "two")],
            amend_words,
        ),
        (
            "a withdraw with a text",
            &withdraw,
            vec![text(0, "one")],
            "a withdraw draft takes no text",
        ),
    ] {
        assert_refused(
            CASE,
            store
                .accept_requirement_draft(accept_of(draft, texts))
                .await,
            &requirement_draft_texts(draft.reference(), words),
            what,
        );
    }
    assert_eq!(
        (
            WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
                .await
                .expect(CASE),
            ana_2_citations(CASE, store).await
        ),
        before,
        "{CASE}: no requirement, revision or citation was written"
    );
    for draft in [&new, &amend, &withdraw] {
        assert_eq!(
            &stored(CASE, store, draft.id).await,
            draft,
            "{CASE}: {} is still pending",
            draft.reference()
        );
    }
}

/// D7: a `split`'s texts name distinct positions of the draft's parts: a repeated position and one
/// that is no part are refused before anything is written.
async fn accept_texts_must_name_existing_distinct_positions<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_texts_must_name_existing_distinct_positions";
    let by = ana_2(CASE, store).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let split = propose(
        CASE,
        store,
        by,
        a_split(by, &plt, &[(ids::AREA_DRV, "zero"), (ids::AREA_DRV, "one")]),
    )
    .await;
    let before = WorkerStore::requirements(store, ids::PROJECT_AGY, &RequirementFilter::default())
        .await
        .expect(CASE);

    for (what, texts, words) in [
        (
            "the same position twice",
            vec![text(0, "zero"), text(0, "again")],
            "position 0 is given twice",
        ),
        (
            "a position after the last part",
            vec![text(0, "zero"), text(2, "two")],
            "position 2 is not a part of this draft",
        ),
        (
            "a negative position",
            vec![text(-1, "minus one")],
            "position -1 is not a part of this draft",
        ),
    ] {
        assert_refused(
            CASE,
            store
                .accept_requirement_draft(accept_of(&split, texts))
                .await,
            &requirement_draft_texts(split.reference(), words),
            what,
        );
    }
    assert_eq!(
        WorkerStore::requirements(store, ids::PROJECT_AGY, &RequirementFilter::default())
            .await
            .expect(CASE),
        before,
        "{CASE}: nothing was minted"
    );
    assert_eq!(
        stored(CASE, store, split.id).await,
        split,
        "{CASE}: the draft is still pending"
    );
}

/// D7: a `split` accepted with no text keeps no part: it is refused, since dropping every part is
/// a rejection and never an acceptance.
async fn accept_split_with_no_text_is_refused<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_split_with_no_text_is_refused";
    let by = ana_2(CASE, store).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let split = propose(
        CASE,
        store,
        by,
        a_split(by, &plt, &[(ids::AREA_DRV, "zero")]),
    )
    .await;
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&split, Vec::new()))
            .await,
        &requirement_draft_texts(
            split.reference(),
            "a split draft takes a text for each part it keeps, at least one",
        ),
        "a split with no text",
    );
    assert_eq!(
        stored(CASE, store, split.id).await,
        split,
        "{CASE}: the draft is still pending"
    );
    assert_eq!(
        WorkerStore::requirement_refinements(store, ids::REQ_PLT_1)
            .await
            .expect(CASE)
            .len(),
        2,
        "{CASE}: nothing was minted (R-DRV-1 and W-PLT-1.1 refine it, as before)"
    );
}

// ------------------------------------------------------------------------------------------
// Deciding
// ------------------------------------------------------------------------------------------

/// D7, D8: a decided draft is not decided again, whichever way it was decided; an unknown one is
/// `NotFound requirement_draft`; a refusal writes nothing.
async fn a_decided_draft_cannot_be_decided_again<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_decided_draft_cannot_be_decided_again";
    let by = ana_2(CASE, store).await;
    let draft = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "accepted once"),
    )
    .await;
    let accepted = store
        .accept_requirement_draft(accept_of(&draft, parts_as_proposed(&draft)))
        .await
        .expect(CASE)
        .draft;
    let rejected = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "rejected once"),
    )
    .await;
    let rejected = store
        .reject_requirement_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);
    let count = WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect(CASE)
        .len();

    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&accepted, parts_as_proposed(&accepted)))
            .await,
        &draft_decided(accepted.reference(), DraftStatus::Accepted),
        "a second acceptance",
    );
    assert_refused(
        CASE,
        store
            .accept_requirement_draft(accept_of(&rejected, parts_as_proposed(&rejected)))
            .await,
        &draft_decided(rejected.reference(), DraftStatus::Rejected),
        "an acceptance after a rejection",
    );
    assert_refused(
        CASE,
        store
            .reject_requirement_draft(accepted.id, ids::USER, None)
            .await,
        &draft_decided(accepted.reference(), DraftStatus::Accepted),
        "a rejection after an acceptance",
    );
    assert_refused(
        CASE,
        store
            .reject_requirement_draft(rejected.id, ids::USER, Some("again".to_owned()))
            .await,
        &draft_decided(rejected.reference(), DraftStatus::Rejected),
        "a second rejection",
    );
    for missing in [
        store
            .accept_requirement_draft(AcceptRequirementDraft {
                draft: DraftId::new(),
                decided_by: ids::USER,
                box_id: None,
                texts: vec![text(0, "of nothing")],
            })
            .await
            .map(|_| ()),
        store
            .reject_requirement_draft(DraftId::new(), ids::USER, None)
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(
                missing,
                Err(StoreError::NotFound {
                    entity: "requirement_draft",
                    ..
                })
            ),
            "{CASE}: an unknown draft is NotFound requirement_draft, got {missing:?}"
        );
    }
    assert_eq!(
        WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
            .await
            .expect(CASE)
            .len(),
        count,
        "{CASE}: no refused acceptance minted a requirement"
    );
    assert_eq!(
        (
            stored(CASE, store, accepted.id).await,
            stored(CASE, store, rejected.id).await
        ),
        (accepted, rejected),
        "{CASE}: both decided drafts are untouched"
    );
}

/// D8: a rejection records who, when and why (trimmed; blank is none), and leaves the draft in
/// its run's listing; a reason over its cap is refused and leaves the draft pending; a rejection
/// writes no requirement.
async fn reject_keeps_it_in_the_run_s_list_with_its_reason<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "reject_keeps_it_in_the_run_s_list_with_its_reason";
    let by = ana_2(CASE, store).await;
    let ent_2 = head(CASE, store, ids::REQ_ENT_2).await;
    let before = WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect(CASE);
    let amend = propose(CASE, store, by, an_amend(by, &ent_2, "too broad")).await;
    let rejected = store
        .reject_requirement_draft(amend.id, ids::USER, Some("  split it first \n".to_owned()))
        .await
        .expect(CASE);
    assert_eq!(
        (rejected.status, rejected.decided_by),
        (DraftStatus::Rejected, Some(ids::USER)),
        "{CASE}: it is rejected by the person"
    );
    assert!(rejected.decided_at.is_some(), "{CASE}: at a time");
    assert_eq!(
        rejected.reason.as_deref(),
        Some("split it first"),
        "{CASE}: the reason is trimmed"
    );
    assert_eq!(
        rejected.applied_version, None,
        "{CASE}: a rejection applies nothing"
    );
    assert_eq!(
        stored(CASE, store, amend.id).await,
        rejected,
        "{CASE}: the mark is stored"
    );

    let blank = propose(CASE, store, by, a_withdraw(by, &ent_2)).await;
    let blank = store
        .reject_requirement_draft(blank.id, ids::USER, Some(" \t ".to_owned()))
        .await
        .expect(CASE);
    assert_eq!(blank.reason, None, "{CASE}: a blank reason is none");
    let silent = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "no reason"),
    )
    .await;
    let silent = store
        .reject_requirement_draft(silent.id, ids::USER, None)
        .await
        .expect(CASE);
    assert_eq!(silent.reason, None, "{CASE}: no reason is none");

    let long = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "long reason"),
    )
    .await;
    let over = "x".repeat(DRAFT_REASON_MAX + 1);
    assert_refused(
        CASE,
        store
            .reject_requirement_draft(long.id, ids::USER, Some(over.clone()))
            .await,
        &draft_reason_refusal(&over).expect("over the cap"),
        "a reason over the cap",
    );
    assert_eq!(
        stored(CASE, store, long.id).await,
        long,
        "{CASE}: a refused rejection leaves the draft pending"
    );

    assert_eq!(
        store.run_requirement_drafts(by.run).await.expect(CASE),
        vec![rejected, blank, silent, long],
        "{CASE}: the run still lists its rejected drafts, by number"
    );
    assert!(
        store
            .pending_requirement_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE)
            .iter()
            .all(|row| row.draft.number != amend.number),
        "{CASE}: a rejected draft leaves the waiting list"
    );
    assert_eq!(
        WorkerStore::requirements(store, ids::PROJECT_HTUI, &RequirementFilter::default())
            .await
            .expect(CASE),
        before,
        "{CASE}: a rejection writes no requirement"
    );
}

// ------------------------------------------------------------------------------------------
// Listing
// ------------------------------------------------------------------------------------------

/// D3, D4: the waiting list holds each pending requirement draft with a step under its proposing
/// item's project, with the slot and the `Requirement` subject (the operation and the place), in
/// `(created_at, number)` order; the owner's slug, no kind and the first line of the why as the
/// title. A decided draft is not listed, and `pending_drafts` lists item drafts alone.
async fn pending_lists_the_scope_with_slot_and_subject<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "pending_lists_the_scope_with_slot_and_subject";
    let by = ana_2(CASE, store).await;
    let ent_2 = head(CASE, store, ids::REQ_ENT_2).await;
    let sto_1 = head(CASE, store, ids::REQ_STO_1).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let drv = ids::AREA_DRV;

    let new = propose(
        CASE,
        store,
        by,
        NewRequirementDraft {
            why: "First line of the why.\nSecond line.".to_owned(),
            ..a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "a new one")
        },
    )
    .await;
    let long_why = "é".repeat(1000);
    let amend = propose(
        CASE,
        store,
        by,
        NewRequirementDraft {
            why: long_why,
            ..an_amend(by, &ent_2, "an amend")
        },
    )
    .await;
    let rejected = propose(CASE, store, by, a_withdraw(by, &sto_1)).await;
    store
        .reject_requirement_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);
    let split = propose(
        CASE,
        store,
        by,
        a_split(by, &plt, &[(drv, "a part"), (drv, "another")]),
    )
    .await;
    let refining = propose(
        CASE,
        store,
        by,
        NewRequirementDraft {
            target_id: Some(ids::REQ_PLT_1),
            ..a_new(by, ids::PROJECT_AGY, drv, "a refinement")
        },
    )
    .await;
    let item_draft = proposed_item_draft(CASE, store, by, "an item draft").await;

    let run = WorkerStore::run(store, by.run)
        .await
        .expect(CASE)
        .expect(CASE);
    let item = WorkerStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(CASE)
        .expect(CASE);
    let slug = |project: ProjectId| async move {
        WorkerStore::project(store, project)
            .await
            .expect(CASE)
            .expect(CASE)
            .slug
    };
    let row = |draft: &StoredRequirementDraft, target_slug: String, place: &str, title: &str| {
        WaitingDraft {
            proposer: WaitingSubject::Item {
                item: item.id,
                item_key: item.key.clone(),
                key_prefix: item.key_prefix.clone(),
                key_number: item.key_number,
            },
            project: item.project_id,
            run_id: by.run,
            run_queued_at: run.queued_at,
            step_id: by.step,
            step_position: 0,
            step_attempt: 1,
            step_fanout_index: 0,
            step_fanned: false,
            phase_name: "implement".to_owned(),
            draft: draft.reference(),
            target_slug,
            kind_prefix: None,
            title: title.to_owned(),
            created_at: draft.created_at,
            subject: DraftSubject::Requirement {
                op: draft.op,
                place: place.to_owned(),
            },
        }
    };
    let cut = "é".repeat(DRAFT_TITLE_MAX / 2);
    let mut expected = vec![
        row(
            &new,
            slug(ids::PROJECT_HTUI).await,
            "ENT",
            "First line of the why.",
        ),
        row(&amend, slug(ids::PROJECT_HTUI).await, "R-ENT-2", &cut),
        row(
            &split,
            slug(ids::PROJECT_SCOPE_PLATFORM).await,
            "W-PLT-1",
            "why a split draft",
        ),
        row(
            &refining,
            slug(ids::PROJECT_AGY).await,
            "W-PLT-1",
            "why a new draft",
        ),
    ];
    WaitingDraft::sort_canonical(&mut expected);
    assert_eq!(
        store
            .pending_requirement_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE),
        expected,
        "{CASE}: the four pending drafts of htui's ANA-2, whatever their project; not the \
         rejected one"
    );
    assert_eq!(
        expected
            .iter()
            .map(|row| row.draft.number)
            .collect::<Vec<_>>(),
        vec![new.number, amend.number, split.number, refining.number],
        "{CASE}: in (created_at, number) order"
    );
    assert!(
        store
            .pending_requirement_drafts(&scope(&[ids::PROJECT_AGY, ids::PROJECT_VULKAN]))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a scope without htui lists none, though drafts target agy"
    );
    let items = store
        .pending_drafts(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(CASE);
    assert_eq!(
        items
            .iter()
            .map(|row| (row.draft.number, row.subject.clone()))
            .collect::<Vec<_>>(),
        vec![(item_draft.number, DraftSubject::Item)],
        "{CASE}: pending_drafts lists the item draft alone"
    );
}

/// D4: the sub-tab's read lists a pending draft under its own project and each part's project, by
/// number, once; a decided draft is not listed.
async fn touching_lists_a_split_in_its_parent_s_and_each_part_s_project<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "touching_lists_a_split_in_its_parent_s_and_each_part_s_project";
    let by = ana_2(CASE, store).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let rnd = area_in(CASE, store, ids::PROJECT_VULKAN, "RND").await;
    let split = propose(
        CASE,
        store,
        by,
        a_split(by, &plt, &[(ids::AREA_DRV, "in agy"), (rnd, "in vulkan")]),
    )
    .await;
    let new = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "in htui"),
    )
    .await;
    let accepted = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_AGY, ids::AREA_DRV, "accepted in agy"),
    )
    .await;
    store
        .accept_requirement_draft(accept_of(&accepted, parts_as_proposed(&accepted)))
        .await
        .expect(CASE);
    let rejected = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_VULKAN, rnd, "rejected in vulkan"),
    )
    .await;
    store
        .reject_requirement_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);

    for (projects, expected) in [
        (vec![ids::PROJECT_SCOPE_PLATFORM], vec![&split]),
        (vec![ids::PROJECT_AGY], vec![&split]),
        (vec![ids::PROJECT_VULKAN], vec![&split]),
        (vec![ids::PROJECT_HTUI], vec![&new]),
        (
            vec![ids::PROJECT_HTUI, ids::PROJECT_AGY, ids::PROJECT_VULKAN],
            vec![&split, &new],
        ),
        (vec![ids::PROJECT_SCOPE_GRAPHICS], vec![]),
        (Vec::new(), vec![]),
    ] {
        assert_eq!(
            store
                .requirement_drafts_touching(&projects)
                .await
                .expect(CASE),
            expected.into_iter().cloned().collect::<Vec<_>>(),
            "{CASE}: the pending drafts touching {projects:?}, by number, once each"
        );
    }
}

/// D3: a requirement draft goes with its project, with its run and with its target (`ON DELETE
/// CASCADE`), and a part goes with its area's project.
async fn drafts_go_with_their_run_and_project<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "drafts_go_with_their_run_and_project";
    let by = ana_2(CASE, store).await;
    let from_agy = proposer(CASE, store, ids::PROJECT_AGY, ids::AGY_FEAT_1, false).await;
    let plt = head(CASE, store, ids::REQ_PLT_1).await;
    let drv_1 = head(CASE, store, ids::REQ_DRV_1).await;

    let kept = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_HTUI, ids::AREA_ENT, "stays"),
    )
    .await;
    let into_agy = propose(
        CASE,
        store,
        by,
        a_new(by, ids::PROJECT_AGY, ids::AREA_DRV, "targets agy"),
    )
    .await;
    let refining_agy = propose(
        CASE,
        store,
        by,
        NewRequirementDraft {
            target_id: Some(drv_1.id),
            ..a_new(
                by,
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "refines an agy requirement",
            )
        },
    )
    .await;
    let split = propose(
        CASE,
        store,
        by,
        a_split(
            by,
            &plt,
            &[
                (ids::AREA_DRV, "an agy part"),
                (ids::AREA_ENT, "an htui part"),
            ],
        ),
    )
    .await;
    let of_agy_run = propose(
        CASE,
        store,
        from_agy,
        a_new(
            from_agy,
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "from an agy run",
        ),
    )
    .await;

    WriteStore::delete_project(store, ids::PROJECT_AGY)
        .await
        .expect(CASE);
    let mut split_left = split.clone();
    split_left.parts.retain(|part| part.position == 1);
    assert_eq!(
        store.run_requirement_drafts(by.run).await.expect(CASE),
        vec![kept, split_left.clone()],
        "{CASE}: the drafts targeting agy or one of its requirements went with it, and the split \
         lost its agy part"
    );
    for gone in [&into_agy, &refining_agy, &of_agy_run] {
        assert_eq!(
            store.requirement_draft(gone.id).await.expect(CASE),
            None,
            "{CASE}: {} is gone",
            gone.reference()
        );
    }
    assert!(
        store
            .run_requirement_drafts(from_agy.run)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the agy run lists none"
    );
    assert_eq!(
        store
            .requirement_drafts_touching(&[ids::PROJECT_SCOPE_PLATFORM])
            .await
            .expect(CASE),
        vec![split_left],
        "{CASE}: the surviving split is listed under its parent's project"
    );
}
