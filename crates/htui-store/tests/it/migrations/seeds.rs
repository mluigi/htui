//! The `seeds` topic of `migrations`.

use super::*;

/// ANA-5 §5.3's ten defaults, folded into `0002` as section 3 (`docs/ANA-5.md:2183-2189`).
/// `prompt_reserve_fraction` is the one non-integer and is checked beside this table.
const ANA5_INTEGER_DEFAULTS: &[(&str, i64)] = &[
    ("excerpt_file_line_cap", 400),
    ("excerpt_head_lines", 200),
    ("excerpt_max_file_bytes", 524_288),
    ("excerpt_max_files", 12),
    ("excerpt_max_scan_files", 20_000),
    ("excerpt_provider_deadline_ms", 1_500),
    ("max_skill_tokens", 20_000),
    ("prompt_upstream_hops", 2),
    ("token_budget", 120_000),
];

#[tokio::test]
async fn the_ten_ana5_defaults_land_with_their_values() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let mut keys: Vec<String> = ANA5_INTEGER_DEFAULTS
        .iter()
        .map(|(key, _)| (*key).to_owned())
        .collect();
    keys.push("prompt_reserve_fraction".to_owned());
    keys.sort();

    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT key, value FROM app_setting WHERE key = ANY($1) ORDER BY key")
            .bind(&keys)
            .fetch_all(&db.pool)
            .await
            .expect("read the ANA-5 defaults");

    assert_eq!(
        rows.len(),
        10,
        "all ten ANA-5 §5.3 keys landed, got {rows:?}"
    );

    for (key, expected) in ANA5_INTEGER_DEFAULTS {
        let value = &rows
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("app_setting.{key} exists"))
            .1;
        assert_eq!(
            value.as_i64(),
            Some(*expected),
            "app_setting.{key} carries ANA-5's value"
        );
    }

    let fraction = &rows
        .iter()
        .find(|(k, _)| k == "prompt_reserve_fraction")
        .expect("app_setting.prompt_reserve_fraction exists")
        .1;
    assert_eq!(
        fraction.as_f64(),
        Some(0.10),
        "the one fractional default decodes as a JSON number"
    );

    db.drop_db().await;
}

/// ANA-2 §5.4's twelve defaults, seeded by `0003_orchestration.sql` section 8, as they stand once
/// every migration has run.
///
/// One of them is not 0003's literal: 0003 seeds `max_agents_per_run` = 6 and
/// `0004_max_agents_per_run_default.sql` moves an untouched 6 to 8, so the seeded `feature` graph
/// with a judged 3-way `implement` (seven planned agents) runs by default. The 6 itself is pinned
/// by [`the_0004_bump_moves_only_an_untouched_six`].
///
/// Written as JSON **text** rather than as `i64`, because three of the twelve are `null` and one is
/// an object: `as_i64()` would answer `None` for all four and a value pin that cannot fail on those
/// keys is not one. Each right-hand side is the literal of the migration, parsed here and compared
/// as `serde_json::Value` so key order inside `command_limits` is not part of the assertion.
const ANA2_DEFAULTS: &[(&str, &str)] = &[
    ("command_limits", r#"{"build":1,"test":4,"verify":1}"#),
    ("copy_max_total_bytes", "21474836480"),
    ("default_isolation", r#""worktree""#),
    ("lease_refresh_seconds", "60"),
    ("lease_ttl_seconds", "120"),
    ("max_agents_per_run", "8"),
    ("max_concurrent_items", "2"),
    ("max_fan_out", "4"),
    ("per_token_cap_batch", "null"),
    ("per_token_cap_run", "null"),
    ("scheduler_window", "null"),
    ("step_deadline_seconds", "7200"),
];

/// The twelve are pinned by value, not only by the row count `0003_orchestration.sql` moved to 24
/// (and `0004_max_agents_per_run_default.sql`, an `UPDATE`, leaves at 24).
///
/// A migration is forward-only and can never be edited, so a transcription slip is permanent:
/// `step_deadline_seconds` 7200 -> 720, `copy_max_total_bytes` losing a digit, or
/// `lease_ttl_seconds` and `lease_refresh_seconds` transposed would each keep the count at 24 and
/// pass every other test in the workspace. ANA-5's ten are pinned this way twice over
/// ([`ANA5_INTEGER_DEFAULTS`] and `pg_criteria.rs`); ANA-2's twelve were not (T2 audit).
#[tokio::test]
async fn the_twelve_ana2_defaults_land_with_their_values() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let keys: Vec<String> = ANA2_DEFAULTS
        .iter()
        .map(|(key, _)| (*key).to_owned())
        .collect();
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT key, value FROM app_setting WHERE key = ANY($1) ORDER BY key")
            .bind(&keys)
            .fetch_all(&db.pool)
            .await
            .expect("read ANA-2 defaults");

    assert_eq!(
        rows.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(),
        keys.iter().map(String::as_str).collect::<Vec<_>>(),
        "all twelve ANA-2 §5.4 keys landed, and the const is in the key order the query returns"
    );

    for ((key, expected), (_, actual)) in ANA2_DEFAULTS.iter().zip(&rows) {
        let expected: serde_json::Value =
            serde_json::from_str(expected).expect("the const carries JSON the migration wrote");
        assert_eq!(
            *actual, expected,
            "app_setting.{key} carries ANA-2 §5.4's value, as 0004 amends it"
        );
    }

    db.drop_db().await;
}

/// `0004_max_agents_per_run_default.sql` moves the 6 `0003_orchestration.sql` seeded to 8, and
/// only that 6: a value somebody chose is theirs, and a forward-only migration cannot tell a
/// deliberate 5 from a default, so it touches nothing but the exact seed.
///
/// Staged through [`MIGRATOR`] itself: `run_to(3)` stops after 0003, so the seed is observable
/// before 0004 runs, and `run_to(4)` afterwards applies 0004 alone (a plain `run` would carry on
/// into 0005 and later, which this case is not about).
#[tokio::test]
async fn the_0004_bump_moves_only_an_untouched_six() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    let read = || async {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT value FROM app_setting WHERE key = 'max_agents_per_run'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("app_setting.max_agents_per_run exists")
    };

    MIGRATOR
        .run_to(3, &db.pool)
        .await
        .expect("apply 0001 through 0003");
    assert_eq!(
        read().await,
        serde_json::json!(6),
        "0003_orchestration.sql seeds ANA-2 §5.4's 6, unedited"
    );

    sqlx::query("UPDATE app_setting SET value = '5'::jsonb WHERE key = 'max_agents_per_run'")
        .execute(&db.pool)
        .await
        .expect("a user lowers the cap to 5");
    MIGRATOR
        .run_to(4, &db.pool)
        .await
        .expect("apply 0004 alone");
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY 1")
        .fetch_all(&db.pool)
        .await
        .expect("read _sqlx_migrations");
    assert_eq!(applied, vec![1, 2, 3, 4], "0004 ran");
    assert_eq!(
        read().await,
        serde_json::json!(5),
        "0004 leaves a value that is not the seeded 6 alone"
    );

    db.drop_db().await;
}

