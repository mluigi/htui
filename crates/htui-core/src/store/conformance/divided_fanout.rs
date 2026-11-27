//! MOD-139 M1 and M2 divided fan-out.

use super::*;

// ---- MOD-139 M1: divided fan-out's records (plan D1, D4-D6, blueprint §T2.1) ----------------

/// MOD-139 D4: a `proposed` revision request of `run` under `planner` at `revision`, with a fresh
/// id, the `parts` scope, `base_position` `5 + revision` and a recognisable body and digest.
pub(super) fn new_run_plan(run: RunId, planner: StepId, revision: i32) -> NewRunPlan {
    NewRunPlan {
        id: RunPlanId::new(),
        run_id: run,
        revision,
        planner_step_id: planner,
        scope: PlanScope::Parts,
        base_position: 5 + revision,
        body: json!({"scope": "parts", "parts": [{"key": "api"}]}),
        digest: format!("sha256:case-{revision}"),
    }
}

/// A step request of `run` at `position` (attempt 1, fan-out 0) with `role`, `parent` and `key`.
pub(super) fn role_step(
    run: RunId,
    position: i32,
    role: StepRole,
    parent: Option<StepId>,
    key: Option<&str>,
) -> NewRunStep {
    NewRunStep {
        role,
        parent_step_id: parent,
        node_key: key.map(str::to_owned),
        ..new_run_step(run, position, 1, 0)
    }
}

/// The row [`WriteStore::insert_run_plan`] answers for `plan`, stamped at `at` both times:
/// `proposed`, no `base_refs`, every other column as given (MOD-139 D4).
pub(super) fn proposed_row(plan: &NewRunPlan, at: DateTime<Utc>) -> RunPlan {
    RunPlan {
        id: plan.id,
        run_id: plan.run_id,
        revision: plan.revision,
        planner_step_id: plan.planner_step_id,
        scope: plan.scope,
        status: PlanStatus::Proposed,
        base_position: plan.base_position,
        base_refs: None,
        body: plan.body.clone(),
        digest: plan.digest.clone(),
        created_at: at,
        updated_at: at,
    }
}

/// `new` is refused before anything is written, with [`run_step_refusal`]'s exact sentence, and
/// `run`'s steps are unchanged after it.
pub(super) async fn step_refused_exactly<S: WriteStore>(
    case: &str,
    store: &S,
    new: NewRunStep,
    what: &str,
) {
    let sentence = run_step_refusal(&new)
        .unwrap_or_else(|| panic!("{case}: {what} is a row the refusal names"));
    let run = new.run_id;
    let before = store.run_steps(run).await.expect(case);
    constraint_exactly(case, store.create_step(new).await, &sentence, what);
    assert_eq!(
        store.run_steps(run).await.expect(case),
        before,
        "{case}: {what} wrote nothing"
    );
}

/// MOD-139 D1, D4: `create_step` writes `role`, `parent_step_id` and `node_key` once, and every
/// read answers them: a planner, a part under it, and the three stages at the reserved positions.
/// The fence fixture's own step reads `step` with neither field. A step that names itself as its
/// parent is refused with [`run_step_refusal`]'s sentence.
pub(super) async fn create_step_writes_role_parent_and_node_key<S: WriteStore>(store: &S) {
    const CASE: &str = "create_step_writes_role_parent_and_node_key";
    let (run, first) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    let planner = store
        .create_step(role_step(run, 1, StepRole::Planner, None, None))
        .await
        .expect(CASE);
    let part = store
        .create_step(role_step(
            run,
            5,
            StepRole::Part,
            Some(planner.id),
            Some("implement/api"),
        ))
        .await
        .expect(CASE);
    let mut stages = Vec::new();
    for (position, key) in [(-3, "pick"), (-2, "prepare"), (-1, "collect")] {
        stages.push(
            store
                .create_step(role_step(run, position, StepRole::Stage, None, Some(key)))
                .await
                .expect(CASE),
        );
    }

    assert_eq!(
        (
            planner.role,
            planner.parent_step_id,
            planner.node_key.as_deref()
        ),
        (StepRole::Planner, None, None),
        "{CASE}: the planner row carries what was asked"
    );
    assert_eq!(
        (part.role, part.parent_step_id, part.node_key.as_deref()),
        (StepRole::Part, Some(planner.id), Some("implement/api")),
        "{CASE}: the part names its planner and its node key"
    );
    assert_eq!(
        stages
            .iter()
            .map(|row| (
                row.position,
                row.role,
                row.parent_step_id,
                row.node_key.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            (-3, StepRole::Stage, None, Some("pick")),
            (-2, StepRole::Stage, None, Some("prepare")),
            (-1, StepRole::Stage, None, Some("collect")),
        ],
        "{CASE}: each stage sits at its reserved position with its key"
    );

    let rows = store.run_steps(run).await.expect(CASE);
    let fixture = rows
        .iter()
        .find(|row| row.id == first)
        .unwrap_or_else(|| panic!("{CASE}: the fixture step is listed"))
        .clone();
    let mut expected = stages.clone();
    expected.extend([fixture.clone(), planner, part]);
    assert_eq!(
        rows, expected,
        "{CASE}: run_steps answers the returned rows, the stages first (position order)"
    );
    assert_eq!(
        (fixture.role, fixture.parent_step_id, fixture.node_key),
        (StepRole::Step, None, None),
        "{CASE}: an ordinary step reads `step` with no parent and no key"
    );

    // A step never names itself as its parent (MOD-139 M1 R1): Postgres's self-parent CHECK and
    // MemStore refuse it alike, with the one sentence, and nothing is listed.
    let own = StepId::new();
    step_refused_exactly(
        CASE,
        store,
        NewRunStep {
            id: own,
            ..role_step(run, 6, StepRole::Part, Some(own), Some("implement/self"))
        },
        "a step that is its own parent",
    )
    .await;
    assert!(
        !store
            .run_steps(run)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == own),
        "{CASE}: the self-parented row is not listed"
    );
}

