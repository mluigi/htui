//! MOD-138 M3 T3, T4, R1 concurrent branches.

use super::*;

// -- MOD-138 M3 T3: concurrent nodes (plan D1, D3, D4; blueprint A2-A6, A11) --------------------

/// MOD-138 M3 T3's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn concurrency_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_linear_graph_keeps_its_call_order" => {
            Box::pin(a_linear_graph_keeps_its_call_order(harness))
        }
        "two_independent_branches_are_live_at_once" => {
            Box::pin(two_independent_branches_are_live_at_once(harness))
        }
        "three_branches_under_a_cap_of_two_never_run_three" => {
            Box::pin(three_branches_under_a_cap_of_two_never_run_three(harness))
        }
        "a_fan_out_heavier_than_the_cap_runs_alone" => {
            Box::pin(a_fan_out_heavier_than_the_cap_runs_alone(harness))
        }
        "a_join_waits_for_both_predecessors_to_land" => {
            Box::pin(a_join_waits_for_both_predecessors_to_land(harness))
        }
        "two_worktree_landings_into_one_repository_both_land" => {
            Box::pin(two_worktree_landings_into_one_repository_both_land(harness))
        }
        "shared_serialized_branches_never_overlap" => {
            Box::pin(shared_serialized_branches_never_overlap(harness))
        }
        "an_in_place_node_never_overlaps_a_worktree_node" => {
            Box::pin(an_in_place_node_never_overlaps_a_worktree_node(harness))
        }
        "an_owed_selection_lands_before_an_in_place_node" => {
            Box::pin(an_owed_selection_lands_before_an_in_place_node(harness))
        }
        "a_park_on_one_branch_drains_the_other" => {
            Box::pin(a_park_on_one_branch_drains_the_other(harness))
        }
        "a_sibling_parking_on_a_parked_run_parks_its_step_only" => Box::pin(
            a_sibling_parking_on_a_parked_run_parks_its_step_only(harness),
        ),
        "one_answer_of_two_parks_re_parks_without_walking_on" => {
            Box::pin(one_answer_of_two_parks_re_parks_without_walking_on(harness))
        }
        "a_node_ending_the_run_cuts_its_live_sibling" => {
            Box::pin(a_node_ending_the_run_cuts_its_live_sibling(harness))
        }
        "a_park_then_an_end_cancels_the_parked_step" => {
            Box::pin(a_park_then_an_end_cancels_the_parked_step(harness))
        }
        "a_terminal_branch_defers_cleanup_until_its_sibling_settles" => Box::pin(
            a_terminal_branch_defers_cleanup_until_its_sibling_settles(harness),
        ),
        "a_loop_on_one_branch_retires_only_its_region" => {
            Box::pin(a_loop_on_one_branch_retires_only_its_region(harness))
        }
        "a_terminal_branch_defers_cleanup_until_its_sibling_is_cut" => Box::pin(
            a_terminal_branch_defers_cleanup_until_its_sibling_is_cut(harness),
        ),
        "a_terminal_end_cancels_a_sibling_row_created_beside_it" => Box::pin(
            a_terminal_end_cancels_a_sibling_row_created_beside_it(harness),
        ),
        "a_rejection_ending_the_run_cancels_the_other_parked_step" => Box::pin(
            a_rejection_ending_the_run_cancels_the_other_parked_step(harness),
        ),
        "a_loop_owed_beside_its_successor_runs_first" => {
            Box::pin(a_loop_owed_beside_its_successor_runs_first(harness))
        }
        _ => return None,
    })
}

/// The isolator's call log, each step named `position/attempt/fanout_index` and the run `run`.
pub(super) async fn call_log_of<O: Orchestrate>(orch: &O, run: RunId) -> Vec<String> {
    let steps = steps_of(orch, run).await;
    let name = |step: StepId| {
        steps.iter().find(|row| row.id == step).map_or_else(
            || "?".to_owned(),
            |row| format!("{}/{}/{}", row.position, row.attempt, row.fanout_index),
        )
    };
    orch.isolator()
        .call_log()
        .into_iter()
        .map(|call| match call {
            IsolatorCall::Prepare(step) => format!("prepare {}", name(step)),
            IsolatorCall::Capture(step) => format!("capture {}", name(step)),
            IsolatorCall::Reconcile(step) => format!("reconcile {}", name(step)),
            IsolatorCall::Reset(step) => format!("reset {}", name(step)),
            IsolatorCall::Premerge(step) => format!("premerge {}", name(step)),
            IsolatorCall::Unmerged(step) => format!("unmerged {}", name(step)),
            IsolatorCall::Reacquire(step) => format!("reacquire {}", name(step)),
            IsolatorCall::Land(repo) => format!("land {repo}"),
            IsolatorCall::SyncFolders(step) => format!("sync_folders {}", name(step)),
            IsolatorCall::RunBranches => "run_branches".to_owned(),
            IsolatorCall::Cleanup(id) => format!("cleanup {}", if id == run { "run" } else { "?" }),
            IsolatorCall::Release(id) => format!("release {}", if id == run { "run" } else { "?" }),
        })
        .collect()
}

/// MOD-138 M3 D1 (plan risk "a linear graph's behaviour shifts"): a chain still runs one node
/// future at a time, so FEAT-3 walked ungated over a repository makes exactly the isolator calls
/// it made before the concurrent scheduler, in the same order. The literal was recorded on the
/// serial walk (blueprint §7's first TDD step).
pub(super) async fn a_linear_graph_keeps_its_call_order<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    primary_repo(&orch).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        call_log_of(&orch, run).await,
        [
            "prepare 0/1/0",
            "capture 0/1/0",
            "reconcile 0/1/0",
            "prepare 1/1/0",
            "capture 1/1/0",
            "reconcile 1/1/0",
            "prepare 2/1/0",
            "capture 2/1/0",
            "reconcile 2/1/0",
            "prepare 3/1/0",
            "capture 3/1/0",
            "reconcile 3/1/0",
            "cleanup run",
        ],
        "one node future at a time, in position order, cleanup once at the end"
    );
    assert_eq!(orch.live_sessions_high_water(), 1);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 T3: how long a concurrency case waits on held sessions before it calls the walk
/// serial. Real time: the sessions are held by the fake, never by the clock.
pub(super) const HELD: std::time::Duration = std::time::Duration::from_secs(20);

