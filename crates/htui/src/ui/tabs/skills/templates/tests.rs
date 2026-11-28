//! Tests of `templates`.
#![cfg(test)]

use htui_core::fixtures::ids;
use htui_core::model::Scope;
use htui_core::store::MemStore;
use htui_store::Backend;

use super::*;

/// The tree's width, borders included: two spaces, the name fitted to [`NAME_WIDTH`] cells,
/// ` v`, a head of up to three digits, a space and the role make at most 28 cells. The view
/// draws the Skills tab's shared layout (`library::LAYOUT`, MOD-115 M2 D2), which
/// `the_browse_frame_claims_the_32_cell_list` pins to this width.
const LIST_WIDTH: u16 = 32;

/// MOD-67 M6 D4: the Templates notices name the key in force, and drop it unbound.
#[test]
fn the_templates_notices_name_their_key_or_none() {
    assert_eq!(
        omits_item(Some("F2")),
        "this phase template never places {{item}} \u{2014} F2 again saves anyway"
    );
    assert_eq!(
        omits_item(None),
        "this phase template never places {{item}} \u{2014} saving again saves anyway"
    );
    assert!(template_changed_elsewhere(2, None).ends_with("saving writes it as v3"));
    assert_eq!(
        landed_unread("saved v2", "gone", Some("F5")),
        "saved v2 \u{2014} the re-read failed, F5 reloads: gone"
    );
    assert_eq!(
        landed_unread("saved v2", "gone", None),
        "saved v2 \u{2014} the re-read failed: gone"
    );
}
use crate::app::{Action, Emit, TopBarState};
use crate::keys::Keys;
use crate::store_worker::{Origin, StoreRequest};
use crate::templates;
use crate::ui::Theme;
use crate::ui::cells::cell_width;
use crate::ui::tabs::SkillsTab;
use crate::ui::tabs::registry::Tab as _;
use crate::ui::tabs::skills::agent_help::fixtures as agent_fixtures;
use crossterm::event::{KeyCode, KeyModifiers};
use htui_agent::event::StopReason;
use htui_core::model::StepId;
use std::cell::Cell;

/// MOD-60 D1: the name is fitted in cells, so a wide name never pushes the head or the role
/// right.
#[test]
fn a_wide_template_name_keeps_the_head_and_role_columns() {
    for name in [
        "plan".to_owned(),
        "a".repeat(40),
        "\u{6f22}".repeat(3),
        "\u{6f22}".repeat(20),
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}".repeat(7),
    ] {
        let row = template_row(&name, 3, "plan");
        let at = row.find(" v3").expect("the head is on the row");
        assert_eq!(
            cell_width(&row[..at]),
            2 + NAME_WIDTH,
            "{row:?} for {name:?}"
        );
        assert!(row.ends_with(" v3   plan"), "{row:?} keeps the role");
    }
}

/// MOD-60: the name prompt carries the runtime project slug, so the field's budget is the
/// pane less the prompt in cells. A CJK slug measured in chars leaves the field 5 cells too
/// many and the prompt line runs past the pane.
#[test]
fn a_wide_project_slug_keeps_the_name_prompt_within_the_pane() {
    let (top_bar, keys, theme, emit) = (
        TopBarState::default(),
        Keys::compiled(),
        Theme::default(),
        Emit::default(),
    );
    let scope = vulkan();
    let projects = [htui_core::model::ProjectRef {
        project_id: ids::PROJECT_VULKAN,
        slug: "\u{6f22}".repeat(5),
        name: "Vulkan".to_owned(),
        position: 0,
    }];
    let ctx = Ctx::new(
        &scope,
        &projects,
        &top_bar,
        keys,
        &theme,
        Origin::Tab(SkillsTab::ID),
        &emit,
    );
    let view = TemplatesView {
        mode: Mode::Naming {
            project: ids::PROJECT_VULKAN,
            field: TextField::with_text(&"x".repeat(80)),
        },
        ..TemplatesView::default()
    };
    // MOD-115 M4 E5: the prompt is a `kit::form`; no row of it runs past the pane.
    let (_, detail) = view.detail(ListShown::On, &ctx);
    let Detail::Form(form) = detail else {
        panic!("the prompt is a form");
    };
    let lines = form.lines(40, ctx.accent(), &theme);
    assert!(lines.iter().all(|line| line.width() <= 40), "{lines:?}");
    assert!(
        lines.iter().any(|line| line.width() == 40),
        "the field takes the value column: {lines:?}"
    );
}

