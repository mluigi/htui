//! `Settings > Personas` (MOD-26 milestone 2, D22): the registry list, the fields form, the body
//! and rules editors, the delete question and the import, driven through a [`SectionBench`] with
//! replies built from the demo registry, and the frames a user sees through a [`Harness`].
#![cfg(feature = "testkit")]

use chrono::Duration;
use htui::app::{Action, Handled};
use htui::persona_import::{NO_FRONTMATTER, PersonaImports, PersonaOutcome};
use htui::persona_settings::PersonaWrite;
use htui::store_worker::{StoreReply, StoreRequest};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::kit::pane::Pane;
use htui::ui::tabs::settings::personas::{
    COMMAND_RUN_IS_Y_OR_N, ENTER_A_PATH, IMPORTING, UNCHANGED, unsaved,
};
use htui::ui::tabs::settings::{PersonasSection, SettingsSection, SettingsTab};
use htui_core::fixtures::ids;
use htui_core::model::persona::{
    BLANK_PERSONA_BODY, RULE_MATCHES_EVERYTHING, allow_names_an_mcp_tool, rule_kind_unknown,
};
use htui_core::model::{
    Persona, PersonaAnswer, PersonaDefault, PersonaFileError, PersonaMatch, PersonaPatch,
    PersonaPermission, PersonaRule, PersonaTools,
};
use htui_core::store::{MemStore, StoreError, WriteStore as _, persona_is_bound};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};

/// The Browse hint with the default keys (MOD-67 M3: the section's hint constants are hint specs
/// now, rendered through the keys in force, so the text is pinned here).
const BROWSE_KEYS: &str = "j/k select \u{b7} n new \u{b7} e edit \u{b7} b body \u{b7} r rules \u{b7} d delete \u{b7} I import";

/// The edit form's hint with the default keys.
const FORM_EDIT_KEYS: &str = "Tab/Shift+Tab field \u{b7} Enter save \u{b7} Esc cancel";

/// The body (edit) and rules editors' hint with the default keys: `form.save`'s label.
const EDITOR_KEYS: &str = "Ctrl+s save \u{b7} Esc cancel \u{b7} Enter breaks the line";

/// The delete question's hint with the default keys.
const DELETING_KEYS: &str = "y delete \u{b7} n/Esc stop";

/// The import path's hint (the field's own `Enter` and `Esc`).
const IMPORT_KEYS: &str = "Enter import \u{b7} Esc cancel";

/// The import report's hint with the default keys.
const REPORT_KEYS: &str = "j/k scroll \u{b7} Esc close";

/// What a compare-and-set miss says under an open form (`settings/mod.rs`, private there).
const CHANGED_ELSEWHERE: &str = "changed elsewhere since you opened it \u{2014} reloaded; Enter retries against the current row";

/// What the section says when the row an editor was open on is gone (`settings/mod.rs`).
const DELETED_ELSEWHERE: &str = "deleted elsewhere \u{2014} the editor was closed";

/// The demo registry by name: `architect`, then `reviewer`.
async fn demo_rows() -> Vec<Persona> {
    MemStore::demo()
        .personas()
        .await
        .expect("the memory store never fails")
}

/// A bench and a section the demo registry has been delivered to.
async fn bench_with(rows: Vec<Persona>) -> (SectionBench, PersonasSection) {
    let bench = SectionBench::new().await;
    let mut section = PersonasSection::new();
    bench.reply(&mut section, &StoreReply::Personas(rows));
    let _ = bench.drained();
    (bench, section)
}

async fn bench_with_demo() -> (SectionBench, PersonasSection) {
    bench_with(demo_rows().await).await
}

/// Types `text` one key at a time.
fn type_text(bench: &SectionBench, section: &mut PersonasSection, text: &str) {
    for c in text.chars() {
        let chord = if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        bench.key(section, &chord);
    }
}

/// Feeds each chord in turn.
fn keys(bench: &SectionBench, section: &mut PersonasSection, chords: &[&str]) {
    for chord in chords {
        bench.key(section, chord);
    }
}

/// The store requests the section emitted since the last drain.
fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// The section drawn at 100x30, as text.
fn frame(bench: &SectionBench, section: &PersonasSection) -> String {
    bench.render_section(section, 100)
}

/// The frame's words joined by single spaces, so a wrapped sentence reads as one.
fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the frame holds `sentence`, wrapped or not.
fn shows(frame: &str, sentence: &str) -> bool {
    flat(frame).contains(&flat(sentence))
}

