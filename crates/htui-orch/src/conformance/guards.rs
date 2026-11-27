//! MOD-11 T8 queue exposure; MOD-12 M1 auto-mode, M2 spend guard; MOD-138 M1 T5 pinned resume.

use super::*;

// -- MOD-11 T8: the command queue's exposure and the R-MCP-4 denials (plan D16, D17) --------

/// The session key of `phase`'s first attempt, candidate `fanout_index`, first call.
pub(super) fn session(phase: &str, fanout_index: i32) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index,
        call: 0,
    }
}

/// The spec the session at `key` started with.
///
/// # Panics
/// When that session never started.
pub(super) fn spec_of<O: Orchestrate>(orch: &O, key: &SessionKey<'_>) -> SessionSpec {
    orch.spec_for(key)
        .unwrap_or_else(|| panic!("the session {key:?} started"))
}

/// MOD-11 D17: the fifteen rules an exposed step's policy opens with, one per OQ-5 prefix, in its
/// order.
pub(super) fn heavy_denials() -> Vec<PermissionRule> {
    HEAVY_COMMAND_PREFIXES
        .iter()
        .map(|prefix| PermissionRule {
            matcher: PermissionMatch {
                tool_kind: Some("execute".to_owned()),
                command_prefix: Some((*prefix).to_owned()),
                command_word: true,
                ..PermissionMatch::default()
            },
            answer: PermissionOptionKind::RejectOnce,
            reason: format!("run `{prefix}` through htui's `command_run` tool (R-MCP-4)"),
        })
        .collect()
}

/// An agent rule a case gives `claude`, so the denials can be told from the agent's own.
pub(super) fn agent_rule() -> PermissionRule {
    PermissionRule {
        matcher: PermissionMatch {
            tool_name: Some("Write".to_owned()),
            ..PermissionMatch::default()
        },
        answer: PermissionOptionKind::AllowOnce,
        reason: "the agent's own rule".to_owned(),
    }
}

/// Whether a session's spec carries any of the R-MCP-4 denials.
pub(super) fn has_denials(spec: &SessionSpec) -> bool {
    let denials = heavy_denials();
    spec.permission
        .rules
        .iter()
        .any(|rule| denials.contains(rule))
}

/// MOD-11 D16, OQ-6: the seeded `prd` phase is `fan_out_only` with one agent and `FEAT-3` carries
/// no `heavy_build`: no `command_queue` section (which the engine rendered for every phase not
/// `off` before MOD-11), no `command_run`, no denial.
pub(super) async fn a_single_fan_out_fan_out_only_step_has_no_command_queue_section<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let sections = prompt_sections(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(
        !sections.iter().any(|section| section == "command_queue"),
        "fan_out_only at one agent renders no section: {sections:?}"
    );
    let spec = spec_of(&orch, &session("prd", 0));
    assert!(!spec.tools.command_run, "nor exposes `command_run`");
    assert!(!has_denials(&spec), "nor denies a heavy command");
}

/// MOD-11 D16: `research` fanned out to two agents under `fan_out_only` exposes `command_run` to
/// both candidates, with the section and the denials.
pub(super) async fn a_fan_out_two_step_has_it<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh().hosted();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 2;
        }
        phase.gate = Gate::Never;
    })
    .await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    for index in 0..2 {
        orch.script_candidate(
            "research",
            1,
            index,
            0,
            ScriptedStep::done_with_output(&format!("research by candidate {index}")),
        );
    }
    judge_both(&orch, "research", 1, 1, "the more thorough");

    let (run, _) = start(&orch, ids::HTUI_ANA_2).await;
    let steps = steps_of(&orch, run).await;
    for index in 0..2 {
        let sections = prompt_sections(&orch, candidate(&steps, 0, 1, index).id).await;
        assert!(
            sections.iter().any(|section| section == "command_queue"),
            "candidate {index} of two renders the section: {sections:?}"
        );
        let spec = spec_of(&orch, &session("research", index));
        assert!(
            spec.tools.command_run,
            "candidate {index} gets `command_run`"
        );
        assert!(has_denials(&spec), "and the denials");
    }
}

/// MOD-11 D16, R-MCP-3: a `heavy_build` item queues its commands under `fan_out_only` without a
/// fan-out.
pub(super) async fn a_heavy_build_item_has_it<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    declare_tags(&orch, &["heavy_build"]).await;
    require_tags(&orch, ids::HTUI_FEAT_3, &["heavy_build"]).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let sections = prompt_sections(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(
        sections.iter().any(|section| section == "command_queue"),
        "a heavy_build item renders the section at one agent: {sections:?}"
    );
    let spec = spec_of(&orch, &session("prd", 0));
    assert!(spec.tools.command_run, "and exposes `command_run`");
    assert!(has_denials(&spec), "with the denials");
}

