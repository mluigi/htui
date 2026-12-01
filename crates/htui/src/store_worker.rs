//! The only task that owns a [`Backend`] (plan D4).
//!
//! The UI side holds two unbounded channels and nothing else: `R-NF-3` ("no store handle on the
//! render side") is a fact about this module's ownership, not a convention. [`serve`] is the pure
//! request -> reply function; [`spawn`] is a loop around it, and the test harness calls it inline
//! so snapshots need no sleeps (blueprint C.1, C.8).
//!
//! **The channels stay unbounded** (MOD-1 D4). A bounded pair would make `App::dispatch` either
//! `.await` on a full queue - on the render task, which `R-NF-3` forbids - or drop requests, and
//! the reply half would let a slow UI stall the one task that owns the store. Backpressure is
//! deferred until `PgStore` read latency has actually been measured against a populated database;
//! until then the queue depth is bounded in practice by the keystrokes a user can produce.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, SubsecRound as _, Utc};
use htui_agent::auth::loopback::{ListenerReply, RedirectUrl};
use htui_agent::auth::{AuthCall, AuthChoice, AuthMethodInfo};
use htui_agent::driver::{AgentSessionRef, DriverCaps, PermissionAnswer, PermissionRequestId};
use htui_agent::event::{DriverEnvelope, StopReason};
use htui_agent::probe::ProbeStatus;
use htui_core::model::CoordinatorOwner;
use htui_core::model::{ACTIVITY_PAGE, ActivityPage, Executor, Vcs};
use htui_core::model::{
    AgentId, AgentSummary, AnswerOutcome, BatchClose, BatchId, BindingChange, BindingKey,
    BindingKind, BoxChoices, BoxEdit, BoxId, BoxInfo, CitationKind, CommandId, CommandPatch,
    Document, DocumentHead, DocumentId, EditReason, EntryStatus, EnvPresetId, EnvPresetPatch,
    FollowUpRequest, FollowUpText, GraphBody, Item, ItemFilter, ItemId, ItemKindId, ItemKindPatch,
    ItemSpec, ItemSummary, KeyQualifier, LinkGraph, LiveView, McpServerId, McpServerPatch,
    NewFollowUp, NewPersona, Note, PermissionId, Persona, PersonaId, PersonaPatch, PhaseId,
    PhasePatch, Priority, ProjectId, ProjectPatch, ProjectRef, ProjectType, RelayView, RepoId,
    RepoPatch, RequirementId, RunCommandId, RunStatus, RunSummary, Scope, SessionEvent, SkillId,
    SkillPatch, SpecChanges, StepGraphId, StepGraphPatch, StepId, StopMode, TIMESTAMPTZ_DIGITS,
    ToolCallCount, WaitingPermission, WorkspaceId, WorkspacePatch, WorkspaceRunCounts,
    WorkspaceStop, WorkspaceSummary,
};
use htui_core::model::{
    CatalogueUpdateReport, ComponentCatalogueState, ComponentId, ComponentKind, ComponentKindId,
    ComponentKindSpec, ComponentPort, NewComponent, NewComponentKind, UseChoice,
};
use htui_core::model::{
    Draft, DraftId, DraftRef, RequirementDraftText, Status, StatusRequest, StatusRequestId,
};
use htui_core::model::{
    LogShipLevel, MemoryBody, MemoryEntry, MemoryEntryId, MemoryKind, MemorySubject, OwnerDocument,
    QueueMove, QueueOverview, QueueSetting, WorkerLogLine,
};
use htui_core::prompt::SettingKey;
use htui_core::root_path::{DirListing, RootRefusal, list_dirs};
use htui_core::secret::{SecretScope, SecretSource};
use htui_core::store::{
    ActivityStore as _, CasOutcome, DeleteReach, DeleteTarget, MemStore, PER_USER_CAP, QueueTarget,
    QueueToken, ReadStore, Result as StoreResult, SettingRung, StoreError, WorkerLogStore as _,
    WriteStore,
};
use htui_store::cache::refresh::{RefreshSettings, Refresher};
use htui_store::vector::SearchQuery;
use htui_store::{
    Backend, ConnEvent, DATABASE_UNREACHABLE, Dsn, Heard, PgStore, ScopeKeys, Started, Writer,
    connect, hints,
};
use htui_worker::WaitingView;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::agent_settings::{self, AgentDraft, AgentWrite};
use crate::agent_worker::{AgentRuntime, Served};
use crate::box_settings::{self, BoxesSnapshot};
use crate::catalogue::{self, CatalogueSnapshot, EditorSettings};
use crate::component_kind_settings;
use crate::components::{self, ComponentsChange, ComponentsRead};
use crate::concepts_worker::{self, ConceptsReply, ConceptsRuntime, ConceptsServed};
use crate::connection::{self, Attempt, AttemptOutcome, ConnectionSnapshot};
use crate::follow::{FOLLOW_POLL, Follower, Followers, HintBatch, HintGate};
use crate::hand_written::{self, DocumentFormContext, HandText};
use crate::hierarchy::{self, HierarchySnapshot, InferReport, MirrorAfterDelete, ScopeWrite};
use crate::item_writes::{self, ItemDivergence, ItemFormContext, ItemWrite};
use crate::live_relay::{LiveHeard, LiveLink, LiveRelayIo, LiveSlot, PgLiveIo};
use crate::memory::{self, MemoryDetail, MemoryWrite};
use crate::owner_documents::{self, DocumentOwner};
use crate::persona_import::PersonaImports;
use crate::persona_settings::{self, PersonaWrite};
use crate::prompt_settings::{self, SettingsSnapshot};
use crate::queue_overview;
use crate::queue_settings::{self, QueueSettingsSnapshot};
use crate::requirements::{
    self, ItemCitations, RequirementDetail, RequirementDraft, RequirementDraftReview,
    RequirementText, RequirementWrite, RequirementsSnapshot,
};
use crate::run_worker::{LiveChats, RunRuntime, RunServed, TuiRuns as _};
use crate::secrets_settings::{self, IdentityEntry, Redacted, SecretCheck, SecretsSnapshot};
use crate::skill_import::SkillImports;
use crate::skills::{
    self, CommandDraft, CommandWrite, EnvPresetDraft, EnvPresetWrite, McpServerDraft,
    McpServerWrite, SkillWrite, SkillsSnapshot, StaleWhat,
};
use crate::stop_report::{ResumeWrite, StopTarget, StopWrite};
use crate::target_settings::{self, TargetsSnapshot};
use crate::templates::{self, TemplateBody, TemplatesSnapshot};
use crate::ui::overlay::OverlayId;
use crate::ui::tabs::TabId;
use crate::worker_log::ship::{PER_BOX_CAP, retention_cut};
use crate::workspace_setup::{self, EditOutcome, ProjectSource, TargetChoices, TargetWrite};
use crate::workspaces::{self, WorkspaceOverview};

/// Monotonic request counter, minted by `App::dispatch` (blueprint C.2).
pub type Seq = u64;

/// The address of a reply nobody asked for: `App::dispatch` counts up from 0 and never reaches
/// it, so the freshness gate drops it after `observe_reply` (MOD-7 D13).
pub const UNSOLICITED: Seq = Seq::MAX;

/// [`StoreRequest::name`] of the preview, named once so the deferred task's `Failed` replies carry
/// the same string the request does (`preview::run_preview` cannot call `name()` — it no longer has
/// the request).
pub const PROMPT_PREVIEW: &str = "prompt_preview";

/// [`StoreRequest::name`] of [`StoreRequest::ListDir`] (MOD-49 plan P3, blueprint D2). Not in
/// `hierarchy::REQUEST_NAMES`: a listing reads this box's filesystem and no store, so it is not one
/// of the fourteen offline refusals, and the Hierarchy section matches its `Failed` by this name.
pub const LIST_DIR: &str = "list_dir";

/// [`StoreRequest::name`] of the seven queue requests (MOD-12 D9, M3 D7), in variant order: the
/// Backlog matches a queue request's `Failed` by these, and the queue overlay by its two.
pub const QUEUE_REQUEST_NAMES: [&str; 7] = [
    "queue_state",
    "queue_item",
    "dequeue_item",
    "resume_queue",
    "pause_queue",
    "queue_overview",
    "move_queue_entry",
];

/// The most entries one [`StoreReply::DirListing`] carries; the rest is its `more` (MOD-49 P4).
pub const LIST_CAP: usize = 1000;

/// How long one listing may take before it is answered as refused (MOD-49 review M-1): a hung
/// NFS, sshfs or autofs mount never returns from `stat` or `read_dir`, and the picker must hear
/// back rather than read `reading…` forever.
pub const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// What [`serve`] answers an orchestrator command with when no `RunRuntime` serves it (blueprint
/// D183): the test harness without one.
pub const NO_RUN_RUNTIME: &str = "no run runtime in this build";

