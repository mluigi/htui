//! The `agent_form` topic of `settings`.

use super::*;

/// `settings/mod.rs`'s `DELETED_ELSEWHERE`, for the same reason.
const DELETED_ELSEWHERE: &str = "deleted elsewhere \u{2014} the editor was closed";

/// Review M-1: a `Stale` whose re-read changed fields the user had changed too names them.
const CHANGED_ON_BOTH_SIDES: &str = "changed elsewhere \u{2014} reloaded; Enter retries \u{b7} also changed elsewhere: command, models";

/// A valid create form, in `FIELD_LABELS` order: name, transport, command, args, models, default
/// model, billing, enabled, mods.
const VALID_CREATE: [&str; 9] = [
    "gamma",
    "acp",
    "/opt/demo/bin/agent",
    "--flag 'a b'",
    "m1, m2",
    "m2",
    "subscription",
    "y",
    "n",
];

/// Fills an open form from its focused field onwards: each value replaces the field's text, and
/// `Tab` moves on after every value but the last, so focus ends on the last field filled.
fn filled(bench: &SectionBench, section: &mut AgentsSection, values: &[&str]) {
    for (index, value) in values.iter().enumerate() {
        pressed(bench, section, "backspace", 64);
        typed(bench, section, value);
        if index + 1 < values.len() {
            bench.key(section, "tab");
        }
    }
}

/// Whether the field labelled `label` holds the focus: its label is the accented one.
fn focused_on(section: &AgentsSection, bench: &SectionBench, label: &str) -> bool {
    let prefix = format!("{label:<width$}  ", width = LABEL_WIDTH);
    accented_lines(section, &bench.ctx())
        .iter()
        // A field holding only spaces draws its label alone, the line trimmed after it.
        .any(|line| line.starts_with(&prefix) || line == label)
}

/// `n` opens the create form, and from then on the section takes every printable key (F-11):
/// `l` and `h` are letters, not section cycling, and so is `q`. A `CONTROL` chord still passes, so
/// `ctrl-c` quits.
#[tokio::test]
async fn n_opens_the_create_form_and_captures_input() {
    let bench = SectionBench::new().await;
    let mut section = section_over(
        &bench,
        vec![registry_row("alpha", false), registry_row("beta", false)],
    );
    let _ = bench.drained();
    assert!(!section.captures_input(), "browsing captures nothing");

    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert!(
        section.captures_input(),
        "an open form takes every printable key"
    );
    for chord in ["l", "h", "q"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Consumed, "{chord}");
    }
    assert_eq!(
        bench.key(&mut section, "ctrl-c"),
        Handled::Pass,
        "a CONTROL chord passes, so the shell still quits"
    );

    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "name").as_deref(),
        Some("lhq"),
        "{rendered}"
    );
    assert_eq!(field_of(&rendered, "transport").as_deref(), Some("acp"));
    assert_eq!(
        field_of(&rendered, "billing").as_deref(),
        Some("subscription")
    );
    assert_eq!(field_of(&rendered, "enabled (y/n)").as_deref(), Some("y"));
    assert_eq!(
        field_of(&rendered, "mods (y/n)").as_deref(),
        Some("n"),
        "a new row is isolated by default (MOD-91 D6)"
    );
    assert!(
        rendered.contains("new agent \u{b7} settings from alpha"),
        "the header names the highlighted row the settings come from (OQ-5): {rendered}"
    );
    assert!(
        requests_of(&bench).is_empty(),
        "opening a form asks for nothing"
    );
}

/// F-11 through the whole tab: with the form open, `SettingsTab` hands `l` and `h` to the section
/// instead of cycling, and `q` does not quit. Closing the form gives the tab its keys back.
#[tokio::test]
async fn the_settings_tab_gives_an_open_form_every_letter() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(ProbeSection),
    ])));
    harness.settle().await;

    harness.key("n");
    harness.key("l");
    harness.key("h");
    harness.key("q");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("box profile arrives with MOD-7"),
        "`l` did not cycle to the next section: {frame}"
    );
    assert!(
        frame.contains("lhq"),
        "the letters landed in the form: {frame}"
    );
    assert!(!harness.app().should_quit, "`q` is a letter in the form");

    harness.key("esc");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("box profile arrives with MOD-7"),
        "with the form closed `l` cycles again: {frame}"
    );
}

