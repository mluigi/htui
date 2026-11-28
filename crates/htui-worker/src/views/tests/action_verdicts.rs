//! Tests of the action verdicts.
#![cfg(test)]

use super::*;

/// MOD-37 R-31 (review L2): `u` is enabled over a rejection a crash left parked (the run
/// `awaiting_approval`, its latest step `failed` + `rejected`), which `verdicts` tells by
/// `status::resumable` over the run's steps, while a real gate over the same run is refused.
#[tokio::test]
async fn unblock_is_enabled_over_a_crashed_rejection() {
    let orch = FakeOrchestrator::demo();
    let run = started(&orch).await;
    let steps = orch.store().run_steps(run).await.expect("MemStore reads");
    let [prd] = &steps[..] else {
        panic!("the walk parked `prd` alone: {steps:?}");
    };
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    assert!(
        unblock_verdict(orch.store(), ids::HTUI_FEAT_3)
            .await
            .is_err_and(|why| why.contains("parked at a gate")),
        "a real gate is answered, not unblocked"
    );

    assert!(
        orch.store()
            .answer_gate(
                prd.id,
                GateOutcome::Rejected,
                Some("not like this".to_owned()),
                orch.clock().now()
            )
            .await
            .expect("MemStore takes the answer"),
        "the rejection's first write landed and its unpark did not"
    );
    assert_eq!(
        orch.store()
            .run(run)
            .await
            .expect("read")
            .map(|row| row.status),
        Some(RunStatus::AwaitingApproval)
    );
    assert_eq!(
        unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
        Ok(()),
        "a crashed rejection is resumable"
    );
}

/// MOD-37 milestone 2, maintainer-accepted (review L2): a review loop that escalated, once
/// `u` has followed the run, rests on the rows a crashed rejection leaves, so `u` stays
/// enabled (it resumes, re-runs the loop and escalates again) rather than naming the gate.
#[tokio::test]
async fn unblock_is_enabled_over_a_followed_escalation() {
    let orch = FakeOrchestrator::demo();
    orch.script("review", 1, ScriptedStep::review("approve", "first"));
    orch.script("review", 2, ScriptedStep::review("approve", "second"));
    let run = started(&orch).await;

    // Approve every parked step and reject each review; the second rejection escalates.
    let mut rejections = 0;
    while rejections < 2 {
        let steps = orch.store().run_steps(run).await.expect("MemStore reads");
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
        orch.dispatch(Command::AnswerGate {
            run,
            step: step.id,
            answer,
        })
        .await
        .expect("the gate takes the answer");
    }
    let item = || async {
        orch.store()
            .item(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore reads")
            .expect("seeded")
            .status
    };
    assert_eq!(item().await, Status::Blocked, "the loop escalated");
    assert_eq!(
        unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
        Ok(()),
        "`FollowRun`"
    );

    let followed = orch
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect("a blocked item follows its parked run");
    assert!(
        matches!(
            followed,
            CommandOutcome::Unblocked {
                case: UnblockCase::FollowRun(id),
                rest: None,
                ..
            } if id == run
        ),
        "{followed:?}"
    );
    assert_eq!(item().await, Status::Open, "`FollowRun` reopens the item");
    let runs = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore reads");
    assert_eq!(
        ItemState::of(
            item().await,
            latest_graph_run(&runs).map(|summary| summary.status)
        ),
        ItemState::NeedsYou,
        "its parked run is the item's state"
    );
    assert_eq!(
        unblock_verdict(orch.store(), ids::HTUI_FEAT_3).await,
        Ok(()),
        "the followed escalation reads as a crashed rejection and is resumed"
    );
}

/// Review M3: the list reads a slot's `select` through `selectable_slots`, which shares
/// `verdicts`' select logic without its deep clones; both agree on every fixture.
#[test]
fn selectable_slots_are_verdicts_select() {
    let fixtures = [
        escalation(),
        crashed_rejection(),
        over_a_gate(Status::Open),
        slot(None),
        slot(Some((Some(GateOutcome::Rejected), "judge: tie"))),
        slot(Some((None, "interrupted"))),
        resolved_selection(true),
        resolved_selection(false),
        undecodable(|run| vec![step(1, run, (0, 1, 0), StepStatus::Done)]),
        interrupted_park(Some("interrupted")),
    ];
    for candidate in &fixtures {
        let verdict = verdict(candidate);
        for (run, steps) in &candidate.runs {
            let expected: BTreeSet<(i32, i32)> = steps
                .iter()
                .filter(|step| verdict.steps[&step.id].select.is_ok())
                .map(|step| (step.position, step.attempt))
                .collect();
            assert_eq!(selectable_slots(run, steps), expected, "{candidate:?}");
        }
    }
    assert_eq!(
        selectable_slots(run_of(&slot(None)), &slot(None).runs[0].1),
        BTreeSet::from([(0, 1)])
    );
}

#[test]
fn unblock_case_is_verdicts_unblock_with_the_case_kept() {
    let escalation = escalation();
    let crashed = crashed_rejection();
    let reopen = reopen();
    let open = over_a_gate(Status::Open);

    let landing = landing_refused();

    for candidate in [&escalation, &crashed, &reopen, &open, &landing] {
        assert_eq!(
            unblock_case(&candidate.item, &candidate.runs, refused_run(candidate)).map(drop),
            verdict(candidate).unblock,
            "{candidate:?}"
        );
    }
    assert_eq!(
        unblock_case(&escalation.item, &escalation.runs, None),
        Ok(UnblockCase::FollowRun(run_of(&escalation).id))
    );
    assert_eq!(
        unblock_case(&crashed.item, &crashed.runs, None),
        Ok(UnblockCase::Resume(run_of(&crashed).id))
    );
    assert_eq!(
        unblock_case(&reopen.item, &reopen.runs, None),
        Ok(UnblockCase::Reopen)
    );
    assert!(unblock_case(&open.item, &open.runs, None).is_err());
    assert_eq!(
        unblock_case(&landing.item, &landing.runs, refused_run(&landing)),
        Ok(UnblockCase::RetryLanding(landing.refused[0].run))
    );
}

/// MOD-125 M3 D6: a run's cancel greys by `cancel_enabled`, which admits every live status,
/// `stopped` included (the way out of every stopped run), and refuses a finished one.
#[test]
fn cancel_is_enabled_over_a_stopped_run_and_refused_over_a_finished_one() {
    let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let cancel = |status: RunStatus| {
        let row = run(1, &open, status, Some(snapshot(1)), 1);
        let id = row.id;
        verdicts(
            &open,
            &[(row, Vec::new())],
            &[],
            &LiveChats::default(),
            None,
        )
        .runs
        .remove(&id)
        .expect("the run has its actions")
        .cancel
    };
    for live in [
        RunStatus::Queued,
        RunStatus::Running,
        RunStatus::AwaitingApproval,
        RunStatus::Stopped,
    ] {
        assert_eq!(cancel(live), Ok(()), "over a {live} run");
    }
    for finished in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        assert!(cancel(finished).is_err(), "over a {finished} run");
    }
}

