//! The `agents` topic of `pg_criteria`.

use super::*;

/// Plan D15(b) on Postgres: `set_step_usage` overwrites `run_step.usage` on every call, and
/// `COALESCE($3, prompt_digest)` keeps the stored digest when the caller supplies `None`.
///
/// `store::conformance`'s `set_step_usage_writes_usage_and_digest` can assert only the `Ok` /
/// `NotFound` shape, because §6.1 returns neither column (plan D15(a)); `store::mem`'s
/// `set_step_usage_writes_usage_every_time_and_the_digest_only_when_supplied` is the memory half of
/// the rule and this is the Postgres half. The third write is what keeps the second honest: the
/// column *is* writable, so surviving a `None` is a property of `COALESCE`, not of a frozen column.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_keeps_the_digest_a_none_call_does_not_supply() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 11 }),
            Some("d1ge57".to_owned()),
        )
        .await
        .expect("the first write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (
            Some("d1ge57".to_owned()),
            Some(serde_json::json!({ "input_tokens": 11 })),
        ),
        "a write that supplies a digest stores both columns"
    );

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 30, "output_tokens": 40 }),
            None,
        )
        .await
        .expect("a digest-free write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (
            Some("d1ge57".to_owned()),
            Some(serde_json::json!({ "input_tokens": 30, "output_tokens": 40 })),
        ),
        "`COALESCE($3, prompt_digest)`: usage is replaced, the digest a `None` does not supply \
         survives (D15(b))"
    );

    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({}),
            Some("f00d".to_owned()),
        )
        .await
        .expect("a second digest write must land");
    assert_eq!(
        step_usage(&db.pool, step).await,
        (Some("f00d".to_owned()), Some(serde_json::json!({}))),
        "a supplied digest does overwrite: the column is not merely immutable"
    );

    db.drop_db().await;
}

