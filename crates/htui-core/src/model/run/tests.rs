//! Tests of `run`.
#![cfg(test)]

use super::{
    BoxId, RunId, RunStatus, SnapshotJudge, SnapshotTemplate, StepId, StepStatus, ToolCallCount,
    TurnStart, prompt_summary,
};
use serde_json::json;
use uuid::Uuid;

/// MOD-136 M4 S2: the batch read's bound and the sentence both stores refuse with.
#[test]
fn latest_graph_runs_too_many_names_the_bound() {
    assert_eq!(super::LATEST_GRAPH_RUNS_MAX, 100);
    assert_eq!(
        super::latest_graph_runs_too_many(),
        "at most 100 items are read at once"
    );
}

/// MOD-136 M3 S2: every answer of `start_coordinator_turn` survives a round trip through
/// serde, `Live`'s box included or absent.
#[test]
fn a_turn_start_round_trips_through_serde() {
    for start in [
        TurnStart::Started,
        TurnStart::Live {
            run: RunId::new(),
            step: StepId::new(),
            box_id: Some(BoxId::new()),
        },
        TurnStart::Live {
            run: RunId::new(),
            step: StepId::new(),
            box_id: None,
        },
        TurnStart::Checklisted { run: RunId::new() },
    ] {
        let text = serde_json::to_string(&start).expect("a turn start serialises");
        assert_eq!(
            serde_json::from_str::<TurnStart>(&text).expect("it reads back"),
            start,
            "{text}"
        );
    }
}

/// Every row of ANA-2 §4.3's `run` transition table (`docs/ANA-2.md:653-687`), transcribed
/// from the document rather than from [`RunStatus::can_move_to`].
const RUN_SANCTIONED: &[(RunStatus, RunStatus)] = &[
    // `queued`
    (RunStatus::Queued, RunStatus::Running),
    (RunStatus::Queued, RunStatus::Cancelled),
    (RunStatus::Queued, RunStatus::Failed),
    // `running`
    (RunStatus::Running, RunStatus::AwaitingApproval),
    (RunStatus::Running, RunStatus::Done),
    (RunStatus::Running, RunStatus::Failed),
    (RunStatus::Running, RunStatus::Cancelled),
    // `awaiting_approval`
    (RunStatus::AwaitingApproval, RunStatus::Running),
    (RunStatus::AwaitingApproval, RunStatus::Failed),
    (RunStatus::AwaitingApproval, RunStatus::Cancelled),
    // MOD-125 M1's amendment rows (D1)
    (RunStatus::Running, RunStatus::Stopped),
    (RunStatus::Stopped, RunStatus::Running),
    (RunStatus::Stopped, RunStatus::Cancelled),
    // M3 dropped `stopped -> failed` from the document's table; the law keeps it, written by
    // nothing (`docs/ANA-2.md`'s M3 amendment): `fail_run` admits a stopped run on both stores.
    (RunStatus::Stopped, RunStatus::Failed),
    // MOD-143 S1: a run parks at a subgraph node, and wakes, fails or is cancelled from it.
    (RunStatus::Running, RunStatus::Waiting),
    (RunStatus::Waiting, RunStatus::Running),
    (RunStatus::Waiting, RunStatus::Failed),
    (RunStatus::Waiting, RunStatus::Cancelled),
    // `done`, `failed`, `cancelled` are terminal.
];

/// Every row of ANA-2 §4.3's `run_step` transition table (`docs/ANA-2.md:700-740`),
/// transcribed from the document rather than from [`StepStatus::can_move_to`]. The
/// `awaiting_approval -> awaiting_approval` self-move is §4.8's promotion row, and
/// `failed -> awaiting_approval` is the same row from the escalation side.
const STEP_SANCTIONED: &[(StepStatus, StepStatus)] = &[
    // `pending`
    (StepStatus::Pending, StepStatus::Running),
    (StepStatus::Pending, StepStatus::Superseded),
    (StepStatus::Pending, StepStatus::Cancelled),
    // `running`
    (StepStatus::Running, StepStatus::AwaitingApproval),
    (StepStatus::Running, StepStatus::Done),
    (StepStatus::Running, StepStatus::Failed),
    (StepStatus::Running, StepStatus::Cancelled),
    // `awaiting_approval`
    (StepStatus::AwaitingApproval, StepStatus::Done),
    (StepStatus::AwaitingApproval, StepStatus::Failed),
    (StepStatus::AwaitingApproval, StepStatus::Superseded),
    (StepStatus::AwaitingApproval, StepStatus::AwaitingApproval),
    (StepStatus::AwaitingApproval, StepStatus::Cancelled),
    // `failed` — terminal except for the promotion row, and cancellable with its run
    // (derived from row 724 + row 726's exception: ANA-2 §4.3's step table sanctions
    // `failed -> awaiting_approval` only through §4.8's promotion, blueprint C-4).
    (StepStatus::Failed, StepStatus::AwaitingApproval),
    (StepStatus::Failed, StepStatus::Cancelled),
    // `done`
    (StepStatus::Done, StepStatus::Superseded),
    // MOD-125 M1's amendment rows (D1)
    (StepStatus::Running, StepStatus::Stopped),
    (StepStatus::Stopped, StepStatus::Running),
    (StepStatus::Stopped, StepStatus::Cancelled),
    (StepStatus::Stopped, StepStatus::Failed),
    (StepStatus::Stopped, StepStatus::Superseded),
    // `cancelled` and `superseded` are terminal.
];

#[test]
fn the_run_status_table_sanctions_exactly_the_ana_2_pairs() {
    for &from in RunStatus::ALL {
        for &to in RunStatus::ALL {
            let sanctioned = RUN_SANCTIONED.contains(&(from, to));
            assert_eq!(
                from.can_move_to(to),
                sanctioned,
                "run.status `{from}` -> `{to}`: the table says {sanctioned}"
            );
        }
    }
}

#[test]
fn the_step_status_table_sanctions_exactly_the_ana_2_pairs() {
    for &from in StepStatus::ALL {
        for &to in StepStatus::ALL {
            let sanctioned = STEP_SANCTIONED.contains(&(from, to));
            assert_eq!(
                from.can_move_to(to),
                sanctioned,
                "run_step.status `{from}` -> `{to}`: the table says {sanctioned}"
            );
        }
    }
}

/// A terminal run reaches nothing, which is the same set [`RunStatus::is_active`] excludes.
#[test]
fn a_terminal_run_status_is_one_that_reaches_nothing() {
    for &from in RunStatus::ALL {
        let reaches_nothing = RunStatus::ALL.iter().all(|&to| !from.can_move_to(to));
        assert_eq!(
            from.is_terminal(),
            reaches_nothing,
            "run.status `{from}`: is_terminal and reaching nothing are the same set"
        );
        assert_eq!(
            from.is_terminal(),
            !from.is_active(),
            "run.status `{from}`: is_terminal is the complement of is_active"
        );
    }
}

/// MOD-125 D2: `stopped` is live (it may still move) but off the top bar's count, which keeps
/// counting "running and waiting". The slot half is pinned by the store conformance case
/// `a_stopped_run_holds_no_slot_but_still_overlaps`.
#[test]
fn a_stopped_run_is_live_and_holds_no_slot() {
    assert!(RunStatus::Stopped.is_active(), "a stopped run is live");
    assert!(
        !RunStatus::Stopped.is_terminal(),
        "a stopped run is not terminal"
    );
    assert!(
        !RunStatus::Stopped.on_top_bar(),
        "a stopped run is off the top bar's count"
    );
    assert!(
        RunStatus::Running.on_top_bar(),
        "a running run is on the top bar's count"
    );
    assert!(
        !StepStatus::Stopped.is_terminal(),
        "a stopped step is not terminal"
    );
}

/// MOD-144 (ANA-35 §7.1 `default_for`): the highest `position` wins whatever the array
/// order; a phase without `output_kind` is skipped; no phases → `None`.
#[test]
fn last_output_kind_reads_the_highest_position() {
    use super::GraphSnapshot;
    let snapshot = json!({
        "v": 1,
        "phases": [
            {"position": 2, "output_kind": "verdict"},
            {"position": 0, "output_kind": "plan"},
            {"position": 3},
            {"position": 1, "output_kind": "code"},
        ]
    });
    assert_eq!(
        GraphSnapshot::last_output_kind(&snapshot).as_deref(),
        Some("verdict")
    );
    assert_eq!(GraphSnapshot::last_output_kind(&json!(null)), None);
    assert_eq!(GraphSnapshot::last_output_kind(&json!({"v": 1})), None);
    assert_eq!(
        GraphSnapshot::last_output_kind(&json!({"phases": []})),
        None
    );
    assert_eq!(
        GraphSnapshot::last_output_kind(&json!({"phases": [{"position": 0}]})),
        None
    );
}