/// One section drawn into a 100x30 buffer: a refusal's colour is a style, not text.
fn drawn(bench: &SectionBench, section: &dyn SettingsSection) -> Buffer {
    let area = Rect::new(0, 0, 100, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(100, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// What the section drew in the theme's error colour, rows joined by spaces.
fn error_text(bench: &SectionBench, section: &dyn SettingsSection) -> String {
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    let buffer = drawn(bench, section);
    let rows: Vec<String> = (0..buffer.area.height)
        .filter_map(|y| {
            let text: String = (0..buffer.area.width)
                .filter(|x| buffer[(*x, y)].fg == error)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .collect();
    rows.join(" ")
}

/// One form line as the section draws it after the kit's gutter (MOD-115 M3): the label padded
/// to the shared column (the widest, `permission-default`, and one: 19), two blanks, the text.
fn field(label: &str, text: &str) -> String {
    format!("{label:<19}  {text}")
}

/// A frame line with the kit's one-cell gutter (`▌` on the focused row, blank elsewhere) taken
/// off the front.
fn past_gutter(line: &str) -> &str {
    let mut chars = line.chars();
    chars.next();
    chars.as_str()
}

/// The frame's lines, each past its gutter.
fn content(frame: &str) -> Vec<String> {
    frame
        .lines()
        .map(|line| past_gutter(line).to_owned())
        .collect()
}

/// The unsaved-changes warning under the compiled keys.
fn unsaved_esc() -> String {
    unsaved(Some("Esc"))
}

/// The `UpdatePersona` the section sent, or a panic naming what went out.
#[track_caller]
fn one_update(
    sent: Vec<StoreRequest>,
) -> (
    htui_core::model::PersonaId,
    chrono::DateTime<chrono::Utc>,
    PersonaPatch,
) {
    match sent.as_slice() {
        [
            StoreRequest::UpdatePersona {
                id,
                expected,
                patch,
            },
        ] => (*id, *expected, patch.clone()),
        other => panic!("expected one `UpdatePersona`: {other:?}"),
    }
}

fn architect(rows: &[Persona]) -> Persona {
    rows.iter()
        .find(|row| row.id == ids::PERSONA_ARCHITECT)
        .expect("the demo registry holds the architect")
        .clone()
}

// ---- 9.3: the list -----------------------------------------------------------------------------

#[tokio::test]
async fn the_registry_lists_one_line_per_persona() {
    let (bench, section) = bench_with_demo().await;
    let frame = frame(&bench, &section);
    let lines = content(&frame);

    assert!(
        lines[0].starts_with("architect \u{b7} Designs the change"),
        "{frame}"
    );
    assert!(
        lines[0].ends_with("\u{b7} deny edit,delete,move \u{b7} allow 0 \u{b7} rules 0"),
        "{frame}"
    );
    assert!(
        lines[0].contains('\u{2026}'),
        "the description is cut: {frame}"
    );
    assert_eq!(
        lines[1].trim(),
        "allow all \u{b7} disallowed none \u{b7} command-run y \u{b7} default inherit",
        "the detail line sits under the cursor row: {frame}"
    );
    assert!(lines[2].starts_with("reviewer \u{b7} Reviews"), "{frame}");
    assert!(bench.key_hint(&section).contains(BROWSE_KEYS), "{frame}");
    insta::assert_snapshot!("browse", frame);
}

/// A description of wide glyphs is cut by display cells, not by chars: the tail still shows.
#[tokio::test]
async fn a_wide_description_is_cut_by_cells_and_keeps_the_tail() {
    let mut rows = demo_rows().await;
    for row in &mut rows {
        row.description = if row.id == ids::PERSONA_ARCHITECT {
            format!("{} searches", "\u{1f50d}".repeat(40))
        } else {
            "\u{691c}\u{7d22}\u{30a8}\u{30fc}\u{30b8}\u{30a7}\u{30f3}\u{30c8}".repeat(6)
        };
    }
    let (bench, section) = bench_with(rows).await;
    let frame = frame(&bench, &section);
    let lines = content(&frame);

    assert!(
        lines[0].starts_with("architect \u{b7} \u{1f50d}"),
        "{frame}"
    );
    assert!(
        lines[0].ends_with("\u{b7} deny edit,delete,move \u{b7} allow 0 \u{b7} rules 0"),
        "the architect's tail is whole: {frame}"
    );
    assert!(lines[0].contains('\u{2026}'), "cut: {frame}");
    assert!(lines[2].starts_with("reviewer \u{b7} \u{691c}"), "{frame}");
    assert!(
        lines[2].trim_end().ends_with(" \u{b7} rules 0"),
        "the reviewer's tail is whole: {frame}"
    );
    assert!(lines[2].contains('\u{2026}'), "cut: {frame}");
}

#[tokio::test]
async fn j_and_k_move_the_cursor_and_stop_at_the_ends() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "k");
    let at_top = frame(&bench, &section);
    assert!(
        at_top
            .lines()
            .nth(1)
            .is_some_and(|line| past_gutter(line).starts_with("    allow"))
    );

    keys(&bench, &mut section, &["j", "j", "j"]);
    let at_end = frame(&bench, &section);
    let lines = content(&at_end);
    assert!(lines[0].starts_with("architect"), "{at_end}");
    assert!(lines[1].starts_with("reviewer"), "{at_end}");
    assert!(
        lines[2].starts_with("    allow"),
        "the detail line moved: {at_end}"
    );
}

#[tokio::test]
async fn wants_requests_is_the_unscoped_read() {
    let (_bench, section) = bench_with_demo().await;
    let scope = bench_scope().await;
    let wanted = section.wants_requests(&scope);
    assert!(
        matches!(wanted.as_slice(), [StoreRequest::Personas]),
        "{wanted:?}"
    );
}

async fn bench_scope() -> htui_core::model::Scope {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    htui_core::model::Scope::from_workspace(workspaces.first().expect("a workspace"))
}

// ---- 9.3: the create form and the new body -----------------------------------------------------

#[tokio::test]
async fn n_opens_the_fields_and_enter_moves_to_the_body() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "scout");
    bench.key(&mut section, "enter");

    let frame = frame(&bench, &section);
    assert!(frame.contains("body of new persona `scout`"), "{frame}");
    assert!(requests(&bench).is_empty(), "nothing is sent before Ctrl+S");
}

#[tokio::test]
async fn ctrl_s_in_the_new_body_sends_create_persona() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "scout");
    keys(&bench, &mut section, &["tab", "tab", "tab", "tab"]);
    type_text(&bench, &mut section, "execute");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "You scout.");
    bench.key(&mut section, "ctrl-s");

    let sent = requests(&bench);
    let [StoreRequest::CreatePersona { new }] = sent.as_slice() else {
        panic!("expected one `CreatePersona`: {sent:?}")
    };
    assert_eq!(new.name, "scout");
    assert_eq!(new.description, "");
    assert_eq!(new.body, "You scout.");
    assert_eq!(
        new.tools,
        PersonaTools {
            allow: Vec::new(),
            deny: Vec::new(),
            deny_kinds: vec!["execute".to_owned()],
            command_run: true,
        }
    );
    assert_eq!(new.permission, PersonaPermission::default());
}

#[tokio::test]
async fn esc_in_the_new_body_returns_to_the_fields_and_keeps_the_body() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "scout");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "kept text");
    bench.key(&mut section, "esc");

    let form = frame(&bench, &section);
    assert!(form.contains("new persona"), "{form}");
    assert!(form.contains("name"), "{form}");

    bench.key(&mut section, "enter");
    let body = frame(&bench, &section);
    assert!(body.contains("body of new persona `scout`"), "{body}");
    assert!(body.contains("kept text"), "{body}");
    assert!(requests(&bench).is_empty());
}

#[tokio::test]
async fn a_blank_new_body_is_refused_with_the_stores_sentence() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "scout");
    bench.key(&mut section, "enter");
    bench.key(&mut section, "ctrl-s");

    let frame = frame(&bench, &section);
    assert!(frame.contains(BLANK_PERSONA_BODY), "{frame}");
    assert!(requests(&bench).is_empty(), "nothing is sent");
}

#[tokio::test]
async fn a_created_reply_closes_the_editor_and_selects_the_row() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "scout");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "You scout.");
    bench.key(&mut section, "ctrl-s");
    let sent = requests(&bench);
    let [StoreRequest::CreatePersona { new }] = sent.as_slice() else {
        panic!("expected one `CreatePersona`: {sent:?}")
    };
    let mut rows = demo_rows().await;
    let now = chrono::Utc::now();
    rows.push(Persona {
        id: new.id,
        name: new.name.clone(),
        description: new.description.clone(),
        body: new.body.clone(),
        tools: new.tools.clone(),
        permission: new.permission.clone(),
        created_at: now,
        updated_at: now,
    });

    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Created {
                id: new.id,
                name: "scout".to_owned(),
            },
        },
    );

    assert!(!section.captures_input(), "back to Browse");
    let frame = frame(&bench, &section);
    let lines = content(&frame);
    assert!(lines[2].starts_with("scout"), "{frame}");
    assert!(
        lines[3].starts_with("    allow"),
        "the cursor is on the new row: {frame}"
    );
    assert!(frame.contains("created persona `scout`"), "{frame}");
}

// ---- 9.3: the edit form ------------------------------------------------------------------------

#[tokio::test]
async fn e_opens_the_prefilled_form() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "e");

    let frame = frame(&bench, &section);
    assert!(frame.contains("edit persona `architect`"), "{frame}");
    for line in [
        field("name", "architect"),
        field("deny-kinds", "edit, delete, move"),
        field("command-run (y/n)", "y"),
        field("tools", ""),
        field("permission-default", ""),
    ] {
        assert!(
            frame.lines().any(|row| past_gutter(row) == line.trim_end()),
            "{line}: {frame}"
        );
    }
    assert!(bench.key_hint(&section).contains(FORM_EDIT_KEYS), "{frame}");
    insta::assert_snapshot!("form", frame);
}

#[tokio::test]
async fn e_then_enter_sends_only_the_changed_fields() {
    let rows = demo_rows().await;
    let row = architect(&rows);
    let (bench, mut section) = bench_with(rows).await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, " More.");
    bench.key(&mut section, "enter");

    let (id, expected, patch) = one_update(requests(&bench));
    assert_eq!(id, row.id);
    assert_eq!(expected, row.updated_at);
    assert_eq!(
        patch,
        PersonaPatch {
            description: Some(format!("{} More.", row.description)),
            ..PersonaPatch::default()
        }
    );
}

#[tokio::test]
async fn an_unchanged_form_sends_nothing() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "enter"]);

    assert!(requests(&bench).is_empty());
    assert!(!section.captures_input(), "the form closed");
    let frame = frame(&bench, &section);
    assert!(frame.contains(UNCHANGED), "{frame}");
    assert!(bench.key_hint(&section).contains(BROWSE_KEYS), "{frame}");
}

