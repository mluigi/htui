//! The Skills tab (MOD-9 PRD D1): a `Skills | Templates | MCP servers | Commands | Env presets |
//! Tools` switch, six views (the Tools view is MOD-128 M1 D11's, `tools`).
//!
//! MOD-115 M4 E5: the tab draws its own kit panes. The switch is no line of its own any
//! more: the pane that leads the shown view (the list while browsing, else what
//! covers the content) carries `Skills` and `Templates` as chips on its top border, the
//! active one naming the view (`view_chips`); a pane that holds the keyboard carries them
//! only while its whole title fits beside them (`view_chips_if_room`). The pane that holds
//! the keyboard is the focused one ([`holder`], M4 C4), and the hints are drawn on it alone
//! (Q2).
//!
//! The Skills view (`library`, with its attachments pane in `attach`) is MOD-9 milestone 3: the
//! skill library, any version's body, a line diff between two versions, an editor with a token
//! estimate, and one skill's global, project and phase attachments (plan D82-D84). The Templates
//! view (`templates`) is milestone 1: the scope's prompt templates, their versions, a line diff,
//! and an editor that saves through `parse`. The tab reads both on activation whichever view is
//! shown (blueprint D34, plan D84), so switching views needs no request.

mod agent_help;
mod attach;
mod commands;
mod env_presets;
mod library;
mod mcp;
mod pairs;
mod templates;
mod tools;

use htui_core::model::{BindingKind, Scope};
use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::{Ctx, Handled};
use crate::editor::ExternalEditOutcome;
use crate::keys::{Act, HintSpec, KeyChord, Stack};
use crate::skills::{SkillWrite, StaleWhat};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::form::Form;
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::kit::scroll::Scroll;
use crate::ui::kit::text::wrapped;
use crate::ui::shell::{Panes, TabLoc};
use crate::ui::tabs::registry::{Tab, TabId};
use crate::ui::{Theme, cells};
use crossterm::event::KeyEvent;

use commands::CommandsView;
use env_presets::EnvPresetsView;
use library::LibraryView;
use mcp::McpView;
use templates::TemplatesView;
use tools::ToolsView;

/// The Skills tab (MOD-9 PRD D1): six views, `Skills | Templates | MCP servers | Commands |
/// Env presets | Tools`.
#[derive(Debug, Default)]
pub struct SkillsTab {
    /// Which of the views is shown.
    view: View,
    /// The Templates view, alive whichever view is shown: its replies land either way.
    templates: TemplatesView,
    /// The Skills view (milestone 3), alive whichever view is shown, for the same reason.
    library: LibraryView,
    /// The MCP servers view (MOD-127 M2 T8), alive whichever view is shown, for the same reason.
    mcp: McpView,
    /// The Commands view (MOD-127 M3 T10), alive whichever view is shown, for the same reason.
    commands: CommandsView,
    /// The Env presets view (MOD-127 M3 T11), alive whichever view is shown, for the same reason.
    env_presets: EnvPresetsView,
    /// The Tools view (MOD-128 M1 D11), alive whichever view is shown, for the same reason.
    tools: ToolsView,
}

/// The views, the chips the leading pane carries (MOD-115 M4 E5).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The skill library and its attachments (milestone 3). The tab opens here (D34).
    #[default]
    Skills,
    /// The prompt templates (milestone 1).
    Templates,
    /// The toolbox's MCP servers (MOD-127 M2 T8).
    McpServers,
    /// The toolbox's commands (MOD-127 M3 T10).
    Commands,
    /// The toolbox's env presets (MOD-127 M3 T11).
    EnvPresets,
    /// The tools catalogue's entries and their switches (MOD-128 M1 D11).
    Tools,
}

/// The kind of toolbox row a skill-write reply is about: a skill's own writes are
/// [`BindingKind::Skill`], an attach or detach by its key's target. The Library and the MCP
/// servers view share the `set_skill_binding` request name, so a reply is the view's only when
/// its kind is (MOD-127 M2 R3).
const fn write_kind(outcome: &SkillWrite) -> BindingKind {
    match outcome {
        SkillWrite::Created { .. } | SkillWrite::Versioned { .. } | SkillWrite::Edited { .. } => {
            BindingKind::Skill
        }
        SkillWrite::Attached { key, .. } | SkillWrite::Detached { key } => key.target.kind(),
    }
}

