//! The concepts index behind the TUI's search (MOD-64 D230-D232, D237, D238).
//!
//! `SearchConcepts` loads an embedding model and calls Qdrant; `IndexConcepts` reads every item of
//! the scope; `ProbeQdrant` (MOD-160 D9) asks Qdrant, which may take its 3 s bound when it is
//! down. None may run in the store worker's serial loop (`R-NF-3`): [`ConceptsRuntime`] serves
//! them on tasks of their own, the way `AgentRuntime::preview` serves a preview, and each task
//! sends its own reply. The index is an object-safe [`ConceptIndex`]: [`QdrantIndex`] in
//! production, `MemIndex` in tests.

use std::collections::{HashMap, HashSet};
use std::mem::Discriminant;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};
use std::time::Duration;

use chrono::TimeDelta;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use htui_core::model::{BoxId, IndexedCollection, IndexerLease, LeaseTurn, Scope, WorkspaceId};
use htui_core::qdrant::{QdrantUrl, QdrantUrlError, StoredQdrantUrl};
use htui_core::store::{IndexerLeaseStore as _, MemStore, StoreError, take_or_request_pass};
use htui_orch::recover::LeaseTimes;
use htui_store::embed::{DENSE_DIM, RtenEmbedder};
use htui_store::model;
use htui_store::qdrant_settings::QdrantSettings;
use htui_store::secret::{KeyHost, QdrantEnv, QdrantKeyError};
use htui_store::vector::{
    self, ExistingCollection, Hit, Probe, QdrantStore, SearchQuery, VectorStore as _,
};
use htui_store::vector_sync::{
    DeleteGuard, Indexer, SyncReport, Unguarded, workspace_search_scope,
};
use htui_store::{Backend, PgStore, secret};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};

/// What both requests answer when nothing serves them: the test harness without a runtime (D231).
pub const NOT_AVAILABLE: &str = "concepts search is not available";

/// The three `StoreRequest::name`s this module serves, in that order (D241, MOD-160 D9).
pub const REQUEST_NAMES: [&str; 3] = ["search_concepts", "index_concepts", "probe_qdrant"];

/// One concepts answer, its error inside (D232, blueprint D242): a Qdrant failure is the overlay's
/// to show and never becomes `StoreReply::Failed`, which the shell also puts on the status line.
#[derive(Debug, Clone, PartialEq)]
pub enum ConceptsReply {
    /// Answer to `SearchConcepts`. `query` and `scope_row_of` are the request's own, so a list is
    /// matched to the search it answers.
    Hits {
        /// The search this answers.
        query: SearchQuery,
        /// The request's `scope_row_of` (MOD-147 M4 R1 M1): a one-member workspace's "all
        /// projects" search and its member's alone send the same query and differ only here.
        scope_row_of: Option<WorkspaceId>,
        /// The hits, best first, or why there are none.
        outcome: Result<Vec<Hit>, String>,
    },
    /// Answer to `IndexConcepts`: what the run did, or why it stopped.
    Indexed(Result<IndexOutcome, String>),
}

/// What a `Ctrl+R` run did (MOD-159 M1 plan D12): it indexes only under its workspace
/// collection's lease, so a lease another process holds is an answer, not an error.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexOutcome {
    /// The lease was free or this runtime's: the run synced.
    Synced(SyncReport),
    /// Another process holds the lease and indexes this collection; nothing was synced here and
    /// no pass request could be recorded (it let go and was taken again at every attempt).
    HeldBy(IndexerLease),
    /// Another process holds the lease live and was asked for a pass (MOD-159 M3 plan D4, D6):
    /// the holder's index job, or the next job to take the lease (a `Ctrl+R` press or
    /// `--index-items` never claims it), reconciles the collection in full at its next beat;
    /// nothing was synced here.
    Requested(IndexerLease),
}

/// `Ctrl+R`'s answer on a box with no `box` row of its own (MOD-159 M1 plan D12): a lease names
/// the box that holds it.
pub const NO_BOX_IDENTITY: &str = "knowledge index unavailable: this box has no identity";

/// Which collections a search reads (MOD-159 M1 plan D9). The global collection is read in
/// both cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchIn {
    /// These workspaces' collections, plus the global one: the TUI's and the CLI's searches, and
    /// MCP `search_concepts` (its reach's workspaces).
    Workspaces(Vec<WorkspaceId>),
    /// Every workspace collection the index holds, plus the global one (no production caller
    /// since MOD-112 M4).
    Everywhere,
}

/// A search's answer with the workspaces it could not read (MOD-112 M4 D10): the hits of every
/// collection that answered, and each workspace whose collection failed while another workspace's
/// answered. The global collection is never named.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Searched {
    /// The merged hits, as [`ConceptIndex::search`] answers them.
    pub hits: Vec<Hit>,
    /// The workspaces whose collection failed, in first-failure order, each once.
    pub unavailable: Vec<WorkspaceId>,
}

/// D9: several collections' hits as one list: best score first, a hit two collections hold (a
/// project in two workspaces) kept once, at its best score, and cut to `limit`. Ties keep the
/// order of `lists`.
#[must_use]
pub fn merge_hits(lists: Vec<Vec<Hit>>, limit: u64) -> Vec<Hit> {
    let mut hits: Vec<Hit> = lists.into_iter().flatten().collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = HashSet::new();
    hits.retain(|hit| {
        seen.insert((
            hit.point_type,
            hit.owner,
            hit.document.clone(),
            hit.snippet.clone(),
            // MOD-112 M3 D12: two events of one step can share a snippet.
            hit.about.clone(),
        ))
    });
    hits.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    hits
}

/// D9, MOD-159 M1 R2: each searched collection's answer (a missing one has none) as one. A
/// collection that failed (a stale one, another embedder's) is logged and skipped while another
/// answers, so one bad `htui_ws_*` does not fail every search. A failure is the answer only when
/// no workspace collection answered: the global one, empty on most boxes, never stands in for a
/// workspace (`concepts::combine`'s rule for the CLI). When one answered, each failed workspace
/// collection is named in [`Searched::unavailable`] (MOD-112 M4 D10); the global one never is.
fn partial_answer(
    answers: Vec<(String, Result<Vec<Hit>, String>)>,
    limit: u64,
) -> Result<Searched, String> {
    let mut lists = Vec::with_capacity(answers.len());
    let mut failed = Vec::new();
    let mut a_workspace_answered = false;
    for (collection, answer) in answers {
        match answer {
            Ok(hits) => {
                a_workspace_answered |= matches!(
                    IndexedCollection::parse(&collection),
                    Some(IndexedCollection::Workspace(_))
                );
                lists.push(hits);
            }
            Err(err) => failed.push((collection, err)),
        }
    }
    if !a_workspace_answered && let Some((_, first)) = failed.first() {
        return Err(first.clone());
    }
    let mut unavailable = Vec::new();
    for (collection, err) in failed {
        tracing::warn!(collection, %err, "concepts search skipped a collection that failed");
        if let Some(IndexedCollection::Workspace(ws)) = IndexedCollection::parse(&collection)
            && !unavailable.contains(&ws)
        {
            unavailable.push(ws);
        }
    }
    Ok(Searched {
        hits: merge_hits(lists, limit),
        unavailable,
    })
}

/// [`DeleteGuard`] made object-safe for [`ConceptIndex::sync`] (MOD-159 M1 plan D6): asked
/// before each project's one delete batch; `false` stops the sync there, nothing deleted.
/// [`Unguarded`] always answers `true`; [`LeaseRenewal`] renews a collection's lease.
pub trait DeleteGuardDyn: Send + Sync {
    /// Whether the sync may delete now.
    fn before_delete(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
}

impl DeleteGuardDyn for Unguarded {
    fn before_delete(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }
}

/// A [`DeleteGuardDyn`] as the [`DeleteGuard`] `Indexer::sync` takes.
struct Guarded<'a>(&'a dyn DeleteGuardDyn);

impl DeleteGuard for Guarded<'_> {
    async fn before_delete(&self) -> Result<bool, StoreError> {
        self.0.before_delete().await
    }
}

/// D6's guard under a lease: renews `collection`'s lease for `owner` before each delete batch,
/// and stops the sync when the renewal touches nothing (another owner took it).
#[derive(Debug)]
pub struct LeaseRenewal {
    /// The store the lease lives in.
    pub backend: Backend,
    /// The collection whose lease is renewed.
    pub collection: IndexedCollection,
    /// The holder's token.
    pub owner: Uuid,
    /// The TTL each renewal stamps.
    pub ttl: TimeDelta,
}

impl DeleteGuardDyn for LeaseRenewal {
    fn before_delete(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(
            self.backend
                .renew_indexer_lease(&self.collection, self.owner, self.ttl),
        )
    }
}

