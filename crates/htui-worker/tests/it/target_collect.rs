//! MOD-132 M2 P10: the `collect` verb and the command poll's collect arm, end to end through the
//! run runtime.
//!
//! A driven run (its target is a child box of this one) is walked to its park at `collect` by the
//! `FakeOrchestrator`, over the store the runtime serves. A `Collect` served by the process that
//! drives the run writes the request and collects at once, in the same task, so the run ends
//! `done`. A `Collect` served by a process that does not execute the box (a TUI on a `worker` box)
//! only writes `requested`; the executing process's next command poll collects it. A `Collect` of
//! a run that is not parked answers the engine's `NotCollecting` sentence, and the poll leaves a
//! run of a stopped workspace alone until the workspace resumes.
//!
//! The ticker is one hour, so every sweep or poll a case sees is an explicit call.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, COLLECT_KEY, CollectConsent, CollectSettle, CollectState, Executor, Gate, ItemId,
    ItemPatch, KeyQualifier, NewItem, NewRepo, NewRun, NewStepGraph, PhaseId, ResolvedTarget,
    RunCollect, RunId, RunMode, RunStatus, Scope, Split, StepGraphId, StepGraphPhase, StepStatus,
    StopMode, WaitingCandidate, WaitingCollect,
};
use htui_core::store::{
    CasOutcome, CollectBundleAccess as _, MemStore, ReadStore as _, StepFence, WriteStore as _,
};
use htui_orch::command::{not_waiting_to_collect, nothing_to_collect};
use htui_orch::fake::{
    FakeIsolator, FakeOrchestrator, FakeTargets, FakeVerifier, ScriptedStep, TargetCall,
};
use htui_orch::isolate::Clock as _;
use htui_orch::target::ops::TargetOps;
use htui_orch::{Command, CommandOutcome, Isolator};
use htui_store::Backend;
use htui_worker::{
    CollectAsk, CollectQuestion, LiveChats, OrchReply, OrchRequest, ReplySink, Role, RunReply,
    RunRequest, RunRuntime, WaitingReason, collect_facts,
};

/// How long a case waits for the runtime to settle.
pub(super) const PATIENCE: Duration = Duration::from_secs(20);

/// The address a `Collect` request is answered at.
const COLLECT_ADDR: u64 = 11;

/// Every answer, by address.
#[derive(Debug, Clone, Default)]
pub(super) struct TestSink(pub(super) Arc<StdMutex<Vec<(u64, RunReply)>>>);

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

/// The demo fixture under a `FakeOrchestrator`, with `FEAT-3` ungated, `review` approving, a
/// primary repo in the project, the queued `RUN_2` cancelled, and the driven target seeded. The
/// runtimes of a case serve the orchestrator's store, read its clock and collect through its
/// `FakeTargets`.
struct Harness {
    orch: FakeOrchestrator,
    isolator: Arc<FakeIsolator>,
}