/// MOD-139 D1, D4: a part names both its planner step and its node key; either missing is refused
/// with [`run_step_refusal`]'s sentence on every store, and nothing is written.
pub(super) async fn create_step_refuses_a_part_without_parent_or_key<S: WriteStore>(store: &S) {
    const CASE: &str = "create_step_refuses_a_part_without_parent_or_key";
    let (run, planner) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    step_refused_exactly(
        CASE,
        store,
        role_step(run, 5, StepRole::Part, None, Some("implement/api")),
        "a part without its parent step",
    )
    .await;
    step_refused_exactly(
        CASE,
        store,
        role_step(run, 5, StepRole::Part, Some(planner), None),
        "a part without its node key",
    )
    .await;
}

/// MOD-139 D1 (ANA-33 §7.11), MOD-164 D3, MOD-166 M2 D1: positions -5..-1 are the stage rows' and
/// only theirs, and a stage names revalidate, capture, pick, prepare or collect. Each refusal is [`run_step_refusal`]'s
/// sentence on every store, and nothing is written. The capture stage at -4 is accepted.
pub(super) async fn create_step_reserves_negative_positions_for_stages<S: WriteStore>(store: &S) {
    const CASE: &str = "create_step_reserves_negative_positions_for_stages";
    let (run, _) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    let refused = [
        (
            role_step(run, 0, StepRole::Stage, None, Some("collect")),
            "a stage at position 0",
        ),
        (
            role_step(run, -6, StepRole::Stage, None, Some("capture")),
            "a stage at position -6",
        ),
        (
            role_step(run, -6, StepRole::Step, None, None),
            "a step at position -6",
        ),
        (
            role_step(run, -1, StepRole::Stage, None, Some("nope")),
            "a stage keyed `nope`",
        ),
        (
            role_step(run, -1, StepRole::Stage, None, None),
            "a stage with no key",
        ),
        (
            role_step(run, -1, StepRole::Step, None, None),
            "a step at position -1",
        ),
        (
            role_step(run, -2, StepRole::Planner, None, None),
            "a planner at position -2",
        ),
    ];
    for (new, what) in refused {
        step_refused_exactly(CASE, store, new, what).await;
    }
    let capture = role_step(run, -4, StepRole::Stage, None, Some(CAPTURE_KEY));
    let written = store
        .create_step(capture.clone())
        .await
        .unwrap_or_else(|e| panic!("{CASE}: the capture stage at -4 is accepted: {e:?}"));
    assert_eq!(
        (written.position, written.role, written.node_key.as_deref()),
        (CAPTURE_POSITION, StepRole::Stage, Some(CAPTURE_KEY)),
        "{CASE}: the capture stage reads back"
    );
}

/// The sentence both stores give a `run_step.parent_step_id` that names no step of `run`, an
/// unknown step or a step of another run alike (MOD-139 M1 F1: the parent foreign key is
/// `(run_id, parent_step_id)`, so Postgres cannot tell the two apart either).
pub(super) fn parent_not_in_run(parent: StepId, run: RunId) -> String {
    references_no_row(
        "run_step.parent_step_id",
        parent,
        &format!("run_step of run {run}"),
    )
}

/// MOD-139 D1: a part's parent is a `run_step` row of its run. An unknown one is refused with
/// [`parent_not_in_run`]'s sentence on every store, and nothing is written.
pub(super) async fn create_step_refuses_an_unknown_parent_step<S: WriteStore>(store: &S) {
    const CASE: &str = "create_step_refuses_an_unknown_parent_step";
    let (run, _) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    let before = store.run_steps(run).await.expect(CASE);
    let unknown = StepId::new();
    constraint_exactly(
        CASE,
        store
            .create_step(role_step(
                run,
                5,
                StepRole::Part,
                Some(unknown),
                Some("implement/api"),
            ))
            .await,
        &parent_not_in_run(unknown, run),
        "a part under an unknown step",
    );
    assert_eq!(
        store.run_steps(run).await.expect(CASE),
        before,
        "{CASE}: the refused part wrote nothing"
    );
}

