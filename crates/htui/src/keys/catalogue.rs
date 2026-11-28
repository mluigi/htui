//! The action catalogue: every named action, its context, defaults and help (ANA-26 §7.2).
//!
//! MOD-67 M1 (plan D4, D12) fills the global, overlay and shared contexts. Global and overlay
//! rows reproduce the M1 global bindings, plus `f1` for help (ANA-26 §6.5).
//! Each shared-context row (`list`, `pane`, `confirm`, `form`, `common`) takes its defaults from
//! today's match arms and cites the arm it mirrors. No view consumes a shared context until M3,
//! so those rows change no behaviour yet. M3-M5 append each view's context in its own block.
//!
//! Defaults are strict spec strings (blueprint B4): lower-case key names (`tab`, `esc`, `pgdn`,
//! `f1`), the character itself for a character (`G`, `]`), and `ctrl-x` for a ctrl chord. This
//! module does not parse them; `keys::Keys::defaults` does, and its tests pin that every one
//! parses. MOD-115 M2 (MD2): `ctrl-c` is a default of `global.quit` and `leave.confirm`, like any
//! chord; the shell still answers it ahead of every stack until M2's Task 6 removes that branch.
//!
//! `in_capture` is a property of an action (blueprint B3). It means "offered while a text field
//! captures", so every default and every user chord of the action must be non-printable
//! (`KeyChord::is_printable`; M2's validator). The global layer is **not** marked. Under a
//! capturing mode (M3) the global layer is filtered chord by chord, and printable chords drop
//! out. So `global.help` (`?`, `f1`) reaches help through `f1` while a field types `?`, and
//! `global.quit` (`q`) is unreachable there, while its `ctrl-c` passes the filter.
//!
//! MOD-67 M3 appends the Settings tab's context, one context per Settings section and one per
//! overlay, in strip order (plan D1). A view context holds the view's own verbs; the shared verbs
//! it inherits through `Layer::view` may be overridden per view (D10), and [`VIEW_DEFAULTS`] adds
//! the extra chords a view takes today on a shared act (D12 as amended by PA-1).
//!
//! MOD-67 M4 appends the Skills and Requirements contexts (plan D1): `skills`, a shared context
//! holding the verbs Library and Templates share (the view switch, the version cursor, base,
//! diff, `E`, `ctrl-g`), then one view context per Skills view or pane and `requirements`.
//!
//! MOD-67 M5 appends the Backlog and Chat contexts (plan D1, blueprint PA-1): `backlog`, a shared
//! context holding the Backlog tab's own verbs (filter, new item, queue, the replay miss, ...),
//! then one view context per Backlog sub-tab in strip order, the filter and item forms, and
//! `chat`. Every chord is today's: no default changes.
//!
//! MOD-67 M6 appends `queue` (the queue overlay) and `picker` (the directory picker), the last
//! two views that matched raw keys.

//!
//! MOD-115 M2 appends the shell's and the text fields' contexts (blueprint §1.2): `layout`,
//! `history`, `leave` (the leave dialog), `field` (a text field's editing keys), `choice` (a
//! choice field's value keys) and `answer` (a parked request's numbered options). Every row M2
//! adds or changes carries `since: 2` (§1.1), so a key file from before M2 can give way to it.

use Context::{
    Activity, Answer, Backlog, BacklogDocs, BacklogFilter, BacklogGraph, BacklogItem, BacklogNotes,
    BacklogPrompt, BacklogReqs, BacklogRuns, Chat, Choice, Common, Compose, Concepts, Confirm,
    Editor, Field, Form, Global, GraphEditor, GraphEditorLinks, History, Layout, Leave, List, Logs,
    Overlay, Pane, Picker, Queue, Requirements, Settings, SettingsAgents, SettingsBoxes,
    SettingsCatalogue, SettingsConnection, SettingsDocuments, SettingsHierarchy, SettingsKinds,
    SettingsMemory, SettingsPersonas, SettingsQdrant, SettingsSecrets, SettingsTargets, Skills,
    SkillsAttach, SkillsHelp, SkillsLibrary, SkillsTemplates, Waiting, Workspaces,
};

/// A key context: a TOML table of `keys.toml` and a layer of a context stack (ANA-26 §7.2-§7.3).
/// M1 has the global, overlay and shared contexts; M3 appends the Settings and overlay view
/// contexts; M4 the Skills and Requirements ones. M5 appends the Backlog and Chat contexts:
/// `backlog` (shared), one view context per Backlog sub-tab, the filter and item forms, and
/// `chat`. MOD-67 M6 appends `queue` (the queue overlay) and `picker` (the directory picker),
/// the last two views that matched raw keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Context {
    /// `[global]`: reachable from every screen, checked last.
    Global,
    /// `[overlay]`: every overlay's own keys, ahead of the modal swallow.
    Overlay,
    /// `[list]`: moving a cursor through rows.
    List,
    /// `[pane]`: scrolling a read-only pane and cycling its sub-tabs.
    Pane,
    /// `[confirm]`: answering a yes/no question.
    Confirm,
    /// `[form]`: moving between a form's fields and saving it; reachable while a field captures.
    Form,
    /// `[common]`: verbs every view that offers them shares (edit, new, delete, ...).
    Common,
    /// `[editor]`: the in-pane editor's own keys (MOD-57). Focused, only `editor.focus`
    /// resolves; unfocused, the M1 lock (`Stack`).
    Editor,
    /// `[settings]`: the Settings tab's own keys (section cycling).
    Settings,
    /// `[settings.agents]`: the Agents section.
    SettingsAgents,
    /// `[settings.hierarchy]`: the Hierarchy section.
    SettingsHierarchy,
    /// `[settings.kinds]`: the Kinds section.
    SettingsKinds,
    /// `[settings.prompt]`: the Prompt section (no own action; overrides only).
    SettingsPrompt,
    /// `[settings.connection]`: the Connection section.
    SettingsConnection,
    /// `[settings.qdrant]`: the Qdrant section (no own action; overrides only).
    SettingsQdrant,
    /// `[settings.boxes]`: the Boxes section.
    SettingsBoxes,
    /// `[settings.personas]`: the Personas section.
    SettingsPersonas,
    /// `[settings.secrets]`: the Secrets section.
    SettingsSecrets,
    /// `[settings.queue]`: the Queue section (no own action; overrides and view defaults).
    SettingsQueue,
    /// `[settings.project_types]`: the Project types section (no own action; list moves only).
    SettingsProjectTypes,
    /// `[settings.logging]`: the Logging section (no own action; overrides only; MOD-122 B1).
    SettingsLogging,
    /// `[settings.catalogue]`: the Catalogue section, the component kinds (MOD-117 M1 D14).
    SettingsCatalogue,
    /// `[settings.targets]`: the Targets section, where a run executes (MOD-44 M3 P43).
    SettingsTargets,
    /// `[settings.memory]`: the memory pane a project row opens in Settings › Hierarchy (MOD-163
    /// D22).
    SettingsMemory,
    /// `[settings.documents]`: the owner documents pane a workspace or project row opens in
    /// Settings › Hierarchy (MOD-147 M3 D9).
    SettingsDocuments,
    /// `[graph_editor]`: the graph editor's canvas, its connect mode and its forms (MOD-141 D12).
    GraphEditor,
    /// `[graph_editor.links]`: the graph editor's links list (MOD-141 D12).
    GraphEditorLinks,
    /// `[concepts]`: the concepts search overlay.
    Concepts,
    /// `[workspaces]`: the Workspaces tab (MOD-116 M1 D10), in the slot the retired workspace
    /// switcher's `[switcher]` held, so no other table moved.
    Workspaces,
    /// `[migration]`: the schema migration prompt (no own action; view defaults only).
    Migration,
    /// `[waiting]`: the waiting list overlay.
    Waiting,
    /// `[skills]`: the verbs the Skills tab's Library and Templates views share (MOD-67 M4 D1);
    /// a shared context, like `settings`, so each view's table may override them.
    Skills,
    /// `[skills.library]`: the Library view.
    SkillsLibrary,
    /// `[skills.templates]`: the Templates view.
    SkillsTemplates,
    /// `[skills.attach]`: the Library's attachments pane.
    SkillsAttach,
    /// `[skills.help]`: the editors' agent help (prompt, wait and proposal).
    SkillsHelp,
    /// `[requirements]`: the Workspaces tab's requirements sub-tab (the Requirements tab's table,
    /// kept by name since MOD-118 M1 T5 removed the tab, so a `keys.toml` naming it still loads).
    Requirements,
    /// `[backlog]`: the Backlog tab's own verbs (MOD-67 M5 D1); a shared context, like `settings`
    /// and `skills`, so each sub-tab's table may override them.
    Backlog,
    /// `[backlog.body]`: the Backlog's Body sub-tab (no own action; overrides only, M5 PA-1).
    BacklogBody,
    /// `[backlog.runs]`: the Backlog's Runs sub-tab.
    BacklogRuns,
    /// `[backlog.graph]`: the Backlog's Graph sub-tab.
    BacklogGraph,
    /// `[backlog.docs]`: the Backlog's Docs sub-tab and its compose area.
    BacklogDocs,
    /// `[backlog.notes]`: the Backlog's Notes sub-tab and its compose area.
    BacklogNotes,
    /// `[backlog.prompt]`: the Backlog's Prompt sub-tab (M5 PA-1).
    BacklogPrompt,
    /// `[backlog.reqs]`: the Backlog's Reqs sub-tab, its picker and questions.
    BacklogReqs,
    /// `[backlog.filter_form]`: the Backlog's filter form. Not `backlog.filter`: that is the
    /// `[backlog]` verb `filter`, and one TOML key cannot be both a value and a table
    /// (`no_act_name_is_a_nested_table`).
    BacklogFilter,
    /// `[backlog.item]`: the Backlog's item form and its divergence view.
    BacklogItem,
    /// `[chat]`: the Chat tab (live, parked, ended, replay).
    Chat,
    /// `[logs]`: the Logs tab (MOD-122 B1).
    Logs,
    /// `[activity]`: the shell's activity panel (MOD-122 M3 D10), while it holds the keys.
    Activity,
    /// `[queue]`: the queue overlay (MOD-67 M6 D2).
    Queue,
    /// `[picker]`: the directory picker a Settings section opens (MOD-67 M6 D3; today
    /// Hierarchy's).
    Picker,
    /// `[layout]`: the shell's pane layout of a list + detail tab (MOD-115 M2 B1): presets,
    /// split sizes, hiding and zoom. Only the list + detail browse stacks carry it.
    Layout,
    /// `[history]`: back and forward through the places visited (MOD-115 M2 B1). Every tab
    /// browse stack carries it; no capturing one does.
    History,
    /// `[leave]`: the leave dialog (MOD-115 M2 D6), an overlay's view like `[waiting]`.
    Leave,
    /// `[field]`: a text field's editing keys (MOD-115 M2 D7). The shell translates them into the
    /// widgets' canonical events while a stack captures text.
    Field,
    /// `[choice]`: a choice field's value keys (MOD-115 M2 D7): move the option, tick it.
    Choice,
    /// `[answer]`: a parked request's numbered options (MOD-115 M2 D7), in Runs and in Chat.
    Answer,
    /// `[compose]`: the compose modal (MOD-118 M3 D16), the shared kit a new requirement (and,
    /// with MOD-119, a new item) is described, rewritten and reviewed in: its size keys, the
    /// scope picker and the review's verbs.
    Compose,
}

impl Context {
    /// Every context in table order: the key file's tables and `--print-keys`' order (MOD-67
    /// M3, L-B Q5). The catalogue's blocks follow it.
    pub const ALL: &'static [Self] = &[
        Self::Global,
        Self::Overlay,
        Self::List,
        Self::Pane,
        Self::Confirm,
        Self::Form,
        Self::Common,
        Self::Editor,
        Self::Settings,
        Self::SettingsAgents,
        Self::SettingsHierarchy,
        Self::SettingsKinds,
        Self::SettingsPrompt,
        Self::SettingsConnection,
        Self::SettingsQdrant,
        Self::SettingsBoxes,
        Self::SettingsPersonas,
        Self::SettingsSecrets,
        Self::SettingsQueue,
        Self::SettingsProjectTypes,
        Self::SettingsLogging,
        Self::SettingsCatalogue,
        Self::SettingsTargets,
        Self::SettingsMemory,
        Self::SettingsDocuments,
        Self::GraphEditor,
        Self::GraphEditorLinks,
        Self::Concepts,
        Self::Workspaces,
        Self::Migration,
        Self::Waiting,
        Self::Skills,
        Self::SkillsLibrary,
        Self::SkillsTemplates,
        Self::SkillsAttach,
        Self::SkillsHelp,
        Self::Requirements,
        Self::Backlog,
        Self::BacklogBody,
        Self::BacklogRuns,
        Self::BacklogGraph,
        Self::BacklogDocs,
        Self::BacklogNotes,
        Self::BacklogPrompt,
        Self::BacklogReqs,
        Self::BacklogFilter,
        Self::BacklogItem,
        Self::Chat,
        Self::Logs,
        Self::Activity,
        Self::Queue,
        Self::Picker,
        Self::Layout,
        Self::History,
        Self::Leave,
        Self::Field,
        Self::Choice,
        Self::Answer,
        Self::Compose,
    ];

    /// The TOML table name: `global`, `overlay`, `list`, ..., `settings.agents`, `concepts`.
    #[must_use]
    pub const fn table(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Overlay => "overlay",
            Self::List => "list",
            Self::Pane => "pane",
            Self::Confirm => "confirm",
            Self::Form => "form",
            Self::Common => "common",
            Self::Editor => "editor",
            Self::Settings => "settings",
            Self::SettingsAgents => "settings.agents",
            Self::SettingsHierarchy => "settings.hierarchy",
            Self::SettingsKinds => "settings.kinds",
            Self::SettingsPrompt => "settings.prompt",
            Self::SettingsConnection => "settings.connection",
            Self::SettingsQdrant => "settings.qdrant",
            Self::SettingsBoxes => "settings.boxes",
            Self::SettingsPersonas => "settings.personas",
            Self::SettingsSecrets => "settings.secrets",
            Self::SettingsQueue => "settings.queue",
            Self::SettingsProjectTypes => "settings.project_types",
            Self::SettingsLogging => "settings.logging",
            Self::SettingsCatalogue => "settings.catalogue",
            Self::SettingsTargets => "settings.targets",
            Self::SettingsMemory => "settings.memory",
            Self::SettingsDocuments => "settings.documents",
            Self::GraphEditor => "graph_editor",
            Self::GraphEditorLinks => "graph_editor.links",
            Self::Concepts => "concepts",
            Self::Workspaces => "workspaces",
            Self::Migration => "migration",
            Self::Waiting => "waiting",
            Self::Skills => "skills",
            Self::SkillsLibrary => "skills.library",
            Self::SkillsTemplates => "skills.templates",
            Self::SkillsAttach => "skills.attach",
            Self::SkillsHelp => "skills.help",
            Self::Requirements => "requirements",
            Self::Backlog => "backlog",
            Self::BacklogBody => "backlog.body",
            Self::BacklogRuns => "backlog.runs",
            Self::BacklogGraph => "backlog.graph",
            Self::BacklogDocs => "backlog.docs",
            Self::BacklogNotes => "backlog.notes",
            Self::BacklogPrompt => "backlog.prompt",
            Self::BacklogReqs => "backlog.reqs",
            Self::BacklogFilter => "backlog.filter_form",
            Self::BacklogItem => "backlog.item",
            Self::Chat => "chat",
            Self::Logs => "logs",
            Self::Activity => "activity",
            Self::Queue => "queue",
            Self::Picker => "picker",
            Self::Layout => "layout",
            Self::History => "history",
            Self::Leave => "leave",
            Self::Field => "field",
            Self::Choice => "choice",
            Self::Answer => "answer",
            Self::Compose => "compose",
        }
    }

    /// The `?` box heading: `Global`, `Overlay`, ..., a section's or an overlay's title
    /// (`Connection`, `Workspaces`, `Waiting on you`).
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Overlay => "Overlay",
            Self::List => "List",
            Self::Pane => "Pane",
            Self::Confirm => "Confirm",
            Self::Form => "Form",
            Self::Common => "Common",
            Self::Editor => "Editor",
            Self::Settings => "Settings",
            Self::SettingsAgents => "Agents",
            Self::SettingsHierarchy => "Hierarchy",
            Self::SettingsKinds => "Kinds",
            Self::SettingsPrompt => "Prompt",
            Self::SettingsConnection => "Connection",
            Self::SettingsQdrant => "Qdrant",
            Self::SettingsBoxes => "Boxes",
            Self::SettingsPersonas => "Personas",
            Self::SettingsSecrets => "Secrets",
            Self::SettingsQueue => "Queue",
            Self::SettingsProjectTypes => "Project types",
            Self::SettingsLogging => "Logging",
            Self::SettingsCatalogue => "Catalogue",
            Self::SettingsTargets => "Targets",
            Self::SettingsMemory => "Memory",
            Self::SettingsDocuments => "Documents",
            Self::GraphEditor => "Graph editor",
            Self::GraphEditorLinks => "Links",
            Self::Concepts => "Search concepts",
            Self::Workspaces => "Workspaces",
            Self::Migration => "Schema",
            Self::Waiting => "Waiting on you",
            Self::Skills => "Skills",
            Self::SkillsLibrary => "Library",
            Self::SkillsTemplates => "Templates",
            Self::SkillsAttach => "Attachments",
            Self::SkillsHelp => "Agent help",
            Self::Requirements => "Requirements",
            Self::Backlog => "Backlog",
            Self::BacklogBody => "Body",
            Self::BacklogRuns => "Runs",
            Self::BacklogGraph => "Graph",
            Self::BacklogDocs => "Docs",
            Self::BacklogNotes => "Notes",
            Self::BacklogPrompt => "Prompt",
            Self::BacklogReqs => "Reqs",
            Self::BacklogFilter => "Filter",
            Self::BacklogItem => "Item",
            Self::Chat => "Chat",
            Self::Logs => "Logs",
            Self::Activity => "Activity",
            Self::Queue => "Queue",
            Self::Picker => "Picker",
            Self::Layout => "Layout",
            Self::History => "History",
            Self::Leave => "Leave htui?",
            Self::Field => "Text field",
            Self::Choice => "Choice",
            Self::Answer => "Answer",
            Self::Compose => "New item / requirement",
        }
    }

    /// A view's own context (a Settings section, an overlay, a Skills view or pane, the
    /// Workspaces requirements sub-tab, a Backlog sub-tab or form, the Chat and Logs tabs, the
    /// queue overlay, the directory picker): hosts view verbs, D10
    /// overrides and [`VIEW_DEFAULTS`]; skipped by the validator's per-context pass (MOD-67 M3
    /// PA-4).
    #[must_use]
    pub const fn is_view(self) -> bool {
        matches!(
            self,
            Self::SettingsAgents
                | Self::SettingsHierarchy
                | Self::SettingsKinds
                | Self::SettingsPrompt
                | Self::SettingsConnection
                | Self::SettingsQdrant
                | Self::SettingsBoxes
                | Self::SettingsPersonas
                | Self::SettingsSecrets
                | Self::SettingsQueue
                | Self::SettingsProjectTypes
                | Self::SettingsLogging
                | Self::SettingsCatalogue
                | Self::SettingsTargets
                | Self::SettingsMemory
                | Self::SettingsDocuments
                | Self::GraphEditor
                | Self::GraphEditorLinks
                | Self::Concepts
                | Self::Workspaces
                | Self::Migration
                | Self::Waiting
                | Self::SkillsLibrary
                | Self::SkillsTemplates
                | Self::SkillsAttach
                | Self::SkillsHelp
                | Self::Requirements
                | Self::BacklogBody
                | Self::BacklogRuns
                | Self::BacklogGraph
                | Self::BacklogDocs
                | Self::BacklogNotes
                | Self::BacklogPrompt
                | Self::BacklogReqs
                | Self::BacklogFilter
                | Self::BacklogItem
                | Self::Chat
                | Self::Logs
                | Self::Activity
                | Self::Queue
                | Self::Picker
                | Self::Leave
                | Self::Compose
        )
    }

    /// A shared context a view layer may inherit and override (MOD-67 D10, PA-3): `list`,
    /// `pane`, `confirm`, `form`, `common`, `settings`, `skills` (M4), `backlog` (M5).
    #[must_use]
    pub const fn is_shared(self) -> bool {
        matches!(
            self,
            Self::List
                | Self::Pane
                | Self::Confirm
                | Self::Form
                | Self::Common
                | Self::Settings
                | Self::Skills
                | Self::Backlog
        )
    }
}

