//! The `commands` topic of `tests`.
#![cfg(test)]

use super::*;

/// `R-NF-3`: a walk mid-session does not hold the loop — the `Workspaces` read asked after
/// the `StartRun` is answered first, and the `StartRun` once its session ends.
#[tokio::test]
async fn an_orch_request_is_served_off_the_loop() {
    let fixture = Fixture::new().await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    within("the session starting", stall.reached.notified()).await;
    let workspaces = worker.send(Origin::App, StoreRequest::Workspaces);
    assert!(matches!(
        worker.reply(workspaces).await,
        StoreReply::Workspaces(_)
    ));
    worker.drain();
    assert!(
        !worker.seen.iter().any(|envelope| envelope.seq == start),
        "the walk is still in its session"
    );

    stall.release.notify_one();
    let CommandOutcome::Started { run, rest } = outcome(worker.reply(start).await) else {
        panic!("a start answers Started");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "`research` gates");
    assert_eq!(fixture.run(run).await.status, RunStatus::AwaitingApproval);
}

/// R-27: a second command on a run waits for the first to finish its walk, then is judged
/// against the rows that walk left.
#[tokio::test]
async fn two_commands_on_one_run_are_serialised() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (run, research) = parked(&fixture, &mut worker).await;

    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let retry = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::RetryStep {
            run,
            step: research.id,
        })),
    );
    within("attempt 2's session starting", stall.reached.notified()).await;
    let answer = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    worker.drain();
    assert!(
        !worker
            .seen
            .iter()
            .any(|envelope| envelope.seq == answer || envelope.seq == retry),
        "neither command has answered while attempt 2 walks: {:?}",
        worker.seen
    );

    stall.release.notify_one();
    assert!(matches!(
        outcome(worker.reply(retry).await),
        CommandOutcome::Retried { .. }
    ));
    let StoreReply::Failed { request, message } = worker.reply(answer).await else {
        panic!("the answer is refused");
    };
    assert_eq!(request, "answer_gate");
    assert!(
        message.contains(&format!("step {} is `superseded`", research.id)),
        "the gate is judged after the retry moved the step: {message}"
    );
}

/// D157, D187, D188: `CancelRun` stops a walk mid-session instead of waiting hours for it,
/// and the dropped walk's lease and guards are given back.
#[tokio::test]
async fn cancel_preempts_a_live_walk() {
    let fixture = Fixture::new().await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run })),
    );

    assert!(matches!(
        outcome(worker.reply(cancel).await),
        CommandOutcome::Cancelled { .. }
    ));
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the preempted start is answered once, with the sentence"
    );
    assert!(
        stall.dropped.load(Ordering::SeqCst),
        "the session was dropped"
    );
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Cancelled);
    assert!(
        row.lease_expires_at
            .is_some_and(|until| until <= Utc::now()),
        "the lease is given back: {:?}",
        row.lease_expires_at
    );
    assert_eq!(fixture.item(ids::HTUI_ANA_2).await.status, Status::Open);
    assert!(
        fixture.isolator.releases() >= 1,
        "the abandoned walk's guards were released"
    );
}

/// MOD-11 T6 (B-9): a step whose document came through `document_write` — no test author —
/// is approvable, and once promoted its artefact is acceptable: the Runs pane's verbs are live
/// on what a production session wrote.
#[tokio::test]
async fn approve_and_accept_are_live_on_a_tool_written_step() {
    let fixture = Fixture::new().await;
    fixture.sessions.push(Play::Tools(vec![(
        "document_write",
        json!({ "body": "the {kind}, through the tool" }),
    )]));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime_with_tools());
    let (_run, research) = parked(&fixture, &mut worker).await;

    let heads = fixture
        .store
        .documents(ids::HTUI_ANA_2)
        .await
        .expect("the read answers");
    let head = heads
        .iter()
        .find(|head| head.kind == "research" && head.produced_by_step_id == Some(research.id))
        .unwrap_or_else(|| panic!("the tool wrote the step's output: {heads:?}"));
    let written = fixture
        .store
        .document(head.id)
        .await
        .expect("the read answers")
        .expect("the head's document");
    assert_eq!(
        written.body, "the research, through the tool",
        "blueprint §9.2(d): `{{kind}}` is the scope's kind"
    );
    let ask = worker.send(Origin::App, StoreRequest::RunActions(ids::HTUI_ANA_2));
    let StoreReply::RunActions(actions) = worker.reply(ask).await else {
        panic!("the verdicts");
    };
    assert_eq!(actions.steps[&research.id].approve, Ok(()));
    assert!(actions.steps[&research.id].open.is_ok());

    fixture
        .store
        .promote_step(research.id, Utc::now())
        .await
        .expect("the parked step promotes");
    let ask = worker.send(Origin::App, StoreRequest::RunActions(ids::HTUI_ANA_2));
    let StoreReply::RunActions(actions) = worker.reply(ask).await else {
        panic!("the verdicts");
    };
    assert_eq!(actions.steps[&research.id].accept, Ok(()));
}

