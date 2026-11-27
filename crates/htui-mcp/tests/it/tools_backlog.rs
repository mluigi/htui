//! MOD-11 T4: the backlog write tools (`document_write`, `note_add`, `item_status`,
//! `item_link`) through `McpHost::client` (blueprint §7, §2.10; plan I-1, I-3..I-7).
//!
//! Every case hosts `McpHost<Backend>` over a `MemStore::demo()` (blueprint B-1) seeded with one
//! run, claimed by an owner and carrying one step, as the store conformance's `leased_step` does.
//! The session's scope is built here, never from tool arguments (I-1); its fence is the owner's
//! lease, so a stranger taking the run fences every write (I-3).

use chrono::{TimeDelta, Utc};
use htui_core::fixtures::ids;
use htui_core::model::{
    ArtifactLinkKind, Claim, Document, DocumentId, DraftStatus, GraphSnapshot, Isolation, ItemId,
    LinkKind, LinkedDocument, NewDocument, NewItem, NewOwnerDocument, NewRun, NewRunStep, Note,
    NoteId, ProjectId, Resolution, RunId, RunMode, STATUS_REQUEST_REASON_MAX,
    STATUS_REQUESTS_PER_RUN, SnapshotGraph, SnapshotSettings, Status, StatusRequestId, StepId,
    StepRole, Transport,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::scrub::{MinimalScrubber, Scrubber, Unmasked};
use htui_core::store::traits::second_parent;
use htui_core::store::{DraftStore, MemStore, ReadStore, StepFence, WriteStore};
use htui_mcp::protocol::CallResult;
use htui_mcp::{ENV_TOKEN, McpClient, McpHost};
use htui_orch::tools::{ToolHost, ToolLease, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The secret the masking case's scrubber knows.
const SECRET: &str = "fake-secret-4c3b2a";

/// The phase output kind a document-writing scope carries.
const KIND: &str = "plan";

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
        topology: "sha256:tools-backlog".to_owned(),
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

/// A run of `item` in `project`, claimed by `owner` for five minutes, with one step.
#[derive(Debug)]
struct Leased {
    store: MemStore,
    project: ProjectId,
    item: ItemId,
    run: RunId,
    step: StepId,
    owner: Uuid,
}

impl Leased {
    async fn on(project: ProjectId, item: ItemId) -> Self {
        Self::on_store(MemStore::demo(), project, item).await
    }

    /// [`Leased::on`] over a store the case arranged first (a minted workspace item, say).
    async fn on_store(store: MemStore, project: ProjectId, item: ItemId) -> Self {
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
            Claim::Admitted,
            "the executor claims the run"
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
        Self {
            store,
            project,
            item,
            run,
            step,
            owner,
        }
    }

    /// `htui` `ANA-2`, open: the item every case writes on unless it needs a link the demo has.
    async fn ana_2() -> Self {
        Self::on(ids::PROJECT_HTUI, ids::HTUI_ANA_2).await
    }

    /// The scope a phase step of this run gets: the item, the output kind, the owner's fence.
    fn scope(&self) -> ToolScope {
        ToolScope {
            run_id: self.run,
            step_id: self.step,
            project_id: self.project,
            workspace_id: None,
            item_id: Some(self.item),
            box_id: ids::BOX,
            work_box_id: ids::BOX,
            user: ids::USER,
            fence: StepFence::Lease(self.owner),
            output_kind: Some(KIND.to_owned()),
            hostname: HostnameLine::Omitted,
            command_queue: false,
            cwd: std::env::temp_dir(),
            extra_dirs: Vec::new(),
            transport: Transport::Acp,
            toolbox_writes: false,
            coordinator: None,
        }
    }

    /// A host over this store with the default scrubber.
    fn host(&self) -> McpHost<Backend> {
        McpHost::new(Backend::memory(self.store.clone())).expect("a host")
    }

    /// The run's lease lapses and a stranger takes it, as a sweep's adoption does.
    async fn take_the_lease(&self) {
        assert!(
            self.store
                .refresh_lease(self.run, self.owner, TimeDelta::zero())
                .await
                .expect("a refresh"),
            "the owner's lease lapses"
        );
        assert!(
            self.store
                .take_lease(self.run, ids::BOX, Uuid::new_v4(), TimeDelta::minutes(14))
                .await
                .expect("a take"),
            "a stranger takes the lapsed lease"
        );
    }

    async fn documents(&self) -> usize {
        self.store
            .documents(self.item)
            .await
            .expect("documents")
            .len()
    }

    async fn notes(&self) -> Vec<Note> {
        self.store.notes(self.item).await.expect("notes")
    }

    /// Whether `item --kind--> to` is a live edge of the item's one-hop graph.
    async fn live_link(&self, to: ItemId, kind: LinkKind) -> bool {
        self.store
            .links(self.item, 1)
            .await
            .expect("links")
            .edges
            .iter()
            .any(|edge| {
                edge.from_item_id == self.item && edge.to_item_id == to && edge.kind == kind
            })
    }
}

/// MOD-147: mints a `WS` item on the scope row `scope` (its seeded `WS` kind); its id and key.
async fn ws_item(store: &MemStore, scope: ProjectId) -> (ItemId, String) {
    let kind = WriteStore::item_kinds(store, scope)
        .await
        .expect("the scope row's kinds")
        .into_iter()
        .find(|kind| kind.prefix == "WS")
        .expect("a scope row is seeded with WS");
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: scope,
            kind_id: kind.id,
            title: "spans the workspace".to_owned(),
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
        .expect("a WS item");
    (item.id, item.key)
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

/// A scrubber that cannot mask anything it is given: every text is `Unmasked` (fail closed, I-5).
#[derive(Debug)]
struct Unmaskable;

impl Scrubber for Unmaskable {
    fn scrub(&self, _: &mut Value) -> Result<(), Unmasked> {
        Err(Unmasked {
            path: String::new(),
            rule: "test_rule",
        })
    }
}

// ---------------------------------------------------------------------------------------------
// document_write
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn document_write_writes_the_phase_kind_on_the_scope_item() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    let first = ok(&client
        .call("document_write", json!({"body": "the first plan"}))
        .await
        .expect("a call"));
    assert_eq!(first["kind"], KIND);
    assert_eq!(first["version"], 1);
    let second = ok(&client
        .call(
            "document_write",
            json!({"title": "The plan, again", "body": "the second plan"}),
        )
        .await
        .expect("a call"));
    assert_eq!(second["kind"], KIND);
    assert_eq!(second["version"], 2, "each call writes a new version");

    let read = |answer: &Value| {
        let id: DocumentId =
            serde_json::from_value(answer["document_id"].clone()).expect("a document id");
        let store = fx.store.clone();
        async move {
            store
                .document(id)
                .await
                .expect("a read")
                .expect("the document exists")
        }
    };
    let v1: Document = read(&first).await;
    assert_eq!(
        (v1.item_id, v1.kind.as_str(), v1.version, v1.title.as_str()),
        (fx.item, KIND, 1, KIND),
        "the title defaults to the kind"
    );
    assert_eq!(v1.body, "the first plan");
    assert_eq!(v1.produced_by_step_id, Some(fx.step));
    assert_eq!(v1.created_by, ids::USER);
    let v2 = read(&second).await;
    assert_eq!((v2.version, v2.title.as_str()), (2, "The plan, again"));
    assert_eq!(v2.produced_by_step_id, Some(fx.step));
}

#[tokio::test]
async fn document_write_is_not_advertised_without_an_item_or_a_kind() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let full = fx.scope();
    for (shape, on) in [
        (
            "no kind",
            ToolScope {
                output_kind: None,
                ..full.clone()
            },
        ),
        (
            "no item",
            ToolScope {
                item_id: None,
                ..full.clone()
            },
        ),
        (
            "neither",
            ToolScope {
                item_id: None,
                output_kind: None,
                ..full.clone()
            },
        ),
    ] {
        let (_lease, mut client) = open(&host, on).await;
        let names = client.tool_names().await.expect("tools/list");
        assert!(
            !names.iter().any(|name| name == "document_write"),
            "{shape}: {names:?}"
        );
        let answer = client
            .call("document_write", json!({"body": "x"}))
            .await
            .expect("a call");
        assert_eq!(refused(&answer), "unknown tool: document_write", "{shape}");
    }
    let (_lease, mut client) = open(&host, full).await;
    let names = client.tool_names().await.expect("tools/list");
    assert!(
        names.iter().any(|name| name == "document_write"),
        "{names:?}"
    );
    assert_eq!(fx.documents().await, 0, "nothing was written");
}

/// I-3: the session's fence is the owner's lease; once a stranger holds the run, nothing lands.
#[tokio::test]
async fn document_write_after_the_lease_moved_is_fenced() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let before = fx.documents().await;
    fx.take_the_lease().await;
    let answer = client
        .call("document_write", json!({"body": "too late"}))
        .await
        .expect("a call");
    assert_eq!(refused(&answer), "fenced: lease lost");
    assert_eq!(
        fx.documents().await,
        before,
        "the fenced write wrote no row"
    );
}

