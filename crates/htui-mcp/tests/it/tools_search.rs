//! MOD-11 T7: `search_concepts` through `McpHost::client` (blueprint §10, §2.10, §2.11; plan
//! I-1, I-7, R-STO-8).
//!
//! MOD-112 M4 T2: the search reaches the session's workspace (M4 plan D1-D4, D6-D12;
//! `R-MCP-1`, `R-ID-6`): the reach's projects and workspaces, `project` narrowing within it,
//! keys qualified by the reach, note and transcript hits with their author, every leaf scrubbed,
//! and the workspaces whose collection failed named.
//!
//! The concept index is a [`ConceptSearch`] double that records every query it is asked and
//! answers what the case scripted. The host is `McpHost<Backend>` over a `MemStore::demo()`
//! (blueprint B-1): workspace `Platform` holds `htui` and `agy`, `Graphics` holds
//! `vulkan-tutorials`. The scope is built here, never from tool arguments (I-1).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use htui_core::fixtures::ids;
use htui_core::model::{
    EventKind, EventRole, ItemId, MemoryKind, MemoryScope, MemorySource, ProjectId, RunId, Status,
    StepId, Transport, WorkspaceId, WorkspaceProject,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, StepFence, WriteStore};
use htui_mcp::protocol::CallResult;
use htui_mcp::search::{
    ConceptAbout, ConceptAnswer, ConceptHit, ConceptQuery, ConceptSearch, ConceptType, OwnerKind,
};
use htui_mcp::{ENV_TOKEN, McpClient, McpHost};
use htui_orch::tools::{ToolHost, ToolLease, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A concept index that records its queries and answers a scripted outcome.
#[derive(Debug)]
struct Recording {
    /// Every query asked, in order.
    queries: Mutex<Vec<ConceptQuery>>,
    /// What every search answers.
    answer: Result<ConceptAnswer, String>,
    /// MOD-160 D5: whether a session opened now is offered the tool.
    offered: AtomicBool,
}

impl Recording {
    fn answering(answer: Result<ConceptAnswer, String>) -> Arc<Self> {
        Arc::new(Self {
            queries: Mutex::new(Vec::new()),
            answer,
            offered: AtomicBool::new(true),
        })
    }

    /// Answers `hits`, every workspace read.
    fn hits(hits: Vec<ConceptHit>) -> Arc<Self> {
        Self::answering(Ok(ConceptAnswer {
            hits,
            unavailable: Vec::new(),
        }))
    }

    fn set_offered(&self, offered: bool) {
        self.offered.store(offered, Ordering::SeqCst);
    }

    fn empty() -> Arc<Self> {
        Self::hits(Vec::new())
    }

    fn queries(&self) -> Vec<ConceptQuery> {
        self.queries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ConceptSearch for Recording {
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>> {
        self.queries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(query);
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }

    fn offered(&self) -> bool {
        self.offered.load(Ordering::SeqCst)
    }
}

/// A phase step's scope in `project`, its run's recorded workspace `workspace`: an item, a kind,
/// a lease. The run and the step need not exist for a search.
fn step_scope(project: ProjectId, workspace: Option<WorkspaceId>) -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: project,
        workspace_id: workspace,
        item_id: Some(ItemId::new()),
        box_id: ids::BOX,
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: StepFence::Lease(uuid::Uuid::new_v4()),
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

/// An `htui` step whose run recorded workspace `Platform`.
fn htui_step() -> ToolScope {
    step_scope(ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM))
}

/// An `agy` step whose run recorded workspace `Platform`.
fn agy_step() -> ToolScope {
    step_scope(ids::PROJECT_AGY, Some(ids::WORKSPACE_PLATFORM))
}

/// A fresh chat's scope (OQ-8): no item, no kind, no lease, no workspace.
fn fresh_chat_scope() -> ToolScope {
    ToolScope {
        workspace_id: None,
        item_id: None,
        output_kind: None,
        fence: StepFence::Unleased,
        ..htui_step()
    }
}

/// A host over `store`, with `search` attached when given.
fn host_on(store: &MemStore, search: Option<Arc<Recording>>) -> McpHost<Backend> {
    let host = McpHost::new(Backend::memory(store.clone())).expect("a host");
    match search {
        Some(search) => host.with_search(search),
        None => host,
    }
}

/// A host over the demo store, with `search` attached when given.
fn host(search: Option<Arc<Recording>>) -> McpHost<Backend> {
    host_on(&MemStore::demo(), search)
}

/// A live session on `scope` and its initialised client. The host and the lease must outlive the
/// client's calls: dropping either ends the session.
async fn open<H: htui_core::store::WorkerHost>(
    host: &McpHost<H>,
    scope: ToolScope,
) -> (ToolLease, McpClient) {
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

/// `search_concepts`' answer to `args`.
async fn search(client: &mut McpClient, args: Value) -> CallResult {
    client.call("search_concepts", args).await.expect("a call")
}

/// A hit of `point_type`, owned as `owner_kind`, in `project`, keyed `key`; no optional field.
fn hit(
    point_type: ConceptType,
    owner_kind: OwnerKind,
    project: ProjectId,
    key: &str,
) -> ConceptHit {
    ConceptHit {
        point_type,
        owner_kind,
        key: key.to_owned(),
        document_kind: None,
        resolution: None,
        state: None,
        score: 1.0,
        snippet: format!("{key} snippet"),
        project_id: project,
        about: None,
    }
}

fn requirement_hit() -> ConceptHit {
    ConceptHit {
        state: Some("active".to_owned()),
        score: 0.5,
        snippet: "A search is always scoped.".to_owned(),
        ..hit(
            ConceptType::Requirement,
            OwnerKind::Requirement,
            ids::PROJECT_HTUI,
            "R-STO-8",
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// D1: the projects are the reach's (home first, then the workspace's scope row and members),
/// the collections its workspaces'; neither comes from the arguments (I-1).
#[tokio::test]
async fn a_search_reaches_the_sessions_workspace() {
    let index = Recording::empty();
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, agy_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "scoped search"})).await);
    assert_eq!(answer, json!({"hits": []}));

    let narrowed = ok(&search(
        &mut client,
        json!({
            "query": "decisions",
            "types": ["item", "document"],
            "statuses": ["closed"],
            "limit": 3
        }),
    )
    .await);
    assert_eq!(narrowed, json!({"hits": []}));

    let reach = vec![
        ids::PROJECT_AGY,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::PROJECT_HTUI,
    ];
    assert_eq!(
        index.queries(),
        [
            ConceptQuery {
                text: "scoped search".to_owned(),
                projects: reach.clone(),
                workspaces: vec![ids::WORKSPACE_PLATFORM],
                types: Vec::new(),
                statuses: Vec::new(),
                limit: 10,
            },
            ConceptQuery {
                text: "decisions".to_owned(),
                projects: reach,
                workspaces: vec![ids::WORKSPACE_PLATFORM],
                types: vec![ConceptType::Item, ConceptType::Document],
                statuses: vec![Status::Closed],
                limit: 3,
            },
        ],
        "the reach is the scope's, the limit defaults to ten"
    );

    // I-1: the projects and the run never come from the arguments.
    for (naming, field) in [
        (
            json!({"query": "x", "projects": [ids::PROJECT_HTUI]}),
            "projects",
        ),
        (json!({"query": "x", "run_id": RunId::new()}), "run_id"),
        (json!({"query": "x", "workspace": "platform"}), "workspace"),
    ] {
        let answer = search(&mut client, naming).await;
        assert!(
            refused(&answer).starts_with(&format!("invalid arguments: unknown field `{field}`")),
            "{}",
            answer.text
        );
    }
    assert_eq!(index.queries().len(), 2, "a refused call never searches");
}

/// D1: a run with no recorded workspace searches every workspace of its project; with one, only
/// it.
#[tokio::test]
async fn a_run_with_no_workspace_searches_every_workspace_of_its_project() {
    let store = MemStore::demo();
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_HTUI,
            position: 9,
        })
        .await
        .expect("htui joins Graphics");
    let index = Recording::empty();
    let host = host_on(&store, Some(Arc::clone(&index)));

    let (_every, mut every) = open(&host, step_scope(ids::PROJECT_HTUI, None)).await;
    ok(&search(&mut every, json!({"query": "x"})).await);
    let (_one, mut one) = open(&host, htui_step()).await;
    ok(&search(&mut one, json!({"query": "x"})).await);

    let queries = index.queries();
    let mut workspaces = queries[0].workspaces.clone();
    workspaces.sort_unstable();
    let mut both = vec![ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS];
    both.sort_unstable();
    assert_eq!(workspaces, both);
    assert_eq!(queries[0].projects[0], ids::PROJECT_HTUI, "home first");
    for project in [
        ids::PROJECT_VULKAN,
        ids::PROJECT_SCOPE_GRAPHICS,
        ids::PROJECT_AGY,
        ids::PROJECT_SCOPE_PLATFORM,
    ] {
        assert!(
            queries[0].projects.contains(&project),
            "{:?}",
            queries[0].projects
        );
    }

    assert_eq!(queries[1].workspaces, [ids::WORKSPACE_PLATFORM]);
    assert_eq!(
        queries[1].projects,
        [
            ids::PROJECT_HTUI,
            ids::PROJECT_SCOPE_PLATFORM,
            ids::PROJECT_AGY
        ]
    );
}

