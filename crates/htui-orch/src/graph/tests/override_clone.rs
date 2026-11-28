//! The `override_clone` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-127 M1: the clone copies phase attachments only. A workspace or item-kind attachment
/// of the source's project already applies to the clone's items, so a copy would be a second
/// row at the same level.
#[tokio::test]
async fn override_clone_copies_phase_level_attachments_only() {
    use htui_core::model::{Activation, Attachment, BindingChange, BindingKey};

    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);
    for key in [
        BindingKey::workspace(ids::SKILL_RUST_STYLE, ids::WORKSPACE_PLATFORM),
        BindingKey::item_kind(
            ids::SKILL_RUST_STYLE,
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
        ),
    ] {
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(Attachment {
                    pinned_version: None,
                    position: 0,
                    activation: Activation::Always,
                    globs: Vec::new(),
                    languages: Vec::new(),
                }),
            )
            .await
            .expect("the attach is legal");
    }
    let before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read")
        .len();

    override_graph(&store, &source, &item)
        .await
        .expect("the item takes an override");

    let after = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        after.len(),
        before + 1,
        "one phase-level copy and no item-kind or workspace copy: {after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|row| row.item_kind_id.is_some())
            .count(),
        1,
        "the item-kind row is not copied"
    );
}

/// MOD-127 M2: `skill_bindings` lists both kinds, so the clone must tell a server row from a
/// skill row. A phase-level `mcp_server` attachment no longer refuses the clone with `NotFound
/// skill`; it is copied onto the cloned phase beside the skill's, as a server row.
#[tokio::test]
async fn override_clone_copies_a_phase_level_mcp_attachment() {
    use htui_core::model::{
        Activation, Attachment, BindingChange, BindingKey, McpServerId, McpTransport, NewMcpServer,
    };

    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);
    let server = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "docs".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("create a server");
    store
        .set_skill_binding(
            BindingKey::phase(server.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 3,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");

    let clone = override_graph(&store, &source, &item)
        .await
        .expect("a server attachment does not refuse the clone");

    let cloned = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    let implement = cloned
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let scope = ResolveScope::project(ids::PROJECT_HTUI, Some(implement.id));
    let bound = GraphSource::bound_mcp_servers(&store, scope)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        bound.len(),
        1,
        "the cloned implement phase binds the server too: {bound:?}"
    );
    let copies: Vec<Binding> = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|row| row.phase_id == Some(implement.id))
        .collect();
    assert_eq!(
        copies.len(),
        2,
        "one skill copy and one server copy on the clone: {copies:?}"
    );
    assert!(
        copies
            .iter()
            .any(|row| row.target == BindingRef::McpServer(server.id) && row.position == 3),
        "the server's copy keeps its position: {copies:?}"
    );
}

