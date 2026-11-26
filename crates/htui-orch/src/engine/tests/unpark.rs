//! The unpark writes: promote, accept, reject, retry and select, and the crashes between them.

use super::*;

/// Plan D134 at `PromoteStep`: a `failed` attempt a retry replaced stays `failed` for good
/// (`retry_guarded` leaves it alone), and it is not the position's latest. Promoting it would
/// park a second step beside the real one, and `AcceptArtifact` would then merge the old tree
/// and leave the run `running` with nothing walking it. The promotion is refused as
/// `StaleSlot`, and nothing is written.
#[tokio::test]
async fn promote_refuses_an_attempt_a_retry_replaced() {
    let harness = Harness::new().await;
    harness.add_primary_repo().await;
    let (run, first) = started(&harness).await;
    assert!(
        harness
            .orch
            .store
            .answer_gate(
                first,
                GateOutcome::Rejected,
                Some("not this".to_owned()),
                harness.orch.clock.now(),
            )
            .await
            .expect("MemStore takes the answer"),
        "attempt 1 is `failed` under the parked run"
    );
    harness
        .dispatch(Command::RetryStep { run, step: first })
        .await
        .expect("`retry_limit = 1` permits a second attempt");
    let steps = harness.orch.steps(run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.attempt, step.status))
            .collect::<Vec<_>>(),
        [(1, StepStatus::Failed), (2, StepStatus::AwaitingApproval)]
    );
    let (before, notes) = (
        (harness.orch.run(run).await, steps),
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
    );

    let refused = harness
        .dispatch(Command::PromoteStep {
            run,
            step: first,
            chat_open: false,
        })
        .await
        .expect_err("attempt 2 replaced attempt 1");
    assert!(
        matches!(
            refused,
            EngineError::StaleSlot {
                step,
                attempt: 1,
                latest: 2,
            } if step == first
        ),
        "{refused}"
    );
    assert_eq!(
        (harness.orch.run(run).await, harness.orch.steps(run).await),
        before,
        "nothing was written"
    );
    assert_eq!(
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes
    );
}

/// Plan D86 at `AcceptArtifact`: the promoted step's verify outlasts the lease, and another
/// process takes it once it lapses. The accept's window runs under the heartbeat, so the
/// window is dropped where it stands and the caller reads `LeaseLost`: no capture, no commit
/// row, no settle columns, and the step stays promoted and parked for the new holder.
#[tokio::test(start_paused = true)]
async fn an_accept_whose_lease_is_taken_mid_verify_writes_nothing_after_it() {
    /// A verify that outlasts the lease: the clock passes its expiry, a stranger takes it,
    /// and the command runs on for another 150 s before it passes.
    #[derive(Debug)]
    struct Outlasting<'a> {
        orch: &'a FakeOrchestrator,
        run: htui_core::model::RunId,
        stranger: uuid::Uuid,
    }

    impl crate::verify::Verifier for Outlasting<'_> {
        fn run<'b>(
            &'b self,
            _request: crate::verify::VerifyRequest,
        ) -> crate::verify::VerifierFuture<'b, Option<crate::verify::VerifyReport>> {
            Box::pin(async move {
                let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
                self.orch.clock.advance(ttl + TimeDelta::seconds(1));
                assert!(
                    self.orch
                        .store
                        .take_lease(self.run, ids::BOX, self.stranger, TimeDelta::days(1))
                        .await
                        .expect("MemStore takes the lease"),
                    "the accept's lease lapsed, so another process takes it"
                );
                tokio::time::sleep(std::time::Duration::from_secs(150)).await;
                Some(crate::fake::FakeVerifier::pass())
            })
        }
    }

    let harness = Harness::new().await;
    harness.add_primary_repo().await;
    let (run, prd) = started(&harness).await;
    harness
        .dispatch(Command::PromoteStep {
            run,
            step: prd,
            chat_open: false,
        })
        .await
        .expect("a parked step is promotable");
    let (step_before, commits_before) = (
        harness.orch.steps(run).await,
        harness
            .orch
            .store
            .step_commits(prd)
            .await
            .expect("MemStore never fails a read"),
    );

    let verifier = Outlasting {
        orch: &harness.orch,
        run,
        stranger: uuid::Uuid::now_v7(),
    };
    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: parts.store,
        graphs: parts.graphs,
        isolator: parts.isolator,
        verifier: &verifier,
        clock: parts.clock,
        selector: parts.selector,
        sink: parts.sink,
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

    let refused = engine
        .dispatch(Command::AcceptArtifact {
            run,
            step: prd,
            chat_live: false,
        })
        .await
        .expect_err("the lease was taken mid-verify");
    assert!(
        matches!(refused, EngineError::LeaseLost { run: lost } if lost == run),
        "{refused}"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        step_before,
        "no settle columns were written to the step"
    );
    assert_eq!(
        harness
            .orch
            .store
            .step_commits(prd)
            .await
            .expect("MemStore never fails a read"),
        commits_before,
        "no capture, so no commit row"
    );
}

