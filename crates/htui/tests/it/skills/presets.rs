//! The `presets` topic of `skills`.

use super::*;

/// MOD-127 M3 R2 (L1): an entry is a line, so a value with a space saves whole; two entries on
/// one line are refused naming the line, and nothing is written.
#[tokio::test]
async fn a_preset_value_keeps_its_spaces() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "greet");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "GREETING=hello world LOG=info");
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("line 1 holds more than one entry"),
        "{frame}"
    );
    for _ in 0.." LOG=info".len() {
        harness.key("backspace");
    }
    harness.key("enter");
    type_text(&mut harness, "\nLOG=info");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "one preset: {rows:?}");
    assert_eq!(
        rows[0].entries,
        vec![
            (
                "GREETING".to_owned(),
                EnvValue::Literal("hello world".to_owned())
            ),
            ("LOG".to_owned(), EnvValue::Literal("info".to_owned())),
        ],
        "a blank line is skipped"
    );
    let frame = harness.render();
    assert!(
        frame.contains("GREETING=hello world"),
        "the record shows the line as typed: {frame}"
    );
}

/// MOD-127 M3 R2 (repair): a preset whose value holds a later `NAME=` word opens with the value in
/// double quotes and saves back unchanged; typed bare, such a line is refused as two entries.
#[tokio::test]
async fn a_preset_value_holding_a_name_word_opens_and_saves() {
    let store = MemStore::demo();
    let entries = vec![(
        "PGOPTIONS".to_owned(),
        EnvValue::Literal("-c search_path=foo".to_owned()),
    )];
    store
        .create_env_preset(NewEnvPreset {
            id: EnvPresetId::new(),
            name: "pg".to_owned(),
            description: "the pg settings".to_owned(),
            entries: entries.clone(),
            created_by: ids::USER,
        })
        .await
        .expect("the env preset write");
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("e");
    let frame = harness.render();
    assert!(
        frame.contains("PGOPTIONS=\"-c search_path=foo\""),
        "the editor shows the value quoted: {frame}"
    );
    harness.key("tab");
    type_text(&mut harness, "qq9");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !notice(&frame).contains("more than one entry"),
        "the unchanged entries save: {frame}"
    );
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0].description.contains("qq9"),
        "the save landed: {rows:?}"
    );
    assert_eq!(rows[0].entries, entries, "the value reads back the same");
}

/// MOD-127 M3 T11: `n` opens the form: a name, a description and the entries, one `NAME=value`
/// per line (`Enter` breaks the line), `NAME=@SECRET` a secret reference and `@@` a literal `@`;
/// `Ctrl+S` creates the preset.
#[tokio::test]
async fn create_a_preset_through_the_form() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    let frame = harness.render();
    assert!(
        frame.contains("no env presets"),
        "the empty state says so: {frame}"
    );
    harness.key("n");
    let frame = harness.render();
    assert!(
        titled(&frame, "new env preset"),
        "the form's title: {frame}"
    );
    type_text(&mut harness, "docs");
    harness.key("tab");
    type_text(&mut harness, "Docs site settings");
    harness.key("tab");
    type_text(
        &mut harness,
        "LOG_LEVEL=info\nDOCS_KEY=@DOCS_API_KEY\nMAIL=@@home",
    );
    let frame = harness.render();
    assert!(
        frame.contains("LOG_LEVEL=info") && frame.contains("DOCS_KEY=@DOCS_API_KEY"),
        "the entries keep their lines: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "one preset: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.name, "docs");
    assert_eq!(row.description, "Docs site settings");
    assert_eq!(
        row.entries,
        vec![
            ("LOG_LEVEL".to_owned(), EnvValue::Literal("info".to_owned())),
            (
                "DOCS_KEY".to_owned(),
                EnvValue::Secret("DOCS_API_KEY".to_owned())
            ),
            ("MAIL".to_owned(), EnvValue::Literal("@home".to_owned())),
        ]
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("created `docs`"), "{frame}");
    assert!(
        titled(&frame, "docs"),
        "the form closed on landing and the record shows: {frame}"
    );
    assert!(
        frame.contains("DOCS_KEY=@DOCS_API_KEY") && frame.contains("MAIL=@@home"),
        "the entries are shown in the form's syntax: {frame}"
    );
}