/// I-5: a known secret is masked before the row is written; a text the scrubber cannot mask is
/// refused by rule, never echoed, and writes nothing.
#[tokio::test]
async fn document_write_masks_a_known_secret_and_refuses_an_unmaskable_body() {
    let fx = Leased::ana_2().await;
    let host = fx
        .host()
        .with_scrubber(Arc::new(MinimalScrubber::new([SECRET.to_owned()])));
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "document_write",
            json!({"title": format!("about {SECRET}"), "body": format!("the key is {SECRET}.")}),
        )
        .await
        .expect("a call"));
    let id: DocumentId = serde_json::from_value(answer["document_id"].clone()).expect("an id");
    let written = fx
        .store
        .document(id)
        .await
        .expect("a read")
        .expect("written");
    assert!(!written.body.contains(SECRET), "{}", written.body);
    assert!(!written.title.contains(SECRET), "{}", written.title);
    assert_eq!(written.body, "the key is [REDACTED].");

    let before = fx.documents().await;
    let host = fx.host().with_scrubber(Arc::new(Unmaskable));
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let body = "nothing a scrubber could mask";
    let answer = client
        .call("document_write", json!({"body": body}))
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "refused: the text matched credential rule test_rule; nothing was written"
    );
    assert!(!answer.text.contains(body));
    assert_eq!(fx.documents().await, before, "nothing was written");
}

// ---------------------------------------------------------------------------------------------
// note_add
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn note_add_writes_a_note_via_the_step() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call("note_add", json!({"body": "the tree was dirty"}))
        .await
        .expect("a call"));
    let id: NoteId = serde_json::from_value(answer["note_id"].clone()).expect("a note id");
    let notes = fx.notes().await;
    let note = notes
        .iter()
        .find(|note| note.id == id)
        .expect("the note is on the scope's item");
    assert_eq!(note.body, "the tree was dirty");
    assert_eq!(note.via_step_id, Some(fx.step));
    assert_eq!(note.created_by, ids::USER);
    assert_eq!(note.box_id, Some(ids::BOX));
}

#[tokio::test]
async fn note_add_over_16_kib_is_refused() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let before = fx.notes().await.len();
    let answer = client
        .call("note_add", json!({"body": "x".repeat(16_385)}))
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "refused: note is 16385 bytes, the limit is 16384"
    );
    assert_eq!(fx.notes().await.len(), before, "nothing was written");
    ok(&client
        .call("note_add", json!({"body": "x".repeat(16_384)}))
        .await
        .expect("a call"));
    assert_eq!(fx.notes().await.len(), before + 1, "the limit itself fits");
}

// ---------------------------------------------------------------------------------------------
// item_status
// ---------------------------------------------------------------------------------------------

