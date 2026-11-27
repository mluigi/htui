//! The concepts index against a real Qdrant (MOD-34, `R-STO-8`).
//!
//! Gated on `HTUI_TEST_QDRANT_URL` (the gRPC endpoint, e.g. `http://localhost:6334` from
//! `docker compose up -d qdrant`); unset, every case prints the skip line and passes, as the
//! Postgres suites do with `HTUI_TEST_DATABASE_URL`. Each case owns a throwaway collection and
//! drops it. Vectors come from `HashEmbedder`, so no model is downloaded: what is under test is
//! the collection layout, the payload filters, hybrid fusion and the indexer's bookkeeping, not
//! relevance.
#![cfg(feature = "test-support")]

use htui_core::fixtures::ids;
use htui_core::model::document::GOALS_KIND;
use htui_core::model::{
    DocumentId, EventKind, EventRole, IndexedCollection, ItemFilter, ItemId, ItemKindId,
    MemoryBody, MemoryEntryId, MemoryKind, MemoryScope, MemorySource, MemorySubject, MemoryUpdate,
    NewMemoryEntry, NewOwnerDocument, NoteId, RequirementFilter, RequirementState, Resolution,
    RunId, Scope, Status, StepId, WorkspaceId,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::StoreError;
use htui_core::store::{MemStore, MemoryNeighbourStore as _, ReadStore as _, WriteStore as _};
use htui_store::embed::{DENSE_DIM, DenseEmbedder, EmbedderIdentity, HashEmbedder};
use htui_store::qdrant_settings::QdrantSettings;
use htui_store::testkit::{QdrantTurn, qdrant_turn};
use htui_store::vector::{
    ConceptPoint, DENSE, EMBEDDER_KEY, ExistingCollection, Hit, HitAbout, Owner, PAYLOAD_SCHEMA,
    PAYLOAD_SCHEMA_KEY, PointType, Probe, QdrantStore, SPARSE, SearchArms, SearchQuery, Subject,
    VectorStore as _, drop_collection_named, is_embedder_mismatch, probe_with,
    workspace_collections,
};
use htui_store::vector_sync::{Indexer, Unguarded, workspace_search_scope};
use qdrant_client::Qdrant;
use qdrant_client::qdrant::{
    CountPointsBuilder, CreateCollectionBuilder, Distance, Modifier, SparseVectorParamsBuilder,
    SparseVectorsConfigBuilder, UpdateCollectionBuilder, VectorParamsBuilder, VectorsConfigBuilder,
};

const ENV_URL: &str = "HTUI_TEST_QDRANT_URL";

/// The test Qdrant's URL and this case's turn at it (TOOL-16: one live case at a time), or the
/// skip line. Bind the turn to a named variable so it lives to the end of the case.
async fn qdrant_url() -> Option<(QdrantTurn, String)> {
    let Some(url) = std::env::var(ENV_URL).ok() else {
        eprintln!("skipped: {ENV_URL} not set");
        return None;
    };
    Some((qdrant_turn().await, url))
}

fn fresh_name() -> String {
    format!("htui_test_{}", uuid::Uuid::now_v7().simple())
}

async fn connect<E: DenseEmbedder + Clone>(
    url: &str,
    embedder: E,
    name: &str,
) -> Result<QdrantStore<E>, StoreError> {
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(url).expect("valid URL"),
        None,
    );
    htui_store::testkit::qdrant_connect_to(&settings, embedder, name).await
}

async fn throwaway() -> Option<(QdrantTurn, QdrantStore<HashEmbedder>)> {
    let (turn, url) = qdrant_url().await?;
    Some((
        turn,
        connect(&url, HashEmbedder::new(DENSE_DIM), &fresh_name())
            .await
            .expect("Qdrant answers"),
    ))
}

fn scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    }
}

fn query(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.to_owned(),
        projects: vec![ids::PROJECT_HTUI],
        types: Vec::new(),
        statuses: Vec::new(),
        resolutions: Vec::new(),
        limit: 5,
    }
}

#[tokio::test]
async fn sync_then_search_finds_an_item_by_its_exact_key() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let first = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    assert!(first.points_upserted > 0);

    let second = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("resync");
    assert_eq!(
        second.points_upserted, 0,
        "an unchanged store writes nothing"
    );
    assert_eq!(second.points_deleted, 0);

    let item = read
        .items(
            &Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI],
            },
            &ItemFilter::default(),
        )
        .await
        .expect("items")
        .remove(0);
    let hits = store.search(&query(&item.key)).await.expect("search");
    assert!(
        hits.iter().any(|h| h.key == item.key),
        "{} not among {hits:?}",
        item.key
    );
    assert!(hits.iter().all(|h| !h.snippet.is_empty()));
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn searches_are_scoped_to_projects_and_filtered_by_type_and_status() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");

    let agy = store.indexed(ids::PROJECT_AGY).await.expect("indexed");
    assert!(!agy.is_empty());
    let htui_hits = store.search(&query("the")).await.expect("search");
    let agy_owners: Vec<Owner> = agy.iter().map(|p| p.owner).collect();
    assert!(htui_hits.iter().all(|h| !agy_owners.contains(&h.owner)));

    let docs_only = SearchQuery {
        types: vec![PointType::Document],
        ..query("the plan")
    };
    let doc_hits = store.search(&docs_only).await.expect("search");
    assert!(!doc_hits.is_empty(), "the demo documents mention a plan");
    for hit in doc_hits {
        assert_eq!(hit.point_type, PointType::Document);
        assert!(hit.document.is_some());
    }

    let nothing = SearchQuery {
        projects: Vec::new(),
        ..query("the")
    };
    assert!(store.search(&nothing).await.expect("search").is_empty());

    // The status filter: an item's own key finds it under its status and not under another.
    let item = read
        .item(
            agy_owners
                .iter()
                .find_map(|o| o.item())
                .expect("an agy item"),
        )
        .await
        .expect("item")
        .expect("exists");
    let own = SearchQuery {
        projects: vec![ids::PROJECT_AGY],
        statuses: vec![item.status],
        ..query(&item.key)
    };
    assert!(
        store
            .search(&own)
            .await
            .expect("search")
            .iter()
            .any(|h| h.owner == Owner::Item(item.id))
    );
    let other = Status::ALL
        .iter()
        .copied()
        .find(|s| *s != item.status)
        .expect("more than one status");
    let elsewhere = SearchQuery {
        statuses: vec![other],
        ..own
    };
    assert!(
        store
            .search(&elsewhere)
            .await
            .expect("search")
            .iter()
            .all(|h| h.owner != Owner::Item(item.id))
    );
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn deleted_points_leave_the_index() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    let before = store.indexed(ids::PROJECT_HTUI).await.expect("indexed");
    let gone = before
        .iter()
        .find(|p| p.point_type == PointType::Item)
        .expect("an item point")
        .id;
    store.delete(vec![gone]).await.expect("delete");
    let after = store.indexed(ids::PROJECT_HTUI).await.expect("indexed");
    assert_eq!(after.len(), before.len() - 1);
    assert!(after.iter().all(|p| p.id != gone));

    // The next sync puts it back.
    let report = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    assert_eq!(report.items_rebuilt, 1);
    assert_eq!(
        store
            .indexed(ids::PROJECT_HTUI)
            .await
            .expect("indexed")
            .len(),
        before.len()
    );
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn a_requirement_is_found_by_its_exact_key() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let report = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    let rows = read
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect("requirements");
    let agy = read
        .requirements(ids::PROJECT_AGY, &RequirementFilter::default())
        .await
        .expect("agy's requirements");
    assert_eq!(agy.len(), 3, "agy's R-DRV split (MOD-118 M1 D15)");
    assert_eq!(
        report.requirements_rebuilt,
        rows.len() + agy.len(),
        "every requirement of the scope's projects"
    );
    let row = &rows[0];
    // Among the hits, not necessarily first: `HashEmbedder`'s dense arm is noise, and fusion can
    // tie a sibling key (`R-ENT-2` shares the `ent` term) with it.
    let own = |hits: &[Hit]| {
        hits.iter()
            .find(|h| h.owner == Owner::Requirement(row.id))
            .cloned()
    };
    let hits = store.search(&query(&row.key)).await.expect("search");
    let hit = own(&hits).unwrap_or_else(|| panic!("{} not among {hits:?}", row.key));
    assert_eq!(hit.point_type, PointType::Requirement);
    assert_eq!(hit.key, row.key);
    assert_eq!(hit.state, Some(row.state));

    // Withdrawn: rebuilt with its new state, and nothing else moves.
    read.withdraw_requirement(
        row.id,
        row.version,
        ids::HTUI_FEAT_3,
        ids::USER,
        Some(ids::BOX),
    )
    .await
    .expect("withdraw");
    let again = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("resync");
    assert_eq!(again.requirements_rebuilt, 1);
    assert_eq!(again.items_rebuilt, 0);
    assert_eq!(again.points_upserted, 1);
    let hits = store.search(&query(&row.key)).await.expect("search");
    let hit = own(&hits).expect("a withdrawn requirement stays searchable");
    assert_eq!(hit.state, Some(RequirementState::Withdrawn));
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn a_resolution_filter_keeps_decisions_and_leaves_requirements_out() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    let fix = read
        .item(ids::HTUI_FIX_1)
        .await
        .expect("item")
        .expect("exists");
    assert_eq!(fix.resolution, Some(Resolution::Done));

    let decisions = SearchQuery {
        resolutions: vec![
            Resolution::Done,
            Resolution::Concluded,
            Resolution::Rejected,
        ],
        limit: 100,
        ..query(&format!("{} {}", fix.key, fix.title))
    };
    let hits = store.search(&decisions).await.expect("search");
    assert!(
        hits.iter().any(|h| h.owner == Owner::Item(fix.id)),
        "{} among {hits:?}",
        fix.key
    );
    for hit in &hits {
        assert_ne!(hit.point_type, PointType::Requirement);
        assert!(
            hit.resolution
                .is_some_and(|r| decisions.resolutions.contains(&r)),
            "{hit:?}"
        );
    }

    // A resolution the demo's closed items do not have finds none of them.
    let rejected = SearchQuery {
        resolutions: vec![Resolution::Rejected],
        ..decisions
    };
    assert!(store.search(&rejected).await.expect("search").is_empty());
    store.drop_collection().await.expect("drop");
}