/// D3: `project` narrows the projects to one slug of the reach and keeps its workspaces; a slug
/// outside it is refused, and the refused call never searches.
#[tokio::test]
async fn project_narrows_within_the_reach_and_refuses_outside() {
    let index = Recording::empty();
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, agy_step()).await;

    ok(&search(&mut client, json!({"query": "x", "project": "htui"})).await);
    ok(&search(&mut client, json!({"query": "x", "project": "@platform"})).await);
    let queries = index.queries();
    assert_eq!(queries[0].projects, [ids::PROJECT_HTUI]);
    assert_eq!(queries[0].workspaces, [ids::WORKSPACE_PLATFORM]);
    assert_eq!(queries[1].projects, [ids::PROJECT_SCOPE_PLATFORM]);
    assert_eq!(queries[1].workspaces, [ids::WORKSPACE_PLATFORM]);

    let answer = search(
        &mut client,
        json!({"query": "x", "project": "vulkan-tutorials"}),
    )
    .await;
    assert_eq!(
        refused(&answer),
        "out of scope: project vulkan-tutorials is not in this workspace"
    );
    assert_eq!(index.queries().len(), 2, "a refused call never searches");
}

/// D7: a hit carries its project's slug and a key qualified by the reach (bare at home); an owner
/// document keeps its slug as its key, and a hit outside the reach is dropped.
#[tokio::test]
async fn hits_carry_their_project_and_a_canonical_key() {
    let index = Recording::hits(vec![
        hit(
            ConceptType::Item,
            OwnerKind::Item,
            ids::PROJECT_HTUI,
            "FEAT-1",
        ),
        hit(
            ConceptType::Item,
            OwnerKind::Item,
            ids::PROJECT_AGY,
            "FEAT-2",
        ),
        ConceptHit {
            document_kind: Some("goals".to_owned()),
            ..hit(
                ConceptType::Document,
                OwnerKind::Project,
                ids::PROJECT_AGY,
                "agy",
            )
        },
        ConceptHit {
            document_kind: Some("goals".to_owned()),
            ..hit(
                ConceptType::Document,
                OwnerKind::Project,
                ids::PROJECT_HTUI,
                "htui",
            )
        },
        hit(
            ConceptType::Item,
            OwnerKind::Item,
            ids::PROJECT_VULKAN,
            "FEAT-1",
        ),
    ]);
    let host = host(Some(index));
    let (_lease, mut client) = open(&host, agy_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "x"})).await);
    assert_eq!(
        answer,
        json!({"hits": [
            {
                "point_type": "item",
                "owner_kind": "item",
                "key": "htui:FEAT-1",
                "project": "htui",
                "score": 1.0,
                "snippet": "FEAT-1 snippet"
            },
            {
                "point_type": "item",
                "owner_kind": "item",
                "key": "FEAT-2",
                "project": "agy",
                "score": 1.0,
                "snippet": "FEAT-2 snippet"
            },
            {
                "point_type": "document",
                "owner_kind": "project",
                "key": "agy",
                "project": "agy",
                "document_kind": "goals",
                "score": 1.0,
                "snippet": "agy snippet"
            },
            {
                "point_type": "document",
                "owner_kind": "project",
                "key": "htui",
                "project": "htui",
                "document_kind": "goals",
                "score": 1.0,
                "snippet": "htui snippet"
            }
        ]})
    );
}

