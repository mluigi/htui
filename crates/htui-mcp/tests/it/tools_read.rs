//! MOD-112 M1 T4: the workspace reads `item_query` and `item_read` through `McpHost::client`
//! (plan D1, D6-D8, D10-D13; `R-MCP-1`, `R-MCP-2`, `R-PRM-2`, `R-ID-6`, `R-ID-7`).
//!
//! The host is `McpHost<Backend>` over a `MemStore::demo()` (blueprint B-1), as
//! `tools_search.rs` hosts it. The demo's workspace `Platform` holds `htui` and `agy`, `Graphics`
//! holds `vulkan-tutorials`; a scope's reach is its project's recorded workspace, else every
//! workspace of its project. The scope is built here, never from tool arguments (I-1).

use chrono::{TimeDelta, Utc};
use htui_agent::driver::PermissionPolicy;
use htui_agent::event::PermissionOptionKind;
use htui_core::fixtures::ids;
use htui_core::model::GraphSnapshot;
use htui_core::model::{
    Claim, Isolation, ItemId, NewItem, NewNote, NewRun, NewRunStep, NoteId, ProjectId, RunId,
    RunMode, SnapshotGraph, SnapshotSettings, StepId, StepRole, Transport, WorkspaceId,
    WorkspaceProject,
};
use htui_core::prompt::render::{HostnameLine, stub_line};
use htui_core::store::{MemStore, ReadStore, StepFence, WriteStore};
use htui_mcp::protocol::CallResult;
use htui_mcp::{ENV_TOKEN, McpClient, McpHost};
use htui_orch::tools::{ToolHost, ToolLease, ToolScope, pre_approve};
use htui_store::Backend;
use serde_json::{Value, json};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A phase step's scope in `project` on `item`, its reach `workspace`; the run and step need not
/// exist for a read.
fn step_scope(project: ProjectId, workspace: Option<WorkspaceId>, item: ItemId) -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: project,
        workspace_id: workspace,
        item_id: Some(item),
        box_id: ids::BOX,
        user: ids::USER,
        fence: StepFence::Lease(Uuid::new_v4()),
        output_kind: Some("plan".to_owned()),
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: false,
    }
}

/// An `htui` step on `FEAT-1` whose run recorded workspace `Platform`.
fn platform_step() -> ToolScope {
    step_scope(
        ids::PROJECT_HTUI,
        Some(ids::WORKSPACE_PLATFORM),
        ids::HTUI_FEAT_1,
    )
}

/// A fresh chat's scope in `htui` (OQ-8): no item, no kind, no lease, no workspace.
fn fresh_chat_scope() -> ToolScope {
    ToolScope {
        workspace_id: None,
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        ..platform_step()
    }
}

/// A host over `store` with no concept index.
fn host(store: &MemStore) -> McpHost<Backend> {
    McpHost::new(Backend::memory(store.clone())).expect("a host")
}

/// A live session on `scope` and its initialised client. The host and the lease must outlive the
/// client's calls: dropping either ends the session.
async fn open(host: &McpHost<Backend>, scope: ToolScope) -> (ToolLease, McpClient) {
    let lease = host.open(scope).expect("a lease");
    let mut client = host
        .client(&lease.spec.env[ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");
    (lease, client)
}

/// The successful call's JSON.
fn ok(result: &CallResult) -> Value {
    assert!(!result.is_error, "{}", result.text);
    serde_json::from_str(&result.text).expect("the result is JSON")
}

/// The refused call's one-line reason.
fn refused(result: &CallResult) -> &str {
    assert!(result.is_error, "expected a refusal, got {}", result.text);
    &result.text
}

/// `call`'s answer to `name` with `args`.
async fn call(client: &mut McpClient, name: &str, args: Value) -> CallResult {
    client.call(name, args).await.expect("a call")
}

/// Every key one `item_query` page of 50 answers.
async fn query_keys(client: &mut McpClient, args: Value) -> Vec<String> {
    let mut args = args;
    args["limit"] = json!(50);
    let page = ok(&call(client, "item_query", args).await);
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|row| row["key"].as_str().expect("a key").to_owned())
        .collect()
}

/// Mints an item of `kind` in `project` with `body`; its id and key.
async fn mint(
    store: &MemStore,
    project: ProjectId,
    kind: htui_core::model::ItemKindId,
    body: &str,
) -> (ItemId, String) {
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: project,
            kind_id: kind,
            title: "a read fixture".to_owned(),
            body: body.to_owned(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("a minted item");
    (item.id, item.key)
}

/// A note written by hand on `item`, `minutes_ago` before now.
async fn person_note(store: &MemStore, item: ItemId, body: &str, minutes_ago: i64) {
    store
        .add_note(NewNote {
            id: NoteId::new(),
            item_id: item,
            body: body.to_owned(),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            via_step_id: None,
            created_at: Utc::now() - TimeDelta::minutes(minutes_ago),
        })
        .await
        .expect("a person note");
}

/// The smallest snapshot `create_run` accepts (the store conformance's `run_snapshot`).
fn snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:tools-read".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: htui_core::model::RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        source: None,
        edges: Vec::new(),
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    }
}

