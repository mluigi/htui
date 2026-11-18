//! The detail pane: the [`DetailTab`] contract and the registry that holds the seven sub-tabs.
//! The scroll state they share is the kit's ([`Scroll`](crate::ui::kit::scroll::Scroll), MOD-115
//! M4 T0).
//!
//! Sub-tabs are a registry for the same reason tabs are (plan D5): MOD-4's approve/reject and
//! MOD-2's "promote to chat" are `DetailTab::on_key` bodies inside their own file plus one
//! `register` line, never a `match` arm in the Backlog tab. In MOD-1 every sub-tab is read-only
//! and answers to nothing but scrolling (plan D11). MOD-39 plan P12 adds the seventh, [`ReqsTab`],
//! and shortens "Documents" to "Docs" so the strip keeps its 40 columns.
//!
//! MOD-13 milestone 5: Notes and Docs write, each through a [`compose`] area of its own (D6), and
//! an `$EDITOR` outcome comes back to the active sub-tab (D7).
//!
//! MOD-115 M4 E4: the pane is a kit pane titled `KEY · title`, the sub-tabs its chips (MOD-81: no
//! strip row clipping `Notes Prompt Reqs`); a sub-tab draws into the whole inner rect.

pub mod body;
pub mod compose;
pub mod documents;
pub mod graph;
pub mod notes;
pub mod prompt;
pub mod requirements;
pub mod runs;

use std::cell::Cell;

use htui_core::model::{ItemId, ItemSummary, RunId, RunLanding, StepId};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::{Ctx, Handled};
use crate::editor::ExternalEditOutcome;
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::StoreReply;
use crate::ui::Theme;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::kit::scroll::Step;
use crate::ui::shell::{HiddenBy, PaneId};
use crate::ui::tabs::backlog::Chrome;
use crossterm::event::{KeyEvent, MouseEvent};

pub use body::BodyTab;
pub use documents::DocumentsTab;
pub use graph::GraphTab;
pub use notes::NotesTab;
pub use prompt::PromptTab;
pub use requirements::ReqsTab;
pub use runs::RunsTab;

/// Stable identity of a detail sub-tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DetailId(pub &'static str);

impl core::fmt::Display for DetailId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0)
    }
}