/// A named action: one per meaning, not per letter (ANA-26 §6.2). Views (M3-M5) match on it
/// instead of `KeyCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    /// `global.quit`: leave htui.
    Quit,
    /// `global.next_tab`: the tab to the right.
    NextTab,
    /// `global.prev_tab`: the tab to the left.
    PrevTab,
    /// `global.select_tab_1`: the first tab.
    SelectTab1,
    /// `global.select_tab_2`: the second tab.
    SelectTab2,
    /// `global.select_tab_3`: the third tab.
    SelectTab3,
    /// `global.select_tab_4`: the fourth tab.
    SelectTab4,
    /// `global.select_tab_5`: the fifth tab.
    SelectTab5,
    /// `global.select_tab_6`: the sixth tab.
    SelectTab6,
    /// `global.select_tab_7`: the seventh tab.
    SelectTab7,
    /// `global.select_tab_8`: the eighth tab.
    SelectTab8,
    /// `global.select_tab_9`: the ninth tab.
    SelectTab9,
    /// `global.help`: toggle the `?` box.
    Help,
    /// `global.about`: toggle the about panel under the header (MOD-115).
    About,
    /// `global.workspaces`: focus the Workspaces tab (offered by `register_all`, MOD-116 M1 D10).
    Workspaces,
    /// `global.find`: open the concepts search (offered by `register_all`).
    Find,
    /// `global.waiting`: open the waiting list (offered by `register_all`).
    Waiting,
    /// `global.queue`: open the queue overlay (offered by `register_all`).
    Queue,
    /// `overlay.close`: close the top overlay.
    OverlayClose,
    /// `list.down`: the next row.
    ListDown,
    /// `list.up`: the previous row.
    ListUp,
    /// `list.top`: the first row.
    ListTop,
    /// `list.bottom`: the last row.
    ListBottom,
    /// `list.fold`: fold or unfold the row under the cursor.
    ListFold,
    /// `pane.scroll_down`: scroll the pane one line down.
    PaneScrollDown,
    /// `pane.scroll_up`: scroll the pane one line up.
    PaneScrollUp,
    /// `pane.page_down`: scroll the pane one page down.
    PanePageDown,
    /// `pane.page_up`: scroll the pane one page up.
    PanePageUp,
    /// `pane.next_subtab`: the next sub-tab of the pane.
    PaneNextSubtab,
    /// `pane.prev_subtab`: the previous sub-tab of the pane.
    PanePrevSubtab,
    /// `confirm.yes`: answer yes.
    ConfirmYes,
    /// `confirm.no`: answer no.
    ConfirmNo,
    /// `form.next_field`: focus the next field.
    FormNextField,
    /// `form.prev_field`: focus the previous field.
    FormPrevField,
    /// `form.save`: save the form.
    FormSave,
    /// `form.external_editor`: edit the focused field in `$EDITOR`.
    FormExternalEditor,
    /// `common.edit`: edit the selected item.
    Edit,
    /// `common.new`: create an item.
    New,
    /// `common.delete`: delete the selected item.
    Delete,
    /// `common.clear`: clear the selected value.
    Clear,
    /// `common.reload`: reload from the source.
    Reload,
    /// `common.back`: leave the view's inner level.
    Back,
    /// `common.dismiss`: clear the notice.
    Dismiss,
    /// `editor.focus`: give the keys to the in-pane editor, or take them back.
    EditorFocus,
    /// `editor.abort`: kill the in-pane editor; nothing is read back.
    EditorAbort,
    /// `settings.next_section`: the next Settings section.
    NextSection,
    /// `settings.prev_section`: the previous Settings section.
    PrevSection,
    /// `settings.agents.probe`: probe the selected agent's CLI.
    AgentsProbe,
    /// `settings.agents.install`: install the selected agent's CLI.
    AgentsInstall,
    /// `settings.agents.authenticate`: log the selected agent in.
    AgentsAuthenticate,
    /// `settings.agents.switch_box`: switch the agent's install target to this box.
    AgentsSwitchBox,
    /// `settings.agents.edit_paths`: edit the agent's paths.
    AgentsEditPaths,
    /// `settings.agents.open_link`: open the login link.
    AgentsOpenLink,
    /// `settings.agents.paste_redirect`: paste the login redirect.
    AgentsPasteRedirect,
    /// `settings.agents.cancel`: cancel the running install or login.
    AgentsCancel,
    /// `settings.agents.choose`: select the highlighted login method.
    AgentsChoose,
    /// `settings.hierarchy.primary`: make the selected checkout primary.
    HierarchyPrimary,
    /// `settings.hierarchy.choose_path`: choose a path with the picker.
    HierarchyChoosePath,
    /// `settings.hierarchy.infer`: infer the workspace's paths.
    HierarchyInfer,
    /// `settings.kinds.new_graph`: create a graph.
    KindsNewGraph,
    /// `settings.kinds.graph`: edit the selected kind's graph.
    KindsGraph,
    /// `settings.connection.rebuild`: rebuild the cache.
    ConnectionRebuild,
    /// `settings.connection.activate`: run the selected row's action (the Rebuild row).
    ConnectionActivate,
    /// `settings.boxes.edit_tags`: edit the box's tags.
    BoxesEditTags,
    /// `settings.boxes.edit_quirks`: edit the box's quirks.
    BoxesEditQuirks,
    /// `settings.boxes.executor`: set the box as the workspace executor.
    BoxesExecutor,
    /// `settings.boxes.probe`: probe the box.
    BoxesProbe,
    /// `settings.boxes.edit_spec`: edit the box's probe spec.
    BoxesEditSpec,
    /// `settings.boxes.log_level`: cycle the box's worker log level and save it (MOD-122 M2 D11).
    BoxesLogLevel,
    /// `settings.boxes.tools`: open this box's code tools list (MOD-179 M2-D3).
    BoxesTools,
    /// `settings.boxes.install`: install or update the highlighted code tool (MOD-179 M2-D3).
    BoxesInstall,
    /// `settings.boxes.cancel`: cancel the running code tool install (MOD-179 M2-D4).
    BoxesCancel,
    /// `settings.personas.body`: edit the persona's body.
    PersonasBody,
    /// `settings.personas.rules`: edit the persona's rules.
    PersonasRules,
    /// `settings.personas.import`: import personas from a path.
    PersonasImport,
    /// `settings.secrets.check`: check the secrets backend.
    SecretsCheck,
    /// `concepts.decisions`: search decisions only.
    ConceptsDecisions,
    /// `concepts.project`: cycle the project scope.
    ConceptsProject,
    /// `concepts.reindex`: re-index the scope.
    ConceptsReindex,
    /// `concepts.up`: the previous hit.
    ConceptsUp,
    /// `concepts.down`: the next hit.
    ConceptsDown,
    /// `concepts.why`: show why knowledge search is unavailable.
    ConceptsWhy,
    /// `workspaces.open`: open the selected workspace (MOD-116 M1 D9), in the slot the retired
    /// switcher's `switcher.switch` held.
    WorkspacesOpen,
    /// `workspaces.stop`: stop the selected workspace's runs, gracefully, or force a graceful
    /// stop (MOD-116 M2 D6).
    WorkspacesStop,
    /// `workspaces.resume`: resume the selected workspace's stopped runs (MOD-116 M2 D6).
    WorkspacesResume,
    /// `workspaces.new`: create a workspace, or a project in the selected row's workspace
    /// (MOD-116 M3 D1).
    WorkspacesNew,
    /// `workspaces.target`: set the selected row's workspace's default target (MOD-116 M3 D9).
    WorkspacesTarget,
    /// `workspaces.next_component`: the next component on the Workspaces tab's components
    /// sub-tab (MOD-117 M2 D13).
    WorkspacesNextComponent,
    /// `workspaces.prev_component`: the previous component on the components sub-tab (MOD-117 M2
    /// D13).
    WorkspacesPrevComponent,
    /// `workspaces.use`: cycle how the selected project uses the selected workspace component,
    /// workspace's → own → not used (MOD-117 M2 D13).
    WorkspacesUse,
    /// `workspaces.update_catalogue`: update the component catalogue from the add-component
    /// wizard's pick and toggle steps (MOD-117 M2 D14).
    WorkspacesUpdateCatalogue,
    /// `workspaces.start_stop`: start the selected component's instance on this box, or stop it
    /// when it runs (MOD-117 M3 D14).
    WorkspacesStartStop,
    /// `compose.scope_prev`: the compose modal's previous scope while describing (MOD-118 M3
    /// D16).
    ComposeScopePrev,
    /// `compose.scope_next`: the compose modal's next scope while describing.
    ComposeScopeNext,
    /// `compose.talk`: talk the draft through (MOD-119's slot; M3 answers with a notice).
    ComposeTalk,
    /// `compose.grow_width`: the compose modal four columns wider.
    ComposeGrowWidth,
    /// `compose.shrink_width`: the compose modal four columns narrower.
    ComposeShrinkWidth,
    /// `compose.grow_height`: the compose modal two rows taller.
    ComposeGrowHeight,
    /// `compose.shrink_height`: the compose modal two rows shorter.
    ComposeShrinkHeight,
    /// `compose.maximise`: the compose modal over the whole tab body, and back.
    ComposeMaximise,
    /// `compose.rewrite`: rewrite the description again, from the review.
    ComposeRewrite,
    /// `compose.edit`: edit the review's selected text.
    ComposeEdit,
    /// `compose.refines`: the next allowed parent the draft refines.
    ComposeRefines,
    /// `compose.area`: the next area for the draft.
    ComposeArea,
    /// `compose.keep`: keep or drop the selected proposal.
    ComposeKeep,
    /// `compose.create`: create everything kept.
    ComposeCreate,
    /// `compose.cancel`: stop the rewrite, or go back from the review to the description.
    ComposeCancel,
    /// `requirements.new`: open the new-requirement modal over the requirements sub-tab (MOD-118
    /// M3 D16).
    RequirementsNew,
    /// `waiting.open`: open the selected waiting step.
    WaitingOpen,
    /// `skills.switch_view`: the next of the Skills tab's six views (Skills, Templates, MCP
    /// servers, Commands, Env presets, Tools), wrapping.
    SkillsSwitchView,
    /// `skills.prev_view`: the previous of the Skills tab's views, wrapping.
    SkillsPrevView,
    /// `skills.prev_version`: move the version cursor to the older version.
    SkillsPrevVersion,
    /// `skills.next_version`: move the version cursor to the newer version.
    SkillsNextVersion,
    /// `skills.base`: make the selected version the diff base.
    SkillsBase,
    /// `skills.diff`: diff the selected version against the base.
    SkillsDiff,
    /// `skills.edit_externally`: edit the selected item in `$EDITOR` from browse.
    SkillsEditExternally,
    /// `skills.ask_agent`: open the agent help over an editor (MOD-55).
    SkillsAskAgent,
    /// `skills.tools_toggle`: switch the Tools view's cursor row, an entry or a part, for the
    /// chosen project (MOD-128 M1 D11).
    SkillsToolsToggle,
    /// `skills.tools_project`: the Tools view's next scope project (MOD-128 M1 D11).
    SkillsToolsProject,
    /// `skills.tools_probe`: the Tools view reads every entry's readiness and latest version
    /// again, the runtime's cache bypassed (MOD-128 M2 D10).
    SkillsToolsProbe,
    /// `skills.library.import`: import skills from a path.
    LibraryImport,
    /// `skills.library.info`: rename and describe the selected skill.
    LibraryInfo,
    /// `skills.library.attach`: open or close the attachments pane.
    LibraryAttach,
    /// `skills.templates.diff_default`: diff the template against its default.
    TemplatesDiffDefault,
    /// `skills.attach.choose`: edit the selected attachment, or insert the picked repo.
    AttachChoose,
    /// `skills.attach.detach`: detach the selected attachment.
    AttachDetach,
    /// `skills.attach.repo`: open the repo picker from the attachment form.
    AttachRepo,
    /// `skills.help.prev_agent`: the previous agent in the help prompt.
    SkillsHelpPrevAgent,
    /// `skills.help.next_agent`: the next agent in the help prompt.
    SkillsHelpNextAgent,
    /// `skills.help.accept`: accept the agent's proposal.
    SkillsHelpAccept,
    /// `skills.help.cancel`: cancel the agent's turn.
    SkillsHelpCancel,
    /// `requirements.new_area`: create an area.
    RequirementsNewArea,
    /// `requirements.amend`: amend the selected requirement.
    RequirementsAmend,
    /// `requirements.withdraw`: withdraw the selected requirement.
    RequirementsWithdraw,
    /// `requirements.filter`: filter the tree.
    RequirementsFilter,
    /// `backlog.replay`: replay the step under the Runs cursor, or say how to select one (the
    /// miss).
    BacklogReplay,
    /// `backlog.open_graph`: open the Graph sub-tab.
    BacklogOpenGraph,
    /// `backlog.filter`: open the filter form.
    BacklogOpenFilter,
    /// `backlog.clear_filter`: clear the filter.
    BacklogClearFilter,
    /// `backlog.new_item`: create an item.
    BacklogNewItem,
    /// `backlog.queue`: queue or dequeue the selected item.
    BacklogQueue,
    /// `backlog.pause_queue`: pause or resume the queue.
    BacklogPauseQueue,
    /// `backlog.runs.next_step`: the next step.
    RunsNextStep,
    /// `backlog.runs.prev_step`: the previous step.
    RunsPrevStep,
    /// `backlog.runs.approve`: approve the step.
    RunsApprove,
    /// `backlog.runs.reject`: reject the step with a note.
    RunsReject,
    /// `backlog.runs.retry`: retry the step.
    RunsRetry,
    /// `backlog.runs.promote`: promote the step to a chat.
    RunsPromote,
    /// `backlog.runs.select`: select the winning candidate.
    RunsSelect,
    /// `backlog.runs.accept`: accept the step's output.
    RunsAccept,
    /// `backlog.runs.open`: open the step's output.
    RunsOpen,
    /// `backlog.runs.cancel_run`: cancel the run.
    RunsCancelRun,
    /// `backlog.runs.cleanup`: retry the run's cleanup.
    RunsCleanup,
    /// `backlog.runs.unblock`: unblock the item.
    RunsUnblock,
    /// `backlog.runs.collect`: collect the run's branch into this box (MOD-132 M3).
    RunsCollect,
    /// `backlog.runs.start_run`: start a run.
    RunsStartRun,
    /// `backlog.runs.start_run_on`: start a run on a box picked from a list (MOD-43 M1).
    RunsStartOn,
    /// `backlog.runs.close_out`: close the item out.
    RunsCloseOut,
    /// `backlog.runs.ask_coordinator`: ask the project's coordinator about the checklist
    /// (MOD-136 M3 D2).
    RunsAskCoordinator,
    /// `backlog.runs.follow_up`: send a follow-up.
    RunsFollowUp,
    /// `backlog.runs.toggle_view`: toggle between the run list and the flow.
    RunsToggleView,
    /// `backlog.runs.zoom_in`: zoom the flow in.
    RunsZoomIn,
    /// `backlog.runs.zoom_out`: zoom the flow out.
    RunsZoomOut,
    /// `backlog.runs.zoom_fit`: fit the run in the flow.
    RunsZoomFit,
    /// `backlog.graph.next_row`: the next graph row.
    GraphNextRow,
    /// `backlog.graph.prev_row`: the previous graph row.
    GraphPrevRow,
    /// `backlog.graph.deeper`: one level deeper.
    GraphDeeper,
    /// `backlog.graph.shallower`: one level shallower.
    GraphShallower,
    /// `backlog.graph.reroot`: re-root the graph at the row under the cursor.
    GraphReroot,
    /// `backlog.docs.next_row`: the next document.
    DocsNextRow,
    /// `backlog.docs.prev_row`: the previous document.
    DocsPrevRow,
    /// `backlog.docs.add`: add a document.
    DocsAdd,
    /// `backlog.docs.new_version`: add a version of the selected document.
    DocsNewVersion,
    /// `backlog.notes.add`: add a note.
    NotesAdd,
    /// `backlog.prompt.next_template`: the next prompt template.
    PromptNextTemplate,
    /// `backlog.prompt.prev_template`: the previous prompt template.
    PromptPrevTemplate,
    /// `backlog.reqs.next_row`: the next requirement row.
    ReqsNextRow,
    /// `backlog.reqs.prev_row`: the previous requirement row.
    ReqsPrevRow,
    /// `backlog.reqs.reconfirm`: reconfirm the selected citation.
    ReqsReconfirm,
    /// `backlog.reqs.cite`: open the requirement picker to cite one.
    ReqsCite,
    /// `backlog.reqs.uncite`: uncite the selected requirement.
    ReqsUncite,
    /// `backlog.reqs.pick`: pick the requirement under the picker's cursor.
    ReqsPick,
    /// `backlog.reqs.addresses`: cite as addressing the requirement.
    ReqsAddresses,
    /// `backlog.reqs.reserves`: cite as reserving the requirement.
    ReqsReserves,
    /// `backlog.filter_form.next_row`: the filter form's next row.
    FilterNextRow,
    /// `backlog.filter_form.prev_row`: the filter form's previous row.
    FilterPrevRow,
    /// `backlog.filter_form.clear`: clear the filter draft.
    FilterClear,
    /// `backlog.item.theirs`: resolve the divergence with their version.
    ItemTheirs,
    /// `backlog.item.mine`: resolve the divergence with my version.
    ItemMine,
    /// `backlog.item.switch_diff`: switch the divergence diff between body and paths.
    ItemSwitchDiff,
    /// `chat.compose`: open the composer.
    ChatCompose,
    /// `chat.next_agent`: the next agent.
    ChatNextAgent,
    /// `chat.end`: end the chat (pressed twice).
    ChatEnd,
    /// `chat.coordinator`: talk to the scope's coordinator (MOD-136 M3 D7).
    ChatCoordinator,
    /// `chat.thoughts`: show or hide the agent's thoughts.
    ChatThoughts,
    /// `chat.top`: the transcript's top.
    ChatTop,
    /// `chat.bottom`: the transcript's bottom.
    ChatBottom,
    /// `queue.move_down`: move the selected entry down the queue.
    QueueMoveDown,
    /// `queue.move_up`: move the selected entry up the queue.
    QueueMoveUp,
    /// `queue.pause`: pause or resume the selected entry.
    QueuePause,
    /// `queue.dequeue`: take the selected entry off the queue.
    QueueDequeue,
    /// `queue.open`: open the selected entry's item.
    QueueOpen,
    /// `picker.open`: open the selected directory.
    PickerOpen,
    /// `picker.parent`: go to the parent directory.
    PickerParent,
    /// `picker.choose`: choose the selected entry.
    PickerChoose,
    /// `picker.choose_dir`: choose the directory being listed.
    PickerChooseDir,
    /// `picker.go_to`: type a path to go to.
    PickerGoTo,
    /// `picker.hidden`: show or hide hidden entries.
    PickerHidden,
    /// `global.next_pane`: focus the next visible pane (MOD-115 M2 D3).
    NextPane,
    /// `global.prev_pane`: focus the previous visible pane.
    PrevPane,
    /// `layout.next_preset`: the next layout preset.
    LayoutNextPreset,
    /// `layout.prev_preset`: the previous layout preset.
    LayoutPrevPreset,
    /// `layout.grow_list`: widen the list.
    LayoutGrowList,
    /// `layout.shrink_list`: narrow the list.
    LayoutShrinkList,
    /// `layout.grow_activity`: grow the activity pane.
    LayoutGrowActivity,
    /// `layout.shrink_activity`: shrink the activity pane.
    LayoutShrinkActivity,
    /// `layout.toggle_list`: show or hide the list.
    LayoutToggleList,
    /// `layout.toggle_activity`: show or hide the activity pane.
    LayoutToggleActivity,
    /// `layout.zoom`: zoom the focused pane, or unzoom.
    LayoutZoom,
    /// `history.back`: back to the place visited before (MOD-115 M2 D5).
    HistoryBack,
    /// `history.forward`: forward again after going back.
    HistoryForward,
    /// `leave.confirm`: leave htui from the leave dialog (MOD-115 M2 D6).
    LeaveConfirm,
    /// `leave.stay`: close the leave dialog and stay.
    LeaveStay,
    /// `leave.stop`: stop every live workspace gracefully, wait for them, then leave (MOD-116 M2
    /// D9).
    LeaveStop,
    /// `field.submit`: a text field's submit (its canonical `Enter`, MOD-115 M2 D7).
    FieldSubmit,
    /// `field.cancel`: a text field's cancel (its canonical `Esc`).
    FieldCancel,
    /// `field.left`: the cursor one character left.
    FieldLeft,
    /// `field.right`: the cursor one character right.
    FieldRight,
    /// `field.home`: the cursor to the line's start.
    FieldHome,
    /// `field.end`: the cursor to the line's end.
    FieldEnd,
    /// `field.delete_back`: delete the character before the cursor.
    FieldDeleteBack,
    /// `field.delete_forward`: delete the character under the cursor.
    FieldDeleteForward,
    /// `field.line_up`: a text area's cursor one line up (MOD-115 M2 D-8).
    FieldLineUp,
    /// `field.line_down`: a text area's cursor one line down.
    FieldLineDown,
    /// `field.page_up`: a text area's cursor one page up.
    FieldPageUp,
    /// `field.page_down`: a text area's cursor one page down.
    FieldPageDown,
    /// `choice.prev`: a choice field's previous option (MOD-115 M2 D7).
    ChoicePrev,
    /// `choice.next`: a choice field's next option.
    ChoiceNext,
    /// `choice.toggle`: tick or untick a choice field's option.
    ChoiceToggle,
    /// `answer.option_1`: answer a parked request with option 1 (MOD-115 M2 D7).
    AnswerOption1,
    /// `answer.option_2`: answer a parked request with option 2.
    AnswerOption2,
    /// `answer.option_3`: answer a parked request with option 3.
    AnswerOption3,
    /// `answer.option_4`: answer a parked request with option 4.
    AnswerOption4,
    /// `answer.option_5`: answer a parked request with option 5.
    AnswerOption5,
    /// `answer.option_6`: answer a parked request with option 6.
    AnswerOption6,
    /// `answer.option_7`: answer a parked request with option 7.
    AnswerOption7,
    /// `answer.option_8`: answer a parked request with option 8.
    AnswerOption8,
    /// `answer.option_9`: answer a parked request with option 9.
    AnswerOption9,
    /// `requirements.priority_must`: set a requirement form's priority to must.
    RequirementsPriorityMust,
    /// `requirements.priority_later`: set a requirement form's priority to later.
    RequirementsPriorityLater,
    /// `settings.qdrant.adopt`: use the old keyring Qdrant URL for every box (MOD-158 D10).
    QdrantAdopt,
    /// `logs.level`: cycle the Logs tab's minimum level, trace → … → error → trace (MOD-122 D4).
    LogsLevel,
    /// `logs.follow`: follow the newest line, or pause where the view is (MOD-122 D4).
    LogsFollow,
    /// `logs.bottom`: the newest line, following again (MOD-122 D4).
    LogsBottom,
    /// `activity.open`: open the selected event's item, or its chat's transcript (MOD-122 M3 D9).
    ActivityOpen,
    /// `activity.filter`: cycle the activity panel's filter, all workspaces → needs you →
    /// failures → this workspace → all workspaces (MOD-122 M3 D10).
    ActivityFilter,
    /// `settings.hierarchy.memory`: open the selected project's memory pane (MOD-163 D20).
    HierarchyMemory,
    /// `settings.memory.body`: edit the selected memory entry's body (MOD-163 D22).
    MemoryBody,
    /// `settings.memory.all`: list every state, not only the live entries (D20's toggle).
    MemoryAll,
    /// `settings.memory.clash_edit`: the subject question's "edit it" (MOD-163 D21).
    MemoryClashEdit,
    /// `settings.memory.clash_replace`: the subject question's "replace it" (M1 D4).
    MemoryClashReplace,
    /// `settings.hierarchy.documents`: open the selected workspace's or project's owner documents
    /// (MOD-147 M3 D9).
    HierarchyDocuments,
    /// `settings.documents.view`: show the selected document version's body (MOD-147 M3 D9).
    DocumentsView,
    /// `settings.documents.new_version`: write a new version of the selected document through
    /// `$EDITOR` (MOD-147 M3 D9).
    DocumentsNewVersion,
    /// `graph_editor.add`: add a step after the selected one (MOD-141 D12).
    GraphEditorAdd,
    /// `graph_editor.edit`: edit the selected step; while connecting, connect to it (MOD-141 D12).
    GraphEditorEdit,
    /// `graph_editor.delete`: delete the selected step, after a question (MOD-141 D12).
    GraphEditorDelete,
    /// `graph_editor.connect`: link the selected step to another (MOD-141 D12).
    GraphEditorConnect,
    /// `graph_editor.open_links`: the selected step's links (MOD-141 D12).
    GraphEditorOpenLinks,
    /// `graph_editor.undo`: take the last saved edit back (MOD-141 D12).
    GraphEditorUndo,
    /// `graph_editor.redo`: put the last undone edit back (MOD-141 D12).
    GraphEditorRedo,
    /// `graph_editor.zoom_in`: zoom the canvas in (MOD-141 D12).
    GraphEditorZoomIn,
    /// `graph_editor.zoom_out`: zoom the canvas out (MOD-141 D12).
    GraphEditorZoomOut,
    /// `graph_editor.zoom_fit`: fit the whole graph on the canvas (MOD-141 D12).
    GraphEditorFit,
    /// `graph_editor.left`: select the step to the left (MOD-141 D12).
    GraphEditorLeft,
    /// `graph_editor.down`: select the step below (MOD-141 D12).
    GraphEditorDown,
    /// `graph_editor.up`: select the step above (MOD-141 D12).
    GraphEditorUp,
    /// `graph_editor.right`: select the step to the right (MOD-141 D12).
    GraphEditorRight,
    /// `graph_editor.close`: close the editor, cancel connecting (MOD-141 D12).
    GraphEditorClose,
    /// `graph_editor.candidate_add`: the step form: add an entry to the focused list's: a
    /// candidate agent, or a part of a divide step (MOD-141 D12, M2 D14).
    GraphEditorCandidateAdd,
    /// `graph_editor.candidate_remove`: the step form: remove the focused list's focused entry: a
    /// candidate agent, or a part of a divide step (MOD-141 D12, M2 D14).
    GraphEditorCandidateRemove,
    /// `graph_editor.candidate_up`: the step form: move the focused list's focused entry up: a
    /// candidate agent, or a part of a divide step (MOD-141 D12, M2 D14).
    GraphEditorCandidateUp,
    /// `graph_editor.candidate_down`: the step form: move the focused list's focused entry down: a
    /// candidate agent, or a part of a divide step (MOD-141 D12, M2 D14).
    GraphEditorCandidateDown,
    /// `graph_editor.open_part`: the step form: open the focused part's form (MOD-141 M2 D14).
    GraphEditorOpenPart,
    /// `graph_editor.links.edit`: edit the link under the cursor (MOD-141 D12).
    LinksEdit,
    /// `graph_editor.links.delete`: remove the link under the cursor (MOD-141 D12).
    LinksDelete,
    /// `graph_editor.links.close`: back to the canvas (MOD-141 D12).
    LinksClose,
    /// `settings.kinds.editor`: open the graph editor on the row's graph (MOD-141 D3).
    KindsEditor,
    /// `backlog.item.reject_draft`: reject the draft the item form is open on (MOD-112 M5 D12).
    DraftReject,
    /// `settings.memory.detail`: open why the selected memory entry is here (MOD-166 M3 D9).
    MemoryDetail,
    /// `settings.memory.reconfirm`: re-confirm the selected memory entry (MOD-166 M3 D4).
    MemoryReconfirm,
    /// `settings.memory.trust`: mark the selected memory entry trusted, or untrusted (MOD-166 M3
    /// D4).
    MemoryTrust,
    /// `settings.memory.pin`: edit a person's entry's pin paths and requirement keys (MOD-166 M3
    /// D10).
    MemoryFacts,
    /// `settings.catalogue.update`: update the component catalogue from its published file and
    /// the registries (MOD-117 M1 D14).
    CatalogueUpdate,
    /// `requirements.open`: go to what the selected tree row names (MOD-118 M1 D9): a covering
    /// item, the other side of a split, or the parent a requirement comes from.
    RequirementsOpen,
    /// `settings.targets.probe`: probe the selected docker target from this box (MOD-44 M3 P43).
    TargetsProbe,
    /// `settings.targets.retire`: ask to retire the selected target (MOD-44 M3 P41, P43).
    TargetsRetire,
    /// `settings.targets.agents`: open the selected ssh or ssh_docker target's agents list
    /// (MOD-131 M4 P60).
    TargetsAgents,
    /// `settings.targets.install`: plan an install of the highlighted agent on the target
    /// (MOD-131 M4 P60).
    TargetsInstall,
    /// `settings.targets.cancel`: cancel the running target install (MOD-131 M4 P60).
    TargetsCancel,
    /// `settings.hierarchy.archive`: archive the selected repo, choosing the primary's successor
    /// (MOD-145 P21, MOD-106).
    HierarchyArchive,
    /// `requirements.toggle_view`: the requirements sub-tab between its tree and its graph
    /// (MOD-118 M2 D8).
    RequirementsToggleView,
}

