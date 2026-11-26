//! The MOD-55 help turn and its cancel races (H1).

use super::*;

/// T3-a (P4): no `ChatCancel` is sent, yet the task returns: one turn, then the session closes
/// its run `done` and ends its stream with the turn's own stop reason. The `prompt` row is the
/// assembled prompt with the help's own section names.
#[tokio::test]
async fn a_help_turn_ends_itself_after_one_turn_and_closes_done() {
    let (store, backend, mut runtime, agent_id) = fixture(help_script()).await;
    let before = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run_help(
        &mut runtime,
        &backend,
        help(agent_id, "old\n", "make it new"),
    )
    .await;

    assert!(
        matches!(replies[0].reply, StoreReply::ChatAccepted { .. }),
        "the first reply is the acceptance: {:?}",
        replies[0].reply
    );
    assert!(
        replies.iter().all(|reply| reply.seq == 7),
        "every frame answers the EditHelp: {replies:?}"
    );
    let ended: Vec<&StoreReply> = replies
        .iter()
        .map(|reply| &reply.reply)
        .filter(|reply| matches!(reply, StoreReply::Chat(ChatFrame::Ended { .. })))
        .collect();
    assert_eq!(ended.len(), 1, "one end: {replies:?}");
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            }))
        ),
        "the last reply ends the stream with the turn's reason: {:?}",
        replies.last()
    );
    assert!(
        !replies.iter().any(|reply| matches!(
            reply.reply,
            StoreReply::Failed { .. } | StoreReply::Chat(ChatFrame::Failed { .. })
        )),
        "nothing failed: {replies:?}"
    );
    assert!(
        stream_events(&replies).iter().any(|event| matches!(
            event,
            DriverEvent::AssistantChunk(chunk) if chunk.text.contains("```\nnew\n```")
        )),
        "the reply reaches the stream: {replies:?}"
    );

    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Done, "one turn, nothing cut");
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "a finished help stops counting as an active run"
    );

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the help step has a log");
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
    assert_eq!(names, ["instruction", "body", "request"]);
    assert_eq!(
        prompt.payload["text"].as_str(),
        Some(edit_help::assemble(&help_prompt("old\n", "make it new")).as_str()),
        "the row is the assembled prompt"
    );
    assert!(
        log.iter().any(|row| row.kind == EventKind::AssistantText),
        "the reply is recorded: {log:?}"
    );
}

/// T3-b (P2, A-9): a credential in the body or the request refuses the help before anything
/// exists: no step, no run, no driver start, and a `Failed` naming the section and the rule
/// that never carries the text.
#[tokio::test]
async fn a_body_with_a_key_pattern_is_refused_before_anything_is_minted() {
    let key = format!("ghp_{}", "A1b2".repeat(9));
    for (body, request, section) in [
        (format!("token = {key}\n"), "tidy it".to_owned(), "body"),
        ("body\n".to_owned(), format!("use {key}"), "request"),
    ] {
        let (store, backend, mut runtime, agent_id, slot) =
            fixture_with_spec_spy(help_script(), None).await;
        let before = store.active_runs(&scope()).await.expect("count");
        let (tx, mut rx) = mpsc::unbounded_channel();

        let served = runtime
            .serve(&backend, &tx, &envelope(7, help(agent_id, &body, &request)))
            .await;

        match served {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, "edit_help");
                assert_eq!(
                    message,
                    format!("not sent: the {section} matches the github_token rule")
                );
                assert!(!message.contains("ghp_"), "the key leaked: {message}");
            }
            other => panic!("{section}: a key is refused before the start: {other:?}"),
        }
        assert!(
            runtime.steps().is_empty(),
            "{section}: no step: {:?}",
            runtime.steps()
        );
        assert_eq!(
            store.active_runs(&scope()).await.expect("count"),
            before,
            "{section}: no run was minted"
        );
        assert!(
            slot.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none(),
            "{section}: no driver was started"
        );
        drop(tx);
        assert!(rx.recv().await.is_none(), "{section}: nothing else is sent");
    }
}

