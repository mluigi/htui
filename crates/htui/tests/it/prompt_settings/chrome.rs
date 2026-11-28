//! The `chrome` topic of `prompt_settings`.

use super::*;

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-prompt): the section on the kit. The tree is a `kit::form` of read-only
// rows under group headings, the open editor is the row it edits with the registry's help under
// it, the notices are `kit::text` lines and the refusals `kit::empty` next steps; every hint and
// every sentence that names a key reads it from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editor's `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

/// The editor's hint names the field's own keys through the editor's stack (MD-A, C6): `Enter
/// save · Esc cancel` under the compiled keys, the rebound chords once `[field]` moves them.
#[tokio::test]
async fn the_editor_hint_names_the_field_keys_in_force() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    assert_eq!(
        bench.key_hint(&section),
        "Enter save \u{b7} Esc cancel \u{b7} empty clears"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert_eq!(hint, "Ctrl+t save \u{b7} Ctrl+o cancel \u{b7} empty clears");
}

/// A compare-and-set miss under an open editor names the key that retries as the editor's stack
/// binds it (MD-A, D-5): `Enter` under the compiled keys, the rebound chord otherwise.
#[tokio::test]
async fn a_stale_reply_names_the_retry_key_in_force() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(snapshot)),
    );

    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.iter().any(|line| line
            == "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+t retries against \
                the current row"),
        "{flagged:?}"
    );
}

/// MOD-115 M3 D3 (MOD-85): the focused row is the form's marker, a gutter in the tab's accent and
/// a band, never a whole row in `theme.selected`; an open editor bands its label alone, so the
/// field's cursor stays visible.
#[tokio::test]
async fn the_cursor_row_is_the_forms_marker() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    let frame = bench.render_section(&section, 100);
    let focused: Vec<&str> = body(&frame)
        .into_iter()
        .filter(|line| line.starts_with(GUTTER))
        .collect();
    assert_eq!(focused.len(), 1, "one marked row: {frame}");
    assert!(
        focused[0].starts_with(&format!(
            "{GUTTER}{GROUP_INDENT}{}",
            SettingKey::TokenBudget.key()
        )),
        "{frame}"
    );

    let buffer = drawn(&bench, &section, 100);
    let y = (0..buffer.area.height)
        .find(|y| buffer[(0, *y)].symbol() == GUTTER.to_string())
        .expect("the marked row");
    let accent = bench.ctx().accent();
    assert_eq!(buffer[(0, y)].fg, accent.fg.unwrap_or(Color::Reset));
    let selected = bench.ctx().theme.selected.bg;
    assert_ne!(
        Some(buffer[(0, y)].bg),
        selected,
        "the gutter is not banded"
    );
    assert!(
        (1..buffer.area.width).all(|x| Some(buffer[(x, y)].bg) == selected),
        "the band runs the rest of the row"
    );
}

/// MOD-85, while editing: the gutter keeps the tab's accent and only the label column is banded,
/// so the field's cursor is not lost in the band.
#[tokio::test]
async fn an_open_editor_bands_its_label_alone() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "4000");

    let buffer = drawn(&bench, &section, 100);
    let rows: Vec<u16> = (0..buffer.area.height)
        .filter(|y| buffer[(0, *y)].symbol() == GUTTER.to_string())
        .collect();
    let [y] = rows.as_slice() else {
        panic!("one marked row, got {rows:?}");
    };
    let text: String = (1..buffer.area.width)
        .map(|x| buffer[(x, *y)].symbol())
        .collect();
    let key = SettingKey::TokenBudget.key();
    assert!(ungrouped(&text).starts_with(key), "{text}");
    let accent = bench.ctx().accent();
    assert_eq!(buffer[(0, *y)].fg, accent.fg.unwrap_or(Color::Reset));
    let selected = bench.ctx().theme.selected.bg;
    let banded = |x: u16| Some(buffer[(x, *y)].bg) == selected;
    // The group's indent is the label's (RV2 L4): banded with it.
    let label = u16::try_from(GROUP_INDENT.len() + key.len()).expect("fits");
    assert!((1..=label).all(banded), "the label is banded: {text}");
    let value = u16::try_from(text.find("4000").expect("the typed value")).expect("fits") + 1;
    assert!(
        (value..value + 4).all(|x| !banded(x)),
        "the typed value is not: {text}"
    );
    assert!(!banded(buffer.area.width - 1));
}

