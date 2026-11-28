//! The `divide` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-138 D11, MOD-139 M3 D10: a `divide` node is expanded (so the validator checks the
/// expansion), and a default-parts node admission would take resolves.
#[tokio::test]
async fn a_divide_node_is_expanded_and_resolves() {
    let store = MemStore::demo();
    replace_feature(&store, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the feature graph has `implement`");
        node.phase.split = Split::Divide;
        node.phase.fan_out = 1;
        node.phase.max_parts = Some(2);
        node.parts = vec![PhasePart {
            phase_id: node.phase.id,
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: String::new(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }];
    })
    .await;
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("a default-parts divided node resolves")
        .snapshot;
    let nodes: Vec<(&str, NodeRole)> = snapshot
        .phases
        .iter()
        .map(|phase| (phase.name.as_str(), phase.role))
        .collect();
    assert_eq!(nodes[2], ("implement:plan", NodeRole::Planner));
    assert_eq!(nodes[3], ("implement", NodeRole::Integrate));
}

/// MOD-139 M2 D17 (PRD Q1): a configured planner agent is refused first, before every other
/// divided-node refusal, named by the divided node.
#[tokio::test]
async fn a_planner_agent_is_refused_before_the_divide() {
    let store = MemStore::demo();
    divide_feature(&store, Some(ids::AGENT_CLAUDE)).await;
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("a planner agent cannot run yet");
    assert_eq!(
        error,
        ResolveError::NotYetRunnable {
            node: "implement".to_owned(),
            reason: NotRunnable::PlannerAgent,
        }
    );
    assert!(error.to_string().contains("MOD-140"), "{error}");
}

/// The `implement` node of the seeded `feature` graph's body.
fn implement_node(body: &mut GraphBody) -> &mut NodeBody {
    body.nodes
        .iter_mut()
        .find(|node| node.phase.name == "implement")
        .expect("the feature graph has `implement`")
}

/// MOD-139 M3 D10 (blueprint P-11): resolve refuses a configured planner agent first, then
/// what admission would — no default parts (`NoParts`), a `plan_scope` past the parts
/// (`PlanScope`), a palette node as ever, then `divide::admission_refusal`'s answer as
/// `DivideRefused`, whose sentence is the `RunFailure`'s.
#[tokio::test]
async fn resolve_refuses_a_planner_agent_first_then_what_admission_would() {
    let refused = |reason| ResolveError::NotYetRunnable {
        node: "implement".to_owned(),
        reason,
    };

    let agent = MemStore::demo();
    divide_feature(&agent, Some(ids::AGENT_CLAUDE)).await;
    replace_feature(&agent, |body| implement_node(body).parts.clear()).await;
    assert_eq!(
        resolve_feat(&agent, &TestSource::claude(&agent))
            .await
            .expect_err("a planner agent beats no parts"),
        refused(NotRunnable::PlannerAgent)
    );

    let empty = MemStore::demo();
    divide_feature(&empty, None).await;
    replace_feature(&empty, |body| implement_node(body).parts.clear()).await;
    assert_eq!(
        resolve_feat(&empty, &TestSource::claude(&empty))
            .await
            .expect_err("no default parts needs the planner"),
        refused(NotRunnable::NoParts)
    );

    let scope = MemStore::demo();
    divide_feature(&scope, None).await;
    replace_feature(&scope, |body| {
        implement_node(body).phase.plan_scope = Some(PlanScope::Successors);
    })
    .await;
    assert_eq!(
        resolve_feat(&scope, &TestSource::claude(&scope))
            .await
            .expect_err("a planner planning past its parts"),
        refused(NotRunnable::PlanScope)
    );

    let palette = store_with(|data| {
        let prd = feature_phase(data, "prd");
        for phase in &mut data.phases {
            if phase.id == prd {
                phase.palette = true;
            }
        }
        data.edges.retain(|edge| edge.from != prd && edge.to != prd);
    });
    divide_feature(&palette, None).await;
    assert_eq!(
        resolve_feat(&palette, &TestSource::claude(&palette))
            .await
            .expect_err("a palette node is still refused"),
        ResolveError::NotYetRunnable {
            node: "prd".to_owned(),
            reason: NotRunnable::Palette,
        }
    );

    let local = MemStore::demo();
    divide_feature(&local, None).await;
    replace_feature(&local, |body| {
        let node = implement_node(body);
        node.phase.isolation = Some(Isolation::Local);
        let mut ui = node.parts[0].clone();
        ui.position = 1;
        ui.key = "ui".to_owned();
        ui.title = "The UI".to_owned();
        ui.owned_paths = vec!["src/ui".to_owned()];
        node.parts.push(ui);
    })
    .await;
    let failure = crate::status::RunFailure::LocalCannotDivide {
        node: "implement".to_owned(),
        parts: 2,
    };
    let error = resolve_feat(&local, &TestSource::claude(&local))
        .await
        .expect_err("`local` runs one tree");
    assert_eq!(
        error,
        ResolveError::DivideRefused {
            node: "implement".to_owned(),
            reason: failure.clone(),
        }
    );
    assert_eq!(error.to_string(), failure.to_string());
}

/// MOD-139 M3 D10: the two new refusals name the milestone that lifts them.
#[test]
fn not_runnable_sentences_name_their_milestone() {
    assert_eq!(
        NotRunnable::NoParts.to_string(),
        "a divided node with no default parts needs its planner, which runs from MOD-140 on"
    );
    assert_eq!(
        NotRunnable::PlanScope.to_string(),
        "a divided node that plans past its own parts (`plan_scope` `successors` or `graph`) \
             runs from MOD-140 and MOD-141 on"
    );
}

