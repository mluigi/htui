//! MOD-125 M2, M3 T3, T4 stops and resumes.

use super::*;

// -- MOD-125 M2: a stop of a divided step (plan D6) ----------------------------------------------

/// MOD-125 M2's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn stop_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_stop_during_the_planner_stops_the_planner" => {
            Box::pin(a_stop_during_the_planner_stops_the_planner(harness))
        }
        "a_stop_during_a_part_stops_it_and_leaves_the_queued_part_pending" => {
            Box::pin(a_stop_during_a_part_stops_it_and_leaves_the_queued_part_pending(harness))
        }
        "a_stop_during_the_pre_merge_stops_the_integrate_step" => Box::pin(
            a_stop_during_the_pre_merge_stops_the_integrate_step(harness),
        ),
        "a_stop_during_integrate_stops_the_integrate_step" => {
            Box::pin(a_stop_during_integrate_stops_the_integrate_step(harness))
        }
        _ => return None,
    })
}

/// That the executor's settlement of a preempted `run` stops it: `settle_stop` answers `true`,
/// the run is `stopped` and not finished, no `cleanup_walk` ran (trees and branch kept, M1 D2),
/// and a second `settle_stop` writes nothing.
pub(super) async fn settled_stopped<O: Orchestrate>(orch: &O, run: RunId) {
    let settled = orch.settle_stop(run).await;
    assert!(matches!(settled, Ok(true)), "the stop settles: {settled:?}");
    let row = run_of(orch, run).await;
    assert_eq!(
        (row.status, row.finished_at),
        (RunStatus::Stopped, None),
        "stopped, not finished"
    );
    assert_eq!(orch.isolator().cleanups(), 0, "no `cleanup_walk`");
    let again = orch.settle_stop(run).await;
    assert!(
        matches!(again, Ok(false)),
        "a second stop writes nothing: {again:?}"
    );
    assert_eq!(
        run_of(orch, run).await,
        row,
        "the second stop wrote nothing"
    );
}

/// MOD-125 M2 D6: a stop while the planner row is `running`. The planner runs admission, not a
/// session (MOD-139 M2 D2), so no hold reaches it: the walk that leaves it `running` is one whose
/// admission write failed (`MemFault::AdmitPlan`, as `a_crash_before_admission_re_admits_on_the_
/// same_planner_row`), which gave the lease back. The settle stops the planner row; no part row
/// was created and no plan admitted.
pub(super) async fn a_stop_during_the_planner_stops_the_planner<H: CaseHarness>(harness: &H) {
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    divided_width_one(&orch).await;
    orch.store().set_fault(MemFault::AdmitPlan, true);
    let (run, result) = start_divided(&orch).await;
    assert!(
        matches!(result, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "{result:?}"
    );
    orch.store().set_fault(MemFault::AdmitPlan, false);
    let planner = planner_of(&steps_of(&orch, run).await);
    assert_eq!(
        (planner.attempt, planner.status),
        (1, StepStatus::Running),
        "the planner is live"
    );

    settled_stopped(&orch, run).await;

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        planner_of(&steps).status,
        StepStatus::Stopped,
        "the planner row stops"
    );
    assert!(
        parts_of(&steps, planner.id).is_empty(),
        "no part row: {steps:?}"
    );
    assert!(plans_of(&orch, run).await.is_empty(), "no plan admitted");
}

/// MOD-125 M2 D6: a stop while the round's first part is live: the live part stops, the queued
/// one stays `pending`, never prepared or started (as on a cancel), and the planner stays `done`.
pub(super) async fn a_stop_during_a_part_stops_it_and_leaves_the_queued_part_pending<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_width_one(&orch).await;
    let hold = orch.hold_sessions(&[("implement/api", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let cancel = async {
        within(hold.live(1), "`api` held").await;
        orch.cancel_walks(std::time::Duration::from_millis(10));
    };
    let (result, ()) = tokio::join!(orch.claim(run), cancel);
    assert!(
        matches!(&result, Err(EngineError::Cancelled { run: stopped }) if *stopped == run),
        "{result:?}"
    );

    settled_stopped(&orch, run).await;

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        part_named(&steps, "implement/api").status,
        StepStatus::Stopped,
        "the live part stops"
    );
    assert_eq!(
        planner_of(&steps).status,
        StepStatus::Done,
        "the planner stays done"
    );
    assert_ui_never_pulled(&orch, run).await;
}

/// MOD-125 M2 D6: a stop while the walk sits in integrate's pre-merge (an isolator call, so only
/// the token drop reaches it: the forced or escalated shape; the lease stays this owner's): the
/// integrate row stops, both parts stay `done`, and the pre-merge was asked once.
pub(super) async fn a_stop_during_the_pre_merge_stops_the_integrate_step<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    primary_repo(&orch).await;
    let stall = orch.isolator().stall_nth_premerge(1);
    let run = crash_divided(&orch, &[stall]).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(
        (integrate.attempt, integrate.status),
        (1, StepStatus::Running)
    );
    assert!(
        orch.spec_for(&session("implement", 0)).is_none(),
        "the drop beat the integrate session"
    );

    settled_stopped(&orch, run).await;

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        integrate_of(&steps).status,
        StepStatus::Stopped,
        "the integrate row stops"
    );
    for part in ["implement/api", "implement/ui"] {
        assert_eq!(
            part_named(&steps, part).status,
            StepStatus::Done,
            "{part} stays done"
        );
    }
    assert_eq!(orch.isolator().premerge_requests().len(), 1);
}