/// The kind of row a stale reply is about: see [`write_kind`].
const fn stale_kind(what: StaleWhat) -> BindingKind {
    match what {
        StaleWhat::Skill(_) | StaleWhat::Version(_) => BindingKind::Skill,
        StaleWhat::Binding(key) => key.target.kind(),
        StaleWhat::McpServer(_) => BindingKind::McpServer,
        StaleWhat::Command(_) => BindingKind::Command,
        StaleWhat::EnvPreset(_) => BindingKind::EnvPreset,
    }
}

impl View {
    /// Every view, in chip order.
    const ALL: [Self; 6] = [
        Self::Skills,
        Self::Templates,
        Self::McpServers,
        Self::Commands,
        Self::EnvPresets,
        Self::Tools,
    ];

    /// The view after this one, wrapping: what `skills.switch_view` shows next.
    const fn next(self) -> Self {
        match self {
            Self::Skills => Self::Templates,
            Self::Templates => Self::McpServers,
            Self::McpServers => Self::Commands,
            Self::Commands => Self::EnvPresets,
            Self::EnvPresets => Self::Tools,
            Self::Tools => Self::Skills,
        }
    }

    /// The view before this one, wrapping: what `skills.prev_view` shows.
    const fn prev(self) -> Self {
        match self {
            Self::Skills => Self::Tools,
            Self::Templates => Self::Skills,
            Self::McpServers => Self::Templates,
            Self::Commands => Self::McpServers,
            Self::EnvPresets => Self::Commands,
            Self::Tools => Self::EnvPresets,
        }
    }

    /// The view's id in a history location (MOD-115 M2 §8).
    const fn id(self) -> &'static str {
        match self {
            Self::Skills => "library",
            Self::Templates => "templates",
            Self::McpServers => "mcp",
            Self::Commands => "commands",
            Self::EnvPresets => "env_presets",
            Self::Tools => "tools",
        }
    }

    /// The view's name on its chip, for the header's `back to` chip too.
    const fn title(self) -> &'static str {
        VIEWS[self.index()]
    }

    /// The view's chip among [`VIEWS`].
    const fn index(self) -> usize {
        match self {
            Self::Skills => 0,
            Self::Templates => 1,
            Self::McpServers => 2,
            Self::Commands => 3,
            Self::EnvPresets => 4,
            Self::Tools => 5,
        }
    }
}

/// The views' chips, in switch order (MOD-115 M4 E5).
pub(super) const VIEWS: &[&str] = &[
    "Skills",
    "Templates",
    "MCP servers",
    "Commands",
    "Env presets",
    "Tools",
];

/// `pane` with the view chips on its top border, `view` (an index into [`VIEWS`]) the active one:
/// the pane that leads the shown view carries them, its title kept first (M4 C5).
pub(super) fn view_chips(pane: Pane<'_>, view: usize) -> Pane<'_> {
    pane.title_first().sub_tabs(VIEWS, view)
}

/// [`view_chips`] on a pane that holds the keyboard (a draft, a proposal, an answer), titled
/// `title` and `width` cells wide (MOD-115 M4 L-skills repair 2). There the chips do nothing (a
/// capturing mode takes the view switch's key as a letter) and the title says what a save writes,
/// so the chips are drawn only when the whole title fits beside the active chip and its mark
/// (the room `title_first` leaves it); otherwise the pane keeps its title whole and no chips.
pub(super) fn view_chips_if_room<'a>(
    pane: Pane<'a>,
    title: &str,
    view: usize,
    width: u16,
) -> Pane<'a> {
    let chip = VIEWS
        .get(view)
        .map_or(0, |name| cells::cell_width(name) + 2);
    let marks = usize::from(view > 0) + usize::from(view + 1 < VIEWS.len());
    // The corners, the rule cell after the left one, the active chip and its mark.
    let room = usize::from(width).saturating_sub(3 + chip + marks);
    if cells::cell_width(title) + 2 <= room {
        view_chips(pane, view)
    } else {
        pane.title_first()
    }
}

