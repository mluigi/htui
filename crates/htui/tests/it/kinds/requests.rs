//! The `requests` topic of `kinds`.

use super::*;

/// One of each of the thirteen, in [`REQUEST_NAMES`] order. The ids are nil where the request never
/// reaches a store.
fn catalogue_requests() -> Vec<StoreRequest> {
    vec![
        StoreRequest::Catalogue(nil_scope()),
        StoreRequest::CreateKind {
            scope: nil_scope(),
            project: ProjectId::default(),
            prefix: String::new(),
            name: String::new(),
            description: String::new(),
            graph: StepGraphId::default(),
            position: 0,
        },
        StoreRequest::UpdateKind {
            scope: nil_scope(),
            id: ItemKindId::default(),
            expected: Utc::now(),
            patch: ItemKindPatch::default(),
        },
        StoreRequest::DeleteKind {
            scope: nil_scope(),
            id: ItemKindId::default(),
        },
        StoreRequest::CreateGraph {
            scope: nil_scope(),
            project: ProjectId::default(),
            name: String::new(),
            description: String::new(),
        },
        StoreRequest::UpdateGraph {
            scope: nil_scope(),
            id: StepGraphId::default(),
            expected: Utc::now(),
            patch: StepGraphPatch::default(),
        },
        StoreRequest::CreatePhase {
            scope: nil_scope(),
            graph: StepGraphId::default(),
            name: String::new(),
            position: 0,
            template_name: String::new(),
            gate_hard: false,
            input_kinds: Vec::new(),
        },
        StoreRequest::UpdatePhase {
            scope: nil_scope(),
            id: PhaseId::default(),
            expected: Utc::now(),
            patch: PhasePatch::default(),
        },
        StoreRequest::SetPhaseBudget {
            scope: nil_scope(),
            phase: PhaseId::default(),
            expected: Utc::now(),
            budget: None,
        },
        StoreRequest::ReplaceGraph {
            scope: nil_scope(),
            graph: StepGraphId::default(),
            expected_revision: 0,
            body: Box::new(GraphBody {
                graph: StepGraph {
                    id: StepGraphId::default(),
                    scope: GraphScope::Project(ProjectId::default()),
                    name: String::new(),
                    description: String::new(),
                    is_override: false,
                    revision: 0,
                    target_id: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                },
                nodes: Vec::new(),
                edges: Vec::new(),
            }),
        },
        StoreRequest::DeletePhase {
            scope: nil_scope(),
            phase: PhaseId::default(),
        },
        StoreRequest::GraphBody(StepGraphId::default()),
        StoreRequest::GraphEditorSettings,
    ]
}

/// `REQUEST_NAMES` and [`StoreRequest::name`] are one list read from two places (D5): a fourteenth
/// request cannot be named in one and matched in the other.
#[test]
fn catalogue_names_are_stable() {
    let requests = catalogue_requests();
    assert_eq!(requests.len(), REQUEST_NAMES.len());
    assert_eq!(REQUEST_NAMES.len(), 13);
    assert_eq!(
        REQUEST_NAMES[9..],
        [
            "replace_graph",
            "delete_phase",
            "graph_body",
            "graph_editor_settings"
        ],
        "the two MOD-137 verbs follow the nine (D12), then MOD-141's read (D13), then M2's (D6)"
    );
    for (request, name) in requests.iter().zip(REQUEST_NAMES) {
        assert_eq!(request.name(), name);
    }
}

/// The seed reads back whole through one request: five kinds in position order, five graphs, and
/// the fifteen phases `PHASES_PER_PROJECT` counts (D3, F-9).
#[tokio::test]
async fn the_demo_catalogue_reads_back_the_seed() {
    let snapshot = demo_catalogue(&demo()).await;

    assert_eq!(snapshot.projects.len(), 1, "the scope holds one project");
    let entry = &snapshot.projects[0];
    assert_eq!(entry.project.slug, "vulkan-tutorials");

    let prefixes: Vec<&str> = entry.kinds.iter().map(|k| k.prefix.as_str()).collect();
    assert_eq!(prefixes, ["ANA", "FEAT", "FIX", "CLEAN", "TOOL"]);

    assert_eq!(entry.graphs.len(), 5);
    let phases: usize = entry.graphs.iter().map(|g| g.nodes.len()).sum();
    assert_eq!(phases, PHASES_PER_PROJECT);

    for kind in &entry.kinds {
        let graph = entry
            .graph(kind.default_graph_id)
            .unwrap_or_else(|| panic!("`{}` points at a graph of its project", kind.prefix));
        assert_eq!(
            graph.graph.name, kind.name,
            "the seeded graph carries the kind's name"
        );
    }

    let analysis = entry
        .graph(ids::GRAPH_VULKAN_ANA)
        .expect("the analysis graph");
    let names: Vec<&str> = analysis
        .nodes
        .iter()
        .map(|n| n.phase.name.as_str())
        .collect();
    assert_eq!(names, ["research", "verdict"], "phases in position order");
}

