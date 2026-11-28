//! The `memory` topic of `tests`.
#![cfg(test)]

use super::*;

// ---- MOD-163 M2 T2: the run-start memory freeze ----

/// Writes one active memory entry of `kind` into `project` through `WriteStore`, as the M3 pane
/// would.
async fn remember(
    store: &MemStore,
    project: ProjectId,
    kind: htui_core::model::MemoryKind,
    subject: &str,
    body: &str,
) -> htui_core::model::MemoryEntry {
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    store
        .create_memory_entry(
            project,
            htui_core::model::NewMemoryEntry {
                id: htui_core::model::MemoryEntryId::new(),
                kind,
                subject: htui_core::model::MemorySubject::new(subject, &scrubber)
                    .expect("a plain subject"),
                body: htui_core::model::MemoryBody::new(body, &scrubber).expect("a plain body"),
                created_by: ids::USER,
                box_id: None,
            },
        )
        .await
        .expect("the store takes the entry")
}

/// MOD-163 D11, D12 (maintainer P-1): `resolve` freezes the project's `Active` entries, under
/// the cap and with their text, in `select`'s order; a retired entry stays out, `total` counts
/// only the active ones, and the topology is the memory-less graph's (no `V` bump).
#[tokio::test]
async fn resolve_freezes_the_projects_active_memory_with_its_text() {
    use htui_core::model::{MemoryKind, MemoryState, SnapshotMemoryEntry};
    use htui_core::prompt::{MEMORY_TOKEN_CAP, TokenEstimator, select_memory};

    let store = MemStore::demo();
    let first = remember(
        &store,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target/ when the sqlx offline data goes stale.",
    )
    .await;
    let second = remember(
        &store,
        ids::PROJECT_HTUI,
        MemoryKind::Decision,
        "Errors",
        "Library crates use thiserror; binaries use anyhow.",
    )
    .await;
    let retired = remember(
        &store,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Old fact",
        "This one was retired before the run.",
    )
    .await;
    store
        .retire_memory_entry(retired.id, retired.version, ids::USER, None)
        .await
        .expect("the store retires the entry");

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    let memory = snapshot
        .memory
        .clone()
        .expect("a project with active entries freezes them");
    assert_eq!(memory.estimator, "chars-v2");
    assert_eq!(memory.total, 2, "only the active entries count");

    let live =
        ReadStore::memory_entries(&store, ids::PROJECT_HTUI, Some(vec![MemoryState::Active]))
            .await
            .expect("MemStore never fails a read")
            .expect("MemStore holds every entry");
    let expected = select_memory(&live, MEMORY_TOKEN_CAP, TokenEstimator::DEFAULT)
        .expect("two active entries");
    assert_eq!(
        memory, expected,
        "the freeze is `select` over the active entries"
    );
    let mut frozen: Vec<_> = memory.entries.iter().map(|entry| entry.id).collect();
    frozen.sort();
    let mut written = vec![first.id, second.id];
    written.sort();
    assert_eq!(
        frozen, written,
        "both active entries, never the retired one"
    );
    for entry in [&first, &second] {
        let snap = memory
            .entries
            .iter()
            .find(|snap| snap.id == entry.id)
            .expect("frozen");
        assert_eq!(
            snap,
            &SnapshotMemoryEntry::freeze(entry, htui_core::model::MemorySource::Person),
            "a copy of the text, the version and the person source"
        );
    }
    assert_eq!(
        snapshot.topology, FEATURE_TOPOLOGY_V2,
        "memory is outside the topology digest: {TOPOLOGY_MOVED}"
    );
}

