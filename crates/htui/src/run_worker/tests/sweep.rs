//! The `sweep` topic of `tests`.
#![cfg(test)]

use super::*;

/// D158: the startup sweep adopts every stranded run and resumes each on its own task, so one
/// run's session never waits on another's.
#[tokio::test]
async fn the_sweep_resumes_each_adopted_run_on_its_own_task() {
    let fixture = Fixture::new().await;
    let first = stranded(&fixture, ids::HTUI_ANA_2).await;
    let second = stranded(&fixture, ids::AGY_FEAT_1).await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let _worker = Worker::spawn(&fixture.store, fixture.runtime());

    within("one resumed session starting", stall.reached.notified()).await;
    within("the other run resting while the first stalls", async {
        loop {
            let rested = [first, second].len()
                - [fixture.run(first).await, fixture.run(second).await]
                    .iter()
                    .filter(|row| row.status == RunStatus::Running)
                    .count();
            if rested == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    stall.release.notify_one();
    rests_at(&fixture, first, RunStatus::AwaitingApproval).await;
    rests_at(&fixture, second, RunStatus::AwaitingApproval).await;
}

/// D189: a sweep leaves a run a command of this process holds alone — its lease renewed to
/// this owner by the adoption, and the run left to the holder.
#[tokio::test]
async fn a_sweep_skips_a_run_a_command_holds() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let mut runtime = fixture.runtime();
    let held = testing::probe(&runtime)
        .try_lock(run)
        .expect("nobody holds it");
    let (replies, _answers) = mpsc::unbounded_channel();

    runtime.sweep(&Backend::memory(fixture.store.clone()), &replies);
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "not recovered");
    assert!(fixture.steps(run).await.is_empty(), "nothing walked");
    assert!(
        row.lease_expires_at.is_some_and(|until| until > Utc::now()),
        "the adoption leased it to this owner: {:?}",
        row.lease_expires_at
    );
    assert!(
        testing::probe(&runtime).is_dead_walk(run),
        "and the next free sweep gives it back"
    );
    drop(held);
}

/// R-12, D158: a walk task that panics is marked dead, answered once with the sentence, and
/// the next sweep releases and adopts its run, which a healthy session then rests.
#[tokio::test]
async fn a_panicked_walk_is_adopted_by_the_next_sweep() {
    let fixture = Fixture::new().await;
    fixture.sessions.push(Play::Panic);
    let mut worker = Worker::spawn(
        &fixture.store,
        fixture
            .runtime()
            .with_sweep_every(Duration::from_millis(100)),
    );

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == WALK_PANICKED),
        "the panicked task's request is answered"
    );
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    rests_at(&fixture, run, RunStatus::AwaitingApproval).await;
}

/// The sweep an hour away: whatever a case sees swept after the startup sweep was a wake.
const AN_HOUR: Duration = Duration::from_secs(3600);

