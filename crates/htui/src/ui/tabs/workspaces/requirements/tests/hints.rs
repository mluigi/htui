//! The `hints` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-115 M3 RV3 repair (the Requirements tab's, ported): what the filter's field passes is
/// resolved from the chord pressed, not the event delivered. With `field.line_down` on
/// `ctrl-n` the shell delivers the canonical `Down`: a pressed `ctrl-n` passes on, a pressed
/// `Down` is swallowed.
#[tokio::test]
async fn the_filter_resolves_what_its_field_passes_from_the_chord_pressed() {
    use crate::keys::KeyChord;
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    view.mode = Mode::Filter {
        field: TextField::new(),
    };
    let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
    let down = KeyEvent::from(KeyCode::Down);
    assert_eq!(
        view.on_key(down, &mut bench.ctx().with_pressed(down, chord("ctrl-n"))),
        Handled::Pass,
        "a pressed `ctrl-n` delivered as `Down` passes"
    );
    assert!(matches!(view.mode, Mode::Filter { .. }), "the filter stays");
    assert_eq!(
        view.on_key(down, &mut bench.ctx().with_pressed(down, chord("down"))),
        Handled::Consumed,
        "a pressed `Down` is swallowed"
    );
    assert!(matches!(view.mode, Mode::Filter { .. }), "the filter stays");
}

/// MOD-115 M2 §7 (the Requirements tab's, ported to D11): the fold is the tree's, so `Enter`
/// on an area folds it with the detail (the tree) focused and passes with the list focused,
/// whose fold is the workspace group's. A view verb acts whatever is focused.
#[tokio::test]
async fn the_fold_is_the_tree_s_and_a_view_verb_acts_anywhere() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    view.selected = Some(Row::Area(ids::AREA_ENT));
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Enter),
        Handled::Pass
    );
    assert!(view.fold.is_empty(), "no fold from the list");
    assert_eq!(
        bench.key_at(&mut view, PaneId::Detail, KeyCode::Enter),
        Handled::Consumed
    );
    assert!(!view.fold.is_empty(), "the tree's fold");
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('/')),
        Handled::Consumed
    );
    assert!(
        matches!(view.mode, Mode::Filter { .. }),
        "the filter opened"
    );
}

/// MOD-115 M3 MD-A, C6 (the Requirements tab's, ported): the cancel key of the filter, the
/// forms and the withdraw is named through the keys, `Esc` under the compiled ones and the
/// rebound chord otherwise.
#[test]
fn the_cancel_hints_name_a_rebound_field_key() {
    use crate::keys::load_str;
    let compiled = Keys::compiled();
    assert_eq!(
        compiled.hint(views::CAPTURE, super::super::FILTER_HINT),
        "Enter apply \u{b7} Esc clear"
    );
    assert_eq!(
        compiled.hint(views::REQUIREMENTS_FORM, super::super::FORM_HINT),
        "Tab field \u{b7} Ctrl+s save \u{b7} Esc cancel"
    );
    assert_eq!(
        compiled.hint(views::AREA_FORM, super::super::FORM_HINT),
        "Tab field \u{b7} Ctrl+s save \u{b7} Esc cancel"
    );
    let keys =
        load_str("version = 2\n[field]\ncancel = \"f7\"\nsubmit = \"ctrl-t\"\n").expect("loads");
    assert_eq!(
        keys.hint(views::CAPTURE, super::super::FILTER_HINT),
        "Ctrl+t apply \u{b7} F7 clear"
    );
    assert_eq!(
        keys.hint(views::REQUIREMENTS_FORM, super::super::FORM_HINT),
        "Tab field \u{b7} Ctrl+s save \u{b7} F7 cancel"
    );
    assert_eq!(
        keys.hint(views::AREA_FORM, super::super::FORM_HINT),
        "Tab field \u{b7} Ctrl+s save \u{b7} F7 cancel"
    );
    assert_eq!(
        keys.hint(views::REQUIREMENTS_WITHDRAW, super::super::WITHDRAW_HINT),
        "Ctrl+t next \u{b7} F7 cancel"
    );
}

