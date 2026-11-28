//! The `index_job` module of `tests`.

#![cfg(test)]

use super::super::*;
use chrono::{DateTime, SubsecRound as _, Utc};
use htui_core::clock::Clock;
use htui_core::fixtures::ids;
use htui_core::model::document::GOALS_KIND;
use htui_core::model::{
    ChatRunSpec, DocumentId, EventKind, EventRole, IndexCursor, ItemId, NewItem, NewNote,
    NewOwnerDocument, NoteId, RequirementPatch, SessionEvent, StepId, TIMESTAMPTZ_DIGITS,
    WorkspaceProject,
};
use htui_core::store::{StepFence, WriteStore as _};
use htui_store::vector::{ConceptPoint, IndexedPoint, MemVectorStore, Owner, Subject};
use serde_json::json;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

const MINUTE: Duration = Duration::from_secs(60);
/// The default beat: the run lease's refresh, a third of its 120 s TTL.
const BEAT: Duration = Duration::from_secs(40);

const PLATFORM: IndexedCollection = IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM);
const GRAPHICS: IndexedCollection = IndexedCollection::Workspace(ids::WORKSPACE_GRAPHICS);

/// Every collection of the demo, in name order.
fn every_collection() -> Vec<IndexedCollection> {
    let mut every = vec![PLATFORM, GRAPHICS, IndexedCollection::Global];
    every.sort_by_key(IndexedCollection::name);
    every
}

/// Wall time that moves with tokio's paused clock, so leases lapse when a test advances.
#[derive(Debug)]
struct TokioClock {
    base: DateTime<Utc>,
    start: tokio::time::Instant,
}

impl Clock for TokioClock {
    fn now(&self) -> DateTime<Utc> {
        let elapsed = TimeDelta::from_std(self.start.elapsed()).expect("a test is short");
        (self.base + elapsed).trunc_subsecs(TIMESTAMPTZ_DIGITS)
    }
}

/// The demo, its clock tokio's.
fn demo() -> MemStore {
    MemStore::demo().with_clock(Arc::new(TokioClock {
        base: Utc::now(),
        start: tokio::time::Instant::now(),
    }))
}

/// Hands `collection`'s lease from `from` to `to` (both on the demo's box) the first time
/// the store it is armed on is read: another box taking it over in the middle of a sync.
struct Takeover {
    leases: MemStore,
    collection: IndexedCollection,
    from: Uuid,
    to: Uuid,
}

/// `MemVectorStore`, counting the syncs that reach it (one `indexed` read of the htui
/// project per whole sync of Platform's collection) and every `indexed` read, failing the
/// first `fail` upserts, and running an armed [`Takeover`] at its next read.
#[derive(Default)]
struct Counting {
    inner: MemVectorStore,
    syncs: AtomicUsize,
    reads: AtomicUsize,
    /// `indexed` reads of the agy project: a full sync of Platform reads every project,
    /// an incremental pass (MOD-159 M2) only a changed one, and no test changes agy.
    agy: AtomicUsize,
    fail: AtomicUsize,
    /// The points written by upserts that succeeded (MOD-112 M3 D11).
    upserted: AtomicUsize,
    takeover: Mutex<Option<Takeover>>,
    /// How long its next read of the htui project sleeps (a sync longer than the TTL).
    pause: Mutex<Option<Duration>>,
}

impl Counting {
    fn syncs(&self) -> usize {
        self.syncs.load(Ordering::SeqCst)
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The full syncs of Platform's collection that reached this store (see `agy`).
    fn full_syncs(&self) -> usize {
        self.agy.load(Ordering::SeqCst)
    }
}

impl VectorStore for Counting {
    async fn upsert(&self, points: Vec<ConceptPoint>) -> Result<(), StoreError> {
        let failing = self
            .fail
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if failing {
            return Err(StoreError::Backend(
                "qdrant: upsert: planted failure".into(),
            ));
        }
        self.upserted.fetch_add(points.len(), Ordering::SeqCst);
        self.inner.upsert(points).await
    }

    async fn delete(&self, ids: Vec<Uuid>) -> Result<(), StoreError> {
        self.inner.delete(ids).await
    }

    async fn indexed(&self, project: ProjectId) -> Result<Vec<IndexedPoint>, StoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if project == ids::PROJECT_AGY {
            self.agy.fetch_add(1, Ordering::SeqCst);
        }
        if project == ids::PROJECT_HTUI {
            self.syncs.fetch_add(1, Ordering::SeqCst);
            let pause = self.pause.lock().expect("not poisoned").take();
            if let Some(pause) = pause {
                tokio::time::sleep(pause).await;
            }
        }
        let armed = self.takeover.lock().expect("not poisoned").take();
        if let Some(t) = armed {
            let lapsed = t
                .leases
                .renew_indexer_lease(&t.collection, t.from, TimeDelta::zero())
                .await
                .expect("the memory store never fails");
            assert!(lapsed, "the victim held it");
            let taken = t
                .leases
                .take_indexer_lease(&t.collection, ids::BOX, t.to, TimeDelta::seconds(120))
                .await
                .expect("the memory store never fails");
            assert_eq!(taken, LeaseTake::Taken);
        }
        self.inner.indexed(project).await
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<Hit>, StoreError> {
        self.inner.search(query).await
    }

    fn embedder(&self) -> htui_store::embed::EmbedderIdentity {
        self.inner.embedder()
    }

    async fn memory_neighbours(
        &self,
        entry: htui_core::model::MemoryEntryId,
        projects: &[ProjectId],
        limit: u64,
    ) -> Result<Option<Vec<vector::Neighbour>>, StoreError> {
        self.inner.memory_neighbours(entry, projects, limit).await
    }
}

/// The job's index: one [`Counting`] per collection, every open recorded with its URL,
/// the first `fail_opens` opens failing, every `forget` recorded (`true` for a store whose
/// sync failed, `false` for "drop every connection"), and the legacy drops counted.
#[derive(Default)]
struct Fakes {
    stores: Mutex<HashMap<IndexedCollection, Arc<Counting>>>,
    opens: Mutex<Vec<(String, IndexedCollection)>>,
    fail_opens: AtomicUsize,
    fail_upserts: usize,
    forgotten: Mutex<Vec<bool>>,
    synced: AtomicUsize,
    legacy: AtomicUsize,
}

impl Fakes {
    /// Fakes whose stores each fail their first upsert.
    fn syncing_badly_once() -> Self {
        Self {
            fail_upserts: 1,
            ..Self::default()
        }
    }

    fn store(&self, collection: IndexedCollection) -> Arc<Counting> {
        let mut stores = self.stores.lock().expect("not poisoned");
        Arc::clone(stores.entry(collection).or_insert_with(|| {
            Arc::new(Counting {
                fail: AtomicUsize::new(self.fail_upserts),
                ..Counting::default()
            })
        }))
    }

    /// The collections opened, in order, repeats kept.
    fn opened(&self) -> Vec<IndexedCollection> {
        let opens = self.opens.lock().expect("not poisoned");
        opens.iter().map(|(_, collection)| *collection).collect()
    }

    /// The collections opened at least once, in name order.
    fn opened_once(&self) -> Vec<IndexedCollection> {
        let mut opened = self.opened();
        opened.sort_by_key(IndexedCollection::name);
        opened.dedup();
        opened
    }

    fn urls(&self) -> Vec<String> {
        let opens = self.opens.lock().expect("not poisoned");
        opens.iter().map(|(url, _)| url.clone()).collect()
    }

    fn forgotten(&self) -> Vec<bool> {
        self.forgotten.lock().expect("not poisoned").clone()
    }