/// ANA-2 §4.1 with MOD-9 D80: the clone is deep over `step_graph_phase` **and** over the
/// source phases' own attachments, each copied onto its cloned phase, and it is marked
/// `is_override`. Project and global attachments are not copied: they already apply to the
/// clone, and a copy would be a second row at the same level.
///
/// This replaces `override_clone_leaves_bindings_alone`, whose "a cloned phase inherits the
/// project's bindings and none of the original phase's" pinned the clone gap D80 closes.
#[tokio::test]
async fn override_clone_carries_phase_attachments_and_marks_itself() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);

    let source_rows = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");
    let project_level = store
        .bound_skills(ResolveScope::project(ids::PROJECT_HTUI, None))
        .await
        .expect("MemStore never fails a read");
    let bound_before = store
        .bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT),
        ))
        .await
        .expect("MemStore never fails a read");
    assert_ne!(
        bound_before, project_level,
        "the fixture's one phase-level binding is what makes this test able to fail"
    );

    let clone = override_graph(&store, &source, &item)
        .await
        .expect("the item takes an override");
    assert_eq!(clone.name, format!("{}-override", item.key));
    assert!(clone.is_override, "the clone is written as an override");
    assert!(
        store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .any(|graph| graph.id == clone.id && graph.is_override),
        "and reads back as one"
    );

    let original: Vec<StepGraphPhase> = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    let cloned: Vec<StepGraphPhase> = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(cloned.len(), original.len(), "every phase is copied");
    for (left, right) in original.iter().zip(&cloned) {
        assert_ne!(left.id, right.id, "a clone mints fresh phase ids");
        assert_eq!(left.name, right.name);
        assert_eq!(left.input_kinds, right.input_kinds);
        assert_eq!(left.gate, right.gate);
        assert_eq!(left.gate_hard, right.gate_hard);
        assert_eq!(left.template_name, right.template_name);
    }

    let implement = cloned
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let after = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");
    let copies: Vec<&Binding> = after
        .iter()
        .filter(|row| {
            row.phase_id
                .is_some_and(|phase| cloned.iter().any(|clone| clone.id == phase))
        })
        .collect();
    assert_eq!(
        copies.len(),
        1,
        "the source's one phase-level row is copied, onto implement only: {copies:?}"
    );
    let copy = copies[0];
    assert_eq!(
        (copy.target, copy.project_id, copy.phase_id),
        (
            BindingRef::Skill(ids::SKILL_RUST_STYLE),
            Some(ids::PROJECT_HTUI),
            Some(implement.id)
        ),
        "the copy sits on the cloned implement phase"
    );
    assert_eq!(
        (
            copy.pinned_version,
            copy.position,
            copy.activation,
            copy.globs.as_slice(),
            copy.languages.as_slice()
        ),
        (Some(1), 2, Activation::Always, &[][..], &[][..]),
        "and says what the source row says"
    );
    assert_eq!(
        store
            .bound_skills(ResolveScope::project(ids::PROJECT_HTUI, Some(implement.id)))
            .await
            .expect("MemStore never fails a read"),
        bound_before,
        "the cloned implement phase binds what the original one does"
    );
    assert_eq!(
        store
            .bound_skills(ResolveScope::project(
                ids::PROJECT_HTUI,
                Some(ids::PHASE_HTUI_IMPLEMENT)
            ))
            .await
            .expect("MemStore never fails a read"),
        bound_before,
        "and the original phase's bindings are untouched"
    );
    let untouched: Vec<Binding> = after
        .iter()
        .filter(|row| row.id != copy.id)
        .cloned()
        .collect();
    assert_eq!(
        untouched, source_rows,
        "the source rows are untouched, ids and updated_at included"
    );

    let repointed = store
        .item(item.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the item is still there");
    assert_eq!(repointed.step_graph_id, Some(clone.id));

    // Resolution now follows the override, and the two graphs have the same topology because
    // the clone copied every field the digest covers.
    let resolved = resolve(
        &store,
        &source,
        &repointed,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the override resolves");
    assert_eq!(resolved.snapshot.graph.id, clone.id);
    // MOD-138 F14: the clone has the same keys and edges, so the same v2 digest too.
    assert_eq!(resolved.snapshot.topology, FEATURE_TOPOLOGY_V2);
}

/// MOD-37 R-6: the clone carries `phase_agent` too. Each source phase's candidate rows are
/// written onto its clone, re-keyed to the cloned phase, and a phase with none gets none.
#[tokio::test]
async fn override_clone_carries_phase_agents() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let written: Vec<PhaseAgent> = [
        (1, ids::AGENT_AGY, "opus"),
        (0, ids::AGENT_CLAUDE, "sonnet"),
    ]
    .into_iter()
    .map(|(position, agent_id, model)| PhaseAgent {
        phase_id: ids::PHASE_HTUI_IMPLEMENT,
        position,
        agent_id,
        model: model.to_owned(),
    })
    .collect();
    store
        .create_phase_agents(ids::PHASE_HTUI_IMPLEMENT, &written)
        .await
        .expect("the source rows are written");
    let source_rows = store
        .phase_agents(ids::PHASE_HTUI_IMPLEMENT)
        .await
        .expect("MemStore never fails a read");

    let clone = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect("the item takes an override");

    let cloned = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    let implement = cloned
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    assert_eq!(
        store
            .phase_agents(implement.id)
            .await
            .expect("MemStore never fails a read"),
        source_rows
            .iter()
            .map(|row| PhaseAgent {
                phase_id: implement.id,
                ..row.clone()
            })
            .collect::<Vec<_>>(),
        "the cloned implement phase carries the source rows, re-keyed"
    );
    for phase in cloned.iter().filter(|phase| phase.id != implement.id) {
        assert!(
            store
                .phase_agents(phase.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty(),
            "`{}` had no candidate, so its clone has none",
            phase.name
        );
    }
    assert_eq!(
        store
            .phase_agents(ids::PHASE_HTUI_IMPLEMENT)
            .await
            .expect("MemStore never fails a read"),
        source_rows,
        "and the source rows are untouched"
    );
}

/// MOD-141 M2 D1 (blueprint C4): the clone spreads the source phase, so a phase's deadline
/// and judge reach its clone, and a phase with none keeps none.
#[tokio::test]
async fn override_clone_keeps_the_deadline_and_the_judge() {
    let store = MemStore::demo();
    replace_feature(&store, |body| {
        let implement = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the feature graph has an implement phase");
        implement.phase.deadline_seconds = Some(900);
        implement.phase.judge_agent_id = Some(ids::AGENT_AGY);
        implement.phase.judge_model = Some("opus".to_owned());
    })
    .await;

    let clone = override_graph(&store, &TestSource::claude(&store), &feat_1(&store).await)
        .await
        .expect("the item takes an override");

    let cloned = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    assert!(
        cloned.iter().any(|phase| phase.name == "implement"),
        "the clone has an implement phase"
    );
    for phase in &cloned {
        let want = if phase.name == "implement" {
            (Some(900), Some(ids::AGENT_AGY), Some("opus"))
        } else {
            (None, None, None)
        };
        assert_eq!(
            (
                phase.deadline_seconds,
                phase.judge_agent_id,
                phase.judge_model.as_deref()
            ),
            want,
            "`{}`'s clone keeps its deadline and judge",
            phase.name
        );
    }
}

/// MOD-9 D96 (the maintainer's "check first, then refuse"): a source phase attachment whose
/// qualified glob names a repo the project no longer has would be refused by
/// `set_skill_binding` (D79), so the clone refuses before it writes anything — no
/// `-override` graph, no copied row, the item still on its graph. A qualified glob naming a
/// repo the project has passes the same check, so the refusal names the stale one.
#[tokio::test]
async fn override_clone_refuses_a_stale_repo_glob_before_writing() {
    // Planted in the fixture rather than written: the writer refuses exactly this row.
    let store = store_with(|data| {
        let phase_row = data
            .skill_bindings
            .iter()
            .find(|row| row.phase_id == Some(ids::PHASE_HTUI_IMPLEMENT))
            .expect("the fixture's one phase-level binding")
            .clone();
        data.skill_bindings.push(Binding {
            id: SkillBindingId::new(),
            target: BindingRef::Skill(ids::SKILL_TESTS),
            pinned_version: None,
            activation: Activation::Glob,
            globs: vec!["core:src/**".to_owned(), "gone:**/*.rs".to_owned()],
            ..phase_row
        });
    });
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a repo");
    let item = feat_1(&store).await;
    let slug = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds htui")
        .slug;
    let graphs_before = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    let rows_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("`gone` is no repo of the project");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(glob_names_unknown_repo(
            "gone:**/*.rs",
            "gone",
            &slug
        )))
    );

    let graphs_after = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !graphs_after
            .iter()
            .any(|graph| graph.name == format!("{}-override", item.key)),
        "no override graph is written: {graphs_after:?}"
    );
    assert_eq!(graphs_after, graphs_before, "nor any other graph");
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect("MemStore never fails a read"),
        rows_before,
        "nor any attachment"
    );
    assert_eq!(
        store
            .item(item.id)
            .await
            .expect("MemStore never fails a read")
            .expect("the item is still there")
            .step_graph_id,
        item.step_graph_id,
        "and the item is not repointed"
    );
}

