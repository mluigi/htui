//! `search_concepts` (MOD-11 M3, plan "Tools", blueprint §2.10, §10; MOD-112 M4): the concept
//! index, scoped to the session's workspace.
//!
//! The reach is the scope's (I-1, MOD-112 M4 D1): resolved per call through
//! [`WorkerStore::read_reach`] as the reads resolve it, its projects are searched in its
//! workspaces' collections and the global one. `project` (a slug of the reach; a scope row's is
//! `@ws`) narrows the projects to one; a slug outside the reach is `out of scope` (D3). `types`
//! are parsed here with [`ConceptType::parse`] (`htui-store`'s `PointType::parse` is private,
//! B-3): items, documents, requirements, notes, transcripts and memory entries, all six when
//! omitted; `limit` is 1..=20, ten when omitted.
//!
//! A hit is what the index carries, with no title or status lookups: its key qualified by the
//! reach (bare at home, `slug:KEY` elsewhere; an owner document keeps its slug), its project's
//! slug, a note's author, a transcript event's step and role (`R-ID-6`, D7) and a memory entry's
//! kind, scope, source, trust, subject and body (MOD-167 M1 S10, F1 R1: `trust` is the prompt's
//! label, so an entry no person vouched for is marked). A hit outside the reach is dropped. The
//! whole answer is scrubbed leaf by leaf, failing closed (D9). A
//! workspace whose collection failed while another answered is named under `unavailable` by its
//! scope row's slug (D10).
//!
//! Advertised only when the host has a concept index (D12) that offered itself when the session
//! opened (MOD-160 D5); an index that cannot answer is `isError` with
//! `knowledge search unavailable: <cause>` (R-STO-8, MOD-160 D6).

use htui_core::model::{
    EventKind, EventRole, MemoryKind, MemoryScope, MemorySource, ReadReach, RunId, Status, StepId,
};
use htui_core::qdrant::unavailable;
use htui_core::reads::{Author, ReadRefusal};
use htui_core::store::{WorkerHost, WorkerStore};
use serde::Serialize;
use serde_json::Value;

use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error,
};
use crate::search::{ConceptAbout, ConceptHit, ConceptQuery, ConceptType, OwnerKind};

/// The most hits one call may ask for (plan "Tools": `limit? ≤ 20`).
const MAX_LIMIT: u64 = 20;

/// The hits a call gets when it names no limit.
const DEFAULT_LIMIT: u64 = 10;

// The reach is the scope's (I-1): `projects`, a `workspace` or a `run_id` is refused; `project`
// narrows within the reach. `types` are strings, parsed by hand so an unknown one names itself;
// `statuses` decode through their `str_enum!` serde names. A plain comment, not a doc: schemars
// would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    /// What to look for, in words; an exact key such as `HTUI-12` matches too.
    query: String,
    /// Point types to keep; every type when omitted.
    #[serde(default)]
    #[schemars(schema_with = "types_schema")]
    types: Option<Vec<String>>,
    #[schemars(
        description = "Item statuses to keep; every status when omitted; any status keeps only \
                       items and their documents."
    )]
    #[serde(default)]
    #[schemars(schema_with = "statuses_schema")]
    statuses: Option<Vec<Status>>,
    #[schemars(
        description = "One project of this workspace by slug: `api`, or `@shop` for workspace \
                       `shop`'s own items."
    )]
    #[serde(default)]
    project: Option<String>,
    /// At most this many hits, 1 to 20; 10 when omitted.
    #[serde(default)]
    #[schemars(range(min = 1, max = 20))]
    limit: Option<u64>,
}

/// `{"type": ["array", "null"], "items": {"type": "string", "enum": [<every type>]}}`.
fn types_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = ConceptType::ALL.iter().map(|t| t.as_str()).collect();
    schemars::json_schema!({
        "type": ["array", "null"],
        "items": {"type": "string", "enum": names}
    })
}

/// `{"type": ["array", "null"], "items": {"type": "string", "enum": [<every status>]}}`.
fn statuses_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = Status::ALL.iter().map(|status| status.as_str()).collect();
    schemars::json_schema!({
        "type": ["array", "null"],
        "items": {"type": "string", "enum": names}
    })
}

/// Advertised when the host has a concept index (D12) offered at `open` (MOD-160 D5).
pub(crate) const DEF: ToolDef = ToolDef {
    name: "search_concepts",
    description: "Searches this session's workspace (its projects and the workspace's own items) \
                  by meaning: items, documents, requirements, notes, run transcripts and \
                  memory entries; `project` narrows to one project.",
    schema: schema_of::<SearchArgs>,
    advertised: |_, caps| caps.search,
};

/// The answer: the hits, best first, and the workspaces that could not be searched (D10).
#[derive(Serialize)]
struct Answer {
    hits: Vec<WireHit>,
    /// Each failed workspace's scope row slug (`@graphics`), else its id (an unknown row, or a
    /// failed read of it, M4 R1 L5); omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unavailable: Vec<String>,
}