/// `fut` under [`HELD`]: a serial walk never has two held sessions live, so it would wait for ever.
pub(super) async fn within<F: Future>(fut: F, what: &str) -> F::Output {
    tokio::time::timeout(HELD, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: the walk did not get there; is it serial?"))
}

/// Yields until `check` holds over the run's steps: the case's half of a `join` with the walk.
pub(super) async fn until_steps<O: Orchestrate>(
    orch: &O,
    run: RunId,
    check: impl Fn(&[RunStep]) -> bool,
) {
    while !check(&steps_of(orch, run).await) {
        tokio::task::yield_now().await;
    }
}

/// The FEAT-3 run the case started, once `StartRun` wrote it (the seeded `RUN_2` aside).
pub(super) async fn feat_3_run<O: Orchestrate>(orch: &O) -> Option<RunId> {
    orch.store()
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .map(|run| run.id)
}

/// FEAT-3 ungated, every phase's `input_kinds` cleared and `mutate` applied, over `edges`.
pub(super) async fn feat_3_graph<O: Orchestrate>(
    orch: &O,
    edges: &[AuthoredEdge<'_>],
    mutate: impl Fn(&mut StepGraphPhase),
) {
    feat_3_gated(orch, Gate::Never, |phase| {
        phase.input_kinds.clear();
        mutate(phase);
    })
    .await;
    author_edges(orch, ids::HTUI_FEAT_3, edges).await;
}

/// The diamond `prd → {plan, implement} → review`, every edge `next`.
pub(super) const DIAMOND: &[AuthoredEdge<'static>] = &[
    ("prd", "plan", EdgeKind::Next, None, None),
    ("prd", "implement", EdgeKind::Next, None, None),
    ("plan", "review", EdgeKind::Next, None, None),
    ("implement", "review", EdgeKind::Next, None, None),
];

/// `prd → {plan, implement, review}`: three branches, every one a sink.
pub(super) const FAN_OF_THREE: &[AuthoredEdge<'static>] = &[
    ("prd", "plan", EdgeKind::Next, None, None),
    ("prd", "implement", EdgeKind::Next, None, None),
    ("prd", "review", EdgeKind::Next, None, None),
];

/// `prd → plan → review` and `prd → implement`, a sink beside the chain.
pub(super) const CHAIN_AND_SINK: &[AuthoredEdge<'static>] = &[
    ("prd", "plan", EdgeKind::Next, None, None),
    ("plan", "review", EdgeKind::Next, None, None),
    ("prd", "implement", EdgeKind::Next, None, None),
];

/// Answers the parked step at `position` (fan-out index 0, its latest attempt).
pub(super) async fn answer_at<O: Orchestrate>(
    orch: &O,
    run: RunId,
    position: i32,
    answer: GateAnswer,
) -> Rest {
    let step = steps_of(orch, run)
        .await
        .into_iter()
        .filter(|step| step.position == position && step.fanout_index == 0)
        .max_by_key(|step| step.attempt)
        .expect("the position has a step");
    assert_eq!(step.status, StepStatus::AwaitingApproval, "{step:?}");
    let outcome = orch
        .dispatch(Command::AnswerGate {
            run,
            step: step.id,
            answer,
        })
        .await
        .expect("the parked gate is answerable");
    let CommandOutcome::Answered { rest } = outcome else {
        panic!("`AnswerGate` answers `Answered`, not {outcome:?}");
    };
    rest
}

/// The latest row at `position` (fan-out index 0), if any.
pub(super) fn latest_row(steps: &[RunStep], position: i32) -> Option<&RunStep> {
    steps
        .iter()
        .filter(|step| step.position == position && step.fanout_index == 0)
        .max_by_key(|step| step.attempt)
}

/// MOD-138 M3 D1: on the diamond `prd → {plan, implement} → review`, `plan` and `implement` are
/// incomparable, so both sessions are live at once (held by the fake until both are), and the
/// join runs once both landed.
pub(super) async fn two_independent_branches_are_live_at_once<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |_| {}).await;
    let hold = orch.hold_sessions(&[("plan", 1), ("implement", 1)]);

    let release = async {
        within(hold.live(2), "both branches live").await;
        hold.release();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        orch.live_sessions_high_water(),
        2,
        "the two branches, and never more"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D1: three branches under a frozen `max_parallel_sessions = 2` never have more than
/// two sessions live; the third runs once one of them ended, and all three finish.
pub(super) async fn three_branches_under_a_cap_of_two_never_run_three<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(2));
    feat_3_graph(&orch, FAN_OF_THREE, |_| {}).await;
    let hold = orch.hold_sessions(&[("plan", 1), ("implement", 1), ("review", 1)]);

    let release = async {
        within(hold.live(2), "two branches live").await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(hold.reached(), 2, "the cap holds the third back");
        hold.release();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(orch.live_sessions_high_water(), 2);
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D1: a node whose `fan_out` (3) is above the cap (2) still runs, alone: its three
/// candidates are live together and `implement` (weight 1) is not even created beside the group.
/// The judgeless group parks for a human, which drains the walk; the selection walks on.
pub(super) async fn a_fan_out_heavier_than_the_cap_runs_alone<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(2));
    orch.store()
        .set_app_setting("max_agents_per_run", serde_json::json!(16));
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" {
            phase.fan_out = 3;
        }
    })
    .await;
    let hold = orch.hold_sessions(&[("plan", 1), ("implement", 1)]);

    let release = async {
        within(hold.live(3), "the group live").await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            hold.reached(),
            3,
            "`implement` waits beside the heavy group"
        );
        hold.release();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the judgeless group parks for a human: {rest:?}"
    );
    assert_eq!(orch.live_sessions_high_water(), 3);
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        latest_row(&steps, 2).map(|step| step.status),
        Some(StepStatus::Pending),
        "`implement` was created beside the weightless selection, and the park drained the walk"
    );
    assert!(latest_row(&steps, 3).is_none(), "the join waits");

    let rest = act(
        &orch,
        run,
        Act::Select {
            position: 1,
            index: 0,
        },
    )
    .await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_eq!(orch.live_sessions_high_water(), 3);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D2: a join is not created until both predecessors landed. `plan`'s landing is held
/// inside its reconcile; `implement` finishes and lands meanwhile, and `review` has no row until
/// `plan`'s reconcile answers.
pub(super) async fn a_join_waits_for_both_predecessors_to_land<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |_| {}).await;
    primary_repo(&orch).await;
    // `prd`'s landing is the first reconcile, `plan`'s the second: `implement`'s session is held
    // until `plan` is inside it.
    let implement = orch.hold_sessions(&[("implement", 1)]);
    let (reached, resume) = orch.isolator().pause_nth_reconcile(2);

    let meddle = async {
        within(reached.notified(), "plan's landing").await;
        implement.release();
        let run = feat_3_run(&orch).await.expect("the run exists");
        within(
            until_steps(&orch, run, |steps| {
                latest_row(steps, 2).is_some_and(|step| step.status == StepStatus::Done)
                    && orch.isolator().reconciles().len() == 3
            }),
            "implement landed",
        )
        .await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        let steps = steps_of(&orch, run).await;
        assert_eq!(
            latest_row(&steps, 1).map(|step| step.status),
            Some(StepStatus::Done),
            "`plan` is done, its landing held"
        );
        assert!(
            latest_row(&steps, 3).is_none(),
            "no join row while a predecessor's landing is in flight"
        );
        resume.notify_one();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle);
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let log = call_log_of(&orch, run).await;
    let first = |entry: &str| {
        log.iter()
            .position(|call| call == entry)
            .unwrap_or_else(|| panic!("{entry} in {log:?}"))
    };
    assert!(first("reconcile 1/1/0") < first("prepare 3/1/0"), "{log:?}");
    assert!(first("reconcile 2/1/0") < first("prepare 3/1/0"), "{log:?}");
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D5: two `worktree` branches into one repository both land, each its own merge, and
/// the join runs after both. The fake has no admin lock, so their landings may interleave here;
/// the real isolator's per-repository lock is what serialises them (`tests/gix_isolator.rs`).
pub(super) async fn two_worktree_landings_into_one_repository_both_land<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        phase.isolation = Some(Isolation::Worktree);
    })
    .await;
    primary_repo(&orch).await;
    orch.isolator().interleave_reconciles();
    orch.interleave_sessions();

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let log = call_log_of(&orch, run).await;
    for landing in ["reconcile 1/1/0", "reconcile 2/1/0"] {
        assert_eq!(
            log.iter().filter(|call| *call == landing).count(),
            1,
            "{landing} once: {log:?}"
        );
    }
    assert_eq!(
        orch.live_sessions_high_water(),
        2,
        "both branches were live together"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D4 (A3): two `shared_serialized` branches work in the primary checkout, so they
/// never overlap: one tree-touching future at a time, sessions and landings alike, even with
/// every session and landing yielding.
pub(super) async fn shared_serialized_branches_never_overlap<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.isolation = Some(Isolation::SharedSerialized);
        }
    })
    .await;
    primary_repo(&orch).await;
    orch.isolator().interleave_reconciles();
    orch.interleave_sessions();

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        orch.isolator().in_place_overlaps(),
        0,
        "{:?}",
        call_log_of(&orch, run).await
    );
    assert_eq!(orch.isolator().reconcile_high_water(), 1);
    assert_eq!(orch.live_sessions_high_water(), 1);
}

/// MOD-138 M3 A3: an in-place (`shared_serialized`) branch never overlaps a `worktree` one: a
/// worktree landing merges into, and refuses on, the checkout the in-place agent edits.
pub(super) async fn an_in_place_node_never_overlaps_a_worktree_node<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        phase.isolation = Some(match phase.name.as_str() {
            "plan" => Isolation::SharedSerialized,
            _ => Isolation::Worktree,
        });
    })
    .await;
    primary_repo(&orch).await;
    orch.isolator().interleave_reconciles();
    orch.interleave_sessions();

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        orch.isolator().in_place_overlaps(),
        0,
        "{:?}",
        call_log_of(&orch, run).await
    );
    assert_eq!(orch.isolator().reconcile_high_water(), 1);
    assert_eq!(orch.live_sessions_high_water(), 1);
}

/// MOD-138 M3 (T1 verify, A9): an owed selection lands before an in-place node touches its trees.
/// `audit` (FEAT-3's `review`, renamed so it may fan out) fans out two `worktree` candidates off
/// `prd`; `implement` (`shared_serialized`) waits behind `plan`. When `audit`'s group settles,
/// `implement`'s run and `audit`'s auto-win are both owed and `implement` sorts first; the
/// winner still lands before `implement` prepares its checkout.
pub(super) async fn an_owed_selection_lands_before_an_in_place_node<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(
        &orch,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("prd", "audit", EdgeKind::Next, None, None),
        ],
        |phase| {
            phase.isolation = Some(Isolation::Worktree);
            if phase.name == "implement" {
                phase.isolation = Some(Isolation::SharedSerialized);
            }
            if phase.name == "review" {
                phase.name = "audit".to_owned();
                phase.fan_out = 2;
                phase.verify_command = Some("cargo test".to_owned());
            }
        },
    )
    .await;
    primary_repo(&orch).await;
    set_judge(&orch, ids::HTUI_FEAT_3).await;
    // The fake answers every step's verify in call order: `prd`, then `plan` and the group in
    // whichever order they reach it; exactly one candidate passes either way.
    for report in [
        FakeVerifier::pass(),
        FakeVerifier::pass(),
        FakeVerifier::fail(1),
        FakeVerifier::pass(),
    ] {
        orch.verifier().script_report(report);
    }

    // The group is held until `implement` is created, so its selection and `implement`'s run are
    // owed in one pass.
    let group = orch.hold_sessions(&[("audit", 1)]);
    let release = async {
        within(group.live(2), "the group live").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        within(
            until_steps(&orch, run, |steps| latest_row(steps, 2).is_some()),
            "implement created",
        )
        .await;
        group.release();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?} {:?}",
        notes_of(&orch, ids::HTUI_FEAT_3).await
    );
    let log = call_log_of(&orch, run).await;
    let first = |entry: &str| {
        log.iter()
            .position(|call| call.starts_with(entry))
            .unwrap_or_else(|| panic!("{entry} in {log:?}"))
    };
    assert!(
        first("reconcile 3/1/") < first("prepare 2/1/0"),
        "the auto-win landed before the in-place node prepared: {log:?}"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0, "{log:?}");
}