/// MOD-125 M2 D6: a stop while integrate's session is live (the walk dropped after its `done`,
/// before the settle): the integrate row stops, the parts stay `done`, nothing is cleaned up.
pub(super) async fn a_stop_during_integrate_stops_the_integrate_step<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let stalled = orch.stall_after_done("implement", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;
    assert_eq!(
        integrate_of(&steps_of(&orch, run).await).status,
        StepStatus::Running
    );

    settled_stopped(&orch, run).await;

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        integrate_of(&steps).status,
        StepStatus::Stopped,
        "the integrate row stops"
    );
    for part in ["implement/api", "implement/ui"] {
        assert_eq!(
            part_named(&steps, part).status,
            StepStatus::Done,
            "{part} stays done"
        );
    }
}

// -- MOD-125 M3 T3: a stopped run resumes on its own rows; a stopped run's cancel (D3-D7, D9) ----

/// MOD-125 M3 T3's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn resume_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_stopped_step_resumes_its_own_session_on_its_row" => {
            Box::pin(a_stopped_step_resumes_its_own_session_on_its_row(harness))
        }
        "a_failed_resume_opens_a_fresh_session_on_the_same_row" => Box::pin(
            a_failed_resume_opens_a_fresh_session_on_the_same_row(harness),
        ),
        "a_stopped_step_without_session_caps_opens_fresh_with_the_handoff" => {
            Box::pin(a_stopped_step_without_session_caps_opens_fresh_with_the_handoff(harness))
        }
        "a_stopped_step_with_no_session_rows_is_walked_again" => {
            Box::pin(a_stopped_step_with_no_session_rows_is_walked_again(harness))
        }
        "a_stopped_step_with_no_banner_opens_fresh_on_its_rows" => Box::pin(
            a_stopped_step_with_no_banner_opens_fresh_on_its_rows(harness),
        ),
        "a_stopped_planner_resumes_into_admission" => {
            Box::pin(a_stopped_planner_resumes_into_admission(harness))
        }
        "a_stop_during_the_pre_merge_resumes_by_walking_integrate_again" => {
            Box::pin(a_stop_during_the_pre_merge_resumes_by_walking_integrate_again(harness))
        }
        "a_stopped_integrate_step_resumes_its_session" => {
            Box::pin(a_stopped_integrate_step_resumes_its_session(harness))
        }
        "a_cancel_of_a_stopped_run_on_this_box_cancels_and_cleans_up" => Box::pin(
            a_cancel_of_a_stopped_run_on_this_box_cancels_and_cleans_up(harness),
        ),
        "a_cancel_of_a_box_less_stopped_run_cancels_with_no_cleanup" => Box::pin(
            a_cancel_of_a_box_less_stopped_run_cancels_with_no_cleanup(harness),
        ),
        "a_stopped_part_resumes_before_its_queued_sibling" => {
            Box::pin(a_stopped_part_resumes_before_its_queued_sibling(harness))
        }
        "a_stopped_shared_serialized_candidate_is_reacquired_not_reset" => {
            Box::pin(a_stopped_shared_serialized_candidate_is_reacquired_not_reset(harness))
        }
        "a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict" => Box::pin(
            a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict(harness),
        ),
        "a_stopped_step_beside_a_park_resumes_before_the_run_parks_again" => {
            Box::pin(a_stopped_step_beside_a_park_resumes_before_the_run_parks_again(harness))
        }
        "a_group_of_reopened_members_assembles_no_prompt" => {
            Box::pin(a_group_of_reopened_members_assembles_no_prompt(harness))
        }
        _ => return None,
    })
}

/// A step's session log as the store has it.
pub(super) async fn events_of<O: Orchestrate>(
    orch: &O,
    step: StepId,
) -> Vec<htui_core::model::SessionEvent> {
    orch.store()
        .step_events(step)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default()
}

/// `run_step.opening` of `step`, as the run's summary carries it.
pub(super) async fn opening_of<O: Orchestrate>(
    orch: &O,
    run: RunId,
    step: StepId,
) -> Option<htui_core::model::StepOpening> {
    let item = run_of(orch, run)
        .await
        .item_id
        .expect("a graph run names its item");
    orch.store()
        .runs(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == run)
        .expect("the item lists its run")
        .steps
        .into_iter()
        .find(|row| row.id == step)
        .expect("the run lists its step")
        .opening
}

