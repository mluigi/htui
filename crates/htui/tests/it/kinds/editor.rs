//! The `editor` topic of `kinds`.

use super::*;

/// While an editor is open every printable key is text, `l` included, so the tab's own section
/// cycle is off for as long as something is being typed (M3 D2).
#[tokio::test]
async fn l_is_a_letter_while_editing() {
    let (bench, mut section, _) = bench_with_demo().await;

    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert!(section.captures_input(), "an open editor takes every key");

    assert_eq!(bench.key(&mut section, "l"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "prefix").as_deref(),
        Some("l"),
        "`l` went into the field, not to the strip: {frame}"
    );
    assert!(bench.drained().is_empty(), "typing asks the store nothing");
}

/// `n` on a kind row opens a new kind for that kind's project, prefilled with the first graph and
/// the position after the last one (B-7, B-8), and `Enter` sends exactly one create (D5).
#[tokio::test]
async fn n_on_a_kind_opens_the_kind_editor_and_enter_creates() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");

    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "DOC");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "docs");
    // description, then the prefilled `graph` and `position`.
    bench.key(&mut section, "tab");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::CreateKind {
            scope,
            project,
            prefix,
            name,
            description,
            graph,
            position,
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` creates once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await, "every write carries the scope");
    assert_eq!(*project, ids::PROJECT_VULKAN);
    assert_eq!(prefix, "DOC");
    assert_eq!(name, "docs");
    assert_eq!(description, "");
    assert_eq!(*graph, ids::GRAPH_VULKAN_ANA, "the first graph by name");
    assert_eq!(*position, 5, "after the five seeded kinds");

    // One write of a kind at a time: the staleness index would drop the first reply.
    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100)
            .contains(&"still adding the kind \u{2014} wait for the store's answer".to_owned()),
        "a second Enter says why it did nothing, in words"
    );
    assert!(
        !error_text(&bench, &section, 100)
            .iter()
            .any(|text| text.contains("create_kind")),
        "no request name is printed (MOD-115 M3)"
    );
}

/// A required field that is empty is refused here, before the store is asked anything.
#[tokio::test]
async fn a_required_field_is_refused_before_any_request() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "n");

    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).contains(&"`prefix` is required".to_owned()),
        "the refusal names the field"
    );
}

/// The kind editor's `graph` field is a graph **name**, resolved among the project's graphs at
/// submit; a name that matches none is refused rather than guessed at (B-7).
#[tokio::test]
async fn an_unknown_graph_name_is_refused() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "DOC");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "docs");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "tab");
    // `graph`: clear the prefill, then a name no graph carries.
    for _ in 0.."analysis".len() {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "nope");

    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100)
            .contains(&"`graph` names no graph this project can use".to_owned()),
        "the refusal says what could not be resolved"
    );
}

/// MOD-138 D12: the kind editor's `graph` field resolves a library graph's name too (after the
/// project's own), the store takes it, and the kind's line names it with its scope.
#[tokio::test]
async fn a_kind_can_take_a_library_graph() {
    let store = MemStore::demo();
    let library = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Library,
            name: "libflow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("a library graph");
    let backend = Backend::memory(store);
    let snapshot = demo_catalogue(&backend).await;
    assert_eq!(
        snapshot.projects[0]
            .shared
            .iter()
            .map(|graph| graph.id)
            .collect::<Vec<_>>(),
        vec![library.id],
        "the catalogue carries the graphs the project may use beside its own"
    );

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "DOC");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "docs");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "tab");
    for _ in 0.."analysis".len() {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "libflow");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [request @ Action::Store(StoreRequest::CreateKind { graph, .. })] = asked.as_slice() else {
        panic!("`Enter` creates once: {asked:?}");
    };
    assert_eq!(*graph, library.id, "the library graph, by name");
    let Action::Store(request) = request else {
        unreachable!("matched above")
    };
    let reread = catalogue(serve(&backend, request).await);
    let created = reread.projects[0]
        .kinds
        .iter()
        .find(|kind| kind.prefix == "DOC")
        .expect("the kind landed");
    assert_eq!(created.default_graph_id, library.id);

    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(reread)));
    let _ = bench.drained();
    let frame = bench.render_section(&section, 100);
    assert!(
        frame
            .lines()
            .any(|line| line.trim() == "DOC  docs \u{b7} graph libflow \u{b7} library"),
        "the kind's line names the library graph: {frame}"
    );

    // `g` on that kind: the library graph is not this section's to edit, and is not "missing".
    let row = frame
        .lines()
        .position(|line| line.trim().starts_with("DOC  docs"))
        .expect("the kind's row");
    for _ in 0..row {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "g");
    assert!(bench.drained().is_empty(), "no editor, no request");
    assert!(
        error_text(&bench, &section, 100)
            .contains(&"graph libflow \u{b7} library is not edited here".to_owned()),
        "the refusal names the shared graph: {}",
        bench.render_section(&section, 100)
    );
}

/// MOD-138 D12: a graph name is unique within one scope only, so the project may own a graph
/// named like the library graph its kind is on. The `graph` field then reads `libflow · library`,
/// an untouched `e` + `Enter` keeps the library graph rather than switching the kind to the
/// project's own, and the bare name still picks the project's graph first.
#[tokio::test]
async fn an_untouched_kind_edit_keeps_a_shared_graph_the_project_shadows_by_name() {
    let store = MemStore::demo();
    let library = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Library,
            name: "libflow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("a library graph");
    store
        .create_item_kind(htui_core::model::NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_VULKAN,
            prefix: "DOC".to_owned(),
            name: "docs".to_owned(),
            description: String::new(),
            default_graph_id: library.id,
            position: 99,
        })
        .await
        .expect("a kind on the library graph");
    let own = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_VULKAN),
            name: "libflow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("the project's own graph of the same name");
    let backend = Backend::memory(store);
    let snapshot = demo_catalogue(&backend).await;

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();
    let frame = bench.render_section(&section, 100);
    let row = frame
        .lines()
        .position(|line| line.trim() == "DOC  docs \u{b7} graph libflow \u{b7} library")
        .unwrap_or_else(|| panic!("the kind's row names the library graph: {frame}"));
    let edit = |section: &mut KindsSection| {
        for _ in 0..row {
            bench.key(section, "j");
        }
        bench.key(section, "e");
    };

    edit(&mut section);
    let open = bench.render_section(&section, 100);
    assert!(
        open.lines()
            .any(|line| line.trim() == "graph         libflow \u{b7} library"),
        "the graph field names the scope: {open}"
    );
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateKind { patch, .. })] = asked.as_slice() else {
        panic!("`Enter` updates once: {asked:?}");
    };
    assert_eq!(
        patch.default_graph_id,
        Some(library.id),
        "an untouched field keeps the library graph"
    );

    // Typing the bare name over the field picks the project's own graph.
    let mut section = KindsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(demo_catalogue(&backend).await)),
    );
    let _ = bench.drained();
    edit(&mut section);
    for _ in 0..3 {
        bench.key(&mut section, "tab");
    }
    for _ in 0.."libflow \u{b7} library".chars().count() {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "libflow");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateKind { patch, .. })] = asked.as_slice() else {
        panic!("`Enter` updates once: {asked:?}");
    };
    assert_eq!(
        patch.default_graph_id,
        Some(own.id),
        "the bare name is the project's own graph"
    );
}

/// MOD-138 D12: a kind keeps its workspace graph after the project leaves that workspace, and the
/// kind still resolves. `usable_graphs` no longer lists the graph, yet the catalogue carries its row
/// in `kept`, so the kind's line names it with its scope rather than `graph missing`, and the edit
/// form opens on that label. A rename sends the kept graph untouched, and it lands: a kind's graph
/// is checked against the usable-graphs rule only when an update changes it (A7).
#[tokio::test]
async fn a_kept_workspace_graph_reads_with_its_scope_not_as_missing() {
    let store = MemStore::demo();
    let shared = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
            name: "wsflow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("a workspace graph");
    store
        .create_item_kind(htui_core::model::NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_VULKAN,
            prefix: "DOC".to_owned(),
            name: "docs".to_owned(),
            description: String::new(),
            default_graph_id: shared.id,
            position: 99,
        })
        .await
        .expect("a kind on the workspace graph");
    store
        .remove_workspace_project(ids::WORKSPACE_GRAPHICS, ids::PROJECT_VULKAN)
        .await
        .expect("the project leaves the workspace");
    let backend = Backend::memory(store);
    let snapshot = demo_catalogue(&backend).await;
    let project = &snapshot.projects[0];
    assert!(
        !project.shared.iter().any(|graph| graph.id == shared.id),
        "the project may no longer pick it"
    );
    assert_eq!(
        project
            .kept
            .iter()
            .map(|graph| graph.id)
            .collect::<Vec<_>>(),
        vec![shared.id],
        "the catalogue carries the graph its kind kept"
    );

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();
    let frame = bench.render_section(&section, 100);
    let row = frame
        .lines()
        .position(|line| line.trim() == "DOC  docs \u{b7} graph wsflow \u{b7} workspace Graphics")
        .unwrap_or_else(|| panic!("the kind's line names the kept graph: {frame}"));
    assert!(
        !error_text(&bench, &section, 100).contains(&"graph missing".to_owned()),
        "a kept graph is not missing: {frame}"
    );

    for _ in 0..row {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "e");
    let open = bench.render_section(&section, 100);
    assert!(
        open.lines()
            .any(|line| line.trim() == "graph         wsflow \u{b7} workspace Graphics"),
        "the graph field names the kept graph: {open}"
    );
    bench.key(&mut section, "tab");
    for _ in 0.."docs".len() {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "guides");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(request @ StoreRequest::UpdateKind { patch, .. })] = asked.as_slice() else {
        panic!("`Enter` updates once: {asked:?}");
    };
    assert_eq!(
        patch.default_graph_id,
        Some(shared.id),
        "an untouched field keeps the kept graph"
    );
    assert_eq!(patch.name.as_deref(), Some("guides"), "the rename");
    let reread = catalogue(serve(&backend, request).await);
    let renamed = reread.projects[0]
        .kinds
        .iter()
        .find(|kind| kind.prefix == "DOC")
        .expect("the kind is still there");
    assert_eq!(renamed.name, "guides", "the rename lands");
    assert_eq!(
        renamed.default_graph_id, shared.id,
        "an unchanged graph is not re-checked, so the kind keeps it"
    );
}

/// The demo's Vulkan project joins Platform too, so it may use both workspaces' graphs, and each
/// workspace in `workspaces` gets a graph named `flow`. Answers their ids in that order.
async fn flows_in(store: &MemStore, workspaces: &[WorkspaceId]) -> Vec<StepGraphId> {
    store
        .upsert_workspace_project(&htui_core::model::WorkspaceProject {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: ids::PROJECT_VULKAN,
            position: 9,
        })
        .await
        .expect("vulkan joins platform");
    let mut flows = Vec::new();
    for workspace in workspaces {
        let graph = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: GraphScope::Workspace(*workspace),
                name: "flow".to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("a workspace graph");
        flows.push(graph.id);
    }
    flows
}

/// MOD-141 M3 D1 (M-1): a kind on a workspace graph names that graph's workspace on its line, and
/// its edit form opens on the same label.
#[tokio::test]
async fn a_kind_line_names_its_workspace() {
    let store = MemStore::demo();
    let flows = flows_in(&store, &[ids::WORKSPACE_PLATFORM]).await;
    store
        .create_item_kind(htui_core::model::NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_VULKAN,
            prefix: "DOC".to_owned(),
            name: "docs".to_owned(),
            description: String::new(),
            default_graph_id: flows[0],
            position: 99,
        })
        .await
        .expect("a kind on the workspace graph");
    let backend = Backend::memory(store);

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(demo_catalogue(&backend).await)),
    );
    let _ = bench.drained();
    let frame = bench.render_section(&section, 100);
    let row = frame
        .lines()
        .position(|line| line.trim() == "DOC  docs \u{b7} graph flow \u{b7} workspace Platform")
        .unwrap_or_else(|| panic!("the kind's line names the workspace: {frame}"));

    for _ in 0..row {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "e");
    let open = bench.render_section(&section, 100);
    assert!(
        open.lines()
            .any(|line| line.trim() == "graph         flow \u{b7} workspace Platform"),
        "the graph field names the workspace: {open}"
    );
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateKind { patch, .. })] = asked.as_slice() else {
        panic!("`Enter` updates once: {asked:?}");
    };
    assert_eq!(
        patch.default_graph_id,
        Some(flows[0]),
        "an untouched field keeps the graph"
    );
}

/// MOD-141 M3 D3 (M-2): a typed bare name two workspaces' graphs share is refused, and the refusal
/// lists the qualified labels; pasting one of them resolves to that graph.
#[tokio::test]
async fn an_ambiguous_graph_name_is_refused_with_both_labels() {
    let store = MemStore::demo();
    let flows = flows_in(&store, &[ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS]).await;
    let backend = Backend::memory(store);
    let snapshot = demo_catalogue(&backend).await;
    let project = &snapshot.projects[0];
    let labels: Vec<String> = project
        .shared
        .iter()
        .filter(|graph| graph.name == "flow")
        .map(|graph| project.label(graph))
        .collect();
    let mut sorted = labels.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            "flow \u{b7} workspace Graphics",
            "flow \u{b7} workspace Platform"
        ]
    );

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "DOC");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "docs");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "tab");
    for _ in 0.."analysis".len() {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "flow");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "nothing is guessed");
    let sentence = format!(
        "\"flow\" names 2 graphs; type one of: {}, {}",
        labels[0], labels[1]
    );
    assert!(
        error_text(&bench, &section, 100).contains(&sentence),
        "the refusal lists both labels: {}",
        bench.render_section(&section, 100)
    );

    for _ in 0.."flow".len() {
        bench.key(&mut section, "backspace");
    }
    bench.paste(&mut section, "flow \u{b7} workspace Graphics");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::CreateKind { graph, .. })] = asked.as_slice() else {
        panic!("`Enter` creates once: {asked:?}");
    };
    assert_eq!(*graph, flows[1], "the qualified label is Graphics' flow");
}

/// `e` on a kind sends the whole patch against the row's token, changed columns or not (B-5): one
/// habit across both sections, and compare-and-set is what makes it safe.
#[tokio::test]
async fn e_on_a_kind_then_enter_sends_the_whole_patch_with_the_token() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    let stored = snapshot.projects[0]
        .kinds
        .iter()
        .find(|k| k.id == ids::KIND_VULKAN_ANA)
        .expect("the ANA kind")
        .clone();
    bench.key(&mut section, "j");

    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    bench.key(&mut section, "space");
    type_at(&bench, &mut section, "2");
    bench.key(&mut section, "enter");

    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::UpdateKind {
            id,
            expected,
            patch,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` edits once: {asked:?}");
    };
    assert_eq!(*id, ids::KIND_VULKAN_ANA);
    assert_eq!(*expected, stored.updated_at, "the row's own token (D8)");
    assert_eq!(patch.prefix.as_deref(), Some("ANA"));
    assert_eq!(patch.name.as_deref(), Some("analysis 2"));
    assert_eq!(
        patch.description.as_deref(),
        Some(stored.description.as_str()),
        "an untouched column still goes out, prefilled (B-5)"
    );
    assert_eq!(patch.default_graph_id, Some(ids::GRAPH_VULKAN_ANA));
    assert_eq!(patch.position, Some(0));
}

