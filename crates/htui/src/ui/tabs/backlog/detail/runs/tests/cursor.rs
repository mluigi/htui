//! The `cursor` topic of `tests`.
#![cfg(test)]

use super::*;

/// E9 (MOD-85): the run entry under the cursor (a run with no step) is the selection band
/// on its kind cell, legible without colour; the other cells keep their roles.
#[tokio::test]
async fn the_run_entry_cursor_is_the_band_on_its_kind_cell() {
    use ratatui::style::Modifier;

    let shell = Shell::new();
    let mut runs = feat_1_runs().await;
    runs[0].steps.clear();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    let _ = shell.emit.take();
    let theme = Theme::monochrome();
    let (lines, _) = pane.list_lines(Keys::compiled(), &theme);
    let kind = &lines[0].spans[0];
    assert_eq!(kind.content.trim(), "graph");
    assert!(
        kind.style.add_modifier.contains(Modifier::REVERSED),
        "{kind:?}"
    );
    assert!(
        !lines[0].spans[2]
            .style
            .add_modifier
            .contains(Modifier::REVERSED),
        "only the kind cell"
    );
}

/// E9 (MOD-85): the step under the cursor marks its `▸` and its name in the tab's accent
/// (focus), the glyph carrying it without colour; the other steps' names stay dim.
#[tokio::test]
async fn the_step_cursor_takes_the_tab_accent_beside_its_mark() {
    let theme = Theme::default();
    let accent = Style::new().fg(ratatui::style::Color::Magenta);
    let step = feat_1_runs().await[0].steps[0].clone();
    let [on, _] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        true,
        accent,
        &theme,
    );
    assert_eq!(on.spans[0].content, CURSOR);
    assert_eq!(on.spans[0].style, accent);
    assert_eq!(on.spans[2].content.trim(), "prd");
    assert_eq!(on.spans[2].style, accent);
    let [off, _] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        false,
        accent,
        &theme,
    );
    assert_eq!(off.spans[0].content, " ");
    assert_eq!(off.spans[2].style, theme.dim);
}

/// E9 (MOD-85) in monochrome: the step cursor still reads with no colour, the `▸` glyph and the
/// tab accent's modifier on the name, against the dim names of the other steps.
#[tokio::test]
async fn the_step_cursor_reads_without_colour() {
    use ratatui::style::Modifier;

    let theme = Theme::monochrome();
    let accent = theme.tab_accent("backlog");
    assert_eq!(
        (accent.fg, accent.bg),
        (None, None),
        "no colour: {accent:?}"
    );
    let step = feat_1_runs().await[0].steps[0].clone();
    let [on, _] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        true,
        accent,
        &theme,
    );
    assert_eq!(on.spans[0].content, CURSOR);
    assert_eq!(on.spans[2].content.trim(), "prd");
    assert_eq!(on.spans[2].style, accent);
    assert!(
        on.spans[2].style.add_modifier.contains(Modifier::BOLD),
        "{:?}",
        on.spans[2].style
    );
    let [off, _] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        false,
        accent,
        &theme,
    );
    assert_eq!(off.spans[0].content, " ");
    assert_eq!(off.spans[2].style, theme.dim);
    assert_ne!(
        on.spans[2].style, off.spans[2].style,
        "the cursor stands out"
    );
}

/// MD-A: a field mode resolves what it passes from the chord pressed (`Ctx::pressed`): a
/// pressed `ctrl-n` the shell delivered as `Down` passes, a pressed `Down` is swallowed; so
/// the warning reads its acts from the pressed chord (a pressed `ctrl-b` delivered as `Left`
/// picks no resolution).
#[tokio::test]
async fn the_modes_resolve_from_the_chord_pressed() {
    let shell = Shell::new();
    let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
    let down = key(KeyCode::Down);
    for opener in [key(KeyCode::Char('x')), key(KeyCode::Char('i'))] {
        let (mut pane, _) = driven(&shell, true).await;
        if opener.code == KeyCode::Char('i') {
            let mut runs = pane.runs.clone();
            runs[0].steps[0].status = StepStatus::Running;
            pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        }
        pane.on_key(opener, &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(pane.captures_input(), "{opener:?} opens a field");
        assert_eq!(
            pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("ctrl-n"))),
            Handled::Pass,
            "{opener:?}"
        );
        assert_eq!(
            pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("down"))),
            Handled::Consumed,
            "{opener:?}"
        );
    }

    let mut pane = warned(&shell).await;
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(
        pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("ctrl-n"))),
        Handled::Pass,
        "the typed key's field"
    );

    let mut pane = warned(&shell).await;
    let left = key(KeyCode::Left);
    assert_eq!(
        pane.on_key(left, &mut shell.ctx().with_pressed(left, chord("ctrl-b"))),
        Handled::Pass
    );
    assert_eq!(picked(&pane), Resolution::Done, "no resolution was picked");
    assert_eq!(
        pane.on_key(left, &mut shell.ctx().with_pressed(left, chord("left"))),
        Handled::Consumed
    );
    assert_eq!(picked(&pane), Resolution::Duplicate);
}