/// MOD-139 M1 F1 (ANA-33 §7.4, §7.5): a part's parent is its planner step in the same run. A part
/// of run B under a step of run A is refused with [`parent_not_in_run`]'s sentence on every
/// store and writes nothing in either run; so no project delete can cascade across runs.
pub(super) async fn create_step_refuses_a_parent_in_another_run<S: WriteStore>(store: &S) {
    const CASE: &str = "create_step_refuses_a_parent_in_another_run";
    let (run_a, _) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    let planner_a = store
        .create_step(role_step(run_a, 1, StepRole::Planner, None, None))
        .await
        .expect(CASE)
        .id;
    let run_b = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let before_a = store.run_steps(run_a).await.expect(CASE);
    let before_b = store.run_steps(run_b).await.expect(CASE);

    constraint_exactly(
        CASE,
        store
            .create_step(role_step(
                run_b,
                2,
                StepRole::Part,
                Some(planner_a),
                Some("implement/api"),
            ))
            .await,
        &parent_not_in_run(planner_a, run_b),
        "a part of run B under run A's planner",
    );
    assert_eq!(
        store.run_steps(run_b).await.expect(CASE),
        before_b,
        "{CASE}: the refused part wrote nothing in run B"
    );
    assert_eq!(
        store.run_steps(run_a).await.expect(CASE),
        before_a,
        "{CASE}: nor in run A"
    );
}

/// MOD-139 D4: `insert_run_plan` writes a `proposed` revision with no `base_refs`, stamped once,
/// and answers the stored row; `run_plans` lists a run's revisions in revision order whatever the
/// insert order, and an unknown run has none.
pub(super) async fn insert_run_plan_writes_a_proposed_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "insert_run_plan_writes_a_proposed_revision";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    let mut written = Vec::new();
    for revision in [1, 0] {
        let plan = new_run_plan(run, planner, revision);
        let row = store
            .insert_run_plan(StepFence::Lease(a), plan.clone())
            .await
            .expect(CASE);
        assert_eq!(
            row,
            proposed_row(&plan, row.created_at),
            "{CASE}: revision {revision} is stored as given, at proposed, with no base_refs \
             and created_at == updated_at"
        );
        written.push(row);
    }
    written.reverse();
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        written,
        "{CASE}: run_plans answers the returned rows in revision order"
    );
    assert_eq!(
        store.run_plans(RunId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: an unknown run has no plans"
    );
}

/// MOD-139 D4: `(run_id, revision)` is unique and so is the id; each repeat is refused with its
/// sentence and writes nothing.
pub(super) async fn insert_run_plan_refuses_a_taken_revision_or_id<S: WriteStore>(store: &S) {
    const CASE: &str = "insert_run_plan_refuses_a_taken_revision_or_id";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    let first = new_run_plan(run, planner, 0);
    let stored = store
        .insert_run_plan(StepFence::Lease(a), first.clone())
        .await
        .expect(CASE);

    constraint_exactly(
        CASE,
        store
            .insert_run_plan(StepFence::Lease(a), new_run_plan(run, planner, 0))
            .await,
        &plan_revision_taken(run, 0),
        "a second revision 0 under a fresh id",
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        vec![stored.clone()],
        "{CASE}: the taken revision wrote nothing"
    );

    constraint_exactly(
        CASE,
        store
            .insert_run_plan(
                StepFence::Lease(a),
                NewRunPlan {
                    id: first.id,
                    ..new_run_plan(run, planner, 1)
                },
            )
            .await,
        &already_exists("run_plan", first.id),
        "revision 1 under the first plan's id",
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        vec![stored],
        "{CASE}: the taken id wrote nothing"
    );
}