/// D19: `g` reaches the owning graph's editor from a kind row and from a phase row, because a graph
/// every kind points at has no `Graph` row of its own — without this key the five seeded graphs
/// would have no editable name or description at all (H-6).
#[tokio::test]
async fn g_opens_the_owning_graphs_editor_from_a_kind_and_from_a_phase() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    let graph = snapshot.projects[0]
        .graph(ids::GRAPH_VULKAN_ANA)
        .expect("the analysis graph")
        .graph
        .clone();

    // On the kind row.
    bench.key(&mut section, "j");
    bench.key(&mut section, "g");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "name").as_deref(),
        Some("analysis"),
        "{frame}"
    );
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::UpdateGraph {
            id,
            expected,
            patch,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`g` opens the editor `e` opens on a graph row: {asked:?}");
    };
    assert_eq!(*id, ids::GRAPH_VULKAN_ANA);
    assert_eq!(*expected, graph.updated_at);
    assert_eq!(patch.name.as_deref(), Some("analysis"));

    // And on a phase row, where it means the graph the phase belongs to.
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "g");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateGraph { id, .. })] = asked.as_slice() else {
        panic!("a phase row's `g` is its graph: {asked:?}");
    };
    assert_eq!(*id, ids::GRAPH_VULKAN_ANA);
}

