//! The Backlog's status request review modal (MOD-154 D8): opened by
//! [`RevealTarget::StatusRequest`](crate::app::RevealTarget::StatusRequest) from the waiting list,
//! centered over the Backlog tab as a kit [`Ask`] / [`Modal`].
//!
//! `y` (`confirm.yes`) accepts an `open`/`blocked` request (or opens close-out on a `closed`
//! request, or errors on an already-closed item); `ctrl-r` (`backlog.item.reject_draft`) rejects
//! any pending request; `n`/`Esc` (`confirm.no`) closes the modal leaving it pending.

use htui_core::model::{ItemId, Status, StatusRequest, StatusRequestId};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, views};
use crate::store_worker::StoreRequest;
use crate::ui::kit::label;
use crate::ui::kit::modal::{Ask, modal_rest};

/// The modal's title (MOD-154 D8).
const TITLE: &str = "Status request";

/// The modal's border hint: `y accept · Ctrl+r reject · n/Esc close` under the defaults.
const HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "accept"),
    Hint::One(Act::DraftReject, "reject"),
    Hint::Two(Act::ConfirmNo, "close"),
];

/// An in-flight write on the status request modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Busy {
    /// `AcceptStatusRequest` is in flight.
    Accepting,
    /// `RejectStatusRequest` is in flight.
    Rejecting,
}

/// What one key press on the modal does.
#[derive(Debug, Clone)]
pub(super) enum Outcome {
    /// Let a modal global chord (`ctrl-c`, `F1`, ...) pass to the shell.
    Pass,
    /// Consumed; modal stays open.
    Stay,
    /// Close the modal, leaving the request pending.
    Close,
    /// Emit a status-line error without closing the modal.
    Error(String),
    /// Close the modal and reveal the item's close-out checklist.
    CloseOut {
        /// The item to close out.
        item: ItemId,
        /// The item's key.
        key: String,
    },
    /// Send a store request; modal is now busy.
    Send(StoreRequest),
}

/// The Backlog's review modal for a pending [`StatusRequest`].
#[derive(Debug, Clone)]
pub(super) struct StatusRequestModal {
    request: StatusRequest,
    item_key: String,
    item_status: Status,
    step_label: Option<String>,
    busy: Option<Busy>,
    error: Option<String>,
}

impl StatusRequestModal {
    /// Opens the modal for a pending `request`.
    #[must_use]
    pub(super) fn open(
        request: StatusRequest,
        item_key: String,
        item_status: Status,
        step_label: Option<String>,
    ) -> Self {
        Self {
            request,
            item_key,
            item_status,
            step_label,
            busy: None,
            error: None,
        }
    }

    /// The reviewed status request's id.
    #[must_use]
    pub(super) fn id(&self) -> StatusRequestId {
        self.request.id
    }

    /// The item's key.
    #[must_use]
    pub(super) fn item_key(&self) -> &str {
        &self.item_key
    }

    /// Which write, if any, is currently in flight.
    #[must_use]
    pub(super) fn busy(&self) -> Option<Busy> {
        self.busy
    }

    /// Clears the busy state and records an optional error line inside the modal.
    pub(super) fn settle(&mut self, error: Option<String>) {
        self.busy = None;
        self.error = error;
    }

    /// The summary line: `<KEY>: <from> → <to>`, `<KEY>: already <status>`, `<KEY>: close as <res>`,
    /// or `<KEY>: close`.
    #[must_use]
    pub(super) fn move_line(&self) -> String {
        match self.request.requested_status {
            Status::Closed => match self.request.resolution {
                Some(res) => format!("{}: close as {}", self.item_key, label::resolution(res)),
                None => format!("{}: close", self.item_key),
            },
            target if self.item_status == target => {
                format!("{}: already {target}", self.item_key)
            }
            target => format!("{}: {} \u{2192} {target}", self.item_key, self.item_status),
        }
    }