/// `Enter` sends exactly one `CreateAgent`, with the parsed draft and the highlighted row as the
/// settings source; a second `Enter` before the reply is refused (F-20).
#[tokio::test]
async fn enter_on_the_create_form_sends_create_agent_with_the_parsed_draft_and_the_source_row() {
    let bench = SectionBench::new().await;
    let beta = registry_row("beta", false);
    let beta_id = beta.agent.id;
    let mut section = section_over(&bench, vec![registry_row("alpha", false), beta]);
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    filled(&bench, &mut section, &VALID_CREATE);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "enter"), Handled::Consumed);
    let requests = requests_of(&bench);
    assert_eq!(requests.len(), 1, "{requests:?}");
    match &requests[0] {
        StoreRequest::CreateAgent {
            name,
            draft,
            settings_from,
        } => {
            assert_eq!(name, "gamma");
            assert_eq!(
                *draft,
                AgentDraft {
                    transport: Transport::Acp,
                    command: "/opt/demo/bin/agent".to_owned(),
                    args: vec!["--flag".to_owned(), "a b".to_owned()],
                    models: vec!["m1".to_owned(), "m2".to_owned()],
                    default_model: Some("m2".to_owned()),
                    billing: Billing::Subscription,
                    enabled: true,
                    user_extensions: false,
                }
            );
            assert_eq!(*settings_from, Some(beta_id), "the highlighted row");
        }
        other => panic!("expected CreateAgent, got {other:?}"),
    }

    assert_eq!(bench.key(&mut section, "enter"), Handled::Consumed);
    let emitted = bench.drained();
    assert!(
        !asked_anything(&emitted),
        "one write at a time: {emitted:?}"
    );
    assert_eq!(
        errors_of(&emitted),
        vec!["still adding the agent \u{2014} wait for the store's answer".to_owned()]
    );
}

/// Every draft rule refuses locally, by field, before a request is spent: the note line starts
/// with the field and the focus moves to it.
#[tokio::test]
async fn a_bad_field_is_refused_locally_by_name_and_sends_nothing() {
    let bench = SectionBench::new().await;
    for (index, bad, field) in [
        (0, "Bad Name", "name"),
        (0, "alpha", "name"),
        (1, "ssh", "transport"),
        (2, "  ", "command"),
        (3, "'open", "args"),
        (4, "m1, m1", "models"),
        (5, "m9", "default model"),
        (6, "free", "billing"),
        (7, "maybe", "enabled (y/n)"),
        (8, "maybe", "mods (y/n)"),
    ] {
        let mut section = section_over(&bench, vec![registry_row("alpha", false)]);
        bench.key(&mut section, "n");
        let mut values = VALID_CREATE;
        values[index] = bad;
        filled(&bench, &mut section, &values);
        let _ = bench.drained();

        assert_eq!(bench.key(&mut section, "enter"), Handled::Consumed);
        let emitted = bench.drained();
        assert!(
            !asked_anything(&emitted),
            "`{bad}` sends nothing: {emitted:?}"
        );
        let rendered = render_section(&section, &bench.ctx());
        let note = note_line(&rendered);
        assert!(
            note.starts_with(&format!("`{field}`: ")),
            "`{bad}` is refused by `{field}`: `{note}`"
        );
        assert!(
            section.captures_input(),
            "the form stays open over its text"
        );
        assert!(
            focused_on(&section, &bench, field),
            "the focus moves to `{field}`:\n{rendered}"
        );
    }
}

