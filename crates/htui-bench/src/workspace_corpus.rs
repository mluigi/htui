//! Workspace corpus builder from Postgres (MOD-162 M2).
//!
//! Reads a workspace's scope row (`@<slug>`) and member projects from Postgres (or any
//! [`ReadStore`] + [`IndexChangesStore`]) using `PgStore::connect_read_only` and builds a
//! multi-project [`Corpus`] with slug-qualified [`CorpusId`]s, production `htui_store::vector_sync`
//! point builders, and a [`HitResolver`] that disambiguates colliding keys across projects.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use anyhow::{Context as _, bail};
use htui_core::model::{
    Document, EventKind, Item, ItemFilter, ItemId, Note, OwnerDocument, Project, ProjectId,
    Requirement, RequirementFilter, Scope, SessionEvent, StepId, StepTranscript, TranscriptKey,
    WorkspaceId, WorkspaceSummary,
};
use htui_core::store::{IndexChangesStore, ReadStore};
use htui_store::PgStore;
use htui_store::vector_sync::{
    item_point, note_points, requirement_point, transcript_points, workspace_search_scope,
};
use uuid::Uuid;

use crate::corpus::Corpus;
use crate::types::{CorpusDoc, CorpusId, DocKind, HitResolver};

/// How long [`load_from_pg`] waits for a read-only Postgres connection.
const PG_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Transcript event fetch batch size, matching `htui_store::vector_sync::UPSERT_BATCH`.
const INDEX_EVENT_BATCH: usize = 256;

/// Connects read-only to `source_dsn`, resolves `workspace_selector` (slug or UUID), and builds a
/// workspace [`Corpus`] from its projects, scope row, requirements, owner documents, notes, and
/// item-run transcripts.
///
/// # Errors
/// Connection or query failures (with any DSN or password redacted), an unknown workspace, or
/// duplicate benchmark corpus IDs.
pub async fn load_from_pg(source_dsn: &str, workspace_selector: &str) -> anyhow::Result<Corpus> {
    let store = PgStore::connect_read_only(source_dsn, None, PG_CONNECT_TIMEOUT)
        .await
        .map_err(|err| redact_connect_error(&err.to_string(), source_dsn))?;
    let workspaces = store
        .workspaces()
        .await
        .context("listing workspaces from Postgres")?;
    let workspace = select_workspace(&workspaces, workspace_selector)?;
    build_from_store(&store, workspace).await
}

/// Builds a workspace [`Corpus`] from `store` for `workspace` using [`workspace_search_scope`] so
/// the workspace's `@<slug>` scope row is included alongside every member project.
///
/// # Errors
/// Any store read failure or duplicate [`CorpusId`] within the built corpus.
pub async fn build_from_store<S: ReadStore + IndexChangesStore>(
    store: &S,
    workspace: &WorkspaceSummary,
) -> anyhow::Result<Corpus> {
    let base_scope = Scope::from_workspace(workspace);
    let search_scope = workspace_search_scope(store, &base_scope).await;

    let mut docs = Vec::new();
    let mut items = Vec::new();
    let mut requirements = Vec::new();
    let mut documents = Vec::new();
    let mut owner_documents = Vec::new();
    let mut notes = Vec::new();
    let mut transcripts = Vec::new();
    let mut resolver = HitResolver::default();
    let mut active_projects = Vec::new();

    for &project_id in &search_scope.project_ids {
        let Some(project) = store
            .project(project_id)
            .await
            .with_context(|| format!("reading project {project_id}"))?
        else {
            continue;
        };
        active_projects.push(project_id);
        let slug = project.slug.clone();

        let item_keys = collect_items_and_docs(
            store,
            workspace.workspace_id,
            &project,
            &mut docs,
            &mut items,
            &mut documents,
            &mut resolver,
        )
        .await?;

        collect_requirements(
            store,
            project_id,
            &slug,
            &mut docs,
            &mut requirements,
            &mut resolver,
        )
        .await?;

        collect_owner_documents(
            store,
            &project,
            &mut docs,
            &mut owner_documents,
            &mut resolver,
        )
        .await?;

        collect_notes(
            store,
            project_id,
            &slug,
            &item_keys,
            &mut docs,
            &mut notes,
            &mut resolver,
        )
        .await?;

        collect_transcripts(
            store,
            project_id,
            &slug,
            &item_keys,
            &mut docs,
            &mut transcripts,
            &mut resolver,
        )
        .await?;
    }

    ensure_unique_ids(&docs)?;

    Ok(Corpus {
        corpus_ref: format!("workspace:{}", workspace.slug),
        commit: None,
        projects: active_projects,
        docs,
        items,
        requirements,
        documents,
        owner_documents,
        notes,
        transcripts,
        resolver,
    })
}

async fn collect_items_and_docs<S: ReadStore>(
    store: &S,
    workspace_id: WorkspaceId,
    project: &Project,
    docs: &mut Vec<CorpusDoc>,
    items: &mut Vec<Item>,
    documents: &mut Vec<Document>,
    resolver: &mut HitResolver,
) -> anyhow::Result<HashMap<ItemId, String>> {
    let one_scope = Scope {
        workspace_id,
        project_ids: vec![project.id],
    };
    let summaries = store
        .items(&one_scope, &ItemFilter::default())
        .await
        .with_context(|| format!("listing items for project {}", project.slug))?;
    let mut item_keys = HashMap::with_capacity(summaries.len());

    for summary in summaries {
        let Some(item) = store
            .item(summary.id)
            .await
            .with_context(|| format!("reading item {}", summary.key))?
        else {
            continue;
        };
        item_keys.insert(item.id, item.key.clone());
        let item_docs = store
            .documents_of_kinds(item.id, &[])
            .await
            .with_context(|| format!("reading documents for {}", item.key))?;

        let mut parts = vec![item_point(&item).text];
        for doc in &item_docs {
            parts.push(
                format!("{} ({})\n\n{}", doc.title, doc.kind, doc.body)
                    .trim_end()
                    .to_owned(),
            );
        }
        let text = parts.join("\n\n");
        let (id, kind) = if item.resolution.is_some() {
            (
                CorpusId::qualified_decision(&project.slug, &item.key),
                DocKind::Decision,
            )
        } else {
            (
                CorpusId::qualified(&project.slug, &item.key),
                DocKind::OpenItem,
            )
        };

        resolver.items.insert(item.id, id.clone());
        docs.push(CorpusDoc {
            id,
            kind,
            key: item.key.clone(),
            title: item.title.clone(),
            text,
            source: format!("{}:{}", project.slug, item.key),
        });
        items.push(item);
        documents.extend(item_docs);
    }

    Ok(item_keys)
}

