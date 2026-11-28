//! MOD-136 M2 T6, T7, T8: the coordinator's two reads, `run_query` and `waiting_query`, its three
//! proposals, `follow_up_propose`, `resolution_propose` and `citation_propose`, and its enqueue
//! request, `item_enqueue`, through `McpHost::client` (M2 S4, S7, S8, S9, S10; `R-ORCH-14`,
//! `R-MCP-1`, `R-ID-6`).
//!
//! The host is `McpHost<Backend>` over a `MemStore::demo()`, as `tools_read.rs` hosts it. A
//! coordinator's scope is a turn M1's `start_coordinator_run` minted on a demo project, opened with
//! `StepFence::Unleased`, no item, `coordinator: Some(owner)`. The demo's `htui` holds an item in
//! nearly every display state, so the reads are checked against it: the below set is the owner's
//! own project (M2), never `agy` or the `@platform` scope row beside it in the workspace.

use std::sync::{Arc, Mutex};

use chrono::{TimeDelta, Utc};
use htui_core::fixtures::ids;
use htui_core::model::{
    CitationAction, Claim, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart, DraftId,
    GraphSnapshot, IntegrateMode, IntegrateSnapshot, IntegrationState, Isolation, ItemId,
    ItemKindId, ItemState, NewDraft, NewItem, NewRepo, NewRun, NewRunStep, NewStatusRequest,
    ProjectId, Repo, RepoId, Requirement, RunId, RunMode, RunStatus, RunStepCommit,
    STATUS_REQUEST_REASON_MAX, SnapshotGraph, SnapshotSettings, Status, StatusRequestId, StepId,
    StepRole, StepStatus, Transport, Vcs, WorkspaceId,
};
use htui_core::prompt::coordinator::RELAY_TEXT_MAX;
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{DraftStore, MemStore, ReadStore, StepFence, WriteStore};
use htui_mcp::protocol::CallResult;
use htui_mcp::{ENV_TOKEN, McpClient, McpHost};
use htui_orch::tools::{
    ASKING_TOOLS, RelayFrom, RelayFuture, RelayedOpened, RunStarter, StartFuture, ToolHost,
    ToolLease, ToolScope, TurnRelayer,
};
use htui_store::Backend;
use serde_json::{Value, json};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// `htui`'s own coordinator: the owner every case but the workspace one uses.
const HTUI: CoordinatorOwner = CoordinatorOwner::Project(ids::PROJECT_HTUI);

/// The Platform workspace's coordinator (its scope row and, since M4, its member projects).
const PLATFORM: CoordinatorOwner = CoordinatorOwner::Workspace {
    workspace: ids::WORKSPACE_PLATFORM,
    scope_row: ids::PROJECT_SCOPE_PLATFORM,
};

/// A phase step's scope in `htui` on `item`; the run and step need not exist for a read.
fn step_scope(item: ItemId) -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: ids::PROJECT_HTUI,
        workspace_id: None,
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

/// A coordinator turn of `owner` started on the store, and the scope of its one step: no item, no
/// lease, the reach of its owner's project and workspace (`workspace_id: owner.workspace()`).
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
        ..step_scope(ids::HTUI_ANA_2)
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

/// The smallest snapshot `create_run` accepts, freezing `integrate`.
fn snapshot(integrate: &[&Repo]) -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:tools-coordinator".to_owned(),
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
        integrate: integrate
            .iter()
            .map(|repo| {
                (
                    repo.id,
                    IntegrateSnapshot {
                        mode: IntegrateMode::Push,
                        remote: repo.remote_url.clone().expect("a remote"),
                        target_branch: repo.default_branch.clone().expect("a branch"),
                        run_branch: None,
                    },
                )
            })
            .collect(),
        toolbox: None,
    }
}

/// A repo of `htui` named `name`, with a remote and a branch.
async fn repo(store: &MemStore, name: &str) -> Repo {
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: Some(format!("git@example.invalid:{name}.git")),
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: Vcs::Git,
        })
        .await
        .expect("a repo")
}