/// MOD-9 D96: the pre-check is `set_skill_binding`'s whole rule chain (D78), not its repo
/// rule alone. A source phase attachment at `position` -1 (a row the writer refuses, so
/// planted) refuses the clone with the writer's own sentence before anything is written.
#[tokio::test]
async fn override_clone_refuses_a_negative_position_before_writing() {
    let store = store_with(|data| {
        let phase_row = data
            .skill_bindings
            .iter_mut()
            .find(|row| row.phase_id == Some(ids::PHASE_HTUI_IMPLEMENT))
            .expect("the fixture's one phase-level binding");
        phase_row.position = -1;
    });
    let item = feat_1(&store).await;
    let graphs_before = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    let rows_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("the writer refuses a negative position");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(negative_position(-1)))
    );

    let graphs_after = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !graphs_after
            .iter()
            .any(|graph| graph.name == format!("{}-override", item.key)),
        "no override graph is written: {graphs_after:?}"
    );
    assert_eq!(graphs_after, graphs_before, "nor any other graph");
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect("MemStore never fails a read"),
        rows_before,
        "nor any attachment"
    );
    assert_eq!(
        store
            .item(item.id)
            .await
            .expect("MemStore never fails a read")
            .expect("the item is still there")
            .step_graph_id,
        item.step_graph_id,
        "and the item is not repointed"
    );
}