fn one_rule() -> PersonaRule {
    PersonaRule {
        matcher: PersonaMatch {
            tool_kind: Some("execute".to_owned()),
            command_prefix: Some("rm -rf".to_owned()),
            ..PersonaMatch::default()
        },
        answer: PersonaAnswer::RejectOnce,
        reason: "never wipe".to_owned(),
    }
}

#[tokio::test]
async fn a_permission_default_edit_keeps_the_rules() {
    let mut rows = demo_rows().await;
    for row in &mut rows {
        if row.id == ids::PERSONA_ARCHITECT {
            row.permission.rules = vec![one_rule()];
        }
    }
    let (bench, mut section) = bench_with(rows).await;
    bench.key(&mut section, "e");
    keys(&bench, &mut section, &["tab"; 6]);
    type_text(&bench, &mut section, "deny");
    bench.key(&mut section, "enter");

    let (_, _, patch) = one_update(requests(&bench));
    assert_eq!(
        patch.permission,
        Some(PersonaPermission {
            default: Some(PersonaDefault::Deny),
            rules: vec![one_rule()],
        })
    );
    assert_eq!(patch.tools, None);
    assert_eq!(
        (patch.name, patch.description, patch.body),
        (None, None, None)
    );
}

#[tokio::test]
async fn a_form_refusal_is_the_stores_sentence_and_focuses_its_field() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "tab", "tab"]);
    type_text(&bench, &mut section, "mcp__x__y");
    keys(&bench, &mut section, &["tab", "tab"]);
    bench.key(&mut section, "enter");

    assert!(requests(&bench).is_empty(), "nothing is sent");
    let refused = frame(&bench, &section);
    assert!(
        shows(&refused, &allow_names_an_mcp_tool("mcp__x__y")),
        "{refused}"
    );
    type_text(&bench, &mut section, "Z");
    let typed = frame(&bench, &section);
    assert!(
        typed
            .lines()
            .any(|line| past_gutter(line).starts_with("tools") && line.contains("mcp__x__yZ")),
        "the focus moved to `tools`: {typed}"
    );
}

#[tokio::test]
async fn command_run_must_be_y_or_n() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "e");
    keys(&bench, &mut section, &["tab"; 5]);
    bench.key(&mut section, "backspace");
    type_text(&bench, &mut section, "maybe");
    keys(&bench, &mut section, &["tab", "enter"]);

    assert!(requests(&bench).is_empty(), "nothing is sent");
    assert!(frame(&bench, &section).contains(COMMAND_RUN_IS_Y_OR_N));
    type_text(&bench, &mut section, "Z");
    let typed = frame(&bench, &section);
    assert!(
        typed.contains(&field("command-run (y/n)", "maybeZ")),
        "{typed}"
    );
}

// ---- 9.3: the body editor ----------------------------------------------------------------------

#[tokio::test]
async fn b_opens_the_body_and_ctrl_s_sends_the_body_only() {
    let rows = demo_rows().await;
    let row = architect(&rows);
    let (bench, mut section) = bench_with(rows).await;
    bench.key(&mut section, "b");

    let opened = frame(&bench, &section);
    assert!(opened.contains("body of `architect`"), "{opened}");
    assert!(bench.key_hint(&section).contains(EDITOR_KEYS), "{opened}");
    insta::assert_snapshot!("body", opened);

    type_text(&bench, &mut section, "Extra.");
    bench.key(&mut section, "ctrl-s");
    let (id, expected, patch) = one_update(requests(&bench));
    assert_eq!((id, expected), (row.id, row.updated_at));
    assert_eq!(
        patch,
        PersonaPatch {
            body: Some(format!("{}Extra.", row.body)),
            ..PersonaPatch::default()
        }
    );
}

#[tokio::test]
async fn h_and_l_type_into_the_body() {
    let rows = demo_rows().await;
    let row = architect(&rows);
    let (bench, mut section) = bench_with(rows).await;
    bench.key(&mut section, "b");
    assert!(section.captures_input(), "R-10: letters are text here");
    keys(&bench, &mut section, &["h", "l", "ctrl-s"]);

    let (_, _, patch) = one_update(requests(&bench));
    assert_eq!(patch.body, Some(format!("{}hl", row.body)));
}

#[tokio::test]
async fn esc_on_an_edited_body_warns_once() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "b");
    type_text(&bench, &mut section, "x");
    bench.key(&mut section, "esc");

    let warned = frame(&bench, &section);
    assert!(warned.contains(&unsaved_esc()), "{warned}");
    assert!(section.captures_input(), "still open");

    bench.key(&mut section, "esc");
    assert!(!section.captures_input(), "the second Esc discards");
    assert!(requests(&bench).is_empty());
}

/// A paste is an edit: it disarms the warned Esc and clears the notice, as a typed key does.
#[tokio::test]
async fn a_paste_after_the_warning_disarms_the_body_esc() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "b");
    type_text(&bench, &mut section, "x");
    bench.key(&mut section, "esc");
    assert!(frame(&bench, &section).contains(&unsaved_esc()));

    assert_eq!(bench.paste(&mut section, "pasted"), Handled::Consumed);
    let pasted = frame(&bench, &section);
    assert!(!pasted.contains(&unsaved_esc()), "{pasted}");

    bench.key(&mut section, "esc");
    let warned = frame(&bench, &section);
    assert!(section.captures_input(), "the paste re-arms the warning");
    assert!(warned.contains(&unsaved_esc()), "{warned}");
    assert!(requests(&bench).is_empty());
}

/// The demo rows with the architect's body set to `body`.
async fn rows_with_body(body: &str) -> Vec<Persona> {
    let mut rows = demo_rows().await;
    for row in &mut rows {
        if row.id == ids::PERSONA_ARCHITECT {
            body.clone_into(&mut row.body);
        }
    }
    rows
}

/// R1 L-4: the `TextArea` turns a lone `\r` into a line break, so the baseline is the area's
/// text, not the row's: an untouched body is unchanged however the row spells its breaks.
#[tokio::test]
async fn an_untouched_body_holding_a_carriage_return_is_unchanged() {
    let (bench, mut section) = bench_with(rows_with_body("one\rtwo\r\nthree\n").await).await;

    bench.key(&mut section, "b");
    bench.key(&mut section, "esc");
    assert!(
        !section.captures_input(),
        "Esc closes an untouched body without the warning: {}",
        frame(&bench, &section)
    );
    assert!(!frame(&bench, &section).contains(&unsaved_esc()));

    keys(&bench, &mut section, &["b", "ctrl-s"]);
    assert!(requests(&bench).is_empty(), "nothing is sent");
    assert!(!section.captures_input(), "the editor closed");
    assert!(frame(&bench, &section).contains(UNCHANGED));

    bench.key(&mut section, "b");
    let mut rows = rows_with_body("moved\relsewhere\n").await;
    for row in &mut rows {
        if row.id == ids::PERSONA_ARCHITECT {
            row.updated_at += Duration::seconds(5);
        }
    }
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Stale {
                id: ids::PERSONA_ARCHITECT,
            },
        },
    );
    let rebased = frame(&bench, &section);
    assert!(
        rebased.contains("moved"),
        "the untouched body rebased: {rebased}"
    );
    assert!(rebased.contains("elsewhere"), "{rebased}");
    bench.key(&mut section, "esc");
    assert!(
        !section.captures_input(),
        "the rebased body is untouched too: {}",
        frame(&bench, &section)
    );
}

// ---- 9.3: replies --------------------------------------------------------------------------------