/// MOD-11 D17: a persona-less exposed step's rules are the fifteen denials, in OQ-5's order, then
/// the agent's own, untouched.
pub(super) async fn a_persona_less_exposed_step_gets_the_denials_first<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.command_queue = CommandQueue::Always;
        }
    })
    .await;
    orch.set_policy(
        ids::AGENT_CLAUDE,
        PermissionPolicy {
            rules: vec![agent_rule()],
            ..PermissionPolicy::default()
        },
    );
    start(&orch, ids::HTUI_FEAT_3).await;
    let spec = spec_of(&orch, &session("prd", 0));
    assert!(spec.tools.command_run, "`always` exposes `command_run`");
    let mut expected = heavy_denials();
    expected.push(agent_rule());
    assert_eq!(
        spec.permission.rules, expected,
        "the denials first, then the agent's rule"
    );
}

/// MOD-11 D17: with a persona bound the denials still come first — ahead of the persona's
/// narrowing rules and the agent's own — because they are spliced after `narrow`, not in it.
pub(super) async fn a_persona_step_gets_the_denials_first_too<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh().hosted();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.command_queue = CommandQueue::Always;
        }
    })
    .await;
    orch.set_policy(
        ids::AGENT_CLAUDE,
        PermissionPolicy {
            rules: vec![agent_rule()],
            ..PermissionPolicy::default()
        },
    );
    bind_persona(&orch, ids::HTUI_FEAT_3, "prd", "reviewer").await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let sections = prompt_sections(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(
        sections.iter().any(|section| section == "persona"),
        "the persona ran: {sections:?}"
    );
    let spec = spec_of(&orch, &session("prd", 0));
    assert!(
        spec.tools.command_run,
        "the seed persona keeps `command_run`"
    );
    let denials = heavy_denials();
    assert_eq!(
        spec.permission.rules.get(..denials.len()),
        Some(denials.as_slice()),
        "the denials open the policy"
    );
    assert_eq!(
        spec.permission.rules.last(),
        Some(&agent_rule()),
        "and the agent's own rule closes it, after the persona's"
    );
}

/// MOD-11 D16: a judged fan-out exposes `command_run` to its candidates, never to the judge,
/// whose phase is `off`: no section, no tool, no denial.
pub(super) async fn judges_never_get_command_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh().hosted();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "the most thorough");
    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::Done, "the judged run walks to done");
    let steps = steps_of(&orch, run).await;
    assert!(
        spec_of(&orch, &session("research", 0)).tools.command_run,
        "a candidate of three is exposed"
    );
    let judge = judge_of(&steps, 0, 1).expect("the judge is a step");
    let sections = prompt_sections(&orch, judge.id).await;
    assert!(
        !sections.iter().any(|section| section == "command_queue"),
        "the judge renders no section: {sections:?}"
    );
    for call in 0..2 {
        let spec = spec_of(
            &orch,
            &SessionKey {
                phase: "research:judge",
                attempt: 1,
                fanout_index: -1,
                call,
            },
        );
        assert!(
            !spec.tools.command_run,
            "judge call {call}: no `command_run`"
        );
        assert!(!has_denials(&spec), "judge call {call}: no denial");
    }
}

// -- MOD-12 milestone 1: the auto-mode gate downgrade (plan D10, ANA-2 §4.10) ---------------------

/// ANA-2 §12 criterion 23, first half (MOD-12 D10): an auto run of a graph whose every phase gates
/// `always` and none is hard snapshots every phase `never`, so it walks to `done` with no human and
/// every step lands `done` with `gate_outcome = skipped`.
pub(super) async fn auto_mode_skips_soft_gates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Always, |phase| phase.gate_hard = false).await;

    let (run, rest) = start_in(&orch, ids::HTUI_FEAT_3, RunMode::Auto).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None),
        "an auto run with no hard gate never stops for a human"
    );
    assert_eq!(run_of(&orch, run).await.mode, RunMode::Auto);

    let snapshot = snapshot_of(&orch, run).await;
    assert_eq!(snapshot.mode, RunMode::Auto);
    assert_eq!(
        snapshot
            .phases
            .iter()
            .map(|phase| (phase.gate, phase.gate_effective))
            .collect::<Vec<_>>(),
        [(Gate::Always, Gate::Never); 4],
        "the snapshot keeps the phase's own gate and downgrades only the effective one"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.status, step.gate_outcome))
            .collect::<Vec<_>>(),
        (0..4)
            .map(|position| (position, StepStatus::Done, Some(GateOutcome::Skipped)))
            .collect::<Vec<_>>(),
        "`never` passes each step `running -> done` with `gate_outcome = 'skipped'`"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);
}

