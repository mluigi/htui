//! MOD-12 M1: the queue surface (queueing, batches and their close).

use super::*;

/// MOD-125 D3: `queue_item` records the workspace the item was queued from; a repeat with
/// another workspace answers the stored entry unchanged; an unknown workspace is a
/// foreign-key refusal that stores nothing.
#[tokio::test]
async fn queue_item_records_its_workspace() {
    let store = MemStore::demo();
    let at = Utc::now();
    let refused = store
        .queue_item(
            ids::HTUI_CLEAN_1,
            ids::BOX,
            Some(crate::model::WorkspaceId::new()),
            ids::USER,
            at,
        )
        .await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "an unknown workspace is refused: {refused:?}"
    );
    assert!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total")
            .is_empty(),
        "the refusal stored nothing"
    );

    let entry = store
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            Some(ids::WORKSPACE_PLATFORM),
            ids::USER,
            at,
        )
        .await
        .expect("an open item queues");
    assert_eq!(entry.workspace_id, Some(ids::WORKSPACE_PLATFORM));
    assert_eq!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total"),
        vec![entry.clone()],
        "the stored entry carries the workspace"
    );

    let again = store
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            None,
            ids::USER,
            at + TimeDelta::minutes(1),
        )
        .await
        .expect("a repeat is answered");
    assert_eq!(
        again, entry,
        "a repeat answers the stored entry, its workspace included"
    );
}

/// MOD-125 M2 D10 (M1 review L-3): queueing an item under a workspace that is gone is refused
/// in [`workspace_gone`](crate::store::workspace_gone)'s sentence, and nothing is queued. The
/// Postgres half is `pg_criteria.rs::queue_item_naming_a_gone_workspace_reads_switch_workspace`.
#[tokio::test]
async fn queue_item_naming_a_gone_workspace_reads_switch_workspace() {
    let store = MemStore::demo();
    let workspace = store
        .create_workspace(crate::model::NewWorkspace {
            id: crate::model::WorkspaceId::new(),
            slug: "gone".to_owned(),
            name: "Gone".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    store
        .delete_workspace(workspace)
        .await
        .expect("the workspace is deleted");

    let refused = store
        .queue_item(
            ids::HTUI_CLEAN_1,
            ids::BOX,
            Some(workspace),
            ids::USER,
            Utc::now(),
        )
        .await;
    assert_eq!(
        refused,
        Err(StoreError::Constraint(crate::store::workspace_gone())),
        "a gone workspace reads \"switch workspace\""
    );
    assert!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total")
            .iter()
            .all(|entry| entry.item_id != ids::HTUI_CLEAN_1),
        "the refusal queued nothing"
    );
}

/// MOD-147 D8: a scope row's queue entry carries its workspace: `None` is filled; another
/// workspace is refused and queues nothing, also on a re-queue of an item already queued
/// (checked before the stored entry is answered); a re-queue with `None` answers the stored
/// entry unchanged.
#[tokio::test]
async fn queue_item_fills_a_scope_rows_workspace_and_refuses_another() {
    let store = MemStore::demo();
    let at = Utc::now();
    let mint = |title: &'static str| {
        store.mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
    };
    let first = mint("first").await.expect("a WS item mints");
    let second = mint("second").await.expect("a second WS item mints");
    let refusal = Err(StoreError::Constraint(
        crate::store::traits::scope_row_run_workspace("@platform", ids::WORKSPACE_GRAPHICS),
    ));

    let entry = store
        .queue_item(first.id, ids::BOX, None, ids::USER, at)
        .await
        .expect("a scope-row item queues");
    assert_eq!(
        entry.workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "`None` is filled with the owner"
    );

    assert_eq!(
        store
            .queue_item(
                second.id,
                ids::BOX,
                Some(ids::WORKSPACE_GRAPHICS),
                ids::USER,
                at,
            )
            .await,
        refusal,
        "another workspace is refused"
    );
    assert_eq!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total"),
        vec![entry.clone()],
        "the refusal queued nothing"
    );

    assert_eq!(
        store
            .queue_item(
                first.id,
                ids::BOX,
                Some(ids::WORKSPACE_GRAPHICS),
                ids::USER,
                at,
            )
            .await,
        refusal,
        "a re-queue naming another workspace is refused before the stored entry answers"
    );
    assert_eq!(
        store
            .queue_item(
                first.id,
                ids::BOX,
                None,
                ids::USER,
                at + TimeDelta::minutes(1)
            )
            .await
            .expect("a repeat is answered"),
        entry,
        "a re-queue with `None` answers the stored entry unchanged"
    );
}