/// The index seam (D230): object-safe, where `VectorStore` (`async fn`s) is not. Errors are display
/// strings: they are only ever shown.
pub trait ConceptIndex: Send + Sync {
    /// Hybrid search of the collections `within` names (MOD-159 M1 plan D9), scoped to
    /// `query.projects`: a missing collection adds nothing, and the hits are [`merge_hits`]'
    /// merge.
    fn search(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Vec<Hit>, String>>;
    /// [`ConceptIndex::search`] with the workspaces whose collection failed while another
    /// workspace's answered (MOD-112 M4 D10): a failure is the answer only when no workspace
    /// collection answered, and the global collection is never named. The default is `search`'s
    /// hits with none named; an index that reads several collections overrides it.
    fn search_partial(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Searched, String>> {
        Box::pin(self.search(within, query).map(|answer| {
            answer.map(|hits| Searched {
                hits,
                unavailable: Vec::new(),
            })
        }))
    }
    /// `Indexer::sync` of every project of `scope` into `collection`, reading through `backend`,
    /// asking `guard` before each delete batch (D6). Takes no lease: the caller holds it.
    fn sync(
        &self,
        backend: Backend,
        collection: IndexedCollection,
        scope: Scope,
        guard: Box<dyn DeleteGuardDyn>,
    ) -> BoxFuture<'_, Result<SyncReport, String>>;
    /// MOD-158 D6: the store the `qdrant_url` row is read through from now on (`None`: offline,
    /// `--demo`, or not connected yet). An index that reads no settings ignores it.
    fn publish(&self, _store: Option<Arc<dyn UrlRow>>) {}
    /// MOD-160 D5: whether `search_concepts` is offered to a session opened now. Read once per
    /// session at `McpHost::open`, on whatever thread opens it (the store loop for a chat), so it
    /// awaits nothing. An index that reads no settings is always offered.
    fn offered(&self) -> bool {
        true
    }
    /// MOD-160 D5: this process wrote or cleared the `qdrant_url` row; the offer is read again.
    fn url_changed(&self) {}
    /// MOD-160 D9: a model-free look at the Qdrant this index searches, for Settings › Qdrant and
    /// the TUI's launch notice. `None`: nothing was probed (offline, or an index that reads no
    /// settings).
    fn check(&self) -> BoxFuture<'_, Option<QdrantCheck>> {
        Box::pin(async { None })
    }
}

/// "Postgres is not connected" for the Qdrant URL (MOD-158 D6): no store is published (offline,
/// `--demo`, or before the first connect) and no `HTUI_QDRANT_URL` override is set.
pub const URL_OFFLINE: &str = "the Qdrant URL cannot be read: Postgres is not connected";

/// D3's sentence for an override that is not a Qdrant URL. Never the value: it may hold a password.
pub(crate) fn env_url_unusable(why: QdrantUrlError) -> String {
    format!(
        "{} is not a usable Qdrant URL: {why}",
        htui_core::secret::QDRANT_URL_ENV
    )
}

/// The `HTUI_QDRANT_URL` override as a `Debug` may show it: the parsed URL, or a placeholder for
/// one that does not parse (a refused URL may hold a password, so its text is never shown).
pub(crate) fn shown_env_url(env: &QdrantEnv) -> Option<String> {
    env.url.as_deref().map(|text| {
        QdrantUrl::parse(text)
            .map_or_else(|_| "<not a usable URL>".to_owned(), |url| url.to_string())
    })
}

/// The keyring read of the Qdrant API key: [`secret::get_qdrant_api_key`] in production, a
/// closure in a test, so no case reads a keyring.
pub type KeyringRead = fn() -> htui_core::store::Result<Option<String>>;

/// MOD-158 D6: what the `qdrant_url` row is read through: the store this process is connected to.
pub trait UrlRow: Send + Sync {
    /// The row, malformed or not; `None` when there is none.
    fn qdrant_url(&self) -> BoxFuture<'_, Result<Option<StoredQdrantUrl>, StoreError>>;
}

impl UrlRow for PgStore {
    fn qdrant_url(&self) -> BoxFuture<'_, Result<Option<StoredQdrantUrl>, StoreError>> {
        Box::pin(Self::qdrant_url(self))
    }
}

/// The tests' store, and `--demo`'s should it ever publish one.
impl UrlRow for MemStore {
    fn qdrant_url(&self) -> BoxFuture<'_, Result<Option<StoredQdrantUrl>, StoreError>> {
        Box::pin(Self::qdrant_url(self))
    }
}

/// MOD-158 D4 for this process, owned (the borrowed form is [`KeyHost`]).
#[derive(Clone)]
pub enum KeySource {
    /// The TUI and the CLI verbs: this box's keyring, read per request.
    Interactive,
    /// `htui worker`: its `--qdrant-key-stdin` line when given, else the keyring, else the systemd
    /// credential `htui-qdrant-key`.
    Headless {
        /// The line read at worker start, exactly when `--qdrant-key-stdin` was given.
        stdin: Option<Zeroizing<String>>,
        /// `$CREDENTIALS_DIRECTORY`, as the worker read it at start.
        credentials_dir: Option<PathBuf>,
    },
}

impl KeySource {
    /// The borrowed form `secret::qdrant_api_key` takes.
    fn host(&self) -> KeyHost<'_> {
        match self {
            Self::Interactive => KeyHost::Interactive,
            Self::Headless {
                stdin,
                credentials_dir,
            } => KeyHost::Headless {
                stdin: stdin.as_deref().map(String::as_str),
                credentials_dir: credentials_dir.as_deref(),
            },
        }
    }
}

impl core::fmt::Debug for KeySource {
    /// [`KeyHost`]'s: whether stdin is a source, never what it holds.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&self.host(), f)
    }
}

/// Why no Qdrant settings resolved (MOD-158 D3, D4). [`Self::sentence`] is what a search, an index
/// run or a log line says.
#[derive(Debug, Clone)]
pub enum Unresolved {
    /// No override and no row: `NO_QDRANT_URL`.
    NoUrl,
    /// No store published and no override: [`URL_OFFLINE`].
    Offline,
    /// The override or the row is not a usable URL: its sentence, which names where it came from.
    Unusable(String),
    /// The row could not be read.
    Read(StoreError),
    /// The key could not be read.
    Key(QdrantKeyError),
}

impl Unresolved {
    /// The sentence shown for it.
    #[must_use]
    pub fn sentence(&self) -> String {
        match self {
            Self::NoUrl => crate::concepts::NO_QDRANT_URL.to_owned(),
            Self::Offline => URL_OFFLINE.to_owned(),
            Self::Unusable(sentence) => sentence.clone(),
            Self::Read(err) => format!("the Qdrant URL setting could not be read: {err}"),
            Self::Key(err) => err.to_string(),
        }
    }
}

impl core::fmt::Display for Unresolved {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.sentence())
    }
}

/// D3 alone: the override (an invalid one is an error, never a fallback); else the row, through
/// [`StoredQdrantUrl::usable`] (a malformed row is never "no URL"); else [`Unresolved::NoUrl`].
/// `row` is `None` when no store is published: [`Unresolved::Offline`], unless the override is set.
async fn resolve_url(env: &QdrantEnv, row: Option<&dyn UrlRow>) -> Result<QdrantUrl, Unresolved> {
    if let Some(text) = &env.url {
        return QdrantUrl::parse(text).map_err(|why| Unresolved::Unusable(env_url_unusable(why)));
    }
    let Some(row) = row else {
        return Err(Unresolved::Offline);
    };
    match row.qdrant_url().await {
        Err(err) => Err(Unresolved::Read(err)),
        Ok(None) => Err(Unresolved::NoUrl),
        Ok(Some(stored)) => stored.usable().cloned().map_err(|err| match err {
            StoreError::Backend(sentence) => Unresolved::Unusable(sentence),
            other => Unresolved::Unusable(other.to_string()),
        }),
    }
}

/// D4: `HTUI_QDRANT_API_KEY`, then `key`'s sources. A source that may touch the keyring or a file
/// is read on the blocking pool (`QdrantSnapshot::fetch`'s rule), never on an async worker.
async fn resolve_key(
    env: &QdrantEnv,
    key: &KeySource,
    keyring: KeyringRead,
) -> Result<Option<Zeroizing<String>>, Unresolved> {
    let env_key = env.api_key.clone();
    let key = key.clone();
    let read = move || {
        secret::qdrant_api_key(env_key.as_deref().map(String::as_str), key.host(), &keyring)
    };
    tokio::task::spawn_blocking(read)
        .await
        .map_err(|err| {
            Unresolved::Key(QdrantKeyError::Keyring(format!(
                "the key read stopped: {err}"
            )))
        })?
        .map_err(Unresolved::Key)
}

/// MOD-158 D3, D4, the one resolution every Qdrant user goes through (the TUI's index, the worker
/// job, `--search-items`, `--index-items`): the URL first, so a box without one reads no key.
pub(crate) async fn resolve_settings(
    env: &QdrantEnv,
    row: Option<&dyn UrlRow>,
    key: &KeySource,
    keyring: KeyringRead,
) -> Result<QdrantSettings, Unresolved> {
    let url = resolve_url(env, row).await?;
    let api_key = resolve_key(env, key, keyring).await?;
    Ok(QdrantSettings { url, api_key })
}

/// MOD-160 D5: how old a known offer may be before [`QdrantSource::offered`] asks again.
pub(crate) const OFFER_STALE_AFTER: Duration = Duration::from_secs(30);

