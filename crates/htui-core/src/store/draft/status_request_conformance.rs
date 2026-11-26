//! The status-request half of the store conformance suite (MOD-154 T1, D2-D4): the cases every
//! [`DraftStore`] shows for `propose_status_request`, `run_status_requests`,
//! `item_pending_status_requests`, `status_request`, `pending_status_requests`,
//! `accept_status_request`, `reject_status_request`, and atomic settlement in `close_out_accepted`.

use core::future::Future;

use chrono::Utc;
use uuid::Uuid;

use crate::fixtures::ids;
use crate::model::draft::DRAFT_REASON_MAX;
use crate::model::{
    AcceptedReconfirm, ChatRunSpec, CitationKind, CloseOutAccept, DocumentId, DraftStatus,
    NewDocument, NewRunStep, NewStatusRequest, Resolution, RunId, STATUS_REQUEST_REASON_MAX,
    STATUS_REQUESTS_PER_RUN, Status, StatusRequest, StatusRequestId, StepId, StepRole,
    WaitingStatusRequest,
};
use crate::store::draft::{
    status_request_accept_closed, status_request_cap_reached, status_request_decided,
    status_request_decision_reason_refusal, status_request_item_closed,
    status_request_needs_an_item_run, status_request_reason_refusal,
    status_request_resolution_needs_closed,
};
use crate::store::{DraftStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore};

use super::conformance::{Proposer, ana_2, assert_constraint, assert_refused, proposer, scope};

/// The status-request conformance cases (MOD-154 T1), in run order. A name never changes.
pub const STATUS_REQUEST_CASES: [&str; 10] = [
    "propose_status_request_is_fenced_on_an_item_runs_step",
    "propose_status_request_checks_resolution_and_reason",
    "propose_status_request_caps_a_run_at_twenty",
    "run_and_item_status_request_queries_and_single_read",
    "pending_status_requests_lists_the_scope_with_slot_and_order",
    "accept_status_request_transitions_open_and_blocked",
    "accept_status_request_refuses_closed_and_closed_items_in_order",
    "reject_status_request_records_who_and_why_for_any_requested_status",
    "close_out_settles_pending_status_requests_atomically",
    "deleting_a_project_drops_its_status_requests",
];

/// Runs one [`STATUS_REQUEST_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_status_request_case<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    Box::pin(run_status_request_case_inline(name, store)).await;
}

async fn run_status_request_case_inline<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    match name {
        "propose_status_request_is_fenced_on_an_item_runs_step" => {
            Box::pin(propose_status_request_is_fenced_on_an_item_runs_step(store)).await;
        }
        "propose_status_request_checks_resolution_and_reason" => {
            Box::pin(propose_status_request_checks_resolution_and_reason(store)).await;
        }
        "propose_status_request_caps_a_run_at_twenty" => {
            Box::pin(propose_status_request_caps_a_run_at_twenty(store)).await;
        }
        "run_and_item_status_request_queries_and_single_read" => {
            Box::pin(run_and_item_status_request_queries_and_single_read(store)).await;
        }
        "pending_status_requests_lists_the_scope_with_slot_and_order" => {
            Box::pin(pending_status_requests_lists_the_scope_with_slot_and_order(
                store,
            ))
            .await;
        }
        "accept_status_request_transitions_open_and_blocked" => {
            Box::pin(accept_status_request_transitions_open_and_blocked(store)).await;
        }
        "accept_status_request_refuses_closed_and_closed_items_in_order" => {
            Box::pin(accept_status_request_refuses_closed_and_closed_items_in_order(store)).await;
        }
        "reject_status_request_records_who_and_why_for_any_requested_status" => {
            Box::pin(reject_status_request_records_who_and_why_for_any_requested_status(store))
                .await;
        }
        "close_out_settles_pending_status_requests_atomically" => {
            Box::pin(close_out_settles_pending_status_requests_atomically(store)).await;
        }
        "deleting_a_project_drops_its_status_requests" => {
            Box::pin(deleting_a_project_drops_its_status_requests(store)).await;
        }
        other => panic!(
            "unknown status request case `{other}`; STATUS_REQUEST_CASES and \
             run_status_request_case disagree"
        ),
    }
}