/// MOD-12 D1, D9: `queue_item` is idempotent (the stored entry answers a repeat unchanged),
/// `dequeue_item` reports membership, and an unknown item is `NotFound`.
#[tokio::test]
async fn queue_item_is_idempotent_and_dequeue_reports_membership() {
    let store = MemStore::demo();
    let at = Utc::now();
    let entry = store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("an open item queues");
    assert_eq!(entry.item_id, ids::HTUI_ANA_2);
    assert_eq!(
        entry.project_id,
        ids::PROJECT_HTUI,
        "the item's project, joined"
    );
    assert_eq!(entry.box_id, ids::BOX);
    assert_eq!(entry.position, None, "milestone 1 writes no position");
    assert_eq!(entry.queued_at, at.trunc_subsecs(TIMESTAMPTZ_DIGITS));
    assert_eq!(entry.queued_by, ids::USER);

    let again = store
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            None,
            ids::USER,
            at + TimeDelta::minutes(1),
        )
        .await
        .expect("a repeat is answered");
    assert_eq!(again, entry, "a repeat answers the stored entry unchanged");
    assert_eq!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total"),
        vec![entry],
    );

    assert!(store.dequeue_item(ids::HTUI_ANA_2).await.expect("dequeue"));
    assert!(
        !store.dequeue_item(ids::HTUI_ANA_2).await.expect("dequeue"),
        "nothing held it the second time"
    );
    assert!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("the read is total")
            .is_empty()
    );

    assert!(matches!(
        store
            .queue_item(ItemId::new(), ids::BOX, None, ids::USER, at)
            .await,
        Err(StoreError::NotFound { entity: "item", .. })
    ));
    assert!(matches!(
        store
            .queue_item(ids::HTUI_ANA_2, BoxId::new(), None, ids::USER, at)
            .await,
        Err(StoreError::Constraint(_))
    ));
    assert!(matches!(
        store
            .queue_item(ids::HTUI_ANA_2, ids::BOX, None, UserId::new(), at)
            .await,
        Err(StoreError::Constraint(_))
    ));
}

/// MOD-12 D2: a second resume answers the open batch; `open_batch_of` sees it until the close.
#[tokio::test]
async fn open_batch_answers_the_open_one() {
    let store = MemStore::demo();
    let at = Utc::now();
    assert_eq!(store.open_batch_of(ids::BOX).await.expect("read"), None);
    let first = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    assert_eq!(first.box_id, ids::BOX);
    assert_eq!(first.opened_at, at.trunc_subsecs(TIMESTAMPTZ_DIGITS));
    assert_eq!(first.opened_by, ids::USER);
    assert_eq!((first.closed_at, first.closed_reason), (None, None));
    let second = store
        .open_batch(ids::BOX, ids::USER, at + TimeDelta::minutes(1))
        .await
        .expect("a repeat is answered");
    assert_eq!(second, first, "one open batch per box");
    assert_eq!(
        store.open_batch_of(ids::BOX).await.expect("read"),
        Some(first.clone())
    );
    store
        .close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("the close is answered")
        .expect("one was open");
    assert_eq!(store.open_batch_of(ids::BOX).await.expect("read"), None);
    let third = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("a resume after a pause opens a new batch");
    assert_ne!(third.id, first.id);
    assert!(matches!(
        store.open_batch(BoxId::new(), ids::USER, at).await,
        Err(StoreError::Constraint(_))
    ));
}

/// MOD-12 D2, D3: the close stamps its reason and instant once; a second close finds none.
#[tokio::test]
async fn close_batch_records_its_reason_once() {
    let store = MemStore::demo();
    let at = Utc::now();
    let open = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    let closed = store
        .close_batch(ids::BOX, BatchClose::Paused, at + TimeDelta::seconds(1))
        .await
        .expect("the close is answered")
        .expect("one was open");
    assert_eq!(closed.id, open.id);
    assert_eq!(closed.closed_reason, Some(BatchClose::Paused));
    assert_eq!(
        closed.closed_at,
        Some((at + TimeDelta::seconds(1)).trunc_subsecs(TIMESTAMPTZ_DIGITS))
    );
    assert_eq!(
        store
            .close_batch(ids::BOX, BatchClose::Drained, at)
            .await
            .expect("the close is answered"),
        None,
        "nothing is open any more"
    );
}

