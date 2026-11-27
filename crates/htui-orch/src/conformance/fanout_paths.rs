//! Fan-out paths no case reaches: the crash leftovers that select and fan steps resume from, judge failures, the winner's siblings and the shared serialized park note

use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::{
    Gate, Isolation, NewRunStep, RunStatus, RunStep, RunStepCommit, Status, StepId, StepRole,
    StepStatus,
};
use htui_core::store::{ReadStore as _, StepFence, WriteStore as _};

use super::{
    FakeOrchestrator, Orchestrate, RunFailure, ScriptedStep, candidate, fan_research, free_feat_3,
    item_of, judge_both, judge_of, latch_quota, notes_of, primary_repo, repoint,
    research_candidates, run_of, selection_parks, set_input_kinds, set_judge, slot_of, start,
    steps_of, stopped_judge,
};
use crate::engine::Resume;
use crate::isolate::Clock as _;

/// A crash's leftover run: `awaiting_approval -> running`, by hand, so `resume` walks rows no
/// command answered.
async fn unpark_by_hand(orch: &FakeOrchestrator, run: htui_core::model::RunId) {
    let now = orch.clock().now();
    assert!(
        orch.store()
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move"),
        "the run was parked"
    );
}

/// `resume`, unwrapped to the rest of a walk that ran.
async fn resumed(orch: &FakeOrchestrator, run: htui_core::model::RunId) -> super::Rest {
    match orch.resume(run).await.expect("the walk resumes") {
        Resume::Walked(rest) => rest,
        Resume::TopologyChanged { .. } => panic!("nothing edited the graph"),
        Resume::SnapshotTampered { .. } => panic!("nothing edited the snapshot"),
    }
}

/// A `pending` judge row at `(0, 1)` as a crash between `create_judge` and its
/// `pending -> running` leaves it.
async fn seed_pending_judge(orch: &FakeOrchestrator, run: htui_core::model::RunId) -> StepId {
    orch.store()
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: -1,
            phase_name: "research:judge".to_owned(),
            agent_id: Some(ids::AGENT_AGY),
            model: Some("seeded".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the slot has no judge yet")
        .id
}

/// Candidate `index` of `(0, 1)`'s id.
fn candidate_id(steps: &[RunStep], index: i32) -> StepId {
    candidate(steps, 0, 1, index).id
}

/// MOD-10 D5: one turn whose assistant text the scrubber refuses, so the recorder writes a
/// `scrub_residue` row and its `finish` answers `Unmasked`; then a document with `body`. The
/// key matches under both the bare-prefix and the whole-token rules (blueprint H-7).
fn leaks(body: &str) -> ScriptedStep {
    ScriptedStep {
        script: Script::one_turn(vec![
            ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
                text: "the key is sk-ant-api03-abcdefghijklmnopqrstuvwx".into(),
                message_id: None,
            })),
            ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            })),
        ]),
        output: Some(body.into()),
        spawn_failure: None,
    }
}

/// The `ScrubRefused` sentence for an Anthropic key at `phase`, built from the variant so the
/// bytes are pinned once, in `status.rs` (blueprint H-12).
fn scrub_sentence(phase: &str) -> String {
    RunFailure::ScrubRefused {
        phase: phase.to_owned(),
        rule: "anthropic_api_key".to_owned(),
    }
    .to_string()
}

/// MOD-10 D5, candidate path: a candidate whose recorder refuses is `failed` with the typed
/// scrub sentence in its note; the run is not failed by it, its siblings carry on.
#[tokio::test]
async fn a_candidate_whose_recorder_refuses_fails_with_the_scrub_sentence() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate("research", 1, 0, 0, leaks("research by candidate 0"));
    judge_both(&orch, "research", 1, 1, "best");

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None),
        "the surviving sibling wins and the run completes"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Failed, Some(false)),
            (1, StepStatus::Done, Some(true)),
            (2, StepStatus::Superseded, Some(false)),
        ],
        "the refused candidate keeps `failed`; its sibling is selected"
    );
    let expected = format!(
        "fan-out candidate 0 of `research` attempt 1: {}",
        scrub_sentence("research")
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        notes.contains(&expected),
        "the candidate's note carries the sentence: {notes:?}"
    );
    assert!(
        notes.iter().all(|note| !note.contains("sk-ant-")),
        "no note repeats the key: {notes:?}"
    );
    assert_eq!(
        run_of(&orch, run).await.failure,
        None,
        "the candidate's refusal does not fail the run"
    );
}