impl Act {
    /// The tab index of `select_tab_1`..`_9` (0..=8); `None` for every other action.
    #[must_use]
    pub const fn tab_index(self) -> Option<usize> {
        Some(match self {
            Self::SelectTab1 => 0,
            Self::SelectTab2 => 1,
            Self::SelectTab3 => 2,
            Self::SelectTab4 => 3,
            Self::SelectTab5 => 4,
            Self::SelectTab6 => 5,
            Self::SelectTab7 => 6,
            Self::SelectTab8 => 7,
            Self::SelectTab9 => 8,
            _ => return None,
        })
    }

    /// The option index of `answer.option_1`..`_9` (0..=8), [`tab_index`](Self::tab_index)'s
    /// twin; `None` for every other action.
    #[must_use]
    pub const fn answer_index(self) -> Option<usize> {
        Some(match self {
            Self::AnswerOption1 => 0,
            Self::AnswerOption2 => 1,
            Self::AnswerOption3 => 2,
            Self::AnswerOption4 => 3,
            Self::AnswerOption5 => 4,
            Self::AnswerOption6 => 5,
            Self::AnswerOption7 => 6,
            Self::AnswerOption8 => 7,
            Self::AnswerOption9 => 8,
            _ => return None,
        })
    }

    /// This action's catalogue row. `None` only if a variant was added without a row, which
    /// the test `every_act_is_listed_and_has_a_row` forbids.
    #[must_use]
    pub fn spec(self) -> Option<&'static ActionSpec> {
        CATALOGUE.iter().find(|row| row.act == self)
    }
}

/// One catalogue row: the single source of truth for an action's name, defaults and help
/// (ANA-26 §7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionSpec {
    /// The action.
    pub act: Act,
    /// Its context (TOML table).
    pub context: Context,
    /// Its key in that table, e.g. `"next_tab"`.
    pub name: &'static str,
    /// Default chords as strict spec strings, parsed by `keys::Keys::defaults`; `[]` is unbound.
    pub defaults: &'static [&'static str],
    /// The `?` box and status-line label, e.g. `"next tab"`.
    pub help: &'static str,
    /// Offered while a text field captures, so every chord must be non-printable (ANA-26 §6.4).
    pub in_capture: bool,
    /// The key-file version the row's defaults are from (MOD-115 M2 §1.1): `1` for a row as it
    /// was before M2, `2` for a row M2 added or whose defaults it changed. A `version = 1` file
    /// may take a `since: 2` default's chord (D8).
    pub since: u8,
}

impl ActionSpec {
    /// This row, tagged as from key-file `version` (MOD-115 M2 §1.1).
    const fn since(self, version: u8) -> Self {
        Self {
            since: version,
            ..self
        }
    }
}

/// A row that is not offered while a text field captures.
const fn row(
    act: Act,
    context: Context,
    name: &'static str,
    defaults: &'static [&'static str],
    help: &'static str,
) -> ActionSpec {
    ActionSpec {
        act,
        context,
        name,
        defaults,
        help,
        in_capture: false,
        since: 1,
    }
}

/// A row that stays offered while a text field captures (`in_capture`, blueprint B3).
const fn capture_row(
    act: Act,
    context: Context,
    name: &'static str,
    defaults: &'static [&'static str],
    help: &'static str,
) -> ActionSpec {
    ActionSpec {
        in_capture: true,
        ..row(act, context, name, defaults, help)
    }
}