/// D7, `R-ID-6`: a note hit says who wrote it, a transcript hit which event of which step it is
/// and who wrote that; all of them are owned by their item.
#[tokio::test]
async fn note_and_transcript_hits_mark_their_author() {
    let (run, step, by_step) = (RunId::new(), StepId::new(), StepId::new());
    let note = |by_step| ConceptHit {
        about: Some(ConceptAbout::Note { by_step }),
        ..hit(
            ConceptType::Note,
            OwnerKind::Item,
            ids::PROJECT_HTUI,
            "FEAT-1",
        )
    };
    let event = |seq, kind, role| ConceptHit {
        about: Some(ConceptAbout::Transcript {
            run,
            step,
            phase: "implement".to_owned(),
            seq,
            kind,
            role,
        }),
        ..hit(
            ConceptType::Transcript,
            OwnerKind::Item,
            ids::PROJECT_HTUI,
            "FEAT-1",
        )
    };
    let index = Recording::hits(vec![
        note(None),
        note(Some(by_step)),
        event(3, EventKind::AssistantText, EventRole::Agent),
        event(0, EventKind::Prompt, EventRole::Htui),
    ]);
    let host = host(Some(index));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "x"})).await);
    let transcript = |seq: i32, kind: &str, role: &str| {
        json!({
            "point_type": "transcript",
            "owner_kind": "item",
            "key": "FEAT-1",
            "project": "htui",
            "run_id": run,
            "step_id": step,
            "phase": "implement",
            "seq": seq,
            "event_kind": kind,
            "role": role,
            "score": 1.0,
            "snippet": "FEAT-1 snippet"
        })
    };
    let note = |by: &str| {
        json!({
            "point_type": "note",
            "owner_kind": "item",
            "key": "FEAT-1",
            "project": "htui",
            "author": {"by": by},
            "score": 1.0,
            "snippet": "FEAT-1 snippet"
        })
    };
    assert_eq!(
        answer,
        json!({"hits": [
            note("person"),
            note("agent"),
            transcript(3, "assistant_text", "agent"),
            transcript(0, "prompt", "htui"),
        ]})
    );
}

