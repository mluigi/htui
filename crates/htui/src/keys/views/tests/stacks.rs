//! The `stacks` topic of `tests`.
#![cfg(test)]

use super::*;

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
    // MOD-47 M4 T6c: Settings > Live relay edits, clears and re-reads; `Enter` is no default here.
    assert_eq!(resolve(LIVE_RELAY_BROWSE, "e"), [Act::Edit]);
    assert_eq!(resolve(LIVE_RELAY_BROWSE, "c"), [Act::Clear]);
    assert_eq!(resolve(LIVE_RELAY_BROWSE, "r"), [Act::Reload]);
    assert_eq!(resolve(LIVE_RELAY_BROWSE, "l"), [Act::NextSection]);
    assert_eq!(resolve(LIVE_RELAY_BROWSE, "enter"), []);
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
    let capital = KeyChord::from_event(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::CONTROL));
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