async fn collect_requirements<S: ReadStore>(
    store: &S,
    project_id: ProjectId,
    slug: &str,
    docs: &mut Vec<CorpusDoc>,
    requirements: &mut Vec<Requirement>,
    resolver: &mut HitResolver,
) -> anyhow::Result<()> {
    for req in store
        .requirements(project_id, &RequirementFilter::default())
        .await
        .with_context(|| format!("listing requirements for project {slug}"))?
    {
        let id = CorpusId::qualified(slug, &req.key);
        resolver.requirements.insert(req.id, id.clone());
        docs.push(CorpusDoc {
            id,
            kind: DocKind::Requirement,
            key: req.key.clone(),
            title: String::new(),
            text: requirement_point(&req).text,
            source: format!("{slug}:{}", req.key),
        });
        requirements.push(req);
    }
    Ok(())
}

async fn collect_owner_documents<S: ReadStore>(
    store: &S,
    project: &Project,
    docs: &mut Vec<CorpusDoc>,
    owner_documents: &mut Vec<(Project, OwnerDocument)>,
    resolver: &mut HitResolver,
) -> anyhow::Result<()> {
    let all = store
        .owner_documents(project.id)
        .await
        .with_context(|| format!("listing owner documents for project {}", project.slug))?;
    let mut latest: BTreeMap<String, OwnerDocument> = BTreeMap::new();
    for doc in all {
        let replace = latest
            .get(&doc.kind)
            .is_none_or(|cur| doc.version > cur.version);
        if replace {
            latest.insert(doc.kind.clone(), doc);
        }
    }
    for doc in latest.into_values() {
        let id = CorpusId::owner_document(&project.slug, &doc.kind);
        let text = format!(
            "{} {} ({})\n\n{}",
            project.slug, doc.title, doc.kind, doc.body
        )
        .trim_end()
        .to_owned();
        resolver.owner_documents.insert(doc.id, id.clone());
        docs.push(CorpusDoc {
            id,
            kind: DocKind::OwnerDocument,
            key: doc.kind.clone(),
            title: doc.title.clone(),
            text,
            source: format!("{}:owner_doc:{}:v{}", project.slug, doc.kind, doc.version),
        });
        owner_documents.push((project.clone(), doc));
    }
    Ok(())
}

async fn collect_notes<S: IndexChangesStore>(
    store: &S,
    project_id: ProjectId,
    slug: &str,
    item_keys: &HashMap<ItemId, String>,
    docs: &mut Vec<CorpusDoc>,
    notes: &mut Vec<(String, ProjectId, Note)>,
    resolver: &mut HitResolver,
) -> anyhow::Result<()> {
    let project_notes = store
        .index_notes(project_id)
        .await
        .with_context(|| format!("listing notes for project {slug}"))?;
    let mut ordinals: HashMap<ItemId, usize> = HashMap::new();
    for note in project_notes {
        let Some(item_key) = item_keys.get(&note.item_id) else {
            continue;
        };
        let points = note_points(item_key, project_id, &note);
        if points.is_empty() {
            continue;
        }
        let ord = ordinals.entry(note.item_id).or_insert(0);
        *ord += 1;
        let id = CorpusId::note(slug, item_key, *ord);
        let text = points
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        resolver.notes.insert(note.id, id.clone());
        docs.push(CorpusDoc {
            id,
            kind: DocKind::Note,
            key: item_key.clone(),
            title: String::new(),
            text,
            source: format!("{slug}:{item_key}#note:{ord}"),
        });
        notes.push((item_key.clone(), project_id, note));
    }
    Ok(())
}