/// The same read carries the global persona registry by name, id and name only: the phase editor's
/// `persona` field resolves against it and a bound phase's line names its persona from it (MOD-26
/// M2 D23). By name bytes, as `personas()` answers.
#[tokio::test]
async fn the_catalogue_carries_the_personas_by_name() {
    let snapshot = demo_catalogue(&demo()).await;

    assert_eq!(
        snapshot.personas,
        [
            PersonaSummary {
                id: ids::PERSONA_ARCHITECT,
                name: "architect".to_owned(),
            },
            PersonaSummary {
                id: ids::PERSONA_REVIEWER,
                name: "reviewer".to_owned(),
            },
        ]
    );
}

/// Two projects in the scope answer two catalogues in **scope order**, which is the whole reason
/// the read is one request rather than one per project (D2, F-22).
#[tokio::test]
async fn a_two_project_scope_answers_both_in_scope_order() {
    let store = MemStore::demo();
    let second = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "second".to_owned(),
            name: "Second".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("a second project");
    let backend = Backend::memory(store);
    let scope = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![second.id, ids::PROJECT_VULKAN],
    };

    let snapshot = catalogue(serve(&backend, &StoreRequest::Catalogue(scope)).await);

    let slugs: Vec<&str> = snapshot
        .projects
        .iter()
        .map(|p| p.project.slug.as_str())
        .collect();
    assert_eq!(slugs, ["second", "vulkan-tutorials"]);
    assert_eq!(
        snapshot.projects[0].kinds.len(),
        5,
        "a created project arrives seeded (M2)"
    );
}

/// A scope id that names no project is skipped rather than failing the read: a torn read is not a
/// state to render (D3, H-15).
#[tokio::test]
async fn an_unknown_project_id_is_skipped() {
    let scope = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ProjectId::new(), ids::PROJECT_VULKAN],
    };

    let snapshot = catalogue(serve(&demo(), &StoreRequest::Catalogue(scope)).await);

    assert_eq!(snapshot.projects.len(), 1);
    assert_eq!(snapshot.projects[0].project.slug, "vulkan-tutorials");
}

/// Offline, every one of the thirteen is refused by its own name with MOD-25's one sentence:
/// `Backend::writer()` is `None`, so `serve` never reaches the seam — the read included (D7).
#[tokio::test]
async fn offline_refuses_every_catalogue_request_by_name() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "catalogue-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };

    for (request, name) in catalogue_requests().into_iter().zip(REQUEST_NAMES) {
        let (refused, message) = refusal(serve(&backend, &request).await);
        assert_eq!(refused, name);
        assert!(
            message.contains(DATABASE_UNREACHABLE),
            "`{name}` is refused with MOD-25's sentence: {message}"
        );
    }
}

/// `catalogue::serve` is reachable only through `try_serve`'s thirteen or-ed patterns, so a request
/// from anywhere else is told which one it sent rather than panicking.
#[tokio::test]
async fn serve_refuses_a_foreign_request_by_name() {
    let err = catalogue::serve(&demo(), &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS))
        .await
        .expect_err("a hierarchy request is not this module's");

    assert_eq!(
        err,
        StoreError::Backend("not a catalogue request: hierarchy".to_owned())
    );
}

/// A create lands and the reply is the tree as it is now, not the row that was written (D5, D7).
#[tokio::test]
async fn create_kind_lands_and_rereads() {
    let backend = demo();

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::CreateKind {
                scope: vulkan_scope(),
                project: ids::PROJECT_VULKAN,
                prefix: "DOC".to_owned(),
                name: "docs".to_owned(),
                description: String::new(),
                graph: ids::GRAPH_VULKAN_TOOL,
                position: 5,
            },
        )
        .await,
    );

    let kinds = &snapshot.projects[0].kinds;
    assert_eq!(kinds.len(), 6);
    let created = kinds.last().expect("the new kind sorts last by position");
    assert_eq!(created.prefix, "DOC");
    assert_eq!(created.name, "docs");
    assert_eq!(created.default_graph_id, ids::GRAPH_VULKAN_TOOL);
    assert_eq!(created.position, 5);
}

/// An edit against the current token applies and moves it (D8).
#[tokio::test]
async fn update_kind_applies_against_the_current_token() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let expected = kind(&before, ids::KIND_VULKAN_FEAT).updated_at;

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::UpdateKind {
                scope: vulkan_scope(),
                id: ids::KIND_VULKAN_FEAT,
                expected,
                patch: ItemKindPatch {
                    name: Some("features".to_owned()),
                    ..ItemKindPatch::default()
                },
            },
        )
        .await,
    );

    let after = kind(&snapshot, ids::KIND_VULKAN_FEAT);
    assert_eq!(after.name, "features");
    assert_ne!(after.updated_at, expected, "the CAS token moved");
}