/// MOD-11 T6 (plan D10, B-9): fan-out 2 plus a judge on the production path. Every session —
/// both candidates, both judge calls and the next phase — writes its document through
/// `document_write` on its own token, the progress sink writes nothing, and the judge
/// resolves the group with no human pick.
#[tokio::test]
async fn a_production_judge_resolves_on_tool_written_documents() {
    let mut data = htui_core::fixtures::demo_data();
    for phase in &mut data.phases {
        if phase.graph_id == ids::GRAPH_HTUI_ANA {
            phase.gate = Gate::Never;
            if phase.name == "research" {
                phase.fan_out = 2;
                // MOD-138 T4: resolve validates the row (`ck_phase_split_fan_out`).
                phase.split = htui_core::model::Split::Compete;
            }
        }
    }
    let fixture = Fixture::over(MemStore::from_demo(data)).await;
    let judge = scripted_agent(&fixture).await;
    let mut settings = fixture
        .store
        .project_settings(ids::PROJECT_HTUI)
        .await
        .expect("the read answers")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| json!({}));
    settings["judge_agent_id"] = json!(judge);
    fixture
        .store
        .set_project_settings(ids::PROJECT_HTUI, settings);
    let verdict = format!(
        "Compared.\n\n```json\n{}\n```",
        json!({ "winner": 1, "reasons": { "1": "the deeper one" } })
    );
    for index in 0..2 {
        fixture.sessions.push(Play::Tools(vec![(
            "document_write",
            json!({ "body": format!("research by candidate {index}") }),
        )]));
    }
    for _call in 0..2 {
        fixture.sessions.push(Play::Tools(vec![(
            "document_write",
            json!({ "body": verdict }),
        )]));
    }
    fixture.sessions.push(Play::Tools(vec![(
        "document_write",
        json!({ "body": "the verdict" }),
    )]));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime_with_tools());

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    let CommandOutcome::Started { run, rest } = outcome(worker.reply(start).await) else {
        panic!("a start answers Started");
    };
    assert_eq!(rest.run, RunStatus::Done, "{rest:?}");
    let steps = fixture.steps(run).await;
    let judge_step = steps
        .iter()
        .find(|step| step.position == 0 && step.fanout_index == -1)
        .expect("the judge is a step");
    assert_eq!(
        (judge_step.status, judge_step.gate_note.as_deref()),
        (StepStatus::Done, Some("the deeper one"))
    );
    let selected: Vec<_> = steps
        .iter()
        .filter(|step| step.position == 0 && step.fanout_index >= 0)
        .map(|step| (step.fanout_index, step.selected))
        .collect();
    assert!(
        selected.contains(&(1, Some(true))) && selected.contains(&(0, Some(false))),
        "the judge's winner, no human pick: {selected:?}"
    );
}

/// D182, D184: the verdicts are the engine's own guards over the rows.
#[tokio::test]
async fn run_actions_grey_by_the_engine_guards() {
    let fixture = Fixture::new().await;
    let runtime = RunRuntime::with_parts(
        Arc::clone(&fixture.isolator) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        fixture.factory(),
    )
    .with_clock(Arc::new(TokioClock::new()));
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let (_run, research) = parked(&fixture, &mut worker).await;

    let ask = worker.send(Origin::App, StoreRequest::RunActions(ids::HTUI_ANA_2));
    let StoreReply::RunActions(actions) = worker.reply(ask).await else {
        panic!("the verdicts");
    };
    assert_eq!(
        actions.steps[&research.id].approve,
        Err(EngineError::MissingOutputForApproval {
            step: research.id,
            kind: "research".to_owned(),
        }
        .to_string())
    );
    assert_eq!(actions.steps[&research.id].reject, Ok(()));

    let document = OutputAuthor
        .document(ids::HTUI_ANA_2, &research, &research_phase())
        .expect("the author writes one");
    fixture
        .store
        .write_document(document)
        .await
        .expect("the document lands");
    let ask = worker.send(Origin::App, StoreRequest::RunActions(ids::HTUI_ANA_2));
    let StoreReply::RunActions(actions) = worker.reply(ask).await else {
        panic!("the verdicts");
    };
    assert_eq!(actions.steps[&research.id].approve, Ok(()));
    assert!(actions.steps[&research.id].open.is_ok());
    assert_eq!(actions.steps[&research.id].promote, Ok(()));

    let live = super::super::actions(
        &Backend::memory(fixture.store.clone()),
        ids::HTUI_ANA_2,
        &LiveChats::of([StepId::new()]),
    )
    .await
    .expect("the verdicts");
    assert_eq!(
        live.steps[&research.id].promote,
        Err(EngineError::ChatLive { step: None }.to_string()),
        "a chat of this process is live elsewhere"
    );
}

