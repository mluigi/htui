//! MOD-4 M4 stage-1 walk and three candidates; M5 overlap and the engine's lease.

use super::*;

// -- milestone 4: stage 1 is `R-AGT-8`'s walk (plan D60–D62, D67) --------------------------------

/// Latches an ANA-4 §7 quota document with `status` onto `agent`'s `agent_box` row on the fixture
/// box, creating the row first: `set_agent_box_quota` is the column's only writer and refuses a
/// row that is not there (`crates/htui-core/src/store/traits.rs:295-305`).
///
/// # Panics
/// When either write is refused, which means the fixture moved under the case.
pub(super) async fn latch_quota<O: Orchestrate>(orch: &O, agent: AgentId, status: &str) {
    let now = orch.clock().now();
    orch.store()
        .upsert_agent_box(&AgentBox {
            agent_id: agent,
            box_id: ids::BOX,
            enabled: true,
            version: None,
            path: None,
            probed_at: None,
            quota: None,
            quota_at: None,
            updated_at: now,
            probe: None,
        })
        .await
        .expect("the fixture box takes an `agent_box` row");
    let quota = Quota {
        source: QuotaSource::AcpMetaRateLimit,
        billing: Billing::Subscription,
        status: Some(status.to_owned()),
        exhausted: false,
        windows: Vec::new(),
        spend: Spend::default(),
        observed_at: now,
    };
    orch.store()
        .set_agent_box_quota(agent, ids::BOX, quota.to_value(), now)
        .await
        .expect("the row was just written");
}

/// The item's notes that record a stage-1 substitution (plan D60), by their fixed opening.
pub(super) async fn substitution_notes<O: Orchestrate>(orch: &O, item: ItemId) -> Vec<String> {
    notes_of(orch, item)
        .await
        .into_iter()
        .filter(|body| body.starts_with("stage 1 at "))
        .collect()
}

/// The section names of a step's seq-0 `prompt` event, as `Recorder::record_prompt` stored them.
///
/// # Panics
/// When the step recorded no session, which is what the caller is asserting it did.
pub(super) async fn prompt_sections<O: Orchestrate>(orch: &O, step: StepId) -> Vec<String> {
    let events = orch
        .store()
        .step_events(step)
        .await
        .expect("MemStore never fails a read")
        .expect("the step recorded its session");
    let prompt = events
        .iter()
        .find(|event| event.seq == 0)
        .expect("seq 0 is the prompt");
    prompt.payload["sections"]
        .as_array()
        .expect("the prompt payload carries its sections")
        .iter()
        .filter_map(|section| section["name"].as_str().map(str::to_owned))
        .collect()
}

/// The scrubbed text of a step's seq-0 `prompt` event.
///
/// # Panics
/// When the step recorded no session, which is what the caller is asserting it did.
pub(super) async fn prompt_text<O: Orchestrate>(orch: &O, step: StepId) -> String {
    let events = orch
        .store()
        .step_events(step)
        .await
        .expect("MemStore never fails a read")
        .expect("the step recorded its session");
    events
        .iter()
        .find(|event| event.seq == 0)
        .expect("seq 0 is the prompt")
        .payload["text"]
        .as_str()
        .expect("the prompt payload carries its text")
        .to_owned()
}

/// Plan D61 through the walk that reads it (plan D60): PRD D3's `allowed_warning` is a quota
/// status stage 1 **selects**, so the only candidate runs and parks at its gate with no
/// substitution to report. `exhausted`, a full window and every other status still skip; the
/// next case pins one of them.
pub(super) async fn allowed_warning_candidate_is_selected<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    latch_quota(&orch, ids::AGENT_CLAUDE, "allowed_warning").await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "`allowed_warning` is selectable, so `prd` ran and parked at its `always` gate"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(
        (steps[0].agent_id, steps[0].status),
        (Some(ids::AGENT_CLAUDE), StepStatus::AwaitingApproval)
    );
    assert_eq!(
        substitution_notes(&orch, ids::HTUI_FEAT_3).await,
        Vec::<String>::new(),
        "nothing was skipped, so nothing was substituted"
    );
}

/// Plan D60: the walk skips a `rejected` first candidate and the selector takes the next one — and
/// the substitution is never silent (`R-ORCH-10`): one `item_note` names the skipped row, its
/// reason, and the row that ran instead.
pub(super) async fn a_skipped_candidate_falls_through_to_the_next<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.with_candidates(
        "prd",
        vec![
            (ids::AGENT_CLAUDE, "sonnet"),
            (ids::AGENT_AGY, "gemini-3.7-flash-high"),
        ],
    );
    latch_quota(&orch, ids::AGENT_CLAUDE, "rejected").await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(
        (steps[0].agent_id, steps[0].model.as_deref()),
        (Some(ids::AGENT_AGY), Some("gemini-3.7-flash-high")),
        "the second candidate ran"
    );
    assert_eq!(
        substitution_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "stage 1 at `prd` attempt 1 (candidate 0): skipped claude (quota: status rejected); \
          chose agy/gemini-3.7-flash-high"
        ],
        "exactly one note, naming both rows (plan D60)"
    );
}

/// Plan D62, rung 4 at `StartRun`: `graph::resolve` finds no candidate, so no run row is created —
/// and the refusal is not invisible (invariant 7): the item moves `open -> blocked` and carries a
/// note naming the phase before the error is returned.
pub(super) async fn no_candidate_agent_blocks_the_item<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.with_candidates("prd", Vec::new());
    let runs_before = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();

    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("rung 4 refuses before a run row exists");
    assert!(
        matches!(
            &refused,
            EngineError::Resolve(crate::graph::ResolveError::NoCandidate { phase }) if phase == "prd"
        ),
        "{refused}"
    );
    assert_eq!(
        orch.store()
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "no run row was created"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "no_candidate_agent: phase `prd`"),
        "the rung-4 note has no detail suffix: {notes:?}"
    );
}