/// MOD-147 M4: the Platform workspace's goals document, indexed through the workspace's widened
/// scope, is found by a search of the widened projects as an owner-document hit keyed by the
/// scope row's slug, and not by a search of the members alone.
#[tokio::test]
async fn a_workspace_goals_document_is_found_by_a_workspace_search() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let goals = read
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind: GOALS_KIND.to_owned(),
            title: "Goals".to_owned(),
            body: "## Aim\nOne quartzite search across every platform project.".to_owned(),
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("write the goals");
    let members = scope();
    let wide = workspace_search_scope(&read, &members).await;
    assert_eq!(wide.project_ids[0], ids::PROJECT_SCOPE_PLATFORM);
    Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .expect("sync");

    let search = |projects: Vec<_>| SearchQuery {
        projects,
        limit: 20,
        ..query("quartzite platform goals")
    };
    let own = |hits: &[Hit]| {
        hits.iter()
            .find(|h| h.owner == Owner::Document(goals.id))
            .cloned()
    };
    let hits = store
        .search(&search(wide.project_ids.clone()))
        .await
        .expect("search");
    let hit = own(&hits).unwrap_or_else(|| panic!("the goals not among {hits:?}"));
    assert_eq!(hit.point_type, PointType::Document);
    assert_eq!(hit.key, "@platform");
    assert_eq!(hit.document, Some((goals.id, GOALS_KIND.to_owned())));
    assert_eq!(hit.resolution, None);

    let hits = store
        .search(&search(members.project_ids.clone()))
        .await
        .expect("search");
    assert!(own(&hits).is_none(), "{hits:?}");

    // In step: a second sync of the widened scope writes nothing.
    let again = Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .expect("resync");
    assert_eq!(again.points_upserted, 0);
    assert_eq!(again.points_deleted, 0);
    store.drop_collection().await.expect("drop");
}

// MOD-68 D8: the embedder's identity in the collection's metadata.

/// A client of its own, to look at and set up collections behind `QdrantStore`'s back.
fn raw(url: &str) -> Qdrant {
    Qdrant::from_url(url)
        .skip_compatibility_check()
        .build()
        .expect("client")
}

/// What the collection's `embedder` metadata says, if anything.
async fn stored_identity(client: &Qdrant, name: &str) -> Option<EmbedderIdentity> {
    let info = client
        .collection_info(name)
        .await
        .expect("collection info")
        .result
        .expect("a result");
    let value = info
        .config
        .expect("a config")
        .metadata
        .remove(EMBEDDER_KEY)?;
    Some(serde_json::from_value(serde_json::Value::from(value)).expect("an identity"))
}

/// A collection laid out as `create_collection` makes one, `dense` `dense_size` wide, with no
/// metadata: what every pre-MOD-68 collection looks like.
async fn create_bare(client: &Qdrant, name: &str, dense_size: u64) {
    create_unstamped(client, name, dense_size, None).await;
}

/// As [`create_bare`], holding `metadata` but no embedder.
async fn create_unstamped(
    client: &Qdrant,
    name: &str,
    dense_size: u64,
    metadata: Option<std::collections::HashMap<String, serde_json::Value>>,
) {
    let mut dense = VectorsConfigBuilder::default();
    dense.add_named_vector_params(
        DENSE,
        VectorParamsBuilder::new(dense_size, Distance::Cosine),
    );
    let mut sparse = SparseVectorsConfigBuilder::default();
    sparse.add_named_vector_params(
        SPARSE,
        SparseVectorParamsBuilder::default().modifier(Modifier::Idf),
    );
    let mut create = CreateCollectionBuilder::new(name)
        .vectors_config(dense)
        .sparse_vectors_config(sparse);
    if let Some(metadata) = metadata {
        create = create.metadata(metadata);
    }
    client
        .create_collection(create)
        .await
        .expect("create a bare collection");
}

/// `HashEmbedder`'s vectors under another model's name.
#[derive(Debug, Clone)]
struct Renamed {
    inner: HashEmbedder,
    identity: EmbedderIdentity,
}

impl DenseEmbedder for Renamed {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn identity(&self) -> EmbedderIdentity {
        self.identity.clone()
    }

    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, StoreError> {
        self.inner.embed(texts).await
    }
}