impl Harness {
    async fn new() -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        ungate(&orch.store, ids::HTUI_FEAT_3).await;
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));
        orch.store
            .create_repo(NewRepo {
                id: htui_core::model::RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "htui".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
        orch.driven().await;
        Self {
            orch,
            isolator: Arc::new(FakeIsolator::new()),
        }
    }

    fn host(&self) -> Backend {
        Backend::memory(self.orch.store.clone())
    }

    /// A runtime of `role` over the fakes and the harness's targets, its ticker an hour.
    fn runtime(&self, role: Role) -> RunRuntime<Backend, TestSink> {
        RunRuntime::with_parts(
            Arc::clone(&self.isolator) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        )
        .with_targets(Arc::clone(&self.orch.targets) as Arc<dyn TargetOps>)
        .with_clock(Arc::new(self.orch.clock.clone()))
        .with_sweep_every(Duration::from_secs(3600))
        .with_role(role)
    }

    /// `FEAT-3` enqueued on the driven target, not claimed.
    async fn queued(&self) -> RunId {
        self.orch
            .enqueue_driven(ids::HTUI_FEAT_3)
            .await
            .expect("the driven target is runnable in tests")
    }

    /// `run` claimed and walked by the orchestrator to its park at `collect`.
    async fn park(&self, run: RunId) {
        match self
            .orch
            .claim(run)
            .await
            .expect("the driven run is claimed")
        {
            CommandOutcome::Started { rest, .. } => {
                assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
            }
            other => panic!("`claim` answers `Started`, not {other:?}"),
        }
        assert_eq!(self.states(run).await, [CollectState::Waiting]);
    }

    /// A driven run of a fresh item, started from the `platform` workspace, parked at
    /// `collect`. `enqueue_driven` starts from no workspace, so the run is created over the
    /// snapshot, scope and target of a queued `FEAT-3` run, which is then cancelled.
    async fn parked_in_workspace(&self) -> RunId {
        let template = self.queued().await;
        let row = self.run(template).await;
        self.orch
            .store
            .finish_run(template, RunStatus::Cancelled, None, self.orch.clock.now())
            .await
            .expect("the template run is queued and cancellable");
        let item = self
            .orch
            .store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: "collected in a workspace".to_owned(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the item mints")
            .id;
        let run = self
            .orch
            .store
            .create_run(NewRun {
                id: RunId::new(),
                project_id: ids::PROJECT_HTUI,
                item_id: item,
                mode: RunMode::Manual,
                target_box_id: row.target_box_id,
                executing_box_id: row.executing_box_id,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(row.graph_snapshot.expect("a graph run"))
                    .expect("the snapshot decodes"),
                repo_scope: row.repo_scope.clone(),
                queued_at: self.orch.clock.now(),
                batch_id: None,
                workspace_id: Some(ids::WORKSPACE_PLATFORM),
                target: Some(ResolvedTarget {
                    target: row.target_id.expect("a driven run names its target"),
                    source: row.target_source.expect("and where it came from"),
                }),
                parent_run_id: None,
                parent_step_id: None,
            })
            .await
            .expect("the run is created")
            .id;
        self.park(run).await;
        run
    }

    async fn run(&self, run: RunId) -> htui_core::model::Run {
        self.orch
            .store
            .run(run)
            .await
            .expect("MemStore never fails a read")
            .expect("the run is there")
    }

    /// The states of `run`'s `run_collect` rows.
    async fn states(&self, run: RunId) -> Vec<CollectState> {
        self.orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|row| row.state)
            .collect()
    }

    /// `run`'s `run_collect` rows.
    async fn rows(&self, run: RunId) -> Vec<RunCollect> {
        self.orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read")
    }

    /// The waiting candidates of the demo project.
    async fn candidates(&self) -> Vec<WaitingCandidate> {
        self.orch
            .store
            .waiting_candidates(&project_scope())
            .await
            .expect("MemStore never fails a read")
    }

    /// The Runs pane's `collect` verdict of `run`, an item of `FEAT-3`'s, online.
    async fn collect_verdict(&self, item: ItemId, run: RunId) -> Result<CollectAsk, String> {
        htui_worker::actions(&self.host(), item, &LiveChats::default())
            .await
            .expect("the item's verdicts read")
            .runs
            .remove(&run)
            .expect("the run has its verdicts")
            .collect
    }

    /// `run`'s rows requested, then each settled as `settle` answers it, unleased.
    async fn settle(&self, run: RunId, settle: impl Fn(&RunCollect) -> CollectSettle) {
        assert!(
            matches!(
                self.orch
                    .store
                    .request_collect(run, &[], ids::USER, self.orch.clock.now())
                    .await
                    .expect("the run is parked"),
                htui_core::model::RequestCollect::Requested(_)
            ),
            "the request moves the rows"
        );
        for row in self.rows(run).await {
            assert!(
                self.orch
                    .store
                    .settle_collect(
                        StepFence::Unleased,
                        run,
                        row.repo_id,
                        &settle(&row),
                        self.orch.clock.now(),
                    )
                    .await
                    .expect("the parked run holds no lease"),
                "the row settles"
            );
        }
    }

    /// How many `collect`s the targets were asked for.
    fn collects(&self) -> usize {
        self.orch
            .targets
            .calls()
            .into_iter()
            .filter(|call| matches!(call, TargetCall::Collect { .. }))
            .count()
    }

    /// `Collect` of `run`, served by `runtime` and settled: the command's one answer.
    async fn collect(&self, runtime: &mut RunRuntime<Backend, TestSink>, run: RunId) -> RunReply {
        let sink = TestSink::default();
        let request = RunRequest::Orch(OrchRequest::Command(Command::Collect {
            run,
            consents: Vec::new(),
        }));
        let _ = runtime
            .serve_request(
                &self.host(),
                &sink,
                COLLECT_ADDR,
                request,
                &LiveChats::default(),
            )
            .await;
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
        let answers: Vec<RunReply> = sink
            .0
            .lock()
            .expect("the sink")
            .iter()
            .filter(|(to, _)| *to == COLLECT_ADDR)
            .map(|(_, reply)| reply.clone())
            .collect();
        let [answer] = &answers[..] else {
            panic!("one answer: {answers:?}");
        };
        answer.clone()
    }

    /// One command poll of `runtime`, settled.
    async fn poll(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.poll_commands_with(&self.host(), &TestSink::default(), LiveChats::default());
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
    }

    /// Sets this box's executor.
    async fn executor(&self, executor: Executor) {
        let version = self
            .orch
            .store
            .boxes()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|record| record.row.id == ids::BOX)
            .expect("this box is the user's")
            .row
            .edit_version;
        let edited = self
            .orch
            .store
            .edit_box(
                ids::BOX,
                version,
                BoxEdit {
                    executor: Some(executor),
                    ..BoxEdit::default()
                },
            )
            .await
            .expect("the edit answers");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    }
}

