//! The `deletes` topic of `skills`.

use super::*;

// --- MOD-127 M3 R2: a delete in flight and an editor on another record ---------------------------

/// The cursor is on the first record: `d`, `y` sends its delete; before it is answered, `j` and
/// `e` open the editor on the second, `Tab` moves to its description and `qq9` is typed. Then the
/// delete's answer lands (or, `stale`, finds the record already gone). Returns the frame after.
async fn delete_then_edit_another(harness: &mut Harness) -> String {
    harness.key("d");
    harness.key("y");
    harness.key("j");
    harness.key("e");
    harness.key("tab");
    type_text(harness, "qq9");
    harness.settle().await;
    harness.render()
}

/// What an editor left open over another record shows: its own title and the text typed.
fn assert_editor_kept(frame: &str) {
    assert!(
        frame.contains("\u{b7} edit"),
        "the other record's editor is still open: {frame}"
    );
    assert!(frame.contains("qq9"), "its typed text survives: {frame}");
}

/// MOD-127 M3 R2 (M2): `build`'s delete lands while the editor is open on `review`: the editor
/// and its text stay, and the notice names the delete; a save then writes `review`.
#[tokio::test]
async fn a_landing_delete_leaves_another_commands_editor_open() {
    let store = MemStore::demo();
    add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["review"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): `build` was deleted elsewhere, so its delete answers stale while the
/// editor is open on `review`: the editor and its text stay, and the notice says it was gone.
#[tokio::test]
async fn a_stale_delete_leaves_another_commands_editor_open() {
    let store = MemStore::demo();
    let build = add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    store
        .delete_command(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): `build`'s delete lands while the attachments pane is open on `review`:
/// the pane stays.
#[tokio::test]
async fn a_landing_delete_leaves_another_commands_pane_open() {
    let store = MemStore::demo();
    add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("d");
    harness.key("y");
    harness.key("j");
    harness.key("a");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} review"),
        "the pane on `review` stays: {frame}"
    );
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
}

/// MOD-127 M3 R2 (M2): as for a command, `build`'s delete lands while the form is open on
/// `docs`.
#[tokio::test]
async fn a_landing_delete_leaves_another_presets_form_open() {
    let store = MemStore::demo();
    add_env_preset(&store, "build").await;
    add_env_preset(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["docs"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): as for a command, a stale delete of `build` leaves the form on `docs`.
#[tokio::test]
async fn a_stale_delete_leaves_another_presets_form_open() {
    let store = MemStore::demo();
    let build = add_env_preset(&store, "build").await;
    add_env_preset(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    store
        .delete_env_preset(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
}

/// MOD-127 M3 R2 (M2): as for a command, `build`'s delete lands while the form is open on
/// `docs`.
#[tokio::test]
async fn a_landing_delete_leaves_another_servers_form_open() {
    let store = MemStore::demo();
    add_server(&store, "build").await;
    add_server(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = servers(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["docs"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): as for a command, a stale delete of `build` leaves the form on `docs`.
#[tokio::test]
async fn a_stale_delete_leaves_another_servers_form_open() {
    let store = MemStore::demo();
    let build = add_server(&store, "build").await;
    add_server(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    store
        .delete_mcp_server(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
}