/// T3-c (P3, A-6): a help session is handed no MCP server, no prompt port, every tool kind
/// denied and a policy that answers every request "no".
#[tokio::test]
async fn a_help_session_has_no_tools_no_lease_and_denies_every_permission() {
    let (_store, backend, mut runtime, agent_id, slot) =
        fixture_with_spec_spy(help_script(), None).await;

    run_help(&mut runtime, &backend, help(agent_id, "old\n", "new")).await;

    let spec = slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .expect("the driver was started");
    assert!(spec.mcp.is_empty(), "no server: {:?}", spec.mcp);
    assert!(spec.prompt.is_none(), "no prompt port");
    assert_eq!(
        spec.permission,
        PermissionPolicy {
            default: PermissionDefault::Deny,
            rules: Vec::new(),
            remembered: Vec::new(),
        }
    );
    assert_eq!(spec.tools.deny_kinds, ToolKind::ALL);
    assert!(spec.tools.no_tools, "MOD-55 review M1: no tool at all");
    assert!(spec.tools.allow.is_empty());
    assert!(spec.tools.deny.is_empty());
    assert!(!spec.tools.command_run);
    assert_eq!(spec.model, fake_row(agent_id).default_model);
}

/// P3: a permission request in a help turn is answered by the deny-all policy, never parked on
/// a user who is looking at an editor, and the turn goes on to its end.
#[tokio::test]
async fn a_help_turn_answers_a_permission_request_no_by_policy() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "Edit".to_owned(),
            tool_kind: ToolKind::Edit,
            input: json!({ "path": "SKILL.md" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![
                PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ],
        }),
        ends(StopReason::EndTurn),
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;

    let (step_id, replies) = run_help(&mut runtime, &backend, help(agent_id, "old\n", "new")).await;

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    let answer = log
        .iter()
        .find(|row| row.kind == EventKind::PermissionAnswer)
        .expect("the policy answered the request");
    assert_eq!(answer.payload["by"], "policy");
    assert_eq!(answer.payload["option_id"], "reject");
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            }))
        ),
        "{replies:?}"
    );
}

/// T3-d (P5): the help's step is `edit_help`; a chat's stays `chat`. Both runs are `chat`.
#[tokio::test]
async fn a_help_step_is_phase_edit_help_and_a_chat_step_stays_chat() {
    for (helping, phase) in [
        (true, htui_core::model::run::EDIT_HELP_PHASE),
        (false, htui_core::model::run::CHAT_PHASE),
    ] {
        let (store, backend, mut runtime, agent_id) = fixture(help_script()).await;
        let (step_id, _) = if helping {
            run_help(&mut runtime, &backend, help(agent_id, "old\n", "new")).await
        } else {
            run(&mut runtime, &backend, start(agent_id, "hello")).await
        };
        let run_id = run_of(step_id);
        let steps = store.run_steps(run_id).await.expect("the steps read");
        assert_eq!(
            steps
                .iter()
                .map(|step| (step.id, step.phase_name.as_str()))
                .collect::<Vec<_>>(),
            [(step_id, phase)]
        );
        let run = store
            .run(run_id)
            .await
            .expect("the read answers")
            .expect("the run");
        assert_eq!(run.kind, htui_core::model::RunKind::Chat, "{phase}");
    }
}

/// T3-e (P11): offline, help is refused exactly as a chat is, with the same sentence, under
/// its own request name, and nothing is started.
#[tokio::test]
async fn an_offline_backend_refuses_help_with_the_unreachable_sentence() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "help-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };

    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, help(AgentId::new(), "old\n", "new")),
        )
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "edit_help");
            assert_eq!(
                message,
                format!("store unreachable: {}", htui_store::DATABASE_UNREACHABLE)
            );
        }
        other => panic!("an offline help must be refused: {other:?}"),
    }
    assert!(runtime.steps().is_empty(), "{:?}", runtime.steps());
    cache.close().await;
}

