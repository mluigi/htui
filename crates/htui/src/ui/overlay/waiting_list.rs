//! The waiting-on-you list (MOD-69 plan D6, D7; `R-TUI-11`): every row of the shell's last
//! `Waiting` reply, read straight from `ctx.top_bar.waiting`, so the list holds nothing but its
//! cursor and refreshes on every tick with no request of its own. `Enter` reveals the row's step;
//! the Runs pane stays the one place that answers (PRD scope). A `close-out` row opens its
//! checklist (MOD-135 M2 D7). A `draft` row's `Enter` reveals the draft instead, which the
//! Backlog opens as a prefilled item form (MOD-112 M5 D12), or, for a requirement draft, the
//! Workspaces tab opens as its review form (MOD-118 M4 D12). A coordinator turn's row has no
//! item: its `Enter` reveals the turn on the Chat tab (MOD-136 S9); the turn's own draft reveals
//! as any draft does, with no proposing item (M2 S6).
//!
//! Drawn on the MOD-115 kit: [`Modal`] is the frame, `kit::list` the rows (the `▌` gutter and the
//! selection band mark the cursor), `kit::empty` the empty state, and the key hint sits on the
//! modal's bottom border.

use std::borrow::Cow;
use std::cell::Cell;

use htui_core::model::{ItemId, RunId, Scope, StepId, WaitingSubject};
use htui_worker::{WaitingReason, WaitingRow, WaitingView};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::app::{Action, Ctx, Handled, OverlayAction, RevealTarget};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::Theme;
use crate::ui::cells::{self, cell_width, clip_line};
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::list::{self, Row, RowKind};
use crate::ui::kit::modal::{Modal, ModalSize};
use crate::ui::overlay::registry::{Overlay, OverlayId};
use crate::ui::tabs::backlog::detail::runs::COLLECT_UNBOUND;
use crossterm::event::KeyEvent;

/// The margin in front of every row, after the list's gutter, so the columns stay put whether or
/// not a row is selected.
const LEAD: &str = " ";

/// What a note leads with, to line up under the rows: the gutter's column, then [`LEAD`].
const NOTE_LEAD: &str = "  ";

/// Gap between two columns.
const GAP: &str = "  ";

/// The hint on the modal's bottom border (MOD-67 D9): `list.down`/`list.up` and `waiting.open`
/// are handled here, `overlay.close` by the shell.
const HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::WaitingOpen, "open"),
    Hint::One(Act::OverlayClose, "close"),
];

/// What a reply with no row says.
const EMPTY: &str = "nothing is waiting on you";

/// The empty state's next step: where a waiting row comes from.
const EMPTY_NEXT: &str = "a gate, a permission request or a blocked item will appear here";

/// What the list says before the first `Waiting` reply (blueprint A-6).
const READING: &str = "reading the store";

/// Offline, permission requests are not mirrored, so none can be listed (plan D4), and every row
/// is read-only: the Runs pane refuses the answer (review L3).
const OFFLINE: &str = "permissions unavailable (read-only offline)";

/// Online, the permission read failed with anything but `Unreachable` (review L4): none can be
/// listed, yet every row can still be answered, so the line claims neither offline nor read-only.
const UNREADABLE: &str = "permissions unavailable: the read failed";

/// The step column of a row with no step: the Runs pane's `PENDING` dash.
const NO_STEP: &str = "\u{2014}";

/// A row's identity across ticks (MOD-69 review M2): the list is re-read and re-sorted on every
/// tick, so an index alone would slide to another row when one sorts above it.
///
/// A coordinator row has no item (MOD-136 S9), so its identity is its run and step.
type RowId = (Option<ItemId>, Option<RunId>, Option<StepId>, WaitingReason);

/// `row`'s [`RowId`].
const fn id_of(row: &WaitingRow) -> RowId {
    (row.item(), row.run, row.step, row.reason)
}

/// Lists what waits on a person and reveals the selected row's step.
#[derive(Debug, Default)]
pub struct WaitingList {
    /// The highlighted row's index at the last read or key; a key stores it unclamped, every read
    /// clamps it to the rows on hand (H-3) and writes back where it found the anchor, so it is the
    /// fallback when the anchor's row is gone (review R1).
    cursor: Cell<usize>,
    /// The highlighted row's identity, re-found on every read (review M2). The first read with
    /// rows sets it, so the row shown on open is anchored before any key (review R1); `None`
    /// only while no read has had a row. A `Cell` because a read (`render`) takes `&self`.
    anchor: Cell<Option<RowId>>,
}

impl WaitingList {
    /// Identity of the list: the factory and the global `Ctrl+W` binding are registered under it.
    pub const ID: OverlayId = OverlayId("waiting_list");

    /// A list with its cursor on the first row.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The highlighted row of `rows`: the anchor's row (of several sharing its identity, the one
    /// nearest the stored index), else the stored index clamped; `None` while there are none.
    /// The answer becomes the cursor, index and identity both (review R1), so whatever row a read
    /// highlights is the one the next re-sort keeps.
    fn at(&self, rows: &[WaitingRow]) -> Option<usize> {
        let last = rows.len().checked_sub(1)?;
        let cursor = self.cursor.get();
        let anchored = self.anchor.get().and_then(|anchor| {
            rows.iter()
                .enumerate()
                .filter(|(_, row)| id_of(row) == anchor)
                .map(|(index, _)| index)
                .min_by_key(|index| index.abs_diff(cursor))
        });
        let at = anchored.unwrap_or_else(|| cursor.min(last));
        self.put(rows, at);
        Some(at)
    }

    /// Puts the cursor on `rows[index]`, index and identity both.
    fn put(&self, rows: &[WaitingRow], index: usize) {
        self.cursor.set(index);
        self.anchor.set(rows.get(index).map(id_of));
    }