/// Runs every case in [`STATUS_REQUEST_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_status_requests<S, F, Fut>(make: F)
where
    S: WriteStore + WorkerStore + DraftStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in STATUS_REQUEST_CASES {
        let store = make().await;
        run_status_request_case(name, &store).await;
    }
}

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

const ANA_1: Proposer = Proposer {
    run: ids::RUN_3,
    step: ids::STEP_R3_RESEARCH_A,
    fence: StepFence::Unleased,
};

async fn ana_1_accept<S>(case: &str, store: &S, resolution: Option<Resolution>) -> CloseOutAccept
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
        resolution: resolution.unwrap_or(list.proposed),
        names: None,
        reconfirm: vec![AcceptedReconfirm {
            requirement: ids::REQ_ENT_1,
            kind: CitationKind::Addresses,
            version: seen,
        }],
    }
}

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

// ------------------------------------------------------------------------------------------
// Cases
// ------------------------------------------------------------------------------------------

async fn propose_status_request_is_fenced_on_an_item_runs_step<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "propose_status_request_is_fenced_on_an_item_runs_step";
    let by = ana_2(case, store).await;
    let unknown_step = StepId::new();
    // Step/fence check comes before resolution/reason checks.
    assert_eq!(
        store
            .propose_status_request(
                by.fence,
                new_request(unknown_step, Status::Open, Some(Resolution::Done), "   "),
            )
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            id: unknown_step.to_string(),
        }),
        "{case}: unknown step is NotFound before payload checks"
    );
    assert_eq!(
        store
            .propose_status_request(
                StepFence::Lease(Uuid::now_v7()),
                new_request(by.step, Status::Blocked, None, "waiting"),
            )
            .await,
        Err(StoreError::Fenced { step: by.step }),
        "{case}: wrong lease owner is Fenced"
    );
    assert_eq!(
        store
            .propose_status_request(
                StepFence::Unleased,
                new_request(by.step, Status::Blocked, None, "waiting"),
            )
            .await,
        Err(StoreError::Fenced { step: by.step }),
        "{case}: unleased on leased run is Fenced"
    );

    // Chat run step (no item) fails with status_request_needs_an_item_run before payload checks.
    let chat_run = RunId::new();
    let chat_step = StepId::new();
    WriteStore::start_chat_run(
        store,
        &ChatRunSpec {
            run_id: chat_run,
            step_id: chat_step,
            project_id: ids::PROJECT_HTUI,
            target_box_id: ids::BOX,
            started_by: ids::USER,
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            started_at: Utc::now(),
            phase_name: "chat".to_owned(),
        },
    )
    .await
    .expect(case);
    assert_refused(
        case,
        store
            .propose_status_request(
                StepFence::Unleased,
                new_request(chat_step, Status::Open, Some(Resolution::Done), ""),
            )
            .await,
        &status_request_needs_an_item_run(),
        "chat run cannot propose",
    );

    // Proposing does not mutate item.status, item.resolution, item.version, or item_note.
    let before_item = ReadStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
        .expect(case);
    let before_notes = ReadStore::notes(store, ids::HTUI_ANA_2).await.expect(case);
    let req = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Blocked, None, "need confirmation"),
        )
        .await
        .expect(case);
    assert_eq!(req.item_id, ids::HTUI_ANA_2);
    assert_eq!(req.run_id, by.run);
    assert_eq!(req.step_id, Some(by.step));
    assert_eq!(req.requested_status, Status::Blocked);
    assert_eq!(req.resolution, None);
    assert_eq!(req.reason, "need confirmation");
    assert_eq!(req.status, DraftStatus::Pending);
    assert_eq!(req.decided_by, None);
    assert_eq!(req.decided_at, None);
    assert_eq!(req.decision_reason, None);

    let after_item = ReadStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
        .expect(case);
    let after_notes = ReadStore::notes(store, ids::HTUI_ANA_2).await.expect(case);
    assert_eq!(after_item.status, before_item.status);
    assert_eq!(after_item.resolution, before_item.resolution);
    assert_eq!(after_item.version, before_item.version);
    assert_eq!(after_notes, before_notes);
}