/// D9: every leaf is scrubbed, failing closed: a known secret is masked, a leaf a credential rule
/// still matches is withheld by rule, and the other hits stand.
#[tokio::test]
async fn every_snippet_is_scrubbed_failing_closed() {
    const SECRET: &str = "hunter2-secret";
    let credential = format!("sk-ant-api03-{}", "Q7".repeat(20));
    let snippet = |snippet: String, key: &str| ConceptHit {
        snippet,
        ..hit(ConceptType::Item, OwnerKind::Item, ids::PROJECT_HTUI, key)
    };
    let index = Recording::hits(vec![
        snippet(format!("the password is {SECRET}"), "FEAT-1"),
        snippet(format!("export KEY={credential}"), "FEAT-2"),
        snippet("plain words".to_owned(), "FEAT-3"),
    ]);
    let host = host(Some(index)).with_scrubber(Arc::new(MinimalScrubber::new([SECRET.to_owned()])));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "x"})).await);
    let snippets: Vec<&str> = answer["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|hit| hit["snippet"].as_str().expect("a snippet"))
        .collect();
    assert_eq!(
        snippets,
        [
            "the password is [REDACTED]",
            "[withheld: it matched credential rule anthropic_api_key]",
            "plain words",
        ]
    );
    assert!(!answer.to_string().contains(SECRET), "{answer}");
    assert!(!answer.to_string().contains(&credential), "{answer}");
}

