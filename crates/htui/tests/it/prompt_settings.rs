//! `Settings > Prompt`, from the worker side out (MOD-15 milestone 5, D16).
//!
//! The worker half drives `htui::store_worker::serve` directly over a `Backend`, exactly as
//! `tests/kinds.rs` does: one request in, one reply out, no channels and no shell. The section
//! half is milestone 5's task 2 and follows it below, through a `Harness` for the frames a user
//! sees and a `SectionBench` for the keys and replies a frame cannot show.
//!
//! The worker half's last case is Postgres-gated and returns without asserting when
//! `HTUI_TEST_DATABASE_URL` is unset, as every other Postgres-backed suite in this crate does: it
//! is the only store where the ten seeded `app_setting` rows exist before anything writes one
//! (`0002_agent_probe.sql:68-79`), and therefore the only one where a set carries a token rather
//! than `expected: None`. MOD-163's `memory_capture`, MOD-141's `compete_fan_out`, MOD-164's
//! `light_model` and MOD-122's `log_retention_days` are the four `App` keys past `0002`'s ten and
//! have no seed row, so each is `expected: None` on both stores.
#![cfg(feature = "testkit")]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use htui::app::{Action, Handled};
use htui::prompt_settings::{self, REQUEST_NAMES, SettingsSnapshot, project_keys};
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::kit::label;
use htui::ui::tabs::settings::{
    AgentsSection, HierarchySection, KindsSection, PromptSection, SettingsSection, SettingsTab,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    AgentId, AgentSummary, IntegrateMode, ProjectId, Scope, WorkspaceId, collect_confirm_paths,
};
use htui_core::prompt::settings::{
    resolve_allow_env_files, resolve_box_hostname, resolve_coordinator,
};
use htui_core::prompt::{
    BudgetSource, DEFAULTS, LightModel, Rungs, SettingKey, resolve_light_model,
};
use htui_core::store::{MemStore, SettingRung, StoreError};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::{Value, json};

/// The demo world behind a memory backend: `MemStore` starts with an empty `app_settings` map and
/// the fixture seeds none (F-7), so every `App` entry is `None` until a test writes one.
fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The scope the section renders in the demo world: the Graphics workspace and its one project.
fn vulkan_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    }
}

/// The empty scope every name-only request is built against: the three names are a property of
/// the enum, not of a store.
fn nil_scope() -> Scope {
    Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    }
}

/// The snapshot an applied reply carries, or a panic naming what came back instead.
#[track_caller]
fn settings(reply: StoreReply) -> SettingsSnapshot {
    match reply {
        StoreReply::PromptSettings(snapshot) => *snapshot,
        other => panic!("expected prompt settings: {other:?}"),
    }
}

/// The snapshot a compare-and-set miss carries, or a panic naming what came back instead.
#[track_caller]
fn stale(reply: StoreReply) -> SettingsSnapshot {
    match reply {
        StoreReply::PromptSettingsStale(snapshot) => *snapshot,
        other => panic!("expected a stale reply: {other:?}"),
    }
}

/// The `Failed` reply's `(request, message)`, or a panic naming what came back instead.
#[track_caller]
fn refusal(reply: StoreReply) -> (&'static str, String) {
    match reply {
        StoreReply::Failed { request, message } => (request, message),
        other => panic!("expected a refusal: {other:?}"),
    }
}

/// One read of the demo scope.
async fn demo_settings(backend: &Backend) -> SettingsSnapshot {
    settings(serve(backend, &StoreRequest::PromptSettings(vulkan_scope())).await)
}

/// The `App` rung's compare-and-set token for one key, or a panic: a test that asks for it has
/// just applied a write, so the entry must carry one.
#[track_caller]
fn app_token(snapshot: &SettingsSnapshot, key: SettingKey) -> DateTime<Utc> {
    snapshot
        .app_entry(key)
        .expect("the snapshot carries all fifteen keys")
        .updated_at
        .expect("an applied write leaves the row a token")
}

/// A set of `token_budget` on the `App` rung against the token held (or `None` for "no row").
fn set_budget(expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key: SettingKey::TokenBudget,
        value: json!(5_000),
        expected,
    }
}

/// One of each of the three, in [`REQUEST_NAMES`] order. The scope is nil where the request never
/// reaches a store.
fn prompt_requests() -> Vec<StoreRequest> {
    vec![
        StoreRequest::PromptSettings(nil_scope()),
        StoreRequest::SetSetting {
            scope: nil_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            value: json!(1),
            expected: None,
        },
        StoreRequest::ClearSetting {
            scope: nil_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            expected: Utc::now(),
        },
    ]
}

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

// -------------------------------------------------------------------------------------------
// ---- section (T2) ----
//
// The same settings from the other end: a `Harness` for the frames a user sees and a
// `SectionBench` for the keys and replies a frame cannot show (a request that was emitted, a
// scope that moved).
//
// A section holds no store (`R-NF-3`), so a test that needs a stored value seeds it through
// `store_worker::serve` and hands the section the snapshot that came back — exactly the path the
// shell takes.
// -------------------------------------------------------------------------------------------

/// A settled Settings tab over `store`, all four sections registered and the strip already cycled
/// onto `Prompt` — the product's own registration order (D15), so three `l` are what reach it.
async fn prompt_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
        Box::new(PromptSection::new()),
    ])));
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.key("l");
    harness.settle().await;
    harness
}

/// The scope a [`SectionBench`] issues against: the demo fixture's first workspace, exactly as the
/// bench builds it (the field itself is private).
async fn bench_scope() -> Scope {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    Scope::from_workspace(workspaces.first().expect("the fixture has a workspace"))
}

/// A bench and a section with `snapshot` already delivered as a read's reply.
async fn bench_from(snapshot: &SettingsSnapshot) -> (SectionBench, PromptSection) {
    let bench = SectionBench::new().await;
    let mut section = PromptSection::new();
    feed(&bench, &mut section, snapshot);
    (bench, section)
}

/// A bench, a section and the demo settings already delivered to it.
async fn bench_with(backend: &Backend) -> (SectionBench, PromptSection, SettingsSnapshot) {
    let snapshot = demo_settings(backend).await;
    let (bench, section) = bench_from(&snapshot).await;
    (bench, section, snapshot)
}

/// Hands the section one read's reply and drops whatever it emitted.
fn feed(bench: &SectionBench, section: &mut PromptSection, snapshot: &SettingsSnapshot) {
    bench.reply(
        section,
        &StoreReply::PromptSettings(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
}

/// One write through the worker, and the settings it left behind.
async fn applied(backend: &Backend, request: StoreRequest) -> SettingsSnapshot {
    settings(serve(backend, &request).await)
}

/// A set on the `App` rung of the demo scope.
fn set_app(key: SettingKey, value: Value, expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key,
        value,
        expected,
    }
}

/// A set on the demo project's rung.
fn set_project(key: SettingKey, value: Value, expected: DateTime<Utc>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::Project(ids::PROJECT_VULKAN),
        key,
        value,
        expected: Some(expected),
    }
}

/// A clear on the demo project's rung.
fn clear_project(key: SettingKey, expected: DateTime<Utc>) -> StoreRequest {
    StoreRequest::ClearSetting {
        scope: vulkan_scope(),
        rung: SettingRung::Project(ids::PROJECT_VULKAN),
        key,
        expected,
    }
}

/// The demo project's compare-and-set token as the snapshot carries it.
fn project_token(snapshot: &SettingsSnapshot) -> DateTime<Utc> {
    snapshot.projects[0].project.updated_at
}

/// Which row of the tree one `App` key is: the `app` header is row 0 and the fifteen keys follow in
/// `SettingKey::app_keys` order (D9).
fn app_row(key: SettingKey) -> usize {
    1 + SettingKey::app_keys()
        .position(|candidate| candidate == key)
        .expect("one of the fifteen")
}

