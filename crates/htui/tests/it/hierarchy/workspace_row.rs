//! The `workspace_row` topic of `hierarchy`.

use super::*;

// ---- MOD-147 M3 T2: the scope row in the tree, the folder line (D11, D12) ----

/// MOD-147 M3 D11: the tree carries the workspace's scope row beside its projects, for the
/// Secrets section's workspace row, and still never lists it as a project.
#[tokio::test]
async fn the_tree_carries_the_scope_row() {
    let tree = tree(serve(&demo(), &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let scope_row = tree.scope_row.as_ref().expect("Graphics has a scope row");
    assert_eq!(scope_row.id, ids::PROJECT_SCOPE_GRAPHICS);
    assert_eq!(scope_row.slug, "@graphics");
    assert_eq!(scope_row.owner_workspace_id, Some(ids::WORKSPACE_GRAPHICS));
    assert!(
        tree.projects
            .iter()
            .all(|entry| entry.project.id != ids::PROJECT_SCOPE_GRAPHICS),
        "the scope row is not a project of the tree"
    );
}

/// The section over `tree`, with `$HOME` fixed at `home`.
fn folder_section(
    bench: &SectionBench,
    tree: &HierarchySnapshot,
    home: Option<&str>,
) -> HierarchySection {
    let mut section = HierarchySection::new().with_home(home);
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(tree.clone()))),
    );
    let _ = bench.drained();
    section
}

/// The workspace row's text: the first drawn line naming the workspace.
fn workspace_line(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.contains("Graphics (graphics)"))
        .map(|line| {
            line.trim_matches(|c: char| c == '\u{2502}' || c.is_whitespace())
                .to_owned()
        })
        .unwrap_or_else(|| panic!("no workspace row in {frame}"))
}

/// MOD-147 M3 D12: with no row for this box the workspace row shows the default folder under
/// `$HOME`, written `~/…`, and says it is the default.
#[tokio::test]
async fn the_workspace_row_shows_the_default_folder_on_this_box() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    let section = folder_section(&bench, &opened, Some("/home/u"));

    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with(
            "Graphics (graphics) \u{2014} folder on this box: ~/workspaces/graphics (default)"
        ),
        "{line}"
    );
}

/// A stored root is the folder, without `(default)`; one under `$HOME` is written `~/…`.
#[tokio::test]
async fn a_stored_root_drops_the_default_mark() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;

    let section = folder_section(
        &bench,
        &with_root(opened.clone(), "/srv/graphics"),
        Some("/home/u"),
    );
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with("folder on this box: /srv/graphics"),
        "{line}"
    );

    let section = folder_section(&bench, &with_root(opened, "/home/u/art"), Some("/home/u"));
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(line.ends_with("folder on this box: ~/art"), "{line}");
}

/// Without `$HOME` and without a row there is no folder to name: `unset`; a row still is one.
#[tokio::test]
async fn no_home_and_no_row_is_unset() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;

    let section = folder_section(&bench, &opened, None);
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(line.ends_with("folder on this box: unset"), "{line}");

    let section = folder_section(&bench, &with_root(opened, "/srv/graphics"), None);
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with("folder on this box: /srv/graphics"),
        "{line}"
    );
}

/// A slug that is not one plain name has no default folder (MOD-147 M1 R1): `unset`.
#[tokio::test]
async fn a_slug_that_is_not_one_name_is_unset() {
    let bench = SectionBench::new().await;
    let mut opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    opened.workspace.slug = "art/graphics".to_owned();
    let section = folder_section(&bench, &opened, Some("/home/u"));

    let frame = bench.render_section(&section, 100);
    let line = frame
        .lines()
        .find(|line| line.contains("Graphics (art/graphics)"))
        .unwrap_or_else(|| panic!("no workspace row in {frame}"));
    assert!(line.contains("folder on this box: unset"), "{line}");
    assert!(!line.contains("(default)"), "{line}");
}

// ---- MOD-116 M3 T5: the workspace row is read only here (D17) ----

/// MOD-116 M3 D17: `e`, `b` and `d` on the workspace row name the Workspaces tab's keys, and ask
/// and open nothing; `N` is no key of this section any more. The words follow the tab's keys in
/// force: rebound, the new chord; unbound, where to go.
#[tokio::test]
async fn e_b_and_d_on_the_workspace_row_name_the_workspaces_tab() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    for (key, said) in [
        ("e", "`e` on the Workspaces tab edits the workspace"),
        ("b", "`e` on the Workspaces tab sets its folder"),
        ("d", "`d` on the Workspaces tab deletes it"),
    ] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "`{key}`");
        assert!(bench.drained().is_empty(), "`{key}` asks nothing");
        assert!(!section.captures_input(), "`{key}` opens nothing");
        let frame = bench.render_section(&section, 100);
        assert!(frame.contains(said), "`{key}`: {frame}");
    }
    assert_eq!(
        bench.key(&mut section, "N"),
        Handled::Pass,
        "`N` is not bound here"
    );
    assert!(!section.captures_input(), "`N` opens nothing");
    assert!(bench.drained().is_empty(), "`N` asks nothing");
    assert!(
        !bench.key_hint(&section).contains("workspace"),
        "the hint offers no workspace verb: {}",
        bench.key_hint(&section)
    );

    let bench = SectionBench::new()
        .await
        .with_keys(keys_from("[workspaces]\nedit = \"E\"\ndelete = []\n"));
    let mut section = bench_over_demo(&bench).await;
    for (key, said) in [
        ("e", "`E` on the Workspaces tab edits the workspace"),
        ("b", "`E` on the Workspaces tab sets its folder"),
        ("d", "delete the workspace on the Workspaces tab"),
    ] {
        bench.key(&mut section, key);
        let frame = bench.render_section(&section, 100);
        assert!(frame.contains(said), "`{key}`: {frame}");
    }
}

/// MOD-116 M3 D17: `n` on the workspace row still opens the bare project editor, and `Enter` asks
/// for the project in the scope's workspace.
#[tokio::test]
async fn n_on_the_workspace_row_still_creates_a_project() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "n");
    assert!(section.captures_input(), "the project editor is open");
    type_at(&bench, &mut section, "shaders");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "Shaders");
    bench.key(&mut section, "enter");

    let emitted = bench.drained();
    let [
        Action::Store(StoreRequest::CreateProject {
            workspace,
            slug,
            name,
            description,
        }),
    ] = emitted.as_slice()
    else {
        panic!("`Enter` is one `CreateProject`: {emitted:?}");
    };
    assert_eq!(*workspace, ids::WORKSPACE_GRAPHICS);
    assert_eq!((slug.as_str(), name.as_str()), ("shaders", "Shaders"));
    assert_eq!(description, "");
}