/// PRD D12's half the seam owns: renaming a prefix changes what the *next* mint spells and leaves
/// every key already minted under the old one exactly as it is (F-17).
#[tokio::test]
async fn a_prefix_rename_leaves_existing_keys_alone() {
    let store = MemStore::demo();
    let backend = Backend::memory(store);
    let before = demo_catalogue(&backend).await;
    let expected = kind(&before, ids::KIND_VULKAN_FEAT).updated_at;

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::UpdateKind {
                scope: vulkan_scope(),
                id: ids::KIND_VULKAN_FEAT,
                expected,
                patch: ItemKindPatch {
                    prefix: Some("FT".to_owned()),
                    ..ItemKindPatch::default()
                },
            },
        )
        .await,
    );

    assert_eq!(kind(&snapshot, ids::KIND_VULKAN_FEAT).prefix, "FT");
    let item = backend
        .item(ids::VULKAN_FEAT_1)
        .await
        .expect("the store answers")
        .expect("the fixture's `FEAT-1`");
    assert_eq!(item.key_prefix, "FEAT");
    assert_eq!(item.key, "FEAT-1");
}

/// A token from before someone else's write answers `CatalogueStale` with the tree as it is now:
/// the write did not happen and the editor retries only on a second `Enter` (D8, `R-ENT-10`).
#[tokio::test]
async fn update_kind_with_a_stale_token_answers_stale() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let stored = kind(&before, ids::KIND_VULKAN_FEAT);
    let expected = stored.updated_at - Duration::seconds(1);

    let reply = serve(
        &backend,
        &StoreRequest::UpdateKind {
            scope: vulkan_scope(),
            id: ids::KIND_VULKAN_FEAT,
            expected,
            patch: ItemKindPatch {
                name: Some("features".to_owned()),
                ..ItemKindPatch::default()
            },
        },
    )
    .await;

    let StoreReply::CatalogueStale(snapshot) = reply else {
        panic!("a missed token answers stale: {reply:?}");
    };
    assert_eq!(
        kind(&snapshot, ids::KIND_VULKAN_FEAT).name,
        "feature",
        "the refused write left the row alone"
    );
}

/// A graph is created empty and edited under CAS, and a second edit with the first token is stale
/// (D5, D8).
#[tokio::test]
async fn create_graph_and_update_graph() {
    let backend = demo();

    let created = catalogue(
        serve(
            &backend,
            &StoreRequest::CreateGraph {
                scope: vulkan_scope(),
                project: ids::PROJECT_VULKAN,
                name: "docs".to_owned(),
                description: String::new(),
            },
        )
        .await,
    );
    assert_eq!(created.projects[0].graphs.len(), 6);
    let entry = created.projects[0]
        .graphs
        .iter()
        .find(|g| g.graph.name == "docs")
        .expect("the new graph");
    assert!(entry.nodes.is_empty(), "a graph is created without phases");
    let id = entry.graph.id;
    let expected = entry.graph.updated_at;

    let renamed = catalogue(
        serve(
            &backend,
            &StoreRequest::UpdateGraph {
                scope: vulkan_scope(),
                id,
                expected,
                patch: StepGraphPatch {
                    name: Some("documentation".to_owned()),
                    description: None,
                },
            },
        )
        .await,
    );
    assert_eq!(
        renamed.projects[0]
            .graph(id)
            .expect("the renamed graph")
            .graph
            .name,
        "documentation"
    );

    let reply = serve(
        &backend,
        &StoreRequest::UpdateGraph {
            scope: vulkan_scope(),
            id,
            expected,
            patch: StepGraphPatch {
                name: Some("docs again".to_owned()),
                description: None,
            },
        },
    )
    .await;
    assert!(
        matches!(reply, StoreReply::CatalogueStale(_)),
        "the first token is spent: {reply:?}"
    );
}

/// One graph's phases, in position order.
#[track_caller]
fn phases(snapshot: &CatalogueSnapshot, graph: StepGraphId) -> Vec<StepGraphPhase> {
    snapshot.projects[0]
        .graph(graph)
        .unwrap_or_else(|| panic!("the catalogue still names {graph}"))
        .nodes
        .iter()
        .map(|node| node.phase.clone())
        .collect()
}

/// A created phase is the seeder's own row with exactly the request's five columns written over
/// it: the eight frozen ones come from `seed::phase_row` and from nowhere else (D9, D17b, H-2).
#[tokio::test]
async fn create_phase_is_the_seeders_row_plus_five_columns() {
    let backend = demo();

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::CreatePhase {
                scope: vulkan_scope(),
                graph: ids::GRAPH_VULKAN_ANA,
                name: "triage".to_owned(),
                position: 7,
                template_name: "triage".to_owned(),
                gate_hard: true,
                input_kinds: vec!["verdict".to_owned()],
            },
        )
        .await,
    );

    let rows = phases(&snapshot, ids::GRAPH_VULKAN_ANA);
    assert_eq!(rows.len(), 3);
    let created = rows.last().expect("the new phase sorts last by position");
    assert_eq!(created.name, "triage");
    assert_eq!(
        created.output_kind, "triage",
        "a created phase takes the seeder's rule: output_kind is the name (D17b)"
    );
    assert_eq!(created.template_name, "triage");
    assert_eq!(created.position, 7);
    assert!(created.gate_hard);
    assert_eq!(created.input_kinds, ["verdict"]);

    let frozen = phase_row(
        PhaseId::new(),
        ids::GRAPH_VULKAN_ANA,
        7,
        &PhaseSeed {
            name: "",
            input_kinds: &[],
            gate_hard: true,
        },
        Utc::now(),
    );
    assert_eq!(created.fan_out, frozen.fan_out);
    assert_eq!(created.gate, frozen.gate);
    assert_eq!(created.retry_limit, frozen.retry_limit);
    assert_eq!(created.isolation, frozen.isolation);
    assert_eq!(created.command_queue, frozen.command_queue);
    assert_eq!(created.verify_command, frozen.verify_command);
    assert_eq!(created.template_version, frozen.template_version);
    assert_eq!(created.token_budget, frozen.token_budget);
    assert_eq!(
        created.token_budget, None,
        "a phase is born inheriting (B-3)"
    );
}

