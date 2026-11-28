//! The `refusals` topic of `tests`.
#![cfg(test)]

use super::*;

/// Typing the filter reads nothing and leaves the cursor; `Enter` re-selects onto a visible
/// row with one read.
#[tokio::test]
async fn a_keystroke_in_the_filter_sends_no_request() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('/'));
    bench.typed(&mut view, "sto");
    assert_eq!(view.filter, "sto");
    assert!(bench.emit.take().is_empty(), "no keystroke sent anything");
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));

    bench.key(&mut view, KeyCode::Enter);
    let actions = bench.emit.take();
    assert!(
        matches!(
            requests(&actions).as_slice(),
            [StoreRequest::RequirementDetail(id)] if *id == ids::REQ_STO_1
        ),
        "{actions:?}"
    );
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
    assert!(matches!(view.mode, Mode::Browse));
}

#[tokio::test]
async fn write_keys_are_refused_offline_without_a_request() {
    let (mut snapshot, bench) = bench().await;
    snapshot.writable = false;
    let mut view = bench.view(snapshot);
    for code in ['a', 'e', 'W'] {
        assert_eq!(bench.key(&mut view, KeyCode::Char(code)), Handled::Consumed);
        let actions = bench.emit.take();
        assert!(requests(&actions).is_empty(), "`{code}` sent {actions:?}");
        assert_eq!(errors(&actions), vec![DATABASE_UNREACHABLE], "`{code}`");
        assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
    }
}

#[tokio::test]
async fn a_non_maintainer_write_key_says_so_and_sends_nothing() {
    let (mut snapshot, bench) = bench().await;
    for entry in &mut snapshot.projects {
        entry.maintainer = entry.project_id != ids::PROJECT_HTUI;
    }
    let mut view = bench.view(snapshot);
    for code in ['a', 'e', 'W'] {
        bench.key(&mut view, KeyCode::Char(code));
        let actions = bench.emit.take();
        assert!(requests(&actions).is_empty(), "`{code}` sent {actions:?}");
        let expected = not_the_maintainer("htui");
        assert_eq!(errors(&actions), vec![expected.as_str()], "`{code}`");
        assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
    }
    assert!(!view.writes_allowed(), "the hint dims the write words");
}

/// D12: the scope row's gate names its slug, `@platform`, as the worker does.
#[tokio::test]
async fn the_scope_row_s_gate_names_its_slug() {
    let (mut snapshot, bench) = bench().await;
    if let Some(entry) = snapshot.workspace.as_mut() {
        entry.maintainer = false;
    }
    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Workspace);
    view.selected = Some(Row::Requirement(ids::REQ_PLT_1));
    bench.key(&mut view, KeyCode::Char('e'));
    let actions = bench.emit.take();
    let expected = not_the_maintainer("@platform");
    assert_eq!(errors(&actions), vec![expected.as_str()]);
}

/// Each mode resolves through its own stack. A form captures `q`, digits and `Tab`, and `Esc`
/// brings the sub-tab's stack back with nothing sent.
#[tokio::test]
async fn key_stack_follows_the_mode() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);
    assert_eq!(bench.key(&mut view, KeyCode::Char('q')), Handled::Pass);
    assert_eq!(bench.key(&mut view, KeyCode::Char('3')), Handled::Pass);
    assert_eq!(
        bench.key(&mut view, KeyCode::Char('o')),
        Handled::Pass,
        "the workspace verbs are the tab's"
    );

    bench.key(&mut view, KeyCode::Char('/'));
    assert_eq!(view.key_stack(), views::CAPTURE, "the filter is open");
    bench.key(&mut view, KeyCode::Esc);
    assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

    bench.key(&mut view, KeyCode::Char('e'));
    assert_eq!(view.key_stack(), views::REQUIREMENTS_FORM);
    for code in [KeyCode::Char('q'), KeyCode::Char('3'), KeyCode::Tab] {
        assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
    }
    bench.key(&mut view, KeyCode::Esc);
    assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

    // MOD-118 M3: the new-requirement modal holds every key but the chords it passes.
    bench.key(&mut view, KeyCode::Char('n'));
    assert_eq!(view.key_stack(), views::COMPOSE_DESCRIBE);
    for code in [KeyCode::Char('q'), KeyCode::Char('3'), KeyCode::Tab] {
        assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
    }
    assert_eq!(
        bench.key(&mut view, KeyCode::F(1)),
        Handled::Pass,
        "`F1` passes"
    );
    bench.key(&mut view, KeyCode::Esc);
    assert_eq!(view.key_stack(), views::COMPOSE_DISCARD, "`q3` was typed");
    bench.key(&mut view, KeyCode::Char('y'));
    assert!(!view.composing());
    assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

    bench.key(&mut view, KeyCode::Char('W'));
    assert_eq!(view.key_stack(), views::REQUIREMENTS_WITHDRAW);
    bench.key(&mut view, KeyCode::Esc);
    assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);
    assert!(bench.emit.take().is_empty(), "and nothing was sent");
}

/// The style the Browse hint draws the four write words in.
fn write_words_style(view: &RequirementsView, theme: &Theme) -> Style {
    let writes = Keys::compiled().hint(views::WORKSPACES_REQUIREMENTS, HINT_WRITES);
    view.keys_line(Keys::compiled(), theme)
        .expect("the defaults bind the keys")
        .spans
        .iter()
        .find(|span| span.content == writes)
        .expect("the hint names the write keys")
        .style
}

/// The write words are dim offline and on an owner this user does not maintain.
#[tokio::test]
async fn the_hint_dims_the_write_words_where_a_write_is_refused() {
    let (snapshot, bench) = bench().await;
    let theme = Theme::default();
    assert_eq!(
        write_words_style(&bench.view(snapshot.clone()), &theme),
        theme.base
    );

    let mut offline = snapshot.clone();
    offline.writable = false;
    assert_eq!(write_words_style(&bench.view(offline), &theme), theme.dim);

    let mut stranger = snapshot;
    for entry in &mut stranger.projects {
        entry.maintainer = false;
    }
    assert_eq!(write_words_style(&bench.view(stranger), &theme), theme.dim);
}