/// MOD-138 M3 D3 (Q-2): a park on one branch drains the other. `plan` parks at its gate;
/// `implement`, already admitted, runs on through its session, gate and landing; the run rests
/// at `plan`'s park and the join is not created.
pub(super) async fn a_park_on_one_branch_drains_the_other<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    primary_repo(&orch).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(1), None)
    );
    let steps = steps_of(&orch, run).await;
    let implement = latest_row(&steps, 2).expect("`implement` was admitted");
    assert_eq!(implement.status, StepStatus::Done, "the sibling ran on");
    assert!(
        orch.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == implement.id),
        "and landed"
    );
    assert!(latest_row(&steps, 3).is_none(), "nothing new was admitted");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D3 (V15): a sibling parking on a run its sibling already parked parks its step
/// only. Both are answered in turn: the first answer parks the run again on the second (A6, no
/// note), and the second walks the run on to `done`.
pub(super) async fn a_sibling_parking_on_a_parked_run_parks_its_step_only<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the first park's rest (A11)"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
            (2, 1, StepStatus::AwaitingApproval),
        ]
    );

    let rest = answer_at(&orch, run, 1, GateAnswer::Approved).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(2)),
        "parked again on `implement`"
    );
    let rest = answer_at(&orch, run, 2, GateAnswer::Approved).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 A6 (V20): after a drain the run rests on two parked steps. Answering one walks no
/// further: `plan`'s successor `review` is not created while `implement` still waits, the run is
/// parked again with no second note, and the second answer walks on.
pub(super) async fn one_answer_of_two_parks_re_parks_without_walking_on<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, CHAIN_AND_SINK, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;

    let rest = answer_at(&orch, run, 1, GateAnswer::Approved).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(2), None),
        "re-parked on `implement`"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    assert!(
        latest_row(&steps, 3).is_none(),
        "`review` is not created while a step still waits (A6)"
    );
    assert_eq!(
        notes_of(&orch, ids::HTUI_FEAT_3).await,
        notes,
        "the re-park writes no note"
    );

    let rest = answer_at(&orch, run, 2, GateAnswer::Approved).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    assert_eq!(
        latest_row(&steps_of(&orch, run).await, 3).map(|step| step.status),
        Some(StepStatus::Done)
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// FEAT-3 on the diamond with `implement` failing for good: it writes no output document and
/// has no retry left, so its settle ends the run.
pub(super) async fn diamond_with_a_failing_implement<O: Orchestrate>(orch: &O) {
    feat_3_graph(orch, DIAMOND, |phase| {
        if phase.name == "implement" {
            phase.retry_limit = 0;
        }
    })
    .await;
    orch.script("implement", 1, ScriptedStep::done_without_output());
}

/// MOD-138 M3 D3 (A5): a node ending the run cuts its live sibling. `plan`'s session is held
/// live; `implement`'s session (held until `plan`'s is live) ends with no output and no retry
/// left, which fails the run. The walk's cut cancels `plan`'s session, its row ends `cancelled`
/// with a note naming `implement`, and cleanup runs once.
pub(super) async fn a_node_ending_the_run_cuts_its_live_sibling<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    diamond_with_a_failing_implement(&orch).await;
    let plan = orch.hold_sessions(&[("plan", 1)]);
    let implement = orch.hold_sessions(&[("implement", 1)]);

    let release = async {
        within(plan.live(1), "plan live").await;
        implement.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), release) },
        "the cut",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(
        plan.reached(),
        1,
        "`plan`'s session was live when the run ended"
    );
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran");
    assert_eq!(plan.status, StepStatus::Cancelled);
    assert_eq!(
        latest_row(&steps, 2).map(|step| step.status),
        Some(StepStatus::Failed),
        "the ender keeps its failure"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "step `plan` attempt 1 cancelled: the run ended at `implement`"),
        "{notes:?}"
    );
    assert_eq!(orch.isolator().cleanups(), 1);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Failed);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 D3 (blueprint §3.6 step 4): a park and then an end. `plan` parks at its gate while
/// `implement`'s session is held; released, `implement` fails the run with nothing else in
/// flight. The run ended under a parked step, so the walk cancels `plan`'s row with a note naming
/// `implement` and answers the terminal rest, which wins over the park (A11).
pub(super) async fn a_park_then_an_end_cancels_the_parked_step<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| match phase.name.as_str() {
        "plan" => phase.gate = Gate::Always,
        "implement" => phase.retry_limit = 0,
        _ => {}
    })
    .await;
    orch.script("implement", 1, ScriptedStep::done_without_output());
    let implement = orch.hold_sessions(&[("implement", 1)]);

    let release = async {
        within(implement.live(1), "implement live").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        within(
            until_steps(&orch, run, |steps| {
                latest_row(steps, 1).is_some_and(|step| step.status == StepStatus::AwaitingApproval)
            }),
            "plan parked",
        )
        .await;
        implement.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), release) },
        "the end",
    )
    .await;
    assert_eq!(
        rest.run,
        RunStatus::Failed,
        "the end wins over the park: {rest:?}"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        latest_row(&steps, 1).map(|step| step.status),
        Some(StepStatus::Cancelled),
        "no step waits on a finished run"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "step `plan` attempt 1 cancelled: the run ended at `implement`"),
        "{notes:?}"
    );
    assert_eq!(orch.isolator().cleanups(), 1);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 A4: a terminal path inside one node's future leaves the cleanup to the walk while
/// a sibling is in flight. `plan`'s landing is held inside its reconcile when `implement`'s
/// session (held until then) fails the run: no cleanup yet. Once the landing answers, the walk
/// drains and cleans up, once.
pub(super) async fn a_terminal_branch_defers_cleanup_until_its_sibling_settles<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    diamond_with_a_failing_implement(&orch).await;
    primary_repo(&orch).await;
    let implement = orch.hold_sessions(&[("implement", 1)]);
    // `prd`'s landing is the first reconcile, `plan`'s the second.
    let (reached, resume) = orch.isolator().pause_nth_reconcile(2);

    let meddle = async {
        within(reached.notified(), "plan's landing").await;
        implement.release();
        let run = feat_3_run(&orch).await.expect("the run exists");
        loop {
            if run_of(&orch, run).await.status == RunStatus::Failed {
                break;
            }
            tokio::task::yield_now().await;
        }
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            orch.isolator().cleanups(),
            0,
            "the run failed with `plan` landing: its trees stay"
        );
        resume.notify_one();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the drain",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(orch.isolator().cleanups(), 1, "once, when the walk drained");
    let log = call_log_of(&orch, run).await;
    assert_eq!(
        log.last().map(String::as_str),
        Some("cleanup run"),
        "{log:?}"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 A4 (blueprint §3.10, T3 repair 1): the cut half of the deferral. `implement` fails
/// the run while `plan`'s session is live; the walk's cut reaches `plan`, whose cancel is held. While
/// `plan` still drains, its row is `running` and nothing is cleaned up. Once it settles the walk
/// cancels its row and cleans up, once and last.
pub(super) async fn a_terminal_branch_defers_cleanup_until_its_sibling_is_cut<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    diamond_with_a_failing_implement(&orch).await;
    let plan = orch.hold_sessions(&[("plan", 1)]);
    plan.hold_cancels();
    let implement = orch.hold_sessions(&[("implement", 1)]);

    let meddle = async {
        within(plan.live(1), "plan live").await;
        implement.release();
        within(plan.cancelled(1), "the cut reaches `plan`").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(run_of(&orch, run).await.status, RunStatus::Failed);
        assert_eq!(
            latest_row(&steps_of(&orch, run).await, 1).map(|step| step.status),
            Some(StepStatus::Running),
            "`plan` is still draining its cut"
        );
        assert_eq!(
            orch.isolator().cleanups(),
            0,
            "the run failed with `plan` still in flight: its trees stay"
        );
        plan.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the cut",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(
        latest_row(&steps_of(&orch, run).await, 1).map(|step| step.status),
        Some(StepStatus::Cancelled)
    );
    assert_eq!(orch.isolator().cleanups(), 1, "once, when the walk drained");
    let log = call_log_of(&orch, run).await;
    assert_eq!(
        log.last().map(String::as_str),
        Some("cleanup run"),
        "{log:?}"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 (blueprint §3.6 step 4, T3 repair 1): no row waits on a finished run, even when
/// nothing else is in flight at the end. On the diamond, `plan` (`shared_serialized`) and
/// `implement` (`worktree`) are both created; `implement`'s session is held back while `plan`'s
/// in-place session runs (A3), and `plan` then fails the run alone. `implement`'s `pending` row,
/// which a serial walk would never have created, is cancelled with a note naming `plan`.
pub(super) async fn a_terminal_end_cancels_a_sibling_row_created_beside_it<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        phase.isolation = Some(if phase.name == "plan" {
            Isolation::SharedSerialized
        } else {
            Isolation::Worktree
        });
        if phase.name == "plan" {
            phase.retry_limit = 0;
        }
    })
    .await;
    primary_repo(&orch).await;
    orch.script("plan", 1, ScriptedStep::done_without_output());
    let plan = orch.hold_sessions(&[("plan", 1)]);

    let release = async {
        within(plan.live(1), "plan live").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        within(
            until_steps(&orch, run, |steps| latest_row(steps, 2).is_some()),
            "implement created",
        )
        .await;
        plan.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), release) },
        "the end",
    )
    .await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::Failed, Some(1)),
        "{rest:?}"
    );
    let shape = sorted_shape(&orch, run).await;
    assert_eq!(
        shape,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed),
            (2, 1, StepStatus::Cancelled),
        ],
        "no row waits on a finished run"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "step `implement` attempt 1 cancelled: the run ended at `plan`"),
        "{notes:?}"
    );
    assert_eq!(orch.isolator().cleanups(), 1);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 (blueprint §3.6 step 4, T3 repair 2): a human's reject that ends the run is