/// MOD-135 M1 S9 (PRD D1): auto mode never closes an item. An auto run with no hard gate walks to
/// `done`, and its item stays `open` with no resolution: it waits at the `close-out` row, which
/// names that run, for a person's close-out.
pub(super) async fn auto_mode_stops_at_the_close_out_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Always, |phase| phase.gate_hard = false).await;

    let (run, rest) = start_in(&orch, ids::HTUI_FEAT_3, RunMode::Auto).await;
    assert_eq!(rest.run, RunStatus::Done, "the auto run walks to `done`");

    let item = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (item.status, item.resolution, item.closed_at),
        (Status::Open, None, None),
        "auto mode never closes the item"
    );
    let candidates = orch
        .store()
        .waiting_candidates(&Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        })
        .await
        .expect("MemStore never fails a read");
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.item.id == ids::HTUI_FEAT_3)
        .expect("the finished item is a waiting candidate");
    assert_eq!(
        candidate.close_out.map(|close_out| close_out.run),
        Some(run),
        "the close-out row names the auto run"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);
}

/// ANA-2 §12 criterion 23, second half (MOD-12 D10): an auto run still parks at every hard gate,
/// and only there; its soft steps are skipped and its hard ones approved by the human.
pub(super) async fn auto_mode_parks_at_a_hard_gate<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Always, |_| {}).await;

    let (run, mut rest) = start_in(&orch, ids::HTUI_FEAT_3, RunMode::Auto).await;
    let snapshot = snapshot_of(&orch, run).await;
    let hard: Vec<i32> = snapshot
        .phases
        .iter()
        .filter(|phase| phase.gate_hard)
        .map(|phase| phase.position)
        .collect();
    assert!(!hard.is_empty(), "the seeded graph keeps a hard phase");
    for phase in &snapshot.phases {
        let expected = if phase.gate_hard {
            Gate::Always
        } else {
            Gate::Never
        };
        assert_eq!(
            phase.gate_effective, expected,
            "`{}` (gate_hard = {}) under auto mode",
            phase.name, phase.gate_hard
        );
    }

    let mut parked = Vec::new();
    while rest.run == RunStatus::AwaitingApproval {
        assert!(
            parked.len() < snapshot.phases.len(),
            "the walk parked more often than it has phases: {parked:?}"
        );
        let (step, next) = answer(&orch, run, GateAnswer::Approved).await;
        parked.push(step.position);
        rest = next;
    }
    assert_eq!(
        parked, hard,
        "the walk parked at the hard gates and nowhere else"
    );
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 4, "one step per position, no retry");
    for step in &steps {
        let outcome = if hard.contains(&step.position) {
            GateOutcome::Approved
        } else {
            GateOutcome::Skipped
        };
        assert_eq!(
            (step.status, step.gate_outcome),
            (StepStatus::Done, Some(outcome)),
            "`{}` at position {}",
            step.phase_name,
            step.position
        );
    }
}

/// ANA-2 §12 criterion 24 (MOD-12 D10): a manual run of the same soft-gated graph keeps every
/// gate — the snapshot says `always`, and the walk parks at position 0 and then at 1.
/// Criterion 24 holds by construction past this case: no `UPDATE` writes `run.mode` (only the
/// run's insert does), and the walk reads only its snapshot's `gate_effective`.
pub(super) async fn a_manual_snapshot_keeps_its_gates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Always, |phase| phase.gate_hard = false).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "a manual run parks at its first `always` gate"
    );
    assert_eq!(run_of(&orch, run).await.mode, RunMode::Manual);

    let snapshot = snapshot_of(&orch, run).await;
    assert_eq!(snapshot.mode, RunMode::Manual);
    for phase in &snapshot.phases {
        assert_eq!(
            (phase.gate_hard, phase.gate_effective),
            (false, Gate::Always),
            "`{}`: a manual snapshot never downgrades",
            phase.name
        );
    }

    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the next soft gate parks too: no gate was skipped"
    );
}