/// One view of the selected item.
///
/// A sub-tab holds no store handle either (`R-NF-3`): the Backlog tab issues the seven reads when
/// the selection changes and hands every reply to every sub-tab, which keeps each one to "here is
/// my variant, here is how it draws". MOD-2 milestone 9's [`PromptTab`] is the worked example of
/// how far that goes: its reply is assembled by a task the store worker spawned, and the sub-tab
/// still only knows how to draw it.
pub trait DetailTab {
    /// Stable identity.
    fn id(&self) -> DetailId;
    /// Label in the sub-tab strip.
    fn title(&self) -> &str;
    /// The selected item changed: drop the cached rows, they belong to the previous item.
    ///
    /// The mirror of [`Tab::on_scope_change`](crate::ui::tabs::Tab::on_scope_change), one level
    /// down.
    fn on_item_change(&mut self, item: Option<ItemId>);
    /// A key the Backlog tab did not use for navigation, or every key while
    /// [`captures_input`](DetailTab::captures_input) says so.
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled;
    /// A bracketed paste, offered only while [`captures_input`](DetailTab::captures_input) is true
    /// (MOD-22 review M-1): a typed field takes it; a modal answer is not a field, and the
    /// default `Pass` drops it so its letters answer nothing.
    fn on_paste(&mut self, _text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    /// Whether this sub-tab is taking typed text or a modal answer right now, so the Backlog tab
    /// must hand it every key before its own navigation (MOD-4 plan OQ-7). Derived from a mode,
    /// never a flag.
    ///
    /// A capturing sub-tab returns `Pass` for what its modal stack admits (a `CONTROL` or `ALT`
    /// chord, a function key such as `F1`; MOD-67 M5), so `ctrl-c` still quits and `F1` opens
    /// help, and `Consumed` for everything else: `q`, a digit and `Tab` cannot leave a typed field.
    fn captures_input(&self) -> bool {
        false
    }
    /// A reply addressed to the Backlog tab. Sub-tabs that do not care ignore it.
    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>);
    /// Draws into the detail pane's inner rect (the chips are on its border, MOD-115 M4 E4).
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>);
    /// How the detail pane and the list beside it are drawn this frame, told just before
    /// [`render`](DetailTab::render) (MOD-115 M4 RV2-L1; RV, repair 2): the pane's focus, which a
    /// part drawn as the pane (a compose area's rule) takes, so it never looks focused while its
    /// pane does not (C4); and the [`ListCue`] the no-item and failed-read steps read. A sub-tab
    /// keeps it in a [`Told`]; the default ignores it.
    fn framing(&self, _framing: Framing) {}
    /// Whether this sub-tab shows a run that is still active (MOD-41 plan D16): what the Backlog
    /// tab's `Runs` poll asks before it re-reads. Only [`RunsTab`] shows runs.
    fn has_active_run(&self) -> bool {
        false
    }
    /// MOD-13 milestone 5 D7: an `$EDITOR` outcome the Backlog had no item form for. Only the
    /// sub-tab that emitted `Action::EditExternally` acts on it; the default drops it.
    fn on_external_edit(&mut self, _outcome: ExternalEditOutcome, _ctx: &mut Ctx<'_>) {}
    /// Whether this sub-tab wants the terminal's mouse right now (MOD-71 D1): what the Backlog
    /// tab's [`Tab::wants_mouse`](crate::ui::tabs::Tab::wants_mouse) asks of the active sub-tab.
    /// Only [`RunsTab`] answers yes, in its flow view while browsing.
    fn wants_mouse(&self) -> bool {
        false
    }
    /// A mouse event, offered only while [`wants_mouse`](DetailTab::wants_mouse) is true (MOD-71
    /// D4). The default `Pass` drops it.
    fn on_mouse(&mut self, _mouse: MouseEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    /// MOD-115 M2 §7: a list motion while the detail is focused. A pane that reads as text
    /// (Body, Notes, Prompt) scrolls; one with a row cursor (Runs, Graph, Docs, Reqs) moves it,
    /// as its own `J`/`K` do. The default `Pass` takes no step, and the Backlog still keeps its
    /// list cursor where it is: only motion follows the focus.
    fn step(&mut self, _step: Step, _ctx: &Ctx<'_>) -> Handled {
        Handled::Pass
    }
    /// Mouse capture went off above the pane (MOD-74 D3): the Backlog tab hands every sub-tab the
    /// loss, active or not. Only [`RunsTab`] holds a gesture; the default does nothing.
    ///
    /// That loss is the on-to-off capture edge, and it means "the gesture holder lost the
    /// pointer" only while [`RunsTab`] is the sole view that wants the mouse: a second capturing
    /// view must also handle a switch between two capturing views (e.g. by tracking the capture
    /// holder), or the review-L3 stale anchor returns.
    fn on_mouse_lost(&mut self) {}

    /// MOD-69 plan D8 (blueprint A-5): a reveal asks for this run and step under the cursor. Only
    /// [`RunsTab`] answers; the default ignores it. Called after the item change, so it survives
    /// `on_item_change`'s reset.
    fn focus(&mut self, _run: Option<RunId>, _step: Option<StepId>, _ctx: &Ctx<'_>) {}

    /// MOD-135 M2 D7: a `close-out` waiting row asks the pane to open its close-out; only
    /// [`RunsTab`] answers. Called after the item change, as [`focus`](DetailTab::focus) is.
    fn close_out(&mut self, _ctx: &Ctx<'_>) {}

    /// The stack of this sub-tab's current mode (MOD-67 M5 D4): what the Backlog tab resolves
    /// keys through and what the status line and `?` box show while it is the active pane. The
    /// default is Body's browse stack, [`views::BACKLOG_BODY`]: the pane's own verbs none, the
    /// Backlog's and the list's all. A pane with modes or verbs of its own returns its mode's
    /// stack.
    fn key_stack(&self) -> Stack<'static> {
        views::BACKLOG_BODY
    }
    /// The keys of this pane's current mode for the Backlog's part of the shell's hint row
    /// (MOD-67 M6 T2), through [`key_stack`](DetailTab::key_stack). Defaulted to `None` (Body and
    /// Prompt, which have no key line of their own).
    fn key_hint(&self, _keys: &Keys, _theme: &Theme) -> Option<Line<'static>> {
        None
    }
}

/// The sub-tabs of the detail pane, in registration order, plus which one is active.
#[derive(Default)]
pub struct DetailRegistry {
    /// The registered sub-tabs, in strip order.
    tabs: Vec<Box<dyn DetailTab>>,
    /// Index of the active one.
    active: usize,
}

impl core::fmt::Debug for DetailRegistry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DetailRegistry")
            .field(
                "tabs",
                &self.tabs.iter().map(|tab| tab.id()).collect::<Vec<_>>(),
            )
            .field("active", &self.active)
            .finish()
    }
}

