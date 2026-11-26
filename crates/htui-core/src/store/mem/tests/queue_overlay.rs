//! MOD-12 M3 review R1: missing tags per item and the last closed batch.

use super::*;

// ---- MOD-12 M3 review R1: the overlay's batched tag read and its last close ------------

/// Review R1 M2: `missing_tags_of` answers, for every known item, exactly `missing_tags`'
/// answer; an unknown item is left out, and an unknown box is refused as `missing_tags`
/// refuses it.
#[tokio::test]
async fn missing_tags_of_answers_missing_tags_per_item() {
    let store = MemStore::demo();
    let (tagged, covered) = (ItemId::new(), ItemId::new());
    for (id, tags) in [
        (
            tagged,
            ["zulu", "cuda", "rust", "gpu", "cuda", "Alpha"].as_slice(),
        ),
        (covered, ["gpu", "rust"].as_slice()),
    ] {
        store
            .mint_item(NewItem {
                id,
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: "tagged".to_owned(),
                body: String::new(),
                required_tags: tags.iter().map(|&tag| tag.to_owned()).collect(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the mint lands");
    }
    let unknown = ItemId::new();
    let items = [tagged, covered, ids::HTUI_ANA_2, unknown, tagged];
    let batched = store
        .missing_tags_of(&items, ids::BOX)
        .await
        .expect("the read answers");
    for item in items {
        match store.missing_tags(item, ids::BOX).await {
            Ok(tags) => assert_eq!(batched.get(&item), Some(&tags), "{item}"),
            Err(StoreError::NotFound { entity: "item", .. }) => {
                assert!(!batched.contains_key(&item), "{item} is unknown");
            }
            Err(err) => panic!("missing_tags({item}): {err}"),
        }
    }
    assert_eq!(batched.len(), 3);
    assert_eq!(batched[&tagged], ["Alpha", "cuda", "zulu"]);
    assert!(batched[&covered].is_empty());
    assert!(
        store
            .missing_tags_of(&[], ids::BOX)
            .await
            .expect("the read answers")
            .is_empty()
    );
    assert!(matches!(
        store.missing_tags_of(&items, BoxId::new()).await,
        Err(StoreError::NotFound { entity: "box", .. })
    ));
}

/// Review R1 L4: `last_closed_batch` is the box's most recently closed batch, whatever is
/// open now; `None` before any batch closed.
#[tokio::test]
async fn last_closed_batch_is_the_latest_close() {
    let store = MemStore::demo();
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let later = at + TimeDelta::seconds(1);
    let last = || async {
        store
            .last_closed_batch(ids::BOX)
            .await
            .expect("the read answers")
    };
    assert_eq!(last().await, None, "no batch yet");
    let first = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    assert_eq!(last().await, None, "an open batch is not closed");
    store
        .close_batch(ids::BOX, BatchClose::Paused, at)
        .await
        .expect("the close answers");
    let paused = last().await.expect("one closed");
    assert_eq!(
        (paused.id, paused.closed_reason, paused.closed_at),
        (first.id, Some(BatchClose::Paused), Some(at))
    );
    let second = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("a resume opens");
    store
        .close_drained_batch(second.id, &[], later)
        .await
        .expect("the drain answers")
        .expect("nothing keeps it open");
    store
        .open_batch(ids::BOX, ids::USER, later)
        .await
        .expect("a resume opens");
    let drained = last().await.expect("two closed");
    assert_eq!(
        (drained.id, drained.closed_reason, drained.closed_at),
        (second.id, Some(BatchClose::Drained), Some(later)),
        "the latest close, with a third batch open"
    );
    assert_eq!(
        store
            .last_closed_batch(BoxId::new())
            .await
            .expect("the read answers"),
        None,
        "another box has none"
    );
}