async fn propose_status_request_checks_resolution_and_reason<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "propose_status_request_checks_resolution_and_reason";
    let by = ana_2(case, store).await;

    // Resolution with non-closed comes before reason check.
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Open, Some(Resolution::Done), "   "),
            )
            .await,
        &status_request_resolution_needs_closed(),
        "open with resolution",
    );
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Blocked, Some(Resolution::Rejected), "why"),
            )
            .await,
        &status_request_resolution_needs_closed(),
        "blocked with resolution",
    );

    // Reason checks: blank, NUL, > 2048 bytes.
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Open, None, "  \t\n "),
            )
            .await,
        &status_request_reason_refusal(" ").expect("blank refusal"),
        "blank reason",
    );
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Open, None, "bad\0reason"),
            )
            .await,
        &status_request_reason_refusal("bad\0reason").expect("nul refusal"),
        "nul reason",
    );
    let too_long = "x".repeat(STATUS_REQUEST_REASON_MAX + 1);
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Open, None, &too_long),
            )
            .await,
        &status_request_reason_refusal(&too_long).expect("cap refusal"),
        "reason over 2048 bytes",
    );

    // Trimmed 2048 bytes with surrounding spaces is accepted and stored trimmed.
    let at_cap = "x".repeat(STATUS_REQUEST_REASON_MAX);
    let padded = format!("  {at_cap}  ");
    let closed_no_res = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Closed, None, &padded),
        )
        .await
        .expect(case);
    assert_eq!(closed_no_res.requested_status, Status::Closed);
    assert_eq!(closed_no_res.resolution, None);
    assert_eq!(closed_no_res.reason, at_cap);

    // Closed with resolution is accepted.
    let closed_with_res = store
        .propose_status_request(
            by.fence,
            new_request(
                by.step,
                Status::Closed,
                Some(Resolution::Concluded),
                "  done via check  ",
            ),
        )
        .await
        .expect(case);
    assert_eq!(closed_with_res.requested_status, Status::Closed);
    assert_eq!(closed_with_res.resolution, Some(Resolution::Concluded));
    assert_eq!(closed_with_res.reason, "done via check");

    assert_eq!(
        store.run_status_requests(by.run).await.expect(case).len(),
        2,
        "{case}: refused proposals wrote nothing"
    );
}

async fn propose_status_request_caps_a_run_at_twenty<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "propose_status_request_caps_a_run_at_twenty";
    let by = ana_2(case, store).await;
    for i in 0..STATUS_REQUESTS_PER_RUN {
        let req = store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Blocked, None, &format!("reason {i}")),
            )
            .await
            .unwrap_or_else(|err| panic!("{case}: proposal {i}: {err}"));
        if i % 3 == 0 {
            store
                .reject_status_request(req.id, ids::USER, None)
                .await
                .expect(case);
        } else if i % 3 == 1 {
            store
                .accept_status_request(req.id, ids::USER)
                .await
                .expect(case);
        }
    }

    // Payload checks still precede the cap check.
    assert_refused(
        case,
        store
            .propose_status_request(by.fence, new_request(by.step, Status::Blocked, None, "   "))
            .await,
        &status_request_reason_refusal("   ").expect("blank refusal"),
        "reason check precedes cap",
    );

    // 21st valid request is refused with cap reached.
    assert_refused(
        case,
        store
            .propose_status_request(
                by.fence,
                new_request(by.step, Status::Blocked, None, "twenty-first"),
            )
            .await,
        &status_request_cap_reached(),
        "twenty-first request refused",
    );

    // Another run can still propose.
    let other = proposer(case, store, ids::PROJECT_AGY, ids::AGY_ANA_1, true).await;
    store
        .propose_status_request(
            other.fence,
            new_request(other.step, Status::Open, None, "other run"),
        )
        .await
        .expect(case);
}

