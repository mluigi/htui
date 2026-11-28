//! `--index-items` and `--search-items`: the concepts index from the command line (MOD-34 D3,
//! `R-STO-8`).
//!
//! Both run before any terminal work, like `--set-dsn`, print to the shell and exit. Neither
//! touches the TUI's start path: a missing Qdrant URL, a Qdrant that does not answer or a
//! Postgres that does not answer is one line on stderr and a non-zero exit, and nothing else is
//! affected (`docs/ANA-19.md` §2 invariant 3). The automatic sync belongs to the headless worker
//! (MOD-41) and the agent-facing tool to the MCP server (MOD-11).
//!
//! `--index-items` connects headless (`PgStore::connect_headless`, MOD-40 plan D8): a pending
//! schema or a build below the database's target version is refused, never migrated.
//! `--search-items` reads only (MOD-92): `PgStore::connect_read_only` and
//! `vector::ExistingCollection` (the collection before the model), with the same refusals, and
//! answers through `state_cmd` with exit 3 when Postgres or Qdrant does not answer, 2 on a refusal
//! and 1 on a failure, as lines or (`--json`) one document.
//!
//! Both work per workspace (MOD-159 M1): each workspace has its own Qdrant collection
//! (`htui_ws_<uuid>`) and there is one global one (`htui_global`). `--index-items` indexes a
//! collection only under its `indexer_lease` row, and says which box holds one it cannot take;
//! `--search-items` reads each workspace's collection and the global one, and names a workspace
//! whose collection is missing or refused.
//!
//! The background sync (MOD-41 plan D19, MOD-158 D7, MOD-159 M1 plan D7) lives here too:
//! [`IndexJob`] runs [`index_job`] in `htui worker` and in the TUI while it is online. Every beat
//! (the run lease's refresh) it resolves the Qdrant URL, takes or renews the lease of every
//! collection, and reconciles each one it holds at start and then every [`sync_interval`].
//! Between reconciles (MOD-159 M2) it indexes, every [`INCREMENTAL_CYCLE`], only the rows and
//! notes written since its last pass of that collection, pulled back by [`overlap_window`], and
//! the item runs' transcript events past each step's last read one (MOD-112 M3).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::{
    BoxId, EventKind, IndexChanges, IndexCursor, IndexedCollection, IndexerLease, LeaseTake,
    LeaseTurn, ProjectId, RequirementState, Resolution, Scope, StepId,
};
use htui_core::store::{
    IndexChangesStore, IndexerLeaseStore, MemStore, MemoryNeighbourStore, ReadStore, StoreError,
    take_or_request_pass,
};
use htui_orch::recover::LeaseTimes;
use htui_store::embed::DenseEmbedder;
use htui_store::embed::RtenEmbedder;
use htui_store::model;
use htui_store::pg::{CONNECT_TIMEOUT, PoolSize};
use htui_store::qdrant_settings::QdrantSettings;
use htui_store::secret::QdrantEnv;
use htui_store::vector::{
    self, EMBEDDER_MISMATCH, ExistingCollection, Hit, HitAbout, LEGACY_COLLECTION, PointType,
    QdrantStore, SearchQuery, VectorStore, is_embedder_mismatch, is_qdrant_refused,
    is_query_embed_failure,
};
use htui_store::vector_sync::{DeleteGuard, Indexer, SyncReport, workspace_search_scope};
use htui_store::{HeadlessError, Identity, PgStore, identity, secret};
use serde_json::Value;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::concepts_worker::{self, KeySource, QdrantIndex, merge_hits};
use crate::state_cmd::{
    self, Answer, ErrorCode, Failure, IndexAnswer, Kind, Outcome, SearchAnswer, StateExit,
};

/// Options of `--search-items`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    /// The query text.
    pub query: String,
    /// Restrict to one project, by slug.
    pub project: Option<String>,
    /// Decisions only (ANA-11 §4.2): items closed as [`DECISION_RESOLUTIONS`], and their documents.
    pub decisions: bool,
    /// Most hits printed.
    pub limit: u64,
    /// `--cwd`: only the project whose repository, registered on this box, holds this path
    /// (MOD-92); a path in no repository but inside a workspace folder of this box searches that
    /// workspace (MOD-145 OQ-1).
    pub cwd: Option<PathBuf>,
    /// `--json`: one versioned document instead of lines (MOD-92).
    pub json: bool,
}

/// Hits `--search-items` prints when `--limit` is not given.
pub const DEFAULT_LIMIT: u64 = 10;

/// The resolutions `--decisions` keeps (MOD-50 D223, maintainer): an item closed as withdrawn
/// ("dropped without a decision"), duplicate or superseded records no decision in force, and a
/// done item that was never closed out has none yet. Requirements carry no resolution, so they are
/// left out too.
pub const DECISION_RESOLUTIONS: [Resolution; 3] = [
    Resolution::Done,
    Resolution::Concluded,
    Resolution::Rejected,
];

/// The search both front ends send (MOD-64 D239): `text` in `projects`, narrowed to decisions (items
/// closed as one of [`DECISION_RESOLUTIONS`], and their documents) when `decisions` is set, at most
/// `limit` hits. No type or status filter: `--search-items` has none either.
#[must_use]
pub fn query(text: &str, projects: Vec<ProjectId>, decisions: bool, limit: u64) -> SearchQuery {
    SearchQuery {
        text: text.to_owned(),
        projects,
        types: Vec::new(),
        statuses: Vec::new(),
        resolutions: if decisions {
            DECISION_RESOLUTIONS.to_vec()
        } else {
            Vec::new()
        },
        limit,
    }
}

/// The sentence a search or an index run refuses with when no Qdrant URL is set (MOD-158 D3: no
/// `HTUI_QDRANT_URL` override and no `qdrant_url` row).
pub(crate) const NO_QDRANT_URL: &str =
    "no Qdrant URL is set; set one in Settings > Qdrant or with `htui --set-qdrant-url`";

/// The sentence every verb that needs the keyring's DSN refuses with when none is stored.
pub(crate) const NO_DSN: &str = "no Postgres DSN is stored; run `htui --set-dsn` first";

/// `--index-items`' connect: headless, because it writes the index by design. `--search-items`
/// does not come here (MOD-92: it reads only). MOD-158 D8's order: the DSN, the connect, the
/// Qdrant URL (the override or the row) and key. The model and Qdrant come after, per collection
/// and only for one whose lease the run takes ([`CliIndex`], MOD-159 M1 plan D12).
async fn open() -> anyhow::Result<(PgStore, QdrantSettings)> {
    let Some(dsn) = secret::get_dsn()? else {
        bail!("{NO_DSN}");
    };
    let identity = identity::load_or_mint(&identity::config_root()?)?;
    let pg = PgStore::connect_headless(&dsn, &identity, CONNECT_TIMEOUT, PoolSize::TUI)
        .await
        .map_err(headless_refusal)?;
    let settings = concepts_worker::resolve_settings(
        &QdrantEnv::from_process(),
        Some(&pg),
        &KeySource::Interactive,
        secret::get_qdrant_api_key,
    )
    .await
    .map_err(|why| anyhow::anyhow!("{why}"))?;
    Ok((pg, settings))
}

/// `--index-items`' [`JobIndex`] (MOD-159 M1 plan D12): the model loaded when the first collection
/// is opened, so a run that takes no lease loads none, and each collection connected, and so
/// created, with it.
#[derive(Default)]
struct CliIndex {
    /// The model, once a collection needed it.
    embedder: tokio::sync::OnceCell<RtenEmbedder>,
}

impl JobIndex for CliIndex {
    type Store = QdrantStore<RtenEmbedder>;

    async fn open(
        &self,
        settings: QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Arc<Self::Store>, String> {
        let embedder = self
            .embedder
            .get_or_try_init(load_embedder)
            .await
            .map_err(|err| format!("{err:#}"))?;
        QdrantStore::connect(&settings, embedder.clone(), collection)
            .await
            .map(Arc::new)
            .map_err(|err| format!("{:#}", qdrant_refusal(err)))
    }

    fn forget(&self, _: Option<&Arc<Self::Store>>) {}

    fn forget_synced(&self) {}

    async fn drop_legacy(&self, settings: &QdrantSettings) -> Result<bool, String> {
        drop_legacy(settings).await
    }
}

/// MOD-159 M1 plan D10: drops the one shared collection every htui wrote before each workspace
/// had its own ([`LEGACY_COLLECTION`]); `true` when it existed.
async fn drop_legacy(settings: &QdrantSettings) -> Result<bool, String> {
    vector::drop_collection_named(settings, LEGACY_COLLECTION)
        .await
        .map_err(|err| format!("{:#}", qdrant_refusal(err)))
}

/// The embedding model, downloaded first if this box has none. Said on stderr only when a download
/// happens: these commands' log goes nowhere without `--log`, and 133 MB is otherwise a silent
/// pause (review L4); stdout stays the command's.
async fn load_embedder() -> anyhow::Result<RtenEmbedder> {
    let files = model::ensure_model_noting(|line| eprintln!("{line}"))
        .await
        .context("cannot load the embedding model")?;
    tokio::task::spawn_blocking(move || RtenEmbedder::load(&files))
        .await
        .context("the embedding model's loader stopped")?
        .context("cannot load the embedding model")
}

/// A failed `QdrantStore::connect` as the error a user reads, at all three sites that connect
/// (review L3): "cannot reach Qdrant" above everything but an embedder mismatch and a refused API
/// key (review R1 M2), which Qdrant answered and which name their own remedy.
pub(crate) fn qdrant_refusal(err: StoreError) -> anyhow::Error {
    if is_embedder_mismatch(&err) || is_qdrant_refused(&err) {
        anyhow::Error::new(err)
    } else {
        anyhow::Error::new(err).context("cannot reach Qdrant")
    }
}

/// A headless connect's refusal as the line a user reads (MOD-40 plan D8's sentences, byte for
/// byte). `--index-items` exits 1 with it, `htui worker` exits 2 (MOD-41 plan D14).
pub fn headless_refusal(err: HeadlessError) -> anyhow::Error {
    match err {
        HeadlessError::MigrationsPending(n) => {
            anyhow::anyhow!("{n} schema migration(s) are pending; start `htui` once to apply them")
        }
        HeadlessError::Store(err) => {
            let context = store_context(&err);
            anyhow::Error::new(err).context(context)
        }
        below @ HeadlessError::BelowTarget { .. } => below.into(),
    }
}

/// The line above a headless connect's store error: only an unreachable server is "cannot
/// reach"; a newer or drifted schema, a partial version or a malformed target was reached and
/// refused this build (MOD-40 plan D8).
fn store_context(err: &StoreError) -> &'static str {
    match err {
        StoreError::Unreachable(_) => "cannot reach Postgres",
        _ => "Postgres refused this htui",
    }
}