/// MOD-12 D8, resume half (blueprint §C.5, deviation 8): with the sweep an hour away, the
/// queued ANA-2 is admitted under the batch `ResumeQueue` opened, at once: the loop sweeps
/// after serving the resume, and the sweep admits (T4's `sweep_once`).
#[tokio::test]
async fn resuming_the_queue_sweeps_at_once() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime().with_sweep_every(AN_HOUR));
    fixture
        .store
        .queue_item(
            ids::HTUI_ANA_2,
            ids::BOX,
            None,
            ids::USER,
            Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
        )
        .await
        .expect("the item is queued");

    let resume = worker.send(
        Origin::App,
        StoreRequest::ResumeQueue {
            expect_paused: true,
        },
    );
    let batch = match worker.reply(resume).await {
        StoreReply::QueueWritten {
            write: QueueWrite::Resumed { already: false },
            view,
        } => view.open_batch.expect("the resume opened a batch"),
        other => panic!("a resume of a paused box answers `Resumed`: {other:?}"),
    };
    within("ANA-2's auto run admitted under the batch", async {
        loop {
            let admitted = fixture.store.batch_runs(batch).await.expect("the read");
            let runs = fixture.store.runs(ids::HTUI_ANA_2).await.expect("the read");
            if runs.iter().any(|run| {
                run.mode == RunMode::Auto && admitted.iter().any(|(id, _)| *id == run.id)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

/// MOD-12 D8, the wake itself, which holds before the runner admits anything: with the sweep
/// an hour away, the only sweep that can adopt a run whose lease lapses after the startup
/// sweep is the one a served `ResumeQueue` asks for.
#[tokio::test]
async fn a_resume_wakes_the_sweep() {
    let fixture = Fixture::new().await;
    let lease = TimeDelta::milliseconds(300);
    let run = queued_by_another(&fixture, ids::HTUI_ANA_2).await;
    let claim = fixture
        .store
        .claim_run(run, ids::BOX, Uuid::now_v7(), Utc::now(), lease)
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime().with_sweep_every(AN_HOUR));

    // Past the lease, and past the startup sweep, which found it held.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Running,
        "nothing adopted it while it was leased"
    );
    let resume = worker.send(
        Origin::App,
        StoreRequest::ResumeQueue {
            expect_paused: true,
        },
    );
    assert!(
        matches!(
            worker.reply(resume).await,
            StoreReply::QueueWritten {
                write: QueueWrite::Resumed { already: false },
                ..
            }
        ),
        "the resume is answered"
    );
    rests_at(&fixture, run, RunStatus::AwaitingApproval).await;
}

/// MOD-23 re-review Low-1: a step admitted while its agent was on, still `pending` when the
/// agent is switched off on this box, is not driven on it: `Kit::driver` answers the switch's
/// refusal, so the step and the run fail as for any driver that refuses to start, with the
/// switch's sentence, and the agent is never built.
///
/// The step is written by hand under a stranded run: a walk that admitted it and died before
/// driving it, which the startup sweep adopts and walks from the step's own `agent_id`.
#[tokio::test]
async fn a_pending_step_on_a_row_switched_off_since_admission_is_refused_unspawned() {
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
        .expect("the admitted step lands");
    fixture
        .store
        .set_agent_box_enabled(agent, ids::BOX, false)
        .await
        .expect("the switch lands");
    // A build pops this, so a queue still holding it is a driver never built.
    fixture.sessions.push(Play::Done);

    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    rests_at(&fixture, run, RunStatus::Failed).await;

    let sentence = "agent `scripted` is switched off on this box; Settings > Agents, t switches \
                        it on";
    assert_eq!(
        fixture.run(run).await.failure,
        Some(format!("agent spawn failed: {sentence}")),
        "the run fails with the switch's sentence"
    );
    // MOD-164 D11: the failing run ends with its capture row (a stage row, skipped with no
    // light model), which is not an admission.
    let steps: Vec<_> = fixture
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.role != StepRole::Stage)
        .collect();
    assert_eq!(steps.len(), 1, "nothing else was admitted: {steps:?}");
    assert_eq!(steps[0].id, step.id);
    assert_eq!(
        steps[0].status,
        StepStatus::Failed,
        "the step is failed, not lost"
    );
    assert_eq!(
        fixture.sessions.0.lock().expect("the queue").len(),
        1,
        "the switched-off agent was never built"
    );

    // A failed run is terminal: switching the agent back on does not resume it, and a retry of
    // its step is refused. The item takes a fresh run.
    fixture
        .store
        .set_agent_box_enabled(agent, ids::BOX, true)
        .await
        .expect("the switch lands");
    let retry = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::RetryStep {
            run,
            step: step.id,
        })),
    );
    assert!(
        matches!(
            worker.reply(retry).await,
            StoreReply::Failed {
                request: "retry_step",
                ..
            }
        ),
        "a terminal run takes no retry"
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Failed);
    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    assert!(
        matches!(
            outcome(worker.reply(start).await),
            CommandOutcome::Started { .. }
        ),
        "the item starts a fresh run on the agent switched back on"
    );
}

