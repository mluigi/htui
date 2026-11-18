//! MOD-112 M5's draft store (`htui_core::store::DraftStore`, plan D1-D8) over Postgres: the
//! eleven `DRAFT_CASES` against `PgStore`, then what only Postgres can show (two accepts racing
//! one draft, a refused accept rolling the key counter back) and the `Writer`'s forwarding.
//!
//! Each conformance case gets its own database, as `pg_conformance.rs` does: every case writes.

use htui_core::fixtures::ids;
use htui_core::model::{
    AcceptDraft, DraftId, DraftStatus, GraphSnapshot, ItemId, ItemKindId, NewDraft, NewItem,
    NewRun, NewRunStep, ProjectId, RunId, RunMode, Scope, StepId, StepRole,
};
use htui_core::store::draft::conformance::{DRAFT_CASES, run_draft_case};
use htui_core::store::{
    DraftStore, MemStore, ReadStore, StepFence, StoreError, WriteStore, draft_decided,
    item_kind_not_in_project,
};
use htui_store::Writer;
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
        11,
        "MOD-112 M5's eleven draft cases, the count htui-core's draft_store pins for MemStore"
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

/// D4: the `Writer` forwards every draft method to its arm, so both arms answer a run's drafts
/// alike after one proposal.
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
        seen.push(
            listed
                .into_iter()
                .map(|d| (d.number, d.title, d.body, d.status, d.project_id, d.kind_id))
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(seen[0], seen[1], "both arms answer alike");
    db.drop_db().await;
}
