//! The `row_switch` topic of `settings`.

use super::*;

/// `t` flips this box's switch: a row that is on is sent `enabled: false`, a switched-off row
/// `enabled: true`. The reply's notice names the row.
#[tokio::test]
async fn t_sends_set_agent_on_box_with_the_inverse_of_the_switch() {
    let bench = SectionBench::new().await;
    let alpha = registry_row("alpha", false);
    let mut beta = registry_row("beta", false);
    beta.user_off = true;
    let (alpha_id, beta_id) = (alpha.agent.id, beta.agent.id);
    let mut section = section_over(&bench, vec![alpha.clone(), beta.clone()]);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "t"), Handled::Consumed);
    let requests = requests_of(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::SetAgentOnBox { agent_id, enabled: false }] if *agent_id == alpha_id
        ),
        "{requests:?}"
    );
    let mut off = alpha;
    off.user_off = true;
    bench.reply(
        &mut section,
        &written(
            vec![off, beta],
            AgentWrite::Switched {
                id: alpha_id,
                name: "alpha".to_owned(),
                enabled: false,
            },
        ),
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(note.contains("`alpha` switched off on this box"), "{note}");

    bench.key(&mut section, "j");
    bench.key(&mut section, "t");
    let requests = requests_of(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::SetAgentOnBox { agent_id, enabled: true }] if *agent_id == beta_id
        ),
        "{requests:?}"
    );
    // A row a probe has answered on this box: its verdict is what decides now.
    let mut probed_beta = probed_row(
        "beta",
        true,
        Some("0.48.0"),
        Some(json!({ "status": "ready", "source": "probe" })),
    );
    probed_beta.agent.id = beta_id;
    if let Some(on_box) = probed_beta.on_box.as_mut() {
        on_box.agent_id = beta_id;
    }
    bench.reply(
        &mut section,
        &written(
            vec![probed_beta],
            AgentWrite::Switched {
                id: beta_id,
                name: "beta".to_owned(),
                enabled: true,
            },
        ),
    );
    let note = note_line(&render_section(&section, &bench.ctx()));
    assert!(
        note.contains("`beta` switched on; the probe's verdict decides"),
        "{note}"
    );
}

/// Review L-2: switching on a row no probe has answered on this box says so and offers `r`, rather
/// than promising a verdict that does not exist: no `agent_box` row, a bare one the switch wrote,
/// and a row the re-read lacks all read the same.
#[tokio::test]
async fn switching_on_an_unprobed_row_says_not_probed_yet() {
    let bench = SectionBench::new().await;
    let absent = registry_row("absent", false);
    let mut bare = probed_row("bare", true, None, None);
    if let Some(on_box) = bare.on_box.as_mut() {
        on_box.probed_at = None;
    }
    for (rows, id, name) in [
        (vec![absent.clone()], absent.agent.id, "absent"),
        (vec![bare.clone()], bare.agent.id, "bare"),
        (Vec::new(), absent.agent.id, "absent"),
    ] {
        let mut section = section_over(&bench, rows.clone());
        let _ = bench.drained();
        bench.reply(
            &mut section,
            &written(
                rows,
                AgentWrite::Switched {
                    id,
                    name: name.to_owned(),
                    enabled: true,
                },
            ),
        );
        assert_eq!(
            note_line(&render_section(&section, &bench.ctx())),
            format!("`{name}` switched on; not probed yet \u{b7} r probes")
        );
    }
}

/// D232: `n`, `e` and `t` are refused by one sentence while a probe, an install or a login runs.
#[tokio::test]
async fn n_e_and_t_are_refused_while_a_probe_an_install_or_a_login_runs() {
    let bench = SectionBench::new().await;
    let probing = {
        let mut section = section_over(&bench, vec![registry_row("declared", true)]);
        bench.key(&mut section, "r");
        (section, "a probe is running; edit afterwards")
    };
    let installing = {
        let mut section = section_over(&bench, vec![registry_row("declared", true)]);
        bench.key(&mut section, "i");
        (section, "an install is running; edit afterwards")
    };
    let logging_in = {
        let mut section = section_over(
            &bench,
            vec![login_row(
                "loginable",
                ProbeStatus::Unauthenticated,
                &[METHOD],
            )],
        );
        bench.key(&mut section, "a");
        (section, "a login is running; edit afterwards")
    };
    let _ = bench.drained();

    for (mut section, expected) in [probing, installing, logging_in] {
        for chord in ["n", "e", "t"] {
            assert_eq!(bench.key(&mut section, chord), Handled::Consumed, "{chord}");
            let emitted = bench.drained();
            assert_eq!(errors_of(&emitted), vec![expected.to_owned()], "{chord}");
            assert!(!asked_anything(&emitted), "{chord}: {emitted:?}");
            assert!(!section.captures_input(), "{chord} opened nothing");
        }
    }
}