#[tokio::test]
async fn a_new_collection_records_the_embedder() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let store = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let client = raw(&url);
    let stored = stored_identity(&client, &name).await;
    store.drop_collection().await.expect("drop");
    assert_eq!(stored, Some(EmbedderIdentity::hash(DENSE_DIM)));
}

/// The stamp records the embedder only (MOD-144 R1): the collection was filled by an htui that
/// recorded no embedder, so its payload layout is unknown, and the next connect rebuilds it once
/// under this layout, keeping the embedder.
#[tokio::test]
async fn an_unrecorded_collection_is_stamped_once() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    create_bare(&client, &name, DENSE_DIM as u64).await;
    let first = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let stamped = stored_identity(&client, &name).await;
    let stamped_payload = stored_payload_schema(&client, &name).await;
    let second = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let after = stored_identity(&client, &name).await;
    let after_payload = stored_payload_schema(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");
    first.expect("an unrecorded collection is accepted");
    assert_eq!(stamped, Some(EmbedderIdentity::hash(DENSE_DIM)));
    assert_eq!(stamped_payload, None, "the stamp records no payload layout");
    second.expect("a stamped collection is accepted");
    assert_eq!(after, stamped);
    assert_eq!(
        after_payload,
        Some(serde_json::json!(PAYLOAD_SCHEMA)),
        "the next connect rebuilt it under this payload layout"
    );
}

/// Connects that race to create one new collection all open it: the ones that lose the create
/// find it there and check it as an existing one. Two htui processes starting on a fresh Qdrant
/// meet this, and so does `testkit::qdrant_connect_to`'s retry after a create the client gave up
/// on but the server finished.
#[tokio::test]
async fn connects_racing_to_create_one_collection_all_open_it() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let (a, b, c, d) = tokio::join!(
        connect(&url, HashEmbedder::new(DENSE_DIM), &name),
        connect(&url, HashEmbedder::new(DENSE_DIM), &name),
        connect(&url, HashEmbedder::new(DENSE_DIM), &name),
        connect(&url, HashEmbedder::new(DENSE_DIM), &name),
    );
    let stamped = stored_identity(&raw(&url), &name).await;
    raw(&url).delete_collection(&name).await.expect("drop");
    for (at, connected) in [a, b, c, d].into_iter().enumerate() {
        connected.unwrap_or_else(|e| panic!("connect {at}: {e}"));
    }
    assert_eq!(stamped, Some(EmbedderIdentity::hash(DENSE_DIM)));
}

/// Qdrant merges an update's metadata into the collection's (observed on 1.19.1, over gRPC here
/// and over REST): the stamp adds its key and leaves the others.
#[tokio::test]
async fn stamping_keeps_the_collections_other_metadata() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let other = std::collections::HashMap::from([("other".to_owned(), serde_json::json!("kept"))]);
    create_unstamped(&client, &name, DENSE_DIM as u64, Some(other)).await;
    let stamped = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let identity = stored_identity(&client, &name).await;
    let info = client
        .collection_info(&name)
        .await
        .expect("collection info")
        .result
        .expect("a result");
    client.delete_collection(&name).await.expect("drop");
    stamped.expect("an unrecorded collection is accepted");
    assert_eq!(identity, Some(EmbedderIdentity::hash(DENSE_DIM)));
    let kept = info
        .config
        .expect("a config")
        .metadata
        .remove("other")
        .map(serde_json::Value::from);
    assert_eq!(kept, Some(serde_json::json!("kept")));
}

#[tokio::test]
async fn another_identity_is_refused_naming_both() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let other = Renamed {
        inner: HashEmbedder::new(DENSE_DIM),
        identity: EmbedderIdentity {
            model: "test/other".into(),
            ..EmbedderIdentity::hash(DENSE_DIM)
        },
    };
    let refused = connect(&url, other, &name).await;
    let client = raw(&url);
    let stored = stored_identity(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");
    let err = refused.expect_err("another embedder is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
    let err = err.to_string();
    assert!(err.contains("embedder mismatch"), "{err}");
    assert!(err.contains("hash/384"), "{err}");
    assert!(err.contains("test/other/384"), "{err}");
    assert!(err.contains(&format!("collection `{name}`")), "{err}");
    assert!(err.contains("htui --index-items"), "{err}");
    assert_eq!(
        stored,
        Some(EmbedderIdentity::hash(DENSE_DIM)),
        "left as it was"
    );
}

#[tokio::test]
async fn another_dense_width_is_refused_and_not_stamped() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    create_bare(&client, &name, 8).await;
    let refused = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let stored = stored_identity(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");
    let err = refused.expect_err("another width is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
    let err = err.to_string();
    assert!(err.contains("8-wide"), "{err}");
    assert!(err.contains("384-wide"), "{err}");
    assert_eq!(stored, None, "a wrong-width collection is never stamped");
}

// MOD-92 G8: `open_existing`, the read-only open of `--search-items --json`.

async fn open_existing<E: DenseEmbedder>(
    url: &str,
    embedder: E,
    name: &str,
) -> Result<Option<QdrantStore<E>>, StoreError> {
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(url).expect("valid URL"),
        None,
    );
    QdrantStore::open_existing_to(&settings, embedder, name).await
}

#[tokio::test]
async fn open_existing_on_a_missing_collection_is_none_and_creates_nothing() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let opened = open_existing(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let exists = raw(&url)
        .collection_exists(&name)
        .await
        .expect("collection exists");
    if exists {
        raw(&url).delete_collection(&name).await.expect("drop");
    }
    assert!(opened.is_none(), "a missing collection is reported");
    assert!(!exists, "and not created");
}

#[tokio::test]
async fn open_existing_searches_what_connect_built() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), &built, &Unguarded)
        .await
        .expect("sync");
    let item = read
        .items(
            &Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI],
            },
            &ItemFilter::default(),
        )
        .await
        .expect("items")
        .remove(0);

    let opened = open_existing(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let hits = match &opened {
        Ok(Some(store)) => Some(store.search(&query(&item.key)).await),
        _ => None,
    };
    built.drop_collection().await.expect("drop");
    let opened = opened.expect("Qdrant answers");
    assert!(opened.is_some(), "an existing collection opens");
    let hits = hits.expect("opened").expect("search");
    assert!(
        hits.iter().any(|h| h.key == item.key),
        "{} not among {hits:?}",
        item.key
    );
}

#[tokio::test]
async fn open_existing_refuses_another_identity() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let other = Renamed {
        inner: HashEmbedder::new(DENSE_DIM),
        identity: EmbedderIdentity {
            model: "test/other".into(),
            ..EmbedderIdentity::hash(DENSE_DIM)
        },
    };
    let refused = open_existing(&url, other, &name).await;
    raw(&url).delete_collection(&name).await.expect("drop");
    let err = refused.expect_err("another embedder is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
}

#[tokio::test]
async fn open_existing_refuses_another_width() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    create_bare(&client, &name, DENSE_DIM as u64 + 1).await;
    let refused = open_existing(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    client.delete_collection(&name).await.expect("drop");
    let err = refused.expect_err("another width is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
}

/// Review R1 M3: whether the collection exists is answered before any embedder exists, so
/// `--search-items` never loads the model for a missing index; the embedder check follows on
/// `open`, as `open_existing` runs it.
#[tokio::test]
async fn an_existing_collection_is_found_before_the_embedder_and_checked_after() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(&url).expect("valid URL"),
        None,
    );
    let missing = ExistingCollection::find_in(&settings, &fresh_name())
        .await
        .expect("Qdrant answers");
    assert!(missing.is_none(), "a missing collection, and no embedder");

    let name = fresh_name();
    let client = raw(&url);
    create_bare(&client, &name, DENSE_DIM as u64 + 1).await;
    let found = ExistingCollection::find_in(&settings, &name).await;
    let opened = match found {
        Ok(Some(found)) => Some(found.open(HashEmbedder::new(DENSE_DIM)).await),
        _ => None,
    };
    client.delete_collection(&name).await.expect("drop");
    let err = opened
        .expect("found")
        .expect_err("another width is refused on open");
    assert!(is_embedder_mismatch(&err), "{err}");
}

