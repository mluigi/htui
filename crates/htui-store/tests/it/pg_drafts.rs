//! MOD-112 M5's draft store (`htui_core::store::DraftStore`, plan D1-D8) over Postgres: the
//! thirteen `DRAFT_CASES` against `PgStore`, then what only Postgres can show (two accepts racing
//! one draft, a refused accept rolling the key counter back, a close-out racing an accept of its
//! follow-ups) and the `Writer`'s forwarding.
//!
//! Each conformance case gets its own database, as `pg_conformance.rs` does: every case writes.

use htui_core::fixtures::ids;
use htui_core::model::{
    AcceptDraft, AcceptRequirementDraft, CloseOutAccept, CloseOutFollowUps, DocumentId, DraftId,
    DraftStatus, DraftSubject, GraphSnapshot, ItemId, ItemKindId, NewDocument, NewDraft, NewItem,
    NewRequirement, NewRequirementDraft, NewRequirementDraftPart, NewRun, NewRunStep, Priority,
    ProjectId, REQUIREMENT_DRAFTS_PER_RUN, Requirement, RequirementAreaId, RequirementDraftOp,
    RequirementDraftText, RequirementId, RunId, RunMode, STATUS_REQUESTS_PER_RUN, Scope, Status,
    StatusRequestId, StepId, StepRole, StoredRequirementDraft,
};
use htui_core::store::draft::conformance::{DRAFT_CASES, run_draft_case};
use htui_core::store::draft::coordinator_conformance::{
    COORDINATOR_DRAFT_CASES, SettledCitationProposals, plant_coordinator_proposals,
    run_coordinator_draft_case, settle_an_items_citation_proposals,
    settle_reconfirms_by_the_version_they_were_read_at,
};
use htui_core::store::draft::requirement_conformance::{
    REQUIREMENT_DRAFT_CASES, run_requirement_draft_case,
};
use htui_core::store::draft::status_request_conformance::{
    STATUS_REQUEST_CASES, run_status_request_case,
};
use htui_core::store::draft::{
    status_request_cap_reached, status_request_decided, status_request_item_closed,
};
use htui_core::store::{
    DraftStore, MemStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore,
    draft_cap_reached, draft_decided, item_kind_not_in_project, requirement_draft_cap_reached,
    requirement_draft_stale, requirement_withdrawn,
};
use htui_store::Writer;
use htui_store::identity::Identity;
use htui_store::pg::{PgStore, PoolSize};
use htui_store::testkit as common;

/// A proposing step of a fresh, unleased run of `htui` `ANA-2` (the demo's `FEAT-1` holds a live
/// run, so `create_run` would refuse it), with the snapshot of the demo's `RUN_4`.
async fn proposer<S>(store: &S) -> (RunId, StepId)
where
    S: ReadStore + WriteStore,
{
    proposer_of(store, ids::HTUI_ANA_2).await
}

/// [`proposer`] for a run of `item`, an item of `htui` with no live run.
async fn proposer_of<S>(store: &S, item: ItemId) -> (RunId, StepId)
where
    S: ReadStore + WriteStore,
{
    let snapshot: GraphSnapshot = serde_json::from_value(
        ReadStore::run(store, ids::RUN_4)
            .await
            .expect("read RUN_4")
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_4 carries a snapshot"),
    )
    .expect("RUN_4's snapshot parses");
    let run = WriteStore::create_run(
        store,
        NewRun {
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: chrono::Utc::now(),
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        },
    )
    .await
    .expect("create the proposing run")
    .id;
    let step = WriteStore::create_step(
        store,
        NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        },
    )
    .await
    .expect("create the proposing step")
    .id;
    (run, step)
}

/// A draft from `step` targeting `htui` `FEAT`, titled `title`.
fn new_draft(step: StepId, title: &str) -> NewDraft {
    NewDraft {
        id: DraftId::new(),
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        title: title.to_owned(),
        body: format!("why {title}"),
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
        body: String::new(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// The key number the next mint of `kind` in `project` takes, consumed by minting one.
async fn next_key_number(store: &impl WriteStore, project: ProjectId, kind: ItemKindId) -> i32 {
    WriteStore::mint_item(store, new_item(project, kind, "a probe of the key counter"))
        .await
        .expect("mint a probe")
        .key_number
}

#[tokio::test]
async fn pg_store_draft_conformance() {
    for name in DRAFT_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return; // `common` printed the skip line already (plan D13).
        };
        println!("draft case {name}");
        run_draft_case(name, &db.store).await;
        db.drop_db().await;
    }
}

#[test]
fn draft_case_list_matches_mem_store() {
    assert_eq!(
        DRAFT_CASES.len(),
        13,
        "MOD-112 M5's eleven draft cases and MOD-135 M3's two, the count htui-core's draft_store \
         pins for MemStore"
    );
}

/// D6: two acceptances of one draft at once. The draft's row lock orders them: one mints, the
/// other then reads the draft accepted and is refused, so there is one item and the key counter
/// moved once.
#[tokio::test]
async fn two_accepts_of_one_draft_mint_one_item() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let draft = store
        .propose_draft(StepFence::Unleased, new_draft(step, "raced"))
        .await
        .expect("propose");
    let first = new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "first");
    let second = new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "second");
    let (a, b) = tokio::join!(
        store.accept_draft(AcceptDraft {
            draft: draft.id,
            item: first.clone(),
        }),
        store.accept_draft(AcceptDraft {
            draft: draft.id,
            item: second.clone(),
        }),
    );
    let (won, lost, loser) = match (a, b) {
        (Ok(won), Err(lost)) => (won, lost, second.id),
        (Err(lost), Ok(won)) => (won, lost, first.id),
        other => panic!("exactly one acceptance wins, got {other:?}"),
    };
    assert_eq!(
        lost,
        StoreError::Constraint(draft_decided(draft.reference(), DraftStatus::Accepted)),
        "the second acceptance reads the draft accepted"
    );
    assert_eq!(won.draft.item_id, Some(won.item.id), "the winner is marked");
    assert_eq!(
        ReadStore::item(store, loser).await.expect("read the loser"),
        None,
        "the loser minted nothing"
    );
    assert_eq!(
        next_key_number(store, ids::PROJECT_AGY, ids::KIND_AGY_FIX).await,
        won.item.key_number + 1,
        "the key counter moved once"
    );
    db.drop_db().await;
}

/// D6, `R-ENT-7`: a refused acceptance writes nothing, the key counter included. A kind of
/// another project is refused before the mint; an author that names no user is refused by the
/// mint itself, inside the transaction.
#[tokio::test]
async fn a_refused_accept_rolls_back_the_key_counter() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let draft = store
        .propose_draft(StepFence::Unleased, new_draft(step, "refused twice"))
        .await
        .expect("propose");
    let before = next_key_number(store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await;

    let foreign = store
        .accept_draft(AcceptDraft {
            draft: draft.id,
            item: new_item(ids::PROJECT_AGY, ids::KIND_HTUI_FEAT, "htui's kind in agy"),
        })
        .await;
    assert_eq!(
        foreign.map(|accepted| accepted.item.key),
        Err(StoreError::Constraint(item_kind_not_in_project(
            ids::KIND_HTUI_FEAT,
            ids::PROJECT_AGY
        ))),
        "a kind of another project is refused"
    );
    let mut nobody = new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "by nobody");
    nobody.created_by = htui_core::model::UserId::new();
    let unknown_author = store
        .accept_draft(AcceptDraft {
            draft: draft.id,
            item: nobody,
        })
        .await;
    assert!(
        matches!(unknown_author, Err(StoreError::Constraint(_))),
        "an author that names no user is refused, got {unknown_author:?}"
    );

    assert_eq!(
        next_key_number(store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await,
        before + 1,
        "the counter is where it was: the next mint takes the next number"
    );
    assert_eq!(
        store.draft(draft.id).await.expect("read the draft"),
        Some(draft),
        "the draft is still pending, untouched"
    );
    db.drop_db().await;
}

/// D8: a pending draft is not an item, so the scheduler's read never lists one.
#[tokio::test]
async fn ready_items_never_list_a_draft() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let (_, step) = proposer(store).await;
    let before = store.ready_items(&scope, ids::BOX).await.expect("ready");
    store
        .propose_draft(StepFence::Unleased, new_draft(step, "zz-ready-draft"))
        .await
        .expect("propose");
    let after = store.ready_items(&scope, ids::BOX).await.expect("ready");
    assert_eq!(after, before, "a pending draft adds no ready item");
    assert!(
        after.iter().all(|row| row.title != "zz-ready-draft"),
        "no ready row is the draft: {after:?}"
    );
    db.drop_db().await;
}