/// MOD-154 D5 (I-4): `item_status` writes a typed `status_request`, writes NO `item_note`, and
/// never moves `item.status`.
#[tokio::test]
async fn item_status_proposes_a_typed_request_and_never_moves_the_status() {
    let fx = Leased::ana_2().await;
    let before = fx
        .store
        .item(fx.item)
        .await
        .expect("a read")
        .expect("the item");
    let before_notes = fx.notes().await.len();
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    let blocked = ok(&client
        .call(
            "item_status",
            json!({"status": "blocked", "reason": "  every test passes  "}),
        )
        .await
        .expect("a call"));
    assert_eq!(blocked["requested_status"], "blocked");
    assert_eq!(blocked["status"], "pending");
    assert!(blocked.get("resolution").is_none(), "{blocked}");

    let closed = ok(&client
        .call(
            "item_status",
            json!({"status": "closed", "resolution": "superseded", "reason": "FEAT-1 covers it"}),
        )
        .await
        .expect("a call"));
    assert_eq!(closed["requested_status"], "closed");
    assert_eq!(closed["resolution"], "superseded");
    assert_eq!(closed["status"], "pending");

    let blocked_id: StatusRequestId =
        serde_json::from_value(blocked["request_id"].clone()).expect("request_id");
    let closed_id: StatusRequestId =
        serde_json::from_value(closed["request_id"].clone()).expect("request_id");
    let requests = DraftStore::run_status_requests(&fx.store, fx.run)
        .await
        .expect("run status requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].id, blocked_id);
    assert_eq!(requests[0].item_id, fx.item);
    assert_eq!(requests[0].step_id, Some(fx.step));
    assert_eq!(requests[0].requested_status, Status::Blocked);
    assert_eq!(requests[0].resolution, None);
    assert_eq!(requests[0].reason, "every test passes");
    assert_eq!(requests[0].status, DraftStatus::Pending);

    assert_eq!(requests[1].id, closed_id);
    assert_eq!(requests[1].requested_status, Status::Closed);
    assert_eq!(requests[1].resolution, Some(Resolution::Superseded));
    assert_eq!(requests[1].reason, "FEAT-1 covers it");
    assert_eq!(requests[1].status, DraftStatus::Pending);

    assert_eq!(fx.notes().await.len(), before_notes, "no note written");
    let after = fx
        .store
        .item(fx.item)
        .await
        .expect("a read")
        .expect("the item");
    assert_eq!(
        (after.status, after.version, after.resolution),
        (before.status, before.version, before.resolution),
        "no agent moves a status"
    );
}

#[tokio::test]
async fn item_status_rejects_bad_arguments_and_oversize_or_empty_reasons() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let before_notes = fx.notes().await.len();

    let unknown = client
        .call(
            "item_status",
            json!({"status": "finished", "reason": "it is"}),
        )
        .await
        .expect("a call");
    assert!(
        refused(&unknown).starts_with("invalid arguments: unknown variant `finished`"),
        "{}",
        unknown.text
    );
    // MOD-144: `done` is a run's progress, never an item status an agent can ask for.
    let progress = client
        .call("item_status", json!({"status": "done", "reason": "it is"}))
        .await
        .expect("a call");
    assert!(
        refused(&progress).starts_with("invalid arguments: unknown variant `done`"),
        "{}",
        progress.text
    );
    let stray = client
        .call(
            "item_status",
            json!({"status": "open", "resolution": "done", "reason": "it is"}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&stray),
        "refused: a resolution goes with closed only"
    );
    let bad_resolution = client
        .call(
            "item_status",
            json!({"status": "closed", "resolution": "abandoned", "reason": "it is"}),
        )
        .await
        .expect("a call");
    assert!(
        refused(&bad_resolution).starts_with("invalid arguments: unknown variant `abandoned`"),
        "{}",
        bad_resolution.text
    );
    let empty = client
        .call(
            "item_status",
            json!({"status": "open", "reason": "  \t\n "}),
        )
        .await
        .expect("a call");
    assert_eq!(refused(&empty), "invalid arguments: reason is empty");
    let nul = client
        .call(
            "item_status",
            json!({"status": "open", "reason": "bad\0reason"}),
        )
        .await
        .expect("a call");
    assert!(refused(&nul).contains("NUL"), "{}", nul.text);
    let too_long = client
        .call(
            "item_status",
            json!({"status": "open", "reason": "x".repeat(STATUS_REQUEST_REASON_MAX + 1)}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&too_long),
        format!(
            "refused: reason is {} bytes, the limit is {STATUS_REQUEST_REASON_MAX}",
            STATUS_REQUEST_REASON_MAX + 1
        )
    );
    assert!(
        DraftStore::run_status_requests(&fx.store, fx.run)
            .await
            .expect("query")
            .is_empty(),
        "no refused call wrote a request"
    );

    // 2048 trimmed bytes with surrounding whitespace fits.
    ok(&client
        .call(
            "item_status",
            json!({"status": "open", "reason": format!(" {} ", "x".repeat(STATUS_REQUEST_REASON_MAX))}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        DraftStore::run_status_requests(&fx.store, fx.run)
            .await
            .expect("query")
            .len(),
        1
    );
    assert_eq!(fx.notes().await.len(), before_notes, "no note written");
}

/// MOD-154 D5 (R-ID-7, I-5, I-3): credentials in `reason` are scrubbed/refused fail-closed, a
/// lost lease answers `fenced: lease lost`, and a run is capped at 20 status requests.
#[tokio::test]
async fn item_status_refuses_credentials_fencing_and_run_cap() {
    let fx = Leased::ana_2().await;
    let host = fx
        .host()
        .with_scrubber(Arc::new(MinimalScrubber::new([SECRET.to_owned()])));
    let (_lease, mut client) = open(&host, fx.scope()).await;

    // Known secret is masked before storage; pattern credential fails closed.
    let masked = ok(&client
        .call(
            "item_status",
            json!({"status": "blocked", "reason": format!("needs {SECRET}")}),
        )
        .await
        .expect("a call"));
    let masked_id: StatusRequestId =
        serde_json::from_value(masked["request_id"].clone()).expect("request_id");
    let stored = DraftStore::run_status_requests(&fx.store, fx.run)
        .await
        .expect("query");
    assert_eq!(stored[0].id, masked_id);
    assert!(!stored[0].reason.contains(SECRET));
    assert_eq!(stored[0].reason, "needs [REDACTED]");

    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    let bad = client
        .call(
            "item_status",
            json!({"status": "blocked", "reason": format!("key {credential}")}),
        )
        .await
        .expect("a call");
    assert!(
        refused(&bad).starts_with("refused: the text matched credential rule "),
        "{}",
        bad.text
    );
    assert!(!bad.text.contains(credential), "{}", bad.text);

    // Fill up to 20, then check cap=20 refusal.
    for i in 1..STATUS_REQUESTS_PER_RUN {
        ok(&client
            .call(
                "item_status",
                json!({"status": "open", "reason": format!("request {i}")}),
            )
            .await
            .expect("a call"));
    }
    let over_cap = client
        .call(
            "item_status",
            json!({"status": "open", "reason": "twenty-first"}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&over_cap),
        format!(
            "refused: this run has proposed {STATUS_REQUESTS_PER_RUN} status requests, the most a run may"
        )
    );
    assert_eq!(
        DraftStore::run_status_requests(&fx.store, fx.run)
            .await
            .expect("query")
            .len(),
        STATUS_REQUESTS_PER_RUN
    );

    // A lost lease is refused as fenced and writes nothing.
    let fx2 = Leased::ana_2().await;
    let host2 = fx2.host();
    let (_lease2, mut client2) = open(&host2, fx2.scope()).await;
    fx2.take_the_lease().await;
    let fenced = client2
        .call(
            "item_status",
            json!({"status": "blocked", "reason": "late"}),
        )
        .await
        .expect("a call");
    assert_eq!(refused(&fenced), "fenced: lease lost");
    assert!(
        DraftStore::run_status_requests(&fx2.store, fx2.run)
            .await
            .expect("query")
            .is_empty()
    );
}

/// MOD-154 D5 (R-ID-6): `item_read` shows `status_requests` only to the proposing run.
#[tokio::test]
async fn item_read_shows_status_requests_only_to_the_proposing_run() {
    let fx_a = Leased::ana_2().await;
    let host_a = fx_a.host();
    let (_lease_a, mut client_a) = open(&host_a, fx_a.scope()).await;

    let first = ok(&client_a
        .call(
            "item_status",
            json!({"status": "blocked", "reason": "waiting"}),
        )
        .await
        .expect("a call"));
    let second = ok(&client_a
        .call(
            "item_status",
            json!({"status": "closed", "resolution": "done", "reason": "finished"}),
        )
        .await
        .expect("a call"));

    let own = ok(&client_a
        .call("item_read", json!({}))
        .await
        .expect("item_read"));
    assert_eq!(
        own["status_requests"],
        json!([
            {
                "request_id": first["request_id"],
                "requested_status": "blocked",
                "status": "pending",
                "author": {"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"},
            },
            {
                "request_id": second["request_id"],
                "requested_status": "closed",
                "resolution": "done",
                "status": "pending",
                "author": {"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"},
            },
        ])
    );

    // End run A and open run B on the same item: run B must not see run A's status requests.
    WriteStore::fail_run(&fx_a.store, fx_a.run, "ended", Utc::now())
        .await
        .expect("end run A");
    let fx_b = Leased::on_store(fx_a.store.clone(), fx_a.project, fx_a.item).await;
    let host_b = fx_b.host();
    let (_lease_b, mut client_b) = open(&host_b, fx_b.scope()).await;
    let other_run = ok(&client_b
        .call("item_read", json!({}))
        .await
        .expect("item_read"));
    assert!(other_run.get("status_requests").is_none(), "{other_run}");

    // A fresh chat reading the same item sees no `status_requests` either.
    let mut chat_scope = fx_b.scope();
    chat_scope.item_id = None;
    chat_scope.output_kind = None;
    chat_scope.fence = StepFence::Unleased;
    let (_chat_lease, mut chat_client) = open(&host_b, chat_scope).await;
    let chat_read = ok(&chat_client
        .call("item_read", json!({"key": "ANA-2"}))
        .await
        .expect("item_read"));
    assert!(chat_read.get("status_requests").is_none(), "{chat_read}");
}

// ---------------------------------------------------------------------------------------------
// item_link
// ---------------------------------------------------------------------------------------------

/// I-1: `to` is a key, resolved inside the scope's project: `htui`'s `FEAT-1`, not `agy`'s.
#[tokio::test]
async fn item_link_add_resolves_the_key_in_the_project() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "FEAT-1", "kind": "relates"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2", "to": "FEAT-1", "kind": "relates", "live": true})
    );
    assert!(fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
    assert!(!fx.live_link(ids::AGY_FEAT_1, LinkKind::Relates).await);
}

/// MOD-150 D9: `parent`, `duplicates` and `implements` go live at once, as the four old kinds do.
#[tokio::test]
async fn item_link_takes_the_new_kinds_live() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    for (to, id, kind, link_kind) in [
        ("FEAT-1", ids::HTUI_FEAT_1, "parent", LinkKind::Parent),
        (
            "FEAT-2",
            ids::HTUI_FEAT_2,
            "duplicates",
            LinkKind::Duplicates,
        ),
        ("ANA-1", ids::HTUI_ANA_1, "implements", LinkKind::Implements),
    ] {
        let answer = ok(&client
            .call("item_link", json!({"op": "add", "to": to, "kind": kind}))
            .await
            .expect("a call"));
        assert_eq!(
            answer,
            json!({"from": "ANA-2", "to": to, "kind": kind, "live": true}),
            "{kind}"
        );
        assert!(fx.live_link(id, link_kind).await, "{kind} is live");
    }
}

