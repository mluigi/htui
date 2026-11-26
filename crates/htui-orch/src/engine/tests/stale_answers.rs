//! A stale answer, retry or selection stops the walk and gives the lease back.

use super::*;

/// Plan D133's shared tail: the command stopped with `StaleWrite` on `row`'s `from -> to`,
/// gave back the lease it took, and unparked nothing.
async fn assert_stale_and_released(
    harness: &Harness,
    run: htui_core::model::RunId,
    refused: &EngineError,
    (row, from, to): (&str, &str, &str),
) {
    let EngineError::StaleWrite {
        run: stopped,
        row: named,
        from: got_from,
        to: got_to,
    } = refused
    else {
        panic!("a stale first write is a `StaleWrite`, not {refused}");
    };
    assert_eq!(*stopped, run);
    assert_eq!(
        (named.as_str(), got_from.as_str(), got_to.as_str()),
        (row, from, to)
    );
    let after = harness.orch.run(run).await;
    assert_eq!(
        after.status,
        RunStatus::AwaitingApproval,
        "nothing was unparked"
    );
    assert_eq!(
        after.lease_expires_at,
        Some(harness.orch.clock.now()),
        "the lease the command took is given back"
    );
    assert!(
        harness.orch.isolator.reconciles().is_empty(),
        "nothing was merged"
    );
}

/// Plan D133 (review M3): an answer whose compare-and-set finds the step already answered —
/// another command got there between the guard and the write — stops with `StaleWrite`. It
/// used to be discarded, and the run was unparked and walked on a gate this answer never
/// settled.
#[tokio::test]
async fn a_stale_answer_stops_and_gives_the_lease_back() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let stale = harness.orch.steps(run).await.remove(0);
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Skipped, None, harness.orch.clock.now())
            .await
            .expect("MemStore takes the answer"),
        "another command answered first"
    );
    harness.orch.clock.advance(TimeDelta::seconds(1));
    harness_engine!(harness.orch, engine);

    let refused = engine
        .answer_guarded(
            &row,
            &snapshot,
            &stale,
            &snapshot.phases[0],
            GateAnswer::Approved,
        )
        .await
        .expect_err("the answer's compare-and-set found the step answered");
    assert_stale_and_released(
        &harness,
        run,
        &refused,
        (&format!("step {prd}"), "awaiting_approval", "done"),
    )
    .await;
    assert_eq!(harness.orch.steps(run).await.len(), 1, "nothing admitted");
}

/// Plan D133 for `RetryStep`: the `retried` answer's compare-and-set is its first write, and
/// the parked step was answered first. No attempt 2 is admitted.
#[tokio::test]
async fn a_stale_retry_stops_and_gives_the_lease_back() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let stale = harness.orch.steps(run).await.remove(0);
    assert!(
        harness
            .orch
            .store
            .answer_gate(prd, GateOutcome::Approved, None, harness.orch.clock.now())
            .await
            .expect("MemStore takes the answer"),
        "another command answered first"
    );
    harness.orch.clock.advance(TimeDelta::seconds(1));
    harness_engine!(harness.orch, engine);

    let refused = engine
        .retry_guarded(&row, &snapshot, &stale, &snapshot.phases[0])
        .await
        .expect_err("the retry's compare-and-set found the step answered");
    assert_stale_and_released(
        &harness,
        run,
        &refused,
        (&format!("step {prd}"), "awaiting_approval", "superseded"),
    )
    .await;
    assert_eq!(harness.orch.steps(run).await.len(), 1, "no attempt 2");
}

/// Plan D133 for `RetryStep` on a `failed` step, which writes nothing to the step: the
/// unpark's `awaiting_approval -> running` is its first compare-and-set, and another process
/// moved the run first. Nothing is admitted.
#[tokio::test]
async fn a_stale_retry_of_a_failed_step_stops_at_the_unpark() {
    let harness = Harness::new().await;
    let (run, plan) = failed_under_a_running_run(&harness, 1, FailedBy::Sweep("interrupted")).await;
    let now = harness.orch.clock.now();
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, now)
            .await
            .expect("MemStore takes the move")
    );
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let failed = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.id == plan)
        .expect("the case created it");
    // Another command unparked the run first: the row read above is stale.
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    harness.orch.clock.advance(TimeDelta::seconds(1));
    harness_engine!(harness.orch, engine);

    let refused = engine
        .retry_guarded(&row, &snapshot, &failed, &snapshot.phases[1])
        .await
        .expect_err("the unpark's compare-and-set found the run moved");
    let EngineError::StaleWrite {
        row: named,
        from,
        to,
        ..
    } = &refused
    else {
        panic!("a stale unpark is a `StaleWrite`, not {refused}");
    };
    assert_eq!(
        (named.as_str(), from.as_str(), to.as_str()),
        ("the run", "awaiting_approval", "running")
    );
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "the lease the retry took is given back"
    );
    assert_eq!(harness.orch.steps(run).await.len(), 2, "no attempt 2");
}