/// MOD-57 P2 (PD-3, F-12): an open draft claims the text rect inside its block, so the name
/// and versions in the block's title stay visible beside an in-pane editor; browse (where
/// `E` hands a selected row off) draws no draft and claims nothing.
#[test]
fn the_draft_claims_its_text_rect_and_browse_claims_nothing() {
    let (top_bar, keys, theme, emit) = (
        TopBarState::default(),
        Keys::compiled(),
        Theme::default(),
        Emit::default(),
    );
    let scope = vulkan();
    let area = Rect::new(0, 0, 100, 28);
    let drawn = |view: &TemplatesView| {
        let cell = Cell::new(None);
        let ctx = Ctx::new(
            &scope,
            &[],
            &top_bar,
            keys,
            &theme,
            Origin::Tab(SkillsTab::ID),
            &emit,
        )
        .with_editor_area(&cell);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(area.width, area.height))
                .expect("a test terminal");
        terminal
            .draw(|frame| view.render(frame, area, &ctx))
            .expect("the frame draws");
        (terminal.backend().buffer().clone(), cell.get())
    };

    let (_, claim) = drawn(&TemplatesView::default());
    assert_eq!(claim, None, "browse claims nothing");

    let view = TemplatesView {
        mode: Mode::Editing(Editor::new(
            ids::PROJECT_VULKAN,
            "plan".to_owned(),
            Some(2),
            None,
            "First line.\nSecond.\n",
        )),
        ..TemplatesView::default()
    };
    let (buffer, claim) = drawn(&view);
    let claim = claim.expect("the draft claims its text");
    // The content above the notice row, less the placeholder column, inside the draft's
    // border (the keys are the shell's hint row since MOD-67 M6 T2).
    assert_eq!(claim, Rect::new(1, 1, 98 - HELP_WIDTH, 25));
    let row = |y: u16| {
        (claim.x..claim.right())
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    };
    assert!(
        row(claim.y).starts_with("First line."),
        "{:?}",
        row(claim.y)
    );
    let title: String = (0..claim.right())
        .map(|x| buffer[(x, 0)].symbol())
        .collect();
    assert!(title.contains("plan \u{b7} editing from v2"), "{title:?}");

    // `Ctrl+E` moves the draft into the pending handoff: while `$EDITOR` runs it is still
    // drawn (locked: the editor has the keys) and its text still claimed, so the in-pane
    // editor lands over the text with the title beside it, not over the whole body.
    let mut view = view;
    let mut ctx = Ctx::new(
        &scope,
        &[],
        &top_bar,
        keys,
        &theme,
        Origin::Tab(SkillsTab::ID),
        &emit,
    );
    assert_eq!(view.on_key(ctrl('e'), &mut ctx), Handled::Consumed);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    let (buffer, handed_off) = drawn(&view);
    assert_eq!(
        handed_off,
        Some(claim),
        "the handed-off draft claims its text"
    );
    let line = |y: u16, from: u16, to: u16| {
        (from..to)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    };
    assert!(
        line(claim.y, claim.x, claim.right()).starts_with("First line."),
        "{:?}",
        line(claim.y, claim.x, claim.right())
    );
    let title = line(0, 0, claim.right());
    assert!(title.contains("plan \u{b7} editing from v2"), "{title:?}");
    let hint = view.key_hint(ctx.keys());
    assert!(hint.contains("the draft is in $EDITOR"), "{hint:?}");

    // Browse's `E` (F-12) has no draft to draw: the pane takes the tab body.
    let view = TemplatesView {
        external: Some(Pending {
            editor: Editor::new(
                ids::PROJECT_VULKAN,
                "plan".to_owned(),
                Some(2),
                Some(2),
                "First line.\n",
            ),
            resume: false,
        }),
        ..TemplatesView::default()
    };
    assert_eq!(drawn(&view).1, None, "browse's `E` claims nothing");
}

/// The Harness's startup scope: the Graphics workspace and its one project.
fn vulkan() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    }
}

/// One served reply, as the worker would send it.
async fn serve(backend: &Backend, request: StoreRequest) -> StoreReply {
    templates::serve(backend, &request)
        .await
        .unwrap_or_else(|err| panic!("the template request failed: {err}"))
}

/// The requests `emit` holds, drained.
fn sent(emit: &Emit) -> Vec<StoreRequest> {
    emit.take()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// `Ctrl+S` on a body `parse` refuses dispatches nothing: the store would refuse it too, so
/// only a count of the requests tells the local refusal from a sent-and-refused save.
#[tokio::test]
async fn a_refused_save_dispatches_no_request() {
    let backend = Backend::memory(MemStore::demo());
    let scope = vulkan();
    let (top_bar, keys, theme, emit) = (
        TopBarState::default(),
        Keys::compiled(),
        Theme::default(),
        Emit::default(),
    );
    let mut ctx = Ctx::new(
        &scope,
        &[],
        &top_bar,
        keys,
        &theme,
        Origin::Tab(SkillsTab::ID),
        &emit,
    );
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    for _ in 0..3 {
        view.on_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut ctx,
        );
    }
    view.on_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        &mut ctx,
    );
    for c in "{{itme}}".chars() {
        view.on_key(
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            &mut ctx,
        );
    }
    assert!(sent(&emit).is_empty(), "typing sends nothing");
    view.on_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        &mut ctx,
    );
    let requests = sent(&emit);
    assert!(requests.is_empty(), "the refused save sent {requests:?}");
    assert_eq!(view.busy, None);
    assert!(
        matches!(&view.notice, Some(Notice::Error(text)) if text.starts_with("unknown prompt placeholder")),
        "{:?}",
        view.notice
    );
}

/// The view derives `Debug` down to the open editor, whose `original` and `sent` are the
/// body: lengths only, as the draft's `TextArea`.
#[test]
fn an_open_editor_debug_prints_lengths_not_text() {
    let mut editor = Editor::new(
        ids::PROJECT_VULKAN,
        "implement".to_owned(),
        Some(1),
        Some(1),
        "secret original",
    );
    editor.sent = Some("secret sent".to_owned());
    let view = TemplatesView {
        mode: Mode::Editing(editor),
        ..TemplatesView::default()
    };
    let shown = format!("{view:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("original_len: 15"), "{shown}");
    assert!(shown.contains("sent_len: Some(11)"), "{shown}");
}

/// MOD-59 D4: a `Templates` read served while a save is in flight — `Tab` away and back, `2`,
/// or `r` — is not the save's answer: a plain `Templates` never lands; the save's own
/// `TemplateSaved` does. `settle` serves in queue order, save first, so only a direct drive can
/// put a read's reply ahead of the save's.
#[tokio::test]
async fn a_read_reply_does_not_close_the_editor_mid_save() {
    let backend = Backend::memory(MemStore::demo());
    let scope = vulkan();
    let (top_bar, keys, theme, emit) = (
        TopBarState::default(),
        Keys::compiled(),
        Theme::default(),
        Emit::default(),
    );
    let mut ctx = Ctx::new(
        &scope,
        &[],
        &top_bar,
        keys,
        &theme,
        Origin::Tab(SkillsTab::ID),
        &emit,
    );
    let mut view = TemplatesView::default();
    let untouched = serve(&backend, StoreRequest::Templates(scope.clone())).await;
    view.on_reply(&untouched, &mut ctx);

    // The tree is `[vulkan, fix, handoff, implement, …]`: three `j`s reach `implement`.
    for _ in 0..3 {
        view.on_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut ctx,
        );
    }
    view.on_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        &mut ctx,
    );
    view.on_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut ctx,
    );
    view.on_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        &mut ctx,
    );
    let sent: Vec<StoreRequest> = emit
        .take()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect();
    let [save] = sent.as_slice() else {
        panic!("exactly the save was sent: {sent:?}");
    };
    let StoreRequest::SaveTemplate { name, expected, .. } = save else {
        panic!("not a save: {save:?}");
    };
    assert_eq!((name.as_str(), *expected), ("implement", Some(1)));
    assert_eq!(view.busy, Some("save_template"));

    // A read at the token's own head: the save has not landed in it.
    view.on_reply(&untouched, &mut ctx);
    assert!(
        matches!(&view.mode, Mode::Editing(editor) if editor.name == "implement"),
        "a read whose head is the token is not the save's answer: {:?}",
        view.mode
    );
    assert_eq!(
        view.busy,
        Some("save_template"),
        "the save is still in flight"
    );

    // The save's own answer, `TemplateSaved`: the version it appended is token + 1.
    let saved = serve(&backend, save.clone()).await;
    view.on_reply(&saved, &mut ctx);
    assert!(
        matches!(view.mode, Mode::Browse),
        "the head moved past the token, so the save landed: {:?}",
        view.mode
    );
    assert_eq!(view.busy, None);
    assert_eq!(view.notice, Some(Notice::Info("saved v2".to_owned())));
}

