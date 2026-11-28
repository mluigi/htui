//! The `citations` topic of `coordinator_conformance`.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-136 M2 T3: citation proposals (S3-S5, D6)
// ------------------------------------------------------------------------------------------

/// The requirement `id` as it stands.
pub(super) async fn head_of<S>(case: &str, store: &S, id: RequirementId) -> Requirement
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
pub(super) fn reconfirm_of(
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
pub(super) fn amend_of(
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
pub(super) fn assert_no_citation<T: core::fmt::Debug>(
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
pub(super) fn a_new_requirement(by: Proposer, body: &str) -> NewRequirementDraft {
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
pub(super) async fn a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation<S>(store: &S)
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
pub(super) async fn a_citation_proposal_names_a_live_suspect_citation_at_its_head<S>(store: &S)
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
pub(super) async fn an_amend_proposal_writes_its_requirement_draft_in_the_same_write<S>(store: &S)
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
pub(super) async fn accepting_a_coordinator_amend_decides_it_for_the_item<S>(store: &S)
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
pub(super) async fn close_out_settles_the_items_citation_proposals<S>(store: &S)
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
pub(super) async fn close_out_accepts_a_reconfirm_only_at_the_version_it_was_read_at<S>(store: &S)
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
