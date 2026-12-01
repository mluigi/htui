//! `StoreRequest`: every request the store worker serves, and its names.

use super::*;

/// Whose coordinator a [`StoreRequest::CoordinatorSend`] writes to (MOD-136 M3 S10, D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinatorTarget {
    /// The owner is known: the waiting row's reveal sends this.
    Owner(CoordinatorOwner),
    /// The Chat tab's `chat.coordinator`: `project` is `Some(p)` when the scope names exactly one
    /// project, else `None`. The host maps `None` to the workspace's scope row
    /// (`CoordinatorOwner::Workspace`), and `Some(p)` to `Project(p)`, or to the workspace's owner
    /// when `p` is the scope row.
    Scope {
        /// The workspace the TUI is inside.
        workspace: WorkspaceId,
        /// The one project the scope names, if it names exactly one.
        project: Option<ProjectId>,
    },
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
    /// A person's message to a coordinator (MOD-136 M3 S8): "a message always opens a turn". The
    /// TUI host resolves the owner from `target`, then either hosts a new turn here (answered by
    /// [`StoreReply::CoordinatorTurn`] with [`TurnVia::Opened`], then a [`StoreReply::Chat`]
    /// frame per event until [`ChatFrame::Ended`]) or queues `text` as a follow-up of the owner's
    /// live turn ([`TurnVia::FollowUp`]). Refused offline with `DATABASE_UNREACHABLE`.
    CoordinatorSend {
        /// Whose coordinator.
        target: CoordinatorTarget,
        /// What the person typed.
        text: String,
    },
    /// A person's re-ask of an item's close-out checklist (MOD-136 M3 S8, D2): a turn of the item's
    /// project's coordinator, opened by the checklist sentence and named by no `checklist_of`.
    /// Answered as [`StoreRequest::CoordinatorSend`] is.
    CoordinatorAsk {
        /// The item whose checklist is asked.
        item: ItemId,
    },
    /// An answer to the permission request a coordinator turn is parked on, from the Chat tab's
    /// digits (MOD-136 M3 S8): a chat frame does not carry the store's `PermissionId`, so the host
    /// finds the step's one open request itself. Works for a turn hosted here or elsewhere.
    CoordinatorAnswer {
        /// Whose coordinator.
        owner: CoordinatorOwner,
        /// The turn's step.
        step_id: StepId,
        /// The chosen option.
        option_id: String,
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
    /// Settings > Live relay's read (MOD-47 M4 D9): the `live_relay_url` row and this TUI's relay
    /// link. Answered with [`StoreReply::LiveRelay`].
    LiveRelayInfo,
    /// MOD-47 M4 D9: the database-wide relay URL, compare-and-set. `expected: None` means "I
    /// expect no row". Answered with [`StoreReply::LiveRelay`], or [`StoreReply::LiveRelayStale`]
    /// on a miss.
    SetLiveRelayUrl {
        /// The URL, already checked by D9.
        url: htui_core::model::LiveRelayUrl,
        /// The row's token as the section read it, or `None` for no row.
        expected: Option<DateTime<Utc>>,
    },
    /// MOD-47 M4 D9: removes the URL row whose token is `expected`, for every box.
    ClearLiveRelayUrl {
        /// The row's token as the section read it.
        expected: DateTime<Utc>,
    },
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

    /// Whether this is one of the Settings > Live relay requests
    /// ([`REQUEST_NAMES`](crate::live_relay_settings::REQUEST_NAMES)), served by
    /// `live_relay_settings` (MOD-47 M4 D9); pinned to the variants by its test.
    #[must_use]
    pub fn is_live_relay(&self) -> bool {
        crate::live_relay_settings::REQUEST_NAMES.contains(&self.name())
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
            Self::CoordinatorSend { .. } => "coordinator_send",
            Self::CoordinatorAsk { .. } => "coordinator_ask",
            Self::CoordinatorAnswer { .. } => "coordinator_answer",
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
            // The three of `live_relay_settings::REQUEST_NAMES`, in that order (MOD-47 M4 D9).
            Self::LiveRelayInfo => "live_relay_info",
            Self::SetLiveRelayUrl { .. } => "set_live_relay_url",
            Self::ClearLiveRelayUrl { .. } => "clear_live_relay_url",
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
