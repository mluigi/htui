//! The coordinator half of the draft conformance suite (MOD-136 M2 T2, T3; S3-S6, S11): the cases
//! every [`DraftStore`] shows for what a coordinator's turn proposes and what reads it, written
//! against the demo fixture and no concrete store, as [`conformance`](super::conformance)'s
//! lists are. `MemStore` runs them in `htui-core`'s `draft_store` tests, `PgStore` in
//! `htui-store`'s.
//!
//! A coordinator's turn is M1's `start_coordinator_run`: an item-less run with one unleased step,
//! so its writes carry `StepFence::Unleased` (a lease is an item run's). A project owns one live
//! turn at a time, so a case that needs two owners uses two projects.

use core::future::Future;

use chrono::Utc;
use uuid::Uuid;

use super::conformance::{Proposer, ana_2, assert_refused, new_draft, proposed, proposer, scope};
use crate::fixtures::ids;
use crate::model::{
    AcceptDraft, AcceptRequirementDraft, AcceptedReconfirm, CITATION_PROPOSAL_RATIONALE_MAX,
    CITATION_PROPOSALS_PER_RUN, COORDINATOR_PHASE, ChatRunSpec, CitationAction, CitationAmend,
    CitationKind, CitationProposalId, CloseOutAccept, CloseOutFollowUps, CoordinatorOwner,
    CoordinatorRunSpec, CoordinatorStart, DocumentId, DraftId, DraftStatus, DraftSubject,
    ItemFilter, ItemId, ItemKindId, LinkEdge, LinkKind, NewCitationProposal, NewDocument, NewItem,
    NewRequirementDraft, NewRequirementDraftPart, NewStatusRequest, NewWorkspace, Priority,
    ProjectId, REQUIREMENT_DRAFTS_PER_RUN, Requirement, RequirementDraftOp, RequirementDraftText,
    RequirementId, RequirementPatch, Resolution, RunId, STATUS_REQUESTS_PER_RUN, Status,
    StatusRequestId, StepId, UserId, WaitingDraft, WaitingSubject, WorkspaceId,
};
use crate::store::draft::{
    citation_not_suspect, citation_proposal_cap_reached, citation_proposal_rationale_refusal,
    citation_proposal_shape, coordinator_amend_needs_an_item, coordinator_target_not_below,
    proposal_for_needs_a_coordinator, requirement_draft_cap_reached, requirement_draft_shape,
    requirement_draft_text_refusal, status_request_cap_reached, status_request_item_closed,
    status_request_reason_refusal, status_request_resolution_needs_closed,
};
use crate::store::traits::{reconfirm_saw_another_version, requirement_withdrawn};
use crate::store::{
    DraftStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore, citation_key,
    draft_needs_an_item_run, follow_up_of_another_item,
};

/// The coordinator draft cases (MOD-136 M2 T2, T3, S11), in run order. A name never changes.
///
/// A list of its own beside [`DRAFT_CASES`](super::conformance::DRAFT_CASES),
/// [`REQUIREMENT_DRAFT_CASES`](super::requirement_conformance::REQUIREMENT_DRAFT_CASES) and
/// [`STATUS_REQUEST_CASES`](super::status_request_conformance::STATUS_REQUEST_CASES), bound to
/// `WriteStore + WorkerStore + DraftStore`. Cases write, so [`run_all_coordinator_drafts`]
/// builds a fresh store per case.
pub const COORDINATOR_DRAFT_CASES: [&str; 20] = [
    "a_coordinator_turn_proposes_a_follow_up_for_an_item_below",
    "a_follow_up_names_an_item_below_its_coordinator",
    "a_coordinator_turn_may_propose_an_untargeted_draft",
    "a_coordinator_turn_proposes_a_resolution_for_an_item_below",
    "close_out_accepts_a_follow_up_proposed_for_the_item",
    "accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for",
    "a_coordinator_requirement_draft_is_new_or_split",
    "deleting_the_item_a_follow_up_is_for_drops_it",
    "a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation",
    "a_citation_proposal_names_a_live_suspect_citation_at_its_head",
    "an_amend_proposal_writes_its_requirement_draft_in_the_same_write",
    "accepting_a_coordinator_amend_decides_it_for_the_item",
    "close_out_settles_the_items_citation_proposals",
    "close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at",
    "coordinator_proposals_reach_no_reader",
    "a_workspace_coordinator_proposes_a_follow_up_for_a_member_projects_item",
    "a_workspace_coordinators_target_is_a_member_or_the_scope_row",
    "a_follow_up_in_a_sibling_project_lands_there_and_links_origin_to_the_item_it_is_for",
    "deleting_a_member_project_drops_the_follow_ups_proposed_for_its_items",
    "a_workspace_coordinators_proposals_reach_no_reader",
];

/// Runs one [`COORDINATOR_DRAFT_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_coordinator_draft_case<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    Box::pin(run_coordinator_draft_case_inline(name, store)).await;
}

async fn run_coordinator_draft_case_inline<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    match name {
        "a_coordinator_turn_proposes_a_follow_up_for_an_item_below" => {
            Box::pin(a_coordinator_turn_proposes_a_follow_up_for_an_item_below(
                store,
            ))
            .await;
        }
        "a_follow_up_names_an_item_below_its_coordinator" => {
            Box::pin(a_follow_up_names_an_item_below_its_coordinator(store)).await;
        }
        "a_coordinator_turn_may_propose_an_untargeted_draft" => {
            Box::pin(a_coordinator_turn_may_propose_an_untargeted_draft(store)).await;
        }
        "a_coordinator_turn_proposes_a_resolution_for_an_item_below" => {
            Box::pin(a_coordinator_turn_proposes_a_resolution_for_an_item_below(
                store,
            ))
            .await;
        }
        "close_out_accepts_a_follow_up_proposed_for_the_item" => {
            Box::pin(close_out_accepts_a_follow_up_proposed_for_the_item(store)).await;
        }
        "accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for" => {
            Box::pin(accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for(store)).await;
        }
        "a_coordinator_requirement_draft_is_new_or_split" => {
            Box::pin(a_coordinator_requirement_draft_is_new_or_split(store)).await;
        }
        "deleting_the_item_a_follow_up_is_for_drops_it" => {
            Box::pin(deleting_the_item_a_follow_up_is_for_drops_it(store)).await;
        }
        "a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation" => {
            Box::pin(a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation(store))
                .await;
        }
        "a_citation_proposal_names_a_live_suspect_citation_at_its_head" => {
            Box::pin(a_citation_proposal_names_a_live_suspect_citation_at_its_head(store)).await;
        }
        "an_amend_proposal_writes_its_requirement_draft_in_the_same_write" => {
            Box::pin(an_amend_proposal_writes_its_requirement_draft_in_the_same_write(store)).await;
        }
        "accepting_a_coordinator_amend_decides_it_for_the_item" => {
            Box::pin(accepting_a_coordinator_amend_decides_it_for_the_item(store)).await;
        }
        "close_out_settles_the_items_citation_proposals" => {
            Box::pin(close_out_settles_the_items_citation_proposals(store)).await;
        }
        "close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at" => {
            Box::pin(close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at(store)).await;
        }
        "coordinator_proposals_reach_no_reader" => {
            Box::pin(coordinator_proposals_reach_no_reader(store)).await;
        }
        "a_workspace_coordinator_proposes_a_follow_up_for_a_member_projects_item" => {
            Box::pin(
                a_workspace_coordinator_proposes_a_follow_up_for_a_member_projects_item(store),
            )
            .await;
        }
        "a_workspace_coordinators_target_is_a_member_or_the_scope_row" => {
            Box::pin(a_workspace_coordinators_target_is_a_member_or_the_scope_row(store)).await;
        }
        "a_follow_up_in_a_sibling_project_lands_there_and_links_origin_to_the_item_it_is_for" => {
            Box::pin(
                a_follow_up_in_a_sibling_project_lands_there_and_links_origin_to_the_item_it_is_for(
                    store,
                ),
            )
            .await;
        }
        "deleting_a_member_project_drops_the_follow_ups_proposed_for_its_items" => {
            Box::pin(deleting_a_member_project_drops_the_follow_ups_proposed_for_its_items(store))
                .await;
        }
        "a_workspace_coordinators_proposals_reach_no_reader" => {
            Box::pin(a_workspace_coordinators_proposals_reach_no_reader(store)).await;
        }
        other => panic!(
            "unknown coordinator draft case `{other}`; COORDINATOR_DRAFT_CASES and \
             run_coordinator_draft_case disagree"
        ),
    }
}

/// Runs every case in [`COORDINATOR_DRAFT_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_coordinator_drafts<S, F, Fut>(make: F)
where
    S: WriteStore + WorkerStore + DraftStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in COORDINATOR_DRAFT_CASES {
        let store = make().await;
        run_coordinator_draft_case(name, &store).await;
    }
}

// ------------------------------------------------------------------------------------------
// Fixture
// ------------------------------------------------------------------------------------------

/// A coordinator turn of `owner`, started as M1's host starts one, and its one step.
async fn turn<S>(case: &str, store: &S, owner: CoordinatorOwner) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let spec = CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    assert_eq!(
        WriteStore::start_coordinator_run(store, &spec)
            .await
            .expect(case),
        CoordinatorStart::Started,
        "{case}: {owner:?} starts its turn"
    );
    Proposer {
        run: spec.run_id,
        step: spec.step_id,
        fence: StepFence::Unleased,
    }
}

/// The workspace `platform`'s coordinator: its owner, the scope row `@platform` with `htui` and
/// `agy` below it (`vulkan-tutorials` is in the other workspace).
const PLATFORM: CoordinatorOwner = CoordinatorOwner::Workspace {
    workspace: ids::WORKSPACE_PLATFORM,
    scope_row: ids::PROJECT_SCOPE_PLATFORM,
};

/// A turn of `platform`'s coordinator.
async fn platform_turn<S>(case: &str, store: &S) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    turn(case, store, PLATFORM).await
}

/// The turn of `htui`'s own coordinator.
async fn htui_turn<S>(case: &str, store: &S) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    turn(case, store, CoordinatorOwner::Project(ids::PROJECT_HTUI)).await
}

/// A chat run of `htui` and its step: a run with no item that is no coordinator's.
async fn chat_turn<S>(case: &str, store: &S) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    WriteStore::start_chat_run(store, &chat).await.expect(case);
    Proposer {
        run: chat.run_id,
        step: chat.step_id,
        fence: StepFence::Unleased,
    }
}

/// A status request from `step`.
fn new_request(
    step: StepId,
    requested_status: Status,
    resolution: Option<Resolution>,
    reason: &str,
) -> NewStatusRequest {
    NewStatusRequest {
        id: StatusRequestId::new(),
        requested_status,
        resolution,
        reason: reason.to_owned(),
        step,
    }
}