/// A run of `item` in `project` recording `workspace`, claimed by a fresh owner, with one
/// `implement` step by `claude`: the leased scope of that step.
async fn leased_step(
    store: &MemStore,
    project: ProjectId,
    workspace: Option<WorkspaceId>,
    item: ItemId,
) -> ToolScope {
    let owner = Uuid::new_v4();
    let run = RunId::new();
    store
        .create_run(NewRun {
            workspace_id: workspace,
            id: run,
            project_id: project,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot(),
            repo_scope: Vec::new(),
            queued_at: Utc::now(),
            batch_id: None,
            target: None,
        })
        .await
        .expect("the run is created");
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted
    );
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step is created")
        .id;
    ToolScope {
        run_id: run,
        step_id: step,
        fence: StepFence::Lease(owner),
        ..step_scope(project, workspace, item)
    }
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// D1, D6, D7: a step whose run recorded `Platform` reads `agy`'s items by qualified key and
/// lists `htui`, the `@platform` scope row and `agy`, never `Graphics`' `vulkan-tutorials`.
#[tokio::test]
async fn reads_resolve_across_the_recorded_workspace() {
    let store = MemStore::demo();
    let (_, ws_key) = mint(
        &store,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::KIND_SCOPE_PLATFORM_WS,
        "",
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    let agy = ok(&call(&mut client, "item_read", json!({"key": "agy:FEAT-1"})).await);
    assert_eq!(agy["key"], "agy:FEAT-1");
    assert_eq!(agy["project"], "agy");

    let own = ok(&call(&mut client, "item_read", json!({})).await);
    assert_eq!(
        own["key"], "FEAT-1",
        "the session's item, bare in its project"
    );

    let keys = query_keys(&mut client, json!({})).await;
    assert!(keys.iter().any(|key| key == "FEAT-1"), "{keys:?}");
    assert!(keys.iter().any(|key| key == "agy:FEAT-1"), "{keys:?}");
    assert!(
        keys.iter().any(|key| *key == format!("@platform:{ws_key}")),
        "{keys:?}"
    );
    assert!(
        !keys.iter().any(|key| key.starts_with("vulkan-tutorials:")),
        "{keys:?}"
    );
    let page = ok(&call(&mut client, "item_query", json!({"limit": 50})).await);
    let mut projects: Vec<&str> = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|row| row["project"].as_str().expect("a project"))
        .collect();
    projects.dedup();
    assert_eq!(projects, ["htui", "@platform", "agy"], "reach order");
    for row in page["items"].as_array().expect("items") {
        let mut fields: Vec<&str> = row
            .as_object()
            .expect("a row")
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(fields, ["key", "project", "state", "title"], "{row}");
    }

    let narrowed = query_keys(&mut client, json!({"project": "agy"})).await;
    assert!(
        narrowed.iter().all(|key| key.starts_with("agy:")),
        "{narrowed:?}"
    );
    assert!(!narrowed.is_empty());
}

/// D1: a run with no recorded workspace reads every workspace of its project; with one, only it.
#[tokio::test]
async fn a_run_with_no_workspace_reads_every_workspace_of_its_project() {
    let store = MemStore::demo();
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_HTUI,
            position: 9,
        })
        .await
        .expect("htui joins Graphics");
    let host = host(&store);

    let (_every, mut every) =
        open(&host, step_scope(ids::PROJECT_HTUI, None, ids::HTUI_FEAT_1)).await;
    let vulkan = ok(&call(
        &mut every,
        "item_read",
        json!({"key": "vulkan-tutorials:FEAT-1"}),
    )
    .await);
    assert_eq!(vulkan["key"], "vulkan-tutorials:FEAT-1");
    let keys = query_keys(&mut every, json!({"project": "vulkan-tutorials"})).await;
    assert!(
        keys.contains(&"vulkan-tutorials:FEAT-1".to_owned()),
        "{keys:?}"
    );

    let (_one, mut one) = open(&host, platform_step()).await;
    assert_eq!(
        refused(
            &call(
                &mut one,
                "item_read",
                json!({"key": "vulkan-tutorials:FEAT-1"})
            )
            .await
        ),
        "out of scope: vulkan-tutorials:FEAT-1 is not an item of this workspace"
    );
    assert_eq!(
        refused(
            &call(
                &mut one,
                "item_query",
                json!({"project": "vulkan-tutorials"})
            )
            .await
        ),
        "out of scope: project vulkan-tutorials is not in this workspace"
    );
}