// -- MOD-12 milestone 2: the spend guard's walk and session halves (plan D5, D6) -----------------

/// Opens the demo box's queue batch as the runner's resume does (MOD-12 D2).
///
/// # Panics
/// When the demo box refuses a batch, which means the fixture moved.
pub(super) async fn open_batch<O: Orchestrate>(orch: &O) -> BatchId {
    let user = orch
        .store()
        .this_user()
        .expect("the demo fixture seeds exactly one `app_user`");
    orch.store()
        .open_batch(ids::BOX, user, orch.clock().now())
        .await
        .expect("the demo box opens a batch")
        .id
}

/// `Engine::enqueue_in_batch` then `Engine::claim`, the runner's two calls, unwrapped to the run
/// and its rest.
///
/// # Panics
/// When either is refused, which every caller of this helper expects not to be.
pub(super) async fn run_in_batch<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    batch: BatchId,
) -> (RunId, Rest) {
    let run = orch
        .enqueue_in_batch(item, batch, None)
        .await
        .expect("the batch is open and the item startable");
    let outcome = orch.claim(run).await.expect("the box admits the run");
    let CommandOutcome::Started { run: started, rest } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(started, run, "the claim walked the run it was handed");
    (run, rest)
}

/// Merges `key = micros` into the settings of `item`'s project, keeping every other key:
/// `set_project_settings` replaces the whole blob (blueprint H-9).
pub(super) async fn plant_setting<O: Orchestrate>(orch: &O, item: ItemId, key: &str, micros: i64) {
    let project = item_of(orch, item).await.project_id;
    let mut settings = orch
        .store()
        .project_settings(project)
        .await
        .expect("MemStore never fails a read")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings[key] = serde_json::json!(micros);
    orch.store().set_project_settings(project, settings);
}

/// A fresh `open` ANA item on the HTUI project (`research`, then the hard `verdict`), declaring
/// nothing: the demo project has no repo, so no two of its runs overlap.
///
/// # Panics
/// When the mint is refused, which means the fixture moved.
pub(super) async fn mint_ana<O: Orchestrate>(orch: &O, title: &str) -> ItemId {
    let user = orch
        .store()
        .this_user()
        .expect("the demo fixture seeds exactly one `app_user`");
    orch.store()
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_ANA,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: user,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the ANA kind mints on the HTUI project")
        .id
}

/// `batch`'s spend as the store computes it (plan D1).
pub(super) async fn spend_of<O: Orchestrate>(orch: &O, batch: BatchId) -> Option<i64> {
    orch.store()
        .batch_spend(batch)
        .await
        .expect("MemStore never fails a read")
}

/// `ANA-2` admitted under a fresh batch, its `research` costing 600: the auto run skips research's
/// soft gate and parks at `verdict`'s hard one, leaving the batch at 600.
pub(super) async fn a_batch_that_spent_600<O: Orchestrate>(orch: &O) -> (BatchId, RunId) {
    let batch = open_batch(orch).await;
    orch.script(
        "research",
        1,
        ScriptedStep::done_costing("the research", 600),
    );
    let (run, rest) = run_in_batch(orch, ids::HTUI_ANA_2, batch).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(1), None),
        "auto skips `research`'s soft gate and parks at `verdict`'s hard one"
    );
    assert_eq!(spend_of(orch, batch).await, Some(600));
    (batch, run)
}

/// MOD-12 M2 D5: a batch at its project's `per_token_cap_batch` starts no new attempt. The walk
/// refuses the second run's first phase with rule 6, so it takes `refuse_no_candidate`'s path:
/// the run fails `no_candidate_agent`, no step row is written, and the item is `blocked` with a
/// note naming the batch, an escalation for M3 with no new state.
pub(super) async fn a_batch_at_its_cap_starts_no_attempt<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (batch, first) = a_batch_that_spent_600(&orch).await;

    plant_setting(&orch, ids::HTUI_ANA_2, "per_token_cap_batch", 500).await;
    let second = mint_ana(&orch, "a second question").await;
    let (run, rest) = run_in_batch(&orch, second, batch).await;
    let cause = "batch cap reached (600 of 500 micros)";
    assert_eq!((rest.run, rest.position), (RunStatus::Failed, Some(0)));
    let Some(RunFailure::NoCandidateAgent { phase, detail }) = &rest.failure else {
        panic!("a `no_candidate_agent` refusal, not {:?}", rest.failure);
    };
    assert_eq!(phase, "research");
    assert!(detail.contains(cause), "the walk names the batch: {detail}");
    assert!(
        steps_of(&orch, run).await.is_empty(),
        "stage 1 refuses before a step row exists"
    );
    assert_eq!(item_of(&orch, second).await.status, Status::Blocked);
    let notes = notes_of(&orch, second).await;
    assert!(
        notes.iter().any(|note| note.contains(cause)),
        "a refusal a human can read: {notes:?}"
    );
    assert_eq!(
        run_of(&orch, first).await.status,
        RunStatus::AwaitingApproval,
        "the run that spent the batch is left parked"
    );
    assert_eq!(
        spend_of(&orch, batch).await,
        Some(600),
        "the refusal spent nothing"
    );
}