/// MOD-10 D5, judge path: a judge whose recorder refuses is `failed` with
/// `judge_session_failed: <sentence>` as its `gate_note`, and the run parks with no failure.
/// Both calls succeed, because `judge_sessions` reads `finish` only then.
#[tokio::test]
async fn a_judge_whose_recorder_refuses_parks_with_the_scrub_sentence() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    let verdict = "Compared.\n\n```json\n{\"winner\": 1, \"reasons\": {\"1\": \"best\"}}\n```";
    orch.script_candidate("research:judge", 1, -1, 0, leaks(verdict));
    orch.script_candidate("research:judge", 1, -1, 1, ScriptedStep::judge(1, &[]));

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(run_of(&orch, run).await.failure, None);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge ran");
    let expected = format!("judge_session_failed: {}", scrub_sentence("research:judge"));
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Failed, Some(expected.as_str()))
    );
}

/// Plan D48's second clause and plan D78. Candidate 0's `prepare` errors (nothing to release)
/// and candidate 1's driver refuses to start after its `prepare` succeeded: each lands
/// `failed` with a note naming it, and candidate 1's trees are still captured on the way out.
/// The run neither fails nor errors — the one survivor wins outright (D49(4)), reconciled with
/// both failed siblings (D54(d)).
#[tokio::test]
async fn a_candidate_that_errors_once_live_fails_alone_and_is_captured() {
    let orch = FakeOrchestrator::demo();
    primary_repo(&orch).await;
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.isolator().refuse_prepare("the worktree is locked");
    orch.script_candidate(
        "research",
        1,
        1,
        0,
        ScriptedStep::refusing_to_start("no `agy` on PATH"),
    );

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Failed, Some(false)),
            (1, StepStatus::Failed, Some(false)),
            (2, StepStatus::Done, Some(true)),
        ]
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    for (index, why) in [(0, "the worktree is locked"), (1, "no `agy` on PATH")] {
        let opening = format!("fan-out candidate {index} of `research` attempt 1: ");
        assert!(
            notes
                .iter()
                .any(|body| body.starts_with(&opening) && body.contains(why)),
            "candidate {index}'s error is its own note: {notes:?}"
        );
    }

    let never_prepared = orch
        .store()
        .step_commits(candidate_id(&steps, 0))
        .await
        .expect("MemStore never fails a read");
    assert!(never_prepared.is_empty(), "{never_prepared:?}");
    let released = orch
        .store()
        .step_commits(candidate_id(&steps, 1))
        .await
        .expect("MemStore never fails a read");
    assert!(!released.is_empty(), "candidate 1 was prepared");
    assert!(
        released.iter().all(|commit| commit.after_hash.is_some()),
        "a candidate failing between `prepare` and `capture` is captured best-effort (D78): \
             {released:?}"
    );

    let winner = candidate(&steps, 0, 1, 2).id;
    assert_eq!(
        orch.isolator().reconciles().first(),
        Some(&(
            winner,
            vec![candidate(&steps, 0, 1, 0).id, candidate(&steps, 0, 1, 1).id]
        )),
        "the auto-win is reconciled with its siblings (D54(d))"
    );
}

