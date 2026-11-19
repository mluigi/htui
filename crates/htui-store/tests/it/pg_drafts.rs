//! MOD-112 M5's draft store (`htui_core::store::DraftStore`, plan D1-D8) over Postgres: the
//! thirteen `DRAFT_CASES` against `PgStore`, then what only Postgres can show (two accepts racing
//! one draft, a refused accept rolling the key counter back, a close-out racing an accept of its
//! follow-ups) and the `Writer`'s forwarding.
//!
//! Each conformance case gets its own database, as `pg_conformance.rs` does: every case writes.

use htui_core::fixtures::ids;
use htui_core::model::{
    AcceptDraft, CloseOutAccept, CloseOutFollowUps, DocumentId, DraftId, DraftStatus,
    GraphSnapshot, ItemId, ItemKindId, NewDocument, NewDraft, NewItem, NewRun, NewRunStep,
    ProjectId, RunId, RunMode, Scope, Status, StepId, StepRole,
};
use htui_core::store::draft::conformance::{DRAFT_CASES, run_draft_case};
use htui_core::store::{
    DraftStore, MemStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore,
    draft_cap_reached, draft_decided, item_kind_not_in_project,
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
            item_id: ids::HTUI_ANA_2,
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