/// D4: the `Writer` forwards every draft method to its arm, so both arms answer alike: a run's
/// drafts, one draft, the pending list, an acceptance and its provenance, a rejection (review R1
/// L9).
#[tokio::test]
async fn the_writer_forwards_drafts() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let mut seen = Vec::new();
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let (run, step) = proposer(&writer).await;
        let draft = writer
            .propose_draft(StepFence::Unleased, new_draft(step, "forwarded"))
            .await
            .unwrap_or_else(|err| panic!("{}: propose: {err}", writer.label()));
        let listed = writer.run_drafts(run).await.expect("run_drafts");
        assert_eq!(
            listed,
            vec![draft.clone()],
            "{}: run_drafts",
            writer.label()
        );
        assert_eq!(
            writer.draft(draft.id).await.expect("draft"),
            Some(draft.clone()),
            "{}: draft",
            writer.label()
        );
        let other = writer
            .propose_draft(StepFence::Unleased, new_draft(step, "to reject"))
            .await
            .expect("propose a second");
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let pending: Vec<_> = writer
            .pending_drafts(&scope)
            .await
            .expect("pending_drafts")
            .into_iter()
            .filter(|row| row.run_id == run)
            .map(|row| row.draft)
            .collect();
        assert_eq!(
            pending,
            vec![draft.reference(), other.reference()],
            "{}: pending_drafts",
            writer.label()
        );
        let accepted = writer
            .accept_draft(AcceptDraft {
                draft: draft.id,
                item: new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "forwarded"),
            })
            .await
            .unwrap_or_else(|err| panic!("{}: accept: {err}", writer.label()));
        assert_eq!(
            writer
                .draft_of_item(accepted.item.id)
                .await
                .expect("draft_of_item"),
            Some(accepted.draft.clone()),
            "{}: draft_of_item",
            writer.label()
        );
        let rejected = writer
            .reject_draft(other.id, ids::USER, Some("not this".to_owned()))
            .await
            .unwrap_or_else(|err| panic!("{}: reject: {err}", writer.label()));
        assert_eq!(rejected.status, DraftStatus::Rejected, "{}", writer.label());
        seen.push(
            writer
                .run_drafts(run)
                .await
                .expect("run_drafts")
                .into_iter()
                .map(|d| {
                    (
                        d.number,
                        d.title,
                        d.body,
                        d.status,
                        d.project_id,
                        d.kind_id,
                        d.reason,
                        d.item_id.is_some(),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(seen[0], seen[1], "both arms answer alike");
    db.drop_db().await;
}

/// Review R1 M1: a proposal reads the kind on its own transaction, never a second pool
/// connection. On a pool of two, six proposals of one run at once all answer well inside the
/// pool's acquire timeout; a second connection per proposal would leave every one waiting for a
/// third under the run's share lock.
#[tokio::test]
async fn proposals_past_the_pool_size_take_one_connection_each() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let identity = Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".to_owned(),
    };
    let small = PgStore::connect_headless(
        &db.url,
        &identity,
        std::time::Duration::from_secs(20),
        PoolSize::clamped(PoolSize::MIN),
    )
    .await
    .expect("a store on a pool of two");
    let (_, step) = proposer(&small).await;
    let proposals = (0..6)
        .map(|n| small.propose_draft(StepFence::Unleased, new_draft(step, &format!("pooled {n}"))));
    let answers = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        futures::future::join_all(proposals),
    )
    .await
    .expect("every proposal answers without waiting on a second connection");
    for answer in answers {
        answer.expect("each proposal is admitted");
    }
    db.drop_db().await;
}

/// Review R1 L1, plan D5: twenty-five proposals of one run at once; the run's advisory lock
/// counts them one at a time, so exactly twenty land and the rest are refused with the cap.
#[tokio::test]
async fn the_run_cap_holds_under_concurrent_proposals() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (run, step) = proposer(store).await;
    let answers =
        futures::future::join_all((0..25).map(|n| {
            store.propose_draft(StepFence::Unleased, new_draft(step, &format!("raced {n}")))
        }))
        .await;
    let (admitted, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    assert_eq!(
        admitted.len(),
        htui_core::model::DRAFTS_PER_RUN,
        "exactly the cap lands"
    );
    for refusal in refused {
        assert_eq!(
            refusal.map(|draft| draft.number),
            Err(StoreError::Constraint(draft_cap_reached())),
            "the rest are refused with the cap"
        );
    }
    assert_eq!(
        store.run_drafts(run).await.expect("run_drafts").len(),
        htui_core::model::DRAFTS_PER_RUN,
        "the run holds exactly the cap"
    );
    db.drop_db().await;
}

/// Review R1 L1, plan D6-D7: an acceptance racing a rejection of one draft. The draft's row
/// lock orders them: one wins, the other reads the draft decided and is refused, and an item is
/// minted only when the acceptance won.
#[tokio::test]
async fn an_accept_racing_a_reject_has_one_winner() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let draft = store
        .propose_draft(StepFence::Unleased, new_draft(step, "accept or reject"))
        .await
        .expect("propose");
    let item = new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "accepted");
    let (accepted, rejected) = tokio::join!(
        store.accept_draft(AcceptDraft {
            draft: draft.id,
            item: item.clone(),
        }),
        store.reject_draft(draft.id, ids::USER, Some("no".to_owned())),
    );
    let minted = ReadStore::item(store, item.id)
        .await
        .expect("read the item");
    let stored = store
        .draft(draft.id)
        .await
        .expect("read the draft")
        .expect("the draft is kept");
    match (accepted, rejected) {
        (Ok(won), Err(lost)) => {
            assert_eq!(
                lost,
                StoreError::Constraint(draft_decided(draft.reference(), DraftStatus::Accepted)),
                "the rejection reads the draft accepted"
            );
            assert_eq!(minted.map(|row| row.id), Some(won.item.id), "one item");
            assert_eq!(stored.status, DraftStatus::Accepted);
        }
        (Err(lost), Ok(won)) => {
            assert_eq!(
                lost,
                StoreError::Constraint(draft_decided(draft.reference(), DraftStatus::Rejected)),
                "the acceptance reads the draft rejected"
            );
            assert_eq!(minted, None, "a lost acceptance mints nothing");
            assert_eq!(stored, won, "the draft is rejected");
        }
        other => panic!("exactly one decision wins, got {other:?}"),
    }
    db.drop_db().await;
}

/// A draft of `ANA-1` (`htui` `FEAT`, titled `title`), proposed from `RUN_3`'s
/// `STEP_R3_RESEARCH_A`: the demo's finished, landed item with no live run, so its close-out
/// passes every guard of its own.
async fn ana_1_draft(store: &PgStore, title: &str) -> htui_core::model::Draft {
    store
        .propose_draft(
            StepFence::Unleased,
            new_draft(ids::STEP_R3_RESEARCH_A, title),
        )
        .await
        .expect("propose a draft of ANA-1")
}

/// `ANA-1`'s close-out as its checklist proposes it (no re-confirmation), its summary, and the
/// fixture user's follow-ups `accepted`.
async fn ana_1_close_out(
    store: &PgStore,
    accepted: impl IntoIterator<Item = (DraftId, ItemId)>,
) -> (CloseOutAccept, NewDocument, CloseOutFollowUps) {
    let list = WorkerStore::close_out_checklist(store, ids::HTUI_ANA_1)
        .await
        .expect("ANA-1's checklist");
    let accept = CloseOutAccept {
        resolution: list.proposed,
        names: None,
        reconfirm: Vec::new(),
    };
    let summary = NewDocument {
        id: DocumentId::new(),
        item_id: ids::HTUI_ANA_1,
        kind: "summary".to_owned(),
        title: "summary of ANA-1".to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: chrono::Utc::now(),
    };
    let follow_ups = CloseOutFollowUps {
        accepted: accepted.into_iter().collect(),
        decided_by: ids::USER,
        box_id: Some(ids::BOX),
    };
    (accept, summary, follow_ups)
}

/// The number of `summary` documents of `ANA-1`.
async fn ana_1_summaries(store: &PgStore) -> usize {
    WorkerStore::documents(store, ids::HTUI_ANA_1)
        .await
        .expect("ANA-1's documents")
        .iter()
        .filter(|head| head.kind == "summary")
        .count()
}

/// `ANA-1`'s status.
async fn ana_1_status(store: &PgStore) -> Status {
    WorkerStore::item(store, ids::HTUI_ANA_1)
        .await
        .expect("read ANA-1")
        .expect("ANA-1 exists")
        .status
}

/// Opens a second pooled connection beside the first, so the two writes of a race below start
/// together rather than one waiting out the other's connect.
async fn warm_pool(store: &PgStore) {
    let (a, b) = tokio::join!(
        ReadStore::item(store, ids::HTUI_ANA_1),
        ReadStore::item(store, ids::HTUI_ANA_2),
    );
    a.and(b).expect("warm the pool");
}

/// Whether `answer` is the driver's `40P01`, which neither race below may answer.
fn is_deadlock<T>(answer: &Result<T, StoreError>) -> bool {
    matches!(answer, Err(StoreError::Backend(text)) if text.contains("40P01") || text.contains("deadlock"))
}

/// MOD-135 M3 D4: a close-out accepting a follow-up races a waiting-list acceptance of the same
/// draft. Both lock the draft first, so whichever reaches it runs to its commit and the other
/// reads it decided: exactly one mints an item for it, and no answer is a deadlock. Ten rounds,
/// each on a fresh database.
#[tokio::test]
async fn a_close_out_racing_an_accept_of_its_follow_up_has_one_winner() {
    for round in 0..10 {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        let store = &db.store;
        let draft = ana_1_draft(store, "raced follow-up").await;
        let summaries = ana_1_summaries(store).await;
        let minted_by_close = ItemId::new();
        let (accept, summary, follow_ups) =
            ana_1_close_out(store, [(draft.id, minted_by_close)]).await;
        let item = new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "accepted");
        warm_pool(store).await;
        let (closed, accepted) = tokio::join!(
            store.close_out_with_follow_ups(ids::HTUI_ANA_1, &accept, &follow_ups, summary, &[]),
            store.accept_draft(AcceptDraft {
                draft: draft.id,
                item: item.clone(),
            }),
        );
        assert!(
            !is_deadlock(&closed) && !is_deadlock(&accepted),
            "round {round}: no deadlock, got {closed:?} / {accepted:?}"
        );
        let decided =
            StoreError::Constraint(draft_decided(draft.reference(), DraftStatus::Accepted));
        let by_close = ReadStore::item(store, minted_by_close)
            .await
            .expect("read the close-out's item");
        let by_accept = ReadStore::item(store, item.id)
            .await
            .expect("read the accept's item");
        let stored = store
            .draft(draft.id)
            .await
            .expect("read the draft")
            .expect("the draft is kept");
        match (closed, accepted) {
            (Ok(written), Err(lost)) => {
                assert_eq!(lost, decided, "round {round}: the accept reads it accepted");
                assert_eq!(
                    written
                        .follow_ups
                        .iter()
                        .map(|row| row.item.id)
                        .collect::<Vec<_>>(),
                    vec![minted_by_close],
                    "round {round}: the close-out minted the follow-up"
                );
                assert!(by_close.is_some(), "round {round}: its item is stored");
                assert_eq!(
                    by_accept, None,
                    "round {round}: the lost accept minted nothing"
                );
                assert_eq!(stored.item_id, Some(minted_by_close), "round {round}");
                assert_eq!(ana_1_status(store).await, Status::Closed, "round {round}");
                assert_eq!(ana_1_summaries(store).await, summaries + 1, "round {round}");
            }
            (Err(lost), Ok(won)) => {
                assert_eq!(
                    lost, decided,
                    "round {round}: the close-out reads it accepted"
                );
                assert_eq!(won.item.id, item.id, "round {round}");
                assert!(
                    by_accept.is_some(),
                    "round {round}: the accept's item is stored"
                );
                assert_eq!(
                    by_close, None,
                    "round {round}: the lost close-out minted nothing"
                );
                assert_eq!(stored.item_id, Some(item.id), "round {round}");
                assert_ne!(
                    ana_1_status(store).await,
                    Status::Closed,
                    "round {round}: ANA-1 is still open"
                );
                assert_eq!(
                    ana_1_summaries(store).await,
                    summaries,
                    "round {round}: no new summary"
                );
            }
            other => panic!("round {round}: exactly one decision wins, got {other:?}"),
        }
        db.drop_db().await;
    }
}