/// MOD-130 M1 T4 (blueprint B9): `replace_graph` never writes `target_id`, so the clone takes
/// the workflow's pinned target itself; overriding an item's workflow never moves the item
/// back to inherit, and a re-clone keeps the target too.
#[tokio::test]
async fn an_override_keeps_the_workflows_target() {
    let store = MemStore::demo();
    let pinned = store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "pinned docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("create a target");
    let feat = store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the seeded feature graph")
        .graph;
    let CasOutcome::Applied(_) = store
        .set_graph_target(feat.id, feat.updated_at, Some(pinned.id))
        .await
        .expect("pin the workflow's target")
    else {
        panic!("the pin applies")
    };

    let source = TestSource::claude(&store);
    let clone = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes an override");
    assert_eq!(
        clone.target_id,
        Some(pinned.id),
        "the clone keeps the workflow's target"
    );
    assert_eq!(
        store
            .graph_body(clone.id)
            .await
            .expect("MemStore never fails a read")
            .expect("the clone is stored")
            .graph,
        clone,
        "override_graph answers the clone as stored"
    );

    let again = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("a re-override re-clones");
    assert_eq!(
        (again.id, again.target_id),
        (clone.id, Some(pinned.id)),
        "the re-clone keeps the target"
    );
}

/// MOD-130 M1 R1 (blueprint B9): a re-clone mirrors the source's target exactly, so a workflow
/// set back to inherit after its item was first overridden clears the clone's old pin.
#[tokio::test]
async fn a_re_override_mirrors_a_workflow_set_back_to_inherit() {
    let store = MemStore::demo();
    let pinned = store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "pinned docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("create a target");
    let feat = store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the seeded feature graph")
        .graph;
    let CasOutcome::Applied(feat) = store
        .set_graph_target(feat.id, feat.updated_at, Some(pinned.id))
        .await
        .expect("pin the workflow's target")
    else {
        panic!("the pin applies")
    };

    let source = TestSource::claude(&store);
    let clone = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes an override");
    assert_eq!(clone.target_id, Some(pinned.id), "the clone takes the pin");

    let CasOutcome::Applied(_) = store
        .set_graph_target(feat.id, feat.updated_at, None)
        .await
        .expect("set the workflow back to inherit")
    else {
        panic!("the clear applies")
    };
    let again = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("a re-override re-clones");
    assert_eq!(
        (again.id, again.target_id),
        (clone.id, None),
        "the re-clone mirrors the source's inherit"
    );
    assert_eq!(
        store
            .graph_body(again.id)
            .await
            .expect("MemStore never fails a read")
            .expect("the clone is stored")
            .graph,
        again,
        "override_graph answers the clone as stored"
    );
}

/// MOD-137 D13: the first override copies the kind default's edges too, remapped onto the
/// cloned phases, in the one `replace_graph` that writes the clone (revision 0 → 1).
#[tokio::test]
async fn override_clone_copies_edges_remapped() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let default_phases = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    let default_edges = store
        .graph_edges(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !default_edges.is_empty(),
        "the seeded feature graph has edges, which is what makes this test able to fail"
    );

    let clone = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect("the item takes an override");
    assert_eq!(clone.revision, 1, "one replace_graph over a fresh graph");

    let cloned_phases = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    let cloned_edges = store
        .graph_edges(clone.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        named_edges(&cloned_phases, &cloned_edges),
        named_edges(&default_phases, &default_edges),
        "the clone's edges say what the default's do"
    );
    assert_edges_are_the_clones(&store, clone.id, &default_edges).await;
}

