//! The `edit_keys` topic of `prompt_settings`.

use super::*;

/// `e` then a number then `Enter` is one `SetSetting` carrying the entry's own token — `None` on
/// an `App` rung that holds no row (D4, F-2).
#[tokio::test]
async fn e_then_a_number_then_enter_sends_set_setting_with_the_entrys_token() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            scope,
            rung,
            key,
            value,
            expected,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::TokenBudget);
    assert_eq!(*value, json!(4_000));
    assert_eq!(*expected, None, "no row: `expected: None` is the token");
}

/// On a project row the compare-and-set token is the project row's own `updated_at`, held once
/// per project rather than per key (D4).
#[tokio::test]
async fn e_on_a_project_row_carries_the_projects_updated_at() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::UpstreamHops));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "1");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            rung,
            key,
            expected,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::UpstreamHops);
    assert_eq!(*expected, Some(project_token(&snapshot)));
}

/// MOD-33 D276: `off` typed into the switch is a JSON `false` on the project rung, carrying the
/// project row's token.
#[tokio::test]
async fn e_then_off_then_enter_sends_set_setting_false_on_the_project_rung() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::BoxHostname));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "off");
    bench.key(&mut section, "enter");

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
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::BoxHostname);
    assert_eq!(*value, Value::Bool(false));
    assert_eq!(*expected, Some(project_token(&snapshot)));
}

/// MOD-89 D4: `on` typed into the env-files switch is a JSON `true` on the project rung, carrying
/// the project row's token — the same kind-driven parse as `box_hostname`.
#[tokio::test]
async fn e_then_on_then_enter_sends_set_setting_true_for_allow_env_files() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::AllowEnvFiles));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "on");
    bench.key(&mut section, "enter");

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
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::AllowEnvFiles);
    assert_eq!(*value, Value::Bool(true));
    assert_eq!(*expected, Some(project_token(&snapshot)));
}

/// MOD-163 D19: `memory_capture` is listed on both rungs and `e` sets it on each, the `App` write
/// passing `expected: None` (0002 seeds no row) and the project write the project row's token.
/// Once the `App` row holds `false`, a project row that holds nothing names that rung, not
/// `default`.
#[tokio::test]
async fn memory_capture_is_listed_and_set_on_both_rungs() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    move_to(&bench, &mut section, app_row(SettingKey::MemoryCapture));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "off");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            scope,
            rung,
            key,
            value,
            expected,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::MemoryCapture);
    assert_eq!(*value, Value::Bool(false));
    assert_eq!(
        *expected, None,
        "no `app_setting` row: `expected: None` is the token"
    );

    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, project_row(SettingKey::MemoryCapture));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "on");
    bench.key(&mut section, "enter");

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
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::MemoryCapture);
    assert_eq!(*value, Value::Bool(true));
    assert_eq!(*expected, Some(project_token(&snapshot)));

    let off = applied(
        &backend,
        set_app(SettingKey::MemoryCapture, json!(false), None),
    )
    .await;
    assert_eq!(
        off.app_entry(SettingKey::MemoryCapture)
            .expect("the snapshot carries all fifteen keys")
            .value,
        Some(json!(false))
    );
    let (bench, section) = bench_from(&off).await;
    let frame = bench.render_section(&section, 100);
    let app_setting = label::setting_source(BudgetSource::AppSetting);
    assert!(
        row_of(&frame, SettingKey::MemoryCapture, 0)
            .contains(&format!("false | off ({app_setting})")),
        "the App row holds the switch: {frame}"
    );
    assert!(
        row_of(&frame, SettingKey::MemoryCapture, 1)
            .contains(&format!("unset | off ({app_setting})")),
        "the project inherits it and names the App rung: {frame}"
    );
}