/// A new item of `project` that no run holds.
async fn mint(store: &MemStore, project: ProjectId, kind: ItemKindId) -> (ItemId, String) {
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: project,
            kind_id: kind,
            title: "a coordinator fixture".to_owned(),
            body: String::new(),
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

/// A graph run of `item` in `project` claimed by a fresh owner, with one step, its snapshot freezing
/// `integrate`; `committed` repos got a commit. It is left running: the leased scope of its step.
async fn running_run(
    store: &MemStore,
    project: ProjectId,
    item: ItemId,
    integrate: &[&Repo],
    committed: &[&Repo],
) -> ToolScope {
    let owner = Uuid::new_v4();
    let run = RunId::new();
    store
        .create_run(NewRun {
            workspace_id: None,
            id: run,
            project_id: project,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot(integrate),
            repo_scope: integrate.iter().map(|repo| repo.id).collect(),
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
    let at = Utc::now();
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect("the step runs")
    );
    let commits: Vec<RunStepCommit> = committed
        .iter()
        .map(|repo| RunStepCommit {
            run_step_id: step,
            repo_id: repo.id,
            before_hash: "0".repeat(40),
            after_hash: Some("1".repeat(40)),
        })
        .collect();
    store
        .record_commits(StepFence::Lease(owner), step, &commits)
        .await
        .expect("the commits are recorded");
    ToolScope {
        run_id: run,
        step_id: step,
        project_id: project,
        fence: StepFence::Lease(owner),
        ..step_scope(item)
    }
}

/// `running_run`, then finished: `to` with its step done (a failed run keeps `boom`).
async fn finished_run(
    store: &MemStore,
    project: ProjectId,
    item: ItemId,
    integrate: &[&Repo],
    to: RunStatus,
) -> RunId {
    let scope = running_run(store, project, item, integrate, integrate).await;
    let at = Utc::now();
    assert!(
        store
            .transition_step(scope.step_id, StepStatus::Running, StepStatus::Done, at)
            .await
            .expect("the step finishes")
    );
    let failure = (to == RunStatus::Failed).then_some("boom: the box ran out of disk");
    store
        .finish_run(scope.run_id, to, failure, at)
        .await
        .expect("the run finishes");
    scope.run_id
}

/// The `key`s of an answer's `field` list.
fn keys(answer: &Value, field: &str) -> Vec<String> {
    answer[field]
        .as_array()
        .unwrap_or_else(|| panic!("{field} is a list: {answer}"))
        .iter()
        .map(|row| row["key"].as_str().expect("a key").to_owned())
        .collect()
}

/// The row of `key` in an answer's `field` list.
fn row<'a>(answer: &'a Value, field: &str, key: &str) -> &'a Value {
    answer[field]
        .as_array()
        .expect("a list")
        .iter()
        .find(|row| row["key"] == key)
        .unwrap_or_else(|| panic!("no {key} in {field}: {answer}"))
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// S7: a coordinator's scope is offered `run_query` and `waiting_query` and none of the item
/// tools; an item step and a fresh chat are offered neither, and a call from a step is refused as
/// a tool the session does not have.
#[tokio::test]
async fn the_two_reads_are_offered_to_a_coordinator_turn_alone() {
    let store = MemStore::demo();
    let host = host(&store);

    let (_turn, mut turn) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let names = turn.tool_names().await.expect("tools/list");
    for offered in ["run_query", "waiting_query", "item_query", "item_read"] {
        assert!(
            names.iter().any(|name| name == offered),
            "{offered}: {names:?}"
        );
    }
    for withheld in ["note_add", "item_create", "item_status", "transcript_read"] {
        assert!(
            !names.iter().any(|name| name == withheld),
            "{withheld} needs an item: {names:?}"
        );
    }

    let fresh_chat = ToolScope {
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        ..step_scope(ids::HTUI_ANA_2)
    };
    for (shape, scope) in [
        ("item step", step_scope(ids::HTUI_ANA_2)),
        ("fresh chat", fresh_chat),
    ] {
        let (_lease, mut client) = open(&host, scope).await;
        let names = client.tool_names().await.expect("tools/list");
        for tool in ["run_query", "waiting_query"] {
            assert!(!names.iter().any(|name| name == tool), "{shape}: {names:?}");
            assert_eq!(
                refused(&call(&mut client, tool, json!({})).await),
                format!("unknown tool: {tool}"),
                "{shape}"
            );
        }
    }
}

/// S8: the items below with a non-cancelled graph run and not closed, by attention then key, each
/// with its state word, its latest run and its integration records by repo name; a closed item and
/// an item with no run are not listed, nor is the coordinator's own turn, nor another project's.
#[tokio::test]
async fn run_query_lists_the_items_below_by_attention_with_their_records() {
    let store = MemStore::demo();
    let web = repo(&store, "web").await;
    // ANA-2 holds no run in the demo: a done run with a pending record puts it in `landing`.
    finished_run(
        &store,
        ids::PROJECT_HTUI,
        ids::HTUI_ANA_2,
        &[&web],
        RunStatus::Done,
    )
    .await;
    let (_idle, idle_key) = mint(&store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await;
    // A blocked item that holds a run is listed; the demo's blocked FEAT-2 holds none.
    let (stuck, stuck_key) = mint(&store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await;
    finished_run(&store, ids::PROJECT_HTUI, stuck, &[], RunStatus::Done).await;
    assert!(
        store
            .transition(stuck, Status::Open, Status::Blocked)
            .await
            .expect("a transition")
    );
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let answer = ok(&call(&mut client, "run_query", json!({})).await);
    let listed = keys(&answer, "runs");
    for held in ["TOOL-1", "CLEAN-1", "FEAT-1", "ANA-2", "FEAT-3", "ANA-1"] {
        assert!(listed.iter().any(|key| key == held), "{held}: {listed:?}");
    }
    assert!(
        listed.contains(&stuck_key),
        "blocked, with a run: {listed:?}"
    );
    assert_eq!(row(&answer, "runs", &stuck_key)["state"], "blocked");
    assert!(!listed.contains(&"FIX-1".to_owned()), "closed: {listed:?}");
    assert!(
        !listed.contains(&"FEAT-2".to_owned()),
        "blocked, no run: {listed:?}"
    );
    assert!(!listed.contains(&idle_key), "no run: {listed:?}");
    assert!(
        listed
            .iter()
            .all(|key| !key.contains(':') && !key.contains("coordinator")),
        "the owner's own project, bare keys: {listed:?}"
    );
    assert_eq!(answer["total"], listed.len());
    assert!(answer.get("next_cursor").is_none(), "{answer}");

    // The attention order: `ItemState::ALL`, then the key.
    let rank = |word: &str| {
        ItemState::ALL
            .iter()
            .position(|state| state.word() == word)
            .unwrap_or_else(|| panic!("a state word: {word}"))
    };
    let states: Vec<usize> = answer["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .map(|run| rank(run["state"].as_str().expect("a state")))
        .collect();
    assert!(
        states.windows(2).all(|pair| pair[0] <= pair[1]),
        "{states:?}"
    );

    let needs_you = row(&answer, "runs", "TOOL-1");
    assert_eq!(needs_you["state"], "needs you");
    assert_eq!(needs_you["run"]["status"], "awaiting_approval");
    assert_eq!(needs_you["integrations"], json!([]));

    let failed = row(&answer, "runs", "CLEAN-1");
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["run"]["status"], "failed");
    assert!(failed["run"]["queued_at"].is_string(), "{failed}");
    assert!(failed["run"]["mode"].is_string(), "{failed}");

    let landing = row(&answer, "runs", "ANA-2");
    assert_eq!(landing["state"], "landing");
    assert_eq!(landing["run"]["status"], "done");
    assert_eq!(
        landing["integrations"],
        json!([{
            "repo": "web",
            "mode": "push",
            "state": IntegrationState::Pending,
            "target_branch": "main",
        }])
    );
    assert_eq!(landing["title"], store_title(&store, ids::HTUI_ANA_2).await);

    // A failure's text rides in the latest run, capped.
    let failed_run = finished_run(
        &store,
        ids::PROJECT_HTUI,
        mint(&store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await.0,
        &[],
        RunStatus::Failed,
    )
    .await;
    let again = ok(&call(&mut client, "run_query", json!({"limit": 50})).await);
    let failures: Vec<&Value> = again["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .filter_map(|run| run["run"].get("failure"))
        .collect();
    assert!(
        failures.contains(&&json!("boom: the box ran out of disk")),
        "{failed_run}: {failures:?}"
    );
}

/// The stored title of `item`.
async fn store_title(store: &MemStore, item: ItemId) -> String {
    store
        .item(item)
        .await
        .expect("a read")
        .expect("the item")
        .title
}

/// S8: `limit` pages by an opaque cursor over the same order; the pages join to the whole list;
/// a bad limit, a cursor this read did not hand out and an unknown argument are refused.
#[tokio::test]
async fn run_query_pages_by_cursor_and_refuses_what_it_did_not_hand_out() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let whole = ok(&call(&mut client, "run_query", json!({"limit": 50})).await);
    let all = keys(&whole, "runs");
    assert!(all.len() > 2, "{all:?}");

    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"limit": 1});
        if let Some(at) = &cursor {
            args["cursor"] = json!(at);
        }
        let page = ok(&call(&mut client, "run_query", args).await);
        assert_eq!(page["runs"].as_array().expect("runs").len(), 1, "{page}");
        assert_eq!(page["total"], all.len());
        paged.extend(keys(&page, "runs"));
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(paged, all, "the pages join to the whole list");

    for limit in [json!(0), json!(51), json!(-1), json!(2.5)] {
        assert_eq!(
            refused(&call(&mut client, "run_query", json!({"limit": limit})).await),
            "invalid arguments: limit is 1 to 50",
            "{limit}"
        );
    }
    for cursor in ["q:1", "r:", "r:not-an-item", "x"] {
        assert_eq!(
            refused(&call(&mut client, "run_query", json!({"cursor": cursor})).await),
            "invalid arguments: unknown cursor",
            "{cursor}"
        );
    }
    let unknown = call(&mut client, "run_query", json!({"project": "agy"})).await;
    assert!(
        refused(&unknown).starts_with("invalid arguments: unknown field `project`"),
        "{}",
        unknown.text
    );
}

/// S8, S10, MOD-136 M4 S3: a workspace's coordinator reads its scope row's items, bare, and its
/// member projects' items beside them, qualified by project, in attention order; the waiting list
/// names a member's coordinator draft by its reference alone.
#[tokio::test]
async fn a_workspace_coordinator_reads_its_members_items() {
    const TITLE: &str = "TITLE-MARKER-71ce";
    let store = MemStore::demo();
    let (scope_item, scope_key) = mint(
        &store,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::KIND_SCOPE_PLATFORM_WS,
    )
    .await;
    let (member_item, member_key) = mint(&store, ids::PROJECT_AGY, ids::KIND_AGY_FEAT).await;
    for (project, item) in [
        (ids::PROJECT_SCOPE_PLATFORM, scope_item),
        (ids::PROJECT_AGY, member_item),
    ] {
        finished_run(&store, project, item, &[], RunStatus::Failed).await;
    }
    let member = format!("agy:{member_key}");
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, PLATFORM).await).await;

    let answer = ok(&call(&mut client, "run_query", json!({"limit": 50})).await);
    let listed = keys(&answer, "runs");
    assert!(listed.contains(&scope_key), "{listed:?}");
    assert!(listed.contains(&member), "{listed:?}");
    assert!(
        listed.iter().any(|key| key.starts_with("htui:")),
        "every member's items, qualified: {listed:?}"
    );
    assert_eq!(row(&answer, "runs", &scope_key)["state"], "failed");
    assert_eq!(row(&answer, "runs", &member)["state"], "failed");
    let at = |key: &str| listed.iter().position(|listed| listed == key).expect(key);
    assert!(
        at(&scope_key) < at(&member),
        "the scope row's, then the member's, among equals: {listed:?}"
    );

    let draft = ok(&call(
        &mut client,
        "follow_up_propose",
        json!({"for": member, "title": TITLE, "kind": "feat"}),
    )
    .await);
    let waiting = call(&mut client, "waiting_query", json!({})).await;
    assert!(!waiting.text.contains(TITLE), "{}", waiting.text);
    let waiting = ok(&waiting);
    assert_eq!(row(&waiting, "waiting", &member)["reason"], "failed");
    // The coordinator's own draft is listed by the coordinator's name and its reference, never
    // its text.
    let rows = waiting["waiting"]
        .as_array()
        .expect("waiting")
        .iter()
        .filter(|line| line["reason"] == "draft")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1, "{waiting}");
    assert_eq!(rows[0]["key"], "@platform coordinator");
    assert_eq!(rows[0]["by"], "@platform coordinator");
    assert_eq!(rows[0]["draft"], draft["draft"]);
}