/// MOD-135 M3 D4's fact-check amendment: a close-out accepting `d1` races a waiting-list
/// acceptance of its sibling `d2`, both minting `htui` `FEAT`. The accept takes `FOR KEY SHARE`
/// on the proposing item before its mint holds the key counter, so it never holds the counter
/// while it waits on the closing item: both answer, two items with distinct numbers, and no
/// answer is a deadlock. Ten rounds, each on a fresh database.
#[tokio::test]
async fn a_close_out_racing_an_accept_of_a_sibling_draft_never_deadlocks() {
    for round in 0..10 {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        let store = &db.store;
        let d1 = ana_1_draft(store, "closed with ANA-1").await;
        let d2 = ana_1_draft(store, "accepted from the waiting list").await;
        let (accept, summary, follow_ups) = ana_1_close_out(store, [(d1.id, ItemId::new())]).await;
        warm_pool(store).await;
        let (closed, accepted) = tokio::join!(
            store.close_out_with_follow_ups(ids::HTUI_ANA_1, &accept, &follow_ups, summary, &[]),
            store.accept_draft(AcceptDraft {
                draft: d2.id,
                item: new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "sibling"),
            }),
        );
        assert!(
            !is_deadlock(&closed) && !is_deadlock(&accepted),
            "round {round}: no deadlock, got {closed:?} / {accepted:?}"
        );
        let written = closed.unwrap_or_else(|err| panic!("round {round}: the close-out: {err}"));
        let won = accepted.unwrap_or_else(|err| panic!("round {round}: the accept: {err}"));
        let minted = &written.follow_ups[0].item;
        assert_eq!(
            (minted.key_prefix.as_str(), won.item.key_prefix.as_str()),
            ("FEAT", "FEAT"),
            "round {round}"
        );
        assert_ne!(
            minted.key_number, won.item.key_number,
            "round {round}: two FEAT numbers"
        );
        assert_eq!(ana_1_status(store).await, Status::Closed, "round {round}");
        assert_eq!(
            won.origin.map(|link| link.to_item_id),
            Some(ids::HTUI_ANA_1),
            "round {round}: the accept links to the now-closed ANA-1"
        );
        db.drop_db().await;
    }
}

/// Review R1 L6, L7: the reason's CHECK backs the store's cap (`chk_item_draft_reason_size`,
/// 1 KiB), and the draft's foreign keys to its step and project are indexed, as its run is.
#[tokio::test]
async fn the_reason_is_capped_and_the_foreign_keys_indexed() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let draft = store
        .propose_draft(StepFence::Unleased, new_draft(step, "checked"))
        .await
        .expect("propose");
    let reject = async |reason: String| {
        sqlx::query(
            "UPDATE item_draft SET status = 'rejected', decided_by = $2, \
             decided_at = clock_timestamp(), reason = $3 WHERE id = $1",
        )
        .bind(draft.id.as_uuid())
        .bind(ids::USER.as_uuid())
        .bind(reason)
        .execute(&db.pool)
        .await
        .map(|_| ())
    };
    let over = htui_core::model::draft::DRAFT_REASON_MAX + 1;
    let err = reject("x".repeat(over))
        .await
        .expect_err("a reason over 1 KiB");
    let constraint = err
        .as_database_error()
        .and_then(|db_err| db_err.constraint().map(str::to_owned));
    assert_eq!(
        constraint.as_deref(),
        Some("chk_item_draft_reason_size"),
        "{err}"
    );
    reject("x".repeat(over - 1))
        .await
        .expect("a reason at the cap is admitted");

    let indexed: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text
           FROM pg_index i
           JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = i.indkey[0]
          WHERE i.indrelid = 'item_draft'::regclass
          ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read item_draft's indexes");
    for column in ["project_id", "run_id", "step_id"] {
        assert!(
            indexed.iter().any(|leading| leading == column),
            "an index leads with {column}: {indexed:?}"
        );
    }
    db.drop_db().await;
}

// ------------------------------------------------------------------------------------------
// MOD-118 M4: requirement drafts (`htui_core::store::DraftStore`, plan D1-D8)
// ------------------------------------------------------------------------------------------

/// MOD-118 M4: every `REQUIREMENT_DRAFT_CASES` case against `PgStore`, each on a database of its
/// own, as the item drafts' are: every case writes.
#[tokio::test]
async fn pg_store_requirement_draft_conformance() {
    for name in REQUIREMENT_DRAFT_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return; // `common` printed the skip line already (plan D13).
        };
        println!("requirement draft case {name}");
        run_requirement_draft_case(name, &db.store).await;
        db.drop_db().await;
    }
}

#[test]
fn requirement_draft_case_list_matches_mem_store() {
    assert_eq!(
        REQUIREMENT_DRAFT_CASES.len(),
        22,
        "the count htui-core's draft_store pins for MemStore"
    );
}

/// One part written in `area`.
fn requirement_part(area: RequirementAreaId, body: &str) -> NewRequirementDraftPart {
    NewRequirementDraftPart {
        area_id: area,
        body: body.to_owned(),
        rationale: format!("because {body}"),
        priority: Priority::Must,
    }
}

/// A request of `op` from `step` under `project`: no target, no fields, no parts.
fn bare_requirement_draft(
    step: StepId,
    op: RequirementDraftOp,
    project: ProjectId,
) -> NewRequirementDraft {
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
        step,
    }
}

/// A `new` under `htui`, its one part in `area`.
fn new_requirement_draft(step: StepId, area: RequirementAreaId, body: &str) -> NewRequirementDraft {
    NewRequirementDraft {
        parts: vec![requirement_part(area, body)],
        ..bare_requirement_draft(step, RequirementDraftOp::New, ids::PROJECT_HTUI)
    }
}

/// An `amend` of `target` as the agent read it: a new body.
fn amend_requirement_draft(step: StepId, target: &Requirement, body: &str) -> NewRequirementDraft {
    NewRequirementDraft {
        target_id: Some(target.id),
        base_version: Some(target.version),
        body: Some(body.to_owned()),
        ..bare_requirement_draft(step, RequirementDraftOp::Amend, target.project_id)
    }
}

/// A `split` of `target`, one part per `(area, body)`.
fn split_requirement_draft(
    step: StepId,
    target: &Requirement,
    parts: &[(RequirementAreaId, &str)],
) -> NewRequirementDraft {
    NewRequirementDraft {
        target_id: Some(target.id),
        parts: parts
            .iter()
            .map(|(area, body)| requirement_part(*area, body))
            .collect(),
        ..bare_requirement_draft(step, RequirementDraftOp::Split, target.project_id)
    }
}

/// Every part of `draft` as an unedited acceptance of it sends them.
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

/// An `amend` draft's one text as an unedited acceptance sends it: the head's fields overlaid
/// with the draft's.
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