/// MOD-141 M2 D5: `compete_fan_out` is listed on the `App` rung only, and `e` sets it there with
/// `expected: None` (0002 seeds no row). Once the `App` row holds `true` the row reads `on` and
/// names that rung; the project group never lists the key.
#[tokio::test]
async fn compete_fan_out_is_listed_on_the_app_rung_only_and_set_there() {
    let backend = demo();
    let (bench, mut section, _) = bench_with(&backend).await;
    move_to(&bench, &mut section, app_row(SettingKey::CompeteFanOut));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "on");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            scope,
            rung,
            key,
            value,
            expected,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::CompeteFanOut);
    assert_eq!(*value, Value::Bool(true));
    assert_eq!(
        *expected, None,
        "no `app_setting` row: `expected: None` is the token"
    );

    let on = applied(
        &backend,
        set_app(SettingKey::CompeteFanOut, json!(true), None),
    )
    .await;
    assert_eq!(
        on.app_entry(SettingKey::CompeteFanOut)
            .expect("the snapshot carries all fifteen keys")
            .value,
        Some(json!(true))
    );
    let (bench, section) = bench_from(&on).await;
    let frame = bench.render_section(&section, 100);
    let app_setting = label::setting_source(BudgetSource::AppSetting);
    assert!(
        row_of(&frame, SettingKey::CompeteFanOut, 0)
            .contains(&format!("true | on ({app_setting})")),
        "the re-read shows the App row's switch: {frame}"
    );
    let listed = value_rows(&frame)
        .into_iter()
        .filter(|line| line.split_whitespace().next() == Some(SettingKey::CompeteFanOut.key()))
        .count();
    assert_eq!(
        listed, 1,
        "the App row alone; the project group has no `compete_fan_out` row: {frame}"
    );
    assert!(
        project_keys().all(|key| key != SettingKey::CompeteFanOut),
        "the project rung refuses the key, so no project lists it"
    );
}

/// MOD-122 M3 D6 (T7): `log_retention_days` is listed on the `App` rung only, with its help, and
/// `e` sets it there as a JSON number with `expected: None` (0002 seeds no row). The re-read
/// shows the App row; the seam refuses a day count the shipper would ignore.
#[tokio::test]
async fn log_retention_days_is_listed_on_the_app_rung_only_and_set_there() {
    let key = SettingKey::LogRetentionDays;
    let backend = demo();
    let (bench, mut section, _) = bench_with(&backend).await;
    move_to(&bench, &mut section, app_row(key));

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, key, 0).contains("unset | 14 (default)"),
        "fourteen days until the App row says otherwise: {frame}"
    );
    let help = flat(&frame);
    assert!(
        help.contains("Days stored logs and activity events are kept; all boxes"),
        "the row's help: {frame}"
    );
    assert!(help.contains("range 1..=365 days"), "{frame}");
    assert!(help.contains("rungs app"), "{frame}");
    assert!(!help.contains("rungs app|project"), "{frame}");

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "30");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            scope,
            rung,
            key: written,
            value,
            expected,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*written, key);
    assert_eq!(
        *value,
        json!(30),
        "a JSON number, the shape the shipper's `as_u64` reads"
    );
    assert_eq!(
        *expected, None,
        "no `app_setting` row: `expected: None` is the token"
    );

    let kept = applied(&backend, set_app(key, json!(30), None)).await;
    assert_eq!(
        kept.app_entry(key)
            .expect("the snapshot carries all fifteen keys")
            .value,
        Some(json!(30))
    );
    assert_eq!(kept.app_map().get(key.key()), Some(&json!(30)));
    let (bench, section) = bench_from(&kept).await;
    let frame = bench.render_section(&section, 100);
    let app_setting = label::setting_source(BudgetSource::AppSetting);
    assert!(
        row_of(&frame, key, 0).contains(&format!("30 | 30 ({app_setting})")),
        "the re-read shows the App row: {frame}"
    );
    let listed = value_rows(&frame)
        .into_iter()
        .filter(|line| line.split_whitespace().next() == Some(key.key()))
        .count();
    assert_eq!(
        listed, 1,
        "the App row alone; no project lists `log_retention_days`: {frame}"
    );
    assert!(project_keys().all(|candidate| candidate != key));

    for (days, sentence) in [
        (json!(0), "`log_retention_days` = 0 is outside 1..=365 days"),
        (
            json!(366),
            "`log_retention_days` = 366 is outside 1..=365 days",
        ),
        (
            json!("30"),
            "`log_retention_days` must be a JSON integer, got \"30\"",
        ),
    ] {
        let token = app_token(&kept, key);
        let (request, message) =
            refusal(serve(&backend, &set_app(key, days.clone(), Some(token))).await);
        assert_eq!(request, "set_setting");
        assert!(
            message.contains(sentence),
            "{days} is refused with the validator's sentence: {message}"
        );
    }
}

