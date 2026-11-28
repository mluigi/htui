//! The `source_prefill` topic of `skills`.

use super::*;

// --- the prefill (import plan D96) -------------------------------------------------------------

/// A `source` as the import writes it: the whole frontmatter, verbatim, under the same keys.
fn imported_source(frontmatter: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "format": "skill-md",
        "path": "/x/skills/rust-style/SKILL.md",
        "imported_at": "2026-09-28T12:00:00+00:00",
        "frontmatter": frontmatter,
        "issues": [],
    })
}

/// Appends `rust-style` v3 carrying `source`, straight into the store, as an import would.
async fn import_rust_style_v3(store: &MemStore, frontmatter: serde_json::Value) {
    let outcome = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "# v3\n".to_owned(),
                source: imported_source(frontmatter),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(outcome, CasOutcome::Applied(ref row) if row.version == 3));
}

/// `rust-style` has no global attachment, so the pane's first row opens a new one.
#[tokio::test]
async fn a_new_attachment_is_prefilled_from_the_imported_source() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({
            "name": "rust-style",
            "description": "House style.",
            "globs": ["**/*.rs", "src/**/*.toml"],
        }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(
        frame.contains("attach rust-style \u{b7} global"),
        "a new attachment: {frame}"
    );
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "the file's activation: {frame}"
    );
    assert!(
        frame.contains("globs       **/*.rs, src/**/*.toml"),
        "both of the file's globs: {frame}"
    );
}

/// Import plan D96: an existing attachment is never re-seeded. `htui`'s stored `always` row stays
/// `always` with no globs, though the skill's head says `glob`.
#[tokio::test]
async fn an_existing_attachment_is_never_reseeded_from_a_source() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({ "name": "rust-style", "globs": ["**/*.rs"] }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");

    let frame = harness.render();
    assert!(
        frame.contains("edit rust-style \u{b7} htui"),
        "the stored row: {frame}"
    );
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(
        line_with(&frame, "globs       ") == "globs",
        "no glob seeded into a stored row: {frame}"
    );
}

/// A skill typed in the TUI carries `source = {}` and prefills nothing, with no hint.
#[tokio::test]
async fn a_skill_with_no_source_prefills_nothing() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(frame.contains("attach tests \u{b7} global"), "{frame}");
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(line_with(&frame, "globs       ") == "globs", "{frame}");
    assert!(
        !notice(&frame).contains("prefills"),
        "no hint: {}",
        notice(&frame)
    );
}

/// §7.3's last row: a file with a description and no activation rule prefills `always`, and the
/// form says why beside it.
#[tokio::test]
async fn a_file_with_no_activation_rule_prefills_always_and_says_so() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({ "name": "rust-style", "description": "House style." }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(
        notice(&frame).contains("names no activation rule; htui prefills `always`"),
        "{}",
        notice(&frame)
    );
}

/// The prefill seeds the *fields*; what the save writes is still built from them, so the stored
/// globs are the effective ones, the language's expansion included, and nothing else is written.
#[tokio::test]
async fn the_prefilled_fields_are_what_the_save_writes() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({
            "name": "rust-style",
            "globs": "custom/**/*.rs",
            "languages": ["rust"],
        }),
    )
    .await;
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");
    harness.key("ctrl-s");
    harness.settle().await;

    let row = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global read")
        .into_iter()
        .find(|row| row.target == BindingRef::Skill(ids::SKILL_RUST_STYLE))
        .unwrap_or_else(|| panic!("the global row landed:\n{}", harness.render()));
    assert_eq!(row.activation, Activation::Glob);
    assert_eq!(row.languages, vec!["rust".to_owned()]);
    assert_eq!(
        row.globs,
        vec![
            "custom/**/*.rs".to_owned(),
            "**/*.rs".to_owned(),
            "**/Cargo.toml".to_owned()
        ],
        "typed first, then the language's globs"
    );
}
