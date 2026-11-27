//! MOD-139 M3 T3, R1 integrate.

use super::*;

// -- MOD-139 M3 T3: integrate runs, fails and recovers (D1-D9, Confirm 2(a), 3) ----------------

/// MOD-139 M3 T3's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn integrate_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_divided_run_lands_one_integrate_merge" => {
            Box::pin(a_divided_run_lands_one_integrate_merge(harness))
        }
        "a_conflicted_premerge_reaches_the_agent_and_the_run_lands" => Box::pin(
            a_conflicted_premerge_reaches_the_agent_and_the_run_lands(harness),
        ),
        "an_unmerged_part_fails_integrate_incomplete_and_retries" => Box::pin(
            an_unmerged_part_fails_integrate_incomplete_and_retries(harness),
        ),
        "an_unmerged_part_with_a_fails_edge_re_plans_to_revision_one" => Box::pin(
            an_unmerged_part_with_a_fails_edge_re_plans_to_revision_one(harness),
        ),
        "an_integrate_verify_fail_retries_the_integrate" => {
            Box::pin(an_integrate_verify_fail_retries_the_integrate(harness))
        }
        "a_crash_mid_premerge_re_prepares_and_re_runs" => {
            Box::pin(a_crash_mid_premerge_re_prepares_and_re_runs(harness))
        }
        "a_crash_after_an_unmerged_session_fails_rather_than_lands" => Box::pin(
            a_crash_after_an_unmerged_session_fails_rather_than_lands(harness),
        ),
        "a_crash_after_integrate_done_lands_through_the_frontier" => Box::pin(
            a_crash_after_integrate_done_lands_through_the_frontier(harness),
        ),
        "a_shared_serialized_integrate_prepares_from_the_base_refs" => Box::pin(
            a_shared_serialized_integrate_prepares_from_the_base_refs(harness),
        ),
        "a_dirty_in_place_integrate_parks_on_recovery" => {
            Box::pin(a_dirty_in_place_integrate_parks_on_recovery(harness))
        }
        "approving_an_integrate_incomplete_park_is_refused" => {
            Box::pin(approving_an_integrate_incomplete_park_is_refused(harness))
        }
        "a_premerge_refusal_fails_the_integrate_and_the_run" => {
            Box::pin(a_premerge_refusal_fails_the_integrate_and_the_run(harness))
        }
        "promoting_an_integrate_step_is_refused" => {
            Box::pin(promoting_an_integrate_step_is_refused(harness))
        }
        "skipping_an_integrate_park_with_an_unmerged_part_is_refused" => Box::pin(
            skipping_an_integrate_park_with_an_unmerged_part_is_refused(harness),
        ),
        "an_exhausted_integrate_park_is_rejected_not_retried" => {
            Box::pin(an_exhausted_integrate_park_is_rejected_not_retried(harness))
        }
        "an_integrate_read_error_on_recovery_fails_the_run" => {
            Box::pin(an_integrate_read_error_on_recovery_fails_the_run(harness))
        }
        _ => return None,
    })
}

/// The latest integrate row (`role = integrate`).
///
/// # Panics
/// When the run holds none.
pub(super) fn integrate_of(steps: &[RunStep]) -> RunStep {
    steps
        .iter()
        .filter(|step| step.role == StepRole::Integrate)
        .max_by_key(|step| step.attempt)
        .cloned()
        .expect("the walk created the integrate row")
}

/// `(attempt, status)` of every integrate row, in attempt order.
pub(super) fn integrate_rows(steps: &[RunStep]) -> Vec<(i32, StepStatus)> {
    rows_of_role(steps, StepRole::Integrate)
        .into_iter()
        .map(|row| (row.attempt, row.status))
        .collect()
}

/// That `run` walked to its real end: `done`, no failure, nothing left to walk.
pub(super) async fn finished<O: Orchestrate>(orch: &O, run: RunId) {
    let row = run_of(orch, run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Done, None),
        "{row:?}"
    );
    assert_eq!(
        crate::walk::ready(&snapshot_of(orch, run).await, &steps_of(orch, run).await),
        [crate::status::Cursor::Finished]
    );
}

/// The item's notes with the step each was written via.
pub(super) async fn notes_via<O: Orchestrate>(
    orch: &O,
    item: ItemId,
) -> Vec<(String, Option<StepId>)> {
    orch.store()
        .notes(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| (note.body, note.via_step_id))
        .collect()
}

/// The session key of `phase`'s `attempt`, fan-out index 0, first call.
pub(super) fn attempt_of(phase: &str, attempt: i32) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt,
        fanout_index: 0,
        call: 0,
    }
}

