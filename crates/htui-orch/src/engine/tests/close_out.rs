//! `close_out`: the preview, the named key, the checklist and the follow-ups it mints.

use super::*;

use htui_core::model::{
    CitationAction, CitationAmend, CitationProposalId, CoordinatorOwner, CoordinatorRunSpec,
    NewCitationProposal, NewStatusRequest, StatusRequestId,
};
use htui_core::store::DraftStore as _;

use crate::closeout;

/// MOD-4 plan D167's first confirmation counts what `CloseOut` would write, and is refused
/// while a run of the item is live.
#[tokio::test]
async fn close_out_preview_counts_what_close_out_writes() {
    let harness = Harness::new().await;
    harness.add_primary_repo().await;
    harness_engine!(harness.orch, engine);
    let (run, _) = started(&harness).await;
    let refused = engine
        .close_out_preview(ids::HTUI_FEAT_3)
        .await
        .expect_err("a live run");
    assert!(
        matches!(refused, EngineError::RunStatus { run: live, .. } if live == run),
        "{refused}"
    );

    for _ in 0..4 {
        let parked = harness
            .orch
            .steps(run)
            .await
            .into_iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: parked.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the artefact is there");
    }
    let preview = engine
        .close_out_preview(ids::HTUI_FEAT_3)
        .await
        .expect("a done item with no live run");
    assert_eq!(
        (
            preview.status,
            preview.finished,
            preview.resolution,
            preview.runs,
            preview.rows,
            preview.version
        ),
        (Status::Open, true, Resolution::Done, 2, 4, 1),
        "the seeded `RUN_2` and this one; one row per step, each committed to the primary; an \
             item whose latest graph run is `done` closes as `done` (MOD-38 plan D6, MOD-144)"
    );
    assert_eq!(
        (preview.duplicate_of, preview.superseded_by),
        (None, Vec::new()),
        "`FEAT-3`'s `origin` and `relates` links are no close-out link (MOD-150 M2 D7)"
    );
}

/// MOD-150 M2: a demo harness whose store also holds `links`, each `(from, kind, to,
/// tombstoned)`, under the harness's own clock.
async fn linked(
    links: &[(
        htui_core::model::ItemId,
        LinkKind,
        htui_core::model::ItemId,
        bool,
    )],
) -> Harness {
    let mut harness = Harness::new().await;
    let mut data = htui_core::fixtures::demo_data();
    data.links.extend(
        links
            .iter()
            .zip(0_i64..)
            .map(|(&(from, kind, to, tombstoned), hour)| {
                let created_at = htui_core::fixtures::demo_at(3, hour);
                let deleted_at = tombstoned.then(|| htui_core::fixtures::demo_at(4, hour));
                ItemLink {
                    from_item_id: from,
                    to_item_id: to,
                    kind,
                    proposed_by_step_id: None,
                    created_at,
                    updated_at: deleted_at.unwrap_or(created_at),
                    deleted_at,
                }
            }),
    );
    harness.orch.store =
        MemStore::from_demo(data).with_clock(std::sync::Arc::new(harness.orch.clock.clone()));
    harness
}

/// MOD-150 M2 D7: the first confirmation names the item's live canonical, qualified when it
/// is another project's, and its live supersessors, sorted; a tombstone is no supersessor.
#[tokio::test]
async fn close_out_preview_names_the_standing_links() {
    let harness = linked(&[
        (
            ids::HTUI_ANA_2,
            LinkKind::Duplicates,
            ids::AGY_FEAT_1,
            false,
        ),
        (
            ids::HTUI_TOOL_1,
            LinkKind::Supersedes,
            ids::HTUI_ANA_2,
            false,
        ),
        (
            ids::HTUI_CLEAN_1,
            LinkKind::Supersedes,
            ids::HTUI_ANA_2,
            false,
        ),
        (
            ids::HTUI_FEAT_1,
            LinkKind::Supersedes,
            ids::HTUI_ANA_2,
            true,
        ),
    ])
    .await;
    harness_engine!(harness.orch, engine);
    let preview = engine
        .close_out_preview(ids::HTUI_ANA_2)
        .await
        .expect("an open item with no run");
    assert_eq!(
        (preview.duplicate_of.as_deref(), preview.superseded_by),
        (
            Some("agy:FEAT-1"),
            vec!["CLEAN-1".to_owned(), "TOOL-1".to_owned()]
        )
    );
}

/// `item`'s live links of `kind` as `(from, to)`, read through the store.
async fn live_links(
    harness: &Harness,
    item: htui_core::model::ItemId,
    kind: LinkKind,
) -> Vec<(htui_core::model::ItemId, htui_core::model::ItemId)> {
    harness
        .orch
        .store
        .links(item, 1)
        .await
        .expect("MemStore never fails a read")
        .edges
        .into_iter()
        .filter(|edge| edge.kind == kind)
        .map(|edge| (edge.from_item_id, edge.to_item_id))
        .collect()
}

