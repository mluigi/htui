//! Every converted view mode's context stack (MOD-67 D3): views import them, never declare one.
//!
//! Each stack opens with the view's own layer ([`Layer::view`]: the mode's own acts plus the
//! shared acts a wider layer offers, PA-3), except [`SETTINGS_TAB`], [`CAPTURE`],
//! and [`ABORT_CONFIRM`] (only `editor.abort`), which have none, and ends
//! with the global layer: unfiltered in a
//! browse mode, [`Layer::modal`] in a capturing or confirming one (D5). Layer order is fixed:
//! view, `settings`, `confirm`, `form`, `common`, `list`, `overlay`, `global` (only the layers
//! present). `keys::DECLARED` lists every one of them with the phrase its collision errors end
//! with. M3 lands them all in T1; the views convert to them lane by lane.
//!
//! M4 adds the Skills and Requirements stacks. Layer order: view, a parent view's `only` layer
//! (the attachments pane over the Library), `settings`/`skills`, `confirm`, `form`, `common`,
//! `list`, `pane`, `overlay`, then the global layers; a capturing Skills mode whose widget passes
//! `Tab` puts `TABS` before `MODAL` (PA-2).
//!
//! M5 adds the Backlog and Chat stacks. A Backlog browse stack is the pane's view layer, then the
//! tail every sub-tab shares: `pane` (narrowed per pane), `backlog`, `common ∩ {edit}`, `list`,
//! global (ANA-26 §7.3); a Backlog capturing or asking mode is its view layer, the shared layers
//! it offers, `MODAL`. Layer order: view, `pane`, `backlog`, `confirm`, `form`, `common`, `list`,
//! global. Each browse stack's tail is written out (a `const` slice cannot be concatenated);
//! `every_backlog_browse_stack_offers_the_tab_and_the_list` pins that all seven share it.
//!
//! M6 adds the queue overlay's and the directory picker's stacks.
//!
//! MOD-115 M2 (blueprint §1.5) adds the shell's and the text fields' layers. Layer order: view,
//! **`field`**, **`choice`**, **`answer`**, then the order above, then **`layout`** and
//! **`history`** right before the unfiltered global layer; an overlay's `QUIT` layer sits right
//! before its last `global ∩ {help}` layer. A capturing stack is one with a `field` layer
//! ([`Stack::captures_text`]); no capturing stack has `layout` or `history` (B1), and
//! `MODAL` admits neither pane key (B2). [`LEAVE`] is the leave dialog's.

use super::{Act, Context, Layer, Stack};

/// Every global act but the pane keys (MOD-115 M2 B2): `ctrl-right` is word-right in a field,
/// so a capturing or confirming mode never moves the pane focus. Nor the tab keys (T6): their
/// `tab`/`backtab` never passed a capturing or confirming mode, and their `ctrl-pgdn`/`ctrl-pgup`
/// would, so a form would start switching tabs; a capturing Skills mode still hands them to the
/// shell through its own `TABS` layer (MOD-67 M4 PA-2).
const MODAL_GLOBALS: &[Act] = &[
    Act::Quit,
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
];

/// The global layer of a capturing or confirming mode: CONTROL, ALT and function keys only, and
/// no pane or tab key (MOD-115 M2 B2).
const MODAL: Layer = Layer::only(Context::Global, MODAL_GLOBALS).with_modal_filter();

/// The unfiltered global layer of a browse mode.
const GLOBAL: Layer = Layer::all(Context::Global);

/// The Settings tab's own layer (section cycling).
const SETTINGS: Layer = Layer::all(Context::Settings);

/// `list ∩ {down, up}`.
const LIST: Layer = Layer::only(Context::List, &[Act::ListDown, Act::ListUp]);

/// `confirm`, both answers.
const CONFIRM: Layer = Layer::all(Context::Confirm);

/// `form ∩ {next_field, prev_field}`.
const FORM_FIELDS: Layer = Layer::only(Context::Form, &[Act::FormNextField, Act::FormPrevField]);

/// `form ∩ {save}`.
const FORM_SAVE: Layer = Layer::only(Context::Form, &[Act::FormSave]);

/// The overlay layer (`overlay.close`).
const OVERLAY: Layer = Layer::all(Context::Overlay);

/// `global ∩ {help}`, unfiltered: a list overlay's global layer.
const HELP: Layer = Layer::only(Context::Global, &[Act::Help]);

/// `global ∩ {next_tab, prev_tab}`, unfiltered: a capturing Skills mode still hands `Tab` and
/// `Shift+Tab` to the shell, the draft kept (MOD-67 M4 PA-2). Always just before `MODAL`.
const TABS: Layer = Layer::only(Context::Global, &[Act::NextTab, Act::PrevTab]);

/// `pane ∩ {scroll_down, scroll_up, page_down, page_up}`.
const PANE_SCROLL: Layer = Layer::only(
    Context::Pane,
    &[
        Act::PaneScrollDown,
        Act::PaneScrollUp,
        Act::PanePageDown,
        Act::PanePageUp,
    ],
);

/// `skills ∩ {switch_view, prev_view}`.
const SKILLS_SWITCH: Layer = Layer::only(
    Context::Skills,
    &[Act::SkillsSwitchView, Act::SkillsPrevView],
);

/// `skills ∩` the verbs Library and Templates browse share.
const SKILLS_BROWSE: Layer = Layer::only(
    Context::Skills,
    &[
        Act::SkillsSwitchView,
        Act::SkillsPrevView,
        Act::SkillsPrevVersion,
        Act::SkillsNextVersion,
        Act::SkillsBase,
        Act::SkillsDiff,
        Act::SkillsEditExternally,
    ],
);

/// The editors' own chords: `skills ∩ {ask_agent}`.
const SKILLS_ASK: Layer = Layer::only(Context::Skills, &[Act::SkillsAskAgent]);

/// `form ∩ {save, external_editor}`: a `TextArea` editor's chords.
const FORM_EDITOR: Layer = Layer::only(Context::Form, &[Act::FormSave, Act::FormExternalEditor]);

/// `form ∩ {next_field, prev_field, save}`: a multi-field form that saves on a chord. Despite
/// the name, three of the four `form` acts (no `external_editor`); [`FORM`] holds all four.
const FORM_ALL: Layer = Layer::only(
    Context::Form,
    &[Act::FormNextField, Act::FormPrevField, Act::FormSave],
);

/// Every `pane` act: a sub-tab that scrolls (Body, Notes, Prompt) and cycles sub-tabs.
const PANE: Layer = Layer::all(Context::Pane);

/// `pane ∩ {page_down, page_up, next_subtab, prev_subtab}`: a sub-tab whose `J`/`K` move a cursor
/// of its own (Runs, Graph, Docs, Reqs).
const PANE_PAGE: Layer = Layer::only(
    Context::Pane,
    &[
        Act::PanePageDown,
        Act::PanePageUp,
        Act::PaneNextSubtab,
        Act::PanePrevSubtab,
    ],
);

/// `pane ∩ {page_down, page_up}`.
const PAGES: Layer = Layer::only(Context::Pane, &[Act::PanePageDown, Act::PanePageUp]);

/// The Backlog tab's own verbs (MOD-67 M5 D1), a shared context every Backlog browse stack has.
const BACKLOG: Layer = Layer::all(Context::Backlog);

/// `common ∩ {edit}`: the Backlog's `e`.
const EDIT: Layer = Layer::only(Context::Common, &[Act::Edit]);

/// `common ∩ {back}`.
const BACK: Layer = Layer::only(Context::Common, &[Act::Back]);

/// Every `list` act: the Backlog list's moves and fold.
const LIST_ALL: Layer = Layer::all(Context::List);

/// `confirm ∩ {no}`: a wait that can only be left.
const NO: Layer = Layer::only(Context::Confirm, &[Act::ConfirmNo]);

/// Every `form` act: a multi-field form with a `TextArea` (the item form, the Docs compose area).
/// All four, `external_editor` included; [`FORM_ALL`] is the three without it (renamed in M6).
const FORM: Layer = Layer::all(Context::Form);

/// Every `field` act (MOD-115 M2 D7): the stack has a text field, so it captures text
/// ([`Stack::captures_text`]). Always right after the view layer.
const FIELD: Layer = Layer::all(Context::Field);

/// Every `choice` act: a form with a choice field (the filter form, the Requirements priority,
/// the close-out warning's resolution).
const CHOICE: Layer = Layer::all(Context::Choice);

/// `choice ∩ {prev, next}`: the item form's pickers, which only move (T5 repair: `toggle`
/// would be listed in the `?` box and do nothing there).
const PICK: Layer = Layer::only(Context::Choice, &[Act::ChoicePrev, Act::ChoiceNext]);

/// `choice ∩ {toggle}`: the attachment form's activation field, which only cycles.
const TOGGLE: Layer = Layer::only(Context::Choice, &[Act::ChoiceToggle]);

/// Every `answer` act: a view that answers a parked request (Runs, Chat).
const ANSWER: Layer = Layer::all(Context::Answer);

/// Every `layout` act (MOD-115 M2 B1): a list + detail browse stack, before its history layer.
const LAYOUT: Layer = Layer::all(Context::Layout);

/// Every `history` act (MOD-115 M2 B1): every tab browse stack, right before [`GLOBAL`].
const HISTORY: Layer = Layer::all(Context::History);

/// `global ∩ {quit}`, filtered (MOD-115 M2 B4): an overlay's way to leave, `ctrl-c` by default,
/// right before its last [`HELP`] layer so `Stack::global` still finds the help layer.
const QUIT: Layer = Layer::only(Context::Global, &[Act::Quit]).with_modal_filter();

/// The layers MOD-115 M2 added to stacks from before it (D8, MD4): in a version-1 file, an act
/// from before M2 that a stack offers only through one of them meets that stack's narrower acts
/// only since M2, so the narrower act keeps a chord they share there (`validate`).
pub(super) const M2_LAYERS: &[Layer] = &[QUIT, LAYOUT, HISTORY];

/// The Settings tab while its section has no stack of its own: section cycling, then global
/// (L-A Q11). `SettingsTab` resolves `settings.next_section`/`prev_section` through it.
pub const SETTINGS_TAB: Stack<'static> = Stack::new(&[SETTINGS, HISTORY, GLOBAL]);

