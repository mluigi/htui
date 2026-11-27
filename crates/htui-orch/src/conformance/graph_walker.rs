//! MOD-138 M2 T4 loops, T5 if and asks-you nodes.

use super::*;

// -- MOD-138 M2 T4: loops over edges (plan D7, D10; blueprint A3, A4, A6, A8) ------------------

/// Rewrites `item`'s live graph through `replace_graph` after `edit`: the body the store holds,
/// edited, and checked by the shared validator as any save is (MOD-138 D9).
///
/// # Panics
/// When the item resolves to no graph, or `replace_graph` refuses the body.
pub(super) async fn edit_graph<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    edit: impl FnOnce(&mut htui_core::model::GraphBody),
) {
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
    edit(&mut body);
    let outcome = orch
        .store()
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes the edited graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// The phase id of `name` in `body`.
///
/// # Panics
/// When the graph has no such phase.
pub(super) fn node_id(body: &htui_core::model::GraphBody, name: &str) -> PhaseId {
    body.nodes
        .iter()
        .find(|node| node.phase.name == name)
        .map(|node| node.phase.id)
        .unwrap_or_else(|| panic!("the graph has a `{name}` phase"))
}

/// One authored edge `from → to` of `kind` on `item`'s live graph (MOD-138 M2), beside the ones
/// it has. `predicate` is `Some` iff `kind` is `if` (the validator refuses anything else).
///
/// # Panics
/// As [`edit_graph`].
pub(super) async fn add_edge<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    from: &str,
    to: &str,
    kind: EdgeKind,
    predicate: Option<htui_core::model::EdgePredicate>,
    loop_limit: Option<i32>,
) {
    edit_graph(orch, item, |body| {
        let (from, to) = (node_id(body, from), node_id(body, to));
        body.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: body.graph.id,
            from,
            to,
            kind,
            predicate,
            loop_limit,
        });
    })
    .await;
}

/// One edge as [`author_edges`] takes it: `(from, to, kind, predicate, loop_limit)`, the
/// arguments of [`add_edge`] after the item.
pub(super) type AuthoredEdge<'a> = (
    &'a str,
    &'a str,
    EdgeKind,
    Option<htui_core::model::EdgePredicate>,
    Option<i32>,
);

/// `item`'s live graph with **every** edge replaced by `edges`, the way an author draws a graph
/// that is not a chain. The nodes stay as they are: no T4 case authors one.
///
/// # Panics
/// As [`edit_graph`].
pub(super) async fn author_edges<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    edges: &[AuthoredEdge<'_>],
) {
    edit_graph(orch, item, |body| {
        body.edges = edges
            .iter()
            .map(|(from, to, kind, predicate, loop_limit)| StepGraphEdge {
                id: EdgeId::new(),
                graph_id: body.graph.id,
                from: node_id(body, from),
                to: node_id(body, to),
                kind: *kind,
                predicate: predicate.clone(),
                loop_limit: *loop_limit,
            })
            .collect();
    })
    .await;
}

/// `(position, attempt, status)` of every step of the run, sorted.
pub(super) async fn sorted_shape<O: Orchestrate>(
    orch: &O,
    run: RunId,
) -> Vec<(i32, i32, StepStatus)> {
    let mut shape = step_shape(orch, run).await;
    shape.sort_by_key(|&(position, attempt, _)| (position, attempt));
    shape
}

/// MOD-138 M2 D7 (plan Q-D): a node reads its verdict because it has a `changes_requested` edge,
/// not because it is called `review`. FEAT-3's `review` renamed `audit` gets no loop from the
/// default rule; an authored `audit → implement` edge loops it like the review loop: the
/// request-changes verdict retires `implement` and the rejecting `audit`, and the second audit's
/// approval walks the run to `done`.
pub(super) async fn a_changes_requested_edge_loops_a_node_not_named_review<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "review" {
            phase.name = "audit".to_owned();
        }
    })
    .await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "audit",
        "implement",
        EdgeKind::ChangesRequested,
        None,
        Some(1),
    )
    .await;
    orch.script("audit", 1, ScriptedStep::review("request-changes", "first"));
    orch.script("audit", 2, ScriptedStep::review("approve", "second"));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "the loop ran once and the second audit approved: {rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::Done),
            (3, 1, StepStatus::Cancelled),
            (3, 2, StepStatus::Done),
        ]
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(at(&steps, 3, 1).gate_outcome, Some(GateOutcome::Rejected));
    assert_eq!(
        at(&steps, 3, 1).gate_note.as_deref(),
        Some("verdict: request-changes")
    );
}