/// MOD-150 M2 D7: `CloseOut`'s `names` is a key of the item's project, resolved by the engine
/// and recorded by the store as `item -duplicates-> named`.
#[tokio::test]
async fn close_out_records_the_named_key() {
    let harness = Harness::new().await;
    let outcome = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_2,
            resolution: Resolution::Duplicate,
            names: Some("FEAT-1".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect("`FEAT-1` is an item of `htui`");
    assert!(
        matches!(outcome, CommandOutcome::ClosedOut { item, .. } if item == ids::HTUI_ANA_2),
        "{outcome:?}"
    );
    assert_eq!(
        live_links(&harness, ids::HTUI_ANA_2, LinkKind::Duplicates).await,
        [(ids::HTUI_ANA_2, ids::HTUI_FEAT_1)]
    );
    let row = harness.orch.item(ids::HTUI_ANA_2).await;
    assert_eq!(
        (row.status, row.resolution),
        (Status::Closed, Some(Resolution::Duplicate))
    );
}

/// MOD-150 M2 D7: a qualified `slug:KEY` resolves in its own project, here a supersessor in
/// `agy`: `named -supersedes-> item`.
#[tokio::test]
async fn close_out_resolves_a_qualified_key() {
    let harness = Harness::new().await;
    harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_2,
            resolution: Resolution::Superseded,
            names: Some("agy:FIX-1".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect("`agy` shares the `platform` workspace with `htui`");
    assert_eq!(
        live_links(&harness, ids::HTUI_ANA_2, LinkKind::Supersedes).await,
        [(ids::AGY_FIX_1, ids::HTUI_ANA_2)]
    );
}

/// MOD-150 M2 D7: a key no item holds, unqualified or under an unknown slug, is the store's
/// `NotFound` naming the key as typed, and nothing is written: no summary, no link, the item
/// still open.
#[tokio::test]
async fn close_out_refuses_an_unknown_key_and_writes_nothing() {
    let harness = Harness::new().await;
    for key in ["FEAT-99", "nowhere:FEAT-1"] {
        let refused = harness
            .dispatch(Command::CloseOut {
                item: ids::HTUI_ANA_2,
                resolution: Resolution::Duplicate,
                names: Some(key.to_owned()),
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            })
            .await
            .expect_err("no item holds the key");
        assert!(
            matches!(
                &refused,
                EngineError::Store(htui_core::store::StoreError::NotFound {
                    entity: "item",
                    id,
                }) if id == key
            ),
            "{key}: {refused}"
        );
    }
    let row = harness.orch.item(ids::HTUI_ANA_2).await;
    assert_eq!((row.status, row.resolution), (Status::Open, None));
    assert!(
        harness
            .orch
            .store
            .documents(ids::HTUI_ANA_2)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .all(|head| head.kind != "summary")
    );
    assert!(
        live_links(&harness, ids::HTUI_ANA_2, LinkKind::Duplicates)
            .await
            .is_empty()
    );
}

/// MOD-150 M2 review L5: a resolution that records no link refuses a name with the store's
/// `close_out_names_no_link`, before the key is looked up: an unknown key answers that
/// refusal, not `NotFound`, as a known one does, and nothing is written.
#[tokio::test]
async fn close_out_refuses_a_name_on_a_linkless_resolution_before_the_lookup() {
    let harness = Harness::new().await;
    for key in ["FEAT-99", "FEAT-1"] {
        let refused = harness
            .dispatch(Command::CloseOut {
                item: ids::HTUI_ANA_2,
                resolution: Resolution::Withdrawn,
                names: Some(key.to_owned()),
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            })
            .await
            .expect_err("`withdrawn` names no item");
        assert!(
            matches!(
                &refused,
                EngineError::Store(htui_core::store::StoreError::Constraint(why))
                    if *why == htui_core::store::traits::close_out_names_no_link(
                        Resolution::Withdrawn
                    )
            ),
            "{key}: {refused}"
        );
    }
    // The close-out law still answers first, as both stores order it (D2): an open,
    // unfinished item does not close as `done`, named or not.
    let refused = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_2,
            resolution: Resolution::Done,
            names: Some("FEAT-99".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect_err("an open item does not close as `done`");
    assert!(
        matches!(
            &refused,
            EngineError::Store(htui_core::store::StoreError::Constraint(why))
                if *why == htui_core::store::traits::resolution_not_closable(
                    ids::HTUI_ANA_2,
                    ItemState::Open,
                    Resolution::Done,
                )
        ),
        "the law's sentence, not the name's: {refused}"
    );
    let row = harness.orch.item(ids::HTUI_ANA_2).await;
    assert_eq!((row.status, row.resolution), (Status::Open, None));
}

/// MOD-135 M1 S4: `FEAT-3` freed and walked `done` over its primary `push` repo, whose landing
/// failed: the run's one record stays `pending`. Answers the run and the repo.
async fn unlanded_feat_3(harness: &Harness) -> (htui_core::model::RunId, RepoId) {
    use htui_core::model::{IntegrateMode, IntegrationState, RepoPatch};

    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never)
        .await;
    harness
        .orch
        .script("review", 1, ScriptedStep::review("approve", "fine"));
    let repo = RepoId::new();
    let row = harness
        .orch
        .store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: Some("https://forge.example/o/htui.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let moved = harness
        .orch
        .store
        .update_repo(
            repo,
            row.updated_at,
            RepoPatch {
                integrate: Some(Some(IntegrateMode::Push)),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(moved, CasOutcome::Applied(_)), "{moved:?}");
    // An isolator error leaves the record `pending` and the walk still rests `done`.
    harness.orch.isolator.fail_land(IsolateError::Git(
        "git push timed out after 120s".to_owned(),
    ));
    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: Some(vec![repo]),
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(rest.run, RunStatus::Done);
    let records = harness
        .orch
        .store
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| record.state)
            .collect::<Vec<_>>(),
        [IntegrationState::Pending]
    );
    (run, repo)
}

/// MOD-135 M1 S4: the engine's pre-check for a name on a linkless resolution asks the
/// close-out law's landed-work question before the name's, as the store orders them: a done
/// run whose record is still `pending` answers `close_out_needs_landed_work`, not
/// `close_out_names_no_link`, and nothing is written.
#[tokio::test]
async fn close_out_refuses_unlanded_work_before_a_name() {
    use htui_core::model::IntegrationState;

    let harness = Harness::new().await;
    let (run, repo) = unlanded_feat_3(&harness).await;

    let refused = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_FEAT_3,
            resolution: Resolution::Done,
            names: Some("FEAT-99".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect_err("unlanded work does not close as `done`");
    let expected = htui_core::store::traits::close_out_needs_landed_work(
        ids::HTUI_FEAT_3,
        Resolution::Done,
        run,
        &[(repo, IntegrationState::Pending)],
    );
    assert!(
        matches!(
            &refused,
            EngineError::Store(htui_core::store::StoreError::Constraint(why))
                if *why == expected
        ),
        "the landed-work sentence, not the name's: {refused}"
    );
    let row = harness.orch.item(ids::HTUI_FEAT_3).await;
    assert_eq!(
        (row.status, row.resolution, row.closed_at),
        (Status::Open, None, None)
    );
    assert!(
        harness
            .orch
            .store
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .all(|head| head.kind != "summary"),
        "no summary is written"
    );
}

/// `HTUI_ANA_1`'s fixture citation of `R-ENT-1`, suspect since `ANA-2` amended it.
async fn ana_1_ent_1(harness: &Harness) -> htui_core::model::ItemCitation {
    harness
        .orch
        .store
        .item_requirements(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|citation| citation.requirement.id == ids::REQ_ENT_1)
        .expect("`ANA-1` cites `R-ENT-1`")
}

/// `HTUI_ANA_1`'s `summary` documents.
async fn summaries_of_ana_1(harness: &Harness) -> usize {
    harness
        .orch
        .store
        .documents(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read")
        .iter()
        .filter(|head| head.kind == "summary")
        .count()
}

/// `CloseOut` of `HTUI_ANA_1` at its checklist's proposal, re-confirming `reconfirm`.
async fn close_ana_1(
    harness: &Harness,
    reconfirm: Vec<htui_core::model::AcceptedReconfirm>,
) -> Result<CommandOutcome, EngineError> {
    let checklist = harness
        .orch
        .store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read");
    harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_1,
            resolution: checklist.proposed,
            names: None,
            reconfirm,
            follow_ups: Vec::new(),
        })
        .await
}

/// MOD-135 M2 D1: the preview carries the store's checklist whole, the fixture's suspect
/// `R-ENT-1` citation among it, and starts on its proposal.
#[tokio::test]
async fn close_out_preview_carries_the_checklist() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    let checklist = harness
        .orch
        .store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(preview.checklist, checklist);
    assert_eq!(
        checklist
            .suspect
            .iter()
            .map(|citation| citation.requirement.id)
            .collect::<Vec<_>>(),
        [ids::REQ_ENT_1]
    );
    assert_eq!(
        (preview.resolution, preview.finished),
        (checklist.proposed, checklist.finished)
    );
}

/// MOD-135 M2 D1: over a done run whose record is still `pending`, the preview proposes
/// `withdrawn` and offers neither success resolution.
#[tokio::test]
async fn close_out_preview_proposes_withdrawn_over_unlanded_work() {
    let harness = Harness::new().await;
    unlanded_feat_3(&harness).await;
    harness_engine!(harness.orch, engine);
    let preview = engine
        .close_out_preview(ids::HTUI_FEAT_3)
        .await
        .expect("a done item with no live run");
    assert_eq!(
        (preview.resolution, preview.finished),
        (Resolution::Withdrawn, true)
    );
    assert!(
        !preview.checklist.closable.contains(&Resolution::Done)
            && !preview.checklist.closable.contains(&Resolution::Concluded),
        "{:?}",
        preview.checklist.closable
    );
}

/// MOD-135 M2 D2: `CloseOut`'s `reconfirm` re-stamps each accepted citation at the version
/// shown, in the close-out's transaction.
#[tokio::test]
async fn close_out_reconfirms_the_accepted_citations() {
    let harness = Harness::new().await;
    let ent_1 = ana_1_ent_1(&harness).await;
    assert!(ent_1.suspect, "the fixture's suspect citation");
    let outcome = close_ana_1(
        &harness,
        vec![htui_core::model::AcceptedReconfirm {
            requirement: ids::REQ_ENT_1,
            kind: htui_core::model::CitationKind::Addresses,
            version: ent_1.requirement.version,
        }],
    )
    .await
    .expect("the citation is at the version shown");
    assert!(
        matches!(outcome, CommandOutcome::ClosedOut { item, .. } if item == ids::HTUI_ANA_1),
        "{outcome:?}"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_ANA_1).await.status,
        Status::Closed
    );
    let after = ana_1_ent_1(&harness).await;
    assert_eq!(
        (after.suspect, after.requirement_version),
        (false, ent_1.requirement.version)
    );
}

