//! MOD-112 M1 T4: the workspace reads `item_query` and `item_read` through `McpHost::client`
//! (plan D1, D6-D8, D10-D13; `R-MCP-1`, `R-MCP-2`, `R-PRM-2`, `R-ID-6`, `R-ID-7`).
//!
//! MOD-112 M2 T5: `document_read`, `requirement_query`, `requirement_read` and `transcript_read`
//! (M2 plan D1, D4, D8-D11; `R-MCP-1`, `R-MCP-2`, `R-ENT-12`, `R-ENT-15`, `R-PRM-1`, `R-ID-6`,
//! `R-ID-7`, `R-NF-2`).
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
use htui_core::model::link::{ArtifactLinkKind, DocumentRef, ProposeDocumentLink};
use htui_core::model::{
    Claim, DocumentId, Isolation, ItemId, NewDocument, NewItem, NewNote, NewOwnerDocument,
    NewRequirement, NewRequirementArea, NewRun, NewRunStep, NoteId, Priority, ProjectId,
    RequirementAreaId, RequirementId, RunId, RunMode, SnapshotGraph, SnapshotSettings, StepId,
    StepRole, Transport, WorkspaceId, WorkspaceProject,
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
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: StepFence::Lease(Uuid::new_v4()),
        output_kind: Some("plan".to_owned()),
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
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
            parent_run_id: None,
            parent_step_id: None,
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

/// D13 (`R-MCP-1`): reads widen to the recorded workspace, writes stay within MOD-147's link
/// reach. An `htui` run that recorded `Graphics` reads `vulkan-tutorials`, but `htui` is no member
/// of `Graphics`, so its link reach (every workspace of the project) does not hold it.
#[tokio::test]
async fn writes_stay_run_scoped_while_reads_widen() {
    let store = MemStore::demo();
    let scope = leased_step(
        &store,
        ids::PROJECT_HTUI,
        Some(ids::WORKSPACE_GRAPHICS),
        ids::HTUI_ANA_2,
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let vulkan = ok(&call(
        &mut client,
        "item_read",
        json!({"key": "vulkan-tutorials:FEAT-1"}),
    )
    .await);
    assert_eq!(vulkan["key"], "vulkan-tutorials:FEAT-1", "the read widens");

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
    for limit in [json!(0), json!(51), json!(300), json!(-1), json!(2.5)] {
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

/// D11, M2 D1: the reads are offered to every session, last in the table, `transcript_read`
/// only with an item (and after it M5's `item_create`), and every one is pre-approved under
/// `ask`.
#[tokio::test]
async fn the_reads_are_listed_everywhere_and_pre_approved() {
    let store = MemStore::demo();
    let host = host(&store);
    let reads = [
        "item_query",
        "item_read",
        "document_read",
        "requirement_query",
        "requirement_read",
    ];
    for (scope, expected) in [
        (fresh_chat_scope(), reads.to_vec()),
        (
            platform_step(),
            [
                &reads[..],
                &["transcript_read", "item_create", "requirement_propose"],
            ]
            .concat(),
        ),
    ] {
        let (lease, mut client) = open(&host, scope).await;
        let names = client.tool_names().await.expect("tools/list");
        assert_eq!(names[names.len() - expected.len()..], expected, "{names:?}");
        assert_eq!(lease.tools, names, "the lease names what tools/list lists");

        let mut policy = PermissionPolicy::default();
        pre_approve(&mut policy, &lease);
        for read in expected {
            let tool = format!("mcp__htui__{read}");
            assert!(
                policy.rules.iter().any(|rule| {
                    rule.matcher.tool_name.as_deref() == Some(tool.as_str())
                        && rule.answer == PermissionOptionKind::AllowOnce
                }),
                "{tool}: {:?}",
                policy.rules
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// MOD-112 M2: documents, requirements and step transcripts
// ---------------------------------------------------------------------------------------------

/// Writes an item document of `kind` on `item` by hand.
async fn item_document(store: &MemStore, item: ItemId, kind: &str, body: String) {
    store
        .write_document(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: kind.to_owned(),
            title: format!("A {kind}"),
            body,
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .expect("an item document");
}

/// Writes `project`'s owner document of `kind` titled `title`.
async fn owner_document(store: &MemStore, project: ProjectId, kind: &str, title: &str) {
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: project,
            kind: kind.to_owned(),
            title: title.to_owned(),
            body: format!("# {title}\n\nShip it.\n"),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .expect("an owner document");
}

/// Creates area `ORCH` in the scope row `@platform` and mints its `W-ORCH-1`.
async fn mint_platform_requirement(store: &MemStore) {
    let area = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            code: "ORCH".to_owned(),
            title: "Orchestration".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("the ORCH area");
    let row = store
        .mint_requirement(
            area.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "The orchestrator runs every item through its graph.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("W-ORCH-1");
    assert_eq!(row.key, "W-ORCH-1");
}

/// The keys of a `requirement_query` page.
fn requirement_keys(page: &Value) -> Vec<&str> {
    page["requirements"]
        .as_array()
        .expect("requirements")
        .iter()
        .map(|row| row["key"].as_str().expect("a key"))
        .collect()
}

/// M2 D4-D6 (`R-ENT-12`): the session's item lists its kinds, a kind reads as its latest outline,
/// a long section pages to its end by cursor, and a project's own document reads by its slug.
#[tokio::test]
async fn document_read_follows_a_document_link_and_pages_a_section() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    let kinds = ok(&call(&mut client, "document_read", json!({})).await);
    assert_eq!(kinds["owner"], "FEAT-1");
    let listed: Vec<(&str, i64)> = kinds["documents"]
        .as_array()
        .expect("documents")
        .iter()
        .map(|view| {
            (
                view["kind"].as_str().expect("a kind"),
                view["latest_version"].as_i64().expect("a version"),
            )
        })
        .collect();
    assert_eq!(listed, [("plan", 2), ("prd", 1)]);

    // A listed kind is followed by passing its `owner` and `kind` back, as a document link's.
    let followed = json!({"owner": kinds["owner"], "kind": kinds["documents"][0]["kind"]});
    let outline = ok(&call(&mut client, "document_read", followed).await);
    assert_eq!(outline["owner"], "FEAT-1");
    assert_eq!(outline["kind"], "plan");
    assert_eq!(outline["version"], 2);
    assert_eq!(outline["latest"], 2);
    assert_eq!(outline["outline"][0]["id"], "plan-tui-scaffold-revised");
    let first = ok(&call(
        &mut client,
        "document_read",
        json!({"kind": "plan", "version": 1}),
    )
    .await);
    assert_eq!(first["title"], "Plan: TUI scaffold");

    let line = "A line of the long section, long enough to count.\n";
    let long = line.repeat(40 * 1024 / line.len() + 1);
    item_document(
        &store,
        ids::HTUI_FEAT_1,
        "spec",
        format!("# Spec\n\nIntro.\n\n## Long\n{long}"),
    )
    .await;
    let outline = ok(&call(&mut client, "document_read", json!({"kind": "spec"})).await);
    assert!(outline.get("body").is_none(), "a 40 KiB body is not inline");
    let ids: Vec<&str> = outline["outline"]
        .as_array()
        .expect("an outline")
        .iter()
        .map(|entry| entry["id"].as_str().expect("an id"))
        .collect();
    assert_eq!(ids, ["spec", "long"]);
    let mut text = String::new();
    let mut args = json!({"kind": "spec", "section": "long"});
    let mut pages = 0;
    loop {
        let page = ok(&call(&mut client, "document_read", args).await);
        pages += 1;
        assert_eq!(page["section"], "long");
        assert_eq!(page["version"], 1);
        text.push_str(page["text"].as_str().expect("a page's text"));
        match page.get("next_cursor").and_then(Value::as_str) {
            Some(cursor) => {
                assert!(cursor.starts_with("s:1:"), "{cursor}");
                args = json!({"kind": "spec", "cursor": cursor});
            }
            None => break,
        }
    }
    assert!(pages >= 3, "{pages} pages of 16 KiB");
    assert_eq!(
        text,
        format!("## Long\n{long}"),
        "the pages join to the section"
    );

    owner_document(
        &store,
        ids::PROJECT_SCOPE_PLATFORM,
        "goals",
        "Platform goals",
    )
    .await;
    let goals = ok(&call(
        &mut client,
        "document_read",
        json!({"owner": "@platform", "kind": "goals"}),
    )
    .await);
    assert_eq!(goals["owner"], "@platform");
    assert_eq!(goals["body"], "# Platform goals\n\nShip it.\n");
    assert_eq!(goals["author"], json!({"by": "person"}));

    // R1 L-2: `outline_from` goes on after the section it names.
    let rest = ok(&call(
        &mut client,
        "document_read",
        json!({"kind": "spec", "version": 1, "outline_from": "spec"}),
    )
    .await);
    assert_eq!(rest["outline"].as_array().map(Vec::len), Some(1), "{rest}");
    assert_eq!(rest["outline"][0]["id"], "long");
}

/// R1 L-8: an `item_read` `document_links` entry is followed by passing its `owner`, `doc_kind`
/// and `version` back to `document_read`.
#[tokio::test]
async fn document_read_follows_an_item_read_document_link() {
    let store = MemStore::demo();
    let body = "# Agy spec\n\nThe spec.\n";
    item_document(&store, ids::AGY_FEAT_1, "spec", body.to_owned()).await;
    store
        .propose_document_link(
            StepFence::Unleased,
            ProposeDocumentLink {
                from: ids::HTUI_FEAT_1,
                kind: ArtifactLinkKind::Relates,
                to: DocumentRef {
                    owner: "agy:FEAT-1".to_owned(),
                    kind: "spec".to_owned(),
                    version: None,
                },
                step: ids::STEP_PLAN,
            },
        )
        .await
        .expect("a document link");
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    let item = ok(&call(&mut client, "item_read", json!({})).await);
    let link = item["document_links"]
        .as_array()
        .expect("document links")
        .iter()
        .find(|link| link["doc_kind"] == "spec")
        .unwrap_or_else(|| panic!("the spec link: {item}"))
        .clone();
    assert_eq!(link["owner"], "agy:FEAT-1");
    let followed = json!({
        "owner": link["owner"],
        "kind": link["doc_kind"],
        "version": link["version"],
    });
    let outline = ok(&call(&mut client, "document_read", followed).await);
    assert_eq!(outline["owner"], "agy:FEAT-1");
    assert_eq!(outline["kind"], "spec");
    assert_eq!(outline["version"], link["version"]);
    assert_eq!(outline["body"], body);
}

/// M2 D4: an owner outside the reach reads as a missing one; a fresh chat names an owner.
#[tokio::test]
async fn document_reads_stay_in_the_workspace() {
    let store = MemStore::demo();
    owner_document(&store, ids::PROJECT_VULKAN, "goals", "Vulkan goals").await;
    let host = host(&store);
    let (_step, mut step) = open(&host, platform_step()).await;
    for owner in ["vulkan-tutorials:FEAT-1", "vulkan-tutorials", "NOPE-9"] {
        assert_eq!(
            refused(&call(&mut step, "document_read", json!({ "owner": owner })).await),
            format!("out of scope: {owner} is not an item or project of this workspace"),
            "`{owner}`"
        );
    }
    assert_eq!(
        refused(
            &call(
                &mut step,
                "document_read",
                json!({"owner": "vulkan-tutorials", "kind": "goals"})
            )
            .await
        ),
        "out of scope: vulkan-tutorials is not an item or project of this workspace"
    );

    let (_chat, mut chat) = open(&host, fresh_chat_scope()).await;
    assert_eq!(
        refused(&call(&mut chat, "document_read", json!({})).await),
        "invalid arguments: name an owner"
    );
}

/// M2 D7-D9 (`R-MCP-1`, `R-ENT-15`): an `agy` step of `Platform` finds `htui`'s requirement by a
/// body word, reads the scope row's bare `W-` key, and `R-ENT-1` carries its `addresses`
/// (suspect) and `amends` citations.
#[tokio::test]
async fn requirements_read_across_the_workspace_with_every_citation_kind() {
    let store = MemStore::demo();
    mint_platform_requirement(&store).await;
    let host = host(&store);
    let agy = step_scope(
        ids::PROJECT_AGY,
        Some(ids::WORKSPACE_PLATFORM),
        ids::AGY_FEAT_1,
    );
    let (_agy, mut agy) = open(&host, agy).await;

    let page = ok(&call(&mut agy, "requirement_query", json!({"text": "postgres"})).await);
    assert_eq!(requirement_keys(&page), ["htui:R-STO-1"], "{page}");
    assert_eq!(page["total"], 1);
    let row = &page["requirements"][0];
    assert_eq!(row["project"], "htui");
    assert_eq!(row["state"], "active");

    let orch = ok(&call(&mut agy, "requirement_read", json!({"key": "W-ORCH-1"})).await);
    assert_eq!(orch["key"], "@platform:W-ORCH-1");
    assert_eq!(
        orch["body"],
        "The orchestrator runs every item through its graph."
    );

    let (_htui, mut htui) = open(&host, platform_step()).await;
    let ent_1 = ok(&call(&mut htui, "requirement_read", json!({"key": "R-ENT-1"})).await);
    assert_eq!(ent_1["key"], "R-ENT-1");
    let citations = ent_1["citations"].as_array().expect("citations");
    let addresses = citations
        .iter()
        .find(|citation| citation["kind"] == "addresses")
        .expect("an addresses citation");
    assert_eq!(addresses["suspect"], true, "{addresses}");
    assert!(
        citations
            .iter()
            .any(|citation| citation["kind"] == "amends"),
        "{citations:?}"
    );
    assert_eq!(ent_1["citations_total"], citations.len());

    let all = ok(&call(&mut htui, "requirement_query", json!({"limit": 50})).await);
    assert_eq!(
        requirement_keys(&all),
        [
            "R-ENT-1",
            "R-ENT-2",
            "R-STO-1",
            "@platform:W-ORCH-1",
            "@platform:W-PLT-1",
            "@platform:W-PLT-1.1",
            "agy:R-DRV-1",
            "agy:R-DRV-1.1",
            "agy:R-DRV-1.2",
        ]
    );
}

/// M2 D8 (`R-MCP-2`, `R-NF-2`): with no concept index the requirement text filter still finds a
/// requirement by a body word.
#[tokio::test]
async fn requirement_text_filter_works_without_a_concept_index() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, fresh_chat_scope()).await;

    let names = client.tool_names().await.expect("tools/list");
    assert!(
        !names.iter().any(|name| name == "search_concepts"),
        "{names:?}"
    );
    let page = ok(&call(
        &mut client,
        "requirement_query",
        json!({"text": "  POSTGRES "}),
    )
    .await);
    assert_eq!(requirement_keys(&page), ["R-STO-1"], "{page}");
    let by_key = ok(&call(&mut client, "requirement_query", json!({"text": "r-sto"})).await);
    assert_eq!(requirement_keys(&by_key), ["R-STO-1"], "{by_key}");
}

/// M2 D10 (`R-PRM-1`, `R-ID-6`): a step of the session's item reads its transcript tail; a step
/// of another item is out of scope; a fresh chat is not offered the tool.
#[tokio::test]
async fn a_transcript_tail_is_offered_only_with_an_item_and_only_for_its_steps() {
    let store = MemStore::demo();
    let host = host(&store);
    let step = ids::STEP_PLAN.to_string();

    let (_feat, mut feat) = open(&host, platform_step()).await;
    let tail = ok(&call(&mut feat, "transcript_read", json!({ "step": step })).await);
    assert_eq!(tail["step"], step);
    assert_eq!(tail["phase"], "plan");
    let events: Vec<(&str, &str)> = tail["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|event| {
            (
                event["kind"].as_str().expect("a kind"),
                event["role"].as_str().expect("a role"),
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            ("prompt", "htui"),
            ("assistant_text", "agent"),
            ("plan", "agent"),
        ]
    );
    assert!(tail.get("next_cursor").is_none(), "{tail}");

    let fix = step_scope(
        ids::PROJECT_HTUI,
        Some(ids::WORKSPACE_PLATFORM),
        ids::HTUI_FIX_1,
    );
    let (_fix, mut fix) = open(&host, fix).await;
    assert_eq!(
        refused(&call(&mut fix, "transcript_read", json!({ "step": step })).await),
        format!("out of scope: step {step} is not a step of this item")
    );

    let (_chat, mut chat) = open(&host, fresh_chat_scope()).await;
    let names = chat.tool_names().await.expect("tools/list");
    assert!(
        !names.iter().any(|name| name == "transcript_read"),
        "{names:?}"
    );
    assert_eq!(
        refused(&call(&mut chat, "transcript_read", json!({ "step": step })).await),
        "unknown tool: transcript_read"
    );
}

/// M2 D11 (`R-ID-7`): a credential in a document section is withheld by rule; the read answers.
#[tokio::test]
async fn a_credential_in_a_document_section_is_withheld_not_refused() {
    let store = MemStore::demo();
    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    item_document(
        &store,
        ids::HTUI_FEAT_1,
        "notes",
        format!("# Notes\n\nthe key is {credential}\n"),
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    let result = call(
        &mut client,
        "document_read",
        json!({"kind": "notes", "section": "notes"}),
    )
    .await;
    assert!(!result.text.contains(credential), "{}", result.text);
    let page = ok(&result);
    assert_eq!(
        page["text"],
        "[withheld: it matched credential rule anthropic_api_key]"
    );
    assert_eq!(page["section"], "notes", "the rest of the read stands");
}

/// Every page's text of FEAT-1's `kind` section `section`, read by cursor through the tool.
async fn page_texts(client: &mut McpClient, kind: &str, section: &str) -> Vec<String> {
    let mut texts = Vec::new();
    let mut args = json!({"kind": kind, "section": section});
    loop {
        let result = call(client, "document_read", args).await;
        let page = ok(&result);
        texts.push(page["text"].as_str().expect("a page's text").to_owned());
        match page.get("next_cursor").and_then(Value::as_str) {
            Some(cursor) => args = json!({"kind": kind, "cursor": cursor}),
            None => return texts,
        }
    }
}

/// R1 M-1: a credential that a 16 KiB page window would cut is never returned in clear: on a
/// line with spaces the page ends before it and the next page withholds it whole; on a line of
/// token bytes only both pages at the edge are withheld.
#[tokio::test]
async fn a_credential_across_a_page_edge_is_never_returned_in_clear() {
    let store = MemStore::demo();
    let window = 16 * 1024;
    let key = format!("sk-ant-api03-{}", "Q7".repeat(20));
    let mut spaced = "word ".repeat(window / 5);
    spaced.truncate(window - 20 - "# Key\n".len() - 1);
    spaced.push(' ');
    item_document(
        &store,
        ids::HTUI_FEAT_1,
        "spaced",
        format!("# Key\n{spaced}{key} tail\n"),
    )
    .await;
    let dense = "a".repeat(window - 20 - 1);
    item_document(
        &store,
        ids::HTUI_FEAT_1,
        "dense",
        format!("# Key\n{dense}.{key}aaaa\n"),
    )
    .await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, platform_step()).await;

    let withheld = "[withheld: it matched credential rule anthropic_api_key]";
    let spaced = page_texts(&mut client, "spaced", "key").await;
    assert_eq!(spaced.len(), 2);
    assert!(spaced[0].ends_with(' ') && !spaced[0].contains("sk-"));
    assert_eq!(spaced[1], withheld);
    let dense = page_texts(&mut client, "dense", "key").await;
    assert_eq!(dense, ["# Key\n", withheld, withheld]);
    for text in spaced.iter().chain(&dense) {
        assert!(!text.contains("Q7"), "{text}");
    }
}

/// M2 D4, D8, D10: arguments the M2 reads cannot take are `invalid arguments`.
#[tokio::test]
async fn the_m2_reads_refuse_bad_arguments() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_step, mut step) = open(&host, platform_step()).await;

    for tool in [
        "document_read",
        "requirement_query",
        "requirement_read",
        "transcript_read",
    ] {
        let unknown = call(&mut step, tool, json!({"run_id": "r-1"})).await;
        assert!(
            refused(&unknown).starts_with("invalid arguments: unknown field `run_id`"),
            "{tool}: {}",
            unknown.text
        );
    }
    assert_eq!(
        refused(
            &call(
                &mut step,
                "document_read",
                json!({"kind": "plan", "version": 0})
            )
            .await
        ),
        "invalid arguments: FEAT-1's plan has versions 1 to 2"
    );
    assert_eq!(
        refused(&call(&mut step, "document_read", json!({"kind": "spec"})).await),
        "invalid arguments: FEAT-1 has no spec document; its kinds: plan, prd"
    );
    for args in [
        json!({"version": 1}),
        json!({"section": "plan"}),
        json!({"outline_from": "plan"}),
    ] {
        assert_eq!(
            refused(&call(&mut step, "document_read", args.clone()).await),
            "invalid arguments: name a kind",
            "{args}"
        );
    }
    assert_eq!(
        refused(&call(&mut step, "requirement_query", json!({"text": "  "})).await),
        "invalid arguments: text is empty"
    );
    for limit in [json!(0), json!(51), json!(300), json!(-1), json!(2.5)] {
        assert_eq!(
            refused(&call(&mut step, "requirement_query", json!({ "limit": limit })).await),
            "invalid arguments: limit is 1 to 50",
            "{limit}"
        );
    }
    assert!(
        refused(&call(&mut step, "requirement_read", json!({})).await)
            .starts_with("invalid arguments: missing field `key`")
    );
    assert_eq!(
        refused(&call(&mut step, "transcript_read", json!({"step": "nope"})).await),
        "invalid arguments: step is not a step id"
    );
    assert_eq!(
        refused(
            &call(
                &mut step,
                "transcript_read",
                json!({"step": ids::STEP_PLAN.to_string(), "cursor": "q:1"})
            )
            .await
        ),
        "invalid arguments: unknown cursor"
    );
}
