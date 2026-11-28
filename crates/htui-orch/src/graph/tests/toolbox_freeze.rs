//! The `toolbox_freeze` topic of `tests`.
#![cfg(test)]

use super::*;

/// A stdio server called `name`, created through the store's writer.
async fn mcp_server(store: &MemStore, name: &str) -> McpServer {
    store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: name.to_owned(),
            description: format!("the {name} server"),
            transport: McpTransport::Stdio,
            command: format!("mcp-{name}"),
            args: vec!["--serve".to_owned()],
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: vec!["read".to_owned()],
            deny: vec!["write".to_owned()],
            created_by: ids::USER,
        })
        .await
        .expect("the server is legal")
}

/// `resolve` of `FEAT-1` for `workspace`.
async fn resolve_feat_in(
    store: &MemStore,
    source: &TestSource<'_>,
    workspace: Option<htui_core::model::WorkspaceId>,
) -> std::result::Result<Resolved, ResolveError> {
    let item = feat_1(store).await;
    resolve(
        store,
        source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        workspace,
    )
    .await
}

/// The servers `node` picked, as `(name, level, active)`, through the snapshot's own list.
fn picked(snapshot: &GraphSnapshot, node: &str) -> Vec<(String, BindingLevel, bool)> {
    let toolbox = snapshot.toolbox.as_ref();
    snapshot
        .phases
        .iter()
        .find(|phase| phase.name == node)
        .unwrap_or_else(|| panic!("the snapshot has node `{node}`"))
        .mcp
        .iter()
        .map(|pick| {
            let server = &toolbox.expect("a pick needs a toolbox").servers[pick.server];
            (server.name.clone(), pick.level, pick.active)
        })
        .collect()
}

/// D6: every row resolves its own set; the project's `docs` reaches all of them, the global
/// `web` is hidden by the project's `off` and stays in the row inactive; the list is deduped
/// and ordered by name.
#[tokio::test]
async fn the_frozen_set_holds_the_resolved_servers_per_phase_row() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    let web = mcp_server(&store, "web").await;
    attach_mcp(&store, BindingKey::global(web.id), Activation::Always).await;
    attach_mcp(
        &store,
        BindingKey::project(web.id, ids::PROJECT_HTUI),
        Activation::Off,
    )
    .await;
    attach_mcp(
        &store,
        BindingKey::project(docs.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;

    let toolbox = snapshot.toolbox.as_ref().expect("a server was resolved");
    assert_eq!(
        toolbox
            .servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        ["docs", "web"],
        "each server once, ordered by name bytes"
    );
    assert_eq!(toolbox.servers[0], SnapshotMcpServer::from(&docs));
    assert!(snapshot.phases.len() > 1, "the graph has several rows");
    for phase in &snapshot.phases {
        assert_eq!(
            picked(&snapshot, &phase.name),
            [
                ("docs".to_owned(), BindingLevel::Project, true),
                ("web".to_owned(), BindingLevel::Project, false),
            ],
            "row `{}`: the project level wins whole, `off` kept inactive",
            phase.name
        );
    }
}

/// D6: a judge is no node: it sees the judged phase's picks, which are on that phase's row.
#[tokio::test]
async fn a_judge_sees_the_judged_phases_picks() {
    let store = store_with(|data| {
        for row in &mut data.phases {
            if row.graph_id == ids::GRAPH_HTUI_FEAT && row.name == "implement" {
                row.fan_out = 2;
                row.split = Split::Compete;
            }
        }
    });
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::phase(docs.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
        Activation::Always,
    )
    .await;

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the judged feature graph resolves")
        .snapshot;

    let judged = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the judged phase");
    assert!(judged.judge.is_some(), "the phase carries its judge");
    assert_eq!(
        picked(&snapshot, "implement"),
        [("docs".to_owned(), BindingLevel::Phase, true)],
        "the judge reads the judged phase's row; it has none of its own"
    );
}

/// D6: a divided node expands to `<name>:plan` and `<name>`; both rows carry the node's picks.
#[tokio::test]
async fn planner_and_integrate_rows_of_a_divided_phase_get_picks() {
    let store = MemStore::demo();
    divide_feature(&store, None).await;
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::phase(docs.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
        Activation::Always,
    )
    .await;

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the divided feature graph resolves")
        .snapshot;

    let expected = [("docs".to_owned(), BindingLevel::Phase, true)];
    assert_eq!(picked(&snapshot, "implement:plan"), expected, "planner");
    assert_eq!(picked(&snapshot, "implement"), expected, "integrate");
    for phase in snapshot
        .phases
        .iter()
        .filter(|phase| !phase.name.starts_with("implement"))
    {
        assert!(phase.mcp.is_empty(), "`{}` binds nothing", phase.name);
    }
}

/// D6: the run's workspace is a parameter of the resolve, so a workspace attachment reaches a
/// run that has one and no run that has none.
#[tokio::test]
async fn a_run_with_a_workspace_freezes_the_workspace_level() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::workspace(docs.id, ids::WORKSPACE_PLATFORM),
        Activation::Always,
    )
    .await;
    let source = TestSource::claude(&store);

    let with = resolve_feat_in(&store, &source, Some(ids::WORKSPACE_PLATFORM))
        .await
        .expect("resolves")
        .snapshot;
    assert_eq!(
        picked(&with, "implement"),
        [("docs".to_owned(), BindingLevel::Workspace, true)]
    );

    let without = resolve_feat_in(&store, &source, None)
        .await
        .expect("resolves")
        .snapshot;
    assert_eq!(without.toolbox, None, "no workspace, no workspace level");
    assert!(without.phases.iter().all(|phase| phase.mcp.is_empty()));
}

