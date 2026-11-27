//! MOD-112 M5 T3: `item_create` and the run's drafts in `item_read` through `McpHost::client`
//! (plan D9, D10; ANA-36 §7.4 rules 2-5, 11; `R-ID-6`, `R-ID-7`).
//!
//! The host is `McpHost<Backend>` over a `MemStore::demo()`, as `tools_read.rs` hosts it; the
//! fixtures below are copied from there. A draft is written through the session's fence, so its
//! step is a real leased step: of `htui`'s `ANA-2`, since the demo's `FEAT-1` holds a live run
//! no second run may be created beside. The scope is built here, never from tool arguments (I-1).

use chrono::{TimeDelta, Utc};
use htui_agent::driver::PermissionPolicy;
use htui_agent::event::PermissionOptionKind;
use htui_core::fixtures::ids;
use htui_core::model::{
    Claim, GraphSnapshot, Isolation, ItemId, NewRun, NewRunStep, ProjectId, RunId, RunMode,
    SnapshotGraph, SnapshotSettings, StepId, StepRole, Transport, WorkspaceId,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{DraftStore, MemStore, StepFence, WriteStore};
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
        topology: "sha256:tools-draft".to_owned(),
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

/// A leased `htui` step on `ANA-2` whose run recorded workspace `Platform`.
async fn ana_step(store: &MemStore) -> ToolScope {
    leased_step(
        store,
        ids::PROJECT_HTUI,
        Some(ids::WORKSPACE_PLATFORM),
        ids::HTUI_ANA_2,
    )
    .await
}

/// The titles of `run`'s drafts, by number.
async fn draft_titles(store: &MemStore, run: RunId) -> Vec<String> {
    DraftStore::run_drafts(store, run)
        .await
        .expect("the run's drafts")
        .into_iter()
        .map(|draft| draft.title)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// D9: a step proposes a draft by kind name, any case; the answer is its `draft:<n>` reference,
/// and the run's drafts hold it, pending.
#[tokio::test]
async fn item_create_writes_a_draft_and_answers_its_reference() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let answer = ok(&call(
        &mut client,
        "item_create",
        json!({"title": "Retry the push", "body": "It fails once a day.", "kind": "feat"}),
    )
    .await);
    let drafts = DraftStore::run_drafts(&store, run)
        .await
        .expect("the run's drafts");
    assert_eq!(drafts.len(), 1);
    let draft = &drafts[0];
    assert_eq!(
        answer,
        json!({
            "draft": "draft:1",
            "draft_id": draft.id,
            "project": "htui",
            "kind": "FEAT",
            "title": "Retry the push",
            "status": "pending",
        })
    );
    assert_eq!(draft.reference().to_string(), "draft:1");
    assert_eq!(draft.body, "It fails once a day.");
    assert_eq!(draft.project_id, ids::PROJECT_HTUI);
    assert_eq!(draft.kind_id, Some(ids::KIND_HTUI_FEAT));
    assert_eq!(draft.status.as_str(), "pending");

    let bare = ok(&call(
        &mut client,
        "item_create",
        json!({"title": "No body", "kind": "FIX"}),
    )
    .await);
    assert_eq!(bare["draft"], "draft:2");
    assert_eq!(bare["kind"], "FIX", "by prefix, case-insensitive");
}

/// D9: `project` is a slug of the session's reach, a scope row's included; one outside it is
/// refused in M2 D8's words.
#[tokio::test]
async fn item_create_targets_a_project_of_the_workspace() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let agy = ok(&call(
        &mut client,
        "item_create",
        json!({"title": "In agy", "kind": "fix", "project": "agy"}),
    )
    .await);
    assert_eq!(agy["project"], "agy");
    assert_eq!(agy["kind"], "FIX");
    let platform = ok(&call(
        &mut client,
        "item_create",
        json!({"title": "In the workspace", "kind": "ws", "project": "@platform"}),
    )
    .await);
    assert_eq!(platform["project"], "@platform");
    assert_eq!(platform["kind"], "WS");

    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "Far", "kind": "feat", "project": "vulkan-tutorials"}),
            )
            .await
        ),
        "out of scope: project vulkan-tutorials is not in this workspace"
    );
    let targets: Vec<ProjectId> = DraftStore::run_drafts(&store, run)
        .await
        .expect("the run's drafts")
        .into_iter()
        .map(|draft| draft.project_id)
        .collect();
    assert_eq!(targets, [ids::PROJECT_AGY, ids::PROJECT_SCOPE_PLATFORM]);
}