/// What `try_serve` answers an agent-runtime request with when no `AgentRuntime` serves it: a
/// loop or harness built without one.
pub const NO_AGENT_RUNTIME: &str = "no agent runtime in this build";

/// What a promotion is answered with, after its engine writes, by a test harness that has a run
/// runtime and no chat runtime to bind the promoted step to (blueprint D181). The store loop always
/// holds both.
pub const PROMOTION_NEEDS_CHAT: &str = "promotion needs the chat runtime";

/// MOD-55: the help request's name, shared by the runtime and the editors.
pub const EDIT_HELP: &str = "edit_help";

/// MOD-118 M3 D4: the rewrite request's name, shared by the runtime and the new-requirement modal.
pub const REQUIREMENT_REWRITE: &str = "requirement_rewrite";

/// MOD-118 M3 D4: what a [`StoreRequest::RequirementRewrite`] is answered with when no light model
/// is set (or its value does not resolve); nothing is started.
pub const NO_LIGHT_MODEL: &str =
    "no light model is set (Settings \u{203a} Prompt \u{203a} Light model)";

/// MOD-136 M3 S8: the sentence after a slug when a message names a coordinator its project has not
/// set: `{slug} has no coordinator agent: Settings sets one`.
pub const NO_COORDINATOR: &str = "no coordinator agent: Settings sets one";

/// Who asked, and therefore who the reply is addressed to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The shell itself: top-bar reads and the startup workspace list.
    App,
    /// A registered tab.
    Tab(TabId),
    /// An open overlay. A reply to a popped overlay is dropped.
    Overlay(OverlayId),
}

/// One seed tool's latest version as the runtime last read it (MOD-179 M2-D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLatest {
    /// The tool seed key.
    pub key: String,
    /// The box probe key the seed entry names, so a view never reads the seed itself.
    pub probe: String,
    /// The latest version, without a leading `v`, or why it could not be read.
    pub latest: Result<String, String>,
    /// When the read answered.
    pub read_at: DateTime<Utc>,
}

/// MOD-12 D9: this box's queue as the Backlog needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueView {
    /// The queued items in queue order (M3 D2): `position NULLS LAST, priority DESC, created_at,
    /// id`.
    pub entries: Vec<ItemId>,
    /// The open batch; `None` = paused (D2).
    pub open_batch: Option<BatchId>,
    /// The memory backend, i.e. `htui --demo`: its runtime never admits (no claim scan,
    /// blueprint deviation 6), so an open batch runs nothing (review L3). Not a "runs here"
    /// test: a Postgres box whose executor is a headless worker does run its queue.
    pub demo: bool,
}

/// A request on its way to the worker.
#[derive(Debug)]
pub struct RequestEnvelope {
    /// Staleness stamp (blueprint C.2).
    pub seq: Seq,
    /// Who asked.
    pub origin: Origin,
    /// What was asked.
    pub request: StoreRequest,
}

/// A reply on its way back to the UI.
#[derive(Debug, Clone)]
pub struct ReplyEnvelope {
    /// The `seq` of the request this answers.
    pub seq: Seq,
    /// Who asked, and therefore who receives it.
    pub origin: Origin,
    /// The answer.
    pub reply: StoreReply,
}

/// Serves one request. Pure: no channels, no state, no logging.
///
/// A `StoreError` becomes [`StoreReply::Failed`] rather than a panic or a dropped reply, so the
/// asking view always hears back exactly once.
///
/// The two connection-aware requests are answered here as far as a `&Backend` can answer them —
/// [`StoreRequest::StoreState`] without a pending count, [`StoreRequest::ApplyMigrations`] with
/// nothing to apply — because the pending count and the store it belongs to are state of the
/// [`spawn`] loop, which intercepts both before reaching here. This is the answer the test harness
/// and a `--demo` shell get, and both are right: a `MemStore` has no schema to migrate.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> StoreReply {
    match try_serve(backend, request).await {
        Ok(reply) => reply,
        Err(err) => failed_for(request, &err),
    }
}

/// [`serve`], with the `Settings > Qdrant` requests answered under `env` instead of this
/// process's `HTUI_QDRANT_*` (blueprint P-13): the test harness's entry, so a test over a real
/// backend reads no override it was not handed, in a sandbox that sets them or on the host.
/// [`StoreRequest::is_qdrant`] picks them (MOD-158 R1, C-L5), so a new one cannot fall back to
/// the process's environment here.
#[cfg(any(test, feature = "testkit"))]
pub async fn serve_with_qdrant_env(
    backend: &Backend,
    request: &StoreRequest,
    env: &htui_store::secret::QdrantEnv,
) -> StoreReply {
    if !request.is_qdrant() {
        return serve(backend, request).await;
    }
    match crate::qdrant_settings_info::serve_with(backend, request, env).await {
        Ok(reply) => reply,
        Err(err) => failed(request.name(), &err),
    }
}

/// MOD-69 review L4: the open permissions, or `None` (unknown, as offline) when their read fails
/// for any reason but [`StoreError::Unreachable`], which propagates so `go_offline` still fires.
/// A broken permission read then costs the list its permission rows, not the whole reply. This is
/// also `htui waiting --json`'s rule (MOD-92).
pub(crate) fn permissions_or_unknown(
    read: StoreResult<Vec<WaitingPermission>>,
) -> StoreResult<Option<Vec<WaitingPermission>>> {
    match read {
        Ok(permissions) => Ok(Some(permissions)),
        Err(err @ StoreError::Unreachable(_)) => Err(err),
        Err(err) => {
            tracing::warn!(%err, "the waiting list's permission read failed; listing none");
            Ok(None)
        }
    }
}

/// MOD-112 M5 D11: the pending drafts, or none when their read fails for any reason but
/// [`StoreError::Unreachable`], which propagates: [`permissions_or_unknown`]'s rule, so a broken
/// draft read costs the list its draft rows, not the whole reply. Also `htui waiting --json`'s.
pub(crate) fn drafts_or_none<T>(read: StoreResult<Vec<T>>) -> StoreResult<Vec<T>> {
    match read {
        Ok(drafts) => Ok(drafts),
        Err(err @ StoreError::Unreachable(_)) => Err(err),
        Err(err) => {
            tracing::warn!(%err, "the waiting list's draft read failed; listing none");
            Ok(Vec::new())
        }
    }
}

/// [`StoreRequest::Waiting`]. MOD-69 plan D1, D4, D6: one candidate read, plus the open
/// permissions online; the classification is the engine's own guards (`htui_worker::waiting`). An
/// `Unreachable` from either read propagates, so `go_offline` still drops the backend (blueprint
/// H-12); any other failure of the permission read only leaves them unknown (review L4).
///
/// `read_permissions` is the writer's permission read. [`try_serve`] passes
/// [`WriteStore::open_permissions`]; it is a parameter only so a test can make it fail with
/// something other than `Unreachable`, which no [`Backend`] can be made to do (review R2).
pub(crate) async fn serve_waiting(
    backend: &Backend,
    scope: &Scope,
    read_permissions: impl AsyncFnOnce(&Writer, &Scope) -> StoreResult<Vec<WaitingPermission>>,
) -> StoreResult<StoreReply> {
    // The TUI's scope is always a whole workspace (`set_scope`), so it always widens (V5).
    let (read, keys) = waiting_reads(backend, scope, true).await?;
    let active = backend.active_runs(&read).await?;
    let mut candidates = backend.waiting_candidates(&read).await?;
    let writer = backend.writer();
    // MOD-132 M3 P5: `run_collect` is not mirrored, so the `collect` rows' facts are read online
    // only; offline they keep the generic text.
    if let Some(writer) = &writer {
        htui_worker::collect_facts(writer, &mut candidates).await?;
    }
    let permissions = match &writer {
        Some(writer) => permissions_or_unknown(read_permissions(writer, &read).await)?,
        None => None,
    };
    // MOD-112 M5 D11 and MOD-118 M4 D11: `item_draft` and `requirement_draft` are not mirrored,
    // so offline lists no drafts; online the item drafts come first, then the requirement drafts.
    let (drafts, status_requests) = match &writer {
        Some(writer) => {
            let mut drafts =
                drafts_or_none(htui_core::store::DraftStore::pending_drafts(writer, &read).await)?;
            drafts.extend(drafts_or_none(
                htui_core::store::DraftStore::pending_requirement_drafts(writer, &read).await,
            )?);
            let status_requests = drafts_or_none(
                htui_core::store::DraftStore::pending_status_requests(writer, &read).await,
            )?;
            (drafts, status_requests)
        }
        None => (Vec::new(), Vec::new()),
    };
    Ok(StoreReply::Waiting {
        // MOD-147 D10: the asked scope, not the widened one: the top bar keeps a reply only for
        // the scope it asked about (`app/update.rs`).
        scope: scope.clone(),
        // Review L3 with L4: no writer is offline; a writer with unknown permissions is a failed
        // read online, which the overlay must not call offline.
        view: WaitingView {
            offline: writer.is_none(),
            ..htui_worker::waiting(
                &read,
                active,
                &candidates,
                permissions.as_deref(),
                &drafts,
                &status_requests,
                &keys,
            )
        },
    })
}