/// `connect` would stamp an unstamped collection and build its payload indexes; `open_existing`
/// writes neither.
#[tokio::test]
async fn open_existing_leaves_an_unstamped_collection_unstamped() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    create_unstamped(&client, &name, DENSE_DIM as u64, None).await;
    let opened = open_existing(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let stored = stored_identity(&client, &name).await;
    let indexes = client
        .collection_info(&name)
        .await
        .expect("collection info")
        .result
        .expect("a result")
        .payload_schema
        .len();
    client.delete_collection(&name).await.expect("drop");
    assert!(
        opened.expect("an unstamped collection opens").is_some(),
        "it exists"
    );
    assert_eq!(stored, None, "no stamp is written");
    assert_eq!(indexes, 0, "no payload index is created");
}

// MOD-144 Decision B: the payload layout's version in the collection's metadata.

/// What the collection's `payload_schema` metadata says, if anything.
async fn stored_payload_schema(client: &Qdrant, name: &str) -> Option<serde_json::Value> {
    let info = client
        .collection_info(name)
        .await
        .expect("collection info")
        .result
        .expect("a result");
    info.config
        .expect("a config")
        .metadata
        .remove(PAYLOAD_SCHEMA_KEY)
        .map(serde_json::Value::from)
}

/// How many points the collection holds, counted exactly.
async fn point_count(client: &Qdrant, name: &str) -> u64 {
    client
        .count(CountPointsBuilder::new(name).exact(true))
        .await
        .expect("count")
        .result
        .expect("a result")
        .count
}

/// Records `payload_schema` as `version`, behind `QdrantStore`'s back: Qdrant merges it into the
/// collection's metadata, so the embedder stays.
async fn stamp_payload_schema(client: &Qdrant, name: &str, version: u64) {
    client
        .update_collection(UpdateCollectionBuilder::new(name).metadata(
            std::collections::HashMap::from([(
                PAYLOAD_SCHEMA_KEY.to_owned(),
                serde_json::json!(version),
            )]),
        ))
        .await
        .expect("stamp an old payload schema");
}

#[tokio::test]
async fn a_new_collection_records_the_payload_schema() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let store = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let client = raw(&url);
    let payload = stored_payload_schema(&client, &name).await;
    let identity = stored_identity(&client, &name).await;
    store.drop_collection().await.expect("drop");
    assert_eq!(payload, Some(serde_json::json!(PAYLOAD_SCHEMA)));
    assert_eq!(identity, Some(EmbedderIdentity::hash(DENSE_DIM)));
}

/// A collection filled under an older payload layout (MOD-144: the eight-value `status`) is
/// dropped and created again on `connect`, empty, stamped with this layout and this embedder;
/// the next `Indexer::sync` refills it.
#[tokio::test]
async fn an_old_payload_schema_drops_and_recreates_the_collection() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let first = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), &first, &Unguarded)
        .await
        .expect("sync");
    let filled = point_count(&client, &name).await;
    stamp_payload_schema(&client, &name, PAYLOAD_SCHEMA - 1).await;
    let old = stored_payload_schema(&client, &name).await;

    let second = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let emptied = point_count(&client, &name).await;
    let payload = stored_payload_schema(&client, &name).await;
    let identity = stored_identity(&client, &name).await;
    let indexes = client
        .collection_info(&name)
        .await
        .expect("collection info")
        .result
        .expect("a result")
        .payload_schema
        .len();
    let refilled = match &second {
        Ok(store) => Some(Indexer::sync(&read, &scope(), store, &Unguarded).await),
        Err(_) => None,
    };
    let after = point_count(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");

    assert!(filled > 0, "control: the first sync wrote points");
    assert_eq!(
        old,
        Some(serde_json::json!(PAYLOAD_SCHEMA - 1)),
        "control: the old stamp is recorded"
    );
    second.expect("an old payload schema is rebuilt, not refused");
    assert_eq!(emptied, 0, "the rebuilt collection starts empty");
    assert_eq!(payload, Some(serde_json::json!(PAYLOAD_SCHEMA)));
    assert_eq!(
        identity,
        Some(EmbedderIdentity::hash(DENSE_DIM)),
        "the embedder is kept"
    );
    assert_eq!(indexes, 5, "the payload indexes are built again");
    refilled.expect("connected").expect("sync");
    assert_eq!(after, filled, "the next sync refills it");
}

/// A payload layout newer than this htui's (MOD-144 R1, M2) was written by a newer htui: `connect`
/// refuses it as an `embedder mismatch` naming both versions, and neither drops nor stamps it.
#[tokio::test]
async fn a_newer_payload_schema_is_refused_and_kept() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    Indexer::sync(&MemStore::demo(), &scope(), &built, &Unguarded)
        .await
        .expect("sync");
    let filled = point_count(&client, &name).await;
    stamp_payload_schema(&client, &name, PAYLOAD_SCHEMA + 1).await;

    let refused = connect(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let kept = point_count(&client, &name).await;
    let payload = stored_payload_schema(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");

    let Err(err) = refused else {
        panic!("a newer payload schema is refused")
    };
    assert!(is_embedder_mismatch(&err), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "written by a newer htui (payload schema {} > {PAYLOAD_SCHEMA})",
            PAYLOAD_SCHEMA + 1
        )),
        "{err}"
    );
    assert!(filled > 0, "control: the sync wrote points");
    assert_eq!(kept, filled, "nothing was dropped");
    assert_eq!(
        payload,
        Some(serde_json::json!(PAYLOAD_SCHEMA + 1)),
        "nothing was stamped"
    );
}

/// The read-only open writes nothing: under an older payload layout it searches the collection
/// as it is, and neither drops it nor stamps it.
#[tokio::test]
async fn open_existing_never_drops_an_old_payload_schema() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    Indexer::sync(&MemStore::demo(), &scope(), &built, &Unguarded)
        .await
        .expect("sync");
    let filled = point_count(&client, &name).await;
    stamp_payload_schema(&client, &name, PAYLOAD_SCHEMA - 1).await;

    let opened = open_existing(&url, HashEmbedder::new(DENSE_DIM), &name).await;
    let kept = point_count(&client, &name).await;
    let payload = stored_payload_schema(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");

    assert!(
        opened.expect("Qdrant answers").is_some(),
        "an old payload schema still opens"
    );
    assert!(filled > 0, "control: the sync wrote points");
    assert_eq!(kept, filled, "nothing was dropped");
    assert_eq!(
        payload,
        Some(serde_json::json!(PAYLOAD_SCHEMA - 1)),
        "nothing was stamped"
    );
}

// MOD-160 D3: `ExistingCollection::check`, `open`'s embedder check before any embedder exists.