/// MOD-160 D5: whether a Qdrant URL resolves, as last read. Shared with the spawned reads (`Arc`),
/// so a read needs no `&QdrantSource`.
#[derive(Debug, Default)]
struct Configured {
    /// `None` until first known; `tokio::time::Instant`, so a paused clock ages it.
    known: Mutex<Option<(bool, tokio::time::Instant)>>,
    /// One staleness re-read at a time (`offered()`'s single flight). A drop guard in the task
    /// clears it, so an aborted task cannot leave it set.
    reading: AtomicBool,
    /// Bumped by `publish` and `reread`. A read records only if no bump happened since it began,
    /// so a read of the old store never overwrites the new store's answer.
    generation: AtomicU64,
}

impl Configured {
    /// Known at once, with no read.
    fn known(configured: bool) -> Self {
        Self {
            known: Mutex::new(Some((configured, tokio::time::Instant::now()))),
            ..Self::default()
        }
    }

    /// The generation a read starting now belongs to.
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// A new store or a new row: every read begun before is out of date. Under the `known` lock,
    /// so no read can check the old generation and then record after the bump.
    fn bump(&self) -> u64 {
        let _known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Records `configured` for a read begun under `generation`, unless a bump came since.
    fn record(&self, generation: u64, configured: bool) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if self.generation.load(Ordering::SeqCst) == generation {
            *known = Some((configured, tokio::time::Instant::now()));
        }
    }
}

/// Clears [`Configured::reading`] when the staleness read ends, however it ends.
struct Reading(Arc<Configured>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.reading.store(false, Ordering::SeqCst);
    }
}

/// MOD-158 D6: one process's source of Qdrant settings. The slot holds the current store (`None`
/// offline, under `--demo`, or before a connect); every read takes an `Arc` clone and drops the
/// lock before any `.await`, and a publish is a pointer swap with no `.await` (`R-NF-3`).
///
/// MOD-160 D5: it also caches whether a URL resolves ([`Self::offered`]), refreshed by spawned
/// reads and by every resolution already in flight, never awaited by a reader.
pub struct QdrantSource {
    /// `HTUI_QDRANT_URL` and `HTUI_QDRANT_API_KEY`, as this process read them.
    env: QdrantEnv,
    /// The store the `qdrant_url` row is read through.
    store: RwLock<Option<Arc<dyn UrlRow>>>,
    /// Where the key comes from after the environment.
    key: RwLock<KeySource>,
    /// The keyring read of the key.
    keyring: KeyringRead,
    /// Whether a URL resolves, as last read (D5).
    configured: Arc<Configured>,
}

impl core::fmt::Debug for QdrantSource {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Not `QdrantEnv`'s own `Debug`: that prints the override unvalidated.
        f.debug_struct("QdrantSource")
            .field("env_url", &shown_env_url(&self.env))
            .field("env_key", &self.env.api_key.as_ref().map(|_| "<redacted>"))
            .field("published", &self.current().is_some())
            .field(
                "key",
                &*self.key.read().unwrap_or_else(PoisonError::into_inner),
            )
            .finish_non_exhaustive()
    }
}

impl QdrantSource {
    /// A source over `env` and `key`, nothing published, reading the keyring through
    /// [`secret::get_qdrant_api_key`]. An override in force is logged once, here, at `info` (D3);
    /// an unusable one at `warn`, without its value.
    #[must_use]
    pub fn new(env: QdrantEnv, key: KeySource) -> Self {
        if let Some(text) = &env.url {
            // Never the text of an invalid one: a refused URL may hold a password.
            match QdrantUrl::parse(text) {
                Ok(url) => tracing::info!(
                    %url,
                    "{} overrides the qdrant_url setting in this process",
                    htui_core::secret::QDRANT_URL_ENV
                ),
                // A `warn`: every search and sync will refuse until it is fixed (MOD-158 R1).
                Err(why) => tracing::warn!("{}", env_url_unusable(why)),
            }
        }
        // D5: the override wins over every row, so its verdict is known without a read.
        let configured = env.url.as_deref().map_or_else(Configured::default, |text| {
            Configured::known(QdrantUrl::parse(text).is_ok())
        });
        Self {
            env,
            store: RwLock::new(None),
            key: RwLock::new(key),
            keyring: secret::get_qdrant_api_key,
            configured: Arc::new(configured),
        }
    }

    /// The same source, reading the key's keyring through `keyring` (a test's closure).
    #[must_use]
    pub fn with_keyring(self, keyring: KeyringRead) -> Self {
        Self { keyring, ..self }
    }

    /// This process's environment, the interactive key: what a production entry point builds
    /// (blueprint P-13: never a test).
    #[must_use]
    pub fn from_process() -> Self {
        Self::new(QdrantEnv::from_process(), KeySource::Interactive)
    }

    /// The environment this source was built over.
    #[must_use]
    pub const fn env(&self) -> &QdrantEnv {
        &self.env
    }

    /// The store the row is read through from now on, then the offer (MOD-160 D5): `None` records
    /// at once with no task (the override's verdict, else `false`: offline, `--demo`); `Some`
    /// starts one read of the new store.
    pub fn publish(&self, store: Option<Arc<dyn UrlRow>>) {
        let read = store.is_some();
        *self.store.write().unwrap_or_else(PoisonError::into_inner) = store;
        let generation = self.configured.bump();
        if read {
            self.spawn_read(true);
        } else {
            let verdict = self
                .env
                .url
                .as_deref()
                .is_some_and(|text| QdrantUrl::parse(text).is_ok());
            self.configured.record(generation, verdict);
        }
    }

    /// MOD-160 D5: this process wrote or cleared the URL row: the offer is read again, now.
    pub fn reread(&self) {
        self.configured.bump();
        self.spawn_read(true);
    }

    /// MOD-160 D5: whether a Qdrant URL resolves, as last read; never awaited. Unknown answers
    /// `false` and starts a read. Older than `OFFER_STALE_AFTER`, it answers the old value and
    /// starts at most one read.
    #[must_use]
    pub fn offered(&self) -> bool {
        let known = *self
            .configured
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match known {
            None => {
                self.spawn_read(false);
                false
            }
            Some((offered, at)) => {
                if at.elapsed() >= OFFER_STALE_AFTER {
                    self.spawn_read(false);
                }
                offered
            }
        }
    }

    /// The read behind `publish`, `reread` and `offered`, on a task of its own: the URL alone
    /// (never the key), over the current store, recorded under the generation it began in. With
    /// no runtime it starts nothing and the flag stays as it was. Unforced, it is the single
    /// flight's: none starts while another runs.
    fn spawn_read(&self, forced: bool) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let guard = if forced {
            None
        } else if self
            .configured
            .reading
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(Reading(Arc::clone(&self.configured)))
        } else {
            return;
        };
        let generation = self.configured.generation();
        let env = QdrantEnv {
            url: self.env.url.clone(),
            api_key: None,
        };
        let store = self.current();
        let configured = Arc::clone(&self.configured);
        runtime.spawn(async move {
            let _guard = guard;
            let resolved = resolve_url(&env, store.as_deref()).await;
            if let Err(why) = &resolved {
                tracing::debug!(%why, "search_concepts is not offered");
            }
            configured.record(generation, resolved.is_ok());
        });
    }

    /// Where the key comes from from now on (`htui worker`: [`KeySource::Headless`]).
    pub fn set_key_source(&self, key: KeySource) {
        *self.key.write().unwrap_or_else(PoisonError::into_inner) = key;
    }

    /// The published store, its lock already dropped.
    fn current(&self) -> Option<Arc<dyn UrlRow>> {
        self.store
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// D3 alone: the worker's `search_concepts` gate (D7, Q3).
    ///
    /// # Errors
    /// [`Unresolved`]: no URL, offline, an unusable override or row, or an unreadable row.
    pub async fn url(&self) -> Result<QdrantUrl, Unresolved> {
        let generation = self.configured.generation();
        let store = self.current();
        let url = resolve_url(&self.env, store.as_deref()).await;
        self.configured.record(generation, url.is_ok());
        url
    }

    /// D3 and D4, read now: a URL or key changed since the last call applies to this one.
    ///
    /// # Errors
    /// [`Unresolved`].
    ///
    /// MOD-160 D5: the URL's verdict is recorded as soon as it is known, before the key: a URL
    /// that resolves is configured even when the key cannot be read.
    pub async fn settings(&self) -> Result<QdrantSettings, Unresolved> {
        let url = self.url().await?;
        let api_key = self.api_key().await?;
        Ok(QdrantSettings { url, api_key })
    }

    /// D4 alone, read now: the key, `None` when no source holds one. The index job reads it only
    /// when a collection is due (MOD-159 M1 R2), since an interactive key may prompt a locked
    /// keyring.
    ///
    /// # Errors
    /// [`Unresolved::Key`].
    pub async fn api_key(&self) -> Result<Option<Zeroizing<String>>, Unresolved> {
        let key = self
            .key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        resolve_key(&self.env, &key, self.keyring).await
    }
}

/// How the embedding model is loaded: [`load_model`] in production, a counter in a test.
type Loader = Arc<dyn Fn() -> BoxFuture<'static, Result<RtenEmbedder, String>> + Send + Sync>;

