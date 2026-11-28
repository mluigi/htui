//! Tests of `library`.
#![cfg(test)]

use std::cell::Cell;
use std::sync::Arc;

use chrono::TimeDelta;
use crossterm::event::{KeyCode, KeyModifiers};
use htui_core::clock::{TestClock, epoch};
use htui_core::fixtures::ids;
use htui_core::model::{Attachment, BindingKey, ProjectRef, Scope, StepId};
use htui_core::store::{BLANK_SKILL_BODY, CasOutcome, MemStore, WriteStore as _};
use htui_store::Backend;

use super::*;
use crate::app::{Action, Emit, TopBarState};
use crate::keys::Keys;
use crate::skills;
use crate::store_worker::Origin;
use crate::ui::Theme;
use crate::ui::cells::cell_width;
use crate::ui::tabs::SkillsTab;
use crate::ui::tabs::registry::Tab as _;
use crate::ui::tabs::skills::agent_help::fixtures as agent_fixtures;
use htui_agent::event::StopReason;
use htui_core::model::McpServerId;

/// MOD-60 D1: the name is fitted in cells, so a wide name never pushes the version right.
#[test]
fn a_wide_skill_name_keeps_the_version_column() {
    for name in [
        "release-notes".to_owned(),
        "a".repeat(40),
        "\u{6f22}".repeat(3),
        "\u{6f22}".repeat(20),
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}".repeat(12),
    ] {
        let row = browse_row(&name, 7);
        let at = row.find(" v7").expect("the version is on the row");
        assert_eq!(
            cell_width(&row[..at]),
            2 + NAME_WIDTH,
            "{row:?} for {name:?}"
        );
    }
}

/// MOD-60: the description prompt carries the runtime skill name, so the field's budget is
/// the pane less the prompt in cells. A CJK name measured in chars leaves the field 5 cells
/// too many and the prompt line runs past the pane.
#[test]
fn a_wide_skill_name_keeps_the_description_prompt_within_the_pane() {
    let (top_bar, keys, theme, emit) = (
        TopBarState::default(),
        Keys::compiled(),
        Theme::default(),
        Emit::default(),
    );
    let scope = vulkan();
    let ctx = Ctx::new(
        &scope,
        &[],
        &top_bar,
        keys,
        &theme,
        Origin::Tab(SkillsTab::ID),
        &emit,
    );
    let view = LibraryView {
        mode: Mode::Describing {
            name: "\u{6f22}".repeat(5),
            field: TextField::with_text(&"x".repeat(80)),
        },
        ..LibraryView::default()
    };
    // MOD-115 M4 E5: the prompt is a `kit::form`; no row of it runs past the pane.
    let (_, detail) = view.detail(&ctx);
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

/// The Harness's startup scope: the Graphics workspace and its one project.
fn vulkan() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    }
}

/// One served reply, as the worker would send it.
async fn serve(backend: &Backend, request: &StoreRequest) -> StoreReply {
    skills::serve(backend, request)
        .await
        .unwrap_or_else(|err| panic!("the skill request failed: {err}"))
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

/// A plain key.
fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// `Ctrl+<c>`.
fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

/// Each char of `text` as a plain key.
fn type_text(view: &mut LibraryView, text: &str, ctx: &mut Ctx<'_>) {
    for c in text.chars() {
        view.on_key(key(KeyCode::Char(c)), ctx);
    }
}

/// The snapshot a reply carries, whichever variant it is; a panic when it carries none.
fn snapshot_of(reply: &StoreReply) -> &SkillsSnapshot {
    match reply {
        StoreReply::Skills(snapshot)
        | StoreReply::SkillWritten {
            snapshot: Ok(snapshot),
            ..
        }
        | StoreReply::SkillsStale { snapshot, .. } => snapshot,
        other => panic!("no snapshot in {other:?}"),
    }
}

/// HANDOFF MOD-59's race: another session wrote between the write and the worker's re-read,
/// so the write's own reply carries the snapshot `read` saw. A panic when `written` is not a
/// `SkillWritten` (the worker before MOD-59 answered `Skills`).
fn raced(written: StoreReply, read: StoreReply) -> StoreReply {
    match (written, read) {
        (StoreReply::SkillWritten { outcome, .. }, StoreReply::Skills(snapshot)) => {
            StoreReply::SkillWritten {
                snapshot: Ok(snapshot),
                outcome,
            }
        }
        (written, read) => panic!("not a write and a read: {written:?}, {read:?}"),
    }
}

/// MOD-127 M2 R3: an empty snapshot answering a scope with no project.
fn empty_snapshot() -> Box<SkillsSnapshot> {
    Box::new(SkillsSnapshot {
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        commands: Vec::new(),
        env_presets: Vec::new(),
        global: Vec::new(),
        workspaces: Vec::new(),
        projects: Vec::new(),
        bundles: skills::BundleSnapshot::default(),
    })
}

/// MOD-127 M2 R3: a skill detach in flight is the Library's own; the replies of a server's
/// write (an MCP attach in flight in the other view) never free it, whichever arrives first,
/// and its own reply still does.
#[test]
fn a_servers_replies_leave_a_skill_detach_in_flight_alone() {
    let mut bench = Bench::new();
    bench.scope.project_ids.clear();
    let mut ctx = bench.ctx();
    let server = BindingKey::global(McpServerId::new());
    let skill = BindingKey::global(SkillId::new());
    let mut view = LibraryView {
        busy: Some(REQUEST_NAMES[4]),
        sent: Some(Sent::Binding {
            change: BindingChange::Detach,
            target: "global".to_owned(),
        }),
        ..LibraryView::default()
    };
    let foreign = [
        StoreReply::SkillsStale {
            snapshot: empty_snapshot(),
            what: StaleWhat::McpServer(McpServerId::new()),
        },
        StoreReply::SkillsStale {
            snapshot: empty_snapshot(),
            what: StaleWhat::Binding(server),
        },
        StoreReply::SkillWritten {
            snapshot: Ok(empty_snapshot()),
            outcome: SkillWrite::Detached { key: server },
        },
        StoreReply::SkillWritten {
            snapshot: Ok(empty_snapshot()),
            outcome: SkillWrite::Attached {
                key: server,
                updated_at: Utc::now(),
            },
        },
        unread(SkillWrite::Detached { key: server }),
        // MOD-127 M3 R2 (L3): a refused attach of every other kind.
        StoreReply::BindingFailed {
            kind: BindingKind::McpServer,
            message: "refused".to_owned(),
        },
        StoreReply::BindingFailed {
            kind: BindingKind::Command,
            message: "refused".to_owned(),
        },
        StoreReply::BindingFailed {
            kind: BindingKind::EnvPreset,
            message: "refused".to_owned(),
        },
    ];
    for reply in &foreign {
        view.on_reply(reply, &mut ctx);
        assert_eq!(view.busy, Some(REQUEST_NAMES[4]), "{reply:?}");
        assert!(view.sent.is_some(), "{reply:?}");
    }
    view.on_reply(
        &StoreReply::SkillsStale {
            snapshot: empty_snapshot(),
            what: StaleWhat::Binding(skill),
        },
        &mut ctx,
    );
    assert_eq!(view.busy, None, "its own stale reply frees it");
    assert!(view.sent.is_none());
}

/// MOD-59 D5: the reply to a write that applied although its re-read failed.
fn unread(outcome: SkillWrite) -> StoreReply {
    StoreReply::SkillWritten {
        snapshot: Err("store unreachable: gone".to_owned()),
        outcome,
    }
}

/// MOD-59 D4: a `Skills` read served while a version save is in flight is not the save's
/// answer: a plain `Skills` never lands; the write's own `SkillWritten` does. `settle` serves
/// in queue order, save first, so only a direct drive can put a read's reply ahead of the
/// save's.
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
    let mut view = LibraryView::default();
    let untouched = serve(&backend, &StoreRequest::Skills(scope.clone())).await;
    view.on_reply(&untouched, &mut ctx);

    // The library is `[rust-style, tests]`: the cursor starts on `rust-style`, head v2.
    view.on_key(key(KeyCode::Char('e')), &mut ctx);
    view.on_key(key(KeyCode::Char('x')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    let [save] = requests.as_slice() else {
        panic!("exactly the save was sent: {requests:?}");
    };
    let StoreRequest::SaveSkillVersion {
        skill, expected, ..
    } = save
    else {
        panic!("not a version save: {save:?}");
    };
    assert_eq!((*skill, *expected), (ids::SKILL_RUST_STYLE, 2));
    assert_eq!(view.busy, Some("save_skill_version"));

    view.on_reply(&untouched, &mut ctx);
    assert!(
        matches!(&view.mode, Mode::Editing(_)),
        "a read without v3 is not the save's answer: {:?}",
        view.mode
    );
    assert_eq!(view.busy, Some("save_skill_version"), "still in flight");

    let saved = serve(&backend, save).await;
    view.on_reply(&saved, &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Info(text)) if text.starts_with("saved v3 \u{b7} ~")
        ),
        "{:?}",
        view.notice
    );
}

