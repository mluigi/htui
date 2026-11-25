//! The shell's key behaviour since MOD-67 M1 (`docs/ANA-26.md` §6.4, §6.5, §7.3): global and
//! overlay keys are named actions resolved through `htui::keys`, in D6's order.
//!
//! - `ctrl-c` quits before any overlay or view sees it (D6 step 0), so a browse mode whose `c`
//!   arm ignores modifiers (Connection, Qdrant) no longer eats it, and no modal overlay swallows it.
//! - `?` and `F1` toggle help (D12), over a modal overlay too, for a key the overlay passed (D6
//!   step 2). A field that types `?` keeps it as text, and `F1` still reaches help.
//! - A modal overlay swallows what it and the overlay stack passed (D6 step 3): under the waiting
//!   list a digit or `w` reaches neither the tab strip nor the Workspaces tab (MOD-116 M1).
//! - `w`, `Ctrl+F`, `Ctrl+W` and `Ctrl+Q` are offered by `register_all` (D5): without it they are
//!   inert and absent from the status line and the `?` box.
//! - The status line is byte-identical to the one the snapshots pin (D7); the `?` box follows D8.
//!
//! MOD-67 M3 (T1): the Settings tab cycles sections through `settings.next_section`/
//! `prev_section`, so `ctrl-l`/`ctrl-h` no longer cycle (defect 1); a view with a key stack drives
//! the status line, the `?` box and its closer (D7, D8), filtered in a capturing mode (D5); and
//! `Harness::with_keys` installs a rebound table. No real view has a stack yet: the doubles
//! `StackProbe` (a capturing Settings section) and `OverlayProbe` (a converted overlay) stand in.
//!
//! Every case goes through [`Harness`]; the ones that may read or store a DSN take
//! `common::mock_keyring()` as their first statement (`tests/connection.rs`'s header rule).
#![cfg(feature = "testkit")]

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent};
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, Ctx, Handled, TabAction, register_all};
use htui::keys::{KeyChord, Stack, load_str, views};
use htui::store_worker::{StoreReply, StoreRequest};
use htui::testkit::Harness;
use htui::ui::overlay::{
    ConceptsSearch, MigrationPrompt, Overlay, OverlayId, QueueOverlay, WaitingList,
};
use htui::ui::tabs::settings::{
    BoxesSection, ConnectionSection, PersonasSection, QdrantSection, SectionId, SettingsSection,
    SettingsTab,
};
use htui::ui::tabs::{BacklogTab, SkillsTab};
use htui_agent::registry::DriverFactory;
use htui_core::model::Scope;
use htui_store::testkit as common;
use htui_store::{Backend, CacheStore, PgStore, secret};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;

/// A DSN that parses and names a port nothing listens on (`tests/connection.rs`'s).
const DEAD_DSN: &str = "postgres://htui:s3cret@127.0.0.1:1/htui?sslmode=disable";

/// The keys line of the bare shell, the one the status row listed before MOD-115, and the pane
/// keys the Backlog offers as a list + detail tab (MOD-115 M2 T7).
const BARE_STATUS: &str = "q quit · Ctrl+PgDn next tab · Ctrl+PgUp previous tab · 1 select tab · \
                           ? help · F9 about · Tab next pane · Shift+Tab previous pane";

/// The keys line with `register_all`, on the Backlog.
const FULL_STATUS: &str = "q quit · Ctrl+PgDn next tab · Ctrl+PgUp previous tab · 1 select tab · \
                           ? help · F9 about · w workspaces · Ctrl+f find · Ctrl+w waiting · \
                           Ctrl+q queue · Tab next pane · Shift+Tab previous pane";

/// The `?` box's closing line.
const CLOSER: &str = "?/F1 closes this box";

/// The demo shell, settled: every view `register_all` registers when `register` is set, the
/// Backlog alone otherwise. The agent runtime keeps prompt previews off the status line
/// (`tests/backlog.rs`).
async fn shell(register: bool) -> Harness {
    let mut harness = Harness::demo().with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    if register {
        register_all(harness.app());
    } else {
        harness = harness.with_tab(Box::new(BacklogTab::new()));
    }
    harness.drive_to_end().await;
    harness
}