/// Which row of the tree one `Project`-rung key of the scope's single project is: the fifteen `App`
/// rows and their header, then the `project` header.
fn project_row(key: SettingKey) -> usize {
    SettingKey::app_keys().count()
        + 2
        + project_keys()
            .position(|candidate| candidate == key)
            .expect("a key the project rung accepts")
}

/// Which row of the tree the workspace's scope row's `coordinator` is (MOD-136 M1 S11): the scope's
/// projects come first, so after the project group and the scope row's own heading.
fn scope_row_row() -> usize {
    SettingKey::app_keys().count() + 2 + project_keys().count() + 1
}

/// Puts the cursor on `row`, from the top.
fn move_to(bench: &SectionBench, section: &mut PromptSection, row: usize) {
    for _ in 0..row {
        bench.key(section, "j");
    }
}

/// Types one key per char into a section, as a user would; a blank is the `space` chord.
fn type_at(bench: &SectionBench, section: &mut dyn SettingsSection, text: &str) {
    for c in text.chars() {
        let chord = if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        bench.key(section, &chord);
    }
}

/// Empties the focused field, whatever it was prefilled with.
fn clear_field(bench: &SectionBench, section: &mut PromptSection) {
    for _ in 0..40 {
        bench.key(section, "backspace");
    }
}

/// One section drawn into a `width`x30 buffer.
///
/// [`SectionBench::render_section`] answers text, and the thing below is a *style*: a clamp line
/// that is not in `theme.error` reads as a row of the tree, and a snapshot records symbols only.
fn drawn(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Buffer {
    let area = Rect::new(0, 0, width, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// What the section drew in the theme's error colour, one entry per row that has any.
fn error_text(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Vec<String> {
    error_lines(&drawn(bench, section, width))
}

/// The cells of a drawn buffer that carry the theme's error foreground, one entry per row that has
/// any — whoever drew it. Shared by the bench-level [`error_text`] and the shell-level
/// [`shell_error_text`], so the two cannot disagree on what "in the error colour" means.
fn error_lines(buffer: &Buffer) -> Vec<String> {
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    (0..buffer.area.height)
        .filter_map(|y| {
            let text: String = (0..buffer.area.width)
                .filter(|x| buffer[(*x, y)].fg == error)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// What the **shell** drew in the theme's error colour: the whole app, not one section on a bench.
///
/// [`Harness::render`] answers text alone, and a sentence that reached the screen in the ordinary
/// colour is a sentence nobody is being asked to act on. Drawn at the harness's own 100x30 so the
/// layout is the one every other `Harness` case photographs.
fn shell_error_text(harness: &mut Harness) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("a test terminal");
    terminal
        .draw(|frame| harness.app().render(frame))
        .expect("the shell draws");
    error_lines(terminal.backend().buffer())
}

/// One frame's lines with the Settings block's border stripped, so a `Harness` frame and a
/// `SectionBench` frame read the same. The right border is `│`, or the scroll bar's `┃` on a row
/// it covers once the tree is taller than the pane.
fn body(frame: &str) -> Vec<&str> {
    frame
        .lines()
        .map(|line| line.strip_prefix('\u{2502}').unwrap_or(line))
        .map(|line| line.strip_suffix(['\u{2502}', '\u{2503}']).unwrap_or(line))
        .collect()
}

/// The kit form's gutter on the focused row (MOD-115 M3 D3).
const GUTTER: char = '\u{258c}';

/// A form row's text after its one-cell gutter (blank, or `▌` on the focused row) and, for a
/// group's row, the two cells it sits in from its heading (RV2 L4); `None` for a line that is not
/// a row: the help and error lines under a row are indented to its value column.
fn row_text(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix(GUTTER)
        .or_else(|| line.strip_prefix(' '))?;
    let rest = ungrouped(rest);
    (!rest.is_empty() && !rest.starts_with(' ')).then_some(rest)
}

/// The cells a group's rows sit in from its heading (RV2 L4).
const GROUP_INDENT: &str = "  ";

/// `rest` without a group row's indent, when it has one.
fn ungrouped(rest: &str) -> &str {
    rest.strip_prefix(GROUP_INDENT)
        .filter(|row| !row.starts_with(' '))
        .unwrap_or(rest)
}

/// The value rows of the frame: every form row whose label is a registry key.
fn value_rows(frame: &str) -> Vec<&str> {
    body(frame)
        .into_iter()
        .filter_map(row_text)
        .filter(|line| SettingKey::from_key(line.split_whitespace().next().unwrap_or("")).is_some())
        .collect()
}

/// Whether the frame heads a group `name` (the kit form's heading row).
fn has_heading(frame: &str, name: &str) -> bool {
    body(frame)
        .into_iter()
        .filter_map(row_text)
        .any(|line| line.trim_end() == name)
}

/// The text of the open editor's row for `key`: the focused row, its label the key, its value the
/// field (MOD-115 M3: the field is on the row it edits, not in a pane under the tree).
#[track_caller]
fn field_of(frame: &str, key: SettingKey) -> String {
    body(frame)
        .into_iter()
        .filter_map(|line| line.strip_prefix(GUTTER))
        .find_map(|line| ungrouped(line).strip_prefix(key.key()))
        .map(|rest| rest.trim().to_owned())
        .unwrap_or_else(|| panic!("no open field for `{key}`: {frame}"))
}

/// The frame as one line of words: a help line wraps under its row, so a sentence is asserted
/// across the wrap.
fn flat(frame: &str) -> String {
    body(frame)
        .into_iter()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The body lines from the focused row on: the row, then what the form put under it.
#[track_caller]
fn from_focus(frame: &str) -> Vec<&str> {
    let lines = body(frame);
    let at = lines
        .iter()
        .position(|line| line.starts_with(GUTTER))
        .unwrap_or_else(|| panic!("no focused row: {frame}"));
    lines[at..].to_vec()
}

/// The row of one key, or a panic naming the frame that has none.
#[track_caller]
fn row_of(frame: &str, key: SettingKey, nth: usize) -> &str {
    let rows: Vec<&str> = value_rows(frame)
        .into_iter()
        .filter(|line| line.split_whitespace().next() == Some(key.key()))
        .collect();
    rows.get(nth)
        .unwrap_or_else(|| panic!("no row {nth} for `{key}`: {frame}"))
}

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

/// Acceptance line 4: every row, label, unit, range and doc line is read from `SPECS`, so no key
/// name is spelled in the section at all.
#[test]
fn no_key_name_is_spelled_in_the_section() {
    let source = include_str!("../../src/ui/tabs/settings/prompt.rs");

    for key in SettingKey::ALL {
        let literal = format!("\"{}\"", key.key());
        assert!(
            !source.contains(&literal),
            "`{key}` is spelled in the section; rows come from the registry"
        );
    }
}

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

/// The `light_model` value naming `agent` and `model` (MOD-164 D7's shape).
fn light(agent: AgentId, model: &str) -> Value {
    json!({ "agent_id": agent.to_string(), "model": model })
}

/// `base` re-made as a fresh agent `name` with `models`, `default` and the `enabled` switch.
fn agent_like(
    base: &AgentSummary,
    name: &str,
    models: &[&str],
    default: Option<&str>,
    enabled: bool,
) -> AgentSummary {
    let mut summary = base.clone();
    summary.agent.id = AgentId::new();
    summary.agent.name = name.to_owned();
    summary.agent.models = models.iter().map(|model| (*model).to_owned()).collect();
    summary.agent.default_model = default.map(str::to_owned);
    summary.agent.enabled = enabled;
    summary
}

/// `snapshot` with its `light_model` row holding `held` under the token `at`, as the re-read after
/// an applied write would carry it.
fn with_light(
    snapshot: &SettingsSnapshot,
    held: Option<Value>,
    at: Option<DateTime<Utc>>,
) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = next
        .app
        .iter_mut()
        .find(|entry| entry.key == SettingKey::LightModel)
        .expect("the snapshot carries all fifteen keys");
    entry.value = held;
    entry.updated_at = at;
    next
}

/// The demo agent called `name`.
#[track_caller]
fn demo_agent<'a>(snapshot: &'a SettingsSnapshot, name: &str) -> &'a AgentSummary {
    snapshot
        .agents
        .iter()
        .find(|summary| summary.agent.name == name)
        .unwrap_or_else(|| panic!("the demo registry has `{name}`"))
}

/// MOD-164 D7: on a fresh store the `light_model` row reads `not set` alone — no stored JSON,
/// no number, no unit — and its help says how it is chosen and where it lives.
#[tokio::test]
async fn the_light_model_row_shows_not_set() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::LightModel, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["light_model", "not", "set"],
        "{frame}"
    );
    let flat = flat(&frame);
    assert!(
        flat.contains("cycles through the enabled agents' models, then not set \u{b7} rungs app"),
        "{frame}"
    );
    assert!(!flat.contains("range "), "no numeric range: {frame}");
}

/// MOD-164 D7: the edit act opens no editor on the `light_model` row. Each press writes the next
/// `(agent, model)` pair of the enabled agents, in registry order and each agent's `models`
/// order — an agent with no models offers its `default_model` — and past the last pair it
/// clears the row (`not set`). A disabled agent offers nothing, and neither does an agent with
/// no models and no default.
#[tokio::test]
async fn the_edit_act_cycles_enabled_agents_pairs_then_not_set() {
    let mut snapshot = demo_settings(&demo()).await;
    let base = snapshot.agents[0].clone();
    let alpha = agent_like(&base, "alpha", &["a1", "a2"], Some("a2"), true);
    let gamma = agent_like(&base, "gamma", &["g1"], Some("g1"), false);
    let delta = agent_like(&base, "delta", &[], None, true);
    let beta = agent_like(&base, "beta", &[], Some("b-default"), true);
    snapshot.agents = vec![alpha.clone(), gamma, delta, beta.clone()];
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));

    let mut token: Option<DateTime<Utc>> = None;
    for (step, (agent, model)) in [
        (alpha.agent.id, "a1"),
        (alpha.agent.id, "a2"),
        (beta.agent.id, "b-default"),
    ]
    .into_iter()
    .enumerate()
    {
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
            panic!("press {step} writes the next pair, once: {asked:?}");
        };
        assert_eq!(*rung, SettingRung::App);
        assert_eq!(*key, SettingKey::LightModel);
        assert_eq!(*value, light(agent, model), "press {step}");
        assert_eq!(*expected, token, "press {step} carries the row's token");

        let at = DateTime::from_timestamp(1_800_000_000 + i64::try_from(step).expect("small"), 0)
            .expect("a valid timestamp");
        token = Some(at);
        feed(
            &bench,
            &mut section,
            &with_light(&snapshot, Some(value.clone()), token),
        );
    }

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::LightModel, 0).contains("beta \u{b7} b-default"),
        "the row names the agent and the model: {frame}"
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
        panic!("past the last pair is `not set`, a clear: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::LightModel);
    assert_eq!(Some(*expected), token);

    feed(&bench, &mut section, &with_light(&snapshot, None, None));
    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("from `not set` the cycle starts again: {asked:?}");
    };
    assert_eq!(*value, light(alpha.agent.id, "a1"));
}