/// The demo `htui` project alone.
fn project_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    }
}

/// `item`'s graph cloned with every phase ungated, and pointed at by the item.
pub(super) async fn ungate(store: &MemStore, item: ItemId) {
    let row = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    let graph = store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let id = StepGraphId::new();
    let clone = store
        .create_step_graph(NewStepGraph {
            id,
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-collect-{id}", row.key),
            description: "a collect case's ungated graph".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        edited.gate = Gate::Never;
        if edited.split != Split::Divide {
            edited.split = Split::for_fan_out(edited.fan_out);
        }
        store
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    store
        .update_item(
            item,
            row.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a collect case's ungated graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Whether `answer` is `CollectRequested` for `run`.
fn requested(answer: &RunReply, run: RunId) -> bool {
    matches!(
        answer,
        RunReply::Orch(OrchReply::Done(outcome))
            if matches!(**outcome, CommandOutcome::CollectRequested { run: id } if id == run)
    )
}

/// P10: a `Collect` served by the process that drives the run writes the request and collects at
/// once, in the same task: every repo is collected and the run ends `done`. A poll after it finds
/// nothing to collect.
#[tokio::test]
async fn a_collect_on_the_driving_process_collects_at_once() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    let mut runtime = h.runtime(Role::Tui);

    let answer = h.collect(&mut runtime, run).await;

    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(h.collects(), 1, "collected once, by the command's own task");
    assert_eq!(h.states(run).await, [CollectState::Collected]);
    assert_eq!(h.run(run).await.status, RunStatus::Done);

    h.poll(&mut runtime).await;
    assert_eq!(h.collects(), 1, "nothing is left for the poll");
}

/// MOD-47 M3 T7a: the hand-over a `Collect` tries first answers `false` for a run that is not an
/// enrolled one, so a driven run is collected exactly as before and its executing box is unchanged.
#[tokio::test]
async fn a_driven_run_is_not_handed_over_and_collects_as_before() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    let before = h.run(run).await.executing_box_id;
    let handed = h
        .orch
        .store
        .hand_over_collect(run, ids::BOX)
        .await
        .expect("the hand-over is answered");
    assert!(!handed, "only a parked enrolled run is handed over");
    assert_eq!(h.run(run).await.executing_box_id, before);

    let mut runtime = h.runtime(Role::Tui);
    let answer = h.collect(&mut runtime, run).await;

    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(h.collects(), 1);
    assert_eq!(h.states(run).await, [CollectState::Collected]);
    let after = h.run(run).await;
    assert_eq!(after.status, RunStatus::Done);
    assert_eq!(after.executing_box_id, before, "nothing took the run over");
}

/// P10, I-1: on a `worker` box the TUI's `Collect` only writes `requested`; the worker's next
/// command poll collects it, and the run ends `done`.
#[tokio::test]
async fn a_collect_from_a_process_that_does_not_execute_the_box_is_left_to_the_poll() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    h.executor(Executor::Worker).await;

    let mut tui = h.runtime(Role::Tui);
    let answer = h.collect(&mut tui, run).await;
    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(h.collects(), 0, "the TUI does not execute this box");
    assert_eq!(h.states(run).await, [CollectState::Requested]);
    assert_eq!(h.run(run).await.status, RunStatus::AwaitingApproval);

    h.poll(&mut tui).await;
    assert_eq!(h.collects(), 0, "nor does its poll collect");

    let mut worker = h.runtime(Role::Worker);
    h.poll(&mut worker).await;
    assert_eq!(h.collects(), 1);
    assert_eq!(h.states(run).await, [CollectState::Collected]);
    assert_eq!(h.run(run).await.status, RunStatus::Done);
}

/// R1 F2: a collect that settled every repo home and died before it unparked the run leaves it
/// parked with no `requested` row. The executing process's command poll finds it all the same
/// and its collect ends the run `done`, asking the target for nothing again.
#[tokio::test]
async fn the_poll_finishes_a_collect_that_died_before_its_unpark() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    h.executor(Executor::Worker).await;
    assert!(
        h.orch
            .store
            .request_collect(run, &[], ids::USER, h.orch.clock.now())
            .await
            .expect("the run is parked")
            == htui_core::model::RequestCollect::Requested(1),
        "the request moves the one row"
    );
    let repo = h
        .orch
        .store
        .run_collects(run)
        .await
        .expect("MemStore never fails a read")[0]
        .repo_id;
    assert!(
        h.orch
            .store
            .settle_collect(
                StepFence::Unleased,
                run,
                repo,
                &CollectSettle::Collected {
                    tip: FakeTargets::tip_of(repo),
                },
                h.orch.clock.now(),
            )
            .await
            .expect("the parked run holds no lease"),
        "the dead collect settled the row"
    );
    assert_eq!(h.states(run).await, [CollectState::Collected]);
    assert_eq!(h.run(run).await.status, RunStatus::AwaitingApproval);

    let mut worker = h.runtime(Role::Worker);
    h.poll(&mut worker).await;
    assert_eq!(
        h.collects(),
        0,
        "the repo is home: nothing is collected again"
    );
    assert_eq!(h.run(run).await.status, RunStatus::Done);
}