/// `e` prefills the highlighted row: no `name` field, `args` as shell words, `env` nowhere on
/// screen. `Enter` after one edit sends the row's own token.
#[tokio::test]
async fn e_prefills_the_highlighted_row_without_a_name_field_and_sends_its_token() {
    let bench = SectionBench::new().await;
    let mut row = editable_row("alpha");
    row.agent.launch["env"] = json!({ "TOKEN": "s3cret-value" });
    let (agent_id, expected) = (row.agent.id, row.agent.updated_at);
    let mut section = section_over(&bench, vec![row]);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input());
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "name"),
        None,
        "a name is never edited (D233)"
    );
    for (label, text) in [
        ("transport", "acp"),
        ("command", "${demo_server}"),
        ("args", "--flag 'a b'"),
        ("models", "m1, m2"),
        ("default model", "m1"),
        ("billing", "subscription"),
        ("enabled (y/n)", "y"),
        ("mods (y/n)", "n"),
    ] {
        assert_eq!(
            field_of(&rendered, label).as_deref(),
            Some(text),
            "`{label}`:\n{rendered}"
        );
    }
    assert!(rendered.contains("edit alpha"), "{rendered}");
    assert!(
        !rendered.contains("s3cret-value") && !rendered.contains("TOKEN"),
        "`env` is never shown (D235):\n{rendered}"
    );

    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m3");
    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    assert_eq!(requests.len(), 1, "{requests:?}");
    match &requests[0] {
        StoreRequest::EditAgent {
            agent_id: asked,
            expected: token,
            draft,
        } => {
            assert_eq!(*asked, agent_id);
            assert_eq!(*token, expected, "the token the registry read answered");
            assert_eq!(draft.models, ["m1", "m2", "m3"]);
            assert_eq!(draft.args, ["--flag", "a b"], "the prefill round-trips");
        }
        other => panic!("expected EditAgent, got {other:?}"),
    }
}

/// MOD-91 D6: `e` prefills `mods (y/n)` from `settings.user_extensions`, and changing it alone
/// sends an `EditAgent` with that change and nothing a probe checked, so no re-probe is announced.
#[tokio::test]
async fn e_prefills_user_extensions_from_settings_and_sends_that_change() {
    let bench = SectionBench::new().await;
    let mut row = editable_row("alpha");
    row.agent.settings = json!({ "acp": { "protocol_version": 1 }, "user_extensions": true });
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    let _ = bench.drained();

    bench.key(&mut section, "e");
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "mods (y/n)").as_deref(),
        Some("y"),
        "{rendered}"
    );

    // The edit form's fields are `FIELD_LABELS[1..]`: `mods (y/n)` is the eighth, seven tabs on.
    pressed(&bench, &mut section, "tab", 7);
    assert!(focused_on(&section, &bench, "mods (y/n)"));
    pressed(&bench, &mut section, "backspace", 4);
    typed(&bench, &mut section, "n");
    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    assert_eq!(requests.len(), 1, "{requests:?}");
    match &requests[0] {
        StoreRequest::EditAgent {
            agent_id: asked,
            draft,
            ..
        } => {
            assert_eq!(*asked, agent_id);
            assert!(!draft.user_extensions, "`n` sends false");
            assert_eq!(
                *draft,
                AgentDraft {
                    user_extensions: false,
                    ..agent_settings::draft_of(&row.agent)
                },
                "nothing else changed"
            );
        }
        other => panic!("expected EditAgent, got {other:?}"),
    }

    let _ = bench.drained();
    bench.reply(
        &mut section,
        &written(
            vec![row],
            AgentWrite::Edited {
                id: agent_id,
                name: "alpha".to_owned(),
            },
        ),
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(note.contains("saved `alpha`"), "{note}");
    assert!(
        !note.contains("r probes now"),
        "the opt-in is not something a probe checked: {note}"
    );
}

/// Review L-4: `e` over a row whose stored model name holds a comma opens nothing and says why:
/// the form's comma-separated `models` would split the name on save.
#[tokio::test]
async fn e_refuses_a_row_whose_model_name_holds_a_comma() {
    let bench = SectionBench::new().await;
    let mut row = editable_row("alpha");
    row.agent.models = vec!["m1".to_owned(), "vendor,model".to_owned()];
    let mut section = section_over(&bench, vec![row]);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    let emitted = bench.drained();
    assert_eq!(
        errors_of(&emitted),
        vec!["`models`: a stored model name contains a comma; edit it with SQL".to_owned()]
    );
    assert!(!asked_anything(&emitted), "{emitted:?}");
    assert!(!section.captures_input(), "no form opened");
}

