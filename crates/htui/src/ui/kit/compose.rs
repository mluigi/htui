//! The compose modal (MOD-118 M3 D13): the shared kit a new requirement (and, with MOD-119, a new
//! item) is described, rewritten and reviewed in. Two parts, and the subject is the host's:
//!
//! - `ComposeFrame`: the box over the tab body, its size (saved under `SIZE_KEY`, so every
//!   compose modal opens at the same size), the `ctrl` arrow and `F11` resizing, the border drag
//!   (D15), the crumb row `describe › rewrite › review` and the hint on the bottom border.
//! - `RewriteTurn`: follows one help-style agent turn (`ChatAccepted`, the streamed chunks, the
//!   end) to the reply text or a failure, counts the refresh ticks to its timeout (D5) and
//!   cancels, at once or on acceptance.
//!
//! What is described, how it is rewritten, what the review shows and what `Enter` sends are the
//! host's (`workspaces/requirements/new.rs` in M3). The kit's acts reach the host typed as a
//! `Verb` (`verb`); the stack of each stage is `stack`'s.

use core::cell::Cell;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use htui_agent::event::{DriverEvent, StopReason};
use htui_core::model::StepId;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{Action, Ctx, Handled};
use crate::keys::{Act, Stack, views};
use crate::store_worker::{ChatFrame, StoreReply, StoreRequest};
use crate::ui::Theme;
use crate::ui::kit::modal::{Modal, ModalSize};
use crate::ui::layout::centered;

/// The UI-state name every compose modal's size is saved under (D13): one key, so the item and
/// requirement modals open at the same size.
pub(crate) const SIZE_KEY: &str = "compose";

/// The size a compose modal opens at when none was saved, `(width, height)`.
pub(crate) const DEFAULT_SIZE: (u16, u16) = (96, 28);

/// The smallest a compose modal is resized to, `(width, height)`.
pub(crate) const MIN_SIZE: (u16, u16) = (60, 16);

/// The refresh ticks (one a second) a rewrite may take before it is cancelled (D5): a CLI
/// agent's spawn plus a short light-model answer.
pub(crate) const REWRITE_TIMEOUT_TICKS: u32 = 60;

/// Columns one width step moves.
const WIDTH_STEP: u16 = 4;

/// Rows one height step moves.
const HEIGHT_STEP: u16 = 2;

/// Between two crumbs.
const SEPARATOR: &str = " \u{203a} ";

/// The request name a `ChatCancel` fails under.
const CHAT_CANCEL: &str = "chat_cancel";

/// Where a compose modal is (D17): describing, the rewrite running, reviewing, or editing a
/// review row's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The person types the description.
    Describe,
    /// The light model rewrites it.
    Rewriting,
    /// The person reviews what will be created.
    Review,
    /// The person edits a review row's text.
    Edit,
}

impl Stage {
    /// The crumb this stage marks: editing is part of the review.
    const fn crumb(self) -> usize {
        match self {
            Self::Describe => 0,
            Self::Rewriting => 1,
            Self::Review | Self::Edit => 2,
        }
    }
}

/// The crumbs, in order.
const CRUMBS: [&str; 3] = ["describe", "rewrite", "review"];

/// The stack a compose modal resolves its keys through in `stage`: the kit's own for describing,
/// rewriting and editing, the host's `review` (the subject's verbs) for the review.
#[must_use]
pub(crate) const fn stack(stage: Stage, review: Stack<'static>) -> Stack<'static> {
    match stage {
        Stage::Describe => views::COMPOSE_DESCRIBE,
        Stage::Rewriting => views::COMPOSE_REWRITING,
        Stage::Edit => views::COMPOSE_EDIT,
        Stage::Review => review,
    }
}

/// The stack of the modal's yes-or-no question (D17): "discard this draft?", "rewrite again and
/// drop your edits?".
pub(crate) const DISCARD_STACK: Stack<'static> = views::COMPOSE_DISCARD;

/// A compose act the host answers (D16), typed; the size acts are [`ComposeFrame`]'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verb {
    /// `compose.scope_prev`.
    ScopePrev,
    /// `compose.scope_next`.
    ScopeNext,
    /// `compose.talk`: MOD-119's slot.
    Talk,
    /// `compose.rewrite`.
    Rewrite,
    /// `compose.edit`.
    Edit,
    /// `compose.refines`.
    Refines,
    /// `compose.area`.
    Area,
    /// `compose.keep`.
    Keep,
    /// `compose.create`.
    Create,
    /// `compose.cancel`.
    Cancel,
    /// `confirm.yes` on the discard question.
    Yes,
    /// `confirm.no` on the discard question.
    No,
    /// `form.save` while editing: keep the edit.
    SaveEdit,
}

/// The verb `act` is in a compose stack, or `None` when it is not one of [`Verb`]'s: a size act
/// (see [`ComposeFrame::on_size_act`]), an act the stacks offer that the host's widgets answer
/// (the text field's `FieldSubmit`, the review list's `ListDown`, the priority acts), or an act
/// no compose stack offers.
#[must_use]
pub(crate) const fn verb(act: Act) -> Option<Verb> {
    Some(match act {
        Act::ComposeScopePrev => Verb::ScopePrev,
        Act::ComposeScopeNext => Verb::ScopeNext,
        Act::ComposeTalk => Verb::Talk,
        Act::ComposeRewrite => Verb::Rewrite,
        Act::ComposeEdit => Verb::Edit,
        Act::ComposeRefines => Verb::Refines,
        Act::ComposeArea => Verb::Area,
        Act::ComposeKeep => Verb::Keep,
        Act::ComposeCreate => Verb::Create,
        Act::ComposeCancel => Verb::Cancel,
        Act::ConfirmYes => Verb::Yes,
        Act::ConfirmNo => Verb::No,
        Act::FormSave => Verb::SaveEdit,
        _ => return None,
    })
}

/// The border a drag holds (D15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// The right border: the width follows the pointer.
    Right,
    /// The bottom border: the height follows the pointer.
    Bottom,
    /// The bottom-right corner: both follow.
    Corner,
}

/// A border drag (D15), from its press to its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drag {
    /// The border held.
    edge: Edge,
    /// The box's size as drawn at the press: the pointer's travel is added to it.
    from: (u16, u16),
    /// The pointer at the press.
    at: (u16, u16),
    /// Whether the drag resized the box, so its end saves the size.
    moved: bool,
}

