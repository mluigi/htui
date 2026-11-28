//! The `skill_import` topic of `skills`.

use super::*;

// --- the import surface (MOD-9 milestone 4, import plan D102) ----------------------------------

/// A `SKILL.md` under `dir/<name>`, declaring `name`, returning its path.
fn skill_file(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let nested = dir.join(name);
    std::fs::create_dir_all(&nested).expect("mkdir");
    let path = nested.join("SKILL.md");
    std::fs::write(
        &path,
        format!("---\nname: {name}\ndescription: The {name} skill.\n---\n{body}"),
    )
    .expect("write");
    path
}

/// The path, `Enter`, and the reply, for a form a test has already opened. The form returns to
/// Browse at once, so the library is on screen while the worker walks.
async fn submit_path(harness: &mut Harness, path: &std::path::Path) {
    type_text(harness, &path.display().to_string());
    harness.key("enter");
    harness.settle().await;
}

/// `I`, then the path and the reply. A report left open by an earlier import is closed first:
/// `Esc` closes it and is a no-op in Browse, so the `I` reaches the browse map.
async fn import(harness: &mut Harness, path: &std::path::Path) {
    harness.key("esc");
    harness.settle().await;
    harness.key("I");
    harness.settle().await;
    submit_path(harness, path).await;
}

#[tokio::test]
async fn capital_i_opens_a_path_form_and_enter_imports_the_path() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "imported-skill", "# Imported\n");
    let mut harness = open_over(store.clone()).await;
    assert!(
        hint(&harness.render()).contains("I import"),
        "Browse names the key: {}",
        hint(&harness.render())
    );

    harness.key("I");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains(" import skills "), "the form:\n{frame}");
    assert_eq!(hint(&frame).trim(), "Enter import \u{b7} Esc cancel");

    submit_path(&mut harness, &path).await;

    let head = head(&store, "imported-skill")
        .await
        .unwrap_or_else(|| panic!("the skill is in the library:\n{}", harness.render()));
    assert_eq!(head.version, 1, "a new name starts at v1");
    assert_eq!(head.body, "# Imported\n");
    assert_eq!(
        head.source["format"],
        serde_json::json!("skill-md"),
        "the import wrote its provenance: {}",
        head.source
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("imported 1, updated 0, unchanged 0"),
        "a clean import says its counts: {}",
        notice(&frame)
    );
    assert!(
        frame.contains("imported-skill"),
        "and the library shows it:\n{frame}"
    );
}

#[tokio::test]
async fn esc_leaves_the_path_form_and_sends_nothing() {
    let store = MemStore::demo();
    let before = store.skills().await.expect("readable").len();
    let mut harness = open_over(store.clone()).await;

    harness.key("I");
    type_text(&mut harness, "/nowhere/at/all");
    harness.key("esc");
    harness.settle().await;

    let frame = harness.render();
    assert!(!frame.contains(" import skills "), "closed:\n{frame}");
    assert!(hint(&frame).contains("I import"), "browsing: {frame}");
    assert_eq!(
        store.skills().await.expect("readable").len(),
        before,
        "`Esc` sent nothing"
    );
}

#[tokio::test]
async fn an_empty_path_is_refused_before_anything_is_sent() {
    let store = MemStore::demo();
    let before = store.skills().await.expect("readable").len();
    let mut harness = open_over(store.clone()).await;

    harness.key("I");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    assert!(notice(&frame).contains("type a path"), "{}", notice(&frame));
    assert!(frame.contains(" import skills "), "the form stays open");
    assert_eq!(store.skills().await.expect("readable").len(), before);
}

#[tokio::test]
async fn a_second_import_of_the_same_body_adds_no_version() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "twice-skill", "# Same\n");
    let mut harness = open_over(store.clone()).await;

    import(&mut harness, &path).await;
    import(&mut harness, &path).await;

    assert_eq!(
        versions(&store, "twice-skill").await.len(),
        1,
        "ANA-22 §6 item 12: an identical body appends nothing"
    );
    assert!(
        notice(&harness.render()).contains("unchanged 1"),
        "{}",
        notice(&harness.render())
    );
}