/// The scopes `--search-items`, `--index-items` and the worker's index job cover (MOD-147 M4 D7).
///
/// With no `project`, every workspace's scope widened through [`workspace_search_scope`]: its
/// scope row first, then its members by position, so the workspace's own `WS` items and
/// documents are indexed and found. A workspace with neither members nor a scope row is left out.
/// `@<workspace-slug>` narrows to that workspace's scope row alone; any other slug narrows to
/// the member projects of that slug. A slug that matches nothing is an error, naming a workspace
/// for an `@` slug and a project otherwise, which `search_projects` answers as `unknown_project`.
pub(crate) async fn scopes(pg: &PgStore, project: Option<&str>) -> anyhow::Result<Vec<Scope>> {
    Ok(scopes_named(pg, project)
        .await?
        .into_iter()
        .map(|(_, scope)| scope)
        .collect())
}

/// [`scopes`], each with its workspace's slug: one collection per workspace (MOD-159 M1 plan D1),
/// so `--index-items` and `--search-items` name the workspace a collection belongs to.
pub(crate) async fn scopes_named(
    pg: &PgStore,
    project: Option<&str>,
) -> anyhow::Result<Vec<(String, Scope)>> {
    let mut scopes = Vec::new();
    for ws in pg.workspaces().await? {
        let scope = match project {
            None => workspace_search_scope(pg, &Scope::from_workspace(&ws)).await,
            Some(slug) => match slug.strip_prefix('@') {
                Some(workspace) if workspace == ws.slug => Scope {
                    workspace_id: ws.workspace_id,
                    project_ids: pg
                        .scope_project(ws.workspace_id)
                        .await?
                        .into_iter()
                        .collect(),
                },
                Some(_) => continue,
                None => {
                    let mut scope = Scope::from_workspace(&ws);
                    let wanted: Vec<ProjectId> = ws
                        .projects
                        .iter()
                        .filter(|p| p.slug == slug)
                        .map(|p| p.project_id)
                        .collect();
                    scope.project_ids.retain(|id| wanted.contains(id));
                    scope
                }
            },
        };
        if !scope.project_ids.is_empty() {
            scopes.push((ws.slug.clone(), scope));
        }
    }
    if let Some(slug) = project
        && scopes.is_empty()
    {
        // MOD-147 M4 R1 L3: an `@` slug names a workspace; the code stays `unknown_project`.
        match slug.strip_prefix('@') {
            Some(workspace) => bail!("no workspace with slug `{workspace}`"),
            None => bail!("no project with slug `{slug}`"),
        }
    }
    Ok(scopes)
}

/// `--index-items`: brings each workspace's collection in step with its projects (or one
/// project's), under that collection's lease, then reports (MOD-159 M1 plan D12). A workspace
/// whose lease another box holds is skipped: the run asks the holder for a pass (MOD-159 M3 D4)
/// and says so in one line on stderr naming its box; the run still exits 0. Every lease the run
/// took is let go at the end.
///
/// # Errors
///
/// Missing settings, an unreachable Postgres or Qdrant, a model that cannot load.
pub async fn index_items(project: Option<&str>) -> anyhow::Result<()> {
    let (pg, settings) = open().await?;
    let named = scopes_named(&pg, project).await?;
    let holder = Holder {
        box_id: pg.this_box(),
        // D5: this run's own token, so nothing it takes is ever another process's `Ours`.
        owner: Uuid::now_v7(),
        ttl: LeaseTimes::from_app(&pg.app_settings().await?).ttl,
    };
    let report = index_under_leases(
        &pg,
        &CliIndex::default(),
        &settings,
        &named,
        holder,
        &mut |line| eprintln!("{line}"),
    )
    .await;
    if let Err(err) = pg.release_indexer_leases(holder.owner).await {
        tracing::warn!(%err, "the index run's leases were not let go; they lapse");
    }
    eprintln!("{}", report_line(&report?));
    Ok(())
}

/// What an index run whose lease another box took over mid-sync says (plan D6): it stopped there,
/// nothing deleted. `--index-items` names the workspace before it; the overlay says it alone.
pub(crate) const TAKEN_OVER: &str = "another box took the indexing over; stopped here";

/// Who takes a lease, and for how long: the box, the process's token (plan D5), the TTL.
#[derive(Debug, Clone, Copy)]
pub struct Holder {
    /// The box the lease names.
    pub box_id: BoxId,
    /// The token the lease is taken, renewed and released with.
    pub owner: Uuid,
    /// The TTL each take and renewal stamps.
    pub ttl: TimeDelta,
}

/// The sentence for a workspace whose collection another box indexes (plan D12), when no pass
/// request could be recorded ([`LeaseTurn::Held`]).
fn held_note(slug: &str, lease: &IndexerLease) -> String {
    format!(
        "workspace {slug}: indexing runs on {}; not indexed here",
        holder_name(lease)
    )
}

/// The sentence for a workspace whose collection another box indexes and was asked to reindex
/// (MOD-159 M3 D6): [`held_note`]'s box, through [`holder_name`].
fn requested_note(slug: &str, lease: &IndexerLease) -> String {
    format!(
        "workspace {slug}: indexing runs on {}; asked it to reindex",
        holder_name(lease)
    )
}

/// The box a lease names, as a person reads it: its hostname, or the last eight hex digits of its
/// id when its row is gone, stripped of control characters. The CLI's note and the overlay's
/// `held_line` both say it (MOD-159 M1 R2: one rule, written once).
pub(crate) fn holder_name(lease: &IndexerLease) -> String {
    let name = lease.box_name.clone().unwrap_or_else(|| {
        lease.box_id.map_or_else(
            || "another box".to_owned(),
            |id| {
                let text = id.as_uuid().simple().to_string();
                text[text.len().saturating_sub(8)..].to_owned()
            },
        )
    });
    name.chars().filter(|c| !c.is_control()).collect()
}

/// `--index-items`' body over `store` and `index` (plan D12, D10), the test seam. Per workspace in
/// `scopes`, its collection's lease, through [`take_or_request_pass`] (MOD-159 M3 D4): held live
/// by another owner, the run asks the holder for a pass, `note` says so (or, when nothing could
/// be recorded, that the holder indexes it) and the workspace is skipped; otherwise the
/// collection is opened and synced, the lease renewed before each delete batch. Then the global
/// collection's lease (taken, never requested: it has nothing to sync): when taken, the
/// collection is opened (created) and the legacy collection dropped. Leases are not let go here:
/// the caller does.
///
/// # Errors
///
/// The first store, lease or index failure; later workspaces are not synced.
pub async fn index_under_leases<S, I>(
    store: &S,
    index: &I,
    settings: &QdrantSettings,
    scopes: &[(String, Scope)],
    holder: Holder,
    note: &mut impl FnMut(String),
) -> anyhow::Result<SyncReport>
where
    S: ReadStore + IndexChangesStore + MemoryNeighbourStore + IndexerLeaseStore,
    I: JobIndex,
{
    let mut report = SyncReport::default();
    for (slug, scope) in scopes {
        let collection = IndexedCollection::Workspace(scope.workspace_id);
        let turn =
            take_or_request_pass(store, &collection, holder.box_id, holder.owner, holder.ttl)
                .await?;
        match turn {
            LeaseTurn::Ours => {}
            LeaseTurn::Requested(lease) => {
                note(requested_note(slug, &lease));
                continue;
            }
            LeaseTurn::Held(lease) => {
                note(held_note(slug, &lease));
                continue;
            }
        }
        let vectors = index
            .open(settings.clone(), &collection)
            .await
            .map_err(anyhow::Error::msg)?;
        let guard = Renewing {
            leases: store,
            collection,
            holder,
        };
        let one = Indexer::sync(store, scope, &*vectors, &guard).await?;
        if one.abandoned {
            note(format!("workspace {slug}: {TAKEN_OVER}"));
        }
        report += one;
    }
    let global = IndexedCollection::Global;
    let take = store
        .take_indexer_lease(&global, holder.box_id, holder.owner, holder.ttl)
        .await?;
    if !matches!(take, LeaseTake::Held(_)) {
        index
            .open(settings.clone(), &global)
            .await
            .map_err(anyhow::Error::msg)?;
        if index
            .drop_legacy(settings)
            .await
            .map_err(anyhow::Error::msg)?
        {
            note(format!(
                "dropped the old shared collection `{LEGACY_COLLECTION}`"
            ));
        }
    }
    Ok(report)
}