/// The item a person accepts: `title` in `project` of `kind`, by the fixture user.
fn new_item(project: ProjectId, kind: ItemKindId, title: &str) -> NewItem {
    NewItem {
        id: ItemId::new(),
        project_id: project,
        kind_id: kind,
        title: title.to_owned(),
        body: format!("edited {title}"),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// `ANA-1`'s close-out as its checklist proposes it, closing it `done` and re-confirming its
/// suspect `addresses` citation of ENT-1.
async fn ana_1_accept<S>(case: &str, store: &S) -> CloseOutAccept
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let list = WorkerStore::close_out_checklist(store, ids::HTUI_ANA_1)
        .await
        .expect(case);
    let seen = list
        .suspect
        .iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_1 && row.kind == CitationKind::Addresses)
        .unwrap_or_else(|| panic!("{case}: ANA-1's checklist shows ENT-1 suspect"))
        .requirement
        .version;
    CloseOutAccept {
        resolution: Resolution::Done,
        names: None,
        reconfirm: vec![AcceptedReconfirm {
            requirement: ids::REQ_ENT_1,
            kind: CitationKind::Addresses,
            version: seen,
        }],
    }
}

/// A `summary` document of `ANA-1` by the fixture user.
fn ana_1_summary() -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: ids::HTUI_ANA_1,
        kind: "summary".to_owned(),
        title: "summary of ANA-1".to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    }
}

/// The fixture user's follow-ups from the fixture box, each draft minted as the paired id.
fn follow_ups(accepted: impl IntoIterator<Item = (DraftId, ItemId)>) -> CloseOutFollowUps {
    CloseOutFollowUps {
        accepted: accepted.into_iter().collect(),
        decided_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// Closes `ANA-1` as its checklist proposes, so it is a closed item.
async fn close_ana_1<S>(case: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let accept = ana_1_accept(case, store).await;
    WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, ana_1_summary(), &[])
        .await
        .expect(case);
}

/// The key of `item`.
async fn key_of<S>(case: &str, store: &S, item: ItemId) -> String
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::item(store, item)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: item `{item}` exists"))
        .key
}

/// The slug of `project`.
async fn slug_of<S>(case: &str, store: &S, project: ProjectId) -> String
where
    S: WriteStore + WorkerStore + DraftStore,
{
    ReadStore::project(store, project)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: project `{project}` exists"))
        .slug
}

/// The waiting rows of `run` over a scope of exactly `projects`.
async fn waiting_of<S>(
    case: &str,
    store: &S,
    projects: &[ProjectId],
    run: RunId,
) -> Vec<WaitingDraft>
where
    S: WriteStore + WorkerStore + DraftStore,
{
    store
        .pending_drafts(&scope(projects))
        .await
        .expect(case)
        .into_iter()
        .filter(|row| row.run_id == run)
        .collect()
}

/// Asserts `result` is `NotFound item` for `item`.
fn assert_no_such_item<T: core::fmt::Debug>(
    case: &str,
    result: crate::store::Result<T>,
    item: ItemId,
    what: &str,
) {
    assert!(
        matches!(
            &result,
            Err(StoreError::NotFound { entity: "item", id }) if *id == item.to_string()
        ),
        "{case}: {what} is NotFound item, got {result:?}"
    );
}

/// Asserts `result` is `Fenced` on `step`.
fn assert_fenced<T: core::fmt::Debug>(
    case: &str,
    result: crate::store::Result<T>,
    step: StepId,
    what: &str,
) {
    assert!(
        matches!(&result, Err(StoreError::Fenced { step: fenced }) if *fenced == step),
        "{case}: {what} is Fenced, got {result:?}"
    );
}

// ------------------------------------------------------------------------------------------
// Cases
// ------------------------------------------------------------------------------------------

/// S3, S6: a coordinator's turn proposes a follow-up for an item below it: the draft is pending,
/// in the turn's drafts, in that item's follow-ups and no other's; the waiting list shows it with
/// the coordinator as proposer, a scope row's turn under the scope row.
async fn a_coordinator_turn_proposes_a_follow_up_for_an_item_below<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_coordinator_turn_proposes_a_follow_up_for_an_item_below";
    let by = htui_turn(CASE, store).await;
    let draft = store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "a follow-up"),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    assert_eq!(
        (
            draft.status,
            draft.run_id,
            draft.step_id,
            draft.item_id,
            draft.project_id,
            draft.kind_id,
            draft.title.as_str()
        ),
        (
            DraftStatus::Pending,
            by.run,
            Some(by.step),
            None,
            ids::PROJECT_HTUI,
            Some(ids::KIND_HTUI_FEAT),
            "a follow-up"
        ),
        "{CASE}: a pending draft of the turn's step, minting nothing yet"
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![draft.clone()],
        "{CASE}: the turn's drafts hold it"
    );
    assert_eq!(
        store.draft(draft.id).await.expect(CASE),
        Some(draft.clone()),
        "{CASE}: it is stored"
    );
    assert_eq!(
        store.follow_ups_for(ids::HTUI_ANA_2).await.expect(CASE),
        vec![draft.clone()],
        "{CASE}: ANA-2's follow-ups hold it"
    );
    for other in [ids::HTUI_ANA_1, ids::HTUI_FEAT_2, ids::AGY_ANA_1] {
        assert!(
            store.follow_ups_for(other).await.expect(CASE).is_empty(),
            "{CASE}: {other} has no follow-up"
        );
    }

    let slug = slug_of(CASE, store, ids::PROJECT_HTUI).await;
    let rows = waiting_of(CASE, store, &[ids::PROJECT_HTUI], by.run).await;
    assert_eq!(rows.len(), 1, "{CASE}: the waiting list shows the draft");
    let row = &rows[0];
    assert_eq!(
        (
            &row.proposer,
            row.project,
            row.step_id,
            row.draft,
            row.target_slug.as_str(),
            row.kind_prefix.as_deref(),
            row.title.as_str(),
            &row.subject
        ),
        (
            &WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
            ids::PROJECT_HTUI,
            by.step,
            draft.reference(),
            slug.as_str(),
            Some("FEAT"),
            "a follow-up",
            &DraftSubject::Item
        ),
        "{CASE}: listed under the project's coordinator"
    );
    assert_eq!(
        (
            row.step_position,
            row.step_attempt,
            row.step_fanout_index,
            row.step_fanned,
            row.phase_name.as_str()
        ),
        (0, 1, 0, false, COORDINATOR_PHASE),
        "{CASE}: the turn's one step is the row's slot"
    );
    assert!(
        waiting_of(CASE, store, &[ids::PROJECT_AGY], by.run)
            .await
            .is_empty(),
        "{CASE}: a scope of another project does not list it"
    );

    // A scope row's turn lists under the scope row, as the workspace's coordinator.
    let workspace = WriteStore::create_workspace(
        store,
        NewWorkspace {
            id: WorkspaceId::new(),
            slug: "coordfollow".to_owned(),
            name: "COORDFOLLOW".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        },
    )
    .await
    .expect(CASE)
    .id;
    let scope_row = ReadStore::scope_project(store, workspace)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the workspace has a scope row"));
    let owner = CoordinatorOwner::Workspace {
        workspace,
        scope_row,
    };
    let scoped = turn(CASE, store, owner).await;
    let loose = proposed(CASE, store, scoped, "the workspace's own proposal").await;
    let rows = waiting_of(CASE, store, &[scope_row], scoped.run).await;
    assert_eq!(
        rows.iter()
            .map(|row| (&row.proposer, row.project, row.draft))
            .collect::<Vec<_>>(),
        vec![(
            &WaitingSubject::Coordinator(owner),
            scope_row,
            loose.reference()
        )],
        "{CASE}: a scope row's turn lists as the workspace's coordinator, under the scope row"
    );
    assert!(
        waiting_of(CASE, store, &[ids::PROJECT_HTUI], scoped.run)
            .await
            .is_empty(),
        "{CASE}: and not under htui, which it does not run in"
    );
}

/// S4: a follow-up names an item below its coordinator: another project's item, an unknown one,
/// a closed one, an item run's step, a chat run's step and a wrong fence are each refused, in
/// that order of check, and nothing is written.
async fn a_follow_up_names_an_item_below_its_coordinator<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_follow_up_names_an_item_below_its_coordinator";
    let by = htui_turn(CASE, store).await;
    let item_run = ana_2(CASE, store).await;
    let chat = chat_turn(CASE, store).await;
    let slug = slug_of(CASE, store, ids::PROJECT_HTUI).await;
    let agy_key = key_of(CASE, store, ids::AGY_ANA_1).await;
    let draft = |from: Proposer| new_draft(from, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "refused");

    assert_refused(
        CASE,
        store
            .propose_follow_up(by.fence, draft(by), ids::AGY_ANA_1)
            .await,
        &coordinator_target_not_below(&agy_key, &slug),
        "an item of another project",
    );
    let unknown = ItemId::new();
    assert_no_such_item(
        CASE,
        store.propose_follow_up(by.fence, draft(by), unknown).await,
        unknown,
        "an unknown item",
    );
    assert_refused(
        CASE,
        store
            .propose_follow_up(item_run.fence, draft(item_run), ids::HTUI_ANA_2)
            .await,
        &proposal_for_needs_a_coordinator(),
        "an item run's step",
    );
    assert_refused(
        CASE,
        store
            .propose_follow_up(chat.fence, draft(chat), ids::HTUI_ANA_2)
            .await,
        &proposal_for_needs_a_coordinator(),
        "a chat run's step",
    );
    assert_fenced(
        CASE,
        store
            .propose_follow_up(StepFence::Lease(Uuid::now_v7()), draft(by), ids::HTUI_ANA_2)
            .await,
        by.step,
        "a lease on a turn that holds none",
    );
    let stray = Proposer {
        step: StepId::new(),
        ..by
    };
    assert!(
        matches!(
            store
                .propose_follow_up(by.fence, draft(stray), ids::HTUI_ANA_2)
                .await,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound run_step"
    );
    close_ana_1(CASE, store).await;
    assert_refused(
        CASE,
        store
            .propose_follow_up(by.fence, draft(by), ids::HTUI_ANA_1)
            .await,
        &status_request_item_closed("ANA-1"),
        "a closed item",
    );
    for run in [by.run, item_run.run, chat.run] {
        assert!(
            store.run_drafts(run).await.expect(CASE).is_empty(),
            "{CASE}: no refused proposal wrote a draft"
        );
    }
    for item in [ids::HTUI_ANA_1, ids::HTUI_ANA_2, ids::AGY_ANA_1] {
        assert!(
            store.follow_ups_for(item).await.expect(CASE).is_empty(),
            "{CASE}: {item} has no follow-up"
        );
    }

    let written = store
        .propose_follow_up(by.fence, draft(by), ids::HTUI_ANA_2)
        .await
        .expect(CASE);
    assert_eq!(
        written.number, 1,
        "{CASE}: a refusal took no number: the first draft written is draft:1"
    );
}

