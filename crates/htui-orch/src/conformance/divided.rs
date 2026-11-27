//! MOD-139 M2 T3, T4, R1 divided runs.

use super::*;

// -- MOD-139 M2 T3: divided nodes (plan D1-D5, D7, D8, D10, D13, D15-D17) ----------------------

/// MOD-139 M2 T3's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn divided_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_divided_node_admits_its_default_parts_as_revision_zero" => Box::pin(
            a_divided_node_admits_its_default_parts_as_revision_zero(harness),
        ),
        "each_part_runs_in_its_own_tree_with_its_own_prompt_and_agent" => {
            Box::pin(each_part_runs_in_its_own_tree_with_its_own_prompt_and_agent(harness))
        }
        "part_documents_stay_out_of_input_resolution" => {
            Box::pin(part_documents_stay_out_of_input_resolution(harness))
        }
        "integrate_is_offered_only_once_every_part_is_done" => {
            Box::pin(integrate_is_offered_only_once_every_part_is_done(harness))
        }
        "two_parts_are_live_at_once_under_the_cap" => {
            Box::pin(two_parts_are_live_at_once_under_the_cap(harness))
        }
        "max_parallel_sessions_one_runs_the_parts_one_at_a_time" => Box::pin(
            max_parallel_sessions_one_runs_the_parts_one_at_a_time(harness),
        ),
        "shared_serialized_parts_reset_to_the_base_refs" => {
            Box::pin(shared_serialized_parts_reset_to_the_base_refs(harness))
        }
        "a_single_local_part_prepares_with_no_slot" => {
            Box::pin(a_single_local_part_prepares_with_no_slot(harness))
        }
        "a_part_with_a_live_sibling_gets_command_run" => {
            Box::pin(a_part_with_a_live_sibling_gets_command_run(harness))
        }
        "a_fan_out_only_branch_beside_a_live_sibling_gets_command_run" => {
            Box::pin(a_fan_out_only_branch_beside_a_live_sibling_gets_command_run(harness))
        }
        "the_operator_verbs_refuse_a_part_row" => {
            Box::pin(the_operator_verbs_refuse_a_part_row(harness))
        }
        "stage_rows_are_ignored_by_the_walk" => {
            Box::pin(stage_rows_are_ignored_by_the_walk(harness))
        }
        "start_run_refuses_a_planner_agent_and_what_admission_would" => Box::pin(
            start_run_refuses_a_planner_agent_and_what_admission_would(harness),
        ),
        _ => return None,
    })
}

/// FEAT-3 ungated with every phase's `input_kinds` cleared, and `implement` divided (`split =
/// divide`, `fan_out` 1, `mutate` applied) into `parts`, each `(key, agent)` with the title `The
/// <key>`, the brief `Build the <key> part.`, the owned path `src/<key>/**` and the acceptance
/// `the <key> tests pass`.
///
/// # Panics
/// When the store refuses the edited graph.
pub(super) async fn divided_feat_3<O: Orchestrate>(
    orch: &O,
    parts: &[(&str, Option<AgentId>)],
    mutate: impl Fn(&mut StepGraphPhase),
) {
    feat_3_gated(orch, Gate::Never, |phase| phase.input_kinds.clear()).await;
    edit_graph(orch, ids::HTUI_FEAT_3, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("FEAT-3's graph has `implement`");
        node.phase.split = htui_core::model::Split::Divide;
        node.phase.fan_out = 1;
        mutate(&mut node.phase);
        let phase = node.phase.id;
        node.parts = parts
            .iter()
            .enumerate()
            .map(|(position, (key, agent))| htui_core::model::PhasePart {
                phase_id: phase,
                position: i32::try_from(position).expect("a handful of parts"),
                key: (*key).to_owned(),
                title: format!("The {key}"),
                brief: format!("Build the {key} part."),
                owned_paths: vec![format!("src/{key}/**")],
                acceptance: Some(format!("the {key} tests pass")),
                agent_id: *agent,
                model: None,
                persona_id: None,
            })
            .collect();
    })
    .await;
}

/// The divided FEAT-3 run enqueued through [`Orchestrate::enqueue`], then claimed: its id and the
/// claim's answer.
///
/// # Panics
/// When resolve refuses the graph.
pub(super) async fn start_divided<O: Orchestrate>(
    orch: &O,
) -> (RunId, Result<CommandOutcome, EngineError>) {
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    (run, orch.claim(run).await)
}

/// The rows under `planner`, in `(position, attempt)` order.
pub(super) fn parts_of(steps: &[RunStep], planner: StepId) -> Vec<RunStep> {
    let mut parts: Vec<RunStep> = steps
        .iter()
        .filter(|step| step.parent_step_id == Some(planner))
        .cloned()
        .collect();
    parts.sort_by_key(|step| (step.position, step.attempt));
    parts
}

/// The latest planner row.
///
/// # Panics
/// When the run holds none.
pub(super) fn planner_of(steps: &[RunStep]) -> RunStep {
    steps
        .iter()
        .filter(|step| step.role == StepRole::Planner)
        .max_by_key(|step| step.attempt)
        .cloned()
        .expect("the walk created the planner row")
}

/// The latest part row named `phase_name`.
///
/// # Panics
/// When the run holds none.
pub(super) fn part_named<'s>(steps: &'s [RunStep], phase_name: &str) -> &'s RunStep {
    steps
        .iter()
        .filter(|step| step.role == StepRole::Part && step.phase_name == phase_name)
        .max_by_key(|step| step.attempt)
        .unwrap_or_else(|| panic!("the run holds the part `{phase_name}`"))
}

/// The run's plan revisions.
pub(super) async fn plans_of<O: Orchestrate>(
    orch: &O,
    run: RunId,
) -> Vec<htui_core::model::RunPlan> {
    orch.store()
        .run_plans(run)
        .await
        .expect("MemStore never fails a read")
}

/// The admitted plan's `base_refs` entry for `repo`.
///
/// # Panics
/// When the run has no admitted plan or the plan names no such repo.
pub(super) async fn base_ref_of<O: Orchestrate>(orch: &O, run: RunId, repo: RepoId) -> String {
    plans_of(orch, run)
        .await
        .into_iter()
        .find(|plan| plan.status == htui_core::model::PlanStatus::Admitted)
        .and_then(|plan| plan.base_refs)
        .and_then(|refs| refs.get(repo.to_string()).cloned())
        .and_then(|value| value.as_str().map(str::to_owned))
        .expect("the admitted plan names the repo's base")
}

/// The trees a step recorded.
pub(super) async fn trees_of<O: Orchestrate>(
    orch: &O,
    step: StepId,
) -> Vec<htui_core::model::RunStepTree> {
    orch.store()
        .step_trees(step)
        .await
        .expect("MemStore never fails a read")
}