/// answered outside any walk, so `settle_walk` never sees it; the answer's tail cancels the rows
/// the drain left waiting. On the diamond `plan` and `implement` both park at their gates; `plan`
/// is rejected and has no loop edge, so the run fails at `plan`, and `implement`'s parked row is
/// cancelled with a note naming `plan` rather than left waiting on a finished run.
pub(super) async fn a_rejection_ending_the_run_cancels_the_other_parked_step<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
            (2, 1, StepStatus::AwaitingApproval),
        ],
        "both branches parked"
    );

    let rest = answer_at(
        &orch,
        run,
        1,
        GateAnswer::Rejected {
            note: "wrong plan".to_owned(),
        },
    )
    .await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (
            RunStatus::Failed,
            Some(1),
            Some(RunFailure::Rejected {
                phase: "plan".to_owned()
            })
        ),
        "{rest:?}"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Failed);
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed),
            (2, 1, StepStatus::Cancelled),
        ],
        "no row waits on a finished run"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "step `implement` attempt 1 cancelled: the run ended at `plan`"),
        "{notes:?}"
    );
    assert_eq!(orch.isolator().cleanups(), 1);
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 (F2a): a loop on one branch while the other is live retires only its region.
/// `review → plan` is `changes_requested` on the chain `prd → plan → review`, beside the sink
/// `implement`, whose session is held live throughout; the loop re-runs `plan` and `review` and
/// never touches `implement`.
pub(super) async fn a_loop_on_one_branch_retires_only_its_region<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let mut edges = CHAIN_AND_SINK.to_vec();
    edges.push(("review", "plan", EdgeKind::ChangesRequested, None, Some(1)));
    feat_3_graph(&orch, &edges, |_| {}).await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    let hold = orch.hold_sessions(&[("implement", 1)]);

    let release = async {
        within(hold.live(1), "implement live").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        within(
            until_steps(&orch, run, |steps| {
                steps.iter().any(|step| {
                    step.position == 3 && step.attempt == 2 && step.status == StepStatus::Done
                })
            }),
            "the loop's second review",
        )
        .await;
        hold.release();
    };
    let ((run, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let shape = sorted_shape(&orch, run).await;
    assert_eq!(
        shape
            .iter()
            .filter(|(position, _, _)| *position == 2)
            .collect::<Vec<_>>(),
        [&(2, 1, StepStatus::Done)],
        "`implement` ran once and was never retired: {shape:?}"
    );
    assert!(
        shape.contains(&(1, 2, StepStatus::Done)) && shape.contains(&(3, 2, StepStatus::Done)),
        "{shape:?}"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

/// MOD-138 M3 A2 (F2): on the chain `prd → plan → implement → review` with a back `asks_you`
/// edge `implement → plan`, approving `implement` owes the loop **and** takes `implement →
/// review`, so `ready` is `[Loop, Create(review)]`. `review` is comparable with `implement`, so
/// only the loop runs: `review` is never created while the loop retires `plan..implement`.
pub(super) async fn a_loop_owed_beside_its_successor_runs_first<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(
        &orch,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            ("implement", "plan", EdgeKind::AsksYou, None, Some(1)),
        ],
        |_| {},
    )
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(2)),
        "`implement` stops to ask"
    );
    let rest = answer_at(&orch, run, 2, GateAnswer::Approved).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(2)),
        "the loop re-ran `plan` and `implement`, which stops again: {rest:?}"
    );
    let shape = sorted_shape(&orch, run).await;
    assert!(
        !shape.iter().any(|(position, _, _)| *position == 3),
        "`review` was never created beside the owed loop: {shape:?}"
    );
    assert!(shape.contains(&(1, 2, StepStatus::Done)), "{shape:?}");
    assert!(
        shape.contains(&(2, 2, StepStatus::AwaitingApproval)),
        "{shape:?}"
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
}

// -- MOD-138 M3 T4: recovery among concurrent landings (plan D6; blueprint A7-A10) -------------

/// MOD-138 M3 T4's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn concurrent_recovery_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_crash_with_two_unlanded_branches_lands_both_in_order" => Box::pin(
            a_crash_with_two_unlanded_branches_lands_both_in_order(harness),
        ),
        "a_crash_on_a_reordered_chain_lands_the_node_walked_last" => Box::pin(
            a_crash_on_a_reordered_chain_lands_the_node_walked_last(harness),
        ),
        "a_crash_beside_a_running_branch_lands_the_done_one" => {
            Box::pin(a_crash_beside_a_running_branch_lands_the_done_one(harness))
        }
        "a_landed_branch_without_a_successor_row_is_re_landed" => Box::pin(
            a_landed_branch_without_a_successor_row_is_re_landed(harness),
        ),
        "of_two_shared_serialized_landings_only_the_later_is_re_landed" => {
            Box::pin(of_two_shared_serialized_landings_only_the_later_is_re_landed(harness))
        }
        "a_crash_with_two_running_branches_adjudicates_both" => {
            Box::pin(a_crash_with_two_running_branches_adjudicates_both(harness))
        }
        "running_branches_recovered_into_parks_park_each" => {
            Box::pin(running_branches_recovered_into_parks_park_each(harness))
        }
        "a_re_run_loop_target_is_re_landed_beside_an_older_side_successor" => {
            Box::pin(a_re_run_loop_target_is_re_landed_beside_an_older_side_successor(harness))
        }
        "a_crash_cut_unpark_on_a_branching_run_lands_every_frontier" => Box::pin(
            a_crash_cut_unpark_on_a_branching_run_lands_every_frontier(harness),
        ),
        "answering_one_of_two_parks_lands_a_crashed_answers_winner" => Box::pin(
            answering_one_of_two_parks_lands_a_crashed_answers_winner(harness),
        ),
        "a_rejection_handed_back_cancels_the_other_parked_step" => Box::pin(
            a_rejection_handed_back_cancels_the_other_parked_step(harness),
        ),
        "a_looping_rejection_lands_a_crashed_answers_winner_first" => Box::pin(
            a_looping_rejection_lands_a_crashed_answers_winner_first(harness),
        ),
        "a_resumed_looping_rejection_lands_a_crashed_answers_winner_first" => {
            Box::pin(a_resumed_looping_rejection_lands_a_crashed_answers_winner_first(harness))
        }
        "a_looping_rejection_handed_back_walks_its_loop_as_in_process" => {
            Box::pin(a_looping_rejection_handed_back_walks_its_loop_as_in_process(harness))
        }
        _ => return None,
    })
}

/// A process killed mid-walk with several node futures stalled (MOD-138 M3 T4): `StartRun` on
/// `item` is polled until every signal in `stalled` fired, then dropped, and the run it left
/// `running` is handed back. A `within` bound, since a serial walk would never stall them all.
///
/// # Panics
/// When the walk finishes instead of stalling, or leaves no `running` run on the item.
pub(super) async fn crash_on_all<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    stalled: &[Arc<Notify>],
) -> RunId {
    let every = async {
        for signal in stalled {
            signal.notified().await;
        }
    };
    let walk = orch.dispatch(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    });
    match within(
        futures::future::select(Box::pin(walk), Box::pin(every)),
        "every stall",
    )
    .await
    {
        Either::Left(_) => panic!("the walk finished instead of stalling"),
        Either::Right(((), walk)) => drop(walk),
    }
    orch.store()
        .runs(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the crash left the run `running`")
        .id
}

/// The adopter walks `run` on to `done`.
pub(super) async fn walked_to_done<O: Orchestrate>(orch: &O, run: RunId) {
    let resumed = orch.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::Done,
                ..
            })
        ),
        "{resumed:?}"
    );
}

