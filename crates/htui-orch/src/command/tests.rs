//! Tests of `command`.
#![cfg(test)]

use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    Claim, GateOutcome, GraphSnapshot, Item, ItemState, OverlapRule, Resolution, Run, RunKind,
    RunStatus, RunStep, SnapshotPhase, Status, StepStatus,
};
use htui_core::store::{StoreError, not_startable};

use htui_core::model::StepId;

use super::{
    EngineError, GateAnswer, UnblockCase, accept_enabled, answer_gate_enabled, cleanup_enabled,
    close_out_enabled, collect_enabled, integrate_promotion, node_of, not_driven,
    not_waiting_to_collect, nothing_is_blocked, operator_row, promote_enabled, retry_admitted,
    retry_enabled, retry_group_enabled, run_is_walking, run_waits_at_a_gate, select_enabled,
    start_enabled, unblock_enabled, unmerged_park,
};
use crate::status::{Cursor, resumable};

/// `RUN_1`'s `review` step, at position 3, and the snapshot phase it walked.
fn review() -> (RunStep, SnapshotPhase) {
    let data = demo_data();
    let run = data
        .runs
        .iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1")
        .clone();
    let snapshot: GraphSnapshot =
        serde_json::from_value(run.graph_snapshot.expect("RUN_1 carries a snapshot"))
            .expect("the fixture snapshot is a `GraphSnapshot`");
    let step = data
        .steps
        .into_iter()
        .find(|step| step.run_id == ids::RUN_1 && step.position == 3)
        .expect("RUN_1 has a step at position 3");
    let phase = snapshot
        .phases
        .into_iter()
        .find(|phase| phase.position == 3)
        .expect("the snapshot has a phase at position 3");
    (step, phase)
}

/// MOD-139 M2 D1: a part maps to its planner node through its parent's position, a stage to
/// none, every other row by its own position.
#[test]
fn node_of_maps_parts_to_their_planner_and_stages_to_none() {
    use htui_core::model::StepRole;
    let (review, _) = review();
    let data = demo_data();
    let run = data
        .runs
        .iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1");
    let snapshot: GraphSnapshot = serde_json::from_value(
        run.graph_snapshot
            .clone()
            .expect("RUN_1 carries a snapshot"),
    )
    .expect("the fixture snapshot is a `GraphSnapshot`");
    let mut planner = review.clone();
    planner.id = StepId::new();
    planner.position = 2;
    planner.role = StepRole::Planner;
    let mut part = review.clone();
    part.id = StepId::new();
    part.position = 9;
    part.role = StepRole::Part;
    part.parent_step_id = Some(planner.id);
    let mut stage = review.clone();
    stage.id = StepId::new();
    stage.position = -1;
    stage.role = StepRole::Stage;
    let steps = [planner.clone(), part.clone(), stage.clone(), review.clone()];
    let at = |step: &RunStep| node_of(&snapshot, &steps, step).map(|phase| phase.position);
    assert_eq!(at(&review), Some(3));
    assert_eq!(at(&planner), Some(2));
    assert_eq!(at(&part), Some(2), "a part is its planner's node");
    assert_eq!(at(&stage), None);
    assert_eq!(
        node_of(&snapshot, std::slice::from_ref(&part), &part),
        None,
        "a part whose parent the rows lack"
    );
    part.parent_step_id = None;
    assert_eq!(at(&part), None, "a parentless part");
}

/// MOD-139 M2 D1: the operator verbs refuse a part and a stage row, each in its sentence.
#[test]
fn operator_row_refuses_parts_and_stages() {
    use htui_core::model::StepRole;
    let (mut step, _) = review();
    assert!(operator_row(&step).is_ok());
    step.role = StepRole::Planner;
    assert!(operator_row(&step).is_ok());
    step.role = StepRole::Part;
    let part = operator_row(&step).expect_err("a part is refused");
    assert!(
        matches!(
            part,
            EngineError::RoleRow {
                step: id,
                role: StepRole::Part
            } if id == step.id
        ),
        "{part:?}"
    );
    assert_eq!(
        part.to_string(),
        format!(
            "step {} is a part; a part is driven by its divided node",
            step.id
        )
    );
    step.role = StepRole::Stage;
    assert_eq!(
        operator_row(&step)
            .expect_err("a stage is refused")
            .to_string(),
        format!(
            "step {} is a `stage` row; htui drives it, not an operator verb",
            step.id
        )
    );
}

/// MOD-139 M3 Confirm 3 and ruling R-1: only an `awaiting_approval` integrate row parked on
/// its own `integrate_incomplete` refuses a landing answer; every integrate row refuses a
/// promotion, the park in its own words; no other row is touched.
#[test]
fn unmerged_park_refuses_only_a_parked_integrate() {
    use htui_core::model::StepRole;
    let (mut step, _) = review();
    step.status = StepStatus::AwaitingApproval;
    assert!(unmerged_park(&step, true).is_ok(), "not an integrate row");
    assert!(
        integrate_promotion(&step, true).is_ok(),
        "not an integrate row"
    );
    step.role = StepRole::Integrate;
    assert!(unmerged_park(&step, false).is_ok(), "an `ok` settle's park");
    let parked = unmerged_park(&step, true).expect_err("the park is refused");
    assert!(
        matches!(parked, EngineError::IntegrateIncomplete { step: id } if id == step.id),
        "{parked:?}"
    );
    assert_eq!(
        parked.to_string(),
        format!(
            "step {} is parked on integrate_incomplete: approving, skipping or promoting it \
                 would land it without a part; retry or reject it instead",
            step.id
        )
    );
    assert!(
        matches!(
            integrate_promotion(&step, true),
            Err(EngineError::IntegrateIncomplete { .. })
        ),
        "the park's own sentence first"
    );
    let promoted = integrate_promotion(&step, false).expect_err("no integrate is promoted");
    assert!(
        matches!(promoted, EngineError::PromoteIntegrate { step: id } if id == step.id),
        "{promoted:?}"
    );
    assert_eq!(
        promoted.to_string(),
        format!(
            "step {} is an integrate step: promoting it would land it without its \
                 post-check; answer or retry it instead",
            step.id
        )
    );
    step.status = StepStatus::Running;
    assert!(unmerged_park(&step, true).is_ok(), "not parked");
    assert!(
        matches!(
            integrate_promotion(&step, false),
            Err(EngineError::PromoteIntegrate { .. })
        ),
        "a running integrate is not promoted either"
    );
}

