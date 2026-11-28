//! The `kit_policy` module of `runtime`.
#![cfg(test)]

use std::collections::HashMap;

use chrono::DateTime;
use htui_agent::driver::{PermissionDefault, PermissionPolicy};
use htui_core::model::agent::seed_rows;
use htui_core::model::{AgentId, AgentSummary};
use serde_json::{Value, json};

/// One seeded agent per `settings` document, keyed by its id, in the given order.
fn agents(settings: [Value; 2]) -> (Vec<AgentId>, HashMap<AgentId, AgentSummary>) {
    let now = DateTime::from_timestamp(1_788_393_600, 0).expect("a valid timestamp");
    let summaries: Vec<AgentSummary> = seed_rows(now)
        .into_iter()
        .zip(settings)
        .map(|(mut agent, settings)| {
            agent.settings = settings;
            AgentSummary {
                agent,
                on_box: None,
                user_off: false,
            }
        })
        .collect();
    let ids = summaries.iter().map(|summary| summary.agent.id).collect();
    let map = summaries
        .into_iter()
        .map(|summary| (summary.agent.id, summary))
        .collect();
    (ids, map)
}

#[test]
fn each_agent_gets_its_own_parsed_policy_and_anything_else_asks() {
    let (ids, agents) = agents([
        json!({ "permission": { "default": "allow" } }),
        // Not a policy: the whole row does not parse, and it asks (fail closed).
        json!({ "permission": 42 }),
    ]);
    let policy = super::policy_lookup(&agents);

    assert_eq!(policy(ids[0]).default, PermissionDefault::Allow);
    assert_eq!(policy(ids[1]), PermissionPolicy::default());
    assert_eq!(policy(ids[1]).default, PermissionDefault::Ask);
    assert_eq!(
        policy(AgentId::new()),
        PermissionPolicy::default(),
        "an agent the task did not read asks"
    );
}