/// What a `Ctx` borrows, held by the test: the Harness's startup scope and a fresh `Emit`.
struct Bench {
    /// [`vulkan`].
    scope: Scope,
    /// The top bar.
    top_bar: TopBarState,
    /// The compiled default keys.
    keys: Keys,
    /// The default theme.
    theme: Theme,
    /// What the view emitted.
    emit: Emit,
}

impl Bench {
    fn new() -> Self {
        Self {
            scope: vulkan(),
            top_bar: TopBarState::default(),
            keys: Keys::compiled().clone(),
            theme: Theme::default(),
            emit: Emit::default(),
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &[],
            &self.top_bar,
            &self.keys,
            &self.theme,
            Origin::Tab(SkillsTab::ID),
            &self.emit,
        )
    }

    /// The one request the view sent since the last drain, or a panic naming what it sent.
    fn one(&self) -> StoreRequest {
        let requests = sent(&self.emit);
        let [request] = requests.as_slice() else {
            panic!("exactly one request was sent: {requests:?}");
        };
        request.clone()
    }
}

/// A plain key.
fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

/// From a fresh read of the tree: `implement` opened (`[vulkan, fix, handoff, implement, …]`,
/// three `j`s), one `x` typed and `Ctrl+S`. The save it sent, at token 1.
fn save_implement(view: &mut TemplatesView, bench: &Bench, ctx: &mut Ctx<'_>) -> StoreRequest {
    for _ in 0..3 {
        view.on_key(key('j'), ctx);
    }
    view.on_key(key('e'), ctx);
    view.on_key(key('x'), ctx);
    view.on_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ctx,
    );
    let save = bench.one();
    assert!(
        matches!(
            &save,
            StoreRequest::SaveTemplate { name, expected: Some(1), .. } if name == "implement"
        ),
        "{save:?}"
    );
    assert_eq!(view.busy, Some("save_template"));
    save
}

/// MOD-59 D4: a read that already shows the saved version is still a read, and a read never
/// lands a save; only the save's own `TemplateSaved` does. Before MOD-59 the read landed it by
/// content, `token + 1` with the body sent.
#[tokio::test]
async fn a_read_that_shows_the_saved_version_does_not_land_the_save() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let save = save_implement(&mut view, &bench, &mut ctx);

    let saved = serve(&backend, save).await;
    let shows = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    let StoreReply::Templates(shown) = &shows else {
        panic!("the read answers `Templates`: {shows:?}");
    };
    assert_eq!(
        shown
            .head(ids::PROJECT_VULKAN, "implement")
            .map(|row| row.version),
        Some(2),
        "precondition: the read shows the saved version"
    );

    view.on_reply(&shows, &mut ctx);
    assert!(
        matches!(&view.mode, Mode::Editing(editor) if editor.name == "implement"),
        "a read is not the save's answer: {:?}",
        view.mode
    );
    assert_eq!(view.busy, Some("save_template"), "the save is in flight");

    view.on_reply(&saved, &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert_eq!(view.notice, Some(Notice::Info("saved v2".to_owned())));
}

/// MOD-59 D4: the save lands on its own reply, and the view does not look in the re-read for
/// the body it sent. Here the row at the saved version carries another body, as no store
/// would write it; the save lands all the same (DV-2: append-only rows cannot be raced).
#[tokio::test]
async fn a_save_lands_on_its_own_reply_whatever_body_the_reread_shows() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let save = save_implement(&mut view, &bench, &mut ctx);

    let reply = match serve(&backend, save).await {
        StoreReply::TemplateSaved {
            snapshot: Ok(mut snapshot),
            project,
            name,
            version,
        } => {
            for row in snapshot
                .projects
                .iter_mut()
                .flat_map(|entry| entry.templates.iter_mut())
                .filter(|row| row.name == "implement" && row.version == version)
            {
                "Theirs.\n".clone_into(&mut row.body);
            }
            StoreReply::TemplateSaved {
                snapshot: Ok(snapshot),
                project,
                name,
                version,
            }
        }
        other => panic!("an applied save answers `TemplateSaved`, not {other:?}"),
    };
    view.on_reply(&reply, &mut ctx);

    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert_eq!(view.notice, Some(Notice::Info("saved v2".to_owned())));
}