    /// `Enter`: close, then reveal the selected row's step, both applied by the same drain (the
    /// `ConceptsSearch` order); a `close-out` row has no step and reveals its item's close-out
    /// checklist instead (MOD-135 M2 D7). Nothing on an empty list. A workspace's own item (MOD-147 D10: its
    /// project is the scope row, which the asked scope never holds) reveals like any other row
    /// (M3 D6): the reveal resolves by id, and the Backlog's `Items` read covers the scope row.
    fn enter(&self, rows: &[WaitingRow], ctx: &Ctx<'_>) {
        let Some(row) = self.at(rows).and_then(|at| rows.get(at)) else {
            return;
        };
        // MOD-136 S9: a coordinator row has no item; it reveals its turn on the Chat tab. A turn
        // row without a run (none is built) reveals nothing and leaves the list open. A
        // coordinator turn's draft (M2 S6) is the draft's to open, not the turn's: the same
        // reveal as an item run's draft, with no proposing item.
        let (item, item_key) = match &row.subject {
            WaitingSubject::Coordinator(owner) => {
                let target = match row.reason {
                    WaitingReason::Draft(draft) => RevealTarget::Draft {
                        draft,
                        item: None,
                        key: draft.to_string(),
                    },
                    WaitingReason::RequirementDraft(draft) => RevealTarget::RequirementDraft {
                        draft,
                        key: draft.to_string(),
                    },
                    _ => {
                        let Some(run) = row.run else {
                            return;
                        };
                        RevealTarget::Coordinator {
                            owner: *owner,
                            run,
                            step: row.step,
                            key: row.display_key.clone(),
                        }
                    }
                };
                ctx.emit(Action::Overlay(OverlayAction::Close));
                ctx.emit(Action::Reveal(target));
                return;
            }
            WaitingSubject::Item { item, item_key, .. } => (*item, item_key),
        };
        ctx.emit(Action::Overlay(OverlayAction::Close));
        // MOD-112 M5 D12: a draft row opens the Backlog's form on the draft, not its step.
        let target = match row.reason {
            WaitingReason::Draft(draft) => RevealTarget::Draft {
                draft,
                item: Some(item),
                key: draft.to_string(),
            },
            // MOD-118 M4 D12: a requirement draft opens in the Workspaces tab, not the Backlog.
            WaitingReason::RequirementDraft(draft) => RevealTarget::RequirementDraft {
                draft,
                key: draft.to_string(),
            },
            WaitingReason::CloseOut => RevealTarget::CloseOut {
                item,
                key: item_key.clone(),
            },
            WaitingReason::StatusRequest(id) => RevealTarget::StatusRequest {
                id,
                item,
                key: item_key.clone(),
            },
            WaitingReason::Gate
            | WaitingReason::JudgeFailed
            | WaitingReason::Selection
            | WaitingReason::Unblock
            | WaitingReason::Landing
            | WaitingReason::Collect
            | WaitingReason::Interrupted
            | WaitingReason::Permission => RevealTarget::Step {
                item,
                key: item_key.clone(),
                run: row.run,
                step: row.step,
            },
        };
        ctx.emit(Action::Reveal(target));
    }

    /// The note lines under the list: the reading line before the first reply, and the offline
    /// or unreadable line when permissions are unknown. They stay in view while the rows scroll.
    fn notes(waiting: Option<&WaitingView>, theme: &Theme) -> Vec<Line<'static>> {
        let Some(view) = waiting else {
            return vec![Line::styled(format!("{NOTE_LEAD}{READING}"), theme.dim)];
        };
        if view.permissions_known {
            return Vec::new();
        }
        let why = if view.offline { OFFLINE } else { UNREADABLE };
        vec![Line::styled(format!("{NOTE_LEAD}{why}"), theme.dim)]
    }
}

/// What fills the box above its notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    /// No reply yet: only the reading note.
    Nothing,
    /// A reply with no row: the empty state (two lines).
    Empty,
    /// This many rows.
    Rows(usize),
}

impl Body {
    /// Which body `waiting` has.
    fn of(waiting: Option<&WaitingView>) -> Self {
        match waiting {
            None => Self::Nothing,
            Some(view) if view.rows.is_empty() => Self::Empty,
            Some(view) => Self::Rows(view.rows.len()),
        }
    }

    /// Its height in rows when nothing is cut.
    const fn height(self) -> usize {
        match self {
            Self::Nothing => 0,
            Self::Empty => 2,
            Self::Rows(n) => n,
        }
    }
}

/// The widths of a row's columns, in cells: each the widest value in the list.
struct Columns {
    /// The item key.
    key: usize,
    /// The step label, or [`NO_STEP`].
    step: usize,
    /// The reason's label.
    label: usize,
    /// The reason's text, as [`shown_text`] shows it.
    text: usize,
}

impl Columns {
    fn of(rows: &[WaitingRow], keys: &Keys) -> Self {
        let widest = |cell: &dyn Fn(&WaitingRow) -> usize| rows.iter().map(cell).max().unwrap_or(0);
        Self {
            key: widest(&|row| cell_width(&row.display_key)),
            step: widest(&|row| cell_width(step_text(row))),
            label: widest(&|row| cell_width(row.reason.label())),
            text: widest(&|row| cell_width(&shown_text(row, keys))),
        }
    }

    /// A whole row, text unclipped: the gutter, the lead, three padded columns, their gaps and the
    /// text.
    fn row_width(&self) -> usize {
        1 + cell_width(LEAD) + self.key + self.step + self.label + 3 * cell_width(GAP) + self.text
    }
}

/// The step column of `row`: its label, or the dash when it has no step.
fn step_text(row: &WaitingRow) -> &str {
    if row.step_label.is_empty() {
        NO_STEP
    } else {
        &row.step_label
    }
}

/// The text a row shows: its own, and (MOD-132 M3 P10) on a `collect` row the key that answers
/// it, ` - <key> collects it` through the Runs pane's browse stack, so a rebound key is the one
/// named, or ` - ` and where to bind one.
///
/// MOD-112 M5 D12: a `draft` row (an item's, or MOD-118 M4 D11's requirement's) names the list's
/// own open key, ` - <key>: accept or reject`, since `Enter` there opens the draft's form; nothing
/// when that key is unbound.
fn shown_text<'a>(row: &'a WaitingRow, keys: &Keys) -> Cow<'a, str> {
    if let WaitingReason::Draft(_)
    | WaitingReason::RequirementDraft(_)
    | WaitingReason::StatusRequest(_) = row.reason
    {
        return keys
            .label(views::WAITING_LIST, Act::WaitingOpen)
            .map_or(Cow::Borrowed(&row.text), |key| {
                Cow::Owned(format!("{} - {key}: accept or reject", row.text))
            });
    }
    if row.reason != WaitingReason::Collect {
        return Cow::Borrowed(&row.text);
    }
    let named = keys
        .label(views::RUNS_BROWSE, Act::RunsCollect)
        .map_or_else(
            || COLLECT_UNBOUND.to_owned(),
            |key| format!("{key} collects it"),
        );
    Cow::Owned(format!("{} - {named}", row.text))
}