/// S8, S10: the waiting list names an item by the state a person acts on, and the proposals of an
/// item run by their reference; no proposal's title, body or reason is in the answer.
#[tokio::test]
async fn waiting_query_lists_what_waits_and_withholds_every_proposals_text() {
    const TITLE: &str = "TITLE-MARKER-4f1c";
    const BODY: &str = "BODY-MARKER-9b2e";
    const REASON: &str = "REASON-MARKER-3d7a";
    let store = MemStore::demo();
    // ANA-2 is free: a running run proposes a draft and a request to close it.
    let step = running_run(&store, ids::PROJECT_HTUI, ids::HTUI_ANA_2, &[], &[]).await;
    let draft = DraftStore::propose_draft(
        &store,
        step.fence,
        NewDraft {
            id: DraftId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: TITLE.to_owned(),
            body: BODY.to_owned(),
            step: step.step_id,
        },
    )
    .await
    .expect("a draft");
    DraftStore::propose_status_request(
        &store,
        step.fence,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(htui_core::model::Resolution::Done),
            reason: REASON.to_owned(),
            step: step.step_id,
        },
    )
    .await
    .expect("a request");
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let result = call(&mut client, "waiting_query", json!({})).await;
    let answer = ok(&result);
    for marker in [TITLE, BODY, REASON] {
        assert!(
            !result.text.contains(marker),
            "{marker} leaked: {}",
            result.text
        );
    }
    assert_eq!(answer["total"], keys(&answer, "waiting").len());

    let reasons = |key: &str| -> Vec<String> {
        answer["waiting"]
            .as_array()
            .expect("waiting")
            .iter()
            .filter(|line| line["key"] == key)
            .map(|line| line["reason"].as_str().expect("a reason").to_owned())
            .collect()
    };
    assert_eq!(reasons("FEAT-2"), ["blocked"]);
    assert_eq!(reasons("ANA-1"), ["close-out"]);
    assert_eq!(reasons("TOOL-1"), ["needs you"]);
    assert_eq!(reasons("CLEAN-1"), ["failed"]);
    assert_eq!(reasons("ANA-2"), ["draft", "status request"]);
    assert!(reasons("FEAT-1").is_empty(), "running waits on nobody");
    assert!(reasons("FIX-1").is_empty(), "closed waits on nobody");

    let proposed = answer["waiting"]
        .as_array()
        .expect("waiting")
        .iter()
        .filter(|line| line["key"] == "ANA-2")
        .collect::<Vec<_>>();
    assert_eq!(proposed[0]["draft"], draft.reference().to_string());
    assert_eq!(proposed[0]["by"], "implement 0.1");
    assert!(proposed[0]["since"].is_string(), "{}", proposed[0]);
    assert!(proposed[1].get("draft").is_none(), "{}", proposed[1]);
    assert_eq!(proposed[1]["by"], "implement 0.1");
    let blocked = row(&answer, "waiting", "FEAT-2");
    assert!(
        blocked.get("by").is_none() && blocked.get("draft").is_none(),
        "{blocked}"
    );

    // By key, then reason: `TOOL-1` (`needs you`) sorts after `ANA` and `CLEAN`, never among `agy`.
    let listed = keys(&answer, "waiting");
    let mut sorted = listed.clone();
    sorted.sort_by_key(|key| {
        let (prefix, number) = key.rsplit_once('-').expect("a key");
        (prefix.to_owned(), number.parse::<i32>().expect("a number"))
    });
    assert_eq!(listed, sorted, "by key");
    assert!(listed.iter().all(|key| !key.contains(':')), "{listed:?}");
}

/// S8: the waiting list pages by an opaque cursor as `run_query` does, and refuses a foreign one.
#[tokio::test]
async fn waiting_query_pages_by_cursor() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let whole = ok(&call(&mut client, "waiting_query", json!({"limit": 50})).await);
    let all = keys(&whole, "waiting");
    assert!(all.len() > 2, "{all:?}");
    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"limit": 2});
        if let Some(at) = &cursor {
            args["cursor"] = json!(at);
        }
        let page = ok(&call(&mut client, "waiting_query", args).await);
        paged.extend(keys(&page, "waiting"));
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(paged, all);
    assert_eq!(
        refused(&call(&mut client, "waiting_query", json!({"cursor": "q:1"})).await),
        "invalid arguments: unknown cursor"
    );
    assert_eq!(
        refused(&call(&mut client, "waiting_query", json!({"limit": 0})).await),
        "invalid arguments: limit is 1 to 50"
    );
}

// ---------------------------------------------------------------------------------------------
// The three proposals (T7)
// ---------------------------------------------------------------------------------------------

/// The coordinator's three proposal tools, in table order.
const PROPOSALS: [&str; 3] = [
    "follow_up_propose",
    "resolution_propose",
    "citation_propose",
];

/// `ENT-1`'s head: `ANA-1` cites it as `addresses` at an older version, so that citation is suspect.
async fn ent_1(store: &MemStore) -> Requirement {
    htui_core::store::WorkerStore::requirement(store, ids::REQ_ENT_1)
        .await
        .expect("a read")
        .expect("ENT-1 exists")
}

/// A `citation_propose` call for `ANA-1`'s suspect `addresses` citation of `ENT-1`, as its reader saw it.
fn citation_args(head: &Requirement, action: &str) -> Value {
    json!({
        "for": "ANA-1",
        "requirement": head.key,
        "kind": "addresses",
        "version": head.version,
        "action": action,
        "rationale": "The citation still holds.",
    })
}

