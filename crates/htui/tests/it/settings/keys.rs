//! The `keys` topic of `settings`.

use super::*;

/// D14 pin (ANA-26 §6.6): `Down`/`Up` move the agents table as `j`/`k` do.
#[tokio::test]
async fn down_and_up_move_the_agents_list() {
    let bench = SectionBench::new().await;
    let mut section = section_over(
        &bench,
        vec![registry_row("declared", true), registry_row("second", true)],
    );
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    assert!(
        accented_lines(&section, &bench.ctx())[0].starts_with("second"),
        "`Down` moves to the second row"
    );
    assert_eq!(bench.key(&mut section, "up"), Handled::Consumed);
    assert!(
        accented_lines(&section, &bench.ctx())[0].starts_with("declared"),
        "`Up` moves back"
    );
}

/// The login chooser takes `Down`/`Up` too (L-A Q4).
#[tokio::test]
async fn down_and_up_move_the_login_chooser() {
    let bench = SectionBench::new().await;
    let mut section = chooser_over(&bench, true, 0);

    assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    assert!(
        accented_lines(&section, &bench.ctx())
            .iter()
            .any(|line| line.starts_with("Two")),
        "`Down` moves down the list"
    );
    assert_eq!(bench.key(&mut section, "up"), Handled::Consumed);
    assert!(
        accented_lines(&section, &bench.ctx())
            .iter()
            .any(|line| line.starts_with("One")),
        "`Up` moves back"
    );
    assert!(bench.drained().is_empty(), "moving sends nothing");
}

/// D14 pin (defect 1, L-A's case): the install question compares whole chords, so `ctrl-y`
/// installs nothing and `ctrl-n` declines nothing; both reach the shell.
#[tokio::test]
async fn ctrl_y_and_ctrl_n_at_the_install_question_do_nothing() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    let _ = bench.drained();

    for chord in ["ctrl-y", "ctrl-n"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
        assert!(bench.drained().is_empty(), "`{chord}` asks nothing");
        let rendered = render_section(&section, &bench.ctx());
        assert!(
            rendered.contains("install Demo 1.2.3"),
            "`{chord}` leaves the plan up: {rendered}"
        );
    }
    // `Down`/`Up` are swallowed with `j`/`k`: the cursor decides what is being consented to.
    for chord in ["down", "up"] {
        assert_eq!(
            bench.key(&mut section, chord),
            Handled::Consumed,
            "`{chord}`"
        );
    }
}

/// D14 pin (defect 1, L-A's case): `ctrl-r` in agents browse probes nothing, and `ctrl-a`,
/// `ctrl-n`, `ctrl-x` do nothing either.
#[tokio::test]
async fn ctrl_letters_in_agents_browse_do_nothing() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    let _ = bench.drained();

    for chord in ["ctrl-r", "ctrl-a", "ctrl-n", "ctrl-e", "ctrl-t", "ctrl-x"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
        assert!(bench.drained().is_empty(), "`{chord}` asks nothing");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
    }
    let rendered = render_section(&section, &bench.ctx());
    assert!(!rendered.contains("probing"), "{rendered}");
}

/// D14 pin: `F1` from the agents create form opens the `?` box (the modal global layer admits
/// function keys), and the form is still open when it closes. The status line is the modal one.
#[tokio::test]
async fn f1_from_the_agents_form_opens_help_and_keeps_the_form() {
    let mut harness =
        Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            AgentsSection::new(),
        )])));
    harness.settle().await;
    harness.key("n");
    let frame = harness.render();
    assert!(
        frame.contains("Tab next field"),
        "the form is open: {frame}"
    );
    assert!(
        harness
            .app()
            .keys_line()
            .starts_with("Ctrl+c quit \u{b7} F1 help"),
        "the keys line is the capturing one"
    );

    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens help from the form");
    harness.key("f1");
    assert!(!harness.app().help_visible, "and closes it");
    let frame = harness.render();
    assert!(
        frame.contains("Tab next field"),
        "the form stayed open: {frame}"
    );
}

/// MOD-115 M3 MD-A, end to end through the shell: a chord bound to a `[field]` row is only that
/// row's in the Agents form. With `field.line_down` moved to `ctrl-n`, the shell hands the
/// focused field the canonical `Down`, which a one-line field passes on; the form resolves its
/// navigation from the chord the user pressed (`Ctx::pressed`), so `ctrl-n` never moves the focus
/// the way `Down`'s `form.next_field` does, and `Down` itself still does.
#[tokio::test]
async fn a_rebound_field_chord_never_moves_the_agents_form_focus() {
    let keys = htui::keys::load_str("version = 2\n[field]\nline_down = [\"ctrl-n\"]\n")
        .expect("the key file loads");
    let mut harness =
        Harness::demo()
            .with_keys(keys)
            .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
                AgentsSection::new(),
            )])));
    harness.settle().await;
    harness.key("n");
    harness.settle().await;
    let open = harness.render();
    assert!(open.contains("Tab next field"), "the form is open: {open}");

    harness.key("ctrl-n");
    harness.settle().await;
    assert_eq!(
        harness.render(),
        open,
        "`ctrl-n` is `field.line_down`'s alone: the focus stayed on the first field"
    );

    harness.key("down");
    harness.settle().await;
    let moved = harness.render();
    assert_ne!(moved, open, "`Down` is still `form.next_field`: {moved}");
    assert!(
        moved.contains("Tab next field"),
        "and the form is still open: {moved}"
    );
}

/// MOD-67 M6 D4: a rebound probe key is the one the Agents notes name, the idle note and the
/// switched-on notice alike.
#[tokio::test]
async fn a_rebound_settings_key_is_the_one_the_sentence_names() {
    let keys = htui::keys::load_str("version = 1\n[settings.agents]\nprobe = \"P\"\n")
        .expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let row = registry_row("declared", true);
    let mut section = section_over(&bench, vec![row.clone()]);
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        note_line(&rendered),
        "quota latches per chat, P cannot refresh it",
        "{rendered}"
    );

    let _ = bench.drained();
    bench.reply(
        &mut section,
        &written(
            vec![row.clone()],
            AgentWrite::Switched {
                id: row.agent.id,
                name: "declared".to_owned(),
                enabled: true,
            },
        ),
    );
    assert_eq!(
        note_line(&render_section(&section, &bench.ctx())),
        "`declared` switched on; not probed yet \u{b7} P probes"
    );
}