/// The same rule for the attachment form: a plain `Skills` never lands, so the form stays
/// open over the read; the write's own `SkillWritten` closes it (MOD-59 D4).
#[tokio::test]
async fn a_read_reply_does_not_close_the_attach_form_mid_save() {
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
    let mut view = LibraryView::default();
    let untouched = serve(&backend, &StoreRequest::Skills(scope.clone())).await;
    view.on_reply(&untouched, &mut ctx);

    // `a` on `rust-style`; `j` from `global` to `vulkan-tutorials`; `Enter` opens a new form.
    view.on_key(key(KeyCode::Char('a')), &mut ctx);
    // MOD-127 M1 T4: the workspace row sits between `global` and the project's.
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    assert!(view.captures_input(), "the form takes every key");
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    let [save] = requests.as_slice() else {
        panic!("exactly the attach was sent: {requests:?}");
    };
    let StoreRequest::SetSkillBinding {
        key: written,
        expected,
        ..
    } = save
    else {
        panic!("not an attach: {save:?}");
    };
    assert_eq!(
        (*written, *expected),
        (
            BindingKey::project(ids::SKILL_RUST_STYLE, ids::PROJECT_VULKAN),
            None
        )
    );

    view.on_key(key(KeyCode::Esc), &mut ctx);
    assert!(view.captures_input(), "`Esc` waits for the save in flight");
    assert_eq!(
        view.notice,
        Some(Notice::Error(
            "`set_skill_binding` is still in flight".to_owned()
        ))
    );

    view.on_reply(&untouched, &mut ctx);
    assert!(
        view.captures_input(),
        "a read without the row keeps the form"
    );
    assert_eq!(view.busy, Some("set_skill_binding"));

    let saved = serve(&backend, save).await;
    view.on_reply(&saved, &mut ctx);
    assert!(!view.captures_input(), "the row landed: the form closed");
    assert!(view.attach.is_some(), "the pane stays open on its rows");
    assert_eq!(view.busy, None);
    assert!(
        matches!(&view.notice, Some(Notice::Info(text)) if text.starts_with("attached to ")),
        "{:?}",
        view.notice
    );
}

/// The editor's "later edits kept" rule for the attachment form: a key typed while the save
/// was in flight keeps the form open on the landed row's token, so the next `Ctrl+S` writes
/// the edit over the row just saved; a save with nothing typed after it closes the form.
#[tokio::test]
async fn the_attach_form_keeps_edits_typed_during_its_save() {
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
    let mut view = LibraryView::default();
    let untouched = serve(&backend, &StoreRequest::Skills(scope.clone())).await;
    view.on_reply(&untouched, &mut ctx);
    let written = BindingKey::project(ids::SKILL_RUST_STYLE, ids::PROJECT_VULKAN);

    // `a` on `rust-style`; `j` to `vulkan-tutorials`; `Enter` opens a new form (`always`).
    view.on_key(key(KeyCode::Char('a')), &mut ctx);
    // MOD-127 M1 T4: the workspace row sits between `global` and the project's.
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    let [save] = requests.as_slice() else {
        panic!("exactly the attach was sent: {requests:?}");
    };

    // `Space` twice on the activation while the save is in flight: `always` becomes `off`.
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    let saved = serve(&backend, save).await;
    view.on_reply(&saved, &mut ctx);
    assert_eq!(view.busy, None, "the save landed");
    assert!(view.captures_input(), "the later edit keeps the form open");
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Info(text))
                if text.starts_with("attached to ") && text.contains("later edits kept")
        ),
        "{:?}",
        view.notice
    );
    let StoreReply::SkillWritten {
        outcome: SkillWrite::Attached {
            updated_at: token, ..
        },
        ..
    } = &saved
    else {
        panic!("the attach answers with its own outcome: {saved:?}");
    };
    let token = *token;

    // The next save writes the edit over the landed row, and nothing typed after it closes
    // the form.
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    let [again] = requests.as_slice() else {
        panic!("exactly the second attach was sent: {requests:?}");
    };
    let StoreRequest::SetSkillBinding {
        key: rewritten,
        expected,
        change: BindingChange::Attach(attachment),
        ..
    } = again
    else {
        panic!("not an attach: {again:?}");
    };
    assert_eq!(
        (*rewritten, *expected, attachment.activation),
        (written, Some(token), Activation::Off),
        "the kept edit is saved under the landed row's token"
    );
    let saved = serve(&backend, again).await;
    view.on_reply(&saved, &mut ctx);
    assert_eq!(view.busy, None, "the second save landed");
    assert!(
        !view.captures_input(),
        "nothing typed since: the form closed"
    );
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Info(text))
                if text.starts_with("attached to ") && !text.contains("later edits kept")
        ),
        "{:?}",
        view.notice
    );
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
    /// The scope's projects: none, unless [`Bench::in_vulkan`] (MOD-55 P7).
    projects: Vec<ProjectRef>,
}

impl Bench {
    fn new() -> Self {
        Self {
            scope: vulkan(),
            top_bar: TopBarState::default(),
            keys: Keys::compiled().clone(),
            theme: Theme::default(),
            emit: Emit::default(),
            projects: Vec::new(),
        }
    }