/// Every action, grouped by context, in display order (the status line and the `?` box follow
/// it). M3-M5 append their contexts' blocks at the end.
pub static CATALOGUE: &[ActionSpec] = &[
    // [global]: the pre-MOD-67 keymap's `default_global` rows and `app/mod.rs` `register_all`
    // labels, in status-line order. MOD-115 M2 (MD2): `ctrl-c` is a default of quit (the leave
    // dialog), no longer a fixed key. Plan D4: `next_tab` and `prev_tab` moved to
    // `ctrl-pgdn`/`ctrl-pgup` (T6, B6), `tab`/`backtab` to the pane rows, so they are `since: 2`;
    // digits and clicks remain the main way between tabs.
    row(Act::Quit, Global, "quit", &["q", "ctrl-c"], "quit").since(2),
    row(Act::NextTab, Global, "next_tab", &["ctrl-pgdn"], "next tab").since(2),
    row(
        Act::PrevTab,
        Global,
        "prev_tab",
        &["ctrl-pgup"],
        "previous tab",
    )
    .since(2),
    row(
        Act::SelectTab1,
        Global,
        "select_tab_1",
        &["1"],
        "select tab",
    ),
    row(
        Act::SelectTab2,
        Global,
        "select_tab_2",
        &["2"],
        "select tab",
    ),
    row(
        Act::SelectTab3,
        Global,
        "select_tab_3",
        &["3"],
        "select tab",
    ),
    row(
        Act::SelectTab4,
        Global,
        "select_tab_4",
        &["4"],
        "select tab",
    ),
    row(
        Act::SelectTab5,
        Global,
        "select_tab_5",
        &["5"],
        "select tab",
    ),
    row(
        Act::SelectTab6,
        Global,
        "select_tab_6",
        &["6"],
        "select tab",
    ),
    row(
        Act::SelectTab7,
        Global,
        "select_tab_7",
        &["7"],
        "select tab",
    ),
    row(
        Act::SelectTab8,
        Global,
        "select_tab_8",
        &["8"],
        "select tab",
    ),
    row(
        Act::SelectTab9,
        Global,
        "select_tab_9",
        &["9"],
        "select tab",
    ),
    // `f1` is new (ANA-26 §6.5, D12); not `in_capture`, `?` is printable (B3).
    row(Act::Help, Global, "help", &["?", "f1"], "help"),
    // MOD-115: `f9` toggles the about panel; `?` and `f1` stay help's.
    row(Act::About, Global, "about", &["f9"], "about"),
    // Offered by `register_all` (D5): `app/mod.rs` Workspaces tab (MOD-116 M1), concepts search,
    // waiting list (MOD-69 D7) and queue overlay (MOD-12 M3 D8). `queue` follows `waiting`, so
    // the status line a 100-column frame cuts before `Ctrl+w waiting` is unchanged.
    row(Act::Workspaces, Global, "workspaces", &["w"], "workspaces"),
    row(Act::Find, Global, "find", &["ctrl-f"], "find"),
    row(Act::Waiting, Global, "waiting", &["ctrl-w"], "waiting"),
    row(Act::Queue, Global, "queue", &["ctrl-q"], "queue"),
    // MOD-115 M2 D3: pane focus. After `queue`, so every keys line keeps its prefix. `tab` and
    // `backtab` since `next_tab` gave them up (T6, B6); the modal stack never offers them (B2).
    row(
        Act::NextPane,
        Global,
        "next_pane",
        &["tab", "ctrl-right"],
        "next pane",
    )
    .since(2),
    row(
        Act::PrevPane,
        Global,
        "prev_pane",
        &["backtab", "ctrl-left"],
        "previous pane",
    )
    .since(2),
    // [overlay]: the pre-MOD-67 keymap's wildcard overlay row. In capture because the concepts
    // field returns `Pass` on `Esc` and this layer closes it (`concepts_search.rs:334-335`).
    capture_row(Act::OverlayClose, Overlay, "close", &["esc"], "close"),
    // [list]
    // backlog/mod.rs:789, workspaces/requirements/mod.rs, connection.rs:811, kinds.rs:1492,
    // qdrant.rs:404, waiting_list.rs:274, queue.rs:440,
    // path_picker.rs:142. agents.rs:2420 and hierarchy.rs:1212 take `j` only (ANA §6.6 adds
    // `down`, M3).
    row(Act::ListDown, List, "down", &["j", "down"], "down"),
    // backlog/mod.rs:790, workspaces/requirements/mod.rs, connection.rs:815, kinds.rs:1496,
    // boxes.rs:699, library.rs:689, queue.rs:445, path_picker.rs:147.
    row(Act::ListUp, List, "up", &["k", "up"], "up"),
    // backlog/mod.rs:791, workspaces/requirements/mod.rs. kinds.rs:1476 binds `g` to open graph
    // (M3).
    row(Act::ListTop, List, "top", &["g", "home"], "top"),
    // backlog/mod.rs:792, workspaces/requirements/mod.rs.
    row(Act::ListBottom, List, "bottom", &["G", "end"], "bottom"),
    // backlog/mod.rs:779 (fold, else the detail pane at :784; the Backlog tries it before the
    // pane, MOD-67 M5 PA-2), workspaces/requirements/mod.rs. Elsewhere `Enter` is a view verb
    // (connection.rs:807).
    row(Act::ListFold, List, "fold", &["enter"], "fold"),
    // [pane]
    // backlog/detail/mod.rs:466 (`Scroll::apply`), workspaces/requirements/mod.rs, library.rs:812,
    // templates.rs:616. runs.rs:1701 `J` is next step (a view verb, ANA §6.2:
    // `backlog.runs.next_step`).
    row(
        Act::PaneScrollDown,
        Pane,
        "scroll_down",
        &["J"],
        "scroll down",
    ),
    // backlog/detail/mod.rs:467.
    row(Act::PaneScrollUp, Pane, "scroll_up", &["K"], "scroll up"),
    // backlog/detail/mod.rs:468, graph.rs:706, divergence.rs:266.
    row(Act::PanePageDown, Pane, "page_down", &["pgdn"], "page down"),
    // backlog/detail/mod.rs:469.
    row(Act::PanePageUp, Pane, "page_up", &["pgup"], "page up"),
    // backlog/mod.rs:793. Settings cycles sections through `settings.next_section` (M3).
    // MOD-115 M2 T6 (B6, plan D4): the shift arrows replace the plain ones (arrows stay in the
    // focused pane). Appended, so the hint rows' first chords (`h/l sub-tab`) stay.
    row(
        Act::PaneNextSubtab,
        Pane,
        "next_subtab",
        &["l", "]", "shift-right"],
        "next sub-tab",
    )
    .since(2),
    // backlog/mod.rs:794. Settings: `settings.prev_section` (M3).
    row(
        Act::PanePrevSubtab,
        Pane,
        "prev_subtab",
        &["h", "[", "shift-left"],
        "previous sub-tab",
    )
    .since(2),
    // [confirm]
    // connection.rs:483, qdrant.rs:214, kinds.rs:715, hierarchy.rs:769, personas.rs:785,
    // boxes.rs:545, runs.rs:721, :1144, detail/requirements.rs:352. migration_prompt.rs:92 also
    // takes `Y`: a `VIEW_DEFAULTS` row.
    row(Act::ConfirmYes, Confirm, "yes", &["y"], "yes"),
    // connection.rs:487, qdrant.rs:218, kinds.rs:726, agents.rs:1161, boxes.rs:546,
    // personas.rs:791, runs.rs:725, :1151, detail/requirements.rs:363, hierarchy.rs:761.
    // migration_prompt.rs:97 also takes `N`: a `VIEW_DEFAULTS` row.
    row(Act::ConfirmNo, Confirm, "no", &["n", "esc"], "no"),
    // [form]: all in capture; every chord is named or ctrl.
    // item_form.rs:664, workspaces/requirements/mod.rs, compose.rs:376. The Settings forms also
    // take `Down` (agents.rs:2166): `VIEW_DEFAULTS` rows (M3); so do the Library rename form,
    // the attachment form and the Requirements forms (M4 `VIEW_DEFAULTS` rows), and the item
    // form, the Docs compose area and the filter form (M5 `VIEW_DEFAULTS` rows).
    capture_row(
        Act::FormNextField,
        Form,
        "next_field",
        &["tab"],
        "next field",
    ),
    // item_form.rs:665, workspaces/requirements/mod.rs, compose.rs:377. The Settings forms also
    // take `Up`: `VIEW_DEFAULTS` rows (M3); so do the M4 and M5 forms above.
    capture_row(
        Act::FormPrevField,
        Form,
        "prev_field",
        &["backtab"],
        "previous field",
    ),
    // text_area.rs:194, item_form.rs:661, workspaces/requirements/mod.rs, attach.rs:477,
    // library.rs:990. Every site also accepts `ctrl-S` (blueprint F-7, M4). The Library and
    // Templates editors resolve it after their widget passes the chord; Requirements sends a
    // modified chord (`ctrl-s` by default) straight to the resolver and a plain one (a rebound
    // `f2`) to its widget first (MOD-67 M4 PA-3). The Backlog's item form and Notes/Docs compose
    // areas resolve it after their widgets (MOD-67 M5 D8; compose.rs:372).
    capture_row(Act::FormSave, Form, "save", &["ctrl-s"], "save"),
    // item_form.rs:663 (label at :75), compose.rs:374, library.rs:1021, templates.rs:689. Same
    // `E` alias.
    capture_row(
        Act::FormExternalEditor,
        Form,
        "external_editor",
        &["ctrl-e"],
        "$EDITOR",
    ),
    // [common]
    // connection.rs:779, qdrant.rs:382, kinds.rs:1468, hierarchy.rs:1241, prompt.rs:849,
    // agents.rs:2401, backlog/mod.rs:811. boxes.rs:707 `e` edits quirks (a view verb).
    row(Act::Edit, Common, "edit", &["e"], "edit"),
    // kinds.rs:1452, hierarchy.rs:1233, agents.rs:2395, library.rs:694, templates.rs:527.
    // The Backlog's `N` is `backlog.new_item`.
    row(Act::New, Common, "new", &["n"], "new"),
    // hierarchy.rs:1279, kinds.rs:1484.
    row(Act::Delete, Common, "delete", &["d"], "delete"),
    // connection.rs:785, qdrant.rs:388. detail/requirements.rs:546 `c` is the cite picker.
    row(Act::Clear, Common, "clear", &["c"], "clear"),
    // connection.rs:822, qdrant.rs:414, kinds.rs:1505, hierarchy.rs:1289, prompt.rs:869,
    // boxes.rs:733, library.rs:690, templates.rs:523, attach.rs:398. The Workspaces requirements
    // sub-tab binds no reload: its `r` resumes (MOD-118 M1 D11).
    // agents.rs:2495 `r` probes (a view verb).
    row(Act::Reload, Common, "reload", &["r"], "reload"),
    // divergence.rs:248, library.rs:895, chat/mod.rs:280, path_picker.rs:182 (the directory
    // picker, MOD-67 M6). personas.rs:841 also takes `Enter`: a `VIEW_DEFAULTS` row.
    row(Act::Back, Common, "back", &["esc"], "back"),
    // connection.rs:828, boxes.rs:739, hierarchy.rs:1295, kinds.rs:1511, prompt.rs:875.
    // Shares `Esc` with `back`: `STATE_GUARDED`.
    row(Act::Dismiss, Common, "dismiss", &["esc"], "dismiss"),
    // [editor]: MOD-57 M1 (plan P4, P5). `ctrl-4` is what `ctrl-\` arrives as on unix (`chord.rs`
    // `legacy_arrival`; `ctrl-\` itself is refused as indistinguishable). On Windows crossterm
    // delivers `ctrl-\` as `Char('\\')` + CONTROL, so there only a physical `ctrl-4` matches
    // (MOD-16 H-10/H-11, T7's docs). In capture: while the editor is focused every other key,
    // `ctrl-c` included, is the editor's. The loader refuses a file that unbinds it, as it does
    // `overlay.close`, and it never gives way (MOD-57 M2 E9 (a), (b)).
    capture_row(
        Act::EditorFocus,
        Editor,
        "focus",
        &["ctrl-4"],
        "editor focus",
    ),
    // Offered only on the asking tab while the editor is unfocused (`Stack::EDITOR_OPEN`):
    // focused, `ctrl-x` is nano's exit and goes to the editor.
    row(Act::EditorAbort, Editor, "abort", &["ctrl-x"], "abort edit"),
    // [settings]: the Settings tab's own section cycling (MOD-67 M3 D1). Every non-capturing
    // section stack carries this layer, so a section's view layer may override both.
    // settings/mod.rs:347. MOD-115 M2 T6: the shift arrows, as on `pane.next_subtab`.
    row(
        Act::NextSection,
        Settings,
        "next_section",
        &["l", "]", "shift-right"],
        "next section",
    )
    .since(2),
    // settings/mod.rs:351.
    row(
        Act::PrevSection,
        Settings,
        "prev_section",
        &["h", "[", "shift-left"],
        "previous section",
    )
    .since(2),
    // [settings.agents]
    // agents.rs:2479-2498 (`r` probes; not `common.reload`).
    row(Act::AgentsProbe, SettingsAgents, "probe", &["r"], "probe"),
    // agents.rs:2428.
    row(
        Act::AgentsInstall,
        SettingsAgents,
        "install",
        &["i"],
        "install",
    ),
    // agents.rs:2432.
    row(
        Act::AgentsAuthenticate,
        SettingsAgents,
        "authenticate",
        &["a"],
        "authenticate",
    ),
    // agents.rs:2407.
    row(
        Act::AgentsSwitchBox,
        SettingsAgents,
        "switch_box",
        &["t"],
        "this box",
    ),
    // agents.rs:2414.
    row(
        Act::AgentsEditPaths,
        SettingsAgents,
        "edit_paths",
        &["m"],
        "paths",
    ),
    // agents.rs:2438.
    row(
        Act::AgentsOpenLink,
        SettingsAgents,
        "open_link",
        &["o"],
        "open link",
    ),
    // agents.rs:2444.
    row(
        Act::AgentsPasteRedirect,
        SettingsAgents,
        "paste_redirect",
        &["p"],
        "paste redirect",
    ),
    // agents.rs:2454 (install), :2468 (login): one verb for both (L-A Q9).
    row(
        Act::AgentsCancel,
        SettingsAgents,
        "cancel",
        &["x"],
        "cancel",
    ),
    // agents.rs:640: the login chooser's `Enter` (L-A Q10).
    row(
        Act::AgentsChoose,
        SettingsAgents,
        "choose",
        &["enter"],
        "select",
    ),
    // [settings.hierarchy]: `new_workspace` retired (MOD-116 M3 D14): new workspaces are created
    // on the Workspaces tab, `[workspaces] new`; a key file naming it loads with a notice
    // (`keys::load::RETIRED_ACTIONS`).
    // hierarchy.rs:1250.
    row(
        Act::HierarchyPrimary,
        SettingsHierarchy,
        "primary",
        &["p"],
        "make primary",
    ),
    // hierarchy.rs:1258.
    row(
        Act::HierarchyChoosePath,
        SettingsHierarchy,
        "choose_path",
        &["b"],
        "choose path",
    ),
    // hierarchy.rs:1268.
    row(
        Act::HierarchyInfer,
        SettingsHierarchy,
        "infer",
        &["i"],
        "infer paths",
    ),
    // MOD-163 D20: a project row opens its memory pane.
    row(
        Act::HierarchyMemory,
        SettingsHierarchy,
        "memory",
        &["m"],
        "memory",
    ),
    // MOD-147 M3 D9: a workspace or project row opens its owner documents.
    row(
        Act::HierarchyDocuments,
        SettingsHierarchy,
        "documents",
        &["o"],
        "documents",
    ),
    // MOD-145 P21: a repo row opens its archive question.
    row(
        Act::HierarchyArchive,
        SettingsHierarchy,
        "archive",
        &["a"],
        "archive",
    ),
    // [settings.kinds]
    // kinds.rs:1460.
    row(
        Act::KindsNewGraph,
        SettingsKinds,
        "new_graph",
        &["N"],
        "new graph",
    ),
    // kinds.rs:1476: a view verb, not `list.top` (D2).
    row(
        Act::KindsGraph,
        SettingsKinds,
        "graph",
        &["g"],
        "edit graph",
    ),
    // kinds.rs `open_editor`: the graph editor on the row's graph (MOD-141 D3).
    row(
        Act::KindsEditor,
        SettingsKinds,
        "editor",
        &["enter"],
        "graph editor",
    ),
    // [settings.connection]
    // connection.rs:802.
    row(
        Act::ConnectionRebuild,
        SettingsConnection,
        "rebuild",
        &["R"],
        "rebuild cache",
    ),
    // connection.rs:807: `Enter` runs the Rebuild row; declined on every other row (L-B Q8).
    row(
        Act::ConnectionActivate,
        SettingsConnection,
        "activate",
        &["enter"],
        "run row",
    ),
    // [settings.qdrant]
    // MOD-158 D10: qdrant.rs, the old URL row's offer; every other row passes it.
    row(
        Act::QdrantAdopt,
        SettingsQdrant,
        "adopt",
        &["u"],
        "use old URL",
    ),
    // [settings.boxes]
    // boxes.rs:703.
    row(
        Act::BoxesEditTags,
        SettingsBoxes,
        "edit_tags",
        &["t"],
        "edit tags",
    ),
    // boxes.rs:707.
    row(
        Act::BoxesEditQuirks,
        SettingsBoxes,
        "edit_quirks",
        &["e"],
        "edit quirks",
    ),
    // boxes.rs:712-721: shares `w` with `global.workspaces` (`STATE_GUARDED`).
    row(
        Act::BoxesExecutor,
        SettingsBoxes,
        "executor",
        &["w"],
        "executor",
    ),
    // boxes.rs:727.
    row(Act::BoxesProbe, SettingsBoxes, "probe", &["p"], "probe"),
    // boxes.rs:723.
    row(
        Act::BoxesEditSpec,
        SettingsBoxes,
        "edit_spec",
        &["s"],
        "edit probe spec",
    ),
    // MOD-122 M2 D11, F8: cycles off, error, warn, info, debug and saves at once.
    row(
        Act::BoxesLogLevel,
        SettingsBoxes,
        "log_level",
        &["v"],
        "worker log level",
    ),
    // boxes.rs:1458: MOD-179 M2-D3, this box's code tools only.
    row(
        Act::BoxesTools,
        SettingsBoxes,
        "tools",
        &["c"],
        "code tools",
    ),
    // boxes.rs:1048: MOD-179 M2-D3, in the code tools list; one act installs or updates (the
    // plan decides).
    row(
        Act::BoxesInstall,
        SettingsBoxes,
        "install",
        &["i"],
        "install or update",
    ),
    // boxes.rs:1049, 1461: MOD-179 M2-D4, while a code tool install is planned or runs.
    row(
        Act::BoxesCancel,
        SettingsBoxes,
        "cancel",
        &["x"],
        "cancel install",
    ),
    // [settings.personas]
    // personas.rs:444 `'b'`.
    row(
        Act::PersonasBody,
        SettingsPersonas,
        "body",
        &["b"],
        "edit body",
    ),
    // personas.rs:444 `'r'`.
    row(
        Act::PersonasRules,
        SettingsPersonas,
        "rules",
        &["r"],
        "edit rules",
    ),
    // personas.rs:444 `'I'`.
    row(
        Act::PersonasImport,
        SettingsPersonas,
        "import",
        &["I"],
        "import",
    ),
    // [settings.secrets]
    // secrets.rs:1416.
    row(Act::SecretsCheck, SettingsSecrets, "check", &["t"], "check"),
    // [settings.catalogue]: the Catalogue section's own act (MOD-117 M1 D14); its new, edit,
    // delete and y/n are the common ones, as the Personas section's are.
    row(
        Act::CatalogueUpdate,
        SettingsCatalogue,
        "update",
        &["U"],
        "update",
    ),
    // [settings.targets]: the Targets section's own acts (MOD-44 M3 P43); its new and reload are
    // the common ones, and its form keys the house form's.
    row(Act::TargetsProbe, SettingsTargets, "probe", &["p"], "probe"),
    row(
        Act::TargetsRetire,
        SettingsTargets,
        "retire",
        &["d"],
        "retire",
    ),
    // MOD-131 M4 P60: a bound ssh or ssh_docker target's agents list, its install, and the
    // install's cancel (Settings › Boxes' code tools keys, `i` and `x`).
    row(
        Act::TargetsAgents,
        SettingsTargets,
        "agents",
        &["a"],
        "agents",
    ),
    row(
        Act::TargetsInstall,
        SettingsTargets,
        "install",
        &["i"],
        "install",
    ),
    row(
        Act::TargetsCancel,
        SettingsTargets,
        "cancel",
        &["x"],
        "cancel install",
    ),
    // [settings.memory]: the Hierarchy memory pane's own acts (MOD-163 D22); its new, edit,
    // retire, back, save and y/n are the common ones, as the Personas section's are.
    row(Act::MemoryBody, SettingsMemory, "body", &["b"], "edit body"),
    row(Act::MemoryAll, SettingsMemory, "all", &["a"], "all states"),
    row(
        Act::MemoryClashEdit,
        SettingsMemory,
        "clash_edit",
        &["e"],
        "edit it",
    ),
    row(
        Act::MemoryClashReplace,
        SettingsMemory,
        "clash_replace",
        &["r"],
        "replace it",
    ),
    // MOD-166 M3 D7: the entry's detail, re-confirm, trust mark, and pin and keys form.
    row(
        Act::MemoryDetail,
        SettingsMemory,
        "detail",
        &["enter"],
        "why is this here",
    ),
    row(
        Act::MemoryReconfirm,
        SettingsMemory,
        "reconfirm",
        &["c"],
        "re-confirm",
    ),
    row(
        Act::MemoryTrust,
        SettingsMemory,
        "trust",
        &["t"],
        "trust/untrust",
    ),
    row(
        Act::MemoryFacts,
        SettingsMemory,
        "pin",
        &["p"],
        "pin and keys",
    ),
    // [settings.documents]: the Hierarchy owner documents pane's own acts (MOD-147 M3 D9); its
    // new and back are the common ones, as the memory pane's are.
    row(
        Act::DocumentsView,
        SettingsDocuments,
        "view",
        &["enter"],
        "view",
    ),
    row(
        Act::DocumentsNewVersion,
        SettingsDocuments,
        "new_version",
        &["v"],
        "new version",
    ),
    // [graph_editor]: the graph editor's canvas, connect mode and forms (MOD-141 D12).
    row(Act::GraphEditorAdd, GraphEditor, "add", &["a"], "add step"),
    row(
        Act::GraphEditorEdit,
        GraphEditor,
        "edit",
        &["e", "enter"],
        "edit",
    ),
    row(
        Act::GraphEditorDelete,
        GraphEditor,
        "delete",
        &["x"],
        "delete step",
    ),
    row(
        Act::GraphEditorConnect,
        GraphEditor,
        "connect",
        &["c"],
        "connect",
    ),
    row(
        Act::GraphEditorOpenLinks,
        GraphEditor,
        "open_links",
        &["i"],
        "links",
    ),
    row(
        Act::GraphEditorUndo,
        GraphEditor,
        "undo",
        &["u", "ctrl-z"],
        "undo",
    ),
    row(
        Act::GraphEditorRedo,
        GraphEditor,
        "redo",
        &["U", "ctrl-r"],
        "redo",
    ),
    row(
        Act::GraphEditorZoomIn,
        GraphEditor,
        "zoom_in",
        &["+"],
        "zoom in",
    ),
    row(
        Act::GraphEditorZoomOut,
        GraphEditor,
        "zoom_out",
        &["-"],
        "zoom out",
    ),
    row(Act::GraphEditorFit, GraphEditor, "zoom_fit", &["="], "fit"),
    row(
        Act::GraphEditorLeft,
        GraphEditor,
        "left",
        &["left", "h"],
        "select left",
    ),
    row(
        Act::GraphEditorDown,
        GraphEditor,
        "down",
        &["down", "j"],
        "select down",
    ),
    row(
        Act::GraphEditorUp,
        GraphEditor,
        "up",
        &["up", "k"],
        "select up",
    ),
    row(
        Act::GraphEditorRight,
        GraphEditor,
        "right",
        &["right", "l"],
        "select right",
    ),
    row(
        Act::GraphEditorClose,
        GraphEditor,
        "close",
        &["esc"],
        "close",
    ),
    row(
        Act::GraphEditorCandidateAdd,
        GraphEditor,
        "candidate_add",
        &["alt-n"],
        "add agent or part",
    ),
    row(
        Act::GraphEditorCandidateRemove,
        GraphEditor,
        "candidate_remove",
        &["alt-d"],
        "remove agent or part",
    ),
    row(
        Act::GraphEditorCandidateUp,
        GraphEditor,
        "candidate_up",
        &["alt-up"],
        "agent or part up",
    ),
    row(
        Act::GraphEditorCandidateDown,
        GraphEditor,
        "candidate_down",
        &["alt-down"],
        "agent or part down",
    ),
    // MOD-141 M2 D14: the step form opens the focused part of a divide step.
    row(
        Act::GraphEditorOpenPart,
        GraphEditor,
        "open_part",
        &["alt-e"],
        "edit part",
    ),
    // [graph_editor.links]: the graph editor's links list (MOD-141 D12).
    row(
        Act::LinksEdit,
        GraphEditorLinks,
        "edit",
        &["e", "enter"],
        "edit link",
    ),
    row(
        Act::LinksDelete,
        GraphEditorLinks,
        "delete",
        &["x", "d"],
        "delete link",
    ),
    row(Act::LinksClose, GraphEditorLinks, "close", &["esc"], "back"),
    // [concepts]: all in capture, the query field types every printable chord.
    // concepts_search.rs:295.
    capture_row(
        Act::ConceptsDecisions,
        Concepts,
        "decisions",
        &["ctrl-d"],
        "decisions only",
    ),
    // concepts_search.rs:299.
    capture_row(
        Act::ConceptsProject,
        Concepts,
        "project",
        &["ctrl-p"],
        "cycle project scope",
    ),
    // concepts_search.rs:303.
    capture_row(
        Act::ConceptsReindex,
        Concepts,
        "reindex",
        &["ctrl-r"],
        "re-index scope",
    ),
    // concepts_search.rs:315.
    capture_row(Act::ConceptsUp, Concepts, "up", &["up"], "previous hit"),
    // concepts_search.rs:319.
    capture_row(Act::ConceptsDown, Concepts, "down", &["down"], "next hit"),
    // concepts_search.rs: on_key, the cause row of a failed search (MOD-160 D7).
    capture_row(
        Act::ConceptsWhy,
        Concepts,
        "why",
        &["ctrl-e"],
        "why search is unavailable",
    ),
    // [workspaces] (MOD-116 M1 D10): the Workspaces tab, in the retired switcher's slot.
    // `j`/`k`/`g`/`G`/`enter` are `list.*`. ui/tabs/workspaces/mod.rs: on_key.
    row(
        Act::WorkspacesOpen,
        Workspaces,
        "open",
        &["o"],
        "open workspace",
    ),
    // MOD-116 M2 D6: ui/tabs/workspaces/mod.rs: on_key, each through a question.
    row(Act::WorkspacesStop, Workspaces, "stop", &["s"], "stop runs"),
    row(
        Act::WorkspacesResume,
        Workspaces,
        "resume",
        &["r"],
        "resume runs",
    ),
    // MOD-116 M3 D1: ui/tabs/workspaces/mod.rs: on_key, the chooser or the workspace form;
    // MOD-117 M2 D14: on the components sub-tab, the add-component wizard.
    row(
        Act::WorkspacesNew,
        Workspaces,
        "new",
        &["N"],
        "new workspace, project or component",
    ),
    // MOD-116 M3 D9: ui/tabs/workspaces/mod.rs: on_key, the target picker.
    row(
        Act::WorkspacesTarget,
        Workspaces,
        "target",
        &["T"],
        "default target",
    ),
    // MOD-117 M2 D15: ui/tabs/workspaces/components.rs: on_act, the components sub-tab's
    // cursor and a project's use.
    row(
        Act::WorkspacesNextComponent,
        Workspaces,
        "next_component",
        &["J"],
        "next component",
    ),
    row(
        Act::WorkspacesPrevComponent,
        Workspaces,
        "prev_component",
        &["K"],
        "previous component",
    ),
    row(Act::WorkspacesUse, Workspaces, "use", &["u"], "cycle use"),
    // MOD-117 M2 D14: ui/tabs/workspaces/wizard.rs: on_key, the wizard's catalogue update.
    row(
        Act::WorkspacesUpdateCatalogue,
        Workspaces,
        "update_catalogue",
        &["U"],
        "update catalogue",
    ),
    // MOD-117 M3 D14: ui/tabs/workspaces/components.rs: on_act, start or stop the selected
    // component's instance.
    row(
        Act::WorkspacesStartStop,
        Workspaces,
        "start_stop",
        &["space"],
        "start or stop the component",
    ),
    // [waiting]
    // waiting_list.rs:284.
    row(Act::WaitingOpen, Waiting, "open", &["enter"], "open step"),
    // [skills]: the verbs Library and Templates share (MOD-67 M4 D2), one row each, so
    // `[skills.library]` and `[skills.templates]` may override them per view.
    // skills/mod.rs: the cycle through the views (D2, MOD-127 M2 T8): `switch_view` forward,
    // `prev_view` back (R3: the pre-M2 `h`, `[` and `shift-left` went back).
    // MOD-115 M2 T6: the shift arrows, as on `pane.next_subtab`.
    row(
        Act::SkillsSwitchView,
        Skills,
        "switch_view",
        &["l", "]", "shift-right"],
        "next view",
    )
    .since(2),
    row(
        Act::SkillsPrevView,
        Skills,
        "prev_view",
        &["h", "[", "shift-left"],
        "previous view",
    )
    .since(2),
    // library.rs:762, :799, templates.rs:576, :616 (`','`).
    row(
        Act::SkillsPrevVersion,
        Skills,
        "prev_version",
        &[","],
        "older version",
    ),
    // The same arms (`'.'`).
    row(
        Act::SkillsNextVersion,
        Skills,
        "next_version",
        &["."],
        "newer version",
    ),
    // library.rs:816, templates.rs:626.
    row(Act::SkillsBase, Skills, "base", &["b"], "diff base"),
    // library.rs:823, templates.rs:630.
    row(Act::SkillsDiff, Skills, "diff", &["d"], "diff"),
    // library.rs:843, templates.rs:657: browse `E`; the editor's `ctrl-e` is
    // `form.external_editor`.
    row(
        Act::SkillsEditExternally,
        Skills,
        "edit_externally",
        &["E"],
        "edit in $EDITOR",
    ),
    // library.rs:1080, templates.rs:741 (MOD-55): offered inside the editors.
    capture_row(
        Act::SkillsAskAgent,
        Skills,
        "ask_agent",
        &["ctrl-g"],
        "ask agent",
    ),
    // skills/tools.rs (MOD-128 M1 D11): the Tools view's switch on the cursor row and its
    // project cycle. `p` is also `layout.next_preset`'s: the view's own letter wins there
    // (`SHADOWING`, MOD-115 M2 D4a).
    row(
        Act::SkillsToolsToggle,
        Skills,
        "tools_toggle",
        &["space"],
        "switch on or off",
    ),
    row(
        Act::SkillsToolsProject,
        Skills,
        "tools_project",
        &["p"],
        "next project",
    ),
    // skills/tools.rs (MOD-128 M2 D10): the readiness refresh; `t` is free in the Tools stack.
    row(
        Act::SkillsToolsProbe,
        Skills,
        "tools_probe",
        &["t"],
        "refresh readiness",
    ),
    // [skills.library]
    // library.rs:753.
    row(
        Act::LibraryImport,
        SkillsLibrary,
        "import",
        &["I"],
        "import",
    ),
    // library.rs:854 (`'i'`).
    row(Act::LibraryInfo, SkillsLibrary, "info", &["i"], "rename"),
    // library.rs:863 opens the pane, attach.rs:399 (`a`) closes it: the same toggle.
    row(
        Act::LibraryAttach,
        SkillsLibrary,
        "attach",
        &["a"],
        "attachments",
    ),
    // [skills.templates]
    // templates.rs:643.
    row(
        Act::TemplatesDiffDefault,
        SkillsTemplates,
        "diff_default",
        &["D"],
        "diff default",
    ),
    // [skills.attach]
    // attach.rs:368 (browse: edit the row), :562 (picker: insert the repo).
    row(
        Act::AttachChoose,
        SkillsAttach,
        "choose",
        &["enter"],
        "choose row",
    ),
    // attach.rs:379.
    row(Act::AttachDetach, SkillsAttach, "detach", &["x"], "detach"),
    // attach.rs:476: in the form, beside its text fields.
    capture_row(
        Act::AttachRepo,
        SkillsAttach,
        "repo",
        &["ctrl-r"],
        "repo picker",
    ),
    // [skills.help]: the editors' agent help (MOD-55). Its discard is `confirm.no`.
    // agent_help.rs:328 (`Up`): in the prompt, beside its text field.
    capture_row(
        Act::SkillsHelpPrevAgent,
        SkillsHelp,
        "prev_agent",
        &["up"],
        "previous agent",
    ),
    // agent_help.rs:328 (`Down`).
    capture_row(
        Act::SkillsHelpNextAgent,
        SkillsHelp,
        "next_agent",
        &["down"],
        "next agent",
    ),
    // agent_help.rs:294, and :308's `Enter`.
    row(
        Act::SkillsHelpAccept,
        SkillsHelp,
        "accept",
        &["enter", "y"],
        "accept",
    ),
    // agent_help.rs:273, :280.
    row(
        Act::SkillsHelpCancel,
        SkillsHelp,
        "cancel",
        &["esc"],
        "cancel the turn",
    ),
    // [requirements]
    // workspaces/requirements/mod.rs (`'a'`).
    row(
        Act::RequirementsNewArea,
        Requirements,
        "new_area",
        &["a"],
        "new area",
    ),
    // workspaces/requirements/mod.rs (`'e'`).
    row(
        Act::RequirementsAmend,
        Requirements,
        "amend",
        &["e"],
        "amend",
    ),
    // workspaces/requirements/mod.rs (`'W'`).
    row(
        Act::RequirementsWithdraw,
        Requirements,
        "withdraw",
        &["W"],
        "withdraw",
    ),
    // workspaces/requirements/mod.rs.
    row(
        Act::RequirementsFilter,
        Requirements,
        "filter",
        &["/"],
        "filter",
    ),
    // MOD-118 M1 D9: workspaces/requirements/mod.rs, `Enter` on a link row of the sub-tab's tree;
    // shares `enter` with `list.fold` (`STATE_GUARDED`).
    row(
        Act::RequirementsOpen,
        Requirements,
        "open",
        &["enter"],
        "go to",
    ),
    // MOD-118 M2 D8: workspaces/requirements/mod.rs, `v` turns the sub-tab between its tree and
    // its graph, with either pane focused.
    row(
        Act::RequirementsToggleView,
        Requirements,
        "toggle_view",
        &["v"],
        "tree / graph",
    ),
    // MOD-118 M3 D16: workspaces/requirements/mod.rs, `N` (and `n`) opens the new-requirement
    // modal (`requirements/new.rs`).
    row(
        Act::RequirementsNew,
        Requirements,
        "new",
        &["N", "n"],
        "new requirement",
    ),
    // MOD-115 M2 D7: requirements/forms.rs:325-333, the priority's `m`/`l` (once `FIXED`).
    row(
        Act::RequirementsPriorityMust,
        Requirements,
        "priority_must",
        &["m"],
        "priority must",
    )
    .since(2),
    row(
        Act::RequirementsPriorityLater,
        Requirements,
        "priority_later",
        &["l"],
        "priority later",
    )
    .since(2),
    // [backlog]: the Backlog tab's own verbs (MOD-67 M5 D1), one row each, so each sub-tab's
    // table may override them; every Backlog browse stack carries this layer.
    // backlog/mod.rs:784 (the pane's `Enter`: runs.rs:1711 replays) and backlog/mod.rs:820 (the
    // miss, MOD-67 M5 D6): offered on every sub-tab, so the miss fires from each.
    row(
        Act::BacklogReplay,
        Backlog,
        "replay",
        &["enter"],
        "replay step",
    ),
    // backlog/mod.rs:797.
    row(
        Act::BacklogOpenGraph,
        Backlog,
        "open_graph",
        &["m"],
        "open graph",
    ),
    // backlog/mod.rs:800.
    row(Act::BacklogOpenFilter, Backlog, "filter", &["f"], "filter"),
    // backlog/mod.rs:803.
    row(
        Act::BacklogClearFilter,
        Backlog,
        "clear_filter",
        &["F"],
        "clear filter",
    ),
    // backlog/mod.rs:810: `N`, not `common.new`'s `n` (MOD-67 M5 D2).
    row(Act::BacklogNewItem, Backlog, "new_item", &["N"], "new item"),
    // backlog/mod.rs:814.
    row(
        Act::BacklogQueue,
        Backlog,
        "queue",
        &["Q"],
        "queue / dequeue",
    ),
    // backlog/mod.rs:815.
    row(
        Act::BacklogPauseQueue,
        Backlog,
        "pause_queue",
        &["P"],
        "pause / resume queue",
    ),
    // [backlog.runs]
    // runs.rs:1701 (ANA-26 §6.2: `J` is the step cursor here, not `pane.scroll_down`).
    row(
        Act::RunsNextStep,
        BacklogRuns,
        "next_step",
        &["J"],
        "next step",
    ),
    // runs.rs:1705.
    row(
        Act::RunsPrevStep,
        BacklogRuns,
        "prev_step",
        &["K"],
        "previous step",
    ),
    // runs.rs:1725 -> :888 (`RunsTab::on_key` hands every verb to `action`).
    row(Act::RunsApprove, BacklogRuns, "approve", &["a"], "approve"),
    // runs.rs:895.
    row(Act::RunsReject, BacklogRuns, "reject", &["x"], "reject"),
    // runs.rs:902.
    row(Act::RunsRetry, BacklogRuns, "retry", &["r"], "retry step"),
    // runs.rs:905.
    row(
        Act::RunsPromote,
        BacklogRuns,
        "promote",
        &["p"],
        "promote to chat",
    ),
    // runs.rs:908.
    row(
        Act::RunsSelect,
        BacklogRuns,
        "select",
        &["s"],
        "select winner",
    ),
    // runs.rs:916.
    row(
        Act::RunsAccept,
        BacklogRuns,
        "accept",
        &["A"],
        "accept output",
    ),
    // runs.rs:924.
    row(Act::RunsOpen, BacklogRuns, "open", &["o"], "open output"),
    // runs.rs:848, :864.
    row(
        Act::RunsCancelRun,
        BacklogRuns,
        "cancel_run",
        &["c"],
        "cancel run",
    ),
    // runs.rs:848, :867.
    row(
        Act::RunsCleanup,
        BacklogRuns,
        "cleanup",
        &["T"],
        "retry cleanup",
    ),
    // runs.rs:828.
    row(Act::RunsUnblock, BacklogRuns, "unblock", &["u"], "unblock"),
    // MOD-132 M3: `b` brings the branch home; runs.rs `collect`.
    row(
        Act::RunsCollect,
        BacklogRuns,
        "collect",
        &["b"],
        "collect branch",
    ),
    // runs.rs:833.
    row(
        Act::RunsStartRun,
        BacklogRuns,
        "start_run",
        &["R"],
        "start run",
    ),
    // MOD-43 M1 P11: `O` picks the box the run goes to; runs.rs `run_on`.
    row(
        Act::RunsStartOn,
        BacklogRuns,
        "start_run_on",
        &["O"],
        "run on box",
    ),
    // runs.rs:842.
    row(
        Act::RunsCloseOut,
        BacklogRuns,
        "close_out",
        &["C"],
        "close out",
    ),
    // runs.rs: the checklist's key (MOD-136 M3 D2's re-ask).
    row(
        Act::RunsAskCoordinator,
        BacklogRuns,
        "ask_coordinator",
        &["t"],
        "ask coordinator",
    ),
    // runs.rs:819.
    row(
        Act::RunsFollowUp,
        BacklogRuns,
        "follow_up",
        &["i"],
        "follow up",
    ),
    // runs.rs:1715.
    row(
        Act::RunsToggleView,
        BacklogRuns,
        "toggle_view",
        &["v"],
        "list / flow",
    ),
    // runs.rs:1716.
    row(Act::RunsZoomIn, BacklogRuns, "zoom_in", &["+"], "zoom in"),
    // runs.rs:1717.
    row(
        Act::RunsZoomOut,
        BacklogRuns,
        "zoom_out",
        &["-"],
        "zoom out",
    ),
    // runs.rs:1718.
    row(
        Act::RunsZoomFit,
        BacklogRuns,
        "zoom_fit",
        &["="],
        "fit the run",
    ),
    // [backlog.graph]
    // graph.rs:704.
    row(
        Act::GraphNextRow,
        BacklogGraph,
        "next_row",
        &["J"],
        "next row",
    ),
    // graph.rs:705.
    row(
        Act::GraphPrevRow,
        BacklogGraph,
        "prev_row",
        &["K"],
        "previous row",
    ),
    // graph.rs:708.
    row(Act::GraphDeeper, BacklogGraph, "deeper", &["+"], "deeper"),
    // graph.rs:711.
    row(
        Act::GraphShallower,
        BacklogGraph,
        "shallower",
        &["-"],
        "shallower",
    ),
    // graph.rs:712 (MOD-67 M5 PA-2): always consumes `Enter`, so it shadows
    // `backlog.replay` (`SHADOWING`).
    row(
        Act::GraphReroot,
        BacklogGraph,
        "reroot",
        &["enter"],
        "re-root",
    ),
    // [backlog.docs]
    // documents.rs:461.
    row(
        Act::DocsNextRow,
        BacklogDocs,
        "next_row",
        &["J"],
        "next row",
    ),
    // documents.rs:462.
    row(
        Act::DocsPrevRow,
        BacklogDocs,
        "prev_row",
        &["K"],
        "previous row",
    ),
    // documents.rs:463.
    row(Act::DocsAdd, BacklogDocs, "add", &["a"], "new document"),
    // documents.rs:465.
    row(
        Act::DocsNewVersion,
        BacklogDocs,
        "new_version",
        &["v"],
        "new version",
    ),
    // [backlog.notes]
    // notes.rs:306.
    row(Act::NotesAdd, BacklogNotes, "add", &["a"], "add note"),
    // [backlog.prompt]
    // prompt.rs:358 (MOD-67 M5 PA-1).
    row(
        Act::PromptNextTemplate,
        BacklogPrompt,
        "next_template",
        &["n"],
        "next template",
    ),
    // prompt.rs:359.
    row(
        Act::PromptPrevTemplate,
        BacklogPrompt,
        "prev_template",
        &["p"],
        "previous template",
    ),
    // [backlog.reqs]
    // detail/requirements.rs:543, :381 (the picker's `J`).
    row(
        Act::ReqsNextRow,
        BacklogReqs,
        "next_row",
        &["J"],
        "next row",
    ),
    // detail/requirements.rs:544, :384.
    row(
        Act::ReqsPrevRow,
        BacklogReqs,
        "prev_row",
        &["K"],
        "previous row",
    ),
    // detail/requirements.rs:545.
    row(
        Act::ReqsReconfirm,
        BacklogReqs,
        "reconfirm",
        &["r"],
        "reconfirm",
    ),
    // detail/requirements.rs:546.
    row(Act::ReqsCite, BacklogReqs, "cite", &["c"], "cite"),
    // detail/requirements.rs:547.
    row(Act::ReqsUncite, BacklogReqs, "uncite", &["u"], "uncite"),
    // detail/requirements.rs:387.
    row(Act::ReqsPick, BacklogReqs, "pick", &["enter"], "pick"),
    // detail/requirements.rs:325.
    row(
        Act::ReqsAddresses,
        BacklogReqs,
        "addresses",
        &["a"],
        "addresses",
    ),
    // detail/requirements.rs:325 (`v`).
    row(
        Act::ReqsReserves,
        BacklogReqs,
        "reserves",
        &["v"],
        "reserves",
    ),
    // [backlog.filter_form]
    // filter.rs:266 (`'j'`; `Down` and `Tab` are `form.next_field`, `VIEW_DEFAULTS`).
    row(
        Act::FilterNextRow,
        BacklogFilter,
        "next_row",
        &["j"],
        "next row",
    ),
    // filter.rs:267.
    row(
        Act::FilterPrevRow,
        BacklogFilter,
        "prev_row",
        &["k"],
        "previous row",
    ),
    // filter.rs:268: clears the whole draft (a form verb, not an option's value).
    row(Act::FilterClear, BacklogFilter, "clear", &["x"], "clear"),
    // [backlog.item]
    // divergence.rs:250.
    row(
        Act::ItemTheirs,
        BacklogItem,
        "theirs",
        &["t", "T"],
        "theirs wins",
    ),
    // divergence.rs:251.
    row(Act::ItemMine, BacklogItem, "mine", &["m", "M"], "mine wins"),
    // divergence.rs:252.
    row(
        Act::ItemSwitchDiff,
        BacklogItem,
        "switch_diff",
        &["tab", "backtab"],
        "body/paths",
    ),
    // MOD-112 M5 D12: item_form.rs, the form open on a draft; offered while its fields capture.
    capture_row(
        Act::DraftReject,
        BacklogItem,
        "reject_draft",
        &["ctrl-r"],
        "reject draft",
    ),
    // [chat]
    // chat/mod.rs:598.
    row(
        Act::ChatCompose,
        Chat,
        "compose",
        &["i", "enter"],
        "compose",
    ),
    // chat/mod.rs:604.
    row(Act::ChatNextAgent, Chat, "next_agent", &["a"], "next agent"),
    // chat/mod.rs: on_key (MOD-136 M3 D7).
    row(
        Act::ChatCoordinator,
        Chat,
        "coordinator",
        &["c"],
        "coordinator",
    ),
    // chat/mod.rs:608.
    row(Act::ChatEnd, Chat, "end", &["esc"], "end chat (twice)"),
    // transcript.rs:492.
    row(Act::ChatThoughts, Chat, "thoughts", &["t"], "thoughts"),
    // transcript.rs:484: no Chat stack offers `list.top`, so the name is the view's.
    row(Act::ChatTop, Chat, "top", &["g"], "top"),
    // transcript.rs:488.
    row(Act::ChatBottom, Chat, "bottom", &["G"], "bottom"),
    // [logs] (MOD-122 D4). `j`/`k`/`g` are `list.*`; `G` is the view's, as `chat.bottom` is.
    // logs/mod.rs: on_key.
    row(Act::LogsLevel, Logs, "level", &["v"], "minimum level"),
    row(Act::LogsFollow, Logs, "follow", &["F"], "follow"),
    row(Act::LogsBottom, Logs, "bottom", &["G"], "newest"),
    // [activity] (MOD-122 M3 D10): the shell's activity panel. `j`/`k`/`g`/`G` are `list.*`.
    // ui/shell/activity.rs: on_act.
    row(
        Act::ActivityOpen,
        Activity,
        "open",
        &["enter"],
        "open the item or chat",
    ),
    row(
        Act::ActivityFilter,
        Activity,
        "filter",
        &["f"],
        "all workspaces \u{b7} needs you \u{b7} failures \u{b7} this workspace",
    ),
    // [queue]: the queue overlay (MOD-67 M6 D2). `j`/`k` are `list.down`/`up`, `Esc` is
    // `overlay.close`, `?` is `global.help`.
    // queue.rs:450.
    row(Act::QueueMoveDown, Queue, "move_down", &["J"], "move down"),
    // queue.rs:451.
    row(Act::QueueMoveUp, Queue, "move_up", &["K"], "move up"),
    // queue.rs:455-466.
    row(Act::QueuePause, Queue, "pause", &["P"], "pause / resume"),
    // queue.rs:467-473.
    row(Act::QueueDequeue, Queue, "dequeue", &["Q"], "dequeue"),
    // queue.rs:474.
    row(Act::QueueOpen, Queue, "open", &["enter"], "open"),
    // [picker]: the directory picker (MOD-67 M6 D3). `j`/`k` are `list.down`/`up`, `Esc` is
    // `common.back` (PA-10).
    // path_picker.rs:151-154.
    row(
        Act::PickerOpen,
        Picker,
        "open",
        &["enter", "l"],
        "open directory",
    ),
    // path_picker.rs:155-167. Not `up`: that would hide the inherited `list.up` (PA-10).
    row(
        Act::PickerParent,
        Picker,
        "parent",
        &["h", "backspace"],
        "parent directory",
    ),
    // path_picker.rs:168-170.
    row(Act::PickerChoose, Picker, "choose", &["s"], "choose"),
    // path_picker.rs:171-173.
    row(
        Act::PickerChooseDir,
        Picker,
        "choose_dir",
        &["S"],
        "choose this directory",
    ),
    // path_picker.rs:174-177.
    row(Act::PickerGoTo, Picker, "go_to", &["/"], "go to path"),
    // path_picker.rs:178-181.
    row(Act::PickerHidden, Picker, "hidden", &["."], "show hidden"),
    // [layout]: MOD-115 M2 D2/D4, the list + detail tabs' layout (B1: its own context, only in
    // the list + detail browse stacks). `p`/`P` give way to a view's own letter (D4a,
    // `SHADOWING`); `<`/`>` need no AltGr on IT/DE/FR keyboards; `{`/`}` do on IT, so the ctrl
    // arrows are the AltGr-free default.
    row(
        Act::LayoutNextPreset,
        Layout,
        "next_preset",
        &["p"],
        "next layout",
    )
    .since(2),
    row(
        Act::LayoutPrevPreset,
        Layout,
        "prev_preset",
        &["P"],
        "previous layout",
    )
    .since(2),
    row(
        Act::LayoutGrowList,
        Layout,
        "grow_list",
        &[">"],
        "wider list",
    )
    .since(2),
    row(
        Act::LayoutShrinkList,
        Layout,
        "shrink_list",
        &["<"],
        "narrower list",
    )
    .since(2),
    row(
        Act::LayoutGrowActivity,
        Layout,
        "grow_activity",
        &["}", "ctrl-down"],
        "larger activity",
    )
    .since(2),
    row(
        Act::LayoutShrinkActivity,
        Layout,
        "shrink_activity",
        &["{", "ctrl-up"],
        "smaller activity",
    )
    .since(2),
    row(
        Act::LayoutToggleList,
        Layout,
        "toggle_list",
        &["f2", "alt-1"],
        "show/hide list",
    )
    .since(2),
    row(
        Act::LayoutToggleActivity,
        Layout,
        "toggle_activity",
        &["f3", "alt-2"],
        "show/hide activity",
    )
    .since(2),
    row(Act::LayoutZoom, Layout, "zoom", &["z"], "zoom").since(2),
    // [history]: MOD-115 M2 D5. A capturing field keeps `backspace` (no capturing stack has
    // the layer, B1); the directory picker keeps it as `picker.parent`.
    row(
        Act::HistoryBack,
        History,
        "back",
        &["backspace", "alt-left"],
        "back",
    )
    .since(2),
    row(
        Act::HistoryForward,
        History,
        "forward",
        &["alt-right"],
        "forward",
    )
    .since(2),
    // [leave]: MOD-115 M2 D6, the leave dialog. The second `ctrl-c` leaves (R-TUI-18).
    row(
        Act::LeaveConfirm,
        Leave,
        "confirm",
        &["enter", "ctrl-c"],
        "leave",
    )
    .since(2),
    row(Act::LeaveStay, Leave, "stay", &["esc", "n"], "stay").since(2),
    // MOD-116 M2 D9: stop every live workspace gracefully first, then leave.
    row(
        Act::LeaveStop,
        Leave,
        "stop",
        &["S"],
        "stop gracefully first",
    ),
    // [field]: MOD-115 M2 D7, a text field's editing keys: the `TextField`, `TextArea` and
    // `Composer` literals (text_field.rs, text_area.rs:236-239). All named keys, so in capture.
    capture_row(Act::FieldSubmit, Field, "submit", &["enter"], "submit").since(2),
    capture_row(Act::FieldCancel, Field, "cancel", &["esc"], "cancel").since(2),
    capture_row(Act::FieldLeft, Field, "left", &["left"], "cursor left").since(2),
    capture_row(Act::FieldRight, Field, "right", &["right"], "cursor right").since(2),
    capture_row(Act::FieldHome, Field, "home", &["home"], "line start").since(2),
    capture_row(Act::FieldEnd, Field, "end", &["end"], "line end").since(2),
    capture_row(
        Act::FieldDeleteBack,
        Field,
        "delete_back",
        &["backspace"],
        "delete back",
    )
    .since(2),
    capture_row(
        Act::FieldDeleteForward,
        Field,
        "delete_forward",
        &["delete"],
        "delete forward",
    )
    .since(2),
    capture_row(Act::FieldLineUp, Field, "line_up", &["up"], "line up").since(2),
    capture_row(
        Act::FieldLineDown,
        Field,
        "line_down",
        &["down"],
        "line down",
    )
    .since(2),
    capture_row(Act::FieldPageUp, Field, "page_up", &["pgup"], "page up").since(2),
    capture_row(
        Act::FieldPageDown,
        Field,
        "page_down",
        &["pgdn"],
        "page down",
    )
    .since(2),
    // [choice]: MOD-115 M2 D7, a choice field's value keys (filter.rs:254-258,
    // item_form.rs:753-759, runs.rs:1126-1127, attach.rs:271). Printable, so view-resolved.
    row(
        Act::ChoicePrev,
        Choice,
        "prev",
        &["left", "h"],
        "previous option",
    )
    .since(2),
    row(
        Act::ChoiceNext,
        Choice,
        "next",
        &["right", "l"],
        "next option",
    )
    .since(2),
    row(Act::ChoiceToggle, Choice, "toggle", &["space"], "toggle").since(2),
    // [answer]: MOD-115 M2 D7, a parked request's options (runs.rs:1669-1675,
    // chat/mod.rs:603-611). One help label, so the `?` box merges them into `1-9 answer`.
    row(Act::AnswerOption1, Answer, "option_1", &["1"], "answer").since(2),
    row(Act::AnswerOption2, Answer, "option_2", &["2"], "answer").since(2),
    row(Act::AnswerOption3, Answer, "option_3", &["3"], "answer").since(2),
    row(Act::AnswerOption4, Answer, "option_4", &["4"], "answer").since(2),
    row(Act::AnswerOption5, Answer, "option_5", &["5"], "answer").since(2),
    row(Act::AnswerOption6, Answer, "option_6", &["6"], "answer").since(2),
    row(Act::AnswerOption7, Answer, "option_7", &["7"], "answer").since(2),
    row(Act::AnswerOption8, Answer, "option_8", &["8"], "answer").since(2),
    row(Act::AnswerOption9, Answer, "option_9", &["9"], "answer").since(2),
    // [compose]: MOD-118 M3 D16, the compose modal (`ui/kit/compose.rs`) and its subjects. The
    // scope picker's arrows, `tab` and the size keys work while describing, beside the text
    // field (capture rows); describe submits with `field.submit` and closes with
    // `field.cancel`. Every compose stack ends `MODAL`, so the pane and layout keys never meet
    // the `ctrl` arrows.
    capture_row(
        Act::ComposeScopePrev,
        Compose,
        "scope_prev",
        &["up"],
        "previous scope",
    ),
    capture_row(
        Act::ComposeScopeNext,
        Compose,
        "scope_next",
        &["down"],
        "next scope",
    ),
    capture_row(
        Act::ComposeTalk,
        Compose,
        "talk",
        &["tab"],
        "talk it through",
    ),
    capture_row(
        Act::ComposeGrowWidth,
        Compose,
        "grow_width",
        &["ctrl-right"],
        "wider",
    ),
    capture_row(
        Act::ComposeShrinkWidth,
        Compose,
        "shrink_width",
        &["ctrl-left"],
        "narrower",
    ),
    capture_row(
        Act::ComposeGrowHeight,
        Compose,
        "grow_height",
        &["ctrl-down"],
        "taller",
    ),
    capture_row(
        Act::ComposeShrinkHeight,
        Compose,
        "shrink_height",
        &["ctrl-up"],
        "shorter",
    ),
    capture_row(
        Act::ComposeMaximise,
        Compose,
        "maximise",
        &["f11"],
        "maximise",
    ),
    row(Act::ComposeRewrite, Compose, "rewrite", &["r"], "rewrite"),
    row(Act::ComposeEdit, Compose, "edit", &["e"], "edit"),
    row(Act::ComposeRefines, Compose, "refines", &["p"], "refines"),
    row(Act::ComposeArea, Compose, "area", &["a"], "area"),
    row(Act::ComposeKeep, Compose, "keep", &["space"], "keep/drop"),
    row(Act::ComposeCreate, Compose, "create", &["enter"], "create"),
    row(Act::ComposeCancel, Compose, "cancel", &["esc"], "cancel"),
];

