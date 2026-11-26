//! A graph walked through its phases: gates, retries, review loops and the walk's own refusals.

use super::*;

/// The whole walk, once: `FEAT-3` reaches its first gate, four approvals finish it, and the
/// last write is `finish_run` moving the item with the run.
#[tokio::test]
async fn a_feature_graph_walks_its_four_phases() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the demo graph resolves and the box has a slot")
    else {
        panic!("`StartRun` answers `Started`");
    };

    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(rest.position, Some(0), "every seeded phase gates `always`");
    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(
        (steps[0].position, steps[0].attempt, steps[0].fanout_index),
        (0, 1, 0)
    );
    assert_eq!(steps[0].status, StepStatus::AwaitingApproval);
    assert_eq!(steps[0].phase_name, "prd");
    assert!(
        steps[0].prompt_digest.is_some(),
        "stage 3 wrote the digest and the recorder rewrote the same one (blueprint H-13)"
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );

    for position in 0..4 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.position == position)
            .expect("the walk reached this position");
        assert_eq!(step.status, StepStatus::AwaitingApproval, "at {position}");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the step produced its document");
    }

    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(row.finished_at, Some(harness.orch.clock.now()));
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Done,
        "MOD-144: the item reads its finished run"
    );
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    assert_eq!(item.status, Status::Open, "`finish_run` writes no item");
    assert!(
        item.closed_at.is_none(),
        "only close-out stamps `closed_at` (MOD-144 Δ10)"
    );

    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 4);
    assert!(steps.iter().all(|step| step.status == StepStatus::Done));
    assert_eq!(
        steps
            .iter()
            .map(|step| step.phase_name.as_str())
            .collect::<Vec<_>>(),
        ["prd", "plan", "implement", "review"]
    );

    let documents = harness
        .orch
        .store
        .documents(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    for kind in ["prd", "plan", "implement", "review"] {
        assert!(
            documents.iter().any(|head| head.kind == kind),
            "the sink wrote a `{kind}` document (plan D13)"
        );
    }
}

/// ANA-2 §12 criterion 5 (`:2096`): approve refuses without the artefact and writes nothing.
#[tokio::test]
async fn approve_without_the_document_is_refused_and_writes_nothing() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_without_output());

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

    let steps = harness.orch.steps(run).await;
    let step = steps[0].id;
    assert_eq!(steps[0].status, StepStatus::AwaitingApproval);

    let refused = harness
        .dispatch(Command::AnswerGate {
            run,
            step,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("there is no `prd` document to approve");
    assert!(
        matches!(&refused, EngineError::MissingOutputForApproval { kind, .. } if kind == "prd"),
        "{refused}"
    );
    let after = harness.orch.steps(run).await;
    assert_eq!(after.len(), 1, "a refused approve creates no row");
    assert_eq!(after[0].status, StepStatus::AwaitingApproval);
}

/// `docs/ANA-2.md:412-414`: a required input that resolves to nothing fails the run before a
/// token is spent, and the step's `prompt_digest` proves no prompt was assembled.
#[tokio::test]
async fn a_missing_required_input_fails_before_a_token() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

    // A kind nothing in the graph produces, so the back-edge rule cannot excuse it.
    let graph = harness
        .orch
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves to the `feature` graph");
    let prd = &graph.phases[0].phase;
    harness
        .orch
        .store
        .update_phase(
            prd.id,
            prd.updated_at,
            PhasePatch {
                input_kinds: Some(vec!["spec".to_owned()]),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the phase exists");

    let CommandOutcome::Started { run, rest } = harness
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

    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(
        rest.failure,
        Some(RunFailure::MissingInput("spec".to_owned()))
    );
    let row = harness.orch.run(run).await;
    assert_eq!(row.failure.as_deref(), Some("missing input document: spec"));
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Failed
    );
    let steps = without_capture(harness.orch.steps(run).await);
    assert_eq!(steps[0].status, StepStatus::Failed);
    assert!(
        steps[0].prompt_digest.is_none(),
        "no prompt was assembled, so no token was spent"
    );
}

/// `docs/ANA-2.md:476-482`: a gated phase whose only candidate is CLI-only is refused, the item
/// is `blocked` **and not** `failed` (blueprint H-16), and the reason is a readable note.
#[tokio::test]
async fn a_cli_only_candidate_is_refused_at_a_gated_phase() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .orch
        .with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);

    let CommandOutcome::Started { run, rest } = harness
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

    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(rest.failure, Some(RunFailure::MissingCapability));
    assert_eq!(
        harness.orch.run(run).await.failure.as_deref(),
        Some("missing_capability: inline_approval")
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the item is blocked before the run is failed (blueprint H-16)"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("missing_capability: inline_approval")),
        "ANA-2 invariant 7: a refusal a human can read"
    );
    assert!(
        harness.orch.steps(run).await.is_empty(),
        "stage 1 refuses before a step row exists"
    );
}

