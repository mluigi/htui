//! The `sweep_cancel` topic of `tests`.
#![cfg(test)]

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-24 D3: commands before recovery (OQ-2)
// -----------------------------------------------------------------------------------------

/// `run`'s commands as `(id, status)` pairs.
fn command_states(fixture: &Fixture, run: RunId) -> Vec<(RunCommandId, RunCommandStatus)> {
    commands_of(fixture, run)
        .iter()
        .map(|row| (row.id, row.status))
        .collect()
}

/// MOD-24 D3: a worker's sweep that finds a free (lapsed) run with a pending cancel applies
/// the cancel before it recovers anything. The run is cancelled by `cancel_leased`, its row is
/// `applied`, and no session is started: nothing was recovered or walked on.
#[tokio::test]
async fn a_sweep_applies_a_pending_cancel_before_it_recovers_a_free_run() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime().with_role(Role::Worker);
    let probe = testing::probe(&runtime);
    let id = requested(&fixture, run).await;

    swept(&mut runtime, &fixture).await;
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Cancelled,
        "the cancel was applied before any recovery"
    );
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Applied)]
    );
    assert!(
        fixture.steps(run).await.is_empty(),
        "no session started, nothing recovered"
    );
    assert!(!probe.is_applying(id), "B-5's guard is free again");
}

/// MOD-24 D3, plan fact 5: the deterministic loss. The walk crashes (its lease fenced) inside
/// the last, ungated phase, with that phase's document written and its commits captured, so a
/// recovery would classify the step `Finished` and land the run `done` itself, refusing the
/// user's pending cancel at the next poll. The sweep applies the cancel first instead: the run
/// is cancelled, the last step is cancelled by `cancel_leased` (never `done`), and the row is
/// `applied`.
#[tokio::test(start_paused = true)]
async fn a_cancel_beats_the_recovery_that_would_finish_the_run() {
    let mut data = htui_core::fixtures::demo_data();
    let mut last_kind = None;
    let mut phases = 0;
    let mut ana: Vec<_> = data
        .phases
        .iter_mut()
        .filter(|phase| phase.graph_id == ids::GRAPH_HTUI_ANA)
        .collect();
    ana.sort_by_key(|phase| phase.position);
    for phase in ana {
        assert_eq!(phase.fan_out, 1, "one session per phase: {}", phase.name);
        phase.gate = Gate::Never;
        phase.gate_hard = false;
        last_kind = Some(phase.output_kind.clone());
        phases += 1;
    }
    let last_kind = last_kind.expect("the graph has phases");
    assert!(phases > 1, "the crash is in a later phase");
    let fixture = Fixture::over(MemStore::from_demo(data)).await;
    fixture
        .store
        .set_app_setting("lease_ttl_seconds", json!(30));
    for _ in 1..phases {
        fixture.sessions.push(Play::Done);
    }
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut runtime = fixture.runtime();
    let probe = testing::probe(&runtime);
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: start_run(ids::HTUI_ANA_2),
            },
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred), "{served:?}");
    within(
        "the last phase's session starting",
        stall.reached.notified(),
    )
    .await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    let steps = fixture.steps(run).await;
    assert_eq!(steps.len(), phases, "{steps:?}");
    let last = steps
        .iter()
        .max_by_key(|step| step.position)
        .expect("a step")
        .clone();
    assert_eq!(last.status, StepStatus::Running);
    assert!(
        steps
            .iter()
            .filter(|step| step.id != last.id)
            .all(|step| step.status == StepStatus::Done),
        "every earlier phase finished: {steps:?}"
    );

    // H-21: the last phase's work, written while the walk's lease is live.
    fixture
        .store
        .write_document(NewDocument {
            id: DocumentId::new(),
            item_id: ids::HTUI_ANA_2,
            kind: last_kind,
            title: "the last phase's output".to_owned(),
            body: "authored".to_owned(),
            produced_by_step_id: Some(last.id),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .expect("the document lands");
    let before = fixture
        .store
        .step_commits(last.id)
        .await
        .expect("the read answers");
    let captured: Vec<RunStepCommit> = fixture
        .run(run)
        .await
        .repo_scope
        .iter()
        .map(|repo| RunStepCommit {
            run_step_id: last.id,
            repo_id: *repo,
            before_hash: before
                .iter()
                .find(|row| row.repo_id == *repo)
                .map_or_else(|| "0".repeat(40), |row| row.before_hash.clone()),
            after_hash: Some("a".repeat(40)),
        })
        .collect();
    assert!(!captured.is_empty(), "the run has a repo to capture");
    fixture
        .store
        .record_commits(StepFence::Lease(probe.owner()), last.id, &captured)
        .await
        .expect("the capture lands under the walk's lease");

    // The crash: the store stops renewing the lease, so the walk is fenced and dropped.
    fixture.store.set_fault(MemFault::RefreshLease, true);
    tokio::time::timeout(Duration::from_secs(600), async {
        while !probe.is_dead_walk(run) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the walk was fenced");
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    fixture.store.set_fault(MemFault::RefreshLease, false);
    assert!(stall.dropped.load(Ordering::SeqCst), "the walk was dropped");
    let id = requested(&fixture, run).await;

    swept(&mut runtime, &fixture).await;
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Cancelled,
        "the cancel, not the recovery, ended the run"
    );
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Applied)]
    );
    let steps = fixture.steps(run).await;
    let crashed = steps
        .iter()
        .find(|step| step.id == last.id)
        .expect("the crashed step");
    assert_eq!(
        crashed.status,
        StepStatus::Cancelled,
        "`cancel_leased` settled it, no recovery finished it"
    );
    assert!(
        !steps
            .iter()
            .any(|step| step.position == last.position && step.status == StepStatus::Done),
        "nothing at the last position is done: {steps:?}"
    );
    assert!(!probe.is_dead_walk(run), "the cancel took the run back");
}

