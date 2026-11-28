//! The `defaults` topic of `catalogue`.

use super::*;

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