impl DetailRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a sub-tab. Registration order is strip order and cycling order.
    pub fn register(&mut self, tab: Box<dyn DetailTab>) {
        self.tabs.push(tab);
    }

    /// Whether nothing is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// How many sub-tabs are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// The active sub-tab, or `None` while the registry is empty.
    #[must_use]
    pub fn active(&self) -> Option<&dyn DetailTab> {
        self.tabs.get(self.active).map(AsRef::as_ref)
    }

    /// Index of the active sub-tab in strip order: the active chip (MOD-115 M4 E4).
    #[must_use]
    pub const fn active_index(&self) -> usize {
        self.active
    }

    /// Id of the active sub-tab, or `None` while the registry is empty.
    #[must_use]
    pub fn active_id(&self) -> Option<DetailId> {
        self.active().map(DetailTab::id)
    }

    /// The active sub-tab's stack, or [`views::BACKLOG_BODY`] while the registry is empty.
    #[must_use]
    pub fn key_stack(&self) -> Stack<'static> {
        self.active()
            .map_or(views::BACKLOG_BODY, DetailTab::key_stack)
    }

    /// The active sub-tab's [`DetailTab::key_hint`], `None` while the registry is empty.
    #[must_use]
    pub fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        self.active().and_then(|tab| tab.key_hint(keys, theme))
    }

    /// Activates the sub-tab at `idx`. `false` (and no change) when the index is out of range.
    pub fn select(&mut self, idx: usize) -> bool {
        if idx < self.tabs.len() {
            self.active = idx;
            true
        } else {
            false
        }
    }

    /// Activates the sub-tab registered under `id` (MOD-14 D8: `m` opens the Graph). `false` (and no
    /// change) when nothing is registered under it.
    pub fn select_id(&mut self, id: DetailId) -> bool {
        match self.tabs.iter().position(|tab| tab.id() == id) {
            Some(idx) => self.select(idx),
            None => false,
        }
    }

    /// Hands a reveal's run and step to the sub-tab registered under `id` (MOD-69 plan D8);
    /// nothing when nothing is registered under it. No answer: the one caller has no use for it.
    pub fn focus(&mut self, id: DetailId, run: Option<RunId>, step: Option<StepId>, ctx: &Ctx<'_>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id() == id) {
            tab.focus(run, step, ctx);
        }
    }

    /// Asks the sub-tab registered under `id` to open its close-out (MOD-135 M2 D7); nothing when
    /// nothing is registered under it.
    pub fn close_out(&mut self, id: DetailId, ctx: &Ctx<'_>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id() == id) {
            tab.close_out(ctx);
        }
    }

    /// Activates the next sub-tab, wrapping (`l`, `]`, `Right`).
    pub fn cycle_next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    /// Activates the previous sub-tab, wrapping (`h`, `[`, `Left`).
    pub fn cycle_prev(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Every sub-tab's id and title, in strip order.
    #[must_use]
    pub fn titles(&self) -> Vec<(DetailId, &str)> {
        self.tabs
            .iter()
            .map(|tab| (tab.id(), tab.title()))
            .collect()
    }

    /// Tells every sub-tab the selection changed.
    pub fn on_item_change(&mut self, item: Option<ItemId>) {
        for tab in &mut self.tabs {
            tab.on_item_change(item);
        }
    }

    /// Hands a reply to every sub-tab: the seven reads are issued together, so a sub-tab is
    /// populated before it is ever looked at.
    ///
    /// MOD-13 milestone 5 E4: a compose read's answer (`NoteForm`, `DocumentForm`) opens an area,
    /// so it goes to the active sub-tab alone. If the strip moved while the read was in flight, no
    /// area opens on a hidden pane that `captures_input` would not see and the item form could
    /// open over.
    pub fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        if matches!(
            reply,
            StoreReply::NoteForm { .. } | StoreReply::DocumentForm(_)
        ) {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.on_reply(reply, ctx);
            }
            return;
        }
        for tab in &mut self.tabs {
            tab.on_reply(reply, ctx);
        }
    }

    /// Whether any sub-tab shows a run that is still active (MOD-41 plan D16), whichever is the
    /// one on screen: the poll keeps a hidden Runs pane current too.
    #[must_use]
    pub fn has_active_run(&self) -> bool {
        self.tabs.iter().any(|tab| tab.has_active_run())
    }

    /// Whether the active sub-tab is taking every key (MOD-4 plan OQ-7, blueprint D201).
    #[must_use]
    pub fn captures_input(&self) -> bool {
        self.active().is_some_and(DetailTab::captures_input)
    }

    /// Offers a bracketed paste to the active sub-tab while it captures input (MOD-22 review M-1).
    pub fn on_paste(&mut self, text: &str, ctx: &mut Ctx<'_>) -> Handled {
        match self.tabs.get_mut(self.active) {
            Some(tab) if tab.captures_input() => tab.on_paste(text, ctx),
            _ => Handled::Pass,
        }
    }

    /// Whether the active sub-tab wants the mouse (MOD-71 D1). The active one only, unlike
    /// [`has_active_run`](Self::has_active_run): a hidden pane is not on screen to be clicked.
    #[must_use]
    pub fn wants_mouse(&self) -> bool {
        self.active().is_some_and(DetailTab::wants_mouse)
    }

    /// Offers a mouse event to the active sub-tab while it wants one (MOD-71 D4), as
    /// [`on_paste`](Self::on_paste) offers a paste.
    pub fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        match self.tabs.get_mut(self.active) {
            Some(tab) if tab.wants_mouse() => tab.on_mouse(mouse, ctx),
            _ => Handled::Pass,
        }
    }

    /// MOD-74 D3: a lost capture, to **every** sub-tab, as [`on_item_change`](Self::on_item_change)
    /// goes (B-4): a sub-tab switch is itself a loss, so the pane holding the gesture is no longer
    /// the active one. No `wants_mouse` gate: the pane told no longer wants it.
    ///
    /// The loss is the shell's on-to-off capture edge, which equals "the gesture holder lost the
    /// pointer" only because [`RunsTab`] is the sole view that wants the mouse. A second
    /// capturing sub-tab must also handle a switch between two capturing views (e.g. by tracking
    /// the capture holder), or the review-L3 stale anchor returns.
    pub fn on_mouse_lost(&mut self) {
        for tab in &mut self.tabs {
            tab.on_mouse_lost();
        }
    }

    /// Hands a list motion to the active sub-tab while the detail is focused (MOD-115 M2 §7);
    /// `Pass` while the registry is empty or the sub-tab takes no step.
    pub fn step(&mut self, step: Step, ctx: &Ctx<'_>) -> Handled {
        match self.tabs.get_mut(self.active) {
            Some(tab) => tab.step(step, ctx),
            None => Handled::Pass,
        }
    }

    /// Offers a key to the active sub-tab.
    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        match self.tabs.get_mut(self.active) {
            Some(tab) => tab.on_key(key, ctx),
            None => Handled::Pass,
        }
    }

    /// D7: hands an `$EDITOR` outcome to the active sub-tab, the only one that could have asked
    /// (a capturing sub-tab keeps every key, so the strip cannot move while its area is open).
    pub fn on_external_edit(&mut self, outcome: ExternalEditOutcome, ctx: &mut Ctx<'_>) {
        match self.tabs.get_mut(self.active) {
            Some(tab) => tab.on_external_edit(outcome, ctx),
            None => tracing::debug!("no detail sub-tab to take the $EDITOR outcome"),
        }
    }
}