/// `set_step_prompt` writes `prompt_digest` and `trim_record` and **nothing else** on the row, the
/// `updated_at` trigger aside (`docs/ANA-5.md` §4.4).
///
/// `store::conformance::set_step_prompt_writes_digest_and_trim` observes the write through
/// `ReadStore::runs`, which §6.1 gives two derived figures and neither column, so it cannot say
/// what was *not* written; `store::mem`'s `set_step_prompt_writes_both_columns` is the memory half
/// of that claim and this is the Postgres half its doc comment names (T68, F-52 review, M2).
///
/// The whole row is compared as `jsonb` rather than a chosen column list, so a column added to
/// `run_step` later is covered without anyone remembering to extend this: the assertion is the
/// **set of keys that changed**, and a new column that `set_step_prompt` learns to write shows up
/// in it. The pre-write state is deliberately non-empty — a usage write and a first prompt write —
/// because a column that is `NULL` on both sides proves nothing about whether it was touched.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_writes_only_the_digest_and_the_record() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;

    /// The `run_step` row as a JSON object, so two of them can be diffed key by key.
    async fn row(pool: &PgPool, step: StepId) -> serde_json::Map<String, serde_json::Value> {
        let row = sqlx::query("SELECT to_jsonb(s) AS row FROM run_step s WHERE s.id = $1")
            .bind(step.as_uuid())
            .fetch_one(pool)
            .await
            .expect("the fixture step is there");
        match row.get::<serde_json::Value, _>("row") {
            serde_json::Value::Object(map) => map,
            other => panic!("to_jsonb of a row is an object, got {other}"),
        }
    }

    // Something in every column the write must not disturb, so "unchanged" is a real claim.
    db.store
        .set_step_usage(
            StepFence::Unleased,
            step,
            serde_json::json!({ "input_tokens": 7 }),
            None,
        )
        .await
        .expect("the usage write lands");
    db.store
        .set_step_prompt(
            StepFence::Unleased,
            step,
            "9f8e",
            &serde_json::json!({ "v": 1 }),
        )
        .await
        .expect("the first prompt write lands");

    let before = row(&db.pool, step).await;
    let record = serde_json::json!({ "estimated_after": 34_000, "sections": [], "v": 1 });
    db.store
        .set_step_prompt(StepFence::Unleased, step, "0a1b", &record)
        .await
        .expect("the second prompt write lands");
    let after = row(&db.pool, step).await;

    let mut changed: Vec<&str> = before
        .keys()
        .chain(after.keys())
        .map(String::as_str)
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    assert_eq!(
        changed,
        vec!["prompt_digest", "trim_record", "updated_at"],
        "the two columns §4.4 names, plus the migration's `BEFORE UPDATE` trigger's own"
    );

    assert_eq!(
        after.get("prompt_digest"),
        Some(&serde_json::json!("0a1b")),
        "the digest is overwritten unconditionally, unlike `set_step_usage`'s optional one"
    );
    assert_eq!(
        after.get("trim_record"),
        Some(&record),
        "the record is stored whole, not a projection of it"
    );
    assert_eq!(
        after.get("usage"),
        Some(&serde_json::json!({ "input_tokens": 7 })),
        "the pre-flight audit does not touch the post-flight figure"
    );

    let unknown = db
        .store
        .set_step_prompt(
            StepFence::Unleased,
            StepId::new(),
            "9f8e",
            &serde_json::json!({}),
        )
        .await;
    assert!(
        matches!(
            unknown,
            Err(htui_core::store::StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "a step no row has is NotFound, not a silent no-op, got {unknown:?}"
    );

    db.drop_db().await;
}

/// `PgStore::upsert_agent` read back through the inherent `agents()` (MOD-2 plan D3): a second
/// write of the same `agent.id` updates the row **in place** - one row, the new column values - and
/// `created_at` survives it, because the insert supplies it and the edit's `SET` list does not
/// (§5.7). `updated_at` is the migration's `BEFORE UPDATE` trigger's, not the caller's.
///
/// `store::conformance`'s `upsert_agent_by_id_name_unique` reads the row back from the outcome
/// (MOD-40 plan D5); this is the registry read-back, a second reader of the same row.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_agent_updates_in_place_and_keeps_created_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = AgentId::new();
    let created: DateTime<Utc> = "2020-01-02T03:04:05.000006Z"
        .parse()
        .expect("a microsecond-precision literal, which is `timestamptz`'s resolution");
    let inserted = Agent {
        id,
        name: "tester".to_owned(),
        transport: Transport::Cli,
        launch: serde_json::json!({ "argv": ["tester"], "env": {} }),
        models: vec!["small".to_owned()],
        default_model: Some("small".to_owned()),
        billing: Billing::PerToken,
        enabled: true,
        settings: serde_json::json!({ "cli": { "stream": "fake" } }),
        created_at: created,
        updated_at: created,
    };
    match db
        .store
        .upsert_agent(&inserted, None)
        .await
        .expect("the insert must land")
    {
        CasOutcome::Applied(row) => assert_eq!(
            row, inserted,
            "the create answers the row as stored, which is the row given: the literal is µs"
        ),
        stale @ CasOutcome::Stale(_) => panic!("a fresh id cannot be Stale, got {stale:?}"),
    }
    assert_eq!(
        agent_row(&db.store, id).await,
        inserted,
        "the insert round-trips column for column, both stamps included: the trigger is \
         `BEFORE UPDATE` only"
    );

    // Postgres' own clock, so the trigger's stamp is compared against the server that set it.
    let before: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&db.pool)
        .await
        .expect("read the server clock");

    let far_future: DateTime<Utc> = "2030-11-12T13:14:15.000016Z"
        .parse()
        .expect("a literal timestamp");
    let updated = Agent {
        name: "tester-renamed".to_owned(),
        transport: Transport::Acp,
        launch: serde_json::json!({ "argv": ["tester", "--acp"], "env": { "HTUI": "1" } }),
        models: vec!["small".to_owned(), "large".to_owned()],
        default_model: Some("large".to_owned()),
        billing: Billing::Subscription,
        enabled: false,
        settings: serde_json::json!({ "acp": { "permission_modes": true } }),
        created_at: far_future,
        updated_at: far_future,
        ..inserted.clone()
    };
    let edited = db
        .store
        .upsert_agent(&updated, Some(inserted.updated_at))
        .await
        .expect("the update must land");
    assert!(
        matches!(edited, CasOutcome::Applied(_)),
        "the insert's own stamp is the current token, got {edited:?}"
    );

    let registry = db.store.agents().await.expect("agents must not fail");
    assert_eq!(
        registry.iter().filter(|row| row.agent.id == id).count(),
        1,
        "the second write updated the row in place: an `UPDATE` by id, no second row"
    );
    assert_eq!(
        registry.len(),
        4,
        "the fixture's agents plus this one, and the rename took no other row with it"
    );
    let after = registry
        .into_iter()
        .find(|row| row.agent.id == id)
        .expect("the agent is in the registry");
    assert!(
        after.on_box.is_none(),
        "upsert_agent writes no agent_box row"
    );

    assert_eq!(
        after.agent,
        Agent {
            created_at: created,
            updated_at: after.agent.updated_at,
            ..updated.clone()
        },
        "every column in the edit's `SET` list took the second write's value, and `created_at` is \
         still the insert's"
    );
    assert_ne!(
        after.agent.created_at, far_future,
        "`created_at` is not in the `SET` list, so the update could not move it"
    );
    assert!(
        after.agent.updated_at > inserted.updated_at
            && after.agent.updated_at >= before
            && after.agent.updated_at != far_future,
        "the `BEFORE UPDATE` trigger owns `updated_at`: it is this write's server clock, not the \
         {far_future} the caller supplied, got {}",
        after.agent.updated_at
    );

    db.drop_db().await;
}