/// The pinned files (fetched or adopted, on this task), then `RtenEmbedder::load` off the async
/// workers (D238, MOD-68 D7), on a thread of its own (`concepts::apart`): `htui worker` loads its
/// index job's model here too (H-26), and a load must not hold its exit (MOD-41 D19).
fn load_model() -> BoxFuture<'static, Result<RtenEmbedder, String>> {
    Box::pin(async {
        let files = model::ensure_model().await.map_err(|e| e.to_string())?;
        crate::concepts::apart("htui-model", move || RtenEmbedder::load(&files))
            .await
            .ok_or_else(|| "the embedding model's loader stopped".to_owned())?
            .map_err(|e| e.to_string())
    })
}

/// The production index (D238, amended at review 3 and by MOD-158 D6): settings resolved per
/// request through its [`QdrantSource`] (the `qdrant_url` row of the published store, or the
/// override, and the key), so a URL or key changed in Settings > Qdrant applies to the next search;
/// the Qdrant connection reused while the URL and key stay the same; the embedding model loaded
/// once, on the blocking pool, and shared.
pub struct QdrantIndex {
    /// The model's load: in flight, done, or failed. One at a time (review 2): a failed one is
    /// replaced by the next search's, a done one answers every later search (D238).
    load: Mutex<Option<Load>>,
    /// What loads the model.
    loader: Loader,
    /// Each collection's last connection, for the settings it was made with (review 3), and how
    /// (D4).
    connections: Connections<QdrantStore<RtenEmbedder>>,
    /// Where the settings come from (MOD-158 D6).
    source: Arc<QdrantSource>,
}

/// How a cached store was made (MOD-160 D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    /// `QdrantStore::connect`: the collection ensured (payload indexes, stamp, MOD-144 rebuild).
    Ensured,
    /// `ExistingCollection::open` (D2): read-only; never serves a sync.
    ReadOnly,
}

/// One cached connection per collection name (MOD-159 M1 plan D9), each kept for the URL and key
/// it was made with (review 3).
///
/// `QdrantStore::connect` is a round trip and five waited payload-index writes, too much to pay per
/// search. The lock is never held across an `await`: two requests that miss together both connect,
/// and the later `put` wins, which costs one spare connection and nothing else.
///
/// MOD-160 D4: the slot records how its store was made. A search opens an existing collection
/// read-only and never creates one (D2), so its store has none of what `ensure_collection` does; a
/// sync relies on that, so it takes only an ensured store and otherwise connects.
struct Connections<T> {
    /// Per collection name: the settings, how the connection was made, and the connection.
    slots: Mutex<HashMap<String, Cached<T>>>,
}

/// What [`Connections`] holds.
struct Cached<T> {
    /// The settings the connection was made with.
    settings: QdrantSettings,
    /// How (D4).
    made: Made,
    /// The connection.
    connection: Arc<T>,
}

/// Whether `a` and `b` name the same URL and key.
fn same_settings(a: &QdrantSettings, b: &QdrantSettings) -> bool {
    a.url == b.url && a.api_key.as_deref() == b.api_key.as_deref()
}

impl<T> Default for Connections<T> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
        }
    }
}

impl<T> Connections<T> {
    /// The cached connection to the collection `name` for `settings`' URL and key that `need`
    /// accepts: `ReadOnly` takes either kind, `Ensured` only an ensured one (D4).
    fn get(&self, name: &str, settings: &QdrantSettings, need: Made) -> Option<Arc<T>> {
        let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots
            .get(name)
            .filter(|cached| same_settings(&cached.settings, settings))
            .filter(|cached| need == Made::ReadOnly || cached.made == Made::Ensured)
            .map(|cached| Arc::clone(&cached.connection))
    }

    /// Caches `connection` as the collection `name`'s for `settings`. A `ReadOnly` put never
    /// replaces an `Ensured` connection for the same settings: a search racing an index run keeps
    /// the better one.
    fn put(&self, name: &str, settings: QdrantSettings, made: Made, connection: Arc<T>) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let keeps_better = made == Made::ReadOnly
            && slots.get(name).is_some_and(|cached| {
                cached.made == Made::Ensured && same_settings(&cached.settings, &settings)
            });
        if !keeps_better {
            slots.insert(
                name.to_owned(),
                Cached {
                    settings,
                    made,
                    connection,
                },
            );
        }
    }

    /// The settings stopped resolving (no URL, offline, an unusable setting): no connection, and
    /// no key it was made with, is kept for them, in any collection (MOD-158 R1, B-L1).
    fn clear(&self) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Every connection made as `made`, in any collection, goes; the others stay.
    fn clear_made(&self, made: Made) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, cached| cached.made != made);
    }

    /// [`QdrantSource::settings`]' answer, the cache cleared when it is not settings.
    fn resolved(
        &self,
        settings: Result<QdrantSettings, Unresolved>,
    ) -> Result<QdrantSettings, Unresolved> {
        if settings.is_err() {
            self.clear();
        }
        settings
    }

    /// A call on `connection` failed: the next request to its collection reconnects. A
    /// connection another request has cached since is left alone, and so is every other
    /// collection's.
    fn forget(&self, connection: &Arc<T>) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, cached| !Arc::ptr_eq(&cached.connection, connection));
    }
}

/// One load of the model, awaited by every search that overlaps it.
type Load = Shared<BoxFuture<'static, Result<RtenEmbedder, String>>>;

impl core::fmt::Debug for QdrantIndex {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("QdrantIndex").finish_non_exhaustive()
    }
}

impl Default for QdrantIndex {
    /// Over this process's environment and the interactive key (a production entry point).
    fn default() -> Self {
        Self::with_loader(load_model).with_source(Arc::new(QdrantSource::from_process()))
    }
}

impl QdrantIndex {
    /// An index with no model loaded yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An index whose model comes from `loader` (review 2: the seam a test counts loads through).
    /// Its source reads no environment (blueprint P-13): a test that needs one calls
    /// [`Self::with_source`].
    pub(crate) fn with_loader(
        loader: impl Fn() -> BoxFuture<'static, Result<RtenEmbedder, String>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            load: Mutex::new(None),
            loader: Arc::new(loader),
            connections: Connections::default(),
            source: Arc::new(QdrantSource::new(
                QdrantEnv::default(),
                KeySource::Interactive,
            )),
        }
    }

    /// The same index, its settings read through `source`.
    #[must_use]
    pub fn with_source(self, source: Arc<QdrantSource>) -> Self {
        Self { source, ..self }
    }

    /// Where its settings come from: `htui worker` publishes its store and key source here.
    #[must_use]
    pub const fn source(&self) -> &Arc<QdrantSource> {
        &self.source
    }

    /// The model, loading it on first use (F9, blueprint D245). `concepts::IndexJob::spawn` takes
    /// the worker's from here too, so its index job and `search_concepts` share one (H-26).
    pub(crate) async fn embedder(&self) -> Result<RtenEmbedder, String> {
        self.load().await
    }

    /// The load to await: the one in flight or done, else a new one (review 2).
    ///
    /// A new load is driven by a task of its own, so a superseded search aborted mid-load cancels
    /// only its wait, never the load (F9), and a load nobody awaits any more still finishes, so a
    /// failure is seen by the next search, which starts exactly one more. `tokio::sync::OnceCell`
    /// cannot say that: on a failed init it hands the init to the next queued waiter, so every
    /// search that overlapped a failing load retried it, one download after another.
    fn load(&self) -> Load {
        let mut slot = self.load.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(load) = slot.as_ref()
            && !matches!(load.peek(), Some(Err(_)))
        {
            return load.clone();
        }
        let load = (self.loader)().shared();
        tokio::spawn(load.clone().map(drop));
        *slot = Some(load.clone());
        load
    }

    /// `collection` at `settings`, over the shared model: the cached connection when it was made
    /// with the same URL and key, else a new one, cached (review 3). The worker's index job opens
    /// its stores here, so a changed URL or key reconnects them too (MOD-158 D7). It creates the
    /// collection when there is none, so only a sync connects (MOD-160 D2), and only an ensured
    /// store serves it (D4): a read-only one cached by a search is replaced.
    pub(crate) async fn connect(
        &self,
        settings: QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Arc<QdrantStore<RtenEmbedder>>, String> {
        let name = collection.name();
        if let Some(store) = self.connections.get(&name, &settings, Made::Ensured) {
            return Ok(store);
        }
        let embedder = self.embedder().await?;
        let store = QdrantStore::connect(&settings, embedder, collection)
            .await
            .map(Arc::new)
            .map_err(refusal)?;
        self.connections
            .put(&name, settings, Made::Ensured, Arc::clone(&store));
        Ok(store)
    }

    /// MOD-160 D2, a search's store of the collection `name`: Qdrant and the collection first,
    /// then the embedder check without the model (D3), then the shared model, then the store,
    /// cached read-only (D4). `Ok(None)` when the collection does not exist: an empty index, with
    /// nothing created, cached or loaded.
    async fn open_read_only(
        &self,
        settings: QdrantSettings,
        name: &str,
    ) -> Result<Option<Arc<QdrantStore<RtenEmbedder>>>, String> {
        let Some(found) = ExistingCollection::find_in(&settings, name)
            .await
            .map_err(refusal)?
        else {
            return Ok(None);
        };
        found
            .check(&model::identity(), DENSE_DIM)
            .await
            .map_err(refusal)?;
        let embedder = self.embedder().await?;
        let store = found.open(embedder).await.map(Arc::new).map_err(refusal)?;
        self.connections
            .put(name, settings, Made::ReadOnly, Arc::clone(&store));
        Ok(Some(store))
    }

    /// D9: `query` over each of `collections` in turn (each read-only, as one search was before
    /// MOD-159), answered by [`partial_answer`]. A missing collection adds nothing; a failure
    /// drops the connection it used.
    async fn search_collections(
        &self,
        settings: &QdrantSettings,
        names: &[String],
        query: &SearchQuery,
    ) -> Result<Searched, String> {
        let mut answers = Vec::with_capacity(names.len());
        for name in names {
            let store = match self.connections.get(name, settings, Made::ReadOnly) {
                Some(store) => store,
                None => match self.open_read_only(settings.clone(), name).await {
                    Ok(Some(store)) => store,
                    Ok(None) => continue,
                    Err(err) => {
                        answers.push((name.clone(), Err(err)));
                        continue;
                    }
                },
            };
            let hits = store.search(query).await.map_err(|e| {
                self.connections.forget(&store);
                e.to_string()
            });
            answers.push((name.clone(), hits));
        }
        partial_answer(answers, query.limit)
    }

    /// The worker's index job's `forget` (MOD-158 R1, B-L1): `Some(store)` after a failed sync on
    /// it, `None` when the settings did not resolve.
    pub(crate) fn forget(&self, store: Option<&Arc<QdrantStore<RtenEmbedder>>>) {
        match store {
            Some(store) => self.connections.forget(store),
            None => self.connections.clear(),
        }
    }

    /// The index job's key stopped resolving (MOD-159 M1 R2): the ensured connections a sync made
    /// go, the read-only ones a search made stay.
    pub(crate) fn forget_synced(&self) {
        self.connections.clear_made(Made::Ensured);
    }

    /// The settings, read now; a cached connection is dropped when they do not resolve.
    async fn settings(&self) -> Result<QdrantSettings, String> {
        self.connections
            .resolved(self.source.settings().await)
            .map_err(|why| why.sentence())
    }
}