/// A mode that is a text field or an opaque widget and nothing else (PA-7): the agents paste field,
/// the Qdrant URL and key editors, the connection, prompt and queue editors, the boxes tags editor,
/// hierarchy's typed delete, its in-flight delete and its path picker's go-to field, the personas
/// import path and the secrets URL; the Requirements filter (MOD-67 M4); the Runs note, follow-up
/// and typed key, a close-out in flight and the chat composer (MOD-67 M5).
pub const CAPTURE: Stack<'static> = Stack::new(&[FIELD, MODAL]);

/// Settings > Agents, browsing the agent list.
pub const AGENTS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsAgents,
        &[
            Act::AgentsProbe,
            Act::AgentsInstall,
            Act::AgentsAuthenticate,
            Act::AgentsSwitchBox,
            Act::AgentsEditPaths,
            Act::AgentsOpenLink,
            Act::AgentsPasteRedirect,
            Act::AgentsCancel,
        ],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::New, Act::Edit, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Agents, the install consent question (install `Pending`).
pub const AGENTS_CONSENT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsAgents, &[]),
    SETTINGS,
    CONFIRM,
    HISTORY,
    GLOBAL,
]);

/// Settings > Agents, the login method chooser (auth `Choosing`).
pub const AGENTS_CHOOSER: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsAgents,
        &[Act::AgentsChoose, Act::AgentsProbe, Act::AgentsInstall],
    ),
    SETTINGS,
    Layer::only(Context::Confirm, &[Act::ConfirmNo]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Agents, the create/edit form and the paths form.
pub const AGENTS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsAgents, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Hierarchy, browsing the tree.
pub const HIERARCHY_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsHierarchy,
        &[
            Act::HierarchyPrimary,
            Act::HierarchyChoosePath,
            Act::HierarchyInfer,
            Act::HierarchyMemory,
            Act::HierarchyDocuments,
            Act::HierarchyArchive,
        ],
    ),
    SETTINGS,
    Layer::only(
        Context::Common,
        &[Act::Edit, Act::New, Act::Delete, Act::Reload, Act::Dismiss],
    ),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Hierarchy, the editor form; the repo editor's `integrate` row is a choice
/// (MOD-133 M2 E8), as `MEMORY_EDIT`'s kind is.
pub const HIERARCHY_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsHierarchy, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Hierarchy, while a delete counts the rows it would remove.
pub const HIERARCHY_DELETE_COUNTING: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsHierarchy, &[]),
    Layer::only(Context::Confirm, &[Act::ConfirmNo]),
    MODAL,
]);

/// Settings > Hierarchy, the delete warning.
pub const HIERARCHY_DELETE_WARN: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsHierarchy, &[]), CONFIRM, MODAL]);

/// Settings > Hierarchy, the archive question (MOD-145 P21): `j`/`k` move the primary's
/// successor, and the editor's `field.submit`/`field.cancel` (`Enter`/`Esc`) archive and close,
/// as they save and close the Hierarchy forms. No text field is open, but the `[field]` layer
/// makes it a capturing stack: a modal one, which it is.
pub const HIERARCHY_ARCHIVE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsHierarchy, &[]),
    Layer::only(Context::Field, &[Act::FieldSubmit, Act::FieldCancel]),
    LIST,
    MODAL,
]);

/// Settings > Hierarchy > Memory, the list (MOD-163 D22). The pane captures input, so no
/// `SETTINGS` layer: sections do not cycle while it is open. MOD-166 M3 D7 adds the entry's
/// detail, re-confirm, trust mark, and pin and keys form.
pub const MEMORY_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsMemory,
        &[
            Act::MemoryBody,
            Act::MemoryAll,
            Act::MemoryDetail,
            Act::MemoryReconfirm,
            Act::MemoryTrust,
            Act::MemoryFacts,
        ],
    ),
    Layer::only(
        Context::Common,
        &[Act::New, Act::Edit, Act::Delete, Act::Back],
    ),
    LIST,
    MODAL,
]);

/// Settings > Hierarchy > Memory, the form: kind (a choice) and subject (a text field).
pub const MEMORY_EDIT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsMemory, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Hierarchy > Memory, the body editor.
pub const MEMORY_BODY: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsMemory, &[]),
    FIELD,
    FORM_SAVE,
    MODAL,
]);

/// Settings > Hierarchy > Memory, the retire question (asking and in flight).
pub const MEMORY_RETIRE: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsMemory, &[]), CONFIRM, MODAL]);

/// Settings > Hierarchy > Memory, a new entry's subject question: edit the holder, replace it,
/// or back (the `ITEM_DIVERGENCE` shape).
pub const MEMORY_CLASH: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsMemory,
        &[Act::MemoryClashEdit, Act::MemoryClashReplace],
    ),
    BACK,
    MODAL,
]);

/// Settings > Hierarchy > Memory, an amend's subject question (MOD-163 O-1): only "edit it" and
/// back; replacing is offered for a new entry's clash alone.
pub const MEMORY_CLASH_AMEND: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsMemory, &[Act::MemoryClashEdit]),
    BACK,
    MODAL,
]);

/// Settings > Hierarchy > Memory, one entry's detail (MOD-166 M3 D9): the three actions work as
/// in the list, the list's moves scroll it, `Back` returns to the list.
pub const MEMORY_DETAIL: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsMemory,
        &[Act::MemoryReconfirm, Act::MemoryTrust, Act::MemoryFacts],
    ),
    BACK,
    LIST,
    MODAL,
]);

/// Settings > Hierarchy > Memory, a person's entry's pin paths and requirement keys (MOD-166 M3
/// D10): two text rows, the `MEMORY_EDIT` shape with a save.
pub const MEMORY_FACTS: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsMemory, &[]),
    FIELD,
    FORM_ALL,
    MODAL,
]);

/// Settings > Hierarchy > Documents, the list (MOD-147 M3 D9). The pane captures input, as the
/// memory pane does, so no `SETTINGS` layer.
pub const DOCUMENTS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsDocuments,
        &[Act::DocumentsView, Act::DocumentsNewVersion],
    ),
    Layer::only(Context::Common, &[Act::New, Act::Back]),
    LIST,
    MODAL,
]);

/// Settings > Hierarchy > Documents, one version's body, read-only (`j`/`k` scroll too:
/// `VIEW_DEFAULTS`).
pub const DOCUMENTS_VIEW: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsDocuments, &[]),
    PANE_SCROLL,
    BACK,
    MODAL,
]);

/// Settings > Hierarchy > Documents, the form: kind and title (text fields), then `$EDITOR`.
pub const DOCUMENTS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsDocuments, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Kinds, browsing the kinds.
pub const KINDS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsKinds,
        &[Act::KindsNewGraph, Act::KindsGraph, Act::KindsEditor],
    ),
    SETTINGS,
    Layer::only(
        Context::Common,
        &[Act::Edit, Act::New, Act::Delete, Act::Reload, Act::Dismiss],
    ),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Kinds, the editor form.
pub const KINDS_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsKinds, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Kinds, the prefix warning and the delete question (asking and in flight).
pub const KINDS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsKinds, &[]), CONFIRM, MODAL]);

/// The graph editor's canvas (MOD-141 D12): its own acts and the modal global layer only - no
/// `settings`, `common` or `layout`, so `c` is not `common.clear` and `h`/`l` select.
pub const GRAPH_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::GraphEditor,
        &[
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
        ],
    ),
    MODAL,
]);

/// The graph editor while connecting (MOD-141 D12): the directions pick the target, `edit`
/// (Enter) connects here, `close` cancels.
pub const GRAPH_EDITOR_CONNECT: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::GraphEditor,
        &[
            Act::GraphEditorLeft,
            Act::GraphEditorDown,
            Act::GraphEditorUp,
            Act::GraphEditorRight,
            Act::GraphEditorZoomIn,
            Act::GraphEditorZoomOut,
            Act::GraphEditorFit,
            Act::GraphEditorEdit,
            Act::GraphEditorClose,
        ],
    ),
    MODAL,
]);

/// The graph editor's step form (MOD-141 D12, M2 D14): text fields, choices, the field moves,
/// the candidate and part lists, and the part form's open.
pub const GRAPH_EDITOR_NODE_FORM: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::GraphEditor,
        &[
            Act::GraphEditorCandidateAdd,
            Act::GraphEditorCandidateRemove,
            Act::GraphEditorCandidateUp,
            Act::GraphEditorCandidateDown,
            Act::GraphEditorOpenPart,
        ],
    ),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// The graph editor's link form (MOD-141 D12): relation (a choice), predicate and loop limit
/// (text fields).
pub const GRAPH_EDITOR_EDGE_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::GraphEditor, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// The graph editor's part form (MOD-141 M2 D9, D14): text fields and choices, as the link form.
pub const GRAPH_EDITOR_PART_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::GraphEditor, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// The graph editor's links list (MOD-141 D12): rows, relation cycling (it opens the link form),
/// edit, delete, back.
pub const GRAPH_EDITOR_LINKS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::GraphEditorLinks,
        &[Act::LinksEdit, Act::LinksDelete, Act::LinksClose],
    ),
    PICK,
    LIST,
    MODAL,
]);

/// The graph editor's delete question (MOD-141 D12).
pub const GRAPH_EDITOR_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::GraphEditor, &[]), CONFIRM, MODAL]);

/// Settings > Prompt, browsing.
pub const PROMPT_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsPrompt, &[]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Edit, Act::Reload, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Connection, browsing.
pub const CONNECTION_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsConnection,
        &[Act::ConnectionRebuild, Act::ConnectionActivate],
    ),
    SETTINGS,
    Layer::only(
        Context::Common,
        &[Act::Edit, Act::Clear, Act::Reload, Act::Dismiss],
    ),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Connection, the clear-DSN and rebuild questions (asking and in flight).
pub const CONNECTION_CONFIRM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsConnection, &[]),
    CONFIRM,
    MODAL,
]);

/// Settings > Qdrant, browsing.
pub const QDRANT_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsQdrant, &[Act::QdrantAdopt]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Edit, Act::Clear, Act::Reload]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Live relay, browsing (MOD-47 M4 T6c): the URL row's edit and clear, and the re-read.
pub const LIVE_RELAY_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsLiveRelay, &[]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Edit, Act::Clear, Act::Reload]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Qdrant, the clear question.
pub const QDRANT_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsQdrant, &[]), CONFIRM, MODAL]);

