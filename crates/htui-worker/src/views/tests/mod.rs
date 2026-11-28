//! Tests of `views`.
#![cfg(test)]

use chrono::{DateTime, Duration, Utc};
use htui_core::fixtures::{demo_at, demo_data, ids};
use htui_core::model::{
    BoxId, COLLECT_KEY, COLLECT_POSITION, CloseOutWaiting, CollectState, CoordinatorOwner,
    GateOutcome, GraphSnapshot, IntegrateMode, Item, ItemId, ItemState, KeyQualifier, PermissionId,
    PermissionStatus, ProjectId, RefusedLanding, RelaySessionId, RepoId, Run, RunCollect, RunId,
    RunMode, RunStatus, RunStep, Scope, Status, StepId, StepPermission, StepRole, StepStatus,
    TargetId, WaitingCandidate, WaitingCollect, WaitingPermission, WaitingSubject,
    latest_graph_run,
};
use htui_core::model::{
    DraftId, DraftRef, DraftSubject, RequirementDraftOp, Resolution, StatusRequestId, WaitingDraft,
    WaitingStatusRequest,
};
use htui_core::store::{MemStore, ReadStore as _, StoreError, WriteStore as _};
use htui_orch::conformance::Orchestrate as _;
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::{Clock as _, Command, CommandOutcome, EngineError, GateAnswer, UnblockCase};

use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    CLOSE_OUT_TEXT, COLLECT_LABEL, COLLECT_TEXT, CollectAsk, Enabled, FOLLOW_TEXT, GATE_TEXT,
    ItemActions, LANDING_HINT, LiveChats, PERMISSION_TEXT, REOPEN_TEXT, RESUME_TEXT,
    SELECTION_TEXT, WaitingReason, WaitingRow, WaitingView, collect_text, refuse_offline,
    selectable_slots, unblock_case, verdicts, waiting,
};
use std::collections::BTreeSet;

/// MOD-106 (C13): a collect question over a repo archived since its run still names it: the
/// name map reads `repos_with_archived`, not the live `repos`.
#[tokio::test]
async fn an_archived_repos_name_still_renders() {
    use htui_core::model::{NewRepo, Vcs};

    let store = MemStore::demo();
    let repo = |name: &str| NewRepo {
        id: RepoId::new(),
        project_id: ids::PROJECT_HTUI,
        name: name.to_owned(),
        vcs: Vcs::Git,
        remote_url: None,
        default_branch: Some("main".to_owned()),
        is_primary: false,
    };
    store.create_repo(repo("core")).await.expect("core");
    let old = store.create_repo(repo("old")).await.expect("old");
    store
        .archive_repo(old.id, old.updated_at, None)
        .await
        .expect("archive old");
    let names = super::repo_names(&store, ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        super::repo_name(&names, old.id),
        "old",
        "the archived repo keeps its name"
    );
}

/// [`verdicts`]' `u` for `item`, over the rows [`super::actions`] reads.
async fn unblock_verdict(store: &MemStore, item: ItemId) -> Enabled {
    let read = "MemStore never fails a read";
    let row = store.item(item).await.expect(read).expect("a seeded item");
    let heads = store.documents(item).await.expect(read);
    let mut runs = Vec::new();
    for summary in store.runs(item).await.expect(read) {
        let run = store
            .run(summary.id)
            .await
            .expect(read)
            .expect("a listed run");
        let steps = store.run_steps(run.id).await.expect(read);
        runs.push((run, steps));
    }
    verdicts(&row, &runs, &heads, &LiveChats::default(), None).unblock
}

/// `FEAT-3` freed of its seeded `RUN_2` and started: the walk parks at `prd`'s gate.
async fn started(orch: &FakeOrchestrator) -> RunId {
    orch.store()
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock().now())
        .await
        .expect("the seeded run is queued and cancellable");
    let outcome = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts");
    let CommandOutcome::Started { run, .. } = outcome else {
        panic!("`StartRun` answers `Started`, not {outcome:?}");
    };
    run
}

/// A publisher that drops every frame.
#[derive(Debug)]
struct Silent;

impl crate::address::Publish for Silent {
    fn publish(&self, _frame: &crate::RunFrame) {}
}

/// The test author: one document of the phase's kind for the step.
#[derive(Debug)]
struct Author;

