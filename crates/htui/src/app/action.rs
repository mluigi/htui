//! Everything that can happen, as data (plan D5).
//!
//! A view never mutates the shell: it emits an [`Action`] through
//! [`Ctx::emit`](crate::app::Ctx::emit) and `App::update` is the single place that applies it.

use htui_core::model::{
    CoordinatorOwner, DraftRef, ItemId, RequirementId, RunId, StatusRequestId, StepId,
    WorkspaceSummary,
};

use crate::editor::ExternalEdit;
use crate::store_worker::{ReplyEnvelope, StoreRequest};
use crate::ui::overlay::OverlayId;
use crate::ui::tabs::TabId;
use crate::ui::tabs::settings::SectionId;

/// One state change of the shell.
#[derive(Debug, Clone)]
pub enum Action {
    /// Leave the application; the event loop stops after the current iteration.
    Quit,
    /// Move around the tab registry.
    Tab(TabAction),
    /// Open or close an overlay.
    Overlay(OverlayAction),
    /// Ask the store. Stamped with the emitting view's [`Origin`](crate::store_worker::Origin)
    /// when the emit queue is drained, so a view cannot address someone else's reply.
    Store(StoreRequest),
    /// A reply came back from the worker.
    Reply(ReplyEnvelope),
    /// Enter a workspace: the only way the scope ever changes (plan D10). Emitted by T5's
    /// switcher and by the shell itself at startup.
    SetScope {
        /// The workspace to enter, with its projects in `workspace_project.position` order.
        workspace: WorkspaceSummary,
    },
    /// Reopen a past step read-only (MOD-2 D39, `R-HIS-2`). Emitted by the Runs pane.
    ///
    /// The emitting view names the step and nothing else: which tab replays it is the shell's
    /// registration (`App::replay_tab`), so the Backlog tab never has to know that a Chat tab
    /// exists.
    Replay {
        /// The step whose persisted rows are to be replayed.
        step_id: StepId,
    },
    /// Promote a step to a chat (MOD-4 plan D165). Emitted by the Runs pane; the shell focuses the
    /// tab that drives chats (`App::replay_tab`) and asks for the promotion on its behalf, so the
    /// promotion's replies land in that tab.
    Promote {
        /// The step's run.
        run: RunId,
        /// The step to promote.
        step: StepId,
    },
    /// Select an entity in the tab that shows it (MOD-64 D235). Emitted by the concepts search; the
    /// shell focuses the tab registered for the target's kind (`App::reveal_tabs`) and hands it the
    /// target through `Tab::reveal`, so the overlay never names a tab.
    Reveal(RevealTarget),
    /// Hand text to `$VISUAL`/`$EDITOR` (MOD-9 D10). Stamped with the emitting tab in
    /// `App::drain`, which holds it for the event loop; any other origin is refused on the status
    /// line.
    EditExternally(ExternalEdit),
    /// `editor.abort` confirmed (MOD-57 M2 R1 M-2, the abort question's): kill the in-pane editor
    /// and answer its tab `Failed(EDITOR_ABORTED)`; nothing without one. `App::drain` takes it
    /// only from the abort question (`App::abort_overlay`); any other emitter is dropped (R2 LOW-2).
    AbortEdit,
    /// Move the focus between the active tab's panes (MOD-115 M2 D3): `global.next_pane` /
    /// `prev_pane`. Nothing on a single-pane tab.
    Pane(PaneAction),
    /// Change the active tab's layout (MOD-115 M2 D2): the `[layout]` keys. Saved at once.
    Layout(LayoutAction),
    /// Go back or forward through the places visited (MOD-115 M2 D5): the `[history]` keys.
    History(HistoryAction),
    /// Apply and save one logging setting (MOD-122 D5): emitted by Settings › Logging.
    Logging(LoggingAction),
    /// Keep a modal's size and save it at once (MOD-118 M3 D14, `R-TUI-12`): emitted by a
    /// modal whose size changed (`ui::kit::compose`); a drag emits it on release only.
    SaveModalSize {
        /// The modal's name, the `[modal.<name>]` table of the UI-state file.
        name: &'static str,
        /// `(width, height)` in cells.
        size: (u16, u16),
    },
    /// Show or hide the key help.
    ToggleHelp,
    /// Show or hide the about panel under the header (`global.about`, MOD-115).
    ToggleAbout,
    /// Put a message on the status line: what a `StoreReply::Failed` becomes.
    Error(String),
    /// The 250 ms timer fired.
    Tick,
}

/// Movement inside the tab registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAction {
    /// Next tab, wrapping.
    Next,
    /// Previous tab, wrapping.
    Prev,
    /// The tab at this registration index; ignored when out of range.
    Select(usize),
    /// The tab with this id; ignored when it is not registered.
    Focus(TabId),
    /// Focus `tab` and, within it, `section` (MOD-15 M6 D7): the shell's redirect to the
    /// connection section when no DSN is stored.
    ///
    /// Either id being unregistered is a no-op, as [`Focus`](TabAction::Focus)'s is — a build
    /// that dropped a view must not kill the shell, and must not silently land somewhere else.
    FocusSection(TabId, SectionId),
}

