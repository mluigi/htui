//! The `library` topic of `skills`.

use super::*;

// --- snapshots ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_library_lists_the_skills_with_body_and_estimate() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    let frame = harness.render();
    assert!(frame.contains(" Skills "), "the list block: {frame}");
    assert!(
        frame.contains("  rust-style             v2"),
        "a library row names its head: {frame}"
    );
    assert!(
        frame.contains("  tests                  v1"),
        "every skill is listed: {frame}"
    );
    assert!(
        frame.contains("rust-style v2 (head v2) \u{b7} ~42 tokens"),
        "the body pane's title carries the estimate: {frame}"
    );
    assert!(
        frame.contains("House Rust conventions"),
        "the description heads the body: {frame}"
    );
    assert!(
        frame.contains("Prefer `expect` with a reason. One error enum per crate."),
        "the head's body: {frame}"
    );
    insta::assert_snapshot!("library", frame);
    // MOD-115 M4 Q2: the list shows its own keys; the shown skill's are the body's, on its
    // bottom border once it is focused.
    harness.key("tab");
    let body = hint(&harness.render());
    for keys in [
        ",/. version",
        "b base",
        "d diff",
        "e edit",
        "i info",
        "a attach",
    ] {
        assert!(body.contains(keys), "`{keys}` on the body: {body}");
    }
}

#[tokio::test]
async fn the_editor_opens_on_the_shown_version() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("Z");
    let frame = harness.render();
    assert!(hint(&frame).contains("Ctrl+s save"), "{frame}");
    assert!(
        frame.contains("rust-style \u{b7} editing from v2, saves v3"),
        "the editor's title: {frame}"
    );
    assert!(frame.contains("ZPrefer"), "the typed char: {frame}");
    insta::assert_snapshot!("edit", frame);
}

#[tokio::test]
async fn any_two_versions_diff() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key(",");
    harness.key("b");
    harness.key(".");
    harness.key("d");
    let frame = harness.render();
    assert!(
        frame.contains("diff v1 \u{2192} v2"),
        "the pane title: {frame}"
    );
    assert!(
        frame
            .lines()
            .any(|line| line.contains("+Prefer") && line.contains("One error enum per crate.")),
        "the added line: {frame}"
    );
    insta::assert_snapshot!("diff_two_versions", frame);
}

#[tokio::test]
async fn the_attachments_pane_lists_global_projects_and_phases() {
    // MOD-127 M1 T4: a workspace row sits between `global` and the projects.
    let store = MemStore::demo();
    set_binding(
        &store,
        BindingKey::workspace(ids::SKILL_RUST_STYLE, ids::WORKSPACE_PLATFORM),
        None,
        BindingChange::Attach(Attachment {
            position: 3,
            ..always()
        }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} rust-style"),
        "the pane's title: {frame}"
    );
    for label in [
        "global",
        "workspace Platform",
        "htui",
        "  analysis \u{203a} research",
    ] {
        assert!(frame.contains(label), "row `{label}`: {frame}");
    }
    assert!(
        line_with(&frame, "workspace Platform").ends_with("always \u{b7} latest \u{b7} pos 3"),
        "the workspace row's summary: {frame}"
    );
    let at = |label: &str| {
        frame
            .lines()
            .position(|line| line.contains(label))
            .unwrap_or_else(|| panic!("no row `{label}`: {frame}"))
    };
    assert!(
        at("global") < at("workspace Platform") && at("workspace Platform") < at("htui"),
        "specificity order: {frame}"
    );
    assert!(
        line_with(&frame, "htui").contains("always \u{b7} latest \u{b7} pos 1"),
        "the project row's summary: {frame}"
    );
    assert!(
        line_with(&frame, "global").ends_with('\u{2014}'),
        "no global row: {frame}"
    );
    insta::assert_snapshot!("attachments", frame);
}