/// MOD-24 D3 versus the poll (B-5, H-16): a sweep and a command poll started in one tick both
/// find the same pending cancel of a free run. The row is applied once, by whichever task
/// takes B-5's guard first; the other waits for it (the sweep) or skips it (the poll), and no
/// recovery overtakes it. Not TDD-red: before D3 the outcome depended on the interleaving, so
/// this pins the guard rather than the fix.
#[tokio::test]
async fn a_sweep_and_a_poll_in_one_tick_apply_one_cancel_once() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime().with_role(Role::Worker);
    let probe = testing::probe(&runtime);
    let id = requested(&fixture, run).await;
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();

    runtime.sweep(&backend, &replies);
    runtime.poll_commands(&backend, &replies, &LiveChats::default());
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Applied)],
        "one row, applied once"
    );
    assert!(fixture.steps(run).await.is_empty(), "nothing recovered");
    assert!(!probe.is_applying(id));
}

/// MOD-24 D3 versus the poll (H-16), the deterministic shape: the poll's `cancel_run` takes
/// B-5's guard and then a walk child on the run before it awaits the run lock, so the run reads
/// live here while the poll holds the row. The sweep must wait for that row instead of
/// skipping it as a walked run's: it stays pending, adopting and stepping nothing, until the
/// guard drops, and the poll's cancel (played here by hand) is what ends the run.
#[tokio::test]
async fn a_sweep_waits_for_a_cancel_the_poll_holds_under_a_walk_child() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime().with_role(Role::Worker);
    let probe = testing::probe(&runtime);
    let id = requested(&fixture, run).await;
    let lapsed = fixture.run(run).await.lease_expires_at;
    // The poll's `cancel_run` between B-5's guard and its run lock.
    let held = probe.hold_applying(id).expect("nobody applies the row yet");
    let walk = probe.walk_child(run);
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();

    runtime.sweep(&backend, &replies);
    let finished = tokio::time::timeout(Duration::from_millis(500), async {
        while !probe.all_tasks_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(finished.is_err(), "the sweep waits for the poll's row");
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running);
    assert_eq!(row.lease_expires_at, lapsed, "nothing adopted the run");
    assert!(fixture.steps(run).await.is_empty(), "nothing stepped it");
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Pending)]
    );

    // The poll applies its cancel and lets go: the run lock, the walk child, then the row.
    fixture
        .store
        .finish_run(run, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the cancel lands");
    assert!(
        fixture
            .store
            .resolve_command(id, RunCommandStatus::Applied, None)
            .await
            .expect("the resolve answers"),
        "the row was pending"
    );
    drop(walk);
    drop(held);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "the sweep ends");
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Applied)]
    );
    assert!(fixture.steps(run).await.is_empty(), "nothing recovered");
    assert!(!probe.is_applying(id));
}

/// B-5's guard, claimed a second time while a task holds it (the sweep's `cancel_run` behind
/// the poll's, MOD-24 D3): the claim answers `None` at once and the holder keeps the row. The
/// claim runs on its own thread, so a claim that never returns (the guard built eagerly and
/// dropped under the set's own lock) fails the case instead of hanging it.
#[tokio::test]
async fn a_second_claim_of_a_held_row_is_refused_and_frees_nothing() {
    let fixture = Fixture::new().await;
    let runtime = fixture.runtime();
    let probe = testing::probe(&runtime);
    let id = RunCommandId::new();
    let held = probe
        .hold_applying(id)
        .expect("the first claim takes the row");
    let second = testing::probe(&runtime);
    let (answer, answered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let refused = second.hold_applying(id).is_none();
        let _ = answer.send((refused, second.is_applying(id)));
    });
    let Ok((refused, still_held)) = answered.recv_timeout(Duration::from_secs(5)) else {
        // The stuck claim holds the set's lock for ever: dropping `held` would block too.
        std::mem::forget(held);
        panic!("a second claim of a held row never answered: B-5's guard deadlocked");
    };
    assert!(refused, "the row is held, so the second claim is refused");
    assert!(still_held, "the refused claim freed nothing");
    drop(held);
    assert!(!probe.is_applying(id), "the holder's drop frees the row");
}

