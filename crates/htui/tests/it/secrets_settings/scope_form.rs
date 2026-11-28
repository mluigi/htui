//! The `scope_form` topic of `secrets_settings`.

use super::*;

#[tokio::test]
async fn e_on_a_project_opens_the_scope_form_prefilled() {
    // A scoped project: its column's three fields.
    let (bench, mut section, _) = loaded_over(&scoped_store(), configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    assert!(section.captures_input());
    let shown = frame(&bench, &section);
    for expected in ["project ID p-graphics", "environment dev", "path /app"] {
        let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains(expected), "`{expected}` in {shown}");
    }

    // An unscoped one: blank, path `/`.
    let (bench, mut section, tree) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p1");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Enter");
    let (id, expected, scope) = the_scope_write(&requests(&bench));
    assert_eq!(id, ids::PROJECT_VULKAN);
    assert_eq!(expected, row_in(&tree, ids::PROJECT_VULKAN).updated_at);
    assert_eq!(
        scope,
        Some(SecretScope::new("p1", "dev", "/").expect("valid"))
    );
}

#[tokio::test]
async fn a_refused_scope_emits_nothing_and_names_the_field() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p1");
    // Environment left empty.
    bench.key(&mut section, "Enter");
    assert!(bench.drained().is_empty());
    assert!(section.captures_input(), "the form is kept");
    let shown = frame(&bench, &section);
    assert!(shown.contains("empty environment"), "{shown}");
}

#[tokio::test]
async fn enter_on_the_scope_form_sends_the_write_with_the_token_and_stays_open() {
    let (bench, mut section, tree) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "app");
    bench.key(&mut section, "Enter");

    let (id, expected, scope) = the_scope_write(&requests(&bench));
    assert_eq!(id, ids::PROJECT_VULKAN);
    assert_eq!(expected, row_in(&tree, ids::PROJECT_VULKAN).updated_at);
    assert_eq!(scope, Some(a_scope()));
    assert!(
        section.captures_input(),
        "the form stays open until the reply"
    );

    bench.key(&mut section, "Enter");
    assert!(
        bench.drained().is_empty(),
        "a second Enter while busy is refused"
    );
}

#[tokio::test]
async fn its_own_applied_write_closes_the_form_and_says_so() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let (bench, mut section, _) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "app");
    bench.key(&mut section, "Enter");
    let request = requests(&bench).pop().expect("the write");
    let reply = serve(&backend, &request).await;
    assert!(matches!(
        reply,
        StoreReply::SecretScopeWritten {
            outcome: ScopeWrite::Applied,
            ..
        }
    ));

    bench.reply(&mut section, &reply);
    assert!(!section.captures_input(), "closed");
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("scope saved"), "{shown}");
    assert!(
        flat.contains("infisical \u{b7} p-graphics \u{b7} dev \u{b7} /app"),
        "the row is the written tree's: {shown}"
    );
}

#[tokio::test]
async fn a_stale_scope_write_keeps_the_text_and_takes_the_new_token() {
    let store = MemStore::demo();
    let (bench, mut section, _) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Enter");
    let (_, first, _) = the_scope_write(&requests(&bench));

    // Someone else moves the row.
    let row = stored(&store, ids::PROJECT_VULKAN).await;
    store
        .update_project(
            ids::PROJECT_VULKAN,
            row.updated_at,
            htui_core::model::ProjectPatch {
                name: Some("Vulkan Elsewhere".to_owned()),
                ..htui_core::model::ProjectPatch::default()
            },
        )
        .await
        .expect("the store writes");
    let current = refreshed(&store).await;
    bench.reply(
        &mut section,
        &scope_written(ids::PROJECT_VULKAN, &current, ScopeWrite::Stale),
    );

    assert!(section.captures_input(), "the form is kept");
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("changed elsewhere since you opened it"),
        "{shown}"
    );
    assert!(flat.contains("p-graphics"), "the text is kept: {shown}");

    bench.key(&mut section, "Enter");
    let (_, second, _) = the_scope_write(&requests(&bench));
    assert_ne!(first, second);
    assert_eq!(second, row_in(&current, ids::PROJECT_VULKAN).updated_at);
}

#[tokio::test]
async fn a_stale_clear_says_nothing_was_written() {
    let store = scoped_store();
    let (bench, mut section, tree) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &scope_written(ids::PROJECT_VULKAN, &tree, ScopeWrite::Stale),
    );
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("changed elsewhere; nothing was written"),
        "{shown}"
    );
}

#[tokio::test]
async fn c_on_a_scoped_project_asks_then_sends_scope_none() {
    let (bench, mut section, tree) = loaded_over(&scoped_store(), configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "c");
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("Remove `vulkan-tutorials`'s secret scope?"),
        "{shown}"
    );
    bench.key(&mut section, "n");
    assert!(bench.drained().is_empty());

    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    let (id, expected, scope) = the_scope_write(&requests(&bench));
    assert_eq!(id, ids::PROJECT_VULKAN);
    assert_eq!(expected, row_in(&tree, ids::PROJECT_VULKAN).updated_at);
    assert_eq!(scope, None);

    // A project with no provider has nothing to clear.
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "c");
    assert!(bench.drained().is_empty());
    assert!(frame(&bench, &section).contains("this project has no secret scope to clear"));
}