/// S7: a coordinator's scope is offered the three proposal tools; an item step and a fresh chat
/// are offered none, and a call from one is refused as a tool the session does not have.
#[tokio::test]
async fn the_three_proposals_are_offered_to_a_coordinator_turn_alone() {
    let store = MemStore::demo();
    let host = host(&store);

    let (_turn, mut turn) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let names = turn.tool_names().await.expect("tools/list");
    for tool in PROPOSALS {
        assert!(names.iter().any(|name| name == tool), "{tool}: {names:?}");
    }
    let position = |tool: &str| names.iter().position(|name| name == tool).expect(tool);
    assert!(
        position("waiting_query") < position("follow_up_propose")
            && position("follow_up_propose") < position("resolution_propose")
            && position("resolution_propose") < position("citation_propose"),
        "the table's order: {names:?}"
    );

    let fresh_chat = ToolScope {
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        ..step_scope(ids::HTUI_ANA_2)
    };
    for (shape, scope) in [
        ("item step", step_scope(ids::HTUI_ANA_2)),
        ("fresh chat", fresh_chat),
    ] {
        let (_lease, mut client) = open(&host, scope).await;
        let names = client.tool_names().await.expect("tools/list");
        for tool in PROPOSALS {
            assert!(!names.iter().any(|name| name == tool), "{shape}: {names:?}");
            assert_eq!(
                refused(&call(&mut client, tool, json!({})).await),
                format!("unknown tool: {tool}"),
                "{shape}"
            );
        }
    }
}

/// S4, S7: each tool writes its one pending row for the item it names, in the shape S7 answers,
/// and the close-out preview's reads find it; `slug:KEY` names the same item as `KEY`, and an amend
/// answers its requirement draft's reference.
#[tokio::test]
async fn each_proposal_writes_its_pending_row_and_answers_its_shape() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let follow_up = ok(&call(
        &mut client,
        "follow_up_propose",
        json!({"for": "ANA-2", "title": "  Add retries  ", "body": "Retry the fetch.", "kind": "feature"}),
    )
    .await);
    let drafts = DraftStore::follow_ups_for(&store, ids::HTUI_ANA_2)
        .await
        .expect("follow-ups");
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert_eq!(
        follow_up,
        json!({
            "draft": drafts[0].reference().to_string(),
            "draft_id": drafts[0].id,
            "for": "ANA-2",
            "project": "htui",
            "kind": "FEAT",
            "title": "Add retries",
            "status": "pending",
        })
    );
    assert_eq!(drafts[0].body, "Retry the fetch.");
    assert_eq!(drafts[0].project_id, ids::PROJECT_HTUI);
    let qualified = ok(&call(
        &mut client,
        "follow_up_propose",
        json!({"for": "htui:ANA-2", "title": "And a backoff", "kind": "FEAT", "project": "htui"}),
    )
    .await);
    assert_eq!(
        qualified["for"], "ANA-2",
        "the same item, keyed as item_query keys it"
    );
    assert_eq!(
        DraftStore::follow_ups_for(&store, ids::HTUI_ANA_2)
            .await
            .expect("follow-ups")
            .len(),
        2
    );

    let resolution = ok(&call(
        &mut client,
        "resolution_propose",
        json!({"for": "ANA-2", "resolution": "done", "reason": "  every follow-up is proposed  "}),
    )
    .await);
    let requests = DraftStore::item_pending_status_requests(&store, ids::HTUI_ANA_2)
        .await
        .expect("requests");
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        resolution,
        json!({
            "request_id": requests[0].id,
            "for": "ANA-2",
            "resolution": "done",
            "status": "pending",
        })
    );
    assert_eq!(requests[0].requested_status, Status::Closed);
    assert_eq!(requests[0].reason, "every follow-up is proposed");
    assert_eq!(requests[0].item_id, ids::HTUI_ANA_2);

    let head = ent_1(&store).await;
    let reconfirm = ok(&call(
        &mut client,
        "citation_propose",
        citation_args(&head, "reconfirm"),
    )
    .await);
    let proposals = DraftStore::item_citation_proposals(&store, ids::HTUI_ANA_1)
        .await
        .expect("proposals");
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    assert_eq!(
        reconfirm,
        json!({
            "proposal_id": proposals[0].id,
            "for": "ANA-1",
            "requirement": head.key,
            "kind": "addresses",
            "action": "reconfirm",
            "status": "pending",
        })
    );
    assert_eq!(proposals[0].version_seen, head.version);
    assert_eq!(proposals[0].rationale, "The citation still holds.");

    let mut amend = citation_args(&head, "amend");
    amend["amend"] = json!({"body": "The citation no longer holds.", "priority": "later"});
    let amended = ok(&call(&mut client, "citation_propose", amend).await);
    let proposals = DraftStore::item_citation_proposals(&store, ids::HTUI_ANA_1)
        .await
        .expect("proposals");
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    let stored = &proposals[1];
    let draft = stored
        .requirement_draft
        .expect("an amend carries its draft");
    assert_eq!(stored.action, CitationAction::Amend);
    assert_eq!(amended["action"], "amend");
    assert_eq!(amended["draft"], draft.to_string());
    assert_eq!(amended["proposal_id"], json!(stored.id));
    assert!(reconfirm.get("draft").is_none(), "{reconfirm}");
}