/// The id of the overlay on top, if any.
fn top(harness: &mut Harness) -> Option<OverlayId> {
    harness.app().overlays.top().map(|overlay| overlay.id())
}

/// The keys line the status row listed before MOD-115 (nothing draws it any more): the global
/// keys the holder of the keyboard admits, from the same stack the `?` box reads.
fn status_line(harness: &mut Harness) -> String {
    harness.app().keys_line()
}

#[tokio::test]
async fn ctrl_c_quits_from_connection_browse_with_a_stored_dsn() {
    let _keyring = common::mock_keyring().await;
    secret::set_dsn(DEAD_DSN).expect("the fake keyring writes");
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "keys-ctrl-c", PgStore::schema_version())
        .await
        .expect("a fresh mirror");

    let mut harness = Harness::over_backend(Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(BacklogTab::new()))
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        ConnectionSection::new(),
    )])))
    .with_leave_dialog();
    harness.settle().await;
    harness.app().update(Action::Tab(TabAction::FocusSection(
        SettingsTab::ID,
        ConnectionSection::ID,
    )));
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("Rebuild cache") && !frame.contains("typed text is never shown"),
        "the section is in browse mode, no field open: {frame}"
    );

    // MOD-115 M2 D6: `ctrl-c` opens the leave dialog before the section sees it; a second one
    // leaves.
    harness.key("ctrl-c");
    assert_eq!(
        top(&mut harness),
        Some(htui::ui::overlay::LeaveDialog::ID),
        "`ctrl-c` asks before the section sees it"
    );
    let frame = harness.render();
    assert!(
        !frame.contains("Remove the DSN from the keyring?"),
        "the modifier-blind `c` arm never ran: {frame}"
    );
    harness.key("ctrl-c");
    assert!(harness.app().should_quit, "the second `ctrl-c` leaves");

    cache.close().await;
    drop(root);
}

#[tokio::test]
async fn ctrl_c_quits_from_qdrant_browse() {
    let mut harness = shell(true).await;
    harness.app().update(Action::Tab(TabAction::FocusSection(
        SettingsTab::ID,
        QdrantSection::ID,
    )));
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("r reload · j/k rows") && !frame.contains("Esc cancel"),
        "Qdrant is in browse mode, no field open: {frame}"
    );

    // MOD-115 M2 D6: `ctrl-c` opens the leave dialog before the section sees it; a second
    // one leaves.
    harness.key("ctrl-c");
    assert_eq!(
        top(&mut harness),
        Some(htui::ui::overlay::LeaveDialog::ID),
        "`ctrl-c` asks first"
    );
    harness.key("ctrl-c");
    assert!(harness.app().should_quit, "the second `ctrl-c` leaves");
}

#[tokio::test]
async fn ctrl_c_quits_over_every_modal_overlay() {
    for (opener, expected) in [
        ("ctrl-f", ConceptsSearch::ID),
        ("ctrl-w", WaitingList::ID),
        ("ctrl-q", QueueOverlay::ID),
    ] {
        let mut harness = shell(true).await;
        harness.key(opener);
        harness.drive_to_end().await;
        if expected == ConceptsSearch::ID {
            harness.key("a");
            harness.key("b");
        }
        assert_eq!(top(&mut harness), Some(expected), "`{opener}` opened it");
        harness.key("ctrl-c");
        assert_eq!(
            top(&mut harness),
            Some(htui::ui::overlay::LeaveDialog::ID),
            "`ctrl-c` opens the leave dialog over {expected:?}"
        );
        harness.key("ctrl-c");
        assert!(
            harness.app().should_quit,
            "a second `ctrl-c` leaves over {expected:?}"
        );
    }

    let mut harness = Harness::demo().with_store_state("online", Some(1));
    register_all(harness.app());
    harness.drive_to_end().await;
    assert_eq!(top(&mut harness), Some(MigrationPrompt::ID));
    harness.key("ctrl-c");
    assert_eq!(
        top(&mut harness),
        Some(htui::ui::overlay::LeaveDialog::ID),
        "`ctrl-c` opens the leave dialog over the migration prompt"
    );
    harness.key("ctrl-c");
    assert!(
        harness.app().should_quit,
        "a second `ctrl-c` leaves over the migration prompt"
    );
}