/// `judge` and `handoff` are template roles, not phase names: the store refuses them, so nothing
/// in the app re-checks it (F-8).
#[tokio::test]
async fn create_phase_with_a_reserved_name_is_refused() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::CreatePhase {
                scope: vulkan_scope(),
                graph: ids::GRAPH_VULKAN_ANA,
                name: "judge".to_owned(),
                position: 7,
                template_name: "judge".to_owned(),
                gate_hard: false,
                input_kinds: Vec::new(),
            },
        )
        .await,
    );

    assert_eq!(request, "create_phase");
    assert!(
        message.contains(&reserved_phase_name("judge")),
        "the seam's own sentence reaches the section: {message}"
    );
}

/// MOD-139 D6: a phase named `<x>:plan` would collide with a divided phase's planner node, so the
/// store refuses it at save; the seam carries the store's sentence (blueprint P-3: the Postgres
/// twin is the `phase_name_with_the_plan_suffix_is_refused` conformance case).
#[tokio::test]
async fn create_phase_with_the_plan_suffix_is_refused() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::CreatePhase {
                scope: vulkan_scope(),
                graph: ids::GRAPH_VULKAN_ANA,
                name: "implement:plan".to_owned(),
                position: 7,
                template_name: "implement".to_owned(),
                gate_hard: false,
                input_kinds: Vec::new(),
            },
        )
        .await,
    );

    assert_eq!(request, "create_phase");
    assert!(
        message.contains(&plan_suffix_phase_name("implement:plan")),
        "the seam's own sentence reaches the section: {message}"
    );
}

/// `input_kinds` is replaced whole, empty list included (D13).
#[tokio::test]
async fn update_phase_replaces_input_kinds_whole() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let verdict = &phases(&before, ids::GRAPH_VULKAN_ANA)[1];
    assert_eq!(verdict.input_kinds, ["research"], "the seeded list");
    let expected = verdict.updated_at;
    let id = verdict.id;

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::UpdatePhase {
                scope: vulkan_scope(),
                id,
                expected,
                patch: PhasePatch {
                    input_kinds: Some(Vec::new()),
                    ..PhasePatch::default()
                },
            },
        )
        .await,
    );

    let after = &phases(&snapshot, ids::GRAPH_VULKAN_ANA)[1];
    assert!(after.input_kinds.is_empty());
    assert_ne!(after.updated_at, expected, "the CAS token moved");
}

/// `token_budget` rides the `Phase` rung and nothing else (D6, D16): `Some` sets, `None` clears so
/// the rung below answers, a number the column cannot hold is the store's own refusal (B-1), and a
/// spent token is a CAS miss (B-2).
#[tokio::test]
async fn set_phase_budget_sets_then_clears() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let seeded = &phases(&before, ids::GRAPH_VULKAN_ANA)[0];
    let phase = seeded.id;
    assert_eq!(seeded.token_budget, None, "the seed inherits");

    let set = catalogue(
        serve(
            &backend,
            &StoreRequest::SetPhaseBudget {
                scope: vulkan_scope(),
                phase,
                expected: seeded.updated_at,
                budget: Some(60_000),
            },
        )
        .await,
    );
    let after_set = &phases(&set, ids::GRAPH_VULKAN_ANA)[0];
    assert_eq!(after_set.token_budget, Some(60_000));

    let stale = serve(
        &backend,
        &StoreRequest::SetPhaseBudget {
            scope: vulkan_scope(),
            phase,
            expected: seeded.updated_at,
            budget: Some(90_000),
        },
    )
    .await;
    assert!(
        matches!(stale, StoreReply::CatalogueStale(_)),
        "the token the set spent does not write twice: {stale:?}"
    );

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::SetPhaseBudget {
                scope: vulkan_scope(),
                phase,
                expected: after_set.updated_at,
                budget: Some(i64::MAX),
            },
        )
        .await,
    );
    assert_eq!(request, "set_phase_budget");
    // The blueprint (B-1, H-5) expected the column's `does not fit … which is INTEGER` sentence
    // here. `validate` runs first and the `Phase` rung's range is already `1..=i32::MAX`, so what
    // actually reaches the section is the range refusal; the INTEGER cast below it is defence in
    // depth a validated value never reaches. Either way the store is the one validator (M1 D7) and
    // the section re-implements no bound.
    assert!(
        message.contains("is outside 1..=2147483647 tokens"),
        "the store's own sentence reaches the section: {message}"
    );

    let cleared = catalogue(
        serve(
            &backend,
            &StoreRequest::SetPhaseBudget {
                scope: vulkan_scope(),
                phase,
                expected: after_set.updated_at,
                budget: None,
            },
        )
        .await,
    );
    assert_eq!(
        phases(&cleared, ids::GRAPH_VULKAN_ANA)[0].token_budget,
        None,
        "clearing lets the project rung answer rather than writing a guessed default"
    );
}