/// D6's guard under a lease: renews `collection`'s lease for `holder` before each delete batch;
/// a renewal that touches nothing (another owner took it) stops the sync.
struct Renewing<'a, L> {
    /// Where the lease lives.
    leases: &'a L,
    /// The collection whose lease is renewed.
    collection: IndexedCollection,
    /// The token and TTL.
    holder: Holder,
}

impl<L: IndexerLeaseStore> DeleteGuard for Renewing<'_, L> {
    async fn before_delete(&self) -> Result<bool, StoreError> {
        self.leases
            .renew_indexer_lease(&self.collection, self.holder.owner, self.holder.ttl)
            .await
    }
}

/// The `app_setting` key of the worker's index interval (MOD-41 plan D19): a positive JSON
/// integer of minutes.
pub const SYNC_MINUTES_KEY: &str = "concepts_sync_minutes";

/// The interval, in minutes, when [`SYNC_MINUTES_KEY`] is absent, non-positive or not an integer.
pub const DEFAULT_SYNC_MINUTES: u64 = 15;

/// The worker's sleep between two syncs, from [`SYNC_MINUTES_KEY`] in `app`, re-read each cycle
/// (the rule of `htui-orch`'s lease times): absent, `null`, a string, a bool, a fraction, zero
/// and a negative all mean [`DEFAULT_SYNC_MINUTES`].
#[must_use]
pub fn sync_interval(app: &BTreeMap<String, Value>) -> Duration {
    let minutes = app
        .get(SYNC_MINUTES_KEY)
        .and_then(Value::as_u64)
        .filter(|minutes| *minutes > 0)
        .unwrap_or(DEFAULT_SYNC_MINUTES);
    Duration::from_secs(minutes.saturating_mul(60))
}

/// How often the index job indexes what was written since its last pass of a held collection,
/// between two full reconciles (MOD-159 M2 plan D6, ANA-37 Q4). A constant, not a setting; revisit
/// with MOD-46 (NOTIFY).
pub const INCREMENTAL_CYCLE: Duration = Duration::from_secs(60);

/// The `app_setting` key of the overlap an incremental pass reads back behind its cursor (MOD-159
/// M2 plan D5): the cache refresh's own, a positive JSON integer of seconds.
pub const OVERLAP_KEY: &str = "cache_overlap_seconds";

/// The overlap, in seconds, when [`OVERLAP_KEY`] is absent, non-positive or not an integer.
pub const DEFAULT_OVERLAP_SECONDS: u64 = 300;

/// How far behind its cursor an incremental pass reads, from [`OVERLAP_KEY`] in `app`, re-read
/// each beat (the rule of `htui_store::connect`'s refresh settings): absent, `null`, a string, a
/// bool, a fraction, zero and a negative all mean [`DEFAULT_OVERLAP_SECONDS`]. A row committed
/// later than its stamp by less than this, or a document whose writer's clock lags the store's by
/// less, is still read; anything later is the full reconcile's.
#[must_use]
pub fn overlap_window(app: &BTreeMap<String, Value>) -> Duration {
    let seconds = app
        .get(OVERLAP_KEY)
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .unwrap_or(DEFAULT_OVERLAP_SECONDS);
    Duration::from_secs(seconds)
}

/// What the worker's index job reads besides [`ReadStore`] and the change read of its incremental
/// passes ([`IndexChangesStore`], MOD-159 M2 plan D10): both are inherent on the stores, not on a
/// trait (MOD-41 plan D19). The job also records the near-duplicate checks its passes make
/// ([`MemoryNeighbourStore`], MOD-167 M2 S3), which only a lease holder writes.
#[allow(async_fn_in_trait, reason = "no dyn IndexSource is formed")]
pub trait IndexSource: ReadStore + IndexChangesStore + MemoryNeighbourStore {
    /// Every workspace's scope, its scope row first and then its members (MOD-147 M4 D7), a
    /// workspace with neither left out.
    async fn index_scopes(&self) -> anyhow::Result<Vec<Scope>>;
    /// The `app_setting` map, [`sync_interval`]'s and the lease times' input.
    async fn index_settings(&self) -> Result<BTreeMap<String, Value>, StoreError>;
    /// The box a lease taken through this store names (MOD-159 M1 plan D5): Postgres's registered
    /// box, the memory store's own; `None` when there is none.
    async fn index_box(&self) -> Option<BoxId>;
}

impl IndexSource for PgStore {
    async fn index_scopes(&self) -> anyhow::Result<Vec<Scope>> {
        scopes(self, None).await
    }

    async fn index_settings(&self) -> Result<BTreeMap<String, Value>, StoreError> {
        self.app_settings().await
    }

    async fn index_box(&self) -> Option<BoxId> {
        Some(self.this_box())
    }
}

impl IndexSource for MemStore {
    async fn index_scopes(&self) -> anyhow::Result<Vec<Scope>> {
        let mut scopes = Vec::new();
        for ws in self.workspaces().await? {
            let scope = workspace_search_scope(self, &Scope::from_workspace(&ws)).await;
            if !scope.project_ids.is_empty() {
                scopes.push(scope);
            }
        }
        Ok(scopes)
    }

    async fn index_settings(&self) -> Result<BTreeMap<String, Value>, StoreError> {
        self.app_settings().await
    }

    async fn index_box(&self) -> Option<BoxId> {
        self.box_info().await.ok().flatten().map(|info| info.box_id)
    }
}

/// What the index job does to Qdrant besides syncing (MOD-159 M1 plan D7): open a collection's
/// store (creating the collection, so loading the model), forget a connection that failed, and drop
/// the legacy collection. [`QdrantIndex`] in the worker and the TUI, `CliIndex` for
/// `--index-items`, a fake in tests.
#[allow(async_fn_in_trait, reason = "no dyn JobIndex is formed")]
pub trait JobIndex {
    /// One collection's store.
    type Store: VectorStore;
    /// `collection` at `settings`, created when there is none.
    ///
    /// # Errors
    ///
    /// The sentence a user reads: an unreachable or refusing Qdrant, a model that cannot load.
    async fn open(
        &self,
        settings: QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Arc<Self::Store>, String>;
    /// `Some(store)` after a sync on `store` failed, so the next one reconnects; `None` when the
    /// settings stopped resolving, so no connection, and no key it was made with, outlives them
    /// (MOD-158 R1, B-L1).
    fn forget(&self, store: Option<&Arc<Self::Store>>);
    /// The key stopped resolving while the URL still does (MOD-159 M1 R2): the connections a sync
    /// made, and the key they hold, go; a search's read-only ones stay, since each search resolves
    /// its settings, key included, itself.
    fn forget_synced(&self);
    /// Drops the legacy collection (plan D10); `true` when it existed.
    ///
    /// # Errors
    ///
    /// The sentence a user reads.
    async fn drop_legacy(&self, settings: &QdrantSettings) -> Result<bool, String>;
}

impl JobIndex for QdrantIndex {
    type Store = QdrantStore<RtenEmbedder>;

