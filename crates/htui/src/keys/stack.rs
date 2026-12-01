//! Context stacks and the ordered-candidate resolution over them (ANA-26 §7.3).
//!
//! A stack lists the contexts a key reaches, narrowest first (MOD-67 D6). MOD-67 M1 shipped two:
//! [`Stack::BASE`] (the global layer) and [`Stack::OVERLAY`] (the overlay layer, then only
//! `global.help`). MOD-57 adds the editor's two: [`Stack::EDITOR_FOCUSED`] and
//! [`Stack::EDITOR_OPEN`]. A row for an act in a narrower layer shadows that act in every
//! wider layer, bound or not (blueprint B6): that is how M2's narrower overrides and
//! `reject = []` work. [`DECLARED`] lists every stack the key file's validator walks (MOD-67 M2 D8
//! step 5); M3 adds every Settings and overlay mode's stack from [`views`], M4 the
//! Skills and Requirements ones, M5 the Backlog and Chat ones.
//!
//! M3 adds two layer kinds. A **view** layer ([`Layer::view`], PA-3) offers the mode's own acts
//! plus every shared act a wider layer of the same stack offers, so a view's override and
//! `VIEW_DEFAULTS` rows apply exactly where the mode offers the act. A **modal** layer
//! ([`Layer::modal`], D5) admits only the chords [`KeyChord::passes_modal`] accepts: the global
//! layer of a capturing or confirming mode.

use super::{Act, Context, KeyChord, Keys, views};

/// One layer of a stack: a context, optionally narrowed to some of its actions, optionally a
/// view layer that also admits the shared actions wider layers offer, optionally filtered to
/// the chords a capturing mode lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    context: Context,
    only: Option<&'static [Act]>,
    /// `Layer::view`: also admits every shared act (`Context::is_shared`) that a wider layer of
    /// the same stack admits (PA-3). Only `Stack::admits` reads it.
    inherit: bool,
    /// `Layer::modal`/`with_modal_filter`: only chords with `KeyChord::passes_modal` (D5).
    modal: bool,
}

impl Layer {
    /// Every action of `context`.
    #[must_use]
    pub const fn all(context: Context) -> Self {
        Self {
            context,
            only: None,
            inherit: false,
            modal: false,
        }
    }

    /// Only `acts` of `context`: how the overlay stack lets `global.help` through and nothing
    /// else of the global layer (D6 step 2).
    #[must_use]
    pub const fn only(context: Context, acts: &'static [Act]) -> Self {
        Self {
            context,
            only: Some(acts),
            inherit: false,
            modal: false,
        }
    }

    /// A view's layer (MOD-67 M3 PA-3): `own` (the mode's view verbs), plus every shared act a
    /// wider layer of the same stack offers, so D10 override rows and `VIEW_DEFAULTS` rows of
    /// `context` apply in exactly the modes that offer the act. Never a global or overlay act.
    #[must_use]
    pub const fn view(context: Context, own: &'static [Act]) -> Self {
        Self {
            context,
            only: Some(own),
            inherit: true,
            modal: false,
        }
    }

    /// Every action of `context`, chords filtered to [`KeyChord::passes_modal`] (D5): the
    /// global layer of a capturing or confirming mode.
    #[must_use]
    pub const fn modal(context: Context) -> Self {
        Self::all(context).with_modal_filter()
    }

    /// This layer with D5's chord filter: `Layer::only(Context::Global, &[Act::Help])
    /// .with_modal_filter()` is the concepts search's global layer (`?` is text, `F1` is help).
    #[must_use]
    pub const fn with_modal_filter(self) -> Self {
        Self {
            modal: true,
            ..self
        }
    }

    /// The context.
    #[must_use]
    pub const fn context(self) -> Context {
        self.context
    }

    /// Whether the layer's own set offers `act`, ignoring inheritance. Stack-aware code uses
    /// [`Stack::admits`].
    #[must_use]
    pub fn admits(self, act: Act) -> bool {
        self.only.is_none_or(|acts| acts.contains(&act))
    }

    /// Whether `chord` survives this layer's filter: always, unless the layer is modal.
    #[must_use]
    pub fn admits_chord(self, chord: KeyChord) -> bool {
        !self.modal || chord.passes_modal()
    }

    /// Whether the layer carries D5's filter.
    #[must_use]
    pub const fn is_modal(self) -> bool {
        self.modal
    }

    /// Whether this is a view layer ([`Layer::view`]): it inherits the shared acts offered
    /// below it.
    #[cfg(test)]
    pub(crate) const fn inherits(self) -> bool {
        self.inherit
    }
}

/// A context stack, narrowest layer first (ANA-26 §7.3). M1 needs only the two constants below;
/// M3-M5 compose view stacks as slices of [`Layer`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stack<'a>(&'a [Layer]);

impl<'a> Stack<'a> {
    /// A stack over `layers`, narrowest first.
    #[must_use]
    pub const fn new(layers: &'a [Layer]) -> Self {
        Self(layers)
    }