async fn collect_transcripts<S: IndexChangesStore>(
    store: &S,
    project_id: ProjectId,
    slug: &str,
    item_keys: &HashMap<ItemId, String>,
    docs: &mut Vec<CorpusDoc>,
    transcripts: &mut Vec<(String, StepTranscript, SessionEvent)>,
    resolver: &mut HitResolver,
) -> anyhow::Result<()> {
    let steps = store
        .index_transcripts(&[project_id], &BTreeMap::new())
        .await
        .with_context(|| format!("listing transcripts for project {slug}"))?;

    let mut step_order: Vec<(StepTranscript, String)> = Vec::new();
    let mut wanted: Vec<(StepId, i32)> = Vec::new();

    for step in steps {
        let Some(item_key) = item_keys.get(&step.item_id).cloned() else {
            continue;
        };
        let keys = expected_transcript_keys(&step.events);
        if keys.is_empty() {
            continue;
        }
        for key in &keys {
            wanted.push((step.step_id, key.seq));
        }
        step_order.push((step, item_key));
    }

    let mut events_by_step: HashMap<StepId, Vec<SessionEvent>> = HashMap::new();
    for batch in wanted.chunks(INDEX_EVENT_BATCH) {
        let events = store
            .index_events(batch)
            .await
            .with_context(|| format!("reading transcript events for project {slug}"))?;
        for event in events {
            events_by_step
                .entry(event.run_step_id)
                .or_default()
                .push(event);
        }
    }

    let mut step_ordinals: HashMap<ItemId, usize> = HashMap::new();
    for (step, item_key) in step_order {
        let Some(mut step_events) = events_by_step.remove(&step.step_id) else {
            continue;
        };
        step_events.sort_by_key(|e| e.seq);
        let mut emitted = Vec::new();
        for event in step_events {
            let points = transcript_points(&item_key, &step, &event);
            if !points.is_empty() {
                emitted.push((event, points));
            }
        }
        if emitted.is_empty() {
            continue;
        }
        let step_ord = step_ordinals.entry(step.item_id).or_insert(0);
        *step_ord += 1;
        let ord = *step_ord;

        for (event, points) in emitted {
            let id = CorpusId::transcript(slug, &item_key, &step.phase, ord, event.seq);
            let text = points
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            resolver
                .transcripts
                .insert((step.step_id, event.seq), id.clone());
            docs.push(CorpusDoc {
                id,
                kind: DocKind::Transcript,
                key: item_key.clone(),
                title: String::new(),
                text,
                source: format!("{slug}:{item_key}#step:{}:{ord}:{}", step.phase, event.seq),
            });
            transcripts.push((item_key.clone(), step.clone(), event));
        }
    }

    Ok(())
}

/// Mirrors `htui_store::vector_sync::expected_keys`: every non-plan transcript key plus the
/// highest `seq` plan of each turn, ordered `seq` ascending.
fn expected_transcript_keys(events: &[TranscriptKey]) -> Vec<TranscriptKey> {
    let mut plans: BTreeMap<i32, TranscriptKey> = BTreeMap::new();
    let mut keys: Vec<TranscriptKey> = Vec::new();
    for &key in events {
        if key.kind != EventKind::Plan {
            keys.push(key);
            continue;
        }
        match plans.get(&key.turn) {
            Some(newest) if newest.seq >= key.seq => {}
            _ => {
                plans.insert(key.turn, key);
            }
        }
    }
    keys.extend(plans.into_values());
    keys.sort_by_key(|key| key.seq);
    keys
}

fn ensure_unique_ids(docs: &[CorpusDoc]) -> anyhow::Result<()> {
    let mut seen: HashMap<&CorpusId, &str> = HashMap::with_capacity(docs.len());
    for doc in docs {
        if let Some(first) = seen.insert(&doc.id, &doc.source) {
            bail!(
                "duplicate corpus ID {} ({first} and {})",
                doc.id,
                doc.source
            );
        }
    }
    Ok(())
}

