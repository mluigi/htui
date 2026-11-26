//! The per-run token cap and the chat start refusals beside it.

use super::*;

/// One `usage` report costing `cost` USD micros, with a context reading beside it.
fn usage(cost: i64) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Usage(htui_agent::event::UsageEvent {
        cost_micros: Some(cost),
        context_used: Some(1_000),
        context_size: Some(200_000),
        ..htui_agent::event::UsageEvent::default()
    }))
}

/// Plan D90: the per-run cap the recorder enforces client-side is also handed to the
/// transport, on the spec, so a transport with a server-side knob of its own (`--max-budget-usd`,
/// D83) bounds the same run by the same number.
///
/// The point is that there is **one** figure. Two reads of `project.settings.per_token_cap_run`
/// would be two chances to convert dollars to micros differently, and the disagreement would
/// surface as a run that stopped at a figure no setting names.
#[tokio::test]
async fn the_projects_run_cap_reaches_the_transport_on_the_spec() {
    let capped = Script::one_turn(vec![ends(StopReason::EndTurn)]);
    let (_store, backend, mut runtime, agent_id, spec) =
        fixture_with_spec_spy(capped, Some(json!({ "per_token_cap_run": 300 }))).await;
    run(&mut runtime, &backend, start(agent_id, "spend a little")).await;
    let started = spec
        .lock()
        .expect("the spy's slot is not poisoned")
        .clone()
        .expect("the chat started a session");
    assert_eq!(
        started.budget_micros,
        Some(300),
        "the same micros `RunCap` is built from, in the same units (D70)"
    );

    // And a project that sets no cap says so, rather than defaulting to a number: a transport
    // that received `Some(0)` would refuse every turn.
    let uncapped = Script::one_turn(vec![ends(StopReason::EndTurn)]);
    let (_store, backend, mut runtime, agent_id, spec) =
        fixture_with_spec_spy(uncapped, None).await;
    run(&mut runtime, &backend, start(agent_id, "spend a little")).await;
    assert_eq!(
        spec.lock()
            .expect("the spy's slot is not poisoned")
            .clone()
            .expect("the chat started a session")
            .budget_micros,
        None
    );
}

/// The whole cap, end to end through the production path: `ChatStart` reads
/// `project.settings.per_token_cap_run`, `run_turn` answers the recorder's verdict with the
/// shared `enforce_breach`, and the run closes failed with the two rows criterion 8 names.
///
/// **This is the case blueprint P-1 exists for.** `htui_agent::record::pump` is what the
/// conformance suites drive and production never calls it, so a cap wired into `pump` alone
/// would pass every suite in this repo and enforce nothing in the binary. Here the loop is
/// `run_turn`, the one that also serves the command channel, and it reaches the same sequence.
#[tokio::test]
async fn a_chat_over_its_run_cap_is_cancelled_and_its_run_fails() {
    // 100 then 250 micros: the running spend is 350 against a cap of 300, crossed by the
    // second report.
    //
    // The turn ends in the transport's own `done { end_turn }`, not in `ExpectCancel` (T53).
    // The fixture's row is a **CLI** row, and since plan D91 the fake plays the profile its row
    // declares (`fake.rs` rule 6): `usage_mid_turn` is `false` there, so the two reports are
    // held and leave as one just ahead of the `done`, which is the shape `docs/ANA-4.md` §7
    // measured on the real dialect. A turn whose cost only exists at its end cannot be stopped
    // before it ends, so the marker has nothing left to guard — and the guard it used to give
    // is not lost, it is stronger: if the cap were never enforced this turn would end
    // `end_turn` and the match below would fail on the stop reason instead of hanging.
    let script = Script::one_turn(vec![
        usage(100),
        usage(250),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]);
    let (store, backend, mut runtime, agent_id) =
        fixture_with_project_settings(script, Some(json!({ "per_token_cap_run": 300 }))).await;
    let before = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, "spend it")).await;

    let events = stream_events(&replies);
    let closing: Vec<&DriverEvent> = events
        .iter()
        .filter(|event| matches!(event, DriverEvent::Error(_) | DriverEvent::Done(_)))
        .collect();
    match closing.as_slice() {
        [DriverEvent::Error(error), DriverEvent::Done(done)] => {
            assert_eq!(error.code, "cap_exceeded");
            assert!(
                error.message.contains("per_token_cap_run"),
                "the frame names the setting an operator would change: {}",
                error.message
            );
            assert_eq!(done.stop_reason, StopReason::Cancelled);
        }
        other => panic!("the tab is told what happened, in order: {other:?}"),
    }
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            }))
        ),
        "and the stream ends cancelled: {:?}",
        replies.last()
    );

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the chat step has a log");
    assert_eq!(
        log.iter()
            .rev()
            .take(2)
            .map(|row| row.kind)
            .collect::<Vec<_>>(),
        vec![EventKind::Done, EventKind::Error],
        "criterion 8: `error{{cap_exceeded}}` then `done{{cancelled}}` are the step's last two \
             rows — read backwards here, so the message says which end it read from"
    );
    assert_eq!(log[log.len() - 2].payload["code"], json!("cap_exceeded"));
    assert_eq!(
        log[log.len() - 2].role,
        EventRole::Htui,
        "`htui` authored it, not the agent"
    );
    assert_eq!(
        log.last().expect("a last row").payload["stop_reason"],
        json!("cancelled")
    );
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::Usage)
            .count(),
        1,
        "the turn reported its cost once, and nothing after that report was pulled — the \
             transport's own `done {{end_turn}}` is withheld rather than recorded beside the cap's \
             (plan D91, milestone 7 H-4): {:?}",
        log.iter().map(|row| row.kind).collect::<Vec<_>>()
    );
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "the run is closed, not left running"
    );
}