/// MOD-135 M2 D2: nothing re-confirmed leaves the citation suspect; the item still closes.
#[tokio::test]
async fn close_out_without_reconfirm_leaves_citations_suspect() {
    let harness = Harness::new().await;
    let ent_1 = ana_1_ent_1(&harness).await;
    close_ana_1(&harness, Vec::new())
        .await
        .expect("re-confirming is never required");
    assert_eq!(
        harness.orch.item(ids::HTUI_ANA_1).await.status,
        Status::Closed
    );
    assert_eq!(
        ana_1_ent_1(&harness).await,
        ent_1,
        "still suspect, unstamped"
    );
}

/// MOD-135 M2 D6: a re-confirmation at a version the requirement no longer has is the
/// store's `reconfirm_saw_another_version`, and nothing is written.
#[tokio::test]
async fn close_out_refuses_a_stale_reconfirm_and_writes_nothing() {
    let harness = Harness::new().await;
    let ent_1 = ana_1_ent_1(&harness).await;
    let summaries = summaries_of_ana_1(&harness).await;
    let now = ent_1.requirement.version;
    let refused = close_ana_1(
        &harness,
        vec![htui_core::model::AcceptedReconfirm {
            requirement: ids::REQ_ENT_1,
            kind: htui_core::model::CitationKind::Addresses,
            version: now - 1,
        }],
    )
    .await
    .expect_err("the requirement moved on");
    let expected = htui_core::store::traits::reconfirm_saw_another_version(
        &ent_1.requirement.key,
        htui_core::model::CitationKind::Addresses,
        now - 1,
        now,
    );
    assert!(
        matches!(
            &refused,
            EngineError::Store(htui_core::store::StoreError::Constraint(why))
                if *why == expected
        ),
        "{refused}"
    );
    let row = harness.orch.item(ids::HTUI_ANA_1).await;
    assert_eq!((row.status, row.resolution), (Status::Open, None));
    assert_eq!(summaries_of_ana_1(&harness).await, summaries, "no summary");
    assert_eq!(ana_1_ent_1(&harness).await, ent_1, "the citation unchanged");
}