/// Plan D239's "unchanged closes": `e` then `Enter` writes nothing.
#[tokio::test]
async fn an_unchanged_edit_closes_without_a_write() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![editable_row("alpha")]);
    bench.key(&mut section, "e");
    let _ = bench.drained();

    bench.key(&mut section, "enter");
    assert!(requests_of(&bench).is_empty(), "nothing to write");
    assert!(!section.captures_input(), "the form closed");
    assert_eq!(
        note_line(&render_section(&section, &bench.ctx())),
        UNCHANGED
    );
}

/// `Edited` closes the form; the notice adds the re-probe clause only when `transport`, `command`
/// or `args` changed (D246).
#[tokio::test]
async fn agent_written_edited_closes_the_form_and_says_re_probe_when_launch_changed() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);

    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 2);
    typed(&bench, &mut section, " --more");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &written(
            vec![row.clone()],
            AgentWrite::Edited {
                id: agent_id,
                name: "alpha".to_owned(),
            },
        ),
    );
    assert!(!section.captures_input(), "`Edited` closes the form");
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(note.contains("saved `alpha`"), "{note}");
    assert!(
        note.contains("r probes now"),
        "an args edit re-probes: {note}"
    );

    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", mz");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &written(
            vec![row],
            AgentWrite::Edited {
                id: agent_id,
                name: "alpha".to_owned(),
            },
        ),
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(note.contains("saved `alpha`"), "{note}");
    assert!(
        !note.contains("r probes now"),
        "a models edit changes nothing a probe checked: {note}"
    );
}

/// `Created` closes the form and moves the cursor onto the new row by id, wherever the re-read
/// sorted it (F-14).
#[tokio::test]
async fn agent_written_created_selects_the_new_row() {
    let bench = SectionBench::new().await;
    let (alpha, gamma) = (registry_row("alpha", false), registry_row("gamma", false));
    let mut section = section_over(&bench, vec![alpha.clone(), gamma.clone()]);
    bench.key(&mut section, "n");
    let mut values = VALID_CREATE;
    values[0] = "beta";
    filled(&bench, &mut section, &values);
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let beta = registry_row("beta", false);
    let beta_id = beta.agent.id;
    bench.reply(
        &mut section,
        &written(
            vec![alpha, beta, gamma],
            AgentWrite::Created {
                id: beta_id,
                name: "beta".to_owned(),
            },
        ),
    );
    assert!(!section.captures_input(), "`Created` closes the form");
    assert!(
        accented_lines(&section, &bench.ctx())[0].starts_with("beta"),
        "the cursor is on the new row"
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(note.contains("created `beta`"), "{note}");
    assert!(
        !note.contains("settings.cli"),
        "an acp row needs no cli block: {note}"
    );
}

/// R-9 (F-13): a new `cli` row with no `settings.cli` block cannot chat yet, and the notice says so
/// from the row's data alone.
#[tokio::test]
async fn a_created_cli_row_without_a_cli_block_says_so() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("alpha", false)]);
    bench.key(&mut section, "n");
    let mut values = VALID_CREATE;
    values[1] = "cli";
    filled(&bench, &mut section, &values);
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut gamma = registry_row("gamma", false);
    gamma.agent.transport = Transport::Cli;
    let gamma_id = gamma.agent.id;
    bench.reply(
        &mut section,
        &written(
            vec![registry_row("alpha", false), gamma],
            AgentWrite::Created {
                id: gamma_id,
                name: "gamma".to_owned(),
            },
        ),
    );
    let note = note_line(&render_section_at(&section, &bench.ctx(), 200));
    assert!(note.contains("created `gamma`"), "{note}");
    assert!(
        note.contains("a `cli` row needs a settings.cli block to chat"),
        "{note}"
    );
}

/// `Stale` keeps the form and its text, takes the new token, and says so; the next `Enter` sends
/// the new token.
#[tokio::test]
async fn agent_written_stale_keeps_the_text_and_takes_the_new_token() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m9");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut moved = row;
    moved.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    bench.reply(
        &mut section,
        &written(vec![moved], AgentWrite::Stale { id: agent_id }),
    );
    assert!(section.captures_input(), "the form stays open");
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "models").as_deref(),
        Some("m1, m2, m9"),
        "the typed text is kept"
    );
    assert_eq!(note_line(&rendered), CHANGED_ELSEWHERE);

    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::EditAgent { expected, .. }]
                if *expected == htui_core::fixtures::demo_at(2, 0)
        ),
        "the retry carries the new token: {requests:?}"
    );
}

