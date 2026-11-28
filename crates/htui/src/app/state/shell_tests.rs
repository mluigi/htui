//! The `shell_tests` module of `state`.
#![cfg(test)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use htui_core::model::activity::{ActivityEvent, ActivityKind, ActivityPage};
use htui_core::model::{Scope, WorkspaceId};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc;

use super::{App, Ctx, Emit, TopBarState};
use crate::app::Handled;
use crate::keys::{Keys, Stack, views};
use crate::store_worker::{Origin, StoreReply, StoreRequest};
use crate::ui::Theme;
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::overlay::AbortConfirm;
use crate::ui::shell::{ListSize, PaneId, Panes, Preset, TabLayout, TabLoc};
use crate::ui::tabs::{SettingsTab, Tab, TabId};

/// The double's id: one the theme gives an accent of its own.
pub(crate) const SPLIT: TabId = TabId("backlog");

/// The double's default layout: Backlog's 55/45.
pub(crate) const SPLIT_LAYOUT: TabLayout = TabLayout {
    list: ListSize::Percent(55),
    ..TabLayout::DEFAULT
};

/// A list + detail tab that splits its body with `ctx.split` and draws each pane as a kit
/// pane, as every list + detail tab does (MOD-115 M4 E8): focused through `ctx.pane_focus`,
/// in `ctx.accent()`, and its [`key_hint`](Tab::key_hint) as the focused pane's hints.
pub(crate) struct SplitTab {
    pub(crate) id: TabId,
    pub(crate) title: &'static str,
    pub(crate) subtab: Option<&'static str>,
    pub(crate) cursor: usize,
    pub(crate) restored: Vec<TabLoc>,
    /// The stack it resolves through: Backlog's body sub-tab unless a test names another.
    pub(crate) stack: Stack<'static>,
    /// Its focused border's style instead of `ctx.accent()`: [`SENTINEL`], so a border the
    /// shell repainted cannot pass for one the tab drew.
    pub(crate) accent: Option<Style>,
    /// Whether its own panes draw its hints (MOD-115 M4 RV1-M2). Its
    /// [`key_hint`](Tab::key_hint) is `j/k move` either way, so a tab that draws none still
    /// has a hint the shell could paint, and a shell that painted it would show.
    pub(crate) pane_hints: bool,
}

impl SplitTab {
    pub(crate) fn new(id: TabId, title: &'static str) -> Self {
        Self {
            id,
            title,
            subtab: None,
            cursor: 0,
            restored: Vec::new(),
            stack: views::BACKLOG_BODY,
            accent: None,
            pane_hints: true,
        }
    }
}

impl Tab for SplitTab {
    fn id(&self) -> TabId {
        self.id
    }
    fn title(&self) -> &str {
        self.title
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        if !key.modifiers.is_empty() {
            return Handled::Pass;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.cursor += 1;
                Handled::Consumed
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.cursor = self.cursor.saturating_sub(1);
                Handled::Consumed
            }
            KeyCode::Char('l') => {
                self.subtab = Some(match self.subtab {
                    Some("runs") => "body",
                    _ => "runs",
                });
                Handled::Consumed
            }
            _ => Handled::Pass,
        }
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let areas = ctx.split(area, SPLIT_LAYOUT);
        let accent = self.accent.unwrap_or_else(|| ctx.accent());
        let pane = |title, id| {
            let pane = Pane::new(title).focus(ctx.pane_focus(id)).accent(accent);
            match self.key_hint(0, ctx).filter(|_| self.pane_hints) {
                Some(hints) => pane.hints(hints),
                None => pane,
            }
        };
        if let Some(list) = areas.list {
            pane("List", PaneId::List).render(frame, list, ctx.theme);
        }
        if !areas.detail.is_empty() {
            pane("Detail", PaneId::Detail).render(frame, areas.detail, ctx.theme);
        }
    }
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack)
    }
    fn key_hint(&self, _width: u16, _ctx: &Ctx<'_>) -> Option<Line<'static>> {
        Some(Line::from("j/k move"))
    }
    fn panes(&self) -> Panes {
        Panes::ListDetail(SPLIT_LAYOUT)
    }
    fn location(&self) -> TabLoc {
        TabLoc {
            subtab: self.subtab,
            subtab_title: self.subtab.map(|id| {
                if id == "runs" {
                    "Runs".to_owned()
                } else {
                    "Body".to_owned()
                }
            }),
            cursor: Some(self.cursor.to_string()),
        }
    }
    fn restore(&mut self, loc: &TabLoc, _ctx: &mut Ctx<'_>) -> bool {
        self.restored.push(loc.clone());
        self.subtab = loc.subtab;
        self.cursor = loc
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        true
    }
}

/// A shell with the double registered, about off.
pub(crate) fn split_app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    app.register_tab(Box::new(SplitTab::new(SPLIT, "Backlog")));
    app
}

pub(crate) fn draw(app: &mut App, width: u16, height: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
    term.draw(|frame| app.render(frame)).expect("draws");
    term.backend().buffer().clone()
}

pub(crate) fn row(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
}

pub(crate) fn press(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.on_key(KeyEvent::new(code, mods));
}

fn claim(app: &App) -> (Rect, crate::ui::shell::PaneAreas) {
    let (tab, region, areas) = app.last_claim.expect("the double claimed its panes");
    assert_eq!(tab, SPLIT);
    (region, areas)
}

/// D3: the focused pane's border takes the tab accent, the other the faint border role;
/// with no focus set the list is focused (B7).
#[test]
fn the_focused_pane_has_the_tab_accent_and_the_other_the_faint_border() {
    for theme in [Theme::default(), Theme::monochrome()] {
        let mut app = split_app();
        app.theme = theme;
        let buf = draw(&mut app, 100, 30);
        let (_, areas) = claim(&app);
        let list = areas.list.expect("the list is shown");
        let accent = theme.tab_accent(SPLIT.0);
        assert_eq!(buf[(list.x, list.y)].fg, accent.fg.unwrap_or_default());
        assert_eq!(buf[(list.x, list.y)].modifier, accent.add_modifier);
        let detail = areas.detail;
        assert_eq!(
            buf[(detail.x, detail.y)].fg,
            theme.border_faint.fg.unwrap_or_default()
        );
        assert_eq!(
            buf[(detail.x, detail.y)].modifier,
            theme.border_faint.add_modifier
        );
        app.focus.insert(SPLIT, PaneId::Detail);
        let buf = draw(&mut app, 100, 30);
        assert_eq!(buf[(detail.x, detail.y)].fg, accent.fg.unwrap_or_default());
        assert_eq!(buf[(detail.x, detail.y)].modifier, accent.add_modifier);
        assert_eq!(
            buf[(list.x, list.y)].modifier,
            theme.border_faint.add_modifier
        );
    }
}

/// §6.4: the hints go on the focused pane's bottom border; with the list focused that is
/// the body's row from its left edge, as the M1 adapter drew them.
#[test]
fn the_hints_follow_the_focused_pane() {
    let mut app = split_app();
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let bottom = areas.detail.bottom() - 1;
    assert!(
        row(&buf, bottom).starts_with("\u{2570}\u{2500}j/k move"),
        "{}",
        row(&buf, bottom)
    );
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    let text = row(&buf, bottom);
    let at = usize::from(areas.detail.x);
    let cells: Vec<&str> = (0..buf.area.width)
        .map(|x| buf[(x, bottom)].symbol())
        .collect();
    assert_eq!(cells[at + 2..at + 10].concat(), "j/k move", "{text}");
    assert!(!cells[..at].concat().contains("j/k"), "{text}");
}

/// R-TUI-12, carried finding 2: a hidden list leaves its note on the detail's bottom border,
/// right-aligned, painted after the hints with a rule cell between them.
#[test]
fn a_hidden_list_says_how_to_bring_it_back_beside_the_hints() {
    let mut app = split_app();
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            list_on: false,
            ..SPLIT_LAYOUT
        },
    );
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    assert_eq!(areas.list, None);
    let text = row(&buf, areas.detail.bottom() - 1);
    assert!(text.starts_with("\u{2570}\u{2500}j/k move"), "{text}");
    assert!(
        text.ends_with("F2 show list \u{b7} p layouts\u{2500}\u{256f}"),
        "{text}"
    );
    // Where the note's run is cut short by the hints, it is clipped with an ellipsis and
    // exactly one rule cell parts the last hint glyph from it: the hints are painted first,
    // whole, and the note after them.
    let buf = draw(&mut app, 30, 12);
    let (_, areas) = claim(&app);
    let bottom = areas.detail.bottom() - 1;
    let text = row(&buf, bottom);
    let at = usize::from(areas.detail.x);
    let cells: Vec<&str> = (0..buf.area.width)
        .map(|x| buf[(x, bottom)].symbol())
        .collect();
    assert_eq!(cells[at + 2..at + 10].concat(), "j/k move", "{text}");
    assert_eq!(cells[at + 10], "\u{2500}", "one rule cell: {text}");
    assert_eq!(cells[at + 11], "F", "the note starts after it: {text}");
    let right = at + usize::from(areas.detail.width);
    assert_eq!(
        cells[right - 3..right].concat(),
        "\u{2026}\u{2500}\u{256f}",
        "the note is clipped: {text}"
    );
}

