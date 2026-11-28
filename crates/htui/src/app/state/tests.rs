//! Tests of `state`.
#![cfg(test)]

use tokio::sync::mpsc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::App;
use crate::keys::{CATALOGUE, Context};

/// MOD-115 M2 B7: a view sees the list focused and no open edit unless the shell says so;
/// the builders set both.
#[test]
fn a_ctx_defaults_to_the_list_focused_and_no_open_edit() {
    use htui_core::model::{Scope, WorkspaceId};

    use super::{Ctx, Emit, TopBarState};
    use crate::keys::Keys;
    use crate::store_worker::Origin;
    use crate::ui::Theme;
    use crate::ui::overlay::AbortConfirm;
    use crate::ui::shell::PaneId;

    let scope = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    };
    let (top_bar, theme, emit) = (TopBarState::default(), Theme::default(), Emit::default());
    let ctx = || {
        Ctx::new(
            &scope,
            &[],
            &top_bar,
            Keys::compiled(),
            &theme,
            Origin::Overlay(AbortConfirm::ID),
            &emit,
        )
    };
    assert_eq!(ctx().focus(), PaneId::List);
    assert_eq!(ctx().open_edit(), None);
    let set = ctx()
        .with_focus(PaneId::Detail)
        .with_open_edit(Some("MOD-115 body"));
    assert_eq!(set.focus(), PaneId::Detail);
    assert_eq!(set.open_edit(), Some("MOD-115 body"));
    assert_eq!(ctx().with_open_edit(None).open_edit(), None);
}

/// MOD-115 M2 B5, B7: `split` uses the tab's own default until the shell hands it a layout,
/// and records the region and the areas only where the shell lent the claim cell.
#[test]
fn a_split_follows_the_default_until_the_shell_sets_a_layout_and_records_its_claim() {
    use std::cell::Cell;

    use htui_core::model::{Scope, WorkspaceId};

    use super::{Ctx, Emit, PaneClaim, TopBarState};
    use crate::keys::Keys;
    use crate::store_worker::Origin;
    use crate::ui::Theme;
    use crate::ui::shell::{ListSize, PaneId, Preset, TabLayout, layout};
    use crate::ui::tabs::TabId;

    let scope = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    };
    let (top_bar, theme, emit) = (TopBarState::default(), Theme::default(), Emit::default());
    let ctx = || {
        Ctx::new(
            &scope,
            &[],
            &top_bar,
            Keys::compiled(),
            &theme,
            Origin::Tab(TabId("bench")),
            &emit,
        )
    };
    let region = Rect::new(0, 1, 100, 28);
    let default = TabLayout {
        list: ListSize::Percent(55),
        ..TabLayout::DEFAULT
    };
    let focus = TabLayout {
        preset: Preset::Focus,
        ..default
    };
    assert_eq!(
        ctx().split(region, default),
        layout::areas(region, &default, PaneId::List),
        "a bench splits by the tab's default"
    );
    let cell: Cell<Option<PaneClaim>> = Cell::new(None);
    let areas = ctx()
        .with_layout(focus)
        .with_focus(PaneId::Detail)
        .with_pane_claim(&cell)
        .split(region, default);
    assert_eq!(areas, layout::areas(region, &focus, PaneId::Detail));
    assert_eq!(areas.list, None, "the shell's layout wins over the default");
    assert_eq!(cell.get(), Some((region, areas)), "the claim is recorded");
    let _ = ctx().split(region, default);
    assert_eq!(
        cell.get(),
        Some((region, areas)),
        "a context without the cell records nothing"
    );
}