/// The `agent_claude_cli.json` `settings`, verbatim: what a box seeded before 0018 holds, and
/// still the seed after it (MOD-96 review R1 kept `acceptEdits`).
fn old_cli_settings() -> serde_json::Value {
    json!({
        "cli": { "stream": "claude_stream_json", "permission_mode": "acceptEdits",
                 "extra_args": [] },
        "permission": { "default": "ask", "rules": [], "remembered": [] },
        "quota": { "source": "cli_rate_limit_event" },
        "usage": { "scope": "model_usage" }
    })
}

/// The pre-MOD-96 `agent_claude.json` `settings`, verbatim.
fn old_acp_settings() -> serde_json::Value {
    json!({
        "acp": { "protocol_version": 1,
                 "client_capabilities": { "fs_read": true, "fs_write": true, "terminal": false,
                                          "elicitation": false },
                 "model_config_id": null,
                 "session": { "load": true, "resume": true } },
        "permission": { "default": "ask", "rules": [], "remembered": [] },
        "quota": { "source": "acp_meta_rate_limit" },
        "usage": { "scope": "model_usage" }
    })
}

/// Inserts one `agent` row by hand (unchecked `sqlx::query`: no `.sqlx` entry), at `at`.
async fn insert_agent(
    pool: &sqlx::PgPool,
    name: &str,
    transport: &str,
    settings: serde_json::Value,
    at: chrono::DateTime<chrono::Utc>,
) {
    sqlx::query(
        "INSERT INTO agent (name, transport, launch, billing, settings, created_at, updated_at) \
         VALUES ($1, $2, '{}'::jsonb, 'subscription', $3, $4, $4)",
    )
    .bind(name)
    .bind(transport)
    .bind(settings)
    .bind(at)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("insert agent `{name}`: {err}"));
}

/// Every `agent` row's `name`, `settings` and `updated_at`, by name.
async fn agent_rows(
    pool: &sqlx::PgPool,
) -> Vec<(String, serde_json::Value, chrono::DateTime<chrono::Utc>)> {
    sqlx::query_as("SELECT name, settings, updated_at FROM agent ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read agent rows")
}

/// Runs migration `version`'s SQL a second time, outside the migrator (which would refuse to
/// re-apply it).
async fn rerun(pool: &sqlx::PgPool, version: i64) {
    let sql = MIGRATOR
        .iter()
        .find(|m| m.version == version)
        .unwrap_or_else(|| panic!("{version:04} is embedded"))
        .sql
        .as_str()
        .to_owned();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("{version:04} runs again: {err}"));
}