    fn legacy_drops(&self) -> usize {
        self.legacy.load(Ordering::SeqCst)
    }

    /// How often the job's own connections were dropped (an unreadable key).
    fn synced_forgets(&self) -> usize {
        self.synced.load(Ordering::SeqCst)
    }
}

impl JobIndex for Fakes {
    type Store = Counting;

    async fn open(
        &self,
        settings: QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Arc<Counting>, String> {
        self.opens
            .lock()
            .expect("not poisoned")
            .push((settings.url.to_string(), *collection));
        let failing = self
            .fail_opens
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if failing {
            return Err("cannot reach Qdrant: planted failure".to_owned());
        }
        Ok(self.store(*collection))
    }

    fn forget(&self, store: Option<&Arc<Counting>>) {
        self.forgotten
            .lock()
            .expect("not poisoned")
            .push(store.is_some());
    }

    fn forget_synced(&self) {
        self.synced.fetch_add(1, Ordering::SeqCst);
    }

    async fn drop_legacy(&self, _: &QdrantSettings) -> Result<bool, String> {
        Ok(self.legacy.fetch_add(1, Ordering::SeqCst) == 0)
    }
}

/// A pool that has never connected: the job's start must not need it.
fn unreachable_store() -> PgStore {
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket")
}

/// The job's settings source over `store`, no override, a keyring holding no key.
fn settings_over(store: &MemStore) -> concepts_worker::QdrantSource {
    let source = concepts_worker::QdrantSource::new(QdrantEnv::default(), KeySource::Interactive)
        .with_keyring(|| Ok(None));
    source.publish(Some(Arc::new(store.clone())));
    source
}

/// Sets `store`'s `qdrant_url` row to `text`, over whatever it holds.
async fn set_row(store: &MemStore, text: &str) {
    let token = store
        .qdrant_url()
        .await
        .expect("the memory store never fails")
        .map(|row| row.token);
    store
        .set_qdrant_url(
            &htui_core::qdrant::QdrantUrl::parse(text).expect("a valid URL"),
            token,
        )
        .await
        .expect("the memory store never fails");
}

/// The demo, its URL row set: a store the job indexes from.
async fn indexable() -> MemStore {
    let read = demo();
    set_row(&read, "http://qdrant:6334").await;
    read
}

/// `collection`'s lease as people see it.
async fn lease(read: &MemStore, collection: &IndexedCollection) -> Option<IndexerLease> {
    read.indexer_lease(collection)
        .await
        .expect("the memory store never fails")
}

/// `index_job(read, …)` as `owner`, spawned over `index`.
fn spawn_job(read: &MemStore, index: &Arc<Fakes>, owner: Uuid) -> IndexJob<MemStore> {
    let (store, index) = (read.clone(), Arc::clone(index));
    let task = tokio::spawn(async move {
        let settings = settings_over(&store);
        match index_job(&store, &settings, &*index, owner).await {}
    });
    IndexJob {
        task,
        leases: read.clone(),
        owner,
    }
}

/// D7: two jobs over one store, each with its own token: the first to beat takes every
/// collection and indexes it, the other opens nothing. Once the holder stops, its leases
/// are let go and the other takes every collection over on its next beat.
#[tokio::test(start_paused = true)]
async fn one_of_two_jobs_indexes_each_collection_and_the_other_takes_over_after_a_stop() {
    let read = indexable().await;
    let (first, second) = (Arc::new(Fakes::default()), Arc::new(Fakes::default()));
    let first_job = spawn_job(&read, &first, Uuid::now_v7());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let second_job = spawn_job(&read, &second, Uuid::now_v7());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(first.opened_once(), every_collection());
    assert!(
        !first.store(PLATFORM).inner.points().is_empty(),
        "the holder indexed Platform"
    );
    assert!(
        !first.store(GRAPHICS).inner.points().is_empty(),
        "and Graphics"
    );
    tokio::time::sleep(2 * BEAT).await;
    assert!(second.opened().is_empty(), "the other job opened nothing");
    for collection in every_collection() {
        assert!(
            lease(&read, &collection).await.is_some_and(|l| l.live),
            "{collection} is held"
        );
    }

    first_job.stop(WORKER_RELEASE_WAIT).await;
    for collection in every_collection() {
        assert!(
            !lease(&read, &collection).await.is_some_and(|l| l.live),
            "{collection} was let go at the stop"
        );
    }
    tokio::time::sleep(BEAT).await;
    assert_eq!(
        second.opened_once(),
        every_collection(),
        "the other job took every collection over on its next beat"
    );
    assert!(!second.store(PLATFORM).inner.points().is_empty());
    assert!(!second_job.is_finished(), "it runs until it is stopped");
    second_job.stop(WORKER_RELEASE_WAIT).await;
}

/// D6, D7: a holder whose lease another box takes during its sync deletes nothing (the
/// renewal before the delete batch touches no row), stops holding the collection, and does
/// not sync it again while the other box holds it.
#[tokio::test(start_paused = true)]
async fn a_holder_whose_lease_is_taken_over_mid_sync_deletes_nothing_and_stops_holding() {
    let read = indexable().await;
    let settings = settings_over(&read);
    let index = Fakes::default();
    let (victim, thief) = (Uuid::now_v7(), Uuid::now_v7());
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, victim, &mut state).await;
    assert_eq!(state.held(), every_collection());
    let platform = index.store(PLATFORM);
    // A point of an item that is gone: the next reconcile's delete batch holds it.
    let mut ghost = platform
        .inner
        .points()
        .into_iter()
        .find(|p| matches!(p.subject, Subject::Item { .. }))
        .expect("an item point");
    if let Subject::Item { id, .. } = &mut ghost.subject {
        *id = ItemId::new();
    }
    platform.upsert(vec![ghost]).await.expect("plant the ghost");
    let before = platform.inner.points();
    *platform.takeover.lock().expect("not poisoned") = Some(Takeover {
        leases: read.clone(),
        collection: PLATFORM,
        from: victim,
        to: thief,
    });