/// MOD-59 D5: a save whose re-read failed was appended all the same. It lands: the editor
/// closes and the notice says what was saved and that the tree drawn is the one held, so a new
/// name it does not show leaves the cursor where it was. A `TemplateSaved` whose re-read failed
/// while no save is in flight has no scope to check, so it changes nothing.
#[tokio::test]
async fn a_save_whose_reread_failed_lands_and_keeps_the_tree_drawn() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let before = view.snapshot.clone();
    let unread = StoreReply::TemplateSaved {
        snapshot: Err("store unreachable: gone".to_owned()),
        project: ids::PROJECT_VULKAN,
        name: "implement".to_owned(),
        version: 2,
    };

    view.on_reply(&unread, &mut ctx);
    assert_eq!(view.unavailable, None, "no save in flight owns it");
    assert_eq!(view.notice, None);

    save_implement(&mut view, &bench, &mut ctx);
    view.on_reply(&unread, &mut ctx);

    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Error(text))
                if text.starts_with("saved v2 \u{2014} the re-read failed")
                    && text.ends_with("store unreachable: gone")
        ),
        "{:?}",
        view.notice
    );
    assert_eq!(view.snapshot, before, "the tree drawn is the one held");
    assert_eq!(view.unavailable, None, "a tree is held, so it stays drawn");

    // A new name lands the same way, but the held tree has no row for it yet: the cursor
    // stays where it was rather than move onto a row that is not drawn.
    let cursor = view.cursor;
    view.on_key(key('n'), &mut ctx);
    for c in "release-notes".chars() {
        view.on_key(key(c), &mut ctx);
    }
    view.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &mut ctx);
    // `{{item}}`, so a phase role's "no item" question does not hold the save back.
    for c in "{{item}}".chars() {
        view.on_key(key(c), &mut ctx);
    }
    view.on_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        &mut ctx,
    );
    let create = bench.one();
    assert!(
        matches!(
            &create,
            StoreRequest::SaveTemplate { name, expected: None, .. } if name == "release-notes"
        ),
        "{create:?}"
    );
    view.on_reply(
        &StoreReply::TemplateSaved {
            snapshot: Err("store unreachable: gone".to_owned()),
            project: ids::PROJECT_VULKAN,
            name: "release-notes".to_owned(),
            version: 1,
        },
        &mut ctx,
    );
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Error(text)) if text.starts_with("saved v1 \u{2014}")
        ),
        "{:?}",
        view.notice
    );
    assert_eq!(
        view.cursor, cursor,
        "the held tree has no `release-notes` row"
    );
    assert_eq!(
        view.selected_template(),
        Some((ids::PROJECT_VULKAN, "implement".to_owned()))
    );
}

// --- MOD-55: agent help -------------------------------------------------------------------

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
}

/// The open editor.
fn editor(view: &TemplatesView) -> &Editor {
    match &view.mode {
        Mode::Editing(editor) => editor,
        other => panic!("an editor is open: {other:?}"),
    }
}

/// From a fresh read: `implement` opened (three `j`s, `e`), then `Ctrl+G`. The one request
/// it sent, drained.
fn open_help(view: &mut TemplatesView, bench: &Bench, ctx: &mut Ctx<'_>) -> StoreRequest {
    for _ in 0..3 {
        view.on_key(key('j'), ctx);
    }
    view.on_key(key('e'), ctx);
    assert_eq!(view.on_key(ctrl('g'), ctx), Handled::Consumed);
    bench.one()
}

/// [`open_help`], one enabled agent read, `shorter` asked. The `EditHelp` it sent.
fn ask_help(view: &mut TemplatesView, bench: &Bench, ctx: &mut Ctx<'_>) -> StoreRequest {
    open_help(view, bench, ctx);
    view.on_reply(
        &StoreReply::Agents(vec![agent_fixtures::summary("scripted", true)]),
        ctx,
    );
    for c in "shorter".chars() {
        view.on_key(key(c), ctx);
    }
    view.on_key(enter(), ctx);
    bench.one()
}

/// TV-1 (B-1): `Ctrl+G` in the editor opens the help, which reads the agents.
#[tokio::test]
async fn ctrl_g_opens_help_and_asks_for_agents() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let request = open_help(&mut view, &bench, &mut ctx);
    assert!(matches!(request, StoreRequest::Agents), "{request:?}");
    assert!(editor(&view).help.is_some());
    assert!(view.captures_input(), "the editor still owns every key");
}

/// TV-2 (P7): the request names the editor's project and the template, and carries the
/// draft as it was when the help opened.
#[tokio::test]
async fn the_help_request_carries_the_editor_s_project_and_name() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let request = ask_help(&mut view, &bench, &mut ctx);
    let StoreRequest::EditHelp {
        project_id, prompt, ..
    } = &request
    else {
        panic!("an EditHelp: {request:?}");
    };
    assert_eq!(*project_id, ids::PROJECT_VULKAN);
    assert_eq!(
        prompt.target,
        HelpTarget::Template {
            name: "implement".to_owned()
        }
    );
    assert_eq!(prompt.body, editor(&view).area.text());
    assert_eq!(prompt.request, "shorter");
}

/// TV-3: a save in flight refuses `Ctrl+G` with the in-flight notice; no help opens.
#[tokio::test]
async fn ctrl_g_is_refused_while_a_save_is_in_flight() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    save_implement(&mut view, &bench, &mut ctx);
    view.on_key(ctrl('g'), &mut ctx);
    assert_eq!(
        view.notice,
        Some(Notice::Error(
            "`save_template` is still in flight".to_owned()
        ))
    );
    assert!(editor(&view).help.is_none());
    assert!(sent(&bench.emit).is_empty());
}