    /// The layers, narrowest first.
    #[must_use]
    pub const fn layers(self) -> &'a [Layer] {
        self.0
    }

    /// Whether layer `index` offers `act`: its own set, or (a view layer) a shared act whose own
    /// context is a wider layer's context and that layer admits it (PA-3). `false` past the end.
    #[must_use]
    pub fn admits(self, index: usize, act: Act) -> bool {
        let Some(&layer) = self.0.get(index) else {
            return false;
        };
        layer.admits(act)
            || (layer.inherit
                && act.spec().is_some_and(|spec| {
                    spec.context.is_shared()
                        && self.0[index + 1..]
                            .iter()
                            .any(|wider| wider.context == spec.context && wider.admits(act))
                }))
    }

    /// Whether a modal view returns `Pass` for a `chord` it did not use (MOD-67 M3 PA-5): the
    /// stack's global layer admits the chord's shape (an unfiltered one always, a modal one
    /// CONTROL, ALT and function keys). `false` if the stack has no global layer.
    #[must_use]
    pub fn passes(self, chord: KeyChord) -> bool {
        self.global()
            .is_some_and(|(_, layer)| layer.admits_chord(chord))
    }

    /// The last layer whose context is `Global`, with its index.
    pub(crate) fn global(self) -> Option<(usize, Layer)> {
        self.0
            .iter()
            .copied()
            .enumerate()
            .rev()
            .find(|(_, layer)| layer.context == Context::Global)
    }

    /// Whether the stack captures text (MOD-115 M2 B3): it has a `[field]` layer. The shell
    /// translates the `[field]` chords into the widgets' canonical events only then.
    #[must_use]
    pub fn captures_text(self) -> bool {
        self.0.iter().any(|layer| layer.context == Context::Field)
    }

    /// Whether this stack has a layer of `context` that admits `act` (the D10 legality test).
    pub(crate) fn view_admits(self, context: Context, act: Act) -> bool {
        self.0
            .iter()
            .enumerate()
            .any(|(index, layer)| layer.context == context && self.admits(index, act))
    }
}

impl Stack<'static> {
    /// `[global]`: D6 step 6, the status line and the `?` box's global line.
    pub const BASE: Self = Self(&[Layer::all(Context::Global)]);

    /// `[overlay, global ∩ {quit} (filtered), global ∩ {help}]`: D6 step 2. `Esc` closes and
    /// `?`/`F1` toggle help over a modal overlay, for keys the overlay passed; MOD-115 M2 B4 adds
    /// the quit layer, so `ctrl-c` resolves to `global.quit` over every overlay.
    pub const OVERLAY: Self = Self(&[
        Layer::all(Context::Overlay),
        Layer::only(Context::Global, &[Act::Quit]).with_modal_filter(),
        Layer::only(Context::Global, &[Act::Help]),
    ]);

    /// `[editor ∩ {focus}]`: MOD-57 P5. While the in-pane editor has the keys only the focus
    /// toggle resolves; every other chord, `ctrl-c` included, is written to the editor.
    pub const EDITOR_FOCUSED: Self = Self(&[Layer::only(Context::Editor, &[Act::EditorFocus])]);

    /// `[editor, global]`: MOD-57 M2 (E3). With the editor alive, unfocused and on screen, a key
    /// resolves through the editor's two actions, then every global action; `App` refuses what
    /// nothing resolves, so the asking view never sees it. On any other tab only `editor.focus`
    /// (`EDITOR_FOCUSED`) is checked ahead of the view (E1).
    pub const EDITOR_OPEN: Self = Self(&[Layer::all(Context::Editor), Layer::all(Context::Global)]);
}

/// The phrase of every collision with the editor's keys (MOD-57 M2 E9): `DECLARED`'s entry for
/// `Stack::EDITOR_OPEN` and `validate`'s focus pass.
pub(super) const WHILE_EDITING: &str = "while an edit is open";

