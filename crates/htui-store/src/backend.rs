//! The store the application runs against (ANA-9 §6.1, plan D1, D12, blueprint C.16).
//!
//! [`Backend`] is an enum, not a `Box<dyn ReadStore>`: native `async fn` in traits is not object
//! safe, and a concrete type keeps the spawned worker's futures `Send`-inferable (MOD-1 plan D2).
//!
//! There is no `Backend::write*` method and no `impl WriteStore for Backend`. The two ways to
//! reach a `WriteStore` are [`Backend::writable`], which borrows a [`PgStore`] for the length of
//! one call and answers `None` unless the server is reachable, and [`Backend::writer`] (MOD-2
//! milestone 3), which hands out an owned [`Writer`] a spawned task can hold for a whole session.
//!
//! Those two differed on [`Backend::Offline`] between MOD-2 milestone 4 and MOD-25 (plan D34):
//! `writer()` answered `Some(Writer::Buffered(..))` there, so there **was** an offline write path,
//! reaching a file under `<cache_dir>/pending/` rather than the server. **Since MOD-25 `htui` is
//! online-only** and they agree again: `writer()` answers `None` off the server, so a chat on a
//! box whose Postgres is unreachable is refused with
//! [`DATABASE_UNREACHABLE`] instead of buffered. The invariant is
//! back to its widest form: nothing is written anywhere unless the backend is
//! [`Backend::Online`] (or [`Backend::Memory`]), which is what `writable()` already answered for.
//! What has not changed at any point is [`Backend::is_writable`]: it is still `false` offline,
//! because the store worker's re-dial ticker keys on it and a `true` there would stop the process
//! ever dialling Postgres again. Both claims are documented here and deliberately not covered by a
//! compile-fail test: they are not worth a `trybuild` dependency.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::CloseOutChecklist;
use htui_core::model::{
    AgentBox, AgentSummary, BatchClose, BatchId, BoundCommand, BoundEnvPreset, BoundMcp,
    BoundSkill, BoxId, BoxInfo, BoxProfile, BoxRow, CoverageRow, Document, DocumentHead,
    DocumentId, Item, ItemCitation, ItemFilter, ItemId, ItemKind, ItemKindId, ItemSummary,
    LinkGraph, MemoryEntry, MemoryEntryId, MemoryRevision, MemoryState, Note, PhaseAgent, PhaseId,
    Project, ProjectId, ProjectRef, PromptScope, PromptTemplate, QueueBatch, QueueEntry, QueueMove,
    QueueRow, RepoBoxPath, RepoId, Requirement, RequirementArea, RequirementFilter, RequirementId,
    RequirementRevision, RequirementSpec, ResolveScope, ResolvedGraph, ResolvedInput, Run, RunId,
    RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, Scope, SessionEvent, StepGraph,
    StepGraphId, StepId, StepTail, ToolCallCount, UpstreamEntry, UserId, WaitingCandidate,
    WorkspaceId, WorkspaceSummary,
};
use htui_core::model::{
    IndexChanges, IndexedCollection, IndexerLease, LeaseTake, MemoryNeighbour,
    MemoryNeighbourCheck, StepTranscript,
};
use htui_core::store::{
    IndexChangesStore, IndexerLeaseStore, MemStore, MemoryNeighbourStore, ReadStore, Result,
    StoreError, WriteStore,
};
use serde_json::Value;
use uuid::Uuid;

use crate::cache::CacheStore;
use crate::pg::PgStore;
use crate::writer::{DATABASE_UNREACHABLE, PROMPT_ON_SERVER_ONLY, Writer};

/// Seconds in a minute and minutes in an hour: the two thresholds of [`Backend::label`].
const MINUTE: i64 = 60;
/// Seconds in an hour.
const HOUR: i64 = 60 * MINUTE;

/// MOD-170: one answer for the waiting key qualifier ([`Backend::waiting_keys`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeKeys {
    /// The workspace's scope row, when the caller asked with a workspace and it has one.
    pub scope_row: Option<ProjectId>,
    /// `(id, slug, kind prefixes)` per held project, once each, in no particular order; the
    /// prefixes in kind order, empty for a project with no kinds. The shape
    /// `htui_core::model::KeyQualifier::new` takes.
    pub projects: Vec<(ProjectId, String, Vec<String>)>,
}

/// The store the application runs against (ANA-9 §6.1).
#[derive(Debug, Clone)]
pub enum Backend {
    /// Everything in process memory (`--demo`, tests).
    Memory(MemStore),
    /// Postgres reachable: reads go to Postgres, writes are available, the refresher is running.
    Online {
        /// The writable store.
        pg: PgStore,
        /// The mirror, kept warm by the refresher.
        cache: CacheStore,
    },
    /// Postgres unreachable: reads come from the mirror and there is **no** write path at all
    /// (MOD-25, [`Backend::writer`]). Between MOD-2 milestone 4 and MOD-25 there was one — the
    /// offline chat buffer under `<cache_dir>/pending/` — and it has since been removed.
    Offline {
        /// The mirror.
        cache: CacheStore,
        /// When the process gave up. `None` means "the first attempt has not answered yet",
        /// which is what [`Backend::label`] renders as `connecting` (blueprint H.15).
        since: Option<DateTime<Utc>>,
    },
}

impl Backend {
    /// Wraps an in-memory store.
    #[must_use]
    pub const fn memory(store: MemStore) -> Self {
        Self::Memory(store)
    }