/// The demo rows with the architect's description and token moved by another writer.
async fn moved_elsewhere(description: &str) -> (Vec<Persona>, Persona) {
    let mut rows = demo_rows().await;
    for row in &mut rows {
        if row.id == ids::PERSONA_ARCHITECT {
            row.description = description.to_owned();
            row.updated_at += Duration::seconds(5);
        }
    }
    let row = architect(&rows);
    (rows, row)
}

#[tokio::test]
async fn a_stale_form_rebases_untouched_fields() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "-x");
    bench.key(&mut section, "enter");
    let _ = one_update(requests(&bench));

    let (rows, row) = moved_elsewhere("Moved elsewhere.").await;
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Stale { id: row.id },
        },
    );

    let frame = frame(&bench, &section);
    assert!(
        frame.contains(&field("description", "Moved elsewhere.")),
        "{frame}"
    );
    assert!(frame.contains(&field("name", "architect-x")), "{frame}");
    assert!(shows(&frame, CHANGED_ELSEWHERE), "{frame}");

    bench.key(&mut section, "enter");
    let (_, expected, patch) = one_update(requests(&bench));
    assert_eq!(
        expected, row.updated_at,
        "the retry carries the row's token"
    );
    assert_eq!(
        patch,
        PersonaPatch {
            name: Some("architect-x".to_owned()),
            ..PersonaPatch::default()
        }
    );
}

#[tokio::test]
async fn a_stale_form_names_a_field_changed_on_both_sides() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, " mine");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);

    let (rows, row) = moved_elsewhere("Theirs.").await;
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Stale { id: row.id },
        },
    );

    let frame = frame(&bench, &section);
    assert!(
        shows(
            &frame,
            "changed elsewhere \u{2014} reloaded; Enter retries \u{b7} also changed elsewhere: \
             description"
        ),
        "{frame}"
    );
    assert!(frame.contains(" mine"), "the typed text is kept: {frame}");
}

#[tokio::test]
async fn gone_closes_the_editor() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, "!");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);

    let rows: Vec<Persona> = demo_rows()
        .await
        .into_iter()
        .filter(|row| row.id != ids::PERSONA_ARCHITECT)
        .collect();
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Gone {
                id: ids::PERSONA_ARCHITECT,
            },
        },
    );

    assert!(!section.captures_input());
    assert!(frame(&bench, &section).contains(DELETED_ELSEWHERE));
}

#[tokio::test]
async fn a_write_key_while_a_write_is_in_flight_is_refused() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, "!");
    keys(&bench, &mut section, &["enter", "esc"]);
    let _ = requests(&bench);

    bench.key(&mut section, "n");

    assert!(!section.captures_input(), "no form opened");
    assert!(
        error_text(&bench, &section)
            .contains("still saving the persona \u{2014} wait for the store's answer"),
        "{}",
        frame(&bench, &section)
    );
}

#[tokio::test]
async fn a_refused_write_keeps_the_editor_over_its_text() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, "!");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "update_persona",
            message: "persona.description holds a NUL".to_owned(),
        },
    );

    assert!(section.captures_input(), "the form stays open");
    assert!(frame(&bench, &section).contains("edit persona `architect`"));
    assert!(
        error_text(&bench, &section).contains("persona.description holds a NUL"),
        "{}",
        frame(&bench, &section)
    );
    bench.key(&mut section, "enter");
    let _ = one_update(requests(&bench));
}

#[tokio::test]
async fn a_section_debug_prints_no_typed_text() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "secret");
    let shown = format!("{section:?}");
    assert!(!shown.contains("secret"), "{shown}");

    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "classified");
    let shown = format!("{section:?}");
    assert!(
        !shown.contains("secret") && !shown.contains("classified"),
        "{shown}"
    );
}

// ---- 9.4: the rules editor -----------------------------------------------------------------------

/// §2.3's fixed rows 1 and 2.
fn two_rules() -> Vec<PersonaRule> {
    vec![
        one_rule(),
        PersonaRule {
            matcher: PersonaMatch {
                path_prefix: Some("/etc".to_owned()),
                ..PersonaMatch::default()
            },
            answer: PersonaAnswer::RejectAlways,
            reason: String::new(),
        },
    ]
}

/// The demo rows with the architect carrying [`two_rules`] and `default: ask`.
async fn ruled_rows() -> Vec<Persona> {
    let mut rows = demo_rows().await;
    for row in &mut rows {
        if row.id == ids::PERSONA_ARCHITECT {
            row.permission = PersonaPermission {
                default: Some(PersonaDefault::Ask),
                rules: two_rules(),
            };
        }
    }
    rows
}

#[tokio::test]
async fn r_opens_the_rules_editor_one_line_per_rule() {
    let (bench, mut section) = bench_with(ruled_rows().await).await;
    bench.key(&mut section, "r");

    let frame = frame(&bench, &section);
    assert!(frame.contains("rules of `architect`"), "{frame}");
    assert!(
        frame.contains("reject_once kind=execute command=\"rm -rf\" # never wipe"),
        "{frame}"
    );
    assert!(frame.contains("reject_always path=/etc"), "{frame}");
    assert!(section.captures_input());
    insta::assert_snapshot!("rules", frame);
}

#[tokio::test]
async fn a_paste_after_the_warning_disarms_the_rules_esc() {
    let (bench, mut section) = bench_with(ruled_rows().await).await;
    bench.key(&mut section, "r");
    type_text(&bench, &mut section, "x");
    bench.key(&mut section, "esc");
    assert!(frame(&bench, &section).contains(&unsaved_esc()));

    assert_eq!(bench.paste(&mut section, "pasted"), Handled::Consumed);
    assert!(!frame(&bench, &section).contains(&unsaved_esc()));

    bench.key(&mut section, "esc");
    let warned = frame(&bench, &section);
    assert!(section.captures_input(), "the paste re-arms the warning");
    assert!(warned.contains(&unsaved_esc()), "{warned}");
    assert!(requests(&bench).is_empty());
}

#[tokio::test]
async fn rules_save_sends_the_permission_with_the_default_kept() {
    let (bench, mut section) = bench_with(ruled_rows().await).await;
    bench.key(&mut section, "r");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "reject_once kind=read");
    bench.key(&mut section, "ctrl-s");

    let (id, _, patch) = one_update(requests(&bench));
    assert_eq!(id, ids::PERSONA_ARCHITECT);
    let mut rules = two_rules();
    rules.push(PersonaRule {
        matcher: PersonaMatch {
            tool_kind: Some("read".to_owned()),
            ..PersonaMatch::default()
        },
        answer: PersonaAnswer::RejectOnce,
        reason: String::new(),
    });
    assert_eq!(
        patch,
        PersonaPatch {
            permission: Some(PersonaPermission {
                default: Some(PersonaDefault::Ask),
                rules,
            }),
            ..PersonaPatch::default()
        }
    );
}

#[tokio::test]
async fn a_rules_line_error_names_the_line_and_sends_nothing() {
    let (bench, mut section) = bench_with(ruled_rows().await).await;
    bench.key(&mut section, "r");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "reject_once colour=red");
    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty(), "nothing is sent");
    let frame = frame(&bench, &section);
    assert!(
        shows(
            &frame,
            "rules line 3: `colour` is not a rule key; a rule takes kind, name, path and command"
        ),
        "{frame}"
    );
    assert!(section.captures_input(), "the editor stays open");
}

#[tokio::test]
async fn a_misspelt_rule_kind_is_refused_before_sending() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "r");
    type_text(&bench, &mut section, "reject_once kind=exec");
    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty(), "nothing is sent");
    let frame = frame(&bench, &section);
    assert!(
        shows(
            &frame,
            &format!("rules line 1: {}", rule_kind_unknown("exec"))
        ),
        "{frame}"
    );
}