/// MOD-139 M2 D8: a divided node counts its parts, not its planner node (no planner agent),
/// and its integrate node once. The old count, `fan_out` per node, said 4.
#[test]
fn fan_out_caps_count_parts_not_the_planner() {
    use htui_core::model::{SnapshotPart, SnapshotPhase, SnapshotSettings};
    let (template, _) = crate::walk::tests::fixture();
    let template = template.phases[0].clone();
    let node = |name: &str, position: i32, role: NodeRole| SnapshotPhase {
        name: name.to_owned(),
        position,
        role,
        fan_out: 1,
        judge: None,
        ..template.clone()
    };
    let part = |key: &str| SnapshotPart {
        position: 0,
        key: key.to_owned(),
        title: key.to_owned(),
        brief: String::new(),
        owned_paths: Vec::new(),
        acceptance: None,
        agent_id: None,
        model: None,
        persona_id: None,
    };
    let divide = SnapshotDivide {
        default_parts: vec![part("api"), part("ui"), part("db")],
        ..SnapshotDivide::default()
    };
    let mut planner = node("implement:plan", 1, NodeRole::Planner);
    planner.divide = Some(divide.clone());
    let mut integrate = node("implement", 2, NodeRole::Integrate);
    integrate.divide = Some(divide);
    let phases = [
        node("prd", 0, NodeRole::Step),
        planner,
        integrate,
        node("review", 3, NodeRole::Step),
    ];
    let settings = |max_agents_per_run| SnapshotSettings {
        max_agents_per_run,
        max_fan_out: 8,
        ..template_settings()
    };
    assert_eq!(
        super::super::check_fan_out_caps(&phases, &settings(6)),
        Ok(())
    );
    assert_eq!(
        super::super::check_fan_out_caps(&phases, &settings(5)),
        Err(ResolveError::AgentCap { planned: 6, max: 5 })
    );
}

/// The fixture snapshot's settings.
fn template_settings() -> htui_core::model::SnapshotSettings {
    crate::walk::tests::fixture().0.settings
}

/// MOD-138 D11: `implement` becomes `implement:plan` (planner) then `implement` (integrate),
/// later nodes shift by one, edges into it move to the planner and a synthetic `next` joins
/// the two.
#[tokio::test]
async fn expand_divide_splits_reroutes_and_shifts() {
    let (mut phases, edges) = feature_phases_and_edges().await;
    let block = SnapshotDivide {
        max_parts: Some(2),
        ..SnapshotDivide::default()
    };
    phases[2].divide = Some(block.clone());
    phases[2].plan_scope = Some(PlanScope::Parts);
    let (phases, edges) = expand_divide("feature", phases, edges).expect("no key is taken");

    let nodes: Vec<(i32, &str, NodeRole)> = phases
        .iter()
        .map(|phase| (phase.position, phase.name.as_str(), phase.role))
        .collect();
    assert_eq!(
        nodes,
        [
            (0, "prd", NodeRole::Step),
            (1, "plan", NodeRole::Step),
            (2, "implement:plan", NodeRole::Planner),
            (3, "implement", NodeRole::Integrate),
            (4, "review", NodeRole::Step),
        ]
    );
    assert_eq!(
        phases[2].plan_scope,
        Some(PlanScope::Parts),
        "the planner's"
    );
    assert_eq!(
        phases[3].plan_scope, None,
        "the integrate node plans nothing"
    );
    assert_eq!(phases[2].divide.as_ref(), Some(&block));
    assert_eq!(phases[3].divide.as_ref(), Some(&block));

    let shape: Vec<(&str, &str, EdgeKind)> = edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str(), edge.kind))
        .collect();
    assert_eq!(
        shape,
        [
            ("prd", "plan", EdgeKind::Next),
            ("plan", "implement:plan", EdgeKind::Next),
            ("implement:plan", "implement", EdgeKind::Next),
            ("implement", "review", EdgeKind::Next),
            ("review", "implement:plan", EdgeKind::ChangesRequested),
        ],
        "the review loop is re-pointed at the planner"
    );
}

/// MOD-138 D11: a node already keyed `<name>:plan` refuses the expansion.
#[tokio::test]
async fn expand_divide_refuses_a_taken_plan_key() {
    let (mut phases, _) = feature_phases_and_edges().await;
    phases[1].name = "implement:plan".to_owned();
    phases[2].divide = Some(SnapshotDivide::default());
    let error = expand_divide("feature", phases, Vec::new()).expect_err("the key is taken");
    assert_eq!(
        error,
        ResolveError::InvalidGraph {
            graph: "feature".to_owned(),
            reason: "phase name `implement:plan` is taken by the expansion of divide phase \
                         `implement`"
                .to_owned(),
        }
    );
}

/// MOD-138 D6(b): a palette node is placed by a planner, which runs from MOD-140 on.
#[tokio::test]
async fn a_palette_node_is_refused() {
    let store = store_with(|data| {
        let prd = feature_phase(data, "prd");
        for phase in &mut data.phases {
            if phase.id == prd {
                phase.palette = true;
            }
        }
        // A palette node has no edges (MOD-137 rule e).
        data.edges.retain(|edge| edge.from != prd && edge.to != prd);
    });
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("a palette node cannot run yet");
    assert_eq!(
        error,
        ResolveError::NotYetRunnable {
            node: "prd".to_owned(),
            reason: NotRunnable::Palette,
        }
    );
}
