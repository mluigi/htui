//! The waiting-list read: the demo platform, pending drafts and status requests, permission reads and the relay.

use super::*;
use htui_core::model::WaitingSubject;

/// The subject of an item row `key` (`FEAT-1`): its sort parts read off the key.
fn subject(item: ItemId, key: &str) -> WaitingSubject {
    let (prefix, number) = key.rsplit_once('-').expect("a PREFIX-N key");
    WaitingSubject::Item {
        item,
        item_key: key.to_owned(),
        key_prefix: prefix.to_owned(),
        key_number: number.parse().expect("a numbered key"),
    }
}

/// MOD-69 plan D6, blueprint H-5, MOD-144: over the demo's Platform scope three runs are
/// active: `RUN_2` (FEAT-3, queued) and `RUN_4` (FEAT-1, running) own no row, and `RUN_5`
/// (TOOL-1, needs you, parked with no step) owns TOOL-1's resume row. `htui` FEAT-2 (blocked,
/// no run) is the Reopen row. MOD-135 S11: `htui` ANA-1 (`RUN_3`) and `agy` ANA-1 (`RUN_7`),
/// open over a `done` run with no record, are `close-out` rows over their done runs, which
/// are not active. Each row is since its item's or run's last change (MOD-92 D5).
#[tokio::test]
async fn serve_waiting_reads_the_demo_platform() {
    let feat_2 = demo_data()
        .items
        .into_iter()
        .find(|item| item.id == ids::HTUI_FEAT_2)
        .expect("the demo holds FEAT-2");
    let tool_1_run = demo_data()
        .runs
        .into_iter()
        .find(|run| run.id == ids::RUN_5)
        .expect("the demo holds RUN_5");
    let done_at = |id| {
        demo_data()
            .runs
            .into_iter()
            .find(|run| run.id == id)
            .expect("the demo holds the done run")
            .updated_at
    };
    let close_out = |item, project, display_key: &str, run| WaitingRow {
        subject: subject(item, "ANA-1"),
        project,
        display_key: display_key.into(),
        run: Some(run),
        step: None,
        step_label: String::new(),
        reason: WaitingReason::CloseOut,
        text: "finished: close it out".into(),
        since: done_at(run),
    };
    let backend = demo();
    let scope = platform_scope(&backend).await;
    assert_eq!(
        StoreRequest::Waiting {
            scope: scope.clone()
        }
        .name(),
        "waiting"
    );
    let asked = scope.clone();
    let StoreReply::Waiting {
        scope: answered,
        view,
    } = serve(&backend, &StoreRequest::Waiting { scope }).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(
        answered, asked,
        "the reply names the scope it read (review M1)"
    );
    assert_eq!(view.working, 2, "RUN_2 and RUN_4 are active and own no row");
    assert!(view.permissions_known, "a Memory backend has a writer");
    assert!(!view.offline, "a Memory backend is not offline");
    assert_eq!(
        view.rows,
        vec![
            close_out(ids::HTUI_ANA_1, ids::PROJECT_HTUI, "htui:ANA-1", ids::RUN_3),
            WaitingRow {
                subject: subject(ids::HTUI_FEAT_2, "FEAT-2"),
                project: ids::PROJECT_HTUI,
                // MOD-147 D11: Platform's members are seeded alike, so every prefix is shared.
                display_key: "htui:FEAT-2".into(),
                run: None,
                step: None,
                step_label: String::new(),
                reason: WaitingReason::Unblock,
                text: "blocked, no active run: u reopens it".into(),
                since: feat_2.updated_at,
            },
            WaitingRow {
                subject: subject(ids::HTUI_TOOL_1, "TOOL-1"),
                project: ids::PROJECT_HTUI,
                display_key: "htui:TOOL-1".into(),
                run: Some(ids::RUN_5),
                step: None,
                step_label: String::new(),
                reason: WaitingReason::Unblock,
                text: "parked by an interrupted command: u resumes it".into(),
                since: tool_1_run.updated_at,
            },
            close_out(ids::AGY_ANA_1, ids::PROJECT_AGY, "agy:ANA-1", ids::RUN_7),
        ]
    );
}