    /// [`Bench::new`] with the scope's one project listed, as the shell lists it: the active
    /// project agent help records its run in.
    fn in_vulkan() -> Self {
        Self {
            projects: vec![ProjectRef {
                project_id: ids::PROJECT_VULKAN,
                slug: "vulkan-tutorials".to_owned(),
                name: "Vulkan".to_owned(),
                position: 0,
            }],
            ..Self::new()
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &self.projects,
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

/// MOD-57 P2 (PD-3, F-12): an open draft claims the text rect inside its block, so the name,
/// versions and estimate in the block's title stay visible beside an in-pane editor; browse
/// (where `E` hands a selected row off) draws no draft and claims nothing.
#[test]
fn the_draft_claims_its_text_rect_and_browse_claims_nothing() {
    let bench = Bench::new();
    let area = Rect::new(0, 0, 100, 28);
    let drawn = |view: &LibraryView| {
        let cell = Cell::new(None);
        let ctx = bench.ctx().with_editor_area(&cell);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(area.width, area.height))
                .expect("a test terminal");
        terminal
            .draw(|frame| view.render(frame, area, &ctx))
            .expect("the frame draws");
        (terminal.backend().buffer().clone(), cell.get())
    };

    let (_, claim) = drawn(&LibraryView::default());
    assert_eq!(claim, None, "browse claims nothing");

    let target = Target::New {
        name: "docs-style".to_owned(),
        description: String::new(),
    };
    let view = LibraryView {
        mode: Mode::Editing(Editor::new(target, 0, None, "First line.\nSecond.\n")),
        ..LibraryView::default()
    };
    let (buffer, claim) = drawn(&view);
    let claim = claim.expect("the draft claims its text");
    // The content above the notice row, inside the draft's border (the keys are the shell's
    // hint row since MOD-67 M6 T2).
    assert_eq!(claim, Rect::new(1, 1, 98, 25));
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
    assert!(
        row(0).contains("docs-style \u{b7} new, saves v1"),
        "{:?}",
        row(0)
    );

    // `Ctrl+E` moves the draft into the pending handoff: while `$EDITOR` runs it is still
    // drawn (locked: the editor has the keys) and its text still claimed, so the in-pane
    // editor lands over the text with the title beside it, not over the whole body.
    let mut view = view;
    let mut ctx = bench.ctx();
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
    assert!(
        title.contains("docs-style \u{b7} new, saves v1"),
        "{title:?}"
    );
    let hint = view.key_hint(ctx.keys());
    assert!(hint.contains("the draft is in $EDITOR"), "{hint:?}");

    // Browse's `E` (F-12) has no draft to draw: the pane takes the tab body.
    let target = Target::New {
        name: "docs-style".to_owned(),
        description: String::new(),
    };
    let view = LibraryView {
        external: Some(Pending {
            editor: Editor::new(target, 0, None, "First line.\n"),
            resume: false,
        }),
        ..LibraryView::default()
    };
    assert_eq!(drawn(&view).1, None, "browse's `E` claims nothing");
}

/// A `MemStore` whose clock never moves unless the test moves it: every write it stamps
/// carries the same instant (HANDOFF MOD-59, scenario (b)).
fn frozen() -> (TestClock, Backend) {
    let clock = TestClock::new();
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    (clock, Backend::memory(store))
}

/// HANDOFF MOD-59 (a): another session re-describes the skill between our `EditSkill` (a
/// re-describe too) and the worker's re-read, so the re-read holds their description, not ours.
/// The edit's own `SkillWritten` still closes the form; before MOD-59 the content match never
/// held and the form refused `Esc` until the workspace changed.
#[tokio::test]
async fn an_edit_lands_although_another_session_redescribed_the_skill_before_the_reread() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    view.on_key(key(KeyCode::Tab), &mut ctx);
    type_text(&mut view, " Mine.", &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let edit = bench.one();
    assert!(matches!(edit, StoreRequest::EditSkill { .. }), "{edit:?}");
    let written = serve(&backend, &edit).await;
    let ours = snapshot_of(&written)
        .entry(ids::SKILL_RUST_STYLE)
        .expect("rust-style is in the re-read")
        .skill
        .updated_at;

    // Another session, over the row our rename left.
    let theirs = backend
        .writer()
        .expect("a memory backend has a writer")
        .update_skill(
            ids::SKILL_RUST_STYLE,
            ours,
            SkillPatch {
                name: None,
                description: Some("Theirs.".to_owned()),
            },
        )
        .await
        .expect("the other session's write");
    assert!(matches!(theirs, CasOutcome::Applied(_)), "{theirs:?}");
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;

    view.on_reply(&raced(written, read), &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert_eq!(
        view.notice,
        Some(Notice::Info("saved `rust-style`".to_owned()))
    );
}

/// MOD-59 DV-1: an attach whose form was edited during its save stays open, and its next
/// `Ctrl+S` carries the token of the row *this* write landed, not the re-read's row, which
/// another session wrote over in between. So their row is met with `SkillsStale`, never
/// silently overwritten.
#[tokio::test]
async fn kept_attach_edits_save_over_the_writes_own_row_not_the_racing_one() {
    let (clock, backend) = frozen();
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let written = BindingKey::project(ids::SKILL_RUST_STYLE, ids::PROJECT_VULKAN);

    // `a` on `rust-style`; `j` to `vulkan-tutorials`; `Enter` opens a new form (`always`);
    // `Space` twice while the save is in flight: `always` becomes `off`.
    view.on_key(key(KeyCode::Char('a')), &mut ctx);
    // MOD-127 M1 T4: the workspace row sits between `global` and the project's.
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let save = bench.one();
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    let reply = serve(&backend, &save).await;
    let ours = snapshot_of(&reply)
        .binding(written)
        .expect("the attach landed")
        .updated_at;

    // Another session, a second later, over the row our attach left.
    clock.advance(TimeDelta::seconds(1));
    let theirs = backend
        .writer()
        .expect("a memory backend has a writer")
        .set_skill_binding(
            written,
            Some(ours),
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 1,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the other session's write");
    assert!(matches!(theirs, CasOutcome::Applied(_)), "{theirs:?}");
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;

    view.on_reply(&raced(reply, read), &mut ctx);
    assert_eq!(view.busy, None, "the save landed");
    assert!(view.captures_input(), "the later edit keeps the form open");
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Info(text)) if text.contains("later edits kept")
        ),
        "{:?}",
        view.notice
    );

    view.on_key(ctrl('s'), &mut ctx);
    let again = bench.one();
    let StoreRequest::SetSkillBinding { expected, .. } = &again else {
        panic!("not an attach: {again:?}");
    };
    assert_eq!(
        *expected,
        Some(ours),
        "the kept edit saves over our own row's token"
    );
    let answer = serve(&backend, &again).await;
    assert!(
        matches!(
            answer,
            StoreReply::SkillsStale {
                what: StaleWhat::Binding(key),
                ..
            } if key == written
        ),
        "their row is a conflict, not an overwrite: {answer:?}"
    );
}

/// HANDOFF MOD-59 (b): a `MemStore` whose clock does not move stamps a second rename with
/// the instant the first one left, so the row's `updated_at` equals the token the form carried.
/// The rename still lands on its own reply; before MOD-59 the `updated_at != token` check never
/// held and the form wedged.
#[tokio::test]
async fn a_rename_at_the_stores_frozen_instant_still_lands() {
    let (_clock, backend) = frozen();
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    // The first rename moves the row from the fixture's instant to the clock's.
    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    view.on_key(key(KeyCode::Tab), &mut ctx);
    type_text(&mut view, "A", &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let first = bench.one();
    let reply = serve(&backend, &first).await;
    view.on_reply(&reply, &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);

    // The second opens on the clock's instant, and the store stamps it with the same one.
    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    view.on_key(key(KeyCode::Tab), &mut ctx);
    type_text(&mut view, "B", &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let second = bench.one();
    let StoreRequest::EditSkill { expected, .. } = &second else {
        panic!("not a rename: {second:?}");
    };
    assert_eq!(*expected, epoch(), "the form opened on the frozen instant");
    let reply = serve(&backend, &second).await;
    let landed = snapshot_of(&reply)
        .entry(ids::SKILL_RUST_STYLE)
        .expect("rust-style is in the re-read");
    assert!(
        landed.skill.description.ends_with("AB"),
        "the rename applied"
    );
    assert_eq!(
        landed.skill.updated_at, *expected,
        "precondition: the row carries the very token the rename sent"
    );

    view.on_reply(&reply, &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert_eq!(
        view.notice,
        Some(Notice::Info("saved `rust-style`".to_owned()))
    );
}

/// HANDOFF MOD-59 (b) for an attachment: a change to a row stamped at the store's frozen
/// instant lands, though the row it leaves carries the token the form sent.
#[tokio::test]
async fn an_attach_over_a_row_stamped_at_the_same_instant_still_lands() {
    let (_clock, backend) = frozen();
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    // `a` on `rust-style`; `j` to `vulkan-tutorials`; `Enter` opens a new form; save it.
    view.on_key(key(KeyCode::Char('a')), &mut ctx);
    // MOD-127 M1 T4: the workspace row sits between `global` and the project's.
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Char('j')), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let first = bench.one();
    let reply = serve(&backend, &first).await;
    view.on_reply(&reply, &mut ctx);
    assert_eq!(view.busy, None);
    assert!(!view.captures_input(), "the first attach closed its form");

    // `Enter` on the row it left: the form opens on the frozen instant; `Space` twice turns
    // `always` into `off`.
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    view.on_key(key(KeyCode::Char(' ')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let second = bench.one();
    let StoreRequest::SetSkillBinding { expected, .. } = &second else {
        panic!("not an attach: {second:?}");
    };
    assert_eq!(
        *expected,
        Some(epoch()),
        "the form opened on the frozen instant"
    );
    let reply = serve(&backend, &second).await;
    assert!(
        !matches!(reply, StoreReply::SkillsStale { .. }),
        "the change applied: {reply:?}"
    );

    view.on_reply(&reply, &mut ctx);
    assert_eq!(view.busy, None, "the change landed");
    assert!(
        !view.captures_input(),
        "nothing typed since: the form closed"
    );
    assert!(
        matches!(&view.notice, Some(Notice::Info(text)) if text.starts_with("attached to ")),
        "{:?}",
        view.notice
    );
}

/// MOD-59 D4: a read served after the save, which already shows the saved version, still is
/// not the save's answer. Only the save's own `SkillWritten` closes the editor.
#[tokio::test]
async fn a_read_that_shows_the_saved_version_does_not_land_the_save() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    view.on_key(key(KeyCode::Char('e')), &mut ctx);
    view.on_key(key(KeyCode::Char('x')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let save = bench.one();
    let saved = serve(&backend, &save).await;
    let shows = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    assert_eq!(
        snapshot_of(&shows)
            .head(ids::SKILL_RUST_STYLE)
            .map(|row| row.version),
        Some(3),
        "precondition: the read holds the saved version"
    );

    view.on_reply(&shows, &mut ctx);
    assert!(
        matches!(view.mode, Mode::Editing(_)),
        "a read is not the save's answer: {:?}",
        view.mode
    );
    assert_eq!(view.busy, Some("save_skill_version"), "still in flight");

    view.on_reply(&saved, &mut ctx);
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Info(text)) if text.starts_with("saved v3 \u{b7} ~")
        ),
        "{:?}",
        view.notice
    );
}

/// MOD-67 M6 D4: the Library's key-naming notices with their key unbound.
#[test]
fn the_library_notices_without_their_keys() {
    assert_eq!(
        skill_changed_elsewhere(None),
        "changed elsewhere since you opened it \u{2014} your text is kept"
    );
    assert_eq!(
        binding_changed_elsewhere(None),
        "this attachment changed elsewhere \u{2014} your form is kept"
    );
    assert!(version_changed_elsewhere(3, None).ends_with("saving writes it as v4"));
    assert!(version_changed_elsewhere(3, Some("F2")).ends_with("F2 saves it as v4"));
    assert_eq!(
        landed_unread("saved v3", "gone", None),
        "saved v3 \u{2014} the re-read failed: gone"
    );
}

/// MOD-67 M6 D4: a landed-unread write names the reload key in force through
/// `LIBRARY_BROWSE`.
#[tokio::test]
async fn a_rebound_reload_key_is_named_by_a_landed_unread_write() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench {
        keys: crate::keys::load_str("version = 1\n[skills.library]\nreload = \"f5\"\n")
            .expect("loads"),
        ..Bench::new()
    };
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    view.on_key(key(KeyCode::Char('e')), &mut ctx);
    view.on_key(key(KeyCode::Char('x')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let _save = bench.one();
    view.on_reply(
        &unread(SkillWrite::Versioned {
            skill: ids::SKILL_RUST_STYLE,
            version: 3,
        }),
        &mut ctx,
    );
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Error(text))
                if text.contains("the re-read failed, F5 reloads: store unreachable: gone")
        ),
        "{:?}",
        view.notice
    );
}

/// MOD-59 D5: a save that applied although its re-read failed closes the editor, says what
/// landed and that the re-read failed, and keeps drawing the library the view held.
#[tokio::test]
async fn a_save_whose_reread_failed_lands_and_keeps_the_library_drawn() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    let before = view.snapshot.clone();

