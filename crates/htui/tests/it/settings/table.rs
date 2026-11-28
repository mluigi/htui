//! The `table` topic of `settings`.

use super::*;

// -------------------------------------------------------------------------------------------
// MOD-115 M3 L-agents: the section on the kit (labels, widths, the keys in force)
// -------------------------------------------------------------------------------------------

/// MOD-83 (MOD-115 M3 D3): the table's enum cells are display labels, never wire values:
/// `ACP`/`CLI` for the transport, `per token` for the billing, `● on`/`○ off` for the switch.
#[tokio::test]
async fn the_table_shows_display_labels_not_wire_values() {
    let bench = SectionBench::new().await;
    let ready = || Some(json!({ "status": "ready", "source": "probe" }));
    let mut metered = probed_row("metered", true, Some("0.48.0"), ready());
    metered.agent.billing = Billing::PerToken;
    let mut piped = probed_row("piped", true, Some("0.48.0"), ready());
    piped.agent.transport = Transport::Cli;
    piped.agent.enabled = false;
    let section = section_over(&bench, vec![metered, piped]);
    let rendered = render_section(&section, &bench.ctx());

    let metered = row_line(&rendered, "metered");
    assert!(metered.contains(" ACP "), "{metered}");
    assert!(metered.contains(" per token "), "{metered}");
    assert!(metered.contains(" \u{25cf} on "), "{metered}");
    let piped = row_line(&rendered, "piped");
    assert!(piped.contains(" CLI "), "{piped}");
    assert!(piped.contains(" subscription "), "{piped}");
    assert!(piped.contains(" \u{25cb} off "), "{piped}");
    for raw in [" acp ", " cli ", "per_token", " yes ", " no "] {
        assert!(
            !rendered.contains(raw),
            "`{raw}` is a wire value: {rendered}"
        );
    }
}

/// MOD-81: below the 98 cells a bordered 100-column frame gives the section, the table drops
/// `models`, then `billing`, then `transport` until `name` has its 10 cells (`claude-cli` whole);
/// `default` (the model id `docs/ANA-4.md` §4.4 selects by), `quota` and `on this box` stay.
#[tokio::test]
async fn at_80_columns_the_table_drops_models_and_billing_and_keeps_the_name() {
    let mut harness = settings_over(MemStore::demo()).await.size(80, 24);
    let frame = harness.render();

    assert!(frame.contains("claude-cli "), "the name is whole: {frame}");
    assert!(
        frame.contains(SEEDED_MODEL),
        "and so is the model id: {frame}"
    );
    let header = frame
        .lines()
        .find(|line| line.contains("on this box"))
        .unwrap_or_else(|| panic!("the header is drawn: {frame}"));
    for kept in [
        "name",
        "transport",
        "default",
        "enabled",
        "quota",
        "on this box",
    ] {
        assert!(header.contains(kept), "`{kept}` is kept: {header}");
    }
    for dropped in ["models", "billing"] {
        assert!(!header.contains(dropped), "`{dropped}` gives way: {header}");
    }
    assert!(!frame.contains("subscription"), "{frame}");
    insta::assert_snapshot!("agents_80", frame);
}