/// R-TUI-12 with D-1: the note names only keys that reach their act. In Backlog > Runs `p`
/// is `runs.promote`, so the note does not offer it for the layouts.
#[test]
fn a_hidden_note_leaves_out_a_key_a_narrower_act_takes() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    let mut runs = SplitTab::new(SPLIT, "Backlog");
    runs.stack = views::RUNS_BROWSE;
    app.register_tab(Box::new(runs));
    let p = crate::keys::KeyChord::new(KeyCode::Char('p'), KeyModifiers::NONE);
    assert_eq!(
        app.keys.actions(views::RUNS_BROWSE, p).first(),
        Some(&crate::keys::Act::RunsPromote)
    );
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            list_on: false,
            ..SPLIT_LAYOUT
        },
    );
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let text = row(&buf, areas.detail.bottom() - 1);
    assert!(text.ends_with("F2 show list\u{2500}\u{256f}"), "{text}");
    assert!(!text.contains("layouts"), "{text}");
}

/// Carried finding 3: a zoomed list leaves the detail 0x0; the note goes on the zoomed pane.
#[test]
fn a_zoomed_list_carries_the_unzoom_note() {
    let mut app = split_app();
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            zoom: true,
            ..SPLIT_LAYOUT
        },
    );
    // The list zoomed from the list (an unset focus is the detail when zoomed, RV2 M2).
    app.focus.insert(SPLIT, PaneId::List);
    let buf = draw(&mut app, 100, 30);
    let (region, areas) = claim(&app);
    assert_eq!(areas.list, Some(region));
    assert!(areas.detail.is_empty());
    let text = row(&buf, region.bottom() - 1);
    assert!(text.ends_with("z unzoom\u{2500}\u{256f}"), "{text}");
}

/// MOD-122 M3 D8: the shell draws its activity panel in the pane: the empty state before
/// any event, then the rows a read brought, under the panel's title.
#[test]
fn the_shell_draws_the_activity_panel() {
    let mut app = activity_app();
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let activity = areas.activity.expect("the preset shows the activity pane");
    assert!(
        row(&buf, activity.y).contains(" Activity \u{b7} all workspaces "),
        "{}",
        row(&buf, activity.y)
    );
    let inside: String = (activity.y..activity.bottom())
        .map(|y| row(&buf, y))
        .collect();
    assert!(inside.contains("No activity yet."), "{inside}");
    assert!(!inside.contains("Activity appears here"), "{inside}");

    app.activity.merge(
        ActivityPage {
            events: vec![activity_event(1)],
            pinned: Vec::new(),
        },
        Vec::new(),
    );
    let buf = draw(&mut app, 100, 30);
    let inside: String = (activity.y..activity.bottom())
        .map(|y| row(&buf, y))
        .collect();
    assert!(inside.contains("MOD-1"), "{inside}");
}

/// A [`split_app`] laid out with the activity pane.
fn activity_app() -> App {
    let mut app = split_app();
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            preset: Preset::IdeActivity,
            ..SPLIT_LAYOUT
        },
    );
    app
}

/// Event `id`: a run of `MOD-<id>` started, in no workspace the shell is in.
fn activity_event(id: i64) -> ActivityEvent {
    ActivityEvent {
        id,
        at: htui_core::fixtures::demo_at(0, 0),
        kind: ActivityKind::RunStarted,
        workspace: None,
        project: None,
        project_slug: "p".to_owned(),
        item: None,
        item_key: Some(format!("MOD-{id}")),
        run: None,
        chat: false,
        step: None,
        step_name: None,
        permission: None,
        text: String::new(),
    }
}

/// The double's list cursor, as its location says it.
fn tab_cursor(app: &App) -> Option<String> {
    app.tabs.active().and_then(|tab| tab.location().cursor)
}

/// MOD-122 M3 D10 (blueprint F8): while the focused activity pane holds the keys, they
/// resolve through `ACTIVITY_BROWSE` and the tab never sees one: `j` does not move its list,
/// `f` cycles the panel's filter. Focused elsewhere, the tab has them back.
#[test]
fn the_focused_activity_pane_holds_the_keys() {
    let mut app = activity_app();
    let _ = draw(&mut app, 100, 30);
    app.focus.insert(SPLIT, PaneId::Activity);
    assert_eq!(app.active_stack(), Some(views::ACTIVITY_BROWSE));
    press(&mut app, KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(tab_cursor(&app).as_deref(), Some("0"), "the tab saw no key");
    press(&mut app, KeyCode::Char('f'), KeyModifiers::NONE);
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let activity = areas.activity.expect("shown");
    assert!(
        row(&buf, activity.y).contains(" Activity \u{b7} needs you "),
        "{}",
        row(&buf, activity.y)
    );

    app.focus.insert(SPLIT, PaneId::List);
    assert_eq!(app.active_stack(), Some(views::BACKLOG_BODY));
    press(&mut app, KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(tab_cursor(&app).as_deref(), Some("1"), "the list's again");
}

/// MOD-122 M3 D10 (the T7 repair): a tab whose open modal form holds its keys keeps them
/// though the activity pane is focused: a typed key reaches the form.
#[test]
fn an_open_modal_form_keeps_the_keys_over_the_focused_activity_pane() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    let mut tab = SplitTab::new(SPLIT, "Backlog");
    tab.stack = views::CAPTURE;
    app.register_tab(Box::new(tab));
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            preset: Preset::IdeActivity,
            ..SPLIT_LAYOUT
        },
    );
    let _ = draw(&mut app, 100, 30);
    app.focus.insert(SPLIT, PaneId::Activity);
    assert_eq!(app.active_stack(), Some(views::CAPTURE));
    press(&mut app, KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(tab_cursor(&app).as_deref(), Some("1"), "the form took it");
}

/// What [`SplitTab::accent`] names for a test: a colour no border role or tab accent uses.
const SENTINEL: Style = Style::new().fg(Color::Red);

/// A shell with a [`SplitTab`] that draws its focused border in [`SENTINEL`] and no hints on
/// its panes though it has keys to hint (`key_hint` is `j/k move`, RV1-M2), about off: what the
/// shell paints over its panes, its hint included, shows.
fn sentinel_app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    let mut tab = SplitTab::new(SPLIT, "Backlog");
    tab.accent = Some(SENTINEL);
    tab.pane_hints = false;
    app.register_tab(Box::new(tab));
    app
}

/// The rows of `buf` that contain `text`.
fn rows_with(buf: &Buffer, text: &str) -> Vec<u16> {
    (0..buf.area.height)
        .filter(|y| row(buf, *y).contains(text))
        .collect()
}

/// The bottom border of the pane drawn in `rect`, its own cells only.
fn pane_bottom(buf: &Buffer, rect: Rect) -> String {
    let y = rect.bottom() - 1;
    (rect.x..rect.right())
        .map(|x| buf[(x, y)].symbol())
        .collect()
}

/// M3 D1, M4 E8: the shell does not restyle a tab's borders: the focused pane keeps the
/// tab's own accent, the other the faint role the kit gave it.
#[test]
fn the_shell_keeps_a_tabs_own_borders() {
    let theme = Theme::default();
    assert_ne!(
        theme.tab_accent(SPLIT.0),
        SENTINEL,
        "the sentinel is not the accent"
    );
    let mut app = sentinel_app();
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let list = areas.list.expect("the list is shown");
    let detail = areas.detail;
    let red = SENTINEL.fg.unwrap_or_default();
    let faint = theme.border_faint.fg.unwrap_or_default();
    assert_eq!(buf[(list.x, list.y)].fg, red);
    assert_eq!(buf[(detail.x, detail.y)].fg, faint);
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    assert_eq!(buf[(detail.x, detail.y)].fg, red);
    assert_eq!(buf[(list.x, list.y)].fg, faint);
}