async fn run_and_item_status_request_queries_and_single_read<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "run_and_item_status_request_queries_and_single_read";
    let ana = ana_2(case, store).await;
    let agy = proposer(case, store, ids::PROJECT_AGY, ids::AGY_ANA_1, true).await;

    let r1 = store
        .propose_status_request(
            ana.fence,
            new_request(ana.step, Status::Blocked, None, "first"),
        )
        .await
        .expect(case);
    let r2 = store
        .propose_status_request(
            ana.fence,
            new_request(ana.step, Status::Open, None, "second"),
        )
        .await
        .expect(case);
    let r3 = store
        .propose_status_request(
            ana.fence,
            new_request(ana.step, Status::Closed, Some(Resolution::Done), "third"),
        )
        .await
        .expect(case);
    let r_other = store
        .propose_status_request(
            agy.fence,
            new_request(agy.step, Status::Blocked, None, "agy"),
        )
        .await
        .expect(case);

    let r1 = store
        .accept_status_request(r1.id, ids::USER)
        .await
        .expect(case);
    let r2 = store
        .reject_status_request(r2.id, ids::USER, Some("no".to_owned()))
        .await
        .expect(case);

    // single read
    assert_eq!(
        store.status_request(r1.id).await.expect(case),
        Some(r1.clone())
    );
    assert_eq!(
        store.status_request(r2.id).await.expect(case),
        Some(r2.clone())
    );
    assert_eq!(
        store.status_request(r3.id).await.expect(case),
        Some(r3.clone())
    );
    assert_eq!(
        store
            .status_request(StatusRequestId::new())
            .await
            .expect(case),
        None
    );

    // run_status_requests returns all statuses of `ana.run`, ordered by (created_at, id).
    let mut expected_run = vec![r1, r2, r3.clone()];
    expected_run.sort_by_key(|row| (row.created_at, row.id));
    assert_eq!(
        store.run_status_requests(ana.run).await.expect(case),
        expected_run
    );
    assert_eq!(
        store.run_status_requests(agy.run).await.expect(case),
        vec![r_other.clone()]
    );

    // item_pending_status_requests returns only pending requests of that item, ordered by (created_at, id).
    let r4 = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Blocked, None, "ana1"),
        )
        .await
        .expect(case);
    assert_eq!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_2)
            .await
            .expect(case),
        vec![r3]
    );
    assert_eq!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_1)
            .await
            .expect(case),
        vec![r4]
    );
    assert_eq!(
        store
            .item_pending_status_requests(ids::AGY_ANA_1)
            .await
            .expect(case),
        vec![r_other]
    );
}

async fn pending_status_requests_lists_the_scope_with_slot_and_order<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "pending_status_requests_lists_the_scope_with_slot_and_order";
    let ana = ana_2(case, store).await;
    // Add a sibling step at (0, 1, 1) so the slot is fanned out!
    let fan_step = WriteStore::create_step(
        store,
        NewRunStep {
            id: StepId::new(),
            run_id: ana.run,
            position: 0,
            attempt: 1,
            fanout_index: 1,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        },
    )
    .await
    .expect(case)
    .id;
    let agy = proposer(case, store, ids::PROJECT_AGY, ids::AGY_ANA_1, true).await;

    let r1 = store
        .propose_status_request(
            ana.fence,
            new_request(fan_step, Status::Blocked, None, "need review"),
        )
        .await
        .expect(case);
    let r2 = store
        .propose_status_request(
            agy.fence,
            new_request(
                agy.step,
                Status::Closed,
                Some(Resolution::Concluded),
                "finished",
            ),
        )
        .await
        .expect(case);
    let r_decided = store
        .propose_status_request(
            ana.fence,
            new_request(ana.step, Status::Open, None, "decided"),
        )
        .await
        .expect(case);
    store
        .reject_status_request(r_decided.id, ids::USER, None)
        .await
        .expect(case);

    // Empty scope
    assert!(
        store
            .pending_status_requests(&scope(&[]))
            .await
            .expect(case)
            .is_empty()
    );

    // Scope with htui only
    let htui_only = store
        .pending_status_requests(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(case);
    assert_eq!(htui_only.len(), 1);
    let row = &htui_only[0];
    assert_eq!(row.item, ids::HTUI_ANA_2);
    assert_eq!(row.project, ids::PROJECT_HTUI);
    assert_eq!(row.item_key, "ANA-2");
    assert_eq!(row.key_prefix, "ANA");
    assert_eq!(row.key_number, 2);
    assert_eq!(row.run_id, ana.run);
    assert_eq!(row.step_id, Some(fan_step));
    assert_eq!(row.step_position, Some(0));
    assert_eq!(row.step_attempt, Some(1));
    assert_eq!(row.step_fanout_index, Some(1));
    assert!(row.step_fanned);
    assert_eq!(row.phase_name, "implement");
    assert_eq!(row.request, r1.id);
    assert_eq!(row.requested_status, Status::Blocked);
    assert_eq!(row.resolution, None);
    assert_eq!(row.reason, "need review");
    assert_eq!(row.created_at, r1.created_at);

    // Scope with both htui and agy: canonical order (created_at, request)
    let both = store
        .pending_status_requests(&scope(&[ids::PROJECT_AGY, ids::PROJECT_HTUI]))
        .await
        .expect(case);
    assert_eq!(both.len(), 2);
    let mut expected = both.clone();
    WaitingStatusRequest::sort_canonical(&mut expected);
    assert_eq!(both, expected);
    assert!(both.iter().any(|w| w.request == r1.id && w.step_fanned));
    assert!(both.iter().any(|w| w.request == r2.id && !w.step_fanned));
}