/// A kind any item holds cannot be deleted at all, so the destructive case PRD D13's typed slug
/// exists for does not arise here: the seam refuses by name and says what holds it (D11, F-7).
#[tokio::test]
async fn delete_kind_of_a_held_kind_is_refused_with_the_seam_sentence() {
    let backend = demo();

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::DeleteKind {
                scope: vulkan_scope(),
                id: ids::KIND_VULKAN_FEAT,
            },
        )
        .await,
    );

    assert_eq!(request, "delete_kind");
    assert!(
        message.contains(&item_kind_is_held("FEAT", 1)),
        "the sentence names what holds it: {message}"
    );
    assert_eq!(
        demo_catalogue(&backend).await.projects[0].kinds.len(),
        5,
        "the refused delete took nothing"
    );
}

/// A kind that is gone is reported with what the worker did to the mirror afterwards (D12): the
/// Backlog must not keep offering a kind no row answers for, and a memory backend has no mirror to
/// rebuild.
#[tokio::test]
async fn delete_kind_of_an_unreferenced_kind_reports_the_mirror() {
    let backend = demo();

    let reply = serve(
        &backend,
        &StoreRequest::DeleteKind {
            scope: vulkan_scope(),
            id: ids::KIND_VULKAN_ANA,
        },
    )
    .await;

    let StoreReply::KindDeleted { mirror, catalogue } = reply else {
        panic!("a delete that happened answers KindDeleted: {reply:?}");
    };
    assert_eq!(mirror, MirrorAfterDelete::NoMirror);
    let kinds = &catalogue.projects[0].kinds;
    assert_eq!(kinds.len(), 4);
    assert!(
        kinds.iter().all(|k| k.prefix != "ANA"),
        "the catalogue in the reply is the tree without it"
    );
    assert_eq!(
        catalogue.projects[0].graphs.len(),
        5,
        "the kind's graph survives it; nothing here deletes a graph (D5)"
    );
}

// ---- MOD-137 T4: edges in the catalogue, `ReplaceGraph` and `DeletePhase` ----

/// The entry of one of the demo project's graphs, or a panic naming the id.
#[track_caller]
fn graph_entry(snapshot: &CatalogueSnapshot, graph: StepGraphId) -> &GraphEntry {
    snapshot.projects[0]
        .graph(graph)
        .unwrap_or_else(|| panic!("the catalogue names graph {graph}"))
}

/// The phase of `entry` called `name`, or a panic.
#[track_caller]
fn phase_named<'a>(entry: &'a GraphEntry, name: &str) -> &'a StepGraphPhase {
    entry
        .nodes
        .iter()
        .map(|node| &node.phase)
        .find(|phase| phase.name == name)
        .unwrap_or_else(|| panic!("graph `{}` has a phase `{name}`", entry.graph.name))
}

/// The body an editor would send for `entry` as the catalogue holds it: the entry itself, which
/// is the graph's whole body (MOD-137 R1b, review C-M2).
fn body_of(entry: &GraphEntry) -> GraphBody {
    entry.clone()
}

/// The analysis graph with `verdict` renamed `decide` and an `asks_you decide → research` edge
/// (`loop_limit 1`) added, as a `ReplaceGraph` on the revision the catalogue carries.
fn rename_verdict_request(entry: &GraphEntry) -> StoreRequest {
    let mut body = body_of(entry);
    let research = phase_named(entry, "research").id;
    let verdict = phase_named(entry, "verdict").id;
    for node in &mut body.nodes {
        if node.phase.id == verdict {
            node.phase.name = "decide".to_owned();
        }
    }
    body.edges.push(StepGraphEdge {
        id: EdgeId::new(),
        graph_id: entry.graph.id,
        from: verdict,
        to: research,
        kind: EdgeKind::AsksYou,
        predicate: None,
        loop_limit: Some(1),
    });
    StoreRequest::ReplaceGraph {
        scope: vulkan_scope(),
        graph: entry.graph.id,
        expected_revision: entry.graph.revision,
        body: Box::new(body),
    }
}