/// Review H2: a close cancels the batch's runs still `queued` (their items' states fall back
/// to their previous runs, MOD-144; their entries kept) and leaves its claimed runs and every
/// run outside it alone.
#[tokio::test]
async fn close_batch_cancels_only_the_batch_runs_still_queued() {
    let store = MemStore::demo();
    let at = Utc::now();
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    let waiting = store
        .create_run(batch_run(ids::HTUI_ANA_2, Some(batch.id)))
        .await
        .expect("an open batch admits");
    let claimed = store
        .create_run(batch_run(ids::HTUI_CLEAN_1, Some(batch.id)))
        .await
        .expect("an open batch admits");
    assert_eq!(
        store
            .claim_run(
                claimed.id,
                ids::BOX,
                Uuid::now_v7(),
                at,
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim reads"),
        Claim::Admitted
    );
    let outside = store.run(ids::RUN_2).await.expect("read").expect("RUN_2");
    assert_eq!(outside.status, RunStatus::Queued, "the fixture's own run");

    let later = at + TimeDelta::seconds(1);
    store
        .close_batch(ids::BOX, BatchClose::Paused, later)
        .await
        .expect("the close is answered")
        .expect("one was open");
    let cancelled = store.run(waiting.id).await.expect("read").expect("the run");
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    assert_eq!(
        cancelled.finished_at,
        Some(later.trunc_subsecs(TIMESTAMPTZ_DIGITS))
    );
    assert_eq!(
        store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("read")
            .map(|item| item.status),
        Some(Status::Open),
        "MOD-144: the item row is never written"
    );
    assert_eq!(
        store.read(|state| state.latest_run_status(ids::HTUI_ANA_2)),
        None,
        "a cancelled run is skipped: ANA-2 reads `open` again"
    );
    assert_eq!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("read")
            .iter()
            .map(|entry| entry.item_id)
            .collect::<Vec<_>>(),
        [ids::HTUI_ANA_2],
        "the entry stays"
    );
    assert_eq!(
        store
            .run(claimed.id)
            .await
            .expect("read")
            .map(|run| run.status),
        Some(RunStatus::Running)
    );
    assert_eq!(
        store
            .run(ids::RUN_2)
            .await
            .expect("read")
            .map(|run| run.status),
        Some(RunStatus::Queued),
        "a run outside the batch is not the close's"
    );
    assert_eq!(
        store
            .claim_run(
                waiting.id,
                ids::BOX,
                Uuid::now_v7(),
                later,
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim reads"),
        Claim::NotClaimable,
        "a claim after the close finds the run cancelled"
    );
    assert_eq!(
        store.batch_cancelled_items(batch.id).await.expect("read"),
        [ids::HTUI_ANA_2]
    );
}

/// Review M1: the drain's close is of exactly the batch it names, and only while that batch
/// is still open with no live run of its own, so a pause and a resume between the drain's
/// reads and its close are never undone. MOD-12 M3 D4 (L4): entries do not keep it open, so
/// the runner can close a stalled batch.
#[tokio::test]
async fn close_drained_batch_closes_only_its_batch_and_ignores_entries() {
    let store = MemStore::demo();
    let at = Utc::now();
    let first = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    store
        .close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("the close is answered")
        .expect("one was open");
    let second = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("a resume opens a new batch");
    assert_eq!(
        store
            .close_drained_batch(first.id, &[], at)
            .await
            .expect("answered"),
        None,
        "the checked batch is already closed"
    );
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("read")
            .map(|open| open.id),
        Some(second.id),
        "the resume's batch stays open"
    );

    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    let run = store
        .create_run(batch_run(ids::HTUI_ANA_2, Some(second.id)))
        .await
        .expect("an open batch admits");
    assert_eq!(
        store
            .close_drained_batch(second.id, &[ids::HTUI_ANA_2], at)
            .await
            .expect("answered"),
        None,
        "a live run of its own keeps it open"
    );
    store
        .finish_run(run.id, RunStatus::Cancelled, None, at)
        .await
        .expect("a queued run cancels");
    let closed = store
        .close_drained_batch(second.id, &[ids::HTUI_ANA_2], at)
        .await
        .expect("answered")
        .expect("drained now");
    assert_eq!(closed.id, second.id);
    assert_eq!(closed.closed_reason, Some(BatchClose::Drained));
    assert_eq!(store.open_batch_of(ids::BOX).await.expect("read"), None);
    assert_eq!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("read")
            .iter()
            .map(|entry| entry.item_id)
            .collect::<Vec<_>>(),
        [ids::HTUI_ANA_2],
        "the entry did not keep it open, and the close left it queued (M3 D4)"
    );
    assert_eq!(
        store
            .close_drained_batch(crate::model::BatchId::new(), &[], at)
            .await
            .expect("answered"),
        None,
        "an unknown batch closes nothing"
    );
}