/// D10: a workspace whose collection failed while another answered is named by its scope row's
/// slug (by its id when the reach has no slug for it); none failed omits the key.
#[tokio::test]
async fn a_workspace_whose_index_failed_is_named() {
    let index = Recording::answering(Ok(ConceptAnswer {
        hits: vec![hit(
            ConceptType::Item,
            OwnerKind::Item,
            ids::PROJECT_VULKAN,
            "FEAT-1",
        )],
        unavailable: vec![ids::WORKSPACE_GRAPHICS, ids::WORKSPACE_PLATFORM],
    }));
    let graphics = host(Some(index));
    let (_lease, mut client) = open(
        &graphics,
        step_scope(ids::PROJECT_VULKAN, Some(ids::WORKSPACE_GRAPHICS)),
    )
    .await;
    let answer = ok(&search(&mut client, json!({"query": "x"})).await);
    assert_eq!(
        answer["unavailable"],
        json!(["@graphics", ids::WORKSPACE_PLATFORM.to_string()])
    );
    assert_eq!(answer["hits"][0]["key"], "FEAT-1");

    let every = host(Some(Recording::empty()));
    let (_lease, mut client) = open(&every, htui_step()).await;
    let answer = ok(&search(&mut client, json!({"query": "x"})).await);
    assert_eq!(answer, json!({"hits": []}), "no unavailable key");
}

/// A concept index that closes `pool` before it answers: every store read after the search, the
/// failed workspace's name included, then fails.
struct ClosingPool<P> {
    inner: Arc<Recording>,
    close: P,
}

impl<P> std::fmt::Debug for ClosingPool<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosingPool")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl<P, F> ConceptSearch for ClosingPool<P>
where
    P: Fn() -> F + Send + Sync,
    F: Future<Output = ()> + Send,
{
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>> {
        Box::pin(async move {
            let answer = self.inner.search(query).await;
            (self.close)().await;
            answer
        })
    }

    fn offered(&self) -> bool {
        self.inner.offered()
    }
}

/// M4 R1 L5: a failed workspace's name is a nicety; when its read fails the workspace is named
/// by its id, as one the reach does not know, and the hits still answer, never
/// `store unavailable`.
#[tokio::test]
async fn a_failed_name_read_falls_back_to_the_workspace_id() {
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    {
        let pool = db.pool.clone();
        let index = Arc::new(ClosingPool {
            inner: Recording::answering(Ok(ConceptAnswer {
                hits: vec![hit(
                    ConceptType::Item,
                    OwnerKind::Item,
                    ids::PROJECT_VULKAN,
                    "FEAT-1",
                )],
                unavailable: vec![ids::WORKSPACE_PLATFORM],
            })),
            close: move || {
                let pool = pool.clone();
                async move { pool.close().await }
            },
        });
        let host = McpHost::new(db.store.clone())
            .expect("a host")
            .with_search(index);
        let (_lease, mut client) = open(
            &host,
            step_scope(ids::PROJECT_VULKAN, Some(ids::WORKSPACE_GRAPHICS)),
        )
        .await;
        let answer = ok(&search(&mut client, json!({"query": "x"})).await);
        assert_eq!(
            answer["unavailable"],
            json!([ids::WORKSPACE_PLATFORM.to_string()])
        );
        assert_eq!(answer["hits"][0]["key"], "FEAT-1");
    }
    db.drop_db().await;
}