/// Settings > Boxes, browsing.
pub const BOXES_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsBoxes,
        &[
            Act::BoxesEditTags,
            Act::BoxesEditQuirks,
            Act::BoxesExecutor,
            Act::BoxesProbe,
            Act::BoxesEditSpec,
            Act::BoxesLogLevel,
            Act::BoxesTools,
            Act::BoxesCancel,
        ],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Reload, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Boxes, the quirks and probe spec editors.
pub const BOXES_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsBoxes, &[]),
    FIELD,
    FORM_SAVE,
    MODAL,
]);

/// Settings > Boxes, the executor question.
pub const BOXES_EXECUTOR: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsBoxes, &[]), CONFIRM, MODAL]);

/// Settings > Boxes, this box's code tools list (MOD-179 M2-D3), with no consent open.
pub const BOXES_TOOLS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsBoxes,
        &[Act::BoxesInstall, Act::BoxesCancel],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Reload, Act::Back]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Boxes, the code tool install question (MOD-179 M2-D4). Its own stack rather than
/// `AGENTS_CONSENT`, whose view layer is Settings > Agents': a `[settings.boxes]` override applies
/// here and a `[settings.agents]` one does not.
pub const BOXES_CONSENT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsBoxes, &[]),
    SETTINGS,
    CONFIRM,
    HISTORY,
    GLOBAL,
]);

/// Settings > Personas, browsing.
pub const PERSONAS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsPersonas,
        &[Act::PersonasBody, Act::PersonasRules, Act::PersonasImport],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::New, Act::Edit, Act::Delete]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Personas, the create/edit form.
pub const PERSONAS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsPersonas, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Personas, the body and rules editors.
pub const PERSONAS_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsPersonas, &[]),
    FIELD,
    FORM_SAVE,
    MODAL,
]);

/// Settings > Personas, the delete question (asking and in flight).
pub const PERSONAS_DELETE: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsPersonas, &[]), CONFIRM, MODAL]);

/// Settings > Personas, the import report.
pub const PERSONAS_REPORT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsPersonas, &[]),
    Layer::only(Context::Common, &[Act::Back]),
    LIST,
    MODAL,
]);

/// Settings > Secrets, browsing.
pub const SECRETS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsSecrets, &[Act::SecretsCheck]),
    SETTINGS,
    Layer::only(
        Context::Common,
        &[Act::Edit, Act::Clear, Act::Reload, Act::Dismiss],
    ),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Secrets, the identity and scope forms.
pub const SECRETS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsSecrets, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings > Secrets, the three clear questions.
pub const SECRETS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsSecrets, &[]), CONFIRM, MODAL]);

/// Settings > Queue, browsing.
pub const QUEUE_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsQueue, &[]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Edit, Act::Reload, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings > Project types, browsing (MOD-146 D8): read-only, so the list moves and the tab's
/// section cycling are all it offers.
pub const PROJECT_TYPES_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsProjectTypes, &[]),
    SETTINGS,
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings › Logging, browsing (MOD-122 D5): no own action, so `[settings.logging]` holds
/// overrides only; `e` edits the row under the cursor (no `Enter` view default, B7). An open
/// editor is [`CAPTURE`]'s.
pub const LOGGING_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsLogging, &[]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Edit, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings › Catalogue, browsing (MOD-117 M1 D14): `U` updates the catalogue; `n`, `e` and `d`
/// are the common ones, as in Settings › Personas.
pub const COMPONENT_CATALOGUE_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsCatalogue, &[Act::CatalogueUpdate]),
    SETTINGS,
    Layer::only(Context::Common, &[Act::New, Act::Edit, Act::Delete]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings › Catalogue, the kind form and the URL form (MOD-117 M1 D13).
pub const COMPONENT_CATALOGUE_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsCatalogue, &[]),
    FIELD,
    FORM_FIELDS,
    MODAL,
]);

/// Settings › Catalogue, the delete question (asking and in flight).
pub const COMPONENT_CATALOGUE_DELETE: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsCatalogue, &[]), CONFIRM, MODAL]);

/// Settings › Targets, browsing (MOD-44 M3 P43): `p` probes and `d` retires; `n` and `r` are the
/// common ones, as in Settings › Boxes.
pub const TARGETS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsTargets,
        &[
            Act::TargetsProbe,
            Act::TargetsRetire,
            Act::TargetsAgents,
            Act::TargetsCancel,
        ],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::New, Act::Reload, Act::Dismiss]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings › Targets, the add form (MOD-44 M3 P38): the kind (a choice, MOD-131 P12) and the
/// kind's text fields, `MEMORY_EDIT`'s shape: the house form keys and the choice's moves.
pub const TARGETS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsTargets, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// Settings › Targets, the retire question (MOD-44 M3 P41), asking and in flight.
pub const TARGETS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SettingsTargets, &[]), CONFIRM, MODAL]);

/// Settings › Targets, a target's agents list (MOD-131 M4 P60), with no question open:
/// `BOXES_TOOLS`' shape, `i` installs and `x` cancels.
pub const TARGETS_AGENTS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SettingsTargets,
        &[Act::TargetsInstall, Act::TargetsCancel],
    ),
    SETTINGS,
    Layer::only(Context::Common, &[Act::Reload, Act::Back]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Settings › Targets, the target install question (MOD-131 M4 P60): `BOXES_CONSENT`'s shape, its
/// own stack so a `[settings.targets]` override applies here.
pub const TARGETS_CONSENT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SettingsTargets, &[]),
    SETTINGS,
    CONFIRM,
    HISTORY,
    GLOBAL,
]);

/// The concepts search overlay: its query field captures, so `?` is text and `F1` is help.
pub const CONCEPTS_QUERY: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Concepts,
        &[
            Act::ConceptsDecisions,
            Act::ConceptsProject,
            Act::ConceptsReindex,
            Act::ConceptsUp,
            Act::ConceptsDown,
            Act::ConceptsWhy,
        ],
    ),
    FIELD,
    OVERLAY,
    QUIT,
    HELP.with_modal_filter(),
]);

/// The schema migration prompt overlay.
pub const MIGRATION: Stack<'static> = Stack::new(&[
    Layer::view(Context::Migration, &[]),
    CONFIRM,
    OVERLAY,
    QUIT,
    HELP,
]);

/// The abort question (MOD-57 M2 R1 M-2): `editor.abort` again aborts; every other key keeps the
/// edit, so no other layer: not even `overlay.close` or `global.help` act there. MOD-115 M2 B4:
/// but `QUIT`, so `ctrl-c` opens the leave dialog from the question too (Task 6).
pub const ABORT_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::only(Context::Editor, &[Act::EditorAbort]), QUIT]);

/// The leave dialog (MOD-115 M2 D6): its own answers (MOD-116 M2 D9 added `leave.stop`), then
/// `global ∩ {help}`. No quit layer: its `ctrl-c` is `leave.confirm`.
pub const LEAVE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Leave,
        &[Act::LeaveConfirm, Act::LeaveStay, Act::LeaveStop],
    ),
    HELP,
]);

/// The waiting list overlay.
pub const WAITING_LIST: Stack<'static> = Stack::new(&[
    Layer::view(Context::Waiting, &[Act::WaitingOpen]),
    LIST,
    OVERLAY,
    QUIT,
    HELP,
]);

/// Skills > Library, browsing (also with a draft handed off to `$EDITOR`).
pub const LIBRARY_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SkillsLibrary,
        &[Act::LibraryImport, Act::LibraryInfo, Act::LibraryAttach],
    ),
    SKILLS_BROWSE,
    Layer::only(Context::Common, &[Act::New, Act::Edit, Act::Reload]),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > Library, the name, description and import path prompts.
pub const LIBRARY_PROMPT: Stack<'static> =
    Stack::new(&[Layer::view(Context::SkillsLibrary, &[]), FIELD, TABS, MODAL]);

/// Skills > Library, the rename form (`Info`).
pub const LIBRARY_INFO: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    FIELD,
    FORM_ALL,
    MODAL,
]);

/// Skills > Library, the editor with no agent help open.
pub const LIBRARY_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    FIELD,
    SKILLS_ASK,
    FORM_EDITOR,
    TABS,
    MODAL,
]);

/// Skills > Library, the import report.
pub const LIBRARY_REPORT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    SKILLS_SWITCH,
    Layer::only(Context::Common, &[Act::Reload, Act::Back]),
    LIST,
    PANE_SCROLL,
    HISTORY,
    GLOBAL,
]);

/// Skills > MCP servers, browsing (MOD-127 M2 T8): the view's own `attach` toggle, the switch,
/// `new`, `edit`, `delete` and `reload`, then the list and pane keys. `delete` is not on the
/// Library's stack: `d` is its diff there.
pub const MCP_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[Act::LibraryAttach]),
    SKILLS_SWITCH,
    Layer::only(
        Context::Common,
        &[Act::New, Act::Edit, Act::Delete, Act::Reload],
    ),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > MCP servers, the server form (MOD-127 M2 T8): text fields, the transport's toggle and
/// the form's own save.
pub const MCP_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    FIELD,
    TOGGLE,
    FORM_ALL,
    MODAL,
]);

/// Skills > MCP servers, the delete question.
pub const MCP_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SkillsLibrary, &[]), CONFIRM, MODAL]);

/// Skills > Commands, browsing (MOD-127 M3 T10): [`MCP_BROWSE`]'s shape, the view's own
/// `attach` toggle, the switch, `new`, `edit`, `delete` and `reload`, then the list and pane keys.
pub const COMMANDS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[Act::LibraryAttach]),
    SKILLS_SWITCH,
    Layer::only(
        Context::Common,
        &[Act::New, Act::Edit, Act::Delete, Act::Reload],
    ),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > Commands, the command editor (MOD-127 M3 T10): two text fields and a multi-line
/// body, moved through and saved by the form's own keys.
pub const COMMANDS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    FIELD,
    FORM_ALL,
    MODAL,
]);

/// Skills > Commands, the delete question.
pub const COMMANDS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SkillsLibrary, &[]), CONFIRM, MODAL]);

/// Skills > Env presets, browsing (MOD-127 M3 T11): [`COMMANDS_BROWSE`]'s shape, the view's own
/// `attach` toggle, the switch, `new`, `edit`, `delete` and `reload`, then the list and pane keys.
pub const ENV_PRESETS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[Act::LibraryAttach]),
    SKILLS_SWITCH,
    Layer::only(
        Context::Common,
        &[Act::New, Act::Edit, Act::Delete, Act::Reload],
    ),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > Env presets, the preset form (MOD-127 M3 T11): two text fields and the multi-line