/// T3-f (A-7): a reply chunk the recorder refuses reaches the tab as no frame, so the help
/// says so with a `Failed` **before** its `Ended`, and the run fails. A proposal assembled
/// from the frames would otherwise be missing text.
#[tokio::test]
async fn a_refused_reply_row_fails_the_help_before_it_ends() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "sk-ant-api03-abcdefghijklmnopqrstuvwx".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ends(StopReason::EndTurn),
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;

    let (step_id, replies) = run_help(&mut runtime, &backend, help(agent_id, "old\n", "new")).await;

    let failed = replies
        .iter()
        .position(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Failed { .. })))
        .unwrap_or_else(|| panic!("a Failed frame: {replies:?}"));
    let ended = replies
        .iter()
        .position(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Ended { .. })))
        .unwrap_or_else(|| panic!("an Ended frame: {replies:?}"));
    assert!(failed < ended, "Failed comes first: {replies:?}");
    assert_eq!(ended, replies.len() - 1, "Ended is last: {replies:?}");
    let StoreReply::Chat(ChatFrame::Failed { message }) = &replies[failed].reply else {
        unreachable!()
    };
    assert!(!message.contains("sk-ant-"), "the key leaked: {message}");
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Failed);
}

/// T3-g (P2): what the driver is sent is the assembly of the scrubbed prompt, nothing else.
///
/// MOD-55 review M2: with a known value in the session's environment (the test seam MOD-10's
/// secret provider will fill), so the scrub has something to mask: the driver gets
/// `[REDACTED]` where the body and the request held it, and neither the `prompt` row, the log
/// nor a frame carries it.
#[tokio::test]
async fn the_driver_is_sent_the_scrubbed_assembly() {
    const SECRET: &str = "hunter2-secret-value";
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(help_script(), Vec::new()).await;
    let mut runtime = runtime.with_session_env(BTreeMap::from([(
        "HTUI_TEST_SECRET".to_owned(),
        SECRET.to_owned(),
    )]));
    let body = format!("pw {SECRET}\n");
    let request = format!("use {SECRET}");

    let (step_id, replies) =
        run_help(&mut runtime, &backend, help(agent_id, &body, &request)).await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start");
    let scrubber = MinimalScrubber::new([SECRET.to_owned()]);
    let clean = help_prompt(&body, &request)
        .scrubbed(&scrubber)
        .expect("a known value masks");
    assert_eq!(
        clean.body, "pw [REDACTED]\n",
        "the mask the driver must see"
    );
    assert_eq!(starts[0].1, edit_help::assemble(&clean));
    assert!(!starts[0].1.contains(SECRET), "the driver saw the secret");

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the help step has a log");
    let prompt = log
        .iter()
        .find(|row| row.kind == EventKind::Prompt)
        .expect("a prompt row");
    assert_eq!(
        prompt.payload["text"].as_str(),
        Some(edit_help::assemble(&clean).as_str()),
        "the row is the scrubbed assembly"
    );
    assert!(
        !format!("{log:?}").contains(SECRET),
        "no row carries the secret"
    );
    assert!(
        !format!("{replies:?}").contains(SECRET),
        "no frame carries the secret"
    );
}

/// T3-h: a help whose spawn fails is refused as `edit_help`, not as `chat_start`, then its
/// stream fails, exactly as a chat's does.
#[tokio::test]
async fn a_help_whose_spawn_fails_is_answered_as_edit_help() {
    let (store, backend, mut runtime, agent_id, _starts) =
        fixture_with_failing_starts(help_script(), vec![DriverError::Spawn("gone".to_owned())])
            .await;

    let (step_id, replies) = run_help(&mut runtime, &backend, help(agent_id, "old\n", "new")).await;

    let kinds: Vec<&StoreReply> = replies.iter().map(|reply| &reply.reply).collect();
    assert!(
        matches!(
            kinds.as_slice(),
            [
                StoreReply::Failed {
                    request: "edit_help",
                    ..
                },
                StoreReply::Chat(ChatFrame::Failed { .. })
            ]
        ),
        "{replies:?}"
    );
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Failed);
}

/// T3-i: a cancel mid-turn ends the help `cancelled`, answered at the cancel's own seq. The
/// turn would stall on a permission request the deny-all policy cannot answer (no reject option
/// is offered, H-5); since MOD-55 review H1 the queued cancel is read ahead of the first pull,
/// and the parked path is the one a later cancel takes.
#[tokio::test]
async fn a_cancel_mid_turn_closes_the_help_cancelled() {
    let script = Script::one_turn(vec![
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: None,
            options: vec![PermissionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        }),
        ends(StopReason::EndTurn),
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, help(agent_id, "old\n", "new")))
        .await
    else {
        panic!("a help turn opens a session")
    };
    let cancel = runtime
        .serve(
            &backend,
            &tx,
            &envelope(8, StoreRequest::ChatCancel { step_id }),
        )
        .await;
    assert!(matches!(cancel, Served::Deferred), "{cancel:?}");
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("the cancelled help ends");
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }

    assert!(
        replies.iter().any(|reply| reply.seq == 8
            && matches!(
                reply.reply,
                StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::Cancelled
                })
            )),
        "the cancel is answered at its own seq: {replies:?}"
    );
    assert!(
        matches!(
            replies.last(),
            Some(ReplyEnvelope {
                seq: 7,
                reply: StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::Cancelled
                }),
                ..
            })
        ),
        "the stream ends cancelled: {replies:?}"
    );
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Cancelled);
}