/// Blueprint §8.9: `settle` aborts a task that outlived its limit — the walk itself, not only
/// its supervisor — so the stuck session is dropped and the run's lock is free again.
#[tokio::test]
async fn settle_aborts_the_walk_of_a_stuck_task() {
    let fixture = Fixture::new().await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut runtime = fixture.runtime();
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
    assert!(matches!(served, RunServed::Deferred));
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;

    assert_eq!(runtime.settle(Duration::from_millis(100)).await, [run]);
    within("the stuck walk being dropped", async {
        while !stall.dropped.load(Ordering::SeqCst)
            || testing::probe(&runtime).try_lock(run).is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

/// The UI is gone: a command spawned just before `shutdown` walks nothing once it runs — it
/// is refused before it enqueues — and a sweep asked for after it spawns nothing.
#[tokio::test]
async fn a_command_that_outlives_shutdown_walks_nothing() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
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
    assert!(matches!(served, RunServed::Deferred));

    runtime.shutdown(Duration::from_secs(1)).await;
    let answer = answers.try_recv().expect("the start is answered");
    assert!(
        matches!(&answer.reply, StoreReply::Failed { request: "start_run", message } if message == PREEMPTED),
        "{:?}",
        answer.reply
    );
    assert!(
        fixture
            .store
            .runs(ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
            .is_empty(),
        "nothing was enqueued"
    );

    runtime.sweep(&backend, &replies);
    assert_eq!(runtime.tasks_len(), 0, "a closed runtime sweeps nothing");
}

/// D214 (review L5): every sweep tick prunes, in one pass, the finished task handles, the
/// parents of runs no task works on, and the locks nobody holds or waits for. A parent a task
/// still works under and a held lock stay.
#[tokio::test]
async fn a_sweep_prunes_finished_tasks_idle_parents_and_free_locks() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();
    let envelope = |seq: u64, request: StoreRequest| RequestEnvelope {
        seq,
        origin: Origin::App,
        request,
    };
    runtime
        .serve(
            &backend,
            &replies,
            &envelope(1, start_run(ids::HTUI_ANA_2)),
            &LiveChats::default(),
        )
        .await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    runtime
        .serve(
            &backend,
            &replies,
            &envelope(
                2,
                StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run })),
            ),
            &LiveChats::default(),
        )
        .await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    let probe = testing::probe(&runtime);
    assert!(probe.has_parent(run), "the run's parent outlived its tasks");
    assert!(probe.has_lock_entry(run), "and so did its lock");
    let other = RunId::new();
    let held = probe.try_lock(other).expect("nobody holds it");
    let walking = probe.walk_child(other);

    runtime.sweep(&backend, &replies);
    within("the first sweep ending", async {
        while !probe.all_tasks_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    runtime.sweep(&backend, &replies);

    assert_eq!(
        runtime.tasks_len(),
        1,
        "the finished sweep's handle was pruned; the new one is tracked"
    );
    assert!(!probe.has_parent(run), "the idle parent was pruned");
    assert!(probe.has_parent(other), "a live one stays");
    assert!(!probe.has_lock_entry(run), "the free lock was pruned");
    assert!(probe.has_lock_entry(other), "a held one stays");
    drop((held, walking));
}

/// `shutdown` gives every task one shared window of `2 × grace`, not one each: the chats are
/// cancelled beside it inside the same bounded quit (`docs/ANA-4.md` §11 criterion 11).
#[tokio::test(start_paused = true)]
async fn shutdown_gives_every_task_one_shared_window() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let (replies, _answers) = mpsc::unbounded_channel();
    let ctx = testing::probe(&runtime).task_ctx(
        Backend::memory(fixture.store.clone()),
        TuiReplies(replies),
        "stuck",
    );
    for _ in 0..3 {
        testing::spawn_supervised(testing::unaddressed(&ctx, "stuck"), std::future::pending());
    }

    let grace = Duration::from_secs(2);
    let began = tokio::time::Instant::now();
    runtime.shutdown(grace).await;
    assert!(
        began.elapsed() <= grace * 2,
        "three stuck tasks share one window: {:?}",
        began.elapsed()
    );
    assert_eq!(runtime.tasks_len(), 0);
}