/// Every graph entry carries its seeded edges (MOD-137 D9, D12): one `next` in analysis, the bug
/// graph's `review → fix` loop, fourteen in the project, every graph on revision 0.
#[tokio::test]
async fn the_demo_catalogue_carries_seeded_edges() {
    let snapshot = demo_catalogue(&demo()).await;

    let analysis = graph_entry(&snapshot, ids::GRAPH_VULKAN_ANA);
    assert_eq!(analysis.edges.len(), 1);
    assert_eq!(analysis.edges[0].kind, EdgeKind::Next);
    assert_eq!(analysis.edges[0].from, phase_named(analysis, "research").id);
    assert_eq!(analysis.edges[0].to, phase_named(analysis, "verdict").id);

    let bug = graph_entry(&snapshot, ids::GRAPH_VULKAN_FIX);
    let review = phase_named(bug, "review").id;
    let fix = phase_named(bug, "fix");
    let loops: Vec<&StepGraphEdge> = bug
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::ChangesRequested)
        .collect();
    assert_eq!(loops.len(), 1, "one review loop in the bug graph");
    assert_eq!((loops[0].from, loops[0].to), (review, fix.id));
    assert_eq!(loops[0].loop_limit, Some(fix.retry_limit));

    let graphs = &snapshot.projects[0].graphs;
    let edges: usize = graphs.iter().map(|entry| entry.edges.len()).sum();
    assert_eq!(edges, 14, "ten `next` and four review loops");
    for entry in graphs {
        assert_eq!(
            entry.graph.revision, 0,
            "`{}` is unedited",
            entry.graph.name
        );
        assert!(
            entry
                .edges
                .iter()
                .all(|edge| edge.graph_id == entry.graph.id),
            "`{}` carries only its own edges",
            entry.graph.name
        );
    }
}

/// The editor's one write lands whole and the reply carries the body as stored beside the catalogue
/// re-read: the renamed phase, the new edge, and the revision moved by one (MOD-137 D10, D12,
/// MOD-141 D13).
#[tokio::test]
async fn replace_graph_round_trips_through_the_catalogue() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let entry = graph_entry(&before, ids::GRAPH_VULKAN_ANA);
    let verdict = phase_named(entry, "verdict").id;
    let research = phase_named(entry, "research").id;

    let (outcome, snapshot) = replaced(serve(&backend, &rename_verdict_request(entry)).await);

    let after = graph_entry(&snapshot, ids::GRAPH_VULKAN_ANA);
    let CasOutcome::Applied(body) = outcome else {
        panic!("a fresh revision applies: {outcome:?}");
    };
    assert_eq!(body.graph.revision, 1);
    assert_eq!(*body, *after, "the reply's body is the one stored");
    assert_eq!(after.graph.revision, 1);
    let names: Vec<&str> = after.nodes.iter().map(|n| n.phase.name.as_str()).collect();
    assert_eq!(names, ["research", "decide"]);
    assert_eq!(
        phase_named(after, "decide").id,
        verdict,
        "a kept node keeps its id"
    );
    let asks: Vec<&StepGraphEdge> = after
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::AsksYou)
        .collect();
    assert_eq!(asks.len(), 1);
    assert_eq!((asks[0].from, asks[0].to), (verdict, research));
    assert_eq!(asks[0].loop_limit, Some(1));
    assert_eq!(after.edges.len(), 2, "the seeded `next` survives");
}

/// MOD-137 R1b (review C-M2): the catalogue carries each graph's whole body, so the editor's
/// `ReplaceGraph` built from an entry keeps the candidates and parts it did not touch rather than
/// wiping them.
#[tokio::test]
async fn replace_graph_from_the_catalogue_keeps_candidates_and_parts() {
    let backend = demo();
    let writer = backend.writer().expect("a memory backend writes");
    let seeded = demo_catalogue(&backend).await;
    let entry = graph_entry(&seeded, ids::GRAPH_VULKAN_ANA);
    let research = phase_named(entry, "research").id;
    let verdict = phase_named(entry, "verdict").id;
    let candidate = PhaseAgent {
        phase_id: research,
        position: 0,
        agent_id: ids::AGENT_CLAUDE,
        model: "sonnet".to_owned(),
    };
    writer
        .create_phase_agents(research, std::slice::from_ref(&candidate))
        .await
        .expect("research takes a candidate");
    let part = PhasePart {
        phase_id: verdict,
        position: 0,
        key: "api".to_owned(),
        title: "The API".to_owned(),
        brief: String::new(),
        owned_paths: vec!["src/api/**".to_owned()],
        acceptance: None,
        agent_id: None,
        model: None,
        persona_id: None,
    };
    let mut divided = writer
        .graph_body(ids::GRAPH_VULKAN_ANA)
        .await
        .expect("a memory read")
        .expect("the analysis graph is there");
    for node in &mut divided.nodes {
        if node.phase.id == verdict {
            node.phase.split = Split::Divide;
            node.parts = vec![part.clone()];
        }
    }
    let revision = divided.graph.revision;
    let outcome = writer
        .replace_graph(ids::GRAPH_VULKAN_ANA, revision, divided)
        .await
        .expect("verdict divides into one part");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");

    // The editor opens the graph from the catalogue and renames `verdict`.
    let opened = demo_catalogue(&backend).await;
    let (_, snapshot) = replaced(
        serve(
            &backend,
            &rename_verdict_request(graph_entry(&opened, ids::GRAPH_VULKAN_ANA)),
        )
        .await,
    );

    let after = graph_entry(&snapshot, ids::GRAPH_VULKAN_ANA);
    assert_eq!(after.graph.revision, 3, "candidates 1, divide 2, rename 3");
    assert_eq!(phase_named(after, "decide").id, verdict);
    let stored = writer
        .graph_body(ids::GRAPH_VULKAN_ANA)
        .await
        .expect("a memory read")
        .expect("the analysis graph is there");
    let node = |id: PhaseId| {
        stored
            .nodes
            .iter()
            .find(|node| node.phase.id == id)
            .expect("the node is kept")
    };
    assert_eq!(
        node(research).agents,
        [candidate],
        "research keeps its candidate"
    );
    assert_eq!(node(verdict).parts, [part], "and the renamed node its part");
}