    view.on_key(key(KeyCode::Char('e')), &mut ctx);
    view.on_key(key(KeyCode::Char('x')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let _save = bench.one();

    view.on_reply(
        &unread(SkillWrite::Versioned {
            skill: ids::SKILL_RUST_STYLE,
            version: 3,
        }),
        &mut ctx,
    );
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(view.sent.is_none(), "{:?}", view.sent);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Error(text))
                if text.starts_with("saved v3 \u{b7} ~")
                    && text.contains("the re-read failed, r reloads: store unreachable: gone")
        ),
        "{:?}",
        view.notice
    );
    assert_eq!(view.snapshot, before, "the held library stays drawn");
    assert_eq!(view.unavailable, None, "there is a library to draw");
}

/// MOD-59 D5: a create whose re-read failed lands with nothing to select, and the pane says
/// the library is unavailable only because the view held none.
#[test]
fn a_create_whose_reread_failed_is_unavailable_only_when_nothing_was_held() {
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let target = Target::New {
        name: "docs-style".to_owned(),
        description: String::new(),
    };
    let mut view = LibraryView {
        busy: Some("create_skill"),
        sent: Some(Sent::Create {
            body: "B.\n".to_owned(),
        }),
        mode: Mode::Editing(Editor::new(target, 0, None, "B.\n")),
        ..LibraryView::default()
    };

    view.on_reply(
        &unread(SkillWrite::Created {
            skill: SkillId::new(),
            name: "docs-style".to_owned(),
        }),
        &mut ctx,
    );
    assert_eq!(view.unavailable.as_deref(), Some("store unreachable: gone"));
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert_eq!(view.busy, None);
    assert!(
        matches!(
            &view.notice,
            Some(Notice::Error(text)) if text.starts_with("created `docs-style` v1")
        ),
        "{:?}",
        view.notice
    );
}

/// MOD-59 review L1: `send` stores `busy` and `sent` together, so a landing whose `Sent` is
/// another write's cannot happen. Were it to, the write has still landed: the draft closes on
/// an error notice rather than stay "saving\u{2026}" with nothing in flight.
#[test]
fn a_landing_without_its_own_sent_falls_back_to_browse() {
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let target = Target::New {
        name: "docs-style".to_owned(),
        description: String::new(),
    };
    let mut view = LibraryView {
        busy: Some("edit_skill"),
        sent: Some(Sent::Create {
            body: "B.\n".to_owned(),
        }),
        mode: Mode::Editing(Editor::new(target, 0, None, "B.\n")),
        notice: Some(Notice::Info(SAVING.to_owned())),
        ..LibraryView::default()
    };

    view.on_reply(
        &unread(SkillWrite::Edited {
            skill: ids::SKILL_RUST_STYLE,
            name: "rust-style".to_owned(),
        }),
        &mut ctx,
    );
    assert_eq!(view.busy, None);
    assert!(view.sent.is_none());
    assert!(matches!(view.mode, Mode::Browse), "{:?}", view.mode);
    assert!(
        matches!(&view.notice, Some(Notice::Error(text)) if text.contains("edit_skill")),
        "{:?}",
        view.notice
    );
}

/// MOD-59 D4, H-5: a `SkillWritten` for a write other than the one in flight lands nothing;
/// with no snapshot it cannot even be scope-checked, so it touches neither the pane nor the
/// notice.
#[tokio::test]
async fn a_skill_written_for_another_write_does_not_land() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    view.on_key(key(KeyCode::Tab), &mut ctx);
    type_text(&mut view, "x", &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let _edit = bench.one();
    assert_eq!(view.busy, Some("edit_skill"));

    let versioned = SkillWrite::Versioned {
        skill: ids::SKILL_RUST_STYLE,
        version: 3,
    };
    view.on_reply(
        &StoreReply::SkillWritten {
            snapshot: Ok(Box::new(snapshot_of(&read).clone())),
            outcome: versioned.clone(),
        },
        &mut ctx,
    );
    assert_eq!(view.busy, Some("edit_skill"), "not the rename's answer");
    assert!(matches!(view.mode, Mode::Info(_)), "{:?}", view.mode);

    view.on_reply(&unread(versioned), &mut ctx);
    assert_eq!(view.busy, Some("edit_skill"));
    assert_eq!(view.unavailable, None);
    assert_eq!(view.notice, Some(Notice::Info(SAVING.to_owned())));
}

/// MOD-59 review L8: a late refusal of another skill write (one a scope change dropped) frees
/// nothing; the refusal of the write in flight does, and the form keeps its text. The
/// Requirements tab's guard (MOD-39 review #3).
#[tokio::test]
async fn only_the_write_in_flight_is_freed_by_its_refusal() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);

    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    view.on_key(key(KeyCode::Tab), &mut ctx);
    type_text(&mut view, "x", &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let _edit = bench.one();
    assert_eq!(view.busy, Some("edit_skill"));

    view.on_reply(
        &StoreReply::Failed {
            request: "save_skill_version",
            message: "an older refusal".to_owned(),
        },
        &mut ctx,
    );
    assert_eq!(view.busy, Some("edit_skill"), "still in flight");
    assert!(view.sent.is_some(), "with what it carries");
    assert_eq!(view.notice, Some(Notice::Info(SAVING.to_owned())));

    view.on_reply(
        &StoreReply::Failed {
            request: "edit_skill",
            message: "refused".to_owned(),
        },
        &mut ctx,
    );
    assert_eq!(view.busy, None);
    assert!(view.sent.is_none());
    assert_eq!(view.notice, Some(Notice::Error("refused".to_owned())));
    assert!(
        matches!(view.mode, Mode::Info(_)),
        "the form keeps its text"
    );
}