/// D158: a resume that cannot read its parts leaves its run to the next sweep — the run joins
/// the dead walks, whose pre-pass gives the adopted lease back — and the refusal is published
/// for the run's item.
#[tokio::test]
async fn a_resume_that_cannot_read_its_parts_leaves_the_run_to_the_next_sweep() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    // A scratch root under a regular file cannot be created, so the production isolator,
    // and with it every part the resume reads, is refused.
    let scratch = tempfile::NamedTempFile::new().expect("a regular file");
    let runtime: RunRuntime = RunRuntime::new(fixture.factory())
        .with_clock(Arc::new(TokioClock::new()))
        .with_scratch_root(scratch.path().join("trees"));
    let (replies, mut answers) = mpsc::unbounded_channel();
    let backlog = Origin::Tab(TabId("backlog"));
    let probe = testing::probe(&runtime);
    probe.wire(&TuiReplies(replies.clone()));
    probe.subscribe(
        crate::agent_worker::ReplyAddr {
            seq: 3,
            origin: backlog.clone(),
        },
        ids::HTUI_ANA_2,
    );
    let ctx = probe.task_ctx(
        Backend::memory(fixture.store.clone()),
        TuiReplies(replies),
        "resume",
    );

    testing::resumed(ctx, run).await;
    assert!(
        probe.is_dead_walk(run),
        "the next sweep gives the adopted lease back"
    );
    let frame = answers.try_recv().expect("the refusal is published");
    assert_eq!((&frame.origin, frame.seq), (&backlog, 3));
    assert!(
        matches!(&frame.reply, StoreReply::RunStream(super::super::RunFrame { item, run: Some(of), kind: FrameKind::Error(_) })
            if *item == ids::HTUI_ANA_2 && *of == run),
        "{:?}",
        frame.reply
    );
    assert_eq!(
        runtime.isolator_builds(),
        0,
        "the isolator was refused, not built"
    );
}

/// M5 D84: only a run read to be resting triggers the claim retry. A status read that fails —
/// the store is gone — retries nothing, so a queued run does not keep retrying itself for the
/// whole outage.
#[tokio::test]
async fn a_failed_status_read_retries_no_claim() {
    let root = tempfile::tempdir().expect("a throwaway mirror root");
    let cache = CacheStore::open(root.path(), "run-worker-retry", PgStore::schema_version())
        .await
        .expect("the mirror opens");
    cache.close().await;
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };
    let ended = RunId::new();
    assert!(backend.run(ended).await.is_err(), "every read fails");

    let fixture = Fixture::new().await;
    let runtime = fixture.runtime();
    let (replies, _answers) = mpsc::unbounded_channel();
    let probe = testing::probe(&runtime);
    let ctx = probe.task_ctx(backend, TuiReplies(replies), "walk");
    testing::set_task_run(&ctx, ended);
    let waiting = RunId::new();
    probe.queue(Utc::now(), waiting);

    testing::retry_claims(&ctx).await;
    assert_eq!(runtime.tasks_len(), 0, "no retry was spawned");
    assert!(
        probe.queued().iter().any(|(_, run)| *run == waiting),
        "the run still waits"
    );
}

/// M5 D84: a run whose claim was refused waits, and is claimed again once a walk of this
/// process rests.
#[tokio::test]
async fn a_refused_claim_is_retried_when_a_walk_rests() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (first, _) = parked(&fixture, &mut worker).await;

    let start = worker.send(Origin::App, start_run(ids::HTUI_CLEAN_1));
    let StoreReply::Failed { message, .. } = worker.reply(start).await else {
        panic!("the second claim is refused");
    };
    assert!(
        message.contains("overlaps run"),
        "both runs scope the primary repo: {message}"
    );
    let second = only_run(&fixture.store, ids::HTUI_CLEAN_1).await;
    assert_eq!(fixture.run(second).await.status, RunStatus::Queued);

    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run: first })),
    );
    outcome(worker.reply(cancel).await);
    rests_at(&fixture, second, RunStatus::AwaitingApproval).await;
}