/// MOD-127 M1 T4: `Enter` then `Ctrl+S` on the workspace row writes the workspace key, and a
/// qualified glob is refused there before anything is sent.
#[tokio::test]
async fn attaching_on_the_workspace_row_writes_the_workspace_key() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach rust-style \u{b7} workspace Platform"),
        "the form's title: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the workspace rows");
    assert_eq!(
        rows.iter().map(BindingKey::of).collect::<Vec<_>>(),
        vec![BindingKey::workspace(
            ids::SKILL_RUST_STYLE,
            ids::WORKSPACE_PLATFORM
        )],
        "one workspace row"
    );
    let frame = harness.render();
    assert!(
        line_with(&frame, "workspace Platform").contains("always \u{b7} latest \u{b7} pos 0"),
        "the row shows its attachment: {frame}"
    );
}

#[tokio::test]
async fn the_form_shows_the_effective_globs_before_save() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("space");
    for _ in 0..3 {
        harness.key("tab");
    }
    type_text(&mut harness, "rust");
    harness.key("tab");
    type_text(&mut harness, "src/**");
    let frame = harness.render();
    assert!(
        frame.contains("edit tests \u{b7} htui"),
        "the form's title: {frame}"
    );
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "`space` cycled the activation: {frame}"
    );
    assert!(
        frame.contains("effective:  src/**, **/*.rs, **/Cargo.toml"),
        "typed first, then the language's globs: {frame}"
    );
    insta::assert_snapshot!("attach_form_effective_globs", frame);
}

#[tokio::test]
async fn ctrl_r_picks_a_repo_of_the_project() {
    let store = MemStore::demo();
    add_repo(&store, "core", true).await;
    add_repo(&store, "web", false).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("ctrl-r");
    let frame = harness.render();
    assert!(frame.contains("repos of htui"), "the picker: {frame}");
    assert!(
        frame.contains("core") && frame.contains("web"),
        "the project's repos: {frame}"
    );
    insta::assert_snapshot!("repo_picker", frame);
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       core:"),
        "the qualifier went in at the globs cursor: {frame}"
    );
    assert!(
        !frame.contains("repos of htui"),
        "back on the form: {frame}"
    );
}