/// MOD-9 D127, D134 (milestone 3's review finding 6): a skill with no version row — only a
/// hand-written row reaches the state, so the reply is doctored — opens the editor on an
/// empty body with head token 0, and the save asks the writer for v1. `i` and `a` are not
/// blocked; the version, base and diff keys have nothing to act on and stay inert.
#[tokio::test]
async fn a_skill_with_no_version_opens_an_empty_editor_on_token_0() {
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
    let mut view = LibraryView::default();
    let StoreReply::Skills(mut snapshot) =
        serve(&backend, &StoreRequest::Skills(scope.clone())).await
    else {
        panic!("the read answers `Skills`");
    };
    // The cursor starts on `rust-style`; strip its versions.
    assert_eq!(snapshot.skills[0].skill.id, ids::SKILL_RUST_STYLE);
    snapshot.skills[0].versions.clear();
    view.on_reply(&StoreReply::Skills(snapshot), &mut ctx);

    for c in [',', '.', 'b', 'd'] {
        view.on_key(key(KeyCode::Char(c)), &mut ctx);
        assert!(matches!(view.mode, Mode::Browse), "`{c}`: {:?}", view.mode);
        assert_eq!(
            (view.shown, view.base, view.pane),
            (None, None, Pane::Body),
            "`{c}` has no version to act on"
        );
        assert_eq!(view.notice, None, "`{c}` says nothing");
    }
    assert!(sent(&emit).is_empty(), "the inert keys send nothing");

    view.on_key(key(KeyCode::Char('i')), &mut ctx);
    assert!(
        matches!(view.mode, Mode::Info(_)),
        "`i` opens the info form (D134): {:?}",
        view.mode
    );
    view.mode = Mode::Browse;
    view.on_key(key(KeyCode::Char('a')), &mut ctx);
    assert!(
        view.attach.is_some(),
        "`a` opens the attachments pane (D134)"
    );
    view.attach = None;

    view.on_key(key(KeyCode::Char('E')), &mut ctx);
    let pending = view
        .external
        .take()
        .expect("`E` hands an editor to $EDITOR");
    assert_eq!(
        (
            pending.editor.token,
            pending.editor.from,
            pending.editor.area.text()
        ),
        (0, None, "")
    );
    let _ = emit.take();

    view.on_key(key(KeyCode::Char('e')), &mut ctx);
    let Mode::Editing(editor) = &view.mode else {
        panic!("`e` opens the editor: {:?}", view.mode);
    };
    assert_eq!(
        (editor.token, editor.from, editor.area.text()),
        (0, None, ""),
        "an empty body over head token 0"
    );
    for c in "Body.".chars() {
        view.on_key(key(KeyCode::Char(c)), &mut ctx);
    }
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    let [
        StoreRequest::SaveSkillVersion {
            skill,
            expected,
            body,
            ..
        },
    ] = requests.as_slice()
    else {
        panic!("exactly one version save was sent: {requests:?}");
    };
    assert_eq!(
        (*skill, *expected, body.as_str()),
        (ids::SKILL_RUST_STYLE, 0, "Body.")
    );
}

/// D77: a blank body is refused by the view, and the refusal sends nothing.
#[tokio::test]
async fn a_blank_body_dispatches_no_request() {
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
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    view.on_key(key(KeyCode::Char('n')), &mut ctx);
    for c in "blank".chars() {
        view.on_key(key(KeyCode::Char(c)), &mut ctx);
    }
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    for c in "  ".chars() {
        view.on_key(key(KeyCode::Char(c)), &mut ctx);
    }
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    let requests = sent(&emit);
    assert!(requests.is_empty(), "the refused save sent {requests:?}");
    assert_eq!(view.busy, None);
    assert_eq!(
        view.notice,
        Some(Notice::Error(BLANK_SKILL_BODY.to_owned()))
    );
}

/// The view derives `Debug` down to the open editor and the write in flight, whose texts are
/// bodies: lengths only, as the draft's `TextArea`.
#[test]
fn an_open_editor_and_a_sent_body_debug_print_lengths_not_text() {
    let editor = Editor::new(
        Target::Version {
            skill: ids::SKILL_TESTS,
            name: "tests".to_owned(),
        },
        1,
        Some(1),
        "secret original",
    );
    let view = LibraryView {
        mode: Mode::Editing(editor),
        sent: Some(Sent::Version {
            body: "secret sent".to_owned(),
        }),
        ..LibraryView::default()
    };
    let shown = format!("{view:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("original_len: 15"), "{shown}");
    assert!(shown.contains("body_len: 11"), "{shown}");
    let create = format!(
        "{:?}",
        Sent::Create {
            body: "secret body".to_owned(),
        }
    );
    assert!(!create.contains("secret"), "{create}");
}

// --- MOD-55: agent help -------------------------------------------------------------------

/// The open editor.
fn editor(view: &LibraryView) -> &Editor {
    match &view.mode {
        Mode::Editing(editor) => editor,
        other => panic!("an editor is open: {other:?}"),
    }
}

/// A fresh read, then `e` on `rust-style` (the cursor's first row): the editor over v2.
async fn edit_rust_style(view: &mut LibraryView, bench: &Bench, ctx: &mut Ctx<'_>) {
    let backend = Backend::memory(MemStore::demo());
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, ctx);
    view.on_key(key(KeyCode::Char('e')), ctx);
    assert_eq!(
        editor(view).target.name(),
        "rust-style",
        "the cursor starts on rust-style"
    );
}

/// `Ctrl+G`, one enabled agent read, `request` asked. The `EditHelp` it sent.
fn ask_help(
    view: &mut LibraryView,
    bench: &Bench,
    ctx: &mut Ctx<'_>,
    request: &str,
) -> StoreRequest {
    assert_eq!(view.on_key(ctrl('g'), ctx), Handled::Consumed);
    let agents = bench.one();
    assert!(matches!(agents, StoreRequest::Agents), "{agents:?}");
    view.on_reply(
        &StoreReply::Agents(vec![agent_fixtures::summary("scripted", true)]),
        ctx,
    );
    type_text(view, request, ctx);
    view.on_key(key(KeyCode::Enter), ctx);
    bench.one()
}

/// The help's turn: accepted, `reply` in one chunk, ended on `EndTurn`.
fn reply_with(view: &mut LibraryView, ctx: &mut Ctx<'_>, reply: &str) {
    view.on_reply(&agent_fixtures::accepted(StepId::new()), ctx);
    view.on_reply(&agent_fixtures::chunk(reply), ctx);
    view.on_reply(&agent_fixtures::ended(StopReason::EndTurn), ctx);
}

/// LV-1 (P7): with no project in the workspace there is nowhere to record the run: `Ctrl+G`
/// is refused with a notice, no help opens and nothing is sent.
#[tokio::test]
async fn ctrl_g_without_a_project_is_refused() {
    let bench = Bench::new();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    let _ = bench.emit.take();
    assert_eq!(view.on_key(ctrl('g'), &mut ctx), Handled::Consumed);
    assert_eq!(view.notice, Some(Notice::Error(NO_PROJECT.to_owned())));
    assert!(editor(&view).help.is_none());
    assert!(bench.emit.take().is_empty(), "nothing is sent");
}

/// LV-2 (P7, A-4): the request names the active project (the scope's first) and the skill,
/// and carries the draft as it was when the help opened.
#[tokio::test]
async fn ctrl_g_sends_edit_help_for_the_skill_in_the_first_project() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    let _ = bench.emit.take();
    let request = ask_help(&mut view, &bench, &mut ctx, "shorter");
    let StoreRequest::EditHelp {
        project_id, prompt, ..
    } = &request
    else {
        panic!("an EditHelp: {request:?}");
    };
    assert_eq!(*project_id, ids::PROJECT_VULKAN);
    assert_eq!(
        prompt.target,
        HelpTarget::Skill {
            name: "rust-style".to_owned()
        }
    );
    assert_eq!(
        prompt.body,
        "Prefer `expect` with a reason. One error enum per crate."
    );
    assert_eq!(prompt.request, "shorter");
}