/// MOD-24 D3 (review L4): the sweep's cancels apply to graph runs only. A chat run on this box
/// reads `running` with no lease, so its pending cancel is in `pending_commands`, but the
/// sweep never adopts a chat (D3b): there is no recovery to beat, and the row stays the poll's.
#[tokio::test]
async fn a_sweep_leaves_a_chat_runs_cancel_to_the_poll() {
    let fixture = Fixture::new().await;
    let project = fixture.item(ids::HTUI_ANA_2).await.project_id;
    let chat = ChatRunSpec::mint(project, ids::BOX, ids::USER, None, None);
    fixture
        .store
        .start_chat_run(&chat)
        .await
        .expect("the chat run lands");
    let id = requested(&fixture, chat.run_id).await;
    let mut runtime = fixture.runtime();
    let probe = testing::probe(&runtime);

    swept(&mut runtime, &fixture).await;
    assert_eq!(
        command_states(&fixture, chat.run_id),
        [(id, RunCommandStatus::Pending)],
        "the sweep left the chat's cancel to the poll"
    );
    assert_eq!(fixture.run(chat.run_id).await.status, RunStatus::Running);
    // The engine refuses a chat's cancel anyway; what the kind check spares is the attempt,
    // whose `cancel_run` would have minted the run's lock (pruned only at the next tick).
    assert!(
        !probe.has_lock_entry(chat.run_id),
        "the sweep never tried the chat's cancel"
    );
}

/// MOD-24 D3, regression guard: a run whose lease is live elsewhere is its holder's. Its
/// pending cancel is not in `pending_commands(owner, box)`, and `adopt_runs` skips it too, so
/// the sweep leaves the row `pending`, the run `running`, and walks nothing.
#[tokio::test]
async fn a_sweep_leaves_a_live_leases_cancel_to_its_holder() {
    let fixture = Fixture::new().await;
    let run = walked_by_a_stranger(&fixture, ids::HTUI_ANA_2).await;
    let id = requested(&fixture, run).await;
    let mut runtime = fixture.runtime();

    swept(&mut runtime, &fixture).await;
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Pending)]
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Running);
    assert!(fixture.steps(run).await.is_empty(), "nothing walked");
}

/// MOD-24 D3 (B5, D212): the sweep's cancels honour the live chats the last poll was handed.
/// A free run one of whose steps a live chat drives keeps its pending cancel through the
/// poll that refused it and through the sweep after it.
#[tokio::test]
async fn a_sweep_does_not_cancel_under_a_chat_the_poll_refused() {
    let fixture = Fixture::new().await;
    let agent = scripted_agent(&fixture).await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let step = fixture
        .store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "research".to_owned(),
            agent_id: Some(agent),
            model: Some("sonnet".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step lands");
    let id = requested(&fixture, run).await;
    let mut runtime = fixture.runtime();

    polled_watching(
        &mut runtime,
        &fixture,
        ids::HTUI_ANA_2,
        &LiveChats::of([step.id]),
    )
    .await;
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Pending)],
        "the poll refused it under the chat"
    );
    swept(&mut runtime, &fixture).await;
    assert_eq!(
        command_states(&fixture, run),
        [(id, RunCommandStatus::Pending)],
        "and so did the sweep"
    );
    assert_ne!(fixture.run(run).await.status, RunStatus::Cancelled);
}

