//! `StoreReply` and the frames it carries: queue writes, write outcomes, chat, install and auth
//! frames.

use super::*;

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
    /// MOD-47 M4 D10: text the live relay heard for a followed step's open recorder row, unasked,
    /// at the `(origin, seq)` of the `StepEvents` that opened its replay, like a
    /// [`StoreReply::StepTail`] frame. Droppable: the flushed rows supersede it.
    StepLive {
        /// The followed step.
        step_id: StepId,
        /// The delta the replay shows as its pending tail.
        delta: htui_core::model::LiveDelta,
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
    /// A [`StoreRequest::CoordinatorSend`] or [`StoreRequest::CoordinatorAsk`] reached a turn
    /// (MOD-136 M3 S8): an `Opened` one then streams [`StoreReply::Chat`] frames at the request's
    /// address until [`ChatFrame::Ended`]; a `FollowUp` one is the whole answer.
    CoordinatorTurn {
        /// Whose coordinator.
        owner: CoordinatorOwner,
        /// The display key (`api coordinator`, `@platform coordinator`).
        key: String,
        /// The turn's run.
        run: htui_core::model::RunId,
        /// The turn's step: what `ChatCancel` and `CoordinatorAnswer` name.
        step: StepId,
        /// How the text reached the turn.
        via: TurnVia,
    },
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
    /// The answer to every Settings > Live relay request that read or wrote (MOD-47 M4 D9); the
    /// store loop stamps the relay's link into it.
    LiveRelay(crate::live_relay_settings::LiveRelaySnapshot),
    /// A relay URL compare-and-set found the row changed: the snapshot now, so the section takes
    /// the new token from it (MOD-47 M4 D9).
    LiveRelayStale(Box<crate::live_relay_settings::LiveRelaySnapshot>),
    /// MOD-47 M4 F2 M2: where the relay stands now, unasked, at the `(origin, seq)` of the last
    /// Settings > Live relay request. Only the link changes: the section keeps its URL and token.
    LiveLink(LiveLink),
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

/// How a coordinator message reached its turn (MOD-136 M3 S8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnVia {
    /// The message opened a new turn, hosted by this process.
    Opened,
    /// The owner's live turn was open: the message is queued as its follow-up.
    FollowUp,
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