/// What the list beside the detail is doing this frame (MOD-115 M4 RV, repair 2): the list's
/// motion chooses an item only while the list takes it and draws an item to choose, so the
/// detail's no-item and failed-read steps (`no_item`, `unavailable`) read this beside
/// where the list is and which pane holds the focus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListCue {
    /// The filter form, at the foot of the list pane, holds the keyboard (C4): `j`/`k` move its
    /// rows.
    pub filter_open: bool,
    /// The list draws no item row (an empty scope, a filter nothing matches, every group
    /// folded): its motion has nothing to choose.
    pub no_items: bool,
}

/// How the detail pane and the list beside it are drawn this frame ([`DetailTab::framing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Framing {
    /// The detail pane's focus.
    pub focus: Focus,
    /// The list's [`ListCue`].
    pub list: ListCue,
    /// MOD-133 M2 E2: the [`RunLanding`] of the selected item's latest graph run, from the list's
    /// summary ([`ItemSummary::latest_run_landing`]): what the Body pane reads the `landing` and
    /// `landing refused` states from, with no store read of its own.
    pub landing: Option<RunLanding>,
}

/// The last [`Framing`] a sub-tab was told; nothing on a bench that renders a sub-tab alone.
#[derive(Debug, Default)]
pub struct Told(Cell<Option<Framing>>);

impl Told {
    /// Nothing told yet.
    #[must_use]
    pub const fn new() -> Self {
        Self(Cell::new(None))
    }

    /// Keeps this frame's framing.
    pub fn set(&self, framing: Framing) {
        self.0.set(Some(framing));
    }

    /// The detail pane's focus, `None` until told.
    #[must_use]
    pub fn focus(&self) -> Option<Focus> {
        self.0.get().map(|framing| framing.focus)
    }

    /// The list's cue; the default (the list takes its keys and has items) until told.
    #[must_use]
    pub fn list(&self) -> ListCue {
        self.0.get().map(|framing| framing.list).unwrap_or_default()
    }

    /// The landing of the selected item's latest graph run, `None` until told (MOD-133 M2 E2).
    #[must_use]
    pub fn landing(&self) -> Option<RunLanding> {
        self.0.get().and_then(|framing| framing.landing)
    }
}

/// The sub-tabs' chips, in registration order (`BacklogTab::new`): what a sub-tab measures the
/// detail pane's top border against (MOD-115 M4 RV2-L7, `kit::pane::Pane::title_fits`).
pub(super) const CHIPS: [&str; 7] = ["Body", "Runs", "Graph", "Docs", "Notes", "Prompt", "Reqs"];

/// The detail pane's title (MOD-115 M4 E4, MOD-82): `KEY · title` of the selected item, or
/// `Detail` while a project header is selected.
#[must_use]
pub fn title(item: Option<&ItemSummary>) -> String {
    item.map_or_else(
        || "Detail".to_owned(),
        |item| format!("{} \u{b7} {}", item.key, item.title),
    )
}