/// MOD-115 M2 §6.3: a tab that declares nothing has one pane, no location and restores
/// nothing.
#[test]
fn a_tab_has_one_pane_no_location_and_restores_nothing_by_default() {
    use crate::ui::shell::{Panes, TabLoc};
    use crate::ui::tabs::Tab;

    struct Bare;
    impl Tab for Bare {
        fn id(&self) -> crate::ui::tabs::TabId {
            crate::ui::tabs::TabId("bare")
        }
        fn title(&self) -> &str {
            "Bare"
        }
        fn wants_requests(
            &self,
            _scope: &htui_core::model::Scope,
        ) -> Vec<crate::store_worker::StoreRequest> {
            Vec::new()
        }
        fn on_scope_change(&mut self, _scope: &htui_core::model::Scope) {}
        fn on_key(
            &mut self,
            _key: crossterm::event::KeyEvent,
            _ctx: &mut super::Ctx<'_>,
        ) -> crate::app::Handled {
            crate::app::Handled::Pass
        }
        fn on_reply(
            &mut self,
            _reply: &crate::store_worker::StoreReply,
            _ctx: &mut super::Ctx<'_>,
        ) {
        }
        fn render(&self, _frame: &mut ratatui::Frame<'_>, _area: Rect, _ctx: &super::Ctx<'_>) {}
    }
    let (tx, _rx) = mpsc::unbounded_channel();
    let app = App::new(tx);
    let mut ctx = app.ctx(crate::store_worker::Origin::App);
    let mut bare = Bare;
    assert_eq!(bare.panes(), Panes::Single);
    assert_eq!(bare.location(), TabLoc::default());
    assert!(!bare.restore(&TabLoc::default(), &mut ctx));
}

/// MOD-67 review L1: `action_for`'s wildcard arm is only safe while every global act is
/// either fixed-mapped by the shell or offerable (and so dispatched once `register_all`
/// offers it). A new global act that is neither would be silently inert.
#[test]
fn every_global_act_is_fixed_mapped_or_offerable() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let app = App::new(tx);
    for row in CATALOGUE
        .iter()
        .filter(|row| row.context == Context::Global)
    {
        let fixed = app.action_for(row.act).is_some();
        assert!(
            fixed != App::is_offerable(row.act),
            "{:?}: fixed-mapped {fixed}, offerable {}",
            row.act,
            App::is_offerable(row.act)
        );
    }
}

/// A shell with no tab registered, about off, the `?` box up when `help`.
fn bare_app(help: bool) -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.about_visible = false;
    app.help_visible = help;
    app
}

/// The rows the `?` box of a bare shell holds at `width` columns: the global keys packed
/// to today's content width (`width - 12`, at least 18), then the closer.
fn help_rows(app: &App, width: u16) -> Vec<String> {
    packed_help_rows(
        app,
        usize::from(width.saturating_sub(10).max(20).saturating_sub(2)),
    )
}

/// The rows the `?` box of a bare shell holds packed to `inner` columns, then the closer.
fn packed_help_rows(app: &App, inner: usize) -> Vec<String> {
    let mut rows: Vec<String> = app
        .keys
        .help_line(Context::Global, |act| app.offers(act))
        .iter()
        .flat_map(|line| line.rows(inner))
        .collect();
    rows.extend(app.keys.help_closer(crate::keys::Stack::BASE));
    rows
}

/// The top-left corner of the box titled `title` in `buf`: the `╭` a ` {title} ` follows.
fn box_corner(buf: &Buffer, title: &str) -> Option<(u16, u16)> {
    let title = format!(" {title} ");
    (0..buf.area.height).find_map(|y| {
        let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        (0..row.len()).find_map(|x| {
            let follows: String = row[x + 1..].concat();
            (row[x] == "\u{256d}" && follows.starts_with(&title))
                .then(|| (u16::try_from(x).expect("x fits"), y))
        })
    })
}

/// The text of `buf` from `(x, y)`, `len` cells.
fn cells_at(buf: &Buffer, x: u16, y: u16, len: u16) -> String {
    (x..x + len).map(|x| buf[(x, y)].symbol()).collect()
}

/// MOD-115 M4 E7 (blueprint §3.3): the `?` box is the kit's help box, rounded and titled
/// `Keys`, and packs its rows as before: the content is `width - 12` wide (the box one
/// column wider than the old one, for the kit's padding), so a line that fitted still fits,
/// no row re-wraps and none is clipped, at every width.
#[test]
fn the_help_box_is_the_kit_help_box_and_packs_as_before() {
    for width in [40_u16, 60, 80, 100, 140] {
        let mut app = bare_app(true);
        let buf = super::shell_tests::draw(&mut app, width, 30);
        let (x, y) = box_corner(&buf, "Keys").expect("a rounded box titled Keys");
        let content = width.saturating_sub(10).max(20).saturating_sub(2);
        let right = x + content + 2;
        assert_eq!(
            buf[(right, y)].symbol(),
            "\u{256e}",
            "{width}: the box is the content and the kit's chrome wide"
        );
        let rows = help_rows(&app, width);
        for (i, expected) in rows.iter().enumerate() {
            let at = y + 1 + u16::try_from(i).expect("rows fit");
            let drawn = cells_at(&buf, x + 1, at, content);
            assert_eq!(drawn.trim_end(), expected, "{width}: row {i} as packed");
            assert_eq!(buf[(right, at)].symbol(), "\u{2502}", "{width}: row {i}");
        }
        let bottom = y + 1 + u16::try_from(rows.len()).expect("rows fit");
        assert_eq!(
            buf[(x, bottom)].symbol(),
            "\u{2570}",
            "{width}: the box is exactly as tall as its rows"
        );
    }
}

