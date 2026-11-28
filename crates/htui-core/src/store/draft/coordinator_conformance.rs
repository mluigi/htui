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

mod citations;
mod follow_up_cases;
pub use citations::*;
use follow_up_cases::*;