/// S4, S7: a key the coordinator has no claim on, a kind the project lacks, a word that is not a
/// resolution, an over-cap title and a credential are refused in the tools' words, and nothing is
/// written.
#[tokio::test]
async fn a_refused_follow_up_or_resolution_writes_nothing() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    let follow_up = |extra: Value| {
        let mut args = json!({"for": "ANA-2", "title": "Add retries", "kind": "FEAT"});
        for (field, value) in extra.as_object().expect("an object") {
            args[field] = value.clone();
        }
        args
    };

    let elsewhere = refused(
        &call(
            &mut client,
            "follow_up_propose",
            follow_up(json!({"for": "agy:FEAT-1"})),
        )
        .await,
    )
    .to_owned();
    assert!(elsewhere.starts_with("out of scope: "), "{elsewhere}");
    assert_eq!(
        refused(
            &call(
                &mut client,
                "follow_up_propose",
                follow_up(json!({"for": "NOPE-9"}))
            )
            .await
        ),
        "out of scope: NOPE-9 is not an item of this workspace"
    );
    let other_project = refused(
        &call(
            &mut client,
            "follow_up_propose",
            follow_up(json!({"project": "agy"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        other_project.starts_with("out of scope: project agy "),
        "{other_project}"
    );
    let no_kind = refused(
        &call(
            &mut client,
            "follow_up_propose",
            follow_up(json!({"kind": "NOPE"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        no_kind.starts_with("invalid arguments: htui has no kind NOPE; its kinds: "),
        "{no_kind}"
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "follow_up_propose",
                follow_up(json!({"title": "x".repeat(257)}))
            )
            .await
        ),
        "refused: title is 257 bytes, the limit is 256"
    );
    for (title, said) in [
        ("   ", "invalid arguments: title is empty"),
        (
            "Add\u{0}retries",
            "invalid arguments: title may not contain NUL",
        ),
    ] {
        assert_eq!(
            refused(
                &call(
                    &mut client,
                    "follow_up_propose",
                    follow_up(json!({"title": title}))
                )
                .await
            ),
            said,
            "a blank or NUL title is refused in the tools' words, not the store's"
        );
    }
    for extra in [
        json!({"title": format!("Rotate {credential}")}),
        json!({"body": credential}),
    ] {
        let text =
            refused(&call(&mut client, "follow_up_propose", follow_up(extra)).await).to_owned();
        assert!(
            text.starts_with("refused: the text matched credential rule ")
                && text.ends_with("nothing was written"),
            "{text}"
        );
    }
    assert_eq!(
        refused(
            &call(
                &mut client,
                "follow_up_propose",
                follow_up(json!({"for": "FIX-1"}))
            )
            .await
        ),
        "refused: item FIX-1 is closed",
        "a closed item takes no proposal"
    );
    let own_run = refused(
        &call(
            &mut client,
            "follow_up_propose",
            follow_up(json!({"run_id": "r"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        own_run.starts_with("invalid arguments: unknown field `run_id`"),
        "{own_run}"
    );

    let resolution = |extra: Value| {
        let mut args = json!({"for": "ANA-2", "resolution": "done", "reason": "all merged"});
        for (field, value) in extra.as_object().expect("an object") {
            args[field] = value.clone();
        }
        args
    };
    for word in ["abandoned", "open", "blocked"] {
        let text = refused(
            &call(
                &mut client,
                "resolution_propose",
                resolution(json!({"resolution": word})),
            )
            .await,
        )
        .to_owned();
        assert!(
            text.starts_with(&format!("invalid arguments: unknown variant `{word}`")),
            "{text}"
        );
    }
    let status = refused(
        &call(
            &mut client,
            "resolution_propose",
            resolution(json!({"status": "open"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        status.starts_with("invalid arguments: unknown field `status`"),
        "open is not expressible: {status}"
    );
    for (reason, said) in [
        ("   ", "invalid arguments: reason is empty"),
        (
            "all\u{0}merged",
            "invalid arguments: reason may not contain NUL",
        ),
    ] {
        assert_eq!(
            refused(
                &call(
                    &mut client,
                    "resolution_propose",
                    resolution(json!({"reason": reason}))
                )
                .await
            ),
            said,
            "a blank or NUL reason is refused in the tools' words, not the store's"
        );
    }
    let leaked = refused(
        &call(
            &mut client,
            "resolution_propose",
            resolution(json!({"reason": credential})),
        )
        .await,
    )
    .to_owned();
    assert!(
        leaked.starts_with("refused: the text matched credential rule "),
        "{leaked}"
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "resolution_propose",
                resolution(json!({"for": "agy:FEAT-1"}))
            )
            .await
        )
        .split_once(' ')
        .map(|(prefix, _)| prefix),
        Some("out"),
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "resolution_propose",
                resolution(json!({"reason": "r".repeat(2049)}))
            )
            .await
        ),
        "refused: reason is 2049 bytes, the limit is 2048"
    );

    for item in [ids::HTUI_ANA_2, ids::HTUI_FEAT_1] {
        let drafts = DraftStore::follow_ups_for(&store, item)
            .await
            .expect("follow-ups");
        assert!(drafts.is_empty(), "{drafts:?}");
        let requests = DraftStore::item_pending_status_requests(&store, item)
            .await
            .expect("requests");
        assert!(requests.is_empty(), "{requests:?}");
    }
}

/// S4, S7: a citation proposal names a live, suspect citation at the head the agent read, in the
/// store's sentences; an unknown kind or action, a key that is no requirement, an amend that does
/// not fit its action, a credential and an over-cap rationale are refused, and nothing is written.
#[tokio::test]
async fn a_refused_citation_proposal_writes_nothing() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let head = ent_1(&store).await;
    let with = |extra: Value| {
        let mut args = citation_args(&head, "reconfirm");
        for (field, value) in extra.as_object().expect("an object") {
            args[field] = value.clone();
        }
        args
    };
    let mut refuse = async |args: Value| -> String {
        refused(&call(&mut client, "citation_propose", args).await).to_owned()
    };

    assert_eq!(
        refuse(with(json!({"for": "ANA-2", "kind": "amends"}))).await,
        format!(
            "refused: `{}` `amends` is not suspect: nothing to re-confirm",
            head.key
        ),
        "ANA-2 cites ENT-1 at its head"
    );
    for seen in [head.version - 1, head.version + 1] {
        let text = refuse(with(json!({"version": seen}))).await;
        assert_eq!(
            text,
            format!(
                "refused: requirement {} is at version {}; the close-out accepted its `addresses` citation at version {seen}: read the checklist again (R-ENT-15)",
                head.key, head.version
            ),
            "a version that is not the head"
        );
    }
    let text = refuse(with(json!({"kind": "owns"}))).await;
    assert!(
        text.starts_with("invalid arguments: unknown variant `owns`"),
        "{text}"
    );
    let text = refuse(with(json!({"action": "ignore"}))).await;
    assert!(
        text.starts_with("invalid arguments: unknown variant `ignore`"),
        "{text}"
    );
    let text = refuse(with(json!({"requirement": "R-NOPE-9"}))).await;
    assert!(text.starts_with("out of scope: "), "{text}");
    let text = refuse(with(json!({"for": "agy:FEAT-1"}))).await;
    assert!(text.starts_with("out of scope: "), "{text}");
    assert_eq!(
        refuse(with(json!({"for": "FIX-1"}))).await,
        "refused: item FIX-1 is closed"
    );
    assert_eq!(
        refuse(with(json!({"amend": {"body": "A new body."}}))).await,
        "refused: an amend proposal carries the amend, a re-confirm none"
    );
    assert_eq!(
        refuse(with(json!({"action": "amend"}))).await,
        "refused: an amend proposal carries the amend, a re-confirm none"
    );
    let text = refuse(with(json!({"action": "amend", "amend": {"body": "   "}}))).await;
    assert!(text.starts_with("refused: "), "{text}");
    let text = refuse(with(
        json!({"action": "amend", "amend": {"body": "x".repeat(16 * 1024 + 1)}}),
    ))
    .await;
    assert_eq!(text, "refused: body is 16385 bytes, the limit is 16384");
    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    for args in [
        with(json!({"rationale": credential})),
        with(json!({"action": "amend", "amend": {"body": credential}})),
        with(json!({"action": "amend", "amend": {"rationale": credential}})),
    ] {
        let text = refuse(args).await;
        assert!(
            text.starts_with("refused: the text matched credential rule ")
                && text.ends_with("nothing was written"),
            "{text}"
        );
    }
    assert_eq!(
        refuse(with(json!({"rationale": "r".repeat(2049)}))).await,
        "refused: rationale is 2049 bytes, the limit is 2048"
    );
    for (rationale, said) in [
        ("   ", "invalid arguments: rationale is empty"),
        (
            "the\u{0}text",
            "invalid arguments: rationale may not contain NUL",
        ),
    ] {
        assert_eq!(
            refuse(with(json!({"rationale": rationale}))).await,
            said,
            "a blank or NUL rationale is refused in the tools' words, not the store's"
        );
    }

    for item in [ids::HTUI_ANA_1, ids::HTUI_ANA_2] {
        let proposals = DraftStore::item_citation_proposals(&store, item)
            .await
            .expect("proposals");
        assert!(proposals.is_empty(), "{proposals:?}");
    }
}

/// S10 (`R-ID-6`): after the coordinator's three proposals, an item step's `item_read` of the target
/// answers no draft, requirement draft or status request; the waiting list names the follow-up
/// and the amend's requirement draft, by the coordinator, without their text.
#[tokio::test]
async fn a_coordinators_proposals_are_no_agents_reading_but_the_waiting_lists_names() {
    const TITLE: &str = "TITLE-MARKER-71ac";
    const BODY: &str = "BODY-MARKER-02d9";
    const REASON: &str = "REASON-MARKER-b3e1";
    const RATIONALE: &str = "RATIONALE-MARKER-5c44";
    const AMENDED: &str = "AMENDED-MARKER-e8f0";
    let store = MemStore::demo();
    let host = host(&store);
    let head = ent_1(&store).await;
    let (_turn, mut turn) = open(&host, coordinator_scope(&store, HTUI).await).await;
    ok(&call(
        &mut turn,
        "follow_up_propose",
        json!({"for": "ANA-2", "title": TITLE, "body": BODY, "kind": "FEAT"}),
    )
    .await);
    ok(&call(
        &mut turn,
        "resolution_propose",
        json!({"for": "ANA-2", "resolution": "done", "reason": REASON}),
    )
    .await);
    let mut amend = citation_args(&head, "amend");
    amend["rationale"] = json!(RATIONALE);
    amend["amend"] = json!({"body": AMENDED, "rationale": AMENDED});
    ok(&call(&mut turn, "citation_propose", amend).await);

    // An item step on ANA-2 reads ANA-2, and ANA-1, the item the amend is for.
    let step = running_run(&store, ids::PROJECT_HTUI, ids::HTUI_ANA_2, &[], &[]).await;
    let (_step, mut agent) = open(&host, step).await;
    for key in [None, Some("ANA-2"), Some("ANA-1")] {
        let args = key.map_or_else(|| json!({}), |key| json!({"key": key}));
        let result = call(&mut agent, "item_read", args).await;
        let answer = ok(&result);
        for field in ["drafts", "requirement_drafts", "status_requests"] {
            assert!(answer.get(field).is_none(), "{key:?} {field}: {answer}");
        }
        for marker in [TITLE, BODY, REASON, RATIONALE, AMENDED] {
            assert!(
                !result.text.contains(marker),
                "{key:?} {marker}: {}",
                result.text
            );
        }
    }

    let result = call(&mut turn, "waiting_query", json!({"limit": 50})).await;
    let waiting = ok(&result);
    for marker in [TITLE, BODY, REASON, RATIONALE, AMENDED] {
        assert!(
            !result.text.contains(marker),
            "{marker} leaked: {}",
            result.text
        );
    }
    let lines: Vec<(&str, &str, Option<&str>)> = waiting["waiting"]
        .as_array()
        .expect("waiting")
        .iter()
        .map(|line| {
            (
                line["key"].as_str().expect("a key"),
                line["reason"].as_str().expect("a reason"),
                line.get("by").and_then(Value::as_str),
            )
        })
        .collect();
    for reason in ["draft", "requirement draft"] {
        assert!(
            lines.contains(&("htui coordinator", reason, Some("htui coordinator"))),
            "{reason}: {lines:?}"
        );
    }
    assert!(
        lines
            .iter()
            .any(|(key, reason, _)| *key == "ANA-2" && *reason == "status request"),
        "the resolution waits on its item: {lines:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The enqueue request (T8)
// ---------------------------------------------------------------------------------------------

/// A [`RunStarter`] that records what it was asked and answers `answer` every time.
struct Recording {
    calls: Mutex<Vec<(ItemId, Option<WorkspaceId>)>>,
    answer: Result<RunId, String>,
}

impl Recording {
    fn answering(answer: Result<RunId, String>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            answer,
        })
    }

    /// What `start_run` was called with, in order.
    fn calls(&self) -> Vec<(ItemId, Option<WorkspaceId>)> {
        self.calls.lock().expect("the calls").clone()
    }
}

impl RunStarter for Recording {
    fn start_run(&self, item: ItemId, workspace: Option<WorkspaceId>) -> StartFuture<'_> {
        self.calls
            .lock()
            .expect("the calls")
            .push((item, workspace));
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
}

/// `host` with `starter` as the way a run starts.
fn host_with_starter(store: &MemStore, starter: &Arc<Recording>) -> McpHost<Backend> {
    let starter: Arc<dyn RunStarter> = starter.clone();
    host(store).with_starter(starter)
}

/// S7, S9: `item_enqueue` is offered to a coordinator turn of a host with a starter, and to no
/// other session: not a coordinator on a host with none, not an item step or a fresh chat even
/// with one. A call to a tool the session is not offered is refused as an unknown tool, and the
/// tool is never pre-approved, so the person is asked (`ASKING_TOOLS`).
#[tokio::test]
async fn item_enqueue_is_offered_to_a_coordinator_turn_with_a_starter_alone() {
    let store = MemStore::demo();
    let starter = Recording::answering(Ok(RunId::new()));
    let with = host_with_starter(&store, &starter);
    // A second store: one coordinator turn at a time runs on an owner.
    let other = MemStore::demo();
    let without = host(&other);

    let (lease, mut turn) = open(&with, coordinator_scope(&store, HTUI).await).await;
    let names = turn.tool_names().await.expect("tools/list");
    let position = |tool: &str| names.iter().position(|name| name == tool).expect(tool);
    assert_eq!(
        names.last().map(String::as_str),
        Some("item_enqueue"),
        "the table's last: {names:?}"
    );
    assert!(
        position("citation_propose") < position("item_enqueue"),
        "{names:?}"
    );
    assert!(
        lease.tools.iter().any(|tool| tool == "item_enqueue"),
        "{:?}",
        lease.tools
    );
    assert!(ASKING_TOOLS.contains(&"item_enqueue"));

    let fresh_chat = ToolScope {
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        ..step_scope(ids::HTUI_ANA_2)
    };
    let (_turn, mut no_starter) = open(&without, coordinator_scope(&other, HTUI).await).await;
    let (_step, mut item_step) = open(&with, step_scope(ids::HTUI_ANA_2)).await;
    let (_chat, mut chat) = open(&with, fresh_chat).await;
    for (shape, client) in [
        ("coordinator, no starter", &mut no_starter),
        ("item step, a starter", &mut item_step),
        ("fresh chat, a starter", &mut chat),
    ] {
        let names = client.tool_names().await.expect("tools/list");
        assert!(
            !names.iter().any(|name| name == "item_enqueue"),
            "{shape}: {names:?}"
        );
        assert_eq!(
            refused(&call(client, "item_enqueue", json!({})).await),
            "unknown tool: item_enqueue",
            "{shape}"
        );
    }
    assert!(starter.calls().is_empty());
}

/// S9: a key below is started once, through the starter, with the item and the scope's workspace;
/// the answer is the run's id, the item's key as `item_query` prints it, and `queued`. `slug:KEY`
/// names the same item, and the reason (the permission card's text) is not stored: the item has no
/// note or request for it.
#[tokio::test]
async fn item_enqueue_starts_a_run_of_a_key_below_through_the_starter() {
    let store = MemStore::demo();
    let run = RunId::new();
    let starter = Recording::answering(Ok(run));
    let host = host_with_starter(&store, &starter);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let before = DraftStore::item_pending_status_requests(&store, ids::HTUI_ANA_2)
        .await
        .expect("requests");

    let answer = ok(&call(
        &mut client,
        "item_enqueue",
        json!({"key": "ANA-2", "reason": "  The plan is approved; start the run.  "}),
    )
    .await);
    assert_eq!(
        answer,
        json!({"run_id": run, "item": "ANA-2", "status": "queued"})
    );
    assert_eq!(starter.calls(), [(ids::HTUI_ANA_2, None)]);

    let by_slug = ok(&call(
        &mut client,
        "item_enqueue",
        json!({"key": "htui:ANA-2", "reason": "Again."}),
    )
    .await);
    assert_eq!(by_slug["item"], "ANA-2");
    assert_eq!(
        starter.calls(),
        [(ids::HTUI_ANA_2, None), (ids::HTUI_ANA_2, None)]
    );
    let after = DraftStore::item_pending_status_requests(&store, ids::HTUI_ANA_2)
        .await
        .expect("requests");
    assert_eq!(before.len(), after.len(), "the reason is stored nowhere");
}

/// S9: a workspace coordinator's turn starts its scope row's item with the workspace it was queued
/// from, which the run records (`run.workspace_id`, MOD-125 D3).
#[tokio::test]
async fn a_workspace_coordinators_enqueue_names_its_workspace() {
    let store = MemStore::demo();
    let (item, key) = mint(
        &store,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::KIND_SCOPE_PLATFORM_WS,
    )
    .await;
    let owner = CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row: ids::PROJECT_SCOPE_PLATFORM,
    };
    let starter = Recording::answering(Ok(RunId::new()));
    let host = host_with_starter(&store, &starter);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, owner).await).await;

    let answer = ok(&call(
        &mut client,
        "item_enqueue",
        json!({"key": key, "reason": "Start it."}),
    )
    .await);
    assert_eq!(answer["item"], key.as_str());
    assert_eq!(starter.calls(), [(item, Some(ids::WORKSPACE_PLATFORM))]);
}

/// MOD-136 M4 review F3: the widened below set (`projects_below`) widens `item_enqueue` with it. A
/// workspace coordinator asks to start a run of any member project's item, and the starter is called
/// with the workspace; a person still allows the permission card first. A project outside the
/// workspace stays refused, and the starter is never called for it.
#[tokio::test]
async fn a_workspace_coordinators_enqueue_reaches_a_member_projects_item_and_no_other() {
    let store = MemStore::demo();
    let starter = Recording::answering(Ok(RunId::new()));
    let host = host_with_starter(&store, &starter);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, PLATFORM).await).await;

    let answer = ok(&call(
        &mut client,
        "item_enqueue",
        json!({"key": "agy:ANA-1", "reason": "Start it."}),
    )
    .await);
    assert_eq!(answer["item"], "agy:ANA-1");
    assert_eq!(
        starter.calls(),
        [(ids::AGY_ANA_1, Some(ids::WORKSPACE_PLATFORM))],
        "a member project's item is started with the workspace"
    );

    let outside = call(
        &mut client,
        "item_enqueue",
        json!({"key": "vulkan-tutorials:FEAT-1", "reason": "Start it."}),
    )
    .await;
    let said = refused(&outside).to_owned();
    assert!(
        said.contains("vulkan-tutorials"),
        "a project outside the workspace is refused by name: {said}"
    );
    assert_eq!(starter.calls().len(), 1, "the starter was not called again");
}

/// S9: the starter's refusal is the engine's sentence, answered as `refused: <sentence>`.
#[tokio::test]
async fn item_enqueue_answers_the_starters_refusal_as_it_wrote_it() {
    let store = MemStore::demo();
    let starter = Recording::answering(Err("FEAT-9 is closed".to_owned()));
    let host = host_with_starter(&store, &starter);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_enqueue",
                json!({"key": "ANA-2", "reason": "Start it."})
            )
            .await
        ),
        "refused: FEAT-9 is closed"
    );
    assert_eq!(starter.calls(), [(ids::HTUI_ANA_2, None)]);
}