/// D212 (review H3): while a step of a run is chatted with, the verbs that would move the run
/// under the chat — approve, reject, retry, select and cancel — grey with the worker's own
/// refusal. A chat on a step of no run of the item greys none of them.
#[tokio::test]
async fn run_actions_grey_the_run_s_verbs_while_a_chat_is_live_on_it() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (run, research) = parked(&fixture, &mut worker).await;
    let backend = Backend::memory(fixture.store.clone());

    let live = super::super::actions(&backend, ids::HTUI_ANA_2, &LiveChats::of([research.id]))
        .await
        .expect("the verdicts");
    let refusal = Err(EngineError::ChatLive {
        step: Some(research.id),
    }
    .to_string());
    let verdict = &live.steps[&research.id];
    for (verb, enabled) in [
        ("approve", &verdict.approve),
        ("reject", &verdict.reject),
        ("retry", &verdict.retry),
        ("select", &verdict.select),
        ("cancel", &live.runs[&run].cancel),
    ] {
        assert_eq!(enabled, &refusal, "{verb} greys while the chat is live");
    }

    let elsewhere =
        super::super::actions(&backend, ids::HTUI_ANA_2, &LiveChats::of([StepId::new()]))
            .await
            .expect("the verdicts");
    let verdict = &elsewhere.steps[&research.id];
    for (verb, enabled) in [
        ("approve", &verdict.approve),
        ("reject", &verdict.reject),
        ("retry", &verdict.retry),
        ("cancel", &elsewhere.runs[&run].cancel),
    ] {
        assert_eq!(
            enabled,
            &Ok(()),
            "{verb} stays enabled beside a chat on a step of no run of the item"
        );
    }
    // `select` is refused on a step that is not a fan-out candidate whatever is chatted with;
    // what matters is that the refusal is not the chat's.
    assert_ne!(
        &verdict.select, &refusal,
        "select is not greyed by a chat on a step of no run of the item"
    );
}

/// D212 (review H3), D200: a verb on a run one of whose steps is chatted with is refused inside
/// its task with `ChatLive(Some)`'s sentence, the refusal is published for the run's item, and
/// nothing moves.
#[tokio::test]
async fn a_verb_on_a_run_being_chatted_with_is_refused_and_published() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    let envelope = |seq: u64, origin: Origin, request: StoreRequest| RequestEnvelope {
        seq,
        origin,
        request,
    };
    let served = runtime
        .serve(
            &backend,
            &replies,
            &envelope(1, Origin::App, start_run(ids::HTUI_ANA_2)),
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred));
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    let research = step_at(&fixture, run, 0).await;
    assert_eq!(research.status, StepStatus::AwaitingApproval);
    let backlog = Origin::Tab(TabId("backlog"));
    runtime
        .serve(
            &backend,
            &replies,
            &envelope(
                2,
                backlog.clone(),
                StoreRequest::RunStream {
                    item: ids::HTUI_ANA_2,
                },
            ),
            &LiveChats::default(),
        )
        .await;
    while answers.try_recv().is_ok() {}

    let live = LiveChats::of([research.id]);
    let refusal = EngineError::ChatLive {
        step: Some(research.id),
    }
    .to_string();
    let verbs = [
        Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        },
        Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Rejected {
                note: "not yet".to_owned(),
            },
        },
        Command::RetryStep {
            run,
            step: research.id,
        },
        Command::SelectFanout {
            run,
            position: 0,
            attempt: research.attempt,
            winner: research.id,
        },
        Command::CancelRun { run },
    ];
    for (seq, command) in (3..).zip(verbs) {
        let request = StoreRequest::Orch(OrchRequest::Command(command));
        let name = request.name();
        let served = runtime
            .serve(
                &backend,
                &replies,
                &envelope(seq, Origin::App, request),
                &live,
            )
            .await;
        assert!(matches!(served, RunServed::Deferred), "{name}: {served:?}");
        assert!(runtime.settle(PATIENCE).await.is_empty());
        let (mut answered, mut published) = (None, false);
        while let Ok(answer) = answers.try_recv() {
            match answer.reply {
                StoreReply::Failed { request, message } if answer.seq == seq => {
                    answered = Some((request, message));
                }
                StoreReply::RunStream(super::super::RunFrame {
                    kind: FrameKind::Error(sentence),
                    ..
                }) if answer.origin == backlog => {
                    assert_eq!(sentence, refusal, "{name}");
                    published = true;
                }
                other => panic!("{name}: nothing else is answered or published: {other:?}"),
            }
        }
        assert_eq!(answered, Some((name, refusal.clone())));
        assert!(published, "{name}: the refusal is published for the item");
    }
    assert_eq!(fixture.run(run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        step_at(&fixture, run, 0).await.status,
        StepStatus::AwaitingApproval
    );
}