/// MOD-4 plan D180 (R-31): `walk_resumed`'s unpark is its first compare-and-set. A run another
/// command unparked between the read and the write stops the walk with `StaleWrite`: nothing
/// is merged again and nothing is walked twice.
#[tokio::test]
async fn walk_resumed_stops_on_a_stale_unpark() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let now = harness.orch.clock.now();
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Approved, None, now)
            .await
            .expect("MemStore takes the answer"),
        "a crash between the answer and the unpark: a resumable park"
    );
    let stale = harness.orch.run(run).await;
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move"),
        "another command unparked the run first"
    );
    harness_engine!(harness.orch, engine);

    let refused = engine
        .walk_resumed_from(&stale)
        .await
        .expect_err("the unpark found the run moved");
    let EngineError::StaleWrite { row, from, to, .. } = &refused else {
        panic!("a stale unpark is a `StaleWrite`, not {refused}");
    };
    assert_eq!(
        (row.as_str(), from.as_str(), to.as_str()),
        ("the run", "awaiting_approval", "running")
    );
    assert!(
        harness.orch.isolator.reconciles().is_empty(),
        "nothing was merged"
    );
    assert_eq!(harness.orch.steps(run).await.len(), 1, "nothing was walked");
}

/// MOD-37 R-31: `answer_gate(Rejected)` landed and the process died before its unpark, so the
/// run stays `awaiting_approval` (the item reads `needs you`) over a `failed` + `rejected`
/// step no gate verb
/// takes. Another process's `Unblock` resumes it, and the resumed walk runs the tail the
/// rejection owed (plan D131's `settle_failed`): `prd` cannot loop, so the run fails
/// `Rejected`, and the item reads it (MOD-144).
#[tokio::test]
async fn a_crash_between_a_rejection_and_the_unpark_is_resumed_by_unblock() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    assert!(
        harness
            .orch
            .store
            .answer_gate(
                prd,
                GateOutcome::Rejected,
                Some("not like this".to_owned()),
                harness.orch.clock.now()
            )
            .await
            .expect("MemStore takes the answer"),
        "the rejection's first write landed and its unpark did not"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );

    let other = harness.orch.restarted();
    let unblocked = super::super::dispatch_fake(
        &other,
        Command::Unblock {
            item: ids::HTUI_FEAT_3,
        },
    )
    .await
    .expect("a crashed rejection is resumable");
    assert_eq!(
        unblocked,
        CommandOutcome::Unblocked {
            item: ids::HTUI_FEAT_3,
            case: crate::command::UnblockCase::Resume(run),
            rest: Some(crate::command::Rest {
                run: RunStatus::Failed,
                position: Some(0),
                failure: Some(RunFailure::Rejected {
                    phase: "prd".to_owned(),
                }),
            }),
        }
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Failed);
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Failed,
        "the item reads the run's `failed` after the unpark (MOD-144)"
    );
    let steps = without_capture(harness.orch.steps(run).await);
    assert_eq!(
        steps.len(),
        1,
        "a rejection walks nothing further: {steps:?}"
    );
    assert_eq!(steps[0].status, StepStatus::Failed);
    assert_eq!(steps[0].gate_outcome, Some(GateOutcome::Rejected));
    assert_eq!(steps[0].gate_note.as_deref(), Some("not like this"));
}

