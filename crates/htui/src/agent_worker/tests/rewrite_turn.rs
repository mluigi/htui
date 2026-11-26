//! The MOD-118 M3 rewrite turn.

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-118 M3 D4: the new-requirement modal's rewrite turn, a help turn on the light model
// -----------------------------------------------------------------------------------------

/// MOD-118 M3: a project-scoped description with one parent and one area.
fn rewrite_prompt(description: &str) -> RewritePrompt {
    use htui_core::prompt::requirement_rewrite::{Choice, RewriteScope};
    RewritePrompt {
        description: description.to_owned(),
        scope: RewriteScope::Project {
            slug: "htui".to_owned(),
        },
        parents: vec![Choice {
            key: "W-PLT-1".to_owned(),
            line: "The platform is stable".to_owned(),
        }],
        areas: vec![Choice {
            key: "DRV".to_owned(),
            line: "Drivers".to_owned(),
        }],
        members: Vec::new(),
    }
}

/// MOD-118 M3: a `RequirementRewrite` on `PROJECT_HTUI`.
fn rewrite(description: &str) -> StoreRequest {
    StoreRequest::RequirementRewrite {
        project_id: ids::PROJECT_HTUI,
        prompt: rewrite_prompt(description),
    }
}

/// MOD-118 M3: the light model's agent and model, written as the Settings row writes them.
fn set_light_model(store: &MemStore, agent_id: AgentId, model: &str) {
    store.set_app_setting(
        "light_model",
        htui_core::prompt::settings::LightModel {
            agent_id,
            model: model.to_owned(),
        }
        .to_value(),
    );
}

/// D4: with no light model set the rewrite is `Failed` with [`NO_LIGHT_MODEL`] under its own
/// name, and nothing is started: no step, no run, no driver.
#[tokio::test]
async fn a_rewrite_without_a_light_model_answers_failed_and_starts_nothing() {
    let (store, backend, mut runtime, _agent_id, slot) =
        fixture_with_spec_spy(help_script(), None).await;
    let before = store.active_runs(&scope()).await.expect("count");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(7, rewrite("reconnect after a drop")),
        )
        .await;

    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, REQUIREMENT_REWRITE);
            assert_eq!(message, NO_LIGHT_MODEL);
        }
        other => panic!("no light model is a refusal: {other:?}"),
    }
    assert!(runtime.steps().is_empty(), "no step: {:?}", runtime.steps());
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "no run was minted"
    );
    assert!(
        slot.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none(),
        "no driver was started"
    );
    drop(tx);
    assert!(rx.recv().await.is_none(), "nothing else is sent");
}

/// D4: the rewrite runs on the light model's agent and model, as a help turn: step
/// `requirement_rewrite` of a `chat` run, the setting's model on the step and the spec, no
/// MCP lease, every tool kind denied, a deny-all policy, and the `prompt` row is the assembly
/// with the rewrite's own section names.
#[tokio::test]
async fn a_rewrite_runs_on_the_light_model_s_agent_and_model() {
    let (store, backend, mut runtime, agent_id, slot) =
        fixture_with_spec_spy(help_script(), None).await;
    set_light_model(&store, agent_id, "light-1");

    let (step_id, replies) =
        run_help(&mut runtime, &backend, rewrite("reconnect after a drop")).await;

    assert!(
        matches!(replies[0].reply, StoreReply::ChatAccepted { .. }),
        "{replies:?}"
    );
    let run_id = run_of(step_id);
    let steps = store.run_steps(run_id).await.expect("the steps read");
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(
        steps[0].phase_name,
        htui_core::model::run::REQUIREMENT_REWRITE_PHASE
    );
    assert_eq!(steps[0].model.as_deref(), Some("light-1"));
    assert_eq!(steps[0].agent_id, Some(agent_id));
    let run = store
        .run(run_id)
        .await
        .expect("the read answers")
        .expect("the rewrite's run");
    assert_eq!(run.kind, htui_core::model::RunKind::Chat);
    assert_eq!(run.project_id, ids::PROJECT_HTUI);

    let spec = slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .expect("the driver was started");
    assert_eq!(spec.model.as_deref(), Some("light-1"));
    assert!(spec.mcp.is_empty(), "no server: {:?}", spec.mcp);
    assert!(spec.prompt.is_none(), "no prompt port");
    assert_eq!(spec.permission, help_policy());
    assert_eq!(spec.tools.deny_kinds, ToolKind::ALL);
    assert!(spec.tools.no_tools);

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the step has a log");
    let prompt = log
        .iter()
        .find(|row| row.kind == EventKind::Prompt)
        .expect("a prompt row");
    let names: Vec<&str> = prompt.payload["sections"]
        .as_array()
        .expect("sections[]")
        .iter()
        .filter_map(|section| section["name"].as_str())
        .collect();
    assert_eq!(names, ["instruction", "description", "context"]);
    assert_eq!(
        prompt.payload["text"].as_str(),
        Some(requirement_rewrite::assemble(&rewrite_prompt("reconnect after a drop")).as_str()),
    );
}