/// One row: `{LEAD}{key}{GAP}{step}{GAP}{label}{GAP}{text}`, the first three padded to their
/// column. The text is whole ([`shown_text`]): the list cuts it at the box's edge with an
/// ellipsis.
fn item_row(row: &WaitingRow, columns: &Columns, keys: &Keys, theme: &Theme) -> Row<'static> {
    Row {
        line: Line::styled(
            format!(
                "{LEAD}{}{GAP}{}{GAP}{}{GAP}{}",
                cells::fit(&row.display_key, columns.key),
                cells::fit(step_text(row), columns.step),
                cells::fit(row.reason.label(), columns.label),
                shown_text(row, keys),
            ),
            theme.base,
        ),
        kind: RowKind::Item,
    }
}

impl Overlay for WaitingList {
    fn id(&self) -> OverlayId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Waiting on you"
    }

    fn is_modal(&self) -> bool {
        true
    }

    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::WAITING_LIST)
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        // Plan D6, blueprint E13: nothing on open; the shell's tick re-reads the list.
        Vec::new()
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let rows = ctx
            .top_bar
            .waiting
            .as_ref()
            .map_or(&[][..], |view| view.rows.as_slice());
        let len = rows.len();
        let chord = KeyChord::from_event(key);
        for act in ctx.keys().actions(views::WAITING_LIST, chord) {
            match act {
                Act::ListDown => {
                    let next = self.at(rows).map_or(0, |at| (at + 1).min(len - 1));
                    self.put(rows, next);
                    return Handled::Consumed;
                }
                Act::ListUp => {
                    let next = self.at(rows).map_or(0, |at| at.saturating_sub(1));
                    self.put(rows, next);
                    return Handled::Consumed;
                }
                Act::WaitingOpen => {
                    self.enter(rows, ctx);
                    return Handled::Consumed;
                }
                _ => continue, // `overlay.close` or `global.help`: the shell's
            }
        }
        // The shell's overlay step closes on `overlay.close`; the rest is swallowed by
        // `is_modal`, so a stray key never reaches the tab underneath.
        Handled::Pass
    }

    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {
        // The top bar already took the `Waiting` reply (`App::observe_reply`), whatever its
        // address; the list reads it from there.
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let waiting = ctx.top_bar.waiting.as_ref();
        let rows = waiting.map_or(&[][..], |view| view.rows.as_slice());
        let theme = ctx.theme;
        let columns = Columns::of(rows, ctx.keys());
        let body = Body::of(waiting);
        let notes = Self::notes(waiting, theme);
        let hint = ctx.keys().hint(views::WAITING_LIST, HINT);

        // The natural size: every row, every text whole, the hint whole on the border.
        let widest = [
            columns.row_width(),
            cell_width(EMPTY).max(cell_width(EMPTY_NEXT)),
            cell_width(&hint) + 1,
        ]
        .into_iter()
        .chain(notes.iter().map(Line::width))
        .max()
        .unwrap_or(0);
        let content = Modal::new(self.title())
            .size(ModalSize::Fit {
                content_w: u16::try_from(widest).unwrap_or(u16::MAX),
                content_h: u16::try_from(body.height() + notes.len()).unwrap_or(u16::MAX),
            })
            .hint(&hint)
            .render(frame, area, theme);

        // The notes keep the bottom rows; the body takes what is left above them.
        let note_rows = u16::try_from(notes.len()).unwrap_or(u16::MAX);
        let body_area = Rect {
            height: content.height.saturating_sub(note_rows),
            ..content
        };
        match body {
            Body::Nothing => {}
            Body::Empty => empty::render(frame, body_area, EMPTY, NextStep(EMPTY_NEXT), theme),
            Body::Rows(total) => {
                let at = self.at(rows).unwrap_or(0);
                let offset = list::scroll_into_view(at, 0, usize::from(body_area.height), total);
                let item_rows: Vec<Row<'static>> = rows
                    .iter()
                    .map(|row| item_row(row, &columns, ctx.keys(), theme))
                    .collect();
                list::render(
                    frame,
                    body_area,
                    &item_rows,
                    Some(at),
                    offset,
                    theme.accent,
                    theme,
                );
            }
        }
        let notes_area = Rect {
            y: body_area.bottom().min(content.bottom()),
            height: content.height - body_area.height,
            ..content
        };
        let notes: Vec<Line<'static>> = notes
            .into_iter()
            .map(|line| clip_line(line, notes_area.width))
            .collect();
        frame.render_widget(Paragraph::new(notes), notes_area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, Emit, OverlayAction, RevealTarget, TopBarState};
    use crate::keys::Keys;
    use crate::store_worker::Origin;
    use crate::ui::cells::cell_width;
    use chrono::DateTime;
    use crossterm::event::{KeyCode, KeyModifiers};
    use htui_core::fixtures::ids;
    use htui_core::model::{
        CoordinatorOwner, DraftId, DraftRef, ItemId, ProjectRef, RunId, StepId, WorkspaceId,
    };
    use htui_worker::WaitingReason;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// Everything a `Ctx` borrows; the list reads its rows from `top_bar.waiting`.
    struct Bench {
        scope: Scope,
        projects: Vec<ProjectRef>,
        top_bar: TopBarState,
        keys: Keys,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        fn over(waiting: Option<WaitingView>) -> Self {
            Self {
                scope: Scope {
                    workspace_id: WorkspaceId::default(),
                    project_ids: vec![ids::PROJECT_HTUI],
                },
                projects: Vec::new(),
                top_bar: TopBarState {
                    waiting,
                    ..TopBarState::default()
                },
                keys: Keys::compiled().clone(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &self.projects,
                &self.top_bar,
                &self.keys,
                &self.theme,
                Origin::Overlay(WaitingList::ID),
                &self.emit,
            )
        }

        fn code(&self, list: &mut WaitingList, code: KeyCode) -> Handled {
            list.on_key(KeyEvent::from(code), &mut self.ctx())
        }

        /// The list drawn over a blank 100×30 frame, one line per row.
        fn render(&self, list: &WaitingList) -> String {
            let mut term = Terminal::new(TestBackend::new(100, 30)).expect("a test backend");
            term.draw(|frame| list.render(frame, frame.area(), &self.ctx()))
                .expect("the overlay draws");
            let buffer = term.backend().buffer();
            let mut out = String::new();
            for y in 0..buffer.area.height {
                let mut line = String::new();
                let mut x = 0;
                while x < buffer.area.width {
                    let symbol = buffer[(x, y)].symbol();
                    line.push_str(symbol);
                    x += u16::try_from(cell_width(symbol).max(1)).unwrap_or(1);
                }
                out.push_str(line.trim_end());
                out.push('\n');
            }
            out
        }
    }

    /// The subject of an item row `key`, its sort parts read off the key (`FEAT-2`).
    fn subject(key: &str, item: ItemId) -> WaitingSubject {
        let (prefix, number) = key.rsplit_once('-').unwrap_or((key, "0"));
        WaitingSubject::Item {
            item,
            item_key: key.to_owned(),
            key_prefix: prefix.to_owned(),
            key_number: number.parse().unwrap_or_default(),
        }
    }

    fn gate(key: &str, item: ItemId) -> WaitingRow {
        WaitingRow {
            subject: subject(key, item),
            project: ids::PROJECT_HTUI,
            display_key: key.to_owned(),
            run: Some(RunId::new()),
            step: Some(StepId::new()),
            step_label: "prd 0.1".to_owned(),
            reason: WaitingReason::Gate,
            text: "gate".to_owned(),
            since: DateTime::UNIX_EPOCH,
        }
    }

    fn permission(key: &str, item: ItemId) -> WaitingRow {
        WaitingRow {
            reason: WaitingReason::Permission,
            text: "edit: src/lib.rs".to_owned(),
            ..gate(key, item)
        }
    }

    fn reopen(key: &str, item: ItemId) -> WaitingRow {
        WaitingRow {
            subject: subject(key, item),
            project: ids::PROJECT_HTUI,
            display_key: key.to_owned(),
            run: None,
            step: None,
            step_label: String::new(),
            reason: WaitingReason::Unblock,
            text: "blocked, no active run: u reopens it".to_owned(),
            since: DateTime::UNIX_EPOCH,
        }
    }

    fn view(rows: Vec<WaitingRow>) -> WaitingView {
        WaitingView {
            working: 0,
            rows,
            permissions_known: true,
            offline: false,
        }
    }

    /// The hint rendered with the compiled keys.
    fn hint() -> String {
        Keys::compiled().hint(views::WAITING_LIST, HINT)
    }

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    /// `emitted` is exactly `Close`, then the reveal of `row`'s step (the `ConceptsSearch` order).
    fn assert_closes_then_reveals(emitted: &[Action], row: &WaitingRow) {
        let expected = RevealTarget::Step {
            item: row.item().expect("an item row"),
            key: row.item_key().to_owned(),
            run: row.run,
            step: row.step,
        };
        match emitted {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(*target, expected);
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    #[test]
    fn the_cursor_clamps_when_rows_shrink() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            permission("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ];
        let mut bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        for _ in 0..5 {
            assert_eq!(bench.code(&mut list, KeyCode::Char('j')), Handled::Consumed);
        }
        assert_eq!(list.at(&rows), Some(2), "j stops at the last row");

        let shrunk = vec![rows[0].clone()];
        bench.top_bar.waiting = Some(view(shrunk.clone()));
        assert_eq!(
            list.at(&shrunk),
            Some(0),
            "the anchor is gone: the clamped index"
        );
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        assert_closes_then_reveals(&bench.emit.take(), &rows[0]);
        assert_eq!(bench.code(&mut list, KeyCode::Char('k')), Handled::Consumed);
        assert_eq!(list.cursor.get(), 0, "k writes the clamped cursor back");
    }

    /// MOD-69 review M2: the list is re-sorted on every tick, so the cursor follows its row, not
    /// its index: a park that sorts above it leaves the cursor on the row it was on.
    #[test]
    fn the_cursor_follows_its_row_when_a_park_sorts_above_it() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ];
        let mut bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        bench.code(&mut list, KeyCode::Char('j'));

        let resorted = vec![
            gate("ANA-1", ItemId::new()),
            rows[0].clone(),
            rows[1].clone(),
        ];
        bench.top_bar.waiting = Some(view(resorted.clone()));
        assert_eq!(list.at(&resorted), Some(2));
        let rendered = bench.render(&list);
        assert!(rendered.contains("\u{258c} FEAT-2 "), "{rendered}");
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &rows[1]);

        // `k` moves from the row the cursor is on, wherever it now sorts.
        bench.code(&mut list, KeyCode::Char('k'));
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &rows[0]);
    }

    /// MOD-69 review R1: the row highlighted on open is anchored by the first read, before any
    /// key, so a park that sorts above it leaves the highlight (and `Enter`) on the row shown.
    #[test]
    fn the_first_highlighted_row_is_anchored_before_any_key() {
        let rows = vec![reopen("FEAT-2", ids::HTUI_FEAT_2)];
        let mut bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        let opened = bench.render(&list);
        assert!(opened.contains("\u{258c} FEAT-2 "), "{opened}");

        bench.top_bar.waiting = Some(view(vec![gate("ANA-2", ids::HTUI_ANA_2), rows[0].clone()]));
        let rendered = bench.render(&list);
        assert!(rendered.contains("\u{258c} FEAT-2 "), "{rendered}");
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &rows[0]);
    }

    /// MOD-69 review R1: a re-found anchor writes its index back, so when its row then goes the
    /// fallback is the index it last sat at, not the one of the last key press.
    #[test]
    fn a_refound_anchor_writes_its_index_back() {
        let parked = gate("ANA-2", ids::HTUI_ANA_2);
        let blocked = reopen("FEAT-2", ids::HTUI_FEAT_2);
        let mut bench = Bench::over(Some(view(vec![parked.clone(), blocked.clone()])));
        let mut list = WaitingList::new();
        bench.render(&list);

        let above = [gate("ANA-1", ItemId::new()), gate("ANA-3", ItemId::new())];
        bench.top_bar.waiting = Some(view(vec![
            above[0].clone(),
            above[1].clone(),
            parked,
            blocked.clone(),
        ]));
        bench.render(&list);

        bench.top_bar.waiting = Some(view(vec![
            above[0].clone(),
            above[1].clone(),
            blocked.clone(),
        ]));
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &blocked);
    }

    /// Two permission requests of one step share an identity; the cursor still steps from one to
    /// the other, as the nearest match to its index wins.
    #[test]
    fn the_cursor_steps_between_rows_sharing_an_identity() {
        let first = permission("ANA-2", ids::HTUI_ANA_2);
        let second = WaitingRow {
            text: "bash: ls".to_owned(),
            ..first.clone()
        };
        let rows = vec![first, second.clone(), reopen("FEAT-2", ids::HTUI_FEAT_2)];
        let bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        bench.code(&mut list, KeyCode::Char('j'));
        assert_eq!(list.at(&rows), Some(1));
        bench.code(&mut list, KeyCode::Char('j'));
        assert_eq!(list.at(&rows), Some(2));
        bench.code(&mut list, KeyCode::Char('k'));
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &second);
    }

    #[test]
    fn enter_closes_then_reveals_the_rows_step() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ];
        let bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        bench.code(&mut list, KeyCode::Down);
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        assert_closes_then_reveals(&bench.emit.take(), &rows[1]);
        bench.code(&mut list, KeyCode::Up);
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &rows[0]);
        assert_eq!(bench.code(&mut list, KeyCode::Esc), Handled::Pass);
    }

    /// MOD-67 M3 (D6): the list moves and opens through `list.down`/`list.up`/`waiting.open`,
    /// and chord equality includes modifiers, so `ctrl-j`, `alt-k` and `ctrl-enter` are not
    /// theirs: they pass and the modal overlay swallows them.
    #[test]
    fn a_chord_with_a_modifier_neither_moves_nor_opens() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ];
        let bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        for (code, mods) in [
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
            (KeyCode::Char('k'), KeyModifiers::ALT),
            (KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            let handled = list.on_key(KeyEvent::new(code, mods), &mut bench.ctx());
            assert_eq!(handled, Handled::Pass, "{code:?} {mods:?}");
        }
        assert!(bench.emit.is_empty(), "nothing opened");
        assert_eq!(list.at(&rows), Some(0), "the cursor did not move");
    }

    #[test]
    fn enter_on_an_empty_list_emits_nothing() {
        for waiting in [None, Some(view(Vec::new()))] {
            let bench = Bench::over(waiting);
            let mut list = WaitingList::new();
            assert_eq!(bench.code(&mut list, KeyCode::Char('j')), Handled::Consumed);
            assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
            assert!(bench.emit.is_empty());
        }
        let bench = Bench::over(Some(view(Vec::new())));
        assert!(bench.render(&WaitingList::new()).contains(EMPTY));
    }

    #[test]
    fn a_row_reads_key_step_reason_and_text() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            permission("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ];
        let columns = Columns::of(&rows, Keys::compiled());
        let lines: Vec<Line<'static>> = rows
            .iter()
            .map(|row| item_row(row, &columns, Keys::compiled(), &Theme::default()).line)
            .collect();
        assert_eq!(
            texts(&lines),
            vec![
                " ANA-2   prd 0.1  gate        gate",
                " ANA-2   prd 0.1  permission  edit: src/lib.rs",
                " FEAT-2  \u{2014}        unblock     blocked, no active run: u reopens it",
            ]
        );
    }

    /// A run parked at its `collect` stage, waiting on the person.
    fn collect(key: &str, item: ItemId) -> WaitingRow {
        WaitingRow {
            step_label: "collect branch".to_owned(),
            reason: WaitingReason::Collect,
            text: "`web` needs your confirmation: .envrc".to_owned(),
            ..gate(key, item)
        }
    }

    /// MOD-132 M3 P10: a `collect` row names the collect key after its text, and the column
    /// widths count it, so the row is whole in the box. Snapshot.
    #[test]
    fn a_collect_row_names_the_collect_key() {
        let rows = vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            collect("FEAT-1", ids::HTUI_FEAT_1),
        ];
        let keys = Keys::compiled();
        let columns = Columns::of(&rows, keys);
        let lines: Vec<Line<'static>> = rows
            .iter()
            .map(|row| item_row(row, &columns, keys, &Theme::default()).line)
            .collect();
        let named = "`web` needs your confirmation: .envrc - b collects it";
        assert_eq!(
            texts(&lines),
            vec![
                " ANA-2   prd 0.1         gate     gate".to_owned(),
                format!(" FEAT-1  collect branch  collect  {named}"),
            ]
        );
        assert_eq!(columns.text, cell_width(named));
        let bench = Bench::over(Some(view(rows)));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains(named), "{rendered}");
        insta::assert_snapshot!("collect_row", rendered);
    }

    /// MOD-132 M3 P10: a rebound collect key is the one the row names; an unbound one says
    /// where to bind it.
    #[test]
    fn a_rebound_collect_key_is_the_one_named() {
        let mut bench = Bench::over(Some(view(vec![collect("FEAT-1", ids::HTUI_FEAT_1)])));
        bench.keys = crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = \"ctrl-b\"\n")
            .expect("loads");
        let rendered = bench.render(&WaitingList::new());
        assert!(
            rendered.contains(".envrc - Ctrl+b collects it"),
            "{rendered}"
        );
        // Unbound, the sentence is longer than the 100-column bench: the shown text is checked.
        let unbound =
            crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = []\n").expect("loads");
        let row = collect("FEAT-1", ids::HTUI_FEAT_1);
        assert_eq!(
            shown_text(&row, &unbound),
            "`web` needs your confirmation: .envrc - bind backlog.runs.collect in keys.toml to \
             collect it"
        );
        assert_eq!(
            shown_text(&gate("ANA-2", ids::HTUI_ANA_2), &unbound),
            "gate",
            "only a collect row names the key"
        );
    }

    #[test]
    fn the_hint_sits_on_the_bottom_border() {
        let bench = Bench::over(Some(view(vec![gate("ANA-2", ids::HTUI_ANA_2)])));
        let rendered = bench.render(&WaitingList::new());
        let border = rendered
            .lines()
            .find(|line| line.contains(&hint()))
            .unwrap_or_else(|| panic!("the hint is drawn: {rendered}"));
        assert!(
            border.contains('\u{2570}'),
            "on the bottom border: {border}"
        );
    }

    #[test]
    fn the_selected_row_is_marked_by_the_gutter_and_the_others_are_not() {
        let bench = Bench::over(Some(view(vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ])));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains("\u{258c} ANA-2 "), "{rendered}");
        assert!(rendered.contains("\u{2502}  FEAT-2 "), "{rendered}");
        assert_eq!(rendered.matches('\u{258c}').count(), 1, "{rendered}");
    }

    #[test]
    fn the_selected_row_is_still_marked_without_colour() {
        let mut bench = Bench::over(Some(view(vec![gate("ANA-2", ids::HTUI_ANA_2)])));
        bench.theme = Theme::monochrome();
        let mut term = Terminal::new(TestBackend::new(100, 30)).expect("a test backend");
        term.draw(|frame| WaitingList::new().render(frame, frame.area(), &bench.ctx()))
            .expect("the overlay draws");
        let buffer = term.backend().buffer();
        let marked = buffer
            .content()
            .iter()
            .filter(|cell| cell.symbol() == "\u{258c}")
            .count();
        assert_eq!(marked, 1, "the gutter is drawn in monochrome too");
        assert!(
            buffer
                .content()
                .iter()
                .all(|cell| cell.fg == ratatui::style::Color::Reset
                    && cell.bg == ratatui::style::Color::Reset),
            "no colour anywhere"
        );
    }

    #[test]
    fn the_empty_state_carries_a_next_step() {
        let bench = Bench::over(Some(view(Vec::new())));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains(EMPTY), "{rendered}");
        assert!(rendered.contains(EMPTY_NEXT), "{rendered}");
    }

    #[test]
    fn before_the_first_reply_it_says_reading() {
        let rendered = Bench::over(None).render(&WaitingList::new());
        assert!(rendered.contains(READING), "{rendered}");
        assert!(!rendered.contains(OFFLINE), "{rendered}");
        assert!(!rendered.contains(EMPTY), "{rendered}");
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_cursor_drawn() {
        let rows: Vec<WaitingRow> = (1..=40)
            .map(|n| reopen(&format!("FEAT-{n}"), ItemId::new()))
            .collect();
        let bench = Bench::over(Some(view(rows)));
        let mut list = WaitingList::new();
        for _ in 0..34 {
            bench.code(&mut list, KeyCode::Char('j'));
        }
        let rendered = bench.render(&list);
        assert!(rendered.contains("\u{258c} FEAT-35 "), "{rendered}");
        assert!(!rendered.contains("FEAT-1 "), "{rendered}");
        assert!(rendered.contains(&hint()), "{rendered}");
    }

    #[test]
    fn the_note_stays_in_view_while_a_long_list_scrolls() {
        let rows: Vec<WaitingRow> = (1..=40)
            .map(|n| reopen(&format!("FEAT-{n}"), ItemId::new()))
            .collect();
        let bench = Bench::over(Some(WaitingView {
            working: 0,
            rows,
            permissions_known: false,
            offline: true,
        }));
        let mut list = WaitingList::new();
        for _ in 0..39 {
            bench.code(&mut list, KeyCode::Char('j'));
        }
        let rendered = bench.render(&list);
        assert!(rendered.contains("\u{258c} FEAT-40 "), "{rendered}");
        assert!(rendered.contains(OFFLINE), "{rendered}");
    }

    /// MOD-147 M3 D6: a workspace's own item (its project is the scope row, which the asked scope
    /// never holds) opens in the Backlog like any other row: `Enter` closes the list and reveals
    /// it by id, since the Backlog lists the scope row's items from M3.
    #[test]
    fn enter_on_a_workspace_row_reveals_it() {
        let ws = WaitingRow {
            project: ids::PROJECT_SCOPE_PLATFORM,
            ..gate("WS-1", ItemId::new())
        };
        let member = gate("ANA-2", ids::HTUI_ANA_2);
        let bench = Bench::over(Some(view(vec![ws.clone(), member])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        assert_closes_then_reveals(&bench.emit.take(), &ws);
    }

    /// A draft `item_create` proposed from `key`'s plan step (MOD-112 M5 D11).
    fn draft(key: &str, item: ItemId, number: i64) -> WaitingRow {
        let draft = DraftRef {
            number,
            id: DraftId::new(),
        };
        WaitingRow {
            reason: WaitingReason::Draft(draft),
            text: format!("{draft} \u{b7} agy \u{b7} FEAT \u{b7} Parse the flag"),
            ..gate(key, item)
        }
    }

    /// MOD-112 M5 D12: `Enter` on a draft row closes the list and reveals the draft, keyed by
    /// its reference, for the Backlog's prefilled form.
    #[test]
    fn enter_on_a_draft_row_reveals_the_draft() {
        let row = draft("ANA-2", ids::HTUI_ANA_2, 7);
        let WaitingReason::Draft(proposed) = row.reason else {
            panic!("a draft row")
        };
        let bench = Bench::over(Some(view(vec![row.clone()])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::Draft {
                        draft: proposed,
                        item: Some(row.item().expect("an item row")),
                        key: "draft:7".to_owned(),
                    }
                );
                assert_eq!(target.key(), "draft:7");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// A requirement draft `requirement_propose` made from `key`'s plan step (MOD-118 M4 D11).
    fn requirement_draft(key: &str, item: ItemId, number: i64) -> WaitingRow {
        let draft = DraftRef {
            number,
            id: DraftId::new(),
        };
        WaitingRow {
            reason: WaitingReason::RequirementDraft(draft),
            text: format!("{draft} \u{b7} @platform \u{b7} amend W-PLT-1 \u{b7} Fix"),
            ..gate(key, item)
        }
    }

    /// MOD-118 M4 D12: `Enter` on a requirement draft row closes the list and reveals the
    /// requirement draft, keyed by its reference, for the Workspaces tab's review form.
    #[test]
    fn enter_on_a_requirement_draft_row_reveals_it() {
        let row = requirement_draft("ANA-2", ids::HTUI_ANA_2, 9);
        let WaitingReason::RequirementDraft(proposed) = row.reason else {
            panic!("a requirement draft row")
        };
        let bench = Bench::over(Some(view(vec![row])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::RequirementDraft {
                        draft: proposed,
                        key: "draft:9".to_owned(),
                    }
                );
                assert_eq!(target.key(), "draft:9");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// D11: a requirement draft row names the open key as an item draft row does.
    #[test]
    fn a_requirement_draft_row_names_the_open_key() {
        let row = requirement_draft("ANA-2", ids::HTUI_ANA_2, 9);
        assert_eq!(
            shown_text(&row, Keys::compiled()),
            "draft:9 \u{b7} @platform \u{b7} amend W-PLT-1 \u{b7} Fix - Enter: \
             accept or reject"
        );
        let unbound = crate::keys::load_str("version = 2\n[waiting]\nopen = []\n").expect("loads");
        assert_eq!(
            shown_text(&row, &unbound),
            "draft:9 \u{b7} @platform \u{b7} amend W-PLT-1 \u{b7} Fix",
            "an unbound open key is not named"
        );
    }

    /// D11: the list draws a requirement draft row beside an item draft row, both labelled
    /// `draft`.
    #[test]
    fn a_requirement_draft_row_is_drawn_beside_an_item_draft() {
        let bench = Bench::over(Some(view(vec![
            draft("ANA-2", ids::HTUI_ANA_2, 7),
            requirement_draft("ANA-2", ids::HTUI_ANA_2, 9),
        ])));
        insta::assert_snapshot!(
            "waiting_list_requirement_draft",
            bench.render(&WaitingList::new())
        );
    }

    /// D12: a permission row beside a draft still reveals its step.
    #[test]
    fn enter_on_a_permission_row_still_reveals_its_step() {
        let rows = vec![
            permission("ANA-2", ids::HTUI_ANA_2),
            draft("ANA-2", ids::HTUI_ANA_2, 1),
        ];
        let bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        assert_closes_then_reveals(&bench.emit.take(), &rows[0]);
    }

    /// D12: a draft row says what `Enter` does with it, through the list's own stack, and only
    /// a draft row says it.
    #[test]
    fn a_draft_row_names_the_open_key() {
        let row = draft("ANA-2", ids::HTUI_ANA_2, 7);
        assert_eq!(
            shown_text(&row, Keys::compiled()),
            "draft:7 \u{b7} agy \u{b7} FEAT \u{b7} Parse the flag - Enter: accept or reject"
        );
        let unbound = crate::keys::load_str("version = 2\n[waiting]\nopen = []\n").expect("loads");
        assert_eq!(
            shown_text(&row, &unbound),
            "draft:7 \u{b7} agy \u{b7} FEAT \u{b7} Parse the flag",
            "an unbound open key is not named"
        );
        let gate = gate("ANA-2", ids::HTUI_ANA_2);
        assert_eq!(shown_text(&gate, Keys::compiled()), "gate");
    }

    /// MOD-154 D8: a `status request` row closes the list and reveals the status request for
    /// the Backlog's review modal.
    #[test]
    fn enter_on_a_status_request_row_reveals_the_status_request() {
        use htui_core::model::StatusRequestId;
        let id = StatusRequestId::new();
        let row = WaitingRow {
            reason: WaitingReason::StatusRequest(id),
            text: "request blocked: need design input".to_owned(),
            ..gate("ANA-2", ids::HTUI_ANA_2)
        };
        let bench = Bench::over(Some(view(vec![row.clone()])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::StatusRequest {
                        id,
                        item: row.item().expect("an item row"),
                        key: "ANA-2".to_owned(),
                    }
                );
                assert_eq!(target.key(), "ANA-2");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// MOD-154 D8: a `status request` row appends ` - {key}: accept or reject` using the waiting
    /// list's open key, and omits it when unbound.
    #[test]
    fn a_status_request_row_names_the_open_key() {
        use htui_core::model::StatusRequestId;
        let row = WaitingRow {
            reason: WaitingReason::StatusRequest(StatusRequestId::new()),
            text: "request blocked: need design input".to_owned(),
            ..gate("ANA-2", ids::HTUI_ANA_2)
        };
        assert_eq!(
            shown_text(&row, Keys::compiled()),
            "request blocked: need design input - Enter: accept or reject"
        );
        let unbound = crate::keys::load_str("version = 2\n[waiting]\nopen = []\n").expect("loads");
        assert_eq!(
            shown_text(&row, &unbound),
            "request blocked: need design input",
            "an unbound open key is not named"
        );
    }

    /// MOD-135 M2 D7: a `close-out` row has no step to reveal; `Enter` closes the list and opens
    /// the item's close-out checklist instead.
    #[test]
    fn enter_on_a_close_out_row_reveals_its_close_out() {
        let close_out = WaitingRow {
            run: None,
            step: None,
            step_label: String::new(),
            reason: WaitingReason::CloseOut,
            // `htui_worker`'s private `CLOSE_OUT_TEXT`, the text a close-out row carries.
            text: "finished: close it out".to_owned(),
            ..gate("ANA-1", ids::HTUI_ANA_1)
        };
        let rows = vec![close_out, gate("ANA-2", ids::HTUI_ANA_2)];
        let bench = Bench::over(Some(view(rows.clone())));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => assert_eq!(
                *target,
                RevealTarget::CloseOut {
                    item: ids::HTUI_ANA_1,
                    key: "ANA-1".to_owned(),
                }
            ),
            other => panic!("expected Close then Reveal: {other:?}"),
        }
        // Every other reason still reveals its step.
        bench.code(&mut list, KeyCode::Down);
        bench.code(&mut list, KeyCode::Enter);
        assert_closes_then_reveals(&bench.emit.take(), &rows[1]);
    }

    /// A coordinator turn's permission row (MOD-136 S9): no item, keyed `htui coordinator`.
    fn coordinator() -> WaitingRow {
        WaitingRow {
            subject: WaitingSubject::Coordinator(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
            project: ids::PROJECT_HTUI,
            display_key: "htui coordinator".to_owned(),
            run: Some(RunId::new()),
            step: Some(StepId::new()),
            step_label: "coordinator 0.1".to_owned(),
            reason: WaitingReason::Permission,
            text: "edit: src/lib.rs".to_owned(),
            since: DateTime::UNIX_EPOCH,
        }
    }

    /// MOD-136 S9: a coordinator row's key column is its display key, `<slug> coordinator`,
    /// widened to the longest like any other. Snapshot.
    #[test]
    fn a_coordinator_row_draws_its_display_key() {
        let bench = Bench::over(Some(view(vec![
            coordinator(),
            gate("ANA-2", ids::HTUI_ANA_2),
            reopen("FEAT-2", ids::HTUI_FEAT_2),
        ])));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains("htui coordinator"), "{rendered}");
        insta::assert_snapshot!("coordinator_row", rendered);
    }

    /// MOD-136 S9: `Enter` on a coordinator row closes the list, then reveals the turn on the
    /// Chat tab: its owner, run and step, keyed by the display key.
    #[test]
    fn enter_on_a_coordinator_row_closes_then_reveals_the_coordinator() {
        let row = coordinator();
        let bench = Bench::over(Some(view(vec![
            row.clone(),
            gate("ANA-2", ids::HTUI_ANA_2),
        ])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::Coordinator {
                        owner: CoordinatorOwner::Project(ids::PROJECT_HTUI),
                        run: row.run.expect("a run"),
                        step: row.step,
                        key: "htui coordinator".to_owned(),
                    }
                );
                assert_eq!(target.key(), "htui coordinator");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// A coordinator turn's draft row (MOD-136 M2 S6): no item, keyed `htui coordinator`, its
    /// reason `reason` over `draft`.
    fn coordinator_draft(
        draft: DraftRef,
        reason: fn(DraftRef) -> WaitingReason,
        text: &str,
    ) -> WaitingRow {
        WaitingRow {
            reason: reason(draft),
            text: text.to_owned(),
            ..coordinator()
        }
    }

    /// MOD-136 M2 S6: `Enter` on a coordinator turn's item draft closes the list and reveals the
    /// draft with no proposing item, keyed by its reference: the Backlog opens its form as for
    /// any draft, and a coordinator permission row beside it still reveals the turn.
    #[test]
    fn enter_on_a_coordinator_draft_row_reveals_the_draft_with_no_item() {
        let proposed = DraftRef {
            number: 7,
            id: DraftId::new(),
        };
        let row = coordinator_draft(
            proposed,
            WaitingReason::Draft,
            "draft:7 \u{b7} htui \u{b7} FEAT \u{b7} Title",
        );
        let bench = Bench::over(Some(view(vec![row.clone(), coordinator()])));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains("htui coordinator"), "{rendered}");
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::Draft {
                        draft: proposed,
                        item: None,
                        key: "draft:7".to_owned(),
                    }
                );
                assert_eq!(target.key(), "draft:7");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// MOD-136 M2 S6: `Enter` on a coordinator turn's requirement draft reveals it as any
    /// requirement draft is: the Workspaces tab's review form.
    #[test]
    fn enter_on_a_coordinator_requirement_draft_row_reveals_the_requirement_draft() {
        let proposed = DraftRef {
            number: 9,
            id: DraftId::new(),
        };
        let row = coordinator_draft(
            proposed,
            WaitingReason::RequirementDraft,
            "draft:9 \u{b7} @platform \u{b7} new in ENT \u{b7} Fix",
        );
        let bench = Bench::over(Some(view(vec![row])));
        let mut list = WaitingList::new();
        assert_eq!(bench.code(&mut list, KeyCode::Enter), Handled::Consumed);
        match bench.emit.take().as_slice() {
            [
                Action::Overlay(OverlayAction::Close),
                Action::Reveal(target),
            ] => {
                assert_eq!(
                    *target,
                    RevealTarget::RequirementDraft {
                        draft: proposed,
                        key: "draft:9".to_owned(),
                    }
                );
                assert_eq!(target.key(), "draft:9");
            }
            other => panic!("expected Close then Reveal: {other:?}"),
        }
    }

    /// MOD-136 S9: the anchor keeps a coordinator row (no item) across a re-sort, as it keeps an
    /// item's, and a second key still reaches the rows around it.
    #[test]
    fn the_cursor_keeps_a_coordinator_row_across_a_re_sort() {
        let row = coordinator();
        let mut bench = Bench::over(Some(view(vec![
            gate("ANA-2", ids::HTUI_ANA_2),
            row.clone(),
        ])));
        let mut list = WaitingList::new();
        bench.code(&mut list, KeyCode::Char('j'));

        let resorted = vec![
            gate("ANA-1", ItemId::new()),
            gate("ANA-2", ids::HTUI_ANA_2),
            row.clone(),
        ];
        bench.top_bar.waiting = Some(view(resorted.clone()));
        assert_eq!(list.at(&resorted), Some(2), "the anchor re-found the row");
        let rendered = bench.render(&list);
        assert!(
            rendered.contains("\u{258c} htui coordinator "),
            "{rendered}"
        );
        bench.code(&mut list, KeyCode::Enter);
        match bench.emit.take().as_slice() {
            [_, Action::Reveal(RevealTarget::Coordinator { run, .. })] => {
                assert_eq!(Some(*run), row.run);
            }
            other => panic!("expected the coordinator reveal: {other:?}"),
        }
    }

    /// MOD-147 D11: the key column draws each row's display key, widened to the longest.
    #[test]
    fn the_key_column_draws_the_display_key() {
        let ws = WaitingRow {
            project: ids::PROJECT_SCOPE_PLATFORM,
            ..gate("WS-1", ItemId::new())
        };
        let shared = WaitingRow {
            display_key: "htui:FEAT-2".to_owned(),
            ..reopen("FEAT-2", ids::HTUI_FEAT_2)
        };
        let bench = Bench::over(Some(view(vec![ws, gate("ANA-2", ids::HTUI_ANA_2), shared])));
        insta::assert_snapshot!("display_key", bench.render(&WaitingList::new()));
    }

    #[test]
    fn offline_it_says_permissions_are_unavailable() {
        let bench = Bench::over(Some(WaitingView {
            working: 1,
            rows: vec![
                gate("ANA-2", ids::HTUI_ANA_2),
                reopen("FEAT-2", ids::HTUI_FEAT_2),
            ],
            permissions_known: false,
            offline: true,
        }));
        insta::assert_snapshot!("offline", bench.render(&WaitingList::new()));
    }

    /// MOD-69 review R1 (L3 with L4): online, a failed permission read leaves the permissions
    /// unknown, but the rows can still be answered, so the line claims neither offline nor
    /// read-only.
    #[test]
    fn online_a_failed_permission_read_does_not_claim_offline() {
        let bench = Bench::over(Some(WaitingView {
            working: 1,
            rows: vec![gate("ANA-2", ids::HTUI_ANA_2)],
            permissions_known: false,
            offline: false,
        }));
        let rendered = bench.render(&WaitingList::new());
        assert!(rendered.contains(UNREADABLE), "{rendered}");
        assert!(!rendered.contains("offline"), "{rendered}");
        assert!(!rendered.contains("read-only"), "{rendered}");
    }
}