/// S4: a coordinator's turn may propose an item draft naming no target: it writes, lists with
/// the coordinator as proposer, and is in no item's follow-ups; a chat run still may not.
async fn a_coordinator_turn_may_propose_an_untargeted_draft<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_coordinator_turn_may_propose_an_untargeted_draft";
    let by = htui_turn(CASE, store).await;
    let chat = chat_turn(CASE, store).await;
    let draft = proposed(CASE, store, by, "an untargeted draft").await;
    assert_eq!(
        (draft.status, draft.run_id, draft.step_id, draft.item_id),
        (DraftStatus::Pending, by.run, Some(by.step), None),
        "{CASE}: a pending draft of the turn's step"
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![draft.clone()],
        "{CASE}: the turn's drafts hold it"
    );
    let rows = waiting_of(CASE, store, &[ids::PROJECT_HTUI], by.run).await;
    assert_eq!(
        rows.iter()
            .map(|row| (&row.proposer, row.draft))
            .collect::<Vec<_>>(),
        vec![(
            &WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
            draft.reference()
        )],
        "{CASE}: the waiting list shows it under the coordinator"
    );
    let items = WorkerStore::items(
        store,
        &scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]),
        &ItemFilter::default(),
    )
    .await
    .expect(CASE);
    assert!(!items.is_empty(), "{CASE}: the demo has items to look in");
    for item in items {
        assert!(
            store.follow_ups_for(item.id).await.expect(CASE).is_empty(),
            "{CASE}: {} has no follow-up: the draft is for no item",
            item.key
        );
    }

    assert_refused(
        CASE,
        store
            .propose_draft(
                chat.fence,
                new_draft(chat, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "a chat's"),
            )
            .await,
        &draft_needs_an_item_run(),
        "a chat run's step",
    );
    assert!(
        store.run_drafts(chat.run).await.expect(CASE).is_empty(),
        "{CASE}: the refusal wrote nothing"
    );
}

/// S4: a coordinator's turn proposes a resolution for an item below it: the request is the
/// target's, is listed as the target's, and the same refusals as a follow-up's apply, then a
/// status request's own.
async fn a_coordinator_turn_proposes_a_resolution_for_an_item_below<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_coordinator_turn_proposes_a_resolution_for_an_item_below";
    let by = htui_turn(CASE, store).await;
    let item_run = ana_2(CASE, store).await;
    let chat = chat_turn(CASE, store).await;
    let slug = slug_of(CASE, store, ids::PROJECT_HTUI).await;
    let agy_key = key_of(CASE, store, ids::AGY_ANA_1).await;
    let request =
        |from: Proposer| new_request(from.step, Status::Closed, Some(Resolution::Done), "ready");

    let written = store
        .propose_resolution(by.fence, request(by), ids::HTUI_ANA_2)
        .await
        .expect(CASE);
    assert_eq!(
        (
            written.item_id,
            written.run_id,
            written.step_id,
            written.requested_status,
            written.resolution,
            written.status,
            written.reason.as_str()
        ),
        (
            ids::HTUI_ANA_2,
            by.run,
            Some(by.step),
            Status::Closed,
            Some(Resolution::Done),
            DraftStatus::Pending,
            "ready"
        ),
        "{CASE}: a pending request on the target item, of the turn's step"
    );
    assert_eq!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_2)
            .await
            .expect(CASE),
        vec![written.clone()],
        "{CASE}: the target's pending requests hold it"
    );
    assert!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: another item's hold none"
    );
    assert_eq!(
        store.run_status_requests(by.run).await.expect(CASE),
        vec![written.clone()],
        "{CASE}: the turn's requests hold it"
    );
    let waiting: Vec<_> = store
        .pending_status_requests(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(CASE)
        .into_iter()
        .filter(|row| row.run_id == by.run)
        .map(|row| (row.request, row.item, row.item_key))
        .collect();
    assert_eq!(
        waiting,
        vec![(written.id, ids::HTUI_ANA_2, "ANA-2".to_owned())],
        "{CASE}: the waiting list shows it on the target item"
    );

    assert_refused(
        CASE,
        store
            .propose_resolution(by.fence, request(by), ids::AGY_ANA_1)
            .await,
        &coordinator_target_not_below(&agy_key, &slug),
        "an item of another project",
    );
    let unknown = ItemId::new();
    assert_no_such_item(
        CASE,
        store
            .propose_resolution(by.fence, request(by), unknown)
            .await,
        unknown,
        "an unknown item",
    );
    assert_refused(
        CASE,
        store
            .propose_resolution(item_run.fence, request(item_run), ids::HTUI_ANA_2)
            .await,
        &proposal_for_needs_a_coordinator(),
        "an item run's step",
    );
    assert_refused(
        CASE,
        store
            .propose_resolution(chat.fence, request(chat), ids::HTUI_ANA_2)
            .await,
        &proposal_for_needs_a_coordinator(),
        "a chat run's step",
    );
    assert_fenced(
        CASE,
        store
            .propose_resolution(
                StepFence::Lease(Uuid::now_v7()),
                request(by),
                ids::HTUI_ANA_2,
            )
            .await,
        by.step,
        "a lease on a turn that holds none",
    );
    assert_refused(
        CASE,
        store
            .propose_resolution(
                by.fence,
                new_request(by.step, Status::Open, Some(Resolution::Done), "reopen"),
                ids::HTUI_ANA_2,
            )
            .await,
        &status_request_resolution_needs_closed(),
        "a resolution with open",
    );
    assert_refused(
        CASE,
        store
            .propose_resolution(
                by.fence,
                new_request(by.step, Status::Closed, None, "   "),
                ids::HTUI_ANA_2,
            )
            .await,
        &status_request_reason_refusal("   ").expect(CASE),
        "a blank reason",
    );
    close_ana_1(CASE, store).await;
    assert_refused(
        CASE,
        store
            .propose_resolution(by.fence, request(by), ids::HTUI_ANA_1)
            .await,
        &status_request_item_closed("ANA-1"),
        "a closed item",
    );
    assert_eq!(
        store.run_status_requests(by.run).await.expect(CASE),
        vec![written.clone()],
        "{CASE}: no refusal wrote a request"
    );
    for run in [item_run.run, chat.run] {
        assert!(
            store.run_status_requests(run).await.expect(CASE).is_empty(),
            "{CASE}: a refused run wrote no request"
        );
    }

    for at in 1..STATUS_REQUESTS_PER_RUN {
        store
            .propose_resolution(by.fence, request(by), ids::HTUI_ANA_2)
            .await
            .unwrap_or_else(|err| panic!("{CASE}: request {at} of the cap: {err}"));
    }
    assert_refused(
        CASE,
        store
            .propose_resolution(by.fence, request(by), ids::HTUI_ANA_2)
            .await,
        &status_request_cap_reached(),
        "the request past the run's cap",
    );
}

/// S5: the close-out of the item a follow-up is for accepts it: minted, marked and linked to the
/// closing item; a follow-up for another item is refused, writing nothing; a resolution is
/// settled `accepted` when it matches the close, `rejected` else.
async fn close_out_accepts_a_follow_up_proposed_for_the_item<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "close_out_accepts_a_follow_up_proposed_for_the_item";
    let by = htui_turn(CASE, store).await;
    let mine = store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "for ANA-1"),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    let theirs = store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "for ANA-2"),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    let exact = store
        .propose_resolution(
            by.fence,
            new_request(by.step, Status::Closed, Some(Resolution::Done), "done"),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    let mismatch = store
        .propose_resolution(
            by.fence,
            new_request(
                by.step,
                Status::Closed,
                Some(Resolution::Concluded),
                "concluded",
            ),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    let accept = ana_1_accept(CASE, store).await;

    assert_refused(
        CASE,
        store
            .close_out_with_follow_ups(
                ids::HTUI_ANA_1,
                &accept,
                &follow_ups([(theirs.id, ItemId::new())]),
                ana_1_summary(),
                &[],
            )
            .await,
        &follow_up_of_another_item(theirs.reference(), ids::HTUI_ANA_1),
        "a follow-up for another item",
    );
    assert_eq!(
        WorkerStore::item(store, ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .map(|item| item.status),
        Some(Status::Open),
        "{CASE}: the refusal left ANA-1 open"
    );
    for draft in [&mine, &theirs] {
        assert_eq!(
            store.draft(draft.id).await.expect(CASE).as_ref(),
            Some(draft),
            "{CASE}: the refusal left {} pending",
            draft.reference()
        );
    }
    assert_eq!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .len(),
        2,
        "{CASE}: and settled no request"
    );

    let new_id = ItemId::new();
    let written = store
        .close_out_with_follow_ups(
            ids::HTUI_ANA_1,
            &accept,
            &follow_ups([(mine.id, new_id)]),
            ana_1_summary(),
            &[],
        )
        .await
        .expect(CASE);
    assert_eq!(
        written.follow_ups.len(),
        1,
        "{CASE}: one follow-up was accepted"
    );
    let accepted = &written.follow_ups[0];
    assert_eq!(
        (
            accepted.item.id,
            accepted.item.title.as_str(),
            accepted.item.project_id,
            accepted.draft.status,
            accepted.draft.item_id,
            accepted.draft.decided_by
        ),
        (
            new_id,
            "for ANA-1",
            ids::PROJECT_HTUI,
            DraftStatus::Accepted,
            Some(new_id),
            Some(ids::USER)
        ),
        "{CASE}: minted as proposed, the draft marked"
    );
    let origin = accepted.origin.as_ref().expect(CASE);
    assert_eq!(
        (
            origin.from_item_id,
            origin.to_item_id,
            origin.kind,
            origin.proposed_by_step_id,
            origin.deleted_at
        ),
        (new_id, ids::HTUI_ANA_1, LinkKind::Origin, None, None),
        "{CASE}: new --origin--> ANA-1, a person's live link"
    );
    assert_eq!(
        WorkerStore::item(store, ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .map(|item| item.status),
        Some(Status::Closed),
        "{CASE}: ANA-1 is closed"
    );
    assert!(
        store
            .follow_ups_for(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an accepted follow-up is no longer pending"
    );
    assert_eq!(
        store.follow_ups_for(ids::HTUI_ANA_2).await.expect(CASE),
        vec![theirs.clone()],
        "{CASE}: ANA-2's follow-up is untouched"
    );

    let read = async |id: StatusRequestId| {
        store
            .status_request(id)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: request `{id}` is stored"))
    };
    let exact = read(exact.id).await;
    assert_eq!(
        (exact.status, exact.decided_by, exact.decision_reason),
        (DraftStatus::Accepted, Some(ids::USER), None),
        "{CASE}: the resolution that matches the close is accepted"
    );
    let mismatch = read(mismatch.id).await;
    assert_eq!(
        (
            mismatch.status,
            mismatch.decided_by,
            mismatch.decision_reason.as_deref()
        ),
        (
            DraftStatus::Rejected,
            Some(ids::USER),
            Some("item closed as done")
        ),
        "{CASE}: the one that does not is rejected"
    );
}

/// S5: accepting a coordinator's follow-up links the minted item `--origin-->` the item it is
/// for, as an item run's links to the item that proposed; an untargeted draft links none.
async fn accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for";
    let by = htui_turn(CASE, store).await;
    let targeted = store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "for ANA-2"),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    let loose = proposed(CASE, store, by, "for no item").await;

    let accepted = store
        .accept_draft(AcceptDraft {
            draft: targeted.id,
            item: new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "as edited"),
        })
        .await
        .expect(CASE);
    assert_eq!(
        (accepted.draft.status, accepted.draft.item_id),
        (DraftStatus::Accepted, Some(accepted.item.id)),
        "{CASE}: the draft is accepted with the item it minted"
    );
    let origin = accepted.origin.as_ref().expect(CASE);
    assert_eq!(
        (
            origin.from_item_id,
            origin.to_item_id,
            origin.kind,
            origin.proposed_by_step_id,
            origin.deleted_at
        ),
        (
            accepted.item.id,
            ids::HTUI_ANA_2,
            LinkKind::Origin,
            None,
            None
        ),
        "{CASE}: new --origin--> ANA-2, the item it was for"
    );
    assert!(
        WorkerStore::links(store, accepted.item.id, 1)
            .await
            .expect(CASE)
            .edges
            .contains(&LinkEdge {
                from_item_id: accepted.item.id,
                to_item_id: ids::HTUI_ANA_2,
                kind: LinkKind::Origin,
            }),
        "{CASE}: links lists the origin edge"
    );
    assert!(
        store
            .follow_ups_for(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an accepted follow-up is no longer pending"
    );

    let accepted = store
        .accept_draft(AcceptDraft {
            draft: loose.id,
            item: new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "no origin"),
        })
        .await
        .expect(CASE);
    assert!(
        accepted.origin.is_none(),
        "{CASE}: an untargeted draft links none"
    );
    assert!(
        WorkerStore::links(store, accepted.item.id, 1)
            .await
            .expect(CASE)
            .edges
            .iter()
            .all(|edge| !(edge.from_item_id == accepted.item.id && edge.kind == LinkKind::Origin)),
        "{CASE}: and no origin edge leaves the item"
    );
}

