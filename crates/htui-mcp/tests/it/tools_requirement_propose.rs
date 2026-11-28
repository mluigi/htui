//! MOD-118 M4 T3: `requirement_propose` and the run's requirement drafts in `item_read` through
//! `McpHost::client` (plan D6, D9, D10; ANA-36 §5 #15; `R-AGT-8`, `R-ID-6`).
//!
//! The host is `McpHost<Backend>` over a `MemStore::demo()`, as `tools_draft.rs` hosts it; the
//! fixtures below are copied from there. A requirement draft is written through the session's
//! fence, so its step is a real leased step: of `htui`'s `ANA-2`, since the demo's `FEAT-1` holds
//! a live run no second run may be created beside. The scope is built here, never from tool
//! arguments (I-1). `htui`'s reach in `Platform` is `htui`, `@platform` and `agy`: `R-ENT-1` (v2)
//! is its own, `W-PLT-1` (v1) the scope row's, `R-DRV-1` `agy`'s.

use chrono::{TimeDelta, Utc};
use htui_agent::driver::PermissionPolicy;
use htui_agent::event::PermissionOptionKind;
use htui_core::fixtures::ids;
use htui_core::model::{
    AcceptRequirementDraft, Claim, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart,
    DraftStatus, GraphSnapshot, Isolation, ItemId, NewRun, NewRunStep, Priority, ProjectId,
    RequirementDraftOp, RequirementDraftText, RunId, RunMode, SnapshotGraph, SnapshotSettings,
    StepId, StepRole, StoredRequirementDraft, Transport, WorkspaceId,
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
        topology: "sha256:tools-requirement-propose".to_owned(),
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

/// The requirement drafts of `run`, by number.
async fn requirement_drafts(store: &MemStore, run: RunId) -> Vec<StoredRequirementDraft> {
    DraftStore::run_requirement_drafts(store, run)
        .await
        .expect("the run's requirement drafts")
}

/// A `new` in `agy`'s `DRV` area.
fn new_in_agy() -> Value {
    json!({
        "kind": "new",
        "why": "The driver has no requirement for halting.",
        "scope": "agy",
        "area": "DRV",
        "body": "The driver halts a session on request.",
        "rationale": "People stop runs by hand.",
        "priority": "later",
    })
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// D6: `requirement_propose` is offered with an item, last in the table, and pre-approved under
/// `ask`; a fresh chat is neither offered nor served it.
#[tokio::test]
async fn requirement_propose_is_advertised_with_an_item_only() {
    let store = MemStore::demo();
    let host = host(&store);

    let (_chat, mut chat) = open(&host, fresh_chat_scope()).await;
    let names = chat.tool_names().await.expect("tools/list");
    assert!(
        !names.iter().any(|name| name == "requirement_propose"),
        "{names:?}"
    );
    assert_eq!(
        refused(&call(&mut chat, "requirement_propose", new_in_agy()).await),
        "unknown tool: requirement_propose"
    );

    let (lease, mut step) = open(&host, platform_step()).await;
    let names = step.tool_names().await.expect("tools/list");
    assert_eq!(
        names.last().map(String::as_str),
        Some("requirement_propose")
    );
    assert_eq!(
        names[names.len() - 2],
        "item_create",
        "appended after item_create"
    );
    assert_eq!(lease.tools, names, "the lease names what tools/list lists");
    let mut policy = PermissionPolicy::default();
    pre_approve(&mut policy, &lease);
    assert!(
        policy.rules.iter().any(|rule| {
            rule.matcher.tool_name.as_deref() == Some("mcp__htui__requirement_propose")
                && rule.answer == PermissionOptionKind::AllowOnce
        }),
        "{:?}",
        policy.rules
    );
}

/// D6: each kind answers its `draft:<n>` reference with what it is about, and the run's
/// requirement drafts hold it, pending, in the item drafts' number space.
#[tokio::test]
async fn propose_answers_the_reference_and_writes_a_pending_draft() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let item = ok(&call(
        &mut client,
        "item_create",
        json!({"title": "An item draft", "kind": "feat"}),
    )
    .await);
    assert_eq!(item["draft"], "draft:1");

    let new = ok(&call(&mut client, "requirement_propose", new_in_agy()).await);
    let drafts = requirement_drafts(&store, run).await;
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        new,
        json!({
            "draft": "draft:2",
            "draft_id": drafts[0].id,
            "kind": "new",
            "status": "pending",
            "scope": "agy",
            "parts": [{"project": "agy", "area": "DRV"}],
        })
    );
    let stored = &drafts[0];
    assert_eq!(stored.reference().to_string(), "draft:2");
    assert_eq!(stored.op, RequirementDraftOp::New);
    assert_eq!(stored.status, DraftStatus::Pending);
    assert_eq!(stored.project_id, ids::PROJECT_AGY);
    assert_eq!(stored.why, "The driver has no requirement for halting.");
    assert_eq!(stored.parts.len(), 1);
    assert_eq!(stored.parts[0].area_id, ids::AREA_DRV);
    assert_eq!(
        stored.parts[0].body,
        "The driver halts a session on request."
    );
    assert_eq!(stored.parts[0].rationale, "People stop runs by hand.");
    assert_eq!(stored.parts[0].priority, Priority::Later);
    assert_eq!(stored.step_id, Some(host_step(&store, run).await));

    let amend = ok(&call(
        &mut client,
        "requirement_propose",
        json!({
            "kind": "amend",
            "why": "The key is typed, never read.",
            "key": "R-ENT-1",
            "version": 2,
            "body": "Every item has a stable key.",
        }),
    )
    .await);
    assert_eq!(amend["draft"], "draft:3");
    assert_eq!(amend["kind"], "amend");
    assert_eq!(amend["scope"], "htui");
    assert_eq!(amend["key"], "R-ENT-1");
    assert_eq!(amend["version"], 2);
    assert!(amend.get("parts").is_none(), "{amend}");

    let withdraw = ok(&call(
        &mut client,
        "requirement_propose",
        json!({
            "kind": "withdraw",
            "why": "Nothing needs it.",
            "key": "W-PLT-1",
            "version": 1,
        }),
    )
    .await);
    assert_eq!(withdraw["draft"], "draft:4");
    assert_eq!(withdraw["scope"], "@platform");
    assert_eq!(withdraw["key"], "@platform:W-PLT-1");
    assert_eq!(withdraw["version"], 1);

    let split = ok(&call(
        &mut client,
        "requirement_propose",
        json!({
            "kind": "split",
            "why": "Two projects carry it.",
            "key": "W-PLT-1",
            "parts": [
                {"project": "agy", "area": "DRV", "body": "The driver halts."},
                {"project": "htui", "area": "ent", "body": "The TUI halts.", "priority": "later"},
            ],
        }),
    )
    .await);
    assert_eq!(split["draft"], "draft:5");
    assert_eq!(split["scope"], "@platform");
    assert_eq!(split["key"], "@platform:W-PLT-1");
    assert!(split.get("version").is_none(), "{split}");
    assert_eq!(
        split["parts"],
        json!([
            {"project": "agy", "area": "DRV"},
            {"project": "htui", "area": "ENT"},
        ])
    );

    let ops: Vec<RequirementDraftOp> = requirement_drafts(&store, run)
        .await
        .iter()
        .map(|draft| draft.op)
        .collect();
    assert_eq!(
        ops,
        [
            RequirementDraftOp::New,
            RequirementDraftOp::Amend,
            RequirementDraftOp::Withdraw,
            RequirementDraftOp::Split,
        ]
    );
}