/// MOD-115 M3 repair 2, finding 4: the registry switch's column is headed `enabled`, the word the
/// create and edit forms use (`enabled (y/n)`), never `active`, which a row switched off on this
/// box contradicts in its next cell. At the bordered 98 the header has no cell to spare: it starts
/// in the blank gap before its 6-cell column (the `default` header leaves that gap empty), so
/// `name` keeps 10 and the cells after it stay where they were.
#[tokio::test]
async fn the_registry_switch_is_headed_enabled_as_the_form_names_it() {
    let bench = SectionBench::new().await;
    let mut row = registry_row("vetoed", true);
    row.user_off = true;
    let mut section = section_over(&bench, vec![row]);
    let rendered = render_section_at(&section, &bench.ctx(), SECTION_BORDERED);
    let bordered = SECTION_BORDERED as usize;
    let header = content(
        rendered
            .lines()
            .next()
            .expect("the table draws a header row"),
    );
    let column = default_at(bordered) + DEFAULT_WIDTH + 1;
    assert_eq!(
        header.chars().skip(column - 1).take(8).collect::<String>(),
        "enabled ",
        "the header starts in the gap before its column: {header}"
    );
    assert!(!header.contains("active"), "{header}");
    assert_eq!(
        cell_at(&rendered, "vetoed", bordered, column, 6),
        "\u{25cf} on",
        "and the cell sits in the column: {rendered}"
    );
    assert_eq!(
        cell_at(&rendered, "vetoed", bordered, 0, name_width(bordered)),
        "vetoed",
        "{rendered}"
    );
    assert!(rendered.contains("switched off"), "{rendered}");

    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    let form = render_section(&section, &bench.ctx());
    assert!(
        form.contains("enabled (y/n)"),
        "the form names the same switch: {form}"
    );
}

/// MOD-115 M3 repair 2, finding 5 (D-18): a manual row whose probe found no login keeps its `*`.
/// `⚠ needs login*` is 14 cells against the 13-cell `on this box`: wherever `name` has a cell past
/// its 10 the column takes it and draws the cell whole; at the bordered 98, where it has none, the
/// cell is the icon and the `*` (`⚠*`, RV2 L5) and the idle note says the word, so the note's
/// `* manual path` still names a mark the table draws.
#[tokio::test]
async fn a_manual_row_that_needs_login_keeps_its_star() {
    let bench = SectionBench::new().await;
    let manual = paths_row_with(
        "m-auth",
        &["alpha_tool"],
        &[("alpha_tool", tool_path("htui-mod66-alpha").as_str())],
        ProbeSource::Manual,
        ProbeStatus::Unauthenticated,
    );
    let section = section_over(&bench, vec![manual]);

    let wide = render_section_at(&section, &bench.ctx(), 120);
    assert!(
        row_line(&wide, "m-auth")
            .trim_end()
            .ends_with("\u{26a0} needs login*"),
        "a spare cell draws it whole: {wide}"
    );
    assert!(wide.contains("* manual path"), "{wide}");

    let bordered = render_section_at(&section, &bench.ctx(), SECTION_BORDERED);
    let line = row_line(&bordered, "m-auth").trim_end();
    // RV2 L5 (the maintainer's answer): no spare cell, the icon alone and its `*`, never a cut
    // word; the word is the note's.
    assert!(
        line.ends_with(" \u{26a0}*"),
        "no spare cell: the icon and the `*`: {bordered}"
    );
    assert!(
        !bordered.contains("needs log\u{2026}"),
        "no word is cut: {bordered}"
    );
    assert!(
        bordered.contains("* manual path \u{b7} \u{26a0} needs login"),
        "the note names the icon: {bordered}"
    );
    assert!(
        !wide.contains("manual path \u{b7} \u{26a0}"),
        "a cell drawn whole needs no word in the note: {wide}"
    );
    let at = SECTION_BORDERED as usize;
    assert_eq!(
        cell_at(&bordered, "m-auth", at, 0, name_width(at)),
        "m-auth",
        "and `name` keeps its column: {bordered}"
    );
    assert!(bordered.contains("* manual path"), "{bordered}");
}