/// MOD-135 M3: a pending draft proposed by `step` (of a lease-less run) targeting `htui`
/// `FEAT`, titled `title`.
async fn proposed_by(harness: &Harness, step: StepId, title: &str) -> htui_core::model::Draft {
    htui_core::store::DraftStore::propose_draft(
        &harness.orch.store,
        StepFence::Unleased,
        htui_core::model::NewDraft {
            id: htui_core::model::DraftId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.to_owned(),
            body: format!("why {title}"),
            step,
        },
    )
    .await
    .expect("the step's run is lease-less and of an item")
}

/// MOD-135 M3: a draft of `HTUI_ANA_1`'s done `RUN_3`, from its research step.
async fn ana_1_follow_up(harness: &Harness, title: &str) -> htui_core::model::Draft {
    proposed_by(harness, ids::STEP_R3_RESEARCH_A, title).await
}

/// MOD-135 M3: a fresh queued run of `HTUI_ANA_2` (`RUN_3`'s snapshot) with one step.
async fn ana_2_step(harness: &Harness) -> StepId {
    let run = htui_core::model::RunId::new();
    harness
        .orch
        .store
        .create_run(htui_core::model::NewRun {
            workspace_id: None,
            id: run,
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: harness.orch.user(),
            graph_snapshot: snapshot_of(harness, ids::RUN_3).await,
            repo_scope: Vec::new(),
            queued_at: harness.orch.clock.now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("MemStore creates the run");
    harness
        .orch
        .store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("MemStore creates the step")
        .id
}

/// `draft`, as the store holds it now.
async fn draft_now(harness: &Harness, draft: htui_core::model::DraftId) -> htui_core::model::Draft {
    htui_core::store::DraftStore::draft(&harness.orch.store, draft)
        .await
        .expect("MemStore never fails a read")
        .expect("the draft exists")
}

/// MOD-135 M3 D1: the preview lists the item's pending follow-ups, by number, with their
/// target slug and kind prefix; a rejected draft and another item's draft are not listed.
#[tokio::test]
async fn close_out_preview_lists_the_items_pending_follow_ups() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let before = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert!(
        before.follow_ups.is_empty(),
        "no draft yet: {:?}",
        before.follow_ups
    );
    let a = ana_1_follow_up(&harness, "follow-up a").await;
    let b = ana_1_follow_up(&harness, "follow-up b").await;
    htui_core::store::DraftStore::reject_draft(&harness.orch.store, b.id, ids::USER, None)
        .await
        .expect("`b` is pending");
    let step = ana_2_step(&harness).await;
    let c = proposed_by(&harness, step, "follow-up c").await;

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview
            .follow_ups
            .iter()
            .map(|follow_up| follow_up.draft.id)
            .collect::<Vec<_>>(),
        [a.id],
        "`b` is rejected and `c` is `ANA-2`'s (c = {:?})",
        c.id
    );
    let follow_up = &preview.follow_ups[0];
    assert_eq!(follow_up.draft, a);
    assert_eq!(
        (
            follow_up.target_slug.as_str(),
            follow_up.kind_prefix.as_deref()
        ),
        ("htui", Some("FEAT"))
    );
    assert!(follow_up.acceptable());
}