/// The texts of a log's `follow_up` rows, in order.
pub(super) fn follow_ups_in(events: &[htui_core::model::SessionEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .map(|row| row.payload["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// How many `prompt` rows a log holds.
pub(super) fn prompts_in(events: &[htui_core::model::SessionEvent]) -> usize {
    events
        .iter()
        .filter(|row| row.kind == EventKind::Prompt)
        .count()
}

/// How many times the isolator prepared `step`.
pub(super) fn prepares_of<O: Orchestrate>(orch: &O, step: StepId) -> usize {
    orch.isolator()
        .call_log()
        .iter()
        .filter(|call| **call == IsolatorCall::Prepare(step))
        .count()
}

/// MOD-125 M3 F1 (review L4): the id a stopped session's first banner reports
/// ([`Orchestrate::rename_banner`]), which the fake's derived `fake-<step>` is not, so a
/// `spec.resume` naming it can only have come from that banner.
pub(super) const PRE_STOP_BANNER: &str = "pre-stop-session";

/// `step`'s session at `key` reopened [`PRE_STOP_BANNER`]: the stop left it as the step's
/// banner (`before`, the log as the stop left it), `spec.resume` names it, and the step's latest
/// banner, the resumed session's own, reports it again.
pub(super) async fn assert_reopened_pre_stop_banner<O: Orchestrate>(
    orch: &O,
    key: &SessionKey<'_>,
    step: StepId,
    before: &[htui_core::model::SessionEvent],
) {
    let expected = Some(AgentSessionRef::new(PRE_STOP_BANNER));
    assert_eq!(promote::banner(before), expected, "the stop's banner");
    assert_eq!(
        orch.spec_for(key)
            .expect("the resumed session started")
            .resume,
        expected,
        "the session reopened from the stop's banner"
    );
    assert_eq!(
        promote::banner(&events_of(orch, step).await),
        expected,
        "the resumed session's own banner"
    );
}

/// MOD-125 M4 D4, D8: what `htui stop` and `htui resume` forecast for the stopped `step`
/// ([`promote::stopped_step_resume`]), from its row, its log and the caps its agent row gives
/// (`registry::caps_for`, `DriverCaps::default()` for an unknown agent, as `stopped_opening`
/// reads them). Each M3 resume case computes it before `resume_stopped` and asserts the resume
/// did what it said, so the verb's forecast and the engine's resume cannot drift unnoticed.
pub(super) async fn forecast_of<O: Orchestrate>(orch: &O, step: &RunStep) -> promote::StepResume {
    assert_eq!(
        step.status,
        StepStatus::Stopped,
        "a forecast reads a stopped row"
    );
    let agents = orch
        .store()
        .agents()
        .await
        .expect("MemStore never fails a read");
    let caps = step
        .agent_id
        .and_then(|id| agents.into_iter().find(|summary| summary.agent.id == id))
        .map(|summary| htui_agent::registry::caps_for(&summary.agent))
        .unwrap_or_default();
    promote::stopped_step_resume(step, caps, &events_of(orch, step.id).await)
}

/// An ungated `FEAT-3` over a primary repo, its walk dropped once `stalled` fires (a forced
/// stop), then the stop settled: the run is `stopped` over its `prd` row.
pub(super) async fn stopped_feat_3<O: Orchestrate>(orch: &O, stalled: &Notify) -> (RunId, RunStep) {
    let run = crash(orch, ids::HTUI_FEAT_3, stalled).await;
    settled_stopped(orch, run).await;
    let prd = step_at(orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Stopped, "the prd row stopped");
    (run, prd)
}

/// [`stopped_feat_3`] with `prd`'s session finished and its walk dropped before the settle: the
/// log holds the session's banner.
pub(super) async fn stopped_after_prd_session<O: Orchestrate>(orch: &O) -> (RunId, RunStep) {
    feat_3_gated(orch, Gate::Never, |_| {}).await;
    primary_repo(orch).await;
    let stalled = orch.stall_after_done("prd", 1, None, false);
    stopped_feat_3(orch, &stalled).await
}

/// `resume_stopped` walked the run to `done`, and the `prd` row is the same row and attempt,
/// `done` once.
pub(super) async fn resumed_to_done<O: Orchestrate>(
    orch: &O,
    run: RunId,
    prd: &RunStep,
) -> RunStep {
    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "the resumed run walks to done: {resumed:?}"
    );
    let steps = steps_of(orch, run).await;
    assert_eq!(
        steps.iter().filter(|step| step.position == 0).count(),
        1,
        "the stopped row resumed; no new row: {steps:?}"
    );
    let after = at(&steps, 0, 1).clone();
    assert_eq!(
        (after.id, after.attempt, after.status),
        (prd.id, 1, StepStatus::Done),
        "the same row and attempt, done"
    );
    after
}

/// MOD-125 M3 D4 branch 3, D5: a stopped step whose log holds a banner and whose agent can
/// resume reopens its own session: opening `resumed`, `spec.resume` its banner's id, one
/// follow-up row with the stop's resume text and no second prompt row, on the same row, attempt
/// and trees, with its guard reacquired and no second `prepare`.
pub(super) async fn a_stopped_step_resumes_its_own_session_on_its_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    orch.rename_banner("prd", 1, None, PRE_STOP_BANNER);
    let (run, prd) = stopped_after_prd_session(&orch).await;
    let before = events_of(&orch, prd.id).await;
    let trees = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert!(!trees.is_empty(), "stage 2 recorded the prd tree");
    assert_eq!(
        forecast_of(&orch, &prd).await,
        promote::StepResume::Reopen(AgentSessionRef::new(PRE_STOP_BANNER)),
        "the forecast names the session the resume reopens"
    );

    resumed_to_done(&orch, run, &prd).await;

    assert_eq!(
        opening_of(&orch, run, prd.id).await,
        Some(htui_core::model::StepOpening::Resumed)
    );
    assert_reopened_pre_stop_banner(&orch, &session("prd", 0), prd.id, &before).await;
    let events = events_of(&orch, prd.id).await;
    assert_eq!(
        follow_ups_in(&events),
        vec![promote::STOP_RESUME_OPENING.to_owned()]
    );
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(prepares_of(&orch, prd.id), 1, "no second `prepare`");
    assert!(
        orch.isolator()
            .call_log()
            .contains(&IsolatorCall::Reacquire(prd.id)),
        "the step's guards were reacquired"
    );
    assert_eq!(
        orch.store()
            .step_trees(prd.id)
            .await
            .expect("MemStore never fails a read"),
        trees,
        "the same trees"
    );
}

/// MOD-125 M3 D5: a resume that fails on the wire records `resume_failed` (the column and the
/// notice row), then a fresh session on the same row opens with the handoff, and the step ends
/// `done`.
pub(super) async fn a_failed_resume_opens_a_fresh_session_on_the_same_row<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, prd) = stopped_after_prd_session(&orch).await;
    orch.refuse_resume("prd", 1, None, "no conversation found");

    let after = resumed_to_done(&orch, run, &prd).await;

    assert_eq!(
        opening_of(&orch, run, after.id).await,
        Some(htui_core::model::StepOpening::ResumeFailed)
    );
    assert_eq!(
        orch.spec_for(&session("prd", 0))
            .expect("the fallback session started")
            .resume,
        None,
        "the second start is fresh"
    );
    let events = events_of(&orch, prd.id).await;
    let notice = events
        .iter()
        .find(|row| {
            row.kind == EventKind::Other
                && row.payload["update"] == htui_agent::event::RESUME_FAILED
        })
        .expect("the resume_failed notice was recorded");
    assert_eq!(
        notice.payload["body"]["session_id"],
        format!("fake-{}", prd.id)
    );
    let follow_ups = follow_ups_in(&events);
    assert_eq!(follow_ups.len(), 1, "one follow-up: the fallback");
    assert!(
        follow_ups[0].contains(promote::STOP_REASON),
        "the fallback is the handoff with the stop's reason: {follow_ups:?}"
    );
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(prepares_of(&orch, prd.id), 1, "no second `prepare`");
}