/// M3 D1, M4 E8: the shell paints no hint of its own over a tab's panes, whichever pane is
/// focused: a tab whose panes draw no hints shows none though it has keys to hint (RV1-M2),
/// and one whose panes draw them shows them once, on its focused pane. The activity pane is
/// the shell's, so the shell hints there, and there only: the panel's hints (MOD-122 M3).
#[test]
fn the_shell_paints_no_hint_over_a_tabs_panes() {
    let mut app = sentinel_app();
    for focus in [PaneId::List, PaneId::Detail] {
        app.focus.insert(SPLIT, focus);
        let buf = draw(&mut app, 100, 30);
        assert!(rows_with(&buf, "j/k move").is_empty(), "{focus:?}");
    }
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            preset: Preset::IdeActivity,
            ..SPLIT_LAYOUT
        },
    );
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    assert!(
        rows_with(&buf, "j/k move").is_empty(),
        "detail, activity shown"
    );
    app.focus.insert(SPLIT, PaneId::Activity);
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let activity = areas.activity.expect("the preset shows the activity pane");
    assert_eq!(
        rows_with(&buf, "j/k move"),
        [activity.bottom() - 1],
        "the shell's own pane"
    );
    assert_eq!(
        rows_with(&buf, "Enter open"),
        [activity.bottom() - 1],
        "the panel's hints, not the tab's"
    );

    let mut app = split_app();
    for focus in [PaneId::List, PaneId::Detail] {
        app.focus.insert(SPLIT, focus);
        let buf = draw(&mut app, 100, 30);
        let rows = rows_with(&buf, "j/k move");
        assert_eq!(rows.len(), 1, "{focus:?}");
        assert_eq!(
            row(&buf, rows[0]).matches("j/k move").count(),
            1,
            "{focus:?}"
        );
    }
}

/// M3 D1 (T3 repair 1): an overlay holds the keys, so a tab under it is handed no focused
/// pane (and a kit pane draws no hints unfocused), as the M2 adapter painted no hint under
/// one; closing it gives the focus back.
#[test]
fn under_an_overlay_a_tab_draws_no_focused_pane() {
    use crate::ui::overlay::WaitingList;

    let theme = Theme::default();
    let mut app = sentinel_app();
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let list = areas.list.expect("the list is shown");
    let red = SENTINEL.fg.unwrap_or_default();
    let faint = theme.border_faint.fg.unwrap_or_default();
    app.push_overlay(Box::new(WaitingList::new()));
    let buf = draw(&mut app, 100, 30);
    assert_eq!(
        buf[(list.x, list.y)].fg,
        faint,
        "unfocused under the overlay"
    );
    assert_eq!(buf[(areas.detail.x, areas.detail.y)].fg, faint);
    app.overlays.clear();
    let buf = draw(&mut app, 100, 30);
    assert_eq!(buf[(list.x, list.y)].fg, red, "focused again");

    let mut app = split_app();
    let buf = draw(&mut app, 100, 30);
    assert!(
        pane_bottom(&buf, list).contains("j/k move"),
        "the focused list's"
    );
    app.push_overlay(Box::new(WaitingList::new()));
    let buf = draw(&mut app, 100, 30);
    for pane in [list, areas.detail] {
        assert!(
            !pane_bottom(&buf, pane).contains("j/k move"),
            "no hint under it"
        );
    }
}

/// M3 D1: the hidden-pane note stays the shell's, on the kit pane's rounded bottom border,
/// on a pane with no hints too.
#[test]
fn the_hidden_pane_note_is_painted_on_a_pane_without_hints() {
    let mut app = sentinel_app();
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            list_on: false,
            ..SPLIT_LAYOUT
        },
    );
    app.focus.insert(SPLIT, PaneId::Detail);
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    assert_eq!(areas.list, None);
    let text = row(&buf, areas.detail.bottom() - 1);
    assert!(text.starts_with("\u{2570}\u{2500}"), "{text}");
    assert!(
        text.ends_with("F2 show list \u{b7} p layouts\u{2500}\u{256f}"),
        "{text}"
    );
    assert!(!text.contains("j/k move"), "{text}");
}

/// M3 C2, M4 E8, MOD-122 M3 D8: the activity pane is the shell's panel: drawn unfocused in
/// the faint role, focused in the tab's accent through `Ctx::pane_focus`, and carrying the
/// panel's own hints (`ACTIVITY_BROWSE`'s, not the tab's) when it is the focused pane.
#[test]
fn the_activity_panel_is_the_shells() {
    let theme = Theme::default();
    let mut app = activity_app();
    let buf = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let activity = areas.activity.expect("the preset shows the activity pane");
    assert!(row(&buf, activity.y).contains(" Activity "));
    assert_eq!(
        buf[(activity.x, activity.y)].fg,
        theme.border_faint.fg.unwrap_or_default()
    );
    assert!(
        !pane_bottom(&buf, activity).contains("open"),
        "no hint on the unfocused activity pane"
    );

    app.focus.insert(SPLIT, PaneId::Activity);
    let buf = draw(&mut app, 100, 30);
    let accent = theme.tab_accent(SPLIT.0);
    assert_eq!(
        buf[(activity.x, activity.y)].fg,
        accent.fg.unwrap_or_default()
    );
    let bottom = activity.bottom() - 1;
    assert_eq!(rows_with(&buf, "Enter open"), [bottom]);
    let cells: Vec<&str> = (0..buf.area.width)
        .map(|x| buf[(x, bottom)].symbol())
        .collect();
    let at = usize::from(activity.x);
    assert_eq!(
        cells[at + 2..at + 34].concat(),
        "Enter open \u{b7} f filter \u{b7} j/k move"
    );
    assert!(!cells[..at].concat().contains("open"));

    // Under an overlay the activity pane is not focused either, so it draws no hints.
    app.push_overlay(Box::new(crate::ui::overlay::WaitingList::new()));
    let buf = draw(&mut app, 100, 30);
    assert_eq!(
        buf[(activity.x, activity.y)].fg,
        theme.border_faint.fg.unwrap_or_default()
    );
    assert!(!pane_bottom(&buf, activity).contains("open"));
}

/// A bench context addressed to `origin`, focused on `focus` when one is given.
fn bench_check<R>(origin: Origin, focus: Option<PaneId>, check: impl FnOnce(&Ctx<'_>) -> R) -> R {
    let scope = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    };
    let (top_bar, theme, emit) = (TopBarState::default(), Theme::default(), Emit::default());
    let ctx = Ctx::new(
        &scope,
        &[],
        &top_bar,
        Keys::compiled(),
        &theme,
        origin,
        &emit,
    );
    let ctx = match focus {
        Some(pane) => ctx.with_focus(pane),
        None => ctx,
    };
    check(&ctx)
}

/// M3 D1: a pane is focused when it is the shell's focused pane, so the list on a bench
/// (M2 B7) and whatever the shell keeps under it.
#[test]
fn pane_focus_follows_the_shell_and_defaults_to_the_list() {
    let settings = Origin::Tab(SettingsTab::ID);
    let (list, detail) = bench_check(settings.clone(), None, |ctx| {
        (ctx.pane_focus(PaneId::List), ctx.pane_focus(PaneId::Detail))
    });
    assert_eq!((list, detail), (Focus::Focused, Focus::Unfocused));
    let (list, detail) = bench_check(settings, Some(PaneId::Detail), |ctx| {
        (ctx.pane_focus(PaneId::List), ctx.pane_focus(PaneId::Detail))
    });
    assert_eq!((list, detail), (Focus::Unfocused, Focus::Focused));

    let mut app = split_app();
    let _ = draw(&mut app, 100, 30);
    let both = |app: &App| {
        let ctx = app.tab_ctx(app.tabs.active().expect("a tab"));
        (ctx.pane_focus(PaneId::List), ctx.pane_focus(PaneId::Detail))
    };
    assert_eq!(both(&app), (Focus::Focused, Focus::Unfocused));
    app.focus.insert(SPLIT, PaneId::Detail);
    assert_eq!(both(&app), (Focus::Unfocused, Focus::Focused));
}

/// M3 D1: the accent is the addressed tab's; an overlay's context keeps the focus accent.
#[test]
fn accent_is_the_addressed_tabs() {
    let theme = Theme::default();
    let app = split_app();
    let shell = app.tab_ctx(app.tabs.active().expect("a tab")).accent();
    assert_eq!(shell, theme.tab_accent(SPLIT.0));
    let settings = bench_check(Origin::Tab(SettingsTab::ID), None, |ctx| ctx.accent());
    assert_eq!(settings, theme.tab_accent(SettingsTab::ID.0));
    let overlay = bench_check(Origin::Overlay(AbortConfirm::ID), None, |ctx| ctx.accent());
    assert_eq!(overlay, theme.accent);
    // RV1 L3: the shell's own context keeps it too.
    let shell_own = bench_check(Origin::App, None, |ctx| ctx.accent());
    assert_eq!(shell_own, theme.accent);
}

fn focused(app: &App) -> PaneId {
    app.focus_of(app.tabs.active().expect("a tab"))
}

fn layout(app: &App) -> TabLayout {
    app.layout_of(app.tabs.active().expect("a tab"))
        .expect("a list + detail tab")
}