/// MOD-138 D1, D4 (A2): `snapshot_of` reads v1 and v2, lifts v1 to its default edges while
/// keeping `v == 1`, hands a v2 snapshot back as stored, and refuses any other `v`.
#[test]
fn snapshot_of_reads_v1_and_v2_and_refuses_v3() {
    use htui_core::model::default_snapshot_edges;

    let run = demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1");
    let mut stored: GraphSnapshot =
        serde_json::from_value(run.graph_snapshot.clone().expect("RUN_1 carries one"))
            .expect("the fixture snapshot decodes");
    stored.edges.clear();
    let with_v = |v: u32| Run {
        graph_snapshot: Some(
            serde_json::to_value(GraphSnapshot {
                v,
                ..stored.clone()
            })
            .expect("encodes"),
        ),
        ..run.clone()
    };

    let v1 = super::snapshot_of(&with_v(1)).expect("a v1 snapshot reads");
    assert_eq!(v1.v, 1, "the lift keeps `v`, so resume can tell v1 from v2");
    assert_eq!(v1.edges, default_snapshot_edges(&v1.phases));
    assert_eq!(v1.edges.len(), 4, "three `next` edges and the review loop");

    let v2 = super::snapshot_of(&with_v(2)).expect("a v2 snapshot reads");
    assert_eq!(
        v2,
        GraphSnapshot {
            v: 2,
            ..stored.clone()
        },
        "a v2 snapshot is handed back as stored, its (empty) edges untouched"
    );

    for v in [0, 3] {
        let refused = super::snapshot_of(&with_v(v)).expect_err("an unknown `v` is refused");
        assert!(
            matches!(refused, EngineError::SnapshotVersion { run: id, v: got } if id == ids::RUN_1 && got == v),
            "{refused:?}"
        );
    }
}

/// MOD-127 M2 D6: `snapshot_of` hands the frozen toolbox and each row's picks back as stored,
/// and a run made before M2, with neither key, reads as a run that froze nothing.
#[test]
fn snapshot_of_reads_the_frozen_toolbox_and_a_pre_m2_run_has_none() {
    use htui_core::model::{
        BindingLevel, McpPick, McpServerId, McpTransport, SnapshotMcpServer, SnapshotToolbox,
    };

    let run = demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1");
    let mut stored: GraphSnapshot =
        serde_json::from_value(run.graph_snapshot.clone().expect("RUN_1 carries one"))
            .expect("the fixture snapshot decodes");
    assert_eq!(stored.toolbox, None, "the fixture run predates M2");
    let before = super::snapshot_of(&run).expect("a pre-M2 snapshot reads");
    assert_eq!(before.toolbox, None, "it freezes nothing");
    assert!(before.phases.iter().all(|phase| phase.mcp.is_empty()));

    // A v2 snapshot is handed back as stored; a v1 one is lifted.
    stored.v = GraphSnapshot::V;
    stored.toolbox = Some(SnapshotToolbox {
        servers: vec![SnapshotMcpServer {
            id: McpServerId::new(),
            name: "docs".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
        }],
        commands: Vec::new(),
        env_presets: Vec::new(),
    });
    stored.phases[0].mcp = vec![McpPick {
        server: 0,
        level: BindingLevel::Project,
        active: true,
    }];
    let frozen = Run {
        graph_snapshot: Some(serde_json::to_value(&stored).expect("encodes")),
        ..run
    };
    assert_eq!(
        super::snapshot_of(&frozen).expect("a frozen snapshot reads"),
        stored,
        "the toolbox and the picks come back as stored"
    );
}

/// ANA-2 §12 criterion 5 (`docs/ANA-2.md:2096`) is a rule about rows, so it is testable without
/// a store: the guard refuses, names the kind, and could not have written anything if it tried.
#[test]
fn approve_needs_the_output_document_and_the_gate() {
    let (mut step, phase) = review();
    step.status = StepStatus::AwaitingApproval;

    assert!(answer_gate_enabled(&step, &phase, true, &GateAnswer::Approved).is_ok());

    let refused = answer_gate_enabled(&step, &phase, false, &GateAnswer::Approved)
        .expect_err("approve with no artefact is refused");
    assert!(
        matches!(&refused, EngineError::MissingOutputForApproval { step: id, kind }
            if *id == step.id && *kind == phase.output_kind),
        "{refused}"
    );
    assert!(refused.to_string().contains(&phase.output_kind));

    // A rejection is a verdict on the absence as much as on the content, and `Skipped` is
    // §4.8's path where the human supplies the artefact.
    for answer in [
        GateAnswer::Rejected {
            note: "no tests".to_owned(),
        },
        GateAnswer::Skipped,
    ] {
        assert!(
            answer_gate_enabled(&step, &phase, false, &answer).is_ok(),
            "{answer:?} needs no document"
        );
    }
}

/// Every status but `awaiting_approval` is refused, including `done` — answering a gate twice
/// is the double-click the Runs tab has to grey out.
#[test]
fn only_a_parked_step_can_be_answered() {
    let (mut step, phase) = review();
    for status in [
        StepStatus::Pending,
        StepStatus::Running,
        StepStatus::Done,
        StepStatus::Failed,
        StepStatus::Cancelled,
        StepStatus::Superseded,
    ] {
        step.status = status;
        let refused = answer_gate_enabled(&step, &phase, true, &GateAnswer::Approved)
            .expect_err("only `awaiting_approval` is answerable");
        assert!(
            matches!(refused, EngineError::NotGated { status: got, .. } if got == status),
            "`{status}` is not a gate"
        );
    }
}

/// Plan D3, read through the guard: `retry_limit = 1` retries attempt 1 and refuses attempt 2.
#[test]
fn retry_is_enabled_by_status_and_by_the_prospective_budget() {
    let (mut step, mut phase) = review();
    phase.retry_limit = 1;

    for status in [StepStatus::AwaitingApproval, StepStatus::Failed] {
        step.status = status;
        step.attempt = 1;
        assert!(
            retry_enabled(std::slice::from_ref(&step), &step, &phase).is_ok(),
            "`{status}` is retryable"
        );
    }

    step.attempt = 2;
    let refused = retry_enabled(std::slice::from_ref(&step), &step, &phase)
        .expect_err("a third attempt is out of budget");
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

    step.attempt = 1;
    step.status = StepStatus::Done;
    assert!(matches!(
        retry_enabled(std::slice::from_ref(&step), &step, &phase)
            .expect_err("a done step is not retryable"),
        EngineError::NotGated { .. }
    ));
}

/// Blueprint A-8: a human's retry of a step the sweep failed as `interrupted` is not an
/// automatic retry, so the budget does not bind it — while an agent's own failure at the same
/// attempt still reads `RetryExhausted`.
#[test]
fn an_interrupted_step_is_retryable_past_its_budget() {
    let (mut step, mut phase) = review();
    phase.retry_limit = 0;
    step.status = StepStatus::Failed;
    step.attempt = 1;

    for note in ["interrupted", "interrupted, tree not reset"] {
        step.gate_note = Some(note.to_owned());
        assert!(
            retry_enabled(std::slice::from_ref(&step), &step, &phase).is_ok(),
            "`{note}` is a crash, not the agent's failed settle"
        );
    }

    step.gate_note = None;
    assert!(matches!(
        retry_enabled(std::slice::from_ref(&step), &step, &phase)
            .expect_err("an agent's failure spends the budget"),
        EngineError::RetryExhausted {
            attempt: 1,
            retry_limit: 0,
            ..
        }
    ));

    // The exemption is `failed`'s only: a parked step carrying the same note is budgeted.
    step.status = StepStatus::AwaitingApproval;
    step.gate_note = Some("interrupted".to_owned());
    assert!(matches!(
        retry_enabled(std::slice::from_ref(&step), &step, &phase)
            .expect_err("a parked step is budgeted"),
        EngineError::RetryExhausted { .. }
    ));
}