/// MOD-154 D6: `close_out_preview` picks the newest pending `Closed` status request, formats
/// `step_label`, and overrides `preview.resolution` when `closable` contains it; `Open` and
/// `Blocked` requests are ignored.
#[tokio::test]
async fn close_out_preview_picks_newest_closed_request_and_overrides_closable_resolution() {
    use htui_core::model::{NewStatusRequest, StatusRequestId};
    use htui_core::store::DraftStore;

    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);

    let older_closed = DraftStore::propose_status_request(
        &harness.orch.store,
        StepFence::Unleased,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Concluded),
            reason: "older conclusion".to_owned(),
            step: ids::STEP_R3_RESEARCH_A,
        },
    )
    .await
    .expect("older closed");
    let newest_closed = DraftStore::propose_status_request(
        &harness.orch.store,
        StepFence::Unleased,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Withdrawn),
            reason: "newest closed wins".to_owned(),
            step: ids::STEP_R3_RESEARCH_A,
        },
    )
    .await
    .expect("newest closed");
    DraftStore::propose_status_request(
        &harness.orch.store,
        StepFence::Unleased,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Blocked,
            resolution: None,
            reason: "newer blocked is ignored".to_owned(),
            step: ids::STEP_R3_RESEARCH_A,
        },
    )
    .await
    .expect("newer blocked");

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("preview");
    assert_eq!(preview.resolution, Resolution::Withdrawn);
    let sr = preview.status_request.expect("status_request");
    assert_ne!(sr.id, older_closed.id);
    assert_eq!(sr.id, newest_closed.id);
    assert_eq!(sr.resolution, Some(Resolution::Withdrawn));
    assert_eq!(sr.reason, "newest closed wins");
    assert_eq!(sr.step_label.as_deref(), Some("research 0.1/0"));
}

/// MOD-154 D6: when the newest pending `Closed` request proposes a resolution that is NOT in
/// `checklist.closable`, `preview.status_request` rides along but `preview.resolution` stays
/// `checklist.proposed` (close-out law is never bypassed).
#[tokio::test]
async fn close_out_preview_keeps_checklist_proposal_when_request_resolution_not_closable() {
    use htui_core::model::{NewStatusRequest, StatusRequestId};
    use htui_core::store::DraftStore;

    let harness = Harness::new().await;
    unlanded_feat_3(&harness).await;
    harness_engine!(harness.orch, engine);

    let runs = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("runs");
    let step = &runs[0].steps[0];
    let req = DraftStore::propose_status_request(
        &harness.orch.store,
        StepFence::Unleased,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Done),
            reason: "done despite unlanded work".to_owned(),
            step: step.id,
        },
    )
    .await
    .expect("propose closed done");

    let preview = engine
        .close_out_preview(ids::HTUI_FEAT_3)
        .await
        .expect("preview");
    assert_eq!(preview.resolution, Resolution::Withdrawn);
    assert_eq!(preview.checklist.proposed, Resolution::Withdrawn);
    let sr = preview.status_request.expect("status_request");
    assert_eq!(sr.id, req.id);
    assert_eq!(sr.resolution, Some(Resolution::Done));
    assert_eq!(sr.reason, "done despite unlanded work");
    assert_eq!(
        sr.step_label.as_deref(),
        Some(format!("{} {}.{}", step.phase_name, step.position, step.attempt).as_str())
    );
}

/// MOD-154 D6: `Open` and `Blocked` pending status requests are ignored by `close_out_preview`.
#[tokio::test]
async fn close_out_preview_ignores_open_and_blocked_requests() {
    use htui_core::model::{NewStatusRequest, StatusRequestId};
    use htui_core::store::DraftStore;

    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);

    for status in [Status::Open, Status::Blocked] {
        DraftStore::propose_status_request(
            &harness.orch.store,
            StepFence::Unleased,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: status,
                resolution: None,
                reason: format!("request {status}"),
                step: ids::STEP_R3_RESEARCH_A,
            },
        )
        .await
        .expect("propose");
    }

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("preview");
    assert_eq!(preview.status_request, None);
    assert_eq!(preview.resolution, preview.checklist.proposed);
}