/// MOD-147 D10, D11: the scope the waiting reads use — with `widen`, the asked one with the
/// workspace's scope row first, when it has one — and the key qualifier over it (slug and kind
/// prefixes per project). The reply still names the asked scope (`app/update.rs`).
///
/// MOD-170: both come from one [`WaitingKeysRead::waiting_keys`], which is one Postgres query
/// online (the top bar asks once a second); it was a scope-row read plus a `project` and a kinds
/// read per scope project. The store worker reads through [`Backend`] (the mirror offline), the CLI
/// through its read-only [`PgStore`]. A project the store no longer holds is left out of the
/// qualifier, so its keys print bare.
pub(crate) async fn waiting_reads<S: WaitingKeysRead>(
    store: &S,
    scope: &Scope,
    widen: bool,
) -> StoreResult<(Scope, KeyQualifier)> {
    let keys = store
        .waiting_keys(widen.then_some(scope.workspace_id), &scope.project_ids)
        .await?;
    let read = keys
        .scope_row
        .map_or_else(|| scope.clone(), |row| scope.with_scope_row(row));
    let projects: Vec<_> = read
        .project_ids
        .iter()
        .filter_map(|id| keys.projects.iter().find(|(held, ..)| held == id).cloned())
        .collect();
    Ok((read, KeyQualifier::new(projects)))
}

/// The two stores [`waiting_reads`] reads (MOD-147 V7, MOD-170): the scope row and each project's
/// slug and kind prefixes, in one read.
pub(crate) trait WaitingKeysRead {
    /// [`Backend::waiting_keys`]: Postgres in one query, the mirror or memory per project.
    async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> StoreResult<ScopeKeys>;
}

impl WaitingKeysRead for Backend {
    async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> StoreResult<ScopeKeys> {
        Backend::waiting_keys(self, workspace, ids).await
    }
}

impl WaitingKeysRead for PgStore {
    async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> StoreResult<ScopeKeys> {
        PgStore::waiting_keys(self, workspace, ids).await
    }
}

/// [`StoreRequest::SweepRetention`] (MOD-122 M3 plan D6, blueprint F6): both tables at one cut
/// through the writer; offline there is none, so nothing is swept and nothing refused.
///
/// Review R1 L2: both prunes run whatever the other answers, as `ship.rs`'s sweep does, and the
/// answer is then the first failure. `prune_logs` is the writer's worker-log prune; [`try_serve`]
/// passes [`WorkerLogStore::prune_worker_logs`](htui_core::store::WorkerLogStore::prune_worker_logs),
/// and it is a parameter only so a test can make it fail, which no [`Backend`] can be made to do
/// (as `serve_waiting`'s permission read is).
async fn sweep_retention(
    backend: &Backend,
    prune_logs: impl AsyncFnOnce(&Writer, DateTime<Utc>) -> StoreResult<u64>,
) -> StoreResult<StoreReply> {
    let Some(writer) = backend.writer() else {
        return Ok(StoreReply::RetentionSwept(0));
    };
    let cut = retention_cut(&backend.app_settings().await?, Utc::now());
    let logs = prune_logs(&writer, cut).await;
    let events = writer.prune_activity(cut, PER_USER_CAP).await;
    Ok(StoreReply::RetentionSwept(logs?.saturating_add(events?)))
}

/// The most rows one [`StoreRequest::WorkerLogs`] answers (MOD-122 M2 D10, blueprint F5).
pub const WORKER_LOGS_LIMIT: u32 = 2_000;

/// The most events one [`StoreRequest::Activity`] answers (MOD-122 M3 blueprint F7): one page.
pub const ACTIVITY_LIMIT: u32 = ACTIVITY_PAGE;

