//! The `command_editor` topic of `skills`.

use super::*;

/// MOD-127 M3 T10: `n` opens the editor: a name, a description and a multi-line body (`Enter`
/// breaks the line), and `Ctrl+S` creates the command.
#[tokio::test]
async fn create_a_command_through_the_editor() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    let frame = harness.render();
    assert!(
        frame.contains("no commands"),
        "the empty state says so: {frame}"
    );
    harness.key("n");
    let frame = harness.render();
    assert!(titled(&frame, "new command"), "the editor's title: {frame}");
    type_text(&mut harness, "review");
    harness.key("tab");
    type_text(&mut harness, "Review the diff");
    harness.key("tab");
    type_text(&mut harness, "Read the diff.\nList each finding.");
    let frame = harness.render();
    assert!(
        frame.contains("Read the diff.") && frame.contains("List each finding."),
        "the body keeps its two lines: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(rows.len(), 1, "one command: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.name, "review");
    assert_eq!(row.description, "Review the diff");
    assert_eq!(row.body, "Read the diff.\nList each finding.");
    let frame = harness.render();
    assert!(notice(&frame).contains("created `review`"), "{frame}");
    assert!(
        titled(&frame, "/review"),
        "the editor closed on landing and the record shows: {frame}"
    );
    assert!(
        frame.contains("List each finding."),
        "the body is shown: {frame}"
    );
}

/// MOD-127 M3 T10: a blank body is refused on the editor, in the store's own sentence, before
/// anything is sent; a body typed in saves.
#[tokio::test]
async fn an_empty_body_is_refused_inline() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("n");
    type_text(&mut harness, "review");
    harness.key("tab");
    harness.key("tab");
    let frame = harness.render();
    assert!(
        frame.contains("a command needs a body"),
        "the refusal is on the editor: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(commands(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a command needs a body"),
        "the notice repeats it: {frame}"
    );
    type_text(&mut harness, "Read the diff.");
    let frame = harness.render();
    assert!(
        !frame.contains("a command needs a body"),
        "a body is no refusal: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter()
            .map(|row| (row.name.as_str(), row.body.as_str()))
            .collect::<Vec<_>>(),
        [("review", "Read the diff.")]
    );
}

/// MOD-127 M3 T10: the attachments pane over a command: an item-kind row writes a key of the
/// `command` kind; the activation cycles `always` and `off` and never `glob`; no pin, position or
/// glob is asked.
#[tokio::test]
async fn attach_a_command_at_item_kind_level() {
    let store = MemStore::demo();
    let command = add_command(&store, "review").await;
    let mut harness = open_platform_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} review"),
        "the pane's title: {frame}"
    );
    for label in ["global", "workspace Platform", "htui", "item kind ANA"] {
        assert!(frame.contains(label), "row `{label}`: {frame}");
    }
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach review \u{b7} htui item kind ANA"),
        "the form's title: {frame}"
    );
    assert!(
        !frame.contains("pin") && !frame.contains("globs") && !frame.contains("position"),
        "a command has no pin, position or globs: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "off"]) && !frame.contains("by glob"),
        "off after always: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "always"]) && !frame.contains("by glob"),
        "back to always, never by glob: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("the project rows");
    let row = rows
        .iter()
        .find(|row| row.item_kind_id == Some(ids::KIND_HTUI_ANA))
        .unwrap_or_else(|| panic!("the item-kind row: {rows:?}"));
    assert_eq!(row.target, BindingRef::Command(command));
    assert_eq!(
        (row.activation, row.pinned_version, row.position),
        (Activation::Always, None, 0)
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("attached to htui item kind ANA"),
        "{frame}"
    );
    assert!(
        line_with(&frame, "item kind ANA").contains("always"),
        "the row says always: {frame}"
    );
}

/// MOD-127 M3 T10: `d` asks first and names how many attachments the delete takes with it; any
/// other key keeps the command, `y` deletes it and them.
#[tokio::test]
async fn deleting_a_command_names_its_bindings() {
    let store = MemStore::demo();
    let command = add_command(&store, "review").await;
    let other = add_command(&store, "build").await;
    for key in [
        BindingKey::global(command),
        BindingKey::workspace(command, ids::WORKSPACE_PLATFORM),
        BindingKey::global(other),
    ] {
        set_binding(&store, key, None, BindingChange::Attach(always())).await;
    }
    let mut harness = open_platform_over(store.clone()).await;
    to_commands(&mut harness);
    // `build` sorts before `review`.
    harness.key("j");
    harness.key("d");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("delete `review`")
            && notice(&frame).contains("2 attachments here")
            && notice(&frame).contains("other workspaces or projects"),
        "the question names the count seen here and that others may exist: {frame}"
    );
    harness.key("n");
    harness.settle().await;
    assert_eq!(commands(&store).await.len(), 2, "any other key keeps it");
    assert!(notice(&harness.render()).contains("kept"));
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["build"]
    );
    let global = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global rows");
    assert_eq!(
        global.iter().map(|row| row.target).collect::<Vec<_>>(),
        [BindingRef::Command(other)],
        "only the other command's row is left"
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("deleted `review`") && notice(&frame).contains("2 attachments"),
        "{frame}"
    );
}

/// MOD-127 M3 T10: the list, and the record beside it: the description, then the body.
#[tokio::test]
async fn commands_view() {
    let store = MemStore::demo();
    add_command(&store, "review").await;
    add_command(&store, "build").await;
    let mut harness = open_over(store).await;
    to_commands(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "/build"), "{frame}");
    insta::assert_snapshot!("commands", frame);
    harness.key("j");
    let frame = harness.render();
    assert!(titled(&frame, "/review"), "{frame}");
    assert!(
        frame.contains("Run the review routine."),
        "the body: {frame}"
    );
}
