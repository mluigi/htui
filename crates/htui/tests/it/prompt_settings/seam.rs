//! The `seam` topic of `prompt_settings`.

use super::*;

/// `REQUEST_NAMES` is what `StoreRequest::name` answers for the three, in variant order, and no
/// two of them share a name — the `Failed` routing the section does is by name alone (D7).
#[test]
fn prompt_settings_names_are_stable() {
    let names: Vec<&'static str> = prompt_requests().iter().map(StoreRequest::name).collect();

    assert_eq!(names, REQUEST_NAMES);

    let unique: BTreeSet<&'static str> = names.iter().copied().collect();
    assert_eq!(unique.len(), REQUEST_NAMES.len(), "three distinct names");
}

/// The shape of one read (D3/D4): fifteen `App` entries in `SettingKey::app_keys` order (`0002`'s
/// ten plus MOD-163's `memory_capture`, MOD-141's `compete_fan_out`, MOD-164's `light_model`,
/// MOD-122's `log_retention_days` and MOD-166's `memory_suspect_retire_days`; the test keeps the
/// name it was given at eleven), all empty on a fresh `MemStore` (F-7), the
/// agent registry the `light_model` row cycles through (MOD-164 D7), and one project
/// entry per scope project carrying exactly the keys the `Project` rung accepts, in
/// [`project_keys`] order — `allow_env_files` first (MOD-89 D4), then `box_hostname` (MOD-33
/// D276), then `collect_confirm_paths` (MOD-44 M3 P44), then `integrate` (MOD-133 M2 E7), then
/// `memory_capture` (MOD-163 D19), then `memory_suspect_retire_days` (MOD-166 M1 D9).
///
/// MOD-136 M1 S11: after the scope's projects comes the workspace's scope row, holding only
/// `coordinator` (the one key a scope row carries), so the workspace's coordinator has the same
/// setting a project's has.
///
/// The demo project's own blob already holds `token_budget`, so the ninth project value is a
/// stored number rather than `None` — which is what makes the `project_key` mapping of D2
/// observable from the first read.
#[tokio::test]
async fn the_demo_snapshot_has_eleven_app_entries_and_five_keys_per_project() {
    let snapshot = demo_settings(&demo()).await;

    assert_eq!(snapshot.app.len(), 15);
    let names: Vec<&str> = snapshot
        .agents
        .iter()
        .map(|summary| summary.agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["agy", "claude", "claude-cli"],
        "the same read carries the agents, by name (MOD-164 D7)"
    );
    let keys: Vec<SettingKey> = snapshot.app.iter().map(|entry| entry.key).collect();
    assert_eq!(keys, SettingKey::app_keys().collect::<Vec<_>>());
    for entry in &snapshot.app {
        assert_eq!(entry.value, None, "`{:?}` holds nothing", entry.key);
        assert_eq!(entry.updated_at, None, "`{:?}` has no row", entry.key);
    }

    assert_eq!(
        snapshot.projects.len(),
        2,
        "the scope's one project, then the workspace's scope row (MOD-136 M1 S11)"
    );
    let project = &snapshot.projects[0];
    assert_eq!(project.project.id, ids::PROJECT_VULKAN);

    let value_keys: Vec<SettingKey> = project.values.iter().map(|value| value.key).collect();
    assert_eq!(value_keys, project_keys().collect::<Vec<_>>());
    assert_eq!(
        value_keys,
        vec![
            SettingKey::AllowEnvFiles,
            SettingKey::BoxHostname,
            SettingKey::CollectConfirmPaths,
            SettingKey::Coordinator,
            SettingKey::Integrate,
            SettingKey::MemoryCapture,
            SettingKey::MemorySuspectRetireDays,
            SettingKey::UpstreamHops,
            SettingKey::TokenBudget
        ]
    );
    for value in &project.values[0..=7] {
        assert_eq!(value.value, None, "`{:?}` holds nothing", value.key);
    }
    assert_eq!(project.values[8].value, Some(json!(120_000)));
    assert!(
        !project.has_remote,
        "the demo holds no repo, so no remote (MOD-133 M2 E9)"
    );

    let scope_row = &snapshot.projects[1];
    assert_eq!(
        scope_row.project.owner_workspace_id,
        Some(ids::WORKSPACE_GRAPHICS),
        "the scope row of the scope's workspace, appended after the real projects"
    );
    let scope_keys: Vec<SettingKey> = scope_row.values.iter().map(|value| value.key).collect();
    assert_eq!(scope_keys, [SettingKey::Coordinator]);
    assert_eq!(
        scope_row.values[0].value, None,
        "`coordinator` holds nothing"
    );
    assert!(!scope_row.has_remote, "a scope row holds no repo");
}