/// A failed Qdrant call as the error a user reads ([`crate::concepts::qdrant_refusal`]).
fn refusal(err: StoreError) -> String {
    format!("{:#}", crate::concepts::qdrant_refusal(err))
}

// Settings before the model, in both: a box with no URL fails in microseconds without downloading
// anything. A search then asks Qdrant and the collection before the model too, and never creates
// one (MOD-160 D2); a sync connects, which does. Any failure drops the connection it used, so the
// next request reconnects: telling a dropped connection from a refused query would mean parsing the
// client's errors, and a spare reconnect after a refusal costs what every request cost before the
// cache (review 3).
impl ConceptIndex for QdrantIndex {
    fn search(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Vec<Hit>, String>> {
        Box::pin(
            self.search_partial(within, query)
                .map(|answer| answer.map(|searched| searched.hits)),
        )
    }

    fn search_partial(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Searched, String>> {
        Box::pin(async move {
            let settings = self.settings().await?;
            let mut names: Vec<String> = match within {
                SearchIn::Workspaces(workspaces) => workspaces
                    .into_iter()
                    .map(|ws| IndexedCollection::Workspace(ws).name())
                    .collect(),
                SearchIn::Everywhere => vector::workspace_collections(&settings)
                    .await
                    .map_err(refusal)?
                    .iter()
                    .map(IndexedCollection::name)
                    .collect(),
            };
            names.push(IndexedCollection::Global.name());
            self.search_collections(&settings, &names, &query).await
        })
    }

    fn sync(
        &self,
        backend: Backend,
        collection: IndexedCollection,
        scope: Scope,
        guard: Box<dyn DeleteGuardDyn>,
    ) -> BoxFuture<'_, Result<SyncReport, String>> {
        Box::pin(async move {
            let settings = self.settings().await?;
            let store = self.connect(settings, &collection).await?;
            Indexer::sync(&backend, &scope, &*store, &Guarded(&*guard))
                .await
                .map_err(|e| {
                    self.connections.forget(&store);
                    e.to_string()
                })
        })
    }

    fn publish(&self, store: Option<Arc<dyn UrlRow>>) {
        self.source.publish(store);
    }

    fn offered(&self) -> bool {
        self.source.offered()
    }

    fn url_changed(&self) {
        self.source.reread();
    }

    /// MOD-159 M1 plan D11: probes `htui_global`, the one collection every box shares; a
    /// missing one is `NoCollection`, as an empty Qdrant is.
    fn check(&self) -> BoxFuture<'_, Option<QdrantCheck>> {
        Box::pin(async move { check_qdrant(&self.source, &IndexedCollection::Global.name()).await })
    }
}

/// The process's one production index (MOD-11 T7, H-26): [`ConceptsRuntime::production`] and
/// `mcp_search::production` both search it, so the TUI's concepts search and the MCP tool
/// `search_concepts` share one embedding model (133 MB, MOD-68) and one cached Qdrant connection.
/// Built on first use; building it loads nothing.
///
/// Production only: its settings come from this process's environment (`HTUI_QDRANT_*`,
/// [`QdrantSource::from_process`]), which an hr sandbox sets and a host does not, so no test may
/// search or sync through it (blueprint P-13, MOD-158 R1 B-L7). Tests build a [`QdrantIndex`] with
/// [`QdrantIndex::with_source`] over a `QdrantEnv` literal, or a `MemIndex`.
#[must_use]
pub fn shared_index() -> Arc<dyn ConceptIndex> {
    shared_qdrant()
}

/// [`shared_index`] as itself: `concepts::IndexJob::spawn` takes the worker's model from it, so
/// `htui worker`'s index job and its `search_concepts` load the model once (H-26).
#[must_use]
pub fn shared_qdrant() -> Arc<QdrantIndex> {
    static SHARED: OnceLock<Arc<QdrantIndex>> = OnceLock::new();
    Arc::clone(SHARED.get_or_init(|| Arc::new(QdrantIndex::new())))
}

/// MOD-160 D9: what one model-free look at this process's Qdrant says. The worker's start line,
/// Settings › Qdrant and the TUI's launch notice (both through `StoreRequest::ProbeQdrant`) all
/// read it, so every surface says the same states in the same words. No variant carries the API
/// key: each sentence is an [`Unresolved`] sentence or a [`Probe`]'s, and neither ever holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QdrantCheck {
    /// No URL, or an unusable one: [`Unresolved`]'s sentence.
    NotConfigured(String),
    /// Unreachable, or an embedder mismatch: the probe's sentence.
    Unavailable(String),
    /// The `qdrant_url` row or this box's key could not be read, so Qdrant was never contacted:
    /// [`Unresolved`]'s sentence (MOD-160 R1: never said to be unreachable).
    Unreadable(String),
    /// Refused while this box has a key: the sentence.
    KeyRefused(String),
    /// Refused, and no key from any source.
    NoKey(String),
    /// Answered without any key (Q4): an info line, not a warning.
    Keyless,
    /// Answered with a key, or nothing to say.
    Ready,
}

impl QdrantCheck {
    /// The verdict on `resolved` settings and the `probe` made with them: `None` when nothing was
    /// probed (offline, or no probe). An empty Qdrant (`NoCollection`) is no warning: the index is
    /// built by the next sync.
    pub(crate) fn of(
        resolved: Result<&QdrantSettings, &Unresolved>,
        probe: Option<&Probe>,
    ) -> Option<Self> {
        let settings = match resolved {
            Err(why @ (Unresolved::NoUrl | Unresolved::Unusable(_))) => {
                return Some(Self::NotConfigured(why.sentence()));
            }
            Err(Unresolved::Offline) => return None,
            Err(why @ (Unresolved::Read(_) | Unresolved::Key(_))) => {
                return Some(Self::Unreadable(why.sentence()));
            }
            Ok(settings) => settings,
        };
        let keyed = settings.api_key.is_some();
        Some(match probe? {
            Probe::Ready | Probe::NoCollection if keyed => Self::Ready,
            Probe::Ready | Probe::NoCollection => Self::Keyless,
            Probe::Unreachable(sentence) | Probe::Mismatch(sentence) => {
                Self::Unavailable(sentence.clone())
            }
            Probe::Refused(sentence) if keyed => Self::KeyRefused(sentence.clone()),
            Probe::Refused(sentence) => Self::NoKey(sentence.clone()),
        })
    }

