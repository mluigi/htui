//! Stage-one admission: the budget decisions and the session allowance.

use super::*;

/// A fenced verdict naming `winner`, with `reasons` as `(index, reason)`.
fn block(winner: i32, reasons: &[(i32, &str)]) -> htui_core::model::Document {
    let reasons: serde_json::Map<String, serde_json::Value> = reasons
        .iter()
        .map(|(index, reason)| (index.to_string(), serde_json::Value::from(*reason)))
        .collect();
    let json = serde_json::json!({ "winner": winner, "reasons": reasons });
    verdict(&format!("Compared.\n\n```json\n{json}\n```"))
}

/// Plan D52's verdict, every arm: agreement with call 0's reason, the `judge: <i>` fallback,
/// a winner out of range on **either** call, a disagreement, and an unparseable call.
#[test]
fn decide_reads_both_calls_and_range_checks_each() {
    use crate::fanout::JudgeFailure;

    let survivors = [0, 2];
    assert_eq!(
        super::super::decide(
            &[block(2, &[(2, "shorter")]), block(2, &[(2, "later")])],
            &survivors
        ),
        Ok((2, "shorter".to_owned())),
        "the reason is call 0's"
    );
    assert_eq!(
        super::super::decide(
            &[block(0, &[(2, "not the winner")]), block(0, &[])],
            &survivors
        ),
        Ok((0, "judge: 0".to_owned())),
        "no reason for the winner"
    );
    for documents in [
        [block(1, &[]), block(0, &[])],
        [block(0, &[]), block(1, &[])],
    ] {
        assert_eq!(
            super::super::decide(&documents, &survivors),
            Err(JudgeFailure::OutOfRange {
                winner: 1,
                survivors: vec![0, 2],
            }),
            "an eliminated candidate is out of range on either call"
        );
    }
    assert_eq!(
        super::super::decide(&[block(0, &[]), block(2, &[])], &survivors),
        Err(JudgeFailure::Disagreement {
            forward: 0,
            reversed: 2,
        })
    );
    assert!(matches!(
        super::super::decide(&[block(0, &[]), verdict("candidate 0, surely")], &survivors),
        Err(JudgeFailure::Unparseable(_))
    ));
}

#[test]
fn min_budget_reads_only_a_positive_integer() {
    let app = |value: serde_json::Value| {
        BTreeMap::from([("min_budget_for_new_attempt".to_owned(), value)])
    };
    assert_eq!(super::super::min_budget_micros(&BTreeMap::new()), 0);
    assert_eq!(
        super::super::min_budget_micros(&app(serde_json::json!(250_000))),
        250_000
    );
    for silent in [
        serde_json::json!(0),
        serde_json::json!(-5),
        serde_json::json!("250000"),
        serde_json::json!(2.5),
    ] {
        assert_eq!(
            super::super::min_budget_micros(&app(silent.clone())),
            0,
            "{silent}"
        );
    }
}

/// MOD-12 M2 D6: the session gets the smaller of the run's and the batch's remainders.
#[test]
fn session_allowance_takes_the_smaller_known_term() {
    let batch = BatchId::new();
    assert_eq!(
        super::super::session_allowance(
            Some(1_000),
            Some(600),
            Some((batch, Some(5_000), Some(4_800)))
        ),
        Some(super::super::Allowance {
            micros: 200,
            batch: Some(batch),
        }),
        "the batch's 200 binds under the run's 400"
    );
    assert_eq!(
        super::super::session_allowance(
            Some(1_000),
            Some(600),
            Some((batch, Some(5_000), Some(100)))
        ),
        Some(super::super::Allowance {
            micros: 400,
            batch: None,
        }),
        "the run's 400 binds under the batch's 4 900"
    );
}

/// MOD-12 M2 D6: the batch is named only when its term binds: a tie keeps the run's text, and
/// a batch term with no run cap names the batch.
#[test]
fn session_allowance_names_the_batch_only_when_it_binds() {
    let batch = BatchId::new();
    assert_eq!(
        super::super::session_allowance(
            Some(1_000),
            Some(600),
            Some((batch, Some(500), Some(100)))
        ),
        Some(super::super::Allowance {
            micros: 400,
            batch: None,
        }),
        "equal terms name the run"
    );
    assert_eq!(
        super::super::session_allowance(None, Some(600), Some((batch, Some(500), Some(100)))),
        Some(super::super::Allowance {
            micros: 400,
            batch: Some(batch),
        }),
        "the batch alone names the batch"
    );
    assert_eq!(
        super::super::session_allowance(Some(1_000), None, Some((batch, None, Some(100)))),
        Some(super::super::Allowance {
            micros: 1_000,
            batch: None,
        }),
        "a batch with no cap has no term"
    );
}