/// D9: an unknown kind names the project's kinds; a blank or long title, a long body and a
/// scope argument are refused; the 21st draft of a run is refused. None of them writes.
#[tokio::test]
async fn item_create_refuses_bad_arguments() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let kinds: Vec<String> = htui_core::store::WorkerStore::item_kinds(&store, ids::PROJECT_HTUI)
        .await
        .expect("htui's kinds")
        .into_iter()
        .map(|kind| format!("{} ({})", kind.prefix, kind.name))
        .collect();
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "t", "kind": "epic"})
            )
            .await
        ),
        format!(
            "invalid arguments: htui has no kind epic; its kinds: {}",
            kinds.join(", ")
        )
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "  ", "kind": "feat"})
            )
            .await
        ),
        "refused: a draft needs a title"
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "t".repeat(257), "kind": "feat"}),
            )
            .await
        ),
        "refused: title is 257 bytes, the limit is 256"
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "t", "body": "b".repeat(17 * 1024), "kind": "feat"}),
            )
            .await
        ),
        "refused: body is 17408 bytes, the limit is 16384"
    );
    for args in [
        json!({"title": "t", "kind": "feat", "run_id": "r-1"}),
        json!({"title": "t", "kind": "feat", "item_id": "i-1"}),
    ] {
        let unknown = call(&mut client, "item_create", args.clone()).await;
        assert!(
            refused(&unknown).starts_with("invalid arguments: unknown field `"),
            "{args}: {}",
            unknown.text
        );
    }
    assert!(
        refused(&call(&mut client, "item_create", json!({"title": "t"})).await)
            .starts_with("invalid arguments: missing field `kind`")
    );
    assert!(
        draft_titles(&store, run).await.is_empty(),
        "nothing written"
    );

    for n in 0..20 {
        ok(&call(
            &mut client,
            "item_create",
            json!({"title": format!("draft {n}"), "kind": "feat"}),
        )
        .await);
    }
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "one too many", "kind": "feat"}),
            )
            .await
        ),
        "refused: this run has proposed 20 drafts, the most a run may"
    );
    assert_eq!(draft_titles(&store, run).await.len(), 20);
}

/// D9 (`R-ID-7`, I-5): a credential in a draft's text is refused by rule, fail closed, and
/// nothing is written.
#[tokio::test]
async fn a_credential_in_a_draft_is_refused_and_nothing_written() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    for args in [
        json!({"title": "Rotate", "body": format!("the key is {credential}"), "kind": "fix"}),
        json!({"title": format!("Rotate {credential}"), "kind": "fix"}),
    ] {
        let result = call(&mut client, "item_create", args).await;
        assert!(
            refused(&result).starts_with("refused: the text matched credential rule "),
            "{}",
            result.text
        );
        assert!(!result.text.contains(credential), "{}", result.text);
    }
    assert!(draft_titles(&store, run).await.is_empty());
}