fn select_workspace<'a>(
    workspaces: &'a [WorkspaceSummary],
    selector: &str,
) -> anyhow::Result<&'a WorkspaceSummary> {
    let parsed_uuid = Uuid::parse_str(selector).ok();
    if let Some(ws) = workspaces.iter().find(|ws| {
        ws.slug == selector || parsed_uuid.is_some_and(|uuid| ws.workspace_id.as_uuid() == uuid)
    }) {
        return Ok(ws);
    }
    let available = if workspaces.is_empty() {
        "none".to_owned()
    } else {
        workspaces
            .iter()
            .map(|ws| ws.slug.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    bail!("unknown workspace {selector:?}; available workspaces: {available}")
}

/// Formats a Postgres connection failure while redacting any DSN, username, or password.
pub fn redact_connect_error(message: &str, dsn: &str) -> anyhow::Error {
    let lower = message.to_ascii_lowercase();
    if lower.contains("configuration")
        || lower.contains("invalid url")
        || lower.contains("relative url")
        || lower.contains("not a valid postgres")
    {
        return anyhow::anyhow!(
            "connecting to source Postgres failed: the URL is not a valid Postgres connection string"
        );
    }
    let mut shown = message.to_owned();
    if !dsn.is_empty() {
        shown = shown.replace(dsn, "<redacted>");
    }
    for secret in dsn_secrets(dsn) {
        if !secret.is_empty() {
            shown = shown.replace(&secret, "<redacted>");
        }
    }
    anyhow::anyhow!("connecting to source Postgres failed: {shown}")
}

/// Extracts userinfo passwords (including `@` in usernames via `rsplit_once('@')`) and
/// `?password=...` query values, both raw and percent-decoded, so error messages never echo them.
fn dsn_secrets(url: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    let Some((_, rest)) = url.split_once("://") else {
        return secrets;
    };
    let (authority_and_path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let authority = authority_and_path
        .split(['/', '#'])
        .next()
        .unwrap_or_default();
    if let Some((userinfo, _host)) = authority.rsplit_once('@')
        && let Some((_, password)) = userinfo.split_once(':')
        && !password.is_empty()
    {
        secrets.push(password.to_owned());
        if let Some(decoded) = percent_decode(password)
            && decoded != password
        {
            secrets.push(decoded);
        }
    }
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k.eq_ignore_ascii_case("password")
            && !v.is_empty()
        {
            secrets.push(v.to_owned());
            if let Some(decoded) = percent_decode(v)
                && decoded != v
            {
                secrets.push(decoded);
            }
        }
    }
    secrets
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(val) = u8::from_str_radix(hex, 16) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
async fn seed_mod_kind<S: htui_core::store::WriteStore>(
    store: &S,
    project_id: ProjectId,
) -> htui_core::model::ItemKind {
    use htui_core::model::{ItemKindId, NewItemKind};

    let kinds = store.item_kinds(project_id).await.expect("kinds");
    let default_graph_id = kinds[0].default_graph_id;
    store
        .create_item_kind(NewItemKind {
            id: ItemKindId::new(),
            project_id,
            prefix: "MOD".to_owned(),
            name: "Module".to_owned(),
            description: "Feature module".to_owned(),
            default_graph_id,
            position: 10,
        })
        .await
        .expect("MOD kind")
}

#[cfg(test)]
async fn seed_mint_item<S: htui_core::store::WriteStore>(
    store: &S,
    project_id: ProjectId,
    kind_id: htui_core::model::ItemKindId,
    title: &str,
    body: &str,
    user: htui_core::model::UserId,
    box_id: htui_core::model::BoxId,
) -> Item {
    use htui_core::model::NewItem;

    store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id,
            kind_id,
            title: title.to_owned(),
            body: body.to_owned(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: user,
            box_id: Some(box_id),
        })
        .await
        .expect("mint item")
}

/// Seeds a deterministic multi-project workspace fixture (`platform` with `@platform`, `alpha`, and
/// `beta`) into any [`WriteStore`] for unit and live-Postgres tests.
#[cfg(test)]
pub(crate) async fn seed_workspace_into<S: htui_core::store::WriteStore>(
    store: &S,
    user: htui_core::model::UserId,
    box_id: htui_core::model::BoxId,
) -> WorkspaceSummary {
    use chrono::Utc;
    use htui_core::model::{
        ChatRunSpec, DocumentId, EventRole, GraphSnapshot, Isolation, NewDocument, NewNote,
        NewOwnerDocument, NewProject, NewRequirement, NewRequirementArea, NewRun, NewRunStep,
        NewWorkspace, NoteId, Priority, ProjectRef, RequirementAreaId, RequirementId, Resolution,
        RunId, RunMode, RuntimeChanges, SnapshotGraph, SnapshotSettings, StepId, StepRole,
        WorkspaceProject,
    };
    use htui_core::store::StepFence;

    let at = chrono::DateTime::from_timestamp(1_760_000_000, 0).expect("in range");
    let ws_id = WorkspaceId::new();
    store
        .create_workspace(NewWorkspace {
            id: ws_id,
            slug: "platform".to_owned(),
            name: "Platform".to_owned(),
            description: "Multi-project retrieval benchmark fixture".to_owned(),
            created_by: user,
        })
        .await
        .expect("workspace");

    let alpha = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "alpha".to_owned(),
            name: "Alpha".to_owned(),
            description: "Storage and vector services".to_owned(),
            created_by: user,
        })
        .await
        .expect("alpha");
    let beta = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "beta".to_owned(),
            name: "Beta".to_owned(),
            description: "Scheduler and runner services".to_owned(),
            created_by: user,
        })
        .await
        .expect("beta");

    for (pos, proj) in [(0, alpha.id), (1, beta.id)] {
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ws_id,
                project_id: proj,
                position: pos,
            })
            .await
            .expect("attach project");
    }

    let alpha_mod = seed_mod_kind(store, alpha.id).await;
    let beta_mod = seed_mod_kind(store, beta.id).await;

    // Colliding key MOD-1 across alpha and beta.
    let alpha_mod1 = seed_mint_item(
        store,
        alpha.id,
        alpha_mod.id,
        "Evict stale Qdrant shards after workspace detach",
        "Remove orphaned shard collections once a project leaves a workspace.",
        user,
        box_id,
    )
    .await;
    let _beta_mod1 = seed_mint_item(
        store,
        beta.id,
        beta_mod.id,
        "Throttle background worker retries on saturated hosts",
        "Back off exponential worker polls when CPU load exceeds threshold.",
        user,
        box_id,
    )
    .await;
    // Closed item alpha:MOD-2 -> alpha:DEC:MOD-2.
    let alpha_mod2 = seed_mint_item(
        store,
        alpha.id,
        alpha_mod.id,
        "Adopt tmpfs scratch storage for benchmark Qdrant",
        "Move benchmark Qdrant storage onto tmpfs to avoid fsync timeouts.",
        user,
        box_id,
    )
    .await;
    store
        .close_out(
            alpha_mod2.id,
            Resolution::Rejected,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: alpha_mod2.id,
                kind: "summary".to_owned(),
                title: "Tmpfs Qdrant summary".to_owned(),
                body: "Configured tmpfs storage for scratch Qdrant collections.".to_owned(),
                produced_by_step_id: None,
                created_by: user,
                created_at: at,
            },
            &[],
        )
        .await
        .expect("close alpha MOD-2");

    // Second open item in beta (beta:MOD-2) for cross-project duplicate queries.
    let _beta_mod2 = seed_mint_item(
        store,
        beta.id,
        beta_mod.id,
        "Persist lease heartbeats across worker restarts",
        "Keep running lease timestamps durable across graceful supervisor restarts.",
        user,
        box_id,
    )
    .await;

    // Workspace scope-row item (@platform:WS-1).
    let scope_id = store
        .scope_project(ws_id)
        .await
        .expect("scope project")
        .expect("scope row exists");
    let scope_kinds = store.item_kinds(scope_id).await.expect("scope kinds");
    let _ws_item = seed_mint_item(
        store,
        scope_id,
        scope_kinds[0].id,
        "Coordinate cross-project release trains",
        "Track coordinated release milestones across Alpha and Beta.",
        user,
        box_id,
    )
    .await;

    // Requirements in both alpha and beta with colliding R-STO-1 keys.
    let alpha_sto = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: alpha.id,
            code: "STO".to_owned(),
            title: "Storage".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("alpha STO area");
    store
        .mint_requirement(
            alpha_sto.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "Vector indexes flush orphan deletes under an active indexer lease."
                    .to_owned(),
                rationale: "Prevents concurrent indexers from deleting active points.".to_owned(),
                priority: Priority::Must,
                created_by: user,
                box_id: Some(box_id),
                refines_id: None,
            },
        )
        .await
        .expect("alpha R-STO-1");

    let beta_sto = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: beta.id,
            code: "STO".to_owned(),
            title: "Storage".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("beta STO area");
    store
        .mint_requirement(
            beta_sto.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "Worker queues persist dispatch priority in Postgres.".to_owned(),
                rationale: "Survives scheduler restarts without losing queue order.".to_owned(),
                priority: Priority::Must,
                created_by: user,
                box_id: Some(box_id),
                refines_id: None,
            },
        )
        .await
        .expect("beta R-STO-1");

    // Owner documents: v1 and v2 on alpha (only v2 indexed), plus goals on @platform.
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: alpha.id,
            kind: "architecture".to_owned(),
            title: "Alpha Architecture".to_owned(),
            body: "Obsolete v1 architecture notes.".to_owned(),
            created_by: user,
            created_at: at,
        })
        .await
        .expect("owner doc v1");
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: alpha.id,
            kind: "architecture".to_owned(),
            title: "Alpha Architecture".to_owned(),
            body: "Current v2 architecture uses hybrid RRF over BGE-small and BM25.".to_owned(),
            created_by: user,
            created_at: at + chrono::TimeDelta::seconds(1),
        })
        .await
        .expect("owner doc v2");
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: scope_id,
            kind: "goals".to_owned(),
            title: "Platform Goals".to_owned(),
            body: "Measure cross-project retrieval quality at workspace scale.".to_owned(),
            created_by: user,
            created_at: at,
        })
        .await
        .expect("platform goals");

    // Run & step on alpha:MOD-1 so we can attach both an agent note and transcript events.
    let graph = store
        .step_graphs(alpha.id)
        .await
        .expect("graphs")
        .into_iter()
        .next()
        .expect("at least one graph");
    let run_id = RunId::new();
    store
        .create_run(NewRun {
            id: run_id,
            project_id: alpha.id,
            item_id: alpha_mod1.id,
            mode: RunMode::Manual,
            target_box_id: box_id,
            executing_box_id: None,
            started_by: user,
            graph_snapshot: GraphSnapshot {
                v: GraphSnapshot::V,
                graph: SnapshotGraph {
                    id: graph.id,
                    name: graph.name,
                    is_override: false,
                    scope: None,
                    revision: None,
                },
                topology: "sha256:bench".to_owned(),
                mode: RunMode::Manual,
                phases: Vec::new(),
                settings: SnapshotSettings {
                    default_isolation: Isolation::Worktree,
                    per_token_cap_run: None,
                    per_token_cap_batch: None,
                    max_fan_out: 4,
                    max_agents_per_run: 6,
                    max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
                    max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
                    max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
                    runtime_changes: RuntimeChanges::Ask,
                },
                scope: None,
                personas: Vec::new(),
                memory: None,
                capture: None,
                source: None,
                edges: Vec::new(),
                integrate: BTreeMap::new(),
                toolbox: None,
            },
            repo_scope: Vec::new(),
            queued_at: at,
            batch_id: None,
            workspace_id: Some(ws_id),
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create run");

    let step_id = StepId::new();
    store
        .create_step(NewRunStep {
            id: step_id,
            run_id,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "plan".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create step");

    // Notes on alpha:MOD-1: person note (#note:1), agent note (#note:2), plus blank and
    // credential-refused notes that must be omitted from both docs and points.
    let secret = format!("sk-ant-api03-{}", "x".repeat(32));
    for (idx, (body, via_step_id)) in [
        ("Confirm shard deletion waits for lease renewal.", None),
        (
            "Checked Qdrant delete_collection latency under load.",
            Some(step_id),
        ),
        ("   \n\t  ", None),
        (
            &format!("leaked key {secret} should never be indexed"),
            None,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .add_note(NewNote {
                id: NoteId::new(),
                item_id: alpha_mod1.id,
                body: body.to_owned(),
                created_by: user,
                box_id: Some(box_id),
                via_step_id,
                created_at: at + chrono::TimeDelta::seconds(idx as i64),
            })
            .await
            .expect("add note");
    }

    // Transcript events: prompt (seq 0), follow_up (seq 1), assistant_text (seq 2), tool_call
    // (seq 3, non-transcript), plan v1 (seq 4, superseded), plan v2 (seq 5, kept).
    let events = vec![
        SessionEvent {
            run_step_id: step_id,
            seq: 0,
            turn: 0,
            kind: EventKind::Prompt,
            role: EventRole::User,
            tool_call_id: None,
            payload: serde_json::json!({ "text": "Plan how to evict stale Qdrant shards safely." }),
            raw: None,
            at,
        },
        SessionEvent {
            run_step_id: step_id,
            seq: 1,
            turn: 1,
            kind: EventKind::FollowUp,
            role: EventRole::User,
            tool_call_id: None,
            payload: serde_json::json!({ "text": "Also verify lease fencing during deletion." }),
            raw: None,
            at,
        },
        SessionEvent {
            run_step_id: step_id,
            seq: 2,
            turn: 1,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: serde_json::json!({ "text": "Shard eviction acquires the indexer lease before deleting points." }),
            raw: None,
            at,
        },
        SessionEvent {
            run_step_id: step_id,
            seq: 3,
            turn: 1,
            kind: EventKind::ToolCall,
            role: EventRole::Agent,
            tool_call_id: Some("call-1".to_owned()),
            payload: serde_json::json!({ "name": "read_file", "input": {} }),
            raw: None,
            at,
        },
        SessionEvent {
            run_step_id: step_id,
            seq: 4,
            turn: 1,
            kind: EventKind::Plan,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: serde_json::json!({
                "entries": [{ "content": "Draft v1 plan superseded", "status": "pending", "priority": "medium" }]
            }),
            raw: None,
            at,
        },
        SessionEvent {
            run_step_id: step_id,
            seq: 5,
            turn: 1,
            kind: EventKind::Plan,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: serde_json::json!({
                "entries": [{ "content": "Final plan: drop orphaned shard collections behind lease guard", "status": "completed", "priority": "high" }]
            }),
            raw: None,
            at,
        },
    ];
    store
        .append_events(StepFence::Unleased, &events)
        .await
        .expect("append item run events");

    // Free-standing chat run: must never be indexed.
    let chat = ChatRunSpec::mint(alpha.id, box_id, user, None, None);
    store.start_chat_run(&chat).await.expect("start chat run");
    store
        .append_events(
            StepFence::Unleased,
            &[SessionEvent {
                run_step_id: chat.step_id,
                seq: 0,
                turn: 0,
                kind: EventKind::AssistantText,
                role: EventRole::Agent,
                tool_call_id: None,
                payload: serde_json::json!({ "text": "Free chat text that must never be indexed." }),
                raw: None,
                at: Utc::now(),
            }],
        )
        .await
        .expect("append chat event");

    WorkspaceSummary {
        workspace_id: ws_id,
        slug: "platform".to_owned(),
        name: "Platform".to_owned(),
        projects: vec![
            ProjectRef {
                project_id: alpha.id,
                slug: alpha.slug,
                name: alpha.name,
                position: 0,
            },
            ProjectRef {
                project_id: beta.id,
                slug: beta.slug,
                name: beta.name,
                position: 1,
            },
        ],
    }
}

/// Seeds a deterministic multi-project workspace fixture in an isolated [`MemStore`].
#[cfg(test)]
pub(crate) async fn seed_workspace_fixture() -> (htui_core::store::MemStore, WorkspaceSummary) {
    use htui_core::fixtures::{DemoData, demo_data, ids};
    use htui_core::store::MemStore;

    let base = demo_data();
    let store = MemStore::from_demo(DemoData {
        users: base.users,
        boxes: base.boxes,
        this_box: base.this_box,
        agents: base.agents,
        workspaces: Vec::new(),
        workspace_projects: Vec::new(),
        projects: Vec::new(),
        kinds: Vec::new(),
        graphs: Vec::new(),
        phases: Vec::new(),
        edges: Vec::new(),
        templates: Vec::new(),
        personas: Vec::new(),
        skills: Vec::new(),
        skill_versions: Vec::new(),
        skill_bindings: Vec::new(),
        box_tools: Vec::new(),
        item_key_counter: HashMap::new(),
        items: Vec::new(),
        revisions: Vec::new(),
        links: Vec::new(),
        notes: Vec::new(),
        documents: Vec::new(),
        runs: Vec::new(),
        steps: Vec::new(),
        events: Vec::new(),
        requirement_specs: Vec::new(),
        requirement_areas: Vec::new(),
        requirement_key_counter: HashMap::new(),
        requirement_child_counter: HashMap::new(),
        requirements: Vec::new(),
        requirement_revisions: Vec::new(),
        item_requirements: Vec::new(),
    });
    let workspace = seed_workspace_into(&store, ids::USER, ids::BOX).await;
    (store, workspace)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use htui_store::vector::PointType;

    use super::*;

    #[tokio::test]
    async fn connect_error_redacts_dsn_and_password() {
        let dsn = "postgres://user@tenant:s3cret%21pw@127.0.0.1:1/htui?password=q_s3cret";
        let err = load_from_pg(dsn, "platform")
            .await
            .expect_err("nothing listens on port 1");
        let shown = format!("{err:#} {err:?}");
        assert!(!shown.contains("s3cret%21pw"), "{shown}");
        assert!(!shown.contains("s3cret!pw"), "{shown}");
        assert!(!shown.contains("q_s3cret"), "{shown}");
        assert!(!shown.contains(dsn), "{shown}");

        let err = load_from_pg("not a url :// s3cret-pw", "platform")
            .await
            .expect_err("malformed DSN");
        let shown = format!("{err:#} {err:?}");
        assert!(!shown.contains("s3cret-pw"), "{shown}");

        let synthetic = redact_connect_error(
            "dial postgres://user@tenant:s3cret%21pw@db.example/htui?password=q_s3cret failed: s3cret!pw",
            dsn,
        );
        let shown = format!("{synthetic:#}");
        assert!(!shown.contains("s3cret!pw"), "{shown}");
        assert!(!shown.contains("s3cret%21pw"), "{shown}");
        assert!(!shown.contains("q_s3cret"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[tokio::test]
    async fn collect_items_and_transcripts_keep_parity_and_gap_free_step_ordinals() {
        use htui_core::fixtures::{DemoData, demo_data, ids};
        use htui_core::model::{
            EventRole, GraphSnapshot, Isolation, NewDocument, NewItem, NewProject, NewRun,
            NewRunStep, NewWorkspace, ProjectRef, RunId, RunMode, RuntimeChanges, SnapshotGraph,
            SnapshotSettings, StepRole, WorkspaceProject,
        };
        use htui_core::store::{MemStore, StepFence, WriteStore};

        let base = demo_data();
        let store = MemStore::from_demo(DemoData {
            users: base.users,
            boxes: base.boxes,
            this_box: base.this_box,
            agents: base.agents,
            workspaces: Vec::new(),
            workspace_projects: Vec::new(),
            projects: Vec::new(),
            kinds: Vec::new(),
            graphs: Vec::new(),
            phases: Vec::new(),
            edges: Vec::new(),
            templates: Vec::new(),
            personas: Vec::new(),
            skills: Vec::new(),
            skill_versions: Vec::new(),
            skill_bindings: Vec::new(),
            box_tools: Vec::new(),
            item_key_counter: HashMap::new(),
            items: Vec::new(),
            revisions: Vec::new(),
            links: Vec::new(),
            notes: Vec::new(),
            documents: Vec::new(),
            runs: Vec::new(),
            steps: Vec::new(),
            events: Vec::new(),
            requirement_specs: Vec::new(),
            requirement_areas: Vec::new(),
            requirement_key_counter: HashMap::new(),
            requirement_child_counter: HashMap::new(),
            requirements: Vec::new(),
            requirement_revisions: Vec::new(),
            item_requirements: Vec::new(),
        });

        let at = chrono::DateTime::from_timestamp(1_760_000_000, 0).expect("in range");
        let ws_id = WorkspaceId::new();
        store
            .create_workspace(NewWorkspace {
                id: ws_id,
                slug: "ws".to_owned(),
                name: "WS".to_owned(),
                description: String::new(),
                created_by: ids::USER,
            })
            .await
            .expect("ws");
        let proj = store
            .create_project(NewProject {
                id: ProjectId::new(),
                slug: "p".to_owned(),
                name: "P".to_owned(),
                description: String::new(),
                created_by: ids::USER,
            })
            .await
            .expect("proj");
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ws_id,
                project_id: proj.id,
                position: 0,
            })
            .await
            .expect("link");
        let kinds = store.item_kinds(proj.id).await.expect("kinds");
        let open = store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: proj.id,
                kind_id: kinds[0].id,
                title: "Open item with PRD".to_owned(),
                body: "Body text".to_owned(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("item");
        store
            .write_document(NewDocument {
                id: htui_core::model::DocumentId::new(),
                item_id: open.id,
                kind: "prd".to_owned(),
                title: "Attached PRD".to_owned(),
                body: "Unique lexical phrase from open item document.".to_owned(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: at,
            })
            .await
            .expect("doc");

        let graph = store.step_graphs(proj.id).await.expect("graphs")[0].clone();
        let run_id = RunId::new();
        store
            .create_run(NewRun {
                id: run_id,
                project_id: proj.id,
                item_id: open.id,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: GraphSnapshot {
                    v: GraphSnapshot::V,
                    graph: SnapshotGraph {
                        id: graph.id,
                        name: graph.name,
                        is_override: false,
                        scope: None,
                        revision: None,
                    },
                    topology: "sha256:t".to_owned(),
                    mode: RunMode::Manual,
                    phases: Vec::new(),
                    settings: SnapshotSettings {
                        default_isolation: Isolation::Worktree,
                        per_token_cap_run: None,
                        per_token_cap_batch: None,
                        max_fan_out: 4,
                        max_agents_per_run: 6,
                        max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
                        max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
                        max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
                        runtime_changes: RuntimeChanges::Ask,
                    },
                    scope: None,
                    personas: Vec::new(),
                    memory: None,
                    capture: None,
                    source: None,
                    edges: Vec::new(),
                    integrate: BTreeMap::new(),
                    toolbox: None,
                },
                repo_scope: Vec::new(),
                queued_at: at,
                batch_id: None,
                workspace_id: Some(ws_id),
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            })
            .await
            .expect("run");

        // Step 1 (smaller StepId) has only a blank event -> unindexed, must not leave a step_ord gap.
        let step1 = StepId::from_uuid(Uuid::from_u128(1));
        let step2 = StepId::from_uuid(Uuid::from_u128(2));
        for (pos, sid) in [(0, step1), (1, step2)] {
            store
                .create_step(NewRunStep {
                    id: sid,
                    run_id,
                    position: pos,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "plan".to_owned(),
                    agent_id: None,
                    model: None,
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                })
                .await
                .expect("step");
        }
        store
            .append_events(
                StepFence::Unleased,
                &[
                    SessionEvent {
                        run_step_id: step1,
                        seq: 0,
                        turn: 0,
                        kind: EventKind::AssistantText,
                        role: EventRole::Agent,
                        tool_call_id: None,
                        payload: serde_json::json!({ "text": "   \n\t " }),
                        raw: None,
                        at,
                    },
                    SessionEvent {
                        run_step_id: step2,
                        seq: 0,
                        turn: 0,
                        kind: EventKind::AssistantText,
                        role: EventRole::Agent,
                        tool_call_id: None,
                        payload: serde_json::json!({ "text": "Step two real transcript." }),
                        raw: None,
                        at,
                    },
                ],
            )
            .await
            .expect("events");

        let ws = WorkspaceSummary {
            workspace_id: ws_id,
            slug: "ws".to_owned(),
            name: "WS".to_owned(),
            projects: vec![ProjectRef {
                project_id: proj.id,
                slug: proj.slug,
                name: proj.name,
                position: 0,
            }],
        };
        let corpus = build_from_store(&store, &ws).await.expect("builds");

        let open_doc = corpus
            .doc(&CorpusId::qualified("p", &open.key))
            .expect("open item doc");
        assert!(
            open_doc
                .text
                .contains("Unique lexical phrase from open item document."),
            "{}",
            open_doc.text
        );

        let expected_tx = CorpusId::transcript("p", &open.key, "plan", 1, 0);
        assert!(
            corpus.ids().contains(&expected_tx),
            "step 2 should be numbered #step:plan:1:0 when step 1 emitted 0 indexable events: {:?}",
            corpus.ids()
        );
        assert!(
            !corpus
                .ids()
                .contains(&CorpusId::transcript("p", &open.key, "plan", 2, 0))
        );
    }

    #[test]
    fn select_workspace_matches_slug_or_uuid_and_lists_available_on_miss() {
        let ws_id = WorkspaceId::new();
        let all = vec![WorkspaceSummary {
            workspace_id: ws_id,
            slug: "platform".to_owned(),
            name: "Platform".to_owned(),
            projects: Vec::new(),
        }];
        assert_eq!(
            select_workspace(&all, "platform").expect("by slug").slug,
            "platform"
        );
        assert_eq!(
            select_workspace(&all, &ws_id.to_string())
                .expect("by uuid")
                .workspace_id,
            ws_id
        );
        let err = select_workspace(&all, "missing")
            .expect_err("miss")
            .to_string();
        assert!(err.contains("platform"), "{err}");
    }

    #[tokio::test]
    async fn workspace_corpus_builds_all_point_types_and_disambiguates_keys() {
        let (store, workspace) = seed_workspace_fixture().await;
        let corpus = build_from_store(&store, &workspace)
            .await
            .expect("builds workspace corpus");

        assert_eq!(corpus.corpus_ref, "workspace:platform");
        assert_eq!(corpus.commit, None);
        assert_eq!(corpus.projects.len(), 3, "scope row + alpha + beta");

        let ids = corpus.ids();
        // Cross-project MOD-1 & R-STO-1 disambiguation.
        assert!(ids.contains(&CorpusId::qualified("alpha", "MOD-1")));
        assert!(ids.contains(&CorpusId::qualified("beta", "MOD-1")));
        assert!(ids.contains(&CorpusId::qualified("alpha", "R-STO-1")));
        assert!(ids.contains(&CorpusId::qualified("beta", "R-STO-1")));
        assert!(ids.contains(&CorpusId::qualified_decision("alpha", "MOD-2")));
        assert!(ids.contains(&CorpusId::qualified("@platform", "WS-1")));

        // Latest-only owner document: v2 content present, v1 obsolete text absent.
        let arch = corpus
            .doc(&CorpusId::owner_document("alpha", "architecture"))
            .expect("alpha architecture doc");
        assert!(
            arch.text.contains("Current v2 architecture"),
            "{}",
            arch.text
        );
        assert!(!arch.text.contains("Obsolete v1"), "{}", arch.text);
        assert!(ids.contains(&CorpusId::owner_document("@platform", "goals")));

        // Notes: 2 indexable notes; blank and credential notes omitted from both docs and points.
        assert!(ids.contains(&CorpusId::note("alpha", "MOD-1", 1)));
        assert!(ids.contains(&CorpusId::note("alpha", "MOD-1", 2)));
        assert!(!ids.contains(&CorpusId::note("alpha", "MOD-1", 3)));
        assert_eq!(corpus.notes.len(), 2);
        assert!(
            corpus
                .docs
                .iter()
                .all(|d| !d.text.contains("sk-ant-api03-")),
            "credential note must never appear in docs"
        );

        // Transcripts: seq 0, 1, 2, and 5 (newest plan); seq 3 (tool_call), seq 4 (superseded
        // plan), and free-standing chat must be omitted.
        assert!(ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 0)));
        assert!(ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 1)));
        assert!(ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 2)));
        assert!(ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 5)));
        assert!(!ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 3)));
        assert!(!ids.contains(&CorpusId::transcript("alpha", "MOD-1", "plan", 1, 4)));
        assert!(
            corpus
                .docs
                .iter()
                .all(|d| !d.text.contains("Free chat text")),
            "chat runs must never be indexed"
        );

        // All 5 point types produced and point IDs unique.
        let points = corpus.points();
        let counts = corpus.point_counts();
        assert!(counts.item >= 5, "{counts:?}");
        assert_eq!(counts.requirement, 2, "{counts:?}");
        assert!(counts.document >= 3, "{counts:?}");
        assert_eq!(counts.note, 2, "{counts:?}");
        assert_eq!(counts.transcript, 4, "{counts:?}");
        let unique: BTreeSet<Uuid> = points.iter().map(|p| p.id()).collect();
        assert_eq!(unique.len(), points.len());

        // HitResolver resolves hits across colliding keys and every point type.
        for point in &points {
            let hit = htui_store::vector::Hit {
                point_type: point.point_type(),
                owner: point.subject.owner(),
                project_id: point.project_id,
                key: point.key.clone(),
                document: point.document.as_ref().map(|d| (d.id, d.kind.clone())),
                resolution: point.subject.resolution(),
                state: point.subject.state(),
                score: 1.0,
                snippet: String::new(),
                about: point.subject.about(),
            };
            let resolved = corpus.resolver.resolve(&hit);
            assert!(
                ids.contains(&resolved),
                "resolved {resolved} missing from docs for {:?}",
                point.point_type()
            );
            if point.point_type() == PointType::Transcript {
                assert!(resolved.as_str().contains("#step:plan:1:"));
            }
        }
    }

    #[tokio::test]
    async fn pg_workspace_corpus_builds_all_point_types() {
        let Some(db) = htui_store::testkit::fresh_db().await else {
            eprintln!("skipped: HTUI_TEST_DATABASE_URL not set");
            return;
        };
        let _workspace =
            seed_workspace_into(&db.store, db.store.this_user(), db.store.this_box()).await;
        let corpus = load_from_pg(&db.url, "platform")
            .await
            .expect("loads workspace corpus from Postgres");
        let counts = corpus.point_counts();
        assert!(counts.item >= 5, "{counts:?}");
        assert_eq!(counts.requirement, 2, "{counts:?}");
        assert!(counts.document >= 3, "{counts:?}");
        assert_eq!(counts.note, 2, "{counts:?}");
        assert_eq!(counts.transcript, 4, "{counts:?}");
        assert!(
            corpus
                .ids()
                .contains(&CorpusId::qualified("alpha", "MOD-1"))
        );
        assert!(corpus.ids().contains(&CorpusId::qualified("beta", "MOD-1")));
    }
}