/// MOD-12 M2 D6, D7 (PRD metric "batch spend overshoot", Mem half): a batch run's session is
/// allowed what the batch had left when it started. `verdict` (ungated here, so the breach fails
/// the step instead of parking it) is handed the 400 `research` left of the 1 000 cap, spends 600,
/// and is cut with a failure naming the batch; the overshoot is that one attempt, and the retry
/// meets the walk's rule 6.
pub(super) async fn a_batch_run_session_is_capped_at_the_batch_remainder<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "verdict" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    // Planted before the run is enqueued: the snapshot freezes it (plan D2).
    plant_setting(&orch, ids::HTUI_ANA_2, "per_token_cap_batch", 1_000).await;
    let batch = open_batch(&orch).await;
    orch.script(
        "research",
        1,
        ScriptedStep::done_costing("the research", 600),
    );
    orch.script("verdict", 1, ScriptedStep::done_costing("the verdict", 600));

    let (run, rest) = run_in_batch(&orch, ids::HTUI_ANA_2, batch).await;
    assert_eq!(
        spec_of(&orch, &session("research", 0)).budget_micros,
        Some(1_000),
        "nothing spent yet: the whole batch cap"
    );
    assert_eq!(
        spec_of(&orch, &session("verdict", 0)).budget_micros,
        Some(400),
        "what `research` left of the batch"
    );
    let verdict = step_at(&orch, run, 1, 1).await;
    assert_eq!(verdict.status, StepStatus::Failed, "the recorder cut it");
    let breached = format!("cap breached (batch {batch})");
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        notes.contains(&format!("step `verdict` attempt 1: {breached}")),
        "the failure names the batch: {notes:?}"
    );
    assert_eq!(
        spend_of(&orch, batch).await,
        Some(1_200),
        "the overshoot is the one attempt in flight"
    );

    // The retry's stage 1 sees the batch over its cap and refuses (rule 6).
    assert_eq!((rest.run, rest.position), (RunStatus::Failed, Some(1)));
    let Some(RunFailure::NoCandidateAgent { phase, detail }) = &rest.failure else {
        panic!("a `no_candidate_agent` refusal, not {:?}", rest.failure);
    };
    assert_eq!(phase, "verdict");
    assert!(
        detail.contains("batch cap reached (1200 of 1000 micros)"),
        "{detail}"
    );
    assert_eq!(
        without_capture(steps_of(&orch, run).await).len(),
        2,
        "no second `verdict` attempt was written"
    );
}

/// MOD-12 M2 D5, D6: a manual run is in no batch, so it reads no batch figure. Its project's
/// `per_token_cap_batch` is 0 and the box's batch has spent 600, and still the manual run walks to
/// its first gate, its session gets no cap at all, and its own 600 is not the batch's.
pub(super) async fn a_manual_run_ignores_batch_figures<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (batch, _) = a_batch_that_spent_600(&orch).await;
    plant_setting(&orch, ids::HTUI_ANA_2, "per_token_cap_batch", 0).await;

    let manual = mint_ana(&orch, "a manual question").await;
    let (run, rest) = start(&orch, manual).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "a manual run walks to its first gate: no batch rule refused it"
    );
    assert_eq!(
        orch.store()
            .run_batch_spend(run)
            .await
            .expect("MemStore never fails a read"),
        None,
        "a manual run is in no batch"
    );
    assert_eq!(
        spec_of(&orch, &session("research", 0)).budget_micros,
        None,
        "no run cap and no batch: no cap at all"
    );
    let research = step_at(&orch, run, 0, 1).await;
    assert_eq!(research.status, StepStatus::AwaitingApproval);
    assert!(
        !notes_of(&orch, manual)
            .await
            .iter()
            .any(|note| note.contains("cap breached")),
        "nothing was cut"
    );
    assert_eq!(
        spend_of(&orch, batch).await,
        Some(600),
        "the manual run's spend is not the batch's"
    );
}