/// The same request twice: the second carries a spent revision and answers `GraphReplaced` with
/// `Stale` and the body as it is now, beside the catalogue as the first left it (D5, D8, MOD-141
/// D13).
#[tokio::test]
async fn a_spent_revision_answers_graph_replaced_stale() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let request = rename_verdict_request(graph_entry(&before, ids::GRAPH_VULKAN_ANA));

    let (applied, first) = replaced(serve(&backend, &request).await);
    assert!(matches!(applied, CasOutcome::Applied(_)), "{applied:?}");
    let reply = serve(&backend, &request).await;

    let StoreReply::GraphReplaced {
        outcome: CasOutcome::Stale(current),
        catalogue: Some(snapshot),
    } = reply
    else {
        panic!("a spent revision answers stale: {reply:?}");
    };
    assert_eq!(
        current.graph.revision, 1,
        "the body as the first write left it"
    );
    assert_eq!(*snapshot, first, "the refused write changed nothing");
    assert_eq!(
        graph_entry(&snapshot, ids::GRAPH_VULKAN_ANA).graph.revision,
        1
    );
}

/// A store refusal of the body answers `Failed` by the request's own name with the seam's
/// sentence (MOD-137 §1.5): here a palette node that keeps an edge.
#[tokio::test]
async fn a_refused_replace_graph_answers_failed_by_name() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let entry = graph_entry(&before, ids::GRAPH_VULKAN_ANA);
    let mut body = body_of(entry);
    let research = phase_named(entry, "research").id;
    for node in &mut body.nodes {
        if node.phase.id == research {
            node.phase.palette = true;
        }
    }
    let edge = body.edges[0].id;

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::ReplaceGraph {
                scope: vulkan_scope(),
                graph: entry.graph.id,
                expected_revision: entry.graph.revision,
                body: Box::new(body),
            },
        )
        .await,
    );

    assert_eq!(request, "replace_graph");
    assert!(
        message.contains(&palette_phase_has_edges("research", edge)),
        "the sentence names the palette node and its edge: {message}"
    );
    assert_eq!(
        graph_entry(&demo_catalogue(&backend).await, ids::GRAPH_VULKAN_ANA)
            .graph
            .revision,
        0,
        "the refused write bumped nothing"
    );
}

/// A phase deleted goes with its edges, the graph's revision moves, and the reply is the catalogue
/// re-read (MOD-137 D11, D12).
#[tokio::test]
async fn delete_phase_rereads_the_catalogue() {
    let backend = demo();
    let before = demo_catalogue(&backend).await;
    let verdict = phase_named(graph_entry(&before, ids::GRAPH_VULKAN_ANA), "verdict").id;

    let snapshot = catalogue(
        serve(
            &backend,
            &StoreRequest::DeletePhase {
                scope: vulkan_scope(),
                phase: verdict,
            },
        )
        .await,
    );

    let after = graph_entry(&snapshot, ids::GRAPH_VULKAN_ANA);
    let names: Vec<&str> = after.nodes.iter().map(|n| n.phase.name.as_str()).collect();
    assert_eq!(names, ["research"]);
    assert!(after.edges.is_empty(), "the phase's edge went with it");
    assert_eq!(after.graph.revision, 1);
}

