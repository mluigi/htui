//! The `offline` topic of `tests`.
#![cfg(test)]

use super::*;

/// D174, PRD `:197`: off the server every command is refused with MOD-25's one sentence and
/// nothing is spawned, while the stream and the verdicts still answer from the mirror.
#[tokio::test]
async fn an_offline_backend_refuses_every_orch_request_with_one_sentence() {
    let root = tempfile::tempdir().expect("a throwaway mirror root");
    let cache = CacheStore::open(root.path(), "run-worker-offline", PgStore::schema_version())
        .await
        .expect("the mirror opens");
    htui_store::testkit::seed_mirror(&cache, &htui_core::fixtures::demo_data())
        .await
        .expect("the mirror is seeded");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let (replies, mut answers) = mpsc::unbounded_channel();
    let serve = async |runtime: &mut RunRuntime, seq: u64, request: StoreRequest| {
        runtime
            .serve(
                &backend,
                &replies,
                &RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request,
                },
                &LiveChats::default(),
            )
            .await
    };

    for (seq, request) in (1..).zip(every_orch_request()) {
        let name = request.name();
        let served = serve(&mut runtime, seq, StoreRequest::Orch(request)).await;
        assert!(
            matches!(&served, RunServed::Reply(RunReply::Failed { request, message })
                if *request == name && message == DATABASE_UNREACHABLE),
            "{served:?}"
        );
    }
    assert_eq!(runtime.tasks_len(), 0, "nothing was spawned");
    assert_eq!(runtime.isolator_builds(), 0, "and nothing was built");

    let served = serve(
        &mut runtime,
        20,
        StoreRequest::RunStream {
            item: ids::HTUI_FEAT_1,
        },
    )
    .await;
    assert!(matches!(
        served,
        RunServed::Reply(RunReply::Frame(super::super::RunFrame {
            kind: FrameKind::Subscribed,
            ..
        }))
    ));

    let served = serve(&mut runtime, 21, StoreRequest::RunActions(ids::HTUI_FEAT_1)).await;
    assert!(matches!(served, RunServed::Deferred), "{served:?}");
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let answer = answers.try_recv().expect("the verdicts are answered");
    assert_eq!(answer.seq, 21);
    let StoreReply::RunActions(actions) = answer.reply else {
        panic!("the verdicts are read from the mirror: {:?}", answer.reply);
    };
    let offline = Err(DATABASE_UNREACHABLE.to_owned());
    assert_eq!(actions.item, ids::HTUI_FEAT_1);
    assert_eq!(
        (&actions.run, &actions.unblock, &actions.close_out),
        (&offline, &offline, &offline)
    );
    for verdict in actions.runs.values() {
        assert_eq!((&verdict.cancel, &verdict.cleanup), (&offline, &offline));
    }
    for verdict in actions.steps.values() {
        for enabled in [
            &verdict.approve,
            &verdict.reject,
            &verdict.retry,
            &verdict.promote,
            &verdict.accept,
            &verdict.select,
        ] {
            assert_eq!(enabled, &offline);
        }
    }
    cache.close().await;
}

/// D175 (criterion 19 re-scoped): a store that stops answering lease refreshes fences the walk
/// — its run joins the dead walks with a `LeaseLost` frame — and once the store answers again
/// the next sweep adopts it and a second attempt rests it.
#[tokio::test(start_paused = true)]
async fn a_store_outage_fences_the_walk_and_the_sweep_adopts_it_after() {
    let fixture = Fixture::new().await;
    fixture
        .store
        .set_app_setting("lease_ttl_seconds", json!(30));
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let runtime = fixture.runtime();
    let shared = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let backlog = Origin::Tab(TabId("backlog"));
    worker.send_at(
        backlog,
        1,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    fixture.store.set_fault(MemFault::RefreshLease, true);

    let StoreReply::Failed { message, .. } = worker
        .envelope_within(start, Duration::from_secs(600))
        .await
        .reply
    else {
        panic!("a fenced walk is refused");
    };
    fixture.store.set_fault(MemFault::RefreshLease, false);
    assert!(message.contains("lease"), "{message}");
    assert!(shared.is_dead_walk(run), "the run is a dead walk");
    assert!(
        frames(&mut worker).iter().any(
            |(_, _, frame)| matches!(&frame.kind, FrameKind::Error(sentence) if *sentence == message)
        ),
        "the fence is published"
    );
    assert!(stall.dropped.load(Ordering::SeqCst), "the walk was dropped");

    rests_within(
        &fixture,
        run,
        RunStatus::AwaitingApproval,
        Duration::from_secs(600),
    )
    .await;
    assert_eq!(
        step_at(&fixture, run, 0).await.attempt,
        2,
        "the adopted run walked a second attempt"
    );
    assert!(!shared.is_dead_walk(run));
}

/// MOD-37 M4 D3 (R-46): the store loop's `Online → Offline` swap preempts the walk at once,
/// where the lease fence alone waits out `ttl - refresh`. Its release fails, the server being
/// gone, so the run joins the dead walks and the next sweep adopts it for a second attempt.
#[tokio::test(start_paused = true)]
async fn an_offline_swap_preempts_the_walk_and_the_sweep_adopts_it() {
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
    // The server is gone: the preempted walk cannot give its lease back.
    fixture.store.set_fault(MemFault::ReleaseLease, true);

    let t0 = tokio::time::Instant::now();
    runtime.preempt_walks();
    let answer = within("the walk stopping", answers.recv())
        .await
        .expect("the runtime answers");
    assert!(
        matches!(&answer.reply, StoreReply::Failed { message, .. } if message == PREEMPTED),
        "{:?}",
        answer.reply
    );
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "at once, not at the lease fence: {:?}",
        t0.elapsed()
    );
    assert!(
        stall.dropped.load(Ordering::SeqCst),
        "the session was dropped"
    );
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    assert!(
        testing::probe(&runtime).is_dead_walk(run),
        "a release that failed offline leaves a dead walk"
    );

    fixture.store.set_fault(MemFault::ReleaseLease, false);
    swept(&mut runtime, &fixture).await;
    rests_at(&fixture, run, RunStatus::AwaitingApproval).await;
    assert_eq!(
        step_at(&fixture, run, 0).await.attempt,
        2,
        "the adopted run walked a second attempt"
    );
    assert!(!testing::probe(&runtime).is_dead_walk(run));
}

/// MOD-37 M4 D3: unlike [`RunRuntime::forget_server`], the offline swap keeps the server: the
/// claim queue stays, and the next command builds no new isolator. A walk's child token held
/// across each `preempt_walks` makes it a real preempt (review L6): the walk goes, the
/// isolator stays.
#[tokio::test]
async fn an_offline_swap_keeps_the_server() {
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
        let walked = RunId::new();
        let _walk = testing::probe(&runtime).walk_child(walked);
        assert!(testing::probe(&runtime).has_parent(walked));
        runtime.preempt_walks();
        assert!(
            !testing::probe(&runtime).has_parent(walked),
            "the swap preempted the live walk"
        );
    }
    assert_eq!(
        runtime.isolator_builds(),
        1,
        "the same server's isolator serves the second command"
    );

    let queued = RunId::new();
    let queued_at = Utc::now();
    testing::probe(&runtime).queue(queued_at, queued);
    runtime.preempt_walks();
    assert!(
        testing::probe(&runtime)
            .queued()
            .contains(&(queued_at, queued)),
        "the claim queue is kept"
    );
}