/// MOD-115 M4 C4: how the pane that holds the keyboard (a prompt, a form, an editor, a pane drawn
/// over the content) is drawn, the kit's one rule (RV3-L4: the Backlog asks the same).
pub(super) use crate::ui::kit::pane::holder;

/// `pane` drawn as `focus` says, in the tab's accent, with `hints` on its bottom border (drawn
/// only while focused).
pub(super) fn framed<'a>(
    pane: Pane<'a>,
    focus: Focus,
    hints: Option<Line<'a>>,
    ctx: &Ctx<'_>,
) -> Pane<'a> {
    let pane = pane.focus(focus).accent(ctx.accent());
    match hints {
        Some(hints) => pane.hints(hints),
        None => pane,
    }
}

/// What a view's right-hand pane shows in Browse (MOD-115 M4 E5), both views' (RV3-L4).
pub(super) enum Detail<'a> {
    /// A prompt or a form, through `kit::form`.
    Form(Form<'a>),
    /// Nothing to show: what is missing and the next step (`kit::empty`).
    Empty(&'static str, String),
    /// A refused read: the store's sentence, and where to fix it.
    Unavailable(String),
    /// The shown body or diff, wrapped and scrolled.
    Lines(Vec<Line<'static>>),
}

/// How a view draws its right-hand pane (MOD-115 M4 RV3-L4): the two views differ in their
/// browse stack and hint specs only.
pub(super) struct DetailPane<'a> {
    /// The pane's title (MOD-82 carried: it names no key).
    pub(super) title: &'a str,
    /// How the pane is drawn: the shell's focus, or the keyboard holder's under a prompt.
    pub(super) focus: Focus,
    /// The view's chip among [`VIEWS`] while the pane leads the view (the list off screen,
    /// RV3-M1), so it carries the view chips while its whole title fits beside them.
    pub(super) leads: Option<usize>,
    /// The pane's scroll.
    pub(super) scroll: &'a Scroll,
    /// The rows drawn, for the scroll's clamp; `Cell` because a render is `&self`.
    pub(super) rows: &'a Cell<usize>,
    /// The browse stack the hints resolve through.
    pub(super) stack: Stack<'static>,
    /// The shown body's keys while browsing.
    pub(super) detail_hint: HintSpec,
    /// The scroll keys, after `detail_hint` while the lines overflow the pane.
    pub(super) scroll_hint: HintSpec,
    /// An open prompt's keys, which replace the browse hints.
    pub(super) prompt_hint: Option<String>,
}

/// Draws a view's right-hand pane (MOD-115 M4 E5, RV3-L4): a prompt's form, an empty state, a
/// refused read, or the shown body or diff, wrapped and scrolled with a scrollbar. The scroll keys
/// close its hints while its lines overflow it, after the view's own, so they are the first the
/// kit pane drops (T3).
pub(super) fn render_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: DetailPane<'_>,
    detail: Detail<'_>,
    ctx: &Ctx<'_>,
) {
    let theme = ctx.theme;
    let inner = Pane::inner(area);
    let kit = Pane::new(pane.title);
    let mut kit = match pane.leads {
        Some(view) => view_chips_if_room(kit, pane.title, view, area.width),
        None => kit,
    };
    let mut overflow = false;
    pane.rows.set(0);
    match detail {
        Detail::Form(form) => form.render(frame, inner, 0, ctx.accent(), theme),
        Detail::Empty(what, next) => empty::render(frame, inner, what, NextStep(&next), theme),
        Detail::Unavailable(sentence) => unavailable(frame, inner, &sentence, theme),
        Detail::Lines(lines) => {
            // The body and the diff wrap: a default body's lines run to 150-200 columns, and a
            // change past the pane's edge would be off screen. The row count is a character
            // wrap's, a lower bound on the word wrap's (`Scroll`'s rule), so the clamp never
            // scrolls the pane blank.
            let width = usize::from(inner.width).max(1);
            let rows: usize = lines
                .iter()
                .map(|line| line.width().div_ceil(width).max(1))
                .sum();
            pane.rows.set(rows);
            overflow = rows > usize::from(inner.height) || pane.scroll.offset() > 0;
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((pane.scroll.offset(), 0)),
                inner,
            );
            kit = kit.scrollbar(rows, pane.scroll.skip());
        }
    }
    let keys = ctx.keys();
    let hint = pane.prompt_hint.unwrap_or_else(|| {
        let scroll = if overflow {
            keys.hint(pane.stack, pane.scroll_hint)
        } else {
            String::new()
        };
        joined(&[keys.hint(pane.stack, pane.detail_hint), scroll])
    });
    framed(kit, pane.focus, key_line(hint, theme), ctx).render(frame, area, theme);
}

