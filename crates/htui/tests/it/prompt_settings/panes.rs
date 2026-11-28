//! The `panes` topic of `prompt_settings`.

use super::*;

/// D5's `--demo` smoke, pinned: a project row's source flips to `project` when the rung is written
/// and back when it is cleared.
///
/// The flip is shown on `prompt_upstream_hops`, which the demo blob genuinely lacks; the mirror
/// image is shown on `token_budget`, which it already holds (`fixtures.rs:644-648`).
#[tokio::test]
async fn a_project_row_flips_to_project_and_back() {
    let backend = demo();
    let (bench, mut section, base) = bench_with(&backend).await;
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("unset | 2 (default)")
    );

    let seeded = applied(
        &backend,
        set_project(SettingKey::UpstreamHops, json!(1), project_token(&base)),
    )
    .await;
    feed(&bench, &mut section, &seeded);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("1 | 1 (project)"),
        "{}",
        bench.render_section(&section, 100)
    );

    let cleared = applied(
        &backend,
        clear_project(SettingKey::UpstreamHops, project_token(&seeded)),
    )
    .await;
    feed(&bench, &mut section, &cleared);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("unset | 2 (default)"),
        "cleared, the rung below answers again"
    );

    // The mirror image, on the key the demo project already holds.
    let dropped = applied(
        &backend,
        clear_project(SettingKey::TokenBudget, project_token(&cleared)),
    )
    .await;
    feed(&bench, &mut section, &dropped);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::TokenBudget,
            1
        )
        .contains("unset | 120000 (default)"),
        "{}",
        bench.render_section(&section, 100)
    );

    let back = applied(
        &backend,
        set_project(
            SettingKey::TokenBudget,
            json!(90_000),
            project_token(&dropped),
        ),
    )
    .await;
    feed(&bench, &mut section, &back);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::TokenBudget,
            1
        )
        .contains("90000 | 90000 (project)"),
        "{}",
        bench.render_section(&section, 100)
    );
}

/// D13: the `not_above` rule is one-directional, so a cap lowered under a stored head leaves the
/// row describing something the reader will not use. The pane says what it will use instead.
#[tokio::test]
async fn a_head_above_the_cap_renders_the_clamp_line() {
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
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::ExcerptHeadLines));

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::ExcerptHeadLines, 0).contains("50 | 10 (app setting)"),
        "{frame}"
    );
    assert!(
        frame.contains("clamped to excerpt_file_line_cap = 10"),
        "{frame}"
    );
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors
            .iter()
            .any(|line| line.contains("clamped to excerpt_file_line_cap = 10")),
        "the consequence is something to act on: {errors:?}"
    );

    insta::assert_snapshot!("clamped", frame);
}

/// D12: a fraction renders as what it is and what it means, and the editor round-trips the stored
/// text rather than the basis points its range is written in.
#[tokio::test]
async fn the_fraction_row_renders_both_units_and_round_trips() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::PromptReserveFraction, json!(0.1), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::PromptReserveFraction);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(
        &bench,
        &mut section,
        app_row(SettingKey::PromptReserveFraction),
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::PromptReserveFraction, 0)
            .contains("0.1 | 10% (0.1) (app setting) fraction"),
        "{frame}"
    );

    // Browsing, the focused row's help writes the range in percent and keeps the basis points
    // the store's refusals are phrased in (maintainer answer 2026-10-21, item 2).
    assert!(
        flat(&frame).contains("range 0\u{2013}50% (0..=5000 bp) \u{b7} typed as a fraction"),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::PromptReserveFraction),
        "0.1",
        "the field opens on the stored text, on its own row: {frame}"
    );
    insta::assert_snapshot!("editor_fraction", frame);

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            value, expected, ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*value, json!(0.1), "the float, never the basis points");
    assert_eq!(*expected, Some(token));
}

/// The pane under the cursor is the registry's own row: the doc line, the range in its unit, and
/// the rungs the key accepts.
#[tokio::test]
async fn the_pane_prints_doc_range_and_rungs() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    let frame = bench.render_section(&section, 100);
    let spec = SettingKey::TokenBudget.spec();
    let doc = spec.doc.split(';').next().unwrap_or(spec.doc);
    assert!(frame.contains(doc), "the registry's doc line: {frame}");
    let flat = flat(&frame);
    assert!(
        flat.contains("range 1..=9223372036854775807 tokens"),
        "{frame}"
    );
    assert!(flat.contains("rungs app|project|phase"), "{frame}");
    // RV2 L7 (the maintainer's answer): the phase rung's cap in plain words, never the column
    // type or a Rust constant.
    assert!(
        flat.contains("the phase rung holds up to 2147483647"),
        "{frame}"
    );
    assert!(
        !flat.contains("INTEGER") && !flat.contains("i32::MAX"),
        "{frame}"
    );

    // MOD-115 M3 D3: the help is on the line under the row it is about, not under the tree.
    let under = from_focus(&frame);
    assert!(
        under[0].starts_with(&format!(
            "{GUTTER}{GROUP_INDENT}{}",
            SettingKey::TokenBudget.key()
        )),
        "{frame}"
    );
    assert!(under[1].trim_start().starts_with(doc), "{frame}");
}