    async fn open(
        &self,
        settings: QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Arc<Self::Store>, String> {
        self.connect(settings, collection).await
    }

    fn forget(&self, store: Option<&Arc<Self::Store>>) {
        Self::forget(self, store);
    }

    fn forget_synced(&self) {
        Self::forget_synced(self);
    }

    async fn drop_legacy(&self, settings: &QdrantSettings) -> Result<bool, String> {
        drop_legacy(settings).await
    }
}

/// One collection the index job holds (MOD-159 M2 plan D8).
#[derive(Debug, Clone)]
struct Held {
    /// When its last full reconcile started (M1's value).
    reconciled: tokio::time::Instant,
    /// When its last pass, full or incremental, started.
    passed: tokio::time::Instant,
    /// Where its last completed pass began, on the store's clock: `None` until a full reconcile
    /// of its workspace completes (not abandoned, no error), and always for the global collection.
    cursor: Option<IndexCursor>,
    /// The projects `cursor` covers (MOD-112 M3 R1): the scope of the reconcile that set it, less
    /// each project a later pass found gone. A scope project outside it makes the next due pass a
    /// full reconcile, since the cursor holds none of its steps' heads.
    covered: Vec<ProjectId>,
}

impl Held {
    /// Whether `scope` has a project the cursor does not cover (MOD-112 M3 R1): `false` without a
    /// cursor, which reconciles at the interval anyway.
    fn gained(&self, scope: Option<&Scope>) -> bool {
        self.cursor.is_some()
            && scope.is_some_and(|scope| {
                scope
                    .project_ids
                    .iter()
                    .any(|id| !self.covered.contains(id))
            })
    }
}

impl Held {
    /// When its next incremental pass is due, from now: `None` without a cursor.
    fn incremental_in(&self) -> Option<Duration> {
        self.cursor.as_ref()?;
        Some(INCREMENTAL_CYCLE.saturating_sub(self.passed.elapsed()))
    }
}

/// What the index job remembers from one beat to the next (MOD-159 M1 plan D7, M2 plan D8).
#[derive(Debug, Default)]
pub struct JobState {
    /// Each collection this job holds, when its last reconcile and pass started, and its cursor.
    /// Forgotten when another owner holds the lease, when a sync was abandoned, when the settings
    /// stop resolving, when the key cannot be read and when the URL changes, so the next take
    /// reconciles at once (MOD-159 M2 D1: the cursor goes with it).
    held: HashMap<IndexedCollection, Held>,
    /// The settings, key included, the last due full reconcile resolved (MOD-159 M2 plan D8): an
    /// incremental pass opens with them, so a 60 s cycle never reads the keyring. Cleared when the
    /// settings stop resolving or the key cannot be read; replaced by each key read.
    keyed: Option<QdrantSettings>,
    /// The collections whose failed incremental pass was logged at `warn`, each once until a pass
    /// of it succeeds (MOD-159 M2 plan D9).
    incremental_failed: HashSet<IndexedCollection>,
    /// The collections whose embedder mismatch was logged at `error` (review L3), each once
    /// until it opens again (MOD-159 M1 R2).
    mismatch: HashSet<IndexedCollection>,
    /// The legacy collection was dropped, or found absent, by this process (plan D10).
    legacy_checked: bool,
    /// "No Qdrant URL" was logged since the URL was last set.
    no_url_said: bool,
    /// The sentence of the last key failure logged, until the key reads again (MOD-159 M1 R2).
    key_said: Option<String>,
    /// When the key last could not be read, until it reads again: the job then holds no lease,
    /// and takes none until [`sync_interval`] has passed since (MOD-159 M1 R2 review).
    key_failed_at: Option<tokio::time::Instant>,
}

impl JobState {
    /// The collections this job holds, in name order.
    #[must_use]
    pub fn held(&self) -> Vec<IndexedCollection> {
        let mut held: Vec<_> = self.held.keys().copied().collect();
        held.sort_by_key(IndexedCollection::name);
        held
    }
}

/// One beat of the index job (MOD-159 M1 plan D7); answers how long to sleep before the next: the
/// lease times' refresh, read now (D4), or less when a held collection's incremental pass is due
/// sooner (MOD-159 M2 D9; that term floored at a second).
///
/// The URL first: none resolves, and nothing is taken, opened or loaded (no URL is one `info`
/// line until a URL is set). Then, for every workspace of [`IndexSource::index_scopes`] and the
/// global collection, in that order: its lease is taken (or renewed) for `owner`; one another
/// owner holds is forgotten. A held workspace collection's pass request is claimed right after
/// its take (MOD-159 M3 D5), before the pass reads anything, so a request made during the pass
/// stays for the next beat; a claimed request reconciles the collection in full this beat. A held
/// collection whose last reconcile is older than [`sync_interval`], that this job never
/// reconciled, or that was requested, is opened and synced over its workspace's scope, the lease
/// renewed before each delete batch; an abandoned sync forgets the collection. A requested
/// reconcile that fails has consumed its request.
/// The key is read at the first due collection only (MOD-159 M1 R2), and while one collection
/// reconciles every lease the job holds is renewed each refresh. A key that cannot be read lets
/// every lease the job holds go, so a box with a key takes the indexing over, and the job takes
/// no lease, and reads no key, until [`sync_interval`] has passed since.
/// A reconcile indexes the scope's items, requirements, documents and notes, then its item runs'
/// transcripts (MOD-112 M3); before it begins the store's clock and every item-run step's head
/// are read, the cursor it sets once completed.
/// Between reconciles (MOD-159 M2 D9), a workspace collection whose last reconcile completed is
/// passed over every [`INCREMENTAL_CYCLE`]: the rows and notes its scope's projects had written
/// since its cursor less [`overlap_window`], and the transcript events of each item-run step past
/// its cursor's head (MOD-112 M3 D11), are indexed with [`Indexer::sync_changes`] under the lease,
/// opened with the key the last reconcile read; a pass that finds nothing to index (nothing, or
/// only tool calls) opens nothing and still moves the cursor. Its cursor is the store's clock
/// read before the pass's read and each step's head, kept in this process only, so a restart, a
/// lost lease or a changed URL (which drops every cursor) reconciles in full first. A scope that
/// gained a project since the reconcile that set the cursor makes the next due pass a full
/// reconcile too (MOD-112 M3 R1), so the new project's items are indexed and its steps' heads
/// read at once, not its whole transcripts by an incremental pass; a scope that only lost projects
/// stays incremental (the next reconcile removes their points).
/// The global collection has nothing to sync yet: it is opened (created), and its holder drops the
/// legacy collection once per process (D10). Failures are log lines; the next beat or interval is
/// the retry.
pub async fn index_beat<S, I>(
    source: &S,
    settings: &concepts_worker::QdrantSource,
    index: &I,
    owner: Uuid,
    state: &mut JobState,
) -> Duration
where
    S: IndexSource + IndexerLeaseStore,
    I: JobIndex,
{
    let app = match source.index_settings().await {
        Ok(app) => app,
        Err(err) => {
            tracing::warn!(%err, "concepts index settings unread; the defaults apply");
            BTreeMap::new()
        }
    };
    let times = LeaseTimes::from_app(&app);
    let every = sync_interval(&app);
    let overlap = overlap_window(&app);
    // MOD-159 M1 R2: the URL alone; the key is read only when a collection is due (below).
    let url = match settings.url().await {
        Ok(url) => {
            state.no_url_said = false;
            url
        }
        Err(why) => {
            index.forget(None);
            state.held.clear();
            state.keyed = None;
            match why {
                concepts_worker::Unresolved::NoUrl => {
                    if !std::mem::replace(&mut state.no_url_said, true) {
                        tracing::info!("concepts index not synced: {NO_QDRANT_URL}");
                    }
                }
                why => {
                    tracing::warn!(err = %why.sentence(), "concepts index not opened; next beat");
                }
            }
            return times.refresh;
        }
    };
    // MOD-159 M2 D9: another Qdrant may hold none of what the last one did, so every held
    // collection reconciles in full against it now, and no pass opens with the old settings.
    if state.keyed.as_ref().is_some_and(|keyed| keyed.url != url) {
        state.keyed = None;
        state.held.clear();
    }
    // MOD-159 M1 R2 review: a box that cannot read the key leaves the indexing to one that can,
    // and does not ask the keyring again before the interval.
    if state
        .key_failed_at
        .is_some_and(|failed| failed.elapsed() < every)
    {
        return times.refresh;
    }
    let Some(box_id) = source.index_box().await else {
        tracing::warn!("concepts index not synced: this box has no identity; next beat");
        return times.refresh;
    };
    let scopes = match source.index_scopes().await {
        Ok(scopes) => scopes,
        Err(err) => {
            tracing::warn!(err = %format!("{err:#}"), "concepts index scopes failed; next beat");
            return times.refresh;
        }
    };
    let mut collections: Vec<(IndexedCollection, Option<Scope>)> = scopes
        .into_iter()
        .map(|scope| {
            (
                IndexedCollection::Workspace(scope.workspace_id),
                Some(scope),
            )
        })
        .collect();
    collections.push((IndexedCollection::Global, None));
    state
        .held
        .retain(|held, _| collections.iter().any(|(listed, _)| listed == held));
    let holder = Holder {
        box_id,
        owner,
        ttl: times.ttl,
    };
    // The key is read at the first due full reconcile, once for this beat (MOD-159 M1 R2).
    let mut key_read = false;
    for (collection, scope) in collections {
        match source
            .take_indexer_lease(&collection, box_id, owner, times.ttl)
            .await
        {
            Ok(LeaseTake::Taken | LeaseTake::Ours) => {}
            Ok(LeaseTake::Held(_)) => {
                state.held.remove(&collection);
                continue;
            }
            Err(err) => {
                tracing::warn!(%err, %collection, "concepts index lease not taken; next beat");
                // No pass without the lease: the next waits a cycle, not a second.
                if let Some(held) = state.held.get_mut(&collection) {
                    held.passed = tokio::time::Instant::now();
                }
                continue;
            }
        }
        // MOD-159 M3 D5: the claim comes before the pass reads anything, so a request made
        // during it re-stamps the cleared column and is claimed at the next beat.
        let requested = scope.is_some() && claim_pass(source, &collection, owner).await;
        let now = tokio::time::Instant::now();
        let last = state.held.get(&collection).cloned();
        // MOD-112 M3 R1: a project that joined the scope since the last reconcile has no step in
        // the cursor, so an incremental pass would embed its whole transcripts and none of its
        // items; its next due pass is a full reconcile instead (one per cycle until one
        // completes). A scope that only lost projects stays incremental.
        let gained = last.as_ref().is_some_and(|held| {
            held.gained(scope.as_ref()) && held.passed.elapsed() >= INCREMENTAL_CYCLE
        });
        if gained {
            tracing::info!(%collection, "concepts index scope gained a project; reconciling");
        }
        if let Some(held) = last
            .as_ref()
            .filter(|held| !requested && !gained && held.reconciled.elapsed() < every)
        {
            // MOD-159 M2 D9: between reconciles, the rows written since the last pass.
            let (Some(cursor), Some(scope)) = (held.cursor.clone(), scope.as_ref()) else {
                continue;
            };
            if held.passed.elapsed() < INCREMENTAL_CYCLE {
                continue;
            }
            if let Some(held) = state.held.get_mut(&collection) {
                held.passed = now;
                // A project gone from the scope is no longer covered: rejoining reconciles.
                held.covered.retain(|id| scope.project_ids.contains(id));
            }
            let pass = match changes_since(source, scope, &cursor, overlap).await {
                Ok(pass) => pass,
                Err(err) => {
                    pass_failed(state, collection, &err);
                    continue;
                }
            };
            if !pass.changes.has_work() {
                // Nothing written, or only events outside the transcript (a step running tool
                // calls, MOD-112 M3 D11): the cursor moves; nothing opened, no key, no model, no
                // Qdrant call.
                pass_done(state, collection, pass.next);
                continue;
            }
            if state.keyed.is_none() {
                key_read = true;
                if !with_key(settings, index, &url, state).await {
                    release_held(source, owner, state).await;
                    state.key_failed_at = Some(tokio::time::Instant::now());
                    break;
                }
            }
            let leases: Vec<IndexedCollection> = state.held.keys().copied().collect();
            let work = incremental(source, index, collection, scope, pass, holder, state);
            let ((), lost) = while_renewing(source, &leases, holder, times.refresh, work).await;
            for collection in lost {
                state.held.remove(&collection);
            }
            continue;
        }
        // MOD-159 M2 D9: the cursor a completed reconcile sets is the store's clock before it
        // read anything, so a row written during the reconcile is the next pass's. MOD-112 M3
        // D11: each item-run step's head is read after the clock, before the reconcile; an event
        // appended between the two reads is read once more by the next pass, as a row in the
        // overlap is.
        let start = if let Some(scope) = scope.as_ref() {
            let as_of = match source.index_clock().await {
                Ok(as_of) => as_of,
                Err(err) => {
                    tracing::warn!(%err, %collection, "concepts index clock unread; next beat");
                    state.held.remove(&collection);
                    continue;
                }
            };
            match source.index_transcript_heads(&scope.project_ids).await {
                Ok(heads) => Some(IndexCursor::with_heads(as_of, heads)),
                Err(err) => {
                    tracing::warn!(
                        %err,
                        %collection,
                        "concepts index transcript heads unread; next beat"
                    );
                    state.held.remove(&collection);
                    continue;
                }
            }
        } else {
            None
        };
        let (cursor, covered) = last.map_or((None, Vec::new()), |held| (held.cursor, held.covered));
        state.held.insert(
            collection,
            Held {
                reconciled: now,
                passed: now,
                cursor,
                covered,
            },
        );
        if !key_read {
            key_read = true;
            if !with_key(settings, index, &url, state).await {
                // MOD-159 M1 R2 review: a held lease this box cannot sync under would keep a box
                // with a key from taking it over for as long as this one stays online.
                release_held(source, owner, state).await;
                state.key_failed_at = Some(tokio::time::Instant::now());
                break;
            }
        }
        let Some(resolved) = state.keyed.clone() else {
            continue;
        };
        // MOD-159 M1 R2: a reconcile may outlast the TTL (a first build), so every lease this
        // job holds, this collection's included, is renewed every refresh while it runs.
        let leases: Vec<IndexedCollection> = state.held.keys().copied().collect();
        let reconciled_projects = scope.as_ref().map(|scope| scope.project_ids.clone());
        let work = reconcile(source, index, &resolved, collection, scope, holder, state);
        let (completed, lost) = while_renewing(source, &leases, holder, times.refresh, work).await;
        if completed && let Some(start) = start {
            pass_done(state, collection, start);
            if let Some(held) = state.held.get_mut(&collection) {
                held.covered = reconciled_projects.unwrap_or_default();
            }
        }
        for collection in lost {
            state.held.remove(&collection);
        }
    }
    // MOD-159 M2 D9: wake for the earliest pass due before the next lease beat; only that term
    // is floored, since the refresh may itself be under a second (a short TTL) and must not grow.
    state
        .held
        .values()
        .filter_map(Held::incremental_in)
        .min()
        .map_or(times.refresh, |due| {
            times.refresh.min(due.max(Duration::from_secs(1)))
        })
}

/// Claims `collection`'s pass request for `owner` (MOD-159 M3 D5): `true` is one `info` line and
/// a full reconcile this beat. A claim that fails is a `warn` line and no request.
async fn claim_pass<L: IndexerLeaseStore>(
    leases: &L,
    collection: &IndexedCollection,
    owner: Uuid,
) -> bool {
    match leases.claim_indexer_pass(collection, owner).await {
        Ok(true) => {
            tracing::info!(%collection, "concepts index pass requested; reconciling this beat");
            true
        }
        Ok(false) => false,
        Err(err) => {
            tracing::warn!(%err, %collection, "concepts index pass request unread; next beat");
            false
        }
    }
}

/// `url` with the key [`concepts_worker::QdrantSource::api_key`] reads now (MOD-159 M1 R2: only
/// when a collection is due, since an interactive key may prompt a locked keyring). A key that
/// cannot be read is `false`, said at `warn` once until its sentence changes, and drops only the
/// connections a sync made ([`JobIndex::forget_synced`]). The settings are kept in
/// [`JobState::keyed`] (MOD-159 M2 D8), the incremental passes' until the next due reconcile.
async fn with_key<I: JobIndex>(
    settings: &concepts_worker::QdrantSource,
    index: &I,
    url: &htui_core::qdrant::QdrantUrl,
    state: &mut JobState,
) -> bool {
    match settings.api_key().await {
        Ok(api_key) => {
            state.key_said = None;
            state.key_failed_at = None;
            state.keyed = Some(QdrantSettings {
                url: url.clone(),
                api_key,
            });
            true
        }
        Err(why) => {
            index.forget_synced();
            state.keyed = None;
            let sentence = why.sentence();
            if state.key_said.as_deref() != Some(sentence.as_str()) {
                tracing::warn!(err = %sentence, "concepts index not synced: no key; next interval");
                state.key_said = Some(sentence);
            }
            false
        }
    }
}

/// Lets go of every lease `state` holds for `owner` (MOD-159 M1 R2 review: the key cannot be
/// read), each on its own, so a lease `owner` lost meanwhile stays its new holder's. A release
/// that fails is a log line: that lease lapses within its TTL.
async fn release_held<L: IndexerLeaseStore>(leases: &L, owner: Uuid, state: &mut JobState) {
    for collection in std::mem::take(&mut state.held).into_keys() {
        if let Err(err) = leases.release_indexer_lease(&collection, owner).await {
            tracing::warn!(%err, %collection, "concepts index lease not released; it lapses");
        }
    }
}

/// `work`, with `collections`' leases renewed for `holder` every `every` while it runs (MOD-159
/// M1 R2). Answers what `work` answered, and the collections whose renewal touched nothing
/// (another owner took the lease): the caller stops holding them. A renewal that fails is a log
/// line; the next beat retries.
async fn while_renewing<L: IndexerLeaseStore, T>(
    leases: &L,
    collections: &[IndexedCollection],
    holder: Holder,
    every: Duration,
    work: impl Future<Output = T>,
) -> (T, Vec<IndexedCollection>) {
    let every = every.max(Duration::from_secs(1));
    let mut work = std::pin::pin!(work);
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut lost = Vec::new();
    loop {
        tokio::select! {
            out = &mut work => return (out, lost),
            _ = ticker.tick() => {
                for collection in collections {
                    if lost.contains(collection) {
                        continue;
                    }
                    match leases
                        .renew_indexer_lease(collection, holder.owner, holder.ttl)
                        .await
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            tracing::info!(%collection, "concepts index lease taken over; let go");
                            lost.push(*collection);
                        }
                        Err(err) => {
                            tracing::warn!(%err, %collection, "concepts index lease not renewed");
                        }
                    }
                }
            }
        }
    }
}