/// MOD-164 D7, unlike the graph editor's `agent_pairs`: an agent with no models and no default
/// offers nothing. The demo registry's two such agents are skipped, so the first press picks
/// `agy`'s first model; with only such agents there is nothing to pick and nothing is asked.
#[tokio::test]
async fn an_agent_with_no_models_and_no_default_is_left_out() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("one write: {asked:?}");
    };
    assert_eq!(*value, light(agy.id, &agy.models[0]));

    let mut bare = snapshot.clone();
    bare.agents
        .retain(|summary| summary.agent.models.is_empty() && summary.agent.default_model.is_none());
    assert_eq!(bare.agents.len(), 2, "claude and claude-cli");
    let (bench, mut section) = bench_from(&bare).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    bench.key(&mut section, "e");

    assert!(bench.drained().is_empty(), "nothing to pick, nothing asked");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains("no enabled agent offers a model"),
        "{frame}"
    );
}

/// MOD-164 D7: `not set` is a clear, which deletes the `app_setting` row, so the resolver is
/// back to "not configured". The set before it goes through the seam's own `validate`.
#[tokio::test]
async fn not_set_clears_the_row() {
    let backend = demo();
    let before = demo_settings(&backend).await;
    let agy = demo_agent(&before, "agy").agent.clone();
    let last = agy.models.last().expect("agy lists models").clone();

    let seeded = applied(
        &backend,
        set_app(SettingKey::LightModel, light(agy.id, &last), None),
    )
    .await;
    assert_eq!(
        resolve_light_model(&seeded.app_map()),
        Some(LightModel {
            agent_id: agy.id,
            model: last.clone(),
        })
    );
    let token = app_token(&seeded, SettingKey::LightModel);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::LightModel, 0).contains(&format!("agy \u{b7} {last}")),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(request @ StoreRequest::ClearSetting { expected, .. })] = asked.as_slice()
    else {
        panic!("the last pair moves on to `not set`: {asked:?}");
    };
    assert_eq!(*expected, token);

    let cleared = applied(&backend, request.clone()).await;
    let entry = cleared
        .app_entry(SettingKey::LightModel)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(entry.value, None, "the row is gone");
    assert_eq!(entry.updated_at, None);
    assert_eq!(resolve_light_model(&cleared.app_map()), None);

    feed(&bench, &mut section, &cleared);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::LightModel, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["light_model", "not", "set"],
        "{frame}"
    );
}

/// MOD-164 D7: the seam refuses a malformed value with `validate`'s sentence.
#[tokio::test]
async fn a_malformed_light_model_is_refused_by_the_seam() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &set_app(
                SettingKey::LightModel,
                json!({ "agent_id": "nope", "model": "opus" }),
                None,
            ),
        )
        .await,
    );
    assert_eq!(request, "set_setting");
    assert!(
        message.contains("`light_model` must be null or "),
        "the seam's own sentence: {message}"
    );
}

/// `snapshot` with project entry `p`'s `coordinator` holding `held` (in its blob and in its row),
/// as a re-read after an applied write would carry it.
fn with_coordinator(
    snapshot: &SettingsSnapshot,
    p: usize,
    held: Option<Value>,
) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = &mut next.projects[p];
    let blob = entry
        .project
        .settings
        .as_object_mut()
        .expect("the project's settings are an object");
    match &held {
        Some(value) => blob.insert("coordinator".to_owned(), value.clone()),
        None => blob.remove("coordinator"),
    };
    entry
        .values
        .iter_mut()
        .find(|row| row.key == SettingKey::Coordinator)
        .expect("the entry lists `coordinator`")
        .value = held;
    next
}

/// MOD-136 M1 S11: the project's `coordinator` reads `not set` alone, as `light_model` does, and
/// its help says it cycles and lives on the project rung.
#[tokio::test]
async fn the_coordinator_row_shows_not_set() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::Coordinator, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "{frame}"
    );
    let flat = flat(&frame);
    assert!(
        flat.contains("The agent and model this project's coordinator runs on"),
        "{frame}"
    );
    assert!(
        flat.contains(
            "cycles through the enabled agents' models, then not set \u{b7} rungs project"
        ),
        "{frame}"
    );
    assert!(!flat.contains("range "), "no numeric range: {frame}");
}

