//! The `qdrant` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-160 D2: a search asks Qdrant before the model, so a Qdrant that is down costs no
/// 133 MB download and caches nothing.
#[tokio::test]
async fn a_search_against_an_unreachable_qdrant_loads_no_model() {
    let loads = Arc::new(AtomicUsize::new(0));
    let index = QdrantIndex::with_loader(counting(&loads)).with_source(Arc::new(source(
        Some("http://127.0.0.1:1"),
        None,
        no_key,
    )));

    let why = index
        .search(SearchIn::Workspaces(vec![WorkspaceId::new()]), any_query())
        .await
        .expect_err("nothing listens on port 1");
    assert!(why.starts_with("cannot reach Qdrant"), "{why}");
    assert_eq!(loads.load(Ordering::SeqCst), 0, "no model was loaded");
    assert!(nothing_cached(&index), "nothing is cached");
}

/// `HTUI_TEST_QDRANT_URL` (never `HTUI_QDRANT_*`, blueprint P-13) and this case's turn at it
/// (TOOL-16: the live cases of one binary run one at a time), or the skip line.
async fn test_qdrant() -> Option<(htui_store::testkit::QdrantTurn, String)> {
    let Ok(url) = std::env::var("HTUI_TEST_QDRANT_URL") else {
        eprintln!("skipped: HTUI_TEST_QDRANT_URL not set");
        return None;
    };
    Some((htui_store::testkit::qdrant_turn().await, url))
}

/// A collection name no other test uses.
fn fresh_collection() -> String {
    format!("htui_test_{}", Uuid::now_v7().simple())
}

/// MOD-160 D2 (live): a TUI search of a collection that does not exist answers no hits, creates
/// nothing and loads no model.
#[tokio::test]
async fn live_qdrant_a_tui_search_against_an_empty_qdrant_creates_no_collection_and_loads_nothing()
{
    let Some((_turn, url)) = test_qdrant().await else {
        return;
    };
    let fresh = fresh_collection();
    let loads = Arc::new(AtomicUsize::new(0));
    let index = QdrantIndex::with_loader(counting(&loads)).with_source(Arc::new(source(
        Some(&url),
        None,
        no_key,
    )));

    // The per-collection read itself: the global collection a full search adds may exist in
    // a shared test Qdrant, and would load the model.
    let hits = index
        .search_collections(
            &settings(&url, None),
            std::slice::from_ref(&fresh),
            &any_query(),
        )
        .await
        .expect("an empty index is not a failure");
    assert_eq!(hits, Searched::default());
    let found = ExistingCollection::find_in(&settings(&url, None), &fresh)
        .await
        .expect("Qdrant answers");
    assert!(found.is_none(), "the search created the collection");
    assert_eq!(loads.load(Ordering::SeqCst), 0, "no model was loaded");
    assert!(nothing_cached(&index), "nothing is cached");
}

/// MOD-160 D3 (live): a collection another embedder wrote is refused before the model loads.
#[tokio::test]
async fn live_qdrant_a_tui_search_of_another_embedders_collection_is_refused_before_the_model() {
    let Some((_turn, url)) = test_qdrant().await else {
        return;
    };
    // A fresh workspace's collection, searched before the global one.
    let workspace = WorkspaceId::new();
    let fresh = IndexedCollection::Workspace(workspace).name();
    let created = htui_store::testkit::qdrant_connect_to(
        &settings(&url, None),
        htui_store::embed::HashEmbedder::new(DENSE_DIM),
        &fresh,
    )
    .await
    .expect("Qdrant answers");
    let loads = Arc::new(AtomicUsize::new(0));
    let index = QdrantIndex::with_loader(counting(&loads)).with_source(Arc::new(source(
        Some(&url),
        None,
        no_key,
    )));

    let searched = index
        .search(SearchIn::Workspaces(vec![workspace]), any_query())
        .await;
    created.drop_collection().await.expect("drop");
    let why = searched.expect_err("another embedder's collection");
    assert!(why.contains(vector::EMBEDDER_MISMATCH), "{why}");
    assert_eq!(loads.load(Ordering::SeqCst), 0, "no model was loaded");
}