/// `draft` accepted by the fixture user with `texts`.
fn accept_requirement(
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

/// A requirement as it is stored now.
async fn requirement_head(store: &impl WorkerStore, id: RequirementId) -> Requirement {
    WorkerStore::requirement(store, id)
        .await
        .expect("read the requirement")
        .expect("the requirement exists")
}

/// MOD-118 M4 D4: the `Writer` forwards every requirement-draft method to its arm, so both arms
/// answer alike: a run's drafts, one draft, the pending list, the sub-tab's listing, an
/// acceptance of a `new` and of an `amend`, and a rejection.
#[tokio::test]
async fn the_writer_forwards_requirement_drafts() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let mut seen = Vec::new();
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let label = writer.label();
        let (run, step) = proposer(&writer).await;
        let fence = StepFence::Unleased;
        let new = writer
            .propose_requirement_draft(
                fence,
                new_requirement_draft(step, ids::AREA_ENT, "Every key is unique."),
            )
            .await
            .unwrap_or_else(|err| panic!("{label}: propose a new: {err}"));
        let ent_2 = requirement_head(&writer, ids::REQ_ENT_2).await;
        let amend = writer
            .propose_requirement_draft(
                fence,
                amend_requirement_draft(step, &ent_2, "A sharper body."),
            )
            .await
            .unwrap_or_else(|err| panic!("{label}: propose an amend: {err}"));
        let sto_1 = requirement_head(&writer, ids::REQ_STO_1).await;
        let withdraw = writer
            .propose_requirement_draft(
                fence,
                NewRequirementDraft {
                    target_id: Some(sto_1.id),
                    base_version: Some(sto_1.version),
                    ..bare_requirement_draft(step, RequirementDraftOp::Withdraw, sto_1.project_id)
                },
            )
            .await
            .unwrap_or_else(|err| panic!("{label}: propose a withdraw: {err}"));

        assert_eq!(
            writer.run_requirement_drafts(run).await.expect("run"),
            vec![new.clone(), amend.clone(), withdraw.clone()],
            "{label}: run_requirement_drafts"
        );
        assert_eq!(
            writer.requirement_draft(new.id).await.expect("one"),
            Some(new.clone()),
            "{label}: requirement_draft"
        );
        let pending: Vec<_> = writer
            .pending_requirement_drafts(&scope)
            .await
            .expect("pending")
            .into_iter()
            .filter(|row| row.run_id == run)
            .map(|row| (row.draft, row.subject))
            .collect();
        assert_eq!(
            pending,
            vec![
                (
                    new.reference(),
                    DraftSubject::Requirement {
                        op: RequirementDraftOp::New,
                        place: "ENT".to_owned()
                    }
                ),
                (
                    amend.reference(),
                    DraftSubject::Requirement {
                        op: RequirementDraftOp::Amend,
                        place: ent_2.key.clone()
                    }
                ),
                (
                    withdraw.reference(),
                    DraftSubject::Requirement {
                        op: RequirementDraftOp::Withdraw,
                        place: sto_1.key.clone()
                    }
                ),
            ],
            "{label}: pending_requirement_drafts"
        );
        let touching: Vec<_> = writer
            .requirement_drafts_touching(&[ids::PROJECT_HTUI])
            .await
            .expect("touching")
            .into_iter()
            .filter(|row| row.run_id == run)
            .map(|row| row.number)
            .collect();
        assert_eq!(
            touching,
            vec![new.number, amend.number, withdraw.number],
            "{label}: requirement_drafts_touching"
        );

        let accepted_new = writer
            .accept_requirement_draft(accept_requirement(&new, parts_as_proposed(&new)))
            .await
            .unwrap_or_else(|err| panic!("{label}: accept a new: {err}"));
        let accepted_amend = writer
            .accept_requirement_draft(accept_requirement(
                &amend,
                vec![amend_as_proposed(&amend, &ent_2)],
            ))
            .await
            .unwrap_or_else(|err| panic!("{label}: accept an amend: {err}"));
        let rejected = writer
            .reject_requirement_draft(withdraw.id, ids::USER, Some("not this".to_owned()))
            .await
            .unwrap_or_else(|err| panic!("{label}: reject: {err}"));
        assert_eq!(rejected.status, DraftStatus::Rejected, "{label}");
        seen.push((
            writer
                .run_requirement_drafts(run)
                .await
                .expect("run_requirement_drafts")
                .into_iter()
                .map(|d| {
                    (
                        d.number,
                        d.op,
                        d.status,
                        d.applied_version,
                        d.reason,
                        d.parts
                            .iter()
                            .map(|part| (part.body.clone(), part.minted_id.is_some()))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
            accepted_new
                .minted
                .iter()
                .map(|row| (row.key.clone(), row.body.clone()))
                .collect::<Vec<_>>(),
            accepted_amend
                .revised
                .map(|row| (row.key, row.version, row.body)),
        ));
    }
    assert_eq!(seen[0], seen[1], "both arms answer alike");
    db.drop_db().await;
}

/// MOD-118 M4 D5: a base version the head has not reached is a stale draft on both arms, as a
/// base the head has moved past is; the draft stays pending and nothing is revised. (Postgres'
/// compare-and-set finds no revision at that version to answer as the ancestor; the accept words
/// it as `MemStore` does.)
#[tokio::test]
async fn a_base_version_ahead_of_the_head_is_stale_on_both_arms() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let label = writer.label();
        let (_, step) = proposer(&writer).await;
        let head = requirement_head(&writer, ids::REQ_ENT_2).await;
        let ahead = NewRequirementDraft {
            base_version: Some(head.version + 5),
            ..amend_requirement_draft(step, &head, "From the future.")
        };
        let draft = writer
            .propose_requirement_draft(StepFence::Unleased, ahead)
            .await
            .unwrap_or_else(|err| panic!("{label}: propose: {err}"));
        let refused = writer
            .accept_requirement_draft(accept_requirement(
                &draft,
                vec![amend_as_proposed(&draft, &head)],
            ))
            .await;
        assert_eq!(
            refused.map(|accepted| accepted.draft.number),
            Err(StoreError::Constraint(requirement_draft_stale(
                draft.reference(),
                &head.key,
                head.version + 5,
                head.version
            ))),
            "{label}: the accept words a base ahead of the head as stale"
        );
        assert_eq!(
            requirement_head(&writer, ids::REQ_ENT_2).await,
            head,
            "{label}: nothing was revised"
        );
        assert_eq!(
            writer
                .requirement_draft(draft.id)
                .await
                .expect("read the draft"),
            Some(draft),
            "{label}: the draft is still pending"
        );
    }
    db.drop_db().await;
}

/// MOD-118 M4 D5: twenty-five requirement drafts of one run proposed at once; the run's advisory
/// lock counts them one at a time, so exactly twenty land and the rest are refused with the cap.
#[tokio::test]
async fn the_requirement_draft_cap_holds_under_concurrent_proposals() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (run, step) = proposer(store).await;
    let answers = futures::future::join_all((0..25).map(|n| {
        store.propose_requirement_draft(
            StepFence::Unleased,
            new_requirement_draft(step, ids::AREA_ENT, &format!("raced {n}")),
        )
    }))
    .await;
    let (admitted, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    assert_eq!(
        admitted.len(),
        REQUIREMENT_DRAFTS_PER_RUN,
        "exactly the cap lands"
    );
    for refusal in refused {
        assert_eq!(
            refusal.map(|draft| draft.number),
            Err(StoreError::Constraint(requirement_draft_cap_reached())),
            "the rest are refused with the cap"
        );
    }
    assert_eq!(
        store
            .run_requirement_drafts(run)
            .await
            .expect("run_requirement_drafts")
            .len(),
        REQUIREMENT_DRAFTS_PER_RUN,
        "the run holds exactly the cap"
    );
    db.drop_db().await;
}

/// Waits, polling from `pool`, until `n` backends of this database wait on a heavyweight lock (a
/// row lock's transaction or tuple lock included).
async fn lock_waiters_reach(pool: &sqlx::PgPool, n: i64) {
    for _ in 0..400 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{n} backends never came to wait on a lock");
}

/// Two connected stores of `db`'s database, so two racers never wait on one pool.
async fn two_racing_stores(db: &common::TestDb) -> [PgStore; 2] {
    let mut stores = Vec::new();
    for _ in 0..2 {
        stores.push(
            PgStore::connect(&db.url, &db.identity)
                .await
                .expect("a racing pool")
                .store,
        );
    }
    stores.try_into().expect("two stores")
}

/// MOD-118 M4 D7: the proposing item's close-out re-confirming the citation of requirement `C`
/// races the accept of that item's own `amend` draft of `C`. The accept locks the draft, then the
/// requirement `FOR UPDATE` (`revise_in`), and only its citation insert takes the item
/// `FOR KEY SHARE`; the close-out share-locks the requirement before it locks the item
/// `FOR UPDATE` (MOD-135 R1a). An accept that took the item first (as `accept_draft` does) would
/// close a cycle with the close-out (`40P01`) whenever the close-out reached the requirement
/// first. With the requirement first the two serialise: the close-out commits first (the item
/// closed, the citation stamped), or the amend does and the close-out answers
/// `reconfirm_saw_another_version`. The accept lands either way.
///
/// Rounds 0 and 1 fix the order: a third connection holds the requirement row `FOR UPDATE` while
/// the first racer and then the second queue on it, and Postgres grants the row in queue order on
/// release, so the close-out wins round 0 and the accept round 1 (round 0 is the order a wrong
/// lock order deadlocks in). The other rounds release the pair together by a barrier. Twenty
/// rounds, each on a fresh item and requirement.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_and_an_amend_accept_of_its_draft_do_not_deadlock() {
    use htui_core::model::{
        AcceptedReconfirm, CitationKind, RequirementPatch, RequirementUpdate, Resolution, RunStatus,
    };
    use htui_core::store::traits::reconfirm_saw_another_version;

    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let [closer, accepter] = two_racing_stores(&db).await;
    let mut wins = [0_u32; 2];
    for round in 0_u32..20 {
        let item = db
            .store
            .mint_item(new_item(
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                &format!("round {round}"),
            ))
            .await
            .expect("mint the closing item")
            .id;
        let (run, step) = proposer_of(&db.store, item).await;
        let cited = db
            .store
            .mint_requirement(
                ids::AREA_ENT,
                NewRequirement {
                    id: RequirementId::new(),
                    body: format!("round {round}"),
                    rationale: String::new(),
                    priority: Priority::Must,
                    created_by: ids::USER,
                    box_id: None,
                    refines_id: None,
                },
            )
            .await
            .expect("mint the cited requirement");
        db.store
            .cite(item, cited.id, CitationKind::Addresses, None)
            .await
            .expect("cite it");
        // Amended once by another item, so the citation is suspect at the version the close-out
        // re-confirms.
        let seen = match db
            .store
            .amend_requirement(
                cited.id,
                cited.version,
                RequirementPatch {
                    body: Some("amended first".to_owned()),
                    rationale: None,
                    priority: None,
                    author_id: ids::USER,
                    box_id: None,
                    reason: "amended".to_owned(),
                },
                ids::HTUI_ANA_2,
            )
            .await
            .expect("the first amend")
        {
            RequirementUpdate::Updated(head) => head,
            other => panic!("round {round}: the first amend diverged: {other:?}"),
        };
        let draft = db
            .store
            .propose_requirement_draft(
                StepFence::Unleased,
                amend_requirement_draft(step, &seen, "amended by the draft"),
            )
            .await
            .expect("propose the amend");
        // The run is done only now: its step proposed while the run was queued.
        assert!(
            WriteStore::transition_run(
                &db.store,
                run,
                RunStatus::Queued,
                RunStatus::Running,
                chrono::Utc::now()
            )
            .await
            .expect("start the run"),
            "round {round}: the run starts"
        );
        WriteStore::finish_run(&db.store, run, RunStatus::Done, None, chrono::Utc::now())
            .await
            .expect("finish the run, so `done` closes the item");
        let close = CloseOutAccept {
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![AcceptedReconfirm {
                requirement: cited.id,
                kind: CitationKind::Addresses,
                version: seen.version,
            }],
        };
        let summary = NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: "summary".to_owned(),
            title: format!("round {round} summary"),
            body: String::new(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        };
        let accept = accept_requirement(&draft, vec![amend_as_proposed(&draft, &seen)]);

        let forced = match round {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        let holder = match forced {
            Some(_) => {
                let mut holder = db.pool.begin().await.expect("begin the lock holder");
                sqlx::query("SELECT 1 FROM requirement WHERE id = $1 FOR UPDATE")
                    .bind(cited.id.as_uuid())
                    .execute(&mut *holder)
                    .await
                    .expect("hold the requirement row");
                Some(holder)
            }
            None => None,
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(if forced.is_some() {
            1
        } else {
            2
        }));
        let spawn_close = {
            let (store, start) = (closer.clone(), std::sync::Arc::clone(&start));
            let (close, summary) = (close.clone(), summary.clone());
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    WriteStore::close_out_accepted(&store, item, &close, summary, &[])
                        .await
                        .map(|_| ())
                })
            }
        };
        let spawn_accept = {
            let (store, start) = (accepter.clone(), std::sync::Arc::clone(&start));
            let accept = accept.clone();
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    store.accept_requirement_draft(accept).await
                })
            }
        };
        let (closing, accepting) = match forced {
            None => (spawn_close(), spawn_accept()),
            Some(true) => {
                let closing = spawn_close();
                lock_waiters_reach(&db.pool, 1).await;
                let accepting = spawn_accept();
                lock_waiters_reach(&db.pool, 2).await;
                (closing, accepting)
            }
            Some(false) => {
                let accepting = spawn_accept();
                lock_waiters_reach(&db.pool, 1).await;
                let closing = spawn_close();
                lock_waiters_reach(&db.pool, 2).await;
                (closing, accepting)
            }
        };
        if let Some(holder) = holder {
            holder.commit().await.expect("release the requirement row");
        }
        let closed = closing.await.expect("the close-out task completes");
        let accepted = accepting.await.expect("the accept task completes");
        assert!(
            !is_deadlock(&closed) && !is_deadlock(&accepted),
            "round {round}: no deadlock, got {closed:?} / {accepted:?}"
        );
        let accepted = accepted.unwrap_or_else(|err| panic!("round {round}: the accept: {err}"));
        assert_eq!(
            accepted.revised.as_ref().map(|row| row.version),
            Some(seen.version + 1),
            "round {round}: the amend lands at v + 1"
        );
        let row = ReadStore::item(&db.store, item)
            .await
            .expect("read the item")
            .expect("the item exists");
        let close_won = match &closed {
            Ok(()) => {
                assert_eq!(
                    (row.status, row.resolution),
                    (Status::Closed, Some(Resolution::Done)),
                    "round {round}: the close-out closed the item"
                );
                wins[0] += 1;
                true
            }
            Err(StoreError::Constraint(sentence)) => {
                assert_eq!(
                    *sentence,
                    reconfirm_saw_another_version(
                        &cited.key,
                        CitationKind::Addresses,
                        seen.version,
                        seen.version + 1
                    ),
                    "round {round}: the close-out lost to the amend"
                );
                assert_eq!(
                    (row.status, row.resolution),
                    (Status::Open, None),
                    "round {round}: a refused close-out leaves the item open"
                );
                wins[1] += 1;
                false
            }
            Err(other) => panic!("round {round}: the close-out failed otherwise: {other:?}"),
        };
        if let Some(close_first) = forced {
            assert_eq!(
                close_won, close_first,
                "round {round}: the racer that queued first on the row wins"
            );
        }
        let citations = WorkerStore::item_requirements(&db.store, item)
            .await
            .expect("read the citations");
        assert!(
            citations.iter().any(|citation| {
                citation.requirement.id == cited.id && citation.kind == CitationKind::Amends
            }),
            "round {round}: the accept cited the requirement as the proposing item's amend"
        );
    }
    assert!(
        wins.iter().all(|won| *won > 0),
        "both orders were seen: {wins:?}"
    );
    closer.close().await;
    accepter.close().await;
    db.drop_db().await;
}