/// Plan D134 (review M4): only the position's latest attempt is retryable, so blueprint
/// A-8's exemption cannot reach an interrupted attempt a later one already replaced. The
/// latest interrupted attempt keeps it.
#[test]
fn only_the_latest_attempt_is_retryable() {
    let (mut step, mut phase) = review();
    phase.retry_limit = 0;
    step.status = StepStatus::Failed;
    step.attempt = 1;
    step.gate_note = Some("interrupted".to_owned());
    let mut later = step.clone();
    later.id = StepId::new();
    later.attempt = 2;
    let steps = [step.clone(), later.clone()];

    let refused = retry_enabled(&steps, &step, &phase).expect_err("attempt 2 replaced attempt 1");
    assert!(
        matches!(
            refused,
            EngineError::StaleSlot {
                step: id,
                attempt: 1,
                latest: 2,
            } if id == step.id
        ),
        "{refused}"
    );
    assert!(
        retry_enabled(&steps, &later, &phase).is_ok(),
        "the latest interrupted attempt is still exempt from the budget"
    );
}

/// `RUN_3` parked on its `research` group: both candidates settled `done`, nothing selected,
/// the run `awaiting_approval` — the state D50's park leaves behind — and its snapshot phase
/// widened to the two candidates it holds.
fn parked_group() -> (Run, Vec<RunStep>, SnapshotPhase) {
    let data = demo_data();
    let mut run = data
        .runs
        .iter()
        .find(|row| row.id == ids::RUN_3)
        .expect("the fixture holds RUN_3")
        .clone();
    run.status = RunStatus::AwaitingApproval;
    let mut steps: Vec<RunStep> = data
        .steps
        .into_iter()
        .filter(|step| step.run_id == ids::RUN_3)
        .collect();
    for step in &mut steps {
        step.status = StepStatus::Done;
        step.selected = None;
    }
    let (_, mut phase) = review();
    phase.position = 0;
    phase.fan_out = 2;
    phase.retry_limit = 1;
    (run, steps, phase)
}

/// Plan D65's guard, one refusal per clause, each naming what it found.
#[test]
fn select_is_enabled_only_on_a_parked_unselected_group_and_a_settled_candidate() {
    let (mut run, mut steps, _) = parked_group();
    let slot: Vec<&RunStep> = steps.iter().collect();
    assert!(select_enabled(&run, &slot, ids::STEP_R3_RESEARCH_B, 0, 1).is_ok());

    run.status = RunStatus::Running;
    assert!(
        matches!(
            select_enabled(&run, &slot, ids::STEP_R3_RESEARCH_B, 0, 1),
            Err(EngineError::RunStatus {
                expected: "awaiting_approval",
                ..
            })
        ),
        "a run that is not parked has nothing to select"
    );
    run.status = RunStatus::AwaitingApproval;

    let refused = select_enabled(&run, &slot[..1], ids::STEP_R3_RESEARCH_A, 0, 1)
        .expect_err("one candidate is not a fan-out");
    assert!(
        matches!(
            refused,
            EngineError::NotAFanout {
                position: 0,
                attempt: 1,
                ..
            }
        ),
        "{refused}"
    );

    let stranger = StepId::new();
    let refused = select_enabled(&run, &slot, stranger, 0, 1)
        .expect_err("a step outside the slot is not a candidate");
    assert!(
        matches!(refused, EngineError::NotACandidate { step, .. } if step == stranger),
        "{refused}"
    );

    steps[1].status = StepStatus::Failed;
    let slot: Vec<&RunStep> = steps.iter().collect();
    let refused = select_enabled(&run, &slot, ids::STEP_R3_RESEARCH_B, 0, 1)
        .expect_err("a failed candidate cannot win");
    assert!(
        matches!(
            refused,
            EngineError::NotGated {
                status: StepStatus::Failed,
                expected: "done | awaiting_approval",
                ..
            }
        ),
        "{refused}"
    );

    steps[0].selected = Some(true);
    let slot: Vec<&RunStep> = steps.iter().collect();
    let refused = select_enabled(&run, &slot, ids::STEP_R3_RESEARCH_B, 0, 1)
        .expect_err("a slot is selected once");
    assert!(
        matches!(
            refused,
            EngineError::AlreadySelected { selected, .. } if selected == ids::STEP_R3_RESEARCH_A
        ),
        "{refused}"
    );
    assert_eq!(
        refused.to_string(),
        format!(
            "run {} position 0 attempt 1 already selected step {}",
            ids::RUN_3,
            ids::STEP_R3_RESEARCH_A
        )
    );
}

/// Blueprint F-D: a parked group retries as a whole, on the run's status and the slot's
/// budget — never on a candidate's own status, which is `done`.
#[test]
fn a_group_retry_needs_a_parked_run_an_unselected_slot_and_budget() {
    let (run, mut steps, mut phase) = parked_group();
    let slot: Vec<&RunStep> = steps.iter().collect();
    assert!(retry_group_enabled(&run, &slot, &phase).is_ok());

    phase.retry_limit = 0;
    let refused = retry_group_enabled(&run, &slot, &phase).expect_err("attempt 2 is out of budget");
    assert!(
        matches!(
            refused,
            EngineError::RetryExhausted {
                attempt: 1,
                retry_limit: 0,
                ..
            }
        ),
        "{refused}"
    );
    phase.retry_limit = 1;

    steps[1].selected = Some(true);
    let slot: Vec<&RunStep> = steps.iter().collect();
    assert!(
        matches!(
            retry_group_enabled(&run, &slot, &phase),
            Err(EngineError::AlreadySelected { selected, .. }) if selected == ids::STEP_R3_RESEARCH_B
        ),
        "a selected slot has a winner and is not retried as a group"
    );
}

/// Plan D45 against §4.3's own table: the statuses `cancelled` is reachable from are the
/// ones the guard admits, less `stopped`, and no other.
#[test]
fn cancel_is_enabled_exactly_where_the_run_table_allows_it() {
    let mut run = demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1");

    // MOD-125 M3 D6: `stopped` too, the way out of every stopped run; MOD-143 S12: and
    // `waiting`, the way out of a run parked at a subgraph node.
    for status in [
        RunStatus::Queued,
        RunStatus::Running,
        RunStatus::AwaitingApproval,
        RunStatus::Stopped,
        RunStatus::Waiting,
    ] {
        run.status = status;
        assert!(
            status.can_move_to(RunStatus::Cancelled),
            "`{status}` reaches `cancelled` in §4.3's table"
        );
        assert!(
            super::cancel_enabled(&run).is_ok(),
            "`{status}` is cancellable"
        );
    }

    for status in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        run.status = status;
        let refused = super::cancel_enabled(&run).expect_err("a finished run is not cancellable");
        assert!(
            matches!(
                &refused,
                EngineError::RunStatus {
                    status: got,
                    expected: "queued | running | awaiting_approval | stopped | waiting",
                    ..
                } if *got == status
            ),
            "{refused}"
        );
    }
}