/// Plan D76 (blueprint A-5): a fanned-out phase whose one prompt is missing a required input
/// fails every candidate `pending -> running -> failed` with a note, then the run, before any
/// session or tree.
#[tokio::test]
async fn a_group_missing_an_input_fails_every_candidate_before_a_token() {
    let orch = FakeOrchestrator::demo();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.position == 0 {
            phase.fan_out = 3;
        }
    })
    .await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (
            RunStatus::Failed,
            Some(0),
            Some(RunFailure::MissingInput("spec".to_owned()))
        )
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("missing input document: spec")
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Failed, None),
            (1, StepStatus::Failed, None),
            (2, StepStatus::Failed, None),
        ],
        "no candidate is left `pending` under a failed run"
    );
    assert!(
        steps
            .iter()
            .all(|step| step.prompt_digest.is_none() && step.usage.is_none()),
        "no prompt, no session"
    );
    assert_eq!(orch.isolator().prepares(), 0, "no tree was prepared");
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    let phase = &super::without_capture(steps.clone())[0].phase_name;
    for index in 0..3 {
        let note = format!(
            "fan-out candidate {index} of `{phase}` attempt 1: missing input document: spec"
        );
        assert!(notes.contains(&note), "{note} in {notes:?}");
    }
}

/// Plan D53: a candidate the judge prompt's trimmer drops outright sends the group to a human
/// with `judge_candidate_dropped: <i>`, and no judge row is written.
#[tokio::test]
async fn a_candidate_dropped_from_the_judge_prompt_parks_with_no_judge_row() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    let huge = "an exhaustive finding that goes on and on. ".repeat(40_000);
    orch.script_candidate("research", 1, 2, 0, ScriptedStep::done_with_output(&huge));

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None)
    );
    let steps = steps_of(&orch, run).await;
    assert!(judge_of(&steps, 0, 1).is_none(), "no judge row (D53)");
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(parks.len(), 1, "{parks:?}");
    assert!(
        parks[0].contains(" awaits selection: judge_candidate_dropped: 2; "),
        "{parks:?}"
    );
}

/// Plan D59: a `failed` judge left by a crash between `fail_judge`'s writes and its park is
/// re-parked with its own reason, and never re-run.
#[tokio::test]
async fn a_leftover_failed_judge_reparks_without_rejudging() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate("research:judge", 1, -1, 0, ScriptedStep::judge(0, &[]));
    orch.script_candidate("research:judge", 1, -1, 1, ScriptedStep::judge(2, &[]));
    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let judge = judge_of(&steps_of(&orch, run).await, 0, 1)
        .expect("the judge ran")
        .clone();
    let events = orch
        .store()
        .step_events(judge.id)
        .await
        .expect("MemStore never fails a read")
        .map_or(0, |events| events.len());

    unpark_by_hand(&orch, run).await;
    let rest = resumed(&orch, run).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let steps = steps_of(&orch, run).await;
    let judges: Vec<_> = steps
        .iter()
        .filter(|step| step.fanout_index == -1)
        .collect();
    assert_eq!(judges.len(), 1, "no second judge: {judges:?}");
    assert_eq!(
        (
            judges[0].id,
            judges[0].status,
            judges[0].gate_note.as_deref()
        ),
        (
            judge.id,
            StepStatus::Failed,
            Some("judge_disagreement: forward 0, reversed 2")
        )
    );
    assert_eq!(
        orch.store()
            .step_events(judge.id)
            .await
            .expect("MemStore never fails a read")
            .map_or(0, |events| events.len()),
        events,
        "the judge ran no new session"
    );
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(parks.len(), 2, "{parks:?}");
    assert_eq!(parks[0], parks[1], "the same reason, re-parked");
}

/// Plan D59: a `pending` judge left by a crash is **that** judge — run with the passing set
/// recomputed, not replaced — and the winner is reconciled with its siblings (D54(d)).
#[tokio::test]
async fn a_leftover_pending_judge_is_the_one_that_runs() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Always, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "the most thorough");
    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "gated: no judge yet");
    let judge = seed_pending_judge(&orch, run).await;

    unpark_by_hand(&orch, run).await;
    let rest = resumed(&orch, run).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    let judges: Vec<_> = steps
        .iter()
        .filter(|step| step.fanout_index == -1)
        .collect();
    assert_eq!(judges.len(), 1, "{judges:?}");
    assert_eq!(
        (
            judges[0].id,
            judges[0].status,
            judges[0].gate_note.as_deref()
        ),
        (judge, StepStatus::Done, Some("the most thorough"))
    );
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Superseded, Some(false)),
            (1, StepStatus::Done, Some(true)),
            (2, StepStatus::Superseded, Some(false)),
        ]
    );
    assert_eq!(
        orch.isolator().reconciles().first(),
        Some(&(
            candidate(&steps, 0, 1, 1).id,
            vec![candidate(&steps, 0, 1, 0).id, candidate(&steps, 0, 1, 2).id]
        )),
        "the judged winner is reconciled with its siblings (D54(d))"
    );
}