/// One hit as the agent reads it (D7); `None` fields are omitted.
#[derive(Serialize)]
struct WireHit {
    point_type: ConceptType,
    owner_kind: OwnerKind,
    /// Qualified by the reach; an owner document's is its project's slug.
    key: String,
    /// The hit's project's slug.
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    /// A note's author; phase, attempt and agent are left to `item_read`.
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<Author>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<RunId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_id: Option<StepId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seq: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_kind: Option<EventKind>,
    /// A transcript event's author mark (`R-ID-6`), as `transcript_read` gives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<EventRole>,
    /// A memory entry's kind (MOD-167 M1 S10).
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_kind: Option<MemoryKind>,
    /// Whose memory it is: the project's, or its workspace's.
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<MemoryScope>,
    /// Who wrote the entry (F1 R1).
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<MemorySource>,
    /// How far to trust it: the `trust` the prompt renders for it, `person-trusted`,
    /// `person-written` or `model-written`; an entry a person has not vouched for says so (F1 R1).
    #[serde(skip_serializing_if = "Option::is_none")]
    trust: Option<String>,
    /// The entry's subject, whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    /// The entry's body, whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    score: f32,
    snippet: String,
}

impl WireHit {
    /// `hit` as the agent reads it, or `None` when its project is outside `reach` (its key could
    /// not be qualified).
    fn of(reach: &ReadReach, hit: ConceptHit) -> Option<Self> {
        let slug = reach.slug(hit.project_id)?.to_owned();
        let key = match hit.owner_kind {
            OwnerKind::Project => hit.key,
            OwnerKind::Item | OwnerKind::Requirement => {
                reach.canonical_key(hit.project_id, &slug, &hit.key)
            }
        };
        let mut wire = Self {
            point_type: hit.point_type,
            owner_kind: hit.owner_kind,
            key,
            project: slug,
            document_kind: hit.document_kind,
            resolution: hit.resolution,
            state: hit.state,
            author: None,
            run_id: None,
            step_id: None,
            phase: None,
            seq: None,
            event_kind: None,
            role: None,
            memory_kind: None,
            scope: None,
            source: None,
            trust: None,
            subject: None,
            body: None,
            score: hit.score,
            snippet: hit.snippet,
        };
        match hit.about {
            None => {}
            Some(ConceptAbout::Note { by_step }) => {
                wire.author = Some(match by_step {
                    None => Author::Person,
                    Some(_) => Author::Agent {
                        phase: None,
                        attempt: None,
                        agent: None,
                    },
                });
            }
            Some(ConceptAbout::Transcript {
                run,
                step,
                phase,
                seq,
                kind,
                role,
            }) => {
                wire.run_id = Some(run);
                wire.step_id = Some(step);
                wire.phase = Some(phase);
                wire.seq = Some(seq);
                wire.event_kind = Some(kind);
                wire.role = Some(role);
            }
            Some(ConceptAbout::Memory {
                kind,
                scope,
                source,
                trust,
                subject,
                body,
            }) => {
                wire.memory_kind = Some(kind);
                wire.scope = Some(scope);
                wire.source = Some(source);
                wire.trust = Some(trust);
                wire.subject = Some(subject);
                wire.body = Some(body);
            }
        }
        Some(wire)
    }
}

/// `{"hits": [WireHit…], "unavailable"?: ["@ws"…]}`, best first, scrubbed leaf by leaf.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let SearchArgs {
        query,
        types,
        statuses,
        project,
        limit,
    } = args(arguments)?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ToolError(format!(
            "invalid arguments: limit {limit} is outside 1..={MAX_LIMIT}"
        )));
    }
    let types = types
        .unwrap_or_default()
        .iter()
        .map(|name| {
            ConceptType::parse(name)
                .ok_or_else(|| ToolError(format!("invalid arguments: unknown type {name}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let session = ctx.session;
    let Some(index) = session.search.as_ref() else {
        return Err(ToolError(unavailable("no concept index is attached")));
    };
    let store = &session.store;
    let reach =
        WorkerStore::read_reach(store, session.scope.project_id, session.scope.workspace_id)
            .await
            .map_err(store_error)?;
    let projects = match project {
        None => reach.project_ids(),
        Some(slug) => match reach.projects.iter().find(|known| known.slug == slug) {
            Some(known) => vec![known.id],
            None => {
                return Err(read_refusal(ReadRefusal::OutOfScope(format!(
                    "project {slug} is not in this workspace"
                ))));
            }
        },
    };
    let answer = index
        .search(ConceptQuery {
            text: query,
            projects,
            workspaces: reach.workspaces.clone(),
            types,
            statuses: statuses.unwrap_or_default(),
            limit,
        })
        .await
        .map_err(|cause| ToolError(unavailable(&cause)))?;
    // M4 R1 L5: the name is a nicety on a search that answered; a failed read of it falls back
    // to the id, as a workspace the reach does not know does, and never fails the search.
    let mut unavailable_names = Vec::with_capacity(answer.unavailable.len());
    for workspace in answer.unavailable {
        let scope_row = WorkerStore::scope_project(store, workspace)
            .await
            .ok()
            .flatten();
        unavailable_names.push(
            scope_row
                .and_then(|row| reach.slug(row))
                .map_or_else(|| workspace.to_string(), str::to_owned),
        );
    }
    let answer = Answer {
        hits: answer
            .hits
            .into_iter()
            .filter_map(|hit| WireHit::of(&reach, hit))
            .collect(),
        unavailable: unavailable_names,
    };
    scrubbed_read(session.scrubber.as_ref(), &answer)
}