/// MOD-160 D9: every warning state, the info line, and what says nothing.
#[test]
fn qdrant_check_names_each_state() {
    let keyless = settings("http://qdrant:6334", None);
    let keyed = settings("http://qdrant:6334", Some("key"));
    let unusable = Unresolved::Unusable("the `qdrant_url` setting is not a usable URL".into());
    let read = Unresolved::Read(StoreError::Unreachable("refused".into()));
    let key = Unresolved::Key(QdrantKeyError::Keyring("no Secret Service".into()));
    let check = QdrantCheck::of;

    assert_eq!(
        check(Err(&Unresolved::NoUrl), None),
        Some(QdrantCheck::NotConfigured(
            concepts::NO_QDRANT_URL.to_owned()
        ))
    );
    assert_eq!(
        check(Err(&unusable), None),
        Some(QdrantCheck::NotConfigured(unusable.sentence()))
    );
    assert_eq!(
        check(Err(&Unresolved::Offline), None),
        None,
        "nothing probed"
    );
    // R1 (review gate): the row or this box's keyring unreadable never contacted Qdrant, so it
    // is never said to be unreachable.
    for why in [&read, &key] {
        let unreadable = check(Err(why), None).expect("a warning");
        assert_eq!(unreadable, QdrantCheck::Unreadable(why.sentence()));
        assert!(
            !unreadable
                .state()
                .unwrap_or_default()
                .contains("unreachable"),
            "{unreadable:?}"
        );
    }

    for probe in [Probe::Ready, Probe::NoCollection] {
        assert_eq!(
            check(Ok(&keyless), Some(&probe)),
            Some(QdrantCheck::Keyless)
        );
        assert_eq!(check(Ok(&keyed), Some(&probe)), Some(QdrantCheck::Ready));
    }
    for probe in [
        Probe::Unreachable("cannot reach".into()),
        Probe::Mismatch("qdrant: embedder mismatch: other".into()),
    ] {
        let (Probe::Unreachable(sentence) | Probe::Mismatch(sentence)) = &probe else {
            unreachable!()
        };
        for settings in [&keyless, &keyed] {
            assert_eq!(
                check(Ok(settings), Some(&probe)),
                Some(QdrantCheck::Unavailable(sentence.clone()))
            );
        }
    }
    let refused = Probe::Refused("qdrant: access refused".into());
    assert_eq!(
        check(Ok(&keyed), Some(&refused)),
        Some(QdrantCheck::KeyRefused("qdrant: access refused".into()))
    );
    assert_eq!(
        check(Ok(&keyless), Some(&refused)),
        Some(QdrantCheck::NoKey("qdrant: access refused".into()))
    );
    assert_eq!(check(Ok(&keyed), None), None, "nothing probed");

    let cases = [
        (
            QdrantCheck::NotConfigured("why".into()),
            "no Qdrant is configured",
        ),
        (
            QdrantCheck::Unavailable("why".into()),
            "Qdrant is unreachable or refuses the collection",
        ),
        (
            QdrantCheck::Unreadable("why".into()),
            "this box cannot read the Qdrant settings",
        ),
        (
            QdrantCheck::KeyRefused("why".into()),
            "the Qdrant refused this box's API key",
        ),
        (
            QdrantCheck::NoKey("why".into()),
            "this box lacks the Qdrant API key",
        ),
    ];
    for (check, state) in cases {
        assert_eq!(check.state(), Some(state), "{check:?}");
        assert_eq!(check.warning(), Some(format!("{state}: why")), "{check:?}");
        assert_eq!(check.info(), None, "{check:?}");
    }
    assert_eq!(
        QdrantCheck::Keyless.info(),
        Some("this Qdrant answers without an API key")
    );
    for quiet in [QdrantCheck::Keyless, QdrantCheck::Ready] {
        assert_eq!(quiet.state(), None, "{quiet:?}");
        assert_eq!(quiet.warning(), None, "{quiet:?}");
    }
    assert_eq!(QdrantCheck::Ready.info(), None);
}

/// MOD-160 D9: a check of a Qdrant that is down says so, and never says the key.
#[tokio::test]
async fn a_check_never_says_the_key() {
    let source = source(Some("http://127.0.0.1:1"), Some("KEY-SENTINEL"), no_key);
    let check = check_qdrant(&source, &IndexedCollection::Global.name())
        .await
        .expect("settings resolve, so Qdrant is probed");
    assert!(matches!(check, QdrantCheck::Unavailable(_)), "{check:?}");
    let said = [
        format!("{check:?}"),
        check.warning().unwrap_or_default(),
        check.state().unwrap_or_default().to_owned(),
    ];
    for line in said {
        assert!(!line.contains("KEY-SENTINEL"), "{line}");
    }
    assert!(
        check_qdrant(&source_offline(), &IndexedCollection::Global.name())
            .await
            .is_none(),
        "offline: nothing probed"
    );
}

/// No override, nothing published: offline.
fn source_offline() -> QdrantSource {
    source(None, None, no_key)
}

/// MOD-11 T7, H-26: the TUI's concepts runtime and the MCP adapter search one index, so the
/// process loads one embedding model.
#[test]
fn the_production_runtime_searches_the_process_wide_index() {
    let address = |index: &Arc<dyn ConceptIndex>| Arc::as_ptr(index).cast::<()>();
    let shared = shared_index();
    assert_eq!(address(&shared), address(&shared_index()));
    assert_eq!(
        Arc::as_ptr(&shared_qdrant()).cast::<()>(),
        address(&shared),
        "the worker's index job takes its model from the same index"
    );
    assert_eq!(
        address(&ConceptsRuntime::production().index),
        address(&shared)
    );
}