/// D6: `resolve_or_refused`, what a v1 run's resume calls, reads no server and freezes none;
/// only `resolve` does.
#[tokio::test]
async fn resuming_a_run_does_not_refreeze() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::project(docs.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);

    let resolution = super::super::resolve_or_refused(
        &store,
        &source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
    )
    .await
    .expect("the feature graph resolves");
    let super::super::Resolution::Resolved(live) = resolution else {
        panic!("the seeded feature graph is not refused");
    };
    assert_eq!(live.snapshot.toolbox, None, "resume's read freezes nothing");
    assert_eq!(
        source.mcp_reads.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "and reads no server"
    );

    let frozen = resolve_feat(&store, &source)
        .await
        .expect("resolves")
        .snapshot;
    assert!(frozen.toolbox.is_some(), "resolve does");
    assert!(source.mcp_reads.load(std::sync::atomic::Ordering::SeqCst) > 0);
}

/// D6: a phase-level attachment reaches only its phase's row.
#[tokio::test]
async fn a_phase_attachment_reaches_only_its_phase() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::phase(docs.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
        Activation::Always,
    )
    .await;

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;

    assert_eq!(
        picked(&snapshot, "implement"),
        [("docs".to_owned(), BindingLevel::Phase, true)]
    );
    for phase in snapshot
        .phases
        .iter()
        .filter(|phase| phase.name != "implement")
    {
        assert!(phase.mcp.is_empty(), "`{}` binds nothing", phase.name);
    }
}

/// D6: a run with no server (and every snapshot written before M2) has no `toolbox` and no
/// `mcp` key anywhere; its JSON decodes to the same snapshot and freezes nothing.
#[tokio::test]
async fn a_snapshot_without_toolbox_decodes_and_freezes_nothing() {
    let store = MemStore::demo();
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;
    assert_eq!(snapshot.toolbox, None, "nothing bound, nothing frozen");

    let json = serde_json::to_value(&snapshot).expect("encodes");
    assert!(json.get("toolbox").is_none(), "{json}");
    assert!(
        json["phases"]
            .as_array()
            .expect("phases")
            .iter()
            .all(|phase| phase.get("mcp").is_none()),
        "a row with no pick has no `mcp` key"
    );
    let decoded: GraphSnapshot = serde_json::from_value(json).expect("decodes");
    assert_eq!(decoded, snapshot);
    assert_eq!(decoded.toolbox, None);
}

/// D6: the snapshot is the run's own copy: a server edited or deleted after the resolve does
/// not reach it.
#[tokio::test]
async fn a_later_edit_does_not_change_a_started_runs_set() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::project(docs.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;
    let source = TestSource::claude(&store);
    let frozen = resolve_feat(&store, &source)
        .await
        .expect("resolves")
        .snapshot;
    let bytes = serde_json::to_string(&frozen).expect("encodes");

    let outcome = store
        .update_mcp_server(
            docs.id,
            docs.updated_at,
            htui_core::model::McpServerPatch {
                command: Some("mcp-edited".to_owned()),
                ..htui_core::model::McpServerPatch::default()
            },
        )
        .await
        .expect("the edit is legal");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
    let edited = resolve_feat(&store, &source)
        .await
        .expect("resolves")
        .snapshot;
    assert_eq!(
        edited.toolbox.as_ref().expect("still bound").servers[0].command,
        "mcp-edited",
        "a run started now sees the edit"
    );
    assert_eq!(
        serde_json::to_string(&frozen).expect("encodes"),
        bytes,
        "the started run's copy does not"
    );
    assert_eq!(
        frozen.toolbox.as_ref().expect("bound").servers[0].command,
        "mcp-docs"
    );

    store
        .delete_mcp_server(docs.id)
        .await
        .expect("the server is there");
    let gone = resolve_feat(&store, &source)
        .await
        .expect("resolves")
        .snapshot;
    assert_eq!(gone.toolbox, None, "a run started now sees the delete");
    assert_eq!(serde_json::to_string(&frozen).expect("encodes"), bytes);
}

