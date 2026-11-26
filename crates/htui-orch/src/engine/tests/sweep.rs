//! The sweep: recovering the runs a crash left running, and the sink's started and done calls.

use super::*;

/// R-40: the sink hears `started` after the `pending -> running` move and before the session's
/// `after_done`, once per step that goes live.
#[tokio::test]
async fn a_sink_hears_started_before_after_done_for_each_step_that_goes_live() {
    /// The harness's own sink, with a log of what it was told and in which order.
    struct Recording<'o>(&'o FakeOrchestrator, std::sync::Mutex<Vec<&'static str>>);
    impl super::super::SessionSink for Recording<'_> {
        fn started(
            &self,
            _item: htui_core::model::ItemId,
            _run: htui_core::model::RunId,
            _step: StepId,
        ) {
            self.1.lock().expect("the log").push("started");
        }

        async fn after_done(
            &self,
            item: htui_core::model::ItemId,
            step: &htui_core::model::RunStep,
            phase: &SnapshotPhase,
            key: &SessionKey<'_>,
            done: &htui_agent::event::DoneEvent,
        ) -> Result<(), htui_core::store::StoreError> {
            self.1.lock().expect("the log").push("after_done");
            super::super::SessionSink::after_done(self.0, item, step, phase, key, done).await
        }
    }

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            phase.gate = Gate::Never;
        })
        .await;
    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    let recording = Recording(&harness.orch, std::sync::Mutex::new(Vec::new()));
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: parts.store,
        graphs: parts.graphs,
        isolator: parts.isolator,
        verifier: parts.verifier,
        clock: parts.clock,
        selector: parts.selector,
        sink: &recording,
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

    engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk rests");
    // The walk runs every step of the graph; each one is a `started` then its `after_done`.
    let log = recording.1.lock().expect("the log").clone();
    assert!(!log.is_empty(), "the walk ran a step");
    for pair in log.chunks(2) {
        assert_eq!(pair, ["started", "after_done"], "in {log:?}");
    }
}