/// Extra default chords a view adds to a shared act, on top of whatever the shared row resolves
/// to (MOD-67 M3 PA-1). `Keys` derives the view's row after the key file is merged; an explicit
/// `[<view>] <name>` line replaces it. Order: `Context::ALL`, then `Act` order. Each row cites
/// the arm it mirrors.
pub static VIEW_DEFAULTS: &[(Context, Act, &[&str])] = &[
    // agents.rs:2166, :2170: the create/edit and paths forms also move on `Down`/`Up`.
    (SettingsAgents, Act::FormNextField, &["down"]),
    (SettingsAgents, Act::FormPrevField, &["up"]),
    // hierarchy.rs:866, :870.
    (SettingsHierarchy, Act::FormNextField, &["down"]),
    (SettingsHierarchy, Act::FormPrevField, &["up"]),
    // kinds.rs:773, :777.
    (SettingsKinds, Act::FormNextField, &["down"]),
    (SettingsKinds, Act::FormPrevField, &["up"]),
    // personas.rs:1576, :1580.
    (SettingsPersonas, Act::FormNextField, &["down"]),
    (SettingsPersonas, Act::FormPrevField, &["up"]),
    // personas.rs:841: the import report also closes on `Enter`.
    (SettingsPersonas, Act::Back, &["enter"]),
    // secrets.rs:674, :675.
    (SettingsSecrets, Act::FormNextField, &["down"]),
    (SettingsSecrets, Act::FormPrevField, &["up"]),
    // queue.rs:617: `Enter` edits too.
    (Context::SettingsQueue, Act::Edit, &["enter"]),
    // MOD-44 M3 P43: the Targets add form moves on `Down`/`Up`, as every Settings form does.
    (SettingsTargets, Act::FormNextField, &["down"]),
    (SettingsTargets, Act::FormPrevField, &["up"]),
    // MOD-163 D22: the memory form moves on `Down`/`Up`, as every Settings form does.
    (SettingsMemory, Act::FormNextField, &["down"]),
    (SettingsMemory, Act::FormPrevField, &["up"]),
    // MOD-147 M3 D9: the documents body view scrolls on `j`/`k` (the Runs document view's
    // keys), and its form moves on `Down`/`Up`, as every Settings form does.
    (SettingsDocuments, Act::PaneScrollDown, &["j"]),
    (SettingsDocuments, Act::PaneScrollUp, &["k"]),
    (SettingsDocuments, Act::FormNextField, &["down"]),
    (SettingsDocuments, Act::FormPrevField, &["up"]),
    // MOD-141 D12: the graph editor's forms move on `Down`/`Up`, as every Settings form does.
    (GraphEditor, Act::FormNextField, &["down"]),
    (GraphEditor, Act::FormPrevField, &["up"]),
    // MOD-116 M2 D6: ui/tabs/workspaces/mod.rs: on_key: `Enter` answers a stop or resume
    // question yes, as `y` does.
    (Workspaces, Act::ConfirmYes, &["enter"]),
    // MOD-116 M3 D14: the tab's forms move on `Down`/`Up`, as every Settings form does.
    (Workspaces, Act::FormNextField, &["down"]),
    (Workspaces, Act::FormPrevField, &["up"]),
    // migration_prompt.rs:92, :97: the capitals answer too.
    (Context::Migration, Act::ConfirmYes, &["Y"]),
    (Context::Migration, Act::ConfirmNo, &["N"]),
    // library.rs:1018: the rename form also moves on `Down`/`Up` (MOD-67 M4 §3.3).
    (SkillsLibrary, Act::FormNextField, &["down"]),
    (SkillsLibrary, Act::FormPrevField, &["up"]),
    // attach.rs:487, :488.
    (SkillsAttach, Act::FormNextField, &["down"]),
    (SkillsAttach, Act::FormPrevField, &["up"]),
    // requirements/forms.rs:96: the area form; every Requirements form takes the rows (§1).
    (Requirements, Act::FormNextField, &["down"]),
    (Requirements, Act::FormPrevField, &["up"]),
    // runs.rs:746, :747: the document view scrolls on `j`/`k` as on `J`/`K` (only
    // `RUNS_ARTIFACT` offers the scroll acts, so `J`/`K` stay the step cursor in browse; MOD-67
    // M5 §3.3).
    (BacklogRuns, Act::PaneScrollDown, &["j"]),
    (BacklogRuns, Act::PaneScrollUp, &["k"]),
    // compose.rs:376, :377: the kind and title rows pass `Down`/`Up`.
    (BacklogDocs, Act::FormNextField, &["down"]),
    (BacklogDocs, Act::FormPrevField, &["up"]),
    // filter.rs:262, :263.
    (BacklogFilter, Act::FormNextField, &["down"]),
    (BacklogFilter, Act::FormPrevField, &["up"]),
    // item_form.rs:664, :665 (a picker passes `Down`/`Up`, :735).
    (BacklogItem, Act::FormNextField, &["down"]),
    (BacklogItem, Act::FormPrevField, &["up"]),
];