/// MOD-135 M3 D6: `CloseOut`'s `follow_ups` are minted with the close: the draft accepted by
/// the engine's user, an item of its title, linked `origin` to the closed item.
#[tokio::test]
async fn close_out_mints_the_accepted_follow_ups() {
    let harness = Harness::new().await;
    let a = ana_1_follow_up(&harness, "follow-up a").await;
    let resolution = harness
        .orch
        .store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read")
        .proposed;
    let outcome = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_1,
            resolution,
            names: None,
            reconfirm: vec![],
            follow_ups: vec![a.id],
        })
        .await
        .expect("`a` is pending and `ANA-1`'s");
    assert!(
        matches!(outcome, CommandOutcome::ClosedOut { item, .. } if item == ids::HTUI_ANA_1),
        "{outcome:?}"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_ANA_1).await.status,
        Status::Closed
    );
    let decided = draft_now(&harness, a.id).await;
    assert_eq!(
        (decided.status, decided.decided_by),
        (
            htui_core::model::DraftStatus::Accepted,
            Some(harness.orch.user())
        )
    );
    let minted = decided.item_id.expect("an accepted draft names its item");
    assert_eq!(harness.orch.item(minted).await.title, a.title);
    let links = harness
        .orch
        .store
        .links(minted, 1)
        .await
        .expect("MemStore never fails a read");
    assert!(
        links.edges.iter().any(|edge| edge.kind == LinkKind::Origin
            && edge.from_item_id == minted
            && edge.to_item_id == ids::HTUI_ANA_1),
        "{:?}",
        links.edges
    );
}

/// MOD-135 M3 D4: a follow-up decided since the preview is the store's `draft_decided`, and
/// nothing is written: the item stays open with no new summary.
#[tokio::test]
async fn close_out_refuses_a_decided_follow_up_and_writes_nothing() {
    let harness = Harness::new().await;
    let a = ana_1_follow_up(&harness, "follow-up a").await;
    htui_core::store::DraftStore::reject_draft(&harness.orch.store, a.id, ids::USER, None)
        .await
        .expect("`a` is pending");
    let summaries = summaries_of_ana_1(&harness).await;
    let resolution = harness
        .orch
        .store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read")
        .proposed;
    let refused = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_1,
            resolution,
            names: None,
            reconfirm: vec![],
            follow_ups: vec![a.id],
        })
        .await
        .expect_err("`a` is rejected");
    let expected =
        htui_core::store::draft_decided(a.reference(), htui_core::model::DraftStatus::Rejected);
    assert!(
        matches!(
            &refused,
            EngineError::Store(htui_core::store::StoreError::Constraint(why))
                if *why == expected
        ),
        "{refused}"
    );
    let row = harness.orch.item(ids::HTUI_ANA_1).await;
    assert_eq!((row.status, row.resolution), (Status::Open, None));
    assert_eq!(summaries_of_ana_1(&harness).await, summaries, "no summary");
}

/// MOD-136 M2 T4: a coordinator's turn of `htui`, started as M1's host starts one. Answers its
/// step, which proposes under `StepFence::Unleased`.
async fn coordinator_step(harness: &Harness) -> StepId {
    let spec = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    harness
        .orch
        .store
        .start_coordinator_run(&spec)
        .await
        .expect("the project has no live turn yet");
    spec.step_id
}

/// MOD-136 M2 T4: a follow-up draft `step`'s coordinator turn proposes for `for_item`.
async fn follow_up_for(
    harness: &Harness,
    step: StepId,
    title: &str,
    for_item: htui_core::model::ItemId,
) -> htui_core::model::Draft {
    harness
        .orch
        .store
        .propose_follow_up(
            StepFence::Unleased,
            htui_core::model::NewDraft {
                id: htui_core::model::DraftId::new(),
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: title.to_owned(),
                body: format!("why {title}"),
                step,
            },
            for_item,
        )
        .await
        .expect("the item is open and below the coordinator")
}

/// MOD-136 M2 T4 (S5): a follow-up a coordinator's turn proposed for the item is in the
/// preview's `follow_ups` beside an item run's draft, by number and once; one it proposed for
/// another item, or for no item, is not.
#[tokio::test]
async fn close_out_preview_lists_a_coordinators_follow_up_for_the_item() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let first = follow_up_for(&harness, step, "coordinator first", ids::HTUI_ANA_1).await;
    let second = ana_1_follow_up(&harness, "item run second").await;
    let third = follow_up_for(&harness, step, "coordinator third", ids::HTUI_ANA_1).await;
    let other_item = follow_up_for(&harness, step, "for ANA-2", ids::HTUI_ANA_2).await;
    let untargeted = proposed_by(&harness, step, "for no item").await;
    assert!(
        first.number < second.number && second.number < third.number,
        "numbers are minted in proposal order"
    );

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview
            .follow_ups
            .iter()
            .map(|follow_up| follow_up.draft.id)
            .collect::<Vec<_>>(),
        [first.id, second.id, third.id],
        "the item run's draft and the coordinator's two, by number, once each (not `{:?}` of `ANA-2` \
         nor `{:?}`, which is for no item)",
        other_item.id,
        untargeted.id
    );
    for follow_up in &preview.follow_ups {
        assert_eq!(
            (
                follow_up.target_slug.as_str(),
                follow_up.kind_prefix.as_deref()
            ),
            ("htui", Some("FEAT")),
            "{follow_up:?}"
        );
        assert!(follow_up.acceptable());
    }
}