/// MOD-83: the fraction key reads in percent with the fraction it is typed as beside it, its
/// unit column says `fraction`, and no row anywhere says `bp` (the help keeps the basis points the
/// store's refusals are phrased in).
#[tokio::test]
async fn the_reserve_reads_in_percent_and_is_typed_as_a_fraction() {
    let (bench, section, _) = bench_with(&demo()).await;
    let frame = bench.render_section(&section, 100);
    let row = row_of(&frame, SettingKey::PromptReserveFraction, 0);
    assert!(
        row.trim_end()
            .ends_with("unset | 10% (0.1) (default) fraction"),
        "{row}"
    );
    assert!(
        value_rows(&frame).iter().all(|row| !row.contains(" bp")),
        "{frame}"
    );
}

/// D13 under the kit: the clamp is an error under the row it concerns, so it stays on screen
/// whatever the cursor is on.
#[tokio::test]
async fn a_clamp_stays_under_its_row_whatever_has_focus() {
    let backend = demo();
    let _ = applied(
        &backend,
        set_app(SettingKey::ExcerptHeadLines, json!(50), None),
    )
    .await;
    let seeded = applied(
        &backend,
        set_app(SettingKey::ExcerptFileLineCap, json!(10), None),
    )
    .await;
    let (bench, section) = bench_from(&seeded).await;

    let frame = bench.render_section(&section, 100);
    let lines = body(&frame);
    let at = lines
        .iter()
        .position(|line| row_text(line).is_some_and(|row| row.starts_with("excerpt_head_lines")))
        .expect("the head row");
    assert!(
        lines[at + 1]
            .trim()
            .starts_with("clamped to excerpt_file_line_cap = 10"),
        "{frame}"
    );
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("clamped to excerpt_file_line_cap = 10")),
        "still something to act on"
    );
}

/// A write in flight reads in words on the hint row as well (MOD-83: no request name on screen).
#[tokio::test]
async fn a_write_in_flight_is_named_in_words_on_the_hint() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.key(&mut section, "esc");

    let hint = bench.key_hint(&section);
    assert_eq!(
        hint,
        "j/k \u{b7} e edit \u{b7} r reload \u{b7} saving the setting\u{2026}"
    );
}

/// Nothing read yet is an empty state with its next step (MOD-83), through the reload key.
#[tokio::test]
async fn nothing_read_yet_says_how_to_read() {
    let bench = SectionBench::new().await;
    let section = PromptSection::new();
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("settings not read yet"), "{frame}");
    assert!(frame.contains("r reads the settings again"), "{frame}");
}

/// MOD-115 M3 D-11, RV1 M2: the section reports its scroll against the rows the tree is drawn
/// into, and keeps the cursor and its help on screen in a short pane.
#[tokio::test]
async fn the_section_scrolls_its_cursor_and_help_into_view() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    // The three headings, and the scope row's one row (MOD-136 M1 S11).
    let rows = SettingKey::app_keys().count() + project_keys().count() + 4;
    let _ = drawn(&bench, &section, 100);
    let (total, offset) = section
        .scroll()
        .map(|span| (span.total, span.offset))
        .expect("a tree scrolls");
    assert_eq!(offset, 0);
    assert_eq!(
        total, rows,
        "the tree alone: the notice line under it is not padded in"
    );
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert!(tree.height > 0, "{tree:?}");

    move_to(&bench, &mut section, rows - 1);
    let area = Rect::new(0, 0, 100, 8);
    let mut terminal = Terminal::with_options(
        TestBackend::new(100, 8),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    let buffer = terminal.backend().buffer().clone();
    let text: Vec<String> = (0..8)
        .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    let at = text
        .iter()
        .position(|line| line.starts_with(GUTTER))
        .unwrap_or_else(|| panic!("the cursor is on screen: {text:#?}"));
    // The last row of the tree is the scope row's `coordinator` (MOD-136 M1 S11).
    assert!(
        text[at].contains(SettingKey::Coordinator.key()),
        "{text:#?}"
    );
    assert!(at + 1 < 7, "its help is on screen too: {text:#?}");
    let (_, offset) = section
        .scroll()
        .map(|span| (span.total, span.offset))
        .expect("a tree scrolls");
    assert!(offset > 0, "scrolled: {text:#?}");
}

