//! `dispatch`: collect requests, the dispatch future and `unblock`.

use super::*;

/// MOD-132 M2 P10: `FEAT-3` freed of the fixture's queued `RUN_2` and enqueued on the driven
/// target.
async fn queued_driven(h: &Harness) -> htui_core::model::RunId {
    h.orch
        .store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, h.orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    h.orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests")
}

/// [`queued_driven`], ungated over a primary repo, and walked to its park at `collect`.
async fn parked_driven(h: &Harness) -> htui_core::model::RunId {
    h.repoint(ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never)
        .await;
    h.orch
        .script("review", 1, ScriptedStep::review("approve", "fine"));
    h.orch
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let run = queued_driven(h).await;
    match h.orch.claim(run).await.expect("the driven run is claimed") {
        CommandOutcome::Started { rest, .. } => {
            assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
        }
        other => panic!("`claim` answers `Started`, not {other:?}"),
    }
    run
}

/// The states of `run`'s `run_collect` rows.
async fn collect_states(
    h: &Harness,
    run: htui_core::model::RunId,
) -> Vec<htui_core::model::CollectState> {
    h.orch
        .store
        .run_collects(run)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|row| row.state)
        .collect()
}

/// MOD-132 M2 P10: `Collect` through `dispatch` is the request alone: every waiting repo is
/// `requested` and the answer is `CollectRequested`. The driving box collects
/// (`collect_run`), so no target is asked yet and the run stays parked; a second `Collect`
/// finds nothing left to request.
#[tokio::test]
async fn dispatch_collect_requests_and_leaves_the_collect_to_the_driver() {
    use htui_core::model::CollectState;

    let h = Harness::new().await;
    let run = parked_driven(&h).await;
    assert_eq!(collect_states(&h, run).await, [CollectState::Waiting]);

    let outcome = h
        .dispatch(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await
        .expect("the run waits at collect");

    assert_eq!(outcome, CommandOutcome::CollectRequested { run });
    assert_eq!(collect_states(&h, run).await, [CollectState::Requested]);
    assert!(
        h.orch
            .targets
            .calls()
            .iter()
            .all(|call| matches!(call, crate::fake::TargetCall::Prepare { .. })),
        "nothing is collected yet"
    );
    assert_eq!(
        h.orch
            .store
            .run(run)
            .await
            .expect("MemStore never fails a read")
            .expect("the run is there")
            .status,
        RunStatus::AwaitingApproval
    );
    let again = h
        .dispatch(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await;
    assert_eq!(
        again.map_err(|err| err.to_string()),
        Err(format!(
            "run {run} cannot be collected: {}",
            crate::command::nothing_to_collect()
        ))
    );
}

/// MOD-132 M2 P10: `Collect` of a run that is not parked at `collect` is `NotCollecting`, and
/// writes nothing.
#[tokio::test]
async fn dispatch_collect_of_a_queued_run_is_not_collecting() {
    let h = Harness::new().await;
    let run = queued_driven(&h).await;

    let refused = h
        .dispatch(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await;

    assert!(
        matches!(
            &refused,
            Err(EngineError::NotCollecting { run: id, why })
                if *id == run && *why == crate::command::not_waiting_to_collect(RunStatus::Queued)
        ),
        "{refused:?}"
    );
    assert!(collect_states(&h, run).await.is_empty());
}

/// Blueprint D204 (R-52, H-3): milestone 6 spawns engine futures onto tokio tasks, so the
/// entries a task awaits are `Send` over the worker's own part shapes — `dyn Isolator`,
/// `dyn Verifier` and `dyn Clock`. A compile-time check: nothing is polled.
#[tokio::test]
async fn a_dispatch_future_is_send() {
    fn assert_send<F: Send>(_: &F) {}

    let orch = FakeOrchestrator::demo();
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let parts = super::super::fake_parts(&orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    let isolator: &dyn crate::isolate::Isolator = &orch.isolator;
    let verifier: &dyn crate::verify::Verifier = &orch.verifier;
    let clock: &dyn crate::isolate::Clock = &orch.clock;
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: parts.store,
        graphs: parts.graphs,
        isolator,
        verifier,
        clock,
        selector: parts.selector,
        sink: &NoSink,
        driver: parts.driver,
        policy: &super::super::ask_policy,
        control: &super::super::never_cancelled,
        scrubber: parts.scrubber,
        secrets: parts.secrets,
        app: parts.app,
        box_profile: parts.box_profile,
        box_id: parts.box_id,
        owner: parts.owner,
        dead_walks: parts.dead_walks,
        user: parts.user,
        tails: super::super::Tails::Walk,
        tools: None,
        targets: None,
        components: None,
    });

    assert_send(&engine.dispatch(Command::CancelRun { run: ids::RUN_2 }));
    assert_send(&engine.resume(ids::RUN_2));
    assert_send(&engine.sweep_fenced(&Held(Vec::new())));
}

/// MOD-133 M2 E6: `Unblock` over a `done` run whose landing was refused retries it: the
/// refused record goes back to `pending` with its refusal cleared, the item is noted, and
/// nothing is landed by the command itself. A stale press (the record already moved) answers
/// `NotBlocked` with `nothing_is_refused` and writes no note.
#[tokio::test]
async fn unblock_retries_a_refused_landing_and_answers_a_stale_press() {
    use htui_core::model::{IntegrateMode, IntegrationState, LandOutcome, RepoPatch};

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never)
        .await;
    harness
        .orch
        .script("review", 1, ScriptedStep::review("approve", "fine"));
    let repo = RepoId::new();
    let row = harness
        .orch
        .store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: Some("https://forge.example/o/htui.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let moved = harness
        .orch
        .store
        .update_repo(
            repo,
            row.updated_at,
            RepoPatch {
                integrate: Some(Some(IntegrateMode::Push)),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(moved, CasOutcome::Applied(_)), "{moved:?}");
    let reason = "non_fast_forward: main on the remote has moved; merge it locally, then retry";
    harness.orch.isolator.script_land(LandOutcome::Refused {
        reason: reason.to_owned(),
    });
    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: Some(vec![repo]),
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(rest.run, RunStatus::Done);
    let records = async || {
        harness
            .orch
            .store
            .integrations(run)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|record| (record.state, record.refusal))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        records().await,
        [(IntegrationState::Refused, Some(reason.to_owned()))]
    );
    let notes = async || {
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .filter(|body| body.starts_with("unblocked"))
            .collect::<Vec<_>>()
    };

    harness_engine!(harness.orch, engine);
    assert_eq!(
        engine
            .unblock_case(ids::HTUI_FEAT_3)
            .await
            .expect("a refused landing is unblocked"),
        crate::command::UnblockCase::RetryLanding(run)
    );
    let outcome = harness
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect("the landing is retried");
    assert!(
        matches!(
            outcome,
            CommandOutcome::Unblocked {
                case: crate::command::UnblockCase::RetryLanding(id),
                rest: None,
                ..
            } if id == run
        ),
        "{outcome:?}"
    );
    assert_eq!(
        records().await,
        [(IntegrationState::Pending, None)],
        "the refusal is cleared, and the record waits for a land pass"
    );
    assert_eq!(
        harness.orch.isolator.land_requests().len(),
        1,
        "the command lands nothing itself"
    );
    let id = run.to_string();
    let expected = [format!(
        "unblocked: retrying the landing of 1 repo(s) of run {}",
        &id[id.len() - 8..]
    )];
    assert_eq!(notes().await, expected);

    // A stale press: the record moved between the case and the write.
    let refused = engine
        .retry_landing(ids::HTUI_FEAT_3, run)
        .await
        .expect_err("nothing is refused any more");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::Done, why, .. } if *why == crate::command::nothing_is_refused()),
        "{refused}"
    );
    assert_eq!(notes().await, expected, "a stale press writes no note");
    let refused = engine
        .unblock_case(ids::HTUI_FEAT_3)
        .await
        .expect_err("a pending landing is not held");
    assert!(
        matches!(&refused, EngineError::NotBlocked { why, .. } if *why == crate::command::nothing_is_blocked()),
        "{refused}"
    );
}

/// MOD-4 plan D161's read-only half: the item and its runs, each live one with its cursor
/// (MOD-144, PD9: a finished or cancelled one names the state).
#[tokio::test]
async fn unblock_case_reads_the_item_and_its_runs() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness_engine!(harness.orch, engine);
    let refused = engine
        .unblock_case(ids::HTUI_FEAT_3)
        .await
        .expect_err("an open item");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::Open, why, .. } if *why == crate::command::nothing_is_blocked()),
        "{refused}"
    );

    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let refused = engine
        .unblock_case(ids::HTUI_FEAT_3)
        .await
        .expect_err("a real gate is answered, not unblocked");
    assert!(
        matches!(&refused, EngineError::NotBlocked { why, .. } if *why == crate::command::run_waits_at_a_gate(run)),
        "{refused}"
    );
}