/// entries, moved through and saved by the form's own keys.
pub const ENV_PRESETS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    FIELD,
    FORM_ALL,
    MODAL,
]);

/// Skills > Env presets, the delete question.
pub const ENV_PRESETS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SkillsLibrary, &[]), CONFIRM, MODAL]);

/// Skills > Tools, browsing (MOD-128 M1 D11): no form and no question. The view's three `[skills]`
/// acts sit beside the switch in one `skills` layer, as the view layer only inherits a shared
/// act a wider layer offers; then `reload` and the list and pane keys. `tools_project`'s `p`
/// wins over `layout.next_preset`'s below it (`SHADOWING`, MOD-115 M2 D4a).
pub const TOOLS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsLibrary, &[]),
    Layer::only(
        Context::Skills,
        &[
            Act::SkillsSwitchView,
            Act::SkillsPrevView,
            Act::SkillsToolsToggle,
            Act::SkillsToolsProject,
            Act::SkillsToolsProbe,
        ],
    ),
    Layer::only(Context::Common, &[Act::Reload]),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > Library > Attachments, browsing the pane (`a` closes it: the Library's toggle).
pub const ATTACH_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SkillsAttach,
        &[Act::AttachChoose, Act::AttachDetach],
    ),
    Layer::only(Context::SkillsLibrary, &[Act::LibraryAttach]),
    SKILLS_SWITCH,
    Layer::only(Context::Common, &[Act::Reload, Act::Back]),
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Skills > Library > Attachments, the attachment form.
pub const ATTACH_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsAttach, &[Act::AttachRepo]),
    FIELD,
    TOGGLE,
    FORM_ALL,
    MODAL,
]);

/// Skills > Library > Attachments, the repo picker.
pub const ATTACH_PICKER: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsAttach, &[Act::AttachChoose]),
    Layer::only(Context::Common, &[Act::Back]),
    LIST,
    MODAL,
]);

/// Skills > Library > Attachments, the detach question.
pub const ATTACH_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::SkillsAttach, &[]), CONFIRM, MODAL]);

/// Skills > Templates, browsing (also with a draft handed off to `$EDITOR`).
pub const TEMPLATES_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsTemplates, &[Act::TemplatesDiffDefault]),
    SKILLS_BROWSE,
    Layer::only(Context::Common, &[Act::New, Act::Edit, Act::Reload]),
    LIST,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Skills > Templates, the name prompt.
pub const TEMPLATES_PROMPT: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsTemplates, &[]),
    FIELD,
    TABS,
    MODAL,
]);

/// Skills > Templates, the editor with no agent help open.
pub const TEMPLATES_EDITOR: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsTemplates, &[]),
    FIELD,
    SKILLS_ASK,
    FORM_EDITOR,
    TABS,
    MODAL,
]);

/// The editors' agent help, its prompt (`Asking`).
pub const HELP_ASKING: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::SkillsHelp,
        &[Act::SkillsHelpPrevAgent, Act::SkillsHelpNextAgent],
    ),
    FIELD,
    TABS,
    MODAL,
]);

/// The editors' agent help while the agent works (starting, streaming, cancelling).
pub const HELP_WAITING: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsHelp, &[Act::SkillsHelpCancel]),
    TABS,
    MODAL,
]);

/// The editors' agent help, its proposal or answer.
pub const HELP_PROPOSAL: Stack<'static> = Stack::new(&[
    Layer::view(Context::SkillsHelp, &[Act::SkillsHelpAccept]),
    Layer::only(Context::Confirm, &[Act::ConfirmNo]),
    PANE_SCROLL,
    TABS,
    MODAL,
]);

/// Requirements, the requirement form (mint and amend). `backlog.item.reject_draft` is the
/// form's on a requirement draft (MOD-118 M4 D14, the item form's precedent); an amend of a
/// requirement itself declines it.
pub const REQUIREMENTS_FORM: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Requirements,
        &[
            Act::RequirementsPriorityMust,
            Act::RequirementsPriorityLater,
        ],
    ),
    FIELD,
    Layer::only(Context::BacklogItem, &[Act::DraftReject]),
    CHOICE,
    FORM_ALL,
    MODAL,
]);

/// Requirements, the area form: a code and a title, so no priority and no choice (T5 repair:
/// sharing [`REQUIREMENTS_FORM`] listed keys the form types as text).
pub const AREA_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::Requirements, &[]),
    FIELD,
    FORM_ALL,
    MODAL,
]);

/// Requirements, the withdraw form (both stages). `backlog.item.reject_draft` is the form's on a
/// requirement draft (MOD-118 M4 D14); a withdraw of a requirement itself declines it.
pub const REQUIREMENTS_WITHDRAW: Stack<'static> = Stack::new(&[
    Layer::view(Context::Requirements, &[]),
    FIELD,
    Layer::only(Context::BacklogItem, &[Act::DraftReject]),
    FORM_SAVE,
    MODAL,
]);

/// The Backlog's Body sub-tab (MOD-67 M5 PA-1), and `DetailTab::key_stack`'s default: no own
/// verb, the pane's scroll and sub-tab cycling, then the tail every Backlog browse stack shares.
pub const BACKLOG_BODY: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogBody, &[]),
    PANE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Runs, browsing (the run list and the flow). `J`/`K` are the step cursor, so the
/// pane layer offers only paging and sub-tab cycling.
pub const RUNS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogRuns,
        &[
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
            Act::RunsCollect,
            Act::RunsStartRun,
            Act::RunsStartOn,
            Act::RunsCloseOut,
            Act::RunsFollowUp,
            Act::RunsToggleView,
            Act::RunsZoomIn,
            Act::RunsZoomOut,
            Act::RunsZoomFit,
        ],
    ),
    ANSWER,
    PANE_PAGE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Runs, the close-out checklist: a choice and a list (MOD-135 M2), [`RUNS_PICK`]'s
/// shape with the choice: `j`/`k` move between the resolution and the suspect citations, the
/// choice keys pick the resolution or flip a citation.
pub const RUNS_CONFIRM: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogRuns, &[Act::RunsAskCoordinator]),
    CHOICE,
    CONFIRM,
    LIST,
    MODAL,
]);

/// Backlog > Runs, the cancel question: yes or no, no choice (T5 repair).
pub const RUNS_CANCEL: Stack<'static> =
    Stack::new(&[Layer::view(Context::BacklogRuns, &[]), CONFIRM, MODAL]);

/// The Workspaces tab's stop or resume question (MOD-116 M2 D6): yes or no, no choice; the
/// `[workspaces]` view default adds `enter` to `confirm.yes`.
pub const WORKSPACES_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::Workspaces, &[]), CONFIRM, MODAL]);

/// Backlog > Runs, the run-on picker (MOD-43 M1 P11), [`WORKSPACES_PICK`]'s shape: `j`/`k` move,
/// `y` chooses, `n`/`Esc` closes.
pub const RUNS_PICK: Stack<'static> =
    Stack::new(&[Layer::view(Context::BacklogRuns, &[]), CONFIRM, LIST, MODAL]);

/// Backlog > Runs, while the close-out counts (it can only be left).
pub const RUNS_COUNTING: Stack<'static> =
    Stack::new(&[Layer::view(Context::BacklogRuns, &[]), NO, MODAL]);

/// Backlog > Runs, the document view (`j`/`k` scroll too: `VIEW_DEFAULTS`).
pub const RUNS_ARTIFACT: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogRuns, &[]),
    PANE_SCROLL,
    BACK,
    MODAL,
]);

/// Backlog > Graph.
pub const BACKLOG_GRAPH: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogGraph,
        &[
            Act::GraphNextRow,
            Act::GraphPrevRow,
            Act::GraphDeeper,
            Act::GraphShallower,
            Act::GraphReroot,
        ],
    ),
    PANE_PAGE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Docs, no compose area open.
pub const BACKLOG_DOCS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogDocs,
        &[
            Act::DocsNextRow,
            Act::DocsPrevRow,
            Act::DocsAdd,
            Act::DocsNewVersion,
        ],
    ),
    PANE_PAGE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Docs, the compose area (kind, title and body).
pub const DOCS_COMPOSE: Stack<'static> =
    Stack::new(&[Layer::view(Context::BacklogDocs, &[]), FIELD, FORM, MODAL]);

/// Backlog > Notes, no compose area open.
pub const BACKLOG_NOTES: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogNotes, &[Act::NotesAdd]),
    PANE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Notes, the compose area (a body only: its `TextArea` takes `Up`/`Down`).
pub const NOTES_COMPOSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogNotes, &[]),
    FIELD,
    FORM_EDITOR,
    MODAL,
]);

/// Backlog > Prompt (MOD-67 M5 PA-1).
pub const BACKLOG_PROMPT: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogPrompt,
        &[Act::PromptNextTemplate, Act::PromptPrevTemplate],
    ),
    PANE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Reqs, browsing the citations.
pub const BACKLOG_REQS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogReqs,
        &[
            Act::ReqsNextRow,
            Act::ReqsPrevRow,
            Act::ReqsReconfirm,
            Act::ReqsCite,
            Act::ReqsUncite,
        ],
    ),
    PANE_PAGE,
    BACKLOG,
    EDIT,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// Backlog > Reqs, the requirement picker.
pub const REQS_PICK: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogReqs,
        &[Act::ReqsNextRow, Act::ReqsPrevRow, Act::ReqsPick],
    ),
    BACK,
    LIST,
    MODAL,
]);

/// Backlog > Reqs, the citation kind question.
pub const REQS_KIND: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogReqs,
        &[Act::ReqsAddresses, Act::ReqsReserves],
    ),
    BACK,
    MODAL,
]);

/// Backlog > Reqs, the uncite question.
pub const REQS_CONFIRM: Stack<'static> =
    Stack::new(&[Layer::view(Context::BacklogReqs, &[]), CONFIRM, MODAL]);

/// The Backlog's filter form (both row kinds).
pub const BACKLOG_FILTER: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogFilter,
        &[Act::FilterNextRow, Act::FilterPrevRow, Act::FilterClear],
    ),
    FIELD,
    CHOICE,
    FORM_FIELDS,
    MODAL,
]);

/// The Backlog's item form (also while it saves). `backlog.item.reject_draft` is the form's on a
/// draft (MOD-112 M5 D12); a new-item or edit form declines it.
pub const ITEM_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogItem, &[Act::DraftReject]),
    FIELD,
    PICK,
    FORM,
    MODAL,
]);