/// The picker separates the qualifier from a glob already typed before the cursor, and adds no
/// second separator after one the user typed.
#[tokio::test]
async fn ctrl_r_separates_the_qualifier_from_a_typed_glob() {
    let store = MemStore::demo();
    add_repo(&store, "core", true).await;
    add_repo(&store, "web", false).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..4 {
        harness.key("tab");
    }
    type_text(&mut harness, "src/**");
    harness.key("ctrl-r");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       src/**, core:"),
        "`, ` went in before the qualifier: {frame}"
    );
    type_text(&mut harness, "docs/**, ");
    harness.key("ctrl-r");
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       src/**, core:docs/**, web:"),
        "after a typed `, ` nothing more: {frame}"
    );
}

#[tokio::test]
async fn a_save_over_a_moved_head_keeps_the_draft() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("X");
    let elsewhere = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "Saved elsewhere.".to_owned(),
                source: serde_json::json!({}),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(elsewhere, CasOutcome::Applied(ref row) if row.version == 3));
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("v3 is now the latest")
            && notice(&frame).contains("saves it as v4"),
        "the stale notice: {frame}"
    );
    assert!(
        hint(&frame).contains("Ctrl+s save"),
        "still editing: {frame}"
    );
    assert!(frame.contains("XPrefer"), "the draft is kept: {frame}");
    assert!(
        frame.contains("saves v4"),
        "the token moved to the new head: {frame}"
    );
    let bodies: Vec<String> = versions(&store, "rust-style")
        .await
        .into_iter()
        .map(|row| row.body)
        .collect();
    assert_eq!(
        bodies.last().map(String::as_str),
        Some("Saved elsewhere."),
        "the stale save wrote nothing"
    );
    insta::assert_snapshot!("changed_elsewhere", frame);
}

// --- asserts -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_new_skill_needs_a_valid_name_and_a_body() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    harness.key("n");
    type_text(&mut harness, "Docs");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("skill.name `Docs`"),
        "the name is refused: {frame}"
    );
    for _ in 0..4 {
        harness.key("backspace");
    }
    type_text(&mut harness, "docs-style");
    harness.key("enter");
    type_text(&mut harness, "How docs read");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("docs-style \u{b7} new, saves v1"),
        "the editor opens for v1: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a skill needs text"),
        "a blank body is refused: {frame}"
    );
    assert!(
        versions(&store, "docs-style").await.is_empty(),
        "nothing was sent"
    );
    type_text(&mut harness, "Write in the active voice.");
    harness.key("ctrl-s");
    harness.settle().await;
    let saved = versions(&store, "docs-style").await;
    assert_eq!(
        saved
            .iter()
            .map(|row| (row.version, row.body.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "Write in the active voice.")]
    );
    let skills = store.skills().await.expect("the library read");
    let created = skills
        .iter()
        .find(|skill| skill.name == "docs-style")
        .expect("the new skill");
    assert_eq!(created.description, "How docs read");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("created `docs-style` v1"),
        "{frame}"
    );
    assert!(
        titled(&frame, "docs-style v1 (head v1)"),
        "the cursor is on the new skill: {frame}"
    );
    assert!(
        !hint(&frame).contains("Ctrl+s save"),
        "back in Browse: {frame}"
    );
}

#[tokio::test]
async fn an_existing_name_is_refused_at_naming() {
    let mut harness = open().await;
    harness.key("n");
    type_text(&mut harness, "tests");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("`tests` exists \u{2014} select it and press e"),
        "{frame}"
    );
    assert!(!frame.contains("saves v1"), "no editor opened: {frame}");
}

#[tokio::test]
async fn a_saved_version_moves_the_head_and_the_estimate() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "tests");
    let frame = harness.render();
    assert!(
        frame.contains("tests v1 (head v1) \u{b7} ~32 tokens"),
        "{frame}"
    );
    harness.key("e");
    type_text(&mut harness, "Always name the case. ");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    let title = line_with(&frame, "tests v2 (head v2)");
    let estimate = tokens(&title);
    assert!(estimate > 32, "the estimate moved up: {title}");
    assert!(
        notice(&frame).contains(&format!("saved v2 \u{b7} ~{estimate} tokens")),
        "the notice repeats the estimate: {frame}"
    );
    assert_eq!(
        versions(&store, "tests")
            .await
            .last()
            .map(|row| (row.version, row.body.clone())),
        Some((
            2,
            "Always name the case. Name the case after the rule it pins.".to_owned()
        ))
    );
}

#[tokio::test]
async fn the_info_form_renames_under_compare_and_set() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("i");
    let frame = harness.render();
    assert!(frame.contains("tests \u{b7} rename"), "the form: {frame}");
    for _ in 0..5 {
        harness.key("backspace");
    }
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("skill.name ``"),
        "an empty name is refused before sending: {frame}"
    );
    type_text(&mut harness, "test-rules");
    harness.key("ctrl-s");
    harness.settle().await;
    let names: Vec<String> = store
        .skills()
        .await
        .expect("the library read")
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    assert_eq!(names, ["rust-style", "test-rules"]);
    let frame = harness.render();
    assert!(notice(&frame).contains("saved `test-rules`"), "{frame}");
    assert!(
        titled(&frame, "test-rules v1 (head v1)"),
        "the pane follows the renamed row: {frame}"
    );
}

#[tokio::test]
async fn the_winning_row_is_starred_per_project() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    let frame = harness.render();
    assert!(
        line_with(&frame, " htui ").starts_with("* htui"),
        "the project row wins for htui's other phases: {frame}"
    );
    assert!(
        line_with(&frame, "feature \u{203a} implement")
            .starts_with("*   feature \u{203a} implement"),
        "the phase row wins for its phase: {frame}"
    );
    assert!(
        line_with(&frame, "global").starts_with("global"),
        "no star on the empty global row: {frame}"
    );
    assert!(
        line_with(&frame, " agy ").starts_with("agy"),
        "nothing wins for agy: {frame}"
    );

    set_binding(
        &store,
        BindingKey::global(ids::SKILL_RUST_STYLE),
        None,
        BindingChange::Attach(always()),
    )
    .await;
    harness.key("r");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        line_with(&frame, "global").starts_with("* global"),
        "the global row wins for agy's phases: {frame}"
    );
    assert!(
        line_with(&frame, " htui ").starts_with("* htui"),
        "htui's project row still wins there: {frame}"
    );
    assert!(
        line_with(&frame, " agy ").starts_with("agy"),
        "agy's own row is empty: {frame}"
    );
}

/// MOD-9 D126: a project `glob` row whose globs reach a repo with no path on this box says so;
/// the demo box has no `repo_box_path` row for either repo.
#[tokio::test]
async fn a_glob_row_names_repos_with_no_path_here() {
    let store = MemStore::demo();
    add_repo(&store, "htui", true).await;
    add_repo(&store, "web", false).await;
    tests_row_as_glob(&store, &[], &["rust"]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    assert!(
        line_with(&frame, " htui ").contains(
            "by glob \u{b7} latest \u{b7} pos 0 \u{b7} 2 globs \u{b7} no path here: htui, web"
        ),
        "{frame}"
    );
}

/// MOD-9 D126: with every repo rooted on this box there is nothing to warn about.
#[tokio::test]
async fn a_glob_row_with_every_repo_rooted_adds_nothing() {
    let store = MemStore::demo();
    let htui = add_repo(&store, "htui", true).await;
    let web = add_repo(&store, "web", false).await;
    root_on_this_box(&store, htui).await;
    root_on_this_box(&store, web).await;
    tests_row_as_glob(&store, &[], &["rust"]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    let line = line_with(&frame, " htui ");
    assert!(
        line.trim_end().ends_with("\u{b7} 2 globs"),
        "the summary ends at the globs: {frame}"
    );
    assert!(!line.contains("no path here"), "{frame}");
}

/// MOD-9 D126 (D112's reach): a glob qualified with `web` can only fire in `web`, so only `web`
/// is named, though `htui` has no path either.
#[tokio::test]
async fn a_qualified_glob_warns_only_for_its_own_repo() {
    let store = MemStore::demo();
    add_repo(&store, "htui", true).await;
    add_repo(&store, "web", false).await;
    tests_row_as_glob(&store, &["web:**/*.ts"], &[]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    let line = line_with(&frame, " htui ");
    assert!(
        line.contains("by glob \u{b7} latest \u{b7} pos 0 \u{b7} 1 glob \u{b7} no path here: web"),
        "{frame}"
    );
    assert!(!line.contains("no path here: htui"), "{frame}");
}