/// MOD-136 M1 S11: the edit act on a project's `coordinator` opens no editor. Each press writes the
/// next enabled `(agent, model)` pair to the project rung against the project's token, and past
/// the last pair it clears the key.
#[tokio::test]
async fn the_edit_act_cycles_a_projects_coordinator_through_the_agents_then_clears() {
    let mut snapshot = demo_settings(&demo()).await;
    let base = snapshot.agents[0].clone();
    let alpha = agent_like(&base, "alpha", &["a1", "a2"], Some("a2"), true);
    let beta = agent_like(&base, "beta", &[], Some("b-default"), true);
    snapshot.agents = vec![alpha.clone(), beta.clone()];
    let token = project_token(&snapshot);
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));

    for (step, (agent, model)) in [
        (alpha.agent.id, "a1"),
        (alpha.agent.id, "a2"),
        (beta.agent.id, "b-default"),
    ]
    .into_iter()
    .enumerate()
    {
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
            panic!("press {step} writes the next pair, once: {asked:?}");
        };
        assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
        assert_eq!(*key, SettingKey::Coordinator);
        assert_eq!(*value, light(agent, model), "press {step}");
        assert_eq!(
            *expected,
            Some(token),
            "press {step} carries the project's token"
        );

        feed(
            &bench,
            &mut section,
            &with_coordinator(&snapshot, 0, Some(value.clone())),
        );
    }

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::Coordinator, 0).contains("beta \u{b7} b-default"),
        "the row names the agent and the model: {frame}"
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
        panic!("past the last pair is `not set`, a clear: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::Coordinator);
    assert_eq!(*expected, token);

    feed(&bench, &mut section, &with_coordinator(&snapshot, 0, None));
    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("from `not set` the cycle starts again: {asked:?}");
    };
    assert_eq!(*value, light(alpha.agent.id, "a1"));
}

/// MOD-136 M1 S11: a stored value the resolver cannot read is read as `not set`, named under the
/// row, and the next press starts the cycle again rather than clearing a value it never showed.
#[tokio::test]
async fn a_stored_coordinator_the_resolver_cannot_read_is_noted() {
    let snapshot = demo_settings(&demo()).await;
    let bad = with_coordinator(
        &snapshot,
        0,
        Some(json!({ "agent_id": "nope", "model": "opus" })),
    );
    let (bench, mut section) = bench_from(&bad).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::Coordinator, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "{frame}"
    );
    assert!(
        flat(&frame).contains("not an agent and a model; read as not set"),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { rung, value, .. })] = asked.as_slice() else {
        panic!("an unreadable value counts as not set, so the cycle starts: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    assert_eq!(*value, light(agy.id, &agy.models[0]));
}

/// MOD-136 M1 S11: with no enabled agent that offers a model and nothing stored, the edit act asks
/// nothing and says why, on a project's row and on the scope row's alike; a stored pair no agent
/// offers any more is cleared, so the key is not stuck.
#[tokio::test]
async fn with_no_agent_to_pick_the_coordinator_row_says_so() {
    let (_, _, snapshot) = bench_with(&demo()).await;
    let mut bare = snapshot.clone();
    bare.agents
        .retain(|summary| summary.agent.models.is_empty() && summary.agent.default_model.is_none());
    assert_eq!(bare.agents.len(), 2, "claude and claude-cli");

    for (row, p) in [
        (project_row(SettingKey::Coordinator), 0),
        (scope_row_row(), 1),
    ] {
        let (bench, mut section) = bench_from(&bare).await;
        move_to(&bench, &mut section, row);
        bench.key(&mut section, "e");
        assert!(
            bench.drained().is_empty(),
            "nothing to pick and nothing stored: nothing asked (entry {p})"
        );
        let frame = bench.render_section(&section, 100);
        assert!(
            flat(&frame).contains("no enabled agent offers a model"),
            "{frame}"
        );

        let stale = with_coordinator(&bare, p, Some(light(AgentId::new(), "gone")));
        feed(&bench, &mut section, &stale);
        bench.key(&mut section, "e");
        let asked = bench.drained();
        let [Action::Store(StoreRequest::ClearSetting { key, expected, .. })] = asked.as_slice()
        else {
            panic!("a pair no enabled agent offers is cleared (entry {p}): {asked:?}");
        };
        assert_eq!(*key, SettingKey::Coordinator);
        assert_eq!(*expected, stale.projects[p].project.updated_at);
    }
}

/// MOD-136 M1 S11: the workspace's scope row is a group of its own after the projects, headed by
/// its `@slug` and the word `workspace`, holding the `coordinator` row and nothing else.
#[tokio::test]
async fn the_workspaces_scope_row_is_a_group_with_its_own_coordinator_row() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let scope_row = snapshot.projects[1].project.clone();
    assert!(scope_row.slug.starts_with('@'), "{}", scope_row.slug);
    move_to(&bench, &mut section, scope_row_row());
    let frame = bench.render_section(&section, 100);

    assert!(
        has_heading(&frame, &format!("workspace {}", scope_row.slug)),
        "the scope row's group is headed by its slug and the word workspace: {frame}"
    );
    assert!(
        has_heading(&frame, "project Vulkan Tutorials"),
        "…beside the project's own: {frame}"
    );
    let rows = value_rows(&frame);
    let last = rows.last().expect("rows are drawn");
    assert_eq!(
        last.split_whitespace().collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "the last row of the tree is the scope row's `coordinator`: {frame}"
    );
    let coordinators = rows
        .iter()
        .filter(|row| row.split_whitespace().next() == Some(SettingKey::Coordinator.key()))
        .count();
    assert!(coordinators >= 1, "{frame}");
    let heading_at = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .position(|line| line.trim_end() == format!("workspace {}", scope_row.slug))
        .expect("the heading is drawn");
    let after_heading = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .skip(heading_at + 1)
        .filter(|line| SettingKey::from_key(line.split_whitespace().next().unwrap_or("")).is_some())
        .count();
    assert_eq!(after_heading, 1, "only `coordinator` is under it: {frame}");
}

/// MOD-136 M1 S11: the same cycle on the scope row writes the scope row's own `project.settings`
/// against the scope row's token, and the store takes it: the pair reads back from the scope
/// row's blob and the demo project's blob stays as it was.
#[tokio::test]
async fn the_scope_rows_cycle_writes_the_scope_rows_settings() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    let scope_row = snapshot.projects[1].project.clone();
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    move_to(&bench, &mut section, scope_row_row());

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
        panic!("one write on the scope row: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(scope_row.id));
    assert_eq!(*key, SettingKey::Coordinator);
    assert_eq!(*value, light(agy.id, &agy.models[0]));
    assert_eq!(*expected, Some(scope_row.updated_at));

    let after = applied(
        &backend,
        StoreRequest::SetSetting {
            scope: vulkan_scope(),
            rung: *rung,
            key: *key,
            value: value.clone(),
            expected: *expected,
        },
    )
    .await;
    assert_eq!(
        resolve_coordinator(Some(&after.projects[1].project.settings)),
        Some(LightModel {
            agent_id: agy.id,
            model: agy.models[0].clone(),
        }),
        "the store keeps it on the scope row"
    );
    assert_eq!(after.projects[1].values[0].value, Some(value.clone()));
    assert_eq!(
        resolve_coordinator(Some(&after.projects[0].project.settings)),
        None,
        "the demo project's own coordinator is untouched"
    );

    feed(&bench, &mut section, &after);
    let frame = bench.render_section(&section, 100);
    assert!(
        value_rows(&frame)
            .last()
            .is_some_and(|row| row.contains(&format!("agy \u{b7} {}", agy.models[0]))),
        "{frame}"
    );
}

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

/// D11 for the switch: anything but on/off/true/false is refused by shape and asks nothing.
#[tokio::test]
async fn a_switch_that_is_not_on_or_off_is_refused_locally() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::BoxHostname));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "maybe");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "a shape refusal asks nothing");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("`box_hostname` is on or off, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );
}