/// S4: a coordinator's turn proposes a requirement draft of op `new` or `split`, which lists with
/// the coordinator as proposer; its `amend` or `withdraw` is refused, writing nothing.
async fn a_coordinator_requirement_draft_is_new_or_split<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_coordinator_requirement_draft_is_new_or_split";
    let by = htui_turn(CASE, store).await;
    let chat = chat_turn(CASE, store).await;
    let target = WorkerStore::requirement(store, ids::REQ_ENT_1)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: R-ENT-1 exists"));
    let bare = |op: RequirementDraftOp| NewRequirementDraft {
        id: DraftId::new(),
        op,
        project_id: ids::PROJECT_HTUI,
        target_id: None,
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why: format!("why a coordinator's {op}"),
        parts: Vec::new(),
        step: by.step,
    };
    let part = |body: &str| NewRequirementDraftPart {
        area_id: ids::AREA_ENT,
        body: body.to_owned(),
        rationale: format!("because {body}"),
        priority: Priority::Must,
    };

    let new = NewRequirementDraft {
        parts: vec![part("Every key is unique.")],
        ..bare(RequirementDraftOp::New)
    };
    let written = store
        .propose_requirement_draft(by.fence, new.clone())
        .await
        .expect(CASE);
    assert_eq!(
        (
            written.id,
            written.op,
            written.status,
            written.run_id,
            written.step_id
        ),
        (
            new.id,
            RequirementDraftOp::New,
            DraftStatus::Pending,
            by.run,
            Some(by.step)
        ),
        "{CASE}: a pending new of the turn's step"
    );
    let split = NewRequirementDraft {
        target_id: Some(target.id),
        parts: vec![part("The first half."), part("The second half.")],
        ..bare(RequirementDraftOp::Split)
    };
    let split = store
        .propose_requirement_draft(by.fence, split)
        .await
        .expect(CASE);
    assert_eq!(
        store.run_requirement_drafts(by.run).await.expect(CASE),
        vec![written.clone(), split.clone()],
        "{CASE}: the turn's requirement drafts hold both"
    );
    let rows: Vec<_> = store
        .pending_requirement_drafts(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(CASE)
        .into_iter()
        .filter(|row| row.run_id == by.run)
        .collect();
    assert_eq!(
        rows.iter()
            .map(|row| (&row.proposer, row.draft))
            .collect::<Vec<_>>(),
        vec![
            (
                &WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
                written.reference()
            ),
            (
                &WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
                split.reference()
            ),
        ],
        "{CASE}: the waiting list shows both under the coordinator"
    );
    assert!(
        rows.iter()
            .all(|row| matches!(row.subject, DraftSubject::Requirement { .. })),
        "{CASE}: as requirement drafts"
    );

    let amend = NewRequirementDraft {
        target_id: Some(target.id),
        base_version: Some(target.version),
        body: Some("A different body.".to_owned()),
        ..bare(RequirementDraftOp::Amend)
    };
    assert_refused(
        CASE,
        store.propose_requirement_draft(by.fence, amend).await,
        &coordinator_amend_needs_an_item(),
        "an amend",
    );
    let withdraw = NewRequirementDraft {
        target_id: Some(target.id),
        base_version: Some(target.version),
        ..bare(RequirementDraftOp::Withdraw)
    };
    assert_refused(
        CASE,
        store.propose_requirement_draft(by.fence, withdraw).await,
        &coordinator_amend_needs_an_item(),
        "a withdraw",
    );
    assert_eq!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .len(),
        2,
        "{CASE}: the refusals wrote nothing"
    );

    let chat_new = NewRequirementDraft {
        step: chat.step,
        parts: vec![part("A chat's.")],
        ..bare(RequirementDraftOp::New)
    };
    assert_refused(
        CASE,
        store.propose_requirement_draft(chat.fence, chat_new).await,
        &draft_needs_an_item_run(),
        "a chat run's step",
    );
}

/// S3: a follow-up goes with the item it is for (Pg: `item_draft.for_item_id ... ON DELETE
/// CASCADE`; here the project holding the item goes, and with it the turn and the draft).
async fn deleting_the_item_a_follow_up_is_for_drops_it<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "deleting_the_item_a_follow_up_is_for_drops_it";
    let by = htui_turn(CASE, store).await;
    let kept = store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "for ANA-2"),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    assert_eq!(
        store.follow_ups_for(ids::HTUI_ANA_2).await.expect(CASE),
        vec![kept.clone()],
        "{CASE}: the follow-up is pending before the delete"
    );
    WriteStore::delete_project(store, ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    assert!(
        store
            .follow_ups_for(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the deleted item has no follow-up"
    );
    assert_eq!(
        store.draft(kept.id).await.expect(CASE),
        None,
        "{CASE}: the draft went with it"
    );
    assert!(
        store.run_drafts(by.run).await.expect(CASE).is_empty(),
        "{CASE}: the turn lists none"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-136 M2 T3: citation proposals (S3-S5, D6)
// ------------------------------------------------------------------------------------------

/// The requirement `id` as it stands.
async fn head_of<S>(case: &str, store: &S, id: RequirementId) -> Requirement
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::requirement(store, id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: requirement `{id}` exists"))
}

/// A proposal to re-confirm `item`'s `kind` citation of `requirement`, as its proposer read the
/// head.
fn reconfirm_of(
    by: Proposer,
    item: ItemId,
    requirement: &Requirement,
    kind: CitationKind,
    rationale: &str,
) -> NewCitationProposal {
    NewCitationProposal {
        id: CitationProposalId::new(),
        item,
        requirement: requirement.id,
        kind,
        version_seen: requirement.version,
        action: CitationAction::Reconfirm,
        amend: None,
        rationale: rationale.to_owned(),
        step: by.step,
    }
}

/// A proposal to amend `requirement` to `body`, for `item`'s `kind` citation of it.
fn amend_of(
    by: Proposer,
    item: ItemId,
    requirement: &Requirement,
    kind: CitationKind,
    body: &str,
) -> NewCitationProposal {
    NewCitationProposal {
        action: CitationAction::Amend,
        amend: Some((
            DraftId::new(),
            CitationAmend {
                body: Some(body.to_owned()),
                rationale: Some(format!("because {body}")),
                priority: None,
            },
        )),
        ..reconfirm_of(by, item, requirement, kind, "the requirement should change")
    }
}

/// Asserts `result` is `NotFound item_requirement` for the citation of `item`.
fn assert_no_citation<T: core::fmt::Debug>(
    case: &str,
    result: crate::store::Result<T>,
    cited: (ItemId, RequirementId, CitationKind),
    what: &str,
) {
    let (item, requirement, kind) = cited;
    assert!(
        matches!(
            &result,
            Err(StoreError::NotFound { entity: "item_requirement", id })
                if *id == citation_key(item, requirement, kind)
        ),
        "{case}: {what} is NotFound item_requirement, got {result:?}"
    );
}

/// A requirement draft of op `new` from `by`, to fill a run's cap.
fn a_new_requirement(by: Proposer, body: &str) -> NewRequirementDraft {
    NewRequirementDraft {
        id: DraftId::new(),
        op: RequirementDraftOp::New,
        project_id: ids::PROJECT_HTUI,
        target_id: None,
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why: format!("why {body}"),
        parts: vec![NewRequirementDraftPart {
            area_id: ids::AREA_ENT,
            body: body.to_owned(),
            rationale: format!("because {body}"),
            priority: Priority::Must,
        }],
        step: by.step,
    }
}

/// S3, S4: a coordinator's turn proposes to re-confirm a suspect citation of an item below it: the
/// proposal is pending and names the turn, the item's proposals list it and no other item's does,
/// and nothing else moves: no draft, no waiting row, the citation still stamped and suspect.
async fn a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation";
    let by = htui_turn(CASE, store).await;
    let ent_1 = head_of(CASE, store, ids::REQ_ENT_1).await;
    let new = reconfirm_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "  the citation still holds  ",
    );

    let written = store
        .propose_citation(by.fence, new.clone())
        .await
        .expect(CASE);
    assert_eq!(
        (
            written.id,
            written.item_id,
            written.requirement_id,
            written.kind,
            written.version_seen,
            written.action
        ),
        (
            new.id,
            ids::HTUI_ANA_1,
            ids::REQ_ENT_1,
            CitationKind::Addresses,
            ent_1.version,
            CitationAction::Reconfirm
        ),
        "{CASE}: the proposal names the citation as it was read"
    );
    assert_eq!(
        (
            written.requirement_draft,
            written.rationale.as_str(),
            written.run_id,
            written.step_id,
            written.status,
            written.decided_by,
            written.decided_at
        ),
        (
            None,
            "the citation still holds",
            by.run,
            Some(by.step),
            DraftStatus::Pending,
            None,
            None
        ),
        "{CASE}: a pending re-confirm of the turn's step, with no draft and its rationale trimmed"
    );
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE),
        vec![written.clone()],
        "{CASE}: the item's proposals list it"
    );
    assert!(
        store
            .item_citation_proposals(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: another item's list does not"
    );

    assert!(
        store
            .run_requirement_drafts(by.run)
            .await
            .expect(CASE)
            .is_empty()
            && store.run_drafts(by.run).await.expect(CASE).is_empty()
            && store
                .run_status_requests(by.run)
                .await
                .expect(CASE)
                .is_empty(),
        "{CASE}: a re-confirm writes no draft and no status request"
    );
    let waiting = scope(&[ids::PROJECT_HTUI]);
    assert!(
        store
            .pending_requirement_drafts(&waiting)
            .await
            .expect(CASE)
            .iter()
            .chain(store.pending_drafts(&waiting).await.expect(CASE).iter())
            .all(|row| row.run_id != by.run)
            && store
                .pending_status_requests(&waiting)
                .await
                .expect(CASE)
                .iter()
                .all(|row| row.run_id != by.run),
        "{CASE}: a proposal is never a waiting row (D6: the checklist only)"
    );
    let cited = WorkerStore::item_requirements(store, ids::HTUI_ANA_1)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_1 && row.kind == CitationKind::Addresses)
        .unwrap_or_else(|| panic!("{CASE}: ANA-1 cites ENT-1"));
    assert_eq!(
        (cited.requirement_version, cited.suspect),
        (1, true),
        "{CASE}: the person's re-confirm is the only write: the citation is as it was"
    );
}