/// S7, S9: what is not below the coordinator, and what is not a well-formed request, is refused
/// before the starter is called: another project's key, a key that is no item, a blank, NUL,
/// over-long or credential-bearing reason, an unknown argument.
#[tokio::test]
async fn item_enqueue_refuses_before_it_starts_anything() {
    let store = MemStore::demo();
    let starter = Recording::answering(Ok(RunId::new()));
    let host = host_with_starter(&store, &starter);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;
    let enqueue = |extra: Value| {
        let mut args = json!({"key": "ANA-2", "reason": "Start it."});
        for (field, value) in extra.as_object().expect("an object") {
            args[field] = value.clone();
        }
        args
    };

    let elsewhere = refused(
        &call(
            &mut client,
            "item_enqueue",
            enqueue(json!({"key": "agy:FEAT-1"})),
        )
        .await,
    )
    .to_owned();
    assert!(elsewhere.starts_with("out of scope: "), "{elsewhere}");
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_enqueue",
                enqueue(json!({"key": "NOPE-9"}))
            )
            .await
        ),
        "out of scope: NOPE-9 is not an item of this workspace"
    );
    for reason in ["", "   \n\t"] {
        assert_eq!(
            refused(
                &call(
                    &mut client,
                    "item_enqueue",
                    enqueue(json!({"reason": reason}))
                )
                .await
            ),
            "invalid arguments: reason is empty",
            "{reason:?}"
        );
    }
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_enqueue",
                enqueue(json!({"reason": "a\0b"}))
            )
            .await
        ),
        "invalid arguments: reason may not contain NUL"
    );
    assert_eq!(
        refused(
            &call(
                &mut client,
                "item_enqueue",
                enqueue(json!({"reason": "x".repeat(STATUS_REQUEST_REASON_MAX + 1)}))
            )
            .await
        ),
        format!(
            "refused: reason is {} bytes, the limit is {STATUS_REQUEST_REASON_MAX}",
            STATUS_REQUEST_REASON_MAX + 1
        )
    );
    let credential = refused(
        &call(
            &mut client,
            "item_enqueue",
            enqueue(json!({"reason": "Use sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        credential.starts_with("refused: the text matched credential rule ")
            && credential.ends_with("nothing was written"),
        "{credential}"
    );
    for (args, reason) in [
        (
            json!({"key": "ANA-2"}),
            "invalid arguments: missing field `reason`",
        ),
        (
            enqueue(json!({"run_id": "0190a5b6-0000-7000-8000-000000000000"})),
            "invalid arguments: unknown field `run_id`",
        ),
    ] {
        let text = refused(&call(&mut client, "item_enqueue", args).await).to_owned();
        assert!(text.starts_with(reason), "{text}");
    }
    assert!(starter.calls().is_empty(), "{:?}", starter.calls());
}

// ---------------------------------------------------------------------------------------------
// The widened below set and the relay (MOD-136 M4 T6)
// ---------------------------------------------------------------------------------------------

/// MOD-136 M4 S3: a workspace coordinator proposes a follow-up for an item of one member project
/// in another member project: pending, on the `for` item's follow-ups; a project outside the
/// workspace is out of scope.
#[tokio::test]
async fn a_workspace_coordinator_proposes_a_follow_up_in_a_sibling_project() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, PLATFORM).await).await;

    let answer = ok(&call(
        &mut client,
        "follow_up_propose",
        json!({"for": "htui:ANA-2", "title": "Halt the driver", "kind": "feature", "project": "agy"}),
    )
    .await);
    let drafts = DraftStore::follow_ups_for(&store, ids::HTUI_ANA_2)
        .await
        .expect("follow-ups");
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert_eq!(drafts[0].project_id, ids::PROJECT_AGY);
    assert_eq!(drafts[0].status, htui_core::model::DraftStatus::Pending);
    assert_eq!(answer["for"], "htui:ANA-2");
    assert_eq!(answer["project"], "agy");
    assert_eq!(answer["status"], "pending");

    let outside = refused(
        &call(
            &mut client,
            "follow_up_propose",
            json!({"for": "htui:ANA-2", "title": "Elsewhere", "kind": "FEAT", "project": "vulkan-tutorials"}),
        )
        .await,
    )
    .to_owned();
    assert!(outside.starts_with("out of scope: "), "{outside}");
    assert_eq!(
        DraftStore::follow_ups_for(&store, ids::HTUI_ANA_2)
            .await
            .expect("follow-ups")
            .len(),
        1,
        "the refusal wrote nothing"
    );
}