/// D3: the pane keys cycle the panes the last frame showed, wrapping; on a single-pane tab
/// they do nothing.
#[test]
fn the_pane_keys_cycle_the_visible_panes_and_do_nothing_on_a_single_pane_tab() {
    let mut app = split_app();
    let _ = draw(&mut app, 100, 30);
    assert_eq!(focused(&app), PaneId::List);
    press(&mut app, KeyCode::Right, KeyModifiers::CONTROL);
    assert_eq!(focused(&app), PaneId::Detail);
    press(&mut app, KeyCode::Right, KeyModifiers::CONTROL);
    assert_eq!(focused(&app), PaneId::List, "it wraps");
    press(&mut app, KeyCode::Left, KeyModifiers::CONTROL);
    assert_eq!(focused(&app), PaneId::Detail);

    let (tx, _rx) = mpsc::unbounded_channel();
    let mut chat = App::new(tx);
    chat.register_tab(Box::new(crate::ui::tabs::ChatTab::new()));
    let _ = draw(&mut chat, 100, 30);
    press(&mut chat, KeyCode::Right, KeyModifiers::CONTROL);
    assert!(chat.focus.is_empty(), "{:?}", chat.focus);
    assert_eq!(focused(&chat), PaneId::Detail);
}

/// D4, the headline flip: `Tab`/`BackTab` move the pane focus on a list + detail tab, and
/// on Settings (a single-pane tab) they do nothing: no focus, and no tab change either.
#[test]
fn tab_moves_the_panes_and_does_nothing_on_settings() {
    let mut app = split_app();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(focused(&app), PaneId::Detail);
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(focused(&app), PaneId::List, "it wraps");
    press(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(focused(&app), PaneId::Detail);
    assert_eq!(app.tabs.active_id(), Some(SPLIT), "no tab change");

    let (tx, _rx) = mpsc::unbounded_channel();
    let mut settings = App::new(tx);
    settings.register_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        crate::ui::tabs::settings::QdrantSection::new(),
    )])));
    settings.register_tab(Box::new(SplitTab::new(SPLIT, "Backlog")));
    let _ = draw(&mut settings, 100, 30);
    let before = settings.tabs.active_id();
    press(&mut settings, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut settings, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(settings.tabs.active_id(), before, "Tab moves no tab");
    assert!(settings.focus.is_empty(), "{:?}", settings.focus);
}

/// D5 with D3: back to a place whose pane the layout has since hidden focuses the detail,
/// not the hidden pane.
#[test]
fn back_never_focuses_a_pane_the_layout_hides() {
    let mut app = split_app();
    let _ = draw(&mut app, 100, 30);
    assert_eq!(focused(&app), PaneId::List);
    press(&mut app, KeyCode::F(2), KeyModifiers::NONE);
    assert_eq!(focused(&app), PaneId::Detail);
    assert!(
        app.history.peek_back().is_some(),
        "the focus move is a place"
    );
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    assert_eq!(areas.list, None, "the list stays hidden");
    assert_eq!(focused(&app), PaneId::Detail);
}

/// D2, D1: the layout keys change the active tab's layout and save it the moment it changes;
/// a pane the change hides gives the focus to the detail.
#[test]
fn the_layout_keys_change_the_layout_save_it_and_move_focus_off_a_hidden_pane() {
    use crate::ui::state_file::UiStore;

    let store = UiStore::memory();
    let mut app = split_app();
    app.ui_store = store.clone();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Char('>'), KeyModifiers::NONE);
    assert_eq!(layout(&app).list, ListSize::Percent(60));
    assert_eq!(
        store.load().state.layouts.get(SPLIT.0).map(|l| l.list),
        Some(ListSize::Percent(60)),
        "saved at once"
    );
    press(&mut app, KeyCode::Char('<'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('<'), KeyModifiers::NONE);
    assert_eq!(layout(&app).list, ListSize::Percent(50));
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(layout(&app).zoom);
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(!layout(&app).zoom);
    press(&mut app, KeyCode::Char('p'), KeyModifiers::NONE);
    assert_eq!(layout(&app).preset, Preset::IdeActivity);
    press(&mut app, KeyCode::Down, KeyModifiers::CONTROL);
    assert_eq!(
        layout(&app).activity_pct,
        35,
        "ctrl-down grows the activity pane"
    );
    press(&mut app, KeyCode::Up, KeyModifiers::CONTROL);
    assert_eq!(layout(&app).activity_pct, 30);
    press(&mut app, KeyCode::Char('2'), KeyModifiers::ALT);
    assert!(!layout(&app).activity_on, "alt-2 hides the activity pane");
    assert_eq!(focused(&app), PaneId::List);
    press(&mut app, KeyCode::F(2), KeyModifiers::NONE);
    assert!(!layout(&app).list_on);
    assert_eq!(
        focused(&app),
        PaneId::Detail,
        "the hidden list loses the focus"
    );
    assert_eq!(store.load().state.layouts.get(SPLIT.0), Some(&layout(&app)));
}

/// D1, the plan's acceptance: the layout and the about panel survive a restart: change both,
/// drop the shell, build another over the same store, and both are as they were left.
#[test]
fn the_layout_and_the_about_panel_survive_a_restart() {
    use crate::ui::state_file::UiStore;

    let store = UiStore::memory();
    let mut app = split_app();
    app.apply_ui_state(store.load().state);
    app.ui_store = store.clone();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Char('>'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(!app.about_visible);
    press(&mut app, KeyCode::F(9), KeyModifiers::NONE);
    assert!(app.about_visible);
    press(&mut app, KeyCode::F(9), KeyModifiers::NONE);
    let left = layout(&app);
    drop(app);

    let (tx, _rx) = mpsc::unbounded_channel();
    let mut again = App::new(tx);
    assert!(again.about_visible, "a first launch shows the about panel");
    let loaded = store.load();
    assert_eq!(loaded.notice, None);
    again.apply_ui_state(loaded.state);
    again.ui_store = store;
    again.register_tab(Box::new(SplitTab::new(SPLIT, "Backlog")));
    assert_eq!(layout(&again), left);
    assert_eq!(left.list, ListSize::Percent(60));
    assert!(left.zoom);
    assert!(!again.about_visible, "the about panel stays off");
}

/// MOD-116 M1 D11: `land_on` focuses a tab and issues its requests, and records no history
/// place, outside an `update` (`register_all`) and inside one (the first workspace list);
/// an id nothing registered is a no-op.
#[test]
fn land_on_records_no_history_place() {
    const OTHER: TabId = TabId("other");
    let mut app = split_app();
    app.register_tab(Box::new(SplitTab::new(OTHER, "Other")));
    assert_eq!(app.tabs.active_id(), Some(SPLIT));
    app.land_on(OTHER);
    assert_eq!(app.tabs.active_id(), Some(OTHER));
    assert!(app.history.peek_back().is_none(), "no place recorded");
    app.recorded(|app| app.land_on(SPLIT));
    assert_eq!(app.tabs.active_id(), Some(SPLIT));
    assert!(
        app.history.peek_back().is_none(),
        "none inside an update either"
    );
    app.land_on(TabId("nowhere"));
    assert_eq!(app.tabs.active_id(), Some(SPLIT));
    // The next real move is recorded as ever.
    app.update(crate::app::Action::Tab(crate::app::TabAction::Focus(OTHER)));
    assert!(
        app.history.peek_back().is_some(),
        "a later move is recorded"
    );
}

/// MOD-116 M1 D12: the workspace entered last survives a restart: enter one, drop the shell,
/// build another over the same store, and its UI state names it.
#[test]
fn the_last_workspace_survives_a_restart() {
    use crate::ui::state_file::UiStore;
    use htui_core::model::WorkspaceSummary;

    let store = UiStore::memory();
    let mut app = split_app();
    app.apply_ui_state(store.load().state);
    app.ui_store = store.clone();
    let id = WorkspaceId::new();
    app.update(crate::app::Action::SetScope {
        workspace: WorkspaceSummary {
            workspace_id: id,
            slug: "platform".to_owned(),
            name: "Platform".to_owned(),
            projects: Vec::new(),
        },
    });
    drop(app);

    let (tx, _rx) = mpsc::unbounded_channel();
    let mut again = App::new(tx);
    let loaded = store.load();
    assert_eq!(loaded.notice, None);
    again.apply_ui_state(loaded.state);
    assert_eq!(again.ui.last_workspace, Some(id));
}

/// RV2 H1, D1: a layout key saves through the background writer the moment it changes,
/// and quitting (`flush_ui_state`, before the shell is dropped) writes the last state.
#[test]
fn quitting_flushes_the_last_layout_the_background_writer_was_handed() {
    use crate::ui::state_file::{FILE_NAME, UiStore};

    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join(FILE_NAME);
    let mut app = split_app();
    app.ui_store = UiStore::File(path.clone()).background();
    let _ = draw(&mut app, 100, 30);
    for _ in 0..4 {
        press(&mut app, KeyCode::Char('>'), KeyModifiers::NONE);
    }
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    let left = layout(&app);
    assert_eq!(app.flush_ui_state(), Ok(()));
    assert_eq!(
        UiStore::File(path).load().state.layouts.get(SPLIT.0),
        Some(&left)
    );
    assert_eq!(app.status, None);
}

/// RV2 H1: dropping the shell (htui's exit) writes a state still pending.
#[test]
fn dropping_the_shell_writes_the_state_still_pending() {
    use crate::ui::state_file::{FILE_NAME, UiStore};

    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join(FILE_NAME);
    let mut app = split_app();
    app.ui_store = UiStore::File(path.clone()).background();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Char('>'), KeyModifiers::NONE);
    let left = layout(&app);
    drop(app);
    assert_eq!(
        UiStore::File(path).load().state.layouts.get(SPLIT.0),
        Some(&left)
    );
}

