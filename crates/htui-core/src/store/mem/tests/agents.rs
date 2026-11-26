//! Agent rows per box: upserts, the on/off switch, quota and probe columns.

use super::*;

/// `agents()` joins this box's `agent_box`, and only this box's.
#[tokio::test]
async fn agents_join_this_box_only() {
    let store = MemStore::demo();
    let plain = store.agents().await.expect("agents must not fail");
    assert_eq!(
        plain
            .iter()
            .map(|row| row.agent.name.as_str())
            .collect::<Vec<_>>(),
        vec!["agy", "claude", "claude-cli"],
        "ordered by agent.name"
    );
    assert!(
        plain.iter().all(|row| row.on_box.is_none()),
        "no fixture loads agent_box"
    );

    let now = Utc::now();
    let probed = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: ids::BOX,
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("claude".to_owned()),
        probed_at: Some(now),
        quota: None,
        quota_at: None,
        updated_at: now,
        probe: Some(serde_json::json!({ "status": "missing" })),
    };
    store
        .upsert_agent_box(&probed)
        .await
        .expect("the probe row lands");

    let joined = store.agents().await.expect("agents must not fail");
    let claude = joined
        .iter()
        .find(|row| row.agent.name == "claude")
        .expect("claude is registered");
    assert_eq!(
        claude
            .on_box
            .as_ref()
            .and_then(|row| row.version.as_deref()),
        Some("1.2.3"),
        "this box's agent_box is joined in"
    );
    assert_eq!(
        claude
            .on_box
            .as_ref()
            .and_then(|row| row.probe.as_ref())
            .and_then(|probe| probe["status"].as_str()),
        Some("missing"),
        "the ANA-4 §4.6 snapshot rides the join as an opaque document (MOD-2 D44)"
    );
    assert!(
        joined
            .iter()
            .find(|row| row.agent.name == "agy")
            .expect("agy is registered")
            .on_box
            .is_none(),
        "an agent with no row for this box stays None"
    );

    store
        .upsert_agent_box(&AgentBox {
            probe: None,
            ..probed
        })
        .await
        .expect("the cleared row lands");
    assert_eq!(
        store
            .agents()
            .await
            .expect("agents must not fail")
            .iter()
            .find(|row| row.agent.name == "claude")
            .and_then(|row| row.on_box.as_ref())
            .and_then(|row| row.probe.as_ref()),
        None,
        "a second upsert with `probe: None` clears the snapshot"
    );
}

/// MOD-2 plan D67: the narrow setter writes `quota` and `quota_at` and touches no other
/// column - the `probe` snapshot above all, which is the whole reason the latch does not go
/// through `upsert_agent_box`.
///
/// The read-back is here rather than in `store::conformance` because [`WriteStore`] has no
/// registry read; `pg_criteria.rs` asserts the same claim in SQL, and the two together are
/// what keeps the backends from drifting.
#[tokio::test]
async fn set_agent_box_quota_leaves_probe_and_version_alone() {
    let store = MemStore::demo();
    let snapshot = serde_json::json!({ "status": "ready", "source": "probe" });
    let probed_at = Utc::now() - TimeDelta::hours(3);
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("claude".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(snapshot.clone()),
        })
        .await
        .expect("the probe row lands");
    let before = store
        .read(|state| {
            state
                .agent_boxes
                .get(&(ids::AGENT_CLAUDE, ids::BOX))
                .cloned()
        })
        .expect("the row is stored");

    let quota = serde_json::json!({
        "source": "acp_meta_rate_limit",
        "spend": { "session_micros": 351, "currency": "USD" },
    });
    let quota_at = Utc::now();
    assert!(
        store
            .set_agent_box_quota(ids::AGENT_CLAUDE, ids::BOX, quota.clone(), quota_at)
            .await
            .expect("the latch lands on the probed row"),
        "a first latch writes"
    );

    let after = store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|row| row.agent.id == ids::AGENT_CLAUDE)
        .expect("claude is registered")
        .on_box
        .expect("this box has an agent_box row");
    assert_eq!(after.quota.as_ref(), Some(&quota), "the document is stored");
    assert_eq!(after.quota_at, Some(quota_at), "and its timestamp with it");
    assert_eq!(
        after.probe.as_ref(),
        Some(&snapshot),
        "the §4.6 snapshot is byte-identical across the latch (D67)"
    );
    assert_eq!(
        after.version.as_deref(),
        Some("1.2.3"),
        "the setter is two columns wide: `version` is not one of them"
    );
    assert_eq!(after.path.as_deref(), Some("claude"), "nor is `path`");
    assert!(after.enabled, "nor is `enabled`");
    assert_eq!(
        after.probed_at,
        Some(probed_at),
        "nor is `probed_at`: a latch is not a probe"
    );
    assert!(
        after.updated_at > before.updated_at,
        "`updated_at` moves, as Postgres's `BEFORE UPDATE` trigger moves it"
    );

    let missing = store
        .set_agent_box_quota(AgentId::new(), ids::BOX, quota, quota_at)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "agent_box",
                ..
            })
        ),
        "a row that has never been probed has no columns to latch into, got {missing:?}"
    );
}