/// B-20 with `Preempt::IfLive` (plan D11, D12 step 1): `c` on a `queued` run whose claim this
/// process is making stops that claim first, gracefully, then takes today's path: the run is
/// cancelled from `queued`, with no cancel row and nothing walked.
#[tokio::test]
async fn a_cancel_of_a_queued_run_stops_its_live_claim_first() {
    let fixture = Fixture::new().await;
    let run = queued_by_another(&fixture, ids::HTUI_ANA_2).await;
    let mut runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(60));
    let probe = testing::probe(&runtime);
    // This process's claim of the run, live.
    let claim = probe.walk_child(run);
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: cancel(run),
            },
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred), "{served:?}");
    within("the claim being asked to stop", async {
        while !testing::signalled(&claim) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    drop(claim);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    drop(replies);
    let mut reply = None;
    while let Ok(envelope) = answers.try_recv() {
        if envelope.seq == 1 && !matches!(envelope.reply, StoreReply::RunStream(_)) {
            reply = Some(envelope.reply);
        }
    }
    let reply = reply.expect("the cancel was answered");
    assert!(
        matches!(&reply, StoreReply::Orch(OrchReply::Done(_))),
        "{reply:?}"
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert!(commands_of(&fixture, run).is_empty(), "no cancel row");
    assert!(fixture.steps(run).await.is_empty(), "nothing walked");
}

/// D12 steps 1 and 2 (review L-4): `c` read the run `queued`, but another process on this box
/// claimed it before the queued CAS. The run is no longer queued, so the cancel is durable: one
/// pending row and the `requested` answer, not the engine's raw `LeaseHeld` sentence.
#[tokio::test]
async fn a_cancel_whose_queued_run_is_claimed_meanwhile_is_requested() {
    let fixture = Fixture::new().await;
    let run = queued_by_another(&fixture, ids::HTUI_ANA_2).await;
    let mut runtime = fixture.runtime();
    let probe = testing::probe(&runtime);
    // Hold the run's lock so the cancel parks after its snapshot read, before the CAS.
    let held = probe.try_lock(run).expect("nobody holds it");
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: cancel(run),
            },
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred), "{served:?}");
    within("the cancel waiting for the run's lock", async {
        while probe.live_walks(run) < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    // The box's worker claims the run, for a day.
    let claim = fixture
        .store
        .claim_run(
            run,
            ids::BOX,
            Uuid::now_v7(),
            Utc::now(),
            TimeDelta::days(1),
        )
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    let before = fixture.run(run).await;
    drop(held);

    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    drop(replies);
    let mut reply = None;
    while let Ok(envelope) = answers.try_recv() {
        if envelope.seq == 1 && !matches!(envelope.reply, StoreReply::RunStream(_)) {
            reply = Some(envelope.reply);
        }
    }
    let reply = reply.expect("the cancel was answered");
    assert!(
        matches!(&reply, StoreReply::Failed { request: "cancel_run", message } if message == CANCEL_REQUESTED),
        "{reply:?}"
    );
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| (row.kind, row.status))
            .collect::<Vec<_>>(),
        [(RunCommandKind::Cancel, RunCommandStatus::Pending)],
        "one durable cancel row, left for the claimant"
    );
    let row = fixture.run(run).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Running, before.lease_expires_at),
        "the claimant's run is untouched"
    );
}

/// D11: a command queued for the lock of a run being cancelled gracefully is refused at the
/// cancel's signal, not at the token's drop, so the cancel ends as soon as the walk rests —
/// well inside its grace — and the queued command is answered `PREEMPTED`.
#[tokio::test]
async fn a_command_queued_behind_a_cancelled_walk_leaves_at_the_signal() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let grace = Duration::from_secs(60);
    let runtime = fixture.runtime().with_cancel_grace(grace);
    let probe = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;
    let queued = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: parked.run_step_id,
            answer: GateAnswer::Approved,
        })),
    );
    within("the gate answer queued for the run's lock", async {
        while probe.live_walks(run) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let began = std::time::Instant::now();
    let asked = worker.send(Origin::App, cancel(run));

    assert!(matches!(
        outcome(worker.reply(asked).await),
        CommandOutcome::Cancelled { .. }
    ));
    assert!(
        began.elapsed() < grace / 2,
        "the cancel waited on the queued command: {:?}",
        began.elapsed()
    );
    assert!(
        matches!(worker.reply(queued).await, StoreReply::Failed { ref message, .. } if message == PREEMPTED),
        "the queued command is refused as preempted"
    );
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the walk's own requester is answered once, as preempted"
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
}

/// D13, B-5: a tick while a poll is in flight starts none, and a later tick skips a row a
/// task is still applying — one cancel task, the row applied once.
#[tokio::test]
async fn overlapping_command_polls_run_one_poll() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let id = requested(&fixture, run).await;
    let mut runtime = fixture.runtime();
    let probe = testing::probe(&runtime);
    let held = probe.try_lock(run).expect("nobody holds it");
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();
    let live = LiveChats::default();

    runtime.poll_commands(&backend, &replies, &live);
    runtime.poll_commands(&backend, &replies, &live);
    assert_eq!(
        runtime.tasks_len(),
        1,
        "the second tick found the first poll in flight"
    );
    within("the cancel task taking the row", async {
        while !probe.is_applying(id) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    runtime.poll_commands(&backend, &replies, &live);
    within("the third tick's poll ending", async {
        while probe.unfinished_tasks() > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(
        runtime.tasks_len(),
        2,
        "the blocked cancel and the third poll: the row being applied was skipped"
    );

    drop(held);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [RunCommandStatus::Applied]
    );
}