/// MOD-139 M2 D2, D9: when the planner node is ready, the engine admits the node's default parts
/// as plan revision 0 in one store write — the plan `admitted` with `base_refs`, the part rows
/// `pending` past the frozen node list, the planner `done` — and both parts then run. The
/// integrate node runs once both parts are done (MOD-139 M3) and the run walks to its end.
pub(super) async fn a_divided_node_admits_its_default_parts_as_revision_zero<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let repo = primary_repo(&orch).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    assert_eq!(
        (
            planner.position,
            planner.role,
            planner.node_key.as_deref(),
            planner.status
        ),
        (
            2,
            StepRole::Planner,
            Some("implement:plan"),
            StepStatus::Done
        )
    );
    assert!(planner.finished_at.is_some(), "{planner:?}");

    let plans = plans_of(&orch, run).await;
    assert_eq!(plans.len(), 1, "{plans:?}");
    let plan = &plans[0];
    assert_eq!(
        (
            plan.revision,
            plan.status,
            plan.base_position,
            plan.planner_step_id
        ),
        (0, htui_core::model::PlanStatus::Admitted, 5, planner.id)
    );
    let mut base = serde_json::Map::new();
    base.insert(
        repo.to_string(),
        serde_json::Value::String(format!("fake:group-base:{repo}")),
    );
    assert_eq!(plan.base_refs, Some(serde_json::Value::Object(base)));
    let snapshot = snapshot_of(&orch, run).await;
    let defaults = snapshot.phases[2]
        .divide
        .as_ref()
        .expect("the planner node carries its divide block")
        .default_parts
        .clone();
    let body = crate::divide::plan_body(&defaults);
    assert_eq!(plan.body, body);
    assert_eq!(plan.digest, crate::divide::plan_digest(&body));

    let shape: Vec<_> = parts_of(&steps, planner.id)
        .into_iter()
        .map(|part| {
            (
                part.position,
                part.phase_name.clone(),
                part.node_key.clone(),
                part.role,
                part.attempt,
                part.fanout_index,
                part.status,
            )
        })
        .collect();
    let part = |position: i32, name: &str| {
        (
            position,
            name.to_owned(),
            Some(name.to_owned()),
            StepRole::Part,
            1,
            0,
            StepStatus::Done,
        )
    };
    assert_eq!(shape, [part(5, "implement/api"), part(6, "implement/ui")]);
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
    assert_eq!(
        crate::walk::ready(&snapshot, &steps),
        [crate::status::Cursor::Finished]
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D4, D5, D10: each part runs in its own tree branched from the plan's `base_refs`,
/// under its own agent, with its own prompt (the internal `part` section) and its own session;
/// a part is never reconciled into the primary tree.
pub(super) async fn each_part_runs_in_its_own_tree_with_its_own_prompt_and_agent<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    orch.with_candidates(
        "implement",
        vec![
            (ids::AGENT_CLAUDE, "sonnet"),
            (ids::AGENT_AGY, "gemini-3.7-flash-high"),
        ],
    );
    divided_feat_3(
        &orch,
        &[("api", None), ("ui", Some(ids::AGENT_AGY))],
        |_| {},
    )
    .await;
    let repo = primary_repo(&orch).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let api = part_named(&steps, "implement/api").clone();
    let ui = part_named(&steps, "implement/ui").clone();
    let base = base_ref_of(&orch, run, repo).await;
    let (api_trees, ui_trees) = (trees_of(&orch, api.id).await, trees_of(&orch, ui.id).await);
    for trees in [&api_trees, &ui_trees] {
        assert_eq!(trees.len(), 1, "{trees:?}");
        assert_eq!(trees[0].base_ref, base, "a part branches from base_refs");
    }
    assert_ne!(api_trees[0].path, ui_trees[0].path, "one tree per part");

    let log = call_log_of(&orch, run).await;
    for entry in [
        "prepare 5/1/0",
        "capture 5/1/0",
        "prepare 6/1/0",
        "capture 6/1/0",
    ] {
        assert!(log.iter().any(|call| call == entry), "{entry}: {log:?}");
    }
    assert!(
        !log.iter()
            .any(|call| call.starts_with("reconcile 5/") || call.starts_with("reconcile 6/")),
        "a part never lands: {log:?}"
    );
    assert!(
        log.iter().any(|call| call == "reconcile 3/1/0"),
        "integrate lands: {log:?}"
    );

    assert_eq!(api.agent_id, Some(ids::AGENT_CLAUDE));
    assert_eq!(
        (ui.agent_id, ui.model.as_deref()),
        (Some(ids::AGENT_AGY), Some("gemini-3.7-flash-high"))
    );
    for part in [&api, &ui] {
        let sections = prompt_sections(&orch, part.id).await;
        assert_eq!(
            sections.get(1).map(String::as_str),
            Some("part"),
            "{sections:?}"
        );
    }
    let text = prompt_text(&orch, api.id).await;
    assert!(text.contains("key=\"api\""), "{text}");
    assert!(text.contains("Build the api part."), "{text}");
    assert!(!text.contains("Build the ui part."), "{text}");
    assert_ne!(api.prompt_digest, ui.prompt_digest);
    spec_of(&orch, &session("implement/api", 0));
    spec_of(&orch, &session("implement/ui", 0));
    finished(&orch, run).await;
}