/// TV-4: an accepted proposal replaces the draft through the `$EDITOR` return's gate: `parse`
/// runs, the cursor goes to the error, and nothing is sent. A body `parse` accepts says so,
/// and `Ctrl+S` saves it.
#[tokio::test]
async fn an_accepted_proposal_replaces_the_draft_through_parse() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    ask_help(&mut view, &bench, &mut ctx);
    let original = editor(&view).original.clone();
    view.on_reply(&agent_fixtures::accepted(StepId::new()), &mut ctx);
    view.on_reply(
        &agent_fixtures::chunk("Here:\n```\nx {{itme}}\n```\n"),
        &mut ctx,
    );
    view.on_reply(&agent_fixtures::ended(StopReason::EndTurn), &mut ctx);
    assert!(editor(&view).help.is_some(), "the proposal is shown");
    assert_eq!(view.on_key(enter(), &mut ctx), Handled::Consumed);

    let open = editor(&view);
    assert!(open.help.is_none(), "accepting closes the help");
    assert_eq!(open.area.text(), "x {{itme}}\n");
    assert_eq!(open.area.cursor_line_col(), (0, 2), "on the braces");
    assert_eq!(open.original, original, "Esc still asks first");
    assert!(
        matches!(&view.notice, Some(Notice::Error(text)) if text.starts_with("unknown prompt placeholder")),
        "{:?}",
        view.notice
    );
    assert!(sent(&bench.emit).is_empty(), "accepting sends nothing");

    view.on_key(ctrl('g'), &mut ctx);
    assert!(matches!(bench.one(), StoreRequest::Agents));
    view.on_reply(
        &StoreReply::Agents(vec![agent_fixtures::summary("scripted", true)]),
        &mut ctx,
    );
    view.on_key(key('x'), &mut ctx);
    view.on_key(enter(), &mut ctx);
    bench.one();
    view.on_reply(&agent_fixtures::accepted(StepId::new()), &mut ctx);
    view.on_reply(&agent_fixtures::chunk("```\nDo {{item}}.\n```\n"), &mut ctx);
    view.on_reply(&agent_fixtures::ended(StopReason::EndTurn), &mut ctx);
    view.on_key(key('y'), &mut ctx);
    assert_eq!(view.notice, Some(Notice::Info(accepted(Some("Ctrl+s")))));
    view.on_key(ctrl('s'), &mut ctx);
    let save = bench.one();
    assert!(
        matches!(&save, StoreRequest::SaveTemplate { body, .. } if body.as_str() == "Do {{item}}.\n"),
        "{save:?}"
    );
}

/// TV-5: while the help is open, keys and pastes go to it: the draft under it is locked.
#[tokio::test]
async fn typing_under_an_open_help_leaves_the_draft_alone() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = TemplatesView::default();
    let read = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    open_help(&mut view, &bench, &mut ctx);
    let before = editor(&view).area.text().to_owned();
    for c in "zzz".chars() {
        view.on_key(key(c), &mut ctx);
    }
    assert!(view.on_paste("pasted"));
    view.on_key(ctrl('e'), &mut ctx);
    assert_eq!(editor(&view).area.text(), before, "the draft is locked");
    assert!(
        bench.emit.take().is_empty(),
        "Ctrl+E is refused while the help is open"
    );
    // `Esc` closes the asking help; the draft is back, editable.
    view.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ctx);
    assert!(editor(&view).help.is_none());
    view.on_key(key('z'), &mut ctx);
    assert_eq!(editor(&view).area.text(), format!("z{before}"));
}

// ---- MOD-115 M2 T7: the panes, motion by focus, the location ---------------------------

/// A view browsing the demo tree, the cursor on its first row.
async fn browsing(bench: &Bench) -> TemplatesView {
    let backend = Backend::memory(MemStore::demo());
    let mut view = TemplatesView::default();
    let reply = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    view.on_reply(&reply, &mut bench.ctx());
    assert!(
        view.rows().len() >= 3,
        "the demo tree has rows to move over"
    );
    view
}

/// MOD-115 M2 D2: the Templates view shares the Skills tab's layout, the 32-cell list both
/// views drew, and its browse frame claims exactly the old `[Length(32), Min(1)]` split.
#[tokio::test]
async fn the_browse_frame_claims_the_32_cell_list() {
    use crate::ui::shell::ListSize;
    assert_eq!(LIST_WIDTH, 32);
    assert_eq!(
        super::super::library::LAYOUT.list,
        ListSize::Cells(LIST_WIDTH)
    );

    let bench = Bench::new();
    let view = browsing(&bench).await;
    let claim = Cell::new(None);
    let ctx = bench.ctx().with_pane_claim(&claim);
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).expect("terminal");
    terminal
        .draw(|frame| view.render(frame, frame.area(), &ctx))
        .expect("the frame draws");
    let (region, areas) = claim.get().expect("browse claims its panes");
    let [list, pane] =
        Layout::horizontal([Constraint::Length(32), Constraint::Min(1)]).areas(region);
    assert_eq!((areas.list, areas.detail), (Some(list), pane));
}

/// MOD-115 M2 §7: with the tree focused, motion moves the cursor; with the detail focused
/// it scrolls the pane and the cursor stays; with the activity pane focused nothing moves.
#[tokio::test]
async fn motion_follows_the_focused_pane() {
    use crate::ui::shell::PaneId;
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.pane_rows.set(10);
    let press = |view: &mut TemplatesView, focus: PaneId, code: KeyCode| {
        view.on_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut bench.ctx().with_focus(focus),
        )
    };
    for (code, offset) in [
        (KeyCode::Char('j'), 1),
        (KeyCode::Down, 2),
        (KeyCode::Char('k'), 1),
    ] {
        assert_eq!(press(&mut view, PaneId::Detail, code), Handled::Consumed);
        assert_eq!(view.scroll.offset(), offset, "{code:?}");
    }
    assert_eq!(view.cursor, 0, "the cursor stayed");
    assert_eq!(
        press(&mut view, PaneId::Activity, KeyCode::Char('j')),
        Handled::Consumed
    );
    assert_eq!((view.cursor, view.scroll.offset()), (0, 1), "nothing moved");
    assert_eq!(
        press(&mut view, PaneId::List, KeyCode::Char('j')),
        Handled::Consumed
    );
    assert_eq!(view.cursor, 1, "the tree's");
    assert!(bench.emit.take().is_empty());
}

/// MOD-115 M2 §8, RV3 (review M2): the location names the row under the cursor as well as
/// its index: a template by `{index}:{project}:{name}`, a project header by
/// `{index}:{project}`. A template created before it moves its row, and the cursor goes back
/// onto the same template; one that is gone falls back to the row, clamped.
#[tokio::test]
async fn the_cursor_finds_its_template_after_the_tree_changed() {
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    let project = match view.rows()[0] {
        Row::Project(project) => project,
        Row::Template { .. } => panic!("the tree opens on a project header"),
    };
    assert_eq!(view.location_cursor(), format!("0:{project}"));
    view.move_cursor(true);
    view.move_cursor(true);
    let Some((_, name)) = view.selected_template() else {
        panic!("a template on the third row");
    };
    let at = view.location_cursor();
    assert_eq!(at, format!("2:{project}:{name}"));

    let snapshot = view.snapshot.as_mut().expect("read");
    let mut created = snapshot.projects[0].templates[0].clone();
    created.name = "aaa-triage".to_owned();
    snapshot.projects[0].templates.insert(0, created);
    view.cursor = 0;
    assert!(view.restore_cursor(&at));
    assert_eq!(
        view.selected_template(),
        Some((project, name.clone())),
        "on the same template"
    );
    assert_eq!(view.cursor, 3, "a row down");

    let snapshot = view.snapshot.as_mut().expect("read");
    snapshot.projects[0]
        .templates
        .retain(|row| row.name != name);
    view.cursor = 0;
    assert!(view.restore_cursor(&at));
    assert_eq!(view.cursor, 2, "the template is gone: its row");
    assert!(!view.restore_cursor("not a row"));
    assert_eq!(view.cursor, 2, "an unreadable cursor moves nothing");
}