/// Draws the detail pane as a kit pane (MOD-115 M4 E4): titled [`title`], kept first (C5, Q1),
/// the sub-tabs as chips on its top border windowed around the active one with `‹`/`›`, and the
/// active sub-tab in the whole inner rect, told the pane's focus and the list's `cue` first
/// ([`DetailTab::framing`]). The content is drawn before the frame, which touches border cells
/// only (M3 C3).
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    registry: &DetailRegistry,
    item: Option<&ItemSummary>,
    chrome: Chrome<'_>,
    cue: ListCue,
    ctx: &Ctx<'_>,
) {
    let inner = Pane::inner(area);
    match registry.active() {
        Some(tab) => {
            tab.framing(Framing {
                focus: chrome.focus,
                list: cue,
                landing: item.and_then(|summary| summary.latest_run_landing),
            });
            tab.render(frame, inner, ctx);
        }
        None => message(frame, inner, "No detail sub-tab is registered.", ctx.theme),
    }
    let title = title(item);
    let titles: Vec<&str> = registry
        .titles()
        .into_iter()
        .map(|(_, title)| title)
        .collect();
    chrome
        .frame(
            Pane::new(&title)
                .title_first()
                .sub_tabs(&titles, registry.active_index()),
        )
        .render(frame, area, ctx.theme);
}

/// The one line a sub-tab renders while a read is in flight (plan D11): `Loading links…`. An
/// empty pane or a failed read is not one: it is `empty_state` or `unavailable`, with a next
/// step (MOD-115 M4 RV2-M1).
pub fn message(frame: &mut Frame<'_>, area: Rect, text: &str, theme: &Theme) {
    frame.render_widget(
        Paragraph::new(Line::styled(text.to_owned(), theme.dim)).wrap(Wrap { trim: true }),
        area,
    );
}

/// No item under the list's cursor (a project header): what every sub-tab says then.
const NO_ITEM: &str = "No item selected.";

/// [`NO_ITEM`]'s next step while the list holds the focus: its motion, through the pane's stack.
const CHOOSE: HintSpec = &[Hint::Pair(Act::ListDown, Act::ListUp, "chooses one")];

/// [`NO_ITEM`]'s next step while the list's motion is unbound, for a pane with no sentence of its
/// own.
const CHOOSE_UNBOUND: &str = "a chosen item shows here";

/// A failed read's next step while the list holds the focus: its motion away and back issues the
/// item's reads again.
const RETRY: HintSpec = &[Hint::Pair(
    Act::ListDown,
    Act::ListUp,
    "away and back retries",
)];

/// [`CHOOSE`] or [`RETRY`] while the detail holds the focus beside the list (MOD-115 M4 RV,
/// repair 1): the list's motion scrolls the detail there (`Step::by_focus`), so the step is the
/// key that focuses the list.
const FOCUS_FROM_DETAIL: HintSpec = &[Hint::One(Act::PrevPane, "focuses the list")];

/// [`FOCUS_FROM_DETAIL`] while the shell's activity pane holds the focus: the next pane after it
/// is the list.
const FOCUS_FROM_ACTIVITY: HintSpec = &[Hint::One(Act::NextPane, "focuses the list")];

/// The list's step while `layout.toggle_list` hides it.
const SHOW_LIST: HintSpec = &[Hint::One(Act::LayoutToggleList, "shows the list")];

/// The list's step while another pane is zoomed.
const UNZOOM: HintSpec = &[Hint::One(Act::LayoutZoom, "shows the list")];

/// The list's step while the layout preset has no list.
const NEXT_PRESET: HintSpec = &[Hint::One(Act::LayoutNextPreset, "changes the layout")];

/// The list's step while the filter form holds the keyboard (MOD-115 M4 RV, repair 2): `j`/`k`
/// move the form's rows there, so the step is the form's way out, through its own stack.
const CLOSE_FILTER: HintSpec = &[Hint::One(Act::FieldCancel, "closes the filter")];

/// A step that moves the list's cursor, `on_list` through `stack`, for what the list is doing,
/// where it is and which pane holds the focus (MOD-115 M4 RV, repairs 1 and 2, as the Templates
/// select step, RV3-M1): while the filter form holds the keyboard, its way out; off screen, the
/// key that brings the list back; `None` while it draws no item row, so there is nothing to
/// choose; `on_list` only while it holds the focus; beside it, the key that focuses it.
fn list_step<'s>(
    on_list: HintSpec,
    stack: Stack<'s>,
    list: ListCue,
    ctx: &Ctx<'_>,
) -> Option<(Stack<'s>, HintSpec)> {
    if list.filter_open {
        return Some((views::BACKLOG_FILTER, CLOSE_FILTER));
    }
    let spec = match ctx.list_hidden(super::BACKLOG_LAYOUT) {
        Some(HiddenBy::Zoom) => UNZOOM,
        Some(HiddenBy::Preset) => NEXT_PRESET,
        Some(HiddenBy::Toggle) => SHOW_LIST,
        None if list.no_items => return None,
        None => match ctx.focus() {
            PaneId::List => on_list,
            PaneId::Activity => FOCUS_FROM_ACTIVITY,
            PaneId::Detail => FOCUS_FROM_DETAIL,
        },
    };
    Some((stack, spec))
}