/// MOD-150 D4: a second `parent` is the store's one-line refusal, naming the current parent; the
/// first stays and the second never lands.
#[tokio::test]
async fn item_link_second_parent_is_one_line_naming_the_current_parent() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "FEAT-1", "kind": "parent"}),
        )
        .await
        .expect("a call"));
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "to": "FEAT-3", "kind": "parent"}),
        )
        .await
        .expect("a call");

    let reason = refused(&answer);
    assert_eq!(
        reason,
        format!(
            "refused: {}",
            second_parent(ids::HTUI_ANA_2, ids::HTUI_FEAT_1)
        )
    );
    assert!(!reason.contains('\n'), "one line: {reason}");
    assert!(!fx.live_link(ids::HTUI_FEAT_3, LinkKind::Parent).await);
    assert!(fx.live_link(ids::HTUI_FEAT_1, LinkKind::Parent).await);
}

/// MOD-150 D9: the schema offers the seven kinds and reads each one in a single line.
#[tokio::test]
async fn item_link_offers_the_seven_kinds() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    let listed = client
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    let item_link = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "item_link")
        .expect("item_link is offered")
        .clone();
    let kind = &item_link["inputSchema"]["properties"]["kind"];
    assert_eq!(
        kind["enum"],
        json!([
            "blocked_by",
            "origin",
            "relates",
            "supersedes",
            "parent",
            "duplicates",
            "implements"
        ])
    );
    let description = kind["description"]
        .as_str()
        .expect("kind has a description");
    assert_eq!(
        description,
        "How this item relates to `to`, read `<this item> <kind> <to>`: `blocked_by`: this item \
         cannot start until `to` is finished; `origin`: this item was spawned by `to`; `relates`: \
         see also; `supersedes`: this item replaces `to`; `parent`: this item is a part of `to`; \
         `duplicates`: this item is the same as `to`; `implements`: this item carries out `to`'s \
         decision. An item has at most one `parent` and one `duplicates`. A `to_document` link \
         takes only `origin`, `relates` or `implements`."
    );
    assert!(!description.contains('\n'), "one line: {description}");

    // MOD-150 M3 D11: `to` and `to_document` are both optional, one is named per call.
    let schema = &item_link["inputSchema"];
    assert_eq!(schema["required"], json!(["op", "kind"]));
    assert_eq!(
        schema["properties"]["to"]["description"],
        "The other item's key: `FEAT-12` in this project, `api:FEAT-12` in project `api`, or \
         `@shop:WS-1` for workspace `shop`'s own item (or use `to_document`)."
    );
    let document = &schema["properties"]["to_document"];
    assert_eq!(document["type"], json!(["object", "null"]), "{document}");
    assert_eq!(document["additionalProperties"], false, "{document}");
    assert_eq!(document["required"], json!(["owner", "kind"]), "{document}");
    let fields = &document["properties"];
    assert_eq!(fields["owner"]["type"], "string");
    assert_eq!(fields["kind"]["type"], "string");
    assert_eq!(fields["version"]["type"], json!(["integer", "null"]));
    for field in ["owner", "kind", "version"] {
        let line = fields[field]["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{field} has a description"));
        assert!(!line.contains('\n'), "{field} in one line: {line}");
    }
    assert!(
        !serde_json::to_string(schema)
            .expect("a schema")
            .contains("$ref"),
        "the document is inline: {schema}"
    );
}