    /// Store-state text for the top bar (plan D11).
    ///
    /// - [`Backend::Memory`] → `memory`
    /// - [`Backend::Online`] → `online`
    /// - [`Backend::Offline`] with `since: None` → `connecting`
    /// - [`Backend::Offline`] with `since: Some(t)` → `offline · <age>`, where `<age>` is
    ///   `Utc::now() - t` truncated to `<n>s` under a minute, `<n>m` under an hour and `<n>h`
    ///   otherwise — so three minutes and forty seconds reads `offline · 3m`.
    ///
    /// A `since` in the future (a clock that moved backwards) reads `offline · 0s` rather than a
    /// negative age.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Memory(_) => "memory".to_owned(),
            Self::Online { .. } => "online".to_owned(),
            Self::Offline { since: None, .. } => "connecting".to_owned(),
            Self::Offline {
                since: Some(since), ..
            } => format!(
                "offline · {}",
                age(Utc::now().signed_duration_since(*since).num_seconds())
            ),
        }
    }

    /// Whether **the server** is reachable. [`Backend::Offline`] is the first backend to answer
    /// `false`.
    ///
    /// It stays `false` offline whatever else the mirror learns to answer: this is what the store
    /// worker's re-dial ticker keys on, so a `true` here would stop the process ever dialling
    /// Postgres again. "Can something be written at all" is [`Backend::writer`]'s question, and it
    /// is a different one.
    #[must_use]
    pub const fn is_writable(&self) -> bool {
        match self {
            Self::Memory(_) | Self::Online { .. } => true,
            Self::Offline { .. } => false,
        }
    }

    /// The writable store, or `None`. The **only** way a caller reaches `WriteStore` (plan D1).
    ///
    /// [`Backend::Memory`] answers `None` too: `MemStore` is a `WriteStore`, but it is not a
    /// [`PgStore`], and the write paths MOD-13 adds take the concrete type.
    #[must_use]
    pub const fn writable(&self) -> Option<&PgStore> {
        match self {
            Self::Online { pg, .. } => Some(pg),
            Self::Memory(_) | Self::Offline { .. } => None,
        }
    }

    /// An **owned** writable handle, or `None` (MOD-2 D26, D34; MOD-25).
    ///
    /// The counterpart of [`Backend::writable`] for a caller that outlives one call — the chat
    /// recorder, which is generic over `S: RecorderStore` and lives inside a spawned session task.
    /// [`Backend::Memory`] answers `Some` here and `None` there, because a `MemStore` **is** a
    /// `RecorderStore` even though it is not a [`PgStore`].
    ///
    /// **[`Backend::Offline`] answers `None` since MOD-25.** Between MOD-2 milestone 4 and MOD-25
    /// it answered `Some(Writer::Buffered(..))`: a chat that could not reach Postgres recorded
    /// into `<cache_dir>/pending/` and the refresher uploaded it on the next connection. MOD-25
    /// made `htui` online-only, so that chat is now refused with
    /// [`DATABASE_UNREACHABLE`] instead, and the buffer and its upload have since been removed.
    ///
    /// The `Option` the return type always was is what made that a one-arm change rather than a
    /// signature change at every call site — which is exactly what this doc reserved it for.
    #[must_use]
    pub fn writer(&self) -> Option<Writer> {
        match self {
            Self::Memory(store) => Some(Writer::Memory(store.clone())),
            Self::Online { pg, .. } => Some(Writer::Online(pg.clone())),
            Self::Offline { .. } => None,
        }
    }

    /// Who this process is, for `run.started_by` (MOD-2 D29).
    ///
    /// The render side never learns a `UserId`: the chat tab asks for a chat and the worker fills
    /// in who started it, which is what keeps `R-NF-3` a fact about ownership rather than a habit.
    ///
    /// [`Backend::Offline`] resolves it from the mirror since MOD-2 milestone 4 (plan D33):
    /// [`CacheStore::this_user`] looks up the OS-derived name the online seed used, so the mirror
    /// names the author the server already has instead of refusing outright.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] on a memory store with no `app_user` row — an empty store has no
    /// author to attribute a run to — and the same on a mirror that has never synced a row under
    /// this OS user's name.
    pub async fn this_user(&self) -> Result<UserId> {
        match self {
            Self::Memory(store) => store.this_user().ok_or_else(|| StoreError::NotFound {
                entity: "app_user",
                id: "(none loaded)".to_owned(),
            }),
            Self::Online { pg, .. } => Ok(pg.this_user()),
            Self::Offline { cache, .. } => cache.this_user().await,
        }
    }

    /// Records that a connection attempt answered and failed: `connecting` becomes `offline · 0s`.
    ///
    /// Idempotent — a second failure does not restart the clock, so the age keeps counting from
    /// the moment the process first gave up — and a no-op on every other variant. A method rather
    /// than a `match` inside the store worker (blueprint D.2) so the `since: None` invariant of
    /// [`Backend::label`] lives in one file.
    pub fn gave_up(&mut self) {
        if let Self::Offline {
            since: since @ None,
            ..
        } = self
        {
            *since = Some(Utc::now());
        }
    }

    /// Records that a server that *was* answering stopped: `online` becomes `offline · 0s`.
    ///
    /// The mid-session counterpart of [`Backend::gave_up`], which only ever turns the first
    /// `connecting` into an age. The mirror is moved across rather than re-opened - it is the file
    /// the refresher has been filling since the `Online` swap - and `since` starts now, because
    /// this is the moment the process lost the server.
    ///
    /// Answers whether the swap happened: `false` on [`Backend::Memory`] (no mirror to fall back
    /// to) and on [`Backend::Offline`] (already there, and its `since` must not be restarted), so
    /// the store worker can use it as the "did I just go offline" test. The caller is what stops
    /// the refresher: this type does not own it.
    pub fn went_offline(&mut self) -> bool {
        let Self::Online { cache, .. } = self else {
            return false;
        };
        *self = Self::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };
        true
    }

    /// The mirror, when there is one; `None` for [`Backend::Memory`].
    ///
    /// This is how the store worker moves the cache from an offline backend into an online one
    /// without re-opening the file (blueprint D.2).
    #[must_use]
    pub const fn cache(&self) -> Option<&CacheStore> {
        match self {
            Self::Online { cache, .. } | Self::Offline { cache, .. } => Some(cache),
            Self::Memory(_) => None,
        }
    }

    /// Stable short identifier of the active store, or `None` while offline.
    #[must_use]
    pub fn server_id(&self) -> Option<&str> {
        match self {
            Self::Memory(store) => Some(store.server_id()),
            Self::Online { pg, .. } => Some(pg.server_id()),
            Self::Offline { .. } => None,
        }
    }

    /// Every workspace, ordered by name.
    ///
    /// Hierarchy reads are inherent methods rather than [`ReadStore`] methods: ANA-9 §6.1 is
    /// quoted verbatim and has no `workspaces()` (MOD-1 blueprint B.7).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        match self {
            Self::Memory(store) => store.workspaces().await,
            Self::Online { pg, .. } => pg.workspaces().await,
            Self::Offline { cache, .. } => cache.workspaces().await,
        }
    }

    /// This box's row, projected for the top bar.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn box_info(&self) -> Result<Option<BoxInfo>> {
        match self {
            Self::Memory(store) => store.box_info().await,
            Self::Online { pg, .. } => pg.box_info().await,
            Self::Offline { cache, .. } => cache.box_info().await,
        }
    }

    /// How many runs of the scope are active (`RunStatus::is_active`).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn active_runs(&self, scope: &Scope) -> Result<usize> {
        match self {
            Self::Memory(store) => store.active_runs(scope).await,
            Self::Online { pg, .. } => pg.active_runs(scope).await,
            Self::Offline { cache, .. } => cache.active_runs(scope).await,
        }
    }

    /// The scope's projects, ordered by `workspace_project.position`.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn projects(&self, scope: &Scope) -> Result<Vec<ProjectRef>> {
        match self {
            Self::Memory(store) => store.projects(scope).await,
            Self::Online { pg, .. } => pg.projects(scope).await,
            Self::Offline { cache, .. } => cache.projects(scope).await,
        }
    }

    /// The agent registry, ordered by `agent.name`, each row carrying this box's `agent_box`
    /// (MOD-2 plan D3, D14).
    ///
    /// This read used to refuse on [`Backend::Offline`], because neither table was mirrored. Since
    /// MOD-2 milestone 4 `agent` **is** (plan D31), so the arm answers from the mirror with every
    /// `on_box` set to `None`. That arm was added for the offline chat, which MOD-25 refuses.
    /// `agent_box` stays server-side, so offline the Settings tab lists the rows as "not probed"
    /// ([`AgentSummary::on_box`]) where it used to show a failed read; its failure arm stays for a
    /// genuine server error, which this no longer is.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Backend`] from the mirror decoder.
    pub async fn agents(&self) -> Result<Vec<AgentSummary>> {
        match self {
            Self::Memory(store) => store.agents().await,
            Self::Online { pg, .. } => pg.agents().await,
            Self::Offline { cache, .. } => cache.agents().await,
        }
    }

    /// `project.settings` of one project, or `None` when the arm's store holds no such row
    /// (MOD-2 plan D70).
    ///
    /// Every arm answers, including the offline one: `project.settings` is mirrored
    /// (`cache_migrations/0001_mirror.sql:57-61`). Before MOD-25 that let an offline chat enforce
    /// the per-run token cap exactly as an online one did, which is why the cap lives in this
    /// column and not in a new table or an env knob.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Backend`] from the mirror decoder.
    pub async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        match self {
            Self::Memory(store) => store.project_settings(project).await,
            Self::Online { pg, .. } => pg.project_settings(project).await,
            Self::Offline { cache, .. } => cache.project_settings(project).await,
        }
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's five prompt reads (blueprint B.13).
    //
    // Three arms like every inherent read above, except that the offline one **refuses**:
    // `prompt_template`, `skill`, `skill_version`, `skill_binding` and `box_tool` are absent from
    // the mirrored table list (`docs/ANA-9.md` §4.4), so there is nothing for `CacheStore` to
    // answer from and nothing to stand in with. Plan D109 made that refusal the product's
    // direction rather than a milestone expedient: `htui` is an online-only program, and a preview
    // rendered from compiled-in defaults would be bytes no run produces.
    // -------------------------------------------------------------------------------------------

    /// A project's `prompt_template` rows, ordered by `(name, version)` (`docs/ANA-5.md` §4.6).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn prompt_templates(&self, project: ProjectId) -> Result<Vec<PromptTemplate>> {
        match self {
            Self::Memory(store) => store.prompt_templates(project).await,
            Self::Online { pg, .. } => pg.prompt_templates(project).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// A step's skill candidates for a project, or for one phase of it: the global, project and
    /// phase attachments resolved most-specific-wins by `htui_core::model::skill::resolve`
    /// (`R-SKL-2` as amended, MOD-9 D39). Inactive winners are included and a winning pin that
    /// names no version is a candidate with `version: None`; the assembler's `select` decides.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        match self {
            Self::Memory(store) => store.bound_skills(scope).await,
            Self::Online { pg, .. } => pg.bound_skills(scope).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// A step's MCP servers (MOD-127 M2 D5): the `mcp_server` attachments that apply in `scope`,
    /// resolved most-specific-wins by `htui_core::model::resolve_mcp`, ordered by server name
    /// bytes. An `off` winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        match self {
            Self::Memory(store) => store.bound_mcp_servers(scope).await,
            Self::Online { pg, .. } => pg.bound_mcp_servers(scope).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// A step's commands (MOD-127 M3 D6): the `command` attachments that apply in `scope`,
    /// resolved most-specific-wins by `htui_core::model::resolve_commands`, ordered by name bytes.
    /// An `off` winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        match self {
            Self::Memory(store) => store.bound_commands(scope).await,
            Self::Online { pg, .. } => pg.bound_commands(scope).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// A step's env presets (MOD-127 M3 D6): the `env_preset` attachments that apply in `scope`,
    /// resolved per preset by `htui_core::model::resolve_env_presets`, ordered by name bytes. An
    /// `off` winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        match self {
            Self::Memory(store) => store.bound_env_presets(scope).await,
            Self::Online { pg, .. } => pg.bound_env_presets(scope).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// One box projected for the prompt's `box` section, or `None` when no row has that id.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        match self {
            Self::Memory(store) => store.box_profile(id).await,
            Self::Online { pg, .. } => pg.box_profile(id).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// Every `app_setting` row, keyed by name: the last rung of the prompt's settings chain
    /// (`docs/ANA-5.md` §4.4).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        match self {
            Self::Memory(store) => store.app_settings().await,
            Self::Online { pg, .. } => pg.app_settings().await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// One `item_kind` row, or `None` when no row has that id.
    ///
    /// Refused offline with the other four even though `item_kind` **is** mirrored
    /// (`0001_mirror.sql:69-73`): it is read only as one input of the prompt spec, and a preview
    /// that resolved the kind and then failed on the template would be a slower refusal telling
    /// the user the same thing (plan D109).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`PROMPT_ON_SERVER_ONLY`].
    pub async fn item_kind(&self, id: ItemKindId) -> Result<Option<ItemKind>> {
        match self {
            Self::Memory(store) => store.item_kind(id).await,
            Self::Online { pg, .. } => pg.item_kind(id).await,
            Self::Offline { .. } => Err(prompt_offline()),
        }
    }

    /// A project's kinds (MOD-147 D11), ordered by `position`, then `prefix` bytes: Postgres
    /// online, the mirror offline. Unlike [`Backend::item_kind`], the offline arm answers:
    /// `item_kind` is mirrored, and the key qualifier must print offline too.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        match self {
            Self::Memory(store) => WriteStore::item_kinds(store, project).await,
            Self::Online { pg, .. } => pg.item_kind_rows(project).await,
            Self::Offline { cache, .. } => cache.item_kinds(project).await,
        }
    }

    /// MOD-170: the waiting key qualifier's read — `workspace`'s scope row (when given) and each
    /// held project's slug and kind prefixes, the scope row's own included. Online this is one
    /// Postgres query ([`PgStore::waiting_keys`]); the mirror and memory are local, so they answer
    /// it per project with [`ReadStore::scope_project`], [`ReadStore::project`] and
    /// [`Backend::item_kinds`].
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> Result<ScopeKeys> {
        match self {
            Self::Online { pg, .. } => pg.waiting_keys(workspace, ids).await,
            Self::Memory(_) | Self::Offline { .. } => {
                self.waiting_keys_by_project(workspace, ids).await
            }
        }
    }

    /// [`Backend::waiting_keys`] one project at a time: the scope row first, then `ids`, each
    /// project once, a project the store does not hold left out — what the Postgres query answers.
    async fn waiting_keys_by_project(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> Result<ScopeKeys> {
        let scope_row = match workspace {
            Some(workspace) => self.scope_project(workspace).await?,
            None => None,
        };
        let mut projects: Vec<(ProjectId, String, Vec<String>)> = Vec::with_capacity(ids.len() + 1);
        for &id in scope_row.iter().chain(ids) {
            if projects.iter().any(|(held, ..)| *held == id) {
                continue;
            }
            let Some(project) = self.project(id).await? else {
                continue;
            };
            let prefixes = self
                .item_kinds(id)
                .await?
                .into_iter()
                .map(|kind| kind.prefix)
                .collect();
            projects.push((id, project.slug, prefixes));
        }
        Ok(ScopeKeys {
            scope_row,
            projects,
        })
    }

    // -------------------------------------------------------------------------------------------
    // MOD-4 milestone 1's eleven orchestration reads (blueprint §3.7, F-N).
    //
    // Three arms each, and the offline one refuses for the prompt reads' reason rather than a new
    // one: `phase_agent`, `agent_box`, `repo_box_path` and the whole `box` row are outside the
    // mirrored table list of `docs/ANA-9.md` §4.4, so `CacheStore` has nothing to answer from.
    // The sentence is [`DATABASE_UNREACHABLE`] - the one `htui`
    // already says when the server is what is missing - and **not** a new constant (plan D5,
    // blueprint F-I).
    // -------------------------------------------------------------------------------------------

    /// One `step_graph` row, or `None` (ANA-2 §8).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn step_graph(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        match self {
            Self::Memory(store) => store.step_graph(id).await,
            Self::Online { pg, .. } => pg.step_graph(id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// A phase's candidate agents in `position` order (`R-ORCH-1`).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        match self {
            Self::Memory(store) => store.phase_agents(phase).await,
            Self::Online { pg, .. } => pg.phase_agents(phase).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// One `prompt_template` by `(project, name)`, at the pin or at the highest version.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        match self {
            Self::Memory(store) => store.prompt_template(project, name, version).await,
            Self::Online { pg, .. } => pg.prompt_template(project, name, version).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// The graph an item runs under, with its phases and their candidates (ANA-2 §8).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        match self {
            Self::Memory(store) => store.resolve_graph(item).await,
            Self::Online { pg, .. } => pg.resolve_graph(item).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-143 S8: one graph by id, as [`Self::resolve_graph`] reads it after its graph-id lookup.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        match self {
            Self::Memory(store) => store.resolve_graph_by_id(graph).await,
            Self::Online { pg, .. } => pg.resolve_graph_by_id(graph).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// Every `agent_box` row of one box, in `agent_id` byte order.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        match self {
            Self::Memory(store) => store.agent_boxes(box_id).await,
            Self::Online { pg, .. } => pg.agent_boxes(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// This user's `worker_log` rows (MOD-122 M2 plan D1, blueprint F5): `id > after`, oldest
    /// first, at most `limit`; `after: None` is the newest `limit`, still oldest first. Offline
    /// there is no worker log to read, so the answer is empty, never an error: a caller merges
    /// it (adds nothing) rather than replacing what it holds.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn worker_logs(
        &self,
        after: Option<i64>,
        limit: u32,
    ) -> Result<Vec<htui_core::model::WorkerLogLine>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerLogStore::worker_logs(store, after, limit).await
            }
            Self::Online { pg, .. } => {
                htui_core::store::WorkerLogStore::worker_logs(pg, after, limit).await
            }
            Self::Offline { .. } => Ok(Vec::new()),
        }
    }

    /// This user's activity feed (MOD-122 M3 plan D1, D4): the events with `id > after`, oldest
    /// first, at most `limit` (`after: None` is the newest `limit`, still oldest first), and
    /// every needs-you event still waiting. Offline there is no feed to read, so the answer is an
    /// empty page, never an error: a caller merges it (adds nothing) rather than replacing what
    /// it holds.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports.
    pub async fn activity(
        &self,
        after: Option<i64>,
        limit: u32,
    ) -> Result<htui_core::model::ActivityPage> {
        match self {
            Self::Memory(store) => {
                htui_core::store::ActivityStore::activity(store, after, limit).await
            }
            Self::Online { pg, .. } => {
                htui_core::store::ActivityStore::activity(pg, after, limit).await
            }
            Self::Offline { .. } => Ok(htui_core::model::ActivityPage::default()),
        }
    }

    /// One whole `box` row, unlike [`Backend::box_info`]'s top-bar projection.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        match self {
            Self::Memory(store) => store.box_row(id).await,
            Self::Online { pg, .. } => pg.box_row(id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// Every repo checkout path on one box, in `repo_id` byte order (`R-BOX-4`).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        match self {
            Self::Memory(store) => store.repo_paths(box_id).await,
            Self::Online { pg, .. } => pg.repo_paths(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// The scope's ready items this box can actually take (§7.4 plus `R-ORCH-10`).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        match self {
            Self::Memory(store) => store.ready_items(scope, box_id).await,
            Self::Online { pg, .. } => pg.ready_items(scope, box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// The `required_tags` of one item this box has neither probed nor declared (`R-ORCH-10`).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports, [`StoreError::NotFound`] for an unknown item or box
    /// included; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        match self {
            Self::Memory(store) => store.missing_tags(item, box_id).await,
            Self::Online { pg, .. } => pg.missing_tags(item, box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 M3 review R1 M2: `missing_tags` for many items in one read, keyed by item; an
    /// unknown item is left out.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports, [`StoreError::NotFound`] for an unknown box included;
    /// offline, [`StoreError::Unreachable`] with [`DATABASE_UNREACHABLE`].
    pub async fn missing_tags_of(
        &self,
        items: &[ItemId],
        box_id: BoxId,
    ) -> Result<BTreeMap<ItemId, Vec<String>>> {
        match self {
            Self::Memory(store) => store.missing_tags_of(items, box_id).await,
            Self::Online { pg, .. } => pg.missing_tags_of(items, box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// How many runs hold a slot on one box: §4.7's admission count.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        match self {
            Self::Memory(store) => store.active_runs_on_box(box_id).await,
            Self::Online { pg, .. } => pg.active_runs_on_box(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// This box's `queued` runs, `(id, queued_at)` by `(queued_at, id)` (MOD-41 plan D11).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        match self {
            Self::Memory(store) => store.queued_runs_on_box(box_id).await,
            Self::Online { pg, .. } => pg.queued_runs_on_box(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D1: queue `item` on `box_id`; idempotent, an item already queued answers its stored
    /// entry unchanged, its workspace included. `workspace` (MOD-125 D3) is recorded on a new
    /// entry.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn queue_item(
        &self,
        item: ItemId,
        box_id: BoxId,
        workspace: Option<WorkspaceId>,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueEntry> {
        match self {
            Self::Memory(store) => store.queue_item(item, box_id, workspace, by, at).await,
            Self::Online { pg, .. } => pg.queue_item(item, box_id, workspace, by, at).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D9: `item` leaves whatever queue holds it; `false` when none did.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn dequeue_item(&self, item: ItemId) -> Result<bool> {
        match self {
            Self::Memory(store) => store.dequeue_item(item).await,
            Self::Online { pg, .. } => pg.dequeue_item(item).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 M3 D3: moves `item` one place `to` in `box_id`'s queue, atomically; the first move
    /// writes `position = 1..n` over the current order. `false`, writing nothing, when `item` is
    /// not in `box_id`'s queue or is already at that end. Never touches `item.priority`.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn move_queue_entry(
        &self,
        box_id: BoxId,
        item: ItemId,
        to: QueueMove,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.move_queue_entry(box_id, item, to).await,
            Self::Online { pg, .. } => pg.move_queue_entry(box_id, item, to).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D4, M3 D2: `box_id`'s queue entries in queue order, `position NULLS LAST, priority
    /// DESC, created_at, id`.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        match self {
            Self::Memory(store) => store.queue_entries(box_id).await,
            Self::Online { pg, .. } => pg.queue_entries(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 M3 D6: `box_id`'s entries in queue order (D2), each with its item's key, title,
    /// status, priority and `created_at`, its latest graph run (target hostname, parked step), its
    /// latest note and its open `blocked_by` keys.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn queue_rows(&self, box_id: BoxId) -> Result<Vec<QueueRow>> {
        match self {
            Self::Memory(store) => store.queue_rows(box_id).await,
            Self::Online { pg, .. } => pg.queue_rows(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D2: resume: `box_id`'s open batch, opened now unless one already is.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn open_batch(
        &self,
        box_id: BoxId,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueBatch> {
        match self {
            Self::Memory(store) => store.open_batch(box_id, by, at).await,
            Self::Online { pg, .. } => pg.open_batch(box_id, by, at).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D2: `box_id`'s open batch, if any: whether its queue runs.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        match self {
            Self::Memory(store) => store.open_batch_of(box_id).await,
            Self::Online { pg, .. } => pg.open_batch_of(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 M3 review R1 L4: `box_id`'s most recently closed batch, whatever is open now;
    /// `None` before any closed.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn last_closed_batch(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        match self {
            Self::Memory(store) => store.last_closed_batch(box_id).await,
            Self::Online { pg, .. } => pg.last_closed_batch(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D2, D3: close `box_id`'s open batch with `reason`; `None` when none was open.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn close_batch(
        &self,
        box_id: BoxId,
        reason: BatchClose,
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        match self {
            Self::Memory(store) => store.close_batch(box_id, reason, at).await,
            Self::Online { pg, .. } => pg.close_batch(box_id, reason, at).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D3: drop `box_id`'s entries whose item is `done` or `closed`; how many went.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        match self {
            Self::Memory(store) => store.prune_finished_entries(box_id).await,
            Self::Online { pg, .. } => pg.prune_finished_entries(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D3 (review M1): the runner's close of exactly `batch`, only while it is still
    /// closable (open, no live run of its own, and no entry of the box for an item outside
    /// `seen`, the items of the entries the runner read, any entry when it is empty; the entries
    /// it read do not count, M3 D4, review R1 L2); `None` when it did not close.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        match self {
            Self::Memory(store) => store.close_drained_batch(batch, seen, at).await,
            Self::Online { pg, .. } => pg.close_drained_batch(batch, seen, at).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 (review H1): the items with a `cancelled` run under `batch`, in uuid order.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        match self {
            Self::Memory(store) => store.batch_cancelled_items(batch).await,
            Self::Online { pg, .. } => pg.batch_cancelled_items(batch).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 M2 D1: the spend of `batch`, `Σ run_step.usage->>'cost_micros'` over its runs;
    /// `None` when no step reports a cost.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        match self {
            Self::Memory(store) => store.batch_spend(batch).await,
            Self::Online { pg, .. } => pg.batch_spend(batch).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D3, D9: the runs admitted under `batch`, `(id, status)` by `(queued_at, id)`.
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn batch_runs(&self, batch: BatchId) -> Result<Vec<(RunId, RunStatus)>> {
        match self {
            Self::Memory(store) => store.batch_runs(batch).await,
            Self::Online { pg, .. } => pg.batch_runs(batch).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// MOD-12 D6: `claim_run`'s slot count, `running` runs executing on `box_id` (not
    /// `awaiting_approval`, which [`Backend::active_runs_on_box`] also counts).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        match self {
            Self::Memory(store) => store.running_runs_on_box(box_id).await,
            Self::Online { pg, .. } => pg.running_runs_on_box(box_id).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    /// Every active run whose `repo_scope` intersects `scope`, in `queued_at` order (§4.7).
    ///
    /// # Errors
    ///
    /// Whatever the arm's store reports; offline, [`StoreError::Unreachable`] with
    /// [`DATABASE_UNREACHABLE`].
    pub async fn overlapping_runs(&self, scope: &[RepoId]) -> Result<Vec<Run>> {
        match self {
            Self::Memory(store) => store.overlapping_runs(scope).await,
            Self::Online { pg, .. } => pg.overlapping_runs(scope).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }
}

/// The one sentence every offline prompt read answers with (plan D109).
fn prompt_offline() -> StoreError {
    StoreError::Unreachable(PROMPT_ON_SERVER_ONLY.to_owned())
}

/// The one sentence every offline orchestration read answers with (plan D5, blueprint F-I).
///
/// Beside [`prompt_offline`] and shaped like it, but reusing
/// [`DATABASE_UNREACHABLE`] rather than minting a constant: that
/// sentence already covers reads - "this box browses its read-only cache and starts no run" is
/// exactly what a box that cannot resolve a graph or count a slot has to be told, and it is the
/// same sentence a chat off the server is refused with ([`Backend::writer`]).
fn orchestration_offline() -> StoreError {
    StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())
}

/// MOD-159 M1 plan D12: the indexer lease goes to the arm's store, `MemStore` for `--demo` and
/// the overlay tests, Postgres online, and so do MOD-159 M3's pass request and claim. Offline
/// every verb is refused with [`DATABASE_UNREACHABLE`]: the lease is live coordination state the mirror does not hold
/// (`0038_indexer_lease.sql`), so there is nothing to take, renew, release or read.
impl IndexerLeaseStore for Backend {
    async fn take_indexer_lease(
        &self,
        collection: &IndexedCollection,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<LeaseTake> {
        match self {
            Self::Memory(store) => {
                store
                    .take_indexer_lease(collection, box_id, owner, ttl)
                    .await
            }
            Self::Online { pg, .. } => pg.take_indexer_lease(collection, box_id, owner, ttl).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn renew_indexer_lease(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.renew_indexer_lease(collection, owner, ttl).await,
            Self::Online { pg, .. } => pg.renew_indexer_lease(collection, owner, ttl).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn release_indexer_leases(&self, owner: Uuid) -> Result<u64> {
        match self {
            Self::Memory(store) => store.release_indexer_leases(owner).await,
            Self::Online { pg, .. } => pg.release_indexer_leases(owner).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn release_indexer_lease(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.release_indexer_lease(collection, owner).await,
            Self::Online { pg, .. } => pg.release_indexer_lease(collection, owner).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn indexer_lease(&self, collection: &IndexedCollection) -> Result<Option<IndexerLease>> {
        match self {
            Self::Memory(store) => store.indexer_lease(collection).await,
            Self::Online { pg, .. } => pg.indexer_lease(collection).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn request_indexer_pass(
        &self,
        collection: &IndexedCollection,
    ) -> Result<Option<IndexerLease>> {
        match self {
            Self::Memory(store) => store.request_indexer_pass(collection).await,
            Self::Online { pg, .. } => pg.request_indexer_pass(collection).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn claim_indexer_pass(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.claim_indexer_pass(collection, owner).await,
            Self::Online { pg, .. } => pg.claim_indexer_pass(collection, owner).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }
}

/// MOD-112 M3 plan D8: the index change read goes to the arm's store, `MemStore` for `--demo` and
/// the overlay tests, Postgres online, because the indexer reads through a [`Backend`]. Offline
/// every read is refused with [`DATABASE_UNREACHABLE`]: the mirror has no server clock to answer
/// `index_clock` with, and an indexer that cannot hold its lease offline has nothing to sync.
impl IndexChangesStore for Backend {
    async fn index_clock(&self) -> Result<DateTime<Utc>> {
        match self {
            Self::Memory(store) => store.index_clock().await,
            Self::Online { pg, .. } => pg.index_clock().await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn index_changes(
        &self,
        projects: &[ProjectId],
        since: DateTime<Utc>,
    ) -> Result<IndexChanges> {
        match self {
            Self::Memory(store) => store.index_changes(projects, since).await,
            Self::Online { pg, .. } => pg.index_changes(projects, since).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn index_notes(&self, project: ProjectId) -> Result<Vec<Note>> {
        match self {
            Self::Memory(store) => store.index_notes(project).await,
            Self::Online { pg, .. } => pg.index_notes(project).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn index_transcript_heads(
        &self,
        projects: &[ProjectId],
    ) -> Result<BTreeMap<StepId, i32>> {
        match self {
            Self::Memory(store) => store.index_transcript_heads(projects).await,
            Self::Online { pg, .. } => pg.index_transcript_heads(projects).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn index_transcripts(
        &self,
        projects: &[ProjectId],
        after: &BTreeMap<StepId, i32>,
    ) -> Result<Vec<StepTranscript>> {
        match self {
            Self::Memory(store) => store.index_transcripts(projects, after).await,
            Self::Online { pg, .. } => pg.index_transcripts(projects, after).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn index_events(&self, keys: &[(StepId, i32)]) -> Result<Vec<SessionEvent>> {
        match self {
            Self::Memory(store) => store.index_events(keys).await,
            Self::Online { pg, .. } => pg.index_events(keys).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }
}

/// MOD-167 M2 plan S11: the near-duplicate check rows go to the arm's store, `MemStore` for
/// `--demo` and the overlay tests, Postgres online, because the indexer records through a
/// [`Backend`] and the entry detail reads through it. Offline every method is refused with
/// [`DATABASE_UNREACHABLE`], as the change read's are: the mirror holds no check rows, and an
/// indexer that cannot hold its lease offline records nothing.
impl MemoryNeighbourStore for Backend {
    async fn memory_neighbour_checks(
        &self,
        collection: &IndexedCollection,
        embedder: &Value,
        entries: &[MemoryEntryId],
    ) -> Result<BTreeSet<(MemoryEntryId, i32)>> {
        match self {
            Self::Memory(store) => {
                store
                    .memory_neighbour_checks(collection, embedder, entries)
                    .await
            }
            Self::Online { pg, .. } => {
                pg.memory_neighbour_checks(collection, embedder, entries)
                    .await
            }
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn record_memory_neighbours(&self, check: &MemoryNeighbourCheck) -> Result<()> {
        match self {
            Self::Memory(store) => store.record_memory_neighbours(check).await,
            Self::Online { pg, .. } => pg.record_memory_neighbours(check).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }

    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
    ) -> Result<Option<Vec<MemoryNeighbour>>> {
        match self {
            Self::Memory(store) => store.memory_neighbours(entry).await,
            Self::Online { pg, .. } => pg.memory_neighbours(entry).await,
            Self::Offline { .. } => Err(orchestration_offline()),
        }
    }
}

/// The dispatch rule of plan D12: [`Backend::Online`] reads go to **Postgres**, never to the
/// mirror — live reads come from the source of truth while it is reachable (ANA-9 §4.4's last
/// paragraph) — and [`Backend::Offline`] reads come from the mirror.
impl ReadStore for Backend {
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        match self {
            Self::Memory(store) => store.items(scope, filter).await,
            Self::Online { pg, .. } => pg.items(scope, filter).await,
            Self::Offline { cache, .. } => cache.items(scope, filter).await,
        }
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        match self {
            Self::Memory(store) => store.item(id).await,
            Self::Online { pg, .. } => pg.item(id).await,
            Self::Offline { cache, .. } => cache.item(id).await,
        }
    }

    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        match self {
            Self::Memory(store) => store.links(id, hops).await,
            Self::Online { pg, .. } => pg.links(id, hops).await,
            Self::Offline { cache, .. } => cache.links(id, hops).await,
        }
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        match self {
            Self::Memory(store) => store.documents(id).await,
            Self::Online { pg, .. } => pg.documents(id).await,
            Self::Offline { cache, .. } => cache.documents(id).await,
        }
    }

    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        match self {
            Self::Memory(store) => store.notes(id).await,
            Self::Online { pg, .. } => pg.notes(id).await,
            Self::Offline { cache, .. } => cache.notes(id).await,
        }
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        match self {
            Self::Memory(store) => store.runs(id).await,
            Self::Online { pg, .. } => pg.runs(id).await,
            Self::Offline { cache, .. } => cache.runs(id).await,
        }
    }

    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        match self {
            Self::Memory(store) => store.step_events(step).await,
            Self::Online { pg, .. } => pg.step_events(step).await,
            Self::Offline { cache, .. } => cache.step_events(step).await,
        }
    }

    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        match self {
            Self::Memory(store) => store.step_tail(step, from).await,
            Self::Online { pg, .. } => pg.step_tail(step, from).await,
            Self::Offline { cache, .. } => cache.step_tail(step, from).await,
        }
    }

    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        match self {
            Self::Memory(store) => store.document(id).await,
            Self::Online { pg, .. } => pg.document(id).await,
            Self::Offline { cache, .. } => cache.document(id).await,
        }
    }

    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        match self {
            Self::Memory(store) => store.documents_of_kinds(item, kinds).await,
            Self::Online { pg, .. } => pg.documents_of_kinds(item, kinds).await,
            Self::Offline { cache, .. } => cache.documents_of_kinds(item, kinds).await,
        }
    }

    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        match self {
            Self::Memory(store) => store.upstream_summaries(id, hops, scope).await,
            Self::Online { pg, .. } => pg.upstream_summaries(id, hops, scope).await,
            Self::Offline { cache, .. } => cache.upstream_summaries(id, hops, scope).await,
        }
    }

    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        match self {
            Self::Memory(store) => store.project(id).await,
            Self::Online { pg, .. } => pg.project(id).await,
            Self::Offline { cache, .. } => cache.project(id).await,
        }
    }

    // ---- ANA-2 §8's five run reads (MOD-4 milestone 1, plan D1) --------------------------------
    //
    // Three arms each, in the shape above and under the same rule: all five read a mirrored table,
    // so `Offline` answers off the mirror rather than refusing. The eleven **inherent** run reads
    // are the ones that refuse there, because `step_graph`, `phase_agent` and `agent_box` are not
    // mirrored at all.

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        match self {
            Self::Memory(store) => store.run(id).await,
            Self::Online { pg, .. } => pg.run(id).await,
            Self::Offline { cache, .. } => cache.run(id).await,
        }
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        match self {
            Self::Memory(store) => store.run_steps(run).await,
            Self::Online { pg, .. } => pg.run_steps(run).await,
            Self::Offline { cache, .. } => cache.run_steps(run).await,
        }
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        match self {
            Self::Memory(store) => store.step_trees(step).await,
            Self::Online { pg, .. } => pg.step_trees(step).await,
            Self::Offline { cache, .. } => cache.step_trees(step).await,
        }
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        match self {
            Self::Memory(store) => store.step_commits(step).await,
            Self::Online { pg, .. } => pg.step_commits(step).await,
            Self::Offline { cache, .. } => cache.step_commits(step).await,
        }
    }

    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        match self {
            Self::Memory(store) => store.resolve_inputs(item, run, kinds).await,
            Self::Online { pg, .. } => pg.resolve_inputs(item, run, kinds).await,
            Self::Offline { cache, .. } => cache.resolve_inputs(item, run, kinds).await,
        }
    }

    // ---- ANA-11 §5.1: requirements (MOD-38) ----

    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>> {
        match self {
            Self::Memory(store) => store.requirement_spec(project).await,
            Self::Online { pg, .. } => pg.requirement_spec(project).await,
            Self::Offline { cache, .. } => cache.requirement_spec(project).await,
        }
    }

    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        match self {
            Self::Memory(store) => store.requirement_areas(project).await,
            Self::Online { pg, .. } => pg.requirement_areas(project).await,
            Self::Offline { cache, .. } => cache.requirement_areas(project).await,
        }
    }

    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        match self {
            Self::Memory(store) => store.requirements(project, filter).await,
            Self::Online { pg, .. } => pg.requirements(project, filter).await,
            Self::Offline { cache, .. } => cache.requirements(project, filter).await,
        }
    }

    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        match self {
            Self::Memory(store) => store.requirement(id).await,
            Self::Online { pg, .. } => pg.requirement(id).await,
            Self::Offline { cache, .. } => cache.requirement(id).await,
        }
    }

    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        match self {
            Self::Memory(store) => store.requirement_revisions(id).await,
            Self::Online { pg, .. } => pg.requirement_revisions(id).await,
            Self::Offline { cache, .. } => cache.requirement_revisions(id).await,
        }
    }

    /// MOD-163 plan D7: the offline arm answers `None` ("not available here").
    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        match self {
            Self::Memory(store) => store.memory_entries(project, states).await,
            Self::Online { pg, .. } => pg.memory_entries(project, states).await,
            Self::Offline { cache, .. } => cache.memory_entries(project, states).await,
        }
    }

    async fn memory_revisions(&self, id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>> {
        match self {
            Self::Memory(store) => store.memory_revisions(id).await,
            Self::Online { pg, .. } => pg.memory_revisions(id).await,
            Self::Offline { cache, .. } => cache.memory_revisions(id).await,
        }
    }

    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        match self {
            Self::Memory(store) => store.scope_project(workspace).await,
            Self::Online { pg, .. } => pg.scope_project(workspace).await,
            Self::Offline { cache, .. } => cache.scope_project(workspace).await,
        }
    }

    async fn owner_documents(
        &self,
        project: ProjectId,
    ) -> Result<Vec<htui_core::model::OwnerDocument>> {
        match self {
            Self::Memory(store) => store.owner_documents(project).await,
            Self::Online { pg, .. } => pg.owner_documents(project).await,
            Self::Offline { cache, .. } => cache.owner_documents(project).await,
        }
    }

    async fn run_plans(&self, run: RunId) -> Result<Vec<htui_core::model::RunPlan>> {
        match self {
            Self::Memory(store) => store.run_plans(run).await,
            Self::Online { pg, .. } => pg.run_plans(run).await,
            Self::Offline { cache, .. } => cache.run_plans(run).await,
        }
    }

    async fn targets(&self) -> Result<Vec<htui_core::model::Target>> {
        match self {
            Self::Memory(store) => store.targets().await,
            Self::Online { pg, .. } => pg.targets().await,
            Self::Offline { cache, .. } => cache.targets().await,
        }
    }

    async fn target(&self, id: htui_core::model::TargetId) -> Result<htui_core::model::Target> {
        match self {
            Self::Memory(store) => store.target(id).await,
            Self::Online { pg, .. } => pg.target(id).await,
            Self::Offline { cache, .. } => cache.target(id).await,
        }
    }

    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        match self {
            Self::Memory(store) => store.item_requirements(item).await,
            Self::Online { pg, .. } => pg.item_requirements(item).await,
            Self::Offline { cache, .. } => cache.item_requirements(item).await,
        }
    }

    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        match self {
            Self::Memory(store) => store.requirement_coverage(requirement).await,
            Self::Online { pg, .. } => pg.requirement_coverage(requirement).await,
            Self::Offline { cache, .. } => cache.requirement_coverage(requirement).await,
        }
    }

    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        match self {
            Self::Memory(store) => store.project_requirement_coverage(project).await,
            Self::Online { pg, .. } => pg.project_requirement_coverage(project).await,
            Self::Offline { cache, .. } => cache.project_requirement_coverage(project).await,
        }
    }

    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        match self {
            Self::Memory(store) => store.requirement_refinements(id).await,
            Self::Online { pg, .. } => pg.requirement_refinements(id).await,
            Self::Offline { cache, .. } => cache.requirement_refinements(id).await,
        }
    }

    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        match self {
            Self::Memory(store) => store.tool_call_counts(item).await,
            Self::Online { pg, .. } => pg.tool_call_counts(item).await,
            Self::Offline { cache, .. } => cache.tool_call_counts(item).await,
        }
    }

    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>> {
        match self {
            Self::Memory(store) => store.waiting_candidates(scope).await,
            Self::Online { pg, .. } => pg.waiting_candidates(scope).await,
            Self::Offline { cache, .. } => cache.waiting_candidates(scope).await,
        }
    }

    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        match self {
            Self::Memory(store) => store.close_out_checklist(item).await,
            Self::Online { pg, .. } => pg.close_out_checklist(item).await,
            Self::Offline { cache, .. } => cache.close_out_checklist(item).await,
        }
    }
}

/// `<n>s` / `<n>m` / `<n>h`, truncating, with a negative age clamped to zero.
fn age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < MINUTE {
        format!("{seconds}s")
    } else if seconds < HOUR {
        format!("{}m", seconds / MINUTE)
    } else {
        format!("{}h", seconds / HOUR)
    }
}

#[cfg(test)]
mod tests {
    use super::{Backend, age};
    use crate::cache::CacheStore;
    use crate::pg::PgStore;
    use chrono::{TimeDelta, Utc};
    use htui_core::store::MemStore;

    #[test]
    fn the_memory_backend_is_writable_and_has_no_mirror() {
        let mut backend = Backend::memory(MemStore::new());
        assert_eq!(backend.label(), "memory");
        assert!(backend.is_writable());
        assert!(backend.writable().is_none(), "MemStore is not a PgStore");
        assert!(backend.cache().is_none());
        assert!(
            !backend.went_offline(),
            "there is no mirror to fall back to"
        );
        assert_eq!(backend.label(), "memory");
    }

    #[test]
    fn the_age_units_truncate_at_a_minute_and_at_an_hour() {
        assert_eq!(
            age(-1),
            "0s",
            "a clock that moved backwards is not negative"
        );
        assert_eq!(age(0), "0s");
        assert_eq!(age(59), "59s");
        assert_eq!(age(60), "1m");
        assert_eq!(age(220), "3m", "3 min 40 s truncates to 3m");
        assert_eq!(age(3599), "59m");
        assert_eq!(age(3600), "1h");
        assert_eq!(age(86_400), "24h");
    }

    /// A mirror in a throwaway directory: no server, no `%APPDATA%`.
    async fn cache(root: &std::path::Path) -> CacheStore {
        CacheStore::open(root, "backend-test", PgStore::schema_version())
            .await
            .expect("open a throwaway mirror")
    }

    #[tokio::test]
    async fn an_offline_backend_reads_connecting_until_the_first_attempt_answers() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = cache(root.path()).await;

        let connecting = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        assert_eq!(connecting.label(), "connecting");
        assert!(!connecting.is_writable());
        assert!(
            connecting.writable().is_none(),
            "no write path when offline"
        );
        assert!(connecting.cache().is_some());

        let mut gave_up = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now() - TimeDelta::seconds(220)),
        };
        assert_eq!(gave_up.label(), "offline · 3m");
        assert!(
            !gave_up.went_offline(),
            "an offline backend is already there"
        );
        assert_eq!(
            gave_up.label(),
            "offline · 3m",
            "and its age is not restarted"
        );

        // An empty mirror answers rather than fails: offline reads go to the file (plan D12).
        assert!(
            connecting
                .workspaces()
                .await
                .expect("mirror read")
                .is_empty(),
            "a freshly built mirror is empty, not broken"
        );
        assert!(connecting.box_info().await.expect("mirror read").is_none());

        cache.close().await;
    }

    /// MOD-12 M3 D3, D6: the queue overlay's reads and its move are orchestration, refused
    /// offline rather than answered from the mirror; review R1 M2's batched tag read and L4's
    /// last close too.
    #[tokio::test]
    async fn an_offline_backend_refuses_the_queue_rows_and_the_move() {
        use htui_core::fixtures::ids;
        use htui_core::model::QueueMove;
        use htui_core::store::StoreError;

        let root = tempfile::tempdir().expect("temp root");
        let cache = cache(root.path()).await;
        let offline = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        assert!(matches!(
            offline.queue_rows(ids::BOX).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline
                .move_queue_entry(ids::BOX, ids::HTUI_ANA_2, QueueMove::Up)
                .await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.missing_tags_of(&[ids::HTUI_ANA_2], ids::BOX).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.last_closed_batch(ids::BOX).await,
            Err(StoreError::Unreachable(_))
        ));
        cache.close().await;
    }

    /// MOD-159 M1 plan D12: the memory backend forwards the indexer lease to its `MemStore`, so
    /// the overlay tests run over it; offline there is no lease to take or read, so every verb is
    /// refused rather than answered from the mirror (which has no `indexer_lease`).
    #[tokio::test]
    async fn the_indexer_lease_forwards_in_memory_and_is_refused_offline() {
        use htui_core::model::{BoxId, IndexedCollection, LeaseTake};
        use htui_core::store::{IndexerLeaseStore, StoreError};
        use uuid::Uuid;

        let ttl = TimeDelta::minutes(2);
        let (box_id, owner) = (BoxId::new(), Uuid::now_v7());
        let memory = Backend::memory(MemStore::new());
        let global = IndexedCollection::Global;
        assert_eq!(
            memory
                .take_indexer_lease(&global, box_id, owner, ttl)
                .await
                .expect("take in memory"),
            LeaseTake::Taken
        );
        assert_eq!(
            memory
                .take_indexer_lease(&global, box_id, owner, ttl)
                .await
                .expect("take again in memory"),
            LeaseTake::Ours
        );
        assert!(
            memory
                .renew_indexer_lease(&global, owner, ttl)
                .await
                .expect("renew in memory")
        );
        let lease = memory
            .indexer_lease(&global)
            .await
            .expect("read in memory")
            .expect("the take wrote a row");
        assert_eq!(lease.box_id, Some(box_id));
        assert!(lease.live);
        assert!(
            memory
                .release_indexer_lease(&global, owner)
                .await
                .expect("release one in memory")
        );
        assert!(
            !memory
                .indexer_lease(&global)
                .await
                .expect("read in memory")
                .expect("a release keeps the row")
                .live
        );
        assert_eq!(
            memory
                .take_indexer_lease(&global, box_id, owner, ttl)
                .await
                .expect("take after the release"),
            LeaseTake::Taken
        );
        assert_eq!(
            memory
                .request_indexer_pass(&global)
                .await
                .expect("request in memory")
                .expect("the lease is held live")
                .box_id,
            Some(box_id)
        );
        assert!(
            memory
                .claim_indexer_pass(&global, owner)
                .await
                .expect("claim in memory")
        );
        assert!(
            !memory
                .claim_indexer_pass(&global, owner)
                .await
                .expect("claim again in memory")
        );
        assert_eq!(
            memory
                .release_indexer_leases(owner)
                .await
                .expect("release in memory"),
            1
        );

        let root = tempfile::tempdir().expect("temp root");
        let cache = cache(root.path()).await;
        let offline = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        assert!(matches!(
            offline
                .take_indexer_lease(&global, box_id, owner, ttl)
                .await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.renew_indexer_lease(&global, owner, ttl).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.release_indexer_leases(owner).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.release_indexer_lease(&global, owner).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.indexer_lease(&global).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.request_indexer_pass(&global).await,
            Err(StoreError::Unreachable(_))
        ));
        assert!(matches!(
            offline.claim_indexer_pass(&global, owner).await,
            Err(StoreError::Unreachable(_))
        ));
        cache.close().await;
    }

    /// MOD-112 M3 plan D8: the change read forwards in memory, so `MemIndex::sync` reads through
    /// a memory backend; offline the mirror holds neither the clock nor every row the read joins,
    /// so each of the six is refused with the orchestration-offline sentence.
    #[tokio::test]
    async fn the_change_read_forwards_in_memory_and_is_refused_offline() {
        use std::collections::BTreeMap;

        use htui_core::fixtures::ids;
        use htui_core::store::{IndexChangesStore, StoreError};

        use crate::writer::DATABASE_UNREACHABLE;

        let projects = [ids::PROJECT_HTUI];
        let memory = Backend::memory(MemStore::demo());
        let store = MemStore::demo();
        let since = memory.index_clock().await.expect("clock in memory");
        assert_eq!(
            memory
                .index_changes(&projects, since)
                .await
                .expect("changes in memory"),
            store
                .index_changes(&projects, since)
                .await
                .expect("changes in the store")
        );
        assert_eq!(
            memory
                .index_notes(ids::PROJECT_HTUI)
                .await
                .expect("notes in memory"),
            store
                .index_notes(ids::PROJECT_HTUI)
                .await
                .expect("notes in the store")
        );
        let heads = memory
            .index_transcript_heads(&projects)
            .await
            .expect("heads in memory");
        assert_eq!(
            heads,
            store
                .index_transcript_heads(&projects)
                .await
                .expect("heads in the store")
        );
        assert!(!heads.is_empty(), "the demo's item runs have events");
        assert_eq!(
            memory
                .index_transcripts(&projects, &BTreeMap::new())
                .await
                .expect("transcripts in memory"),
            store
                .index_transcripts(&projects, &BTreeMap::new())
                .await
                .expect("transcripts in the store")
        );
        let keys = [(ids::STEP_PLAN, 0)];
        assert_eq!(
            memory.index_events(&keys).await.expect("events in memory"),
            store
                .index_events(&keys)
                .await
                .expect("events in the store")
        );

        let root = tempfile::tempdir().expect("temp root");
        let cache = cache(root.path()).await;
        let offline = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        let refused = |answer: Result<(), StoreError>, read: &str| {
            assert!(
                matches!(&answer, Err(StoreError::Unreachable(said)) if said == DATABASE_UNREACHABLE),
                "{read} offline answered {answer:?}"
            );
        };
        refused(offline.index_clock().await.map(drop), "index_clock");
        refused(
            offline.index_changes(&projects, since).await.map(drop),
            "index_changes",
        );
        refused(
            offline.index_notes(ids::PROJECT_HTUI).await.map(drop),
            "index_notes",
        );
        refused(
            offline.index_transcript_heads(&projects).await.map(drop),
            "index_transcript_heads",
        );
        refused(
            offline
                .index_transcripts(&projects, &BTreeMap::new())
                .await
                .map(drop),
            "index_transcripts",
        );
        refused(offline.index_events(&keys).await.map(drop), "index_events");
        cache.close().await;
    }

    /// MOD-167 M2 plan S11: the neighbour checks forward in memory, so `Indexer::sync` records
    /// through a memory backend and the entry detail reads back through it; offline each of the
    /// three is refused with the orchestration-offline sentence, as the change read's are.
    #[tokio::test]
    async fn the_neighbour_checks_forward_in_memory_and_are_refused_offline() {
        use std::collections::BTreeSet;

        use htui_core::fixtures::ids;
        use htui_core::model::{
            IndexedCollection, MemoryBody, MemoryEntryId, MemoryKind, MemoryNeighbour,
            MemoryNeighbourCheck, MemoryNeighbourScore, MemoryState, MemorySubject, NewMemoryEntry,
        };
        use htui_core::scrub::MinimalScrubber;
        use htui_core::store::{MemoryNeighbourStore, StoreError, WriteStore};

        use crate::writer::DATABASE_UNREACHABLE;

        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        let store = MemStore::demo();
        let mut entries = Vec::new();
        for subject in ["First", "Second"] {
            let entry = store
                .create_memory_entry(
                    ids::PROJECT_HTUI,
                    NewMemoryEntry {
                        id: MemoryEntryId::new(),
                        kind: MemoryKind::Fact,
                        subject: MemorySubject::new(subject, &scrubber).expect("a plain subject"),
                        body: MemoryBody::new("A plain body.", &scrubber).expect("a plain body"),
                        created_by: ids::USER,
                        box_id: None,
                    },
                )
                .await
                .expect("the store takes the entry");
            entries.push(entry);
        }
        let (first, second) = (entries[0].id, entries[1].id);
        let collection = IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM);
        let embedder = serde_json::json!({"model": "mem-terms"});
        let check = MemoryNeighbourCheck {
            entry: first,
            version: 1,
            collection,
            embedder: embedder.clone(),
            neighbours: vec![MemoryNeighbourScore {
                entry: second,
                cosine: 0.75,
            }],
        };

        let memory = Backend::memory(store);
        assert_eq!(
            memory
                .memory_neighbour_checks(&collection, &embedder, &[first, second])
                .await
                .expect("checks in memory"),
            BTreeSet::new(),
            "nothing is checked yet"
        );
        assert_eq!(
            memory
                .memory_neighbours(first)
                .await
                .expect("neighbours in memory"),
            None,
            "an entry nobody has checked"
        );
        memory
            .record_memory_neighbours(&check)
            .await
            .expect("record in memory");
        assert_eq!(
            memory
                .memory_neighbour_checks(&collection, &embedder, &[first, second])
                .await
                .expect("checks in memory"),
            BTreeSet::from([(first, 1)]),
            "the recorded check counts"
        );
        assert_eq!(
            memory
                .memory_neighbours(first)
                .await
                .expect("neighbours in memory"),
            Some(vec![MemoryNeighbour {
                entry: second,
                subject: "Second".to_owned(),
                state: MemoryState::Active,
                cosine: 0.75,
            }]),
            "the neighbour reads back with its current subject and state"
        );

        let root = tempfile::tempdir().expect("temp root");
        let cache = cache(root.path()).await;
        let offline = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        let refused = |answer: Result<(), StoreError>, read: &str| {
            assert!(
                matches!(&answer, Err(StoreError::Unreachable(said)) if said == DATABASE_UNREACHABLE),
                "{read} offline answered {answer:?}"
            );
        };
        refused(
            offline
                .memory_neighbour_checks(&collection, &embedder, &[first])
                .await
                .map(drop),
            "memory_neighbour_checks",
        );
        refused(
            offline.record_memory_neighbours(&check).await,
            "record_memory_neighbours",
        );
        refused(
            offline.memory_neighbours(first).await.map(drop),
            "memory_neighbours",
        );
        cache.close().await;
    }
}