/// Backlog, the status request review modal (MOD-154 D8): `y` accepts, `ctrl-r` rejects,
/// `n`/`Esc` closes. Zero new acts: reuses `backlog.item.reject_draft` and `confirm`.
pub const STATUS_REQUEST_CONFIRM: Stack<'static> = Stack::new(&[
    Layer::view(Context::BacklogItem, &[Act::DraftReject]),
    CONFIRM,
    MODAL,
]);

/// The item form's divergence view.
pub const ITEM_DIVERGENCE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::BacklogItem,
        &[Act::ItemTheirs, Act::ItemMine, Act::ItemSwitchDiff],
    ),
    PAGES,
    BACK,
    LIST,
    MODAL,
]);

/// Chat, idle, live, parked or ended (MOD-67 M5 PA-4: one key arm today).
pub const CHAT_LIVE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Chat,
        &[
            Act::ChatCompose,
            Act::ChatNextAgent,
            Act::ChatCoordinator,
            Act::ChatEnd,
            Act::ChatThoughts,
            Act::ChatTop,
            Act::ChatBottom,
        ],
    ),
    ANSWER,
    LIST,
    HISTORY,
    GLOBAL,
]);

/// Chat, replaying a past chat (read-only).
pub const CHAT_REPLAY: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Chat,
        &[Act::ChatThoughts, Act::ChatTop, Act::ChatBottom],
    ),
    BACK,
    LIST,
    HISTORY,
    GLOBAL,
]);

/// The Logs tab (MOD-122 D4): its own verbs, the list moves **without** `list.bottom` (its `G`
/// is the view's `logs.bottom`, which also jumps there), the pane scroll, then the layout and
/// history layers of a list + detail tab.
pub const LOGS_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Logs,
        &[Act::LogsLevel, Act::LogsFollow, Act::LogsBottom],
    ),
    Layer::only(Context::List, &[Act::ListDown, Act::ListUp, Act::ListTop]),
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// The Workspaces tab (MOD-116 M1 D10): its own verbs (open, MOD-116 M2 D6's stop and resume,
/// M3 D1's new, D9's default target), M3 D14's common edit and delete, every list act (the moves
/// and the fold), every pane act (the scroll and MOD-117 M2 D13 / MOD-118 M1 D5's sub-tab cycle),
/// then the layout and history layers of a list + detail tab.
pub const WORKSPACES_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Workspaces,
        &[
            Act::WorkspacesOpen,
            Act::WorkspacesStop,
            Act::WorkspacesResume,
            Act::WorkspacesNew,
            Act::WorkspacesTarget,
        ],
    ),
    Layer::only(Context::Common, &[Act::Edit, Act::Delete]),
    LIST_ALL,
    PANE,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// The Workspaces tab's requirements sub-tab (MOD-118 M1 D11): the tree's verbs first (`Enter`
/// goes to what a link row names, then `a`, `e`, `W`, `/`, MOD-118 M2 D8's `v` between the tree
/// and the graph, and MOD-118 M3 D16's `N`/`n`, the new-requirement modal), `Esc`, then the
/// workspace verbs the overview sub-tab has but its edit and delete (`e` amends here, `d` is
/// unbound) and its new (`N` is the new requirement here), then the list, pane, layout, history
/// and global layers of [`WORKSPACES_BROWSE`]. No `reload`: its `r` is `workspaces.resume`'s, and the
/// sub-tab re-reads on activation and on an entry change. The sub-tab's own layers come before the
/// workspace verbs (R1 F3): where a key file gives one of each the same chord, the sub-tab's act
/// keeps it here ([`MERGED`]).
pub const WORKSPACES_REQUIREMENTS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Requirements,
        &[
            Act::RequirementsOpen,
            Act::RequirementsNewArea,
            Act::RequirementsAmend,
            Act::RequirementsWithdraw,
            Act::RequirementsFilter,
            Act::RequirementsToggleView,
            Act::RequirementsNew,
        ],
    ),
    Layer::only(Context::Common, &[Act::Back]),
    Layer::only(
        Context::Workspaces,
        &[
            Act::WorkspacesOpen,
            Act::WorkspacesStop,
            Act::WorkspacesResume,
            Act::WorkspacesTarget,
        ],
    ),
    LIST_ALL,
    PANE,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// MOD-118 M1 R1 F3: [`WORKSPACES_BROWSE`] before MOD-118 M1 (`aa8396a1`): the pane scroll, no
/// sub-tab cycle.
const WORKSPACES_BROWSE_BEFORE_M1: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Workspaces,
        &[
            Act::WorkspacesOpen,
            Act::WorkspacesStop,
            Act::WorkspacesResume,
            Act::WorkspacesNew,
            Act::WorkspacesTarget,
        ],
    ),
    Layer::only(Context::Common, &[Act::Edit, Act::Delete]),
    LIST_ALL,
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// MOD-118 M1 R1 F3: the Requirements tab's browse stack (`aa8396a1`), gone with the tab in T5.
const REQUIREMENTS_BROWSE_BEFORE_M1: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Requirements,
        &[
            Act::RequirementsNewArea,
            Act::RequirementsAmend,
            Act::RequirementsWithdraw,
            Act::RequirementsFilter,
        ],
    ),
    Layer::only(Context::Common, &[Act::New, Act::Reload, Act::Back]),
    Layer::only(
        Context::List,
        &[
            Act::ListDown,
            Act::ListUp,
            Act::ListTop,
            Act::ListBottom,
            Act::ListFold,
        ],
    ),
    PANE_SCROLL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// MOD-117 M2 D13 / MOD-118 M1 R1 F3: [`WORKSPACES_COMPONENTS`] without sub-tab cycling, so a key
/// file from before Workspaces sub-tabs that binds `[workspaces]` acts to sub-tab keys still loads.
const WORKSPACES_COMPONENTS_WITHOUT_SUBTABS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Workspaces,
        &[
            Act::WorkspacesOpen,
            Act::WorkspacesStop,
            Act::WorkspacesResume,
            Act::WorkspacesNew,
            Act::WorkspacesTarget,
            Act::WorkspacesUse,
            Act::WorkspacesNextComponent,
            Act::WorkspacesPrevComponent,
            Act::WorkspacesStartStop,
        ],
    ),
    Layer::only(Context::Common, &[Act::Delete]),
    PAGES,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// MOD-118 M1 R1 F3: the stacks MOD-118 M1 (and MOD-117 M2's Workspaces sub-tab strip) built out of
/// older ones, each with the stacks it replaced. Two acts that none of those offered together
/// never met in a key file that loaded before M1, so the validator lets them share a chord the
/// file gave either when they sit in different layers: the narrower keeps it (the sub-tab's own
/// verb over a workspace verb, a view verb over the pane's sub-tab cycle), and such a file still
/// loads. Acts that met before, or share a layer, are checked as everywhere else.
pub static MERGED: &[(Stack<'static>, &[Stack<'static>])] = &[
    (WORKSPACES_BROWSE, &[WORKSPACES_BROWSE_BEFORE_M1]),
    (
        WORKSPACES_COMPONENTS,
        &[WORKSPACES_COMPONENTS_WITHOUT_SUBTABS],
    ),
    (
        WORKSPACES_REQUIREMENTS,
        &[REQUIREMENTS_BROWSE_BEFORE_M1, WORKSPACES_BROWSE_BEFORE_M1],
    ),
];

/// The Workspaces tab's chooser (MOD-116 M3 D1, D14): `j`/`k` move, `y` (or `Enter`, the
/// `[workspaces]` view default) chooses, `n`/`Esc` closes.
pub const WORKSPACES_PICK: Stack<'static> =
    Stack::new(&[Layer::view(Context::Workspaces, &[]), CONFIRM, LIST, MODAL]);

/// The Workspaces tab's forms (MOD-116 M3 D14): the focused field first, the source choice's
/// `h`/`l`, then the form's own `Tab`/`Down` moves (`ITEM_FORM`'s shape, with no save chord and
/// no external editor).
pub const WORKSPACES_FORM: Stack<'static> = Stack::new(&[
    Layer::view(Context::Workspaces, &[]),
    FIELD,
    PICK,
    FORM_FIELDS,
    MODAL,
]);

/// The Workspaces tab's components sub-tab (MOD-117 M2 D13, D15): the browse verbs, a project's
/// use and the component cursor (`J`/`K`, so the pane only pages and switches sub-tabs), the
/// start/stop of the selected component (`space`, MOD-117 M3 D14), the common delete (remove a
/// component), every list act, then the layout and history layers.
pub const WORKSPACES_COMPONENTS: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Workspaces,
        &[
            Act::WorkspacesOpen,
            Act::WorkspacesStop,
            Act::WorkspacesResume,
            Act::WorkspacesNew,
            Act::WorkspacesTarget,
            Act::WorkspacesUse,
            Act::WorkspacesNextComponent,
            Act::WorkspacesPrevComponent,
            Act::WorkspacesStartStop,
        ],
    ),
    Layer::only(Context::Common, &[Act::Delete]),
    PANE_PAGE,
    LIST_ALL,
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// The add-component wizard's pick steps (MOD-117 M2 D14, D15): type, kind and version. `j`/`k`
/// move, `y` (or `Enter`, the `[workspaces]` view default) takes the row and goes on, `n`/`Esc`
/// goes back a step (closes on the first), `U` updates the catalogue.
pub const WORKSPACES_WIZARD_PICK: Stack<'static> = Stack::new(&[
    Layer::view(Context::Workspaces, &[Act::WorkspacesUpdateCatalogue]),
    CONFIRM,
    LIST,
    MODAL,
]);

/// The add-component wizard's toggle steps (MOD-117 M2 D14, D15): services or clouds.
/// [`WORKSPACES_WIZARD_PICK`]'s keys, and `space` ticks the row.
pub const WORKSPACES_WIZARD_TOGGLE: Stack<'static> = Stack::new(&[
    Layer::view(Context::Workspaces, &[Act::WorkspacesUpdateCatalogue]),
    TOGGLE,
    CONFIRM,
    LIST,
    MODAL,
]);

/// The add-component wizard's preview (MOD-117 M2 D14, D15): `y` (or `Enter`) adds, `n`/`Esc`
/// goes back, the pane scroll moves the diff.
pub const WORKSPACES_WIZARD_REVIEW: Stack<'static> = Stack::new(&[
    Layer::view(Context::Workspaces, &[]),
    CONFIRM,
    PANE_SCROLL,
    MODAL,
]);