/// ANA-2 §12 criterion 14 (`docs/ANA-2.md:2121-2122`), its capability half (MOD-7 milestone 3,
/// D86): an item requiring tags the box has neither probed nor declared is refused at `StartRun`
/// with no `run` row, the item `blocked` and one note whose body is exactly the missing tags,
/// written on this box; `Unblock` reopens it, and once the box declares the tags `StartRun` walks.
pub(super) async fn a_capability_refusal_writes_no_run_and_unblock_reopens<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    require_tags(&orch, ids::HTUI_FEAT_3, &["rust", "vulkan", "docker"]).await;
    let runs_before = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();
    let notes_before = orch
        .store()
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();

    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("the demo box has neither `docker` nor `vulkan`");
    assert!(
        matches!(
            &refused,
            EngineError::MissingTags { item, run: None, missing }
                if *item == ids::HTUI_FEAT_3 && missing == &["docker", "vulkan"]
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        format!("item {}: missing tags: docker, vulkan", ids::HTUI_FEAT_3)
    );
    assert_eq!(
        orch.store()
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        runs_before,
        "a queue-time refusal writes no run row (ANA-2 §4.10)"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = orch
        .store()
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    let added = &notes[notes_before..];
    assert_eq!(added.len(), 1, "exactly one note: {added:?}");
    assert_eq!(added[0].body, "missing tags: docker, vulkan");
    assert_eq!(added[0].box_id, Some(ids::BOX), "the note names the box");
    assert_eq!(added[0].via_step_id, None, "no step exists");

    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((case, rest), (UnblockCase::Reopen, None));
    assert_eq!(item_of(&orch, ids::HTUI_FEAT_3).await.status, Status::Open);

    declare_tags(&orch, &["docker", "gpu", "vulkan"]).await;
    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "a box with those tags runs the reopened item"
    );
}

/// ANA-2 §4.10's claim-time half (MOD-7 milestone 3, D87; the PRD's "tag check at claim races a
/// re-probe" risk): a run queued behind an overlap while its tag was declared, whose tag is then
/// withdrawn, is failed at its next claim with `missing tags: gpu`, and the check comes before
/// the overlap that still stands. The item is `blocked` with the note, and `Unblock` reopens it.
pub(super) async fn a_capability_refusal_at_claim_fails_the_run_by_name<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    // Blueprint P-5: without a primary repo the resolved scope is empty and never overlaps.
    primary_repo(&orch).await;
    let first = mint_feat(&orch, "Holder", &["src/**"]).await;
    let second = mint_feat(&orch, "Needs a GPU", &["src/**"]).await;
    // `gpu` is declared on the fixture box, so the enqueue passes.
    require_tags(&orch, second, &["gpu"]).await;

    let (holder, rest) = start(&orch, first).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "the holder parks, and a parked run still holds its scope"
    );
    let (run, claim) = start_refused(&orch, second).await;
    assert_eq!(
        claim,
        Claim::Overlaps {
            with: holder,
            rule: OverlapRule::Paths,
        }
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Queued);
    let notes_before = orch
        .store()
        .notes(second)
        .await
        .expect("MemStore never fails a read")
        .len();

    // The re-probe: the box withdraws its declared `gpu` while the run waits in the queue.
    declare_tags(&orch, &[]).await;
    let refused = orch
        .claim(run)
        .await
        .expect_err("the box no longer has `gpu`");
    assert!(
        matches!(
            &refused,
            EngineError::MissingTags { item, run: Some(failed), missing }
                if *item == second && *failed == run && missing == &["gpu"]
        ),
        "the tags, before the overlap that still stands (D81): {refused:?}"
    );

    let failed = run_of(&orch, run).await;
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.failure.as_deref(), Some("missing tags: gpu"));
    assert_eq!(failed.executing_box_id, None, "no box executed it");
    assert_eq!(failed.started_at, None, "the run never started");
    assert_eq!(failed.lease_expires_at, None, "no lease was taken");
    assert!(failed.finished_at.is_some(), "a failed run is finished");
    assert!(
        steps_of(&orch, run).await.is_empty(),
        "nothing walked the failed run"
    );
    assert_eq!(item_of(&orch, second).await.status, Status::Blocked);
    let notes = orch
        .store()
        .notes(second)
        .await
        .expect("MemStore never fails a read");
    let added = &notes[notes_before..];
    assert_eq!(added.len(), 1, "exactly one note: {added:?}");
    assert_eq!(added[0].body, "missing tags: gpu");
    assert_eq!(added[0].box_id, Some(ids::BOX), "the note names the box");
    assert_eq!(
        run_of(&orch, holder).await.status,
        RunStatus::AwaitingApproval,
        "the holder is untouched"
    );

    let (case, rest) = unblock(&orch, second).await;
    assert_eq!(
        (case, rest),
        (UnblockCase::Reopen, None),
        "the failed run is not active, so the item reopens"
    );
}

/// Plan D62, stage 1: the walk skips every candidate for a reason other than the inline-approval
/// interlock, so the run fails `no_candidate_agent` with each skip named, in blueprint H-16's
/// order — the item is `blocked` before the run is failed — and no step row exists.
pub(super) async fn every_candidate_skipped_refuses_the_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    latch_quota(&orch, ids::AGENT_CLAUDE, "rejected").await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    let expected = RunFailure::NoCandidateAgent {
        phase: "prd".to_owned(),
        detail: "claude (quota: status rejected)".to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(0), Some(&expected))
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("no_candidate_agent: phase `prd`; claude (quota: status rejected)")
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "blocked before the run failed (blueprint H-16), or it would read `failed`"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| *body == expected.to_string()),
        "the refusal is a note a human reads: {notes:?}"
    );
    assert!(
        steps_of(&orch, run).await.is_empty(),
        "stage 1 refuses before a step row exists"
    );
}