    /// Handles a pressed chord under [`views::STATUS_REQUEST_CONFIRM`].
    pub(super) fn on_pressed(&mut self, chord: KeyChord, keys: &Keys) -> Outcome {
        for act in keys.actions(views::STATUS_REQUEST_CONFIRM, chord) {
            if self.busy.is_some() {
                if matches!(act, Act::ConfirmYes | Act::DraftReject | Act::ConfirmNo) {
                    return Outcome::Stay;
                }
                continue;
            }
            match act {
                Act::ConfirmYes => {
                    if self.item_status == Status::Closed {
                        return Outcome::Error(format!(
                            "{} is closed; reject this request to dismiss it",
                            self.item_key
                        ));
                    }
                    if self.request.requested_status == Status::Closed {
                        return Outcome::CloseOut {
                            item: self.request.item_id,
                            key: self.item_key.clone(),
                        };
                    }
                    self.busy = Some(Busy::Accepting);
                    self.error = None;
                    return Outcome::Send(StoreRequest::AcceptStatusRequest {
                        id: self.request.id,
                    });
                }
                Act::DraftReject => {
                    self.busy = Some(Busy::Rejecting);
                    self.error = None;
                    return Outcome::Send(StoreRequest::RejectStatusRequest {
                        id: self.request.id,
                    });
                }
                Act::ConfirmNo => return Outcome::Close,
                _ => {}
            }
        }
        match modal_rest(views::STATUS_REQUEST_CONFIRM, chord) {
            Handled::Pass => Outcome::Pass,
            Handled::Consumed => Outcome::Stay,
        }
    }