/// RV4 (the maintainer's answer, "just use the icon"): a manual verdict that does not fit beside
/// its `*` is its icon alone (`⚠*`) in every state and at every width, never a cut word. The word
/// stays where it already is: the idle note, while it has room.
#[tokio::test]
async fn a_manual_verdict_is_its_icon_alone_whatever_the_note_holds() {
    let bench = SectionBench::new().await;
    let manual = paths_row_with(
        "m-auth",
        &["alpha_tool"],
        &[("alpha_tool", tool_path("htui-mod66-alpha").as_str())],
        ProbeSource::Manual,
        ProbeStatus::Unauthenticated,
    );
    let mut section = section_over(&bench, vec![manual]);

    // At 60 cells the idle note is cut before the word: the cell is still the icon.
    let narrow = render_section_at(&section, &bench.ctx(), 60);
    // `name` is cut to `m…` here, so the row is found by the cursor's gutter.
    let line = narrow
        .lines()
        .find(|line| line.starts_with('\u{258c}'))
        .unwrap_or_else(|| panic!("the cursor's row is drawn: {narrow}"))
        .trim_end();
    assert!(
        line.ends_with(" \u{26a0}*"),
        "at 60 columns: the icon and the `*`: {narrow}"
    );
    assert!(
        !narrow.contains("needs log\u{2026}"),
        "no word is cut: {narrow}"
    );
    assert!(narrow.contains("* manual path"), "{narrow}");

    // A notice holds the note line: the cell is still the icon.
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "edit_agent",
            message: "the store refused".to_owned(),
        },
    );
    let bordered = render_section_at(&section, &bench.ctx(), SECTION_BORDERED);
    assert!(bordered.contains("the store refused"), "{bordered}");
    let line = row_line(&bordered, "m-auth").trim_end();
    assert!(
        line.ends_with(" \u{26a0}*"),
        "a notice up: the icon and the `*`: {bordered}"
    );
    assert!(
        !bordered.contains("needs log\u{2026}"),
        "no word is cut: {bordered}"
    );
}

/// MOD-81: at the harness's 100 columns every column is drawn and `name` has its 10 cells,
/// though `kit::list`'s gutter costs one.
#[tokio::test]
async fn at_100_columns_every_column_is_drawn_and_the_name_keeps_ten_cells() {
    let mut harness = settings_over(MemStore::demo()).await;
    let frame = harness.render();
    let header = frame
        .lines()
        .find(|line| line.contains("on this box"))
        .unwrap_or_else(|| panic!("the header is drawn: {frame}"));
    for column in HEADERS {
        assert!(header.contains(column), "`{column}`: {header}");
    }
    assert!(frame.contains("claude-cli "), "{frame}");
}

/// MOD-115 M3 MD-A (C6): the open form's and the paste field's hints name the `[field]` keys in
/// force, through the form's and the field's own stacks.
#[tokio::test]
async fn the_form_and_paste_hints_name_the_field_keys_in_force() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert_eq!(
        bench.key_hint(&section),
        "Tab next field \u{b7} Enter saves \u{b7} Esc cancels"
    );
    assert_eq!(bench.key_hint(&pasting_over(&bench)), HINT_PASTING);

    let keys = htui::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\ncancel = \"f7\"\n")
        .expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert_eq!(
        bench.key_hint(&section),
        "Tab next field \u{b7} Ctrl+t saves \u{b7} F7 cancels"
    );
    assert_eq!(
        bench.key_hint(&pasting_over(&bench)),
        "Ctrl+t sends \u{b7} F7 cancels"
    );
}

/// MOD-115 M3 MD-A (D-5): a spent token under the open edit form names the key that retries,
/// through the form's stack: `Enter` under the compiled keys, the rebound chord otherwise, and
/// the clash sentence the same.
#[tokio::test]
async fn a_spent_token_names_the_retry_key_in_force() {
    let keys = htui::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
        .expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m9");
    let _ = bench.drained();

    let mut moved = row.clone();
    moved.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    bench.reply(
        &mut section,
        &written(vec![moved], AgentWrite::Stale { id: agent_id }),
    );
    assert_eq!(
        note_line(&render_section(&section, &bench.ctx())),
        CHANGED_ELSEWHERE.replace("Enter", "Ctrl+t")
    );

    let mut clashed = row;
    clashed.agent.updated_at = htui_core::fixtures::demo_at(3, 0);
    clashed.agent.models = vec!["m7".to_owned()];
    bench.reply(
        &mut section,
        &written(vec![clashed], AgentWrite::Stale { id: agent_id }),
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(
        note.starts_with("changed elsewhere \u{2014} reloaded; Ctrl+t retries \u{b7} also changed elsewhere: models"),
        "{note}"
    );
}

/// MOD-115 M3 D4: the empty states say what is missing and the next step, through the keys in
/// force where the step is a key.
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let section = section_over(&bench, Vec::new());
    let rendered = render_section(&section, &bench.ctx());
    assert!(rendered.contains("no agents registered"), "{rendered}");
    assert!(rendered.contains("n adds one"), "{rendered}");

    let mut section = AgentsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "agents",
            message: "the store is unreachable".to_owned(),
        },
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("agent registry needs Postgres"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Settings \u{203a} Connection stores a DSN"),
        "{rendered}"
    );
}