/// The blueprint's "an empty body is allowed": a new skill's blank editor offers the help,
/// named after the skill `n` is creating.
#[tokio::test]
async fn ctrl_g_in_a_new_skill_s_blank_editor_asks_for_it_by_name() {
    let backend = Backend::memory(MemStore::demo());
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    let read = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&read, &mut ctx);
    view.on_key(key(KeyCode::Char('n')), &mut ctx);
    type_text(&mut view, "fresh", &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    view.on_key(key(KeyCode::Enter), &mut ctx);
    assert_eq!(editor(&view).area.text(), "");
    let request = ask_help(&mut view, &bench, &mut ctx, "write it");
    let StoreRequest::EditHelp { prompt, .. } = &request else {
        panic!("an EditHelp: {request:?}");
    };
    assert_eq!(
        prompt.target,
        HelpTarget::Skill {
            name: "fresh".to_owned()
        }
    );
    assert_eq!(prompt.body, "");
}

/// `Ctrl+G` while a save is in flight: the in-flight notice, as `Ctrl+E` and `Esc` say it.
#[tokio::test]
async fn ctrl_g_is_refused_while_a_save_is_in_flight() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    view.on_key(key(KeyCode::Char('Z')), &mut ctx);
    view.on_key(ctrl('s'), &mut ctx);
    assert!(matches!(bench.one(), StoreRequest::SaveSkillVersion { .. }));
    view.on_key(ctrl('g'), &mut ctx);
    assert_eq!(
        view.notice,
        Some(Notice::Error(
            "`save_skill_version` is still in flight".to_owned()
        ))
    );
    assert!(editor(&view).help.is_none());
    assert!(bench.emit.take().is_empty());
}

/// While the help is open it takes every key and paste: the draft is locked, `Ctrl+S`,
/// `Ctrl+E` and `Ctrl+G` are refused with the help's notice, and `Esc` leaves the help (not
/// the editor).
#[tokio::test]
async fn an_open_help_locks_the_draft_and_refuses_ctrl_s_and_ctrl_e() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    view.on_key(ctrl('g'), &mut ctx);
    let _ = bench.emit.take();
    let before = editor(&view).area.text().to_owned();
    type_text(&mut view, "zzz", &mut ctx);
    assert!(view.on_paste("pasted"));
    for c in ['s', 'e', 'g'] {
        assert_eq!(view.on_key(ctrl(c), &mut ctx), Handled::Consumed);
        assert_eq!(
            view.notice,
            Some(Notice::Info(
                "agent help is open \u{2014} Esc leaves it first".to_owned()
            )),
            "Ctrl+{c}"
        );
    }
    assert_eq!(editor(&view).area.text(), before, "the draft is locked");
    assert!(bench.emit.take().is_empty(), "no save, no $EDITOR, no help");
    assert!(view.external.is_none());
    assert!(view.captures_input());

    view.on_key(key(KeyCode::Esc), &mut ctx);
    assert!(editor(&view).help.is_none(), "Esc closes the help");
    assert_eq!(view.notice, None);
    view.on_key(key(KeyCode::Char('z')), &mut ctx);
    assert_eq!(editor(&view).area.text(), format!("z{before}"));
}

/// An accepted proposal replaces the draft and sends nothing; `Ctrl+S` then saves it as the
/// next version. `original` is untouched, so `Esc` still asks first.
#[tokio::test]
async fn an_accepted_proposal_replaces_the_draft_and_ctrl_s_saves_it() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    let _ = bench.emit.take();
    ask_help(&mut view, &bench, &mut ctx, "shorter");
    let original = editor(&view).original.clone();
    reply_with(&mut view, &mut ctx, "Here:\n```\nUse `expect`.\n```\n");
    assert!(editor(&view).help.is_some(), "the proposal is shown");
    assert_eq!(
        view.on_key(key(KeyCode::Enter), &mut ctx),
        Handled::Consumed
    );

    let open = editor(&view);
    assert!(open.help.is_none(), "accepting closes the help");
    assert_eq!(
        open.area.text(),
        "Use `expect`.",
        "the sent body's ending kept"
    );
    assert_eq!(open.original, original, "Esc still asks first");
    assert_eq!(view.notice, Some(Notice::Info(accepted(Some("Ctrl+s")))));
    assert!(bench.emit.take().is_empty(), "accepting sends nothing");

    view.on_key(ctrl('s'), &mut ctx);
    let save = bench.one();
    assert!(
        matches!(&save, StoreRequest::SaveSkillVersion { expected: 2, body, .. }
            if body.as_str() == "Use `expect`."),
        "{save:?}"
    );
}

/// The save gate still runs after an accept: a proposal that says what the head says is not
/// saved as a duplicate version, and a blank one is refused (D77). Neither sends anything.
#[tokio::test]
async fn an_accepted_proposal_still_meets_the_save_gate() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    // The draft drifts from the head; the agent puts the head's text back.
    view.on_key(key(KeyCode::Char('Z')), &mut ctx);
    let _ = bench.emit.take();
    ask_help(&mut view, &bench, &mut ctx, "undo that");
    reply_with(
        &mut view,
        &mut ctx,
        "```\nPrefer `expect` with a reason. One error enum per crate.\n```\n",
    );
    view.on_key(key(KeyCode::Char('y')), &mut ctx);
    assert_eq!(view.notice, Some(Notice::Info(accepted(Some("Ctrl+s")))));
    view.on_key(ctrl('s'), &mut ctx);
    assert_eq!(
        view.notice,
        Some(Notice::Info(
            "v2 already says this \u{2014} nothing to save".to_owned()
        ))
    );
    assert!(bench.emit.take().is_empty(), "the duplicate is not sent");

    ask_help(&mut view, &bench, &mut ctx, "empty it");
    reply_with(&mut view, &mut ctx, "```\n \n```\n");
    view.on_key(key(KeyCode::Enter), &mut ctx);
    assert_eq!(editor(&view).area.text(), " ");
    assert_eq!(
        view.notice,
        Some(Notice::Error(BLANK_SKILL_BODY.to_owned())),
        "the $EDITOR return's check, on accept"
    );
    view.on_key(ctrl('s'), &mut ctx);
    assert_eq!(
        view.notice,
        Some(Notice::Error(BLANK_SKILL_BODY.to_owned()))
    );
    assert!(bench.emit.take().is_empty(), "the blank body is not sent");
    assert_eq!(view.busy, None);
}

/// The editor's `Debug` carries the help's (lengths only): no draft text through it.
#[tokio::test]
async fn an_open_help_debugs_without_the_draft() {
    let bench = Bench::in_vulkan();
    let mut ctx = bench.ctx();
    let mut view = LibraryView::default();
    edit_rust_style(&mut view, &bench, &mut ctx).await;
    view.on_key(ctrl('g'), &mut ctx);
    let shown = format!("{:?}", editor(&view));
    assert!(shown.contains("help: Some("), "{shown}");
    assert!(!shown.contains("One error enum"), "{shown}");
}

// ---- MOD-115 M2 T7: the panes, motion by focus, the location ---------------------------

/// A view browsing the demo library, the cursor on its first skill.
async fn browsing(bench: &Bench) -> LibraryView {
    let backend = Backend::memory(MemStore::demo());
    let mut view = LibraryView::default();
    let reply = serve(&backend, &StoreRequest::Skills(bench.scope.clone())).await;
    view.on_reply(&reply, &mut bench.ctx());
    assert!(
        view.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.skills.len() >= 2),
        "the demo library has two skills"
    );
    view
}