/// Plan D67 (M3 D32's forward): a `never` phase whose attempt 1 fails its `verify_command` retries,
/// and attempt 2's prompt carries both loop sections — `verify_failure` from attempt 1's
/// `command_run` row, and `previous_diff` from `Isolator::diff` over attempt 1's rows.
///
/// **The phase renders with the `implement` template.** The seeded `prd` body has neither
/// placeholder (`crates/htui-core/src/prompt/defaults.rs:29-44`) and a section with no placeholder
/// is not rendered, so a `prd` prompt could never show them; `implement`'s body has both (`:66-67`).
pub(super) async fn a_second_attempt_carries_verify_failure_and_previous_diff<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
            phase.retry_limit = 1;
            phase.verify_command = Some("cargo test".to_owned());
            phase.template_name = "implement".to_owned();
        }
    })
    .await;
    // A primary repo, so attempt 1 has tree and commit rows for `previous_diff` to be taken over.
    primary_repo(&orch).await;
    let mut report = FakeVerifier::fail(1);
    report.output = "test engine::walks ... FAILED".to_owned();
    orch.verifier().script_report(report);
    orch.isolator().script_diff(Some(DiffBlock {
        range: "fake:base:1..fake:after:1".to_owned(),
        stat: " src/lib.rs | 2 +-".to_owned(),
        diff: "diff --git a/src/lib.rs b/src/lib.rs\n".to_owned(),
    }));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "attempt 2 passed (the verifier has nothing left to fail) and `plan` parked"
    );
    let steps = steps_of(&orch, run).await;
    let first = at(&steps, 0, 1);
    assert_eq!(
        (first.status, first.verify_outcome),
        (StepStatus::Failed, Some(VerifyOutcome::Fail))
    );

    let first_sections = prompt_sections(&orch, first.id).await;
    assert!(
        !first_sections
            .iter()
            .any(|name| name == "verify_failure" || name == "previous_diff"),
        "attempt 1 has nothing to forward: {first_sections:?}"
    );
    let second_sections = prompt_sections(&orch, at(&steps, 0, 2).id).await;
    for name in ["verify_failure", "previous_diff"] {
        assert!(
            second_sections.iter().any(|section| section == name),
            "attempt 2's prompt carries `{name}`: {second_sections:?}"
        );
    }

    // The content, not just the names: attempt 1's exit code and `command_run.output`, and the
    // block `Isolator::diff` answered — over attempt 1's rows and nobody else's.
    let second = prompt_text(&orch, at(&steps, 0, 2).id).await;
    for needle in [
        "exit_code=\"1\"",
        "test engine::walks ... FAILED",
        "range=\"fake:base:1..fake:after:1\"",
        " src/lib.rs | 2 +-",
    ] {
        assert!(
            second.contains(needle),
            "attempt 2's prompt carries `{needle}`:\n{second}"
        );
    }
    let requests = orch.isolator().diff_requests();
    assert_eq!(requests.len(), 1, "one forward, one diff: {requests:?}");
    assert!(
        !requests[0].trees.is_empty() && !requests[0].commits.is_empty(),
        "attempt 1 left rows to diff: {requests:?}"
    );
    assert!(
        requests[0]
            .trees
            .iter()
            .chain(&requests[0].commits)
            .all(|step| *step == first.id),
        "`previous_diff` is taken over attempt 1's rows only: {requests:?}"
    );
}

// -- milestone 4: three candidates, one winner (plan D48-D53, D63, D65, D66) ---------------------

/// Plan D69: names `agy` the project's fan-out judge through the tests-only settings writer.
///
/// `agy` because it is the seeded agent with a model to run: `seeds/agent_agy.json` carries a
/// `default_model`, while `claude` has neither a default model nor a model list, so a `claude`
/// judge would be `judge_unavailable: no model`.
pub(super) async fn set_judge<O: Orchestrate>(orch: &O, item: ItemId) {
    let project = item_of(orch, item).await.project_id;
    let mut settings = orch
        .store()
        .project_settings(project)
        .await
        .expect("MemStore never fails a read")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["judge_agent_id"] = serde_json::json!(ids::AGENT_AGY);
    orch.store().set_project_settings(project, settings);
}

/// `ANA-2` on the `analysis` graph with `research` fanned out three ways under `gate`, and
/// `verdict` ungated so a selected group walks on to `done` (blueprint F-E).
pub(super) async fn fan_research<O: Orchestrate>(orch: &O, gate: Gate, verify: bool) {
    repoint(orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 3;
            phase.gate = gate;
            if verify {
                phase.verify_command = Some("true".to_owned());
            }
        } else {
            phase.gate = Gate::Never;
        }
    })
    .await;
}

/// Each of `research`'s three candidates at `attempt` writes a document naming itself.
pub(super) fn research_candidates<O: Orchestrate>(orch: &O, attempt: i32) {
    for index in 0..3 {
        orch.script_candidate(
            "research",
            attempt,
            index,
            0,
            ScriptedStep::done_with_output(&format!("research by candidate {index}")),
        );
    }
}

/// Both of a judge's calls at `(phase, attempt)` answer `winner`.
pub(super) fn judge_both<O: Orchestrate>(
    orch: &O,
    phase: &str,
    attempt: i32,
    winner: i32,
    reason: &str,
) {
    for call in 0..2 {
        orch.script_candidate(
            &format!("{phase}:judge"),
            attempt,
            -1,
            call,
            ScriptedStep::judge(winner, &[(winner, reason)]),
        );
    }
}

/// The candidates of slot `(position, attempt)`, in `fanout_index` order, as
/// `(fanout_index, status, selected)`.
pub(super) fn slot_of(
    steps: &[RunStep],
    position: i32,
    attempt: i32,
) -> Vec<(i32, StepStatus, Option<bool>)> {
    let mut slot: Vec<_> = steps
        .iter()
        .filter(|step| step.position == position && step.attempt == attempt)
        .filter(|step| step.fanout_index >= 0)
        .map(|step| (step.fanout_index, step.status, step.selected))
        .collect();
    slot.sort_by_key(|(index, _, _)| *index);
    slot
}

/// The judge row of slot `(position, attempt)`, if the walk created one.
pub(super) fn judge_of(steps: &[RunStep], position: i32, attempt: i32) -> Option<&RunStep> {
    steps.iter().find(|step| {
        step.position == position && step.attempt == attempt && step.fanout_index == -1
    })
}

/// The candidate at `(position, attempt, fanout_index)`.
///
/// # Panics
/// When the walk never created it.
pub(super) fn candidate(steps: &[RunStep], position: i32, attempt: i32, index: i32) -> &RunStep {
    steps
        .iter()
        .find(|step| {
            step.position == position && step.attempt == attempt && step.fanout_index == index
        })
        .unwrap_or_else(|| panic!("the walk created ({position},{attempt},{index})"))
}

/// The item notes that D50's park writes, by their fixed opening.
pub(super) async fn selection_parks<O: Orchestrate>(orch: &O, item: ItemId) -> Vec<String> {
    notes_of(orch, item)
        .await
        .into_iter()
        .filter(|body| body.starts_with("fan-out `") && body.contains(" awaits selection: "))
        .collect()
}