/// The premerge note of `step` (`via_step_id` it), its header ``premerge `implement` attempt
/// <n>:`` (D4).
///
/// # Panics
/// When there is not exactly one.
pub(super) async fn premerge_note_of<O: Orchestrate>(orch: &O, step: &RunStep) -> String {
    let head = format!("premerge `implement` attempt {}:\n", step.attempt);
    let notes: Vec<String> = notes_via(orch, ids::HTUI_FEAT_3)
        .await
        .into_iter()
        .filter(|(body, via)| body.starts_with(&head) && *via == Some(step.id))
        .map(|(body, _)| body)
        .collect();
    assert_eq!(notes.len(), 1, "one premerge note per attempt: {notes:?}");
    notes[0].clone()
}

/// MOD-139 M3 D1, D3, D7 (ruling R-3): a two-part divided run walks to its end. Integrate runs as
/// a session step at position 3, prepared from the plan's `base_refs` (the slot), pre-merges the
/// two parts in plan order, is post-checked after its capture and lands alone, as the run's third
/// reconcile (`prd`, `plan`, integrate, `review`): the ordinal case 8 stalls. Its prompt carries
/// the `premerge` and `parts` sections and the item the premerge note, via integrate.
pub(super) async fn a_divided_run_lands_one_integrate_merge<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let repo = primary_repo(&orch).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    finished(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    let integrate = integrate_of(&steps);
    assert_eq!(
        (
            integrate.position,
            integrate.role,
            integrate.attempt,
            integrate.status
        ),
        (3, StepRole::Integrate, 1, StepStatus::Done)
    );
    let trees = trees_of(&orch, integrate.id).await;
    assert_eq!(trees.len(), 1, "{trees:?}");
    assert_eq!(
        trees[0].base_ref,
        base_ref_of(&orch, run, repo).await,
        "integrate prepares from the plan's base_refs (D1's slot)"
    );

    let log = call_log_of(&orch, run).await;
    let own: Vec<&str> = log
        .iter()
        .filter(|call| call.ends_with(" 3/1/0"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        own,
        [
            "prepare 3/1/0",
            "premerge 3/1/0",
            "capture 3/1/0",
            "unmerged 3/1/0",
            "reconcile 3/1/0",
        ],
        "{log:?}"
    );
    let landings: Vec<&str> = log
        .iter()
        .filter(|call| call.starts_with("reconcile "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        landings,
        [
            "reconcile 0/1/0",
            "reconcile 1/1/0",
            "reconcile 3/1/0",
            "reconcile 4/1/0",
        ],
        "ruling R-3: integrate's landing is the run's third reconcile; parts never land"
    );
    let parts: Vec<StepId> = parts_of(&steps, planner_of(&steps).id)
        .iter()
        .map(|part| part.id)
        .collect();
    let reconciles = orch.isolator().reconciles();
    assert_eq!(
        reconciles
            .iter()
            .filter(|(winner, _)| *winner == integrate.id)
            .count(),
        1,
        "{reconciles:?}"
    );
    assert!(
        reconciles
            .iter()
            .all(|(winner, siblings)| !parts.contains(winner)
                && siblings.iter().all(|sibling| !parts.contains(sibling))),
        "no part lands: {reconciles:?}"
    );
    assert_eq!(
        orch.isolator().premerge_requests(),
        [(integrate.id, parts.clone())],
        "the done parts, in plan order"
    );
    assert_eq!(
        orch.isolator().unmerged_requests(),
        [(integrate.id, parts)],
        "the post-check reads every done part"
    );

    let sections = prompt_sections(&orch, integrate.id).await;
    assert_eq!(
        sections.get(..3),
        Some(&["template", "premerge", "parts"].map(String::from)[..]),
        "{sections:?}"
    );
    let text = prompt_text(&orch, integrate.id).await;
    assert!(text.contains("key=\"api\""), "{text}");
    assert!(text.contains("key=\"ui\""), "{text}");
    let note = premerge_note_of(&orch, &integrate).await;
    assert!(note.contains("- part `api` "), "{note}");
    assert!(note.contains("- part `ui` "), "{note}");
}

/// MOD-139 M3 D3, D4, D5: a conflicting part reaches the agent as the premerge section and the
/// note, its paths in byte order; the orchestrator writes no resolution (no isolator call
/// between the pre-merge and the capture), and the run lands.
pub(super) async fn a_conflicted_premerge_reaches_the_agent_and_the_run_lands<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    primary_repo(&orch).await;
    orch.isolator()
        .conflict_premerge("ui", &["src/ui/b.rs", "src/ui/a.rs"]);

    let (run, result) = start_divided(&orch).await;
    result.expect("a conflict is the agent's work, not an error");
    finished(&orch, run).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    let text = prompt_text(&orch, integrate.id).await;
    let note = premerge_note_of(&orch, &integrate).await;
    for body in [&text, &note] {
        let at = body
            .find("- part `ui` ")
            .unwrap_or_else(|| panic!("the conflicted part is named: {body}"));
        assert!(
            body[at..].contains(
                "conflicted, merge aborted; conflicted paths:\n  - src/ui/a.rs\n  - src/ui/b.rs"
            ),
            "{body}"
        );
    }
    let log = call_log_of(&orch, run).await;
    let premerge = log
        .iter()
        .position(|call| call == "premerge 3/1/0")
        .expect("integrate pre-merged");
    assert_eq!(
        log.get(premerge + 1).map(String::as_str),
        Some("capture 3/1/0"),
        "the orchestrator writes no resolution: {log:?}"
    );
}

/// MOD-139 M3 D6: a part the post-check finds unmerged fails integrate `integrate_incomplete`,
/// which retries as any failed step does; the retry pre-merges again, passes and lands.
pub(super) async fn an_unmerged_part_fails_integrate_incomplete_and_retries<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    orch.isolator().script_unmerged(&["ui"]);

    let (run, result) = start_divided(&orch).await;
    result.expect("the retried integrate lands");
    finished(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        integrate_rows(&steps),
        [(1, StepStatus::Failed), (2, StepStatus::Done)]
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|note| note
            == "step `implement` attempt 1: integrate_incomplete: part `ui` of `implement` is \
                not merged"),
        "{notes:?}"
    );
    let log = call_log_of(&orch, run).await;
    for entry in ["premerge 3/2/0", "unmerged 3/2/0", "reconcile 3/2/0"] {
        assert!(log.iter().any(|call| call == entry), "{entry}: {log:?}");
    }
    assert!(
        !log.iter().any(|call| call == "reconcile 3/1/0"),
        "the failed attempt never lands: {log:?}"
    );
    assert_eq!(orch.isolator().premerge_requests().len(), 2);
}