/// MOD-139 D4 (blueprint §1): `insert_run_plan` decides the shape before any read, then the run,
/// then the fence, then the planner step. Nothing is written by any refusal.
pub(super) async fn insert_run_plan_refusal_order<S: WriteStore>(store: &S) {
    const CASE: &str = "insert_run_plan_refusal_order";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    let other_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let foreign = store
        .create_step(new_run_step(other_run, 0, 1, 0))
        .await
        .expect(CASE)
        .id;

    // (a) The shape first: a negative revision on an unknown run is the shape's refusal.
    let shapeless = new_run_plan(RunId::new(), planner, -1);
    let sentence = run_plan_refusal(&shapeless)
        .unwrap_or_else(|| panic!("{CASE}: revision -1 is refused by its shape"));
    constraint_exactly(
        CASE,
        store.insert_run_plan(StepFence::Lease(a), shapeless).await,
        &sentence,
        "revision -1 on an unknown run",
    );

    // (b) Then the run.
    let unknown = store
        .insert_run_plan(StepFence::Lease(a), new_run_plan(RunId::new(), planner, 0))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );

    // (c) Then the fence, before the planner: a foreign planner under a stale fence is Fenced.
    for fence in [StepFence::Lease(b), StepFence::Unleased] {
        for step in [planner, foreign] {
            let outcome = store
                .insert_run_plan(fence, new_run_plan(run, step, 0))
                .await;
            assert!(
                matches!(outcome, Err(StoreError::Fenced { step: s }) if s == step),
                "{CASE}: {fence:?} with planner {step} is fenced on the planner step, \
                 got {outcome:?}"
            );
        }
    }

    // (d) Then the planner step: another run's step, or no step at all.
    for step in [foreign, StepId::new()] {
        constraint_exactly(
            CASE,
            store
                .insert_run_plan(StepFence::Lease(a), new_run_plan(run, step, 0))
                .await,
            &planner_not_in_run(step, run),
            "a planner that is no step of the run",
        );
    }

    // (e) Nothing was written.
    for of in [run, other_run] {
        assert_eq!(
            store.run_plans(of).await.expect(CASE),
            Vec::new(),
            "{CASE}: no refusal wrote a plan"
        );
    }
}

/// MOD-139 D5: a project's delete counts its runs' plans, shows them in the reach first, and
/// takes them.
pub(super) async fn project_delete_takes_the_run_plans<S: WriteStore>(store: &S) {
    const CASE: &str = "project_delete_takes_the_run_plans";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    for revision in [0, 1] {
        store
            .insert_run_plan(StepFence::Lease(a), new_run_plan(run, planner, revision))
            .await
            .expect(CASE);
    }
    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: fixture project reach"));
    assert_eq!(reach.run_plans, 2, "{CASE}: the reach counts both plans");
    let report = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before are the counts the delete took (PRD D13)"
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        Vec::new(),
        "{CASE}: the plans went with their run"
    );
}

/// MOD-139 D6 (blueprint P-3): a phase may not be named `<x>:plan`, the key a divided phase's
/// planner takes. `create_phase`, `update_phase` and `replace_graph` refuse it with one sentence on
/// every store and write nothing; a reserved template name keeps its own refusal, first.
pub(super) async fn phase_name_with_the_plan_suffix_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "phase_name_with_the_plan_suffix_is_refused";
    const NAME: &str = "implement:plan";
    let (graph, phases) =
        scratch_graph(CASE, store, "divided", &["plan", "implement", "review"]).await;
    let stored = store.phases(graph).await.expect(CASE);
    assert_eq!(
        stored.len(),
        phases.len(),
        "{CASE}: the graph holds its three phases"
    );
    let before = body_now(CASE, store, graph).await;
    let revision = before.graph.revision;

    constraint_exactly(
        CASE,
        store.create_phase(&new_phase(graph, 7, NAME)).await,
        &plan_suffix_phase_name(NAME),
        "create_phase of a planner key",
    );
    constraint_exactly(
        CASE,
        store.create_phase(&new_phase(graph, 7, "judge")).await,
        &reserved_phase_name("judge"),
        "create_phase of a template role",
    );
    constraint_exactly(
        CASE,
        store
            .update_phase(
                stored[1].id,
                stored[1].updated_at,
                PhasePatch {
                    name: Some(NAME.to_owned()),
                    ..PhasePatch::default()
                },
            )
            .await,
        &plan_suffix_phase_name(NAME),
        "update_phase renaming a phase to a planner key",
    );

    let mut body = before.clone();
    body.nodes[1].phase.name = NAME.to_owned();
    constraint_exactly(
        CASE,
        store.replace_graph(graph, revision, body.clone()).await,
        &plan_suffix_phase_name(NAME),
        "replace_graph with a node named as a planner key",
    );
    body.nodes[1].phase.name = "judge".to_owned();
    constraint_exactly(
        CASE,
        store.replace_graph(graph, revision, body).await,
        &reserved_phase_name("judge"),
        "replace_graph with a node named as a template role",
    );

    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: no refusal wrote anything or moved the revision"
    );
    assert_eq!(
        store.phases(graph).await.expect(CASE),
        stored,
        "{CASE}: the phases are as they were"
    );
}

// ---- MOD-139 M2: admission, abandonment and part documents (plan D9, D12, blueprint §T1.4) ----

/// MOD-139 M2 D9: an admission of `parts` under the `running` planner `planner` of `run`, with a
/// one-repo `base_refs` and the seam clock as the planner's `finished_at`.
pub(super) fn admission(
    run: RunId,
    planner: StepId,
    plan: PlanToAdmit,
    parts: Vec<NewRunStep>,
) -> PlanAdmission {
    PlanAdmission {
        run_id: run,
        planner_step_id: planner,
        plan,
        base_refs: json!({"repo": "abc"}),
        parts,
        at: seam_clock(),
    }
}