    /// The warning state in words; `None` for [`Self::Keyless`] and [`Self::Ready`].
    #[must_use]
    pub const fn state(&self) -> Option<&'static str> {
        match self {
            Self::NotConfigured(_) => Some("no Qdrant is configured"),
            Self::Unavailable(_) => Some("Qdrant is unreachable or refuses the collection"),
            Self::Unreadable(_) => Some("this box cannot read the Qdrant settings"),
            Self::KeyRefused(_) => Some("the Qdrant refused this box's API key"),
            Self::NoKey(_) => Some("this box lacks the Qdrant API key"),
            Self::Keyless | Self::Ready => None,
        }
    }

    /// `"{state}: {cause}"` for the five warnings; `None` for [`Self::Keyless`] and
    /// [`Self::Ready`].
    #[must_use]
    pub fn warning(&self) -> Option<String> {
        let (Self::NotConfigured(cause)
        | Self::Unavailable(cause)
        | Self::Unreadable(cause)
        | Self::KeyRefused(cause)
        | Self::NoKey(cause)) = self
        else {
            return None;
        };
        self.state().map(|state| format!("{state}: {cause}"))
    }

    /// The info line (Q4), for [`Self::Keyless`] only.
    #[must_use]
    pub const fn info(&self) -> Option<&'static str> {
        match self {
            Self::Keyless => Some("this Qdrant answers without an API key"),
            _ => None,
        }
    }
}

/// MOD-160 D9: `source`'s settings, then [`vector::probe`] of `collection` when they resolve. Loads
/// no model, creates nothing, and is bounded by `vector::PROBE_TIMEOUT`. `None` when nothing was
/// probed (offline).
pub(crate) async fn check_qdrant(source: &QdrantSource, collection: &str) -> Option<QdrantCheck> {
    let resolved = source.settings().await;
    let probe = match &resolved {
        Ok(settings) => Some(vector::probe(settings, collection).await),
        Err(_) => None,
    };
    QdrantCheck::of(resolved.as_ref(), probe.as_ref())
}

/// A [`ConceptIndex`] over `MemVectorStore`s (D230): ranks by shared terms, needs no model. One
/// fake per collection name (MOD-159 M1 plan D9), made by the first sync or [`MemIndex::store`]
/// as `connect` creates a Qdrant collection. It can be told to fail every call, and to wait
/// before answering, for the error and supersede cases.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct MemIndex {
    /// The fakes the calls go to, by collection name.
    stores: Mutex<HashMap<String, Arc<vector::MemVectorStore>>>,
    /// What every call answers instead, when set.
    failure: Option<String>,
    /// The collections, by name, whose search fails (a stale or mismatched collection).
    failing_in: HashSet<String>,
    /// How long every call sleeps first, when set.
    delay: Option<Duration>,
    /// What a probe answers (MOD-160 D9); `None`: nothing probed.
    check: Option<QdrantCheck>,
}

#[cfg(any(test, feature = "testkit"))]
impl MemIndex {
    /// An empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every call answers `Err(message)` (after the delay, if any).
    #[must_use]
    pub fn failing(self, message: impl Into<String>) -> Self {
        Self {
            failure: Some(message.into()),
            ..self
        }
    }

    /// A search of `collection` fails, with a message naming it; the other collections answer.
    #[must_use]
    pub fn failing_in(mut self, collection: &IndexedCollection) -> Self {
        self.failing_in.insert(collection.name());
        self
    }

    /// Every call sleeps `by` first (`tokio::time::sleep`, so a paused clock advances it).
    #[must_use]
    pub fn delayed(self, by: Duration) -> Self {
        Self {
            delay: Some(by),
            ..self
        }
    }

    /// A probe answers `check` (after the delay; the failure does not apply to it).
    #[must_use]
    pub fn with_check(self, check: QdrantCheck) -> Self {
        Self {
            check: Some(check),
            ..self
        }
    }

    /// `collection`'s fake, made empty when it has none yet: for a test's setup and assertions.
    #[must_use]
    pub fn store(&self, collection: &IndexedCollection) -> Arc<vector::MemVectorStore> {
        self.named(&collection.name())
    }

    /// The fake of the collection `name`, made when missing.
    fn named(&self, name: &str) -> Arc<vector::MemVectorStore> {
        let mut stores = self.stores.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(stores.entry(name.to_owned()).or_default())
    }

    /// The fake of the collection `name`, `None` when it was never made (a missing collection).
    fn existing(&self, name: &str) -> Option<Arc<vector::MemVectorStore>> {
        self.stores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    /// Every workspace collection made so far, by name: what Qdrant would list (D9).
    fn workspace_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .stores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .filter(|name| {
                matches!(
                    IndexedCollection::parse(name),
                    Some(IndexedCollection::Workspace(_))
                )
            })
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    /// Indexes `scope` through `backend` into `collection` directly, as a test's setup.
    ///
    /// # Panics
    /// If the sync fails, which `MemVectorStore` never does over a memory backend.
    pub async fn seed(
        &self,
        collection: &IndexedCollection,
        backend: &Backend,
        scope: &Scope,
    ) -> SyncReport {
        Indexer::sync(backend, scope, &*self.store(collection), &Unguarded)
            .await
            .expect("a memory index over a memory backend never fails")
    }

    /// The configured wait, then the configured failure, if any.
    async fn pause(&self) -> Result<(), String> {
        if let Some(by) = self.delay {
            tokio::time::sleep(by).await;
        }
        self.failure.clone().map_or(Ok(()), Err)
    }
}

#[cfg(any(test, feature = "testkit"))]
impl ConceptIndex for MemIndex {
    fn search(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Vec<Hit>, String>> {
        Box::pin(
            self.search_partial(within, query)
                .map(|answer| answer.map(|searched| searched.hits)),
        )
    }

    fn search_partial(
        &self,
        within: SearchIn,
        query: SearchQuery,
    ) -> BoxFuture<'_, Result<Searched, String>> {
        Box::pin(async move {
            self.pause().await?;
            let mut names: Vec<String> = match within {
                SearchIn::Workspaces(workspaces) => workspaces
                    .into_iter()
                    .map(|ws| IndexedCollection::Workspace(ws).name())
                    .collect(),
                SearchIn::Everywhere => self.workspace_names(),
            };
            names.push(IndexedCollection::Global.name());
            let mut answers = Vec::with_capacity(names.len());
            for name in names {
                if let Some(store) = self.existing(&name) {
                    let answer = if self.failing_in.contains(&name) {
                        Err(format!("qdrant: {name}: planted failure"))
                    } else {
                        store.search(&query).await.map_err(|e| e.to_string())
                    };
                    answers.push((name, answer));
                }
            }
            partial_answer(answers, query.limit)
        })
    }