/// Review M-1: a `Stale` reply rebases every field the user left alone onto the re-read row, so
/// the retry carries another writer's change instead of silently reverting it; the fields the user
/// changed keep their text.
#[tokio::test]
async fn agent_written_stale_rebases_untouched_fields() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m9");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut moved = row;
    moved.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    moved.agent.launch["command"] = json!("/opt/remote/bin/agent");
    bench.reply(
        &mut section,
        &written(vec![moved], AgentWrite::Stale { id: agent_id }),
    );
    assert!(section.captures_input(), "the form stays open");
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "command").as_deref(),
        Some("/opt/remote/bin/agent"),
        "an untouched field takes the other writer's value:\n{rendered}"
    );
    assert_eq!(
        field_of(&rendered, "models").as_deref(),
        Some("m1, m2, m9"),
        "the user's edit is kept"
    );
    assert_eq!(
        note_line(&rendered),
        CHANGED_ELSEWHERE,
        "nothing clashed, so the plain sentence"
    );

    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    match requests.as_slice() {
        [
            StoreRequest::EditAgent {
                expected, draft, ..
            },
        ] => {
            assert_eq!(*expected, htui_core::fixtures::demo_at(2, 0));
            assert_eq!(
                draft.command, "/opt/remote/bin/agent",
                "the retry carries the other writer's command"
            );
            assert_eq!(draft.models, ["m1", "m2", "m9"], "and the user's models");
            assert_eq!(draft.args, ["--flag", "a b"]);
        }
        other => panic!("expected one EditAgent, got {other:?}"),
    }
}

/// Review M-1: a field changed on both sides keeps the user's text, and the notice names it (and
/// only by label, never by value); a field only the other writer changed is rebased silently.
#[tokio::test]
async fn agent_written_stale_names_the_fields_changed_on_both_sides() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    filled(&bench, &mut section, &["/opt/mine/bin/agent"]);
    pressed(&bench, &mut section, "tab", 2);
    typed(&bench, &mut section, ", m9");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut moved = row;
    moved.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    moved.agent.launch["command"] = json!("/opt/theirs/bin/agent");
    moved.agent.launch["args"] = json!(["--theirs"]);
    moved.agent.models = vec!["m1".to_owned(), "m7".to_owned()];
    bench.reply(
        &mut section,
        &written(vec![moved], AgentWrite::Stale { id: agent_id }),
    );
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "command").as_deref(),
        Some("/opt/mine/bin/agent")
    );
    assert_eq!(field_of(&rendered, "models").as_deref(), Some("m1, m2, m9"));
    assert_eq!(
        field_of(&rendered, "args").as_deref(),
        Some("--theirs"),
        "a field only the other writer changed is rebased"
    );
    let note = note_line(&rendered);
    assert_eq!(note, CHANGED_ON_BOTH_SIDES, "{rendered}");
    assert!(
        !note.contains("/opt/") && !note.contains("m7") && !note.contains("m9"),
        "labels only, never a value: {note}"
    );
    assert!(
        SECTION_BORDERED as usize >= CHANGED_ON_BOTH_SIDES.chars().count(),
        "the notice fits the bordered pane"
    );
}