/// Review R1 L2: an entry for an item outside those the runner read (`seen`), any entry when
/// it read none, keeps the batch open; the entries it read do not.
#[tokio::test]
async fn close_drained_batch_skips_an_entry_the_runner_never_read() {
    let store = MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    for seen in [&[][..], &[ids::HTUI_FEAT_2][..]] {
        assert_eq!(
            store
                .close_drained_batch(batch.id, seen, at)
                .await
                .expect("answered"),
            None,
            "{seen:?}: an entry for an item the runner did not read keeps it open"
        );
    }
    assert_eq!(
        store
            .close_drained_batch(batch.id, &[ids::HTUI_ANA_2], at)
            .await
            .expect("answered")
            .map(|closed| closed.id),
        Some(batch.id),
        "the entry the runner read does not"
    );
}

/// Review R1 L2 (verify): an entry the runner did not read keeps the batch open even when
/// its `queued_at` (the queuing client's clock, not commit order) is older than every entry
/// it read.
#[tokio::test]
async fn close_drained_batch_skips_an_unread_entry_with_an_older_instant() {
    let store = MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    // Queued after the runner read only ANA_2, stamped by a clock behind the first queuer's.
    store
        .queue_item(
            ids::HTUI_FEAT_2,
            ids::BOX,
            None,
            ids::USER,
            at - TimeDelta::seconds(1),
        )
        .await
        .expect("the item queues");
    assert_eq!(
        store
            .close_drained_batch(batch.id, &[ids::HTUI_ANA_2], at)
            .await
            .expect("answered"),
        None,
        "the entry the runner never read keeps it open, however old its instant"
    );
}

/// MOD-12 D3, MOD-144 (PD5): only closed and finished (latest graph run `done`) items leave
/// the queue. A rework run un-finishes an item; a failed latest run is not finished.
#[tokio::test]
async fn prune_drops_closed_and_finished_entries_only() {
    let store = MemStore::demo();
    let at = Utc::now();
    for item in [
        ids::HTUI_ANA_1,
        ids::HTUI_ANA_2,
        ids::HTUI_FIX_1,
        ids::HTUI_FEAT_1,
        ids::HTUI_CLEAN_1,
        ids::HTUI_FEAT_2,
    ] {
        store
            .queue_item(item, ids::BOX, None, ids::USER, at)
            .await
            .expect("the item queues");
    }
    assert_eq!(
        store
            .prune_finished_entries(ids::BOX)
            .await
            .expect("the prune is answered"),
        2,
        "ANA-1 is finished (RUN_3 done), FIX-1 is closed"
    );
    let mut left: Vec<ItemId> = store
        .queue_entries(ids::BOX)
        .await
        .expect("the read is total")
        .into_iter()
        .map(|entry| entry.item_id)
        .collect();
    left.sort();
    let mut expected = vec![
        ids::HTUI_ANA_2,
        ids::HTUI_FEAT_1,
        ids::HTUI_CLEAN_1,
        ids::HTUI_FEAT_2,
    ];
    expected.sort();
    assert_eq!(
        left, expected,
        "open, a running rework over a done run, failed and blocked all stay"
    );

    // Cancel FEAT-1's rework run: RUN_1 `done` is its latest again, so it is finished.
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, at)
        .await
        .expect("the rework run cancels");
    assert_eq!(
        store
            .prune_finished_entries(ids::BOX)
            .await
            .expect("the prune is answered"),
        1,
        "FEAT-1 is finished once its rework is cancelled"
    );
    assert_eq!(
        store
            .prune_finished_entries(ids::BOX)
            .await
            .expect("the prune is answered"),
        0
    );
}