#[tokio::test]
async fn f1_opens_and_closes_help_on_the_backlog() {
    let mut harness = shell(true).await;
    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens the box");
    harness.key("f1");
    assert!(!harness.app().help_visible, "`F1` closes it");
}

#[tokio::test]
async fn question_mark_and_f1_toggle_help_over_the_waiting_list() {
    let mut harness = shell(true).await;
    harness.key("ctrl-w");
    harness.drive_to_end().await;
    assert_eq!(top(&mut harness), Some(WaitingList::ID));

    harness.key("?");
    assert!(
        harness.app().help_visible,
        "`?` opens the box over the waiting list"
    );
    assert_eq!(top(&mut harness), Some(WaitingList::ID), "and leaves it up");
    harness.key("?");
    assert!(!harness.app().help_visible, "`?` closes it");

    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens it too");
    let frame = harness.render();
    assert!(frame.contains("Overlay: Esc close"), "{frame}");
    assert!(frame.contains(CLOSER), "{frame}");

    harness.key("esc");
    assert!(
        harness.app().overlays.is_empty(),
        "`Esc` still closes the waiting list"
    );
}

#[tokio::test]
async fn the_modal_waiting_list_swallows_a_digit_and_w() {
    let mut harness = shell(true).await;
    let before = harness.app().tabs.active_id();
    assert!(before.is_some(), "a tab is active");
    harness.key("ctrl-w");
    harness.drive_to_end().await;
    assert_eq!(top(&mut harness), Some(WaitingList::ID));

    for key in ["2", "w"] {
        harness.key(key);
        harness.drive_to_end().await;
        assert_eq!(
            harness.app().tabs.active_id(),
            before,
            "`{key}` never reached the tab strip"
        );
        let open: Vec<OverlayId> = harness.app().overlays.iter().map(|o| o.id()).collect();
        assert_eq!(
            open,
            [WaitingList::ID],
            "`{key}` left only the waiting list up"
        );
    }
}

#[tokio::test]
async fn question_mark_still_toggles_help_without_register_all() {
    let mut harness = shell(false).await;
    harness.key("?");
    assert!(harness.app().help_visible, "`?` opened the box");
    harness.key("?");
    assert!(!harness.app().help_visible, "`?` closed the box");
}

#[tokio::test]
async fn a_question_mark_typed_into_the_concepts_search_is_text_and_f1_is_help() {
    let mut harness = shell(true).await;
    harness.key("ctrl-f");
    harness.drive_to_end().await;
    assert_eq!(top(&mut harness), Some(ConceptsSearch::ID));

    harness.key("?");
    assert!(!harness.app().help_visible, "the field took `?`");
    let frame = harness.render();
    assert!(frame.contains("query ?"), "`?` is query text: {frame}");

    harness.key("f1");
    assert!(
        harness.app().help_visible,
        "`F1` reaches help past the field"
    );
    assert_eq!(
        top(&mut harness),
        Some(ConceptsSearch::ID),
        "the search stays up"
    );
}

#[tokio::test]
async fn w_is_inert_without_register_all_and_focuses_the_workspaces_tab_with_it() {
    let mut bare = shell(false).await;
    bare.key("w");
    bare.drive_to_end().await;
    assert!(
        bare.app().overlays.is_empty(),
        "nobody offered `workspaces`"
    );
    assert_eq!(bare.app().tabs.active_id(), Some(BacklogTab::ID));

    // MOD-116 M1 D10: `w` focuses the Workspaces tab; no overlay opens.
    let mut full = shell(true).await;
    full.key("w");
    full.drive_to_end().await;
    assert!(full.app().overlays.is_empty());
    assert_eq!(
        full.app().tabs.active_id(),
        Some(htui::ui::tabs::WorkspacesTab::ID)
    );
}