/// MOD-81: the section at 80 columns, through the shell. The value rows fit the pane instead of
/// being cut at its right edge, so every row ends with its unit.
///
/// 32 rows rather than 24 since MOD-122's `log_retention_days` (M3 T7), MOD-133's project
/// `integrate` (M2 E7), MOD-166's `memory_suspect_retire_days` on both rungs (M1 D9), MOD-44's
/// project `collect_confirm_paths` (M3 P44) and MOD-136's `coordinator` on the project and on the
/// workspace's scope row (M1 S11): the case is about the width, and the whole demo tree has to be
/// on screen for the row count below to hold.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo())
        .size(80, 32)
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(AgentsSection::new()),
            Box::new(HierarchySection::new()),
            Box::new(KindsSection::new()),
            Box::new(PromptSection::new()),
        ])));
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();

    let units = [
        "lines", "bytes", "files", "ms", "tokens", "fraction", "hops", "on/off", "days",
    ];
    let rows: Vec<&str> = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .filter(|row| row.contains(" | "))
        .collect();
    // Every value row but `light_model` and the project's `coordinator`, which read `not set`
    // alone (MOD-164 D7, MOD-136 M1 S11), `integrate`, which reads `local (default)` alone
    // (MOD-133 M2 E7), and `collect_confirm_paths`, which reads `none` alone (MOD-44 M3 P44). The
    // scope row's `coordinator` is beyond `project_keys`, and reads `not set` too.
    assert_eq!(
        rows.len(),
        SettingKey::app_keys().count() + project_keys().count() - 4,
        "{frame}"
    );
    assert!(
        body(&frame).into_iter().filter_map(row_text).any(|row| {
            row.trim_end().ends_with("local (default)") && row.trim_start().starts_with("integrate")
        }),
        "the project default row fits too: {frame}"
    );
    assert!(
        body(&frame)
            .into_iter()
            .filter_map(row_text)
            .any(|row| row.trim_end().ends_with("not set") && row.starts_with("light_model")),
        "the light model row fits too: {frame}"
    );
    for row in rows {
        assert!(
            units.iter().any(|unit| row.trim_end().ends_with(unit)),
            "the row reaches its unit: {row}\n{frame}"
        );
    }
    insta::assert_snapshot!("demo_80", frame);

    // A key wider than the label column (a third of the width) is cut there, and named whole in
    // the help under it once it is focused.
    let key = SettingKey::ExcerptProviderDeadlineMs;
    assert!(!frame.contains(key.key()), "cut at 80 columns: {frame}");
    for _ in 0..app_row(key) {
        harness.key("j");
    }
    let frame = harness.render();
    assert!(
        from_focus(&frame)[1].trim_start().starts_with(key.key()),
        "{frame}"
    );
}

/// MOD-115 M3 RV2 L4: each group's rows sit two cells in from its heading, so the two
/// `token_budget` rows read as the app's and the project's rather than one list's.
#[tokio::test]
async fn the_rows_are_indented_under_their_group() {
    let (bench, section, _) = bench_with(&demo()).await;
    let frame = bench.render_section(&section, 100);
    let lines: Vec<&str> = frame.lines().map(after_gutter).collect();
    let at = |prefix: &str| {
        lines
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("a line at `{prefix}`: {frame}"))
    };
    // The first `App` key in byte order is MOD-141's `compete_fan_out`.
    assert!(
        lines[at("app") + 1].starts_with("  compete_fan_out"),
        "{frame}"
    );
    assert!(lines[at("project ") + 1].starts_with("  "), "{frame}");
    let budgets: Vec<&&str> = lines
        .iter()
        .filter(|line| line.trim_start().starts_with("token_budget"))
        .collect();
    assert_eq!(budgets.len(), 2, "{frame}");
    assert!(
        budgets
            .iter()
            .all(|line| line.starts_with("  token_budget")),
        "{frame}"
    );
}

/// `line` past its first cell, the form's gutter.
fn after_gutter(line: &str) -> &str {
    line.char_indices().nth(1).map_or("", |(at, _)| &line[at..])
}