/// A cap key an operator wrote and `htui` could not read **refuses the chat**, at the
/// `ChatStart` request's own address, naming the key.
///
/// The opposite of `AgentSettings`, where settings that do not parse are settings that are not
/// set (`htui_agent::registry`), and deliberately so: an unreadable *cap* silently treated as
/// absent is the plan's "wrong by a factor of a million" risk pointing the other way — a run
/// that was supposed to be bounded and quietly was not. Refusing costs one visible error and
/// nothing else, because the read happens before the run row is minted.
#[tokio::test]
async fn a_negative_run_cap_refuses_the_chat_start() {
    let script = Script::one_turn(vec![ends(StopReason::EndTurn)]);
    let (store, backend, mut runtime, agent_id) =
        fixture_with_project_settings(script, Some(json!({ "per_token_cap_run": -1 }))).await;
    let before = store.active_runs(&scope()).await.expect("count");
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(&backend, &tx, &envelope(1, start(agent_id, "hi")))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "chat_start");
            assert!(
                message.contains("per_token_cap_run") && message.contains("micros"),
                "the refusal names the key and its unit: {message}"
            );
        }
        other => panic!("a cap that does not parse refuses the chat: {other:?}"),
    }
    assert!(
        runtime.live.is_empty(),
        "no session was opened, so nothing is waiting for a command"
    );
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "and no run row was minted for a chat that never started"
    );
}

/// Plan D71: `per_token_cap_batch` is **read** — a document carrying it parses, so the chat is
/// not refused — and **not enforced**, because a batch spans runs MOD-4 does not yet create
/// (`docs/ANA-4.md`:1283 assigns it to MOD-12).
///
/// A cap of one micro is below the report's own cost, so a build that enforced the batch key
/// here would cancel this turn instead of finishing it.
#[tokio::test]
async fn a_batch_cap_is_read_and_not_enforced() {
    let script = Script::one_turn(vec![usage(100), ends(StopReason::EndTurn)]);
    let (store, backend, mut runtime, agent_id) =
        fixture_with_project_settings(script, Some(json!({ "per_token_cap_batch": 1 }))).await;

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, "spend it")).await;

    assert!(
        matches!(replies[0].reply, StoreReply::ChatAccepted { .. }),
        "the chat is accepted: a batch cap is readable, so it is not a bad document"
    );
    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the chat step has a log");
    assert!(
        !log.iter().any(|row| row.kind == EventKind::Error),
        "and nothing enforced it: {:?}",
        log.iter().map(|row| row.kind).collect::<Vec<_>>()
    );
    assert_eq!(
        log.last().expect("a last row").payload["stop_reason"],
        json!("end_turn"),
        "the turn ended on its own terms"
    );
}