/// MOD-118 M4 fix R2: `requirement_propose`'s `parts` element is inline, as `item_link`'s
/// document is, so the schema carries no `$ref` or `$defs` a client would have to resolve.
#[tokio::test]
async fn requirement_propose_schema_carries_no_ref() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;

    let listed = client
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    let propose = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "requirement_propose")
        .expect("requirement_propose is offered")
        .clone();
    let schema = &propose["inputSchema"];
    let text = serde_json::to_string(schema).expect("a schema");
    for needle in ["$ref", "$defs"] {
        assert!(!text.contains(needle), "{needle} in the schema: {schema}");
    }
    let part = &schema["properties"]["parts"]["items"];
    assert_eq!(part["type"], "object", "{part}");
    assert_eq!(part["additionalProperties"], false, "{part}");
    assert_eq!(
        part["required"],
        json!(["project", "area", "body"]),
        "{part}"
    );
}

#[tokio::test]
async fn item_link_to_another_projects_key_is_out_of_scope() {
    // `agy` has `ANA-1`, `FEAT-1` and `FIX-1`; `FEAT-3` is `htui`'s only.
    let fx = Leased::on(ids::PROJECT_AGY, ids::AGY_FIX_1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let foreign_id = ids::HTUI_FEAT_3.to_string();
    for to in ["FEAT-3", foreign_id.as_str()] {
        for op in ["add", "remove"] {
            let answer = client
                .call("item_link", json!({"op": op, "to": to, "kind": "relates"}))
                .await
                .expect("a call");
            assert_eq!(
                refused(&answer),
                format!("out of scope: {to} is not an item of this project or its workspaces"),
                "{op}"
            );
        }
    }
    assert!(!fx.live_link(ids::HTUI_FEAT_3, LinkKind::Relates).await);
}

/// MOD-147 D2, D3: `htui` and `agy` are both members of Platform, so an `agy` step reaches
/// `htui:FEAT-3`; the answer names it qualified, as the agent did.
#[tokio::test]
async fn item_link_add_resolves_a_qualified_key_of_a_co_member() {
    let fx = Leased::on(ids::PROJECT_AGY, ids::AGY_FIX_1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "htui:FEAT-3", "kind": "relates"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "FIX-1", "to": "htui:FEAT-3", "kind": "relates", "live": true})
    );
    assert!(fx.live_link(ids::HTUI_FEAT_3, LinkKind::Relates).await);
}

/// MOD-147 D2, D3: `@platform:WS-1` names Platform's own item, which a member's step reaches.
#[tokio::test]
async fn item_link_add_reaches_the_workspaces_own_item() {
    let store = MemStore::demo();
    let (ws, key) = ws_item(&store, ids::PROJECT_SCOPE_PLATFORM).await;
    assert_eq!(key, "WS-1", "Platform's first workspace item");
    let fx = Leased::on_store(store, ids::PROJECT_HTUI, ids::HTUI_ANA_2).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "@platform:WS-1", "kind": "blocked_by"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2", "to": "@platform:WS-1", "kind": "blocked_by", "live": true})
    );
    assert!(fx.live_link(ws, LinkKind::BlockedBy).await);
}

/// MOD-147 D3, D7, D8: a step on the scope row's item (its run fills Platform as its workspace)
/// reaches a member's item through its owner workspace.
#[tokio::test]
async fn item_link_from_a_scope_row_reaches_a_member() {
    let store = MemStore::demo();
    let (ws, _) = ws_item(&store, ids::PROJECT_SCOPE_PLATFORM).await;
    let fx = Leased::on_store(store, ids::PROJECT_SCOPE_PLATFORM, ws).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "htui:FEAT-1", "kind": "relates"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "WS-1", "to": "htui:FEAT-1", "kind": "relates", "live": true})
    );
    assert!(fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
}

/// MOD-147 edge 2: a key qualified with the session's own project answers the canonical bare key.
#[tokio::test]
async fn item_link_names_its_own_project_bare() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "to": "htui:FEAT-1", "kind": "relates"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2", "to": "FEAT-1", "kind": "relates", "live": true})
    );
    assert!(fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
}

/// MOD-147 D3: `vulkan-tutorials` is Graphics' member, outside every workspace `htui` belongs to;
/// the store's `link_outside_reach` reads as `out of scope`, with the agent's own text.
#[tokio::test]
async fn item_link_outside_the_workspaces_is_out_of_scope() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "to": "vulkan-tutorials:FEAT-1", "kind": "relates"}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "out of scope: vulkan-tutorials:FEAT-1 is not an item of this project or its workspaces"
    );
    assert!(!fx.live_link(ids::VULKAN_FEAT_1, LinkKind::Relates).await);
}

/// MOD-147 edge 9: `withdraw_link` keeps no reach check, so a `remove` of an item of another
/// project that holds no live link answers `not yours` (this run proposed nothing live there),
/// with the keys only: never the items' ids, which would name an item outside the reach.
#[tokio::test]
async fn item_link_remove_of_another_projects_item_is_not_yours() {
    let store = MemStore::demo();
    let (ws, _) = ws_item(&store, ids::PROJECT_SCOPE_GRAPHICS).await;
    let fx = Leased::on_store(store, ids::PROJECT_HTUI, ids::HTUI_ANA_2).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    // `vulkan-tutorials` and `@graphics` lie outside the reach, `agy` inside it.
    for to in ["vulkan-tutorials:FEAT-1", "@graphics:WS-1", "agy:FEAT-1"] {
        let answer = client
            .call(
                "item_link",
                json!({"op": "remove", "to": to, "kind": "relates"}),
            )
            .await
            .expect("a call");
        assert_eq!(
            refused(&answer),
            format!("not yours: ANA-2 relates {to} is no live link this run proposed"),
        );
    }
    for item in [ids::VULKAN_FEAT_1, ws, ids::AGY_FEAT_1] {
        assert!(!fx.live_link(item, LinkKind::Relates).await);
    }
}