    fn sync(
        &self,
        backend: Backend,
        collection: IndexedCollection,
        scope: Scope,
        guard: Box<dyn DeleteGuardDyn>,
    ) -> BoxFuture<'_, Result<SyncReport, String>> {
        Box::pin(async move {
            self.pause().await?;
            let store = self.store(&collection);
            Indexer::sync(&backend, &scope, &*store, &Guarded(&*guard))
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn check(&self) -> BoxFuture<'_, Option<QdrantCheck>> {
        Box::pin(async move {
            // The wait applies; a configured failure is a search's or a sync's, not a probe's.
            let _ = self.pause().await;
            self.check.clone()
        })
    }
}

/// The box `backend` speaks for, the holder a lease names (MOD-159 M1 plan D12): Postgres's
/// registered box online, the memory store's own (the demo has one); `None` when there is none.
async fn this_box(backend: &Backend) -> Option<BoxId> {
    if let Some(pg) = backend.writable() {
        return Some(pg.this_box());
    }
    backend
        .box_info()
        .await
        .ok()
        .flatten()
        .map(|info| info.box_id)
}

/// `Ctrl+R` under `scope`'s workspace collection lease (MOD-159 M1 plan D12, R2). A lease the
/// runtime's token (`job_owner`) holds, its index job's, renews: the sync runs under it and it is
/// kept. Otherwise the press goes through [`take_or_request_pass`] under the runtime's press token
/// (`press_owner`, never the job's, MOD-159 M3 plan D7), so the job, beating meanwhile, finds the
/// lease held instead of sharing it: a lease free or already the presses' is synced under and let
/// go of after the sync (a press aborted half-way, superseded or quit, leaves it to the next press,
/// which takes it back as its own, or to the TUI's exit, which lets it go); a live holder is asked
/// for a pass ([`IndexOutcome::Requested`]); one that could not be asked is
/// [`IndexOutcome::HeldBy`]. Neither syncs anything. The sync renews the lease before each delete
/// batch ([`LeaseRenewal`]).
async fn index_under_lease(
    index: &dyn ConceptIndex,
    backend: Backend,
    scope: Scope,
    job_owner: Uuid,
    press_owner: Uuid,
) -> Result<IndexOutcome, String> {
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let Some(box_id) = this_box(&backend).await else {
        return Err(NO_BOX_IDENTITY.to_owned());
    };
    let ttl = LeaseTimes::from_app(&backend.app_settings().await.unwrap_or_default()).ttl;
    let the_jobs = backend
        .renew_indexer_lease(&collection, job_owner, ttl)
        .await
        .map_err(|e| e.to_string())?;
    let owner = if the_jobs {
        job_owner
    } else {
        match take_or_request_pass(&backend, &collection, box_id, press_owner, ttl)
            .await
            .map_err(|e| e.to_string())?
        {
            LeaseTurn::Requested(lease) => return Ok(IndexOutcome::Requested(lease)),
            LeaseTurn::Held(lease) => return Ok(IndexOutcome::HeldBy(lease)),
            // Free, or a superseded press's left under the same token: the press holds it now.
            LeaseTurn::Ours => press_owner,
        }
    };
    let guard = LeaseRenewal {
        backend: backend.clone(),
        collection,
        owner,
        ttl,
    };
    let synced = index
        .sync(backend.clone(), collection, scope, Box::new(guard))
        .await;
    if !the_jobs {
        // This one lease, compare-and-set on the press's token: nothing of the job's.
        if let Err(err) = backend.release_indexer_lease(&collection, owner).await {
            tracing::warn!(%err, %collection, "the Ctrl+R lease was not let go; it lapses");
        }
    }
    synced.map(IndexOutcome::Synced)
}

/// What [`ConceptsRuntime::serve`] decided (the `RunServed` shape, blueprint D243).
#[derive(Debug)]
pub enum ConceptsServed {
    /// Answer with this reply, now.
    Reply(StoreReply),
    /// A task of the runtime answers the request, exactly once.
    Deferred,
}

/// Serves `SearchConcepts`, `IndexConcepts` and `ProbeQdrant` on tasks of their own, inside the
/// store worker's loop beside `AgentRuntime` and `RunRuntime` (D231). One task per
/// `(origin, request kind)`: a newer request of the same kind from the same view aborts the older
/// one, whose answer the shell would drop anyway. A search never aborts an index run: they are
/// different kinds.
pub struct ConceptsRuntime {
    /// The index every task searches and writes.
    index: Arc<dyn ConceptIndex>,
    /// The task of each `(origin, request kind)`, keyed as `App::latest` is.
    tasks: HashMap<(Origin, Discriminant<StoreRequest>), JoinHandle<()>>,
    /// What [`Self::publish`] last handed the index (MOD-158 R1, B-L2).
    published: Published,
    /// This process's indexer-lease token (MOD-159 M1 plan D5), its index job's: `Ctrl+R` renews
    /// a lease the job holds under it, and takes a free one under [`Self::press_owner`] (R2).
    owner: Uuid,
    /// Every `Ctrl+R` press's indexer-lease token (MOD-159 M3 plan D7), one per runtime and never
    /// [`Self::owner`]: a press superseded half-way leaves its lease under it, so the next press
    /// takes it back as its own, and [`Self::stop_index_job`] lets go of what it still holds.
    press_owner: Uuid,
    /// The tasks [`Self::shutdown`] aborted, awaited by [`Self::stop_index_job`] before it lets go
    /// of the presses' leases, so none is taken again after the release.
    aborted: Vec<JoinHandle<()>>,
    /// The TUI's index job ([`Self::with_index_job`]), `None` when this runtime runs none.
    job: Option<JobSlot>,
}

/// The TUI's index job (MOD-159 M1 plan D8): the index it runs over, the job over the writable
/// store last published, if any, and the stops of the jobs before it.
struct JobSlot {
    /// The process's shared index, so the job and the overlay's search load one model.
    index: Arc<QdrantIndex>,
    /// The job running now.
    running: Option<crate::concepts::IndexJob<PgStore>>,
    /// Every earlier job's stop, chained, until it is done (MOD-159 M1 R2): kept across a `None`
    /// publish, so a job started after going offline and back still waits for the release of the
    /// one before, which lets go of every lease of the same token.
    stopping: Option<Stopping>,
}

/// Earlier jobs' stops, awaited by the next job's first beat and by
/// [`ConceptsRuntime::stop_index_job`].
type Stopping = Shared<BoxFuture<'static, ()>>;

/// How long the TUI's [`crate::concepts::IndexJob::stop`] waits for its leases to be let go
/// (MOD-159 M1 R2): the store loop's whole shutdown has `crate::SHUTDOWN` (5 s), so less than
/// `htui worker`'s [`crate::concepts::WORKER_RELEASE_WAIT`]; leases not let go lapse in the TTL.
pub const TUI_RELEASE_WAIT: Duration = Duration::from_secs(1);

/// What [`ConceptsRuntime::publish`] last handed the index, so an unchanged backend is not handed
/// over again on every iteration of the store loop.
enum Published {
    /// Nothing yet: the first publish always goes through.
    Never,
    /// No writable store (offline, the mirror, memory).
    Nothing,
    /// The store over this pool, known by its connect options' allocation. Weak, so a pool that is
    /// gone is not kept, nor its password; and while the weak lives the address is not reused, so a
    /// new pool never passes for the old one.
    Pool(Weak<dyn std::any::Any + Send + Sync>),
}

impl Published {
    /// What publishing `store` now would hand over.
    fn of(store: Option<&PgStore>) -> Self {
        store.map_or(Self::Nothing, |pg| {
            Self::Pool(Self::weak(pg.pool().connect_options()))
        })
    }

    /// The options' allocation, typed away (htui names no `sqlx` type outside its tests).
    fn weak<T: Send + Sync + 'static>(options: Arc<T>) -> Weak<dyn std::any::Any + Send + Sync> {
        let options: Arc<dyn std::any::Any + Send + Sync> = options;
        Arc::downgrade(&options)
    }

    /// Whether `self` and `other` hand the index the same thing.
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nothing, Self::Nothing) => true,
            (Self::Pool(a), Self::Pool(b)) => Weak::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl core::fmt::Debug for ConceptsRuntime {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConceptsRuntime")
            .field("tasks", &self.tasks.len())
            .finish_non_exhaustive()
    }
}

impl ConceptsRuntime {
    /// A runtime over `index`.
    #[must_use]
    pub fn new(index: Arc<dyn ConceptIndex>) -> Self {
        Self {
            index,
            tasks: HashMap::new(),
            published: Published::Never,
            owner: Uuid::now_v7(),
            press_owner: Uuid::now_v7(),
            aborted: Vec::new(),
            job: None,
        }
    }

    /// The same runtime, also running the TUI's index job (MOD-159 M1 plan D8) over the process's
    /// shared index: [`Self::publish`] starts it over each writable store it is handed, with this
    /// runtime's token (so `Ctrl+R` renews a lease the job holds), and stops it, letting go of its
    /// leases, when the store goes; [`Self::stop_index_job`] stops it at exit. Only
    /// `store_worker::spawn_hosted` asks for it: `--demo` and the memory backend have no writable
    /// store, so no job runs there, and the test harness builds runtimes without one.
    #[must_use]
    pub fn with_index_job(self) -> Self {
        self.with_index_job_over(shared_qdrant())
    }

    /// [`Self::with_index_job`] over `index`: a test's, whose settings come from a `QdrantEnv`
    /// literal (blueprint P-13).
    #[must_use]
    pub(crate) fn with_index_job_over(self, index: Arc<QdrantIndex>) -> Self {
        Self {
            job: Some(JobSlot {
                index,
                running: None,
                stopping: None,
            }),
            ..self
        }
    }

    /// The indexer-lease token `Ctrl+R` takes leases with (MOD-159 M1 plan D5, D12).
    #[must_use]
    pub const fn owner(&self) -> Uuid {
        self.owner
    }

    /// The indexer-lease token every `Ctrl+R` press takes a lease with when the index job does not
    /// hold it (MOD-159 M3 plan D7).
    #[must_use]
    pub const fn press_owner(&self) -> Uuid {
        self.press_owner
    }

    /// Over [`shared_index`]: what `store_worker::spawn_with_runtimes` builds (D231).
    ///
    /// Production only: the shared index resolves its settings over this process's environment
    /// (`HTUI_QDRANT_*`), so a test that searched through it would behave differently in an hr
    /// sandbox, which exports `HTUI_QDRANT_URL`, than on the host. Tests build
    /// [`Self::new`] over an index of their own (blueprint P-13, MOD-158 R1 B-L7).
    #[must_use]
    pub fn production() -> Self {
        Self::new(shared_index())
    }

    /// MOD-158 D6: `backend`'s writable store, or `None`, becomes what the index reads the
    /// `qdrant_url` row through. The store worker calls it at the top of every iteration, so every
    /// swap (connect, `SetDsn`, a lost server) reaches the index (blueprint P-2). Only a change is
    /// handed over: the same pool, or still no store, is skipped (MOD-158 R1, B-L2). Awaits
    /// nothing.
    pub fn publish(&mut self, backend: &Backend) {
        let store = backend.writable();
        let now = Published::of(store);
        if now.same(&self.published) {
            return;
        }
        self.published = now;
        self.index
            .publish(store.map(|pg| Arc::new(pg.clone()) as Arc<dyn UrlRow>));
        // MOD-159 M1 plan D8: the job follows the writable store. The old one stops on a task of
        // its own (this awaits nothing), after every stop before it; the next job's first beat
        // waits for them all, so no release under the same token can free a lease it has just
        // taken. The chain outlives a `None` publish (R2), for the job after going back online.
        if let Some(job) = &mut self.job {
            if let Some(old) = job.running.take() {
                let before = job.stopping.take();
                let stop = tokio::spawn(async move {
                    if let Some(before) = before {
                        before.await;
                    }
                    old.stop(TUI_RELEASE_WAIT).await;
                });
                job.stopping = Some(
                    async move {
                        let _ = stop.await;
                    }
                    .boxed()
                    .shared(),
                );
            }
            job.running = store.map(|pg| {
                crate::concepts::IndexJob::spawn_over(
                    pg.clone(),
                    Arc::clone(&job.index),
                    self.owner,
                    job.stopping.clone().map(FutureExt::boxed),
                )
            });
        }
    }