/// MOD-147 D10: the waiting reads cover the workspace's own items, listed first (the scope
/// row sits at index 0 of the read scope), while the reply still names the asked scope, so the
/// top bar adopts it (`app/update.rs`'s `*scope == self.scope`). D11: `WS` is the scope row's
/// alone, so its key prints bare.
#[tokio::test]
async fn serve_waiting_lists_the_scope_rows_items_first() {
    let store = MemStore::demo();
    let (item, step) = park_a_workspace_gate(&store).await;
    let backend = Backend::memory(store);
    let asked = platform_scope(&backend).await;
    assert!(
        !asked.contains(ids::PROJECT_SCOPE_PLATFORM),
        "the asked scope never holds the scope row"
    );
    let StoreReply::Waiting {
        scope: answered,
        view,
    } = serve(
        &backend,
        &StoreRequest::Waiting {
            scope: asked.clone(),
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(answered, asked, "the reply names the asked scope");
    let first = &view.rows[0];
    assert_eq!(first.item(), Some(item));
    assert_eq!(first.step, Some(step));
    assert_eq!(first.reason, WaitingReason::Gate);
    assert_eq!(first.project, ids::PROJECT_SCOPE_PLATFORM);
    assert_eq!(first.item_key(), "WS-1");
    assert_eq!(first.display_key, "WS-1");
    let keys: Vec<&str> = view
        .rows
        .iter()
        .map(|row| row.display_key.as_str())
        .collect();
    // MOD-135 S11: the demo's `ANA-1`s (htui `RUN_3`, agy `RUN_7`, both `done`) wait for
    // their close-out.
    assert_eq!(
        keys,
        [
            "WS-1",
            "htui:ANA-1",
            "htui:FEAT-2",
            "htui:TOOL-1",
            "agy:ANA-1"
        ]
    );
    assert_eq!(view.working, 2, "the parked WS run owns its row");
}

/// Blueprint §8.10, §10.5, D181: a promotion's engine writes are answered `Orch(Promoted)`, and
/// the runtime's `Attach` event reaches the loop, which binds the Chat tab's runtime to the
/// promoted step — `ChatAccepted` on that step, both at the request's `seq` and origin.
#[tokio::test]
async fn a_promotion_reaches_the_attach_hand_off() {
    use crate::run_worker::tests::{Fixture, start_run, step_at};
    use crate::run_worker::{OrchReply, OrchRequest};
    use htui_agent::conformance::{Script, ScriptEvent};
    use htui_agent::event::{DoneEvent, DriverEvent};

    let fixture = Fixture::new().await;
    // The chat's own transport: the fixture's scripted row is `acp`, and the chat runtime
    // reaches it by row data like the walk does.
    let adapter = htui_agent::fake::FakeAdapter::new();
    adapter.load(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )]));
    let mut factory = htui_agent::registry::DriverFactory::new();
    factory.register("acp", Box::new(adapter));

    let (requests, requests_rx) = mpsc::unbounded_channel();
    let (replies_tx, mut replies) = mpsc::unbounded_channel();
    let _worker = spawn_with_runtimes(
        Started::detached(Backend::memory(fixture.store.clone())),
        requests_rx,
        replies_tx,
        AgentRuntime::new(factory).with_grace(std::time::Duration::ZERO),
        fixture.runtime(),
    );
    let send = |seq, origin, request| {
        requests
            .send(RequestEnvelope {
                seq,
                origin,
                request,
            })
            .expect("the worker is running");
    };
    let mut seen: Vec<ReplyEnvelope> = Vec::new();
    let mut next_at = async |seq: Seq| loop {
        if let Some(at) = seen.iter().position(|envelope| {
            envelope.seq == seq && !matches!(envelope.reply, StoreReply::RunStream(_))
        }) {
            return seen.remove(at);
        }
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(20), replies.recv())
            .await
            .unwrap_or_else(|_| panic!("no reply at seq {seq}"))
            .expect("the worker is running");
        seen.push(envelope);
    };

    send(1, Origin::App, start_run(ids::HTUI_ANA_2));
    let started = next_at(1).await;
    let StoreReply::Orch(OrchReply::Done(outcome)) = started.reply else {
        panic!("a start answers Done: {:?}", started.reply)
    };
    let htui_orch::CommandOutcome::Started { run, .. } = *outcome else {
        panic!("a start answers Started")
    };
    let step = step_at(&fixture, run, 0).await;

    let chat = Origin::Tab(TabId("chat"));
    send(
        2,
        chat.clone(),
        StoreRequest::Orch(OrchRequest::Command(htui_orch::Command::PromoteStep {
            run,
            step: step.id,
            chat_open: false,
        })),
    );

    let first = next_at(2).await;
    assert_eq!(first.origin, chat);
    assert!(
        matches!(first.reply, StoreReply::Orch(OrchReply::Promoted { step: promoted, run: of, .. })
            if promoted == step.id && of == run),
        "{:?}",
        first.reply
    );
    let second = next_at(2).await;
    assert_eq!(second.origin, chat);
    assert!(
        matches!(second.reply, StoreReply::ChatAccepted { step_id, .. } if step_id == step.id),
        "the chat is bound to the promoted step: {:?}",
        second.reply
    );
}