/// MOD-167 D7: `resolve` freezes `searchable` from the `app_setting` map it is handed: true
/// when the `qdrant_url` row holds a URL `QdrantUrl::parse` takes, false with no row and false
/// with one that is not usable. The rest of the freeze is `select`'s, whatever it says.
#[tokio::test]
async fn resolve_freezes_searchable_from_the_qdrant_url_row() {
    use htui_core::model::{MemoryKind, MemoryState, SnapshotMemory};
    use htui_core::prompt::{MEMORY_TOKEN_CAP, TokenEstimator, select_memory};
    use htui_core::qdrant::QDRANT_URL_KEY;

    let store = MemStore::demo();
    remember(
        &store,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target/ when the sqlx offline data goes stale.",
    )
    .await;
    let live =
        ReadStore::memory_entries(&store, ids::PROJECT_HTUI, Some(vec![MemoryState::Active]))
            .await
            .expect("MemStore never fails a read")
            .expect("MemStore holds every entry");
    let selected =
        select_memory(&live, MEMORY_TOKEN_CAP, TokenEstimator::DEFAULT).expect("one active entry");
    assert!(!selected.searchable, "`select` is pure: the caller sets it");

    let source = TestSource::claude(&store);
    let item = feat_1(&store).await;
    let freeze = |app: BTreeMap<String, Value>| {
        let (store, source, item) = (&store, &source, &item);
        async move {
            resolve(
                store,
                source,
                item,
                RunMode::Manual,
                &app,
                None,
                ids::BOX,
                None,
            )
            .await
            .expect("the seeded feature graph resolves")
            .snapshot
            .memory
            .expect("a project with an active entry freezes memory")
        }
    };
    let row = |value: Value| BTreeMap::from([(QDRANT_URL_KEY.to_owned(), value)]);

    let searchable = freeze(row(Value::String("http://localhost:6334".to_owned()))).await;
    assert!(searchable.searchable, "a usable `qdrant_url` row");
    assert_eq!(
        searchable,
        SnapshotMemory {
            searchable: true,
            ..selected.clone()
        },
        "the entries and the count are `select`'s"
    );

    let none = freeze(BTreeMap::new()).await;
    assert!(!none.searchable, "no `qdrant_url` row");
    assert_eq!(none, selected);

    for unusable in [
        Value::String("ftp://localhost:6334".to_owned()),
        Value::String("http://user:secret@localhost:6334".to_owned()),
        Value::String(String::new()),
        Value::Null,
        serde_json::json!(6334),
    ] {
        let frozen = freeze(row(unusable.clone())).await;
        assert!(!frozen.searchable, "an unusable row: {unusable}");
    }
}

/// MOD-163 D11: a project with no active entry freezes `None`, so the stored snapshot carries
/// no `memory` key.
#[tokio::test]
async fn a_project_without_active_memory_freezes_none() {
    let store = MemStore::demo();
    let retired = remember(
        &store,
        ids::PROJECT_HTUI,
        htui_core::model::MemoryKind::Fact,
        "Gone",
        "Retired before the run.",
    )
    .await;
    store
        .retire_memory_entry(retired.id, retired.version, ids::USER, None)
        .await
        .expect("the store retires the entry");
    // Another project's entry is not this project's memory.
    remember(
        &store,
        ids::PROJECT_AGY,
        htui_core::model::MemoryKind::Fact,
        "Elsewhere",
        "Another project's note.",
    )
    .await;
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    assert_eq!(snapshot.memory, None);
    let json = serde_json::to_value(&snapshot).expect("a snapshot serialises");
    assert!(json.get("memory").is_none(), "{json}");
}

/// MOD-163 maintainer decision P-1: the freeze runs in [`resolve`], on a resolved graph only.
/// `resolve_or_refused` — what a v1 run's resume calls, keeping only the live phases — reads
/// no memory: its snapshot is memory-less even when the project has active entries.
#[tokio::test]
async fn resolve_or_refused_reads_no_memory_for_a_v1_resume() {
    let store = MemStore::demo();
    remember(
        &store,
        ids::PROJECT_HTUI,
        htui_core::model::MemoryKind::Fact,
        "Present",
        "An active entry the resume must not read.",
    )
    .await;
    let item = feat_1(&store).await;
    let resolution = super::super::resolve_or_refused(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
    )
    .await
    .expect("the seeded feature graph resolves");
    let super::super::Resolution::Resolved(live) = resolution else {
        panic!("the seeded feature graph is not refused");
    };
    assert_eq!(
        live.snapshot.memory, None,
        "resolve_or_refused never freezes memory (P-1)"
    );
    assert!(
        resolve_feat(&store, &TestSource::claude(&store))
            .await
            .expect("the seeded feature graph resolves")
            .snapshot
            .memory
            .is_some(),
        "resolve itself does"
    );
}