/// Opens the edit form over `row`, fills its seven fields with `mine`, sends it, and answers it
/// `Stale` with `theirs` as the re-read: the note line the rebase leaves.
fn stale_note(
    bench: &SectionBench,
    row: &AgentSummary,
    mine: &[&str; 7],
    theirs: AgentSummary,
) -> String {
    let mut section = section_over(bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    filled(bench, &mut section, mine);
    bench.key(&mut section, "enter");
    assert!(
        matches!(
            requests_of(bench).as_slice(),
            [StoreRequest::EditAgent { .. }]
        ),
        "the edit is sent"
    );
    bench.reply(
        &mut section,
        &written(vec![theirs], AgentWrite::Stale { id: row.agent.id }),
    );
    note_line(&render_section_at(&section, &bench.ctx(), 200))
}

/// MOD-23 re-review Low-2: three clashing fields whose labels do not all fit are listed as many
/// as fit, then counted, and the notice fits the bordered 98.
#[tokio::test]
async fn a_stale_with_three_clashes_counts_what_does_not_fit() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let mut theirs = row.clone();
    theirs.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    theirs.agent.launch["command"] = json!("/opt/theirs/bin/agent");
    theirs.agent.models = vec!["m1".to_owned(), "m7".to_owned()];
    theirs.agent.default_model = Some("m7".to_owned());
    let note = stale_note(
        &bench,
        &row,
        &[
            "acp",
            "/opt/mine/bin/agent",
            "--flag 'a b'",
            "m1, m2, m9",
            "m2",
            "subscription",
            "y",
        ],
        theirs,
    );
    assert_eq!(
        note,
        "changed elsewhere \u{2014} reloaded; Enter retries \u{b7} also changed elsewhere: command, \
         models +1 more"
    );
    assert!(note.chars().count() <= SECTION_BORDERED as usize, "{note}");
}

/// MOD-23 re-review Low-2: all seven fields clashing still fit, with the count of the rest.
#[tokio::test]
async fn a_stale_with_all_seven_clashes_fits_and_counts_the_rest() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let mut theirs = row.clone();
    theirs.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    theirs.agent.transport = Transport::Cli;
    theirs.agent.launch["command"] = json!("/opt/theirs/bin/agent");
    theirs.agent.launch["args"] = json!(["--theirs"]);
    theirs.agent.models = vec!["m1".to_owned(), "m7".to_owned()];
    theirs.agent.default_model = Some("m7".to_owned());
    theirs.agent.billing = Billing::PerToken;
    theirs.agent.enabled = false;
    // Each of the user's texts differs from the prefill and from the re-read's, `CLI`, `PER_TOKEN`
    // and `N` included: the comparison is of the text, as the form holds it.
    let note = stale_note(
        &bench,
        &row,
        &[
            "CLI",
            "/opt/mine/bin/agent",
            "--mine",
            "m1, m2, m9",
            "m9",
            "PER_TOKEN",
            "N",
        ],
        theirs,
    );
    assert_eq!(
        note,
        "changed elsewhere \u{2014} reloaded; Enter retries \u{b7} also changed elsewhere: \
         transport, command +5 more"
    );
    assert!(note.chars().count() <= SECTION_BORDERED as usize, "{note}");
}

/// `Gone` closes the form with the section's deleted sentence.
#[tokio::test]
async fn agent_written_gone_closes_with_deleted_elsewhere() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m9");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &written(Vec::new(), AgentWrite::Gone { id: agent_id }),
    );
    assert!(!section.captures_input(), "the form closed");
    assert_eq!(
        note_line(&render_section(&section, &bench.ctx())),
        DELETED_ELSEWHERE
    );
}

/// A `Failed` named in `REQUEST_NAMES` keeps the form open with the worker's sentence and clears
/// the in-flight guard, so a second `Enter` sends.
#[tokio::test]
async fn a_refused_write_keeps_the_form_open_with_the_sentence() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("alpha", false)]);
    bench.key(&mut section, "n");
    filled(&bench, &mut section, &VALID_CREATE);
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let message = "constraint violated: agent_name_key";
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "create_agent",
            message: message.to_owned(),
        },
    );
    assert!(
        section.captures_input(),
        "the form stays open over its text"
    );
    assert!(
        note_line(&render_section(&section, &bench.ctx())).contains(message),
        "the worker's sentence is on the note line"
    );

    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    assert!(
        matches!(requests.as_slice(), [StoreRequest::CreateAgent { .. }]),
        "the guard is cleared and `Enter` retries: {requests:?}"
    );
}

/// `settings/mod.rs`'s `CHANGED_ELSEWHERE_CLOSED`: a spent token with no form open to retry from.
const CHANGED_ELSEWHERE_CLOSED: &str =
    "changed elsewhere; nothing was written \u{2014} reopen the editor and retry";

