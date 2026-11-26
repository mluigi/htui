//! The MOD-4 M1 run seam: the frozen snapshot, the probed stamp and `create_run`.

use super::*;

/// MOD-138 T5's seam: the frozen blob is replaced on every clone, nothing else on the row
/// moves, and an unknown run answers `false`.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn set_run_snapshot_replaces_the_frozen_blob_and_nothing_else() {
    let store = MemStore::demo();
    let clone = store.clone();
    let before = store
        .run(ids::RUN_1)
        .await
        .expect("reads")
        .expect("RUN_1 exists");
    let blob = serde_json::json!({ "v": 1, "rewritten": true });
    assert!(store.set_run_snapshot(ids::RUN_1, blob.clone()));
    let after = clone
        .run(ids::RUN_1)
        .await
        .expect("reads")
        .expect("RUN_1 exists");
    assert_eq!(after.graph_snapshot, Some(blob));
    assert_eq!(
        crate::model::Run {
            graph_snapshot: before.graph_snapshot.clone(),
            ..after
        },
        before,
        "only the snapshot moved"
    );
    assert!(!store.set_run_snapshot(RunId::new(), serde_json::json!({})));
}

/// MOD-130 M3 P7's seam: `probed_at` is set on every clone, nothing else on the row moves,
/// and an unknown target answers `false`.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn set_target_probed_stamps_probed_at_and_nothing_else() {
    use crate::model::{NewTarget, Target, TargetId, TargetKind};

    let store = MemStore::demo();
    let clone = store.clone();
    let before = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "probed docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("creates");
    assert_eq!(before.probed_at, None, "no writer probes a target yet");
    let at = before.created_at + TimeDelta::minutes(5);
    assert!(store.set_target_probed(before.id, at));
    let after = clone.target(before.id).await.expect("reads");
    assert_eq!(after.probed_at, Some(at));
    assert_eq!(
        Target {
            probed_at: None,
            ..after
        },
        before,
        "only probed_at moved"
    );
    assert!(!store.set_target_probed(TargetId::new(), at));
}

/// `create_run` is one transaction (plan D6): the `run` row lands and the item is not written
/// (MOD-144), and an item [`startable`] refuses leaves no run row behind.
#[tokio::test]
async fn create_run_writes_only_the_run_and_nothing_when_the_law_refuses() {
    let store = MemStore::demo();
    let new = graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new());
    let id = new.id;
    let row = store
        .create_run(new)
        .await
        .expect("open -> queued is legal");

    assert_eq!(row.status, RunStatus::Queued, "a new run starts queued");
    assert_eq!(row.kind, RunKind::Graph, "create_run mints graph runs");
    assert_eq!(row.item_id, Some(ids::HTUI_ANA_2));
    assert_eq!(row.executing_box_id, None, "nothing has claimed it yet");
    assert_eq!(row.lease_box_id, None);
    assert_eq!(row.lease_expires_at, None);
    let snapshot: GraphSnapshot =
        serde_json::from_value(row.graph_snapshot.clone().expect("the snapshot is written"))
            .expect("it decodes as the typed form the caller passed");
    assert_eq!(snapshot.v, GraphSnapshot::V);
    assert_eq!(
        store.run(id).await.expect("the run reads back"),
        Some(row),
        "`run` answers the row `create_run` returned"
    );

    let item = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("the item reads back")
        .expect("the fixture item");
    assert_eq!(
        item.status,
        Status::Open,
        "MOD-144: the item is not written"
    );

    // FEAT-1's rework run RUN_4 is live: the item reads `running`.
    let blocked = graph_run(ids::HTUI_FEAT_1, ids::PROJECT_HTUI, Vec::new());
    let blocked_id = blocked.id;
    match store.create_run(blocked).await {
        Err(StoreError::Constraint(sentence)) => assert_eq!(
            sentence, "item FEAT-1 is `running`: a live run holds it",
            "startable's sentence names the item and its derived state"
        ),
        other => panic!("a live graph run refuses a second: {other:?}"),
    }
    assert_eq!(
        store.run(blocked_id).await.expect("the read is total"),
        None,
        "the refusal wrote no run row: create_run is one transaction"
    );

    let missing = graph_run(ItemId::new(), ids::PROJECT_HTUI, Vec::new());
    assert!(
        matches!(
            store.create_run(missing).await,
            Err(StoreError::NotFound { entity: "item", .. })
        ),
        "an unknown item is NotFound before the law is asked (plan D14)"
    );
}