/// The compose modal's box (D13): its size, resizing and drag, drawn with [`Modal`] at
/// [`ModalSize::Fixed`] over the tab body. The pending state of a resize (a drag, a release
/// that never came) is the frame's, so every host gets it.
#[derive(Debug, Clone)]
pub(crate) struct ComposeFrame {
    /// `(width, height)` unmaximised, never under [`MIN_SIZE`]: the size saved under
    /// [`SIZE_KEY`].
    size: (u16, u16),
    /// Whether `F11` maximised the box: drawn at the body less a one-cell margin, whatever
    /// the body's size, and never saved.
    maximised: bool,
    /// The drag in progress.
    drag: Option<Drag>,
    /// A drag ended without its release (capture went off): its size is saved by the next
    /// call that has a `Ctx`.
    unsaved: bool,
    /// The box drawn last, for the border hit.
    last_box: Cell<Rect>,
    /// The body it was centred over, for the drag's ceiling.
    last_body: Cell<Rect>,
}

impl ComposeFrame {
    /// A frame at the saved size, else [`DEFAULT_SIZE`], raised to [`MIN_SIZE`] per dimension
    /// (a hand-edited state file cannot open an invisible modal).
    #[must_use]
    pub(crate) fn open(ctx: &Ctx<'_>) -> Self {
        Self {
            size: floored(ctx.modal_size(SIZE_KEY).unwrap_or(DEFAULT_SIZE)),
            maximised: false,
            drag: None,
            unsaved: false,
            last_box: Cell::new(Rect::default()),
            last_body: Cell::new(Rect::default()),
        }
    }

    /// The unmaximised size, `(width, height)`, before the body clamps it: the saved one.
    #[must_use]
    pub(crate) const fn size(&self) -> (u16, u16) {
        self.size
    }

    /// The size the box is drawn at over `body`: maximised, the body less a one-cell margin;
    /// else [`size`](Self::size) clamped to that, so maximising never shrinks the box.
    fn drawn(&self, body: Rect) -> (u16, u16) {
        if self.maximised {
            ceiling(body)
        } else {
            within(self.size, body)
        }
    }

    /// The five size acts (`ctrl` arrows step the drawn box by 4 columns or 2 rows, within
    /// [`MIN_SIZE`] and `body` less a one-cell margin; `F11` toggles maximised); `true` when
    /// `act` is one of them. A step changes only its own dimension and only when the drawn box
    /// changes, and leaves maximised from the maximised size. Emits `Action::SaveModalSize` for
    /// every new size and for the size `F11` restores; a maximised size is never saved. A
    /// drag's lost release is saved first.
    pub(crate) fn on_size_act(&mut self, act: Act, body: Rect, ctx: &mut Ctx<'_>) -> bool {
        let (by_w, by_h) = match act {
            Act::ComposeGrowWidth => (i32::from(WIDTH_STEP), 0),
            Act::ComposeShrinkWidth => (-i32::from(WIDTH_STEP), 0),
            Act::ComposeGrowHeight => (0, i32::from(HEIGHT_STEP)),
            Act::ComposeShrinkHeight => (0, -i32::from(HEIGHT_STEP)),
            Act::ComposeMaximise => {
                self.flush(ctx);
                self.maximised = !self.maximised;
                if !self.maximised {
                    save(self.size, ctx);
                }
                return true;
            }
            _ => return false,
        };
        self.flush(ctx);
        let drawn = self.drawn(body);
        let (top_w, top_h) = ceiling(body);
        let (min_w, min_h) = MIN_SIZE;
        let (mut w, mut h) = if self.maximised {
            floored(drawn)
        } else {
            self.size
        };
        if by_w != 0 {
            w = fit(drawn.0, by_w, top_w, min_w);
        }
        if by_h != 0 {
            h = fit(drawn.1, by_h, top_h, min_h);
        }
        if !self.maximised && within((w, h), body) == drawn {
            return true;
        }
        self.maximised = false;
        if (w, h) != self.size {
            self.size = (w, h);
            save(self.size, ctx);
        }
        true
    }

    /// The border drag (D15): a left press on the box's right or bottom border (or their corner)
    /// starts it; a drag moves the size by twice the pointer's travel from the press (the box
    /// stays centred), within [`MIN_SIZE`] and the body less a one-cell margin, and leaves
    /// maximised; the release ends it and saves the size. A press that finds a drag still held
    /// (its release lost) saves that drag's size first, as does any event after
    /// [`on_mouse_lost`](Self::on_mouse_lost). `Consumed` for every step of a drag; `Pass` for
    /// anything else.
    pub(crate) fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        self.flush(ctx);
        let (x, y) = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if self.drag.take().is_some_and(|drag| drag.moved) {
                    save(self.size, ctx);
                }
                let shown = self.last_box.get();
                self.drag = edge(shown, x, y).map(|edge| Drag {
                    edge,
                    from: (shown.width, shown.height),
                    at: (x, y),
                    moved: false,
                });
                if self.drag.is_some() {
                    Handled::Consumed
                } else {
                    Handled::Pass
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(mut drag) = self.drag else {
                    return Handled::Pass;
                };
                let (top_w, top_h) = ceiling(self.last_body.get());
                let (min_w, min_h) = MIN_SIZE;
                let (mut w, mut h) = if self.maximised {
                    floored(drag.from)
                } else {
                    self.size
                };
                if matches!(drag.edge, Edge::Right | Edge::Corner) {
                    let travel = 2 * (i32::from(x) - i32::from(drag.at.0));
                    w = fit(drag.from.0, travel, top_w, min_w);
                }
                if matches!(drag.edge, Edge::Bottom | Edge::Corner) {
                    let travel = 2 * (i32::from(y) - i32::from(drag.at.1));
                    h = fit(drag.from.1, travel, top_h, min_h);
                }
                self.maximised = false;
                self.size = (w, h);
                drag.moved = true;
                self.drag = Some(drag);
                Handled::Consumed
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(drag) = self.drag.take() else {
                    return Handled::Pass;
                };
                if drag.moved {
                    save(self.size, ctx);
                }
                Handled::Consumed
            }
            _ => Handled::Pass,
        }
    }

    /// Ends a drag whose release will never come (capture went off; the shell's
    /// `Tab::on_mouse_lost` carries no `Ctx`): the size it left is saved by the next
    /// [`on_mouse`](Self::on_mouse), [`on_size_act`](Self::on_size_act) or
    /// [`flush`](Self::flush). Nothing without a drag that moved.
    pub(crate) const fn on_mouse_lost(&mut self) {
        if let Some(Drag { moved: true, .. }) = self.drag.take() {
            self.unsaved = true;
        }
    }

    /// Saves the size a drag left when its release was lost (see
    /// [`on_mouse_lost`](Self::on_mouse_lost)), once. A host calls it with any `Ctx` it has
    /// (a key, a refresh tick, the modal's close); nothing when nothing is pending.
    pub(crate) fn flush(&mut self, ctx: &Ctx<'_>) {
        if core::mem::take(&mut self.unsaved) {
            save(self.size, ctx);
        }
    }

    /// Draws the box over `body` (the rest faded), the crumb row (`describe › rewrite ›
    /// review`, the stage's crumb bold) and `hint` on the bottom border; answers the content rect
    /// below the crumb row.
    pub(crate) fn render(
        &self,
        frame: &mut Frame<'_>,
        body: Rect,
        title: &str,
        stage: Stage,
        hint: &str,
        theme: &Theme,
    ) -> Rect {
        let (w, h) = self.drawn(body);
        self.last_body.set(body);
        self.last_box.set(centered(body, w, h));
        let content = Modal::new(title)
            .size(ModalSize::Fixed { w, h })
            .hint(hint)
            .render(frame, body, theme);
        let crumbs = Rect {
            height: content.height.min(1),
            ..content
        };
        frame.render_widget(Paragraph::new(crumb_line(stage, theme)), crumbs);
        Rect {
            y: content.y.saturating_add(1),
            height: content.height.saturating_sub(1),
            ..content
        }
    }
}