/// D6, D8: an out-of-reach key reads as a missing one; an out-of-reach link end is the prompt's
/// stub line (`R-PRM-2`).
#[tokio::test]
async fn out_of_reach_reads_are_out_of_scope_and_links_are_stubs() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    for key in ["vulkan-tutorials:FEAT-1", "NOPE-9"] {
        assert_eq!(
            refused(&call(&mut client, "item_read", json!({ "key": key })).await),
            format!("out of scope: {key} is not an item of this workspace"),
            "a missing key and an out-of-reach key read alike"
        );
    }

    let fix = ok(&call(&mut client, "item_read", json!({"key": "agy:FIX-1"})).await);
    let graph = store.links(ids::AGY_FIX_1, 1).await.expect("links");
    let vulkan = store
        .item(ids::VULKAN_FEAT_1)
        .await
        .expect("a read")
        .expect("vulkan FEAT-1");
    let state = graph.node(ids::VULKAN_FEAT_1).expect("a node").state();
    let links = fix["links"].as_array().expect("links");
    assert!(
        links.contains(&json!({
            "direction": "out",
            "kind": "origin",
            "stub": stub_line("vulkan-tutorials:FEAT-1", &vulkan.title, state),
        })),
        "{links:?}"
    );
}

/// D4 (`R-NF-2`): with no concept index the text filter still finds an item by a body word.
#[tokio::test]
async fn the_text_filter_finds_by_body_without_a_concept_index() {
    let store = MemStore::demo();
    let (_, key) = mint(
        &store,
        ids::PROJECT_HTUI,
        ids::KIND_HTUI_FEAT,
        "the body alone says Quixotic once",
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, fresh_chat_scope()).await;

    let names = client.tool_names().await.expect("tools/list");
    assert!(
        !names.iter().any(|name| name == "search_concepts"),
        "{names:?}"
    );
    let page = ok(&call(&mut client, "item_query", json!({"text": "  quixotic "})).await);
    assert_eq!(
        page,
        json!({
            "items": [{
                "key": key,
                "title": "a read fixture",
                "state": "open",
                "project": "htui",
            }],
            "total": 1,
        })
    );
}

/// D8 (`R-ID-6`): a note an agent's step wrote names its phase, attempt and agent; a person's
/// note names a person, and no one's name.
#[tokio::test]
async fn notes_carry_their_author() {
    let store = MemStore::demo();
    person_note(&store, ids::HTUI_ANA_2, "written by hand", 60).await;
    let host = host(&store);
    let writer = leased_step(&store, ids::PROJECT_HTUI, None, ids::HTUI_ANA_2).await;
    let (_writing, mut writing) = open(&host, writer).await;
    ok(&call(
        &mut writing,
        "note_add",
        json!({"body": "written by a step"}),
    )
    .await);

    let (_reading, mut reading) = open(&host, fresh_chat_scope()).await;
    let ana = ok(&call(&mut reading, "item_read", json!({"key": "ANA-2"})).await);
    let notes = ana["notes"].as_array().expect("notes");
    let author = |body: &str| {
        notes
            .iter()
            .find(|note| note["body"] == body)
            .unwrap_or_else(|| panic!("a note `{body}` in {notes:?}"))["author"]
            .clone()
    };
    assert_eq!(
        author("written by a step"),
        json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"})
    );
    assert_eq!(author("written by hand"), json!({"by": "person"}));
    assert_eq!(notes[0]["body"], "written by a step", "newest first");
}

/// D10 (`R-ID-7`): an old note holding a credential the scrubber cannot mask is withheld by rule;
/// the read still answers.
#[tokio::test]
async fn a_credential_in_an_old_note_is_withheld_not_refused() {
    let store = MemStore::demo();
    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    person_note(
        &store,
        ids::HTUI_ANA_2,
        &format!("the key is {credential}"),
        90,
    )
    .await;
    person_note(&store, ids::HTUI_ANA_2, "a harmless note", 30).await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, fresh_chat_scope()).await;

    let result = call(&mut client, "item_read", json!({"key": "ANA-2"})).await;
    assert!(!result.text.contains(credential), "{}", result.text);
    let ana = ok(&result);
    let bodies: Vec<&str> = ana["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .map(|note| note["body"].as_str().expect("a body"))
        .collect();
    assert_eq!(
        bodies,
        [
            "a harmless note",
            "[withheld: it matched credential rule anthropic_api_key]",
        ]
    );
    assert_eq!(ana["key"], "ANA-2", "the rest of the read stands");
}