/// Plan D51, blueprint F-I: a judge agent the walk skips is `judge_unavailable` — the judge
/// row `failed` with the walk's cause as its `gate_note`, and the group parked.
#[tokio::test]
async fn a_judge_the_walk_skips_is_unavailable_and_parks() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Always, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "never read");
    let (run, _) = start(&orch, ids::HTUI_ANA_2).await;
    let judge = seed_pending_judge(&orch, run).await;
    latch_quota(&orch, ids::AGENT_AGY, "rejected").await;

    unpark_by_hand(&orch, run).await;
    let rest = resumed(&orch, run).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None)
    );
    let steps = steps_of(&orch, run).await;
    let row = judge_of(&steps, 0, 1).expect("the judge row stays");
    assert_eq!((row.id, row.status), (judge, StepStatus::Failed));
    let note = row.gate_note.clone().expect("the reason is on the row");
    assert!(note.starts_with("judge_unavailable: "), "{note}");
    assert!(
        orch.store()
            .step_events(judge)
            .await
            .expect("MemStore never fails a read")
            .is_none_or(|events| events.is_empty()),
        "a skipped judge opens no session"
    );
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert!(
        parks
            .last()
            .is_some_and(|park| park.contains(&format!(" awaits selection: {note}; "))),
        "{parks:?}"
    );
    assert!(
        slot_of(&steps, 0, 1)
            .iter()
            .all(|(_, _, selected)| selected.is_none())
    );
}

/// Plan D52: call 1 must write a **new** `judge` document; re-reading call 0's is
/// `judge_missing_document: call 1`.
#[tokio::test]
async fn a_judge_call_that_writes_nothing_is_a_missing_document() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate("research:judge", 1, -1, 0, ScriptedStep::judge(1, &[]));
    orch.script_candidate(
        "research:judge",
        1,
        -1,
        1,
        ScriptedStep::done_without_output(),
    );

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge ran");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Failed, Some("judge_missing_document: call 1"))
    );
}

/// MOD-125 M3 D4: a stopped judge's re-run reads only the documents it wrote. Its call 0
/// writing nothing is `judge_missing_document: call 0`, not the stopped attempt's verdict
/// read as new (`output_of` is newest-by-version).
#[tokio::test]
async fn a_rerun_judge_call_that_writes_nothing_is_a_missing_document() {
    let orch = FakeOrchestrator::demo();
    let (run, judge) = stopped_judge(&orch).await;
    orch.script_candidate(
        "research:judge",
        1,
        -1,
        0,
        ScriptedStep::done_without_output(),
    );

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::AwaitingApproval),
        "{resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    let row = judge_of(&steps, 0, 1).expect("the judge row stays");
    assert_eq!(
        (row.id, row.status, row.gate_note.as_deref()),
        (
            judge.id,
            StepStatus::Failed,
            Some("judge_missing_document: call 0")
        )
    );
}

/// Plan D52: the two calls share one recorder, so a run cap the pair breaches between them is
/// `judge_session_failed: cap breached`, even when both verdicts agree.
#[tokio::test]
async fn a_judge_that_breaches_the_run_cap_fails() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    let project = item_of(&orch, ids::HTUI_ANA_2).await.project_id;
    orch.store().set_project_settings(
        project,
        serde_json::json!({ "judge_agent_id": ids::AGENT_AGY, "per_token_cap_run": 1_000 }),
    );
    research_candidates(&orch, 1);
    let verdict = "Compared.\n\n```json\n{\"winner\": 1, \"reasons\": {\"1\": \"best\"}}\n```";
    for call in 0..2 {
        orch.script_candidate(
            "research:judge",
            1,
            -1,
            call,
            ScriptedStep::done_costing(verdict, 600),
        );
    }

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge ran");
    assert_eq!(judge.status, StepStatus::Failed);
    let note = judge.gate_note.as_deref().unwrap_or_default();
    assert!(
        note.starts_with("judge_session_failed: cap breached"),
        "{note}"
    );
}