/// ANA-2 §12 criterion 8 (`docs/ANA-2.md:2106`): three candidates, a judge, one winner.
///
/// The judge ran as a real step at `fanout_index = -1` named `research:judge`, two sessions under
/// one recorder — the forward prompt at seq 0 and the reversed one as a `follow_up` opening turn 1
/// (plan D52) — and both answered candidate 1, whose reason became its `gate_note`. The losers are
/// `superseded`, every candidate's document survives, and the next phase reads only the winner's.
pub(super) async fn fan_out_three_with_a_judge_selects_one_winner<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "the most thorough");

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Superseded, Some(false)),
            (1, StepStatus::Done, Some(true)),
            (2, StepStatus::Superseded, Some(false)),
        ]
    );
    let judge = judge_of(&steps, 0, 1).expect("the judge is a step");
    assert_eq!(
        (
            judge.phase_name.as_str(),
            judge.status,
            judge.gate_note.as_deref()
        ),
        (
            "research:judge",
            StepStatus::Done,
            Some("the most thorough")
        )
    );
    assert!(judge.prompt_digest.is_some(), "the forward prompt's digest");
    let events = orch
        .store()
        .step_events(judge.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the judge recorded its sessions");
    assert!(
        events
            .iter()
            .any(|event| event.seq == 0 && event.kind == EventKind::Prompt),
        "call 0 is the seq-0 prompt"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::FollowUp)
            .map(|event| event.turn)
            .collect::<Vec<_>>(),
        [1],
        "call 1 is one follow_up, opening turn 1 (plan D52)"
    );

    let heads = orch
        .store()
        .documents(ids::HTUI_ANA_2)
        .await
        .expect("MemStore never fails a read");
    let research: Vec<_> = heads
        .iter()
        .filter(|head| head.kind == "research")
        .filter(|head| {
            steps
                .iter()
                .any(|step| step.position == 0 && Some(step.id) == head.produced_by_step_id)
        })
        .collect();
    assert_eq!(research.len(), 3, "every candidate's document survives");

    let verdict = steps
        .iter()
        .find(|step| step.phase_name == "verdict")
        .expect("the walk went on to `verdict`");
    let text = prompt_text(&orch, verdict.id).await;
    assert!(text.contains("research by candidate 1"), "{text}");
    for loser in ["research by candidate 0", "research by candidate 2"] {
        assert!(
            !text.contains(loser),
            "a loser's document is not an input: {text}"
        );
    }
}

/// Criterion 9's first half (`:2109`): with two or more passing, a `verify_command` failure is
/// eliminated before the judge — it is not in the judge's prompt at all — and the failed
/// candidate itself still settles `done` (plan D48), so it would have been selectable.
pub(super) async fn a_failing_verify_is_eliminated_before_the_judge<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, true).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    for report in [
        FakeVerifier::pass(),
        FakeVerifier::fail(1),
        FakeVerifier::pass(),
    ] {
        orch.verifier().script_report(report);
    }
    judge_both(&orch, "research", 1, 2, "passes and is shorter");

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, run).await;
    let failed = candidate(&steps, 0, 1, 1);
    assert_eq!(
        (failed.status, failed.verify_outcome, failed.selected),
        (
            StepStatus::Superseded,
            Some(VerifyOutcome::Fail),
            Some(false)
        ),
        "the verify outcome is recorded and not applied to the settle (plan D48): the candidate \
         settled `done` and lost, rather than `failed`"
    );
    let judge = judge_of(&steps, 0, 1).expect("two passed, so the judge ran");
    let sections = prompt_sections(&orch, judge.id).await;
    for name in ["judge_candidate:0", "judge_candidate:2"] {
        assert!(
            sections.iter().any(|section| section == name),
            "{sections:?}"
        );
    }
    assert!(
        !sections
            .iter()
            .any(|section| section == "judge_candidate:1"),
        "the verify failure was eliminated: {sections:?}"
    );
    assert_eq!(candidate(&steps, 0, 1, 2).selected, Some(true));
}

/// Criterion 9's second half (`:2110`): exactly one candidate passes, so it wins outright — no
/// judge step is created — and the reason is an `item_note` naming the winner (plan D77).
pub(super) async fn one_passing_candidate_wins_without_a_judge<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, true).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    for report in [
        FakeVerifier::fail(1),
        FakeVerifier::pass(),
        FakeVerifier::fail(2),
    ] {
        orch.verifier().script_report(report);
    }

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, run).await;
    assert!(
        steps.iter().all(|step| step.fanout_index != -1),
        "no judge row (plan D49(4))"
    );
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Superseded, Some(false)),
            (1, StepStatus::Done, Some(true)),
            (2, StepStatus::Superseded, Some(false)),
        ]
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        notes.iter().any(|body| body
            == "fan-out `research` attempt 1: candidate 1 wins as the only candidate whose \
                verify_command did not fail"),
        "the auto-win's reason is not dropped (plan D77): {notes:?}"
    );
}

/// Criterion 10's first half (`:2112`): the two orderings disagree, so the judge fails with the
/// reason as its `gate_note`, every candidate stays as it settled with `selected` NULL, and the
/// run and the item park for a human with `run.failure` NULL (plan D50).
pub(super) async fn judge_orderings_that_disagree_park_for_selection<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate("research:judge", 1, -1, 0, ScriptedStep::judge(0, &[]));
    orch.script_candidate("research:judge", 1, -1, 1, ScriptedStep::judge(2, &[]));

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None)
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, None),
            (1, StepStatus::Done, None),
            (2, StepStatus::Done, None),
        ]
    );
    let judge = judge_of(&steps, 0, 1).expect("the judge ran");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (
            StepStatus::Failed,
            Some("judge_disagreement: forward 0, reversed 2")
        )
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::AwaitingApproval, None)
    );
    assert_eq!(state_of(&orch, ids::HTUI_ANA_2).await, ItemState::NeedsYou);
    assert_eq!(
        selection_parks(&orch, ids::HTUI_ANA_2).await,
        [
            "fan-out `research` attempt 1 awaits selection: judge_disagreement: forward 0, \
             reversed 2; candidates: 0 done (verify none), 1 done (verify none), 2 done (verify \
             none)"
        ]
    );
}