/// MOD-139 M2 D12: both parts write the divided node's `output_kind`, and neither document is a
/// generic input: the kind resolves to integrate's document (MOD-139 M3), never a part's.
pub(super) async fn part_documents_stay_out_of_input_resolution<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let integrate = integrate_of(&steps);
    let mut parts: Vec<StepId> = parts_of(&steps, planner_of(&steps).id)
        .iter()
        .map(|part| part.id)
        .collect();
    parts.push(integrate.id);
    parts.sort();
    let mut producers: Vec<StepId> = orch
        .store()
        .documents(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|head| head.kind == "implement")
        .filter_map(|head| head.produced_by_step_id)
        .collect();
    producers.sort();
    assert_eq!(
        producers, parts,
        "each part and integrate wrote an `implement` document"
    );
    let resolved = orch
        .store()
        .resolve_inputs(ids::HTUI_FEAT_3, run, &["implement".to_owned()])
        .await
        .expect("MemStore never fails a read");
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].kind, "implement");
    assert_eq!(
        resolved[0]
            .document
            .as_ref()
            .and_then(|document| document.produced_by_step_id),
        Some(integrate.id),
        "integrate's document is the input, a part's never"
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D3: while a part is live it rests its node and nothing downstream is created; once
/// every part is done the integrate node runs (MOD-139 M3), after every part finished.
pub(super) async fn integrate_is_offered_only_once_every_part_is_done<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let hold = orch.hold_sessions(&[("implement/ui", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");

    let check = async {
        until_steps(&orch, run, |steps| {
            steps
                .iter()
                .any(|step| step.phase_name == "implement/api" && step.status == StepStatus::Done)
        })
        .await;
        within(hold.live(1), "`ui` held").await;
        let steps = steps_of(&orch, run).await;
        let snapshot = snapshot_of(&orch, run).await;
        let ui = part_named(&steps, "implement/ui");
        assert_eq!(
            crate::walk::ready(&snapshot, &steps),
            [crate::status::Cursor::Rest {
                step: ui.id,
                status: StepStatus::Running
            }],
            "a live part rests its node"
        );
        assert!(steps.iter().all(|step| step.position != 3), "{steps:?}");
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), check);
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        crate::walk::ready(&snapshot_of(&orch, run).await, &steps),
        [crate::status::Cursor::Finished]
    );
    let integrate = integrate_of(&steps);
    let started = integrate.started_at.expect("integrate ran");
    for part in parts_of(&steps, planner_of(&steps).id) {
        assert!(
            part.finished_at.is_some_and(|finished| started >= finished),
            "integrate starts after every part finished: {part:?}"
        );
    }
    finished(&orch, run).await;
}

/// MOD-139 M2 D4: a round runs its parts at once up to the session cap.
pub(super) async fn two_parts_are_live_at_once_under_the_cap<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let hold = orch.hold_sessions(&[("implement/api", 1), ("implement/ui", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let release = async {
        within(hold.live(2), "both parts live").await;
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), release);
    result.expect("the divided run walks to its end");
    assert_eq!(orch.live_sessions_high_water(), 2);
    let steps = steps_of(&orch, run).await;
    for name in ["implement/api", "implement/ui"] {
        assert_eq!(part_named(&steps, name).status, StepStatus::Done, "{name}");
    }
    finished(&orch, run).await;
}

/// MOD-139 M2 D4: `max_parallel_sessions` 1 runs the parts one at a time.
pub(super) async fn max_parallel_sessions_one_runs_the_parts_one_at_a_time<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(1));
    let hold = orch.hold_sessions(&[("implement/api", 1), ("implement/ui", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let release = async {
        within(hold.live(1), "one part live").await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(hold.reached(), 1, "the cap holds the second part back");
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), release);
    result.expect("the divided run walks to its end");
    assert_eq!(orch.live_sessions_high_water(), 1);
    let steps = steps_of(&orch, run).await;
    for name in ["implement/api", "implement/ui"] {
        assert_eq!(part_named(&steps, name).status, StepStatus::Done, "{name}");
    }
    finished(&orch, run).await;
}

/// MOD-139 M2 D4, D7: under `shared_serialized` the parts run one at a time, each prepared from
/// the plan's `base_refs`, and the primary checkout is reset to them after the last part.
pub(super) async fn shared_serialized_parts_reset_to_the_base_refs<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.isolation = Some(Isolation::SharedSerialized);
    })
    .await;
    let repo = primary_repo(&orch).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let base = base_ref_of(&orch, run, repo).await;
    for name in ["implement/api", "implement/ui"] {
        let trees = trees_of(&orch, part_named(&steps, name).id).await;
        assert_eq!(trees[0].base_ref, base, "{name}");
    }
    let parts: Vec<String> = call_log_of(&orch, run)
        .await
        .into_iter()
        .filter(|call| call.contains(" 5/") || call.contains(" 6/"))
        .collect();
    assert_eq!(
        parts,
        [
            "prepare 5/1/0",
            "capture 5/1/0",
            "prepare 6/1/0",
            "capture 6/1/0",
            "reset 6/1/0",
        ]
    );
    assert_eq!(orch.isolator().in_place_overlaps(), 0);
    assert_eq!(orch.live_sessions_high_water(), 1);
    let integrate = integrate_of(&steps);
    let trees = trees_of(&orch, integrate.id).await;
    assert_eq!(trees.len(), 1, "{trees:?}");
    assert_eq!(
        trees[0].base_ref, base,
        "integrate prepares from base_refs (D9)"
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D4, D7: one part under `local` runs in place with no fan-out slot (the real
/// isolator refuses one there), so its tree is a fresh base, not the plan's.
pub(super) async fn a_single_local_part_prepares_with_no_slot<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None)], |phase| {
        phase.isolation = Some(Isolation::Local);
    })
    .await;
    let repo = primary_repo(&orch).await;

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let api = part_named(&steps, "implement/api");
    assert_eq!(api.status, StepStatus::Done);
    let trees = trees_of(&orch, api.id).await;
    let base = base_ref_of(&orch, run, repo).await;
    assert!(
        trees[0].base_ref.starts_with("fake:base:"),
        "{}",
        trees[0].base_ref
    );
    assert_ne!(trees[0].base_ref, base, "no slot, so no plan base");
    let integrate = integrate_of(&steps);
    let trees = trees_of(&orch, integrate.id).await;
    assert!(
        trees[0].base_ref.starts_with("fake:base:"),
        "{}",
        trees[0].base_ref
    );
    assert_ne!(
        trees[0].base_ref, base,
        "integrate under `local` takes no slot either"
    );
    assert_eq!(
        orch.isolator().premerge_requests(),
        [(integrate.id, vec![api.id])]
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D13: a `fan_out_only` part beside a live sibling part gets `command_run`, the
/// denials and the section; a lone plain step of the same run does not. Both parts are held until
/// both are live, so each one's prompt is assembled beside a live sibling whatever the poll order.
pub(super) async fn a_part_with_a_live_sibling_gets_command_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh().hosted();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.command_queue = CommandQueue::FanOutOnly;
    })
    .await;
    let hold = orch.hold_sessions(&[("implement/api", 1), ("implement/ui", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let release = async {
        within(hold.live(2), "both parts live").await;
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), release);
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    for name in ["implement/api", "implement/ui"] {
        let spec = spec_of(&orch, &session(name, 0));
        assert!(spec.tools.command_run, "{name} gets `command_run`");
        assert!(has_denials(&spec), "{name} gets the denials");
        let sections = prompt_sections(&orch, part_named(&steps, name).id).await;
        assert!(
            sections.iter().any(|section| section == "command_queue"),
            "{name}: {sections:?}"
        );
    }
    let prd = spec_of(&orch, &session("prd", 0));
    assert!(!prd.tools.command_run, "a lone plain step");
    assert!(!has_denials(&prd));
    let integrate = spec_of(&orch, &session("implement", 0));
    assert!(
        !integrate.tools.command_run,
        "integrate runs alone, with no live sibling (D13)"
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D13 (blueprint G-9): the deliberate change — a `fan_out_only` step of a parallel
/// branch gets `command_run` while the other branch is live; the root `prd`, alone, does not.
pub(super) async fn a_fan_out_only_branch_beside_a_live_sibling_gets_command_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh().hosted();
    feat_3_graph(&orch, DIAMOND, |phase| {
        phase.command_queue = CommandQueue::FanOutOnly;
    })
    .await;
    let hold = orch.hold_sessions(&[("plan", 1), ("implement", 1)]);
    let release = async {
        within(hold.live(2), "both branches live").await;
        hold.release();
    };
    let ((_, rest), ()) = tokio::join!(start(&orch, ids::HTUI_FEAT_3), release);
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    for phase in ["plan", "implement"] {
        let spec = spec_of(&orch, &session(phase, 0));
        assert!(spec.tools.command_run, "{phase} beside a live branch");
        assert!(has_denials(&spec), "{phase} gets the denials");
    }
    let prd = spec_of(&orch, &session("prd", 0));
    assert!(!prd.tools.command_run, "the root runs alone");
    assert!(!has_denials(&prd));
}

/// MOD-139 M2 D1: the four row-taking operator verbs refuse a part row in `operator_row`'s
/// sentence, and nothing moves.
pub(super) async fn the_operator_verbs_refuse_a_part_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    // Integrate held, so every part row is settled and nothing past the parts moves.
    let hold = orch.hold_sessions(&[("implement", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let refuse = async {
        within(hold.live(1), "integrate held").await;
        refuse_on_a_part(&orch, run).await;
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), refuse);
    result.expect("the divided run walks to its end");
    finished(&orch, run).await;
}

/// [`the_operator_verbs_refuse_a_part_row`]'s four refusals, over the rows as they stand.
pub(super) async fn refuse_on_a_part<O: Orchestrate>(orch: &O, run: RunId) {
    let before = steps_of(orch, run).await;
    let api = part_named(&before, "implement/api").id;
    for command in [
        Command::AnswerGate {
            run,
            step: api,
            answer: GateAnswer::Approved,
        },
        Command::RetryStep { run, step: api },
        Command::PromoteStep {
            run,
            step: api,
            chat_open: false,
        },
        Command::AcceptArtifact {
            run,
            step: api,
            chat_live: false,
        },
    ] {
        let refused = orch
            .dispatch(command.clone())
            .await
            .expect_err("a part is driven by its divided node");
        assert!(
            matches!(
                refused,
                EngineError::RoleRow {
                    step,
                    role: StepRole::Part
                } if step == api
            ),
            "{command:?}: {refused:?}"
        );
        assert_eq!(
            refused.to_string(),
            format!("step {api} is a part; a part is driven by its divided node")
        );
    }
    assert_eq!(steps_of(orch, run).await, before, "no row moved");
}

/// MOD-139 M2 (C3): htui's stage rows (negative positions) are invisible to the walk: a run
/// holding three finishes over them, and they stay `pending`.
pub(super) async fn stage_rows_are_ignored_by_the_walk<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let mut stages = Vec::new();
    for (position, key) in [(-3, "pick"), (-2, "prepare"), (-1, "collect")] {
        let stage = orch
            .store()
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: "stage".to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(key.to_owned()),
            })
            .await
            .expect("a stage row is a row of the run");
        stages.push(stage.id);
    }
    let rest = answer_at(&orch, run, 0, GateAnswer::Approved).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    for stage in &stages {
        let row = steps
            .iter()
            .find(|step| step.id == *stage)
            .expect("the stage row is there");
        assert_eq!(row.status, StepStatus::Pending, "{row:?}");
    }
    assert_eq!(
        crate::walk::ready(&snapshot_of(&orch, run).await, &steps),
        [crate::status::Cursor::Finished]
    );
}

/// `edit_graph` over FEAT-3's `implement` node.
///
/// # Panics
/// When the graph has no `implement` node, or the store refuses the edit.
pub(super) async fn edit_implement<O: Orchestrate>(
    orch: &O,
    edit: impl FnOnce(&mut htui_core::model::NodeBody),
) {
    edit_graph(orch, ids::HTUI_FEAT_3, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("FEAT-3's graph has `implement`");
        edit(node);
    })
    .await;
}