    tokio::time::advance(15 * MINUTE).await;
    index_beat(&read, &settings, &index, victim, &mut state).await;
    assert_eq!(platform.inner.points(), before, "nothing was deleted");
    assert!(
        !state.held().contains(&PLATFORM),
        "the victim no longer holds Platform: {:?}",
        state.held()
    );
    assert!(state.held().contains(&GRAPHICS), "{:?}", state.held());
    let syncs = platform.syncs();
    tokio::time::advance(15 * MINUTE).await;
    // The thief's lease lapsed meanwhile (nobody renews it here): renewed, it stays live.
    read.renew_indexer_lease(&PLATFORM, thief, TimeDelta::seconds(120))
        .await
        .expect("the memory store never fails");
    index_beat(&read, &settings, &index, victim, &mut state).await;
    assert_eq!(platform.syncs(), syncs, "no sync under another's lease");
    assert!(!state.held().contains(&PLATFORM));
}

/// D7: no URL takes no lease, opens nothing and loads no model; and settings that stop
/// resolving drop the cached connections (MOD-158 R1, B-L1).
#[tokio::test(start_paused = true)]
async fn a_job_with_no_url_never_takes_a_lease_and_loads_no_model() {
    let read = demo();
    let settings = settings_over(&read);
    let index = Fakes::default();
    let mut state = JobState::default();
    for _ in 0..3 {
        let pause = index_beat(&read, &settings, &index, Uuid::now_v7(), &mut state).await;
        assert_eq!(pause, BEAT, "the beat is the lease refresh");
    }
    assert!(index.opened().is_empty(), "never opened without a URL");
    assert!(state.held().is_empty());
    for collection in every_collection() {
        assert_eq!(lease(&read, &collection).await, None, "{collection}");
    }
    assert_eq!(index.forgotten(), [false, false, false]);
}

/// D7: the lease is renewed every beat, and each collection reconciled at most once per
/// `concepts_sync_minutes` (15 by default, read every beat).
#[tokio::test(start_paused = true)]
async fn the_job_syncs_a_collection_once_per_interval_while_renewing_every_beat() {
    let read = indexable().await;
    let index = Arc::new(Fakes::default());
    let job = spawn_job(&read, &index, Uuid::now_v7());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let platform = index.store(PLATFORM);
    assert_eq!(platform.syncs(), 1, "one sync at start");
    let mut expiry = lease(&read, &PLATFORM).await.and_then(|l| l.expires_at);
    // Beats at 40 s, 80 s, ..., 880 s: each renews, none syncs.
    for beat in 1..=22 {
        tokio::time::sleep(BEAT).await;
        let now = lease(&read, &PLATFORM).await.and_then(|l| l.expires_at);
        assert!(now > expiry, "beat {beat} renewed the lease");
        expiry = now;
        assert_eq!(platform.syncs(), 1, "beat {beat}: not before 15 minutes");
    }
    tokio::time::sleep(BEAT).await;
    assert_eq!(
        platform.syncs(),
        2,
        "the second sync, at the first beat after 15 minutes (920 s)"
    );

    read.set_app_setting(SYNC_MINUTES_KEY, json!(1));
    tokio::time::sleep(2 * BEAT).await;
    assert_eq!(
        platform.syncs(),
        3,
        "the new minute applies from the next beat"
    );
    job.stop(WORKER_RELEASE_WAIT).await;
}

/// D10: the holder of the global collection creates it and drops the legacy collection,
/// once per process; a workspace collection's holder never does.
#[tokio::test(start_paused = true)]
async fn the_global_holder_drops_the_legacy_collection_once() {
    let read = indexable().await;
    read.set_app_setting(SYNC_MINUTES_KEY, json!(1));
    let index = Arc::new(Fakes::default());
    let job = spawn_job(&read, &index, Uuid::now_v7());
    tokio::time::sleep(10 * MINUTE).await;
    let global = index
        .opened()
        .into_iter()
        .filter(|c| *c == IndexedCollection::Global)
        .count();
    assert!(
        global > 1,
        "the global collection is opened every interval: {global}"
    );
    assert_eq!(
        index.legacy_drops(),
        1,
        "the legacy collection is dropped once"
    );
    job.stop(WORKER_RELEASE_WAIT).await;
}

/// MOD-158 R1 (B-L1): a sync that fails forgets the connection it used, so the next
/// reconnects; a sync that succeeds forgets nothing. The failure waits for the interval.
#[tokio::test(start_paused = true)]
async fn a_failed_sync_forgets_its_connection_and_retries_next_interval() {
    let read = indexable().await;
    let settings = settings_over(&read);
    let index = Fakes::syncing_badly_once();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(index.store(PLATFORM).inner.points().is_empty(), "failed");
    assert_eq!(index.forgotten(), [true, true], "each failed sync's store");
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        index.store(PLATFORM).inner.points().is_empty(),
        "no retry before the interval"
    );
    tokio::time::advance(15 * MINUTE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(!index.store(PLATFORM).inner.points().is_empty(), "retried");
    assert_eq!(
        index.forgotten(),
        [true, true],
        "a good sync forgets nothing"
    );
}

/// MOD-158 D7: a URL set while the job runs is used by its next beat, no restart; a
/// changed URL is what the next interval opens.
#[tokio::test(start_paused = true)]
async fn a_url_set_or_changed_after_the_job_starts_is_used_without_a_restart() {
    let read = demo();
    let index = Arc::new(Fakes::default());
    let job = spawn_job(&read, &index, Uuid::now_v7());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(index.opened().is_empty(), "no URL at start");
    set_row(&read, "http://first:6334").await;
    tokio::time::sleep(BEAT).await;
    assert_eq!(index.opened_once(), every_collection());
    assert!(
        index.urls().iter().all(|url| url == "http://first:6334"),
        "{:?}",
        index.urls()
    );
    set_row(&read, "http://second:6334").await;
    // Opened at the 40 s beat, so due again at the 960 s one.
    tokio::time::sleep(15 * MINUTE + BEAT).await;
    assert!(
        index.urls().iter().any(|url| url == "http://second:6334"),
        "{:?}",
        index.urls()
    );
    job.stop(WORKER_RELEASE_WAIT).await;
}

/// MOD-158 D7: a failed open is a log line; the collection is opened again at the next
/// interval.
#[tokio::test(start_paused = true)]
async fn a_failed_open_is_retried_next_interval() {
    let read = indexable().await;
    let settings = settings_over(&read);
    let index = Fakes {
        fail_opens: AtomicUsize::new(3),
        ..Fakes::default()
    };
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(index.opened().len(), 3, "each collection tried once");
    assert_eq!(index.store(PLATFORM).reads(), 0, "nothing synced");
    tokio::time::advance(15 * MINUTE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(index.opened().len(), 6, "opened again");
    assert_eq!(index.store(PLATFORM).syncs(), 1);
}

/// MOD-159 M1 R2: a reconcile longer than the TTL (a first build) does not let the job's
/// other leases lapse, nor the one it syncs under: they are renewed every refresh while it
/// runs, so another owner's take finds each one held.
#[tokio::test(start_paused = true)]
async fn a_long_reconcile_keeps_every_held_lease_live() {
    let read = indexable().await;
    read.set_app_setting(SYNC_MINUTES_KEY, json!(1));
    let settings = settings_over(&read);
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, owner, &mut state).await;
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    tokio::time::advance(BEAT).await;
    // Every collection is due again; Platform's sync now takes five minutes.
    *index.store(PLATFORM).pause.lock().expect("not poisoned") = Some(5 * MINUTE);
    let other = Uuid::now_v7();
    let probe = async {
        tokio::time::sleep(4 * MINUTE).await;
        assert_eq!(index.store(PLATFORM).syncs(), 2, "still in the long sync");
        for collection in every_collection() {
            let take = read
                .take_indexer_lease(&collection, ids::BOX, other, TimeDelta::seconds(120))
                .await
                .expect("the memory store never fails");
            assert!(
                matches!(take, LeaseTake::Held(_)),
                "{collection} is still held by the job: {take:?}"
            );
        }
    };
    tokio::join!(
        index_beat(&read, &settings, &index, owner, &mut state),
        probe
    );
    assert_eq!(state.held(), every_collection());
}

/// MOD-159 M1 R2: a beat resolves the URL alone; the key (which may prompt a locked
/// keyring) is read only when a held collection is due, once for that beat.
#[tokio::test(start_paused = true)]
async fn beats_with_nothing_due_read_no_key() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn ring() -> htui_core::store::Result<Option<String>> {
        READS.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    let read = indexable().await;
    let settings = concepts_worker::QdrantSource::new(QdrantEnv::default(), KeySource::Interactive)
        .with_keyring(ring);
    settings.publish(Some(Arc::new(read.clone())));
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        READS.load(Ordering::SeqCst),
        1,
        "one read for the first beat"
    );
    assert_eq!(index.opened_once(), every_collection());
    for _ in 0..5 {
        tokio::time::advance(BEAT).await;
        index_beat(&read, &settings, &index, owner, &mut state).await;
    }
    assert_eq!(
        READS.load(Ordering::SeqCst),
        1,
        "nothing due, no key read; the leases were still renewed"
    );
    assert_eq!(state.held(), every_collection());
    tokio::time::advance(15 * MINUTE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(READS.load(Ordering::SeqCst), 2, "due again, read again");
}

/// MOD-159 M1 R2: a key that cannot be read opens nothing and lets every lease go, so a box
/// with a key takes the indexing over; it drops the job's own connections only (never the
/// search's), and the job takes nothing, and reads no key, until the interval has passed.
#[tokio::test(start_paused = true)]
async fn an_unreadable_key_lets_the_leases_go_and_drops_only_the_jobs_connections() {
    fn locked() -> htui_core::store::Result<Option<String>> {
        Err(StoreError::Backend("the Secret Service is locked".into()))
    }
    let read = indexable().await;
    let settings = concepts_worker::QdrantSource::new(QdrantEnv::default(), KeySource::Interactive)
        .with_keyring(locked);
    settings.publish(Some(Arc::new(read.clone())));
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    let other = Uuid::now_v7();
    let every_take_is = |want: fn(&LeaseTake) -> bool, why: &'static str| {
        let read = read.clone();
        async move {
            for collection in every_collection() {
                let take = read
                    .take_indexer_lease(&collection, ids::BOX, other, TimeDelta::seconds(120))
                    .await
                    .expect("the memory store never fails");
                assert!(want(&take), "{collection}: {why}: {take:?}");
            }
        }
    };
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(index.opened().is_empty(), "nothing opened without the key");
    assert_eq!(state.held(), Vec::new(), "the leases are let go");
    assert_eq!(index.forgotten(), Vec::<bool>::new(), "no forget-all");
    assert_eq!(index.synced_forgets(), 1, "the job's connections, once");
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        index.synced_forgets(),
        1,
        "within the interval, no key read"
    );
    assert_eq!(state.held(), Vec::new(), "nor any lease taken");
    every_take_is(
        |take| matches!(take, LeaseTake::Taken),
        "another box takes the indexing over",
    )
    .await;
    read.release_indexer_leases(other)
        .await
        .expect("the memory store never fails");
    tokio::time::advance(15 * MINUTE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        index.synced_forgets(),
        2,
        "the interval passed: the key is read again"
    );
    assert_eq!(state.held(), Vec::new(), "still unreadable: let go again");
    every_take_is(|take| matches!(take, LeaseTake::Taken), "let go again").await;
}