async fn accept_status_request_transitions_open_and_blocked<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "accept_status_request_transitions_open_and_blocked";
    let missing = StatusRequestId::new();
    assert_eq!(
        store.accept_status_request(missing, ids::USER).await,
        Err(StoreError::NotFound {
            entity: "status_request",
            id: missing.to_string(),
        })
    );

    let by = ana_2(case, store).await;
    let before = ReadStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
        .expect(case);
    assert_eq!(before.status, Status::Open);

    // Open -> Blocked
    let to_blocked = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Blocked, None, "wait on external"),
        )
        .await
        .expect(case);
    let accepted = store
        .accept_status_request(to_blocked.id, ids::USER)
        .await
        .expect(case);
    assert_eq!(accepted.status, DraftStatus::Accepted);
    assert_eq!(accepted.decided_by, Some(ids::USER));
    assert!(accepted.decided_at.is_some());
    assert_eq!(accepted.decision_reason, None);

    let mid = ReadStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
        .expect(case);
    assert_eq!(mid.status, Status::Blocked);
    assert_eq!(mid.version, before.version, "{case}: no version bump");

    // Re-accepting is refused with status_request_decided(Accepted)
    assert_refused(
        case,
        store.accept_status_request(to_blocked.id, ids::USER).await,
        &status_request_decided(DraftStatus::Accepted),
        "already accepted",
    );

    // Blocked -> Open
    let to_open = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Open, None, "unblocked"),
        )
        .await
        .expect(case);
    let accepted_open = store
        .accept_status_request(to_open.id, ids::USER)
        .await
        .expect(case);
    assert_eq!(accepted_open.status, DraftStatus::Accepted);
    let after = ReadStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(case)
        .expect(case);
    assert_eq!(after.status, Status::Open);
    assert_eq!(
        after.version, before.version,
        "{case}: still no version bump"
    );

    // Same status (Open -> Open) succeeds and marks accepted.
    let same = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Open, None, "still open"),
        )
        .await
        .expect(case);
    let accepted_same = store
        .accept_status_request(same.id, ids::USER)
        .await
        .expect(case);
    assert_eq!(accepted_same.status, DraftStatus::Accepted);
}