#[tokio::test]
async fn the_help_box_lists_ctrl_w_waiting_only_with_register_all() {
    let mut bare = shell(false).await;
    bare.key("?");
    let bare_frame = bare.render();

    let mut full = shell(true).await;
    full.key("?");
    let full_frame = full.render();

    for frame in [&bare_frame, &full_frame] {
        assert!(frame.contains(CLOSER), "{frame}");
        assert!(frame.contains("1-9 select tab"), "{frame}");
    }
    // The status line is cut before `Ctrl+w waiting` at 100 columns, so a match is the box's.
    assert!(!bare_frame.contains("Ctrl+w waiting"), "{bare_frame}");
    assert!(full_frame.contains("Ctrl+w waiting"), "{full_frame}");
}

#[tokio::test]
async fn the_status_line_is_todays_in_both_harnesses() {
    let mut bare = shell(false).await;
    assert_eq!(status_line(&mut bare), BARE_STATUS);

    let mut full = shell(true).await;
    assert_eq!(status_line(&mut full), FULL_STATUS);
}

/// A capturing Settings section on the agents form's stack: it types every printable chord and
/// passes what the stack lets through (MOD-67 M3 PA-5), as a converted form will.
struct StackProbe;

impl SettingsSection for StackProbe {
    fn id(&self) -> SectionId {
        SectionId("stack-probe")
    }
    fn title(&self) -> &str {
        "Probe"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn captures_input(&self) -> bool {
        true
    }
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::AGENTS_FORM)
    }
    fn on_key(&mut self, key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        let chord = KeyChord::from_event(key);
        if chord.is_printable() || !views::AGENTS_FORM.passes(chord) {
            Handled::Consumed
        } else {
            Handled::Pass
        }
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, frame: &mut Frame<'_>, area: Rect, _ctx: &Ctx<'_>) {
        frame.render_widget(Paragraph::new("stack probe"), area);
    }
}

/// A modal overlay on the concepts search's stack that passes every key to the shell.
struct OverlayProbe;

impl Overlay for OverlayProbe {
    fn id(&self) -> OverlayId {
        OverlayId("overlay-probe")
    }
    fn title(&self) -> &str {
        "Probe"
    }
    fn is_modal(&self) -> bool {
        true
    }
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(views::CONCEPTS_QUERY)
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, frame: &mut Frame<'_>, area: Rect, _ctx: &Ctx<'_>) {
        frame.render_widget(Paragraph::new("overlay probe"), area);
    }
}

/// D14 pin (ANA-26 §2.6 defect 1): section cycling compares whole chords, modifiers included.
#[tokio::test]
async fn ctrl_l_and_ctrl_h_do_not_cycle_sections() {
    let _keyring = common::mock_keyring().await;
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(ConnectionSection::new()),
        Box::new(QdrantSection::new()),
    ])));
    harness.drive_to_end().await;
    let on_connection = |frame: &str| frame.contains("Rebuild cache");
    let frame = harness.render();
    assert!(on_connection(&frame), "Connection is active: {frame}");

    // MOD-115 M2 D4: plain arrows stay in the section; the shift arrows are section keys now.
    for key in ["ctrl-l", "ctrl-h", "right", "alt-["] {
        harness.key(key);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(on_connection(&frame), "`{key}` did not cycle: {frame}");
    }

    for (forward, back) in [("l", "h"), ("shift-right", "shift-left")] {
        harness.key(forward);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            !on_connection(&frame),
            "`{forward}` moved to Qdrant: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(on_connection(&frame), "`{back}` moved back: {frame}");
    }
}

