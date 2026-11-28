//! MOD-136 M4 T7: the run runtime hosts a relayed turn.
//!
//! The `coordinator_turns` harness (a `MemStore` demo with a second box, the fake driver factory and
//! tool host, a tempdir root) plus a workspace coordinator's turn minted on the platform scope row
//! under a lease as the origin. The relayer is `runtime.turn_relayer(..)`; a relay opens the target
//! project's coordinator turn marked as relayed, answers as soon as it is minted and drives it on a
//! tracked task (S5).

use std::time::Duration;

use chrono::{TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::PermissionRequestId;
use htui_agent::event::{
    DoneEvent, DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent,
    StopReason,
};
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    CoordinatorOwner, CoordinatorRunSpec, EventKind, RunId, RunKind, RunStatus, TurnLease,
    TurnStart,
};
use htui_core::prompt::coordinator::{
    CoordinatorAsk, RELAYED_LEAD, RELAYED_NO_CONSENT, SeedPart, render,
};
use htui_core::prompt::settings::SettingKey;
use htui_core::reads::coordinator::seed::seed_facts;
use htui_core::store::traits::{relay_needs_a_workspace_turn, relay_target_not_below};
use htui_core::store::{CasOutcome, ReadStore as _, SettingRung, WriteStore as _};
use htui_orch::tools::{RelayFrom, relay_has_no_agent, relay_target_busy};
use htui_worker::{Role, STARTER_SERVER_MOVED};
use serde_json::json;
use uuid::Uuid;

use super::coordinator_turns::{Harness, PATIENCE, proposing, recorded};

/// The platform workspace's coordinator.
fn platform() -> CoordinatorOwner {
    CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row: ids::PROJECT_SCOPE_PLATFORM,
    }
}

/// A live turn of `owner`, started under a lease of ten minutes.
async fn live(harness: &Harness, owner: CoordinatorOwner) -> RunId {
    let spec = CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    let lease = TurnLease {
        owner: Uuid::now_v7(),
        box_id: ids::BOX,
        ttl: TimeDelta::minutes(10),
    };
    assert_eq!(
        harness
            .store
            .start_coordinator_turn(&spec, lease, None)
            .await
            .expect("the origin starts"),
        TurnStart::Started
    );
    spec.run_id
}

/// Who relays: the platform coordinator's live turn.
async fn origin(harness: &Harness) -> RelayFrom {
    RelayFrom {
        run: live(harness, platform()).await,
        owner: platform(),
        user: ids::USER,
    }
}

/// How many relayed turns the platform coordinator has.
async fn relayed(harness: &Harness) -> usize {
    harness
        .store
        .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 20)
        .await
        .expect("the read answers")
        .len()
}

#[tokio::test]
async fn a_relay_opens_a_marked_turn_in_the_target_project() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    let opened = relayer
        .relay(from, ids::PROJECT_HTUI, "ship the fix".to_owned())
        .await
        .expect("the relay opens a turn");
    assert!(
        runtime.settle(PATIENCE).await.is_empty(),
        "no task is stuck"
    );

    let row = harness
        .store
        .run(opened.run)
        .await
        .expect("the read answers")
        .expect("the opened run");
    assert_eq!(row.kind, RunKind::Coordinator);
    assert_eq!(row.project_id, ids::PROJECT_HTUI);
    assert_eq!(row.status, RunStatus::Done);
    assert!(
        row.lease_expires_at
            .is_some_and(|until| until <= Utc::now()),
        "the lease is released: {row:?}"
    );
    let turns = harness
        .store
        .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 5)
        .await
        .expect("the read answers");
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].run, opened.run);
    assert_eq!(turns[0].step, opened.step);
    assert_eq!(turns[0].origin, from.run);
    assert_eq!(turns[0].project, ids::PROJECT_HTUI);
    assert_eq!(turns[0].status, RunStatus::Done);

    let turn = harness.last().await.expect("the turn ended");
    assert_eq!(turn.run, opened.run);
    let rows = recorded(&harness.store, &turn).await;
    let prompt = rows
        .iter()
        .find(|(kind, _)| *kind == EventKind::Prompt)
        .map(|(_, text)| text.as_str())
        .expect("the opening is recorded");
    assert!(prompt.contains(RELAYED_LEAD), "{prompt}");
    assert!(prompt.contains("ship the fix"), "{prompt}");
    assert!(prompt.contains(RELAYED_NO_CONSENT), "{prompt}");
    assert!(
        rows.iter()
            .any(|(kind, text)| *kind == EventKind::ToolCall && text.contains("follow_up_propose")),
        "the turn proposed through the tool host: {rows:?}"
    );
}