/// Plan D51: a judge that names the seeded `claude`, which has no model to run, is
/// `judge_unavailable: no model` on a judge row, and the group parks.
#[tokio::test]
async fn a_judge_with_no_model_is_unavailable() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    let project = item_of(&orch, ids::HTUI_ANA_2).await.project_id;
    orch.store().set_project_settings(
        project,
        serde_json::json!({ "judge_agent_id": ids::AGENT_CLAUDE }),
    );
    research_candidates(&orch, 1);

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the reason is on a row");
    assert_eq!(
        (
            judge.status,
            judge.gate_note.as_deref(),
            judge.model.as_deref()
        ),
        (
            StepStatus::Failed,
            Some("judge_unavailable: no model"),
            None
        )
    );
}

/// Plan D59, `Fan`: a slot a crash left with only candidate 0 has the missing indices admitted
/// and driven, and they start from the base candidate 0 already recorded (D54(b)).
#[tokio::test]
async fn a_partial_group_admits_the_missing_indices_from_the_recorded_base() {
    let orch = FakeOrchestrator::demo();
    let repo = primary_repo(&orch).await;
    fan_research(&orch, Gate::Always, false).await;
    research_candidates(&orch, 1);
    research_candidates(&orch, 2);
    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);

    // Attempt 1 retired, and attempt 2 created as far as candidate 0 before the crash.
    let now = orch.clock().now();
    let steps = steps_of(&orch, run).await;
    for index in 0..3 {
        orch.store()
            .transition_step(
                candidate(&steps, 0, 1, index).id,
                StepStatus::Done,
                StepStatus::Superseded,
                now,
            )
            .await
            .expect("MemStore takes the move");
    }
    let first = candidate(&steps, 0, 1, 0);
    let zero = orch
        .store()
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 2,
            fanout_index: 0,
            phase_name: first.phase_name.clone(),
            agent_id: first.agent_id,
            model: first.model.clone(),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the slot is new")
        .id;
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Done),
    ] {
        orch.store()
            .transition_step(zero, from, to, now)
            .await
            .expect("MemStore takes the move");
    }
    // The park released the lease: the hand-written slot is unleased.
    orch.store()
        .record_commits(
            StepFence::Unleased,
            zero,
            &[RunStepCommit {
                run_step_id: zero,
                repo_id: repo,
                before_hash: "seeded:base".to_owned(),
                after_hash: Some("seeded:after".to_owned()),
            }],
        )
        .await
        .expect("MemStore takes the rows");

    unpark_by_hand(&orch, run).await;
    let rest = resumed(&orch, run).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "the completed group is gated"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 2),
        [
            (0, StepStatus::Done, None),
            (1, StepStatus::Done, None),
            (2, StepStatus::Done, None),
        ],
        "indices 1 and 2 were admitted and driven"
    );
    for index in [1, 2] {
        let step = steps
            .iter()
            .find(|step| step.attempt == 2 && step.fanout_index == index)
            .expect("admitted");
        let commits = orch
            .store()
            .step_commits(step.id)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(
            commits
                .iter()
                .map(|commit| commit.before_hash.as_str())
                .collect::<Vec<_>>(),
            ["seeded:base"],
            "candidate {index} starts from the slot's recorded base"
        );
    }
}