/// MOD-96 D6 (Q3 = b): `0018_seed_permission_mode.sql` pins a `claude` row seeded before MOD-96
/// to `acp.permission_mode: "default"` and touches nothing else in it. The `claude-cli` row keeps
/// `acceptEdits` (review R1), so 0018 leaves it byte-identical, `updated_at` included. The
/// trigger bumps `claude`'s `updated_at` (the migration never sets it), and a second run matches
/// nothing.
///
/// Staged at v17 through [`MIGRATOR`] so the rows exist before 0018 runs, as on a real box; the
/// `run_to(18)` afterwards applies 0018 alone (a plain `run` would carry on into 0028, which
/// patches the same rows) and no seed pass runs.
#[tokio::test]
async fn migration_0018_pins_the_old_claude_row_once() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(17, &db.pool)
        .await
        .expect("apply 0001 through 0017");
    let at = at_2026();
    insert_agent(&db.pool, "claude-cli", "cli", old_cli_settings(), at).await;
    insert_agent(&db.pool, "claude", "acp", old_acp_settings(), at).await;
    let before = agent_rows(&db.pool).await;

    MIGRATOR.run_to(18, &db.pool).await.expect("apply 0018");

    let mut expected_acp = old_acp_settings();
    expected_acp["acp"]["permission_mode"] = json!("default");

    let after = agent_rows(&db.pool).await;
    assert_eq!(after.len(), 2, "{after:?}");
    let (claude, claude_cli) = (&after[0], &after[1]);
    assert_eq!(claude.0, "claude");
    assert_eq!(claude_cli.0, "claude-cli");
    assert_eq!(
        claude_cli, &before[1],
        "claude-cli keeps `acceptEdits` and no rule: settings and updated_at are untouched"
    );
    assert_eq!(
        claude.1, expected_acp,
        "claude pins `default`; every other key is as seeded"
    );
    assert!(claude.2 > at, "the trigger bumps claude's updated_at");

    rerun(&db.pool, 18).await;
    assert_eq!(
        agent_rows(&db.pool).await,
        after,
        "a second run matches nothing: settings and updated_at are unchanged"
    );

    db.drop_db().await;
}

/// MOD-96 B6: 0018 is name-, transport- and value-keyed, and strict. A `claude` row whose
/// `acp.permission_mode` is already set, a `claude` row with no `acp` object, a `claude` row whose
/// mode is an explicit JSON `null` (review R1 NIT 10: `#>` yields JSON `null`, not SQL `NULL`, so
/// `IS NULL` does not match it) and the old values under another name are all left alone,
/// `updated_at` included.
#[tokio::test]
async fn migration_0018_leaves_edited_and_other_rows_alone() {
    let at = at_2026();

    // One `claude` row per world: the name is unique.
    let mut plan_mode = old_acp_settings();
    plan_mode["acp"]["permission_mode"] = json!("plan");
    let mut null_mode = old_acp_settings();
    null_mode["acp"]["permission_mode"] = serde_json::Value::Null;
    let worlds = [
        (plan_mode, "a `claude` row with a mode already set"),
        (json!({}), "a `claude` row with no `acp` object"),
        (
            null_mode,
            "a `claude` row whose mode is an explicit JSON null",
        ),
    ];

    for (claude, what) in worlds {
        let Some(db) = common::bare_db().await else {
            return;
        };
        MIGRATOR
            .run_to(17, &db.pool)
            .await
            .expect("apply 0001 through 0017");
        insert_agent(&db.pool, "claude", "acp", claude, at).await;
        insert_agent(&db.pool, "agy", "acp", old_acp_settings(), at).await;
        insert_agent(&db.pool, "my-claude", "acp", old_acp_settings(), at).await;

        let before = agent_rows(&db.pool).await;
        MIGRATOR.run_to(18, &db.pool).await.expect("apply 0018");
        assert_eq!(
            agent_rows(&db.pool).await,
            before,
            "{what}, and the old values under other names, are left alone"
        );
        db.drop_db().await;
    }
}

/// The list `0028_seed_api_billing_env.sql` writes, and the seeds carry (MOD-97 D3).
fn billing_env() -> serde_json::Value {
    json!(["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"])
}