#[tokio::test]
async fn an_empty_match_is_refused_with_the_stores_sentence() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "r");
    type_text(&bench, &mut section, "reject_once");
    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty(), "nothing is sent");
    assert!(shows(&frame(&bench, &section), RULE_MATCHES_EVERYTHING));
}

// ---- 9.4: the delete question ------------------------------------------------------------------

#[tokio::test]
async fn d_asks_and_y_sends_delete_persona() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["j", "d"]);

    let asked = frame(&bench, &section);
    assert!(
        asked.contains("delete persona `reviewer`? a persona bound to a phase is refused."),
        "{asked}"
    );
    assert!(bench.key_hint(&section).contains(DELETING_KEYS), "{asked}");
    insta::assert_snapshot!("delete_ask", asked);

    bench.key(&mut section, "y");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::DeletePersona { id }] if *id == ids::PERSONA_REVIEWER
        ),
        "{sent:?}"
    );
}

#[tokio::test]
async fn n_or_esc_at_the_question_sends_nothing() {
    let (bench, mut section) = bench_with_demo().await;
    for stop in ["n", "esc"] {
        keys(&bench, &mut section, &["d", stop]);
        assert!(!section.captures_input(), "{stop}: back to Browse");
        assert!(bench.key_hint(&section).contains(BROWSE_KEYS), "{stop}");
    }
    assert!(bench.drained().is_empty(), "nothing at all was emitted");
}

#[tokio::test]
async fn a_bound_refusal_closes_the_question_and_shows_the_sentence() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["j", "d", "y"]);
    let _ = requests(&bench);
    let sentence = persona_is_bound(
        "reviewer",
        &[("htui".to_owned(), "feature".to_owned(), "review".to_owned())],
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "delete_persona",
            message: sentence.clone(),
        },
    );

    assert!(!section.captures_input(), "the question closed");
    assert!(
        shows(&error_text(&bench, &section), &sentence),
        "{}",
        frame(&bench, &section)
    );
}

#[tokio::test]
async fn a_deleted_reply_says_which() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["j", "d", "y"]);
    let _ = requests(&bench);
    let rows: Vec<Persona> = demo_rows()
        .await
        .into_iter()
        .filter(|row| row.id != ids::PERSONA_REVIEWER)
        .collect();

    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Deleted {
                id: ids::PERSONA_REVIEWER,
            },
        },
    );

    assert!(!section.captures_input());
    let frame = frame(&bench, &section);
    assert!(frame.contains("deleted persona `reviewer`"), "{frame}");
    assert!(
        !frame.contains("reviewer \u{b7}"),
        "the row is gone: {frame}"
    );
}

// ---- 9.4: the import ---------------------------------------------------------------------------

/// `I`, the path, `Enter`: the import in flight.
fn start_import(bench: &SectionBench, section: &mut PersonasSection) {
    bench.key(section, "I");
    type_text(bench, section, "/srv/agents");
    bench.key(section, "enter");
}

#[tokio::test]
async fn upper_i_opens_the_path_and_enter_sends_import_personas() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "I");
    assert!(section.captures_input(), "the path field takes letters");
    type_text(&bench, &mut section, "/srv/agents");
    bench.key(&mut section, "enter");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::ImportPersonas { path }] if path == "/srv/agents"
        ),
        "{sent:?}"
    );
    assert!(!section.captures_input(), "back to Browse");
    assert!(frame(&bench, &section).contains(IMPORTING));
}

#[tokio::test]
async fn an_empty_path_is_refused() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["I", "enter"]);

    assert!(requests(&bench).is_empty(), "nothing is sent");
    assert!(shows(&frame(&bench, &section), ENTER_A_PATH));
}

fn imported(name: &str, dropped: &[&str]) -> PersonaOutcome {
    PersonaOutcome::Imported {
        name: name.to_owned(),
        path: format!("/srv/agents/{name}.md"),
        dropped: dropped.iter().map(|tool| (*tool).to_owned()).collect(),
    }
}

/// One of each outcome, with fixed fake paths (no tempdir in a snapshot).
fn mixed_report() -> Vec<PersonaOutcome> {
    vec![
        imported(
            "code-architect",
            &["mcp__gortex__search", "mcp__gortex__read"],
        ),
        PersonaOutcome::Refused {
            path: "/srv/agents/gortex-search.md".to_owned(),
            message: PersonaFileError::OnlyMcpTools.to_string(),
        },
        PersonaOutcome::Refused {
            path: "/srv/agents/reviewer.md".to_owned(),
            message: "persona `reviewer` exists; edit it in Settings \u{203a} Personas, or \
                      delete it and import again"
                .to_owned(),
        },
        PersonaOutcome::Skipped {
            path: "/srv/agents/README.md".to_owned(),
            reason: NO_FRONTMATTER.to_owned(),
        },
    ]
}

#[tokio::test]
async fn a_clean_import_says_so_in_the_notice() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: vec![imported("code-architect", &[]), imported("scout", &[])],
        })),
    );

    assert!(!section.captures_input(), "no report opens");
    let frame = frame(&bench, &section);
    assert!(frame.contains("imported code-architect, scout"), "{frame}");
}

#[tokio::test]
async fn an_import_with_a_refusal_or_a_drop_opens_the_report() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: mixed_report(),
        })),
    );

    assert!(section.captures_input(), "the report is open");
    let report = frame(&bench, &section);
    assert!(
        report.starts_with("imported 1 \u{b7} refused 2 \u{b7} skipped 1"),
        "{report}"
    );
    assert!(bench.key_hint(&section).contains(REPORT_KEYS), "{report}");
    insta::assert_snapshot!("import_report", report);

    bench.key(&mut section, "j");
    let scrolled = frame(&bench, &section);
    assert_ne!(
        scrolled.lines().nth(1),
        report.lines().nth(1),
        "j scrolls one line"
    );

    bench.key(&mut section, "esc");
    assert!(!section.captures_input(), "back to Browse");
    assert!(bench.key_hint(&section).contains(BROWSE_KEYS));
}

#[tokio::test]
async fn an_import_landing_over_an_editor_says_the_counts() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);
    bench.key(&mut section, "e");
    assert!(
        section.captures_input(),
        "the form opened while the walk ran"
    );

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: mixed_report(),
        })),
    );

    assert!(section.captures_input(), "the editor is kept");
    assert!(frame(&bench, &section).contains("edit persona `architect`"));
    assert!(
        shows(
            &error_text(&bench, &section),
            "imported 1 \u{b7} refused 2 \u{b7} skipped 1 \u{b7} dropped 1 \u{2014} the report \
             opens when the editor closes"
        ),
        "{}",
        frame(&bench, &section)
    );

    // R1 M-1: the report was kept, and the next return to Browse opens it.
    bench.key(&mut section, "esc");
    assert!(section.captures_input(), "the report opened");
    let report = frame(&bench, &section);
    assert!(
        report.starts_with("imported 1 \u{b7} refused 2 \u{b7} skipped 1"),
        "{report}"
    );
    assert!(report.contains("gortex-search.md"), "{report}");
    assert!(bench.key_hint(&section).contains(REPORT_KEYS), "{report}");

    bench.key(&mut section, "esc");
    assert!(!section.captures_input(), "back to Browse");
    assert!(bench.key_hint(&section).contains(BROWSE_KEYS));
}