/// RV2 H1: a save the background writer could not make comes back as the header flash on
/// the next tick (it is not known when the key returns).
#[test]
fn a_background_save_that_failed_flashes_on_the_next_tick() {
    use crate::ui::state_file::{FILE_NAME, UiStore};

    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join(FILE_NAME);
    std::fs::create_dir(&path).expect("a directory where the file goes");
    let store = UiStore::File(path.clone()).background();
    let mut app = split_app();
    app.ui_store = store.clone();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Char('>'), KeyModifiers::NONE);
    store.settle();
    app.dirty = false;
    app.update(crate::app::Action::Tick);
    let status = app.status.clone().expect("the failure is flashed");
    assert!(
        status.starts_with(&format!("cannot save {}: ", path.display())),
        "{status}"
    );
    assert!(app.dirty, "the flash is drawn");
    app.status = None;
    app.update(crate::app::Action::Tick);
    assert_eq!(app.status, None, "once");
}

/// RV2 M2 (D1, D2): a restart with the detail zoomed brings the detail back zoomed, not the
/// list: the focus is not saved, and an unset focus resolves to the detail when zoom is on.
#[test]
fn a_restart_with_zoom_on_zooms_the_detail_again() {
    use crate::ui::state_file::UiStore;

    let store = UiStore::memory();
    let mut app = split_app();
    app.ui_store = store.clone();
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(focused(&app), PaneId::Detail);
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    let _ = draw(&mut app, 100, 30);
    let (_, zoomed) = claim(&app);
    assert_eq!(zoomed.list, None, "the detail is zoomed");
    drop(app);

    let mut again = split_app();
    again.apply_ui_state(store.load().state);
    again.ui_store = store;
    assert_eq!(focused(&again), PaneId::Detail, "at load");
    let _ = draw(&mut again, 100, 30);
    let (_, restored) = claim(&again);
    assert_eq!(restored, zoomed, "the detail comes back zoomed");
}

/// A list + detail tab whose own gesture wants the mouse, counting the calls to
/// [`Tab::location`] (RV2 M3: the history's cost).
struct Located(std::rc::Rc<std::cell::Cell<usize>>);

impl Tab for Located {
    fn id(&self) -> TabId {
        TabId("located")
    }
    fn title(&self) -> &str {
        "Located"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn panes(&self) -> Panes {
        Panes::ListDetail(SPLIT_LAYOUT)
    }
    fn wants_mouse(&self) -> bool {
        true
    }
    fn location(&self) -> TabLoc {
        self.0.set(self.0.get() + 1);
        TabLoc::default()
    }
}

/// RV2 M3 (§8): a dropped mouse event (motion, the horizontal wheel, one while capture is
/// off) and a tick build no history place: `Tab::location` is not called.
#[test]
fn a_dropped_mouse_event_and_a_tick_build_no_history_place() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    app.register_tab(Box::new(Located(calls.clone())));
    let _ = draw(&mut app, 100, 30);
    assert!(app.wants_mouse());
    let at = |kind| MouseEvent {
        kind,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    calls.set(0);
    app.on_mouse(at(MouseEventKind::Moved));
    app.on_mouse(at(MouseEventKind::ScrollLeft));
    app.on_mouse(at(MouseEventKind::ScrollRight));
    app.update(crate::app::Action::Tick);
    app.help_visible = true;
    assert!(!app.wants_mouse());
    app.on_mouse(at(MouseEventKind::ScrollDown));
    assert_eq!(calls.get(), 0, "no place was built");
    app.help_visible = false;
    app.on_mouse(at(MouseEventKind::ScrollDown));
    assert!(
        calls.get() > 0,
        "a mouse event that is handled is still recorded"
    );
}

/// D5: a tab change is a new place, a cursor move is not; back returns to the place left,
/// cursor included, and forward to where back was pressed.
#[test]
fn back_and_forward_return_to_the_places_left_cursor_included() {
    let mut app = split_app();
    app.register_tab(Box::new(SplitTab::new(
        TabId("requirements"),
        "Requirements",
    )));
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Char('j'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('j'), KeyModifiers::NONE);
    assert!(
        app.history.peek_back().is_none(),
        "a cursor move is not recorded"
    );
    press(&mut app, KeyCode::Char('2'), KeyModifiers::NONE);
    assert_eq!(app.tabs.active_id(), Some(TabId("requirements")));
    let back = app.history.peek_back().expect("the tab change is recorded");
    assert_eq!(back.label, "Backlog \u{b7} list");
    assert_eq!(back.at.cursor.as_deref(), Some("2"));
    press(&mut app, KeyCode::Char('l'), KeyModifiers::NONE);
    assert_eq!(
        app.history.peek_back().map(|loc| loc.label.as_str()),
        Some("Requirements \u{b7} list"),
        "a sub-tab change is a new place"
    );
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(app.tabs.active_id(), Some(TabId("requirements")));
    assert_eq!(app.here().map(|loc| loc.at.subtab), Some(None));
    assert!(app.history.can_forward());
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(app.tabs.active_id(), Some(SPLIT));
    assert_eq!(
        app.here().and_then(|loc| loc.at.cursor),
        Some("2".to_owned()),
        "the cursor comes back"
    );
    assert!(app.history.peek_back().is_none());
    press(&mut app, KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(app.tabs.active_id(), Some(TabId("requirements")));
    press(&mut app, KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(app.here().and_then(|loc| loc.at.subtab), Some("runs"));
    assert!(!app.history.can_forward());
    // A pane move is a new place too, and a new place drops the forward stack.
    press(&mut app, KeyCode::Left, KeyModifiers::ALT);
    assert!(app.history.can_forward());
    let _ = draw(&mut app, 100, 30);
    press(&mut app, KeyCode::Right, KeyModifiers::CONTROL);
    assert!(!app.history.can_forward());
    assert_eq!(
        app.history.peek_back().map(|loc| loc.label.as_str()),
        Some("Requirements \u{b7} list")
    );
}

/// Registers the leave dialog, as `register_all` does.
pub(crate) fn leavable(app: &mut App) {
    use crate::ui::overlay::LeaveDialog;
    app.overlay_factories
        .register(LeaveDialog::ID, || Box::new(LeaveDialog::new()));
    app.leave_overlay = Some(LeaveDialog::ID);
}

/// A tab whose mode captures text and passes every key, as a form whose field passes a
/// chord does.
struct Capturing;

impl Tab for Capturing {
    fn id(&self) -> TabId {
        TabId("capturing")
    }
    fn title(&self) -> &str {
        "Capturing"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::CAPTURE)
    }
}

/// A capturing tab that records each key it is handed with the chord its `Ctx` says was
/// pressed (MOD-115 M2 RV1 M).
struct Pressing(std::rc::Rc<std::cell::RefCell<Vec<(KeyEvent, crate::keys::KeyChord)>>>);

impl Tab for Pressing {
    fn id(&self) -> TabId {
        TabId("pressing")
    }
    fn title(&self) -> &str {
        "Pressing"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        self.0.borrow_mut().push((key, ctx.pressed(&key)));
        // A key the view builds itself is its own chord, whatever the shell delivered.
        let built = KeyEvent::from(KeyCode::Char('x'));
        assert_eq!(
            ctx.pressed(&built),
            crate::keys::KeyChord::from_event(built)
        );
        Handled::Consumed
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::CAPTURE)
    }
}

/// MOD-115 M2 RV1 M: a view is handed the `[field]` translation's canonical event and, on its
/// `Ctx`, the chord the user pressed, so it can resolve its own acts from that chord and never
/// re-resolve the canonical key (`field.left = ["ctrl-b"]` is never `choice.prev`). An
/// untranslated key is its own chord, and a bench's `Ctx` (no shell) reads the key's.
#[test]
fn a_view_is_told_the_chord_pressed_before_the_field_translation() {
    use crate::keys::KeyChord;
    use std::cell::RefCell;
    use std::rc::Rc;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(Pressing(Rc::clone(&seen))));
    app.keys = crate::keys::load_str("version = 2\n[field]\nleft = [\"ctrl-b\"]\n")
        .expect("the keys load");
    press(&mut app, KeyCode::Char('b'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
    let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
    assert_eq!(
        *seen.borrow(),
        [
            (KeyEvent::from(KeyCode::Left), chord("ctrl-b")),
            (KeyEvent::from(KeyCode::Char('a')), chord("a")),
        ]
    );
    let ctx = app.ctx(Origin::Tab(TabId("pressing")));
    let left = KeyEvent::from(KeyCode::Left);
    assert_eq!(ctx.pressed(&left), chord("left"));
}

/// MOD-115 M2 D6, D7, `R-TUI-18`: `ctrl-c` is `global.quit` on every screen: from a tab, from
/// a text field and over every modal overlay it opens the leave dialog, and a second one
/// leaves. `q` opens it too; under it a second `q` opens no second dialog.
#[test]
fn ctrl_c_opens_the_leave_dialog_from_every_screen_and_a_second_leaves() {
    use crate::ui::overlay::{
        AbortConfirm, ConceptsSearch, LeaveDialog, MigrationPrompt, Overlay, QueueOverlay,
        WaitingList,
    };

    type MakeOverlay = fn() -> Box<dyn Overlay>;
    let overlays: Vec<Option<MakeOverlay>> = vec![
        None,
        Some(|| Box::new(ConceptsSearch::new())),
        Some(|| Box::new(WaitingList::new())),
        Some(|| Box::new(QueueOverlay::new())),
        Some(|| Box::new(MigrationPrompt::new())),
        Some(|| Box::new(AbortConfirm::new())),
    ];
    for capturing in [false, true] {
        for overlay in &overlays {
            let mut app = split_app();
            if capturing {
                let (tx, _rx) = mpsc::unbounded_channel();
                app = App::new(tx);
                app.register_tab(Box::new(Capturing));
            }
            leavable(&mut app);
            if let Some(make) = overlay {
                app.push_overlay(make());
            }
            let at = app.overlays.top().map(Overlay::id);
            press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
            assert!(!app.should_quit, "{capturing} {at:?}: asked first");
            assert_eq!(
                app.overlays.top().map(Overlay::id),
                Some(LeaveDialog::ID),
                "{capturing} {at:?}"
            );
            press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
            assert!(app.should_quit, "{capturing} {at:?}: the second leaves");
        }
    }
    let mut app = split_app();
    leavable(&mut app);
    press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
    assert_eq!(app.overlays.top().map(Overlay::id), Some(LeaveDialog::ID));
    press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
    assert_eq!(app.overlays.iter().count(), 1, "no second dialog");
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.overlays.is_empty() && !app.should_quit, "Esc stays");
    press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.should_quit, "Enter leaves");
}