/// MOD-138 M2 Q-D, the other half: a node called `review` with no `changes_requested` edge does
/// not read its verdict. Its `request-changes` passes unread, as any `ok` settle does, and the
/// run finishes with one review.
pub(super) async fn a_review_with_no_changes_requested_edge_passes_unread<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    author_edges(
        &orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
        ],
    )
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "unread"),
    );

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
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    let review = at(&steps_of(&orch, run).await, 3, 1).clone();
    assert_eq!(review.gate_outcome, Some(GateOutcome::Skipped));
    assert_eq!(
        review.gate_note, None,
        "no verdict was read, so none was noted"
    );
}

/// MOD-138 M2 D7: a `never` node with a `fails` edge loops over it on a failure, in place of its
/// own `retry_limit`. `review → plan` `fails`: the review's missing output retires the region
/// `plan, implement, review` (target first), `prd` keeps its row, and the second pass finishes.
pub(super) async fn a_fails_edge_loops_and_retires_its_region<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "review",
        "plan",
        EdgeKind::Fails,
        None,
        Some(1),
    )
    .await;
    orch.script("review", 1, ScriptedStep::done_without_output());

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Superseded),
            (1, 2, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::Done),
            (3, 1, StepStatus::Cancelled),
            (3, 2, StepStatus::Done),
        ],
        "the failed review is cancelled (`failed -> superseded` is illegal), and its own retry \
         would have left `plan` and `implement` alone"
    );
}

/// MOD-138 M2 D7, blueprint A3: a human's reject of a node with no `changes_requested` edge
/// loops over its `fails` edge, where it used to end the run `rejected: plan`. `plan → prd`
/// `fails`: `prd` and the rejected `plan` are retired and `prd` parks again at attempt 2.
pub(super) async fn a_human_reject_of_a_fails_node_loops<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "plan",
        "prd",
        EdgeKind::Fails,
        None,
        Some(1),
    )
    .await;

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve(&orch, run, 1).await; // prd -> plan parks
    let rest = act(&orch, run, Act::Reject).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "the loop resumed at `prd`, whose `always` gate parked it"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Superseded),
            (0, 2, StepStatus::AwaitingApproval),
            (1, 1, StepStatus::Cancelled),
        ]
    );
    assert_eq!(
        at(&steps_of(&orch, run).await, 1, 1).gate_outcome,
        Some(GateOutcome::Rejected),
        "the human's answer stays on the retired row"
    );
}

/// MOD-138 M2 D7, blueprint F8: a crash between `gate::apply`'s `running -> failed` and its
/// `fails` loop leaves a `failed` row with no gate note under a `running` run. The adopter's
/// sweep reaches `settle_failed`, which runs the loop the crash cut short rather than retrying
/// the step on its own budget.
///
/// `apply` writes that `running -> failed` only for a `never` node (an `always` one parks on every
/// outcome), so `plan` is `never` here, as the crash needs it. `prd` stays `always` only so the
/// run rests where the hand-built rows begin.
pub(super) async fn a_fails_loop_cut_short_is_replayed_by_settle_failed<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "plan",
        "prd",
        EdgeKind::Fails,
        None,
        Some(1),
    )
    .await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    let snapshot: GraphSnapshot =
        serde_json::from_value(blob).expect("the snapshot decodes as a `GraphSnapshot`");
    let gate_of = |name: &str| {
        snapshot
            .phases
            .iter()
            .find(|phase| phase.name == name)
            .map(|phase| phase.gate_effective)
    };
    assert_eq!(
        (gate_of("prd"), gate_of("plan")),
        (Some(Gate::Always), Some(Gate::Never)),
        "only a `never` node reaches `apply`'s `fails` loop"
    );

    // The rows the crash left: `prd` approved, `plan` failed by the settle, the run `running`.
    let store = orch.store();
    let now = orch.clock().now();
    let prd = step_at(&orch, run, 0, 1).await;
    assert!(
        store
            .answer_gate(prd.id, GateOutcome::Approved, None, now)
            .await
            .expect("MemStore takes the answer")
    );
    let plan = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "plan".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("`(1, 1, 0)` is free");
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Failed),
    ] {
        assert!(
            store
                .transition_step(plan.id, from, to, now)
                .await
                .expect("MemStore takes the move")
        );
    }
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    assert_eq!(adopted[0].run, run);
    let resumed = other.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("a v2 run walks its snapshot: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "the replayed loop resumed at `prd`"
    );
    assert_eq!(
        sorted_shape(&other, run).await,
        [
            (0, 1, StepStatus::Superseded),
            (0, 2, StepStatus::AwaitingApproval),
            (1, 1, StepStatus::Cancelled),
        ],
        "a retry of `plan` would have left `prd` done and created `(1, 2)`"
    );
}