/// `N` opens a graph for the row's project, and a project row is read-only here: the hierarchy
/// section owns projects, this one owns what is inside them (B-13).
#[tokio::test]
async fn n_upper_creates_a_graph_and_a_project_row_points_at_hierarchy() {
    let (bench, mut section, _) = bench_with_demo().await;

    bench.key(&mut section, "e");
    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).contains(&"projects are edited in Hierarchy".to_owned()),
        "a project row says where it is edited"
    );

    bench.key(&mut section, "N");
    type_at(&bench, &mut section, "docs");
    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::CreateGraph {
            project,
            name,
            description,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`N` creates a graph once: {asked:?}");
    };
    assert_eq!(*project, ids::PROJECT_VULKAN);
    assert_eq!(name, "docs");
    assert_eq!(description, "");
}

/// A compare-and-set miss keeps the editor and its text, moves the token to the row as it is now,
/// and waits for a second `Enter` (D8, PRD D8): retyping is the cost the PRD said not to pay.
#[tokio::test]
async fn a_stale_reply_keeps_the_text_and_retakes_the_token() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with_demo().await;
    let opened = snapshot.projects[0]
        .kinds
        .iter()
        .find(|k| k.id == ids::KIND_VULKAN_ANA)
        .expect("the ANA kind")
        .clone();

    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    // Someone else wrote to the row this editor opened on.
    let current = catalogue(
        serve(
            &backend,
            &StoreRequest::UpdateKind {
                scope: vulkan_scope(),
                id: ids::KIND_VULKAN_ANA,
                expected: opened.updated_at,
                patch: ItemKindPatch {
                    name: Some("analysis, renamed".to_owned()),
                    ..ItemKindPatch::default()
                },
            },
        )
        .await,
    );
    bench.reply(
        &mut section,
        &StoreReply::CatalogueStale(Box::new(current.clone())),
    );

    insta::assert_snapshot!("stale", bench.render_section(&section, 100));
    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged
            .iter()
            .any(|line| line.starts_with("changed elsewhere since you opened it")),
        "the miss is reported in `theme.error`: {flagged:?}"
    );

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::UpdateKind {
            expected, patch, ..
        }),
    ] = asked.as_slice()
    else {
        panic!("`Enter` retries by hand, once: {asked:?}");
    };
    let reloaded = current.projects[0]
        .kinds
        .iter()
        .find(|k| k.id == ids::KIND_VULKAN_ANA)
        .expect("the ANA kind")
        .updated_at;
    assert_eq!(
        *expected, reloaded,
        "the retry carries the reloaded row's token, not the one the editor opened on"
    );
    assert_eq!(
        patch.name.as_deref(),
        Some("analysisx"),
        "and the text that was typed survived the reload"
    );
}