/// MOD-12 M2 D6 (the per-step reading of `per_token_cap_run`, fixed): `plan`'s allowance is the
/// 1 000 cap less the 600 `prd` spent, so its 500 breaches it. Before D6 each session had the
/// whole 1 000 and `plan` passed.
pub(super) async fn the_run_cap_spans_steps<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    plant_setting(&orch, ids::HTUI_FEAT_3, "per_token_cap_run", 1_000).await;
    orch.script("prd", 1, ScriptedStep::done_costing("the prd", 600));
    orch.script("plan", 1, ScriptedStep::done_costing("the plan", 500));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        spec_of(&orch, &session("prd", 0)).budget_micros,
        Some(1_000)
    );
    assert_eq!(
        spec_of(&orch, &session("plan", 0)).budget_micros,
        Some(400),
        "the cap less what `prd` spent"
    );
    assert_eq!(step_at(&orch, run, 0, 1).await.status, StepStatus::Done);
    assert_eq!(step_at(&orch, run, 1, 1).await.status, StepStatus::Failed);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.contains(&"step `plan` attempt 1: cap breached".to_owned()),
        "the run's own cap: no batch named: {notes:?}"
    );
    assert_eq!((rest.run, rest.position), (RunStatus::Failed, Some(1)));
    let Some(RunFailure::NoCandidateAgent { phase, detail }) = &rest.failure else {
        panic!("a `no_candidate_agent` refusal, not {:?}", rest.failure);
    };
    assert_eq!(phase, "plan");
    assert!(
        detail.contains("quota: cap reached (1100 of 1000 micros)"),
        "the retry's stage 1 sees the run over its cap: {detail}"
    );
}

/// MOD-12 M2 D6 (review R1, M1): a session's run term is the run's snapshotted
/// `per_token_cap_run`, the figure the walk's rule 2 reads. The run starts under a 10 000 cap,
/// `prd` spends 2 000 and parks at its gate, and the live cap is then lowered to 1 000 (as
/// Settings > Queue would). The walk admits `plan` (2 000 of 10 000), so its session is handed
/// the snapshot's remainder, 8 000, and is not cut: a live term would have handed it 0 and cut it
/// at its first costed row, on every retry.
pub(super) async fn a_lowered_live_run_cap_does_not_cut_a_snapshotted_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    // Planted before the run starts: the snapshot freezes it (plan D2).
    plant_setting(&orch, ids::HTUI_FEAT_3, "per_token_cap_run", 10_000).await;
    orch.script("prd", 1, ScriptedStep::done_costing("the prd", 2_000));
    orch.script("plan", 1, ScriptedStep::done_costing("the plan", 500));

    let (run, parked) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (parked.run, parked.position, parked.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "`prd` parks at its gate"
    );
    assert_eq!(
        spec_of(&orch, &session("prd", 0)).budget_micros,
        Some(10_000)
    );

    // The live cap is lowered below what the run has already spent; the snapshot keeps 10 000.
    plant_setting(&orch, ids::HTUI_FEAT_3, "per_token_cap_run", 1_000).await;
    let rest = approve(&orch, run, 1).await;

    assert_eq!(
        spec_of(&orch, &session("plan", 0)).budget_micros,
        Some(8_000),
        "the snapshot's cap less what `prd` spent, not the live cap's floor of 0"
    );
    assert_eq!(
        step_at(&orch, run, 1, 1).await.status,
        StepStatus::Done,
        "`plan` spent 500 of its 8 000 and was not cut"
    );
    assert!(
        !notes_of(&orch, ids::HTUI_FEAT_3)
            .await
            .iter()
            .any(|note| note.contains("cap breached")),
        "nothing was cut"
    );
    assert_eq!(rest.failure, None, "the run walked on: {rest:?}");
}

// -- MOD-138 M1 T5: pinned resume (plan D5) ---------------------------------------------------------