/// [`list_step`] for `on_list` through `stack`, as words: `unbound` while there is no step or
/// none of its keys is bound.
fn list_step_text(
    on_list: HintSpec,
    stack: Stack<'_>,
    unbound: &str,
    list: ListCue,
    ctx: &Ctx<'_>,
) -> String {
    list_step(on_list, stack, list, ctx).map_or_else(
        || unbound.to_owned(),
        |(stack, spec)| hint_or(stack, spec, unbound, ctx.keys()),
    )
}

/// [`RETRY`]'s sentence while the list's motion is unbound.
const RETRY_UNBOUND: &str = "choosing the item again retries";

/// An empty pane: `what` and its next step through `kit::empty`, centred in `area`.
fn empty_state(frame: &mut Frame<'_>, area: Rect, what: &str, next: &str, ctx: &Ctx<'_>) {
    empty::render(frame, area, what, NextStep(next), ctx.theme);
}

/// `spec` through `stack` under `keys`, or `unbound` while none of its keys is bound.
fn hint_or(stack: Stack<'_>, spec: HintSpec, unbound: &str, keys: &Keys) -> String {
    let hint = keys.hint(stack, spec);
    if hint.is_empty() {
        unbound.to_owned()
    } else {
        hint
    }
}

/// No item selected (MOD-115 M4 RV2-M1, RV2-L5), the one state every sub-tab draws alike:
/// [`NO_ITEM`] as the kit's empty state, its next step [`CHOOSE`] through `stack` where the list
/// is and takes its keys, else the key that gets it there ([`list_step`]), or `unbound` while
/// that key is unbound or the list draws no item to choose ([`CHOOSE_UNBOUND`] for a pane with
/// nothing more to say). `list` is the sub-tab's [`Told::list`].
fn no_item(
    frame: &mut Frame<'_>,
    area: Rect,
    stack: Stack<'_>,
    unbound: &str,
    list: ListCue,
    ctx: &Ctx<'_>,
) {
    let next = list_step_text(CHOOSE, stack, unbound, list, ctx);
    empty_state(frame, area, NO_ITEM, &next, ctx);
}

/// The next step of an empty list: `{key} writes one` with `act`'s label through `stack`, else
/// `unbound`.
fn writes_one(stack: Stack<'_>, act: Act, unbound: &str, keys: &Keys) -> String {
    keys.label(stack, act)
        .map_or_else(|| unbound.to_owned(), |key| format!("{key} writes one"))
}

/// A refused read (MOD-115 M4 RV2-M1): `what`, its whole sentence, as the kit's failed state,
/// its next step [`RETRY`] through `stack`, the list's motion away and back, which reads the
/// item again, where the list is and takes its keys, else the key that gets it there
/// ([`list_step`]). `list` is the sub-tab's [`Told::list`].
fn unavailable(
    frame: &mut Frame<'_>,
    area: Rect,
    what: &str,
    stack: Stack<'_>,
    list: ListCue,
    ctx: &Ctx<'_>,
) {
    let next = list_step_text(RETRY, stack, RETRY_UNBOUND, list, ctx);
    empty::render_failed(frame, area, what, NextStep(&next), ctx.theme);
}

