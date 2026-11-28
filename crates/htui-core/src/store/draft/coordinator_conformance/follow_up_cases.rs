//! The `follow_up_cases` topic of `coordinator_conformance`.

use super::*;

// ------------------------------------------------------------------------------------------
// Cases
// ------------------------------------------------------------------------------------------

/// S3, S6: a coordinator's turn proposes a follow-up for an item below it: the draft is pending,
/// in the turn's drafts, in that item's follow-ups and no other's; the waiting list shows it with
/// the coordinator as proposer, a scope row's turn under the scope row.
pub(super) async fn a_coordinator_turn_proposes_a_follow_up_for_an_item_below<S>(store: &S)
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
pub(super) async fn a_follow_up_names_an_item_below_its_coordinator<S>(store: &S)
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
pub(super) async fn a_coordinator_turn_may_propose_an_untargeted_draft<S>(store: &S)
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
pub(super) async fn a_coordinator_turn_proposes_a_resolution_for_an_item_below<S>(store: &S)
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
pub(super) async fn close_out_accepts_a_follow_up_proposed_for_the_item<S>(store: &S)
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
pub(super) async fn accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for<S>(store: &S)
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
pub(super) async fn a_coordinator_requirement_draft_is_new_or_split<S>(store: &S)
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
pub(super) async fn deleting_the_item_a_follow_up_is_for_drops_it<S>(store: &S)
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