/// The shell's activity panel while it holds the keys (MOD-122 M3 D10): its own verbs, the
/// list moves **with** `list.bottom` (blueprint F8: no layer here binds `G`), then the layout and
/// history layers of a list + detail tab. No `list.fold` and no `backlog` layer, so `enter` and
/// `f` are the panel's.
pub const ACTIVITY_BROWSE: Stack<'static> = Stack::new(&[
    Layer::view(Context::Activity, &[Act::ActivityOpen, Act::ActivityFilter]),
    Layer::only(
        Context::List,
        &[Act::ListDown, Act::ListUp, Act::ListTop, Act::ListBottom],
    ),
    LAYOUT,
    HISTORY,
    GLOBAL,
]);

/// The queue overlay (MOD-12 M3 D8; MOD-67 M6 D2): its own verbs, the list moves, then the
/// overlay layers the other list overlays compose (`overlay.close`, `global.help`).
pub const QUEUE_OVERLAY: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Queue,
        &[
            Act::QueueMoveDown,
            Act::QueueMoveUp,
            Act::QueuePause,
            Act::QueueDequeue,
            Act::QueueOpen,
        ],
    ),
    LIST,
    OVERLAY,
    QUIT,
    HELP,
]);

/// Settings > Hierarchy, the directory picker while its go-to field is closed (MOD-49; MOD-67 M6
/// D3). With the field open the section is on [`CAPTURE`]: the field types every printable key.
pub const HIERARCHY_PICKER: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Picker,
        &[
            Act::PickerOpen,
            Act::PickerParent,
            Act::PickerChoose,
            Act::PickerChooseDir,
            Act::PickerGoTo,
            Act::PickerHidden,
        ],
    ),
    BACK,
    LIST,
    MODAL,
]);

/// The compose modal while describing (MOD-118 M3 D16, `ui::kit::compose`): the arrows pick the
/// scope (they shadow the field's line moves), `tab` is the talk-it-through slot, the size keys
/// resize; the field types the rest, submits on `field.submit` and closes on `field.cancel`. No
/// `global` pane key nor `layout` key reaches it (`MODAL`), so the `ctrl` arrows are the modal's.
pub const COMPOSE_DESCRIBE: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Compose,
        &[
            Act::ComposeScopePrev,
            Act::ComposeScopeNext,
            Act::ComposeTalk,
            Act::ComposeGrowWidth,
            Act::ComposeShrinkWidth,
            Act::ComposeGrowHeight,
            Act::ComposeShrinkHeight,
            Act::ComposeMaximise,
        ],
    ),
    FIELD,
    MODAL,
]);

/// The compose modal while the rewrite runs (MOD-118 M3 D16): `esc` stops it (the text is
/// reviewed as typed), the size keys resize.
pub const COMPOSE_REWRITING: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Compose,
        &[
            Act::ComposeCancel,
            Act::ComposeGrowWidth,
            Act::ComposeShrinkWidth,
            Act::ComposeGrowHeight,
            Act::ComposeShrinkHeight,
            Act::ComposeMaximise,
        ],
    ),
    MODAL,
]);

/// The compose modal editing a review row's text (MOD-118 M3 D16): a text area, so `enter`
/// breaks the line, `form.save` keeps the edit and `field.cancel` drops it; the size keys
/// resize.
pub const COMPOSE_EDIT: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Compose,
        &[
            Act::ComposeGrowWidth,
            Act::ComposeShrinkWidth,
            Act::ComposeGrowHeight,
            Act::ComposeShrinkHeight,
            Act::ComposeMaximise,
        ],
    ),
    FIELD,
    FORM_SAVE,
    MODAL,
]);

/// The compose modal's discard question (MOD-118 M3 D17): "discard this draft?", or "rewrite
/// again and drop your edits?"; `y` yes, `n`/`esc` no. View-led, as [`WORKSPACES_CONFIRM`] is.
pub const COMPOSE_DISCARD: Stack<'static> = Stack::new(&[
    Layer::view(Context::Compose, &[]),
    Layer::only(Context::Confirm, &[Act::ConfirmYes, Act::ConfirmNo]),
    MODAL,
]);