/// MOD-139 M3 D6: with no attempt left, an unmerged part takes the divided node's `fails` edge
/// (found by its name, `implement`): the region is retired, the planner re-plans revision 1, and
/// integrate's next attempt pre-merges revision 1's parts and lands.
pub(super) async fn an_unmerged_part_with_a_fails_edge_re_plans_to_revision_one<H: CaseHarness>(
    harness: &H,
) {
    use htui_core::model::PlanStatus;

    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 0;
    })
    .await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "implement",
        "plan",
        EdgeKind::Fails,
        None,
        Some(1),
    )
    .await;
    orch.isolator().script_unmerged(&["ui"]);

    let (run, result) = start_divided(&orch).await;
    result.expect("the loop re-plans and lands");
    finished(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    let mut plan: Vec<(i32, StepStatus)> = steps
        .iter()
        .filter(|step| step.position == 1)
        .map(|step| (step.attempt, step.status))
        .collect();
    plan.sort_by_key(|(attempt, _)| *attempt);
    assert_eq!(
        plan,
        [(1, StepStatus::Superseded), (2, StepStatus::Done)],
        "the loop target ran again"
    );
    let planners = rows_of_role(&steps, StepRole::Planner);
    assert_eq!(
        planners
            .iter()
            .map(|row| (row.attempt, row.status))
            .collect::<Vec<_>>(),
        [(1, StepStatus::Superseded), (2, StepStatus::Done)]
    );
    let (first, second) = (&planners[0], &planners[1]);
    assert_eq!(
        part_shape(&steps, first.id),
        [
            shaped("implement/api", 1, StepStatus::Superseded, 5),
            shaped("implement/ui", 1, StepStatus::Superseded, 6),
        ],
        "the retired planner's parts are retired with it"
    );
    assert_eq!(
        part_shape(&steps, second.id),
        [
            shaped("implement/api@1", 1, StepStatus::Done, 7),
            shaped("implement/ui@1", 1, StepStatus::Done, 8),
        ]
    );
    let mut plans = plans_of(&orch, run).await;
    plans.sort_by_key(|plan| plan.revision);
    assert_eq!(
        plans
            .iter()
            .map(|plan| (plan.revision, plan.status, plan.base_position))
            .collect::<Vec<_>>(),
        [(0, PlanStatus::Abandoned, 5), (1, PlanStatus::Admitted, 7)]
    );
    assert_eq!(
        integrate_rows(&steps),
        [(1, StepStatus::Cancelled), (2, StepStatus::Done)],
        "the failed integrate, the loop's source, is retired; its next attempt lands"
    );
    let revision_one: Vec<StepId> = parts_of(&steps, second.id)
        .iter()
        .map(|part| part.id)
        .collect();
    let requests = orch.isolator().premerge_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(
        requests[1].1, revision_one,
        "the second pre-merge names the @1 parts"
    );
}

