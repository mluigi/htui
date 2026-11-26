//! `enqueue` and the claim: the frozen servers and workspace level, and the tag refusals.

use super::*;

/// MOD-4 plan D186: `StartRun` is `enqueue` then `claim`, and nothing walks in between — the
/// window the worker takes the run's lock in.
#[tokio::test]
async fn enqueue_then_claim_is_start_run() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the graph resolves");
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Queued);
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "the item reads its queued run"
    );
    assert!(harness.orch.steps(run).await.is_empty(), "nothing walked");

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("`create_run`'s compare-and-set admits one run per item");
    assert!(matches!(refused, EngineError::Store(_)), "{refused}");

    let CommandOutcome::Started { run: claimed, rest } =
        engine.claim(run).await.expect("the box has a slot")
    else {
        panic!("`claim` answers `Started`");
    };
    assert_eq!(claimed, run);
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "`StartRun`'s own first rest"
    );
}

/// MOD-127 M2 D6: attaches a stdio server called `docs` at `key`'s level, `always`, and
/// hands it back.
async fn attach_docs(
    harness: &Harness,
    key: impl FnOnce(htui_core::model::McpServerId) -> htui_core::model::BindingKey,
) -> htui_core::model::McpServer {
    use htui_core::model::{
        Activation, Attachment, BindingChange, McpServerId, McpTransport, NewMcpServer,
    };
    let store = &harness.orch.store;
    let server = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "docs".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the server is legal");
    store
        .set_skill_binding(
            key(server.id),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 0,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");
    server
}

/// MOD-127 M2 D6: `StartRun`'s workspace reaches the freeze, so a workspace attachment is in
/// the snapshot of a run started from that workspace and in none started from nowhere.
#[tokio::test]
async fn enqueue_freezes_the_workspace_level_of_the_runs_own_workspace() {
    use htui_core::model::{BindingKey, BindingLevel};

    for (workspace, frozen) in [(Some(ids::WORKSPACE_PLATFORM), true), (None, false)] {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        attach_docs(&harness, |server| {
            BindingKey::workspace(server, ids::WORKSPACE_PLATFORM)
        })
        .await;
        harness_engine!(harness.orch, engine);

        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, workspace)
            .await
            .expect("the graph resolves");

        let snapshot = snapshot_of(&harness, run).await;
        assert_eq!(
            snapshot.toolbox.is_some(),
            frozen,
            "workspace {workspace:?}"
        );
        if frozen {
            assert!(
                snapshot.phases.iter().all(|phase| {
                    phase.mcp.iter().map(|pick| pick.level).collect::<Vec<_>>()
                        == [BindingLevel::Workspace]
                }),
                "{snapshot:?}"
            );
        }
    }
}

/// MOD-127 M2 D6: a server edited or deleted after `StartRun` never reaches the run, and a
/// resume (a v2 run reads its own snapshot; a v1 run resolves the live phases) writes no
/// toolbox into it.
#[tokio::test]
async fn resuming_a_run_keeps_its_frozen_servers_through_a_later_edit() {
    use htui_core::model::{BindingKey, McpServerPatch};

    let harness = Harness::new().await;
    let server = attach_docs(&harness, |server| {
        BindingKey::project(server, ids::PROJECT_HTUI)
    })
    .await;
    let (run, _) = started(&harness).await;
    let frozen = harness.orch.run(run).await.graph_snapshot;
    let toolbox = snapshot_of(&harness, run).await.toolbox;
    assert_eq!(
        toolbox.as_ref().map(|toolbox| toolbox.servers.len()),
        Some(1),
        "the started run froze the server"
    );

    let outcome = harness
        .orch
        .store
        .update_mcp_server(
            server.id,
            server.updated_at,
            McpServerPatch {
                command: Some("mcp-edited".to_owned()),
                ..McpServerPatch::default()
            },
        )
        .await
        .expect("the edit is legal");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the edit lands: {outcome:?}"
    );
    let resumed = harness.resume(run).await.expect("the run resumes");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    harness
        .orch
        .store
        .delete_mcp_server(server.id)
        .await
        .expect("the server is there");
    let resumed = harness.resume(run).await.expect("the run resumes");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");

    assert_eq!(
        harness.orch.run(run).await.graph_snapshot,
        frozen,
        "neither the edit, the delete nor the resumes touched the frozen set"
    );
    assert_eq!(snapshot_of(&harness, run).await.toolbox, toolbox);
}