/// MOD-139 M3 D10, D11: both [`Orchestrate::enqueue`] and `StartRun` answer `refusal` at
/// resolve: no run is created, the item stays `open` and its notes are still `notes`.
pub(super) async fn assert_resolve_refused<O: Orchestrate>(
    orch: &O,
    refusal: &crate::graph::ResolveError,
    notes: &[String],
) {
    let enqueued = orch.enqueue(ids::HTUI_FEAT_3).await;
    assert!(
        matches!(&enqueued, Err(EngineError::Resolve(found)) if found == refusal),
        "enqueue answers {refusal:?}: {enqueued:?}"
    );
    let started = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await;
    assert!(
        matches!(&started, Err(EngineError::Resolve(found)) if found == refusal),
        "`StartRun` answers {refusal:?}: {started:?}"
    );
    assert_eq!(feat_3_run(orch).await, None, "no run was created");
    assert_eq!(item_of(orch, ids::HTUI_FEAT_3).await.status, Status::Open);
    assert_eq!(notes_of(orch, ids::HTUI_FEAT_3).await, notes);
}

/// MOD-139 M3 D10, D11 (blueprint P-11, P-12, §T4.4): production resolve, through both
/// [`Orchestrate::enqueue`] and `StartRun`, refuses a configured planner agent first (D17), then
/// what admission would — no default parts, a `plan_scope` past the parts, `local` with two parts,
/// an over-cap plan, a part persona, a part agent outside the candidates and an absolute owned
/// path, each with its `RunFailure` sentence — before any run exists. The valid graph then runs to
/// `done`.
pub(super) async fn start_run_refuses_a_planner_agent_and_what_admission_would<H: CaseHarness>(
    harness: &H,
) {
    use crate::graph::{NotRunnable, ResolveError};
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    let not_runnable = |reason| ResolveError::NotYetRunnable {
        node: "implement".to_owned(),
        reason,
    };
    let divide_refused = |reason: RunFailure| {
        let refusal = ResolveError::DivideRefused {
            node: "implement".to_owned(),
            reason: reason.clone(),
        };
        assert_eq!(refusal.to_string(), reason.to_string());
        refusal
    };

    // 1, 2: a planner agent with no parts is refused for the agent; without it, for the parts.
    let mut parts = Vec::new();
    edit_implement(&orch, |node| {
        parts = std::mem::take(&mut node.parts);
        node.phase.planner_agent_id = Some(ids::AGENT_CLAUDE);
    })
    .await;
    assert_resolve_refused(&orch, &not_runnable(NotRunnable::PlannerAgent), &notes).await;
    edit_implement(&orch, |node| node.phase.planner_agent_id = None).await;
    assert_resolve_refused(&orch, &not_runnable(NotRunnable::NoParts), &notes).await;
    edit_implement(&orch, |node| node.parts.clone_from(&parts)).await;

    // 3: a planner that may plan past its own parts.
    edit_implement(&orch, |node| {
        node.phase.plan_scope = Some(htui_core::model::PlanScope::Successors);
    })
    .await;
    assert_resolve_refused(&orch, &not_runnable(NotRunnable::PlanScope), &notes).await;
    edit_implement(&orch, |node| node.phase.plan_scope = None).await;

    // 4: `local` runs one tree.
    edit_implement(&orch, |node| node.phase.isolation = Some(Isolation::Local)).await;
    let local = divide_refused(RunFailure::LocalCannotDivide {
        node: "implement".to_owned(),
        parts: 2,
    });
    assert_resolve_refused(&orch, &local, &notes).await;
    edit_implement(&orch, |node| node.phase.isolation = None).await;

    // 5: a plan over the node's `max_parts`.
    edit_implement(&orch, |node| node.phase.max_parts = Some(1)).await;
    let over = divide_refused(RunFailure::PlanOverCaps {
        node: "implement".to_owned(),
        cap: crate::status::PlanCap::MaxParts,
        planned: 2,
        max: 1,
    });
    assert_resolve_refused(&orch, &over, &notes).await;
    edit_implement(&orch, |node| node.phase.max_parts = None).await;

    // 6: per-part personas are MOD-140's.
    edit_implement(&orch, |node| {
        node.parts[1].persona_id = Some(ids::PERSONA_ARCHITECT);
    })
    .await;
    let persona = divide_refused(RunFailure::PartPersonaUnsupported {
        node: "implement".to_owned(),
        part: "ui".to_owned(),
    });
    assert_resolve_refused(&orch, &persona, &notes).await;
    edit_implement(&orch, |node| node.parts[1].persona_id = None).await;

    // 7: a part's agent must be one of the node's candidates; no silent fallback.
    edit_implement(&orch, |node| node.parts[1].agent_id = Some(ids::AGENT_AGY)).await;
    let agent = divide_refused(RunFailure::PartAgentNotCandidate {
        node: "implement".to_owned(),
        part: "ui".to_owned(),
        agent: ids::AGENT_AGY,
    });
    assert_resolve_refused(&orch, &agent, &notes).await;
    edit_implement(&orch, |node| node.parts[1].agent_id = None).await;

    // 8: an owned path must be a repo-relative glob.
    edit_implement(&orch, |node| {
        node.parts[1].owned_paths = vec!["/abs/**".to_owned()];
    })
    .await;
    let path = divide_refused(RunFailure::PartPathRefused {
        node: "implement".to_owned(),
        part: "ui".to_owned(),
        path: "/abs/**".to_owned(),
        reason: "is an absolute path".to_owned(),
    });
    assert_resolve_refused(&orch, &path, &notes).await;
    edit_implement(&orch, |node| {
        node.parts[1].owned_paths = vec!["src/ui/**".to_owned()]
    })
    .await;

    // 9: the valid graph runs.
    let outcome = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the valid divided graph starts");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`StartRun` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Done, "{rest:?}");
}

// -- MOD-139 M2 T4: part retries, the exhausted divided step, loops and recovery (D6, D11, D14) --

/// MOD-139 M2 T4's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn divided_recovery_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_failed_part_retries_alone_from_the_base_refs" => {
            Box::pin(a_failed_part_retries_alone_from_the_base_refs(harness))
        }
        "an_exhausted_part_fails_the_run_with_part_exhausted" => {
            Box::pin(an_exhausted_part_fails_the_run_with_part_exhausted(harness))
        }
        "an_exhausted_part_takes_the_fails_edge_and_re_plans" => {
            Box::pin(an_exhausted_part_takes_the_fails_edge_and_re_plans(harness))
        }
        "a_crash_before_admission_re_admits_on_the_same_planner_row" => Box::pin(
            a_crash_before_admission_re_admits_on_the_same_planner_row(harness),
        ),
        "a_crash_after_admission_re_plans_nothing_and_lands_no_part" => Box::pin(
            a_crash_after_admission_re_plans_nothing_and_lands_no_part(harness),
        ),
        "a_crashed_part_with_its_output_is_done_on_recovery" => {
            Box::pin(a_crashed_part_with_its_output_is_done_on_recovery(harness))
        }
        "a_crashed_part_without_output_retries_alone" => {
            Box::pin(a_crashed_part_without_output_retries_alone(harness))
        }
        "a_crashed_part_in_a_dirty_local_tree_parks" => {
            Box::pin(a_crashed_part_in_a_dirty_local_tree_parks(harness))
        }
        "a_local_divided_node_lands_no_part_on_recovery" => {
            Box::pin(a_local_divided_node_lands_no_part_on_recovery(harness))
        }
        "a_cancel_during_a_part_leaves_the_queued_part_pending" => Box::pin(
            a_cancel_during_a_part_leaves_the_queued_part_pending(harness),
        ),
        "a_lost_lease_during_a_part_leaves_the_queued_part_pending" => Box::pin(
            a_lost_lease_during_a_part_leaves_the_queued_part_pending(harness),
        ),
        "a_part_refusal_cancels_the_queued_parts" => {
            Box::pin(a_part_refusal_cancels_the_queued_parts(harness))
        }
        "a_failed_planner_on_recovery_ends_on_the_retry_budget" => Box::pin(
            a_failed_planner_on_recovery_ends_on_the_retry_budget(harness),
        ),
        "a_cut_short_part_retirement_replays_the_loop" => {
            Box::pin(a_cut_short_part_retirement_replays_the_loop(harness))
        }
        "a_planner_left_done_replays_the_loop" => {
            Box::pin(a_planner_left_done_replays_the_loop(harness))
        }
        _ => return None,
    })
}