/// MOD-139 M3 D6 (P-16): a `verify_command` failure on integrate retries it; the post-check ran
/// first (its log entry), and verify's failure is the settle's word, the parts being merged.
pub(super) async fn an_integrate_verify_fail_retries_the_integrate<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
        phase.verify_command = Some("cargo test".to_owned());
    })
    .await;
    // `prd`, `plan`, then integrate twice; a part never verifies (M2 D4).
    for report in [
        FakeVerifier::pass(),
        FakeVerifier::pass(),
        FakeVerifier::fail(1),
        FakeVerifier::pass(),
    ] {
        orch.verifier().script_report(report);
    }

    let (run, result) = start_divided(&orch).await;
    result.expect("the retried integrate lands");
    finished(&orch, run).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        integrate_rows(&steps),
        [(1, StepStatus::Failed), (2, StepStatus::Done)]
    );
    let first = &rows_of_role(&steps, StepRole::Integrate)[0];
    assert_eq!(first.verify_outcome, Some(VerifyOutcome::Fail));
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|note| note == "step `implement` attempt 1: verify_outcome: fail"),
        "{notes:?}"
    );
    let log = call_log_of(&orch, run).await;
    assert!(
        log.iter().any(|call| call == "unmerged 3/1/0"),
        "the post-check ran before verify's settle reading: {log:?}"
    );
}

/// MOD-139 M3 D8: a crash mid-pre-merge (`worktree`) leaves integrate `running` with its tree and
/// no session; recovery resets it, fails it `interrupted` and admits the next attempt, which
/// re-prepares, re-runs the pre-merge and lands. One integrate session in all.
pub(super) async fn a_crash_mid_premerge_re_prepares_and_re_runs<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    primary_repo(&orch).await;
    let stall = orch.isolator().stall_nth_premerge(1);
    let run = crash_divided(&orch, &[stall]).await;
    let first = integrate_of(&steps_of(&orch, run).await);
    assert_eq!((first.attempt, first.status), (1, StepStatus::Running));
    assert!(
        orch.spec_for(&session("implement", 0)).is_none(),
        "the crash beat the session"
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let steps = steps_of(&other, run).await;
    let first = &rows_of_role(&steps, StepRole::Integrate)[0];
    assert_eq!(
        (first.attempt, first.status, first.gate_note.as_deref()),
        (1, StepStatus::Failed, Some("interrupted"))
    );
    other
        .resume(run)
        .await
        .expect("the resumed walk lands integrate");
    finished(&other, run).await;
    assert_eq!(
        integrate_rows(&steps_of(&other, run).await),
        [(1, StepStatus::Failed), (2, StepStatus::Done)]
    );
    let log = call_log_of(&other, run).await;
    for entry in ["prepare 3/2/0", "premerge 3/2/0"] {
        assert!(log.iter().any(|call| call == entry), "{entry}: {log:?}");
    }
    assert!(other.spec_for(&attempt_of("implement", 2)).is_some());
    assert!(
        other.spec_for(&session("implement", 0)).is_none(),
        "one integrate session"
    );
}

/// MOD-139 M3 D8: a crash after integrate's session wrote its output, with a part the
/// post-check finds unmerged, fails integrate on recovery (`integrate_incomplete`, no attempt
/// left) rather than landing it: the check runs before the landing.
pub(super) async fn a_crash_after_an_unmerged_session_fails_rather_than_lands<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 0;
    })
    .await;
    let stalled = orch.stall_after_done("implement", 1, None, true);
    let run = crash_divided(&orch, &[stalled]).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(integrate.status, StepStatus::Running);

    let other = orch.restarted();
    other.isolator().script_unmerged(&["ui"]);
    let failure = RunFailure::IntegrateIncomplete {
        node: "implement".to_owned(),
        parts: vec!["ui".to_owned()],
    };
    let next = adopted_next(&other, run).await;
    let Next::Finished(rest) = next else {
        panic!("the sweep ends the run, not {next:?}");
    };
    assert_eq!(
        (rest.run, rest.failure.as_ref()),
        (RunStatus::Failed, Some(&failure))
    );
    assert_eq!(
        run_of(&other, run).await.failure,
        Some("integrate_incomplete: part `ui` of `implement` is not merged".to_owned())
    );
    assert_eq!(
        integrate_of(&steps_of(&other, run).await).status,
        StepStatus::Failed
    );
    assert!(
        !other
            .isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == integrate.id),
        "integrate never lands"
    );
    let requests = other.isolator().unmerged_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].0, integrate.id);
}