/// The proposing step of `run`'s only step.
async fn host_step(store: &MemStore, run: RunId) -> StepId {
    htui_core::store::WorkerStore::run_steps(store, run)
        .await
        .expect("the run's steps")[0]
        .id
}

/// D6 order, over MCP: a refusal keeps its prefix and says one thing, and a refused call writes
/// nothing.
#[tokio::test]
async fn a_refused_proposal_reads_with_its_prefix_and_writes_nothing() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    for (args, expected) in [
        (
            json!({"why": "w", "kind": "delete"}),
            "invalid arguments: kind is new, amend, withdraw or split, not delete",
        ),
        (
            json!({"kind": "withdraw", "why": "w", "key": "R-ENT-1", "version": 2, "body": "b"}),
            "invalid arguments: withdraw does not take body",
        ),
        (
            json!({"kind": "amend", "why": "w", "key": "R-ENT-1"}),
            "invalid arguments: amend needs key and version",
        ),
        (
            json!({"kind": "new", "why": " ", "body": "b", "area": "ENT"}),
            "invalid arguments: why is empty",
        ),
        (
            json!({"kind": "new", "why": "w", "scope": "vulkan-tutorials", "area": "X", "body": "b"}),
            "out of scope: project vulkan-tutorials is not in this workspace",
        ),
        (
            json!({"kind": "amend", "why": "w", "key": "R-ENT-9", "version": 1, "body": "b"}),
            "out of scope: R-ENT-9 is not a requirement of this workspace",
        ),
        (
            json!({"kind": "new", "why": "w", "scope": "agy", "area": "XYZ", "body": "b"}),
            "invalid arguments: agy has no area XYZ; its areas: DRV",
        ),
        (
            json!({"kind": "split", "why": "w", "key": "R-ENT-1",
                   "parts": [{"project": "agy", "area": "DRV", "body": "b"}]}),
            "invalid arguments: split refines a workspace requirement; R-ENT-1 is a project's",
        ),
        (
            json!({"kind": "amend", "why": "w", "key": "R-ENT-1", "version": 1, "body": "b"}),
            "refused: R-ENT-1 is at version 2, not 1: read it again",
        ),
        (
            json!({"kind": "new", "why": "w", "scope": "agy", "area": "DRV",
                   "body": "b".repeat(16 * 1024 + 1)}),
            "refused: body is 16385 bytes, the limit is 16384",
        ),
    ] {
        assert_eq!(
            refused(&call(&mut client, "requirement_propose", args.clone()).await),
            expected,
            "{args}"
        );
    }
    for args in [
        json!({"kind": "new", "why": "w", "body": "b", "run_id": "r-1"}),
        json!({"kind": "new", "why": "w", "body": "b", "item_id": "i-1"}),
        json!({"kind": "new", "why": "w", "body": "b", "step": "s-1"}),
    ] {
        let unknown = call(&mut client, "requirement_propose", args.clone()).await;
        assert!(
            refused(&unknown).starts_with("invalid arguments: unknown field `"),
            "{args}: {}",
            unknown.text
        );
    }
    for (args, missing) in [
        (json!({"why": "w"}), "kind"),
        (json!({"kind": "new"}), "why"),
    ] {
        let result = call(&mut client, "requirement_propose", args).await;
        assert!(
            refused(&result).starts_with(&format!("invalid arguments: missing field `{missing}`")),
            "{}",
            result.text
        );
    }
    let bad_part = call(
        &mut client,
        "requirement_propose",
        json!({"kind": "split", "why": "w", "key": "W-PLT-1",
               "parts": [{"project": "agy", "area": "DRV", "body": "b", "extra": 1}]}),
    )
    .await;
    assert!(
        refused(&bad_part).starts_with("invalid arguments: unknown field `extra`"),
        "{}",
        bad_part.text
    );
    assert!(
        requirement_drafts(&store, run).await.is_empty(),
        "nothing written"
    );
}