/// [`serve`] with the `StoreError` still visible, for the one caller that has to act on it.
///
/// [`spawn`] needs to tell [`StoreError::Unreachable`] from every other failure so it can drop an
/// `Online` backend onto the mirror, and [`StoreReply::Failed`] carries only rendered text - which
/// is what the asking view shows. Widening the reply with a machine-readable field would put a
/// store concept into every view for the benefit of one match in this file.
async fn try_serve(backend: &Backend, request: &StoreRequest) -> StoreResult<StoreReply> {
    Ok(match request {
        StoreRequest::Workspaces => StoreReply::Workspaces(backend.workspaces().await?),
        StoreRequest::BoxInfo => StoreReply::BoxInfo(backend.box_info().await?),
        StoreRequest::Waiting { scope } => {
            serve_waiting(backend, scope, async |writer, scope| {
                WriteStore::open_permissions(writer, scope).await
            })
            .await?
        }
        StoreRequest::Items {
            scope,
            filter,
            ready_here,
        } => serve_items(backend, scope, filter, *ready_here).await?,
        StoreRequest::Item(id) => StoreReply::Item(Box::new(backend.item(*id).await?)),
        StoreRequest::Links { id, hops } => StoreReply::Links(backend.links(*id, *hops).await?),
        StoreRequest::Documents(id) => StoreReply::Documents(backend.documents(*id).await?),
        StoreRequest::Notes(id) => StoreReply::Notes(backend.notes(*id).await?),
        StoreRequest::Runs(id) => StoreReply::Runs(backend.runs(*id).await?),
        // MOD-72 D4: an ordinary read, so an `Unreachable` drops an `Online` backend onto the
        // mirror, which answers from its window (plan D2) - unlike `RelayView`, which is the
        // writer's.
        StoreRequest::ToolCalls { item } => StoreReply::ToolCalls {
            item: *item,
            counts: backend.tool_call_counts(*item).await?,
        },
        StoreRequest::Agents => StoreReply::Agents(backend.agents().await?),
        // Served through the ordinary read path on purpose: an `Unreachable` from it drops an
        // `Online` backend onto the mirror exactly as any other read does, and the replay then
        // answers from whatever the mirror kept.
        StoreRequest::StepEvents(step) => StoreReply::StepEvents {
            step_id: *step,
            events: backend.step_events(*step).await?,
        },
        // The seven chat requests (MOD-55's help and MOD-118's rewrite among them) need the
        // worker loop's own state (the live sessions), and the three probes (MOD-44 M3's target
        // probe among them), the preview, the three install requests, MOD-179's two tool install
        // ones, MOD-131 M4's two target install ones and MOD-179's
        // latest-version read, MOD-128 M2's readiness read, MOD-21's four login ones, MOD-22's
        // delivery, MOD-66's tool-paths write, MOD-10 M4's provider and scope checks and
        // MOD-117's catalogue update (it reads the network) need the runtime that owns their
        // tasks (or its cache), so all twenty-nine are served ahead of this function, exactly as
        // `ApplyMigrations` is.
        // One of them that reaches here at all belongs to a caller with no runtime — the test
        // harness without one — and saying so is more use than a panic.
        StoreRequest::PromptPreview { .. }
        | StoreRequest::ChatStart { .. }
        | StoreRequest::ChatSend { .. }
        | StoreRequest::ChatAnswer { .. }
        | StoreRequest::ChatCancel { .. }
        | StoreRequest::CoordinatorSend { .. }
        | StoreRequest::CoordinatorAsk { .. }
        | StoreRequest::CoordinatorAnswer { .. }
        | StoreRequest::ChatFollow { .. }
        | StoreRequest::EditHelp { .. }
        | StoreRequest::RequirementRewrite { .. }
        | StoreRequest::ProbeAgents
        | StoreRequest::ProbeBox
        | StoreRequest::ProbeTarget(_)
        | StoreRequest::InstallPlan { .. }
        | StoreRequest::InstallConfirm { .. }
        | StoreRequest::InstallCancel
        | StoreRequest::ToolInstallPlan { .. }
        | StoreRequest::ToolInstallConfirm { .. }
        | StoreRequest::TargetInstallPlan { .. }
        | StoreRequest::TargetInstallConfirm { .. }
        | StoreRequest::ToolVersions { .. }
        | StoreRequest::BundleReadiness { .. }
        | StoreRequest::AuthStart { .. }
        | StoreRequest::AuthChoose { .. }
        | StoreRequest::AuthOpen { .. }
        | StoreRequest::AuthDeliver { .. }
        | StoreRequest::AuthCancel
        | StoreRequest::SetToolPaths { .. }
        | StoreRequest::CheckSecretProvider
        | StoreRequest::CheckSecretScope { .. }
        | StoreRequest::UpdateComponentCatalogue
        // MOD-117 M3 D10: the component host's five, served off the loop by the runtime.
        | StoreRequest::ComponentStatus(..)
        | StoreRequest::StartComponent { .. }
        | StoreRequest::StopComponent { .. }
        | StoreRequest::RetireComponents(..)
        | StoreRequest::SyncComponentSecrets(..) => StoreReply::Failed {
            request: request.name(),
            message: NO_AGENT_RUNTIME.to_owned(),
        },
        // The fourteen hierarchy requests plus MOD-10 M4's scope write (D6; not one of
        // `hierarchy::REQUEST_NAMES`, blueprint A-11) and the Secrets section's tree read (R1
        // L-3), or-ed rather than guarded: this `match` has no wildcard, and an arm with a guard
        // does not count towards exhaustivity, so `_ if …` would be an E0004 here (MOD-15 M3 plan
        // F-12). The `?` is what keeps `spawn`'s `go_offline` working: an `Unreachable` from
        // `hierarchy::serve` still drops an `Online` backend onto the mirror exactly as any other
        // read does.
        StoreRequest::Hierarchy(..)
        | StoreRequest::CreateWorkspace { .. }
        | StoreRequest::UpdateWorkspace { .. }
        | StoreRequest::SetWorkspaceRoot { .. }
        | StoreRequest::CreateProject { .. }
        | StoreRequest::UpdateProject { .. }
        | StoreRequest::CreateRepo { .. }
        | StoreRequest::UpdateRepo { .. }
        | StoreRequest::SetRepoPath { .. }
        | StoreRequest::DeleteReach(..)
        | StoreRequest::DeleteWorkspace(..)
        | StoreRequest::DeleteProject(..)
        | StoreRequest::InferRepoPaths(..)
        | StoreRequest::ArchiveRepo { .. }
        | StoreRequest::SetProjectSecretScope { .. }
        | StoreRequest::SecretsTree(..) => hierarchy::serve(backend, request).await?,
        // The thirteen catalogue requests, or-ed for the same reason the sixteen above are: a
        // guard does not count towards exhaustivity in a wildcard-free `match`, so `_ if …` would
        // be an E0004 here (MOD-15 M3 plan F-12, M4 plan F-2).
        StoreRequest::Catalogue(..)
        | StoreRequest::CreateKind { .. }
        | StoreRequest::UpdateKind { .. }
        | StoreRequest::DeleteKind { .. }
        | StoreRequest::CreateGraph { .. }
        | StoreRequest::UpdateGraph { .. }
        | StoreRequest::CreatePhase { .. }
        | StoreRequest::UpdatePhase { .. }
        | StoreRequest::SetPhaseBudget { .. }
        | StoreRequest::ReplaceGraph { .. }
        | StoreRequest::DeletePhase { .. }
        | StoreRequest::GraphBody(..)
        | StoreRequest::GraphEditorSettings => catalogue::serve(backend, request).await?,
        // The three prompt settings requests, or-ed for the same reason the twenty-six above are:
        // a guard does not count towards exhaustivity in a wildcard-free `match`, so `_ if …`
        // would be an E0004 here (MOD-15 M3 plan F-12, M5 plan F-13).
        StoreRequest::PromptSettings(..)
        | StoreRequest::SetSetting { .. }
        | StoreRequest::ClearSetting { .. } => prompt_settings::serve(backend, request).await?,
        // The two template requests, or-ed for the reason the arms above are: a guard does not count
        // towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan F-12).
        StoreRequest::Templates(..) | StoreRequest::SaveTemplate { .. } => {
            templates::serve(backend, request).await?
        }
        // The skill, MCP server, command and env preset requests, or-ed for the reason the arms
        // above are: a guard does not count towards exhaustivity in a wildcard-free `match`
        // (MOD-15 M3 plan F-12, MOD-9 D81, import plan D97).
        StoreRequest::Skills(..)
        | StoreRequest::CreateSkill { .. }
        | StoreRequest::EditSkill { .. }
        | StoreRequest::SaveSkillVersion { .. }
        | StoreRequest::SetSkillBinding { .. }
        | StoreRequest::ImportSkills { .. }
        | StoreRequest::CreateMcpServer { .. }
        | StoreRequest::EditMcpServer { .. }
        | StoreRequest::DeleteMcpServer { .. }
        | StoreRequest::CreateCommand { .. }
        | StoreRequest::EditCommand { .. }
        | StoreRequest::DeleteCommand { .. }
        | StoreRequest::CreateEnvPreset { .. }
        | StoreRequest::EditEnvPreset { .. }
        | StoreRequest::DeleteEnvPreset { .. }
        | StoreRequest::SetBundleSwitch { .. } => skills::serve(backend, request).await?,
        // The four connection requests, or-ed for the same reason the twenty-eight above are: a
        // guard does not count towards exhaustivity in a wildcard-free `match`, so `_ if …` would
        // be an E0004 here (MOD-15 M3 plan F-12, M6 plan D9). Only the read is answered: the three
        // writers need `reconnect`, `refresher` and the connect context, none of which a function
        // over `&Backend` can reach, so they are refused here and served by the loop below.
        StoreRequest::ConnectionInfo
        | StoreRequest::SetDsn(_)
        | StoreRequest::ClearDsn
        | StoreRequest::RebuildCache => connection::serve(backend, request).await?,
        // The four box requests, or-ed for the same reason the thirty-two above are: a guard
        // does not count towards exhaustivity in a wildcard-free `match`, so `_ if …` would be an
        // E0004 here (MOD-15 M3 plan F-12, MOD-7 milestone 2 D46, MOD-51 D4, MOD-122 M2 F9).
        // MOD-43 M1 P11 adds the run-on picker's read, served through the same writer gate.
        StoreRequest::Boxes
        | StoreRequest::EditBox { .. }
        | StoreRequest::SetProbeSpec { .. }
        | StoreRequest::SetBoxLogLevel { .. }
        | StoreRequest::RunOnChoices { .. } => box_settings::serve(backend, request).await?,
        // The three agent registry writes, or-ed for the reason the arms above are: a guard does
        // not count towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan F-12, MOD-23
        // D241). Served here, in the loop: one statement and one read each (`R-NF-3`).
        StoreRequest::CreateAgent { .. }
        | StoreRequest::EditAgent { .. }
        | StoreRequest::SetAgentOnBox { .. } => agent_settings::serve(backend, request).await?,
        // The five persona requests, or-ed for the reason the arms above are: a guard does not
        // count towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan F-12, MOD-26 M2
        // D21). Served here, in the loop: the import's file reads included (`R-NF-3`, I-11).
        StoreRequest::Personas
        | StoreRequest::CreatePersona { .. }
        | StoreRequest::UpdatePersona { .. }
        | StoreRequest::DeletePersona { .. }
        | StoreRequest::ImportPersonas { .. } => persona_settings::serve(backend, request).await?,
        // MOD-117 M1 D13: the five catalogue requests, or-ed for the same reason, through the
        // writer: neither table is mirrored, so offline they are refused before any read, and the
        // `?` keeps `go_offline` working. The update is the runtime's (refused above).
        StoreRequest::ComponentKinds
        | StoreRequest::AddComponentKind { .. }
        | StoreRequest::EditComponentKind { .. }
        | StoreRequest::DeleteComponentKind { .. }
        | StoreRequest::SetComponentCatalogueUrl { .. } => {
            component_kind_settings::serve(backend, request).await?
        }
        // MOD-117 M2 D12: the five component requests, or-ed for the same reason, through the
        // writer and inline (one read or write, then the `.htui/` files under `spawn_blocking`).
        // Neither table is mirrored, so offline they are refused before any read or disk step,
        // and the `?` keeps `go_offline` working.
        StoreRequest::WorkspaceComponents(..)
        | StoreRequest::ProposeComponentPorts { .. }
        | StoreRequest::AddComponent { .. }
        | StoreRequest::RemoveComponent { .. }
        | StoreRequest::SetComponentUse { .. } => components::serve(backend, request).await?,
        // MOD-146 D8: the project type registry, through the writer. `project_type` is not
        // mirrored, so offline it is refused before any read, as `Personas` is; the `?` keeps
        // `go_offline` working for an `Unreachable` from the read.
        StoreRequest::ProjectTypes => {
            let writer = backend
                .writer()
                .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
            StoreReply::ProjectTypes(WriteStore::project_types(&writer).await?)
        }
        // MOD-116 M1 D6: the workspaces' run counts, through the writer as `ProjectTypes` is:
        // `workspace_stop` is not mirrored, so offline it is refused before any read.
        StoreRequest::WorkspaceRunCounts => {
            let writer = backend
                .writer()
                .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
            StoreReply::WorkspaceRunCounts(WriteStore::workspace_run_counts(&writer).await?)
        }
        // MOD-116 M1 D7: the Workspaces tab's overview, assembled in its own module as the
        // hierarchy snapshot is; the `?` keeps `go_offline` working for an `Unreachable`.
        // MOD-116 M2 D4: the stop and resume writes are served there too, through the writer.
        StoreRequest::WorkspaceOverview(..)
        | StoreRequest::StopWorkspaces { .. }
        | StoreRequest::ResumeWorkspace { .. } => workspaces::serve(backend, request).await?,
        // MOD-116 M3 D4-D9: creating and editing workspaces and projects, and the default
        // target. The loop answers `NewProject` from its own task (D7); this arm is the rest's,
        // and `serve`'s for all five (the harness, `--demo`). The `?` keeps `go_offline` working.
        StoreRequest::NewWorkspace { .. }
        | StoreRequest::EditWorkspace { .. }
        | StoreRequest::NewProject { .. }
        | StoreRequest::TargetChoices(..)
        | StoreRequest::SetWorkspaceTarget { .. } => {
            workspace_setup::serve(backend, request).await?
        }
        // MOD-44 M3 P37, P38, P41: the Targets section's read, add and retire. The read answers
        // offline from the mirror; the writes go through the writer, so offline they are refused
        // before any write, and the `?` keeps `go_offline` working for an `Unreachable`.
        StoreRequest::Targets
        | StoreRequest::AddDockerTarget { .. }
        | StoreRequest::RetireTarget { .. }
        | StoreRequest::AddSshTarget { .. }
        | StoreRequest::AddSshDockerTarget { .. } => {
            target_settings::serve(backend, request).await?
        }
        // MOD-122 M2 D10, blueprint F5/F11: one read, inline. Offline answers empty (the tab
        // merges it, adding nothing); the `?` keeps `go_offline` working for an `Unreachable`.
        StoreRequest::WorkerLogs { after } => {
            StoreReply::WorkerLogs(backend.worker_logs(*after, WORKER_LOGS_LIMIT).await?)
        }
        // MOD-122 M3 plan D8: the feed and the workspaces `Workspaces` reads, inline. Offline
        // or connecting there is no feed, and the read is refused (review R1 M1): an empty page
        // would replace the panel's pinned rows with nothing, a refusal keeps its last rows.
        // Answered here rather than as an `Err`, so an already-offline backend never reaches
        // `go_offline`; online, the `?` keeps `go_offline` working for an `Unreachable`.
        StoreRequest::Activity { .. } if matches!(backend, Backend::Offline { .. }) => {
            StoreReply::Failed {
                request: request.name(),
                message: DATABASE_UNREACHABLE.to_owned(),
            }
        }
        StoreRequest::Activity { after } => StoreReply::Activity {
            page: backend.activity(*after, ACTIVITY_LIMIT).await?,
            workspaces: backend.workspaces().await?,
        },
        StoreRequest::SweepRetention => {
            sweep_retention(backend, async |writer, cut| {
                writer.prune_worker_logs(cut, PER_BOX_CAP).await
            })
            .await?
        }
        // The thirteen requirement requests, or-ed for the reason the arms above are: a guard does not
        // count towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan F-12, MOD-39 plan
        // P1).
        StoreRequest::Requirements(..)
        | StoreRequest::RequirementDetail(..)
        | StoreRequest::ItemRequirements(..)
        | StoreRequest::CreateRequirementArea { .. }
        | StoreRequest::MintRequirements { .. }
        | StoreRequest::AmendRequirement { .. }
        | StoreRequest::WithdrawRequirement { .. }
        | StoreRequest::CiteRequirement { .. }
        | StoreRequest::UnciteRequirement { .. }
        | StoreRequest::ReconfirmCitation { .. }
        | StoreRequest::RequirementDraftReview { .. }
        | StoreRequest::AcceptRequirementDraft { .. }
        | StoreRequest::RejectRequirementDraft { .. } => {
            requirements::serve(backend, request).await?
        }
        // The nine memory requests, or-ed for the reason the arms above are (MOD-15 M3 plan F-12,
        // MOD-163 D21, MOD-166 M3 D6).
        StoreRequest::MemoryEntries { .. }
        | StoreRequest::CreateMemoryEntry { .. }
        | StoreRequest::AmendMemoryEntry { .. }
        | StoreRequest::RetireMemoryEntry { .. }
        | StoreRequest::SupersedeMemoryEntry { .. }
        | StoreRequest::MemoryDetail { .. }
        | StoreRequest::ReconfirmMemoryEntry { .. }
        | StoreRequest::SetMemoryTrusted { .. }
        | StoreRequest::SetMemoryFacts { .. } => memory::serve(backend, request).await?,
        // The nine item requests, or-ed for the reason the arms above are: a guard does not
        // count towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan F-12, MOD-13
        // milestone 2 D1, MOD-112 M5 D12, MOD-154 D8).
        StoreRequest::ItemForm { .. }
        | StoreRequest::MintItem { .. }
        | StoreRequest::EditItem { .. }
        | StoreRequest::DraftForm { .. }
        | StoreRequest::AcceptDraft { .. }
        | StoreRequest::RejectDraft { .. }
        | StoreRequest::StatusRequestForm { .. }
        | StoreRequest::AcceptStatusRequest { .. }
        | StoreRequest::RejectStatusRequest { .. } => item_writes::serve(backend, request).await?,
        // The four hand-written requests, or-ed for the reason the arms above are (MOD-13
        // milestone 5 D1).
        StoreRequest::NoteForm { .. }
        | StoreRequest::AddNote { .. }
        | StoreRequest::DocumentForm { .. }
        | StoreRequest::WriteDocument { .. } => hand_written::serve(backend, request).await?,
        // The two owner-document requests, or-ed for the reason the arms above are (MOD-147 M3
        // D7).
        StoreRequest::OwnerDocuments(..) | StoreRequest::WriteOwnerDocument { .. } => {
            owner_documents::serve(backend, request).await?
        }
        StoreRequest::StoreState => StoreReply::StoreState {
            label: backend.label(),
            migrations_pending: None,
            below_target: backend
                .writable()
                .and_then(PgStore::below_target)
                .map(str::to_owned),
        },
        StoreRequest::ApplyMigrations => StoreReply::MigrationsApplied { applied: 0 },
        // MOD-49 (plan P3): this box's filesystem under `spawn_blocking`; no store is read, so it
        // answers offline too, and a refusal is a `Constraint` that never drops the backend. The
        // spawned loop answers it from its own task before reaching here (review M-1); this arm
        // is `serve`'s, for the harness and `--demo`.
        StoreRequest::ListDir { path, show_hidden } => list_dir(path, *show_hidden).await?,
        // The `Settings > Qdrant` requests ([`StoreRequest::is_qdrant`]), or-ed for the reason the
        // arms above are (MOD-15 M3 plan F-12); the match is exhaustive, so a new one must be
        // routed somewhere. They need no loop state, so the loop, the harness and `--demo` all
        // serve these here (CLEAN-8 #9), and a `Memory` backend reads and writes no keyring
        // (MOD-158 D9).
        StoreRequest::QdrantInfo
        | StoreRequest::SetQdrantUrl { .. }
        | StoreRequest::ClearQdrantUrl { .. }
        | StoreRequest::SetQdrantApiKey(_)
        | StoreRequest::ClearQdrantApiKey
        | StoreRequest::AdoptOldQdrantUrl
        | StoreRequest::DiscardOldQdrantUrl
        | StoreRequest::QdrantOldUrlCheck => {
            crate::qdrant_settings_info::serve(backend, request).await?
        }
        // The three `Settings > Live relay` requests ([`StoreRequest::is_live_relay`]), or-ed like the
        // Qdrant ones: the loop stamps the relay's link into the reply (MOD-47 M4 D9).
        StoreRequest::LiveRelayInfo
        | StoreRequest::SetLiveRelayUrl { .. }
        | StoreRequest::ClearLiveRelayUrl { .. } => {
            crate::live_relay_settings::serve(backend, request).await?
        }
        // The five keyring requests of `Settings > Secrets`, or-ed for the reason the arms above
        // are (MOD-15 M3 plan F-12; MOD-10 M4 D2). They need no loop state, so the loop's
        // `other => try_serve` serves them too: the loop, the harness and `--demo` agree.
        StoreRequest::SecretsInfo
        | StoreRequest::SetInfisicalUrl(_)
        | StoreRequest::ClearInfisicalUrl
        | StoreRequest::SetMachineIdentity(_)
        | StoreRequest::ClearMachineIdentity => secrets_settings::serve(backend, request).await?,
        // The three queue-setting requests of `Settings > Queue`, or-ed for the reason the arms
        // above are (MOD-15 M3 plan F-12; MOD-12 M2 D9).
        StoreRequest::QueueSettings(..)
        | StoreRequest::SetQueueSetting { .. }
        | StoreRequest::ClearQueueSetting { .. } => queue_settings::serve(backend, request).await?,
        // MOD-64 D231: the loop serves both through the concepts runtime; one that reaches here
        // belongs to a caller with none (the harness default), and is answered in the overlay's
        // own reply (D232).
        StoreRequest::SearchConcepts {
            query,
            scope_row_of,
            ..
        } => StoreReply::Concepts(Box::new(ConceptsReply::Hits {
            query: query.clone(),
            scope_row_of: *scope_row_of,
            outcome: Err(concepts_worker::NOT_AVAILABLE.to_owned()),
        })),
        StoreRequest::IndexConcepts { .. } => StoreReply::Concepts(Box::new(
            ConceptsReply::Indexed(Err(concepts_worker::NOT_AVAILABLE.to_owned())),
        )),
        // MOD-160 D9: with no runtime there is no index to look through; nothing was probed.
        StoreRequest::ProbeQdrant => StoreReply::QdrantProbe(None),
        // Blueprint D183 (F-C, F-P): the three orchestrator reads need no runtime. A shell with
        // none — the test harness — gets a subscription acknowledgement, the verdicts with no live
        // chat, and the document, so no view renders a status-line error for asking.
        StoreRequest::Document(id) => StoreReply::Document(Box::new(backend.document(*id).await?)),
        StoreRequest::RunStream { item } => {
            StoreReply::RunStream(crate::run_worker::RunFrame::subscribed(*item))
        }
        StoreRequest::RunActions(item) => StoreReply::RunActions(Box::new(
            crate::run_worker::actions(backend, *item, &LiveChats::default()).await?,
        )),
        // MOD-42 D14: a display read; offline (no writer) the view is empty, never `Failed` or
        // `Unreachable` (OQ-4): a `Failed` lands on the status line (`app/update.rs`) and an
        // `Unreachable` drops the backend through `go_offline`.
        // MOD-43 M3 P9: the liveness read follows the view's, so `at` is after every stamp the
        // view holds; a failed liveness read is the arm's error, as a failed view read is.
        StoreRequest::RelayView { item } => match backend.writer() {
            Some(writer) => {
                let view = WriteStore::relay_view(&writer, *item).await?;
                let live = WriteStore::liveness(&writer, *item).await?;
                StoreReply::RelayView {
                    item: *item,
                    view: Box::new(view),
                    live: LiveView::Read(Box::new(live)),
                }
            }
            None => StoreReply::RelayView {
                item: *item,
                view: Box::default(),
                live: LiveView::Offline,
            },
        },
        // MOD-42 D3, D14: refused offline before anything is sent (the `requirements.rs`
        // pattern); a lost compare-and-set is the refusal's sentence on the status line (B-13).
        StoreRequest::AnswerPermission {
            permission,
            option_id,
        } => {
            let writer = backend
                .writer()
                .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
            let user = backend.this_user().await?;
            let box_id = backend
                .box_info()
                .await?
                .map(|info| info.box_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "box",
                    id: "this box".to_owned(),
                })?;
            match WriteStore::answer_permission(&writer, *permission, option_id, user, box_id)
                .await?
            {
                AnswerOutcome::Answered => StoreReply::PermissionAnswered {
                    permission: *permission,
                },
                AnswerOutcome::Refused(why) => StoreReply::Failed {
                    request: request.name(),
                    message: why.to_string(),
                },
            }
        }
        // The six queue requests `serve_queue` answers, or-ed for the reason the arms above are: a
        // guard does not count towards exhaustivity in a wildcard-free `match` (MOD-15 M3 plan
        // F-12, MOD-12 D9, M3 D7).
        StoreRequest::QueueState
        | StoreRequest::QueueItem { .. }
        | StoreRequest::DequeueItem { .. }
        | StoreRequest::ResumeQueue { .. }
        | StoreRequest::PauseQueue { .. }
        | StoreRequest::MoveQueueEntry { .. } => serve_queue(backend, request).await?,
        // MOD-12 M3 D7: the overlay's read composes the runner's own reads (`queue_overview`).
        StoreRequest::QueueOverview => {
            StoreReply::QueueOverview(Box::new(queue_overview::overview(backend).await?))
        }
        // MOD-70 D3, D13: refused offline before anything is sent; a refusal is its sentence.
        StoreRequest::FollowUp { step, text } => {
            let writer = backend
                .writer()
                .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
            let user = backend.this_user().await?;
            let box_id = backend
                .box_info()
                .await?
                .map(|info| info.box_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "box",
                    id: "this box".to_owned(),
                })?;
            let new = NewFollowUp {
                id: RunCommandId::new(),
                run_step_id: *step,
                text: text.clone(),
                issued_by: user,
                issued_box: box_id,
            };
            match WriteStore::request_follow_up(&writer, new).await? {
                FollowUpRequest::Queued(_) => StoreReply::FollowUpQueued { step: *step },
                FollowUpRequest::Refused(why) => StoreReply::Failed {
                    request: request.name(),
                    message: why.to_string(),
                },
            }
        }
        // A command needs the runtime that owns its task, and the loop serves every one of them
        // ahead of this function; one that reaches here belongs to a caller with no runtime.
        StoreRequest::Orch(_) => StoreReply::Failed {
            request: request.name(),
            message: NO_RUN_RUNTIME.to_owned(),
        },
    })
}