/// MOD-139 M3 D8 (ruling R-3): a crash after integrate is `done` but before its landing (the
/// run's third reconcile, pinned by case 1) lands it through the frontier, once, with no twin
/// session; the resumed walk finishes the run.
pub(super) async fn a_crash_after_integrate_done_lands_through_the_frontier<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    primary_repo(&orch).await;
    let stall = orch.isolator().stall_nth_reconcile(3);
    let run = crash_divided(&orch, &[stall]).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(integrate.status, StepStatus::Done, "done, not yet landed");

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let landed = |orch: &FakeIsolator| {
        orch.reconciles()
            .iter()
            .filter(|(winner, _)| *winner == integrate.id)
            .count()
    };
    assert_eq!(landed(other.isolator()), 1, "the frontier lands integrate");
    other
        .resume(run)
        .await
        .expect("the resumed walk runs the review");
    finished(&other, run).await;
    assert_eq!(landed(other.isolator()), 1, "landed once");
    assert!(
        other.spec_for(&session("implement", 0)).is_none(),
        "no twin session"
    );
    assert_eq!(
        integrate_rows(&steps_of(&other, run).await),
        [(1, StepStatus::Done)]
    );
}

/// MOD-139 M3 D9: under `shared_serialized`, a crash before the parts round's end reset leaves
/// the primary wherever the last part was; integrate prepares from the plan's `base_refs`
/// anyway, so the reset no longer matters.
pub(super) async fn a_shared_serialized_integrate_prepares_from_the_base_refs<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.isolation = Some(Isolation::SharedSerialized);
    })
    .await;
    let repo = primary_repo(&orch).await;
    let stall = orch.isolator().stall_nth_reset(1);
    let run = crash_divided(&orch, &[stall]).await;
    let log = call_log_of(&orch, run).await;
    assert_eq!(
        log.last().map(String::as_str),
        Some("reset 6/1/0"),
        "{log:?}"
    );
    assert!(
        rows_of_role(&steps_of(&orch, run).await, StepRole::Integrate).is_empty(),
        "no integrate row before the round ends"
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    other
        .resume(run)
        .await
        .expect("the resumed walk lands integrate");
    finished(&other, run).await;
    let integrate = integrate_of(&steps_of(&other, run).await);
    let trees = trees_of(&other, integrate.id).await;
    assert_eq!(trees.len(), 1, "{trees:?}");
    assert_eq!(
        trees[0].base_ref,
        base_ref_of(&other, run, repo).await,
        "D9: integrate prepares from base_refs"
    );
    assert_eq!(other.isolator().in_place_overlaps(), 0);
}

/// MOD-139 M3 D8 (plan D93): an in-place integrate the crash caught before its output, whose
/// tree the reset refuses as dirty, parks the run `interrupted, tree not reset`; a resume
/// re-parks and no attempt 2 is made over the tree.
pub(super) async fn a_dirty_in_place_integrate_parks_on_recovery<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.isolation = Some(Isolation::SharedSerialized);
        phase.retry_limit = 1;
    })
    .await;
    primary_repo(&orch).await;
    let stalled = orch.stall_after_done("implement", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;

    let other = orch.restarted();
    other
        .isolator()
        .script_reset_refusal("dirty_tree_not_reset: src/ui/a.rs");
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    let parked = Rest {
        run: RunStatus::AwaitingApproval,
        position: Some(3),
        failure: Some(RunFailure::Interrupted {
            phase: "implement".to_owned(),
            reset: false,
        }),
    };
    assert_eq!(adopted[0].next, Next::Parked(parked), "{adopted:?}");
    let integrate = integrate_of(&steps_of(&other, run).await);
    assert_eq!(
        (integrate.status, integrate.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted, tree not reset"))
    );
    let resumed = other
        .resume(run)
        .await
        .expect("a parked run resumes to its rest");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(3),
                ..
            })
        ),
        "{resumed:?}"
    );
    assert_eq!(
        integrate_rows(&steps_of(&other, run).await),
        [(1, StepStatus::Failed)],
        "no attempt 2 over the tree"
    );
}

