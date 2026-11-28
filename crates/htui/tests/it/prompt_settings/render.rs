//! The `render` topic of `prompt_settings`.

use super::*;

/// The demo world as the section draws it (D9): the `app` group with the fifteen registry keys, then
/// one group per project of the scope with the keys the `Project` rung accepts.
///
/// The demo project's blob already holds `token_budget` (`fixtures.rs:644-648`), so that row reads
/// `(project)` from the first frame and `prompt_upstream_hops` is the one genuinely unset
/// `Project`-rung row.
#[tokio::test]
async fn the_demo_snapshot_renders_the_tree() {
    let mut harness = prompt_over(MemStore::demo()).await;
    let frame = harness.render();

    assert!(
        frame.contains(" Agents  Hierarchy  Kinds  Prompt "),
        "the strip carries the fourth section: {frame}"
    );
    assert!(
        has_heading(&frame, "app"),
        "the `App` group is headed: {frame}"
    );
    assert!(
        frame.contains("project Vulkan Tutorials"),
        "and the scope's one project: {frame}"
    );

    // MOD-164 D7: the light model is a choice, not a number: the row says `not set` alone.
    assert_eq!(
        row_of(&frame, SettingKey::LightModel, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["light_model", "not", "set"],
        "{frame}"
    );
    for key in SettingKey::app_keys().filter(|key| *key != SettingKey::LightModel) {
        let row = row_of(&frame, key, 0);
        assert!(
            row.contains("unset |"),
            "`{key}` holds nothing on a fresh MemStore: {row}"
        );
        assert!(
            row.contains("(default)"),
            "so the compiled table answers for it, named in words (MOD-83): {row}"
        );
        // A switch reads `on`/`off`, never the JSON `true` (MOD-163 D19's `memory_capture` is
        // the first switch an App row lists).
        let expected = match DEFAULTS.value_of(key) {
            Value::Bool(true) => "on".to_owned(),
            Value::Bool(false) => "off".to_owned(),
            value => value.to_string(),
        };
        // The reserve reads in percent with its fraction beside it (MOD-83).
        assert!(
            row.contains(&format!("| {expected}")) || row.contains(&format!("% ({expected})")),
            "`{key}` shows the number the reader would use ({expected}): {row}"
        );
    }

    assert!(
        row_of(&frame, SettingKey::UpstreamHops, 1).contains("unset | 2 (default)"),
        "the project's hops are genuinely unset: {frame}"
    );
    assert!(
        !frame.contains("app_setting"),
        "no rung is named by its enum value (MOD-83): {frame}"
    );
    assert!(
        row_of(&frame, SettingKey::TokenBudget, 1).contains("120000 | 120000 (project)"),
        "the project's blob already holds the budget: {frame}"
    );
    assert!(
        row_of(&frame, SettingKey::BoxHostname, 0).contains("unset | on (default)"),
        "no `app_setting` row can exist for the switch, so the compiled default answers: {frame}"
    );
    assert!(
        row_of(&frame, SettingKey::AllowEnvFiles, 0).contains("unset | off (default)"),
        "the env-files switch is off until a project turns it on (MOD-89 D4): {frame}"
    );
    for nth in [0, 1] {
        assert!(
            row_of(&frame, SettingKey::MemoryCapture, nth).contains("unset | on (default)"),
            "memory capture is on until a rung turns it off (MOD-163 D19), row {nth}: {frame}"
        );
    }
    assert!(
        row_of(&frame, SettingKey::CompeteFanOut, 0).contains("unset | off (default)"),
        "the compete split is off until the App row turns it on (MOD-141 M2 D5): {frame}"
    );

    insta::assert_snapshot!("demo", frame);
}

/// A scope with no project is the `app` group alone: there is no rung below it to list, and the
/// fifteen `App` rows are never empty.
#[tokio::test]
async fn no_workspace_lists_the_app_group_alone() {
    let mut harness = prompt_over(MemStore::new()).await;
    let frame = harness.render();

    assert!(has_heading(&frame, "app"), "{frame}");
    assert!(
        !frame.contains("project "),
        "no project rung is listed: {frame}"
    );
    assert_eq!(
        value_rows(&frame).len(),
        SettingKey::app_keys().count(),
        "{frame}"
    );

    insta::assert_snapshot!("app_only", frame);
}

/// Offline the read is refused like every write (the worker's `writer()` is `None`), so the
/// section says what is missing, in `theme.error`, instead of a tree nothing confirmed.
#[tokio::test]
async fn offline_is_unavailable_with_the_worker_sentence() {
    // `App::start` issues `ConnectionInfo` since MOD-15 M6, and over a non-`Memory` backend that
    // read reaches `secret::get_dsn` - the developer's own OS keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "prompt-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
        Box::new(PromptSection::new()),
    ])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.key("l");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("settings unavailable"),
        "a refused read says what is missing: {frame}"
    );
    assert!(frame.contains(DATABASE_UNREACHABLE), "{frame}");
    assert!(
        frame.contains("r asks again once the store answers"),
        "the refusal has a next step, through the reload key (MOD-83): {frame}"
    );

    insta::assert_snapshot!("offline", frame);
}

/// D9: a key is listed on a rung only when its spec admits it. The `App` group is the fifteen of
/// `SettingKey::app_keys`; a project group is `project_keys()` and nothing else.
#[tokio::test]
async fn no_key_is_listed_on_a_rung_its_spec_refuses() {
    let (bench, section, _) = bench_with(&demo()).await;
    let frame = bench.render_section(&section, 100);
    let rows = value_rows(&frame);

    assert_eq!(
        rows.len(),
        SettingKey::app_keys().count() + project_keys().count() + 1,
        "fifteen app rows, one group of project rows and the scope row's one: {frame}"
    );

    let project_rows = &rows[SettingKey::app_keys().count()..];
    assert_eq!(project_rows.len(), project_keys().count() + 1);
    for row in project_rows {
        let key = SettingKey::from_key(row.split_whitespace().next().unwrap_or(""))
            .expect("every row names a registry key");
        assert!(
            key.spec().rungs.contains(Rungs::PROJECT),
            "`{key}` is offered on a rung its spec refuses: {row}"
        );
    }
}