/// MOD-115 M4 RV2-M1: `text`, a drawn pane, shows `what` as the kit's empty state, off the top
/// row (centred), with `next` on the row under it.
#[cfg(test)]
pub(super) fn assert_empty_state(text: &str, what: &str, next: &str) {
    let rows: Vec<&str> = text.lines().collect();
    let at = rows
        .iter()
        .position(|row| row.trim() == what)
        .unwrap_or_else(|| panic!("no {what:?} row:\n{text}"));
    assert!(at > 0, "{what:?} is centred, not on the top row:\n{text}");
    assert_eq!(
        rows.get(at + 1).map(|row| row.trim()),
        Some(next),
        "{what:?}'s next step:\n{text}"
    );
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyEvent;
    use htui_core::model::ItemId;
    use ratatui::Frame;
    use ratatui::layout::Rect;

    use super::{DetailId, DetailRegistry, DetailTab};
    use crate::app::{Ctx, Handled};
    use crate::keys::{Stack, views};
    use crate::store_worker::StoreReply;
    use crate::ui::kit::scroll::Step;

    /// A sub-tab that keeps every default, `key_stack` included.
    struct Plain;

    /// A sub-tab in a mode of its own: it reports the Runs browse stack.
    struct Converted;

    impl DetailTab for Plain {
        fn id(&self) -> DetailId {
            DetailId("plain")
        }
        fn title(&self) -> &str {
            "Plain"
        }
        fn on_item_change(&mut self, _item: Option<ItemId>) {}
        fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
            Handled::Pass
        }
        fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
        fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    }

    impl DetailTab for Converted {
        fn id(&self) -> DetailId {
            DetailId("converted")
        }
        fn title(&self) -> &str {
            "Converted"
        }
        fn on_item_change(&mut self, _item: Option<ItemId>) {}
        fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
            Handled::Pass
        }
        fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
        fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
        fn key_stack(&self) -> Stack<'static> {
            views::RUNS_BROWSE
        }
    }

    /// MOD-67 M5 D4 (blueprint T-D1): the registry reports the active sub-tab's stack, and Body's
    /// browse stack while nothing is registered or the sub-tab keeps the default.
    #[test]
    fn the_registry_reports_the_active_panes_stack() {
        let mut registry = DetailRegistry::new();
        assert_eq!(
            registry.key_stack(),
            views::BACKLOG_BODY,
            "an empty registry"
        );

        registry.register(Box::new(Converted));
        registry.register(Box::new(Plain));
        assert_eq!(registry.active_id(), Some(DetailId("converted")));
        assert_eq!(registry.key_stack(), views::RUNS_BROWSE, "the override");

        registry.cycle_next();
        assert_eq!(registry.active_id(), Some(DetailId("plain")));
        assert_eq!(registry.key_stack(), views::BACKLOG_BODY, "the default");

        registry.cycle_next();
        assert_eq!(
            registry.key_stack(),
            views::RUNS_BROWSE,
            "back on the override"
        );
    }

    /// RV2-L7: [`super::CHIPS`] are the Backlog's registered sub-tabs, in order.
    #[test]
    fn the_chips_are_the_registered_sub_tabs() {
        let tab = crate::ui::tabs::BacklogTab::new();
        let titles: Vec<&str> = tab
            .detail
            .titles()
            .into_iter()
            .map(|(_, title)| title)
            .collect();
        assert_eq!(titles, super::CHIPS);
    }

    /// A sub-tab that records the steps it is handed.
    struct Stepper(std::rc::Rc<std::cell::RefCell<Vec<Step>>>);

    impl DetailTab for Stepper {
        fn id(&self) -> DetailId {
            DetailId("stepper")
        }
        fn title(&self) -> &str {
            "Stepper"
        }
        fn on_item_change(&mut self, _item: Option<ItemId>) {}
        fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
            Handled::Pass
        }
        fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
        fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
        fn step(&mut self, step: Step, _ctx: &Ctx<'_>) -> Handled {
            self.0.borrow_mut().push(step);
            Handled::Consumed
        }
    }

    /// MOD-115 M2 §7: the registry hands a step to the active sub-tab only; a sub-tab that keeps
    /// the default declines it, and an empty registry has nobody to hand it to.
    #[test]
    fn the_registry_hands_a_step_to_the_active_pane() {
        let shell = super::compose::bench::Shell::new();
        let ctx = shell.ctx();
        let mut registry = DetailRegistry::new();
        assert_eq!(registry.step(Step::Down, &ctx), Handled::Pass, "empty");

        let seen = std::rc::Rc::default();
        registry.register(Box::new(Plain));
        registry.register(Box::new(Stepper(std::rc::Rc::clone(&seen))));
        assert_eq!(
            registry.step(Step::Down, &ctx),
            Handled::Pass,
            "the default"
        );
        assert!(seen.borrow().is_empty(), "a hidden pane is not stepped");

        registry.cycle_next();
        assert_eq!(registry.step(Step::Bottom, &ctx), Handled::Consumed);
        assert_eq!(*seen.borrow(), [Step::Bottom]);
    }

    /// MOD-115 M4 RV repair 1: the no-item and failed-read steps name the list's motion only
    /// while the list holds the focus (`Step::by_focus` hands it to the detail otherwise); with
    /// another pane focused they name the key that focuses the list, and with the list off
    /// screen the key that brings it back, as the Templates select step does (RV3-M1).
    #[test]
    fn the_list_steps_follow_the_focus_and_where_the_list_is() {
        use crate::ui::shell::{PaneId, Preset, TabLayout};
        use crate::ui::tabs::backlog::BACKLOG_LAYOUT;

        let shell = super::compose::bench::Shell::new();
        let hidden = TabLayout {
            list_on: false,
            ..BACKLOG_LAYOUT
        };
        let zoomed = TabLayout {
            zoom: true,
            ..BACKLOG_LAYOUT
        };
        let alone = TabLayout {
            preset: Preset::Focus,
            ..BACKLOG_LAYOUT
        };
        let cases = [
            (
                PaneId::List,
                None,
                "j/k chooses one",
                "j/k away and back retries",
            ),
            (
                PaneId::Detail,
                None,
                "Shift+Tab focuses the list",
                "Shift+Tab focuses the list",
            ),
            (
                PaneId::Activity,
                None,
                "Tab focuses the list",
                "Tab focuses the list",
            ),
            (
                PaneId::Detail,
                Some(hidden),
                "F2 shows the list",
                "F2 shows the list",
            ),
            (
                PaneId::List,
                Some(hidden),
                "F2 shows the list",
                "F2 shows the list",
            ),
            (
                PaneId::Detail,
                Some(zoomed),
                "z shows the list",
                "z shows the list",
            ),
            (
                PaneId::Detail,
                Some(alone),
                "p changes the layout",
                "p changes the layout",
            ),
        ];
        for (focus, layout, choose, retry) in cases {
            let ctx = shell.ctx().with_focus(focus);
            let ctx = match layout {
                Some(layout) => ctx.with_layout(layout),
                None => ctx,
            };
            let text = super::compose::bench::drawn(43, 6, |frame, area| {
                super::no_item(
                    frame,
                    area,
                    views::BACKLOG_BODY,
                    super::CHOOSE_UNBOUND,
                    super::ListCue::default(),
                    &ctx,
                );
            });
            super::assert_empty_state(&text, super::NO_ITEM, choose);
            let text = super::compose::bench::drawn(43, 6, |frame, area| {
                super::unavailable(
                    frame,
                    area,
                    "Links unavailable: boom",
                    views::BACKLOG_GRAPH,
                    super::ListCue::default(),
                    &ctx,
                );
            });
            super::assert_empty_state(&text, "Links unavailable: boom", retry);
        }
    }

    /// MOD-115 M4 RV, repair 2: while the filter form holds the keyboard, `j`/`k` move its rows,
    /// so both steps name the form's way out, wherever the list is and whichever pane the shell
    /// focuses; while the list draws no item row, the no-item step names no motion with nothing
    /// to choose (the pane's own sentence), unless the list is off screen, where the key that
    /// brings it back shows the list's own step.
    #[test]
    fn the_list_steps_close_the_filter_first_and_choose_nothing_from_an_empty_list() {
        use crate::ui::shell::{PaneId, TabLayout};
        use crate::ui::tabs::backlog::BACKLOG_LAYOUT;

        let shell = super::compose::bench::Shell::new();
        let hidden = TabLayout {
            list_on: false,
            ..BACKLOG_LAYOUT
        };
        let filter = super::ListCue {
            filter_open: true,
            no_items: false,
        };
        let empty = super::ListCue {
            filter_open: false,
            no_items: true,
        };
        let both = super::ListCue {
            filter_open: true,
            no_items: true,
        };
        let cases = [
            (
                filter,
                PaneId::List,
                None,
                "Esc closes the filter",
                "Esc closes the filter",
            ),
            (
                filter,
                PaneId::Detail,
                None,
                "Esc closes the filter",
                "Esc closes the filter",
            ),
            (
                filter,
                PaneId::Detail,
                Some(hidden),
                "Esc closes the filter",
                "Esc closes the filter",
            ),
            (
                both,
                PaneId::List,
                None,
                "Esc closes the filter",
                "Esc closes the filter",
            ),
            (
                empty,
                PaneId::List,
                None,
                super::CHOOSE_UNBOUND,
                super::RETRY_UNBOUND,
            ),
            (
                empty,
                PaneId::Detail,
                None,
                super::CHOOSE_UNBOUND,
                super::RETRY_UNBOUND,
            ),
            (
                empty,
                PaneId::Detail,
                Some(hidden),
                "F2 shows the list",
                "F2 shows the list",
            ),
        ];
        for (cue, focus, layout, choose, retry) in cases {
            let ctx = shell.ctx().with_focus(focus);
            let ctx = match layout {
                Some(layout) => ctx.with_layout(layout),
                None => ctx,
            };
            let text = super::compose::bench::drawn(43, 6, |frame, area| {
                super::no_item(
                    frame,
                    area,
                    views::BACKLOG_BODY,
                    super::CHOOSE_UNBOUND,
                    cue,
                    &ctx,
                );
            });
            super::assert_empty_state(&text, super::NO_ITEM, choose);
            let text = super::compose::bench::drawn(43, 6, |frame, area| {
                super::unavailable(
                    frame,
                    area,
                    "Links unavailable: boom",
                    views::BACKLOG_GRAPH,
                    cue,
                    &ctx,
                );
            });
            super::assert_empty_state(&text, "Links unavailable: boom", retry);
        }
    }

    /// MOD-115 M4 RV, repair 2: a sub-tab keeps what it was told, and reads the default (the list
    /// takes its keys and has items) before it is told anything.
    #[test]
    fn told_keeps_the_last_framing() {
        use super::{Framing, ListCue, Told};
        use crate::ui::kit::pane::Focus;
        use htui_core::model::RunLanding;

        let told = Told::new();
        assert_eq!(told.focus(), None);
        assert_eq!(told.list(), ListCue::default());
        let list = ListCue {
            filter_open: true,
            no_items: false,
        };
        assert_eq!(told.landing(), None);
        told.set(Framing {
            focus: Focus::Unfocused,
            list,
            landing: Some(RunLanding::Refused),
        });
        assert_eq!(told.focus(), Some(Focus::Unfocused));
        assert_eq!(told.list(), list);
        assert_eq!(told.landing(), Some(RunLanding::Refused));
    }
}