/// MOD-133 M2 E7: `has_remote` is whether any repo of the project carries a non-blank remote URL;
/// a repo without one, or with a blank one, does not count.
#[tokio::test]
async fn has_remote_reads_the_projects_repos() {
    let backend = demo();
    for (name, remote, expected) in [
        ("bare", None, false),
        ("blank", Some("  "), false),
        ("core", Some("https://example.com/o/core.git"), true),
    ] {
        serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: name.to_owned(),
                remote_url: remote.map(str::to_owned),
                default_branch: Some("main".to_owned()),
                is_primary: false,
                vcs: htui_core::model::Vcs::Git,
            },
        )
        .await;
        let snapshot = demo_settings(&backend).await;
        assert_eq!(
            snapshot.projects[0].has_remote, expected,
            "after `{name}` ({remote:?})"
        );
    }
}

/// `app_map` is the shape `Backend::app_settings` hands the resolvers: only the entries that carry
/// a value, keyed by `SettingSpec::key` (D6).
#[tokio::test]
async fn app_map_holds_only_entries_with_a_value() {
    let backend = demo();

    let snapshot = settings(
        serve(
            &backend,
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::MaxSkillTokens,
                value: json!(4_000),
                expected: None,
            },
        )
        .await,
    );

    let map = snapshot.app_map();
    assert_eq!(map.len(), 1, "thirteen entries hold nothing: {map:?}");
    assert_eq!(map.get("max_skill_tokens"), Some(&json!(4_000)));
}

/// A scope id that names no project is skipped rather than failing the read (D3), the same
/// treatment `catalogue::snapshot` gives a torn read.
#[tokio::test]
async fn an_unknown_project_id_is_skipped() {
    let mut scope = vulkan_scope();
    scope.project_ids.push(ProjectId::new());

    let snapshot = settings(serve(&demo(), &StoreRequest::PromptSettings(scope)).await);

    assert_eq!(
        snapshot.projects.len(),
        2,
        "the demo project and the scope row; the unknown id is neither"
    );
    assert_eq!(snapshot.projects[0].project.id, ids::PROJECT_VULKAN);
    assert_eq!(
        snapshot.projects[1].project.owner_workspace_id,
        Some(ids::WORKSPACE_GRAPHICS)
    );
}

/// `expected: None` is "I expect no row" and applies only while there is none (F-2): the second
/// set of the same shape is a compare-and-set miss, and so is a set re-using a token the applied
/// write has already replaced (PRD D8).
#[tokio::test]
async fn set_setting_on_app_with_no_row_applies_then_the_old_token_is_stale() {
    let backend = demo();

    let applied = settings(serve(&backend, &set_budget(None)).await);
    let entry = applied
        .app_entry(SettingKey::TokenBudget)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(entry.value, Some(json!(5_000)));
    let first = app_token(&applied, SettingKey::TokenBudget);

    let missed = stale(serve(&backend, &set_budget(None)).await);
    assert_eq!(
        app_token(&missed, SettingKey::TokenBudget),
        first,
        "a miss changes nothing"
    );

    let again = settings(serve(&backend, &set_budget(Some(first))).await);
    let second = app_token(&again, SettingKey::TokenBudget);
    assert_ne!(second, first, "an applied write moves the token");

    let dead = stale(serve(&backend, &set_budget(Some(first))).await);
    assert_eq!(app_token(&dead, SettingKey::TokenBudget), second);
}

/// A clear returns the entry to the state D4 gives its own type: no value and no token, which is
/// the state the next set must pass `expected: None` for.
#[tokio::test]
async fn clear_setting_on_app_returns_the_entry_to_none() {
    let backend = demo();
    let set = StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key: SettingKey::MaxSkillTokens,
        value: json!(4_000),
        expected: None,
    };

    let applied = settings(serve(&backend, &set).await);
    let token = app_token(&applied, SettingKey::MaxSkillTokens);

    let cleared = settings(
        serve(
            &backend,
            &StoreRequest::ClearSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::MaxSkillTokens,
                expected: token,
            },
        )
        .await,
    );
    let entry = cleared
        .app_entry(SettingKey::MaxSkillTokens)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(entry.value, None);
    assert_eq!(entry.updated_at, None);
    assert!(cleared.app_map().is_empty());

    let reset = settings(serve(&backend, &set).await);
    assert_eq!(
        reset
            .app_entry(SettingKey::MaxSkillTokens)
            .expect("the snapshot carries all fifteen keys")
            .value,
        Some(json!(4_000)),
        "the rung is writable again with `expected: None`"
    );
}