#[tokio::test]
async fn requirement_hits_carry_owner_kind_requirement() {
    let document = ConceptHit {
        document_kind: Some("plan".to_owned()),
        resolution: Some("done".to_owned()),
        score: 2.0,
        snippet: "The plan.".to_owned(),
        ..hit(
            ConceptType::Document,
            OwnerKind::Item,
            ids::PROJECT_HTUI,
            "HTUI-12",
        )
    };
    let index = Recording::hits(vec![document, requirement_hit()]);
    let host = host(Some(index));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "scoped"})).await);
    assert_eq!(
        answer,
        json!({"hits": [
            {
                "point_type": "document",
                "owner_kind": "item",
                "key": "HTUI-12",
                "project": "htui",
                "document_kind": "plan",
                "resolution": "done",
                "score": 2.0,
                "snippet": "The plan."
            },
            {
                "point_type": "requirement",
                "owner_kind": "requirement",
                "key": "R-STO-8",
                "project": "htui",
                "state": "active",
                "score": 0.5,
                "snippet": "A search is always scoped."
            }
        ]})
    );
}

/// MOD-147 M4 D11: a project's own document is a `project` hit keyed by the project's slug.
#[tokio::test]
async fn a_project_document_hit_carries_owner_kind_project() {
    let goals = ConceptHit {
        document_kind: Some("goals".to_owned()),
        score: 1.5,
        snippet: "htui Goals (goals)".to_owned(),
        ..hit(
            ConceptType::Document,
            OwnerKind::Project,
            ids::PROJECT_HTUI,
            "htui",
        )
    };
    let index = Recording::hits(vec![goals]);
    let host = host(Some(index));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "goals"})).await);
    assert_eq!(
        answer,
        json!({"hits": [{
            "point_type": "document",
            "owner_kind": "project",
            "key": "htui",
            "project": "htui",
            "document_kind": "goals",
            "score": 1.5,
            "snippet": "htui Goals (goals)"
        }]})
    );
}

/// MOD-167 M1 S10, F1 R1: a memory hit is the project's (`owner_kind` `project`, `key` its slug)
/// and carries the entry's kind, scope, whole subject and body, and its source and trust, so an
/// unverified entry is marked as such; every other hit carries none of the six keys.
#[tokio::test]
async fn a_memory_hit_carries_its_kind_scope_source_trust_subject_and_body() {
    let memory =
        |kind, scope, source, trust: &str, subject: &str, body: &str, key: &str| ConceptHit {
            about: Some(ConceptAbout::Memory {
                kind,
                scope,
                source,
                trust: trust.to_owned(),
                subject: subject.to_owned(),
                body: body.to_owned(),
            }),
            snippet: format!("{subject}\n\n{body}"),
            ..hit(
                ConceptType::Memory,
                OwnerKind::Project,
                ids::PROJECT_HTUI,
                key,
            )
        };
    let index = Recording::hits(vec![
        memory(
            MemoryKind::Gotcha,
            MemoryScope::Project,
            MemorySource::Run,
            "model-written",
            "Qdrant create flakes",
            "Retry the create once under load.",
            "htui",
        ),
        memory(
            MemoryKind::Decision,
            MemoryScope::Workspace,
            MemorySource::Person,
            "person-trusted",
            "One lease per box",
            "Only the lease holder writes.",
            "htui",
        ),
        requirement_hit(),
    ]);
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = ok(&search(&mut client, json!({"query": "qdrant", "types": ["memory"]})).await);
    assert_eq!(
        index.queries()[0].types,
        [ConceptType::Memory],
        "`memory` parses and reaches the index"
    );
    let wire = |kind: &str, scope: &str, source: &str, trust: &str, subject: &str, body: &str| {
        json!({
            "point_type": "memory",
            "owner_kind": "project",
            "key": "htui",
            "project": "htui",
            "memory_kind": kind,
            "scope": scope,
            "source": source,
            "trust": trust,
            "subject": subject,
            "body": body,
            "score": 1.0,
            "snippet": format!("{subject}\n\n{body}")
        })
    };
    let hits = answer["hits"].as_array().expect("hits");
    assert_eq!(
        hits[..2],
        [
            wire(
                "gotcha",
                "project",
                "run",
                "model-written",
                "Qdrant create flakes",
                "Retry the create once under load."
            ),
            wire(
                "decision",
                "workspace",
                "person",
                "person-trusted",
                "One lease per box",
                "Only the lease holder writes."
            ),
        ]
    );
    for key in ["memory_kind", "scope", "source", "trust", "subject", "body"] {
        assert!(
            hits[2].get(key).is_none(),
            "a requirement hit has no `{key}`: {}",
            hits[2]
        );
    }
}