/// Moving the pane focus (MOD-115 M2 D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneAction {
    /// The next visible pane, wrapping.
    Next,
    /// The previous visible pane, wrapping.
    Prev,
}

/// One step on the active tab's layout (MOD-115 M2 D2), one per `[layout]` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutAction {
    /// `layout.next_preset`.
    NextPreset,
    /// `layout.prev_preset`.
    PrevPreset,
    /// `layout.grow_list`.
    GrowList,
    /// `layout.shrink_list`.
    ShrinkList,
    /// `layout.grow_activity`.
    GrowActivity,
    /// `layout.shrink_activity`.
    ShrinkActivity,
    /// `layout.toggle_list`.
    ToggleList,
    /// `layout.toggle_activity`.
    ToggleActivity,
    /// `layout.zoom`.
    Zoom,
}

/// Moving through the history (MOD-115 M2 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryAction {
    /// `history.back`: the place left last.
    Back,
    /// `history.forward`: where back was pressed.
    Forward,
}

/// One logging setting (MOD-122 D5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoggingAction {
    /// A filter directive the section validated
    /// ([`logging::parse_filter`](crate::logging::parse_filter)).
    Filter(String),
    /// A log file, or none.
    File(Option<std::path::PathBuf>),
}

/// Opening and closing overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAction {
    /// Build the overlay registered under this id and push it. A missing factory is ignored.
    Open(OverlayId),
    /// Close the topmost overlay.
    Close,
    /// Close every overlay: what a scope change does.
    CloseAll,
}

/// What `Action::Reveal` selects (MOD-64 D235). The key rides along for the sentence a tab says
/// when the row is not in this workspace (blueprint D248).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealTarget {
    /// An item; a document hit reveals its owner item.
    Item {
        /// The item.
        id: ItemId,
        /// Its key, e.g. `FEAT-1`.
        key: String,
    },
    /// MOD-69 plan D8: an item, opened on its Runs sub-tab with the cursor on `step` (or on
    /// `run`'s first entry when `step` is `None`; with neither, on whatever the pane selects).
    Step {
        /// The item.
        item: ItemId,
        /// Its key, for the miss sentence (blueprint D248).
        key: String,
        /// The run, when the row has one.
        run: Option<RunId>,
        /// The step, when the row has one.
        step: Option<StepId>,
    },
    /// MOD-135 M2 D7: an item, opened on its Runs sub-tab with its close-out checklist.
    CloseOut {
        /// The item.
        item: ItemId,
        /// Its key, for the miss sentence (blueprint D248).
        key: String,
    },
    /// A requirement.
    Requirement {
        /// The requirement.
        id: RequirementId,
        /// Its key, e.g. `R-STO-8`.
        key: String,
    },
    /// MOD-112 M5 D12: a pending draft, opened by the Backlog as the new-item form prefilled in
    /// the draft's target project, where a person accepts or rejects it.
    Draft {
        /// The draft.
        draft: DraftRef,
        /// The proposing item, none for a coordinator's draft (MOD-136 M2 S6): the waiting row's.
        item: Option<ItemId>,
        /// The draft's reference, `draft:7`.
        key: String,
    },
    /// MOD-118 M4 D12: a pending requirement draft, opened by the Workspaces tab's requirements
    /// sub-tab as its review form, where a person accepts or rejects it.
    RequirementDraft {
        /// The draft.
        draft: DraftRef,
        /// The draft's reference, `draft:9`.
        key: String,
    },
    /// MOD-154 D8: a pending status request, opened by the Backlog as a review modal, where a
    /// person accepts or rejects it.
    StatusRequest {
        /// The status request.
        id: StatusRequestId,
        /// The item whose status move is requested.
        item: ItemId,
        /// The item's key, e.g. `FEAT-1`.
        key: String,
    },
    /// MOD-136 S9: a coordinator turn, which has no item: the Chat tab's. Since M3 (D7) the tab
    /// opens the owner's coordinator conversation: its composer is open and the next message goes
    /// to that owner.
    Coordinator {
        /// Whose coordinator: a project's, or a workspace's scope row's.
        owner: CoordinatorOwner,
        /// The turn's run.
        run: RunId,
        /// The step the row is about, when it has one.
        step: Option<StepId>,
        /// The row's display key, `api coordinator`, for the notice.
        key: String,
    },
}

impl RevealTarget {
    /// Which registration routes it.
    #[must_use]
    pub const fn kind(&self) -> RevealKind {
        match self {
            Self::Item { .. }
            | Self::Step { .. }
            | Self::CloseOut { .. }
            | Self::Draft { .. }
            | Self::StatusRequest { .. } => RevealKind::Item,
            Self::Requirement { .. } | Self::RequirementDraft { .. } => RevealKind::Requirement,
            Self::Coordinator { .. } => RevealKind::Coordinator,
        }
    }