/// D10: an empty field **clears** rather than writing a guessed constant, so the rung below — and
/// in the end the compiled table — answers.
#[tokio::test]
async fn an_empty_field_clears_when_the_rung_holds_a_value() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::MaxSkillTokens, json!(4_000), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::MaxSkillTokens);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::MaxSkillTokens));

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
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::MaxSkillTokens);
    assert_eq!(*expected, token);
}

/// The other half of D10: clearing a rung that holds nothing is not a write at all, and saying so
/// beats a refusal from a store that was never asked.
#[tokio::test]
async fn an_empty_field_on_an_unset_rung_sends_nothing_and_says_so() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "nothing was asked of the store");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("nothing is set on this rung"), "{frame}");
    assert!(
        !error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("nothing is set")),
        "it is a report, not something to act on"
    );
}

/// D11: the section parses shape and nothing else, and its two sentences name the key the registry
/// spells.
#[tokio::test]
async fn a_shape_refusal_names_the_key() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "abc");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "a shape refusal asks nothing");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("`token_budget` is a whole number, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );

    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(
        &bench,
        &mut section,
        app_row(SettingKey::PromptReserveFraction),
    );
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "abc");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).iter().any(|line| line
            .contains("`prompt_reserve_fraction` is a decimal fraction, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );
}

/// H-6: `inf` and `nan` are the shape refusals `parse::<f64>()` does **not** make.
///
/// `"abc"` never reaches the guard — it fails the parse — so the `is_finite()` filter is what this
/// pins: on this toolchain `"inf".parse::<f64>()` is `Ok(f64::INFINITY)` and `"nan"` is `Ok(NaN)`,
/// and `Value::from` turns either into `Null`. Without the filter a `SetSetting` carrying `Null`
/// would leave for the seam and come back "not a finite JSON number" one round trip later; with it
/// the section says the fraction sentence and asks nothing at all.
#[tokio::test]
async fn inf_and_nan_are_refused_by_shape_and_never_leave_the_section() {
    for typed in ["inf", "nan"] {
        let (bench, mut section, _) = bench_with(&demo()).await;
        move_to(
            &bench,
            &mut section,
            app_row(SettingKey::PromptReserveFraction),
        );

        bench.key(&mut section, "e");
        clear_field(&bench, &mut section);
        type_at(&bench, &mut section, typed);
        bench.key(&mut section, "enter");

        assert!(
            bench.drained().is_empty(),
            "`{typed}` parses but is not a number to store, so nothing leaves the section"
        );
        let errors = error_text(&bench, &section, 100);
        assert!(
            errors.iter().any(|line| line
                .contains("`prompt_reserve_fraction` is a decimal fraction, or empty to clear")),
            "`{typed}` gets the fraction sentence: {errors:?}"
        );
        assert!(
            section.captures_input(),
            "`{typed}` leaves the editor open over its text, as any shape refusal does"
        );
    }
}

/// D14/PRD D8: a compare-and-set miss keeps the typed text, takes the reloaded token, and retries
/// only on a second `Enter`.
#[tokio::test]
async fn a_stale_reply_keeps_the_text_and_retakes_the_token() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(5_000), None),
    )
    .await;
    let first = app_token(&seeded, SettingKey::TokenBudget);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "7000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    // Somebody else writes the row while the first `Enter` is out.
    let moved = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(6_000), Some(first)),
    )
    .await;
    let second = app_token(&moved, SettingKey::TokenBudget);
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(moved)),
    );
    let _ = bench.drained();

    assert!(section.captures_input(), "the editor is still open");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "7000",
        "the typed text survives, on the row it edits: {frame}"
    );
    assert!(
        flat(&frame).contains("now 6000 | 6000 (app setting) tokens"),
        "and what the reload brought is under it: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    insta::assert_snapshot!("stale", frame);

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
    assert_eq!(*value, json!(7_000), "the text is what is retried");
    assert_eq!(*expected, Some(second), "against the reloaded token");
}

/// B-5: an `App` row that is gone from the reload leaves the editor with no token at all, so the
/// next set passes `expected: None` rather than a dead one.
#[tokio::test]
async fn a_stale_reply_over_a_cleared_app_row_passes_no_token() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(5_000), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::TokenBudget);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "7000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let cleared = applied(
        &backend,
        StoreRequest::ClearSetting {
            scope: vulkan_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            expected: token,
        },
    )
    .await;
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(cleared)),
    );
    let _ = bench.drained();

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { expected, .. })] = asked.as_slice() else {
        panic!("the retry is one write: {asked:?}");
    };
    assert_eq!(*expected, None, "no row means `expected: None` (D4, F-2)");
}

/// A project that is gone from the reload has nothing left to retry against: the editor closes and
/// says so.
#[tokio::test]
async fn a_stale_reply_for_a_vanished_project_closes_the_editor() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::UpstreamHops));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "1");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut gone = snapshot.clone();
    gone.projects.clear();
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(gone)),
    );

    assert!(!section.captures_input(), "the editor went with the row");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("deleted elsewhere \u{2014} the editor was closed"),
        "{frame}"
    );
}

/// M4's H-9 residue, inherited with the sentence: a miss with no editor open cannot say "Enter
/// retries", so it says what did not happen instead.
#[tokio::test]
async fn a_stale_reply_with_no_editor_open_says_nothing_was_written() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;

    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(snapshot)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere; nothing was written"),
        "{frame}"
    );
}

/// D11: every bound is the store's, and its sentence reaches the editor verbatim.
#[tokio::test]
async fn a_failed_write_shows_the_seams_sentence_verbatim() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "0");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let message = "`token_budget` = 0 is outside 1..=9223372036854775807 tokens";
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: message.to_owned(),
        },
    );

    assert!(
        section.captures_input(),
        "the editor stays open over its text"
    );
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors.iter().any(|line| line.contains("is outside 1..=")),
        "the seam's own sentence: {errors:?}"
    );

    // `busy` was cleared with the refusal, so a corrected value goes out on the next `Enter`.
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "1");
    bench.key(&mut section, "enter");
    assert_eq!(bench.drained().len(), 1, "the retry is not blocked");
}

/// The same claim as above, with nobody authoring the sentence.
///
/// The case above hands the section a hand-written `Failed`, so a drift in `validate`'s wording
/// would break no test at all: it pins the section's *handling*, not the seam's words. Here the
/// only thing typed is `0`, and the sentence on screen is whatever `validate` wrote, carried by
/// `set_setting` through `store_worker::serve` to the section and into the frame. Nothing in this
/// test spells any part of it but the fragment that must survive the trip.
#[tokio::test]
async fn the_seams_sentence_reaches_the_screen_with_nobody_writing_it_down() {
    let mut harness = prompt_over(MemStore::demo()).await;
    for _ in 0..app_row(SettingKey::TokenBudget) {
        harness.key("j");
    }

    harness.key("e");
    harness.key("0");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    // The shell echoes `{request}: {message}` on the status line under the block, and that line
    // proves only that the worker answered. What this case is about is the line *inside* the
    // Settings block: the section's own hint row, carrying a sentence it never composed.
    let echo = format!("{}: ", REQUEST_NAMES[1]);
    let inside: Vec<String> = shell_error_text(&mut harness)
        .into_iter()
        .filter(|line| !line.starts_with(&echo))
        .collect();
    assert!(
        inside.iter().any(|line| line.contains("is outside 1..=")),
        "the section's own hint carries the store's range refusal, in the error colour: \
         {inside:?}\n{frame}"
    );
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "0",
        "the editor is still open over the text that was refused: {frame}"
    );
}