async fn accept_status_request_refuses_closed_and_closed_items_in_order<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "accept_status_request_refuses_closed_and_closed_items_in_order";
    // Close ANA-1 first.
    let accept = ana_1_accept(case, store, Some(Resolution::Done)).await;
    WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, ana_1_summary(), &[])
        .await
        .expect(case);

    // Propose both a Closed request and an Open request from ANA-1's done unleased step.
    let closed_req = store
        .propose_status_request(
            ANA_1.fence,
            new_request(
                ANA_1.step,
                Status::Closed,
                Some(Resolution::Done),
                "close please",
            ),
        )
        .await
        .expect(case);
    let open_req = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Open, None, "reopen please"),
        )
        .await
        .expect(case);

    // Closed requested_status is refused BEFORE item.status == Closed!
    assert_refused(
        case,
        store.accept_status_request(closed_req.id, ids::USER).await,
        &status_request_accept_closed(),
        "closed status request refused before closed item check",
    );
    // Open/Blocked on a closed item is refused with status_request_item_closed(&item.key).
    assert_refused(
        case,
        store.accept_status_request(open_req.id, ids::USER).await,
        &status_request_item_closed("ANA-1"),
        "closed item refused",
    );

    // Both stay pending.
    assert_eq!(
        store
            .status_request(closed_req.id)
            .await
            .expect(case)
            .expect(case)
            .status,
        DraftStatus::Pending
    );
    assert_eq!(
        store
            .status_request(open_req.id)
            .await
            .expect(case)
            .expect(case)
            .status,
        DraftStatus::Pending
    );
}

async fn reject_status_request_records_who_and_why_for_any_requested_status<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "reject_status_request_records_who_and_why_for_any_requested_status";
    let missing = StatusRequestId::new();
    assert_eq!(
        store.reject_status_request(missing, ids::USER, None).await,
        Err(StoreError::NotFound {
            entity: "status_request",
            id: missing.to_string(),
        })
    );

    let by = ana_2(case, store).await;
    let r_open = store
        .propose_status_request(by.fence, new_request(by.step, Status::Open, None, "open"))
        .await
        .expect(case);
    let r_blocked = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Blocked, None, "blocked"),
        )
        .await
        .expect(case);
    let r_closed = store
        .propose_status_request(
            by.fence,
            new_request(by.step, Status::Closed, Some(Resolution::Done), "closed"),
        )
        .await
        .expect(case);

    // NUL and >1024 decision_reason refused, leaving request pending.
    assert_refused(
        case,
        store
            .reject_status_request(r_open.id, ids::USER, Some("bad\0why".to_owned()))
            .await,
        &status_request_decision_reason_refusal("bad\0why").expect("nul"),
        "nul decision reason",
    );
    let over = "x".repeat(DRAFT_REASON_MAX + 1);
    assert_refused(
        case,
        store
            .reject_status_request(r_open.id, ids::USER, Some(over.clone()))
            .await,
        &status_request_decision_reason_refusal(&over).expect("over cap"),
        "over cap decision reason",
    );
    assert_eq!(
        store
            .status_request(r_open.id)
            .await
            .expect(case)
            .expect(case)
            .status,
        DraftStatus::Pending
    );

    // Blank reason stored as None.
    let rej_open = store
        .reject_status_request(r_open.id, ids::USER, Some("  \n\t ".to_owned()))
        .await
        .expect(case);
    assert_eq!(rej_open.status, DraftStatus::Rejected);
    assert_eq!(rej_open.decided_by, Some(ids::USER));
    assert!(rej_open.decided_at.is_some());
    assert_eq!(rej_open.decision_reason, None);

    // At-cap padded reason stored trimmed.
    let at_cap = "y".repeat(DRAFT_REASON_MAX);
    let rej_blocked = store
        .reject_status_request(r_blocked.id, ids::USER, Some(format!("  {at_cap}  ")))
        .await
        .expect(case);
    assert_eq!(rej_blocked.status, DraftStatus::Rejected);
    assert_eq!(rej_blocked.decision_reason, Some(at_cap));

    // Works for Closed too.
    let rej_closed = store
        .reject_status_request(r_closed.id, ids::USER, Some("not ready".to_owned()))
        .await
        .expect(case);
    assert_eq!(rej_closed.status, DraftStatus::Rejected);
    assert_eq!(rej_closed.decision_reason, Some("not ready".to_owned()));

    // Already decided refuses reject and accept.
    assert_refused(
        case,
        store
            .reject_status_request(r_closed.id, ids::USER, None)
            .await,
        &status_request_decided(DraftStatus::Rejected),
        "reject twice",
    );
    assert_refused(
        case,
        store.accept_status_request(r_closed.id, ids::USER).await,
        &status_request_decided(DraftStatus::Rejected),
        "accept after reject",
    );
}