/// MOD-118 M4 D7: two accepts of one `split` draft at once. The draft's row lock orders them: one
/// mints its parts, the other then reads the draft accepted and is refused, so the parent is
/// refined by the two new rows once and the area's counter moved twice.
#[tokio::test]
async fn two_accepts_of_one_split_mint_once() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let parent = requirement_head(store, ids::REQ_PLT_1).await;
    let refined = |rows: Vec<Requirement>| rows.len();
    let before = refined(
        ReadStore::requirement_refinements(store, parent.id)
            .await
            .expect("refinements"),
    );
    let draft = store
        .propose_requirement_draft(
            StepFence::Unleased,
            split_requirement_draft(
                step,
                &parent,
                &[
                    (ids::AREA_DRV, "halt on request"),
                    (ids::AREA_DRV, "resume"),
                ],
            ),
        )
        .await
        .expect("propose the split");
    let (a, b) = tokio::join!(
        store.accept_requirement_draft(accept_requirement(&draft, parts_as_proposed(&draft))),
        store.accept_requirement_draft(accept_requirement(&draft, parts_as_proposed(&draft))),
    );
    let (won, lost) = match (a, b) {
        (Ok(won), Err(lost)) | (Err(lost), Ok(won)) => (won, lost),
        other => panic!("exactly one acceptance wins, got {other:?}"),
    };
    assert_eq!(
        lost,
        StoreError::Constraint(draft_decided(draft.reference(), DraftStatus::Accepted)),
        "the second acceptance reads the draft accepted"
    );
    assert_eq!(won.minted.len(), 2, "the winner minted both parts");
    assert_eq!(
        refined(
            ReadStore::requirement_refinements(store, parent.id)
                .await
                .expect("refinements")
        ),
        before + 2,
        "the parent gained exactly the two new rows"
    );
    let stored = store
        .requirement_draft(draft.id)
        .await
        .expect("read the draft")
        .expect("the draft is kept");
    assert_eq!(
        stored
            .parts
            .iter()
            .map(|part| part.minted_id)
            .collect::<Vec<_>>(),
        won.minted
            .iter()
            .map(|row| Some(row.id))
            .collect::<Vec<_>>(),
        "each part names the requirement it minted"
    );
    db.drop_db().await;
}

/// MOD-118 M4 D7: a `split` accept races a withdraw of the parent it refines. The mint reads the
/// parent `FOR SHARE` and the withdraw takes it `FOR UPDATE`, so the two serialise: the accept
/// commits first (every part minted, then the withdraw lands), or the withdraw does and the accept
/// is refused for the withdrawn parent with nothing minted. Never some of the parts, and never a
/// deadlock. Rounds 0 and 1 fix the order as the close-out race's do (the accept first, then the
/// withdraw first); the other six release the pair together by a barrier. Each round has a
/// database of its own, since a requirement is withdrawn once.
#[tokio::test(flavor = "multi_thread")]
async fn a_split_accept_racing_a_parent_withdraw_mints_all_or_none() {
    let mut wins = [0_u32; 2];
    for round in 0_u32..8 {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        let [accepter, withdrawer] = two_racing_stores(&db).await;
        let (_, step) = proposer(&db.store).await;
        let parent = requirement_head(&db.store, ids::REQ_PLT_1).await;
        let before = ReadStore::requirement_refinements(&db.store, parent.id)
            .await
            .expect("refinements")
            .len();
        let draft = db
            .store
            .propose_requirement_draft(
                StepFence::Unleased,
                split_requirement_draft(
                    step,
                    &parent,
                    &[
                        (ids::AREA_DRV, "halt on request"),
                        (ids::AREA_DRV, "resume"),
                        (ids::AREA_DRV, "report"),
                    ],
                ),
            )
            .await
            .expect("propose the split");
        let accept = accept_requirement(&draft, parts_as_proposed(&draft));

        let forced = match round {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        let holder = match forced {
            Some(_) => {
                let mut holder = db.pool.begin().await.expect("begin the lock holder");
                sqlx::query("SELECT 1 FROM requirement WHERE id = $1 FOR UPDATE")
                    .bind(parent.id.as_uuid())
                    .execute(&mut *holder)
                    .await
                    .expect("hold the parent row");
                Some(holder)
            }
            None => None,
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(if forced.is_some() {
            1
        } else {
            2
        }));
        let spawn_accept = {
            let (store, start) = (accepter.clone(), std::sync::Arc::clone(&start));
            let accept = accept.clone();
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    store.accept_requirement_draft(accept).await
                })
            }
        };
        let spawn_withdraw = {
            let (store, start) = (withdrawer.clone(), std::sync::Arc::clone(&start));
            let (id, version) = (parent.id, parent.version);
            move || {
                tokio::spawn(async move {
                    start.wait().await;
                    store
                        .withdraw_requirement(
                            id,
                            version,
                            ids::HTUI_ANA_2,
                            ids::USER,
                            Some(ids::BOX),
                        )
                        .await
                })
            }
        };
        let (accepting, withdrawing) = match forced {
            None => (spawn_accept(), spawn_withdraw()),
            Some(true) => {
                let accepting = spawn_accept();
                lock_waiters_reach(&db.pool, 1).await;
                let withdrawing = spawn_withdraw();
                lock_waiters_reach(&db.pool, 2).await;
                (accepting, withdrawing)
            }
            Some(false) => {
                let withdrawing = spawn_withdraw();
                lock_waiters_reach(&db.pool, 1).await;
                let accepting = spawn_accept();
                lock_waiters_reach(&db.pool, 2).await;
                (accepting, withdrawing)
            }
        };
        if let Some(holder) = holder {
            holder.commit().await.expect("release the parent row");
        }
        let accepted = accepting.await.expect("the accept task completes");
        let withdrawn = withdrawing.await.expect("the withdraw task completes");
        assert!(
            !is_deadlock(&accepted) && !is_deadlock(&withdrawn),
            "round {round}: no deadlock, got {accepted:?} / {withdrawn:?}"
        );
        assert!(
            matches!(
                withdrawn,
                Ok(htui_core::model::RequirementUpdate::Updated(_))
            ),
            "round {round}: the withdraw lands, got {withdrawn:?}"
        );
        let refinements = ReadStore::requirement_refinements(&db.store, parent.id)
            .await
            .expect("refinements")
            .len();
        let stored = db
            .store
            .requirement_draft(draft.id)
            .await
            .expect("read the draft")
            .expect("the draft is kept");
        let accept_won = match accepted {
            Ok(won) => {
                assert_eq!(won.minted.len(), 3, "round {round}: every part is minted");
                assert_eq!(refinements, before + 3, "round {round}: all three rows");
                assert_eq!(stored.status, DraftStatus::Accepted, "round {round}");
                wins[0] += 1;
                true
            }
            Err(lost) => {
                assert_eq!(
                    lost,
                    StoreError::Constraint(requirement_withdrawn(&parent.key)),
                    "round {round}: the accept finds the parent withdrawn"
                );
                assert_eq!(refinements, before, "round {round}: no row is minted");
                assert_eq!(stored.status, DraftStatus::Pending, "round {round}");
                assert!(
                    stored.parts.iter().all(|part| part.minted_id.is_none()),
                    "round {round}: no part names a requirement"
                );
                wins[1] += 1;
                false
            }
        };
        if let Some(accept_first) = forced {
            assert_eq!(
                accept_won, accept_first,
                "round {round}: the racer that queued first on the row wins"
            );
        }
        accepter.close().await;
        withdrawer.close().await;
        db.drop_db().await;
    }
    assert!(
        wins.iter().all(|won| *won > 0),
        "both orders were seen: {wins:?}"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-154 T1: status requests (`htui_core::store::DraftStore`, D1-D4)
// ------------------------------------------------------------------------------------------

#[tokio::test]
async fn pg_store_status_request_conformance() {
    for name in STATUS_REQUEST_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        run_status_request_case(name, &db.store).await;
        db.drop_db().await;
    }
}