fn settings(url: &str) -> QdrantSettings {
    QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(url).expect("valid URL"),
        None,
    )
}

/// `check` on the collection `name` against `mine` of width `dim`; `None` when no such collection
/// is found. It never panics, so a caller drops its collection before it asserts.
async fn check(
    url: &str,
    name: &str,
    mine: &EmbedderIdentity,
    dim: usize,
) -> Option<Result<(), StoreError>> {
    match ExistingCollection::find_in(&settings(url), name).await {
        Ok(Some(found)) => Some(found.check(mine, dim).await),
        Ok(None) => None,
        Err(err) => Some(Err(err)),
    }
}

#[tokio::test]
async fn check_refuses_another_width_before_any_embedder() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let built = connect(&url, HashEmbedder::new(8), &name)
        .await
        .expect("Qdrant answers");
    let checked = check(&url, &name, &EmbedderIdentity::hash(DENSE_DIM), DENSE_DIM).await;
    built.drop_collection().await.expect("drop");
    let err = checked
        .expect("the collection exists")
        .expect_err("another width is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
    let err = err.to_string();
    assert!(err.contains("8-wide"), "{err}");
    assert!(err.contains(&format!("{DENSE_DIM}-wide")), "{err}");
}

#[tokio::test]
async fn check_refuses_another_embedder() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let other = EmbedderIdentity {
        model: "test/other".into(),
        ..EmbedderIdentity::hash(DENSE_DIM)
    };
    let checked = check(&url, &name, &other, DENSE_DIM).await;
    let client = raw(&url);
    let stored = stored_identity(&client, &name).await;
    built.drop_collection().await.expect("drop");
    let err = checked
        .expect("the collection exists")
        .expect_err("another embedder is refused");
    assert!(is_embedder_mismatch(&err), "{err}");
    let err = err.to_string();
    assert!(err.contains("hash/384"), "{err}");
    assert!(err.contains("test/other/384"), "{err}");
    assert_eq!(
        stored,
        Some(EmbedderIdentity::hash(DENSE_DIM)),
        "left as it was"
    );
}

/// `connect` would stamp it and build its payload indexes; `check` reads only.
#[tokio::test]
async fn check_passes_an_unstamped_collection_and_writes_nothing() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let other = std::collections::HashMap::from([("other".to_owned(), serde_json::json!("kept"))]);
    create_unstamped(&client, &name, DENSE_DIM as u64, Some(other)).await;
    let checked = check(&url, &name, &EmbedderIdentity::hash(DENSE_DIM), DENSE_DIM).await;
    let identity = stored_identity(&client, &name).await;
    let payload = stored_payload_schema(&client, &name).await;
    let info = client
        .collection_info(&name)
        .await
        .expect("collection info")
        .result
        .expect("a result");
    client.delete_collection(&name).await.expect("drop");
    checked
        .expect("the collection exists")
        .expect("an unstamped collection of the right width passes");
    assert_eq!(identity, None, "no stamp is written");
    assert_eq!(payload, None, "no payload layout is written");
    assert_eq!(info.payload_schema.len(), 0, "no payload index is created");
    let kept = info
        .config
        .expect("a config")
        .metadata
        .remove("other")
        .map(serde_json::Value::from);
    assert_eq!(
        kept,
        Some(serde_json::json!("kept")),
        "the metadata is unchanged"
    );
}

/// `connect` would drop and recreate it (MOD-144 Decision B); `check` passes it and drops nothing.
#[tokio::test]
async fn check_passes_an_older_payload_stamp_and_drops_nothing() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let client = raw(&url);
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    Indexer::sync(&MemStore::demo(), &scope(), &built, &Unguarded)
        .await
        .expect("sync");
    let filled = point_count(&client, &name).await;
    stamp_payload_schema(&client, &name, PAYLOAD_SCHEMA - 1).await;

    let checked = check(&url, &name, &EmbedderIdentity::hash(DENSE_DIM), DENSE_DIM).await;
    let kept = point_count(&client, &name).await;
    let payload = stored_payload_schema(&client, &name).await;
    client.delete_collection(&name).await.expect("drop");

    checked
        .expect("the collection exists")
        .expect("an older payload stamp passes read-only");
    assert!(filled > 0, "control: the sync wrote points");
    assert_eq!(kept, filled, "nothing was dropped");
    assert_eq!(
        payload,
        Some(serde_json::json!(PAYLOAD_SCHEMA - 1)),
        "nothing was stamped"
    );
}

// MOD-160 D9: `probe`, the model-free look at Qdrant behind every warning.

#[tokio::test]
async fn probe_of_a_missing_collection_is_no_collection_and_creates_none() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let probed = probe_with(
        &settings(&url),
        &name,
        &EmbedderIdentity::hash(DENSE_DIM),
        DENSE_DIM,
    )
    .await;
    let exists = raw(&url)
        .collection_exists(&name)
        .await
        .expect("collection exists");
    if exists {
        raw(&url).delete_collection(&name).await.expect("drop");
    }
    assert_eq!(probed, Probe::NoCollection);
    assert!(!exists, "the probe created nothing");
}

#[tokio::test]
async fn probe_of_a_matching_collection_is_ready() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let probed = probe_with(
        &settings(&url),
        &name,
        &HashEmbedder::new(DENSE_DIM).identity(),
        DENSE_DIM,
    )
    .await;
    built.drop_collection().await.expect("drop");
    assert_eq!(probed, Probe::Ready);
}

/// A key no request header can carry, against a Qdrant that answers: qdrant-client's interceptor
/// would echo it ("Malformed API key or token: <the key>"); the probe refuses it unechoed.
#[tokio::test]
async fn probe_with_a_malformed_key_is_refused_and_never_echoes_it() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(&url).expect("valid URL"),
        Some("SENTINEL-KEY-\u{1}".to_owned()),
    );
    let probed = probe_with(
        &settings,
        &fresh_name(),
        &EmbedderIdentity::hash(DENSE_DIM),
        DENSE_DIM,
    )
    .await;
    let Probe::Refused(sentence) = &probed else {
        panic!("a malformed key is refused: {probed:?}");
    };
    assert!(!sentence.contains("SENTINEL"), "{sentence}");
}

/// The pinned model's identity against a `HashEmbedder` collection: a mismatch, told without
/// loading (or downloading) the model.
#[cfg(feature = "local-embed")]
#[tokio::test]
async fn probe_of_another_embedders_collection_is_mismatch() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let name = fresh_name();
    let built = connect(&url, HashEmbedder::new(DENSE_DIM), &name)
        .await
        .expect("Qdrant answers");
    let probed = htui_store::vector::probe(&settings(&url), &name).await;
    built.drop_collection().await.expect("drop");
    let Probe::Mismatch(sentence) = &probed else {
        panic!("another embedder's collection is a mismatch: {probed:?}");
    };
    assert!(sentence.contains("hash/384"), "{sentence}");
    assert!(
        sentence.contains(&format!("collection `{name}`")),
        "{sentence}"
    );
}

// MOD-162 T1: the search arms the retrieval benchmark measures.

/// The first htui item of the demo store, synced into `store`.
async fn synced_item(store: &QdrantStore<HashEmbedder>) -> String {
    let read = MemStore::demo();
    Indexer::sync(&read, &scope(), store, &Unguarded)
        .await
        .expect("sync");
    read.items(
        &Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        },
        &ItemFilter::default(),
    )
    .await
    .expect("items")
    .remove(0)
    .key
}

