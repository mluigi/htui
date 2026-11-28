//! The `worker_box` topic of `tests`.
#![cfg(test)]

use super::*;

/// Plan D12 (`R` on a `worker` box): the run is only enqueued. The answer is `Started` at
/// `queued`; nothing claims or walks it, not even this runtime's next sweep.
#[tokio::test]
async fn on_a_worker_box_start_run_only_queues() {
    let fixture = Fixture::new().await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime();

    let reply = served(&mut runtime, &fixture, 1, start_run(ids::HTUI_ANA_2)).await;
    let CommandOutcome::Started { run, rest } = outcome(reply) else {
        panic!("a start answers Started");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Queued, None, None)
    );
    swept(&mut runtime, &fixture).await;
    let row = fixture.run(run).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Queued, None),
        "the box's worker claims it, not the TUI"
    );
    assert!(fixture.steps(run).await.is_empty(), "nothing walked");
}

/// Plan D12 (`a` on a `worker` box): the answer is written under the lease, which is then
/// given back: the run is `running`, unleased, and no step past the gate exists.
#[tokio::test]
async fn on_a_worker_box_an_answer_hands_back() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (run, research) = parked(&fixture, &mut worker).await;
    set_executor(&fixture, Executor::Worker).await;

    let answer = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    );
    let CommandOutcome::Answered { rest } = outcome(worker.reply(answer).await) else {
        panic!("an answer answers Answered");
    };
    assert_eq!(rest.run, RunStatus::Running, "handed back, not walked");
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running);
    assert!(
        row.lease_expires_at
            .is_some_and(|until| until <= Utc::now()),
        "the lease was released: {:?}",
        row.lease_expires_at
    );
    let steps = fixture.steps(run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.status))
            .collect::<Vec<_>>(),
        [(0, StepStatus::Done)],
        "no step past the gate"
    );
}

/// I-1, plan D13: on a `worker` box the TUI's sweep adopts nothing, even a lapsed lease.
#[tokio::test]
async fn on_a_worker_box_the_tui_never_sweeps() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let before = fixture.run(run).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime();

    swept(&mut runtime, &fixture).await;
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running);
    assert_eq!(
        row.lease_expires_at, before.lease_expires_at,
        "not adopted: the lease is still the lapsed stranger's"
    );
    assert!(fixture.steps(run).await.is_empty(), "nothing walked");
}