/// [`index_beat`]'s work on one held, due collection: a workspace's full sync, its items,
/// requirements, documents and notes and then its item runs' transcripts (MOD-112 M3). Answers
/// whether that sync completed, not abandoned (MOD-159 M2 C43): only then does its cursor move.
/// A failed open, a failed sync, an abandon and the global collection (nothing to sync) answer
/// `false`.
async fn reconcile<S, I>(
    source: &S,
    index: &I,
    resolved: &QdrantSettings,
    collection: IndexedCollection,
    scope: Option<Scope>,
    holder: Holder,
    state: &mut JobState,
) -> bool
where
    S: IndexSource + IndexerLeaseStore,
    I: JobIndex,
{
    let store = match index.open(resolved.clone(), &collection).await {
        Ok(store) => {
            state.mismatch.remove(&collection);
            store
        }
        Err(err) => {
            match open_failure_level(names_a_mismatch(&err), &mut state.mismatch, collection) {
                tracing::Level::ERROR => tracing::error!(
                    %err,
                    %collection,
                    "concepts index refused by Qdrant; no sync until the collection is rebuilt \
                     (checked again every interval, logged once)"
                ),
                tracing::Level::DEBUG => {
                    tracing::debug!(%err, %collection, "concepts index still refused");
                }
                _ => tracing::warn!(%err, %collection, "concepts index not opened; next interval"),
            }
            return false;
        }
    };
    let Some(scope) = scope else {
        // D10: the global collection's holder drops the legacy one, once per process.
        if !state.legacy_checked {
            match index.drop_legacy(resolved).await {
                Ok(dropped) => {
                    state.legacy_checked = true;
                    if dropped {
                        tracing::info!(
                            "dropped the old shared concepts collection `{LEGACY_COLLECTION}`"
                        );
                    }
                }
                Err(err) => tracing::warn!(%err, "the old concepts collection was not dropped"),
            }
        }
        return false;
    };
    let guard = Renewing {
        leases: source,
        collection,
        holder,
    };
    match Indexer::sync(source, &scope, &*store, &guard).await {
        Ok(report) if report.abandoned => {
            state.held.remove(&collection);
            tracing::info!(
                %collection,
                "concepts index lease taken over during the sync; stopped, nothing deleted"
            );
            false
        }
        Ok(report) => {
            tracing::info!(?report, %collection, "concepts index synced");
            true
        }
        Err(err) => {
            index.forget(Some(&store));
            tracing::warn!(%err, %collection, "concepts index sync failed; next interval");
            false
        }
    }
}