/// R1 M-1 (OQ-7, R-13: every drop is named): an import whose only issue is dropped `mcp__`
/// entries, landing over an editor, says so and opens its report once the editor closes.
#[tokio::test]
async fn an_import_with_only_drops_landing_over_an_editor_keeps_its_report() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);
    bench.key(&mut section, "b");
    assert!(section.captures_input(), "the body editor opened");

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: vec![imported("code-architect", &["mcp__gortex__search"])],
        })),
    );

    assert!(frame(&bench, &section).contains("body of `architect`"));
    assert!(
        shows(
            &error_text(&bench, &section),
            "imported 1 \u{b7} refused 0 \u{b7} skipped 0 \u{b7} dropped 1 \u{2014} the report \
             opens when the editor closes"
        ),
        "{}",
        frame(&bench, &section)
    );

    bench.key(&mut section, "esc");
    let report = frame(&bench, &section);
    assert!(section.captures_input(), "the report opened: {report}");
    assert!(bench.key_hint(&section).contains(REPORT_KEYS), "{report}");
    assert!(
        shows(&report, "dropped from `tools`: `mcp__gortex__search`"),
        "the drop is named: {report}"
    );
}

/// R1 L-2: an import whose re-read failed keeps the list it had, says what landed and why the
/// list was not re-read.
#[tokio::test]
async fn an_import_whose_reread_failed_keeps_the_list_and_says_why() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);
    let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Err(lost.clone()),
            report: vec![imported("scout", &[])],
        })),
    );

    assert!(!section.captures_input(), "a clean report stays a notice");
    let frame = frame(&bench, &section);
    assert!(
        frame.contains("architect \u{b7} "),
        "the list is kept: {frame}"
    );
    assert!(frame.contains("reviewer \u{b7} "), "{frame}");
    assert!(shows(&frame, "imported scout"), "{frame}");
    assert!(
        shows(
            &error_text(&bench, &section),
            &format!("the list was not re-read: store unreachable: {DATABASE_UNREACHABLE}")
        ),
        "{frame}"
    );
}

// ---- 9.5: registration and offline ---------------------------------------------------------------

/// Personas are not mirrored: offline the read is refused, the section says so in `theme.error`
/// and offers no key but navigation.
#[tokio::test]
async fn offline_the_section_says_unavailable_and_offers_no_keys() {
    // `App::start` issues `ConnectionInfo`, which over a non-`Memory` backend reaches the keyring.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "personas-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(chrono::Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        PersonasSection::new(),
    )])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains(" Personas "), "{frame}");
    assert!(
        shows(&frame, "personas unavailable: store unreachable:"),
        "{frame}"
    );
    assert!(shows(&frame, DATABASE_UNREACHABLE), "{frame}");
    assert!(!frame.contains(BROWSE_KEYS), "no keys are offered: {frame}");

    // The first line is the shell's header: the refused read's flash gives way on the first key,
    // so the section's rows are what must not move.
    let pane = |frame: &str| -> Vec<String> {
        let lines: Vec<String> = frame.lines().map(str::to_owned).collect();
        lines[1..].to_vec()
    };
    for key in ["n", "e", "d", "I"] {
        harness.key(key);
        harness.settle().await;
        assert_eq!(
            pane(&harness.render()),
            pane(&frame),
            "`{key}` changes nothing on screen"
        );
    }
    insta::assert_snapshot!("offline", frame);
}

/// D22: the product registers `Personas` last, so the strip reads eight sections and seven `l`
/// reach it, over the demo registry.
#[tokio::test]
async fn the_product_registers_personas_last() {
    let mut harness = Harness::demo();
    htui::app::register_all(harness.app());
    harness.settle().await;
    // Settings is the fourth tab (MOD-118 M1 D14 removed the Requirements tab).
    harness.key("4");
    harness.settle().await;
    for _ in 0..7 {
        harness.key("l");
    }
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains(" Boxes  Personas "),
        "Personas follows Boxes: {frame}"
    );
    assert!(frame.contains("architect \u{b7} "), "{frame}");
    assert!(frame.contains("reviewer \u{b7} "), "{frame}");
    assert!(
        frame.contains(BROWSE_KEYS),
        "the active section is Personas: {frame}"
    );
}

/// MOD-80 review L1, MOD-115 M3: the rows a section drew in the kit's selection band, as
/// `(y, text)`: the `▌` gutter in the tab's accent at column 0, then the row black on cyan over
/// the whole width so no span's own colour shows through the cursor.
fn selected_rows(buffer: &Buffer) -> Vec<(u16, String)> {
    let selected = Theme::default().selected;
    let accent = Theme::default().tab_accent("settings");
    let (fg, bg) = (
        selected.fg.expect("selected has a foreground"),
        selected.bg.expect("selected has a background"),
    );
    (0..buffer.area.height)
        .filter(|y| buffer[(1, *y)].bg == bg)
        .map(|y| {
            let gutter = &buffer[(0, y)];
            assert_eq!(gutter.symbol(), "\u{258c}", "the gutter marks row {y}");
            assert_eq!(gutter.fg, accent.fg.unwrap_or(Color::Reset), "row {y}");
            let text: String = (1..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned();
            for x in 1..buffer.area.width {
                let cell = &buffer[(x, y)];
                assert_eq!((cell.fg, cell.bg), (fg, bg), "{text:?} at x = {x}");
            }
            (y, text)
        })
        .collect()
}

/// MOD-80 review L1: the Personas cursor row is drawn in `theme.selected`, as Connection's is; its
/// detail line under it is not.
#[tokio::test]
async fn the_cursor_row_is_drawn_selected() {
    let (bench, mut section) = bench_with_demo().await;
    let first = selected_rows(&drawn(&bench, &section));
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].1.starts_with("architect"), "{first:?}");
    bench.key(&mut section, "j");
    let second = selected_rows(&drawn(&bench, &section));
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(second[0].1.starts_with("reviewer"), "{second:?}");
}

// ---- MOD-67 M3: keys through the context stacks ------------------------------------------------

/// A bench handing the section `keys` instead of the compiled defaults, the demo registry
/// delivered.
async fn bench_with_keys(file: &str) -> (SectionBench, PersonasSection) {
    let keys = htui::keys::load_str(file).expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = PersonasSection::new();
    bench.reply(&mut section, &StoreReply::Personas(demo_rows().await));
    let _ = bench.drained();
    (bench, section)
}

/// D14 (L-D Q10): `alt-y` is not `y`. The question stays, nothing is sent, and the chord goes to
/// the shell (a modal mode passes ALT); `y` then deletes.
#[tokio::test]
async fn alt_y_at_the_delete_question_deletes_nothing() {
    let (bench, mut section) = bench_with_demo().await;
    keys(&bench, &mut section, &["j", "d"]);

    for chord in ["alt-y", "alt-n", "alt-esc"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "{chord}");
        assert!(section.captures_input(), "{chord}: still asking");
    }
    assert!(requests(&bench).is_empty(), "no chord sent the delete");
    assert!(bench.key_hint(&section).contains(DELETING_KEYS));

    bench.key(&mut section, "y");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::DeletePersona { id }] if *id == ids::PERSONA_REVIEWER
        ),
        "`y` still deletes"
    );
}

/// D5: the import report scrolls and closes on its own chords only; `alt-esc`, `alt-enter` and
/// `alt-j` leave it where it was, and `Enter` (a view default of `common.back`) closes it.
#[tokio::test]
async fn alt_enter_and_alt_esc_keep_the_report_open() {
    let (bench, mut section) = bench_with_demo().await;
    start_import(&bench, &mut section);
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: mixed_report(),
        })),
    );
    let report = frame(&bench, &section);

    for chord in ["alt-esc", "alt-enter", "alt-j", "ctrl-down"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "{chord}");
        assert!(section.captures_input(), "{chord} leaves the report open");
        assert_eq!(frame(&bench, &section), report, "{chord} moves nothing");
    }
    for chord in ["tab", "q", "x"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Consumed, "{chord}");
        assert!(
            section.captures_input(),
            "{chord} is swallowed by the report"
        );
    }

    bench.key(&mut section, "enter");
    assert!(!section.captures_input(), "Enter closes the report");
}