/// MOD-166 M1 D9 (T4): `memory_suspect_retire_days` is listed on both rungs with its help and
/// reads `14 (default)` until a rung holds a value. `e` sets it on the `App` rung as a JSON number
/// with `expected: None` (0002 seeds no row); the App row then answers for the project too, a
/// project value beats it on the project row, and the seam refuses a day count outside `1..=365`.
#[tokio::test]
async fn memory_suspect_retire_days_is_listed_on_both_rungs_and_the_project_beats_the_app() {
    let key = SettingKey::MemorySuspectRetireDays;
    let backend = demo();
    let (bench, mut section, _) = bench_with(&backend).await;
    move_to(&bench, &mut section, app_row(key));

    let frame = bench.render_section(&section, 100);
    for nth in [0, 1] {
        assert!(
            row_of(&frame, key, nth).contains("unset | 14 (default)"),
            "row {nth} reads fourteen days until a rung says otherwise: {frame}"
        );
    }
    let help = flat(&frame);
    assert!(
        help.contains("Days a suspect memory entry waits before the freshness sweep retires it"),
        "the row's help: {frame}"
    );
    assert!(help.contains("range 1..=365 days"), "{frame}");
    assert!(help.contains("rungs app|project"), "{frame}");
    assert!(project_keys().any(|candidate| candidate == key));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "30");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            scope,
            rung,
            key: written,
            value,
            expected,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*written, key);
    assert_eq!(*value, json!(30), "a JSON number");
    assert_eq!(
        *expected, None,
        "no `app_setting` row: `expected: None` is the token"
    );

    let thirty = applied(&backend, set_app(key, json!(30), None)).await;
    let (bench, section) = bench_from(&thirty).await;
    let frame = bench.render_section(&section, 100);
    let app_setting = label::setting_source(BudgetSource::AppSetting);
    assert!(
        row_of(&frame, key, 0).contains(&format!("30 | 30 ({app_setting})")),
        "the re-read shows the App row: {frame}"
    );
    assert!(
        row_of(&frame, key, 1).contains(&format!("unset | 30 ({app_setting})")),
        "the project inherits it and names the App rung: {frame}"
    );

    let seven = applied(&backend, set_project(key, json!(7), project_token(&thirty))).await;
    let (bench, section) = bench_from(&seven).await;
    let frame = bench.render_section(&section, 100);
    let project = label::setting_source(BudgetSource::Project);
    assert!(
        row_of(&frame, key, 0).contains(&format!("30 | 30 ({app_setting})")),
        "the App row keeps its own value: {frame}"
    );
    assert!(
        row_of(&frame, key, 1).contains(&format!("7 | 7 ({project})")),
        "the project value beats the App row: {frame}"
    );

    for (days, sentence) in [
        (
            json!(0),
            "`memory_suspect_retire_days` = 0 is outside 1..=365 days",
        ),
        (
            json!(366),
            "`memory_suspect_retire_days` = 366 is outside 1..=365 days",
        ),
    ] {
        let (request, message) = refusal(
            serve(
                &backend,
                &set_project(key, days.clone(), project_token(&seven)),
            )
            .await,
        );
        assert_eq!(request, "set_setting");
        assert!(
            message.contains(sentence),
            "{days} is refused with the validator's sentence: {message}"
        );
    }
}