/// MOD-147 edge 9: a second `remove` of a link this run proposed to a co-member's item and already
/// withdrew answers `not yours` too, and its sentence stays true: the link was this run's, it is
/// just no longer live.
#[tokio::test]
async fn item_link_second_remove_of_a_co_members_link_is_no_live_link() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let link = json!({"op": "add", "to": "agy:FEAT-1", "kind": "relates"});
    ok(&client.call("item_link", link).await.expect("a call"));
    let remove = json!({"op": "remove", "to": "agy:FEAT-1", "kind": "relates"});
    let first = ok(&client
        .call("item_link", remove.clone())
        .await
        .expect("a call"));
    assert_eq!(
        first,
        json!({"from": "ANA-2", "to": "agy:FEAT-1", "kind": "relates", "live": false})
    );
    let second = client.call("item_link", remove).await.expect("a call");
    assert_eq!(
        refused(&second),
        "not yours: ANA-2 relates agy:FEAT-1 is no live link this run proposed"
    );
    assert!(!fx.live_link(ids::AGY_FEAT_1, LinkKind::Relates).await);
}

/// MOD-147 edges 1 and 3: no project has the slug `nope`, and no workspace is called `gone`.
#[tokio::test]
async fn item_link_to_an_unknown_slug_is_out_of_scope() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    for to in ["nope:FEAT-1", "@gone:WS-1"] {
        for op in ["add", "remove"] {
            let answer = client
                .call("item_link", json!({"op": op, "to": to, "kind": "relates"}))
                .await
                .expect("a call");
            assert_eq!(
                refused(&answer),
                format!("out of scope: {to} is not an item of this project or its workspaces"),
                "{op}"
            );
        }
    }
}

#[tokio::test]
async fn item_link_to_itself_is_refused() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "to": "ANA-2", "kind": "relates"}),
        )
        .await
        .expect("a call");
    assert!(
        refused(&answer).starts_with("refused: an item cannot link to itself"),
        "{}",
        answer.text
    );
    assert!(!fx.live_link(fx.item, LinkKind::Relates).await);
}

/// PRD OQ-4: the importer's `FIX-1 blocked_by ANA-1` is not this run's to withdraw.
#[tokio::test]
async fn item_link_remove_of_a_link_this_run_did_not_propose_is_not_yours() {
    let fx = Leased::on(ids::PROJECT_AGY, ids::AGY_FIX_1).await;
    assert!(fx.live_link(ids::AGY_ANA_1, LinkKind::BlockedBy).await);
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = client
        .call(
            "item_link",
            json!({"op": "remove", "to": "ANA-1", "kind": "blocked_by"}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "not yours: FIX-1 blocked_by ANA-1 was not proposed by this run"
    );
    assert!(
        fx.live_link(ids::AGY_ANA_1, LinkKind::BlockedBy).await,
        "the link stays live"
    );
}

#[tokio::test]
async fn item_link_remove_of_its_own_proposal_tombstones_it() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let link = json!({"op": "add", "to": "ANA-1", "kind": "origin"});
    ok(&client.call("item_link", link).await.expect("a call"));
    assert!(fx.live_link(ids::HTUI_ANA_1, LinkKind::Origin).await);
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "remove", "to": "ANA-1", "kind": "origin"}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2", "to": "ANA-1", "kind": "origin", "live": false})
    );
    assert!(
        !fx.live_link(ids::HTUI_ANA_1, LinkKind::Origin).await,
        "the link is tombstoned"
    );
}

// ---------------------------------------------------------------------------------------------
// item_link to a document (MOD-150 M3 D11)
// ---------------------------------------------------------------------------------------------

/// Writes `n` more versions of `item`'s `kind` (the demo has `htui` `ANA-1`'s `verdict` v1).
async fn item_versions(store: &MemStore, item: ItemId, kind: &str, n: usize) {
    for _ in 0..n {
        store
            .write_document(NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: kind.to_owned(),
                title: format!("{kind} of {item}"),
                body: String::new(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            })
            .await
            .expect("a document");
    }
}

/// Writes one more version of `project`'s own `kind`.
async fn owner_version(store: &MemStore, project: ProjectId, kind: &str) {
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: project,
            kind: kind.to_owned(),
            title: format!("{kind} of {project}"),
            body: String::new(),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .expect("an owner document");
}

impl Leased {
    /// The live document links of the scope item, as its zero-hop graph reads them.
    async fn linked_documents(&self) -> Vec<LinkedDocument> {
        self.store
            .links(self.item, 0)
            .await
            .expect("links")
            .documents
    }

    /// `(owner item, doc kind, version, latest)` of each live document link of the scope item.
    async fn pins(&self) -> Vec<(Option<ItemId>, String, i32, i32)> {
        self.linked_documents()
            .await
            .into_iter()
            .map(|doc| {
                (
                    doc.owner_item,
                    doc.doc_kind,
                    doc.version,
                    doc.latest_version,
                )
            })
            .collect()
    }
}

/// D3, D11: no version pins the latest at write; the reply names it and the latest, and the
/// graph reads the same link.
#[tokio::test]
async fn item_link_to_document_pins_the_latest_version() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::HTUI_ANA_1, "verdict", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "kind": "implements",
                   "to_document": {"owner": "ANA-1", "kind": "verdict"}}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2",
               "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 2, "latest": 2},
               "kind": "implements", "live": true})
    );
    let documents = fx.linked_documents().await;
    assert_eq!(documents.len(), 1, "{documents:?}");
    let doc = &documents[0];
    assert_eq!(
        (
            doc.from_item_id,
            doc.kind,
            doc.owner_item,
            doc.doc_kind.as_str(),
            doc.version,
            doc.latest_version,
        ),
        (
            fx.item,
            ArtifactLinkKind::Implements,
            Some(ids::HTUI_ANA_1),
            "verdict",
            2,
            2
        )
    );
}

/// D3: a named version is pinned as named, below the latest.
#[tokio::test]
async fn item_link_to_document_names_a_version() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::HTUI_ANA_1, "verdict", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "kind": "relates",
                   "to_document": {"owner": "htui:ANA-1", "kind": "verdict", "version": 1}}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2",
               "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 1, "latest": 2},
               "kind": "relates", "live": true}),
        "the own project's qualified key answers bare"
    );
    assert_eq!(
        fx.pins().await,
        [(Some(ids::HTUI_ANA_1), "verdict".to_owned(), 1, 2)]
    );
}