/// S4, in order: the coordinator, the target, then the citation: it is live, suspect, read at
/// its head, of the right shape, with a rationale and under the cap. Each refusal writes nothing.
async fn a_citation_proposal_names_a_live_suspect_citation_at_its_head<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_citation_proposal_names_a_live_suspect_citation_at_its_head";
    let by = htui_turn(CASE, store).await;
    let item_run = ana_2(CASE, store).await;
    let ent_1 = head_of(CASE, store, ids::REQ_ENT_1).await;
    let ent_2 = head_of(CASE, store, ids::REQ_ENT_2).await;
    let valid = |rationale: &str| {
        reconfirm_of(
            by,
            ids::HTUI_ANA_1,
            &ent_1,
            CitationKind::Addresses,
            rationale,
        )
    };

    assert_no_citation(
        CASE,
        store
            .propose_citation(
                by.fence,
                reconfirm_of(
                    by,
                    ids::HTUI_ANA_1,
                    &ent_1,
                    CitationKind::Amends,
                    "no such kind",
                ),
            )
            .await,
        (ids::HTUI_ANA_1, ids::REQ_ENT_1, CitationKind::Amends),
        "a citation the item does not hold",
    );
    WriteStore::cite(
        store,
        ids::HTUI_ANA_1,
        ids::REQ_ENT_2,
        CitationKind::Addresses,
        None,
    )
    .await
    .expect(CASE);
    WriteStore::uncite(
        store,
        ids::HTUI_ANA_1,
        ids::REQ_ENT_2,
        CitationKind::Addresses,
    )
    .await
    .expect(CASE);
    assert_no_citation(
        CASE,
        store
            .propose_citation(
                by.fence,
                reconfirm_of(
                    by,
                    ids::HTUI_ANA_1,
                    &ent_2,
                    CitationKind::Addresses,
                    "withdrawn",
                ),
            )
            .await,
        (ids::HTUI_ANA_1, ids::REQ_ENT_2, CitationKind::Addresses),
        "a tombstoned citation",
    );
    // Review F1 3: a withdrawn requirement takes no proposal, which nothing could act on.
    WriteStore::cite(
        store,
        ids::HTUI_ANA_1,
        ids::REQ_STO_1,
        CitationKind::Addresses,
        None,
    )
    .await
    .expect(CASE);
    let sto_1 = head_of(CASE, store, ids::REQ_STO_1).await;
    WriteStore::withdraw_requirement(
        store,
        ids::REQ_STO_1,
        sto_1.version,
        ids::HTUI_ANA_2,
        ids::USER,
        Some(ids::BOX),
    )
    .await
    .expect(CASE);
    let sto_1 = head_of(CASE, store, ids::REQ_STO_1).await;
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                reconfirm_of(
                    by,
                    ids::HTUI_ANA_1,
                    &sto_1,
                    CitationKind::Addresses,
                    "withdrawn since",
                ),
            )
            .await,
        &requirement_withdrawn(&sto_1.key),
        "a withdrawn requirement",
    );
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                reconfirm_of(
                    by,
                    ids::HTUI_ANA_2,
                    &ent_1,
                    CitationKind::Amends,
                    "at its head",
                ),
            )
            .await,
        &citation_not_suspect(&ent_1.key, CitationKind::Amends),
        "a citation stamped at the head",
    );
    for seen in [ent_1.version - 1, ent_1.version + 1] {
        assert_refused(
            CASE,
            store
                .propose_citation(
                    by.fence,
                    NewCitationProposal {
                        version_seen: seen,
                        ..valid("read another version")
                    },
                )
                .await,
            &reconfirm_saw_another_version(
                &ent_1.key,
                CitationKind::Addresses,
                seen,
                ent_1.version,
            ),
            "a version that is not the head",
        );
    }
    for (rationale, what) in [
        ("   ".to_owned(), "a blank rationale"),
        ("a\0b".to_owned(), "a rationale with a NUL"),
        (
            "x".repeat(CITATION_PROPOSAL_RATIONALE_MAX + 1),
            "an oversized rationale",
        ),
    ] {
        let expected = citation_proposal_rationale_refusal(&rationale)
            .unwrap_or_else(|| panic!("{CASE}: {what} is refused by the shared sentence"));
        assert_refused(
            CASE,
            store.propose_citation(by.fence, valid(&rationale)).await,
            &expected,
            what,
        );
    }
    let amend = |body: Option<&str>| CitationAmend {
        body: body.map(str::to_owned),
        rationale: None,
        priority: None,
    };
    // Review F1 4: an amend's bad rationale is the proposal's refusal, not its draft's.
    for rationale in ["   ", "a\0b"] {
        let expected = citation_proposal_rationale_refusal(rationale)
            .unwrap_or_else(|| panic!("{CASE}: {rationale:?} is refused by the shared sentence"));
        assert_refused(
            CASE,
            store
                .propose_citation(
                    by.fence,
                    NewCitationProposal {
                        action: CitationAction::Amend,
                        amend: Some((DraftId::new(), amend(Some("a body")))),
                        ..valid(rationale)
                    },
                )
                .await,
            &expected,
            "an amend with a bad rationale",
        );
    }
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                NewCitationProposal {
                    amend: Some((DraftId::new(), amend(Some("a body")))),
                    ..valid("a re-confirm that carries an amend")
                },
            )
            .await,
        &citation_proposal_shape(),
        "a re-confirm with an amend",
    );
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                NewCitationProposal {
                    action: CitationAction::Amend,
                    amend: None,
                    ..valid("an amend that carries none")
                },
            )
            .await,
        &citation_proposal_shape(),
        "an amend with none",
    );
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                NewCitationProposal {
                    action: CitationAction::Amend,
                    amend: Some((DraftId::new(), amend(None))),
                    ..valid("an amend of nothing")
                },
            )
            .await,
        &requirement_draft_shape(
            RequirementDraftOp::Amend,
            "needs a body, a rationale or a priority to change",
        ),
        "an amend that changes nothing",
    );

    assert_refused(
        CASE,
        store
            .propose_citation(
                item_run.fence,
                NewCitationProposal {
                    step: item_run.step,
                    ..valid("from an item run")
                },
            )
            .await,
        &proposal_for_needs_a_coordinator(),
        "an item run's step",
    );
    let agy_key = key_of(CASE, store, ids::AGY_ANA_1).await;
    let slug = slug_of(CASE, store, ids::PROJECT_HTUI).await;
    assert_refused(
        CASE,
        store
            .propose_citation(
                by.fence,
                reconfirm_of(
                    by,
                    ids::AGY_ANA_1,
                    &ent_1,
                    CitationKind::Addresses,
                    "below another coordinator",
                ),
            )
            .await,
        &coordinator_target_not_below(&agy_key, &slug),
        "an item of another project",
    );
    let unknown = ItemId::new();
    assert_no_such_item(
        CASE,
        store
            .propose_citation(
                by.fence,
                NewCitationProposal {
                    item: unknown,
                    ..valid("for no item")
                },
            )
            .await,
        unknown,
        "an unknown item",
    );
    assert_fenced(
        CASE,
        store
            .propose_citation(StepFence::Lease(Uuid::now_v7()), valid("fenced"))
            .await,
        by.step,
        "a lease on a turn that holds none",
    );

    for run in [by.run, item_run.run] {
        assert!(
            store
                .run_requirement_drafts(run)
                .await
                .expect(CASE)
                .is_empty(),
            "{CASE}: no refused proposal wrote a requirement draft"
        );
    }
    for item in [ids::HTUI_ANA_1, ids::HTUI_ANA_2, ids::AGY_ANA_1] {
        assert!(
            store
                .item_citation_proposals(item)
                .await
                .expect(CASE)
                .is_empty(),
            "{CASE}: no refused proposal wrote a row for {item}"
        );
    }

    for at in 0..CITATION_PROPOSALS_PER_RUN {
        store
            .propose_citation(by.fence, valid(&format!("proposal {at}")))
            .await
            .expect(CASE);
    }
    assert_refused(
        CASE,
        store
            .propose_citation(by.fence, valid("one too many"))
            .await,
        &citation_proposal_cap_reached(),
        "the run's cap",
    );
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .len(),
        CITATION_PROPOSALS_PER_RUN,
        "{CASE}: the refused one is not the twenty-first"
    );

    close_ana_1(CASE, store).await;
    assert_refused(
        CASE,
        store
            .propose_citation(by.fence, valid("for a closed item"))
            .await,
        &status_request_item_closed("ANA-1"),
        "a closed item",
    );
}