/// MOD-159 M1 R2: each collection's embedder mismatch is an error once, on its own.
#[test]
fn each_collections_mismatch_is_an_error_once() {
    use tracing::Level;
    let mut reported = HashSet::new();
    assert_eq!(
        open_failure_level(true, &mut reported, PLATFORM),
        Level::ERROR
    );
    assert_eq!(
        open_failure_level(true, &mut reported, GRAPHICS),
        Level::ERROR,
        "another collection's mismatch is said too"
    );
    assert_eq!(
        open_failure_level(true, &mut reported, PLATFORM),
        Level::DEBUG
    );
    assert_eq!(
        open_failure_level(false, &mut reported, GRAPHICS),
        Level::WARN
    );
}

/// The interval's rule: positive whole minutes, else 15.
#[test]
fn the_interval_reads_concepts_sync_minutes_with_a_15_minute_default() {
    let default = DEFAULT_SYNC_MINUTES * MINUTE.as_secs();
    assert_eq!(default, 15 * 60);
    let with = |value: Value| BTreeMap::from([(SYNC_MINUTES_KEY.to_owned(), value)]);
    assert_eq!(sync_interval(&BTreeMap::new()).as_secs(), default, "absent");
    for value in [
        json!(0),
        json!(-3),
        json!("5"),
        json!(2.5),
        json!(null),
        json!(true),
    ] {
        assert_eq!(
            sync_interval(&with(value.clone())).as_secs(),
            default,
            "{value}"
        );
    }
    assert_eq!(sync_interval(&with(json!(5))), 5 * MINUTE);
    assert_eq!(
        sync_interval(&with(json!(u64::MAX))),
        Duration::from_secs(u64::MAX),
        "a huge value saturates rather than overflowing"
    );
}

/// MOD-159 M2 D5: the overlap's rule, the cache refresh's: positive whole seconds, else
/// 300.
#[test]
fn the_overlap_reads_cache_overlap_seconds_with_a_300_second_default() {
    let default = Duration::from_secs(DEFAULT_OVERLAP_SECONDS);
    assert_eq!(default, 5 * MINUTE);
    let with = |value: Value| BTreeMap::from([(OVERLAP_KEY.to_owned(), value)]);
    assert_eq!(overlap_window(&BTreeMap::new()), default, "absent");
    for value in [
        json!(0),
        json!(-3),
        json!("5"),
        json!(2.5),
        json!(null),
        json!(true),
    ] {
        assert_eq!(overlap_window(&with(value.clone())), default, "{value}");
    }
    assert_eq!(overlap_window(&with(json!(90))), Duration::from_secs(90));
}

/// A new htui item, stamped by `read`'s clock.
async fn mint_item(read: &MemStore, title: &str) -> ItemId {
    read.mint_item(NewItem {
        id: ItemId::new(),
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        title: title.into(),
        body: "a body about the incremental cycle".into(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    })
    .await
    .expect("the memory store never fails")
    .id
}

/// A new htui owner document of `kind`, stamped from the store's clock (C34: the writer
/// stamps a document, and a wall-clock stamp falls behind `TokioClock`).
async fn write_goals(read: &MemStore, body: &str) -> DocumentId {
    let created_at = read
        .index_clock()
        .await
        .expect("the memory store never fails");
    read.write_owner_document(NewOwnerDocument {
        id: DocumentId::new(),
        project_id: ids::PROJECT_HTUI,
        kind: GOALS_KIND.into(),
        title: "Goals".into(),
        body: body.into(),
        created_by: ids::USER,
        created_at,
    })
    .await
    .expect("the memory store never fails")
    .id
}

fn has_item(store: &Counting, id: ItemId) -> bool {
    store
        .inner
        .points()
        .iter()
        .any(|p| p.subject.owner().item() == Some(id))
}

fn has_owner_document(store: &Counting, id: DocumentId) -> bool {
    store
        .inner
        .points()
        .iter()
        .any(|p| matches!(p.subject, Subject::OwnerDocument { id: of } if of == id))
}

/// `collection`'s cursor in `state`.
fn cursor_of(state: &JobState, collection: IndexedCollection) -> Option<IndexCursor> {
    state
        .held
        .get(&collection)
        .and_then(|held| held.cursor.clone())
}

/// One job over `read` and a fresh index, its first beat (every collection reconciled)
/// done.
async fn reconciled(read: &MemStore) -> (concepts_worker::QdrantSource, Fakes, Uuid, JobState) {
    let settings = settings_over(read);
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        index.store(PLATFORM).full_syncs(),
        1,
        "the reconcile at the take"
    );
    assert!(
        cursor_of(&state, PLATFORM).is_some(),
        "a completed reconcile sets the cursor"
    );
    (settings, index, owner, state)
}

/// MOD-159 M2 D9: an item filed after the reconcile is indexed by the next incremental
/// pass, with no second full sync.
#[tokio::test(start_paused = true)]
async fn an_item_filed_after_the_reconcile_is_indexed_within_one_cycle() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    let htui_reads = platform.syncs();
    tokio::time::advance(Duration::from_secs(1)).await;
    let item = mint_item(&read, "Filed after the reconcile").await;
    tokio::time::advance(INCREMENTAL_CYCLE - Duration::from_secs(1)).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(has_item(&platform, item), "indexed within one cycle");
    assert_eq!(platform.full_syncs(), 1, "no second full sync");
    // `syncs` counts every read of htui's points: the pass read them once.
    assert_eq!(platform.syncs(), htui_reads + 1);
    assert!(
        index
            .store(GRAPHICS)
            .inner
            .points()
            .iter()
            .all(|p| p.subject.owner().item() != Some(item)),
        "only the item's collection"
    );
}