/// D5: `F1` (and `ctrl-c`) from the body editor goes to the shell, which opens help; `Tab` is
/// neither typed nor passed.
#[tokio::test]
async fn f1_in_the_body_editor_is_not_typed_and_is_passed() {
    let (bench, mut section) = bench_with_demo().await;
    bench.key(&mut section, "b");
    let opened = frame(&bench, &section);

    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass);
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert_eq!(bench.key(&mut section, "tab"), Handled::Consumed);
    assert!(section.captures_input(), "the editor stays open");
    assert_eq!(frame(&bench, &section), opened, "nothing was typed");
}

/// D5: the form's focus moves on `Tab`/`Down` and `BackTab`/`Up` only; a modified arrow is a
/// chord for the shell.
#[tokio::test]
async fn ctrl_down_in_the_form_keeps_the_focus() {
    let rows = demo_rows().await;
    let row = architect(&rows);
    let (bench, mut section) = bench_with(rows).await;
    keys(&bench, &mut section, &["e", "down"]);
    for chord in ["ctrl-down", "alt-tab", "ctrl-up", "alt-backtab"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "{chord}");
    }
    type_text(&bench, &mut section, " More.");
    bench.key(&mut section, "enter");

    let (_, _, patch) = one_update(requests(&bench));
    assert_eq!(
        patch,
        PersonaPatch {
            description: Some(format!("{} More.", row.description)),
            ..PersonaPatch::default()
        },
        "the description kept the focus"
    );
}

/// D13 and L-D Q3: the editors take `form.save` from the resolver after the `TextArea`, so a
/// rebound save chord saves (the only save: since MOD-67 M4 D6 the widget passes `Ctrl+s` like
/// every chord), and the hint shows the new chord.
#[tokio::test]
async fn a_rebound_save_saves_the_body() {
    let (bench, mut section) =
        bench_with_keys("version = 1\n[settings.personas]\nsave = [\"f2\"]\n").await;
    bench.key(&mut section, "b");
    let opened = frame(&bench, &section);
    assert!(
        bench
            .key_hint(&section)
            .contains("F2 save \u{b7} Esc cancel \u{b7} Enter breaks the line"),
        "{opened}"
    );

    type_text(&bench, &mut section, "Extra.");
    assert_eq!(bench.key(&mut section, "f2"), Handled::Consumed);
    let (_, _, patch) = one_update(requests(&bench));
    assert!(
        patch
            .body
            .as_deref()
            .is_some_and(|body| body.ends_with("Extra.")),
        "{patch:?}"
    );
}

/// D14: one rebinding through the shell. `[settings.personas] import = ["i"]`: the hint shows
/// `i import`, `I` does nothing, and `i` opens the path field.
#[tokio::test]
async fn a_rebound_import_opens_on_its_new_chord_only() {
    let keys = htui::keys::load_str("version = 1\n[settings.personas]\nimport = [\"i\"]\n")
        .expect("the key file loads");
    let mut harness =
        Harness::demo()
            .with_keys(keys)
            .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
                PersonasSection::new(),
            )])));
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains(
            "j/k select \u{b7} n new \u{b7} e edit \u{b7} b body \u{b7} r rules \u{b7} d delete \u{b7} i import"
        ),
        "{frame}"
    );
    let pane = |frame: &str| -> Vec<String> {
        let lines: Vec<String> = frame.lines().map(str::to_owned).collect();
        lines[..lines.len() - 1].to_vec()
    };
    harness.key("I");
    harness.settle().await;
    assert_eq!(
        pane(&harness.render()),
        pane(&frame),
        "`I` is no longer import"
    );

    harness.key("i");
    harness.settle().await;
    let opened = harness.render();
    assert!(opened.contains(IMPORT_KEYS), "`i` opens the path: {opened}");
}

// ---- MOD-115 M3 (lane L-kinds): the section on the kit ---------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): every field's `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// Every converted hint reads as before under the compiled keys and names the rebound chords once
/// `[field]` moves them (MD-A, C6): the forms, the body and rules editors and the import path.
#[tokio::test]
async fn every_field_hint_names_the_field_keys_in_force() {
    let (bench, mut section) = bench_with_keys(FIELD_REBOUND).await;
    let compiled = SectionBench::new().await;
    let hint = |section: &PersonasSection| bench.key_hint(section);
    let compiled_hint = |section: &PersonasSection| compiled.key_hint(section);

    bench.key(&mut section, "e");
    assert!(compiled_hint(&section).contains(FORM_EDIT_KEYS));
    assert!(
        hint(&section).contains("Tab/Shift+Tab field \u{b7} Ctrl+t save \u{b7} Ctrl+o cancel"),
        "{}",
        hint(&section)
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "n");
    assert!(
        compiled_hint(&section).contains("Tab/Shift+Tab field \u{b7} Enter body \u{b7} Esc cancel")
    );
    assert!(
        hint(&section).contains("Ctrl+t body \u{b7} Ctrl+o cancel"),
        "{}",
        hint(&section)
    );
    type_text(&bench, &mut section, "scout");
    bench.key(&mut section, "enter");
    assert!(
        compiled_hint(&section).contains("Ctrl+s create \u{b7} Esc back to the fields"),
        "{}",
        compiled_hint(&section)
    );
    assert!(
        hint(&section).contains("Ctrl+s create \u{b7} Ctrl+o back to the fields"),
        "{}",
        hint(&section)
    );
    bench.key(&mut section, "esc");
    bench.key(&mut section, "esc");

    bench.key(&mut section, "b");
    assert!(compiled_hint(&section).contains(EDITOR_KEYS));
    assert!(
        hint(&section).contains("Ctrl+s save \u{b7} Ctrl+o cancel \u{b7} Ctrl+t breaks the line"),
        "{}",
        hint(&section)
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "I");
    assert!(compiled_hint(&section).contains(IMPORT_KEYS));
    assert!(
        hint(&section).contains("Ctrl+t import \u{b7} Ctrl+o cancel"),
        "{}",
        hint(&section)
    );
    assert!(!hint(&section).contains("Enter"), "{}", hint(&section));
}

/// The sentences that name a key read it from the keys in force (MD-A, C5, D-5): the unsaved
/// warning names the cancel key, a stale form the retry key, a clash the retry key too.
#[tokio::test]
async fn the_sentences_name_the_keys_in_force() {
    let (bench, mut section) = bench_with_keys(FIELD_REBOUND).await;
    bench.key(&mut section, "b");
    type_text(&bench, &mut section, "x");
    bench.key(&mut section, "esc");
    let warned = frame(&bench, &section);
    assert!(
        warned.contains("unsaved changes \u{2014} Ctrl+o again discards"),
        "{warned}"
    );
    assert_eq!(unsaved_esc(), "unsaved changes \u{2014} Esc again discards");
    assert_eq!(
        unsaved(None),
        "unsaved changes \u{2014} cancel again to discard"
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "-x");
    bench.key(&mut section, "enter");
    let _ = one_update(requests(&bench));
    let (rows, row) = moved_elsewhere("Moved elsewhere.").await;
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Stale { id: row.id },
        },
    );
    let frame_text = frame(&bench, &section);
    assert!(
        shows(
            &frame_text,
            "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+t retries against the \
             current row"
        ),
        "{frame_text}"
    );
}