/// H-1, pinned rather than discovered later: on the `App` rung a token for a row that was
/// **cleared** elsewhere is a `NotFound`, not a `Stale` — there is no row to hand back — so the
/// section's reload-and-retry habit never runs and the seam's own sentence is what it shows.
///
/// Open item O-3 names the seam change (a `Stale` able to carry "no row") that would close it.
#[tokio::test]
async fn a_token_over_a_cleared_app_row_answers_failed_not_found() {
    let backend = demo();

    let applied = settings(serve(&backend, &set_budget(None)).await);
    let token = app_token(&applied, SettingKey::TokenBudget);
    let _ = settings(
        serve(
            &backend,
            &StoreRequest::ClearSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::TokenBudget,
                expected: token,
            },
        )
        .await,
    );

    let (request, message) = refusal(serve(&backend, &set_budget(Some(token))).await);

    assert_eq!(request, "set_setting");
    assert!(
        message.contains("app_setting"),
        "the sentence names the table: {message}"
    );
    assert!(
        message.contains("not found"),
        "a dead token is a missing row, not a stale one: {message}"
    );
}

/// M1's live coordinate 2, from the request layer: `prompt_upstream_hops` is stored in a project
/// under `upstream_hops` because `setting()` applies `SettingSpec::project_key` (D2), and the
/// key-level merge leaves the blob's other keys alone (PRD `:370`).
#[tokio::test]
async fn set_setting_on_project_stores_under_the_project_key_and_keeps_foreign_keys() {
    let backend = demo();

    let before = demo_settings(&backend).await;
    let project = &before.projects[0];
    let token = project.project.updated_at;
    // The fixture's blob already carries keys this milestone never writes, so the merge is
    // observable without seeding one first.
    assert_eq!(
        project.project.settings.get("retention_days"),
        Some(&Value::Null)
    );
    assert_eq!(
        project.project.settings.get("keep_raw_events"),
        Some(&json!(false))
    );

    let after = settings(
        serve(
            &backend,
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::Project(ids::PROJECT_VULKAN),
                key: SettingKey::UpstreamHops,
                value: json!(2),
                expected: Some(token),
            },
        )
        .await,
    );

    let entry = &after.projects[0];
    let blob = &entry.project.settings;
    assert_eq!(blob.get("upstream_hops"), Some(&json!(2)));
    assert_eq!(
        blob.get("prompt_upstream_hops"),
        None,
        "the App spelling is a key `resolve_hops` never looks at: {blob}"
    );
    assert_eq!(blob.get("retention_days"), Some(&Value::Null));
    assert_eq!(blob.get("keep_raw_events"), Some(&json!(false)));
    assert_eq!(blob.get("token_budget"), Some(&json!(120_000)));

    assert_eq!(entry.values[7].key, SettingKey::UpstreamHops);
    assert_eq!(entry.values[7].value, Some(json!(2)));
    assert_ne!(
        entry.project.updated_at, token,
        "the project's own token is what a project-rung write moves"
    );
}

/// MOD-33 D267/D276: the switch is a JSON boolean in the project's blob, written through the same
/// key-level merge, and the reader's own resolver takes it.
#[tokio::test]
async fn set_setting_box_hostname_on_a_project_stores_a_boolean_and_keeps_foreign_keys() {
    let backend = demo();

    let before = demo_settings(&backend).await;
    let token = before.projects[0].project.updated_at;

    let after = settings(
        serve(
            &backend,
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::Project(ids::PROJECT_VULKAN),
                key: SettingKey::BoxHostname,
                value: json!(false),
                expected: Some(token),
            },
        )
        .await,
    );

    let entry = &after.projects[0];
    let blob = &entry.project.settings;
    assert_eq!(blob.get("box_hostname"), Some(&json!(false)));
    assert_eq!(blob.get("retention_days"), Some(&Value::Null));
    assert_eq!(blob.get("keep_raw_events"), Some(&json!(false)));
    assert_eq!(blob.get("token_budget"), Some(&json!(120_000)));

    assert_eq!(entry.values[1].key, SettingKey::BoxHostname);
    assert_eq!(entry.values[1].value, Some(json!(false)));
    assert!(
        !resolve_box_hostname(Some(blob)),
        "the reader sees the switch off: {blob}"
    );
    assert_ne!(
        entry.project.updated_at, token,
        "the project's own token is what a project-rung write moves"
    );
}