/// M5 D84, blueprint §8.6: queued runs are claimed again in `queued_at` order — a later run
/// is not claimed while an earlier one's claim is undecided, so the earlier run gets the scope
/// a rested walk freed.
#[tokio::test]
async fn queued_runs_are_claimed_again_in_queued_at_order() {
    let fixture = Fixture::new().await;
    let runtime = fixture.runtime();
    let shared = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let (first, _) = parked(&fixture, &mut worker).await;
    // A third item of the project that may start a run.
    assert!(
        fixture
            .store
            .transition(ids::HTUI_FEAT_2, Status::Blocked, Status::Open)
            .await
            .expect("the reopen answers")
    );
    let mut queued = Vec::new();
    for item in [ids::HTUI_CLEAN_1, ids::HTUI_FEAT_2] {
        let start = worker.send(Origin::App, start_run(item));
        let StoreReply::Failed { message, .. } = worker.reply(start).await else {
            panic!("the claim is refused");
        };
        assert!(message.contains("overlaps run"), "{message}");
        queued.push(only_run(&fixture.store, item).await);
    }
    let [earlier, later] = queued[..] else {
        unreachable!("two starts")
    };
    let held = within("both runs waiting, the earlier one unheld", async {
        loop {
            let waiting = shared
                .queued()
                .iter()
                .filter(|(_, run)| *run == earlier || *run == later)
                .count();
            if waiting == 2
                && let Some(held) = shared.try_lock(earlier)
            {
                break held;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;

    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run: first })),
    );
    outcome(worker.reply(cancel).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fixture.run(later).await.status,
        RunStatus::Queued,
        "the later run waits for the earlier one's claim"
    );

    drop(held);
    rests_at(&fixture, earlier, RunStatus::AwaitingApproval).await;
    assert_eq!(
        fixture.run(later).await.status,
        RunStatus::Queued,
        "and the earlier run's scope refuses it"
    );
}

/// `SetDsn` (MOD-15 D11 step 6): a walk belongs to the server it was claimed on, so a switch
/// preempts it — the lease goes back to that server through `abandoned` — and the claim
/// queue, the old server's runs, is forgotten.
#[tokio::test]
async fn a_server_switch_preempts_every_walk_and_forgets_the_queue() {
    let fixture = Fixture::new().await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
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
    assert!(matches!(served, RunServed::Deferred));
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    testing::probe(&runtime).queue(Utc::now(), RunId::new());

    runtime.forget_server();
    let answer = within("the old walk stopping", answers.recv())
        .await
        .expect("the runtime answers");
    assert!(
        matches!(&answer.reply, StoreReply::Failed { message, .. } if message == PREEMPTED),
        "{:?}",
        answer.reply
    );
    assert!(
        stall.dropped.load(Ordering::SeqCst),
        "the session was dropped"
    );
    assert!(
        fixture
            .run(run)
            .await
            .lease_expires_at
            .is_some_and(|until| until <= Utc::now()),
        "the lease went back to the server the walk was claimed on"
    );
    assert!(
        testing::probe(&runtime).queued().is_empty(),
        "the old server's queued runs are forgotten"
    );
}

/// A server switch forgets the production isolator, built from the old server's repo map and
/// box: the new server's first command builds its own.
#[tokio::test]
async fn a_server_switch_rebuilds_the_isolator() {
    let fixture = Fixture::new().await;
    let scratch = tempfile::tempdir().expect("a scratch root");
    let mut runtime = RunRuntime::new(fixture.factory())
        .with_clock(Arc::new(TokioClock::new()))
        .with_scratch_root(scratch.path().to_path_buf());
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();

    for (seq, item) in [(1, ids::HTUI_ANA_2), (2, ids::AGY_FEAT_1)] {
        runtime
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
        assert!(runtime.settle(PATIENCE).await.is_empty());
        runtime.forget_server();
    }
    assert_eq!(runtime.isolator_builds(), 2);
}