/// The `v` the run's stored snapshot carries, as written (never lifted).
///
/// # Panics
/// When the run carries no snapshot, or one that does not decode.
pub(super) async fn stored_v<O: Orchestrate>(orch: &O, run: RunId) -> u32 {
    let blob = run_of(orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    serde_json::from_value::<GraphSnapshot>(blob)
        .expect("the engine wrote a `GraphSnapshot`")
        .v
}

/// Adds an `asks_you` edge `from → to` to `item`'s live graph through `replace_graph`: a back
/// edge the validator accepts (MOD-138 D9). M1's resolve refused it (D6(c)); M2's resolves it (D10).
///
/// # Panics
/// When the item resolves to no graph, a phase is missing, or `replace_graph` refuses the body.
pub(super) async fn add_asks_you<O: Orchestrate>(orch: &O, item: ItemId, from: &str, to: &str) {
    let graph = orch
        .store()
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph")
        .graph
        .id;
    let mut body = orch
        .store()
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("the item's graph is there");
    let id = |name: &str| {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .map(|node| node.phase.id)
            .unwrap_or_else(|| panic!("the graph has a `{name}` phase"))
    };
    let (from, to) = (id(from), id(to));
    body.edges.push(StepGraphEdge {
        id: EdgeId::new(),
        graph_id: graph,
        from,
        to,
        kind: EdgeKind::AsksYou,
        predicate: None,
        loop_limit: None,
    });
    let outcome = orch
        .store()
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes a back `asks_you` edge");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// `(position, attempt, status)` of every step of the run.
pub(super) async fn step_shape<O: Orchestrate>(
    orch: &O,
    run: RunId,
) -> Vec<(i32, i32, StepStatus)> {
    steps_of(orch, run)
        .await
        .iter()
        .map(|step| (step.position, step.attempt, step.status))
        .collect()
}

/// MOD-138 D5, the v2 twin of `topology_mismatch_parks_on_resume`: a v2 run is pinned, so the
/// same live edit under the same mid-walk run is not read at all. `resume` walks on and creates
/// position 1, and no `topology mismatch` note is written.
pub(super) async fn a_v2_run_walks_on_after_a_live_edit<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        stored_v(&orch, run).await,
        GraphSnapshot::V,
        "a new run is v2"
    );
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;

    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("a v2 run never compares against the live graph: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk ran position 1 and parked at its gate"
    );
    assert_eq!(
        step_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
        ]
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        !notes.iter().any(|body| body.contains("topology mismatch")),
        "{notes:?}"
    );
}

/// MOD-138 D5, the v2 twin of `a_topology_mismatch_parks_a_running_run`: the adopter's resume of
/// a crashed v2 run whose live graph moved walks its snapshot on, and the run is not parked.
pub(super) async fn a_running_v2_run_walks_on_after_a_live_edit<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    assert_eq!(stored_v(&orch, run).await, GraphSnapshot::V);

    let other = orch.restarted();
    set_input_kinds(&other, ids::HTUI_FEAT_3, 0, &["spec"]).await;
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );

    let resumed = other.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("a v2 run walks its snapshot: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "every phase is `never`, so the snapshot walks to the end"
    );
    assert_eq!(run_of(&other, run).await.status, RunStatus::Done);
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    assert!(
        !notes.iter().any(|body| body.contains("topology mismatch")),
        "{notes:?}"
    );
}