/// The `PgStore` inherent reads T4's `Backend` dispatches over, against the fixture.
#[tokio::test(flavor = "multi_thread")]
async fn inherent_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspaces = db
        .store
        .workspaces()
        .await
        .expect("workspaces must not fail");
    assert_eq!(
        workspaces
            .iter()
            .map(|ws| ws.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Graphics", "Platform"],
        "workspaces are ordered by name"
    );
    let platform = workspaces
        .iter()
        .find(|ws| ws.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("the Platform workspace is here");
    assert_eq!(
        platform
            .projects
            .iter()
            .map(|p| p.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["htui", "agy"],
        "a workspace's projects are ordered by workspace_project.position"
    );

    let scope = htui_core::model::Scope::from_workspace(platform);
    assert_eq!(
        db.store
            .projects(&scope)
            .await
            .expect("projects must not fail")
            .iter()
            .map(|p| p.project_id)
            .collect::<Vec<_>>(),
        scope.project_ids,
        "the scope's projects come back in scope order"
    );
    assert_eq!(
        db.store
            .active_runs(&scope)
            .await
            .expect("active_runs must not fail"),
        3,
        "the Platform fixture's runs on the top bar: RUN_2 queued and, since MOD-144's fixture, \
         RUN_4 running and RUN_5 awaiting approval"
    );

    let info = db
        .store
        .box_info()
        .await
        .expect("box_info must not fail")
        .expect("this box is registered");
    assert_eq!(
        info.box_id,
        db.store.this_box(),
        "box_info answers for this box"
    );
    // MOD-4 milestone 1, T1 audit A-5: `probed_tags` and `declared_tags` are adjacent
    // `Vec<String>` fields of `BoxInfo` and `query_as!` binds **positionally**, so transposing
    // them in the select list type-checks and binds silently. The fixture seeds two deliberately
    // different sets, and this names which is which.
    assert_eq!(
        (info.probed_tags.as_slice(), info.declared_tags.as_slice()),
        (
            ["rust".to_owned(), "msvc".to_owned(), "cmake".to_owned()].as_slice(),
            ["gpu".to_owned()].as_slice()
        ),
        "the probe wrote the toolchain tags and the human declared `gpu`; the two are not swapped"
    );
    assert_eq!(
        info.settings,
        serde_json::json!({ "max_concurrent_items": 2 }),
        "box.settings comes back whole (ANA-2 §4.7)"
    );

    // MOD-2 plan D3: the registry read is inherent too, because `agent` / `agent_box` are not
    // mirrored. The demo loader inserts the seed's `agent` rows and no `agent_box` row at all, so
    // every summary is unprobed on this box.
    let agents = db.store.agents().await.expect("agents must not fail");
    assert_eq!(
        agents
            .iter()
            .map(|row| row.agent.name.as_str())
            .collect::<Vec<_>>(),
        vec!["agy", "claude", "claude-cli"],
        "the registry comes back ordered by agent.name"
    );
    assert!(
        agents.iter().all(|row| row.on_box.is_none()),
        "no agent_box row exists for this box, so every summary is unprobed"
    );
    assert_eq!(
        agents
            .iter()
            .find(|row| row.agent.name == "claude")
            .expect("claude is registered")
            .agent
            .id,
        ids::AGENT_CLAUDE,
        "the summary carries the whole agent row, id included"
    );

    // `ItemFilter::text` is a literal substring, not a pattern: `MemStore` uses `contains` and the
    // mirror uses `instr`, so `%` and `_` must not act as LIKE wildcards here either.
    let text_filter = |needle: &str| ItemFilter {
        text: Some(needle.to_owned()),
        ..ItemFilter::default()
    };
    assert!(
        !db.store
            .items(&scope, &text_filter("EAT-"))
            .await
            .expect("items must not fail")
            .is_empty(),
        "a literal substring of a key still matches"
    );
    for wildcard in ["_", "%", "%EAT%", "F_AT-1"] {
        assert!(
            db.store
                .items(&scope, &text_filter(wildcard))
                .await
                .expect("items must not fail")
                .is_empty(),
            "`{wildcard}` is a literal needle, and no fixture key or title contains it"
        );
    }

    db.drop_db().await;
}

/// MOD-2 D44: the ANA-4 §4.6 snapshot survives `agent_box.probe` unchanged, and MOD-4's skip
/// predicate can read `probe->>'status'` straight out of SQL (`docs/ANA-2.md` §7).
///
/// `htui-store` cannot name `htui_agent::probe::ProbeSnapshot` - the dependency runs the other way
/// (D44) - so the document is hand-written here in the shape that type serialises to. That is the
/// point of the case: the column is opaque to this crate, and anything the driver writes has to
/// come back byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_snapshot_round_trips_through_agent_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let snapshot = serde_json::json!({
        "transport": "acp",
        "resolved": {
            "command": "/usr/bin/node",
            "args": ["/opt/claude-code-acp/dist/index.js"],
            "env": { "CLAUDE_CODE_EXECUTABLE": "/usr/bin/claude" },
        },
        "tools": { "claude": "2.1.263", "claude_agent_acp": null, "node": "22.19.0" },
        "handshake": {
            "at": "2026-09-08T12:00:00Z",
            "protocol_version": 1,
            "agent_name": "claude-code-acp",
            "agent_version": "0.7.1",
            "capabilities": { "loadSession": false },
            "auth_methods": [],
        },
        "status": "ready",
        "stderr_tail": null,
        "source": "probe",
    });
    let row = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: db.store.this_box(),
        enabled: true,
        version: Some("0.7.1".to_owned()),
        path: Some("/usr/bin/node".to_owned()),
        probed_at: Some(Utc::now()),
        quota: None,
        quota_at: None,
        updated_at: Utc::now(),
        probe: Some(snapshot.clone()),
    };
    db.store
        .upsert_agent_box(&row)
        .await
        .expect("the probe row lands");

    let on_box = db
        .store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
        .expect("claude is registered")
        .on_box
        .expect("this box now has an agent_box row");
    assert_eq!(
        on_box.probe.as_ref(),
        Some(&snapshot),
        "the JSONB document comes back exactly as it went in"
    );

    let status: Option<String> =
        sqlx::query_scalar("SELECT probe->>'status' FROM agent_box WHERE agent_id = $1")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read probe->>'status'");
    assert_eq!(
        status.as_deref(),
        Some("ready"),
        "MOD-4's skip condition reads the status out of SQL, not out of Rust"
    );

    db.store
        .upsert_agent_box(&AgentBox { probe: None, ..row })
        .await
        .expect("the cleared row lands");
    let cleared: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT probe FROM agent_box WHERE agent_id = $1")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read probe");
    assert_eq!(cleared, None, "a `None` probe writes SQL NULL, not `null`");
    assert_eq!(
        db.store
            .agents()
            .await
            .expect("agents must not fail")
            .into_iter()
            .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
            .and_then(|summary| summary.on_box)
            .and_then(|on_box| on_box.probe),
        None,
        "and the read comes back `None`"
    );

    db.drop_db().await;
}