/// MOD-138 M3 D9: with an `edges` array, the highest-position non-palette sink (no forward
/// out-edge, per `forward_mask`); a back edge does not make a node a source.
#[test]
fn last_output_kind_reads_the_graphs_sink() {
    use super::GraphSnapshot;
    let mut diamond = json!({
        "v": 2,
        "phases": [
            {"position": 0, "name": "a", "output_kind": "plan"},
            {"position": 1, "name": "d", "output_kind": "verdict"},
            {"position": 2, "name": "b", "output_kind": "code"},
            {"position": 3, "name": "c", "output_kind": "docs"},
            {"position": 4, "name": "p", "output_kind": "note", "palette": true},
        ],
        "edges": [
            {"from": "a", "to": "b", "kind": "next"},
            {"from": "a", "to": "c", "kind": "next"},
            {"from": "b", "to": "d", "kind": "next"},
            {"from": "c", "to": "d", "kind": "next"},
            {"from": "d", "to": "b", "kind": "changes_requested", "loop_limit": 2},
        ]
    });
    assert_eq!(
        GraphSnapshot::last_output_kind(&diamond).as_deref(),
        Some("verdict"),
        "the join is the one sink, below the arms' positions; the palette node is no sink"
    );
    diamond.as_object_mut().expect("an object").remove("edges");
    assert_eq!(
        GraphSnapshot::last_output_kind(&diamond).as_deref(),
        Some("note"),
        "without edges: the highest position, as before"
    );

    let branch = json!({
        "v": 2,
        "phases": [
            {"position": 0, "name": "a", "output_kind": "plan"},
            {"position": 1, "name": "b", "output_kind": "code"},
            {"position": 2, "name": "c", "output_kind": "docs"},
            {"position": 3, "name": "x", "output_kind": "notes"},
        ],
        "edges": [
            {"from": "a", "to": "b", "kind": "if"},
            {"from": "a", "to": "c", "kind": "if"},
            {"from": "c", "to": "a", "kind": "asks_you"},
            {"from": "x", "to": "b", "kind": "next"},
        ]
    });
    assert_eq!(
        GraphSnapshot::last_output_kind(&branch).as_deref(),
        Some("docs"),
        "two sinks, `b` and `c`: the higher; `c`'s back `asks_you` is not forward, and `x` is a source"
    );

    let unreadable = json!({
        "v": 2,
        "phases": [
            {"position": 0, "name": "a", "output_kind": "plan"},
            {"position": 1, "name": "b"},
        ],
        "edges": [{"from": "a", "to": "b", "kind": "next"}]
    });
    assert_eq!(
        GraphSnapshot::last_output_kind(&unreadable).as_deref(),
        Some("plan"),
        "no sink with a readable kind: the highest position that has one"
    );
}