/// `orch.sweep()` adopts exactly `run`, and answers its `Next`.
pub(super) async fn adopted_next<O: Orchestrate>(orch: &O, run: RunId) -> Next {
    let adopted = orch.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    assert_eq!(adopted[0].run, run);
    adopted[0].next.clone()
}

/// The diamond with both branches `worktree`, so nothing serialises them (A3).
pub(super) async fn worktree_diamond<O: Orchestrate>(
    orch: &O,
    mutate: impl Fn(&mut StepGraphPhase),
) {
    feat_3_graph(orch, DIAMOND, |phase| {
        phase.isolation = Some(Isolation::Worktree);
        mutate(phase);
    })
    .await;
}

/// MOD-138 M3 D6 (Q-1): both branches of the diamond are `done` and neither merged when the
/// process dies (each landing stalled inside its reconcile). The adopter lands both, in
/// topological order, and the walk goes on to the join.
pub(super) async fn a_crash_with_two_unlanded_branches_lands_both_in_order<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |_| {}).await;
    // `prd`'s landing is the first reconcile; the branches' are the second and third.
    let stalls = [
        orch.isolator().stall_nth_reconcile(2),
        orch.isolator().stall_nth_reconcile(3),
    ];
    let run = crash_on_all(&orch, ids::HTUI_FEAT_3, &stalls).await;
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran").clone();
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();
    assert_eq!(
        (plan.status, implement.status),
        (StepStatus::Done, StepStatus::Done)
    );
    assert!(latest_row(&steps, 3).is_none(), "the join waits");

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(plan.id, Vec::new()), (implement.id, Vec::new())],
        "both branches land, in topological order"
    );
    walked_to_done(&other, run).await;
    assert_eq!(
        latest_row(&steps_of(&other, run).await, 3).map(|step| step.status),
        Some(StepStatus::Done)
    );
}

/// MOD-138 M3 D6 (the M2 Q-C gap): on the chain `prd → implement → plan → review` the walk
/// finishes `plan` (position 1) after `implement` (position 2). A crash inside `plan`'s landing
/// is recovered by landing `plan`, the node walked last, not `implement`, the highest position.
pub(super) async fn a_crash_on_a_reordered_chain_lands_the_node_walked_last<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(
        &orch,
        &[
            ("prd", "implement", EdgeKind::Next, None, None),
            ("implement", "plan", EdgeKind::Next, None, None),
            ("plan", "review", EdgeKind::Next, None, None),
        ],
        |_| {},
    )
    .await;
    // `prd`, `implement`, then `plan`: its landing is the third reconcile.
    let stalled = orch.isolator().stall_nth_reconcile(3);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran").clone();
    assert_eq!(plan.status, StepStatus::Done);
    assert_eq!(
        orch.isolator().reconciles().last(),
        Some(&(plan.id, Vec::new())),
        "the stalled landing is `plan`'s"
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(plan.id, Vec::new())],
        "the node walked last lands, and only it"
    );
    walked_to_done(&other, run).await;
}

/// MOD-138 M3 D6 (A-3 per node): `plan` is `done` and unlanded while `implement`'s session is
/// still live when the process dies. The adopter lands `plan` and adjudicates `implement` as
/// ever (its document landed, so it is re-settled and lands too); the global "no running step"
/// guard no longer skips the done branch.
pub(super) async fn a_crash_beside_a_running_branch_lands_the_done_one<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |_| {}).await;
    // `implement` never reaches its landing, so `plan`'s is the second reconcile.
    let stalls = [
        orch.isolator().stall_nth_reconcile(2),
        orch.stall_after_done("implement", 1, None, true),
    ];
    let run = crash_on_all(&orch, ids::HTUI_FEAT_3, &stalls).await;
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran").clone();
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();
    assert_eq!(
        (plan.status, implement.status),
        (StepStatus::Done, StepStatus::Running)
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(plan.id, Vec::new()), (implement.id, Vec::new())],
        "the done branch lands first, then the adjudicated one"
    );
    assert_eq!(
        step_at(&other, run, 2, 1).await.status,
        StepStatus::Done,
        "D91: re-settled and passed"
    );
    walked_to_done(&other, run).await;
}

/// MOD-138 M3 D6 (Q-1, A8): a branch that already landed but whose successor has no row yet is
/// on the frontier, so recovery reconciles it again. `implement` lands before `plan`'s session
/// is let go; `plan`'s landing then stalls. The adopter lands `plan` and re-lands `implement`,
/// and the walk still reaches `done`. That the re-landing merges nothing is the real isolator's
/// (`merge_of`, H-3): the fake has no merge to count, so this case does not claim it.
pub(super) async fn a_landed_branch_without_a_successor_row_is_re_landed<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |_| {}).await;
    primary_repo(&orch).await;
    let plan_session = orch.hold_sessions(&[("plan", 1)]);
    // `prd`, `implement`, then `plan`: its landing is the third reconcile.
    let stalled = [orch.isolator().stall_nth_reconcile(3)];
    let release = async {
        within(plan_session.live(1), "plan live").await;
        within(
            async {
                while orch.isolator().reconciles().len() < 2 {
                    tokio::task::yield_now().await;
                }
            },
            "implement landed",
        )
        .await;
        plan_session.release();
    };
    let (run, ()) = tokio::join!(crash_on_all(&orch, ids::HTUI_FEAT_3, &stalled), release);
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran").clone();
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();
    assert_eq!(
        orch.isolator()
            .reconciles()
            .iter()
            .filter(|(winner, _)| *winner == implement.id)
            .count(),
        1,
        "`implement` landed before the crash"
    );
    let landed = orch
        .store()
        .step_commits(implement.id)
        .await
        .expect("MemStore never fails a read");
    assert!(
        landed.iter().all(|row| row.after_hash.is_some()) && !landed.is_empty(),
        "{landed:?}"
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(plan.id, Vec::new()), (implement.id, Vec::new())],
        "the landed sink-to-be is re-landed beside the unlanded one"
    );
    walked_to_done(&other, run).await;
}

/// MOD-138 M3 D6 (V5(e), A9): two `shared_serialized` branches land one after the other (A3).
/// A crash inside the second's landing re-lands only it: the first landed before the second
/// started, and re-landing it in place would refuse `primary_moved`.
pub(super) async fn of_two_shared_serialized_landings_only_the_later_is_re_landed<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.isolation = Some(Isolation::SharedSerialized);
        }
    })
    .await;
    // A9's ties keep a member: each session ends a minute after it started.
    orch.advance_after_done(TimeDelta::minutes(1));
    // `prd`, `plan`, then `implement` (A3 serialises the in-place branches).
    let stalled = orch.isolator().stall_nth_reconcile(3);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let steps = steps_of(&orch, run).await;
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();
    assert_eq!(
        orch.isolator().reconciles().last(),
        Some(&(implement.id, Vec::new())),
        "the stalled landing is the later in-place branch's"
    );
    assert_eq!(
        latest_row(&steps, 1).map(|step| step.status),
        Some(StepStatus::Done)
    );

    let other = orch.restarted();
    assert_eq!(
        adopted_next(&other, run).await,
        Next::Walk,
        "no `primary_moved` park"
    );
    assert_eq!(
        other.isolator().reconciles(),
        [(implement.id, Vec::new())],
        "only the later in-place landing is re-landed"
    );
    walked_to_done(&other, run).await;
}

/// MOD-138 M3 A7 (F9): two sessions are live when the process dies. The adopter adjudicates
/// both: `plan` re-settles and parks at its gate, and that park no longer ends the recovery,
/// so `implement` re-settles and lands as well.
pub(super) async fn a_crash_with_two_running_branches_adjudicates_both<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    let stalls = [
        orch.stall_after_done("plan", 1, None, true),
        orch.stall_after_done("implement", 1, None, true),
    ];
    let run = crash_on_all(&orch, ids::HTUI_FEAT_3, &stalls).await;
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Running),
            (2, 1, StepStatus::Running),
        ]
    );

    let other = orch.restarted();
    assert_eq!(
        adopted_next(&other, run).await,
        Next::Parked(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: None,
        }),
        "the first park is the recovery's answer"
    );
    assert_eq!(
        sorted_shape(&other, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
            (2, 1, StepStatus::Done),
        ],
        "every running row adjudicated"
    );
    let implement = step_at(&other, run, 2, 1).await;
    assert_eq!(other.isolator().reconciles(), [(implement.id, Vec::new())]);
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );

    let rest = answer_at(&other, run, 1, GateAnswer::Approved).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
}