/// D10 (`R-ID-6`): a draft is listed only to its own run's session reading its own item; a
/// session on another run of the same item reads no `drafts`, and no `item_query` finds one.
#[tokio::test]
async fn a_draft_is_returned_only_to_its_own_run() {
    let store = MemStore::demo();
    let scope_a = ana_step(&store).await;
    let run_a = scope_a.run_id;
    let host = host(&store);
    let (_a, mut a) = open(&host, scope_a).await;
    let title = "Quokka-shaped dashboard widget";
    let proposed = ok(&call(
        &mut a,
        "item_create",
        json!({"title": title, "body": "proposed by run A", "kind": "feat"}),
    )
    .await);

    let own = ok(&call(&mut a, "item_read", json!({})).await);
    assert_eq!(own["drafts"][0]["draft"], proposed["draft"], "{own}");
    assert_eq!(own["drafts"][0]["title"], title);
    assert_eq!(own["drafts"][0]["status"], "pending");
    assert_eq!(
        own["drafts"][0]["author"],
        json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"})
    );
    let by_key = ok(&call(&mut a, "item_read", json!({"key": "ANA-2"})).await);
    assert_eq!(by_key["drafts"], own["drafts"], "the own item by key");
    let other = ok(&call(&mut a, "item_read", json!({"key": "FEAT-1"})).await);
    assert!(other.get("drafts").is_none(), "another item: {other}");

    WriteStore::fail_run(&store, run_a, "ended", Utc::now())
        .await
        .expect("run A ends");
    let scope_b = ana_step(&store).await;
    let (_b, mut b) = open(&host, scope_b).await;
    let theirs = ok(&call(&mut b, "item_read", json!({})).await);
    assert!(theirs.get("drafts").is_none(), "{theirs}");
    assert!(theirs.get("from_draft").is_none(), "{theirs}");

    for client in [&mut a, &mut b] {
        let page = ok(&call(client, "item_query", json!({"text": title})).await);
        assert_eq!(page["items"], json!([]), "a draft is no item: {page}");
        assert_eq!(page["total"], 0);
    }
    let still = ok(&call(&mut a, "item_read", json!({})).await);
    assert_eq!(still["drafts"], own["drafts"]);
}

/// D9 (ANA-36 §7.4 rule 11): `item_create` is offered with an item, last in the table but
/// `requirement_propose` (MOD-118 M4 D6), and pre-approved under `ask`; a fresh chat is neither
/// offered nor served it.
#[tokio::test]
async fn item_create_is_offered_with_an_item_and_pre_approved() {
    let store = MemStore::demo();
    let host = host(&store);

    let (_chat, mut chat) = open(&host, fresh_chat_scope()).await;
    let names = chat.tool_names().await.expect("tools/list");
    assert!(!names.iter().any(|name| name == "item_create"), "{names:?}");
    assert_eq!(
        refused(
            &call(
                &mut chat,
                "item_create",
                json!({"title": "t", "kind": "feat"})
            )
            .await
        ),
        "unknown tool: item_create"
    );

    let (lease, mut step) = open(&host, platform_step()).await;
    let names = step.tool_names().await.expect("tools/list");
    assert_eq!(
        names[names.len() - 2..],
        ["item_create", "requirement_propose"],
        "{names:?}"
    );
    assert_eq!(lease.tools, names, "the lease names what tools/list lists");
    let mut policy = PermissionPolicy::default();
    pre_approve(&mut policy, &lease);
    assert!(
        policy.rules.iter().any(|rule| {
            rule.matcher.tool_name.as_deref() == Some("mcp__htui__item_create")
                && rule.answer == PermissionOptionKind::AllowOnce
        }),
        "{:?}",
        policy.rules
    );
}

/// D9 (I-3): a session whose lease is lost writes no draft.
#[tokio::test]
async fn a_lost_lease_refuses_a_draft() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let lost = ToolScope {
        fence: StepFence::Lease(Uuid::new_v4()),
        ..scope
    };
    let (_lease, mut client) = open(&host, lost).await;
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_create",
                json!({"title": "t", "kind": "feat"})
            )
            .await
        ),
        "fenced: lease lost"
    );
    assert!(draft_titles(&store, run).await.is_empty());
}