/// MOD-115 M2 D2: the Skills tab's default layout is the 32-cell list both views drew, and
/// the browse frame claims exactly the old `[Length(32), Min(1)]` split.
#[tokio::test]
async fn the_browse_frame_claims_the_32_cell_list() {
    use crate::ui::shell::{ListSize, Panes};
    assert_eq!(LAYOUT.list, ListSize::Cells(LIST_WIDTH));
    assert_eq!(LIST_WIDTH, 32);
    assert_eq!(SkillsTab::new().panes(), Panes::ListDetail(LAYOUT));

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

/// MOD-115 M2 §7: with the list focused, motion moves the cursor; with the detail focused
/// it scrolls the pane and the cursor stays; with the activity pane focused nothing moves.
#[tokio::test]
async fn motion_follows_the_focused_pane() {
    use crate::ui::shell::PaneId;
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.pane_rows.set(10);
    let press = |view: &mut LibraryView, focus: PaneId, code: KeyCode| {
        view.on_key(key(code), &mut bench.ctx().with_focus(focus))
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
    assert_eq!(view.cursor, 1, "the list's");
    assert!(bench.emit.take().is_empty());
}

/// MOD-115 M2 §8: the cursor goes back to a row while browsing (the head's body from its
/// top, as a move shows it), clamped to the library; never under an open prompt, and not
/// for a cursor this view did not write.
#[tokio::test]
async fn the_cursor_is_restored_only_while_browsing() {
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.scroll = Scroll::at(3);
    assert!(view.restore_cursor("1"));
    assert_eq!((view.cursor, view.scroll.offset()), (1, 0));
    assert!(view.restore_cursor("99"));
    let last = view.snapshot.as_ref().map_or(0, |s| s.skills.len() - 1);
    assert_eq!(view.cursor, last, "clamped");
    assert!(!view.restore_cursor("not a row"));
    assert_eq!(view.cursor, last, "an unreadable cursor moves nothing");

    view.mode = Mode::Naming {
        field: TextField::new(),
    };
    assert!(!view.restore_cursor("0"));
    assert_eq!(view.cursor, last, "the prompt keeps the row");
}

/// MOD-115 M2 §8, RV3 (review M2): the location names the skill under the cursor as well as
/// its row (`{index}:{id}`). A skill created before it moves its row, and the cursor goes
/// back onto the same skill; a skill that is gone falls back to the row, clamped.
#[tokio::test]
async fn the_cursor_finds_its_skill_after_the_library_changed() {
    let bench = Bench::new();
    let mut view = browsing(&bench).await;
    view.on_key(key(KeyCode::Char('j')), &mut bench.ctx());
    let skill = view.snapshot.as_ref().expect("read").skills[1].skill.id;
    let at = view.location_cursor();
    assert_eq!(at, format!("1:{skill}"));

    let snapshot = view.snapshot.as_mut().expect("read");
    let mut created = snapshot.skills[0].clone();
    created.skill.id = SkillId::new();
    created.skill.name = "aaa-docs".to_owned();
    snapshot.skills.insert(0, created);
    view.cursor = 0;
    assert!(view.restore_cursor(&at));
    assert_eq!(view.cursor, 2, "on the same skill, a row down");

    let snapshot = view.snapshot.as_mut().expect("read");
    snapshot.skills.retain(|entry| entry.skill.id != skill);
    view.cursor = 0;
    assert!(view.restore_cursor(&at));
    assert_eq!(view.cursor, 1, "the skill is gone: its row");
}

// ---- MOD-115 M4 L-skills: the view on the kit ----------------------------------------------

/// `view` drawn at `width` x `height` through `ctx`, as the buffer and its rows.
fn frame_of(
    view: &LibraryView,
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

/// MOD-115 M4 MD-A: the prompts' hints name `field.submit` through `LIBRARY_PROMPT`, so a
/// rebound one shows its chord; `Esc` stays the field's (M2 MD7).
#[test]
fn the_prompt_hints_name_the_submit_key_in_force() {
    let rebound = crate::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
        .expect("the key file loads");
    let naming = LibraryView {
        mode: Mode::Naming {
            field: TextField::new(),
        },
        ..LibraryView::default()
    };
    let import = LibraryView {
        mode: Mode::ImportPath {
            field: TextField::new(),
        },
        ..LibraryView::default()
    };
    assert_eq!(
        naming.key_hint(Keys::compiled()),
        "Enter next \u{b7} Esc cancel"
    );
    assert_eq!(naming.key_hint(&rebound), "Ctrl+t next \u{b7} Esc cancel");
    assert_eq!(
        import.key_hint(Keys::compiled()),
        "Enter import \u{b7} Esc cancel"
    );
    assert_eq!(import.key_hint(&rebound), "Ctrl+t import \u{b7} Esc cancel");
}

/// MOD-115 M4 MD-A: what a prompt's field passes resolves from the chord pressed
/// (`Ctx::pressed`), not the event delivered: with `field.line_down` on `ctrl-n` the shell
/// delivers the canonical `Down`, which the one-line field passes; the pressed `ctrl-n` is a
/// chord the modal stack passes on, a pressed `Down` is swallowed.
#[test]
fn a_prompt_resolves_what_its_field_passes_from_the_chord_pressed() {
    let bench = Bench::new();
    let chord = |spec: &str| crate::keys::KeyChord::parse_strict(spec).expect("a valid spec");
    let down = key(KeyCode::Down);
    for mode in [
        Mode::Naming {
            field: TextField::new(),
        },
        Mode::ImportPath {
            field: TextField::new(),
        },
    ] {
        let mut view = LibraryView {
            mode,
            ..LibraryView::default()
        };
        assert_eq!(
            view.on_key(down, &mut bench.ctx().with_pressed(down, chord("ctrl-n"))),
            Handled::Pass,
            "a pressed `ctrl-n` delivered as `Down` passes"
        );
        assert_eq!(
            view.on_key(down, &mut bench.ctx().with_pressed(down, chord("down"))),
            Handled::Consumed,
            "a pressed `Down` is swallowed"
        );
        assert!(view.captures_input(), "the prompt stays");
    }
}

/// MOD-115 M4 E5, MOD-85: the list's cursor is the kit's gutter and band, legible without
/// colour (the band reverses), not `selected` on the text alone; the list and the body are
/// rounded kit panes.
#[tokio::test]
async fn the_list_cursor_is_the_gutter_and_band() {
    use ratatui::style::Modifier;
    let bench = Bench::new();
    let view = browsing(&bench).await;
    for theme in [Theme::default(), Theme::monochrome()] {
        let bench = Bench {
            theme,
            ..Bench::new()
        };
        let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 28);
        assert!(rows[0].starts_with('\u{256d}'), "rounded: {rows:#?}");
        assert_eq!(buffer[(1, 1)].symbol(), GUTTER, "{rows:#?}");
        assert_eq!(buffer[(1, 2)].symbol(), " ", "only the cursor's row");
        let band = |y: u16| {
            let cell = &buffer[(5, y)];
            (cell.bg, cell.modifier.contains(Modifier::REVERSED))
        };
        let selected = (
            theme.selected.bg.unwrap_or(ratatui::style::Color::Reset),
            theme.selected.add_modifier.contains(Modifier::REVERSED),
        );
        assert_eq!(band(1), selected, "the cursor's row is banded");
        assert_ne!(band(2), selected, "the next row is not");
        // The band runs past the text, to the pane's edge.
        assert_eq!(buffer[(30, 1)].bg, selected.0);
    }
}

/// MOD-115 M4 C4: an open prompt holds the keyboard, so the pane it is drawn in is the
/// focused one, in the tab's accent with the prompt's keys on its bottom border, and the
/// list is not, whatever the shell's focus says.
#[test]
fn an_open_prompt_holds_the_focus_and_its_hints() {
    let bench = Bench::new();
    let view = LibraryView {
        mode: Mode::Naming {
            field: TextField::new(),
        },
        snapshot: Some(SkillsSnapshot {
            mcp_servers: Vec::new(),
            skills: Vec::new(),
            commands: Vec::new(),
            env_presets: Vec::new(),
            global: Vec::new(),
            workspaces: Vec::new(),
            projects: Vec::new(),
            bundles: skills::BundleSnapshot::default(),
        }),
        ..LibraryView::default()
    };
    let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 20);
    let accent = bench.theme.tab_accent(SkillsTab::ID.0);
    assert_eq!(
        Some(buffer[(32, 0)].fg),
        accent.fg,
        "the prompt's pane: {rows:#?}"
    );
    assert_eq!(
        Some(buffer[(0, 0)].fg),
        bench.theme.border_faint.fg,
        "not the list"
    );
    let bottom = &rows[18];
    let detail: String = bottom.chars().skip(32).collect();
    assert!(detail.contains("Enter next"), "the prompt's pane: {bottom}");
    let list: String = bottom.chars().take(32).collect();
    assert!(!list.contains("Enter"), "no hint on the list: {bottom}");
    assert!(rows[0].contains("new skill"), "{rows:#?}");
    assert!(
        rows.iter().any(|row| row.contains("name")),
        "the prompt is a form row: {rows:#?}"
    );
}

/// MOD-115 M4 E5 (MOD-82 carried), T3: the body's title names no key; while its lines
/// overflow it, the scroll keys close the hints of the body pane, shown when it is focused,
/// after the view's own keys, so a pane too narrow for them all drops those first, whole (the
/// scrollbar still says it scrolls). The list's hints never carry them.
#[tokio::test]
async fn the_scroll_keys_close_the_focused_body_and_no_title_names_a_key() {
    use crate::ui::shell::PaneId;
    let bench = Bench::new();
    let view = browsing(&bench).await;
    let (_, rows) = frame_of(&view, &bench.ctx(), 100, 6);
    assert!(rows[0].contains("rust-style v2 (head v2)"), "{rows:#?}");
    assert!(
        rows.iter().all(|row| !row.contains("J/K")),
        "list focused: {rows:#?}"
    );
    let focused = bench.ctx().with_focus(PaneId::Detail);
    let (_, rows) = frame_of(&view, &focused, 100, 6);
    assert!(!rows[0].contains("J/K"), "no key in a title: {rows:#?}");
    let narrow: String = rows[4].chars().skip(32).collect();
    assert!(
        narrow.starts_with("\u{2570}\u{2500},/. version \u{b7} b base \u{b7} d diff")
            && narrow.contains(" \u{2026}"),
        "the view's keys lead, cut by whole keys: {rows:#?}"
    );
    assert!(
        !narrow.contains("J/K"),
        "the scroll keys drop first: {narrow}"
    );
    let (_, rows) = frame_of(&view, &focused, 140, 4);
    let wide = &rows[2];
    let (own, scroll) = (
        wide.find("b base"),
        wide.find("J/K scroll \u{b7} PgUp/PgDn page"),
    );
    assert!(
        own.zip(scroll).is_some_and(|(own, scroll)| own < scroll),
        "wide enough, the scroll keys close the hints: {wide}"
    );
}

/// Whether `cell` is drawn in `style`: its colours where it names them, and its modifiers.
fn in_style(cell: &ratatui::buffer::Cell, style: ratatui::style::Style) -> bool {
    style.fg.is_none_or(|fg| cell.fg == fg)
        && style.bg.is_none_or(|bg| cell.bg == bg)
        && cell.modifier.contains(style.add_modifier)
}

/// The buffer column `text` starts at in `row`, counted in cells.
fn column_of(row: &str, text: &str) -> u16 {
    let at = row
        .find(text)
        .unwrap_or_else(|| panic!("{text:?} is not on {row:?}"));
    u16::try_from(row[..at].chars().count()).expect("a short row")
}

/// MOD-115 M4 E5, MOD-85: the body's and the draft's titles are the kit pane's title role,
/// the tab's accent in bold while the pane is focused and dim while it is not, never a
/// style the view paints on them. In colour and in monochrome.
#[tokio::test]
async fn the_body_and_draft_titles_are_the_pane_title_role() {
    use crate::ui::shell::PaneId;
    use ratatui::style::Modifier;
    for theme in [Theme::default(), Theme::monochrome()] {
        let bench = Bench {
            theme,
            ..Bench::new()
        };
        let focused = bench
            .theme
            .tab_accent(SkillsTab::ID.0)
            .add_modifier(Modifier::BOLD);
        let view = browsing(&bench).await;
        let ctx = bench.ctx().with_focus(PaneId::Detail);
        let (buffer, rows) = frame_of(&view, &ctx, 100, 12);
        let x = column_of(&rows[0], "rust-style v2");
        assert!(in_style(&buffer[(x, 0)], focused), "focused: {rows:#?}");
        let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 12);
        let title = &buffer[(x, 0)];
        assert!(in_style(title, bench.theme.dim), "unfocused: {rows:#?}");
        assert!(!title.modifier.contains(Modifier::BOLD), "{rows:#?}");

        let target = Target::New {
            name: "docs-style".to_owned(),
            description: String::new(),
        };
        let view = LibraryView {
            mode: Mode::Editing(Editor::new(target, 0, None, "First line.\n")),
            ..LibraryView::default()
        };
        let (buffer, rows) = frame_of(&view, &bench.ctx(), 100, 12);
        let x = column_of(&rows[0], "docs-style");
        assert!(in_style(&buffer[(x, 0)], focused), "the draft: {rows:#?}");
    }
}