/// A process killed while the divided FEAT-3 run's parts are live (`crash_on_all`'s shape): the
/// run is enqueued through [`Orchestrate::enqueue`] and claimed, the claim is polled until every signal in
/// `stalled` fired, then dropped, and the run it left `running` is handed back.
///
/// # Panics
/// When resolve refuses the graph, the walk finishes instead of stalling, or the run is not
/// left `running`.
pub(super) async fn crash_divided<O: Orchestrate>(orch: &O, stalled: &[Arc<Notify>]) -> RunId {
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let every = async {
        for signal in stalled {
            signal.notified().await;
        }
    };
    match within(
        futures::future::select(Box::pin(orch.claim(run)), Box::pin(every)),
        "every stall",
    )
    .await
    {
        Either::Left(_) => panic!("the walk finished instead of stalling"),
        Either::Right(((), walk)) => drop(walk),
    }
    assert_eq!(
        run_of(orch, run).await.status,
        RunStatus::Running,
        "the crash left the run `running`"
    );
    run
}

/// The rows of `steps` with `role`, in attempt order.
pub(super) fn rows_of_role(steps: &[RunStep], role: StepRole) -> Vec<RunStep> {
    let mut rows: Vec<RunStep> = steps
        .iter()
        .filter(|step| step.role == role)
        .cloned()
        .collect();
    rows.sort_by_key(|step| step.attempt);
    rows
}

/// `(phase_name, attempt, status, position)` of each part under `planner`, in `(position,
/// attempt)` order.
pub(super) fn part_shape(
    steps: &[RunStep],
    planner: StepId,
) -> Vec<(String, i32, StepStatus, i32)> {
    parts_of(steps, planner)
        .into_iter()
        .map(|part| (part.phase_name, part.attempt, part.status, part.position))
        .collect()
}

/// A part shape row, for the `assert_eq!`s over [`part_shape`].
pub(super) fn shaped(
    name: &str,
    attempt: i32,
    status: StepStatus,
    position: i32,
) -> (String, i32, StepStatus, i32) {
    (name.to_owned(), attempt, status, position)
}

/// MOD-139 M2 D6: a part that fails on its own terms is retried alone at its own position, from
/// the same `base_refs` slot, while its attempts last; its sibling runs once.
pub(super) async fn a_failed_part_retries_alone_from_the_base_refs<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    let repo = primary_repo(&orch).await;
    orch.script("implement/ui", 1, ScriptedStep::done_without_output());

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Failed, 6),
            shaped("implement/ui", 2, StepStatus::Done, 6),
        ]
    );
    let parts = parts_of(&steps, planner.id);
    let (first, retry) = (&parts[1], &parts[2]);
    let same = |part: &RunStep| {
        (
            part.node_key.clone(),
            part.phase_name.clone(),
            part.agent_id,
            part.model.clone(),
            part.role,
            part.parent_step_id,
            part.fanout_index,
        )
    };
    assert_eq!(
        same(retry),
        same(first),
        "the retry copies its failed attempt"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("part `ui` of `implement` attempt 1: missing_output")),
        "{notes:?}"
    );

    let base = base_ref_of(&orch, run, repo).await;
    let trees = trees_of(&orch, retry.id).await;
    assert_eq!(trees.len(), 1, "{trees:?}");
    assert_eq!(trees[0].base_ref, base, "the retry branches from base_refs");
    let key = |phase, attempt| SessionKey {
        phase,
        attempt,
        fanout_index: 0,
        call: 0,
    };
    assert!(orch.spec_for(&key("implement/ui", 2)).is_some());
    assert!(
        orch.spec_for(&key("implement/api", 2)).is_none(),
        "the done sibling is not re-run"
    );
    let integrate = integrate_of(&steps);
    assert_eq!(
        orch.isolator().premerge_requests(),
        [(integrate.id, vec![parts[0].id, retry.id])],
        "integrate merges each part's latest attempt"
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D6: a part out of attempts fails the divided step, never a part alone: with no
/// `fails` edge the run fails `part_exhausted` at the planner node.
pub(super) async fn an_exhausted_part_fails_the_run_with_part_exhausted<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 0;
    })
    .await;
    orch.script("implement/ui", 1, ScriptedStep::done_without_output());

    let (run, result) = start_divided(&orch).await;
    let outcome = result.expect("an exhausted part is a rest, not an error");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    let failure = RunFailure::PartExhausted {
        node: "implement".to_owned(),
        part: "ui".to_owned(),
        attempts: 1,
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.as_ref()),
        (RunStatus::Failed, Some(2), Some(&failure))
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Failed, Some(failure.to_string()))
    );
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    assert_eq!(planner.status, StepStatus::Done);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Failed, 6),
        ]
    );
    assert!(steps.iter().all(|step| step.position != 3), "{steps:?}");
    let plans = plans_of(&orch, run).await;
    assert_eq!(
        plans.iter().map(|plan| plan.status).collect::<Vec<_>>(),
        [htui_core::model::PlanStatus::Admitted]
    );
}

/// MOD-139 M2 D6, D11: an exhausted part with a `fails` edge on the divided node loops: the
/// region (`plan` and the planner node) is retired, the planner's parts with it and its plan
/// abandoned, and the planner's next attempt admits revision 1 past every earlier position.
pub(super) async fn an_exhausted_part_takes_the_fails_edge_and_re_plans<H: CaseHarness>(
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
    orch.script("implement/ui", 1, ScriptedStep::done_without_output());

    let (run, result) = start_divided(&orch).await;
    result.expect("the divided run walks to its end");
    let steps = steps_of(&orch, run).await;
    let plan: Vec<(i32, StepStatus)> = {
        let mut rows: Vec<&RunStep> = steps.iter().filter(|step| step.position == 1).collect();
        rows.sort_by_key(|step| step.attempt);
        rows.iter()
            .map(|step| (step.attempt, step.status))
            .collect()
    };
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
            shaped("implement/ui", 1, StepStatus::Cancelled, 6),
        ],
        "D11: the retired planner's parts are retired with it"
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
            .map(|plan| (
                plan.revision,
                plan.status,
                plan.planner_step_id,
                plan.base_position
            ))
            .collect::<Vec<_>>(),
        [
            (0, PlanStatus::Abandoned, first.id, 5),
            (1, PlanStatus::Admitted, second.id, 7),
        ]
    );
    for phase in ["implement/ui", "implement/ui@1"] {
        assert!(
            orch.spec_for(&session(phase, 0)).is_some(),
            "{phase} ran its own session"
        );
    }
    let integrate = integrate_of(&steps);
    assert_eq!(integrate_rows(&steps), [(1, StepStatus::Done)]);
    let revision_one: Vec<StepId> = parts_of(&steps, second.id)
        .iter()
        .map(|part| part.id)
        .collect();
    assert_eq!(
        orch.isolator().premerge_requests(),
        [(integrate.id, revision_one)],
        "integrate merges revision 1's parts"
    );
    finished(&orch, run).await;
}

/// MOD-139 M2 D14: a crash before admission (the planner `running`, no plan, no part) is
/// admitted on recovery on the same planner row: no new row, no attempt spent.
pub(super) async fn a_crash_before_admission_re_admits_on_the_same_planner_row<H: CaseHarness>(
    harness: &H,
) {
    use htui_core::model::PlanStatus;
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    orch.store().set_fault(MemFault::AdmitPlan, true);
    let (run, result) = start_divided(&orch).await;
    assert!(
        matches!(result, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "{result:?}"
    );
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    assert_eq!((planner.status, planner.attempt), (StepStatus::Running, 1));
    assert!(parts_of(&steps, planner.id).is_empty(), "{steps:?}");
    assert!(plans_of(&orch, run).await.is_empty());
    orch.store().set_fault(MemFault::AdmitPlan, false);

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let steps = steps_of(&other, run).await;
    let planners = rows_of_role(&steps, StepRole::Planner);
    assert_eq!(
        planners
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(planner.id, StepStatus::Done)],
        "the same planner row, admitted"
    );
    let plans = plans_of(&other, run).await;
    assert_eq!(
        plans
            .iter()
            .map(|plan| (plan.revision, plan.status, plan.planner_step_id))
            .collect::<Vec<_>>(),
        [(0, PlanStatus::Admitted, planner.id)]
    );
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Pending, 5),
            shaped("implement/ui", 1, StepStatus::Pending, 6),
        ]
    );

    let resumed = other.resume(run).await;
    assert!(
        matches!(
            resumed,
            Ok(Resume::Walked(Rest {
                run: RunStatus::Done,
                ..
            }))
        ),
        "{resumed:?}"
    );
    let steps = steps_of(&other, run).await;
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Done, 6),
        ],
        "each part ran one session"
    );
    for phase in ["implement/api", "implement/ui"] {
        assert!(other.spec_for(&session(phase, 0)).is_some(), "{phase}");
    }
    assert_eq!(integrate_rows(&steps), [(1, StepStatus::Done)]);
    finished(&other, run).await;
}

