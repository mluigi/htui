//! MOD-166 M1 D8: the sweep's memory freshness arm, end to end through the run runtime.
//!
//! The arm runs in the box's executing process only (I-1 is `sweep_once`'s early return), at most
//! once per `memory_sweep_every`, on a tracked task of its own, with the runtime's clock. Each case
//! demotes a person's entry (a finished run whose five failed steps showed it), which the arm
//! flags `Usage`; the pin probe is a scripted one that knows no checkout, so no git runs.
//!
//! The ticker is one hour, so every sweep a case sees is an explicit `sweep_with`.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, Claim, Executor, MemoryBody, MemoryEntry, MemoryEntryId, MemoryKind, MemoryState,
    MemorySubject, NewMemoryEntry, NewRun, NewRunStep, RepoId, RunId, RunMode, RunStatus, StepId,
    StepRole, StepStatus, SuspectReason,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::freshness::{PinCheck, PinFuture, PinProbe};
use htui_orch::{Clock, Isolator};
use htui_store::Backend;
use htui_worker::{ReplySink, Role, RunReply, RunRuntime};
use serde_json::json;
use uuid::Uuid;

/// How long a case waits for the runtime to settle.
const PATIENCE: Duration = Duration::from_secs(20);

/// The answers nobody reads: the sweep is unaddressed.
#[derive(Debug, Clone, Default)]
struct TestSink(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for TestSink {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0.lock().expect("the sink").push((*to, reply));
    }
}

/// A clock that always reads one instant.
#[derive(Debug)]
struct Fixed(DateTime<Utc>);

impl Clock for Fixed {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

/// The instant the runtime's clock reads.
fn noon() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 12, 0, 0)
        .single()
        .expect("a valid instant")
}

/// A probe with no checkout: no head, so no pin is ever checked.
#[derive(Debug, Default)]
struct NoCheckout {
    heads: StdMutex<usize>,
}

impl PinProbe for NoCheckout {
    fn head<'a>(&'a self, _repo: RepoId) -> PinFuture<'a, Option<String>> {
        *self.heads.lock().expect("the probe") += 1;
        Box::pin(async { None })
    }

    fn check<'a>(
        &'a self,
        _repo: RepoId,
        _pinned: &'a str,
        _head: &'a str,
        _paths: &'a [String],
    ) -> PinFuture<'a, PinCheck> {
        Box::pin(async { PinCheck::Unknown })
    }
}

/// The demo with its queued `RUN_2` cancelled, so no sweep claims it.
struct Harness {
    store: MemStore,
}

impl Harness {
    async fn new() -> Self {
        let store = MemStore::demo();
        store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("the seeded run is queued and cancellable");
        Self { store }
    }

    /// A runtime of `role` over the fakes, its ticker an hour, its clock [`noon`], its memory
    /// sweep every `every`.
    fn runtime(&self, role: Role, every: Duration) -> RunRuntime<Backend, TestSink> {
        RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        )
        .with_sweep_every(Duration::from_secs(3600))
        .with_role(role)
        .with_clock(Arc::new(Fixed(noon())))
        .with_memory_sweep_every(every)
        .with_pin_probe(Arc::new(NoCheckout::default()))
    }

    /// One explicit sweep of `runtime`, settled.
    async fn sweep(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.sweep_with(&Backend::memory(self.store.clone()), &TestSink::default());
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
    }

    /// Sets this box's executor.
    async fn executor(&self, executor: Executor) {
        let edited = self
            .store
            .edit_box(
                ids::BOX,
                0,
                BoxEdit {
                    executor: Some(executor),
                    ..BoxEdit::default()
                },
            )
            .await
            .expect("the edit answers");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    }

    /// A person's entry `subject`, shown by five failed steps of a run that then finished: the
    /// sweep finds it demoted.
    async fn demoted(&self, subject: &str) -> MemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        let entry = self
            .store
            .create_memory_entry(
                ids::PROJECT_HTUI,
                NewMemoryEntry {
                    id: MemoryEntryId::new(),
                    kind: MemoryKind::Fact,
                    subject: MemorySubject::new(subject, &scrubber).expect("a subject"),
                    body: MemoryBody::new("Written by a person.", &scrubber).expect("a body"),
                    created_by: ids::USER,
                    box_id: Some(ids::BOX),
                },
            )
            .await
            .expect("the entry is created");
        let snapshot = self
            .store
            .run(ids::RUN_1)
            .await
            .expect("MemStore never fails a read")
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_1 carries a snapshot");
        let run = self
            .store
            .create_run(NewRun {
                id: RunId::new(),
                project_id: ids::PROJECT_HTUI,
                item_id: ids::HTUI_ANA_2,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(snapshot).expect("the snapshot decodes"),
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                workspace_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            })
            .await
            .expect("the run is created")
            .id;
        let owner = Uuid::now_v7();
        assert_eq!(
            self.store
                .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(5))
                .await
                .expect("the claim answers"),
            Claim::Admitted
        );
        let trim = json!({
            "v": 7,
            "sections": [],
            "memory": { "shown": [{ "id": entry.id.to_string(), "version": 1 }], "total": 1 },
        });
        for position in 1..=5 {
            let step = self
                .store
                .create_step(NewRunStep {
                    id: StepId::new(),
                    run_id: run,
                    position,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "implement".to_owned(),
                    agent_id: Some(ids::AGENT_CLAUDE),
                    model: Some("opus".to_owned()),
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                })
                .await
                .expect("the step is created")
                .id;
            self.store
                .set_step_prompt(StepFence::Lease(owner), step, "sha256:shown", &trim)
                .await
                .expect("the prompt is recorded");
            for (from, to) in [
                (StepStatus::Pending, StepStatus::Running),
                (StepStatus::Running, StepStatus::Failed),
            ] {
                assert!(
                    self.store
                        .transition_step(step, from, to, Utc::now())
                        .await
                        .expect("the move answers")
                );
            }
        }
        self.store
            .finish_run(run, RunStatus::Done, None, Utc::now())
            .await
            .expect("the run finishes");
        entry
    }

    /// `entry`'s state, suspicion reason and suspicion instant now.
    async fn state(
        &self,
        entry: &MemoryEntry,
    ) -> (MemoryState, Option<SuspectReason>, Option<DateTime<Utc>>) {
        let head = self
            .store
            .memory_entries(ids::PROJECT_HTUI, None)
            .await
            .expect("MemStore never fails a read")
            .expect("MemStore keeps memory")
            .into_iter()
            .find(|row| row.id == entry.id)
            .expect("the entry is listed");
        let suspect = head.freshness.suspect;
        (
            head.state,
            suspect.map(|s| s.reason),
            suspect.map(|s| s.since),
        )
    }
}