/// Hint texts joined by ` \u{b7} `, the empty ones (every key unbound) left out.
pub(super) fn joined(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// Where a refused read is fixed: the store's DSN (MOD-115 M4 E5).
const UNAVAILABLE_NEXT: &str = "Settings \u{203a} Connection stores a DSN";

/// A refused read in `area`: the store's sentence wrapped in the error role, then where to fix
/// it in `kit::empty`'s next-step role (the Requirements tab's shape, MOD-115 M3 RV3).
pub(super) fn unavailable(frame: &mut Frame<'_>, area: Rect, sentence: &str, theme: &Theme) {
    let width = usize::from(area.width).max(1);
    let mut lines: Vec<Line<'static>> = wrapped(sentence, width)
        .into_iter()
        .map(|row| Line::styled(row, theme.error))
        .collect();
    lines.push(Line::styled(UNAVAILABLE_NEXT, theme.accent));
    frame.render_widget(Paragraph::new(lines), area);
}

impl SkillsTab {
    /// Identity of the Skills tab.
    pub const ID: TabId = TabId("skills");

    /// A tab on the Skills view, nothing read yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The shown view's stack: [`Tab::key_stack`]'s, which always has one.
    fn stack(&self) -> Stack<'static> {
        match self.view {
            View::Skills => self.library.key_stack(),
            View::Templates => self.templates.key_stack(),
            View::McpServers => self.mcp.key_stack(),
            View::Commands => self.commands.key_stack(),
            View::EnvPresets => self.env_presets.key_stack(),
            View::Tools => self.tools.key_stack(),
        }
    }

    /// Whether the shown view, or `view`, is taking every key: a prompt or an editor is open.
    fn captures(&self, view: View) -> bool {
        [self.view, view].into_iter().any(|view| match view {
            View::Skills => self.library.captures_input(),
            View::Templates => self.templates.captures_input(),
            View::McpServers => self.mcp.captures_input(),
            View::Commands => self.commands.captures_input(),
            View::EnvPresets => self.env_presets.captures_input(),
            View::Tools => self.tools.captures_input(),
        })
    }

    /// The next view.
    fn toggle(&mut self, ctx: &Ctx<'_>) {
        self.view = self.view.next();
        self.shown(ctx);
    }

    /// The previous view.
    fn toggle_back(&mut self, ctx: &Ctx<'_>) {
        self.view = self.view.prev();
        self.shown(ctx);
    }

    /// The shown view came to be shown: the Tools view reads the box once, the first time
    /// (MOD-128 M2 D10); the other views read on the tab's activation (blueprint D34).
    fn shown(&mut self, ctx: &Ctx<'_>) {
        if self.view == View::Tools {
            self.tools.on_shown(ctx);
        }
    }
}