/// MOD-159 M2 D9: an amended requirement and a new owner document are each indexed by
/// the next incremental pass.
#[tokio::test(start_paused = true)]
async fn an_amended_requirement_and_a_new_owner_document_are_indexed_within_one_cycle() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    tokio::time::advance(Duration::from_secs(1)).await;
    let row = read
        .requirement(ids::REQ_STO_1)
        .await
        .expect("the memory store never fails")
        .expect("a demo requirement");
    read.amend_requirement(
        row.id,
        row.version,
        RequirementPatch {
            body: Some("Search finds requirements within a minute.".into()),
            rationale: None,
            priority: None,
            author_id: ids::USER,
            box_id: Some(ids::BOX),
            reason: "amended".into(),
        },
        ids::HTUI_FEAT_3,
    )
    .await
    .expect("the memory store never fails");
    let goals = write_goals(&read, "## Aim\nindex within a minute").await;
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    let requirement = platform
        .inner
        .points()
        .into_iter()
        .find(|p| p.subject.owner().requirement() == Some(row.id))
        .expect("the requirement's point");
    assert!(
        requirement.text.contains("within a minute"),
        "{}",
        requirement.text
    );
    assert!(has_owner_document(&platform, goals), "the owner document");
    assert_eq!(platform.full_syncs(), 1, "no second full sync");
}

/// MOD-159 M2 D9: a pass that finds nothing written opens nothing, loads nothing and
/// reads no key; its cursor still moves.
#[tokio::test(start_paused = true)]
async fn a_cycle_with_nothing_written_opens_nothing_and_reads_no_key() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn ring() -> htui_core::store::Result<Option<String>> {
        READS.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    let read = indexable().await;
    let settings = concepts_worker::QdrantSource::new(QdrantEnv::default(), KeySource::Interactive)
        .with_keyring(ring);
    settings.publish(Some(Arc::new(read.clone())));
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(READS.load(Ordering::SeqCst), 1, "the reconcile's read");
    let opened = index.opened();
    let reads = index.store(PLATFORM).reads();
    let first = cursor_of(&state, PLATFORM).expect("reconciled");
    for _ in 0..5 {
        tokio::time::advance(INCREMENTAL_CYCLE).await;
        index_beat(&read, &settings, &index, owner, &mut state).await;
    }
    assert_eq!(READS.load(Ordering::SeqCst), 1, "no key read");
    assert_eq!(index.opened(), opened, "nothing opened");
    assert_eq!(index.store(PLATFORM).reads(), reads, "no Qdrant call");
    let last = cursor_of(&state, PLATFORM).expect("still held");
    assert!(
        last.rows > first.rows,
        "the cursor moved: {first:?} -> {last:?}"
    );
}

/// MOD-159 M2 D5: a write committed late, stamped inside the overlap behind the cursor,
/// is still read by the next pass.
#[tokio::test(start_paused = true)]
async fn a_write_stamped_inside_the_overlap_is_still_indexed() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let cursor = cursor_of(&state, PLATFORM).expect("reconciled");
    let late = read.handle_at(cursor.rows - TimeDelta::seconds(100));
    let item = mint_item(&late, "Committed late").await;
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(has_item(&index.store(PLATFORM), item));
}

/// MOD-159 M2 D5: a write stamped further behind than the overlap is the full
/// reconcile's.
#[tokio::test(start_paused = true)]
async fn a_write_stamped_before_the_overlap_waits_for_the_reconcile() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let cursor = cursor_of(&state, PLATFORM).expect("reconciled");
    let late = read.handle_at(cursor.rows - TimeDelta::seconds(400));
    let item = mint_item(&late, "Committed very late").await;
    let platform = index.store(PLATFORM);
    for _ in 0..14 {
        tokio::time::advance(INCREMENTAL_CYCLE).await;
        index_beat(&read, &settings, &index, owner, &mut state).await;
        assert!(!has_item(&platform, item), "not the passes'");
    }
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "the reconcile at 15 minutes");
    assert!(has_item(&platform, item), "found by the reconcile");
}

/// MOD-159 M2 D7, D9: an incremental pass whose lease another box takes before its delete
/// batch deletes nothing and stops holding the collection.
#[tokio::test(start_paused = true)]
async fn an_incremental_pass_whose_lease_was_taken_over_deletes_nothing_and_stops_holding() {
    let read = indexable().await;
    let first = write_goals(&read, "## Aim\nthe first goals").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let (settings, index, victim, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    assert!(has_owner_document(&platform, first));
    tokio::time::advance(Duration::from_secs(1)).await;
    // Supersedes the first: its points are the pass's delete batch.
    let second = write_goals(&read, "## Aim\nthe second goals").await;
    let thief = Uuid::now_v7();
    *platform.takeover.lock().expect("not poisoned") = Some(Takeover {
        leases: read.clone(),
        collection: PLATFORM,
        from: victim,
        to: thief,
    });
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, victim, &mut state).await;
    assert!(
        platform.takeover.lock().expect("not poisoned").is_none(),
        "the pass read Platform's points"
    );
    assert!(has_owner_document(&platform, first), "nothing was deleted");
    assert!(
        has_owner_document(&platform, second),
        "the upsert came first"
    );
    assert!(!state.held().contains(&PLATFORM), "{:?}", state.held());
    assert!(state.held().contains(&GRAPHICS), "{:?}", state.held());
    let take = read
        .take_indexer_lease(&PLATFORM, ids::BOX, victim, TimeDelta::seconds(120))
        .await
        .expect("the memory store never fails");
    assert!(
        matches!(take, LeaseTake::Held(_)),
        "the thief holds it: {take:?}"
    );
}

/// MOD-159 M2 D9: a pass that fails forgets its connection and keeps its cursor, so the
/// next cycle reads the same window again.
#[tokio::test(start_paused = true)]
async fn a_failed_incremental_pass_keeps_its_window_and_retries_next_cycle() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    let cursor = cursor_of(&state, PLATFORM);
    tokio::time::advance(Duration::from_secs(1)).await;
    let item = mint_item(&read, "Filed before a failure").await;
    platform.fail.store(1, Ordering::SeqCst);
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(!has_item(&platform, item), "the upsert failed");
    assert_eq!(index.forgotten(), [true], "the failed pass's store");
    assert_eq!(cursor_of(&state, PLATFORM), cursor, "the window is kept");
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(has_item(&platform, item), "retried");
    assert!(
        cursor_of(&state, PLATFORM).map(|c| c.rows) > cursor.map(|c| c.rows),
        "and moved on"
    );
    assert_eq!(platform.full_syncs(), 1, "no full sync for it");
}

/// The seqs of `step`'s points in `store`.
fn seqs_of(store: &Counting, step: StepId) -> Vec<i32> {
    let mut seqs: Vec<i32> = store
        .inner
        .points()
        .iter()
        .filter(|p| p.subject.owner() == Owner::Step(step))
        .filter_map(|p| p.subject.seq())
        .collect();
    seqs.sort_unstable();
    seqs
}