/// MOD-144: `R` greys by `start_enabled` over the item's runs, `create_run`'s own law: an
/// `open` item over a live graph run (a `stopped` one included) is refused with the sentence
/// `create_run` answers, naming the item's derived state; one over a finished, failed or
/// cancelled run, or none, is admitted; `blocked` and `closed` are refused whatever the runs.
#[test]
fn start_is_refused_over_a_live_run_and_admitted_over_a_finished_one() {
    let refusal = |state: ItemState| {
        Err(
            EngineError::Store(StoreError::Constraint(htui_core::store::not_startable(
                "FEAT-1", state,
            )))
            .to_string(),
        )
    };
    let start = |item: &Item, statuses: &[RunStatus]| {
        let runs: Vec<(Run, Vec<RunStep>)> = statuses
            .iter()
            .zip(1..)
            .map(|(status, n)| {
                let hour = i64::try_from(n).expect("a few runs");
                (run(n, item, *status, Some(snapshot(1)), hour), Vec::new())
            })
            .collect();
        verdicts(item, &runs, &[], &LiveChats::default(), None).run
    };
    let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);

    for (live, state) in [
        (RunStatus::Queued, ItemState::Queued),
        (RunStatus::Running, ItemState::Running),
        (RunStatus::AwaitingApproval, ItemState::NeedsYou),
        (RunStatus::Stopped, ItemState::Stopped),
    ] {
        assert_eq!(start(&open, &[live]), refusal(state), "over a {live} run");
        assert_eq!(
            start(&open, &[RunStatus::Done, live]),
            refusal(state),
            "a finished run before a {live} one does not free the item"
        );
    }
    for settled in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        assert_eq!(start(&open, &[settled]), Ok(()), "over a {settled} run");
    }
    assert_eq!(start(&open, &[]), Ok(()), "with no run");

    let blocked = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
    assert_eq!(start(&blocked, &[]), refusal(ItemState::Blocked));
    let closed = item("FEAT", 1, ids::PROJECT_HTUI, Status::Closed);
    assert_eq!(
        start(&closed, &[RunStatus::Done]),
        refusal(ItemState::Closed)
    );
}

/// MOD-144 PD9: `u`'s refusal names the state the item's latest graph run gives it, so
/// `unblock_case` reads every run, a finished one too, not the live ones alone.
#[test]
fn unblock_names_the_state_a_finished_run_leaves() {
    let open = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    for (settled, word) in [(RunStatus::Done, "done"), (RunStatus::Failed, "failed")] {
        let candidate = candidate(
            &open,
            vec![(run(1, &open, settled, Some(snapshot(1)), 1), Vec::new())],
        );
        assert_eq!(
            unblock_case(&candidate.item, &candidate.runs, None),
            Err(format!("item {} is `{word}`; nothing is blocked", open.id))
        );
        assert_eq!(
            verdict(&candidate).unblock,
            unblock_case(&candidate.item, &candidate.runs, None).map(drop)
        );
    }
}