/// MOD-12 D9, M3 D3: the five queue writes (`QueueItem`, `DequeueItem`, `ResumeQueue`,
/// `PauseQueue`, `MoveQueueEntry`) and the one read (`QueueState`) over `backend`'s inherent queue
/// methods; the overlay's `QueueOverview` is served beside them in `try_serve` (M3 review R1 N3).
/// This box is `box_info()`'s, the author `this_user()`, every time `Utc::now()` truncated to the
/// microsecond.
///
/// A `PauseQueue` naming a batch that is no longer the open one, and a `ResumeQueue` expecting a
/// paused queue that is running, write nothing and answer [`QueueWrite::Stale`] (M3 review R1 M1).
///
/// Memory serves them (blueprint deviation 6: `--demo` writes the rows, and its runtime never
/// admits); offline every queue method answers `DATABASE_UNREACHABLE`. The box is read first, so
/// an unregistered box costs no queue read.
async fn serve_queue(backend: &Backend, request: &StoreRequest) -> StoreResult<StoreReply> {
    let box_id = backend
        .box_info()
        .await?
        .map(|info| info.box_id)
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: "this box".to_owned(),
        })?;
    let now = || Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let write = match request {
        StoreRequest::QueueState => {
            return Ok(StoreReply::Queue(queue_view(backend, box_id).await?));
        }
        StoreRequest::QueueItem { item, workspace } => {
            let user = backend.this_user().await?;
            let entry = backend
                .queue_item(*item, box_id, Some(*workspace), user, now())
                .await?;
            // D1: an item is queued on at most one box, and an existing entry is kept as it is.
            // One on another box is not this box's to report as queued (review L1); dequeueing
            // it from here is the M3 overlay's (D11).
            if entry.box_id != box_id {
                return Ok(StoreReply::Failed {
                    request: request.name(),
                    message: QUEUED_ELSEWHERE.to_owned(),
                });
            }
            QueueWrite::Queued { item: *item }
        }
        StoreRequest::DequeueItem { item } => QueueWrite::Dequeued {
            item: *item,
            was_queued: backend.dequeue_item(*item).await?,
        },
        StoreRequest::ResumeQueue { expect_paused } => {
            let already = backend.open_batch_of(box_id).await?.is_some();
            if already && *expect_paused {
                // M3 review R1 M1: the sender saw it paused; a batch opened since.
                QueueWrite::Stale { pause: false }
            } else {
                let user = backend.this_user().await?;
                backend.open_batch(box_id, user, now()).await?;
                QueueWrite::Resumed { already }
            }
        }
        StoreRequest::PauseQueue { expect } => {
            // M3 review R1 M1: the batch the sender saw must still be the open one. The check and
            // the close are two statements; a batch that opens between them is one only a
            // person's resume opens, and closing it is still what this pause asked for.
            let stale = match expect {
                Some(seen) => {
                    backend.open_batch_of(box_id).await?.map(|open| open.id) != Some(*seen)
                }
                None => false,
            };
            if stale {
                QueueWrite::Stale { pause: true }
            } else {
                match backend
                    .close_batch(box_id, BatchClose::Paused, now())
                    .await?
                {
                    Some(closed) => QueueWrite::Paused {
                        live: backend
                            .batch_runs(closed.id)
                            .await?
                            .iter()
                            .filter(|(_, status)| *status == RunStatus::Running)
                            .count(),
                        already: false,
                    },
                    None => QueueWrite::Paused {
                        live: 0,
                        already: true,
                    },
                }
            }
        }
        StoreRequest::MoveQueueEntry { item, to } => QueueWrite::Moved {
            moved: backend.move_queue_entry(box_id, *item, *to).await?,
        },
        other => {
            return Ok(StoreReply::Failed {
                request: other.name(),
                message: "not a queue request".to_owned(),
            });
        }
    };
    Ok(StoreReply::QueueWritten {
        write,
        view: queue_view(backend, box_id).await?,
    })
}