/// MOD-125 M3 D4 branch 2, D7: an agent whose row cannot resume opens a fresh session on the
/// continuing recorder with the handoff (the stop's reason in it) as a follow-up, records no
/// opening, and runs the step to `done` on the same row.
pub(super) async fn a_stopped_step_without_session_caps_opens_fresh_with_the_handoff<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, prd) = stopped_after_prd_session(&orch).await;
    // The caps `caps_for` reads are the agent row's: neither ACP restore route stays on.
    let mut agent = orch
        .store()
        .agents()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|summary| summary.agent)
        .find(|agent| agent.id == ids::AGENT_CLAUDE)
        .expect("the demo seeds `claude`");
    agent.settings["acp"]["session"] = serde_json::json!({ "resume": false, "load": false });
    let expected = agent.updated_at;
    assert!(
        matches!(
            orch.store().upsert_agent(&agent, Some(expected)).await,
            Ok(CasOutcome::Applied(_))
        ),
        "the agent row takes the edit"
    );
    assert_eq!(
        forecast_of(&orch, &prd).await,
        promote::StepResume::FreshWithHandoff
    );

    let after = resumed_to_done(&orch, run, &prd).await;

    assert_eq!(
        opening_of(&orch, run, after.id).await,
        None,
        "a fresh session records no opening"
    );
    assert_eq!(
        orch.spec_for(&session("prd", 0))
            .expect("the fresh session started")
            .resume,
        None
    );
    let events = events_of(&orch, prd.id).await;
    let follow_ups = follow_ups_in(&events);
    assert_eq!(follow_ups.len(), 1, "{follow_ups:?}");
    assert!(
        follow_ups[0].contains(promote::STOP_REASON),
        "{follow_ups:?}"
    );
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(prepares_of(&orch, prd.id), 1, "no second `prepare`");
}

/// MOD-125 M3 D4 branch 1: a step stopped before its session's recorder opened (its log is
/// empty) is walked again from stage 2 on the same row: prepared again, one prompt row, a fresh
/// session, no opening.
pub(super) async fn a_stopped_step_with_no_session_rows_is_walked_again<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    primary_repo(&orch).await;
    let stalled = orch.isolator().stall_nth_prepare(1);
    let (run, prd) = stopped_feat_3(&orch, &stalled).await;
    assert!(events_of(&orch, prd.id).await.is_empty(), "no session row");
    assert_eq!(forecast_of(&orch, &prd).await, promote::StepResume::Rerun);

    let after = resumed_to_done(&orch, run, &prd).await;

    assert_eq!(opening_of(&orch, run, after.id).await, None);
    assert_eq!(prepares_of(&orch, prd.id), 2, "stage 2 ran again");
    let events = events_of(&orch, prd.id).await;
    assert_eq!(prompts_in(&events), 1, "the re-walk's prompt row");
    assert!(follow_ups_in(&events).is_empty(), "no follow-up");
    assert_eq!(
        orch.spec_for(&session("prd", 0))
            .expect("the session started")
            .resume,
        None
    );
}