/// MOD-138 M2 D7: a `fails` loop out of budget escalates as the review loop does: the run parks
/// at the failing node, the item is blocked and the note names the loop, with
/// `RunFailure::LoopExhausted` on the rest.
pub(super) async fn a_spent_fails_loop_escalates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "review",
        "implement",
        EdgeKind::Fails,
        None,
        Some(1),
    )
    .await;
    for attempt in [1, 2] {
        orch.script("review", attempt, ScriptedStep::done_without_output());
    }

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    let failure = RunFailure::LoopExhausted {
        kind: EdgeKind::Fails,
        from: "review".to_owned(),
        to: "implement".to_owned(),
        attempts: 2,
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(3), Some(failure.clone())),
        "`loop_limit = 1` permits two attempts of `implement`"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert!(
        row.failure.is_none(),
        "`run.failure` stays NULL on a parked run"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    let expected = format!("{failure}: phase `implement`, attempt 2, stop reason `exhausted`");
    assert!(notes.contains(&expected), "{notes:?}");
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::Done),
            (3, 1, StepStatus::Cancelled),
            (3, 2, StepStatus::Failed),
        ],
        "the loop stopped before retiring the second failure"
    );
}

/// MOD-138 M2 D7, ANA-33 §7.3 (blueprint §2.6): on the diamond `prd → {plan, implement} →
/// review` with `review → plan` `changes_requested`, the loop retires only the region on a path
/// from `plan` to `review`. `implement`, a side branch, keeps its `done` row and is not re-run;
/// the join waits for `plan`'s second attempt and the second review finishes the run.
pub(super) async fn a_loop_on_a_diamond_retires_only_its_region<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    author_edges(
        &orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("prd", "implement", EdgeKind::Next, None, None),
            ("plan", "review", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            ("review", "plan", EdgeKind::ChangesRequested, None, Some(1)),
        ],
    )
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Superseded),
            (1, 2, StepStatus::Done),
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Cancelled),
            (3, 2, StepStatus::Done),
        ],
        "`implement` is on no path from `plan` to `review`: rows win"
    );
}

/// MOD-138 M2 D7: no progress stops an edge loop before its budget does. `audit → implement`
/// `changes_requested` with `loop_limit = 5`, no repo in scope, and two identical audits: the
/// second turn escalates on `no_progress_review` with the review loop's bytes.
pub(super) async fn an_edge_loop_without_progress_escalates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "review" {
            phase.name = "audit".to_owned();
        }
    })
    .await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "audit",
        "implement",
        EdgeKind::ChangesRequested,
        None,
        Some(5),
    )
    .await;
    for attempt in [1, 2] {
        orch.script(
            "audit",
            attempt,
            ScriptedStep::review("request-changes", "same words"),
        );
    }

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (
            RunStatus::AwaitingApproval,
            Some(3),
            Some(RunFailure::ReviewLoopExhausted(2))
        ),
        "the budget allows six attempts; no progress stopped the second"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body
            == "review loop exhausted after 2 attempts: phase `implement`, attempt 2, stop \
                reason `no_progress_review`"),
        "{notes:?}"
    );
    assert!(
        !steps_of(&orch, run)
            .await
            .iter()
            .any(|step| step.attempt > 2),
        "no third attempt"
    );
}

/// MOD-138 M2 D10: D6(c) is lifted. A live graph with an authored back `asks_you` edge, which
/// M1 refused as not yet runnable, starts a v2 run whose snapshot carries the edge.
pub(super) async fn a_graph_with_authored_edges_resolves<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "review",
        "plan",
        EdgeKind::AsksYou,
        None,
        None,
    )
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "the run started and parked at `prd`'s gate"
    );
    let blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    let snapshot: GraphSnapshot =
        serde_json::from_value(blob).expect("the engine wrote a `GraphSnapshot`");
    assert_eq!(snapshot.v, GraphSnapshot::V);
    assert!(
        snapshot
            .edges
            .iter()
            .any(|edge| (edge.from.as_str(), edge.to.as_str(), edge.kind)
                == ("review", "plan", EdgeKind::AsksYou)),
        "{:?}",
        snapshot.edges
    );
}

// -- MOD-138 M2 T5: `if` decisions and `asks_you` (plan D6, D7, D8; blueprint A2, A3, A5, A9) ---

/// An `if` edge's predicate, from its JSON.
pub(super) fn when(value: serde_json::Value) -> Option<htui_core::model::EdgePredicate> {
    Some(htui_core::model::EdgePredicate(value))
}

