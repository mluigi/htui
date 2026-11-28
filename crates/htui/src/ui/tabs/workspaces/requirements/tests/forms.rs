//! The `forms` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-115 M2 D7 (ported from the removed tab, MOD-118 M1 T5): the area form has no priority
/// and no choice field, so its stack has neither layer: its `?` box lists only keys that act
/// there, and `m`, `l` and `Space` are text in its code field.
#[tokio::test]
async fn the_area_form_box_lists_only_keys_that_act() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('a'));
    let stack = view.key_stack();
    assert_eq!(stack, views::AREA_FORM);
    let lines: Vec<String> = bench
        .keys
        .help_lines(stack, |_| false)
        .iter()
        .map(|line| line.text())
        .collect();
    assert_eq!(
        lines,
        [
            "Requirements: Tab/Down next field \u{b7} Shift+Tab/Up previous field",
            "Text field: Enter submit \u{b7} Esc cancel \u{b7} Left cursor left \u{b7} Right \
                 cursor right \u{b7} Home line start \u{b7} End line end \u{b7} Backspace \
                 delete back \u{b7} Del delete forward \u{b7} Up line up \u{b7} Down line down \
                 \u{b7} PgUp page up \u{b7} PgDn page down",
            "Form: Ctrl+s save",
            "Global: Ctrl+c quit",
        ]
    );
    for code in [KeyCode::Char('m'), KeyCode::Char('l'), KeyCode::Char(' ')] {
        assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
    }
    let Mode::NewArea(form) = &view.mode else {
        panic!("the area form is still open");
    };
    assert_eq!(form.code.text().unwrap_or_default(), "ml ");
}

/// An amend form kept open over a head withdrawn elsewhere refuses its save here.
#[tokio::test]
async fn an_amend_over_a_withdrawn_head_is_refused_here() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    amend(&bench, &mut view);
    let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
    bench.reply(
        &mut view,
        &StoreReply::RequirementsStale(Box::new(withdrawn)),
    );
    assert!(
        matches!(view.mode, Mode::Requirement(_)),
        "the amend keeps its text"
    );
    let _ = bench.emit.take();
    save(&bench, &mut view);
    assert!(requests(&bench.emit.take()).is_empty(), "nothing was sent");
    assert_eq!(
        view.notice,
        Some(Notice::Error(requirement_withdrawn("R-ENT-1")))
    );
}

/// The hedges name the save key in force; this stack binds no reload (D11), so a re-read that
/// failed names the sub-tab cycle, which reads again on the way back (R1 F8).
#[test]
fn a_rebound_save_key_is_named_by_a_requirements_hedge() {
    use super::super::{landed_unread, requirement_changed_elsewhere};
    use crate::keys::{Act, load_str};
    let keys = load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("loads");
    let save = keys.label(views::REQUIREMENTS_FORM, Act::FormSave);
    assert_eq!(save.as_deref(), Some("F2"));
    assert!(requirement_changed_elsewhere(4, save.as_deref()).ends_with("F2 saves over it"));
    assert_eq!(
        landed_unread("saved", "gone", None),
        "saved \u{2014} the re-read failed: gone"
    );
    assert_eq!(
        landed_unread("saved", "gone", Some("]")),
        "saved \u{2014} the re-read failed, switch sub-tab (]) and back to re-read: gone"
    );
    assert_eq!(
        Keys::compiled().label(views::WORKSPACES_REQUIREMENTS, Act::Reload),
        None
    );
    assert_eq!(
        Keys::compiled()
            .label(views::WORKSPACES_REQUIREMENTS, Act::PaneNextSubtab)
            .as_deref(),
        Some("l")
    );
}
