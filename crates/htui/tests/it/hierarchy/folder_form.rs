//! The `folder_form` topic of `hierarchy`.

use super::*;

/// P21: the new-repo form gains a `kind` choice row after its fields, `git` by default, cycled by
/// the choice keys and named by the choice hint while the cursor is on it.
#[tokio::test]
async fn the_new_repo_form_has_a_kind_row() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_line(&frame, "kind"),
        field_line(&frame, "primary (y/n)").map(|line| line + 1),
        "the kind row follows the fields: {frame}"
    );
    assert_eq!(
        field_value(&frame, "kind").as_deref(),
        Some("\u{2039} git \u{203a}"),
        "{frame}"
    );
    for _ in 0..4 {
        assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    }
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains(" kind \u{b7} "),
        "the kind row's hint: {hint}"
    );
    assert!(!hint.contains(" mode "), "not `integrate`'s word: {hint}");
    for (key, word) in [("right", "folder"), ("right", "git"), ("left", "folder")] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed);
        let frame = bench.render_section(&section, 100);
        assert_eq!(
            field_value(&frame, "kind"),
            Some(format!("\u{2039} {word} \u{203a}")),
            "after `{key}`: {frame}"
        );
    }
    assert!(bench.drained().is_empty(), "a choice is not a write");
    insta::assert_snapshot!("editor_repo_folder", bench.render_section(&section, 100));
}

/// The `CreateRepo` one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn created_repo(emitted: &[Action]) -> (Option<String>, Option<String>, Vcs) {
    match emitted {
        [
            Action::Store(StoreRequest::CreateRepo {
                remote_url,
                default_branch,
                vcs,
                ..
            }),
        ] => (remote_url.clone(), default_branch.clone(), *vcs),
        other => panic!("one `CreateRepo`: {other:?}"),
    }
}

/// P21: a folder is created with no remote and no branch, whatever the branch field holds; a git
/// repo keeps its branch.
#[tokio::test]
async fn a_folder_is_sent_without_a_remote_or_a_branch() {
    let bench = SectionBench::new().await;
    let mut section = new_repo_on_kind(&bench, "notes").await;
    bench.key(&mut section, "right");
    bench.key(&mut section, "enter");
    assert_eq!(
        created_repo(&bench.drained()),
        (None, None, Vcs::Folder),
        "a folder carries no git field"
    );

    let mut section = new_repo_on_kind(&bench, "core").await;
    bench.key(&mut section, "enter");
    assert_eq!(
        created_repo(&bench.drained()),
        (None, Some("main".to_owned()), Vcs::Git)
    );
}

/// P21: a folder with a typed remote is refused by the form with the store's own sentence, and
/// nothing is sent.
#[tokio::test]
async fn a_folder_with_a_typed_remote_is_refused_by_the_form() {
    let bench = SectionBench::new().await;
    let mut section = new_repo_on_kind(&bench, "notes").await;
    bench.key(&mut section, "right");
    // Up to the `remote url` field: past `primary (y/n)`; a folder hides `default branch`.
    for _ in 0..2 {
        bench.key(&mut section, "up");
    }
    type_at(&bench, &mut section, "git@example.com:notes.git");
    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains(&folder_has_no_git_fields("notes")),
        "the refusal is the notice: {frame}"
    );
}