/// MOD-69 plan D4: offline the waiting list reads the mirror and leaves the permissions
/// unknown (they are not mirrored), rather than failing the whole reply.
#[tokio::test]
async fn serve_waiting_offline_leaves_permissions_unknown() {
    // A non-`Memory` backend: nothing here may reach the developer's own OS keyring.
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-waiting-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    match try_serve(&backend, &StoreRequest::Waiting { scope }).await {
        Ok(StoreReply::Waiting {
            scope: answered,
            view,
        }) => {
            assert_eq!(answered.workspace_id, ids::WORKSPACE_PLATFORM);
            assert!(!view.permissions_known, "offline permissions are unknown");
            assert!(
                view.offline,
                "the reply says it was read offline (review L3)"
            );
            assert!(view.rows.is_empty(), "an empty mirror owes nothing");
            assert_eq!(view.working, 0);
        }
        other => panic!("an offline waiting read is a view: {other:?}"),
    }
}

/// MOD-112 M5 D11: with a writer the list reads the scope's pending drafts, one `draft` row
/// each on its proposing item and step, which leaves its run working. Offline there is no
/// draft read at all (the mirror has no `item_draft`, plan D8); review R1 L9 dropped the
/// offline half, which passed over an empty mirror whatever it read.
#[tokio::test]
async fn serve_waiting_lists_a_pending_draft() {
    let store = MemStore::demo();
    // `RUN_4` (`htui` FEAT-1, running, no lease) gains the step that proposes.
    let step = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_4,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: htui_core::model::StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create_step")
        .id;
    let draft = htui_core::store::DraftStore::propose_draft(
        &store,
        htui_core::store::StepFence::Unleased,
        htui_core::model::NewDraft {
            id: DraftId::new(),
            project_id: ids::PROJECT_AGY,
            kind_id: ids::KIND_AGY_FEAT,
            title: "Split the parser".to_owned(),
            body: String::new(),
            step,
        },
    )
    .await
    .expect("the draft lands");
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    let StoreReply::Waiting { view, .. } = serve(&backend, &StoreRequest::Waiting { scope }).await
    else {
        panic!("wrong reply variant")
    };
    let drafted: Vec<&WaitingRow> = view
        .rows
        .iter()
        .filter(|row| matches!(row.reason, WaitingReason::Draft(_)))
        .collect();
    assert_eq!(
        drafted,
        [&WaitingRow {
            subject: subject(ids::HTUI_FEAT_1, "FEAT-1"),
            project: ids::PROJECT_HTUI,
            display_key: "htui:FEAT-1".into(),
            run: Some(ids::RUN_4),
            step: Some(step),
            step_label: "prd 0.1".into(),
            reason: WaitingReason::Draft(DraftRef {
                number: draft.number,
                id: draft.id,
            }),
            text: format!("draft:{} · agy · FEAT · Split the parser", draft.number),
            since: draft.created_at,
        }]
    );
    assert_eq!(view.working, 2, "the proposing run is still working");
}

