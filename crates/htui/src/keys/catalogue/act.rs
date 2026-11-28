//! The `act` topic of `catalogue`.

use super::*;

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