/// The named refusals are what a human reads, so their bytes are part of the contract.
#[test]
fn the_named_refusals_say_what_went_wrong() {
    assert_eq!(
        EngineError::Components {
            run: ids::RUN_2,
            reason: crate::components::components_failed("db did not come up: unhealthy"),
        }
        .to_string(),
        "the run's components could not start: db did not come up: unhealthy"
    );
    assert_eq!(
        EngineError::ItemBlocked {
            item: ids::HTUI_FEAT_3,
        }
        .to_string(),
        format!(
            "item {} is blocked; `Unblock` (`u`) clears it (ANA-2 §4.3)",
            ids::HTUI_FEAT_3
        )
    );
    assert_eq!(
        EngineError::ClaimRefused {
            run: ids::RUN_2,
            claim: Claim::SlotFull {
                running: 2,
                limit: 2,
            },
        }
        .to_string(),
        "claim refused: box full (2 of 2 running)"
    );
    assert_eq!(
        EngineError::ClaimRefused {
            run: ids::RUN_2,
            claim: Claim::Overlaps {
                with: ids::RUN_1,
                rule: OverlapRule::Paths,
            },
        }
        .to_string(),
        format!("claim refused: overlaps run {} (paths)", ids::RUN_1)
    );
    assert_eq!(
        EngineError::ClaimRefused {
            run: ids::RUN_2,
            claim: Claim::WorkspaceStopped {
                workspace: ids::WORKSPACE_PLATFORM,
            },
        }
        .to_string(),
        format!(
            "claim refused: workspace {} is stopped",
            ids::WORKSPACE_PLATFORM
        ),
        "MOD-125 D5"
    );
    assert_eq!(
        EngineError::TargetRefused {
            item: ids::HTUI_FEAT_3,
            refusal: htui_core::model::TargetRefusal::NotRunnable {
                name: "dev docker".to_owned(),
                kind: htui_core::model::TargetKind::Docker,
                owner: "MOD-44",
            },
            level: htui_core::model::TargetSource::Project,
        }
        .to_string(),
        format!(
            "item {}: target dev docker is docker, which this build cannot run yet; \
                 MOD-44 brings it; chosen by its project",
            ids::HTUI_FEAT_3
        ),
        "MOD-130 M2 P10, R1 F1: the enqueue refusal names the item, the target and the level"
    );
    assert_eq!(
        EngineError::MissingTags {
            item: ids::HTUI_FEAT_3,
            run: None,
            missing: vec!["docker".into(), "vulkan".into()],
        }
        .to_string(),
        format!("item {}: missing tags: docker, vulkan", ids::HTUI_FEAT_3),
        "MOD-7 milestone 3 D84: the enqueue refusal"
    );
    assert_eq!(
        EngineError::MissingTags {
            item: ids::HTUI_FEAT_3,
            run: Some(ids::RUN_2),
            missing: vec!["docker".into(), "vulkan".into()],
        }
        .to_string(),
        format!("item {}: missing tags: docker, vulkan", ids::HTUI_FEAT_3),
        "the claim-time refusal reads the same: the run is not in the sentence"
    );
    assert_eq!(
        EngineError::LeaseLost { run: ids::RUN_2 }.to_string(),
        format!(
            "run {}: its lease was taken by another orchestrator; this walk was abandoned \
                 (ANA-2 §4.9)",
            ids::RUN_2
        )
    );
    assert_eq!(
        EngineError::LeaseHeld { run: ids::RUN_2 }.to_string(),
        format!(
            "run {}: another orchestrator holds a live lease (ANA-2 §4.9)",
            ids::RUN_2
        )
    );
    assert_eq!(
        super::stale_step(
            ids::RUN_2,
            ids::STEP_R3_RESEARCH_A,
            StepStatus::Running,
            StepStatus::Done
        )
        .to_string(),
        format!(
            "run {}: step {} was not `running` when this walk moved it to `done`; another \
                 writer moved it first, so the walk stopped (ANA-2 §4.9)",
            ids::RUN_2,
            ids::STEP_R3_RESEARCH_A
        )
    );
    assert_eq!(
        super::stale_run(ids::RUN_2, RunStatus::Running, RunStatus::AwaitingApproval).to_string(),
        format!(
            "run {}: the run was not `running` when this walk moved it to \
                 `awaiting_approval`; another writer moved it first, so the walk stopped \
                 (ANA-2 §4.9)",
            ids::RUN_2
        )
    );
    assert_eq!(
        EngineError::SnapshotVersion {
            run: ids::RUN_2,
            v: 9,
        }
        .to_string(),
        format!(
            "run {} snapshot v9 is not readable by this engine",
            ids::RUN_2
        )
    );
    assert_eq!(
        EngineError::Snapshot {
            run: ids::RUN_2,
            reason: "no phase at position 9".to_owned(),
        }
        .to_string(),
        format!("run {} snapshot: no phase at position 9", ids::RUN_2),
        "ANA-2 invariant 7 wants a row a human can read, not a store refusal"
    );
    assert_eq!(
        EngineError::Stalled {
            run: ids::RUN_2,
            passes: 512,
        }
        .to_string(),
        format!(
            "run {}: the walk made 512 passes without resting; a row moved under it",
            ids::RUN_2
        )
    );
}

/// Milestone 6's refusals, byte for byte: each is a sentence the Runs tab greys a key with.
#[test]
fn the_milestone_6_refusals_say_what_went_wrong() {
    let (item, step, run) = (ids::HTUI_FEAT_3, ids::STEP_R2_PRD, ids::RUN_2);
    let cases = [
        (
            EngineError::NotBlocked {
                item,
                state: ItemState::Open,
                why: nothing_is_blocked(),
            },
            format!("item {item} is `open`; nothing is blocked"),
        ),
        (
            EngineError::NotBlocked {
                item,
                state: ItemState::Blocked,
                why: run_is_walking(run, RunStatus::Running),
            },
            format!("item {item} is `blocked`; run {run} is `running`"),
        ),
        (
            EngineError::NotBlocked {
                item,
                state: ItemState::NeedsYou,
                why: run_waits_at_a_gate(run),
            },
            format!("item {item} is `needs you`; run {run} is parked at a gate; answer it"),
        ),
        (
            EngineError::NotPromoted { step },
            format!(
                "step {step} was not promoted to chat; accept artifact needs a promoted step \
                     (ANA-2 §4.8)"
            ),
        ),
        (
            EngineError::PromoteCandidate { step },
            format!("step {step} is a fan-out candidate; select a winner instead of promoting one"),
        ),
        (
            EngineError::ChatLive { step: None },
            "end the open chat first (Chat tab, Esc Esc)".to_owned(),
        ),
        (
            EngineError::ChatLive { step: Some(step) },
            format!("step {step} is being chatted with; end that chat first (Chat tab, Esc Esc)"),
        ),
        (
            EngineError::AcceptVerifyFailed {
                step,
                exit_code: Some(101),
            },
            format!(
                "step {step}: the verify command failed (exit 101); fix it in the chat, then \
                     accept again"
            ),
        ),
        (
            EngineError::AcceptVerifyFailed {
                step,
                exit_code: None,
            },
            format!(
                "step {step}: the verify command failed (exit none); fix it in the chat, then \
                     accept again"
            ),
        ),
        (
            EngineError::NotClosable {
                item,
                state: ItemState::Closed,
            },
            format!(
                "item {item} is `closed`; close-out needs an `open` or `blocked` item \
                     (ANA-11 §4.2)"
            ),
        ),
        (
            EngineError::NotTerminal {
                run,
                status: RunStatus::Running,
            },
            format!("run {run} is `running`; a cleanup retry is for a finished run (R-25)"),
        ),
    ];
    for (refusal, bytes) in cases {
        assert_eq!(refusal.to_string(), bytes);
    }
}