/// D6 (`R-ID-7`, I-5): a credential in a draft's text is refused by rule, fail closed, and
/// nothing is written.
#[tokio::test]
async fn a_credential_in_the_text_refuses_and_writes_nothing() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    let leaked = format!("the key is {credential}");
    for args in [
        json!({"kind": "new", "why": leaked, "scope": "agy", "area": "DRV", "body": "b"}),
        json!({"kind": "new", "why": "w", "scope": "agy", "area": "DRV", "body": leaked}),
        json!({"kind": "new", "why": "w", "scope": "agy", "area": "DRV", "body": "b",
               "rationale": leaked}),
        json!({"kind": "amend", "why": "w", "key": "R-ENT-1", "version": 2, "body": leaked}),
        json!({"kind": "split", "why": "w", "key": "W-PLT-1",
               "parts": [{"project": "agy", "area": "DRV", "body": "b", "rationale": leaked}]}),
        json!({"kind": "split", "why": "w", "key": "W-PLT-1",
               "parts": [{"project": "agy", "area": "DRV", "body": leaked}]}),
    ] {
        let result = call(&mut client, "requirement_propose", args.clone()).await;
        assert!(
            refused(&result).starts_with("refused: the text matched credential rule "),
            "{args}: {}",
            result.text
        );
        assert!(!result.text.contains(credential), "{}", result.text);
    }
    assert!(requirement_drafts(&store, run).await.is_empty());
}