/// D6, D7: from the open chat composer `ctrl-c` opens the leave dialog (the composer passes
/// it, it is no text), and a second one leaves.
#[test]
fn ctrl_c_from_the_chat_composer_asks_then_leaves() {
    use crate::ui::overlay::{LeaveDialog, Overlay};

    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(crate::ui::tabs::ChatTab::new()));
    leavable(&mut app);
    press(&mut app, KeyCode::Char('i'), KeyModifiers::NONE);
    let stack = app.tabs.active().and_then(|tab| tab.key_stack());
    assert!(
        stack.is_some_and(Stack::captures_text),
        "the composer is open"
    );
    press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!app.should_quit, "asked first");
    assert_eq!(app.overlays.top().map(Overlay::id), Some(LeaveDialog::ID));
    press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(app.should_quit, "the second leaves");
}

/// D6: the dialog names the open in-pane edit; without one it reads as nothing live once the
/// counts are known.
#[test]
fn the_leave_dialog_says_nothing_is_running_when_nothing_is() {
    let mut app = split_app();
    leavable(&mut app);
    app.top_bar.waiting = Some(htui_worker::WaitingView::default());
    press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
    let buf = draw(&mut app, 100, 30);
    let text: String = (0..30).map(|y| row(&buf, y)).collect::<Vec<_>>().join("\n");
    assert!(text.contains("Nothing is running. Leave htui?"), "{text}");
    assert!(
        text.contains("Enter  leave") && text.contains("Esc  stay"),
        "{text}"
    );
}

/// §8: the header names the place back, the way forward and the layout, with the keys in
/// force.
#[test]
fn the_header_names_the_way_back_the_way_forward_and_the_layout() {
    let mut app = split_app();
    app.register_tab(Box::new(SplitTab::new(
        TabId("requirements"),
        "Requirements",
    )));
    let header = |app: &mut App| row(&draw(app, 220, 30), 0);
    let text = header(&mut app);
    assert!(text.contains("list+detail"), "{text}");
    assert!(!text.contains("back"), "{text}");
    press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(header(&mut app).contains("list+detail \u{b7} zoom"));
    press(&mut app, KeyCode::Char('2'), KeyModifiers::NONE);
    let text = header(&mut app);
    assert!(
        text.contains("\u{232b} back to Backlog \u{b7} list"),
        "{text}"
    );
    assert!(!text.contains("forward"), "{text}");
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    let text = header(&mut app);
    assert!(text.contains("Alt\u{2192} forward"), "{text}");
    // A rebound key labels the chip; an unbound one drops it.
    app.keys = crate::keys::load_str("version = 2\n[history]\nforward = [\"f7\"]\n")
        .expect("the file loads");
    assert!(header(&mut app).contains("F7 forward"));
    app.keys =
        crate::keys::load_str("version = 2\n[history]\nforward = []\n").expect("the file loads");
    assert!(!header(&mut app).contains("forward"));
}

fn mouse(app: &mut App, kind: crossterm::event::MouseEventKind, column: u16, row: u16) {
    app.on_mouse(crossterm::event::MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

fn down(app: &mut App, x: u16, y: u16) {
    use crossterm::event::{MouseButton, MouseEventKind};
    mouse(app, MouseEventKind::Down(MouseButton::Left), x, y);
}

fn drag_to(app: &mut App, x: u16, y: u16) {
    use crossterm::event::{MouseButton, MouseEventKind};
    mouse(app, MouseEventKind::Drag(MouseButton::Left), x, y);
}

fn up(app: &mut App, x: u16, y: u16) {
    use crossterm::event::{MouseButton, MouseEventKind};
    mouse(app, MouseEventKind::Up(MouseButton::Left), x, y);
}

/// MD8: a list + detail tab turns mouse capture on; a single-pane one (Chat) keeps the
/// terminal's own selection.
#[test]
fn capture_is_on_for_a_list_and_detail_tab_only() {
    let mut app = split_app();
    assert!(app.wants_mouse());
    assert!(app.mouse_capture());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut chat = App::new(tx);
    chat.register_tab(Box::new(crate::ui::tabs::ChatTab::new()));
    assert!(!chat.wants_mouse());
    assert!(!chat.mouse_capture());
}

/// §7: a click in a pane focuses it.
#[test]
fn a_click_focuses_the_pane_under_it() {
    let mut app = split_app();
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    down(&mut app, areas.detail.x + 5, areas.detail.y + 3);
    assert_eq!(focused(&app), PaneId::Detail);
    up(&mut app, areas.detail.x + 5, areas.detail.y + 3);
    let list = areas.list.expect("shown");
    down(&mut app, list.x + 3, list.y + 3);
    assert_eq!(focused(&app), PaneId::List);
}

/// §7, T2 carried finding 1: dragging the list seam moves it with the pointer, from either of
/// its two lines, without a one-cell jump at the grab; the release saves the layout.
#[test]
fn a_seam_drag_follows_the_pointer_from_either_line_and_saves_on_release() {
    use crate::ui::state_file::UiStore;

    for far_line in [false, true] {
        let store = UiStore::memory();
        let mut app = split_app();
        app.ui_store = store.clone();
        let _ = draw(&mut app, 100, 30);
        let (region, areas) = claim(&app);
        let list = areas.list.expect("shown");
        let grab = if far_line {
            areas.detail.x
        } else {
            list.right() - 1
        };
        let y = list.y + 4;
        down(&mut app, grab, y);
        drag_to(&mut app, grab, y);
        let _ = draw(&mut app, 100, 30);
        let (_, still) = claim(&app);
        assert_eq!(still.list, areas.list, "{far_line}: the grab moves nothing");
        drag_to(&mut app, grab + 10, y);
        let _ = draw(&mut app, 100, 30);
        let (_, moved) = claim(&app);
        assert_eq!(
            moved.list.map(|list| list.width),
            Some(list.width + 10),
            "{far_line}: the seam follows the pointer"
        );
        assert_eq!(
            store.load().state.layouts.get(SPLIT.0),
            None,
            "not saved yet"
        );
        up(&mut app, grab + 10, y);
        let saved = store.load().state.layouts.get(SPLIT.0).copied();
        assert_eq!(saved, Some(layout(&app)), "{far_line}: saved on release");
        assert_eq!(focused(&app), PaneId::List, "a seam grab focuses nothing");
        assert_eq!(region.width, 100);
    }
}

/// §7, T2 carried finding 1: the activity seam, stacked, grabbed on the line above it.
#[test]
fn an_activity_seam_grabbed_on_either_line_does_not_jump() {
    let mut app = split_app();
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            preset: Preset::IdeActivity,
            ..SPLIT_LAYOUT
        },
    );
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let activity = areas.activity.expect("shown");
    for grab in [activity.y, activity.y - 1] {
        down(&mut app, activity.x + 30, grab);
        drag_to(&mut app, activity.x + 30, grab);
        let _ = draw(&mut app, 100, 30);
        let (_, after) = claim(&app);
        assert_eq!(
            after.activity,
            Some(activity),
            "{grab}: the grab moves nothing"
        );
        up(&mut app, activity.x + 30, grab);
    }
    down(&mut app, activity.x + 30, activity.y);
    drag_to(&mut app, activity.x + 30, activity.y - 3);
    up(&mut app, activity.x + 30, activity.y - 3);
    assert!(layout(&app).activity_pct > 30, "{:?}", layout(&app));
}