/// `RUN_1` parked: the run row every milestone-6 guard reads.
fn parked_run() -> Run {
    let mut run = demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == ids::RUN_1)
        .expect("the fixture holds RUN_1");
    run.status = RunStatus::AwaitingApproval;
    run
}

/// `FEAT-3` at `status`.
fn item_at(status: Status) -> Item {
    let mut item = demo_data()
        .items
        .into_iter()
        .find(|row| row.id == ids::HTUI_FEAT_3)
        .expect("the fixture holds FEAT-3");
    item.status = status;
    item
}

/// Blueprint D184: `retry_admitted` is `retry_step`'s whole order — the run, the item, the
/// group route before `retry_enabled`, and `retry_enabled` last.
#[test]
fn retry_admitted_is_retry_step_s_order() {
    let (mut step, mut phase) = review();
    let mut run = parked_run();
    step.status = StepStatus::AwaitingApproval;
    step.attempt = 1;
    phase.retry_limit = 1;
    let steps = vec![step.clone()];
    assert!(retry_admitted(&run, Status::Open, &steps, &step, &phase).is_ok());

    let refused = retry_admitted(&run, Status::Blocked, &steps, &step, &phase)
        .expect_err("a blocked item is not walked on");
    assert!(
        matches!(refused, EngineError::ItemBlocked { item } if Some(item) == run.item_id),
        "{refused}"
    );

    run.status = RunStatus::Failed;
    let refused = retry_admitted(&run, Status::Blocked, &steps, &step, &phase)
        .expect_err("a finished run has nothing to retry onto");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                status: RunStatus::Failed,
                expected: "running | awaiting_approval",
                ..
            }
        ),
        "the run is read before the item: {refused}"
    );
    run.status = RunStatus::AwaitingApproval;

    // A `done` member of a fanned-out slot is admitted: the group route comes before
    // `retry_enabled`, which refuses `done` (plan D65, blueprint F-D).
    phase.fan_out = 2;
    step.status = StepStatus::Done;
    let group = vec![step.clone()];
    assert!(retry_admitted(&run, Status::Open, &group, &step, &phase).is_ok());
    let mut later = step.clone();
    later.id = StepId::new();
    later.attempt = 2;
    let group = vec![step.clone(), later.clone()];
    let refused = retry_admitted(&run, Status::Open, &group, &step, &phase)
        .expect_err("attempt 2 replaced attempt 1");
    assert!(
        matches!(
            refused,
            EngineError::StaleSlot {
                attempt: 1,
                latest: 2,
                ..
            }
        ),
        "{refused}"
    );
    let refused = retry_admitted(&run, Status::Open, &group, &later, &phase)
        .expect_err("a third attempt is out of budget");
    assert!(
        matches!(refused, EngineError::RetryExhausted { attempt: 2, .. }),
        "{refused}"
    );

    phase.fan_out = 1;
    let refused = retry_admitted(&run, Status::Open, &steps, &step, &phase)
        .expect_err("a single `done` step is not retryable");
    assert!(matches!(refused, EngineError::NotGated { .. }), "{refused}");
}

/// MOD-4 plan D163 (`docs/ANA-2.md:1563`): a live step of a live run, an item that is not
/// blocked, no fan-out candidate, no open chat — each refusal naming its clause.
#[test]
fn promote_is_enabled_on_a_live_step_of_a_live_run() {
    let (mut step, phase) = review();
    let mut run = parked_run();
    let steps = [step.clone()];
    for status in [
        StepStatus::Running,
        StepStatus::AwaitingApproval,
        StepStatus::Failed,
    ] {
        step.status = status;
        assert!(
            promote_enabled(&run, Status::Open, &steps, &step, &phase, false).is_ok(),
            "`{status}` is promotable"
        );
    }
    for status in [
        StepStatus::Pending,
        StepStatus::Done,
        StepStatus::Superseded,
        StepStatus::Cancelled,
    ] {
        step.status = status;
        let refused = promote_enabled(&run, Status::Open, &steps, &step, &phase, false)
            .expect_err("only a live step is promotable");
        assert!(
            matches!(
                refused,
                EngineError::NotGated {
                    expected: "running | awaiting_approval | failed",
                    ..
                }
            ),
            "`{status}`: {refused}"
        );
    }

    for status in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        run.status = status;
        let refused = promote_enabled(&run, Status::Open, &steps, &step, &phase, false)
            .expect_err("a finished run has nothing to chat in");
        assert!(
            matches!(refused, EngineError::RunStatus { status: got, .. } if got == status),
            "the run is read first: {refused}"
        );
    }
    run.status = RunStatus::AwaitingApproval;
    step.status = StepStatus::Failed;

    // Plan D134: a `failed` attempt a retry replaced stays `failed`, and is not promotable.
    let mut later = step.clone();
    later.id = StepId::new();
    later.attempt = step.attempt + 1;
    let replaced = [step.clone(), later];
    let refused = promote_enabled(&run, Status::Blocked, &replaced, &step, &phase, false)
        .expect_err("a later attempt replaced it");
    assert!(
        matches!(refused, EngineError::StaleSlot { step: id, latest, .. } if id == step.id && latest == step.attempt + 1),
        "the slot is read before the item: {refused}"
    );

    let refused = promote_enabled(&run, Status::Blocked, &steps, &step, &phase, false)
        .expect_err("an escalated item follows its run first");
    assert!(
        matches!(refused, EngineError::ItemBlocked { .. }),
        "{refused}"
    );

    let mut fanned = phase.clone();
    fanned.fan_out = 3;
    let refused = promote_enabled(&run, Status::Open, &steps, &step, &fanned, false)
        .expect_err("a candidate is selected, not promoted");
    assert!(
        matches!(refused, EngineError::PromoteCandidate { step: id } if id == step.id),
        "{refused}"
    );

    let refused = promote_enabled(&run, Status::Open, &steps, &step, &phase, true)
        .expect_err("the Chat tab hosts one session");
    assert!(
        matches!(refused, EngineError::ChatLive { step: None }),
        "{refused}"
    );
}

/// MOD-44 R1 O-H2: a driven run's step is never promoted (its trees and tools are in the
/// run's container), and says so in plain words; a local run's step still is.
#[test]
fn promote_is_refused_on_a_driven_run() {
    use htui_core::model::{BoxId, TargetId};
    let (mut step, phase) = review();
    let mut local = parked_run();
    local.target_id = Some(TargetId::new());
    local.executing_box_id = Some(local.target_box_id);
    let mut driven = local.clone();
    driven.executing_box_id = Some(BoxId::new());
    assert!(driven.is_driven() && !local.is_driven());
    for status in [
        StepStatus::Running,
        StepStatus::AwaitingApproval,
        StepStatus::Failed,
    ] {
        step.status = status;
        let steps = [step.clone()];
        assert!(
            promote_enabled(&local, Status::Open, &steps, &step, &phase, false).is_ok(),
            "`{status}` on a local run is promotable"
        );
        let refused = promote_enabled(&driven, Status::Open, &steps, &step, &phase, false)
            .expect_err("a driven run's step is not promoted");
        assert!(
            matches!(refused, EngineError::PromoteDriven { step: id } if id == step.id),
            "`{status}`: {refused}"
        );
        assert_eq!(
            refused.to_string(),
            format!(
                "step {} ran in its run's container on the target, not on this box; a chat \
                     with it is not supported yet",
                step.id
            )
        );
    }
}