/// MOD-67 M4 D5 pin (ANA-26 §2.6 defect 1): the Skills view switch is `skills.switch_view`
/// resolved through the shown view's stack, whole chords, so a modified `l`, `h` or arrow no
/// longer switches. The views tell apart by their browse hints: only the Library imports.
#[tokio::test]
async fn ctrl_l_and_ctrl_h_do_not_switch_skills_views() {
    let mut harness = Harness::demo().with_tab(Box::new(SkillsTab::new()));
    harness.drive_to_end().await;
    let on_library = |frame: &str| frame.contains("I import");
    let frame = harness.render();
    assert!(on_library(&frame), "the tab opens on the Library: {frame}");

    // MOD-115 M2 D4: plain arrows stay in the pane; the shift arrows switch the view now.
    for key in ["ctrl-l", "ctrl-h", "alt-l", "right"] {
        harness.key(key);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(on_library(&frame), "`{key}` did not switch: {frame}");
    }

    for (forward, back) in [("l", "h"), ("shift-right", "shift-left")] {
        harness.key(forward);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(!on_library(&frame), "`{forward}` showed Templates: {frame}");
        // MOD-115 M4 Q2: the tree shows its own keys; `D default` is the body's.
        assert!(frame.contains("implement"), "the Templates tree: {frame}");
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(on_library(&frame), "`{back}` went back: {frame}");
    }
}

/// MOD-127 M2 R3: the back half of the switch is `skills.prev_view` (`h`, `[`, `shift-left`),
/// and it wraps over the views (six since MOD-128 M1 T6): from the Library it reaches the Tools,
/// from there the Env presets, the Commands, the MCP servers, Templates, then the Library again;
/// the forward keys retrace it.
#[tokio::test]
async fn prev_view_goes_back_and_wraps_over_six_views() {
    let mut harness = Harness::demo().with_tab(Box::new(SkillsTab::new()));
    harness.drive_to_end().await;
    let on_library = |frame: &str| frame.contains("I import");
    // MOD-128 M1 T5: the demo holds the seeded tools servers, so the view is never empty.
    let on_servers = |frame: &str| frame.contains("part of gortex");
    let on_commands = |frame: &str| frame.contains("no commands");
    let on_presets = |frame: &str| frame.contains("no env presets");
    let on_tools = |frame: &str| frame.contains("mandatory reader");
    for (forward, back) in [("l", "h"), ("]", "["), ("shift-right", "shift-left")] {
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(on_tools(&frame), "`{back}` wrapped to the tools: {frame}");
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            on_presets(&frame),
            "`{back}` went on to the env presets: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            on_commands(&frame),
            "`{back}` went on to the commands: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            on_servers(&frame),
            "`{back}` went on to the servers: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            !on_library(&frame) && !on_servers(&frame) && frame.contains("implement"),
            "`{back}` went on to Templates: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            on_library(&frame),
            "`{back}` came round to the Library: {frame}"
        );
        harness.key(forward);
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            !on_library(&frame) && frame.contains("implement"),
            "`{forward}` goes forward to Templates: {frame}"
        );
        harness.key(back);
        harness.drive_to_end().await;
    }
}

/// MOD-67 M4 PA-2 pin at the shell: a capturing Skills mode offers no view switch (`l` is typed)
/// and still hands the tab key (`ctrl-pgdn` since MOD-115 M2 D4) to the shell, the draft kept;
/// the agent help over it too.
#[tokio::test]
async fn a_capturing_skills_view_keeps_tab_and_offers_no_switch() {
    let mut harness = shell(true).await;
    harness.key("3");
    harness.key("l");
    harness.drive_to_end().await;
    for _ in 0..20 {
        harness.key("k");
    }
    for _ in 0..20 {
        if titled(&harness.render(), "implement v") {
            break;
        }
        harness.key("j");
    }
    harness.key("e");
    harness.key("l");
    let frame = harness.render();
    assert!(frame.contains("lYou are running"), "`l` is typed: {frame}");
    let skills_then_settings = |harness: &mut Harness| {
        harness.key("ctrl-pgdn");
        assert_eq!(
            harness.app().tabs.active_id().map(|id| id.0),
            Some("settings"),
            "`Ctrl+PgDn` passes to the shell"
        );
        harness.key("3");
        assert_eq!(harness.app().tabs.active_id(), Some(SkillsTab::ID));
    };
    skills_then_settings(&mut harness);
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("lYou are running"),
        "the draft survived: {frame}"
    );

    harness.key("ctrl-g");
    harness.drive_to_end().await;
    harness.key("l");
    let frame = harness.render();
    assert!(
        frame.contains("ask     l"),
        "`l` is typed into the request: {frame}"
    );
    skills_then_settings(&mut harness);
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("ask     l"), "the help survived: {frame}");
    assert!(frame.contains("lYou are running"), "and the draft: {frame}");
}