/// MOD-12 D9 (review L1): `QueueItem`'s refusal when the item is already queued on another box.
const QUEUED_ELSEWHERE: &str = "the item is queued on another box; dequeue it there";

/// MOD-12 D9: `box_id`'s queue: its entries in queue order and its open batch.
async fn queue_view(backend: &Backend, box_id: BoxId) -> StoreResult<QueueView> {
    Ok(QueueView {
        entries: backend
            .queue_entries(box_id)
            .await?
            .into_iter()
            .map(|entry| entry.item_id)
            .collect(),
        open_batch: backend.open_batch_of(box_id).await?.map(|batch| batch.id),
        demo: matches!(backend, Backend::Memory(_)),
    })
}

/// MOD-147 M3 D1, D2: `Items` over the asked scope with the workspace's scope row first, for this
/// read only (the `waiting_reads` shape), and the row itself. Two reads per request, uncached:
/// the loop's `scope_rows` memo is out of `serve`'s reach. A project facet needs no guard: every
/// backend intersects `filter.project_ids` with the scope, so it leaves the scope row's items out.
///
/// A refused scope-row lookup costs the group, not the list (review L5): the members are read
/// alone, no row is named, and the refusal is logged.
async fn serve_items(
    backend: &Backend,
    scope: &Scope,
    filter: &ItemFilter,
    ready_here: bool,
) -> StoreResult<StoreReply> {
    let scope_row = match scope_row_ref(backend, scope.workspace_id).await {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(
                workspace = %scope.workspace_id,
                %error,
                "items: the workspace's scope-row lookup failed; listing its members alone"
            );
            None
        }
    };
    let read = scope_row
        .as_ref()
        .map_or_else(|| scope.clone(), |row| scope.with_scope_row(row.project_id));
    Ok(StoreReply::Items {
        items: read_items(backend, &read, filter, ready_here).await?,
        scope_row,
    })
}