/// The new-requirement modal's review (MOD-118 M3 D16, `workspaces/requirements/new.rs`): the
/// subject's verbs (`Enter` creates, `e` edits the row's text, `r` rewrites again, `p` the
/// parent, `a` the area, `Space` keeps or drops a proposed project requirement, `Esc` back to the
/// description, `Tab` the talk-it-through slot) and the size keys, the priority's `m`/`l`, the
/// rows' `j`/`k` and the pane scroll. `MODAL`, so no `layout` or `global` pane key meets the
/// `ctrl` arrows.
pub const COMPOSE_REQUIREMENT_REVIEW: Stack<'static> = Stack::new(&[
    Layer::view(
        Context::Compose,
        &[
            Act::ComposeCreate,
            Act::ComposeEdit,
            Act::ComposeRewrite,
            Act::ComposeRefines,
            Act::ComposeArea,
            Act::ComposeKeep,
            Act::ComposeCancel,
            Act::ComposeTalk,
            Act::ComposeGrowWidth,
            Act::ComposeShrinkWidth,
            Act::ComposeGrowHeight,
            Act::ComposeShrinkHeight,
            Act::ComposeMaximise,
        ],
    ),
    Layer::only(
        Context::Requirements,
        &[
            Act::RequirementsPriorityMust,
            Act::RequirementsPriorityLater,
        ],
    ),
    // MOD-118 M4 D14: `backlog.item.reject_draft` rejects the requirement draft the review holds;
    // a review of a typed requirement declines it.
    Layer::only(Context::BacklogItem, &[Act::DraftReject]),
    LIST,
    PANE_SCROLL,
    MODAL,
]);

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;
    use crate::keys::{CATALOGUE, DECLARED, KeyChord, Keys, VIEW_DEFAULTS};

    /// `DECLARED` entries this module does not declare: the shell's own stacks.
    const SHELL: &[Stack<'static>] = &[
        Stack::BASE,
        Stack::OVERLAY,
        Stack::EDITOR_FOCUSED,
        Stack::EDITOR_OPEN,
    ];

    /// `DECLARED` entries that do not open with a view layer.
    const NOT_VIEW_LED: &[Stack<'static>] = &[
        Stack::BASE,
        Stack::OVERLAY,
        Stack::EDITOR_FOCUSED,
        Stack::EDITOR_OPEN,
        SETTINGS_TAB,
        CAPTURE,
        ABORT_CONFIRM,
    ];

    /// A source file under `src/`, with its path (MOD-67 M6 R1: the per-stack act check names
    /// the files it reads).
    macro_rules! source {
        ($path:literal) => {
            ($path, include_str!(concat!("../", $path)))
        };
    }

    /// The views' sources (MOD-67 M3 T7): every file that names a stack of this module or
    /// handles an act a view stack offers.
    const VIEWS: &[(&str, &str)] = &[
        source!("ui/tabs/settings/mod.rs"),
        source!("ui/tabs/settings/agents/mod.rs"),
        source!("ui/tabs/settings/agents/flows.rs"),
        source!("ui/tabs/settings/agents/form.rs"),
        source!("ui/tabs/settings/boxes.rs"),
        source!("ui/tabs/settings/connection.rs"),
        source!("ui/tabs/settings/hierarchy.rs"),
        source!("ui/tabs/settings/memory.rs"),
        source!("ui/tabs/settings/owner_documents.rs"),
        source!("ui/tabs/settings/kinds.rs"),
        source!("ui/graph_editor/mod.rs"),
        source!("ui/tabs/settings/personas.rs"),
        source!("ui/tabs/settings/prompt.rs"),
        source!("ui/tabs/settings/qdrant.rs"),
        source!("ui/tabs/settings/queue.rs"),
        source!("ui/tabs/settings/project_types.rs"),
        source!("ui/tabs/settings/live_relay.rs"),
        source!("ui/tabs/settings/logging.rs"),
        source!("ui/tabs/settings/component_catalogue.rs"),
        source!("ui/tabs/settings/targets.rs"),
        source!("ui/tabs/settings/secrets.rs"),
        source!("ui/overlay/abort_confirm.rs"),
        source!("ui/overlay/concepts_search.rs"),
        source!("ui/overlay/migration_prompt.rs"),
        source!("ui/overlay/queue.rs"),
        source!("ui/overlay/leave.rs"),
        source!("ui/overlay/waiting_list.rs"),
        source!("ui/tabs/skills/mod.rs"),
        source!("ui/tabs/skills/library.rs"),
        source!("ui/tabs/skills/mcp.rs"),
        source!("ui/tabs/skills/commands.rs"),
        source!("ui/tabs/skills/env_presets.rs"),
        source!("ui/tabs/skills/tools.rs"),
        source!("ui/tabs/skills/templates.rs"),
        source!("ui/tabs/skills/attach.rs"),
        source!("ui/tabs/skills/agent_help.rs"),
        source!("ui/tabs/workspaces/requirements/mod.rs"),
        source!("ui/tabs/workspaces/requirements/render.rs"),
        source!("ui/tabs/workspaces/requirements/forms.rs"),
        source!("ui/tabs/workspaces/requirements/new.rs"),
        source!("ui/tabs/backlog/mod.rs"),
        source!("ui/tabs/backlog/filter.rs"),
        source!("ui/tabs/backlog/item_form.rs"),
        source!("ui/tabs/backlog/divergence.rs"),
        source!("ui/tabs/backlog/status_request.rs"),
        source!("ui/tabs/backlog/detail/mod.rs"),
        source!("ui/tabs/backlog/detail/compose.rs"),
        source!("ui/tabs/backlog/detail/documents.rs"),
        source!("ui/tabs/backlog/detail/graph.rs"),
        source!("ui/tabs/backlog/detail/notes.rs"),
        source!("ui/tabs/backlog/detail/prompt.rs"),
        source!("ui/tabs/backlog/detail/requirements.rs"),
        source!("ui/tabs/backlog/detail/runs.rs"),
        source!("ui/tabs/backlog/detail/runs/lines.rs"),
        source!("ui/tabs/chat/mod.rs"),
        source!("ui/tabs/logs/mod.rs"),
        source!("ui/tabs/workspaces/mod.rs"),
        source!("ui/tabs/workspaces/chooser.rs"),
        source!("ui/tabs/workspaces/forms.rs"),
        source!("ui/tabs/workspaces/delete.rs"),
        source!("ui/tabs/workspaces/components.rs"),
        source!("ui/tabs/workspaces/wizard.rs"),
        source!("ui/tabs/workspaces/setup.rs"),
        source!("ui/shell/activity.rs"),
        source!("ui/kit/compose.rs"),
    ];

    /// Act sites beside [`VIEWS`] (MOD-67 M6 D7): files that handle a view stack's acts without
    /// naming a stack (`ChatTop`/`ChatBottom` are named only in the transcript), the directory
    /// picker, whose host names its stack, the kit's pane scroll (MOD-115 M4 T0), and the Runs
    /// pane's run-on picker (MOD-43 M1 P11) and close-out checklist (MOD-135 M2 D4), whose host
    /// names their stacks.
    const ACT_SITES: &[(&str, &str)] = &[
        source!("ui/tabs/chat/transcript.rs"),
        source!("ui/path_picker.rs"),
        source!("ui/kit/scroll.rs"),
        source!("ui/tabs/backlog/detail/runs/run_on.rs"),
        source!("ui/tabs/backlog/detail/runs/checklist.rs"),
    ];

    /// The Settings tab: it switches sections for every section's browse stack.
    const SETTINGS_TAB_RS: &str = "ui/tabs/settings/mod.rs";
    /// The Skills tab: it switches views for the Library's and the Attachments' browse stacks.
    const SKILLS_TAB_RS: &str = "ui/tabs/skills/mod.rs";
    /// The Backlog tab: it handles the `pane`, `backlog`, `common` and `list` acts of every
    /// browsing pane's stack.
    const BACKLOG_TAB_RS: &str = "ui/tabs/backlog/mod.rs";
    /// The chat transcript: it jumps (`chat.top`, `chat.bottom`) for both Chat stacks.
    const TRANSCRIPT_RS: &str = "ui/tabs/chat/transcript.rs";
    /// The directory picker: it handles the picker acts of the Hierarchy stack that hosts it.
    const PATH_PICKER_RS: &str = "ui/path_picker.rs";
    /// The run-on picker (MOD-43 M1 P11): it moves its cursor for the Runs pane that hosts it.
    const RUN_ON_RS: &str = "ui/tabs/backlog/detail/runs/run_on.rs";
    /// The close-out checklist (MOD-135 M2 D4): it moves its cursor for the Runs pane that hosts
    /// it.
    const CHECKLIST_RS: &str = "ui/tabs/backlog/detail/runs/checklist.rs";
    /// The kit's pane scroll (MOD-115 M4 T0): `Scroll::apply` handles the `pane` scroll acts of
    /// the Body sub-tab, which hands them over without naming them.
    const SCROLL_RS: &str = "ui/kit/scroll.rs";
    /// The compose kit (MOD-118 M3 D13): it names the compose stacks the subject's stages take
    /// and handles their size acts and verbs (`compose::verb`) for the subject's review.
    const COMPOSE_RS: &str = "ui/kit/compose.rs";

    /// MOD-115 M2 Task 0: acts a view stack offers whose sites a later task writes: the leave
    /// dialog's (Task 4), the choice, answer and Requirements priority keys (Task 5, the former
    /// `FIXED` sites). Not demanded, so those tasks need not touch this file; Task 6 empties it.
    const PENDING: &[Act] = &[
        Act::LeaveConfirm,
        Act::LeaveStay,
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
    ];

    /// Pairs every stack this module declares with its name (MOD-67 M6 R1 LOW-4).
    macro_rules! by_name {
        ($($stack:ident),* $(,)?) => {
            &[$((stringify!($stack), $stack)),*]
        };
    }

    /// Every stack this module declares, by name, in declaration order.
    const VIEW_STACKS: &[(&str, Stack<'static>)] = by_name![
        SETTINGS_TAB,
        CAPTURE,
        AGENTS_BROWSE,
        AGENTS_CONSENT,
        AGENTS_CHOOSER,
        AGENTS_FORM,
        HIERARCHY_BROWSE,
        HIERARCHY_EDITOR,
        HIERARCHY_DELETE_COUNTING,
        HIERARCHY_DELETE_WARN,
        HIERARCHY_ARCHIVE,
        MEMORY_BROWSE,
        MEMORY_EDIT,
        MEMORY_BODY,
        MEMORY_RETIRE,
        MEMORY_CLASH,
        MEMORY_CLASH_AMEND,
        MEMORY_DETAIL,
        MEMORY_FACTS,
        DOCUMENTS_BROWSE,
        DOCUMENTS_VIEW,
        DOCUMENTS_FORM,
        KINDS_BROWSE,
        KINDS_EDITOR,
        KINDS_CONFIRM,
        GRAPH_EDITOR,
        GRAPH_EDITOR_CONNECT,
        GRAPH_EDITOR_NODE_FORM,
        GRAPH_EDITOR_EDGE_FORM,
        GRAPH_EDITOR_PART_FORM,
        GRAPH_EDITOR_LINKS,
        GRAPH_EDITOR_CONFIRM,
        PROMPT_BROWSE,
        CONNECTION_BROWSE,
        CONNECTION_CONFIRM,
        QDRANT_BROWSE,
        QDRANT_CONFIRM,
        LIVE_RELAY_BROWSE,
        BOXES_BROWSE,
        BOXES_EDITOR,
        BOXES_EXECUTOR,
        BOXES_TOOLS,
        BOXES_CONSENT,
        PERSONAS_BROWSE,
        PERSONAS_FORM,
        PERSONAS_EDITOR,
        PERSONAS_DELETE,
        PERSONAS_REPORT,
        SECRETS_BROWSE,
        SECRETS_FORM,
        SECRETS_CONFIRM,
        QUEUE_BROWSE,
        PROJECT_TYPES_BROWSE,
        LOGGING_BROWSE,
        COMPONENT_CATALOGUE_BROWSE,
        COMPONENT_CATALOGUE_FORM,
        COMPONENT_CATALOGUE_DELETE,
        TARGETS_BROWSE,
        TARGETS_FORM,
        TARGETS_CONFIRM,
        TARGETS_AGENTS,
        TARGETS_CONSENT,
        CONCEPTS_QUERY,
        MIGRATION,
        ABORT_CONFIRM,
        WAITING_LIST,
        LIBRARY_BROWSE,
        LIBRARY_PROMPT,
        LIBRARY_INFO,
        LIBRARY_EDITOR,
        LIBRARY_REPORT,
        MCP_BROWSE,
        MCP_FORM,
        MCP_CONFIRM,
        COMMANDS_BROWSE,
        COMMANDS_FORM,
        COMMANDS_CONFIRM,
        ENV_PRESETS_BROWSE,
        ENV_PRESETS_FORM,
        ENV_PRESETS_CONFIRM,
        TOOLS_BROWSE,
        ATTACH_BROWSE,
        ATTACH_FORM,
        ATTACH_PICKER,
        ATTACH_CONFIRM,
        TEMPLATES_BROWSE,
        TEMPLATES_PROMPT,
        TEMPLATES_EDITOR,
        HELP_ASKING,
        HELP_WAITING,
        HELP_PROPOSAL,
        REQUIREMENTS_FORM,
        AREA_FORM,
        REQUIREMENTS_WITHDRAW,
        BACKLOG_BODY,
        RUNS_BROWSE,
        RUNS_CONFIRM,
        RUNS_CANCEL,
        RUNS_PICK,
        RUNS_COUNTING,
        RUNS_ARTIFACT,
        BACKLOG_GRAPH,
        BACKLOG_DOCS,
        DOCS_COMPOSE,
        BACKLOG_NOTES,
        NOTES_COMPOSE,
        BACKLOG_PROMPT,
        BACKLOG_REQS,
        REQS_PICK,
        REQS_KIND,
        REQS_CONFIRM,
        BACKLOG_FILTER,
        ITEM_FORM,
        ITEM_DIVERGENCE,
        STATUS_REQUEST_CONFIRM,
        CHAT_LIVE,
        CHAT_REPLAY,
        LOGS_BROWSE,
        WORKSPACES_BROWSE,
        WORKSPACES_REQUIREMENTS,
        WORKSPACES_CONFIRM,
        WORKSPACES_PICK,
        WORKSPACES_FORM,
        WORKSPACES_COMPONENTS,
        WORKSPACES_WIZARD_PICK,
        WORKSPACES_WIZARD_TOGGLE,
        WORKSPACES_WIZARD_REVIEW,
        ACTIVITY_BROWSE,
        QUEUE_OVERLAY,
        HIERARCHY_PICKER,
        LEAVE,
        COMPOSE_DESCRIBE,
        COMPOSE_REWRITING,
        COMPOSE_EDIT,
        COMPOSE_DISCARD,
        COMPOSE_REQUIREMENT_REVIEW,
    ];

    /// The files a stack's acts are handled in beside the files that name it (MOD-67 M6 R1
    /// LOW-4): a view hands the keys it does not handle to its host or to a widget it owns.
    /// Every entry must carry an act its stack's naming files do not name.
    const DELEGATES: &[(&str, &[&str])] = &[
        ("AGENTS_BROWSE", &[SETTINGS_TAB_RS]),
        ("AGENTS_CONSENT", &[SETTINGS_TAB_RS]),
        ("AGENTS_CHOOSER", &[SETTINGS_TAB_RS]),
        ("HIERARCHY_BROWSE", &[SETTINGS_TAB_RS]),
        ("KINDS_BROWSE", &[SETTINGS_TAB_RS]),
        ("PROMPT_BROWSE", &[SETTINGS_TAB_RS]),
        ("CONNECTION_BROWSE", &[SETTINGS_TAB_RS]),
        ("QDRANT_BROWSE", &[SETTINGS_TAB_RS]),
        ("LIVE_RELAY_BROWSE", &[SETTINGS_TAB_RS]),
        ("BOXES_BROWSE", &[SETTINGS_TAB_RS]),
        ("BOXES_TOOLS", &[SETTINGS_TAB_RS]),
        ("BOXES_CONSENT", &[SETTINGS_TAB_RS]),
        ("PERSONAS_BROWSE", &[SETTINGS_TAB_RS]),
        ("SECRETS_BROWSE", &[SETTINGS_TAB_RS]),
        ("QUEUE_BROWSE", &[SETTINGS_TAB_RS]),
        ("PROJECT_TYPES_BROWSE", &[SETTINGS_TAB_RS]),
        ("LOGGING_BROWSE", &[SETTINGS_TAB_RS]),
        ("COMPONENT_CATALOGUE_BROWSE", &[SETTINGS_TAB_RS]),
        ("TARGETS_BROWSE", &[SETTINGS_TAB_RS]),
        ("TARGETS_AGENTS", &[SETTINGS_TAB_RS]),
        ("TARGETS_CONSENT", &[SETTINGS_TAB_RS]),
        ("LIBRARY_BROWSE", &[SKILLS_TAB_RS]),
        ("LIBRARY_REPORT", &[SKILLS_TAB_RS]),
        ("MCP_BROWSE", &[SKILLS_TAB_RS]),
        ("COMMANDS_BROWSE", &[SKILLS_TAB_RS]),
        ("ENV_PRESETS_BROWSE", &[SKILLS_TAB_RS]),
        ("TOOLS_BROWSE", &[SKILLS_TAB_RS]),
        ("ATTACH_BROWSE", &[SKILLS_TAB_RS]),
        ("BACKLOG_BODY", &[BACKLOG_TAB_RS, SCROLL_RS]),
        ("BACKLOG_GRAPH", &[BACKLOG_TAB_RS]),
        ("BACKLOG_DOCS", &[BACKLOG_TAB_RS]),
        ("BACKLOG_NOTES", &[BACKLOG_TAB_RS]),
        ("BACKLOG_PROMPT", &[BACKLOG_TAB_RS]),
        ("BACKLOG_REQS", &[BACKLOG_TAB_RS]),
        ("CHAT_LIVE", &[TRANSCRIPT_RS]),
        ("CHAT_REPLAY", &[TRANSCRIPT_RS]),
        ("HIERARCHY_PICKER", &[PATH_PICKER_RS]),
        ("RUNS_PICK", &[RUN_ON_RS]),
        ("RUNS_CONFIRM", &[CHECKLIST_RS]),
        ("COMPOSE_REQUIREMENT_REVIEW", &[COMPOSE_RS]),
    ];

    /// `source`'s production code: up to its test module, its comment lines dropped, so a name
    /// that occurs only in a test or a comment does not count.
    fn production(source: &str) -> String {
        let code = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        code.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether `wanted` occurs in one of `sources` not followed by an identifier character.
    fn names(sources: &[String], wanted: &str) -> bool {
        sources.iter().any(|source| names_in(source, wanted))
    }

    /// Whether `wanted` occurs in `source` not followed by an identifier character.
    fn names_in(source: &str, wanted: &str) -> bool {
        source.match_indices(wanted).any(|(at, _)| {
            !source[at + wanted.len()..]
                .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    }

    /// The stacks `views.rs` declares, by name, read from its source.
    fn declared_names() -> Vec<&'static str> {
        include_str!("views.rs")
            .lines()
            .filter_map(|line| line.strip_prefix("pub const "))
            .filter_map(|rest| rest.split_once(": Stack<'static>").map(|(name, _)| name))
            .collect()
    }

    fn chord(spec: &str) -> KeyChord {
        KeyChord::parse_strict(spec).expect("a valid spec")
    }

    fn resolve(stack: Stack<'_>, spec: &str) -> Vec<Act> {
        Keys::compiled().actions(stack, chord(spec))
    }

    /// MOD-115 M2 §1.5 (the implementer check, mechanised): every view source whose production
    /// code builds a text widget (`TextField`, `TextArea`, the chat `Composer`) names a stack
    /// that captures text, so a mode that feeds one cannot sit on a non-capturing stack alone.
    #[test]
    fn every_view_that_builds_a_text_widget_names_a_capturing_stack() {
        let capturing: Vec<&str> = VIEW_STACKS
            .iter()
            .filter(|(_, stack)| stack.captures_text())
            .map(|&(name, _)| name)
            .collect();
        // A widget's owner whose host names the stack: the Requirements forms (the tab picks
        // `REQUIREMENTS_FORM`/`REQUIREMENTS_WITHDRAW`), the Agents forms (the section picks
        // `AGENTS_FORM`, MOD-115 M3 D7), the directory picker's go-to field (Hierarchy puts it
        // on `CAPTURE`) and the new-requirement modal (the compose kit picks its stage's).
        const HOSTED: &[(&str, &str)] = &[
            (
                "ui/tabs/settings/agents/form.rs",
                "ui/tabs/settings/agents/mod.rs",
            ),
            (
                "ui/tabs/workspaces/requirements/forms.rs",
                "ui/tabs/workspaces/requirements/mod.rs",
            ),
            (PATH_PICKER_RS, "ui/tabs/settings/hierarchy.rs"),
            // MOD-118 M3: the new-requirement modal's describe field and edit area ride the
            // compose kit's stages (`compose::stack`).
            ("ui/tabs/workspaces/requirements/new.rs", COMPOSE_RS),
        ];
        let sources: Vec<(&str, String)> = VIEWS
            .iter()
            .chain(ACT_SITES)
            .map(|&(path, source)| (path, production(source)))
            .collect();
        let code_of = |path: &str| {
            sources
                .iter()
                .find(|(at, _)| *at == path)
                .map(|(_, code)| code)
                .unwrap_or_else(|| panic!("{path} is not a view source"))
        };
        let mut builders = 0;
        let mut bare = Vec::new();
        for (path, code) in &sources {
            if !["TextField::", "TextArea::", "Composer::"]
                .iter()
                .any(|widget| code.contains(widget))
            {
                continue;
            }
            builders += 1;
            let named = HOSTED
                .iter()
                .find(|(owner, _)| owner == path)
                .map_or(code, |&(_, host)| code_of(host));
            if !capturing.iter().any(|name| names_in(named, name)) {
                bare.push(*path);
            }
        }
        assert!(builders > 0, "some view builds a text widget");
        assert_eq!(
            bare,
            Vec::<&str>::new(),
            "build a text widget, name no capturing stack"
        );
    }

    /// MOD-67 M3 T7: every view stack this module declares is the stack of some view. The
    /// shell's own stacks (`SHELL`) are not declared here; a stack nothing names would be
    /// validated (and refuse key files) for a mode no view is ever in.
    #[test]
    fn every_view_stack_is_named_by_a_view() {
        // Production code only, so a stack named only by a test or a doc comment still counts
        // as unnamed.
        let production: Vec<String> = VIEWS.iter().map(|(_, source)| production(source)).collect();
        let named = |name: &str| names(&production, &format!("views::{name}"));
        let declared = declared_names();
        // `BASE`, `OVERLAY` and the editor stacks live in `stack.rs`.
        assert_eq!(
            declared.len(),
            DECLARED
                .iter()
                .filter(|(_, stack)| !SHELL.contains(stack))
                .count(),
            "views.rs stacks vs DECLARED"
        );
        for name in declared {
            assert!(named(name), "no view names views::{name}");
        }
    }

    /// MOD-67 M6 D7 (ANA-26 §8, risk "a stack action no view handles"): every catalogue act is
    /// offered by some declared stack in a layer of its own context, and every act a view stack
    /// offers outside the global, overlay and editor contexts (the shell's), and (MOD-115 M2)
    /// the layout and history contexts (the shell's) and the field context (the shell's
    /// translation turns it into the widgets' own events), is named `Act::X` in
    /// that stack's own files: the production code of the files that name `views::<STACK>`, plus
    /// its [`DELEGATES`] (MOD-67 M6 R1 LOW-4, so an act shared by many stacks is checked for each
    /// stack rather than passing on any view that names it).
    #[test]
    fn every_act_is_offered_by_a_stack_and_handled_by_a_view() {
        for spec in CATALOGUE {
            let offered = DECLARED
                .iter()
                .any(|(_, stack)| stack.view_admits(spec.context, spec.act));
            assert!(
                offered,
                "no declared stack offers [{}] {}",
                spec.context.table(),
                spec.name
            );
        }
        let mut listed: Vec<&str> = VIEW_STACKS.iter().map(|&(name, _)| name).collect();
        let mut declared = declared_names();
        listed.sort_unstable();
        declared.sort_unstable();
        assert_eq!(
            listed, declared,
            "VIEW_STACKS vs the stacks views.rs declares"
        );
        let sources: Vec<(&str, String)> = VIEWS
            .iter()
            .chain(ACT_SITES)
            .map(|&(path, source)| (path, production(source)))
            .collect();
        let source = |path: &str| {
            sources
                .iter()
                .find(|&&(at, _)| at == path)
                .map(|(_, code)| code.as_str())
                .unwrap_or_else(|| panic!("{path} is in neither VIEWS nor ACT_SITES"))
        };
        let mut unhandled = Vec::new();
        for &(name, stack) in VIEW_STACKS {
            let stack_name = format!("views::{name}");
            let own: Vec<&str> = sources
                .iter()
                .filter(|(_, code)| names_in(code, &stack_name))
                .map(|(_, code)| code.as_str())
                .collect();
            let delegates = DELEGATES
                .iter()
                .find(|&&(stack, _)| stack == name)
                .map_or(&[][..], |&(_, paths)| paths);
            let mut used = vec![false; delegates.len()];
            for (index, layer) in stack.layers().iter().enumerate() {
                if matches!(
                    layer.context(),
                    Context::Global
                        | Context::Overlay
                        | Context::Editor
                        | Context::Layout
                        | Context::History
                        | Context::Field
                ) {
                    continue;
                }
                for spec in CATALOGUE
                    .iter()
                    .filter(|spec| spec.context == layer.context() && stack.admits(index, spec.act))
                {
                    let act = format!("Act::{:?}", spec.act);
                    if PENDING.contains(&spec.act) || own.iter().any(|code| names_in(code, &act)) {
                        continue;
                    }
                    let mut handled = false;
                    for (path, used) in delegates.iter().zip(&mut used) {
                        if names_in(source(path), &act) {
                            (*used, handled) = (true, true);
                        }
                    }
                    if !handled {
                        unhandled.push(format!(
                            "{name}: {act} ([{}] {})",
                            spec.context.table(),
                            spec.name
                        ));
                    }
                }
            }
            for (path, used) in delegates.iter().zip(used) {
                assert!(used, "{name}: {path} handles no act its own files do not");
            }
        }
        assert!(
            unhandled.is_empty(),
            "acts no file of their stack handles:\n{}",
            unhandled.join("\n")
        );
        for &(name, _) in DELEGATES {
            assert!(declared.contains(&name), "DELEGATES names no stack {name}");
        }
    }

    mod acts;
    mod layers;
    mod stacks;
}