/// MOD-118 M4 D11: the list also reads the scope's pending requirement drafts, one `draft`
/// row each on its proposing item and step, after the item drafts of that step.
#[tokio::test]
async fn serve_waiting_lists_a_pending_requirement_draft() {
    let store = MemStore::demo();
    let step = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_4,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: htui_core::model::StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create_step")
        .id;
    let item_draft = htui_core::store::DraftStore::propose_draft(
        &store,
        htui_core::store::StepFence::Unleased,
        htui_core::model::NewDraft {
            id: DraftId::new(),
            project_id: ids::PROJECT_AGY,
            kind_id: ids::KIND_AGY_FEAT,
            title: "Split the parser".to_owned(),
            body: String::new(),
            step,
        },
    )
    .await
    .expect("the item draft lands");
    let target = htui_core::store::WorkerStore::requirement(&store, ids::REQ_PLT_1)
        .await
        .expect("the read")
        .expect("the demo's W-PLT-1");
    let amend = htui_core::store::DraftStore::propose_requirement_draft(
        &store,
        htui_core::store::StepFence::Unleased,
        htui_core::model::NewRequirementDraft {
            id: DraftId::new(),
            op: htui_core::model::RequirementDraftOp::Amend,
            project_id: target.project_id,
            target_id: Some(target.id),
            base_version: Some(target.version),
            body: Some("A tighter body.".to_owned()),
            rationale: None,
            priority: None,
            why: "Tighten the wording.\nSecond line.".to_owned(),
            parts: Vec::new(),
            step,
        },
    )
    .await
    .expect("the requirement draft lands");
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    let StoreReply::Waiting { view, .. } = serve(&backend, &StoreRequest::Waiting { scope }).await
    else {
        panic!("wrong reply variant")
    };
    let drafted: Vec<(WaitingReason, &str)> = view
        .rows
        .iter()
        .filter(|row| {
            matches!(
                row.reason,
                WaitingReason::Draft(_) | WaitingReason::RequirementDraft(_)
            )
        })
        .map(|row| (row.reason, row.text.as_str()))
        .collect();
    assert_eq!(
        drafted,
        [
            (
                WaitingReason::Draft(item_draft.reference()),
                format!(
                    "draft:{} · agy · FEAT · Split the parser",
                    item_draft.number
                )
                .as_str()
            ),
            (
                WaitingReason::RequirementDraft(amend.reference()),
                format!(
                    "draft:{} · @platform · amend W-PLT-1 · Tighten the wording.",
                    amend.number
                )
                .as_str()
            ),
        ]
    );
    assert_eq!(view.working, 2, "the proposing run is still working");
}

/// MOD-154 D7: `serve_waiting` reads `DraftStore::pending_status_requests` online and leaves
/// `working` unaffected.
#[tokio::test]
async fn serve_waiting_lists_a_pending_status_request() {
    let store = MemStore::demo();
    let step = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_4,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: htui_core::model::StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create_step")
        .id;
    let req = htui_core::store::DraftStore::propose_status_request(
        &store,
        htui_core::store::StepFence::Unleased,
        htui_core::model::NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(htui_core::model::Resolution::Done),
            reason: "ready\nto close".to_owned(),
            step,
        },
    )
    .await
    .expect("propose_status_request");
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    let StoreReply::Waiting { view, .. } = serve(&backend, &StoreRequest::Waiting { scope }).await
    else {
        panic!("wrong reply variant")
    };
    let requested: Vec<&WaitingRow> = view
        .rows
        .iter()
        .filter(|row| matches!(row.reason, WaitingReason::StatusRequest(_)))
        .collect();
    assert_eq!(
        requested,
        [&WaitingRow {
            subject: subject(ids::HTUI_FEAT_1, "FEAT-1"),
            project: ids::PROJECT_HTUI,
            display_key: "htui:FEAT-1".into(),
            run: Some(ids::RUN_4),
            step: Some(step),
            step_label: "prd 0.1".into(),
            reason: WaitingReason::StatusRequest(req.id),
            text: "request closed (done): ready to close".into(),
            since: req.created_at,
        }]
    );
    assert_eq!(view.working, 2, "the proposing run is still working");
}