/// MOD-144 (PD5): readiness is `open` with **no** non-cancelled graph run at all, every live
/// `blocked_by` target released. A cancelled run alone leaves an item ready; a `done` or a
/// `failed` one does not.
#[tokio::test]
async fn ready_items_skip_an_item_with_any_non_cancelled_run() {
    let store = MemStore::demo();
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let ready = |store: &MemStore| {
        let store = store.clone();
        let scope = scope.clone();
        async move {
            store
                .ready_items(&scope, ids::BOX)
                .await
                .expect("read")
                .into_iter()
                .map(|item| item.id)
                .collect::<Vec<ItemId>>()
        }
    };
    // The ready set is the fixture's: ANA-2, AGY FEAT-1 and AGY FIX-1 (VULKAN TOOL-1 is out of
    // this scope). FEAT-3 (queued), CLEAN-1 (failed), ANA-1 and AGY ANA-1 (done), TOOL-1
    // (needs you) and FEAT-1 (running) are not.
    let mut before = ready(&store).await;
    before.sort();
    let mut expected = vec![ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1];
    expected.sort();
    assert_eq!(before, expected);

    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("ANA-2 starts")
        .id;
    assert!(
        !ready(&store).await.contains(&ids::HTUI_ANA_2),
        "a queued run makes it not ready"
    );
    store
        .finish_run(run, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("cancel");
    assert!(
        ready(&store).await.contains(&ids::HTUI_ANA_2),
        "a cancelled run is skipped: ready again"
    );
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("ANA-2 starts again")
        .id;
    store
        .finish_run(run, RunStatus::Failed, Some("boom"), Utc::now())
        .await
        .expect("fail");
    assert!(
        !ready(&store).await.contains(&ids::HTUI_ANA_2),
        "a failed latest run is not ready"
    );
}

/// MOD-144 (PD5, PD6): `latest_run` keeps a cancelled run (rules 1-2 and `Enter` read it)
/// while `latest_run_status` skips it (the state derives from it).
#[tokio::test]
async fn queue_rows_latest_run_keeps_cancelled_but_latest_run_status_skips_it() {
    let store = MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let run = store
        .create_run(NewRun {
            queued_at: at + TimeDelta::days(30),
            ..graph_run(ids::HTUI_CLEAN_1, ids::PROJECT_HTUI, Vec::new())
        })
        .await
        .expect("CLEAN-1 starts again after its failure")
        .id;
    store
        .finish_run(run, RunStatus::Cancelled, None, at)
        .await
        .expect("cancel");
    store
        .queue_item(ids::HTUI_CLEAN_1, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    let rows = store.queue_rows(ids::BOX).await.expect("read");
    let row = &rows[0];
    assert_eq!(
        row.latest_run.as_ref().map(|r| (r.id, r.status)),
        Some((run, RunStatus::Cancelled)),
        "the cancelled run is the latest, cancelled included"
    );
    assert_eq!(
        row.latest_run_status,
        Some(RunStatus::Failed),
        "RUN_6 is the latest non-cancelled"
    );
    assert_eq!(row.state(), crate::model::ItemState::Failed);
}

/// MOD-133 M2 E3: a queue row carries its latest graph run's landing: `refused` wins over
/// `pending`, and the row reads `landing refused`; with every record landed it reads `done`.
#[tokio::test]
async fn queue_rows_carry_the_latest_runs_landing() {
    use super::super::IntegrationRow;
    use crate::model::{IntegrateMode, Integration, IntegrationState, ItemState, RunLanding};
    let store = MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let run = store
        .read(|state| state.latest_graph_run_of(ids::HTUI_ANA_1).map(|run| run.id))
        .expect("ANA-1 has a done run");
    let plant = |states: &[IntegrationState]| {
        store.write(|state| {
            state.integrations.clear();
            for &record in states {
                let repo = RepoId::new();
                state.integrations.insert(
                    (run, repo),
                    IntegrationRow {
                        row: Integration {
                            run_id: run,
                            repo_id: repo,
                            project_id: ids::PROJECT_HTUI,
                            mode: IntegrateMode::Push,
                            remote: "git@example.test:htui.git".to_owned(),
                            target_branch: "main".to_owned(),
                            state: record,
                            refusal: (record == IntegrationState::Refused)
                                .then(|| "non_fast_forward: main moved".to_owned()),
                            landed_hash: None,
                            pr_ref: None,
                            pr_url: None,
                            created_at: at,
                            updated_at: at,
                        },
                        lease_box_id: None,
                        lease_owner: None,
                        lease_expires_at: None,
                    },
                );
            }
        });
    };
    store
        .queue_item(ids::HTUI_ANA_1, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    for (states, landing, item_state) in [
        (
            vec![IntegrationState::Pending, IntegrationState::Refused],
            Some(RunLanding::Refused),
            ItemState::LandRefused,
        ),
        (
            vec![IntegrationState::Pending],
            Some(RunLanding::Pending),
            ItemState::Landing,
        ),
        (vec![IntegrationState::Landed], None, ItemState::Done),
    ] {
        plant(&states);
        let rows = store.queue_rows(ids::BOX).await.expect("read");
        let row = rows
            .iter()
            .find(|row| row.entry.item_id == ids::HTUI_ANA_1)
            .expect("ANA-1 is queued");
        assert_eq!(
            (row.latest_run_landing, row.state()),
            (landing, item_state),
            "{states:?}"
        );
    }
}

/// MOD-144 (PD5): a `blocked_by` target is released when it is closed **or** its latest
/// graph run is `done`, whatever its stored status; a rework run un-releases it.
#[tokio::test]
async fn open_blockers_drop_a_target_whose_latest_run_is_done() {
    let (store, _) = queue_rows_store();
    let at = Utc::now();
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("queue");
    let blockers = |store: &MemStore| {
        let store = store.clone();
        async move {
            store.queue_rows(ids::BOX).await.expect("read")[0]
                .open_blockers
                .clone()
        }
    };
    assert_eq!(blockers(&store).await, ["FEAT-1", "TOOL-1"]);

    // FEAT-1: cancel the rework, RUN_1 `done` is latest again: released, still `open`.
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, at)
        .await
        .expect("cancel the rework");
    assert_eq!(blockers(&store).await, ["TOOL-1"]);
    assert_eq!(
        store
            .item(ids::HTUI_FEAT_1)
            .await
            .expect("read")
            .expect("FEAT-1")
            .status,
        Status::Open
    );

    // A new rework run on FEAT-1 holds ANA-2 again.
    store
        .create_run(graph_run(ids::HTUI_FEAT_1, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("a rework run");
    assert_eq!(blockers(&store).await, ["FEAT-1", "TOOL-1"]);
}

/// MOD-12 D7, H-6: a run records its batch, and a closed or unknown batch refuses the run with
/// nothing written.
#[tokio::test]
async fn create_run_records_its_batch_and_refuses_a_closed_one() {
    let store = MemStore::demo();
    let at = Utc::now();
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    let run = store
        .create_run(batch_run(ids::HTUI_ANA_2, Some(batch.id)))
        .await
        .expect("an open batch admits");
    assert_eq!(
        store.batch_runs(batch.id).await.expect("read"),
        [(run.id, RunStatus::Queued)]
    );

    store
        .close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("the close is answered");
    let status = |store: &MemStore| {
        store.read(|state| state.items.get(&ids::HTUI_CLEAN_1).map(|item| item.status))
    };
    let before = status(&store);
    let refused = batch_run(ids::HTUI_CLEAN_1, Some(batch.id));
    let refused_id = refused.id;
    assert!(matches!(
        store.create_run(refused).await,
        Err(StoreError::Constraint(message)) if message.contains("is closed")
    ));
    let unknown = batch_run(ids::HTUI_CLEAN_1, Some(crate::model::BatchId::new()));
    let unknown_id = unknown.id;
    assert!(matches!(
        store.create_run(unknown).await,
        Err(StoreError::NotFound {
            entity: "queue_batch",
            ..
        })
    ));
    for id in [refused_id, unknown_id] {
        assert_eq!(store.run(id).await.expect("read"), None, "nothing written");
    }
    assert_eq!(status(&store), before, "the item did not move");
    assert_eq!(
        store.batch_runs(batch.id).await.expect("read").len(),
        1,
        "the batch kept its one run"
    );
}

/// MOD-12 D1, D7: `delete_project` takes the project's entries and its runs' batch pairs, as
/// Postgres' cascades do.
#[tokio::test]
async fn delete_project_takes_queue_entries_and_run_batches() {
    let store = MemStore::demo();
    let at = Utc::now();
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    store
        .create_run(batch_run(ids::HTUI_ANA_2, Some(batch.id)))
        .await
        .expect("an open batch admits");
    store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the project goes");
    assert!(
        store
            .queue_entries(ids::BOX)
            .await
            .expect("read")
            .is_empty()
    );
    assert!(store.batch_runs(batch.id).await.expect("read").is_empty());
    store.read(|state| {
        assert!(state.queue_entries.is_empty(), "no entry remains");
        assert!(state.run_batches.is_empty(), "no run-batch pair remains");
    });
}