/// MOD-139 M3 ruling R-1 (T3 repair 2): the guard the worker's views share refuses every
/// integrate row, live or parked, so a promote the engine refuses is never enabled (the
/// worker preempts a live walk before it dispatches a promotion).
#[test]
fn promote_is_never_enabled_on_an_integrate_row() {
    use htui_core::model::StepRole;
    let (mut step, phase) = review();
    let run = parked_run();
    step.role = StepRole::Integrate;
    for status in [
        StepStatus::Running,
        StepStatus::AwaitingApproval,
        StepStatus::Failed,
    ] {
        step.status = status;
        let steps = [step.clone()];
        let refused = promote_enabled(&run, Status::Open, &steps, &step, &phase, false)
            .expect_err("no integrate row is promoted");
        assert!(
            matches!(refused, EngineError::PromoteIntegrate { step: id } if id == step.id),
            "`{status}`: {refused}"
        );
    }
}

/// MOD-4 plan D166: accept needs a parked, promoted step with its document and no live chat.
#[test]
fn accept_needs_the_promotion_the_document_and_no_live_chat() {
    let (mut step, phase) = review();
    step.status = StepStatus::AwaitingApproval;
    step.promoted_at = chrono::DateTime::from_timestamp(1_788_393_600, 0);
    let steps = [step.clone()];
    assert!(accept_enabled(&steps, &step, &phase, true, false).is_ok());

    let refused = accept_enabled(&steps, &step, &phase, false, false).expect_err("no document");
    assert!(
        matches!(&refused, EngineError::MissingOutputForApproval { kind, .. } if *kind == phase.output_kind),
        "{refused}"
    );
    let refused = accept_enabled(&steps, &step, &phase, true, true).expect_err("a live chat");
    assert!(
        matches!(refused, EngineError::ChatLive { step: Some(id) } if id == step.id),
        "{refused}"
    );

    // Plan D134, the second line of defence: a replaced attempt is never accepted.
    let mut later = step.clone();
    later.id = StepId::new();
    later.attempt = step.attempt + 1;
    let replaced = [step.clone(), later];
    let refused =
        accept_enabled(&replaced, &step, &phase, true, false).expect_err("a later attempt");
    assert!(
        matches!(refused, EngineError::StaleSlot { step: id, .. } if id == step.id),
        "{refused}"
    );

    step.promoted_at = None;
    let refused = accept_enabled(&steps, &step, &phase, true, false).expect_err("never promoted");
    assert!(
        matches!(refused, EngineError::NotPromoted { step: id } if id == step.id),
        "{refused}"
    );

    step.status = StepStatus::Done;
    let refused = accept_enabled(&steps, &step, &phase, true, false).expect_err("not parked");
    assert!(
        matches!(
            refused,
            EngineError::NotGated {
                expected: "awaiting_approval",
                ..
            }
        ),
        "{refused}"
    );
}

/// MOD-4 plan D161's first three cases in order, and the sentence naming what holds the item
/// otherwise, by the item's derived state (MOD-144).
#[test]
fn unblock_names_its_first_three_cases_and_what_holds_the_item() {
    let parked = parked_run();
    let mut finished = parked.clone();
    finished.status = RunStatus::Failed;
    let mut running = parked.clone();
    running.status = RunStatus::Running;
    let mut stopped = parked.clone();
    stopped.status = RunStatus::Stopped;
    // `status::resumable` over a real gate, and over a crashed command's cursor.
    let gate = false;
    let crashed = true;

    let blocked = item_at(Status::Blocked);
    assert!(matches!(
        unblock_enabled(&blocked, &[], None),
        Ok(UnblockCase::Reopen)
    ));
    assert!(
        matches!(
            unblock_enabled(&blocked, &[(finished.clone(), gate)], None),
            Ok(UnblockCase::Reopen)
        ),
        "a finished run is not active"
    );
    assert!(matches!(
        unblock_enabled(&blocked, &[(finished, gate), (parked.clone(), gate)], None),
        Ok(UnblockCase::FollowRun(run)) if run == parked.id
    ));
    let refused = unblock_enabled(&blocked, &[(running.clone(), crashed)], None)
        .expect_err("a walking run holds the item");
    assert_eq!(
        refused.to_string(),
        format!(
            "item {} is `blocked`; run {} is `running`",
            blocked.id, running.id
        )
    );

    // MOD-144: an `open` item over a parked run reads `needs you`.
    let waiting = item_at(Status::Open);
    assert!(matches!(
        unblock_enabled(&waiting, &[(parked.clone(), crashed)], None),
        Ok(UnblockCase::Resume(run)) if run == parked.id
    ));
    let refused = unblock_enabled(&waiting, &[(parked.clone(), gate)], None)
        .expect_err("a real gate is answered, not unblocked");
    assert_eq!(
        refused.to_string(),
        format!(
            "item {} is `needs you`; run {} is parked at a gate; answer it",
            waiting.id, parked.id
        )
    );

    // An `open` item over a walking run, `stopped` included (it resumes through MOD-125's
    // resume, not through `Unblock`).
    for (walking, state) in [
        (&running, ItemState::Running),
        (&stopped, ItemState::Stopped),
    ] {
        let refused = unblock_enabled(&waiting, &[(walking.clone(), crashed)], None)
            .expect_err("a walking run holds the item");
        assert!(
            matches!(&refused, EngineError::NotBlocked { state: got, why, .. }
                if *got == state && *why == run_is_walking(walking.id, walking.status)),
            "{refused}"
        );
    }

    for (status, state) in [
        (Status::Open, ItemState::Open),
        (Status::Closed, ItemState::Closed),
    ] {
        let refused =
            unblock_enabled(&item_at(status), &[], None).expect_err("nothing holds the item");
        assert!(
            matches!(&refused, EngineError::NotBlocked { state: got, why, .. } if *got == state && *why == nothing_is_blocked()),
            "{refused}"
        );
    }

    // A finished run is not live, but it names the state: `open` over `done` reads `done`.
    let mut done = parked.clone();
    done.status = RunStatus::Done;
    let refused = unblock_enabled(&waiting, &[(done, gate)], None).expect_err("nothing is blocked");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::Done, why, .. } if *why == nothing_is_blocked()),
        "{refused}"
    );
}

