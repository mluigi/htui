//! Chat runs: the rows one mints and how finishing closes them.

use super::*;

/// The chat pair of plan D4: both rows minted `running`, and `finish_chat_run` closing both.
#[tokio::test]
async fn a_chat_run_mints_both_rows_running_and_finish_closes_them() {
    let store = MemStore::demo();
    let before = store
        .active_runs(&Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        })
        .await
        .expect("active_runs must not fail");

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect("the mint lands");

    let (run, step) = store.read(|state| {
        (
            state.runs.get(&chat.run_id).cloned().expect("the run row"),
            state
                .steps
                .get(&chat.step_id)
                .cloned()
                .expect("the step row"),
        )
    });
    assert_eq!(run.kind, RunKind::Chat, "run.kind");
    assert_eq!(run.mode, RunMode::Manual, "run.mode");
    assert_eq!(run.item_id, None, "run.item_id is NULL for a chat");
    assert_eq!(run.status, RunStatus::Running, "run.status");
    assert_eq!(run.finished_at, None, "run.finished_at");
    assert_eq!(run.executing_box_id, Some(ids::BOX), "run.executing_box_id");
    assert_eq!(step.position, 0, "run_step.position");
    assert_eq!(step.attempt, 1, "run_step.attempt");
    assert_eq!(step.fanout_index, 0, "run_step.fanout_index");
    assert_eq!(step.phase_name, "chat", "run_step.phase_name");
    assert_eq!(step.status, StepStatus::Running, "run_step.status");
    assert_eq!(step.agent_id, Some(ids::AGENT_CLAUDE), "run_step.agent_id");

    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    assert_eq!(
        store.active_runs(&scope).await.expect("active_runs"),
        before + 1,
        "a running chat is an active run"
    );

    let at = Utc::now();
    store
        .finish_chat_run(chat.run_id, chat.step_id, RunStatus::Done, at)
        .await
        .expect("the close lands");
    assert_eq!(
        store.active_runs(&scope).await.expect("active_runs"),
        before,
        "closing it brings the count back (plan D4, assumption A1)"
    );
    let (run, step) = store.read(|state| {
        (
            state.runs.get(&chat.run_id).cloned().expect("the run row"),
            state
                .steps
                .get(&chat.step_id)
                .cloned()
                .expect("the step row"),
        )
    });
    assert_eq!(run.finished_at, Some(at), "run.finished_at");
    assert_eq!(
        step.status,
        StepStatus::Done,
        "run_step.status by the same name"
    );
    assert_eq!(step.finished_at, Some(at), "run_step.finished_at");
}

/// MOD-55 plan P5: a help turn minted through `for_edit_help` lands as the same chat pair, its
/// step named `edit_help` rather than `chat`.
#[tokio::test]
async fn a_help_chat_run_records_edit_help() {
    let store = MemStore::demo();
    let help = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    )
    .for_edit_help();
    store.start_chat_run(&help).await.expect("the mint lands");

    let (run, step) = store.read(|state| {
        (
            state.runs.get(&help.run_id).cloned().expect("the run row"),
            state
                .steps
                .get(&help.step_id)
                .cloned()
                .expect("the step row"),
        )
    });
    assert_eq!(step.phase_name, "edit_help", "run_step.phase_name");
    assert_eq!(run.kind, RunKind::Chat, "run.kind");
    assert_eq!(run.item_id, None, "run.item_id is NULL for a help turn");
}