/// MOD-125 M3 D4 branch 2: a step stopped after its prompt row but before its banner (the
/// session never answered) opens a fresh session on the continuing recorder with the handoff,
/// and is never prepared again.
pub(super) async fn a_stopped_step_with_no_banner_opens_fresh_on_its_rows<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    primary_repo(&orch).await;
    let hold = orch.hold_sessions(&[("prd", 1)]);
    let walk = orch.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    });
    match futures::future::select(Box::pin(walk), Box::pin(hold.live(1))).await {
        Either::Left((outcome, _)) => panic!("the walk finished instead of holding: {outcome:?}"),
        Either::Right(((), walk)) => drop(walk),
    }
    hold.release();
    let run = orch
        .store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the drop left the run `running`")
        .id;
    settled_stopped(&orch, run).await;
    let prd = step_at(&orch, run, 0, 1).await;
    let before = events_of(&orch, prd.id).await;
    assert_eq!(prompts_in(&before), 1, "the prompt row was written");
    assert!(promote::banner(&before).is_none(), "no banner");
    assert_eq!(
        forecast_of(&orch, &prd).await,
        promote::StepResume::FreshWithHandoff
    );

    let after = resumed_to_done(&orch, run, &prd).await;

    assert_eq!(opening_of(&orch, run, after.id).await, None);
    let events = events_of(&orch, prd.id).await;
    let follow_ups = follow_ups_in(&events);
    assert_eq!(follow_ups.len(), 1, "{follow_ups:?}");
    assert!(
        follow_ups[0].contains(promote::STOP_REASON),
        "{follow_ups:?}"
    );
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(prepares_of(&orch, prd.id), 1, "no second `prepare`");
}

/// MOD-125 M3 D4: a stopped planner (no part rows: admission never committed) goes `stopped →
/// running` on its own row and admits its parts, and the run walks on to `done`.
pub(super) async fn a_stopped_planner_resumes_into_admission<H: CaseHarness>(harness: &H) {
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    divided_width_one(&orch).await;
    orch.store().set_fault(MemFault::AdmitPlan, true);
    let (run, result) = start_divided(&orch).await;
    assert!(result.is_err(), "{result:?}");
    orch.store().set_fault(MemFault::AdmitPlan, false);
    settled_stopped(&orch, run).await;
    let planner = planner_of(&steps_of(&orch, run).await);
    assert_eq!(planner.status, StepStatus::Stopped);

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    let after = planner_of(&steps);
    assert_eq!(
        (after.id, after.attempt, after.status),
        (planner.id, 1, StepStatus::Done),
        "the same planner row admitted"
    );
    assert_eq!(plans_of(&orch, run).await.len(), 1, "one plan admitted");
    for part in ["implement/api", "implement/ui"] {
        assert_eq!(part_named(&steps, part).status, StepStatus::Done, "{part}");
    }
}

/// MOD-125 M3 D4 branch 1: an integrate step stopped in its pre-merge (no session row) is walked
/// again on its row: prepared and pre-merged again, a fresh session, and the run ends `done`.
pub(super) async fn a_stop_during_the_pre_merge_resumes_by_walking_integrate_again<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    primary_repo(&orch).await;
    let stall = orch.isolator().stall_nth_premerge(1);
    let run = crash_divided(&orch, &[stall]).await;
    settled_stopped(&orch, run).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(integrate.status, StepStatus::Stopped);
    assert!(events_of(&orch, integrate.id).await.is_empty());

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let after = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(
        (
            after.id,
            after.status,
            opening_of(&orch, run, after.id).await
        ),
        (integrate.id, StepStatus::Done, None),
        "the same integrate row, walked again"
    );
    assert_eq!(
        orch.isolator().premerge_requests().len(),
        2,
        "the pre-merge ran again"
    );
    assert_eq!(prompts_in(&events_of(&orch, integrate.id).await), 1);
}

/// MOD-125 M3 D4 branch 3: an integrate step stopped after its session (its banner logged)
/// reopens that session on its row, with its stage recomputed and no second pre-merge; the
/// post-check runs on the resumed capture and the run ends `done`.
pub(super) async fn a_stopped_integrate_step_resumes_its_session<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    orch.rename_banner("implement", 1, None, PRE_STOP_BANNER);
    let stalled = orch.stall_after_done("implement", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;
    settled_stopped(&orch, run).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(integrate.status, StepStatus::Stopped);
    let before = events_of(&orch, integrate.id).await;
    let premerges = orch.isolator().premerge_requests().len();

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let after = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(
        (
            after.id,
            after.status,
            opening_of(&orch, run, after.id).await
        ),
        (
            integrate.id,
            StepStatus::Done,
            Some(htui_core::model::StepOpening::Resumed)
        )
    );
    assert_reopened_pre_stop_banner(&orch, &session("implement", 0), integrate.id, &before).await;
    assert_eq!(
        orch.isolator().premerge_requests().len(),
        premerges,
        "no second pre-merge"
    );
    assert_eq!(
        orch.isolator().unmerged_requests().len(),
        1,
        "the post-check ran on the resumed capture"
    );
    assert_eq!(
        follow_ups_in(&events_of(&orch, integrate.id).await),
        vec![promote::STOP_RESUME_OPENING.to_owned()]
    );
}