/// The state of a flagged entry: suspect for `Usage` since the runtime clock's [`noon`].
fn flagged() -> (MemoryState, Option<SuspectReason>, Option<DateTime<Utc>>) {
    (
        MemoryState::Suspect,
        Some(SuspectReason::Usage),
        Some(noon()),
    )
}

/// The state of an entry the sweep left alone.
const fn untouched() -> (MemoryState, Option<SuspectReason>, Option<DateTime<Utc>>) {
    (MemoryState::Active, None, None)
}

/// D8, I-1: a process whose role does not execute the box sweeps no memory; the executing one
/// flags the demoted entry, at its own clock's instant.
#[tokio::test]
async fn the_memory_arm_runs_only_in_the_executing_role() {
    let h = Harness::new().await;
    h.executor(Executor::Worker).await;
    let entry = h.demoted("Demoted").await;

    let mut tui = h.runtime(Role::Tui, Duration::ZERO);
    h.sweep(&mut tui).await;
    assert_eq!(h.state(&entry).await, untouched(), "not the TUI's box");

    let mut worker = h.runtime(Role::Worker, Duration::ZERO);
    h.sweep(&mut worker).await;
    assert_eq!(h.state(&entry).await, flagged());
}

/// D8: the arm sweeps at most once per `memory_sweep_every`, on tokio's clock: a second sweep
/// within the period leaves a newly demoted entry alone, and the same runtime sweeps again once
/// the period has passed. Time is paused (the fakes run no child process), so the hour is
/// advanced, not waited.
#[tokio::test(start_paused = true)]
async fn the_memory_arm_honours_its_cadence() {
    let h = Harness::new().await;
    let first = h.demoted("First").await;

    let mut hourly = h.runtime(Role::Tui, Duration::from_secs(3600));
    h.sweep(&mut hourly).await;
    assert_eq!(h.state(&first).await, flagged(), "the first sweep runs");

    let second = h.demoted("Second").await;
    h.sweep(&mut hourly).await;
    assert_eq!(h.state(&second).await, untouched(), "within the hour");

    tokio::time::advance(Duration::from_secs(3600)).await;
    h.sweep(&mut hourly).await;
    assert_eq!(
        h.state(&second).await,
        flagged(),
        "the same runtime, once the hour has passed"
    );

    let mut always = h.runtime(Role::Tui, Duration::ZERO);
    let third = h.demoted("Third").await;
    h.sweep(&mut always).await;
    assert_eq!(h.state(&third).await, flagged());
    let fourth = h.demoted("Fourth").await;
    h.sweep(&mut always).await;
    assert_eq!(
        h.state(&fourth).await,
        flagged(),
        "every sweep, at period zero"
    );
}