#[tokio::test]
async fn detach_asks_first() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("x");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("detach `tests` from htui?"),
        "{frame}"
    );
    harness.key("n");
    harness.settle().await;
    let frame = harness.render();
    assert!(notice(&frame).contains("kept"), "{frame}");
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_some(),
        "any key but `y` keeps it"
    );
    harness.key("x");
    harness.key("y");
    harness.settle().await;
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_none(),
        "`y` detached it"
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("detached from htui"), "{frame}");
}

#[tokio::test]
async fn an_attachment_saved_in_the_form_lands_and_the_form_closes() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("space");
    harness.key("tab");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    type_text(&mut harness, "1");
    harness.key("tab");
    harness.key("backspace");
    type_text(&mut harness, "3");
    harness.key("tab");
    type_text(&mut harness, "Rust");
    harness.key("ctrl-s");
    harness.settle().await;
    let row = htui_row(&store, ids::SKILL_TESTS)
        .await
        .expect("the row is still there");
    assert_eq!(
        (
            row.activation,
            row.pinned_version,
            row.position,
            row.languages.clone(),
            row.globs.clone()
        ),
        (
            Activation::Glob,
            Some(1),
            3,
            vec!["rust".to_owned()],
            vec!["**/*.rs".to_owned(), "**/Cargo.toml".to_owned()]
        )
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("attached to htui"), "{frame}");
    assert!(
        line_with(&frame, " htui ").contains("by glob \u{b7} v1 \u{b7} pos 3 \u{b7} 2 globs"),
        "the row shows what landed: {frame}"
    );
    assert!(
        !frame.contains("effective:"),
        "the form closed on landing: {frame}"
    );

    // Reopened, the form shows the languages and no typed glob (D102).
    harness.key("enter");
    let frame = harness.render();
    assert!(frame.contains("languages   rust"), "{frame}");
    assert!(
        frame.contains("effective:  **/*.rs, **/Cargo.toml"),
        "{frame}"
    );
    // The form's field sits at the panel's left border, behind the form's gutter (MOD-115 M4);
    // the `htui` row's `2 globs` now ends its line too (MOD-9 D126 dropped `fires from milestone
    // 5`), so the needle carries the border.
    assert!(
        line_with(&frame, "\u{2502} globs       ") == "globs",
        "the stored globs minus the language's are empty: {frame}"
    );
}