/// MOD-138 M3 A7 (T3 verify carry-over): three sessions are live when the process dies, and
/// each one's recovery parks. `plan` and `implement` wrote no document and have no retry left
/// (D94's park, twice through the engine), and `review` re-settles and parks at its gate on
/// the run already parked (the gate's park). The recovery's own parks never meet `StaleWrite`.
pub(super) async fn running_branches_recovered_into_parks_park_each<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, FAN_OF_THREE, |phase| match phase.name.as_str() {
        "plan" | "implement" => phase.retry_limit = 0,
        "review" => phase.gate = Gate::Always,
        _ => {}
    })
    .await;
    let stalls = [
        orch.stall_after_done("plan", 1, None, false),
        orch.stall_after_done("implement", 1, None, false),
        orch.stall_after_done("review", 1, None, true),
    ];
    let run = crash_on_all(&orch, ids::HTUI_FEAT_3, &stalls).await;
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` ran").clone();
    let implement = latest_row(&steps, 2).expect("`implement` ran").clone();

    let other = orch.restarted();
    assert_eq!(
        adopted_next(&other, run).await,
        Next::Parked(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: Some(RunFailure::Interrupted {
                phase: "plan".to_owned(),
                reset: true,
            }),
        }),
        "the first park is the recovery's answer"
    );
    assert_eq!(
        sorted_shape(&other, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed),
            (2, 1, StepStatus::Failed),
            (3, 1, StepStatus::AwaitingApproval),
        ],
        "every running row adjudicated into its park"
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    for step in [&plan, &implement] {
        let spent = format!("interrupted: retry budget spent: step {}", step.id);
        assert!(
            notes.iter().any(|body| body.starts_with(&spent)),
            "{spent}\n{notes:?}"
        );
    }
}

/// MOD-138 M3 A8 (F10): a loop whose region holds `plan` but not its side successor
/// `implement` re-runs `plan` and leaves `implement`'s older row. On `prd → plan → {review,
/// implement}` with `review → plan` a `changes_requested` edge, `review` asks for changes once;
/// `plan` attempt 2 finishes after `implement` started, and the process dies inside its landing.
/// `implement`'s older row proves nothing, so the adopter re-lands `plan` attempt 2 (and the sink
/// `implement`, idempotently) rather than walking on over a tree without it.
pub(super) async fn a_re_run_loop_target_is_re_landed_beside_an_older_side_successor<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(
        &orch,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "review", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("review", "plan", EdgeKind::ChangesRequested, None, Some(1)),
        ],
        |phase| phase.isolation = Some(Isolation::Worktree),
    )
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    // A8 reads `started_at` against `finished_at`: every session ends a minute after it started.
    orch.advance_after_done(TimeDelta::minutes(1));
    // `prd`, `plan` 1 and `implement` land; `review` 1 is retired by its loop and lands nothing
    // (plan D135); `plan` attempt 2's landing is the fourth.
    let stalled = orch.isolator().stall_nth_reconcile(4);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let steps = steps_of(&orch, run).await;
    let plan = at(&steps, 1, 2).clone();
    let implement = at(&steps, 2, 1).clone();
    assert_eq!(
        (plan.status, implement.status),
        (StepStatus::Done, StepStatus::Done)
    );
    assert_eq!(
        orch.isolator().reconciles().last(),
        Some(&(plan.id, Vec::new())),
        "the stalled landing is `plan` attempt 2's"
    );
    assert!(
        implement.started_at < plan.finished_at,
        "`implement`'s row is older than the re-run winner"
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(plan.id, Vec::new()), (implement.id, Vec::new())],
        "the re-run winner lands; the sink re-lands, idempotently"
    );
    walked_to_done(&other, run).await;
    assert_eq!(step_at(&other, run, 3, 2).await.status, StepStatus::Done);
}