/// A field changed on both sides names the retry key in force too (MD-A, D-5): the clash
/// sentence under `[field]` moved.
#[tokio::test]
async fn a_clash_names_the_retry_key_in_force() {
    let (bench, mut section) = bench_with_keys(FIELD_REBOUND).await;
    keys(&bench, &mut section, &["e", "down"]);
    type_text(&bench, &mut section, " mine");
    // The bench hands the section the canonical `Enter`, as the shell's `[field]` translation does.
    bench.key(&mut section, "enter");
    let _ = one_update(requests(&bench));

    let (rows, row) = moved_elsewhere("Theirs.").await;
    bench.reply(
        &mut section,
        &StoreReply::PersonaWritten {
            personas: rows,
            outcome: PersonaWrite::Stale { id: row.id },
        },
    );

    let frame = frame(&bench, &section);
    assert!(
        shows(
            &frame,
            "changed elsewhere \u{2014} reloaded; Ctrl+t retries \u{b7} also changed elsewhere: \
             description"
        ),
        "{frame}"
    );
    assert!(
        !frame.contains("Enter retries"),
        "no literal key is left: {frame}"
    );
}

/// MOD-85: in the fields form and the import path the accent marks the focused row's gutter
/// alone; no label is drawn in it.
#[tokio::test]
async fn the_forms_mark_the_focused_row_and_no_label_takes_the_accent() {
    let (bench, mut section) = bench_with_demo().await;
    let accent = bench
        .ctx()
        .accent()
        .fg
        .expect("the Settings accent has a colour");
    let accented = |section: &PersonasSection| -> Vec<(u16, u16)> {
        let buffer = drawn(&bench, section);
        (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| buffer[(*x, *y)].fg == accent)
            .filter(|(x, y)| {
                assert_eq!(
                    buffer[(*x, *y)].symbol(),
                    "\u{258c}",
                    "only a gutter: ({x},{y})"
                );
                true
            })
            .collect()
    };

    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    let marked = accented(&section);
    let description = u16::try_from(
        frame(&bench, &section)
            .lines()
            .position(|line| past_gutter(line).starts_with("description "))
            .expect("a description row"),
    )
    .expect("a row");
    assert_eq!(marked, vec![(0, description)], "the focused field alone");
    bench.key(&mut section, "esc");

    bench.key(&mut section, "I");
    let marked = accented(&section);
    let drawn_text = frame(&bench, &section);
    let path = u16::try_from(
        drawn_text
            .lines()
            .position(|line| past_gutter(line).split_whitespace().next() == Some("path"))
            .unwrap_or_else(|| panic!("a path row: {drawn_text}")),
    )
    .expect("a row");
    assert!(marked.contains(&(0, path)), "{marked:?} {drawn_text}");
    assert_eq!(
        marked.len(),
        2,
        "the path row and the list cursor: {marked:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2), with the
/// keys in force.
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = PersonasSection::new();
    let unread = frame(&bench, &section);
    assert!(unread.contains("personas not read yet"), "{unread}");
    assert!(
        unread.contains("they appear once the store answers"),
        "{unread}"
    );

    bench.reply(&mut section, &StoreReply::Personas(Vec::new()));
    let none = frame(&bench, &section);
    assert!(none.contains("no personas yet"), "{none}");
    assert!(
        none.contains("n adds one \u{b7} I imports a file"),
        "{none}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "personas",
            message: "store unreachable".to_owned(),
        },
    );
    assert!(
        error_text(&bench, &section).contains("personas unavailable: store unreachable"),
        "{}",
        error_text(&bench, &section)
    );
    let refused = frame(&bench, &section);
    assert!(
        refused.contains("personas are not mirrored: they return once the store answers"),
        "{refused}"
    );
}

/// The section reports its scroll for the Settings pane's scrollbar (MOD-115 M3 D-11).
#[tokio::test]
async fn the_section_reports_its_scroll_for_the_pane() {
    let (bench, section) = bench_with_demo().await;
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        None,
        "nothing is drawn yet"
    );
    let _ = frame(&bench, &section);
    // Two rows and the cursor row's one detail line.
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((3, 0))
    );
    // RV2 (RV1 M2's span): beside the rows the list was drawn into, the notice under them not
    // padded in.
    let rows = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the rect the list was drawn into");
    assert_eq!((rows.y, rows.width), (0, 100), "{rows:?}");
}

/// One section drawn inside a kit pane as the Settings tab draws it (MOD-115 M3 C3, D-11): the
/// section into the pane's inner rect first, then the frame with the section's scroll as its bar.
fn framed_at(bench: &SectionBench, section: &dyn SettingsSection, height: u16) -> Buffer {
    let area = Rect::new(0, 0, 100, height);
    let mut terminal = Terminal::with_options(
        TestBackend::new(100, height),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    let theme = Theme::default();
    terminal
        .draw(|frame| {
            let area = frame.area();
            section.render(frame, Pane::inner(area), &ctx);
            let mut pane = Pane::new(section.title());
            if let Some(span) = section.scroll() {
                pane = pane.scroll(span);
            }
            let _ = pane.render(frame, area, &theme);
        })
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// Whether the scrollbar's thumb (`┃`) is drawn on the right border.
fn has_thumb(buffer: &Buffer) -> bool {
    let x = buffer.area.width - 1;
    (0..buffer.area.height).any(|y| buffer[(x, y)].symbol() == "\u{2503}")
}

/// MOD-115 M3 D-11: the pane measures its bar against its whole inner rect, so the section
/// reports its scroll in the pane's terms: a notice under the list takes rows from it, and a row
/// it hides shows a thumb. The import report scrolls with `j`, and its bar follows.
#[tokio::test]
async fn the_pane_draws_a_thumb_exactly_when_a_row_is_hidden() {
    let architect = architect(&demo_rows().await);
    let rows: Vec<Persona> = (0..6)
        .map(|n| Persona {
            name: format!("persona-{n}"),
            ..architect.clone()
        })
        .collect();
    let (bench, mut section) = bench_with(rows).await;
    // Six rows and the cursor row's one detail line in seven inner rows: all of it fits.
    assert!(
        !has_thumb(&framed_at(&bench, &section, 9)),
        "nothing is hidden"
    );

    start_import(&bench, &mut section);
    let _ = requests(&bench);
    assert!(
        has_thumb(&framed_at(&bench, &section, 9)),
        "the import notice hides the last row, and the bar says so"
    );

    bench.reply(
        &mut section,
        &StoreReply::PersonaImports(Box::new(PersonaImports {
            personas: Ok(demo_rows().await),
            report: mixed_report(),
        })),
    );
    assert!(section.captures_input(), "the report is open");
    assert!(
        has_thumb(&framed_at(&bench, &section, 6)),
        "a long report has a bar"
    );
    assert_eq!(
        section
            .scroll()
            .map(|span| (span.total, span.offset))
            .map(|(_, offset)| offset),
        Some(0)
    );
    bench.key(&mut section, "j");
    let _ = framed_at(&bench, &section, 6);
    assert_eq!(
        section
            .scroll()
            .map(|span| (span.total, span.offset))
            .map(|(_, offset)| offset),
        Some(1),
        "`j` scrolls the report, and the bar follows"
    );
    assert!(
        !has_thumb(&framed_at(&bench, &section, 30)),
        "the whole report fits"
    );
}

/// MOD-81: the section at 80 columns, through the shell.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = Harness::demo()
        .size(80, 24)
        .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            PersonasSection::new(),
        )])));
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("architect \u{b7} "), "{frame}");
    insta::assert_snapshot!("browse_80", frame);
}