/// MOD-55 review H1: `Esc` while the agent is mid-reply, with **no** permission request
/// parked, cancels the session at once: the cancel is answered once, `Ended{Cancelled}`, the
/// run closes `cancelled` and the stream ends `cancelled`. Before the fix the turn read no
/// command until its `Done`, so the agent finished its reply first.
#[tokio::test]
async fn a_cancel_mid_stream_with_nothing_parked_cancels_the_help() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "partial".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::ExpectCancel,
    ]);
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunk).await;

    let (step_id, replies) = cancel_at_stall(
        &mut runtime,
        &backend,
        help(agent_id, "old\n", "new"),
        &probe,
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })]
        ),
        "the cancel is answered exactly once: {replies:?}"
    );
    assert!(
        probe.cancelled.load(Ordering::SeqCst),
        "the driver session was cancelled"
    );
    assert!(
        matches!(
            replies.last(),
            Some(ReplyEnvelope {
                seq: 7,
                reply: StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::Cancelled
                }),
                ..
            })
        ),
        "the stream ends cancelled: {replies:?}"
    );
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Cancelled);
}

/// MOD-55 review H1, A-2: a cancel already queued when the session is accepted (an `Esc`
/// deferred until `ChatAccepted`) is read before the first pull: the agent's turn, which only
/// a cancel ends, is cancelled rather than pulled into.
#[tokio::test]
async fn a_cancel_queued_at_the_acceptance_cancels_the_help() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "partial".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::ExpectCancel,
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;

    let (step_id, replies) =
        run_with_cancel_queued(&mut runtime, &backend, help(agent_id, "old\n", "new")).await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })]
        ),
        "the cancel is answered exactly once: {replies:?}"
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
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Cancelled);
}

/// MOD-55 review H1: a cancel that reaches the session while the help is ending itself (its
/// `Done` in, the session closing) is answered once, as a chat answers a cancel between turns:
/// `Ended` with the turn's own stop reason, the run `done`. It used to be dropped with the
/// receiver, unanswered.
#[tokio::test]
async fn a_cancel_queued_as_the_help_turn_ends_is_answered_once() {
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(help_script(), StallAt::InCancel).await;

    let (step_id, replies) = cancel_at_stall(
        &mut runtime,
        &backend,
        help(agent_id, "old\n", "new"),
        &probe,
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "the cancel is answered exactly once: {replies:?}"
    );
    assert!(
        matches!(
            replies.last(),
            Some(ReplyEnvelope {
                seq: 7,
                reply: StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::EndTurn
                }),
                ..
            })
        ),
        "the stream ends with the turn's reason: {replies:?}"
    );
    let run = store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the help's run");
    assert_eq!(run.status, RunStatus::Done, "nothing was cut");
}

/// [`run`] as it was before MOD-87: the cancel is queued **before** the future is polled. It
/// pins a cancel read before the first pull (MOD-55 A-2), which a help's script that only a
/// cancel ends needs.
async fn run_with_cancel_queued(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    request: StoreRequest,
) -> (StepId, Vec<ReplyEnvelope>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let envelope = envelope(7, request);
    let Served::Start { step_id, task } = runtime.serve(backend, &tx, &envelope).await else {
        panic!("a chat start opens a session")
    };
    let cancel_envelope = RequestEnvelope {
        seq: 8,
        origin: envelope.origin.clone(),
        request: StoreRequest::ChatCancel { step_id },
    };
    let cancel = runtime.serve(backend, &tx, &cancel_envelope).await;
    assert!(
        matches!(cancel, Served::Deferred),
        "the session answers its own cancel: {cancel:?}"
    );
    task.await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }
    (step_id, replies)
}