/// D215 (review finding 6, changed by maintainer choice): `RunActions` is served from a
/// tracked task like a command, so the loop awaits none of its reads, and it is answered once
/// at the request's own origin and `seq` — a refusal included.
#[tokio::test]
async fn run_actions_are_answered_from_a_tracked_task() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    let backlog = Origin::Tab(TabId("backlog"));

    for (seq, item) in [(4, ids::HTUI_ANA_2), (5, ItemId::new())] {
        let served = runtime
            .serve(
                &backend,
                &replies,
                &RequestEnvelope {
                    seq,
                    origin: backlog.clone(),
                    request: StoreRequest::RunActions(item),
                },
                &LiveChats::default(),
            )
            .await;
        assert!(matches!(served, RunServed::Deferred), "{served:?}");
        assert_eq!(
            runtime.tasks_len(),
            1,
            "the verdicts task is tracked, so settle and shutdown bound it"
        );
        assert!(runtime.settle(PATIENCE).await.is_empty());
        let answer = answers.try_recv().expect("the verdicts are answered");
        assert_eq!((&answer.origin, answer.seq), (&backlog, seq));
        assert!(answers.try_recv().is_err(), "answered once");
        match answer.reply {
            StoreReply::RunActions(actions) if seq == 4 => {
                assert_eq!(actions.item, item);
                assert_eq!(actions.run, Ok(()), "an open item may start a run");
            }
            StoreReply::Failed { request, .. } if seq == 5 => {
                assert_eq!(request, "run_actions", "an unknown item is refused by name");
            }
            other => panic!("seq {seq}: {other:?}"),
        }
    }
}

/// The `research` phase as the ANA graph's snapshot carries it, for the author.
fn research_phase() -> SnapshotPhase {
    SnapshotPhase {
        output_kind: "research".to_owned(),
        ..serde_json::from_value(json!({
            "position": 0, "name": "research", "fan_out": 1, "gate": "always",
            "gate_effective": "always", "gate_hard": false, "retry_limit": 1,
            "input_kinds": [], "output_kind": "research", "isolation": "worktree",
            "command_queue": "fan_out_only", "verify_command": null,
            "deadline_seconds": null, "template": { "name": "research", "version": 1 },
            "token_budget": null, "candidates": [], "judge": null
        }))
        .expect("a phase")
    }
}

/// D177 (R-25): a cleanup retry runs on a terminal run and is refused on a live one.
#[tokio::test]
async fn cleanup_retries_a_terminal_run() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (run, _) = parked(&fixture, &mut worker).await;

    let early = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Cleanup { run }),
    );
    assert_eq!(
        match worker.reply(early).await {
            StoreReply::Failed { message, .. } => message,
            other => panic!("a live run is refused: {other:?}"),
        },
        EngineError::NotTerminal {
            run,
            status: RunStatus::AwaitingApproval,
        }
        .to_string()
    );

    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run })),
    );
    outcome(worker.reply(cancel).await);
    let before = fixture.isolator.cleanups();
    let again = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Cleanup { run }),
    );
    assert!(matches!(
        worker.reply(again).await,
        StoreReply::Orch(OrchReply::CleanedUp { run: cleaned }) if cleaned == run
    ));
    assert_eq!(fixture.isolator.cleanups(), before + 1);
}