impl super::StepAuthor for Author {
    fn document(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &htui_core::model::SnapshotPhase,
    ) -> Option<htui_core::model::NewDocument> {
        Some(htui_core::model::NewDocument {
            id: htui_core::model::DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: phase.output_kind.clone(),
            body: "authored".to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
    }
}

/// MOD-11 T6 (closes MOD-41 D5, H-22): the sink's write is fenced by the walk's lease — a
/// sink whose owner does not hold the run's lease writes nothing and answers `Fenced`; the
/// holder's lands.
#[tokio::test]
async fn the_sink_writes_under_the_walks_fence() {
    use htui_orch::SessionSink as _;

    let orch = FakeOrchestrator::demo();
    let run = started(&orch).await;
    let row = orch.store().run(run).await.expect("read").expect("the run");
    let steps = orch.store().run_steps(run).await.expect("MemStore reads");
    let prd = steps[0].clone();
    let phase = htui_orch::phase_at(
        run,
        &htui_orch::snapshot_of(&row).expect("the snapshot decodes"),
        prd.position,
    )
    .expect("the snapshot names prd");
    let owner = Uuid::now_v7();
    assert!(
        orch.store()
            .take_lease(run, orch.box_id(), owner, chrono::TimeDelta::minutes(5))
            .await
            .expect("the take answers"),
        "the parked run's lease is free"
    );
    let key = htui_orch::SessionKey::of(&prd);
    let done = htui_agent::event::DoneEvent {
        stop_reason: htui_agent::event::StopReason::EndTurn,
    };
    let sink = |owner| super::ProgressSink {
        publisher: std::sync::Arc::new(Silent),
        writer: orch.store().clone(),
        author: Some(std::sync::Arc::new(Author) as std::sync::Arc<dyn super::StepAuthor>),
        owner,
    };
    let count = || async {
        orch.store()
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore reads")
            .iter()
            .filter(|head| head.produced_by_step_id == Some(prd.id))
            .count()
    };
    let before = count().await;

    let stranger = sink(Uuid::now_v7())
        .after_done(ids::HTUI_FEAT_3, &prd, &phase, &key, &done)
        .await;
    assert!(
        matches!(stranger, Err(StoreError::Fenced { .. })),
        "{stranger:?}"
    );
    assert_eq!(count().await, before, "nothing written");

    sink(owner)
        .after_done(ids::HTUI_FEAT_3, &prd, &phase, &key, &done)
        .await
        .expect("the holder's write lands");
    assert_eq!(count().await, before + 1);
}

// MOD-69 T2: the waiting-on-you classifier over hand-built rows, no store (blueprint §3.6).

/// The demo `FEAT` graph's phases by position, as `RUN_1`'s snapshot holds them.
const PHASES: [&str; 4] = ["prd", "plan", "implement", "review"];

/// The demo `feature` snapshot (`RUN_1`'s) with phase 0's `fan_out` set: 1 = no slot, 2 = a slot.
fn snapshot(fan_out: i32) -> Value {
    let mut graph: GraphSnapshot = serde_json::from_value(
        demo_data()
            .runs
            .into_iter()
            .find(|run| run.id == ids::RUN_1)
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_1 carries a snapshot"),
    )
    .expect("the demo snapshot decodes");
    graph.phases[0].fan_out = fan_out;
    serde_json::to_value(graph).expect("it encodes")
}

/// `item`'s subject, as a row over it reads it (MOD-136 S7).
fn item_subject(item: &Item) -> WaitingSubject {
    WaitingSubject::Item {
        item: item.id,
        item_key: item.key.clone(),
        key_prefix: item.key_prefix.clone(),
        key_number: item.key_number,
    }
}

/// The demo `FEAT-2` row as `prefix-number` of `project`, at `status`, with an id of its own.
fn item(prefix: &str, number: i32, project: ProjectId, status: Status) -> Item {
    let mut item = demo_data()
        .items
        .into_iter()
        .find(|item| item.id == ids::HTUI_FEAT_2)
        .expect("the demo holds FEAT-2");
    item.id = ItemId::new();
    item.project_id = project;
    item.key_prefix = prefix.to_owned();
    item.key_number = number;
    item.key = format!("{prefix}-{number}");
    item.status = status;
    item
}

/// The demo `RUN_2` row as run `n` of `item`, queued at day 2, `hour`.
fn run(n: u128, item: &Item, status: RunStatus, snapshot: Option<Value>, hour: i64) -> Run {
    let mut run = demo_data()
        .runs
        .into_iter()
        .find(|run| run.id == ids::RUN_2)
        .expect("the demo holds RUN_2");
    run.id = RunId::from_uuid(Uuid::from_u128(n));
    run.item_id = Some(item.id);
    run.project_id = item.project_id;
    run.status = status;
    run.graph_snapshot = snapshot;
    run.queued_at = demo_at(2, hour);
    run
}

/// A parked run over the `fan_out` snapshot.
fn parked(n: u128, item: &Item, fan_out: i32, hour: i64) -> Run {
    run(
        n,
        item,
        RunStatus::AwaitingApproval,
        Some(snapshot(fan_out)),
        hour,
    )
}

/// The demo `STEP_R2_PRD` row as step `n` of `run` at `(position, attempt, fanout_index)`.
fn step(
    n: u128,
    run: &Run,
    (position, attempt, fanout): (i32, i32, i32),
    status: StepStatus,
) -> RunStep {
    let mut step = demo_data()
        .steps
        .into_iter()
        .find(|step| step.id == ids::STEP_R2_PRD)
        .expect("the demo holds STEP_R2_PRD");
    step.id = StepId::from_uuid(Uuid::from_u128(n));
    step.run_id = run.id;
    step.position = position;
    step.attempt = attempt;
    step.fanout_index = fanout;
    step.phase_name = PHASES[usize::try_from(position).expect("a demo position")].to_owned();
    step.status = status;
    step
}

/// `step`, rejected at its gate: `failed` + `rejected`.
fn rejected(mut step: RunStep) -> RunStep {
    step.gate_outcome = Some(GateOutcome::Rejected);
    step.gate_note = Some("not like this".to_owned());
    step
}

fn scope(projects: &[ProjectId]) -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: projects.to_vec(),
    }
}