/// What one incremental pass reads before it writes (MOD-159 M2 plan D9).
struct Pass {
    /// The collection's cursor once the pass completes: `rows` at the store's clock before the
    /// change read, each listed step at its head (MOD-112 M3 D11).
    next: IndexCursor,
    /// The rows written since the cursor, less the overlap, and the steps whose events moved
    /// past it.
    changes: IndexChanges,
}

/// The rows of `scope` written since `cursor`, pulled back by `overlap` (MOD-159 M2 plan D5),
/// notes included, the item-run steps whose events moved past `cursor`'s heads (MOD-112 M3 D11),
/// and the cursor a completed pass moves to: the store's clock read before them.
async fn changes_since<S: IndexChangesStore>(
    source: &S,
    scope: &Scope,
    cursor: &IndexCursor,
    overlap: Duration,
) -> Result<Pass, StoreError> {
    let as_of = source.index_clock().await?;
    let back = TimeDelta::from_std(overlap).unwrap_or(TimeDelta::MAX);
    let since = cursor
        .rows
        .checked_sub_signed(back)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let mut changes = source.index_changes(&scope.project_ids, since).await?;
    changes.add_transcripts(
        source
            .index_transcripts(&scope.project_ids, &cursor.transcripts)
            .await?,
    );
    let next = cursor.advanced(as_of, &changes);
    Ok(Pass { next, changes })
}

/// [`index_beat`]'s incremental pass of one held collection with work (MOD-159 M2 plan D9): its
/// changed rows and notes, and its steps' new transcript events (MOD-112 M3 D11), opened with
/// [`JobState::keyed`], then [`Indexer::sync_changes`] under the lease. Success moves the cursor
/// to `pass.next`; an abandon forgets the collection, as a reconcile's does; a failed open or sync
/// keeps the whole cursor, so the next cycle reads the same window and the same steps again, and
/// is a `warn` line once per collection, `debug` after, until a pass succeeds.
async fn incremental<S, I>(
    source: &S,
    index: &I,
    collection: IndexedCollection,
    scope: &Scope,
    pass: Pass,
    holder: Holder,
    state: &mut JobState,
) where
    S: IndexSource + IndexerLeaseStore,
    I: JobIndex,
{
    let Some(resolved) = state.keyed.clone() else {
        return;
    };
    let store = match index.open(resolved, &collection).await {
        Ok(store) => {
            state.mismatch.remove(&collection);
            store
        }
        Err(err) => {
            pass_failed(state, collection, &err);
            return;
        }
    };
    let guard = Renewing {
        leases: source,
        collection,
        holder,
    };
    match Indexer::sync_changes(source, scope, &pass.changes, &*store, &guard).await {
        Ok(report) if report.abandoned => {
            state.held.remove(&collection);
            tracing::info!(
                %collection,
                "concepts index lease taken over during a pass; stopped, nothing deleted"
            );
        }
        Ok(report) => {
            tracing::debug!(?report, %collection, "concepts index pass done");
            pass_done(state, collection, pass.next);
        }
        Err(err) => {
            index.forget(Some(&store));
            pass_failed(state, collection, &err);
        }
    }
}

/// A completed pass of `collection`, full or incremental: its cursor moves to `cursor` (where the
/// pass began, and the step heads it read), and a failed pass logged before may be logged again.
fn pass_done(state: &mut JobState, collection: IndexedCollection, cursor: IndexCursor) {
    if let Some(held) = state.held.get_mut(&collection) {
        held.cursor = Some(cursor);
    }
    state.incremental_failed.remove(&collection);
}

/// A failed incremental pass of `collection`: `warn` the first time, `debug` until a pass
/// succeeds. Its cursor stays where it was.
fn pass_failed(state: &mut JobState, collection: IndexedCollection, err: &dyn std::fmt::Display) {
    if state.incremental_failed.insert(collection) {
        tracing::warn!(%err, %collection, "concepts index pass failed; same window next cycle");
    } else {
        tracing::debug!(%err, %collection, "concepts index pass still failing");
    }
}

/// Whether a failed open's text (`QdrantIndex::connect`'s `{:#}` of [`qdrant_refusal`]) is
/// [`is_embedder_mismatch`]'s refusal: the store error's display wraps its message, so the
/// prefix is looked for inside it.
fn names_a_mismatch(err: &str) -> bool {
    err.contains(&format!("{EMBEDDER_MISMATCH}: "))
}

/// The index job: [`index_beat`] at start, then again after each beat, forever. It never touches
/// the run runtime; [`IndexJob::stop`] ends it.
pub async fn index_job<S, I>(
    source: &S,
    settings: &concepts_worker::QdrantSource,
    index: &I,
    owner: Uuid,
) -> !
where
    S: IndexSource + IndexerLeaseStore,
    I: JobIndex,
{
    let mut state = JobState::default();
    loop {
        let pause = index_beat(source, settings, index, owner, &mut state).await;
        tokio::time::sleep(pause).await;
    }
}

/// How long `htui worker`'s [`IndexJob::stop`] waits for its leases to be let go before it gives
/// up on them (they lapse on their own after the TTL). The TUI waits less (MOD-159 M1 R2): its
/// whole store-loop shutdown has `crate::SHUTDOWN`.
pub const WORKER_RELEASE_WAIT: Duration = Duration::from_secs(5);

/// A running [`index_job`] (MOD-159 M1 plan D7, D8): `htui worker`'s, and the TUI's while it is
/// online. [`Self::stop`] ends it and lets go of every lease it holds.
#[derive(Debug)]
pub struct IndexJob<S: IndexerLeaseStore> {
    /// The job's task.
    task: tokio::task::JoinHandle<()>,
    /// Where its leases live.
    leases: S,
    /// Its token (plan D5).
    owner: Uuid,
}

impl IndexJob<PgStore> {
    /// The job over `pg` and the process's shared index (MOD-11 H-26: the worker's index job and
    /// `search_concepts` load one model), with a token of its own (plan D5). Always spawned,
    /// whatever the setting says: each beat resolves the URL again, and the key when a collection
    /// is due (MOD-158 D7, MOD-159 M1 R2).
    #[must_use]
    pub fn spawn(pg: PgStore) -> Self {
        Self::spawn_over(pg, concepts_worker::shared_qdrant(), Uuid::now_v7(), None)
    }

    /// The job over `pg` and `index`, taking leases as `owner`; its first beat waits for `after`
    /// (the previous jobs' [`Self::stop`]s, so their release cannot free what this one takes).
    pub(crate) fn spawn_over(
        pg: PgStore,
        index: Arc<QdrantIndex>,
        owner: Uuid,
        after: Option<futures::future::BoxFuture<'static, ()>>,
    ) -> Self {
        let leases = pg.clone();
        let task = tokio::spawn(async move {
            if let Some(after) = after {
                after.await;
            }
            let settings = Arc::clone(index.source());
            match index_job(&pg, &settings, &*index, owner).await {}
        });
        Self {
            task,
            leases,
            owner,
        }
    }
}

impl<S: IndexerLeaseStore> IndexJob<S> {
    /// Whether the task has ended (it ends only when stopped, or on a panic).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Ends the job, then lets go of every lease its token holds (best effort, logged, waited for
    /// at most `wait`: [`WORKER_RELEASE_WAIT`] in `htui worker`, less in the TUI): another process
    /// takes them over on its next beat rather than after the TTL. A sync stopped half-way is
    /// safe: the next holder's reconcile finishes it. A job that had panicked is said at `error`.
    pub async fn stop(self, wait: Duration) {
        self.task.abort();
        if let Err(err) = self.task.await
            && err.is_panic()
        {
            tracing::error!(%err, "the concepts index job had panicked; it indexed nothing since");
        }
        match tokio::time::timeout(wait, self.leases.release_indexer_leases(self.owner)).await {
            Ok(Ok(freed)) => tracing::debug!(freed, "concepts index leases let go"),
            Ok(Err(err)) => tracing::warn!(%err, "concepts index leases not let go; they lapse"),
            Err(_) => tracing::warn!("concepts index leases not let go in time; they lapse"),
        }
    }
}

/// The level [`reconcile`] logs one failed open at: an embedder mismatch is `ERROR` the first time
/// and `DEBUG` after, since it says the same until someone rebuilds the collection; anything else
/// is `WARN` every time (review L3).
/// The once is per collection (MOD-159 M1 R2): `reported` holds the collections whose mismatch
/// was said.
fn open_failure_level(
    mismatch: bool,
    reported: &mut HashSet<IndexedCollection>,
    collection: IndexedCollection,
) -> tracing::Level {
    if !mismatch {
        tracing::Level::WARN
    } else if reported.insert(collection) {
        tracing::Level::ERROR
    } else {
        tracing::Level::DEBUG
    }
}

/// `work` on a named thread of its own, awaited. Not `spawn_blocking`: the runtime waits for its
/// blocking tasks when it is dropped, and a keyring prompt nobody answers or a model load
/// must not hold `htui worker`'s exit (`worker_cmd::read_dsn_apart`'s reason). The thread is
/// left behind on an abort and dies with the process. `None` when the thread cannot be spawned
/// or ends without answering. `concepts_worker`'s model load runs here too.
pub(crate) async fn apart<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || drop(answer.send(work())))
        .ok()?;
    answered.await.ok()
}