/// P10: a `Collect` of a run that is not parked at `collect` answers the engine's
/// `NotCollecting` sentence and writes nothing.
#[tokio::test]
async fn a_collect_of_a_run_that_is_not_parked_is_refused() {
    let h = Harness::new().await;
    let run = h.queued().await;
    let mut runtime = h.runtime(Role::Tui);

    let answer = h.collect(&mut runtime, run).await;

    let RunReply::Failed { request, message } = &answer else {
        panic!("a refusal: {answer:?}");
    };
    assert_eq!(*request, "collect");
    assert_eq!(
        *message,
        format!(
            "run {run} cannot be collected: {}",
            not_waiting_to_collect(RunStatus::Queued)
        )
    );
    assert_eq!(h.collects(), 0);
    assert_eq!(h.run(run).await.status, RunStatus::Queued);
}

/// P10 (MOD-125 M2 D7): the poll leaves a requested collect of a stopped workspace's run alone,
/// and collects it once the workspace resumes; a `Collect` served while it is stopped is refused
/// before anything is written.
#[tokio::test]
async fn the_poll_skips_a_collect_of_a_stopped_workspace() {
    let h = Harness::new().await;
    let run = h.parked_in_workspace().await;
    h.executor(Executor::Worker).await;
    let mut tui = h.runtime(Role::Tui);
    let answer = h.collect(&mut tui, run).await;
    assert!(requested(&answer, run), "{answer:?}");
    assert_eq!(h.states(run).await, [CollectState::Requested]);

    h.orch
        .store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            h.orch.clock.now(),
        )
        .await
        .expect("the workspace stops");
    let mut worker = h.runtime(Role::Worker);
    h.poll(&mut worker).await;
    assert_eq!(h.collects(), 0, "a stopped workspace is not collected");
    assert_eq!(h.states(run).await, [CollectState::Requested]);
    assert_eq!(h.run(run).await.status, RunStatus::AwaitingApproval);

    let answer = h.collect(&mut tui, run).await;
    assert!(
        matches!(&answer, RunReply::Failed { request: "collect", message }
            if message.contains("stopped")),
        "{answer:?}"
    );

    assert!(
        h.orch
            .store
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("the workspace resumes")
    );
    h.poll(&mut worker).await;
    assert_eq!(h.collects(), 1);
    assert_eq!(h.run(run).await.status, RunStatus::Done);
}