/// MOD-115 M2 §8: the Skills tab's location is the shown view (`library` or `templates`,
/// with its title) and that view's row; restoring it shows the view and puts the row back.
/// Nothing moves under an open prompt.
#[tokio::test]
async fn the_location_is_the_view_and_its_row_and_restore_returns_to_them() {
    let bench = Bench::new();
    let backend = Backend::memory(MemStore::demo());
    let mut tab = SkillsTab::new();
    let templates = serve(&backend, StoreRequest::Templates(bench.scope.clone())).await;
    let skills = crate::skills::serve(&backend, &StoreRequest::Skills(bench.scope.clone()))
        .await
        .expect("the library reads");
    tab.on_reply(&templates, &mut bench.ctx());
    tab.on_reply(&skills, &mut bench.ctx());

    let library = tab.location();
    assert_eq!(library.subtab, Some("library"));
    assert_eq!(library.subtab_title.as_deref(), Some("Skills"));
    assert!(
        library
            .cursor
            .as_deref()
            .is_some_and(|at| at.starts_with("0:")),
        "the library's first row and its skill: {library:?}"
    );

    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('j'), &mut bench.ctx());
    tab.on_key(key('j'), &mut bench.ctx());
    let here = tab.location();
    assert_eq!(here.subtab, Some("templates"));
    assert_eq!(here.subtab_title.as_deref(), Some("Templates"));
    assert!(
        here.cursor
            .as_deref()
            .is_some_and(|at| at.starts_with("2:")),
        "the tree's third row and its template: {here:?}"
    );

    // RV3 (review M1): each view's cursor moves off the row first, so a restore that put
    // back only the view would leave it there.
    // (MOD-127 M2 T8, M3 T10, T11, MOD-128 M1 T6: the switch cycles through the MCP
    // servers, Commands, Env presets and Tools views.)
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('j'), &mut bench.ctx());
    assert_eq!(tab.location().subtab, Some("library"));
    assert_ne!(tab.location(), library, "the library's cursor moved");
    assert!(tab.restore(&library, &mut bench.ctx()));
    assert_eq!(tab.location(), library, "back on the library's first row");
    tab.on_key(key('l'), &mut bench.ctx());
    tab.on_key(key('k'), &mut bench.ctx());
    assert_eq!(tab.location().subtab, Some("templates"));
    assert_ne!(tab.location(), here, "the tree's cursor moved");
    assert!(tab.restore(&here, &mut bench.ctx()));
    assert_eq!(tab.location(), here, "and forward to the template");

    tab.on_key(key('n'), &mut bench.ctx());
    assert!(tab.templates.captures_input(), "the name prompt is open");
    assert!(!tab.restore(&library, &mut bench.ctx()));
    assert_eq!(tab.location().subtab, Some("templates"), "nothing moved");
    let mut fresh = SkillsTab::new();
    assert!(
        !fresh.restore(&crate::ui::shell::TabLoc::default(), &mut bench.ctx()),
        "a location that names nothing restores nothing"
    );
}

// ---- MOD-115 M4 L-skills: the view on the kit ----------------------------------------------

/// `view` drawn at `width` x `height` through `ctx`, as the buffer and its rows.
fn frame_of(
    view: &TemplatesView,
    ctx: &Ctx<'_>,
    width: u16,
    height: u16,
) -> (ratatui::buffer::Buffer, Vec<String>) {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("a test terminal");
    terminal
        .draw(|frame| view.render(frame, frame.area(), ctx))
        .expect("the frame draws");
    let buffer = terminal.backend().buffer().clone();
    let rows = (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    (buffer, rows)
}

/// A view naming a new template in `vulkan-tutorials`.
fn naming() -> TemplatesView {
    TemplatesView {
        mode: Mode::Naming {
            project: ids::PROJECT_VULKAN,
            field: TextField::new(),
        },
        ..TemplatesView::default()
    }
}

/// MOD-115 M4 MD-A: the name prompt's hint names `field.submit` through `TEMPLATES_PROMPT`,
/// so a rebound one shows its chord; `Esc` stays the field's (M2 MD7).
#[test]
fn the_name_prompt_hint_names_the_submit_key_in_force() {
    let rebound = crate::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
        .expect("the key file loads");
    assert_eq!(
        naming().key_hint(Keys::compiled()),
        "Enter create \u{b7} Esc cancel"
    );
    assert_eq!(
        naming().key_hint(&rebound),
        "Ctrl+t create \u{b7} Esc cancel"
    );
}

/// MOD-115 M4 MD-A: what the name prompt's field passes resolves from the chord pressed
/// (`Ctx::pressed`): a pressed `ctrl-n` the shell delivered as `Down` passes, a pressed
/// `Down` is swallowed.
#[test]
fn the_name_prompt_resolves_what_its_field_passes_from_the_chord_pressed() {
    let bench = Bench::new();
    let chord = |spec: &str| crate::keys::KeyChord::parse_strict(spec).expect("a valid spec");
    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    let mut view = naming();
    assert_eq!(
        view.on_key(down, &mut bench.ctx().with_pressed(down, chord("ctrl-n"))),
        Handled::Pass
    );
    assert_eq!(
        view.on_key(down, &mut bench.ctx().with_pressed(down, chord("down"))),
        Handled::Consumed
    );
    assert!(view.captures_input(), "the prompt stays");
}

/// MOD-115 M4 E5, MOD-85: the tree's cursor is the kit's gutter and band, legible without
/// colour; a project row keeps the title role and the template rows their columns.
#[tokio::test]
async fn the_tree_cursor_is_the_gutter_and_band() {
    use ratatui::style::Modifier;
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.on_key(key('j'), &mut bench.ctx());
    let bench = Bench {
        theme: Theme::monochrome(),
        ..Bench::new()
    };
    let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 28);
    assert!(rows[0].starts_with('\u{256d}'), "rounded: {rows:#?}");
    assert_eq!(buffer[(1, 2)].symbol(), list::GUTTER, "{rows:#?}");
    assert!(
        buffer[(5, 2)].modifier.contains(Modifier::REVERSED),
        "banded"
    );
    assert_eq!(
        buffer[(1, 1)].symbol(),
        " ",
        "the project row is not the cursor"
    );
    assert!(
        buffer[(2, 1)].modifier.contains(Modifier::BOLD),
        "the title role"
    );
    assert!(rows[2].contains("  fix           v1   phase"), "{rows:#?}");
}