/// An event of `kind` at `seq` of `step`, turn 0, stamped by `read`'s clock, appended.
async fn append_event(read: &MemStore, step: StepId, seq: i32, kind: EventKind, text: &str) {
    let at = read
        .index_clock()
        .await
        .expect("the memory store never fails");
    let event = SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind,
        role: EventRole::Agent,
        tool_call_id: (kind == EventKind::ToolResult).then(|| "call-1".to_owned()),
        payload: json!({ "text": text }),
        raw: None,
        at,
    };
    let written = read
        .append_events(StepFence::Unleased, &[event])
        .await
        .expect("the memory store never fails");
    assert_eq!(written, 1);
}

/// `collection`'s transcript cursor at `step`.
fn head_of(state: &JobState, collection: IndexedCollection, step: StepId) -> Option<i32> {
    cursor_of(state, collection).and_then(|cursor| cursor.transcripts.get(&step).copied())
}

/// MOD-112 M3 D11: a completed reconcile sets each item-run step's cursor at the head
/// read before it began, so the next pass reads none of the events it indexed.
#[tokio::test(start_paused = true)]
async fn the_reconcile_starts_each_steps_transcript_cursor_at_its_head() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let cursor = cursor_of(&state, PLATFORM).expect("reconciled");
    assert_eq!(cursor.transcripts[&ids::STEP_PLAN], 7);
    assert_eq!(
        cursor.transcripts,
        BTreeMap::from([(ids::STEP_PLAN, 7)]),
        "STEP_PLAN is the demo's one step with events"
    );
    assert!(
        !seqs_of(&index.store(PLATFORM), ids::STEP_PLAN).is_empty(),
        "the reconcile indexed its transcript"
    );
    let opened = index.opened();
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(index.opened(), opened, "the next pass reads nothing again");
}

/// MOD-112 M3 D11: a note added after the reconcile is indexed by the next incremental
/// pass, with no second full sync.
#[tokio::test(start_paused = true)]
async fn a_note_added_after_the_reconcile_is_indexed_within_one_cycle() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    tokio::time::advance(Duration::from_secs(1)).await;
    let created_at = read
        .index_clock()
        .await
        .expect("the memory store never fails");
    let note = read
        .add_note(NewNote {
            id: NoteId::new(),
            item_id: ids::HTUI_FEAT_1,
            body: "A note about the incremental cycle.".into(),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            via_step_id: None,
            created_at,
        })
        .await
        .expect("the memory store never fails");
    tokio::time::advance(INCREMENTAL_CYCLE - Duration::from_secs(1)).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        platform
            .inner
            .points()
            .iter()
            .any(|p| matches!(p.subject, Subject::Note { id, .. } if id == note.id)),
        "indexed within one cycle"
    );
    assert_eq!(platform.full_syncs(), 1, "no second full sync");
}

/// MOD-112 M3 D11: an event appended to an item run's step after the reconcile is
/// indexed by the next pass, and the cycle after, with nothing new, writes nothing.
#[tokio::test(start_paused = true)]
async fn a_transcript_event_appended_after_the_reconcile_is_indexed_within_one_cycle_and_once() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    assert!(!seqs_of(&platform, ids::STEP_PLAN).contains(&8));
    append_event(
        &read,
        ids::STEP_PLAN,
        8,
        EventKind::AssistantText,
        "New agent text about the transcript cursor.",
    )
    .await;
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        seqs_of(&platform, ids::STEP_PLAN).contains(&8),
        "indexed within one cycle: {:?}",
        seqs_of(&platform, ids::STEP_PLAN)
    );
    assert_eq!(head_of(&state, PLATFORM, ids::STEP_PLAN), Some(8));
    assert_eq!(platform.full_syncs(), 1, "no second full sync");
    let (upserted, opened) = (platform.upserted.load(Ordering::SeqCst), index.opened());
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        platform.upserted.load(Ordering::SeqCst),
        upserted,
        "indexed once"
    );
    assert_eq!(index.opened(), opened, "nothing new, nothing opened");
}

/// MOD-112 M3 D11: a step that only ran tool calls since the last pass moves its cursor
/// and opens no Qdrant.
#[tokio::test(start_paused = true)]
async fn tool_events_alone_move_the_cursor_and_open_nothing() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let opened = index.opened();
    let rows = cursor_of(&state, PLATFORM).expect("reconciled").rows;
    append_event(
        &read,
        ids::STEP_PLAN,
        8,
        EventKind::ToolResult,
        "tool output",
    )
    .await;
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(index.opened(), opened, "nothing opened");
    assert_eq!(head_of(&state, PLATFORM, ids::STEP_PLAN), Some(8));
    assert!(
        cursor_of(&state, PLATFORM).expect("held").rows > rows,
        "the rows source moved too"
    );
    assert!(!seqs_of(&index.store(PLATFORM), ids::STEP_PLAN).contains(&8));
}

/// MOD-112 M3 D11: a failed pass keeps the whole cursor, transcripts included, so the
/// next cycle reads the same steps again and indexes the event.
#[tokio::test(start_paused = true)]
async fn a_failed_incremental_pass_keeps_the_transcript_cursor() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    let cursor = cursor_of(&state, PLATFORM).expect("reconciled");
    append_event(
        &read,
        ids::STEP_PLAN,
        8,
        EventKind::AssistantText,
        "Agent text written before a failure.",
    )
    .await;
    platform.fail.store(1, Ordering::SeqCst);
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        !seqs_of(&platform, ids::STEP_PLAN).contains(&8),
        "the upsert failed"
    );
    assert_eq!(
        cursor_of(&state, PLATFORM),
        Some(cursor),
        "the cursor is kept"
    );
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(seqs_of(&platform, ids::STEP_PLAN).contains(&8), "retried");
    assert_eq!(head_of(&state, PLATFORM, ids::STEP_PLAN), Some(8));
    assert_eq!(platform.full_syncs(), 1, "no full sync for it");
}

/// MOD-112 M3 D11: a free chat's step is never in a cursor and its events are never
/// indexed, by the reconcile or by a pass.
#[tokio::test(start_paused = true)]
async fn a_free_chats_events_are_never_indexed_by_the_job() {
    let read = indexable().await;
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    read.start_chat_run(&chat)
        .await
        .expect("the memory store never fails");
    append_event(
        &read,
        chat.step_id,
        0,
        EventKind::AssistantText,
        "a chat before",
    )
    .await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    assert_eq!(head_of(&state, PLATFORM, chat.step_id), None);
    let opened = index.opened();
    append_event(
        &read,
        chat.step_id,
        1,
        EventKind::AssistantText,
        "a chat after",
    )
    .await;
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(index.opened(), opened, "nothing to index");
    assert_eq!(head_of(&state, PLATFORM, chat.step_id), None);
    for collection in every_collection() {
        assert!(
            seqs_of(&index.store(collection), chat.step_id).is_empty(),
            "{collection}"
        );
    }
}

/// MOD-159 M2 D1: the cursor is the process's; a job that takes a collection over
/// reconciles it in full first.
#[tokio::test(start_paused = true)]
async fn a_taken_over_collection_starts_with_a_full_reconcile() {
    let read = indexable().await;
    let (first, second) = (Arc::new(Fakes::default()), Arc::new(Fakes::default()));
    let first_job = spawn_job(&read, &first, Uuid::now_v7());
    tokio::time::sleep(INCREMENTAL_CYCLE + Duration::from_secs(1)).await;
    assert_eq!(first.store(PLATFORM).full_syncs(), 1);
    first_job.stop(WORKER_RELEASE_WAIT).await;
    let second_job = spawn_job(&read, &second, Uuid::now_v7());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let platform = second.store(PLATFORM);
    assert_eq!(
        platform.full_syncs(),
        1,
        "the new holder reconciled in full"
    );
    assert!(!platform.inner.points().is_empty());
    second_job.stop(WORKER_RELEASE_WAIT).await;
}