/// MOD-136 M4 S3: a project coordinator's below set is its own project: it still cannot name its
/// workspace's sibling as the target.
#[tokio::test]
async fn a_project_coordinator_still_cannot_name_a_sibling() {
    let store = MemStore::demo();
    let host = host(&store);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, HTUI).await).await;

    let text = refused(
        &call(
            &mut client,
            "follow_up_propose",
            json!({"for": "ANA-2", "title": "Halt the driver", "kind": "FEAT", "project": "agy"}),
        )
        .await,
    )
    .to_owned();
    assert!(text.starts_with("out of scope: "), "{text}");
    assert!(
        DraftStore::follow_ups_for(&store, ids::HTUI_ANA_2)
            .await
            .expect("follow-ups")
            .is_empty()
    );
}

/// A [`TurnRelayer`] that records what it was asked and answers `answer` every time.
struct Relaying {
    calls: Mutex<Vec<(RelayFrom, ProjectId, String)>>,
    answer: Result<RelayedOpened, String>,
}

impl Relaying {
    fn answering(answer: Result<RelayedOpened, String>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            answer,
        })
    }

    /// What `relay` was called with, in order.
    fn calls(&self) -> Vec<(RelayFrom, ProjectId, String)> {
        self.calls.lock().expect("the calls").clone()
    }
}