/// D276: a switch has no numeric range to print, so its pane says what it takes and where.
#[tokio::test]
async fn the_switch_pane_says_on_or_off_and_the_project_rung() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::BoxHostname));

    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains("on or off \u{b7} rungs project"),
        "{frame}"
    );
    assert!(!frame.contains("range "), "no numeric range: {frame}");
    assert!(!frame.contains("clamped to"), "no clamp line: {frame}");
}

/// While an editor is open every printable key is text, `l` included, so the tab's own section
/// cycle is off for as long as something is being typed (M3 D2).
#[tokio::test]
async fn l_is_a_letter_while_editing() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    assert!(!section.captures_input(), "Browse captures nothing");
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input(), "an open editor takes every key");

    assert_eq!(bench.key(&mut section, "l"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "l",
        "`l` went into the field, not to the strip: {frame}"
    );
    assert!(bench.drained().is_empty(), "typing asks the store nothing");
}

/// A refused read hides the tree, so `e` has nothing to offer an editor over: the hint already
/// says `r reload` and a write from behind the refusal could only be refused again.
///
/// The snapshot is deliberately still held — `unavailable` is set over a tree that was read
/// before the outage — so this is the case `snapshot.is_none()` alone does not cover.
#[tokio::test]
async fn e_is_refused_while_the_read_is_unavailable() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "prompt_settings",
            message: DATABASE_UNREACHABLE.to_owned(),
        },
    );
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);

    assert!(
        !section.captures_input(),
        "no editor opened over a hidden tree"
    );
    assert!(
        bench.drained().is_empty(),
        "and nothing was asked of the store"
    );
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("settings unavailable"), "{frame}");
    assert_eq!(
        bench.key_hint(&section),
        "r reload",
        "the hint is the only offer: {frame}"
    );
}

/// B-1: a group header is a row, so the cursor index is the line index — and `e` on one says what
/// it edits instead of opening an editor over nothing.
#[tokio::test]
async fn e_on_a_header_edits_nothing() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    bench.key(&mut section, "e");

    assert!(!section.captures_input(), "no editor opened");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("`e` edits a value row"), "{frame}");
}

/// `r` re-reads the scope and `Esc` clears whatever the last reply said (T2 keys).
#[tokio::test]
async fn r_reloads_and_esc_clears_the_notice() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    bench.key(&mut section, "r");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::PromptSettings(scope))] = asked.as_slice() else {
        panic!("`r` asks for the scope's settings, once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await);

    assert_eq!(
        bench.key(&mut section, "esc"),
        Handled::Pass,
        "with nothing to clear, `Esc` belongs to the shell"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: "nope".to_owned(),
        },
    );
    assert!(bench.render_section(&section, 100).contains("nope"));

    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(!bench.render_section(&section, 100).contains("nope"));
}

/// MOD-67 M3 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-e`
/// opens no editor and `ctrl-r` reads nothing. The open editor passes CONTROL, ALT and function
/// keys to the shell (`F1` is help) and swallows every other key it does not use.
#[tokio::test]
async fn modifier_chords_are_not_their_letters_in_prompt() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    assert_eq!(bench.key(&mut section, "ctrl-e"), Handled::Pass);
    assert!(!section.captures_input(), "`ctrl-e` opens no editor");
    assert_eq!(bench.key(&mut section, "ctrl-r"), Handled::Pass);
    assert!(bench.drained().is_empty(), "`ctrl-r` reads nothing");

    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input(), "the editor");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert_eq!(
        bench.key(&mut section, "tab"),
        Handled::Consumed,
        "the tab stays"
    );
    assert!(section.captures_input(), "the editor is still open");
}

/// A scope change drops what belongs to the other workspace — the editor included, because its
/// compare-and-set token is the other workspace's — and keeps the notice.
#[tokio::test]
async fn a_scope_change_drops_the_editor_and_keeps_the_notice() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    assert!(section.captures_input());
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: "nope".to_owned(),
        },
    );
    let other = Scope {
        workspace_id: WorkspaceId::new(),
        project_ids: vec![ProjectId::new()],
    };

    section.on_scope_change(&other);

    assert!(!section.captures_input(), "the editor did not survive it");
    let wanted = section.wants_requests(&other);
    let [StoreRequest::PromptSettings(scope)] = wanted.as_slice() else {
        panic!("the read the section wants is the new scope's, whole: {wanted:?}");
    };
    assert_eq!(*scope, other);
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("Vulkan Tutorials"), "{frame}");
    assert!(frame.contains("nope"), "the notice survives: {frame}");
}

/// Browse is not a mode: `captures_input` is false there, so the global table still owns `q`.
#[tokio::test]
async fn q_quits_from_browse() {
    let mut harness = prompt_over(MemStore::demo()).await;
    harness.key("q");
    harness.settle().await;
    assert!(
        harness.app().should_quit,
        "Browse binds no `q`, so the global binding takes it"
    );
}
