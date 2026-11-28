//! The `integrate` topic of `prompt_settings`.

use super::*;

/// `snapshot` with the demo project's `integrate` holding `held` (in the blob and in its row) and
/// `has_remote` as given, as a re-read would carry them.
fn with_integrate(
    snapshot: &SettingsSnapshot,
    held: Option<IntegrateMode>,
    has_remote: bool,
) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = &mut next.projects[0];
    entry.has_remote = has_remote;
    let value = held.map(|mode| json!(mode.as_str()));
    let blob = entry
        .project
        .settings
        .as_object_mut()
        .expect("the demo project's settings are an object");
    match &value {
        Some(value) => blob.insert(IntegrateMode::PROJECT_SETTING.to_owned(), value.clone()),
        None => blob.remove(IntegrateMode::PROJECT_SETTING),
    };
    entry
        .values
        .iter_mut()
        .find(|row| row.key == SettingKey::Integrate)
        .expect("the project rung lists `integrate`")
        .value = value;
    next
}

/// MOD-133 M2 E7: unset, the project default reads `local (default)`: no number, no unit, and the
/// help names `pull_request`'s milestone and the repo override.
#[tokio::test]
async fn the_integrate_row_reads_local_by_default() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::Integrate));
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::Integrate, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["integrate", "local", "(default)"],
        "{frame}"
    );
    let words = flat(&frame);
    assert!(words.contains("MOD-134"), "{frame}");
    assert!(words.contains("a repo may override it"), "{frame}");
}

/// MOD-133 M2 E7: the edit act opens no editor on `integrate`; it cycles `not set → local → push
/// → not set`, one write per press against the project's token, and never offers `pull_request`.
#[tokio::test]
async fn the_edit_act_cycles_integrate_local_push_then_not_set() {
    let snapshot = with_integrate(&demo_settings(&demo()).await, None, true);
    let token = project_token(&snapshot);
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, project_row(SettingKey::Integrate));

    for (held, next) in [
        (None, IntegrateMode::Local),
        (Some(IntegrateMode::Local), IntegrateMode::Push),
    ] {
        feed(&bench, &mut section, &with_integrate(&snapshot, held, true));
        assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
        assert!(!section.captures_input(), "a choice opens no editor");
        let asked = bench.drained();
        let [
            Action::Store(StoreRequest::SetSetting {
                rung,
                key,
                value,
                expected,
                ..
            }),
        ] = asked.as_slice()
        else {
            panic!("from {held:?} one write of {next}: {asked:?}");
        };
        assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
        assert_eq!(*key, SettingKey::Integrate);
        assert_eq!(*value, json!(next.as_str()));
        assert_eq!(*expected, Some(token));
    }

    feed(
        &bench,
        &mut section,
        &with_integrate(&snapshot, Some(IntegrateMode::Push), true),
    );
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::Integrate, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["integrate", "push", "(project)"],
        "{frame}"
    );
    bench.key(&mut section, "e");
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
        panic!("past `push` is `not set`, a clear: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::Integrate);
    assert_eq!(*expected, token);
}

/// MOD-133 M2 E7, R1 (F5): stepping to `push` on a project no repo of which carries a remote URL
/// is refused in the notice with `IntegrateMode::Push`'s own sentence, and the cycle steps past it
/// to `not set` instead: a stored `local` is cleared, so it never sticks.
#[tokio::test]
async fn push_without_a_remote_is_refused_and_local_steps_to_not_set() {
    let snapshot = with_integrate(
        &demo_settings(&demo()).await,
        Some(IntegrateMode::Local),
        false,
    );
    let token = project_token(&snapshot);
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, project_row(SettingKey::Integrate));

    bench.key(&mut section, "e");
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
        panic!("`push` is refused, so `local` steps to `not set`, a clear: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::Integrate);
    assert_eq!(*expected, token);
    let sentence = IntegrateMode::Push
        .selectable_refusal(false)
        .expect("push without a remote is refused");
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains(&sentence), "{frame}");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("needs a remote URL")),
        "the refusal is an error"
    );
}

/// MOD-133 M2 E7: the seam takes `local` and `push` (whether a repo has a remote is the form's
/// check) and refuses `pull_request` with the form's sentence.
#[tokio::test]
async fn the_seam_stores_integrate_and_refuses_pull_request() {
    let backend = demo();
    let before = demo_settings(&backend).await;
    let after = applied(
        &backend,
        set_project(SettingKey::Integrate, json!("push"), project_token(&before)),
    )
    .await;
    assert_eq!(
        after.projects[0].project.settings[IntegrateMode::PROJECT_SETTING],
        json!("push")
    );
    assert_eq!(
        IntegrateMode::project_default(&after.projects[0].project.settings),
        Ok(IntegrateMode::Push),
        "the reader runs read it"
    );

    let (request, message) = refusal(
        serve(
            &backend,
            &set_project(
                SettingKey::Integrate,
                json!("pull_request"),
                project_token(&after),
            ),
        )
        .await,
    );
    assert_eq!(request, "set_setting");
    let sentence = IntegrateMode::PullRequest
        .selectable_refusal(true)
        .expect("pull_request is refused");
    assert!(
        message.contains(&sentence),
        "the seam's own sentence: {message}"
    );
}