/// Blueprint A-4: one adopted run whose recovery fails is [`super::Next::Error`] with the
/// error's text, a note on its item and its lease released, and the sweep still recovers the
/// run after it. The failure is a `running` step at a position the snapshot does not name.
#[tokio::test]
async fn a_run_the_sweep_cannot_recover_is_an_error_and_the_sweep_goes_on() {
    let harness = Harness::new().await;
    let (broken, _) = started(&harness).await;
    harness.orch.clock.advance(TimeDelta::seconds(1));
    let CommandOutcome::Started { run: parked, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("no repo, so nothing overlaps")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let now = harness.orch.clock.now();
    for run in [broken, parked] {
        assert!(
            harness
                .orch
                .store
                .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
                .await
                .expect("MemStore takes the move"),
            "a crash between `gate::park`'s writes, by hand"
        );
    }
    let ghost = harness
        .orch
        .store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: broken,
            position: 99,
            attempt: 1,
            fanout_index: 0,
            phase_name: "ghost".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("MemStore creates the step");
    assert!(
        harness
            .orch
            .store
            .transition_step(ghost.id, StepStatus::Pending, StepStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );

    let other = Harness {
        orch: harness.orch.restarted(),
    };
    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption itself succeeds");
    assert_eq!(
        adopted.iter().map(|row| row.run).collect::<Vec<_>>(),
        [broken, parked],
        "`queued_at` order, and the failure did not stop the sweep"
    );
    let super::super::Next::Error(error) = &adopted[0].next else {
        panic!("the broken run is an error, not {:?}", adopted[0].next);
    };
    assert!(error.contains("no phase at position 99"), "{error}");
    assert!(
        matches!(
            adopted[1].next,
            super::super::Next::Parked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "plan D96 completed the second run's park: {:?}",
        adopted[1].next
    );
    let notes = other
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let expected = format!("sweep could not recover run {broken}: {error}");
    assert!(
        notes.iter().any(|note| note.body == expected),
        "{expected}\n{notes:?}"
    );
    assert_eq!(
        other.orch.run(broken).await.lease_expires_at,
        Some(other.orch.clock.now()),
        "the lease is released, so another process adopts the run at once"
    );
}

/// Two runs a second process's sweep adopts, and a stranger who takes both leases while the
/// sweep is inside the first: `first` is `running` with `prd` approved and never merged (its
/// frontier reconcile stalls on the restarted isolator), `second` is `running` with its step
/// still `awaiting_approval` (plan D96 would complete its park). Returns the sweep's answer,
/// the two runs, the stranger's lease expiry and the restarted harness.
async fn swept_while_a_stranger_takes_over(
    harness: &Harness,
) -> (
    Vec<super::super::Adopted>,
    htui_core::model::RunId,
    htui_core::model::RunId,
    chrono::DateTime<chrono::Utc>,
    Harness,
) {
    let (first, prd) = started(harness).await;
    harness.orch.clock.advance(TimeDelta::seconds(1));
    let CommandOutcome::Started { run: second, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("no repo, so nothing overlaps")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let now = harness.orch.clock.now();
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Approved, None, now)
            .await
            .expect("MemStore takes the answer"),
        "`prd` is `done` and its merge never ran: the frontier"
    );
    for run in [first, second] {
        assert!(
            harness
                .orch
                .store
                .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
                .await
                .expect("MemStore takes the move"),
            "a crash mid-command, by hand"
        );
    }

    let other = Harness {
        orch: harness.orch.restarted(),
    };
    let stalled = other.orch.isolator.stall_nth_reconcile(1);
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    let stranger = uuid::Uuid::now_v7();
    let later = other.orch.clock.now() + ttl + TimeDelta::seconds(1);
    let until = later + TimeDelta::days(1);
    let take_over = async {
        stalled.notified().await;
        for run in [first, second] {
            assert!(
                other
                    .orch
                    .store
                    .handle_at(later)
                    .take_lease(run, ids::BOX, stranger, TimeDelta::days(1))
                    .await
                    .expect("MemStore takes the lease"),
                "the stranger's clock is past this sweep's lease"
            );
        }
    };
    let (adopted, ()) = tokio::join!(super::super::sweep_fake(&other.orch), take_over);
    let adopted = adopted.expect("the adoption itself succeeds");
    (adopted, first, second, until, other)
}

/// Plan D126 (review M1): each adopted run's lease is taken again just before it is
/// recovered. A run whose lease a stranger took while the sweep recovered an earlier one is
/// skipped: it is not in the answer, and nothing is written to it.
#[tokio::test(start_paused = true)]
async fn the_sweep_skips_a_run_whose_lease_a_stranger_took_meanwhile() {
    let harness = Harness::new().await;
    let (adopted, first, second, until, other) = swept_while_a_stranger_takes_over(&harness).await;
    assert_eq!(
        adopted.iter().map(|row| row.run).collect::<Vec<_>>(),
        [first],
        "the second run is the stranger's now, and skipped: {adopted:?}"
    );
    let row = other.orch.run(second).await;
    assert_eq!(
        row.status,
        RunStatus::Running,
        "plan D96's park was not written"
    );
    assert_eq!(
        row.lease_expires_at,
        Some(until),
        "the stranger's lease stands"
    );
    assert!(
        other
            .orch
            .steps(second)
            .await
            .iter()
            .all(|step| step.status == StepStatus::AwaitingApproval),
        "no step of the skipped run moved"
    );
}

/// Plan D128 (review K3): a recovery whose lease is lost mid-sweep is `Next::Error` with the
/// `LeaseLost` text and a `warn`, and nothing else: no `item_note` (the lease is gone, so the
/// run is not this process's to write to) and no release.
#[tokio::test(start_paused = true)]
async fn a_lease_lost_mid_sweep_writes_no_note() {
    let harness = Harness::new().await;
    let (adopted, first, _second, until, other) = swept_while_a_stranger_takes_over(&harness).await;
    assert_eq!(adopted[0].run, first);
    assert_eq!(
        adopted[0].next,
        super::super::Next::Error(EngineError::LeaseLost { run: first }.to_string())
    );
    let notes = other
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes
            .iter()
            .any(|note| note.body.starts_with("sweep could not recover run")),
        "no note after the lease is gone: {notes:?}"
    );
    assert_eq!(
        other.orch.run(first).await.lease_expires_at,
        Some(until),
        "the stranger's lease stands"
    );
}

/// Plan D145 (review L-d): a recovery that meets another writer's row is `StaleWrite`, and
/// the sweep treats it as D128 treats a lost lease: `Next::Error` with the text and a `warn`,
/// and no `item_note`. The run crashed mid-command with `prd` approved and never merged; the
/// sweep's frontier reconcile refuses, and while it is inside the reconcile another writer
/// parks the run, so the sweep's own park finds it moved. The lease is given back once, by
/// `walk_leased`'s `Err` arm (plan D139), not by the sweep.
#[tokio::test(start_paused = true)]
async fn a_stale_write_mid_sweep_writes_no_note() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let store = &harness.orch.store;
    let now = harness.orch.clock.now();
    assert!(
        store
            .answer_gate(prd, GateOutcome::Approved, None, now)
            .await
            .expect("MemStore takes the answer"),
        "`prd` is `done` and its merge never ran: the frontier"
    );
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move"),
        "a crash mid-command, by hand"
    );

    let other = Harness {
        orch: harness.orch.restarted(),
    };
    other.orch.isolator.refuse_reconcile("the primary moved");
    let (reached, resume) = other.orch.isolator.pause_nth_reconcile(1);
    let meddle = async {
        reached.notified().await;
        assert!(
            other
                .orch
                .store
                .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, now)
                .await
                .expect("MemStore takes the move"),
            "another writer parks the run first"
        );
        resume.notify_one();
    };
    let (adopted, ()) = tokio::join!(super::super::sweep_fake(&other.orch), meddle);
    let adopted = adopted.expect("the adoption itself succeeds");

    assert_eq!(adopted.len(), 1, "{adopted:?}");
    assert_eq!(adopted[0].run, run);
    let stale = crate::command::stale_run(run, RunStatus::Running, RunStatus::AwaitingApproval);
    assert_eq!(
        adopted[0].next,
        super::super::Next::Error(stale.to_string())
    );
    let notes = other
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes
            .iter()
            .any(|note| note.body.starts_with("sweep could not recover run")),
        "no note for a stale write: {notes:?}"
    );
    assert_eq!(
        other.orch.run(run).await.lease_expires_at,
        Some(other.orch.clock.now()),
        "the leased walk's own release gave the lease back"
    );
}

