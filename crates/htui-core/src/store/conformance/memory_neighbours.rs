//! Bodies of the near-duplicate check cases (MOD-167 M2 plan S1-S9).

use std::collections::BTreeSet;

use super::*;

/// The collection most cases record into: the `Platform` workspace's.
const PLATFORM: IndexedCollection = IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM);

/// An embedder identity as `serde_json` writes one, named by `model` (the rest is fixed).
fn embedder(model: &str) -> Value {
    json!({
        "model": model,
        "revision": "",
        "onnx_sha256": "",
        "dim": 4,
        "pooling": "mean",
        "normalisation": "l2",
    })
}

/// A check of `entry` at `version` in `collection` under `embedder`, finding `found` as
/// `(neighbour, cosine)` in the order given. Every cosine a case uses is a binary fraction, so it
/// survives a round trip through JSON on every backend unchanged.
fn neighbour_check(
    entry: MemoryEntryId,
    version: i32,
    collection: IndexedCollection,
    embedder: &Value,
    found: &[(MemoryEntryId, f32)],
) -> MemoryNeighbourCheck {
    MemoryNeighbourCheck {
        entry,
        version,
        collection,
        embedder: embedder.clone(),
        neighbours: found
            .iter()
            .map(|&(entry, cosine)| MemoryNeighbourScore { entry, cosine })
            .collect(),
    }
}

/// The `(entry, version)` pairs of `entries` checked in `collection` under `embedder`.
async fn checked<S: MemoryNeighbourStore>(
    case: &str,
    store: &S,
    collection: IndexedCollection,
    embedder: &Value,
    entries: &[MemoryEntryId],
) -> BTreeSet<(MemoryEntryId, i32)> {
    store
        .memory_neighbour_checks(&collection, embedder, entries)
        .await
        .expect(case)
}

/// The detail's neighbours as `(entry, subject, state, cosine)`, or `None`.
async fn neighbours_view<S: MemoryNeighbourStore>(
    case: &str,
    store: &S,
    entry: MemoryEntryId,
) -> Option<Vec<(MemoryEntryId, String, MemoryState, f32)>> {
    store
        .memory_neighbours(entry)
        .await
        .expect(case)
        .map(|rows| {
            rows.into_iter()
                .map(|row| (row.entry, row.subject, row.state, row.cosine))
                .collect()
        })
}

/// Plan S8: an entry nobody has checked, and an entry that does not exist, answer `None`, not an
/// empty list: "not checked yet" and "checked, nothing near" are different answers.
pub(super) async fn memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none";
    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Unchecked",
        "Never checked.",
    )
    .await;

    assert_eq!(
        neighbours_view(CASE, store, entry.id).await,
        None,
        "{CASE}: no collection has checked it"
    );
    assert_eq!(
        neighbours_view(CASE, store, MemoryEntryId::new()).await,
        None,
        "{CASE}: an id no entry has"
    );
}

/// Plan S2: a check counts for the `(entry, version)` it was made at, in the collection and under
/// the embedder it was made with, and for no other; empty `entries` answer empty.
pub(super) async fn a_recorded_check_counts_for_its_collection_and_embedder_only<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "a_recorded_check_counts_for_its_collection_and_embedder_only";
    let checked_entry =
        memory_create(CASE, store, ids::PROJECT_HTUI, "Checked", "Was checked.").await;
    let other = memory_create(CASE, store, ids::PROJECT_AGY, "Other", "Was not checked.").await;
    let model = embedder("model-a");

    store
        .record_memory_neighbours(&neighbour_check(
            checked_entry.id,
            1,
            PLATFORM,
            &model,
            &[(other.id, 0.5)],
        ))
        .await
        .expect(CASE);

    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[checked_entry.id, other.id]).await,
        BTreeSet::from([(checked_entry.id, 1)]),
        "{CASE}: the checked entry at its version, and only it"
    );
    assert_eq!(
        checked(
            CASE,
            store,
            IndexedCollection::Global,
            &model,
            &[checked_entry.id]
        )
        .await,
        BTreeSet::new(),
        "{CASE}: another collection has not checked it"
    );
    assert_eq!(
        checked(
            CASE,
            store,
            PLATFORM,
            &embedder("model-b"),
            &[checked_entry.id]
        )
        .await,
        BTreeSet::new(),
        "{CASE}: a check made under another embedder does not count"
    );
    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[]).await,
        BTreeSet::new(),
        "{CASE}: no entries asked, none answered"
    );
}

