//! The queued cancel, white-box over `cancel_queued`.

use chrono::TimeDelta;
use htui_core::fixtures::ids;
use htui_core::model::{Claim, ItemState, RunMode, RunStatus, SnapshotCandidate, Status, StopMode};
use htui_core::store::{ReadStore as _, WriteStore as _};

use super::SessionKey;
use crate::command::{Command, CommandOutcome, EngineError};
use crate::fake::FakeOrchestrator;
use crate::isolate::Clock as _;

/// The demo harness with `FEAT-3` freed of its seeded queued run.
async fn harness() -> FakeOrchestrator {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    orch
}

/// MOD-125 D3: `StartRun` records the workspace it was started from as `run.workspace_id`;
/// an unscoped start records none.
#[tokio::test]
async fn start_run_records_the_workspace_it_was_started_from() {
    for workspace in [Some(ids::WORKSPACE_PLATFORM), None] {
        let orch = harness().await;
        let CommandOutcome::Started { run, .. } = orch
            .dispatch(Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace,
                on: None,
            })
            .await
            .expect("the item is open and the box admits the run")
        else {
            panic!("`StartRun` answers `Started`");
        };
        assert_eq!(
            orch.run(run).await.workspace_id,
            workspace,
            "the run carries the workspace `StartRun` named"
        );
    }
}

/// MOD-125 D5: a run started from a stopped workspace is created `queued`, and its claim is
/// refused `WorkspaceStopped`: no lease, the item `queued`, no note, no step. After the resume
/// the same run's claim starts it.
#[tokio::test]
async fn a_claim_refused_for_a_stopped_workspace_leaves_the_run_queued_and_writes_nothing() {
    let orch = harness().await;
    orch.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            orch.clock.now(),
        )
        .await
        .expect("the workspace exists");
    let notes = orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: Some(ids::WORKSPACE_PLATFORM),
            on: None,
        })
        .await;
    let Err(EngineError::ClaimRefused {
        run,
        claim: Claim::WorkspaceStopped { workspace },
    }) = refused
    else {
        panic!("a stopped workspace refuses the claim, not {refused:?}");
    };
    assert_eq!(workspace, ids::WORKSPACE_PLATFORM);
    let row = orch.run(run).await;
    assert_eq!(row.status, RunStatus::Queued);
    assert_eq!(row.lease_expires_at, None, "never claimed: no lease");
    assert_eq!(orch.item(ids::HTUI_FEAT_3).await.status, Status::Open);
    assert_eq!(orch.state(ids::HTUI_FEAT_3).await, ItemState::Queued);
    assert_eq!(
        orch.store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        notes,
        "no note"
    );
    assert!(orch.steps(run).await.is_empty(), "no step was created");
    assert!(
        orch.store
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("the write answers")
    );
    let outcome = orch
        .claim(run)
        .await
        .expect("the resumed workspace admits the run");
    assert!(
        matches!(outcome, CommandOutcome::Started { run: started, .. } if started == run),
        "{outcome:?}"
    );
}

/// F-21: a claim lands between the cancel's read and its compare-and-set. `cancel_queued`
/// over the stale row answers `None` and writes nothing; `cancel_from_queued`, the command's
/// path from that stale row, then re-reads and takes the leased path, which the claimer's
/// live lease refuses with `LeaseHeld` (finding T9-A1). A fresh `CancelRun` is refused alike.
#[tokio::test]
async fn a_queued_cancel_loses_cleanly_to_a_concurrent_claim() {
    let orch = harness().await;
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = super::Engine::new(
        super::fake_parts(&orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the item is open");
    let stale = orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run was enqueued");
    assert_eq!(stale.status, RunStatus::Queued);

    let claimer = uuid::Uuid::now_v7();
    let claim = orch
        .store
        .claim_run(run, ids::BOX, claimer, orch.clock.now(), TimeDelta::days(1))
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    let steps = orch
        .store
        .run_steps(run)
        .await
        .expect("MemStore never fails a read");

    let cancelled = engine
        .cancel_queued(&stale)
        .await
        .expect("the compare-and-set answers");
    assert!(
        cancelled.is_none(),
        "OQ-4: the run left `queued` first, so the queued cancel writes nothing: {cancelled:?}"
    );
    let refused = engine
        .cancel_from_queued(&stale)
        .await
        .expect_err("the claim won, and its lease is live");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "OQ-4: the stale queued read falls back to the leased path: {refused}"
    );
    let refused = engine
        .dispatch(Command::CancelRun { run })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );

    let row = orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run is there");
    assert_eq!(row.status, RunStatus::Running, "the claimer's walk stands");
    assert!(
        orch.store
            .refresh_lease(run, claimer, TimeDelta::days(1))
            .await
            .expect("MemStore refreshes"),
        "the lease is still the claimer's"
    );
    assert_eq!(
        orch.store
            .run_steps(run)
            .await
            .expect("MemStore never fails a read"),
        steps,
        "no step was cancelled"
    );
    assert_eq!(orch.state(ids::HTUI_FEAT_3).await, ItemState::Running);
}

/// B-6, MOD-144: a queued cancel moves the run to `cancelled` and writes no item row; the
/// cancelled run is skipped, so the item is free and a second `StartRun` on it is admitted.
#[tokio::test]
async fn a_queued_cancel_frees_the_item_and_writes_no_item_row() {
    let orch = harness().await;
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = super::Engine::new(
        super::fake_parts(&orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the item is open");
    assert_eq!(orch.state(ids::HTUI_FEAT_3).await, ItemState::Queued);
    let before = orch.item(ids::HTUI_FEAT_3).await;

    let outcome = engine
        .dispatch(Command::CancelRun { run })
        .await
        .expect("a queued run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { ref rest } if rest.run == RunStatus::Cancelled),
        "{outcome:?}"
    );
    let row = orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("the run is there");
    assert_eq!(row.status, RunStatus::Cancelled);
    assert!(row.finished_at.is_some(), "a cancelled run is finished");
    let after = orch.item(ids::HTUI_FEAT_3).await;
    assert_eq!(
        (after.status, after.version, after.updated_at),
        (before.status, before.version, before.updated_at),
        "MOD-144: the cancel wrote no item row"
    );
    assert_ne!(orch.state(ids::HTUI_FEAT_3).await, ItemState::Queued);

    let again = engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the item is free for a second run");
    assert!(matches!(again, CommandOutcome::Started { .. }), "{again:?}");
}