/// `R-ORCH-10` at queue time (MOD-7 milestone 3, D79): the tag check runs **before**
/// resolution, so an item that lacks tags and whose phase has no candidate is refused for the
/// tags. No run row is written; the item is `blocked` with exactly the tag note.
#[tokio::test]
async fn enqueue_refuses_missing_tags_before_resolving() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness.orch.without_candidates("prd");
    require_tags(&harness, ids::HTUI_FEAT_3, &["vulkan", "rust"]).await;
    let runs_before = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("the demo box has not got `vulkan`");
    assert!(
        matches!(
            &refused,
            EngineError::MissingTags { item, run: None, missing }
                if *item == ids::HTUI_FEAT_3 && missing == &["vulkan"]
        ),
        "the tags, not rung 4: {refused:?}"
    );
    assert_eq!(
        harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "a queue-time refusal writes no run row (ANA-2 §4.10)"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added: Vec<&str> = notes[notes_before..]
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(added, vec!["missing tags: vulkan"]);
    assert!(
        !notes
            .iter()
            .any(|note| note.body.contains("no_candidate_agent: phase `prd`")),
        "resolution never ran"
    );
}

/// `R-ORCH-10` at queue time on an item whose latest run `failed` (MOD-7 milestone 3, D82;
/// MOD-144 PD13): the item is stored `open`, so blocking writes `open -> blocked` and the item
/// is blocked, with the note written (rung 4's rule; invariant 7). No run row; the error is the
/// tags.
#[tokio::test]
async fn enqueue_refuses_missing_tags_on_a_failed_item_and_blocks_it() {
    let harness = Harness::new().await;
    // `FEAT-3` is seeded `open` under a `queued` `RUN_2`; failing `RUN_2` makes it read
    // `failed` (MOD-144: `finish_run` writes no item).
    harness
        .orch
        .store
        .finish_run(
            ids::RUN_2,
            RunStatus::Failed,
            Some("a test's failure"),
            harness.orch.clock.now(),
        )
        .await
        .expect("the seeded run is queued and can be failed");
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Failed,
        "the precondition: the item is `failed`"
    );
    require_tags(&harness, ids::HTUI_FEAT_3, &["vulkan"]).await;
    let runs_before = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect_err("the demo box has not got `vulkan`");
    assert!(
        matches!(
            &refused,
            EngineError::MissingTags { item, run: None, missing }
                if *item == ids::HTUI_FEAT_3 && missing == &["vulkan"]
        ),
        "the tags: {refused:?}"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "MOD-144: blocking writes `open -> blocked`, and a failed item is stored `open`"
    );
    assert_eq!(
        harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "a queue-time refusal writes no run row (ANA-2 §4.10)"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added: Vec<&str> = notes[notes_before..]
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(
        added,
        vec!["missing tags: vulkan"],
        "the refusal is readable"
    );
}

/// MOD-144 R1 (M1): rung 4's and the tag check's refusals write through `block_if_idle`, so a
/// live run that holds the item by the time of the write (another box's `create_run` landing
/// after `startable`'s lock-free read) leaves it `open` with no note, and the refusal is
/// still answered. `FEAT-3`'s seeded `queued` `RUN_2` stands in for that run: `enqueue`'s own
/// `startable` read would refuse first, so the two refusals are called directly. A plain
/// `transition(open -> blocked)` would block it.
#[tokio::test]
async fn a_startrun_refusal_writes_nothing_over_a_live_run() {
    let harness = Harness::new().await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "control: a live run holds FEAT-3"
    );
    let notes_before = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    harness_engine!(harness.orch, engine);

    let rung_four = engine
        .refuse_rung_four(&item, "implement".to_owned(), false)
        .await
        .expect("the refusal is answered");
    assert!(
        matches!(&rung_four,
            crate::graph::ResolveError::NoCandidate { phase } if phase == "implement"),
        "{rung_four:?}"
    );
    let tags = engine
        .refuse_missing_tags(&item, vec!["vulkan".to_owned()], false)
        .await
        .expect("the refusal is answered");
    assert!(
        matches!(&tags, EngineError::MissingTags { run: None, .. }),
        "{tags:?}"
    );

    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "an item a live run holds is never blocked"
    );
    assert_eq!(
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes_before,
        "and gets no note (D98)"
    );
}

/// MOD-130 M2 D2, D7: with no level set, `enqueue` records the seeded local target, from
/// `default`, and the run's `target_box_id` is this box.
#[tokio::test]
async fn enqueue_snapshots_the_local_default() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness_engine!(harness.orch, engine);

    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("FEAT-3 resolves");
    assert_eq!(
        recorded_target(&harness, run).await,
        (
            Some(htui_core::seed::LOCAL_TARGET_ID),
            Some(htui_core::model::TargetSource::Default),
            harness.orch.box_id(),
        )
    );
}