/// Plan D131 (review H2): a `running` run whose latest step is `failed` with the budget spent
/// and no interruption is a settle that crashed before its `finish_run`. The sweep finishes
/// it `failed` and cleans it up, where it used to hand back `Walk` for a walk that rests at
/// once and leaves the run `running` for ever.
#[tokio::test]
async fn a_crash_after_the_failed_write_is_finished_by_the_sweep() {
    let harness = Harness::new().await;
    let (run, _) = failed_under_a_running_run(&harness, 2, FailedBy::Settle).await;
    let other = Harness {
        orch: harness.orch.restarted(),
    };

    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption itself succeeds");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    assert_eq!(adopted[0].run, run);
    let failure = RunFailure::RetryBudgetSpent {
        phase: "plan".to_owned(),
        attempt: 2,
    };
    assert_eq!(
        adopted[0].next,
        super::super::Next::Finished(crate::command::Rest {
            run: RunStatus::Failed,
            position: Some(1),
            failure: Some(failure.clone()),
        }),
        "the rest carries the typed failure its `finish_run` wrote (plan D12)"
    );
    let row = other.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(row.failure, Some(failure.to_string()));
    assert_eq!(other.orch.state(ids::HTUI_FEAT_3).await, ItemState::Failed);
    assert_eq!(other.orch.isolator.cleanups(), 1, "plan D36's cleanup ran");
}

/// Plan D131: an interrupted step with budget left is the sweep's own reset-and-retry that
/// crashed before its `admit`, so the sweep admits the next attempt and hands the run back to
/// be walked.
#[tokio::test]
async fn an_interrupted_failure_with_budget_left_is_admitted_by_the_sweep() {
    let harness = Harness::new().await;
    let (run, _) = failed_under_a_running_run(&harness, 1, FailedBy::Sweep("interrupted")).await;
    let other = Harness {
        orch: harness.orch.restarted(),
    };

    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption itself succeeds");
    assert_eq!(
        adopted,
        [super::super::Adopted {
            run,
            next: super::super::Next::Walk
        }]
    );
    let steps = other.orch.steps(run).await;
    assert!(
        steps.iter().any(|step| step.position == 1
            && step.attempt == 2
            && step.status == StepStatus::Pending),
        "attempt 2 was admitted: {steps:?}"
    );
    assert_eq!(other.orch.run(run).await.status, RunStatus::Running);
}