/// `--search-items`: the best hits, as lines or (`--json`) one document (MOD-92). Read-only:
/// `PgStore::connect_read_only` and `QdrantStore`'s read-only open; a missing collection is an
/// empty index, never created. The embedding model may still be downloaded into the user cache
/// (plan D8), and only when there is a collection to search; its notes go to stderr.
///
/// # Errors
/// [`StateExit`]: 3 when Postgres or Qdrant does not answer, 2 on a refusal (no DSN, schema, no
/// URL or an unusable one, an unreadable key, scope, embedder mismatch, a refused API key), 1 on a
/// model or read failure.
pub async fn search_items(options: &SearchOptions) -> Result<(), StateExit> {
    let answer = match search_inputs(options) {
        Err(failure) => Answer {
            kind: Kind::Search,
            outcome: Outcome::Failed(failure),
        },
        Ok((dsn, identity)) => {
            let env = QdrantEnv::from_process();
            let ctx = SearchContext {
                env: &env,
                keyring_key: secret::get_qdrant_api_key,
                prefix: "",
                dsn: &dsn,
                identity: identity.as_ref(),
                connect_timeout: CONNECT_TIMEOUT,
            };
            search_answer_with(&ctx, options, load_embedder).await
        }
    };
    state_cmd::emit(&mut std::io::stdout().lock(), &answer, options.json)
}

/// What [`search_answer_with`] needs that [`search_items`] reads from the process, the keyring
/// and `box.toml`: the test seam (review R1 M4), as `state_cmd::Context` is for `status` and
/// `waiting`. The Qdrant URL is not here: it is the `qdrant_url` row, read after the connect
/// (MOD-158 D8), unless `env` overrides it.
#[derive(Clone)]
pub struct SearchContext<'a> {
    /// `HTUI_QDRANT_URL` and `HTUI_QDRANT_API_KEY` (a test's literal, never the process's).
    pub env: &'a QdrantEnv,
    /// The keyring read of the Qdrant API key: `secret::get_qdrant_api_key`, or a test's closure.
    pub keyring_key: concepts_worker::KeyringRead,
    /// Put before every collection name searched (MOD-159 M1 plan D9: `htui_ws_<uuid>` per
    /// workspace, and `htui_global`): empty in production, a test's throwaway prefix.
    pub prefix: &'a str,
    /// The Postgres DSN.
    pub dsn: &'a str,
    /// `box.toml`'s identity; read only for `--cwd`, so `None` otherwise.
    pub identity: Option<&'a Identity>,
    /// How long the Postgres connect may take.
    pub connect_timeout: Duration,
}

impl core::fmt::Debug for SearchContext<'_> {
    /// Everything but the DSN and the API key, which are secrets.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SearchContext")
            .field(
                "qdrant_url_override",
                &concepts_worker::shown_env_url(self.env),
            )
            .field("prefix", &self.prefix)
            .field("dsn", &"<redacted>")
            .field("identity", &self.identity)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

/// The reads before the connect: the DSN, then `box.toml` (for `--cwd` only). The Qdrant URL is
/// read after the connect (MOD-158 D8: it is a row in the database).
fn search_inputs(
    options: &SearchOptions,
) -> Result<(Zeroizing<String>, Option<Identity>), Failure> {
    let dsn = state_cmd::read_dsn()?;
    let identity = match options.cwd {
        Some(_) => state_cmd::read_identity()?,
        None => None,
    };
    Ok((dsn, identity))
}

/// Why no Qdrant settings resolved, as the search's [`Failure`]: `no_qdrant_url`,
/// `qdrant_url_unusable`, the row read's own failure, or `keyring_unreadable` for the key. The
/// message says the search is unavailable first (MOD-160 D8); the code and the exit are the cause's.
fn unresolved_failure(why: concepts_worker::Unresolved) -> Failure {
    use concepts_worker::Unresolved;
    unavailable_failure(match why {
        Unresolved::NoUrl => Failure::refused(ErrorCode::NoQdrantUrl, NO_QDRANT_URL),
        Unresolved::Unusable(sentence) => Failure::refused(ErrorCode::QdrantUrlUnusable, sentence),
        Unresolved::Read(err) => Failure::from_read(&err),
        Unresolved::Key(err) => Failure::refused(ErrorCode::KeyringUnreadable, err.to_string()),
        // A search reads through the store it connected, so it never lacks one.
        Unresolved::Offline => Failure::from_read(&StoreError::Unreachable(
            concepts_worker::URL_OFFLINE.to_owned(),
        )),
    })
}

/// MOD-160 D8: `failure`, its message now [`htui_core::qdrant::unavailable`]'s: "knowledge search
/// unavailable: " and then today's sentence. `store` and `code` (so the exit) are unchanged.
fn unavailable_failure(mut failure: Failure) -> Failure {
    failure.error.message = htui_core::qdrant::unavailable(&failure.error.message);
    failure
}

/// `--search-items` over `ctx`, with the model from `load` (review R1 M4). Never fails: a failure
/// is an [`Answer`] too. In MOD-158 D8's order: the read-only connect, the Qdrant URL (the override
/// or the row) and key, the scope (the pool is closed once it is read, review R1 L9), then the
/// index (`search_index`: Qdrant first, the model only when there is a collection to search).
pub async fn search_answer_with<E, F, Fut>(
    ctx: &SearchContext<'_>,
    options: &SearchOptions,
    load: F,
) -> Answer
where
    E: DenseEmbedder + Clone,
    F: FnOnce() -> Fut,
    Fut: Future<Output = anyhow::Result<E>>,
{
    let outcome = match search_online(ctx, options, load).await {
        Ok(search) => Outcome::Search(search),
        Err(failure) => Outcome::Failed(failure),
    };
    Answer {
        kind: Kind::Search,
        outcome,
    }
}

/// [`search_answer_with`]'s reads.
async fn search_online<E, F, Fut>(
    ctx: &SearchContext<'_>,
    options: &SearchOptions,
    load: F,
) -> Result<SearchAnswer, Failure>
where
    E: DenseEmbedder + Clone,
    F: FnOnce() -> Fut,
    Fut: Future<Output = anyhow::Result<E>>,
{
    let pg = PgStore::connect_read_only(
        ctx.dsn,
        ctx.identity.map(|identity| identity.box_id),
        ctx.connect_timeout,
    )
    .await
    .map_err(Failure::from_connect)?;
    let settings = match concepts_worker::resolve_settings(
        ctx.env,
        Some(&pg),
        &KeySource::Interactive,
        ctx.keyring_key,
    )
    .await
    {
        Ok(settings) => settings,
        Err(why) => {
            pg.close().await;
            return Err(unresolved_failure(why));
        }
    };
    let targets = search_projects(&pg, options, ctx.identity).await;
    pg.close().await;
    let (index, unavailable, cause) =
        search_index(&settings, ctx.prefix, &targets?, options, load).await;
    Ok(SearchAnswer {
        query: options.query.clone(),
        decisions: options.decisions,
        index,
        unavailable,
        cause,
    })
}

/// One workspace a search reads (MOD-159 M1 plan D9): its slug, for the `unavailable` list, and
/// its scope: the workspace, whose collection is searched, and the projects searched there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchTarget {
    /// The workspace's slug.
    pub slug: String,
    /// The workspace and the projects searched in its collection.
    pub scope: Scope,
}

/// The workspaces a search reads, each with its projects (MOD-92 D6, MOD-159 M1 plan D9): `--cwd`'s
/// project in every workspace that holds it, `--project`'s, or every workspace's, in scope order.
async fn search_projects(
    pg: &PgStore,
    options: &SearchOptions,
    identity: Option<&Identity>,
) -> Result<Vec<SearchTarget>, Failure> {
    if let Some(cwd) = options.cwd.as_deref() {
        let workspaces = pg
            .workspaces()
            .await
            .map_err(|err| Failure::from_read(&err))?;
        let project = match state_cmd::cwd_target(pg, &workspaces, cwd, identity).await? {
            state_cmd::CwdTarget::Project(project) => project,
            // MOD-145 OQ-1: a workspace folder holding no checkout searches that workspace as a
            // search with no scope does, its own items and documents included.
            state_cmd::CwdTarget::Workspace(id) => {
                let mut targets = Vec::new();
                for ws in workspaces.iter().filter(|ws| ws.workspace_id == id) {
                    targets.push(SearchTarget {
                        slug: ws.slug.clone(),
                        scope: workspace_search_scope(pg, &Scope::from_workspace(ws)).await,
                    });
                }
                return Ok(targets);
            }
        };
        return Ok(workspaces
            .iter()
            .filter(|ws| ws.projects.iter().any(|p| p.project_id == project))
            .map(|ws| SearchTarget {
                slug: ws.slug.clone(),
                scope: Scope {
                    workspace_id: ws.workspace_id,
                    project_ids: vec![project],
                },
            })
            .collect());
    }
    let scopes = scopes_named(pg, options.project.as_deref())
        .await
        .map_err(|err| match err.downcast_ref::<StoreError>() {
            Some(err) => Failure::from_read(err),
            None => Failure::refused(ErrorCode::UnknownProject, err.to_string()),
        })?;
    Ok(scopes
        .into_iter()
        .map(|(slug, scope)| SearchTarget { slug, scope })
        .collect())
}

/// One collection's part of a search: its hits, no such collection, or why it failed.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// The collection answered.
    Hits(Vec<Hit>),
    /// There is no such collection.
    Missing,
    /// The collection, the model or the search failed: the answer that says how.
    Failed(IndexAnswer),
}