/// MOD-130 M3, D8: the driver is `COALESCE(executing_box_id, target_box_id)`.
#[test]
fn driver_is_the_executing_box_else_the_target() {
    use super::{Run, RunId, RunKind, RunMode};
    use crate::model::ids::{BoxId, ProjectId, UserId};
    use chrono::{TimeZone as _, Utc};

    let at = Utc.with_ymd_and_hms(2026, 11, 15, 9, 0, 0).unwrap();
    let target = BoxId::from_uuid(Uuid::from_u128(1));
    let driver = BoxId::from_uuid(Uuid::from_u128(2));
    let mut run = Run {
        id: RunId::from_uuid(Uuid::from_u128(1)),
        project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
        item_id: None,
        workspace_id: None,
        kind: RunKind::Graph,
        mode: RunMode::Manual,
        status: RunStatus::Queued,
        target_box_id: target,
        executing_box_id: None,
        graph_snapshot: None,
        started_by: UserId::from_uuid(Uuid::from_u128(1)),
        queued_at: at,
        started_at: None,
        finished_at: None,
        failure: None,
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: at,
        target_id: None,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    assert_eq!(run.driver(), target, "no executing box: the target drives");
    run.executing_box_id = Some(driver);
    assert_eq!(run.driver(), driver, "the executing box drives");
    run.executing_box_id = Some(target);
    assert_eq!(run.driver(), target);
}

/// MOD-144: the latest graph run skips `cancelled`, chat and coordinator runs, orders by `queued_at`, and
/// breaks a `queued_at` tie on the id, over [`Run`](super::Run) and
/// [`RunSummary`](super::RunSummary) alike.
#[test]
fn latest_graph_run_skips_cancelled_and_chat_and_breaks_ties_on_id() {
    use super::{Run, RunId, RunKind, RunMode, RunSummary, latest_graph_run};
    use crate::model::ids::{BoxId, ProjectId, UserId};
    use chrono::{TimeZone as _, Utc};

    let at = |minute: u32| Utc.with_ymd_and_hms(2026, 10, 27, 9, minute, 0).unwrap();
    let id = |n: u128| RunId::from_uuid(Uuid::from_u128(n));
    let run = |n: u128, minute: u32, kind: RunKind, status: RunStatus| Run {
        id: id(n),
        project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
        item_id: None,
        workspace_id: None,
        kind,
        mode: RunMode::Manual,
        status,
        target_box_id: BoxId::from_uuid(Uuid::from_u128(1)),
        executing_box_id: None,
        graph_snapshot: None,
        started_by: UserId::from_uuid(Uuid::from_u128(1)),
        queued_at: at(minute),
        started_at: None,
        finished_at: None,
        failure: None,
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: at(minute),
        target_id: None,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    let runs = vec![
        run(1, 1, RunKind::Graph, RunStatus::Done),
        run(2, 2, RunKind::Graph, RunStatus::Failed),
        run(3, 2, RunKind::Graph, RunStatus::Failed),
        run(4, 3, RunKind::Graph, RunStatus::Cancelled),
        run(5, 4, RunKind::Chat, RunStatus::Running),
        run(6, 5, RunKind::Coordinator, RunStatus::Running),
    ];
    assert_eq!(latest_graph_run(&runs).map(|r| r.id), Some(id(3)));
    assert_eq!(latest_graph_run(&runs[..1]).map(|r| r.id), Some(id(1)));
    assert!(latest_graph_run(&runs[3..]).is_none());
    assert!(latest_graph_run(core::iter::empty::<&Run>()).is_none());

    let summaries: Vec<RunSummary> = runs
        .iter()
        .map(|r| RunSummary {
            id: r.id,
            item_id: r.item_id,
            project_id: r.project_id,
            kind: r.kind,
            mode: r.mode,
            status: r.status,
            target_box_id: r.target_box_id,
            target_id: None,
            target_name: None,
            target_source: None,
            executing_box_id: None,
            box_hostname: String::new(),
            queued_at: r.queued_at,
            started_at: None,
            finished_at: None,
            failure: None,
            steps: Vec::new(),
            parent_run_id: None,
            parent_step_id: None,
        })
        .collect();
    assert_eq!(latest_graph_run(&summaries).map(|r| r.id), Some(id(3)));
}

/// MOD-144 Δ2: the latest **live** graph run reads every live status (`stopped` included),
/// skips finished and chat runs, and breaks a `queued_at` tie on the id.
#[test]
fn latest_live_graph_run_reads_only_live_graph_runs() {
    use super::{Run, RunId, RunKind, RunMode, latest_live_graph_run};
    use crate::model::ids::{BoxId, ProjectId, UserId};
    use chrono::{TimeZone as _, Utc};

    let at = |minute: u32| Utc.with_ymd_and_hms(2026, 10, 27, 9, minute, 0).unwrap();
    let id = |n: u128| RunId::from_uuid(Uuid::from_u128(n));
    let run = |n: u128, minute: u32, kind: RunKind, status: RunStatus| Run {
        id: id(n),
        project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
        item_id: None,
        workspace_id: None,
        kind,
        mode: RunMode::Manual,
        status,
        target_box_id: BoxId::from_uuid(Uuid::from_u128(1)),
        executing_box_id: None,
        graph_snapshot: None,
        started_by: UserId::from_uuid(Uuid::from_u128(1)),
        queued_at: at(minute),
        started_at: None,
        finished_at: None,
        failure: None,
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: at(minute),
        target_id: None,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    for live in RunStatus::ALL.iter().copied().filter(|s| s.is_active()) {
        let runs = vec![
            run(1, 1, RunKind::Graph, live),
            run(2, 2, RunKind::Graph, RunStatus::Done),
            run(3, 3, RunKind::Chat, RunStatus::Running),
            run(4, 4, RunKind::Coordinator, live),
        ];
        assert_eq!(
            latest_live_graph_run(&runs).map(|r| (r.id, r.status)),
            Some((id(1), live)),
            "`{live}` is live"
        );
    }
    let tie = vec![
        run(1, 1, RunKind::Graph, RunStatus::Stopped),
        run(2, 1, RunKind::Graph, RunStatus::Queued),
    ];
    assert_eq!(latest_live_graph_run(&tie).map(|r| r.id), Some(id(2)));
    let finished = vec![
        run(1, 1, RunKind::Graph, RunStatus::Done),
        run(2, 2, RunKind::Graph, RunStatus::Failed),
        run(3, 3, RunKind::Graph, RunStatus::Cancelled),
    ];
    assert!(latest_live_graph_run(&finished).is_none());
}

/// `failed` is the one step status the two notions disagree about: it is not terminal,
/// because §4.8 promotes it, and `done` is terminal even though it can be superseded.
#[test]
fn a_terminal_step_status_is_done_cancelled_or_superseded() {
    let terminal: Vec<StepStatus> = StepStatus::ALL
        .iter()
        .copied()
        .filter(|status| status.is_terminal())
        .collect();
    assert_eq!(
        terminal,
        vec![
            StepStatus::Done,
            StepStatus::Cancelled,
            StepStatus::Superseded
        ],
        "run_step.status: the terminal set of ANA-2 §4.3, `failed` deliberately absent"
    );
    assert!(
        !StepStatus::Failed.is_terminal(),
        "run_step.status `failed` is promotable, so it is not terminal"
    );
}

/// Plan D106's two figures, and the four ways a record can decline to supply them.
#[test]
fn prompt_summary_reads_estimated_after_and_any_trimmed() {
    assert_eq!(
        prompt_summary(None),
        (None, false),
        "a step no assembler wrote has no figure and was not trimmed"
    );
    assert_eq!(
        prompt_summary(Some(&json!({
            "estimated_after": 34_000,
            "sections": [
                { "name": "template", "trimmed": false },
                { "name": "excerpts", "trimmed": true },
            ],
            "v": 1,
        }))),
        (Some(34_000), true),
        "one trimmed section is enough"
    );
    assert_eq!(
        prompt_summary(Some(&json!({ "estimated_after": 12, "sections": [] }))),
        (Some(12), false),
        "an empty section list is not a trim"
    );
    assert_eq!(
        prompt_summary(Some(&json!({ "sections": [{ "trimmed": true }] }))),
        (None, true),
        "the two facts are independent"
    );
    assert_eq!(
        prompt_summary(Some(&json!({ "estimated_after": "34000", "sections": {} }))),
        (None, false),
        "a malformed JSONB document renders as `no figure`, never a wrong one"
    );
    assert_eq!(
        prompt_summary(Some(&json!({ "estimated_after": 3_000_000_000_i64 }))),
        (None, false),
        "a value outside i32 is no figure rather than a truncated one"
    );
}

/// Plan D53: a snapshot written before milestone 4 has no `template` on its judge, and it
/// still decodes, as `None`, which means "the latest `judge` template at judge time".
/// `GraphSnapshot::V` is not bumped for this field.
#[test]
fn a_snapshot_judge_without_a_template_still_decodes() {
    let old: SnapshotJudge = serde_json::from_value(json!({
        "agent_id": "00000000-0000-0000-0000-000000000001",
        "agent_name": "claude",
        "model": null,
    }))
    .expect("a pre-M4 judge decodes");
    assert_eq!(old.template, None, "an absent template decodes as `None`");

    let pinned: SnapshotJudge = serde_json::from_value(json!({
        "agent_id": "00000000-0000-0000-0000-000000000001",
        "agent_name": "claude",
        "model": "opus",
        "template": { "name": "judge", "version": 3 },
    }))
    .expect("a pinned judge decodes");
    assert_eq!(
        pinned.template,
        Some(SnapshotTemplate {
            name: "judge".to_owned(),
            version: 3
        }),
        "a pinned template survives the round trip"
    );
    let again: SnapshotJudge =
        serde_json::from_value(serde_json::to_value(&pinned).expect("encodes")).expect("decodes");
    assert_eq!(again, pinned, "encode then decode is the identity");
}

fn snapshot_phase(persona: Option<&str>) -> super::SnapshotPhase {
    use crate::model::kind::{CommandQueue, Gate, Isolation};
    super::SnapshotPhase {
        position: 0,
        name: "review".to_owned(),
        fan_out: 1,
        gate: Gate::Never,
        gate_effective: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        output_kind: "review".to_owned(),
        isolation: Isolation::Local,
        command_queue: CommandQueue::Off,
        verify_command: None,
        deadline_seconds: None,
        template: SnapshotTemplate {
            name: "review".to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: Vec::new(),
        judge: None,
        persona: persona.map(str::to_owned),
        role: super::NodeRole::Step,
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    }
}

fn graph_snapshot(
    phases: Vec<super::SnapshotPhase>,
    personas: Vec<crate::model::persona::SnapshotPersona>,
) -> super::GraphSnapshot {
    use crate::model::ids::StepGraphId;
    use crate::model::kind::Isolation;
    super::GraphSnapshot {
        v: super::GraphSnapshot::V,
        graph: super::SnapshotGraph {
            id: StepGraphId::new(),
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        source: None,
        topology: "sha256:00".to_owned(),
        mode: super::RunMode::Auto,
        phases,
        edges: Vec::new(),
        settings: super::SnapshotSettings {
            default_isolation: Isolation::Local,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 1,
            max_agents_per_run: 1,
            max_parallel_sessions: super::SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: super::SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: super::SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: super::RuntimeChanges::Ask,
        },
        scope: None,
        personas,
        memory: None,
        capture: None,
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    }
}

/// MOD-133 D3: an empty `integrate` is absent from the JSON (a `local` run's snapshot keeps
/// its bytes, `V` unbumped), and a blob without the key decodes to an empty map; an entry
/// round-trips keyed by the repo id.
#[test]
fn snapshot_integrate_is_absent_when_empty_and_round_trips() {
    use crate::model::RepoId;
    use crate::model::integration::IntegrateMode;

    let mut snapshot = graph_snapshot(Vec::new(), Vec::new());
    let value = serde_json::to_value(&snapshot).expect("a snapshot serialises");
    assert!(value.get("integrate").is_none(), "{value}");
    assert_eq!(
        serde_json::from_value::<super::GraphSnapshot>(value).expect("it decodes"),
        snapshot
    );

    let repo = RepoId(Uuid::from_u128(7));
    snapshot.integrate.insert(
        repo,
        super::IntegrateSnapshot {
            mode: IntegrateMode::Push,
            remote: "git@example.invalid:core.git".to_owned(),
            target_branch: "main".to_owned(),
            run_branch: None,
        },
    );
    let value = serde_json::to_value(&snapshot).expect("a snapshot serialises");
    assert_eq!(
        value.get("integrate"),
        Some(&json!({
            "00000000-0000-0000-0000-000000000007": {
                "mode": "push",
                "remote": "git@example.invalid:core.git",
                "target_branch": "main",
            }
        }))
    );
    assert_eq!(
        serde_json::from_value::<super::GraphSnapshot>(value).expect("it decodes"),
        snapshot
    );
}

/// MOD-133 M3 D1: an entry without a run branch writes exactly M1's bytes (no `run_branch`
/// key, so a `push` snapshot is unchanged), a blob without the key decodes to `None`, and a
/// `pull_request` entry's run branch round-trips.
#[test]
fn integrate_snapshot_run_branch_is_absent_when_none_and_round_trips() {
    use crate::model::integration::IntegrateMode;

    let push = super::IntegrateSnapshot {
        mode: IntegrateMode::Push,
        remote: "git@example.invalid:core.git".to_owned(),
        target_branch: "main".to_owned(),
        run_branch: None,
    };
    let text = serde_json::to_string(&push).expect("an entry serialises");
    assert_eq!(
        text,
        r#"{"mode":"push","remote":"git@example.invalid:core.git","target_branch":"main"}"#
    );
    assert_eq!(
        serde_json::from_str::<super::IntegrateSnapshot>(&text).expect("it decodes"),
        push
    );

    let pull_request = super::IntegrateSnapshot {
        mode: IntegrateMode::PullRequest,
        run_branch: Some("htui/item/MOD-7".to_owned()),
        ..push
    };
    let value = serde_json::to_value(&pull_request).expect("an entry serialises");
    assert_eq!(
        value,
        json!({
            "mode": "pull_request",
            "remote": "git@example.invalid:core.git",
            "target_branch": "main",
            "run_branch": "htui/item/MOD-7",
        })
    );
    assert_eq!(
        serde_json::from_value::<super::IntegrateSnapshot>(value).expect("it decodes"),
        pull_request
    );
}

fn frozen(name: &str) -> crate::model::persona::SnapshotPersona {
    use crate::model::persona::{PersonaPermission, PersonaTools, SnapshotPersona};
    SnapshotPersona {
        name: name.to_owned(),
        digest: "sha256:00".to_owned(),
        body: format!("You are the {name}.\n"),
        tools: PersonaTools::default(),
        permission: PersonaPermission::default(),
    }
}

fn toolbox_with(server: &str) -> super::SnapshotToolbox {
    super::SnapshotToolbox {
        servers: vec![super::SnapshotMcpServer {
            id: crate::model::ids::McpServerId::new(),
            name: server.to_owned(),
            description: String::new(),
            transport: crate::model::mcp::McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: vec![(
                "API_TOKEN".to_owned(),
                crate::model::mcp::EnvValue::Secret("billing".to_owned()),
            )],
            allow: Vec::new(),
            deny: Vec::new(),
        }],
        commands: Vec::new(),
        env_presets: Vec::new(),
    }
}

/// MOD-127 M2 D6: no toolbox and no pick is absent from the JSON, so a run with no server
/// (and every snapshot written before M2) keeps its bytes and decodes to the same value.
#[test]
fn a_snapshot_without_a_toolbox_omits_the_keys_and_decodes_without_one() {
    let snapshot = graph_snapshot(vec![snapshot_phase(None)], Vec::new());
    let json = serde_json::to_value(&snapshot).expect("encodes");
    assert!(json.get("toolbox").is_none(), "{json}");
    assert!(json["phases"][0].get("mcp").is_none(), "{json}");
    let back: super::GraphSnapshot = serde_json::from_value(json).expect("decodes");
    assert_eq!(back, snapshot);
    assert_eq!(back.toolbox, None);
    assert!(back.phases[0].mcp.is_empty());
}

/// MOD-127 M2 D6, D3: the toolbox and a phase's picks round-trip, and the record names a secret
/// and never holds its value.
#[test]
fn a_frozen_toolbox_round_trips_with_secret_names_only() {
    let mut phase = snapshot_phase(None);
    phase.mcp = vec![super::McpPick {
        server: 0,
        level: crate::model::skill::BindingLevel::Phase,
        active: false,
    }];
    let mut snapshot = graph_snapshot(vec![phase], Vec::new());
    snapshot.toolbox = Some(toolbox_with("docs"));

    let json = serde_json::to_value(&snapshot).expect("encodes");
    assert_eq!(
        json["phases"][0]["mcp"],
        serde_json::json!([{ "server": 0, "level": "phase", "active": false }])
    );
    assert_eq!(
        json["toolbox"]["servers"][0]["env"],
        serde_json::json!([["API_TOKEN", { "secret": "billing" }]])
    );
    let back: super::GraphSnapshot = serde_json::from_value(json).expect("decodes");
    assert_eq!(back, snapshot);
}

/// MOD-127 M2 D6: [`super::SnapshotMcpServer::from`] copies the record's launch fields and
/// leaves out its stamps and author.
#[test]
fn a_frozen_server_is_the_neutral_record() {
    let server = crate::model::mcp::McpServer {
        id: crate::model::ids::McpServerId::new(),
        name: "web".to_owned(),
        description: "fetch".to_owned(),
        transport: crate::model::mcp::McpTransport::Http,
        command: String::new(),
        args: Vec::new(),
        url: Some("https://mcp.example.test".to_owned()),
        headers: vec![(
            "Authorization".to_owned(),
            crate::model::mcp::EnvValue::Secret("gateway".to_owned()),
        )],
        env: Vec::new(),
        allow: vec!["fetch".to_owned()],
        deny: vec!["post".to_owned()],
        created_by: crate::model::ids::UserId::new(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    let frozen = super::SnapshotMcpServer::from(&server);
    let json = serde_json::to_value(&frozen).expect("encodes");
    assert!(json.get("created_by").is_none() && json.get("updated_at").is_none());
    assert_eq!(frozen.id, server.id);
    assert_eq!(frozen.headers, server.headers);
    assert_eq!((frozen.allow, frozen.deny), (server.allow, server.deny));
}

/// MOD-127 M3 D8: a snapshot written by M2 (a toolbox of servers, a phase with `mcp` picks and
/// no other toolbox key) decodes with no command and no preset, and writes its bytes back.
#[test]
fn an_m2_snapshot_decodes_with_no_command_or_preset() {
    let mut phase = snapshot_phase(None);
    phase.mcp = vec![super::McpPick {
        server: 0,
        level: crate::model::skill::BindingLevel::Project,
        active: true,
    }];
    let mut snapshot = graph_snapshot(vec![phase], Vec::new());
    snapshot.toolbox = Some(toolbox_with("docs"));
    let m2 = serde_json::to_string(&snapshot).expect("encodes");
    assert!(!m2.contains("\"commands\""), "{m2}");
    assert!(!m2.contains("\"env_presets\""), "{m2}");
    assert!(!m2.contains("\"env\":[{"), "no phase `env` picks: {m2}");

    let back: super::GraphSnapshot = serde_json::from_str(&m2).expect("decodes");
    let toolbox = back.toolbox.as_ref().expect("the servers survive");
    assert!(toolbox.commands.is_empty() && toolbox.env_presets.is_empty());
    assert!(back.phases[0].commands.is_empty() && back.phases[0].env.is_empty());
    assert_eq!(serde_json::to_string(&back).expect("encodes"), m2);

    // An M2 toolbox object read as JSON text, with no new key at all.
    let raw: super::SnapshotToolbox = serde_json::from_str(r#"{"servers":[]}"#).expect("decodes");
    assert!(raw.commands.is_empty() && raw.env_presets.is_empty());
}

/// MOD-127 M3 D8: commands, presets and a phase's command and env picks round-trip; a pick is
/// `{index, level, active}` and a preset names its secret, never a value.
#[test]
fn a_frozen_command_and_preset_round_trip() {
    let mut phase = snapshot_phase(None);
    phase.commands = vec![super::TogglePick {
        index: 0,
        level: crate::model::skill::BindingLevel::Phase,
        active: true,
    }];
    phase.env = vec![super::TogglePick {
        index: 0,
        level: crate::model::skill::BindingLevel::Global,
        active: false,
    }];
    let mut snapshot = graph_snapshot(vec![phase], Vec::new());
    snapshot.toolbox = Some(super::SnapshotToolbox {
        servers: Vec::new(),
        commands: vec![super::SnapshotCommand {
            id: crate::model::ids::CommandId::new(),
            name: "ship".to_owned(),
            description: "release".to_owned(),
            body: "Tag and push.".to_owned(),
        }],
        env_presets: vec![super::SnapshotEnvPreset {
            id: crate::model::ids::EnvPresetId::new(),
            name: "billing".to_owned(),
            description: String::new(),
            entries: vec![
                (
                    "API_TOKEN".to_owned(),
                    crate::model::mcp::EnvValue::Secret("BILLING_TOKEN".to_owned()),
                ),
                (
                    "REGION".to_owned(),
                    crate::model::mcp::EnvValue::Literal("eu-west".to_owned()),
                ),
            ],
        }],
    });

    let json = serde_json::to_value(&snapshot).expect("encodes");
    assert_eq!(
        json["phases"][0]["commands"],
        serde_json::json!([{ "index": 0, "level": "phase", "active": true }])
    );
    assert_eq!(
        json["phases"][0]["env"],
        serde_json::json!([{ "index": 0, "level": "global", "active": false }])
    );
    assert_eq!(json["toolbox"]["commands"][0]["body"], "Tag and push.");
    assert_eq!(
        json["toolbox"]["env_presets"][0]["entries"],
        serde_json::json!([
            ["API_TOKEN", { "secret": "BILLING_TOKEN" }],
            ["REGION", { "literal": "eu-west" }]
        ])
    );
    let back: super::GraphSnapshot = serde_json::from_value(json).expect("decodes");
    assert_eq!(back, snapshot);
}

/// MOD-127 M3 D8: [`super::SnapshotCommand::from`] and [`super::SnapshotEnvPreset::from`] copy
/// the record's content and leave out its stamps and author.
#[test]
fn a_frozen_command_and_preset_are_the_neutral_records() {
    let now = chrono::Utc::now();
    let command = crate::model::command::Command {
        id: crate::model::ids::CommandId::new(),
        name: "ship".to_owned(),
        description: "release".to_owned(),
        body: "Tag and push.".to_owned(),
        created_by: crate::model::ids::UserId::new(),
        created_at: now,
        updated_at: now,
    };
    let frozen = super::SnapshotCommand::from(&command);
    let json = serde_json::to_value(&frozen).expect("encodes");
    assert!(json.get("created_by").is_none() && json.get("updated_at").is_none());
    assert_eq!(
        (frozen.id, frozen.name, frozen.description, frozen.body),
        (command.id, command.name, command.description, command.body)
    );

    let preset = crate::model::env_preset::EnvPreset {
        id: crate::model::ids::EnvPresetId::new(),
        name: "billing".to_owned(),
        description: "the billing sandbox".to_owned(),
        entries: vec![(
            "API_TOKEN".to_owned(),
            crate::model::mcp::EnvValue::Secret("BILLING_TOKEN".to_owned()),
        )],
        created_by: crate::model::ids::UserId::new(),
        created_at: now,
        updated_at: now,
    };
    let frozen = super::SnapshotEnvPreset::from(&preset);
    let json = serde_json::to_value(&frozen).expect("encodes");
    assert!(json.get("created_by").is_none() && json.get("updated_at").is_none());
    assert_eq!(
        (frozen.id, frozen.name, frozen.description, frozen.entries),
        (preset.id, preset.name, preset.description, preset.entries)
    );
}

#[test]
fn a_persona_less_phase_serialises_without_a_persona_key() {
    let phase = snapshot_phase(None);
    let text = serde_json::to_string(&phase).expect("encodes");
    assert!(!text.contains("\"persona\""), "{text}");

    let back: super::SnapshotPhase = serde_json::from_str(&text).expect("decodes");
    assert_eq!(back.persona, None);
    assert_eq!(back, phase);
}

#[test]
fn a_bound_phase_carries_its_persona_name() {
    let phase = snapshot_phase(Some("reviewer"));
    let text = serde_json::to_string(&phase).expect("encodes");
    assert!(text.ends_with(",\"persona\":\"reviewer\"}"), "{text}");

    let back: super::SnapshotPhase = serde_json::from_str(&text).expect("decodes");
    assert_eq!(back, phase);
}

/// MOD-163 D11: a pre-MOD-163 snapshot has no `memory` key and decodes as `None`; a `None`
/// snapshot writes no key; a frozen memory round-trips and leaves `phases` and `edges` (the
/// only inputs `topology_v2` hashes) as they were.
#[test]
fn a_snapshot_without_memory_decodes_as_none_and_writes_no_key() {
    use crate::model::memory::{MemoryKind, MemorySource, SnapshotMemory, SnapshotMemoryEntry};
    let snapshot = graph_snapshot(vec![snapshot_phase(None)], Vec::new());
    let value = serde_json::to_value(&snapshot).expect("encodes");
    assert!(value.get("memory").is_none(), "{value}");
    let back: super::GraphSnapshot = serde_json::from_value(value).expect("old JSON decodes");
    assert_eq!(back.memory, None);

    let mut with = snapshot.clone();
    with.memory = Some(SnapshotMemory {
        estimator: "chars-v2".to_owned(),
        total: 1,
        entries: vec![SnapshotMemoryEntry {
            id: crate::model::MemoryEntryId::from_uuid(Uuid::from_u128(1)),
            version: 1,
            kind: MemoryKind::Fact,
            subject: "Build cache".to_owned(),
            body: "Clear target/.".to_owned(),
            source: MemorySource::Person,
            trusted: false,
        }],
        searchable: false,
    });
    let value = serde_json::to_value(&with).expect("encodes");
    assert_eq!(value["memory"]["total"], 1, "{value}");
    let back: super::GraphSnapshot = serde_json::from_value(value).expect("decodes");
    assert_eq!(back, with);
    assert_eq!(
        (&back.phases, &back.edges),
        (&snapshot.phases, &snapshot.edges)
    );
}

/// MOD-164 D8: a pre-MOD-164 snapshot has no `capture` key and decodes as `None` (capture
/// off); a `None` snapshot writes no key; a frozen capture round-trips, its model or not.
#[test]
fn a_snapshot_without_capture_decodes_as_none_and_writes_no_key() {
    let snapshot = graph_snapshot(vec![snapshot_phase(None)], Vec::new());
    let value = serde_json::to_value(&snapshot).expect("encodes");
    assert!(value.get("capture").is_none(), "{value}");
    let back: super::GraphSnapshot = serde_json::from_value(value).expect("old JSON decodes");
    assert_eq!(back.capture, None);

    for model in [
        None,
        Some(super::SnapshotCaptureModel {
            agent_id: crate::model::AgentId::from_uuid(Uuid::from_u128(7)),
            agent_name: "agy".to_owned(),
            model: "light-1".to_owned(),
        }),
    ] {
        let mut with = snapshot.clone();
        with.capture = Some(super::SnapshotCapture { model });
        let value = serde_json::to_value(&with).expect("encodes");
        assert!(value["capture"].is_object(), "{value}");
        let back: super::GraphSnapshot = serde_json::from_value(value).expect("decodes");
        assert_eq!(back, with);
    }
    let off: super::SnapshotCapture =
        serde_json::from_value(serde_json::json!({})).expect("a model-less capture decodes");
    assert_eq!(off.model, None);
}

#[test]
fn a_snapshot_without_personas_omits_the_key() {
    let snapshot = graph_snapshot(vec![snapshot_phase(None)], Vec::new());
    let text = serde_json::to_string(&snapshot).expect("encodes");
    assert!(!text.contains("\"personas\""), "{text}");
    let back: super::GraphSnapshot = serde_json::from_str(&text).expect("old JSON decodes");
    assert!(back.personas.is_empty());
    assert_eq!(back, snapshot);

    let bound = graph_snapshot(
        vec![snapshot_phase(Some("reviewer"))],
        vec![frozen("reviewer")],
    );
    let text = serde_json::to_string(&bound).expect("encodes");
    assert!(
        text.contains("\"personas\":[{\"name\":\"reviewer\""),
        "{text}"
    );
    let back: super::GraphSnapshot = serde_json::from_str(&text).expect("decodes");
    assert_eq!(back, bound);
}

#[test]
fn persona_for_finds_refuses_and_skips() {
    use crate::model::persona::PersonaNotInSnapshot;

    let carried = graph_snapshot(
        vec![snapshot_phase(None), snapshot_phase(Some("reviewer"))],
        vec![frozen("architect"), frozen("reviewer")],
    );
    assert_eq!(carried.persona_for(&carried.phases[0]), Ok(None));
    assert_eq!(
        carried.persona_for(&carried.phases[1]),
        Ok(Some(&carried.personas[1]))
    );

    let missing = graph_snapshot(
        vec![snapshot_phase(Some("reviewer"))],
        vec![frozen("architect")],
    );
    assert_eq!(
        missing.persona_for(&missing.phases[0]),
        Err(PersonaNotInSnapshot {
            persona: "reviewer".into()
        })
    );
}

/// MOD-72 plan D3: step first, then the kind by bytes, so `"Zed"` sorts before `"edit"`,
/// which a collation would reverse.
#[test]
fn tool_call_counts_sort_by_step_then_kind_bytes() {
    let s1 = StepId::from_uuid(Uuid::from_u128(1));
    let s2 = StepId::from_uuid(Uuid::from_u128(2));
    let row = |step: StepId, tool_kind: &str| ToolCallCount {
        step,
        tool_kind: tool_kind.to_owned(),
        calls: 1,
    };
    let mut rows = vec![
        row(s2, "read"),
        row(s1, "read"),
        row(s1, "edit"),
        row(s1, "Zed"),
    ];

    ToolCallCount::sort_canonical(&mut rows);

    assert_eq!(
        rows,
        vec![
            row(s1, "Zed"),
            row(s1, "edit"),
            row(s1, "read"),
            row(s2, "read"),
        ]
    );
}

/// MOD-55 plan P5, amendment A-3: a spec written before `phase_name` existed reads back as a
/// chat, not as `""` (which a bare `#[serde(default)]` on a `String` would give), and
/// [`ChatRunSpec::for_edit_help`](super::ChatRunSpec::for_edit_help) changes nothing but the
/// phase.
#[test]
fn a_spec_without_phase_name_deserialises_as_chat() {
    use super::{CHAT_PHASE, ChatRunSpec, EDIT_HELP_PHASE};
    use crate::fixtures::ids;

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    assert_eq!(chat.phase_name, CHAT_PHASE, "mint marks a chat");

    let mut value = serde_json::to_value(&chat).expect("encodes");
    let removed = value
        .as_object_mut()
        .expect("a spec is an object")
        .remove("phase_name");
    assert_eq!(removed, Some(json!("chat")), "the key is written");
    let back: ChatRunSpec = serde_json::from_value(value).expect("old JSON decodes");
    assert_eq!(
        back.phase_name, "chat",
        "the serde default is the chat phase"
    );
    assert_eq!(back, chat);

    let help = chat.clone().for_edit_help();
    assert_eq!(help.phase_name, EDIT_HELP_PHASE);
    assert_eq!(
        ChatRunSpec {
            phase_name: CHAT_PHASE.to_owned(),
            ..help
        },
        chat,
        "for_edit_help keeps every other field"
    );
}

/// MOD-118 M3 D4: [`ChatRunSpec::for_requirement_rewrite`](super::ChatRunSpec::for_requirement_rewrite)
/// marks the step `requirement_rewrite` and changes nothing else.
#[test]
fn for_requirement_rewrite_names_its_phase() {
    use super::{CHAT_PHASE, ChatRunSpec, REQUIREMENT_REWRITE_PHASE};
    use crate::fixtures::ids;

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("haiku".to_owned()),
    );
    let rewrite = chat.clone().for_requirement_rewrite();
    assert_eq!(REQUIREMENT_REWRITE_PHASE, "requirement_rewrite");
    assert_eq!(rewrite.phase_name, REQUIREMENT_REWRITE_PHASE);
    assert_eq!(
        ChatRunSpec {
            phase_name: CHAT_PHASE.to_owned(),
            ..rewrite
        },
        chat,
        "for_requirement_rewrite keeps every other field"
    );
}

/// MOD-136 S1: a coordinator turn is a run kind of its own, declared after `chat`.
#[test]
fn the_coordinator_kind_reads_and_writes_as_coordinator() {
    use super::RunKind;

    assert_eq!(RunKind::Coordinator.as_str(), "coordinator");
    assert_eq!("coordinator".parse::<RunKind>(), Ok(RunKind::Coordinator));
    assert_eq!(
        serde_json::to_value(RunKind::Coordinator).expect("encodes"),
        json!("coordinator")
    );
    assert_eq!(
        RunKind::ALL.last().copied(),
        Some(RunKind::Coordinator),
        "declared after chat"
    );
}

/// MOD-136 S3: the owner answers the `project_id` and `workspace_id` its run carries: the
/// project, or the workspace's scope row and the workspace.
#[test]
fn a_coordinator_owner_names_the_runs_project_and_workspace() {
    use super::CoordinatorOwner;
    use crate::fixtures::ids;
    use crate::model::ids::ProjectId;

    let project = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    assert_eq!(project.project(), ids::PROJECT_HTUI);
    assert_eq!(project.workspace(), None);

    let scope_row = ProjectId::from_uuid(Uuid::from_u128(7));
    let workspace = CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row,
    };
    assert_eq!(
        workspace.project(),
        scope_row,
        "the scope row is the run's project"
    );
    assert_eq!(workspace.workspace(), Some(ids::WORKSPACE_PLATFORM));
    assert_ne!(project, workspace);

    for owner in [project, workspace] {
        let back: CoordinatorOwner =
            serde_json::from_value(serde_json::to_value(owner).expect("encodes")).expect("decodes");
        assert_eq!(back, owner, "an owner survives JSON");
    }
}

/// MOD-136 M4 S2: `relayed_by` sets `relayed_from` and nothing else; `mint` sets none.
#[test]
fn relayed_by_sets_only_the_relay_link() {
    use super::{CoordinatorOwner, CoordinatorRunSpec};
    use crate::fixtures::ids;

    let plain = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    assert_eq!(plain.relayed_from, None, "a minted spec relays nothing");
    let origin = RunId::new();
    let relayed = plain.clone().relayed_by(origin);
    assert_eq!(relayed.relayed_from, Some(origin));
    assert_eq!(
        CoordinatorRunSpec {
            relayed_from: None,
            ..relayed
        },
        plain,
        "relayed_by changes no other field"
    );
}

/// MOD-136 S4: `CoordinatorRunSpec::mint` mints a run id and a step id apart from every other
/// mint's, stamps the clock at `timestamptz`'s microseconds, and keeps what it was given.
#[test]
fn a_coordinator_spec_mints_distinct_ids_and_truncates_its_clock() {
    use super::{COORDINATOR_PHASE, CoordinatorOwner, CoordinatorRunSpec};
    use crate::fixtures::ids;
    use chrono::Timelike as _;

    assert_eq!(COORDINATOR_PHASE, "coordinator");
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let mint = || {
        CoordinatorRunSpec::mint(
            owner,
            ids::BOX,
            ids::USER,
            ids::AGENT_CLAUDE,
            "sonnet".to_owned(),
        )
    };
    let (a, b) = (mint(), mint());

    assert_ne!(a.run_id, b.run_id, "two mints, two runs");
    assert_ne!(a.step_id, b.step_id, "two mints, two steps");
    assert_ne!(
        a.run_id.as_uuid(),
        a.step_id.as_uuid(),
        "the run and its step are different rows"
    );
    assert_eq!(
        a.started_at.nanosecond() % 1_000,
        0,
        "truncated to microseconds"
    );
    assert_eq!(a.owner, owner);
    assert_eq!(a.target_box_id, ids::BOX);
    assert_eq!(a.started_by, ids::USER);
    assert_eq!(a.agent_id, ids::AGENT_CLAUDE);
    assert_eq!(a.model, "sonnet");
}

// ---- MOD-138 T1: snapshot v2 (D1, D2, D4) ----

/// `snapshot_phase(None)` at `name`, `position` and `retry_limit`.
fn phase_at(name: &str, position: i32, retry_limit: i32) -> super::SnapshotPhase {
    super::SnapshotPhase {
        name: name.to_owned(),
        position,
        retry_limit,
        ..snapshot_phase(None)
    }
}

fn edge(
    from: &str,
    to: &str,
    kind: crate::model::kind::EdgeKind,
    loop_limit: Option<i32>,
) -> super::SnapshotEdge {
    super::SnapshotEdge {
        from: from.to_owned(),
        to: to.to_owned(),
        kind,
        predicate: None,
        loop_limit,
    }
}

fn divide_block() -> super::SnapshotDivide {
    use crate::model::ids::{AgentId, PersonaId};
    super::SnapshotDivide {
        planner: super::SnapshotSeat {
            agent_id: Some(AgentId::from_uuid(Uuid::from_u128(7))),
            model: Some("opus".to_owned()),
            persona_id: None,
        },
        integrate: super::SnapshotSeat {
            agent_id: None,
            model: None,
            persona_id: Some(PersonaId::from_uuid(Uuid::from_u128(8))),
        },
        max_parts: Some(4),
        default_parts: vec![super::SnapshotPart {
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: "Build the API".to_owned(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: Some("its tests pass".to_owned()),
            agent_id: None,
            model: None,
            persona_id: None,
        }],
    }
}

/// D1 (plan risk 1): a linear phase carries none of the v2 keys, so it serialises exactly as
/// v1 did and its v1 digest does not move. `split` is derived and never written (A1).
#[test]
fn a_step_phase_serialises_without_the_v2_keys() {
    let text = serde_json::to_string(&snapshot_phase(None)).expect("encodes");
    for key in [
        "\"role\"",
        "\"palette\"",
        "\"plan_scope\"",
        "\"divide\"",
        "\"split\"",
    ] {
        assert!(!text.contains(key), "{key} in {text}");
    }
    assert!(text.ends_with("\"judge\":null}"), "{text}");
}

/// MOD-143 S7: a node with no subgraph block writes no `subgraph` key, so every v1 and v2
/// snapshot keeps its bytes and its digest.
#[test]
fn a_step_phase_serialises_without_subgraph() {
    let text = serde_json::to_string(&snapshot_phase(None)).expect("encodes");
    assert!(!text.contains("\"subgraph\""), "{text}");
    assert!(text.ends_with("\"judge\":null}"), "{text}");
    let planner = super::SnapshotPhase {
        role: super::NodeRole::Planner,
        divide: Some(divide_block()),
        ..snapshot_phase(None)
    };
    let text = serde_json::to_string(&planner).expect("encodes");
    assert!(!text.contains("\"subgraph\""), "{text}");
    let back: super::SnapshotPhase = serde_json::from_str(&text).expect("decodes");
    assert_eq!(back.subgraph, None);
}

/// MOD-143 S7: a subgraph node carries its role and its frozen child graph, and round-trips.
#[test]
fn a_subgraph_phase_round_trips() {
    let child = graph_snapshot(vec![phase_at("implement", 0, 1)], Vec::new());
    let phase = super::SnapshotPhase {
        role: super::NodeRole::Subgraph,
        subgraph: Some(super::SnapshotSubgraph {
            graph: Box::new(child),
            source: crate::model::kind::SubgraphSource::Children,
        }),
        ..snapshot_phase(None)
    };
    let value = serde_json::to_value(&phase).expect("encodes");
    assert_eq!(value["role"], json!("subgraph"));
    assert_eq!(value["subgraph"]["source"], json!("children"));
    assert_eq!(
        value["subgraph"]["graph"]["phases"][0]["name"],
        json!("implement")
    );
    let back: super::SnapshotPhase = serde_json::from_value(value).expect("decodes");
    assert_eq!(back, phase, "encode then decode is the identity");
}

/// MOD-143 S7: the digest view keeps the topology-bearing fields and blanks the envelope.
#[test]
fn digest_view_keeps_the_topology_and_blanks_the_envelope() {
    use crate::model::kind::GraphScope;
    let mut child = graph_snapshot(vec![phase_at("implement", 0, 1)], Vec::new());
    child.graph.scope = Some(GraphScope::Library);
    child.graph.revision = Some(9);
    child.settings.max_parallel_sessions = 1;
    child.phases[0].mcp.push(super::McpPick {
        server: 0,
        level: crate::model::skill::BindingLevel::Project,
        active: true,
    });
    let view = child.digest_view();
    assert_eq!(view.graph.id, child.graph.id);
    assert_eq!(view.graph.name, child.graph.name);
    assert_eq!(view.graph.scope, None);
    assert_eq!(view.graph.revision, None);
    assert_eq!(view.settings, super::SnapshotSettings::digest_blank());
    assert!(view.phases[0].mcp.is_empty(), "picks are stripped");
    assert_eq!(view.phases[0].name, "implement");
    assert_eq!(view.topology, child.topology);
}

#[test]
fn a_planner_phase_carries_its_role_and_divide() {
    use crate::model::kind::PlanScope;
    let phase = super::SnapshotPhase {
        role: super::NodeRole::Planner,
        palette: true,
        plan_scope: Some(PlanScope::Parts),
        divide: Some(divide_block()),
        ..snapshot_phase(Some("planner"))
    };
    let value = serde_json::to_value(&phase).expect("encodes");
    assert_eq!(value["role"], json!("planner"));
    assert_eq!(value["palette"], json!(true));
    assert_eq!(value["plan_scope"], json!("parts"));
    assert_eq!(value["divide"]["max_parts"], json!(4));
    assert_eq!(value["divide"]["planner"]["model"], json!("opus"));
    assert_eq!(value["divide"]["default_parts"][0]["key"], json!("api"));
    assert!(value.get("split").is_none(), "split is never written (A1)");

    let back: super::SnapshotPhase = serde_json::from_value(value).expect("decodes");
    assert_eq!(back, phase, "encode then decode is the identity");
}

/// A1 (F1): `split()` is `divide` exactly when a divide block is frozen, else what `fan_out`
/// implies (`ck_phase_split_fan_out`).
#[test]
fn split_is_divide_then_fan_out() {
    use crate::model::kind::Split;
    let divide = super::SnapshotPhase {
        divide: Some(divide_block()),
        ..snapshot_phase(None)
    };
    assert_eq!(divide.split(), Split::Divide);
    let compete = super::SnapshotPhase {
        fan_out: 2,
        ..snapshot_phase(None)
    };
    assert_eq!(compete.split(), Split::Compete);
    assert_eq!(snapshot_phase(None).split(), Split::None);
}

#[test]
fn a_v2_snapshot_round_trips_edges_source_scope_revision_and_bounds() {
    use crate::model::kind::{EdgeKind, EdgePredicate, GraphScope};
    let mut snapshot = graph_snapshot(
        vec![phase_at("plan", 0, 1), phase_at("review", 1, 2)],
        Vec::new(),
    );
    assert_eq!(snapshot.v, 2, "the version this crate writes (D1)");
    snapshot.graph.scope = Some(GraphScope::Library);
    snapshot.graph.revision = Some(7);
    snapshot.source = Some(super::SnapshotSource {
        how: super::SourceHow::KindDefault,
    });
    snapshot.edges = vec![
        super::SnapshotEdge {
            predicate: Some(EdgePredicate(json!({ "verdict": "approve" }))),
            ..edge("plan", "review", EdgeKind::If, None)
        },
        edge("review", "plan", EdgeKind::ChangesRequested, Some(2)),
    ];
    snapshot.settings.max_parallel_sessions = 2;
    snapshot.settings.max_plan_revisions = 5;
    snapshot.settings.max_child_runs = 1;
    snapshot.settings.runtime_changes = super::RuntimeChanges::Off;

    let text = serde_json::to_string(&snapshot).expect("encodes");
    assert!(text.contains("\"edges\":[{\"from\":\"plan\""), "{text}");
    assert!(
        text.contains("\"source\":{\"how\":\"kind_default\"}"),
        "{text}"
    );
    assert!(
        text.contains("\"scope\":{\"owner\":\"library\"},\"revision\":7"),
        "{text}"
    );
    assert!(text.contains("\"max_parallel_sessions\":2"), "{text}");
    assert!(text.contains("\"runtime_changes\":\"off\""), "{text}");

    let back: super::GraphSnapshot = serde_json::from_str(&text).expect("decodes");
    assert_eq!(back, snapshot, "encode then decode is the identity");
}

/// D1: a blob written before MOD-138 (no `edges`, `source`, bounds or graph scope) decodes,
/// every new field at its default.
#[test]
fn a_v1_blob_decodes_with_v2_defaults() {
    let v1 = json!({
        "v": 1,
        "graph": {
            "id": "01a06490-c789-7000-8000-000000000501",
            "name": "feature",
            "is_override": false,
        },
        "topology": "sha256:00",
        "mode": "auto",
        "phases": [serde_json::to_value(snapshot_phase(None)).expect("encodes")],
        "settings": {
            "default_isolation": "local",
            "per_token_cap_run": null,
            "per_token_cap_batch": null,
            "max_fan_out": 1,
            "max_agents_per_run": 1,
        },
        "scope": null,
    });
    let back: super::GraphSnapshot = serde_json::from_value(v1).expect("a v1 blob decodes");
    assert_eq!(back.v, super::GraphSnapshot::V1);
    assert!(back.edges.is_empty(), "the lift fills them, not serde");
    assert_eq!(back.source, None);
    assert_eq!((back.graph.scope, back.graph.revision), (None, None));
    assert_eq!(
        (
            back.settings.max_parallel_sessions,
            back.settings.max_plan_revisions,
            back.settings.max_child_runs,
            back.settings.runtime_changes,
        ),
        (4, 3, 8, super::RuntimeChanges::Ask),
        "the code defaults (D13)"
    );
    assert_eq!(
        (
            super::SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            super::SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            super::SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
        ),
        (4, 3, 8)
    );
    let phase = &back.phases[0];
    assert_eq!(phase.role, super::NodeRole::Step);
    assert!(!phase.palette);
    assert_eq!((phase.plan_scope, phase.divide.as_ref()), (None, None));
    assert_eq!(phase, &snapshot_phase(None));
}

/// F5: a predicate's bytes never depend on `serde_json`'s `preserve_order` (finding 4): its
/// object keys sort by bytes at every depth, arrays included.
#[test]
fn a_predicate_serialises_with_sorted_keys() {
    use crate::model::kind::{EdgeKind, EdgePredicate};
    use serde_json::{Map, Value};
    let mut inner = Map::new();
    inner.insert("y".to_owned(), json!(2));
    inner.insert("b".to_owned(), json!(3));
    let mut listed = Map::new();
    listed.insert("q".to_owned(), json!(1));
    listed.insert("c".to_owned(), json!(null));
    let mut outer = Map::new();
    outer.insert("z".to_owned(), Value::Array(vec![Value::Object(listed)]));
    outer.insert("a".to_owned(), Value::Object(inner));
    let edge = super::SnapshotEdge {
        predicate: Some(EdgePredicate(Value::Object(outer))),
        ..edge("a", "b", EdgeKind::If, None)
    };
    assert_eq!(
        serde_json::to_string(&edge).expect("encodes"),
        r#"{"from":"a","to":"b","kind":"if","predicate":{"a":{"b":3,"y":2},"z":[{"c":null,"q":1}]}}"#
    );
    let bare = super::SnapshotEdge {
        predicate: None,
        ..edge.clone()
    };
    assert_eq!(
        serde_json::to_string(&bare).expect("encodes"),
        r#"{"from":"a","to":"b","kind":"if"}"#,
        "no predicate, no loop limit: neither key is written"
    );
    let back: super::SnapshotEdge =
        serde_json::from_str(&serde_json::to_string(&edge).expect("encodes")).expect("decodes");
    assert_eq!(back, edge);
}

/// F13: one edge order, (position of `from`, position of `to`, kind bytes), an unknown key
/// last, ties by key bytes.
#[test]
fn edges_sort_by_position_then_kind() {
    use crate::model::kind::EdgeKind;
    let phases = vec![
        phase_at("implement", 1, 1),
        phase_at("plan", 0, 1),
        phase_at("review", 2, 1),
    ];
    let mut edges = vec![
        edge("review", "implement", EdgeKind::ChangesRequested, Some(1)),
        edge("ghost", "plan", EdgeKind::Next, None),
        edge("implement", "review", EdgeKind::Next, None),
        edge("plan", "implement", EdgeKind::Next, None),
        edge("plan", "review", EdgeKind::If, None),
        edge("plan", "implement", EdgeKind::AsksYou, None),
        edge("plan", "ghost", EdgeKind::Next, None),
    ];
    super::sort_snapshot_edges(&mut edges, &phases);
    let order: Vec<(&str, &str, &str)> = edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str(), edge.kind.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("plan", "implement", "asks_you"),
            ("plan", "implement", "next"),
            ("plan", "review", "if"),
            ("plan", "ghost", "next"),
            ("implement", "review", "next"),
            ("review", "implement", "changes_requested"),
            ("ghost", "plan", "next"),
        ]
    );
}

/// D4's "one rule, pinned equal": over every seeded graph and the awkward shapes (gaps, a
/// leading `review`, two `review`s, slice order unlike position order), the key-based edges
/// are exactly `seed::default_edges` mapped to names.
#[test]
fn default_snapshot_edges_is_seed_default_edges() {
    use crate::model::ids::{EdgeId, PhaseId, StepGraphId};
    use crate::seed::{KINDS, PhaseSeed, default_edges, phase_row};

    type Shape = (String, String, &'static str, Option<i32>);
    let mut shapes: Vec<Vec<(&'static str, i32, i32)>> = KINDS
        .iter()
        .map(|kind| {
            kind.phases
                .iter()
                .zip(0..)
                .map(|(phase, position)| (phase.name, position, 1))
                .collect()
        })
        .collect();
    shapes.push(vec![("implement", 0, 3), ("docs", 5, 1), ("review", 9, 2)]);
    shapes.push(vec![("review", 0, 1), ("implement", 1, 2), ("check", 2, 1)]);
    shapes.push(vec![
        ("plan", 0, 2),
        ("review", 1, 1),
        ("implement", 2, 4),
        ("review", 3, 1),
    ]);
    shapes.push(vec![("draft", 4, 2), ("review", 2, 1), ("spec", 0, 5)]);
    for rows in shapes {
        let graph = StepGraphId::new();
        let stored: Vec<_> = rows
            .iter()
            .map(|&(name, position, retry_limit)| {
                let seed = PhaseSeed {
                    name,
                    input_kinds: &[],
                    gate_hard: false,
                };
                let mut row = phase_row(PhaseId::new(), graph, position, &seed, chrono::Utc::now());
                row.retry_limit = retry_limit;
                row
            })
            .collect();
        let name_of = |id| {
            stored
                .iter()
                .find(|phase| phase.id == id)
                .map(|phase| phase.name.clone())
                .expect("an endpoint of the graph")
        };
        let mut seeded: Vec<Shape> = default_edges(&stored, EdgeId::new)
            .iter()
            .map(|e| {
                (
                    name_of(e.from),
                    name_of(e.to),
                    e.kind.as_str(),
                    e.loop_limit,
                )
            })
            .collect();
        let phases: Vec<_> = rows
            .iter()
            .map(|&(name, position, retry_limit)| phase_at(name, position, retry_limit))
            .collect();
        let keyed = super::default_snapshot_edges(&phases);
        assert!(keyed.iter().all(|e| e.predicate.is_none()));
        let mut keyed: Vec<Shape> = keyed
            .iter()
            .map(|e| (e.from.clone(), e.to.clone(), e.kind.as_str(), e.loop_limit))
            .collect();
        seeded.sort();
        keyed.sort();
        assert_eq!(keyed, seeded, "{rows:?}");
    }
}

/// D4: the lift fills a v1 snapshot's edges and keeps `v == 1`; a v2 snapshot is untouched,
/// edges or none.
#[test]
fn lift_v1_fills_default_edges_and_keeps_v1() {
    use crate::model::kind::EdgeKind;
    let phases = vec![
        phase_at("prd", 0, 1),
        phase_at("plan", 1, 1),
        phase_at("implement", 2, 3),
        phase_at("review", 3, 1),
    ];
    let mut v1 = super::GraphSnapshot {
        v: super::GraphSnapshot::V1,
        ..graph_snapshot(phases.clone(), Vec::new())
    };
    v1.lift_v1();
    assert_eq!(v1.v, 1, "resume tells a v1 run from a v2 one by `v`");
    assert_eq!(
        v1.edges,
        [
            edge("prd", "plan", EdgeKind::Next, None),
            edge("plan", "implement", EdgeKind::Next, None),
            edge("implement", "review", EdgeKind::Next, None),
            edge("review", "implement", EdgeKind::ChangesRequested, Some(3)),
        ]
    );
    let lifted = v1.clone();
    v1.lift_v1();
    assert_eq!(v1, lifted, "lifting twice changes nothing");

    let mut v2 = graph_snapshot(phases, Vec::new());
    let before = v2.clone();
    v2.lift_v1();
    assert_eq!(
        v2, before,
        "a v2 snapshot keeps the edges it froze, none included"
    );
}

// ---- MOD-138 M2 T1: walk_edges, reads_verdict (D1, D7) ----

fn feature_phases() -> Vec<super::SnapshotPhase> {
    vec![
        phase_at("prd", 0, 1),
        phase_at("plan", 1, 1),
        phase_at("implement", 2, 3),
        phase_at("review", 3, 1),
    ]
}

/// D1: a raw v1 blob with no edges (as serde decodes one) walks its lift, computed on the
/// spot; a lifted v1 and a v2 lend their own edges.
#[test]
fn walk_edges_lifts_a_raw_v1_blob_and_borrows_a_v2() {
    use std::borrow::Cow;
    let raw = super::GraphSnapshot {
        v: super::GraphSnapshot::V1,
        ..graph_snapshot(feature_phases(), Vec::new())
    };
    let mut lifted = raw.clone();
    lifted.lift_v1();
    let walked = raw.walk_edges();
    assert!(matches!(walked, Cow::Owned(_)), "the lift is computed");
    assert_eq!(&*walked, lifted.edges.as_slice(), "and equals lift_v1's");
    assert!(raw.edges.is_empty(), "walk_edges never writes the blob");
    assert!(matches!(lifted.walk_edges(), Cow::Borrowed(_)));

    let mut v2 = graph_snapshot(feature_phases(), Vec::new());
    v2.edges = vec![edge(
        "prd",
        "plan",
        crate::model::kind::EdgeKind::Next,
        None,
    )];
    let walked = v2.walk_edges();
    assert!(matches!(walked, Cow::Borrowed(_)));
    assert_eq!(&*walked, v2.edges.as_slice());
}

/// D1: a v2 snapshot with no edges is not lifted: its nodes are roots.
#[test]
fn a_v2_snapshot_with_no_edges_is_not_lifted() {
    let v2 = graph_snapshot(feature_phases(), Vec::new());
    assert_eq!(v2.v, super::GraphSnapshot::V);
    assert!(v2.walk_edges().is_empty());
    assert!(!v2.reads_verdict("review"));
}

/// D7: a node reads its verdict exactly when it has an outgoing `changes_requested` edge,
/// whatever its name; a raw v1 blob answers through its lift.
#[test]
fn reads_verdict_is_having_a_changes_requested_edge() {
    use crate::model::kind::EdgeKind;
    let raw = super::GraphSnapshot {
        v: super::GraphSnapshot::V1,
        ..graph_snapshot(feature_phases(), Vec::new())
    };
    assert!(raw.reads_verdict("review"), "the lift's review loop");
    for node in ["prd", "plan", "implement", "absent"] {
        assert!(!raw.reads_verdict(node), "{node}");
    }

    let mut v2 = graph_snapshot(
        vec![
            phase_at("implement", 0, 1),
            phase_at("check", 1, 1),
            phase_at("review", 2, 1),
        ],
        Vec::new(),
    );
    v2.edges = vec![
        edge("implement", "check", EdgeKind::Next, None),
        edge("check", "review", EdgeKind::Next, None),
        edge("check", "implement", EdgeKind::ChangesRequested, Some(2)),
        edge("review", "implement", EdgeKind::Fails, Some(2)),
    ];
    assert!(v2.reads_verdict("check"), "not named review, still reads");
    assert!(
        !v2.reads_verdict("review"),
        "named review, a `fails` edge only: no verdict"
    );
    assert!(!v2.reads_verdict("implement"));
}

/// Q-D: a `review` first in its graph gets no loop edge from the lift, so reads no verdict.
#[test]
fn a_review_first_in_its_graph_reads_no_verdict() {
    let raw = super::GraphSnapshot {
        v: super::GraphSnapshot::V1,
        ..graph_snapshot(
            vec![phase_at("review", 0, 1), phase_at("implement", 1, 2)],
            Vec::new(),
        )
    };
    assert!(!raw.reads_verdict("review"));
}

/// D5: a step encoded before `run_step.branch` existed decodes with none; a decided one
/// round-trips.
#[test]
fn run_step_branch_defaults_when_absent() {
    let mut step = crate::fixtures::demo_data()
        .steps
        .into_iter()
        .next()
        .expect("the fixture holds steps");
    step.branch = Some(json!({"deploy": true, "docs": false}));
    let mut value = serde_json::to_value(&step).expect("encodes");
    assert_eq!(value["branch"], json!({"deploy": true, "docs": false}));
    let back: super::RunStep = serde_json::from_value(value.clone()).expect("decodes");
    assert_eq!(back, step);

    value
        .as_object_mut()
        .expect("a step is an object")
        .remove("branch");
    let old: super::RunStep = serde_json::from_value(value).expect("old JSON decodes");
    assert_eq!(old.branch, None);
    assert_eq!(
        super::RunStep {
            branch: step.branch.clone(),
            ..old
        },
        step
    );
}

/// MOD-139 D3: a step encoded before `run_step.role`, `parent_step_id` and `node_key` existed
/// decodes as an ordinary step with neither; a part round-trips.
#[test]
fn run_step_role_defaults_when_absent() {
    let mut step = crate::fixtures::demo_data()
        .steps
        .into_iter()
        .next()
        .expect("the fixture holds steps");
    step.role = super::StepRole::Part;
    step.parent_step_id = Some(StepId::new());
    step.node_key = Some("implement/api".to_owned());
    let mut value = serde_json::to_value(&step).expect("encodes");
    assert_eq!(value["role"], json!("part"));
    assert_eq!(value["node_key"], json!("implement/api"));
    let back: super::RunStep = serde_json::from_value(value.clone()).expect("decodes");
    assert_eq!(back, step);

    let object = value.as_object_mut().expect("a step is an object");
    for key in ["role", "parent_step_id", "node_key"] {
        object.remove(key);
    }
    let old: super::RunStep = serde_json::from_value(value).expect("old JSON decodes");
    assert_eq!(old.role, super::StepRole::Step);
    assert_eq!(old.parent_step_id, None);
    assert_eq!(old.node_key, None);
    assert_eq!(
        super::RunStep {
            role: step.role,
            parent_step_id: step.parent_step_id,
            node_key: step.node_key.clone(),
            ..old
        },
        step
    );
}

/// MOD-164 D3: `capture` is a stage key at the reserved position -4, ahead of the other three
/// in reserved-position order.
#[test]
fn capture_is_a_stage_key_at_minus_four() {
    assert_eq!(
        super::STAGE_KEYS,
        ["revalidate", "capture", "pick", "prepare", "collect"]
    );
    assert_eq!(super::CAPTURE_KEY, "capture");
    assert_eq!(super::CAPTURE_POSITION, -4);
    assert!(super::STAGE_KEYS.contains(&super::CAPTURE_KEY));
    assert_eq!(super::STAGE_KEYS[1], super::CAPTURE_KEY);
}

/// MOD-166 M2 D1: `revalidate` is the first stage key, at the reserved position -5, and its
/// output kind is `memory_revalidation`. The keys sit in reserved-position order.
#[test]
fn revalidate_is_the_first_stage_key_at_minus_five() {
    assert_eq!(super::REVALIDATE_KEY, "revalidate");
    assert_eq!(super::REVALIDATE_POSITION, -5);
    assert_eq!(super::REVALIDATE_KIND, "memory_revalidation");
    assert_eq!(super::STAGE_KEYS[0], super::REVALIDATE_KEY);
    let positions = [
        super::REVALIDATE_POSITION,
        super::CAPTURE_POSITION,
        -3,
        super::PREPARE_POSITION,
        super::COLLECT_POSITION,
    ];
    assert!(positions.windows(2).all(|pair| pair[0] + 1 == pair[1]));
    assert_eq!(positions.len(), super::STAGE_KEYS.len());
}

/// MOD-132 M2 P6, P8: `prepare` at -2 and `collect` at -1 are stage keys, in
/// reserved-position order.
#[test]
fn prepare_and_collect_are_stage_keys_at_minus_two_and_minus_one() {
    assert_eq!(super::PREPARE_KEY, "prepare");
    assert_eq!(super::PREPARE_POSITION, -2);
    assert_eq!(super::COLLECT_KEY, "collect");
    assert_eq!(super::COLLECT_POSITION, -1);
    assert_eq!(super::STAGE_KEYS[3], super::PREPARE_KEY);
    assert_eq!(super::STAGE_KEYS[4], super::COLLECT_KEY);
}

/// MOD-132 M3 P2: a stage row is its key's stage; a node row carrying the key is not.
#[test]
fn is_stage_needs_the_stage_role_and_the_key() {
    use super::StepRole;
    let mut step = crate::fixtures::demo_data()
        .steps
        .into_iter()
        .next()
        .expect("the fixture holds steps");
    step.node_key = Some(super::COLLECT_KEY.to_owned());
    assert!(!step.is_stage(super::COLLECT_KEY), "a step row is no stage");
    step.role = StepRole::Stage;
    assert!(step.is_stage(super::COLLECT_KEY));
    assert!(!step.is_stage(super::PREPARE_KEY), "another key");
    step.node_key = None;
    assert!(!step.is_stage(super::COLLECT_KEY), "no key");
}

/// MOD-132 M2 P1: a run is driven when another box drives it on a target it names.
#[test]
fn is_driven_needs_a_target_and_another_driving_box() {
    use super::{Run, RunId, RunKind, RunMode};
    use crate::model::ids::{BoxId, ProjectId, TargetId, UserId};
    use chrono::{TimeZone as _, Utc};

    let at = Utc.with_ymd_and_hms(2026, 11, 16, 9, 0, 0).unwrap();
    let here = BoxId::from_uuid(Uuid::from_u128(1));
    let there = BoxId::from_uuid(Uuid::from_u128(2));
    let target = TargetId::from_uuid(Uuid::from_u128(3));
    let run = |target_box_id, executing_box_id, target_id| Run {
        id: RunId::from_uuid(Uuid::from_u128(1)),
        project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
        item_id: None,
        workspace_id: None,
        kind: RunKind::Graph,
        mode: RunMode::Manual,
        status: RunStatus::Running,
        target_box_id,
        executing_box_id,
        graph_snapshot: None,
        started_by: UserId::from_uuid(Uuid::from_u128(1)),
        queued_at: at,
        started_at: None,
        finished_at: None,
        failure: None,
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: at,
        target_id,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    for (target_box, driver, target_id, driven, why) in [
        (
            there,
            Some(here),
            Some(target),
            true,
            "another box drives a target's work",
        ),
        (
            here,
            Some(here),
            Some(target),
            false,
            "a local run, claimed",
        ),
        (here, None, Some(target), false, "a local run, queued"),
        (
            there,
            None,
            Some(target),
            false,
            "another box's own run, queued",
        ),
        (
            there,
            Some(here),
            None,
            false,
            "no target: a chat or pre-M2 run",
        ),
        (here, Some(here), None, false, "a chat run"),
    ] {
        assert_eq!(
            run(target_box, driver, target_id).is_driven(),
            driven,
            "{why}"
        );
    }
}