/// `:430` and the `never` gate's retry cell: two attempts against `retry_limit = 1`, then the
/// run fails with `missing_output`.
#[tokio::test]
async fn a_step_that_produced_nothing_retries_once_then_fails() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_without_output());
    harness
        .orch
        .script("prd", 2, ScriptedStep::done_without_output());

    let CommandOutcome::Started { run, rest } = harness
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

    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(rest.failure, Some(RunFailure::MissingOutput));
    assert_eq!(
        harness.orch.run(run).await.failure.as_deref(),
        Some("missing_output")
    );
    let steps = without_capture(harness.orch.steps(run).await);
    assert_eq!(steps.len(), 2, "plan D3: `retry_limit = 1` permits two");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [(0, 1, StepStatus::Failed), (0, 2, StepStatus::Failed)]
    );
}

/// `:439` and plan D8: a step that outlives its deadline settles `failed` with no sleep, and
/// the reason is readable on the item (blueprint H-9, widened).
#[tokio::test]
async fn a_step_that_outlives_its_deadline_settles_failed() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    // The only reachable rung: `SettingKey` does not carry `step_deadline_seconds` and
    // `ProjectPatch` has no `settings` field, so the app rung is the one a test can plant.
    harness
        .orch
        .store
        .set_app_setting("step_deadline_seconds", serde_json::json!(1));
    harness.orch.advance_after_done(TimeDelta::seconds(5));

    let CommandOutcome::Started { run, rest } = harness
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

    assert_eq!(rest.run, RunStatus::AwaitingApproval, "`always` parks it");
    assert_eq!(
        harness.orch.steps(run).await[0].status,
        StepStatus::AwaitingApproval
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("deadline elapsed")),
        "the settle's reason is readable: {notes:?}"
    );
}