/// D9 (`R-ID-6`): a pending draft is no requirement. `requirement_read` and `requirement_query`
/// answer the same bytes before and after a run proposes every kind against what they show.
#[tokio::test]
async fn a_pending_draft_leaves_requirement_read_and_query_unchanged() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let reads = async |client: &mut McpClient| {
        let mut answers = Vec::new();
        for key in ["R-ENT-1", "R-ENT-2", "W-PLT-1", "agy:R-DRV-1"] {
            let result = call(client, "requirement_read", json!({"key": key})).await;
            assert!(!result.is_error, "{key}: {}", result.text);
            answers.push(result.text);
        }
        for args in [
            json!({}),
            json!({"text": "halts"}),
            json!({"project": "agy"}),
        ] {
            let result = call(client, "requirement_query", args).await;
            assert!(!result.is_error, "{}", result.text);
            answers.push(result.text);
        }
        answers
    };
    let before = reads(&mut client).await;
    for args in [
        new_in_agy(),
        json!({"kind": "amend", "why": "w", "key": "R-ENT-1", "version": 2, "body": "halts"}),
        json!({"kind": "withdraw", "why": "w", "key": "R-ENT-2", "version": 1}),
        json!({"kind": "split", "why": "w", "key": "W-PLT-1",
               "parts": [{"project": "agy", "area": "DRV", "body": "The driver halts."}]}),
        json!({"kind": "new", "why": "w", "scope": "@platform", "refines": "W-PLT-1",
               "body": "A nested halt."}),
    ] {
        ok(&call(&mut client, "requirement_propose", args).await);
    }
    assert_eq!(reads(&mut client).await, before, "byte for byte");
}