#[test]
fn status_request_case_list_matches_mem_store() {
    assert_eq!(
        STATUS_REQUEST_CASES.len(),
        10,
        "MOD-154 T1's ten status-request cases"
    );
}

#[tokio::test]
async fn the_writer_forwards_status_requests() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let mut seen = Vec::new();
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let (run, step) = proposer(&writer).await;
        let r1 = writer
            .propose_status_request(
                StepFence::Unleased,
                htui_core::model::NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status: Status::Blocked,
                    resolution: None,
                    reason: "need review".to_owned(),
                    step,
                },
            )
            .await
            .unwrap_or_else(|err| panic!("{}: propose: {err}", writer.label()));
        let r2 = writer
            .propose_status_request(
                StepFence::Unleased,
                htui_core::model::NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status: Status::Closed,
                    resolution: Some(htui_core::model::Resolution::Done),
                    reason: "all good".to_owned(),
                    step,
                },
            )
            .await
            .expect("propose second");
        assert_eq!(
            writer
                .run_status_requests(run)
                .await
                .expect("run_status_requests"),
            vec![r1.clone(), r2.clone()],
            "{}: run_status_requests",
            writer.label()
        );
        assert_eq!(
            writer
                .item_pending_status_requests(ids::HTUI_ANA_2)
                .await
                .expect("item_pending_status_requests"),
            vec![r1.clone(), r2.clone()],
            "{}: item_pending_status_requests",
            writer.label()
        );
        assert_eq!(
            writer.status_request(r1.id).await.expect("status_request"),
            Some(r1.clone()),
            "{}: status_request",
            writer.label()
        );
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let waiting: Vec<_> = writer
            .pending_status_requests(&scope)
            .await
            .expect("pending_status_requests")
            .into_iter()
            .filter(|row| row.run_id == run)
            .map(|row| {
                (
                    row.request,
                    row.requested_status,
                    row.resolution,
                    row.reason,
                )
            })
            .collect();
        assert_eq!(
            waiting,
            vec![
                (r1.id, Status::Blocked, None, "need review".to_owned()),
                (
                    r2.id,
                    Status::Closed,
                    Some(htui_core::model::Resolution::Done),
                    "all good".to_owned()
                ),
            ],
            "{}: pending_status_requests",
            writer.label()
        );
        let accepted = writer
            .accept_status_request(r1.id, ids::USER)
            .await
            .unwrap_or_else(|err| panic!("{}: accept: {err}", writer.label()));
        assert_eq!(accepted.status, DraftStatus::Accepted);
        let rejected = writer
            .reject_status_request(r2.id, ids::USER, Some("not yet".to_owned()))
            .await
            .unwrap_or_else(|err| panic!("{}: reject: {err}", writer.label()));
        assert_eq!(rejected.status, DraftStatus::Rejected);
        seen.push(
            writer
                .run_status_requests(run)
                .await
                .expect("run_status_requests")
                .into_iter()
                .map(|r| {
                    (
                        r.requested_status,
                        r.resolution,
                        r.reason,
                        r.status,
                        r.decision_reason,
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(seen[0], seen[1], "both arms answer alike");
    db.drop_db().await;
}

#[tokio::test]
async fn the_status_request_cap_holds_under_concurrent_proposals() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (run, step) = proposer(store).await;
    let answers = futures::future::join_all((0..25).map(|n| {
        store.propose_status_request(
            StepFence::Unleased,
            htui_core::model::NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: format!("raced {n}"),
                step,
            },
        )
    }))
    .await;
    let (admitted, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    assert_eq!(admitted.len(), STATUS_REQUESTS_PER_RUN);
    for refusal in refused {
        assert_eq!(
            refusal.map(|r| r.id),
            Err(StoreError::Constraint(status_request_cap_reached()))
        );
    }
    assert_eq!(
        store
            .run_status_requests(run)
            .await
            .expect("run_status_requests")
            .len(),
        STATUS_REQUESTS_PER_RUN
    );
    db.drop_db().await;
}

#[tokio::test]
async fn two_accepts_of_one_status_request_have_one_winner() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let req = store
        .propose_status_request(
            StepFence::Unleased,
            htui_core::model::NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "raced".to_owned(),
                step,
            },
        )
        .await
        .expect("propose");
    warm_pool(store).await;
    let (a, b) = tokio::join!(
        store.accept_status_request(req.id, ids::USER),
        store.accept_status_request(req.id, ids::USER),
    );
    let (won, lost) = match (a, b) {
        (Ok(w), Err(l)) | (Err(l), Ok(w)) => (w, l),
        other => panic!("exactly one accept wins: {other:?}"),
    };
    assert_eq!(won.status, DraftStatus::Accepted);
    assert_eq!(
        lost,
        StoreError::Constraint(status_request_decided(DraftStatus::Accepted))
    );
    assert_eq!(
        ReadStore::item(store, ids::HTUI_ANA_2)
            .await
            .expect("read")
            .expect("item")
            .status,
        Status::Blocked
    );
    db.drop_db().await;
}

#[tokio::test]
async fn an_accept_racing_a_reject_of_one_status_request_has_one_winner() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let (_, step) = proposer(store).await;
    let req = store
        .propose_status_request(
            StepFence::Unleased,
            htui_core::model::NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "race accept vs reject".to_owned(),
                step,
            },
        )
        .await
        .expect("propose");
    warm_pool(store).await;
    let (acc, rej) = tokio::join!(
        store.accept_status_request(req.id, ids::USER),
        store.reject_status_request(req.id, ids::USER, Some("no".to_owned())),
    );
    assert!(!is_deadlock(&acc) && !is_deadlock(&rej));
    match (acc, rej) {
        (Ok(a), Err(l)) => {
            assert_eq!(a.status, DraftStatus::Accepted);
            assert_eq!(
                l,
                StoreError::Constraint(status_request_decided(DraftStatus::Accepted))
            );
        }
        (Err(l), Ok(r)) => {
            assert_eq!(r.status, DraftStatus::Rejected);
            assert_eq!(
                l,
                StoreError::Constraint(status_request_decided(DraftStatus::Rejected))
            );
        }
        other => panic!("exactly one decision wins: {other:?}"),
    }
    db.drop_db().await;
}