/// MOD-159 M2 D9: a changed URL drops every cursor, so every held collection is
/// reconciled in full against the new Qdrant at once, not at the next interval.
#[tokio::test(start_paused = true)]
async fn a_changed_url_reconciles_every_held_collection_at_once() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    set_row(&read, "http://elsewhere:6334").await;
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    let elsewhere: Vec<IndexedCollection> = {
        let opens = index.opens.lock().expect("not poisoned");
        let mut opened: Vec<_> = opens
            .iter()
            .filter(|(url, _)| url == "http://elsewhere:6334")
            .map(|(_, collection)| *collection)
            .collect();
        opened.sort_by_key(IndexedCollection::name);
        opened
    };
    assert_eq!(elsewhere, every_collection());
    assert_eq!(index.store(PLATFORM).full_syncs(), 2, "reconciled in full");
    assert_eq!(state.held(), every_collection());
}

/// MOD-112 M3 R1 (M1): a project that joins a workspace between beats makes its next due
/// pass a full reconcile, so its items are indexed at once and its steps' transcripts are
/// read by the reconcile, never filled from seq 0 by an incremental pass.
#[tokio::test(start_paused = true)]
async fn a_project_joining_the_workspace_reconciles_it_at_the_next_pass() {
    let read = indexable().await;
    read.remove_workspace_project(ids::WORKSPACE_PLATFORM, ids::PROJECT_HTUI)
        .await
        .expect("the memory store never fails");
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    assert!(
        !has_item(&platform, ids::HTUI_FEAT_1),
        "htui is not Platform's yet"
    );
    assert_eq!(head_of(&state, PLATFORM, ids::STEP_PLAN), None);
    read.upsert_workspace_project(&WorkspaceProject {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_id: ids::PROJECT_HTUI,
        position: 0,
    })
    .await
    .expect("the memory store never fails");
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "the join reconciled in full");
    assert!(
        has_item(&platform, ids::HTUI_FEAT_1),
        "the new project's items"
    );
    assert!(
        !seqs_of(&platform, ids::STEP_PLAN).is_empty(),
        "and its transcripts"
    );
    assert_eq!(
        head_of(&state, PLATFORM, ids::STEP_PLAN),
        Some(7),
        "the reconcile set the new step's cursor at its head"
    );
    let upserted = platform.upserted.load(Ordering::SeqCst);
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "covered now: incremental again");
    assert_eq!(
        platform.upserted.load(Ordering::SeqCst),
        upserted,
        "no transcript fill after the reconcile"
    );
}

/// MOD-112 M3 R1 (M1): a scope that only lost a project stays incremental; the project
/// rejoining later reconciles again, since passes made without it did not cover it.
#[tokio::test(start_paused = true)]
async fn a_project_leaving_stays_incremental_and_rejoining_reconciles() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    read.remove_workspace_project(ids::WORKSPACE_PLATFORM, ids::PROJECT_HTUI)
        .await
        .expect("the memory store never fails");
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 1, "a loss alone stays incremental");
    read.upsert_workspace_project(&WorkspaceProject {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_id: ids::PROJECT_HTUI,
        position: 0,
    })
    .await
    .expect("the memory store never fails");
    tokio::time::advance(INCREMENTAL_CYCLE).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "the rejoin reconciled in full");
}

/// MOD-159 M2 D9: the job wakes for a pass between lease beats, so with the default 40 s
/// beat a collection's pass runs every 60 s, not every 80 s.
#[tokio::test(start_paused = true)]
async fn the_job_wakes_for_the_cycle_between_lease_beats() {
    let read = indexable().await;
    let settings = settings_over(&read);
    let index = Fakes::default();
    let owner = Uuid::now_v7();
    let mut state = JobState::default();
    let pause = index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(pause, BEAT, "the lease beat comes first");
    tokio::time::advance(pause).await;
    let pause = index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        pause,
        INCREMENTAL_CYCLE - BEAT,
        "woken for the pass at 60 s"
    );
    let item = mint_item(&read, "Filed at 40 s").await;
    tokio::time::advance(pause).await;
    let pause = index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(has_item(&index.store(PLATFORM), item), "indexed at 60 s");
    assert_eq!(pause, BEAT);
}

/// D12: `--index-items` syncs each workspace whose lease it takes, asks the box that
/// indexes one it cannot take for a pass (MOD-159 M3 D4), says so and skips it, then
/// creates the global collection and drops the legacy one.
#[tokio::test(start_paused = true)]
async fn index_items_skips_a_workspace_another_box_indexes_and_says_so() {
    let read = demo();
    let index = Fakes::default();
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse("http://qdrant:6334").expect("a valid URL"),
        None,
    );
    let other = Uuid::now_v7();
    read.take_indexer_lease(&GRAPHICS, ids::BOX, other, TimeDelta::seconds(120))
        .await
        .expect("the memory store never fails");
    let mut named = Vec::new();
    for ws in read.workspaces().await.expect("workspaces") {
        let scope = workspace_search_scope(&read, &Scope::from_workspace(&ws)).await;
        named.push((ws.slug, scope));
    }
    let holder = Holder {
        box_id: ids::BOX,
        owner: Uuid::now_v7(),
        ttl: TimeDelta::seconds(120),
    };
    let mut notes = Vec::new();
    let report = index_under_leases(&read, &index, &settings, &named, holder, &mut |line| {
        notes.push(line)
    })
    .await
    .expect("the run");
    assert!(report.items_rebuilt > 0, "{report:?}");
    assert_eq!(index.opened(), [PLATFORM, IndexedCollection::Global]);
    assert!(index.store(GRAPHICS).inner.points().is_empty(), "skipped");
    let graphics = named
        .iter()
        .find(|(_, scope)| scope.workspace_id == ids::WORKSPACE_GRAPHICS)
        .map(|(slug, _)| slug.clone())
        .expect("the demo's Graphics workspace");
    assert_eq!(
        notes,
        [
            format!("workspace {graphics}: indexing runs on DESKTOP-HTUI; asked it to reindex"),
            format!("dropped the old shared collection `{LEGACY_COLLECTION}`"),
        ]
    );
    assert_eq!(
        read.release_indexer_leases(holder.owner)
            .await
            .expect("the memory store never fails"),
        2,
        "the run held Platform and the global collection"
    );
    assert!(
        read.claim_indexer_pass(&GRAPHICS, other)
            .await
            .expect("the memory store never fails"),
        "the run asked Graphics' holder for a pass"
    );
}

/// D12: a holder whose box row is gone is named by the last eight hex digits of its id.
#[test]
fn a_held_note_names_the_box_by_hostname_or_short_id() {
    let lease = IndexerLease {
        collection: PLATFORM.name(),
        box_id: Some(BoxId::from_uuid(
            Uuid::parse_str("0192f3a4-5b6c-7d8e-9f01-23456789abcd").expect("uuid"),
        )),
        box_name: None,
        expires_at: None,
        live: true,
    };
    assert_eq!(
        held_note("platform", &lease),
        "workspace platform: indexing runs on 6789abcd; not indexed here"
    );
    let named = IndexerLease {
        box_name: Some("hal\u{1b}".into()),
        ..lease
    };
    assert_eq!(
        held_note("platform", &named),
        "workspace platform: indexing runs on hal; not indexed here"
    );
}