#[tokio::test]
async fn a_capturing_section_shows_the_filtered_status_line_and_box() {
    let mut harness = Harness::demo()
        .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            StackProbe,
        )])))
        .with_leave_dialog();
    harness.drive_to_end().await;
    assert_eq!(
        status_line(&mut harness),
        "Ctrl+c quit · F1 help · F9 about"
    );

    harness.key("?");
    assert!(!harness.app().help_visible, "the probe typed `?`");
    harness.key("tab");
    assert!(!harness.app().help_visible);

    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` passes the field to help");
    let frame = harness.render();
    assert!(
        frame.contains("Agents: Tab/Down next field · Shift+Tab/Up previous field"),
        "{frame}"
    );
    assert!(frame.contains("Global: Ctrl+c quit · F1 help"), "{frame}");
    assert!(frame.contains("F1 closes this box"), "{frame}");
    assert!(!frame.contains(CLOSER), "{frame}");
    harness.key("f1");
    assert!(!harness.app().help_visible, "`F1` closes it");

    // MOD-115 M2 D6: `ctrl-c` still reaches `global.quit`: the leave dialog, then leaving.
    harness.key("ctrl-c");
    assert_eq!(
        top(&mut harness),
        Some(htui::ui::overlay::LeaveDialog::ID),
        "`ctrl-c` asks first"
    );
    harness.key("ctrl-c");
    assert!(harness.app().should_quit, "the second `ctrl-c` leaves");
}

#[tokio::test]
async fn an_overlay_with_a_stack_drives_the_status_line_and_box() {
    let mut harness = Harness::demo()
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_overlay(Box::new(OverlayProbe));
    register_all(harness.app());
    harness.drive_to_end().await;
    assert_eq!(top(&mut harness), Some(OverlayId("overlay-probe")));
    assert_eq!(status_line(&mut harness), "Ctrl+c quit · F1 help");

    harness.key("?");
    assert!(
        !harness.app().help_visible,
        "`?` is filtered out over the probe"
    );
    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens the box");
    let frame = harness.render();
    assert!(frame.contains("Overlay: Esc close"), "{frame}");
    assert!(frame.contains("Global: Ctrl+c quit · F1 help"), "{frame}");
    assert!(frame.contains("F1 closes this box"), "{frame}");
    assert!(!frame.contains("Backlog:"), "no legacy tab line: {frame}");
    harness.key("f1");
    assert!(!harness.app().help_visible);

    harness.key("esc");
    assert!(harness.app().overlays.is_empty(), "`Esc` closes the probe");
    assert_eq!(status_line(&mut harness), FULL_STATUS);
}

#[tokio::test]
async fn with_keys_installs_the_keys() {
    let keys = load_str("version = 1\n[global]\nquit = \"f10\"\n").expect("the keys load");
    let mut harness = Harness::demo()
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_tab(Box::new(BacklogTab::new()))
        .with_keys(keys);
    harness.drive_to_end().await;
    assert!(
        status_line(&mut harness).starts_with("F10 quit · Ctrl+PgDn next tab"),
        "{}",
        harness.render()
    );
    harness.key("q");
    assert!(!harness.app().should_quit, "`q` no longer quits");
    harness.key("f10");
    assert!(harness.app().should_quit, "`F10` quits");
}

/// A raw `Char('L')` with CONTROL, as a kitty-protocol terminal reports ctrl-shift-l (PA-6):
/// the chord is `ctrl-l`, which does not cycle either.
#[tokio::test]
async fn a_kitty_ctrl_capital_is_the_ctrl_chord() {
    let event = KeyEvent::new(KeyCode::Char('L'), crossterm::event::KeyModifiers::CONTROL);
    assert_eq!(
        KeyChord::from_event(event),
        KeyChord::parse("ctrl-l").expect("a chord")
    );

    let _keyring = common::mock_keyring().await;
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(ConnectionSection::new()),
        Box::new(QdrantSection::new()),
    ])));
    harness.drive_to_end().await;
    let on_connection = |frame: &str| frame.contains("Rebuild cache");
    let frame = harness.render();
    assert!(on_connection(&frame), "Connection is active: {frame}");

    harness.app().on_key(event);
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        on_connection(&frame),
        "a kitty ctrl-shift-l did not cycle: {frame}"
    );
}

/// The five `TextArea` editors outside the Backlog (MOD-67 M4 D6).
#[derive(Clone, Copy, Debug)]
enum TextAreaEditor {
    Library,
    Templates,
    RequirementsAmend,
    BoxesQuirks,
    PersonasBody,
}

impl TextAreaEditor {
    const ALL: [Self; 5] = [
        Self::Library,
        Self::Templates,
        Self::RequirementsAmend,
        Self::BoxesQuirks,
        Self::PersonasBody,
    ];
}

/// Whether `frame` shows a pane titled `title`: a self-drawn `┌ title`, or a kit pane's
/// `╭─ title` (MOD-115 M4 L-skills, D-11: the body pane's title is a kit title; the
/// `tests/reveal.rs` pattern, the corner included so a rule elsewhere does not pass for one).
fn titled(frame: &str, title: &str) -> bool {
    frame.contains(&format!("\u{250c} {title}"))
        || frame.contains(&format!("\u{256d}\u{2500} {title}"))
}

/// Moves a Skills view's tree onto `name`: to the top, then down until the body pane is titled
/// with it (`tests/templates.rs`' `select`).
fn select_skills_row(harness: &mut Harness, name: &str) {
    for _ in 0..20 {
        harness.key("k");
    }
    let title = format!("{name} v");
    for _ in 0..20 {
        if titled(&harness.render(), &title) {
            return;
        }
        harness.key("j");
    }
    panic!("`{name}` is not in the tree:\n{}", harness.render());
}

/// A settled demo shell with `keys` installed (the defaults when `None`), `editor` open on it and
/// `DRAFTED` typed into it, nothing queued.
async fn open_text_area_editor(editor: TextAreaEditor, keys: Option<&str>) -> Harness {
    let mut harness = Harness::over(htui_core::store::MemStore::demo());
    if let Some(file) = keys {
        harness = harness.with_keys(load_str(file).expect("the keys load"));
    }
    match editor {
        TextAreaEditor::Library | TextAreaEditor::Templates => {
            register_all(harness.app());
            harness.settle().await;
            harness.key("3");
            harness.settle().await;
            if matches!(editor, TextAreaEditor::Library) {
                select_skills_row(&mut harness, "tests");
            } else {
                harness.key("l");
                harness.settle().await;
                select_skills_row(&mut harness, "implement");
            }
            harness.key("e");
        }
        TextAreaEditor::RequirementsAmend => {
            register_all(harness.app());
            harness.settle().await;
            harness.key("w");
            harness.settle().await;
            // MOD-116 M1: Graphics, its overview, Vulkan Tutorials, then Platform; `o` opens it.
            for _ in 0..3 {
                harness.key("j");
            }
            harness.key("o");
            harness.settle().await;
            // MOD-117 + MOD-118 M1 T5: the requirements sub-tab (two `l` past components), `htui`
            // two rows down, its tree focused. MOD-118 M3: a new requirement is the modal's, so the
            // sub-tab's `TextArea` editor is the amend's: `e` on `R-ENT-1`, its deciding item
            // named first so a save sends, then back to the body.
            harness.key("l");
            harness.key("l");
            for _ in 0..2 {
                harness.key("j");
            }
            harness.settle().await;
            let _ = harness.render();
            harness.key("tab");
            harness.settle().await;
            harness.key("e");
            for _ in 0..3 {
                harness.key("tab");
            }
            for c in "ANA-2".chars() {
                harness.key(&c.to_string());
            }
            for _ in 0..3 {
                harness.key("backtab");
            }
        }
        TextAreaEditor::BoxesQuirks | TextAreaEditor::PersonasBody => {
            let (section, open): (Box<dyn SettingsSection>, &str) = match editor {
                TextAreaEditor::BoxesQuirks => (Box::new(BoxesSection::new()), "e"),
                _ => (Box::new(PersonasSection::new()), "b"),
            };
            harness = harness.with_tab(Box::new(SettingsTab::with_sections(vec![section])));
            harness.settle().await;
            harness.key(open);
        }
    }
    harness.settle().await;
    for c in DRAFTED.chars() {
        harness.key(&c.to_string());
    }
    assert!(
        harness.render().contains(DRAFTED),
        "{editor:?}: the draft is typed: {}",
        harness.render()
    );
    assert_eq!(harness.queued(), 0, "{editor:?}: nothing sent yet");
    harness
}

/// What the D6 pin types into each editor.
const DRAFTED: &str = "Drafted";

/// MOD-67 M4 D6: a `TextArea` no longer saves on its own `ctrl-s`, so with `[form] save = "f2"`
/// every `TextArea` editor outside the Backlog saves on `F2` (one write request) and `ctrl-s`
/// does nothing there (no request, the frame unchanged: nothing typed, the draft kept); with the
/// defaults `ctrl-s` saves each, through `form.save`.
#[tokio::test]
async fn a_rebound_save_is_the_only_save_in_every_text_area_editor() {
    for editor in TextAreaEditor::ALL {
        let mut harness =
            open_text_area_editor(editor, Some("version = 1\n[form]\nsave = \"f2\"\n")).await;
        let before = harness.render();
        harness.key("ctrl-s");
        assert_eq!(harness.queued(), 0, "{editor:?}: `ctrl-s` sends nothing");
        assert_eq!(
            harness.render(),
            before,
            "{editor:?}: `ctrl-s` changed nothing"
        );
        harness.key("f2");
        assert_eq!(harness.queued(), 1, "{editor:?}: `F2` sends one write");

        let mut harness = open_text_area_editor(editor, None).await;
        harness.key("ctrl-s");
        assert_eq!(
            harness.queued(),
            1,
            "{editor:?}: with the defaults `ctrl-s` sends one write"
        );
    }
}

/// MOD-67 M5 D10: the Backlog reads the file, so a global key on its `f` is refused, naming the
/// Backlog (the README example of M4, which loaded while the Backlog ignored the file).
#[test]
fn the_readme_backlog_example_is_refused_naming_the_backlog() {
    let errors: Vec<(usize, String)> = match load_str("version = 1\n\n[global]\nquit = [\"f\"]\n") {
        Ok(_) => panic!("`f` is backlog.filter's"),
        Err(errors) => errors
            .into_iter()
            .map(|error| (error.line, error.message))
            .collect(),
    };
    assert_eq!(
        errors,
        [
            (
                4,
                r#"[global] quit = "f": "f" is already backlog.filter (default) in Backlog > Body"#
                    .to_owned()
            ),
            // MOD-122 M3: the activity panel's filter is `f` too, so the same line names it.
            (
                4,
                r#"[global] quit = "f": "f" is already activity.filter (default) in the activity panel"#
                    .to_owned()
            ),
        ]
    );
}