/// Plan S2: recording the same `(entry, version, collection)` again replaces the row, whether the
/// embedder is the same or another one: the new check is the one that counts.
pub(super) async fn recording_a_check_again_replaces_it<S: WriteStore + MemoryNeighbourStore>(
    store: &S,
) {
    const CASE: &str = "recording_a_check_again_replaces_it";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Subject", "Text.").await;
    let first = memory_create(CASE, store, ids::PROJECT_AGY, "First", "First neighbour.").await;
    let second = memory_create(CASE, store, ids::PROJECT_AGY, "Second", "Second neighbour.").await;
    let old_model = embedder("model-a");
    let new_model = embedder("model-b");

    store
        .record_memory_neighbours(&neighbour_check(
            entry.id,
            1,
            PLATFORM,
            &old_model,
            &[(first.id, 0.875)],
        ))
        .await
        .expect(CASE);
    store
        .record_memory_neighbours(&neighbour_check(
            entry.id,
            1,
            PLATFORM,
            &old_model,
            &[(second.id, 0.625)],
        ))
        .await
        .expect(CASE);
    assert_eq!(
        neighbours_view(CASE, store, entry.id).await,
        Some(vec![(
            second.id,
            "Second".to_owned(),
            MemoryState::Active,
            0.625
        )]),
        "{CASE}: the second check replaced the first, it did not join it"
    );

    store
        .record_memory_neighbours(&neighbour_check(
            entry.id,
            1,
            PLATFORM,
            &new_model,
            &[(first.id, 0.5)],
        ))
        .await
        .expect(CASE);
    assert_eq!(
        checked(CASE, store, PLATFORM, &old_model, &[entry.id]).await,
        BTreeSet::new(),
        "{CASE}: the collection was rebuilt under another model; the old model's check is gone"
    );
    assert_eq!(
        checked(CASE, store, PLATFORM, &new_model, &[entry.id]).await,
        BTreeSet::from([(entry.id, 1)]),
        "{CASE}: and the new model's check counts"
    );
    assert_eq!(
        neighbours_view(CASE, store, entry.id).await,
        Some(vec![(
            first.id,
            "First".to_owned(),
            MemoryState::Active,
            0.5
        )]),
        "{CASE}: one row per key, whatever its embedder"
    );
}

/// Plan S8: the detail is the union of the current version's checks across collections. An older
/// version's check stays on file and is ignored; a neighbour found twice is listed once with its
/// highest cosine; a retired neighbour is listed with its state; the order is cosine descending,
/// then id.
pub(super) async fn memory_neighbours_union_the_current_versions_checks_across_collections<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "memory_neighbours_union_the_current_versions_checks_across_collections";
    let subject = memory_create(CASE, store, ids::PROJECT_HTUI, "Subject", "Text.").await;
    let amended = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                subject.id,
                1,
                memory_patch(CASE, None, Some("Text, amended.")),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(amended.version, 2, "{CASE}: one amend, version two");
    let near = memory_create(CASE, store, ids::PROJECT_AGY, "Near", "Near.").await;
    let closed = memory_create(CASE, store, ids::PROJECT_AGY, "Closed", "Closed.").await;
    let twin = memory_create(CASE, store, ids::PROJECT_AGY, "Twin", "Twin.").await;
    let far = memory_create(CASE, store, ids::PROJECT_HTUI, "Far", "Far.").await;
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(closed.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    assert_eq!(
        retired.state,
        MemoryState::Retired,
        "{CASE}: the neighbour is retired"
    );
    let model = embedder("model-a");

    // Version one's check, made before the amend: still on file, never read.
    store
        .record_memory_neighbours(&neighbour_check(
            subject.id,
            1,
            PLATFORM,
            &model,
            &[(far.id, 0.875)],
        ))
        .await
        .expect(CASE);
    store
        .record_memory_neighbours(&neighbour_check(
            subject.id,
            2,
            PLATFORM,
            &model,
            &[(near.id, 0.625), (closed.id, 0.75), (twin.id, 0.75)],
        ))
        .await
        .expect(CASE);
    store
        .record_memory_neighbours(&neighbour_check(
            subject.id,
            2,
            IndexedCollection::Global,
            &model,
            &[(near.id, 0.875), (far.id, 0.5)],
        ))
        .await
        .expect(CASE);

    let mut tied = [
        (closed.id, "Closed", MemoryState::Retired),
        (twin.id, "Twin", MemoryState::Active),
    ];
    tied.sort_by_key(|row| row.0);
    let mut expected = vec![(near.id, "Near".to_owned(), MemoryState::Active, 0.875)];
    expected.extend(
        tied.iter()
            .map(|&(id, name, state)| (id, name.to_owned(), state, 0.75)),
    );
    expected.push((far.id, "Far".to_owned(), MemoryState::Active, 0.5));
    assert_eq!(
        neighbours_view(CASE, store, subject.id).await,
        Some(expected),
        "{CASE}: version two's checks only; `Near` once, at its higher cosine; the retired \
         neighbour listed as retired; cosine descending, ties by id"
    );
    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[subject.id]).await,
        BTreeSet::from([(subject.id, 1), (subject.id, 2)]),
        "{CASE}: the older version's check stays on file"
    );
}