/// D4: no `ChatCancel` is sent, yet the rewrite's task returns after one turn: the run closes
/// `done` and the stream ends with the turn's own stop reason.
#[tokio::test]
async fn a_rewrite_ends_itself_after_one_turn() {
    let (store, backend, mut runtime, agent_id) = fixture(help_script()).await;
    set_light_model(&store, agent_id, "light-1");

    let (step_id, replies) = run_help(&mut runtime, &backend, rewrite("reconnect")).await;

    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            }))
        ),
        "{replies:?}"
    );
    assert!(
        !replies.iter().any(|reply| matches!(
            reply.reply,
            StoreReply::Failed { .. } | StoreReply::Chat(ChatFrame::Failed { .. })
        )),
        "nothing failed: {replies:?}"
    );
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the rewrite's run");
    assert_eq!(run.status, RunStatus::Done);
}

/// D8: a credential in the description refuses the rewrite before anything exists, under the
/// rewrite's name, naming the section and the rule and never the text.
#[tokio::test]
async fn a_rewrite_refused_by_the_scrub_leaves_no_run() {
    let key = format!("ghp_{}", "A1b2".repeat(9));
    let (store, backend, mut runtime, agent_id, slot) =
        fixture_with_spec_spy(help_script(), None).await;
    set_light_model(&store, agent_id, "light-1");
    let before = store.active_runs(&scope()).await.expect("count");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(7, rewrite(&format!("token {key}"))),
        )
        .await;

    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, REQUIREMENT_REWRITE);
            assert_eq!(
                message,
                "not sent: the description matches the github_token rule"
            );
        }
        other => panic!("a key is refused before the start: {other:?}"),
    }
    assert!(runtime.steps().is_empty(), "no step: {:?}", runtime.steps());
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "no run was minted"
    );
    assert!(
        slot.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none(),
        "no driver was started"
    );
    drop(tx);
    assert!(rx.recv().await.is_none(), "nothing else is sent");
}

/// D4: a light model naming a disabled agent is `start`'s own refusal, answered under the
/// rewrite's name; nothing is started.
#[tokio::test]
async fn a_disabled_light_model_agent_is_start_s_refusal_under_the_rewrite_s_name() {
    let (store, backend, mut runtime, _agent_id, slot) =
        fixture_with_spec_spy(help_script(), None).await;
    let disabled = AgentId::new();
    store
        .upsert_agent(
            &Agent {
                name: "scripted-off".to_owned(),
                enabled: false,
                ..fake_row(disabled)
            },
            None,
        )
        .await
        .expect("the disabled row lands");
    set_light_model(&store, disabled, "light-1");
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(&backend, &tx, &envelope(7, rewrite("reconnect")))
        .await;

    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, REQUIREMENT_REWRITE);
            assert!(message.contains("is disabled"), "{message}");
        }
        other => panic!("a disabled agent is refused: {other:?}"),
    }
    assert!(runtime.steps().is_empty());
    assert!(
        slot.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none(),
        "no driver was started"
    );
}