/// MOD-23 (plan D242): this box's summary of one agent, read back through the inherent
/// registry read the Settings tab uses.
async fn this_box_summary(store: &MemStore, agent_id: AgentId) -> crate::model::AgentSummary {
    store
        .agents()
        .await
        .expect("agents must not fail")
        .into_iter()
        .find(|row| row.agent.id == agent_id)
        .expect("the agent is registered")
}

/// MOD-23 (plan D242): a probed `agent_box` row for `agent_id` on `ids::BOX`, as the probe
/// writes one: `probe` is its §4.6 snapshot and `enabled` its verdict.
fn probed_box(agent_id: AgentId, probe: Value, enabled: bool) -> AgentBox {
    let probed_at = Utc::now() - TimeDelta::hours(1);
    AgentBox {
        agent_id,
        box_id: ids::BOX,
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

/// MOD-23 plan D242: the human vetoes and the probe cannot overrule. An upsert that says
/// `enabled: true` over a switched-off row writes every other column it owns and leaves
/// `enabled` false, which is Postgres's `enabled = EXCLUDED.enabled AND NOT user_off`.
#[tokio::test]
async fn a_switched_off_row_stays_off_under_an_upsert_that_says_enabled() {
    let store = MemStore::demo();
    let ready = probed_box(
        ids::AGENT_CLAUDE,
        json!({ "status": "ready", "source": "probe" }),
        true,
    );
    store
        .upsert_agent_box(&ready)
        .await
        .expect("the probe row lands");
    store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, false)
        .await
        .expect("the switch lands");

    store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            ..ready
        })
        .await
        .expect("a re-probe lands on a switched-off row");

    let summary = this_box_summary(&store, ids::AGENT_CLAUDE).await;
    let row = summary.on_box.expect("this box has an agent_box row");
    assert!(!row.enabled, "the re-probe cannot switch the row back on");
    assert!(summary.user_off, "the switch is reported");
    assert_eq!(
        row.version.as_deref(),
        Some("1.3.0"),
        "the upsert still wrote the columns it owns: only `enabled` is vetoed"
    );
}