/// MOD-12 M2 D6: an over-spent term is `0`, an unknown spend is `0`, and no cap is no cap.
#[test]
fn session_allowance_floors_at_zero_and_reads_unknown_spend_as_zero() {
    let batch = BatchId::new();
    assert_eq!(
        super::super::session_allowance(Some(1_000), Some(1_500), None),
        Some(super::super::Allowance {
            micros: 0,
            batch: None,
        })
    );
    assert_eq!(
        super::super::session_allowance(None, None, Some((batch, Some(500), Some(900)))),
        Some(super::super::Allowance {
            micros: 0,
            batch: Some(batch),
        })
    );
    assert_eq!(
        super::super::session_allowance(Some(1_000), None, None),
        Some(super::super::Allowance {
            micros: 1_000,
            batch: None,
        }),
        "a run with no costed step keeps its whole cap"
    );
    assert_eq!(
        super::super::session_allowance(None, Some(600), Some((batch, None, Some(900)))),
        None,
        "no cap known sets no cap"
    );
    assert_eq!(super::super::session_allowance(None, None, None), None);
}

/// Plants `project.settings.per_token_cap_run = cap_micros` on FEAT-3's project, keeping every
/// other key of the blob: `set_project_settings` replaces the whole document.
async fn cap_feat_3(harness: &Harness, cap_micros: i64) {
    let project = harness.orch.item(ids::HTUI_FEAT_3).await.project_id;
    let mut settings = harness
        .orch
        .store
        .project_settings(project)
        .await
        .expect("MemStore never fails a read")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["per_token_cap_run"] = serde_json::json!(cap_micros);
    harness.orch.store.set_project_settings(project, settings);
}

/// Starts FEAT-3 with `prd` and `plan` edited to `never`, so the walk admits position after
/// position with no human in it and every stage 1 past the first sees a run that has spent.
async fn start_ungated(harness: &Harness) -> (htui_core::model::RunId, crate::command::Rest) {
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" || phase.name == "plan" {
                phase.gate = Gate::Never;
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
    (run, rest)
}

/// Plan D60 rule 5 **through `stage_one`'s wiring**, not `select::walk` by itself: the spend
/// is the run's own `Σ usage.cost_micros`, the cap the snapshot's `per_token_cap_run`, and the
/// minimum `app_setting.min_budget_for_new_attempt`. `prd` spends 600 of a 1000 cap, so
/// `plan`'s stage 1 sees 400 left against 500 required and refuses the run. Any of the three
/// inputs wired as `0`/`None` lets `plan` run instead.
#[tokio::test]
async fn stage_one_refuses_a_run_whose_remaining_budget_is_below_the_minimum() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    cap_feat_3(&harness, 1_000).await;
    harness
        .orch
        .store
        .set_app_setting("min_budget_for_new_attempt", serde_json::json!(500));
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_costing("the prd", 600));

    let (run, rest) = start_ungated(&harness).await;
    let expected = RunFailure::NoCandidateAgent {
        phase: "plan".to_owned(),
        detail: "claude (budget: 400 micros left, 500 required)".to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(1), Some(&expected))
    );
    let steps = harness.orch.steps(run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.phase_name.as_str(), step.status))
            .collect::<Vec<_>>(),
        [("prd", StepStatus::Done)],
        "`prd`'s stage 1 had no spend to compare, and `plan`'s refused before a step row"
    );
    assert_eq!(
        steps[0]
            .usage
            .as_ref()
            .and_then(|usage| usage.get("cost_micros"))
            .and_then(serde_json::Value::as_i64),
        Some(600),
        "the spend stage 1 read is the recorder's sum"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
}