/// MOD-89 D4: `allow_env_files` is a JSON boolean in the project's blob, written through the same
/// key-level merge as `box_hostname`, and the engine's own resolver takes it.
#[tokio::test]
async fn set_setting_allow_env_files_on_a_project_stores_a_boolean_and_keeps_foreign_keys() {
    let backend = demo();

    let before = demo_settings(&backend).await;
    let token = before.projects[0].project.updated_at;

    let after = settings(
        serve(
            &backend,
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::Project(ids::PROJECT_VULKAN),
                key: SettingKey::AllowEnvFiles,
                value: json!(true),
                expected: Some(token),
            },
        )
        .await,
    );

    let entry = &after.projects[0];
    let blob = &entry.project.settings;
    assert_eq!(blob.get("allow_env_files"), Some(&json!(true)));
    assert_eq!(blob.get("retention_days"), Some(&Value::Null));
    assert_eq!(blob.get("keep_raw_events"), Some(&json!(false)));
    assert_eq!(blob.get("token_budget"), Some(&json!(120_000)));

    assert_eq!(entry.values[0].key, SettingKey::AllowEnvFiles);
    assert_eq!(entry.values[0].value, Some(json!(true)));
    assert!(
        resolve_allow_env_files(Some(blob)),
        "the reader sees the switch on: {blob}"
    );
    assert_ne!(
        entry.project.updated_at, token,
        "the project's own token is what a project-rung write moves"
    );
}

/// MOD-89 D4: the switch is project-only, so the seam refuses it on the App rung with its own
/// rung sentence — there is no `app_setting` row for a provider-less default to live in.
#[tokio::test]
async fn allow_env_files_is_refused_on_the_app_rung() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::AllowEnvFiles,
                value: json!(true),
                expected: None,
            },
        )
        .await,
    );

    assert_eq!(request, "set_setting");
    assert!(
        message.contains("`allow_env_files` is not accepted on the app rung"),
        "the seam's own refusal: {message}"
    );
}

/// Every bound is the store's (D11): the section checks shape only, and the range sentence reaches
/// the editor with the key and the range in it.
#[tokio::test]
async fn an_out_of_range_value_is_refused_with_the_seams_sentence() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::TokenBudget,
                value: json!(0),
                expected: None,
            },
        )
        .await,
    );

    assert_eq!(request, "set_setting");
    assert!(
        message.contains("`token_budget` = 0 is outside 1..="),
        "the key and the floor: {message}"
    );
    assert!(message.contains("tokens"), "and the unit: {message}");
}

/// H-10: a fraction typed as the basis points its range is written in is refused by the rounding
/// the reader does, and the refusal names both numbers — which is why D12 renders both units.
#[tokio::test]
async fn a_fraction_typed_as_basis_points_is_refused_by_rounding() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::App,
                key: SettingKey::PromptReserveFraction,
                value: json!(1_000.0),
                expected: None,
            },
        )
        .await,
    );

    assert_eq!(request, "set_setting");
    assert!(
        message.contains("rounds to 10000000 bp, outside 0..=5000 bp"),
        "the rounding is what refuses it: {message}"
    );
}

/// `rung_refusal` is the seam's own gate (D9): a key offered on a rung its spec refuses answers
/// that sentence, whatever the token.
#[tokio::test]
async fn a_key_on_a_rung_its_spec_refuses_answers_the_rung_sentence() {
    let backend = demo();
    let token = demo_settings(&backend).await.projects[0].project.updated_at;

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::SetSetting {
                scope: vulkan_scope(),
                rung: SettingRung::Project(ids::PROJECT_VULKAN),
                key: SettingKey::MaxSkillTokens,
                value: json!(1),
                expected: Some(token),
            },
        )
        .await,
    );

    assert_eq!(request, "set_setting");
    assert!(
        message.contains("`max_skill_tokens` is not accepted on the project rung"),
        "the seam's own refusal: {message}"
    );
}