/// The same miss with the row gone: there is nothing to retry against, so the editor closes and
/// says why.
#[tokio::test]
async fn a_stale_reply_with_the_row_gone_closes_the_editor() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut without = snapshot.clone();
    without.projects[0]
        .kinds
        .retain(|k| k.id != ids::KIND_VULKAN_ANA);
    bench.reply(&mut section, &StoreReply::CatalogueStale(Box::new(without)));

    assert!(!section.captures_input(), "the editor is gone");
    assert!(
        error_text(&bench, &section, 100)
            .contains(&"deleted elsewhere \u{2014} the editor was closed".to_owned()),
        "and it says why"
    );
}

/// A miss that outlives the editor it was raised from says what the ordinary sentence cannot.
///
/// `Enter retries against the current row` names a row that is not on screen: the editor went with
/// the scope change (B-12), or a `Catalogue` that answered something else was taken for this
/// write's reply and closed it (H-9). Either way the write did **not** apply, and the notice is the
/// only thing that can say so and say how to get back to it.
#[tokio::test]
async fn a_stale_reply_with_no_editor_open_says_nothing_was_written() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    // The workspace changed under the write: the editor and its token went with it.
    section.on_scope_change(&nil_scope());
    assert!(!section.captures_input(), "nothing is being typed into");

    bench.reply(
        &mut section,
        &StoreReply::CatalogueStale(Box::new(snapshot.clone())),
    );

    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.iter().any(|line| line
            == "changed elsewhere; nothing was written \u{2014} reopen the editor and retry"),
        "the miss says the write did not apply, and how to resume: {flagged:?}"
    );
}