/// Review L-5 (a): `Esc` while an edit is in flight closes the form but not the guard, and each
/// answer then lands on the closed-form branch: `Edited` says it saved, `Stale` says nothing was
/// written and how to retry, and `Gone` says the row went. Each answer clears the guard.
#[tokio::test]
async fn esc_during_an_edit_then_each_answer_lands_on_the_closed_form() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let agent_id = row.agent.id;
    for (outcome, rows, expected) in [
        (
            AgentWrite::Edited {
                id: agent_id,
                name: "alpha".to_owned(),
            },
            vec![row.clone()],
            "saved `alpha`",
        ),
        (
            AgentWrite::Stale { id: agent_id },
            vec![row.clone()],
            CHANGED_ELSEWHERE_CLOSED,
        ),
        (
            AgentWrite::Gone { id: agent_id },
            Vec::new(),
            "deleted elsewhere; nothing was written",
        ),
    ] {
        let mut section = section_over(&bench, vec![row.clone()]);
        bench.key(&mut section, "e");
        pressed(&bench, &mut section, "tab", 2);
        typed(&bench, &mut section, " --more");
        bench.key(&mut section, "enter");
        assert!(
            matches!(
                requests_of(&bench).as_slice(),
                [StoreRequest::EditAgent { .. }]
            ),
            "the edit is in flight"
        );

        assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
        assert!(!section.captures_input(), "`Esc` closed the form");
        bench.key(&mut section, "e");
        assert_eq!(
            errors_of(&bench.drained()),
            vec!["still saving the agent \u{2014} wait for the store's answer".to_owned()],
            "the guard outlives the form"
        );

        bench.reply(&mut section, &written(rows, outcome.clone()));
        assert!(!section.captures_input(), "{outcome:?} opens nothing");
        assert_eq!(
            note_line(&render_section(&section, &bench.ctx())),
            expected,
            "{outcome:?}"
        );
        // `n` needs no row, so it answers the guard alone even after `Gone` emptied the table.
        bench.key(&mut section, "n");
        let emitted = bench.drained();
        assert!(
            errors_of(&emitted).is_empty() && section.captures_input(),
            "{outcome:?} cleared the guard: {emitted:?}"
        );
    }
}

/// Review L-5 (b): only a registry write's own `Failed` clears the guard; a refusal of any other
/// request the tab hands the section leaves the write in flight.
#[tokio::test]
async fn a_failed_for_another_request_does_not_clear_the_write_guard() {
    let bench = SectionBench::new().await;
    for other in [
        "probe_agents",
        "install_plan",
        "auth_start",
        "auth_open",
        "box_edit",
    ] {
        let mut section = section_over(&bench, vec![registry_row("alpha", false)]);
        bench.key(&mut section, "t");
        let _ = bench.drained();

        bench.reply(
            &mut section,
            &StoreReply::Failed {
                request: other,
                message: "refused".to_owned(),
            },
        );
        bench.key(&mut section, "t");
        let emitted = bench.drained();
        assert_eq!(
            errors_of(&emitted),
            vec![
                "still switching the agent on this box \u{2014} wait for the store's answer"
                    .to_owned()
            ],
            "`{other}` is not this write's answer"
        );
        assert!(!asked_anything(&emitted), "`{other}`: {emitted:?}");
    }
}

/// D240: a plain `Agents` reply (activation, a probe, a login's re-read) replaces the rows and
/// never closes the form or moves its token.
#[tokio::test]
async fn an_agents_reply_does_not_close_the_form_or_move_its_token() {
    let bench = SectionBench::new().await;
    let row = editable_row("alpha");
    let opened_at = row.agent.updated_at;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.key(&mut section, "e");
    pressed(&bench, &mut section, "tab", 3);
    typed(&bench, &mut section, ", m9");

    let mut moved = row;
    moved.agent.updated_at = htui_core::fixtures::demo_at(2, 0);
    bench.reply(&mut section, &StoreReply::Agents(vec![moved]));
    assert!(section.captures_input(), "the form is still open");

    let _ = bench.drained();
    bench.key(&mut section, "enter");
    let requests = requests_of(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::EditAgent { expected, .. }] if *expected == opened_at
        ),
        "the token is still the one the form opened on: {requests:?}"
    );
}