#[tokio::test]
async fn an_unavailable_index_is_is_error_with_its_cause() {
    let cause = "Qdrant is unreachable at http://qdrant:6334";
    let index = Recording::answering(Err(cause.to_owned()));
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = search(&mut client, json!({"query": "anything"})).await;
    assert_eq!(
        refused(&answer),
        format!("knowledge search unavailable: {cause}")
    );
    assert_eq!(index.queries().len(), 1);
}

/// MOD-160 D5: a search the host holds but does not offer at `open` (no Qdrant URL resolves) is
/// neither advertised nor callable in that session: the host refuses the name with -32602.
#[tokio::test]
async fn a_search_not_offered_at_open_is_not_advertised_and_a_call_is_unknown() {
    let index = Recording::empty();
    index.set_offered(false);
    let host = host(Some(Arc::clone(&index)));
    for scope in [htui_step(), fresh_chat_scope()] {
        let (lease, mut client) = open(&host, scope).await;
        assert!(
            !lease.tools.iter().any(|name| name == "search_concepts"),
            "{:?}",
            lease.tools
        );
        let names = client.tool_names().await.expect("tools/list");
        assert!(
            !names.iter().any(|name| name == "search_concepts"),
            "{names:?}"
        );
        let answer = client
            .request(
                "tools/call",
                json!({"name": "search_concepts", "arguments": {"query": "anything"}}),
            )
            .await
            .expect("an answer");
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
        assert_eq!(answer["error"]["message"], "unknown tool: search_concepts");
    }
    assert!(index.queries().is_empty(), "a refused call never searches");
}

/// MOD-160 D5: the offer is read once per session, at `open`: a URL set later is offered to the
/// next session without a restart, and a session keeps what it was offered.
#[tokio::test]
async fn the_offer_is_read_per_session() {
    let index = Recording::empty();
    index.set_offered(false);
    let host = host(Some(Arc::clone(&index)));
    let (_before, mut unoffered) = open(&host, htui_step()).await;

    index.set_offered(true);
    let (_after, mut offered) = open(&host, htui_step()).await;
    let names = offered.tool_names().await.expect("tools/list");
    assert!(
        names.iter().any(|name| name == "search_concepts"),
        "{names:?}"
    );
    ok(&search(&mut offered, json!({"query": "anything"})).await);

    let names = unoffered.tool_names().await.expect("tools/list");
    assert!(
        !names.iter().any(|name| name == "search_concepts"),
        "the earlier session keeps what it was offered: {names:?}"
    );

    index.set_offered(false);
    let names = offered.tool_names().await.expect("tools/list");
    assert!(
        names.iter().any(|name| name == "search_concepts"),
        "an offered session keeps the tool: {names:?}"
    );
    assert_eq!(index.queries().len(), 1);
}