/// D9: the collections' parts as one answer, the workspaces whose collection is missing or
/// failed (the global one, `None`, is never named), and the first failure's sentence when the
/// answer is hits anyway (MOD-159 M1 R2: the stderr note says it). A failure and no workspace
/// collection that answered: the first failure, as a search of one collection answered; the
/// global collection, empty on most boxes, never stands in for a workspace (R2). Otherwise any
/// collection that answered: `Hits`, merged ([`merge_hits`]), and the workspaces named. Every
/// collection missing: `Empty`.
fn combine(
    parts: Vec<(Option<String>, Part)>,
    limit: u64,
) -> (IndexAnswer, Vec<String>, Option<String>) {
    let mut lists = Vec::new();
    let mut unavailable = Vec::new();
    let mut failure = None;
    let mut a_workspace_answered = false;
    for (slug, part) in parts {
        match part {
            Part::Hits(hits) => {
                a_workspace_answered |= slug.is_some();
                lists.push(hits);
                continue;
            }
            Part::Missing => {}
            Part::Failed(answer) => {
                failure.get_or_insert(answer);
            }
        }
        if let Some(slug) = slug
            && !unavailable.contains(&slug)
        {
            unavailable.push(slug);
        }
    }
    match failure {
        Some(failure) if !a_workspace_answered => (failure, Vec::new(), None),
        failure if !lists.is_empty() => (
            IndexAnswer::Hits(merge_hits(lists, limit)),
            unavailable,
            failure.as_ref().and_then(failure_sentence),
        ),
        _ => (IndexAnswer::Empty, Vec::new(), None),
    }
}

/// A failed answer's sentence; `None` for hits and the empty index.
fn failure_sentence(answer: &IndexAnswer) -> Option<String> {
    match answer {
        IndexAnswer::Offline(sentence)
        | IndexAnswer::Refused(sentence)
        | IndexAnswer::AccessRefused(sentence)
        | IndexAnswer::Failed(sentence) => Some(sentence.clone()),
        IndexAnswer::Hits(_) | IndexAnswer::Empty => None,
    }
}

/// The collections, then the model, then the searches (MOD-92 G8, review R1 M3, MOD-159 M1 plan
/// D9): each target's workspace collection over that target's projects, and the global one over
/// all of them. A Qdrant that does not answer or refuses is answered at the first collection,
/// and a missing collection is never created; neither loads the model. The model loads once,
/// only when a collection exists and there is something to search (a project, a non-zero limit);
/// the embedder check runs on it before each collection is searched.
async fn search_index<E, F, Fut>(
    settings: &QdrantSettings,
    prefix: &str,
    targets: &[SearchTarget],
    options: &SearchOptions,
    load: F,
) -> (IndexAnswer, Vec<String>, Option<String>)
where
    E: DenseEmbedder + Clone,
    F: FnOnce() -> Fut,
    Fut: Future<Output = anyhow::Result<E>>,
{
    let mut every = Vec::new();
    for target in targets {
        for project in &target.scope.project_ids {
            if !every.contains(project) {
                every.push(*project);
            }
        }
    }
    let wanted = targets
        .iter()
        .map(|target| {
            (
                Some(target.slug.clone()),
                IndexedCollection::Workspace(target.scope.workspace_id),
                target.scope.project_ids.clone(),
            )
        })
        .chain(std::iter::once((None, IndexedCollection::Global, every)));
    let mut parts = Vec::new();
    let mut found = Vec::new();
    for (slug, collection, projects) in wanted {
        let name = format!("{prefix}{collection}");
        match ExistingCollection::find_in(settings, &name).await {
            Ok(Some(existing)) => {
                let query = query(&options.query, projects, options.decisions, options.limit);
                found.push((parts.len(), existing, query));
                parts.push((slug, Part::Hits(Vec::new())));
            }
            Ok(None) => parts.push((slug, Part::Missing)),
            Err(err) => return (index_refusal(err), Vec::new(), None),
        }
    }
    found.retain(|(_, _, query)| !query.projects.is_empty() && query.limit > 0);
    if !found.is_empty() {
        match load().await {
            Ok(embedder) => {
                for (at, existing, query) in found {
                    parts[at].1 = match existing.open(embedder.clone()).await {
                        Ok(store) => match store.search(&query).await {
                            Ok(hits) => Part::Hits(hits),
                            Err(err) => Part::Failed(index_refusal(err)),
                        },
                        Err(err) => Part::Failed(index_refusal(err)),
                    };
                }
            }
            Err(err) => {
                let failed =
                    IndexAnswer::Failed(htui_core::qdrant::unavailable(&format!("{err:#}")));
                for (at, _, _) in found {
                    parts[at].1 = Part::Failed(failed.clone());
                }
            }
        }
    }
    combine(parts, options.limit)
}

/// A failed open or search (review R1 M2): a query the model failed on is the model's failure
/// (`model_unavailable`); a refused API key and an embedder mismatch are refusals
/// (`qdrant_refused`, `embedder_mismatch`); anything else "cannot reach Qdrant"
/// (`qdrant_refusal`'s sentences). Every sentence says the search is unavailable first (MOD-160
/// D8).
fn index_refusal(err: StoreError) -> IndexAnswer {
    use htui_core::qdrant::unavailable;
    if is_query_embed_failure(&err) {
        return IndexAnswer::Failed(unavailable(&format!(
            "{:#}",
            anyhow::Error::new(err).context("the embedding model failed on the query")
        )));
    }
    let (mismatch, refused) = (is_embedder_mismatch(&err), is_qdrant_refused(&err));
    let sentence = unavailable(&format!("{:#}", qdrant_refusal(err)));
    if refused {
        IndexAnswer::AccessRefused(sentence)
    } else if mismatch {
        IndexAnswer::Refused(sentence)
    } else {
        IndexAnswer::Offline(sentence)
    }
}

/// Where `hit` matched, before a closed item's resolution or a withdrawn requirement's state:
/// `item`, `<kind> document`, `requirement`, a note's author (`note (person)`, `note (agent)`), a
/// transcript event's kind and its step's phase (`agent text (implement)`, MOD-112 M3 D12) or a
/// memory entry's kind (`memory (gotcha)`, MOD-167 M1 S11). The CLI's [`format_hit`] and the
/// overlay's row both word it here, so the two cannot drift; each strips control characters from
/// it, since a phase and a document kind are stored text.
#[must_use]
pub fn place_word(hit: &Hit) -> String {
    match (hit.point_type, &hit.about) {
        (PointType::Item, _) => "item".to_owned(),
        (PointType::Document, _) => hit.document.as_ref().map_or_else(
            || "document".to_owned(),
            |(_, kind)| format!("{kind} document"),
        ),
        (PointType::Requirement, _) => "requirement".to_owned(),
        (PointType::Note, Some(HitAbout::Note { by_step, .. })) => {
            format!("note ({})", note_author(*by_step))
        }
        (PointType::Transcript, Some(HitAbout::Transcript { kind, phase, .. })) => {
            format!("{} ({phase})", event_word(*kind))
        }
        (PointType::Memory, Some(HitAbout::Memory { kind, .. })) => {
            format!("memory ({})", kind.as_str())
        }
        // A hit without its row, which no index writes: the bare type.
        (PointType::Note | PointType::Transcript | PointType::Memory, _) => {
            hit.point_type.as_str().to_owned()
        }
    }
}

/// A note's author as the surfaces say it (MOD-112 M3 D12): `agent` when the note came through an
/// agent step, else `person`. `--search-items --json` prints the same word in `by`.
#[must_use]
pub const fn note_author(by_step: Option<StepId>) -> &'static str {
    if by_step.is_some() { "agent" } else { "person" }
}

/// A transcript event's kind as a place word (MOD-112 M3 D12). Only the four indexed kinds
/// (`EventKind::is_transcript`) reach a hit; any other prints its stored name.
const fn event_word(kind: EventKind) -> &'static str {
    match kind {
        EventKind::Prompt => "prompt",
        EventKind::FollowUp => "follow-up",
        EventKind::AssistantText => "agent text",
        EventKind::Plan => "plan",
        other => other.as_str(),
    }
}

/// One result line: key, where it matched, score and snippet. Where it matched names a closed
/// item's resolution and a withdrawn requirement (MOD-50 D227): `--decisions` lists `rejected`
/// next to `done`, and a rejected decision must not read as an adopted one.
#[must_use]
pub fn format_hit(hit: &Hit) -> String {
    let place = place_word(hit);
    let place = match (hit.resolution, hit.state) {
        (Some(resolution), _) => format!("{place} ({resolution})"),
        (None, Some(RequirementState::Withdrawn)) => format!("{place} (withdrawn)"),
        _ => place,
    };
    // The snippet is already stripped of control characters (`vector::snippet`); the key and the
    // document kind are stripped here, so nothing stored can drive the terminal it is printed on.
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    format!(
        "{:<10} {:<26} {:.3}  {}",
        clean(&hit.key),
        clean(&place),
        hit.score,
        hit.snippet
    )
}

/// What one index run did, as one line (MOD-64 D237, D239): `htui --index-items` prints it on
/// stderr and the search overlay under its hits.
#[must_use]
pub fn report_line(report: &SyncReport) -> String {
    format!(
        "indexed: {} item(s) rebuilt, {} unchanged; {} requirement(s) rebuilt, {} unchanged; \
         {} point(s) written, {} removed",
        report.items_rebuilt,
        report.items_unchanged,
        report.requirements_rebuilt,
        report.requirements_unchanged,
        report.points_upserted,
        report.points_deleted
    )
}

#[cfg(test)]
mod tests;