impl Tab for SkillsTab {
    fn id(&self) -> TabId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Skills"
    }

    fn wants_requests(&self, scope: &Scope) -> Vec<StoreRequest> {
        vec![
            StoreRequest::Templates(scope.clone()),
            StoreRequest::Skills(scope.clone()),
        ]
    }

    fn on_scope_change(&mut self, _scope: &Scope) {
        self.templates.on_scope_change();
        self.library.on_scope_change();
        self.mcp.on_scope_change();
        self.commands.on_scope_change();
        self.env_presets.on_scope_change();
        self.tools.on_scope_change();
    }

    /// The tab came to the front, or the scope changed under it: when it is on the Tools view,
    /// that view is shown now (MOD-128 M2 D10).
    fn on_activate(&mut self, ctx: &mut Ctx<'_>) {
        self.shown(ctx);
    }

    /// The Tools view says the refusal of its two reads itself, in its rows (MOD-128 M2 D10), so
    /// the shell's status line does not repeat it.
    fn absorbs_failure(&self, request: &str) -> bool {
        ToolsView::absorbs_failure(request)
    }

    /// MOD-22 review M-1: a bracketed paste into the active view's open prompt, form or editor.
    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        let taken = match self.view {
            View::Skills => self.library.on_paste(text),
            View::Templates => self.templates.on_paste(text),
            View::McpServers => self.mcp.on_paste(text),
            View::Commands => self.commands.on_paste(text),
            View::EnvPresets => self.env_presets.on_paste(text),
            View::Tools => self.tools.on_paste(text),
        };
        if taken {
            Handled::Consumed
        } else {
            Handled::Pass
        }
    }

    /// The shown view's stack (MOD-67 M4 D4), always one: the Library's (the attachments pane's
    /// while it is open, else an open agent help's, else its mode's) or the Templates view's (an
    /// open agent help's, else its mode's).
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    /// The shown view's browse stack, whatever prompt or editor is open (MOD-115 review): what
    /// the about panel labels the tab's actions through.
    fn browse_stack(&self) -> Stack<'static> {
        match self.view {
            View::Skills => LibraryView::browse_stack(),
            View::Templates => TemplatesView::browse_stack(),
            View::McpServers => McpView::browse_stack(),
            View::Commands => CommandsView::browse_stack(),
            View::EnvPresets => EnvPresetsView::browse_stack(),
            View::Tools => ToolsView::browse_stack(),
        }
    }

    /// The view switch is `skills.switch_view` (MOD-67 M4 D5), resolved through the shown view's
    /// stack. Chord equality includes modifiers, so `ctrl-l`, `ctrl-h` or `alt-l` no longer
    /// switch (ANA-26 §2.6 defect 1), and plain `right` no longer does either (MOD-115 M2 D4:
    /// arrows stay in the pane). Every other key goes to the shown view.
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        // A capturing mode answers first: `l` is a letter there (its stack has no `skills`
        // switch either, D5).
        let captured = match self.view {
            View::Skills => self.library.captures_input(),
            View::Templates => self.templates.captures_input(),
            View::McpServers => self.mcp.captures_input(),
            View::Commands => self.commands.captures_input(),
            View::EnvPresets => self.env_presets.captures_input(),
            View::Tools => self.tools.captures_input(),
        };
        if !captured {
            match ctx
                .keys()
                .actions(self.stack(), KeyChord::from_event(key))
                .first()
            {
                Some(&Act::SkillsSwitchView) => {
                    self.toggle(ctx);
                    return Handled::Consumed;
                }
                Some(&Act::SkillsPrevView) => {
                    self.toggle_back(ctx);
                    return Handled::Consumed;
                }
                _ => {}
            }
        }
        match self.view {
            View::Skills => self.library.on_key(key, ctx),
            View::Templates => self.templates.on_key(key, ctx),
            View::McpServers => self.mcp.on_key(key, ctx),
            View::Commands => self.commands.on_key(key, ctx),
            View::EnvPresets => self.env_presets.on_key(key, ctx),
            View::Tools => self.tools.on_key(key, ctx),
        }
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        self.templates.on_reply(reply, ctx);
        self.library.on_reply(reply, ctx);
        self.mcp.on_reply(reply, ctx);
        self.commands.on_reply(reply, ctx);
        self.env_presets.on_reply(reply, ctx);
        self.tools.on_reply(reply, ctx);
    }

    /// Both views may have handed off to `$EDITOR`; each ignores an outcome it did not ask for
    /// (blueprint D100, F-N).
    fn on_external_edit(&mut self, outcome: ExternalEditOutcome, ctx: &mut Ctx<'_>) {
        self.templates.on_external_edit(outcome.clone(), ctx);
        self.library.on_external_edit(outcome, ctx);
    }

    /// The shown view's keys (MOD-67 M6 T2): its mode's hint through its stack. Since MOD-115
    /// M4 the panes draw their own hints; this is what the shell draws on its focused activity
    /// pane (C8).
    fn key_hint(&self, _width: u16, ctx: &Ctx<'_>) -> Option<Line<'static>> {
        let hint = match self.view {
            View::Skills => self.library.key_hint(ctx.keys()),
            View::Templates => self.templates.key_hint(ctx.keys()),
            View::McpServers => self.mcp.key_hint(ctx.keys()),
            View::Commands => self.commands.key_hint(ctx.keys()),
            View::EnvPresets => self.env_presets.key_hint(ctx.keys()),
            View::Tools => self.tools.key_hint(ctx.keys()),
        };
        key_line(hint, ctx.theme)
    }

    /// MOD-115 M2 D2: the list and the pane, the 32-cell list both views drew by default.
    fn panes(&self) -> Panes {
        Panes::ListDetail(library::LAYOUT)
    }

    /// MOD-115 M2 §8: the shown view (`library` or `templates`, with its title) and its row:
    /// the row's index and, RV3, what it holds (the skill's id, the template's `project:name`).
    fn location(&self) -> TabLoc {
        let cursor = match self.view {
            View::Skills => self.library.location_cursor(),
            View::Templates => self.templates.location_cursor(),
            View::McpServers => self.mcp.location_cursor(),
            View::Commands => self.commands.location_cursor(),
            View::EnvPresets => self.env_presets.location_cursor(),
            View::Tools => self.tools.location_cursor(),
        };
        TabLoc {
            subtab: Some(self.view.id()),
            subtab_title: Some(self.view.title().to_owned()),
            cursor: Some(cursor),
        }
    }

    /// MOD-115 M2 §8: back to a [`location`](Tab::location): its view shown and the cursor on
    /// the skill or template it held, wherever a create, an import or a delete moved it, else
    /// on its row (clamped). Nothing while either view is taking keys: a move would leave a
    /// prompt or an editor behind.
    fn restore(&mut self, loc: &TabLoc, ctx: &mut Ctx<'_>) -> bool {
        let target = View::ALL
            .into_iter()
            .find(|view| loc.subtab == Some(view.id()));
        if self.captures(target.unwrap_or(self.view)) {
            return false;
        }
        if let Some(view) = target {
            self.view = view;
            self.shown(ctx);
        }
        let row = loc.cursor.as_deref().is_some_and(|cursor| match self.view {
            View::Skills => self.library.restore_cursor(cursor),
            View::Templates => self.templates.restore_cursor(cursor),
            View::McpServers => self.mcp.restore_cursor(cursor),
            View::Commands => self.commands.restore_cursor(cursor),
            View::EnvPresets => self.env_presets.restore_cursor(cursor),
            View::Tools => self.tools.restore_cursor(cursor),
        });
        target.is_some() || row
    }

    /// The shown view over the whole body (MOD-115 M4 E5: no switch line; the view chips are on
    /// the pane that leads it).
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        match self.view {
            View::Skills => self.library.render(frame, area, ctx),
            View::Templates => self.templates.render(frame, area, ctx),
            View::McpServers => self.mcp.render(frame, area, ctx),
            View::Commands => self.commands.render(frame, area, ctx),
            View::EnvPresets => self.env_presets.render(frame, area, ctx),
            View::Tools => self.tools.render(frame, area, ctx),
        }
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyModifiers};
    use htui_core::fixtures::ids;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::Modifier;

    use super::*;
    use crate::app::{Action, Emit, TopBarState};
    use crate::keys::Keys;
    use crate::store_worker::Origin;
    use crate::ui::Theme;
    use crate::ui::shell::PaneId;

    /// What a `Ctx` borrows, held by the test.
    struct Bench {
        scope: Scope,
        top_bar: TopBarState,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        fn new(theme: Theme) -> Self {
            Self {
                scope: Scope {
                    workspace_id: ids::WORKSPACE_GRAPHICS,
                    project_ids: vec![ids::PROJECT_VULKAN],
                },
                top_bar: TopBarState::default(),
                theme,
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &[],
                &self.top_bar,
                Keys::compiled(),
                &self.theme,
                Origin::Tab(SkillsTab::ID),
                &self.emit,
            )
        }
    }

    /// The tab drawn at 100 x 20, as the buffer and its rows.
    fn drawn(tab: &SkillsTab, ctx: &Ctx<'_>) -> (Buffer, Vec<String>) {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("a test terminal");
        terminal
            .draw(|frame| tab.render(frame, frame.area(), ctx))
            .expect("the frame draws");
        let buffer = terminal.backend().buffer().clone();
        let rows = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect();
        (buffer, rows)
    }

    /// The x where `text` starts on `row`, in cells.
    fn at(row: &str, text: &str) -> Option<u16> {
        let cells: Vec<char> = row.chars().collect();
        (0..cells.len())
            .find(|&x| cells[x..].iter().collect::<String>().starts_with(text))
            .map(|x| u16::try_from(x).expect("a narrow row"))
    }

    /// Whether the top-border cell at `x` is drawn as the active chip: bold and underlined,
    /// which reads without colour too.
    fn active(buffer: &Buffer, x: u16) -> bool {
        buffer[(x, 0)]
            .modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// MOD-115 M4 E5: no `Skills │ Templates` line: the list pane's top border, the first row,
    /// carries both views as chips, the shown one active (bold and underlined, so it reads
    /// without colour too).
    #[test]
    fn the_view_chips_lead_the_list_and_no_switch_line_is_drawn() {
        for theme in [Theme::default(), Theme::monochrome()] {
            let bench = Bench::new(theme);
            let tab = SkillsTab::new();
            let (buffer, rows) = drawn(&tab, &bench.ctx());
            assert!(rows[0].starts_with('\u{256d}'), "a kit pane: {rows:#?}");
            let skills = at(&rows[0], " Skills ").expect("the Skills chip");
            let templates = at(&rows[0], " Templates ").expect("the Templates chip");
            assert!(
                skills < templates && templates < 32,
                "on the list: {rows:#?}"
            );
            assert!(
                active(&buffer, skills + 1),
                "the shown view is active: {rows:#?}"
            );
            assert!(!active(&buffer, templates + 1), "only the shown view is");
            assert!(
                rows.iter()
                    .all(|row| !row.contains("Skills \u{2502} Templates")),
                "no switch line: {rows:#?}"
            );
        }
    }

    /// MOD-115 M4 RV3-M1: with the list hidden or the detail zoomed the body pane leads the view,
    /// so it carries the view chips, the shown view's active, in both views and without colour.
    #[test]
    fn the_view_chips_name_the_view_with_the_list_hidden_or_the_detail_zoomed() {
        use crate::ui::shell::TabLayout;

        let layouts = [
            TabLayout {
                list_on: false,
                ..library::LAYOUT
            },
            TabLayout {
                zoom: true,
                ..library::LAYOUT
            },
        ];
        for theme in [Theme::default(), Theme::monochrome()] {
            let bench = Bench::new(theme);
            for layout in layouts {
                for view in View::ALL {
                    let mut tab = SkillsTab::new();
                    tab.view = view;
                    let ctx = bench.ctx().with_layout(layout).with_focus(PaneId::Detail);
                    let (buffer, rows) = drawn(&tab, &ctx);
                    let shown = at(&rows[0], &format!(" {} ", view.title()))
                        .unwrap_or_else(|| panic!("{view:?} under {layout:?}: {rows:#?}"));
                    assert!(active(&buffer, shown + 1), "{view:?}: {rows:#?}");
                    for other in View::ALL.into_iter().filter(|other| *other != view) {
                        let other = at(&rows[0], &format!(" {} ", other.title()))
                            .unwrap_or_else(|| panic!("every chip: {rows:#?}"));
                        assert!(!active(&buffer, other + 1), "{view:?}: {rows:#?}");
                    }
                }
            }
        }
    }

    /// The reads the Tools view asked for since the last call, as `(request name, refresh)`; any
    /// other request panics.
    fn reads(bench: &Bench) -> Vec<(&'static str, bool)> {
        bench
            .emit
            .take()
            .into_iter()
            .filter_map(|action| {
                let Action::Store(request) = action else {
                    return None;
                };
                let name = request.name();
                match request {
                    StoreRequest::BundleReadiness { refresh }
                    | StoreRequest::ToolVersions { refresh } => Some((name, refresh)),
                    other => panic!("only the Tools view's reads are asked, not {other:?}"),
                }
            })
            .collect()
    }

    /// MOD-128 M2 D10: the Tools view asks for the readiness and the latest versions when it is
    /// first shown, by either view key or by the tab coming to the front on it, and never again
    /// by itself; the two refusals are the view's to say.
    #[test]
    fn the_tools_view_asks_for_its_reads_once_when_first_shown() {
        let bench = Bench::new(Theme::default());
        let key = |code| KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE);
        let asked = [("bundle_readiness", false), ("tool_versions", false)];
        let mut tab = SkillsTab::new();
        // The other views ask nothing of the box.
        tab.on_activate(&mut bench.ctx());
        assert_eq!(tab.on_key(key('l'), &mut bench.ctx()), Handled::Consumed);
        assert!(reads(&bench).is_empty());
        // `skills.prev_view` from the Skills view wraps to the Tools view.
        let mut tab = SkillsTab::new();
        assert_eq!(tab.on_key(key('h'), &mut bench.ctx()), Handled::Consumed);
        assert_eq!(tab.view, View::Tools);
        assert_eq!(reads(&bench), asked);
        // Away and back: nothing new.
        tab.on_key(key('l'), &mut bench.ctx());
        tab.on_key(key('h'), &mut bench.ctx());
        assert!(reads(&bench).is_empty());
        // A tab that opens on the Tools view (a history location) asks on activation.
        let mut tab = SkillsTab::new();
        tab.view = View::Tools;
        tab.on_activate(&mut bench.ctx());
        assert_eq!(reads(&bench), asked);
        tab.on_activate(&mut bench.ctx());
        assert!(reads(&bench).is_empty());
        // And one restored onto it from another view.
        let mut tab = SkillsTab::new();
        let loc = TabLoc {
            subtab: Some(View::Tools.id()),
            subtab_title: None,
            cursor: Some("0:gortex".to_owned()),
        };
        assert!(tab.restore(&loc, &mut bench.ctx()));
        assert_eq!(reads(&bench), asked);
        assert!(tab.absorbs_failure("bundle_readiness"));
        assert!(tab.absorbs_failure("tool_versions"));
        assert!(!tab.absorbs_failure("skills"));
    }

    /// MOD-115 M4 E5: `skills.switch_view` (no key change) moves the active chip.
    #[test]
    fn the_view_switch_moves_the_active_chip() {
        let bench = Bench::new(Theme::default());
        let mut tab = SkillsTab::new();
        let switch = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE);
        assert_eq!(tab.on_key(switch, &mut bench.ctx()), Handled::Consumed);
        assert_eq!(tab.view, View::Templates);
        let (buffer, rows) = drawn(&tab, &bench.ctx());
        let templates = at(&rows[0], " Templates ").expect("the Templates chip");
        assert!(active(&buffer, templates + 1), "{rows:#?}");
        // The 32-cell list keeps the active chip and its neighbours' marks.
        assert!(
            at(&rows[0], " Skills ").is_none_or(|skills| !active(&buffer, skills + 1)),
            "{rows:#?}"
        );
        assert!(at(&rows[0], " MCP servers ").is_some(), "{rows:#?}");
    }
}