impl TurnRelayer for Relaying {
    fn relay(&self, from: RelayFrom, project: ProjectId, text: String) -> RelayFuture<'_> {
        self.calls
            .lock()
            .expect("the calls")
            .push((from, project, text));
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
}

/// `host` with `relayer` as the way a turn is relayed.
fn host_with_relayer(store: &MemStore, relayer: &Arc<Relaying>) -> McpHost<Backend> {
    let relayer: Arc<dyn TurnRelayer> = relayer.clone();
    host(store).with_relayer(relayer)
}

/// S4, S5: `coordinator_relay` is offered to a workspace coordinator on a host with a relayer, last
/// in the table, and never pre-approved; not to an item step, a project coordinator (so a relayed
/// turn, whose owner is a project, cannot relay again) or a workspace coordinator on a host with
/// none. `requirement_propose` is offered to the workspace coordinator and not to a project one.
#[tokio::test]
async fn coordinator_relay_is_offered_to_a_workspace_coordinator_with_a_relayer_alone() {
    let store = MemStore::demo();
    let relayer = Relaying::answering(Ok(RelayedOpened {
        run: RunId::new(),
        step: StepId::new(),
    }));
    let with = host_with_relayer(&store, &relayer);
    let other = MemStore::demo();
    let without = host(&other);

    let (lease, mut workspace) = open(&with, coordinator_scope(&store, PLATFORM).await).await;
    let names = workspace.tool_names().await.expect("tools/list");
    assert_eq!(
        names.last().map(String::as_str),
        Some("coordinator_relay"),
        "the table's last: {names:?}"
    );
    assert!(
        names.contains(&"requirement_propose".to_owned()),
        "{names:?}"
    );
    assert!(
        lease.tools.iter().any(|tool| tool == "coordinator_relay"),
        "{:?}",
        lease.tools
    );
    assert!(ASKING_TOOLS.contains(&"coordinator_relay"));

    let (_project, mut project_turn) = open(&with, coordinator_scope(&store, HTUI).await).await;
    let (_step, mut item_step) = open(&with, step_scope(ids::HTUI_ANA_2)).await;
    let (_bare, mut no_relayer) = open(&without, coordinator_scope(&other, PLATFORM).await).await;
    for (shape, client, propose) in [
        ("project coordinator, a relayer", &mut project_turn, false),
        ("item step, a relayer", &mut item_step, false),
        ("workspace coordinator, no relayer", &mut no_relayer, true),
    ] {
        let names = client.tool_names().await.expect("tools/list");
        assert!(
            !names.iter().any(|name| name == "coordinator_relay"),
            "{shape}: {names:?}"
        );
        if shape.starts_with("project") || shape.starts_with("workspace") {
            assert_eq!(
                names.iter().any(|name| name == "requirement_propose"),
                propose,
                "{shape}: {names:?}"
            );
        }
        assert_eq!(
            refused(
                &call(
                    client,
                    "coordinator_relay",
                    json!({"project": "agy", "message": "x"})
                )
                .await
            ),
            "unknown tool: coordinator_relay",
            "{shape}"
        );
    }
    assert!(relayer.calls().is_empty());
}

/// S5, I-1: the relayer is handed the scope's run, owner and user, the project the slug names and
/// the trimmed text; the answer is the opened run, the project and `opened`.
#[tokio::test]
async fn coordinator_relay_hands_the_relayer_the_scopes_run_owner_and_user() {
    let store = MemStore::demo();
    let opened = RelayedOpened {
        run: RunId::new(),
        step: StepId::new(),
    };
    let relayer = Relaying::answering(Ok(opened));
    let host = host_with_relayer(&store, &relayer);
    let scope = coordinator_scope(&store, PLATFORM).await;
    let (run, user) = (scope.run_id, scope.user);
    let (_lease, mut client) = open(&host, scope).await;

    let answer = ok(&call(
        &mut client,
        "coordinator_relay",
        json!({"project": "agy", "message": "  The driver should halt on request.  \n"}),
    )
    .await);
    assert_eq!(
        answer,
        json!({"project": "agy", "run_id": opened.run, "status": "opened"})
    );
    assert_eq!(
        relayer.calls(),
        [(
            RelayFrom {
                run,
                owner: PLATFORM,
                user,
            },
            ids::PROJECT_AGY,
            "The driver should halt on request.".to_owned(),
        )]
    );
}

/// S5, S7: what is not a member project, an empty, over-long or credential-bearing message and an
/// argument naming a run or an owner are refused before the relayer is called; the relayer's own
/// refusal is answered as `refused: <sentence>`.
#[tokio::test]
async fn coordinator_relay_refuses_before_it_relays() {
    let store = MemStore::demo();
    let relayer = Relaying::answering(Err(
        "`agy` has no coordinator agent: Settings sets one".to_owned()
    ));
    let host = host_with_relayer(&store, &relayer);
    let (_lease, mut client) = open(&host, coordinator_scope(&store, PLATFORM).await).await;
    let relay = |extra: Value| {
        let mut args = json!({"project": "agy", "message": "Halt."});
        for (field, value) in extra.as_object().expect("an object") {
            args[field] = value.clone();
        }
        args
    };

    for project in ["vulkan-tutorials", "@platform", "nope"] {
        let text = refused(
            &call(
                &mut client,
                "coordinator_relay",
                relay(json!({"project": project})),
            )
            .await,
        )
        .to_owned();
        assert!(text.starts_with("out of scope: "), "{project}: {text}");
    }
    for message in ["", "   \n\t"] {
        assert_eq!(
            refused(
                &call(
                    &mut client,
                    "coordinator_relay",
                    relay(json!({"message": message}))
                )
                .await
            ),
            "invalid arguments: message is empty",
            "{message:?}"
        );
    }
    assert_eq!(
        refused(
            &call(
                &mut client,
                "coordinator_relay",
                relay(json!({"message": "x".repeat(RELAY_TEXT_MAX + 1)}))
            )
            .await
        ),
        format!(
            "refused: message is {} bytes, the limit is {RELAY_TEXT_MAX}",
            RELAY_TEXT_MAX + 1
        )
    );
    let credential = refused(
        &call(
            &mut client,
            "coordinator_relay",
            relay(json!({"message": "Use sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa"})),
        )
        .await,
    )
    .to_owned();
    assert!(
        credential.starts_with("refused: the text matched credential rule ")
            && credential.ends_with("nothing was written"),
        "{credential}"
    );
    for (args, reason) in [
        (
            json!({"project": "agy"}),
            "invalid arguments: missing field `message`",
        ),
        (
            relay(json!({"run_id": "0190a5b6-0000-7000-8000-000000000000"})),
            "invalid arguments: unknown field `run_id`",
        ),
        (
            relay(json!({"owner": "htui"})),
            "invalid arguments: unknown field `owner`",
        ),
    ] {
        let text = refused(&call(&mut client, "coordinator_relay", args).await).to_owned();
        assert!(text.starts_with(reason), "{text}");
    }
    assert!(relayer.calls().is_empty(), "{:?}", relayer.calls());

    assert_eq!(
        refused(&call(&mut client, "coordinator_relay", relay(json!({}))).await),
        "refused: `agy` has no coordinator agent: Settings sets one"
    );
    assert_eq!(relayer.calls().len(), 1);
}