/// MOD-138 D5, the v2 twin of `a_handed_back_run_on_a_changed_graph_parks_with_the_topology_note`:
/// the frontier merge still happens first, and then the v2 run walks on to `plan`'s gate with no
/// topology note.
pub(super) async fn a_handed_back_v2_run_on_a_changed_graph_walks_on<H: CaseHarness>(harness: &H) {
    let a = harness.fresh();
    let run = parked_at_prd(&a).await;
    assert_eq!(stored_v(&a, run).await, GraphSnapshot::V);
    a.set_tails(Tails::HandBack);
    let rest = act(&a, run, Act::Approve).await;
    assert_handed_back(&a, run, &rest).await;
    insert_verify_phase(&a, ids::HTUI_FEAT_3).await;

    let b = a.restarted();
    let resumed = adopted(&b, run).await;
    let Resume::Walked(rest) = resumed else {
        panic!("a v2 run never compares against the live graph: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the adopter walked to `plan`'s gate"
    );
    let notes = notes_of(&b, ids::HTUI_FEAT_3).await;
    assert!(
        !notes
            .iter()
            .any(|body| body.starts_with("topology mismatch")),
        "{notes:?}"
    );
    let prd = step_at(&b, run, 0, 1).await;
    assert_eq!(
        b.isolator().reconciles(),
        [(prd.id, Vec::new())],
        "F-24: the frontier merge happened"
    );
}

/// MOD-138 D5: a v2 snapshot edited after it was frozen no longer hashes to its own `topology`.
/// `resume` parks the run (run and item `awaiting_approval`), gives the lease back, writes one
/// `snapshot tampered` note naming both digests and walks nothing; no sweep adopts the run again.
pub(super) async fn a_tampered_v2_snapshot_parks_with_both_digests<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    let mut blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    let stored_topology = blob["topology"]
        .as_str()
        .expect("a snapshot carries its topology")
        .to_owned();
    blob["phases"][0]["input_kinds"] = serde_json::json!(["spec"]);
    assert!(orch.store().set_run_snapshot(run, blob), "the run exists");
    let before = step_shape(&orch, run).await;

    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::SnapshotTampered {
        stored,
        recomputed,
        rest,
    } = resumed
    else {
        panic!("the snapshot no longer hashes to its own topology: {resumed:?}");
    };
    assert_eq!(stored, stored_topology);
    assert_ne!(
        stored, recomputed,
        "two digests, and they are not the same one"
    );
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "parked where it was"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.lease_expires_at,
        Some(orch.clock().now()),
        "the lease `resume` took is given back"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "the item reads its parked run (MOD-144)"
    );
    assert_eq!(
        step_shape(&orch, run).await,
        before,
        "the walk is not advanced"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    let tampered: Vec<_> = notes
        .iter()
        .filter(|body| body.starts_with("snapshot tampered"))
        .collect();
    assert_eq!(tampered.len(), 1, "{notes:?}");
    assert!(
        tampered[0].contains(&stored) && tampered[0].contains(&recomputed),
        "the note names both digests: {}",
        tampered[0]
    );
    assert!(
        !notes.iter().any(|body| body.contains("topology mismatch")),
        "the live graph was never compared: {notes:?}"
    );
    assert_eq!(
        orch.restarted().sweep().await.expect("the sweep runs"),
        [],
        "no sweep adopts the parked run"
    );
}

/// MOD-138 D5 as amended by blueprint A6 and M2 D11: a v1 run whose live graph gained a
/// non-default edge. M1 refused that live graph (D6(c)); M2 resolves it (D10), and a v1 run walks
/// the lift of its phases either way, so it is compared on the v1 phase-only digest; its phases
/// did not change, so `resume` walks on to `plan`'s gate and writes no topology note.
pub(super) async fn a_v1_run_whose_live_graph_gained_a_non_default_edge_walks_on<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    rewrite_as_v1(orch.store(), run).await;
    assert_eq!(stored_v(&orch, run).await, GraphSnapshot::V1);
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    add_asks_you(&orch, ids::HTUI_FEAT_3, "review", "plan").await;

    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("a refused live graph whose phases did not move is walked: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk ran position 1 and parked at its gate"
    );
    assert_eq!(
        step_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
        ],
        "the walk advanced"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        !notes
            .iter()
            .any(|body| body.starts_with("topology mismatch")
                || body.starts_with("live graph not comparable")),
        "{notes:?}"
    );
}

/// MOD-138 D5 as amended by blueprint A6 and M2 D11: a v1 run on a live graph with an added
/// `asks_you` edge (refused by M1, resolved since M2) whose phases also moved (`prd`'s
/// `input_kinds`) parks with the topology note. Both digests are v1 phase-only ones: `snapshot`
/// is the run's stored v1 `topology`, and `live` the live phases' digest, never a `not runnable`
/// sentence.
pub(super) async fn a_v1_run_on_a_refused_graph_whose_phases_changed_parks<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    rewrite_as_v1(orch.store(), run).await;
    let stored_topology = run_of(&orch, run).await.graph_snapshot.expect("a snapshot")["topology"]
        .as_str()
        .expect("a snapshot carries its topology")
        .to_owned();
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    add_asks_you(&orch, ids::HTUI_FEAT_3, "review", "plan").await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;
    let before = step_shape(&orch, run).await;

    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::TopologyChanged {
        snapshot,
        live,
        rest,
    } = resumed
    else {
        panic!("the live phases moved, so the v1 digests differ: {resumed:?}");
    };
    assert_eq!(
        snapshot, stored_topology,
        "the v1 digest of the run's own phases"
    );
    assert!(
        live.starts_with("sha256:"),
        "a digest, not a refusal: {live}"
    );
    assert_ne!(snapshot, live, "two digests, and they are not the same one");
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1))
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "the item reads its parked run (MOD-144)"
    );
    assert_eq!(
        step_shape(&orch, run).await,
        before,
        "the walk is not advanced"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        notes
            .iter()
            .filter(|body| body.starts_with("topology mismatch")
                && body.contains(&snapshot)
                && body.contains(&live))
            .count(),
        1,
        "{notes:?}"
    );
}
