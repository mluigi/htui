//! The `offers` topic of `tests`.
#![cfg(test)]

use super::*;

/// A `qdrant_url` row that counts its reads, waits `delay` (paused clock) before each answer,
/// and answers a stored URL while `present`, else no row.
struct CountingRow {
    /// The row behind it, set to a usable URL.
    store: MemStore,
    /// Whether the row is there.
    present: AtomicBool,
    /// How many reads began.
    reads: AtomicUsize,
    /// How long each read waits.
    delay: Duration,
}

impl CountingRow {
    async fn new(present: bool, delay: Duration) -> Arc<Self> {
        let store = MemStore::new();
        set_row(&store, "http://row:6334").await;
        Arc::new(Self {
            store,
            present: AtomicBool::new(present),
            reads: AtomicUsize::new(0),
            delay,
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn set_present(&self, present: bool) {
        self.present.store(present, Ordering::SeqCst);
    }
}

impl UrlRow for CountingRow {
    fn qdrant_url(&self) -> BoxFuture<'_, Result<Option<StoredQdrantUrl>, StoreError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            if self.present.load(Ordering::SeqCst) {
                UrlRow::qdrant_url(&self.store).await
            } else {
                Ok(None)
            }
        })
    }
}

/// Lets every spawned read that is due finish (a paused clock advances on its own).
async fn settle_reads() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

/// The flag as last recorded, without starting a read.
fn known(source: &QdrantSource) -> Option<bool> {
    source
        .configured
        .known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .map(|(offered, _)| offered)
}

/// A current-thread runtime on a paused clock: what is published before `block_on` is
/// published with no runtime, so it starts no read.
fn paused_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime")
}

/// MOD-160 D5: unknown is "not offered", and asks once however often it is asked.
#[test]
fn an_unknown_offer_is_false_and_starts_one_read() {
    let runtime = paused_runtime();
    let row = runtime.block_on(CountingRow::new(true, Duration::from_secs(1)));
    let source = source(None, None, no_key);
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    assert_eq!(known(&source), None, "no runtime, no read");
    runtime.block_on(async {
        for _ in 0..3 {
            assert!(!source.offered(), "unknown is not offered");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(row.reads(), 1, "one read for every unknown answer");
        assert!(source.offered(), "the row resolves");
        assert_eq!(row.reads(), 1, "a fresh answer starts nothing");
    });
}

/// MOD-160 D5: a publish starts the read, so the first session after it knows.
#[tokio::test(start_paused = true)]
async fn a_url_row_is_offered_after_the_read() {
    let source = source(None, None, no_key);
    let row = CountingRow::new(true, Duration::ZERO).await;
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    settle_reads().await;
    assert_eq!(known(&source), Some(true));
    assert!(source.offered());
    assert_eq!(row.reads(), 1);
}

/// MOD-160 D5: offline and no row are not offered; a `None` publish needs no read.
#[tokio::test(start_paused = true)]
async fn no_url_and_offline_are_not_offered() {
    let source = source(None, None, no_key);
    source.publish(None);
    assert_eq!(
        known(&source),
        Some(false),
        "recorded at once, with no task"
    );
    assert!(!source.offered());

    let row = CountingRow::new(false, Duration::ZERO).await;
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    settle_reads().await;
    for _ in 0..3 {
        assert!(!source.offered(), "no row is not offered");
    }
    settle_reads().await;
    assert_eq!(row.reads(), 1, "the publish's read, and no other");
}

/// MOD-160 D5: `HTUI_QDRANT_URL` wins over every row, so its verdict is known at once.
#[tokio::test(start_paused = true)]
async fn an_override_is_known_without_a_read() {
    let usable = source(Some("http://env:6334"), None, no_key);
    assert_eq!(known(&usable), Some(true), "known before any read");
    assert!(usable.offered());
    let row = CountingRow::new(false, Duration::ZERO).await;
    usable.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    settle_reads().await;
    assert!(usable.offered(), "the row is never read over the override");
    assert_eq!(row.reads(), 0);

    let unusable = source(Some("http://u:SENTINEL@env:6334"), None, no_key);
    assert_eq!(known(&unusable), Some(false));
    unusable.publish(None);
    assert!(
        !unusable.offered(),
        "offline changes nothing for an override"
    );
}

/// MOD-160 D5: an answer older than 30 s is still answered, and read again once, however many
/// sessions open meanwhile.
#[tokio::test(start_paused = true)]
async fn a_stale_answer_is_used_and_read_again_once() {
    let source = source(None, None, no_key);
    let row = CountingRow::new(true, Duration::from_secs(1)).await;
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(source.offered());
    assert_eq!(row.reads(), 1);

    row.set_present(false);
    tokio::time::sleep(OFFER_STALE_AFTER + Duration::from_secs(1)).await;
    for _ in 0..5 {
        assert!(source.offered(), "the old answer, while the read runs");
        tokio::task::yield_now().await;
    }
    assert_eq!(row.reads(), 2, "one re-read");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!source.offered(), "the re-read's answer");
    assert_eq!(row.reads(), 2, "a fresh answer starts nothing");
}