/// MOD-141 D13: `GraphBody` reads one graph by id whatever its scope, the editor's open-by-id
/// (the Toolbox hook): a project graph from the seed, then a workspace and a library graph made
/// here; an id no graph has answers `None`.
#[tokio::test]
async fn graph_body_reads_one_graph_of_each_scope() {
    let backend = demo();
    let writer = backend.writer().expect("a memory backend writes");
    let workspace = StepGraphId::new();
    let library = StepGraphId::new();
    for (id, scope, name) in [
        (
            workspace,
            GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
            "ws-flow",
        ),
        (library, GraphScope::Library, "lib-flow"),
    ] {
        writer
            .create_step_graph(NewStepGraph {
                id,
                scope,
                name: name.to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("the graph is created");
    }

    for (id, scope) in [
        (
            ids::GRAPH_VULKAN_ANA,
            GraphScope::Project(ids::PROJECT_VULKAN),
        ),
        (workspace, GraphScope::Workspace(ids::WORKSPACE_GRAPHICS)),
        (library, GraphScope::Library),
    ] {
        let reply = serve(&backend, &StoreRequest::GraphBody(id)).await;
        let StoreReply::GraphBody(Some(body)) = reply else {
            panic!("graph {id} answers its body: {reply:?}");
        };
        assert_eq!(body.graph.id, id);
        assert_eq!(body.graph.scope, scope);
    }

    let reply = serve(&backend, &StoreRequest::GraphBody(StepGraphId::new())).await;
    assert!(
        matches!(reply, StoreReply::GraphBody(None)),
        "an unknown id answers none: {reply:?}"
    );
}

/// MOD-141 D13: a library graph is written through the same `ReplaceGraph` as a project one, its
/// body read by `GraphBody`; the reply's body is the library graph as stored. The scope's catalogue
/// does not list it, and need not: the editor draws from the body.
#[tokio::test]
async fn replace_graph_on_a_library_graph_answers_its_body() {
    let backend = demo();
    let writer = backend.writer().expect("a memory backend writes");
    let library = StepGraphId::new();
    writer
        .create_step_graph(NewStepGraph {
            id: library,
            scope: GraphScope::Library,
            name: "lib-flow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("the library graph is created");
    let reply = serve(&backend, &StoreRequest::GraphBody(library)).await;
    let StoreReply::GraphBody(Some(mut body)) = reply else {
        panic!("the library graph answers its body: {reply:?}");
    };
    body.nodes.push(NodeBody {
        phase: phase_row(
            PhaseId::new(),
            library,
            0,
            &PhaseSeed {
                name: "research",
                input_kinds: &[],
                gate_hard: false,
            },
            Utc::now(),
        ),
        agents: Vec::new(),
        parts: Vec::new(),
    });

    let (outcome, snapshot) = replaced(
        serve(
            &backend,
            &StoreRequest::ReplaceGraph {
                scope: vulkan_scope(),
                graph: library,
                expected_revision: body.graph.revision,
                body,
            },
        )
        .await,
    );

    let CasOutcome::Applied(stored) = outcome else {
        panic!("a fresh revision applies: {outcome:?}");
    };
    assert_eq!(stored.graph.scope, GraphScope::Library);
    assert_eq!(stored.graph.revision, 1);
    let names: Vec<&str> = stored.nodes.iter().map(|n| n.phase.name.as_str()).collect();
    assert_eq!(names, ["research"]);
    assert!(
        snapshot.projects[0].graph(library).is_none(),
        "the project's catalogue does not list a library graph"
    );
}

/// `GraphEditorSettings`' answer (MOD-141 M2 D6), or a panic naming what came back instead.
#[track_caller]
fn editor_settings(reply: StoreReply) -> EditorSettings {
    match reply {
        StoreReply::GraphEditorSettings(settings) => *settings,
        other => panic!("expected the editor's settings: {other:?}"),
    }
}

/// MOD-141 M2 D6: with no `app_setting` row the editor reads the code defaults resolve freezes,
/// and the compete switch is off.
#[tokio::test]
async fn graph_editor_settings_answers_the_code_defaults() {
    let settings = editor_settings(serve(&demo(), &StoreRequest::GraphEditorSettings).await);

    assert_eq!(
        settings.bounds,
        RunBounds {
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: 4,
            max_plan_revisions: 3,
            max_child_runs: 8,
            runtime_changes: RuntimeChanges::Ask,
        }
    );
    assert!(!settings.compete, "compete is off until a row turns it on");
}

/// MOD-141 M2 D6: each of the six bounds is read from its own `app_setting` row, the same rows
/// resolve freezes, so the header can never show a limit a run would not use.
#[tokio::test]
async fn graph_editor_settings_reads_every_bound() {
    let store = MemStore::demo();
    for (key, value) in [
        ("max_fan_out", json!(2)),
        ("max_agents_per_run", json!(5)),
        ("max_parallel_sessions", json!(7)),
        ("max_plan_revisions", json!(1)),
        ("max_child_runs", json!(3)),
        ("runtime_changes", json!("off")),
    ] {
        store.set_app_setting(key, value);
    }

    let settings =
        editor_settings(serve(&Backend::memory(store), &StoreRequest::GraphEditorSettings).await);

    assert_eq!(
        settings.bounds,
        RunBounds {
            max_fan_out: 2,
            max_agents_per_run: 5,
            max_parallel_sessions: 7,
            max_plan_revisions: 1,
            max_child_runs: 3,
            runtime_changes: RuntimeChanges::Off,
        }
    );
    assert!(!settings.compete, "no bound turns the switch on");
}

/// MOD-141 M2 D6: the compete switch is the `App` rung's `compete_fan_out`, written through the
/// prompt section's own `SetSetting`: on, then off again over the row's token.
#[tokio::test]
async fn graph_editor_settings_reads_the_compete_switch() {
    let backend = demo();
    let set = |value: bool, expected| StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key: SettingKey::CompeteFanOut,
        value: json!(value),
        expected,
    };

    let StoreReply::PromptSettings(applied) = serve(&backend, &set(true, None)).await else {
        panic!("the switch is set on");
    };
    assert!(
        editor_settings(serve(&backend, &StoreRequest::GraphEditorSettings).await).compete,
        "the switch on offers compete"
    );

    let token = applied
        .app_entry(SettingKey::CompeteFanOut)
        .and_then(|entry| entry.updated_at)
        .expect("an applied write leaves the row a token");
    let reply = serve(&backend, &set(false, Some(token))).await;
    assert!(
        matches!(reply, StoreReply::PromptSettings(..)),
        "the switch is set off: {reply:?}"
    );
    assert!(
        !editor_settings(serve(&backend, &StoreRequest::GraphEditorSettings).await).compete,
        "the switch off hides compete"
    );
}