async fn close_out_settles_pending_status_requests_atomically<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "close_out_settles_pending_status_requests_atomically";
    let exact = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Closed, Some(Resolution::Done), "done"),
        )
        .await
        .expect(case);
    let wildcard = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Closed, None, "close any"),
        )
        .await
        .expect(case);
    let mismatch = store
        .propose_status_request(
            ANA_1.fence,
            new_request(
                ANA_1.step,
                Status::Closed,
                Some(Resolution::Concluded),
                "concluded",
            ),
        )
        .await
        .expect(case);
    let blocked = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Blocked, None, "need input"),
        )
        .await
        .expect(case);
    let open = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Open, None, "keep open"),
        )
        .await
        .expect(case);
    let prior_rejected = store
        .propose_status_request(
            ANA_1.fence,
            new_request(ANA_1.step, Status::Closed, None, "prior"),
        )
        .await
        .expect(case);
    let prior_rejected = store
        .reject_status_request(prior_rejected.id, ids::USER, Some("old reason".to_owned()))
        .await
        .expect(case);

    // Refused close-out settles nothing.
    let accept = ana_1_accept(case, store, Some(Resolution::Done)).await;
    let mut bad_summary = ana_1_summary();
    bad_summary.kind = "research".to_owned();
    assert_constraint(
        case,
        WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, bad_summary, &[]).await,
        "refused close-out",
    );
    assert_eq!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_1)
            .await
            .expect(case)
            .len(),
        5,
        "{case}: all five stay pending after refused close-out"
    );

    // Accepted close-out as Done settles all five atomically.
    WriteStore::close_out_accepted(store, ids::HTUI_ANA_1, &accept, ana_1_summary(), &[])
        .await
        .expect(case);

    assert!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_1)
            .await
            .expect(case)
            .is_empty()
    );

    let read = async |id: StatusRequestId| -> StatusRequest {
        store.status_request(id).await.expect(case).expect(case)
    };
    let exact = read(exact.id).await;
    let wildcard = read(wildcard.id).await;
    let mismatch = read(mismatch.id).await;
    let blocked = read(blocked.id).await;
    let open = read(open.id).await;
    let prior_after = read(prior_rejected.id).await;

    for accepted in [exact, wildcard] {
        assert_eq!(accepted.status, DraftStatus::Accepted);
        assert_eq!(accepted.decided_by, Some(ids::USER));
        assert!(accepted.decided_at.is_some());
        assert_eq!(accepted.decision_reason, None);
    }
    for rejected in [mismatch, blocked, open] {
        assert_eq!(rejected.status, DraftStatus::Rejected);
        assert_eq!(rejected.decided_by, Some(ids::USER));
        assert!(rejected.decided_at.is_some());
        assert_eq!(
            rejected.decision_reason.as_deref(),
            Some("item closed as done")
        );
    }
    assert_eq!(
        prior_after, prior_rejected,
        "{case}: previously decided request is untouched"
    );
}

async fn deleting_a_project_drops_its_status_requests<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let case = "deleting_a_project_drops_its_status_requests";
    let htui = ana_2(case, store).await;
    let agy = proposer(case, store, ids::PROJECT_AGY, ids::AGY_ANA_1, true).await;

    let doomed = store
        .propose_status_request(
            htui.fence,
            new_request(htui.step, Status::Blocked, None, "htui req"),
        )
        .await
        .expect(case);
    let survivor = store
        .propose_status_request(
            agy.fence,
            new_request(agy.step, Status::Blocked, None, "agy req"),
        )
        .await
        .expect(case);

    WriteStore::delete_project(store, ids::PROJECT_HTUI)
        .await
        .expect(case);

    assert_eq!(store.status_request(doomed.id).await.expect(case), None);
    assert!(
        store
            .run_status_requests(htui.run)
            .await
            .expect(case)
            .is_empty()
    );
    assert!(
        store
            .item_pending_status_requests(ids::HTUI_ANA_2)
            .await
            .expect(case)
            .is_empty()
    );
    assert_eq!(
        store.status_request(survivor.id).await.expect(case),
        Some(survivor.clone())
    );
    let waiting = store
        .pending_status_requests(&scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]))
        .await
        .expect(case);
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].request, survivor.id);
}