/// The plan's Risks row: a `shared_serialized` group's park note says the checkout stays at
/// the last sibling's commit, naming the base and every sibling's `htui/<step>` label.
#[tokio::test]
async fn a_shared_serialized_park_names_the_checkout() {
    let orch = FakeOrchestrator::demo();
    let repo = primary_repo(&orch).await;
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 3;
            phase.gate = Gate::Always;
            phase.isolation = Some(Isolation::SharedSerialized);
        } else {
            phase.gate = Gate::Never;
        }
    })
    .await;
    research_candidates(&orch, 1);

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let labels = (0..3)
        .map(|index| format!("htui/{}", candidate(&steps, 0, 1, index).id))
        .collect::<Vec<_>>()
        .join(", ");
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(parks.len(), 1, "{parks:?}");
    assert!(
        parks[0].ends_with(&format!(
            "; the shared checkout stays at the last sibling's commit (base \
                 {repo}@fake:group-base:{repo}; labels {labels})"
        )),
        "{parks:?}"
    );
}

/// A sink that supersedes the slot's candidate `winner` the moment the judge's first call
/// ends, so the verdict names a row `select_fanout` then refuses as not settled — a store
/// error once the judge is `running`, which no scripted session can reach.
struct SupersedeWinner<'a> {
    orch: &'a FakeOrchestrator,
    winner: i32,
}

impl crate::engine::SessionSink for SupersedeWinner<'_> {
    async fn after_done(
        &self,
        item: htui_core::model::ItemId,
        step: &RunStep,
        phase: &htui_core::model::SnapshotPhase,
        key: &crate::engine::SessionKey<'_>,
        done: &DoneEvent,
    ) -> Result<(), htui_core::store::StoreError> {
        if step.fanout_index < 0 {
            let steps = self.orch.store().run_steps(step.run_id).await?;
            if let Some(winner) = steps.iter().find(|row| {
                row.position == step.position
                    && row.attempt == step.attempt
                    && row.fanout_index == self.winner
                    && row.status != StepStatus::Superseded
            }) {
                self.orch.store().supersede_step(winner.id).await?;
            }
        }
        crate::engine::SessionSink::after_done(self.orch, item, step, phase, key, done).await
    }
}

/// Plan D51: a store error after the judge went `running` — here `select_fanout`
/// refusing a winner that is no longer settled — lands the judge `failed` and parks the group,
/// and the walk still raises the error. Before, the `?` left the judge and the run `running`.
#[tokio::test]
async fn a_store_error_after_the_judge_started_fails_it_and_parks() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "best");
    let before: Vec<_> = orch
        .store()
        .runs(ids::HTUI_ANA_2)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|run| run.id)
        .collect();

    let graphs = orch.graphs();
    let driver = |_candidate: &htui_core::model::SnapshotCandidate,
                  key: &crate::engine::SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let parts = crate::engine::fake_parts(&orch, &graphs, &driver, &scrubber)
        .await
        .expect("the fake's parts build");
    let sink = SupersedeWinner {
        orch: &orch,
        winner: 1,
    };
    let engine = crate::engine::Engine::new(crate::engine::EngineParts {
        store: parts.store,
        graphs: parts.graphs,
        isolator: parts.isolator,
        verifier: parts.verifier,
        clock: parts.clock,
        selector: parts.selector,
        sink: &sink,
        driver: parts.driver,
        policy: parts.policy,
        control: parts.control,
        scrubber: parts.scrubber,
        secrets: parts.secrets,
        app: parts.app,
        box_profile: parts.box_profile,
        box_id: parts.box_id,
        owner: parts.owner,
        dead_walks: parts.dead_walks,
        user: parts.user,
        tails: crate::engine::Tails::Walk,
        tools: None,
        targets: None,
        components: None,
    });

    let err = engine
        .dispatch(crate::command::Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: htui_core::model::RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("the refused selection is raised");
    assert!(
        matches!(
            err,
            crate::command::EngineError::Store(htui_core::store::StoreError::Constraint(_))
        ),
        "{err:?}"
    );

    let run = orch
        .store()
        .runs(ids::HTUI_ANA_2)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|run| run.id)
        .find(|id| !before.contains(id))
        .expect("the run was created");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge ran");
    assert_eq!(judge.status, StepStatus::Failed);
    let note = judge.gate_note.as_deref().unwrap_or_default();
    assert!(note.starts_with("judge_session_failed: "), "{note}");
}

