//! The `archive_pane` topic of `hierarchy`.

use super::*;

/// The `ArchiveRepo` one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn archived_request(emitted: &[Action]) -> (RepoId, Option<RepoId>) {
    match emitted {
        [Action::Store(StoreRequest::ArchiveRepo { id, successor, .. })] => (*id, *successor),
        other => panic!("one `ArchiveRepo`: {other:?}"),
    }
}

/// The id of `name` in `tree`'s first project.
#[track_caller]
fn repo_id(tree: &HierarchySnapshot, name: &str) -> RepoId {
    tree.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
        .repo
        .id
}

/// P21, MOD-106: `a` on the primary of several live repos opens the pane with the others as its
/// successor choice, oldest first; `j` moves it; `Enter` sends the chosen one.
#[tokio::test]
async fn a_on_the_primary_chooses_a_successor() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    assert_eq!(bench.key(&mut section, "a"), Handled::Consumed);
    assert!(
        bench.drained().is_empty(),
        "the pane opens; nothing is sent"
    );
    assert!(section.captures_input(), "the pane is a mode");
    insta::assert_snapshot!("archive_successor", bench.render_section(&section, 100));
    assert!(
        bench.key_hint(&section).contains("successor"),
        "{}",
        bench.key_hint(&section)
    );

    bench.key(&mut section, "j");
    let frame = bench.render_section(&section, 100);
    let chosen = frame
        .lines()
        .find(|line| line.contains('\u{25b8}'))
        .unwrap_or_else(|| panic!("a chosen successor: {frame}"));
    assert!(chosen.contains("gamma"), "{frame}");

    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "alpha"), Some(repo_id(&tree, "gamma")))
    );
}

/// P21: `Esc` closes the pane and sends nothing.
#[tokio::test]
async fn esc_closes_the_archive_pane() {
    let bench = SectionBench::new().await;
    let (mut section, _) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(bench.drained().is_empty(), "nothing is sent");
    assert!(!section.captures_input(), "back in Browse");
}

/// P21: `a` on a repo that is not the primary, or on the only repo, asks a plain confirm and
/// sends no successor.
#[tokio::test]
async fn a_on_a_non_primary_or_the_only_repo_is_a_plain_confirm() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "j");
    bench.key(&mut section, "a");
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains('\u{25b8}'), "no successor choice: {frame}");
    assert!(flat(&frame).contains("archive `beta`"), "{frame}");
    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "beta"), None)
    );

    let backend = demo();
    create_repo_of(&backend, "solo", Vcs::Git).await;
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    let mut section = picker_section(&bench, tree.clone(), Some(HOME));
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains('\u{25b8}'),
        "no successor to choose: {frame}"
    );
    insta::assert_snapshot!("archive_confirm", frame);
    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "solo"), None)
    );
}

/// P21: `a`, `e`, `p` and `b` on an archived row say so and send nothing.
#[tokio::test]
async fn keys_on_an_archived_row_are_refused_with_a_notice() {
    let bench = SectionBench::new().await;
    let tree = tree_with_a_folder_and_an_archived_repo(&demo()).await;
    let mut section = picker_section(&bench, tree, Some(HOME));
    // workspace, project, alpha, beta, docs, old.
    for _ in 0..5 {
        bench.key(&mut section, "j");
    }
    for key in ["a", "e", "p", "b"] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "{key}");
        assert!(bench.drained().is_empty(), "`{key}` sends nothing");
        assert!(!section.captures_input(), "`{key}` opens nothing");
        let frame = bench.render_section(&section, 100);
        assert!(
            flat(&frame).contains("`old` is archived"),
            "`{key}`'s notice: {frame}"
        );
    }
}

/// P21: `a` on a project row names the row it wants and opens nothing.
#[tokio::test]
async fn a_on_a_project_row_wants_a_repo_row() {
    let bench = SectionBench::new().await;
    let (mut section, _) = three_repos(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "a");
    assert!(bench.drained().is_empty());
    assert!(!section.captures_input());
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains("`a` wants a repo row"), "{frame}");
}

/// P21: the tree that answers the archive closes the pane; a refusal closes it too.
#[tokio::test]
async fn the_archive_reply_closes_the_pane() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    assert!(section.captures_input(), "open until the reply");
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(tree.clone()))),
    );
    assert!(!section.captures_input(), "the tree closed it");

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "archive_repo",
            message: "in use".to_owned(),
        },
    );
    assert!(!section.captures_input(), "a refusal closed it");
}

/// P21: the browse hint names `archive` after `memory`, past the 100-column cut-off, so the
/// `demo` snapshot's hint row does not move.
#[tokio::test]
async fn the_browse_hint_names_archive_after_memory() {
    let bench = SectionBench::new().await;
    let section = bench_over_demo(&bench).await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("m memory \u{b7} a archive"), "{hint}");
}
