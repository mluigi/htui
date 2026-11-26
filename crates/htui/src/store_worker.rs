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

/// Everything the UI can ask the store for.
///
/// MOD-2 milestone 4 is the worked example of how this list grows: [`StoreRequest::StepEvents`]
/// is one variant, one arm inside [`serve`] and one [`StoreRequest::name`] arm, and the event
/// loop still does not change.
///
/// **No variant may carry a secret as a plain `String`.** This enum derives `Debug`, so does
/// [`RequestEnvelope`], and the tests print what came back with `{reply:?}`: a value here is one
/// `tracing::debug!` or one failed assertion away from a log. Nothing in MOD-15 milestone 3
/// carries one — every field below is a slug, a name, a branch or a path the user typed in the
/// open — but milestone 6's DSN entry does, and it owes a redacting newtype (a hand-written
/// `Debug` that prints `<redacted>`, no `Display`) rather than a `String` field. The masking end
/// of the same rule is [`TextField::masked`](crate::ui::TextField::masked).
#[derive(Debug, Clone)]
pub enum StoreRequest {
    /// Every workspace with its projects (switcher, startup scope).
    Workspaces,
    /// This box's row for the top bar.
    BoxInfo,
    /// MOD-69 plan D6: the waiting-on-you list and the top bar's two counts, re-read on the
    /// shell's refresh tick and on a scope change.
    Waiting {
        /// The workspace scope to read.
        scope: Scope,
    },
    /// The Backlog list.
    Items {
        /// The workspace scope to read.
        scope: Scope,
        /// Conjunctive filter; `ItemFilter::default()` means "everything in scope".
        filter: ItemFilter,
        /// MOD-13 D2: ANA-9 §7.4 for *this* box. The worker adds `ready: Some(true)` and keeps the
        /// rows whose `required_tags ⊆ probed_tags ∪ declared_tags` of `Backend::box_info()`;
        /// `None` (unregistered box) = no tags, as §7.4's `LEFT JOIN … COALESCE`.
        ready_here: bool,
    },
    /// One item with its body.
    Item(ItemId),
    /// The link neighbourhood of an item.
    Links {
        /// Root of the traversal.
        id: ItemId,
        /// How many hops to follow.
        hops: u8,
    },
    /// The item's documents without bodies.
    Documents(ItemId),
    /// The item's notes.
    Notes(ItemId),
    /// The item's runs with their steps.
    Runs(ItemId),
    /// The agent registry with this box's `agent_box` row, for the Settings tab (MOD-2 D14).
    ///
    /// Not scoped: `agent` is a global table, not a workspace one.
    Agents,
    /// The persisted replay log of one step (MOD-2 D38, `R-HIS-2`).
    ///
    /// A read like any other, answered once: a replay is history, not a stream, so it costs one
    /// request rather than a subscription that could still be arriving when the user leaves.
    StepEvents(StepId),
    /// Assemble the prompt one item would be given, and render nothing to the store (MOD-2 D102).
    ///
    /// Served as **deferred work on an owned [`Backend`] clone**, never in the worker's `select!`
    /// arm and never on the UI task (`R-NF-3`): the assembly reads eight tables and renders the
    /// whole prompt. The shape [`ProbeAgents`](Self::ProbeAgents) established, for the same reason.
    ///
    /// `template_name` is `None` on the read the Backlog tab issues with the other five, and
    /// `Some` once the user has cycled the picker; `scope` bounds the upstream walk (plan D95).
    /// **Nothing here writes**: no `set_step_prompt`, no `prompt` event, no run.
    PromptPreview {
        /// The item to preview.
        item: ItemId,
        /// Which template to render, or `None` for the project's default (blueprint D.4).
        template_name: Option<String>,
        /// The active workspace, which bounds the upstream walk.
        scope: Scope,
    },
    /// Start a chat: mint the `run` / `run_step` pair, open a session, send the first prompt
    /// (MOD-2 D27). Answered by [`StoreReply::ChatAccepted`] once the handshake is through, then
    /// by a [`StoreReply::Chat`] frame per event for the life of the session.
    ChatStart {
        /// The project the chat belongs to.
        project_id: ProjectId,
        /// Which registry row to talk to.
        agent_id: AgentId,
        /// `None` means the agent's `default_model`, and then the agent's own default.
        model: Option<String>,
        /// What the user typed.
        prompt: String,
    },
    /// A follow-up turn in a live chat.
    ChatSend {
        /// The step the chat records against.
        step_id: StepId,
        /// What the user typed.
        text: String,
    },
    /// An answer to a parked permission request (`R-TUI-6`).
    ChatAnswer {
        /// The step the chat records against.
        step_id: StepId,
        /// Which request is being answered.
        request_id: PermissionRequestId,
        /// The chosen option, or a cancellation.
        answer: PermissionAnswer,
    },
    /// End a live chat.
    ChatCancel {
        /// The step the chat records against.
        step_id: StepId,
    },
    /// Stream a live chat's frames to this request's address from now on (MOD-4 plan D165,
    /// blueprint D185).
    ///
    /// The Chat tab sends it when a promotion answers (T7). A promotion's address is an `Orch`
    /// request's, and any later `Orch` request from the tab — a second promotion the run runtime
    /// refuses included — supersedes it in the shell's staleness index (`App::is_fresh`), which
    /// would drop every frame after it. Nothing else from the tab supersedes this one while the
    /// chat is live. Answered by the stream itself: no reply of its own, and none for a chat that
    /// is already over. Served before the promotion's bind has opened the chat, it is kept for
    /// the bind (T7), so the chat's first frame already goes to this request's address.
    ChatFollow {
        /// The step the chat records against.
        step_id: StepId,
    },
    /// MOD-55: one agent help turn for a Skills editor (P1-P4). The runtime assembles and scrubs
    /// the prompt **before** anything is minted (a refusal is a `Failed` naming the section and the
    /// rule, and leaves no run), mints a `chat` run whose step is `edit_help`, and opens a session
    /// with no tool lease, every tool kind denied and a deny-all policy. The session ends itself
    /// after its first turn. Answered as [`StoreRequest::ChatStart`] is: `ChatAccepted`, `Chat`
    /// frames, `Ended`. `ChatCancel` ends it early.
    EditHelp {
        /// The run's project: the template's own, or the scope's first for a skill (P7).
        project_id: ProjectId,
        /// Which registry row answers, with its default model (PRD D1).
        agent_id: AgentId,
        /// What is edited, the body and the request. Its `Debug` is lengths only (H-11).
        prompt: htui_core::prompt::edit_help::HelpPrompt,
    },
    /// MOD-118 M3 D4: one light-model turn rewriting a new requirement's description; MOD-55's
    /// help path with the `light_model` setting's agent and model. Answered as `EditHelp` is;
    /// `Failed` with [`NO_LIGHT_MODEL`] when none is set, nothing started. The run's step is
    /// `requirement_rewrite`.
    RequirementRewrite {
        /// The run's project: the scope's (a workspace's scope row, or the member project).
        project_id: ProjectId,
        /// The description and what it may name. Its `Debug` is lengths only.
        prompt: htui_core::prompt::requirement_rewrite::RewritePrompt,
    },
    /// Probe every enabled registry row on this box and write `agent_box` (MOD-2 D53, `R-AGT-6`).
    ///
    /// Served by the agent runtime's own task, never inside the loop: a probe spawns processes and
    /// may wait `HANDSHAKE_TIMEOUT` on each of them (`R-NF-3`). Answered exactly once, with
    /// [`StoreReply::Agents`] — the reply the Settings section already renders, so the probe needs
    /// no second arm there — or with [`StoreReply::Failed`].
    ProbeAgents,
    /// Probe this box, then its agents, now (MOD-7 D11): the registration probe's path without the
    /// "needs a probe" decision. Served by the agent runtime's own task; answered once with
    /// [`StoreReply::BoxProbed`], or refused with [`StoreReply::Failed`] before anything spawns
    /// (offline: `REGISTRY_ON_SERVER_ONLY`; a claim held). The `Settings > Boxes` section binds it
    /// to `p`, on this box only (MOD-7 milestone 2, D49).
    ProbeBox,
    /// Probe one docker target of this box now (MOD-44 M3, P39): served by the agent runtime's
    /// own task, one at a time per process; answered once with [`StoreReply::TargetProbed`], or
    /// refused with [`StoreReply::Failed`] before anything spawns (offline:
    /// `REGISTRY_ON_SERVER_ONLY`; an unregistered box; another target probe running; an unknown
    /// or retired target; a kind other than docker; a target another machine manages).
    ProbeTarget(htui_core::model::TargetId),
    /// Every box of this user, this box marked, and the effective probe spec (MOD-7 milestone 2,
    /// D45): answered with [`StoreReply::Boxes`]. Served in the loop, like the catalogue reads.
    Boxes,
    /// A declared-tags or quirks edit, compare-and-set on `box.edit_version` (MOD-7 D41, D46).
    /// Answered with [`StoreReply::Boxes`] when it applied and [`StoreReply::BoxesStale`] when the
    /// token was spent or the box is gone; a refused tag list is [`StoreReply::Failed`].
    EditBox {
        /// The box, as a snapshot listed it.
        box_id: BoxId,
        /// The `edit_version` the editor opened on.
        expected: i32,
        /// Only the edited field is `Some`.
        edit: BoxEdit,
    },
    /// Set, replace or clear the `app_setting.box_probe_spec` overlay (MOD-51 D2–D4), a
    /// compare-and-set on the row's `updated_at`. `overlay: Some` is checked by
    /// `htui_agent::box_probe::spec::check` before anything is written, and a refusal is
    /// [`StoreReply::Failed`] carrying the probe's own fault sentence; `overlay: None` clears the
    /// row and needs `expected`. Answered with [`StoreReply::Boxes`] when it applied and
    /// [`StoreReply::BoxesStale`] when the token was spent or the row is gone. The overlay is a
    /// tool list, not a secret, so `Debug` may print it (the rule above).
    SetProbeSpec {
        /// The overlay to store, or `None` to clear the row.
        overlay: Option<Value>,
        /// The `updated_at` of the row the editor opened on (`SpecView.stored`); `None` expects
        /// no row.
        expected: Option<DateTime<Utc>>,
    },
    /// Set one box's worker log level, `box.settings.log_level` (MOD-122 M2 D7, D11): last write
    /// wins, no token, `edit_version` untouched. Served by [`box_settings::serve`] over the
    /// `Writer` (F9); answered with [`StoreReply::Boxes`] when it applied and
    /// [`StoreReply::BoxesStale`] when the box is gone.
    SetBoxLogLevel {
        /// The box, as a snapshot listed it.
        box_id: BoxId,
        /// The level to store.
        level: LogShipLevel,
    },
    /// The machines a run of `item` can be sent to, each with what it lacks of the item's
    /// required tags (MOD-43 M1 P11): `WriteStore::box_choices`, served by
    /// [`box_settings::serve`] over the `Writer` and answered with [`StoreReply::RunOnChoices`].
    /// Offline it is refused with `DATABASE_UNREACHABLE`. Not one of
    /// `box_settings::REQUEST_NAMES`: the Runs pane, not Settings › Boxes, takes its refusal.
    RunOnChoices {
        /// The item the run would be of.
        item: ItemId,
    },
    /// Create one `agent` row from the Settings form (MOD-23 D239). The worker mints the id and
    /// the clock, builds `launch` as `{command, args, env: {}}`, and copies `settings` from
    /// `settings_from` (OQ-5) or starts from `{}`. Served in the loop by
    /// [`agent_settings::serve`]; answered with [`StoreReply::AgentWritten`] (`Created`), or with
    /// [`StoreReply::Failed`] for a refused name or field or a taken name. Offline:
    /// `REGISTRY_ON_SERVER_ONLY`.
    CreateAgent {
        /// `agent.name`, as typed; checked again by the worker (D234).
        name: String,
        /// The parsed form; checked again by the worker (D247).
        draft: AgentDraft,
        /// The row whose `settings` document the new row starts from; `None`, or a row that is
        /// gone by the time the worker reads, starts from `{}`.
        settings_from: Option<AgentId>,
    },
    /// Edit one `agent` row as a compare-and-set on `updated_at` (MOD-40 D5, MOD-23 D239). `name`,
    /// `settings` and every `launch` key but `command` and `args` are kept. Answered with
    /// [`StoreReply::AgentWritten`] (`Edited`, `Stale` or `Gone`), or with [`StoreReply::Failed`]
    /// for a refused field. Offline: `REGISTRY_ON_SERVER_ONLY`.
    EditAgent {
        /// The row.
        agent_id: AgentId,
        /// The `updated_at` of the row as a registry read answered it, never a built one (MOD-40
        /// blueprint F-17).
        expected: DateTime<Utc>,
        /// The parsed form; checked again by the worker (D247).
        draft: AgentDraft,
    },
    /// Switch one agent on or off on **this** box (MOD-23 D242): `agent_box.user_off`, through
    /// `WriteStore::set_agent_box_enabled`. Answered with [`StoreReply::AgentWritten`]
    /// (`Switched`), or with [`StoreReply::Failed`] before this box is registered. Offline:
    /// `REGISTRY_ON_SERVER_ONLY`.
    SetAgentOnBox {
        /// The agent.
        agent_id: AgentId,
        /// `false` switches it off here; `true` returns it to the probe's verdict.
        enabled: bool,
    },
    /// Set this box's manual tool paths for one agent (MOD-66 D7): `agent_box.probe.manual`, by a
    /// probe of the row over them. Served by the **agent runtime's own task**, because the probe
    /// may spawn tier 2. Answered exactly once, with [`StoreReply::AgentWritten`] (`ToolPaths`),
    /// or with [`StoreReply::Failed`] before anything is spawned. The write always lands: no
    /// manual-row rule can swallow it (D9). An empty map clears every manual path. Offline:
    /// `REGISTRY_ON_SERVER_ONLY`.
    SetToolPaths {
        /// The agent.
        agent_id: AgentId,
        /// `${tool}` name → an absolute path to a file on this box, for names the row's
        /// `discovery.tools` declares. Paths, not secrets (`R-SEC-2`).
        paths: BTreeMap<String, String>,
    },
    /// MOD-12 D9: this box's queue — its entries and whether it runs. Answered with
    /// [`StoreReply::Queue`]. Offline: `DATABASE_UNREACHABLE`.
    QueueState,
    /// MOD-12 D9: queue `item` on this box (idempotent). Answered with [`StoreReply::QueueWritten`].
    QueueItem {
        /// The item.
        item: ItemId,
        /// The scope's workspace, recorded on the entry (MOD-125 D3).
        workspace: WorkspaceId,
    },
    /// MOD-12 D9: take `item` out of the queue; never cancels a run. [`StoreReply::QueueWritten`].
    DequeueItem {
        /// The item.
        item: ItemId,
    },
    /// MOD-12 D2, D9: resume — open a batch on this box; the loop sweeps at once (D8). Answered
    /// with [`StoreReply::QueueWritten`] (`Resumed`).
    ///
    /// M3 review R1 M1: a view that showed the queue paused says so with `expect_paused`, and a
    /// batch open by the time the request is served refuses it: nothing is written and the answer
    /// is [`QueueWrite::Stale`] with the queue as it is now. `expect_paused: false` is the
    /// unconditional, idempotent resume (`Resumed { already }`).
    ResumeQueue {
        /// The sender saw no open batch.
        expect_paused: bool,
    },
    /// MOD-12 D2, D9: pause — close this box's open batch `paused`; running runs continue.
    /// Answered with [`StoreReply::QueueWritten`] (`Paused`).
    ///
    /// M3 review R1 M1: a view that showed a running queue names the batch it saw in `expect`.
    /// When that batch is no longer the open one (the runner closed it as stalled, L4, or another
    /// view paused it and a batch opened since) nothing is written and the answer is
    /// [`QueueWrite::Stale`] with the queue as it is now. `None` pauses whatever is open,
    /// idempotently (`Paused { already }`).
    PauseQueue {
        /// The open batch the sender saw.
        expect: Option<BatchId>,
    },
    /// MOD-12 M3 D7: this box's queue with every entry's state, for the queue overlay. Answered
    /// with [`StoreReply::QueueOverview`]; offline `DATABASE_UNREACHABLE`.
    QueueOverview,
    /// MOD-12 M3 D3: move `item` one place `to` in this box's queue (`queue_entry.position`; the
    /// item's priority is untouched). Answered with [`StoreReply::QueueWritten`] (`Moved`).
    MoveQueueEntry {
        /// The item.
        item: ItemId,
        /// Which way.
        to: QueueMove,
    },
    /// The persona registry by name (MOD-26 M2 D21). Served by [`persona_settings::serve`]
    /// through the writer: personas are not mirrored, so offline it is refused with
    /// `DATABASE_UNREACHABLE`. Answered with [`StoreReply::Personas`].
    Personas,
    /// Create one persona from the Settings form (D21); the section mints the id (B-13).
    /// Answered with [`StoreReply::PersonaWritten`] (`Created`), or with [`StoreReply::Failed`]
    /// carrying the store's sentence byte for byte (I-8, B-11).
    CreatePersona {
        /// The row to insert; checked again by the store.
        new: NewPersona,
    },
    /// Edit one persona under compare-and-set on `updated_at` (D21): only the fields the editor
    /// changed are `Some`. Answered with [`StoreReply::PersonaWritten`] (`Updated`, `Stale` or
    /// `Gone`), or `Failed` with the store's sentence.
    UpdatePersona {
        /// The row.
        id: PersonaId,
        /// `updated_at` as a registry reply answered it, never a built one (MOD-40 F-17).
        expected: DateTime<Utc>,
        /// The changed fields.
        patch: PersonaPatch,
    },
    /// Delete one persona no phase binds (D14, D21). Answered with
    /// [`StoreReply::PersonaWritten`] (`Deleted` or `Gone`), or `Failed` carrying
    /// `persona_is_bound`'s sentence.
    DeletePersona {
        /// The row.
        id: PersonaId,
    },
    /// Import one frontmatter `.md` file or the depth-0 `*.md` of a directory (D20, OQ-9). The
    /// **worker** reads the filesystem (`R-NF-3`, I-11). Answered with
    /// [`StoreReply::PersonaImports`].
    ImportPersonas {
        /// The path exactly as typed (one line, never split).
        path: String,
    },
    /// The component kinds and the catalogue state (MOD-117 M1 plan D13). Served by
    /// [`component_kind_settings::serve`] through the writer: neither table is mirrored (D5), so
    /// offline it is refused with `DATABASE_UNREACHABLE`. Answered with
    /// [`StoreReply::ComponentKinds`].
    ComponentKinds,
    /// Add a person's kind from the Settings form (D11); the section mints the id (B-13).
    /// Answered with [`StoreReply::ComponentKindSaved`], or [`StoreReply::Failed`] carrying the
    /// store's sentence byte for byte (B-11).
    AddComponentKind {
        /// The kind to insert; checked again by the store. Boxed: a spec is large.
        new: Box<NewComponentKind>,
    },
    /// Replace one kind's spec under compare-and-set on `updated_at` (D11); never its slug.
    /// Answered with [`StoreReply::ComponentKindSaved`], [`StoreReply::ComponentKindStale`] for a
    /// spent token, or `Failed` with the store's sentence.
    EditComponentKind {
        /// The row.
        id: ComponentKindId,
        /// `updated_at` as a catalogue reply answered it, never a built one (MOD-40 F-17).
        expected: DateTime<Utc>,
        /// The whole spec as the form left it. Boxed: a spec is large.
        spec: Box<ComponentKindSpec>,
    },
    /// Delete one person's kind (D11). Answered with [`StoreReply::ComponentKindDeleted`], or
    /// `Failed` carrying the store's sentence (a bundled kind, D11).
    DeleteComponentKind {
        /// The row.
        id: ComponentKindId,
    },
    /// Set (`Some`) or clear (`None`) the published catalogue URL (D9). Answered with
    /// [`StoreReply::ComponentKinds`] re-read after the write, or `Failed` with the store's
    /// sentence.
    SetComponentCatalogueUrl {
        /// The URL as typed; checked by the store.
        url: Option<String>,
    },
    /// Update the catalogue from the published file (or the bundled one) and the registry tags
    /// (D9, D12). Served by the agent runtime from a task of its own, one at a time, never inside
    /// the loop: it reads the network. Answered once with
    /// [`StoreReply::ComponentCatalogueUpdated`], or [`StoreReply::Failed`] (no installer, offline,
    /// an update already running, the store's refusal, or a panic).
    UpdateComponentCatalogue,
    /// A workspace's components, their uses and its member projects (MOD-117 M2 plan D12),
    /// served by [`components::serve`] through the writer: neither `component` nor
    /// `component_use` is mirrored, so offline it is refused with `DATABASE_UNREACHABLE` before
    /// any read or disk step. The read also writes the workspace's `.htui/` files (D11: boxes
    /// share one database, so a read heals what another box left stale). Answered with
    /// [`StoreReply::WorkspaceComponents`].
    WorkspaceComponents(WorkspaceId),
    /// The host ports a new component is offered (D10): `wanted` moved together past every
    /// stored host port and, when the workspace's folder is on this box, every port bound here.
    /// Answered with [`StoreReply::ComponentPortsProposed`], or `Failed` when no shift fits.
    ProposeComponentPorts {
        /// The workspace the component goes into.
        workspace: WorkspaceId,
        /// The kind's ports for the chosen containers ([`htui_core::compose::default_ports`]).
        wanted: Vec<ComponentPort>,
    },
    /// Add a component (D6, D12): its ports probed on this box first (when the folder is here),
    /// then the store's write, then the `.htui/` files. Answered with
    /// [`StoreReply::ComponentsChanged`] (`landed` the new row), or `Failed` carrying the
    /// store's sentence byte for byte.
    AddComponent {
        /// The component to add; the wizard mints the id. Boxed: it is large.
        new: Box<NewComponent>,
    },
    /// Remove a component and its uses (D3), then rewrite the `.htui/` files. Answered with
    /// [`StoreReply::ComponentsChanged`].
    RemoveComponent {
        /// The row.
        id: ComponentId,
    },
    /// Set how a member project uses a workspace component (D3); an own instance's ports are
    /// picked by the worker (D10). Answered with [`StoreReply::ComponentsChanged`], or `Failed`
    /// carrying the store's sentence.
    SetComponentUse {
        /// The workspace component.
        component: ComponentId,
        /// The member project.
        project: ProjectId,
        /// What the project uses.
        to: UseChoice,
    },
    /// A workspace's instances as `docker compose ps` reports them, and its orphans (MOD-117 M3
    /// D13). Served by the agent runtime from a task of its own, as every request of
    /// [`component_host::REQUEST_NAMES`](crate::component_host::REQUEST_NAMES) is (D10): docker
    /// and Infisical never block this loop. Offline it is refused with
    /// `components_need_database` before any docker call. Answered with
    /// [`StoreReply::ComponentStatus`].
    ComponentStatus(WorkspaceId),
    /// Start a component's instance on this box (D11): the `.htui/` files, then `ps`, the port
    /// re-check, the password and `up`. Answered with [`StoreReply::ComponentToggled`], or
    /// `Failed` carrying the refusal's sentence.
    StartComponent {
        /// The component.
        component: ComponentId,
        /// `Some`: the instance that project uses; `None`: the workspace instance, or a
        /// project-only component's own.
        project: Option<ProjectId>,
    },
    /// Stop a component's instance on this box (D11); its data stays in its volume. Answered
    /// with [`StoreReply::ComponentToggled`].
    StopComponent {
        /// The component.
        component: ComponentId,
        /// As [`StoreRequest::StartComponent`]'s.
        project: Option<ProjectId>,
    },
    /// Remove the containers a store write left behind, by label (D12): sent by the TUI on the
    /// write's reply. Needs no database, so it is served offline too. Answered with
    /// [`StoreReply::ComponentsRetired`].
    RetireComponents(crate::component_host::Retire),
    /// Write the component secrets of the bound projects to Infisical (D7). Answered with
    /// [`StoreReply::ComponentSecretsSynced`].
    SyncComponentSecrets(crate::component_host::ComponentSync),
    /// The project type registry in slug order (MOD-146 D8). Served in `try_serve` through the
    /// writer: `project_type` is not mirrored, so offline it is refused with
    /// `DATABASE_UNREACHABLE`. Answered with [`StoreReply::ProjectTypes`].
    ProjectTypes,
    /// MOD-116 M1 D6: every workspace's run counts and stop row
    /// (`WriteStore::workspace_run_counts`), through the writer; offline `Unreachable`
    /// (`workspace_stop` is not mirrored). Asked by the shell once a second and on a scope change
    /// (D5). Answered with [`StoreReply::WorkspaceRunCounts`].
    WorkspaceRunCounts,
    /// MOD-116 M1 D7: one workspace's overview for the Workspaces tab (its tree, folder, goals,
    /// counts, default target and per-project counts), served by [`crate::workspaces::serve`]
    /// through the writer; offline `Unreachable`. Answered with
    /// [`StoreReply::WorkspaceOverview`].
    WorkspaceOverview(WorkspaceId),
    /// MOD-116 M2 D4: stop each target workspace in `mode`, in order, each re-read against the
    /// stop row its question was decided on (`stop_report::write_stop`, D3), as this user at the
    /// worker's clock. Served by [`crate::workspaces::serve`] through the writer; offline
    /// `Unreachable` before any write (`workspace_stop` is not mirrored). One batched request,
    /// since a newer request of the same name supersedes an older one's reply: the leave dialog
    /// stops several workspaces, the Workspaces tab one. A target that fails is its outcome and the
    /// next is still written (M2 R1 F1); a lost connection ends the batch, failing that target and
    /// every untried one (M3 T2). Answered with [`StoreReply::StopsWritten`].
    StopWorkspaces {
        /// The stop's mode.
        mode: StopMode,
        /// The workspaces, each with the stop row it was decided on.
        targets: Vec<StopTarget>,
    },
    /// MOD-116 M2 D4: resume `workspace` when its stop row is still `decided_on`
    /// (`stop_report::write_resume`, D3). Served as [`Self::StopWorkspaces`]. Answered with
    /// [`StoreReply::ResumeWritten`].
    ResumeWorkspace {
        /// The workspace to resume.
        workspace: WorkspaceId,
        /// The stop row read when the question was built; `None` when it had none.
        decided_on: Option<WorkspaceStop>,
    },
    /// MOD-116 M3 D4: create a workspace and prepare its folder on this box (made when missing,
    /// used as it is when present, refused when it is a file or a git repository), recording a
    /// folder row only when the folder is not the slug's default. Served by
    /// [`crate::workspace_setup::serve`] through the writer; offline `Unreachable` before any disk
    /// or store work. Answered with [`StoreReply::WorkspaceCreated`] or
    /// [`StoreReply::SetupRefused`].
    NewWorkspace {
        /// `workspace.slug`.
        slug: String,
        /// `workspace.name`.
        name: String,
        /// `workspace.description`.
        description: String,
        /// The folder, absolute, as typed (a leading `~` already expanded by the tab).
        folder: String,
    },
    /// MOD-116 M3 D5: edit a workspace under compare-and-set on `updated_at` and point it at a
    /// folder (prepared as for [`Self::NewWorkspace`]; the old folder is never moved). Served as
    /// [`Self::NewWorkspace`]. Answered with [`StoreReply::WorkspaceEdited`] or
    /// [`StoreReply::SetupRefused`].
    EditWorkspace {
        /// The workspace.
        id: WorkspaceId,
        /// The `updated_at` the form opened on.
        expected: DateTime<Utc>,
        /// The columns to change.
        patch: WorkspacePatch,
        /// The folder, absolute, as typed.
        folder: String,
    },
    /// MOD-116 M3 D6: create a project in `workspace` from an existing checkout, a clone of a git
    /// URL or a new repository, and register its primary repo and this box's path. Served by
    /// [`crate::workspace_setup::serve`]; the loop answers it from its own task (D7: a clone may
    /// take minutes). Answered with [`StoreReply::ProjectCreated`] or
    /// [`StoreReply::SetupRefused`].
    NewProject {
        /// The workspace the project joins, last.
        workspace: WorkspaceId,
        /// `project.slug`; also the folder name of a clone or a new repository.
        slug: String,
        /// `project.name`.
        name: String,
        /// `project.description`.
        description: String,
        /// Where the project's repository comes from.
        source: ProjectSource,
    },
    /// MOD-116 M3 D9: what the workspace's default target may be set to: its scope row's token
    /// and current target, the Settings default's name and every live target. Served as
    /// [`Self::NewWorkspace`]. Answered with [`StoreReply::TargetChoices`].
    TargetChoices(WorkspaceId),
    /// MOD-116 M3 D9: set or clear the target the workspace's scope row names, under
    /// compare-and-set on the row's `updated_at`. Served as [`Self::NewWorkspace`]. Answered with
    /// [`StoreReply::WorkspaceTargetSet`] or [`StoreReply::SetupRefused`] (no scope row).
    SetWorkspaceTarget {
        /// The workspace.
        workspace: WorkspaceId,
        /// The scope row's `updated_at` the picker opened on.
        expected: DateTime<Utc>,
        /// The target; `None` inherits the Settings default.
        target: Option<htui_core::model::TargetId>,
    },
    /// Every non-retired target with its boxes, status, why, agents and login hints (MOD-44 M3,
    /// P37): [`target_settings::snapshot`], answered with [`StoreReply::Targets`]. Offline it is
    /// read from the mirror, marked offline.
    Targets,
    /// Add a docker target on an image, bound to a new container box of this box (MOD-44 M3,
    /// P38): served by [`target_settings::serve`] over the writer and answered with
    /// [`StoreReply::Targets`], the new row in `added`. A refused image or name, offline and
    /// a refused attach (the target then deleted) are [`StoreReply::Failed`].
    AddDockerTarget {
        /// `target.name`, stored as given.
        name: String,
        /// The image reference, stored trimmed.
        image: String,
    },
    /// Retire a target under compare-and-set on `target.updated_at` (MOD-44 M3, P41). Answered
    /// with [`StoreReply::Targets`] when it applied and [`StoreReply::TargetsStale`] when the
    /// token was spent or the target is gone; `target_in_use` and a target another machine
    /// manages are [`StoreReply::Failed`].
    RetireTarget {
        /// The target, as a snapshot listed it.
        id: htui_core::model::TargetId,
        /// The `updated_at` the question was asked on.
        expected: DateTime<Utc>,
    },
    /// Add an ssh target (MOD-131 M1, P12): `create_target` alone, the remote box bound at the
    /// first probe. Served by [`target_settings::serve`] over the writer and answered with
    /// [`StoreReply::Targets`], the new row in `added`. Off Linux, a refused host, user, port or
    /// name, and offline are [`StoreReply::Failed`].
    AddSshTarget {
        /// `target.name`, stored as given.
        name: String,
        /// What a person types after `ssh`, stored trimmed.
        host: String,
        /// The login name; `None` (or blank) leaves it to ssh's configuration.
        user: Option<String>,
        /// The port; `None` leaves it to ssh's configuration.
        port: Option<u16>,
    },
    /// Add an ssh_docker target (MOD-131 M3 P46): `create_target` alone, the remote machine and
    /// its container box bound at the first probe. Served by [`target_settings::serve`] over the
    /// writer and answered with [`StoreReply::Targets`], the new row in `added`. Off Linux, a
    /// refused host, user, port, image or name, and offline are [`StoreReply::Failed`].
    AddSshDockerTarget {
        /// `target.name`, stored as given.
        name: String,
        /// What a person types after `ssh`, stored trimmed.
        host: String,
        /// The login name; `None` (or blank) leaves it to ssh's configuration.
        user: Option<String>,
        /// The port; `None` leaves it to ssh's configuration.
        port: Option<u16>,
        /// The image reference on the remote's docker, stored trimmed.
        image: String,
    },
    /// This user's headless workers' log lines (MOD-122 M2 D10): `id > after`, oldest first, at
    /// most 2 000; `after: None` is the newest 2 000. Served in `try_serve` through
    /// `Backend::worker_logs`, so offline it is answered empty rather than refused, and an
    /// `Unreachable` from the read still drops an `Online` backend onto the mirror. Answered with
    /// [`StoreReply::WorkerLogs`].
    WorkerLogs {
        /// The highest id the Logs tab already holds, less its re-read margin; `None` at first.
        after: Option<i64>,
    },
    /// This user's activity feed (MOD-122 M3 plan D1, D8): events with `id > after`, oldest
    /// first, at most [`ACTIVITY_LIMIT`]; `after: None` is the newest page; and every needs-you
    /// event still waiting. Served in `try_serve` through `Backend::activity`, so an
    /// `Unreachable` from the read still drops an `Online` backend onto the mirror. Offline or
    /// connecting it is refused (`Failed`, review R1 M1), so the panel keeps its last rows.
    /// Answered with [`StoreReply::Activity`].
    Activity {
        /// The highest id the panel already holds, less its re-read margin; `None` at first.
        after: Option<i64>,
    },
    /// The TUI's retention sweep (MOD-122 M3 plan D6, blueprint F6): `worker_log` and
    /// `activity_event` rows older than `log_retention_days`, then beyond each table's cap, at one
    /// cut. Idempotent and lock-free, so a running worker sweeping too is harmless. Offline there
    /// is no writer and the answer is `RetentionSwept(0)`. Answered with
    /// [`StoreReply::RetentionSwept`].
    SweepRetention,
    /// Pre-flight an adapter install for one registry row (MOD-20 D13, D18).
    ///
    /// One registry read, one `HEAD`, **no archive byte**: what this box would fetch and how it
    /// could be verified, so the user can say yes to a value rather than to a promise. Served by
    /// the agent runtime's own task and answered exactly once, with
    /// [`StoreReply::Install`]`(`[`InstallFrame::Plan`]`)` or with a failure.
    InstallPlan {
        /// Which registry row to plan for.
        agent_id: AgentId,
    },
    /// The user said `y` to exactly this plan (MOD-20 D12: the plan **is** the consent evidence).
    ///
    /// Many replies, all at this request's own `seq`: [`InstallFrame::Progress`] as the phases go
    /// by, then one of [`InstallFrame::Done`], [`InstallFrame::Cancelled`] or
    /// [`InstallFrame::Failed`]. The stream shape is [`StoreRequest::ChatStart`]'s, for the same
    /// reason: `App::is_fresh` passes every frame until the section confirms another install.
    InstallConfirm {
        /// The plan the consent pane rendered, unchanged. Boxed because it dwarfs every other
        /// variant of this enum.
        plan: Box<htui_agent::InstallPlan>,
    },
    /// Stop the running install (MOD-20 D18).
    ///
    /// Answered [`InstallFrame::Cancelling`] at once, at this request's own `seq`; the running
    /// install's own stream then ends [`InstallFrame::Cancelled`] at *its* `seq`. Cooperative,
    /// through a token, so the task can sweep its staging entry and send that last frame — an
    /// `abort()` could do neither, and stays the shutdown path.
    ///
    /// The same request stops a tool install (MOD-179 D11): there is one install claim.
    InstallCancel,
    /// Pre-flight a developer tool install for one tool seed key (MOD-179 D7–D9, D11).
    ///
    /// The latest-version read and, on an archive route, one `GET` of the checksums file and one
    /// `HEAD`: no archive byte and no manager command. Served by the agent runtime's own task under
    /// the install claim and answered exactly once, with
    /// [`StoreReply::Install`]`(`[`InstallFrame::ToolPlan`]`)` or with a failure.
    ToolInstallPlan {
        /// The tool seed key.
        key: String,
    },
    /// The user said `y` to exactly this tool plan (MOD-179 D10: the plan is the consent
    /// evidence, re-checked at run time).
    ///
    /// The [`InstallConfirm`](Self::InstallConfirm) stream: [`InstallFrame::Progress`], then one
    /// of [`InstallFrame::ToolDone`], [`InstallFrame::Cancelled`] or [`InstallFrame::Failed`], all
    /// at this request's own `seq`. The box probe the install ends with is recorded before
    /// `ToolDone` is sent.
    ToolInstallConfirm {
        /// The plan the consent pane rendered, unchanged. Boxed for `InstallConfirm`'s reason.
        plan: Box<htui_agent::ToolPlan>,
    },
    /// Pre-flight an adapter install for one registry row on an ssh or ssh_docker target
    /// (MOD-131 M4 P58).
    ///
    /// The target's own install root is asked through its install site (the verb's `Facts`), and
    /// the registry and the `HEAD` are read on this box: **no archive byte**. Served by the agent
    /// runtime's own task under the one install claim and answered exactly once, with
    /// [`StoreReply::Install`]`(`[`InstallFrame::TargetPlan`]`)` or with a failure.
    TargetInstallPlan {
        /// The target to install on.
        target: htui_core::model::TargetId,
        /// Which registry row to plan for.
        agent_id: AgentId,
    },
    /// The user said `y` to exactly this target plan (MOD-131 M4 P58).
    ///
    /// The [`InstallConfirm`](Self::InstallConfirm) stream: [`InstallFrame::Progress`], then one
    /// of [`InstallFrame::TargetDone`], [`InstallFrame::Cancelled`] or [`InstallFrame::Failed`],
    /// all at this request's own `seq`. The target's re-probe is recorded before `TargetDone` is
    /// sent (P59). [`InstallCancel`](Self::InstallCancel) stops it: there is one install claim.
    TargetInstallConfirm {
        /// The plan the consent pane rendered, unchanged. Boxed for `InstallConfirm`'s reason.
        plan: Box<htui_agent::install::target::TargetInstallPlan>,
    },
    /// The latest version of every tool seed key (MOD-179 M2-D2).
    ///
    /// Served by the agent runtime **without** the install claim: it reads, and writes nothing
    /// but the runtime's own cache. When every key has a fresh cache entry and `refresh` is
    /// false it is answered at once; otherwise a task of the runtime reads the stale keys
    /// concurrently and answers once. Either way the answer is one
    /// [`StoreReply::ToolVersions`], with a read that failed as an `Err` row rather than a
    /// [`StoreReply::Failed`]; only a runtime with no installer answers `Failed`.
    ToolVersions {
        /// Read every key again, fresh cache entries included.
        refresh: bool,
    },
    /// Whether each tools-catalogue entry works on this box (MOD-128 M2 D1, D5): its binary, its
    /// daemon, and where an LLM provider was seen.
    ///
    /// Served by the agent runtime **without** the install claim: the read runs one read-only
    /// command per entry that declares a daemon probe and writes nothing but the runtime's own
    /// cache. Within [`READY_TTL`](crate::agent_worker::READY_TTL) of the last read, and with
    /// `refresh` false, it is answered at once from that cache; a read already in flight is joined,
    /// except by a `refresh`, which is answered by a second read that starts after the first
    /// lands. Either way the answer is one [`StoreReply::BundleReadiness`], a row per catalogue
    /// entry in key order, with a read that could not finish as an `Unknown` row. Only a read that
    /// cannot start answers [`StoreReply::Failed`]: a build with no agent runtime, a probe
    /// environment or effective probe spec that cannot be read, or a read task that panicked.
    /// Nothing is stored (D8).
    BundleReadiness {
        /// Read again, a fresh cache included.
        refresh: bool,
    },
    /// Start a login for one registry row (MOD-21 D18, `R-AGT-9`).
    ///
    /// Served by the agent runtime's own task, never inside the loop: a flow spawns the adapter
    /// and then waits on a **human** in a browser, which is minutes (`R-NF-3`). Answered with
    /// [`StoreReply::Auth`]`(`[`AuthFrame::Methods`]`)` at this `seq` — the agent's own live method
    /// list, not the stored snapshot's — or, before anything is spawned, with
    /// [`StoreReply::Failed`].
    AuthStart {
        /// Which registry row to log in.
        agent_id: AgentId,
    },
    /// The user chose from the live method list (MOD-21 D7, D18).
    ///
    /// Every later frame of the flow — [`AuthFrame::Line`], [`AuthFrame::Url`],
    /// [`AuthFrame::Done`] and the rest — carries **this** request's `seq`, not the
    /// [`AuthStart`](Self::AuthStart)'s: `App::is_fresh` keys on the request *kind*
    /// (`app/state.rs:290-294`), so the chooser's answer is what later frames must be fresh
    /// against. The same plan-then-confirm split [`InstallConfirm`](Self::InstallConfirm) uses.
    AuthChoose {
        /// The method the user picked, or a logout.
        choice: AuthChoice,
    },
    /// Open the link the pane is showing, through `htui`'s own opener (MOD-21 D17).
    ///
    /// Answered exactly once at its own `seq`: [`AuthFrame::Opened`] when the opener was spawned —
    /// never "the browser opened", which `htui` cannot know — or [`StoreReply::Failed`]. A
    /// refusal here leaves the running flow and the pane exactly as they were (blueprint H-22).
    AuthOpen {
        /// The link, as the adapter printed it.
        url: String,
    },
    /// Relay the address the browser could not open to the running login's own loopback
    /// listener (MOD-22 D263, D269).
    ///
    /// Served **inside the live flow's task**, never on the loop: one plain `GET` to the port the
    /// flow's link advertised, while the flow keeps serving its wire, its stderr and `x`.
    /// Answered exactly once at its own `seq`: [`AuthFrame::Delivered`] with what the listener
    /// said, or [`StoreReply::Failed`] naming the rule the paste broke or why nothing answered.
    /// The flow then ends through MOD-21's own path. The address carries an authorization code,
    /// so it travels as a [`RedirectUrl`], whose `Debug` is `RedirectUrl(<redacted>)`; the rule it
    /// is held to is the credential rule of `htui_agent::auth::loopback`.
    AuthDeliver {
        /// The pasted address.
        url: RedirectUrl,
    },
    /// Stop the running login (MOD-21 D3, D13).
    ///
    /// Answered [`AuthFrame::Cancelling`] at once, at this request's own `seq`; the flow's own
    /// stream then ends [`AuthFrame::Cancelled`] at *its* `seq`. Cooperative, through a token, so
    /// the task can kill its child and send that last frame.
    AuthCancel,
    /// The top bar's store field and the pending-migration count (plan D11).
    StoreState,
    /// Apply the pending migrations (`R-STO-5`), after the user answered `y`.
    ApplyMigrations,

    // The fourteen hierarchy requests of `Settings > Hierarchy` (MOD-15 milestone 3, D5/D6). Each
    // carries **only what the user typed**: `created_by` and the box a path belongs to are filled
    // in by [`crate::hierarchy::serve`] from `Backend` identity, so no view holds a `UserId` or a
    // `BoxId`. All fourteen are served through one or-ed arm of [`try_serve`].
    /// The whole tree of one workspace for `Settings > Hierarchy` (D5).
    Hierarchy(WorkspaceId),
    /// `created_by` is the worker's (`Backend::this_user`); the section never holds a `UserId`.
    CreateWorkspace {
        /// `workspace.slug`, unique across the database.
        slug: String,
        /// `workspace.name`.
        name: String,
        /// `workspace.description`.
        description: String,
    },
    /// CAS on `updated_at` (M1 D3): `Stale` answers [`StoreReply::HierarchyStale`].
    UpdateWorkspace {
        /// The row to edit.
        id: WorkspaceId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: WorkspacePatch,
    },
    /// This box's root for a workspace, canonicalised or refused (D8).
    SetWorkspaceRoot {
        /// The workspace the root belongs to.
        id: WorkspaceId,
        /// The path **as the user typed it**; the guard canonicalises or refuses it.
        path: String,
    },
    /// Creates a project and links it at `position = links.len()`.
    CreateProject {
        /// The workspace to link it into.
        workspace: WorkspaceId,
        /// `project.slug`, unique across the database.
        slug: String,
        /// `project.name`.
        name: String,
        /// `project.description`.
        description: String,
    },
    /// CAS on `updated_at`, as [`StoreRequest::UpdateWorkspace`].
    UpdateProject {
        /// The row to edit.
        id: ProjectId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: ProjectPatch,
    },
    /// Creates a repo; `is_primary: true` demotes the project's current primary in the same
    /// transaction (M1 D10). The project's first live repo is primary whatever `is_primary`
    /// says (MOD-106).
    CreateRepo {
        /// The project the repo belongs to.
        project: ProjectId,
        /// `repo.name`, unique among the project's live repos.
        name: String,
        /// `repo.remote_url`; `None` for a folder (MOD-145 P4).
        remote_url: Option<String>,
        /// `repo.default_branch`: required for git, `None` for a folder (MOD-145 P4).
        default_branch: Option<String>,
        /// `repo.is_primary`.
        is_primary: bool,
        /// `repo.vcs`: a git repository or a plain folder (MOD-145 P2); immutable once created.
        vcs: Vcs,
    },
    /// CAS on `updated_at`. `project` is the repo's owner, so the reply can re-read its workspace:
    /// the seam has no `repo(id)` reader and a `Stale` outcome must answer the same tree an
    /// `Applied` one does.
    UpdateRepo {
        /// The repo's project.
        project: ProjectId,
        /// The row to edit.
        id: RepoId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: RepoPatch,
    },
    /// This box's checkout path for a repo, canonicalised or refused (D8). A git repo's path must
    /// open as a repository; a folder's may hold `.git`, with a hint (MOD-145 P20). Answers
    /// [`StoreReply::HierarchyPathSet`].
    SetRepoPath {
        /// The repo's project, for the same reason [`StoreRequest::UpdateRepo`] carries it.
        project: ProjectId,
        /// The repo the checkout belongs to.
        repo: RepoId,
        /// The path **as the user typed it**.
        path: String,
    },
    /// Counts before the act (PRD D13); the reply is `None` when the target is already gone.
    DeleteReach(DeleteTarget),
    /// Removes a workspace, its links and its box paths; its projects survive (M1 D4).
    DeleteWorkspace(WorkspaceId),
    /// Removes a project and its whole history, then rebuilds the mirror from the worker (D10).
    DeleteProject(ProjectId),
    /// Infer this box's checkout paths for every repo of a workspace that has none here (MOD-7
    /// milestone 4, PRD D5, plan D114): the workspace root on this box is walked, and each repo
    /// with exactly one matching checkout gets a canonical row, inserted only where none exists,
    /// so a manual path is never replaced. Answers [`StoreReply::RepoPathsInferred`].
    InferRepoPaths(WorkspaceId),
    /// MOD-106: archives a repo (CAS on `updated_at`): it leaves scope, overlap and repo maps and
    /// keeps its history; when it was primary, `successor` (else the oldest live repo) becomes
    /// primary. Answers the tree, or `HierarchyStale` on a spent token.
    ArchiveRepo {
        /// The repo's project, for the same reason [`StoreRequest::UpdateRepo`] carries it.
        project: ProjectId,
        /// The repo to archive.
        id: RepoId,
        /// The `updated_at` the confirmation opened on.
        expected: DateTime<Utc>,
        /// The live repo that becomes primary when `id` is the primary; `None` picks the oldest.
        successor: Option<RepoId>,
    },

    // MOD-49 (plan P3): not one of the fourteen above — no store, no box row, no writer.
    /// The directories in `path` on **this** box, for the path picker (MOD-49 P1, P3, P4). A read:
    /// the section that sends it marks nothing busy (P11). Answers [`StoreReply::DirListing`], or
    /// `Failed { request: "list_dir" }` carrying the guard's sentence about the path as typed.
    ListDir {
        /// The directory to list, as the picker navigated to it (never canonicalised, P5).
        path: String,
        /// Whether `.`-prefixed entries are listed (blueprint D1).
        show_hidden: bool,
    },

    // MOD-15 milestone 4 (D5): the thirteen catalogue requests (M4's nine, MOD-137 D12's
    // `ReplaceGraph` and `DeletePhase`, then MOD-141 D13's `GraphBody` and M2 D6's
    // `GraphEditorSettings`), served by [`crate::catalogue`]. Every write carries the `Scope`
    // because the tree the reply re-reads *is* the scope (M4 D7), and all thirteen are served
    // through one further or-ed arm of [`try_serve`].
    /// The catalogue of every project in the scope (M4 D2): kinds, graphs, phases. One request per
    /// event, never one per project — the staleness index keeps only the newest of a variant, so N
    /// requests of one variant would leave all but one project undrawn.
    Catalogue(Scope),
    /// Creates a kind in `project` with `graph` as its default graph. Answers
    /// [`StoreReply::Catalogue`].
    CreateKind {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The project the kind belongs to.
        project: ProjectId,
        /// `item_kind.prefix`, checked by `ItemKind::prefix_is_valid` before the statement.
        prefix: String,
        /// `item_kind.name`, unique within the project.
        name: String,
        /// `item_kind.description`.
        description: String,
        /// `item_kind.default_graph_id`: a graph `project` may use (its own, a workspace's that holds
        /// it, or the library's; MOD-138 D12).
        graph: StepGraphId,
        /// `item_kind.position`.
        position: i32,
    },
    /// CAS on `item_kind.updated_at` (M1 D3): `Stale` answers [`StoreReply::CatalogueStale`]. A
    /// prefix change touches no `item` and no counter (PRD D12).
    UpdateKind {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The row to edit.
        id: ItemKindId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: ItemKindPatch,
    },
    /// Deletes a kind no item holds; a held kind is refused by the seam with its own sentence
    /// (PRD D6/D10). Answers [`StoreReply::KindDeleted`] with the mirror rebuilt (M4 D12).
    DeleteKind {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The row to delete.
        id: ItemKindId,
    },
    /// Creates an empty graph in `project`; phases are added one at a time. Answers
    /// [`StoreReply::Catalogue`].
    CreateGraph {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The project the graph belongs to.
        project: ProjectId,
        /// `step_graph.name`, unique within the project.
        name: String,
        /// `step_graph.description`.
        description: String,
    },
    /// CAS on `step_graph.updated_at` (M1 D3): `Stale` answers [`StoreReply::CatalogueStale`].
    UpdateGraph {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The row to edit.
        id: StepGraphId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: StepGraphPatch,
    },
    /// Creates a phase from `seed::phase_row`'s frozen defaults plus these five columns (M4 D9):
    /// the app is never a second source of ANA-2's defaults.
    CreatePhase {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The graph the phase belongs to.
        graph: StepGraphId,
        /// `step_graph_phase.name`, which is also its `output_kind` at create time (D17b).
        name: String,
        /// `step_graph_phase.position`, unique within the graph.
        position: i32,
        /// `step_graph_phase.template_name`.
        template_name: String,
        /// `step_graph_phase.gate_hard`.
        gate_hard: bool,
        /// `step_graph_phase.input_kinds`, replaced whole.
        input_kinds: Vec<String>,
    },
    /// CAS on `step_graph_phase.updated_at` (M1 D3) over [`PhasePatch`]'s six columns.
    UpdatePhase {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The row to edit.
        id: PhaseId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The columns to write.
        patch: PhasePatch,
    },
    /// `token_budget` on the `Phase` rung (M1 D8, M4 D6): `Some` is `set_setting`, `None` is
    /// `clear_setting` so the project or app rung answers. CAS on the phase's `updated_at`.
    SetPhaseBudget {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The phase whose `token_budget` is written.
        phase: PhaseId,
        /// The phase's `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// The budget to set, or `None` to clear it and let the rung below answer (D16).
        budget: Option<i64>,
    },
    /// MOD-137 D12: the editor's one write. `replace_graph` under CAS on `step_graph.revision`;
    /// answers [`StoreReply::GraphReplaced`] (`Applied` or `Stale`), a refusal
    /// `Failed { request: "replace_graph" }` (MOD-141 D13).
    ///
    /// `body` must start from the graph's whole stored body — a
    /// [`GraphEntry`](crate::catalogue::GraphEntry) of the catalogue, or
    /// `WriteStore::graph_body` — and be edited from there: `replace_graph` replaces candidates,
    /// parts and edges wholesale, so whatever a body built from less leaves out is deleted
    /// (MOD-137 R1b, review C-M2).
    ReplaceGraph {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The graph to replace; must equal `body.graph.id`.
        graph: StepGraphId,
        /// The `revision` the editor opened on.
        expected_revision: i64,
        /// Nodes, candidates, parts and edges as the editor holds them. Boxed so the request does
        /// not grow by a whole graph (clippy `large_enum_variant`).
        body: Box<GraphBody>,
    },
    /// MOD-137 D11/D12: deletes a phase with its candidates, parts, edges and phase bindings.
    /// Answers [`StoreReply::Catalogue`].
    DeletePhase {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The phase to delete.
        phase: PhaseId,
    },
    /// MOD-141 D13: one graph's whole body, any scope (project, workspace, library): how the graph
    /// editor opens a graph by id (MOD-124's Toolbox hook). A read. Answers
    /// [`StoreReply::GraphBody`].
    GraphBody(StepGraphId),
    /// MOD-141 M2 D6: the run limits and the compete switch the graph editor shows and obeys, from
    /// one `app_setting` read. A read. Answers [`StoreReply::GraphEditorSettings`].
    GraphEditorSettings,
    /// The ten prompt keys on `App` plus the `Project`-rung keys of every scope project (M5 D3).
    PromptSettings(Scope),
    /// `set_setting` on `App` or `Project` (M5 D7). `expected: None` is "I expect no row", accepted
    /// on `App` only (`traits.rs:553-560`); the section always passes `Some(project.updated_at)`
    /// for a project. CAS on the rung row's `updated_at`.
    SetSetting {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which rung is written; never `Phase` from the prompt section (M5 D8).
        rung: SettingRung,
        /// Which key.
        key: SettingKey,
        /// The JSON to store: an integer, or an `f64` for the one fraction key (M5 D12).
        value: Value,
        /// The rung row's `updated_at` the editor opened on; `None` for an absent `App` row.
        expected: Option<DateTime<Utc>>,
    },
    /// `clear_setting` on `App` or `Project`, so the rung below answers (M5 D10).
    ClearSetting {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which rung is cleared.
        rung: SettingRung,
        /// Which key.
        key: SettingKey,
        /// The rung row's `updated_at` the editor opened on.
        expected: DateTime<Utc>,
    },
    /// Every scope project's prompt templates, every version (MOD-9 D5).
    Templates(Scope),
    /// Append version `expected + 1` of `(project, name)` iff `expected` is its head (`None`: a new
    /// name). The worker fills `created_by` (`this_user`); the view never holds a `UserId`.
    /// Answered with [`StoreReply::TemplateSaved`] when it applied (MOD-59),
    /// [`StoreReply::TemplatesStale`] when the token was spent.
    SaveTemplate {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The project the template belongs to.
        project: ProjectId,
        /// The template's name; its role is `TemplateRole::of_name(name)`.
        name: String,
        /// The whole new body, which the store refuses if `parse` does. Its `Debug` is its
        /// length.
        body: TemplateBody,
        /// The head version the editor opened on: the CAS token, `None` for a name with no row.
        expected: Option<i32>,
    },
    /// The Skills view's library, global attachments, and each scope project's attachments,
    /// graphs and repo names (MOD-9 D81). Answered with [`StoreReply::Skills`].
    Skills(Scope),
    /// `create_skill`: the row and its version 1 together (D75, D77). The worker mints the id and
    /// fills `created_by`; the view never holds a `UserId`. Answered with
    /// [`StoreReply::SkillWritten`] when it applied (MOD-59); a refusal (name, blank body, taken
    /// name) is [`StoreReply::Failed`].
    CreateSkill {
        /// The scope the reply re-reads.
        scope: Scope,
        /// `skill.name`.
        name: String,
        /// `skill.description`.
        description: String,
        /// Version 1's body. Its `Debug` is its length.
        body: TemplateBody,
    },
    /// `update_skill` under CAS on `skill.updated_at` (D76): answered with
    /// [`StoreReply::SkillWritten`] when it applied (MOD-59) and [`StoreReply::SkillsStale`] when
    /// the token was spent or the skill is gone.
    EditSkill {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which skill.
        skill: SkillId,
        /// `skill.updated_at` the form opened on: the CAS token.
        expected: DateTime<Utc>,
        /// What changed.
        patch: SkillPatch,
    },
    /// `add_skill_version`: append version `expected + 1` iff `expected` is the head (D75, D89).
    /// The worker fills `created_by`. Answered with [`StoreReply::SkillWritten`] when it applied
    /// (MOD-59), [`StoreReply::SkillsStale`] when the head moved or the skill is gone.
    SaveSkillVersion {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which skill.
        skill: SkillId,
        /// The head version the editor opened on: the CAS token (`0`: the skill has none).
        expected: i32,
        /// The new body. Its `Debug` is its length.
        body: TemplateBody,
    },
    /// `set_skill_binding`: attach, change or detach the one row at `key` (D78, D90). Answered
    /// with [`StoreReply::SkillWritten`] when it applied (MOD-59), [`StoreReply::SkillsStale`]
    /// when the row at the key is not the one the form opened on, or its skill, workspace,
    /// project, item kind or phase is gone.
    SetSkillBinding {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The attachment's key.
        key: BindingKey,
        /// The row's `updated_at` the form opened on; `None` for "no row at the key".
        expected: Option<DateTime<Utc>>,
        /// Attach or detach.
        change: BindingChange,
    },
    /// `create_mcp_server`: one `mcp_server` row (MOD-127 M2 D2). The worker mints the id and fills
    /// `created_by`. Answered with [`StoreReply::McpServerWritten`] when it applied; a refusal
    /// (a bad or taken name, a shape the transport forbids, a literal under a secret-looking key)
    /// is [`StoreReply::Failed`] with the store's sentence.
    CreateMcpServer {
        /// The scope the reply re-reads.
        scope: Scope,
        /// What to create (boxed: it would be the largest request by far).
        draft: Box<McpServerDraft>,
    },
    /// `update_mcp_server` under CAS on `mcp_server.updated_at`: answered with
    /// [`StoreReply::McpServerWritten`] when it applied and [`StoreReply::SkillsStale`] (naming
    /// [`StaleWhat::McpServer`]) when the token was spent or the server is gone.
    EditMcpServer {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which server.
        id: McpServerId,
        /// `mcp_server.updated_at` the form opened on: the CAS token.
        expected: DateTime<Utc>,
        /// The edit; `None` leaves a column (boxed, as `draft`).
        patch: Box<McpServerPatch>,
    },
    /// `delete_mcp_server`: the row and every attachment naming it. Answered with
    /// [`StoreReply::McpServerWritten`] when it applied and [`StoreReply::SkillsStale`] when the
    /// server is already gone.
    DeleteMcpServer {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which server.
        id: McpServerId,
    },
    /// `create_command`: one `command` row (MOD-127 M3 D3). The worker mints the id and fills
    /// `created_by`. Answered with [`StoreReply::CommandWritten`] when it applied; a refusal (a
    /// bad or taken name, a blank or oversized body) is [`StoreReply::Failed`] with the store's
    /// sentence.
    CreateCommand {
        /// The scope the reply re-reads.
        scope: Scope,
        /// What to create (boxed, as [`StoreRequest::CreateMcpServer`]'s draft).
        draft: Box<CommandDraft>,
    },
    /// `update_command` under CAS on `command.updated_at`: answered with
    /// [`StoreReply::CommandWritten`] when it applied and [`StoreReply::SkillsStale`] (naming
    /// [`StaleWhat::Command`]) when the token was spent or the command is gone.
    EditCommand {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which command.
        id: CommandId,
        /// `command.updated_at` the form opened on: the CAS token.
        expected: DateTime<Utc>,
        /// The edit; `None` leaves a column (boxed, as `draft`).
        patch: Box<CommandPatch>,
    },
    /// `delete_command`: the row and every attachment naming it. Answered with
    /// [`StoreReply::CommandWritten`] when it applied and [`StoreReply::SkillsStale`] when the
    /// command is already gone.
    DeleteCommand {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which command.
        id: CommandId,
    },
    /// `create_env_preset`: one `env_preset` row (MOD-127 M3 D4). The worker mints the id and
    /// fills `created_by`. Answered with [`StoreReply::EnvPresetWritten`] when it applied; a
    /// refusal (a bad or taken name, no entry, a bad key, a literal under a secret-looking key)
    /// is [`StoreReply::Failed`] with the store's sentence.
    CreateEnvPreset {
        /// The scope the reply re-reads.
        scope: Scope,
        /// What to create (boxed, as [`StoreRequest::CreateMcpServer`]'s draft).
        draft: Box<EnvPresetDraft>,
    },
    /// `update_env_preset` under CAS on `env_preset.updated_at`: answered with
    /// [`StoreReply::EnvPresetWritten`] when it applied and [`StoreReply::SkillsStale`] (naming
    /// [`StaleWhat::EnvPreset`]) when the token was spent or the preset is gone.
    EditEnvPreset {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which preset.
        id: EnvPresetId,
        /// `env_preset.updated_at` the form opened on: the CAS token.
        expected: DateTime<Utc>,
        /// The edit; `None` leaves a column (boxed, as `draft`).
        patch: Box<EnvPresetPatch>,
    },
    /// `delete_env_preset`: the row and every attachment naming it. Answered with
    /// [`StoreReply::EnvPresetWritten`] when it applied and [`StoreReply::SkillsStale`] when the
    /// preset is already gone.
    DeleteEnvPreset {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Which preset.
        id: EnvPresetId,
    },
    /// `set_bundle_switch`: store or clear one project's switch of a tools entry or of one of
    /// its parts (MOD-128 M1 plan D8, D11). Served by [`skills::serve`] through the writer: the
    /// tables are not mirrored, so offline it is refused with `DATABASE_UNREACHABLE`. Answered
    /// with [`StoreReply::BundleSwitched`]; a refusal (a part with no link) is
    /// [`StoreReply::Failed`] carrying the store's sentence bare (B-11).
    SetBundleSwitch {
        /// Which project.
        project: ProjectId,
        /// The entry key.
        entry: String,
        /// The part key; `None` switches the entry.
        part: Option<String>,
        /// The switch to store; `None` clears it. The view stores a deviation only
        /// (`htui_core::model::bundle::stored_switch`).
        enabled: Option<bool>,
    },
    /// Imports `SKILL.md` and rules files from the paths named, each a file or a directory (MOD-9
    /// milestone 4, import plan D97). The **worker** reads the filesystem: `R-NF-3` keeps the walk
    /// off the UI task, and the view types a path and nothing else. Writes `skill` and
    /// `skill_version` rows only, never an attachment. Answered with [`StoreReply::SkillImports`].
    ImportSkills {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The paths as the maintainer typed them, in that order. A path is never split: one line
        /// of the import form is one path, so a path containing a space is one path.
        paths: Vec<String>,
    },
    /// The connection as the Settings > Connection section shows it (MOD-15 M6, D4): backend
    /// label, whether a DSN is stored (never the DSN), the mirror's `cache_meta`, the last dial.
    ConnectionInfo,
    /// Store `dsn` in the keyring, open its mirror and start dialling it, without a restart
    /// (D11). Carries the redacting newtype, never a `String` (M5 review L-9).
    SetDsn(Dsn),
    /// Remove the keyring entry and stop dialling. The live connection, if any, is kept until
    /// quit (D13).
    ClearDsn,
    /// `CacheStore::rebuild()` on the current mirror: the mirrored tables
    /// (`htui_store::cache::MIRRORED_TABLES`) and the cursor go, the file and its `cache_meta`
    /// stay (D14).
    RebuildCache,
    /// Settings > Qdrant's read (MOD-158 D9): the `qdrant_url` row, the overrides in force and
    /// this box's keyring entries. Answered with [`StoreReply::Qdrant`].
    QdrantInfo,
    /// MOD-158 D1, D9: the database-wide URL, compare-and-set. `expected: None` means "I expect
    /// no row". Answered with [`StoreReply::Qdrant`], or [`StoreReply::QdrantStale`] on a miss.
    SetQdrantUrl {
        /// The URL, already checked by D2.
        url: htui_core::qdrant::QdrantUrl,
        /// The row's token as the section read it, or `None` for no row.
        expected: Option<DateTime<Utc>>,
    },
    /// MOD-158 D9: removes the URL row whose token is `expected`, for every box.
    ClearQdrantUrl {
        /// The row's token as the section read it.
        expected: DateTime<Utc>,
    },
    /// The API key, redacted in `Debug` (MOD-10 M4 D9); empty clears the stored key. The Settings
    /// field never sends an empty one (R1 L-5): clearing there is `c`, behind a question.
    SetQdrantApiKey(Redacted),
    /// MOD-158 D9 (Q2): removes this box's API key from its keyring, and nothing else.
    ClearQdrantApiKey,
    /// MOD-158 D10: this box's old keyring URL becomes the row (inserted expecting none), then the
    /// entry goes. The worker re-reads the entry itself.
    AdoptOldQdrantUrl,
    /// MOD-158 D10: removes this box's old keyring URL, and nothing else.
    DiscardOldQdrantUrl,
    /// MOD-158 R1 (C-M2): whether this box's keyring still holds the old Qdrant URL, read for the
    /// launch's status-line notice and nothing else: no row, no key. Answered with
    /// [`StoreReply::QdrantOldUrl`].
    QdrantOldUrlCheck,
    // MOD-10 milestone 4: Settings > Secrets.
    /// The keyring rows of `Settings > Secrets` (D2). Answered with [`StoreReply::Secrets`].
    SecretsInfo,
    /// Store the Infisical base URL, already normalised on the UI task (D3). Not a secret: a
    /// normalised URL has no user info, query or fragment. This and the three keyring writes
    /// below answer [`StoreReply::SecretsWritten`] (R1 M-1).
    SetInfisicalUrl(String),
    /// Remove the stored URL.
    ClearInfisicalUrl,
    /// Store both halves of the machine identity (D4), redacted in `Debug`.
    SetMachineIdentity(IdentityEntry),
    /// Remove both halves.
    ClearMachineIdentity,
    /// Reachability plus a fresh login through the process's secret source (D5). Served by the
    /// agent runtime's own task (`R-NF-3`); answered once with [`StoreReply::SecretCheck`] or
    /// [`StoreReply::Failed`].
    CheckSecretProvider,
    /// How many keys `project`'s scope shows (D8): a count, never a name. Served like
    /// [`Self::CheckSecretProvider`]; a project with no provider is answered without asking the
    /// source.
    CheckSecretScope {
        /// The project whose scope is listed.
        project: ProjectId,
    },
    /// Set or clear a project's secret scope, CAS on `project.updated_at` (D6). Answered with
    /// [`StoreReply::SecretScopeWritten`] (blueprint A-1); not one of `hierarchy::REQUEST_NAMES`
    /// (A-11).
    SetProjectSecretScope {
        /// The project written.
        id: ProjectId,
        /// The `updated_at` the editor opened on.
        expected: DateTime<Utc>,
        /// `Some` writes provider `infisical` and this scope; `None` clears both columns.
        scope: Option<SecretScope>,
    },
    /// The scope's workspace tree for `Settings > Secrets`: [`Self::Hierarchy`]'s read under its
    /// own name, answered with [`StoreReply::SecretsTree`] (MOD-10 M4 R1 L-3), so a Secrets
    /// reload never reaches the Hierarchy section as the answer to its write in flight.
    SecretsTree(WorkspaceId),
    /// MOD-64 D231: a concepts search, served by `concepts_worker::ConceptsRuntime` on a task of its
    /// own (`R-NF-3`). Answered with [`StoreReply::Concepts`], never `Failed` (D232).
    SearchConcepts {
        /// What to search. The reply carries it back as it was sent.
        query: SearchQuery,
        /// MOD-147 M4 D8: `Some(ws)` also searches that workspace's scope row, resolved off the
        /// loop (`vector_sync::workspace_search_scope`); `None` searches `query.projects` alone.
        scope_row_of: Option<WorkspaceId>,
        /// MOD-159 M1 D9: the workspace whose collection is searched (with the global one); the
        /// nil startup workspace searches nothing.
        workspace: WorkspaceId,
    },
    /// MOD-64 D237: `Indexer::sync` over `scope`'s projects, on the runtime's task. Answered with
    /// [`StoreReply::Concepts`].
    IndexConcepts {
        /// The workspace and the projects to index.
        scope: Scope,
        /// MOD-147 M4 D8: `Some(ws)` also indexes that workspace's scope row, resolved off the
        /// loop; `None` indexes `scope` alone.
        scope_row_of: Option<WorkspaceId>,
    },
    /// MOD-160 D9: a model-free look at this process's Qdrant, served by
    /// `concepts_worker::ConceptsRuntime` on a task of its own (`R-NF-3`), never on the loop.
    /// Answered with [`StoreReply::QdrantProbe`]. Not one of `qdrant_settings_info`'s requests
    /// ([`Self::is_qdrant`] is `false`): those are served on the loop.
    ProbeQdrant,
    /// Plan D154: one orchestrator command or read, served by `run_worker::RunRuntime` on its own
    /// task (`R-NF-3`). Answered once at this `seq`, possibly hours later (R-41).
    Orch(crate::run_worker::OrchRequest),
    /// Plan D172: a subscription. Answered at once with `RunFrame { kind: Subscribed }`, then with a
    /// frame at **this** `seq` per change to the item's runs (blueprint §0a point 3).
    RunStream {
        /// The item whose runs the subscriber shows.
        item: ItemId,
    },
    /// Plan D173: one document with its body.
    Document(DocumentId),
    /// Blueprint D182: every action's enabling verdict for the item, from the engine's own guards.
    RunActions(ItemId),
    /// MOD-42 plan D14: the item's pending permission requests and pending cancels. Served from
    /// the writer; offline, an **empty** view — never `Failed` or `Unreachable` (OQ-4).
    RelayView {
        /// The item the Runs pane shows.
        item: ItemId,
    },
    /// MOD-72 plan D4: per-step tool-call counts of the item's runs, for the Runs flow's chips.
    /// An ordinary read, so the mirror answers it offline (plan D2).
    ToolCalls {
        /// The item the Runs pane shows.
        item: ItemId,
    },
    /// MOD-42 plan D14: one answer to a pending request (D3). Refused offline with
    /// `DATABASE_UNREACHABLE`.
    AnswerPermission {
        /// The request.
        permission: PermissionId,
        /// The chosen option's id.
        option_id: String,
    },
    /// MOD-70 plan D13: one follow-up for a running engine step (D3). Refused offline with
    /// `DATABASE_UNREACHABLE`. `text`'s `Debug` prints its length only (I-5).
    FollowUp {
        /// The step whose session takes it.
        step: StepId,
        /// Checked at construction (D2): the typing box refused a residue already.
        text: FollowUpText,
    },
    /// MOD-39 plan P2: the scope's specs, areas and requirements, answered with
    /// [`StoreReply::Requirements`].
    Requirements(Scope),
    /// One requirement with its coverage and revisions (plan P7).
    RequirementDetail(RequirementId),
    /// One item's citations and what it could cite (plan P8), answered with
    /// [`StoreReply::ItemCitations`].
    ItemRequirements(ItemId),
    /// `create_requirement_area`, gated (PRD D1). The worker picks `position` (last + 1). Answered
    /// with [`StoreReply::RequirementWritten`] when it applied (MOD-59).
    CreateRequirementArea {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The project the area belongs to.
        project: ProjectId,
        /// The area code as typed; the worker trims it.
        code: String,
        /// The title as typed; the worker trims it.
        title: String,
    },
    /// `mint_requirements` (MOD-118 M3 D12): one or more requirements in one transaction, gated
    /// on every project the batch names. The worker refuses an empty batch, a blank body, an area
    /// not of its project and an `Earlier` index not before its element, then reads every
    /// project's spec and refuses a foreign owner before claiming any unowned one; it mints the
    /// ids and fills `created_by` and `box_id`. Answered with [`StoreReply::RequirementWritten`]
    /// when it applied (MOD-59), its `Minted` naming the first row and the others' keys.
    MintRequirements {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The elements, in the order they are minted.
        batch: Vec<RequirementDraft>,
    },
    /// `amend_requirement` at `expected_version`, gated; `deciding` is the typed item key (plan
    /// P6). Answered with [`StoreReply::RequirementWritten`] when it applied (MOD-59),
    /// [`StoreReply::RequirementsStale`] on `Diverged`.
    AmendRequirement {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The requirement amended.
        id: RequirementId,
        /// The version the form opened on: the compare-and-set token.
        expected_version: i32,
        /// The new body.
        body: RequirementText,
        /// The new rationale.
        rationale: RequirementText,
        /// The new priority.
        priority: Priority,
        /// The deciding item's key, as typed.
        deciding: String,
    },
    /// `withdraw_requirement` at `expected_version`, gated; `deciding` as above. Answered with
    /// [`StoreReply::RequirementWritten`] when it applied (MOD-59),
    /// [`StoreReply::RequirementsStale`] on `Diverged`.
    WithdrawRequirement {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The requirement withdrawn.
        id: RequirementId,
        /// The version the form opened on: the compare-and-set token.
        expected_version: i32,
        /// The deciding item's key, as typed.
        deciding: String,
    },
    /// `cite(item, requirement, kind, None)`: a human citation. Not gated (plan P5); `addresses`
    /// or `reserves` of a requirement of the item's project only (PRD D4).
    CiteRequirement {
        /// The citing item.
        item: ItemId,
        /// The cited requirement.
        requirement: RequirementId,
        /// The citation kind.
        kind: CitationKind,
    },
    /// `uncite`; `amends`/`withdraws` refused (plan P9).
    UnciteRequirement {
        /// The citing item.
        item: ItemId,
        /// The cited requirement.
        requirement: RequirementId,
        /// The citation kind.
        kind: CitationKind,
    },
    /// `reconfirm`: re-stamp at the current version.
    ReconfirmCitation {
        /// The citing item.
        item: ItemId,
        /// The cited requirement.
        requirement: RequirementId,
        /// The citation kind.
        kind: CitationKind,
    },
    /// MOD-118 M4 D15: one pending requirement draft with what its review shows (its proposer,
    /// the target's head, the owner's slug, whether the head moved on). Answered with
    /// [`StoreReply::RequirementDraftReview`]; offline, refused with `DATABASE_UNREACHABLE`.
    RequirementDraftReview {
        /// The workspace the sub-tab shows; the worker reads nothing by it.
        scope: Scope,
        /// The draft.
        draft: DraftId,
    },
    /// MOD-118 M4 D7, D15: accepts a pending requirement draft with the person's texts (one per
    /// kept part), gated on the draft's project and every kept part's. Answered with
    /// [`StoreReply::RequirementDraftDecided`]; a refusal (a stale head, a decided draft) is an
    /// error and writes nothing.
    AcceptRequirementDraft {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The draft.
        draft: DraftId,
        /// The texts, as [`RequirementDraftText`] shapes them per operation.
        texts: Vec<RequirementDraftText>,
    },
    /// MOD-118 M4 D15: rejects a pending requirement draft, gated on the draft's project and every
    /// part's (OQ3). Answered with [`StoreReply::RequirementDraftDecided`].
    RejectRequirementDraft {
        /// The scope the reply re-reads.
        scope: Scope,
        /// The draft.
        draft: DraftId,
    },
    /// MOD-163 D21: one project's memory entries, live (`active | suspect`) unless `all`, for the
    /// Hierarchy memory pane. Answered with [`StoreReply::Memory`]; `entries: None` offline (the
    /// table is not mirrored).
    MemoryEntries {
        /// The project.
        project: ProjectId,
        /// Every state, not only the live ones (D20's toggle).
        all: bool,
    },
    /// A new entry (D21): [`StoreReply::MemoryWritten`], [`StoreReply::MemorySubjectTaken`] on a
    /// live-subject clash, or `Failed`.
    CreateMemoryEntry {
        /// The project the entry belongs to.
        project: ProjectId,
        /// The pane's toggle, so the re-read matches its list.
        all: bool,
        /// The kind.
        kind: MemoryKind,
        /// The checked subject (length-only `Debug`).
        subject: MemorySubject,
        /// The checked body (length-only `Debug`).
        body: MemoryBody,
    },
    /// A compare-and-set amend of all three fields (D21): `MemoryWritten`, `MemoryStale` on
    /// `Diverged`, `MemorySubjectTaken` on a clash with another entry, or `Failed`.
    AmendMemoryEntry {
        /// The entry's project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The entry.
        id: MemoryEntryId,
        /// The version the pane edited from.
        expected: i32,
        /// The kind.
        kind: MemoryKind,
        /// The checked subject.
        subject: MemorySubject,
        /// The checked body.
        body: MemoryBody,
    },
    /// A compare-and-set retire (D21): `MemoryWritten`, `MemoryStale`, or `Failed`.
    RetireMemoryEntry {
        /// The entry's project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The entry.
        id: MemoryEntryId,
        /// The version the pane read.
        expected: i32,
    },
    /// The clash question's "replace" (M1 D4): `old` superseded by a new entry with this text.
    SupersedeMemoryEntry {
        /// The project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The live entry the new one replaces.
        old: MemoryEntryId,
        /// `old`'s version as the pane read it.
        expected: i32,
        /// The new entry's kind.
        kind: MemoryKind,
        /// The new entry's checked subject.
        subject: MemorySubject,
        /// The new entry's checked body.
        body: MemoryBody,
    },
    /// MOD-166 M3 D6: what the detail view shows beside the listed row: the entry's revisions,
    /// the runs that showed it, the project's repo names and the provenance item's key. Answered
    /// with [`StoreReply::MemoryDetail`]; refused offline before anything is sent, as a write is.
    MemoryDetail {
        /// The entry's project.
        project: ProjectId,
        /// The entry.
        id: MemoryEntryId,
    },
    /// A person's compare-and-set re-confirm (MOD-166 M3 D5): the pin moves to its repo's head on
    /// this box when that head holds every pinned path. `MemoryWritten`, `MemoryStale`, or
    /// `Failed`.
    ReconfirmMemoryEntry {
        /// The entry's project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The entry.
        id: MemoryEntryId,
        /// The version the pane read.
        expected: i32,
    },
    /// A person's compare-and-set trust mark (MOD-166 M3 D4): `MemoryWritten`, `MemoryStale`, or
    /// `Failed`.
    SetMemoryTrusted {
        /// The entry's project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The entry.
        id: MemoryEntryId,
        /// The version the pane read.
        expected: i32,
        /// The mark to write.
        trusted: bool,
    },
    /// A person's pin paths and requirement keys for their entry (MOD-166 M3 D3, D5), both
    /// replacing what it holds; the worker reads the pin's repo and commit from this box's
    /// checkouts. `MemoryWritten`, `MemoryStale`, or `Failed` (a D5 refusal included). Paths and
    /// keys are not secrets, so they print (A3).
    SetMemoryFacts {
        /// The entry's project.
        project: ProjectId,
        /// The pane's toggle.
        all: bool,
        /// The entry.
        id: MemoryEntryId,
        /// The version the pane read.
        expected: i32,
        /// The pin's paths; none clears the pin.
        paths: Vec<String>,
        /// The requirement keys; none clears the stamps.
        keys: Vec<String>,
    },
    /// MOD-13 milestone 2 D3: the read that opens the Backlog's item form; answered with
    /// [`StoreReply::ItemForm`]. Refused offline (D2). For an edit, `project` must be the item's.
    ItemForm {
        /// The project the form writes in: its kinds, graphs and repos are read.
        project: ProjectId,
        /// The item an edit form opens on; `None` for a new item.
        item: Option<ItemId>,
    },
    /// §7.1 through the shared validator (D4); the worker mints the id and fills `created_by` and
    /// `box_id`. Answered with [`StoreReply::ItemWritten`].
    MintItem {
        /// The project the item is minted in.
        project: ProjectId,
        /// The spec columns; `body` and `touched_paths` print as lengths (E6).
        spec: ItemSpec,
    },
    /// §7.2 at `expected_version`, only the changed columns (D5), with its reason (milestone 3
    /// D6). Answered with [`StoreReply::ItemWritten`] or [`StoreReply::ItemDiverged`].
    EditItem {
        /// The item edited.
        id: ItemId,
        /// The compare-and-set token: the `version` the form's text came from (D6).
        expected_version: i32,
        /// The changed columns; `body` and `touched_paths` print as lengths (E6).
        changes: SpecChanges,
        /// The revision's reason: `Edited` until the form is rebased on a divergence's head, then
        /// `DivergenceResolution` (milestone 3 D6).
        reason: EditReason,
    },
    /// MOD-112 M5 D12: the read that opens the item form on a pending draft; answered with
    /// [`StoreReply::DraftForm`]. Refused offline before anything is read, as `ItemForm` is.
    DraftForm {
        /// The draft.
        draft: DraftId,
    },
    /// MOD-112 M5 D12: a person accepts a pending draft as `spec` in `project`, checked as
    /// `MintItem` is, minted, marked and linked in one write; the worker fills the id, the
    /// author and the box. Answered with [`StoreReply::ItemWritten`], as a mint.
    AcceptDraft {
        /// The pending draft.
        draft: DraftId,
        /// The project the item is minted in, which the person may have changed.
        project: ProjectId,
        /// The spec columns as the person edited them; `body` and `touched_paths` print as
        /// lengths (E6).
        spec: ItemSpec,
    },
    /// MOD-112 M5 D12: a person rejects a pending draft, with no reason. Answered with
    /// [`StoreReply::DraftRejected`].
    RejectDraft {
        /// The pending draft.
        draft: DraftId,
    },
    /// MOD-154 D8: the read that opens the Backlog's status request review modal; answered with
    /// [`StoreReply::StatusRequestForm`]. Refuses decided or unknown request, and offline before
    /// reading.
    StatusRequestForm {
        /// The status request.
        id: StatusRequestId,
    },
    /// MOD-154 D8: accepts a pending `open` or `blocked` status request. Answered with
    /// [`StoreReply::StatusRequestAccepted`].
    AcceptStatusRequest {
        /// The pending status request.
        id: StatusRequestId,
    },
    /// MOD-154 D8: rejects a pending status request of any `requested_status`, with no reason.
    /// Answered with [`StoreReply::StatusRequestRejected`].
    RejectStatusRequest {
        /// The pending status request.
        id: StatusRequestId,
    },
    /// MOD-13 milestone 5 D1-D3: the read that opens the Notes compose area; answered with
    /// [`StoreReply::NoteForm`]. Refused offline before anything is read (D2).
    NoteForm {
        /// The item the note is for.
        item: ItemId,
    },
    /// A hand-written note (`R-ENT-11`); the worker fills id, author, box and clock. Answered with
    /// [`StoreReply::NoteAdded`].
    AddNote {
        /// The item.
        item: ItemId,
        /// The text; prints as its length (D1).
        body: HandText,
    },
    /// The read that opens the Docs form: `kind` is `None` for `a`, the row's kind for `v`, whose
    /// version the next step reads (`resolve_inputs`, MOD-73 review M1) prefills the form (D9).
    /// Answered with [`StoreReply::DocumentForm`].
    DocumentForm {
        /// The item the document is for.
        item: ItemId,
        /// The kind whose next-step input prefills the form (`v`); `None` for a new document (`a`).
        kind: Option<String>,
    },
    /// A hand-written document at the store's next version of `kind` (`R-ENT-12`, D5: never a
    /// compare-and-set). Answered with [`StoreReply::DocumentWritten`].
    WriteDocument {
        /// The item.
        item: ItemId,
        /// The kind, as typed; the worker trims it (D4).
        kind: String,
        /// The title, as typed; plain in `Debug` (D1).
        title: String,
        /// The text; prints as its length (D1).
        body: HandText,
    },
    /// MOD-147 M3 D7: an owner's documents, every version, body included; a workspace's are its
    /// scope row's. Answered with [`StoreReply::OwnerDocuments`], offline from the mirror.
    OwnerDocuments(DocumentOwner),
    /// MOD-147 M3 D7: a hand-written owner document at the store's next version of `kind`
    /// (`R-ENT-12`). Answered with [`StoreReply::OwnerDocumentWritten`]; offline
    /// `Unreachable(DATABASE_UNREACHABLE)`.
    WriteOwnerDocument {
        /// The owner.
        owner: DocumentOwner,
        /// The kind, as typed; the worker trims it.
        kind: String,
        /// The title, as typed; plain in `Debug`.
        title: String,
        /// The text; prints as its length.
        body: HandText,
    },
    /// MOD-12 M2 D8: the queue settings of this scope: the three `app_setting` keys with their
    /// tokens, each scope project's two caps, and this box's `max_concurrent_items` with the
    /// effective value. Answered with [`StoreReply::QueueSettings`]; offline `DATABASE_UNREACHABLE`.
    QueueSettings(Scope),
    /// MOD-12 M2 D9: `set_queue_setting`. Answered with [`StoreReply::QueueSettings`] when it
    /// applied, [`StoreReply::QueueSettingsStale`] when the token was spent.
    SetQueueSetting {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Where the key is written.
        target: QueueTarget,
        /// Which key.
        key: QueueSetting,
        /// The validated JSON: micros for money, an integer, or a window object.
        value: Value,
        /// The token the editor opened on.
        expected: QueueToken,
    },
    /// MOD-12 M2 D9: `clear_queue_setting`, so a cap is unbounded and the box limit inherits.
    ClearQueueSetting {
        /// The scope the reply re-reads.
        scope: Scope,
        /// Where the key is cleared.
        target: QueueTarget,
        /// Which key.
        key: QueueSetting,
        /// The token the editor opened on.
        expected: QueueToken,
    },
}

impl StoreRequest {
    /// Whether this is one of the `Settings > Qdrant` requests
    /// ([`REQUEST_NAMES`](crate::qdrant_settings_info::REQUEST_NAMES)), the ones served by
    /// `qdrant_settings_info` under a [`QdrantEnv`](htui_store::secret::QdrantEnv): the one list
    /// every route reads (MOD-158 R1, C-L5), pinned to the variants by its test.
    #[must_use]
    pub fn is_qdrant(&self) -> bool {
        crate::qdrant_settings_info::REQUEST_NAMES.contains(&self.name())
    }

    /// MOD-160 D5: whether this request writes or clears the database-wide `qdrant_url` row, after
    /// which the loop tells the concepts index to read its `search_concepts` offer again.
    #[must_use]
    pub const fn changes_qdrant_url(&self) -> bool {
        matches!(
            self,
            Self::SetQdrantUrl { .. } | Self::ClearQdrantUrl { .. } | Self::AdoptOldQdrantUrl
        )
    }

    /// Stable name of the request, used in [`StoreReply::Failed`] and in logs.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Workspaces => "workspaces",
            Self::BoxInfo => "box_info",
            Self::Waiting { .. } => "waiting",
            Self::Items { .. } => "items",
            Self::Item(_) => "item",
            Self::Links { .. } => "links",
            Self::Documents(_) => "documents",
            Self::Notes(_) => "notes",
            Self::Runs(_) => "runs",
            Self::Agents => "agents",
            Self::StepEvents(_) => "step_events",
            Self::PromptPreview { .. } => PROMPT_PREVIEW,
            Self::ChatStart { .. } => "chat_start",
            Self::ChatSend { .. } => "chat_send",
            Self::ChatAnswer { .. } => "chat_answer",
            Self::ChatCancel { .. } => "chat_cancel",
            Self::ChatFollow { .. } => "chat_follow",
            Self::EditHelp { .. } => EDIT_HELP,
            Self::RequirementRewrite { .. } => REQUIREMENT_REWRITE,
            Self::ProbeAgents => "probe_agents",
            Self::ProbeBox => "probe_box",
            Self::ProbeTarget(_) => crate::agent_worker::PROBE_TARGET,
            // The four of `box_settings::REQUEST_NAMES`, in that order (MOD-7 milestone 2, D46;
            // MOD-51 D4; MOD-122 M2 F9).
            Self::Boxes => "boxes",
            Self::EditBox { .. } => "edit_box",
            Self::SetProbeSpec { .. } => "set_probe_spec",
            Self::SetBoxLogLevel { .. } => "set_box_log_level",
            // MOD-43 M1 P11: served beside them, but the Runs pane's (not in `REQUEST_NAMES`).
            Self::RunOnChoices { .. } => "run_on_choices",
            // The three of `agent_settings::REQUEST_NAMES`, in that order (MOD-23 D241).
            Self::CreateAgent { .. } => "create_agent",
            Self::EditAgent { .. } => "edit_agent",
            Self::SetAgentOnBox { .. } => "set_agent_on_box",
            // Served by the agent runtime, not `agent_settings::serve` (MOD-66 D7).
            Self::SetToolPaths { .. } => agent_settings::SET_TOOL_PATHS,
            // The seven of `QUEUE_REQUEST_NAMES`, in that order (MOD-12 D9, M3 D7).
            Self::QueueState => "queue_state",
            Self::QueueItem { .. } => "queue_item",
            Self::DequeueItem { .. } => "dequeue_item",
            Self::ResumeQueue { .. } => "resume_queue",
            Self::PauseQueue { .. } => "pause_queue",
            Self::QueueOverview => "queue_overview",
            Self::MoveQueueEntry { .. } => "move_queue_entry",
            // The five of `persona_settings::REQUEST_NAMES`, in that order (MOD-26 M2 D21).
            Self::Personas => "personas",
            Self::CreatePersona { .. } => "create_persona",
            Self::UpdatePersona { .. } => "update_persona",
            Self::DeletePersona { .. } => "delete_persona",
            Self::ImportPersonas { .. } => "import_personas",
            // The six of `component_kind_settings::REQUEST_NAMES`, in that order (MOD-117 M1).
            Self::ComponentKinds => "component_kinds",
            Self::AddComponentKind { .. } => "add_component_kind",
            Self::EditComponentKind { .. } => "edit_component_kind",
            Self::DeleteComponentKind { .. } => "delete_component_kind",
            Self::SetComponentCatalogueUrl { .. } => "set_component_catalogue_url",
            Self::UpdateComponentCatalogue => "update_component_catalogue",
            // The five of `components::REQUEST_NAMES`, in that order (MOD-117 M2 D12).
            Self::WorkspaceComponents(..) => "workspace_components",
            Self::ProposeComponentPorts { .. } => "propose_component_ports",
            Self::AddComponent { .. } => "add_component",
            Self::RemoveComponent { .. } => "remove_component",
            Self::SetComponentUse { .. } => "set_component_use",
            // The five of `component_host::REQUEST_NAMES`, in that order (MOD-117 M3 D10).
            Self::ComponentStatus(..) => "component_status",
            Self::StartComponent { .. } => "start_component",
            Self::StopComponent { .. } => "stop_component",
            Self::RetireComponents(..) => "retire_components",
            Self::SyncComponentSecrets(..) => "sync_component_secrets",
            Self::ProjectTypes => "project_types",
            Self::WorkspaceRunCounts => "workspace_run_counts",
            Self::WorkspaceOverview(..) => "workspace_overview",
            Self::StopWorkspaces { .. } => "stop_workspaces",
            Self::ResumeWorkspace { .. } => "resume_workspace",
            // The five of `workspace_setup::REQUEST_NAMES`, in that order (MOD-116 M3 D15).
            Self::NewWorkspace { .. } => "new_workspace",
            Self::EditWorkspace { .. } => "edit_workspace",
            Self::NewProject { .. } => "new_project",
            Self::TargetChoices(..) => "target_choices",
            Self::SetWorkspaceTarget { .. } => "set_workspace_target",
            // The five of `target_settings::REQUEST_NAMES`, in that order (MOD-44 M3, MOD-131 M1,
            // M3).
            Self::Targets => "targets",
            Self::AddDockerTarget { .. } => "add_docker_target",
            Self::RetireTarget { .. } => "retire_target",
            Self::AddSshTarget { .. } => "add_ssh_target",
            Self::AddSshDockerTarget { .. } => "add_ssh_docker_target",
            Self::WorkerLogs { .. } => "worker_logs",
            Self::Activity { .. } => "activity",
            Self::SweepRetention => "sweep_retention",
            Self::InstallPlan { .. } => "install_plan",
            Self::InstallConfirm { .. } => "install_confirm",
            Self::InstallCancel => "install_cancel",
            Self::ToolInstallPlan { .. } => "tool_install_plan",
            Self::ToolInstallConfirm { .. } => "tool_install_confirm",
            Self::TargetInstallPlan { .. } => "target_install_plan",
            Self::TargetInstallConfirm { .. } => "target_install_confirm",
            Self::ToolVersions { .. } => "tool_versions",
            Self::BundleReadiness { .. } => "bundle_readiness",
            Self::AuthStart { .. } => "auth_start",
            Self::AuthChoose { .. } => "auth_choose",
            Self::AuthOpen { .. } => "auth_open",
            Self::AuthDeliver { .. } => "auth_deliver",
            Self::AuthCancel => "auth_cancel",
            Self::StoreState => "store_state",
            Self::ApplyMigrations => "apply_migrations",
            // The fourteen of `hierarchy::REQUEST_NAMES`, in that order. String literals, because
            // this stays a `const fn`.
            Self::Hierarchy(..) => "hierarchy",
            Self::CreateWorkspace { .. } => "create_workspace",
            Self::UpdateWorkspace { .. } => "update_workspace",
            Self::SetWorkspaceRoot { .. } => "set_workspace_root",
            Self::CreateProject { .. } => "create_project",
            Self::UpdateProject { .. } => "update_project",
            Self::CreateRepo { .. } => "create_repo",
            Self::UpdateRepo { .. } => "update_repo",
            Self::SetRepoPath { .. } => "set_repo_path",
            Self::DeleteReach(..) => "delete_reach",
            Self::DeleteWorkspace(..) => "delete_workspace",
            Self::DeleteProject(..) => "delete_project",
            Self::InferRepoPaths(..) => "infer_repo_paths",
            Self::ArchiveRepo { .. } => "archive_repo",
            // MOD-49: outside `hierarchy::REQUEST_NAMES` on purpose (blueprint D2).
            Self::ListDir { .. } => LIST_DIR,
            // The thirteen of `catalogue::REQUEST_NAMES`, in that order (MOD-15 M4 D5, MOD-137
            // D12, MOD-141 D13, MOD-141 M2 D6).
            Self::Catalogue(..) => "catalogue",
            Self::CreateKind { .. } => "create_kind",
            Self::UpdateKind { .. } => "update_kind",
            Self::DeleteKind { .. } => "delete_kind",
            Self::CreateGraph { .. } => "create_graph",
            Self::UpdateGraph { .. } => "update_graph",
            Self::CreatePhase { .. } => "create_phase",
            Self::UpdatePhase { .. } => "update_phase",
            Self::SetPhaseBudget { .. } => "set_phase_budget",
            Self::ReplaceGraph { .. } => "replace_graph",
            Self::DeletePhase { .. } => "delete_phase",
            Self::GraphBody(..) => "graph_body",
            Self::GraphEditorSettings => "graph_editor_settings",
            // The three of `prompt_settings::REQUEST_NAMES`, in that order (MOD-15 M5 D7).
            Self::PromptSettings(..) => "prompt_settings",
            Self::SetSetting { .. } => "set_setting",
            Self::ClearSetting { .. } => "clear_setting",
            // The two of `templates::REQUEST_NAMES`, in that order (MOD-9 D5).
            Self::Templates(..) => "templates",
            Self::SaveTemplate { .. } => "save_template",
            // The six of `skills::REQUEST_NAMES`, in that order (MOD-9 D81, import plan D97).
            Self::Skills(..) => "skills",
            Self::CreateSkill { .. } => "create_skill",
            Self::EditSkill { .. } => "edit_skill",
            Self::SaveSkillVersion { .. } => "save_skill_version",
            Self::SetSkillBinding { .. } => "set_skill_binding",
            Self::ImportSkills { .. } => "import_skills",
            // The three of `skills::MCP_REQUEST_NAMES`, in that order (MOD-127 M2 T7).
            Self::CreateMcpServer { .. } => "create_mcp_server",
            Self::EditMcpServer { .. } => "edit_mcp_server",
            Self::DeleteMcpServer { .. } => "delete_mcp_server",
            // The three of `skills::COMMAND_REQUEST_NAMES`, in that order (MOD-127 M3 T9).
            Self::CreateCommand { .. } => "create_command",
            Self::EditCommand { .. } => "edit_command",
            Self::DeleteCommand { .. } => "delete_command",
            // The three of `skills::ENV_PRESET_REQUEST_NAMES`, in that order (MOD-127 M3 T9).
            Self::CreateEnvPreset { .. } => "create_env_preset",
            Self::EditEnvPreset { .. } => "edit_env_preset",
            Self::DeleteEnvPreset { .. } => "delete_env_preset",
            // The one of `skills::BUNDLE_REQUEST_NAMES` (MOD-128 M1 T4).
            Self::SetBundleSwitch { .. } => "set_bundle_switch",
            // The four of `connection::REQUEST_NAMES`, in that order (MOD-15 M6 D4).
            Self::ConnectionInfo => "connection_info",
            Self::SetDsn(_) => "set_dsn",
            Self::ClearDsn => "clear_dsn",
            Self::RebuildCache => "rebuild_cache",
            // The eight of `qdrant_settings_info::REQUEST_NAMES`, in that order (MOD-158 D9, R1).
            Self::QdrantInfo => "qdrant_info",
            Self::SetQdrantUrl { .. } => "set_qdrant_url",
            Self::ClearQdrantUrl { .. } => "clear_qdrant_url",
            Self::SetQdrantApiKey(_) => "set_qdrant_api_key",
            Self::ClearQdrantApiKey => "clear_qdrant_api_key",
            Self::AdoptOldQdrantUrl => "adopt_old_qdrant_url",
            Self::DiscardOldQdrantUrl => "discard_old_qdrant_url",
            Self::QdrantOldUrlCheck => "qdrant_old_url_check",
            // The five of `secrets_settings::REQUEST_NAMES`, in that order, then the checks and
            // the scope write (MOD-10 M4).
            Self::SecretsInfo => "secrets_info",
            Self::SetInfisicalUrl(_) => "set_infisical_url",
            Self::ClearInfisicalUrl => "clear_infisical_url",
            Self::SetMachineIdentity(_) => "set_machine_identity",
            Self::ClearMachineIdentity => "clear_machine_identity",
            Self::CheckSecretProvider => "check_secret_provider",
            Self::CheckSecretScope { .. } => "check_secret_scope",
            Self::SetProjectSecretScope { .. } => "set_project_secret_scope",
            Self::SecretsTree(..) => "secrets_tree",
            // The three of `concepts_worker::REQUEST_NAMES`, in that order (MOD-64 D241,
            // MOD-160 D9).
            Self::SearchConcepts { .. } => "search_concepts",
            Self::IndexConcepts { .. } => "index_concepts",
            Self::ProbeQdrant => "probe_qdrant",
            // Blueprint D209: one name per verb, `run_worker::ORCH_NAMES`.
            Self::Orch(request) => request.name(),
            Self::RunStream { .. } => "run_stream",
            Self::Document(_) => "document",
            Self::RunActions(_) => "run_actions",
            // MOD-42 plan D14.
            Self::RelayView { .. } => "relay_view",
            Self::AnswerPermission { .. } => "answer_permission",
            // MOD-70 plan D13.
            Self::FollowUp { .. } => "follow_up",
            // MOD-72 plan D4.
            Self::ToolCalls { .. } => "tool_calls",
            // The thirteen of `requirements::REQUEST_NAMES`, in that order (MOD-39 plan P2,
            // MOD-118 M4 D15).
            Self::Requirements(..) => "requirements",
            Self::RequirementDetail(..) => "requirement_detail",
            Self::ItemRequirements(..) => "item_requirements",
            Self::CreateRequirementArea { .. } => "create_requirement_area",
            Self::MintRequirements { .. } => "mint_requirements",
            Self::AmendRequirement { .. } => "amend_requirement",
            Self::WithdrawRequirement { .. } => "withdraw_requirement",
            Self::CiteRequirement { .. } => "cite_requirement",
            Self::UnciteRequirement { .. } => "uncite_requirement",
            Self::ReconfirmCitation { .. } => "reconfirm_citation",
            Self::RequirementDraftReview { .. } => "requirement_draft_review",
            Self::AcceptRequirementDraft { .. } => "accept_requirement_draft",
            Self::RejectRequirementDraft { .. } => "reject_requirement_draft",
            // The nine of `memory::REQUEST_NAMES`, in that order (MOD-163 D21, MOD-166 M3 D6).
            Self::MemoryEntries { .. } => "memory_entries",
            Self::CreateMemoryEntry { .. } => "create_memory_entry",
            Self::AmendMemoryEntry { .. } => "amend_memory_entry",
            Self::RetireMemoryEntry { .. } => "retire_memory_entry",
            Self::SupersedeMemoryEntry { .. } => "supersede_memory_entry",
            Self::MemoryDetail { .. } => "memory_detail",
            Self::ReconfirmMemoryEntry { .. } => "reconfirm_memory_entry",
            Self::SetMemoryTrusted { .. } => "set_memory_trusted",
            Self::SetMemoryFacts { .. } => "set_memory_facts",
            // The nine of `item_writes::REQUEST_NAMES`, in that order (MOD-13 milestone 2,
            // MOD-112 M5 D12, MOD-154 D8).
            Self::ItemForm { .. } => "item_form",
            Self::MintItem { .. } => "mint_item",
            Self::EditItem { .. } => "edit_item",
            Self::DraftForm { .. } => "draft_form",
            Self::AcceptDraft { .. } => "accept_draft",
            Self::RejectDraft { .. } => "reject_draft",
            Self::StatusRequestForm { .. } => "status_request_form",
            Self::AcceptStatusRequest { .. } => "accept_status_request",
            Self::RejectStatusRequest { .. } => "reject_status_request",
            // The four of `hand_written::REQUEST_NAMES`, in that order (MOD-13 milestone 5 D1).
            Self::NoteForm { .. } => "note_form",
            Self::AddNote { .. } => "add_note",
            Self::DocumentForm { .. } => "document_form",
            Self::WriteDocument { .. } => "write_document",
            // The two of `owner_documents::REQUEST_NAMES`, in that order (MOD-147 M3 D7).
            Self::OwnerDocuments(..) => "owner_documents",
            Self::WriteOwnerDocument { .. } => "write_owner_document",
            // The three of `queue_settings::REQUEST_NAMES`, in that order (MOD-12 M2 D9).
            Self::QueueSettings(..) => "queue_settings",
            Self::SetQueueSetting { .. } => "set_queue_setting",
            Self::ClearQueueSetting { .. } => "clear_queue_setting",
        }
    }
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

/// The answer to exactly one [`StoreRequest`].
#[derive(Debug, Clone)]
pub enum StoreReply {
    /// Answer to [`StoreRequest::Workspaces`], ordered by name.
    Workspaces(Vec<WorkspaceSummary>),
    /// Answer to [`StoreRequest::BoxInfo`]; `None` when no box row is registered.
    BoxInfo(Option<BoxInfo>),
    /// Answer to [`StoreRequest::Waiting`].
    Waiting {
        /// The asked scope: a reply for a scope the shell has since left - another workspace, or
        /// the same one with another project set - is dropped, as `observe_reply` runs before the
        /// freshness gate (MOD-69 review M1, R2).
        scope: Scope,
        /// The list and the two counts.
        view: WaitingView,
    },
    /// Answer to [`StoreRequest::Items`]: the rows, read over the asked scope widened with the
    /// workspace's scope row (MOD-147 M3 D1), and that row, so the Backlog draws the workspace's
    /// own group even while it holds no item (D2). `None` for a workspace with no scope row (or
    /// none mirrored yet) and for the nil startup scope.
    Items {
        /// The rows, the scope row's first.
        items: Vec<ItemSummary>,
        /// The scope row as a group: slug `@<ws>`, the workspace's name, position 0.
        scope_row: Option<ProjectRef>,
    },
    /// Answer to [`StoreRequest::Item`]; boxed because `Item` dwarfs every other variant.
    Item(Box<Option<Item>>),
    /// Answer to [`StoreRequest::Links`].
    Links(LinkGraph),
    /// Answer to [`StoreRequest::Documents`].
    Documents(Vec<DocumentHead>),
    /// Answer to [`StoreRequest::Notes`].
    Notes(Vec<Note>),
    /// Answer to [`StoreRequest::Runs`].
    Runs(Vec<RunSummary>),
    /// Answer to [`StoreRequest::Agents`], ordered by `agent.name`.
    Agents(Vec<AgentSummary>),
    /// Answer to [`StoreRequest::StepEvents`], in `seq` order (MOD-2 D38).
    ///
    /// `events` is `None` when the backend does not hold the step — the mirror's window is the
    /// last N steps (`docs/ANA-9.md` §4.4) — and the view says "this step is not on this box".
    /// `Some(vec![])` is the other answer entirely: the step is here and recorded nothing.
    /// Collapsing the two would make an unsynced step look like an empty conversation, which is
    /// the one reading `R-HIS-1` forbids.
    ///
    /// `step_id` travels with the rows because the addressee may have asked twice: it is how a
    /// tab tells the replay it is showing from the one it asked for next.
    StepEvents {
        /// The step the rows belong to.
        step_id: StepId,
        /// The step's rows, or `None` for "not on this box".
        events: Option<Vec<SessionEvent>>,
    },
    /// MOD-43 M2 P8: a followed step's new rows and whether it is still followed, unsolicited, at
    /// the `(origin, seq)` of the [`StoreRequest::StepEvents`] that opened its replay.
    ///
    /// The store worker follows a step it answered `StepEvents` for from a server (never from
    /// the mirror or the demo store) while its status is `pending` or `running`. A hint that its
    /// run moved, or the two-second backstop poll, re-reads the step from the
    /// first `seq` the replay lacks, and the rows not yet sent come back here. `live: false` is
    /// the last frame: the step rested, its row is gone, or the server was left.
    ///
    /// No request asks for it, so the shell passes it while that `StepEvents` is still the
    /// origin's newest request, as it passes a [`StoreReply::RunStream`] frame; a replay of
    /// another step ignores it.
    StepTail {
        /// The followed step.
        step_id: StepId,
        /// Rows not sent before, in `seq` order; may be empty when only the status moved.
        events: Vec<SessionEvent>,
        /// Whether the step is still followed: `false` on the follow's last frame.
        live: bool,
    },
    /// Answer to [`StoreRequest::PromptPreview`] (MOD-2 D102), from the deferred task's own task.
    ///
    /// Boxed for the reason [`StoreReply::Item`] is: it carries a whole assembled prompt — the
    /// text, its digest, the section rows and the trim record — and would otherwise set the size of
    /// this enum for every other variant.
    ///
    /// A refusal is an answer too: `PromptPreview::outcome` is `Err` when the assembler declined
    /// (`prompt budget too small`, `skills exceed max_skill_tokens`, an unknown placeholder), and
    /// only a **store** failure comes back as [`StoreReply::Failed`].
    PromptPreview(Box<crate::preview::PromptPreview>),
    /// One frame of an adapter install (MOD-20 D18).
    ///
    /// The plan answers a [`StoreRequest::InstallPlan`]; every frame of a confirm answers the
    /// [`StoreRequest::InstallConfirm`] that started it, at that request's own `seq`; the
    /// acknowledgement of a cancel answers the [`StoreRequest::InstallCancel`] at *its* `seq`.
    Install(InstallFrame),
    /// Answer to [`StoreRequest::ToolVersions`]: one row per tool seed key, in seed order.
    ToolVersions(Vec<ToolLatest>),
    /// Answer to [`StoreRequest::BundleReadiness`]: one row per tools-catalogue entry, in key
    /// order (MOD-128 M2 D1).
    BundleReadiness(Vec<EntryStatus>),
    /// One frame of a login (MOD-21 D18).
    ///
    /// The method list answers the [`StoreRequest::AuthStart`] that asked for it; every frame from
    /// the choice onwards answers the [`StoreRequest::AuthChoose`] at *that* request's `seq`; an
    /// [`AuthFrame::Opened`] answers its own [`StoreRequest::AuthOpen`]; and an
    /// [`AuthFrame::Cancelling`] answers the [`StoreRequest::AuthCancel`].
    Auth(AuthFrame),
    /// One frame of a live chat's stream (MOD-2 D27).
    ///
    /// Many of these answer one [`StoreRequest::ChatStart`], all carrying that request's `seq`, so
    /// `App::is_fresh` passes every one of them until the tab starts another chat.
    Chat(ChatFrame),
    /// The chat is open: its handshake finished and its first prompt is on the wire.
    ChatAccepted {
        /// The step every event of this chat is recorded against.
        step_id: StepId,
        /// The agent-side session id, for a later `session/load`.
        session_ref: Option<AgentSessionRef>,
        /// What this transport can do, for the tab's capability banner.
        caps: DriverCaps,
        /// MOD-11 D18: the session carries `htui`'s permission-prompt port, so it announces and
        /// answers permission requests although `caps` — the row's, which the interlock reads —
        /// says it cannot (a CLI session).
        prompts: bool,
    },
    /// Answer to [`StoreRequest::StoreState`].
    StoreState {
        /// `Backend::label()`: `memory`, `connecting`, `online` or `offline · <age>`.
        label: String,
        /// How many migrations are pending; `None` when the question does not apply — a memory
        /// backend, an offline one, or a connected one whose schema is up to date.
        migrations_pending: Option<usize>,
        /// The database's target version when this build is below it (MOD-40 plan D9, PRD D3):
        /// `PgStore::below_target` of an `Online` backend, `None` for every other. The shell
        /// says it once on the status line; the session runs regardless.
        below_target: Option<String>,
    },
    /// Answer to [`StoreRequest::ApplyMigrations`].
    MigrationsApplied {
        /// How many were pending before the run; `0` when there was nothing to do.
        applied: usize,
    },
    /// Answer to [`StoreRequest::Hierarchy`] and to every hierarchy write that applied: the tree
    /// as it is now (D6).
    ///
    /// A whole snapshot rather than the single row a write returned, so the section has one
    /// source of truth and never patches its rows locally. `None` only for a
    /// [`StoreRequest::Hierarchy`] of a workspace that does not exist — the nil startup scope, or
    /// one deleted elsewhere.
    Hierarchy(Option<Box<HierarchySnapshot>>),
    /// A CAS write found the row changed (M1 D3): the tree as it is now, for the editor to
    /// reload against (D7). Never a scope change — the editor is still open.
    HierarchyStale(Box<HierarchySnapshot>),
    /// Answer to [`StoreRequest::SetRepoPath`] (MOD-145 P20): the tree with the path stored, and
    /// the hint a folder whose path holds `.git` gets (`None` otherwise).
    HierarchyPathSet {
        /// The workspace re-read after the write.
        tree: Box<HierarchySnapshot>,
        /// The one line the section shows under the tree, when there is one.
        hint: Option<String>,
    },
    /// MOD-147 D6: answer to [`StoreRequest::CreateProject`]: the tree with the new project linked,
    /// its slug, and the prefixes its kinds share with the workspace's scope row (kind order of
    /// the new project; empty when none). A notice, never a refusal.
    HierarchyJoined {
        /// The workspace re-read after the link.
        tree: Box<HierarchySnapshot>,
        /// The new project's slug.
        project: String,
        /// The new project's prefixes the scope row's kinds also use.
        shared_prefixes: Vec<String>,
    },
    /// Answer to [`StoreRequest::DeleteReach`]; `None` when the target is already gone.
    DeleteReach(Option<Box<DeleteReach>>),
    /// Answer to [`StoreRequest::DeleteWorkspace`] / [`StoreRequest::DeleteProject`]: what was
    /// removed, and what the mirror did about it (D10).
    Deleted {
        /// What was deleted.
        target: DeleteTarget,
        /// The rows it took, per table — the same counts the warning pane showed.
        reach: Box<DeleteReach>,
        /// What the worker did to the mirror afterwards.
        mirror: MirrorAfterDelete,
    },
    /// Answer to [`StoreRequest::InferRepoPaths`]: the tree as it is now and what the pass did,
    /// per repo (plan D116). One reply carries both, so the section never patches a row locally.
    /// No URL travels here: the report names repos and canonical paths only.
    RepoPathsInferred {
        /// The workspace re-read after the writes.
        tree: Box<HierarchySnapshot>,
        /// Per repo, what happened and why.
        report: InferReport,
    },
    /// Answer to [`StoreRequest::ListDir`] (MOD-49 P3): directories and links to directories,
    /// names only, never a link's target (`R-BOX-4`).
    DirListing(DirListing),
    /// The scope's catalogue, freshly read: the answer to [`StoreRequest::Catalogue`] and to every
    /// catalogue write that applied (M4 D2/D7).
    Catalogue(Box<CatalogueSnapshot>),
    /// A catalogue write missed its CAS token (M4 D8, PRD D8): the tree as it is now, for the
    /// editor to reload against. The editor keeps its typed text and retries only on `Enter`.
    CatalogueStale(Box<CatalogueSnapshot>),
    /// A kind is gone and the mirror was rebuilt, or could not be (M4 D12).
    ///
    /// Its own variant rather than [`StoreReply::Deleted`] because `DeleteTarget` is `Workspace`
    /// or `Project` only, and widening it would be a seam change this milestone does not make.
    KindDeleted {
        /// What the worker did to the mirror after the delete.
        mirror: MirrorAfterDelete,
        /// The scope's catalogue without the kind.
        catalogue: Box<CatalogueSnapshot>,
    },
    /// MOD-141 D13: the answer to [`StoreRequest::ReplaceGraph`]. `outcome` is `replace_graph`'s
    /// own: `Applied` with the body as stored, `Stale` with the body as it is now. `catalogue` is the
    /// scope re-read after it, which `Settings > Kinds` keeps drawing from. A refusal is still
    /// `Failed { request: "replace_graph" }`.
    GraphReplaced {
        /// The write's outcome, the body boxed (clippy `large_enum_variant`).
        outcome: CasOutcome<Box<GraphBody>>,
        /// The scope's catalogue after the write, or after the miss; `None` when that re-read
        /// failed, so a write that landed is never answered `Failed` (MOD-141 R1 L1). The
        /// receiver keeps the tree it has and reads the catalogue again.
        catalogue: Option<Box<CatalogueSnapshot>>,
    },
    /// MOD-141 D13: the answer to [`StoreRequest::GraphBody`]; `None` when no graph has the id.
    GraphBody(Option<Box<GraphBody>>),
    /// MOD-141 M2 D6: the answer to [`StoreRequest::GraphEditorSettings`].
    GraphEditorSettings(Box<EditorSettings>),
    /// The scope's prompt settings, freshly read: the answer to [`StoreRequest::PromptSettings`]
    /// and to every settings write that applied (M5 D3/D7).
    PromptSettings(Box<SettingsSnapshot>),
    /// A settings write missed its CAS token (M5 D14, PRD D8): the rungs as they are now, for the
    /// editor to reload against. The editor keeps its typed text and retries only on `Enter`.
    PromptSettingsStale(Box<SettingsSnapshot>),
    /// The scope's prompt templates, freshly read: the answer to [`StoreRequest::Templates`] (MOD-9
    /// D5). A read answer only: a save that applied answers [`StoreReply::TemplateSaved`]
    /// (MOD-59).
    Templates(Box<TemplatesSnapshot>),
    /// A template save missed its CAS token (PRD D5): the templates as they are now, for the editor
    /// to reload against. The editor keeps its typed text and retries only by hand.
    TemplatesStale(Box<TemplatesSnapshot>),
    /// The answer to a [`StoreRequest::SaveTemplate`] that applied (MOD-59 D1): the templates
    /// re-read after it and the row the store appended. Self-naming: the Templates view lands its
    /// save on this variant alone, and a plain [`StoreReply::Templates`] never closes its editor or
    /// moves its token.
    TemplateSaved {
        /// The templates as they are now; or, when only the re-read failed, its `StoreError`
        /// rendered through `Display`. The version was appended either way (D5).
        snapshot: Result<Box<TemplatesSnapshot>, String>,
        /// The template's project, as stored.
        project: ProjectId,
        /// The template's name, as stored.
        name: String,
        /// The version the save appended.
        version: i32,
    },
    /// The Skills view's snapshot, freshly read: the answer to [`StoreRequest::Skills`] (MOD-9
    /// D81). A read answer only: a skill write that applied answers [`StoreReply::SkillWritten`]
    /// (MOD-59).
    Skills(Box<SkillsSnapshot>),
    /// A skill write missed its token, or its skill, project or phase is gone (D81, D97): the
    /// snapshot as it is now and which write it answers. The draft keeps its text and retries only
    /// by hand.
    SkillsStale {
        /// The snapshot as it is now.
        snapshot: Box<SkillsSnapshot>,
        /// Which write went stale.
        what: StaleWhat,
    },
    /// A [`StoreRequest::SetSkillBinding`] the store refused (MOD-127 M3 R2, L3): `Failed`, with
    /// the kind of row the key attaches. Every toolbox view's attach shares the request's name,
    /// so only the view of `kind` takes it.
    BindingFailed {
        /// The kind of the key's target.
        kind: BindingKind,
        /// The `StoreError`, rendered through `Display`.
        message: String,
    },
    /// The answer to every skill write that applied (MOD-59 D1): the snapshot re-read after it,
    /// and what the write did. Self-naming: the Skills view lands a write on this variant alone,
    /// and a plain [`StoreReply::Skills`] never closes its editor, form or question.
    SkillWritten {
        /// The snapshot as it is now; or, when only the re-read failed, its `StoreError` rendered
        /// through `Display`. The write landed either way (D5).
        snapshot: Result<Box<SkillsSnapshot>, String>,
        /// What the write did.
        outcome: SkillWrite,
    },
    /// The answer to every MCP server write that applied (MOD-127 M2 T7): the snapshot re-read
    /// after it, and what the write did, as [`StoreReply::SkillWritten`] is for a skill. A stale
    /// write answers [`StoreReply::SkillsStale`] with [`StaleWhat::McpServer`].
    McpServerWritten {
        /// The snapshot as it is now; or, when only the re-read failed, its `StoreError` rendered
        /// through `Display`. The write landed either way.
        snapshot: Result<Box<SkillsSnapshot>, String>,
        /// What the write did.
        outcome: McpServerWrite,
    },
    /// The answer to every command write that applied (MOD-127 M3 T9), as
    /// [`StoreReply::McpServerWritten`] is for a server. A stale write answers
    /// [`StoreReply::SkillsStale`] with [`StaleWhat::Command`].
    CommandWritten {
        /// The snapshot as it is now; or, when only the re-read failed, its `StoreError` rendered
        /// through `Display`. The write landed either way.
        snapshot: Result<Box<SkillsSnapshot>, String>,
        /// What the write did.
        outcome: CommandWrite,
    },
    /// The answer to every env preset write that applied (MOD-127 M3 T9), as
    /// [`StoreReply::McpServerWritten`] is for a server. A stale write answers
    /// [`StoreReply::SkillsStale`] with [`StaleWhat::EnvPreset`].
    EnvPresetWritten {
        /// The snapshot as it is now; or, when only the re-read failed, its `StoreError` rendered
        /// through `Display`. The write landed either way.
        snapshot: Result<Box<SkillsSnapshot>, String>,
        /// What the write did.
        outcome: EnvPresetWrite,
    },
    /// [`StoreRequest::SetBundleSwitch`] applied (MOD-128 M1 plan D11): the project's switches
    /// re-read after it, by entry, then part with the entry's own first.
    BundleSwitched {
        /// Which project.
        project: ProjectId,
        /// Its switches as they are now; or, when only the re-read failed, its `StoreError`
        /// rendered through `Display` (MOD-128 M1 R1c). The switch landed either way.
        switches: Result<Vec<htui_core::model::BundleSwitch>, String>,
    },
    /// The library after an import, and what happened to every file it touched
    /// ([`StoreRequest::ImportSkills`], MOD-9 import plan D97). One variant and not two: a file
    /// that lost its token is a row of `report` while the rest of the batch lands, so there is no
    /// `SkillsStale` shape to answer.
    SkillImports(Box<SkillImports>),
    /// `ConnectionInfo`, and every connection writer's success (D4): the section re-renders from
    /// it and never patches a field of its own into what it already had.
    Connection(ConnectionSnapshot),
    /// The answer to every Settings > Qdrant request that read or wrote (MOD-158 D9).
    Qdrant(crate::qdrant_settings_info::QdrantSnapshot),
    /// A URL compare-and-set (or the adopt's insert) found the row changed: the snapshot now, so
    /// the section takes the new token from it (MOD-158 D9, blueprint R-3, R-4).
    QdrantStale(Box<crate::qdrant_settings_info::QdrantSnapshot>),
    /// The answer to [`StoreRequest::QdrantOldUrlCheck`]: whether this box's keyring holds the
    /// retired Qdrant URL (MOD-158 R1, C-M2).
    QdrantOldUrl(bool),
    /// The answer to [`StoreRequest::ProbeQdrant`] (MOD-160 D9): what a model-free look at this
    /// process's Qdrant says. `None` when nothing was probed: offline, no concepts runtime (the
    /// harness), or `--demo`. Carries no key: each sentence is a settings or a probe sentence.
    QdrantProbe(Option<concepts_worker::QdrantCheck>),
    /// Answer to [`StoreRequest::SearchConcepts`] and [`StoreRequest::IndexConcepts`] (MOD-64 D232):
    /// the outcome carries its own error, so a Qdrant failure stays in the search overlay and never
    /// reaches the status line the way a [`StoreReply::Failed`] does.
    Concepts(Box<ConceptsReply>),
    /// Answer to [`StoreRequest::Orch`], once, at its `seq`.
    Orch(crate::run_worker::OrchReply),
    /// One frame of a [`StoreRequest::RunStream`] subscription, at the subscribing `seq`.
    RunStream(crate::run_worker::RunFrame),
    /// Answer to [`StoreRequest::Document`]; `None` when no row has that id.
    Document(Box<Option<Document>>),
    /// Answer to [`StoreRequest::RunActions`].
    RunActions(Box<crate::run_worker::ItemActions>),
    /// Answer to [`StoreRequest::RelayView`] for `item` (MOD-42 blueprint B-13).
    RelayView {
        /// The item asked about.
        item: ItemId,
        /// What it holds.
        view: Box<RelayView>,
        /// MOD-43 M3 P9: the item's liveness evidence, read after `view` so every `created_at`
        /// the view holds is before its `at`; [`LiveView::Offline`] with no writer. A reply field
        /// rather than one of `RelayView` (the engine's read too) or `RunSummary` (read offline),
        /// so the pane's refresh stays one request and pairs the permissions with the evidence.
        live: LiveView,
    },
    /// Answer to [`StoreRequest::ToolCalls`] for `item`, in `ToolCallCount::sort_canonical` order.
    ToolCalls {
        /// The item asked about.
        item: ItemId,
        /// One row per `(step, tool_kind)` with at least one call.
        counts: Vec<ToolCallCount>,
    },
    /// [`StoreRequest::AnswerPermission`] won its compare-and-set; a refusal is
    /// [`StoreReply::Failed`] with the refusal's sentence (MOD-42 blueprint B-13).
    PermissionAnswered {
        /// The answered request.
        permission: PermissionId,
    },
    /// [`StoreRequest::FollowUp`] queued its row; a refusal is [`StoreReply::Failed`] with the
    /// refusal's sentence (MOD-70 D13).
    FollowUpQueued {
        /// The step it was queued for.
        step: StepId,
    },
    /// What one box probe did (MOD-7 D13): one per box probe, at the requester's address or
    /// [`UNSOLICITED`].
    BoxProbed(crate::agent_worker::BoxProbeReport),
    /// What one target probe did (MOD-44 M3, P39): the one answer to
    /// [`StoreRequest::ProbeTarget`] once its task was spawned, failures included.
    TargetProbed(Box<crate::agent_worker::TargetProbeReport>),
    /// This user's boxes, freshly read: the answer to [`StoreRequest::Boxes`] and to every box
    /// or probe spec write that applied (MOD-7 milestone 2, D46; MOD-51 D4).
    Boxes(Box<BoxesSnapshot>),
    /// A box edit or a probe spec write missed its token, or its row is gone (D46, D48; MOD-51
    /// D4): the boxes as they are now, for the editor to reload against. The editor keeps its
    /// typed text and retries only on save.
    BoxesStale(Box<BoxesSnapshot>),
    /// The answer to [`StoreRequest::RunOnChoices`] (MOD-43 M1 P11): the machines a run of `item`
    /// can be sent to, and which of them is this box.
    RunOnChoices {
        /// The item asked about.
        item: ItemId,
        /// This process's box, from `Backend::box_info`; `None` before registration.
        this_box: Option<BoxId>,
        /// What `WriteStore::box_choices` answered.
        choices: Box<BoxChoices>,
    },
    /// The answer to every agent registry write (MOD-23 D240) and to `SetToolPaths` (MOD-66 D7):
    /// the registry re-read after the write, and what the write did. Self-naming (MOD-59): the
    /// Settings section lands a write on this variant alone, and a plain [`StoreReply::Agents`]
    /// never closes its form or moves its token.
    AgentWritten {
        /// The registry as it is now, ordered by name, whatever the outcome.
        agents: Vec<AgentSummary>,
        /// What the write did.
        outcome: AgentWrite,
    },
    /// The persona registry by name: the answer to [`StoreRequest::Personas`] (MOD-26 M2 D21). A
    /// read answer only: it never closes an editor or moves its token.
    Personas(Vec<Persona>),
    /// The answer to every persona write (D21; self-naming, MOD-59): the registry re-read after
    /// the write, and what the write did.
    PersonaWritten {
        /// The registry as it is now, by name, whatever the outcome.
        personas: Vec<Persona>,
        /// What the write did.
        outcome: PersonaWrite,
    },
    /// The component kinds by type, name and slug, and the catalogue state (`None` before any
    /// apply): the answer to [`StoreRequest::ComponentKinds`] and to
    /// [`StoreRequest::SetComponentCatalogueUrl`] (MOD-117 M1 D13). A read answer: it never
    /// closes the form or moves its token.
    ComponentKinds {
        /// Every kind, in the store's order.
        kinds: Vec<ComponentKind>,
        /// The catalogue state.
        state: Option<ComponentCatalogueState>,
    },
    /// A kind add or edit applied (D11): the row as the store's clock left it.
    ComponentKindSaved(Box<ComponentKind>),
    /// An edit missed its token (D11): nothing was written; the row as it is now.
    ComponentKindStale(Box<ComponentKind>),
    /// A person's kind is gone (D11).
    ComponentKindDeleted(ComponentKindId),
    /// An update ran (D9, D12): the file it used, the merge, and the tag reads that failed.
    ComponentCatalogueUpdated(Box<CatalogueUpdateReport>),
    /// A workspace's components, this box's folder for it and what the read did to its
    /// `.htui/` files: the answer to [`StoreRequest::WorkspaceComponents`] (MOD-117 M2 D12).
    WorkspaceComponents(Box<ComponentsRead>),
    /// The ports [`StoreRequest::ProposeComponentPorts`] offers (D10); `probed` is false when
    /// the workspace's folder is not on this box, so only the stored ports were skipped.
    ComponentPortsProposed {
        /// The wanted ports, moved together.
        ports: Vec<ComponentPort>,
        /// Whether the ports bound on this box were skipped too.
        probed: bool,
    },
    /// A component write applied (D12): the workspace's components re-read, the files outcome,
    /// and the added row's id for an add.
    ComponentsChanged(Box<ComponentsChange>),
    /// A workspace's instance states and orphans: the answer to
    /// [`StoreRequest::ComponentStatus`] (MOD-117 M3 D13).
    ComponentStatus(Box<crate::component_host::StatusRead>),
    /// A start or stop done, or found needless: the answer to [`StoreRequest::StartComponent`]
    /// and [`StoreRequest::StopComponent`] (D11).
    ComponentToggled(Box<crate::component_host::Toggled>),
    /// What a retire removed: the answer to [`StoreRequest::RetireComponents`] (D12).
    ComponentsRetired(Box<crate::component_host::RetireReport>),
    /// What a secrets sync wrote: the answer to [`StoreRequest::SyncComponentSecrets`] (D7).
    ComponentSecretsSynced(Box<crate::component_host::SecretsSyncReport>),
    /// The project type registry in slug order: the answer to [`StoreRequest::ProjectTypes`]
    /// (MOD-146 D8). Read-only; nothing writes a type yet.
    ProjectTypes(Vec<ProjectType>),
    /// The answer to [`StoreRequest::WorkspaceRunCounts`] (MOD-116 M1 D6): one row per
    /// workspace, zeros included, in workspace-id order.
    WorkspaceRunCounts(Vec<WorkspaceRunCounts>),
    /// The answer to [`StoreRequest::WorkspaceOverview`] (MOD-116 M1 D7): the asked workspace
    /// and its overview, `None` when the workspace does not exist.
    WorkspaceOverview {
        /// The workspace asked about.
        workspace: WorkspaceId,
        /// Its overview; `None` for an unknown workspace.
        overview: Option<Box<WorkspaceOverview>>,
    },
    /// The answer to [`StoreRequest::StopWorkspaces`] (MOD-116 M2 D4): what each target's write
    /// did, in target order.
    StopsWritten {
        /// The mode asked for.
        mode: StopMode,
        /// Each target workspace and what its write did.
        outcomes: Vec<(WorkspaceId, StopWrite)>,
        /// MOD-116 M3 T2 (M2 R1 carried): the [`StoreError::Unreachable`] that ended the batch,
        /// so `lost_the_store` drops the backend onto the mirror as it would for an `Err`.
        lost: Option<StoreError>,
    },
    /// The answer to [`StoreRequest::ResumeWorkspace`] (MOD-116 M2 D4).
    ResumeWritten {
        /// The workspace asked about.
        workspace: WorkspaceId,
        /// What the write did.
        outcome: ResumeWrite,
    },
    /// The answer to [`StoreRequest::NewWorkspace`] (MOD-116 M3 D4).
    WorkspaceCreated {
        /// The new workspace, with no project.
        workspace: WorkspaceSummary,
        /// Its folder on this box, canonical.
        folder: String,
        /// Whether the request made the folder.
        made: bool,
    },
    /// The answer to [`StoreRequest::EditWorkspace`] (MOD-116 M3 D5).
    WorkspaceEdited {
        /// The workspace asked about.
        workspace: WorkspaceId,
        /// Applied, or stale with the row as it is now.
        outcome: EditOutcome,
    },
    /// The answer to [`StoreRequest::NewProject`] (MOD-116 M3 D6).
    ProjectCreated {
        /// The workspace the project joined.
        workspace: WorkspaceId,
        /// The project as the switcher lists it.
        project: ProjectRef,
        /// Its primary repo's checkout on this box, canonical.
        repo_path: String,
    },
    /// The answer to [`StoreRequest::TargetChoices`] (MOD-116 M3 D9).
    TargetChoices {
        /// The workspace asked about.
        workspace: WorkspaceId,
        /// What its default target may be.
        choices: Box<TargetChoices>,
    },
    /// The answer to [`StoreRequest::SetWorkspaceTarget`] (MOD-116 M3 D9).
    WorkspaceTargetSet {
        /// The workspace asked about.
        workspace: WorkspaceId,
        /// Applied, or stale (nothing written).
        outcome: TargetWrite,
    },
    /// MOD-116 M3 D13: a refusal of one of `workspace_setup::REQUEST_NAMES` the person can act on
    /// (a path, a slug, a taken destination, git's own line), in a sentence with no "constraint
    /// violated" prefix. Nothing was written, or what was written was undone.
    SetupRefused {
        /// [`StoreRequest::name`] of the refused request.
        request: &'static str,
        /// The sentence.
        reason: String,
    },
    /// The targets, freshly read (MOD-44 M3, P37): the answer to [`StoreRequest::Targets`] and to
    /// every target write that applied.
    Targets(Box<TargetsSnapshot>),
    /// A retire missed its token or its target is gone (MOD-44 M3, P41): the targets as they are
    /// now, for the question to close against.
    TargetsStale(Box<TargetsSnapshot>),
    /// The answer to [`StoreRequest::WorkerLogs`] (MOD-122 M2 D10): rows oldest first, empty
    /// offline.
    WorkerLogs(Vec<WorkerLogLine>),
    /// The answer to [`StoreRequest::Activity`] (MOD-122 M3 plan D8): one page of the feed (never
    /// offline: the read is refused there), and the workspaces [`StoreRequest::Workspaces`]
    /// answers, for the panel's `@slug` and its filter.
    Activity {
        /// The events past the cursor and the pinned set.
        page: ActivityPage,
        /// The workspaces, ordered by name.
        workspaces: Vec<WorkspaceSummary>,
    },
    /// The answer to [`StoreRequest::SweepRetention`]: the worker log rows and activity events
    /// removed, 0 offline.
    RetentionSwept(u64),
    /// Answer to [`StoreRequest::QueueState`].
    Queue(QueueView),
    /// Answer to the five queue writes: what was done, and the queue after it.
    QueueWritten {
        /// The write.
        write: QueueWrite,
        /// The queue after it.
        view: QueueView,
    },
    /// Answer to [`StoreRequest::QueueOverview`] (MOD-12 M3 D7). Boxed, as
    /// [`StoreReply::QueueSettings`] is: the rows can be long.
    QueueOverview(Box<QueueOverview>),
    /// The registry after an import, and what happened to every file (D20). Boxed: the report
    /// can be long.
    PersonaImports(Box<PersonaImports>),
    /// The scope's requirements, freshly read: the answer to [`StoreRequest::Requirements`] (MOD-39
    /// plan P3). A read answer only: a tab write that applied answers
    /// [`StoreReply::RequirementWritten`] (MOD-59).
    Requirements(Box<RequirementsSnapshot>),
    /// An amend or withdraw missed its version (plan P3): the snapshot as it is now. The form keeps
    /// its text and retries only by hand.
    RequirementsStale(Box<RequirementsSnapshot>),
    /// The answer to every tab write that applied (MOD-59 D1): the scope re-read after it, and
    /// what the write did. Self-naming: the requirements sub-tab lands a write on this variant
    /// alone, and a plain [`StoreReply::Requirements`] never closes its form.
    RequirementWritten {
        /// The requirements as they are now; or, when only the re-read failed, its `StoreError`
        /// rendered through `Display`. The write landed either way (D5).
        snapshot: Result<Box<RequirementsSnapshot>, String>,
        /// What the write did.
        outcome: RequirementWrite,
    },
    /// Answer to [`StoreRequest::RequirementDraftReview`] (MOD-118 M4 D15): the draft with what
    /// its review shows.
    RequirementDraftReview(Box<RequirementDraftReview>),
    /// Answer to [`StoreRequest::AcceptRequirementDraft`] and [`StoreRequest::RejectRequirementDraft`]
    /// (MOD-118 M4 D15): the decision landed. Self-naming, as [`StoreReply::RequirementWritten`]
    /// is: the sub-tab lands it on this variant alone.
    RequirementDraftDecided {
        /// The draft decided.
        draft: DraftRef,
        /// The keys the accept minted or revised, in order; `None` for a rejection.
        accepted: Option<Vec<String>>,
        /// The scope re-read after the decision; `None` when only the re-read failed (the
        /// decision landed either way).
        snapshot: Option<Box<RequirementsSnapshot>>,
    },
    /// Answer to [`StoreRequest::RequirementDetail`].
    RequirementDetail(Box<RequirementDetail>),
    /// Answer to [`StoreRequest::ItemRequirements`] and to every citation write that applied.
    ItemCitations(Box<ItemCitations>),
    /// Answer to [`StoreRequest::MemoryEntries`] (MOD-163 D21).
    Memory {
        /// The project read; a pane open on another project ignores this.
        project: ProjectId,
        /// The entries in `(updated_at DESC, id)` order; `None` when the backend holds no memory
        /// (offline: the table is not mirrored).
        entries: Option<Vec<MemoryEntry>>,
    },
    /// A memory write landed (D21): what it did, and the project's entries re-read. A failed
    /// re-read still answers this, carrying the failure: the write has landed.
    MemoryWritten {
        /// The project written.
        project: ProjectId,
        /// What the write did.
        written: MemoryWrite,
        /// The entries as they are now, or the re-read's `StoreError` through `Display`.
        entries: Result<Vec<MemoryEntry>, String>,
    },
    /// An amend, retire or supersede missed its version: nothing was written; the row as it is
    /// now and the re-read list.
    MemoryStale {
        /// The project.
        project: ProjectId,
        /// The entry as it is now (a closed one is not in a live list).
        head: Box<MemoryEntry>,
        /// The entries as they are now.
        entries: Vec<MemoryEntry>,
    },
    /// A create or amend met a live entry with the same folded subject (M1 D4): typed by
    /// re-reading, never by parsing the refusal.
    MemorySubjectTaken {
        /// The project.
        project: ProjectId,
        /// The live entry that holds the subject.
        existing: Box<MemoryEntry>,
    },
    /// Answer to [`StoreRequest::MemoryDetail`] (MOD-166 M3 D6).
    MemoryDetail {
        /// The entry's project; a pane open on another project ignores this.
        project: ProjectId,
        /// The entry read; a view open on another entry ignores this.
        id: MemoryEntryId,
        /// The revisions, showings, repo names and item key.
        detail: Box<MemoryDetail>,
    },
    /// Answer to [`StoreRequest::ItemForm`]; boxed, it carries a whole `Item`.
    ItemForm(Box<ItemFormContext>),
    /// An item write that applied (self-naming, MOD-59): the tab lands a write on this alone.
    ItemWritten {
        /// The item written.
        item: ItemId,
        /// What the write did.
        outcome: ItemWrite,
    },
    /// An edit that missed its version: nothing was written; both sides and the fresh catalogue
    /// (milestone 3 D7).
    ItemDiverged(Box<ItemDivergence>),
    /// Answer to [`StoreRequest::DraftForm`] (MOD-112 M5 D12): the pending draft and its target
    /// project's catalogue, read as [`StoreReply::ItemForm`]'s. Boxed: a whole draft and a
    /// catalogue.
    DraftForm {
        /// The draft, pending when read. Its `Debug` prints lengths, never the text (review R1
        /// L3).
        draft: Box<Draft>,
        /// The target project's catalogue, with no item.
        context: Box<ItemFormContext>,
        /// The target project's slug, which the form's title and picker name even when the
        /// scope lacks the project (review R1 L4b); `?` when the project row is gone.
        target: String,
    },
    /// A reject that applied (self-naming, MOD-112 M5 D12): the form closes on this alone.
    DraftRejected {
        /// The rejected draft.
        draft: DraftRef,
    },
    /// Answer to [`StoreRequest::StatusRequestForm`] (MOD-154 D8): the pending status request, its
    /// item's key and current status, and the proposing step's label.
    StatusRequestForm {
        /// The pending status request (`Debug` prints lengths, never `reason`). Boxed so
        /// `StoreReply` stays below clippy's enum-size threshold.
        request: Box<StatusRequest>,
        /// The item's key, e.g. `FEAT-1`.
        item_key: String,
        /// The item's current status when read.
        item_status: Status,
        /// Formatted label of `request.step_id` when found in the item's runs.
        step_label: Option<String>,
    },
    /// Answer to [`StoreRequest::AcceptStatusRequest`] (MOD-154 D8).
    StatusRequestAccepted {
        /// The accepted status request.
        id: StatusRequestId,
        /// The item whose status moved (or stayed at `status`).
        item: ItemId,
        /// The item's key.
        item_key: String,
        /// The accepted target status.
        status: Status,
        /// Whether the item's status actually changed.
        moved: bool,
    },
    /// Answer to [`StoreRequest::RejectStatusRequest`] (MOD-154 D8).
    StatusRequestRejected {
        /// The rejected status request.
        id: StatusRequestId,
        /// The item's key.
        item_key: String,
    },
    /// Answer to [`StoreRequest::NoteForm`]: the item exists and the store takes a write.
    NoteForm {
        /// The item.
        item: ItemId,
    },
    /// A note that landed (self-naming, MOD-59): the Notes pane closes its area on this alone.
    NoteAdded {
        /// The item the note landed on.
        item: ItemId,
    },
    /// Answer to [`StoreRequest::DocumentForm`]; boxed, it carries a whole `Document`.
    DocumentForm(Box<DocumentFormContext>),
    /// A document that landed (self-naming): `version` is the one the store allocated (D5).
    DocumentWritten {
        /// The item the document landed on.
        item: ItemId,
        /// The kind as stored (trimmed).
        kind: String,
        /// The version the store allocated.
        version: i32,
    },
    /// Answer to [`StoreRequest::OwnerDocuments`] (MOD-147 M3 D7): every version, `(kind bytes,
    /// version)` ordered.
    OwnerDocuments {
        /// The owner as asked.
        owner: DocumentOwner,
        /// Its documents, bodies included.
        documents: Vec<OwnerDocument>,
        /// Whether a write would be taken now (review M2): `false` offline, where the pane
        /// refuses `n` and `v` before `$EDITOR` opens.
        writable: bool,
    },
    /// An owner document that landed (self-naming): `version` is the one the store allocated.
    OwnerDocumentWritten {
        /// The owner as asked.
        owner: DocumentOwner,
        /// The kind as stored (trimmed).
        kind: String,
        /// The version the store allocated.
        version: i32,
    },
    /// Answer to [`StoreRequest::SecretsInfo`] (D2): fresh keyring rows, never a write's answer.
    Secrets(SecretsSnapshot),
    /// A keyring write that landed, and the keyring as it is now (D2, R1 M-1). Self-naming: the
    /// Secrets section lands its write in flight on this alone, never on a read's [`Self::Secrets`]
    /// that the loop served before the write.
    SecretsWritten {
        /// The write's [`StoreRequest::name`].
        request: &'static str,
        /// The keyring-write generation this write made (R1 L-1): a provider built at a lower
        /// one is rebuilt on the next `provider()` (blueprint A-4).
        generation: u64,
        /// Whether the write mark was stored after the write (MOD-90 D3, R1 M-1). `false` is not a
        /// failure: the write landed and this process rebuilds its provider, but another process
        /// (`htui worker`) misses a write that left the values unchanged until it restarts, and
        /// the Secrets section says so.
        mark_stored: bool,
        /// The keyring rows read after the write.
        snapshot: SecretsSnapshot,
    },
    /// Answer to [`StoreRequest::SecretsTree`]: [`Self::Hierarchy`]'s tree under the Secrets
    /// section's own name (R1 L-3). `None` for a workspace that does not exist. The Hierarchy
    /// section only adopts it.
    SecretsTree(Option<Box<HierarchySnapshot>>),
    /// One check's answer, from the agent runtime's task (D5, D8).
    SecretCheck(SecretCheck),
    /// Answer to [`StoreRequest::SetProjectSecretScope`] (D6, blueprint A-1): the workspace
    /// re-read after the write and whether it applied. Self-naming: the Secrets section lands its
    /// write on this alone; the Hierarchy section only adopts `tree`.
    SecretScopeWritten {
        /// The project written.
        project: ProjectId,
        /// The tree of the workspace the project was found in, read after the write.
        tree: Box<HierarchySnapshot>,
        /// Applied, or the token was spent.
        outcome: ScopeWrite,
    },
    /// The scope's queue settings, freshly read: the answer to [`StoreRequest::QueueSettings`] and
    /// to every queue-setting write that applied (MOD-12 M2 D8).
    QueueSettings(Box<QueueSettingsSnapshot>),
    /// A queue-setting write missed its token: the settings as they are now, for the editor to
    /// reload against; it keeps its text and retries only on `Enter` (PRD D8's rule).
    QueueSettingsStale(Box<QueueSettingsSnapshot>),
    /// The store failed. `request` is [`StoreRequest::name`].
    Failed {
        /// Which request failed.
        request: &'static str,
        /// The `StoreError`, rendered through `Display`.
        message: String,
    },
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

/// MOD-12 D9: what one queue write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueWrite {
    /// `item` is queued.
    Queued {
        /// The item.
        item: ItemId,
    },
    /// `item` left the queue; `was_queued` is `false` when it was not in it.
    Dequeued {
        /// The item.
        item: ItemId,
        /// Whether it was in a queue at all.
        was_queued: bool,
    },
    /// A batch is open; `already` when one was.
    Resumed {
        /// Whether a batch was open before this write.
        already: bool,
    },
    /// The batch closed `paused` with `live` of its runs `running`; `already` when none was
    /// open. The close cancelled the batch's runs still `queued` (review H2), so none is counted.
    Paused {
        /// The closed batch's runs still `running`.
        live: usize,
        /// Whether no batch was open, so nothing closed.
        already: bool,
    },
    /// MOD-12 M3 D3: a move; `moved` is `false` when the entry was already at that end or not in
    /// this box's queue, and nothing was written.
    Moved {
        /// Whether the order changed.
        moved: bool,
    },
    /// MOD-12 M3 review R1 M1: a pause or resume sent over a state the queue has left (its
    /// `expect` batch is not the open one, or a batch opened since a paused view); nothing was
    /// written. The reply's view is the queue as it is now, so the sender redraws it.
    Stale {
        /// The refused request was a `PauseQueue` (`false`: a `ResumeQueue`).
        pause: bool,
    },
}

/// What one self-naming write did, before the re-read that answers it (MOD-59 review L3): the
/// skills, templates and requirements writers each hand their `answer` one of these. Only
/// [`WriteOutcome::answer`] turns it into a reply, so the three keep one rule: an applied write
/// answers its self-naming reply whatever the re-read came to (D5), and a stale one answers its
/// stale reply, whose failed re-read stays an error (D3).
///
/// Not [`htui_core::store::CasOutcome`]: its `Stale` carries the row as it is now, of the applied
/// row's own type, where a stale write here carries only which write missed and the re-read is
/// the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome<T, S = ()> {
    /// The write applied: what the store says it wrote.
    Applied(T),
    /// The write missed its token, or its row is gone: which write, when the reply says.
    Stale(S),
}

impl<T, S> WriteOutcome<T, S> {
    /// The reply, given the re-read after the write: `written` for an applied write, handed the
    /// re-read whatever it came to; `stale` for a stale one, handed the snapshot, or the re-read's
    /// error in its place.
    ///
    /// # Errors
    /// The re-read's, after a stale write only.
    pub fn answer<R>(
        self,
        reread: StoreResult<R>,
        written: impl FnOnce(StoreResult<R>, T) -> StoreReply,
        stale: impl FnOnce(R, S) -> StoreReply,
    ) -> StoreResult<StoreReply> {
        match self {
            Self::Applied(outcome) => Ok(written(reread, outcome)),
            Self::Stale(what) => Ok(stale(reread?, what)),
        }
    }
}

/// One frame of a chat stream.
#[derive(Debug, Clone)]
pub enum ChatFrame {
    /// A recorded, **scrubbed** event: the copy the recorder made on its way to the store, never
    /// the transport's own (`R-SEC-3` — the screen may not be less masked than the row).
    ///
    /// The three kinds `htui` authors itself — `prompt`, `follow_up`, `permission_answer` — arrive
    /// here shaped as `other` events with those names. The recorder wrote the real row first; this
    /// is only the copy the tab renders.
    Event(Box<DriverEnvelope>),
    /// The session ended; `stop_reason` is `cancelled` when a turn was cut.
    Ended {
        /// Why the last turn ended.
        stop_reason: StopReason,
    },
    /// The session died. The run is closed `failed`.
    Failed {
        /// What went wrong, rendered.
        message: String,
    },
}

/// One frame of an adapter install (MOD-20 D18).
///
/// Deliberately the [`ChatFrame`] shape: a pre-flight, a progress stream and a terminal frame are
/// one request answered many times, and the section renders whichever it last received. Every
/// terminal frame — [`Done`](Self::Done), [`Cancelled`](Self::Cancelled),
/// [`Failed`](Self::Failed) — clears the section's in-flight state, so a stream that ends is a
/// pane that closes whatever the outcome was.
#[derive(Debug, Clone)]
pub enum InstallFrame {
    /// The pre-flight's answer: what this box would fetch, and what the consent pane renders.
    ///
    /// Boxed for the reason [`StoreReply::Item`] is: the plan carries every coordinate of an
    /// install and would otherwise set the size of this enum for every other variant.
    Plan(Box<htui_agent::InstallPlan>),
    /// Where the install has got to. At most one per
    /// [`PROGRESS_EVERY`](htui_agent::install::PROGRESS_EVERY), which is `event_loop`'s own tick:
    /// a faster stream would only queue frames nobody ever sees.
    Progress {
        /// Which step is running.
        phase: htui_agent::InstallPhase,
        /// How far into it.
        done: u64,
        /// The denominator, when the archive declared one.
        total: Option<u64>,
    },
    /// The pipeline finished and the probe has spoken. **The row was already written** when this
    /// arrives, so the [`StoreRequest::Agents`] the section issues on it reads the new one.
    Done(Box<htui_agent::InstallOutcome>),
    /// A [`StoreRequest::InstallCancel`] was accepted. Not the end of the stream: the install's
    /// own frames end it with [`Cancelled`](Self::Cancelled).
    Cancelling,
    /// The install stopped because it was asked to, leaving nothing the row's glob resolves.
    Cancelled,
    /// The install stopped for a reason the user may be able to act on.
    ///
    /// `manual` is `Some` exactly when the failure was the network, because that is the failure
    /// the user can route around by hand (MOD-20 D20); every other failure is a sentence on the
    /// status line.
    Failed {
        /// What went wrong, rendered.
        message: String,
        /// The by-hand steps, derived from the row and the registry helper.
        manual: Option<Box<htui_agent::ManualSteps>>,
    },
    /// A tool pre-flight's answer (MOD-179 D11): what this box would run or fetch for one tool.
    /// Boxed for [`Plan`](Self::Plan)'s reason.
    ToolPlan(Box<htui_agent::ToolPlan>),
    /// A tool install finished and the box probe has spoken. **The probe was already recorded**
    /// when this arrives (MOD-179 D4), so a box read issued on it lists the box as it is now.
    ToolDone(Box<htui_agent::ToolOutcome>),
    /// A target pre-flight's answer (MOD-131 M4 P58): what this box would fetch and where on the
    /// target it would land. Boxed for [`Plan`](Self::Plan)'s reason.
    TargetPlan(Box<htui_agent::install::target::TargetInstallPlan>),
    /// A target install finished and the target's re-probe has spoken (P59). **The re-probe was
    /// already recorded** when this arrives, so a targets read issued on it shows the new row.
    TargetDone(Box<htui_agent::install::target::TargetInstallDone>),
}

/// One frame of a login (MOD-21 D18).
///
/// The [`InstallFrame`] shape, for the same reason: a method list, a stream and a terminal frame
/// are one request answered many times, and the section renders whichever it last received. Every
/// terminal frame — [`Done`](Self::Done), [`Refused`](Self::Refused),
/// [`Cancelled`](Self::Cancelled), [`Idle`](Self::Idle), [`Failed`](Self::Failed) — clears the
/// section's in-flight state.
///
/// **Nothing here can hold a credential** (`R-SEC-2`, `R-ID-7`): every field is an id the agent
/// advertised, a sentence the agent itself wrote to its own stderr, a link it printed, a status the
/// probe decided, or what a loopback listener answered a delivered paste, with the pasted `code`
/// and `state` blanked out of it (MOD-22 D268). `htui` never reads the credential a login leaves
/// behind — it asks the probe whether one exists.
#[derive(Debug, Clone)]
pub enum AuthFrame {
    /// The agent's own `initialize` answer, once, before the user is asked anything (MOD-21 D7).
    Methods {
        /// Every method the chooser may offer, in the agent's order.
        methods: Vec<AuthMethodInfo>,
        /// The agent advertised a logout verb, so the chooser offers one.
        logout: bool,
        /// `terminal`-typed methods, named so the chooser can say why they are missing. The spec
        /// forbids passing one to `authenticate` and `htui` never does (MOD-21 D4, D21).
        hidden: Vec<AuthMethodInfo>,
    },
    /// One line the adapter wrote to its own stderr, as it wrote it.
    Line(String),
    /// A `http(s)` link seen on that stream for the first time in this flow (MOD-21 D15).
    Url(String),
    /// The opener was **spawned**. Not "the browser opened": `htui` does not own that tree and
    /// cannot say (MOD-21 D17).
    Opened,
    /// What the login's loopback listener answered a delivered paste (MOD-22 D268).
    ///
    /// An **answer**, not an outcome: a `4xx` or `5xx` is reported here too, and the adapter
    /// decides what it means. The flow keeps running either way, and ends with its own terminal
    /// frame. Carries a status, a reason, a host and an excerpt with the pasted `code` and `state`
    /// blanked. Not a terminal frame.
    Delivered(ListenerReply),
    /// The call returned, the row was **re-probed and written**, and this is the probe's verdict —
    /// never the flow's (MOD-21 D6, `R-AGT-6`).
    Done {
        /// Which call returned, so the notice can say "logged in" or "logged out".
        call: AuthCall,
        /// What `probe_agent` decided about this box afterwards.
        status: ProbeStatus,
    },
    /// The agent answered the call with a JSON-RPC error, in its own words (MOD-21 D5).
    ///
    /// An answer, not a failure: the live `-32602` names the variable the user has to set, which
    /// is the one sentence worth rendering verbatim. Nothing was written.
    Refused {
        /// The agent's own text, plus its stderr tail when there was one.
        message: String,
    },
    /// A [`StoreRequest::AuthCancel`] was accepted. Not the end of the stream: the flow's own
    /// frames end it with [`Cancelled`](Self::Cancelled).
    Cancelling,
    /// The flow stopped because it was asked to, leaving `agent_box` exactly as it found it.
    Cancelled,
    /// The flow went silent for this long — no line, no event, no choice — and was killed
    /// (MOD-21 D13).
    ///
    /// Its own frame rather than a [`Cancelled`](Self::Cancelled), so the notice can say what
    /// happened instead of implying the user did it.
    Idle {
        /// The cap that elapsed with no sign of life.
        after: std::time::Duration,
    },
    /// The flow died: the spawn, the wire, or the row write.
    Failed {
        /// What went wrong, rendered.
        message: String,
    },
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

/// Spawns the worker. The `Backend` moves in and no other task can reach it afterwards (plan D4).
///
/// The loop is a `select!` over three sources — the UI's requests, the connect task's
/// [`ConnEvent`]s and a reconnect ticker — and it owns every backend swap:
///
/// - [`ConnEvent::Online`] replaces `Offline { cache, .. }` with `Online { pg, cache }` (the same
///   mirror, not a re-opened one) and starts the [`Refresher`].
/// - [`ConnEvent::MigrationsPending`] holds the store **aside** instead of swapping: the schema is
///   not one this binary has finished writing, so nothing reads through it and no refresher fills
///   the mirror from it. The count is reported in the next [`StoreReply::StoreState`], which is
///   what opens the migration prompt, and [`StoreRequest::ApplyMigrations`] is what makes the swap
///   happen. (Blueprint D.2 swaps here and applies through `Backend::writable()`;
///   `PgStore::apply_migrations` takes `&mut self`, which a `&PgStore` cannot give — same
///   components, correct ownership.)
/// - [`ConnEvent::Failed`] turns the first `connecting` into `offline · 0s` and nothing else.
/// - An `Online` backend that stops answering goes the other way: a [`StoreError::Unreachable`]
///   from a served request, or the same from the [`Refresher`]'s last pass, swaps `Online` back
///   for `Offline { since: Some(now) }` over the same mirror, aborts the refresher and lets the
///   ticker start dialling again. The request that noticed still gets its
///   [`StoreReply::Failed`]: exactly one reply per request, whatever the backend did.
/// - The ticker re-dials every [`connect::RECONNECT`], and only while there is a DSN to dial, no
///   writable backend and no store waiting for an answer to the migration prompt. Its missed-tick
///   behaviour is `Delay`, not the default `Burst`: a dial that overran its slot - a ten-second
///   acquire timeout inside a thirty-second interval, or a laptop that was suspended - must not
///   be followed by a queue of catch-up dials fired back to back.
/// - A **box heartbeat** at loop start and every `Started::box_heartbeat`
///   ([`connect::BOX_HEARTBEAT`]) after it while the backend is `Online`: `PgStore::touch_box` on
///   a spawned task, one at a time, its failure only logged (MOD-40 plan D7). It stamps
///   `executor_seen_at` too when the TUI is the box's executor (MOD-43 M3 P3). A Memory backend
///   (`--demo`) beats as well, inline, its first beat before the first request is served:
///   `MemStore::touch_box` on its own box as `tui` (MOD-43 M3 R1a, P-FC 6).
/// - A **hint listener** ([`hints::listen`]) while the backend is `Online` and
///   `Started::hints` is set (MOD-43 M2 P7): started where the refresher is, stopped wherever it
///   is. Its hints are throttled to one flush per 250 ms window; a flush tells the Runs pane's
///   subscribers which items moved and re-reads every followed step it names.
/// - **Followers** (P8): a [`StoreRequest::StepEvents`] answered from a server follows the step
///   while it is `pending` or `running`, sending its new rows as [`StoreReply::StepTail`] at the
///   request's address, on a hint and every two seconds besides. Going offline parks them (no
///   reads, the replay still `following`); the next `Online` or listener `Listening` catches
///   each one up. A follow ends when its step rests, at `SetDsn` and at the shutdown (R1b).
///
/// `started` is the bundle [`connect::start`] hands back; `Started::detached` is the `--demo` and
/// test form, whose event channel is never written and whose ticker is disarmed, so the worker
/// behaves exactly as it did in MOD-1 (deviation from blueprint D.2's eight-argument `spawn`: the
/// pieces are the same, passed as the struct that already carries them).
pub fn spawn(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
) -> tokio::task::JoinHandle<()> {
    spawn_with(started, rx, tx, AgentRuntime::production())
}

/// [`spawn`] over a chosen [`AgentRuntime`], so a test can install its own transport registry.
///
/// The runtime lives **inside** this loop: a chat needs the backend (for the writer, the box, the
/// user and the registry row) and the reply sender, and this task is the only owner of both.
pub fn spawn_with(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
) -> tokio::task::JoinHandle<()> {
    let runs = crate::run_worker::production_for(&started.backend);
    spawn_with_runtimes(started, rx, tx, runtime, runs)
}

/// [`spawn_with`] hosting htui's MCP tools (MOD-11 D11): with `tools`, the chat runtime and the
/// run runtime open their leases on the one host, and the loop hands it the current writable
/// backend at the top of every iteration (B-2, `host_the_backend`), so a session opened after a
/// `SetDsn` writes to the new server.
///
/// With `secrets` (MOD-10 D15), the chat runtime and the run runtime resolve provider projects'
/// secrets through the one source, so a provider's login latch and cool-down are the process's,
/// not one runtime's. `None` for both is [`spawn_with`] exactly.
///
/// MOD-117 M3 D10: unless the backend is a memory one (`--demo`), both runtimes share one
/// [`ComponentHost`](crate::component_host::ComponentHost) over `secrets`: the chat runtime serves
/// the component requests through it, the run runtime brings a run's components up through it,
/// and both take its one compose lock per workspace.
pub fn spawn_hosted(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
    tools: Option<Arc<htui_mcp::McpHost<Backend>>>,
    secrets: Option<Arc<dyn SecretSource>>,
) -> tokio::task::JoinHandle<()> {
    let mut runtime = runtime;
    let mut runs = crate::run_worker::production_for(&started.backend);
    if let Some(host) = component_host_for(&started.backend, secrets.as_ref()) {
        runtime = runtime.with_components(Arc::clone(&host));
        runs = runs.with_components(Arc::new(crate::component_host::LocalComponents::new(host)));
    }
    if let Some(source) = &secrets {
        runtime = runtime.with_secret_source(Arc::clone(source));
        runs = runs.with_secret_source(Arc::clone(source));
    }
    if let Some(host) = &tools {
        (runtime, runs) = host_the_runtimes(runtime, runs, host);
    }
    spawn_with_concepts(
        started,
        rx,
        tx,
        runtime,
        runs,
        // MOD-159 M1 plan D8: the TUI indexes each collection whose lease it holds while online.
        ConceptsRuntime::production().with_index_job(),
        tools,
    )
}

/// The process's component host over `secrets` (MOD-117 M3 D10), `None` over a memory backend:
/// that is `htui --demo` outside tests, as [`run_worker::production_for`](crate::run_worker::production_for)
/// decides, where start and stop are off and a run with components is refused.
fn component_host_for(
    backend: &Backend,
    secrets: Option<&Arc<dyn SecretSource>>,
) -> Option<Arc<crate::component_host::ComponentHost>> {
    (!matches!(backend, Backend::Memory(_))).then(|| {
        Arc::new(crate::component_host::ComponentHost::production(
            secrets.cloned(),
        ))
    })
}

/// Both runtimes open their leases on `host` (MOD-11 D11). The run runtime gets it through
/// [`SharedToolHost`], so its shutdown leaves the host to the loop (T6 ADV-2).
fn host_the_runtimes(
    runtime: AgentRuntime,
    runs: RunRuntime,
    host: &Arc<htui_mcp::McpHost<Backend>>,
) -> (AgentRuntime, RunRuntime) {
    (
        runtime.with_tool_host(Arc::clone(host) as Arc<dyn htui_orch::tools::ToolHost>),
        runs.with_tool_host(Arc::new(SharedToolHost(Arc::clone(host)))),
    )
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

/// The steps a chat of this process is live on (blueprint D206): the runtime's chats whose
/// session task is still running (`AgentRuntime::live_steps`).
pub(crate) fn live_chats(runtime: &AgentRuntime) -> LiveChats {
    LiveChats::of(runtime.live_steps())
}

/// What the loop does with a [`RunServed`] that is not a plain reply (blueprint D181): the
/// runtime's event channel carries only `Attach`.
///
/// A promotion's engine writes are done and `Orch(Promoted)` has answered the request, so the chat
/// runtime binds a session to the promoted step (MOD-4 plan D165). Its task answers the same
/// address with `ChatAccepted` and every frame after it; a refusal is answered here, once.
async fn on_run_served(
    served: RunServed,
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    match served {
        RunServed::Attach {
            addr,
            promoted,
            ended,
        } => {
            match runtime
                .attach_promoted(backend, tx, addr.clone(), *promoted)
                .await
            {
                Served::Start { step_id, task } => {
                    runtime.attach(step_id, tokio::spawn(ended.after(task)));
                }
                Served::Reply(reply) => {
                    let _ = tx.send(ReplyEnvelope {
                        seq: addr.seq,
                        origin: addr.origin,
                        reply,
                    });
                }
                Served::Deferred => {}
            }
        }
        other @ (RunServed::Reply(_) | RunServed::Deferred) => {
            debug_assert!(false, "the run runtime's event channel carries only Attach");
            tracing::error!(?other, "a run event that is not an attach was dropped");
        }
    }
}

/// The projects the cache refresher follows for an `Items` read of `scope` (plan D9): the scope's
/// own, then the workspace's scope row (MOD-147 D1), which joins no workspace and so is never in
/// `scope.project_ids`.
///
/// The row is looked up once per workspace and remembered in `scope_rows`: a workspace's scope row
/// never changes. The nil startup scope (`WorkspaceId::default()`, before any workspace is chosen)
/// is not looked up at all, so it costs no round trip per read (MOD-147 M1 R1). `Ok(None)` is not
/// remembered (an offline mirror may not hold the row yet), and a failed lookup is logged and
/// skipped, so the read the user asked for still follows its projects.
async fn refresher_projects(
    backend: &Backend,
    scope: &Scope,
    scope_rows: &mut BTreeMap<WorkspaceId, ProjectId>,
) -> Vec<ProjectId> {
    let mut ids = scope.project_ids.clone();
    if scope.workspace_id.as_uuid().is_nil() {
        return ids;
    }
    let row = match scope_rows.get(&scope.workspace_id) {
        Some(row) => Some(*row),
        None => match backend.scope_project(scope.workspace_id).await {
            Ok(Some(row)) => {
                scope_rows.insert(scope.workspace_id, row);
                Some(row)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(%err, "the workspace's scope row was not read; the refresher follows its projects alone");
                None
            }
        },
    };
    ids.extend(row.filter(|row| !ids.contains(row)));
    ids
}

/// [`spawn_with`] over a chosen [`RunRuntime`] too (plan D153): the orchestrator's runtime lives
/// inside this loop beside the chat one, for the same reason.
///
/// Beyond [`spawn_with`]'s three sources, the loop owns the run runtime's event receiver and a
/// sweep ticker of `runs.sweep_every()` (D190), guarded on a writer; it sweeps at start when the
/// backend has one and after every `Online` swap. A command-poll ticker of
/// `htui_worker::worker::COMMAND_POLL` (MOD-42 plan D13) sits beside the sweeper, guarded the
/// same way.
pub fn spawn_with_runtimes(
    started: Started,
    rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    runtime: AgentRuntime,
    runs: RunRuntime,
) -> tokio::task::JoinHandle<()> {
    // MOD-64 D231: the production concepts runtime, so no public signature moves.
    spawn_with_concepts(
        started,
        rx,
        tx,
        runtime,
        runs,
        ConceptsRuntime::production(),
        None,
    )
}

/// [`spawn_with_runtimes`] over a chosen [`ConceptsRuntime`] too: crate-private, for a test that
/// needs the loop over a fake index (MOD-64 review 5).
pub(crate) fn spawn_with_concepts(
    started: Started,
    mut rx: mpsc::UnboundedReceiver<RequestEnvelope>,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    mut runtime: AgentRuntime,
    mut runs: RunRuntime,
    mut concepts: ConceptsRuntime,
    tools: Option<Arc<htui_mcp::McpHost<Backend>>>,
) -> tokio::task::JoinHandle<()> {
    let Started {
        mut backend,
        mut events,
        events_tx,
        projects,
        settings,
        box_heartbeat,
        // `mut` since MOD-15 M6: a `SetDsn` replaces the closure so every later tick dials the
        // **new** server, and a `ClearDsn` drops it so none dials a credential the user just
        // deleted (D11 step 7, D13).
        mut reconnect,
        // What `connect::apply_dsn` needs (D20); `None` from `detached`, which is what makes
        // `SetDsn` refuse under `--demo` and in a test that did not ask for one.
        connect,
        // MOD-43 M2 P7: whether an `Online` backend keeps a hint listener; `false` from
        // `detached`.
        hints,
    } = started;

    tokio::spawn(async move {
        // MOD-43 M2 P7: the hint listener's channel and slot, the throttle, and the followed
        // steps. The slot keeps the sender, so `hints_rx` never closes while the loop lives.
        let (hints_tx, mut hints_rx) = mpsc::unbounded_channel();
        let mut listener = HintSlot::new(hints, hints_tx);
        let mut gate = HintGate::default();
        let mut followers = Followers::default();
        // The last `Heard::Lost` sentence, so a listener that keeps failing the same way warns
        // once; a `Listening` forgets it.
        let mut lost: Option<String> = None;
        let mut follow_poll =
            tokio::time::interval_at(tokio::time::Instant::now() + FOLLOW_POLL, FOLLOW_POLL);
        follow_poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Unlike the refresher, which only `go_online` starts, a backend that is `Online` when
        // the loop starts (the `Started::detached(Online)` test form) gets its listener here
        // (MOD-43 M2 P-FC 7). `start` hands over an `Offline` backend, and its listener starts
        // at the `Online` that follows.
        listener.start(&backend);
        // How many migrations are waiting, and the store that is waiting to apply them.
        let mut pending: Option<usize> = None;
        let mut held: Option<PgStore> = None;
        let mut refresher: Option<Refresher> = None;
        // The refresher's last pass outcome, for as long as there is a refresher.
        let mut health: Option<watch::Receiver<Option<StoreError>>> = None;
        // The last dial's outcome, for the connection section's Status row (MOD-15 M6, B-5).
        // Forgotten by a `SetDsn`, whose swap makes the previous server's outcome a fact about a
        // database this session has left.
        let mut last_attempt: Option<Attempt> = None;
        // Which server the spawned dials are for (ruling O-1, hazard H-6). Every dial captures the
        // generation it was spawned under and drops its `ConnEvent` when `SetDsn` has moved it:
        // otherwise the old server's `PgStore` is installed over the **new** mirror, and this
        // database's reads are answered from another database's cache (PRD `:373`).
        let dials = Arc::new(AtomicU64::new(0));
        // `interval_at`, not `interval`: the first tick of an `interval` completes immediately,
        // which would re-dial in the same breath as `start`'s own attempt.
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + connect::RECONNECT,
            connect::RECONNECT,
        );
        // A dial that overran its slot must not then be followed by a burst of catch-up dials.
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        // D181, D190: the run runtime's events and its sweep ticker are loop locals, like the two
        // above, so a handler may borrow `runs` (H-4).
        let mut run_events = runs.take_events();
        let mut sweep_every = runs.sweep_every();
        let mut sweeper = sweep_ticker(sweep_every);
        // MOD-42 plan D13: the command poll's ticker, beside the sweeper; first tick at once.
        let mut commands = tokio::time::interval(htui_worker::worker::COMMAND_POLL);
        commands.set_missed_tick_behavior(MissedTickBehavior::Delay);
        if backend.writer().is_some() {
            runs.sweep(&backend, &tx);
        }
        // MOD-40 plan D7 (C4): the box heartbeat's ticker, `Delay` on a missed one like the two
        // above, and the beat in flight, if any (blueprint B14). MOD-43 M3 P3: the first beat is
        // at once, so a TUI opened on a `tui` box after a long gap stamps `executor_seen_at`
        // before its own queued runs could read "no worker" for a whole period.
        let mut box_beat = tokio::time::interval(box_heartbeat);
        box_beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut beat: Option<tokio::task::JoinHandle<()>> = None;
        // MOD-43 M3 R1a (P-FC 6): a Memory backend's first beat is here, before the first
        // request is served, so `--demo`'s first Runs read already finds its own box seen; the
        // ticker's immediate first tick is spent on it, and the arm below beats every period.
        if let Backend::Memory(store) = &backend {
            beat_memory(store).await;
            box_beat.tick().await;
        }
        // MOD-147 D1: each workspace's scope row, once a read has named it ([`refresher_projects`]).
        let mut scope_rows: BTreeMap<WorkspaceId, ProjectId> = BTreeMap::new();

        loop {
            // MOD-11 B-2 (H-10): the backend this iteration serves is the one a tool session
            // opened from now on writes to — robust to every site below that swaps or mutates it.
            if let Some(host) = &tools {
                host_the_backend(host, &backend);
            }
            // MOD-158 D6 (blueprint P-2), the same rule: the concepts index reads the `qdrant_url`
            // row through this iteration's writable store, or through none. A pointer swap.
            concepts.publish(&backend);
            // The first sweep reads `lease_ttl_seconds`; the ticker follows it.
            if runs.sweep_every() != sweep_every {
                sweep_every = runs.sweep_every();
                sweeper = sweep_ticker(sweep_every);
            }
            tokio::select! {
                envelope = rx.recv() => {
                    // The UI is gone; there is nobody left to answer.
                    let Some(envelope) = envelope else { break };

                    // Publish the scope so the refresher follows what the user is looking at
                    // (plan D9). On every `Items` request, not only on a change: the send is a
                    // pointer swap and a missed update mirrors the wrong project.
                    // MOD-147 D1: with the workspace's scope row, so its kinds, items and owner
                    // documents are mirrored too; `Scope` itself never carries it.
                    if let StoreRequest::Items { scope, .. } = &envelope.request {
                        projects.send_replace(
                            refresher_projects(&backend, scope, &mut scope_rows).await,
                        );
                    }
                    // A deleted workspace's scope row went with it; forget it.
                    if let StoreRequest::DeleteWorkspace(id) = &envelope.request {
                        scope_rows.remove(id);
                    }

                    let reply = match &envelope.request {
                        StoreRequest::StoreState => StoreReply::StoreState {
                            label: backend.label(),
                            migrations_pending: pending,
                            below_target: backend
                                .writable()
                                .and_then(PgStore::below_target)
                                .map(str::to_owned),
                        },
                        StoreRequest::ApplyMigrations if held.is_some() => {
                            // `if held.is_some()` above, so this cannot be the `None` arm; the
                            // store has to be moved out to be applied (`&mut self`).
                            match held.take() {
                                Some(mut pg) => {
                                    // What `box.toml` said: this store connected to a pending
                                    // schema, so nothing has registered it yet (MOD-7 D3).
                                    let presented = pg.identity().clone();
                                    match pg.apply_migrations().await {
                                        Ok(()) => {
                                            let applied = pending.take().unwrap_or(0);
                                            tracing::info!(applied, "schema migrations applied");
                                            // MOD-7 D3: this bootstrap registered the box, so
                                            // a minted id is written back here, as
                                            // `try_connect` does over an up-to-date schema.
                                            // F1: and remembered for the session's later dials,
                                            // which present it while `box.toml` cannot be
                                            // rewritten instead of minting one row per tick.
                                            if let Some(ctx) = connect.as_ref() {
                                                if let Err(err) = connect::persist_registration(
                                                    &ctx.config_root, &presented, &pg,
                                                ) {
                                                    tracing::warn!(
                                                        %err,
                                                        "the registered box id was not written back to box.toml"
                                                    );
                                                }
                                                ctx.registered.record(&presented, &pg);
                                            }
                                            go_online(
                                                &mut backend, pg, &mut refresher, &mut health,
                                                &mut listener, &projects, settings,
                                            ).await;
                                            // MOD-43 M2 R1b: so do the parked followers.
                                            catch_up(
                                                &backend, &mut followers, &mut follow_poll, &tx,
                                            ).await;
                                            // MOD-7 D11: the registration probe, then D190's sweep.
                                            runtime.on_online(&backend, &tx);
                                            runs.sweep(&backend, &tx);
                                            StoreReply::MigrationsApplied { applied }
                                        }
                                        Err(err) => {
                                            // Still pending, still held: `y` can be answered
                                            // again.
                                            held = Some(pg);
                                            failed("apply_migrations", &err)
                                        }
                                    }
                                }
                                None => StoreReply::MigrationsApplied { applied: 0 },
                            }
                        }
                        // The four connection requests, kept by the loop for the reason
                        // `ApplyMigrations` above is kept: the read needs this loop's memory of the
                        // last dial and of `--offline`, and each writer rewires at least two of
                        // `backend`, `refresher`, `health`, `held`, `reconnect` and `dials`, none
                        // of which `try_serve`'s `&Backend` can reach (MOD-15 M6 D9, flag K).
                        StoreRequest::ConnectionInfo => {
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("connection_info", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // D11's eight steps, in this order and no other. Everything that can fail
                        // happens **before** the swap at (6); nothing after it may fail, because a
                        // half-applied swap is a mirror handle for one database answering another
                        // database's reads.
                        StoreRequest::SetDsn(dsn) => 'set: {
                            // (0) A demo session has no keyring and no mirror (D10).
                            if matches!(backend, Backend::Memory(_)) {
                                break 'set StoreReply::Failed {
                                    request: "set_dsn",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            }
                            // (0') No context is `Started::detached` outside `--demo`: there is no
                            // config root to open a mirror under and no timeout to dial with.
                            let Some(ctx) = connect.as_ref() else {
                                break 'set StoreReply::Failed {
                                    request: "set_dsn",
                                    message: connection::NO_WORKER.to_owned(),
                                };
                            };
                            // (1) The DSN parsed on the UI side of the seam - it is a `Dsn`, so it
                            // parsed. (2) the keyring write and (3) the new mirror are
                            // `apply_dsn`'s, in that order: a mirror opened for a DSN that was
                            // never stored is a lie the next launch inherits. A failure in either
                            // leaves `backend`, `refresher`, `health`, `held` and `reconnect`
                            // exactly as they were.
                            let applied = match connect::apply_dsn(dsn.clone(), ctx).await {
                                Ok(applied) => applied,
                                Err(err) => break 'set failed("set_dsn", &err),
                            };
                            // (4) The refresher mirrored the **old** server and the health watch
                            // was armed for it. Aborted before the close below, so its last write
                            // is not in flight while the pool goes.
                            if let Some(previous) = refresher.take() {
                                previous.abort();
                            }
                            health = None;
                            // MOD-43 M2 P7, P8: so did the hint listener, and every follow
                            // reads the old server: each ends with its last frame.
                            listener.stop();
                            end_follows(&mut followers, &tx);
                            // (5) The old mirror's pool, closed rather than dropped: dropping the
                            // last handle closes it asynchronously, which is the race
                            // `CacheStore::close` exists to avoid (`cache/mod.rs:216-224`).
                            if let Some(old) = backend.cache() {
                                old.close().await;
                            }
                            // (6) Nothing from here on can fail. The old `PgStore`, and the one
                            // held aside for a migration prompt, both belong to the old server;
                            // their pools close when the old backend drops. The generation moves
                            // here, so every dial spawned before this point discards its event.
                            held = None;
                            pending = None;
                            dials.fetch_add(1, Ordering::SeqCst);
                            // Every walk goes back to the server it was claimed on, and the run
                            // runtime forgets the old server's parts and queue (MOD-4 T6).
                            runs.forget_server();
                            backend = Backend::Offline {
                                cache: applied.cache,
                                // `since: None` renders `connecting`, which is what the top bar
                                // should say while the dial is in flight; `--offline` never reads
                                // `connecting`, because nothing is in flight (D12).
                                since: if ctx.offline { Some(Utc::now()) } else { None },
                            };
                            // MOD-11 B-2, T6 ADV-1: the one offline backend the tool host takes
                            // (`host_the_backend` keeps the last writable one): every walk was
                            // preempted above, and the old server's pool must not outlive it here.
                            if let Some(host) = &tools {
                                host.set_host(backend.clone());
                            }
                            // (7) Every later tick dials the new server - unless this session was
                            // started with `--offline`, which is a choice the user typed.
                            reconnect = if ctx.offline {
                                None
                            } else {
                                Some(applied.reconnect)
                            };
                            // (8) One immediate dial, on the channel the ticker uses.
                            if let Some(dial) = reconnect.clone() {
                                spawn_dial(dial, events_tx.clone(), &dials);
                            }
                            // The previous server's outcome is not this one's.
                            last_attempt = None;
                            connection::snapshot(&backend, None, connect.as_ref())
                                .await
                                .map_or_else(|err| failed("set_dsn", &err), StoreReply::Connection)
                        }
                        // D13: the keyring entry goes and the dial is disarmed, because the
                        // closure captured the deleted credential by move. A live `Online` backend
                        // is **not** torn down - the pool is not the secret, and throwing a working
                        // connection and its refresher away serves no security end.
                        StoreRequest::ClearDsn => 'clear: {
                            if matches!(backend, Backend::Memory(_)) {
                                break 'clear StoreReply::Failed {
                                    request: "clear_dsn",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            }
                            if let Err(err) = connect::forget_dsn().await {
                                break 'clear failed("clear_dsn", &err);
                            }
                            reconnect = None;
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("clear_dsn", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // D14: the same `rebuild` the two production callers make
                        // (`hierarchy.rs:339`, `catalogue.rs:171-177`). The refresher, if one is
                        // running, refills from cursor zero on its next pass exactly as it does
                        // after those.
                        StoreRequest::RebuildCache => 'rebuild: {
                            let Some(cache) = backend.cache() else {
                                break 'rebuild StoreReply::Failed {
                                    request: "rebuild_cache",
                                    message: connection::DEMO_SESSION.to_owned(),
                                };
                            };
                            if let Err(err) = cache.rebuild().await {
                                break 'rebuild failed("rebuild_cache", &err);
                            }
                            connection::snapshot(&backend, last_attempt.as_ref(), connect.as_ref())
                                .await
                                .map_or_else(
                                    |err| failed("rebuild_cache", &err),
                                    StoreReply::Connection,
                                )
                        }
                        // The chat requests need this loop's own state - the live sessions - and
                        // the probes, the tool-paths write, the installs, the logins and the
                        // secret provider and scope checks (MOD-10 M4 D5, D8) and the catalogue
                        // update (MOD-117 M1 D12, which reads the network) need the runtime
                        // that owns their tasks, so all of them go to the runtime before
                        // `try_serve`, like `ApplyMigrations` above. An install reads the registry
                        // over the network and streams hundreds of megabytes, and a login waits on
                        // a human in a browser, so `Served::Deferred => continue` is the whole of
                        // `R-NF-3` for both: the arm returns having spawned a task and awaited
                        // nothing longer than `box_info()` (blueprint H-9).
                        StoreRequest::PromptPreview { .. }
                        | StoreRequest::ChatStart { .. }
                        | StoreRequest::ChatSend { .. }
                        | StoreRequest::ChatAnswer { .. }
                        | StoreRequest::ChatCancel { .. }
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
                        // MOD-117 M3 D10: docker and Infisical, from the runtime's tasks.
                        | StoreRequest::ComponentStatus(..)
                        | StoreRequest::StartComponent { .. }
                        | StoreRequest::StopComponent { .. }
                        | StoreRequest::RetireComponents(..)
                        | StoreRequest::SyncComponentSecrets(..) => {
                            match runtime.serve(&backend, &tx, &envelope).await {
                                Served::Reply(reply) => reply,
                                // The session task answers this request itself, once.
                                Served::Deferred => continue,
                                Served::Start { step_id, task } => {
                                    runtime.attach(step_id, tokio::spawn(task));
                                    continue;
                                }
                            }
                        }
                        // Plan D153: every orchestrator command is a task of the run runtime, and
                        // so is every `RunActions` read (D215); `Deferred => continue` is the
                        // whole of `R-NF-3` for them. `Document` is a
                        // read and goes to `try_serve` below (D183).
                        StoreRequest::Orch(_)
                        | StoreRequest::RunStream { .. }
                        | StoreRequest::RunActions(_) => {
                            let live = live_chats(&runtime);
                            match runs.serve(&backend, &tx, &envelope, &live).await {
                                RunServed::Reply(reply) => reply.into(),
                                RunServed::Deferred => continue,
                                attach @ RunServed::Attach { .. } => {
                                    on_run_served(attach, &mut runtime, &backend, &tx).await;
                                    continue;
                                }
                            }
                        }
                        // MOD-64 D231: a search loads a model and calls Qdrant, an index run reads
                        // every item: both are tasks of the concepts runtime, and
                        // `Deferred => continue` is the whole of `R-NF-3`. A Qdrant probe
                        // (MOD-160 D9) may wait the probe's 3 s bound on a dead Qdrant: the same.
                        StoreRequest::SearchConcepts { .. }
                        | StoreRequest::IndexConcepts { .. }
                        | StoreRequest::ProbeQdrant => {
                            match concepts.serve(&backend, &tx, &envelope) {
                                ConceptsServed::Reply(reply) => reply,
                                ConceptsServed::Deferred => continue,
                            }
                        }
                        // MOD-49 review M-1: a listing reads this box's filesystem, and a hung mount
                        // never returns, so it is answered from its own task, like the concepts
                        // arm: `continue` is the whole of `R-NF-3` for it, and `LIST_TIMEOUT`
                        // bounds what the picker waits for. `try_serve` keeps an inline arm for
                        // `serve`'s callers (the harness, `--demo`), which have no loop to stall.
                        StoreRequest::ListDir { path, show_hidden } => {
                            let (path, show_hidden) = (path.clone(), *show_hidden);
                            let (seq, origin, tx) = (envelope.seq, envelope.origin.clone(), tx.clone());
                            tokio::spawn(async move {
                                let reply = match list_dir(&path, show_hidden).await {
                                    Ok(reply) => reply,
                                    Err(err) => failed(LIST_DIR, &err),
                                };
                                let _ = tx.send(ReplyEnvelope { seq, origin, reply });
                            });
                            continue;
                        }
                        // MOD-116 M3 D7: a new project may clone for minutes (bounded by
                        // `CLONE_TIMEOUT`), so it is answered from its own task, as a listing is:
                        // `continue` is the whole of `R-NF-3` for it. The task's errors are its
                        // own `Failed`; the loop's `lost_the_store` does not see them, and the next
                        // read that meets a lost server drops the backend as usual.
                        request @ StoreRequest::NewProject { .. } => {
                            let (request, backend) = (request.clone(), backend.clone());
                            let (seq, origin) = (envelope.seq, envelope.origin.clone());
                            let name = request.name();
                            let serve = async move { workspace_setup::serve(&backend, &request).await };
                            answer_from_own_task(&tx, seq, origin, name, serve);
                            continue;
                        }
                        other => {
                            let served = try_serve(&backend, other).await;
                            if matches!(other, StoreRequest::ResumeQueue { .. }) && served.is_ok() {
                                // MOD-12 D8: a resumed queue is admitted at the next sweep, which
                                // is now.
                                runs.sweep(&backend, &tx);
                            }
                            // This read is what noticed the server had gone. The asking view
                            // still hears back exactly once; the next read finds the mirror.
                            // MOD-37 M4 D3 (R-46), review M1: this swap does **not** preempt.
                            // `Unreachable` here includes sqlx's `PoolTimedOut` - local pool
                            // load with the server up - and a walk is not cut for that. Only
                            // the refresher's arm preempts, and `go_offline` aborts the
                            // refresher, so a loss a read notices first leaves the walks on
                            // the pre-M4 path: the heartbeat fence, then adoption.
                            // MOD-43 M2 R1b: the followers park, as on the refresher's notice.
                            if let Some(err) = lost_the_store(&served) {
                                let _ = go_offline(
                                    &mut backend, &mut refresher, &mut health, &mut listener, err,
                                );
                            }
                            // MOD-160 D5 (blueprint P-2): a URL write or clear, whatever it
                            // answered (a stale or refused one says the row may have moved), has
                            // the index re-read its offer: one cheap read, spawned, never awaited.
                            if other.changes_qdrant_url() {
                                concepts.url_changed();
                            }
                            match served {
                                Ok(reply) => reply,
                                Err(err) => failed_for(other, &err),
                            }
                        }
                    };

                    // MOD-43 M2 P8: a replay opened from a server follows its step. Read before
                    // the reply moves; registered and woken once after it is sent, so the first
                    // `StepTail` comes after the `StepEvents` it continues.
                    let follow = match (&envelope.request, &reply) {
                        (StoreRequest::StepEvents(step), StoreReply::StepEvents { events, .. })
                            if backend.writable().is_some() =>
                        {
                            let rows = events.as_deref().unwrap_or_default();
                            let follower = Follower::new(envelope.seq, *step, rows);
                            Some((envelope.origin.clone(), follower))
                        }
                        // MOD-43 M2 R1b: a replay read from the mirror is not followed, and it
                        // replaces the one this origin had open, which a parked follower must not
                        // outlive.
                        (StoreRequest::StepEvents(_), _) => {
                            followers.remove(&envelope.origin);
                            None
                        }
                        _ => None,
                    };
                    let answer = ReplyEnvelope { seq: envelope.seq, origin: envelope.origin, reply };
                    if tx.send(answer).is_err() {
                        break;
                    }
                    if let Some((origin, follower)) = follow {
                        followers.start(origin.clone(), follower);
                        wake(&backend, &mut followers, &[origin], &tx).await;
                        // MOD-43 M2 R1b: that read is the poll's; a tick the arm missed while
                        // nothing was followed must not fire a second one at once.
                        follow_poll.reset();
                    }
                }

                // MOD-43 M2 P7: what the hint listener heard.
                Some(heard) = hints_rx.recv() => {
                    match heard {
                        // (Re)connected: whatever moved meanwhile was not heard, so every
                        // subscriber re-reads its item and every follower re-reads and sends.
                        Heard::Listening => {
                            lost = None;
                            runs.hint_every_subscriber();
                            catch_up(&backend, &mut followers, &mut follow_poll, &tx).await;
                        }
                        Heard::Hint(hint) => {
                            if let Some(batch) = gate.heard(hint, tokio::time::Instant::now()) {
                                flush_hints(&batch, &runs, &backend, &mut followers, &tx).await;
                            }
                        }
                        // The backstops carry on: the Runs pane's poll and `FOLLOW_POLL`.
                        Heard::Lost(why) => {
                            if lost.as_deref() != Some(why.as_str()) {
                                tracing::warn!(
                                    %why,
                                    "hints: the listener is lost; polling meanwhile"
                                );
                                lost = Some(why);
                            }
                        }
                    }
                }

                // MOD-43 M2 P7: the throttle's trailing edge.
                () = hint_deadline(gate.deadline()) => {
                    if let Some(batch) = gate.flush(tokio::time::Instant::now()) {
                        flush_hints(&batch, &runs, &backend, &mut followers, &tx).await;
                    }
                }

                // MOD-43 M2 P8: the followers' backstop, with or without a listener.
                _ = follow_poll.tick(),
                    if !followers.is_empty() && backend.writable().is_some() =>
                {
                    let origins = followers.origins();
                    wake(&backend, &mut followers, &origins, &tx).await;
                }

                // The **one** generation check (ruling O-1, hazard H-6, review HIGH-1). It is at
                // consumption rather than at the send for two reasons that between them cover
                // every path an event can take: `connect::start`'s own launch dial never passes
                // through `spawn_dial` at all - it reports under `connect::LAUNCH_GENERATION` -
                // and an event a dial queued in the instant before the `fetch_add` at D11 step (6)
                // is already past any send-side check by the time the generation moves.
                //
                // A `select!` precondition cannot do this job: it is evaluated before the future
                // is polled, so it cannot see the generation that arrives *with* the message, and
                // a stale event left at the head of the queue would block every later event behind
                // it for the rest of the session.
                Some((generation, event)) = events.recv() => {
                    if generation != dials.load(Ordering::SeqCst) {
                        discard_stale(event).await;
                        continue;
                    }
                    match event {
                    ConnEvent::Online(pg) => {
                        pending = None;
                        held = None;
                        go_online(
                            &mut backend, pg, &mut refresher, &mut health, &mut listener,
                            &projects, settings,
                        )
                        .await;
                        // MOD-43 M2 R1b: the followers parked by the loss catch up.
                        catch_up(&backend, &mut followers, &mut follow_poll, &tx).await;
                        last_attempt = Some(Attempt { at: Utc::now(), outcome: AttemptOutcome::Online });
                        tracing::info!(label = backend.label(), "store online");
                        // MOD-7 D11: the registration probe decides on its own task.
                        runtime.on_online(&backend, &tx);
                        // D190: every `Online` sweeps, so a run a dead process left is adopted.
                        runs.sweep(&backend, &tx);
                    }
                    ConnEvent::MigrationsPending(pg, n) => {
                        pending = Some(n);
                        held = Some(pg);
                        // The mirror stays the read path and the top bar stops saying
                        // `connecting`: nothing reads through a schema this binary refuses to
                        // use until the user has answered the prompt.
                        backend.gave_up();
                        last_attempt = Some(Attempt {
                            at: Utc::now(),
                            outcome: AttemptOutcome::MigrationsPending(n),
                        });
                        tracing::warn!(pending = n, "schema has pending migrations");
                    }
                    ConnEvent::Failed(why) => {
                        backend.gave_up();
                        last_attempt = Some(Attempt {
                            at: Utc::now(),
                            outcome: AttemptOutcome::Failed(why.clone()),
                        });
                        tracing::warn!(%why, "connect failed");
                    }
                    }
                }

                Some(served) = run_events.recv() => {
                    on_run_served(served, &mut runtime, &backend, &tx).await;
                }

                _ = sweeper.tick(), if backend.writer().is_some() => {
                    runs.sweep(&backend, &tx);
                }

                // MOD-42 plan D13 (B-10): a cancel a live chat refuses stays pending, silently.
                _ = commands.tick(), if backend.writer().is_some() => {
                    let live = live_chats(&runtime);
                    runs.poll_commands(&backend, &tx, &live);
                }

                // D7: only a backend with a server to beat against, and never a second beat
                // while one is in flight: a touch that waits on a registration's or an editor's
                // row lock is not joined by another every period. Spawned, so the loop never
                // waits on the server (`R-NF-3`). MOD-43 M3 R1a (P-FC 6): a Memory backend
                // (`--demo`) beats too, inline: its touch is a lock and a map write, no I/O.
                _ = box_beat.tick(), if beats(&backend) && beat.is_none() => {
                    if let Backend::Memory(store) = &backend {
                        beat_memory(store).await;
                    } else if let Some(pg) = backend.writable().cloned() {
                        beat = Some(tokio::spawn(beat_once(pg)));
                    }
                }

                // The beat in flight ends, and the ticker's arm is live again at once: a tick
                // missed while it ran fires now (`Delay`) rather than at the next event.
                _ = in_flight(&mut beat), if beat.is_some() => {
                    beat = None;
                }

                err = lost_the_server(health.clone()) => {
                    // The refresher passes every `interval`, so it usually notices first.
                    // MOD-37 M4 D3 (R-46): the swap preempts every live walk.
                    if go_offline(&mut backend, &mut refresher, &mut health, &mut listener, &err) {
                        runs.preempt_walks();
                    }
                    // MOD-43 M2 R1b: every follower parks: no wake reads while there is no
                    // writable backend, and its replay keeps saying `following`. The `Online`
                    // that follows catches each one up; a blip (`PoolTimedOut` with the server
                    // up) must not turn every live replay read-only for good.
                }

                _ = ticker.tick(),
                    if reconnect.is_some() && !backend.is_writable() && held.is_none() =>
                {
                    if let Some(dial) = reconnect.clone() {
                        spawn_dial(dial, events_tx.clone(), &dials);
                    }
                }
            }
        }

        // The UI is gone. Every walk is cancelled — its lease given back, its agent killed by its
        // guard — and every live chat is cancelled, and both are awaited **before** this task
        // returns: dropping a session task at its first await orphans the agent process it
        // spawned (`docs/ANA-4.md` §11 criterion 11). The two run side by side, so a slow walk
        // does not eat the window `lib.rs`'s `SHUTDOWN` leaves the chats.
        tokio::join!(
            runs.shutdown(crate::agent_worker::CANCEL_GRACE),
            runtime.shutdown(crate::agent_worker::CANCEL_GRACE),
        );
        // MOD-11 B-19, T6 ADV-2: the shared tool host goes once both runtimes are down, so no chat
        // loses its session while its agent is still winding down.
        if let Some(host) = &tools {
            htui_orch::tools::ToolHost::close(host.as_ref());
        }
        // MOD-159 M1 R2: the `Ctrl+R` tasks are aborted first, so none syncs on while the index
        // job lets go of its leases; M3 D7: and the presses' leases go too, once those are gone.
        concepts.shutdown();
        concepts.stop_index_job(&backend).await;

        if let Some(refresher) = refresher {
            refresher.abort();
        }
        if let Some(beat) = beat {
            beat.abort();
        }
        // MOD-43 M2 P7, P8: the listener goes with the refresher, and every follow ends.
        listener.stop();
        end_follows(&mut followers, &tx);
    })
}

/// Hands `backend` to the shared tool host when it can write (MOD-11 B-2, T6 ADV-1).
///
/// A backend that went offline is **not** handed over: `go_offline` does not preempt a walk, and
/// the walk's `Kit` keeps its own `Online` clone, so the server's last writable backend is still
/// the one its next session's tool writes belong to. Handing over `Offline` would refuse that
/// lease and fail the run (`agent spawn failed`) over a blip the walk's own pool survived. A
/// chat needs a writer to start at all, so it never opens a lease in that window. Moving to
/// another server is the one swap that must reach the host while offline: `SetDsn` preempts
/// every walk and hands the host its `Offline` backend itself, so no session writes to the
/// server the session has left and the old pool is not kept open by the host.
fn host_the_backend(host: &htui_mcp::McpHost<Backend>, backend: &Backend) {
    if backend.writer().is_some() {
        host.set_host(backend.clone());
    }
}

/// The sweep ticker (D190): first tick one period from now, `Delay` on a missed one.
fn sweep_ticker(every: std::time::Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

/// The box heartbeat in flight, to its end: pending when there is none, so the loop's arm over it
/// is inert until a beat is spawned. A beat that panicked or was aborted ends it all the same.
async fn in_flight(beat: &mut Option<tokio::task::JoinHandle<()>>) {
    match beat {
        Some(handle) => drop(handle.await),
        None => std::future::pending().await,
    }
}

/// One box heartbeat (MOD-40 plan D7), on its own task: `last_seen_at` always, and
/// `executor_seen_at` when the box's executor is `tui` (MOD-43 M3 P3), the stamp the Runs pane
/// reads to tell a queued run's live executor from a missing one.
///
/// A failure is logged and nothing else. A lost server is the refresher's to report
/// ([`lost_the_server`]); a heartbeat that swapped the backend itself would be a second path to
/// [`go_offline`] racing the first, from a task that does not own the backend (blueprint B14).
async fn beat_once(pg: PgStore) {
    let id = pg.this_box();
    match pg.touch_box(id, &Executor::Tui).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!(box_id = %id, "the box heartbeat found no box row to touch"),
        Err(err) => {
            tracing::debug!(%err, "the box heartbeat failed; the refresher reports a lost server");
        }
    }
}

/// Whether `backend` has a box to beat (MOD-40 plan D7, MOD-43 M3 R1a): a server online, or the
/// memory store's own box (`--demo`, P-FC 6). An offline mirror has nothing to beat against.
fn beats(backend: &Backend) -> bool {
    matches!(backend, Backend::Memory(_)) || backend.writable().is_some()
}

/// One box heartbeat on a Memory backend (MOD-43 M3 R1a, P-FC 6): `MemStore::touch_box` on the
/// store's own box as the `tui` executor, by `PgStore::touch_box`'s rule, so `--demo`'s queued
/// runs read as waiting on a seen TUI rather than "no worker" over "never seen". A store with no
/// box of its own has nothing to beat; a failure is logged, as [`beat_once`]'s is.
async fn beat_memory(store: &MemStore) {
    match store.box_info().await {
        Ok(Some(info)) => {
            if !store.touch_box(info.box_id, &Executor::Tui) {
                tracing::warn!(box_id = %info.box_id, "the box heartbeat found no box row to touch");
            }
        }
        Ok(None) => {}
        Err(err) => tracing::debug!(%err, "the box heartbeat could not read this box"),
    }
}

/// Runs one dial on its own task and reports it under the generation it was spawned in.
///
/// The generation is read when the dial is spawned and sent **with** the outcome; `SetDsn` bumps
/// it at the moment of the swap (D11 step 6), so a dial that was in flight across a swap answers
/// for a server this session has left and the worker's one check drops its [`ConnEvent`] rather
/// than delivering it. Without that, an `Online` from the old server would be installed by
/// [`go_online`] over the **new** mirror — this database's reads answered from another database's
/// cache (ruling O-1, hazard H-6).
///
/// The check below is an **early out**, not the guard: it only saves a queue slot and closes the
/// old pool sooner. The guard that cannot be raced is the one in the loop, because it is the only
/// one a dial finishing during `apply_dsn` cannot slip past (review HIGH-1 gap (b)).
///
/// Both call sites go through here — the reconnect ticker's and `SetDsn`'s own.
fn spawn_dial(
    dial: connect::Reconnect,
    sender: mpsc::Sender<(u64, ConnEvent)>,
    dials: &Arc<AtomicU64>,
) {
    let dials = Arc::clone(dials);
    let generation = dials.load(Ordering::SeqCst);
    tokio::spawn(async move {
        let event = dial().await;
        if dials.load(Ordering::SeqCst) != generation {
            discard_stale(event).await;
            return;
        }
        // The worker is gone if this fails, and there is nobody left to tell.
        let _ = sender.send((generation, event)).await;
    });
}

/// Lets go of a [`ConnEvent`] that answers for a server this session has left.
///
/// Not a plain drop: an `Online` and a `MigrationsPending` each carry a [`PgStore`] holding a pool
/// of up to eight server connections, and dropping the last `PgPool` handle closes it
/// *asynchronously* — the same race `CacheStore::close` exists to avoid (`cache/mod.rs:216-224`),
/// for the same reason D11 step (5) closes the old mirror rather than dropping it.
async fn discard_stale(event: ConnEvent) {
    match event {
        ConnEvent::Online(pg) | ConnEvent::MigrationsPending(pg, _) => {
            tracing::debug!("a dial for a previous DSN connected; closing its pool");
            pg.pool().close().await;
        }
        ConnEvent::Failed(why) => {
            tracing::debug!(%why, "a dial for a previous DSN failed; dropping its outcome");
        }
    }
}

/// Swaps `Offline { cache, .. }` for `Online { pg, cache }` and (re)starts the refresher and the
/// hint listener.
///
/// The mirror is moved across rather than re-opened: it is the file the shell has been reading
/// from since startup, and `CacheStore` is a handle on one pool.
async fn go_online(
    backend: &mut Backend,
    pg: PgStore,
    refresher: &mut Option<Refresher>,
    health: &mut Option<watch::Receiver<Option<StoreError>>>,
    listener: &mut HintSlot,
    projects: &watch::Sender<Vec<ProjectId>>,
    base: RefreshSettings,
) {
    let Some(cache) = backend.cache().cloned() else {
        tracing::error!("no mirror to go online over; keeping the current backend");
        return;
    };
    // Read before the move: `this_box` and the two cache settings are what only a connected server
    // knows (blueprint C.13's `RefreshSettings`).
    let settings = connect::refresh_settings(&pg, base).await;
    *backend = Backend::Online { pg, cache };
    if let Some(previous) = refresher.take() {
        previous.abort();
    }
    *refresher = spawn_refresher(backend, projects, settings);
    *health = refresher.as_ref().map(Refresher::health);
    // MOD-43 M2 P7: and the hint listener, over the new server.
    listener.start(backend);
}

/// The reverse of [`go_online`]: an `Online` backend that lost its server falls back on the mirror.
///
/// Aborts the refresher and the hint listener - there is nothing left to mirror *from*, and the
/// refresher's failing passes would otherwise report the same loss every interval - and drops the
/// health watch, which disarms the `select!` arm that reads it. The reconnect ticker re-arms
/// itself, its guard being `!backend.is_writable()`.
///
/// **The refresher and the watch go first, and unconditionally.** Only the offline *age* may not
/// be restarted by a second notice - a read and the refresher racing to report the same drop - so
/// [`Backend::went_offline`] guards the log line and nothing else. Returning early on a backend
/// that is not `Online` would leave a live watch behind whose sender keeps republishing the same
/// `Unreachable`; [`lost_the_server`] would then resolve on every poll and the `select!` would
/// spin. A health watch may never outlive the `Online` backend it was armed for.
///
/// Whether the backend went `Online → Offline` now ([`Backend::went_offline`]), which the
/// refresher's arm answers by preempting every live walk (MOD-37 M4 D3, R-46). A read's arm
/// discards it (review M1): its `Unreachable` may be pool load, not a lost server.
#[must_use = "an Online → Offline swap the refresher noticed must preempt the live walks (R-46)"]
fn go_offline(
    backend: &mut Backend,
    refresher: &mut Option<Refresher>,
    health: &mut Option<watch::Receiver<Option<StoreError>>>,
    listener: &mut HintSlot,
    why: &StoreError,
) -> bool {
    if let Some(previous) = refresher.take() {
        previous.abort();
    }
    *health = None;
    // MOD-43 M2 P7: the hint listener goes with the refresher, as unconditionally.
    listener.stop();
    if !backend.went_offline() {
        return false;
    }
    tracing::warn!(%why, "store unreachable; falling back to the mirror");
    true
}

/// The [`StoreError::Unreachable`] a served request met, if it met one: its own `Err`, the
/// re-read a persona import carries beside its report (R1 L-2 keeps the report, so that loss
/// arrives inside an `Ok`; R1 ADV-1), or the loss a batch stop carries beside its outcomes
/// (MOD-116 M3 T2). Any other failure is not a loss of the store.
fn lost_the_store(served: &StoreResult<StoreReply>) -> Option<&StoreError> {
    let err = match served {
        Err(err) => err,
        Ok(StoreReply::PersonaImports(imports)) => imports.personas.as_ref().err()?,
        // MOD-116 M3 T2 (M2 R1 carried): a batch stop keeps its outcomes and carries its loss.
        Ok(StoreReply::StopsWritten {
            lost: Some(err), ..
        }) => err,
        Ok(_) => return None,
    };
    matches!(err, StoreError::Unreachable(_)).then_some(err)
}

/// Resolves with the error when the refresher reports an unreachable server, and never otherwise.
///
/// Takes the receiver by value - `watch::Receiver` is `Clone` and a clone keeps the seen version -
/// so the `select!` arm's body is free to reassign the worker's own `health`.
///
/// Parks forever when there is no refresher and when its sender is gone, which leaves the arm
/// disabled rather than spinning on a closed channel. A pass that succeeded, or that failed for
/// any other reason, is not a signal: the loop keeps waiting.
async fn lost_the_server(health: Option<watch::Receiver<Option<StoreError>>>) -> StoreError {
    let Some(mut passes) = health else {
        return std::future::pending().await;
    };
    loop {
        if passes.changed().await.is_err() {
            return std::future::pending().await;
        }
        let lost = match &*passes.borrow() {
            Some(StoreError::Unreachable(why)) => Some(why.clone()),
            _ => None,
        };
        if let Some(why) = lost {
            return StoreError::Unreachable(why);
        }
    }
}

/// The hint listener's slot (MOD-43 M2 P7): whether this worker keeps one (`Started::hints`), the
/// sender it forwards on, and the task while one runs.
#[derive(Debug)]
struct HintSlot {
    /// `Started::hints`: `false` under `--demo` and the tests over a fixed backend.
    enabled: bool,
    /// The loop's end of the channel; held here so the loop's receiver never closes.
    tx: mpsc::UnboundedSender<Heard>,
    /// The running [`hints::listen`] task.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl HintSlot {
    const fn new(enabled: bool, tx: mpsc::UnboundedSender<Heard>) -> Self {
        Self {
            enabled,
            tx,
            task: None,
        }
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
        }
    }

    /// A slot that never starts a listener, for the tests that call `go_offline` directly.
    #[cfg(test)]
    fn off() -> Self {
        Self::new(false, mpsc::unbounded_channel().0)
    }

    /// Aborts the listener, if one runs. Its `LISTEN` connection closes with its pool.
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Resolves at the throttle's trailing edge, and never while it holds nothing.
async fn hint_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// One flush of the throttle (MOD-43 M2 P7): every item's frame to its Runs pane subscribers, and
/// every follower the batch names re-reads its step.
async fn flush_hints(
    batch: &HintBatch,
    runs: &RunRuntime,
    backend: &Backend,
    followers: &mut Followers,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    for frame in batch.frames() {
        runs.publish_hint(&frame);
    }
    if backend.writable().is_some() {
        let woken = followers.woken_by(batch);
        wake(backend, followers, &woken, tx).await;
    }
}

/// Re-reads each of `origins`' followed step from the first `seq` its replay lacks, inline: one
/// indexed read each, and inline keeps one step's tails in order (MOD-43 M2 P8).
///
/// A frame goes out when a row is new, the status moved or the follow ends; a step that rested
/// or is gone ends its follow. A failed read is logged and tried again on the next wake: a lost
/// server is the refresher's to notice.
async fn wake(
    backend: &Backend,
    followers: &mut Followers,
    origins: &[Origin],
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    for origin in origins {
        let Some(follower) = followers.get_mut(origin) else {
            continue;
        };
        let (step, seq) = (follower.step, follower.seq);
        let (events, live) = match backend.step_tail(step, follower.next).await {
            Ok(Some(tail)) => match follower.answer(tail, tokio::time::Instant::now()) {
                Some(frame) => frame,
                None => continue,
            },
            Ok(None) => (Vec::new(), false),
            Err(err) => {
                tracing::warn!(%err, %step, "a followed step was not re-read; trying again");
                continue;
            }
        };
        if !live {
            followers.remove(origin);
        }
        let _ = tx.send(ReplyEnvelope {
            seq,
            origin: origin.clone(),
            reply: StoreReply::StepTail {
                step_id: step,
                events,
                live,
            },
        });
    }
}

/// Every follower re-reads its step and sends (MOD-43 M2 P-FC 2, R1b): the backend came back
/// online or the listener (re)connected, so whatever moved meanwhile was not heard, and a
/// follower parked while offline catches up. Nothing while no backend is writable. The poll
/// restarts from this read, which is the one it would have made.
async fn catch_up(
    backend: &Backend,
    followers: &mut Followers,
    follow_poll: &mut tokio::time::Interval,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    followers.forget_states();
    if backend.writable().is_some() && !followers.is_empty() {
        let origins = followers.origins();
        wake(backend, followers, &origins, tx).await;
        follow_poll.reset();
    }
}

/// Ends every follow with its last frame, `live: false` (MOD-43 M2 P8): the server is being left
/// (`SetDsn`, the shutdown). Going offline parks the followers instead (R1b).
fn end_follows(followers: &mut Followers, tx: &mpsc::UnboundedSender<ReplyEnvelope>) {
    for (origin, seq, step_id) in followers.end_all() {
        let _ = tx.send(ReplyEnvelope {
            seq,
            origin,
            reply: StoreReply::StepTail {
                step_id,
                events: Vec::new(),
                live: false,
            },
        });
    }
}

/// The refresher for an online backend, or `None` for any other (blueprint D.2).
fn spawn_refresher(
    backend: &Backend,
    projects: &watch::Sender<Vec<ProjectId>>,
    settings: RefreshSettings,
) -> Option<Refresher> {
    let pg = backend.writable()?;
    let cache = backend.cache()?;
    Some(Refresher::spawn(
        pg.pool().clone(),
        cache.clone(),
        projects.subscribe(),
        settings,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::fixtures::{DemoData, demo_data, ids};
    use htui_core::model::{BoxId, ItemState, NewItem, OsFamily, Status};
    use htui_core::store::MemStore;
    use htui_store::{CacheStore, Identity};
    use htui_worker::{WaitingReason, WaitingRow};

    fn demo() -> Backend {
        Backend::memory(MemStore::demo())
    }

    /// A worker over a backend that never connects, plus the two channel ends the UI holds.
    fn detached(
        backend: Backend,
    ) -> (
        mpsc::UnboundedSender<RequestEnvelope>,
        mpsc::UnboundedReceiver<ReplyEnvelope>,
        tokio::task::JoinHandle<()>,
    ) {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, rep_rx) = mpsc::unbounded_channel();
        let worker = spawn(Started::detached(backend), req_rx, rep_tx);
        (req_tx, rep_rx, worker)
    }

    /// One request through a spawned worker, and its reply.
    async fn round_trip(
        tx: &mpsc::UnboundedSender<RequestEnvelope>,
        rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
        request: StoreRequest,
    ) -> StoreReply {
        tx.send(RequestEnvelope {
            seq: 0,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
        rx.recv().await.expect("the worker answers").reply
    }

    async fn platform_scope(backend: &Backend) -> Scope {
        let StoreReply::Workspaces(workspaces) = serve(backend, &StoreRequest::Workspaces).await
        else {
            panic!("workspaces answered with the wrong variant")
        };
        let platform = workspaces
            .iter()
            .find(|w| w.slug == "platform")
            .expect("the demo fixture holds the `platform` workspace");
        Scope::from_workspace(platform)
    }

    /// MOD-64 D231, D232 (review 5): the loop hands a search to the concepts runtime and answers
    /// the next request while the search is still running; the search's error comes back in its
    /// own reply, never `Failed`. The fake index waits a (paused-clock) second first: had the loop
    /// served it inline, that second would pass before `BoxInfo` was read, and the search would
    /// answer first.
    #[tokio::test(start_paused = true)]
    async fn the_loop_serves_a_search_off_the_loop_and_never_as_failed() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let message = "qdrant: query: refused";
        let index = concepts_worker::MemIndex::new()
            .delayed(std::time::Duration::from_secs(1))
            .failing(message);
        let (tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rx) = mpsc::unbounded_channel();
        let _worker = spawn_with_concepts(
            Started::detached(backend),
            req_rx,
            rep_tx,
            AgentRuntime::production(),
            RunRuntime::production(),
            ConceptsRuntime::new(Arc::new(index)),
            None,
        );
        let query = crate::concepts::query("anything", scope.project_ids, false, 10);
        for (seq, request) in [
            (
                1,
                StoreRequest::SearchConcepts {
                    query: query.clone(),
                    scope_row_of: None,
                    workspace: scope.workspace_id,
                },
            ),
            (2, StoreRequest::BoxInfo),
        ] {
            tx.send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
        }

        let first = rx.recv().await.expect("the worker answers");
        assert_eq!(first.seq, 2, "BoxInfo is answered while the search runs");
        assert!(
            matches!(first.reply, StoreReply::BoxInfo(_)),
            "{:?}",
            first.reply
        );
        let second = rx.recv().await.expect("the search answers");
        assert_eq!(second.seq, 1);
        let StoreReply::Concepts(concepts) = &second.reply else {
            panic!(
                "the search is answered in its own variant: {:?}",
                second.reply
            )
        };
        let ConceptsReply::Hits {
            query: echoed,
            scope_row_of: None,
            outcome: Err(error),
        } = concepts.as_ref()
        else {
            panic!("the failing index's search fails: {concepts:?}")
        };
        assert_eq!(echoed, &query);
        assert_eq!(error, message);
    }

    /// MOD-160 D9 (blueprint P-8): the loop hands a Qdrant probe to the concepts runtime and
    /// answers the next request while the probe still runs. The fake index waits a (paused-clock)
    /// second first: had the loop probed inline, `BoxInfo` would be answered second.
    #[tokio::test(start_paused = true)]
    async fn the_loop_answers_while_a_qdrant_probe_runs() {
        let check = concepts_worker::QdrantCheck::Unavailable("cannot reach Qdrant".to_owned());
        let index = concepts_worker::MemIndex::new()
            .delayed(std::time::Duration::from_secs(1))
            .with_check(check.clone());
        let (tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rx) = mpsc::unbounded_channel();
        let _worker = spawn_with_concepts(
            Started::detached(demo()),
            req_rx,
            rep_tx,
            AgentRuntime::production(),
            RunRuntime::production(),
            ConceptsRuntime::new(Arc::new(index)),
            None,
        );
        for (seq, request) in [(1, StoreRequest::ProbeQdrant), (2, StoreRequest::BoxInfo)] {
            tx.send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
        }

        let first = rx.recv().await.expect("the worker answers");
        assert_eq!(first.seq, 2, "BoxInfo is answered while the probe runs");
        assert!(
            matches!(first.reply, StoreReply::BoxInfo(_)),
            "{:?}",
            first.reply
        );
        let second = rx.recv().await.expect("the probe answers");
        assert_eq!(second.seq, 1);
        assert!(
            matches!(&second.reply, StoreReply::QdrantProbe(Some(said)) if *said == check),
            "{:?}",
            second.reply
        );
    }

    /// MOD-160 D9: without a concepts runtime (the harness, `--demo`) a probe answers "nothing
    /// probed", never `Failed`.
    #[tokio::test]
    async fn without_a_runtime_a_probe_answers_nothing_probed() {
        let reply = serve(&demo(), &StoreRequest::ProbeQdrant).await;
        assert!(matches!(reply, StoreReply::QdrantProbe(None)), "{reply:?}");
    }

    /// An index that counts the URL changes the loop tells it (MOD-160 D5).
    #[derive(Default)]
    struct UrlChanges(std::sync::atomic::AtomicUsize);

    impl UrlChanges {
        fn seen(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl concepts_worker::ConceptIndex for UrlChanges {
        fn search(
            &self,
            _: concepts_worker::SearchIn,
            _: SearchQuery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<htui_store::vector::Hit>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn sync(
            &self,
            _: Backend,
            _: htui_core::model::IndexedCollection,
            _: Scope,
            _: Box<dyn concepts_worker::DeleteGuardDyn>,
        ) -> futures::future::BoxFuture<'_, Result<htui_store::vector_sync::SyncReport, String>>
        {
            Box::pin(async { Ok(Default::default()) })
        }
        fn url_changed(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// MOD-160 D5 (blueprint P-2): every URL write or clear the loop serves tells the concepts
    /// index to read its offer again, whatever the write answered (here `--demo` refuses each);
    /// any other request does not.
    #[tokio::test]
    async fn a_qdrant_url_write_tells_the_index_to_reread() {
        let index = Arc::new(UrlChanges::default());
        let (tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rx) = mpsc::unbounded_channel();
        let _worker = spawn_with_concepts(
            Started::detached(demo()),
            req_rx,
            rep_tx,
            AgentRuntime::production(),
            RunRuntime::production(),
            ConceptsRuntime::new(index.clone()),
            None,
        );
        let url = htui_core::qdrant::QdrantUrl::parse("http://qdrant:6334").expect("a URL");

        let reply = round_trip(
            &tx,
            &mut rx,
            StoreRequest::SetQdrantUrl {
                url,
                expected: None,
            },
        )
        .await;
        let StoreReply::Failed { message, .. } = &reply else {
            panic!("`--demo` refuses the write: {reply:?}")
        };
        assert_eq!(message, secrets_settings::DEMO_SESSION);
        assert_eq!(index.seen(), 1);
        for request in [
            StoreRequest::QdrantInfo,
            StoreRequest::BoxInfo,
            StoreRequest::ClearQdrantApiKey,
        ] {
            round_trip(&tx, &mut rx, request).await;
        }
        assert_eq!(index.seen(), 1, "only a URL write re-reads");
        round_trip(
            &tx,
            &mut rx,
            StoreRequest::ClearQdrantUrl {
                expected: Utc::now(),
            },
        )
        .await;
        round_trip(&tx, &mut rx, StoreRequest::AdoptOldQdrantUrl).await;
        assert_eq!(index.seen(), 3);
    }

    /// MOD-160 D5: the requests that move the `qdrant_url` row, and only those.
    #[test]
    fn exactly_the_url_writes_change_the_qdrant_url() {
        let url = htui_core::qdrant::QdrantUrl::parse("http://qdrant:6334").expect("a URL");
        for request in [
            StoreRequest::SetQdrantUrl {
                url,
                expected: None,
            },
            StoreRequest::ClearQdrantUrl {
                expected: Utc::now(),
            },
            StoreRequest::AdoptOldQdrantUrl,
        ] {
            assert!(request.changes_qdrant_url(), "{request:?}");
        }
        for request in [
            StoreRequest::QdrantInfo,
            StoreRequest::ClearQdrantApiKey,
            StoreRequest::DiscardOldQdrantUrl,
            StoreRequest::QdrantOldUrlCheck,
            StoreRequest::BoxInfo,
        ] {
            assert!(!request.changes_qdrant_url(), "{request:?}");
        }
    }

    /// An index that records whether each publish handed it a store (MOD-158 D6).
    #[derive(Default)]
    struct Publishes(std::sync::Mutex<Vec<bool>>);

    impl Publishes {
        fn seen(&self) -> Vec<bool> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl concepts_worker::ConceptIndex for Publishes {
        fn search(
            &self,
            _: concepts_worker::SearchIn,
            _: SearchQuery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<htui_store::vector::Hit>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn sync(
            &self,
            _: Backend,
            _: htui_core::model::IndexedCollection,
            _: Scope,
            _: Box<dyn concepts_worker::DeleteGuardDyn>,
        ) -> futures::future::BoxFuture<'_, Result<htui_store::vector_sync::SyncReport, String>>
        {
            Box::pin(async { Ok(Default::default()) })
        }
        fn publish(&self, store: Option<Arc<dyn concepts_worker::UrlRow>>) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(store.is_some());
        }
    }

    /// MOD-43 M2 P8, P11: a replay opened from the demo store is answered once and never
    /// followed: only a step read from a server is, so no `StepTail` comes within the backstop's
    /// period and a half. Real time: the loop's other tickers run beside it.
    #[tokio::test]
    async fn a_memory_replay_registers_no_follower() {
        let (req_tx, mut rep_rx, worker) = detached(demo());
        let reply = round_trip(
            &req_tx,
            &mut rep_rx,
            StoreRequest::StepEvents(ids::STEP_PLAN),
        )
        .await;
        assert!(
            matches!(
                reply,
                StoreReply::StepEvents { step_id, events: Some(_) } if step_id == ids::STEP_PLAN
            ),
            "{reply:?}"
        );
        let quiet = tokio::time::Instant::now() + FOLLOW_POLL + FOLLOW_POLL / 2;
        while let Ok(Some(answer)) = tokio::time::timeout_at(quiet, rep_rx.recv()).await {
            assert!(
                !matches!(answer.reply, StoreReply::StepTail { .. }),
                "a memory replay is not followed: {answer:?}"
            );
        }
        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    /// MOD-43 M2 R1b (finding 4): a lost server parks the followers instead of ending them, and
    /// the `Online` that follows catches each one up.
    ///
    /// Over a demo database whose `RUN_2` another box holds (a lease an hour out, so the fake
    /// runtime's sweep never adopts it) with its one step `running`. The loop opens the replay,
    /// then the backend is swapped for a server nothing listens on (`ConnEvent::Online` over a
    /// lazy pool), and a read that meets it drops the backend to the mirror. No `StepTail` comes
    /// meanwhile, least of all a `live: false` one. A row lands on the real server, and the
    /// `Online` back to it sends the replay that row before the loop answers anything after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_server_parks_its_followers_and_the_next_online_catches_them_up() {
        use htui_agent::registry::DriverFactory;
        use htui_core::model::{EventKind, EventRole, SessionEvent};
        use htui_core::store::StepFence;
        use htui_orch::fake::{FakeIsolator, FakeVerifier};

        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
        let step = ids::STEP_R2_PRD;
        let replay = Origin::Tab(crate::ui::tabs::chat::ChatTab::ID);

        let Some(db) = htui_store::testkit::demo_db().await else {
            return;
        };
        let _keyring = htui_store::testkit::mock_keyring().await;
        // Box B, which holds the run.
        let b_root = tempfile::tempdir().expect("a throwaway config root");
        let b_identity = htui_store::identity::load_or_mint(b_root.path()).expect("mint box.toml");
        let b = PgStore::connect(&db.url, &b_identity)
            .await
            .expect("the second client connects")
            .store;
        let owner = uuid::Uuid::new_v4();
        sqlx::query(
            "UPDATE run SET status = 'running', executing_box_id = $2, lease_box_id = $2, \
                            lease_owner = $3, lease_expires_at = now() + interval '1 hour', \
                            started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(ids::RUN_2.as_uuid())
        .bind(b.this_box().as_uuid())
        .bind(owner)
        .execute(&db.pool)
        .await
        .expect("B holds the run");
        sqlx::query(
            "UPDATE run_step SET status = 'running', started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(step.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the step runs on B");

        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "follow-park", PgStore::schema_version())
            .await
            .expect("open a throwaway mirror");
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg: db.store.clone(),
            cache: cache.clone(),
        });
        started.reconnect = None;
        let events_tx = started.events_tx.clone();
        let runs = RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()),
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        );
        let worker = spawn_with_runtimes(
            started,
            req_rx,
            rep_tx,
            AgentRuntime::new(DriverFactory::new()),
            runs,
        );

        // Sends `request` at a new `seq`; its reply, and every other reply that came first.
        let mut next_seq = 0;
        let mut ask = async |origin: Origin, request: StoreRequest| {
            next_seq += 1;
            let seq = next_seq;
            req_tx
                .send(RequestEnvelope {
                    seq,
                    origin: origin.clone(),
                    request,
                })
                .expect("the worker is alive");
            let mut before = Vec::new();
            loop {
                let reply = tokio::time::timeout(PATIENCE, rep_rx.recv())
                    .await
                    .expect("the worker answers in time")
                    .expect("the worker is alive");
                if reply.seq == seq && reply.origin == origin {
                    return (seq, reply.reply, before);
                }
                before.push(reply);
            }
        };
        let tails = |replies: &[ReplyEnvelope], seq: u64| -> Vec<(Vec<i32>, bool)> {
            replies
                .iter()
                .filter(|reply| reply.seq == seq && reply.origin == replay)
                .filter_map(|reply| match &reply.reply {
                    StoreReply::StepTail {
                        step_id,
                        events,
                        live,
                    } if *step_id == step => {
                        Some((events.iter().map(|row| row.seq).collect(), *live))
                    }
                    _ => None,
                })
                .collect()
        };

        // The replay opens and the follow's first tail answers it (P-FC 2).
        let (replay_seq, opened, _) = ask(replay.clone(), StoreRequest::StepEvents(step)).await;
        assert!(
            matches!(opened, StoreReply::StepEvents { step_id, .. } if step_id == step),
            "{opened:?}"
        );
        let (_, _, seen) = ask(Origin::App, StoreRequest::StoreState).await;
        assert_eq!(tails(&seen, replay_seq), vec![(vec![], true)]);

        // The server goes: `Online` over one nothing listens on, then a read that meets it.
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let gone = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        events_tx
            .send((connect::LAUNCH_GENERATION, ConnEvent::Online(gone)))
            .await
            .expect("the worker is alive");
        let mut meanwhile = Vec::new();
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let (_, _, seen) = ask(Origin::App, StoreRequest::Workspaces).await;
            meanwhile.extend(seen);
            let (_, state, seen) = ask(Origin::App, StoreRequest::StoreState).await;
            meanwhile.extend(seen);
            let StoreReply::StoreState { label, .. } = state else {
                panic!("wrong reply variant: {state:?}")
            };
            if label.starts_with("offline") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the backend never went offline: {label}"
            );
        }
        // A backstop period and a half offline: the follower is parked, not ended or read.
        tokio::time::sleep(FOLLOW_POLL + FOLLOW_POLL / 2).await;
        let (_, _, seen) = ask(Origin::App, StoreRequest::StoreState).await;
        meanwhile.extend(seen);
        assert!(
            tails(&meanwhile, replay_seq).iter().all(|(_, live)| *live),
            "going offline ends no follow: {meanwhile:?}"
        );

        // B writes a row while A is away, and A comes back to the real server.
        let row = SessionEvent {
            run_step_id: step,
            seq: 0,
            turn: 0,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: serde_json::json!({ "text": "while you were away" }),
            raw: None,
            at: Utc::now(),
        };
        assert_eq!(
            b.append_events(StepFence::Lease(owner), &[row])
                .await
                .expect("B's fenced append lands"),
            1
        );
        events_tx
            .send((
                connect::LAUNCH_GENERATION,
                ConnEvent::Online(db.store.clone()),
            ))
            .await
            .expect("the worker is alive");
        // `select!` picks at random between the event and a request: ask until the event was
        // taken. Its arm catches the followers up inline, so the tail precedes that answer.
        let mut back = Vec::new();
        loop {
            let (_, state, seen) = ask(Origin::App, StoreRequest::StoreState).await;
            back.extend(seen);
            let StoreReply::StoreState { label, .. } = state else {
                panic!("wrong reply variant: {state:?}")
            };
            if label == "online" {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline + PATIENCE,
                "the backend never came back: {label}"
            );
        }
        assert_eq!(
            tails(&back, replay_seq),
            vec![(vec![0], true)],
            "the parked follower catches up at the `Online`: {back:?}"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
        b.close().await;
        db.drop_db().await;
    }

    /// MOD-158 D6, blueprint P-2: the loop publishes the store it serves at the top of every
    /// iteration, so the concepts index reads the `qdrant_url` row through the server the loop is
    /// on, and through none once that server is lost.
    #[tokio::test]
    async fn the_loop_publishes_its_writable_store_to_the_concepts_index() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "concepts-publish", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let index = Arc::new(Publishes::default());
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg,
            cache: cache.clone(),
        });
        started.reconnect = None;
        let worker = spawn_with_concepts(
            started,
            req_rx,
            rep_tx,
            AgentRuntime::production(),
            RunRuntime::production(),
            ConceptsRuntime::new(index.clone()),
            None,
        );

        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await;
        assert_eq!(
            index.seen().first(),
            Some(&true),
            "published before the first request"
        );
        // The read that notices the server is gone swaps the backend onto the mirror.
        round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await;
        assert_eq!(
            index.seen().last(),
            Some(&false),
            "offline, nothing is published: {:?}",
            index.seen()
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
    }

    /// MOD-49 review M-1: a listing that hangs (a dead mount) is answered as refused once its
    /// bound passes, naming the path as typed. The fake lister blocks until the test releases it,
    /// so the runtime's shutdown doesn't wait on it.
    #[tokio::test]
    async fn a_listing_that_does_not_answer_in_time_is_refused_by_its_path() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let err = list_dir_within(
            "/mnt/hung",
            false,
            std::time::Duration::from_millis(20),
            move |path, _, _| {
                let _ = held.recv();
                Err(RootRefusal::Missing(path.to_path_buf()))
            },
        )
        .await
        .expect_err("a hung listing is refused");
        let _ = release.send(());

        let StoreReply::Failed { request, message } = failed(LIST_DIR, &err) else {
            panic!("a refusal renders as `Failed`")
        };
        assert_eq!(request, LIST_DIR);
        assert!(
            message.contains("`/mnt/hung`") && message.contains("did not answer"),
            "the refusal names the path as typed and says why: {message}"
        );
    }

    /// The bounded helper answers a listing that is in time exactly as before.
    #[tokio::test]
    async fn a_listing_within_its_bound_is_answered() {
        let dir = tempfile::tempdir().expect("a throwaway directory");
        std::fs::create_dir(dir.path().join("alpha")).expect("the directory is created");
        let typed = dir.path().display().to_string();

        let reply = list_dir_within(&typed, false, LIST_TIMEOUT, list_dirs)
            .await
            .expect("a real directory is listed");
        let StoreReply::DirListing(listing) = reply else {
            panic!("a listing answers `DirListing`: {reply:?}")
        };
        assert_eq!(listing.path, typed);
        assert_eq!(listing.entries.len(), 1);
    }

    /// MOD-49 review M-1: the loop answers a listing from its own task, addressed to the request
    /// that asked (its `seq` and `origin`), beside the requests that follow it.
    #[tokio::test]
    async fn the_loop_answers_a_listing_at_its_own_address() {
        let dir = tempfile::tempdir().expect("a throwaway directory");
        let (tx, mut rx, _worker) = detached(demo());
        for (seq, request) in [
            (
                7,
                StoreRequest::ListDir {
                    path: dir.path().display().to_string(),
                    show_hidden: false,
                },
            ),
            (8, StoreRequest::BoxInfo),
        ] {
            tx.send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
        }

        let mut replies = Vec::new();
        for _ in 0..2 {
            replies.push(rx.recv().await.expect("the worker answers"));
        }
        replies.sort_by_key(|reply| reply.seq);
        assert!(
            matches!(
                &replies[0],
                ReplyEnvelope {
                    seq: 7,
                    origin: Origin::App,
                    reply: StoreReply::DirListing(_)
                }
            ),
            "{:?}",
            replies[0]
        );
        assert!(
            matches!(&replies[1].reply, StoreReply::BoxInfo(_)),
            "{:?}",
            replies[1]
        );
    }

    #[tokio::test]
    async fn serve_workspaces_lists_the_demo_hierarchy() {
        let backend = demo();
        let StoreReply::Workspaces(workspaces) = serve(&backend, &StoreRequest::Workspaces).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(workspaces.len(), 2);
        assert_eq!(workspaces[0].name, "Graphics");
        assert_eq!(workspaces[1].name, "Platform");
        assert_eq!(workspaces[1].projects.len(), 2);
    }

    #[tokio::test]
    async fn serve_box_info_answers_this_box() {
        let backend = demo();
        let StoreReply::BoxInfo(info) = serve(&backend, &StoreRequest::BoxInfo).await else {
            panic!("wrong reply variant")
        };
        assert_eq!(
            info.expect("the demo fixture registers this box").hostname,
            "DESKTOP-HTUI"
        );
    }

    /// MOD-69 plan D6, blueprint H-5, MOD-144: over the demo's Platform scope three runs are
    /// active: `RUN_2` (FEAT-3, queued) and `RUN_4` (FEAT-1, running) own no row, and `RUN_5`
    /// (TOOL-1, needs you, parked with no step) owns TOOL-1's resume row. `htui` FEAT-2 (blocked,
    /// no run) is the Reopen row. MOD-135 S11: `htui` ANA-1 (`RUN_3`) and `agy` ANA-1 (`RUN_7`),
    /// open over a `done` run with no record, are `close-out` rows over their done runs, which
    /// are not active. Each row is since its item's or run's last change (MOD-92 D5).
    #[tokio::test]
    async fn serve_waiting_reads_the_demo_platform() {
        let feat_2 = demo_data()
            .items
            .into_iter()
            .find(|item| item.id == ids::HTUI_FEAT_2)
            .expect("the demo holds FEAT-2");
        let tool_1_run = demo_data()
            .runs
            .into_iter()
            .find(|run| run.id == ids::RUN_5)
            .expect("the demo holds RUN_5");
        let done_at = |id| {
            demo_data()
                .runs
                .into_iter()
                .find(|run| run.id == id)
                .expect("the demo holds the done run")
                .updated_at
        };
        let close_out = |item, project, display_key: &str, run| WaitingRow {
            item,
            item_key: "ANA-1".into(),
            project,
            display_key: display_key.into(),
            run: Some(run),
            step: None,
            step_label: String::new(),
            reason: WaitingReason::CloseOut,
            text: "finished: close it out".into(),
            since: done_at(run),
        };
        let backend = demo();
        let scope = platform_scope(&backend).await;
        assert_eq!(
            StoreRequest::Waiting {
                scope: scope.clone()
            }
            .name(),
            "waiting"
        );
        let asked = scope.clone();
        let StoreReply::Waiting {
            scope: answered,
            view,
        } = serve(&backend, &StoreRequest::Waiting { scope }).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(
            answered, asked,
            "the reply names the scope it read (review M1)"
        );
        assert_eq!(view.working, 2, "RUN_2 and RUN_4 are active and own no row");
        assert!(view.permissions_known, "a Memory backend has a writer");
        assert!(!view.offline, "a Memory backend is not offline");
        assert_eq!(
            view.rows,
            vec![
                close_out(ids::HTUI_ANA_1, ids::PROJECT_HTUI, "htui:ANA-1", ids::RUN_3),
                WaitingRow {
                    item: ids::HTUI_FEAT_2,
                    item_key: "FEAT-2".into(),
                    project: ids::PROJECT_HTUI,
                    // MOD-147 D11: Platform's members are seeded alike, so every prefix is shared.
                    display_key: "htui:FEAT-2".into(),
                    run: None,
                    step: None,
                    step_label: String::new(),
                    reason: WaitingReason::Unblock,
                    text: "blocked, no active run: u reopens it".into(),
                    since: feat_2.updated_at,
                },
                WaitingRow {
                    item: ids::HTUI_TOOL_1,
                    item_key: "TOOL-1".into(),
                    project: ids::PROJECT_HTUI,
                    display_key: "htui:TOOL-1".into(),
                    run: Some(ids::RUN_5),
                    step: None,
                    step_label: String::new(),
                    reason: WaitingReason::Unblock,
                    text: "parked by an interrupted command: u resumes it".into(),
                    since: tool_1_run.updated_at,
                },
                close_out(ids::AGY_ANA_1, ids::PROJECT_AGY, "agy:ANA-1", ids::RUN_7),
            ]
        );
    }

    /// A `WS` item minted on Platform's scope row, its run (`workspace_id` `None`, filled by the
    /// store, MOD-147 D8) claimed and its first step parked at its gate, as the engine leaves one.
    async fn park_a_workspace_gate(store: &MemStore) -> (ItemId, StepId) {
        let item = store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_SCOPE_PLATFORM,
                kind_id: ids::KIND_SCOPE_PLATFORM_WS,
                title: "spans the workspace".to_owned(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the mint lands")
            .id;
        let snapshot = store
            .run(ids::RUN_1)
            .await
            .expect("run")
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_1 carries a snapshot");
        let at = Utc::now();
        let owner = uuid::Uuid::now_v7();
        let run = store
            .create_run(htui_core::model::NewRun {
                id: htui_core::model::RunId::new(),
                project_id: ids::PROJECT_SCOPE_PLATFORM,
                item_id: item,
                mode: htui_core::model::RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot"),
                repo_scope: Vec::new(),
                queued_at: at,
                batch_id: None,
                workspace_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            })
            .await
            .expect("create_run")
            .id;
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, at, chrono::TimeDelta::minutes(30))
                .await
                .expect("claim_run"),
            htui_core::model::Claim::Admitted
        );
        let step = store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "prd".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: htui_core::model::StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create_step")
            .id;
        assert!(
            store
                .transition_step(
                    step,
                    htui_core::model::StepStatus::Pending,
                    htui_core::model::StepStatus::Running,
                    at
                )
                .await
                .expect("transition_step")
        );
        assert_eq!(
            store
                .park_step(htui_core::store::StepFence::Lease(owner), step)
                .await
                .expect("park_step"),
            htui_core::store::ParkOutcome::Parked
        );
        (item, step)
    }

    /// MOD-147 D10: the waiting reads cover the workspace's own items, listed first (the scope
    /// row sits at index 0 of the read scope), while the reply still names the asked scope, so the
    /// top bar adopts it (`app/update.rs`'s `*scope == self.scope`). D11: `WS` is the scope row's
    /// alone, so its key prints bare.
    #[tokio::test]
    async fn serve_waiting_lists_the_scope_rows_items_first() {
        let store = MemStore::demo();
        let (item, step) = park_a_workspace_gate(&store).await;
        let backend = Backend::memory(store);
        let asked = platform_scope(&backend).await;
        assert!(
            !asked.contains(ids::PROJECT_SCOPE_PLATFORM),
            "the asked scope never holds the scope row"
        );
        let StoreReply::Waiting {
            scope: answered,
            view,
        } = serve(
            &backend,
            &StoreRequest::Waiting {
                scope: asked.clone(),
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(answered, asked, "the reply names the asked scope");
        let first = &view.rows[0];
        assert_eq!(first.item, item);
        assert_eq!(first.step, Some(step));
        assert_eq!(first.reason, WaitingReason::Gate);
        assert_eq!(first.project, ids::PROJECT_SCOPE_PLATFORM);
        assert_eq!(first.item_key, "WS-1");
        assert_eq!(first.display_key, "WS-1");
        let keys: Vec<&str> = view
            .rows
            .iter()
            .map(|row| row.display_key.as_str())
            .collect();
        // MOD-135 S11: the demo's `ANA-1`s (htui `RUN_3`, agy `RUN_7`, both `done`) wait for
        // their close-out.
        assert_eq!(
            keys,
            [
                "WS-1",
                "htui:ANA-1",
                "htui:FEAT-2",
                "htui:TOOL-1",
                "agy:ANA-1"
            ]
        );
        assert_eq!(view.working, 2, "the parked WS run owns its row");
    }

    #[tokio::test]
    async fn serve_items_returns_the_scope_in_store_order() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let StoreReply::Items { items, scope_row } = serve(
            &backend,
            &StoreRequest::Items {
                scope,
                filter: ItemFilter::default(),
                ready_here: false,
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(
            items.len(),
            11,
            "eight htui items plus three agy items; the demo seeds no scope-row item"
        );
        assert_eq!(items[0].key, "ANA-1");
        assert_eq!(
            scope_row.map(|row| row.project_id),
            Some(ids::PROJECT_SCOPE_PLATFORM)
        );
    }

    /// The scope row as the Backlog's group: `@platform`, the workspace's name, position 0.
    fn platform_row() -> ProjectRef {
        ProjectRef {
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            slug: "@platform".to_owned(),
            name: "Platform".to_owned(),
            position: 0,
        }
    }

    /// One `Items` read through `serve`, unwrapped with its scope row.
    async fn items_and_row(
        backend: &Backend,
        scope: Scope,
        filter: ItemFilter,
    ) -> (Vec<ItemSummary>, Option<ProjectRef>) {
        let reply = serve(
            backend,
            &StoreRequest::Items {
                scope,
                filter,
                ready_here: false,
            },
        )
        .await;
        let StoreReply::Items { items, scope_row } = reply else {
            panic!("wrong reply variant: {reply:?}")
        };
        (items, scope_row)
    }

    /// MOD-147 M3 D1, D2: the read covers the workspace's scope row, its items listed first, and
    /// the reply names the row, while the asked scope never holds it.
    #[tokio::test]
    async fn items_cover_the_scope_row_first_and_name_it() {
        let store = MemStore::demo();
        let (ws_1, _) = park_a_workspace_gate(&store).await;
        let backend = Backend::memory(store);
        let scope = platform_scope(&backend).await;
        assert!(!scope.contains(ids::PROJECT_SCOPE_PLATFORM));
        let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
        assert_eq!(items.len(), 12, "the eleven members' items and WS-1");
        assert_eq!((items[0].id, items[0].key.as_str()), (ws_1, "WS-1"));
        assert_eq!(scope_row, Some(platform_row()));
    }

    /// D1: a project facet without the scope row leaves its items out (every backend intersects
    /// the facet with the scope); the reply still names the row, so the group is drawn.
    #[tokio::test]
    async fn a_project_facet_leaves_the_scope_rows_items_out() {
        let store = MemStore::demo();
        park_a_workspace_gate(&store).await;
        let backend = Backend::memory(store);
        let scope = platform_scope(&backend).await;
        let (items, scope_row) = items_and_row(
            &backend,
            scope,
            ItemFilter {
                project_ids: Some(vec![ids::PROJECT_HTUI]),
                ..ItemFilter::default()
            },
        )
        .await;
        assert!(!items.is_empty());
        assert!(
            items
                .iter()
                .all(|item| item.project_id == ids::PROJECT_HTUI),
            "{items:?}"
        );
        assert_eq!(scope_row, Some(platform_row()));
    }

    /// D1: the nil startup scope asks for no scope row and answers none.
    #[tokio::test]
    async fn a_nil_workspace_answers_no_scope_row() {
        let backend = demo();
        let nil = Scope {
            workspace_id: WorkspaceId::default(),
            project_ids: vec![ids::PROJECT_HTUI],
        };
        let (items, scope_row) = items_and_row(&backend, nil, ItemFilter::default()).await;
        assert!(!items.is_empty());
        assert_eq!(scope_row, None);
    }

    /// D1, D2 offline: the mirror answers the same scope row (`seed_mirror` writes `project` with
    /// its `owner_workspace_id`, no item), so the empty workspace group is still drawn.
    #[tokio::test]
    async fn offline_items_name_the_mirrored_scope_row() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "items-scope-row-offline", 1)
            .await
            .expect("open a throwaway mirror");
        htui_store::testkit::seed_mirror(&cache, &demo_data())
            .await
            .expect("the mirror is seeded");
        let backend = Backend::Offline { cache, since: None };
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
        assert!(items.is_empty(), "the mirror holds no item");
        assert_eq!(scope_row, Some(platform_row()));
    }

    /// MOD-147 M3 review L5: a refused scope-row lookup (here the mirrored row's id is not a
    /// uuid) costs the group, not the Backlog: the members are read alone (the demo's member items,
    /// seeded into the mirror, all come back) and no row is named.
    #[tokio::test]
    async fn a_refused_scope_row_lookup_still_lists_the_members() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "items-scope-row-refused", 1)
            .await
            .expect("open a throwaway mirror");
        htui_store::testkit::seed_mirror(&cache, &demo_data())
            .await
            .expect("the mirror is seeded");
        let file = cache.dir().join(htui_store::cache::CACHE_FILE);
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", file.display()))
            .await
            .expect("open the mirror's file");
        sqlx::query("UPDATE project SET id = 'not-a-uuid' WHERE owner_workspace_id = ?")
            .bind(ids::WORKSPACE_PLATFORM.to_string())
            .execute(&pool)
            .await
            .expect("break the scope row");
        let demo = demo_data();
        for item in &demo.items {
            sqlx::query(
                "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, body, \
                                   status, priority, required_tags, touched_paths, step_graph_id, \
                                   version, created_by, created_at, updated_at, closed_at, resolution) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(item.id.to_string())
            .bind(item.project_id.to_string())
            .bind(item.kind_id.to_string())
            .bind(&item.key_prefix)
            .bind(i64::from(item.key_number))
            .bind(&item.key)
            .bind(&item.title)
            .bind(&item.body)
            .bind(item.status.as_str())
            .bind(i64::from(item.priority))
            .bind(serde_json::to_string(&item.required_tags).expect("tags serialise"))
            .bind(serde_json::to_string(&item.touched_paths).expect("paths serialise"))
            .bind(item.step_graph_id.map(|id| id.to_string()))
            .bind(i64::from(item.version))
            .bind(item.created_by.to_string())
            .bind(item.created_at.timestamp_micros())
            .bind(item.updated_at.timestamp_micros())
            .bind(item.closed_at.map(|at| at.timestamp_micros()))
            .bind(item.resolution.map(|r| r.as_str()))
            .execute(&pool)
            .await
            .expect("a mirror item row");
        }
        pool.close().await;
        let backend = Backend::Offline { cache, since: None };
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        assert!(
            backend.scope_project(scope.workspace_id).await.is_err(),
            "the lookup is refused"
        );
        let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
        let members = [ids::PROJECT_HTUI, ids::PROJECT_AGY];
        assert_eq!(
            items.len(),
            demo.items
                .iter()
                .filter(|i| members.contains(&i.project_id))
                .count(),
            "every member item is still listed"
        );
        assert!(!items.is_empty(), "the demo's member items are mirrored");
        assert!(items.iter().all(|i| members.contains(&i.project_id)));
        assert_eq!(scope_row, None);
    }

    /// The demo plus one open htui item needing `cuda`, a tag the demo box has neither probed nor
    /// declared (MOD-13 blueprint E1: no demo item exercises the capability half on its own). The
    /// mint is `mem.rs`'s `the_eleven_inherent_reads_answer_from_the_fixture`'s. Clones share
    /// state, so the returned store sees what a `Backend` over its clone reads.
    async fn with_cuda(store: MemStore) -> (MemStore, ItemId) {
        let id = store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: "needs a GPU toolchain".to_owned(),
                body: String::new(),
                required_tags: vec!["cuda".to_owned()],
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the mint lands")
            .id;
        (store, id)
    }

    /// One `Items` read through `serve`, unwrapped.
    async fn items_of(
        backend: &Backend,
        scope: &Scope,
        filter: ItemFilter,
        ready_here: bool,
    ) -> Vec<ItemSummary> {
        let reply = serve(
            backend,
            &StoreRequest::Items {
                scope: scope.clone(),
                filter,
                ready_here,
            },
        )
        .await;
        let StoreReply::Items { items, .. } = reply else {
            panic!("wrong reply variant: {reply:?}")
        };
        items
    }

    fn ids_of(rows: &[ItemSummary]) -> Vec<ItemId> {
        rows.iter().map(|row| row.id).collect()
    }

    /// `rows` as a set: sorted by id, so two reads in different orders compare by membership.
    fn by_id(mut rows: Vec<ItemSummary>) -> Vec<ItemSummary> {
        rows.sort_by_key(|row| row.id);
        rows
    }

    /// MOD-13 D2: `ready_here` is ANA-9 §7.4 for this box, the same rows as
    /// `MemStore::ready_items` (which `pg_criteria.rs` pins against `PgStore`); `ready_here` keeps
    /// the Backlog's display order, `ready_items` is queue order (MOD-12 D4).
    #[tokio::test]
    async fn ready_here_equals_ready_items_for_this_box() {
        let (store, needs_cuda) = with_cuda(MemStore::demo()).await;
        let backend = Backend::memory(store.clone());
        let scope = platform_scope(&backend).await;

        let open = items_of(
            &backend,
            &scope,
            ItemFilter {
                ready: Some(true),
                ..ItemFilter::default()
            },
            false,
        )
        .await;
        assert!(
            ids_of(&open).contains(&needs_cuda),
            "the store-side half alone keeps the cuda item, so the capability half is exercised"
        );

        let ready = items_of(&backend, &scope, ItemFilter::default(), true).await;
        assert_eq!(
            by_id(ready.clone()),
            by_id(
                store
                    .ready_items(&scope, ids::BOX)
                    .await
                    .expect("the read is total")
            )
        );
        let ready = ids_of(&ready);
        assert_eq!(
            ready,
            ids_of(&open)
                .into_iter()
                .filter(|id| ready.contains(id))
                .collect::<Vec<_>>(),
            "display order: the `items` rows, filtered"
        );
        for id in [ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1] {
            assert!(ready.contains(&id), "{id:?} is ready on this box");
        }
        assert!(!ready.contains(&needs_cuda), "this box has no `cuda`");
    }

    /// MOD-13 D2: an unregistered box (`box_info()` is `None`) has no tags, as §7.4's
    /// `LEFT JOIN … COALESCE`: only the untagged ready items stay.
    #[tokio::test]
    async fn ready_here_with_an_unregistered_box_keeps_only_untagged_items() {
        let store = MemStore::from_demo(DemoData {
            this_box: None,
            ..demo_data()
        });
        let backend = Backend::memory(store.clone());
        let scope = platform_scope(&backend).await;
        let ready = items_of(&backend, &scope, ItemFilter::default(), true).await;
        assert_eq!(
            by_id(ready.clone()),
            by_id(
                store
                    .ready_items(&scope, BoxId::new())
                    .await
                    .expect("the read is total")
            )
        );
        assert_eq!(
            ids_of(&ready),
            [ids::HTUI_ANA_2, ids::AGY_FIX_1],
            "display order"
        );
    }

    /// MOD-13 D2: readiness stays one conjunct among the others.
    #[tokio::test]
    async fn ready_here_is_conjunctive_with_projects_tags_and_statuses() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let agy = items_of(
            &backend,
            &scope,
            ItemFilter {
                project_ids: Some(vec![ids::PROJECT_AGY]),
                ..ItemFilter::default()
            },
            true,
        )
        .await;
        assert_eq!(ids_of(&agy), [ids::AGY_FEAT_1, ids::AGY_FIX_1]);
        let rust = items_of(
            &backend,
            &scope,
            ItemFilter {
                tags: Some(vec!["rust".to_owned()]),
                ..ItemFilter::default()
            },
            true,
        )
        .await;
        assert_eq!(ids_of(&rust), [ids::AGY_FEAT_1]);
        let done = items_of(
            &backend,
            &scope,
            ItemFilter {
                states: Some(vec![ItemState::Done]),
                ..ItemFilter::default()
            },
            true,
        )
        .await;
        assert!(done.is_empty(), "a done item is never ready: {done:?}");
    }

    /// MOD-13 D2: without `ready_here` the read is the store's plain `items`, row for row, even
    /// over a store with no box row.
    #[tokio::test]
    async fn ready_here_false_is_the_plain_read() {
        let backend = Backend::memory(MemStore::from_demo(DemoData {
            this_box: None,
            ..demo_data()
        }));
        let scope = platform_scope(&backend).await;
        let items = items_of(&backend, &scope, ItemFilter::default(), false).await;
        assert_eq!(
            items,
            backend
                .items(&scope, &ItemFilter::default())
                .await
                .expect("the memory store never fails")
        );
        assert_eq!(items.len(), 11, "the whole Platform scope");
    }

    /// MOD-13 D2's reason for not calling `Backend::ready_items`: offline, that refuses, while an
    /// `Items` read with `ready_here` answers from the mirror (MOD-25: an offline box still
    /// browses). `seed_mirror` mirrors this box's row but no item, so the answer is an empty
    /// list — an answer, not `Failed`.
    #[tokio::test]
    async fn ready_here_answers_offline_where_ready_items_refuses() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "ready-here-offline", 1)
            .await
            .expect("open a throwaway mirror");
        htui_store::testkit::seed_mirror(&cache, &demo_data())
            .await
            .expect("the mirror is seeded");
        let backend = Backend::Offline { cache, since: None };
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        assert!(
            backend.ready_items(&scope, ids::BOX).await.is_err(),
            "`ready_items` is refused offline"
        );
        let reply = serve(
            &backend,
            &StoreRequest::Items {
                scope,
                filter: ItemFilter::default(),
                ready_here: true,
            },
        )
        .await;
        assert!(
            matches!(&reply, StoreReply::Items { items, .. } if items.is_empty()),
            "answered from the mirror: {reply:?}"
        );
    }

    /// MOD-13 D2: the capability half keeps the store's order, and no box row means no tags.
    #[test]
    fn runnable_here_keeps_order_and_treats_none_as_no_tags() {
        let row = |key: &str, tags: &[&str]| ItemSummary {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            key: key.to_owned(),
            key_prefix: "FEAT".to_owned(),
            key_number: 1,
            title: key.to_owned(),
            status: Status::Open,
            priority: 0,
            required_tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            updated_at: Utc::now(),
            touched_paths: Vec::new(),
            latest_run_status: None,
            latest_run_landing: None,
        };
        let rows = vec![
            row("C", &["gpu"]),
            row("A", &[]),
            row("B", &["rust", "gpu"]),
            row("D", &["cuda"]),
        ];
        let keys = |rows: Vec<ItemSummary>| -> Vec<String> {
            rows.into_iter().map(|row| row.key).collect()
        };
        let info = BoxInfo {
            box_id: ids::BOX,
            hostname: "DESKTOP-HTUI".to_owned(),
            os_family: OsFamily::Linux,
            probed_tags: vec!["gpu".to_owned()],
            declared_tags: vec!["rust".to_owned()],
            settings: Value::Null,
        };
        let here = HashMap::new();
        assert_eq!(
            keys(runnable_here(rows.clone(), Some(&info), &here)),
            ["C", "A", "B"],
            "probed and declared tags both count; store order is kept"
        );
        assert_eq!(keys(runnable_here(rows.clone(), None, &here)), ["A"]);
        // MOD-44 M3 P46: a row whose work runs on another box is judged on the tags that box
        // lacks (M3 review R1 E-L1: `missing_tags_of`'s answer).
        let elsewhere = HashMap::from([
            (rows[0].id, vec!["gpu".to_owned()]),
            (rows[3].id, Vec::new()),
        ]);
        assert_eq!(
            keys(runnable_here(rows.clone(), Some(&info), &elsewhere)),
            ["A", "B", "D"],
            "C's box lacks `gpu`, D's has `cuda`"
        );
        assert_eq!(keys(runnable_here(rows, None, &elsewhere)), ["A", "D"]);
    }

    #[tokio::test]
    async fn serve_item_returns_the_body() {
        let backend = demo();
        let StoreReply::Item(item) = serve(&backend, &StoreRequest::Item(ids::HTUI_FEAT_1)).await
        else {
            panic!("wrong reply variant")
        };
        let item = item.expect("FEAT-1 is in the fixture");
        assert_eq!(item.key, "FEAT-1");
        assert!(!item.body.is_empty());
    }

    #[tokio::test]
    async fn serve_links_walks_one_hop() {
        let backend = demo();
        let StoreReply::Links(graph) = serve(
            &backend,
            &StoreRequest::Links {
                id: ids::HTUI_FEAT_2,
                hops: 1,
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(graph.root, ids::HTUI_FEAT_2);
        assert_eq!(
            graph.nodes.len(),
            3,
            "FEAT-2, the FEAT-1 it is blocked by, and the cross-project agy FEAT-1"
        );
    }

    #[tokio::test]
    async fn serve_documents_notes_and_runs_answer_their_variants() {
        let backend = demo();
        let StoreReply::Documents(docs) =
            serve(&backend, &StoreRequest::Documents(ids::HTUI_FEAT_1)).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(docs.len(), 3, "prd v1 plus plan v1 and v2");

        let StoreReply::Notes(notes) =
            serve(&backend, &StoreRequest::Notes(ids::HTUI_FEAT_1)).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(notes.len(), 2);

        let StoreReply::Runs(runs) = serve(&backend, &StoreRequest::Runs(ids::HTUI_FEAT_1)).await
        else {
            panic!("wrong reply variant")
        };
        // Newest first (MOD-144): the stepless rework `RUN_4`, then the walked `RUN_1`.
        assert_eq!(
            runs.iter().map(|run| run.id).collect::<Vec<_>>(),
            [ids::RUN_4, ids::RUN_1]
        );
        assert_eq!(runs[1].steps.len(), 4);
    }

    /// The read behind replay (MOD-2 D38): the `plan` step's eight fixture rows, in `seq` order.
    #[tokio::test]
    async fn step_events_answers_the_rows_of_a_recorded_step() {
        let backend = demo();
        let StoreReply::StepEvents { step_id, events } =
            serve(&backend, &StoreRequest::StepEvents(ids::STEP_PLAN)).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(step_id, ids::STEP_PLAN, "the reply names the step it read");
        let events = events.expect("the fixture records the plan step");
        assert_eq!(events.len(), 8);
        assert!(
            events.windows(2).all(|pair| pair[0].seq < pair[1].seq),
            "the rows arrive in `seq` order, which is replay order"
        );
    }

    /// MOD-72 plan D4: the Runs flow's chip read, through the ordinary read path.
    #[tokio::test]
    async fn tool_calls_answers_the_item_s_per_step_counts() {
        let backend = demo();
        let StoreReply::ToolCalls { item, counts } = serve(
            &backend,
            &StoreRequest::ToolCalls {
                item: ids::HTUI_FEAT_1,
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(item, ids::HTUI_FEAT_1, "the reply names the item it read");
        assert_eq!(
            counts,
            vec![ToolCallCount {
                step: ids::STEP_PLAN,
                tool_kind: "read".to_owned(),
                calls: 1,
            }],
            "the fixture's one read on the plan step"
        );
        assert_eq!(StoreRequest::ToolCalls { item }.name(), "tool_calls");

        let StoreReply::ToolCalls { counts, .. } = serve(
            &backend,
            &StoreRequest::ToolCalls {
                item: ids::HTUI_ANA_2,
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert!(counts.is_empty(), "an item with no run has no chips");
    }

    /// `None` is "not on this box", and every backend answers it for a step it holds no row of -
    /// including a step that exists and recorded nothing (`STEP_PRD`).
    #[tokio::test]
    async fn a_step_this_backend_does_not_hold_answers_none() {
        let backend = demo();
        for step in [ids::STEP_PRD, StepId::new()] {
            let StoreReply::StepEvents { step_id, events } =
                serve(&backend, &StoreRequest::StepEvents(step)).await
            else {
                panic!("wrong reply variant")
            };
            assert_eq!(step_id, step);
            assert_eq!(
                events, None,
                "no row for {step} is `None`, not an empty log"
            );
        }
    }

    /// `Some(vec![])` stays in the reply type even though no backend produces it (D38).
    ///
    /// All three read "no rows" as "not cached" (`mem.rs`'s `step_log`, `pg/read.rs`'s
    /// `then_some`, `cache/read.rs`'s early return), so an empty log is currently unreachable
    /// through this request. The type keeps it representable anyway: "the step is here and
    /// recorded nothing" is a different sentence from "the step is not on this box", and the day
    /// a backend can say the first one the view must not read it as the second.
    #[tokio::test]
    async fn a_served_step_log_is_never_empty_but_the_reply_can_be() {
        let backend = demo();
        for step in [ids::STEP_PRD, ids::STEP_PLAN, ids::STEP_R2_PRD] {
            let StoreReply::StepEvents { events, .. } =
                serve(&backend, &StoreRequest::StepEvents(step)).await
            else {
                panic!("wrong reply variant")
            };
            assert!(
                events.as_ref().is_none_or(|rows| !rows.is_empty()),
                "a backend answers rows or `None`, never an empty log: {step}"
            );
        }
        assert!(
            matches!(
                StoreReply::StepEvents {
                    step_id: ids::STEP_PRD,
                    events: Some(Vec::new()),
                },
                StoreReply::StepEvents {
                    events: Some(_),
                    ..
                }
            ),
            "and the reply can still carry one, which is the distinction D38 is about"
        );
    }

    /// A store error carries [`StoreRequest::name`] into the status line, this request included.
    #[tokio::test]
    async fn a_failed_step_events_read_names_the_request() {
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "step-events-failed", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };

        let reply = serve(&backend, &StoreRequest::StepEvents(ids::STEP_PLAN)).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "step_events",
                    ..
                }
            ),
            "the asking view is told which read failed: {reply:?}"
        );

        cache.close().await;
    }

    /// One `info` worker line from `htui::worker`.
    fn worker_line(text: &str) -> htui_core::model::NewWorkerLog {
        htui_core::model::NewWorkerLog {
            logged_at: Utc::now(),
            level: htui_core::model::WorkerLogLevel::Info,
            target: "htui::worker".to_owned(),
            text: text.to_owned(),
        }
    }

    /// MOD-122 M2 D10: the Logs tab's read answers the memory store's rows, oldest first, the
    /// newest page for `after: None` and the rows past the cursor for `Some`.
    #[tokio::test]
    async fn worker_logs_answers_the_memory_store_s_rows() {
        use htui_core::store::WorkerLogStore as _;

        let store = MemStore::demo();
        let lines: Vec<_> = ["one", "two", "three"]
            .into_iter()
            .map(worker_line)
            .collect();
        store
            .append_worker_logs(ids::BOX, &lines)
            .await
            .expect("the fixture box takes three");
        let backend = Backend::memory(store);

        let StoreReply::WorkerLogs(all) =
            serve(&backend, &StoreRequest::WorkerLogs { after: None }).await
        else {
            panic!("wrong reply variant")
        };
        let texts: Vec<&str> = all.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three"]);

        let after = Some(all[0].id);
        let StoreReply::WorkerLogs(newer) =
            serve(&backend, &StoreRequest::WorkerLogs { after }).await
        else {
            panic!("wrong reply variant")
        };
        let texts: Vec<&str> = newer.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["two", "three"], "only the rows past the cursor");
    }

    /// MOD-122 M2 blueprint F5: offline there is no worker log to read, so the answer is empty
    /// (the tab merges it, adding nothing), never a refusal.
    #[tokio::test]
    async fn worker_logs_offline_answers_empty() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-logs-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };
        let reply = serve(&backend, &StoreRequest::WorkerLogs { after: None }).await;
        assert!(
            matches!(&reply, StoreReply::WorkerLogs(lines) if lines.is_empty()),
            "{reply:?}"
        );
        cache.close().await;
    }

    /// MOD-122 M2 D10: a refused read names itself, so the Logs tab can absorb it.
    #[tokio::test]
    async fn a_failed_worker_logs_read_names_the_request() {
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-logs-failed", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };
        let reply = serve(&backend, &StoreRequest::WorkerLogs { after: Some(7) }).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "worker_logs",
                    ..
                }
            ),
            "{reply:?}"
        );
        cache.close().await;
    }

    /// One activity event of `kind` on `HTUI_FEAT_2` (blocked in the fixture, so an
    /// [`ActivityKind::Unblock`](htui_core::model::ActivityKind::Unblock) one is pinned).
    fn feat_2_event(kind: htui_core::model::ActivityKind) -> htui_core::model::ActivityEvent {
        htui_core::model::ActivityEvent {
            id: 0,
            at: Utc::now(),
            kind,
            workspace: Some(ids::WORKSPACE_PLATFORM),
            project: Some(ids::PROJECT_HTUI),
            project_slug: "htui".to_owned(),
            item: Some(ids::HTUI_FEAT_2),
            item_key: Some("FEAT-2".to_owned()),
            run: None,
            chat: false,
            step: None,
            step_name: None,
            permission: None,
            text: String::new(),
        }
    }

    /// MOD-122 M3 plan D1, D8: the panel's read answers the memory store's events oldest first,
    /// the pinned set, and the workspaces `Workspaces` answers; `after` is exclusive.
    #[tokio::test]
    async fn activity_answers_the_memory_store_s_events_pins_and_workspaces() {
        use htui_core::model::ActivityKind;

        let store = MemStore::demo();
        let started = store.push_activity(feat_2_event(ActivityKind::RunStarted));
        let unblock = store.push_activity(feat_2_event(ActivityKind::Unblock));
        let backend = Backend::memory(store);
        let StoreReply::Workspaces(expected) = serve(&backend, &StoreRequest::Workspaces).await
        else {
            panic!("wrong reply variant")
        };
        assert!(!expected.is_empty(), "the fixture has workspaces");

        let StoreReply::Activity { page, workspaces } =
            serve(&backend, &StoreRequest::Activity { after: None }).await
        else {
            panic!("wrong reply variant")
        };
        let ids: Vec<i64> = page.events.iter().map(|event| event.id).collect();
        assert_eq!(ids, [started, unblock]);
        let pinned: Vec<i64> = page.pinned.iter().map(|event| event.id).collect();
        assert_eq!(pinned, [unblock], "the blocked item's unblock waits");
        let names = |list: &[WorkspaceSummary]| -> Vec<String> {
            list.iter().map(|w| w.name.clone()).collect()
        };
        assert_eq!(names(&workspaces), names(&expected));

        let StoreReply::Activity { page, .. } = serve(
            &backend,
            &StoreRequest::Activity {
                after: Some(started),
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        let ids: Vec<i64> = page.events.iter().map(|event| event.id).collect();
        assert_eq!(ids, [unblock], "only the events past the cursor");
        let pinned: Vec<i64> = page.pinned.iter().map(|event| event.id).collect();
        assert_eq!(pinned, [unblock], "the pins whatever the cursor");
    }

    /// MOD-122 M3 plan D8, review R1 M1: offline and while connecting there is no feed to read,
    /// so the read is refused, named `activity`. An empty page would replace the panel's pinned
    /// rows with nothing for the whole outage; a refusal keeps the last rows (`App::absorbed`).
    #[tokio::test]
    async fn activity_offline_or_connecting_answers_failed() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "activity-offline", 1)
            .await
            .expect("open a throwaway mirror");
        for since in [Some(Utc::now()), None] {
            let backend = Backend::Offline {
                cache: cache.clone(),
                since,
            };
            let reply = serve(&backend, &StoreRequest::Activity { after: None }).await;
            assert!(
                matches!(
                    &reply,
                    StoreReply::Failed {
                        request: "activity",
                        message,
                    } if message == DATABASE_UNREACHABLE
                ),
                "since {since:?}: {reply:?}"
            );
        }
        cache.close().await;
    }

    /// MOD-116 M1 D6: one row per demo workspace, through the writer, with its runs counted by
    /// unfinished status (`fixtures.rs`: Platform's `RUN_4` running, a queued and a parked run;
    /// Graphics' `RUN_8` stopped) and no stop row.
    #[tokio::test]
    async fn serve_workspace_run_counts_answers_every_demo_workspace() {
        let reply = serve(&demo(), &StoreRequest::WorkspaceRunCounts).await;
        let StoreReply::WorkspaceRunCounts(rows) = reply else {
            panic!("expected the counts, got {reply:?}");
        };
        let counts = |workspace| {
            let row = rows
                .iter()
                .find(|row| row.workspace_id == workspace)
                .unwrap_or_else(|| panic!("a row for {workspace}: {rows:?}"));
            (
                row.queued,
                row.running,
                row.awaiting_approval,
                row.stopped,
                row.stop.clone(),
            )
        };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(counts(ids::WORKSPACE_GRAPHICS), (0, 0, 0, 1, None));
        assert_eq!(counts(ids::WORKSPACE_PLATFORM), (1, 1, 1, 0, None));
    }

    /// MOD-116 M1 D6: `workspace_stop` is not mirrored, so offline (and while connecting) the
    /// counts are refused before any read, named `workspace_run_counts`; the shell absorbs it.
    #[tokio::test]
    async fn an_offline_backend_refuses_the_run_counts_read() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "run-counts-offline", 1)
            .await
            .expect("open a throwaway mirror");
        for since in [Some(Utc::now()), None] {
            let backend = Backend::Offline {
                cache: cache.clone(),
                since,
            };
            let reply = serve(&backend, &StoreRequest::WorkspaceRunCounts).await;
            assert!(
                matches!(
                    &reply,
                    StoreReply::Failed {
                        request: "workspace_run_counts",
                        message,
                    } if message.ends_with(DATABASE_UNREACHABLE)
                ),
                "since {since:?}: {reply:?}"
            );
        }
        cache.close().await;
    }

    /// An `Online` backend over a database nobody listens on, and its mirror.
    async fn unreachable_online(name: &str) -> (Backend, CacheStore, tempfile::TempDir) {
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), name, 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };
        (backend, cache, root)
    }

    /// MOD-122 M3 plan D8: a refused read names itself, so `App::absorbed` can absorb it.
    #[tokio::test]
    async fn a_failed_activity_read_names_the_request() {
        let (backend, cache, _root) = unreachable_online("activity-failed").await;
        let reply = serve(&backend, &StoreRequest::Activity { after: Some(7) }).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "activity",
                    ..
                }
            ),
            "{reply:?}"
        );
        cache.close().await;
    }

    /// MOD-122 M3 plan D6: the TUI's sweep prunes the activity feed and the worker log with one
    /// cut, `log_retention_days` (14 when absent) before now.
    #[tokio::test]
    async fn sweep_retention_prunes_both_tables_by_the_retention_setting() {
        use htui_core::model::ActivityKind;
        use htui_core::store::{ActivityStore as _, WorkerLogStore as _};

        let now = Utc::now();
        let clock = htui_core::clock::TestClock::at(now - chrono::TimeDelta::days(20));
        let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
        let ancient = store.push_activity(feat_2_event(ActivityKind::RunStarted));
        store
            .append_worker_logs(ids::BOX, &[worker_line("ancient")])
            .await
            .expect("the fixture box takes one");
        clock.set(now - chrono::TimeDelta::days(5));
        let older = store.push_activity(feat_2_event(ActivityKind::RunStarted));
        clock.set(now);
        let newest = store.push_activity(feat_2_event(ActivityKind::RunStarted));
        let backend = Backend::memory(store.clone());
        let held = || async {
            let page = store.activity(None, 500).await.expect("reads");
            page.events.iter().map(|event| event.id).collect::<Vec<_>>()
        };
        assert_eq!(held().await, [ancient, older, newest]);

        let reply = serve(&backend, &StoreRequest::SweepRetention).await;
        assert!(
            matches!(reply, StoreReply::RetentionSwept(2)),
            "the 20-day event and log line: {reply:?}"
        );
        assert_eq!(held().await, [older, newest]);
        assert!(
            store
                .worker_logs(None, 500)
                .await
                .expect("reads")
                .is_empty()
        );

        store.set_app_setting(crate::worker_log::ship::RETENTION_KEY, Value::from(3));
        let reply = serve(&backend, &StoreRequest::SweepRetention).await;
        assert!(
            matches!(reply, StoreReply::RetentionSwept(1)),
            "the 5-day event: {reply:?}"
        );
        assert_eq!(held().await, [newest]);
    }

    /// MOD-122 M3 review R1 L2: a worker-log prune that fails does not stop the activity prune
    /// (`ship.rs`'s sweep runs both too); the sweep then answers the log prune's error.
    #[tokio::test]
    async fn sweep_retention_prunes_the_events_when_the_log_prune_fails() {
        use htui_core::model::ActivityKind;

        let now = Utc::now();
        let clock = htui_core::clock::TestClock::at(now - chrono::TimeDelta::days(20));
        let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
        store.push_activity(feat_2_event(ActivityKind::RunStarted));
        clock.set(now);
        let newest = store.push_activity(feat_2_event(ActivityKind::RunStarted));
        let backend = Backend::memory(store.clone());

        let swept = sweep_retention(&backend, async |_, _| {
            Err(StoreError::Backend("worker_log gone".into()))
        })
        .await;
        assert!(
            matches!(&swept, Err(StoreError::Backend(why)) if why == "worker_log gone"),
            "{swept:?}"
        );
        let page = store.activity(None, 500).await.expect("reads");
        let held: Vec<i64> = page.events.iter().map(|event| event.id).collect();
        assert_eq!(held, [newest], "the 20-day event went all the same");
    }

    /// MOD-122 M3 blueprint F6: offline there is no writer, so the sweep answers 0, never a
    /// refusal.
    #[tokio::test]
    async fn sweep_retention_offline_answers_zero() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "sweep-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };
        let reply = serve(&backend, &StoreRequest::SweepRetention).await;
        assert!(matches!(reply, StoreReply::RetentionSwept(0)), "{reply:?}");
        cache.close().await;
    }

    #[tokio::test]
    async fn serve_reports_an_empty_store_without_failing() {
        let backend = Backend::memory(MemStore::new());
        let StoreReply::Workspaces(workspaces) = serve(&backend, &StoreRequest::Workspaces).await
        else {
            panic!("wrong reply variant")
        };
        assert!(workspaces.is_empty());

        let StoreReply::BoxInfo(info) = serve(&backend, &StoreRequest::BoxInfo).await else {
            panic!("wrong reply variant")
        };
        assert!(info.is_none());
    }

    #[tokio::test]
    async fn spawn_answers_with_the_request_seq_and_origin() {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn(Started::detached(demo()), req_rx, rep_tx);
        req_tx
            .send(RequestEnvelope {
                seq: 7,
                origin: Origin::App,
                request: StoreRequest::Workspaces,
            })
            .expect("the worker is alive");
        let envelope = rep_rx.recv().await.expect("the worker answers");
        assert_eq!(envelope.seq, 7);
        assert_eq!(envelope.origin, Origin::App);
        assert!(matches!(envelope.reply, StoreReply::Workspaces(_)));
        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    /// MOD-43 M3 P9: with a writer the relay read also carries the item's liveness evidence:
    /// the demo's `FEAT-3` reads `Read` with its queued `RUN_2`, waiting on the demo box.
    #[tokio::test]
    async fn a_relay_view_carries_the_items_liveness_read() {
        let (tx, mut rx, worker) = detached(demo());
        let item = ids::HTUI_FEAT_3;
        let StoreReply::RelayView {
            item: asked, live, ..
        } = round_trip(&tx, &mut rx, StoreRequest::RelayView { item }).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(asked, item);
        let LiveView::Read(read) = live else {
            panic!("a writer reads the evidence: {live:?}")
        };
        let run = read
            .runs
            .iter()
            .find(|run| run.run == ids::RUN_2)
            .expect("RUN_2 is FEAT-3's queued run");
        assert_eq!(run.status, RunStatus::Queued);
        assert_eq!(run.waits_on.box_id, ids::BOX);
        assert!(run.steps.is_empty(), "a queued run has no running step");
        drop(tx);
        worker.await.expect("the worker stops with its channel");
    }

    /// `FEAT-3`'s queued `RUN_2` as one `RelayView` read through the loop sees it: its
    /// executor's stamp and its run label.
    async fn run_2_seen(
        tx: &mpsc::UnboundedSender<RequestEnvelope>,
        rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    ) -> (Option<DateTime<Utc>>, Option<htui_core::model::RunLiveness>) {
        let item = ids::HTUI_FEAT_3;
        let StoreReply::RelayView { live, .. } =
            round_trip(tx, rx, StoreRequest::RelayView { item }).await
        else {
            panic!("wrong reply variant")
        };
        let LiveView::Read(read) = live else {
            panic!("Memory is a writer, so it reads the evidence: {live:?}")
        };
        let run = read
            .runs
            .iter()
            .find(|run| run.run == ids::RUN_2)
            .expect("RUN_2 is FEAT-3's queued run");
        (
            run.waits_on.executor_seen_at,
            htui_core::model::run_liveness(&read, run),
        )
    }

    /// MOD-43 M3 R1a (P-FC 6): a Memory-backed loop (`--demo`) beats its own box as the `tui`
    /// executor at loop start, before it serves the first request, so the demo's queued `RUN_2`
    /// reads as waiting on a seen executor, not "no worker" over "tui on … never seen". The demo
    /// box has no beat of its own until the loop's.
    #[tokio::test]
    async fn a_memory_loops_first_beat_shows_the_demo_box_seen() {
        let at = Utc::now().trunc_subsecs(6) - chrono::TimeDelta::days(1);
        let store = MemStore::demo().with_clock(Arc::new(htui_core::clock::TestClock::at(at)));
        let before = WriteStore::liveness(&store, ids::HTUI_FEAT_3)
            .await
            .expect("the demo reads its evidence");
        assert!(
            before
                .runs
                .iter()
                .all(|run| run.waits_on.executor_seen_at.is_none()),
            "the demo box is never seen before a loop beats it"
        );

        let mut started = Started::detached(Backend::memory(store));
        started.box_heartbeat = std::time::Duration::from_secs(3600);
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rx) = mpsc::unbounded_channel();
        let worker = spawn(started, req_rx, rep_tx);

        let (seen, label) = run_2_seen(&req_tx, &mut rx).await;
        assert_eq!(
            seen,
            Some(at),
            "the first beat stamped the executor on the store's clock"
        );
        let Some(htui_core::model::RunLiveness::Waiting { executor, ago, .. }) = label else {
            panic!("RUN_2 waits on a seen executor, not no worker: {label:?}")
        };
        assert_eq!(
            executor,
            Executor::Tui,
            "the demo box's executor is the TUI"
        );
        assert_eq!(ago, chrono::TimeDelta::zero());
        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    /// MOD-43 M3 R1a (P-FC 6): the Memory beat repeats every `Started::box_heartbeat`, as the
    /// Postgres one does, so a long `--demo` session never lets its own box lapse into "no
    /// worker". The store's clock moves an hour; the next beat stamps the new "now".
    #[tokio::test]
    async fn a_memory_loop_beats_again_every_period() {
        let at = Utc::now().trunc_subsecs(6) - chrono::TimeDelta::days(1);
        let clock = Arc::new(htui_core::clock::TestClock::at(at));
        let store = MemStore::demo().with_clock(clock.clone());
        let mut started = Started::detached(Backend::memory(store));
        started.box_heartbeat = std::time::Duration::from_millis(20);
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rx) = mpsc::unbounded_channel();
        let worker = spawn(started, req_rx, rep_tx);

        assert_eq!(
            run_2_seen(&req_tx, &mut rx).await.0,
            Some(at),
            "the first beat"
        );
        let later = at + chrono::TimeDelta::hours(1);
        clock.set(later);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut seen = run_2_seen(&req_tx, &mut rx).await.0;
        while seen != Some(later) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            seen = run_2_seen(&req_tx, &mut rx).await.0;
        }
        assert_eq!(
            seen,
            Some(later),
            "a later beat stamped the store's new now"
        );
        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    #[tokio::test]
    async fn store_state_reports_the_backend_label_and_no_pending_count() {
        let (tx, mut rx, worker) = detached(demo());
        let StoreReply::StoreState {
            label,
            migrations_pending,
            below_target,
        } = round_trip(&tx, &mut rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(label, "memory");
        assert_eq!(
            migrations_pending, None,
            "a memory backend has no schema to migrate"
        );
        assert_eq!(below_target, None, "a memory backend has no target");
        drop(tx);
        worker.await.expect("the worker stops with its channel");
    }

    #[tokio::test]
    async fn apply_migrations_without_a_held_store_applies_nothing() {
        let (tx, mut rx, worker) = detached(demo());
        let reply = round_trip(&tx, &mut rx, StoreRequest::ApplyMigrations).await;
        assert!(
            matches!(reply, StoreReply::MigrationsApplied { applied: 0 }),
            "nothing was pending, so nothing was applied: {reply:?}"
        );
        drop(tx);
        worker.await.expect("the worker stops with its channel");
    }

    #[tokio::test]
    async fn every_items_request_publishes_its_scope_to_the_refresher() {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(demo());
        // The receiver the refresher would hold; `Refresher::spawn` calls `subscribe` the same way.
        let scope_rx = started.projects.subscribe();
        started.settings.interval = std::time::Duration::from_secs(3600);
        let worker = spawn(started, req_rx, rep_tx);

        assert!(
            scope_rx.borrow().is_empty(),
            "no scope before the first read"
        );

        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let reply = round_trip(
            &req_tx,
            &mut rep_rx,
            StoreRequest::Items {
                scope: scope.clone(),
                filter: ItemFilter::default(),
                ready_here: false,
            },
        )
        .await;
        assert!(matches!(reply, StoreReply::Items { .. }));
        assert_eq!(
            *scope_rx.borrow(),
            vec![
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY,
                ids::PROJECT_SCOPE_PLATFORM
            ],
            "the refresher follows what the user is looking at (plan D9), and the workspace's \
             scope row with it (MOD-147 D1)"
        );

        // A workspace with no scope row (none yet in the mirror, or none at all) publishes its
        // projects alone; a later read asks again rather than remembering the absence.
        let rowless = Scope {
            workspace_id: WorkspaceId::default(),
            project_ids: vec![ids::PROJECT_VULKAN],
        };
        let reply = round_trip(
            &req_tx,
            &mut rep_rx,
            StoreRequest::Items {
                scope: rowless.clone(),
                filter: ItemFilter::default(),
                ready_here: false,
            },
        )
        .await;
        assert!(matches!(reply, StoreReply::Items { .. }));
        assert_eq!(*scope_rx.borrow(), rowless.project_ids);

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    #[tokio::test]
    async fn a_failed_connect_event_turns_connecting_into_an_age() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-test", 1)
            .await
            .expect("open a throwaway mirror");

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Offline {
            cache: cache.clone(),
            since: None,
        });
        let events_tx = started.events_tx.clone();
        // A DSN would arm the ticker; `detached` leaves it disarmed, which is what keeps this test
        // from dialling anything.
        started.reconnect = None;
        let worker = spawn(started, req_rx, rep_tx);

        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(label, "connecting", "no attempt has answered yet");

        // `LAUNCH_GENERATION`: nothing here ever calls `SetDsn`, so generation zero is current and
        // this injection is delivered (review HIGH-1).
        events_tx
            .send((
                connect::LAUNCH_GENERATION,
                ConnEvent::Failed("no server".to_owned()),
            ))
            .await
            .expect("the worker is alive");

        // The request and the event are both ready; `select!` picks at random, so ask until the
        // event has been taken rather than assuming the first round trip loses the race.
        let mut label = String::new();
        for _ in 0..32 {
            let StoreReply::StoreState { label: seen, .. } =
                round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
            else {
                panic!("wrong reply variant")
            };
            label = seen;
            if label != "connecting" {
                break;
            }
        }
        assert!(
            label.starts_with("offline · "),
            "a failed attempt gives up on `connecting`: {label}"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
    }

    /// The mid-session `Online` → `Offline` transition, driven by an injected unreachable store.
    ///
    /// `PgStore::lazy` opens no socket, so the *first* read is what dials - at a DSN nothing
    /// listens on, which is a `StoreError::Unreachable` and therefore exactly the outcome a
    /// server that went away mid-session produces. Restarting Postgres under a live pool is not
    /// something a unit test can do; this drives the same code path without one.
    #[tokio::test]
    async fn an_unreachable_read_drops_an_online_backend_onto_the_mirror() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-swap", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg,
            cache: cache.clone(),
        });
        // `detached` leaves the ticker disarmed, so nothing re-dials behind the assertions.
        started.reconnect = None;
        let worker = spawn(started, req_rx, rep_tx);

        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(label, "online", "nothing has asked the server yet");

        // The read that notices. It still gets its one reply.
        let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "workspaces",
                    ..
                }
            ),
            "the asking view hears back exactly once, even as the backend swaps: {reply:?}"
        );

        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert!(
            label.starts_with("offline · "),
            "an unreachable read drops the backend onto the mirror: {label}"
        );

        // And the next read answers from the mirror instead of failing again.
        let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
        assert!(
            matches!(&reply, StoreReply::Workspaces(rows) if rows.is_empty()),
            "an unfilled mirror is empty, not broken: {reply:?}"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
    }

    /// MOD-40 plan D9, blueprint B16: the target a connect read travels inside the `PgStore`, and
    /// the worker copies it into every `StoreState` it answers over that store.
    #[tokio::test(flavor = "multi_thread")]
    async fn store_state_carries_below_target_from_an_online_store() {
        let Some(db) = htui_store::testkit::fresh_db().await else {
            return;
        };
        sqlx::query(
            "INSERT INTO app_setting (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(htui_store::TARGET_VERSION_KEY)
        .bind(serde_json::json!("99.0.0"))
        .execute(&db.pool)
        .await
        .expect("plant another box's newer target");
        let pg = PgStore::connect(&db.url, &db.identity)
            .await
            .expect("a TUI connects below the target")
            .store;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "below-target", 1)
            .await
            .expect("open a throwaway mirror");

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg,
            cache: cache.clone(),
        });
        started.reconnect = None;
        let worker = spawn(started, req_rx, rep_tx);

        let StoreReply::StoreState {
            label,
            below_target,
            ..
        } = round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(label, "online");
        assert_eq!(
            below_target.as_deref(),
            Some("99.0.0"),
            "the store's target reaches the shell on the reply it re-reads"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
        db.drop_db().await;
    }

    /// MOD-40 plan D7 (C4), MOD-43 M3 (P3): an `Online` worker stamps its box's `last_seen_at`
    /// against a real server, first at loop start (the period here is an hour, so only the
    /// first beat can land), and moves no editor's token doing it. On a `tui` box (`settings`
    /// `{}`, the registered row) the TUI is the executor, so the beat also stamps
    /// `executor_seen_at`; on a `worker` box it does not.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_box_heartbeat_stamps_last_seen_at_while_online() {
        let Some(db) = htui_store::testkit::fresh_db().await else {
            return;
        };
        let id = db.store.this_box();
        let seen = || async {
            sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(
                "SELECT last_seen_at, executor_seen_at FROM box WHERE id = $1",
            )
            .bind(id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the registered box row")
        };
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "heartbeat", 1)
            .await
            .expect("open a throwaway mirror");

        // (settings, whether the TUI's beat stamps `executor_seen_at`)
        for (settings, stamps) in [
            (serde_json::json!({}), true),
            (serde_json::json!({ "executor": "worker" }), false),
        ] {
            sqlx::query("UPDATE box SET settings = $2, executor_seen_at = NULL WHERE id = $1")
                .bind(id.as_uuid())
                .bind(&settings)
                .execute(&db.pool)
                .await
                .expect("plant the box's executor");
            let (before, _) = seen().await;

            let (req_tx, req_rx) = mpsc::unbounded_channel();
            let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
            let mut started = Started::detached(Backend::Online {
                pg: db.store.clone(),
                cache: cache.clone(),
            });
            started.reconnect = None;
            started.box_heartbeat = std::time::Duration::from_secs(3600);
            let worker = spawn(started, req_rx, rep_tx);

            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut stamped = seen().await;
            while stamped.0 <= before && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                stamped = seen().await;
            }
            assert!(
                stamped.0 > before,
                "{settings}: the beat at loop start stamped the box: {before} -> {}",
                stamped.0
            );
            assert_eq!(
                stamped.1.is_some(),
                stamps,
                "{settings}: the TUI's beat stamps `executor_seen_at` only on a `tui` box"
            );
            let edit_version: i32 =
                sqlx::query_scalar("SELECT edit_version FROM box WHERE id = $1")
                    .bind(id.as_uuid())
                    .fetch_one(&db.pool)
                    .await
                    .expect("read the box's editor token");
            assert_eq!(edit_version, 0, "{settings}: no editor token moved");

            drop(req_tx);
            worker.await.expect("the worker stops with its channel");
        }

        cache.close().await;
        db.drop_db().await;
    }

    /// MOD-40 blueprint B14: a heartbeat against a server that is not there is logged and nothing
    /// else. The refresher owns the swap to `Offline`; a beat never makes it.
    ///
    /// The "server" is a listener that hangs up on every connection, so each beat's `touch_box`
    /// fails at once and is counted. Beats keep coming, one period after the last ended, and the
    /// backend is still `online` after all of them.
    #[tokio::test]
    async fn a_failed_box_heartbeat_leaves_the_backend_online() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a throwaway port");
        let port = listener.local_addr().expect("a bound port").port();
        let dialled = Arc::new(AtomicU64::new(0));
        let hangups = tokio::spawn({
            let dialled = Arc::clone(&dialled);
            async move {
                while let Ok((socket, _)) = listener.accept().await {
                    dialled.fetch_add(1, Ordering::SeqCst);
                    drop(socket);
                }
            }
        });

        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "heartbeat-fails", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            &format!("postgres://nobody:nothing@127.0.0.1:{port}/none"),
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg,
            cache: cache.clone(),
        });
        started.reconnect = None;
        started.box_heartbeat = std::time::Duration::from_millis(20);
        let worker = spawn(started, req_rx, rep_tx);

        // The start-up sweep dials too, once; after it, only beats do (the sweeper's period is
        // the lease's, far past this test). No request is sent meanwhile, so nothing but the
        // beats' own ends wakes the loop to beat again.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let settled = dialled.load(Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let beaten = dialled.load(Ordering::SeqCst);
        assert!(
            beaten >= settled + 3,
            "several failed beats in 300 ms of a 20 ms period: {settled} -> {beaten} dials"
        );
        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(
            label, "online",
            "a failed heartbeat is logged, never a backend swap: the refresher owns that"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        hangups.abort();
        cache.close().await;
    }

    /// A failure that is *not* a lost connection leaves an online backend alone.
    #[tokio::test]
    async fn lost_the_server_ignores_a_pass_that_failed_for_another_reason() {
        let (health, watcher) = watch::channel(None);
        let mut backend = demo();
        let mut refresher = None;
        let mut seen = Some(watcher.clone());

        health.send_replace(Some(StoreError::Backend("a bad query".to_owned())));
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                lost_the_server(Some(watcher.clone())),
            )
            .await
            .is_err(),
            "only StoreError::Unreachable is the signal"
        );

        health.send_replace(Some(StoreError::Unreachable("gone".to_owned())));
        let err = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            lost_the_server(Some(watcher)),
        )
        .await
        .expect("an unreachable pass resolves it");
        assert!(matches!(err, StoreError::Unreachable(_)));

        // A memory backend has no mirror, so the swap is refused.
        assert!(
            !go_offline(
                &mut backend,
                &mut refresher,
                &mut seen,
                &mut HintSlot::off(),
                &err
            ),
            "a memory backend never swaps"
        );
        assert_eq!(backend.label(), "memory");
    }

    /// The probe is named like every other request, and a build with no runtime says so rather
    /// than dropping the reply (MOD-2 D53).
    #[tokio::test]
    async fn probe_agents_is_named_and_refused_without_a_runtime() {
        assert_eq!(StoreRequest::ProbeAgents.name(), "probe_agents");
        match serve(&demo(), &StoreRequest::ProbeAgents).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "probe_agents");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a probe with no runtime is refused, not served: {other:?}"),
        }
    }

    /// The box probe is named like every other request, and a build with no runtime says so
    /// rather than dropping the reply (MOD-7 D11).
    #[tokio::test]
    async fn probe_box_is_named_and_refused_without_a_runtime() {
        assert_eq!(StoreRequest::ProbeBox.name(), "probe_box");
        match serve(&demo(), &StoreRequest::ProbeBox).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "probe_box");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a box probe with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-44 M3 P39: the target probe is named, and a build with no runtime refuses it.
    #[tokio::test]
    async fn probe_target_is_named_and_refused_without_a_runtime() {
        let request = StoreRequest::ProbeTarget(htui_core::model::TargetId::new());
        assert_eq!(request.name(), "probe_target");
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "probe_target");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a target probe with no runtime is refused, not served: {other:?}"),
        }
    }

    /// `R-NF-3` for the box probe: its version children may each take `version_timeout`, and the
    /// loop must serve everything else while they run. The fake tool sleeps, so the probe is
    /// provably still in flight when `BoxInfo` is answered (H-7: a fake `PATH`, fixed hardware).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_loop_answers_box_info_while_a_box_probe_is_in_flight() {
        use crate::agent_worker::tests::{fake_env, fake_hardware, never_probed, script};

        let tmp = tempfile::tempdir().expect("temp box");
        script(
            tmp.path(),
            "cmake",
            "/bin/sleep 1; echo 'cmake version 3.28.0'",
        );
        let runtime = AgentRuntime::new(htui_agent::registry::DriverFactory::production())
            .with_probe_env(fake_env(tmp.path()), fake_hardware());
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(Backend::memory(never_probed().await)),
            req_rx,
            rep_tx,
            runtime,
        );

        for (seq, request) in [(1, StoreRequest::ProbeBox), (2, StoreRequest::BoxInfo)] {
            req_tx
                .send(RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request,
                })
                .expect("the worker is alive");
        }

        let first = rep_rx.recv().await.expect("the worker answers");
        assert_eq!(
            first.seq, 2,
            "the loop is free the instant the box probe is deferred: {:?}",
            first.reply
        );
        assert!(matches!(first.reply, StoreReply::BoxInfo(Some(_))));
        let second = rep_rx.recv().await.expect("the box probe answers itself");
        assert_eq!(second.seq, 1);
        let StoreReply::BoxProbed(report) = &second.reply else {
            panic!("the box probe answers BoxProbed: {:?}", second.reply)
        };
        assert_eq!(report.box_failed, None);
        assert_eq!(
            report.tools, 1,
            "the sleeping tool answered within its timeout"
        );

        drop(req_tx);
        let _ = worker.await;
    }

    /// MOD-7 D3 over the loop's other bootstrap: a store that connected to a pending schema
    /// registers only when `ApplyMigrations` runs, and the loop then writes a minted id back to
    /// `box.toml` through `connect::persist_registration`, as `try_connect` does after a connect
    /// over an up-to-date schema.
    ///
    /// The planted row is `htui-store`'s `apply_migrations_then_persist_writes_a_minted_id_back`
    /// one, with the same early return on a machine with no readable identity.
    #[tokio::test]
    async fn apply_migrations_writes_a_minted_box_id_back_to_box_toml() {
        if htui_store::identity::machine_fingerprint().await.is_none() {
            return;
        }
        let Some(db) = htui_store::testkit::bare_db().await else {
            return;
        };
        htui_store::MIGRATOR
            .run(&db.pool)
            .await
            .expect("apply the schema under the store");
        db.store.seed_if_empty().await.expect("seed the app_user");
        sqlx::query(
            "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                              machine_fingerprint) \
             VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                     'linux', '', 'x86_64', '0.0.0', repeat('a', 64))",
        )
        .bind(db.identity.box_id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("plant the other machine's row under the box.toml id");

        let mut started = Started::detached(demo());
        started.connect = Some(connect::ConnectContext {
            config_root: db.config_root.clone(),
            connect_timeout: std::time::Duration::from_secs(5),
            offline: true,
            registered: connect::Registered::default(),
        });
        let events = started.events_tx.clone();
        let (tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn(started, req_rx, rep_tx);
        events
            .send((
                connect::LAUNCH_GENERATION,
                ConnEvent::MigrationsPending(db.store.clone(), 5),
            ))
            .await
            .expect("the worker is listening");
        // The event and the requests race in the loop's `select!`: ask until the store is held.
        loop {
            let StoreReply::StoreState {
                migrations_pending, ..
            } = round_trip(&tx, &mut rep_rx, StoreRequest::StoreState).await
            else {
                panic!("wrong reply variant")
            };
            if migrations_pending == Some(5) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let reply = round_trip(&tx, &mut rep_rx, StoreRequest::ApplyMigrations).await;
        assert!(
            matches!(reply, StoreReply::MigrationsApplied { applied: 5 }),
            "{reply:?}"
        );
        let rewritten =
            htui_store::identity::load_or_mint(&db.config_root).expect("re-read box.toml");
        assert_ne!(
            rewritten.box_id, db.identity.box_id,
            "box.toml holds the id this machine was minted, not the copied one"
        );

        drop(tx);
        let _ = worker.await;
        db.drop_db().await;
    }

    /// The three install requests, the two tool install ones (MOD-179 D11), the two target
    /// install ones (MOD-131 M4 P58), the latest-version read (MOD-179 M2-D2) and the readiness
    /// read (MOD-128 M2 T3) are named like every other, and a build with no runtime says so
    /// rather than dropping the reply (MOD-20 D18).
    #[tokio::test]
    async fn the_install_requests_are_named_and_refused_without_a_runtime() {
        let plan = crate::agent_worker::tests::demo_plan(
            AgentId::new(),
            std::path::PathBuf::from("/nowhere"),
            "http://127.0.0.1:1/archive.zip".to_owned(),
        );
        let target_plan = htui_agent::install::target::TargetInstallPlan {
            target: htui_core::model::TargetId::new(),
            target_name: "devbox".to_owned(),
            place: "devbox".to_owned(),
            home: std::path::PathBuf::from("/home/me"),
            plan: plan.clone(),
        };
        let tool_plan = crate::agent_worker::tests::demo_tool_plan(
            std::path::PathBuf::from("/nowhere"),
            "http://127.0.0.1:1/faketool.zip".to_owned(),
        );
        for (request, name) in [
            (
                StoreRequest::InstallPlan {
                    agent_id: AgentId::new(),
                },
                "install_plan",
            ),
            (
                StoreRequest::InstallConfirm {
                    plan: Box::new(plan),
                },
                "install_confirm",
            ),
            (StoreRequest::InstallCancel, "install_cancel"),
            (
                StoreRequest::ToolInstallPlan {
                    key: "faketool".to_owned(),
                },
                "tool_install_plan",
            ),
            (
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(tool_plan),
                },
                "tool_install_confirm",
            ),
            (
                StoreRequest::TargetInstallPlan {
                    target: htui_core::model::TargetId::new(),
                    agent_id: AgentId::new(),
                },
                "target_install_plan",
            ),
            (
                StoreRequest::TargetInstallConfirm {
                    plan: Box::new(target_plan),
                },
                "target_install_confirm",
            ),
            (
                StoreRequest::ToolVersions { refresh: false },
                "tool_versions",
            ),
            (
                StoreRequest::BundleReadiness { refresh: false },
                "bundle_readiness",
            ),
            (
                StoreRequest::BundleReadiness { refresh: true },
                "bundle_readiness",
            ),
        ] {
            assert_eq!(request.name(), name);
            match serve(&demo(), &request).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, name);
                    assert_eq!(message, "no agent runtime in this build");
                }
                other => panic!("an install with no runtime is refused, not served: {other:?}"),
            }
        }
    }

    /// `R-NF-3`, the whole reason the probe is deferred: a probe waits up to `HANDSHAKE_TIMEOUT`
    /// per agent, and the loop must serve everything else while it does.
    #[tokio::test]
    async fn the_loop_answers_other_requests_while_a_probe_is_in_flight() {
        let store = crate::agent_worker::tests::unresolvable_registry().await;
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(Backend::memory(store)),
            req_rx,
            rep_tx,
            AgentRuntime::production(),
        );

        for (seq, request) in [
            (1, StoreRequest::ProbeAgents),
            (2, StoreRequest::Workspaces),
        ] {
            req_tx
                .send(RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request,
                })
                .expect("the worker is alive");
        }

        let first = rep_rx.recv().await.expect("the worker answers");
        assert_eq!(
            first.seq, 2,
            "the loop is free the instant the probe is deferred: {:?}",
            first.reply
        );
        let second = rep_rx.recv().await.expect("the probe answers itself");
        assert_eq!(second.seq, 1);
        assert!(
            matches!(second.reply, StoreReply::Agents(_)),
            "the probe answers with the registry it wrote: {:?}",
            second.reply
        );

        drop(req_tx);
        let _ = worker.await;
    }

    /// `R-NF-3` for the install, and the pin blueprint H-9 exists for: an install streams an
    /// archive for minutes, and the loop must serve everything else while it does.
    ///
    /// The fixture accepts the connection and answers nothing, so the download is provably still
    /// in flight while the assertions run. What the arm did before deferring is the whole subject:
    /// a `box_info()` and an `agents()`, exactly what a probe already awaits there — no client
    /// built, no socket opened, no registry read.
    #[tokio::test]
    async fn the_loop_answers_other_requests_while_an_install_is_in_flight() {
        // A listener that accepts and never replies. Held for the life of the test, so the
        // connection stays open rather than being refused, which is what makes the install stall
        // rather than fail.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let store = MemStore::demo();
        let agent_id = AgentId::new();
        let agent = crate::agent_worker::tests::install_row(agent_id, "demo", true);
        WriteStore::upsert_agent(&store, &agent, None)
            .await
            .expect("the row lands");
        let tmp = tempfile::tempdir().expect("a temporary install root");
        let root = tmp.path().join("agents");
        let plan = crate::agent_worker::tests::demo_plan(
            agent_id,
            root.clone(),
            format!("http://{addr}/archive.zip"),
        );

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(Backend::memory(store)),
            req_rx,
            rep_tx,
            AgentRuntime::production().with_installer(htui_agent::InstallConfig::new(
                format!("http://{addr}"),
                Some(root),
            )),
        );

        for (seq, request) in [
            (
                1,
                StoreRequest::InstallConfirm {
                    plan: Box::new(plan),
                },
            ),
            (2, StoreRequest::Workspaces),
        ] {
            req_tx
                .send(RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request,
                })
                .expect("the worker is alive");
        }

        let first = rep_rx.recv().await.expect("the worker answers");
        assert_eq!(
            first.seq, 2,
            "the loop is free the instant the install is deferred: {:?}",
            first.reply
        );
        assert!(
            matches!(first.reply, StoreReply::Workspaces(_)),
            "and it is a real answer, not a refusal: {:?}",
            first.reply
        );

        drop(req_tx);
        let _ = worker.await;
        silent.abort();
    }

    /// The four login requests are named like every other, and a build with no runtime says so
    /// rather than dropping the reply (MOD-21 D18).
    #[test]
    fn name_arms_are_stable() {
        assert_eq!(StoreRequest::ProjectTypes.name(), "project_types");
        // MOD-117 M1: the six component catalogue requests.
        let kind = ComponentKindId::new();
        let spec = htui_core::model::component_kind::bundled().kinds[0]
            .1
            .clone();
        for (request, name) in [
            (StoreRequest::ComponentKinds, "component_kinds"),
            (
                StoreRequest::AddComponentKind {
                    new: Box::new(NewComponentKind {
                        id: kind,
                        slug: "mine".to_owned(),
                        spec: spec.clone(),
                    }),
                },
                "add_component_kind",
            ),
            (
                StoreRequest::EditComponentKind {
                    id: kind,
                    expected: Utc::now(),
                    spec: Box::new(spec),
                },
                "edit_component_kind",
            ),
            (
                StoreRequest::DeleteComponentKind { id: kind },
                "delete_component_kind",
            ),
            (
                StoreRequest::SetComponentCatalogueUrl { url: None },
                "set_component_catalogue_url",
            ),
            (
                StoreRequest::UpdateComponentCatalogue,
                "update_component_catalogue",
            ),
        ] {
            assert_eq!(request.name(), name);
        }
        // MOD-117 M2 D12: the five of `components::REQUEST_NAMES`, in that order.
        let component = ComponentId::new();
        let components = [
            StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM),
            StoreRequest::ProposeComponentPorts {
                workspace: ids::WORKSPACE_PLATFORM,
                wanted: Vec::new(),
            },
            StoreRequest::AddComponent {
                new: Box::new(NewComponent {
                    id: component,
                    workspace_id: ids::WORKSPACE_PLATFORM,
                    project_id: None,
                    name: "db".to_owned(),
                    kind_id: kind,
                    version: "18".to_owned(),
                    containers: vec!["main".to_owned()],
                    services: Vec::new(),
                    ports: Vec::new(),
                }),
            },
            StoreRequest::RemoveComponent { id: component },
            StoreRequest::SetComponentUse {
                component,
                project: ids::PROJECT_AGY,
                to: UseChoice::Own,
            },
        ];
        assert_eq!(
            components
                .iter()
                .map(StoreRequest::name)
                .collect::<Vec<_>>(),
            components::REQUEST_NAMES
        );
        // MOD-117 M3 D10: the five of `component_host::REQUEST_NAMES`, in that order, none of
        // them one of `components::REQUEST_NAMES`.
        let hosted = [
            StoreRequest::ComponentStatus(ids::WORKSPACE_PLATFORM),
            StoreRequest::StartComponent {
                component,
                project: None,
            },
            StoreRequest::StopComponent {
                component,
                project: Some(ids::PROJECT_AGY),
            },
            StoreRequest::RetireComponents(crate::component_host::Retire::Component {
                workspace: ids::WORKSPACE_PLATFORM,
                component,
            }),
            StoreRequest::SyncComponentSecrets(crate::component_host::ComponentSync::Workspace(
                ids::WORKSPACE_PLATFORM,
            )),
        ];
        assert_eq!(
            hosted.iter().map(StoreRequest::name).collect::<Vec<_>>(),
            crate::component_host::REQUEST_NAMES
        );
        assert!(
            hosted
                .iter()
                .all(|request| !components::REQUEST_NAMES.contains(&request.name())),
            "M2's `serve` never routes them"
        );
        // MOD-116 M3 D15: the five of `workspace_setup::REQUEST_NAMES`, in that order.
        let setup = [
            StoreRequest::NewWorkspace {
                slug: String::new(),
                name: String::new(),
                description: String::new(),
                folder: String::new(),
            },
            StoreRequest::EditWorkspace {
                id: ids::WORKSPACE_PLATFORM,
                expected: Utc::now(),
                patch: WorkspacePatch::default(),
                folder: String::new(),
            },
            StoreRequest::NewProject {
                workspace: ids::WORKSPACE_PLATFORM,
                slug: String::new(),
                name: String::new(),
                description: String::new(),
                source: ProjectSource::NewRepo,
            },
            StoreRequest::TargetChoices(ids::WORKSPACE_PLATFORM),
            StoreRequest::SetWorkspaceTarget {
                workspace: ids::WORKSPACE_PLATFORM,
                expected: Utc::now(),
                target: None,
            },
        ];
        assert_eq!(
            setup.iter().map(StoreRequest::name).collect::<Vec<_>>(),
            workspace_setup::REQUEST_NAMES
        );
        assert_eq!(
            StoreRequest::WorkspaceRunCounts.name(),
            "workspace_run_counts"
        );
        assert_eq!(
            StoreRequest::WorkspaceOverview(ids::WORKSPACE_PLATFORM).name(),
            "workspace_overview"
        );
        assert_eq!(
            StoreRequest::StopWorkspaces {
                mode: StopMode::Graceful,
                targets: Vec::new(),
            }
            .name(),
            "stop_workspaces"
        );
        assert_eq!(
            StoreRequest::ResumeWorkspace {
                workspace: ids::WORKSPACE_PLATFORM,
                decided_on: None,
            }
            .name(),
            "resume_workspace"
        );
        assert_eq!(
            StoreRequest::WorkerLogs { after: None }.name(),
            "worker_logs"
        );
        assert_eq!(StoreRequest::Activity { after: None }.name(), "activity");
        assert_eq!(StoreRequest::SweepRetention.name(), "sweep_retention");
        assert_eq!(
            StoreRequest::AuthStart {
                agent_id: AgentId::new()
            }
            .name(),
            "auth_start"
        );
        assert_eq!(
            StoreRequest::AuthChoose {
                choice: AuthChoice::Logout
            }
            .name(),
            "auth_choose"
        );
        assert_eq!(
            StoreRequest::AuthOpen {
                url: "https://h.invalid/login".to_owned()
            }
            .name(),
            "auth_open"
        );
        assert_eq!(StoreRequest::AuthCancel.name(), "auth_cancel");
        assert_eq!(
            StoreRequest::AuthDeliver {
                url: RedirectUrl::new("http://127.0.0.1:1/".to_owned())
            }
            .name(),
            "auth_deliver"
        );
        assert_eq!(
            StoreRequest::ChatFollow {
                step_id: StepId::new()
            }
            .name(),
            "chat_follow"
        );
    }

    /// The four box requests are named exactly as `box_settings::REQUEST_NAMES` lists them, so
    /// the section's `Failed` match and the worker cannot drift apart (MOD-7 milestone 2, D46;
    /// MOD-51 D4; MOD-122 M2 F9).
    #[test]
    fn box_requests_are_named_as_box_settings_lists_them() {
        assert_eq!(
            [
                StoreRequest::Boxes.name(),
                StoreRequest::EditBox {
                    box_id: BoxId::new(),
                    expected: 0,
                    edit: BoxEdit::default(),
                }
                .name(),
                StoreRequest::SetProbeSpec {
                    overlay: None,
                    expected: None,
                }
                .name(),
                StoreRequest::SetBoxLogLevel {
                    box_id: BoxId::new(),
                    level: LogShipLevel::Debug,
                }
                .name(),
            ],
            box_settings::REQUEST_NAMES
        );
        // MOD-43 M1 P11: served beside them, but not one of them.
        let choices = StoreRequest::RunOnChoices {
            item: ids::HTUI_FEAT_1,
        }
        .name();
        assert_eq!(choices, "run_on_choices");
        assert!(!box_settings::REQUEST_NAMES.contains(&choices));
    }

    /// The five target requests are named exactly as `target_settings::REQUEST_NAMES` lists
    /// them, so the section's `Failed` match and the worker cannot drift apart (MOD-44 M3,
    /// MOD-131 M1, M3).
    #[test]
    fn target_requests_are_named_as_target_settings_lists_them() {
        assert_eq!(
            [
                StoreRequest::Targets.name(),
                StoreRequest::AddDockerTarget {
                    name: String::new(),
                    image: String::new(),
                }
                .name(),
                StoreRequest::RetireTarget {
                    id: htui_core::model::TargetId::new(),
                    expected: Utc::now(),
                }
                .name(),
                StoreRequest::AddSshTarget {
                    name: String::new(),
                    host: String::new(),
                    user: None,
                    port: None,
                }
                .name(),
                StoreRequest::AddSshDockerTarget {
                    name: String::new(),
                    host: String::new(),
                    user: None,
                    port: None,
                    image: String::new(),
                }
                .name(),
            ],
            target_settings::REQUEST_NAMES
        );
    }

    /// MOD-44 M3 P38: an add offline is refused before any read, by name.
    #[tokio::test]
    async fn try_serve_refuses_an_add_offline() {
        let root = tempfile::tempdir().expect("a throwaway config root");
        let cache = CacheStore::open(root.path(), "targets-offline", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let backend = Backend::Offline {
            cache,
            since: Some(Utc::now()),
        };
        let request = StoreRequest::AddDockerTarget {
            name: "dev".to_owned(),
            image: "img:1".to_owned(),
        };
        match try_serve(&backend, &request).await {
            Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
            other => panic!("offline, the add is unreachable: {other:?}"),
        }
    }

    /// The three agent registry requests are named exactly as `agent_settings::REQUEST_NAMES`
    /// lists them, so the section's `Failed` match and the worker cannot drift apart (MOD-23
    /// D241).
    #[test]
    fn agent_requests_are_named_as_agent_settings_lists_them() {
        let draft = agent_settings::draft_of(&htui_core::model::agent::seed_rows(Utc::now())[0]);
        assert_eq!(
            [
                StoreRequest::CreateAgent {
                    name: "agent-x".to_owned(),
                    draft: draft.clone(),
                    settings_from: None,
                }
                .name(),
                StoreRequest::EditAgent {
                    agent_id: AgentId::new(),
                    expected: Utc::now(),
                    draft,
                }
                .name(),
                StoreRequest::SetAgentOnBox {
                    agent_id: AgentId::new(),
                    enabled: false,
                }
                .name(),
            ],
            agent_settings::REQUEST_NAMES
        );
    }

    /// The seven queue requests are named exactly as `QUEUE_REQUEST_NAMES` lists them, so the
    /// Backlog's `Failed` match and the worker cannot drift apart (MOD-12 D9).
    #[test]
    fn queue_requests_are_named_as_queue_request_names_lists_them() {
        assert_eq!(
            [
                StoreRequest::QueueState.name(),
                StoreRequest::QueueItem {
                    item: ids::HTUI_ANA_2,
                    workspace: ids::WORKSPACE_PLATFORM,
                }
                .name(),
                StoreRequest::DequeueItem {
                    item: ids::HTUI_ANA_2,
                }
                .name(),
                StoreRequest::ResumeQueue {
                    expect_paused: true,
                }
                .name(),
                StoreRequest::PauseQueue { expect: None }.name(),
                StoreRequest::QueueOverview.name(),
                StoreRequest::MoveQueueEntry {
                    item: ids::HTUI_ANA_2,
                    to: QueueMove::Up,
                }
                .name(),
            ],
            QUEUE_REQUEST_NAMES
        );
    }

    /// The three queue-setting requests are named exactly as `queue_settings::REQUEST_NAMES` lists
    /// them, so the section's `Failed` match and the worker cannot drift apart (MOD-12 M2 D9).
    #[test]
    fn queue_settings_requests_are_named_as_request_names_lists_them() {
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        assert_eq!(
            [
                StoreRequest::QueueSettings(scope.clone()).name(),
                StoreRequest::SetQueueSetting {
                    scope: scope.clone(),
                    target: QueueTarget::Box(ids::BOX),
                    key: QueueSetting::MaxConcurrentItems,
                    value: Value::from(1),
                    expected: QueueToken::EditVersion(0),
                }
                .name(),
                StoreRequest::ClearQueueSetting {
                    scope,
                    target: QueueTarget::Box(ids::BOX),
                    key: QueueSetting::MaxConcurrentItems,
                    expected: QueueToken::EditVersion(0),
                }
                .name(),
            ],
            queue_settings::REQUEST_NAMES
        );
    }

    /// MOD-12 D9: `QueueState` answers this box's entries and whether its queue runs. The demo
    /// box has no entry and no open batch, so it is paused (D2); a queued item is listed.
    #[tokio::test]
    async fn queue_state_answers_the_box_queue() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
            panic!("`QueueState` answers `Queue`");
        };
        assert_eq!(
            view,
            QueueView {
                entries: Vec::new(),
                open_batch: None,
                demo: true,
            }
        );

        store
            .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, Utc::now())
            .await
            .expect("the item is queued");
        let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
            panic!("`QueueState` answers `Queue`");
        };
        assert_eq!(view.entries, vec![ids::HTUI_ANA_2]);
        assert_eq!(view.open_batch, None, "queueing never resumes (D2)");
    }

    /// MOD-12 D9: a pause with no open batch writes nothing and says so.
    #[tokio::test]
    async fn pause_on_a_paused_box_says_already() {
        match serve(&demo(), &StoreRequest::PauseQueue { expect: None }).await {
            StoreReply::QueueWritten { write, view } => {
                assert_eq!(
                    write,
                    QueueWrite::Paused {
                        live: 0,
                        already: true,
                    }
                );
                assert_eq!(view.open_batch, None);
            }
            other => panic!("a pause answers `QueueWritten`: {other:?}"),
        }
    }

    /// One queue write through `serve`: what it wrote and the queue it answered.
    async fn written(backend: &Backend, request: StoreRequest) -> (QueueWrite, QueueView) {
        match serve(backend, &request).await {
            StoreReply::QueueWritten { write, view } => (write, view),
            other => panic!("{request:?} answers `QueueWritten`: {other:?}"),
        }
    }

    /// MOD-12 M3 review R1 M1: a pause names the batch its sender saw open. When that batch closed
    /// since (a stalled batch closes on its own, L4) nothing is written and nothing opens: the
    /// answer is `Stale` with the queue as it is now, so the sender redraws it.
    #[tokio::test]
    async fn a_pause_naming_a_batch_that_closed_is_refused_with_the_queue_now() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let seen = store
            .open_batch(ids::BOX, ids::USER, Utc::now())
            .await
            .expect("the batch opens")
            .id;
        store
            .close_drained_batch(seen, &[], Utc::now())
            .await
            .expect("the store answers")
            .expect("the stalled batch closed");

        let (write, view) =
            written(&backend, StoreRequest::PauseQueue { expect: Some(seen) }).await;

        assert_eq!(write, QueueWrite::Stale { pause: true });
        assert_eq!(view.open_batch, None, "the queue as it is now");
        assert_eq!(
            store.open_batch_of(ids::BOX).await.expect("reads"),
            None,
            "nothing opened"
        );
        let last = store
            .last_closed_batch(ids::BOX)
            .await
            .expect("reads")
            .expect("a batch closed");
        assert_eq!(
            (last.id, last.closed_reason),
            (seen, Some(BatchClose::Drained)),
            "the close is the runner's, not a pause"
        );
    }

    /// MOD-12 M3 review R1 M1: a pause naming a batch that is no longer the open one leaves the
    /// open one (a resume since) running; a pause naming the open one closes it as before.
    #[tokio::test]
    async fn a_pause_closes_only_the_batch_its_sender_saw() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let seen = store
            .open_batch(ids::BOX, ids::USER, Utc::now())
            .await
            .expect("the batch opens")
            .id;
        store
            .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
            .await
            .expect("the batch closes");
        let now = store
            .open_batch(ids::BOX, ids::USER, Utc::now())
            .await
            .expect("another opens")
            .id;

        let (write, view) =
            written(&backend, StoreRequest::PauseQueue { expect: Some(seen) }).await;
        assert_eq!(write, QueueWrite::Stale { pause: true });
        assert_eq!(
            view.open_batch,
            Some(now),
            "the resumed batch is left running"
        );

        let (write, view) = written(&backend, StoreRequest::PauseQueue { expect: Some(now) }).await;
        assert_eq!(
            write,
            QueueWrite::Paused {
                live: 0,
                already: false
            }
        );
        assert_eq!(view.open_batch, None);
    }

    /// MOD-12 M3 review R1 M1: a resume from a view that saw the queue paused is refused when a
    /// batch is open by the time it arrives; nothing new opens. Over a paused queue it resumes.
    #[tokio::test]
    async fn a_resume_expecting_a_paused_queue_is_refused_over_a_running_one() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let open = store
            .open_batch(ids::BOX, ids::USER, Utc::now())
            .await
            .expect("the batch opens")
            .id;

        let (write, view) = written(
            &backend,
            StoreRequest::ResumeQueue {
                expect_paused: true,
            },
        )
        .await;
        assert_eq!(write, QueueWrite::Stale { pause: false });
        assert_eq!(view.open_batch, Some(open), "the same batch, none new");

        // Unconditional, as before M3 R1: idempotent.
        let (write, view) = written(
            &backend,
            StoreRequest::ResumeQueue {
                expect_paused: false,
            },
        )
        .await;
        assert_eq!(write, QueueWrite::Resumed { already: true });
        assert_eq!(view.open_batch, Some(open));

        store
            .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
            .await
            .expect("the batch closes");
        let (write, view) = written(
            &backend,
            StoreRequest::ResumeQueue {
                expect_paused: true,
            },
        )
        .await;
        assert_eq!(write, QueueWrite::Resumed { already: false });
        assert!(view.open_batch.is_some_and(|batch| batch != open));
    }

    /// MOD-125 D3: `QueueItem` records the scope's workspace on the entry it writes, so the run
    /// `admit` creates from it is gated by that workspace's stop.
    #[tokio::test]
    async fn queue_item_records_the_scope_workspace() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let (write, view) = written(
            &backend,
            StoreRequest::QueueItem {
                item: ids::HTUI_ANA_2,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        )
        .await;
        assert_eq!(
            write,
            QueueWrite::Queued {
                item: ids::HTUI_ANA_2
            }
        );
        assert!(view.entries.contains(&ids::HTUI_ANA_2), "{view:?}");
        let entries = store.queue_entries(ids::BOX).await.expect("reads");
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.item_id, entry.workspace_id))
                .collect::<Vec<_>>(),
            [(ids::HTUI_ANA_2, Some(ids::WORKSPACE_PLATFORM))],
            "the entry carries the workspace the request named"
        );
    }

    /// MOD-12 D9 (review L1): an item queued on another box stays there (one box per item, D1),
    /// so `Q` from this box is refused with where to dequeue it rather than answered `Queued`
    /// with a count that leaves it out. This box's view still lacks it.
    #[tokio::test]
    async fn queueing_an_item_queued_on_another_box_is_refused() {
        let mut data = demo_data();
        let mut elsewhere = data.boxes[0].clone();
        elsewhere.id = BoxId::new();
        elsewhere.hostname = "elsewhere".to_owned();
        let other = elsewhere.id;
        data.boxes.push(elsewhere);
        let store = MemStore::from_demo(data);
        store
            .queue_item(ids::HTUI_ANA_2, other, None, ids::USER, Utc::now())
            .await
            .expect("the item is queued on the other box");
        let backend = Backend::memory(store);

        match serve(
            &backend,
            &StoreRequest::QueueItem {
                item: ids::HTUI_ANA_2,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        )
        .await
        {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "queue_item");
                assert_eq!(
                    message,
                    "the item is queued on another box; dequeue it there"
                );
            }
            other => panic!("an item queued elsewhere is refused: {other:?}"),
        }
        let StoreReply::Queue(view) = serve(&backend, &StoreRequest::QueueState).await else {
            panic!("`QueueState` answers `Queue`");
        };
        assert!(
            !view.entries.contains(&ids::HTUI_ANA_2),
            "the entry stays on the other box: {view:?}"
        );
    }

    /// MOD-66 D7, blueprint B12: the tool-paths write is named by its own const, outside
    /// `agent_settings::REQUEST_NAMES`, and a build with no agent runtime refuses it by name. This
    /// pins `try_serve`'s arm.
    #[tokio::test]
    async fn set_tool_paths_is_named_and_refused_without_a_runtime() {
        let request = StoreRequest::SetToolPaths {
            agent_id: AgentId::new(),
            paths: BTreeMap::new(),
        };
        assert_eq!(request.name(), agent_settings::SET_TOOL_PATHS);
        assert_eq!(agent_settings::SET_TOOL_PATHS, "set_tool_paths");
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "set_tool_paths");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a tool-paths write with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-66 D7, blueprint H-4 and B13: the store loop's runtime list is a wildcard match, so a
    /// forgotten line would compile and fall through to `try_serve`'s "no agent runtime in this
    /// build". The loop hands the request to the runtime instead, which answers it exactly once
    /// at its address, with its own sentence: "not a chat request" before the handler lands (T2),
    /// the handler's refusal of an unknown agent after it (T3).
    #[tokio::test]
    async fn the_loop_hands_set_tool_paths_to_the_agent_runtime() {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(Backend::memory(MemStore::demo())),
            req_rx,
            rep_tx,
            AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
        );
        req_tx
            .send(RequestEnvelope {
                seq: 7,
                origin: Origin::App,
                request: StoreRequest::SetToolPaths {
                    agent_id: AgentId::new(),
                    paths: BTreeMap::new(),
                },
            })
            .expect("the worker is alive");
        drop(req_tx);
        tokio::time::timeout(std::time::Duration::from_secs(5), worker)
            .await
            .expect("the worker stops with its channel")
            .expect("the worker does not panic");

        // The loop has stopped, so everything it answered is queued.
        let mut replies = Vec::new();
        while let Ok(envelope) = rep_rx.try_recv() {
            replies.push(envelope);
        }
        let [envelope] = replies.as_slice() else {
            panic!("exactly one reply: {replies:?}")
        };
        assert_eq!(envelope.seq, 7);
        match &envelope.reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(*request, "set_tool_paths");
                assert_ne!(
                    message, "no agent runtime in this build",
                    "the loop routed the request to try_serve, not to the agent runtime"
                );
                assert!(
                    message.contains("not found"),
                    "the handler's own refusal of an unknown agent (review N2): {message}"
                );
            }
            other => panic!("an unknown agent is refused: {other:?}"),
        }
    }

    /// A shell with no agent runtime answers each of the four by name, exactly once, rather than
    /// serving a login from the loop or dropping the reply (MOD-21 D18).
    #[tokio::test]
    async fn try_serve_without_a_runtime_refuses_all_four_by_name() {
        for (request, name) in [
            (
                StoreRequest::AuthStart {
                    agent_id: AgentId::new(),
                },
                "auth_start",
            ),
            (
                StoreRequest::AuthChoose {
                    choice: AuthChoice::Method("m-one".to_owned()),
                },
                "auth_choose",
            ),
            (
                StoreRequest::AuthOpen {
                    url: "https://h.invalid/login".to_owned(),
                },
                "auth_open",
            ),
            (StoreRequest::AuthCancel, "auth_cancel"),
        ] {
            match serve(&demo(), &request).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, name);
                    assert_eq!(message, "no agent runtime in this build");
                }
                other => panic!("a login with no runtime is refused, not served: {other:?}"),
            }
        }
    }

    /// MOD-117 M1 D12: the catalogue update reads the network from the runtime's own task, so a
    /// shell with no runtime refuses it by name, once, rather than serving it from the loop.
    #[tokio::test]
    async fn try_serve_without_a_runtime_refuses_the_update_by_name() {
        match serve(&demo(), &StoreRequest::UpdateComponentCatalogue).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "update_component_catalogue");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("an update with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-22 D266: the pasted address carries an authorization code, so neither the request's
    /// `Debug` nor its envelope's prints it.
    #[test]
    fn an_auth_deliver_request_debugs_without_its_url() {
        let pasted = "http://127.0.0.1:39879/?code=CODE-SENTINEL-4f1c&state=STATE-SENTINEL-9a2e";
        let request = StoreRequest::AuthDeliver {
            url: RedirectUrl::new(pasted.to_owned()),
        };
        let envelope = RequestEnvelope {
            seq: 7,
            origin: Origin::App,
            request: request.clone(),
        };
        for shown in [
            format!("{request:?}"),
            format!("{request:#?}"),
            format!("{envelope:?}"),
            format!("{envelope:#?}"),
        ] {
            assert!(shown.contains("RedirectUrl(<redacted>)"), "{shown}");
            assert!(!shown.contains("CODE-SENTINEL-4f1c"), "the code leaked");
            assert!(!shown.contains("STATE-SENTINEL-9a2e"), "the state leaked");
        }
    }

    /// MOD-55: a help request whose body and request are sentinels.
    fn edit_help_request() -> StoreRequest {
        StoreRequest::EditHelp {
            project_id: ids::PROJECT_HTUI,
            agent_id: AgentId::new(),
            prompt: htui_core::prompt::edit_help::HelpPrompt {
                target: htui_core::prompt::edit_help::HelpTarget::Skill {
                    name: "rust-style".to_owned(),
                },
                body: "BODY-SENTINEL-7d3e".to_owned(),
                request: "REQUEST-SENTINEL-2b9a".to_owned(),
            },
        }
    }

    /// MOD-55 W-1: the help request's name is the shared constant the editors match on.
    #[test]
    fn an_edit_help_request_is_named_edit_help() {
        assert_eq!(EDIT_HELP, "edit_help");
        assert_eq!(edit_help_request().name(), EDIT_HELP);
    }

    /// MOD-55 W-2 (H-11): the body and the request may hold a secret, so neither the request's
    /// `Debug` nor its envelope's prints them.
    #[test]
    fn an_edit_help_request_debugs_without_its_body() {
        let request = edit_help_request();
        let envelope = RequestEnvelope {
            seq: 7,
            origin: Origin::App,
            request: request.clone(),
        };
        for shown in [
            format!("{request:?}"),
            format!("{request:#?}"),
            format!("{envelope:?}"),
            format!("{envelope:#?}"),
        ] {
            assert!(shown.contains("rust-style"), "{shown}");
            assert!(!shown.contains("BODY-SENTINEL"), "the body leaked: {shown}");
            assert!(
                !shown.contains("REQUEST-SENTINEL"),
                "the request leaked: {shown}"
            );
        }
    }

    /// MOD-55 W-3: a build with no agent runtime refuses a help by name, exactly once.
    #[tokio::test]
    async fn edit_help_without_a_runtime_is_refused_by_name() {
        match serve(&demo(), &edit_help_request()).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, EDIT_HELP);
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a help with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-118 M3 D4: a rewrite request whose description is a sentinel.
    fn requirement_rewrite_request() -> StoreRequest {
        use htui_core::prompt::requirement_rewrite::{RewritePrompt, RewriteScope};
        StoreRequest::RequirementRewrite {
            project_id: ids::PROJECT_HTUI,
            prompt: RewritePrompt {
                description: "DESCRIPTION-SENTINEL-5c1f".to_owned(),
                scope: RewriteScope::Project {
                    slug: "htui".to_owned(),
                },
                parents: Vec::new(),
                areas: Vec::new(),
                members: Vec::new(),
            },
        }
    }

    /// MOD-118 M3 D4: the rewrite's name and its no-light-model sentence are the shared
    /// constants the modal matches on.
    #[test]
    fn a_requirement_rewrite_request_is_named_requirement_rewrite() {
        assert_eq!(REQUIREMENT_REWRITE, "requirement_rewrite");
        assert_eq!(requirement_rewrite_request().name(), REQUIREMENT_REWRITE);
        assert_eq!(
            NO_LIGHT_MODEL,
            "no light model is set (Settings \u{203a} Prompt \u{203a} Light model)"
        );
    }

    /// MOD-118 M3 D6: the description may hold a secret, so neither the request's `Debug` nor
    /// its envelope's prints it.
    #[test]
    fn a_requirement_rewrite_request_debugs_without_its_description() {
        let request = requirement_rewrite_request();
        let envelope = RequestEnvelope {
            seq: 7,
            origin: Origin::App,
            request: request.clone(),
        };
        for shown in [
            format!("{request:?}"),
            format!("{request:#?}"),
            format!("{envelope:?}"),
            format!("{envelope:#?}"),
        ] {
            assert!(shown.contains("RequirementRewrite"), "{shown}");
            assert!(
                !shown.contains("DESCRIPTION-SENTINEL"),
                "the description leaked: {shown}"
            );
        }
    }

    /// MOD-118 M3 D4: a build with no agent runtime refuses a rewrite by name, exactly once.
    #[tokio::test]
    async fn requirement_rewrite_without_a_runtime_is_refused_by_name() {
        match serve(&demo(), &requirement_rewrite_request()).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, REQUIREMENT_REWRITE);
                assert_eq!(message, NO_AGENT_RUNTIME);
            }
            other => panic!("a rewrite with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-22's delivery joins MOD-21's four: a build with no agent runtime refuses it by name,
    /// exactly once, rather than dropping it (D283).
    #[tokio::test]
    async fn auth_deliver_without_a_runtime_is_refused_by_name() {
        let request = StoreRequest::AuthDeliver {
            url: RedirectUrl::new("http://127.0.0.1:1/?code=c&state=s".to_owned()),
        };
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "auth_deliver");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a delivery with no runtime is refused, not served: {other:?}"),
        }
    }

    /// `R-NF-3` for a login, and the reason it is deferred at all: a flow waits on a **human** for
    /// as long as the browser round trip takes, and the loop must serve everything else while it
    /// does.
    ///
    /// The fixture never answers `authenticate`, so the flow is provably still running while the
    /// assertions hold. What the arm did before deferring is the whole subject: a `box_info()` and
    /// an `agents()`, exactly what a probe and an install already await there — no spawn on the
    /// loop, no writer left behind.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_loop_answers_other_requests_while_a_login_waits_for_a_human() {
        let tmp = tempfile::tempdir().expect("a throwaway directory");
        let (store, agent_id) = crate::agent_worker::tests::auth::login_store(
            tmp.path(),
            &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")],
        )
        .await;

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(Backend::memory(store)),
            req_rx,
            rep_tx,
            crate::agent_worker::tests::auth::login_runtime(tmp.path()),
        );

        for (seq, request) in [
            (1, StoreRequest::AuthStart { agent_id }),
            (2, StoreRequest::Workspaces),
        ] {
            req_tx
                .send(RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request,
                })
                .expect("the worker is alive");
        }

        let first = rep_rx.recv().await.expect("the worker answers");
        assert_eq!(
            first.seq, 2,
            "the loop is free the instant the login is deferred: {:?}",
            first.reply
        );
        assert!(
            matches!(first.reply, StoreReply::Workspaces(_)),
            "and it is a real answer, not a refusal: {:?}",
            first.reply
        );

        req_tx
            .send(RequestEnvelope {
                seq: 3,
                origin: Origin::App,
                request: StoreRequest::AuthCancel,
            })
            .expect("the worker is alive");

        drop(req_tx);
        let _ = worker.await;
    }

    /// Blueprint §8.10, §10.5, D181: a promotion's engine writes are answered `Orch(Promoted)`, and
    /// the runtime's `Attach` event reaches the loop, which binds the Chat tab's runtime to the
    /// promoted step — `ChatAccepted` on that step, both at the request's `seq` and origin.
    #[tokio::test]
    async fn a_promotion_reaches_the_attach_hand_off() {
        use crate::run_worker::tests::{Fixture, start_run, step_at};
        use crate::run_worker::{OrchReply, OrchRequest};
        use htui_agent::conformance::{Script, ScriptEvent};
        use htui_agent::event::{DoneEvent, DriverEvent};

        let fixture = Fixture::new().await;
        // The chat's own transport: the fixture's scripted row is `acp`, and the chat runtime
        // reaches it by row data like the walk does.
        let adapter = htui_agent::fake::FakeAdapter::new();
        adapter.load(Script::one_turn(vec![ScriptEvent::Emit(
            DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            }),
        )]));
        let mut factory = htui_agent::registry::DriverFactory::new();
        factory.register("acp", Box::new(adapter));

        let (requests, requests_rx) = mpsc::unbounded_channel();
        let (replies_tx, mut replies) = mpsc::unbounded_channel();
        let _worker = spawn_with_runtimes(
            Started::detached(Backend::memory(fixture.store.clone())),
            requests_rx,
            replies_tx,
            AgentRuntime::new(factory).with_grace(std::time::Duration::ZERO),
            fixture.runtime(),
        );
        let send = |seq, origin, request| {
            requests
                .send(RequestEnvelope {
                    seq,
                    origin,
                    request,
                })
                .expect("the worker is running");
        };
        let mut seen: Vec<ReplyEnvelope> = Vec::new();
        let mut next_at = async |seq: Seq| loop {
            if let Some(at) = seen.iter().position(|envelope| {
                envelope.seq == seq && !matches!(envelope.reply, StoreReply::RunStream(_))
            }) {
                return seen.remove(at);
            }
            let envelope = tokio::time::timeout(std::time::Duration::from_secs(20), replies.recv())
                .await
                .unwrap_or_else(|_| panic!("no reply at seq {seq}"))
                .expect("the worker is running");
            seen.push(envelope);
        };

        send(1, Origin::App, start_run(ids::HTUI_ANA_2));
        let started = next_at(1).await;
        let StoreReply::Orch(OrchReply::Done(outcome)) = started.reply else {
            panic!("a start answers Done: {:?}", started.reply)
        };
        let htui_orch::CommandOutcome::Started { run, .. } = *outcome else {
            panic!("a start answers Started")
        };
        let step = step_at(&fixture, run, 0).await;

        let chat = Origin::Tab(TabId("chat"));
        send(
            2,
            chat.clone(),
            StoreRequest::Orch(OrchRequest::Command(htui_orch::Command::PromoteStep {
                run,
                step: step.id,
                chat_open: false,
            })),
        );

        let first = next_at(2).await;
        assert_eq!(first.origin, chat);
        assert!(
            matches!(first.reply, StoreReply::Orch(OrchReply::Promoted { step: promoted, run: of, .. })
                if promoted == step.id && of == run),
            "{:?}",
            first.reply
        );
        let second = next_at(2).await;
        assert_eq!(second.origin, chat);
        assert!(
            matches!(second.reply, StoreReply::ChatAccepted { step_id, .. } if step_id == step.id),
            "the chat is bound to the promoted step: {:?}",
            second.reply
        );
    }

    /// MOD-69 plan D4: offline the waiting list reads the mirror and leaves the permissions
    /// unknown (they are not mirrored), rather than failing the whole reply.
    #[tokio::test]
    async fn serve_waiting_offline_leaves_permissions_unknown() {
        // A non-`Memory` backend: nothing here may reach the developer's own OS keyring.
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-waiting-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache,
            since: Some(Utc::now()),
        };
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        match try_serve(&backend, &StoreRequest::Waiting { scope }).await {
            Ok(StoreReply::Waiting {
                scope: answered,
                view,
            }) => {
                assert_eq!(answered.workspace_id, ids::WORKSPACE_PLATFORM);
                assert!(!view.permissions_known, "offline permissions are unknown");
                assert!(
                    view.offline,
                    "the reply says it was read offline (review L3)"
                );
                assert!(view.rows.is_empty(), "an empty mirror owes nothing");
                assert_eq!(view.working, 0);
            }
            other => panic!("an offline waiting read is a view: {other:?}"),
        }
    }

    /// MOD-112 M5 D11: with a writer the list reads the scope's pending drafts, one `draft` row
    /// each on its proposing item and step, which leaves its run working. Offline there is no
    /// draft read at all (the mirror has no `item_draft`, plan D8); review R1 L9 dropped the
    /// offline half, which passed over an empty mirror whatever it read.
    #[tokio::test]
    async fn serve_waiting_lists_a_pending_draft() {
        let store = MemStore::demo();
        // `RUN_4` (`htui` FEAT-1, running, no lease) gains the step that proposes.
        let step = store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: ids::RUN_4,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "prd".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: htui_core::model::StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create_step")
            .id;
        let draft = htui_core::store::DraftStore::propose_draft(
            &store,
            htui_core::store::StepFence::Unleased,
            htui_core::model::NewDraft {
                id: DraftId::new(),
                project_id: ids::PROJECT_AGY,
                kind_id: ids::KIND_AGY_FEAT,
                title: "Split the parser".to_owned(),
                body: String::new(),
                step,
            },
        )
        .await
        .expect("the draft lands");
        let backend = Backend::memory(store);
        let scope = platform_scope(&backend).await;
        let StoreReply::Waiting { view, .. } =
            serve(&backend, &StoreRequest::Waiting { scope }).await
        else {
            panic!("wrong reply variant")
        };
        let drafted: Vec<&WaitingRow> = view
            .rows
            .iter()
            .filter(|row| matches!(row.reason, WaitingReason::Draft(_)))
            .collect();
        assert_eq!(
            drafted,
            [&WaitingRow {
                item: ids::HTUI_FEAT_1,
                item_key: "FEAT-1".into(),
                project: ids::PROJECT_HTUI,
                display_key: "htui:FEAT-1".into(),
                run: Some(ids::RUN_4),
                step: Some(step),
                step_label: "prd 0.1".into(),
                reason: WaitingReason::Draft(DraftRef {
                    number: draft.number,
                    id: draft.id,
                }),
                text: format!("draft:{} · agy · FEAT · Split the parser", draft.number),
                since: draft.created_at,
            }]
        );
        assert_eq!(view.working, 2, "the proposing run is still working");
    }

    /// MOD-118 M4 D11: the list also reads the scope's pending requirement drafts, one `draft`
    /// row each on its proposing item and step, after the item drafts of that step.
    #[tokio::test]
    async fn serve_waiting_lists_a_pending_requirement_draft() {
        let store = MemStore::demo();
        let step = store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: ids::RUN_4,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "prd".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: htui_core::model::StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create_step")
            .id;
        let item_draft = htui_core::store::DraftStore::propose_draft(
            &store,
            htui_core::store::StepFence::Unleased,
            htui_core::model::NewDraft {
                id: DraftId::new(),
                project_id: ids::PROJECT_AGY,
                kind_id: ids::KIND_AGY_FEAT,
                title: "Split the parser".to_owned(),
                body: String::new(),
                step,
            },
        )
        .await
        .expect("the item draft lands");
        let target = htui_core::store::WorkerStore::requirement(&store, ids::REQ_PLT_1)
            .await
            .expect("the read")
            .expect("the demo's W-PLT-1");
        let amend = htui_core::store::DraftStore::propose_requirement_draft(
            &store,
            htui_core::store::StepFence::Unleased,
            htui_core::model::NewRequirementDraft {
                id: DraftId::new(),
                op: htui_core::model::RequirementDraftOp::Amend,
                project_id: target.project_id,
                target_id: Some(target.id),
                base_version: Some(target.version),
                body: Some("A tighter body.".to_owned()),
                rationale: None,
                priority: None,
                why: "Tighten the wording.\nSecond line.".to_owned(),
                parts: Vec::new(),
                step,
            },
        )
        .await
        .expect("the requirement draft lands");
        let backend = Backend::memory(store);
        let scope = platform_scope(&backend).await;
        let StoreReply::Waiting { view, .. } =
            serve(&backend, &StoreRequest::Waiting { scope }).await
        else {
            panic!("wrong reply variant")
        };
        let drafted: Vec<(WaitingReason, &str)> = view
            .rows
            .iter()
            .filter(|row| {
                matches!(
                    row.reason,
                    WaitingReason::Draft(_) | WaitingReason::RequirementDraft(_)
                )
            })
            .map(|row| (row.reason, row.text.as_str()))
            .collect();
        assert_eq!(
            drafted,
            [
                (
                    WaitingReason::Draft(item_draft.reference()),
                    format!(
                        "draft:{} · agy · FEAT · Split the parser",
                        item_draft.number
                    )
                    .as_str()
                ),
                (
                    WaitingReason::RequirementDraft(amend.reference()),
                    format!(
                        "draft:{} · @platform · amend W-PLT-1 · Tighten the wording.",
                        amend.number
                    )
                    .as_str()
                ),
            ]
        );
        assert_eq!(view.working, 2, "the proposing run is still working");
    }

    /// MOD-154 D7: `serve_waiting` reads `DraftStore::pending_status_requests` online and leaves
    /// `working` unaffected.
    #[tokio::test]
    async fn serve_waiting_lists_a_pending_status_request() {
        let store = MemStore::demo();
        let step = store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: ids::RUN_4,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "prd".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: htui_core::model::StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create_step")
            .id;
        let req = htui_core::store::DraftStore::propose_status_request(
            &store,
            htui_core::store::StepFence::Unleased,
            htui_core::model::NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Closed,
                resolution: Some(htui_core::model::Resolution::Done),
                reason: "ready\nto close".to_owned(),
                step,
            },
        )
        .await
        .expect("propose_status_request");
        let backend = Backend::memory(store);
        let scope = platform_scope(&backend).await;
        let StoreReply::Waiting { view, .. } =
            serve(&backend, &StoreRequest::Waiting { scope }).await
        else {
            panic!("wrong reply variant")
        };
        let requested: Vec<&WaitingRow> = view
            .rows
            .iter()
            .filter(|row| matches!(row.reason, WaitingReason::StatusRequest(_)))
            .collect();
        assert_eq!(
            requested,
            [&WaitingRow {
                item: ids::HTUI_FEAT_1,
                item_key: "FEAT-1".into(),
                project: ids::PROJECT_HTUI,
                display_key: "htui:FEAT-1".into(),
                run: Some(ids::RUN_4),
                step: Some(step),
                step_label: "prd 0.1".into(),
                reason: WaitingReason::StatusRequest(req.id),
                text: "request closed (done): ready to close".into(),
                since: req.created_at,
            }]
        );
        assert_eq!(view.working, 2, "the proposing run is still working");
    }

    /// MOD-69 review R2 (L4): the `Waiting` arm itself, over a backend with a writer whose
    /// permission read fails. Anything but `Unreachable` still answers the candidate rows with the
    /// permissions unknown (and not offline); `Unreachable` fails the reply, so `go_offline` fires.
    #[tokio::test]
    async fn a_waiting_read_survives_a_failing_permission_read_but_not_an_unreachable_one() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let StoreReply::Waiting { view: expected, .. } = serve(
            &backend,
            &StoreRequest::Waiting {
                scope: scope.clone(),
            },
        )
        .await
        else {
            panic!("wrong reply variant")
        };
        assert!(!expected.rows.is_empty(), "the demo platform owes rows");

        match serve_waiting(&backend, &scope, async |_, _| {
            Err(StoreError::Backend("relation gone".into()))
        })
        .await
        {
            Ok(StoreReply::Waiting {
                scope: answered,
                view,
            }) => {
                assert_eq!(answered, scope);
                assert!(
                    !view.permissions_known,
                    "the failed read leaves them unknown"
                );
                assert!(!view.offline, "a backend with a writer is not offline");
                assert_eq!(view.rows, expected.rows, "the candidate rows survive");
                assert_eq!(view.working, expected.working);
            }
            other => panic!("a failed permission read degrades: {other:?}"),
        }

        assert!(matches!(
            serve_waiting(&backend, &scope, async |_, _| {
                Err(StoreError::Unreachable("down".into()))
            })
            .await,
            Err(StoreError::Unreachable(_))
        ));
    }

    /// MOD-69 review L4: a permission read that fails for any reason but `Unreachable` leaves the
    /// permissions unknown rather than failing the whole `Waiting` reply; `Unreachable` still
    /// propagates, so `go_offline` drops the backend.
    #[test]
    fn a_failing_permission_read_degrades_and_unreachable_propagates() {
        assert_eq!(
            permissions_or_unknown(Ok(Vec::new())).expect("a read"),
            Some(Vec::new())
        );
        assert_eq!(
            permissions_or_unknown(Err(StoreError::Backend("relation gone".into())))
                .expect("degraded, not failed"),
            None,
            "permissions_known = false"
        );
        assert!(matches!(
            permissions_or_unknown(Err(StoreError::Unreachable("down".into()))),
            Err(StoreError::Unreachable(_))
        ));
    }

    /// MOD-42 plan D14, OQ-4: offline the Runs pane's relay read is an **empty** view, never a
    /// `Failed` (the status line) or an `Unreachable` (`go_offline`), and an answer (or a MOD-70
    /// follow-up) is refused with `DATABASE_UNREACHABLE` before anything is sent.
    #[tokio::test]
    async fn relay_reads_are_empty_offline_and_answers_are_refused() {
        // A non-`Memory` backend: nothing here may reach the developer's own OS keyring.
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-relay-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };

        let item = ids::HTUI_FEAT_3;
        match try_serve(&backend, &StoreRequest::RelayView { item }).await {
            Ok(StoreReply::RelayView {
                item: asked,
                view,
                live,
            }) => {
                assert_eq!(asked, item);
                assert_eq!(*view, RelayView::default(), "offline the view is empty");
                // MOD-43 M3 P9: offline nothing is read; the pane labels every live run unknown.
                assert_eq!(live, LiveView::Offline, "offline the liveness is Offline");
            }
            other => panic!("an offline relay read is an empty view: {other:?}"),
        }
        assert_eq!(StoreRequest::RelayView { item }.name(), "relay_view");

        let answer = StoreRequest::AnswerPermission {
            permission: PermissionId::new(),
            option_id: "allow".to_owned(),
        };
        assert_eq!(answer.name(), "answer_permission");
        match try_serve(&backend, &answer).await {
            Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
            other => panic!("an offline answer is refused before anything is sent: {other:?}"),
        }

        // MOD-70 D13: a follow-up, the other relay write, is refused the same way.
        let follow_up = StoreRequest::FollowUp {
            step: ids::STEP_R2_PRD,
            text: FollowUpText::new("use the smaller fixture".to_owned())
                .expect("plain prose is a follow-up"),
        };
        assert_eq!(follow_up.name(), "follow_up");
        match try_serve(&backend, &follow_up).await {
            Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
            other => panic!("an offline follow-up is refused before anything is sent: {other:?}"),
        }

        cache.close().await;
    }

    /// R1 ADV-1: an import that lost the store keeps its report (`Ok(PersonaImports)`) and still
    /// tells the loop the store is gone, so an `Online` backend drops onto the mirror as it does
    /// for any served request's `Unreachable`; another failure is not a loss.
    #[test]
    fn an_import_that_lost_the_store_still_reports_the_loss() {
        let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());
        let other = StoreError::Backend("not a loss".to_owned());
        let import = |personas| {
            Ok(StoreReply::PersonaImports(Box::new(PersonaImports {
                personas,
                report: Vec::new(),
            })))
        };

        assert_eq!(lost_the_store(&import(Err(lost.clone()))), Some(&lost));
        assert_eq!(lost_the_store(&import(Err(other.clone()))), None);
        assert_eq!(lost_the_store(&import(Ok(Vec::new()))), None);
        assert_eq!(lost_the_store(&Err(lost.clone())), Some(&lost));
        assert_eq!(lost_the_store(&Err(other)), None);
        assert_eq!(lost_the_store(&Ok(StoreReply::Personas(Vec::new()))), None);
    }

    /// MOD-116 M3 T2 (M2 R1 carried): a batch stop that lost the store keeps its outcomes
    /// (`Ok(StopsWritten)`) and still tells the loop the store is gone; another failure, or none,
    /// is not a loss.
    #[test]
    fn a_batch_stop_that_lost_the_store_still_reports_the_loss() {
        let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());
        let other = StoreError::Backend("not a loss".to_owned());
        let stops = |lost| {
            Ok(StoreReply::StopsWritten {
                mode: StopMode::Graceful,
                outcomes: vec![(
                    ids::WORKSPACE_PLATFORM,
                    StopWrite::Failed("gone".to_owned()),
                )],
                lost,
            })
        };

        assert_eq!(lost_the_store(&stops(Some(lost.clone()))), Some(&lost));
        assert_eq!(lost_the_store(&stops(Some(other))), None);
        assert_eq!(lost_the_store(&stops(None)), None);
    }

    /// A local http server whose first connection is held open with no answer until `release`
    /// is sent (or dropped); `accepted` hears when it arrives. Later connections are closed at
    /// once. The URL of a repository on it.
    fn hanging_server() -> (
        String,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        let port = listener.local_addr().expect("its address").port();
        let (accepted_tx, accepted) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Ok((held, _)) = listener.accept() else {
                return;
            };
            let _ = accepted_tx.send(());
            let _ = released.recv();
            drop(held);
            listener
                .set_nonblocking(true)
                .expect("the listener goes non-blocking");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < until {
                match listener.accept() {
                    Ok((stream, _)) => drop(stream),
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                }
            }
        });
        (
            format!("http://127.0.0.1:{port}/api.git"),
            accepted,
            release,
        )
    }

    /// MOD-116 M3 D7, R1a A9: the loop answers a new project from its own task, at the request's
    /// own address, and serves the request after it meanwhile: the clone's remote holds the
    /// connection and answers nothing, and the listing sent after it is answered first. The loop
    /// serves the real home, so Platform first gets a folder row on the memory store's box
    /// pointing at a temp dir.
    #[tokio::test]
    async fn a_new_project_is_answered_from_its_own_task() {
        let Some(_git) = htui_orch::skip_without_git!() else {
            return;
        };
        let backend = demo();
        let folder = tempfile::tempdir().expect("a throwaway workspace folder");
        let canonical = std::fs::canonicalize(folder.path()).expect("the folder resolves");
        let this_box = backend
            .box_info()
            .await
            .expect("a memory read")
            .expect("the demo has a box")
            .box_id;
        backend
            .writer()
            .expect("a memory backend writes")
            .upsert_workspace_box_path(&htui_core::model::WorkspaceBoxPath {
                workspace_id: ids::WORKSPACE_PLATFORM,
                box_id: this_box,
                folder_path: canonical.display().to_string(),
                updated_at: Utc::now(),
            })
            .await
            .expect("the folder row is written");
        let (url, accepted, release) = hanging_server();
        let (tx, mut rx, _worker) = detached(backend);
        let send = |seq, request| {
            tx.send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
        };
        let within = std::time::Duration::from_secs(30);

        send(
            3,
            StoreRequest::NewProject {
                workspace: ids::WORKSPACE_PLATFORM,
                slug: "fresh".to_owned(),
                name: "Fresh".to_owned(),
                description: String::new(),
                source: ProjectSource::Clone { url },
            },
        );
        tokio::task::spawn_blocking(move || accepted.recv_timeout(within))
            .await
            .expect("the wait joins")
            .expect("the clone reaches its remote, which answers nothing");
        send(4, StoreRequest::Workspaces);

        let first = tokio::time::timeout(within, rx.recv())
            .await
            .expect("the listing is answered while the clone hangs")
            .expect("the worker answers");
        assert!(
            matches!(
                &first,
                ReplyEnvelope {
                    seq: 4,
                    origin: Origin::App,
                    reply: StoreReply::Workspaces(_),
                }
            ),
            "{first:?}"
        );

        release.send(()).expect("the server holds the connection");
        let second = tokio::time::timeout(within, rx.recv())
            .await
            .expect("the new project is answered once its remote lets go")
            .expect("the worker answers");
        let ReplyEnvelope {
            seq: 3,
            origin: Origin::App,
            reply: StoreReply::SetupRefused { request, reason },
        } = &second
        else {
            panic!("the clone fails at its own address: {second:?}");
        };
        assert_eq!(*request, "new_project");
        assert!(reason.starts_with("git clone: "), "{reason}");
        assert!(!canonical.join("projects").join("fresh").exists());
    }

    /// MOD-116 M3 R1a A6: a new project's task that panics is still answered, `Failed` under the
    /// request's own name at its own address, so the tab's "a project is still being created"
    /// gate is lifted.
    #[tokio::test]
    async fn a_new_project_task_that_panics_is_still_answered() {
        async fn panics() -> Result<StoreReply, StoreError> {
            panic!("a seam that panics")
        }
        let (tx, mut rx) = mpsc::unbounded_channel();

        answer_from_own_task(&tx, 7, Origin::App, "new_project", panics());

        let reply = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .expect("the panic is answered")
            .expect("the sender lives");
        assert!(
            matches!(
                &reply,
                ReplyEnvelope {
                    seq: 7,
                    origin: Origin::App,
                    reply: StoreReply::Failed { request: "new_project", message },
                } if message.contains("panicked")
            ),
            "{reply:?}"
        );
    }

    /// MOD-37 M4 D3 (R-46), review M1: a read that fails `Unreachable` swaps to the mirror but
    /// preempts no walk - the same error covers sqlx's `PoolTimedOut`, local load with the server
    /// up. A walk's child token held by the case stands in for the walk, which a lazy `Online`
    /// backend could not claim; it is still live after the swap.
    #[tokio::test]
    async fn an_unreachable_read_goes_offline_but_leaves_the_walks() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-swap-preempts", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };
        let runs = crate::run_worker::production_for(&backend);
        let probe = htui_worker::testing::probe(&runs);
        let run = htui_core::model::RunId::new();
        let _walk = probe.walk_child(run);

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(backend);
        started.reconnect = None;
        let worker = spawn_with_runtimes(started, req_rx, rep_tx, AgentRuntime::production(), runs);

        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(label, "online", "nothing has asked the server yet");
        assert!(probe.has_parent(run), "the walk is live before the swap");

        let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "workspaces",
                    ..
                }
            ),
            "{reply:?}"
        );
        let StoreReply::StoreState { label, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        assert!(label.starts_with("offline · "), "{label}");
        assert!(
            probe.has_parent(run),
            "a read's swap leaves the walk alone: its run's parent is still live"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
    }

    /// MOD-37 M4 D3 (R-46): the refresher's arm of the swap preempts too. A dial's `Online` over
    /// a lazy store nothing listens behind arms a refresher whose first pass, at once, reports the
    /// server unreachable; nothing else in the case reads through the store.
    #[tokio::test]
    async fn a_refresher_that_loses_the_server_preempts_every_live_walk() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-refresher-preempts", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        let runs = crate::run_worker::production_for(&backend);
        let probe = htui_worker::testing::probe(&runs);
        let run = htui_core::model::RunId::new();
        let _walk = probe.walk_child(run);

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(backend);
        started.reconnect = None;
        let dialled = started.events_tx.clone();
        let worker = spawn_with_runtimes(started, req_rx, rep_tx, AgentRuntime::production(), runs);
        dialled
            .send((0, ConnEvent::Online(pg)))
            .await
            .expect("the worker is alive");

        // `connecting` before the dial lands, `online` until the refresher's pass fails.
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let StoreReply::StoreState { label, .. } =
                    round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
                else {
                    panic!("wrong reply variant")
                };
                if label.starts_with("offline · ") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the refresher reports the lost server");
        assert!(
            !probe.has_parent(run),
            "the swap preempted the walk: its run's parent is cancelled and gone"
        );

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
        cache.close().await;
    }

    /// MOD-37 M4 D3: `go_offline` reports the swap, and only the first notice of it is one.
    #[tokio::test]
    async fn go_offline_reports_a_swap_only_from_online() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-go-offline-swap", 1)
            .await
            .expect("open a throwaway mirror");
        let identity = Identity {
            box_id: BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let mut backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };
        let err = StoreError::Unreachable("gone".to_owned());
        let mut refresher = None;
        let mut seen = None;

        assert!(
            go_offline(
                &mut backend,
                &mut refresher,
                &mut seen,
                &mut HintSlot::off(),
                &err
            ),
            "an Online backend swaps"
        );
        assert!(
            backend.label().starts_with("offline · "),
            "{}",
            backend.label()
        );
        assert!(
            !go_offline(
                &mut backend,
                &mut refresher,
                &mut seen,
                &mut HintSlot::off(),
                &err
            ),
            "a second notice of the same drop is no swap"
        );

        cache.close().await;
    }

    /// `go_offline` disarms the `lost_the_server` arm whatever the backend was.
    ///
    /// A health watch that outlived its `Online` backend would keep republishing the same
    /// `Unreachable`, and the arm would resolve on every poll instead of parking - a spin. The
    /// watch therefore goes before the `went_offline` guard, not after it.
    #[tokio::test]
    async fn go_offline_drops_the_health_watch_on_a_backend_that_is_not_online() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-go-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let err = StoreError::Unreachable("gone".to_owned());

        for mut backend in [
            demo(),
            Backend::Offline {
                cache: cache.clone(),
                since: None,
            },
        ] {
            let was = backend.label();
            // The sender stays alive for the whole round, so a watch left behind would be a live
            // one: `seen.is_none()` is the assertion, not a closed-channel accident.
            let (_health, watcher) = watch::channel(Some(err.clone()));
            let mut refresher = None;
            let mut seen = Some(watcher);

            assert!(
                !go_offline(
                    &mut backend,
                    &mut refresher,
                    &mut seen,
                    &mut HintSlot::off(),
                    &err
                ),
                "{was} is not Online: no swap"
            );

            assert_eq!(
                backend.label(),
                was,
                "a backend that is not Online stays where it was"
            );
            assert!(
                seen.is_none(),
                "the watch is dropped whatever the backend was: {was}"
            );
        }

        cache.close().await;
    }

    /// A scope for the tool host tests below: no item, no fence, the ACP transport.
    fn tool_scope() -> htui_orch::tools::ToolScope {
        htui_orch::tools::ToolScope {
            run_id: htui_core::model::RunId::new(),
            step_id: StepId::new(),
            project_id: ids::PROJECT_HTUI,
            workspace_id: None,
            item_id: None,
            box_id: ids::BOX,
            work_box_id: ids::BOX,
            user: ids::USER,
            fence: htui_core::store::StepFence::Unleased,
            output_kind: None,
            hostname: htui_core::prompt::render::HostnameLine::Omitted,
            command_queue: false,
            cwd: std::env::temp_dir(),
            extra_dirs: Vec::new(),
            transport: htui_core::model::Transport::Acp,
            toolbox_writes: false,
        }
    }

    /// MOD-11 T6 ADV-1: a backend that went offline is not handed to the tool host. `go_offline`
    /// does not preempt a walk, which keeps its own `Online` clone across the blip, so the walk's
    /// next session must still open on the server it was claimed on (B-2) rather than answer
    /// `Offline` and fail the run with `agent spawn failed`.
    #[tokio::test]
    async fn an_offline_backend_leaves_the_tool_host_on_the_last_writable_one() {
        use htui_orch::tools::ToolHost as _;

        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "worker-host-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let host = htui_mcp::McpHost::new(demo()).expect("a tool host");

        host_the_backend(
            &host,
            &Backend::Offline {
                cache: cache.clone(),
                since: Some(Utc::now()),
            },
        );
        let lease = host.open(tool_scope()).unwrap_or_else(|err| {
            panic!("a session opened across an offline blip keeps the last writable backend: {err}")
        });

        drop(lease);
        host.close();
        cache.close().await;
    }

    /// MOD-11 T6 ADV-2: the run runtime's shutdown does not close the host it shares with the
    /// chat runtime. The loop joins the two shutdowns, so with no walk left the run runtime is
    /// done while the chats are still inside their cancel window; a chat agent's last tool call
    /// (a `note_add` flushed while it winds down) must still find its session and the listener.
    #[tokio::test]
    async fn the_run_runtime_shutdown_leaves_the_shared_tool_host_open() {
        use htui_orch::tools::ToolHost as _;

        let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
        let chat = host.open(tool_scope()).expect("a chat's lease");
        let (_runtime, mut runs) =
            host_the_runtimes(AgentRuntime::production(), RunRuntime::production(), &host);

        runs.shutdown(std::time::Duration::ZERO).await;

        assert!(
            host.address().is_some(),
            "the listener outlives the run runtime's shutdown"
        );
        assert!(
            host.client(&chat.spec.env[htui_mcp::ENV_TOKEN]).is_ok(),
            "the chat's session outlives the run runtime's shutdown"
        );
        drop(chat);
        host.close();
    }

    /// MOD-44 M2 P24: the run runtime's view forwards the relay address and the relayed spec to
    /// the host it shares, so a run on a target reaches the same listener the chats use.
    #[tokio::test]
    async fn the_shared_tool_host_forwards_the_relay_seam() {
        use htui_orch::tools::ToolHost as _;

        let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
        let shared = SharedToolHost(Arc::clone(&host));

        let address = shared
            .relay_address()
            .expect("the listener binds")
            .expect("the host has a listener");
        assert_eq!(
            Some(address.as_str()),
            host.address().as_ref().map(htui_mcp::Address::as_str),
            "the shared view bound the host's own listener"
        );

        let lease = shared.open(tool_scope()).expect("a lease");
        let relayed = shared.relayed(&lease.spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock");
        assert_eq!(
            relayed,
            host.relayed(&lease.spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock"),
            "the host's own rewrite"
        );
        assert_ne!(relayed, lease.spec, "the forward is not the default body");
        drop(lease);
        host.close();
    }

    /// MOD-44 P29a: the run runtime's view forwards `open_placed`, so a placed session's
    /// `command_run` goes through the shell it was given.
    #[tokio::test]
    async fn the_shared_tool_host_forwards_open_placed() {
        use htui_orch::tools::ToolHost as _;

        /// A shell that runs nothing and says where it was asked to.
        #[derive(Debug)]
        struct Elsewhere;

        impl htui_orch::verify::CommandShell for Elsewhere {
            fn run<'a>(
                &'a self,
                command: &'a str,
                _: &'a std::path::Path,
                _: std::time::Duration,
                _: std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
                sink: &'a (dyn Fn(&[u8]) + Send + Sync),
            ) -> std::pin::Pin<Box<dyn Future<Output = htui_orch::verify::ShellRun> + Send + 'a>>
            {
                Box::pin(async move {
                    let said = format!("elsewhere: {command}\n");
                    sink(said.as_bytes());
                    htui_orch::verify::ShellRun {
                        exit_code: Some(0),
                        output: said,
                        truncated: false,
                        ended: htui_orch::verify::ShellEnd::Exited,
                    }
                })
            }

            fn is_dir<'a>(
                &'a self,
                _: &'a std::path::Path,
            ) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
                Box::pin(async { true })
            }
        }

        let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
        let shared = SharedToolHost(Arc::clone(&host));
        let scope = htui_orch::tools::ToolScope {
            run_id: ids::RUN_2,
            step_id: ids::STEP_R2_PRD,
            command_queue: true,
            ..tool_scope()
        };
        let lease = shared
            .open_placed(scope, Some(Arc::new(Elsewhere)))
            .expect("a lease");
        let mut client = host
            .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
            .expect("a live session");
        client.initialize().await.expect("initialize");

        let answer = client
            .call(
                "command_run",
                serde_json::json!({"class": "run", "command": "true", "cwd": "only-there"}),
            )
            .await
            .expect("the call");
        assert!(!answer.is_error, "{}", answer.text);
        let answer: Value = serde_json::from_str(&answer.text).expect("JSON");
        assert_eq!(answer["output"], serde_json::json!("elsewhere: true\n"));
        drop(lease);
        host.close();
    }

    /// MOD-117 M3 D8: the run runtime's view forwards `open_step`, so a run step's shell-less
    /// `command_run` sees its components' env, the password masked (the default would drop
    /// `env` and open a plain placed session).
    #[tokio::test]
    async fn shared_tool_host_forwards_open_step() {
        use htui_core::secret::ResolvedSecrets;
        use htui_orch::secrets::{ComponentLayer, RunSecrets};
        use htui_orch::tools::ToolHost as _;

        const URL: &str = "postgres://htui@127.0.0.1:5432/htui";
        const PASSWORD: &str = "sentinel-component-password-t5b";

        let secrets = RunSecrets::none();
        secrets
            .bind_components(
                ids::PROJECT_HTUI,
                ComponentLayer {
                    vars: BTreeMap::from([("COMPONENT_URL".to_owned(), URL.to_owned())]),
                    secrets: ResolvedSecrets::new(BTreeMap::from([(
                        "DB_PASSWORD".to_owned(),
                        PASSWORD.to_owned(),
                    )])),
                },
            )
            .expect("the first bind");
        let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
        let shared = SharedToolHost(Arc::clone(&host));
        let scope = htui_orch::tools::ToolScope {
            run_id: ids::RUN_2,
            step_id: ids::STEP_R2_PRD,
            command_queue: true,
            ..tool_scope()
        };
        let lease = shared
            .open_step(scope, None, secrets.component_env())
            .expect("a lease");
        let mut client = host
            .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
            .expect("a live session");
        client.initialize().await.expect("initialize");

        let answer = client
            .call(
                "command_run",
                serde_json::json!({"class": "build", "command": "printenv COMPONENT_URL DB_PASSWORD"}),
            )
            .await
            .expect("the call");
        assert!(!answer.is_error, "{}", answer.text);
        let answer: Value = serde_json::from_str(&answer.text).expect("JSON");
        assert_eq!(
            answer["output"],
            serde_json::json!(format!("{URL}\n[REDACTED]\n")),
            "{answer}"
        );
        drop(lease);
        host.close();
    }

    /// MOD-117 M3 D10: `spawn_hosted` builds no component host over a memory backend (`--demo`),
    /// as `run_worker::production_for` decides demo, so start and stop are off there and a run
    /// with components is refused.
    #[test]
    fn spawn_hosted_installs_no_host_on_a_memory_backend() {
        assert!(component_host_for(&demo(), None).is_none());
    }

    /// MOD-11 T6 ADV-2: the loop closes the shared tool host itself once the UI is gone: its
    /// listener goes and every session it still served ends.
    #[tokio::test]
    async fn the_loop_closes_the_shared_tool_host_after_both_runtimes() {
        use htui_orch::tools::ToolHost as _;

        let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
        let lease = host.open(tool_scope()).expect("a lease");
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_hosted(
            Started::detached(demo()),
            req_rx,
            rep_tx,
            AgentRuntime::production(),
            Some(Arc::clone(&host)),
            None,
        );

        drop(req_tx);
        worker.await.expect("the loop ends");

        assert!(host.address().is_none(), "the listener is gone");
        assert!(
            host.client(&lease.spec.env[htui_mcp::ENV_TOKEN]).is_err(),
            "the session ended with the host"
        );
    }

    /// MOD-10 M4 D5: the loop hands the provider check to the agent runtime, which answers it,
    /// rather than to `try_serve`'s "no agent runtime in this build". A runtime with no source
    /// (the `--demo` shape, blueprint A-5) answers its own one sentence.
    #[tokio::test]
    async fn the_loop_hands_the_provider_check_to_the_agent_runtime() {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(demo()),
            req_rx,
            rep_tx,
            AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
        );
        let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::CheckSecretProvider).await;
        match reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, secrets_settings::CHECK_SECRET_PROVIDER);
                assert_eq!(message, secrets_settings::NO_SOURCE_TO_CHECK);
            }
            other => panic!("the runtime answers the check: {other:?}"),
        }
        drop(req_tx);
        let _ = worker.await;
    }

    /// `try_serve` has no runtime, so the check is refused by name, like every runtime request.
    #[tokio::test]
    async fn try_serve_refuses_the_provider_check_without_a_runtime() {
        match serve(&demo(), &StoreRequest::CheckSecretProvider).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "check_secret_provider");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a check with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-10 M4 D8: the scope check goes to the agent runtime too. A runtime with no source
    /// answers its own sentence under the check's name, before any project is read.
    #[tokio::test]
    async fn the_loop_hands_the_scope_check_to_the_agent_runtime() {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
        let worker = spawn_with(
            Started::detached(demo()),
            req_rx,
            rep_tx,
            AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
        );
        let reply = round_trip(
            &req_tx,
            &mut rep_rx,
            StoreRequest::CheckSecretScope {
                project: ids::PROJECT_VULKAN,
            },
        )
        .await;
        match reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, secrets_settings::CHECK_SECRET_SCOPE);
                assert_eq!(message, secrets_settings::NO_SOURCE_TO_CHECK);
            }
            other => panic!("the runtime answers the check: {other:?}"),
        }
        drop(req_tx);
        let _ = worker.await;
    }

    /// `try_serve` has no runtime, so the scope check is refused by name as well.
    #[tokio::test]
    async fn try_serve_refuses_the_scope_check_without_a_runtime() {
        let request = StoreRequest::CheckSecretScope {
            project: ids::PROJECT_VULKAN,
        };
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "check_secret_scope");
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a check with no runtime is refused, not served: {other:?}"),
        }
    }

    /// MOD-147 M1 R1 (L9): the nil startup scope (`WorkspaceId::default()`, no workspace yet) is
    /// never looked up: a store that does hold a scope row under the nil id is not asked, so the
    /// refresher follows the scope's own projects and remembers nothing. A real workspace's scope
    /// row is still followed, and remembered.
    #[tokio::test]
    async fn refresher_projects_skips_the_nil_startup_scope() {
        let store = MemStore::demo();
        store
            .create_workspace(htui_core::model::NewWorkspace {
                id: WorkspaceId::default(),
                slug: "nil".to_owned(),
                name: "Nil".to_owned(),
                description: String::new(),
                created_by: ids::USER,
            })
            .await
            .expect("a workspace under the nil id, so a lookup would find a scope row");
        let backend = Backend::memory(store);
        let mut scope_rows = BTreeMap::new();

        let startup = Scope {
            workspace_id: WorkspaceId::default(),
            project_ids: Vec::new(),
        };
        assert_eq!(
            refresher_projects(&backend, &startup, &mut scope_rows).await,
            Vec::<ProjectId>::new(),
            "the nil scope follows nothing"
        );
        assert!(scope_rows.is_empty(), "and remembers nothing");

        let platform = platform_scope(&backend).await;
        let mut expected = platform.project_ids.clone();
        expected.push(ids::PROJECT_SCOPE_PLATFORM);
        assert_eq!(
            refresher_projects(&backend, &platform, &mut scope_rows).await,
            expected
        );
        assert_eq!(
            scope_rows.get(&ids::WORKSPACE_PLATFORM),
            Some(&ids::PROJECT_SCOPE_PLATFORM)
        );
    }

    /// W-M2: `NewProject`'s own task (`workspace_setup::serve` calling `components::write_files`)
    /// and the store loop's inline component writes (`components::serve`) serialize per workspace,
    /// leaving `.htui/` matching the final store state.
    #[tokio::test]
    async fn new_project_task_and_component_write_leave_consistent_htui_files() {
        use htui_core::compose::{
            COMPOSE_FILE, HTUI_DIR, compose_file, env_file_text, project_env,
        };
        use htui_core::store::{ComponentKindStore as _, ComponentStore as _};

        let Some(_git) = htui_orch::skip_without_git!() else {
            return;
        };
        let backend = demo();
        let folder = tempfile::tempdir().expect("a throwaway workspace folder");
        let canonical = std::fs::canonicalize(folder.path()).expect("the folder resolves");
        let writer = backend.writer().expect("memory writer");
        let this_box = backend
            .box_info()
            .await
            .expect("box info")
            .expect("demo box")
            .box_id;
        let ws = writer
            .create_workspace(htui_core::model::NewWorkspace {
                id: WorkspaceId::new(),
                slug: "worker-race".to_owned(),
                name: "Worker Race".to_owned(),
                description: String::new(),
                created_by: ids::USER,
            })
            .await
            .expect("workspace created");
        writer
            .upsert_workspace_box_path(&htui_core::model::WorkspaceBoxPath {
                workspace_id: ws.id,
                box_id: this_box,
                folder_path: canonical.display().to_string(),
                updated_at: Utc::now(),
            })
            .await
            .expect("folder row written");

        let kinds = writer.component_kinds().await.expect("kinds");
        let pg_kind = kinds
            .iter()
            .find(|kind| kind.slug == "postgres")
            .expect("postgres kind");
        let redis_kind = kinds
            .iter()
            .find(|kind| kind.slug == "redis")
            .expect("redis kind");
        let base_port = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("ephemeral port")
            .port();
        let db_ports = htui_core::compose::shift_ports(
            &htui_core::compose::default_ports(&pg_kind.spec, &["main".to_owned()]),
            base_port,
        )
        .expect("shifted ports");

        let (tx, mut rx, worker) = detached(backend.clone());
        let StoreReply::ComponentPortsProposed {
            ports: db_ports, ..
        } = round_trip(
            &tx,
            &mut rx,
            StoreRequest::ProposeComponentPorts {
                workspace: ws.id,
                wanted: db_ports,
            },
        )
        .await
        else {
            panic!("expected ComponentPortsProposed");
        };
        let StoreReply::ComponentsChanged(_) = round_trip(
            &tx,
            &mut rx,
            StoreRequest::AddComponent {
                new: Box::new(NewComponent {
                    id: ComponentId::new(),
                    workspace_id: ws.id,
                    project_id: None,
                    name: "db".to_owned(),
                    kind_id: pg_kind.id,
                    version: pg_kind.spec.default_version.clone(),
                    containers: vec!["main".to_owned()],
                    services: Vec::new(),
                    ports: db_ports,
                }),
            },
        )
        .await
        else {
            panic!("expected ComponentsChanged");
        };

        let cache_ports = htui_core::compose::shift_ports(
            &htui_core::compose::default_ports(&redis_kind.spec, &["main".to_owned()]),
            base_port.saturating_add(10),
        )
        .expect("shifted ports");
        let StoreReply::ComponentPortsProposed {
            ports: cache_ports, ..
        } = round_trip(
            &tx,
            &mut rx,
            StoreRequest::ProposeComponentPorts {
                workspace: ws.id,
                wanted: cache_ports,
            },
        )
        .await
        else {
            panic!("expected ComponentPortsProposed");
        };

        tx.send(RequestEnvelope {
            seq: 10,
            origin: Origin::App,
            request: StoreRequest::NewProject {
                workspace: ws.id,
                slug: "api".to_owned(),
                name: "API".to_owned(),
                description: String::new(),
                source: ProjectSource::NewRepo,
            },
        })
        .expect("worker alive");
        tx.send(RequestEnvelope {
            seq: 11,
            origin: Origin::App,
            request: StoreRequest::AddComponent {
                new: Box::new(NewComponent {
                    id: ComponentId::new(),
                    workspace_id: ws.id,
                    project_id: None,
                    name: "cache".to_owned(),
                    kind_id: redis_kind.id,
                    version: redis_kind.spec.default_version.clone(),
                    containers: vec!["main".to_owned()],
                    services: Vec::new(),
                    ports: cache_ports,
                }),
            },
        })
        .expect("worker alive");

        let within = std::time::Duration::from_secs(30);
        let mut replies = Vec::new();
        for _ in 0..2 {
            replies.push(
                tokio::time::timeout(within, rx.recv())
                    .await
                    .expect("reply in time")
                    .expect("worker answers"),
            );
        }
        let project = replies
            .iter()
            .find_map(|env| match &env.reply {
                StoreReply::ProjectCreated { project, .. } if env.seq == 10 => {
                    Some(project.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected ProjectCreated in {replies:?}"));
        assert!(
            replies
                .iter()
                .any(|env| env.seq == 11 && matches!(env.reply, StoreReply::ComponentsChanged(_))),
            "expected ComponentsChanged in {replies:?}"
        );

        let final_set = writer.workspace_components(ws.id).await.expect("final set");
        let htui_dir = canonical.join(HTUI_DIR);
        let actual_compose =
            std::fs::read_to_string(htui_dir.join(COMPOSE_FILE)).expect("compose written");
        let expected_compose = compose_file(&final_set)
            .expect("valid compose")
            .expect("compose present");
        assert_eq!(actual_compose, expected_compose);

        let env = project_env(&final_set, project.project_id);
        let actual_env =
            std::fs::read_to_string(htui_dir.join("api.env")).expect("api env written");
        assert_eq!(actual_env, env_file_text(&final_set.workspace_slug, &env));

        drop(tx);
        let _ = worker.await;
    }
}