/// An open permission request of `step`, created `created_minute` minutes into day 2.
fn permission(
    item: &Item,
    run: &Run,
    step: &RunStep,
    summary: Option<&str>,
    created_minute: i64,
) -> WaitingPermission {
    WaitingPermission {
        subject: WaitingSubject::Item {
            item: item.id,
            item_key: item.key.clone(),
            key_prefix: item.key_prefix.clone(),
            key_number: item.key_number,
        },
        project: item.project_id,
        run_queued_at: run.queued_at,
        step_position: step.position,
        step_attempt: step.attempt,
        step_fanout_index: step.fanout_index,
        step_fanned: step.fanout_index != 0,
        phase_name: step.phase_name.clone(),
        permission: StepPermission {
            id: PermissionId::new(),
            run_id: run.id,
            run_step_id: step.id,
            session: RelaySessionId::new(),
            request_id: format!("req-{created_minute}"),
            tool_call_id: None,
            summary: summary.map(str::to_owned),
            options: vec![],
            status: PermissionStatus::Pending,
            option_id: None,
            answered_by: None,
            answered_box: None,
            created_at: demo_at(2, 0) + Duration::minutes(created_minute),
            answered_at: None,
            resolved_at: None,
        },
    }
}

fn candidate(item: &Item, runs: Vec<(Run, Vec<RunStep>)>) -> WaitingCandidate {
    WaitingCandidate {
        item: item.clone(),
        runs,
        refused: Vec::new(),
        collects: Vec::new(),
        close_out: None,
    }
}

/// `verdicts` over the candidate as the list reads it: no heads, no live chat, and its
/// refused landing's run (MOD-133 M2 E6).
fn verdict(candidate: &WaitingCandidate) -> ItemActions {
    verdicts(
        &candidate.item,
        &candidate.runs,
        &[],
        &LiveChats::default(),
        refused_run(candidate),
    )
}

/// The run of `candidate`'s refused landing, as the waiting list reads it.
fn refused_run(candidate: &WaitingCandidate) -> Option<RunId> {
    candidate.refused.first().map(|record| record.run)
}

/// The list of one `htui` candidate, online with no permission, under two active runs.
fn one(candidate: &WaitingCandidate) -> WaitingView {
    waiting(
        &scope(&[ids::PROJECT_HTUI]),
        2,
        std::slice::from_ref(candidate),
        Some(&[]),
        &[],
        &[],
        &KeyQualifier::default(),
    )
}

/// The row the list holds for `candidate` at `run`/`step`.
fn row(
    candidate: &WaitingCandidate,
    run: Option<RunId>,
    step: Option<StepId>,
    step_label: &str,
    reason: WaitingReason,
    text: &str,
) -> WaitingRow {
    WaitingRow {
        subject: item_subject(&candidate.item),
        project: candidate.item.project_id,
        display_key: candidate.item.key.clone(),
        run,
        step,
        step_label: step_label.to_owned(),
        reason,
        text: text.to_owned(),
        since: expected_since(candidate, run, step, reason),
    }
}