/// The `branch` `record_branch` wrote on the step at `(position, 1)`, if any.
pub(super) async fn branch_at<O: Orchestrate>(
    orch: &O,
    run: RunId,
    position: i32,
) -> Option<serde_json::Value> {
    step_at(orch, run, position, 1).await.branch
}

/// `ChangedPaths` in `repo`, sorted as the isolator answers them.
pub(super) fn changed(repo: RepoId, paths: &[&str], truncated: bool) -> ChangedPaths {
    ChangedPaths {
        paths: paths
            .iter()
            .map(|path| (repo, (*path).to_owned()))
            .collect(),
        truncated,
    }
}

/// FEAT-3's diamond `prd → {plan, implement} → review`: `prd → plan` is `if` on `predicate`,
/// `prd → implement` on its negation, and both join at `review` over `next`.
pub(super) async fn feat_3_diamond<O: Orchestrate>(orch: &O, predicate: &serde_json::Value) {
    author_edges(
        orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::If, when(predicate.clone()), None),
            (
                "prd",
                "implement",
                EdgeKind::If,
                when(serde_json::json!({ "not": predicate })),
                None,
            ),
            ("plan", "review", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
        ],
    )
    .await;
}

/// FEAT-3's chain with its `plan → implement` link an `asks_you` edge, and the review loop's
/// `changes_requested` edge kept.
pub(super) async fn feat_3_asks_at_plan<O: Orchestrate>(orch: &O) {
    author_edges(
        orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::AsksYou, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            (
                "review",
                "implement",
                EdgeKind::ChangesRequested,
                None,
                Some(1),
            ),
        ],
    )
    .await;
}

/// FEAT-3's chain over `next` with a back `asks_you` edge `review → plan` of `loop_limit`, and
/// no `changes_requested` edge, so `review` reads no verdict and a reject declines.
pub(super) async fn feat_3_asks_back<O: Orchestrate>(orch: &O, loop_limit: i32) {
    author_edges(
        orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::Next, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            ("review", "plan", EdgeKind::AsksYou, None, Some(loop_limit)),
        ],
    )
    .await;
}

/// The shape of a FEAT-3 run after one turn of the back `asks_you` loop `review → plan`, its
/// second `review` parked.
pub(super) const ONE_ASKS_YOU_TURN: [(i32, i32, StepStatus); 7] = [
    (0, 1, StepStatus::Done),
    (1, 1, StepStatus::Superseded),
    (1, 2, StepStatus::Done),
    (2, 1, StepStatus::Superseded),
    (2, 2, StepStatus::Done),
    (3, 1, StepStatus::Superseded),
    (3, 2, StepStatus::AwaitingApproval),
];