/// MOD-133 M2 E6: the fourth case. An `open` item with no live run whose latest graph run is
/// `done` and holds a `refused` record retries that run's landing; the first three cases keep
/// precedence over a refusal, and a live run still holds the item.
#[test]
fn unblock_retries_a_refused_landing_after_the_first_three_cases() {
    let parked = parked_run();
    // The done run is the older one, so a live run beside it is the latest graph run.
    let mut done = parked.clone();
    done.id = htui_core::model::RunId::new();
    done.status = RunStatus::Done;
    done.queued_at -= chrono::TimeDelta::seconds(60);
    let running = newer(RunStatus::Running, 1);
    let (gate, crashed) = (false, true);
    let landed = Some(done.id);
    let waiting = item_at(Status::Open);
    let blocked = item_at(Status::Blocked);

    assert!(matches!(
        unblock_enabled(&waiting, &[(done.clone(), gate)], landed),
        Ok(UnblockCase::RetryLanding(run)) if run == done.id
    ));

    // The first three cases come first.
    assert!(matches!(
        unblock_enabled(&blocked, &[(done.clone(), gate)], landed),
        Ok(UnblockCase::Reopen)
    ));
    assert!(matches!(
        unblock_enabled(&blocked, &[(done.clone(), gate), (parked.clone(), gate)], landed),
        Ok(UnblockCase::FollowRun(run)) if run == parked.id
    ));
    assert!(matches!(
        unblock_enabled(&waiting, &[(done.clone(), gate), (parked.clone(), crashed)], landed),
        Ok(UnblockCase::Resume(run)) if run == parked.id
    ));

    // A live run still holds the item, at a gate or walking.
    let refused = unblock_enabled(
        &waiting,
        &[(done.clone(), gate), (parked.clone(), gate)],
        landed,
    )
    .expect_err("a real gate is answered, not unblocked");
    assert!(
        matches!(&refused, EngineError::NotBlocked { why, .. } if *why == run_waits_at_a_gate(parked.id)),
        "{refused}"
    );
    let refused = unblock_enabled(
        &waiting,
        &[(done.clone(), gate), (running.clone(), crashed)],
        landed,
    )
    .expect_err("a walking run holds the item");
    assert!(
        matches!(&refused, EngineError::NotBlocked { why, .. } if *why == run_is_walking(running.id, running.status)),
        "{refused}"
    );

    // A closed item is never retried.
    let refused = unblock_enabled(&item_at(Status::Closed), &[(done, gate)], landed)
        .expect_err("a closed item is not held");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::Closed, why, .. } if *why == nothing_is_blocked()),
        "{refused}"
    );
}

/// MOD-37 R-31: a run parked over the `failed` + `rejected` step a crash left between the
/// rejection and its unpark is resumed by `Unblock`; the same `failed` step with no
/// `gate_outcome` (a spent budget, an interrupt) is a gate's, and named so.
#[test]
fn unblock_resumes_a_run_parked_over_a_crashed_rejection() {
    let parked = parked_run();
    let (mut step, _) = review();
    step.status = StepStatus::Failed;
    step.gate_outcome = Some(GateOutcome::Rejected);
    step.gate_note = Some("not like this".to_owned());
    let at = Cursor::Rest {
        step: step.id,
        status: StepStatus::Failed,
    };
    let waiting = item_at(Status::Open);

    let rejected = [step.clone()];
    assert!(matches!(
        unblock_enabled(&waiting, &[(parked.clone(), resumable(&at, &rejected))], None),
        Ok(UnblockCase::Resume(run)) if run == parked.id
    ));

    step.gate_outcome = None;
    let spent = [step];
    let refused = unblock_enabled(&waiting, &[(parked.clone(), resumable(&at, &spent))], None)
        .expect_err("a step no rejection failed is not a crashed rejection");
    assert!(
        matches!(&refused, EngineError::NotBlocked { why, .. } if *why == run_waits_at_a_gate(parked.id)),
        "{refused}"
    );
}

/// `RUN_1` cloned as a newer run of the same item at `status`: a fresh id and a `queued_at`
/// `seconds` after `RUN_1`'s, so the latest-graph-run order sees it as newer.
fn newer(status: RunStatus, seconds: i64) -> Run {
    let mut run = parked_run();
    run.id = htui_core::model::RunId::new();
    run.queued_at += chrono::TimeDelta::seconds(seconds);
    run.status = status;
    run
}

/// MOD-4 plan D167: close-out is refused while a run of the item is live, then for a `closed`
/// item (MOD-144: `NotClosable` names the derived state).
#[test]
fn close_out_needs_no_live_run_and_a_closable_item() {
    let parked = parked_run();
    let mut finished = parked.clone();
    finished.status = RunStatus::Done;
    let refused = close_out_enabled(&item_at(Status::Open), &[finished.clone(), parked.clone()])
        .expect_err("a live run");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run,
                status: RunStatus::AwaitingApproval,
                expected: "done | failed | cancelled",
            } if run == parked.id
        ),
        "the live run is named before the item: {refused}"
    );
    let refused = close_out_enabled(&item_at(Status::Closed), std::slice::from_ref(&finished))
        .expect_err("a closed item");
    assert!(
        matches!(
            refused,
            EngineError::NotClosable {
                state: ItemState::Closed,
                ..
            }
        ),
        "{refused}"
    );
    // A `stopped` run is live (MOD-125): close-out waits for it like any other.
    let mut stopped = parked;
    stopped.status = RunStatus::Stopped;
    let refused = close_out_enabled(&item_at(Status::Open), std::slice::from_ref(&stopped))
        .expect_err("a stopped run is live");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                status: RunStatus::Stopped,
                ..
            }
        ),
        "{refused}"
    );
}

/// MOD-144 (ANA-35 §7.1, PD18): the picker starts on `default_for` the latest graph run, and
/// every start it offers is one `closes_from` admits.
#[test]
fn close_out_defaults_from_the_latest_graph_run() {
    let done = newer(RunStatus::Done, 0);
    let cancelled = newer(RunStatus::Cancelled, 10);
    let failed_after = newer(RunStatus::Failed, 10);
    let failed = newer(RunStatus::Failed, 0);
    let cases: [(Status, Vec<Run>, Resolution, bool); 6] = [
        (Status::Open, vec![], Resolution::Withdrawn, false),
        (Status::Open, vec![failed], Resolution::Withdrawn, false),
        (Status::Open, vec![done.clone()], Resolution::Done, true),
        (
            Status::Open,
            vec![done.clone(), cancelled],
            Resolution::Done,
            true,
        ),
        (
            Status::Open,
            vec![done.clone(), failed_after],
            Resolution::Withdrawn,
            false,
        ),
        // PD18: a blocked item never closes `done`; it is unblocked first.
        (Status::Blocked, vec![done], Resolution::Withdrawn, true),
    ];
    for (status, runs, resolution, finished) in cases {
        let start = close_out_enabled(&item_at(status), &runs);
        assert_eq!(
            start.ok(),
            Some((resolution, finished)),
            "`{status}` over {:?}: the start and whether the latest graph run finished",
            runs.iter().map(|run| run.status).collect::<Vec<_>>()
        );
        assert!(
            resolution.closes_from(status, finished),
            "`{resolution}` closes `{status}` (finished {finished})"
        );
    }
}