/// MOD-23 plan D242, blueprint D249: switching on clears the veto and re-derives `enabled`
/// from the stored probe, so a row the probe found unusable stays unusable and a probe
/// document without a `status` reads as not ready rather than as an error.
#[tokio::test]
async fn switching_on_restores_the_probe_verdict() {
    let store = MemStore::demo();
    for (agent_id, probe, enabled) in [
        (
            ids::AGENT_CLAUDE,
            json!({ "status": "ready", "source": "probe" }),
            true,
        ),
        (
            ids::AGENT_AGY,
            json!({ "status": "unauthenticated", "source": "probe" }),
            false,
        ),
        (ids::AGENT_CLAUDE_CLI, json!({ "source": "probe" }), false),
    ] {
        store
            .upsert_agent_box(&probed_box(agent_id, probe, enabled))
            .await
            .expect("the probe row lands");
        store
            .set_agent_box_enabled(agent_id, ids::BOX, false)
            .await
            .expect("switched off");
        store
            .set_agent_box_enabled(agent_id, ids::BOX, true)
            .await
            .expect("switched back on");
    }

    let ready = this_box_summary(&store, ids::AGENT_CLAUDE).await;
    assert!(
        ready.on_box.as_ref().expect("a row").enabled,
        "a `ready` row switched back on is enabled"
    );
    assert!(!ready.user_off, "and the veto is gone");

    let unauthenticated = this_box_summary(&store, ids::AGENT_AGY).await;
    assert!(
        !unauthenticated.on_box.as_ref().expect("a row").enabled,
        "an `unauthenticated` row switched back on is still unavailable"
    );
    assert!(
        !unauthenticated.user_off,
        "but it is the probe that says so now, not the switch"
    );

    let status_less = this_box_summary(&store, ids::AGENT_CLAUDE_CLI).await;
    assert!(
        !status_less.on_box.as_ref().expect("a row").enabled,
        "a probe document without `status` is not ready (D249's COALESCE)"
    );
    assert!(!status_less.user_off, "and the switch-on landed");
}

/// MOD-23 plan D242: the switch is two columns wide, `user_off` and `enabled`. The probe's
/// columns and the quota latch's pair are byte-identical across an off and an on, and
/// `updated_at` moves as Postgres's `BEFORE UPDATE` trigger moves it.
#[tokio::test]
async fn the_switch_leaves_probe_version_path_probed_at_and_quota_alone() {
    let store = MemStore::demo();
    store
        .upsert_agent_box(&probed_box(
            ids::AGENT_CLAUDE,
            json!({ "status": "ready", "source": "probe", "tools": { "claude": "1.2.3" } }),
            true,
        ))
        .await
        .expect("the probe row lands");
    store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            ids::BOX,
            json!({ "source": "acp_meta_rate_limit", "spend": { "session_micros": 351 } }),
            Utc::now(),
        )
        .await
        .expect("the latch lands");
    let before = this_box_summary(&store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");

    store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, false)
        .await
        .expect("switched off");
    store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, true)
        .await
        .expect("switched on");

    let after = this_box_summary(&store, ids::AGENT_CLAUDE)
        .await
        .on_box
        .expect("a row");
    assert_eq!(
        AgentBox {
            updated_at: before.updated_at,
            ..after.clone()
        },
        before,
        "`probe`, `version`, `path`, `probed_at`, `quota` and `quota_at` are untouched, and \
             a `ready` row switched off and on is enabled again"
    );
    assert!(
        after.updated_at > before.updated_at,
        "`updated_at` moves, as Postgres's `BEFORE UPDATE` trigger moves it"
    );
}

/// MOD-23 plan D242: `user_off` is this box's. A switch on another box's row of the same
/// registry is not reported here, just as its `agent_box` row is not joined in.
#[tokio::test]
async fn agents_reports_user_off_for_this_box_only() {
    let store = MemStore::demo();
    let other = BoxId::new();
    let mut elsewhere = store
        .box_row(ids::BOX)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture box");
    elsewhere.id = other;
    elsewhere.hostname = "elsewhere".to_owned();
    store.write(|state| {
        state.boxes.insert(other, elsewhere);
    });

    store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, false)
        .await
        .expect("switched off here");
    store
        .set_agent_box_enabled(ids::AGENT_AGY, other, false)
        .await
        .expect("switched off elsewhere");

    assert!(
        this_box_summary(&store, ids::AGENT_CLAUDE).await.user_off,
        "this box's switch is reported"
    );
    let agy = this_box_summary(&store, ids::AGENT_AGY).await;
    assert!(!agy.user_off, "another box's switch is not this box's");
    assert!(agy.on_box.is_none(), "nor is its row");

    store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, true)
        .await
        .expect("switched back on here");
    assert!(
        !this_box_summary(&store, ids::AGENT_CLAUDE).await.user_off,
        "switching back on clears it"
    );
}

