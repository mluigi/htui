//! The `adoption` topic of `secrets_settings`.

use super::*;

#[tokio::test]
async fn a_hierarchy_reply_refreshes_rows_but_is_never_taken_as_the_scope_write() {
    let store = MemStore::demo();
    let (bench, mut section, _) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Enter");
    let _ = requests(&bench);

    // Another writer's tree, through the plain read and the stale reply.
    store.set_project_secret_columns(
        ids::PROJECT_VULKAN,
        Some(INFISICAL),
        Some(
            &SecretScope::new("p-other", "prod", "/")
                .expect("valid")
                .to_column(),
        ),
    );
    let other = refreshed(&store).await;
    bench.reply(&mut section, &tree_reply(&other));
    bench.reply(
        &mut section,
        &StoreReply::HierarchyStale(Box::new(other.clone())),
    );

    assert!(
        section.captures_input(),
        "the form is still open: not its write's answer"
    );
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("p-other"), "the rows were refreshed: {shown}");
    assert!(!flat.contains("scope saved"), "{shown}");
    bench.key(&mut section, "Enter");
    assert!(bench.drained().is_empty(), "still busy");
}

/// MOD-147 D6: a join's answer (`HierarchyJoined`) carries the tree, which the section adopts
/// passively like any other hierarchy reply.
#[tokio::test]
async fn a_joined_reply_is_adopted_passively() {
    let (bench, mut section, tree) = loaded(configured()).await;
    let mut joined = tree.clone();
    joined.projects[0].project.slug = "vulkan-joined".to_owned();
    bench.reply(
        &mut section,
        &StoreReply::HierarchyJoined {
            tree: Box::new(joined),
            project: "vulkan-joined".to_owned(),
            shared_prefixes: vec!["FEAT".to_owned()],
        },
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains("vulkan-joined"), "{shown}");
    assert!(bench.drained().is_empty(), "adopted passively: {shown}");
}

/// MOD-145 review A-L2: a path write's answer (`HierarchyPathSet`) carries the tree, which the
/// section adopts passively like any other hierarchy reply.
#[tokio::test]
async fn a_path_set_reply_is_adopted_passively() {
    let (bench, mut section, tree) = loaded(configured()).await;
    let mut set = tree.clone();
    set.projects[0].project.slug = "vulkan-path-set".to_owned();
    bench.reply(
        &mut section,
        &StoreReply::HierarchyPathSet {
            tree: Box::new(set),
            hint: None,
        },
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains("vulkan-path-set"), "{shown}");
    assert!(bench.drained().is_empty(), "adopted passively: {shown}");
}

#[tokio::test]
async fn a_tree_of_another_workspace_is_not_adopted() {
    let (bench, mut section, tree) = loaded(configured()).await;
    let mut elsewhere = tree.clone();
    elsewhere.workspace.id = htui_core::model::WorkspaceId::new();
    elsewhere.projects[0].project.slug = "somewhere-else".to_owned();
    bench.reply(&mut section, &tree_reply(&elsewhere));
    let shown = frame(&bench, &section);
    assert!(shown.contains("vulkan-tutorials"), "{shown}");
    assert!(!shown.contains("somewhere-else"), "{shown}");
}

#[tokio::test]
async fn the_hierarchy_section_adopts_a_scope_write_tree_without_its_attribution() {
    let bench = SectionBench::new().await;
    let mut hierarchy_section = HierarchySection::new();
    let tree = graphics(&MemStore::demo()).await;
    bench.reply(&mut hierarchy_section, &tree_reply(&tree));
    let _ = bench.drained();

    let mut renamed = tree.clone();
    renamed.projects[0].project.name = "Vulkan Renamed".to_owned();
    for outcome in [ScopeWrite::Stale, ScopeWrite::Applied] {
        bench.reply(
            &mut hierarchy_section,
            &scope_written(ids::PROJECT_VULKAN, &renamed, outcome),
        );
        assert!(bench.drained().is_empty(), "{outcome:?}: nothing emitted");
        let shown = bench.render_section(&hierarchy_section, 100);
        assert!(!shown.contains("reloaded; press p again"), "{shown}");
        assert!(
            shown.contains("Vulkan Renamed"),
            "the tree is adopted: {shown}"
        );
    }
}

#[tokio::test]
async fn a_scope_change_drops_an_open_form_and_the_project_rows() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    assert!(section.captures_input());

    section.on_scope_change(&Scope {
        workspace_id: htui_core::model::WorkspaceId::new(),
        project_ids: Vec::new(),
    });
    assert!(!section.captures_input(), "the form went with the scope");
    let shown = frame(&bench, &section);
    assert!(!shown.contains("vulkan-tutorials"), "{shown}");
    assert!(
        shown.contains("no workspace: project scopes need one"),
        "{shown}"
    );
    assert!(
        shown.contains(STORED_URL),
        "the keyring rows survive: {shown}"
    );
}

#[tokio::test]
async fn the_section_debug_holds_no_typed_text() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    let printed = format!("{section:?}");
    assert!(
        !printed.contains(CLIENT_ID) && !printed.contains(SECRET),
        "{printed}"
    );
    bench.key(&mut section, "Esc");

    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, URL_WITH_PASSWORD);
    let printed = format!("{section:?}");
    assert!(!printed.contains("hunter2"), "{printed}");
    bench.key(&mut section, "Esc");

    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-typed-scope");
    let printed = format!("{section:?}");
    assert!(!printed.contains("p-typed-scope"), "{printed}");
}