/// MOD-115 M2 §8 (the Requirements tab's, ported to D10): an open form keeps its text, so no
/// row is restored over it and the cursor stays; a cursor that names no row restores nothing.
#[tokio::test]
async fn restore_moves_nothing_over_a_form_or_without_a_row() {
    let (snapshot, bench) = bench().await;
    let here = bench.view(snapshot.clone()).row_cursor().expect("a row");
    let mut view = bench.view(snapshot.clone());
    bench.key(&mut view, KeyCode::Char('j'));
    let at = view.selected;
    bench.key(&mut view, KeyCode::Char('a'));
    assert!(
        matches!(view.mode, Mode::NewArea(_)),
        "the area form is open"
    );
    assert!(!view.restore_row(&here, &bench.ctx()));
    assert_eq!(view.selected, at);

    let mut view = bench.view(snapshot);
    for nothing in ["", "nothing", "req:not-an-id:R-1"] {
        assert!(!view.restore_row(nothing, &bench.ctx()), "{nothing:?}");
    }
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
}

/// MOD-115 M3, MOD-83 (the Requirements tab's, ported): every empty state of the sub-tab
/// says what to do next.
#[tokio::test]
async fn every_empty_state_has_a_next_step() {
    let (snapshot, bench) = bench().await;
    // Nothing read yet: the tree says it waits.
    let text = drawn(&RequirementsView::default(), &bench, 60, 20);
    assert!(text.contains(super::super::NOT_READ), "{text}");
    assert!(text.contains(super::super::NOT_READ_NEXT), "{text}");

    // A refused first read: the refusal, and when it is read again.
    let refused = RequirementsView {
        unavailable: Some(DATABASE_UNREACHABLE.to_owned()),
        ..RequirementsView::default()
    };
    let text = drawn(&refused, &bench, 60, 20);
    assert!(text.contains(super::super::READ_AGAIN), "{text}");

    // A filter that hides every row: its clearing key.
    let mut view = bench.view(snapshot.clone());
    view.filter = "nothing like it".to_owned();
    let text = drawn(&view, &bench, 60, 20);
    assert!(text.contains(super::super::NOTHING_MATCHES), "{text}");
    assert!(text.contains("Esc clears the filter"), "{text}");

    // An owner with no area: the key that adds one.
    let mut bare = snapshot.clone();
    for entry in &mut bare.projects {
        entry.areas.clear();
        entry.requirements.clear();
    }
    let text = drawn(&bench.view(bare), &bench, 60, 20);
    assert!(text.contains(super::super::NO_AREAS), "{text}");
    assert!(text.contains("`a` adds one"), "{text}");

    // A workspace with no scope row: where its requirements are.
    let mut unscoped = snapshot;
    unscoped.workspace = None;
    let mut view = bench.view(unscoped);
    view.owner = Some(Owner::Workspace);
    let text = drawn(&view, &bench, 60, 20);
    assert!(text.contains(super::super::NO_SCOPE_ROW), "{text}");
    assert!(text.contains(super::super::NO_SCOPE_ROW_NEXT), "{text}");
}

/// The filter's hint names a rebound submit key.
#[tokio::test]
async fn the_filter_hint_names_a_rebound_submit_key() {
    use crate::keys::load_str;
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    view.mode = Mode::Filter {
        field: TextField::new(),
    };
    let theme = Theme::default();
    let text = |keys: &Keys| {
        view.keys_line(keys, &theme)
            .map(|line| line.to_string())
            .unwrap_or_default()
    };
    assert_eq!(text(Keys::compiled()), "Enter apply \u{b7} Esc clear");
    let keys = load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n").expect("loads");
    assert_eq!(text(&keys), "Ctrl+t apply \u{b7} Esc clear");
}

/// The Browse hint leads with the other view (MOD-118 M2 D8), then the writes, then `go to`,
/// `filter` and the motion.
#[tokio::test]
async fn the_browse_hint_leads_with_the_view_then_the_writes() {
    let (snapshot, bench) = bench().await;
    let view = bench.view(snapshot);
    let line = view
        .keys_line(Keys::compiled(), &Theme::default())
        .expect("bound")
        .to_string();
    assert_eq!(
        line,
        "v graph \u{b7} a area \u{b7} N new \u{b7} e amend \u{b7} W withdraw \u{b7} Enter go to \u{b7} / filter \u{b7} j/k move \u{b7} h/l sub-tab"
    );
}

/// The priority field's hint and the withdraw form's name the keys in force.
#[test]
fn the_priority_and_withdraw_hints_name_the_keys_in_force() {
    let compiled = Keys::compiled();
    assert_eq!(
        compiled.hint(views::REQUIREMENTS_FORM, super::super::PRIORITY_HINT),
        "m/l priority"
    );
    assert_eq!(
        compiled.hint(views::REQUIREMENTS_WITHDRAW, super::super::WITHDRAW_HINT),
        "Enter next \u{b7} Esc cancel"
    );
}