/// MOD-115 M4 C4: the editor's draft holds the keyboard, so it is the focused pane with the
/// editor's keys on its border and the view chips on its top; the placeholders beside it are
/// a pane that is never focused.
#[test]
fn the_draft_is_the_focused_pane_and_the_placeholders_are_not() {
    let bench = Bench::new();
    let view = TemplatesView {
        mode: Mode::Editing(Editor::new(
            ids::PROJECT_VULKAN,
            "implement".to_owned(),
            Some(1),
            Some(1),
            "body\n",
        )),
        ..TemplatesView::default()
    };
    let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 20);
    let accent = bench.theme.tab_accent(SkillsTab::ID.0);
    assert_eq!(Some(buffer[(0, 0)].fg), accent.fg, "the draft: {rows:#?}");
    assert_eq!(
        Some(buffer[(62, 0)].fg),
        bench.theme.border_faint.fg,
        "the placeholders"
    );
    assert!(
        rows[0].contains("implement \u{b7} editing from v1, saves v2"),
        "{rows:#?}"
    );
    assert!(rows[0].contains(" Templates "), "the view chips: {rows:#?}");
    assert!(rows[0].contains("phase placeholders"), "{rows:#?}");
    assert!(rows[18].contains("Ctrl+s save"), "{rows:#?}");
}

/// MOD-115 M4 L-skills repair 1: the draft pane is narrower than the row the editor's keys
/// had, so they are fitted to it whole: the cursor's `L:C`, then save and the way out, then
/// the rest while they fit; a key that does not fit goes with those after it, and `…` says
/// so. Never half a key; at a width that holds them all, all of them.
#[test]
fn the_draft_hint_keeps_the_way_out_and_never_cuts_a_key() {
    let bench = Bench::new();
    let view = TemplatesView {
        mode: Mode::Editing(Editor::new(
            ids::PROJECT_VULKAN,
            "implement".to_owned(),
            Some(1),
            Some(1),
            "body\n",
        )),
        ..TemplatesView::default()
    };
    let bottom = |width: u16| {
        let (_, rows) = frame_of(&view, &bench.ctx(), width, 20);
        let draft = usize::from(width - HELP_WIDTH);
        let border = rows
            .iter()
            .rposition(|row| row.starts_with('\u{2570}'))
            .expect("the draft's bottom border");
        let row: String = rows[border].chars().take(draft).collect();
        row.trim_matches(['\u{2570}', '\u{256f}', '\u{2500}'])
            .to_owned()
    };
    assert_eq!(
        bottom(100),
        "L1:C1 \u{b7} Ctrl+s save \u{b7} Esc cancel \u{b7} Ctrl+g ask agent \u{2026}"
    );
    assert_eq!(
        bottom(120),
        "L1:C1 \u{b7} Ctrl+s save \u{b7} Esc cancel \u{b7} Ctrl+g ask agent \u{b7} Ctrl+e $EDITOR"
    );
    let narrow = bottom(80);
    assert!(
        narrow.starts_with("L1:C1 \u{b7} Ctrl+s save \u{b7} Esc cancel"),
        "{narrow:?}"
    );
    assert!(narrow.ends_with(" \u{2026}"), "{narrow:?}");
}

/// MOD-115 M4 E5, MOD-85: the body's and the draft's titles are the kit pane's title role,
/// the tab's accent in bold while the pane is focused and dim while it is not. In colour and
/// in monochrome.
#[tokio::test]
async fn the_body_and_draft_titles_are_the_pane_title_role() {
    use ratatui::style::{Modifier, Style};
    let in_style = |cell: &ratatui::buffer::Cell, style: Style| {
        style.fg.is_none_or(|fg| cell.fg == fg)
            && style.bg.is_none_or(|bg| cell.bg == bg)
            && cell.modifier.contains(style.add_modifier)
    };
    let column_of = |row: &str, text: &str| {
        let at = row
            .find(text)
            .unwrap_or_else(|| panic!("{text:?} is not on {row:?}"));
        u16::try_from(row[..at].chars().count()).expect("a short row")
    };
    for theme in [Theme::default(), Theme::monochrome()] {
        let bench = Bench {
            theme,
            ..Bench::new()
        };
        let focused = bench
            .theme
            .tab_accent(SkillsTab::ID.0)
            .add_modifier(Modifier::BOLD);
        let mut view = browsing(&bench).await;
        view.on_key(key('j'), &mut bench.ctx());
        let ctx = bench.ctx().with_focus(PaneId::Detail);
        let (buffer, rows) = frame_of(&view, &ctx, 100, 12);
        // The body's title follows the list's corner and its own: `╮╭─ {name} v1 (head v1)`.
        let x = column_of(&rows[0], "\u{256e}\u{256d}\u{2500} ") + 4;
        assert!(rows[0].contains(" v1 (head v1)"), "{rows:#?}");
        assert!(in_style(&buffer[(x, 0)], focused), "focused: {rows:#?}");
        let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 12);
        let title = &buffer[(x, 0)];
        assert!(in_style(title, bench.theme.dim), "unfocused: {rows:#?}");
        assert!(!title.modifier.contains(Modifier::BOLD), "{rows:#?}");

        let view = TemplatesView {
            mode: Mode::Editing(Editor::new(
                ids::PROJECT_VULKAN,
                "implement".to_owned(),
                Some(1),
                Some(1),
                "body\n",
            )),
            ..TemplatesView::default()
        };
        let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 12);
        let x = column_of(&rows[0], "implement \u{b7} editing");
        assert!(in_style(&buffer[(x, 0)], focused), "the draft: {rows:#?}");
    }
}