/// MOD-138 M2 D3, D6 (plan Q-A): each predicate of the closed `if` set decides as specified.
/// One fresh run per round: `prd` (`never`) settles, the walk owes `Decide`, and the decision is
/// written once to `prd`'s `branch` as `{"<to>": bool}` per `if` edge. Paths are read only when
/// a predicate needs them (blueprint F13). The item requires the tag `gpu` and its key prefix is
/// the fixture's.
#[allow(clippy::too_many_lines)]
pub(super) async fn each_if_predicate_decides_from_its_facts<H: CaseHarness>(harness: &H) {
    use serde_json::json;
    let prefix = item_of(&harness.fresh(), ids::HTUI_FEAT_3).await.key_prefix;
    let rounds = [
        Round {
            why: "paths: `all` over every path, `all` over some, a repo-qualified `any`",
            paths: Some((&["src/a.rs", "src/b.rs"], false)),
            verify: false,
            edges: [
                ("plan", json!({"all_changed_paths_match": ["src/**"]}), true),
                (
                    "implement",
                    json!({"all_changed_paths_match": ["src/a.rs"]}),
                    false,
                ),
                (
                    "review",
                    json!({"any_changed_path_matches": ["docs/**", "htui:src/b.rs"]}),
                    true,
                ),
            ],
        },
        Round {
            why: "no changed paths: no vacuous truth",
            paths: None,
            verify: false,
            edges: [
                ("plan", json!({"all_changed_paths_match": ["**"]}), false),
                (
                    "implement",
                    json!({"any_changed_path_matches": ["**"]}),
                    false,
                ),
                (
                    "review",
                    json!({"not": {"any_changed_path_matches": ["**"]}}),
                    true,
                ),
            ],
        },
        Round {
            why: "a truncated list: `all` cannot be proved, `any` reads the listed paths",
            paths: Some((&["src/a.rs"], true)),
            verify: false,
            edges: [
                (
                    "plan",
                    json!({"all_changed_paths_match": ["src/**"]}),
                    false,
                ),
                (
                    "implement",
                    json!({"any_changed_path_matches": ["src/**"]}),
                    true,
                ),
                (
                    "review",
                    json!({"any_changed_path_matches": ["docs/**"]}),
                    false,
                ),
            ],
        },
        Round {
            why: "a passing verify",
            paths: None,
            verify: true,
            edges: [
                ("plan", json!({"verify": "passed"}), true),
                ("implement", json!({"verify": "failed"}), false),
                ("review", json!({"not": {"verify": "failed"}}), true),
            ],
        },
        Round {
            why: "no verify outcome matches neither value",
            paths: None,
            verify: false,
            edges: [
                ("plan", json!({"verify": "passed"}), false),
                ("implement", json!({"verify": "failed"}), false),
                (
                    "review",
                    json!({"any": [{"verify": "passed"}, {"verify": "failed"}]}),
                    false,
                ),
            ],
        },
        Round {
            why: "the item's kind and tags",
            paths: None,
            verify: false,
            edges: [
                ("plan", json!({"item_kind": prefix}), true),
                ("implement", json!({"item_kind": "NOPE"}), false),
                ("review", json!({"item_tag": "gpu"}), true),
            ],
        },
        Round {
            why: "the combinators",
            paths: None,
            verify: false,
            edges: [
                (
                    "plan",
                    json!({"all": [{"item_tag": "gpu"}, {"item_kind": prefix}]}),
                    true,
                ),
                (
                    "implement",
                    json!({"any": [{"item_tag": "cuda"}, {"item_kind": "NOPE"}]}),
                    false,
                ),
                ("review", json!({"not": {"item_tag": "cuda"}}), true),
            ],
        },
    ];
    for round in rounds {
        let why = round.why;
        let orch = harness.fresh();
        let repo = primary_repo(&orch).await;
        require_tags(&orch, ids::HTUI_FEAT_3, &["gpu"]).await;
        declare_tags(&orch, &["gpu"]).await;
        let verify = round.verify;
        // `prd` walks on by itself; every target parks at its own gate, so the run stops at the
        // first one the decision takes.
        feat_3_gated(&orch, Gate::Always, |phase| {
            phase.input_kinds.clear();
            if phase.name == "prd" {
                phase.gate = Gate::Never;
                if verify {
                    phase.verify_command = Some("cargo test".to_owned());
                }
            }
        })
        .await;
        if verify {
            orch.verifier().script_report(FakeVerifier::pass());
        }
        if let Some((paths, truncated)) = round.paths {
            orch.isolator()
                .script_changed_paths(changed(repo, paths, truncated));
        }
        let edges: Vec<AuthoredEdge<'_>> = round
            .edges
            .iter()
            .map(|(to, predicate, _)| ("prd", *to, EdgeKind::If, when(predicate.clone()), None))
            .collect();
        author_edges(&orch, ids::HTUI_FEAT_3, &edges).await;

        let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
        let expected: serde_json::Map<String, serde_json::Value> = round
            .edges
            .iter()
            .map(|(to, _, taken)| ((*to).to_owned(), serde_json::Value::Bool(*taken)))
            .collect();
        assert_eq!(
            branch_at(&orch, run, 0).await,
            Some(serde_json::Value::Object(expected)),
            "{why}"
        );
        let needs_paths = round
            .edges
            .iter()
            .any(|(_, predicate, _)| predicate.to_string().contains("changed_path"));
        assert_eq!(
            orch.isolator().changed_path_requests().len(),
            usize::from(needs_paths),
            "{why}: the paths are read once, and only when a predicate needs them"
        );
    }
}

/// MOD-138 M2 D2: on the diamond `prd → {plan, implement} → review`, the decision takes `plan`
/// and declines `implement`. `implement` is skipped (no row is ever written for it), and the
/// join `review` runs once its taken in-edge's source is done: a join waits for every in-edge
/// to resolve, not for every one to be taken.
pub(super) async fn a_declined_if_branch_is_skipped_and_the_join_runs<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| phase.input_kinds.clear()).await;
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
    assert_eq!(
        branch_at(&orch, run, 0).await,
        Some(serde_json::json!({"plan": true, "implement": false}))
    );
    assert!(
        orch.isolator().changed_path_requests().is_empty(),
        "no predicate needs paths"
    );
}