/// D10 (`R-ID-6`): the proposing run's session lists its requirement drafts on its own item, by
/// number with `why`'s absence and what became of each; a decided one says so.
#[tokio::test]
async fn item_read_shows_the_run_s_requirement_drafts_to_its_own_run_only() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_a, mut a) = open(&host, scope).await;

    let new = ok(&call(&mut a, "requirement_propose", new_in_agy()).await);
    let amend = ok(&call(
        &mut a,
        "requirement_propose",
        json!({"kind": "amend", "why": "Keys are typed.", "key": "R-ENT-1", "version": 2,
               "body": "Every item has a stable key of the form PREFIX-N, typed by people."}),
    )
    .await);
    let withdraw = ok(&call(
        &mut a,
        "requirement_propose",
        json!({"kind": "withdraw", "why": "Nothing needs it.", "key": "R-ENT-2", "version": 1}),
    )
    .await);
    let split = ok(&call(
        &mut a,
        "requirement_propose",
        json!({"kind": "split", "why": "Two projects carry it.", "key": "W-PLT-1",
               "parts": [{"project": "agy", "area": "DRV", "body": "The driver halts."}]}),
    )
    .await);

    let own = ok(&call(&mut a, "item_read", json!({})).await);
    let author = json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"});
    assert_eq!(
        own["requirement_drafts"],
        json!([
            {"draft": new["draft"], "kind": "new", "scope": "agy", "status": "pending",
             "author": author},
            {"draft": amend["draft"], "kind": "amend", "scope": "htui", "key": "R-ENT-1",
             "version": 2, "status": "pending", "author": author},
            {"draft": withdraw["draft"], "kind": "withdraw", "scope": "htui", "key": "R-ENT-2",
             "version": 1, "status": "pending", "author": author},
            {"draft": split["draft"], "kind": "split", "scope": "@platform",
             "key": "@platform:W-PLT-1", "status": "pending", "author": author},
        ]),
        "{own}"
    );
    assert!(own.get("requirement_drafts_truncated").is_none(), "{own}");
    assert!(own.get("drafts").is_none(), "no item draft: {own}");
    let by_key = ok(&call(&mut a, "item_read", json!({"key": "ANA-2"})).await);
    assert_eq!(by_key["requirement_drafts"], own["requirement_drafts"]);
    let other = ok(&call(&mut a, "item_read", json!({"key": "FEAT-1"})).await);
    assert!(
        other.get("requirement_drafts").is_none(),
        "another item: {other}"
    );

    // A person decides three of them.
    let stored = requirement_drafts(&store, run).await;
    let accepted_new = DraftStore::accept_requirement_draft(
        &store,
        AcceptRequirementDraft {
            draft: stored[0].id,
            decided_by: ids::USER,
            box_id: None,
            texts: vec![RequirementDraftText {
                position: 0,
                body: "The driver halts a session on request.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
            }],
        },
    )
    .await
    .expect("the new is accepted");
    let minted = &accepted_new.minted[0];
    assert_eq!(minted.key, "R-DRV-2");
    DraftStore::accept_requirement_draft(
        &store,
        AcceptRequirementDraft {
            draft: stored[1].id,
            decided_by: ids::USER,
            box_id: None,
            texts: vec![RequirementDraftText {
                position: 0,
                body: "Every item has a stable key, typed by people.".to_owned(),
                rationale: "Keys are what people type.".to_owned(),
                priority: Priority::Must,
            }],
        },
    )
    .await
    .expect("the amend is accepted");
    DraftStore::reject_requirement_draft(
        &store,
        stored[2].id,
        ids::USER,
        Some("R-ENT-2 stays.".to_owned()),
    )
    .await
    .expect("the withdraw is rejected");

    let decided = ok(&call(&mut a, "item_read", json!({})).await);
    let views = decided["requirement_drafts"].as_array().expect("an array");
    assert_eq!(views.len(), 4);
    assert_eq!(views[0]["status"], "accepted");
    assert_eq!(views[0]["keys"], json!(["agy:R-DRV-2"]));
    assert_eq!(views[1]["status"], "accepted");
    assert_eq!(views[1]["version_written"], 3);
    assert_eq!(views[2]["status"], "rejected");
    assert_eq!(views[2]["reason"], "R-ENT-2 stays.");
    assert_eq!(views[3]["status"], "pending");
    for view in views {
        assert!(
            view.get("why").is_none(),
            "the why is the agent's own: {view}"
        );
        assert!(view.get("body").is_none(), "{view}");
    }
}