/// S3, S4: an amend proposal writes its requirement draft with the proposal: the draft is pending,
/// of op `amend`, written against the version read, listed with the coordinator as proposer
/// and the proposal names it. A refused amend writes neither row and takes no number, and its
/// draft counts against the run's requirement-draft cap.
async fn an_amend_proposal_writes_its_requirement_draft_in_the_same_write<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "an_amend_proposal_writes_its_requirement_draft_in_the_same_write";
    let by = htui_turn(CASE, store).await;
    let ent_1 = head_of(CASE, store, ids::REQ_ENT_1).await;
    let new = amend_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "Every entity carries a stable key.",
    );
    let (draft_id, amend) = new.amend.clone().expect(CASE);

    let written = store
        .propose_citation(by.fence, new.clone())
        .await
        .expect(CASE);
    let stored = store
        .requirement_draft(draft_id)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the amend's requirement draft is stored"));
    assert_eq!(
        (
            stored.op,
            stored.status,
            stored.project_id,
            stored.target_id,
            stored.base_version,
            stored.run_id,
            stored.step_id
        ),
        (
            RequirementDraftOp::Amend,
            DraftStatus::Pending,
            ent_1.project_id,
            Some(ids::REQ_ENT_1),
            Some(ent_1.version),
            by.run,
            Some(by.step)
        ),
        "{CASE}: a pending amend of the requirement, written against the version read"
    );
    assert_eq!(
        (
            stored.body.as_deref(),
            stored.rationale.as_deref(),
            stored.priority,
            stored.why.as_str(),
            stored.parts.len()
        ),
        (
            amend.body.as_deref(),
            amend.rationale.as_deref(),
            None,
            "the requirement should change",
            0
        ),
        "{CASE}: it carries the amend's fields and the proposal's rationale as its why"
    );
    assert_eq!(
        (written.action, written.requirement_draft),
        (CitationAction::Amend, Some(stored.reference())),
        "{CASE}: the proposal names the draft"
    );
    assert_eq!(
        store.run_requirement_drafts(by.run).await.expect(CASE),
        vec![stored.clone()],
        "{CASE}: the turn's requirement drafts hold it"
    );
    let listed: Vec<WaitingDraft> = store
        .pending_requirement_drafts(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(CASE)
        .into_iter()
        .filter(|row| row.run_id == by.run)
        .collect();
    assert_eq!(
        listed
            .iter()
            .map(|row| (&row.proposer, row.draft, &row.subject))
            .collect::<Vec<_>>(),
        vec![(
            &WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
            stored.reference(),
            &DraftSubject::Requirement {
                op: RequirementDraftOp::Amend,
                place: ent_1.key.clone()
            }
        )],
        "{CASE}: the waiting list shows the coordinator as its proposer"
    );

    let refused = |amend: CitationAmend| NewCitationProposal {
        amend: Some((DraftId::new(), amend)),
        ..amend_of(
            by,
            ids::HTUI_ANA_1,
            &ent_1,
            CitationKind::Addresses,
            "unused",
        )
    };
    let nothing = || CitationAmend {
        body: None,
        rationale: None,
        priority: None,
    };
    let blank = || CitationAmend {
        body: Some("   ".to_owned()),
        ..nothing()
    };
    for (amend, expected, what) in [
        (
            nothing(),
            requirement_draft_shape(
                RequirementDraftOp::Amend,
                "needs a body, a rationale or a priority to change",
            ),
            "an amend that changes nothing",
        ),
        (
            blank(),
            requirement_draft_text_refusal("body", "   ").expect(CASE),
            "an amend with a blank body",
        ),
    ] {
        let attempt = refused(amend);
        let attempted = attempt.amend.as_ref().map(|(id, _)| *id).expect(CASE);
        assert_refused(
            CASE,
            store.propose_citation(by.fence, attempt).await,
            &expected,
            what,
        );
        assert_eq!(
            store.requirement_draft(attempted).await.expect(CASE),
            None,
            "{CASE}: {what} wrote no requirement draft"
        );
    }
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE),
        vec![written.clone()],
        "{CASE}: and no proposal"
    );
    let second = store
        .propose_citation(
            by.fence,
            amend_of(
                by,
                ids::HTUI_ANA_1,
                &ent_1,
                CitationKind::Addresses,
                "A second amend.",
            ),
        )
        .await
        .expect(CASE);
    assert_eq!(
        second.requirement_draft.map(|draft| draft.number),
        Some(stored.number + 1),
        "{CASE}: a refusal took no number"
    );

    for at in 0..REQUIREMENT_DRAFTS_PER_RUN - 2 {
        store
            .propose_requirement_draft(by.fence, a_new_requirement(by, &format!("filler {at}")))
            .await
            .expect(CASE);
    }
    let over = amend_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "One more.",
    );
    let over_draft = over.amend.as_ref().map(|(id, _)| *id).expect(CASE);
    assert_refused(
        CASE,
        store.propose_citation(by.fence, over).await,
        &requirement_draft_cap_reached(),
        "an amend past the run's requirement-draft cap",
    );
    assert_eq!(
        (
            store.requirement_draft(over_draft).await.expect(CASE),
            store
                .item_citation_proposals(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len()
        ),
        (None, 2),
        "{CASE}: it wrote neither the draft nor the proposal"
    );
}

/// S5: accepting a coordinator's amend revises the requirement with the item the proposal is for
/// as the deciding item: the revision's `amended_by_item_id` and the item's `amends` citation
/// name it, and the person's re-confirm of the old citation is still owed.
async fn accepting_a_coordinator_amend_decides_it_for_the_item<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accepting_a_coordinator_amend_decides_it_for_the_item";
    let by = htui_turn(CASE, store).await;
    let ent_1 = head_of(CASE, store, ids::REQ_ENT_1).await;
    let new = amend_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "Every entity carries a stable key.",
    );
    let (draft_id, amend) = new.amend.clone().expect(CASE);
    let written = store.propose_citation(by.fence, new).await.expect(CASE);

    let accepted = store
        .accept_requirement_draft(AcceptRequirementDraft {
            draft: draft_id,
            decided_by: ids::USER,
            box_id: Some(ids::BOX),
            texts: vec![RequirementDraftText {
                position: 0,
                body: amend.body.clone().expect(CASE),
                rationale: amend.rationale.clone().expect(CASE),
                priority: ent_1.priority,
            }],
        })
        .await
        .expect(CASE);
    let moved = ent_1.version + 1;
    let revised = accepted.revised.as_ref().expect(CASE);
    assert_eq!(
        (revised.id, revised.version, Some(revised.body.as_str())),
        (ids::REQ_ENT_1, moved, amend.body.as_deref()),
        "{CASE}: the requirement moves to the next version with the draft's text"
    );
    assert_eq!(
        (accepted.draft.status, accepted.draft.applied_version),
        (DraftStatus::Accepted, Some(moved)),
        "{CASE}: the draft is accepted with the version it wrote"
    );
    let revisions = WorkerStore::requirement_revisions(store, ids::REQ_ENT_1)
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
            moved,
            "amended",
            ids::USER,
            Some(ids::BOX),
            Some(ids::HTUI_ANA_1)
        ),
        "{CASE}: authored by the person, and the deciding item is the one the proposal is for"
    );
    let citations = WorkerStore::item_requirements(store, ids::HTUI_ANA_1)
        .await
        .expect(CASE);
    let cited = |kind: CitationKind| {
        citations
            .iter()
            .find(|row| row.requirement.id == ids::REQ_ENT_1 && row.kind == kind)
            .map(|row| (row.requirement_version, row.suspect))
    };
    assert_eq!(
        (cited(CitationKind::Amends), cited(CitationKind::Addresses)),
        (Some((moved, false)), Some((1, true))),
        "{CASE}: ANA-1 now cites it as amends at the new version; its addresses citation is still \
         the person's to re-confirm"
    );
    assert!(
        WorkerStore::item_requirements(store, ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .iter()
            .all(|row| row.requirement.id != ids::REQ_ENT_1
                || row.kind != CitationKind::Amends
                || row.requirement_version != moved),
        "{CASE}: the coordinator's own run is no item: ANA-2 cites nothing new"
    );
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE),
        vec![written],
        "{CASE}: the accept does not settle the proposal: close-out does"
    );
}

/// What [`settle_an_items_citation_proposals`] decided, for a backend to read back (no trait
/// read lists a settled proposal, `R-ID-6`).
#[derive(Debug, Clone)]
pub struct SettledCitationProposals {
    /// Each proposal close-out decided, with the status it must have given it.
    pub decided: Vec<(CitationProposalId, DraftStatus)>,
    /// Who closed the item: every decided proposal's `decided_by`.
    pub closer: UserId,
    /// Another item's proposal, which close-out must leave pending.
    pub untouched: CitationProposalId,
}

/// S5: close-out of `ANA-1` settles its pending citation proposals: a re-confirm is accepted when
/// the close re-stamps its citation (at the version the proposal read) and rejected otherwise, an
/// amend by its requirement draft's status, and the still-pending draft of an amend it rejects is
/// rejected with it. Written against any store, and returned for the one that can read the rows
/// back.
///
/// # Panics
///
/// On the first failed assertion.
pub async fn settle_an_items_citation_proposals<S>(store: &S) -> SettledCitationProposals
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "close_out_settles_the_items_citation_proposals";
    let by = htui_turn(CASE, store).await;
    // Two more suspect citations of ANA-1: cited at version 1, then moved past it.
    for requirement in [ids::REQ_ENT_2, ids::REQ_STO_1] {
        WriteStore::cite(
            store,
            ids::HTUI_ANA_1,
            requirement,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
        let moved = WriteStore::amend_requirement(
            store,
            requirement,
            1,
            RequirementPatch {
                body: Some("moved past the citation".to_owned()),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
                ..RequirementPatch::default()
            },
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
        assert!(
            matches!(moved, crate::model::RequirementUpdate::Updated(_)),
            "{CASE}: the head moves to version 2"
        );
    }
    let [ent_1, ent_2, sto_1] = [ids::REQ_ENT_1, ids::REQ_ENT_2, ids::REQ_STO_1];
    let (ent_1, ent_2, sto_1) = (
        head_of(CASE, store, ent_1).await,
        head_of(CASE, store, ent_2).await,
        head_of(CASE, store, sto_1).await,
    );
    let propose =
        async |new: NewCitationProposal| store.propose_citation(by.fence, new).await.expect(CASE);
    let kept = propose(reconfirm_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "re-confirmed at the close",
    ))
    .await;
    let left = propose(reconfirm_of(
        by,
        ids::HTUI_ANA_1,
        &ent_2,
        CitationKind::Addresses,
        "left out of the close",
    ))
    .await;
    let amend_accepted = propose(amend_of(
        by,
        ids::HTUI_ANA_1,
        &sto_1,
        CitationKind::Addresses,
        "Accepted before the close.",
    ))
    .await;
    let amend_pending = propose(amend_of(
        by,
        ids::HTUI_ANA_1,
        &ent_2,
        CitationKind::Addresses,
        "Left pending at the close.",
    ))
    .await;
    let amend_rejected = propose(amend_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "Rejected before the close.",
    ))
    .await;
    let draft_of = |proposal: &crate::model::CitationProposal| {
        proposal
            .requirement_draft
            .unwrap_or_else(|| panic!("{CASE}: an amend names its draft"))
            .id
    };
    let to_accept = store
        .requirement_draft(draft_of(&amend_accepted))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the draft is stored"));
    store
        .accept_requirement_draft(AcceptRequirementDraft {
            draft: to_accept.id,
            decided_by: ids::USER,
            box_id: Some(ids::BOX),
            texts: vec![RequirementDraftText {
                position: 0,
                body: to_accept.body.clone().expect(CASE),
                rationale: to_accept.rationale.clone().expect(CASE),
                priority: sto_1.priority,
            }],
        })
        .await
        .expect(CASE);
    store
        .reject_requirement_draft(draft_of(&amend_rejected), ids::USER, None)
        .await
        .expect(CASE);
    // Another item's proposal, read at the head STO-1 now has.
    let sto_1 = head_of(CASE, store, ids::REQ_STO_1).await;
    let theirs = propose(reconfirm_of(
        by,
        ids::HTUI_FEAT_1,
        &sto_1,
        CitationKind::Addresses,
        "for another item",
    ))
    .await;
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .len(),
        5,
        "{CASE}: ANA-1 has five pending proposals before the close"
    );

    let accept = ana_1_accept(CASE, store).await;
    WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, ana_1_summary(), &[])
        .await
        .expect(CASE);

    assert!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the close decided every proposal of ANA-1"
    );
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_FEAT_1)
            .await
            .expect(CASE),
        vec![theirs.clone()],
        "{CASE}: another item's proposal stays pending"
    );
    // Review F1 1: a rejected amend takes its still-pending requirement draft with it, decided by
    // the closer, so that accepting the draft later cannot write an `amends` citation on the
    // closed item under a proposal that says `rejected`. A draft decided before the close keeps
    // its own decision and decider.
    let drafts_after = async |proposal: &crate::model::CitationProposal| {
        let draft = store
            .requirement_draft(draft_of(proposal))
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: the draft is stored"));
        (draft.status, draft.decided_by, draft.reason)
    };
    assert_eq!(
        drafts_after(&amend_pending).await,
        (
            DraftStatus::Rejected,
            Some(ids::USER),
            Some("item closed as done".to_owned())
        ),
        "{CASE}: close-out rejects the pending draft of the amend it rejects, by the closer"
    );
    assert_eq!(
        drafts_after(&amend_rejected).await,
        (DraftStatus::Rejected, Some(ids::USER), None),
        "{CASE}: a draft rejected before the close keeps its decision"
    );
    assert_eq!(
        drafts_after(&amend_accepted).await.0,
        DraftStatus::Accepted,
        "{CASE}: an accepted draft stays accepted"
    );
    assert!(
        store
            .accept_requirement_draft(AcceptRequirementDraft {
                draft: draft_of(&amend_pending),
                decided_by: ids::USER,
                box_id: Some(ids::BOX),
                texts: vec![RequirementDraftText {
                    position: 0,
                    body: "Too late.".to_owned(),
                    rationale: "because".to_owned(),
                    priority: sto_1.priority,
                }],
            })
            .await
            .is_err(),
        "{CASE}: the rejected draft cannot be accepted afterwards"
    );
    SettledCitationProposals {
        decided: vec![
            (kept.id, DraftStatus::Accepted),
            (left.id, DraftStatus::Rejected),
            (amend_accepted.id, DraftStatus::Accepted),
            (amend_pending.id, DraftStatus::Rejected),
            (amend_rejected.id, DraftStatus::Rejected),
        ],
        closer: ids::USER,
        untouched: theirs.id,
    }
}