/// MOD-138 M2 D6: a decision is never guessed. The isolator cannot read `prd`'s changed paths,
/// so nothing is written to `branch`; the run parks with the `branch undecided` note, the item
/// is not blocked, and `Unblock` resumes the run (`Decide` is resumable), which decides again,
/// now with the paths, and walks on.
pub(super) async fn an_undecided_branch_parks_on_an_isolator_error_and_unblock_resumes_it<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |phase| phase.input_kinds.clear()).await;
    feat_3_diamond(
        &orch,
        &serde_json::json!({"any_changed_path_matches": ["src/**"]}),
    )
    .await;
    orch.isolator().fail_changed_paths("git is gone");

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "{rest:?}"
    );
    assert_eq!(sorted_shape(&orch, run).await, [(0, 1, StepStatus::Done)]);
    assert_eq!(branch_at(&orch, run, 0).await, None, "nothing was guessed");
    assert_eq!(item_of(&orch, ids::HTUI_FEAT_3).await.status, Status::Open);
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body
            .starts_with("branch undecided: `prd`: changed paths unavailable: ")
            && body.contains("git is gone")),
        "{notes:?}"
    );

    orch.isolator()
        .script_changed_paths(changed(repo, &["src/lib.rs"], false));
    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(case, UnblockCase::Resume(run));
    let rest = rest.expect("the resume case walks the run");
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert_eq!(
        branch_at(&orch, run, 0).await,
        Some(serde_json::json!({"plan": true, "implement": false}))
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    assert_eq!(orch.isolator().changed_path_requests().len(), 2);
}

/// MOD-138 M2 D8 (plan Q-B): `plan → implement` is an `asks_you` edge, so `plan` stops after its
/// `ok` settle although every phase gates `never`, with the stop note. Approve takes the edge:
/// `implement` runs, and the run finishes.
pub(super) async fn a_forward_asks_you_approved_runs_its_target<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    feat_3_asks_at_plan(&orch).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(1), None),
        "{rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval)
        ]
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body
            == "step `plan` attempt 1 waits on you: approve takes `implement`; reject or accept \
                artifact declines it, and the step's work lands either way; retry redoes the step"),
        "{notes:?}"
    );

    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
    assert_eq!(at(&steps, 1, 1).gate_outcome, Some(GateOutcome::Approved));
}

/// MOD-138 M2 D8 (plan Q-B): a human's reject of a node whose only loop-free edge out is
/// `asks_you` declines it: the step is `done` with `skipped` and the reject's note, its work is
/// merged, `implement` and `review` are skipped (the skip propagates), and the run finishes.
pub(super) async fn a_forward_asks_you_rejected_skips_its_target_and_lands_the_work<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    feat_3_asks_at_plan(&orch).await;

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let plan = step_at(&orch, run, 1, 1).await;
    assert_eq!(plan.status, StepStatus::AwaitingApproval);
    let rest = act(&orch, run, Act::Reject).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "a declined link ends nothing: {rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [(0, 1, StepStatus::Done), (1, 1, StepStatus::Done)],
        "`implement` and `review` are skipped"
    );
    let plan = step_at(&orch, run, 1, 1).await;
    assert_eq!(
        (plan.gate_outcome, plan.gate_note.as_deref()),
        (Some(GateOutcome::Skipped), Some("not this"))
    );
    assert!(
        orch.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == plan.id),
        "the declined step's work landed"
    );
}

/// MOD-138 M2 D8, blueprint F14: auto mode downgrades every soft gate to `never`, and an
/// `asks_you` node still stops; approve walks on, and the other steps pass `skipped`.
pub(super) async fn auto_mode_never_downgrades_an_asks_you_stop<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Always, |phase| phase.gate_hard = false).await;
    feat_3_asks_at_plan(&orch).await;

    let (run, rest) = start_in(&orch, ids::HTUI_FEAT_3, RunMode::Auto).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(1), None),
        "{rest:?}"
    );
    let snapshot = snapshot_of(&orch, run).await;
    assert!(
        snapshot
            .phases
            .iter()
            .all(|phase| phase.gate_effective == Gate::Never),
        "auto mode downgraded every gate"
    );
    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        (0..4)
            .map(|position| at(&steps, position, 1).gate_outcome)
            .collect::<Vec<_>>(),
        [
            Some(GateOutcome::Skipped),
            Some(GateOutcome::Approved),
            Some(GateOutcome::Skipped),
            Some(GateOutcome::Skipped),
        ]
    );
}