/// MOD-137 D13 (ANA-2 `:317-320`): a second override re-clones from the kind's default graph
/// into the same override graph, with fresh phase and edge ids; the user's edit of the override
/// is not a source, and the item is neither repointed nor versioned.
#[tokio::test]
async fn re_override_reclones_from_the_kind_default_into_the_same_graph() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let first = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes an override");

    // The user edits the override: `prd` goes, with its edges.
    let mut body = store
        .graph_body(first.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the override is there");
    let first_phases: Vec<PhaseId> = body.nodes.iter().map(|node| node.phase.id).collect();
    let first_edges = body.edges.clone();
    let prd = body
        .nodes
        .iter()
        .find(|node| node.phase.name == "prd")
        .expect("the feature graph has a prd phase")
        .phase
        .id;
    body.nodes.retain(|node| node.phase.id != prd);
    body.edges.retain(|edge| edge.from != prd && edge.to != prd);
    let edited = store
        .replace_graph(first.id, body.graph.revision, body)
        .await
        .expect("the edit is a valid body");
    assert!(
        matches!(&edited, CasOutcome::Applied(body) if body.graph.revision == 2),
        "the edit applies: {edited:?}"
    );

    let pointed = feat_1(&store).await;
    assert_eq!(pointed.step_graph_id, Some(first.id));
    let again = override_graph(&store, &source, &pointed)
        .await
        .expect("the item takes a second override");
    assert_eq!(again.id, first.id, "the same graph, re-cloned");
    assert_eq!(again.revision, 3, "create 0, clone 1, edit 2, re-clone 3");
    assert_eq!(again.name, format!("{}-override", pointed.key));
    assert!(again.is_override);
    assert_eq!(overrides(&store).await.len(), 1, "no second override graph");

    let after = feat_1(&store).await;
    assert_eq!(
        after.step_graph_id,
        Some(first.id),
        "the item is not repointed"
    );
    assert_eq!(after.version, pointed.version, "nor versioned");

    let default_phases = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    let default_edges = store
        .graph_edges(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    let phases = store
        .phases(first.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        phases.iter().map(|phase| &phase.name).collect::<Vec<_>>(),
        default_phases
            .iter()
            .map(|phase| &phase.name)
            .collect::<Vec<_>>(),
        "the default's phases, `prd` included"
    );
    for phase in &phases {
        assert!(
            !first_phases.contains(&phase.id),
            "`{}` has a fresh id, not the first clone's",
            phase.name
        );
        assert!(
            !default_phases.iter().any(|row| row.id == phase.id),
            "nor the default's"
        );
    }
    let edges = store
        .graph_edges(first.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        named_edges(&phases, &edges),
        named_edges(&default_phases, &default_edges),
        "the default's edges, remapped"
    );
    let mut seen = first_edges;
    seen.extend(default_edges);
    assert_edges_are_the_clones(&store, first.id, &seen).await;
}

/// MOD-137 D13: the re-clone reads the kind default as it is now, so a phase and edges added
/// to it after the first override reach the override.
#[tokio::test]
async fn re_override_picks_up_a_changed_kind_default() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let first = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes an override");

    let mut body = store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the kind default is there");
    let review = body
        .nodes
        .iter()
        .find(|node| node.phase.name == "review")
        .expect("the feature graph has a review phase")
        .phase
        .clone();
    let docs = PhaseId::new();
    let position = body
        .nodes
        .iter()
        .map(|node| node.phase.position)
        .max()
        .expect("the default has phases")
        + 1;
    body.nodes.push(NodeBody {
        phase: StepGraphPhase {
            id: docs,
            position,
            name: "docs".to_owned(),
            input_kinds: vec!["review".to_owned()],
            ..review.clone()
        },
        agents: Vec::new(),
        parts: Vec::new(),
    });
    for (from, to, kind, loop_limit) in [
        (review.id, docs, EdgeKind::Next, None),
        (docs, review.id, EdgeKind::Fails, Some(1)),
    ] {
        body.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from,
            to,
            kind,
            predicate: None,
            loop_limit,
        });
    }
    let changed = store
        .replace_graph(ids::GRAPH_HTUI_FEAT, body.graph.revision, body)
        .await
        .expect("the change is a valid body");
    assert!(
        matches!(changed, CasOutcome::Applied(_)),
        "the change applies: {changed:?}"
    );

    let again = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes a second override");
    assert_eq!(again.id, first.id);

    let default_phases = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    let phases = store
        .phases(first.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        phases.iter().map(|phase| &phase.name).collect::<Vec<_>>(),
        default_phases
            .iter()
            .map(|phase| &phase.name)
            .collect::<Vec<_>>(),
        "the override has the default's phases now"
    );
    assert!(phases.iter().any(|phase| phase.name == "docs"));
    let edges = named_edges(
        &phases,
        &store
            .graph_edges(first.id)
            .await
            .expect("MemStore never fails a read"),
    );
    assert_eq!(
        edges,
        named_edges(
            &default_phases,
            &store
                .graph_edges(ids::GRAPH_HTUI_FEAT)
                .await
                .expect("MemStore never fails a read"),
        ),
        "and its edges"
    );
    for edge in [
        ("review".to_owned(), "docs".to_owned(), EdgeKind::Next, None),
        (
            "docs".to_owned(),
            "review".to_owned(),
            EdgeKind::Fails,
            Some(1),
        ),
    ] {
        assert!(edges.contains(&edge), "{edge:?} reached the override");
    }
}