/// MOD-154 D3/D4: `accept_status_request` (which locks `item FOR UPDATE` then `status_request FOR UPDATE`)
/// racing `close_out_accepted` (which locks `item FOR UPDATE`, closes the item, and settles pending
/// status requests) never deadlocks. Rounds 0 and 1 force both arrival orders via a third connection
/// holding `item FOR UPDATE`.
#[tokio::test(flavor = "multi_thread")]
async fn accept_status_request_racing_close_out_never_deadlocks() {
    let mut orders = [0usize; 2];
    for round in 0..10 {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        let req = db
            .store
            .propose_status_request(
                StepFence::Unleased,
                htui_core::model::NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status: Status::Blocked,
                    resolution: None,
                    reason: "race close-out".to_owned(),
                    step: ids::STEP_R3_RESEARCH_A,
                },
            )
            .await
            .expect("propose on ANA-1");
        let list = WorkerStore::close_out_checklist(&db.store, ids::HTUI_ANA_1)
            .await
            .expect("checklist");
        let seen = list
            .suspect
            .iter()
            .find(|row| {
                row.requirement.id == ids::REQ_ENT_1
                    && row.kind == htui_core::model::CitationKind::Addresses
            })
            .expect("ANA-1 suspect citation")
            .requirement
            .version;
        let accept_close = CloseOutAccept {
            resolution: htui_core::model::Resolution::Rejected,
            names: None,
            reconfirm: vec![htui_core::model::AcceptedReconfirm {
                requirement: ids::REQ_ENT_1,
                kind: htui_core::model::CitationKind::Addresses,
                version: seen,
            }],
        };
        let summary = NewDocument {
            id: DocumentId::new(),
            item_id: ids::HTUI_ANA_1,
            kind: "summary".to_owned(),
            title: "summary".to_owned(),
            body: String::new(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        };

        let [accepter, closer] = two_racing_stores(&db).await;
        let forced = match round {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        let (closed, accepted) = if let Some(accept_first) = forced {
            let mut tx = db.pool.begin().await.expect("holder tx");
            sqlx::query("SELECT 1 FROM item WHERE id = $1 FOR UPDATE")
                .bind(ids::HTUI_ANA_1.as_uuid())
                .execute(&mut *tx)
                .await
                .expect("hold item");
            let spawn_accept = || {
                let s = accepter.clone();
                let id = req.id;
                tokio::spawn(async move { s.accept_status_request(id, ids::USER).await })
            };
            let spawn_close = || {
                let s = closer.clone();
                let a = accept_close.clone();
                let doc = summary.clone();
                tokio::spawn(async move {
                    WriteStore::close_out_accepted(&s, ids::HTUI_ANA_1, &a, doc, &[]).await
                })
            };
            let (close_task, accept_task) = if accept_first {
                let a = spawn_accept();
                lock_waiters_reach(&db.pool, 1).await;
                let c = spawn_close();
                (c, a)
            } else {
                let c = spawn_close();
                lock_waiters_reach(&db.pool, 1).await;
                let a = spawn_accept();
                (c, a)
            };
            lock_waiters_reach(&db.pool, 2).await;
            tx.commit().await.expect("release item");
            let clo = close_task.await.expect("join close");
            let acc = accept_task.await.expect("join accept");
            (clo, acc)
        } else {
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let b1 = barrier.clone();
            let b2 = barrier.clone();
            let s1 = accepter.clone();
            let s2 = closer.clone();
            let id = req.id;
            tokio::join!(
                async move {
                    b1.wait().await;
                    WriteStore::close_out_accepted(
                        &s2,
                        ids::HTUI_ANA_1,
                        &accept_close,
                        summary,
                        &[],
                    )
                    .await
                },
                async move {
                    b2.wait().await;
                    s1.accept_status_request(id, ids::USER).await
                }
            )
        };

        assert!(
            !is_deadlock(&closed) && !is_deadlock(&accepted),
            "round {round}: no deadlock, got {closed:?} / {accepted:?}"
        );
        closed.expect("Rejected close-out succeeds in either arrival order");
        let stored = db
            .store
            .status_request(req.id)
            .await
            .expect("read")
            .expect("present");
        match accepted {
            Ok(acc) => {
                assert_eq!(acc.status, DraftStatus::Accepted, "round {round}");
                assert_eq!(stored.status, DraftStatus::Accepted, "round {round}");
                orders[0] += 1;
            }
            Err(err) => {
                assert!(
                    err == StoreError::Constraint(status_request_decided(DraftStatus::Rejected))
                        || err == StoreError::Constraint(status_request_item_closed("ANA-1")),
                    "round {round}: expected decided or item closed, got {err:?}"
                );
                assert_eq!(stored.status, DraftStatus::Rejected, "round {round}");
                orders[1] += 1;
            }
        }
        accepter.close().await;
        closer.close().await;
        db.drop_db().await;
    }
    assert!(
        orders.iter().all(|c| *c > 0),
        "both arrival orders observed: {orders:?}"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-136 M2 T2: a coordinator turn's drafts, follow-ups and resolutions
// ------------------------------------------------------------------------------------------

#[tokio::test]
async fn pg_store_coordinator_draft_conformance() {
    for name in COORDINATOR_DRAFT_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        println!("coordinator draft case {name}");
        run_coordinator_draft_case(name, &db.store).await;
        db.drop_db().await;
    }
}

#[test]
fn coordinator_draft_case_list_matches_mem_store() {
    assert_eq!(
        COORDINATOR_DRAFT_CASES.len(),
        20,
        "MOD-136 M2 T2's eight, T3's six, review fix round F1's one and M4 T2's five coordinator \
         draft cases, the count htui-core's draft_store pins for MemStore"
    );
}

/// A turn of `htui`'s own coordinator, started as the host starts one.
async fn htui_coordinator_turn(store: &impl WriteStore) -> htui_core::model::CoordinatorRunSpec {
    let spec = htui_core::model::CoordinatorRunSpec::mint(
        htui_core::model::CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    WriteStore::start_coordinator_run(store, &spec)
        .await
        .expect("start the coordinator's turn");
    spec
}

/// S3: `item_draft.for_item_id` is `ON DELETE CASCADE`: deleting the item a follow-up is for
/// takes that follow-up and leaves the turn and its other follow-ups. (The conformance case can
/// only delete the whole project, which takes the turn too.)
#[tokio::test]
async fn a_follow_up_goes_with_the_item_it_is_for_by_its_foreign_key() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let turn = htui_coordinator_turn(store).await;
    let probe = WriteStore::mint_item(
        store,
        new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "the item a follow-up is for",
        ),
    )
    .await
    .expect("mint the item");
    let doomed = store
        .propose_follow_up(
            StepFence::Unleased,
            new_draft(turn.step_id, "for the probe"),
            probe.id,
        )
        .await
        .expect("propose a follow-up for the probe");
    let kept = store
        .propose_follow_up(
            StepFence::Unleased,
            new_draft(turn.step_id, "for ANA-2"),
            ids::HTUI_ANA_2,
        )
        .await
        .expect("propose a follow-up for ANA-2");
    assert_eq!(
        store.follow_ups_for(probe.id).await.expect("follow-ups"),
        vec![doomed.clone()],
        "the follow-up is pending before the delete"
    );

    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(probe.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("delete the probe item");

    assert!(
        store
            .follow_ups_for(probe.id)
            .await
            .expect("follow-ups")
            .is_empty(),
        "the deleted item has no follow-up"
    );
    assert_eq!(
        store.draft(doomed.id).await.expect("read the draft"),
        None,
        "the draft went with its item"
    );
    assert_eq!(
        store.run_drafts(turn.run_id).await.expect("run drafts"),
        vec![kept],
        "the turn keeps its other follow-up"
    );
    assert!(
        ReadStore::run(store, turn.run_id)
            .await
            .expect("read the run")
            .is_some(),
        "and the turn itself stays"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn the_writer_forwards_coordinator_proposals() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let turn = htui_coordinator_turn(&writer).await;
        let draft = writer
            .propose_follow_up(
                StepFence::Unleased,
                new_draft(turn.step_id, "forwarded"),
                ids::HTUI_ANA_2,
            )
            .await
            .unwrap_or_else(|err| panic!("{}: propose_follow_up: {err}", writer.label()));
        let request = writer
            .propose_resolution(
                StepFence::Unleased,
                htui_core::model::NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status: Status::Closed,
                    resolution: Some(htui_core::model::Resolution::Done),
                    reason: "forwarded".to_owned(),
                    step: turn.step_id,
                },
                ids::HTUI_ANA_2,
            )
            .await
            .unwrap_or_else(|err| panic!("{}: propose_resolution: {err}", writer.label()));
        assert_eq!(
            writer
                .follow_ups_for(ids::HTUI_ANA_2)
                .await
                .expect("follow_ups_for"),
            vec![draft.clone()],
            "{}: follow_ups_for",
            writer.label()
        );
        assert_eq!(
            writer
                .item_pending_status_requests(ids::HTUI_ANA_2)
                .await
                .expect("item_pending_status_requests"),
            vec![request],
            "{}: the resolution is the item's request",
            writer.label()
        );
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        let waiting = writer.pending_drafts(&scope).await.expect("pending_drafts");
        assert_eq!(
            waiting
                .iter()
                .filter(|row| row.run_id == turn.run_id)
                .map(|row| (&row.proposer, row.draft))
                .collect::<Vec<_>>(),
            vec![(
                &htui_core::model::WaitingSubject::Coordinator(turn.owner),
                draft.reference()
            )],
            "{}: pending_drafts lists it under the coordinator",
            writer.label()
        );
    }
    db.drop_db().await;
}

// ------------------------------------------------------------------------------------------
// MOD-136 M2 T3: citation proposals, amends for an item, close-out settles them
// ------------------------------------------------------------------------------------------

/// The id, action, status, decider and whether it is decided, of every proposal row, by creation.
async fn proposal_rows(
    pool: &sqlx::PgPool,
) -> Vec<(uuid::Uuid, String, String, Option<uuid::Uuid>, bool)> {
    sqlx::query_as(
        "SELECT id, action, status, decided_by, decided_at IS NOT NULL
           FROM citation_proposal ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await
    .expect("read the proposal rows")
}

/// Reads the `citation_proposal` rows back and checks each against what the conformance case that
/// settled them says it decided: every decided proposal has its status, the closer and a time, and
/// another item's proposal is still pending. (No trait read lists a settled proposal.)
async fn assert_settled(pool: &sqlx::PgPool, settled: &SettledCitationProposals) {
    let rows = proposal_rows(pool).await;
    for (id, status) in &settled.decided {
        let row = rows
            .iter()
            .find(|row| row.0 == id.as_uuid())
            .unwrap_or_else(|| panic!("proposal {id} is stored"));
        assert_eq!(
            (row.2.as_str(), row.3, row.4),
            (status.as_str(), Some(settled.closer.as_uuid()), true),
            "proposal {id} ({}): decided by the closer",
            row.1
        );
    }
    let theirs = rows
        .iter()
        .find(|row| row.0 == settled.untouched.as_uuid())
        .expect("the other item's proposal is stored");
    assert_eq!(
        (theirs.2.as_str(), theirs.3, theirs.4),
        ("pending", None, false),
        "another item's proposal is left pending"
    );
}

/// S5, D6: close-out of an item decides each of its pending proposals by the closer: a re-confirm
/// by whether the close re-stamped its citation, an amend by its requirement draft's status; another
/// item's proposal stays pending. (No trait read lists a settled proposal, so this reads the table.)
#[tokio::test]
async fn close_out_decides_each_citation_proposal_by_the_closer() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let settled = settle_an_items_citation_proposals(&db.store).await;
    assert_settled(&db.pool, &settled).await;
    // Review F1 1: the draft of the amend the close rejected is rejected by the closer in the same
    // write, through the row update `reject_requirement_draft` makes (the status, the decider, the
    // time and the reason), and a draft that was accepted or rejected before keeps its own.
    // In the order the case proposes them: accepted before the close, left pending, rejected
    // before the close.
    let drafts: Vec<(String, Option<uuid::Uuid>, bool, Option<String>)> = sqlx::query_as(
        "SELECT d.status, d.decided_by, d.decided_at IS NOT NULL, d.reason
           FROM citation_proposal p JOIN requirement_draft d ON d.id = p.requirement_draft_id
          WHERE p.item_id = $1 ORDER BY p.created_at, p.id",
    )
    .bind(ids::HTUI_ANA_1.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the amend proposals' drafts");
    let user = Some(ids::USER.as_uuid());
    assert_eq!(
        drafts,
        [
            ("accepted".to_owned(), user, true, None),
            (
                "rejected".to_owned(),
                user,
                true,
                Some("item closed as done".to_owned())
            ),
            ("rejected".to_owned(), user, true, None),
        ],
        "the accepted draft stays accepted, the pending one is rejected by the close, and the one \
         rejected before keeps its own decision"
    );
    db.drop_db().await;
}

/// Review F1 2: close-out accepts a re-confirm proposal only when the person's re-confirm stamps the
/// version the proposal read, on Postgres's own rows.
#[tokio::test]
async fn close_out_accepts_a_reconfirm_proposal_only_at_the_version_it_read() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let settled = settle_reconfirms_by_the_version_they_were_read_at(&db.store).await;
    assert_settled(&db.pool, &settled).await;
    db.drop_db().await;
}

/// Review F1 7: twenty-five re-confirms of one coordinator turn proposed at once; the run's advisory
/// lock counts them one at a time, so exactly twenty land and the rest are refused with the cap.
#[tokio::test]
async fn citation_proposal_cap_holds_under_concurrent_proposals() {
    use htui_core::model::{
        CITATION_PROPOSALS_PER_RUN, CitationAction, CitationKind, CitationProposalId,
        NewCitationProposal,
    };
    use htui_core::store::draft::citation_proposal_cap_reached;

    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let turn = htui_coordinator_turn(store).await;
    let head = WorkerStore::requirement(store, ids::REQ_ENT_1)
        .await
        .expect("read ENT-1")
        .expect("ENT-1");
    let answers = futures::future::join_all((0..25).map(|n| {
        store.propose_citation(
            StepFence::Unleased,
            NewCitationProposal {
                id: CitationProposalId::new(),
                item: ids::HTUI_ANA_1,
                requirement: ids::REQ_ENT_1,
                kind: CitationKind::Addresses,
                version_seen: head.version,
                action: CitationAction::Reconfirm,
                amend: None,
                rationale: format!("raced {n}"),
                step: turn.step_id,
            },
        )
    }))
    .await;
    let (admitted, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    assert_eq!(
        admitted.len(),
        CITATION_PROPOSALS_PER_RUN,
        "exactly the cap lands"
    );
    for refusal in refused {
        assert_eq!(
            refusal.map(|proposal| proposal.id),
            Err(StoreError::Constraint(citation_proposal_cap_reached())),
            "the rest are refused with the cap"
        );
    }
    assert_eq!(
        store
            .item_citation_proposals(ids::HTUI_ANA_1)
            .await
            .expect("item_citation_proposals")
            .len(),
        CITATION_PROPOSALS_PER_RUN,
        "the item holds exactly the cap"
    );
    db.drop_db().await;
}

/// S5: a close-out that accepts follow-ups (`close_out_with_follow_ups`) settles the item's citation
/// proposals in the same write, as `close_out_accepted` does.
#[tokio::test]
async fn a_close_out_with_follow_ups_settles_citation_proposals_too() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let turn = htui_coordinator_turn(store).await;
    plant_coordinator_proposals(store, turn.run_id, turn.step_id).await;
    let follow_up = store
        .follow_ups_for(ids::HTUI_ANA_1)
        .await
        .expect("follow-ups")
        .pop()
        .expect("the planted follow-up");
    let seen = WorkerStore::requirement(store, ids::REQ_ENT_1)
        .await
        .expect("read ENT-1")
        .expect("ENT-1")
        .version;
    let accept = CloseOutAccept {
        resolution: htui_core::model::Resolution::Done,
        names: None,
        reconfirm: vec![htui_core::model::AcceptedReconfirm {
            requirement: ids::REQ_ENT_1,
            kind: htui_core::model::CitationKind::Addresses,
            version: seen,
        }],
    };
    let summary = NewDocument {
        id: DocumentId::new(),
        item_id: ids::HTUI_ANA_1,
        kind: "summary".to_owned(),
        title: "summary of ANA-1".to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: chrono::Utc::now(),
    };
    store
        .close_out_with_follow_ups(
            ids::HTUI_ANA_1,
            &accept,
            &CloseOutFollowUps {
                accepted: std::iter::once((follow_up.id, ItemId::new())).collect(),
                decided_by: ids::USER,
                box_id: Some(ids::BOX),
            },
            summary,
            &[],
        )
        .await
        .expect("close ANA-1 with its follow-up");

    let user = Some(ids::USER.as_uuid());
    assert_eq!(
        proposal_rows(&db.pool)
            .await
            .into_iter()
            .map(|row| (row.1, row.2, row.3, row.4))
            .collect::<Vec<_>>(),
        vec![
            ("reconfirm".to_owned(), "accepted".to_owned(), user, true),
            ("amend".to_owned(), "rejected".to_owned(), user, true),
        ],
        "the re-confirmed citation's proposal is accepted, the amend whose draft is pending rejected"
    );
    db.drop_db().await;
}

/// S1, S3: a proposal goes with the requirement draft it carries and with its item, by their
/// foreign keys, and the turn that proposed it stays.
#[tokio::test]
async fn a_citation_proposal_goes_with_its_draft_and_its_item_by_foreign_keys() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let turn = htui_coordinator_turn(store).await;
    plant_coordinator_proposals(store, turn.run_id, turn.step_id).await;
    assert_eq!(
        proposal_rows(&db.pool)
            .await
            .into_iter()
            .map(|row| row.1)
            .collect::<Vec<_>>(),
        ["reconfirm", "amend"],
        "both proposals are stored"
    );

    sqlx::query("DELETE FROM requirement_draft WHERE for_item_id = $1")
        .bind(ids::HTUI_ANA_1.as_uuid())
        .execute(&db.pool)
        .await
        .expect("delete the amend's requirement draft");
    assert_eq!(
        proposal_rows(&db.pool)
            .await
            .into_iter()
            .map(|row| row.1)
            .collect::<Vec<_>>(),
        ["reconfirm"],
        "the amend proposal went with its requirement draft"
    );

    let probe = WriteStore::mint_item(
        store,
        new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "a probe item"),
    )
    .await
    .expect("mint the probe");
    WriteStore::cite(
        store,
        probe.id,
        ids::REQ_ENT_2,
        htui_core::model::CitationKind::Addresses,
        None,
    )
    .await
    .expect("cite ENT-2");
    let moved = WriteStore::amend_requirement(
        store,
        ids::REQ_ENT_2,
        1,
        htui_core::model::RequirementPatch {
            body: Some("moved past the citation".to_owned()),
            author_id: ids::USER,
            box_id: Some(ids::BOX),
            reason: "amended".to_owned(),
            ..htui_core::model::RequirementPatch::default()
        },
        ids::HTUI_ANA_2,
    )
    .await
    .expect("amend ENT-2");
    assert!(
        matches!(moved, htui_core::model::RequirementUpdate::Updated(_)),
        "the head moves past the probe's stamp"
    );
    let ent_2 = WorkerStore::requirement(store, ids::REQ_ENT_2)
        .await
        .expect("read ENT-2")
        .expect("ENT-2");
    store
        .propose_citation(
            StepFence::Unleased,
            htui_core::model::NewCitationProposal {
                id: htui_core::model::CitationProposalId::new(),
                item: probe.id,
                requirement: ids::REQ_ENT_2,
                kind: htui_core::model::CitationKind::Addresses,
                version_seen: ent_2.version,
                action: htui_core::model::CitationAction::Reconfirm,
                amend: None,
                rationale: "the probe's".to_owned(),
                step: turn.step_id,
            },
        )
        .await
        .expect("propose for the probe");
    assert_eq!(
        proposal_rows(&db.pool).await.len(),
        2,
        "the probe's proposal is stored beside ANA-1's"
    );

    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(probe.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("delete the probe item");
    assert_eq!(
        proposal_rows(&db.pool).await.len(),
        1,
        "the probe's proposal went with its item; ANA-1's stays"
    );
    assert!(
        ReadStore::run(store, turn.run_id)
            .await
            .expect("read the run")
            .is_some(),
        "and the turn itself stays"
    );
    db.drop_db().await;
}

