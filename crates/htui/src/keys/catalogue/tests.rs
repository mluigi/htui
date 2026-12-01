//! Tests of `catalogue`.
#![cfg(test)]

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
        Context::SettingsLiveRelay => 59,
    }
}

#[test]
fn every_context_is_listed_once_in_all() {
    // MOD-147 M3 D9: `settings.documents`, 55; MOD-122 M3 D10: `activity`, 56.
    // MOD-116 M1 D10: `workspaces` took the retired `switcher`'s place, still 56.
    // MOD-117 M1 D14: `settings.catalogue`, after `settings.logging`, 57.
    // MOD-44 M3 P43: `settings.targets`, after `settings.catalogue`, 58.
    // MOD-118 M3 D16: `compose`, after `answer`, 59.
    // MOD-47 M4 T6c: `settings.live_relay`, appended after `compose`, 60.
    assert_eq!(Context::ALL.len(), 60);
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
    let added = ALL[position(Act::NextPane)..=position(Act::RequirementsPriorityLater)].to_vec();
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
        (
            Context::SettingsLiveRelay,
            "settings.live_relay",
            "Live relay",
        ),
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
    assert!(Context::SettingsProjectTypes.is_view() && !Context::SettingsProjectTypes.is_shared());
    // MOD-122 B1: the Logging section is a view, as every section is.
    assert!(Context::SettingsLogging.is_view() && !Context::SettingsLogging.is_shared());
    // MOD-117 M1 D14: the Catalogue section is a view.
    assert!(Context::SettingsCatalogue.is_view() && !Context::SettingsCatalogue.is_shared());
    // MOD-44 M3 P43: the Targets section is a view.
    assert!(Context::SettingsTargets.is_view() && !Context::SettingsTargets.is_shared());
    // MOD-47 M4 T6c: the Live relay section is a view.
    assert!(Context::SettingsLiveRelay.is_view() && !Context::SettingsLiveRelay.is_shared());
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