/// MOD-138 M3 D6 (`walk_resumed_from`): both branches of the diamond parked at their gates, and
/// a command answered each and crashed before its unpark (both rows `done`, the run still
/// parked, neither merged). The resume unparks the run and lands every frontier member, in
/// topological order, before the walk creates the join.
pub(super) async fn a_crash_cut_unpark_on_a_branching_run_lands_every_frontier<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` parked").clone();
    let implement = latest_row(&steps, 2).expect("`implement` parked").clone();
    let now = orch.clock().now();
    for step in [&plan, &implement] {
        assert!(
            orch.store()
                .answer_gate(step.id, GateOutcome::Approved, None, now)
                .await
                .expect("MemStore takes the answer"),
            "a command's answer, its unpark cut off by a crash"
        );
    }
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let landed = orch.isolator().reconciles().len();

    walked_to_done(&orch, run).await;
    let review = latest_row(&steps_of(&orch, run).await, 3)
        .expect("the join ran")
        .clone();
    assert_eq!(
        orch.isolator().reconciles()[landed..],
        [
            (plan.id, Vec::new()),
            (implement.id, Vec::new()),
            (review.id, Vec::new())
        ],
        "both branches land, in topological order, before the join"
    );
}

/// MOD-138 M3 A10 (F12): both branches of the diamond parked at their gates; a command answered
/// `plan` and crashed before its unpark (`plan` `done`, unmerged, the run still parked). A human
/// then answers `implement`: the answer lands `plan` first, then `implement`, and only then does
/// the walk create the join.
pub(super) async fn answering_one_of_two_parks_lands_a_crashed_answers_winner<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    worktree_diamond(&orch, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    let steps = steps_of(&orch, run).await;
    let plan = latest_row(&steps, 1).expect("`plan` parked").clone();
    let implement = latest_row(&steps, 2).expect("`implement` parked").clone();
    assert!(
        orch.store()
            .answer_gate(plan.id, GateOutcome::Approved, None, orch.clock().now())
            .await
            .expect("MemStore takes the answer"),
        "a command's answer, its unpark cut off by a crash"
    );
    let landed = orch.isolator().reconciles().len();

    let rest = answer_at(&orch, run, 2, GateAnswer::Approved).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let review = latest_row(&steps_of(&orch, run).await, 3)
        .expect("the join ran")
        .clone();
    assert_eq!(
        orch.isolator().reconciles()[landed..],
        [
            (plan.id, Vec::new()),
            (implement.id, Vec::new()),
            (review.id, Vec::new())
        ],
        "the crashed answer's winner lands before the answered one, and both before the join"
    );
}

/// MOD-138 M3 (T3 repair 2's hand-back twin, MOD-41 plan D12): on a `worker` box the answer is
/// only written and handed back. `plan` and `implement` both parked on the diamond, `plan` is
/// rejected and has no loop edge: the adopter finishes the rejection as the in-process tail
/// does. The run fails at `plan`, and `implement`'s parked row is cancelled with a note naming
/// `plan` rather than parked again over a rejected sibling.
pub(super) async fn a_rejection_handed_back_cancels_the_other_parked_step<H: CaseHarness>(
    harness: &H,
) {
    let a = harness.fresh();
    feat_3_graph(&a, DIAMOND, |phase| {
        if phase.name == "plan" || phase.name == "implement" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    let (run, rest) = start(&a, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");

    a.set_tails(Tails::HandBack);
    let rest = answer_at(
        &a,
        run,
        1,
        GateAnswer::Rejected {
            note: "wrong plan".to_owned(),
        },
    )
    .await;
    assert_handed_back(&a, run, &rest).await;

    let b = a.restarted();
    let Resume::Walked(rest) = adopted(&b, run).await else {
        panic!("the live graph did not move, so the adopter walks its snapshot");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (
            RunStatus::Failed,
            Some(1),
            Some(RunFailure::Rejected {
                phase: "plan".to_owned()
            })
        ),
        "the adopter ends the run where the in-process tail does: {rest:?}"
    );
    assert_eq!(run_of(&b, run).await.status, RunStatus::Failed);
    assert_eq!(
        sorted_shape(&b, run).await,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed),
            (2, 1, StepStatus::Cancelled),
        ],
        "no row waits on a finished run"
    );
    let notes = notes_of(&b, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body == "step `implement` attempt 1 cancelled: the run ended at `plan`"),
        "{notes:?}"
    );
    assert_eq!(b.isolator().cleanups(), 1);
}

/// The diamond with `plan` and `implement` both gated `Always` and a `fails` edge looping `plan`
/// back over `prd` once. `start` parks on both branches; answers the run.
pub(super) async fn parked_on_a_looping_diamond<O: Orchestrate>(orch: &O) -> RunId {
    feat_3_graph(
        orch,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("prd", "implement", EdgeKind::Next, None, None),
            ("plan", "review", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            ("plan", "prd", EdgeKind::Fails, None, Some(1)),
        ],
        |phase| {
            if phase.name == "plan" || phase.name == "implement" {
                phase.gate = Gate::Always;
            }
        },
    )
    .await;
    let (run, rest) = start(orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    assert_eq!(
        sorted_shape(orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
            (2, 1, StepStatus::AwaitingApproval),
        ],
        "both branches parked"
    );
    run
}

/// MOD-138 M3 T4 repair 2, the looping twin of
/// [`a_rejection_handed_back_cancels_the_other_parked_step`]: `plan`'s rejection loops it over
/// `prd` while `implement` still waits. In process the answer's tail walks the loop target before
/// it re-parks (A6); handed back on a `worker` box, the adopter walks it too rather than
/// re-parking over the unwalked loop (D96). Both rest where they rest and write the same rows,
/// then and after `implement`'s approval.
pub(super) async fn a_looping_rejection_handed_back_walks_its_loop_as_in_process<H: CaseHarness>(
    harness: &H,
) {
    let rejected = || GateAnswer::Rejected {
        note: "wrong plan".to_owned(),
    };
    let control = harness.fresh();
    let c_run = parked_on_a_looping_diamond(&control).await;
    let c_landed = control.isolator().reconciles().len();
    let expected = answer_at(&control, c_run, 1, rejected()).await;
    assert_eq!(
        (expected.run, expected.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the loop target walked, and the run re-parked on `implement`: {expected:?}"
    );
    assert_eq!(
        sorted_shape(&control, c_run).await,
        [
            (0, 1, StepStatus::Superseded),
            (0, 2, StepStatus::Done),
            (1, 1, StepStatus::Cancelled),
            (2, 1, StepStatus::AwaitingApproval),
        ],
        "the loop re-ran `prd` before the re-park"
    );

    let a = harness.fresh();
    let run = parked_on_a_looping_diamond(&a).await;
    a.set_tails(Tails::HandBack);
    let rest = answer_at(&a, run, 1, rejected()).await;
    assert_handed_back(&a, run, &rest).await;

    let b = a.restarted();
    let Resume::Walked(rest) = adopted(&b, run).await else {
        panic!("the live graph did not move, so the adopter walks its snapshot");
    };
    assert_eq!(
        rest, expected,
        "the adopter rests where the in-process tail does"
    );
    assert_eq!(
        sorted_shape(&b, run).await,
        sorted_shape(&control, c_run).await,
        "and writes the same rows: the loop target ran"
    );
    assert_eq!(
        b.isolator().reconciles().len(),
        control.isolator().reconciles().len() - c_landed,
        "the loop target landed once on each side"
    );
    assert_eq!(run_of(&b, run).await.status, RunStatus::AwaitingApproval);

    let expected = answer_at(&control, c_run, 2, GateAnswer::Approved).await;
    let rest = answer_at(&b, run, 2, GateAnswer::Approved).await;
    assert_eq!(rest, expected, "{rest:?}");
    assert_eq!(
        sorted_shape(&b, run).await,
        sorted_shape(&control, c_run).await,
        "the approval converges on the same rows"
    );
}

/// The diamond with every branch in its own worktree, `plan` gated `Always` and `implement`
/// `OnFailure`, its first attempt settling `failed` (no output) and a `fails` edge looping it
/// back over `prd` once. `start` parks on both branches; `plan`'s answer is then written and
/// its unpark cut off by a crash (`plan` `done`, unmerged, the run still parked). Returns the
/// run and `plan`'s row.
pub(super) async fn crashed_approval_beside_a_looping_park<O: Orchestrate>(
    orch: &O,
) -> (RunId, RunStep) {
    feat_3_graph(
        orch,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("prd", "implement", EdgeKind::Next, None, None),
            ("plan", "review", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            ("implement", "prd", EdgeKind::Fails, None, Some(1)),
        ],
        |phase| {
            phase.isolation = Some(Isolation::Worktree);
            if phase.name == "plan" {
                phase.gate = Gate::Always;
            }
            if phase.name == "implement" {
                phase.gate = Gate::OnFailure;
            }
        },
    )
    .await;
    orch.script("implement", 1, ScriptedStep::done_without_output());
    let (run, rest) = start(orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    assert_eq!(
        sorted_shape(orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
            (2, 1, StepStatus::AwaitingApproval),
        ],
        "both branches parked"
    );
    let plan = latest_row(&steps_of(orch, run).await, 1)
        .expect("`plan` parked")
        .clone();
    assert!(
        orch.store()
            .answer_gate(plan.id, GateOutcome::Approved, None, orch.clock().now())
            .await
            .expect("MemStore takes the answer"),
        "a command's answer, its unpark cut off by a crash"
    );
    (run, plan)
}

/// MOD-138 M3 A10 (F12), T4 repair 1: the crashed approval's winner lands before any tail that
/// can walk, a looping rejection's included. `plan` was approved by a command that crashed
/// before its unpark; a human rejects `implement`, whose `fails` edge loops it over `prd`. The
/// answer lands `plan` first, so the join is created over a tree that has its work (else the
/// join's row would count as proof that `plan` landed, A8, and nothing would ever land it).
pub(super) async fn a_looping_rejection_lands_a_crashed_answers_winner_first<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, plan) = crashed_approval_beside_a_looping_park(&orch).await;
    let landed = orch.isolator().reconciles().len();

    let rest = answer_at(
        &orch,
        run,
        2,
        GateAnswer::Rejected {
            note: "redo".to_owned(),
        },
    )
    .await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_landed_before_the_join(&orch, run, &plan, landed).await;
}

/// The resumed twin of [`a_looping_rejection_lands_a_crashed_answers_winner_first`]: both
/// answers were written and both unparks cut off. The resume lands `plan` before it finishes
/// the crashed rejection (plan D131, R-31), as `recover_run` does: frontiers first.
pub(super) async fn a_resumed_looping_rejection_lands_a_crashed_answers_winner_first<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, plan) = crashed_approval_beside_a_looping_park(&orch).await;
    let implement = latest_row(&steps_of(&orch, run).await, 2)
        .expect("`implement` parked")
        .clone();
    assert!(
        orch.store()
            .answer_gate(
                implement.id,
                GateOutcome::Rejected,
                Some("redo".to_owned()),
                orch.clock().now()
            )
            .await
            .expect("MemStore takes the answer"),
        "the second command's rejection, its unpark cut off too"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let landed = orch.isolator().reconciles().len();

    walked_to_done(&orch, run).await;
    assert_landed_before_the_join(&orch, run, &plan, landed).await;
}

/// The crashed approval's `plan` is the first reconcile after `landed`, the join's the last,
/// and `plan` is reconciled once.
pub(super) async fn assert_landed_before_the_join<O: Orchestrate>(
    orch: &O,
    run: RunId,
    plan: &RunStep,
    landed: usize,
) {
    let review = latest_row(&steps_of(orch, run).await, 3)
        .expect("the join ran")
        .clone();
    let after = orch.isolator().reconciles()[landed..].to_vec();
    assert_eq!(
        after.first(),
        Some(&(plan.id, Vec::new())),
        "the crashed answer's winner lands first: {after:?}"
    );
    assert_eq!(
        after.last(),
        Some(&(review.id, Vec::new())),
        "the join lands last: {after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|(winner, _)| *winner == plan.id)
            .count(),
        1,
        "{after:?}"
    );
}

// -- MOD-138 M3 R1: review fixes (maintainer decisions, 2026-11-08) ----------------------------

/// MOD-138 M3 R1's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn review_fix_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_consumer_waits_for_an_incomparable_producer_of_its_input" => Box::pin(
            a_consumer_waits_for_an_incomparable_producer_of_its_input(harness),
        ),
        "a_lower_position_waits_for_a_higher_siblings_input" => {
            Box::pin(a_lower_position_waits_for_a_higher_siblings_input(harness))
        }
        "a_two_way_input_pair_runs_the_lower_position_first" => {
            Box::pin(a_two_way_input_pair_runs_the_lower_position_first(harness))
        }
        "a_cycle_of_input_waits_runs_its_lowest_position_first" => Box::pin(
            a_cycle_of_input_waits_runs_its_lowest_position_first(harness),
        ),
        "a_skipped_producer_leaves_its_kind_optional" => {
            Box::pin(a_skipped_producer_leaves_its_kind_optional(harness))
        }
        "a_rejection_handed_back_beside_an_interrupted_park_ends_the_run_as_in_process" => {
            Box::pin(
                a_rejection_handed_back_beside_an_interrupted_park_ends_the_run_as_in_process(
                    harness,
                ),
            )
        }
        _ => return None,
    })
}

/// Scripts each FEAT-3 phase in `phases` to finish with a document naming it and this case, so a
/// prompt that carries it read this run's document and not an older run's.
pub(super) fn script_marked<O: Orchestrate>(orch: &O, phases: &[&str]) {
    for phase in phases {
        orch.script(phase, 1, ScriptedStep::done_with_output(&marked(phase)));
    }
}

/// The body [`script_marked`] gives `phase`'s document.
pub(super) fn marked(phase: &str) -> String {
    format!("R1 `{phase}` of this run")
}

/// Holds `held`'s session until `waiting` is shown to have no row, then releases it: the case's
/// half of a `join` with the walk.
pub(super) async fn hold_until_shown_waiting<O: Orchestrate>(
    orch: &O,
    hold: &SessionHold,
    held: &str,
    waiting: i32,
) {
    within(hold.live(1), held).await;
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    let run = feat_3_run(orch).await.expect("the run exists");
    let steps = steps_of(orch, run).await;
    assert!(
        latest_row(&steps, waiting).is_none(),
        "position {waiting} waits while `{held}` runs: {steps:?}"
    );
    hold.release();
}

/// Asserts that `log` lands `before` (a `position/attempt/index`) ahead of preparing `after`.
pub(super) fn lands_before(log: &[String], before: &str, after: &str) {
    let first = |entry: &str| {
        log.iter()
            .position(|call| call == entry)
            .unwrap_or_else(|| panic!("{entry} in {log:?}"))
    };
    assert!(
        first(&format!("reconcile {before}")) < first(&format!("prepare {after}")),
        "{before} lands before {after} starts: {log:?}"
    );
}

/// MOD-138 M3 R1 ("order by inputs", review finding 1): the diamond `prd → {plan, implement} →
/// review` over FEAT-3's seeded `input_kinds`, kept: `implement` lists `plan`, which the
/// incomparable `plan` produces. A2 alone admitted both, and `implement`'s stage 3 failed the
/// run `missing_input`. Now `implement` waits (no row) while `plan`'s session is held, `plan`
/// lands before `implement` starts, every stage 3 reads this run's documents, and the run ends
/// `done`.
pub(super) async fn a_consumer_waits_for_an_incomparable_producer_of_its_input<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    author_edges(&orch, ids::HTUI_FEAT_3, DIAMOND).await;
    primary_repo(&orch).await;
    script_marked(&orch, &["prd", "plan", "implement"]);
    let plan = orch.hold_sessions(&[("plan", 1)]);

    let ((run, rest), ()) = tokio::join!(
        start(&orch, ids::HTUI_FEAT_3),
        hold_until_shown_waiting(&orch, &plan, "plan", 2)
    );
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    lands_before(&call_log_of(&orch, run).await, "1/1/0", "2/1/0");
    let steps = steps_of(&orch, run).await;
    for (position, reads) in [(1, "prd"), (2, "plan"), (3, "implement")] {
        let prompt = prompt_text(&orch, at(&steps, position, 1).id).await;
        assert!(
            prompt.contains(&marked(reads)),
            "position {position} read this run's `{reads}`:\n{prompt}"
        );
    }
}

