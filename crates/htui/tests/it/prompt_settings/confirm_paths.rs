//! The `confirm_paths` topic of `prompt_settings`.

use super::*;

/// `snapshot` with the demo project's `collect_confirm_paths` holding `held` (in the blob and in its
/// row), as a re-read would carry it.
fn with_confirm_paths(snapshot: &SettingsSnapshot, held: Option<Value>) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = &mut next.projects[0];
    let blob = entry
        .project
        .settings
        .as_object_mut()
        .expect("the demo project's settings are an object");
    let key = SettingKey::CollectConfirmPaths.key();
    match &held {
        Some(value) => blob.insert(key.to_owned(), value.clone()),
        None => blob.remove(key),
    };
    entry
        .values
        .iter_mut()
        .find(|row| row.key == SettingKey::CollectConfirmPaths)
        .expect("the project rung lists `collect_confirm_paths`")
        .value = held;
    next
}

/// MOD-44 M3 P44: the list is a JSON array of strings in the project's blob, written through the
/// same key-level merge, and the collect's own reader takes it back unchanged.
#[tokio::test]
async fn set_setting_collect_confirm_paths_on_a_project_stores_a_list_and_keeps_foreign_keys() {
    let backend = demo();
    let before = demo_settings(&backend).await;
    let token = project_token(&before);

    let after = applied(
        &backend,
        set_project(
            SettingKey::CollectConfirmPaths,
            json!(["ops/", ".envrc"]),
            token,
        ),
    )
    .await;

    let entry = &after.projects[0];
    let blob = &entry.project.settings;
    assert_eq!(
        blob.get("collect_confirm_paths"),
        Some(&json!(["ops/", ".envrc"]))
    );
    assert_eq!(blob.get("retention_days"), Some(&Value::Null));
    assert_eq!(blob.get("keep_raw_events"), Some(&json!(false)));
    assert_eq!(blob.get("token_budget"), Some(&json!(120_000)));
    assert_eq!(entry.values[2].key, SettingKey::CollectConfirmPaths);
    assert_eq!(entry.values[2].value, Some(json!(["ops/", ".envrc"])));
    assert_eq!(
        collect_confirm_paths(blob),
        Ok(vec!["ops/".to_owned(), ".envrc".to_owned()]),
        "the collect reads what was written: {blob}"
    );
    assert_ne!(entry.project.updated_at, token);
}

/// P44: unset, the project row reads `none`: no extra path is asked about.
#[tokio::test]
async fn the_collect_confirm_paths_row_shows_none() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::CollectConfirmPaths, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["collect_confirm_paths", "none"],
        "{frame}"
    );
    let words = flat(&frame);
    assert!(
        words.contains("up to 64 paths \u{b7} rungs project"),
        "the help says the range and the rung: {frame}"
    );
}

/// P44: `e`, a comma-separated list, `Enter`: one `SetSetting` of the trimmed parts in order,
/// against the project's token; applied, the row lists them and a second `e` opens on them joined.
#[tokio::test]
async fn e_then_a_comma_list_then_enter_stores_the_paths_and_keeps_foreign_keys() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "ops/, .envrc");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [Action::Store(request)] = asked.as_slice() else {
        panic!("`Enter` writes once: {asked:?}");
    };
    let StoreRequest::SetSetting {
        rung,
        key,
        value,
        expected,
        ..
    } = request
    else {
        panic!("a set: {request:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::CollectConfirmPaths);
    assert_eq!(*value, json!(["ops/", ".envrc"]));
    assert_eq!(*expected, Some(project_token(&snapshot)));

    let after = applied(&backend, request.clone()).await;
    let blob = &after.projects[0].project.settings;
    assert_eq!(
        blob.get("collect_confirm_paths"),
        Some(&json!(["ops/", ".envrc"]))
    );
    assert_eq!(blob.get("retention_days"), Some(&Value::Null));
    assert_eq!(blob.get("keep_raw_events"), Some(&json!(false)));
    assert_eq!(blob.get("token_budget"), Some(&json!(120_000)));

    bench.reply(&mut section, &StoreReply::PromptSettings(Box::new(after)));
    let _ = bench.drained();
    assert!(
        !section.captures_input(),
        "the applied write closes the editor"
    );
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::CollectConfirmPaths, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["collect_confirm_paths", "ops/,", ".envrc"],
        "{frame}"
    );
    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::CollectConfirmPaths),
        "ops/, .envrc",
        "the editor opens on the list joined: {frame}"
    );
}