/// D6: a failed read of the set refuses the run start; it is no silently empty set.
#[tokio::test]
async fn a_failed_read_refuses_the_run_start() {
    let store = MemStore::demo();
    let source = TestSource {
        mcp_fails: true,
        ..TestSource::claude(&store)
    };
    let error = resolve_feat(&store, &source)
        .await
        .expect_err("the set cannot be read");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(
            "the servers could not be read".to_owned()
        ))
    );
}

/// D3, D6: the snapshot carries the names of secrets, in the `{"secret": name}` shape the
/// launch resolves by.
///
/// The freeze (`resolve`) is handed a store and a source and no secret provider, so it has no
/// value to leak and a sentinel here could not fail; the value side, a provider that holds one
/// for a name a bound server uses, is pinned through the whole engine by
/// `engine::tests::mcp_launch::the_frozen_set_names_the_secret_and_never_its_value`.
#[tokio::test]
async fn the_snapshot_keeps_secret_names_in_their_shape() {
    let store = MemStore::demo();
    let stdio = store
        .create_mcp_server(NewMcpServer {
            env: vec![
                (
                    "API_TOKEN".to_owned(),
                    EnvValue::Secret("BILLING_TOKEN".to_owned()),
                ),
                ("REGION".to_owned(), EnvValue::Literal("eu-west".to_owned())),
            ],
            ..new_server_of("billing")
        })
        .await
        .expect("legal");
    let http = store
        .create_mcp_server(NewMcpServer {
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            url: Some("https://mcp.example.test/v1".to_owned()),
            headers: vec![(
                "Authorization".to_owned(),
                EnvValue::Secret("GATEWAY_KEY".to_owned()),
            )],
            ..new_server_of("gateway")
        })
        .await
        .expect("legal");
    for server in [&stdio, &http] {
        attach_mcp(
            &store,
            BindingKey::project(server.id, ids::PROJECT_HTUI),
            Activation::Always,
        )
        .await;
    }

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;

    let json = serde_json::to_string(&snapshot).expect("encodes");
    let debug = format!("{snapshot:?}");
    for text in [&json, &debug] {
        assert!(text.contains("BILLING_TOKEN"), "the secret's name is kept");
        assert!(
            text.contains("GATEWAY_KEY"),
            "the header secret's name is kept"
        );
    }
    assert!(json.contains(r#"{"secret":"BILLING_TOKEN"}"#), "{json}");
}

/// A stdio server record for `name`, to build a variant of.
fn new_server_of(name: &str) -> NewMcpServer {
    NewMcpServer {
        id: McpServerId::new(),
        name: name.to_owned(),
        description: String::new(),
        transport: McpTransport::Stdio,
        command: format!("mcp-{name}"),
        args: Vec::new(),
        url: None,
        headers: Vec::new(),
        env: Vec::new(),
        allow: Vec::new(),
        deny: Vec::new(),
        created_by: ids::USER,
    }
}

/// D6: the frozen set is not hashed. The digest of a run with servers is the digest of the
/// same graph without them, and recomputing it over the snapshot's own phases (what
/// `resume_window` does) finds it.
#[tokio::test]
async fn topology_ignores_toolbox() {
    let store = MemStore::demo();
    let docs = mcp_server(&store, "docs").await;
    attach_mcp(
        &store,
        BindingKey::project(docs.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;

    assert!(snapshot.toolbox.is_some());
    assert!(snapshot.phases.iter().all(|phase| !phase.mcp.is_empty()));
    assert_eq!(snapshot.topology, FEATURE_TOPOLOGY_V2, "{TOPOLOGY_MOVED}");
    assert_eq!(
        topology_v2(&snapshot.phases, &snapshot.edges).expect("serialises"),
        snapshot.topology,
        "recomputed over phases that carry their picks"
    );
    assert_eq!(
        super::super::topology(&snapshot.phases).expect("serialises"),
        FEATURE_TOPOLOGY,
        "{TOPOLOGY_MOVED}"
    );
}