/// MOD-132 M3 P5: `collect_facts` reads the `run_collect` rows of a run parked at its `collect`
/// stage, named by repo, and the waiting list words the `collect` row by them. A run the
/// candidate does not hold parked at `collect` is not read, whatever rows the store holds.
#[tokio::test]
async fn collect_facts_fills_only_runs_parked_at_collect() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    let rows = h.rows(run).await;

    let mut candidates = h.candidates().await;
    let at = candidates
        .iter()
        .position(|candidate| candidate.runs.iter().any(|(row, _)| row.id == run))
        .expect("the parked run's item is a candidate");
    assert!(
        candidates
            .iter()
            .all(|candidate| candidate.collects.is_empty()),
        "the store's read leaves the facts empty"
    );
    let mut walking = candidates[at].clone();
    walking.runs[0].0.status = RunStatus::Running;
    let mut gate_parked = candidates[at].clone();
    for step in &mut gate_parked.runs[0].1 {
        if step.node_key.as_deref() == Some(COLLECT_KEY) {
            step.status = StepStatus::Running;
        }
    }
    candidates.push(walking);
    candidates.push(gate_parked);

    collect_facts(&h.orch.store, &mut candidates)
        .await
        .expect("MemStore never fails a read");

    assert_eq!(
        candidates[at].collects,
        vec![WaitingCollect {
            repo_name: "htui".to_owned(),
            row: rows[0].clone(),
        }]
    );
    let others: Vec<&WaitingCandidate> = candidates
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != at)
        .map(|(_, candidate)| candidate)
        .collect();
    assert!(
        others.iter().all(|candidate| candidate.collects.is_empty()),
        "only a run parked at `collect` is read"
    );

    let view = htui_worker::waiting(
        &project_scope(),
        1,
        &candidates[at..=at],
        Some(&[]),
        &[],
        &[],
        &KeyQualifier::default(),
    );
    let collect: Vec<(&str, &str)> = view
        .rows
        .iter()
        .filter(|row| row.reason == WaitingReason::Collect)
        .map(|row| (row.step_label.as_str(), row.text.as_str()))
        .collect();
    assert_eq!(collect, [("collect branch", "`htui` ready to collect")]);
    // MOD-132 M3 R1: no `u` row beside it; `run_resumable` refuses a run parked at `collect`.
    assert_eq!(
        view.rows.iter().map(|row| row.reason).collect::<Vec<_>>(),
        [WaitingReason::Collect],
        "the parked stage is a `collect` row, no gate: {view:?}"
    );
}

/// MOD-132 M3 P6: a parked run asks nothing until a collect finds what needs the person's
/// confirmation; then the verdict asks one question per `needs_consent` repo, its consent the
/// row's own (`CollectConsent::asked`), and a yes sends exactly those consents.
#[tokio::test]
async fn actions_asks_for_each_needs_consent_repo() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    assert_eq!(
        h.collect_verdict(ids::HTUI_FEAT_3, run).await,
        Ok(CollectAsk::default()),
        "a waiting repo is collected with no question"
    );

    let rewritten = "b".repeat(40);
    h.settle(run, |row| CollectSettle::NeedsConsent {
        tip: FakeTargets::tip_of(row.repo_id),
        rewritten_from: Some(rewritten.clone()),
        local_tip: Some(rewritten.clone()),
        config_paths: vec![".envrc".to_owned()],
    })
    .await;
    let [row] = &h.rows(run).await[..] else {
        panic!("one repo");
    };
    assert_eq!(row.state, CollectState::NeedsConsent);
    let consent = CollectConsent::asked(row).expect("a needs_consent row asks");
    assert!(consent.force, "the rewrite is asked for");

    let ask = h
        .collect_verdict(ids::HTUI_FEAT_3, run)
        .await
        .expect("a needs_consent repo is requestable");

    assert_eq!(
        ask.questions,
        vec![CollectQuestion {
            repo: row.repo_id,
            repo_name: "htui".to_owned(),
            local_branch: row.local_branch.clone(),
            consent: consent.clone(),
        }]
    );
    assert_eq!(ask.consents(), vec![(row.repo_id, consent)]);
}

/// MOD-132 M3 P6: with every repo `requested` there is nothing left to request, and the verdict
/// carries the engine's `nothing_to_collect` sentence; with every repo home it stays enabled,
/// since the request finishes the run (M2 R1 F2).
#[tokio::test]
async fn actions_refuses_a_run_whose_rows_are_all_requested() {
    let h = Harness::new().await;
    let run = h.queued().await;
    h.park(run).await;
    h.orch
        .store
        .request_collect(run, &[], ids::USER, h.orch.clock.now())
        .await
        .expect("the run is parked");
    assert_eq!(h.states(run).await, [CollectState::Requested]);

    assert_eq!(
        h.collect_verdict(ids::HTUI_FEAT_3, run).await,
        Err(format!(
            "run {run} cannot be collected: {}",
            nothing_to_collect()
        ))
    );

    let repo = h.rows(run).await[0].repo_id;
    assert!(
        h.orch
            .store
            .settle_collect(
                StepFence::Unleased,
                run,
                repo,
                &CollectSettle::Collected {
                    tip: FakeTargets::tip_of(repo),
                },
                h.orch.clock.now(),
            )
            .await
            .expect("the parked run holds no lease")
    );
    assert_eq!(h.run(run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        h.collect_verdict(ids::HTUI_FEAT_3, run).await,
        Ok(CollectAsk::default()),
        "every repo home: the request finishes the run"
    );
}