/// MOD-147 M3 D2: `workspace`'s scope row as a Backlog group, position 0; `None` for the nil
/// startup scope (no lookup, as `refresher_projects`), a workspace with no scope row, or a row the
/// store no longer holds.
async fn scope_row_ref(
    backend: &Backend,
    workspace: WorkspaceId,
) -> StoreResult<Option<ProjectRef>> {
    if workspace.as_uuid().is_nil() {
        return Ok(None);
    }
    let Some(row) = backend.scope_project(workspace).await? else {
        return Ok(None);
    };
    Ok(backend.project(row).await?.map(|project| ProjectRef {
        project_id: project.id,
        slug: project.slug,
        name: project.name,
        position: 0,
    }))
}

/// MOD-13 D2: `Items`, with this box's readiness composed in. Not `Backend::ready_items`, which
/// refuses offline (MOD-25: an offline box still browses).
///
/// The box row is read first, so a refused `box_info` costs no item read; it answers `Failed`
/// like every other arm.
///
/// MOD-44 M3 P46: online, a row that needs a tag is judged on its target box, the box the
/// cascade of a start from the scope's workspace runs it on ([`missing_elsewhere`]). Offline (no
/// writer) every row is judged on this box, as before: the mirror cannot resolve graphs.
async fn read_items(
    backend: &Backend,
    scope: &Scope,
    filter: &ItemFilter,
    ready_here: bool,
) -> StoreResult<Vec<ItemSummary>> {
    if !ready_here {
        return backend.items(scope, filter).await;
    }
    let info = backend.box_info().await?;
    let filter = ItemFilter {
        ready: Some(true),
        ..filter.clone()
    };
    let rows = backend.items(scope, &filter).await?;
    let elsewhere = match (backend.writer(), info.as_ref()) {
        (Some(writer), Some(info)) => {
            missing_elsewhere(backend, &writer, scope, info.box_id, &rows).await?
        }
        _ => HashMap::new(),
    };
    Ok(runnable_here(rows, info.as_ref(), &elsewhere))
}

/// MOD-44 M3 P46: for each row of `rows` that needs a tag and whose work runs on a box other
/// than `here`, the tags of it that box lacks: one `missing_tags_of` per such box (M3 review R1
/// E-L1), the read the queue overlay makes, and all of the row's tags for a box that read
/// gone. Rows that need no tag are not resolved. A cascade that does not resolve, a box whose
/// read fails and a row its box's read leaves out are judged on `here`, as `target_boxes`
/// answers a failed cascade.
async fn missing_elsewhere(
    backend: &Backend,
    writer: &Writer,
    scope: &Scope,
    here: BoxId,
    rows: &[ItemSummary],
) -> StoreResult<HashMap<ItemId, Vec<String>>> {
    let tagged: Vec<ItemId> = rows
        .iter()
        .filter(|row| !row.required_tags.is_empty())
        .map(|row| row.id)
        .collect();
    if tagged.is_empty() {
        return Ok(HashMap::new());
    }
    let app = backend.app_settings().await?;
    let workspace = (!scope.workspace_id.as_uuid().is_nil()).then_some(scope.workspace_id);
    let boxes = match htui_orch::target::resolve::target_boxes(
        writer,
        &htui_worker::HostGraphs(backend.clone()),
        &app,
        here,
        workspace,
        &tagged,
    )
    .await
    {
        Ok(boxes) => boxes,
        Err(error) => {
            tracing::debug!(%error, "ready here: the targets did not resolve; judged on this box");
            return Ok(HashMap::new());
        }
    };
    let mut moved: BTreeMap<BoxId, Vec<ItemId>> = BTreeMap::new();
    for (item, on) in boxes {
        if on != here {
            moved.entry(on).or_default().push(item);
        }
    }
    let mut missing = HashMap::new();
    for (on, items) in moved {
        match backend.missing_tags_of(&items, on).await {
            Ok(tags) => missing.extend(tags),
            // The box is gone: it has no tags, so each row lacks every tag it needs.
            Err(StoreError::NotFound { .. }) => missing.extend(
                rows.iter()
                    .filter(|row| items.contains(&row.id))
                    .map(|row| (row.id, row.required_tags.clone())),
            ),
            Err(error) => {
                tracing::debug!(
                    %error,
                    %on,
                    "ready here: the target box's tags did not read; judged on this box"
                );
            }
        }
    }
    Ok(missing)
}

/// The rows whose box has every required tag, in the store's order (MOD-13 D2, the capability
/// half of `MemStore::ready_items`): a row in `elsewhere` (MOD-44 M3 P46) runs on another box
/// and maps to the tags that box lacks, so it is runnable when they are none; any other is
/// judged on `info`, this box, where `None` has no tags.
fn runnable_here(
    rows: Vec<ItemSummary>,
    info: Option<&BoxInfo>,
    elsewhere: &HashMap<ItemId, Vec<String>>,
) -> Vec<ItemSummary> {
    rows.into_iter()
        .filter(|row| match elsewhere.get(&row.id) {
            Some(missing) => missing.is_empty(),
            None => row.required_tags.iter().all(|tag| {
                info.is_some_and(|b| b.probed_tags.contains(tag) || b.declared_tags.contains(tag))
            }),
        })
        .collect()
}