/// Plan D67's two degradations: a failed verify with no exit code recorded anywhere, and an
/// isolator whose `diff` errors, each become a trim note on attempt 2's prompt — neither
/// section is rendered, and neither fails the step (the diff is advisory, D55).
#[tokio::test]
async fn a_forward_with_nothing_to_render_degrades_to_trim_notes() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
                phase.retry_limit = 1;
                phase.verify_command = Some("cargo test".to_owned());
                phase.template_name = "implement".to_owned();
            }
        })
        .await;
    let mut report = crate::fake::FakeVerifier::fail(1);
    report.exit_code = None;
    harness.orch.verifier.script_report(report);
    harness.orch.isolator.fail_diff("index.lock held");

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
        (RunStatus::AwaitingApproval, Some(1)),
        "attempt 2 ran despite both degradations, passed, and `plan` parked"
    );
    let steps = harness.orch.steps(run).await;
    let first = steps
        .iter()
        .find(|step| step.position == 0 && step.attempt == 1)
        .expect("attempt 1 ran");
    assert_eq!(
        first.verify_exit_code, None,
        "the premise: no code recorded"
    );
    let second = steps
        .iter()
        .find(|step| step.position == 0 && step.attempt == 2)
        .expect("attempt 2 ran");
    assert_eq!(second.status, StepStatus::Done);
    let notes: Vec<String> = second
        .trim_record
        .as_ref()
        .and_then(|record| record.get("notes"))
        .and_then(serde_json::Value::as_array)
        .expect("attempt 2's trim record carries its notes")
        .iter()
        .filter_map(|note| note.as_str().map(str::to_owned))
        .collect();
    assert!(
        notes.contains(&format!(
            "verify_failure unavailable: step {} failed its verify_command and recorded no \
                 exit code",
            first.id
        )),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|note| {
            note.starts_with("previous_diff unavailable: ") && note.contains("index.lock held")
        }),
        "{notes:?}"
    );
    let events = harness
        .orch
        .store
        .step_events(second.id)
        .await
        .expect("MemStore never fails a read")
        .expect("attempt 2 recorded its session");
    let sections = events
        .iter()
        .find(|event| event.seq == 0)
        .expect("seq 0 is the prompt")
        .payload["sections"]
        .to_string();
    assert!(
        !sections.contains("verify_failure") && !sections.contains("previous_diff"),
        "neither section is rendered: {sections}"
    );
}

/// The cap half of plan D60 rule 2 through the same wiring: `prd` and `plan` each spend 600.
/// Since MOD-12 M2 D6 the cap spans steps, so `plan`'s session is allowed the 400 `prd` left
/// and the recorder cuts it (plan D70, `cap breached`); `plan`'s next attempt's stage 1 then
/// sees the run at 1200 of 1000 and refuses it with no minimum set. (Before D6 each session
/// had the whole 1000, both passed, and `implement`'s stage 1 was the one that refused.)
#[tokio::test]
async fn stage_one_refuses_a_run_whose_spend_reached_the_cap() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    cap_feat_3(&harness, 1_000).await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_costing("the prd", 600));
    harness
        .orch
        .script("plan", 1, ScriptedStep::done_costing("the plan", 600));

    let (run, rest) = start_ungated(&harness).await;
    let expected = RunFailure::NoCandidateAgent {
        phase: "plan".to_owned(),
        detail: "claude (quota: cap reached (1200 of 1000 micros))".to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(1), Some(&expected))
    );
    assert_eq!(
        harness
            .orch
            .steps(run)
            .await
            .iter()
            .map(|step| (step.phase_name.as_str(), step.status))
            .collect::<Vec<_>>(),
        // MOD-164 D11: the failed run ends with its capture row, skipped (no light model).
        [
            ("capture", StepStatus::Done),
            ("prd", StepStatus::Done),
            ("plan", StepStatus::Failed)
        ]
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body == "step `plan` attempt 1: cap breached"),
        "the run's own cap, no batch named"
    );
}

/// Plan D60's note names only the skipped rows that **outrank** the choice, by position — so a
/// skipped row below it is not a substitution, and one agent listed twice under two models is
/// ranked by its row and not by its id.
#[test]
fn only_skipped_rows_above_the_choice_are_substitutions() {
    use crate::select::{SkipCause, Skipped, Walk};
    let candidate = |agent_id, agent_name: &str, model: &str| SnapshotCandidate {
        agent_id,
        agent_name: agent_name.to_owned(),
        model: model.to_owned(),
    };
    let skipped = |agent_id, agent_name: &str| Skipped {
        agent_id,
        agent_name: agent_name.to_owned(),
        cause: SkipCause::InlineApproval,
    };
    let mut phase = phase_fixture();
    phase.candidates = vec![
        candidate(ids::AGENT_CLAUDE, "claude", "opus"),
        candidate(ids::AGENT_AGY, "agy", "gemini-3.7-flash-high"),
        candidate(ids::AGENT_CLAUDE, "claude", "sonnet"),
        candidate(ids::AGENT_CLAUDE_CLI, "claude-cli", "default"),
    ];
    let walk = Walk {
        eligible: vec![phase.candidates[1].clone(), phase.candidates[2].clone()],
        skipped: vec![
            skipped(ids::AGENT_CLAUDE, "claude"),
            skipped(ids::AGENT_CLAUDE_CLI, "claude-cli"),
        ],
    };
    let names = |chosen: &SnapshotCandidate| {
        super::super::skipped_above(&phase, &walk, chosen)
            .iter()
            .map(|row| row.agent_name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&phase.candidates[1]), ["claude"]);
    assert_eq!(
        names(&phase.candidates[2]),
        ["claude"],
        "`claude`/`sonnet` is eligible even though `claude`/`opus` was skipped"
    );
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