/// MOD-139 M3 Confirm 3 (P-1..P-3): a failed integrate parked on `integrate_incomplete` (the
/// node gated `on_failure`) refuses approve, skip and promote, which would land it without a
/// part, and moves no row; retry runs the next attempt, which lands.
pub(super) async fn approving_an_integrate_incomplete_park_is_refused<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.gate = Gate::OnFailure;
    })
    .await;
    orch.isolator().script_unmerged(&["ui"]);

    let (run, result) = start_divided(&orch).await;
    let outcome = result.expect("a park is a rest");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3))
    );
    let before = steps_of(&orch, run).await;
    let integrate = integrate_of(&before);
    assert_eq!(integrate.status, StepStatus::AwaitingApproval);
    for command in [
        Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Approved,
        },
        Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Skipped,
        },
        Command::PromoteStep {
            run,
            step: integrate.id,
            chat_open: false,
        },
    ] {
        let refused = orch
            .dispatch(command.clone())
            .await
            .expect_err("a missing part is never routed around");
        assert!(
            matches!(
                refused,
                EngineError::IntegrateIncomplete { step } if step == integrate.id
            ),
            "{command:?}: {refused:?}"
        );
        assert_eq!(
            refused.to_string(),
            format!(
                "step {} is parked on integrate_incomplete: approving, skipping or promoting it \
                 would land it without a part; retry or reject it instead",
                integrate.id
            )
        );
    }
    assert_eq!(steps_of(&orch, run).await, before, "no row moved");

    orch.dispatch(Command::RetryStep {
        run,
        step: integrate.id,
    })
    .await
    .expect("retry is the way on");
    finished(&orch, run).await;
    let rows = integrate_rows(&steps_of(&orch, run).await);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1], (2, StepStatus::Done));
}

/// MOD-139 M3 D3: a pre-merge that errors (here refused) fails integrate and the run through
/// `walk_step`'s hard failure, as a prepare error does: no retry, no session, no capture.
pub(super) async fn a_premerge_refusal_fails_the_integrate_and_the_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    orch.isolator().refuse_premerge("premerge refused");

    let (run, result) = start_divided(&orch).await;
    assert!(
        matches!(
            &result,
            Err(EngineError::Isolate(crate::isolate::IsolateError::Refused(reason)))
                if reason == "premerge refused"
        ),
        "{result:?}"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|text| text.contains("premerge refused")),
        "{row:?}"
    );
    assert_eq!(
        integrate_rows(&steps_of(&orch, run).await),
        [(1, StepStatus::Failed)],
        "no retry"
    );
    let log = call_log_of(&orch, run).await;
    assert!(log.iter().any(|call| call == "premerge 3/1/0"), "{log:?}");
    assert!(!log.iter().any(|call| call == "capture 3/1/0"), "{log:?}");
    assert!(
        orch.spec_for(&session("implement", 0)).is_none(),
        "no integrate session"
    );
}

/// MOD-139 M3 ruling R-1: no integrate row is promoted, parked on an `ok` settle (gated
/// `always`) included, since an accepted promotion would land it before its post-check; the
/// answer lands it.
pub(super) async fn promoting_an_integrate_step_is_refused<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.gate = Gate::Always;
    })
    .await;

    let (run, result) = start_divided(&orch).await;
    let outcome = result.expect("a park is a rest");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3))
    );
    let before = steps_of(&orch, run).await;
    let integrate = integrate_of(&before);
    assert_eq!(integrate.status, StepStatus::AwaitingApproval);
    let refused = orch
        .dispatch(Command::PromoteStep {
            run,
            step: integrate.id,
            chat_open: false,
        })
        .await
        .expect_err("integrate lands only through its own settle");
    assert!(
        matches!(refused, EngineError::PromoteIntegrate { step } if step == integrate.id),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        format!(
            "step {} is an integrate step: promoting it would land it without its post-check; \
             answer or retry it instead",
            integrate.id
        )
    );
    assert_eq!(steps_of(&orch, run).await, before, "no row moved");

    let rest = answer_at(&orch, run, 3, GateAnswer::Approved).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    finished(&orch, run).await;
}