/// MOD-137 D13 with MOD-9 D80: a re-override copies each default-phase attachment onto the
/// fresh clone phase; the first clone's copies go with its phases.
#[tokio::test]
async fn re_override_moves_phase_attachments_to_the_fresh_clone() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let first = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes an override");
    let first_phases: Vec<PhaseId> = store
        .phases(first.id)
        .await
        .expect("MemStore never fails a read")
        .iter()
        .map(|phase| phase.id)
        .collect();
    let source_row = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.phase_id == Some(ids::PHASE_HTUI_IMPLEMENT))
        .expect("the fixture's one phase-level binding");

    override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the item takes a second override");

    let phases = store
        .phases(first.id)
        .await
        .expect("MemStore never fails a read");
    let implement = phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let rows = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");
    assert!(
        !rows.iter().any(|row| row
            .phase_id
            .is_some_and(|phase| first_phases.contains(&phase))),
        "the first clone's copies are gone: {rows:?}"
    );
    let copies: Vec<&Binding> = rows
        .iter()
        .filter(|row| {
            row.phase_id
                .is_some_and(|phase| phases.iter().any(|clone| clone.id == phase))
        })
        .collect();
    assert_eq!(copies.len(), 1, "one copy, on implement only: {copies:?}");
    let copy = copies[0];
    assert_eq!(copy.phase_id, Some(implement.id));
    assert_eq!(
        (
            copy.target,
            copy.pinned_version,
            copy.position,
            copy.activation,
            copy.globs.as_slice()
        ),
        (
            source_row.target,
            source_row.pinned_version,
            source_row.position,
            source_row.activation,
            source_row.globs.as_slice()
        ),
        "and says what the source row says"
    );
    assert!(
        rows.contains(&source_row),
        "the source row is untouched, id and updated_at included"
    );
}

/// MOD-137 D13 with MOD-9 D96: the re-clone runs the same attachment pre-check before it
/// writes. A default-phase glob naming a repo the project has renamed refuses the re-override
/// with the writer's sentence, and the override is left as it was.
#[tokio::test]
async fn re_override_refuses_a_stale_attachment_before_writing() {
    let store = store_with(|data| {
        let phase_row = data
            .skill_bindings
            .iter()
            .find(|row| row.phase_id == Some(ids::PHASE_HTUI_IMPLEMENT))
            .expect("the fixture's one phase-level binding")
            .clone();
        data.skill_bindings.push(Binding {
            id: SkillBindingId::new(),
            target: BindingRef::Skill(ids::SKILL_TESTS),
            pinned_version: None,
            activation: Activation::Glob,
            globs: vec!["core:src/**".to_owned()],
            ..phase_row
        });
    });
    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a repo");
    let source = TestSource::claude(&store);
    let first = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("`core` is a repo of the project, so the first override passes");

    let renamed = store
        .update_repo(
            repo.id,
            repo.updated_at,
            RepoPatch {
                name: Some("lib".to_owned()),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo takes a new name");
    assert!(matches!(renamed, CasOutcome::Applied(_)), "{renamed:?}");
    let slug = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds htui")
        .slug;
    let body_before = store
        .graph_body(first.id)
        .await
        .expect("MemStore never fails a read");
    let rows_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read");
    let pointed = feat_1(&store).await;

    let error = override_graph(&store, &source, &pointed)
        .await
        .expect_err("`core` is no repo of the project any more");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(glob_names_unknown_repo(
            "core:src/**",
            "core",
            &slug
        )))
    );

    let body_after = store
        .graph_body(first.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        body_after.as_ref().map(|body| body.graph.revision),
        Some(1),
        "the override's revision is unchanged"
    );
    assert_eq!(body_after, body_before, "and so is its body");
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect("MemStore never fails a read"),
        rows_before,
        "nor any attachment"
    );
    assert_eq!(feat_1(&store).await, pointed, "and the item is untouched");
}