/// MOD-159 M3 D6: `requested_note` names the holder as `held_note` does, and says the
/// holder was asked to reindex.
#[test]
fn a_requested_note_names_the_box_by_hostname_or_short_id() {
    let lease = IndexerLease {
        collection: PLATFORM.name(),
        box_id: Some(BoxId::from_uuid(
            Uuid::parse_str("0192f3a4-5b6c-7d8e-9f01-23456789abcd").expect("uuid"),
        )),
        box_name: None,
        expires_at: None,
        live: true,
    };
    assert_eq!(
        requested_note("platform", &lease),
        "workspace platform: indexing runs on 6789abcd; asked it to reindex"
    );
    let named = IndexerLease {
        box_name: Some("hal\u{1b}".into()),
        ..lease
    };
    assert_eq!(
        requested_note("platform", &named),
        "workspace platform: indexing runs on hal; asked it to reindex"
    );
}

/// MOD-159 M3 D5: a pass request on a collection the job holds is claimed at the next
/// beat, which reconciles it in full though the interval has not passed; the request is
/// gone after, and a beat with none reconciles nothing.
#[tokio::test(start_paused = true)]
async fn a_pass_request_reconciles_a_held_collection_at_the_next_beat() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    tokio::time::advance(BEAT).await;
    let holder = read
        .request_indexer_pass(&PLATFORM)
        .await
        .expect("the memory store never fails");
    assert!(holder.is_some(), "the job holds Platform live");
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "the requested reconcile");
    assert!(
        !read
            .claim_indexer_pass(&PLATFORM, owner)
            .await
            .expect("the memory store never fails"),
        "the beat claimed the request"
    );
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 2, "no request, no reconcile");
}

/// MOD-159 M3 D3: the claim comes before the pass, so a request made while a requested
/// reconcile runs stays for the next beat, which reconciles again.
#[tokio::test(start_paused = true)]
async fn a_request_made_during_a_requested_reconcile_is_served_by_the_next_beat() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    tokio::time::advance(BEAT).await;
    read.request_indexer_pass(&PLATFORM)
        .await
        .expect("the memory store never fails")
        .expect("the job holds Platform live");
    *platform.pause.lock().expect("not poisoned") = Some(MINUTE);
    let again = tokio::spawn({
        let read = read.clone();
        async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            read.request_indexer_pass(&PLATFORM)
                .await
                .expect("the memory store never fails")
        }
    });
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        again.await.expect("the request ran").is_some(),
        "made while the reconcile ran"
    );
    assert_eq!(platform.full_syncs(), 2, "the first requested reconcile");
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.full_syncs(), 3, "the request made during it");
}

/// MOD-159 M3 D3: a requested reconcile that fails has consumed its request: the next
/// beat runs no full sync (the interval and the next request are the retries).
#[tokio::test(start_paused = true)]
async fn a_failed_requested_reconcile_consumes_its_request() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    let platform = index.store(PLATFORM);
    tokio::time::advance(BEAT).await;
    let item = mint_item(&read, "Filed before a failed reconcile").await;
    platform.fail.store(1, Ordering::SeqCst);
    // `syncs` counts reads of htui's points: a full sync reads them before it upserts
    // (and fails), and an incremental pass is not due within a beat.
    let htui_reads = platform.syncs();
    read.request_indexer_pass(&PLATFORM)
        .await
        .expect("the memory store never fails")
        .expect("the job holds Platform live");
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(
        platform.syncs(),
        htui_reads + 1,
        "the requested reconcile ran"
    );
    assert!(!has_item(&platform, item), "and failed");
    assert!(
        !read
            .claim_indexer_pass(&PLATFORM, owner)
            .await
            .expect("the memory store never fails"),
        "the request was consumed"
    );
    tokio::time::advance(BEAT).await;
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert_eq!(platform.syncs(), htui_reads + 1, "not retried");
    assert_eq!(
        platform.full_syncs(),
        1,
        "no full sync reached agy since the first"
    );
}

/// MOD-159 M3 D5: the global collection has no scope to reconcile, so a beat never claims
/// its pass request, even one the job holds: the request stays pending.
#[tokio::test(start_paused = true)]
async fn a_beat_never_claims_the_global_collections_request() {
    let read = indexable().await;
    let (settings, index, owner, mut state) = reconciled(&read).await;
    tokio::time::advance(BEAT).await;
    read.request_indexer_pass(&IndexedCollection::Global)
        .await
        .expect("the memory store never fails")
        .expect("the job holds the global collection live");
    index_beat(&read, &settings, &index, owner, &mut state).await;
    assert!(
        read.claim_indexer_pass(&IndexedCollection::Global, owner)
            .await
            .expect("the memory store never fails"),
        "the request is still pending"
    );
}

/// MOD-158 D7: the job starts whatever the setting says, and runs until it is stopped.
/// MOD-158 R1 (B-L8): its first beat really ran: the published row, which says there is
/// no URL, was read through the index's settings source.
#[tokio::test]
async fn the_job_starts_whatever_the_setting_says() {
    /// A row that is not there, counting its reads.
    #[derive(Default)]
    struct NoRow(AtomicUsize);
    impl concepts_worker::UrlRow for NoRow {
        fn qdrant_url(
            &self,
        ) -> futures::future::BoxFuture<
            '_,
            Result<Option<htui_core::qdrant::StoredQdrantUrl>, StoreError>,
        > {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        }
    }

    let source = concepts_worker::QdrantSource::new(QdrantEnv::default(), KeySource::Interactive)
        .with_keyring(|| Ok(None));
    let row = Arc::new(NoRow::default());
    source.publish(Some(Arc::clone(&row) as Arc<dyn concepts_worker::UrlRow>));
    let index = Arc::new(
        QdrantIndex::with_loader(|| Box::pin(std::future::pending())).with_source(Arc::new(source)),
    );
    let job = IndexJob::spawn_over(unreachable_store(), index, Uuid::now_v7(), None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while row.0.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job's first beat never read the setting"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!job.is_finished(), "the job runs until it is stopped");
    job.stop(WORKER_RELEASE_WAIT).await;
}

/// MOD-11 H-26: the index job and every search take the model from one load slot on the
/// index `search_concepts` searches, so a worker that indexes and serves the tool loads the
/// 133 MB model once, not twice. The second taker waits on the slot directly (MOD-160
/// P-1): a search asks Qdrant before the model, and this one's Qdrant is a closed port.
#[tokio::test]
async fn the_index_job_and_the_search_share_one_model_load() {
    let loads = Arc::new(AtomicUsize::new(0));
    let settings = concepts_worker::QdrantSource::new(
        QdrantEnv::new(Some("http://127.0.0.1:1".to_owned()), None),
        KeySource::Interactive,
    )
    .with_keyring(|| Ok(None));
    let index = Arc::new(
        QdrantIndex::with_loader({
            let loads = Arc::clone(&loads);
            move || {
                loads.fetch_add(1, Ordering::SeqCst);
                // A load still in flight: everyone who wants the model waits on this one.
                Box::pin(std::future::pending())
            }
        })
        .with_source(Arc::new(settings)),
    );

    let read = MemStore::demo();
    let job = tokio::spawn({
        let index = Arc::clone(&index);
        async move {
            let settings = Arc::clone(index.source());
            match index_job(&read, &settings, &*index, Uuid::now_v7()).await {}
        }
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while loads.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job loads its model through the index");

    let model = index.embedder();
    assert!(
        tokio::time::timeout(Duration::from_millis(500), model)
            .await
            .is_err(),
        "a search's model waits on the job's load"
    );
    assert_eq!(loads.load(Ordering::SeqCst), 1, "one model for both");
    job.abort();
}