/// Criterion 10's second half (`:2113`): an unparseable verdict parks the group, and
/// `SelectFanout` completes it — the human's pick wins, the failed judge keeps its reason, and the
/// walk goes on to `done`.
pub(super) async fn an_unparseable_verdict_parks_and_select_fanout_completes<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate(
        "research:judge",
        1,
        -1,
        0,
        ScriptedStep::done_with_output("Candidate 2 is clearly the better one."),
    );

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let judge = judge_of(&steps, 0, 1).expect("the judge ran").clone();
    assert_eq!(judge.status, StepStatus::Failed);
    assert_eq!(
        judge.gate_note.as_deref(),
        Some("judge_unparseable: no fenced json block")
    );

    let winner = candidate(&steps, 0, 1, 2).id;
    let outcome = orch
        .dispatch(Command::SelectFanout {
            run,
            position: 0,
            attempt: 1,
            winner,
        })
        .await
        .expect("the parked group is selectable");
    let CommandOutcome::Selected { rest } = outcome else {
        panic!("`SelectFanout` answers `Selected`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Superseded, Some(false)),
            (1, StepStatus::Superseded, Some(false)),
            (2, StepStatus::Done, Some(true)),
        ]
    );
    let after = judge_of(&steps, 0, 1).expect("the judge is still there");
    assert_eq!(
        (after.status, after.gate_note.as_deref()),
        (StepStatus::Failed, judge.gate_note.as_deref()),
        "a judge that already failed is left alone, reason and all"
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "fan-out `research` attempt 1: candidate 2 selected by a human"),
        "the human's pick is a note (plan D77): {notes:?}"
    );
    assert_eq!(state_of(&orch, ids::HTUI_ANA_2).await, ItemState::Done);
}

/// Plan D49(2): an `always` group goes straight to a human — no prefilter verdict, no judge row.
pub(super) async fn a_gated_fan_out_parks_for_human_selection<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Always, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0))
    );
    let steps = steps_of(&orch, run).await;
    assert!(
        judge_of(&steps, 0, 1).is_none(),
        "a gated group runs no judge"
    );
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, None),
            (1, StepStatus::Done, None),
            (2, StepStatus::Done, None),
        ],
        "no candidate parks; the run does (plan D50)"
    );
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(parks.len(), 1, "{parks:?}");
    assert!(parks[0].contains(" awaits selection: gated; "), "{parks:?}");
}

/// Plan D49(3): an ungated group with no judge configured goes to a human.
pub(super) async fn no_judge_means_human_selection<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert!(judge_of(&steps_of(&orch, run).await, 0, 1).is_none());
    let parks = selection_parks(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(parks.len(), 1, "{parks:?}");
    assert!(
        parks[0].contains(" awaits selection: no judge configured; "),
        "{parks:?}"
    );
}

/// Plan D48: a candidate's failure is its own. Candidate 1 refuses; it lands `failed` with a note
/// naming it, its siblings settle `done`, the judge compares the two, and the run goes on.
pub(super) async fn a_failed_candidate_does_not_fail_its_siblings<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    orch.script_candidate(
        "research",
        1,
        1,
        0,
        ScriptedStep::failing(htui_agent::event::StopReason::Refusal),
    );
    judge_both(&orch, "research", 1, 0, "complete");

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::Done, "the run continues");
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, Some(true)),
            (1, StepStatus::Failed, Some(false)),
            (2, StepStatus::Superseded, Some(false)),
        ],
        "a failed loser keeps `failed` (`store/traits.rs:808`)"
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        notes
            .iter()
            .any(|body| body.starts_with("fan-out candidate 1 of `research` attempt 1: ")),
        "the failure is a note naming the candidate: {notes:?}"
    );
    let judge = judge_of(&steps, 0, 1).expect("two survived, so the judge ran");
    assert!(
        !prompt_sections(&orch, judge.id)
            .await
            .iter()
            .any(|section| section == "judge_candidate:1"),
        "a failed candidate is not in the pool"
    );
}

/// Plan D49(1): a `never` group with no survivor is §4.2's `failed` cell for the whole group — it
/// retries at `attempt + 1` while the budget holds, retiring attempt 1, and then fails the run.
pub(super) async fn a_group_with_no_survivor_retries_then_fails<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        phase.gate = Gate::Never;
        if phase.name == "research" {
            phase.fan_out = 3;
            phase.retry_limit = 1;
        }
    })
    .await;
    for attempt in [1, 2] {
        orch.script(
            "research",
            attempt,
            ScriptedStep::failing(htui_agent::event::StopReason::Refusal),
        );
    }

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    let failure = RunFailure::NoSurvivingCandidate {
        phase: "research".to_owned(),
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(0), Some(&failure))
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("no_surviving_candidate: research")
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Cancelled, None),
            (1, StepStatus::Cancelled, None),
            (2, StepStatus::Cancelled, None),
        ],
        "attempt 1 was retired whole"
    );
    assert_eq!(
        slot_of(&steps, 0, 2),
        [
            (0, StepStatus::Failed, None),
            (1, StepStatus::Failed, None),
            (2, StepStatus::Failed, None),
        ],
        "attempt 2 is a whole group"
    );
    assert_eq!(
        harness_cleanups(&orch),
        1,
        "a terminal run is cleaned up once"
    );
}

/// Plan D66 (ANA-2 `:754-758`): a review rejection of a fanned-out `implement` retires its whole
/// slot — winner, loser and judge — and the next attempt is a new group, judged again.
pub(super) async fn the_review_loop_reruns_a_fanned_out_implement<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        phase.gate = Gate::Never;
        if phase.name == "implement" {
            phase.fan_out = 2;
        }
    })
    .await;
    set_judge(&orch, ids::HTUI_FEAT_3).await;
    for attempt in [1, 2] {
        judge_both(&orch, "implement", attempt, 0, "the smaller change");
    }
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "the error path is untested"),
    );
    orch.script("review", 2, ScriptedStep::review("approve", "good"));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    assert!(
        slot_of(&steps, 2, 1)
            .iter()
            .all(|(_, status, _)| matches!(status, StepStatus::Superseded | StepStatus::Cancelled)),
        "slot (2,1) is retired whole: {:?}",
        slot_of(&steps, 2, 1)
    );
    assert_eq!(
        judge_of(&steps, 2, 1).map(|judge| judge.status),
        Some(StepStatus::Superseded),
        "the first judge is retired with its slot"
    );
    assert_eq!(
        slot_of(&steps, 2, 2),
        [
            (0, StepStatus::Done, Some(true)),
            (1, StepStatus::Superseded, Some(false)),
        ],
        "attempt 2 is a new group"
    );
    assert_eq!(
        judge_of(&steps, 2, 2).map(|judge| judge.status),
        Some(StepStatus::Done),
        "the judge runs again"
    );
}