/// MOD-69 review R2 (L4): the `Waiting` arm itself, over a backend with a writer whose
/// permission read fails. Anything but `Unreachable` still answers the candidate rows with the
/// permissions unknown (and not offline); `Unreachable` fails the reply, so `go_offline` fires.
#[tokio::test]
async fn a_waiting_read_survives_a_failing_permission_read_but_not_an_unreachable_one() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let StoreReply::Waiting { view: expected, .. } = serve(
        &backend,
        &StoreRequest::Waiting {
            scope: scope.clone(),
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert!(!expected.rows.is_empty(), "the demo platform owes rows");

    match serve_waiting(&backend, &scope, async |_, _| {
        Err(StoreError::Backend("relation gone".into()))
    })
    .await
    {
        Ok(StoreReply::Waiting {
            scope: answered,
            view,
        }) => {
            assert_eq!(answered, scope);
            assert!(
                !view.permissions_known,
                "the failed read leaves them unknown"
            );
            assert!(!view.offline, "a backend with a writer is not offline");
            assert_eq!(view.rows, expected.rows, "the candidate rows survive");
            assert_eq!(view.working, expected.working);
        }
        other => panic!("a failed permission read degrades: {other:?}"),
    }

    assert!(matches!(
        serve_waiting(&backend, &scope, async |_, _| {
            Err(StoreError::Unreachable("down".into()))
        })
        .await,
        Err(StoreError::Unreachable(_))
    ));
}

/// MOD-69 review L4: a permission read that fails for any reason but `Unreachable` leaves the
/// permissions unknown rather than failing the whole `Waiting` reply; `Unreachable` still
/// propagates, so `go_offline` drops the backend.
#[test]
fn a_failing_permission_read_degrades_and_unreachable_propagates() {
    assert_eq!(
        permissions_or_unknown(Ok(Vec::new())).expect("a read"),
        Some(Vec::new())
    );
    assert_eq!(
        permissions_or_unknown(Err(StoreError::Backend("relation gone".into())))
            .expect("degraded, not failed"),
        None,
        "permissions_known = false"
    );
    assert!(matches!(
        permissions_or_unknown(Err(StoreError::Unreachable("down".into()))),
        Err(StoreError::Unreachable(_))
    ));
}

/// MOD-42 plan D14, OQ-4: offline the Runs pane's relay read is an **empty** view, never a
/// `Failed` (the status line) or an `Unreachable` (`go_offline`), and an answer (or a MOD-70
/// follow-up) is refused with `DATABASE_UNREACHABLE` before anything is sent.
#[tokio::test]
async fn relay_reads_are_empty_offline_and_answers_are_refused() {
    // A non-`Memory` backend: nothing here may reach the developer's own OS keyring.
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-relay-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };

    let item = ids::HTUI_FEAT_3;
    match try_serve(&backend, &StoreRequest::RelayView { item }).await {
        Ok(StoreReply::RelayView {
            item: asked,
            view,
            live,
        }) => {
            assert_eq!(asked, item);
            assert_eq!(*view, RelayView::default(), "offline the view is empty");
            // MOD-43 M3 P9: offline nothing is read; the pane labels every live run unknown.
            assert_eq!(live, LiveView::Offline, "offline the liveness is Offline");
        }
        other => panic!("an offline relay read is an empty view: {other:?}"),
    }
    assert_eq!(StoreRequest::RelayView { item }.name(), "relay_view");

    let answer = StoreRequest::AnswerPermission {
        permission: PermissionId::new(),
        option_id: "allow".to_owned(),
    };
    assert_eq!(answer.name(), "answer_permission");
    match try_serve(&backend, &answer).await {
        Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
        other => panic!("an offline answer is refused before anything is sent: {other:?}"),
    }

    // MOD-70 D13: a follow-up, the other relay write, is refused the same way.
    let follow_up = StoreRequest::FollowUp {
        step: ids::STEP_R2_PRD,
        text: FollowUpText::new("use the smaller fixture".to_owned())
            .expect("plain prose is a follow-up"),
    };
    assert_eq!(follow_up.name(), "follow_up");
    match try_serve(&backend, &follow_up).await {
        Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
        other => panic!("an offline follow-up is refused before anything is sent: {other:?}"),
    }

    cache.close().await;
}