/// MOD-23 plan D242, blueprint F-2: the switch on an agent this box has never probed inserts
/// a bare row, so the setting survives until the first probe. Every probe column is empty,
/// which is how a reader tells it from a probed row.
#[tokio::test]
async fn a_switch_on_an_unprobed_agent_inserts_a_bare_row() {
    let store = MemStore::demo();
    assert!(
        this_box_summary(&store, ids::AGENT_AGY)
            .await
            .on_box
            .is_none(),
        "the demo holds no agent_box row"
    );

    store
        .set_agent_box_enabled(ids::AGENT_AGY, ids::BOX, false)
        .await
        .expect("an absent pair is written, not refused");

    let summary = this_box_summary(&store, ids::AGENT_AGY).await;
    assert!(summary.user_off, "the switch is reported");
    let row = summary.on_box.expect("the switch inserted a row");
    assert_eq!(
        AgentBox {
            agent_id: ids::AGENT_AGY,
            box_id: ids::BOX,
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
}

/// MOD-40 plan D4: a latch older than the stored `quota_at` is `Ok(false)` and writes
/// nothing — not the document, not the instant, and not `updated_at` either, which Postgres's
/// `BEFORE UPDATE` trigger would not move for a guarded `UPDATE` that matched no row. The
/// conformance case `an_older_quota_is_a_no_op` pins the order through the seam; this reads
/// the stored pair back.
#[tokio::test]
async fn an_older_quota_leaves_the_stored_pair_alone() {
    let store = MemStore::demo();
    let probed_at = Utc::now() - TimeDelta::hours(3);
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("claude".to_owned()),
            probed_at: Some(probed_at),
            quota: None,
            quota_at: None,
            updated_at: probed_at,
            probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the probe row lands");
    let t2 = Utc::now();
    let t1 = t2 - TimeDelta::minutes(1);
    assert!(
        store
            .set_agent_box_quota(
                ids::AGENT_CLAUDE,
                ids::BOX,
                serde_json::json!({ "v": 2 }),
                t2
            )
            .await
            .expect("the newer latch finds its row"),
        "the first latch writes"
    );
    let stored = || {
        store
            .read(|state| {
                state
                    .agent_boxes
                    .get(&(ids::AGENT_CLAUDE, ids::BOX))
                    .cloned()
            })
            .expect("the row is stored")
    };
    let before = stored();

    assert!(
        !store
            .set_agent_box_quota(
                ids::AGENT_CLAUDE,
                ids::BOX,
                serde_json::json!({ "v": 1 }),
                t1
            )
            .await
            .expect("the older latch finds its row"),
        "an older latch is refused"
    );
    assert_eq!(
        stored(),
        before,
        "a refused latch writes nothing, not even the trigger's stamp"
    );
}

/// MOD-7 D32: `MemStore` refuses a spec digest that is not 64 lowercase hex, as Postgres's
/// `CHECK` on `box.probe_spec_digest` does, and writes nothing. The Postgres half is T1's
/// `CHECK` test in `htui-store`.
#[tokio::test]
async fn a_probe_digest_that_is_not_hex_is_a_constraint() {
    let store = MemStore::demo();
    let before = store.boxes().await.expect("boxes must not fail");
    let good = crate::prompt::digest::sha256_hex("spec");
    for digest in [
        String::new(),
        "abc".to_owned(),
        good.to_uppercase(),
        format!("{good}0"),
        format!("{}g", &good[..63]),
    ] {
        let probe = BoxProbe {
            box_id: ids::BOX,
            os_version: "11".to_owned(),
            cpu: "cpu".to_owned(),
            ram_mb: Some(1024),
            gpu_present: false,
            gpu_vendor: None,
            tools: vec![ProbedTool {
                name: "git".to_owned(),
                version: "2.0".to_owned(),
                path: "/usr/bin/git".to_owned(),
            }],
            probed_tags: vec!["x".to_owned()],
            htui_version: "0.0.0".to_owned(),
            spec_digest: digest.clone(),
            probed_at: Utc::now(),
        };
        let refused = store.record_box_probe(&probe).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "digest {digest:?} must be a Constraint, got {refused:?}"
        );
        assert_eq!(
            store.boxes().await.expect("boxes must not fail"),
            before,
            "a refused probe writes nothing"
        );
    }
}
