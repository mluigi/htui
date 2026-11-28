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

    /// MOD-118 M3 D16: the compose modal's stacks. Describing, the arrows pick the scope ahead of
    /// the field's line moves, `tab` talks, the `ctrl` arrows and `f11` size the modal (no pane
    /// or layout key below) and `enter` submits the field; editing, `enter` is the text area's
    /// and `ctrl-s` keeps the edit; the discard question answers `y`, and `esc` says no.
    #[test]
    fn the_compose_stacks_resolve_their_keys() {
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "up"),
            [Act::ComposeScopePrev, Act::FieldLineUp]
        );
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "down"),
            [Act::ComposeScopeNext, Act::FieldLineDown]
        );
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "ctrl-right"),
            [Act::ComposeGrowWidth]
        );
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "ctrl-left"),
            [Act::ComposeShrinkWidth]
        );
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "ctrl-down"),
            [Act::ComposeGrowHeight]
        );
        assert_eq!(
            resolve(COMPOSE_DESCRIBE, "ctrl-up"),
            [Act::ComposeShrinkHeight]
        );
        assert_eq!(resolve(COMPOSE_DESCRIBE, "f11"), [Act::ComposeMaximise]);
        assert_eq!(resolve(COMPOSE_DESCRIBE, "tab"), [Act::ComposeTalk]);
        assert_eq!(resolve(COMPOSE_DESCRIBE, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(COMPOSE_DESCRIBE, "esc"), [Act::FieldCancel]);
        assert_eq!(resolve(COMPOSE_REWRITING, "esc"), [Act::ComposeCancel]);
        assert_eq!(resolve(COMPOSE_REWRITING, "f11"), [Act::ComposeMaximise]);
        assert_eq!(resolve(COMPOSE_REWRITING, "r"), []);
        assert_eq!(resolve(COMPOSE_EDIT, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(COMPOSE_EDIT, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(COMPOSE_EDIT, "esc"), [Act::FieldCancel]);
        assert_eq!(resolve(COMPOSE_EDIT, "ctrl-up"), [Act::ComposeShrinkHeight]);
        assert_eq!(resolve(COMPOSE_DISCARD, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(COMPOSE_DISCARD, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(COMPOSE_DISCARD, "esc"), [Act::ConfirmNo]);
        // MOD-118 M3 T5: the new-requirement review.
        let review = COMPOSE_REQUIREMENT_REVIEW;
        assert_eq!(resolve(review, "space"), [Act::ComposeKeep]);
        assert_eq!(resolve(review, "p"), [Act::ComposeRefines]);
        assert_eq!(resolve(review, "a"), [Act::ComposeArea]);
        assert_eq!(resolve(review, "e"), [Act::ComposeEdit]);
        assert_eq!(resolve(review, "r"), [Act::ComposeRewrite]);
        assert_eq!(resolve(review, "enter"), [Act::ComposeCreate]);
        assert_eq!(resolve(review, "esc"), [Act::ComposeCancel]);
        assert_eq!(resolve(review, "tab"), [Act::ComposeTalk]);
        assert_eq!(resolve(review, "m"), [Act::RequirementsPriorityMust]);
        assert_eq!(resolve(review, "l"), [Act::RequirementsPriorityLater]);
        assert_eq!(resolve(review, "j"), [Act::ListDown]);
        assert_eq!(resolve(review, "k"), [Act::ListUp]);
        assert_eq!(resolve(review, "ctrl-right"), [Act::ComposeGrowWidth]);
        assert_eq!(resolve(review, "f11"), [Act::ComposeMaximise]);
        for stack in [
            COMPOSE_DESCRIBE,
            COMPOSE_REWRITING,
            COMPOSE_EDIT,
            COMPOSE_DISCARD,
            COMPOSE_REQUIREMENT_REVIEW,
        ] {
            assert!(stack.captures_text() == (stack == COMPOSE_DESCRIBE || stack == COMPOSE_EDIT));
            for spec in ["ctrl-pgdn", "alt-left", "<", "z"] {
                assert_eq!(resolve(stack, spec), [], "{spec}");
            }
        }
    }

    /// MOD-166 M3 D7: the memory pane's four new acts are rebound through `[settings.memory]`,
    /// in the list and over the detail alike.
    #[test]
    fn the_memory_entry_acts_are_configurable() {
        let rebound = crate::keys::load_str(
            "version = 2\n[settings.memory]\ndetail = [\"v\"]\nreconfirm = [\"ctrl-k\"]\n\
             trust = [\"T\"]\npin = [\"P\"]\n",
        )
        .expect("the file loads");
        assert_eq!(
            rebound.actions(MEMORY_BROWSE, chord("v")),
            [Act::MemoryDetail]
        );
        assert_eq!(rebound.actions(MEMORY_BROWSE, chord("enter")), []);
        for stack in [MEMORY_BROWSE, MEMORY_DETAIL] {
            assert_eq!(
                rebound.actions(stack, chord("ctrl-k")),
                [Act::MemoryReconfirm]
            );
            assert_eq!(rebound.actions(stack, chord("T")), [Act::MemoryTrust]);
            assert_eq!(rebound.actions(stack, chord("P")), [Act::MemoryFacts]);
            assert_eq!(rebound.actions(stack, chord("c")), []);
            assert_eq!(rebound.actions(stack, chord("t")), []);
            assert_eq!(rebound.actions(stack, chord("p")), []);
        }
    }

    /// MOD-44 M3 P43: Settings › Targets' probe and retire are rebound through
    /// `[settings.targets]`; `n` and `r` stay the common ones, and the form moves on `Down`/`Up`.
    #[test]
    fn the_targets_acts_are_configurable() {
        assert_eq!(resolve(TARGETS_BROWSE, "p"), [Act::TargetsProbe]);
        assert_eq!(resolve(TARGETS_BROWSE, "d"), [Act::TargetsRetire]);
        assert_eq!(resolve(TARGETS_BROWSE, "n"), [Act::New]);
        assert_eq!(resolve(TARGETS_BROWSE, "r"), [Act::Reload]);
        assert_eq!(
            resolve(TARGETS_FORM, "down").first(),
            Some(&Act::FormNextField)
        );
        assert_eq!(
            resolve(TARGETS_FORM, "up").first(),
            Some(&Act::FormPrevField)
        );
        // MOD-131 P12: the kind row is a choice, so the form resolves as the memory form does.
        for spec in [
            "left", "right", "h", "l", "enter", "esc", "down", "up", "tab",
        ] {
            assert_eq!(
                resolve(TARGETS_FORM, spec),
                resolve(MEMORY_EDIT, spec),
                "{spec}"
            );
        }
        assert_eq!(resolve(TARGETS_CONFIRM, "y"), [Act::ConfirmYes]);
        let rebound = crate::keys::load_str(
            "version = 2\n[settings.targets]\nprobe = [\"P\"]\nretire = [\"X\"]\n",
        )
        .expect("the file loads");
        assert_eq!(
            rebound.actions(TARGETS_BROWSE, chord("P")),
            [Act::TargetsProbe]
        );
        assert_eq!(
            rebound.actions(TARGETS_BROWSE, chord("X")),
            [Act::TargetsRetire]
        );
        assert_eq!(rebound.actions(TARGETS_BROWSE, chord("p")), []);
        assert_eq!(rebound.actions(TARGETS_BROWSE, chord("d")), []);

        // MOD-131 M4 P60: `a` opens a target's agents list; there `i` plans and `x` cancels,
        // and `x` still cancels once the list is left. The question answers `y`/`n`/`Esc`.
        assert_eq!(resolve(TARGETS_BROWSE, "a"), [Act::TargetsAgents]);
        assert_eq!(resolve(TARGETS_BROWSE, "x"), [Act::TargetsCancel]);
        assert_eq!(resolve(TARGETS_AGENTS, "i"), [Act::TargetsInstall]);
        assert_eq!(resolve(TARGETS_AGENTS, "x"), [Act::TargetsCancel]);
        assert_eq!(resolve(TARGETS_AGENTS, "esc"), [Act::Back]);
        assert_eq!(resolve(TARGETS_AGENTS, "r"), [Act::Reload]);
        assert_eq!(resolve(TARGETS_AGENTS, "j").first(), Some(&Act::ListDown));
        assert_eq!(resolve(TARGETS_CONSENT, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(TARGETS_CONSENT, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(TARGETS_CONSENT, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(TARGETS_CONSENT, "i"), []);
        let rebound = crate::keys::load_str(
            "version = 2\n[settings.targets]\nagents = [\"A\"]\ninstall = [\"I\"]\ncancel = \
             [\"C\"]\n",
        )
        .expect("the file loads");
        assert_eq!(
            rebound.actions(TARGETS_BROWSE, chord("A")),
            [Act::TargetsAgents]
        );
        assert_eq!(
            rebound.actions(TARGETS_AGENTS, chord("I")),
            [Act::TargetsInstall]
        );
        assert_eq!(
            rebound.actions(TARGETS_AGENTS, chord("C")),
            [Act::TargetsCancel]
        );
        assert_eq!(rebound.actions(TARGETS_BROWSE, chord("a")), []);
        assert_eq!(rebound.actions(TARGETS_AGENTS, chord("i")), []);
        assert_eq!(rebound.actions(TARGETS_AGENTS, chord("x")), []);
    }

    /// MOD-112 M5 D12: the item form's reject is `ctrl-r` by default, and a `keys.toml`
    /// rebinding moves it.
    #[test]
    fn reject_draft_is_configurable() {
        assert_eq!(resolve(ITEM_FORM, "ctrl-r"), [Act::DraftReject]);
        let rebound =
            crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
                .expect("the file loads");
        assert_eq!(
            rebound.actions(ITEM_FORM, chord("ctrl-j")),
            [Act::DraftReject]
        );
        assert_eq!(rebound.actions(ITEM_FORM, chord("ctrl-r")), []);
        assert_eq!(
            rebound.label(ITEM_FORM, Act::DraftReject).as_deref(),
            Some("Ctrl+j")
        );
    }

    /// MOD-118 M4 D14: a requirement draft is rejected by the item drafts' act, `ctrl-r`, which
    /// joins the new-requirement review and the amend and withdraw forms as it joins the item
    /// form (no act and no stack of its own, so no other key moves), and a rebinding moves it in
    /// every stack at once.
    #[test]
    fn reject_draft_is_the_requirement_review_s_and_forms_too() {
        let stacks = [
            COMPOSE_REQUIREMENT_REVIEW,
            REQUIREMENTS_FORM,
            REQUIREMENTS_WITHDRAW,
        ];
        for stack in stacks {
            assert_eq!(resolve(stack, "ctrl-r"), [Act::DraftReject]);
        }
        // The saves stay what they were.
        assert_eq!(resolve(REQUIREMENTS_FORM, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(REQUIREMENTS_WITHDRAW, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(COMPOSE_REQUIREMENT_REVIEW, "ctrl-s"), []);
        assert_eq!(
            resolve(AREA_FORM, "ctrl-r"),
            [],
            "the area form has no draft"
        );
        let rebound =
            crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
                .expect("the file loads");
        for stack in stacks {
            assert_eq!(rebound.actions(stack, chord("ctrl-j")), [Act::DraftReject]);
            assert_eq!(rebound.actions(stack, chord("ctrl-r")), []);
            assert_eq!(
                rebound.label(stack, Act::DraftReject).as_deref(),
                Some("Ctrl+j")
            );
        }
    }

    /// MOD-154 D8: the status request review modal reuses `backlog.item.reject_draft` (`ctrl-r`)
    /// alongside `confirm` (`y`, `n`/`esc`) and `MODAL`, with zero new acts.
    #[test]
    fn status_request_confirm_resolves_as_designed() {
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "y"), [Act::ConfirmYes]);
        assert_eq!(
            resolve(STATUS_REQUEST_CONFIRM, "ctrl-r"),
            [Act::DraftReject]
        );
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "q"), []);
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "ctrl-c"), [Act::Quit]);
        assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "f1"), [Act::Help]);
        let rebound =
            crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
                .expect("the file loads");
        assert_eq!(
            rebound.actions(STATUS_REQUEST_CONFIRM, chord("ctrl-j")),
            [Act::DraftReject]
        );
        assert_eq!(rebound.actions(STATUS_REQUEST_CONFIRM, chord("ctrl-r")), []);
    }

    /// MOD-115 M2 T6 (blueprint D-15): `MODAL` admits neither the pane keys (B2) nor the tab
    /// keys, so a form never switches tabs, on the default `ctrl-pgdn` or on a `next_tab` rebound
    /// to a chord the modal filter passes; the capturing Skills modes keep them through `TABS`.
    #[test]
    fn a_capturing_mode_never_switches_tabs() {
        assert_eq!(resolve(ITEM_FORM, "ctrl-pgdn"), []);
        assert_eq!(resolve(ITEM_FORM, "ctrl-pgup"), []);
        let rebound = crate::keys::load_str("version = 2\n[global]\nnext_tab = [\"f7\"]\n")
            .expect("the file loads");
        assert_eq!(rebound.actions(ITEM_FORM, chord("f7")), []);
        assert_eq!(rebound.actions(BACKLOG_BODY, chord("f7")), [Act::NextTab]);
        assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-pgdn"), [Act::NextTab]);
    }

    #[test]
    fn the_view_stacks_resolve_as_designed() {
        // MOD-141 D12: the graph editor's canvas has no `common`, `settings` or `layout` layer,
        // so `c` connects, `z` and `q` are nothing and `l` selects; `ctrl-c` still quits.
        assert_eq!(resolve(GRAPH_EDITOR, "c"), [Act::GraphEditorConnect]);
        assert_eq!(resolve(GRAPH_EDITOR, "ctrl-z"), [Act::GraphEditorUndo]);
        assert_eq!(resolve(GRAPH_EDITOR, "z"), []);
        assert_eq!(resolve(GRAPH_EDITOR, "q"), []);
        assert_eq!(resolve(GRAPH_EDITOR, "ctrl-c"), [Act::Quit]);
        assert_eq!(resolve(GRAPH_EDITOR, "l"), [Act::GraphEditorRight]);
        assert_eq!(
            resolve(GRAPH_EDITOR_CONNECT, "enter"),
            [Act::GraphEditorEdit]
        );
        assert_eq!(
            resolve(GRAPH_EDITOR_NODE_FORM, "alt-n"),
            [Act::GraphEditorCandidateAdd]
        );
        assert_eq!(resolve(GRAPH_EDITOR_NODE_FORM, "tab"), [Act::FormNextField]);
        // MOD-141 M2 D14: the step form opens the focused part; the part form is a plain form.
        assert_eq!(
            resolve(GRAPH_EDITOR_NODE_FORM, "alt-e"),
            [Act::GraphEditorOpenPart]
        );
        assert_eq!(resolve(GRAPH_EDITOR_PART_FORM, "tab"), [Act::FormNextField]);
        assert_eq!(resolve(GRAPH_EDITOR_PART_FORM, "alt-e"), []);
        assert_eq!(resolve(GRAPH_EDITOR_PART_FORM, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(GRAPH_EDITOR_LINKS, "h"), [Act::ChoicePrev]);
        assert_eq!(resolve(GRAPH_EDITOR_LINKS, "d"), [Act::LinksDelete]);
        assert_eq!(resolve(GRAPH_EDITOR_LINKS, "j"), [Act::ListDown]);
        assert_eq!(resolve(GRAPH_EDITOR_CONFIRM, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(HIERARCHY_BROWSE, "ctrl-d"), []);
        assert_eq!(resolve(KINDS_BROWSE, "ctrl-d"), []);
        assert_eq!(resolve(HIERARCHY_BROWSE, "d"), [Act::Delete]);
        assert_eq!(resolve(HIERARCHY_BROWSE, "down"), [Act::ListDown]);
        // MOD-116 M3 D14: `N` is the Workspaces tab's now; Hierarchy binds nothing on it.
        assert_eq!(resolve(HIERARCHY_BROWSE, "N"), []);
        // MOD-115 M2 D4: `Tab` moves the pane focus (nothing on a single-pane tab).
        assert_eq!(resolve(HIERARCHY_BROWSE, "tab"), [Act::NextPane]);
        assert_eq!(resolve(HIERARCHY_BROWSE, "ctrl-pgdn"), [Act::NextTab]);
        assert_eq!(resolve(AGENTS_FORM, "tab"), [Act::FormNextField]);
        // MOD-115 M2: a text area takes `Down` too; the form's own move comes first.
        assert_eq!(
            resolve(AGENTS_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(AGENTS_FORM, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(AGENTS_FORM, "ctrl-right"), []);
        assert_eq!(resolve(QUEUE_BROWSE, "enter"), [Act::Edit]);
        assert_eq!(resolve(PROJECT_TYPES_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(PROJECT_TYPES_BROWSE, "k"), [Act::ListUp]);
        assert_eq!(resolve(PROJECT_TYPES_BROWSE, "l"), [Act::NextSection]);
        assert_eq!(resolve(PROJECT_TYPES_BROWSE, "enter"), []);
        // MOD-122 B7: `e` edits, `Enter` is no view default here.
        assert_eq!(resolve(LOGGING_BROWSE, "e"), [Act::Edit]);
        assert_eq!(resolve(LOGGING_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(LOGGING_BROWSE, "l"), [Act::NextSection]);
        assert_eq!(resolve(LOGGING_BROWSE, "esc"), [Act::Dismiss]);
        assert_eq!(resolve(LOGGING_BROWSE, "enter"), []);
        assert_eq!(resolve(MIGRATION, "Y"), [Act::ConfirmYes]);
        assert_eq!(resolve(MIGRATION, "N"), [Act::ConfirmNo]);
        assert_eq!(resolve(PERSONAS_REPORT, "enter"), [Act::Back]);
        assert_eq!(resolve(PERSONAS_BROWSE, "enter"), []);
        assert_eq!(resolve(AGENTS_FORM, "q"), []);
        assert_eq!(resolve(AGENTS_FORM, "f1"), [Act::Help]);
        assert_eq!(resolve(CAPTURE, "tab"), []);
        assert!(!CAPTURE.passes(chord("tab")));
        assert_eq!(resolve(SETTINGS_TAB, "ctrl-l"), []);
        assert_eq!(resolve(SETTINGS_TAB, "l"), [Act::NextSection]);
        assert_eq!(
            resolve(BOXES_BROWSE, "w"),
            [Act::BoxesExecutor, Act::Workspaces]
        );
        // MOD-122 M2 F8: `v` cycles the worker log level; section navigation is untouched.
        assert_eq!(resolve(BOXES_BROWSE, "v"), [Act::BoxesLogLevel]);
        // MOD-179 M2-D3: `c` opens this box's code tools; `i` installs there, `Esc` goes back.
        assert_eq!(resolve(BOXES_BROWSE, "c"), [Act::BoxesTools]);
        assert_eq!(resolve(BOXES_TOOLS, "i"), [Act::BoxesInstall]);
        assert_eq!(resolve(BOXES_TOOLS, "esc"), [Act::Back]);
        assert_eq!(resolve(BOXES_CONSENT, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(BOXES_BROWSE, "shift-right"), [Act::NextSection]);
        assert_eq!(resolve(BOXES_BROWSE, "shift-left"), [Act::PrevSection]);
        assert_eq!(resolve(KINDS_BROWSE, "g"), [Act::KindsGraph]);
        assert_eq!(resolve(KINDS_BROWSE, "enter"), [Act::KindsEditor]);
        assert_eq!(resolve(CONCEPTS_QUERY, "?"), []);
        assert_eq!(resolve(CONCEPTS_QUERY, "f1"), [Act::Help]);
        assert_eq!(
            resolve(CONCEPTS_QUERY, "esc"),
            [Act::FieldCancel, Act::OverlayClose]
        );
        assert_eq!(
            resolve(CONCEPTS_QUERY, "up"),
            [Act::ConceptsUp, Act::FieldLineUp]
        );
        assert_eq!(resolve(CONCEPTS_QUERY, "ctrl-c"), [Act::Quit]);
        assert_eq!(resolve(CONCEPTS_QUERY, "ctrl-e"), [Act::ConceptsWhy]);
        let capital =
            KeyChord::from_event(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::CONTROL));
        assert_eq!(
            Keys::compiled().actions(CONCEPTS_QUERY, capital),
            [Act::ConceptsDecisions]
        );
        assert_eq!(
            resolve(MIGRATION, "esc"),
            [Act::ConfirmNo, Act::OverlayClose]
        );
        // MOD-163 D22: the Hierarchy memory pane; `e` is the clash's own act there, the common
        // edit in the list, and the pane captures input so `h` cycles no section.
        assert_eq!(resolve(HIERARCHY_BROWSE, "m"), [Act::HierarchyMemory]);
        assert_eq!(resolve(MEMORY_CLASH, "e"), [Act::MemoryClashEdit]);
        assert_eq!(resolve(MEMORY_CLASH, "r"), [Act::MemoryClashReplace]);
        assert_eq!(resolve(MEMORY_CLASH, "esc"), [Act::Back]);
        assert_eq!(resolve(MEMORY_CLASH_AMEND, "e"), [Act::MemoryClashEdit]);
        assert_eq!(resolve(MEMORY_CLASH_AMEND, "r"), []);
        assert_eq!(resolve(MEMORY_BROWSE, "e"), [Act::Edit]);
        assert_eq!(resolve(MEMORY_BROWSE, "b"), [Act::MemoryBody]);
        assert_eq!(resolve(MEMORY_BROWSE, "a"), [Act::MemoryAll]);
        assert_eq!(resolve(MEMORY_BROWSE, "d"), [Act::Delete]);
        assert_eq!(resolve(MEMORY_BROWSE, "esc"), [Act::Back]);
        assert_eq!(resolve(MEMORY_BROWSE, "h"), []);
        assert_eq!(resolve(MEMORY_BROWSE, "q"), []);
        assert_eq!(resolve(MEMORY_BODY, "ctrl-s"), [Act::FormSave]);
        assert_eq!(
            resolve(MEMORY_EDIT, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(MEMORY_RETIRE, "y"), [Act::ConfirmYes]);
        // MOD-166 M3 D7: the entry's detail, re-confirm, trust mark, and pin and keys form, in
        // the list and (but the detail itself) over the detail, whose `j`/`k` scroll it.
        assert_eq!(resolve(MEMORY_BROWSE, "enter"), [Act::MemoryDetail]);
        assert_eq!(resolve(MEMORY_BROWSE, "c"), [Act::MemoryReconfirm]);
        assert_eq!(resolve(MEMORY_BROWSE, "t"), [Act::MemoryTrust]);
        assert_eq!(resolve(MEMORY_BROWSE, "p"), [Act::MemoryFacts]);
        assert_eq!(resolve(MEMORY_DETAIL, "c"), [Act::MemoryReconfirm]);
        assert_eq!(resolve(MEMORY_DETAIL, "t"), [Act::MemoryTrust]);
        assert_eq!(resolve(MEMORY_DETAIL, "p"), [Act::MemoryFacts]);
        assert_eq!(resolve(MEMORY_DETAIL, "esc"), [Act::Back]);
        assert_eq!(resolve(MEMORY_DETAIL, "j"), [Act::ListDown]);
        assert_eq!(resolve(MEMORY_DETAIL, "k"), [Act::ListUp]);
        assert_eq!(resolve(MEMORY_DETAIL, "enter"), []);
        assert_eq!(resolve(MEMORY_DETAIL, "e"), []);
        assert_eq!(resolve(MEMORY_DETAIL, "q"), []);
        assert_eq!(resolve(MEMORY_FACTS, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(MEMORY_FACTS, "esc"), [Act::FieldCancel]);
        assert_eq!(resolve(MEMORY_FACTS, "tab"), [Act::FormNextField]);
        assert_eq!(resolve(MEMORY_FACTS, "p"), []);
        assert!(MEMORY_FACTS.captures_text());
        assert!(!MEMORY_DETAIL.captures_text());
        // MOD-133 M2 E8: the repo editor's `integrate` row is a choice, so the Hierarchy editor
        // resolves as the memory form (kind choice and text field) does.
        assert_eq!(
            resolve(HIERARCHY_EDITOR, "left"),
            [Act::FieldLeft, Act::ChoicePrev]
        );
        for spec in [
            "left", "right", "h", "l", "enter", "esc", "down", "up", "tab",
        ] {
            assert_eq!(
                resolve(HIERARCHY_EDITOR, spec),
                resolve(MEMORY_EDIT, spec),
                "{spec}"
            );
        }
        // MOD-147 M3 D9: the Hierarchy owner documents pane; `o` opens it, and it captures input
        // so `h` cycles no section.
        assert_eq!(resolve(HIERARCHY_BROWSE, "o"), [Act::HierarchyDocuments]);
        // MOD-145 P21: `a` opens the archive question, whose `j`/`k` move the successor,
        // `Enter` archives and `Esc` closes.
        assert_eq!(resolve(HIERARCHY_BROWSE, "a"), [Act::HierarchyArchive]);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "j"), [Act::ListDown]);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "k"), [Act::ListUp]);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "esc"), [Act::FieldCancel]);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "y"), []);
        assert_eq!(resolve(HIERARCHY_ARCHIVE, "q"), []);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "enter"), [Act::DocumentsView]);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "v"), [Act::DocumentsNewVersion]);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "n"), [Act::New]);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "esc"), [Act::Back]);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "h"), []);
        assert_eq!(resolve(DOCUMENTS_BROWSE, "q"), []);
        assert_eq!(resolve(DOCUMENTS_VIEW, "j"), [Act::PaneScrollDown]);
        assert_eq!(resolve(DOCUMENTS_VIEW, "k"), [Act::PaneScrollUp]);
        assert_eq!(resolve(DOCUMENTS_VIEW, "esc"), [Act::Back]);
        assert_eq!(
            resolve(DOCUMENTS_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(DOCUMENTS_FORM, "enter"), [Act::FieldSubmit]);
        // MOD-115 M2 D6: the leave dialog (it replaced the quit question).
        assert_eq!(resolve(LEAVE, "enter"), [Act::LeaveConfirm]);
        assert_eq!(resolve(LEAVE, "ctrl-c"), [Act::LeaveConfirm]);
        assert_eq!(resolve(LEAVE, "esc"), [Act::LeaveStay]);
        assert_eq!(resolve(LEAVE, "n"), [Act::LeaveStay]);
        assert_eq!(resolve(LEAVE, "?"), [Act::Help]);
        assert_eq!(resolve(LEAVE, "f1"), [Act::Help]);
        // MOD-116 M2 D9: `S` stops every live workspace gracefully first; `s` is nothing.
        assert_eq!(resolve(LEAVE, "S"), [Act::LeaveStop]);
        assert_eq!(resolve(LEAVE, "s"), []);
        for spec in ["q", "y", "Y"] {
            assert_eq!(resolve(LEAVE, spec), [], "{spec}");
        }
    }

    /// MOD-67 M4 §4.2: the Skills and Requirements stacks.
    #[test]
    fn the_skills_and_requirements_stacks_resolve_as_designed() {
        assert_eq!(resolve(LIBRARY_BROWSE, "l"), [Act::SkillsSwitchView]);
        assert_eq!(resolve(TEMPLATES_BROWSE, "l"), [Act::SkillsSwitchView]);
        // R3: the back half of the switch is its own act, on the same stacks.
        assert_eq!(resolve(LIBRARY_BROWSE, "h"), [Act::SkillsPrevView]);
        assert_eq!(resolve(TEMPLATES_BROWSE, "["), [Act::SkillsPrevView]);
        assert_eq!(resolve(MCP_BROWSE, "shift-left"), [Act::SkillsPrevView]);
        assert_eq!(resolve(COMMANDS_BROWSE, "l"), [Act::SkillsSwitchView]);
        assert_eq!(resolve(COMMANDS_BROWSE, "d"), [Act::Delete]);
        assert_eq!(resolve(COMMANDS_FORM, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(COMMANDS_FORM, "l"), []);
        assert_eq!(resolve(COMMANDS_CONFIRM, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(ENV_PRESETS_BROWSE, "h"), [Act::SkillsPrevView]);
        assert_eq!(resolve(ENV_PRESETS_BROWSE, "a"), [Act::LibraryAttach]);
        assert_eq!(resolve(ENV_PRESETS_FORM, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(ENV_PRESETS_FORM, "h"), []);
        assert_eq!(resolve(ENV_PRESETS_CONFIRM, "y"), [Act::ConfirmYes]);
        // MOD-128 M1 D11: the Tools view's switch and project cycle; `p` is the view's, not the
        // layout's, and `P` still cycles the layouts back.
        assert_eq!(resolve(TOOLS_BROWSE, "space"), [Act::SkillsToolsToggle]);
        assert_eq!(
            resolve(TOOLS_BROWSE, "p"),
            [Act::SkillsToolsProject, Act::LayoutNextPreset]
        );
        assert_eq!(resolve(TOOLS_BROWSE, "P"), [Act::LayoutPrevPreset]);
        assert_eq!(resolve(TOOLS_BROWSE, "l"), [Act::SkillsSwitchView]);
        assert_eq!(resolve(TOOLS_BROWSE, "h"), [Act::SkillsPrevView]);
        assert_eq!(resolve(TOOLS_BROWSE, "r"), [Act::Reload]);
        // MOD-128 M2 D10: `t` refreshes the readiness read, free in this stack.
        assert_eq!(resolve(TOOLS_BROWSE, "t"), [Act::SkillsToolsProbe]);
        for spec in ["n", "e", "d", "a"] {
            assert_eq!(resolve(TOOLS_BROWSE, spec), [], "{spec}");
        }
        for stack in [
            LIBRARY_BROWSE,
            TEMPLATES_BROWSE,
            MCP_BROWSE,
            COMMANDS_BROWSE,
        ] {
            assert_eq!(resolve(stack, "t"), [], "`t` is the Tools view's alone");
        }
        assert_eq!(resolve(LIBRARY_BROWSE, "space"), []);
        assert_eq!(
            resolve(LIBRARY_BROWSE, "p").first(),
            Some(&Act::LayoutNextPreset)
        );
        for spec in ["ctrl-l", "ctrl-h", "alt-l"] {
            assert_eq!(resolve(LIBRARY_BROWSE, spec), [], "{spec}");
            assert_eq!(resolve(TEMPLATES_BROWSE, spec), [], "{spec}");
        }
        assert_eq!(resolve(LIBRARY_BROWSE, ","), [Act::SkillsPrevVersion]);
        assert_eq!(resolve(LIBRARY_BROWSE, "E"), [Act::SkillsEditExternally]);
        assert_eq!(resolve(LIBRARY_BROWSE, "ctrl-e"), []);
        assert_eq!(resolve(LIBRARY_BROWSE, "J"), [Act::PaneScrollDown]);
        assert_eq!(resolve(LIBRARY_BROWSE, "q"), [Act::Quit]);
        // MOD-115 M2 D4: the tab keys are `ctrl-pgdn`/`ctrl-pgup` (the `TABS` layer still hands
        // them to the shell); `Tab` reaches neither the panes (B2) nor the tabs.
        assert_eq!(resolve(LIBRARY_EDITOR, "tab"), []);
        assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-pgdn"), [Act::NextTab]);
        assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-g"), [Act::SkillsAskAgent]);
        assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-e"), [Act::FormExternalEditor]);
        assert_eq!(resolve(LIBRARY_EDITOR, "l"), []);
        assert_eq!(resolve(LIBRARY_EDITOR, "q"), []);
        assert_eq!(resolve(LIBRARY_EDITOR, "f1"), [Act::Help]);
        assert!(!LIBRARY_EDITOR.passes(chord("tab")));
        assert_eq!(
            resolve(LIBRARY_INFO, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(ATTACH_BROWSE, "a"), [Act::LibraryAttach]);
        assert_eq!(resolve(ATTACH_BROWSE, "enter"), [Act::AttachChoose]);
        assert_eq!(resolve(ATTACH_BROWSE, "esc"), [Act::Back]);
        assert_eq!(resolve(ATTACH_FORM, "ctrl-r"), [Act::AttachRepo]);
        assert_eq!(
            resolve(ATTACH_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(ATTACH_FORM, "space"), [Act::ChoiceToggle]);
        assert_eq!(resolve(ATTACH_FORM, "left"), [Act::FieldLeft]);
        assert_eq!(resolve(ATTACH_CONFIRM, "ctrl-y"), []);
        assert_eq!(resolve(TEMPLATES_BROWSE, "D"), [Act::TemplatesDiffDefault]);
        assert_eq!(
            resolve(HELP_ASKING, "down"),
            [Act::SkillsHelpNextAgent, Act::FieldLineDown]
        );
        assert_eq!(resolve(HELP_ASKING, "tab"), []);
        assert_eq!(resolve(HELP_ASKING, "ctrl-pgup"), [Act::PrevTab]);
        assert_eq!(resolve(HELP_PROPOSAL, "y"), [Act::SkillsHelpAccept]);
        assert_eq!(resolve(HELP_PROPOSAL, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(HELP_WAITING, "esc"), [Act::SkillsHelpCancel]);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "ctrl-j"), []);
        assert_eq!(
            resolve(REQUIREMENTS_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(
            resolve(REQUIREMENTS_FORM, "l"),
            [Act::RequirementsPriorityLater, Act::ChoiceNext]
        );
        assert_eq!(
            resolve(REQUIREMENTS_FORM, "m"),
            [Act::RequirementsPriorityMust]
        );
        assert_eq!(
            resolve(REQUIREMENTS_FORM, "left"),
            [Act::FieldLeft, Act::ChoicePrev]
        );
        assert_eq!(resolve(LIBRARY_BROWSE, "z"), [Act::LayoutZoom]);
        assert_eq!(resolve(LIBRARY_BROWSE, "backspace"), [Act::HistoryBack]);
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "f2"),
            [Act::LayoutToggleList]
        );
        assert_eq!(resolve(REQUIREMENTS_FORM, "q"), []);
        assert_eq!(resolve(REQUIREMENTS_WITHDRAW, "tab"), []);
        assert_eq!(resolve(REQUIREMENTS_WITHDRAW, "ctrl-s"), [Act::FormSave]);
    }

    /// MOD-67 M5 §4.2: the Backlog and Chat stacks.
    #[test]
    fn the_backlog_and_chat_stacks_resolve_as_designed() {
        assert_eq!(resolve(BACKLOG_BODY, "j"), [Act::ListDown]);
        assert_eq!(resolve(BACKLOG_BODY, "J"), [Act::PaneScrollDown]);
        assert_eq!(resolve(BACKLOG_BODY, "l"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(BACKLOG_BODY, "m"), [Act::BacklogOpenGraph]);
        assert_eq!(resolve(BACKLOG_BODY, "f"), [Act::BacklogOpenFilter]);
        assert_eq!(resolve(BACKLOG_BODY, "e"), [Act::Edit]);
        assert_eq!(
            resolve(BACKLOG_BODY, "enter"),
            [Act::BacklogReplay, Act::ListFold]
        );
        assert_eq!(resolve(BACKLOG_BODY, "q"), [Act::Quit]);
        for spec in ["ctrl-l", "alt-j", "ctrl-j"] {
            assert_eq!(resolve(BACKLOG_BODY, spec), [], "{spec}");
        }
        assert_eq!(resolve(RUNS_BROWSE, "J"), [Act::RunsNextStep]);
        assert_eq!(resolve(RUNS_BROWSE, "x"), [Act::RunsReject]);
        // MOD-132 M3 P8: `b` collects a parked run's branch.
        assert_eq!(resolve(RUNS_BROWSE, "b"), [Act::RunsCollect]);
        // MOD-43 M1 P11: `O` opens the run-on picker, whose `j`/`k` move and `y` chooses.
        assert_eq!(resolve(RUNS_BROWSE, "O"), [Act::RunsStartOn]);
        assert_eq!(resolve(RUNS_PICK, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(RUNS_PICK, "j"), [Act::ListDown]);
        assert_eq!(resolve(RUNS_PICK, "k"), [Act::ListUp]);
        assert_eq!(resolve(RUNS_PICK, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(RUNS_PICK, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(RUNS_PICK, "O"), []);
        assert_eq!(resolve(RUNS_BROWSE, "+"), [Act::RunsZoomIn]);
        assert_eq!(resolve(RUNS_BROWSE, "pgdn"), [Act::PanePageDown]);
        assert_eq!(
            resolve(RUNS_BROWSE, "enter"),
            [Act::BacklogReplay, Act::ListFold]
        );
        assert_eq!(
            resolve(RUNS_BROWSE, "1"),
            [Act::AnswerOption1, Act::SelectTab1]
        );
        assert_eq!(
            resolve(RUNS_BROWSE, "p"),
            [Act::RunsPromote, Act::LayoutNextPreset]
        );
        assert_eq!(resolve(RUNS_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(RUNS_CONFIRM, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(RUNS_CONFIRM, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(RUNS_CONFIRM, "j"), [Act::ListDown]);
        assert_eq!(resolve(RUNS_CONFIRM, "k"), [Act::ListUp]);
        assert_eq!(resolve(RUNS_CONFIRM, "alt-y"), []);
        assert_eq!(resolve(RUNS_CONFIRM, "q"), []);
        assert!(!RUNS_CONFIRM.passes(chord("y")));
        assert!(RUNS_CONFIRM.passes(chord("alt-y")));
        assert!(RUNS_CONFIRM.passes(chord("f1")));
        assert_eq!(resolve(RUNS_COUNTING, "y"), []);
        assert_eq!(resolve(RUNS_COUNTING, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(RUNS_ARTIFACT, "j"), [Act::PaneScrollDown]);
        assert_eq!(resolve(RUNS_ARTIFACT, "J"), [Act::PaneScrollDown]);
        assert_eq!(resolve(RUNS_ARTIFACT, "esc"), [Act::Back]);
        assert_eq!(resolve(RUNS_ARTIFACT, "down"), []);
        assert_eq!(
            resolve(BACKLOG_GRAPH, "enter"),
            [Act::GraphReroot, Act::BacklogReplay, Act::ListFold]
        );
        assert_eq!(resolve(BACKLOG_GRAPH, "J"), [Act::GraphNextRow]);
        assert_eq!(resolve(BACKLOG_GRAPH, "pgdn"), [Act::PanePageDown]);
        assert_eq!(resolve(BACKLOG_DOCS, "v"), [Act::DocsNewVersion]);
        assert_eq!(resolve(BACKLOG_DOCS, "J"), [Act::DocsNextRow]);
        assert_eq!(
            resolve(DOCS_COMPOSE, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(DOCS_COMPOSE, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(DOCS_COMPOSE, "ctrl-e"), [Act::FormExternalEditor]);
        assert_eq!(resolve(DOCS_COMPOSE, "q"), []);
        assert_eq!(resolve(DOCS_COMPOSE, "f1"), [Act::Help]);
        assert_eq!(resolve(NOTES_COMPOSE, "tab"), []);
        assert_eq!(resolve(NOTES_COMPOSE, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(BACKLOG_NOTES, "a"), [Act::NotesAdd]);
        assert_eq!(resolve(BACKLOG_NOTES, "K"), [Act::PaneScrollUp]);
        assert_eq!(resolve(BACKLOG_PROMPT, "n"), [Act::PromptNextTemplate]);
        assert_eq!(resolve(BACKLOG_PROMPT, "ctrl-n"), []);
        assert_eq!(resolve(BACKLOG_REQS, "c"), [Act::ReqsCite]);
        assert_eq!(resolve(REQS_PICK, "J"), [Act::ReqsNextRow]);
        assert_eq!(resolve(REQS_PICK, "j"), [Act::ListDown]);
        assert_eq!(resolve(REQS_PICK, "enter"), [Act::ReqsPick]);
        assert_eq!(resolve(REQS_PICK, "esc"), [Act::Back]);
        assert_eq!(resolve(REQS_KIND, "a"), [Act::ReqsAddresses]);
        assert_eq!(resolve(REQS_KIND, "esc"), [Act::Back]);
        assert_eq!(resolve(REQS_CONFIRM, "alt-y"), []);
        assert_eq!(resolve(BACKLOG_FILTER, "x"), [Act::FilterClear]);
        assert_eq!(resolve(BACKLOG_FILTER, "j"), [Act::FilterNextRow]);
        assert_eq!(
            resolve(BACKLOG_FILTER, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(BACKLOG_FILTER, "space"), [Act::ChoiceToggle]);
        assert_eq!(resolve(BACKLOG_FILTER, "tab"), [Act::FormNextField]);
        assert_eq!(resolve(BACKLOG_FILTER, "q"), []);
        assert_eq!(
            resolve(ITEM_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(ITEM_FORM, "h"), [Act::ChoicePrev]);
        assert_eq!(resolve(ITEM_FORM, "ctrl-s"), [Act::FormSave]);
        assert_eq!(resolve(ITEM_FORM, "f1"), [Act::Help]);
        assert_eq!(resolve(ITEM_FORM, "q"), []);
        assert_eq!(resolve(ITEM_DIVERGENCE, "T"), [Act::ItemTheirs]);
        assert_eq!(resolve(ITEM_DIVERGENCE, "tab"), [Act::ItemSwitchDiff]);
        assert_eq!(resolve(ITEM_DIVERGENCE, "j"), [Act::ListDown]);
        assert_eq!(resolve(ITEM_DIVERGENCE, "esc"), [Act::Back]);
        assert_eq!(resolve(ITEM_DIVERGENCE, "ctrl-s"), []);
        assert_eq!(resolve(CHAT_LIVE, "enter"), [Act::ChatCompose]);
        assert_eq!(resolve(CHAT_LIVE, "esc"), [Act::ChatEnd]);
        assert_eq!(resolve(CHAT_LIVE, "home"), []);
        assert_eq!(
            resolve(CHAT_LIVE, "1"),
            [Act::AnswerOption1, Act::SelectTab1]
        );
        assert_eq!(resolve(CHAT_LIVE, "backspace"), [Act::HistoryBack]);
        assert_eq!(resolve(CHAT_LIVE, "z"), []);
        assert_eq!(
            resolve(BACKLOG_BODY, "P"),
            [Act::BacklogPauseQueue, Act::LayoutPrevPreset]
        );
        assert_eq!(resolve(BACKLOG_BODY, "ctrl-right"), [Act::NextPane]);
        assert_eq!(resolve(CHAT_LIVE, "q"), [Act::Quit]);
        assert_eq!(resolve(CHAT_REPLAY, "esc"), [Act::Back]);
        assert_eq!(resolve(CHAT_REPLAY, "i"), []);
        assert_eq!(resolve(CHAT_REPLAY, "t"), [Act::ChatThoughts]);
        // MOD-122 D4: the Logs tab's `G` is its own, and its list layer offers no `list.bottom`.
        assert_eq!(resolve(LOGS_BROWSE, "G"), [Act::LogsBottom]);
        assert_eq!(resolve(LOGS_BROWSE, "v"), [Act::LogsLevel]);
        assert_eq!(resolve(LOGS_BROWSE, "F"), [Act::LogsFollow]);
        assert_eq!(resolve(LOGS_BROWSE, "end"), []);
        assert_eq!(resolve(LOGS_BROWSE, "k"), [Act::ListUp]);
        assert_eq!(resolve(LOGS_BROWSE, "K"), [Act::PaneScrollUp]);
        // MOD-116 M1 D10: the Workspaces tab opens on `o`, folds on `enter` (the whole `list`
        // layer), scrolls the detail on `J`/`K`, and keeps `w` (now the tab's own offer).
        assert_eq!(resolve(WORKSPACES_BROWSE, "o"), [Act::WorkspacesOpen]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "enter"), [Act::ListFold]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "G"), [Act::ListBottom]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "J"), [Act::PaneScrollDown]);
        // MOD-118 M1 D5: the detail's sub-tabs cycle on the Backlog's `[pane]` keys.
        assert_eq!(resolve(WORKSPACES_BROWSE, "l"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "]"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "h"), [Act::PanePrevSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "["), [Act::PanePrevSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "w"), [Act::Workspaces]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "backspace"), [Act::HistoryBack]);
        // MOD-116 M2 D6: `s` stops, `r` resumes; the question answers `y`/`enter` and `n`/`esc`,
        // and swallows the list's keys.
        // MOD-118 M1 D11: the requirements sub-tab's own stack: `Enter` opens a link row before
        // the fold (state-guarded), `e` amends, `d` is unbound, `r` resumes (no reload).
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "enter"),
            [Act::RequirementsOpen, Act::ListFold]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "e"),
            [Act::RequirementsAmend]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "W"),
            [Act::RequirementsWithdraw]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "a"),
            [Act::RequirementsNewArea]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "/"),
            [Act::RequirementsFilter]
        );
        // MOD-118 M2 D8: `v` turns the sub-tab between its tree and its graph.
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "v"),
            [Act::RequirementsToggleView]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "n"),
            [Act::RequirementsNew]
        );
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "l"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "h"), [Act::PanePrevSubtab]);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "o"), [Act::WorkspacesOpen]);
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "r"),
            [Act::WorkspacesResume]
        );
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "s"), [Act::WorkspacesStop]);
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "N"),
            [Act::RequirementsNew]
        );
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "T"),
            [Act::WorkspacesTarget]
        );
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "j"), [Act::ListDown]);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "esc"), [Act::Back]);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "d"), []);
        assert_eq!(resolve(WORKSPACES_REQUIREMENTS, "tab"), [Act::NextPane]);
        assert_eq!(
            resolve(WORKSPACES_REQUIREMENTS, "backspace"),
            [Act::HistoryBack]
        );
        assert_eq!(resolve(WORKSPACES_BROWSE, "s"), [Act::WorkspacesStop]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "r"), [Act::WorkspacesResume]);
        assert_eq!(resolve(WORKSPACES_CONFIRM, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(WORKSPACES_CONFIRM, "enter"), [Act::ConfirmYes]);
        assert_eq!(resolve(WORKSPACES_CONFIRM, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(WORKSPACES_CONFIRM, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(WORKSPACES_CONFIRM, "j"), []);
        // MOD-116 M3 D14: `N` opens the chooser, which moves on `j`/`k` and answers
        // `y`/`enter` and `n`/`esc`; the forms capture text, `tab`/`down` move, `h`/`l` cycle
        // the source and `enter` submits.
        assert_eq!(resolve(WORKSPACES_BROWSE, "N"), [Act::WorkspacesNew]);
        // MOD-116 M3 D14 (T4): `e` edits, `d` deletes, `T` sets the default target.
        assert_eq!(resolve(WORKSPACES_BROWSE, "e"), [Act::Edit]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "d"), [Act::Delete]);
        // MOD-117 M2 D13, D15: `l`/`h` switch the detail's sub-tabs on any row; on the
        // components sub-tab `u` cycles a project's use, `J`/`K` move the component cursor,
        // `d` removes, `enter` still folds and the pane only pages.
        assert_eq!(resolve(WORKSPACES_BROWSE, "l"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "h"), [Act::PanePrevSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "]"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_BROWSE, "u"), []);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "u"), [Act::WorkspacesUse]);
        assert_eq!(
            resolve(WORKSPACES_COMPONENTS, "J"),
            [Act::WorkspacesNextComponent]
        );
        assert_eq!(
            resolve(WORKSPACES_COMPONENTS, "K"),
            [Act::WorkspacesPrevComponent]
        );
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "d"), [Act::Delete]);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "e"), []);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "enter"), [Act::ListFold]);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "l"), [Act::PaneNextSubtab]);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "pgdn"), [Act::PanePageDown]);
        assert_eq!(resolve(WORKSPACES_COMPONENTS, "j"), [Act::ListDown]);
        // MOD-117 M3 D14: `space` starts or stops the selected component there alone.
        assert_eq!(
            resolve(WORKSPACES_COMPONENTS, "space"),
            [Act::WorkspacesStartStop]
        );
        assert_eq!(resolve(WORKSPACES_BROWSE, "space"), []);
        assert_eq!(resolve(WORKSPACES_BROWSE, "T"), [Act::WorkspacesTarget]);
        assert_eq!(resolve(WORKSPACES_PICK, "j"), [Act::ListDown]);
        assert_eq!(resolve(WORKSPACES_PICK, "k"), [Act::ListUp]);
        assert_eq!(resolve(WORKSPACES_PICK, "enter"), [Act::ConfirmYes]);
        assert_eq!(resolve(WORKSPACES_PICK, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(WORKSPACES_PICK, "esc"), [Act::ConfirmNo]);
        assert_eq!(resolve(WORKSPACES_PICK, "n"), [Act::ConfirmNo]);
        assert_eq!(resolve(WORKSPACES_PICK, "q"), []);
        assert_eq!(resolve(WORKSPACES_FORM, "tab"), [Act::FormNextField]);
        assert_eq!(
            resolve(WORKSPACES_FORM, "down"),
            [Act::FormNextField, Act::FieldLineDown]
        );
        assert_eq!(resolve(WORKSPACES_FORM, "l"), [Act::ChoiceNext]);
        assert_eq!(resolve(WORKSPACES_FORM, "h"), [Act::ChoicePrev]);
        assert_eq!(resolve(WORKSPACES_FORM, "enter"), [Act::FieldSubmit]);
        assert_eq!(resolve(WORKSPACES_FORM, "esc"), [Act::FieldCancel]);
        assert_eq!(resolve(WORKSPACES_FORM, "q"), []);
        assert_eq!(resolve(WORKSPACES_FORM, "f1"), [Act::Help]);
        // MOD-117 M2 D15: the add-component wizard: `U` updates on the pick and toggle steps,
        // `space` ticks on the toggle step, `enter` is `confirm.yes` (the view default), `n`
        // goes back; the preview scrolls and has no `U`.
        for stack in [WORKSPACES_WIZARD_PICK, WORKSPACES_WIZARD_TOGGLE] {
            assert_eq!(resolve(stack, "U"), [Act::WorkspacesUpdateCatalogue]);
            assert_eq!(resolve(stack, "enter"), [Act::ConfirmYes]);
            assert_eq!(resolve(stack, "y"), [Act::ConfirmYes]);
            assert_eq!(resolve(stack, "n"), [Act::ConfirmNo]);
            assert_eq!(resolve(stack, "esc"), [Act::ConfirmNo]);
            assert_eq!(resolve(stack, "j"), [Act::ListDown]);
            assert_eq!(resolve(stack, "k"), [Act::ListUp]);
            assert_eq!(resolve(stack, "N"), []);
            assert_eq!(resolve(stack, "f1"), [Act::Help]);
        }
        assert_eq!(resolve(WORKSPACES_WIZARD_PICK, "space"), []);
        assert_eq!(
            resolve(WORKSPACES_WIZARD_TOGGLE, "space"),
            [Act::ChoiceToggle]
        );
        assert_eq!(resolve(WORKSPACES_WIZARD_REVIEW, "U"), []);
        assert_eq!(
            resolve(WORKSPACES_WIZARD_REVIEW, "enter"),
            [Act::ConfirmYes]
        );
        assert_eq!(resolve(WORKSPACES_WIZARD_REVIEW, "y"), [Act::ConfirmYes]);
        assert_eq!(resolve(WORKSPACES_WIZARD_REVIEW, "n"), [Act::ConfirmNo]);
        assert_eq!(
            resolve(WORKSPACES_WIZARD_REVIEW, "J"),
            [Act::PaneScrollDown]
        );
        assert_eq!(
            resolve(WORKSPACES_WIZARD_REVIEW, "pgdn"),
            [Act::PanePageDown]
        );
        assert_eq!(resolve(WORKSPACES_WIZARD_REVIEW, "j"), []);
        // MOD-122 M3 D10: the activity panel's `enter` and `f` are its own (no `list.fold`, no
        // `backlog` layer), its `G` is `list.bottom` (F8), and it has no pane scroll.
        assert_eq!(resolve(ACTIVITY_BROWSE, "enter"), [Act::ActivityOpen]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "f"), [Act::ActivityFilter]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "j"), [Act::ListDown]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "k"), [Act::ListUp]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "g"), [Act::ListTop]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "G"), [Act::ListBottom]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "K"), []);
        assert_eq!(resolve(ACTIVITY_BROWSE, "tab"), [Act::NextPane]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "backspace"), [Act::HistoryBack]);
        assert_eq!(resolve(ACTIVITY_BROWSE, "q"), [Act::Quit]);
    }

    /// MOD-67 M6 §4.3: the queue overlay's and the directory picker's stacks.
    #[test]
    fn the_queue_overlay_and_picker_stacks_resolve_as_designed() {
        assert_eq!(resolve(QUEUE_OVERLAY, "J"), [Act::QueueMoveDown]);
        assert_eq!(resolve(QUEUE_OVERLAY, "K"), [Act::QueueMoveUp]);
        assert_eq!(resolve(QUEUE_OVERLAY, "P"), [Act::QueuePause]);
        assert_eq!(resolve(QUEUE_OVERLAY, "Q"), [Act::QueueDequeue]);
        assert_eq!(resolve(QUEUE_OVERLAY, "enter"), [Act::QueueOpen]);
        assert_eq!(resolve(QUEUE_OVERLAY, "j"), [Act::ListDown]);
        assert_eq!(resolve(QUEUE_OVERLAY, "down"), [Act::ListDown]);
        assert_eq!(resolve(QUEUE_OVERLAY, "esc"), [Act::OverlayClose]);
        assert_eq!(resolve(QUEUE_OVERLAY, "?"), [Act::Help]);
        assert_eq!(resolve(QUEUE_OVERLAY, "f1"), [Act::Help]);
        for spec in ["ctrl-j", "alt-J", "q", "1"] {
            assert_eq!(resolve(QUEUE_OVERLAY, spec), [], "{spec}");
        }
        // The global layer is the unfiltered `HELP`; the overlay is modal at the shell.
        assert!(QUEUE_OVERLAY.passes(chord("q")));

        for spec in ["enter", "l"] {
            assert_eq!(resolve(HIERARCHY_PICKER, spec), [Act::PickerOpen], "{spec}");
        }
        for spec in ["h", "backspace"] {
            assert_eq!(
                resolve(HIERARCHY_PICKER, spec),
                [Act::PickerParent],
                "{spec}"
            );
        }
        assert_eq!(resolve(HIERARCHY_PICKER, "s"), [Act::PickerChoose]);
        assert_eq!(resolve(HIERARCHY_PICKER, "S"), [Act::PickerChooseDir]);
        assert_eq!(resolve(HIERARCHY_PICKER, "/"), [Act::PickerGoTo]);
        assert_eq!(resolve(HIERARCHY_PICKER, "."), [Act::PickerHidden]);
        assert_eq!(resolve(HIERARCHY_PICKER, "esc"), [Act::Back]);
        assert_eq!(resolve(HIERARCHY_PICKER, "j"), [Act::ListDown]);
        for spec in ["q", "?", "1"] {
            assert_eq!(resolve(HIERARCHY_PICKER, spec), [], "{spec}");
        }
        assert_eq!(resolve(HIERARCHY_PICKER, "f1"), [Act::Help]);
        assert_eq!(resolve(HIERARCHY_PICKER, "ctrl-f"), [Act::Find]);
        assert!(!HIERARCHY_PICKER.passes(chord("q")));
        assert!(HIERARCHY_PICKER.passes(chord("ctrl-j")));
    }

    /// MOD-67 M5 §4 (D5): every Backlog browse stack ends in the same tail, so the Backlog
    /// tab's own verbs and the list's resolve on every sub-tab.
    #[test]
    fn every_backlog_browse_stack_offers_the_tab_and_the_list() {
        for (name, stack) in [
            ("BACKLOG_BODY", BACKLOG_BODY),
            ("RUNS_BROWSE", RUNS_BROWSE),
            ("BACKLOG_GRAPH", BACKLOG_GRAPH),
            ("BACKLOG_DOCS", BACKLOG_DOCS),
            ("BACKLOG_NOTES", BACKLOG_NOTES),
            ("BACKLOG_PROMPT", BACKLOG_PROMPT),
            ("BACKLOG_REQS", BACKLOG_REQS),
        ] {
            assert_eq!(resolve(stack, "f"), [Act::BacklogOpenFilter], "{name}");
            assert_eq!(resolve(stack, "N"), [Act::BacklogNewItem], "{name}");
            assert_eq!(resolve(stack, "e"), [Act::Edit], "{name}");
            assert_eq!(resolve(stack, "l"), [Act::PaneNextSubtab], "{name}");
            assert_eq!(resolve(stack, "G"), [Act::ListBottom], "{name}");
            let enter = resolve(stack, "enter");
            assert!(
                enter.contains(&Act::BacklogReplay) && enter.contains(&Act::ListFold),
                "{name}: {enter:?}"
            );
            assert_eq!(resolve(stack, "q"), [Act::Quit], "{name}");
            let layers = stack.layers();
            // MOD-115 M2 B1: the layout and history layers close the tail.
            assert_eq!(
                layers[layers.len() - 6..],
                [BACKLOG, EDIT, LIST_ALL, LAYOUT, HISTORY, GLOBAL],
                "{name}"
            );
        }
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

    /// MOD-115 M2 §1.5, B1-B3: exactly the blueprint's stacks capture text (a `[field]` layer,
    /// right after the view layer, in a stack whose global layer is modal); no capturing stack
    /// has the layout or history layer; no modal global layer admits the pane keys; the layout
    /// and history layers sit right before an unfiltered global layer.
    #[test]
    fn the_m2_layers_sit_where_the_blueprint_puts_them() {
        let capturing: Vec<&str> = VIEW_STACKS
            .iter()
            .filter(|(_, stack)| stack.captures_text())
            .map(|&(name, _)| name)
            .collect();
        assert_eq!(
            capturing,
            [
                "CAPTURE",
                "AGENTS_FORM",
                "HIERARCHY_EDITOR",
                // MOD-145 P21: the archive question answers on the field's submit and cancel.
                "HIERARCHY_ARCHIVE",
                "MEMORY_EDIT",
                "MEMORY_BODY",
                "MEMORY_FACTS",
                "DOCUMENTS_FORM",
                "KINDS_EDITOR",
                "GRAPH_EDITOR_NODE_FORM",
                "GRAPH_EDITOR_EDGE_FORM",
                "GRAPH_EDITOR_PART_FORM",
                "BOXES_EDITOR",
                "PERSONAS_FORM",
                "PERSONAS_EDITOR",
                "SECRETS_FORM",
                "COMPONENT_CATALOGUE_FORM",
                "TARGETS_FORM",
                "CONCEPTS_QUERY",
                "LIBRARY_PROMPT",
                "LIBRARY_INFO",
                "LIBRARY_EDITOR",
                "MCP_FORM",
                "COMMANDS_FORM",
                "ENV_PRESETS_FORM",
                "ATTACH_FORM",
                "TEMPLATES_PROMPT",
                "TEMPLATES_EDITOR",
                "HELP_ASKING",
                "REQUIREMENTS_FORM",
                "AREA_FORM",
                "REQUIREMENTS_WITHDRAW",
                "DOCS_COMPOSE",
                "NOTES_COMPOSE",
                "BACKLOG_FILTER",
                "ITEM_FORM",
                "WORKSPACES_FORM",
                "COMPOSE_DESCRIBE",
                "COMPOSE_EDIT",
            ]
        );
        for &(phrase, stack) in DECLARED {
            let layers = stack.layers();
            let at = |layer: Layer| layers.iter().position(|&here| here == layer);
            if let Some(field) = at(FIELD) {
                assert_eq!(field, usize::from(layers[0].inherits()), "{phrase}: field");
                let (_, global) = stack.global().expect("a global layer");
                assert!(
                    global.is_modal(),
                    "{phrase}: captures under an unfiltered layer"
                );
                assert!(at(LAYOUT).is_none() && at(HISTORY).is_none(), "{phrase}");
            }
            for (index, layer) in layers.iter().enumerate() {
                if layer.context() == Context::Global && layer.is_modal() {
                    assert!(
                        !stack.admits(index, Act::NextPane) && !stack.admits(index, Act::PrevPane),
                        "{phrase}: a modal layer offers the pane keys"
                    );
                }
            }
            if let Some(history) = at(HISTORY) {
                assert_eq!(
                    layers[history + 1],
                    GLOBAL,
                    "{phrase}: history before global"
                );
                if let Some(layout) = at(LAYOUT) {
                    assert_eq!(layout + 1, history, "{phrase}: layout before history");
                }
            } else {
                assert!(at(LAYOUT).is_none(), "{phrase}: layout without history");
            }
        }
        assert_eq!(resolve(AGENTS_FORM, "ctrl-left"), []);
        assert_eq!(resolve(SETTINGS_TAB, "backspace"), [Act::HistoryBack]);
        assert_eq!(resolve(SETTINGS_TAB, "z"), []);
        assert_eq!(resolve(LEAVE, "enter"), [Act::LeaveConfirm]);
        assert_eq!(resolve(LEAVE, "n"), [Act::LeaveStay]);
        assert_eq!(resolve(LEAVE, "esc"), [Act::LeaveStay]);
        assert_eq!(resolve(LEAVE, "?"), [Act::Help]);
        assert_eq!(resolve(LEAVE, "q"), []);
        assert_eq!(resolve(RUNS_CONFIRM, "h"), [Act::ChoicePrev]);
        assert_eq!(resolve(ABORT_CONFIRM, "ctrl-c"), [Act::Quit]);
        assert_eq!(resolve(ABORT_CONFIRM, "q"), []);
    }

    /// MOD-67 M4 D5: a capturing or confirming mode never offers the Skills view switch, so a
    /// letter it types never switches views.
    #[test]
    fn no_capturing_stack_offers_the_view_switch() {
        for &(phrase, stack) in DECLARED {
            let Some((_, global)) = stack.global() else {
                continue;
            };
            if !global.is_modal() {
                continue;
            }
            // Where a row of the act could sit: a `skills` layer, or a view layer inheriting it.
            for (index, layer) in stack.layers().iter().enumerate() {
                let holds = layer.context() == Context::Skills || layer.inherits();
                for act in [Act::SkillsSwitchView, Act::SkillsPrevView] {
                    assert!(
                        !(holds && stack.admits(index, act)),
                        "{phrase}: layer {index} offers {act:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_view_layer_comes_first_and_every_modal_stack_ends_modal() {
        let views: Vec<_> = DECLARED
            .iter()
            .filter(|(_, stack)| !NOT_VIEW_LED.contains(stack))
            .collect();
        // MOD-146 D8: Settings > Project types' browse stack is the 76th; MOD-122 D5:
        // Settings > Logging's the 77th, D4: the Logs tab's the 78th; MOD-163 D22 (and O-1): the
        // Hierarchy memory pane's six, 84; MOD-141 D12: the graph editor's six, 90; MOD-141 M2
        // D14: the part form's, 91; MOD-147 M3 D9: the owner documents pane's three, 94; MOD-122
        // M3 D10: the activity panel's, 95; MOD-127 M2 T8: the MCP servers view's three, 98;
        // MOD-116 M1 D10: the Workspaces tab's took the retired switcher's place, still 98;
        // MOD-116 M2 D6: its question's, 99; MOD-116 M3 D14: its chooser's and forms', 101;
        // MOD-127 M3 T10: the Commands view's three, 104; M3 T11: the Env presets view's, 107.
        // MOD-179 M2: the Boxes code tools list and its install question, 109.
        // MOD-43 M1 P11: the run-on picker's, 110.
        // MOD-166 M3 D7: the memory entry detail's and its pin and keys form's, 112.
        // MOD-117 M1 D14: Settings › Catalogue's browse, form and delete question, 115.
        // MOD-117 M2 D15: the Workspaces tab's components sub-tab, 116.
        // MOD-117 M2 D15 (T6): the add-component wizard's pick, toggle and preview stacks, 119.
        // MOD-118 M1 D11: the Workspaces requirements sub-tab's, 120; T5: the Requirements
        // tab's browse stack went with the tab, 119.
        // MOD-44 M3 P43: Settings › Targets' browse, add form and retire question, 122.
        // MOD-118 M3 D16: the compose modal's describe, rewriting, edit and discard stacks, 126.
        // MOD-118 M3 T5: the new-requirement modal's review, 127.
        // MOD-128 M1 D11: Skills › Tools' browse, 128.
        // MOD-154 D8: Backlog's status request review modal, 129.
        // MOD-131 M4 P60: Settings › Targets' agents list and install question, 131.
        // MOD-145 P21: the Hierarchy archive question, 132.
        assert_eq!(views.len(), 132);
        for &&(phrase, stack) in &views {
            let first = stack.layers()[0];
            assert!(first.inherits(), "{phrase}: layer 0 is not a view layer");
            assert!(first.context().is_view(), "{phrase}");
            let (index, global) = stack.global().expect("a global layer");
            assert_eq!(
                index,
                stack.layers().len() - 1,
                "{phrase}: global is not last"
            );
            if global.is_modal() {
                assert!(
                    stack
                        .layers()
                        .iter()
                        .all(|layer| layer.context() != Context::Settings),
                    "{phrase}: a modal stack has a settings layer"
                );
            }
            for layer in &stack.layers()[1..] {
                assert!(!layer.inherits(), "{phrase}: a view layer below the first");
            }
            // MOD-67 M4 PA-2: a second global layer is `TABS`, just before the modal one; or
            // (MOD-115 M2 B4) an overlay's `QUIT`, just before its last `HELP` layer.
            let globals: Vec<usize> = (0..stack.layers().len())
                .filter(|&at| stack.layers()[at].context() == Context::Global)
                .collect();
            if let [quit, _] = globals[..]
                && stack.layers()[quit] == QUIT
            {
                assert_eq!(quit, index - 1, "{phrase}: QUIT is not just before HELP");
                assert!(
                    global.admits(Act::Help) && !global.admits(Act::Quit),
                    "{phrase}"
                );
            } else if let [tabs, _] = globals[..] {
                assert_eq!(tabs, index - 1, "{phrase}: TABS is not just before MODAL");
                assert!(
                    global.is_modal(),
                    "{phrase}: TABS before an unfiltered layer"
                );
                let offered: Vec<Act> = CATALOGUE
                    .iter()
                    .filter(|row| row.context == Context::Global && stack.admits(tabs, row.act))
                    .map(|row| row.act)
                    .collect();
                assert_eq!(offered, [Act::NextTab, Act::PrevTab], "{phrase}");
                assert!(!stack.layers()[tabs].is_modal(), "{phrase}");
            } else {
                assert_eq!(globals.len(), 1, "{phrase}: more than two global layers");
            }
        }
    }

    #[test]
    fn every_view_default_is_an_extra_chord_some_stack_offers() {
        for &(context, act, extra) in VIEW_DEFAULTS {
            let spec = act.spec().expect("a catalogue row");
            assert!(context.is_view(), "{context:?}");
            assert!(spec.context.is_shared(), "{act:?}");
            for written in extra {
                assert!(
                    KeyChord::parse_strict(written).is_ok(),
                    "{context:?} {act:?} {written:?}"
                );
                assert!(
                    !spec.defaults.contains(written),
                    "{context:?} {act:?}: {written:?} is already a default"
                );
            }
            assert!(
                DECLARED
                    .iter()
                    .any(|(_, stack)| stack.view_admits(context, act)),
                "no declared stack offers {act:?} in {context:?}"
            );
        }
    }

    #[test]
    fn no_view_name_hides_a_shared_name_it_inherits() {
        for &(phrase, stack) in DECLARED {
            for (index, layer) in stack.layers().iter().enumerate() {
                if !layer.inherits() {
                    continue;
                }
                let own: Vec<&str> = CATALOGUE
                    .iter()
                    .filter(|row| row.context == layer.context())
                    .map(|row| row.name)
                    .collect();
                for shared in CATALOGUE.iter().filter(|row| row.context.is_shared()) {
                    if stack.admits(index, shared.act) {
                        assert!(
                            !own.contains(&shared.name),
                            "{phrase}: [{}] {} hides the inherited {}.{}",
                            layer.context().table(),
                            shared.name,
                            shared.context.table(),
                            shared.name
                        );
                    }
                }
            }
        }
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
}