/// MOD-141 D13: `ReplaceGraph`'s own reply redraws the tree the way `Catalogue` did, and its
/// `Stale` twin with no editor open says nothing was written, as `CatalogueStale` did.
#[tokio::test]
async fn a_graph_replaced_reply_redraws_the_tree_like_a_catalogue() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    assert!(!bench.render_section(&section, 100).contains("decide"));
    let mut renamed = snapshot.clone();
    let entry = renamed.projects[0]
        .graphs
        .iter_mut()
        .find(|entry| entry.graph.id == ids::GRAPH_VULKAN_ANA)
        .expect("the demo carries the analysis graph");
    for node in &mut entry.nodes {
        if node.phase.name == "verdict" {
            node.phase.name = "decide".to_owned();
        }
    }
    let body = Box::new(entry.clone());

    bench.reply(
        &mut section,
        &StoreReply::GraphReplaced {
            outcome: CasOutcome::Applied(body.clone()),
            catalogue: Some(Box::new(renamed.clone())),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("decide"), "the tree is the reply's: {frame}");
    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.is_empty(),
        "an applied write sets no notice: {flagged:?}"
    );

    bench.reply(
        &mut section,
        &StoreReply::GraphReplaced {
            outcome: CasOutcome::Stale(body),
            catalogue: Some(Box::new(renamed)),
        },
    );

    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.iter().any(|line| line
            == "changed elsewhere; nothing was written \u{2014} reopen the editor and retry"),
        "the miss says the write did not apply, and how to resume: {flagged:?}"
    );
}