/// MOD-92 D5's `since` for a row of `candidate` that is not a permission, read from the run
/// and step the row names. The per-reason `*_is_since_*` cases pin the rule independently.
fn expected_since(
    candidate: &WaitingCandidate,
    run: Option<RunId>,
    step: Option<StepId>,
    reason: WaitingReason,
) -> DateTime<Utc> {
    if reason == WaitingReason::Landing {
        return candidate
            .refused
            .iter()
            .map(|record| record.since)
            .max()
            .expect("a landing row's candidate holds a refusal");
    }
    if reason == WaitingReason::CloseOut {
        return candidate
            .close_out
            .expect("a close-out row's candidate holds its close-out")
            .since;
    }
    let run = run.map(|id| {
        candidate
            .runs
            .iter()
            .map(|(run, _)| run)
            .find(|run| run.id == id)
            .expect("the row's run is the candidate's")
    });
    let step = step.map(|id| {
        candidate
            .runs
            .iter()
            .flat_map(|(_, steps)| steps)
            .find(|step| step.id == id)
            .expect("the row's step is the candidate's")
    });
    match (reason, run, step) {
        (
            WaitingReason::Gate | WaitingReason::JudgeFailed | WaitingReason::Collect,
            _,
            Some(step),
        ) => step.updated_at,
        (
            WaitingReason::Selection | WaitingReason::Unblock | WaitingReason::Interrupted,
            Some(run),
            _,
        ) => run.updated_at,
        (WaitingReason::Unblock, None, _) => candidate.item.updated_at,
        (WaitingReason::Draft(draft) | WaitingReason::RequirementDraft(draft), _, _) => {
            panic!("{draft} is no candidate's row: its since is the draft's `created_at`")
        }
        (WaitingReason::StatusRequest(req), _, _) => {
            panic!("{req} is no candidate's row: its since is the request's `created_at`")
        }
        _ => panic!("no D5 rule for a {reason:?} row over {run:?} and {step:?}"),
    }
}

/// MOD-133 M2 E4: an `open` item whose latest graph run (`done`, not among its active runs)
/// had two repos' landings refused, by repo name.
fn landing_refused() -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let done = run(9, &item, RunStatus::Done, Some(snapshot(1)), 1);
    let record = |repo: &str, target: &str, refusal: &str, hour| RefusedLanding {
        run: done.id,
        repo: RepoId::new(),
        repo_name: repo.to_owned(),
        mode: IntegrateMode::Push,
        target_branch: target.to_owned(),
        refusal: refusal.to_owned(),
        since: demo_at(2, hour),
        run_queued_at: done.queued_at,
    };
    let mut candidate = candidate(&item, Vec::new());
    candidate.refused = vec![
        record("api", "main", "non_fast_forward: main moved", 9),
        record("web", "release", "not_on_target: release lacks the work", 8),
    ];
    candidate
}

/// MOD-135 S2: an `open` item whose latest graph run (`done`, not among its active runs) is
/// settled, so it waits for its close-out, since day 2 09:00.
fn close_out_waiting() -> WaitingCandidate {
    let item = item("ANA", 1, ids::PROJECT_HTUI, Status::Open);
    let done = run(9, &item, RunStatus::Done, Some(snapshot(1)), 1);
    let mut candidate = candidate(&item, Vec::new());
    candidate.close_out = Some(CloseOutWaiting {
        run: done.id,
        run_queued_at: done.queued_at,
        since: demo_at(2, 9),
    });
    candidate
}

/// An escalated item: `blocked` over a parked run whose `plan` was rejected.
fn escalation() -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
    let run = parked(1, &item, 1, 1);
    let steps = vec![
        step(1, &run, (0, 1, 0), StepStatus::Done),
        rejected(step(2, &run, (1, 1, 0), StepStatus::Failed)),
    ];
    candidate(&item, vec![(run, steps)])
}

/// A rejection a crash left parked: the item `open`, its run `awaiting_approval` over
/// `failed` + `rejected`.
fn crashed_rejection() -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = parked(1, &item, 1, 1);
    let steps = vec![rejected(step(1, &run, (0, 1, 0), StepStatus::Failed))];
    candidate(&item, vec![(run, steps)])
}