/// S10: the reads a trait does not carry (the queue runner's `ready_items` and the Queue pane's
/// `queue_rows`) answer what they answered before a coordinator's proposals were planted.
#[tokio::test]
async fn coordinator_proposals_leave_the_queue_reads_alone() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let turn = htui_coordinator_turn(store).await;
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let reads = || async {
        (
            format!(
                "{:?}",
                store.ready_items(&scope, ids::BOX).await.expect("ready")
            ),
            format!(
                "{:?}",
                store.queue_rows(ids::BOX).await.expect("queue rows")
            ),
        )
    };
    let before = reads().await;
    plant_coordinator_proposals(store, turn.run_id, turn.step_id).await;
    assert_eq!(
        before,
        reads().await,
        "the queue reads do not see a proposal"
    );
    db.drop_db().await;
}

/// M4 T2, S7: a workspace coordinator's proposals for its members' items leave the queue reads
/// alone as a project turn's do.
#[tokio::test]
async fn a_workspace_coordinators_proposals_leave_the_queue_reads_alone() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let store = &db.store;
    let spec = htui_core::model::CoordinatorRunSpec::mint(
        htui_core::model::CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_PLATFORM,
            scope_row: ids::PROJECT_SCOPE_PLATFORM,
        },
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    WriteStore::start_coordinator_run(store, &spec)
        .await
        .expect("start the workspace coordinator's turn");
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let reads = || async {
        (
            format!(
                "{:?}",
                store.ready_items(&scope, ids::BOX).await.expect("ready")
            ),
            format!(
                "{:?}",
                store.queue_rows(ids::BOX).await.expect("queue rows")
            ),
        )
    };
    let before = reads().await;
    plant_coordinator_proposals(store, spec.run_id, spec.step_id).await;
    assert_eq!(
        before,
        reads().await,
        "the queue reads do not see a workspace turn's proposal"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn the_writer_forwards_citation_proposals() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let turn = htui_coordinator_turn(&writer).await;
        let ent_1 = WorkerStore::requirement(&writer, ids::REQ_ENT_1)
            .await
            .unwrap_or_else(|err| panic!("{}: read ENT-1: {err}", writer.label()))
            .expect("ENT-1");
        let proposal = writer
            .propose_citation(
                StepFence::Unleased,
                htui_core::model::NewCitationProposal {
                    id: htui_core::model::CitationProposalId::new(),
                    item: ids::HTUI_ANA_1,
                    requirement: ids::REQ_ENT_1,
                    kind: htui_core::model::CitationKind::Addresses,
                    version_seen: ent_1.version,
                    action: htui_core::model::CitationAction::Amend,
                    amend: Some((
                        DraftId::new(),
                        htui_core::model::CitationAmend {
                            body: Some("Forwarded.".to_owned()),
                            rationale: None,
                            priority: None,
                        },
                    )),
                    rationale: "forwarded".to_owned(),
                    step: turn.step_id,
                },
            )
            .await
            .unwrap_or_else(|err| panic!("{}: propose_citation: {err}", writer.label()));
        assert_eq!(
            writer
                .item_citation_proposals(ids::HTUI_ANA_1)
                .await
                .expect("item_citation_proposals"),
            vec![proposal.clone()],
            "{}: item_citation_proposals",
            writer.label()
        );
        let draft = proposal.requirement_draft.expect("the amend's draft");
        assert_eq!(
            writer
                .requirement_draft(draft.id)
                .await
                .expect("requirement_draft")
                .map(|row| row.reference()),
            Some(draft),
            "{}: the amend's requirement draft is written with it",
            writer.label()
        );
    }
    db.drop_db().await;
}