/// MOD-139 M2 D14: a crash after admission re-plans nothing; the `done` planner is a frontier
/// with no tree (it reconciles none), and no part is ever landed. MOD-139 M3 (P-18): the crash
/// is integrate's, after its session wrote its output; recovery finishes, post-checks and lands
/// it, once, with no twin session.
pub(super) async fn a_crash_after_admission_re_plans_nothing_and_lands_no_part<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    // Repo-less (M3 P-18): with a repo, integrate's capture is still unrecorded when its session
    // stalls, so the sweep would reset and retry it; an empty scope reads it finished.
    let stalled = orch.stall_after_done("implement", 1, None, true);
    let run = crash_divided(&orch, &[stalled]).await;
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    let integrate = integrate_of(&steps);

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    assert_eq!(
        other.isolator().reconciles(),
        [(integrate.id, Vec::new())],
        "integrate lands once, through (Integrate, Finished); no part and no planner frontier \
         lands"
    );
    other
        .resume(run)
        .await
        .expect("the resumed walk runs the review");
    finished(&other, run).await;
    let steps = steps_of(&other, run).await;
    assert_eq!(
        rows_of_role(&steps, StepRole::Planner).len(),
        1,
        "{steps:?}"
    );
    assert_eq!(plans_of(&other, run).await.len(), 1);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Done, 6),
        ]
    );
    assert_eq!(integrate_rows(&steps), [(1, StepStatus::Done)]);
    assert!(
        other.spec_for(&session("implement", 0)).is_none(),
        "no twin integrate session"
    );
}

/// MOD-139 M2 D14: a part the crash caught after its session wrote its output is `done` on
/// recovery, with its settle columns written, and never reconciled; its sibling runs on resume.
pub(super) async fn a_crashed_part_with_its_output_is_done_on_recovery<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |_| {}).await;
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(1));
    let stalled = orch.stall_after_done("implement/api", 1, None, true);
    let run = crash_divided(&orch, &[stalled]).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        (
            part_named(&steps, "implement/api").status,
            part_named(&steps, "implement/ui").status
        ),
        (StepStatus::Running, StepStatus::Pending)
    );

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let steps = steps_of(&other, run).await;
    let api = part_named(&steps, "implement/api").clone();
    assert_eq!(api.status, StepStatus::Done);
    assert!(api.finished_at.is_some(), "{api:?}");
    assert!(
        !other
            .isolator()
            .reconciles()
            .iter()
            .any(|(winner, siblings)| *winner == api.id || siblings.contains(&api.id)),
        "a part never lands"
    );

    other
        .resume(run)
        .await
        .expect("the resumed walk runs to its end");
    let steps = steps_of(&other, run).await;
    let planner = planner_of(&steps);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Done, 6),
        ]
    );
    assert_eq!(integrate_rows(&steps), [(1, StepStatus::Done)]);
    finished(&other, run).await;
}

/// MOD-139 M2 D14, D6: a part the crash caught before its output is reset and failed
/// `interrupted`; the next round retries it alone, as any failed part with an attempt left.
pub(super) async fn a_crashed_part_without_output_retries_alone<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(1));
    let stalled = orch.stall_after_done("implement/api", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let steps = steps_of(&other, run).await;
    let api = part_named(&steps, "implement/api");
    assert_eq!(
        (api.attempt, api.status, api.gate_note.as_deref()),
        (1, StepStatus::Failed, Some("interrupted"))
    );
    assert_eq!(
        part_named(&steps, "implement/ui").status,
        StepStatus::Pending
    );
    assert_eq!(other.isolator().resets(), 1, "the part's tree was reset");

    other
        .resume(run)
        .await
        .expect("the resumed walk runs to its end");
    let steps = steps_of(&other, run).await;
    let planner = planner_of(&steps);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Failed, 5),
            shaped("implement/api", 2, StepStatus::Done, 5),
            shaped("implement/ui", 1, StepStatus::Done, 6),
        ]
    );
    let parts = parts_of(&steps, planner.id);
    let integrate = integrate_of(&steps);
    assert_eq!(
        other.isolator().premerge_requests(),
        [(integrate.id, vec![parts[1].id, parts[2].id])],
        "integrate merges `api`'s attempt 2"
    );
    finished(&other, run).await;
}

/// MOD-139 M2 D14 (plan D93): a part whose `local` tree was dirty at its start is never reset:
/// it fails `interrupted, tree not reset` and the run parks for a human.
pub(super) async fn a_crashed_part_in_a_dirty_local_tree_parks<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None)], |phase| {
        phase.isolation = Some(Isolation::Local);
    })
    .await;
    primary_repo(&orch).await;
    let stalled = orch.stall_after_done("implement/api", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;
    let api = part_named(&steps_of(&orch, run).await, "implement/api").clone();
    let mut trees = trees_of(&orch, api.id).await;
    assert!(!trees.is_empty(), "stage 2 recorded the tree");
    for tree in &mut trees {
        tree.dirty = true;
    }
    orch.store()
        .upsert_step_tree(StepFence::Lease(orch.owner()), api.id, &trees)
        .await
        .expect("MemStore rewrites the rows");

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    // T4 repair 2: the park stands on the divided node (the planner's position, as
    // `status::position_of` reads a part) and names the part, not the planner node.
    let planner = planner_of(&steps_of(&other, run).await);
    let parked = Rest {
        run: RunStatus::AwaitingApproval,
        position: Some(planner.position),
        failure: Some(RunFailure::Interrupted {
            phase: "implement/api".to_owned(),
            reset: false,
        }),
    };
    assert_eq!(adopted[0].next, Next::Parked(parked), "{adopted:?}");
    let api = part_named(&steps_of(&other, run).await, "implement/api").clone();
    assert_eq!(
        (api.status, api.gate_note.as_deref()),
        (StepStatus::Failed, Some("interrupted, tree not reset"))
    );
    assert_eq!(other.isolator().resets(), 0, "no `git` write on this path");
    let notes = notes_of(&other, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|note| note.starts_with(&format!(
            "interrupted, tree not reset: step {} (`implement/api` attempt 1); trees: ",
            api.id
        ))),
        "{notes:?}"
    );

    // T4 repair 2 (plan D93, D14): the park holds. A tree the sweep left alone is never walked
    // over: neither a resume nor `Unblock` creates the part's next attempt, as for a plain step.
    let resumed = other
        .resume(run)
        .await
        .expect("a parked run resumes to its rest");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                position,
                ..
            }) if position == Some(planner.position)
        ),
        "{resumed:?}"
    );
    let refused = other
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect_err("the park waits on a human");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::NeedsYou, why, .. }
            if *why == crate::command::run_waits_at_a_gate(run)),
        "{refused}"
    );
    let steps = steps_of(&other, run).await;
    assert_eq!(
        part_shape(&steps, planner.id),
        [shaped("implement/api", 1, StepStatus::Failed, 5)],
        "no attempt 2 over the tree"
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(other.isolator().resets(), 0);
}