    /// Renders the modal centered over `area`.
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) -> Rect {
        let theme = ctx.theme;
        let hint = ctx.keys().hint(views::STATUS_REQUEST_CONFIRM, HINT);
        let reason = self
            .request
            .reason
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut ask = Ask::new(TITLE)
            .hint(&hint)
            .line(Line::styled(self.move_line(), theme.base));
        if let Some(step) = &self.step_label {
            ask = ask.line(Line::styled(format!("from: {step}"), theme.dim));
        }
        ask = ask.line(Line::styled(format!("reason: {reason}"), theme.base));
        if self.item_status == Status::Closed {
            ask = ask.line(Line::styled(
                "item is closed; reject this request to dismiss it",
                theme.warning,
            ));
        } else if self.request.requested_status == Status::Closed {
            ask = ask.line(Line::styled(
                "accepting opens the close-out checklist",
                theme.dim,
            ));
        }
        match self.busy {
            Some(Busy::Accepting) => {
                ask = ask.line(Line::styled("accepting\u{2026}", theme.dim));
            }
            Some(Busy::Rejecting) => {
                ask = ask.line(Line::styled("rejecting\u{2026}", theme.dim));
            }
            None => {}
        }
        if let Some(error) = &self.error {
            ask = ask.error(error.as_str());
        }
        ask.render(frame, area, theme)
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use crossterm::event::{KeyCode, KeyModifiers};
    use htui_core::model::{DraftStatus, ItemId, Resolution, RunId, StepId};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::{Emit, TopBarState};
    use crate::store_worker::Origin;
    use crate::testkit::DEFAULT_SIZE;
    use crate::ui::Theme;
    use crate::ui::tabs::backlog::BacklogTab;
    use htui_core::model::{ProjectRef, Scope, WorkspaceId};

    fn sample_request(
        requested_status: Status,
        resolution: Option<Resolution>,
        reason: &str,
    ) -> StatusRequest {
        StatusRequest {
            id: StatusRequestId::new(),
            item_id: ItemId::new(),
            run_id: RunId::new(),
            step_id: Some(StepId::new()),
            requested_status,
            resolution,
            reason: reason.to_owned(),
            status: DraftStatus::Pending,
            decided_by: None,
            decided_at: None,
            decision_reason: None,
            created_at: DateTime::UNIX_EPOCH,
        }
    }

    fn draw_modal(modal: &StatusRequestModal) -> String {
        let keys = Keys::compiled();
        let theme = Theme::default();
        let scope = Scope {
            workspace_id: WorkspaceId::default(),
            project_ids: Vec::new(),
        };
        let projects: Vec<ProjectRef> = Vec::new();
        let top_bar = TopBarState::default();
        let emit = Emit::default();
        let ctx = Ctx::new(
            &scope,
            &projects,
            &top_bar,
            keys,
            &theme,
            Origin::Tab(BacklogTab::ID),
            &emit,
        );
        let mut terminal =
            Terminal::new(TestBackend::new(DEFAULT_SIZE.0, DEFAULT_SIZE.1)).expect("terminal");
        terminal
            .draw(|frame| {
                let _ = modal.render(frame, frame.area(), &ctx);
            })
            .expect("draw");
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// MOD-154 D8: move line formats all four variants and wraps long reasons.
    #[test]
    fn renders_all_move_formats_optional_step_notes_and_wrapped_reason() {
        let m1 = StatusRequestModal::open(
            sample_request(Status::Blocked, None, "waiting on external API design"),
            "FEAT-1".to_owned(),
            Status::Open,
            Some("plan 0.1".to_owned()),
        );
        let out1 = draw_modal(&m1);
        assert!(out1.contains("Status request"), "{out1}");
        assert!(out1.contains("FEAT-1: open \u{2192} blocked"), "{out1}");
        assert!(out1.contains("from: plan 0.1"), "{out1}");
        assert!(
            out1.contains("reason: waiting on external API design"),
            "{out1}"
        );
        assert!(
            out1.contains("y accept · Ctrl+r reject · n/Esc close"),
            "{out1}"
        );

        let m2 = StatusRequestModal::open(
            sample_request(Status::Blocked, None, "still blocked"),
            "FEAT-1".to_owned(),
            Status::Blocked,
            None,
        );
        let out2 = draw_modal(&m2);
        assert!(out2.contains("FEAT-1: already blocked"), "{out2}");
        assert!(!out2.contains("from:"), "{out2}");

        let m3 = StatusRequestModal::open(
            sample_request(Status::Closed, Some(Resolution::Withdrawn), "superseded"),
            "ANA-3".to_owned(),
            Status::Open,
            None,
        );
        let out3 = draw_modal(&m3);
        assert!(out3.contains("ANA-3: close as withdrawn"), "{out3}");
        assert!(
            out3.contains("accepting opens the close-out checklist"),
            "{out3}"
        );

        let m4 = StatusRequestModal::open(
            sample_request(
                Status::Closed,
                None,
                "this is a very long reason that should wrap cleanly inside the modal width without getting clipped off",
            ),
            "ANA-4".to_owned(),
            Status::Closed,
            None,
        );
        let out4 = draw_modal(&m4);
        assert!(out4.contains("ANA-4: close"), "{out4}");
        assert!(
            out4.contains("item is closed; reject this request to dismiss it"),
            "{out4}"
        );
        assert!(out4.contains("without getting clipped off"), "{out4}");
    }

    /// MOD-154 D8: keys dispatch accept/closeout/error/reject/close and modal globals pass.
    #[test]
    fn key_handling_dispatches_expected_outcomes() {
        let keys = Keys::compiled();
        let mut open_to_block = StatusRequestModal::open(
            sample_request(Status::Blocked, None, "blocked"),
            "FEAT-1".to_owned(),
            Status::Open,
            None,
        );
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::Char('q'), KeyModifiers::NONE), keys),
            Outcome::Stay
        ));
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::F(1), KeyModifiers::NONE), keys),
            Outcome::Pass
        ));
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::Char('n'), KeyModifiers::NONE), keys),
            Outcome::Close
        ));
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::Esc, KeyModifiers::NONE), keys),
            Outcome::Close
        ));
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::Char('y'), KeyModifiers::NONE), keys),
            Outcome::Send(StoreRequest::AcceptStatusRequest { .. })
        ));
        assert_eq!(open_to_block.busy(), Some(Busy::Accepting));
        assert!(matches!(
            open_to_block.on_pressed(KeyChord::new(KeyCode::Esc, KeyModifiers::NONE), keys),
            Outcome::Stay
        ));
    }
}