/// MOD-2 plan D67: `set_agent_box_quota` writes the two quota columns of an existing row and
/// leaves `agent_box.probe` byte-identical.
///
/// The claim the narrow setter exists for, asserted in SQL rather than assumed: a latch runs
/// inside a chat while a re-probe of the same row may be running beside it, so the statement that
/// writes the allowance must not be the statement that writes the §4.6 snapshot. `updated_at` is
/// read too, because the two backends have to agree on it - `MemStore` bumps it by hand and
/// Postgres has `agent_box` in the `BEFORE UPDATE` trigger loop (`0001_init.sql:577`), so no
/// `SET updated_at` is needed here.
#[tokio::test(flavor = "multi_thread")]
async fn set_agent_box_quota_leaves_probe_byte_identical() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    // A document big enough that "byte-identical" is a claim about a payload and not about a
    // two-key object JSONB might normalise either way.
    let snapshot = serde_json::json!({
        "transport": "acp",
        "resolved": {
            "command": "/usr/bin/node",
            "args": ["/opt/claude-code-acp/dist/index.js", "--stdio"],
            "env": { "CLAUDE_CODE_EXECUTABLE": "/usr/bin/claude" },
        },
        "tools": { "claude": "2.1.263", "claude_agent_acp": null, "node": "22.19.0" },
        "handshake": {
            "at": "2026-09-08T12:00:00Z",
            "protocol_version": 1,
            "agent_name": "claude-code-acp",
            "agent_version": "0.7.1",
            "capabilities": { "loadSession": false },
            "auth_methods": [],
        },
        "status": "ready",
        "stderr_tail": null,
        "source": "probe",
    });
    // Microsecond-precision literals, `timestamptz`'s resolution — the
    // `upsert_agent_updates_in_place_and_keeps_created_at` precedent above. `Utc::now()` carries
    // nanoseconds Postgres rounds away, and this case compares stamps for equality.
    let probed_at: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: db.store.this_box(),
            enabled: true,
            version: Some("0.7.1".to_owned()),
            path: Some("/usr/bin/node".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(snapshot.clone()),
        })
        .await
        .expect("the probe row lands");
    let before: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(db.store.this_box().as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");

    let quota = serde_json::json!({
        "source": "acp_meta_rate_limit",
        "billing": "subscription",
        "status": "allowed",
        "exhausted": false,
        "windows": [{ "id": "five_hour", "utilization": 0.11 }],
        "spend": { "session_micros": 351, "currency": "USD" },
        "observed_at": "2026-09-10T09:00:00Z",
    });
    let quota_at: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    assert!(
        db.store
            .set_agent_box_quota(
                ids::AGENT_CLAUDE,
                db.store.this_box(),
                quota.clone(),
                quota_at,
            )
            .await
            .expect("the latch lands on the probed row"),
        "a first latch writes"
    );

    let row = sqlx::query(
        "SELECT probe, quota, quota_at, updated_at, enabled, version, path, probed_at \
         FROM agent_box WHERE agent_id = $1 AND box_id = $2",
    )
    .bind(ids::AGENT_CLAUDE.as_uuid())
    .bind(db.store.this_box().as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the latched row");
    assert_eq!(
        row.get::<Option<serde_json::Value>, _>("probe").as_ref(),
        Some(&snapshot),
        "the §4.6 snapshot survives the latch byte for byte (D67)"
    );
    assert_eq!(
        row.get::<Option<serde_json::Value>, _>("quota").as_ref(),
        Some(&quota),
        "the document is what the call passed"
    );
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("quota_at"),
        Some(quota_at),
        "and `quota_at` with it"
    );
    assert!(
        row.get::<bool, _>("enabled"),
        "`enabled` is not one of the two columns"
    );
    assert_eq!(
        row.get::<Option<String>, _>("version").as_deref(),
        Some("0.7.1"),
        "nor is `version`"
    );
    assert_eq!(
        row.get::<Option<String>, _>("path").as_deref(),
        Some("/usr/bin/node"),
        "nor is `path`"
    );
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("probed_at"),
        Some(probed_at),
        "nor is `probed_at`: a latch is not a probe"
    );
    assert!(
        row.get::<DateTime<Utc>, _>("updated_at") > before,
        "`updated_at` moved, and the `BEFORE UPDATE` trigger - not the statement - moved it"
    );

    let missing = db
        .store
        .set_agent_box_quota(AgentId::new(), db.store.this_box(), quota, quota_at)
        .await;
    assert!(
        matches!(
            missing,
            Err(htui_core::store::StoreError::NotFound {
                entity: "agent_box",
                ..
            })
        ),
        "a key no row has is the `NotFound`; there is no insert path, got {missing:?}"
    );

    db.drop_db().await;
}