/// S5, D6: close-out settles the item's citation proposals as `settle_an_items_citation_proposals`
/// shows; the rows' statuses are read back by each backend's own test.
async fn close_out_settles_the_items_citation_proposals<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let settled = settle_an_items_citation_proposals(store).await;
    assert_eq!(
        settled.decided.len(),
        5,
        "close_out_settles_the_items_citation_proposals: five proposals were decided"
    );
}

/// Review F1 2: close-out accepts a re-confirm proposal only when the person's re-confirm stamps
/// the version the proposal read. Written against any store, and returned for the one that can read
/// the rows back.
///
/// `ANA-1` cites ENT-1 and STO-1, both suspect. The coordinator proposes to re-confirm each at the
/// head it reads. ENT-1 then moves on to the next version, so the person re-confirms that one
/// (the only version a re-confirm is admitted at) and the proposal, which read the version before,
/// is rejected. STO-1 stays where the proposal read it and is re-confirmed there: accepted.
///
/// # Panics
///
/// On the first failed assertion.
pub async fn settle_reconfirms_by_the_version_they_were_read_at<S>(
    store: &S,
) -> SettledCitationProposals
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at";
    let by = htui_turn(CASE, store).await;
    // STO-1: cited by ANA-1 at version 1, then moved past it, and read at the head it has.
    WriteStore::cite(
        store,
        ids::HTUI_ANA_1,
        ids::REQ_STO_1,
        CitationKind::Addresses,
        None,
    )
    .await
    .expect(CASE);
    let amend = async |requirement: RequirementId, version: i32| {
        let moved = WriteStore::amend_requirement(
            store,
            requirement,
            version,
            RequirementPatch {
                body: Some(format!("moved past version {version}")),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
                ..RequirementPatch::default()
            },
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
        assert!(
            matches!(moved, crate::model::RequirementUpdate::Updated(_)),
            "{CASE}: the head moves past version {version}"
        );
    };
    amend(ids::REQ_STO_1, 1).await;
    let (ent_1, sto_1) = (
        head_of(CASE, store, ids::REQ_ENT_1).await,
        head_of(CASE, store, ids::REQ_STO_1).await,
    );
    let propose =
        async |new: NewCitationProposal| store.propose_citation(by.fence, new).await.expect(CASE);
    let stale = propose(reconfirm_of(
        by,
        ids::HTUI_ANA_1,
        &ent_1,
        CitationKind::Addresses,
        "read before the requirement moved on",
    ))
    .await;
    let current = propose(reconfirm_of(
        by,
        ids::HTUI_ANA_1,
        &sto_1,
        CitationKind::Addresses,
        "read at the head it still has",
    ))
    .await;
    let theirs = propose(reconfirm_of(
        by,
        ids::HTUI_FEAT_1,
        &sto_1,
        CitationKind::Addresses,
        "for another item",
    ))
    .await;
    assert_eq!(
        (stale.version_seen, current.version_seen),
        (ent_1.version, sto_1.version),
        "{CASE}: each proposal names the version its proposer read"
    );

    // ENT-1 moves on after the proposal; the checklist now shows the person the newer version.
    amend(ids::REQ_ENT_1, ent_1.version).await;
    let mut accept = ana_1_accept(CASE, store).await;
    assert_eq!(
        accept
            .reconfirm
            .iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        vec![ent_1.version + 1],
        "{CASE}: the person re-confirms the version after the one the proposal read"
    );
    accept.reconfirm.push(AcceptedReconfirm {
        requirement: ids::REQ_STO_1,
        kind: CitationKind::Addresses,
        version: sto_1.version,
    });
    WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, ana_1_summary(), &[])
        .await
        .expect(CASE);

    assert!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the close decided both proposals"
    );
    SettledCitationProposals {
        decided: vec![
            (stale.id, DraftStatus::Rejected),
            (current.id, DraftStatus::Accepted),
        ],
        closer: ids::USER,
        untouched: theirs.id,
    }
}

/// Review F1 2: [`settle_reconfirms_by_the_version_they_were_read_at`] as a conformance case; the
/// rows' statuses are read back by each backend's own test.
async fn close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let settled = settle_reconfirms_by_the_version_they_were_read_at(store).await;
    assert_eq!(
        settled.decided.len(),
        2,
        "close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at: two proposals were decided"
    );
}