#[tokio::test]
async fn a_glob_naming_no_repo_is_shown_before_save_and_refused_by_the_store() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..4 {
        harness.key("tab");
    }
    type_text(&mut harness, "nosuchrepo:**/*.rs");
    let frame = harness.render();
    assert!(
        frame.contains("names repo `nosuchrepo`, which project `htui` does not have"),
        "the store's sentence, before save: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("which project `htui` does not have"),
        "the store refused it: {frame}"
    );
    assert!(frame.contains("effective:"), "the form is kept: {frame}");
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.globs),
        Some(Vec::new()),
        "nothing was written"
    );
}

#[tokio::test]
async fn an_attachment_changed_elsewhere_keeps_the_form_and_saves_over_it() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..2 {
        harness.key("tab");
    }
    harness.key("backspace");
    type_text(&mut harness, "7");
    let row = htui_row(&store, ids::SKILL_TESTS)
        .await
        .expect("the demo `tests` row");
    set_binding(
        &store,
        BindingKey::of(&row),
        Some(row.updated_at),
        BindingChange::Attach(Attachment {
            position: 5,
            ..always()
        }),
    )
    .await;
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("this attachment changed elsewhere"),
        "the stale notice: {frame}"
    );
    assert!(frame.contains("position    7"), "the form is kept: {frame}");
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.position),
        Some(5),
        "the stale save wrote nothing"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.position),
        Some(7),
        "the second save carries the row's new token"
    );
    assert!(
        notice(&harness.render()).contains("attached to htui"),
        "{}",
        harness.render()
    );
}

#[tokio::test]
async fn a_global_attachment_refuses_ctrl_r() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach tests \u{b7} global"),
        "a new attachment's form: {frame}"
    );
    harness.key("ctrl-r");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a global attachment's globs cannot name a repo"),
        "{frame}"
    );
}

#[tokio::test]
async fn external_edit_is_requested_with_the_shown_body() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key(",");
    harness.key("E");
    let Some((tab, edit)) = harness.app().take_external_edit() else {
        panic!("`E` asked for the editor");
    };
    assert_eq!(tab, SkillsTab::ID);
    assert_eq!(
        edit,
        ExternalEdit {
            text: "Prefer `expect` with a reason.".to_owned(),
            stem: "rust-style".to_owned(),
        }
    );
    harness.app().finish_external_edit(
        SkillsTab::ID,
        ExternalEditOutcome::Edited("Prefer `expect`.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("edited in $EDITOR"), "{frame}");
    assert!(
        frame.contains("rust-style \u{b7} editing from v1, saves v3"),
        "the editor is open on the returned text: {frame}"
    );
}

#[tokio::test]
async fn tab_and_digits_still_switch_tabs_with_a_draft_open() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("2");
    assert!(
        harness.render().contains("2Prefer"),
        "`2` is text in the editor"
    );
    harness.key("ctrl-pgdn");
    assert_eq!(
        harness.app().tabs.active_id().map(|id| id.0),
        Some("settings"),
        "`Ctrl+PgDn` passes to the shell, and Settings follows Skills (MOD-118 M1 D14)"
    );
    harness.key("3");
    harness.settle().await;
    assert_eq!(harness.app().tabs.active_id(), Some(SkillsTab::ID));
    let frame = harness.render();
    assert!(frame.contains("2Prefer"), "the draft survived: {frame}");
    assert!(hint(&frame).contains("Ctrl+s save"), "{frame}");
}

#[tokio::test]
async fn the_strip_text_is_unchanged() {
    let mut harness = open().await;
    let frame = harness.render();
    assert!(
        frame.contains(
            " \u{b9}Workspaces  \u{b2}Backlog  \u{b3}Skills  \u{2074}Settings  \u{2075}Chat  \
             \u{2076}Logs"
        ),
        "{frame}"
    );
}