/// MOD-2 plan D74: `upsert_agent_box` can neither **set** nor **clear** `agent_box.quota` /
/// `quota_at`. `set_agent_box_quota` is their only writer.
///
/// The proof has to be SQL-level, not trait-level: what is being removed is a
/// `quota = EXCLUDED.quota` line out of an `ON CONFLICT ... DO UPDATE SET` list and a column out
/// of an `INSERT` list, and no `WriteStore` call can see either. Both paths are read back with a
/// raw `SELECT`.
///
/// The bug this closes is not a race that needs unlucky timing. `probe::agent_box_row` used to
/// read `quota` off a row fetched at chat start and hand it to a statement whose `SET` list wrote
/// it back, so every latch that landed in between was discarded - a lost update by construction.
/// `COALESCE(EXCLUDED.quota, agent_box.quota)` was considered and rejected: it would still let an
/// upsert *set* the column, and it would make clearing it impossible.
#[tokio::test(flavor = "multi_thread")]
async fn an_upsert_can_neither_set_nor_clear_the_quota_columns() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    /// `quota`, `quota_at` and the one probe column, straight out of SQL.
    async fn columns(
        pool: &PgPool,
        box_id: BoxId,
    ) -> (
        Option<serde_json::Value>,
        Option<DateTime<Utc>>,
        Option<String>,
    ) {
        let row = sqlx::query(
            "SELECT quota, quota_at, version FROM agent_box WHERE agent_id = $1 AND box_id = $2",
        )
        .bind(ids::AGENT_CLAUDE.as_uuid())
        .bind(box_id.as_uuid())
        .fetch_one(pool)
        .await
        .expect("read the agent_box row");
        (row.get("quota"), row.get("quota_at"), row.get("version"))
    }

    let stamp: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    let probed = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: db.store.this_box(),
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/claude".to_owned()),
        probed_at: Some(stamp),
        // The insert path.
        quota: Some(serde_json::json!({ "invented": "by the probe" })),
        quota_at: Some(stamp),
        updated_at: stamp,
        probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
    };
    db.store
        .upsert_agent_box(&probed)
        .await
        .expect("an `AgentBox` carrying a quota is accepted, not refused");
    let (quota, quota_at, _) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        (quota, quota_at),
        (None, None),
        "the two columns left the INSERT list, so a fresh row is NULL/NULL - the column default \
         and the honest value: a row nobody has latched has no observed allowance"
    );

    let latched = serde_json::json!({
        "source": "acp_meta_rate_limit",
        "spend": { "session_micros": 351, "currency": "USD" },
    });
    let latched_at: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            db.store.this_box(),
            latched.clone(),
            latched_at,
        )
        .await
        .expect("the only writer writes");

    // The conflict path, first half: a re-probe handing back the row it read before the latch.
    db.store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            quota: Some(serde_json::json!({ "stale": "read before the latch" })),
            quota_at: None,
            ..probed.clone()
        })
        .await
        .expect("the update lands");
    let (quota, quota_at, version) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        quota.as_ref(),
        Some(&latched),
        "`quota = EXCLUDED.quota` is gone from the SET list: the latch stands"
    );
    assert_eq!(quota_at, Some(latched_at), "and `quota_at` with it");
    assert_eq!(
        version.as_deref(),
        Some("1.3.0"),
        "the columns still in the SET list took the second write's value, so this is a row the \
         upsert really did update"
    );

    // Second half: a `None` cannot clear them either, the way a `None` probe clears its own.
    db.store
        .upsert_agent_box(&AgentBox {
            quota: None,
            quota_at: None,
            ..probed
        })
        .await
        .expect("the second update lands");
    let (quota, quota_at, _) = columns(&db.pool, db.store.this_box()).await;
    assert_eq!(
        quota.as_ref(),
        Some(&latched),
        "clearing a latch is `set_agent_box_quota`'s too; an upsert has no way to do it"
    );
    assert_eq!(quota_at, Some(latched_at));

    db.drop_db().await;
}