/// MOD-147 D2, D3: an `agy` step reaches a co-member's document; the reply names it qualified.
#[tokio::test]
async fn item_link_to_document_of_a_co_member_reads_qualified() {
    let fx = Leased::on(ids::PROJECT_AGY, ids::AGY_FIX_1).await;
    item_versions(&fx.store, ids::HTUI_FEAT_3, "spec", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "add", "kind": "origin",
                   "to_document": {"owner": "htui:FEAT-3", "kind": "spec"}}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "FIX-1",
               "to_document": {"owner": "htui:FEAT-3", "kind": "spec", "version": 1, "latest": 1},
               "kind": "origin", "live": true})
    );
    assert_eq!(
        fx.pins().await,
        [(Some(ids::HTUI_FEAT_3), "spec".to_owned(), 1, 1)]
    );
}

/// D3: an owner that is no item key is a project slug, and a workspace's scope row is its `@`
/// slug; the reply names the owner by that slug.
#[tokio::test]
async fn item_link_to_document_by_project_slug() {
    let fx = Leased::ana_2().await;
    owner_version(&fx.store, ids::PROJECT_HTUI, "goals").await;
    owner_version(&fx.store, ids::PROJECT_HTUI, "goals").await;
    owner_version(&fx.store, ids::PROJECT_SCOPE_PLATFORM, "charter").await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    for (owner, kind, version) in [("htui", "goals", 2), ("@platform", "charter", 1)] {
        let answer = ok(&client
            .call(
                "item_link",
                json!({"op": "add", "kind": "relates",
                       "to_document": {"owner": owner, "kind": kind}}),
            )
            .await
            .expect("a call"));
        assert_eq!(
            answer,
            json!({"from": "ANA-2",
                   "to_document": {"owner": owner, "kind": kind, "version": version,
                                   "latest": version},
                   "kind": "relates", "live": true}),
            "{owner}"
        );
    }
    let mut pins = fx.pins().await;
    pins.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        pins,
        [
            (None, "charter".to_owned(), 1, 1),
            (None, "goals".to_owned(), 2, 2)
        ]
    );
}

/// D4, D11: a second version of the same owner's kind is one line naming the pinned version;
/// the first pin stays.
#[tokio::test]
async fn item_link_to_document_second_version_is_one_line() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::HTUI_ANA_1, "verdict", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    ok(&client
        .call(
            "item_link",
            json!({"op": "add", "kind": "implements",
                   "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 1}}),
        )
        .await
        .expect("a call"));
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "kind": "implements",
                   "to_document": {"owner": "htui:ANA-1", "kind": "verdict"}}),
        )
        .await
        .expect("a call");
    let reason = refused(&answer);
    assert_eq!(
        reason,
        "refused: ANA-2 already has an implements link to ANA-1 verdict v1; remove it before \
         linking another version"
    );
    assert!(!reason.contains('\n'), "one line: {reason}");
    assert_eq!(
        fx.pins().await,
        [(Some(ids::HTUI_ANA_1), "verdict".to_owned(), 1, 2)]
    );
}

/// D4, D11, R1 L3: the same one line for an owner document, named by project slug or by a
/// workspace's `@` slug; the pin is read back by that slug.
#[tokio::test]
async fn item_link_to_owner_document_second_version_is_one_line() {
    let fx = Leased::ana_2().await;
    for _ in 0..2 {
        owner_version(&fx.store, ids::PROJECT_HTUI, "goals").await;
        owner_version(&fx.store, ids::PROJECT_SCOPE_PLATFORM, "charter").await;
    }
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    for (kind, owner, doc_kind, article) in [
        ("relates", "htui", "goals", "a"),
        ("origin", "@platform", "charter", "an"),
    ] {
        ok(&client
            .call(
                "item_link",
                json!({"op": "add", "kind": kind,
                       "to_document": {"owner": owner, "kind": doc_kind, "version": 1}}),
            )
            .await
            .expect("a call"));
        let answer = client
            .call(
                "item_link",
                json!({"op": "add", "kind": kind,
                       "to_document": {"owner": owner, "kind": doc_kind}}),
            )
            .await
            .expect("a call");
        assert_eq!(
            refused(&answer),
            format!(
                "refused: ANA-2 already has {article} {kind} link to {owner} {doc_kind} v1; \
                 remove it before linking another version"
            ),
            "{owner}"
        );
    }
    let mut pins = fx.pins().await;
    pins.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        pins,
        [
            (None, "charter".to_owned(), 1, 2),
            (None, "goals".to_owned(), 1, 2)
        ]
    );
}

/// D11: a document link takes `origin`, `relates` or `implements` only.
#[tokio::test]
async fn item_link_to_document_with_blocked_by_is_refused() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    for op in ["add", "remove"] {
        for kind in ["blocked_by", "supersedes", "parent", "duplicates"] {
            let answer = client
                .call(
                    "item_link",
                    json!({"op": op, "kind": kind,
                           "to_document": {"owner": "ANA-1", "kind": "verdict"}}),
                )
                .await
                .expect("a call");
            assert_eq!(
                refused(&answer),
                "refused: a link to a document is origin, relates or implements",
                "{op} {kind}"
            );
        }
    }
    assert!(fx.linked_documents().await.is_empty());
}

/// D11: `to` and `to_document` together name two targets.
#[tokio::test]
async fn item_link_with_both_targets_is_invalid() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "kind": "relates", "to": "FEAT-1",
                   "to_document": {"owner": "ANA-1", "kind": "verdict"}}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "invalid arguments: name `to` or `to_document`"
    );
    assert!(!fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
    assert!(fx.linked_documents().await.is_empty());
}

/// D11: neither `to` nor `to_document` names no target.
#[tokio::test]
async fn item_link_with_neither_target_is_invalid() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    for op in ["add", "remove"] {
        let answer = client
            .call("item_link", json!({"op": op, "kind": "relates"}))
            .await
            .expect("a call");
        assert_eq!(
            refused(&answer),
            "invalid arguments: name `to` or `to_document`",
            "{op}"
        );
    }
}