/// MOD-160 D5: a slow read of the old store lands after the new store's answer, and is dropped.
#[tokio::test(start_paused = true)]
async fn a_read_of_the_old_store_never_overwrites_the_new_one() {
    let source = source(None, None, no_key);
    let old = CountingRow::new(true, Duration::from_secs(5)).await;
    let new = CountingRow::new(false, Duration::ZERO).await;
    source.publish(Some(Arc::clone(&old) as Arc<dyn UrlRow>));
    tokio::task::yield_now().await;
    source.publish(Some(Arc::clone(&new) as Arc<dyn UrlRow>));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!((old.reads(), new.reads()), (1, 1));
    assert_eq!(known(&source), Some(false), "the new store's answer stands");
}

/// MOD-160 D5: an in-process URL write or clear re-reads at once.
#[tokio::test(start_paused = true)]
async fn a_reread_after_a_write_picks_up_a_cleared_row() {
    let source = source(None, None, no_key);
    let row = CountingRow::new(true, Duration::ZERO).await;
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    settle_reads().await;
    assert!(source.offered());

    row.set_present(false);
    source.reread();
    settle_reads().await;
    assert_eq!(row.reads(), 2);
    assert!(!source.offered(), "the cleared row");
}

/// MOD-160 D5: every settings resolution records the flag, a search's included, before the
/// key and whatever Qdrant answers.
#[test]
fn a_search_records_the_offer() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let row = runtime.block_on(async {
        let row = CountingRow::new(true, Duration::ZERO).await;
        set_row(&row.store, "http://127.0.0.1:1").await;
        row
    });
    fn broken() -> htui_core::store::Result<Option<String>> {
        Err(StoreError::Backend("no Secret Service".into()))
    }
    let source = Arc::new(source(None, None, no_key));
    source.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    let index = QdrantIndex::with_loader(|| Box::pin(std::future::pending()))
        .with_source(Arc::clone(&source));
    runtime.block_on(async {
        let why = index
            .search(SearchIn::Workspaces(vec![WorkspaceId::new()]), any_query())
            .await
            .expect_err("port 1");
        assert!(why.starts_with("cannot reach Qdrant"), "{why}");
    });
    assert_eq!(known(&source), Some(true), "recorded by the search itself");
    assert_eq!(row.reads(), 1);

    // A URL that resolves is configured even when the key cannot be read.
    let keyless = Arc::new(
        QdrantSource::new(QdrantEnv::default(), KeySource::Interactive).with_keyring(broken),
    );
    keyless.publish(Some(Arc::clone(&row) as Arc<dyn UrlRow>));
    runtime.block_on(async {
        assert!(keyless.settings().await.is_err(), "the key cannot be read");
    });
    assert_eq!(known(&keyless), Some(true));
}

/// MOD-160 D5: the runtime hands a URL write to its index.
#[test]
fn the_runtime_forwards_a_url_change() {
    let index = Arc::new(Recording::default());
    let runtime = ConceptsRuntime::new(index.clone());
    runtime.url_changed();
    runtime.url_changed();
    assert_eq!(index.1.load(Ordering::SeqCst), 2);
}

/// MOD-160 D5: the production index answers the offer from its source.
#[tokio::test(start_paused = true)]
async fn the_qdrant_index_offers_from_its_source() {
    let index = QdrantIndex::with_loader(|| Box::pin(std::future::pending()))
        .with_source(Arc::new(source(None, None, no_key)));
    ConceptIndex::publish(&index, None);
    assert!(!ConceptIndex::offered(&index));
    let index = QdrantIndex::with_loader(|| Box::pin(std::future::pending()))
        .with_source(Arc::new(source(Some("http://env:6334"), None, no_key)));
    assert!(ConceptIndex::offered(&index));
    assert!(
        ConceptIndex::offered(&MemIndex::new()),
        "an index without settings is offered"
    );
}