/// MOD-136 M2 T4 (S5): `CloseOut` accepts a follow-up a coordinator proposed for the item: the
/// draft is decided by the closer, the item it mints is linked `origin` to the closed item.
#[tokio::test]
async fn close_out_mints_a_follow_up_a_coordinator_proposed_for_the_item() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    let draft = follow_up_for(&harness, step, "coordinator follow-up", ids::HTUI_ANA_1).await;
    let resolution = harness
        .orch
        .store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("MemStore never fails a read")
        .proposed;
    let outcome = harness
        .dispatch(Command::CloseOut {
            item: ids::HTUI_ANA_1,
            resolution,
            names: None,
            reconfirm: vec![],
            follow_ups: vec![draft.id],
        })
        .await
        .expect("the draft is pending and proposed for `ANA-1`");
    assert!(
        matches!(outcome, CommandOutcome::ClosedOut { item, .. } if item == ids::HTUI_ANA_1),
        "{outcome:?}"
    );
    let decided = draft_now(&harness, draft.id).await;
    assert_eq!(
        (decided.status, decided.decided_by),
        (
            htui_core::model::DraftStatus::Accepted,
            Some(harness.orch.user())
        )
    );
    let minted = decided.item_id.expect("an accepted draft names its item");
    assert_eq!(harness.orch.item(minted).await.title, draft.title);
    let links = harness
        .orch
        .store
        .links(minted, 1)
        .await
        .expect("MemStore never fails a read");
    assert!(
        links.edges.iter().any(|edge| edge.kind == LinkKind::Origin
            && edge.from_item_id == minted
            && edge.to_item_id == ids::HTUI_ANA_1),
        "{:?}",
        links.edges
    );
}

/// MOD-136 M2 T4 (S5, MOD-154 D6 path): the `closed` request a coordinator's turn proposed for
/// the item is the preview's `status_request` and its `resolution`, as an item run's is.
#[tokio::test]
async fn close_out_preview_proposes_a_coordinators_closed_resolution() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let before = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_ne!(
        before.resolution,
        Resolution::Withdrawn,
        "the checklist proposes another resolution"
    );
    assert!(before.status_request.is_none());

    let request = harness
        .orch
        .store
        .propose_resolution(
            StepFence::Unleased,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Closed,
                resolution: Some(Resolution::Withdrawn),
                reason: "the coordinator saw it superseded".to_owned(),
                step,
            },
            ids::HTUI_ANA_1,
        )
        .await
        .expect("the item is open and below the coordinator");

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(preview.resolution, Resolution::Withdrawn);
    let proposed = preview.status_request.expect("the coordinator's request");
    assert_eq!(
        (
            proposed.id,
            proposed.resolution,
            proposed.reason.as_str(),
            proposed.step_label
        ),
        (
            request.id,
            Some(Resolution::Withdrawn),
            "the coordinator saw it superseded",
            None
        ),
        "the coordinator's step is no step of the item's runs, so it has no label"
    );
}

/// MOD-136 M2 T4: a proposal to `action` on `ANA-1`'s suspect `addresses` citation of
/// `R-ENT-1`, read at `version`; an amend carries a new body.
fn ent_1_proposal(
    step: StepId,
    action: CitationAction,
    version: i32,
    rationale: &str,
) -> NewCitationProposal {
    NewCitationProposal {
        id: CitationProposalId::new(),
        item: ids::HTUI_ANA_1,
        requirement: ids::REQ_ENT_1,
        kind: htui_core::model::CitationKind::Addresses,
        version_seen: version,
        action,
        amend: (action == CitationAction::Amend).then(|| {
            (
                htui_core::model::DraftId::new(),
                CitationAmend {
                    body: Some("Every entity carries a stable key.".to_owned()),
                    rationale: None,
                    priority: None,
                },
            )
        }),
        rationale: rationale.to_owned(),
        step,
    }
}