/// MOD-144: a finished run whose snapshot's last phase outputs `verdict` concludes; a finished
/// run with no readable snapshot is `done`.
#[test]
fn close_out_concludes_after_a_verdict_phase() {
    let mut verdict = newer(RunStatus::Done, 0);
    let snapshot = verdict
        .graph_snapshot
        .as_mut()
        .expect("RUN_1 carries a snapshot");
    let phases = snapshot["phases"]
        .as_array_mut()
        .expect("the snapshot has phases");
    let last = phases
        .iter_mut()
        .max_by_key(|phase| phase["position"].as_i64())
        .expect("at least one phase");
    last["output_kind"] = serde_json::Value::from("verdict");
    assert_eq!(
        close_out_enabled(&item_at(Status::Open), std::slice::from_ref(&verdict)).ok(),
        Some((Resolution::Concluded, true))
    );

    verdict.graph_snapshot = None;
    assert_eq!(
        close_out_enabled(&item_at(Status::Open), std::slice::from_ref(&verdict)).ok(),
        Some((Resolution::Done, true))
    );
}

/// MOD-4 plan D177: the manual cleanup retry is for exactly the three terminal statuses.
#[test]
fn cleanup_is_for_a_finished_run() {
    let mut run = parked_run();
    for status in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        run.status = status;
        assert!(cleanup_enabled(&run).is_ok(), "`{status}` is finished");
    }
    for status in [
        RunStatus::Queued,
        RunStatus::Running,
        RunStatus::AwaitingApproval,
        // MOD-125 D2: a stopped run keeps its trees.
        RunStatus::Stopped,
    ] {
        run.status = status;
        assert!(
            matches!(cleanup_enabled(&run), Err(EngineError::NotTerminal { status: got, .. }) if got == status),
            "`{status}` is live"
        );
    }
}

/// Blueprint D184, MOD-144: `start_enabled` is `create_run`'s law, row for row: an `open`
/// item with no live graph run ([`htui_core::store::startable`]).
#[test]
fn start_enabled_is_the_law() {
    let mut item = item_at(Status::Open);
    let live = [
        None,
        Some(RunStatus::Queued),
        Some(RunStatus::Running),
        Some(RunStatus::AwaitingApproval),
        Some(RunStatus::Stopped),
    ];
    for &status in Status::ALL {
        item.status = status;
        for live in live {
            let runs: Vec<Run> = live.map(|at| newer(at, 0)).into_iter().collect();
            let admitted = start_enabled(&item, &runs);
            assert_eq!(
                admitted.is_ok(),
                status == Status::Open && live.is_none(),
                "`{status}` over {live:?}"
            );
            assert_eq!(
                admitted.is_ok(),
                htui_core::store::startable(&item.key, status, live).is_ok()
            );
            if let Err(refused) = admitted {
                let expected = not_startable(&item.key, ItemState::of(status, live));
                assert!(
                    matches!(&refused, EngineError::Store(StoreError::Constraint(sentence))
                        if *sentence == expected),
                    "startable's own refusal: {refused}"
                );
            }
        }
    }

    // A finished or cancelled run holds nothing: a rework run starts.
    for status in [RunStatus::Done, RunStatus::Failed, RunStatus::Cancelled] {
        item.status = Status::Open;
        assert!(
            start_enabled(&item, &[newer(status, 0)]).is_ok(),
            "`open` over `{status}`"
        );
    }
    // A live chat run is not a graph run.
    let mut chat = newer(RunStatus::Running, 0);
    chat.kind = RunKind::Chat;
    assert!(start_enabled(&item, &[chat]).is_ok(), "a live chat run");

    // The engine's `enqueue_with` passes the store's summaries: the same law over `RunSummary`.
    let summary = |status: RunStatus| {
        let run = newer(status, 0);
        htui_core::model::RunSummary {
            id: run.id,
            item_id: run.item_id,
            project_id: run.project_id,
            kind: run.kind,
            mode: run.mode,
            status,
            target_box_id: run.target_box_id,
            target_id: None,
            target_name: None,
            target_source: None,
            executing_box_id: None,
            box_hostname: String::new(),
            queued_at: run.queued_at,
            started_at: None,
            finished_at: None,
            failure: None,
            steps: Vec::new(),
            parent_run_id: None,
            parent_step_id: None,
        }
    };
    assert!(start_enabled(&item, &[summary(RunStatus::Done)]).is_ok());
    assert!(start_enabled(&item, &[summary(RunStatus::Stopped)]).is_err());
}

/// MOD-132 M3 P3: `collect_enabled` is `Engine::collect_run`'s guard, moved: a local run is
/// refused as not driven unless a `collect` stage row says it is staged (MOD-47 M3 D2); a staged
/// run is admitted only `awaiting_approval` with its
/// `collect` stage row `awaiting_approval`, and refused with its status otherwise.
#[test]
fn collect_enabled_is_collect_runs_guard() {
    use htui_core::model::{BoxId, COLLECT_KEY, PREPARE_KEY, StepRole, TargetId};

    let (gate, _) = review();
    let stage = |key: &str, status: StepStatus| {
        let mut row = gate.clone();
        row.id = StepId::new();
        row.role = StepRole::Stage;
        row.node_key = Some(key.to_owned());
        row.status = status;
        row
    };
    let mut local = parked_run();
    local.target_id = Some(TargetId::new());
    local.executing_box_id = Some(local.target_box_id);
    let mut driven = local.clone();
    driven.executing_box_id = Some(BoxId::new());
    assert!(driven.is_driven() && !local.is_driven());
    let parked = vec![
        stage(PREPARE_KEY, StepStatus::Done),
        stage(COLLECT_KEY, StepStatus::AwaitingApproval),
    ];
    let why = |result: Result<(), EngineError>| match result {
        Err(EngineError::NotCollecting { run, why }) => {
            assert_eq!(run, driven.id, "the run named");
            why
        }
        other => panic!("`NotCollecting`, not {other:?}"),
    };

    assert!(
        collect_enabled(&driven, &parked).is_ok(),
        "parked at collect"
    );
    assert!(
        collect_enabled(&local, &parked).is_ok(),
        "a collect stage row says it is staged, whatever the box ids (MOD-47 M3 D2)"
    );
    for rows in [Vec::new(), vec![stage(PREPARE_KEY, StepStatus::Done)]] {
        assert_eq!(
            why(collect_enabled(&local, &rows)),
            not_driven(),
            "a local run has no collect stage row"
        );
    }
    for status in [RunStatus::Queued, RunStatus::Running, RunStatus::Done] {
        let mut walking = driven.clone();
        walking.status = status;
        assert_eq!(
            why(collect_enabled(&walking, &parked)),
            not_waiting_to_collect(status)
        );
    }
    let mut at_a_gate = gate.clone();
    at_a_gate.status = StepStatus::AwaitingApproval;
    let not_collect = vec![
        stage(PREPARE_KEY, StepStatus::Done),
        at_a_gate,
        stage(COLLECT_KEY, StepStatus::Pending),
    ];
    assert_eq!(
        why(collect_enabled(&driven, &not_collect)),
        not_waiting_to_collect(RunStatus::AwaitingApproval),
        "parked at a gate, not at collect"
    );
    let mut node = stage(COLLECT_KEY, StepStatus::AwaitingApproval);
    node.role = StepRole::Step;
    assert_eq!(
        why(collect_enabled(&driven, &[node])),
        not_waiting_to_collect(RunStatus::AwaitingApproval),
        "a node row is no stage"
    );
}