/// MOD-125 M3 D6: `CancelRun` of a run stopped on this box cancels it and every unsettled step,
/// then cleans its trees up, with no lease taken; a resume afterwards writes nothing.
pub(super) async fn a_cancel_of_a_stopped_run_on_this_box_cancels_and_cleans_up<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, prd) = stopped_after_prd_session(&orch).await;

    let outcome = orch.dispatch(Command::CancelRun { run }).await;
    assert!(
        matches!(
            &outcome,
            Ok(CommandOutcome::Cancelled { rest }) if rest.run == RunStatus::Cancelled
                && rest.position == Some(0)
        ),
        "{outcome:?}"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Cancelled);
    assert!(row.finished_at.is_some(), "the run finished");
    assert_eq!(
        step_at(&orch, run, 0, 1).await.status,
        StepStatus::Cancelled
    );
    assert_eq!(orch.isolator().cleanups(), 1, "the trees are cleaned up");
    let again = orch.resume_stopped(run).await;
    assert!(
        matches!(again, Ok(None)),
        "a cancelled run resumes nothing: {again:?}"
    );
    assert_eq!(
        step_at(&orch, run, 0, 1).await.id,
        prd.id,
        "and no row was created"
    );
}

/// MOD-125 M3 D6: `CancelRun` of a stopped run with no executing box (the demo's `RUN_8`)
/// cancels it with no cleanup: no tree of this box's is its.
pub(super) async fn a_cancel_of_a_box_less_stopped_run_cancels_with_no_cleanup<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let before = run_of(&orch, ids::RUN_8).await;
    assert_eq!(
        (before.status, before.executing_box_id),
        (RunStatus::Stopped, None),
        "the demo's box-less stopped run"
    );

    let outcome = orch.dispatch(Command::CancelRun { run: ids::RUN_8 }).await;
    assert!(
        matches!(
            &outcome,
            Ok(CommandOutcome::Cancelled { rest }) if rest.run == RunStatus::Cancelled
        ),
        "{outcome:?}"
    );
    let row = run_of(&orch, ids::RUN_8).await;
    assert_eq!(row.status, RunStatus::Cancelled);
    assert!(row.finished_at.is_some());
    assert_eq!(orch.isolator().cleanups(), 0, "no cleanup");
}

// -- MOD-125 M3 T4: a stopped part, candidate and judge resume inside their rounds (D4, D9) ------

/// The isolator calls logged from `mark` on, and the index of each `call` among them.
pub(super) fn calls_since<O: Orchestrate>(orch: &O, mark: usize) -> Vec<IsolatorCall> {
    orch.isolator().call_log().split_off(mark)
}

/// Where `call` first sits in `log`.
///
/// # Panics
/// When `log` never holds it.
pub(super) fn index_of(log: &[IsolatorCall], call: IsolatorCall) -> usize {
    log.iter()
        .position(|logged| *logged == call)
        .unwrap_or_else(|| panic!("{call:?} is logged: {log:?}"))
}