/// MOD-136 M2 T4 (S5, D6): a re-confirm proposal on a suspect citation is in the preview's
/// `citation_proposals`, the newest of two wins, and the citation stays suspect: the person's
/// re-confirm is the only write.
#[tokio::test]
async fn close_out_preview_carries_the_newest_citation_proposal() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let ent_1 = ana_1_ent_1(&harness).await;
    let version = ent_1.requirement.version;
    assert!(
        engine
            .close_out_preview(ids::HTUI_ANA_1)
            .await
            .expect("an open item with no live run")
            .citation_proposals
            .is_empty(),
        "nothing proposed yet"
    );
    for rationale in ["the first reading", "the second reading"] {
        harness
            .orch
            .store
            .propose_citation(
                StepFence::Unleased,
                ent_1_proposal(step, CitationAction::Reconfirm, version, rationale),
            )
            .await
            .expect("a suspect citation read at its head");
    }

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview.citation_proposals,
        [closeout::ProposedCitation {
            requirement: ids::REQ_ENT_1,
            kind: htui_core::model::CitationKind::Addresses,
            action: CitationAction::Reconfirm,
            draft: None,
            rationale: "the second reading".to_owned(),
        }],
        "the newest proposal of the one suspect citation"
    );
    assert_eq!(
        ana_1_ent_1(&harness).await,
        ent_1,
        "still suspect and unstamped: a proposal re-confirms nothing"
    );
}

/// MOD-136 M2 T4 (S5): a proposal whose citation was re-confirmed since is no longer suspect,
/// so the preview drops it though the store still holds it pending.
#[tokio::test]
async fn close_out_preview_drops_a_proposal_for_a_citation_no_longer_suspect() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let version = ana_1_ent_1(&harness).await.requirement.version;
    harness
        .orch
        .store
        .propose_citation(
            StepFence::Unleased,
            ent_1_proposal(step, CitationAction::Reconfirm, version, "still holds"),
        )
        .await
        .expect("a suspect citation read at its head");
    assert_eq!(
        engine
            .close_out_preview(ids::HTUI_ANA_1)
            .await
            .expect("an open item with no live run")
            .citation_proposals
            .len(),
        1,
        "shown while the citation is suspect"
    );

    harness
        .orch
        .store
        .reconfirm(
            ids::HTUI_ANA_1,
            ids::REQ_ENT_1,
            htui_core::model::CitationKind::Addresses,
        )
        .await
        .expect("the citation is live");
    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert!(preview.checklist.suspect.is_empty(), "re-confirmed");
    assert!(
        preview.citation_proposals.is_empty(),
        "{:?}",
        preview.citation_proposals
    );
    assert_eq!(
        harness
            .orch
            .store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect("MemStore never fails a read")
            .len(),
        1,
        "the store still holds it pending: the preview drops it"
    );
}

/// MOD-136 M2 F2 (S5): a proposal read at a version the requirement has since left is not shown,
/// the checklist would present a re-confirm of a text the coordinator never read; one read at the
/// new head is.
#[tokio::test]
async fn close_out_preview_drops_a_proposal_read_at_a_version_the_requirement_has_left() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let version = ana_1_ent_1(&harness).await.requirement.version;
    harness
        .orch
        .store
        .propose_citation(
            StepFence::Unleased,
            ent_1_proposal(step, CitationAction::Reconfirm, version, "the old text"),
        )
        .await
        .expect("a suspect citation read at its head");
    let amended = harness
        .orch
        .store
        .amend_requirement(
            ids::REQ_ENT_1,
            version,
            htui_core::model::RequirementPatch {
                body: Some("Every entity carries a key.".to_owned()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .expect("the amend answers");
    assert!(matches!(
        amended,
        htui_core::model::RequirementUpdate::Updated(_)
    ));

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview.checklist.suspect.len(),
        1,
        "the citation is still suspect"
    );
    assert!(
        preview.citation_proposals.is_empty(),
        "{:?}",
        preview.citation_proposals
    );

    harness
        .orch
        .store
        .propose_citation(
            StepFence::Unleased,
            ent_1_proposal(step, CitationAction::Reconfirm, version + 1, "the new text"),
        )
        .await
        .expect("a suspect citation read at its head");
    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview
            .citation_proposals
            .iter()
            .map(|shown| shown.rationale.as_str())
            .collect::<Vec<_>>(),
        ["the new text"],
        "the one read at the head the requirement stands at"
    );
}

/// MOD-136 M2 T4 (S5): an amend proposal carries its requirement draft's reference.
#[tokio::test]
async fn close_out_preview_names_an_amend_proposals_draft() {
    let harness = Harness::new().await;
    let step = coordinator_step(&harness).await;
    harness_engine!(harness.orch, engine);
    let version = ana_1_ent_1(&harness).await.requirement.version;
    let new = ent_1_proposal(step, CitationAction::Amend, version, "the text is wrong");
    let (draft_id, _) = new.amend.clone().expect("an amend carries its fields");
    harness
        .orch
        .store
        .propose_citation(StepFence::Unleased, new)
        .await
        .expect("a suspect citation read at its head");
    let draft = harness
        .orch
        .store
        .requirement_draft(draft_id)
        .await
        .expect("MemStore never fails a read")
        .expect("the amend wrote its requirement draft");

    let preview = engine
        .close_out_preview(ids::HTUI_ANA_1)
        .await
        .expect("an open item with no live run");
    assert_eq!(
        preview.citation_proposals,
        [closeout::ProposedCitation {
            requirement: ids::REQ_ENT_1,
            kind: htui_core::model::CitationKind::Addresses,
            action: CitationAction::Amend,
            draft: Some(draft.reference()),
            rationale: "the text is wrong".to_owned(),
        }]
    );
}