/// One write of a kind in flight at a time (D14): the staleness index keeps only the newest
/// request of a variant, so two racing writes would lose the reply about the one that landed.
#[tokio::test]
async fn a_second_write_while_one_is_in_flight_is_refused() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");

    bench.key(&mut section, "enter");
    bench.key(&mut section, "enter");

    assert_eq!(bench.drained().len(), 1, "the second `Enter` asks nothing");
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors
            .iter()
            .any(|line| line
                .contains("still saving the setting \u{2014} wait for the store's answer")),
        "the write is named in words, not by its request name (MOD-83): {errors:?}"
    );
}

/// D5's `--demo` smoke, pinned: a project row's source flips to `project` when the rung is written
/// and back when it is cleared.
///
/// The flip is shown on `prompt_upstream_hops`, which the demo blob genuinely lacks; the mirror
/// image is shown on `token_budget`, which it already holds (`fixtures.rs:644-648`).
#[tokio::test]
async fn a_project_row_flips_to_project_and_back() {
    let backend = demo();
    let (bench, mut section, base) = bench_with(&backend).await;
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("unset | 2 (default)")
    );

    let seeded = applied(
        &backend,
        set_project(SettingKey::UpstreamHops, json!(1), project_token(&base)),
    )
    .await;
    feed(&bench, &mut section, &seeded);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("1 | 1 (project)"),
        "{}",
        bench.render_section(&section, 100)
    );

    let cleared = applied(
        &backend,
        clear_project(SettingKey::UpstreamHops, project_token(&seeded)),
    )
    .await;
    feed(&bench, &mut section, &cleared);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::UpstreamHops,
            1
        )
        .contains("unset | 2 (default)"),
        "cleared, the rung below answers again"
    );

    // The mirror image, on the key the demo project already holds.
    let dropped = applied(
        &backend,
        clear_project(SettingKey::TokenBudget, project_token(&cleared)),
    )
    .await;
    feed(&bench, &mut section, &dropped);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::TokenBudget,
            1
        )
        .contains("unset | 120000 (default)"),
        "{}",
        bench.render_section(&section, 100)
    );

    let back = applied(
        &backend,
        set_project(
            SettingKey::TokenBudget,
            json!(90_000),
            project_token(&dropped),
        ),
    )
    .await;
    feed(&bench, &mut section, &back);
    assert!(
        row_of(
            &bench.render_section(&section, 100),
            SettingKey::TokenBudget,
            1
        )
        .contains("90000 | 90000 (project)"),
        "{}",
        bench.render_section(&section, 100)
    );
}

/// D13: the `not_above` rule is one-directional, so a cap lowered under a stored head leaves the
/// row describing something the reader will not use. The pane says what it will use instead.
#[tokio::test]
async fn a_head_above_the_cap_renders_the_clamp_line() {
    let backend = demo();
    let _ = applied(
        &backend,
        set_app(SettingKey::ExcerptHeadLines, json!(50), None),
    )
    .await;
    let seeded = applied(
        &backend,
        set_app(SettingKey::ExcerptFileLineCap, json!(10), None),
    )
    .await;
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::ExcerptHeadLines));

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::ExcerptHeadLines, 0).contains("50 | 10 (app setting)"),
        "{frame}"
    );
    assert!(
        frame.contains("clamped to excerpt_file_line_cap = 10"),
        "{frame}"
    );
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors
            .iter()
            .any(|line| line.contains("clamped to excerpt_file_line_cap = 10")),
        "the consequence is something to act on: {errors:?}"
    );

    insta::assert_snapshot!("clamped", frame);
}

/// D12: a fraction renders as what it is and what it means, and the editor round-trips the stored
/// text rather than the basis points its range is written in.
#[tokio::test]
async fn the_fraction_row_renders_both_units_and_round_trips() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::PromptReserveFraction, json!(0.1), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::PromptReserveFraction);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(
        &bench,
        &mut section,
        app_row(SettingKey::PromptReserveFraction),
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::PromptReserveFraction, 0)
            .contains("0.1 | 10% (0.1) (app setting) fraction"),
        "{frame}"
    );

    // Browsing, the focused row's help writes the range in percent and keeps the basis points
    // the store's refusals are phrased in (maintainer answer 2026-10-21, item 2).
    assert!(
        flat(&frame).contains("range 0\u{2013}50% (0..=5000 bp) \u{b7} typed as a fraction"),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::PromptReserveFraction),
        "0.1",
        "the field opens on the stored text, on its own row: {frame}"
    );
    insta::assert_snapshot!("editor_fraction", frame);

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            value, expected, ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` writes once: {asked:?}");
    };
    assert_eq!(*value, json!(0.1), "the float, never the basis points");
    assert_eq!(*expected, Some(token));
}

/// The pane under the cursor is the registry's own row: the doc line, the range in its unit, and
/// the rungs the key accepts.
#[tokio::test]
async fn the_pane_prints_doc_range_and_rungs() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    let frame = bench.render_section(&section, 100);
    let spec = SettingKey::TokenBudget.spec();
    let doc = spec.doc.split(';').next().unwrap_or(spec.doc);
    assert!(frame.contains(doc), "the registry's doc line: {frame}");
    let flat = flat(&frame);
    assert!(
        flat.contains("range 1..=9223372036854775807 tokens"),
        "{frame}"
    );
    assert!(flat.contains("rungs app|project|phase"), "{frame}");
    // RV2 L7 (the maintainer's answer): the phase rung's cap in plain words, never the column
    // type or a Rust constant.
    assert!(
        flat.contains("the phase rung holds up to 2147483647"),
        "{frame}"
    );
    assert!(
        !flat.contains("INTEGER") && !flat.contains("i32::MAX"),
        "{frame}"
    );

    // MOD-115 M3 D3: the help is on the line under the row it is about, not under the tree.
    let under = from_focus(&frame);
    assert!(
        under[0].starts_with(&format!(
            "{GUTTER}{GROUP_INDENT}{}",
            SettingKey::TokenBudget.key()
        )),
        "{frame}"
    );
    assert!(under[1].trim_start().starts_with(doc), "{frame}");
}

/// D276: a switch has no numeric range to print, so its pane says what it takes and where.
#[tokio::test]
async fn the_switch_pane_says_on_or_off_and_the_project_rung() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::BoxHostname));

    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains("on or off \u{b7} rungs project"),
        "{frame}"
    );
    assert!(!frame.contains("range "), "no numeric range: {frame}");
    assert!(!frame.contains("clamped to"), "no clamp line: {frame}");
}

/// While an editor is open every printable key is text, `l` included, so the tab's own section
/// cycle is off for as long as something is being typed (M3 D2).
#[tokio::test]
async fn l_is_a_letter_while_editing() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    assert!(!section.captures_input(), "Browse captures nothing");
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input(), "an open editor takes every key");

    assert_eq!(bench.key(&mut section, "l"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "l",
        "`l` went into the field, not to the strip: {frame}"
    );
    assert!(bench.drained().is_empty(), "typing asks the store nothing");
}

/// A refused read hides the tree, so `e` has nothing to offer an editor over: the hint already
/// says `r reload` and a write from behind the refusal could only be refused again.
///
/// The snapshot is deliberately still held — `unavailable` is set over a tree that was read
/// before the outage — so this is the case `snapshot.is_none()` alone does not cover.
#[tokio::test]
async fn e_is_refused_while_the_read_is_unavailable() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "prompt_settings",
            message: DATABASE_UNREACHABLE.to_owned(),
        },
    );
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);

    assert!(
        !section.captures_input(),
        "no editor opened over a hidden tree"
    );
    assert!(
        bench.drained().is_empty(),
        "and nothing was asked of the store"
    );
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("settings unavailable"), "{frame}");
    assert_eq!(
        bench.key_hint(&section),
        "r reload",
        "the hint is the only offer: {frame}"
    );
}

/// B-1: a group header is a row, so the cursor index is the line index — and `e` on one says what
/// it edits instead of opening an editor over nothing.
#[tokio::test]
async fn e_on_a_header_edits_nothing() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    bench.key(&mut section, "e");

    assert!(!section.captures_input(), "no editor opened");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("`e` edits a value row"), "{frame}");
}

/// `r` re-reads the scope and `Esc` clears whatever the last reply said (T2 keys).
#[tokio::test]
async fn r_reloads_and_esc_clears_the_notice() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    bench.key(&mut section, "r");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::PromptSettings(scope))] = asked.as_slice() else {
        panic!("`r` asks for the scope's settings, once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await);

    assert_eq!(
        bench.key(&mut section, "esc"),
        Handled::Pass,
        "with nothing to clear, `Esc` belongs to the shell"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: "nope".to_owned(),
        },
    );
    assert!(bench.render_section(&section, 100).contains("nope"));

    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(!bench.render_section(&section, 100).contains("nope"));
}

/// MOD-67 M3 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-e`
/// opens no editor and `ctrl-r` reads nothing. The open editor passes CONTROL, ALT and function
/// keys to the shell (`F1` is help) and swallows every other key it does not use.
#[tokio::test]
async fn modifier_chords_are_not_their_letters_in_prompt() {
    let (bench, mut section, _) = bench_with(&demo()).await;

    assert_eq!(bench.key(&mut section, "ctrl-e"), Handled::Pass);
    assert!(!section.captures_input(), "`ctrl-e` opens no editor");
    assert_eq!(bench.key(&mut section, "ctrl-r"), Handled::Pass);
    assert!(bench.drained().is_empty(), "`ctrl-r` reads nothing");

    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input(), "the editor");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert_eq!(
        bench.key(&mut section, "tab"),
        Handled::Consumed,
        "the tab stays"
    );
    assert!(section.captures_input(), "the editor is still open");
}