/// D156: the production isolator is built at the first command and kept while the repo map
/// does not move.
#[tokio::test]
async fn the_isolator_is_built_once_per_process() {
    let fixture = Fixture::new().await;
    let scratch = tempfile::tempdir().expect("a scratch root");
    let mut runtime = RunRuntime::new(fixture.factory())
        .with_clock(Arc::new(TokioClock::new()))
        .with_scratch_root(scratch.path().to_path_buf());
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    assert_eq!(
        runtime.isolator_builds(),
        0,
        "nothing is built before a command"
    );

    for (seq, item) in [(1, ids::HTUI_ANA_2), (2, ids::AGY_FEAT_1)] {
        let served = runtime
            .serve(
                &backend,
                &replies,
                &RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request: start_run(item),
                },
                &LiveChats::default(),
            )
            .await;
        assert!(matches!(served, RunServed::Deferred));
        assert!(runtime.settle(PATIENCE).await.is_empty());
    }
    let mut answered = 0;
    while answers.try_recv().is_ok() {
        answered += 1;
    }
    assert!(answered >= 2, "both starts were answered");
    assert_eq!(runtime.isolator_builds(), 1);
    assert_eq!(
        runtime.verifier_builds(),
        1,
        "the limits did not move either"
    );
}

/// MOD-76 D4 (R-55, review L-2): a real walking `StartRun` reads its parts before it mints its
/// walk, so an edit to the box's `command_limits` alone reaches the next one, with no restart:
/// the verifier is rebuilt and the isolator kept.
#[tokio::test]
async fn a_walking_start_run_applies_a_command_limits_edit() {
    let fixture = Fixture::new().await;
    let scratch = tempfile::tempdir().expect("a scratch root");
    let mut runtime = RunRuntime::new(fixture.factory())
        .with_clock(Arc::new(TokioClock::new()))
        .with_scratch_root(scratch.path().to_path_buf());
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();

    for (seq, item) in [(1, ids::HTUI_ANA_2), (2, ids::AGY_FEAT_1)] {
        if seq == 2 {
            assert!(
                fixture
                    .store
                    .set_box_setting(ids::BOX, "command_limits", json!({"verify": 2})),
                "the demo box has a row"
            );
        }
        let served = runtime
            .serve(
                &backend,
                &replies,
                &RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request: start_run(item),
                },
                &LiveChats::default(),
            )
            .await;
        assert!(matches!(served, RunServed::Deferred));
        assert!(runtime.settle(PATIENCE).await.is_empty());
    }
    assert_eq!(
        runtime.verifier_builds(),
        2,
        "the edit rebuilt the verifier"
    );
    assert_eq!(runtime.isolator_builds(), 1, "and kept the isolator");
}

/// D216 (review L7): a failed `box_row` read is an error — `singletons` then caches no
/// verifier and the next command reads again — while a box with no row, or no
/// `command_limits`, or one that does not parse, gets the app setting (MOD-11 D15): none on
/// the demo `MemStore`, so every class reads 1, which was `{"verify": 1}`'s meaning.
#[tokio::test]
async fn command_limits_fail_with_the_store_and_default_a_missing_value() {
    let root = tempfile::tempdir().expect("a throwaway mirror root");
    let cache = CacheStore::open(root.path(), "run-worker-limits", PgStore::schema_version())
        .await
        .expect("the mirror opens");
    let offline = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    assert!(
        testing::command_limits(&offline, ids::BOX).await.is_err(),
        "a read that fails is not the default"
    );
    cache.close().await;

    let default = BTreeMap::new();
    let limits_of = async |stored: Option<serde_json::Value>| {
        let mut data = htui_core::fixtures::demo_data();
        let row = data
            .boxes
            .iter_mut()
            .find(|row| row.id == ids::BOX)
            .expect("the demo box");
        match stored {
            Some(limits) => row.settings["command_limits"] = limits,
            None => row.settings = json!({}),
        }
        let backend = Backend::memory(MemStore::from_demo(data));
        testing::command_limits(&backend, ids::BOX)
            .await
            .expect("the read answers")
    };
    let memory = Backend::memory(MemStore::demo());
    assert_eq!(
        testing::command_limits(&memory, BoxId::new())
            .await
            .expect("the read answers"),
        default,
        "no row"
    );
    assert_eq!(limits_of(None).await, default, "no key");
    assert_eq!(
        limits_of(Some(json!("many"))).await,
        default,
        "a value that does not parse"
    );
    assert_eq!(
        limits_of(Some(json!({ "test": 4, "verify": 3 }))).await,
        BTreeMap::from([("test".to_owned(), 4), ("verify".to_owned(), 3)]),
        "a stored map"
    );
}