/// MOD-139 M3 Confirm 3 (T3 repair 2): a park whose settle outranks the post-check (here
/// `missing_output`, the node gated `on_failure`) does not name the unmerged part in its note, so a
/// landing answer re-runs the post-check over the step's recorded capture. The skip is refused
/// while a part is unmerged; approve wants the document first; no row moves, nothing lands; retry
/// runs the next attempt, which lands.
pub(super) async fn skipping_an_integrate_park_with_an_unmerged_part_is_refused<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.gate = Gate::OnFailure;
    })
    .await;
    // The session's post-check, then the skip's re-check over the same capture.
    orch.isolator().script_unmerged(&["ui"]);
    orch.isolator().script_unmerged(&["ui"]);
    orch.script("implement", 1, ScriptedStep::done_without_output());

    let (run, result) = start_divided(&orch).await;
    let outcome = result.expect("a park is a rest");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3))
    );
    let before = steps_of(&orch, run).await;
    let integrate = integrate_of(&before);
    assert_eq!(integrate.status, StepStatus::AwaitingApproval);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|note| note == "step `implement` attempt 1: missing_output"),
        "the missing document outranks the post-check: {notes:?}"
    );
    assert!(
        !notes
            .iter()
            .any(|note| note.contains("integrate_incomplete")),
        "{notes:?}"
    );

    let approved = orch
        .dispatch(Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("approve wants the document");
    assert!(
        matches!(
            approved,
            EngineError::MissingOutputForApproval { step, .. } if step == integrate.id
        ),
        "{approved:?}"
    );
    let skipped = orch
        .dispatch(Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Skipped,
        })
        .await
        .expect_err("a missing part is never routed around");
    assert!(
        matches!(
            &skipped,
            EngineError::IntegrateUnmerged { step, node, parts }
                if *step == integrate.id && node == "implement" && parts == &["ui".to_owned()]
        ),
        "{skipped:?}"
    );
    assert_eq!(
        skipped.to_string(),
        format!(
            "step {}: integrate_incomplete: part `ui` of `implement` is not merged; approving or \
             skipping it would land it without a part; retry or reject it instead",
            integrate.id
        )
    );
    assert_eq!(steps_of(&orch, run).await, before, "no row moved");
    let log = call_log_of(&orch, run).await;
    assert_eq!(
        log.iter().filter(|call| *call == "unmerged 3/1/0").count(),
        2,
        "the session's post-check, then the skip's: {log:?}"
    );
    assert!(
        !log.iter().any(|call| call == "reconcile 3/1/0"),
        "the park never lands: {log:?}"
    );

    orch.dispatch(Command::RetryStep {
        run,
        step: integrate.id,
    })
    .await
    .expect("retry is the way on");
    finished(&orch, run).await;
    let rows = integrate_rows(&steps_of(&orch, run).await);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1], (2, StepStatus::Done));
    let log = call_log_of(&orch, run).await;
    assert!(
        log.iter().any(|call| call == "reconcile 3/2/0"),
        "the retry lands: {log:?}"
    );
}

// -- MOD-139 M3 R1: the review's two findings (rulings R-5, R-6) -------------------------------

/// The divided FEAT-3 run parked on `integrate_incomplete` with no retry left (`retry_limit` 0,
/// gated `on_failure`), `fails` edge back to `plan` or not: its id and the parked integrate.
pub(super) async fn exhausted_park<O: Orchestrate>(orch: &O, fails_edge: bool) -> (RunId, RunStep) {
    divided_feat_3(orch, &[("api", None), ("ui", None)], |phase| {
        phase.gate = Gate::OnFailure;
        phase.retry_limit = 0;
    })
    .await;
    if fails_edge {
        add_edge(
            orch,
            ids::HTUI_FEAT_3,
            "implement",
            "plan",
            EdgeKind::Fails,
            None,
            Some(1),
        )
        .await;
    }
    orch.isolator().script_unmerged(&["ui"]);
    let (run, result) = start_divided(orch).await;
    let outcome = result.expect("a park is a rest");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3))
    );
    let integrate = integrate_of(&steps_of(orch, run).await);
    assert_eq!(
        (integrate.attempt, integrate.status),
        (1, StepStatus::AwaitingApproval)
    );
    (run, integrate)
}