#[tokio::test]
async fn each_search_arm_finds_an_exact_key() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let key = synced_item(&store).await;
    let q = query(&key);
    for arms in [SearchArms::Sparse, SearchArms::Hybrid] {
        let hits = store.search_arms(&q, arms).await.expect("search");
        assert!(
            hits.iter().any(|h| h.key == key),
            "{arms:?}: {key} not among {hits:?}"
        );
    }
    let dense = store
        .search_arms(&q, SearchArms::Dense)
        .await
        .expect("dense search");
    assert!(dense.len() <= usize::try_from(q.limit).expect("a small limit"));
    assert!(dense.iter().all(|h| !h.snippet.is_empty()), "{dense:?}");
    store.drop_collection().await.expect("drop");
}

/// `a` and `b` as the same answer to one search: the same scores, and the same hits except where
/// Qdrant breaks a tie. RRF ties are common (dense rank 2 with sparse rank 3 scores 0.45, as does
/// the reverse), and Qdrant 1.19 orders equal scores arbitrarily per request: 20 identical fused
/// queries against one collection came back in 12 orders. At the limit it may keep either of two
/// tied points; so hits are compared as sets above the lowest score, and only counted at it.
fn assert_same_up_to_ties(a: &[Hit], b: &[Hit], what: &str) {
    fn by_score(hits: &[Hit]) -> Vec<Hit> {
        let mut hits = hits.to_vec();
        hits.sort_by(|x, y| {
            y.score
                .total_cmp(&x.score)
                .then_with(|| format!("{x:?}").cmp(&format!("{y:?}")))
        });
        hits
    }
    let (a, b) = (by_score(a), by_score(b));
    let scores = |hits: &[Hit]| hits.iter().map(|h| h.score).collect::<Vec<_>>();
    assert_eq!(scores(&a), scores(&b), "{what}: {a:?} vs {b:?}");
    let lowest = a.last().map_or(f32::INFINITY, |h| h.score);
    let above = |hits: &[Hit]| {
        hits.iter()
            .filter(|h| h.score > lowest)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(above(&a), above(&b), "{what}");
}

#[tokio::test]
async fn the_hybrid_arms_are_the_vector_store_search() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let key = synced_item(&store).await;
    for text in [key.as_str(), "the plan", "?!"] {
        let q = query(text);
        let arms = store
            .search_arms(&q, SearchArms::Hybrid)
            .await
            .expect("search_arms");
        let search = store.search(&q).await.expect("search");
        assert_same_up_to_ties(&arms, &search, text);
    }
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn a_sparse_search_without_terms_finds_nothing() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    synced_item(&store).await;
    let q = query("?!");
    assert_eq!(
        store
            .search_arms(&q, SearchArms::Sparse)
            .await
            .expect("sparse search"),
        Vec::new()
    );
    store
        .search_arms(&q, SearchArms::Dense)
        .await
        .expect("dense search");
    store.drop_collection().await.expect("drop");
}

#[tokio::test]
async fn every_arm_is_scoped() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let key = synced_item(&store).await;
    let unscoped = SearchQuery {
        projects: vec![],
        ..query(&key)
    };
    for arms in [SearchArms::Hybrid, SearchArms::Dense, SearchArms::Sparse] {
        assert_eq!(
            store.search_arms(&unscoped, arms).await.expect("search"),
            Vec::new(),
            "{arms:?}"
        );
    }
    store.drop_collection().await.expect("drop");
}

// MOD-159 D1: one collection per workspace, listed back by name.

#[tokio::test]
async fn live_qdrant_workspace_collections_lists_only_workspace_collections() {
    let Some((_turn, url)) = qdrant_url().await else {
        return;
    };
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse(&url).expect("valid URL"),
        None,
    );
    let workspace = IndexedCollection::Workspace(WorkspaceId::new());
    let other = fresh_name();
    let ws_store = connect(&url, HashEmbedder::new(DENSE_DIM), &workspace.name())
        .await
        .expect("Qdrant answers");
    let other_store = connect(&url, HashEmbedder::new(DENSE_DIM), &other)
        .await
        .expect("Qdrant answers");

    let listed = workspace_collections(&settings).await;
    let dropped = drop_collection_named(&settings, &other).await;
    let dropped_again = drop_collection_named(&settings, &other).await;
    ws_store.drop_collection().await.expect("drop");
    drop(other_store);

    let listed = listed.expect("list collections");
    assert!(listed.contains(&workspace), "{listed:?}");
    assert!(
        listed
            .iter()
            .all(|c| matches!(c, IndexedCollection::Workspace(_))),
        "{listed:?}"
    );
    assert!(listed.windows(2).all(|w| w[0].name() < w[1].name()));
    assert!(dropped.expect("drop by name"), "it existed");
    assert!(!dropped_again.expect("drop by name"), "it is gone");
}

// MOD-112 M3 D1/D10: note and transcript points through a real Qdrant.

#[tokio::test]
async fn notes_and_transcripts_round_trip_through_qdrant_and_indexed_of_filters_by_type() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let note = NoteId(uuid::Uuid::now_v7());
    let step = StepId(uuid::Uuid::now_v7());
    let run = RunId(uuid::Uuid::now_v7());
    let item = ItemId(uuid::Uuid::now_v7());
    let at = chrono::DateTime::parse_from_rfc3339("2026-11-18T10:00:00Z")
        .expect("timestamp")
        .with_timezone(&chrono::Utc);
    let point = |subject: Subject, text: &str| ConceptPoint {
        subject,
        key: "MOD-34".into(),
        project_id: ids::PROJECT_HTUI,
        updated_at: at,
        document: None,
        text: text.into(),
    };
    store
        .upsert(vec![
            point(
                Subject::Note {
                    id: note,
                    item,
                    by_step: Some(step),
                    chunk: 0,
                },
                "qdrant flakes under load, retry the create",
            ),
            point(
                Subject::Transcript {
                    item,
                    run,
                    step,
                    phase: "implement".into(),
                    seq: 7,
                    turn: 1,
                    kind: EventKind::AssistantText,
                    role: EventRole::Agent,
                    chunk: 0,
                },
                "reading the qdrant seam before the change",
            ),
        ])
        .await
        .expect("upsert");

    let mut indexed = store.indexed(ids::PROJECT_HTUI).await.expect("indexed");
    indexed.sort_by_key(|p| p.point_type.as_str());
    let owners: Vec<(Owner, Option<i32>)> = indexed.iter().map(|p| (p.owner, p.seq)).collect();
    assert_eq!(
        owners,
        [(Owner::Note(note), None), (Owner::Step(step), Some(7))]
    );
    assert!(
        indexed
            .iter()
            .all(|p| p.status.is_none() && p.version.is_none())
    );

    let notes = store
        .indexed_of(ids::PROJECT_HTUI, &[PointType::Note])
        .await
        .expect("indexed_of");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].owner, Owner::Note(note));
    let rows = store
        .indexed_of(
            ids::PROJECT_HTUI,
            &[
                PointType::Item,
                PointType::Document,
                PointType::Requirement,
                PointType::Note,
            ],
        )
        .await
        .expect("indexed_of");
    assert_eq!(rows.len(), 1, "the transcript is left out: {rows:?}");
    assert!(
        store
            .indexed_of(ids::PROJECT_AGY, &[PointType::Note])
            .await
            .expect("indexed_of")
            .is_empty()
    );

    let hits = store.search(&query("qdrant")).await.expect("search");
    let about: Vec<Option<HitAbout>> = hits
        .iter()
        .filter(|h| matches!(h.owner, Owner::Note(_) | Owner::Step(_)))
        .map(|h| h.about.clone())
        .collect();
    assert!(
        about.contains(&Some(HitAbout::Note {
            item,
            by_step: Some(step)
        })),
        "{hits:?}"
    );
    assert!(
        about.contains(&Some(HitAbout::Transcript {
            item,
            run,
            step,
            phase: "implement".into(),
            seq: 7,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
        })),
        "{hits:?}"
    );
    let decisions = SearchQuery {
        resolutions: vec![
            Resolution::Done,
            Resolution::Concluded,
            Resolution::Rejected,
        ],
        ..query("qdrant")
    };
    let hits = store.search(&decisions).await.expect("search");
    assert!(
        hits.iter()
            .all(|h| !matches!(h.owner, Owner::Note(_) | Owner::Step(_))),
        "{hits:?}"
    );
    store.drop_collection().await.expect("drop");
}