/// MOD-139 M2 D9: the part row `implement/<key>` of `run` at `position` under `planner`, its
/// `phase_name` the same text as its `node_key`.
pub(super) fn part(run: RunId, planner: StepId, position: i32, key: &str) -> NewRunStep {
    let key = format!("implement/{key}");
    NewRunStep {
        phase_name: key.clone(),
        ..role_step(run, position, StepRole::Part, Some(planner), Some(&key))
    }
}

/// The row [`WriteStore::admit_plan`] answers for a `New` plan: `admitted` with `base_refs`, every
/// other column as given, the two stamps the store's (MOD-139 M2 D9).
pub(super) fn admitted_row(
    plan: &NewRunPlan,
    base_refs: &Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> RunPlan {
    RunPlan {
        status: PlanStatus::Admitted,
        base_refs: Some(base_refs.clone()),
        updated_at,
        ..proposed_row(plan, created_at)
    }
}

/// Moves `step` `pending -> running`, as the engine does before it admits under a planner.
pub(super) async fn start_planner<S: WriteStore>(case: &str, store: &S, step: StepId) {
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, seam_clock())
            .await
            .expect(case),
        "{case}: the planner moves pending -> running"
    );
}

/// The status of `step` among `run`'s rows.
pub(super) async fn step_status<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    step: StepId,
) -> StepStatus {
    store
        .run_steps(run)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.id == step)
        .unwrap_or_else(|| panic!("{case}: step {step} is listed"))
        .status
}

/// MOD-139 M2 D9: a `New` revision is admitted in one write: the plan is stored `admitted` with
/// its `base_refs` and both stamps equal, each part row is `pending` as given, and the planner is
/// `done` at the admission's instant.
pub(super) async fn admit_plan_admits_a_new_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_admits_a_new_revision";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let plan = new_run_plan(run, planner, 0);
    let parts = vec![part(run, planner, 5, "api"), part(run, planner, 6, "ui")];
    let request = admission(run, planner, PlanToAdmit::New(plan.clone()), parts.clone());

    let row = store
        .admit_plan(StepFence::Lease(a), request.clone())
        .await
        .expect(CASE);
    assert_eq!(
        row,
        admitted_row(&plan, &request.base_refs, row.created_at, row.updated_at),
        "{CASE}: the plan is stored as given, admitted, with its base_refs"
    );
    assert_eq!(
        row.created_at, row.updated_at,
        "{CASE}: a plan inserted admitted is stamped once"
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        vec![row],
        "{CASE}: run_plans answers the admitted row"
    );

    let rows = store.run_steps(run).await.expect(CASE);
    assert_eq!(rows.len(), 3, "{CASE}: the planner and its two parts");
    let planner_row = rows
        .iter()
        .find(|row| row.id == planner)
        .unwrap_or_else(|| panic!("{CASE}: the planner is listed"));
    assert_eq!(
        (planner_row.status, planner_row.finished_at),
        (StepStatus::Done, Some(request.at)),
        "{CASE}: the planner is done at the admission's instant"
    );
    for new in &parts {
        let row = rows
            .iter()
            .find(|row| row.id == new.id)
            .unwrap_or_else(|| panic!("{CASE}: part {} is listed", new.phase_name));
        assert_eq!(
            (
                row.status,
                row.role,
                row.parent_step_id,
                row.node_key.as_deref(),
                row.phase_name.as_str(),
                (row.position, row.attempt, row.fanout_index),
                (row.agent_id, row.model.as_deref()),
                (row.started_at, row.finished_at),
            ),
            (
                StepStatus::Pending,
                StepRole::Part,
                Some(planner),
                new.node_key.as_deref(),
                new.phase_name.as_str(),
                (new.position, 1, 0),
                (new.agent_id, new.model.as_deref()),
                (None, None),
            ),
            "{CASE}: part {} is written pending, as given",
            new.phase_name
        );
    }
}

/// MOD-139 M2 D9: a `proposed` revision (written by `insert_run_plan`) is admitted in place: the
/// same row, now `admitted` with `base_refs`, its `created_at` kept and `updated_at` not before
/// it; the planner is `done` and the part `pending`.
pub(super) async fn admit_plan_admits_a_proposed_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_admits_a_proposed_revision";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let proposed = store
        .insert_run_plan(StepFence::Lease(a), new_run_plan(run, planner, 1))
        .await
        .expect(CASE);
    let only = part(run, planner, 6, "api");
    let request = admission(
        run,
        planner,
        PlanToAdmit::Proposed(proposed.id),
        vec![only.clone()],
    );

    let row = store
        .admit_plan(StepFence::Lease(a), request.clone())
        .await
        .expect(CASE);
    assert_eq!(
        row,
        RunPlan {
            status: PlanStatus::Admitted,
            base_refs: Some(request.base_refs.clone()),
            updated_at: row.updated_at,
            ..proposed.clone()
        },
        "{CASE}: the proposed row is admitted in place, every other column kept"
    );
    assert!(
        row.updated_at >= row.created_at,
        "{CASE}: updated_at is not before created_at"
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        vec![row],
        "{CASE}: run_plans answers the one admitted row"
    );
    assert_eq!(
        step_status(CASE, store, run, planner).await,
        StepStatus::Done,
        "{CASE}: the planner is done"
    );
    assert_eq!(
        step_status(CASE, store, run, only.id).await,
        StepStatus::Pending,
        "{CASE}: the part is pending"
    );
}