/// Plan D131: an interrupted step out of budget is the sweep's park that crashed after its
/// `interrupt_step`, and one whose tree was not reset parks whatever the budget says (D93).
/// The sweep completes the park, typed as the interruption it was.
#[tokio::test]
async fn an_interrupted_failure_the_sweep_did_not_park_is_parked() {
    for (attempt, note, reset) in [
        (2, "interrupted", true),
        (1, "interrupted, tree not reset", false),
    ] {
        let harness = Harness::new().await;
        let (run, plan) =
            failed_under_a_running_run(&harness, attempt, FailedBy::Sweep(note)).await;
        let other = Harness {
            orch: harness.orch.restarted(),
        };

        let adopted = super::super::sweep_fake(&other.orch)
            .await
            .expect("the adoption itself succeeds");
        assert_eq!(
            adopted,
            [super::super::Adopted {
                run,
                next: super::super::Next::Parked(crate::command::Rest {
                    run: RunStatus::AwaitingApproval,
                    position: Some(1),
                    failure: Some(RunFailure::Interrupted {
                        phase: "plan".to_owned(),
                        reset,
                    }),
                }),
            }],
            "`{note}`"
        );
        assert_eq!(
            other.orch.run(run).await.status,
            RunStatus::AwaitingApproval
        );
        assert_eq!(
            other.orch.state(ids::HTUI_FEAT_3).await,
            ItemState::NeedsYou
        );
        let notes = other
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read");
        let prefix = if reset {
            format!("interrupted: retry budget spent: step {plan} (`plan` attempt 2)")
        } else {
            format!("interrupted, tree not reset: step {plan} (`plan` attempt 1)")
        };
        assert!(
            notes.iter().any(|row| row.body.starts_with(&prefix)),
            "{prefix}\n{notes:?}"
        );
        assert_eq!(
            other.orch.steps(run).await.len(),
            2,
            "no attempt was admitted"
        );
    }
}

/// A `fails` edge `from → to` with `loop_limit = 1` on `FEAT-3`'s live graph, beside the
/// `next` edges it has; the run started after it freezes it into its snapshot.
async fn add_fails_edge(harness: &Harness, from: &str, to: &str) {
    let store = &harness.orch.store;
    let graph = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves")
        .graph
        .id;
    let mut body = store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3's graph is there");
    let id_of = |name: &str| {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .map(|node| node.phase.id)
            .unwrap_or_else(|| panic!("the graph has a `{name}` phase"))
    };
    let edge = htui_core::model::StepGraphEdge {
        id: htui_core::model::EdgeId::new(),
        graph_id: body.graph.id,
        from: id_of(from),
        to: id_of(to),
        kind: htui_core::model::EdgeKind::Fails,
        predicate: None,
        loop_limit: Some(1),
    };
    body.edges.push(edge);
    let revision = body.graph.revision;
    let outcome = store
        .replace_graph(graph, revision, body)
        .await
        .expect("the store takes a `fails` edge");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// MOD-138 M2 D7 (blueprint F8): `settle_failed` runs a node's `fails` loop only for a failure
/// of the node's own. A step the sweep failed `interrupted` (D92) or `interrupted, tree not
/// reset` (D93) was a crash, so a `fails` edge out of `plan` changes nothing: the sweep admits
/// attempt 2 on `plan`'s own budget, or completes the park, and retires no row of the loop's
/// region. The `Settle` row is the control: the same edge loops a failure of `plan`'s own,
/// so the edge is live in the snapshot and the other rows are not vacuous.
#[tokio::test]
async fn an_interrupted_failure_on_a_fails_node_does_not_loop() {
    for (attempt, by) in [
        (1, FailedBy::Sweep("interrupted")),
        (2, FailedBy::Sweep("interrupted")),
        (1, FailedBy::Sweep("interrupted, tree not reset")),
        (1, FailedBy::Settle),
    ] {
        let harness = Harness::new().await;
        add_fails_edge(&harness, "plan", "prd").await;
        let (run, _) = failed_under_a_running_run(&harness, attempt, by).await;
        let other = Harness {
            orch: harness.orch.restarted(),
        };

        let adopted = super::super::sweep_fake(&other.orch)
            .await
            .expect("the adoption itself succeeds");
        assert_eq!(adopted.len(), 1, "{adopted:?}");
        assert_eq!(adopted[0].run, run);
        let steps = other.orch.steps(run).await;
        let status_at = |position: i32, attempt: i32| {
            steps
                .iter()
                .find(|step| step.position == position && step.attempt == attempt)
                .map(|step| step.status)
        };
        let FailedBy::Sweep(note) = by else {
            assert_eq!(
                (status_at(0, 1), status_at(1, 1)),
                (Some(StepStatus::Superseded), Some(StepStatus::Cancelled)),
                "the control: a failure of `plan`'s own runs `plan → prd` and retires its \
                     region: {steps:?}"
            );
            continue;
        };
        let next = if attempt == 1 && note == "interrupted" {
            super::super::Next::Walk
        } else {
            super::super::Next::Parked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(1),
                failure: Some(RunFailure::Interrupted {
                    phase: "plan".to_owned(),
                    reset: note == "interrupted",
                }),
            })
        };
        assert_eq!(adopted[0].next, next, "`{note}`, attempt {attempt}");
        assert_eq!(
            (status_at(0, 1), status_at(1, attempt), status_at(0, 2)),
            (Some(StepStatus::Done), Some(StepStatus::Failed), None),
            "`{note}`, attempt {attempt}: an interruption retires nothing in the loop's \
                 region and admits no attempt of its target: {steps:?}"
        );
        if next == super::super::Next::Walk {
            assert_eq!(
                status_at(1, 2),
                Some(StepStatus::Pending),
                "`plan`'s own retry was admitted: {steps:?}"
            );
        }
    }
}