/// MOD-23 (plan D242): a probed `agent_box` row for `agent_id` on `box_id`, as the probe writes
/// one, stamped with microsecond literals so a read-back compares stamps for equality.
fn switch_probed_row(
    agent_id: AgentId,
    box_id: BoxId,
    probe: serde_json::Value,
    enabled: bool,
) -> AgentBox {
    let probed_at: DateTime<Utc> = "2026-09-29T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    AgentBox {
        agent_id,
        box_id,
        enabled,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/agent".to_owned()),
        probed_at: Some(probed_at),
        quota: None,
        quota_at: None,
        updated_at: probed_at,
        probe: Some(probe),
    }
}

/// MOD-23 (plan D242): this box's summary of one agent through the inherent `PgStore::agents`,
/// the read the Settings tab gets.
async fn switch_summary(store: &PgStore, agent_id: AgentId) -> htui_core::model::AgentSummary {
    store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|row| row.agent.id == agent_id)
        .expect("the agent is registered")
}

/// MOD-23 plan D242: the Postgres half of
/// `mem.rs::a_switched_off_row_stays_off_under_an_upsert_that_says_enabled`. A re-probe's
/// `upsert_agent_box` that says `enabled: true` over a switched-off row writes every other column
/// it owns and leaves `enabled` false: `enabled = EXCLUDED.enabled AND NOT agent_box.user_off`.
#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_row_survives_a_re_probe_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    let ready = switch_probed_row(
        ids::AGENT_CLAUDE,
        this_box,
        serde_json::json!({ "status": "ready", "source": "probe" }),
        true,
    );
    db.store
        .upsert_agent_box(&ready)
        .await
        .expect("the probe row lands");
    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, false)
        .await
        .expect("the switch lands");

    db.store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            ..ready
        })
        .await
        .expect("a re-probe lands on a switched-off row");

    let summary = switch_summary(&db.store, ids::AGENT_CLAUDE).await;
    let row = summary.on_box.expect("this box has an agent_box row");
    assert!(!row.enabled, "the re-probe cannot switch the row back on");
    assert!(summary.user_off, "`ab.user_off` is projected");
    assert_eq!(
        row.version.as_deref(),
        Some("1.3.0"),
        "the upsert still wrote the columns it owns: only `enabled` is vetoed"
    );

    db.drop_db().await;
}

/// MOD-23 plan D242, blueprint D249: switching on clears `user_off` and re-derives `enabled` from
/// the stored probe. `ready` is enabled, `unauthenticated` is not, and a probe document without
/// `status` is not either, **without** the `23502` the plan's arm raised (`true AND NULL`).
#[tokio::test(flavor = "multi_thread")]
async fn switching_on_restores_the_probe_verdict_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    for (agent_id, probe, enabled) in [
        (
            ids::AGENT_CLAUDE,
            serde_json::json!({ "status": "ready", "source": "probe" }),
            true,
        ),
        (
            ids::AGENT_AGY,
            serde_json::json!({ "status": "unauthenticated", "source": "probe" }),
            false,
        ),
        (
            ids::AGENT_CLAUDE_CLI,
            serde_json::json!({ "source": "probe" }),
            false,
        ),
    ] {
        db.store
            .upsert_agent_box(&switch_probed_row(agent_id, this_box, probe, enabled))
            .await
            .expect("the probe row lands");
        db.store
            .set_agent_box_enabled(agent_id, this_box, false)
            .await
            .expect("switched off");
        db.store
            .set_agent_box_enabled(agent_id, this_box, true)
            .await
            .expect("switched back on, a status-less probe included");
    }

    let ready = switch_summary(&db.store, ids::AGENT_CLAUDE).await;
    assert!(
        ready.on_box.as_ref().expect("a row").enabled,
        "a `ready` row switched back on is enabled"
    );
    assert!(!ready.user_off, "and the veto is gone");

    let unauthenticated = switch_summary(&db.store, ids::AGENT_AGY).await;
    assert!(
        !unauthenticated.on_box.as_ref().expect("a row").enabled,
        "an `unauthenticated` row switched back on is still unavailable"
    );
    assert!(
        !unauthenticated.user_off,
        "but it is the probe that says so now, not the switch"
    );

    let status_less = switch_summary(&db.store, ids::AGENT_CLAUDE_CLI).await;
    assert!(
        !status_less.on_box.as_ref().expect("a row").enabled,
        "a probe document without `status` is not ready (D249's COALESCE)"
    );
    assert!(!status_less.user_off, "and the switch-on landed");

    db.drop_db().await;
}