/// What a refused admission must leave behind: `run`'s rows as `before`, the planner still
/// `running`, and no plan on `run`.
pub(super) async fn admission_wrote_nothing<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    before: &[RunStep],
    what: &str,
) {
    assert_eq!(
        store.run_steps(run).await.expect(case),
        before,
        "{case}: {what} wrote no step and moved none"
    );
    assert_eq!(
        store.run_plans(run).await.expect(case),
        Vec::new(),
        "{case}: {what} wrote no plan"
    );
}

/// MOD-139 M2 D9 (blueprint §1.4): `admit_plan` decides the shape before any read, then the run,
/// then the fence (before the planner), then the planner, then the planner's status. Nothing is
/// written by any refusal.
pub(super) async fn admit_plan_refusal_order<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_refusal_order";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let other_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let foreign = store
        .create_step(new_run_step(other_run, 0, 1, 0))
        .await
        .expect(CASE)
        .id;
    let pending = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let before = store.run_steps(run).await.expect(CASE);
    let before_other = store.run_steps(other_run).await.expect(CASE);
    let request = |run: RunId, planner: StepId| {
        admission(
            run,
            planner,
            PlanToAdmit::New(new_run_plan(run, planner, 0)),
            vec![part(run, planner, 5, "api")],
        )
    };

    // (a) The shape first: a bad `base_refs` on an unknown run is the shape's refusal.
    let shapeless = PlanAdmission {
        base_refs: json!([]),
        ..request(RunId::new(), planner)
    };
    let sentence = plan_admission_refusal(&shapeless)
        .unwrap_or_else(|| panic!("{CASE}: an array of base_refs is refused by its shape"));
    constraint_exactly(
        CASE,
        store.admit_plan(StepFence::Lease(a), shapeless).await,
        &sentence,
        "an array of base_refs on an unknown run",
    );

    // (b) Then the run.
    let unknown = store
        .admit_plan(StepFence::Lease(a), request(RunId::new(), planner))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );

    // (c) Then the fence, before the planner: a foreign planner under a stale fence is Fenced.
    for fence in [StepFence::Lease(b), StepFence::Unleased] {
        for step in [planner, foreign] {
            let outcome = store.admit_plan(fence, request(run, step)).await;
            assert!(
                matches!(outcome, Err(StoreError::Fenced { step: s }) if s == step),
                "{CASE}: {fence:?} with planner {step} is fenced on the planner step, \
                 got {outcome:?}"
            );
        }
    }

    // (d) Then the planner: another run's step, or no step at all.
    for step in [foreign, StepId::new()] {
        constraint_exactly(
            CASE,
            store
                .admit_plan(StepFence::Lease(a), request(run, step))
                .await,
            &planner_not_in_run(step, run),
            "a planner that is no step of the run",
        );
    }

    // (e) Then the planner's status: a `pending` planner was never started.
    constraint_exactly(
        CASE,
        store
            .admit_plan(StepFence::Lease(a), request(run, pending))
            .await,
        &planner_not_running(pending, StepStatus::Pending),
        "a pending planner",
    );

    admission_wrote_nothing(CASE, store, run, &before, "no refusal").await;
    admission_wrote_nothing(CASE, store, other_run, &before_other, "no refusal").await;
    assert_eq!(
        step_status(CASE, store, run, planner).await,
        StepStatus::Running,
        "{CASE}: the planner is still running"
    );
}

/// MOD-139 M2 D9: every admitted row is a part of this run under this planner. A part of another
/// run, a part under another step and a `step` row are each refused with their own sentence before
/// any read, and nothing is written.
pub(super) async fn admit_plan_refuses_a_foreign_part<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_refuses_a_foreign_part";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let other_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let sibling = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let before = store.run_steps(run).await.expect(CASE);

    let of_other_run = part(other_run, planner, 5, "api");
    let under_sibling = part(run, sibling, 5, "api");
    let plain = role_step(run, 5, StepRole::Step, Some(planner), None);
    for (row, sentence, what) in [
        (
            of_other_run.clone(),
            part_of_another_run(of_other_run.id, run),
            "a part of another run",
        ),
        (
            under_sibling.clone(),
            part_of_another_planner(under_sibling.id, planner),
            "a part under another step of the run",
        ),
        (
            plain.clone(),
            step_not_a_part(plain.id, StepRole::Step),
            "a step row",
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .admit_plan(
                    StepFence::Lease(a),
                    admission(
                        run,
                        planner,
                        PlanToAdmit::New(new_run_plan(run, planner, 0)),
                        vec![part(run, planner, 6, "ui"), row],
                    ),
                )
                .await,
            &sentence,
            what,
        );
    }
    admission_wrote_nothing(CASE, store, run, &before, "a foreign part").await;
    assert_eq!(
        store.run_steps(other_run).await.expect(CASE),
        Vec::new(),
        "{CASE}: nothing was written in the other run"
    );
}