/// The answers of every read a coordinator's proposal must not move (S10), each named, as text.
async fn reader_answers<S>(
    case: &str,
    store: &S,
    item_runs: &[(&'static str, RunId)],
) -> Vec<(&'static str, String)>
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let both = scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let mut answers = vec![(
        "items",
        format!(
            "{:?}",
            WorkerStore::items(store, &both, &ItemFilter::default())
                .await
                .expect(case)
        ),
    )];
    for (name, item) in [
        ("ANA-1", ids::HTUI_ANA_1),
        ("ANA-2", ids::HTUI_ANA_2),
        ("agy ANA-1", ids::AGY_ANA_1),
    ] {
        answers.push((
            "item",
            format!(
                "{name}: {:?}",
                WorkerStore::item(store, item).await.expect(case)
            ),
        ));
        answers.push((
            "notes",
            format!(
                "{name}: {:?}",
                WorkerStore::notes(store, item).await.expect(case)
            ),
        ));
        answers.push((
            "documents",
            format!(
                "{name}: {:?}",
                WorkerStore::documents(store, item).await.expect(case)
            ),
        ));
        answers.push((
            "links",
            format!(
                "{name}: {:?}",
                WorkerStore::links(store, item, 2).await.expect(case)
            ),
        ));
        answers.push((
            "item_requirements",
            format!(
                "{name}: {:?}",
                WorkerStore::item_requirements(store, item)
                    .await
                    .expect(case)
            ),
        ));
        answers.push((
            "close_out_checklist",
            format!(
                "{name}: {:?}",
                WorkerStore::close_out_checklist(store, item)
                    .await
                    .expect(case)
            ),
        ));
        answers.push((
            "runs",
            format!(
                "{name}: {:?}",
                WorkerStore::runs(store, item).await.expect(case)
            ),
        ));
        answers.push((
            "draft_of_item",
            format!("{name}: {:?}", store.draft_of_item(item).await.expect(case)),
        ));
    }
    answers.push((
        "waiting_candidates",
        format!(
            "{:?}",
            ReadStore::waiting_candidates(store, &both)
                .await
                .expect(case)
        ),
    ));
    for (name, item_run) in item_runs {
        answers.push((
            "run_drafts",
            format!(
                "{name}: {:?}",
                store.run_drafts(*item_run).await.expect(case)
            ),
        ));
        answers.push((
            "run_requirement_drafts",
            format!(
                "{name}: {:?}",
                store.run_requirement_drafts(*item_run).await.expect(case)
            ),
        ));
        answers.push((
            "run_status_requests",
            format!(
                "{name}: {:?}",
                store.run_status_requests(*item_run).await.expect(case)
            ),
        ));
    }
    answers
}

/// Plants, from the coordinator turn `run`'s `step`, one proposal of each kind for `ANA-1`: a follow-up, an
/// untargeted draft, a resolution, a re-confirm of its suspect citation of ENT-1 and an amend of
/// it. Public so that each backend can also read the reads that are not on the traits
/// (`ready_items`, `queue_rows`) before and after.
///
/// # Panics
///
/// On the first refused proposal.
pub async fn plant_coordinator_proposals<S>(store: &S, run: RunId, step: StepId)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "plant_coordinator_proposals";
    let by = Proposer {
        run,
        step,
        fence: StepFence::Unleased,
    };
    let ent_1 = head_of(CASE, store, ids::REQ_ENT_1).await;
    store
        .propose_follow_up(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "a follow-up"),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    proposed(CASE, store, by, "an untargeted draft").await;
    store
        .propose_resolution(
            by.fence,
            new_request(by.step, Status::Closed, Some(Resolution::Done), "done"),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    store
        .propose_citation(
            by.fence,
            reconfirm_of(
                by,
                ids::HTUI_ANA_1,
                &ent_1,
                CitationKind::Addresses,
                "still holds",
            ),
        )
        .await
        .expect(CASE);
    store
        .propose_citation(
            by.fence,
            amend_of(
                by,
                ids::HTUI_ANA_1,
                &ent_1,
                CitationKind::Addresses,
                "Every entity carries a stable key.",
            ),
        )
        .await
        .expect(CASE);
}

/// R-ID-6, S10: with a follow-up, an untargeted draft, a resolution, a re-confirm and an amend
/// proposal planted for an item below, every read of the item and of the item runs answers what it
/// answered before. Only the close-out preview and the waiting list read a proposal.
async fn coordinator_proposals_reach_no_reader<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "coordinator_proposals_reach_no_reader";
    let by = htui_turn(CASE, store).await;
    // The run-scoped reads of an item run of the item the proposals are planted on, as well as of
    // another's: the first is the one a proposal could leak into.
    let ana_1_run = proposer(CASE, store, ids::PROJECT_HTUI, ids::HTUI_ANA_1, false).await;
    let ana_2_run = ana_2(CASE, store).await;
    let item_runs = [("ANA-1", ana_1_run.run), ("ANA-2", ana_2_run.run)];
    let before = reader_answers(CASE, store, &item_runs).await;

    plant_coordinator_proposals(store, by.run, by.step).await;

    // Planted: the preview's reads see them, no other read does.
    assert_eq!(
        (
            store
                .follow_ups_for(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len(),
            store
                .item_pending_status_requests(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len(),
            store
                .item_citation_proposals(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len()
        ),
        (1, 1, 2),
        "{CASE}: the close-out preview's three reads see what was planted"
    );
    let after = reader_answers(CASE, store, &item_runs).await;
    assert_eq!(
        before, after,
        "{CASE}: no other read answers differently once the proposals are planted"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-136 M4 T2: a workspace's members are below its coordinator
// ------------------------------------------------------------------------------------------

/// S3: a workspace coordinator's turn (on the scope row) proposes a follow-up for an item of a
/// member project, written in another member: the draft is pending, in that item's follow-ups, and
/// the waiting list shows it under the scope row as the workspace's coordinator, keyed to the scope
/// row's slug. A project's own turn still names only its own project's items.
async fn a_workspace_coordinator_proposes_a_follow_up_for_a_member_projects_item<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_workspace_coordinator_proposes_a_follow_up_for_a_member_projects_item";
    let by = platform_turn(CASE, store).await;
    let htui = htui_turn(CASE, store).await;
    let scope_slug = slug_of(CASE, store, ids::PROJECT_SCOPE_PLATFORM).await;
    assert_eq!(scope_slug, "@platform", "{CASE}: the scope row's slug");

    let draft = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_AGY,
                ids::KIND_AGY_FEAT,
                "a sibling follow-up",
            ),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    assert_eq!(
        (draft.status, draft.run_id, draft.project_id, draft.item_id),
        (DraftStatus::Pending, by.run, ids::PROJECT_AGY, None),
        "{CASE}: a pending draft of the workspace turn, for agy, minting nothing yet"
    );
    assert_eq!(
        store.follow_ups_for(ids::HTUI_ANA_2).await.expect(CASE),
        vec![draft.clone()],
        "{CASE}: the htui item's follow-ups hold it"
    );
    assert!(
        store
            .follow_ups_for(ids::AGY_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: no other item's do"
    );
    let rows = waiting_of(CASE, store, &[ids::PROJECT_SCOPE_PLATFORM], by.run).await;
    assert_eq!(
        rows.iter()
            .map(|row| (
                &row.proposer,
                row.project,
                row.draft,
                row.target_slug.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![(
            &WaitingSubject::Coordinator(PLATFORM),
            ids::PROJECT_SCOPE_PLATFORM,
            draft.reference(),
            "agy"
        )],
        "{CASE}: listed under the scope row as the workspace's coordinator"
    );
    assert!(
        waiting_of(CASE, store, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], by.run)
            .await
            .is_empty(),
        "{CASE}: and under no member"
    );
    let for_agy = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                "for an agy item",
            ),
            ids::AGY_ANA_1,
        )
        .await
        .expect(CASE);
    assert_eq!(
        store.follow_ups_for(ids::AGY_ANA_1).await.expect(CASE),
        vec![for_agy],
        "{CASE}: an agy item is below it as well"
    );

    // A project's own turn is still bounded by its project.
    let agy_key = key_of(CASE, store, ids::AGY_ANA_1).await;
    assert_refused(
        CASE,
        store
            .propose_follow_up(
                htui.fence,
                new_draft(htui, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "refused"),
                ids::AGY_ANA_1,
            )
            .await,
        &coordinator_target_not_below(&agy_key, "htui"),
        "a project turn's item of a sibling project",
    );
}

/// S3: what is below a workspace's coordinator is the workspace's members and its scope row, and
/// no other workspace's project; a closed item is refused as everywhere.
async fn a_workspace_coordinators_target_is_a_member_or_the_scope_row<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_workspace_coordinators_target_is_a_member_or_the_scope_row";
    let by = platform_turn(CASE, store).await;
    let scope_item = WriteStore::mint_item(
        store,
        new_item(
            ids::PROJECT_SCOPE_PLATFORM,
            ids::KIND_SCOPE_PLATFORM_WS,
            "a workspace item",
        ),
    )
    .await
    .expect(CASE);
    let vulkan_key = key_of(CASE, store, ids::VULKAN_FEAT_1).await;
    let draft = |title: &str| new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title);

    assert_refused(
        CASE,
        store
            .propose_follow_up(by.fence, draft("refused"), ids::VULKAN_FEAT_1)
            .await,
        &coordinator_target_not_below(&vulkan_key, "@platform"),
        "an item of another workspace's project",
    );
    assert!(
        store.run_drafts(by.run).await.expect(CASE).is_empty(),
        "{CASE}: the refusal wrote nothing"
    );
    for (item, what) in [
        (scope_item.id, "the scope row's own item"),
        (ids::HTUI_ANA_2, "a member's item"),
        (ids::AGY_ANA_1, "another member's item"),
    ] {
        let written = store
            .propose_follow_up(by.fence, draft(what), item)
            .await
            .unwrap_or_else(|err| panic!("{CASE}: {what} is accepted, got {err:?}"));
        assert_eq!(
            store.follow_ups_for(item).await.expect(CASE),
            vec![written],
            "{CASE}: {what} lists its follow-up"
        );
    }
    close_ana_1(CASE, store).await;
    assert_refused(
        CASE,
        store
            .propose_follow_up(by.fence, draft("closed"), ids::HTUI_ANA_1)
            .await,
        &status_request_item_closed("ANA-1"),
        "a closed member item",
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE).len(),
        3,
        "{CASE}: only the three accepted proposals were written"
    );
}

/// S3: a follow-up written in a sibling project lands there when a person accepts it, with its
/// `origin` linked to the item it is for: through the close-out of that item, and through the
/// waiting list.
async fn a_follow_up_in_a_sibling_project_lands_there_and_links_origin_to_the_item_it_is_for<S>(
    store: &S,
) where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str =
        "a_follow_up_in_a_sibling_project_lands_there_and_links_origin_to_the_item_it_is_for";
    let by = platform_turn(CASE, store).await;
    let at_close = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_AGY,
                ids::KIND_AGY_FEAT,
                "lands in agy at close",
            ),
            ids::HTUI_ANA_1,
        )
        .await
        .expect(CASE);
    let from_list = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_AGY,
                ids::KIND_AGY_FEAT,
                "lands in agy from the list",
            ),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);

    // Through the close-out of ANA-1.
    let minted = ItemId::new();
    let accept = ana_1_accept(CASE, store).await;
    let written = store
        .close_out_with_follow_ups(
            ids::HTUI_ANA_1,
            &accept,
            &follow_ups([(at_close.id, minted)]),
            ana_1_summary(),
            &[],
        )
        .await
        .expect(CASE);
    assert_eq!(
        written.follow_ups.len(),
        1,
        "{CASE}: one follow-up accepted"
    );
    let landed = &written.follow_ups[0];
    assert_eq!(
        (landed.item.id, landed.item.project_id),
        (minted, ids::PROJECT_AGY),
        "{CASE}: the item is minted in agy"
    );
    let origin = landed.origin.as_ref().expect(CASE);
    assert_eq!(
        (origin.from_item_id, origin.to_item_id, origin.kind),
        (minted, ids::HTUI_ANA_1, LinkKind::Origin),
        "{CASE}: new --origin--> ANA-1, the htui item it was for"
    );

    // Through the waiting list.
    let rows = waiting_of(CASE, store, &[ids::PROJECT_SCOPE_PLATFORM], by.run).await;
    assert_eq!(
        rows.iter().map(|row| row.draft).collect::<Vec<_>>(),
        vec![from_list.reference()],
        "{CASE}: the waiting list shows what is left"
    );
    let accepted = store
        .accept_draft(AcceptDraft {
            draft: from_list.id,
            item: new_item(
                ids::PROJECT_AGY,
                ids::KIND_AGY_FEAT,
                "accepted from the list",
            ),
        })
        .await
        .expect(CASE);
    assert_eq!(
        accepted.item.project_id,
        ids::PROJECT_AGY,
        "{CASE}: the item is minted in agy"
    );
    let origin = accepted.origin.as_ref().expect(CASE);
    assert_eq!(
        (origin.from_item_id, origin.to_item_id, origin.kind),
        (accepted.item.id, ids::HTUI_ANA_2, LinkKind::Origin),
        "{CASE}: new --origin--> ANA-2, the htui item it was for"
    );
}

/// S3, the M2 leftover: a follow-up goes with the item it is for, also when a workspace turn
/// proposed it for a member's item and that member is deleted: the turn lives on the scope row, so
/// it stays, with the follow-ups for the items of the member that stays.
async fn deleting_a_member_project_drops_the_follow_ups_proposed_for_its_items<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "deleting_a_member_project_drops_the_follow_ups_proposed_for_its_items";
    let by = platform_turn(CASE, store).await;
    let doomed = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                "for an agy item",
            ),
            ids::AGY_ANA_1,
        )
        .await
        .expect(CASE);
    let kept = store
        .propose_follow_up(
            by.fence,
            new_draft(
                by,
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                "for an htui item",
            ),
            ids::HTUI_ANA_2,
        )
        .await
        .expect(CASE);
    let listed = |rows: Vec<WaitingDraft>| rows.iter().map(|row| row.draft).collect::<Vec<_>>();
    assert_eq!(
        listed(waiting_of(CASE, store, &[ids::PROJECT_SCOPE_PLATFORM], by.run).await).len(),
        2,
        "{CASE}: both are waiting before the delete"
    );

    WriteStore::delete_project(store, ids::PROJECT_AGY)
        .await
        .expect(CASE);

    assert_eq!(
        listed(waiting_of(CASE, store, &[ids::PROJECT_SCOPE_PLATFORM], by.run).await),
        vec![kept.reference()],
        "{CASE}: only the htui item's follow-up is waiting"
    );
    assert!(
        store
            .follow_ups_for(ids::AGY_ANA_1)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the deleted item has no follow-up"
    );
    assert_eq!(
        store.draft(doomed.id).await.expect(CASE),
        None,
        "{CASE}: the draft went with the item it was for"
    );
    assert_eq!(
        store.follow_ups_for(ids::HTUI_ANA_2).await.expect(CASE),
        vec![kept.clone()],
        "{CASE}: the htui item keeps its follow-up"
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![kept],
        "{CASE}: the turn lists the one that is left"
    );
}

/// S7, R-ID-6: a workspace turn's proposals for a member's items are read by the close-out preview
/// and the waiting list alone: with a follow-up, an untargeted draft, a resolution and two citation
/// proposals planted for `ANA-1`, every other read of both members answers what it did before.
async fn a_workspace_coordinators_proposals_reach_no_reader<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_workspace_coordinators_proposals_reach_no_reader";
    let by = platform_turn(CASE, store).await;
    let ana_1_run = proposer(CASE, store, ids::PROJECT_HTUI, ids::HTUI_ANA_1, false).await;
    let ana_2_run = ana_2(CASE, store).await;
    let item_runs = [("ANA-1", ana_1_run.run), ("ANA-2", ana_2_run.run)];
    let before = reader_answers(CASE, store, &item_runs).await;

    plant_coordinator_proposals(store, by.run, by.step).await;

    assert_eq!(
        (
            store
                .follow_ups_for(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len(),
            store
                .item_pending_status_requests(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len(),
            store
                .item_citation_proposals(ids::HTUI_ANA_1)
                .await
                .expect(CASE)
                .len()
        ),
        (1, 1, 2),
        "{CASE}: the close-out preview's three reads see what was planted"
    );
    assert_eq!(
        waiting_of(CASE, store, &[ids::PROJECT_SCOPE_PLATFORM], by.run)
            .await
            .len(),
        2,
        "{CASE}: the waiting list shows the follow-up and the untargeted draft"
    );
    assert_eq!(
        store
            .pending_status_requests(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE)
            .len(),
        1,
        "{CASE}: and the status request, under the item's project"
    );
    let after = reader_answers(CASE, store, &item_runs).await;
    assert_eq!(
        before, after,
        "{CASE}: no other read answers differently once the proposals are planted"
    );
}