/// A `blocked` item with no run.
fn reopen() -> WaitingCandidate {
    candidate(
        &item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked),
        Vec::new(),
    )
}

/// An item at `status` over a run parked at `prd`'s gate.
fn over_a_gate(status: Status) -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, status);
    let run = parked(1, &item, 1, 1);
    let steps = vec![step(1, &run, (0, 1, 0), StepStatus::AwaitingApproval)];
    candidate(&item, vec![(run, steps)])
}

/// A parked fan-out slot at `prd`: two `done` candidates and, when given, a `failed` judge
/// with that outcome and note.
fn slot(judge: Option<(Option<GateOutcome>, &str)>) -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = parked(1, &item, 2, 1);
    let mut steps = vec![
        step(1, &run, (0, 1, 0), StepStatus::Done),
        step(2, &run, (0, 1, 1), StepStatus::Done),
    ];
    if let Some((outcome, note)) = judge {
        let mut judge = step(3, &run, (0, 1, -1), StepStatus::Failed);
        judge.gate_outcome = outcome;
        judge.gate_note = Some(note.to_owned());
        steps.push(judge);
    }
    candidate(&item, vec![(run, steps)])
}

/// A run the engine's `park_interrupted` left (engine.rs `settle_failed`/`reset_interrupted`):
/// the item `open`, its run `awaiting_approval`, `prd` done at position 0, `plan` at
/// position 1 `failed` with no gate outcome and the note `note`.
fn interrupted_park(note: Option<&str>) -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = parked(1, &item, 1, 1);
    let mut plan = step(2, &run, (1, 1, 0), StepStatus::Failed);
    plan.gate_note = note.map(str::to_owned);
    let steps = vec![step(1, &run, (0, 1, 0), StepStatus::Done), plan];
    candidate(&item, vec![(run, steps)])
}

/// A parked run whose snapshot does not decode, over `steps(run)`.
fn undecodable(steps: impl FnOnce(&Run) -> Vec<RunStep>) -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Blocked);
    let run = run(
        1,
        &item,
        RunStatus::AwaitingApproval,
        Some(json!({ "v": 999 })),
        1,
    );
    let steps = steps(&run);
    candidate(&item, vec![(run, steps)])
}

/// `run` driven (MOD-132 M2 P1): a target it names, driven by another box.
fn driven(mut run: Run) -> Run {
    run.target_id = Some(TargetId::from_uuid(Uuid::from_u128(0x7a)));
    run.executing_box_id = Some(BoxId::from_uuid(Uuid::from_u128(0xd1)));
    run
}

/// Step `n` of `run`: its `collect` stage row at `status`.
fn collect_stage(n: u128, run: &Run, status: StepStatus) -> RunStep {
    let mut stage = step(n, run, (0, 1, 0), status);
    stage.position = COLLECT_POSITION;
    stage.role = StepRole::Stage;
    stage.node_key = Some(COLLECT_KEY.to_owned());
    stage.phase_name = COLLECT_KEY.to_owned();
    stage
}

/// MOD-132 M3: a driven run of an `open` item parked at its `collect` stage after its last
/// node (every phase `done`), with no facts read.
fn collect_parked() -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = driven(parked(1, &item, 1, 1));
    let mut steps = vec![collect_stage(9, &run, StepStatus::AwaitingApproval)];
    for position in 0..4_i32 {
        steps.push(step(
            u128::from(position.unsigned_abs()) + 1,
            &run,
            (position, 1, 0),
            StepStatus::Done,
        ));
    }
    candidate(&item, vec![(run, steps)])
}

/// `run`'s `run_collect` row of a repo named `repo`, at `state`.
fn collected(run: RunId, repo: &str, state: CollectState) -> WaitingCollect {
    WaitingCollect {
        repo_name: repo.to_owned(),
        row: RunCollect {
            run_id: run,
            repo_id: RepoId::new(),
            target_dir: format!("htui-runs/{run}/{repo}"),
            run_branch: format!("htui/run/{run}"),
            base: "a".repeat(40),
            local_branch: "htui/item/FEAT-1".to_owned(),
            state,
            tip: None,
            rewritten_from: None,
            local_tip: None,
            config_paths: Vec::new(),
            refusal: None,
            consent: None,
            requested_by: None,
            requested_at: None,
            updated_at: demo_at(2, 8),
        },
    }
}