/// D9, D10 (`R-ID-6`): a session of another run of the same item reads no requirement draft of
/// the first, and numbers its own after it.
#[tokio::test]
async fn another_run_never_sees_them() {
    let store = MemStore::demo();
    let scope_a = ana_step(&store).await;
    let run_a = scope_a.run_id;
    let host = host(&store);
    let (_a, mut a) = open(&host, scope_a).await;
    ok(&call(&mut a, "requirement_propose", new_in_agy()).await);
    let own = ok(&call(&mut a, "item_read", json!({})).await);
    assert_eq!(own["requirement_drafts"][0]["draft"], "draft:1", "{own}");

    WriteStore::fail_run(&store, run_a, "ended", Utc::now())
        .await
        .expect("run A ends");
    let scope_b = ana_step(&store).await;
    let run_b = scope_b.run_id;
    let (_b, mut b) = open(&host, scope_b).await;
    let theirs = ok(&call(&mut b, "item_read", json!({})).await);
    assert!(theirs.get("requirement_drafts").is_none(), "{theirs}");
    assert!(theirs.get("drafts").is_none(), "{theirs}");
    let text = "halts a session";
    for (name, args) in [
        ("requirement_query", json!({"text": text})),
        ("item_query", json!({"text": text})),
    ] {
        let page = ok(&call(&mut b, name, args).await);
        assert_eq!(page["total"], 0, "{name}: {page}");
    }

    let proposed = ok(&call(&mut b, "requirement_propose", new_in_agy()).await);
    assert_eq!(proposed["draft"], "draft:2");
    let mine = ok(&call(&mut b, "item_read", json!({})).await);
    assert_eq!(
        mine["requirement_drafts"]
            .as_array()
            .expect("an array")
            .len(),
        1
    );
    assert_eq!(mine["requirement_drafts"][0]["draft"], "draft:2");
    assert_eq!(requirement_drafts(&store, run_b).await.len(), 1);
    let still = ok(&call(&mut a, "item_read", json!({})).await);
    assert_eq!(
        still["requirement_drafts"], own["requirement_drafts"],
        "run A's own list is its own"
    );
}

/// D5, D6: a session whose lease is lost writes no requirement draft, and the 21st requirement
/// draft of a run is refused (the item drafts count apart).
#[tokio::test]
async fn the_cap_and_a_lost_fence_read_as_refused_and_fenced() {
    let store = MemStore::demo();
    let scope = ana_step(&store).await;
    let run = scope.run_id;
    let host = host(&store);
    let lost = ToolScope {
        fence: StepFence::Lease(Uuid::new_v4()),
        ..scope.clone()
    };
    let (_lost_lease, mut lost_client) = open(&host, lost).await;
    assert_eq!(
        refused(&call(&mut lost_client, "requirement_propose", new_in_agy()).await),
        "fenced: lease lost"
    );
    assert!(requirement_drafts(&store, run).await.is_empty());

    let (_lease, mut client) = open(&host, scope).await;
    for n in 0..20 {
        let mut args = new_in_agy();
        args["body"] = json!(format!("Requirement {n}."));
        ok(&call(&mut client, "requirement_propose", args).await);
    }
    assert_eq!(
        refused(&call(&mut client, "requirement_propose", new_in_agy()).await),
        "refused: this run has proposed 20 requirement drafts, the most a run may"
    );
    assert_eq!(requirement_drafts(&store, run).await.len(), 20);
    ok(&call(
        &mut client,
        "item_create",
        json!({"title": "An item draft", "kind": "feat"}),
    )
    .await);
}

// ---------------------------------------------------------------------------------------------
// A workspace coordinator's turn (MOD-136 M4 T6, S4)
// ---------------------------------------------------------------------------------------------

/// The Platform workspace's coordinator.
const PLATFORM: CoordinatorOwner = CoordinatorOwner::Workspace {
    workspace: ids::WORKSPACE_PLATFORM,
    scope_row: ids::PROJECT_SCOPE_PLATFORM,
};

/// A coordinator turn of `owner` started on the store, and the scope of its one step: no item, no
/// lease, the reach of its owner's project and workspace.
async fn coordinator_scope(store: &MemStore, owner: CoordinatorOwner) -> ToolScope {
    let spec = CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    assert_eq!(
        store
            .start_coordinator_run(&spec)
            .await
            .expect("the turn starts"),
        CoordinatorStart::Started
    );
    ToolScope {
        run_id: spec.run_id,
        step_id: spec.step_id,
        project_id: owner.project(),
        workspace_id: owner.workspace(),
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        coordinator: Some(owner),
        ..platform_step()
    }
}