/// The crumb row: a blank, then each crumb, the stage's in `theme.title` (bold), the others
/// dim.
fn crumb_line(stage: Stage, theme: &Theme) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (index, crumb) in CRUMBS.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(SEPARATOR, theme.dim));
        }
        let style = if index == stage.crumb() {
            theme.title
        } else {
            theme.dim
        };
        spans.push(Span::styled(crumb, style));
    }
    Line::from(spans)
}

/// Asks the shell to keep and save `size` under [`SIZE_KEY`].
fn save(size: (u16, u16), ctx: &Ctx<'_>) {
    ctx.emit(Action::SaveModalSize {
        name: SIZE_KEY,
        size,
    });
}

/// `size` raised to [`MIN_SIZE`] per dimension.
fn floored((w, h): (u16, u16)) -> (u16, u16) {
    (w.max(MIN_SIZE.0), h.max(MIN_SIZE.1))
}

/// The maximised size over `body`: the body less a one-cell margin on each side.
const fn ceiling(body: Rect) -> (u16, u16) {
    (body.width.saturating_sub(2), body.height.saturating_sub(2))
}

/// `size` as drawn unmaximised over `body`: clamped to the [`ceiling`].
fn within((w, h): (u16, u16), body: Rect) -> (u16, u16) {
    let (top_w, top_h) = ceiling(body);
    (w.min(top_w), h.min(top_h))
}

/// `from` moved `by` cells, at most `top` and at least `floor` (the floor wins over a body
/// smaller than it; the box is drawn clamped to the body).
fn fit(from: u16, by: i32, top: u16, floor: u16) -> u16 {
    let moved = u16::try_from((i32::from(from) + by).max(0)).unwrap_or(u16::MAX);
    moved.min(top).max(floor)
}

/// The border of `area` under `(x, y)`: its right column, its bottom row or their corner.
fn edge(area: Rect, x: u16, y: u16) -> Option<Edge> {
    if area.is_empty() {
        return None;
    }
    let (right, bottom) = (area.right() - 1, area.bottom() - 1);
    let on_right = x == right && (area.y..=bottom).contains(&y);
    let on_bottom = y == bottom && (area.x..=right).contains(&x);
    match (on_right, on_bottom) {
        (true, true) => Some(Edge::Corner),
        (true, false) => Some(Edge::Right),
        (false, true) => Some(Edge::Bottom),
        (false, false) => None,
    }
}

/// What one frame or tick did to a [`RewriteTurn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnEvent {
    /// Nothing the host shows.
    None,
    /// The runtime accepted the turn.
    Started,
    /// The turn ended its answer: the reply text.
    Reply(String),
    /// The turn failed, or ended otherwise: why, one line.
    Failed(String),
    /// The turn ran past [`REWRITE_TIMEOUT_TICKS`]: it is being cancelled.
    TimedOut,
}

/// Where a [`RewriteTurn`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Sent, not accepted yet.
    Starting,
    /// Accepted: chunks stream.
    Streaming,
    /// Cancelled before its acceptance: the acceptance sends the `ChatCancel`.
    CancelOnAccept,
    /// Its `ChatCancel` is sent; the rest of its frames end it quietly.
    Cancelling,
    /// Over: no frame does anything.
    Done,
}

/// One help-style turn (D13, MOD-55's path), followed to the reply text: it reacts only to the
/// frames it can receive in its phase (`agent_help.rs`'s table), counts the refresh ticks to
/// its timeout (D5) and cancels, at once or on acceptance.
#[derive(Debug, Clone)]
pub(crate) struct RewriteTurn {
    /// The accepted turn's step.
    step: Option<StepId>,
    /// The reply so far.
    text: String,
    /// Refresh ticks since the start.
    ticks: u32,
    /// Where the turn is.
    phase: Phase,
    /// The request's name, which a refused start fails under.
    request: &'static str,
}

impl RewriteTurn {
    /// Sends `request` (named `name`, the name its refusal fails under) and follows its turn.
    pub(crate) fn start(request: StoreRequest, name: &'static str, ctx: &mut Ctx<'_>) -> Self {
        ctx.request(request);
        Self {
            step: None,
            text: String::new(),
            ticks: 0,
            phase: Phase::Starting,
            request: name,
        }
    }