/// Every stack the validator walks (ANA-26 §7.3, MOD-67 M2 D8 step 5), each with the phrase its
/// collision errors end with. M3 appends every Settings and overlay mode's stack
/// ([`views`]). M4 appends the Skills and Requirements stacks and the two editor
/// stacks (MOD-57 §6.4, D8.2), the editor stacks right after the overlay's, so an `[editor]`
/// chord is checked against `global.quit` and `global.help`. M5 appends the Backlog and Chat
/// stacks (in strip order), after M4's. M6 appends the queue overlay's and the directory
/// picker's.
pub static DECLARED: &[(&str, Stack<'static>)] = &[
    ("on every screen", Stack::BASE),
    ("over an overlay", Stack::OVERLAY),
    ("in the focused in-pane editor", Stack::EDITOR_FOCUSED),
    ("in Settings", views::SETTINGS_TAB),
    ("while a field captures keys", views::CAPTURE),
    ("in Settings > Agents", views::AGENTS_BROWSE),
    ("in the Agents install question", views::AGENTS_CONSENT),
    ("in the Agents login chooser", views::AGENTS_CHOOSER),
    ("in the Agents form", views::AGENTS_FORM),
    ("in Settings > Hierarchy", views::HIERARCHY_BROWSE),
    ("in the Hierarchy editor", views::HIERARCHY_EDITOR),
    (
        "while Hierarchy counts a delete",
        views::HIERARCHY_DELETE_COUNTING,
    ),
    (
        "in the Hierarchy delete warning",
        views::HIERARCHY_DELETE_WARN,
    ),
    ("in Settings > Kinds", views::KINDS_BROWSE),
    ("in the Kinds editor", views::KINDS_EDITOR),
    ("in a Kinds question", views::KINDS_CONFIRM),
    ("in Settings > Prompt", views::PROMPT_BROWSE),
    ("in Settings > Connection", views::CONNECTION_BROWSE),
    ("in a Connection question", views::CONNECTION_CONFIRM),
    ("in Settings > Qdrant", views::QDRANT_BROWSE),
    ("in the Qdrant clear question", views::QDRANT_CONFIRM),
    ("in Settings > Boxes", views::BOXES_BROWSE),
    (
        "in the Boxes quirks or probe spec editor",
        views::BOXES_EDITOR,
    ),
    ("in the Boxes executor question", views::BOXES_EXECUTOR),
    ("in Settings > Personas", views::PERSONAS_BROWSE),
    ("in the Personas form", views::PERSONAS_FORM),
    (
        "in the Personas body or rules editor",
        views::PERSONAS_EDITOR,
    ),
    ("in the Personas delete question", views::PERSONAS_DELETE),
    ("in the Personas import report", views::PERSONAS_REPORT),
    ("in Settings > Secrets", views::SECRETS_BROWSE),
    ("in a Secrets form", views::SECRETS_FORM),
    ("in a Secrets question", views::SECRETS_CONFIRM),
    ("in Settings > Queue", views::QUEUE_BROWSE),
    ("in Settings > Project types", views::PROJECT_TYPES_BROWSE),
    ("in Settings > Logging", views::LOGGING_BROWSE),
    ("in the concepts search", views::CONCEPTS_QUERY),
    // MOD-116 M1 D10: the Workspaces tab, in the retired workspace switcher's slot, so no other
    // first-reported phrase moved.
    ("in Workspaces", views::WORKSPACES_BROWSE),
    ("in the migration prompt", views::MIGRATION),
    ("in the waiting list", views::WAITING_LIST),
    ("in Skills > Library", views::LIBRARY_BROWSE),
    (
        "in a Library name, description or import prompt",
        views::LIBRARY_PROMPT,
    ),
    ("in the Library rename form", views::LIBRARY_INFO),
    ("in the Library editor", views::LIBRARY_EDITOR),
    ("in the Library import report", views::LIBRARY_REPORT),
    ("in Skills > Library > Attachments", views::ATTACH_BROWSE),
    ("in the Attachments form", views::ATTACH_FORM),
    ("in the Attachments repo picker", views::ATTACH_PICKER),
    ("in the Attachments detach question", views::ATTACH_CONFIRM),
    ("in Skills > Templates", views::TEMPLATES_BROWSE),
    ("in the Templates name prompt", views::TEMPLATES_PROMPT),
    ("in the Templates editor", views::TEMPLATES_EDITOR),
    ("in the agent help prompt", views::HELP_ASKING),
    ("while the agent help waits", views::HELP_WAITING),
    ("in the agent help proposal", views::HELP_PROPOSAL),
    // MOD-118 M1 T5: the Workspaces requirements sub-tab, in the slot the Requirements tab's
    // browse stack left, so no other first-reported phrase moved.
    (
        "in Workspaces \u{203a} requirements",
        views::WORKSPACES_REQUIREMENTS,
    ),
    ("in a Requirements form", views::REQUIREMENTS_FORM),
    ("in a Requirements area form", views::AREA_FORM),
    (
        "in the Requirements withdraw form",
        views::REQUIREMENTS_WITHDRAW,
    ),
    ("in the abort question", views::ABORT_CONFIRM),
    (WHILE_EDITING, Stack::EDITOR_OPEN),
    // MOD-67 M5: the Backlog and Chat stacks, in strip order, after M4's (blueprint §4.3).
    ("in Backlog > Body", views::BACKLOG_BODY),
    ("in Backlog > Runs", views::RUNS_BROWSE),
    ("in a Runs question", views::RUNS_CONFIRM),
    ("in a Runs cancel question", views::RUNS_CANCEL),
    ("while the Runs close-out counts", views::RUNS_COUNTING),
    ("in the Runs document view", views::RUNS_ARTIFACT),
    ("in Backlog > Graph", views::BACKLOG_GRAPH),
    ("in Backlog > Docs", views::BACKLOG_DOCS),
    ("in the Docs compose area", views::DOCS_COMPOSE),
    ("in Backlog > Notes", views::BACKLOG_NOTES),
    ("in the Notes compose area", views::NOTES_COMPOSE),
    ("in Backlog > Prompt", views::BACKLOG_PROMPT),
    ("in Backlog > Reqs", views::BACKLOG_REQS),
    ("in the Reqs requirement picker", views::REQS_PICK),
    ("in the Reqs citation kind question", views::REQS_KIND),
    ("in the Reqs uncite question", views::REQS_CONFIRM),
    ("in the Backlog filter form", views::BACKLOG_FILTER),
    ("in the item form", views::ITEM_FORM),
    ("in the item divergence view", views::ITEM_DIVERGENCE),
    ("in Chat", views::CHAT_LIVE),
    ("in a Chat replay", views::CHAT_REPLAY),
    // MOD-67 M6: the last two views that matched raw keys (blueprint §4.4), appended so every
    // existing first-reported phrase is unchanged.
    ("in the queue overlay", views::QUEUE_OVERLAY),
    ("in the Hierarchy directory picker", views::HIERARCHY_PICKER),
    // MOD-115 M2 §1.5: the leave dialog, appended so every first-reported phrase is unchanged.
    // It replaced the quit question (T6), whose entry went with `quit_confirm.rs`.
    ("in the leave dialog", views::LEAVE),
    // MOD-122 D4: the Logs tab, appended so every first-reported phrase is unchanged.
    ("in Logs", views::LOGS_BROWSE),
    // MOD-163 D22: the Hierarchy memory pane, appended so every first-reported phrase is
    // unchanged; O-1 adds the amend clash's own question.
    ("in Settings > Hierarchy > Memory", views::MEMORY_BROWSE),
    ("in the Memory form", views::MEMORY_EDIT),
    ("in the Memory body editor", views::MEMORY_BODY),
    ("in the Memory retire question", views::MEMORY_RETIRE),
    ("in the Memory subject question", views::MEMORY_CLASH),
    (
        "in the Memory subject question (amend)",
        views::MEMORY_CLASH_AMEND,
    ),
    // MOD-141 D12: the graph editor, appended so every first-reported phrase is unchanged.
    ("in the graph editor", views::GRAPH_EDITOR),
    (
        "while the graph editor connects",
        views::GRAPH_EDITOR_CONNECT,
    ),
    (
        "in the graph editor's step form",
        views::GRAPH_EDITOR_NODE_FORM,
    ),
    (
        "in the graph editor's link form",
        views::GRAPH_EDITOR_EDGE_FORM,
    ),
    (
        "in the graph editor's links list",
        views::GRAPH_EDITOR_LINKS,
    ),
    (
        "in the graph editor's delete question",
        views::GRAPH_EDITOR_CONFIRM,
    ),
    // MOD-141 M2 D14: the graph editor's part form, appended after its six.
    (
        "in the graph editor's part form",
        views::GRAPH_EDITOR_PART_FORM,
    ),
    // MOD-147 M3 D9: the Hierarchy owner documents pane, appended so every first-reported
    // phrase is unchanged.
    (
        "in Settings > Hierarchy > Documents",
        views::DOCUMENTS_BROWSE,
    ),
    ("in a Documents body", views::DOCUMENTS_VIEW),
    ("in the Documents form", views::DOCUMENTS_FORM),
    // MOD-122 M3 D10: the shell's activity panel, appended so every first-reported phrase is
    // unchanged.
    ("in the activity panel", views::ACTIVITY_BROWSE),
    ("in Skills > MCP servers", views::MCP_BROWSE),
    ("in the MCP server form", views::MCP_FORM),
    ("in the MCP server delete question", views::MCP_CONFIRM),
    // MOD-116 M2 D6: the Workspaces tab's stop or resume question, appended so every
    // first-reported phrase is unchanged.
    ("in a Workspaces question", views::WORKSPACES_CONFIRM),
    // MOD-116 M3 D14: the Workspaces tab's chooser and forms, appended so every first-reported
    // phrase is unchanged.
    ("in a Workspaces picker", views::WORKSPACES_PICK),
    ("in a Workspaces form", views::WORKSPACES_FORM),
    // MOD-127 M3 T10: the Skills tab's Commands view, appended so every first-reported phrase is
    // unchanged.
    ("in Skills > Commands", views::COMMANDS_BROWSE),
    ("in the command form", views::COMMANDS_FORM),
    ("in the command delete question", views::COMMANDS_CONFIRM),
    // MOD-127 M3 T11: the Skills tab's Env presets view, appended likewise.
    ("in Skills > Env presets", views::ENV_PRESETS_BROWSE),
    ("in the env preset form", views::ENV_PRESETS_FORM),
    (
        "in the env preset delete question",
        views::ENV_PRESETS_CONFIRM,
    ),
    // MOD-179 M2-D3, M2-D4: appended, so the indices the test pins stay put.
    ("in the Boxes code tools list", views::BOXES_TOOLS),
    ("in the Boxes install question", views::BOXES_CONSENT),
    // MOD-43 M1 P11: Backlog > Runs' run-on picker, appended likewise.
    ("in the run-on picker", views::RUNS_PICK),
    // MOD-166 M3 D7: the memory pane's entry detail and its pin and keys form, appended likewise.
    ("in the Memory entry detail", views::MEMORY_DETAIL),
    ("in the Memory pin and keys form", views::MEMORY_FACTS),
    // MOD-117 M1 D14: Settings › Catalogue's three, appended likewise.
    ("in Settings > Catalogue", views::COMPONENT_CATALOGUE_BROWSE),
    ("in the Catalogue form", views::COMPONENT_CATALOGUE_FORM),
    (
        "in the Catalogue delete question",
        views::COMPONENT_CATALOGUE_DELETE,
    ),
    // MOD-117 M2 D15: the Workspaces tab's components sub-tab, appended likewise.
    ("in Workspaces > Components", views::WORKSPACES_COMPONENTS),
    // MOD-117 M2 D15 (T6): the add-component wizard's three, appended likewise.
    (
        "in the component wizard's lists",
        views::WORKSPACES_WIZARD_PICK,
    ),
    (
        "in the component wizard's choices",
        views::WORKSPACES_WIZARD_TOGGLE,
    ),
    (
        "in the component wizard's preview",
        views::WORKSPACES_WIZARD_REVIEW,
    ),
    // MOD-44 M3 P43: Settings › Targets' three, appended likewise.
    ("in Settings > Targets", views::TARGETS_BROWSE),
    ("in the Targets add form", views::TARGETS_FORM),
    ("in the Targets retire question", views::TARGETS_CONFIRM),
    // MOD-118 M3 D16: the compose modal's four, appended likewise.
    ("in the compose modal, describing", views::COMPOSE_DESCRIBE),
    ("in the compose modal, rewriting", views::COMPOSE_REWRITING),
    ("in the compose modal, editing", views::COMPOSE_EDIT),
    (
        "in the compose modal's discard question",
        views::COMPOSE_DISCARD,
    ),
    // MOD-118 M3 D16: the new-requirement modal's review, appended likewise.
    (
        "in the new-requirement modal, reviewing",
        views::COMPOSE_REQUIREMENT_REVIEW,
    ),
    // MOD-128 M1 D11: Skills › Tools, appended likewise.
    ("in Skills > Tools", views::TOOLS_BROWSE),
    // MOD-154 D8: Backlog's status request review modal, appended likewise.
    (
        "in the status request review",
        views::STATUS_REQUEST_CONFIRM,
    ),
    // MOD-131 M4 P60: Settings › Targets' agents list and its install question, appended likewise.
    ("in a Targets agents list", views::TARGETS_AGENTS),
    ("in the Targets install question", views::TARGETS_CONSENT),
    // MOD-145 P21: the Hierarchy archive question, appended so every first-reported phrase is
    // unchanged.
    (
        "in the Hierarchy archive question",
        views::HIERARCHY_ARCHIVE,
    ),
    // MOD-47 M4 T6c: Settings › Live relay's browse, appended likewise.
    ("in Settings > Live relay", views::LIVE_RELAY_BROWSE),
];

impl Keys {
    /// The **ordered candidates** for `chord` in `stack` (ANA-26 §7.3): every action whose row in
    /// the first layer that has one binds `chord`, narrowest layer first, catalogue order within
    /// a layer. A row in a narrower layer **shadows** the same act in every wider layer, even
    /// when it is unbound or binds other chords. The caller handles the first candidate it
    /// accepts. MOD-115 M2: [`CTRL_C`](super::CTRL_C) is `global.quit`'s and `leave.confirm`'s
    /// default, so it is their candidate like any chord. No key is matched ahead of this
    /// (MOD-115 M2 D7: the former `FIXED` keys are rows).
    ///
    /// A row is in a layer when [`Stack::admits`] says the layer offers its act (a view layer
    /// inherits the shared acts offered below it, PA-3). A modal layer's row is a candidate only
    /// for a chord the layer's filter admits (D5); a filtered-out chord still shadows the act.
    #[must_use]
    pub fn actions(&self, stack: Stack<'_>, chord: KeyChord) -> Vec<Act> {
        let mut seen: Vec<Act> = Vec::new();
        let mut out = Vec::new();
        for (index, layer) in stack.layers().iter().enumerate() {
            let mut here = Vec::new();
            let rows = self
                .rows
                .iter()
                .filter(|row| row.context == layer.context && stack.admits(index, row.act));
            for row in rows {
                if seen.contains(&row.act) {
                    continue; // shadowed by a narrower layer
                }
                here.push(row.act);
                if row.chords.contains(&chord) && layer.admits_chord(chord) {
                    out.push(row.act);
                }
            }
            seen.extend(here);
        }
        // MOD-115 M2 RV1 repair 1 (MD4): a version-1 file's entry acts where its view kept no
        // such key before M2.
        super::validate::v1_steps_aside(self, stack, chord, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{DECLARED, Layer, Stack, WHILE_EDITING};
    use crate::keys::{Act, CTRL_C, Context, KeyChord, Keys, load_str, views};

    fn chord(spec: &str) -> KeyChord {
        KeyChord::parse_strict(spec).expect("a valid spec")
    }

    fn base(keys: &Keys, spec: &str) -> Vec<Act> {
        keys.actions(Stack::BASE, chord(spec))
    }

    fn overlay(keys: &Keys, spec: &str) -> Vec<Act> {
        keys.actions(Stack::OVERLAY, chord(spec))
    }

    #[test]
    fn the_base_stack_resolves_quit_tabs_digits_help_and_the_offered_globals() {
        let keys = Keys::compiled();
        assert_eq!(base(keys, "q"), [Act::Quit]);
        // MOD-115 M2 D4: `Tab` moves the pane focus, `ctrl-pgdn` the tab.
        assert_eq!(base(keys, "tab"), [Act::NextPane]);
        assert_eq!(base(keys, "ctrl-pgdn"), [Act::NextTab]);
        assert_eq!(base(keys, "shift-tab"), [Act::PrevPane]);
        assert_eq!(base(keys, "ctrl-pgup"), [Act::PrevTab]);
        assert_eq!(base(keys, "3"), [Act::SelectTab3]);
        assert_eq!(base(keys, "?"), [Act::Help]);
        assert_eq!(base(keys, "f1"), [Act::Help]);
        assert_eq!(base(keys, "w"), [Act::Workspaces]);
        assert_eq!(base(keys, "ctrl-f"), [Act::Find]);
        assert_eq!(base(keys, "ctrl-w"), [Act::Waiting]);
        assert_eq!(base(keys, "ctrl-q"), [Act::Queue]);
        assert_eq!(base(keys, "z"), []);
        assert_eq!(base(keys, "esc"), []);
    }

    #[test]
    fn declared_starts_with_base_and_overlay_and_holds_every_view_stack() {
        assert_eq!(DECLARED[0], ("on every screen", Stack::BASE));
        assert_eq!(DECLARED[1], ("over an overlay", Stack::OVERLAY));
        // MOD-67 M4 D8.2 (PA-4): the in-pane editor's two stacks, one phrase each.
        assert_eq!(
            DECLARED[2],
            ("in the focused in-pane editor", Stack::EDITOR_FOCUSED)
        );
        // MOD-115 M2 T6: the quit question's entry went with it; MOD-122 D5 adds Settings >
        // Logging's before it.
        // MOD-141 D12: the graph editor's six; M2 D14: its part form's.
        // MOD-147 M3 D9: the owner documents pane's three; MOD-122 M3 D10: the activity panel;
        // MOD-127 M2 T8: the MCP servers view's three, 105.
        // MOD-116 M1 D10: the Workspaces tab's took the retired switcher's slot.
        // MOD-116 M2 D6: the Workspaces tab's question, 106.
        // MOD-116 M3 D14: its chooser and forms, 108.
        // MOD-127 M3 T10: the Commands view's three, 111; M3 T11: the Env presets view's, 114.
        // MOD-179 M2: the Boxes code tools list and its install question, 116.
        // MOD-43 M1 P11: the run-on picker, 117.
        // MOD-166 M3 D7: the memory entry detail and its pin and keys form, 119.
        // MOD-117 M1 D14: Settings › Catalogue's browse, form and delete question, 122.
        // MOD-117 M2 D15: the Workspaces tab's components sub-tab, 123.
        // MOD-117 M2 D15 (T6): the add-component wizard's lists, choices and preview, 126.
        // MOD-118 M1 D11: the Workspaces requirements sub-tab, 127; T5 moved it into the slot
        // the Requirements tab's browse stack left, 126.
        // MOD-44 M3 P43: Settings › Targets' browse, add form and retire question, 129.
        // MOD-118 M3 D16: the compose modal's describe, rewriting, edit and discard stacks, 133.
        // MOD-118 M3 T5: the new-requirement modal's review, 134.
        // MOD-128 M1 D11: Skills › Tools' browse, 135.
        // MOD-154 D8: Backlog's status request review modal, 136.
        // MOD-131 M4 P60: Settings › Targets' agents list and install question, 138.
        // MOD-145 P21: the Hierarchy archive question, 139.
        // MOD-47 M4 T6c: Settings › Live relay's browse, 140.
        assert_eq!(DECLARED.len(), 140);
        assert_eq!(
            DECLARED[54],
            (
                "in Workspaces \u{203a} requirements",
                views::WORKSPACES_REQUIREMENTS
            )
        );
        assert_eq!(
            DECLARED[55],
            ("in a Requirements form", views::REQUIREMENTS_FORM)
        );
        assert_eq!(
            DECLARED[119],
            ("in Settings > Catalogue", views::COMPONENT_CATALOGUE_BROWSE)
        );
        assert_eq!(
            DECLARED[121],
            (
                "in the Catalogue delete question",
                views::COMPONENT_CATALOGUE_DELETE
            )
        );
        assert_eq!(
            DECLARED[123],
            (
                "in the component wizard's lists",
                views::WORKSPACES_WIZARD_PICK
            )
        );
        assert_eq!(
            DECLARED[125],
            (
                "in the component wizard's preview",
                views::WORKSPACES_WIZARD_REVIEW
            )
        );
        assert_eq!(DECLARED[116], ("in the run-on picker", views::RUNS_PICK));
        assert_eq!(
            DECLARED[117],
            ("in the Memory entry detail", views::MEMORY_DETAIL)
        );
        assert_eq!(
            DECLARED[118],
            ("in the Memory pin and keys form", views::MEMORY_FACTS)
        );
        assert_eq!(
            DECLARED[101],
            ("in the activity panel", views::ACTIVITY_BROWSE)
        );
        assert_eq!(
            DECLARED[102],
            ("in Skills > MCP servers", views::MCP_BROWSE)
        );
        assert_eq!(
            DECLARED[105],
            ("in a Workspaces question", views::WORKSPACES_CONFIRM)
        );
        assert_eq!(
            DECLARED[106],
            ("in a Workspaces picker", views::WORKSPACES_PICK)
        );
        assert_eq!(
            DECLARED[107],
            ("in a Workspaces form", views::WORKSPACES_FORM)
        );
        assert_eq!(
            DECLARED[108],
            ("in Skills > Commands", views::COMMANDS_BROWSE)
        );
        assert_eq!(
            DECLARED[111],
            ("in Skills > Env presets", views::ENV_PRESETS_BROWSE)
        );
        assert_eq!(
            DECLARED[114],
            ("in the Boxes code tools list", views::BOXES_TOOLS)
        );
        // MOD-128 M1 D11: Skills › Tools, appended last.
        assert_eq!(DECLARED[134], ("in Skills > Tools", views::TOOLS_BROWSE));
        assert_eq!(
            DECLARED
                .iter()
                .position(|(phrase, _)| *phrase == "in the concepts search")
                .map(|at| DECLARED[at + 1]),
            Some(("in Workspaces", views::WORKSPACES_BROWSE))
        );
        assert_eq!(DECLARED[83], ("in the leave dialog", views::LEAVE));
        // MOD-122 D4: the Logs tab, appended after it.
        assert_eq!(DECLARED[84], ("in Logs", views::LOGS_BROWSE));
        assert!(DECLARED.contains(&(WHILE_EDITING, Stack::EDITOR_OPEN)));
        let phrases: HashSet<&str> = DECLARED.iter().map(|(phrase, _)| *phrase).collect();
        assert_eq!(phrases.len(), DECLARED.len(), "a phrase is used twice");
    }

    /// MOD-67 M4 R1 L1: `skills.switch_view` and `skills.prev_view` are offered only by the Library and Templates
    /// browse stacks, so a global chord on its `h` is refused naming those views, never a Skills
    /// stack no view is ever in.
    #[test]
    fn a_global_chord_on_the_view_switch_names_the_skills_views() {
        let messages: Vec<String> = match load_str("[global]\nhelp = [\"?\", \"f1\", \"h\"]\n") {
            Ok(_) => panic!("`h` is skills.switch_view's"),
            Err(errors) => errors.into_iter().map(|error| error.message).collect(),
        };
        assert_eq!(
            messages,
            [
                r#"[global] help = "h": "h" is already settings.prev_section (default) in Settings"#,
                r#"[global] help = "h": "h" is already skills.prev_view (default) in Skills > Library"#,
                // MOD-67 M5: and the Backlog's sub-tab cycling. Workspaces' sub-tab cycling
                // (MOD-117 M2 D13, MOD-118 M1 D5) met `global.help` only after sub-tabs arrived, so
                // it is not reported there (R1 F3, `MERGED`).
                r#"[global] help = "h": "h" is already pane.prev_subtab (default) in Backlog > Body"#,
            ]
        );
    }

    #[test]
    fn a_modal_layer_admits_only_ctrl_alt_and_function_keys() {
        let keys = Keys::compiled();
        let layers = [Layer::modal(Context::Global)];
        let stack = Stack::new(&layers);
        for spec in ["q", "tab", "?"] {
            assert_eq!(keys.actions(stack, chord(spec)), [], "{spec}");
        }
        assert_eq!(keys.actions(stack, chord("f1")), [Act::Help]);
        assert_eq!(keys.actions(stack, chord("ctrl-f")), [Act::Find]);
        assert!(layers[0].is_modal());
        assert!(!Layer::all(Context::Global).is_modal());
    }

    #[test]
    fn only_and_the_modal_filter_combine() {
        let keys = Keys::compiled();
        let layers = [Layer::only(Context::Global, &[Act::Help]).with_modal_filter()];
        let stack = Stack::new(&layers);
        assert_eq!(keys.actions(stack, chord("?")), []);
        assert_eq!(keys.actions(stack, chord("f1")), [Act::Help]);
        assert_eq!(keys.actions(stack, chord("ctrl-f")), []);
    }

    #[test]
    fn a_view_layer_inherits_only_shared_acts_offered_below() {
        let keys = Keys::defaults()
            .with_chords(Context::SettingsBoxes, Act::Reload, &["f5"])
            .with_chords(Context::SettingsBoxes, Act::Quit, &["f6"]);
        let offered = [
            Layer::view(Context::SettingsBoxes, &[]),
            Layer::only(Context::Common, &[Act::Reload]),
        ];
        let stack = Stack::new(&offered);
        assert_eq!(keys.actions(stack, chord("f5")), [Act::Reload]);
        assert_eq!(keys.actions(stack, chord("r")), []);
        let not_offered = [
            Layer::view(Context::SettingsBoxes, &[]),
            Layer::only(Context::Common, &[Act::Dismiss]),
        ];
        let stack = Stack::new(&not_offered);
        assert_eq!(keys.actions(stack, chord("f5")), []);
        assert_eq!(keys.actions(stack, chord("r")), []);
        let with_global = [
            Layer::view(Context::SettingsBoxes, &[]),
            Layer::all(Context::Global),
        ];
        let stack = Stack::new(&with_global);
        assert!(
            !stack.admits(0, Act::Quit),
            "a global act is never inherited"
        );
        assert_eq!(keys.actions(stack, chord("f6")), []);
        assert_eq!(keys.actions(stack, chord("q")), [Act::Quit]);
    }

    #[test]
    fn passes_follows_the_global_layer() {
        assert!(views::CAPTURE.passes(CTRL_C));
        assert!(!views::CAPTURE.passes(chord("tab")));
        assert!(views::AGENTS_BROWSE.passes(chord("q")));
        let layers = [Layer::all(Context::Confirm)];
        assert!(!Stack::new(&layers).passes(CTRL_C));
    }

    /// MOD-115 M2 §1.4, B4: `ctrl-c` is `global.quit`'s on every screen, over every overlay and
    /// in every field, but the focused in-pane editor still receives it.
    #[test]
    fn ctrl_c_is_quit_on_every_screen_but_the_focused_editor() {
        let keys = Keys::compiled();
        assert_eq!(keys.actions(Stack::BASE, CTRL_C), [Act::Quit]);
        assert_eq!(keys.actions(Stack::OVERLAY, CTRL_C), [Act::Quit]);
        assert_eq!(keys.actions(Stack::EDITOR_FOCUSED, CTRL_C), []);
        assert_eq!(keys.actions(Stack::EDITOR_OPEN, CTRL_C), [Act::Quit]);
        assert_eq!(keys.actions(views::LEAVE, CTRL_C), [Act::LeaveConfirm]);
        for &(phrase, stack) in DECLARED {
            if [Stack::EDITOR_FOCUSED, views::LEAVE].contains(&stack) {
                continue;
            }
            assert_eq!(keys.actions(stack, CTRL_C), [Act::Quit], "{phrase}");
        }
    }

    /// MOD-115 M2 B3: a stack captures text exactly when it has a `[field]` layer.
    #[test]
    fn a_stack_captures_text_when_it_has_a_field_layer() {
        assert!(views::CAPTURE.captures_text());
        assert!(views::ITEM_FORM.captures_text());
        assert!(views::CONCEPTS_QUERY.captures_text());
        assert!(!Stack::BASE.captures_text());
        assert!(!Stack::OVERLAY.captures_text());
        assert!(!views::BACKLOG_BODY.captures_text());
        assert!(!views::RUNS_CONFIRM.captures_text());
        let layers = [Layer::all(Context::Field)];
        assert!(Stack::new(&layers).captures_text());
    }

    /// MOD-115 M2 B4: the overlay stack's quit layer is filtered and sits before the help
    /// layer, so `Stack::global` is still the help layer and `q` is no candidate.
    #[test]
    fn the_overlay_stack_quits_on_ctrl_c_only() {
        let keys = Keys::compiled();
        assert_eq!(overlay(keys, "q"), []);
        assert_eq!(overlay(keys, "ctrl-c"), [Act::Quit]);
        let (index, layer) = Stack::OVERLAY.global().expect("a global layer");
        assert_eq!(index, Stack::OVERLAY.layers().len() - 1);
        assert!(layer.admits(Act::Help) && !layer.admits(Act::Quit));
    }

    #[test]
    fn the_overlay_stack_lets_only_help_through_from_global() {
        let keys = Keys::compiled();
        assert_eq!(overlay(keys, "esc"), [Act::OverlayClose]);
        assert_eq!(overlay(keys, "?"), [Act::Help]);
        assert_eq!(overlay(keys, "f1"), [Act::Help]);
        for spec in ["q", "tab", "1", "w"] {
            assert_eq!(overlay(keys, spec), [], "{spec}");
        }
    }

    #[test]
    fn candidates_come_narrowest_first() {
        let layers = [Layer::all(Context::Confirm), Layer::all(Context::Common)];
        let found = Keys::compiled().actions(Stack::new(&layers), chord("esc"));
        assert_eq!(found, [Act::ConfirmNo, Act::Back, Act::Dismiss]);
    }

    #[test]
    fn a_narrower_row_shadows_the_shared_one() {
        let keys = Keys::defaults().with_chords(Context::Form, Act::Reload, &["f5"]);
        let layers = [Layer::all(Context::Form), Layer::all(Context::Common)];
        let stack = Stack::new(&layers);
        assert_eq!(keys.actions(stack, chord("f5")), [Act::Reload]);
        assert_eq!(keys.actions(stack, chord("r")), []);
    }

    #[test]
    fn an_unbound_action_is_never_a_candidate() {
        let keys = Keys::defaults().with_chords(Context::Global, Act::Quit, &[]);
        assert_eq!(base(&keys, "q"), []);
    }

    // MOD-57 M1 (plan P5, P6): the in-pane editor's two stacks.

    fn focused(keys: &Keys, spec: &str) -> Vec<Act> {
        keys.actions(Stack::EDITOR_FOCUSED, chord(spec))
    }

    fn open(keys: &Keys, spec: &str) -> Vec<Act> {
        keys.actions(Stack::EDITOR_OPEN, chord(spec))
    }

    #[test]
    fn the_focused_editor_stack_resolves_only_the_toggle() {
        let keys = Keys::compiled();
        assert_eq!(focused(keys, "ctrl-4"), [Act::EditorFocus]);
        for spec in ["ctrl-x", "q", "?", "f1", "esc", "tab"] {
            assert_eq!(focused(keys, spec), [], "{spec}");
        }
    }

    #[test]
    fn the_open_editor_stack_is_the_editor_then_every_global() {
        let keys = Keys::compiled();
        assert_eq!(open(keys, "ctrl-4"), [Act::EditorFocus]);
        assert_eq!(open(keys, "ctrl-x"), [Act::EditorAbort]);
        assert_eq!(open(keys, "q"), [Act::Quit]);
        assert_eq!(open(keys, "?"), [Act::Help]);
        assert_eq!(open(keys, "f1"), [Act::Help]);
        assert_eq!(open(keys, "tab"), [Act::NextPane]);
        assert_eq!(open(keys, "ctrl-pgdn"), [Act::NextTab]);
        assert_eq!(open(keys, "shift-tab"), [Act::PrevPane]);
        assert_eq!(open(keys, "ctrl-pgup"), [Act::PrevTab]);
        assert_eq!(open(keys, "1"), [Act::SelectTab1]);
        assert_eq!(open(keys, "w"), [Act::Workspaces]);
        assert_eq!(open(keys, "ctrl-f"), [Act::Find]);
        assert_eq!(open(keys, "ctrl-w"), [Act::Waiting]);
        assert_eq!(open(keys, "ctrl-q"), [Act::Queue]);
        for spec in ["esc", "e", "j", "ctrl-s"] {
            assert_eq!(open(keys, spec), [], "{spec}");
        }
    }

    #[test]
    fn the_editor_labels_come_through_the_stacks() {
        let keys = Keys::compiled();
        let label = |stack, act| keys.label(stack, act);
        assert_eq!(
            label(Stack::EDITOR_OPEN, Act::EditorFocus).as_deref(),
            Some("Ctrl+4")
        );
        assert_eq!(
            label(Stack::EDITOR_OPEN, Act::EditorAbort).as_deref(),
            Some("Ctrl+x")
        );
        assert_eq!(label(Stack::EDITOR_OPEN, Act::Quit).as_deref(), Some("q"));
        assert_eq!(label(Stack::EDITOR_FOCUSED, Act::EditorAbort), None);
    }
}