/// MOD-139 M2 D9: a part whose `(run, position, attempt, fanout_index)` slot is taken refuses the
/// whole admission, the first taken slot named; the part before it is not written either.
pub(super) async fn admit_plan_refuses_a_taken_slot<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_refuses_a_taken_slot";
    let a = Uuid::now_v7();
    let (run, _) = leased_step(CASE, store, a, seam_clock()).await;
    let planner = store
        .create_step(role_step(run, 1, StepRole::Planner, None, None))
        .await
        .expect(CASE)
        .id;
    start_planner(CASE, store, planner).await;
    let before = store.run_steps(run).await.expect(CASE);

    constraint_exactly(
        CASE,
        store
            .admit_plan(
                StepFence::Lease(a),
                admission(
                    run,
                    planner,
                    PlanToAdmit::New(new_run_plan(run, planner, 0)),
                    vec![part(run, planner, 5, "api"), part(run, planner, 0, "ui")],
                ),
            )
            .await,
        &step_slot_is_taken(run, 0, 1, 0),
        "a part on the fixture step's slot",
    );
    admission_wrote_nothing(CASE, store, run, &before, "a taken slot").await;
}

/// MOD-139 M2 D9 (blueprint P-4): a planner admits once. After an admission it is `done`, so a
/// second admission on it is refused as not running, and nothing more is written.
pub(super) async fn admit_plan_refuses_a_done_planner<S: WriteStore>(store: &S) {
    const CASE: &str = "admit_plan_refuses_a_done_planner";
    let a = Uuid::now_v7();
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let first = store
        .admit_plan(
            StepFence::Lease(a),
            admission(
                run,
                planner,
                PlanToAdmit::New(new_run_plan(run, planner, 0)),
                vec![part(run, planner, 5, "api"), part(run, planner, 6, "ui")],
            ),
        )
        .await
        .expect(CASE);
    let before = store.run_steps(run).await.expect(CASE);

    constraint_exactly(
        CASE,
        store
            .admit_plan(
                StepFence::Lease(a),
                admission(
                    run,
                    planner,
                    PlanToAdmit::New(new_run_plan(run, planner, 1)),
                    vec![part(run, planner, 7, "api")],
                ),
            )
            .await,
        &planner_not_running(planner, StepStatus::Done),
        "a second admission on a done planner",
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        vec![first],
        "{CASE}: still the one plan"
    );
    assert_eq!(
        store.run_steps(run).await.expect(CASE),
        before,
        "{CASE}: no row at 7, nothing moved"
    );
}

/// MOD-139 M2 D9: a `Proposed` admission names a plan of this planner that may still be admitted.
/// Another planner's plan and an unknown id are refused alike; an abandoned plan is refused by its
/// status. Nothing is written.
pub(super) async fn admit_plan_refuses_a_plan_not_proposed_or_not_its_own<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "admit_plan_refuses_a_plan_not_proposed_or_not_its_own";
    let a = Uuid::now_v7();
    let (run, p) = leased_step(CASE, store, a, seam_clock()).await;
    let q = store
        .create_step(role_step(run, 1, StepRole::Planner, None, None))
        .await
        .expect(CASE)
        .id;
    start_planner(CASE, store, p).await;
    start_planner(CASE, store, q).await;
    let proposed = store
        .insert_run_plan(StepFence::Lease(a), new_run_plan(run, p, 1))
        .await
        .expect(CASE);
    let before = store.run_steps(run).await.expect(CASE);
    let request = |planner: StepId, plan: RunPlanId| {
        admission(
            run,
            planner,
            PlanToAdmit::Proposed(plan),
            vec![part(run, planner, 6, "api")],
        )
    };

    constraint_exactly(
        CASE,
        store
            .admit_plan(StepFence::Lease(a), request(q, proposed.id))
            .await,
        &plan_not_this_planners(proposed.id, q),
        "p's plan admitted under q",
    );
    let unknown = RunPlanId::new();
    constraint_exactly(
        CASE,
        store
            .admit_plan(StepFence::Lease(a), request(p, unknown))
            .await,
        &plan_not_this_planners(unknown, p),
        "an unknown plan",
    );

    assert_eq!(
        store
            .abandon_plans(StepFence::Lease(a), p)
            .await
            .expect(CASE),
        1,
        "{CASE}: p's proposed plan is abandoned"
    );
    constraint_exactly(
        CASE,
        store
            .admit_plan(StepFence::Lease(a), request(p, proposed.id))
            .await,
        &plan_not_proposed(proposed.id, PlanStatus::Abandoned),
        "an abandoned plan",
    );

    assert_eq!(
        store.run_steps(run).await.expect(CASE),
        before,
        "{CASE}: no refusal wrote a step or moved a planner"
    );
    let plans = store.run_plans(run).await.expect(CASE);
    assert_eq!(
        plans
            .iter()
            .map(|row| (row.id, row.status, row.base_refs.clone()))
            .collect::<Vec<_>>(),
        vec![(proposed.id, PlanStatus::Abandoned, None)],
        "{CASE}: the one plan is abandoned, never admitted"
    );
}