    /// A reply addressed to the host: `ChatAccepted` starts the turn (or, after a cancel, sends
    /// its `ChatCancel`), each `AssistantChunk` adds to the reply, `Ended { EndTurn }` answers
    /// it; another end, a failed frame or the request's own failure is a failure; a cancelled
    /// turn's frames end it quietly, and every other frame does nothing.
    pub(crate) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) -> TurnEvent {
        let live = matches!(self.phase, Phase::Starting | Phase::Streaming);
        match (self.phase, reply) {
            (Phase::Starting, StoreReply::ChatAccepted { step_id, .. }) => {
                self.step = Some(*step_id);
                self.phase = Phase::Streaming;
                TurnEvent::Started
            }
            (Phase::CancelOnAccept, StoreReply::ChatAccepted { step_id, .. }) => {
                ctx.request(StoreRequest::ChatCancel { step_id: *step_id });
                self.step = Some(*step_id);
                self.phase = Phase::Cancelling;
                TurnEvent::None
            }
            (_, StoreReply::Failed { request, message }) if live && *request == self.request => {
                self.phase = Phase::Done;
                TurnEvent::Failed(message.clone())
            }
            (_, StoreReply::Chat(ChatFrame::Failed { message })) if live => {
                self.phase = Phase::Done;
                TurnEvent::Failed(message.clone())
            }
            (Phase::Streaming, StoreReply::Chat(ChatFrame::Event(envelope))) => {
                if let DriverEvent::AssistantChunk(chunk) = &envelope.event {
                    self.text.push_str(&chunk.text);
                }
                TurnEvent::None
            }
            (Phase::Streaming, StoreReply::Chat(ChatFrame::Ended { stop_reason })) => {
                self.phase = Phase::Done;
                if *stop_reason == StopReason::EndTurn {
                    TurnEvent::Reply(core::mem::take(&mut self.text))
                } else {
                    TurnEvent::Failed(format!("the agent stopped ({stop_reason})"))
                }
            }
            (
                Phase::Cancelling,
                StoreReply::Chat(ChatFrame::Ended { .. } | ChatFrame::Failed { .. }),
            ) => {
                self.phase = Phase::Done;
                TurnEvent::None
            }
            (Phase::Cancelling | Phase::CancelOnAccept, StoreReply::Failed { request, .. })
                if *request == CHAT_CANCEL || *request == self.request =>
            {
                self.phase = Phase::Done;
                TurnEvent::None
            }
            _ => TurnEvent::None,
        }
    }

    /// A refresh tick (one a second, D5): counted while the turn runs; the
    /// [`REWRITE_TIMEOUT_TICKS`]th cancels it and answers `TimedOut`.
    pub(crate) fn on_refresh(&mut self, ctx: &mut Ctx<'_>) -> TurnEvent {
        if !matches!(self.phase, Phase::Starting | Phase::Streaming) {
            return TurnEvent::None;
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks < REWRITE_TIMEOUT_TICKS {
            return TurnEvent::None;
        }
        self.cancel(ctx);
        TurnEvent::TimedOut
    }

    /// Cancels the turn: its `ChatCancel` now when it was accepted, else on its acceptance
    /// (MOD-55 A-2). Nothing once it is over or already cancelling.
    pub(crate) fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        match (self.phase, self.step) {
            (Phase::Starting, _) => self.phase = Phase::CancelOnAccept,
            (Phase::Streaming, Some(step_id)) => {
                ctx.request(StoreRequest::ChatCancel { step_id });
                self.phase = Phase::Cancelling;
            }
            _ => {}
        }
    }

    /// Refresh ticks since the start, for "rewriting… 12 s".
    #[must_use]
    pub(crate) const fn elapsed(&self) -> u32 {
        self.ticks
    }

    /// Whether the turn still runs (not over, not cancelled).
    #[must_use]
    pub(crate) const fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Streaming)
    }

    /// Whether the turn was cancelled before its acceptance and the acceptance has not come
    /// yet: the acceptance sends its `ChatCancel`, so a host keeps such a turn (and feeds it
    /// replies) after the modal closes. [`is_running`](Self::is_running) is `false` for it.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "MOD-118 M3 R3 keeps such a turn on the host")
    )]
    pub(crate) const fn awaits_cancel(&self) -> bool {
        matches!(self.phase, Phase::CancelOnAccept)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{TimeZone, Utc};
    use htui_agent::driver::DriverCaps;
    use htui_agent::event::{DriverEnvelope, TextChunk};
    use htui_core::fixtures::ids;
    use htui_core::model::Scope;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::app::{Emit, TopBarState};
    use crate::keys::Keys;
    use crate::store_worker::Origin;
    use crate::ui::tabs::TabId;

    /// What a `Ctx` borrows, held by the test.
    struct Bench {
        scope: Scope,
        top_bar: TopBarState,
        theme: Theme,
        emit: Emit,
        modals: BTreeMap<String, (u16, u16)>,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                scope: Scope {
                    workspace_id: ids::WORKSPACE_GRAPHICS,
                    project_ids: vec![ids::PROJECT_VULKAN],
                },
                top_bar: TopBarState::default(),
                theme: Theme::default(),
                emit: Emit::default(),
                modals: BTreeMap::new(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &[],
                &self.top_bar,
                Keys::compiled(),
                &self.theme,
                Origin::Tab(TabId("bench")),
                &self.emit,
            )
            .with_modals(&self.modals)
        }

        /// The sizes asked to be saved since the last drain.
        fn saved(&self) -> Vec<(u16, u16)> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| match action {
                    Action::SaveModalSize { name, size } => {
                        assert_eq!(name, SIZE_KEY);
                        Some(size)
                    }
                    _ => None,
                })
                .collect()
        }

        /// The requests sent since the last drain.
        fn sent(&self) -> Vec<StoreRequest> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| match action {
                    Action::Store(request) => Some(request),
                    _ => None,
                })
                .collect()
        }
    }

    /// A tab body of `w` × `h` below a one-row header.
    const fn body(w: u16, h: u16) -> Rect {
        Rect::new(0, 1, w, h)
    }

    fn size_act(frame: &mut ComposeFrame, act: Act, body: Rect, bench: &Bench) -> bool {
        frame.on_size_act(act, body, &mut bench.ctx())
    }

    fn draw(frame: &ComposeFrame, stage: Stage, bench: &Bench) -> (Buffer, Rect) {
        draw_at(frame, body(120, 40), stage, bench)
    }

    /// Draws `frame` over `area` at the describe stage.
    fn draw_in(frame: &ComposeFrame, area: Rect, bench: &Bench) -> (Buffer, Rect) {
        draw_at(frame, area, Stage::Describe, bench)
    }

    fn draw_at(frame: &ComposeFrame, area: Rect, stage: Stage, bench: &Bench) -> (Buffer, Rect) {
        let backend = TestBackend::new(area.right(), area.bottom());
        let mut term = Terminal::new(backend).expect("a test terminal");
        let mut content = Rect::default();
        term.draw(|f| {
            content = frame.render(f, area, "New requirement", stage, "esc close", &bench.theme);
        })
        .expect("draws");
        (term.backend().buffer().clone(), content)
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }
    }

    fn accepted(step_id: StepId) -> StoreReply {
        StoreReply::ChatAccepted {
            step_id,
            session_ref: None,
            caps: DriverCaps {
                permission_requests: false,
                edit_proposals: false,
                plans: false,
                thoughts: false,
                follow_up_in_session: false,
                resume: false,
                usage: false,
                usage_mid_turn: false,
                authenticate: false,
                mcp_stdio: false,
                mcp_http: false,
            },
            prompts: false,
        }
    }

    fn chunk(text: &str) -> StoreReply {
        StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::AssistantChunk(TextChunk {
                text: text.to_owned(),
                message_id: None,
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        })))
    }

    fn ended(stop_reason: StopReason) -> StoreReply {
        StoreReply::Chat(ChatFrame::Ended { stop_reason })
    }

    /// The request name the tests' turns go under.
    const REWRITE: &str = "workspaces";

    /// A turn started on a stand-in request (the turn never reads it).
    fn started(bench: &Bench) -> RewriteTurn {
        let turn = RewriteTurn::start(StoreRequest::Workspaces, REWRITE, &mut bench.ctx());
        assert!(matches!(
            bench.sent().as_slice(),
            [StoreRequest::Workspaces]
        ));
        turn
    }

    #[test]
    fn the_size_opens_saved_else_default() {
        let mut bench = Bench::new();
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), DEFAULT_SIZE);
        bench.modals.insert(SIZE_KEY.to_owned(), (110, 30));
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), (110, 30));
        bench.modals.clear();
        bench.modals.insert("other".to_owned(), (70, 20));
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), DEFAULT_SIZE);
    }

    /// C-M2: a saved size under the floor (a hand-edited state file) opens at the floor, per
    /// dimension, so the box is never too small to see.
    #[test]
    fn a_saved_size_under_the_floor_opens_at_the_floor() {
        let mut bench = Bench::new();
        bench.modals.insert(SIZE_KEY.to_owned(), (0, 0));
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), MIN_SIZE);
        bench.modals.insert(SIZE_KEY.to_owned(), (10, 30));
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), (60, 30));
        bench.modals.insert(SIZE_KEY.to_owned(), (110, 3));
        assert_eq!(ComposeFrame::open(&bench.ctx()).size(), (110, 16));
    }

    #[test]
    fn ctrl_arrows_step_and_clamp_to_the_floor_and_the_body() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        // The ceiling is the body less a one-cell margin, (100, 30).
        let area = body(102, 32);
        assert!(size_act(&mut frame, Act::ComposeGrowWidth, area, &bench));
        assert_eq!(frame.size(), (100, 28));
        assert!(size_act(&mut frame, Act::ComposeGrowWidth, area, &bench));
        assert_eq!(frame.size(), (100, 28), "the body is the ceiling");
        assert!(size_act(&mut frame, Act::ComposeGrowHeight, area, &bench));
        assert_eq!(frame.size(), (100, 30));
        assert!(size_act(&mut frame, Act::ComposeGrowHeight, area, &bench));
        assert_eq!(frame.size(), (100, 30));
        assert!(size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench));
        assert_eq!(frame.size(), (100, 28));
        for _ in 0..20 {
            size_act(&mut frame, Act::ComposeShrinkWidth, area, &bench);
            size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench);
        }
        assert_eq!(frame.size(), MIN_SIZE, "the floor");
        assert!(size_act(&mut frame, Act::ComposeShrinkWidth, area, &bench));
        assert_eq!(frame.size(), MIN_SIZE);
        // A body under the floor: the floor stays (the box is drawn clamped to the body).
        assert!(size_act(
            &mut frame,
            Act::ComposeGrowWidth,
            body(50, 10),
            &bench
        ));
        assert_eq!(frame.size(), MIN_SIZE);
        // Not a size act.
        assert!(!size_act(&mut frame, Act::ComposeCreate, area, &bench));
        assert!(!size_act(&mut frame, Act::ListDown, area, &bench));
    }

    #[test]
    fn f11_maximises_to_the_body_and_back_to_the_last_size() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(140, 44);
        assert!(size_act(&mut frame, Act::ComposeShrinkWidth, area, &bench));
        assert_eq!(frame.size(), (92, 28));
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(
            frame.drawn(area),
            (138, 42),
            "the body less a one-cell margin"
        );
        assert_eq!(frame.size(), (92, 28), "the unmaximised size is kept");
        // C-L4: maximised follows the body when the terminal is resized.
        assert_eq!(frame.drawn(body(100, 30)), (98, 28));
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(frame.drawn(area), (92, 28), "the last unmaximised size");
        // A step while maximised steps from the maximised size and leaves maximise.
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert!(size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench));
        assert_eq!(frame.size(), (138, 40));
        assert_eq!(frame.drawn(area), (138, 40));
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(frame.drawn(area), (138, 42), "maximised again");
    }

    #[test]
    fn every_size_change_asks_to_save_it() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(102, 32);
        size_act(&mut frame, Act::ComposeGrowWidth, area, &bench);
        assert_eq!(bench.saved(), [(100, 28)]);
        size_act(&mut frame, Act::ComposeGrowWidth, area, &bench);
        assert_eq!(bench.saved(), [], "no change, nothing saved");
        size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench);
        assert_eq!(bench.saved(), [(100, 26)]);
        size_act(&mut frame, Act::ComposeMaximise, area, &bench);
        assert_eq!(bench.saved(), [], "a maximised size is never saved");
        size_act(&mut frame, Act::ComposeMaximise, area, &bench);
        assert_eq!(bench.saved(), [(100, 26)], "the restored size");
    }

    /// C-M1: after a restart the modal opens at the unmaximised size, so `F11` still maximises.
    #[test]
    fn a_maximised_size_is_never_saved() {
        let mut bench = Bench::new();
        let area = body(140, 44);
        let mut frame = ComposeFrame::open(&bench.ctx());
        size_act(&mut frame, Act::ComposeShrinkWidth, area, &bench);
        assert_eq!(bench.saved(), [(92, 28)]);
        size_act(&mut frame, Act::ComposeMaximise, area, &bench);
        assert_eq!(frame.drawn(area), (138, 42));
        assert_eq!(bench.saved(), []);
        // A restart: a fresh modal over what was saved.
        bench.modals.insert(SIZE_KEY.to_owned(), (92, 28));
        let mut frame = ComposeFrame::open(&bench.ctx());
        assert_eq!(frame.drawn(area), (92, 28), "opens unmaximised");
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(frame.drawn(area), (138, 42), "and F11 maximises");
        assert_eq!(bench.saved(), []);
    }

    /// C-M2: no size under the floor is saved, not by `F11` on a tiny body, not by a step.
    #[test]
    fn nothing_under_the_floor_is_saved() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let tiny = body(40, 12);
        assert!(size_act(&mut frame, Act::ComposeMaximise, tiny, &bench));
        assert_eq!(frame.drawn(tiny), (38, 10));
        assert_eq!(bench.saved(), []);
        assert!(size_act(&mut frame, Act::ComposeMaximise, tiny, &bench));
        assert_eq!(bench.saved(), [DEFAULT_SIZE]);
        for act in [
            Act::ComposeShrinkWidth,
            Act::ComposeShrinkHeight,
            Act::ComposeGrowWidth,
            Act::ComposeGrowHeight,
            Act::ComposeMaximise,
            Act::ComposeShrinkWidth,
            Act::ComposeShrinkHeight,
        ] {
            assert!(size_act(&mut frame, act, tiny, &bench));
            let (w, h) = frame.size();
            assert!(w >= MIN_SIZE.0 && h >= MIN_SIZE.1, "{act:?}: {w}x{h}");
        }
        for (w, h) in bench.saved() {
            assert!(w >= MIN_SIZE.0 && h >= MIN_SIZE.1, "saved {w}x{h}");
        }
    }

    /// C-L3: a step changes only its own dimension, and only when the drawn box changes.
    #[test]
    fn a_grow_key_keeps_a_size_saved_on_a_bigger_terminal() {
        let mut bench = Bench::new();
        bench.modals.insert(SIZE_KEY.to_owned(), (140, 40));
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(100, 30);
        assert_eq!(frame.drawn(area), (98, 28));
        assert!(size_act(&mut frame, Act::ComposeGrowWidth, area, &bench));
        assert!(size_act(&mut frame, Act::ComposeGrowHeight, area, &bench));
        assert_eq!(frame.size(), (140, 40), "the drawn box did not change");
        assert_eq!(bench.saved(), []);
        assert!(size_act(&mut frame, Act::ComposeShrinkWidth, area, &bench));
        assert_eq!(
            frame.size(),
            (94, 40),
            "the width steps from the drawn one, the height keeps its saved value"
        );
        assert_eq!(bench.saved(), [(94, 40)]);
    }

    /// D-x: the drawn box is clamped to the maximised one, so `F11` never shrinks it.
    #[test]
    fn f11_never_shrinks_the_box() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(80, 23);
        let _ = draw_in(&frame, area, &bench);
        let shown = frame.last_box.get();
        assert_eq!((shown.width, shown.height), (78, 21));
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        let _ = draw_in(&frame, area, &bench);
        assert_eq!(frame.last_box.get(), shown);
    }

    #[test]
    fn a_border_drag_resizes_and_saves_on_release() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        assert_eq!((shown.width, shown.height), DEFAULT_SIZE);
        let (right, bottom) = (shown.right() - 1, shown.bottom() - 1);
        // Inside the box, not on a border: not a drag.
        let inside = mouse(
            MouseEventKind::Down(MouseButton::Left),
            shown.x + 3,
            shown.y + 3,
        );
        assert_eq!(frame.on_mouse(inside, &mut bench.ctx()), Handled::Pass);
        let stray = mouse(
            MouseEventKind::Drag(MouseButton::Left),
            right + 4,
            shown.y + 3,
        );
        assert_eq!(frame.on_mouse(stray, &mut bench.ctx()), Handled::Pass);
        assert_eq!(frame.size(), DEFAULT_SIZE);
        // The right border, four columns out: eight wider, the box still centred.
        let press = mouse(MouseEventKind::Down(MouseButton::Left), right, shown.y + 3);
        assert_eq!(frame.on_mouse(press, &mut bench.ctx()), Handled::Consumed);
        let pulled = mouse(
            MouseEventKind::Drag(MouseButton::Left),
            right + 4,
            shown.y + 3,
        );
        assert_eq!(frame.on_mouse(pulled, &mut bench.ctx()), Handled::Consumed);
        assert_eq!(frame.size(), (104, 28));
        assert_eq!(bench.saved(), [], "not saved before the release");
        let _ = draw(&frame, Stage::Describe, &bench);
        assert_eq!(
            frame.last_box.get().right() - 1,
            right + 4,
            "the border follows"
        );
        let release = mouse(
            MouseEventKind::Up(MouseButton::Left),
            right + 4,
            shown.y + 3,
        );
        assert_eq!(frame.on_mouse(release, &mut bench.ctx()), Handled::Consumed);
        assert_eq!(bench.saved(), [(104, 28)], "saved on release");
        // The bottom border, two rows in: four shorter; the corner moves both.
        let shown = frame.last_box.get();
        let bottom_now = shown.bottom() - 1;
        assert_eq!(bottom_now, bottom);
        frame.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), shown.x + 5, bottom),
            &mut bench.ctx(),
        );
        frame.on_mouse(
            mouse(
                MouseEventKind::Drag(MouseButton::Left),
                shown.x + 5,
                bottom - 2,
            ),
            &mut bench.ctx(),
        );
        assert_eq!(frame.size(), (104, 24));
        frame.on_mouse(
            mouse(
                MouseEventKind::Up(MouseButton::Left),
                shown.x + 5,
                bottom - 2,
            ),
            &mut bench.ctx(),
        );
        assert_eq!(bench.saved(), [(104, 24)]);
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        let corner = (shown.right() - 1, shown.bottom() - 1);
        frame.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), corner.0, corner.1),
            &mut bench.ctx(),
        );
        frame.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), 200, 200),
            &mut bench.ctx(),
        );
        assert_eq!(
            frame.size(),
            (118, 38),
            "clamped to the body less its margin"
        );
        // A lost release: what the drag left is saved on the next call with a `Ctx`, once.
        frame.on_mouse_lost();
        assert_eq!(bench.saved(), []);
        frame.flush(&bench.ctx());
        assert_eq!(bench.saved(), [(118, 38)]);
        frame.flush(&bench.ctx());
        frame.on_mouse_lost();
        frame.flush(&bench.ctx());
        assert_eq!(bench.saved(), [], "once");
        // A press and release without a move saves nothing.
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        let (right, y) = (shown.right() - 1, shown.y + 3);
        frame.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), right, y),
            &mut bench.ctx(),
        );
        frame.on_mouse(
            mouse(MouseEventKind::Up(MouseButton::Left), right, y),
            &mut bench.ctx(),
        );
        assert_eq!(bench.saved(), []);
    }

    /// C-L1: a drag whose release never came is saved by the next press inside the box, whether
    /// the host heard capture go off or not, and by a size key.
    #[test]
    fn a_lost_release_is_saved_by_the_next_press() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let press = |frame: &mut ComposeFrame, x: u16, y: u16| {
            frame.on_mouse(
                mouse(MouseEventKind::Down(MouseButton::Left), x, y),
                &mut bench.ctx(),
            )
        };
        let pull = |frame: &mut ComposeFrame, x: u16, y: u16| {
            frame.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), x, y),
                &mut bench.ctx(),
            )
        };
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        let (right, y) = (shown.right() - 1, shown.y + 3);
        press(&mut frame, right, y);
        pull(&mut frame, right + 2, y);
        assert_eq!(frame.size(), (100, 28));
        frame.on_mouse_lost();
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        assert_eq!(press(&mut frame, shown.x + 3, shown.y + 3), Handled::Pass);
        assert_eq!(bench.saved(), [(100, 28)], "the dragged size is saved");
        // The host never heard the release was lost: the press still ends the drag first.
        let (right, y) = (shown.right() - 1, shown.y + 3);
        press(&mut frame, right, y);
        pull(&mut frame, right + 2, y);
        assert_eq!(frame.size(), (104, 28));
        assert_eq!(press(&mut frame, shown.x + 3, shown.y + 3), Handled::Pass);
        assert_eq!(bench.saved(), [(104, 28)]);
        // A size key saves a lost drag before its own step.
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        let (right, y) = (shown.right() - 1, shown.y + 3);
        press(&mut frame, right, y);
        pull(&mut frame, right - 2, y);
        frame.on_mouse_lost();
        assert!(size_act(
            &mut frame,
            Act::ComposeGrowHeight,
            body(120, 40),
            &bench
        ));
        assert_eq!(bench.saved(), [(100, 28), (100, 30)]);
    }

    /// C-L2: the drag moves the size by the pointer's travel, so a box of the other parity than
    /// the body does not snap a cell when the pointer moves only along the border.
    #[test]
    fn a_drag_on_an_odd_body_does_not_snap() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(121, 41);
        let _ = draw_in(&frame, area, &bench);
        let shown = frame.last_box.get();
        assert_eq!((shown.width, shown.height), DEFAULT_SIZE);
        let (right, bottom) = (shown.right() - 1, shown.bottom() - 1);
        let at = |kind, x, y, frame: &mut ComposeFrame| {
            frame.on_mouse(mouse(kind, x, y), &mut bench.ctx())
        };
        at(
            MouseEventKind::Down(MouseButton::Left),
            right,
            shown.y + 3,
            &mut frame,
        );
        for row in [shown.y + 4, shown.y + 9, shown.y + 1] {
            at(
                MouseEventKind::Drag(MouseButton::Left),
                right,
                row,
                &mut frame,
            );
            assert_eq!(frame.size(), DEFAULT_SIZE, "row {row}");
        }
        at(
            MouseEventKind::Drag(MouseButton::Left),
            right + 3,
            shown.y + 1,
            &mut frame,
        );
        assert_eq!(frame.size(), (102, 28));
        at(
            MouseEventKind::Up(MouseButton::Left),
            right + 3,
            shown.y + 1,
            &mut frame,
        );
        assert_eq!(bench.saved(), [(102, 28)]);
        // The bottom border, the pointer moving only along it.
        let _ = draw_in(&frame, area, &bench);
        let shown = frame.last_box.get();
        at(
            MouseEventKind::Down(MouseButton::Left),
            shown.x + 5,
            bottom,
            &mut frame,
        );
        for column in [shown.x + 6, shown.x + 20] {
            at(
                MouseEventKind::Drag(MouseButton::Left),
                column,
                bottom,
                &mut frame,
            );
            assert_eq!(frame.size(), (102, 28), "column {column}");
        }
    }

    /// A drag from the maximised box starts at the drawn size and leaves maximise.
    #[test]
    fn a_drag_from_maximised_starts_at_the_drawn_size() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        assert!(size_act(
            &mut frame,
            Act::ComposeMaximise,
            body(120, 40),
            &bench
        ));
        let _ = draw(&frame, Stage::Describe, &bench);
        let shown = frame.last_box.get();
        assert_eq!((shown.width, shown.height), (118, 38));
        let (right, y) = (shown.right() - 1, shown.y + 3);
        for (kind, x) in [
            (MouseEventKind::Down(MouseButton::Left), right),
            (MouseEventKind::Drag(MouseButton::Left), right - 4),
            (MouseEventKind::Up(MouseButton::Left), right - 4),
        ] {
            frame.on_mouse(mouse(kind, x, y), &mut bench.ctx());
        }
        assert_eq!(frame.size(), (110, 38));
        assert_eq!(bench.saved(), [(110, 38)]);
        assert!(size_act(
            &mut frame,
            Act::ComposeMaximise,
            body(120, 40),
            &bench
        ));
        assert_eq!(frame.drawn(body(120, 40)), (118, 38), "maximises again");
        assert_eq!(bench.saved(), []);
    }

    #[test]
    fn the_crumbs_mark_the_stage() {
        let bench = Bench::new();
        let frame = ComposeFrame::open(&bench.ctx());
        for (stage, marked) in [
            (Stage::Describe, "describe"),
            (Stage::Rewriting, "rewrite"),
            (Stage::Review, "review"),
            (Stage::Edit, "review"),
        ] {
            let (buf, content) = draw(&frame, stage, &bench);
            let shown = frame.last_box.get();
            let crumbs = content.y - 1;
            assert_eq!(crumbs, shown.y + 1, "the crumb row is the first inside");
            let row: String = (shown.x..shown.right())
                .map(|x| buf[(x, crumbs)].symbol().to_owned())
                .collect();
            assert!(
                row.contains("describe \u{203a} rewrite \u{203a} review"),
                "{row}"
            );
            for word in CRUMBS {
                let at = row.find(word).expect("each crumb is drawn");
                let x = shown.x + u16::try_from(row[..at].chars().count()).expect("fits");
                let style = buf[(x, crumbs)].style();
                let want = if word == marked {
                    bench.theme.title
                } else {
                    bench.theme.dim
                };
                assert_eq!(style.add_modifier, want.add_modifier, "{stage:?}: {word}");
            }
            assert_eq!(
                content.height,
                shown.height - 3,
                "{stage:?}: borders and crumbs"
            );
            let border = row_text(&buf, shown.bottom() - 1);
            assert!(border.contains("esc close"), "{border}");
            let top = row_text(&buf, shown.y);
            assert!(top.contains("New requirement"), "{top}");
        }
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn a_turn_accumulates_chunks_and_answers_on_end_turn() {
        let bench = Bench::new();
        let mut turn = started(&bench);
        assert!(turn.is_running());
        // A chunk before the acceptance is not this phase's frame.
        assert_eq!(
            turn.on_reply(&chunk("early"), &mut bench.ctx()),
            TurnEvent::None
        );
        let step = StepId::new();
        assert_eq!(
            turn.on_reply(&accepted(step), &mut bench.ctx()),
            TurnEvent::Started
        );
        assert_eq!(
            turn.on_reply(&chunk("```json\n{"), &mut bench.ctx()),
            TurnEvent::None
        );
        assert_eq!(
            turn.on_reply(&chunk("}\n```"), &mut bench.ctx()),
            TurnEvent::None
        );
        assert_eq!(
            turn.on_reply(&ended(StopReason::EndTurn), &mut bench.ctx()),
            TurnEvent::Reply("```json\n{}\n```".to_owned())
        );
        assert!(!turn.is_running());
        assert!(bench.sent().is_empty());
        // Another end is a failure.
        let mut turn = started(&bench);
        turn.on_reply(&accepted(StepId::new()), &mut bench.ctx());
        assert_eq!(
            turn.on_reply(&ended(StopReason::MaxTokens), &mut bench.ctx()),
            TurnEvent::Failed(format!("the agent stopped ({})", StopReason::MaxTokens))
        );
    }

    #[test]
    fn a_turn_times_out_at_sixty_ticks_and_cancels() {
        let bench = Bench::new();
        let mut turn = started(&bench);
        let step = StepId::new();
        turn.on_reply(&accepted(step), &mut bench.ctx());
        for tick in 1..REWRITE_TIMEOUT_TICKS {
            assert_eq!(turn.on_refresh(&mut bench.ctx()), TurnEvent::None, "{tick}");
        }
        assert_eq!(turn.elapsed(), REWRITE_TIMEOUT_TICKS - 1);
        assert!(bench.sent().is_empty());
        assert_eq!(turn.on_refresh(&mut bench.ctx()), TurnEvent::TimedOut);
        assert!(
            matches!(bench.sent().as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step)
        );
        assert!(!turn.is_running());
        assert_eq!(
            turn.on_refresh(&mut bench.ctx()),
            TurnEvent::None,
            "counted once"
        );
        assert_eq!(turn.elapsed(), REWRITE_TIMEOUT_TICKS);
        // Before the acceptance: the timeout cancels on acceptance.
        let mut turn = started(&bench);
        for _ in 1..REWRITE_TIMEOUT_TICKS {
            turn.on_refresh(&mut bench.ctx());
        }
        assert_eq!(turn.on_refresh(&mut bench.ctx()), TurnEvent::TimedOut);
        assert!(bench.sent().is_empty(), "no step to cancel yet");
        let step = StepId::new();
        assert_eq!(
            turn.on_reply(&accepted(step), &mut bench.ctx()),
            TurnEvent::None
        );
        assert!(
            matches!(bench.sent().as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step)
        );
    }

    /// A turn cancelled before its acceptance awaits it (to send its `ChatCancel`), so the host
    /// keeps it after the modal closes; it no longer runs.
    #[test]
    fn a_turn_cancelled_before_acceptance_awaits_it() {
        let bench = Bench::new();
        let mut turn = started(&bench);
        assert!(!turn.awaits_cancel());
        turn.cancel(&mut bench.ctx());
        assert!(turn.awaits_cancel());
        assert!(!turn.is_running());
        turn.on_reply(&accepted(StepId::new()), &mut bench.ctx());
        assert!(!turn.awaits_cancel(), "its cancel is sent");
        let _ = bench.sent();
        // An accepted turn's cancel goes at once: nothing to await.
        let mut turn = started(&bench);
        turn.on_reply(&accepted(StepId::new()), &mut bench.ctx());
        turn.cancel(&mut bench.ctx());
        assert!(!turn.awaits_cancel());
        let _ = bench.sent();
        // A start refused while awaiting ends it.
        let mut turn = started(&bench);
        turn.cancel(&mut bench.ctx());
        let refused = StoreReply::Failed {
            request: REWRITE,
            message: "no".to_owned(),
        };
        turn.on_reply(&refused, &mut bench.ctx());
        assert!(!turn.awaits_cancel());
    }

    /// MOD-55 A-2, `agent_help.rs`'s `esc_before_acceptance_cancels_on_acceptance`.
    #[test]
    fn a_cancel_before_acceptance_cancels_on_acceptance() {
        let bench = Bench::new();
        let mut turn = started(&bench);
        turn.cancel(&mut bench.ctx());
        assert!(bench.sent().is_empty(), "no step to cancel yet");
        assert!(!turn.is_running());
        let step = StepId::new();
        assert_eq!(
            turn.on_reply(&accepted(step), &mut bench.ctx()),
            TurnEvent::None
        );
        assert!(
            matches!(bench.sent().as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step)
        );
        assert_eq!(
            turn.on_reply(&ended(StopReason::Cancelled), &mut bench.ctx()),
            TurnEvent::None
        );
        // Cancelling an accepted turn sends at once; a second cancel sends nothing.
        let mut turn = started(&bench);
        let step = StepId::new();
        turn.on_reply(&accepted(step), &mut bench.ctx());
        turn.cancel(&mut bench.ctx());
        assert!(
            matches!(bench.sent().as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step)
        );
        turn.cancel(&mut bench.ctx());
        assert!(bench.sent().is_empty());
    }

    #[test]
    fn a_failed_start_is_a_failure_with_its_sentence() {
        let bench = Bench::new();
        let refusal = "not sent: the text matches the github_token rule";
        for failure in [
            StoreReply::Failed {
                request: REWRITE,
                message: refusal.to_owned(),
            },
            StoreReply::Chat(ChatFrame::Failed {
                message: refusal.to_owned(),
            }),
        ] {
            let mut turn = started(&bench);
            assert_eq!(
                turn.on_reply(&failure, &mut bench.ctx()),
                TurnEvent::Failed(refusal.to_owned())
            );
            assert!(!turn.is_running());
        }
        // Another request's failure is not this turn's.
        let mut turn = started(&bench);
        let other = StoreReply::Failed {
            request: "items",
            message: "no".to_owned(),
        };
        assert_eq!(turn.on_reply(&other, &mut bench.ctx()), TurnEvent::None);
        assert!(turn.is_running());
        // While streaming, the same.
        turn.on_reply(&accepted(StepId::new()), &mut bench.ctx());
        assert_eq!(
            turn.on_reply(
                &StoreReply::Chat(ChatFrame::Failed {
                    message: "recorder refused".to_owned()
                }),
                &mut bench.ctx()
            ),
            TurnEvent::Failed("recorder refused".to_owned())
        );
    }

    #[test]
    fn frames_after_a_cancel_report_nothing() {
        let bench = Bench::new();
        let mut turn = started(&bench);
        let step = StepId::new();
        turn.on_reply(&accepted(step), &mut bench.ctx());
        turn.on_reply(&chunk("half"), &mut bench.ctx());
        turn.cancel(&mut bench.ctx());
        let _ = bench.sent();
        for late in [
            chunk(" more"),
            ended(StopReason::EndTurn),
            accepted(StepId::new()),
            StoreReply::Chat(ChatFrame::Failed {
                message: "gone".to_owned(),
            }),
            StoreReply::Failed {
                request: REWRITE,
                message: "gone".to_owned(),
            },
            StoreReply::Failed {
                request: CHAT_CANCEL,
                message: "already over".to_owned(),
            },
        ] {
            assert_eq!(
                turn.on_reply(&late, &mut bench.ctx()),
                TurnEvent::None,
                "{late:?}"
            );
        }
        assert!(bench.sent().is_empty(), "nothing more sent");
        assert_eq!(turn.on_refresh(&mut bench.ctx()), TurnEvent::None);
    }

    /// D16: every compose act the host answers is typed; the size acts are the frame's.
    #[test]
    fn the_compose_acts_are_typed_verbs() {
        assert_eq!(verb(Act::ComposeCreate), Some(Verb::Create));
        assert_eq!(verb(Act::ConfirmYes), Some(Verb::Yes));
        assert_eq!(verb(Act::FormSave), Some(Verb::SaveEdit));
        assert_eq!(verb(Act::ComposeMaximise), None);
        assert_eq!(verb(Act::ListDown), None);
        assert_eq!(
            stack(Stage::Describe, views::LEAVE),
            views::COMPOSE_DESCRIBE
        );
        assert_eq!(stack(Stage::Review, views::LEAVE), views::LEAVE);
        assert_eq!(DISCARD_STACK, views::COMPOSE_DISCARD);
    }
}
