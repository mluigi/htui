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
    /// `[settings.live_relay]`: the Live relay section (no own action; overrides only; MOD-47 M4
    /// T6c). Appended last, so no other context's position moved.
    SettingsLiveRelay,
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
        Self::SettingsLiveRelay,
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
            Self::SettingsLiveRelay => "settings.live_relay",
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
            Self::SettingsLiveRelay => "Live relay",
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
                | Self::SettingsLiveRelay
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

mod act;
mod defaults;
pub use act::*;
pub use defaults::*;

#[cfg(test)]
mod tests;