/// ANA-2 §12 criterion 6 (`:2098`): a human's rejection loops once, then escalates.
#[tokio::test]
async fn a_review_rejection_loops_then_escalates() {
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

    // Approve prd, plan and implement; the walk then parks at `review`.
    for _ in 0..3 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the artefact is there");
    }

    let steps = harness.orch.steps(run).await;
    let review = steps
        .iter()
        .find(|step| step.phase_name == "review" && step.attempt == 1)
        .expect("the walk reached the review");
    harness
        .dispatch(Command::AnswerGate {
            run,
            step: review.id,
            answer: GateAnswer::Rejected {
                note: "no tests".to_owned(),
            },
        })
        .await
        .expect("a rejection loops");

    let steps = harness.orch.steps(run).await;
    let at = |position: i32, attempt: i32| {
        steps
            .iter()
            .find(|step| step.position == position && step.attempt == attempt)
            .unwrap_or_else(|| panic!("({position},{attempt}) exists"))
    };
    assert_eq!(at(2, 1).status, StepStatus::Superseded, "plan D5");
    assert_eq!(
        at(3, 1).status,
        StepStatus::Cancelled,
        "`failed -> superseded` is illegal, so the rejecting review is retired by the one \
             legal move it has; leaving it `failed` would rest the walk on it forever"
    );
    assert_eq!(
        at(3, 1).gate_outcome,
        Some(GateOutcome::Rejected),
        "`transition_step` moves `status` and nothing else, so the verdict survives"
    );
    assert_eq!(at(3, 1).gate_note.as_deref(), Some("no tests"));
    assert_eq!(
        at(2, 2).status,
        StepStatus::AwaitingApproval,
        "the loop resumed and the walk parked the new implement"
    );

    // The re-run implement reads the rejecting review through the ordinary `input_kinds`.
    let inputs = harness
        .orch
        .store
        .resolve_inputs(
            ids::HTUI_FEAT_3,
            run,
            &["plan".to_owned(), "review".to_owned()],
        )
        .await
        .expect("MemStore never fails a read");
    assert!(
        inputs
            .iter()
            .any(|input| input.kind == "review" && input.document.is_some()),
        "§4.4's carried review arrives through §4.2's resolver"
    );

    // Approve the second implement; the second review parks; reject it and the budget is out.
    harness
        .dispatch(Command::AnswerGate {
            run,
            step: at(2, 2).id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect("the artefact is there");
    let steps = harness.orch.steps(run).await;
    let review2 = steps
        .iter()
        .find(|step| step.position == 3 && step.attempt == 2)
        .expect("the review re-ran at its own attempt");
    assert_eq!(review2.status, StepStatus::AwaitingApproval);

    harness
        .dispatch(Command::AnswerGate {
            run,
            step: review2.id,
            answer: GateAnswer::Rejected {
                note: "still no tests".to_owned(),
            },
        })
        .await
        .expect("a second rejection escalates");

    let row = harness.orch.run(run).await;
    assert_eq!(
        row.status,
        RunStatus::AwaitingApproval,
        "escalate is not terminate"
    );
    assert!(
        row.failure.is_none(),
        "blueprint A-4: `run.failure` stays NULL"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes.iter().any(|note| {
            note.body.contains("review loop exhausted after 2 attempts")
                && note.body.contains("implement")
                && note.body.contains("attempt 2")
                && note.body.contains("stop reason `exhausted`")
        }),
        "criterion 6's exact wording: {notes:?}"
    );
}

/// ANA-2 §12 criterion 7 (`:2103`): two identical `after_hash` values stop the loop *before*
/// its retry budget says so.
#[tokio::test]
async fn two_identical_after_hashes_stop_the_loop_early() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

    // The predicate's hash half needs a repo in scope; the demo fixture holds none
    // (`crates/htui-core/src/store/mem.rs:196`), so the case creates the primary and passes
    // `repo_scope: None`, which also exercises plan D14's happy path.
    let repo = RepoId::new();
    harness
        .orch
        .store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the project has no repo yet");

    // `retry_limit = 3` on `implement`, so `may_attempt(3, 3)` would permit more: the loop has
    // to stop for the *other* reason or the case proves nothing.
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "implement" {
                phase.retry_limit = 3;
            }
        })
        .await;
    for _ in 0..16 {
        harness.orch.isolator.script_after(Some("same"));
    }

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
    assert_eq!(
        harness.orch.run(run).await.repo_scope,
        vec![repo],
        "plan D14: `None` resolves to the primary repo"
    );

    let approve_parked = async |times: usize| {
        for _ in 0..times {
            let steps = harness.orch.steps(run).await;
            let step = steps
                .iter()
                .find(|step| step.status == StepStatus::AwaitingApproval)
                .expect("a parked step");
            harness
                .dispatch(Command::AnswerGate {
                    run,
                    step: step.id,
                    answer: GateAnswer::Approved,
                })
                .await
                .expect("the artefact is there");
        }
    };
    let reject_parked = async || {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step")
            .clone();
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Rejected {
                    note: format!("attempt {} is no better", step.attempt),
                },
            })
            .await
            .expect("a rejection is answerable")
    };

    approve_parked(3).await; // prd, plan, implement 1
    reject_parked().await; // review 1 -> the loop resumes at implement 2
    approve_parked(1).await; // implement 2
    reject_parked().await; // review 2 -> identical `after_hash`, so the loop stops

    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes.iter().any(|note| {
            note.body.contains("no_progress_hash")
                && note.body.contains("review loop exhausted after 2 attempts")
        }),
        "the budget permitted a third attempt; the predicate is what stopped it: {notes:?}"
    );
    assert!(
        !harness
            .orch
            .steps(run)
            .await
            .iter()
            .any(|step| step.attempt == 3),
        "no third implement attempt was created"
    );
}

/// §6.2's `retry`, on both statuses its guard admits, and the two it refuses for.
#[tokio::test]
async fn retry_admits_the_next_attempt_through_stage_one() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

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
    let parked = harness.orch.steps(run).await[0].id;

    let CommandOutcome::Retried { step, rest } = harness
        .dispatch(Command::RetryStep { run, step: parked })
        .await
        .expect("`retry_limit = 1` permits a second attempt")
    else {
        panic!("`RetryStep` answers `Retried`");
    };
    assert_eq!(step, parked);
    assert_eq!(rest.run, RunStatus::AwaitingApproval);

    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 2);
    assert_eq!(
        steps[0].status,
        StepStatus::Superseded,
        "`answer_gate(Retried)`"
    );
    assert_eq!((steps[1].position, steps[1].attempt), (0, 2));
    assert_eq!(steps[1].status, StepStatus::AwaitingApproval);

    // A third attempt is out of budget (plan D3, prospectively).
    let refused = harness
        .dispatch(Command::RetryStep {
            run,
            step: steps[1].id,
        })
        .await
        .expect_err("`retry_limit = 1` permits two attempts and no more");
    assert!(
        matches!(
            refused,
            EngineError::RetryExhausted {
                attempt: 2,
                retry_limit: 1,
                ..
            }
        ),
        "{refused}"
    );
}