/// MOD-97 D4: `0028_seed_api_billing_env.sql` adds `api_billing_env` to a `claude` (ACP) and a
/// `claude-cli` (CLI) row seeded before MOD-97, and touches nothing else in them. `agy` and a
/// user's own row are left byte-identical, `updated_at` included. The trigger bumps the patched
/// rows' `updated_at` (the migration never sets it), and a second run matches nothing.
///
/// Staged at v27 so the rows exist before 0028 runs, as on a real box; `run_to(28)` applies 0028
/// alone, so a later migration cannot move what this case sees.
#[tokio::test]
async fn migration_0028_seeds_the_billing_env_once() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(27, &db.pool)
        .await
        .expect("apply 0001 through 0027");
    let at = at_2026();
    let mut acp = old_acp_settings();
    acp["acp"]["permission_mode"] = json!("default");
    insert_agent(&db.pool, "claude", "acp", acp.clone(), at).await;
    insert_agent(&db.pool, "claude-cli", "cli", old_cli_settings(), at).await;
    insert_agent(&db.pool, "agy", "acp", old_acp_settings(), at).await;
    insert_agent(&db.pool, "my-claude", "cli", old_cli_settings(), at).await;
    let before = agent_rows(&db.pool).await;

    MIGRATOR.run_to(28, &db.pool).await.expect("apply 0028");

    let after = agent_rows(&db.pool).await;
    let names: Vec<&str> = after.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(names, ["agy", "claude", "claude-cli", "my-claude"]);

    let mut expected_acp = acp;
    expected_acp["api_billing_env"] = billing_env();
    let mut expected_cli = old_cli_settings();
    expected_cli["api_billing_env"] = billing_env();
    assert_eq!(
        after[1].1, expected_acp,
        "claude gains the list; every other key is as seeded"
    );
    assert_eq!(
        after[2].1, expected_cli,
        "claude-cli gains the list; every other key is as seeded"
    );
    assert!(after[1].2 > at, "the trigger bumps claude's updated_at");
    assert!(after[2].2 > at, "the trigger bumps claude-cli's updated_at");
    assert_eq!(after[0], before[0], "agy is untouched, updated_at included");
    assert_eq!(
        after[3], before[3],
        "a user's own row is untouched, updated_at included"
    );

    rerun(&db.pool, 28).await;
    assert_eq!(
        agent_rows(&db.pool).await,
        after,
        "a second run matches nothing: settings and updated_at are unchanged"
    );

    db.drop_db().await;
}

/// MOD-97 D4: 0028 is name-, transport- and key-keyed. A `claude` row whose `api_billing_env` is
/// already set is an explicit value and is left alone (`null` and `[]` mean none; `?` asks whether
/// the key exists, not what it holds), as are a settings value that is not an object and the
/// seeded names on the other transport, `updated_at` included.
#[tokio::test]
async fn migration_0028_leaves_explicit_and_other_rows_alone() {
    let at = at_2026();
    let with = |value: serde_json::Value| {
        let mut settings = old_acp_settings();
        settings["api_billing_env"] = value;
        settings
    };

    // One database per world: the name is unique.
    let worlds = [
        (
            "claude",
            "acp",
            with(json!([])),
            "a `claude` row with an explicit empty list",
        ),
        (
            "claude",
            "acp",
            with(json!(["MY_VAR"])),
            "a `claude` row with its own list",
        ),
        (
            "claude",
            "acp",
            with(serde_json::Value::Null),
            "a `claude` row whose list is an explicit null (none)",
        ),
        (
            "claude",
            "acp",
            json!(["not", "an", "object"]),
            "a `claude` row whose settings are not an object",
        ),
        (
            "claude",
            "cli",
            old_cli_settings(),
            "a `claude` row on the CLI transport",
        ),
        (
            "claude-cli",
            "acp",
            old_acp_settings(),
            "a `claude-cli` row on the ACP transport",
        ),
    ];

    for (name, transport, settings, what) in worlds {
        let Some(db) = common::bare_db().await else {
            return;
        };
        MIGRATOR
            .run_to(27, &db.pool)
            .await
            .expect("apply 0001 through 0027");
        insert_agent(&db.pool, name, transport, settings, at).await;

        let before = agent_rows(&db.pool).await;
        MIGRATOR.run_to(28, &db.pool).await.expect("apply 0028");
        assert_eq!(agent_rows(&db.pool).await, before, "{what} is left alone");
        db.drop_db().await;
    }
}

/// MOD-97 D3/D4: a fresh database gets the list from the seeds, not from 0028 (which runs before
/// the seed pass and so matches nothing there). `agy` carries none.
#[tokio::test]
async fn a_fresh_database_seeds_the_billing_env() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows: Vec<(String, Option<serde_json::Value>)> =
        sqlx::query_as("SELECT name, settings->'api_billing_env' FROM agent ORDER BY name")
            .fetch_all(&db.pool)
            .await
            .expect("read the seeded agent rows");
    assert_eq!(
        rows,
        [
            ("agy".to_owned(), None),
            ("claude".to_owned(), Some(billing_env())),
            ("claude-cli".to_owned(), Some(billing_env())),
        ]
    );
    db.drop_db().await;
}