#[tokio::test]
async fn a_changed_body_gets_a_new_version_and_the_description_moves() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "revised-skill", "# One\n");
    let mut harness = open_over(store.clone()).await;
    import(&mut harness, &path).await;

    std::fs::write(
        &path,
        "---\nname: revised-skill\ndescription: Revised.\n---\n# Two\n",
    )
    .expect("write");
    import(&mut harness, &path).await;

    let head = head(&store, "revised-skill").await.expect("present");
    assert_eq!((head.version, head.body.as_str()), (2, "# Two\n"));
    assert_eq!(
        skill_row(&store, "revised-skill")
            .await
            .expect("present")
            .description,
        "Revised."
    );
    assert!(
        notice(&harness.render()).contains("updated 1"),
        "{}",
        notice(&harness.render())
    );
}

#[tokio::test]
async fn a_refused_file_opens_the_report_and_the_rest_still_imports() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    skill_file(dir.path(), "good-skill", "# Good\n");
    let bad = dir.path().join("rules");
    std::fs::create_dir_all(&bad).expect("mkdir");
    std::fs::write(
        bad.join("Bad Name.md"),
        "---\nname: Bad Name\ndescription: d\n---\nB\n",
    )
    .expect("write");
    let mut harness = open_over(store.clone()).await;

    // The directory holds one good skill; its `rules/` child is not the root, so the bad file is
    // not a candidate — importing the rules directory itself is what reaches it.
    import(&mut harness, dir.path()).await;
    assert!(head(&store, "good-skill").await.is_some(), "the good file");
    import(&mut harness, &bad).await;

    let frame = harness.render();
    assert!(
        hint(&frame).contains("Esc back"),
        "a refusal opens the report: {frame}"
    );
    assert!(
        frame.contains('!') && frame.contains("1-64 of a-z"),
        "the writer's own sentence is in the report:\n{frame}"
    );
    harness.key("esc");
    assert!(
        hint(&harness.render()).contains("I import"),
        "`Esc` goes back to Browse"
    );
}

#[tokio::test]
async fn a_missing_path_is_refused_in_one_sentence() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let mut harness = open_over(store).await;

    import(&mut harness, &dir.path().join("nope")).await;

    let frame = harness.render();
    assert!(hint(&frame).contains("Esc back"), "the report: {frame}");
    assert!(
        frame.contains("could not read"),
        "in one sentence:\n{frame}"
    );
}

/// A hidden tool root imports its rules child's files and none of its own markdown — the review
/// finding against PR #10, end to end through the view.
#[tokio::test]
async fn a_tool_root_import_takes_the_rules_files_and_not_the_roots_markdown() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let cursor = dir.path().join(".cursor");
    std::fs::create_dir_all(cursor.join("rules")).expect("mkdir");
    std::fs::write(
        cursor.join("rules/api_style.mdc"),
        "---\ndescription: API style\nglobs: src/api/**\nalwaysApply: false\n---\nKeep it REST.\n",
    )
    .expect("write");
    std::fs::write(
        cursor.join("stray.md"),
        "---\ndescription: x\n---\nStray.\n",
    )
    .expect("write");
    let mut harness = open_over(store.clone()).await;

    import(&mut harness, &cursor).await;

    assert!(
        head(&store, "api-style").await.is_some(),
        "`.cursor/rules/api_style.mdc` imported under its stem:\n{}",
        harness.render()
    );
    assert!(
        skill_row(&store, "stray").await.is_none(),
        "`.cursor/stray.md` is not a rules file"
    );
    assert!(
        notice(&harness.render()).contains("imported 1"),
        "{}",
        notice(&harness.render())
    );
}

/// The report is the per-file record §9 asks for. The path is a fixed one that cannot exist, so
/// the snapshot is stable: a temporary directory would put a random name in every run.
#[tokio::test]
async fn the_import_report_lists_every_outcome() {
    let mut harness = open().await;

    import(
        &mut harness,
        std::path::Path::new("/nonexistent/htui-import-report"),
    )
    .await;

    let frame = harness.render();
    assert!(frame.contains(" import report "), "{frame}");
    // MOD-115 M4 E5, MOD-85: the cursor is the kit's gutter, no `>` marker.
    assert!(
        frame.contains("\u{258c}! "),
        "the refused file leads: {frame}"
    );
    assert_eq!(
        hint(&frame).trim(),
        "j/k move \u{b7} r reload \u{b7} Esc back"
    );
    insta::assert_snapshot!("import_report", frame);
}