/// MOD-112 M3 D10: `Indexer::sync` writes the demo's notes and an item run's events into Qdrant,
/// and a search finds each by its own words, with what it says about its row; a decisions
/// search finds neither.
#[tokio::test]
async fn a_note_and_a_transcript_event_are_found_after_a_sync() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let event = htui_core::model::SessionEvent {
        run_step_id: ids::STEP_PLAN,
        seq: 8,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "Quokka telemetry reconciled under the lease." }),
        raw: None,
        at: chrono::Utc::now(),
    };
    read.append_events(htui_core::store::StepFence::Unleased, &[event])
        .await
        .expect("append");
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");

    let wide = |text: &str| SearchQuery {
        limit: 20,
        ..query(text)
    };
    let hits = store
        .search(&wide("Snapshot sizes fixed"))
        .await
        .expect("search");
    assert!(
        hits.iter().any(|h| h.point_type == PointType::Note
            && h.owner == Owner::Note(ids::NOTE_2)
            && h.about
                == Some(HitAbout::Note {
                    item: ids::HTUI_FEAT_1,
                    by_step: None,
                })),
        "{hits:?}"
    );
    let hits = store
        .search(&wide("Quokka telemetry"))
        .await
        .expect("search");
    assert!(
        hits.iter().any(|h| h.point_type == PointType::Transcript
            && h.owner == Owner::Step(ids::STEP_PLAN)
            && matches!(
                &h.about,
                Some(HitAbout::Transcript { step, seq: 8, .. }) if *step == ids::STEP_PLAN
            )),
        "{hits:?}"
    );

    for text in ["Snapshot sizes fixed", "Quokka telemetry"] {
        let decisions = SearchQuery {
            resolutions: vec![
                Resolution::Done,
                Resolution::Concluded,
                Resolution::Rejected,
            ],
            ..wide(text)
        };
        let hits = store.search(&decisions).await.expect("search");
        assert!(
            hits.iter()
                .all(|h| !matches!(h.owner, Owner::Note(_) | Owner::Step(_))),
            "{hits:?}"
        );
    }
    store.drop_collection().await.expect("drop");
}

/// A plain active entry of the platform's `htui` project, for the near-duplicate checks.
async fn plain_memory_entry(
    read: &MemStore,
    subject: &str,
    body: &str,
) -> htui_core::model::MemoryEntry {
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    read.create_memory_entry(
        ids::PROJECT_HTUI,
        NewMemoryEntry {
            id: MemoryEntryId::new(),
            kind: MemoryKind::Fact,
            subject: MemorySubject::new(subject, &scrubber).expect("a plain subject"),
            body: MemoryBody::new(body, &scrubber).expect("a plain body"),
            created_by: ids::USER,
            box_id: None,
        },
    )
    .await
    .expect("create")
}

/// MOD-167 M2 T4: after `Indexer::sync`, each of three entries has a check made with the store's
/// embedder in the workspace's collection. Of two near-identical entries each lists the other
/// first, with a cosine in (0.5, 1.0001] above the unrelated entry's.
#[tokio::test]
async fn memory_neighbour_checks_are_recorded_after_a_sync() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let twin = plain_memory_entry(
        &read,
        "Quokka cache",
        "Clear the quokka cache when the sqlx data goes stale.",
    )
    .await;
    let other = plain_memory_entry(
        &read,
        "Quokka cache reset",
        "Clear the quokka cache when the sqlx data turns stale.",
    )
    .await;
    let unrelated = plain_memory_entry(
        &read,
        "Release notes",
        "Release notes are drafted on Friday afternoon by the docs rota.",
    )
    .await;
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");

    let identity = serde_json::to_value(HashEmbedder::new(DENSE_DIM).identity()).expect("json");
    let all = [twin.id, other.id, unrelated.id];
    let checks = read
        .memory_neighbour_checks(
            &IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM),
            &identity,
            &all,
        )
        .await
        .expect("checks");
    assert_eq!(
        checks,
        std::collections::BTreeSet::from([
            (twin.id, twin.version),
            (other.id, other.version),
            (unrelated.id, unrelated.version),
        ])
    );
    for (entry, near) in [(&twin, &other), (&other, &twin)] {
        let rows = read
            .memory_neighbours(entry.id)
            .await
            .expect("neighbours")
            .expect("a checked entry");
        let first = rows.first().expect("a neighbour");
        assert_eq!(first.entry, near.id, "{rows:?}");
        assert!(
            first.cosine > 0.5 && first.cosine <= 1.0001,
            "the cosine of near-identical entries: {rows:?}"
        );
        let far = rows
            .iter()
            .find(|row| row.entry == unrelated.id)
            .unwrap_or_else(|| panic!("the unrelated entry is listed too: {rows:?}"));
        assert!(far.cosine < first.cosine, "{rows:?}");
    }
    store.drop_collection().await.expect("drop");
}