/// D232 and F-20: while a registry write is in flight, `r`, `i` and `a` are refused, and so are
/// `n`, `e` and `t`; the guard clears on the write's own `Failed`.
#[tokio::test]
async fn r_i_and_a_are_refused_while_a_registry_write_is_in_flight() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    bench.key(&mut section, "t");
    let _ = bench.drained();

    for chord in ["r", "i", "a", "n", "e", "t"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Consumed, "{chord}");
        let emitted = bench.drained();
        assert_eq!(
            errors_of(&emitted),
            vec![
                "still switching the agent on this box \u{2014} wait for the store's answer"
                    .to_owned()
            ],
            "{chord}"
        );
        assert!(!asked_anything(&emitted), "{chord}: {emitted:?}");
    }

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_agent_on_box",
            message: "this box is not registered yet".to_owned(),
        },
    );
    bench.key(&mut section, "t");
    assert!(
        matches!(
            requests_of(&bench).as_slice(),
            [StoreRequest::SetAgentOnBox { .. }]
        ),
        "the write's own `Failed` clears the guard"
    );
}

/// D244: a row the human switched off on this box reads `switched off`, ahead of the probe's words,
/// and the 12 characters fit the 13-wide column at the bordered width.
#[tokio::test]
async fn a_switched_off_row_reads_switched_off() {
    let bench = SectionBench::new().await;
    let mut row = probed_row(
        "vetoed",
        false,
        Some("0.48.0"),
        Some(json!({ "status": "ready", "source": "probe" })),
    );
    row.user_off = true;
    let section = section_over(&bench, vec![row]);
    let rendered = render_section_at(&section, &bench.ctx(), SECTION_BORDERED);
    let bordered = SECTION_BORDERED as usize;
    assert_eq!(
        cell_at(
            &rendered,
            "vetoed",
            bordered,
            on_box_at(bordered),
            ON_BOX_WIDTH
        ),
        "switched off",
        "{rendered}"
    );
}

/// D244: a row the switch inserted, never probed, reads `not probed` like an absent one.
#[tokio::test]
async fn a_bare_row_reads_not_probed() {
    let bench = SectionBench::new().await;
    let mut row = probed_row("bare", true, None, None);
    if let Some(on_box) = row.on_box.as_mut() {
        on_box.probed_at = None;
    }
    let section = section_over(&bench, vec![row]);
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "bare"),
        "not probed"
    );
}

/// D245, MOD-67 M6 T2: the idle keys are the shell's hint row, not the section's, and the quota
/// note is the section's last line (which is what [`the_idle_hint_says_r_cannot_refresh_quota`]
/// reads).
#[tokio::test]
async fn the_idle_keys_are_the_shell_row_and_the_note_is_last() {
    let bench = SectionBench::new().await;
    let section = section_over(&bench, vec![registry_row("declared", true)]);
    let rendered = render_section(&section, &bench.ctx());
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(bench.key_hint(&section), IDLE_KEYS, "{rendered}");
    assert!(!rendered.contains(IDLE_KEYS), "{rendered}");
    assert_eq!(lines.len(), 30, "{rendered}");
    assert_eq!(note_line(&rendered), IDLE_NOTE, "{rendered}");
}

/// The create form under the table (D230, D231).
#[tokio::test]
async fn the_create_form_renders_under_the_table() {
    let bench = SectionBench::new().await;
    let mut section = section_over(
        &bench,
        vec![registry_row("alpha", false), registry_row("beta", false)],
    );
    bench.key(&mut section, "n");
    typed(&bench, &mut section, "gamma");
    let rendered = render_section(&section, &bench.ctx());
    insta::assert_snapshot!("agents_create_form", rendered);
}

/// The edit form over a row carrying the second seed's model list and default (F-24): the long
/// `models` line is clipped with a leading `…` to its tail, and the 21-character default is whole.
#[tokio::test]
async fn the_edit_form_renders_the_rows_own_values() {
    let bench = SectionBench::new().await;
    let seeded = htui_core::model::agent::seed_rows(htui_core::fixtures::demo_at(0, 0))
        .into_iter()
        .max_by_key(|agent| agent.models.len())
        .expect("the seeds carry a model list");
    let mut row = registry_row("agent-b", false);
    row.agent.models = seeded.models;
    row.agent.default_model = seeded.default_model;
    row.agent.launch["args"] = json!(["--flag", "a b"]);
    let mut section = section_over(&bench, vec![registry_row("agent-a", false), row]);
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        field_of(&rendered, "default model").as_deref(),
        Some(SEEDED_MODEL),
        "{rendered}"
    );
    assert!(
        field_of(&rendered, "models").is_some_and(|models| models.starts_with('\u{2026}')),
        "{rendered}"
    );
    insta::assert_snapshot!("agents_edit_form", rendered);
}

/// A switched-off row in the table, beside one that is on (D244).
#[tokio::test]
async fn a_switched_off_row_renders_in_the_table() {
    let bench = SectionBench::new().await;
    let on = probed_row(
        "running",
        true,
        Some("0.48.0"),
        Some(json!({ "status": "ready", "source": "probe" })),
    );
    let mut off = probed_row(
        "vetoed",
        false,
        Some("0.48.0"),
        Some(json!({ "status": "ready", "source": "probe" })),
    );
    off.user_off = true;
    let section = section_over(&bench, vec![on, off]);
    let rendered = render_section(&section, &bench.ctx());
    insta::assert_snapshot!("agents_switched_off", rendered);
}