/// MOD-125 M3 D4, D9: a `shared_serialized` part stopped after its session (its banner logged)
/// while the round's queued sibling waits `pending`. The resumed round reopens the stopped part
/// first, on its own row (its guard reacquired, never prepared again), runs it to its capture
/// before the sibling's `prepare` resets the shared checkout, runs the sibling, and keeps the
/// round-end reset.
pub(super) async fn a_stopped_part_resumes_before_its_queued_sibling<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.isolation = Some(Isolation::SharedSerialized);
    })
    .await;
    primary_repo(&orch).await;
    let stalled = orch.stall_after_done("implement/api", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;
    settled_stopped(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    let api = part_named(&steps, "implement/api").clone();
    let ui = part_named(&steps, "implement/ui").clone();
    assert_eq!(
        (api.status, ui.status),
        (StepStatus::Stopped, StepStatus::Pending),
        "the live part stopped, its sibling queued"
    );
    let mark = orch.isolator().call_log().len();

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    for before in [&api, &ui] {
        let after = part_named(&steps, &before.phase_name);
        assert_eq!(
            (after.id, after.attempt, after.status),
            (before.id, 1, StepStatus::Done),
            "{}: its own row, done",
            before.phase_name
        );
    }
    assert_eq!(
        opening_of(&orch, run, api.id).await,
        Some(htui_core::model::StepOpening::Resumed)
    );
    let events = events_of(&orch, api.id).await;
    assert_eq!(
        follow_ups_in(&events),
        vec![promote::STOP_RESUME_OPENING.to_owned()]
    );
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(
        prepares_of(&orch, api.id),
        1,
        "the stopped part is never prepared again"
    );
    assert_eq!(
        prepares_of(&orch, ui.id),
        1,
        "the queued part is prepared once"
    );
    let log = calls_since(&orch, mark);
    assert!(
        index_of(&log, IsolatorCall::Reacquire(api.id))
            < index_of(&log, IsolatorCall::Capture(api.id))
            && index_of(&log, IsolatorCall::Capture(api.id))
                < index_of(&log, IsolatorCall::Prepare(ui.id)),
        "the stopped part runs to its capture before its sibling prepares: {log:?}"
    );
    assert!(
        log.contains(&IsolatorCall::Reset(ui.id)),
        "the round-end reset is kept: {log:?}"
    );
}

/// MOD-125 M3 D4, D9: under `shared_serialized` a candidate stopped after its session (its
/// banner logged) and the sibling queued behind its guard (stopped before it prepared). The
/// resumed group reacquires the stopped candidate's guard and reopens its session on its own row
/// (never prepared again, so the shared checkout is not reset under it), runs it to its capture,
/// and only then walks the sibling again from `prepare`. The judge then selects as ever.
pub(super) async fn a_stopped_shared_serialized_candidate_is_reacquired_not_reset<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    repoint(&orch, ids::HTUI_ANA_2, |phase| {
        if phase.name == "research" {
            phase.fan_out = 3;
            phase.isolation = Some(Isolation::SharedSerialized);
        }
        phase.gate = Gate::Never;
    })
    .await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 0, "complete");
    orch.rename_banner("research", 1, Some((1, 0)), PRE_STOP_BANNER);
    let stalled = orch.stall_after_done("research", 1, Some((1, 0)), false);
    let run = crash(&orch, ids::HTUI_ANA_2, &stalled).await;
    settled_stopped(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1)
            .into_iter()
            .map(|(index, status, _)| (index, status))
            .collect::<Vec<_>>(),
        [
            (0, StepStatus::Done),
            (1, StepStatus::Stopped),
            (2, StepStatus::Stopped),
        ],
        "the live candidate and the one queued on its guard stopped"
    );
    let stopped = candidate(&steps, 0, 1, 1).clone();
    let queued = candidate(&steps, 0, 1, 2).clone();
    let before = events_of(&orch, stopped.id).await;
    assert!(
        events_of(&orch, queued.id).await.is_empty(),
        "the queued candidate never opened a session"
    );
    // Each session yields before its first event, so a `join_all` of the two members would
    // poll the sibling's `prepare` while the stopped one's session is live.
    orch.interleave_sessions();
    let mark = orch.isolator().call_log().len();

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, Some(true)),
            (1, StepStatus::Superseded, Some(false)),
            (2, StepStatus::Superseded, Some(false)),
        ],
        "the judge's pick selected over two settled candidates"
    );
    assert_eq!(candidate(&steps, 0, 1, 1).id, stopped.id);
    assert_eq!(
        opening_of(&orch, run, stopped.id).await,
        Some(htui_core::model::StepOpening::Resumed)
    );
    assert_reopened_pre_stop_banner(
        &orch,
        &SessionKey {
            phase: "research",
            attempt: 1,
            fanout_index: 1,
            call: 0,
        },
        stopped.id,
        &before,
    )
    .await;
    assert_eq!(
        prompts_in(&events_of(&orch, stopped.id).await),
        1,
        "no second prompt row"
    );
    let log = calls_since(&orch, mark);
    assert!(
        !log.contains(&IsolatorCall::Prepare(stopped.id))
            && !log.contains(&IsolatorCall::Reset(stopped.id)),
        "the stopped candidate's tree is not prepared or reset again: {log:?}"
    );
    assert!(
        index_of(&log, IsolatorCall::Reacquire(stopped.id))
            < index_of(&log, IsolatorCall::Capture(stopped.id))
            && index_of(&log, IsolatorCall::Capture(stopped.id))
                < index_of(&log, IsolatorCall::Prepare(queued.id)),
        "the stopped candidate runs to its capture before its sibling prepares: {log:?}"
    );
}