/// MOD-167 M1 T3: `Indexer::sync` writes an active memory entry into Qdrant, a `Memory`-typed
/// search finds it with the entry as its `about`, a decisions search does not, and after a retire
/// and a sync it is gone. F1 R1: the stored payload carries the entry's source and trust, and a
/// person marking it trusted moves `trust` at the next sync.
#[tokio::test]
async fn an_active_memory_entry_is_found_and_leaves_with_its_retire() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let read = MemStore::demo();
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    let entry = read
        .create_memory_entry(
            ids::PROJECT_HTUI,
            NewMemoryEntry {
                id: MemoryEntryId::new(),
                kind: MemoryKind::Gotcha,
                subject: MemorySubject::new("Quokka cache", &scrubber).expect("a plain subject"),
                body: MemoryBody::new(
                    "Clear the quokka cache when the sqlx data goes stale.",
                    &scrubber,
                )
                .expect("a plain body"),
                created_by: ids::USER,
                box_id: None,
            },
        )
        .await
        .expect("create");
    Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");

    let memory = SearchQuery {
        types: vec![PointType::Memory],
        ..query("quokka cache")
    };
    let hits = store.search(&memory).await.expect("search");
    let hit = hits
        .iter()
        .find(|h| h.owner == Owner::Memory(entry.id))
        .unwrap_or_else(|| panic!("the entry is found: {hits:?}"));
    assert_eq!(hit.point_type, PointType::Memory);
    assert_eq!(
        hit.about,
        Some(HitAbout::Memory {
            kind: MemoryKind::Gotcha,
            scope: MemoryScope::Project,
            source: MemorySource::Person,
            trust: "person-written".to_owned(),
            subject: entry.subject.clone(),
            body: entry.body.clone(),
        })
    );
    let decisions = SearchQuery {
        resolutions: vec![
            Resolution::Done,
            Resolution::Concluded,
            Resolution::Rejected,
        ],
        ..query("quokka cache")
    };
    let hits = store.search(&decisions).await.expect("search");
    assert!(
        hits.iter().all(|h| !matches!(h.owner, Owner::Memory(_))),
        "a decisions search leaves memory out: {hits:?}"
    );

    // A trust change moves the entry's version, so the next sync rebuilds the point under the new
    // mark: the stored payload, not a cached hit, answers `person-trusted`.
    let MemoryUpdate::Updated(head) = read
        .set_memory_trusted(entry.id, entry.version, true, ids::USER, None)
        .await
        .expect("the entry is live")
    else {
        panic!("the version is the entry's");
    };
    let report = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    assert_eq!(report.points_upserted, 1, "{report:?}");
    let hits = store.search(&memory).await.expect("search");
    let hit = hits
        .iter()
        .find(|h| h.owner == Owner::Memory(entry.id))
        .unwrap_or_else(|| panic!("the entry is found: {hits:?}"));
    assert!(
        matches!(
            &hit.about,
            Some(HitAbout::Memory { source: MemorySource::Person, trust, .. })
                if trust == "person-trusted"
        ),
        "{hit:?}"
    );

    read.retire_memory_entry(entry.id, head.version, ids::USER, None)
        .await
        .expect("the entry is live");
    let report = Indexer::sync(&read, &scope(), &store, &Unguarded)
        .await
        .expect("sync");
    assert_eq!(report.points_deleted, 1, "{report:?}");
    let hits = store.search(&memory).await.expect("search");
    assert!(
        hits.iter().all(|h| h.owner != Owner::Memory(entry.id)),
        "{hits:?}"
    );
    store.drop_collection().await.expect("drop");
}

/// Cosine of two vectors, to check a score against what the embedder made.
fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (norm(a) * norm(b))
}

/// MOD-167 M2 T3 S5: `memory_neighbours` ranks the entry's own point's neighbours by Qdrant's raw
/// cosine, not the hybrid search's fused rank, and leaves out the entry itself, an item point
/// with the entry's very text, and another project's memory point.
#[tokio::test]
async fn memory_neighbours_rank_by_raw_cosine_and_leave_out_the_entry() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let at = chrono::DateTime::parse_from_rfc3339("2026-11-27T10:00:00Z")
        .expect("timestamp")
        .with_timezone(&chrono::Utc);
    let text_a = "Clear the quokka cache when the sqlx data goes stale.";
    let text_b = "Clear the quokka cache whenever the sqlx data goes stale.";
    let text_c = "The release notes for the autumn cycle live in the wiki.";
    let (a, b, c, d) = (
        MemoryEntryId::new(),
        MemoryEntryId::new(),
        MemoryEntryId::new(),
        MemoryEntryId::new(),
    );
    let memory = |id: MemoryEntryId, project, text: &str| ConceptPoint {
        subject: Subject::Memory {
            id,
            kind: MemoryKind::Gotcha,
            scope: MemoryScope::Project,
            version: 1,
            source: MemorySource::Person,
            trusted: false,
            subject: "subject".into(),
            body: text.into(),
        },
        key: "htui".into(),
        project_id: project,
        updated_at: at,
        document: None,
        text: text.into(),
    };
    let item = ConceptPoint {
        subject: Subject::Item {
            id: ItemId(uuid::Uuid::now_v7()),
            kind_id: ItemKindId(uuid::Uuid::now_v7()),
            status: Status::Open,
            resolution: None,
        },
        key: "MOD-1".into(),
        project_id: ids::PROJECT_HTUI,
        updated_at: at,
        document: None,
        text: text_a.into(),
    };
    store
        .upsert(vec![
            memory(a, ids::PROJECT_HTUI, text_a),
            memory(b, ids::PROJECT_HTUI, text_b),
            memory(c, ids::PROJECT_HTUI, text_c),
            memory(d, ids::PROJECT_AGY, text_a),
            item,
        ])
        .await
        .expect("upsert");

    let found = store
        .memory_neighbours(a, &[ids::PROJECT_HTUI], 5)
        .await
        .expect("neighbours")
        .expect("the entry has a point");
    let order: Vec<_> = found.iter().map(|n| n.entry).collect();
    assert_eq!(
        order,
        [b, c],
        "B before C, never A, the item or D: {found:?}"
    );
    assert!(found.iter().all(|n| n.project_id == ids::PROJECT_HTUI));
    let embedder = HashEmbedder::new(DENSE_DIM);
    let vectors = embedder
        .embed(vec![text_a.into(), text_b.into(), text_c.into()])
        .await
        .expect("embed");
    for (hit, other) in found.iter().zip(&vectors[1..]) {
        let want = cosine(&vectors[0], other);
        assert!(
            (hit.cosine - want).abs() < 1e-4,
            "raw cosine {want}, not a fused rank: {found:?}"
        );
    }
    assert!(found[0].cosine > found[1].cosine, "{found:?}");

    // The agy project's point comes in when its project is asked for, and `limit` cuts.
    let both = store
        .memory_neighbours(a, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], 5)
        .await
        .expect("neighbours")
        .expect("the entry has a point");
    assert!(both.iter().any(|n| n.entry == d), "{both:?}");
    assert!(both.iter().all(|n| n.entry != a), "{both:?}");
    let one = store
        .memory_neighbours(a, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], 1)
        .await
        .expect("neighbours")
        .expect("the entry has a point");
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(
        store
            .memory_neighbours(a, &[], 5)
            .await
            .expect("neighbours"),
        Some(Vec::new())
    );
    assert_eq!(
        store
            .memory_neighbours(a, &[ids::PROJECT_HTUI], 0)
            .await
            .expect("neighbours"),
        Some(Vec::new())
    );
    store.drop_collection().await.expect("drop");
}

/// MOD-167 M2 T3 S7: the store answers the identity of the embedder it indexes with, the value a
/// neighbour check is recorded under.
#[tokio::test]
async fn memory_neighbours_embedder_is_the_stores_embedder_identity() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    assert_eq!(store.embedder(), HashEmbedder::new(DENSE_DIM).identity());
    store.drop_collection().await.expect("drop");
}

/// MOD-167 M2 F1 L1, L2: Qdrant refuses a by-id query for a point it does not hold with gRPC
/// `NOT_FOUND`, and the store maps that one status to `Ok(None)`, "no point for this entry", as
/// `MemVectorStore` does, so the indexer skips the entry (and asks again at the next pass) instead
/// of failing the pass or recording "nothing near".
#[tokio::test]
async fn memory_neighbours_of_an_entry_with_no_point_answer_none() {
    let Some((_turn, store)) = throwaway().await else {
        return;
    };
    let answer = store
        .memory_neighbours(MemoryEntryId::new(), &[ids::PROJECT_HTUI], 5)
        .await
        .expect("a missing point is an answer, not an error");
    assert_eq!(answer, None);
    store.drop_collection().await.expect("drop");
}