/// Plan S8: a check that found nothing is a check: `Some` of an empty list, and it counts as
/// done.
pub(super) async fn a_check_finding_nothing_answers_an_empty_list<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "a_check_finding_nothing_answers_an_empty_list";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Alone", "Nothing near.").await;
    let model = embedder("model-a");

    store
        .record_memory_neighbours(&neighbour_check(entry.id, 1, PLATFORM, &model, &[]))
        .await
        .expect(CASE);

    assert_eq!(
        neighbours_view(CASE, store, entry.id).await,
        Some(Vec::new()),
        "{CASE}: checked, and nothing was near"
    );
    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[entry.id]).await,
        BTreeSet::from([(entry.id, 1)]),
        "{CASE}: an empty check counts as done"
    );
}

/// Plan S9: a check of an entry that is gone records nothing and is not an error: the indexer may
/// check an entry a delete removed a moment ago.
pub(super) async fn a_check_of_an_unknown_entry_records_nothing<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "a_check_of_an_unknown_entry_records_nothing";
    let known = memory_create(CASE, store, ids::PROJECT_HTUI, "Known", "Exists.").await;
    let gone = MemoryEntryId::new();
    let model = embedder("model-a");

    store
        .record_memory_neighbours(&neighbour_check(
            gone,
            1,
            PLATFORM,
            &model,
            &[(known.id, 0.5)],
        ))
        .await
        .expect(CASE);

    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[gone, known.id]).await,
        BTreeSet::new(),
        "{CASE}: nothing was recorded"
    );
    assert_eq!(
        neighbours_view(CASE, store, gone).await,
        None,
        "{CASE}: and the entry is still unknown"
    );
}

/// Plan S9: a cosine that is not finite is refused as `StoreError::Constraint`, and the refused
/// check leaves nothing behind, not even its other neighbours.
pub(super) async fn a_non_finite_cosine_is_refused<S: WriteStore + MemoryNeighbourStore>(
    store: &S,
) {
    const CASE: &str = "a_non_finite_cosine_is_refused";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Subject", "Text.").await;
    let near = memory_create(CASE, store, ids::PROJECT_AGY, "Near", "Near.").await;
    let model = embedder("model-a");

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let err = store
            .record_memory_neighbours(&neighbour_check(
                entry.id,
                1,
                PLATFORM,
                &model,
                &[(near.id, 0.5), (near.id, bad)],
            ))
            .await
            .expect_err(CASE);
        assert!(
            matches!(err, StoreError::Constraint(_)),
            "{CASE}: {bad} is refused as a constraint, got {err:?}"
        );
    }

    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[entry.id]).await,
        BTreeSet::new(),
        "{CASE}: nothing was recorded"
    );
    assert_eq!(
        neighbours_view(CASE, store, entry.id).await,
        None,
        "{CASE}: the entry is still unchecked"
    );
}

/// Plan S1 (`ON DELETE CASCADE`), S8: a project delete takes its entries' checks with them, and an
/// entry of another project that listed one of them as a neighbour no longer lists it.
pub(super) async fn checks_and_neighbours_go_with_their_entrys_project<
    S: WriteStore + MemoryNeighbourStore,
>(
    store: &S,
) {
    const CASE: &str = "checks_and_neighbours_go_with_their_entrys_project";
    let htui = memory_create(CASE, store, ids::PROJECT_HTUI, "In htui", "Goes.").await;
    let agy = memory_create(CASE, store, ids::PROJECT_AGY, "In agy", "Stays.").await;
    let agy_other = memory_create(CASE, store, ids::PROJECT_AGY, "Also agy", "Stays too.").await;
    let model = embedder("model-a");

    store
        .record_memory_neighbours(&neighbour_check(
            htui.id,
            1,
            PLATFORM,
            &model,
            &[(agy.id, 0.75)],
        ))
        .await
        .expect(CASE);
    store
        .record_memory_neighbours(&neighbour_check(
            agy.id,
            1,
            PLATFORM,
            &model,
            &[(htui.id, 0.75), (agy_other.id, 0.5)],
        ))
        .await
        .expect(CASE);
    assert_eq!(
        neighbours_view(CASE, store, agy.id)
            .await
            .map(|rows| rows.len()),
        Some(2),
        "{CASE}: precondition: the agy entry lists both neighbours"
    );

    store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);

    assert_eq!(
        checked(CASE, store, PLATFORM, &model, &[htui.id, agy.id]).await,
        BTreeSet::from([(agy.id, 1)]),
        "{CASE}: the deleted project's entry has no check; the other project's keeps its own"
    );
    assert_eq!(
        neighbours_view(CASE, store, htui.id).await,
        None,
        "{CASE}: the deleted entry is unknown"
    );
    assert_eq!(
        neighbours_view(CASE, store, agy.id).await,
        Some(vec![(
            agy_other.id,
            "Also agy".to_owned(),
            MemoryState::Active,
            0.5
        )]),
        "{CASE}: a neighbour whose row is gone is left out"
    );
}