/// Plan D17: a `run_step` row at a position the run's snapshot has no phase for.
///
/// MOD-2's chat path inserts `run` and `run_step` rows outside §4.3 on purpose, so this is a
/// shape the walk has to refuse readably rather than assume away. It is an **engine**
/// invariant — invariant 2 says the walk reads its snapshot and nothing else, so there is no
/// second source to consult — and reporting it as `StoreError::Constraint` blamed the store
/// for it. Milestone 6's `run_worker.rs` is the first consumer that will match on the variant.
#[tokio::test]
async fn a_position_the_snapshot_does_not_name_is_a_snapshot_refusal() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;

    let orphan = StepId::new();
    harness
        .orch
        .store
        .create_step(NewRunStep {
            id: orphan,
            run_id: run,
            position: 9,
            attempt: 1,
            fanout_index: 0,
            phase_name: "nowhere".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("sonnet".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("`UNIQUE (run_id, position, attempt, fanout_index)` is free at 9");
    let now = harness.orch.clock.now();
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::AwaitingApproval),
    ] {
        assert!(
            harness
                .orch
                .store
                .transition_step(orphan, from, to, now)
                .await
                .expect("both moves are legal"),
            "`{from}` -> `{to}`"
        );
    }

    let refused = harness
        .dispatch(Command::AnswerGate {
            run,
            step: orphan,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("the snapshot names no phase at position 9");
    assert!(
        matches!(
            &refused,
            EngineError::Snapshot { run: id, reason } if *id == run && reason.contains("position 9")
        ),
        "{refused}"
    );
}

/// One `prepare` per step, and not two.
///
/// `Isolator::prepare` promises no idempotence (`crate::isolate::Isolator::prepare`) and
/// `FakeIsolator` mints a fresh `before_hash` on every call, so a second one inside a single
/// step is a second, *different* base for the same tree — and milestone 3's `gix` layer will
/// do real work twice. The step's `cwd` is a value stage 2 already computed; carrying it
/// through one call frame is not the cross-restart state plan D16 forbids.
#[tokio::test]
async fn a_walk_prepares_each_step_exactly_once() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    assert_eq!(
        harness.orch.isolator.prepares(),
        1,
        "one step has been walked"
    );

    for _ in 0..4 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the artefact is there");
    }

    assert_eq!(harness.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(harness.orch.steps(run).await.len(), 4);
    assert_eq!(
        harness.orch.isolator.prepares(),
        4,
        "four steps, four `prepare` calls"
    );
}

/// ANA-2 `:639`: an error between the `pending -> running` move and the settle is an
/// unconditioned `running -> failed`, with the orchestrator as its actor.
///
/// Without it every `?` in stages 2 to 6 leaves the step `running` and the run `running`
/// forever: `cursor` rests on a `running` step (`status.rs:144-152`), both §6.2 guards refuse
/// one (`command.rs:241-247`, `:274-283`), and no sweep adopts a run whose lease this process
/// still holds (plan D88). Stage 2 is the shortest of the ten such sites to drive.
#[tokio::test]
async fn an_error_after_the_running_move_fails_the_step_and_the_run() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    harness
        .orch
        .isolator
        .refuse_prepare("no checkout for this repo on this box");

    let refused = harness
        .dispatch(Command::AnswerGate {
            run,
            step: prd,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("stage 2 refused after the step was already `running`");
    assert!(
        matches!(
            &refused,
            EngineError::Isolate(IsolateError::Refused(why)) if why.contains("no checkout")
        ),
        "{refused}"
    );

    let steps = harness.orch.steps(run).await;
    let live = steps
        .iter()
        .find(|step| step.position == 1)
        .expect("the walk admitted `plan` before stage 2 refused");
    assert_eq!(
        live.status,
        StepStatus::Failed,
        "a step left `running` wedges the run: nothing else in this milestone can move it"
    );
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        row.failure.as_deref(),
        Some("isolation refused: no checkout for this repo on this box"),
        "invariant 7: the reason a human reads is the error's own sentence"
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Failed,
        "the item reads its `failed` run (MOD-144)"
    );
}