/// D1, §7: a drag that capture going off cuts short (an overlay opens, so its `Up` never
/// reaches the shell) still saves the layout it left on screen.
#[test]
fn a_drag_cut_short_by_an_overlay_is_saved() {
    use crate::ui::state_file::UiStore;

    let store = UiStore::memory();
    let mut app = split_app();
    leavable(&mut app);
    app.ui_store = store.clone();
    assert!(app.mouse_capture());
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let list = areas.list.expect("shown");
    let (grab, y) = (list.right() - 1, list.y + 4);
    down(&mut app, grab, y);
    drag_to(&mut app, grab + 10, y);
    assert_eq!(store.load().state.layouts.get(SPLIT.0), None);
    press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
    assert!(!app.mouse_capture(), "the dialog turns capture off");
    up(&mut app, grab + 10, y);
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(
        store.load().state.layouts.get(SPLIT.0).copied(),
        Some(layout(&app)),
        "the dragged layout is saved"
    );
    assert_ne!(layout(&app).list, SPLIT_LAYOUT.list);
}

/// MD8: with capture on, the wheel over a pane focuses it and moves it as the keymap's
/// `list.down`/`list.up` would (what the terminal's alternate scroll sent before capture).
#[test]
fn the_wheel_moves_the_pane_under_the_pointer() {
    use crossterm::event::MouseEventKind;

    let mut app = split_app();
    assert!(app.mouse_capture());
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let list = areas.list.expect("shown");
    mouse(&mut app, MouseEventKind::ScrollDown, list.x + 3, list.y + 3);
    mouse(&mut app, MouseEventKind::ScrollDown, list.x + 3, list.y + 3);
    mouse(&mut app, MouseEventKind::ScrollUp, list.x + 3, list.y + 3);
    assert_eq!(
        app.here().and_then(|loc| loc.at.cursor).as_deref(),
        Some("1")
    );
    assert_eq!(focused(&app), PaneId::List);
    mouse(
        &mut app,
        MouseEventKind::ScrollDown,
        areas.detail.x + 3,
        areas.detail.y + 3,
    );
    assert_eq!(focused(&app), PaneId::Detail);
    assert_eq!(
        app.here().and_then(|loc| loc.at.cursor).as_deref(),
        Some("2")
    );
    // Outside every pane (the header), the wheel does nothing.
    mouse(&mut app, MouseEventKind::ScrollDown, 1, 0);
    assert_eq!(
        app.here().and_then(|loc| loc.at.cursor).as_deref(),
        Some("2")
    );
}

/// A list + detail tab whose own gesture wants the mouse (as the Runs flow does), counting
/// the losses it is told of.
struct Gesture(std::rc::Rc<std::cell::Cell<usize>>);

impl Tab for Gesture {
    fn id(&self) -> TabId {
        TabId("gesture")
    }
    fn title(&self) -> &str {
        "Gesture"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn panes(&self) -> Panes {
        Panes::ListDetail(SPLIT_LAYOUT)
    }
    fn wants_mouse(&self) -> bool {
        true
    }
    fn on_mouse_lost(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

/// MOD-74 L1 with MD8: capture stays on between two list + detail tabs, so the shell tracks
/// the gesture holder and tells the tabs when it leaves, as on the off edge.
#[test]
fn a_switch_between_two_capturing_tabs_tells_the_gesture_holder() {
    let lost = std::rc::Rc::new(std::cell::Cell::new(0));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(Gesture(lost.clone())));
    app.register_tab(Box::new(SplitTab::new(SPLIT, "Backlog")));
    assert!(app.mouse_capture());
    assert_eq!(lost.get(), 0);
    press(&mut app, KeyCode::PageDown, KeyModifiers::CONTROL);
    assert!(
        app.mouse_capture(),
        "capture stays on: the list + detail tab wants it"
    );
    assert_eq!(lost.get(), 1, "the holder was told");
    assert!(app.mouse_capture());
    assert_eq!(lost.get(), 1, "once");
}

/// A single-pane tab claims nothing: no claim is kept, and the frame is the M1 one.
#[test]
fn a_single_pane_tab_claims_nothing() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(crate::ui::tabs::ChatTab::new()));
    let _ = draw(&mut app, 100, 30);
    assert_eq!(app.last_claim, None);
}

/// What a [`Watcher`] saw: each entry the shell called it through, and the focus its `Ctx`
/// carried there.
type Seen = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, PaneId)>>>;

/// A list + detail tab that records `ctx.focus()` at every entry the shell calls it through
/// (T6R finding 1); `mouse` is whether its own gesture wants the mouse.
struct Watcher {
    seen: Seen,
    mouse: bool,
}

impl Watcher {
    fn saw(&self, entry: &'static str, ctx: &Ctx<'_>) {
        self.seen.borrow_mut().push((entry, ctx.focus()));
    }
}

impl Tab for Watcher {
    fn id(&self) -> TabId {
        TabId("watcher")
    }
    fn title(&self) -> &str {
        "Watcher"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        self.saw("key", ctx);
        Handled::Pass
    }
    fn on_mouse(&mut self, _mouse: crossterm::event::MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        self.saw("mouse", ctx);
        Handled::Consumed
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    /// Kit panes, the focused one carrying [`key_hint`](Tab::key_hint) built with the
    /// render's `Ctx`, as every list + detail tab does (MOD-115 M4 E8).
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let areas = ctx.split(area, SPLIT_LAYOUT);
        for (id, rect) in [
            (PaneId::List, areas.list),
            (PaneId::Detail, Some(areas.detail)),
        ] {
            let Some(rect) = rect.filter(|rect| !rect.is_empty()) else {
                continue;
            };
            let focus = ctx.pane_focus(id);
            let mut pane = Pane::new("").focus(focus).accent(ctx.accent());
            if focus == Focus::Focused
                && let Some(hints) = self.key_hint(rect.width, ctx)
            {
                pane = pane.hints(hints);
            }
            pane.render(frame, rect, ctx.theme);
        }
    }
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::BACKLOG_BODY)
    }
    fn key_hint(&self, _width: u16, ctx: &Ctx<'_>) -> Option<Line<'static>> {
        self.saw("hint", ctx);
        Some(Line::from("j/k move"))
    }
    fn panes(&self) -> Panes {
        Panes::ListDetail(SPLIT_LAYOUT)
    }
    fn wants_mouse(&self) -> bool {
        self.mouse
    }
    fn restore(&mut self, _loc: &TabLoc, ctx: &mut Ctx<'_>) -> bool {
        self.saw("restore", ctx);
        true
    }
}

/// A shell with a [`Watcher`] registered, about off, drawn once (so it claimed its panes).
fn watched(mouse: bool) -> (App, Seen) {
    let seen = Seen::default();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    app.register_tab(Box::new(Watcher {
        seen: seen.clone(),
        mouse,
    }));
    let _ = draw(&mut app, 100, 30);
    (app, seen)
}

/// The focus the watcher's last `entry` call carried.
fn last_seen(seen: &Seen, entry: &str) -> Option<PaneId> {
    seen.borrow()
        .iter()
        .rev()
        .find(|(at, _)| *at == entry)
        .map(|(_, focus)| *focus)
}

/// T6R finding 1 (D3): every `Ctx` the shell builds for a tab carries the tab's focused
/// pane: `on_key`, `on_mouse` and `restore` see the focus `Tab` moved, and so does the
/// render's, which the focused pane's `key_hint` is built with (MOD-115 M4 E8).
#[test]
fn every_ctx_the_shell_builds_for_a_tab_carries_its_focus() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let (mut app, seen) = watched(true);
    assert_eq!(last_seen(&seen, "hint"), Some(PaneId::List));
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(focused(&app), PaneId::Detail);
    press(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(last_seen(&seen, "key"), Some(PaneId::Detail), "on_key");
    let _ = draw(&mut app, 100, 30);
    assert_eq!(last_seen(&seen, "hint"), Some(PaneId::Detail), "key_hint");
    let (_, _, areas) = app.last_claim.expect("claimed");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: areas.detail.x + 3,
        row: areas.detail.y + 3,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(last_seen(&seen, "mouse"), Some(PaneId::Detail), "on_mouse");
    // Back to the place `Tab` left (the list), then forward to the detail: each restore
    // sees the pane it restores.
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(last_seen(&seen, "restore"), Some(PaneId::List), "back");
    press(&mut app, KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(last_seen(&seen, "restore"), Some(PaneId::Detail), "forward");
}

/// T6R finding 1 with MD8: the wheel over the detail focuses it, and the motion key it
/// presses reaches the tab with the detail focused.
#[test]
fn the_wheel_over_the_detail_reaches_the_tab_with_the_detail_focused() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let (mut app, seen) = watched(false);
    let (_, _, areas) = app.last_claim.expect("claimed");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: areas.detail.x + 3,
        row: areas.detail.y + 3,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(focused(&app), PaneId::Detail);
    assert_eq!(last_seen(&seen, "key"), Some(PaneId::Detail));
    assert_eq!(last_seen(&seen, "mouse"), None, "the tab wants no mouse");
}