/// MOD-138 M3 R1, the reversed direction: `plan` (position 1) lists the kind of its higher
/// sibling `implement` (2), so `plan` waits for `implement` and reads its document.
pub(super) async fn a_lower_position_waits_for_a_higher_siblings_input<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| {
        if phase.name == "plan" {
            phase.input_kinds = vec!["implement".to_owned()];
        }
    })
    .await;
    primary_repo(&orch).await;
    script_marked(&orch, &["implement"]);
    let implement = orch.hold_sessions(&[("implement", 1)]);

    let ((run, rest), ()) = tokio::join!(
        start(&orch, ids::HTUI_FEAT_3),
        hold_until_shown_waiting(&orch, &implement, "implement", 1)
    );
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    lands_before(&call_log_of(&orch, run).await, "2/1/0", "1/1/0");
    let steps = steps_of(&orch, run).await;
    let prompt = prompt_text(&orch, at(&steps, 1, 1).id).await;
    assert!(prompt.contains(&marked("implement")), "{prompt}");
}

/// MOD-138 M3 R1, two-way: `plan` and `implement` each list the other's kind. The lower position
/// (`plan`) goes first, M2's order, with `implement`'s kind optional on its attempt; `implement`
/// waits for it and reads its document. Before R1 `plan` failed the run `missing_input`.
pub(super) async fn a_two_way_input_pair_runs_the_lower_position_first<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, DIAMOND, |phase| match phase.name.as_str() {
        "plan" => phase.input_kinds = vec!["implement".to_owned()],
        "implement" => phase.input_kinds = vec!["plan".to_owned()],
        _ => {}
    })
    .await;
    primary_repo(&orch).await;
    script_marked(&orch, &["plan"]);
    let plan = orch.hold_sessions(&[("plan", 1)]);

    let ((run, rest), ()) = tokio::join!(
        start(&orch, ids::HTUI_FEAT_3),
        hold_until_shown_waiting(&orch, &plan, "plan", 2)
    );
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    lands_before(&call_log_of(&orch, run).await, "1/1/0", "2/1/0");
    let steps = steps_of(&orch, run).await;
    let prompt = prompt_text(&orch, at(&steps, 2, 1).id).await;
    assert!(prompt.contains(&marked("plan")), "{prompt}");
}

/// MOD-138 M3 R1, no deadlock: on `prd → {plan, implement, review}` `plan` lists `implement`'s
/// kind, `implement` `review`'s and `review` `plan`'s, a cycle of waits among incomparable nodes.
/// With nothing admissible and nothing in flight the lowest position (`plan`) runs alone, its
/// input optional; then `review` (it waited for `plan`), then `implement`. No graph is refused.
pub(super) async fn a_cycle_of_input_waits_runs_its_lowest_position_first<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_graph(&orch, FAN_OF_THREE, |phase| match phase.name.as_str() {
        "plan" => phase.input_kinds = vec!["implement".to_owned()],
        "implement" => phase.input_kinds = vec!["review".to_owned()],
        "review" => phase.input_kinds = vec!["plan".to_owned()],
        _ => {}
    })
    .await;
    primary_repo(&orch).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let log = call_log_of(&orch, run).await;
    lands_before(&log, "1/1/0", "3/1/0");
    lands_before(&log, "3/1/0", "2/1/0");
    assert_eq!(orch.live_sessions_high_water(), 1, "one at a time: {log:?}");
}

/// MOD-138 M3 R1 with D11: on the diamond the `if` takes `plan` and declines `implement`, and
/// `plan` lists `implement`'s kind. A skipped producer orders nothing and leaves its kind
/// optional, so `plan` runs and the run ends `done` with no `implement` row.
pub(super) async fn a_skipped_producer_leaves_its_kind_optional<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        phase.input_kinds.clear();
        if phase.name == "plan" {
            phase.input_kinds = vec!["implement".to_owned()];
        }
    })
    .await;
    let prefix = item_of(&orch, ids::HTUI_FEAT_3).await.key_prefix;
    feat_3_diamond(&orch, &serde_json::json!({ "item_kind": prefix })).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ],
        "`implement` is skipped and never gets a row"
    );
}

/// The diamond with `plan` out of retries and `implement` gated `always`, crashed with both
/// sessions live (each stalled after its `done`, only `implement` with its document) and adopted
/// by a second process: A7 parks the run over `plan`'s interrupted row (D94) and `implement`
/// re-settles into its gate's park. Returns the adopter and the run.
pub(super) async fn parked_beside_an_interrupted_branch<O: Orchestrate>(orch: &O) -> (O, RunId) {
    feat_3_graph(orch, DIAMOND, |phase| match phase.name.as_str() {
        "plan" => phase.retry_limit = 0,
        "implement" => phase.gate = Gate::Always,
        _ => {}
    })
    .await;
    let stalls = [
        orch.stall_after_done("plan", 1, None, false),
        orch.stall_after_done("implement", 1, None, true),
    ];
    let run = crash_on_all(orch, ids::HTUI_FEAT_3, &stalls).await;
    let other = orch.restarted();
    assert!(
        matches!(
            adopted_next(&other, run).await,
            Next::Parked(Rest {
                failure: Some(RunFailure::Interrupted { .. }),
                position: Some(1),
                ..
            })
        ),
        "A7 parks over `plan`'s interrupted row"
    );
    assert_eq!(
        sorted_shape(&other, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed),
            (2, 1, StepStatus::AwaitingApproval),
        ],
        "`implement` parked at its gate beside the interrupted `plan`"
    );
    (other, run)
}

/// MOD-138 M3 R1 (T4 leftover, review finding 6): the hand-back twin of a rejection beside an
/// A7 recovery park. `implement`'s gate is rejected (no loop edge) while `plan`'s interrupted row
/// keeps the run parked. In process the answer's tail fails the run at `implement`; handed back
/// on a `worker` box, the adopter's `recover_run` now finishes the rejection too, rather than
/// reading D131's lowest `failed` row (`plan`'s) and re-parking on it.
pub(super) async fn a_rejection_handed_back_beside_an_interrupted_park_ends_the_run_as_in_process<
    H: CaseHarness,
>(
    harness: &H,
) {
    let rejected = || GateAnswer::Rejected {
        note: "wrong implementation".to_owned(),
    };
    let (control, c_run) = parked_beside_an_interrupted_branch(&harness.fresh()).await;
    let expected = answer_at(&control, c_run, 2, rejected()).await;
    assert_eq!(
        (expected.run, expected.position, expected.failure.clone()),
        (
            RunStatus::Failed,
            Some(2),
            Some(RunFailure::Rejected {
                phase: "implement".to_owned()
            })
        ),
        "in process the rejection ends the run"
    );

    let (a, run) = parked_beside_an_interrupted_branch(&harness.fresh()).await;
    a.set_tails(Tails::HandBack);
    let rest = answer_at(&a, run, 2, rejected()).await;
    assert_handed_back(&a, run, &rest).await;

    let b = a.restarted();
    let Resume::Walked(rest) = adopted(&b, run).await else {
        panic!("the live graph did not move, so the adopter walks its snapshot");
    };
    assert_eq!(
        rest, expected,
        "the adopter ends the run where the in-process tail does"
    );
    assert_eq!(run_of(&b, run).await.status, RunStatus::Failed);
    assert_eq!(
        sorted_shape(&b, run).await,
        sorted_shape(&control, c_run).await,
        "and writes the same rows"
    );
}