/// MOD-127 M3 T11: a literal value under a key that looks secret is refused on the form, in the
/// store's own sentence and without the value, before anything is sent; the key as a secret
/// reference saves. (M2 T8's `a_literal_secret_is_refused_inline` holds the server form's.)
#[tokio::test]
async fn a_literal_secret_is_refused_inline_in_a_preset() {
    const VALUE: &str = "sentinel-value-0451";
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "docs");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, &format!("API_TOKEN={VALUE}"));
    let refusal = "the env `API_TOKEN` looks like a secret";
    let frame = harness.render();
    assert!(
        frame.contains(refusal),
        "the refusal is on the form: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains(refusal) && !notice(&frame).contains(VALUE),
        "the notice repeats it, never the value: {frame}"
    );
    for _ in 0..VALUE.len() {
        harness.key("backspace");
    }
    type_text(&mut harness, "@API_TOKEN");
    let frame = harness.render();
    assert!(
        !frame.contains(refusal),
        "a reference is no refusal: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].entries,
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("API_TOKEN".to_owned())
        )]
    );
}

/// MOD-127 M3 T11: a key under htui's reserved prefix is refused on the form, whatever its case,
/// in the store's own sentence; nothing is sent.
#[tokio::test]
async fn a_reserved_prefix_key_is_refused_inline() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "docs");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "LOG_LEVEL=info\nhtui_mode=fast");
    let refusal = "starts with the reserved prefix `HTUI_`";
    let frame = harness.render();
    assert!(
        frame.contains("env name `htui_mode` starts with the reserved"),
        "the refusal is on the form: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    assert!(
        notice(&harness.render()).contains(refusal),
        "the notice repeats it"
    );
}

/// MOD-127 M3 T11: the attachments pane over a preset: the workspace row writes a key of the
/// `env_preset` kind; the activation cycles `always` and `off` and never `glob`; no pin,
/// position or glob is asked.
#[tokio::test]
async fn attach_a_preset_at_workspace_level() {
    let store = MemStore::demo();
    let preset = add_env_preset(&store, "docs").await;
    let mut harness = open_platform_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} docs"),
        "the pane's title: {frame}"
    );
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach docs \u{b7} workspace Platform"),
        "the form's title: {frame}"
    );
    assert!(
        !frame.contains("pin") && !frame.contains("globs") && !frame.contains("position"),
        "a preset has no pin, position or globs: {frame}"
    );
    assert!(
        frame.contains("an attached env preset is set in every step"),
        "the form says what an attachment does: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "off"]) && !frame.contains("by glob"),
        "off after always: {frame}"
    );
    harness.key("space");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the workspace rows");
    let row = rows
        .iter()
        .find(|row| row.target == BindingRef::EnvPreset(preset))
        .unwrap_or_else(|| panic!("the preset's row: {rows:?}"));
    assert_eq!(
        (row.activation, row.pinned_version, row.position),
        (Activation::Always, None, 0)
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("attached to workspace Platform"),
        "{frame}"
    );
    assert!(
        line_with(&frame, "workspace Platform").contains("always"),
        "the row says always: {frame}"
    );
}

/// MOD-127 M3 T11: `d` asks first and names how many attachments the delete takes with it; any
/// other key keeps the preset, `y` deletes it and them.
#[tokio::test]
async fn deleting_a_preset_names_its_bindings() {
    let store = MemStore::demo();
    let preset = add_env_preset(&store, "docs").await;
    let other = add_env_preset(&store, "build").await;
    for key in [
        BindingKey::global(preset),
        BindingKey::workspace(preset, ids::WORKSPACE_PLATFORM),
        BindingKey::global(other),
    ] {
        set_binding(&store, key, None, BindingChange::Attach(always())).await;
    }
    let mut harness = open_platform_over(store.clone()).await;
    to_env_presets(&mut harness);
    // `build` sorts before `docs`.
    harness.key("j");
    harness.key("d");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("delete `docs`")
            && notice(&frame).contains("2 attachments here")
            && notice(&frame).contains("other workspaces or projects"),
        "the question names the count seen here and that others may exist: {frame}"
    );
    harness.key("n");
    harness.settle().await;
    assert_eq!(env_presets(&store).await.len(), 2, "any other key keeps it");
    assert!(notice(&harness.render()).contains("kept"));
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let rows = env_presets(&store).await;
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
        [BindingRef::EnvPreset(other)],
        "only the other preset's row is left"
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("deleted `docs`") && notice(&frame).contains("2 attachments"),
        "{frame}"
    );
}

/// MOD-127 M3 T11: the list, and the record beside it: the description, then the entries one per
/// line, a secret by its name only.
#[tokio::test]
async fn env_presets_view() {
    let store = MemStore::demo();
    add_env_preset(&store, "docs").await;
    add_env_preset(&store, "build").await;
    let mut harness = open_over(store).await;
    to_env_presets(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "build"), "{frame}");
    insta::assert_snapshot!("env_presets", frame);
    harness.key("j");
    let frame = harness.render();
    assert!(titled(&frame, "docs"), "{frame}");
    assert!(
        frame.contains("the docs settings") && frame.contains("DOCS_KEY=@DOCS_API_KEY"),
        "the record: {frame}"
    );
}