/// Default pairs in one declared stack where the narrower act always wins (ANA-26 §7.4 step 7,
/// "shadowing"; MOD-67 D11 as amended by PA-2): allowed only for a chord that is a default of
/// both, with the first act's layer narrower. Each entry is demanded by the compiled defaults
/// (`every_allow_list_entry_is_demanded`).
pub static SHADOWING: &[(Act, Act)] = &[
    // migration_prompt.rs:97 + VIEW_DEFAULTS: `[migration] no` derives ["n", "esc", "N"], and
    // `Esc` is also overlay.close below it. Both close the prompt, nothing applied.
    (Act::ConfirmNo, Act::OverlayClose),
    // graph.rs:712: the Graph pane answers `Enter` itself (re-root), always; the Backlog's
    // replay miss never fires there (MOD-67 M5 PA-2).
    (Act::GraphReroot, Act::BacklogReplay),
    // MOD-115 M2 D4a (blueprint §1.6): a view's own letter wins over the layout's. `p` promotes
    // in Runs and is the previous template in Prompt; `P` pauses the queue on every Backlog
    // sub-tab, so there no default cycles the presets backwards.
    (Act::RunsPromote, Act::LayoutNextPreset),
    (Act::PromptPrevTemplate, Act::LayoutNextPreset),
    (Act::BacklogPauseQueue, Act::LayoutPrevPreset),
    // MOD-128 M1 D11: `p` picks the Tools view's next project.
    (Act::SkillsToolsProject, Act::LayoutNextPreset),
    // concepts_search.rs:334-335: the query field passes `Esc` (cancel) and `overlay.close`
    // closes the box: both end the search.
    (Act::FieldCancel, Act::OverlayClose),
    // requirements/forms.rs:326: on the priority `l` sets later, as today; `h` toggles.
    (Act::RequirementsPriorityLater, Act::ChoiceNext),
    // concepts_search.rs:315-319: the query is one line, so the hit cursor always wins.
    (Act::ConceptsUp, Act::FieldLineUp),
    (Act::ConceptsDown, Act::FieldLineDown),
    // agent_help.rs:328: the help prompt's arrows pick the agent.
    (Act::SkillsHelpPrevAgent, Act::FieldLineUp),
    (Act::SkillsHelpNextAgent, Act::FieldLineDown),
    // MOD-118 M3 D16: the compose modal's description arrows pick the scope, as agent help's do.
    (Act::ComposeScopePrev, Act::FieldLineUp),
    (Act::ComposeScopeNext, Act::FieldLineDown),
];

/// The version-1 defaults of every row M2 changed (MOD-115 M2 D8): each `since: 2` row that
/// existed before M2, with the defaults it had then. A version-1 key file's entry takes only an
/// M2 chord from a default: a chord listed here already met the file's entries before M2, and the
/// file loaded (or was refused) with it. A row M2 appended had no chord before.
pub static V1_DEFAULTS: &[(Act, &[&str])] = &[
    (Act::Quit, &["q"]),
    (Act::NextTab, &["tab"]),
    (Act::PrevTab, &["backtab"]),
    (Act::PaneNextSubtab, &["l", "]", "right"]),
    (Act::PanePrevSubtab, &["h", "[", "left"]),
    (Act::NextSection, &["l", "]", "right"]),
    (Act::PrevSection, &["h", "[", "left"]),
    (
        Act::SkillsSwitchView,
        &["h", "l", "[", "]", "left", "right"],
    ),
    // R3: the back half of the pre-M2 switch, now its own act.
    (Act::SkillsPrevView, &["h", "[", "left"]),
];