/// MOD-138 M2 D7: a back `asks_you` edge `review → plan` loops on approve. The approved `review`
/// is `done`, the walk owes `Loop`, and the loop retires `plan`, `implement` and `review` (the
/// region) and walks them again, `review` stopping at attempt 2 with budget left. A reject there
/// declines the edge and the run finishes.
pub(super) async fn a_back_asks_you_approved_loops<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    feat_3_asks_back(&orch, 2).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(3), None),
        "{rest:?}"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body
            == "step `review` attempt 1 waits on you: approve takes `plan` (loops back); reject \
                or accept artifact declines it, and the step's work lands either way; retry \
                redoes the step"),
        "{notes:?}"
    );

    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(3), None),
        "{rest:?}"
    );
    assert_eq!(sorted_shape(&orch, run).await, ONE_ASKS_YOU_TURN);
    assert_eq!(
        step_at(&orch, run, 3, 1).await.gate_outcome,
        Some(GateOutcome::Approved),
        "the approve stays on the retired row"
    );

    let rest = act(&orch, run, Act::Reject).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "a reject declines the back edge: {rest:?}"
    );
    assert_eq!(
        step_at(&orch, run, 3, 2).await.gate_outcome,
        Some(GateOutcome::Skipped)
    );
}

/// MOD-138 M2 D7, blueprint §2.4: a crash between the approve's `answer_gate` and its unpark
/// leaves the run parked over a `done` + `approved` `review`, whose cursor is `Loop`, which is
/// resumable. `Unblock` resumes the run: the unpark, the merge the approve owed, then the loop.
pub(super) async fn a_crash_between_an_asks_you_approve_and_its_loop_is_replayed<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    feat_3_asks_back(&orch, 2).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let review = step_at(&orch, run, 3, 1).await;
    assert!(
        orch.store()
            .answer_gate(review.id, GateOutcome::Approved, None, orch.clock().now())
            .await
            .expect("MemStore takes the answer"),
        "the crash: answered, never unparked"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);

    let (case, rest) = unblock(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(case, UnblockCase::Resume(run));
    let rest = rest.expect("the resume case walks the run");
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(3), None),
        "{rest:?}"
    );
    assert_eq!(sorted_shape(&orch, run).await, ONE_ASKS_YOU_TURN);
    assert!(
        orch.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == review.id),
        "the approved review's merge was replayed"
    );
}

/// MOD-138 M2 D7, blueprint A9: with `loop_limit = 1` the second `review` stops as the
/// escalation (`asks_you loop exhausted`), the item is not blocked, and approve then walks on:
/// no `Loop` is owed once the budget is spent, so the run finishes with no third attempt.
pub(super) async fn a_spent_back_asks_you_escalates_and_approve_walks_on<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    feat_3_asks_back(&orch, 1).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;

    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (
            RunStatus::AwaitingApproval,
            Some(3),
            Some(RunFailure::LoopExhausted {
                kind: EdgeKind::AsksYou,
                from: "review".to_owned(),
                to: "plan".to_owned(),
                attempts: 2,
            })
        ),
        "{rest:?}"
    );
    assert_eq!(sorted_shape(&orch, run).await, ONE_ASKS_YOU_TURN);
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "A9: the escalation does not block the item"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body
            == "asks_you loop exhausted after 2 attempts: `review` to `plan`: phase `plan`, \
                attempt 2, stop reason `exhausted`"),
        "{notes:?}"
    );

    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert!(
        steps_of(&orch, run)
            .await
            .iter()
            .all(|step| step.attempt <= 2),
        "no third attempt"
    );
    assert_eq!(
        step_at(&orch, run, 3, 2).await.gate_outcome,
        Some(GateOutcome::Approved)
    );
}

/// MOD-138 M2 plan Q-A: a decision is written once and read from its row. `prd` decides on its
/// changed paths and the run parks at `plan`'s gate; a restarted process (a fresh isolator)
/// approves it, and walks the stored decision with no second `changed_paths` call, although its
/// isolator would now answer no paths at all.
pub(super) async fn a_branch_decision_is_read_from_its_row_after_a_restart<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |phase| {
        phase.input_kinds.clear();
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    feat_3_diamond(
        &orch,
        &serde_json::json!({"any_changed_path_matches": ["src/**"]}),
    )
    .await;
    orch.isolator()
        .script_changed_paths(changed(repo, &["src/lib.rs"], false));
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "{rest:?}"
    );
    let decided = Some(serde_json::json!({"plan": true, "implement": false}));
    assert_eq!(branch_at(&orch, run, 0).await, decided);
    assert_eq!(orch.isolator().changed_path_requests().len(), 1);

    let other = orch.restarted();
    other
        .isolator()
        .script_changed_paths(ChangedPaths::default());
    let rest = approve(&other, run, 1).await;
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    assert!(
        other.isolator().changed_path_requests().is_empty(),
        "the decision was read from its row"
    );
    assert_eq!(branch_at(&other, run, 0).await, decided);
    assert_eq!(
        sorted_shape(&other, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (3, 1, StepStatus::Done),
        ]
    );
}