    /// The target's key.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Item { key, .. }
            | Self::Step { key, .. }
            | Self::CloseOut { key, .. }
            | Self::Requirement { key, .. }
            | Self::Draft { key, .. }
            | Self::RequirementDraft { key, .. }
            | Self::StatusRequest { key, .. }
            | Self::Coordinator { key, .. } => key,
        }
    }
}

/// Which kind of entity a tab reveals: the key of `App::reveal_tabs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RevealKind {
    /// Items (the Backlog).
    Item,
    /// Requirements (the Workspaces tab's requirements sub-tab, MOD-118 M1 D13).
    Requirement,
    /// A coordinator turn (the Chat tab, MOD-136 S9).
    Coordinator,
}

/// Whether a view took the key.
///
/// Two states are enough because a view's side effects travel through
/// [`Ctx::emit`](crate::app::Ctx::emit): one key may produce several actions and the return value
/// only answers "did you take it?" (blueprint C.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// The key was used; propagation stops here.
    Consumed,
    /// The key was ignored; the next stop in the chain gets it.
    Pass,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MOD-69 plan D8: a step reveal is routed to the Backlog, as an item's is, and its miss
    /// sentence names the item's key.
    #[test]
    fn a_step_target_routes_as_an_item_and_keeps_its_key() {
        let target = RevealTarget::Step {
            item: ItemId::new(),
            key: "FEAT-1".to_owned(),
            run: Some(RunId::new()),
            step: Some(StepId::new()),
        };
        assert_eq!(target.kind(), RevealKind::Item);
        assert_eq!(target.key(), "FEAT-1");

        let reopen = RevealTarget::Step {
            item: ItemId::new(),
            key: "FEAT-2".to_owned(),
            run: None,
            step: None,
        };
        assert_eq!(reopen.kind(), RevealKind::Item);
        assert_eq!(reopen.key(), "FEAT-2");
    }

    /// MOD-112 M5 D12: a draft reveal is routed to the Backlog, as an item's is, and its key is
    /// the draft's reference; with or without the proposing item.
    #[test]
    fn a_draft_target_routes_as_an_item_and_keys_by_its_reference() {
        let draft = DraftRef {
            number: 7,
            id: htui_core::model::DraftId::new(),
        };
        // A coordinator turn's draft (MOD-136 M2 S6) has no proposing item: it routes the same.
        for item in [Some(ItemId::new()), None] {
            let target = RevealTarget::Draft {
                draft,
                item,
                key: draft.to_string(),
            };
            assert_eq!(target.kind(), RevealKind::Item);
            assert_eq!(target.key(), "draft:7");
        }
    }

    /// MOD-118 M4 D12: a requirement draft reveal is routed to the Workspaces tab, as a
    /// requirement's is, and its key is the draft's reference.
    #[test]
    fn a_requirement_draft_target_routes_as_a_requirement() {
        let draft = DraftRef {
            number: 9,
            id: htui_core::model::DraftId::new(),
        };
        let target = RevealTarget::RequirementDraft {
            draft,
            key: draft.to_string(),
        };
        assert_eq!(target.kind(), RevealKind::Requirement);
        assert_eq!(target.key(), "draft:9");
    }

    /// MOD-136 S9: a coordinator reveal is routed to the Chat tab and keyed by its display key.
    #[test]
    fn a_coordinator_target_routes_to_the_chat_and_keeps_its_key() {
        let target = RevealTarget::Coordinator {
            owner: CoordinatorOwner::Project(htui_core::model::ProjectId::new()),
            run: RunId::new(),
            step: Some(StepId::new()),
            key: "api coordinator".to_owned(),
        };
        assert_eq!(target.kind(), RevealKind::Coordinator);
        assert_eq!(target.key(), "api coordinator");
    }

    /// MOD-135 M2 D7: a close-out reveal is routed to the Backlog, as an item's is, and its miss
    /// sentence names the item's key.
    #[test]
    fn a_close_out_target_routes_as_an_item_and_keeps_its_key() {
        let target = RevealTarget::CloseOut {
            item: ItemId::new(),
            key: "ANA-1".to_owned(),
        };
        assert_eq!(target.kind(), RevealKind::Item);
        assert_eq!(target.key(), "ANA-1");
    }

    /// MOD-154 D8: a status request reveal is routed to the Backlog, as an item's is, and its
    /// key names the item.
    #[test]
    fn a_status_request_target_routes_as_an_item_and_keeps_its_key() {
        let target = RevealTarget::StatusRequest {
            id: StatusRequestId::new(),
            item: ItemId::new(),
            key: "FEAT-3".to_owned(),
        };
        assert_eq!(target.kind(), RevealKind::Item);
        assert_eq!(target.key(), "FEAT-3");
    }
}