/// T6R finding 2 (D3, D1): a restart onto a saved layout that hides the list (the detail
/// preset, or the list toggled off) focuses the detail: at load, in the frame (the accent),
/// in `here()`, and the first `Tab` records no way back to the hidden list.
#[test]
fn a_restart_onto_a_layout_that_hides_the_list_focuses_the_detail() {
    use crate::ui::state_file::UiStore;

    let hiding = [
        TabLayout {
            preset: Preset::Focus,
            ..SPLIT_LAYOUT
        },
        TabLayout {
            list_on: false,
            ..SPLIT_LAYOUT
        },
    ];
    for layout in hiding {
        let store = UiStore::memory();
        let mut state = store.load().state;
        state.layouts.insert(SPLIT.0.to_owned(), layout);
        store.save(&state).expect("the memory store saves");

        let mut app = split_app();
        app.apply_ui_state(store.load().state);
        app.ui_store = store;
        assert_eq!(focused(&app), PaneId::Detail, "{layout:?}: at load");
        let here = app.here().expect("a place");
        assert_eq!(here.pane, PaneId::Detail, "{layout:?}");
        assert_eq!(here.label, "Backlog", "{layout:?}: the detail is not named");

        let buf = draw(&mut app, 100, 30);
        let (_, areas) = claim(&app);
        assert_eq!(areas.list, None, "{layout:?}");
        let accent = app.theme.tab_accent(SPLIT.0);
        let detail = areas.detail;
        assert_eq!(
            buf[(detail.x, detail.y)].fg,
            accent.fg.unwrap_or_default(),
            "{layout:?}: the accent is on the detail"
        );

        press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(focused(&app), PaneId::Detail, "{layout:?}");
        assert!(
            app.history.peek_back().is_none(),
            "{layout:?}: no way back to a hidden pane: {:?}",
            app.history.peek_back().map(|loc| &loc.label)
        );
    }
}

/// T6R repair 1 (D3, D1): after a restart onto a layout that hides the list, the first
/// layout key that shows it again keeps the detail focused, as the same keys do in one
/// session, and records no move: the focus resolved onto the detail is the focus kept.
#[test]
fn a_layout_key_that_shows_the_list_after_a_restart_keeps_the_detail_focused() {
    use crate::ui::state_file::UiStore;

    let cases = [
        (
            TabLayout {
                preset: Preset::Focus,
                ..SPLIT_LAYOUT
            },
            KeyCode::Char('p'),
        ),
        (
            TabLayout {
                list_on: false,
                ..SPLIT_LAYOUT
            },
            KeyCode::F(2),
        ),
    ];
    for (layout, key) in cases {
        let store = UiStore::memory();
        let mut state = store.load().state;
        state.layouts.insert(SPLIT.0.to_owned(), layout);
        store.save(&state).expect("the memory store saves");

        let mut app = split_app();
        app.apply_ui_state(store.load().state);
        app.ui_store = store;
        let _ = draw(&mut app, 100, 30);
        assert_eq!(focused(&app), PaneId::Detail, "{layout:?}: at load");

        press(&mut app, key, KeyModifiers::NONE);
        let _ = draw(&mut app, 100, 30);
        let (_, areas) = claim(&app);
        assert!(areas.list.is_some(), "{layout:?}: {key:?} shows the list");
        assert_eq!(
            focused(&app),
            PaneId::Detail,
            "{layout:?}: {key:?} keeps the detail focused"
        );
        assert!(
            app.history.peek_back().is_none(),
            "{layout:?}: {key:?} moved nothing: {:?}",
            app.history.peek_back().map(|loc| &loc.label)
        );
    }
}

/// MOD-118 M3 D14: `SaveModalSize` keeps the size in the UI state and saves it at once; a
/// restart over the same store hands it back to the tab through `Ctx::modal_size`.
#[test]
fn save_modal_size_lands_in_the_ui_state_file() {
    use crate::ui::state_file::UiStore;

    let store = UiStore::memory();
    let mut app = split_app();
    app.ui_store = store.clone();
    assert_eq!(
        app.call_tab(SPLIT, |_, ctx| ctx.modal_size("compose")),
        Some(None),
        "nothing saved yet"
    );
    app.update(crate::app::Action::SaveModalSize {
        name: "compose",
        size: (100, 30),
    });
    assert_eq!(
        store.load().state.modals.get("compose"),
        Some(&(100, 30)),
        "saved the moment it changes"
    );

    let mut again = split_app();
    again.apply_ui_state(store.load().state);
    again.ui_store = store;
    assert_eq!(
        again.call_tab(SPLIT, |_, ctx| ctx.modal_size("compose")),
        Some(Some((100, 30)))
    );
    assert_eq!(
        again.call_tab(SPLIT, |_, ctx| ctx.modal_size("other")),
        Some(None)
    );
    // The active tab's render reads the sizes too.
    let seen = std::rc::Rc::new(std::cell::Cell::new(None));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut drawn = App::new(tx);
    drawn.apply_ui_state(again.ui.clone());
    drawn.register_tab(Box::new(Covering {
        inner: SplitTab::new(SPLIT, "Backlog"),
        mice: std::rc::Rc::default(),
        sized: std::rc::Rc::clone(&seen),
    }));
    let _ = draw(&mut drawn, 100, 30);
    assert_eq!(seen.get(), Some((100, 30)), "the render's context has them");
}

/// A list + detail tab with a modal open over its panes (MOD-118 M3 D15): it wants the
/// mouse and covers its panes, records the mouse events it is handed, and notes the
/// `compose` size its render's context carries.
struct Covering {
    inner: SplitTab,
    mice: std::rc::Rc<std::cell::RefCell<Vec<crossterm::event::MouseEventKind>>>,
    sized: std::rc::Rc<std::cell::Cell<Option<(u16, u16)>>>,
}

impl Tab for Covering {
    fn id(&self) -> TabId {
        self.inner.id()
    }
    fn title(&self) -> &str {
        self.inner.title()
    }
    fn wants_requests(&self, scope: &Scope) -> Vec<StoreRequest> {
        self.inner.wants_requests(scope)
    }
    fn on_scope_change(&mut self, scope: &Scope) {
        self.inner.on_scope_change(scope);
    }
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        self.inner.on_key(key, ctx)
    }
    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        self.inner.on_reply(reply, ctx);
    }
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        self.sized.set(ctx.modal_size("compose"));
        self.inner.render(frame, area, ctx);
    }
    fn panes(&self) -> Panes {
        self.inner.panes()
    }
    fn wants_mouse(&self) -> bool {
        true
    }
    fn covers_panes(&self) -> bool {
        true
    }
    fn on_mouse(&mut self, mouse: crossterm::event::MouseEvent, _ctx: &mut Ctx<'_>) -> Handled {
        self.mice.borrow_mut().push(mouse.kind);
        Handled::Consumed
    }
}

/// MOD-118 M3 D15: while a tab's modal covers its panes, a press on a seam is the tab's (the
/// modal's border may lie over it): no seam drag starts, no pane takes the focus, and the
/// wheel is the tab's too, not the list's motion.
#[test]
fn a_tab_that_covers_its_panes_gets_the_press_on_a_seam() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let mice = std::rc::Rc::default();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    app.register_tab(Box::new(Covering {
        inner: SplitTab::new(SPLIT, "Backlog"),
        mice: std::rc::Rc::clone(&mice),
        sized: std::rc::Rc::default(),
    }));
    let _ = draw(&mut app, 100, 30);
    let (_, areas) = claim(&app);
    let list = areas.list.expect("shown");
    let (x, y) = (list.right() - 1, list.y + 4);
    down(&mut app, x, y);
    drag_to(&mut app, x + 10, y);
    up(&mut app, x + 10, y);
    down(&mut app, areas.detail.x + 5, areas.detail.y + 3);
    mouse(&mut app, MouseEventKind::ScrollDown, list.x + 2, list.y + 2);
    let _ = draw(&mut app, 100, 30);
    let (_, after) = claim(&app);
    assert_eq!(after.list, areas.list, "no seam moved");
    assert!(app.drag.is_none(), "no seam drag");
    assert_eq!(focused(&app), PaneId::List, "no pane took the focus");
    assert_eq!(
        *mice.borrow(),
        [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::ScrollDown,
        ],
        "the tab had every event"
    );
}