    /// MOD-159 M1 plan D8, M3 plan D7: at the TUI's exit, side by side, lets go of the `Ctrl+R`
    /// presses' leases over `backend` (after the tasks [`Self::shutdown`] aborted are gone or half
    /// of [`TUI_RELEASE_WAIT`] has passed, all within it; a failure, a timeout or an offline
    /// backend leaves them to lapse) and stops the TUI's index job, if one runs, letting go of its
    /// leases (waited for at most [`TUI_RELEASE_WAIT`]), then waits as long again at most for an earlier job's stop
    /// still in flight. The two tokens differ, so the two legs touch different rows. The store
    /// loop calls it once, when the UI is gone, after [`Self::shutdown`].
    pub async fn stop_index_job(&mut self, backend: &Backend) {
        let (aborted, press_owner) = (std::mem::take(&mut self.aborted), self.press_owner);
        let presses = async move {
            // MOD-159 M3 R1: the aborted tasks have half the wait, so one that does not end still
            // leaves the release the rest; the leg as a whole stays within the wait.
            let deadline = tokio::time::Instant::now() + TUI_RELEASE_WAIT;
            let gone = async {
                for task in aborted {
                    let _ = task.await;
                }
            };
            if tokio::time::timeout(TUI_RELEASE_WAIT / 2, gone)
                .await
                .is_err()
            {
                tracing::debug!("an aborted concepts task did not end in time");
            }
            let release = backend.release_indexer_leases(press_owner);
            match tokio::time::timeout_at(deadline, release).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::debug!(%err, "the Ctrl+R leases were not let go; they lapse");
                }
                Err(_) => tracing::debug!("the Ctrl+R leases were not let go in time; they lapse"),
            }
        };
        let job = async {
            let Some(job) = self.job.as_mut() else {
                return;
            };
            if let Some(running) = job.running.take() {
                running.stop(TUI_RELEASE_WAIT).await;
            }
            if let Some(stopping) = job.stopping.take() {
                let _ = tokio::time::timeout(TUI_RELEASE_WAIT, stopping).await;
            }
        };
        tokio::join!(presses, job);
    }

    /// MOD-160 D5: the loop wrote or cleared the `qdrant_url` row (or tried): the index reads its
    /// offer again. Awaits nothing.
    pub fn url_changed(&self) {
        self.index.url_changed();
    }

    /// Spawns the request's task and answers `Deferred`, or answers now. Awaits nothing.
    ///
    /// Not `async`: the two things it does are a `match` and a `tokio::spawn`, so the worker's
    /// `select!` arm returns having awaited nothing at all (`R-NF-3`). The backend clone is a
    /// snapshot, not the backend: it cannot perform the swap the worker owns (the preview's rule).
    pub fn serve(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
    ) -> ConceptsServed {
        self.tasks.retain(|_, task| !task.is_finished());
        let key = (
            envelope.origin.clone(),
            std::mem::discriminant(&envelope.request),
        );
        let (seq, origin) = (envelope.seq, envelope.origin.clone());
        let index = Arc::clone(&self.index);
        let replies = replies.clone();
        let task = match &envelope.request {
            StoreRequest::SearchConcepts {
                query,
                scope_row_of,
                workspace,
            } => {
                // D233: no projects is no search; the index would say `[]` too. MOD-147 M4 D8: a
                // workspace's scope row still is something to search. MOD-159 M1 D9: the nil
                // (startup) workspace has no collection to search.
                if (query.projects.is_empty() && scope_row_of.is_none())
                    || query.limit == 0
                    || workspace.as_uuid().is_nil()
                {
                    return ConceptsServed::Reply(StoreReply::Concepts(Box::new(
                        ConceptsReply::Hits {
                            query: query.clone(),
                            scope_row_of: *scope_row_of,
                            outcome: Ok(Vec::new()),
                        },
                    )));
                }
                let (backend, query, scope_row_of, workspace) =
                    (backend.clone(), query.clone(), *scope_row_of, *workspace);
                tokio::spawn(async move {
                    // MOD-147 M4 D8: widened here, off the loop; the reply keeps the request's
                    // own query and scope row (R1 M1), so the overlay matches it to its search.
                    let searched = match scope_row_of {
                        Some(workspace_id) => {
                            let members = Scope {
                                workspace_id,
                                project_ids: query.projects.clone(),
                            };
                            SearchQuery {
                                projects: workspace_search_scope(&backend, &members)
                                    .await
                                    .project_ids,
                                ..query.clone()
                            }
                        }
                        None => query.clone(),
                    };
                    let outcome = index
                        .search(SearchIn::Workspaces(vec![workspace]), searched)
                        .await;
                    let reply = ConceptsReply::Hits {
                        query,
                        scope_row_of,
                        outcome,
                    };
                    let _ = replies.send(ReplyEnvelope {
                        seq,
                        origin,
                        reply: StoreReply::Concepts(Box::new(reply)),
                    });
                })
            }
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of,
            } => {
                // MOD-159 M1 D12: the nil (startup) workspace has no collection either.
                if (scope.project_ids.is_empty() && scope_row_of.is_none())
                    || scope.workspace_id.as_uuid().is_nil()
                {
                    return ConceptsServed::Reply(StoreReply::Concepts(Box::new(
                        ConceptsReply::Indexed(Ok(IndexOutcome::Synced(SyncReport::default()))),
                    )));
                }
                let (backend, scope, scope_row_of, owner, press_owner) = (
                    backend.clone(),
                    scope.clone(),
                    *scope_row_of,
                    self.owner,
                    self.press_owner,
                );
                // MOD-159 M3 R1: every press shares one token, so the press this one supersedes
                // must be gone before this one takes: its release, still in flight, would let go
                // of the lease this press has just taken. Aborted before the spawn, awaited first.
                let superseded = self.tasks.remove(&key);
                if let Some(superseded) = &superseded {
                    superseded.abort();
                }
                tokio::spawn(async move {
                    if let Some(superseded) = superseded {
                        let _ = superseded.await;
                    }
                    // MOD-147 M4 D8: the scope row joins off the loop, as a search's does.
                    let scope = match scope_row_of {
                        Some(workspace_id) => {
                            let asked = Scope {
                                workspace_id,
                                ..scope
                            };
                            workspace_search_scope(&backend, &asked).await
                        }
                        None => scope,
                    };
                    let outcome =
                        index_under_lease(&*index, backend, scope, owner, press_owner).await;
                    let _ = replies.send(ReplyEnvelope {
                        seq,
                        origin,
                        reply: StoreReply::Concepts(Box::new(ConceptsReply::Indexed(outcome))),
                    });
                })
            }
            // MOD-160 D9: a model-free look at Qdrant, bounded by the probe's 3 s, on its own task
            // like the two above. Its answer is never `Failed`: "nothing probed" is `None`.
            StoreRequest::ProbeQdrant => tokio::spawn(async move {
                let check = index.check().await;
                let _ = replies.send(ReplyEnvelope {
                    seq,
                    origin,
                    reply: StoreReply::QdrantProbe(check),
                });
            }),
            // The loop routes only the three above here; the two runtimes' rule for anything else.
            other => {
                return ConceptsServed::Reply(StoreReply::Failed {
                    request: other.name(),
                    message: "not a concepts request".to_owned(),
                });
            }
        };
        // The previous request of this kind from this view is work whose answer the staleness
        // index is already committed to dropping. Aborting a search is safe anywhere; aborting an
        // index run half-way leaves what the next run rebuilds.
        if let Some(superseded) = self.tasks.insert(key, task) {
            superseded.abort();
        }
        ConceptsServed::Deferred
    }

    /// Harness only (`RunRuntime::settle`'s shape): awaits every task, each within `limit`, and
    /// answers how many did not finish (they are aborted).
    pub async fn settle(&mut self, limit: Duration) -> usize {
        let mut stuck = 0;
        for task in std::mem::take(&mut self.tasks).into_values() {
            let abort = task.abort_handle();
            if tokio::time::timeout(limit, task).await.is_err() {
                abort.abort();
                stuck += 1;
            }
        }
        stuck
    }

    /// The UI is gone: every task is aborted. An index run stopped half-way is safe: the next run
    /// rebuilds what it did not reach. The aborted tasks are kept for [`Self::stop_index_job`],
    /// which awaits them before it lets go of the presses' leases (MOD-159 M3 plan D7).
    pub fn shutdown(&mut self) {
        for task in std::mem::take(&mut self.tasks).into_values() {
            task.abort();
            self.aborted.push(task);
        }
    }
}

#[cfg(test)]
mod tests;