/// Plan D133 for a group `RetryStep`: `retire_slot`'s `failed -> cancelled` on a member is a
/// compare-and-set, and another command retired that member between the guard's read and the
/// write. The retry stops with `StaleWrite`, gives back the lease it took and unparks nothing.
#[tokio::test]
async fn a_stale_group_retry_stops_and_gives_the_lease_back() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;
    harness
        .orch
        .script_candidate("prd", 1, 1, 0, ScriptedStep::failing(StopReason::Refusal));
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
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "a group with one survivor parks for a human"
    );
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let stale = harness.orch.steps(run).await;
    let failed = stale
        .iter()
        .find(|step| step.position == 0 && step.fanout_index == 1)
        .expect("the group has index 1")
        .clone();
    assert_eq!(failed.status, StepStatus::Failed, "{stale:?}");
    // Another command retired the failed member first: the rows read above are stale.
    assert!(
        harness
            .orch
            .store
            .transition_step(
                failed.id,
                StepStatus::Failed,
                StepStatus::Cancelled,
                harness.orch.clock.now(),
            )
            .await
            .expect("MemStore takes the move"),
    );
    harness.orch.clock.advance(TimeDelta::seconds(1));
    harness_engine!(harness.orch, engine);

    let refused = engine
        .retry_group_guarded(&row, &snapshot, &failed, &snapshot.phases[0], &stale)
        .await
        .expect_err("`retire_slot`'s compare-and-set found the member moved");
    assert_stale_and_released(
        &harness,
        run,
        &refused,
        (&format!("step {}", failed.id), "failed", "cancelled"),
    )
    .await;
    assert!(
        harness
            .orch
            .steps(run)
            .await
            .iter()
            .all(|step| step.attempt == 1),
        "no group admitted at attempt 2"
    );
}

/// Plan D135 (review K2): the automatic path's `request-changes` retires the review through
/// the loop, and the walk goes on **without** reconciling it — the retired review is never
/// handed to the isolator; only the approving review of attempt 2 is.
#[tokio::test]
async fn a_rejected_review_is_never_reconciled() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            phase.gate = Gate::Never;
        })
        .await;
    harness.orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "no tests"),
    );
    harness
        .orch
        .script("review", 2, ScriptedStep::review("approve", "tests added"));

    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk runs to the end")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(rest.run, RunStatus::Done);
    let steps = harness.orch.steps(run).await;
    let review = |attempt: i32| {
        steps
            .iter()
            .find(|step| step.phase_name == "review" && step.attempt == attempt)
            .unwrap_or_else(|| panic!("review attempt {attempt} ran"))
            .id
    };
    let reconciled: Vec<StepId> = harness
        .orch
        .isolator
        .reconciles()
        .into_iter()
        .map(|(step, _)| step)
        .collect();
    assert!(
        !reconciled.contains(&review(1)),
        "the retired review was reconciled: {reconciled:?}"
    );
    assert!(reconciled.contains(&review(2)));
}

/// Plan D83 through `start_run`: a real refusal's `Display` names the holding run and the
/// rule, and the refused run stays `queued`.
#[tokio::test]
async fn claim_refused_names_the_rule() {
    let harness = Harness::new().await;
    harness.add_primary_repo().await;
    let (holder, _) = started(&harness).await;

    let refused = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("both items hold the whole primary repo");
    let EngineError::ClaimRefused { run, claim } = &refused else {
        panic!("a claim refusal, not {refused}");
    };
    let htui_core::model::Claim::Overlaps { with, rule } = claim else {
        panic!("an overlap, not {claim}");
    };
    assert_eq!(*with, holder, "the parked run still holds its scope");
    assert_eq!(
        refused.to_string(),
        format!("claim refused: overlaps run {holder} ({rule})")
    );
    assert_eq!(harness.orch.run(*run).await.status, RunStatus::Queued);
    assert_eq!(
        harness.orch.state(ids::HTUI_ANA_2).await,
        ItemState::Queued,
        "plan D84: a refused run stays queued, and the item reads it"
    );
}