/// MOD-23 plan D242: the switch is one statement two columns wide. `probe` (compared as a JSON
/// value), `version`, `path`, `probed_at`, `quota` and `quota_at` read back identical across an
/// off and an on, and `updated_at` is moved by the `BEFORE UPDATE` trigger.
#[tokio::test(flavor = "multi_thread")]
async fn the_switch_leaves_the_probe_columns_byte_identical_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    db.store
        .upsert_agent_box(&switch_probed_row(
            ids::AGENT_CLAUDE,
            this_box,
            serde_json::json!({
                "status": "ready",
                "source": "probe",
                "tools": { "claude": "2.1.263", "node": "22.19.0" },
                "stderr_tail": null,
            }),
            true,
        ))
        .await
        .expect("the probe row lands");
    let quota_at: DateTime<Utc> = "2026-09-29T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    db.store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            this_box,
            serde_json::json!({ "source": "acp_meta_rate_limit", "spend": { "session_micros": 351 } }),
            quota_at,
        )
        .await
        .expect("the latch lands");
    let before = switch_summary(&db.store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");
    let stamped_before: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");

    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, false)
        .await
        .expect("switched off");
    db.store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, this_box, true)
        .await
        .expect("switched on");

    let after = switch_summary(&db.store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");
    assert_eq!(
        AgentBox {
            updated_at: before.updated_at,
            ..after.clone()
        },
        before,
        "`probe`, `version`, `path`, `probed_at`, `quota` and `quota_at` are untouched, and a \
         `ready` row switched off and on is enabled again"
    );
    let stamped_after: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_CLAUDE.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert!(
        stamped_after > stamped_before,
        "`updated_at` is the trigger's, and the switch moved it"
    );

    db.drop_db().await;
}

/// MOD-23 plan D242: the switch on an agent this box has never probed inserts a bare row, every
/// probe column `NULL` and `user_off` true, so the setting survives until the first probe.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_on_an_unprobed_agent_inserts_a_bare_row_on_postgres() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let this_box = db.store.this_box();
    assert!(
        switch_summary(&db.store, ids::AGENT_AGY)
            .await
            .on_box
            .is_none(),
        "the demo holds no agent_box row"
    );

    db.store
        .set_agent_box_enabled(ids::AGENT_AGY, this_box, false)
        .await
        .expect("an absent pair is written, not refused");

    let summary = switch_summary(&db.store, ids::AGENT_AGY).await;
    assert!(summary.user_off, "the switch is reported");
    let row = summary.on_box.expect("the switch inserted a row");
    assert_eq!(
        AgentBox {
            agent_id: ids::AGENT_AGY,
            box_id: this_box,
            enabled: false,
            version: None,
            path: None,
            probed_at: None,
            quota: None,
            quota_at: None,
            updated_at: row.updated_at,
            probe: None,
        },
        row,
        "a bare row: switched off, and never probed"
    );
    let user_off: bool =
        sqlx::query_scalar("SELECT user_off FROM agent_box WHERE agent_id = $1 AND box_id = $2")
            .bind(ids::AGENT_AGY.as_uuid())
            .bind(this_box.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read user_off");
    assert!(user_off, "the column itself holds the veto");

    db.drop_db().await;
}

/// MOD-40 plan D4: a latch older than the stored `quota_at` writes **nothing** — the whole row,
/// read as `jsonb`, is byte-identical across it, `updated_at` included: a guarded `UPDATE` that
/// matched no row fires no `BEFORE UPDATE` trigger. The conformance case
/// `an_older_quota_is_a_no_op` pins the order through the seam; this is the SQL-level read-back.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_quota_leaves_the_row_byte_identical() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    // Microsecond literals, `timestamptz`'s resolution, as the latch case above.
    let probed_at: DateTime<Utc> = "2026-09-10T06:00:00.000123Z"
        .parse()
        .expect("a microsecond-precision literal");
    let t2: DateTime<Utc> = "2026-09-10T09:00:00.000456Z"
        .parse()
        .expect("a microsecond-precision literal");
    let t1 = t2 - TimeDelta::minutes(1);
    let box_id = db.store.this_box();
    db.store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id,
            enabled: true,
            version: Some("0.7.1".to_owned()),
            path: Some("/usr/bin/node".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the probe row lands");
    assert!(
        db.store
            .set_agent_box_quota(ids::AGENT_CLAUDE, box_id, serde_json::json!({ "v": 2 }), t2)
            .await
            .expect("the newer latch finds its row"),
        "the first latch writes"
    );
    let row = || async {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT to_jsonb(ab) FROM agent_box ab WHERE agent_id = $1 AND box_id = $2",
        )
        .bind(ids::AGENT_CLAUDE.as_uuid())
        .bind(box_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the latched row")
    };
    let before = row().await;

    assert!(
        !db.store
            .set_agent_box_quota(ids::AGENT_CLAUDE, box_id, serde_json::json!({ "v": 1 }), t1)
            .await
            .expect("the older latch finds its row"),
        "an older latch is refused"
    );
    assert_eq!(
        row().await,
        before,
        "a refused latch leaves the whole row byte-identical, `updated_at` included"
    );

    db.drop_db().await;
}