/// MOD-115 M4 L-skills repair 1 (Q2): the focused list shows its own keys whole in its 28
/// cells: its motion first, as every list's hint does, then a new template and the view's own
/// act, the keys the Browse row showed before the port; the row's keys are the body's.
#[tokio::test]
async fn the_list_hint_leads_with_its_motion() {
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.on_key(key('j'), &mut bench.ctx());
    let (_, rows) = frame_of(&view, &bench.ctx(), 100, 12);
    let bottom = rows
        .iter()
        .rposition(|row| row.starts_with('\u{2570}'))
        .expect("the list's bottom border");
    let list: String = rows[bottom].chars().take(32).collect();
    assert_eq!(
        list.trim_matches(['\u{2570}', '\u{256f}', '\u{2500}']),
        "j/k \u{b7} n new \u{b7} r reload",
        "{rows:#?}"
    );
}

/// MOD-115 M4 L-skills repair 2: every empty state of the pane says what is missing and the
/// next step (`kit::empty`), and a refused read names where it is fixed: before the first
/// reply, on a refused read, and with the cursor on a project's row; with the keys of the
/// next step unbound, it is said in words.
#[tokio::test]
async fn every_empty_pane_names_its_next_step() {
    let bench = Bench::new();
    let shows = |view: &TemplatesView, bench: &Bench, texts: &[&str]| {
        let (_, rows) = frame_of(view, &bench.ctx(), 100, 12);
        for text in texts {
            assert!(
                rows.iter().any(|row| row.contains(text)),
                "{text:?}: {rows:#?}"
            );
        }
    };
    shows(
        &TemplatesView::default(),
        &bench,
        &[
            "templates not read yet",
            "they appear once the store answers",
        ],
    );
    let refused = TemplatesView {
        unavailable: Some("store unreachable: gone".to_owned()),
        ..TemplatesView::default()
    };
    shows(
        &refused,
        &bench,
        &[
            "templates unavailable: store unreachable: gone",
            "Settings \u{203a} Connection stores a DSN",
        ],
    );
    // The cursor starts on the project's row.
    let view = browsing(&bench).await;
    shows(
        &view,
        &bench,
        &["select a template", "j/k chooses one \u{b7} n creates one"],
    );
    let unbound = Bench {
        keys: crate::keys::load_str(
            "version = 2\n[list]\ndown = []\nup = []\n[common]\nnew = []\n",
        )
        .expect("the key file loads"),
        ..Bench::new()
    };
    shows(&view, &unbound, &["a template row shows its body here"]);
}

/// MOD-115 M4 RV3-M1: the list's motion scrolls the body while the detail holds the focus,
/// so the select step names the key that brings the cursor back to the list instead: the
/// focus key with the list on screen, the key that shows it with the list hidden or the
/// detail zoomed.
#[tokio::test]
async fn the_select_step_names_no_list_motion_while_the_detail_holds_the_focus() {
    use crate::ui::shell::TabLayout;

    let bench = Bench::new();
    let view = browsing(&bench).await;
    let step = |layout: Option<TabLayout>| {
        let ctx = bench.ctx().with_focus(PaneId::Detail);
        let ctx = match layout {
            Some(layout) => ctx.with_layout(layout),
            None => ctx,
        };
        let (_, rows) = frame_of(&view, &ctx, 100, 12);
        let at = rows
            .iter()
            .position(|row| row.contains(SELECT_A_TEMPLATE))
            .unwrap_or_else(|| panic!("{rows:#?}"));
        // The body pane's cells of the row under it: the same `│`-parted segment.
        let segment = rows[at]
            .split('\u{2502}')
            .position(|part| part.contains(SELECT_A_TEMPLATE))
            .expect("the row holds it");
        rows[at + 1]
            .split('\u{2502}')
            .nth(segment)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    assert_eq!(
        step(None),
        "Shift+Tab focuses the list \u{b7} n creates one"
    );
    let hidden = TabLayout {
        list_on: false,
        ..super::super::library::LAYOUT
    };
    assert_eq!(step(Some(hidden)), "F2 shows the list \u{b7} n creates one");
    let zoomed = TabLayout {
        zoom: true,
        ..super::super::library::LAYOUT
    };
    assert_eq!(step(Some(zoomed)), "z shows the list \u{b7} n creates one");
}

/// MOD-115 M4 L-skills repair 2: beside the placeholders, an 80-column draft is 42 cells
/// wide. Its title, the version a save writes, stays whole there: the view chips, which do
/// nothing while the draft has the keys, are drawn only when the whole title fits beside
/// them, as it does at 100 columns.
#[test]
fn the_draft_title_stays_whole_beside_the_placeholders_at_80_columns() {
    let bench = Bench::new();
    let view = TemplatesView {
        mode: Mode::Editing(Editor::new(
            ids::PROJECT_VULKAN,
            "handoff".to_owned(),
            Some(1),
            Some(1),
            "body\n",
        )),
        ..TemplatesView::default()
    };
    let (_, rows) = frame_of(&view, &bench.ctx(), 80, 12);
    assert!(
        rows[0].contains(" handoff \u{b7} editing from v1, saves v2 "),
        "{rows:#?}"
    );
    let (_, rows) = frame_of(&view, &bench.ctx(), 100, 12);
    assert!(
        rows[0].contains(" handoff \u{b7} editing from v1, saves v2 "),
        "{rows:#?}"
    );
    assert!(rows[0].contains(" Templates "), "the view chips: {rows:#?}");
}
