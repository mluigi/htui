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

// M3 T5 hosts the kit (`workspaces/requirements/new.rs`) and drops this expectation.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "MOD-118 M3 T5 hosts the compose kit")
)]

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

/// The verb `act` is in a compose stack, or `None` for a size act (see
/// [`ComposeFrame::on_size_act`]) or an act the kit's stacks do not offer.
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

/// The compose modal's box (D13): its size, resizing and drag, drawn with [`Modal`] at
/// [`ModalSize::Fixed`] over the tab body.
#[derive(Debug, Clone)]
pub(crate) struct ComposeFrame {
    /// `(width, height)`, before the body clamps it.
    size: (u16, u16),
    /// The size before `F11` maximised it; `Some` while maximised.
    restore: Option<(u16, u16)>,
    /// The border a drag holds, from its press to its release.
    drag: Option<Edge>,
    /// The box drawn last, for the border hit.
    last_box: Cell<Rect>,
    /// The body it was centred over, for the drag's arithmetic.
    last_body: Cell<Rect>,
}

impl ComposeFrame {
    /// A frame at the saved size, else [`DEFAULT_SIZE`].
    #[must_use]
    pub(crate) fn open(ctx: &Ctx<'_>) -> Self {
        Self {
            size: ctx.modal_size(SIZE_KEY).unwrap_or(DEFAULT_SIZE),
            restore: None,
            drag: None,
            last_box: Cell::new(Rect::default()),
            last_body: Cell::new(Rect::default()),
        }
    }

    /// The size, `(width, height)`, before the body clamps it.
    #[must_use]
    pub(crate) const fn size(&self) -> (u16, u16) {
        self.size
    }

    /// The five size acts (`ctrl` arrows step by 4 columns or 2 rows, clamped to
    /// [`MIN_SIZE`] and `body`; `F11` toggles between `body` less a one-cell margin and the
    /// last unmaximised size); `true` when `act` is one of them. Emits `Action::SaveModalSize`
    /// on every change.
    pub(crate) fn on_size_act(&mut self, act: Act, body: Rect, ctx: &mut Ctx<'_>) -> bool {
        let (w, h) = self.size;
        let size = match act {
            Act::ComposeGrowWidth => (w.saturating_add(WIDTH_STEP), h),
            Act::ComposeShrinkWidth => (w.saturating_sub(WIDTH_STEP), h),
            Act::ComposeGrowHeight => (w, h.saturating_add(HEIGHT_STEP)),
            Act::ComposeShrinkHeight => (w, h.saturating_sub(HEIGHT_STEP)),
            Act::ComposeMaximise => {
                let size = match self.restore.take() {
                    Some(restore) => restore,
                    None => {
                        self.restore = Some(self.size);
                        (body.width.saturating_sub(2), body.height.saturating_sub(2))
                    }
                };
                self.resize(size, ctx);
                return true;
            }
            _ => return false,
        };
        self.restore = None;
        self.resize(clamped(size, body), ctx);
        true
    }

    /// Takes `size`, saving it when it changed.
    fn resize(&mut self, size: (u16, u16), ctx: &Ctx<'_>) {
        if size != self.size {
            self.size = size;
            save(size, ctx);
        }
    }

    /// The border drag (D15): a left press on the box's right or bottom border (or their corner)
    /// starts it, a drag resizes, the release ends it and saves the size. `Consumed` for every
    /// step of a drag; `Pass` for anything else.
    pub(crate) fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        let (x, y) = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag = edge(self.last_box.get(), x, y);
                if self.drag.is_some() {
                    Handled::Consumed
                } else {
                    Handled::Pass
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(edge) = self.drag else {
                    return Handled::Pass;
                };
                let body = self.last_body.get();
                let (mut w, mut h) = self.size;
                if matches!(edge, Edge::Right | Edge::Corner) {
                    w = span_to(x, body.x, body.width);
                }
                if matches!(edge, Edge::Bottom | Edge::Corner) {
                    h = span_to(y, body.y, body.height);
                }
                self.restore = None;
                self.size = clamped((w, h), body);
                Handled::Consumed
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.drag.take().is_none() {
                    return Handled::Pass;
                }
                save(self.size, ctx);
                Handled::Consumed
            }
            _ => Handled::Pass,
        }
    }

    /// Ends a drag whose release will never come (capture went off): the size it left is
    /// saved. Nothing without a drag.
    pub(crate) fn on_mouse_lost(&mut self, ctx: &Ctx<'_>) {
        if self.drag.take().is_some() {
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
        let (w, h) = self.size;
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

/// `size` within [`MIN_SIZE`] and `body` (the floor wins over a body smaller than it; the
/// modal kit then clamps the box to the body).
fn clamped((w, h): (u16, u16), body: Rect) -> (u16, u16) {
    let (min_w, min_h) = MIN_SIZE;
    (
        w.clamp(min_w, body.width.max(min_w)),
        h.clamp(min_h, body.height.max(min_h)),
    )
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

/// The length of a box centred on a span of `len` cells from `start` whose far border falls on
/// `at`: twice the distance from the span's start to `at` (inclusive), less the span.
fn span_to(at: u16, start: u16, len: u16) -> u16 {
    let half = at.saturating_sub(start).saturating_add(1);
    half.saturating_mul(2).saturating_sub(len)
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
        let mut term = Terminal::new(TestBackend::new(120, 41)).expect("a test terminal");
        let mut content = Rect::default();
        term.draw(|f| {
            content = frame.render(
                f,
                body(120, 40),
                "New requirement",
                stage,
                "esc close",
                &bench.theme,
            );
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

    #[test]
    fn ctrl_arrows_step_and_clamp_to_the_floor_and_the_body() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(100, 30);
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
        // A body under the floor: the floor wins (the modal kit clamps the box when drawn).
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
        assert_eq!(frame.size(), (138, 42), "the body less a one-cell margin");
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(frame.size(), (92, 28), "the last unmaximised size");
        // A step while maximised steps from the maximised size and leaves maximise.
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert!(size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench));
        assert_eq!(frame.size(), (138, 40));
        assert!(size_act(&mut frame, Act::ComposeMaximise, area, &bench));
        assert_eq!(frame.size(), (138, 42), "maximised again");
    }

    #[test]
    fn every_size_change_asks_to_save_it() {
        let bench = Bench::new();
        let mut frame = ComposeFrame::open(&bench.ctx());
        let area = body(100, 30);
        size_act(&mut frame, Act::ComposeGrowWidth, area, &bench);
        assert_eq!(bench.saved(), [(100, 28)]);
        size_act(&mut frame, Act::ComposeGrowWidth, area, &bench);
        assert_eq!(bench.saved(), [], "no change, nothing saved");
        size_act(&mut frame, Act::ComposeShrinkHeight, area, &bench);
        assert_eq!(bench.saved(), [(100, 26)]);
        size_act(&mut frame, Act::ComposeMaximise, area, &bench);
        assert_eq!(bench.saved(), [(98, 28)]);
        size_act(&mut frame, Act::ComposeMaximise, area, &bench);
        assert_eq!(bench.saved(), [(100, 26)]);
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
        assert_eq!(frame.size(), (120, 40), "clamped to the body");
        // A lost release still saves what the drag left.
        frame.on_mouse_lost(&bench.ctx());
        assert_eq!(bench.saved(), [(120, 40)]);
        frame.on_mouse_lost(&bench.ctx());
        assert_eq!(bench.saved(), [], "once");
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