/// A screen of 20 columns or fewer clamps the box below the width its rows are packed to
/// (the kit box is one column wider than the old one). Each row there holds one entry, so
/// it reads as that width's packing cut at the box's edge: no row breaks somewhere else.
#[test]
fn a_narrow_screen_cuts_each_help_row_at_the_box_edge() {
    for width in [14_u16, 16, 18, 20] {
        let mut app = bare_app(true);
        let buf = super::shell_tests::draw(&mut app, width, 80);
        let (x, y) = box_corner(&buf, "Keys").expect("a rounded box titled Keys");
        let content = width - crate::ui::kit::modal::CHROME;
        let rows = packed_help_rows(&app, usize::from(content));
        let keys = &rows[..rows.len() - 1];
        for (i, expected) in keys.iter().enumerate() {
            let at = y + 1 + u16::try_from(i).expect("rows fit");
            let drawn = cells_at(&buf, x + 1, at, content);
            let fits: String = expected.chars().take(usize::from(content)).collect();
            assert_eq!(drawn.trim_end(), fits.trim_end(), "{width}: row {i}");
        }
    }
}

/// The `?` box's closer stays dim, its key rows the base role (MOD-67 D8).
#[test]
fn the_help_box_closer_is_dim() {
    let theme = crate::ui::Theme::default();
    let mut app = bare_app(true);
    let buf = super::shell_tests::draw(&mut app, 80, 24);
    let (x, y) = box_corner(&buf, "Keys").expect("the box");
    let rows = help_rows(&app, 80);
    let closer = y + u16::try_from(rows.len()).expect("rows fit");
    let mut dim = ratatui::buffer::Cell::EMPTY;
    dim.set_style(theme.dim);
    let cell = &buf[(x + 1, closer)];
    assert_eq!(
        (cell.fg, cell.modifier),
        (dim.fg, dim.modifier),
        "the closer"
    );
    let mut base = ratatui::buffer::Cell::EMPTY;
    base.set_style(theme.base);
    let cell = &buf[(x + 1, y + 1)];
    assert_eq!(
        (cell.fg, cell.modifier),
        (base.fg, base.modifier),
        "a key row"
    );
}

/// MOD-115 M4 E7: the `?` box over a bare shell at 80 columns.
#[test]
fn the_help_box_at_80_columns() {
    let mut app = bare_app(true);
    let buf = super::shell_tests::draw(&mut app, 80, 24);
    let frame: String = (0..buf.area.height)
        .map(|y| super::shell_tests::row(&buf, y).trim_end().to_owned() + "\n")
        .collect();
    insta::assert_snapshot!("the_help_box_80", frame);
}

/// MOD-115 M4 E7: with no tab registered the body is a kit pane holding an empty state
/// that says what is missing and what brings it.
#[test]
fn the_no_tab_body_is_an_empty_state_with_a_next_step() {
    let mut app = bare_app(false);
    let buf = super::shell_tests::draw(&mut app, 80, 24);
    let rows: Vec<String> = (0..buf.area.height)
        .map(|y| super::shell_tests::row(&buf, y))
        .collect();
    let corner = rows
        .iter()
        .position(|row| row.starts_with('\u{256d}'))
        .expect("the body is a rounded kit pane");
    let what = rows
        .iter()
        .position(|row| row.contains("No tab is registered."))
        .expect("what is missing");
    assert!(what > corner, "inside the pane");
    assert!(
        rows[what + 1].contains("a tab registered at start shows here"),
        "the next step under it: {rows:#?}"
    );
}