/// A scope change drops what belongs to the other workspace — the editor included, because its
/// compare-and-set token is the other workspace's — and keeps the notice.
#[tokio::test]
async fn a_scope_change_drops_the_editor_and_keeps_the_notice() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    assert!(section.captures_input());
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: "nope".to_owned(),
        },
    );
    let other = Scope {
        workspace_id: WorkspaceId::new(),
        project_ids: vec![ProjectId::new()],
    };

    section.on_scope_change(&other);

    assert!(!section.captures_input(), "the editor did not survive it");
    let wanted = section.wants_requests(&other);
    let [StoreRequest::PromptSettings(scope)] = wanted.as_slice() else {
        panic!("the read the section wants is the new scope's, whole: {wanted:?}");
    };
    assert_eq!(*scope, other);
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("Vulkan Tutorials"), "{frame}");
    assert!(frame.contains("nope"), "the notice survives: {frame}");
}

/// Browse is not a mode: `captures_input` is false there, so the global table still owns `q`.
#[tokio::test]
async fn q_quits_from_browse() {
    let mut harness = prompt_over(MemStore::demo()).await;
    harness.key("q");
    harness.settle().await;
    assert!(
        harness.app().should_quit,
        "Browse binds no `q`, so the global binding takes it"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-prompt): the section on the kit. The tree is a `kit::form` of read-only
// rows under group headings, the open editor is the row it edits with the registry's help under
// it, the notices are `kit::text` lines and the refusals `kit::empty` next steps; every hint and
// every sentence that names a key reads it from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editor's `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

/// The editor's hint names the field's own keys through the editor's stack (MD-A, C6): `Enter
/// save · Esc cancel` under the compiled keys, the rebound chords once `[field]` moves them.
#[tokio::test]
async fn the_editor_hint_names_the_field_keys_in_force() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    assert_eq!(
        bench.key_hint(&section),
        "Enter save \u{b7} Esc cancel \u{b7} empty clears"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert_eq!(hint, "Ctrl+t save \u{b7} Ctrl+o cancel \u{b7} empty clears");
}

/// A compare-and-set miss under an open editor names the key that retries as the editor's stack
/// binds it (MD-A, D-5): `Enter` under the compiled keys, the rebound chord otherwise.
#[tokio::test]
async fn a_stale_reply_names_the_retry_key_in_force() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(snapshot)),
    );

    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.iter().any(|line| line
            == "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+t retries against \
                the current row"),
        "{flagged:?}"
    );
}

/// MOD-115 M3 D3 (MOD-85): the focused row is the form's marker, a gutter in the tab's accent and
/// a band, never a whole row in `theme.selected`; an open editor bands its label alone, so the
/// field's cursor stays visible.
#[tokio::test]
async fn the_cursor_row_is_the_forms_marker() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    let frame = bench.render_section(&section, 100);
    let focused: Vec<&str> = body(&frame)
        .into_iter()
        .filter(|line| line.starts_with(GUTTER))
        .collect();
    assert_eq!(focused.len(), 1, "one marked row: {frame}");
    assert!(
        focused[0].starts_with(&format!(
            "{GUTTER}{GROUP_INDENT}{}",
            SettingKey::TokenBudget.key()
        )),
        "{frame}"
    );

    let buffer = drawn(&bench, &section, 100);
    let y = (0..buffer.area.height)
        .find(|y| buffer[(0, *y)].symbol() == GUTTER.to_string())
        .expect("the marked row");
    let accent = bench.ctx().accent();
    assert_eq!(buffer[(0, y)].fg, accent.fg.unwrap_or(Color::Reset));
    let selected = bench.ctx().theme.selected.bg;
    assert_ne!(
        Some(buffer[(0, y)].bg),
        selected,
        "the gutter is not banded"
    );
    assert!(
        (1..buffer.area.width).all(|x| Some(buffer[(x, y)].bg) == selected),
        "the band runs the rest of the row"
    );
}

/// MOD-85, while editing: the gutter keeps the tab's accent and only the label column is banded,
/// so the field's cursor is not lost in the band.
#[tokio::test]
async fn an_open_editor_bands_its_label_alone() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "4000");

    let buffer = drawn(&bench, &section, 100);
    let rows: Vec<u16> = (0..buffer.area.height)
        .filter(|y| buffer[(0, *y)].symbol() == GUTTER.to_string())
        .collect();
    let [y] = rows.as_slice() else {
        panic!("one marked row, got {rows:?}");
    };
    let text: String = (1..buffer.area.width)
        .map(|x| buffer[(x, *y)].symbol())
        .collect();
    let key = SettingKey::TokenBudget.key();
    assert!(ungrouped(&text).starts_with(key), "{text}");
    let accent = bench.ctx().accent();
    assert_eq!(buffer[(0, *y)].fg, accent.fg.unwrap_or(Color::Reset));
    let selected = bench.ctx().theme.selected.bg;
    let banded = |x: u16| Some(buffer[(x, *y)].bg) == selected;
    // The group's indent is the label's (RV2 L4): banded with it.
    let label = u16::try_from(GROUP_INDENT.len() + key.len()).expect("fits");
    assert!((1..=label).all(banded), "the label is banded: {text}");
    let value = u16::try_from(text.find("4000").expect("the typed value")).expect("fits") + 1;
    assert!(
        (value..value + 4).all(|x| !banded(x)),
        "the typed value is not: {text}"
    );
    assert!(!banded(buffer.area.width - 1));
}

/// MOD-83: the fraction key reads in percent with the fraction it is typed as beside it, its
/// unit column says `fraction`, and no row anywhere says `bp` (the help keeps the basis points the
/// store's refusals are phrased in).
#[tokio::test]
async fn the_reserve_reads_in_percent_and_is_typed_as_a_fraction() {
    let (bench, section, _) = bench_with(&demo()).await;
    let frame = bench.render_section(&section, 100);
    let row = row_of(&frame, SettingKey::PromptReserveFraction, 0);
    assert!(
        row.trim_end()
            .ends_with("unset | 10% (0.1) (default) fraction"),
        "{row}"
    );
    assert!(
        value_rows(&frame).iter().all(|row| !row.contains(" bp")),
        "{frame}"
    );
}