/// D13 (`R-MCP-1`): reads widen to the recorded workspace, writes stay on the run's item and
/// MOD-147's link reach.
#[tokio::test]
async fn writes_stay_run_scoped_while_reads_widen() {
    let store = MemStore::demo();
    let scope = leased_step(
        &store,
        ids::PROJECT_HTUI,
        Some(ids::WORKSPACE_PLATFORM),
        ids::HTUI_ANA_2,
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let agy = ok(&call(&mut client, "item_read", json!({"key": "agy:FEAT-1"})).await);
    assert_eq!(agy["key"], "agy:FEAT-1");

    let links_before = store.links(ids::HTUI_ANA_2, 1).await.expect("links").edges;
    let link = call(
        &mut client,
        "item_link",
        json!({"op": "add", "to": "vulkan-tutorials:FEAT-1", "kind": "relates"}),
    )
    .await;
    assert!(
        refused(&link).starts_with("out of scope: "),
        "{}",
        link.text
    );
    assert_eq!(
        store.links(ids::HTUI_ANA_2, 1).await.expect("links").edges,
        links_before,
        "no link is written"
    );

    let agy_notes = store.notes(ids::AGY_FEAT_1).await.expect("notes").len();
    let ana_notes = store.notes(ids::HTUI_ANA_2).await.expect("notes").len();
    ok(&call(
        &mut client,
        "note_add",
        json!({"body": "on the run's item"}),
    )
    .await);
    assert_eq!(
        store.notes(ids::HTUI_ANA_2).await.expect("notes").len(),
        ana_notes + 1
    );
    assert_eq!(
        store.notes(ids::AGY_FEAT_1).await.expect("notes").len(),
        agy_notes,
        "nothing on the item read"
    );
}

/// D7, D8, D12: arguments the reads cannot take are `invalid arguments`.
#[tokio::test]
async fn bad_arguments_are_refused() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_step, mut step) = open(&host, platform_step()).await;

    let unknown = call(&mut step, "item_query", json!({"run_id": "r-1"})).await;
    assert!(
        refused(&unknown).starts_with("invalid arguments: unknown field `run_id`"),
        "{}",
        unknown.text
    );
    let unknown = call(&mut step, "item_read", json!({"run_id": "r-1"})).await;
    assert!(
        refused(&unknown).starts_with("invalid arguments: unknown field `run_id`"),
        "{}",
        unknown.text
    );
    for limit in [0, 51, 300] {
        assert_eq!(
            refused(&call(&mut step, "item_query", json!({ "limit": limit })).await),
            "invalid arguments: limit is 1 to 50",
            "{limit}"
        );
    }
    assert_eq!(
        refused(&call(&mut step, "item_query", json!({"text": "   "})).await),
        "invalid arguments: text is empty"
    );
    assert_eq!(
        refused(&call(&mut step, "item_query", json!({"cursor": "notes:1"})).await),
        "invalid arguments: unknown cursor"
    );
    assert_eq!(
        refused(&call(&mut step, "item_read", json!({"cursor": "q:3"})).await),
        "invalid arguments: unknown cursor"
    );

    let (_chat, mut chat) = open(&host, fresh_chat_scope()).await;
    assert_eq!(
        refused(&call(&mut chat, "item_read", json!({})).await),
        "invalid arguments: name a key"
    );
}

/// D11: both reads are offered to every session, last in the table, and pre-approved under `ask`.
#[tokio::test]
async fn the_reads_are_listed_everywhere_and_pre_approved() {
    let store = MemStore::demo();
    let host = host(&store);
    for scope in [fresh_chat_scope(), platform_step()] {
        let (lease, mut client) = open(&host, scope).await;
        let names = client.tool_names().await.expect("tools/list");
        assert_eq!(
            names[names.len() - 2..],
            ["item_query", "item_read"],
            "{names:?}"
        );
        assert_eq!(lease.tools, names, "the lease names what tools/list lists");

        let mut policy = PermissionPolicy::default();
        pre_approve(&mut policy, &lease);
        for tool in ["mcp__htui__item_query", "mcp__htui__item_read"] {
            assert!(
                policy.rules.iter().any(|rule| {
                    rule.matcher.tool_name.as_deref() == Some(tool)
                        && rule.answer == PermissionOptionKind::AllowOnce
                }),
                "{tool}: {:?}",
                policy.rules
            );
        }
    }
}