/// Blueprint A2 (plan Q-B over D8): accept artifact on a node with an `asks_you` edge declines
/// it. `prd → plan` is `asks_you`; `prd` is promoted and accepted: it lands `done` with
/// `skipped`, its work is merged, every later node is skipped, and the run finishes.
pub(super) async fn accepting_an_artifact_on_an_asks_you_node_declines_its_edges<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    free_feat_3(&orch).await;
    author_edges(
        &orch,
        ids::HTUI_FEAT_3,
        &[
            ("prd", "plan", EdgeKind::AsksYou, None, None),
            ("plan", "implement", EdgeKind::Next, None, None),
            ("implement", "review", EdgeKind::Next, None, None),
            (
                "review",
                "implement",
                EdgeKind::ChangesRequested,
                None,
                Some(1),
            ),
        ],
    )
    .await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "{rest:?}"
    );
    let prd = step_at(&orch, run, 0, 1).await;
    promote(&orch, run, prd.id).await;
    orch.verifier().script_report(FakeVerifier::pass());

    let outcome = accept(&orch, run, prd.id)
        .await
        .expect("a promoted step with its document");
    let CommandOutcome::Accepted { rest } = outcome else {
        panic!("`AcceptArtifact` answers `Accepted`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.failure.clone()),
        (RunStatus::Done, None),
        "{rest:?}"
    );
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(
        (prd.status, prd.gate_outcome),
        (StepStatus::Done, Some(GateOutcome::Skipped))
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [(0, 1, StepStatus::Done)],
        "`plan` and everything after it are skipped"
    );
    assert!(
        orch.isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == prd.id),
        "the accepted work landed"
    );
}

/// Blueprint A3: a human's reject on a node with both a `changes_requested` and an `asks_you`
/// edge loops over `changes_requested`, which wins over the decline. FEAT-3's `review` keeps
/// its review loop and gains a back `asks_you` to `plan`: the reject retires `implement` and the
/// rejected `review` (not `plan`), and the second `review` stops again.
pub(super) async fn a_reject_on_a_verdict_reading_asks_you_node_loops<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "review",
        "plan",
        EdgeKind::AsksYou,
        None,
        Some(2),
    )
    .await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3)),
        "the approving review stops at its `asks_you` edge: {rest:?}"
    );

    let rest = act(&orch, run, Act::Reject).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(3), None),
        "{rest:?}"
    );
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::Done),
            (3, 1, StepStatus::Cancelled),
            (3, 2, StepStatus::AwaitingApproval),
        ]
    );
    let review = step_at(&orch, run, 3, 1).await;
    assert_eq!(
        (review.gate_outcome, review.gate_note.as_deref()),
        (Some(GateOutcome::Rejected), Some("not this"))
    );
}

/// MOD-138 M2 D8 ("on a failed settle its own gate applies"): only the stop of an `ok` settle
/// declines on a reject. `plan → implement` is `asks_you` and `plan` gates `always`; `plan`
/// refuses, so it parks at its own gate with no stop note, and a human's reject there is the
/// ordinary one (blueprint A3, with no `changes_requested` or `fails` edge out of `plan`): the
/// step is `failed` with `rejected`, the run ends `rejected: plan`, and none of `plan`'s work
/// lands.
pub(super) async fn a_reject_of_a_failed_park_on_an_asks_you_node_ends_the_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    feat_3_asks_at_plan(&orch).await;
    orch.script(
        "plan",
        1,
        ScriptedStep::failing(htui_agent::event::StopReason::Refusal),
    );

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::AwaitingApproval, Some(1), None),
        "the failed `plan` parks at its own gate: {rest:?}"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        !notes.iter().any(|body| body.contains(" waits on you: ")),
        "a failed settle writes no stop note: {notes:?}"
    );

    let rest = act(&orch, run, Act::Reject).await;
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
    // MOD-164 D11: the run ends with its capture row, skipped (no light model).
    assert_eq!(
        sorted_shape(&orch, run).await,
        [
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Failed)
        ]
    );
    let plan = step_at(&orch, run, 1, 1).await;
    assert_eq!(
        (plan.gate_outcome, plan.gate_note.as_deref()),
        (Some(GateOutcome::Rejected), Some("not this"))
    );
    assert!(
        !orch
            .isolator()
            .reconciles()
            .iter()
            .any(|(winner, _)| *winner == plan.id),
        "the failed step's work did not land"
    );
}