#[tokio::test]
async fn unknown_types_are_refused() {
    let index = Recording::empty();
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let answer = search(
        &mut client,
        json!({"query": "anything", "types": ["item", "code"]}),
    )
    .await;
    assert_eq!(refused(&answer), "invalid arguments: unknown type code");

    let answer = search(
        &mut client,
        json!({"query": "anything", "statuses": ["shipped"]}),
    )
    .await;
    assert!(
        refused(&answer).starts_with("invalid arguments: unknown variant `shipped`"),
        "{}",
        answer.text
    );
    assert!(index.queries().is_empty(), "a refused call never searches");

    ok(&search(
        &mut client,
        json!({
            "query": "anything",
            "types": ["item", "document", "requirement", "note", "transcript", "memory"]
        }),
    )
    .await);
    assert_eq!(
        index.queries()[0].types,
        ConceptType::ALL,
        "every wire name parses"
    );
}

#[tokio::test]
async fn a_limit_above_twenty_is_refused() {
    let index = Recording::empty();
    let host = host(Some(Arc::clone(&index)));
    let (_lease, mut client) = open(&host, htui_step()).await;

    for limit in [21, 0] {
        let answer = search(&mut client, json!({"query": "x", "limit": limit})).await;
        assert_eq!(
            refused(&answer),
            format!("invalid arguments: limit {limit} is outside 1..=20")
        );
    }
    assert!(index.queries().is_empty(), "a refused call never searches");

    for limit in [1, 20] {
        ok(&search(&mut client, json!({"query": "x", "limit": limit})).await);
    }
    let limits: Vec<u64> = index.queries().iter().map(|q| q.limit).collect();
    assert_eq!(limits, [1, 20]);
}

#[tokio::test]
async fn search_concepts_is_not_advertised_without_a_search_handle() {
    let host = host(None);
    for scope in [htui_step(), fresh_chat_scope()] {
        let (_lease, mut client) = open(&host, scope).await;
        let names = client.tool_names().await.expect("tools/list");
        assert!(
            !names.iter().any(|name| name == "search_concepts"),
            "{names:?}"
        );
        let answer = search(&mut client, json!({"query": "anything"})).await;
        assert_eq!(refused(&answer), "unknown tool: search_concepts");
    }
}

/// MOD-144: an item stores `open`, `blocked` or `closed` only; progress is the latest run's. Both
/// `item_status` and `search_concepts` offer exactly those three, in that order.
#[tokio::test]
async fn item_status_offers_exactly_the_three_statuses() {
    let host = host(Some(Recording::empty()));
    let (_lease, mut client) = open(&host, htui_step()).await;

    let listed = client
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    let schema = |name: &str| {
        listed["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} is offered"))["inputSchema"]
            .clone()
    };
    let item_status = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "item_status")
        .expect("item_status is offered")
        .clone();
    assert_eq!(
        item_status["description"],
        "Proposes setting this step's item to open, blocked or closed as a typed status request a \
         person accepts or rejects; never moves the status itself."
    );
    let three = json!(["open", "blocked", "closed"]);
    assert_eq!(schema("item_status")["properties"]["status"]["enum"], three);
    assert_eq!(
        schema("search_concepts")["properties"]["statuses"]["items"]["enum"],
        three
    );

    let answer = search(
        &mut client,
        json!({"query": "anything", "statuses": ["done"]}),
    )
    .await;
    assert!(
        refused(&answer).starts_with("invalid arguments: unknown variant `done`"),
        "{}",
        answer.text
    );
}

/// OQ-8: a fresh chat (`item_id NULL`, unleased) on a host with a concept index sees
/// `box_profile`, `search_concepts` and the reads (MOD-112 D11), and nothing else; the
/// `tools/list` entry is pinned.
#[tokio::test]
async fn a_fresh_chat_scope_sees_box_profile_and_search_concepts() {
    let host = host(Some(Recording::empty()));
    let (_lease, mut client) = open(&host, fresh_chat_scope()).await;

    let names = client.tool_names().await.expect("tools/list");
    assert_eq!(
        names,
        [
            "box_profile",
            "search_concepts",
            "item_query",
            "item_read",
            "document_read",
            "requirement_query",
            "requirement_read",
        ]
    );

    let listed = client
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    insta::assert_snapshot!(
        serde_json::to_string_pretty(&listed["result"]["tools"]).expect("serialises")
    );
}
