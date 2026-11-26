//! The engine's unit tests: the harness and shared fixtures, then one topic per concern.
#![cfg(test)]

use std::collections::BTreeMap;

use chrono::TimeDelta;
use htui_agent::driver::DriverCaps;
use htui_agent::error::DriverError;
use htui_agent::event::StopReason;
use htui_core::fixtures::ids;
use htui_core::model::{
    BatchId, BoxEdit, Gate, GateOutcome, GraphSnapshot, ItemLink, ItemPatch, ItemState, LinkKind,
    NewRepo, NewRunStep, NewStepGraph, PhaseId, PhasePatch, RepoId, Resolution, RunMode, RunStatus,
    SnapshotCandidate, SnapshotPhase, Status, StepGraphId, StepGraphPhase, StepId, StepRole,
    StepStatus,
};
use htui_core::store::mem::MemFault;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, StepFence, WriteStore as _};

use super::{AgentSelector, FirstCandidate, JudgePrompts, NoSink, Resume, SessionKey};
use crate::command::{Command, CommandOutcome, EngineError, GateAnswer};
use crate::fake::{FakeOrchestrator, ScriptedStep};
use crate::isolate::{Clock as _, IsolateError};
use crate::status::RunFailure;
use crate::walk::required_inputs;

/// MOD-26 I-4's refusal as milestone 1 persisted it in `RunFailure::PromptRefused.reason`,
/// written out literally so the stored reason's bytes are pinned independently of
/// `PersonaNotInSnapshot`'s `Display` (M2 D16, B-15).
const M1_SENTENCE: &str = "persona `reviewer` is not in the run's snapshot, so the step does \
                               not run un-narrowed (MOD-26 I-4)";

/// Everything an `Engine` borrows from a `FakeOrchestrator`, held alive for one test.
///
/// The driver factory is a closure over the orchestrator, which is what `FakeDriver`'s
/// "one script, once" rule needs (blueprint H-12): a fresh driver per `(phase, attempt)`.
/// The `FakeOrchestrator` plus the two edits a case has to make through real writers.
///
/// `dispatch` and `resume` forward to [`super::dispatch_fake`] and [`super::resume_fake`],
/// which is exactly what T5's conformance binding calls — so these tests exercise the wiring
/// and not a second copy of it.
struct Harness {
    orch: FakeOrchestrator,
}

impl Harness {
    async fn new() -> Self {
        Self {
            orch: FakeOrchestrator::demo(),
        }
    }

    async fn dispatch(&self, command: Command) -> Result<CommandOutcome, EngineError> {
        super::dispatch_fake(&self.orch, command).await
    }

    async fn resume(&self, run: htui_core::model::RunId) -> Result<Resume, EngineError> {
        super::resume_fake(&self.orch, run).await
    }