/// Default pairs that share a chord in one context or stack because a view accepts at most one
/// of them in any state and declines the other (ANA-26 §7.4 step 7, "state-guarded"). M2's
/// reviewed allow-list; each entry is demanded by the compiled defaults.
pub static STATE_GUARDED: &[(Act, Act)] = &[
    (Act::Back, Act::Dismiss),
    // boxes.rs:712-721: the executor question opens only over a listed box with a readable
    // list; otherwise `w` declines and falls through to the Workspaces tab (box_settings.rs).
    (Act::BoxesExecutor, Act::Workspaces),
    // backlog/mod.rs:779-786, ANA-26 §7.4: a project header folds; on an item row the fold
    // declines and the pane (Runs replays) or the miss answers. The tab tries the fold first
    // (MOD-67 M5 PA-2).
    (Act::ListFold, Act::BacklogReplay),
    // MOD-118 M1 D11: workspaces/requirements/mod.rs: a link row opens; on any other row the
    // view folds or declines, and the stack's fold answers.
    (Act::RequirementsOpen, Act::ListFold),
    // On a header the Graph has no item; on an item row the fold declines.
    (Act::ListFold, Act::GraphReroot),
    // MOD-115 M2 §1.6: a form focuses a text field or a choice, never both (the filter form,
    // the item form, the Requirements forms).
    (Act::FieldLeft, Act::ChoicePrev),
    (Act::FieldRight, Act::ChoiceNext),
    // A `TextArea` takes `Down`/`Up`, a `TextField` passes them to the form's field moves
    // (text_field.rs:197, the `VIEW_DEFAULTS` rows).
    (Act::FieldLineDown, Act::FormNextField),
    (Act::FieldLineUp, Act::FormPrevField),
    // runs.rs:1669-1675, chat/mod.rs:603-611: the digits answer only while a request is parked,
    // else they select a tab.
    (Act::AnswerOption1, Act::SelectTab1),
    (Act::AnswerOption2, Act::SelectTab2),
    (Act::AnswerOption3, Act::SelectTab3),
    (Act::AnswerOption4, Act::SelectTab4),
    (Act::AnswerOption5, Act::SelectTab5),
    (Act::AnswerOption6, Act::SelectTab6),
    (Act::AnswerOption7, Act::SelectTab7),
    (Act::AnswerOption8, Act::SelectTab8),
    (Act::AnswerOption9, Act::SelectTab9),
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{Act, CATALOGUE, Context, STATE_GUARDED, V1_DEFAULTS};

    /// `context`'s index in [`Context::ALL`]. No wildcard arm: a new context fails to compile
    /// here until it is listed, and then in `ALL` too, or `every_context_is_listed_once_in_all`
    /// fails.
    const fn context_position(context: Context) -> usize {
        match context {
            Context::Global => 0,
            Context::Overlay => 1,
            Context::List => 2,
            Context::Pane => 3,
            Context::Confirm => 4,
            Context::Form => 5,
            Context::Common => 6,
            Context::Editor => 7,
            Context::Settings => 8,
            Context::SettingsAgents => 9,
            Context::SettingsHierarchy => 10,
            Context::SettingsKinds => 11,
            Context::SettingsPrompt => 12,
            Context::SettingsConnection => 13,
            Context::SettingsQdrant => 14,
            Context::SettingsBoxes => 15,
            Context::SettingsPersonas => 16,
            Context::SettingsSecrets => 17,
            Context::SettingsQueue => 18,
            Context::SettingsProjectTypes => 19,
            Context::SettingsLogging => 20,
            Context::SettingsCatalogue => 21,
            Context::SettingsTargets => 22,
            Context::SettingsMemory => 23,
            Context::SettingsDocuments => 24,
            Context::GraphEditor => 25,
            Context::GraphEditorLinks => 26,
            Context::Concepts => 27,
            Context::Workspaces => 28,
            Context::Migration => 29,
            Context::Waiting => 30,
            Context::Skills => 31,
            Context::SkillsLibrary => 32,
            Context::SkillsTemplates => 33,
            Context::SkillsAttach => 34,
            Context::SkillsHelp => 35,
            Context::Requirements => 36,
            Context::Backlog => 37,
            Context::BacklogBody => 38,
            Context::BacklogRuns => 39,
            Context::BacklogGraph => 40,
            Context::BacklogDocs => 41,
            Context::BacklogNotes => 42,
            Context::BacklogPrompt => 43,
            Context::BacklogReqs => 44,
            Context::BacklogFilter => 45,
            Context::BacklogItem => 46,
            Context::Chat => 47,
            Context::Logs => 48,
            Context::Activity => 49,
            Context::Queue => 50,
            Context::Picker => 51,
            Context::Layout => 52,
            Context::History => 53,
            Context::Leave => 54,
            Context::Field => 55,
            Context::Choice => 56,
            Context::Answer => 57,
            Context::Compose => 58,
        }
    }

    #[test]
    fn every_context_is_listed_once_in_all() {
        // MOD-147 M3 D9: `settings.documents`, 55; MOD-122 M3 D10: `activity`, 56.
        // MOD-116 M1 D10: `workspaces` took the retired `switcher`'s place, still 56.
        // MOD-117 M1 D14: `settings.catalogue`, after `settings.logging`, 57.
        // MOD-44 M3 P43: `settings.targets`, after `settings.catalogue`, 58.
        // MOD-118 M3 D16: `compose`, after `answer`, 59.
        assert_eq!(Context::ALL.len(), 59);
        for (index, context) in Context::ALL.iter().enumerate() {
            assert_eq!(
                context_position(*context),
                index,
                "{context:?} is out of place in Context::ALL"
            );
        }
        let unique: HashSet<Context> = Context::ALL.iter().copied().collect();
        assert_eq!(
            unique.len(),
            Context::ALL.len(),
            "a context is listed twice"
        );
    }

    #[test]
    fn catalogue_blocks_follow_context_all() {
        let mut last = 0;
        for row in CATALOGUE {
            let here = context_position(row.context);
            assert!(here >= last, "{:?} is out of its context's block", row.act);
            last = here;
        }
    }

    #[test]
    fn shared_names_are_unique_across_shared_contexts() {
        let mut seen = HashSet::new();
        for row in CATALOGUE.iter().filter(|row| row.context.is_shared()) {
            assert!(
                seen.insert(row.name),
                "{} is a name in two shared contexts",
                row.name
            );
        }
    }

    /// Every [`Act`], in declaration order. [`position`] keeps it complete.
    const ALL: &[Act] = &[
        Act::Quit,
        Act::NextTab,
        Act::PrevTab,
        Act::SelectTab1,
        Act::SelectTab2,
        Act::SelectTab3,
        Act::SelectTab4,
        Act::SelectTab5,
        Act::SelectTab6,
        Act::SelectTab7,
        Act::SelectTab8,
        Act::SelectTab9,
        Act::Help,
        Act::About,
        Act::Workspaces,
        Act::Find,
        Act::Waiting,
        Act::Queue,
        Act::OverlayClose,
        Act::ListDown,
        Act::ListUp,
        Act::ListTop,
        Act::ListBottom,
        Act::ListFold,
        Act::PaneScrollDown,
        Act::PaneScrollUp,
        Act::PanePageDown,
        Act::PanePageUp,
        Act::PaneNextSubtab,
        Act::PanePrevSubtab,
        Act::ConfirmYes,
        Act::ConfirmNo,
        Act::FormNextField,
        Act::FormPrevField,
        Act::FormSave,
        Act::FormExternalEditor,
        Act::Edit,
        Act::New,
        Act::Delete,
        Act::Clear,
        Act::Reload,
        Act::Back,
        Act::Dismiss,
        Act::EditorFocus,
        Act::EditorAbort,
        Act::NextSection,
        Act::PrevSection,
        Act::AgentsProbe,
        Act::AgentsInstall,
        Act::AgentsAuthenticate,
        Act::AgentsSwitchBox,
        Act::AgentsEditPaths,
        Act::AgentsOpenLink,
        Act::AgentsPasteRedirect,
        Act::AgentsCancel,
        Act::AgentsChoose,
        // MOD-116 M3 D14: in the retired `settings.hierarchy.new_workspace`'s slot.
        Act::WorkspacesNew,
        Act::HierarchyPrimary,
        Act::HierarchyChoosePath,
        Act::HierarchyInfer,
        Act::KindsNewGraph,
        Act::KindsGraph,
        Act::ConnectionRebuild,
        Act::ConnectionActivate,
        Act::BoxesEditTags,
        Act::BoxesEditQuirks,
        Act::BoxesExecutor,
        Act::BoxesProbe,
        Act::BoxesEditSpec,
        Act::PersonasBody,
        Act::PersonasRules,
        Act::PersonasImport,
        Act::SecretsCheck,
        Act::ConceptsDecisions,
        Act::ConceptsProject,
        Act::ConceptsReindex,
        Act::ConceptsUp,
        Act::ConceptsDown,
        Act::WorkspacesOpen,
        Act::WaitingOpen,
        Act::SkillsSwitchView,
        Act::SkillsPrevView,
        Act::SkillsPrevVersion,
        Act::SkillsNextVersion,
        Act::SkillsBase,
        Act::SkillsDiff,
        Act::SkillsEditExternally,
        Act::SkillsAskAgent,
        Act::LibraryImport,
        Act::LibraryInfo,
        Act::LibraryAttach,
        Act::TemplatesDiffDefault,
        Act::AttachChoose,
        Act::AttachDetach,
        Act::AttachRepo,
        Act::SkillsHelpPrevAgent,
        Act::SkillsHelpNextAgent,
        Act::SkillsHelpAccept,
        Act::SkillsHelpCancel,
        Act::RequirementsNewArea,
        Act::RequirementsAmend,
        Act::RequirementsWithdraw,
        Act::RequirementsFilter,
        Act::BacklogReplay,
        Act::BacklogOpenGraph,
        Act::BacklogOpenFilter,
        Act::BacklogClearFilter,
        Act::BacklogNewItem,
        Act::BacklogQueue,
        Act::BacklogPauseQueue,
        Act::RunsNextStep,
        Act::RunsPrevStep,
        Act::RunsApprove,
        Act::RunsReject,
        Act::RunsRetry,
        Act::RunsPromote,
        Act::RunsSelect,
        Act::RunsAccept,
        Act::RunsOpen,
        Act::RunsCancelRun,
        Act::RunsCleanup,
        Act::RunsUnblock,
        Act::RunsStartRun,
        Act::RunsCloseOut,
        Act::RunsFollowUp,
        Act::RunsToggleView,
        Act::RunsZoomIn,
        Act::RunsZoomOut,
        Act::RunsZoomFit,
        Act::GraphNextRow,
        Act::GraphPrevRow,
        Act::GraphDeeper,
        Act::GraphShallower,
        Act::GraphReroot,
        Act::DocsNextRow,
        Act::DocsPrevRow,
        Act::DocsAdd,
        Act::DocsNewVersion,
        Act::NotesAdd,
        Act::PromptNextTemplate,
        Act::PromptPrevTemplate,
        Act::ReqsNextRow,
        Act::ReqsPrevRow,
        Act::ReqsReconfirm,
        Act::ReqsCite,
        Act::ReqsUncite,
        Act::ReqsPick,
        Act::ReqsAddresses,
        Act::ReqsReserves,
        Act::FilterNextRow,
        Act::FilterPrevRow,
        Act::FilterClear,
        Act::ItemTheirs,
        Act::ItemMine,
        Act::ItemSwitchDiff,
        Act::ChatCompose,
        Act::ChatNextAgent,
        Act::ChatEnd,
        Act::ChatThoughts,
        Act::ChatTop,
        Act::ChatBottom,
        Act::QueueMoveDown,
        Act::QueueMoveUp,
        Act::QueuePause,
        Act::QueueDequeue,
        Act::QueueOpen,
        Act::PickerOpen,
        Act::PickerParent,
        Act::PickerChoose,
        Act::PickerChooseDir,
        Act::PickerGoTo,
        Act::PickerHidden,
        Act::NextPane,
        Act::PrevPane,
        Act::LayoutNextPreset,
        Act::LayoutPrevPreset,
        Act::LayoutGrowList,
        Act::LayoutShrinkList,
        Act::LayoutGrowActivity,
        Act::LayoutShrinkActivity,
        Act::LayoutToggleList,
        Act::LayoutToggleActivity,
        Act::LayoutZoom,
        Act::HistoryBack,
        Act::HistoryForward,
        Act::LeaveConfirm,
        Act::LeaveStay,
        Act::FieldSubmit,
        Act::FieldCancel,
        Act::FieldLeft,
        Act::FieldRight,
        Act::FieldHome,
        Act::FieldEnd,
        Act::FieldDeleteBack,
        Act::FieldDeleteForward,
        Act::FieldLineUp,
        Act::FieldLineDown,
        Act::FieldPageUp,
        Act::FieldPageDown,
        Act::ChoicePrev,
        Act::ChoiceNext,
        Act::ChoiceToggle,
        Act::AnswerOption1,
        Act::AnswerOption2,
        Act::AnswerOption3,
        Act::AnswerOption4,
        Act::AnswerOption5,
        Act::AnswerOption6,
        Act::AnswerOption7,
        Act::AnswerOption8,
        Act::AnswerOption9,
        Act::RequirementsPriorityMust,
        Act::RequirementsPriorityLater,
        Act::QdrantAdopt,
        Act::LogsLevel,
        Act::LogsFollow,
        Act::LogsBottom,
        Act::ConceptsWhy,
        Act::HierarchyMemory,
        Act::MemoryBody,
        Act::MemoryAll,
        Act::MemoryClashEdit,
        Act::MemoryClashReplace,
        Act::GraphEditorAdd,
        Act::GraphEditorEdit,
        Act::GraphEditorDelete,
        Act::GraphEditorConnect,
        Act::GraphEditorOpenLinks,
        Act::GraphEditorUndo,
        Act::GraphEditorRedo,
        Act::GraphEditorZoomIn,
        Act::GraphEditorZoomOut,
        Act::GraphEditorFit,
        Act::GraphEditorLeft,
        Act::GraphEditorDown,
        Act::GraphEditorUp,
        Act::GraphEditorRight,
        Act::GraphEditorClose,
        Act::GraphEditorCandidateAdd,
        Act::GraphEditorCandidateRemove,
        Act::GraphEditorCandidateUp,
        Act::GraphEditorCandidateDown,
        Act::LinksEdit,
        Act::LinksDelete,
        Act::LinksClose,
        Act::KindsEditor,
        Act::GraphEditorOpenPart,
        Act::BoxesLogLevel,
        Act::HierarchyDocuments,
        Act::DocumentsView,
        Act::DocumentsNewVersion,
        Act::ActivityOpen,
        Act::ActivityFilter,
        Act::WorkspacesStop,
        Act::WorkspacesResume,
        Act::LeaveStop,
        Act::WorkspacesTarget,
        Act::RunsCollect,
        Act::BoxesTools,
        Act::BoxesInstall,
        Act::BoxesCancel,
        Act::RunsStartOn,
        Act::DraftReject,
        Act::MemoryDetail,
        Act::MemoryReconfirm,
        Act::MemoryTrust,
        Act::MemoryFacts,
        Act::CatalogueUpdate,
        Act::WorkspacesNextComponent,
        Act::WorkspacesPrevComponent,
        Act::WorkspacesUse,
        Act::WorkspacesUpdateCatalogue,
        Act::RequirementsOpen,
        Act::TargetsProbe,
        Act::TargetsRetire,
        Act::RequirementsToggleView,
        Act::WorkspacesStartStop,
        Act::ComposeScopePrev,
        Act::ComposeScopeNext,
        Act::ComposeTalk,
        Act::ComposeGrowWidth,
        Act::ComposeShrinkWidth,
        Act::ComposeGrowHeight,
        Act::ComposeShrinkHeight,
        Act::ComposeMaximise,
        Act::ComposeRewrite,
        Act::ComposeEdit,
        Act::ComposeRefines,
        Act::ComposeArea,
        Act::ComposeKeep,
        Act::ComposeCreate,
        Act::ComposeCancel,
        Act::RequirementsNew,
        Act::SkillsToolsToggle,
        Act::SkillsToolsProject,
        Act::SkillsToolsProbe,
        Act::TargetsAgents,
        Act::TargetsInstall,
        Act::TargetsCancel,
        Act::HierarchyArchive,
        Act::ChatCoordinator,
        Act::RunsAskCoordinator,
    ];

    /// `act`'s index in [`ALL`]. No wildcard arm: a new variant fails to compile here until it is
    /// listed, and then in [`ALL`] too, or `every_act_is_listed_and_has_a_row` fails.
    const fn position(act: Act) -> usize {
        match act {
            Act::Quit => 0,
            Act::NextTab => 1,
            Act::PrevTab => 2,
            Act::SelectTab1 => 3,
            Act::SelectTab2 => 4,
            Act::SelectTab3 => 5,
            Act::SelectTab4 => 6,
            Act::SelectTab5 => 7,
            Act::SelectTab6 => 8,
            Act::SelectTab7 => 9,
            Act::SelectTab8 => 10,
            Act::SelectTab9 => 11,
            Act::Help => 12,
            Act::About => 13,
            Act::Workspaces => 14,
            Act::Find => 15,
            Act::Waiting => 16,
            Act::Queue => 17,
            Act::OverlayClose => 18,
            Act::ListDown => 19,
            Act::ListUp => 20,
            Act::ListTop => 21,
            Act::ListBottom => 22,
            Act::ListFold => 23,
            Act::PaneScrollDown => 24,
            Act::PaneScrollUp => 25,
            Act::PanePageDown => 26,
            Act::PanePageUp => 27,
            Act::PaneNextSubtab => 28,
            Act::PanePrevSubtab => 29,
            Act::ConfirmYes => 30,
            Act::ConfirmNo => 31,
            Act::FormNextField => 32,
            Act::FormPrevField => 33,
            Act::FormSave => 34,
            Act::FormExternalEditor => 35,
            Act::Edit => 36,
            Act::New => 37,
            Act::Delete => 38,
            Act::Clear => 39,
            Act::Reload => 40,
            Act::Back => 41,
            Act::Dismiss => 42,
            Act::EditorFocus => 43,
            Act::EditorAbort => 44,
            Act::NextSection => 45,
            Act::PrevSection => 46,
            Act::AgentsProbe => 47,
            Act::AgentsInstall => 48,
            Act::AgentsAuthenticate => 49,
            Act::AgentsSwitchBox => 50,
            Act::AgentsEditPaths => 51,
            Act::AgentsOpenLink => 52,
            Act::AgentsPasteRedirect => 53,
            Act::AgentsCancel => 54,
            Act::AgentsChoose => 55,
            Act::WorkspacesNew => 56,
            Act::HierarchyPrimary => 57,
            Act::HierarchyChoosePath => 58,
            Act::HierarchyInfer => 59,
            Act::KindsNewGraph => 60,
            Act::KindsGraph => 61,
            Act::ConnectionRebuild => 62,
            Act::ConnectionActivate => 63,
            Act::BoxesEditTags => 64,
            Act::BoxesEditQuirks => 65,
            Act::BoxesExecutor => 66,
            Act::BoxesProbe => 67,
            Act::BoxesEditSpec => 68,
            Act::PersonasBody => 69,
            Act::PersonasRules => 70,
            Act::PersonasImport => 71,
            Act::SecretsCheck => 72,
            Act::ConceptsDecisions => 73,
            Act::ConceptsProject => 74,
            Act::ConceptsReindex => 75,
            Act::ConceptsUp => 76,
            Act::ConceptsDown => 77,
            Act::WorkspacesOpen => 78,
            Act::WaitingOpen => 79,
            Act::SkillsSwitchView => 80,
            Act::SkillsPrevView => 81,
            Act::SkillsPrevVersion => 82,
            Act::SkillsNextVersion => 83,
            Act::SkillsBase => 84,
            Act::SkillsDiff => 85,
            Act::SkillsEditExternally => 86,
            Act::SkillsAskAgent => 87,
            Act::LibraryImport => 88,
            Act::LibraryInfo => 89,
            Act::LibraryAttach => 90,
            Act::TemplatesDiffDefault => 91,
            Act::AttachChoose => 92,
            Act::AttachDetach => 93,
            Act::AttachRepo => 94,
            Act::SkillsHelpPrevAgent => 95,
            Act::SkillsHelpNextAgent => 96,
            Act::SkillsHelpAccept => 97,
            Act::SkillsHelpCancel => 98,
            Act::RequirementsNewArea => 99,
            Act::RequirementsAmend => 100,
            Act::RequirementsWithdraw => 101,
            Act::RequirementsFilter => 102,
            Act::BacklogReplay => 103,
            Act::BacklogOpenGraph => 104,
            Act::BacklogOpenFilter => 105,
            Act::BacklogClearFilter => 106,
            Act::BacklogNewItem => 107,
            Act::BacklogQueue => 108,
            Act::BacklogPauseQueue => 109,
            Act::RunsNextStep => 110,
            Act::RunsPrevStep => 111,
            Act::RunsApprove => 112,
            Act::RunsReject => 113,
            Act::RunsRetry => 114,
            Act::RunsPromote => 115,
            Act::RunsSelect => 116,
            Act::RunsAccept => 117,
            Act::RunsOpen => 118,
            Act::RunsCancelRun => 119,
            Act::RunsCleanup => 120,
            Act::RunsUnblock => 121,
            Act::RunsStartRun => 122,
            Act::RunsCloseOut => 123,
            Act::RunsFollowUp => 124,
            Act::RunsToggleView => 125,
            Act::RunsZoomIn => 126,
            Act::RunsZoomOut => 127,
            Act::RunsZoomFit => 128,
            Act::GraphNextRow => 129,
            Act::GraphPrevRow => 130,
            Act::GraphDeeper => 131,
            Act::GraphShallower => 132,
            Act::GraphReroot => 133,
            Act::DocsNextRow => 134,
            Act::DocsPrevRow => 135,
            Act::DocsAdd => 136,
            Act::DocsNewVersion => 137,
            Act::NotesAdd => 138,
            Act::PromptNextTemplate => 139,
            Act::PromptPrevTemplate => 140,
            Act::ReqsNextRow => 141,
            Act::ReqsPrevRow => 142,
            Act::ReqsReconfirm => 143,
            Act::ReqsCite => 144,
            Act::ReqsUncite => 145,
            Act::ReqsPick => 146,
            Act::ReqsAddresses => 147,
            Act::ReqsReserves => 148,
            Act::FilterNextRow => 149,
            Act::FilterPrevRow => 150,
            Act::FilterClear => 151,
            Act::ItemTheirs => 152,
            Act::ItemMine => 153,
            Act::ItemSwitchDiff => 154,
            Act::ChatCompose => 155,
            Act::ChatNextAgent => 156,
            Act::ChatEnd => 157,
            Act::ChatThoughts => 158,
            Act::ChatTop => 159,
            Act::ChatBottom => 160,
            Act::QueueMoveDown => 161,
            Act::QueueMoveUp => 162,
            Act::QueuePause => 163,
            Act::QueueDequeue => 164,
            Act::QueueOpen => 165,
            Act::PickerOpen => 166,
            Act::PickerParent => 167,
            Act::PickerChoose => 168,
            Act::PickerChooseDir => 169,
            Act::PickerGoTo => 170,
            Act::PickerHidden => 171,
            Act::NextPane => 172,
            Act::PrevPane => 173,
            Act::LayoutNextPreset => 174,
            Act::LayoutPrevPreset => 175,
            Act::LayoutGrowList => 176,
            Act::LayoutShrinkList => 177,
            Act::LayoutGrowActivity => 178,
            Act::LayoutShrinkActivity => 179,
            Act::LayoutToggleList => 180,
            Act::LayoutToggleActivity => 181,
            Act::LayoutZoom => 182,
            Act::HistoryBack => 183,
            Act::HistoryForward => 184,
            Act::LeaveConfirm => 185,
            Act::LeaveStay => 186,
            Act::FieldSubmit => 187,
            Act::FieldCancel => 188,
            Act::FieldLeft => 189,
            Act::FieldRight => 190,
            Act::FieldHome => 191,
            Act::FieldEnd => 192,
            Act::FieldDeleteBack => 193,
            Act::FieldDeleteForward => 194,
            Act::FieldLineUp => 195,
            Act::FieldLineDown => 196,
            Act::FieldPageUp => 197,
            Act::FieldPageDown => 198,
            Act::ChoicePrev => 199,
            Act::ChoiceNext => 200,
            Act::ChoiceToggle => 201,
            Act::AnswerOption1 => 202,
            Act::AnswerOption2 => 203,
            Act::AnswerOption3 => 204,
            Act::AnswerOption4 => 205,
            Act::AnswerOption5 => 206,
            Act::AnswerOption6 => 207,
            Act::AnswerOption7 => 208,
            Act::AnswerOption8 => 209,
            Act::AnswerOption9 => 210,
            Act::RequirementsPriorityMust => 211,
            Act::RequirementsPriorityLater => 212,
            Act::QdrantAdopt => 213,
            Act::LogsLevel => 214,
            Act::LogsFollow => 215,
            Act::LogsBottom => 216,
            Act::ConceptsWhy => 217,
            Act::HierarchyMemory => 218,
            Act::MemoryBody => 219,
            Act::MemoryAll => 220,
            Act::MemoryClashEdit => 221,
            Act::MemoryClashReplace => 222,
            Act::GraphEditorAdd => 223,
            Act::GraphEditorEdit => 224,
            Act::GraphEditorDelete => 225,
            Act::GraphEditorConnect => 226,
            Act::GraphEditorOpenLinks => 227,
            Act::GraphEditorUndo => 228,
            Act::GraphEditorRedo => 229,
            Act::GraphEditorZoomIn => 230,
            Act::GraphEditorZoomOut => 231,
            Act::GraphEditorFit => 232,
            Act::GraphEditorLeft => 233,
            Act::GraphEditorDown => 234,
            Act::GraphEditorUp => 235,
            Act::GraphEditorRight => 236,
            Act::GraphEditorClose => 237,
            Act::GraphEditorCandidateAdd => 238,
            Act::GraphEditorCandidateRemove => 239,
            Act::GraphEditorCandidateUp => 240,
            Act::GraphEditorCandidateDown => 241,
            Act::LinksEdit => 242,
            Act::LinksDelete => 243,
            Act::LinksClose => 244,
            Act::KindsEditor => 245,
            Act::GraphEditorOpenPart => 246,
            Act::BoxesLogLevel => 247,
            Act::HierarchyDocuments => 248,
            Act::DocumentsView => 249,
            Act::DocumentsNewVersion => 250,
            Act::ActivityOpen => 251,
            Act::ActivityFilter => 252,
            Act::WorkspacesStop => 253,
            Act::WorkspacesResume => 254,
            Act::LeaveStop => 255,
            Act::WorkspacesTarget => 256,
            Act::RunsCollect => 257,
            Act::BoxesTools => 258,
            Act::BoxesInstall => 259,
            Act::BoxesCancel => 260,
            Act::RunsStartOn => 261,
            Act::DraftReject => 262,
            Act::MemoryDetail => 263,
            Act::MemoryReconfirm => 264,
            Act::MemoryTrust => 265,
            Act::MemoryFacts => 266,
            Act::CatalogueUpdate => 267,
            Act::WorkspacesNextComponent => 268,
            Act::WorkspacesPrevComponent => 269,
            Act::WorkspacesUse => 270,
            Act::WorkspacesUpdateCatalogue => 271,
            Act::RequirementsOpen => 272,
            Act::TargetsProbe => 273,
            Act::TargetsRetire => 274,
            Act::RequirementsToggleView => 275,
            Act::WorkspacesStartStop => 276,
            Act::ComposeScopePrev => 277,
            Act::ComposeScopeNext => 278,
            Act::ComposeTalk => 279,
            Act::ComposeGrowWidth => 280,
            Act::ComposeShrinkWidth => 281,
            Act::ComposeGrowHeight => 282,
            Act::ComposeShrinkHeight => 283,
            Act::ComposeMaximise => 284,
            Act::ComposeRewrite => 285,
            Act::ComposeEdit => 286,
            Act::ComposeRefines => 287,
            Act::ComposeArea => 288,
            Act::ComposeKeep => 289,
            Act::ComposeCreate => 290,
            Act::ComposeCancel => 291,
            Act::RequirementsNew => 292,
            Act::SkillsToolsToggle => 293,
            Act::SkillsToolsProject => 294,
            Act::SkillsToolsProbe => 295,
            Act::TargetsAgents => 296,
            Act::TargetsInstall => 297,
            Act::TargetsCancel => 298,
            Act::HierarchyArchive => 299,
            Act::ChatCoordinator => 300,
            Act::RunsAskCoordinator => 301,
        }
    }

    #[test]
    fn every_act_is_listed_and_has_a_row() {
        for (index, act) in ALL.iter().enumerate() {
            assert_eq!(position(*act), index, "{act:?} is out of place in ALL");
            assert!(act.spec().is_some(), "{act:?} has no catalogue row");
        }
        assert_eq!(
            ALL.len(),
            CATALOGUE.len(),
            "a row's act is missing from ALL"
        );
    }

    /// MOD-117 M1 D14: Settings › Catalogue's update is `U`, in `[settings.catalogue]`.
    #[test]
    fn settings_catalogue_update_is_u() {
        let update = Act::CatalogueUpdate.spec().expect("update has a row");
        assert_eq!(update.context, Context::SettingsCatalogue);
        assert_eq!(update.name, "update");
        assert_eq!(update.defaults, ["U"]);
    }

    /// MOD-44 M3 P43: Settings › Targets' probe is `p` and its retire `d`, in
    /// `[settings.targets]`.
    #[test]
    fn settings_targets_probe_is_p_and_retire_is_d() {
        let probe = Act::TargetsProbe.spec().expect("probe has a row");
        assert_eq!(probe.context, Context::SettingsTargets);
        assert_eq!(probe.name, "probe");
        assert_eq!(probe.defaults, ["p"]);
        let retire = Act::TargetsRetire.spec().expect("retire has a row");
        assert_eq!(retire.context, Context::SettingsTargets);
        assert_eq!(retire.name, "retire");
        assert_eq!(retire.defaults, ["d"]);
    }

    /// MOD-131 M4 P60: Settings › Targets' agents list is `a`, its install `i` and its cancel
    /// `x`, in `[settings.targets]`.
    #[test]
    fn settings_targets_agents_is_a_install_is_i_and_cancel_is_x() {
        for (act, name, key, label) in [
            (Act::TargetsAgents, "agents", "a", "agents"),
            (Act::TargetsInstall, "install", "i", "install"),
            (Act::TargetsCancel, "cancel", "x", "cancel install"),
        ] {
            let spec = act.spec().expect("a row");
            assert_eq!(spec.context, Context::SettingsTargets, "{act:?}");
            assert_eq!(spec.name, name);
            assert_eq!(spec.defaults, [key]);
            assert_eq!(spec.help, label);
        }
    }

    /// MOD-145 P21: Settings › Hierarchy's archive is `a`, in `[settings.hierarchy]`.
    #[test]
    fn settings_hierarchy_archive_is_a() {
        let archive = Act::HierarchyArchive.spec().expect("archive has a row");
        assert_eq!(archive.context, Context::SettingsHierarchy);
        assert_eq!(archive.name, "archive");
        assert_eq!(archive.defaults, ["a"]);
        assert_eq!(archive.help, "archive");
    }

    /// MOD-117 M2 D15: the components sub-tab's `u` cycles a project's use, in `[workspaces]`.
    #[test]
    fn workspaces_use_is_u() {
        let use_ = Act::WorkspacesUse.spec().expect("use has a row");
        assert_eq!(use_.context, Context::Workspaces);
        assert_eq!(use_.name, "use");
        assert_eq!(use_.defaults, ["u"]);
    }

    /// MOD-117 M2 D15: `J`/`K` move the components sub-tab's cursor, in `[workspaces]`.
    #[test]
    fn workspaces_component_cursor_is_shift_j_and_k() {
        let next = Act::WorkspacesNextComponent
            .spec()
            .expect("next_component has a row");
        assert_eq!(next.context, Context::Workspaces);
        assert_eq!(next.name, "next_component");
        assert_eq!(next.defaults, ["J"]);
        let prev = Act::WorkspacesPrevComponent
            .spec()
            .expect("prev_component has a row");
        assert_eq!(prev.context, Context::Workspaces);
        assert_eq!(prev.name, "prev_component");
        assert_eq!(prev.defaults, ["K"]);
    }

    /// MOD-117 M2 D15: the add-component wizard's `U` updates the catalogue, in `[workspaces]`.
    #[test]
    fn workspaces_update_catalogue_is_u() {
        let update = Act::WorkspacesUpdateCatalogue
            .spec()
            .expect("update_catalogue has a row");
        assert_eq!(update.context, Context::Workspaces);
        assert_eq!(update.name, "update_catalogue");
        assert_eq!(update.defaults, ["U"]);
        assert_eq!(update.help, "update catalogue");
    }

    /// MOD-117 M3 D14: the components sub-tab's `space` starts or stops the selected component,
    /// in `[workspaces]`.
    #[test]
    fn workspaces_start_stop_is_space() {
        let start_stop = Act::WorkspacesStartStop
            .spec()
            .expect("start_stop has a row");
        assert_eq!(start_stop.context, Context::Workspaces);
        assert_eq!(start_stop.name, "start_stop");
        assert_eq!(start_stop.defaults, ["space"]);
        assert_eq!(start_stop.help, "start or stop the component");
    }

    /// MOD-128 M1 D11: the Tools view's switch is `space` and its project cycle `p`, in
    /// `[skills]`; MOD-128 M2 D10: its readiness refresh is `t`.
    #[test]
    fn skills_tools_keys_are_space_p_and_t() {
        let toggle = Act::SkillsToolsToggle
            .spec()
            .expect("tools_toggle has a row");
        assert_eq!(toggle.context, Context::Skills);
        assert_eq!(toggle.name, "tools_toggle");
        assert_eq!(toggle.defaults, ["space"]);
        let project = Act::SkillsToolsProject
            .spec()
            .expect("tools_project has a row");
        assert_eq!(project.context, Context::Skills);
        assert_eq!(project.name, "tools_project");
        assert_eq!(project.defaults, ["p"]);
        let probe = Act::SkillsToolsProbe.spec().expect("tools_probe has a row");
        assert_eq!(probe.context, Context::Skills);
        assert_eq!(probe.name, "tools_probe");
        assert_eq!(probe.defaults, ["t"]);
        assert_eq!(probe.help, "refresh readiness");
    }

    #[test]
    fn global_help_is_question_mark_and_f1() {
        let help = Act::Help.spec().expect("help has a row");
        assert_eq!(help.defaults, ["?", "f1"]);
    }

    #[test]
    fn global_about_is_f9_and_leaves_help_alone() {
        let about = Act::About.spec().expect("about has a row");
        assert_eq!(about.defaults, ["f9"]);
        assert_eq!(about.context, Context::Global);
        let help = Act::Help.spec().expect("help has a row");
        assert_eq!(help.defaults, ["?", "f1"]);
    }

    #[test]
    fn every_act_has_exactly_one_row() {
        // MOD-122 M2 D11: `settings.boxes.log_level`, 247.
        // MOD-147 M3 D9: `settings.hierarchy.documents` and the documents pane's two, 250.
        // MOD-122 M3 D10: `activity.open` and `activity.filter`, 252.
        // MOD-127 M2 R3: `skills.prev_view`, 253 (before the Workspaces rows below).
        // MOD-116 M1 D10: `workspaces.open` took the retired `switcher.switch`'s row, still 252.
        // MOD-116 M2 D10: `workspaces.stop` and `workspaces.resume`, 254; `leave.stop`, 255.
        // MOD-116 M3 D14: `workspaces.new`, 256; `workspaces.target`, 257.
        // MOD-116 M3 D14: `workspaces.new` took the retired `settings.hierarchy.new_workspace`'s
        // slot, 256.
        // MOD-132 M3 P8: `backlog.runs.collect`, 258.
        // MOD-179 M2: `settings.boxes.tools`, `install` and `cancel`, 261.
        // MOD-43 M1 P11: `backlog.runs.start_run_on`, 262.
        // MOD-112 M5 D12: `backlog.item.reject_draft`, 263.
        // MOD-166 M3 D7: `settings.memory.detail`, `reconfirm`, `trust` and `pin`, 267.
        // MOD-117 M1 D14: `settings.catalogue.update`, 268.
        // MOD-117 M2 D15: `workspaces.next_component`, `prev_component` and `use`, 271.
        // MOD-117 M2 D15 (T6): `workspaces.update_catalogue`, 272.
        // MOD-118 M1 D9: `requirements.open`, 273.
        // MOD-44 M3 P43: settings.targets, 275.
        // MOD-118 M2 D8: `requirements.toggle_view`, 276.
        // MOD-117 M3 D14: `workspaces.start_stop`, 277.
        // MOD-118 M3 D16: the compose modal's fifteen, 292; `requirements.new`, 293.
        // MOD-128 M1 D11: `skills.tools_toggle` and `skills.tools_project`, 295.
        // MOD-128 M2 D10: `skills.tools_probe`, 296.
        // MOD-131 M4 P60: `settings.targets.agents`, `install` and `cancel`, 299.
        // MOD-145 P21: `settings.hierarchy.archive`, 300.
        // MOD-136 M3 D7: `chat.coordinator`, 301.
        // MOD-136 M3 D2: `backlog.runs.ask_coordinator`, 302.
        assert_eq!(CATALOGUE.len(), 302);
        let acts: HashSet<Act> = CATALOGUE.iter().map(|row| row.act).collect();
        assert_eq!(acts.len(), CATALOGUE.len(), "an act has two rows");
        for row in CATALOGUE {
            let found = row.act.spec().expect("every act has a row");
            assert!(std::ptr::eq(found, row), "{:?}", row.act);
        }
    }

    #[test]
    fn names_are_unique_per_context() {
        let mut seen = HashSet::new();
        for row in CATALOGUE {
            assert!(
                seen.insert((row.context, row.name)),
                "[{}] {} is named twice",
                row.context.table(),
                row.name
            );
        }
    }

    #[test]
    fn help_is_never_empty() {
        for row in CATALOGUE {
            assert!(!row.help.is_empty(), "{:?}", row.act);
        }
    }

    #[test]
    fn overlay_close_keeps_a_chord() {
        let close = Act::OverlayClose.spec().expect("overlay.close has a row");
        assert!(!close.defaults.is_empty());
    }

    #[test]
    fn editor_focus_keeps_a_chord() {
        let focus = Act::EditorFocus.spec().expect("editor.focus has a row");
        assert!(!focus.defaults.is_empty());
    }

    /// MOD-115 M2 §1.4 (MD2): `ctrl-c` is an ordinary default chord now, of `global.quit` and
    /// `leave.confirm` only, spelled `ctrl-c` (no other spelling of it is a default).
    #[test]
    fn only_quit_and_leave_confirm_default_to_ctrl_c() {
        let mut holders = Vec::new();
        for row in CATALOGUE {
            for spec in row.defaults {
                let folded: String = spec
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
                    .to_lowercase();
                if ["ctrl-c", "ctrl+c", "control-c"].contains(&folded.as_str()) {
                    assert_eq!(*spec, "ctrl-c", "{:?} spells ctrl-c {spec:?}", row.act);
                    holders.push(row.act);
                }
            }
        }
        assert_eq!(holders, [Act::Quit, Act::LeaveConfirm]);
    }

    /// MOD-115 M2 §1.1: every row M2 adds or changes, and nothing else, is `since: 2`.
    #[test]
    fn every_m2_row_is_since_2() {
        let changed = [
            Act::Quit,
            Act::NextTab,
            Act::PrevTab,
            Act::PaneNextSubtab,
            Act::PanePrevSubtab,
            Act::NextSection,
            Act::PrevSection,
            Act::SkillsSwitchView,
            Act::SkillsPrevView,
        ];
        // M2's block runs from `NextPane` to `RequirementsPriorityLater`; acts appended after it
        // (MOD-158's `QdrantAdopt`) are not M2's.
        let added =
            ALL[position(Act::NextPane)..=position(Act::RequirementsPriorityLater)].to_vec();
        assert_eq!(added.len(), 41, "M2 appends 41 acts");
        for row in CATALOGUE {
            let m2 = changed.contains(&row.act) || added.contains(&row.act);
            assert_eq!(row.since == 2, m2, "{:?} is since {}", row.act, row.since);
        }
    }

    /// MOD-115 M2 D8: `V1_DEFAULTS` lists exactly the `since: 2` rows that existed before M2,
    /// each with defaults that parse.
    #[test]
    fn the_v1_defaults_are_the_changed_rows_before_m2() {
        let appended: Vec<Act> = ALL
            .iter()
            .copied()
            .skip_while(|act| *act != Act::NextPane)
            .collect();
        let changed: Vec<Act> = CATALOGUE
            .iter()
            .filter(|row| row.since == 2 && !appended.contains(&row.act))
            .map(|row| row.act)
            .collect();
        let listed: Vec<Act> = V1_DEFAULTS.iter().map(|&(act, _)| act).collect();
        assert_eq!(listed, changed);
        for &(act, defaults) in V1_DEFAULTS {
            for written in defaults {
                assert!(
                    crate::keys::KeyChord::parse_strict(written).is_ok(),
                    "{act:?} {written:?}"
                );
            }
        }
    }

    #[test]
    fn since_is_1_or_2() {
        for row in CATALOGUE {
            assert!(matches!(row.since, 1 | 2), "{:?}: {}", row.act, row.since);
        }
    }

    /// MOD-115 M2 §1.4 (B6, D-4, plan D4): Task 6 flips the meanings with their wiring: `tab`
    /// and `backtab` move the pane focus, the tabs move to `ctrl-pgdn`/`ctrl-pgup`, and the
    /// sub-tab, section and view switches take the shift arrows instead of the plain ones
    /// (arrows stay in the pane), appended so every hint's first chord stays.
    #[test]
    fn the_m2_rows_have_their_task_6_defaults() {
        let defaults = |act: Act| act.spec().expect("a row").defaults;
        assert_eq!(defaults(Act::Quit), ["q", "ctrl-c"]);
        assert_eq!(defaults(Act::NextTab), ["ctrl-pgdn"]);
        assert_eq!(defaults(Act::PrevTab), ["ctrl-pgup"]);
        assert_eq!(defaults(Act::NextPane), ["tab", "ctrl-right"]);
        assert_eq!(defaults(Act::PrevPane), ["backtab", "ctrl-left"]);
        assert_eq!(defaults(Act::PaneNextSubtab), ["l", "]", "shift-right"]);
        assert_eq!(defaults(Act::PanePrevSubtab), ["h", "[", "shift-left"]);
        assert_eq!(defaults(Act::NextSection), ["l", "]", "shift-right"]);
        assert_eq!(defaults(Act::PrevSection), ["h", "[", "shift-left"]);
        assert_eq!(defaults(Act::SkillsSwitchView), ["l", "]", "shift-right"]);
        assert_eq!(defaults(Act::SkillsPrevView), ["h", "[", "shift-left"]);
        assert_eq!(defaults(Act::LayoutNextPreset), ["p"]);
        assert_eq!(defaults(Act::LayoutPrevPreset), ["P"]);
        assert_eq!(defaults(Act::LayoutGrowList), [">"]);
        assert_eq!(defaults(Act::LayoutShrinkList), ["<"]);
        assert_eq!(defaults(Act::LayoutGrowActivity), ["}", "ctrl-down"]);
        assert_eq!(defaults(Act::LayoutShrinkActivity), ["{", "ctrl-up"]);
        assert_eq!(defaults(Act::LayoutToggleList), ["f2", "alt-1"]);
        assert_eq!(defaults(Act::LayoutToggleActivity), ["f3", "alt-2"]);
        assert_eq!(defaults(Act::LayoutZoom), ["z"]);
        assert_eq!(defaults(Act::HistoryBack), ["backspace", "alt-left"]);
        assert_eq!(defaults(Act::HistoryForward), ["alt-right"]);
        assert_eq!(defaults(Act::LeaveConfirm), ["enter", "ctrl-c"]);
        assert_eq!(defaults(Act::LeaveStay), ["esc", "n"]);
        assert_eq!(defaults(Act::ChoicePrev), ["left", "h"]);
        assert_eq!(defaults(Act::ChoiceNext), ["right", "l"]);
        assert_eq!(defaults(Act::ChoiceToggle), ["space"]);
        assert_eq!(defaults(Act::RequirementsPriorityMust), ["m"]);
        assert_eq!(defaults(Act::RequirementsPriorityLater), ["l"]);
        let field: Vec<&[&str]> = [
            Act::FieldSubmit,
            Act::FieldCancel,
            Act::FieldLeft,
            Act::FieldRight,
            Act::FieldHome,
            Act::FieldEnd,
            Act::FieldDeleteBack,
            Act::FieldDeleteForward,
            Act::FieldLineUp,
            Act::FieldLineDown,
            Act::FieldPageUp,
            Act::FieldPageDown,
        ]
        .into_iter()
        .map(defaults)
        .collect();
        assert_eq!(
            field,
            [
                &["enter"][..],
                &["esc"],
                &["left"],
                &["right"],
                &["home"],
                &["end"],
                &["backspace"],
                &["delete"],
                &["up"],
                &["down"],
                &["pgup"],
                &["pgdn"],
            ]
        );
    }

    #[test]
    fn answer_index_maps_the_nine_options() {
        let options = [
            Act::AnswerOption1,
            Act::AnswerOption2,
            Act::AnswerOption3,
            Act::AnswerOption4,
            Act::AnswerOption5,
            Act::AnswerOption6,
            Act::AnswerOption7,
            Act::AnswerOption8,
            Act::AnswerOption9,
        ];
        for (index, act) in options.into_iter().enumerate() {
            assert_eq!(act.answer_index(), Some(index), "{act:?}");
            assert_eq!(act.tab_index(), None, "{act:?}");
            let spec = act.spec().expect("a row");
            assert_eq!(spec.context, Context::Answer);
            assert_eq!(spec.defaults, [format!("{}", index + 1)]);
        }
        assert_eq!(Act::SelectTab1.answer_index(), None);
        assert_eq!(Act::Quit.answer_index(), None);
    }

    #[test]
    fn no_spec_is_shared_in_a_context_unless_state_guarded() {
        let guarded = |a: Act, b: Act| {
            STATE_GUARDED
                .iter()
                .any(|&pair| pair == (a, b) || pair == (b, a))
        };
        for (i, first) in CATALOGUE.iter().enumerate() {
            for second in &CATALOGUE[i + 1..] {
                if first.context != second.context || guarded(first.act, second.act) {
                    continue;
                }
                for spec in first.defaults {
                    assert!(
                        !second.defaults.contains(spec),
                        "{:?} and {:?} share {spec:?}",
                        first.act,
                        second.act
                    );
                }
            }
        }
    }

    #[test]
    fn the_global_block_is_in_status_line_order() {
        let names: Vec<&str> = CATALOGUE
            .iter()
            .filter(|row| row.context == Context::Global)
            .map(|row| row.name)
            .collect();
        assert_eq!(
            names,
            [
                "quit",
                "next_tab",
                "prev_tab",
                "select_tab_1",
                "select_tab_2",
                "select_tab_3",
                "select_tab_4",
                "select_tab_5",
                "select_tab_6",
                "select_tab_7",
                "select_tab_8",
                "select_tab_9",
                "help",
                "about",
                "workspaces",
                "find",
                "waiting",
                "queue",
                // MOD-115 M2 §1.4: after `queue`, so every pinned keys line keeps its prefix.
                "next_pane",
                "prev_pane",
            ]
        );
    }

    #[test]
    fn context_tables_and_headings() {
        let table = [
            (Context::Global, "global", "Global"),
            (Context::Overlay, "overlay", "Overlay"),
            (Context::List, "list", "List"),
            (Context::Pane, "pane", "Pane"),
            (Context::Confirm, "confirm", "Confirm"),
            (Context::Form, "form", "Form"),
            (Context::Common, "common", "Common"),
            (Context::Editor, "editor", "Editor"),
            (Context::Settings, "settings", "Settings"),
            (Context::SettingsAgents, "settings.agents", "Agents"),
            (
                Context::SettingsHierarchy,
                "settings.hierarchy",
                "Hierarchy",
            ),
            (Context::SettingsKinds, "settings.kinds", "Kinds"),
            (Context::SettingsPrompt, "settings.prompt", "Prompt"),
            (
                Context::SettingsConnection,
                "settings.connection",
                "Connection",
            ),
            (Context::SettingsQdrant, "settings.qdrant", "Qdrant"),
            (Context::SettingsBoxes, "settings.boxes", "Boxes"),
            (Context::SettingsPersonas, "settings.personas", "Personas"),
            (Context::SettingsSecrets, "settings.secrets", "Secrets"),
            (Context::SettingsQueue, "settings.queue", "Queue"),
            (
                Context::SettingsProjectTypes,
                "settings.project_types",
                "Project types",
            ),
            (Context::SettingsLogging, "settings.logging", "Logging"),
            (
                Context::SettingsCatalogue,
                "settings.catalogue",
                "Catalogue",
            ),
            (Context::SettingsTargets, "settings.targets", "Targets"),
            (Context::SettingsMemory, "settings.memory", "Memory"),
            (
                Context::SettingsDocuments,
                "settings.documents",
                "Documents",
            ),
            (Context::GraphEditor, "graph_editor", "Graph editor"),
            (Context::GraphEditorLinks, "graph_editor.links", "Links"),
            (Context::Concepts, "concepts", "Search concepts"),
            (Context::Workspaces, "workspaces", "Workspaces"),
            (Context::Migration, "migration", "Schema"),
            (Context::Waiting, "waiting", "Waiting on you"),
            (Context::Skills, "skills", "Skills"),
            (Context::SkillsLibrary, "skills.library", "Library"),
            (Context::SkillsTemplates, "skills.templates", "Templates"),
            (Context::SkillsAttach, "skills.attach", "Attachments"),
            (Context::SkillsHelp, "skills.help", "Agent help"),
            (Context::Requirements, "requirements", "Requirements"),
            (Context::Backlog, "backlog", "Backlog"),
            (Context::BacklogBody, "backlog.body", "Body"),
            (Context::BacklogRuns, "backlog.runs", "Runs"),
            (Context::BacklogGraph, "backlog.graph", "Graph"),
            (Context::BacklogDocs, "backlog.docs", "Docs"),
            (Context::BacklogNotes, "backlog.notes", "Notes"),
            (Context::BacklogPrompt, "backlog.prompt", "Prompt"),
            (Context::BacklogReqs, "backlog.reqs", "Reqs"),
            (Context::BacklogFilter, "backlog.filter_form", "Filter"),
            (Context::BacklogItem, "backlog.item", "Item"),
            (Context::Chat, "chat", "Chat"),
            (Context::Logs, "logs", "Logs"),
            (Context::Activity, "activity", "Activity"),
            (Context::Queue, "queue", "Queue"),
            (Context::Picker, "picker", "Picker"),
            (Context::Layout, "layout", "Layout"),
            (Context::History, "history", "History"),
            (Context::Leave, "leave", "Leave htui?"),
            (Context::Field, "field", "Text field"),
            (Context::Choice, "choice", "Choice"),
            (Context::Answer, "answer", "Answer"),
            (Context::Compose, "compose", "New item / requirement"),
        ];
        assert_eq!(table.len(), Context::ALL.len());
        for (context, name, heading) in table {
            assert_eq!(context.table(), name);
            assert_eq!(context.heading(), heading);
        }
        for context in Context::ALL {
            assert!(
                !(context.is_view() && context.is_shared()),
                "{context:?} is both a view and a shared context"
            );
        }
        // MOD-146 D8: Project types is a view; `is_view` is a `matches!`, so only this catches
        // a context left out of it.
        assert!(
            Context::SettingsProjectTypes.is_view() && !Context::SettingsProjectTypes.is_shared()
        );
        // MOD-122 B1: the Logging section is a view, as every section is.
        assert!(Context::SettingsLogging.is_view() && !Context::SettingsLogging.is_shared());
        // MOD-117 M1 D14: the Catalogue section is a view.
        assert!(Context::SettingsCatalogue.is_view() && !Context::SettingsCatalogue.is_shared());
        // MOD-44 M3 P43: the Targets section is a view.
        assert!(Context::SettingsTargets.is_view() && !Context::SettingsTargets.is_shared());
        // MOD-163 D22: the Hierarchy memory pane is a view.
        assert!(Context::SettingsMemory.is_view() && !Context::SettingsMemory.is_shared());
        // MOD-147 M3 D9: the Hierarchy owner documents pane is a view.
        assert!(Context::SettingsDocuments.is_view() && !Context::SettingsDocuments.is_shared());
        // MOD-141 D12: the graph editor and its links list are views.
        assert!(Context::GraphEditor.is_view() && !Context::GraphEditor.is_shared());
        assert!(Context::GraphEditorLinks.is_view() && !Context::GraphEditorLinks.is_shared());
        // MOD-67 M4 §3.1: `skills` is shared (Library and Templates inherit it), the rest views.
        assert!(Context::Skills.is_shared() && !Context::Skills.is_view());
        for context in [
            Context::SkillsLibrary,
            Context::SkillsTemplates,
            Context::SkillsAttach,
            Context::SkillsHelp,
            Context::Requirements,
        ] {
            assert!(context.is_view() && !context.is_shared(), "{context:?}");
        }
        // MOD-67 M5 §3.1: `backlog` is shared (every Backlog sub-tab inherits it), the rest views.
        assert!(Context::Backlog.is_shared() && !Context::Backlog.is_view());
        for context in [
            Context::BacklogBody,
            Context::BacklogRuns,
            Context::BacklogGraph,
            Context::BacklogDocs,
            Context::BacklogNotes,
            Context::BacklogPrompt,
            Context::BacklogReqs,
            Context::BacklogFilter,
            Context::BacklogItem,
            Context::Chat,
            // MOD-122 B1: the Logs tab's own context.
            Context::Logs,
            // MOD-122 M3 D10: the shell's activity panel's.
            Context::Activity,
            // MOD-116 M1 D10: the Workspaces tab's own context.
            Context::Workspaces,
        ] {
            assert!(context.is_view() && !context.is_shared(), "{context:?}");
        }
        // MOD-67 M6 §4.1: the queue overlay and the directory picker are views.
        for context in [Context::Queue, Context::Picker] {
            assert!(context.is_view() && !context.is_shared(), "{context:?}");
        }
        // MOD-115 M2 §1.2: the leave dialog is an overlay's view; the shell's and the fields'
        // contexts are neither views nor shared (B1: `history.back` would clash with the shared
        // `common.back` name).
        assert!(Context::Leave.is_view() && !Context::Leave.is_shared());
        // MOD-118 M3 D16: the compose modal is a view.
        assert!(Context::Compose.is_view() && !Context::Compose.is_shared());
        for context in [
            Context::Layout,
            Context::History,
            Context::Field,
            Context::Choice,
            Context::Answer,
        ] {
            assert!(!context.is_view() && !context.is_shared(), "{context:?}");
        }
    }

    /// A key file nests a context's table under its parent's (`[backlog.runs]` is `runs` in
    /// `[backlog]`), so an act named like a nested context would be one TOML key twice: the
    /// default print would not read back (MOD-67 M5).
    #[test]
    fn no_act_name_is_a_nested_table() {
        for row in CATALOGUE {
            let nested = format!("{}.{}", row.context.table(), row.name);
            assert!(
                Context::ALL.iter().all(|context| context.table() != nested),
                "[{}] {} is also the table [{nested}]",
                row.context.table(),
                row.name
            );
        }
    }

    #[test]
    fn tab_index_maps_the_nine_digits() {
        let digits = [
            Act::SelectTab1,
            Act::SelectTab2,
            Act::SelectTab3,
            Act::SelectTab4,
            Act::SelectTab5,
            Act::SelectTab6,
            Act::SelectTab7,
            Act::SelectTab8,
            Act::SelectTab9,
        ];
        for (index, act) in digits.into_iter().enumerate() {
            assert_eq!(act.tab_index(), Some(index), "{act:?}");
            assert_eq!(
                act.spec().expect("a row").defaults,
                [format!("{}", index + 1)]
            );
        }
        assert_eq!(Act::Quit.tab_index(), None);
        assert_eq!(Act::NextTab.tab_index(), None);
    }

    #[test]
    fn in_capture_acts_are_the_form_overlay_close_editor_focus_concepts_skills_and_field_chords() {
        let captured: HashSet<Act> = CATALOGUE
            .iter()
            .filter(|row| row.in_capture)
            .map(|row| row.act)
            .collect();
        assert_eq!(
            captured,
            HashSet::from([
                Act::FormNextField,
                Act::FormPrevField,
                Act::FormSave,
                Act::FormExternalEditor,
                Act::OverlayClose,
                Act::EditorFocus,
                Act::ConceptsDecisions,
                Act::ConceptsProject,
                Act::ConceptsReindex,
                Act::ConceptsUp,
                Act::ConceptsDown,
                Act::ConceptsWhy,
                Act::SkillsAskAgent,
                Act::AttachRepo,
                Act::SkillsHelpPrevAgent,
                Act::SkillsHelpNextAgent,
                // MOD-115 M2 §1.4: a text field's editing keys, all named keys.
                Act::FieldSubmit,
                Act::FieldCancel,
                Act::FieldLeft,
                Act::FieldRight,
                Act::FieldHome,
                Act::FieldEnd,
                Act::FieldDeleteBack,
                Act::FieldDeleteForward,
                Act::FieldLineUp,
                Act::FieldLineDown,
                Act::FieldPageUp,
                Act::FieldPageDown,
                // MOD-112 M5 D12: the item form's reject, offered while its fields capture.
                Act::DraftReject,
                // MOD-118 M3 D16: the compose modal's scope arrows, talk and size keys, offered
                // while describing.
                Act::ComposeScopePrev,
                Act::ComposeScopeNext,
                Act::ComposeTalk,
                Act::ComposeGrowWidth,
                Act::ComposeShrinkWidth,
                Act::ComposeGrowHeight,
                Act::ComposeShrinkHeight,
                Act::ComposeMaximise,
            ])
        );
    }
}