/// MOD-139 M2 D9, D11: `abandon_plans` moves the planner's admitted and proposed plans to
/// `abandoned` and counts them; a second call counts none. A stale fence is fenced on the
/// planner, and an unknown planner is not found.
pub(super) async fn abandon_plans_abandons_admitted_and_proposed<S: WriteStore>(store: &S) {
    const CASE: &str = "abandon_plans_abandons_admitted_and_proposed";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, planner) = leased_step(CASE, store, a, seam_clock()).await;
    start_planner(CASE, store, planner).await;
    let admitted = store
        .admit_plan(
            StepFence::Lease(a),
            admission(
                run,
                planner,
                PlanToAdmit::New(new_run_plan(run, planner, 0)),
                vec![part(run, planner, 5, "api"), part(run, planner, 6, "ui")],
            ),
        )
        .await
        .expect(CASE);
    let proposed = store
        .insert_run_plan(StepFence::Lease(a), new_run_plan(run, planner, 1))
        .await
        .expect(CASE);

    assert_eq!(
        store
            .abandon_plans(StepFence::Lease(a), planner)
            .await
            .expect(CASE),
        2,
        "{CASE}: both plans are abandoned"
    );
    let plans = store.run_plans(run).await.expect(CASE);
    assert_eq!(
        plans.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![admitted.id, proposed.id],
        "{CASE}: the two revisions, in revision order"
    );
    for (row, was) in plans.iter().zip([&admitted, &proposed]) {
        assert_eq!(
            row,
            &RunPlan {
                status: PlanStatus::Abandoned,
                updated_at: row.updated_at,
                ..was.clone()
            },
            "{CASE}: revision {} reads abandoned, every other column kept",
            row.revision
        );
        assert!(
            row.updated_at >= row.created_at,
            "{CASE}: revision {}'s updated_at is not before its created_at",
            row.revision
        );
    }
    assert_eq!(
        store
            .abandon_plans(StepFence::Lease(a), planner)
            .await
            .expect(CASE),
        0,
        "{CASE}: a second call abandons nothing"
    );

    let fenced = store.abandon_plans(StepFence::Lease(b), planner).await;
    assert!(
        matches!(fenced, Err(StoreError::Fenced { step }) if step == planner),
        "{CASE}: a stale fence is fenced on the planner, got {fenced:?}"
    );
    let unknown = store
        .abandon_plans(StepFence::Lease(a), StepId::new())
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown planner is NotFound, got {unknown:?}"
    );
    assert_eq!(
        store.run_plans(run).await.expect(CASE),
        plans,
        "{CASE}: the refused calls wrote nothing"
    );
}

/// MOD-139 M2 D12: a divided part's document is its integrate node's (through `{{parts}}`), never a
/// generic input. `resolve_inputs` skips it, but keeps a plain step's document and a hand-written
/// one (whose producing step is none).
pub(super) async fn resolve_inputs_skips_part_documents<S: WriteStore>(store: &S) {
    const CASE: &str = "resolve_inputs_skips_part_documents";
    let (run, _) = leased_step(CASE, store, Uuid::now_v7(), seam_clock()).await;
    let plain = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let planner = store
        .create_step(role_step(run, 2, StepRole::Planner, None, None))
        .await
        .expect(CASE)
        .id;
    let part_step = store
        .create_step(part(run, planner, 5, "api"))
        .await
        .expect(CASE)
        .id;
    let mut written = Vec::new();
    for (kind, step) in [
        ("implement", None),
        ("implement", Some(plain)),
        ("implement", Some(part_step)),
        ("notes", None),
        ("notes", Some(part_step)),
    ] {
        written.push(
            store
                .write_document(new_document(ids::HTUI_ANA_2, kind, step))
                .await
                .expect(CASE)
                .id,
        );
    }

    let resolved = store
        .resolve_inputs(
            ids::HTUI_ANA_2,
            run,
            &["implement".to_owned(), "notes".to_owned()],
        )
        .await
        .expect(CASE);
    assert_eq!(
        resolved
            .iter()
            .map(|row| (
                row.kind.as_str(),
                row.document.as_ref().map(|document| document.id)
            ))
            .collect::<Vec<_>>(),
        vec![("implement", Some(written[1])), ("notes", Some(written[3]))],
        "{CASE}: the part's newer documents are skipped; the plain step's and the hand-written \
         one are read"
    );
}