/// MOD-139 M2 D14 (blueprint P-21): under `local` no part is ever reconciled on recovery, and the
/// planner at most with no sibling (it has no tree); nothing is re-planned or re-run. MOD-139 M3
/// (P-18): the crash is integrate's, before its output; recovery resets it, fails it
/// `interrupted`, and its next attempt lands.
pub(super) async fn a_local_divided_node_lands_no_part_on_recovery<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None)], |phase| {
        phase.isolation = Some(Isolation::Local);
        phase.retry_limit = 1;
    })
    .await;
    primary_repo(&orch).await;
    let stalled = orch.stall_after_done("implement", 1, None, false);
    let run = crash_divided(&orch, &[stalled]).await;
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    let api = part_named(&steps, "implement/api").clone();

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    let reconciles = other.isolator().reconciles();
    assert!(
        reconciles
            .iter()
            .all(|(winner, siblings)| *winner == planner.id && siblings.is_empty()),
        "at most the planner, with no sibling: {reconciles:?}"
    );
    assert!(
        !reconciles
            .iter()
            .any(|(winner, siblings)| *winner == api.id || siblings.contains(&api.id)),
        "{reconciles:?}"
    );
    for log in [
        call_log_of(&orch, run).await,
        call_log_of(&other, run).await,
    ] {
        assert!(
            !log.iter().any(|call| call.starts_with("reconcile 5/")),
            "{log:?}"
        );
    }
    let first = &rows_of_role(&steps_of(&other, run).await, StepRole::Integrate)[0];
    assert_eq!(
        (first.attempt, first.status, first.gate_note.as_deref()),
        (1, StepStatus::Failed, Some("interrupted"))
    );
    other
        .resume(run)
        .await
        .expect("the resumed walk runs to its end");
    finished(&other, run).await;
    let steps = steps_of(&other, run).await;
    assert_eq!(
        integrate_rows(&steps),
        [(1, StepStatus::Failed), (2, StepStatus::Done)]
    );
    assert_eq!(
        part_shape(&steps, planner.id),
        [shaped("implement/api", 1, StepStatus::Done, 5)]
    );
    assert_eq!(plans_of(&other, run).await.len(), 1);
}

// -- MOD-139 M2 R1: a parts round stops pulling, a failed planner repeats nothing ----------------

/// The divided FEAT-3 graph (`api`, `ui`) over a primary repo with one session at a time, so the
/// round runs `api` and holds `ui` in its queue.
pub(super) async fn divided_width_one<O: Orchestrate>(orch: &O) {
    divided_feat_3(orch, &[("api", None), ("ui", None)], |_| {}).await;
    primary_repo(orch).await;
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(1));
}

/// That the queued `ui` part was never pulled: still `pending`, never prepared, no session.
pub(super) async fn assert_ui_never_pulled<O: Orchestrate>(orch: &O, run: RunId) {
    let steps = steps_of(orch, run).await;
    assert_eq!(
        part_named(&steps, "implement/ui").status,
        StepStatus::Pending,
        "the queued part stays `pending`"
    );
    let log = call_log_of(orch, run).await;
    assert!(
        !log.iter().any(|call| call.starts_with("prepare 6/")),
        "the queued part is never prepared: {log:?}"
    );
    assert!(
        orch.spec_for(&session("implement/ui", 0)).is_none(),
        "the queued part starts no session"
    );
}

/// MOD-139 M2 R1 (F-7, MOD-42 I-6): a cancel while the round's first part is live stops the round
/// pulling. The live part settles nothing, the queued one is never moved, prepared or started,
/// and the walk answers `Cancelled`.
pub(super) async fn a_cancel_during_a_part_leaves_the_queued_part_pending<H: CaseHarness>(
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
    assert_ui_never_pulled(&orch, run).await;
}

/// MOD-139 M2 R1 (F-7, D4): a lease another process took while the round's first part is live
/// stops the round pulling: the queued part never moves `pending -> running` on a run that is
/// no longer this process's, and the caller gets `LeaseLost`.
pub(super) async fn a_lost_lease_during_a_part_leaves_the_queued_part_pending<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    divided_width_one(&orch).await;
    let hold = orch.hold_sessions(&[("implement/api", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let other = orch.restarted();
    let steal = async {
        within(hold.live(1), "`api` held").await;
        assert!(
            orch.store()
                .release_lease(run, orch.owner())
                .await
                .expect("MemStore releases"),
            "the walk held the lease"
        );
        assert!(
            other
                .store()
                .take_lease(run, ids::BOX, other.owner(), TimeDelta::days(1))
                .await
                .expect("MemStore takes the lease"),
            "another process takes the free lease"
        );
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), steal);
    assert!(
        matches!(&result, Err(EngineError::LeaseLost { run: lost }) if *lost == run),
        "{result:?}"
    );
    assert_ui_never_pulled(&orch, run).await;
    assert!(
        other
            .store()
            .refresh_lease(run, other.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "the other process still holds the lease"
    );
}

/// MOD-139 M2 R1 (F-7, P-11): a deterministic refusal of the round's first part (its prepare)
/// ends the run on that refusal, and the round pulls no further part: the queued one starts no
/// session and is `cancelled` with the cut's note, never left `pending` under the `failed` run.
pub(super) async fn a_part_refusal_cancels_the_queued_parts<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    divided_width_one(&orch).await;
    // `plan` is the last prepare before the parts round, which admission makes none of.
    let hold = orch.hold_sessions(&[("plan", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let refuse = async {
        within(hold.live(1), "`plan` held").await;
        orch.isolator().refuse_prepare("the api tree is locked");
        hold.release();
    };
    let (result, ()) = tokio::join!(orch.claim(run), refuse);
    let outcome = result.expect("a refused part is a rest, not an error");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!((rest.run, rest.position), (RunStatus::Failed, Some(2)));
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|text| text.contains("the api tree is locked")),
        "the run fails on the first part's refusal: {row:?}"
    );
    let steps = steps_of(&orch, run).await;
    let planner = planner_of(&steps);
    assert_eq!(
        part_shape(&steps, planner.id),
        [
            shaped("implement/api", 1, StepStatus::Failed, 5),
            shaped("implement/ui", 1, StepStatus::Cancelled, 6),
        ]
    );
    let log = call_log_of(&orch, run).await;
    assert!(
        !log.iter().any(|call| call.starts_with("prepare 6/")),
        "the queued part is never prepared: {log:?}"
    );
    assert!(
        orch.spec_for(&session("implement/ui", 0)).is_none(),
        "the queued part starts no session"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|note| note
                == "step `implement/ui` attempt 1 cancelled: the run ended at `implement`"),
        "{notes:?}"
    );
}

/// MOD-139 M2 D6 (blueprint §T4.3, R1): a `failed` planner on recovery is an admission refusal
/// whose `block_and_fail` a crash cut off. Every admission refusal is deterministic (P-8), so
/// neither the node's retry nor its `fails` edge repeats it, whatever the budget: with both a
/// retry left and a `fails` edge on the divided node, the run ends on `retry_budget_spent`, takes
/// no loop and creates no planner attempt 2. The `fails` half holds twice over: `settle_failed`
/// skips the edge for a planner, and the planner node `implement:plan` sources no `fails` edge
/// (`expand_divide` keeps the divided node's out-edges on `implement`), so the edge here pins the
/// behaviour should the lookup ever move to the divided name (R1 repair 1).
pub(super) async fn a_failed_planner_on_recovery_ends_on_the_retry_budget<H: CaseHarness>(
    harness: &H,
) {
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 1;
    })
    .await;
    // A `fails` edge on the divided node, which a part's exhaustion would take (D6, D11): the
    // refusal takes neither it nor the retry.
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
    // The walk stops with the planner `running` and no plan; the planner is then failed by hand,
    // as a refusal's `running -> failed` would leave it with no `block_and_fail` after it.
    orch.store().set_fault(MemFault::AdmitPlan, true);
    let (run, result) = start_divided(&orch).await;
    assert!(
        matches!(result, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "{result:?}"
    );
    orch.store().set_fault(MemFault::AdmitPlan, false);
    let planner = planner_of(&steps_of(&orch, run).await);
    assert!(
        orch.store()
            .transition_step(
                planner.id,
                StepStatus::Running,
                StepStatus::Failed,
                orch.clock().now()
            )
            .await
            .expect("a legal move"),
        "the planner was `running`"
    );

    let other = orch.restarted();
    let next = adopted_next(&other, run).await;
    let Next::Finished(rest) = next else {
        panic!("the sweep ends the run, not {next:?}");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (
            RunStatus::Failed,
            Some(2),
            Some(RunFailure::RetryBudgetSpent {
                phase: planner.phase_name.clone(),
                attempt: 1,
            })
        )
    );
    assert_eq!(run_of(&other, run).await.status, RunStatus::Failed);
    let steps = steps_of(&other, run).await;
    assert_eq!(
        rows_of_role(&steps, StepRole::Planner)
            .iter()
            .map(|row| (row.id, row.attempt, row.status))
            .collect::<Vec<_>>(),
        [(planner.id, 1, StepStatus::Failed)],
        "no planner attempt 2"
    );
    assert!(
        steps
            .iter()
            .all(|step| step.status != StepStatus::Superseded),
        "the `fails` edge looped nothing: {steps:?}"
    );
    assert!(parts_of(&steps, planner.id).is_empty(), "{steps:?}");
    assert!(plans_of(&other, run).await.is_empty());
}