/// Plan D63: a phase above `max_fan_out` (4) is refused at `StartRun`, before a run row exists.
pub(super) async fn fan_out_above_max_fan_out_is_refused_at_start<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 5;
        }
    })
    .await;
    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("fan_out 5 exceeds max_fan_out 4");
    assert!(
        matches!(
            &refused,
            EngineError::Resolve(crate::graph::ResolveError::FanOutCap { phase, fan_out: 5, max: 4 })
                if phase == "research"
        ),
        "{refused}"
    );
    assert!(
        orch.store()
            .runs(ids::HTUI_ANA_2)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "no run row"
    );
}

/// CLEAN-9 T2: a cap that is not a non-negative integer is refused at `StartRun`, before a run row
/// exists, rather than read as "no cap" and run uncapped.
pub(super) async fn a_malformed_cap_is_refused_at_start<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let project = item_of(&orch, ids::HTUI_ANA_2).await.project_id;
    orch.store()
        .set_project_settings(project, serde_json::json!({ "per_token_cap_run": "x" }));
    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("a string cap is refused");
    assert!(
        matches!(
            &refused,
            EngineError::Resolve(crate::graph::ResolveError::ProjectCaps { cause, .. })
                if cause.key == "per_token_cap_run"
        ),
        "{refused}"
    );
    assert!(
        orch.store()
            .runs(ids::HTUI_ANA_2)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "no run row"
    );
}

/// Plan D63 (OQ-1): `prd 1 + plan 1 + implement 3 + its judge 1 + review 1 = 7` agents against
/// an explicit `max_agents_per_run = 6`, refused at `StartRun` naming both figures.
///
/// The 6 is planted: the default is 8 (`0004_max_agents_per_run_default.sql`), which admits this
/// graph, and ANA-2's original 6 is what refuses it.
pub(super) async fn max_agents_per_run_is_refused_at_start<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.store()
        .set_app_setting("max_agents_per_run", serde_json::json!(6));
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "implement" {
            phase.fan_out = 3;
        }
    })
    .await;
    set_judge(&orch, ids::HTUI_FEAT_3).await;
    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("seven agents exceed six");
    assert!(
        matches!(
            refused,
            EngineError::Resolve(crate::graph::ResolveError::AgentCap { planned: 7, max: 6 })
        ),
        "{refused}"
    );
}

/// Plan D48 under `shared_serialized`: every candidate goes `running` when the group starts, but
/// its `prepare` waits on the per-repo lock until the sibling before it is captured. Its deadline
/// and its verify budget (plan D30) are its own session's, so they count from the moment `prepare`
/// answered — otherwise the last of three 3000 s sessions under a 7200 s deadline would be charged
/// 9000 s, fail `deadline elapsed` or verify `unavailable`, and skew selection towards index 0.
pub(super) async fn a_serialized_sibling_is_not_charged_for_the_ones_before_it<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 3;
            phase.isolation = Some(Isolation::SharedSerialized);
            phase.verify_command = Some("true".to_owned());
        }
        phase.gate = Gate::Never;
    })
    .await;
    orch.store()
        .set_app_setting("step_deadline_seconds", serde_json::json!(7200));
    orch.advance_after_done(TimeDelta::seconds(3000));
    research_candidates(&orch, 1);
    for _ in 0..3 {
        orch.verifier().script_report(FakeVerifier::pass());
    }

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "no judge, so a human selects"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1)
            .into_iter()
            .map(|(index, status, _)| (index, status))
            .collect::<Vec<_>>(),
        [
            (0, StepStatus::Done),
            (1, StepStatus::Done),
            (2, StepStatus::Done),
        ],
        "no sibling pays for the sessions queued ahead of it"
    );
    let notes = notes_of(&orch, ids::HTUI_ANA_2).await;
    assert!(
        !notes.iter().any(|body| body.contains("deadline elapsed")),
        "{notes:?}"
    );
    let budget = Some(std::time::Duration::from_secs(7200 - 3000));
    assert_eq!(
        orch.verifier().remaining(),
        (0..3)
            .map(|index| (candidate(&steps, 0, 1, index).id, budget))
            .collect::<Vec<_>>(),
        "each verify runs under what its own session left of the deadline"
    );
}

// -- MOD-4 milestone 5: overlap reaches the walk, and the engine holds its lease ------------------