/// MOD-44 R1 S-L3: a stored value that is not a list of strings opens the editor empty, never as
/// its JSON, with the row's `not a list of paths` note still on screen; `Enter` on typed paths
/// stores just those.
#[tokio::test]
async fn a_stored_non_list_opens_the_path_list_editor_empty() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    let held = with_confirm_paths(&snapshot, Some(json!(["a", 4])));
    bench.reply(&mut section, &StoreReply::PromptSettings(Box::new(held)));
    let _ = bench.drained();
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::CollectConfirmPaths),
        "",
        "{frame}"
    );
    assert!(frame.contains("not a list of paths"), "{frame}");

    type_at(&bench, &mut section, "ops/");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*value, json!(["ops/"]));
}

/// P44: empty parts are dropped, so `a,, b ,` is two paths.
#[tokio::test]
async fn empty_parts_of_the_list_are_dropped() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "a,, b ,");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*value, json!(["a", "b"]));
}

/// P44: an empty text clears the key, as on every row.
#[tokio::test]
async fn an_empty_path_list_clears() {
    let snapshot = with_confirm_paths(&demo_settings(&demo()).await, Some(json!(["ops/"])));
    let token = project_token(&snapshot);
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::ClearSetting {
            rung,
            key,
            expected,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("an empty field clears, once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::CollectConfirmPaths);
    assert_eq!(*expected, token);
}

/// P44: `../x` is the seam's to refuse; its sentence reaches the notice in the error colour, the
/// editor stays open, and the store holds nothing.
#[tokio::test]
async fn a_path_that_leaves_the_repo_is_refused_in_the_notice_and_writes_nothing() {
    let backend = demo();
    let (bench, mut section, _) = bench_with(&backend).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "../x");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(request)] = asked.as_slice() else {
        panic!("`Enter` writes once: {asked:?}");
    };

    let reply = serve(&backend, request).await;
    let (name, message) = refusal(reply.clone());
    assert_eq!(name, "set_setting");
    assert!(
        message.contains("`collect_confirm_paths` holds \"../x\", whose `..` leaves the repo"),
        "the seam's own sentence: {message}"
    );
    bench.reply(&mut section, &reply);

    assert!(
        section.captures_input(),
        "the editor stays open over its text"
    );
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors.iter().any(|line| line.contains("leaves the repo")),
        "the refusal is in the notice: {errors:?}"
    );
    let after = demo_settings(&backend).await;
    assert_eq!(
        after.projects[0]
            .project
            .settings
            .get("collect_confirm_paths"),
        None,
        "nothing was written"
    );
}

/// P44: a compare-and-set miss on the list keeps the typed text and retries against the new token,
/// as on every row (D14).
#[tokio::test]
async fn a_stale_reply_on_the_path_list_keeps_the_text_and_retakes_the_token() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    move_to(
        &bench,
        &mut section,
        project_row(SettingKey::CollectConfirmPaths),
    );

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "ops/");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    // Somebody else writes the project while the first `Enter` is out.
    let moved = applied(
        &backend,
        set_project(SettingKey::UpstreamHops, json!(1), project_token(&snapshot)),
    )
    .await;
    let second = project_token(&moved);
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(moved)),
    );
    let _ = bench.drained();

    assert!(section.captures_input(), "the editor is still open");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::CollectConfirmPaths),
        "ops/",
        "{frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            value, expected, ..
        }),
    ] = asked.as_slice()
    else {
        panic!("the retry is one write: {asked:?}");
    };
    assert_eq!(*value, json!(["ops/"]), "the text is what is retried");
    assert_eq!(*expected, Some(second), "against the reloaded token");
}