/// MOD-139 M2 R1 (F-8, blueprint A6): a store error cuts the `fails` loop's retirement of an
/// exhausted part's planner slot short: `plan` is retired, the exhausted `api` part's
/// `failed -> cancelled` is refused, and `ui` and the plan are left as they were. The planner,
/// retired last, is still `done` and its exhausted part still `failed`, so the resumed walk takes
/// the loop again and finishes it, end to end: see [`cut_retirement_replays`].
pub(super) async fn a_cut_short_part_retirement_replays_the_loop<H: CaseHarness>(harness: &H) {
    cut_retirement_replays(harness, false).await;
}

/// MOD-139 M2 R1 (F-8): [`a_cut_short_part_retirement_replays_the_loop`] one write later, as a
/// crash between `abandon_plans` and the planner row's own retirement leaves it: the parts are
/// retired and revision 0 is `abandoned`, the planner alone still `done`. A retired part keeps
/// its attempt, and `cancelled` is a failed part (`divide::exhausted`), so the exhausted part
/// still rests the planner `failed` and the resumed walk takes the loop again.
pub(super) async fn a_planner_left_done_replays_the_loop<H: CaseHarness>(harness: &H) {
    cut_retirement_replays(harness, true).await;
}

/// The two R1 (F-8) replay cases. `api` is exhausted (`retry_limit 0`), the divided node has a
/// `fails` edge back to `plan` with a budget of two, and `api`'s `failed -> cancelled` is
/// faulted, so the loop's retirement stops after `plan`. With `by_hand`, the rest of the planner
/// slot but the planner row is then retired by hand. The resumed walk takes the loop again and
/// finishes it: the old parts are retired, revision 0 is `abandoned`, the planner's attempt 2
/// admits revision 1, and no row is left `pending`.
pub(super) async fn cut_retirement_replays<H: CaseHarness>(harness: &H, by_hand: bool) {
    use htui_core::model::PlanStatus;
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    divided_feat_3(&orch, &[("api", None), ("ui", None)], |phase| {
        phase.retry_limit = 0;
    })
    .await;
    orch.store()
        .set_app_setting("max_parallel_sessions", serde_json::json!(1));
    add_edge(
        &orch,
        ids::HTUI_FEAT_3,
        "implement",
        "plan",
        EdgeKind::Fails,
        None,
        Some(2),
    )
    .await;
    orch.script("implement/api", 1, ScriptedStep::done_without_output());
    // `api` runs first and fails; while `ui` is live, `api`'s retirement (`failed -> cancelled`)
    // is faulted.
    let hold = orch.hold_sessions(&[("implement/ui", 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("resolve takes the divided graph");
    let fault = async {
        within(hold.live(1), "`ui` held").await;
        let api = part_named(&steps_of(&orch, run).await, "implement/api").id;
        orch.store().set_fault(MemFault::TransitionStep(api), true);
        hold.release();
        api
    };
    let (result, api) = tokio::join!(orch.claim(run), fault);
    assert!(
        matches!(result, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "the retirement is cut short: {result:?}"
    );
    orch.store().set_fault(MemFault::TransitionStep(api), false);
    let steps = steps_of(&orch, run).await;
    let first = planner_of(&steps);
    assert_eq!(
        (first.attempt, first.status),
        (1, StepStatus::Done),
        "the planner, the loop's source, is retired last"
    );
    assert_eq!(
        part_shape(&steps, first.id),
        [
            shaped("implement/api", 1, StepStatus::Failed, 5),
            shaped("implement/ui", 1, StepStatus::Done, 6),
        ]
    );
    let statuses = |plans: &[htui_core::model::RunPlan]| {
        plans.iter().map(|plan| plan.status).collect::<Vec<_>>()
    };
    assert_eq!(
        statuses(&plans_of(&orch, run).await),
        [PlanStatus::Admitted]
    );
    if by_hand {
        let now = orch.clock().now();
        let parts = parts_of(&steps, first.id);
        assert!(
            orch.store()
                .transition_step(parts[0].id, StepStatus::Failed, StepStatus::Cancelled, now)
                .await
                .expect("a legal move"),
            "`api` was `failed`"
        );
        orch.store()
            .supersede_step(parts[1].id)
            .await
            .expect("`ui` was `done`");
        orch.store()
            .abandon_plans(StepFence::Unleased, first.id)
            .await
            .expect("revision 0 was `admitted`");
    }

    let other = orch.restarted();
    assert_eq!(adopted_next(&other, run).await, Next::Walk);
    other
        .resume(run)
        .await
        .expect("the resumed walk runs to its end");
    finished(&other, run).await;
    let steps = steps_of(&other, run).await;
    // The resumed walk re-creates `plan`, the retired target, before the planner node is read
    // again, so the replay costs one more turn of the loop's budget: MOD-138 M2 F6's hazard,
    // which A6 cures only for `asks_you` loops, and which a failed-source loop keeps.
    let mut plan: Vec<(i32, StepStatus)> = steps
        .iter()
        .filter(|step| step.position == 1)
        .map(|step| (step.attempt, step.status))
        .collect();
    plan.sort_by_key(|(attempt, _)| *attempt);
    assert_eq!(
        plan,
        [
            (1, StepStatus::Superseded),
            (2, StepStatus::Superseded),
            (3, StepStatus::Done)
        ],
        "the target ran again before the replayed loop retired it"
    );
    let planners = rows_of_role(&steps, StepRole::Planner);
    assert_eq!(
        planners
            .iter()
            .map(|row| (row.id, row.attempt, row.status))
            .collect::<Vec<_>>(),
        [
            (first.id, 1, StepStatus::Superseded),
            (planners[1].id, 2, StepStatus::Done)
        ],
        "the loop ran again: {steps:?}"
    );
    assert_eq!(
        part_shape(&steps, first.id),
        [
            shaped("implement/api", 1, StepStatus::Cancelled, 5),
            shaped("implement/ui", 1, StepStatus::Superseded, 6),
        ],
        "the replay retired the old parts"
    );
    assert_eq!(
        part_shape(&steps, planners[1].id),
        [
            shaped("implement/api@1", 1, StepStatus::Done, 7),
            shaped("implement/ui@1", 1, StepStatus::Done, 8),
        ]
    );
    let mut plans = plans_of(&other, run).await;
    plans.sort_by_key(|plan| plan.revision);
    assert_eq!(
        plans
            .iter()
            .map(|plan| (plan.revision, plan.status, plan.planner_step_id))
            .collect::<Vec<_>>(),
        [
            (0, PlanStatus::Abandoned, first.id),
            (1, PlanStatus::Admitted, planners[1].id),
        ]
    );
    assert!(
        steps.iter().all(|step| step.status != StepStatus::Pending),
        "no part is left `pending`: {steps:?}"
    );
    assert_eq!(integrate_rows(&steps), [(1, StepStatus::Done)]);
    let revision_one: Vec<StepId> = parts_of(&steps, planners[1].id)
        .iter()
        .map(|part| part.id)
        .collect();
    assert_eq!(
        other.isolator().premerge_requests(),
        [(integrate_of(&steps).id, revision_one)],
        "integrate merges revision 1's parts"
    );
}