/// MOD-37 milestone 2, maintainer-accepted (2026-10-02; the blueprint's claim 2): a review
/// loop that escalated, once `Unblock` has followed the run (`FollowRun`), leaves exactly the
/// rows a crash between a review's rejection and its unpark leaves, so a second `Unblock`
/// answers `Resume` rather than `NotBlocked` ("parked at a gate"). The resumed walk re-runs
/// the review loop, which with nothing changed escalates again: the run is back at
/// `awaiting_approval`, the item `blocked`, one more escalation note, and no step is written.
#[tokio::test]
async fn unblock_on_a_followed_escalation_reruns_the_loop_and_escalates_again() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .orch
        .script("review", 1, ScriptedStep::review("approve", "first"));
    harness
        .orch
        .script("review", 2, ScriptedStep::review("approve", "second"));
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

    // Approve every parked step and reject each review; the second rejection escalates.
    let mut rejections = 0;
    while rejections < 2 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step");
        let answer = if step.phase_name == "review" {
            rejections += 1;
            GateAnswer::Rejected {
                note: "no tests".to_owned(),
            }
        } else {
            GateAnswer::Approved
        };
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer,
            })
            .await
            .expect("the gate takes the answer");
    }
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the loop escalated"
    );
    let escalations = || async {
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .filter(|note| note.body.contains("review loop exhausted after 2 attempts"))
            .count()
    };
    assert_eq!(escalations().await, 1);

    let followed = harness
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect("a blocked item follows its parked run");
    assert!(
        matches!(
            followed,
            CommandOutcome::Unblocked {
                case: crate::command::UnblockCase::FollowRun(id),
                rest: None,
                ..
            } if id == run
        ),
        "{followed:?}"
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );
    let steps_before = harness.orch.steps(run).await;

    let resumed = harness
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect("the followed escalation reads as a crashed rejection");
    assert_eq!(
        resumed,
        CommandOutcome::Unblocked {
            item: ids::HTUI_FEAT_3,
            case: crate::command::UnblockCase::Resume(run),
            rest: Some(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(3),
                failure: Some(RunFailure::ReviewLoopExhausted(2)),
            }),
        }
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the loop escalated again"
    );
    assert_eq!(escalations().await, 2, "one more escalation note");
    assert_eq!(
        harness.orch.steps(run).await,
        steps_before,
        "nothing changed, so the loop wrote no step"
    );
}

/// Plan D132's retry path (MOD-4 plan D180): `RetryStep` superseded the parked step and the
/// process died before its unpark. The cursor asks for the next attempt, which is a
/// resumable park, so `resume` unparks the run and walks attempt 2 to its gate.
#[tokio::test]
async fn a_crash_between_a_retry_and_the_unpark_is_resumed() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Retried, None, harness.orch.clock.now())
            .await
            .expect("MemStore takes the answer"),
        "the retry's first write landed and its unpark did not"
    );

    let resumed = harness.resume(run).await.expect("the walk resumes");
    assert_eq!(
        resumed,
        Resume::Walked(crate::command::Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(0),
            failure: None,
        })
    );
    let steps = harness.orch.steps(run).await;
    assert!(
        steps.iter().any(|step| step.position == 0
            && step.attempt == 2
            && step.status == StepStatus::AwaitingApproval),
        "attempt 2 ran and parked: {steps:?}"
    );
    assert!(
        harness.orch.isolator.reconciles().is_empty(),
        "a superseded step is not merged"
    );
}

/// Plan D132's group-retry path (MOD-4 plan D180): `retire_slot` retired the parked group and
/// the process died before the unpark. A slot retired whole asks for the next attempt, which
/// is a resumable park, so `resume` unparks the run and drives the group again.
#[tokio::test]
async fn a_crash_between_a_group_retry_and_the_unpark_is_resumed() {
    let harness = Harness::new().await;
    let (run, [first, second]) = parked_group(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let steps = harness.orch.steps(run).await;
    harness_engine!(harness.orch, engine);
    crate::gate::retire_slot(
        &engine.gate_context(&row, &snapshot),
        &steps,
        0,
        harness.orch.clock.now(),
    )
    .await
    .expect("the retry's first write landed and its unpark did not");

    let resumed = harness.resume(run).await.expect("the walk resumes");
    assert_eq!(
        resumed,
        Resume::Walked(crate::command::Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(0),
            failure: None,
        }),
        "attempt 2's group was driven and parked for a human again"
    );
    let steps = harness.orch.steps(run).await;
    assert_eq!(
        steps
            .iter()
            .filter(|step| step.attempt == 2 && step.fanout_index >= 0)
            .count(),
        2,
        "the whole group was admitted again: {steps:?}"
    );
    assert!(
        steps
            .iter()
            .filter(|step| step.id == first || step.id == second)
            .all(|step| step.attempt == 1),
    );
}

/// Plan D132's selection path (MOD-4 plan D180): `select_fanout` settled the slot and the
/// process died before the unpark. The next position is uncreated, a resumable park, so
/// `resume` unparks, merges the winner with its sibling once, and walks on to `plan`.
#[tokio::test]
async fn a_crash_between_a_selection_and_the_unpark_is_resumed() {
    let harness = Harness::new().await;
    let (run, [first, second]) = parked_group(&harness).await;
    harness
        .orch
        .store
        .select_fanout(run, 0, 1, first, Some("picked by a human".to_owned()))
        .await
        .expect("the selection's first write landed and its unpark did not");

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
        [(first, vec![second])],
        "the winner is merged once, with its sibling"
    );
}