/// MOD-125 M3 F1 (review L3): on the diamond, `plan` parks at its gate while `implement`'s
/// session is live beside it, and the run is stopped between the park's step write and its run
/// write (D96's window): `implement` stops, `plan` stays parked. The resume runs `implement` on its own row to `done`, as it ran beside the park
/// before the stop, and only then parks the run again on `plan`; the join is not created.
pub(super) async fn a_stopped_step_beside_a_park_resumes_before_the_run_parks_again<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    primary_repo(&orch).await;
    let hold = orch.hold_sessions(&[("implement", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the diamond");
    // The forced stop's shape: the walk is dropped where it stands.
    let parked = async {
        within(hold.live(1), "`implement` held").await;
        within(
            until_steps(&orch, run, |steps| {
                latest_row(steps, 1).is_some_and(|plan| plan.status == StepStatus::AwaitingApproval)
            }),
            "`plan` parked",
        )
        .await;
    };
    match futures::future::select(Box::pin(orch.claim(run)), Box::pin(parked)).await {
        Either::Left((outcome, _)) => panic!("the walk finished instead of holding: {outcome:?}"),
        Either::Right(((), walk)) => drop(walk),
    }
    hold.release();
    // The stop lands between `gate::park`'s two writes (D96): `plan`'s step write landed, the
    // run's did not, so the run is `running` over a parked step and a live one when it stops.
    assert!(
        orch.store()
            .transition_run(
                run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                orch.clock().now(),
            )
            .await
            .expect("MemStore takes the move"),
        "the park's run write is undone"
    );
    settled_stopped(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();
    assert_eq!(
        (
            latest_row(&steps, 1).map(|plan| plan.status),
            implement.status
        ),
        (Some(StepStatus::AwaitingApproval), StepStatus::Stopped),
        "`plan` parked, `implement` stopped"
    );

    let resumed = orch.resume_stopped(run).await;

    assert!(
        matches!(
            &resumed,
            Ok(Some(rest)) if rest.run == RunStatus::AwaitingApproval && rest.position == Some(1)
        ),
        "the run parks again on `plan`: {resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    let after = latest_row(&steps, 2).expect("`implement` stays");
    assert_eq!(
        (after.id, after.attempt, after.status),
        (implement.id, 1, StepStatus::Done),
        "`implement` resumed on its own row and ran to `done` before the park"
    );
    assert_eq!(
        latest_row(&steps, 1).map(|plan| plan.status),
        Some(StepStatus::AwaitingApproval)
    );
    assert!(latest_row(&steps, 3).is_none(), "the join is not created");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
}

/// MOD-125 M3 F1 (review L6): `research`'s three candidates are stopped after their sessions
/// (each log holds its banner), and stage 3 would now refuse the phase's prompt. Every member
/// reopens its own session, so the group assembles no prompt: none fails before a token, each
/// resumes on its own row with no second prompt row, and the judge selects as ever.
pub(super) async fn a_group_of_reopened_members_assembles_no_prompt<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 0, "complete");
    let stalls: Vec<Arc<Notify>> = (0..3)
        .map(|index| orch.stall_after_done("research", 1, Some((index, 0)), false))
        .collect();
    let run = crash_on_all(&orch, ids::HTUI_ANA_2, &stalls).await;
    settled_stopped(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    let stopped: Vec<RunStep> = (0..3)
        .map(|index| candidate(&steps, 0, 1, index).clone())
        .collect();
    for member in &stopped {
        assert_eq!(member.status, StepStatus::Stopped, "{member:?}");
        assert!(
            promote::banner(&events_of(&orch, member.id).await).is_some(),
            "each member's log holds its banner"
        );
    }
    orch.refuse_prompt("research");

    let resumed = orch.resume_stopped(run).await;

    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "no member failed before a token: {resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        slot_of(&steps, 0, 1),
        [
            (0, StepStatus::Done, Some(true)),
            (1, StepStatus::Superseded, Some(false)),
            (2, StepStatus::Superseded, Some(false)),
        ],
        "the judge's pick selected over three reopened members"
    );
    for member in &stopped {
        assert_eq!(candidate(&steps, 0, 1, member.fanout_index).id, member.id);
        assert_eq!(
            opening_of(&orch, run, member.id).await,
            Some(htui_core::model::StepOpening::Resumed)
        );
        assert_eq!(
            prompts_in(&events_of(&orch, member.id).await),
            1,
            "no second prompt row"
        );
    }
}

/// [`a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict`]'s shape: `ANA-2`'s `research`
/// fanned out three ways with `agy` judging, the judge's walk dropped after call 1's `done` (both
/// calls' documents written, each naming candidate 0), and the stop settled: the run is `stopped`
/// over its `stopped` judge.
pub(super) async fn stopped_judge<O: Orchestrate>(orch: &O) -> (RunId, RunStep) {
    primary_repo(orch).await;
    fan_research(orch, Gate::Never, false).await;
    set_judge(orch, ids::HTUI_ANA_2).await;
    research_candidates(orch, 1);
    judge_both(orch, "research", 1, 0, "first");
    let stalled = orch.stall_after_done("research:judge", 1, Some((-1, 1)), true);
    let run = crash(orch, ids::HTUI_ANA_2, &stalled).await;
    settled_stopped(orch, run).await;
    let judge = judge_of(&steps_of(orch, run).await, 0, 1)
        .expect("the judge ran")
        .clone();
    assert_eq!(judge.status, StepStatus::Stopped, "the judge row stopped");
    (run, judge)
}

/// MOD-125 M3 D4, D9: a stopped judge re-runs fresh on its own row, both calls, on its continuing
/// log (no second prompt row, each call's text a follow-up, no session reopened), and the
/// verdict is read from the documents the re-run wrote, never the stopped attempt's.
pub(super) async fn a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, judge) = stopped_judge(&orch).await;
    let before = events_of(&orch, judge.id).await;
    assert!(
        promote::banner(&before).is_some(),
        "the stopped judge's log holds a banner, which a judge never reopens"
    );
    assert_eq!(forecast_of(&orch, &judge).await, promote::StepResume::Rerun);
    // The re-run's verdict differs from the stopped attempt's.
    judge_both(&orch, "research", 1, 2, "third");

    let resumed = orch.resume_stopped(run).await;
    assert!(
        matches!(&resumed, Ok(Some(rest)) if rest.run == RunStatus::Done),
        "{resumed:?}"
    );
    let steps = steps_of(&orch, run).await;
    let after = judge_of(&steps, 0, 1).expect("the judge row stays");
    assert_eq!(
        (after.id, after.attempt, after.status),
        (judge.id, 1, StepStatus::Done),
        "the same judge row, done"
    );
    assert_eq!(
        slot_of(&steps, 0, 1)
            .into_iter()
            .map(|(index, _, selected)| (index, selected))
            .collect::<Vec<_>>(),
        [(0, Some(false)), (1, Some(false)), (2, Some(true))],
        "the re-run's verdict selected"
    );
    assert_eq!(opening_of(&orch, run, judge.id).await, None, "no resume");
    for call in 0..2 {
        assert_eq!(
            orch.spec_for(&SessionKey {
                phase: "research:judge",
                attempt: 1,
                fanout_index: -1,
                call,
            })
            .expect("both calls ran again")
            .resume,
            None,
            "call {call} is fresh"
        );
    }
    let events = events_of(&orch, judge.id).await;
    assert_eq!(prompts_in(&events), 1, "no second prompt row");
    assert_eq!(
        follow_ups_in(&events).len(),
        follow_ups_in(&before).len() + 2,
        "each re-run call's text is a follow-up"
    );
}