/// S4: a workspace coordinator splits a workspace requirement across its member projects: one
/// pending requirement draft with both parts, written by the turn's step.
#[tokio::test]
async fn a_workspace_coordinator_proposes_a_split_of_a_workspace_requirement() {
    let store = MemStore::demo();
    let scope = coordinator_scope(&store, PLATFORM).await;
    let (run, step) = (scope.run_id, scope.step_id);
    let host = host(&store);
    let (lease, mut client) = open(&host, scope).await;
    assert!(
        lease.tools.iter().any(|tool| tool == "requirement_propose"),
        "{:?}",
        lease.tools
    );

    let split = ok(&call(
        &mut client,
        "requirement_propose",
        json!({
            "kind": "split",
            "why": "Two projects carry it.",
            "key": "W-PLT-1",
            "parts": [
                {"project": "agy", "area": "DRV", "body": "The driver halts."},
                {"project": "htui", "area": "ent", "body": "The TUI halts.", "priority": "later"},
            ],
        }),
    )
    .await);
    let drafts = requirement_drafts(&store, run).await;
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert_eq!(
        split,
        json!({
            "draft": drafts[0].reference().to_string(),
            "draft_id": drafts[0].id,
            "kind": "split",
            "status": "pending",
            "scope": "@platform",
            "key": "W-PLT-1",
            "parts": [
                {"project": "agy", "area": "DRV"},
                {"project": "htui", "area": "ENT"},
            ],
        })
    );
    assert_eq!(drafts[0].op, RequirementDraftOp::Split);
    assert_eq!(drafts[0].status, DraftStatus::Pending);
    assert_eq!(drafts[0].step_id, Some(step));
    let projects: Vec<ProjectId> = drafts[0].parts.iter().map(|part| part.project_id).collect();
    assert_eq!(projects, [ids::PROJECT_AGY, ids::PROJECT_HTUI]);
}

/// S4: a workspace coordinator proposes a `new` requirement in its scope row.
#[tokio::test]
async fn a_workspace_coordinator_proposes_a_new_requirement_in_its_scope_row() {
    let store = MemStore::demo();
    let scope = coordinator_scope(&store, PLATFORM).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    let new = ok(&call(
        &mut client,
        "requirement_propose",
        json!({
            "kind": "new",
            "why": "The workspace has no requirement for halting.",
            "scope": "@platform",
            "area": "PLT",
            "body": "Every project halts a session on request.",
        }),
    )
    .await);
    let drafts = requirement_drafts(&store, run).await;
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert_eq!(new["kind"], "new");
    assert_eq!(new["status"], "pending");
    assert_eq!(new["scope"], "@platform");
    assert_eq!(drafts[0].project_id, ids::PROJECT_SCOPE_PLATFORM);
    assert_eq!(drafts[0].op, RequirementDraftOp::New);
}

/// S4: a workspace coordinator's amend or withdraw is the store's refusal, in the store's
/// sentence: it amends through a citation of an item, and nothing is written.
#[tokio::test]
async fn a_workspace_coordinators_amend_is_refused_with_the_stores_sentence() {
    let store = MemStore::demo();
    let scope = coordinator_scope(&store, PLATFORM).await;
    let run = scope.run_id;
    let host = host(&store);
    let (_lease, mut client) = open(&host, scope).await;

    for args in [
        json!({"kind": "amend", "why": "w", "key": "W-PLT-1", "version": 1, "body": "b"}),
        json!({"kind": "withdraw", "why": "w", "key": "W-PLT-1", "version": 1}),
    ] {
        assert_eq!(
            refused(&call(&mut client, "requirement_propose", args).await),
            format!(
                "refused: {}",
                htui_core::store::draft::coordinator_amend_needs_an_item()
            )
        );
    }
    assert!(requirement_drafts(&store, run).await.is_empty());
}