/// MOD-139 M3 R1 (ruling R-5, blueprint P-2): an `integrate_incomplete` park with the retry
/// budget spent is not exempted from it: retry is refused `RetryExhausted`; approve, skip and
/// promote are refused naming retry or reject, and no row moves; reject is the way on. With a
/// `fails` edge it re-plans to revision 1 and the run lands; without one the run ends `rejected`
/// and integrate never lands.
pub(super) async fn an_exhausted_integrate_park_is_rejected_not_retried<H: CaseHarness>(
    harness: &H,
) {
    use htui_core::model::PlanStatus;

    let rejected = || GateAnswer::Rejected {
        note: "a part is missing".to_owned(),
    };
    let orch = harness.fresh();
    let (run, integrate) = exhausted_park(&orch, false).await;
    let before = steps_of(&orch, run).await;
    let retried = orch
        .dispatch(Command::RetryStep {
            run,
            step: integrate.id,
        })
        .await
        .expect_err("the budget is spent");
    assert!(
        matches!(
            retried,
            EngineError::RetryExhausted { step, attempt: 1, retry_limit: 0 } if step == integrate.id
        ),
        "{retried:?}"
    );
    for command in [
        Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Approved,
        },
        Command::AnswerGate {
            run,
            step: integrate.id,
            answer: GateAnswer::Skipped,
        },
        Command::PromoteStep {
            run,
            step: integrate.id,
            chat_open: false,
        },
    ] {
        let refused = orch
            .dispatch(command.clone())
            .await
            .expect_err("a missing part is never routed around");
        assert!(
            matches!(refused, EngineError::IntegrateIncomplete { step } if step == integrate.id),
            "{command:?}: {refused:?}"
        );
        assert_eq!(
            refused.to_string(),
            format!(
                "step {} is parked on integrate_incomplete: approving, skipping or promoting it \
                 would land it without a part; retry or reject it instead",
                integrate.id
            )
        );
    }
    assert_eq!(steps_of(&orch, run).await, before, "no row moved");
    let rest = answer_at(&orch, run, 3, rejected()).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (
            RunStatus::Failed,
            Some(3),
            Some(RunFailure::Rejected {
                phase: "implement".to_owned()
            })
        )
    );
    let row = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(
        (row.attempt, row.status, row.gate_outcome),
        (1, StepStatus::Failed, Some(GateOutcome::Rejected))
    );
    assert!(
        !orch
            .isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == integrate.id),
        "integrate never lands"
    );

    let looped = harness.fresh();
    let (run, integrate) = exhausted_park(&looped, true).await;
    let retried = looped
        .dispatch(Command::RetryStep {
            run,
            step: integrate.id,
        })
        .await
        .expect_err("the budget is spent, edge or not");
    assert!(
        matches!(retried, EngineError::RetryExhausted { .. }),
        "{retried:?}"
    );
    answer_at(&looped, run, 3, rejected()).await;
    finished(&looped, run).await;
    let steps = steps_of(&looped, run).await;
    let planners = rows_of_role(&steps, StepRole::Planner);
    assert_eq!(
        planners
            .iter()
            .map(|row| (row.attempt, row.status))
            .collect::<Vec<_>>(),
        [(1, StepStatus::Superseded), (2, StepStatus::Done)],
        "the reject took the `fails` edge"
    );
    let mut plans = plans_of(&looped, run).await;
    plans.sort_by_key(|plan| plan.revision);
    assert_eq!(
        plans
            .iter()
            .map(|plan| (plan.revision, plan.status))
            .collect::<Vec<_>>(),
        [(0, PlanStatus::Abandoned), (1, PlanStatus::Admitted)]
    );
    let rows = integrate_rows(&steps);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows[1],
        (2, StepStatus::Done),
        "revision 1's integrate lands"
    );
}

/// MOD-139 M3 R1 (ruling R-6): integrate's recovery re-runs the post-check; an isolator error
/// reading it fails the step and the run, as the walk fails a live step's error (`fail_hard`),
/// rather than escaping the recovery, which would note the item and release the lease for every
/// later sweep to adopt and fail again. No retry, whatever the budget; the next sweep adopts
/// nothing and notes nothing.
pub(super) async fn an_integrate_read_error_on_recovery_fails_the_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    let stalled = orch.stall_after_done("implement", 1, None, true);
    let run = crash_divided(&orch, &[stalled]).await;
    let integrate = integrate_of(&steps_of(&orch, run).await);
    assert_eq!(integrate.status, StepStatus::Running);

    let other = orch.restarted();
    other.isolator().fail_unmerged("unmerged unreadable");
    let next = adopted_next(&other, run).await;
    assert_eq!(
        next,
        Next::Finished(Rest {
            run: RunStatus::Failed,
            position: Some(3),
            failure: None,
        })
    );
    let row = run_of(&other, run).await;
    assert_eq!(row.status, RunStatus::Failed, "{row:?}");
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|text| text.contains("unmerged unreadable")),
        "{row:?}"
    );
    assert_eq!(
        integrate_rows(&steps_of(&other, run).await),
        [(1, StepStatus::Failed)],
        "no retry"
    );
    assert!(
        !other
            .isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == integrate.id),
        "integrate never lands"
    );
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    assert!(
        !notes
            .iter()
            .any(|note| note.starts_with("sweep could not recover run")),
        "{notes:?}"
    );
    let again = other.sweep().await.expect("a second sweep runs");
    assert!(again.is_empty(), "nothing left to adopt: {again:?}");
    assert_eq!(
        notes_of(&other, ids::HTUI_FEAT_3).await,
        notes,
        "and nothing noted"
    );
}