/// Offline, each of the three is refused by its own name with MOD-25's one sentence:
/// `Backend::writer()` is `None`, so `serve` never reaches the seam — the read included.
#[tokio::test]
async fn offline_refuses_all_three_by_name() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(
        root.path(),
        "prompt-settings-offline",
        PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };

    for (request, name) in prompt_requests().into_iter().zip(REQUEST_NAMES) {
        let (refused, message) = refusal(serve(&backend, &request).await);
        assert_eq!(refused, name);
        assert!(
            message.contains(DATABASE_UNREACHABLE),
            "`{name}` is refused with MOD-25's sentence: {message}"
        );
    }
}

/// `prompt_settings::serve` is reachable only through `try_serve`'s three or-ed patterns, so a
/// request from anywhere else is told which one it sent rather than panicking.
#[tokio::test]
async fn serve_refuses_a_foreign_request_by_name() {
    let err = prompt_settings::serve(&demo(), &StoreRequest::Catalogue(nil_scope()))
        .await
        .expect_err("a catalogue request is not this module's");

    assert_eq!(
        err,
        StoreError::Backend("not a prompt settings request: catalogue".to_owned())
    );
}

/// The store difference D16 exists for: a migrated Postgres holds all ten seeded `app_setting`
/// rows before anything writes one, so each of those entries carries a value **and** a token, and
/// the map the resolvers read is the compiled default table verbatim. MOD-163's `memory_capture`
/// (D19), MOD-141's `compete_fan_out` (M2 D5), MOD-164's `light_model` (D7) and MOD-122's
/// `log_retention_days` (M3 D6) are the four `App` keys past the ten and have no seed row: no
/// value, no token, and each reader falls through to its compiled default.
///
/// Skipped, not failed, with `HTUI_TEST_DATABASE_URL` unset.
#[tokio::test(flavor = "multi_thread")]
async fn a_migrated_postgres_presents_ten_seeded_app_rows_and_an_unseeded_memory_capture() {
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };

    let agents = db.store.agents().await.expect("the seeded agents");
    let snapshot = prompt_settings::snapshot(&db.store, agents, &vulkan_scope())
        .await
        .expect("one read of the migrated scope");

    assert_eq!(snapshot.app.len(), 15);
    let capture = snapshot
        .app_entry(SettingKey::MemoryCapture)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(capture.value, None, "0002 seeds no `memory_capture` row");
    assert_eq!(capture.updated_at, None, "so a set passes `expected: None`");
    let compete = snapshot
        .app_entry(SettingKey::CompeteFanOut)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(compete.value, None, "0002 seeds no `compete_fan_out` row");
    assert_eq!(compete.updated_at, None, "so a set passes `expected: None`");
    let light = snapshot
        .app_entry(SettingKey::LightModel)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(light.value, None, "0002 seeds no `light_model` row");
    assert_eq!(light.updated_at, None, "so a set passes `expected: None`");
    assert!(!snapshot.agents.is_empty(), "the seeded agents come along");
    let retention = snapshot
        .app_entry(SettingKey::LogRetentionDays)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(
        retention.value, None,
        "0002 seeds no `log_retention_days` row"
    );
    assert_eq!(
        retention.updated_at, None,
        "so a set passes `expected: None`"
    );
    let suspect = snapshot
        .app_entry(SettingKey::MemorySuspectRetireDays)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(
        suspect.value, None,
        "0002 seeds no `memory_suspect_retire_days` row"
    );
    assert_eq!(suspect.updated_at, None, "so a set passes `expected: None`");
    let unseeded = [
        SettingKey::MemoryCapture,
        SettingKey::CompeteFanOut,
        SettingKey::LightModel,
        SettingKey::LogRetentionDays,
        SettingKey::MemorySuspectRetireDays,
    ];
    for entry in snapshot
        .app
        .iter()
        .filter(|entry| !unseeded.contains(&entry.key))
    {
        assert!(
            entry.value.is_some(),
            "`{:?}` is seeded by migration 0002",
            entry.key
        );
        assert!(
            entry.updated_at.is_some(),
            "`{:?}` therefore has a token, so a set carries one",
            entry.key
        );
    }

    let expected: BTreeMap<String, Value> = DEFAULTS
        .as_rows()
        .into_iter()
        .filter(|(key, _)| !unseeded.iter().any(|skip| skip.key() == *key))
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    assert_eq!(snapshot.app_map(), expected);

    db.drop_db().await;
}