/// `ListDir` (MOD-49 P3): [`list_dirs`] off the async task, as `hierarchy::canonical` wraps
/// `canonical_root`, bounded by [`LIST_TIMEOUT`] (review M-1). A refusal becomes
/// [`StoreError::Constraint`], so it reads
/// ``list_dir: constraint violated: `/x` does not exist on this box``.
async fn list_dir(path: &str, show_hidden: bool) -> StoreResult<StoreReply> {
    list_dir_within(path, show_hidden, LIST_TIMEOUT, list_dirs).await
}

/// [`list_dir`] over a chosen lister and bound, so a test can hang one (MOD-49 review M-1).
///
/// A listing that hasn't answered within `within` becomes [`StoreError::Constraint`] naming the
/// path as typed. Its blocking thread is left to finish on its own: a thread stuck in the kernel
/// can't be cancelled, only stopped being waited for.
async fn list_dir_within<F>(
    path: &str,
    show_hidden: bool,
    within: std::time::Duration,
    lister: F,
) -> StoreResult<StoreReply>
where
    F: FnOnce(&std::path::Path, bool, usize) -> Result<DirListing, RootRefusal> + Send + 'static,
{
    let typed = path.to_owned();
    let walk = tokio::task::spawn_blocking(move || {
        lister(std::path::Path::new(&typed), show_hidden, LIST_CAP)
    });
    let listing = tokio::time::timeout(within, walk)
        .await
        .map_err(|_| {
            StoreError::Constraint(format!(
                "`{path}` did not answer within {} s on this box",
                within.as_secs_f32()
            ))
        })?
        .map_err(|err| StoreError::Backend(err.to_string()))?
        .map_err(|refusal| StoreError::Constraint(refusal.to_string()))?;
    Ok(StoreReply::DirListing(listing))
}

/// MOD-116 M3 D7: `serve` answered from a task of its own, at `seq`'s address. R1a A6: the
/// answer is awaited through the serving task's `JoinHandle`, so a task that panics (or is
/// cancelled) is still answered, `Failed` under `request`: the asking view hears back exactly
/// once, and a gate it holds until then (the tab's "a project is still being created") lifts.
fn answer_from_own_task<F>(
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
    origin: Origin,
    request: &'static str,
    serve: F,
) where
    F: Future<Output = Result<StoreReply, StoreError>> + Send + 'static,
{
    let tx = tx.clone();
    tokio::spawn(async move {
        let reply = match tokio::spawn(serve).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(err)) => failed(request, &err),
            Err(ended) => failed(
                request,
                &StoreError::Backend(format!("its task ended without an answer: {ended}")),
            ),
        };
        let _ = tx.send(ReplyEnvelope { seq, origin, reply });
    });
}

/// Renders a store error into the reply the asking view receives.
fn failed(request: &'static str, err: &StoreError) -> StoreReply {
    StoreReply::Failed {
        request,
        message: err.to_string(),
    }
}

/// [`failed`] for `request`: a refused [`StoreRequest::SetSkillBinding`] answers
/// [`StoreReply::BindingFailed`] with its key's kind, so only the view of that kind takes it
/// (MOD-127 M3 R2, L3).
pub(crate) fn failed_for(request: &StoreRequest, err: &StoreError) -> StoreReply {
    match request {
        StoreRequest::SetSkillBinding { key, .. } => StoreReply::BindingFailed {
            kind: key.target.kind(),
            message: err.to_string(),
        },
        _ => failed(request.name(), err),
    }
}

/// The run runtime's view of the tool host the loop shares with the chat runtime (MOD-11 T6
/// ADV-2): `open` is the host's; `close` is a no-op.
///
/// `RunRuntime::shutdown` closes its tool host once its walks are done (B-19), which is right in
/// `htui worker`, where it owns the host alone. In the TUI the loop joins that shutdown with the
/// chat runtime's, so with no walk left the run runtime would close the host while every chat is
/// still inside its cancel window, ending the sessions of agents that have not stopped yet (H-25).
/// The loop closes the host itself, once, after both shutdowns.
#[derive(Debug)]
struct SharedToolHost(Arc<htui_mcp::McpHost<Backend>>);

impl htui_orch::tools::ToolHost for SharedToolHost {
    fn open(
        &self,
        scope: htui_orch::tools::ToolScope,
    ) -> Result<htui_orch::tools::ToolLease, htui_orch::tools::ToolHostError> {
        self.0.open(scope)
    }

    fn open_placed(
        &self,
        scope: htui_orch::tools::ToolScope,
        shell: Option<Arc<dyn htui_orch::verify::CommandShell>>,
    ) -> Result<htui_orch::tools::ToolLease, htui_orch::tools::ToolHostError> {
        self.0.open_placed(scope, shell)
    }

    /// MOD-117 M3 D8: a run step's session keeps its components' env and mask.
    fn open_step(
        &self,
        scope: htui_orch::tools::ToolScope,
        shell: Option<Arc<dyn htui_orch::verify::CommandShell>>,
        env: htui_orch::secrets::StepEnv,
    ) -> Result<htui_orch::tools::ToolLease, htui_orch::tools::ToolHostError> {
        self.0.open_step(scope, shell, env)
    }

    fn close(&self) {}

    fn relay_address(&self) -> Result<Option<String>, htui_orch::tools::ToolHostError> {
        self.0.relay_address()
    }

    fn relayed(
        &self,
        spec: &htui_agent::driver::McpServerSpec,
        binary: &str,
        address: &str,
    ) -> htui_agent::driver::McpServerSpec {
        self.0.relayed(spec, binary, address)
    }
}

/// The hint listener's slot (MOD-43 M2 P7): whether this worker keeps one (`Started::hints`), the
/// sender it forwards on, and the task while one runs.
struct HintSlot {
    /// `Started::hints`: `false` under `--demo` and the tests over a fixed backend.
    enabled: bool,
    /// The loop's end of the channel; held here so the loop's receiver never closes.
    tx: mpsc::UnboundedSender<Heard>,
    /// The running [`hints::listen`] task.
    task: Option<tokio::task::JoinHandle<()>>,
    /// MOD-47 M4 D10: the live relay's task, started and stopped with the listener.
    live: LiveSlot,
    /// The loop's end of the relay's channel; held here so the loop's receiver never closes.
    live_tx: mpsc::Sender<LiveHeard>,
    /// The relay's collaborators when a test brings its own; the production slot builds
    /// [`PgLiveIo`] over the backend's server.
    live_io: Option<Arc<dyn LiveRelayIo>>,
}

impl std::fmt::Debug for HintSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HintSlot")
            .field("enabled", &self.enabled)
            .field("listening", &self.task.is_some())
            .field("live", &self.live)
            .finish_non_exhaustive()
    }
}

impl HintSlot {
    fn new(
        enabled: bool,
        tx: mpsc::UnboundedSender<Heard>,
        live_tx: mpsc::Sender<LiveHeard>,
    ) -> Self {
        Self {
            enabled,
            tx,
            task: None,
            live: LiveSlot::new(),
            live_tx,
            live_io: None,
        }
    }

    /// The relay task runs over `io` instead of the server's database (a test's seam).
    fn with_live_io(mut self, io: Option<Arc<dyn LiveRelayIo>>) -> Self {
        self.live_io = io;
        self
    }

    /// Where the live relay stands, for Settings > Live relay (MOD-47 M4 D10).
    pub(crate) fn live_link(&self) -> watch::Receiver<LiveLink> {
        self.live.link()
    }

    /// Cuts the live relay's current wait short (MOD-47 M4 D10).
    pub(crate) fn live_nudge(&self) -> Arc<tokio::sync::Notify> {
        self.live.nudge()
    }

    /// (Re)starts the listener over `backend`'s server, when this worker keeps one and the
    /// backend has a server; stops the previous one either way.
    fn start(&mut self, backend: &Backend) {
        self.stop();
        if self.enabled
            && let Some(pg) = backend.writable()
        {
            self.task = Some(tokio::spawn(hints::listen(
                pg.clone(),
                self.tx.clone(),
                hints::HINT_PROBE,
            )));
            // MOD-47 M4 D10: the relay lives and dies with the listener.
            let io = self
                .live_io
                .clone()
                .unwrap_or_else(|| Arc::new(PgLiveIo::new(pg.clone())));
            self.live.start_with(io, self.live_tx.clone());
        }
    }

    /// A slot that never starts a listener, for the tests that call `go_offline` directly.
    #[cfg(test)]
    fn off() -> Self {
        Self::new(false, mpsc::unbounded_channel().0, mpsc::channel(1).0)
    }

    /// Aborts the listener, if one runs. Its `LISTEN` connection closes with its pool.
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.live.stop();
    }
}

mod lifecycle;
mod reply;
mod request;
pub use lifecycle::*;
pub use reply::*;
pub use request::*;

#[cfg(test)]
mod tests;