/// The latch, wired: a chat that reports a cost leaves `agent_box.quota` on the row it ran on.
///
/// T39 proved the recorder latches; this proves the **worker hands it a latch**, which is a
/// separate claim and the one a user notices — without it the Settings quota column would read
/// `—` forever with every test still green. `fake_row` declares no quota source, so the
/// document is spend alone, which is the seeded live-ACP row's shape (plan D65) and `agy`'s.
#[tokio::test]
async fn a_chat_latches_the_quota_of_the_row_it_runs_on() {
    let script = Script::one_turn(vec![usage(100), ends(StopReason::EndTurn)]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;
    // The row a latch writes into: two columns of an **existing** row, so an unprobed agent
    // has nothing to latch into (plan D67) and the chat carries on regardless.
    store
        .upsert_agent_box(&probed_row(agent_id, Some(Utc::now())))
        .await
        .expect("the probed row lands");

    run(&mut runtime, &backend, start(agent_id, "spend it")).await;

    let on_box = store
        .agents()
        .await
        .expect("the registry reads")
        .into_iter()
        .find(|row| row.agent.id == agent_id)
        .expect("the row is registered")
        .on_box
        .expect("this box has an agent_box row");
    let quota = on_box
        .quota
        .expect("the chat latched an allowance document");
    assert_eq!(
        quota["spend"]["session_micros"],
        json!(100),
        "the running spend of the session that just ended: {quota}"
    );
    assert_eq!(quota["source"], json!("none"), "as the row declares");
    assert_eq!(
        quota["billing"],
        json!("per_token"),
        "and the billing the row declares, so a reader knows what `spend` means"
    );
    assert_eq!(
        on_box
            .quota_at
            .map(|at| serde_json::to_value(at).expect("a timestamp serialises")),
        Some(quota["observed_at"].clone()),
        "`agent_box.quota_at` mirrors the document's `observed_at` (ANA-4 §7)"
    );
    assert_eq!(
        on_box.probe,
        probed_row(agent_id, None).probe,
        "and the probe snapshot beside it is untouched (plan D67)"
    );
}

#[tokio::test]
async fn a_command_for_an_unknown_step_is_refused() {
    let (_, backend, mut runtime, _) = fixture(Script::default()).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::ChatSend {
                    step_id: StepId::new(),
                    text: "hi".to_owned(),
                },
            ),
        )
        .await;
    assert!(
        matches!(
            served,
            Served::Reply(StoreReply::Failed {
                request: "chat_send",
                ..
            })
        ),
        "{served:?}"
    );
}

/// Since MOD-25 an offline backend is refused for *being* offline, and the refusal is one
/// fixed sentence: `htui` is online-only, so a box whose Postgres is unreachable browses its
/// read-only cache and starts no run (`R-STO-4`).
///
/// Three facts, and the sentence is asserted by **equality**, not `contains`: it is the
/// contract the status line and the Chat body both render, so a reword is a deliberate change
/// and not a silent one. The refusal is answered under the `chat_start` request name, and
/// nothing was started — no step, so no driver was spawned to write into a buffer nobody
/// reads.
#[tokio::test]
async fn an_offline_backend_refuses_a_chat_with_the_unreachable_warning() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "chat-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    assert!(
        backend.writer().is_none(),
        "since MOD-25 the offline write path is a refusal, not the buffer"
    );

    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(1, start(AgentId::new(), "hi")))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "chat_start");
            // Equality, not `contains`: the sentence is the contract. `message` is the
            // error's `Display`, so it carries `StoreError::Unreachable`'s own
            // `store unreachable: ` prefix (`htui-core/src/store/error.rs:33`) — the
            // assertion pins the whole rendered line, and the constant word for word
            // inside it.
            assert_eq!(
                message,
                format!("store unreachable: {}", htui_store::DATABASE_UNREACHABLE),
                "the sentence is the contract, word for word"
            );
        }
        other => panic!("an offline chat must be refused: {other:?}"),
    }
    assert!(
        runtime.steps().is_empty(),
        "a refused chat starts no step: {:?}",
        runtime.steps()
    );
    cache.close().await;
}