/// MOD-115 M4 L-skills repair 1 (Q2): the focused list shows its own keys whole in its 28
/// cells: its motion first, as every list's hint does, then a new skill and the view's own
/// act, the keys the Browse row showed before the port; the row's keys are the body's.
#[tokio::test]
async fn the_list_hint_leads_with_its_motion() {
    let bench = Bench::new();
    let view = browsing(&bench).await;
    let (_, rows) = frame_of(&view, &bench.ctx(), 100, 12);
    let bottom = rows
        .iter()
        .rposition(|row| row.starts_with('\u{2570}'))
        .expect("the list's bottom border");
    let list: String = rows[bottom].chars().take(32).collect();
    assert_eq!(
        list.trim_matches(['\u{2570}', '\u{256f}', '\u{2500}']),
        "j/k \u{b7} n new \u{b7} I import",
        "{rows:#?}"
    );
}

/// MOD-115 M4 L-skills repair 2: every empty state of the pane says what is missing and the
/// next step (`kit::empty`), and a refused read names where it is fixed: before the first
/// reply, on a refused read, on an empty library and on a skill with no version yet.
#[tokio::test]
async fn every_empty_pane_names_its_next_step() {
    let bench = Bench::new();
    let shows = |view: &LibraryView, bench: &Bench, texts: &[&str]| {
        let (_, rows) = frame_of(view, &bench.ctx(), 100, 12);
        for text in texts {
            assert!(
                rows.iter().any(|row| row.contains(text)),
                "{text:?}: {rows:#?}"
            );
        }
    };
    shows(
        &LibraryView::default(),
        &bench,
        &["skills not read yet", "they appear once the store answers"],
    );
    let refused = LibraryView {
        unavailable: Some("store unreachable: gone".to_owned()),
        ..LibraryView::default()
    };
    shows(
        &refused,
        &bench,
        &[
            "skills unavailable: store unreachable: gone",
            "Settings \u{203a} Connection stores a DSN",
        ],
    );
    let empty = LibraryView {
        snapshot: Some(SkillsSnapshot {
            mcp_servers: Vec::new(),
            skills: Vec::new(),
            commands: Vec::new(),
            env_presets: Vec::new(),
            global: Vec::new(),
            workspaces: Vec::new(),
            projects: Vec::new(),
            bundles: skills::BundleSnapshot::default(),
        }),
        ..LibraryView::default()
    };
    shows(
        &empty,
        &bench,
        &["select a skill", "n creates one \u{b7} I imports some"],
    );
    let mut unversioned = browsing(&bench).await;
    if let Some(snapshot) = unversioned.snapshot.as_mut() {
        snapshot.skills[0].versions.clear();
    }
    shows(
        &unversioned,
        &bench,
        &["select a skill", "e writes its first version"],
    );

    // With every key of a next step unbound, the step is said in words, never left blank.
    let unbound = Bench {
        keys: crate::keys::load_str(
            "version = 2\n[common]\nnew = []\nedit = []\n[skills.library]\nimport = []\n",
        )
        .expect("the key file loads"),
        ..Bench::new()
    };
    shows(&empty, &unbound, &["a new or imported skill shows here"]);
    shows(&unversioned, &unbound, &["its first version shows here"]);
}

/// MOD-115 M4 L-skills repair 2: the draft's title (the versions and the token estimate,
/// D82) stays whole in a pane just wide enough for it: the view chips, which do nothing while
/// the draft has the keys, are drawn only when the whole title fits beside them.
#[test]
fn the_draft_title_stays_whole_where_the_chips_would_cut_it() {
    let bench = Bench::new();
    let body = "First line.\n";
    let target = Target::New {
        name: "docs-style".to_owned(),
        description: String::new(),
    };
    let view = LibraryView {
        mode: Mode::Editing(Editor::new(target, 0, None, body)),
        ..LibraryView::default()
    };
    let title = format!(
        "docs-style \u{b7} new, saves v1 \u{b7} ~{} tokens",
        estimate("docs-style", 1, body)
    );
    let width = u16::try_from(cell_width(&title)).expect("a short title") + 6;
    let (_, rows) = frame_of(&view, &bench.ctx(), width, 8);
    assert!(rows[0].contains(&format!(" {title} ")), "{rows:#?}");
    let (_, rows) = frame_of(&view, &bench.ctx(), 100, 8);
    assert!(rows[0].contains(&format!(" {title} ")), "{rows:#?}");
    assert!(rows[0].contains(" Skills "), "the view chips: {rows:#?}");
}