#[tokio::test]
async fn a_relay_to_a_project_in_a_turn_is_refused_in_words() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    let (_, _) = harness.live_turn(TimeDelta::minutes(10)).await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    let refused = relayer
        .relay(from, ids::PROJECT_HTUI, "ship the fix".to_owned())
        .await
        .expect_err("the project's coordinator is in a turn");

    assert_eq!(refused, relay_target_busy("htui"));
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0, "nothing was written");
    assert!(harness.tools.opened().is_empty(), "nothing was hosted");
}

#[tokio::test]
async fn a_relay_to_a_project_without_a_coordinator_agent_is_refused_in_words() {
    let sentence = relay_has_no_agent("htui");

    // No setting.
    let harness = Harness::new().await;
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(sentence.clone()),
        "no setting"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0);

    // A malformed one: no model.
    let harness = Harness::new().await;
    harness.store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({"coordinator": {"agent_id": ids::AGENT_CLAUDE.as_uuid().to_string()}}),
    );
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(sentence.clone()),
        "a setting with no model"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0);

    // An agent the registry lacks.
    let harness = Harness::new().await;
    harness
        .coordinator(json!({"agent_id": Uuid::now_v7().to_string(), "model": "sonnet"}))
        .await;
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(sentence.clone()),
        "an unknown agent"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0);

    // A disabled agent.
    let harness = Harness::new().await;
    harness.coordinated().await;
    let mut row = harness
        .store
        .agents()
        .await
        .expect("the agents read")
        .into_iter()
        .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
        .expect("the demo has claude")
        .agent;
    row.enabled = false;
    edit_agent(&harness.store, &row)
        .await
        .expect("the row is disabled");
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(sentence.clone()),
        "a disabled agent"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0);

    // An agent switched off on this box.
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness
        .store
        .set_agent_box_enabled(ids::AGENT_CLAUDE, ids::BOX, false)
        .await
        .expect("the agent is switched off here");
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(sentence),
        "an agent switched off here"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0);
    assert!(harness.tools.opened().is_empty());
}

#[tokio::test]
async fn the_stores_relay_refusals_pass_through() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    let vulkan_row = harness
        .store
        .project(ids::PROJECT_VULKAN)
        .await
        .expect("the read answers")
        .expect("the demo project");
    let set = harness
        .store
        .set_setting(
            SettingRung::Project(ids::PROJECT_VULKAN),
            SettingKey::Coordinator,
            json!({"agent_id": ids::AGENT_CLAUDE.as_uuid().to_string(), "model": "sonnet"}),
            Some(vulkan_row.updated_at),
        )
        .await
        .expect("the setting is written");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());

    // An origin that is a project's turn.
    let project_turn = RelayFrom {
        run: live(&harness, CoordinatorOwner::Project(ids::PROJECT_AGY)).await,
        owner: platform(),
        user: ids::USER,
    };
    // A driver is built before the store refuses, and each one takes the scripted turn loaded.
    harness.adapter.load(proposing());
    assert_eq!(
        relayer
            .relay(project_turn, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(relay_needs_a_workspace_turn()),
        "a project's turn"
    );

    // A target outside the workspace.
    let from = origin(&harness).await;
    let vulkan = harness
        .store
        .project(ids::PROJECT_VULKAN)
        .await
        .expect("the read answers")
        .expect("the demo project")
        .slug;
    harness.adapter.load(proposing());
    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_VULKAN, "hi".to_owned())
            .await,
        Err(relay_target_not_below(&vulkan, "@platform")),
        "another workspace's project"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0, "nothing was written");
    assert!(harness.tools.opened().is_empty(), "nothing was hosted");

    // The origin a relayed turn: it is a project's turn, so not a workspace's.
    harness.adapter.load(proposing());
    let opened = relayer
        .relay(from, ids::PROJECT_HTUI, "first".to_owned())
        .await
        .expect("the first relay opens");
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let again = RelayFrom {
        run: opened.run,
        owner: platform(),
        user: ids::USER,
    };
    harness.adapter.load(proposing());
    assert_eq!(
        relayer
            .relay(again, ids::PROJECT_HTUI, "again".to_owned())
            .await,
        Err(relay_needs_a_workspace_turn()),
        "a relayed turn is not a workspace's"
    );
    assert_eq!(relayed(&harness).await, 1, "only the first was written");
}