/// A decided slot at `prd` (winner and loser) under a parked run, with `plan`'s gate parked
/// after it when `gate`.
fn resolved_selection(gate: bool) -> WaitingCandidate {
    let item = item("FEAT", 1, ids::PROJECT_HTUI, Status::Open);
    let run = parked(1, &item, 2, 1);
    let mut winner = step(1, &run, (0, 1, 0), StepStatus::Done);
    winner.selected = Some(true);
    let mut loser = step(2, &run, (0, 1, 1), StepStatus::Superseded);
    loser.selected = Some(false);
    let mut steps = vec![winner, loser];
    if gate {
        steps.push(step(3, &run, (1, 1, 0), StepStatus::AwaitingApproval));
    }
    candidate(&item, vec![(run, steps)])
}

fn run_of(candidate: &WaitingCandidate) -> &Run {
    &candidate.runs[0].0
}

fn step_of(candidate: &WaitingCandidate, index: usize) -> &RunStep {
    &candidate.runs[0].1[index]
}

// MOD-92 D5: each reason's `since` reads one row's stamp. `stamped` gives the item, the run,
// the steps and the judge distinct stamps, so each case pins its own source.

/// `candidate` with distinct stamps: the item at day 1 00:00, every run at day 2 05:00, every
/// step at 06:00 and a judge at 07:00.
fn stamped(mut candidate: WaitingCandidate) -> WaitingCandidate {
    candidate.item.updated_at = demo_at(1, 0);
    for (run, steps) in &mut candidate.runs {
        run.updated_at = demo_at(2, 5);
        for step in steps {
            step.updated_at = if step.fanout_index == -1 {
                demo_at(2, 7)
            } else {
                demo_at(2, 6)
            };
        }
    }
    candidate
}

/// Each row of `candidate`'s list as its reason, text and `since`.
fn sinces(candidate: &WaitingCandidate) -> Vec<(WaitingReason, String, DateTime<Utc>)> {
    one(candidate)
        .rows
        .into_iter()
        .map(|row| (row.reason, row.text, row.since))
        .collect()
}

/// MOD-112 M5 D11: pending draft `number` of `step`, aimed at `(target slug, kind prefix,
/// title)`, proposed `created_minute` minutes into day 2.
fn draft(
    item: &Item,
    run: &Run,
    step: &RunStep,
    number: i64,
    (target, kind, title): (&str, Option<&str>, &str),
    created_minute: i64,
) -> WaitingDraft {
    WaitingDraft {
        proposer: item_subject(item),
        project: item.project_id,
        run_id: run.id,
        run_queued_at: run.queued_at,
        step_id: step.id,
        step_position: step.position,
        step_attempt: step.attempt,
        step_fanout_index: step.fanout_index,
        step_fanned: step.fanout_index != 0,
        phase_name: step.phase_name.clone(),
        draft: DraftRef {
            number,
            id: DraftId::new(),
        },
        target_slug: target.to_owned(),
        kind_prefix: kind.map(str::to_owned),
        title: title.to_owned(),
        created_at: demo_at(2, 0) + Duration::minutes(created_minute),
        subject: DraftSubject::Item,
    }
}

/// MOD-118 M4 D3: pending requirement draft `number` of `step`, owned by `owner`, doing `op` at
/// `place`, its `why` as the title, proposed `created_minute` minutes into day 2.
fn requirement_draft(
    (item, run, step): (&Item, &Run, &RunStep),
    number: i64,
    owner: &str,
    (op, place): (RequirementDraftOp, &str),
    (why, created_minute): (&str, i64),
) -> WaitingDraft {
    WaitingDraft {
        kind_prefix: None,
        subject: DraftSubject::Requirement {
            op,
            place: place.to_owned(),
        },
        ..draft(item, run, step, number, (owner, None, why), created_minute)
    }
}

/// Review H1's invariant: every active run at `AwaitingApproval` among `candidates` owns at
/// least one row of `view`. Called by every test that builds its candidates inline as well
/// (review R2), so no fixture escapes it.
fn assert_parked_runs_own_rows(candidates: &[WaitingCandidate], view: &WaitingView) {
    for candidate in candidates {
        for (run, _) in &candidate.runs {
            if run.status.is_active() && run.status == RunStatus::AwaitingApproval {
                assert!(
                    view.rows.iter().any(|row| row.run == Some(run.id)),
                    "{candidate:?} -> {view:?}"
                );
            }
        }
    }
}

mod action_verdicts;
mod collect_rows;
mod coordinator;
mod drafts;
mod ordering;
mod rows;
mod since;
mod status_requests;