/// Sets `item.touched_paths` through the patch writer, so the next `StartRun` resolves it.
///
/// # Panics
/// When the item's version moved under the case.
pub(super) async fn touch<O: Orchestrate>(orch: &O, item: ItemId, paths: &[&str]) {
    let row = item_of(orch, item).await;
    orch.store()
        .update_item(
            item,
            row.version,
            ItemPatch {
                touched_paths: Some(paths.iter().map(|path| (*path).to_owned()).collect()),
                author_id: row.created_by,
                reason: "a conformance case's declared paths".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Sets `item.required_tags` through the patch writer, so the next `StartRun` checks them (MOD-7
/// milestone 3, D97).
///
/// # Panics
/// When the item's version moved under the case.
pub(super) async fn require_tags<O: Orchestrate>(orch: &O, item: ItemId, tags: &[&str]) {
    let row = item_of(orch, item).await;
    orch.store()
        .update_item(
            item,
            row.version,
            ItemPatch {
                required_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                author_id: row.created_by,
                reason: "a conformance case's required tags".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Replaces the demo box's `declared_tags` through `edit_box`, at its current token (MOD-7
/// milestone 3, D86): the same box after a declaration is "a box with those tags".
///
/// # Panics
/// When the box is gone or the edit is stale or refused, which means the fixture moved.
pub(super) async fn declare_tags<O: Orchestrate>(orch: &O, tags: &[&str]) {
    let token = orch
        .store()
        .boxes()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("the fixture holds the demo box")
        .row
        .edit_version;
    let outcome = orch
        .store()
        .edit_box(
            ids::BOX,
            token,
            BoxEdit {
                declared_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the demo box accepts the tags");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the token is current: {outcome:?}"
    );
}

/// A fresh `open` FEAT item on the HTUI project declaring `paths`: criterion 16 needs five
/// startable items and the fixture seeds three (`ANA-2`, `FEAT-3` once freed, `CLEAN-1`).
///
/// # Panics
/// When the mint is refused, which means the fixture moved.
pub(super) async fn mint_feat<O: Orchestrate>(orch: &O, title: &str, paths: &[&str]) -> ItemId {
    let user = orch
        .store()
        .this_user()
        .expect("the demo fixture seeds exactly one `app_user`");
    orch.store()
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: user,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the FEAT kind mints on the HTUI project")
        .id
}

/// `StartRun` that the claim refuses, unwrapped to the queued run and the claim's answer.
///
/// # Panics
/// When the command is not a [`EngineError::ClaimRefused`].
pub(super) async fn start_refused<O: Orchestrate>(orch: &O, item: ItemId) -> (RunId, Claim) {
    let refused = orch
        .dispatch(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("the claim is refused");
    let EngineError::ClaimRefused { run, claim } = refused else {
        panic!("a claim refusal, not {refused}");
    };
    (run, claim)
}

/// ANA-2 §12 criterion 15, first half (`docs/ANA-2.md:2125`, plan D83, D84): two items
/// declaring `src/**` on one repo do not run together. The second `StartRun` is refused with the
/// rule and the holder, the run and its item stay `queued`, and once the holder ends
/// `Engine::claim` walks it.
pub(super) async fn overlapping_touched_paths_serialise<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    touch(&orch, ids::HTUI_FEAT_3, &["src/**"]).await;
    touch(&orch, ids::HTUI_ANA_2, &["src/**"]).await;

    let (first, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "the first run parks at its first gate, and a parked run still holds its scope"
    );

    let (second, claim) = start_refused(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        claim,
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::Paths,
        }
    );
    assert_eq!(run_of(&orch, second).await.status, RunStatus::Queued);
    assert_eq!(
        state_of(&orch, ids::HTUI_ANA_2).await,
        ItemState::Queued,
        "plan D84: a refusal writes nothing"
    );
    assert!(
        steps_of(&orch, second).await.is_empty(),
        "nothing walked the refused run"
    );

    orch.dispatch(Command::CancelRun { run: first })
        .await
        .expect("the holder is cancellable");
    let outcome = orch
        .claim(second)
        .await
        .expect("the holder is gone, so the claim is admitted");
    assert!(
        matches!(outcome, CommandOutcome::Started { run, .. } if run == second),
        "{outcome:?}"
    );
    assert_ne!(run_of(&orch, second).await.status, RunStatus::Queued);
}

/// Criterion 15, second half (`:2125-2126`): the same paths in two repos are two scopes, so
/// both runs are admitted, and each run's `repo_scope` is the repo its item qualified.
pub(super) async fn the_same_paths_in_two_repos_run_concurrently<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let htui = primary_repo(&orch).await;
    let web = RepoId::new();
    orch.store()
        .create_repo(NewRepo {
            id: web,
            project_id: ids::PROJECT_HTUI,
            name: "web".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: Vcs::Git,
        })
        .await
        .expect("the demo project has no `web` repo yet");
    free_feat_3(&orch).await;
    touch(&orch, ids::HTUI_FEAT_3, &["htui:src/**"]).await;
    touch(&orch, ids::HTUI_ANA_2, &["web:src/**"]).await;

    let (first, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let (second, _) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(run_of(&orch, first).await.repo_scope, [htui]);
    assert_eq!(run_of(&orch, second).await.repo_scope, [web]);
}

/// Criterion 15, `:2126-2127`: an item that declares nothing overlaps the whole of its primary repo,
/// so a run on `docs/**` holds it off.
pub(super) async fn an_undeclared_item_holds_its_whole_primary_repo<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    touch(&orch, ids::HTUI_FEAT_3, &["docs/**"]).await;
    touch(&orch, ids::HTUI_ANA_2, &[]).await;

    let (first, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let (_, claim) = start_refused(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        claim,
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::Paths,
        }
    );
}

/// ANA-2 §12 criterion 16 (`:2128-2129`, plan D83): a parked run holds no slot but still holds
/// its scope, and `SlotFull` is decided before overlap — C declares `src/**`, which overlaps the
/// running A, and is refused for the slot, not for A.
///
/// **A and B stand in for two live walks by hand** — both are started, park at their first gate,
/// and their runs are moved `awaiting_approval -> running`. A walk that stays
/// `running` across a `dispatch` does not exist in the fake (every script finishes before its
/// first beat, plan D86), and a `queued` run with a resolved scope has no other constructor on
/// the case's surface. The clock moves a second between starts so `queued_at` orders the runs
/// (blueprint H-5).
pub(super) async fn a_third_run_waits_for_a_slot_and_a_parked_run_still_blocks_overlap<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    let parked = mint_feat(&orch, "P", &["lib/**"]).await;
    let waiting = mint_feat(&orch, "E", &["lib/**"]).await;
    let first = mint_feat(&orch, "A", &["src/**"]).await;
    let second = mint_feat(&orch, "B", &["docs/**"]).await;
    let third = mint_feat(&orch, "C", &["src/**"]).await;

    let (holder, rest) = start(&orch, parked).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    orch.clock().advance(TimeDelta::seconds(1));

    let (_, claim) = start_refused(&orch, waiting).await;
    assert_eq!(
        claim,
        Claim::Overlaps {
            with: holder,
            rule: OverlapRule::Paths,
        },
        "no run is `running`, so the refusal is the parked run's scope and not a slot"
    );

    for item in [first, second] {
        orch.clock().advance(TimeDelta::seconds(1));
        let (run, rest) = start(&orch, item).await;
        assert_eq!(rest.run, RunStatus::AwaitingApproval);
        let now = orch.clock().now();
        assert!(
            orch.store()
                .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
                .await
                .expect("MemStore takes the move"),
            "the run was parked"
        );
    }

    orch.clock().advance(TimeDelta::seconds(1));
    let (queued, claim) = start_refused(&orch, third).await;
    assert_eq!(
        claim,
        Claim::SlotFull {
            running: 2,
            limit: 2,
        },
        "`src/**` overlaps the running A, and the full box is what refuses it"
    );
    assert_eq!(run_of(&orch, queued).await.status, RunStatus::Queued);
}

/// Plan D87: a walk that parks releases its lease (`lease_expires_at = now`), so a process
/// started after this one takes it at once with its answer, and the lease is then the new
/// owner's. Its own park releases it again, which only the owner can (plan D139), and the old
/// owner's refresh touches nothing.
pub(super) async fn a_parked_run_releases_its_lease_and_an_answer_takes_it<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        run_of(&orch, run).await.lease_expires_at,
        Some(orch.clock().now()),
        "the park released the lease"
    );

    let other = orch.restarted();
    assert_ne!(other.owner(), orch.owner(), "a restart is a new owner");
    let (_, rest) = answer(&other, run, GateAnswer::Approved).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the second process walked `plan` and parked at its gate"
    );

    assert_eq!(
        run_of(&orch, run).await.lease_expires_at,
        Some(other.clock().now()),
        "the lease was the second process's: its park released it"
    );
    assert!(
        !orch
            .store()
            .refresh_lease(run, orch.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "and no longer the first's"
    );
}

/// Plan D87 and D108: an answer from another process meets a live lease it does not hold, and is
/// refused **before** its first write — the step is still parked and unanswered.
pub(super) async fn a_live_lease_blocks_an_answer_from_another_process<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let other = orch.restarted();
    assert!(
        orch.store()
            .take_lease(
                run,
                ids::BOX,
                orch.owner(),
                TimeDelta::days(1) + RESTART_GAP
            )
            .await
            .expect("MemStore takes the lease"),
        "the first process takes its released lease back, for a day"
    );
    let parked = steps_of(&orch, run)
        .await
        .into_iter()
        .find(|step| step.status == StepStatus::AwaitingApproval)
        .expect("the walk parked `prd`");

    let refused = other
        .dispatch(Command::AnswerGate {
            run,
            step: parked.id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    let step = steps_of(&orch, run)
        .await
        .into_iter()
        .find(|step| step.id == parked.id)
        .expect("the step is still there");
    assert_eq!(step.status, StepStatus::AwaitingApproval);
    assert_eq!(step.gate_outcome, None, "plan D108: nothing written");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
}

/// MOD-40 plan D1, D2 (ANA-16 C1): a walk suspended between its session and its settle, whose run
/// another process adopted meanwhile, wakes and writes nothing to the step. Its `finish_step` is
/// fenced by the owner it walked under, and so is a recorder built the way the engine builds one.
/// The adopter's row and log stand. The fence reads as a taken lease: the caller gets `LeaseLost`
/// and the isolator releases the run's guards once, as a heartbeat's abandon would.
pub(super) async fn a_suspended_walk_cannot_write_after_adoption<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let (stalled, wake) = orch.suspend_after_done("prd", 1, None);
    let mut walk = Box::pin(orch.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }));
    if let Either::Left(_) =
        futures::future::select(walk.as_mut(), Box::pin(stalled.notified())).await
    {
        panic!("the walk finished instead of suspending");
    }
    let run = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the suspended walk left the run `running`")
        .id;
    let prd = step_at(&orch, run, 0, 1).await;

    let other = orch.restarted();
    assert_eq!(
        other.sweep().await.expect("the sweep adopts"),
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let adopted = step_at(&other, run, 0, 1).await;
    assert_eq!(
        (adopted.status, adopted.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted")),
        "the adopter settled `prd` as interrupted (plan D89)"
    );
    let log = orch
        .store()
        .step_events(prd.id)
        .await
        .expect("MemStore never fails a read");

    wake.notify_one();
    let woke = walk.await;
    assert!(
        matches!(&woke, Err(EngineError::LeaseLost { run: lost }) if *lost == run),
        "{woke:?}"
    );
    assert_eq!(
        orch.isolator().releases(),
        1,
        "the fenced walk's guards are released, once"
    );
    assert_eq!(
        step_at(&other, run, 0, 1).await,
        adopted,
        "the woken settle wrote nothing"
    );
    assert_eq!(
        orch.store()
            .step_events(prd.id)
            .await
            .expect("MemStore never fails a read"),
        log
    );

    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    let mut recorder =
        htui_agent::record::Recorder::new(orch.store(), &scrubber, prd.id, false, None)
            .with_fence(StepFence::Lease(orch.owner()));
    let refused = recorder
        .record_prompt("woken", serde_json::json!([]), orch.clock().now())
        .await;
    assert!(
        matches!(&refused, Err(htui_agent::record::RecordError::Store(
            StoreError::Fenced { step })) if *step == prd.id),
        "{refused:?}"
    );
    assert_eq!(
        orch.store()
            .step_events(prd.id)
            .await
            .expect("MemStore never fails a read"),
        log
    );
    assert!(
        other
            .store()
            .refresh_lease(run, other.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "the adopter still holds the lease"
    );
}

/// MOD-41 plan D1, D2: a walk suspended after its session's `Done`, whose run another process
/// adopted meanwhile, wakes into stage 5 and records no commits. Its capture's
/// `record_commits(Lease(a))` is the first write after the wake, and the fence refuses it: the
/// walk ends `LeaseLost` through `heartbeaten`'s `is_fenced` arm, its guards are released once,
/// and the step's trees and commits are the ones the adopter found.
pub(super) async fn a_walk_woken_after_done_records_no_commits<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let (stalled, wake) = orch.suspend_after_done("prd", 1, None);
    let mut walk = Box::pin(orch.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }));
    if let Either::Left(_) =
        futures::future::select(walk.as_mut(), Box::pin(stalled.notified())).await
    {
        panic!("the walk finished instead of suspending");
    }
    let run = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the suspended walk left the run `running`")
        .id;
    let prd = step_at(&orch, run, 0, 1).await;
    let rows_of_step = async |step: StepId| {
        (
            orch.store()
                .step_trees(step)
                .await
                .expect("MemStore never fails a read"),
            orch.store()
                .step_commits(step)
                .await
                .expect("MemStore never fails a read"),
        )
    };
    let (trees, commits) = rows_of_step(prd.id).await;
    assert!(
        !trees.is_empty() && commits.iter().all(|row| row.after_hash.is_none()),
        "stage 2 recorded the tree and the base, and no capture yet: {trees:?} {commits:?}"
    );

    let other = orch.restarted();
    assert_eq!(
        other.sweep().await.expect("the sweep adopts"),
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let adopted = rows_of_step(prd.id).await;

    wake.notify_one();
    let woke = walk.await;
    assert!(
        matches!(&woke, Err(EngineError::LeaseLost { run: lost }) if *lost == run),
        "{woke:?}"
    );
    assert_eq!(
        orch.isolator().releases(),
        1,
        "the fenced walk's guards are released, once"
    );
    assert_eq!(
        rows_of_step(prd.id).await,
        adopted,
        "the woken capture recorded no commits and no trees (MOD-41 plan D1)"
    );
    assert!(
        other
            .store()
            .refresh_lease(run, other.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "the adopter still holds the lease: the woken walk released none"
    );
}