/// Invariant 2: an app setting lowered under an in-flight run makes the live graph refuse to
/// resolve (plan D63), which is not the run's business — it walks its snapshot. `resume`
/// notes that the live graph could not be compared and walks on instead of erroring. Only a
/// **v1** run resolves the live graph at all (MOD-138 D5, F3), so the run is one.
#[tokio::test]
async fn a_lowered_cap_does_not_strand_a_run_on_resume() {
    for (key, cap) in [("max_fan_out", 2), ("max_agents_per_run", 2)] {
        let orch = FakeOrchestrator::demo();
        fan_research(&orch, Gate::Always, false).await;
        research_candidates(&orch, 1);
        let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
        assert_eq!(rest.run, RunStatus::AwaitingApproval);
        crate::fake::rewrite_as_v1(orch.store(), run).await;

        orch.store().set_app_setting(key, serde_json::json!(cap));
        let rest = resumed(&orch, run).await;
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "{key}");
        let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
        assert!(
            notes.iter().any(|note| note.starts_with(&format!(
                "live graph not comparable: run {run} walks its snapshot"
            ))),
            "{key}: {notes:?}"
        );
    }
}

// -- MOD-10 M3 T4 (D11-D13, blueprint A-1, A-2, H-14): the walk's secrets on the fan-out and
// judge paths. Never in `CASES` (blueprint H-1: `every_case_name_dispatches` sits near the
// stack).

/// An Infisical scope the fake provider resolves.
const SECRET_SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;
/// Long and not pattern-shaped, so a refusal can never stand in for a mask.
const SECRET_VALUE: &str = "zq7-resolved-value-0123456789";

/// Candidate `index`'s first session at `research` attempt 1.
fn research_key(index: i32) -> crate::engine::SessionKey<'static> {
    crate::engine::SessionKey {
        phase: "research",
        attempt: 1,
        fanout_index: index,
        call: 0,
    }
}

/// `ANA-2`'s project.
async fn ana_2_project(orch: &FakeOrchestrator) -> htui_core::model::ProjectId {
    item_of(orch, ids::HTUI_ANA_2).await.project_id
}

/// The source a walk of `orch` resolves through, over `provider`.
fn secret_source(
    orch: &FakeOrchestrator,
    provider: htui_core::secret::fake::FakeSecretProvider,
) -> std::sync::Arc<htui_core::secret::fake::FakeSecretSource> {
    let source = std::sync::Arc::new(htui_core::secret::fake::FakeSecretSource::new(
        std::sync::Arc::new(provider),
    ));
    orch.set_secret_source(source.clone());
    source
}

/// MOD-10 D11, D12 (blueprint A-1): the group's entry resolves once for all three candidates,
/// and each candidate's session gets the resolved map.
#[tokio::test]
async fn a_fan_out_resolves_once_and_every_candidate_gets_the_env() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    research_candidates(&orch, 1);
    let project = ana_2_project(&orch).await;
    orch.store().set_project_secret_columns(
        project,
        Some(htui_core::secret::INFISICAL),
        Some(SECRET_SCOPE),
    );
    let provider =
        std::sync::Arc::new(htui_core::secret::fake::FakeSecretProvider::resolving(&[(
            "API_KEY",
            SECRET_VALUE,
        )]));
    orch.set_secret_source(std::sync::Arc::new(
        htui_core::secret::fake::FakeSecretSource::new(provider.clone()),
    ));

    let _ = Box::pin(start(&orch, ids::HTUI_ANA_2)).await;

    let expected =
        std::collections::BTreeMap::from([("API_KEY".to_owned(), SECRET_VALUE.to_owned())]);
    for index in 0..3 {
        let spec = orch
            .spec_for(&research_key(index))
            .unwrap_or_else(|| panic!("candidate {index} started"));
        assert_eq!(spec.env, expected, "candidate {index}");
    }
    assert_eq!(provider.resolves(), 1, "one resolution for the group");
}