/// A prefix change is a warning before it is a write (PRD D12, D10): the old keys and their counter
/// survive, and the next item minted under the kind spells the new one. Nothing is sent until that
/// sentence has been on screen.
#[tokio::test]
async fn a_prefix_change_asks_before_it_writes() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    for _ in 0..3 {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "AN");

    bench.key(&mut section, "enter");

    assert!(
        bench.drained().is_empty(),
        "the warning is read before the write"
    );
    assert!(section.captures_input(), "and it is modal while it is up");
    let frame = bench.render_section(&section, 100);
    assert!(
        bench
            .key_hint(&section)
            .contains("y write \u{b7} n/Esc back to the editor"),
        "the hint names both answers: {frame}"
    );
    assert!(
        error_text(&bench, &section, 100).contains(
            &"items keyed ANA-* keep their keys and their counter; the next item minted under this \
              kind is AN-1."
                .to_owned()
        ),
        "the warning states PRD D12's semantics, in `theme.error`: {frame}"
    );
    insta::assert_snapshot!("prefix_warn", frame);
}

/// `n` on the warning is a way back, not a cancel: the editor comes back with its text, and a
/// second `Enter` asks again (D10).
#[tokio::test]
async fn n_on_the_prefix_warning_returns_to_the_editor_with_its_text() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    for _ in 0..3 {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "AN");
    bench.key(&mut section, "enter");

    bench.key(&mut section, "n");

    let frame = bench.render_section(&section, 100);
    assert!(
        bench.key_hint(&section).contains("Tab/Shift+Tab field"),
        "the editor is back: {frame}"
    );
    assert_eq!(
        field_value(&frame, "prefix").as_deref(),
        Some("AN"),
        "with its text: {frame}"
    );
    assert!(bench.drained().is_empty());

    bench.key(&mut section, "enter");
    bench.key(&mut section, "y");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateKind { patch, .. })] = asked.as_slice() else {
        panic!("`y` writes once: {asked:?}");
    };
    assert_eq!(patch.prefix.as_deref(), Some("AN"));
}

/// `y` writes once, and the editor stays open until the reply so a compare-and-set miss can
/// re-take the token (D8, D10).
#[tokio::test]
async fn y_on_the_prefix_warning_writes_once() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    for _ in 0..3 {
        bench.key(&mut section, "backspace");
    }
    type_at(&bench, &mut section, "AN");
    bench.key(&mut section, "enter");
    assert!(
        bench.drained().is_empty(),
        "`Enter` only raised the warning"
    );

    bench.key(&mut section, "y");

    let asked = bench.drained();
    let [Action::Store(StoreRequest::UpdateKind { id, patch, .. })] = asked.as_slice() else {
        panic!("`y` is the only key that writes: {asked:?}");
    };
    assert_eq!(*id, ids::KIND_VULKAN_ANA);
    assert_eq!(patch.prefix.as_deref(), Some("AN"));
    assert!(section.captures_input(), "the editor is still open");

    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "one write of a kind at a time");
    assert!(
        error_text(&bench, &section, 100)
            .contains(&"still saving the kind \u{2014} wait for the store's answer".to_owned())
    );
}

/// MOD-141 D14: `n` on a graph or a phase row points at the graph editor, where steps are added,
/// naming the key in force; nothing is sent and no form opens.
#[tokio::test]
async fn n_on_a_graph_or_phase_points_at_the_graph_editor() {
    let (bench, mut section) = bench_with_unreferenced_analysis().await;
    for row in ["analysis \u{b7} graph, no kind", ". verdict "] {
        cursor_to(&bench, &mut section, row);
        bench.key(&mut section, "n");
        assert!(bench.drained().is_empty(), "{row}");
        assert!(!section.captures_input(), "{row}: no form opens");
        assert!(
            error_text(&bench, &section, 100).contains(
                &"steps are added and deleted in the graph editor: Enter opens it".to_owned()
            ),
            "{row}"
        );
        bench.key(&mut section, "esc");
    }
}