#[tokio::test]
async fn a_relayed_turn_cannot_relay_again() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    let opened = relayer
        .relay(from, ids::PROJECT_HTUI, "ship the fix".to_owned())
        .await
        .expect("the relay opens a turn");
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let opened_scopes = harness.tools.opened();
    assert_eq!(opened_scopes.len(), 1, "{opened_scopes:?}");
    assert_eq!(
        opened_scopes[0].coordinator,
        Some(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
        "the relayed turn's owner is the project: it holds no relay"
    );
    assert!(
        harness
            .store
            .relayed_turns(ids::PROJECT_HTUI, 20)
            .await
            .expect("the read answers")
            .is_empty(),
        "nothing was relayed from the project's turn"
    );
    assert_eq!(opened.run, harness.last().await.expect("a turn").run);
}

#[tokio::test]
async fn a_relay_after_a_database_swap_is_refused_and_opens_nothing() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    runtime.forget_server();

    assert_eq!(
        relayer
            .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
            .await,
        Err(STARTER_SERVER_MOVED.to_owned())
    );
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(relayed(&harness).await, 0, "nothing was written");
    assert!(harness.tools.opened().is_empty());
}

#[tokio::test]
async fn a_relayed_turn_is_cancelled_with_the_runtime() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(Script::one_turn(vec![
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![PermissionOption {
                id: "allow-once".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        }),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]));
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    let opened = relayer
        .relay(from, ids::PROJECT_HTUI, "hold on".to_owned())
        .await
        .expect("the relay opens a turn");
    // The session is up once its tool lease is open.
    for _ in 0..1000 {
        if !harness.tools.opened().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(harness.tools.opened().len(), 1, "the turn started");
    let live = harness
        .store
        .run(opened.run)
        .await
        .expect("the read answers")
        .expect("the run");
    assert_eq!(live.status, RunStatus::Running);

    runtime.shutdown(Duration::from_secs(5)).await;

    let closed = harness
        .store
        .run(opened.run)
        .await
        .expect("the read answers")
        .expect("the run");
    assert_eq!(closed.status, RunStatus::Cancelled);
}

#[tokio::test]
async fn a_tui_role_runtime_hosts_a_relay_on_demand() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Tui);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;

    let opened = relayer
        .relay(from, ids::PROJECT_HTUI, "ship the fix".to_owned())
        .await
        .expect("a role that does not execute still hosts a relay");
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let row = harness
        .store
        .run(opened.run)
        .await
        .expect("the read answers")
        .expect("the run");
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(harness.tools.opened().len(), 1);
}

#[tokio::test]
async fn the_reply_reaches_the_workspaces_next_seed() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    let relayer = runtime.turn_relayer(harness.backend());
    let from = origin(&harness).await;
    relayer
        .relay(from, ids::PROJECT_HTUI, "ship the fix".to_owned())
        .await
        .expect("the relay opens a turn");
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let reach = htui_core::store::WorkerStore::read_reach(
        &harness.store,
        ids::PROJECT_SCOPE_PLATFORM,
        Some(ids::WORKSPACE_PLATFORM),
    )
    .await
    .expect("the owner's project exists");
    let facts = seed_facts(&harness.store, &reach, platform(), &[])
        .await
        .expect("the facts");

    assert_eq!(facts.relays.len(), 1, "{:?}", facts.relays);
    assert_eq!(facts.relays[0].project, "htui");
    assert_eq!(facts.relays[0].status, RunStatus::Done);
    assert_eq!(facts.relays[0].ask, "ship the fix");
    assert_eq!(facts.relays[0].reply.as_deref(), Some("proposed"));
    for part in [SeedPart::Full, SeedPart::Delta] {
        let seed = render(&facts, &CoordinatorAsk::Message("next".to_owned()), part);
        assert!(
            seed.contains("- htui (done): asked: ship the fix | replied: proposed"),
            "{seed}"
        );
        assert!(
            !seed.contains("tidy the follow-up"),
            "no draft title reaches the seed: {seed}"
        );
    }
}