/// MOD-10 D13 (blueprint A-2, H-13): a refusal at the group's entry fails every pending
/// candidate with the sentence and the run with it; no candidate starts, no attempt 2 follows,
/// and the item is not blocked.
#[tokio::test]
async fn a_fan_out_whose_secrets_refuse_fails_the_run_before_any_candidate_starts() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    research_candidates(&orch, 1);
    let project = ana_2_project(&orch).await;
    orch.store().set_project_secret_columns(
        project,
        Some(htui_core::secret::INFISICAL),
        Some(SECRET_SCOPE),
    );
    let cause = htui_core::secret::SecretError::BadCredentials;
    let source = secret_source(
        &orch,
        htui_core::secret::fake::FakeSecretProvider::failing(cause.clone()),
    );

    let (run, rest) = Box::pin(start(&orch, ids::HTUI_ANA_2)).await;

    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (
            RunStatus::Failed,
            Some(0),
            Some(RunFailure::SecretsRefused {
                cause: cause.clone()
            })
        )
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Failed, Some(cause.refusal()))
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Failed, None),
            (1, StepStatus::Failed, None),
            (2, StepStatus::Failed, None),
        ]
    );
    assert!(
        steps.iter().all(|step| step.attempt == 1),
        "no retry: {steps:?}"
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    for index in 0..3 {
        let expected = format!(
            "fan-out candidate {index} of `research` attempt 1: {}",
            cause.refusal()
        );
        assert!(notes.contains(&expected), "{expected}: {notes:?}");
        assert!(
            orch.spec_for(&research_key(index)).is_none(),
            "candidate {index} never started"
        );
    }
    assert_eq!(source.calls(), 1);
    assert_ne!(
        item_of(&orch, ids::HTUI_ANA_2).await.status,
        Status::Blocked,
        "`block = false`: the item reads its `failed` run"
    );
}

/// MOD-10 D13 (blueprint A-2, H-14): a judge that is its walk's first resolution and is
/// refused fails the run with the sentence; it does not park the selection. The project is
/// given a provider while candidate 2 is suspended, so the candidates ran provider-less.
#[tokio::test]
async fn a_judge_whose_secrets_refuse_fails_the_run_not_the_selection() {
    let orch = FakeOrchestrator::demo();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    let project = ana_2_project(&orch).await;
    let cause = htui_core::secret::SecretError::BadCredentials;
    let source = secret_source(
        &orch,
        htui_core::secret::fake::FakeSecretProvider::failing(cause.clone()),
    );
    let (stalled, wake) = orch.suspend_after_done("research", 1, Some((2, 0)));

    let (walked, ()) = tokio::join!(
        Box::pin(orch.dispatch(crate::command::Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: htui_core::model::RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })),
        async {
            stalled.notified().await;
            orch.store().set_project_secret_columns(
                project,
                Some(htui_core::secret::INFISICAL),
                Some(SECRET_SCOPE),
            );
            wake.notify_one();
        }
    );

    let walked = walked.expect("the walk settles the refusal");
    let crate::command::CommandOutcome::Started { run, rest } = walked else {
        panic!("`StartRun` answers `Started`, not {walked:?}");
    };
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, None),
            (1, StepStatus::Done, None),
            (2, StepStatus::Failed, None),
        ],
        "the suspended candidate wrote no document: two survivors, so the judge route"
    );
    assert_eq!(
        (rest.run, rest.failure),
        (
            RunStatus::Failed,
            Some(RunFailure::SecretsRefused {
                cause: cause.clone()
            })
        )
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Failed, Some(cause.refusal()))
    );
    assert!(
        orch.spec_for(&crate::engine::SessionKey {
            phase: "research:judge",
            attempt: 1,
            fanout_index: -1,
            call: 0,
        })
        .is_none(),
        "the judge never started a session"
    );
    assert_eq!(source.calls(), 1, "the judge's entry is the one resolution");
    for index in 0..3 {
        let spec = orch
            .spec_for(&research_key(index))
            .unwrap_or_else(|| panic!("candidate {index} started"));
        assert!(spec.env.is_empty(), "candidate {index} ran provider-less");
    }
}