/// D4, D11: `remove` tombstones the link this run proposed, whatever version it pins; the reply
/// names that version and reads `live: false`.
#[tokio::test]
async fn item_link_remove_to_document_tombstones_it() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::HTUI_ANA_1, "verdict", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    ok(&client
        .call(
            "item_link",
            json!({"op": "add", "kind": "origin",
                   "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 1}}),
        )
        .await
        .expect("a call"));
    let answer = ok(&client
        .call(
            "item_link",
            json!({"op": "remove", "kind": "origin",
                   "to_document": {"owner": "ANA-1", "kind": "verdict"}}),
        )
        .await
        .expect("a call"));
    assert_eq!(
        answer,
        json!({"from": "ANA-2",
               "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 1, "latest": 2},
               "kind": "origin", "live": false})
    );
    assert!(
        fx.linked_documents().await.is_empty(),
        "the link is tombstoned"
    );
}

/// D5, D11: `vulkan-tutorials` lies outside every workspace `htui` belongs to, so its document
/// is `out of scope`; a document no owner has is `not found`, with the agent's own label.
#[tokio::test]
async fn item_link_to_document_outside_reach_is_out_of_scope() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::VULKAN_FEAT_1, "verdict", 1).await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let answer = client
        .call(
            "item_link",
            json!({"op": "add", "kind": "relates",
                   "to_document": {"owner": "vulkan-tutorials:FEAT-1", "kind": "verdict"}}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "out of scope: document vulkan-tutorials:FEAT-1 verdict is outside this project and its \
         workspaces"
    );
    let missing = client
        .call(
            "item_link",
            json!({"op": "add", "kind": "relates",
                   "to_document": {"owner": "ANA-1", "kind": "verdict", "version": 9}}),
        )
        .await
        .expect("a call");
    assert_eq!(refused(&missing), "not found: document ANA-1 verdict v9");
    assert!(fx.linked_documents().await.is_empty());
}

/// R1 M1: on `add`, whether an owner outside the reach exists, or has the kind or version named,
/// never shows: each refusal is the same sentence, the agent's label aside. On `remove` only an
/// owner that resolves to nothing reads out of scope; an existing owner with no live link reads
/// `not found: item_artifact_link`, as a withdraw checks no reach (`withdraw_link`, MOD-147 edge 9).
#[tokio::test]
async fn item_link_to_document_outside_reach_never_says_what_exists() {
    let fx = Leased::ana_2().await;
    item_versions(&fx.store, ids::VULKAN_FEAT_1, "verdict", 1).await;
    owner_version(&fx.store, ids::PROJECT_VULKAN, "goals").await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let mut replies = Vec::new();
    for (owner, kind, version) in [
        ("vulkan-tutorials", "goals", None),
        ("no-such-project", "goals", None),
        ("vulkan-tutorials", "ruling", None),
        ("vulkan-tutorials", "goals", Some(9)),
        ("vulkan-tutorials:FEAT-1", "verdict", None),
        ("vulkan-tutorials:NOPE-9", "verdict", None),
        ("NOPE-9", "verdict", None),
    ] {
        let label = match version {
            Some(version) => format!("{owner} {kind} v{version}"),
            None => format!("{owner} {kind}"),
        };
        let answer = client
            .call(
                "item_link",
                json!({"op": "add", "kind": "relates",
                       "to_document": {"owner": owner, "kind": kind, "version": version}}),
            )
            .await
            .expect("a call");
        replies.push((label.clone(), refused(&answer).replace(&label, "<label>")));
    }
    let expected = "out of scope: document <label> is outside this project and its workspaces";
    for (label, reply) in &replies {
        assert_eq!(reply, expected, "{label}");
    }
    let unknown = client
        .call(
            "item_link",
            json!({"op": "remove", "kind": "relates",
                   "to_document": {"owner": "no-such-project", "kind": "goals"}}),
        )
        .await
        .expect("a call");
    assert_eq!(
        refused(&unknown).replace("no-such-project goals", "<label>"),
        expected,
        "a remove naming an unknown owner"
    );
    assert!(fx.linked_documents().await.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Every backlog tool
// ---------------------------------------------------------------------------------------------

/// One valid call of each backlog tool, in table order.
fn backlog_calls() -> [(&'static str, Value); 4] {
    [
        ("document_write", json!({"body": "a plan"})),
        ("note_add", json!({"body": "a note"})),
        (
            "item_status",
            json!({"status": "blocked", "reason": "it works"}),
        ),
        (
            "item_link",
            json!({"op": "add", "to": "FEAT-1", "kind": "relates"}),
        ),
    ]
}

/// I-6: once the lease drops (or the host closes) every tool answers `session ended` and writes
/// nothing.
#[tokio::test]
async fn every_backlog_tool_after_the_session_ended_answers_session_ended() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (lease, mut dropped) = open(&host, fx.scope()).await;
    let (_closed_lease, mut closed) = open(&host, fx.scope()).await;
    let names = dropped.tool_names().await.expect("tools/list");
    for (name, _) in backlog_calls() {
        assert!(
            names.iter().any(|n| n == name),
            "{name} is offered: {names:?}"
        );
    }
    let (documents, notes) = (fx.documents().await, fx.notes().await.len());

    drop(lease);
    for (name, arguments) in backlog_calls() {
        let answer = dropped.call(name, arguments).await.expect("a call");
        assert_eq!(refused(&answer), "session ended", "{name} after the drop");
    }
    host.close();
    for (name, arguments) in backlog_calls() {
        let answer = closed.call(name, arguments).await.expect("a call");
        assert_eq!(refused(&answer), "session ended", "{name} after close");
    }
    assert_eq!(fx.documents().await, documents);
    assert_eq!(fx.notes().await.len(), notes);
    assert!(!fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
}

/// I-1: no backlog tool takes a run, step, project, item or box: the schema offers none and a
/// call naming one is refused before anything is written.
#[tokio::test]
async fn no_backlog_tool_accepts_a_run_project_or_item_id_argument() {
    let fx = Leased::ana_2().await;
    let host = fx.host();
    let (_lease, mut client) = open(&host, fx.scope()).await;
    let listed = client
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    let foreign = [
        ("run_id", RunId::new().to_string()),
        ("step_id", StepId::new().to_string()),
        ("project_id", ids::PROJECT_AGY.to_string()),
        ("item_id", ids::HTUI_FEAT_1.to_string()),
        ("box_id", ids::BOX.to_string()),
    ];
    let (documents, notes) = (fx.documents().await, fx.notes().await.len());
    for (name, arguments) in backlog_calls() {
        let tool = listed["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} is offered"));
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false, "{name}");
        for (field, value) in &foreign {
            assert!(
                schema["properties"].get(field).is_none(),
                "{name} offers {field}"
            );
            let mut arguments = arguments.clone();
            arguments[field] = json!(value);
            let answer = client.call(name, arguments).await.expect("a call");
            assert!(
                refused(&answer)
                    .starts_with(&format!("invalid arguments: unknown field `{field}`")),
                "{name} with {field}: {}",
                answer.text
            );
        }
    }
    assert_eq!(fx.documents().await, documents);
    assert_eq!(fx.notes().await.len(), notes);
    assert!(!fx.live_link(ids::HTUI_FEAT_1, LinkKind::Relates).await);
}