/// MOD-40 plan D7 (C4), MOD-43 M3 (P3): the box heartbeat stamps `last_seen_at` with the server's
/// clock and touches nothing else a person, the probe or registration owns. The registered box's
/// `settings` is `{}`, a `tui` box, so a `Tui` beat also stamps `executor_seen_at`: the beat moves
/// three columns (`last_seen_at`, `executor_seen_at`, and `updated_at` through its trigger). The
/// rest of the row is read as `jsonb` minus those three and compared whole.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_advances_last_seen_at() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let id = db.store.this_box();
    let row = || async {
        let row = sqlx::query(
            "SELECT last_seen_at, \
                    to_jsonb(b) - 'last_seen_at' - 'updated_at' - 'executor_seen_at' AS rest \
             FROM box b WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the registered box row");
        (
            row.get::<DateTime<Utc>, _>("last_seen_at"),
            row.get::<serde_json::Value, _>("rest"),
        )
    };
    let (seen0, rest0) = row().await;
    let server: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&db.pool)
        .await
        .expect("read the server clock");

    assert!(
        db.store
            .touch_box(id, &htui_core::model::Executor::Tui)
            .await
            .expect("the heartbeat reaches the server"),
        "the registered box has a row to touch"
    );
    let (seen1, rest1) = row().await;
    assert!(
        seen1 > seen0,
        "the beat moved `last_seen_at`: {seen0} -> {seen1}"
    );
    assert!(
        seen1 >= server,
        "the stamp is the server's, taken after the read: {seen1} < {server}"
    );
    assert_eq!(
        rest1, rest0,
        "a heartbeat writes `last_seen_at` and nothing a person, the probe or registration owns; \
         `edit_version` included"
    );

    db.drop_db().await;
}

/// MOD-43 M3 (P3): a beat stamps `executor_seen_at` only when the beating role is the box's
/// executor by `Executor::of`'s reading (a missing key is `tui`; JSON `null`, a number or a
/// non-object blob is nobody), and always moves `last_seen_at`.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_stamps_the_executor_only_for_its_own_role() {
    use htui_core::model::Executor;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let id = db.store.this_box();
    let set = |settings: serde_json::Value| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "UPDATE box SET settings = $2, executor_seen_at = NULL, \
                        last_seen_at = '2000-01-01T00:00:00Z' WHERE id = $1",
            )
            .bind(id.as_uuid())
            .bind(settings)
            .execute(&pool)
            .await
            .expect("plant the box's settings");
        }
    };
    let read = || async {
        sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(
            "SELECT last_seen_at, executor_seen_at FROM box WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the box's stamps")
    };
    let planted: DateTime<Utc> = "2000-01-01T00:00:00Z".parse().expect("a timestamp");

    // (settings, role, executor_seen_at stamped)
    let cases = [
        (serde_json::json!({}), Executor::Tui, true),
        (serde_json::json!({}), Executor::Worker, false),
        (
            serde_json::json!({ "executor": "tui" }),
            Executor::Tui,
            true,
        ),
        (
            serde_json::json!({ "executor": "worker" }),
            Executor::Worker,
            true,
        ),
        (
            serde_json::json!({ "executor": "worker" }),
            Executor::Tui,
            false,
        ),
        (
            serde_json::json!({ "executor": "Worker" }),
            Executor::Worker,
            false,
        ),
        (
            serde_json::json!({ "executor": null }),
            Executor::Tui,
            false,
        ),
        (
            serde_json::json!({ "executor": null }),
            Executor::Worker,
            false,
        ),
        (serde_json::json!({ "executor": 7 }), Executor::Tui, false),
        (
            serde_json::json!({ "executor": 7 }),
            Executor::Worker,
            false,
        ),
        (serde_json::json!([]), Executor::Tui, false),
        (serde_json::json!([]), Executor::Worker, false),
    ];
    for (settings, role, stamped) in cases {
        let case = format!("{settings} beaten by {role}");
        set(settings).await;
        assert!(
            db.store
                .touch_box(id, &role)
                .await
                .unwrap_or_else(|err| panic!("{case}: the beat reaches the server: {err}")),
            "{case}: the registered box has a row to touch"
        );
        let (seen, executor_seen) = read().await;
        assert!(seen > planted, "{case}: `last_seen_at` always moves");
        assert_eq!(
            executor_seen.is_some(),
            stamped,
            "{case}: `executor_seen_at` is stamped only by the box's own executor"
        );
        if let Some(at) = executor_seen {
            assert!(
                at > planted,
                "{case}: the executor's stamp is the server's clock"
            );
        }
    }

    db.drop_db().await;
}

/// MOD-40 plan D7: a heartbeat for an id with no row answers `false` and inserts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn touch_box_on_an_unknown_box_is_false() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let before = common::count(&db.pool, "box").await;

    assert!(
        !db.store
            .touch_box(BoxId::new(), &htui_core::model::Executor::Worker)
            .await
            .expect("a heartbeat for an unknown id is not an error"),
        "an unknown id has no row to touch"
    );
    assert_eq!(
        common::count(&db.pool, "box").await,
        before,
        "no insert path: an unknown id is `false`, never a row"
    );

    db.drop_db().await;
}