/// D13 under the kit: the clamp is an error under the row it concerns, so it stays on screen
/// whatever the cursor is on.
#[tokio::test]
async fn a_clamp_stays_under_its_row_whatever_has_focus() {
    let backend = demo();
    let _ = applied(
        &backend,
        set_app(SettingKey::ExcerptHeadLines, json!(50), None),
    )
    .await;
    let seeded = applied(
        &backend,
        set_app(SettingKey::ExcerptFileLineCap, json!(10), None),
    )
    .await;
    let (bench, section) = bench_from(&seeded).await;

    let frame = bench.render_section(&section, 100);
    let lines = body(&frame);
    let at = lines
        .iter()
        .position(|line| row_text(line).is_some_and(|row| row.starts_with("excerpt_head_lines")))
        .expect("the head row");
    assert!(
        lines[at + 1]
            .trim()
            .starts_with("clamped to excerpt_file_line_cap = 10"),
        "{frame}"
    );
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("clamped to excerpt_file_line_cap = 10")),
        "still something to act on"
    );
}

/// A write in flight reads in words on the hint row as well (MOD-83: no request name on screen).
#[tokio::test]
async fn a_write_in_flight_is_named_in_words_on_the_hint() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.key(&mut section, "esc");

    let hint = bench.key_hint(&section);
    assert_eq!(
        hint,
        "j/k \u{b7} e edit \u{b7} r reload \u{b7} saving the setting\u{2026}"
    );
}

/// Nothing read yet is an empty state with its next step (MOD-83), through the reload key.
#[tokio::test]
async fn nothing_read_yet_says_how_to_read() {
    let bench = SectionBench::new().await;
    let section = PromptSection::new();
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("settings not read yet"), "{frame}");
    assert!(frame.contains("r reads the settings again"), "{frame}");
}

/// MOD-115 M3 D-11, RV1 M2: the section reports its scroll against the rows the tree is drawn
/// into, and keeps the cursor and its help on screen in a short pane.
#[tokio::test]
async fn the_section_scrolls_its_cursor_and_help_into_view() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    // The three headings, and the scope row's one row (MOD-136 M1 S11).
    let rows = SettingKey::app_keys().count() + project_keys().count() + 4;
    let _ = drawn(&bench, &section, 100);
    let (total, offset) = section
        .scroll()
        .map(|span| (span.total, span.offset))
        .expect("a tree scrolls");
    assert_eq!(offset, 0);
    assert_eq!(
        total, rows,
        "the tree alone: the notice line under it is not padded in"
    );
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert!(tree.height > 0, "{tree:?}");

    move_to(&bench, &mut section, rows - 1);
    let area = Rect::new(0, 0, 100, 8);
    let mut terminal = Terminal::with_options(
        TestBackend::new(100, 8),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    let buffer = terminal.backend().buffer().clone();
    let text: Vec<String> = (0..8)
        .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    let at = text
        .iter()
        .position(|line| line.starts_with(GUTTER))
        .unwrap_or_else(|| panic!("the cursor is on screen: {text:#?}"));
    // The last row of the tree is the scope row's `coordinator` (MOD-136 M1 S11).
    assert!(
        text[at].contains(SettingKey::Coordinator.key()),
        "{text:#?}"
    );
    assert!(at + 1 < 7, "its help is on screen too: {text:#?}");
    let (_, offset) = section
        .scroll()
        .map(|span| (span.total, span.offset))
        .expect("a tree scrolls");
    assert!(offset > 0, "scrolled: {text:#?}");
}

/// MOD-81: the section at 80 columns, through the shell. The value rows fit the pane instead of
/// being cut at its right edge, so every row ends with its unit.
///
/// 32 rows rather than 24 since MOD-122's `log_retention_days` (M3 T7), MOD-133's project
/// `integrate` (M2 E7), MOD-166's `memory_suspect_retire_days` on both rungs (M1 D9), MOD-44's
/// project `collect_confirm_paths` (M3 P44) and MOD-136's `coordinator` on the project and on the
/// workspace's scope row (M1 S11): the case is about the width, and the whole demo tree has to be
/// on screen for the row count below to hold.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo())
        .size(80, 32)
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(AgentsSection::new()),
            Box::new(HierarchySection::new()),
            Box::new(KindsSection::new()),
            Box::new(PromptSection::new()),
        ])));
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();

    let units = [
        "lines", "bytes", "files", "ms", "tokens", "fraction", "hops", "on/off", "days",
    ];
    let rows: Vec<&str> = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .filter(|row| row.contains(" | "))
        .collect();
    // Every value row but `light_model` and the project's `coordinator`, which read `not set`
    // alone (MOD-164 D7, MOD-136 M1 S11), `integrate`, which reads `local (default)` alone
    // (MOD-133 M2 E7), and `collect_confirm_paths`, which reads `none` alone (MOD-44 M3 P44). The
    // scope row's `coordinator` is beyond `project_keys`, and reads `not set` too.
    assert_eq!(
        rows.len(),
        SettingKey::app_keys().count() + project_keys().count() - 4,
        "{frame}"
    );
    assert!(
        body(&frame).into_iter().filter_map(row_text).any(|row| {
            row.trim_end().ends_with("local (default)") && row.trim_start().starts_with("integrate")
        }),
        "the project default row fits too: {frame}"
    );
    assert!(
        body(&frame)
            .into_iter()
            .filter_map(row_text)
            .any(|row| row.trim_end().ends_with("not set") && row.starts_with("light_model")),
        "the light model row fits too: {frame}"
    );
    for row in rows {
        assert!(
            units.iter().any(|unit| row.trim_end().ends_with(unit)),
            "the row reaches its unit: {row}\n{frame}"
        );
    }
    insta::assert_snapshot!("demo_80", frame);

    // A key wider than the label column (a third of the width) is cut there, and named whole in
    // the help under it once it is focused.
    let key = SettingKey::ExcerptProviderDeadlineMs;
    assert!(!frame.contains(key.key()), "cut at 80 columns: {frame}");
    for _ in 0..app_row(key) {
        harness.key("j");
    }
    let frame = harness.render();
    assert!(
        from_focus(&frame)[1].trim_start().starts_with(key.key()),
        "{frame}"
    );
}

/// MOD-115 M3 RV2 L4: each group's rows sit two cells in from its heading, so the two
/// `token_budget` rows read as the app's and the project's rather than one list's.
#[tokio::test]
async fn the_rows_are_indented_under_their_group() {
    let (bench, section, _) = bench_with(&demo()).await;
    let frame = bench.render_section(&section, 100);
    let lines: Vec<&str> = frame.lines().map(after_gutter).collect();
    let at = |prefix: &str| {
        lines
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("a line at `{prefix}`: {frame}"))
    };
    // The first `App` key in byte order is MOD-141's `compete_fan_out`.
    assert!(
        lines[at("app") + 1].starts_with("  compete_fan_out"),
        "{frame}"
    );
    assert!(lines[at("project ") + 1].starts_with("  "), "{frame}");
    let budgets: Vec<&&str> = lines
        .iter()
        .filter(|line| line.trim_start().starts_with("token_budget"))
        .collect();
    assert_eq!(budgets.len(), 2, "{frame}");
    assert!(
        budgets
            .iter()
            .all(|line| line.starts_with("  token_budget")),
        "{frame}"
    );
}

/// `line` past its first cell, the form's gutter.
fn after_gutter(line: &str) -> &str {
    line.char_indices().nth(1).map_or("", |(at, _)| &line[at..])
}
