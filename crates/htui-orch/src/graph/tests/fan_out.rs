//! The `fan_out` topic of `tests`.
#![cfg(test)]

use super::*;

/// Plan D53 and ANA-5's table (`:1862`): the judge template is resolved to a concrete version
/// at run creation, beside the judged phase, so an edit to `judge` mid-run does not move a
/// run that already exists. The latest version wins; a project with no `judge` template at all
/// pins nothing and is not refused, because `None` already means "latest at judge time".
#[tokio::test]
async fn the_judge_template_is_pinned_beside_the_judged_phase() {
    let store = store_with(|data| {
        let latest = data
            .templates
            .iter()
            .find(|row| row.project_id == ids::PROJECT_HTUI && row.name == "judge")
            .cloned()
            .expect("the fixture seeds a `judge` template");
        data.templates.push(PromptTemplate {
            id: PromptTemplateId::new(),
            version: latest.version + 1,
            ..latest
        });
        for row in &mut data.phases {
            if row.graph_id == ids::GRAPH_HTUI_FEAT && row.name == "implement" {
                row.fan_out = 2;
                // MOD-138 T4: resolve validates the row (`ck_phase_split_fan_out`).
                row.split = Split::Compete;
            }
        }
    });
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the fanned-out feature graph resolves")
        .snapshot;
    let implement = &snapshot.phases[2];
    assert_eq!(implement.name, "implement");
    assert_eq!(
        implement
            .judge
            .as_ref()
            .expect("the project names a judge")
            .template,
        Some(SnapshotTemplate {
            name: "judge".to_owned(),
            version: 2
        }),
        "the latest `judge` version at run creation is pinned"
    );
    assert_eq!(
        implement.template.name, "implement",
        "the judged phase keeps its own template beside the judge's"
    );

    let store = store_with(|data| data.templates.retain(|row| row.name != "judge"));
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("an absent judge template is not a refusal")
        .snapshot;
    let judge = snapshot.phases[2]
        .judge
        .as_ref()
        .expect("the project names a judge");
    assert_eq!(
        judge.template, None,
        "nothing to pin, so latest at judge time"
    );
}

/// Plan D63, first cap: `app_setting.max_fan_out`, refused before a run row exists.
#[tokio::test]
async fn a_fan_out_above_max_fan_out_is_refused_naming_both_figures() {
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 5);
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect_err("5 is above the built-in 4");
    assert_eq!(
        error,
        ResolveError::FanOutCap {
            phase: "implement".to_owned(),
            fan_out: 5,
            max: 4,
        }
    );
    assert_eq!(
        error.to_string(),
        "phase `implement` fans out 5; max_fan_out is 4 (ANA-2 :868)"
    );

    // The `app_setting` rung moves the cap, and the refusal names the resolved figure.
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 3);
    let app: BTreeMap<String, Value> = [("max_fan_out".to_owned(), json!(2))].into_iter().collect();
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &app)
        .await
        .expect_err("3 is above a planted 2");
    assert_eq!(
        error,
        ResolveError::FanOutCap {
            phase: "implement".to_owned(),
            fan_out: 3,
            max: 2,
        }
    );

    // At the cap is not above it.
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 2);
    resolve_item(&store, ids::HTUI_FEAT_1, &app)
        .await
        .expect("2 is at a cap of 2");
}

/// Plan D63, second cap (OQ-1): `Σ fan_out` plus one per judged phase. On `feature` with
/// `implement` at 3 and a judge that is `1 + 1 + 3 + 1 + 1 = 7`, under the built-in 8 — the
/// maintainer raised the default from ANA-2's 6 so this ordinary judged fan-out runs
/// (`0004_max_agents_per_run_default.sql`). At 4 it is exactly 8, which is allowed; `plan` at 2
/// as well, both judged, is `1 + 2 + 1 + 3 + 1 + 1 = 9`, which is not. The old reading
/// (blueprint F-F) survives as an explicit 6.
#[tokio::test]
async fn planned_agents_above_the_cap_are_refused_at_resolution() {
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 3);
    let snapshot = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect("7 planned agents is under the built-in 8")
        .snapshot;
    assert_eq!(snapshot.settings.max_agents_per_run, 8);

    let app: BTreeMap<String, Value> = [("max_agents_per_run".to_owned(), json!(6))]
        .into_iter()
        .collect();
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &app)
        .await
        .expect_err("7 planned agents is above a planted 6");
    assert_eq!(error, ResolveError::AgentCap { planned: 7, max: 6 });
    assert_eq!(
        error.to_string(),
        "run plans 7 agents; max_agents_per_run is 6 (ANA-2 :870-875)"
    );

    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 4);
    resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect("8 planned agents is at the cap");

    let store = store_with(|data| {
        for row in &mut data.phases {
            if row.graph_id == ids::GRAPH_HTUI_FEAT {
                match row.name.as_str() {
                    "plan" => row.fan_out = 2,
                    "implement" => row.fan_out = 3,
                    _ => {}
                }
                // MOD-138 T4: resolve validates the row (`ck_phase_split_fan_out`).
                row.split = Split::for_fan_out(row.fan_out);
            }
        }
    });
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect_err("9 planned agents is above the built-in 8");
    assert_eq!(error, ResolveError::AgentCap { planned: 9, max: 8 });

    // With no judge a fanned-out phase is judged by a human, which costs no agent.
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 3);
    store.set_project_settings(ids::PROJECT_HTUI, json!({}));
    resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect("1 + 1 + 3 + 1 = 6 with no judge");

    // The `app_setting` rung moves this cap too.
    let app: BTreeMap<String, Value> = [("max_agents_per_run".to_owned(), json!(5))]
        .into_iter()
        .collect();
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &app)
        .await
        .expect_err("6 is above a planted 5");
    assert_eq!(error, ResolveError::AgentCap { planned: 6, max: 5 });
}

/// Criterion 8's shape: `analysis` is `research` then `verdict`, so `research` at 3 with a
/// judge plans `3 + 1 + 1 = 5`, under the built-in 8.
#[tokio::test]
async fn the_analysis_graph_fans_out_three_under_the_default_cap() {
    let store = store_fanned(ids::GRAPH_HTUI_ANA, "research", 3);
    let snapshot = resolve_item(&store, ids::HTUI_ANA_2, &BTreeMap::new())
        .await
        .expect("5 planned agents is under 8")
        .snapshot;
    let names: Vec<&str> = snapshot
        .phases
        .iter()
        .map(|phase| phase.name.as_str())
        .collect();
    assert_eq!(names, ["research", "verdict"]);
    assert_eq!(snapshot.phases[0].fan_out, 3);
    assert!(
        snapshot.phases[0].judge.is_some(),
        "the project names a judge"
    );
    assert_eq!(snapshot.settings.max_fan_out, 4);
    assert_eq!(snapshot.settings.max_agents_per_run, 8);
}

/// Plan D64 (OQ-5): a `review` phase cannot fan out, refused at snapshot time.
#[tokio::test]
async fn a_review_phase_cannot_fan_out() {
    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "review", 2);
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect_err("`review` at fan_out 2 is refused");
    assert_eq!(
        error,
        ResolveError::ReviewFanOut {
            phase: "review".to_owned(),
            fan_out: 2,
        }
    );
    assert_eq!(
        error.to_string(),
        "phase `review` is a review with fan_out 2; a review cannot fan out (plan D64)"
    );

    let store = store_fanned(ids::GRAPH_HTUI_FEAT, "review", 1);
    resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect("`review` at fan_out 1 is the ordinary case");
}