    /// Repoints the item at a clone of its graph whose phases `mutate` has edited.
    ///
    /// **`PhasePatch` carries six fields and `gate`, `retry_limit`, `isolation` and
    /// `fan_out` are none of them** (`model/kind.rs:230-251`), so the blueprint's
    /// `update_phase(review, expected, PhasePatch { gate: Some(Gate::Never), .. })` does not
    /// exist. `create_phase` takes a whole `StepGraphPhase`, so a clone with the row a test
    /// wants is the reachable edit (`graph::override_graph` writes through `replace_graph`
    /// since MOD-137).
    async fn repoint(&self, item: htui_core::model::ItemId, mutate: impl Fn(&mut StepGraphPhase)) {
        let row = self
            .orch
            .store
            .item(item)
            .await
            .expect("MemStore never fails a read")
            .expect("the fixture holds the item");
        let graph = self
            .orch
            .store
            .resolve_graph(item)
            .await
            .expect("MemStore never fails a read")
            .expect("the item resolves to a graph");
        let clone = self
            .orch
            .store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: htui_core::model::GraphScope::Project(row.project_id),
                name: format!("{}-edited", row.key),
                description: "a test's edit of the live graph".to_owned(),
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
            mutate(&mut edited);
            // ck_phase_split_fan_out (MOD-137 D7): `split` follows the edited `fan_out`.
            if edited.split != htui_core::model::Split::Divide {
                edited.split = htui_core::model::Split::for_fan_out(edited.fan_out);
            }
            self.orch
                .store
                .create_phase(&edited)
                .await
                .expect("the clone accepts its phases");
        }
        self.orch
            .store
            .update_item(
                item,
                row.version,
                ItemPatch {
                    step_graph_id: Some(Some(clone.id)),
                    author_id: row.created_by,
                    reason: "a test's edit of the live graph".to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await
            .expect("the item's version is current");
    }

    /// `ids::HTUI_FEAT_3` is seeded `open` with a live `queued` `RUN_2` on it, so `create_run`
    /// refuses `StartRun` (MOD-144: `startable`, no live graph run) until `RUN_2` ends.
    /// Cancelling it writes no item row, and is the one-line prologue every case that walks
    /// `FEAT-3` needs.
    async fn free_feat_3(&self) {
        self.orch
            .store
            .finish_run(
                ids::RUN_2,
                RunStatus::Cancelled,
                None,
                self.orch.clock.now(),
            )
            .await
            .expect("the seeded run is queued and cancellable");
    }

    /// The HTUI project's primary repo, so an undeclared item's scope is that whole repo
    /// (ANA-2 §4.7) rather than nothing.
    async fn add_primary_repo(&self) -> RepoId {
        let repo = RepoId::new();
        self.orch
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
            .expect("the demo project has no repo yet");
        repo
    }

    /// [`Self::add_primary_repo`] under `name`, for a case whose repo slug must reach the
    /// trim record (MOD-10 D5).
    async fn add_primary_repo_named(&self, name: &str) -> RepoId {
        let repo = RepoId::new();
        self.orch
            .store
            .create_repo(NewRepo {
                id: repo,
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
        repo
    }
}

/// A selector that records every `fanout_index` it is asked about and answers the candidate
/// one past it, so a walk that ignored its answer — or asked with the wrong index — is visible.
#[derive(Debug, Default)]
struct IndexSelector {
    asked: std::sync::Mutex<Vec<i32>>,
}

impl AgentSelector for IndexSelector {
    fn select<'c>(
        &self,
        _phase: &SnapshotPhase,
        eligible: &'c [SnapshotCandidate],
        fanout_index: i32,
    ) -> Option<&'c SnapshotCandidate> {
        self.asked
            .lock()
            .expect("no panic holds the selector's lock")
            .push(fanout_index);
        let next = usize::try_from(fanout_index).ok()?.checked_add(1)?;
        eligible.get(next.checked_rem(eligible.len())?)
    }
}

/// Blueprint H-19: `min_budget_for_new_attempt` is unseeded, so only a positive integer is a
/// minimum; `0`, a negative, a string and a float are all silence.
/// A `judge` document whose body is `body`, for [`super::decide`].
fn verdict(body: &str) -> htui_core::model::Document {
    htui_core::model::Document {
        id: htui_core::model::DocumentId::new(),
        item_id: ids::HTUI_ANA_2,
        kind: "judge".to_owned(),
        version: 1,
        title: "judge".to_owned(),
        body: body.to_owned(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: chrono::DateTime::UNIX_EPOCH,
    }
}

/// A gated `prd` phase with no candidates, for tests that fill in only what they read.
fn phase_fixture() -> SnapshotPhase {
    SnapshotPhase {
        position: 0,
        name: "prd".to_owned(),
        fan_out: 1,
        gate: Gate::Always,
        gate_effective: Gate::Always,
        gate_hard: true,
        retry_limit: 1,
        input_kinds: Vec::new(),
        output_kind: "prd".to_owned(),
        isolation: htui_core::model::Isolation::Worktree,
        command_queue: htui_core::model::CommandQueue::Off,
        verify_command: None,
        deadline_seconds: Some(7200),
        template: htui_core::model::SnapshotTemplate {
            name: "prd".to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: Vec::new(),
        judge: None,
        persona: None,
        role: htui_core::model::NodeRole::Step,
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    }
}

/// MOD-164 D11: `steps` less the run's capture row, which a run that failed a step ends with
/// (skipped here: these harnesses set no light model).
fn without_capture(steps: Vec<htui_core::model::RunStep>) -> Vec<htui_core::model::RunStep> {
    steps
        .into_iter()
        .filter(|step| step.node_key.as_deref() != Some(htui_core::model::CAPTURE_KEY))
        .collect()
}

/// Starts `FEAT-3`, which parks at `prd`, and hands back the run and that parked step.
///
/// Every case that wants an error *inside* a walk needs the run id first, and a `StartRun`
/// that fails on its first position never hands one over — so the failure is scripted onto
/// position 1 and reached by approving position 0.
async fn started(harness: &Harness) -> (htui_core::model::RunId, StepId) {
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
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 1);
    (run, steps[0].id)
}

/// `run.graph_snapshot`, decoded, for a case that has to prove which gate it ran under.
async fn snapshot_of(harness: &Harness, run: htui_core::model::RunId) -> GraphSnapshot {
    serde_json::from_value(
        harness
            .orch
            .run(run)
            .await
            .graph_snapshot
            .expect("the walk created the run with a snapshot"),
    )
    .expect("the engine wrote a `GraphSnapshot`")
}

/// A `running` run on `ANA-2` over `FEAT-3`'s snapshot, claimed by this process at the
/// harness clock's instant, so its lease runs one `ttl` from now. Plan D152's lease tests
/// fault the store around it.
async fn leased_run(harness: &Harness) -> htui_core::model::RunId {
    let (parked, _) = started(harness).await;
    let snapshot = snapshot_of(harness, parked).await;
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    let run = htui_core::model::RunId::new();
    let now = harness.orch.clock.now();
    harness
        .orch
        .store
        .create_run(htui_core::model::NewRun {
            workspace_id: None,
            id: run,
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: harness.orch.user(),
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: now,
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("MemStore creates the run");
    assert_eq!(
        harness
            .orch
            .store
            .claim_run(run, ids::BOX, harness.orch.owner(), now, ttl)
            .await
            .expect("MemStore claims"),
        htui_core::model::Claim::Admitted,
        "the run's lease is this process's"
    );
    run
}

/// An `Engine` over the harness's own parts, for a test that drives `walk_leased` or `sweep`
/// directly.
macro_rules! harness_engine {
    ($orch:expr, $engine:ident) => {
        let graphs = $orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| $orch.driver_for_key(key);
        let scrubber = crate::secrets::RunSecrets::new($orch.secret_source());
        let $engine = crate::engine::Engine::new(
            crate::engine::fake_parts(&$orch, &graphs, &driver, &scrubber)
                .await
                .expect("the harness has a box"),
        );
    };
}

/// How plan D131's `plan` step came to be `failed` before the crash.
#[derive(Clone, Copy)]
enum FailedBy {
    /// The gate's own `running -> failed` (`retry_or_fail`), with no `gate_note`.
    Settle,
    /// The sweep's `interrupt_step` with this `gate_note`.
    Sweep(&'static str),
    /// A human's rejection through `answer_gate`, `gate_note` "not like this".
    Human,
}

/// Plan D131's crash (review H2): `prd` answered and `plan` attempt `attempt` `failed` as
/// `by` left it, then the process died before the write that follows a failure — `admit`, the
/// park or `finish_run` — so the run is `running` (its item reads `running`) with nothing
/// live. The park at `prd` released the lease, so a restarted process's sweep adopts the run.
async fn failed_under_a_running_run(
    harness: &Harness,
    attempt: i32,
    by: FailedBy,
) -> (htui_core::model::RunId, StepId) {
    let (run, prd) = started(harness).await;
    let store = &harness.orch.store;
    let now = harness.orch.clock.now();
    assert!(
        store
            .answer_gate(prd, GateOutcome::Approved, None, now)
            .await
            .expect("MemStore takes the answer")
    );
    let plan = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 1,
            attempt,
            fanout_index: 0,
            phase_name: "plan".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("sonnet".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("`(1, attempt, 0)` is free");
    assert!(
        store
            .transition_step(plan.id, StepStatus::Pending, StepStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    let failed = match by {
        FailedBy::Settle => {
            store
                .transition_step(plan.id, StepStatus::Running, StepStatus::Failed, now)
                .await
        }
        FailedBy::Sweep(note) => store.interrupt_step(plan.id, note, now).await,
        FailedBy::Human => {
            assert!(
                store
                    .transition_step(
                        plan.id,
                        StepStatus::Running,
                        StepStatus::AwaitingApproval,
                        now
                    )
                    .await
                    .expect("MemStore takes the move")
            );
            store
                .answer_gate(
                    plan.id,
                    GateOutcome::Rejected,
                    Some("not like this".to_owned()),
                    now,
                )
                .await
        }
    };
    assert!(failed.expect("MemStore takes the failure"));
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    (run, plan.id)
}

/// `FEAT-3` with `prd` fanned out to two under its `always` gate: the group parks for a human
/// at position 0 (plan D49(2)). Hands back the run and the slot's two candidates, by index.
async fn parked_group(harness: &Harness) -> (htui_core::model::RunId, [StepId; 2]) {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.retry_limit = 1;
            }
        })
        .await;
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
        "an `always` group parks for a human"
    );
    let steps = harness.orch.steps(run).await;
    let member = |index: i32| {
        steps
            .iter()
            .find(|step| step.fanout_index == index)
            .expect("the group has both indices")
            .id
    };
    (run, [member(0), member(1)])
}

/// `StartRun` on `FEAT-3` under a [`SpecSpy`]: what stage 4 handed the driver, spec and
/// prompt. The spy refuses to start, so the walk ends there.
async fn spied_start(orch: &FakeOrchestrator) -> (htui_agent::driver::SessionSpec, String) {
    let seen: SpySlot = SpySlot::default();
    let graphs = orch.graphs();
    let spy = seen.clone();
    let driver = move |_candidate: &SnapshotCandidate,
                       _key: &SessionKey<'_>|
          -> Box<dyn htui_agent::driver::AgentDriver> {
        Box::new(SpecSpy { seen: spy.clone() })
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = super::Engine::new(
        super::fake_parts(orch, &graphs, &driver, &scrubber)
            .await
            .expect("the fixture holds a box"),
    );
    let refused = engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("the spy refuses to start");
    assert!(matches!(refused, EngineError::Driver(_)), "{refused}");

    let mut seen = seen.lock().expect("no panic holds the spy's lock").clone();
    assert_eq!(seen.len(), 1, "one step, one start");
    seen.pop().expect("stage 4 built a spec")
}

/// MOD-26: binds `persona` to `item`'s phase `phase` through `update_phase` (plan D5).
async fn bind_persona(
    orch: &FakeOrchestrator,
    item: htui_core::model::ItemId,
    phase: &str,
    persona: htui_core::model::PersonaId,
) {
    let graph = orch
        .store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let row = &graph
        .phases
        .iter()
        .find(|row| row.phase.name == phase)
        .expect("the graph names the phase")
        .phase;
    let outcome = orch
        .store
        .update_phase(
            row.id,
            row.updated_at,
            PhasePatch {
                persona: Some(Some(persona)),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the persona names a row");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the phase's version is current: {outcome:?}"
    );
}

fn harness_steps() -> htui_core::model::RunStep {
    htui_core::fixtures::demo_data()
        .steps
        .into_iter()
        .find(|step| step.run_id == ids::RUN_1 && step.position == 0)
        .expect("RUN_1 has a step at position 0")
}

/// A [`super::RunFence`] holding exactly the runs it names, as the worker's `RunLocks` would
/// for a run whose command is live.
struct Held(Vec<htui_core::model::RunId>);

impl super::RunFence for Held {
    type Guard = ();

    fn hold(&self, run: htui_core::model::RunId) -> Option<()> {
        (!self.0.contains(&run)).then_some(())
    }
}

/// Sets `item`'s `required_tags` through `update_item`, at its current version.
async fn require_tags(harness: &Harness, item: htui_core::model::ItemId, tags: &[&str]) {
    let row = harness
        .orch
        .store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    let outcome = harness
        .orch
        .store
        .update_item(
            item,
            row.version,
            ItemPatch {
                required_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                author_id: row.created_by,
                reason: "a test's required tags".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the patch is valid");
    assert!(
        matches!(outcome, htui_core::store::UpdateOutcome::Updated(_)),
        "the item's version is current"
    );
}

/// MOD-130 M2: the target a run recorded and the box it names, for the cascade tests.
async fn recorded_target(
    harness: &Harness,
    run: htui_core::model::RunId,
) -> (
    Option<htui_core::model::TargetId>,
    Option<htui_core::model::TargetSource>,
    htui_core::model::BoxId,
) {
    let row = harness
        .orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    (row.target_id, row.target_source, row.target_box_id)
}

/// MOD-130 M2: sets a project's target (`set_project_target`) at its current `updated_at`.
async fn set_project_target(
    harness: &Harness,
    project: htui_core::model::ProjectId,
    target: Option<htui_core::model::TargetId>,
) {
    let row = harness
        .orch
        .store
        .project(project)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the project");
    let set = harness
        .orch
        .store
        .set_project_target(project, row.updated_at, target)
        .await
        .expect("the project accepts the target");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
}

// -- MOD-7 milestone 4: excerpts reach a phase prompt (D107-D109, D125, D133) ---------------

/// `FEAT-3`'s `touched_paths`, set through the real writer.
async fn touch_feat_3(harness: &Harness, paths: &[&str]) {
    let row = harness.orch.item(ids::HTUI_FEAT_3).await;
    harness
        .orch
        .store
        .update_item(
            row.id,
            row.version,
            ItemPatch {
                touched_paths: Some(paths.iter().map(|path| (*path).to_owned()).collect()),
                author_id: row.created_by,
                reason: "a test's touched paths".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Writes `dir/<repo>/<file>` and every directory above it.
fn write_tree(dir: &std::path::Path, repo: RepoId, file: &str, body: &str) {
    let path = dir.join(repo.to_string()).join(file);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
    std::fs::write(path, body).expect("write");
}

/// The prologue every excerpt case shares: the primary repo `htui` holding `src/lib.rs` with
/// `body` in a real tree under `dir`, the fake isolator rooted there, `FEAT-3` touching that
/// file, and `FEAT-3` parked at `prd` (`skills_prologue`).
async fn excerpt_prologue(
    harness: &Harness,
    dir: &std::path::Path,
    body: &str,
) -> (
    RepoId,
    htui_core::model::Run,
    GraphSnapshot,
    htui_core::model::RunStep,
) {
    let repo = harness.add_primary_repo().await;
    write_tree(dir, repo, "src/lib.rs", body);
    harness.orch.isolator.root_trees_at(dir);
    touch_feat_3(harness, &["src/lib.rs"]).await;
    let (row, snapshot, prd) = skills_prologue(harness).await;
    (repo, row, snapshot, prd)
}

// -- MOD-9 D44: skills reach the run -------------------------------------------------------

/// The prologue every skills case shares (blueprint §4.6, D67): `FEAT-3` parked at `prd`, its
/// run row, its decoded snapshot and the parked `prd` step, which recorded a seq-0 prompt.
async fn skills_prologue(
    harness: &Harness,
) -> (
    htui_core::model::Run,
    GraphSnapshot,
    htui_core::model::RunStep,
) {
    let (run, prd) = started(harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(harness, run).await;
    let step = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.id == prd)
        .expect("the parked `prd` step");
    (row, snapshot, step)
}

/// The `(name, version, active, reason)` of each recorded choice, in order.
fn choice_rows(
    choices: &[htui_core::model::SkillChoice],
) -> Vec<(String, Option<i32>, bool, htui_core::model::ChoiceReason)> {
    choices
        .iter()
        .map(|choice| {
            (
                choice.name.clone(),
                choice.version,
                choice.active,
                choice.reason,
            )
        })
        .collect()
}

async fn phase_of(orch: &FakeOrchestrator) -> SnapshotPhase {
    let item = orch
        .store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds FEAT-1");
    crate::graph::resolve(
        &orch.store,
        &orch.graphs(),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        orch.box_id(),
        None,
    )
    .await
    .expect("the stand-in supplies rung 1")
    .snapshot
    .phases
    .remove(0)
}

/// What a [`SpecSpy`] saw: stage 4's spec and the prompt of every start, in start order.
type SpySlot = std::sync::Arc<std::sync::Mutex<Vec<(htui_agent::driver::SessionSpec, String)>>>;

/// An [`AgentDriver`](htui_agent::driver::AgentDriver) that records its `SessionSpec` and its
/// prompt and then refuses, so a test can read stage 4's arguments without opening a session.
#[derive(Debug)]
struct SpecSpy {
    seen: SpySlot,
}

impl htui_agent::driver::AgentDriver for SpecSpy {
    fn name(&self) -> &str {
        "spec-spy"
    }

    fn caps(&self) -> DriverCaps {
        htui_agent::fake::FakeDriver::full_caps()
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        Box::pin(async move {
            self.seen
                .lock()
                .expect("no panic holds the spy's lock")
                .push((spec, prompt));
            Err(DriverError::Spawn("the spy never starts".to_owned()))
        })
    }
}

/// MOD-42 T3 (blueprint §7.6): the engine over `drive` — the agent's own policy (D9), the
/// relay of a stage-3 request to another client (D3, D4), and a run's control (D10, I-6),
/// end to end over the fake harness. Every case runs on paused time: `drive` polls a parked
/// row every `RELAY_POLL` (B-18), and the second client polls `relay_view` every 100 ms.
mod relay;

/// MOD-11 T6 (D4, D10, D19, B-9, B-17, B-18): the engine's tool seam over a
/// [`FakeToolHost`](crate::fake::FakeToolHost). The host records every scope it opened and
/// lends a spec with a fake token; a session scripted with
/// [`writes_through_tools`](FakeOrchestrator::writes_through_tools) writes its document through
/// the scope's fence in `start`, as `document_write` would, while the harness sink writes
/// nothing (`done_without_output`), which is production's `author: None`.
mod tool_host;

/// MOD-127 M2 T6 (D3, D6, D7, D10): the servers a run froze at `StartRun` are the servers a
/// step launches, after htui's own, and the step's prompt record names each of them.
mod mcp_launch;

/// MOD-127 M3 T7 (D7, D9, D10): a run's frozen commands reach its phase prompts, its frozen
/// env presets its agents' environment, and the step record names each choice.
mod toolbox_launch;

/// MOD-10 M3 T4 (D11-D13, blueprint A-1, A-2, A-11): a walk's secrets, resolved at its first
/// live path's entry, injected into every session's env and masking everything it persists;
/// a refusal fails the run before any agent starts.
mod run_secrets;

/// MOD-143 T4 (S10-S13): a subgraph node walked end to end on the `MemStore` harness, real
/// time. The family: an umbrella item over the graph `plan → kids → review`, `kids` a subgraph
/// node over the one-step child graph `build`, and three open `parent` children.
mod subgraph_walk;

mod admission;
mod candidates;
mod cleanup;
mod close_out;
mod dispatch;
mod enqueue;
mod excerpts;
mod glob_skills;
mod lease;
mod phase_walk;
mod resume;
mod session_spec;
mod skills;
mod stale_answers;
mod stale_writes;
mod stop;
mod sweep;
mod targets;
mod unpark;