/// MOD-85 (MOD-115 M3): the cursor row carries `kit::list`'s gutter in the Settings accent and
/// the selection band; the other rows neither.
#[tokio::test]
async fn the_cursor_row_carries_the_gutter_and_the_band() {
    let bench = SectionBench::new().await;
    let section = section_over(
        &bench,
        vec![registry_row("alpha", false), registry_row("beta", false)],
    );
    let ctx = bench.ctx();
    let buffer = draw_section(&section, &ctx);
    let accent = ctx.accent().fg.expect("the Settings accent has a colour");
    let alpha = (0..buffer.area.height)
        .find(|y| buffer[(1, *y)].symbol() == "a" && buffer[(2, *y)].symbol() == "l")
        .expect("the alpha row is drawn");
    assert_eq!(buffer[(0, alpha)].symbol(), "\u{258c}");
    assert_eq!(buffer[(0, alpha)].fg, accent);
    assert_eq!(
        buffer[(1, alpha)].bg,
        Theme::default().selected.bg.expect("a band colour")
    );
    assert_eq!(
        buffer[(0, alpha + 1)].symbol(),
        " ",
        "beta has no gutter mark"
    );
    assert_ne!(
        buffer[(1, alpha + 1)].bg,
        buffer[(1, alpha)].bg,
        "nor the band"
    );
}

/// MOD-83: the chooser counts what it hides in words, not `(s)`.
#[tokio::test]
async fn the_chooser_counts_hidden_methods_in_words() {
    let bench = SectionBench::new().await;
    let one = chooser_over(&bench, false, 1);
    let rendered = render_section(&one, &bench.ctx());
    assert!(
        rendered.contains("1 method needs a terminal htui does not provide"),
        "{rendered}"
    );
    assert!(!rendered.contains("(s)"), "{rendered}");
}

/// MOD-115 M3 D-11: a table longer than the section reports its scroll for the Settings pane's
/// scrollbar, in the section's rows, and keeps the cursor in view; one that fits reports none.
#[tokio::test]
async fn a_long_table_reports_its_scroll_and_keeps_the_cursor_in_view() {
    let bench = SectionBench::new().await;
    let rows: Vec<AgentSummary> = (0..40)
        .map(|index| registry_row(&format!("agent-{index:02}"), false))
        .collect();
    let mut section = section_over(&bench, rows);
    let _ = render_section(&section, &bench.ctx());
    let Some((total, offset)) = section.scroll().map(|span| (span.total, span.offset)) else {
        panic!("40 rows do not fit 30");
    };
    assert_eq!(offset, 0, "the cursor starts on the first row");
    // RV2: the table's own rows, beside the 28 between the header and the note (RV1 M2's span),
    // with no padding for the rows under them.
    assert_eq!(total, 40, "the table's rows");
    let body = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the rows the table scrolls");
    assert_eq!((body.y, body.height), (1, 28), "under the header: {body:?}");

    pressed(&bench, &mut section, "j", 39);
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        accented_lines(&section, &bench.ctx())
            .iter()
            .any(|line| line.starts_with("agent-39")),
        "the cursor's row is drawn: {rendered}"
    );
    assert_eq!(
        section
            .scroll()
            .map(|span| (span.total, span.offset))
            .map(|(_, offset)| offset),
        Some(12)
    );

    let short = section_over(&bench, vec![registry_row("alpha", false)]);
    let _ = render_section(&short, &bench.ctx());
    assert_eq!(short.scroll().map(|span| (span.total, span.offset)), None);
}