/// Plan D131, the human's half: a rejection that crashed before its `finish_run` is still a
/// rejection. `plan` cannot loop, so the run ends `rejected: plan` rather than retrying a step
/// a human turned down.
#[tokio::test]
async fn a_rejection_the_crash_did_not_finish_ends_the_run() {
    let harness = Harness::new().await;
    let (run, _) = failed_under_a_running_run(&harness, 1, FailedBy::Human).await;
    let other = Harness {
        orch: harness.orch.restarted(),
    };

    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption itself succeeds");
    assert_eq!(
        adopted,
        [super::super::Adopted {
            run,
            next: super::super::Next::Finished(crate::command::Rest {
                run: RunStatus::Failed,
                position: Some(1),
                failure: Some(RunFailure::Rejected {
                    phase: "plan".to_owned()
                }),
            }),
        }]
    );
    assert_eq!(
        other.orch.run(run).await.failure.as_deref(),
        Some("rejected: plan")
    );
    assert_eq!(
        without_capture(other.orch.steps(run).await).len(),
        2,
        "nothing was admitted"
    );
}

/// Plan D131 in `run_to_rest`: the walk meets the same crash (here through `resume`, in the
/// process that holds the run) and admits the next attempt, which parks at `plan`'s gate.
#[tokio::test]
async fn a_failed_step_under_a_running_run_is_retried_by_the_walk() {
    let harness = Harness::new().await;
    let (run, _) = failed_under_a_running_run(&harness, 1, FailedBy::Settle).await;

    let resumed = harness.resume(run).await.expect("the walk resumes");
    assert_eq!(
        resumed,
        Resume::Walked(crate::command::Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: None,
        })
    );
    let steps = harness.orch.steps(run).await;
    assert!(
        steps.iter().any(|step| step.position == 1
            && step.attempt == 2
            && step.status == StepStatus::AwaitingApproval),
        "attempt 2 ran and parked: {steps:?}"
    );
}

/// Plan D132 (review H3): `answer_gate` wrote its answer and the process died before its
/// `unpark`, so the run is `awaiting_approval` over a `done` step that no guard accepts again.
/// `resume` unparks it, reconciles the answered step it never merged, and walks on to the
/// next gate.
#[tokio::test]
async fn a_crash_between_the_answer_and_the_unpark_is_resumed() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Approved, None, harness.orch.clock.now())
            .await
            .expect("MemStore takes the answer"),
        "the answer landed and the unpark did not"
    );

    let resumed = harness.resume(run).await.expect("the walk resumes");
    assert_eq!(
        resumed,
        Resume::Walked(crate::command::Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: None,
        })
    );
    assert_eq!(
        harness.orch.isolator.reconciles(),
        [(prd, Vec::new())],
        "the answered step is merged once"
    );
    let steps = harness.orch.steps(run).await;
    assert!(
        steps
            .iter()
            .any(|step| step.phase_name == "plan" && step.status == StepStatus::AwaitingApproval),
        "the walk reached `plan`'s gate: {steps:?}"
    );
}

/// Plan D132's other half: a run parked at a real gate is left parked by `resume`, and its
/// lease is given back.
#[tokio::test]
async fn resume_leaves_a_run_parked_at_a_gate_parked() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;

    let resumed = harness.resume(run).await.expect("the walk resumes");
    assert_eq!(
        resumed,
        Resume::Walked(crate::command::Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(0),
            failure: None,
        })
    );
    assert!(harness.orch.isolator.reconciles().is_empty());
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.lease_expires_at,
        Some(harness.orch.clock.now()),
        "the lease `resume` took is given back"
    );
    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].id, prd);
    assert_eq!(steps[0].status, StepStatus::AwaitingApproval);
}
