//! Multi-project workspace fixture (`platform` with 136 items across `alpha`, `beta`, `gamma`,
//! and `@platform`) designed so the backlog exceeds a single `item_query` page
//! (`ITEM_QUERY_LIMIT_MAX = 50`) and serialized item reads across all items exceed `READ_BUDGET`
//! (`48 KiB`).

use std::collections::HashMap;

use htui_core::fixtures::{DemoData, demo_data, ids};
use htui_core::model::{
    DocumentId, Item, ItemId, ItemKind, ItemKindId, NewDocument, NewItem, NewItemKind, NewNote,
    NewOwnerDocument, NewProject, NewRequirement, NewRequirementArea, NewWorkspace, NoteId,
    Priority, ProjectId, ProjectRef, RequirementAreaId, RequirementId, Resolution, UserId,
    WorkspaceId, WorkspaceProject, WorkspaceSummary,
};
use htui_core::store::{MemStore, WriteStore};

/// Number of `MOD` items seeded per member project (`3 * 45 = 135 > ITEM_QUERY_LIMIT_MAX`).
pub const ITEMS_PER_PROJECT: usize = 45;

/// Seeds a deterministic 3-project workspace fixture (`platform` with `@platform`, `alpha`, `beta`,
/// and `gamma`) into an isolated [`MemStore`].
pub async fn seed_trial_fixture() -> (MemStore, WorkspaceSummary) {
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
    let summary = seed_trial_into(&store, ids::USER, ids::BOX).await;
    (store, summary)
}

async fn seed_mod_kind<S: WriteStore>(store: &S, project_id: ProjectId) -> ItemKind {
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

async fn mint_item<S: WriteStore>(
    store: &S,
    project_id: ProjectId,
    kind_id: ItemKindId,
    title: &str,
    body: &str,
    user: UserId,
    box_id: htui_core::model::BoxId,
) -> Item {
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

/// Seeds the 3-project 136-item trial fixture into any [`WriteStore`] (`MemStore` or `PgStore`).
pub(crate) async fn seed_trial_into<S: WriteStore>(
    store: &S,
    user: UserId,
    box_id: htui_core::model::BoxId,
) -> WorkspaceSummary {
    let at = chrono::DateTime::from_timestamp(1_760_100_000, 0).expect("timestamp in range");
    let ws_id = WorkspaceId::new();
    store
        .create_workspace(NewWorkspace {
            id: ws_id,
            slug: "platform".to_owned(),
            name: "Platform".to_owned(),
            description: "Workspace-scale agent trial fixture across three projects.".to_owned(),
            created_by: user,
        })
        .await
        .expect("create workspace");

    let alpha = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "alpha".to_owned(),
            name: "Alpha".to_owned(),
            description: "Storage, vector indexing, and embedding pipelines".to_owned(),
            created_by: user,
        })
        .await
        .expect("alpha");
    let beta = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "beta".to_owned(),
            name: "Beta".to_owned(),
            description: "Worker scheduling, retries, and webhook ingress".to_owned(),
            created_by: user,
        })
        .await
        .expect("beta");
    let gamma = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "gamma".to_owned(),
            name: "Gamma".to_owned(),
            description: "MCP gateway, credential hygiene, and terminal UI".to_owned(),
            created_by: user,
        })
        .await
        .expect("gamma");

    for (pos, proj) in [(0, alpha.id), (1, beta.id), (2, gamma.id)] {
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
    let gamma_mod = seed_mod_kind(store, gamma.id).await;

    // Seed 45 items in alpha (alpha:MOD-1 .. alpha:MOD-45).
    let mut alpha_items = Vec::with_capacity(ITEMS_PER_PROJECT);
    for idx in 1..=ITEMS_PER_PROJECT {
        let (title, body) = match idx {
            1 => (
                "Evict stale Qdrant shards after workspace detach",
                "Remove orphaned shard collections once a project leaves a workspace.",
            ),
            2 => (
                "Adopt tmpfs scratch storage for benchmark Qdrant",
                "Move benchmark Qdrant storage onto tmpfs to avoid fsync timeouts.",
            ),
            5 => (
                "Coalesce duplicate Qdrant index reconcile wakes",
                "Merge overlapping reconcile requests for the same workspace collection.",
            ),
            10 => (
                "Alpha shard retention policy for detached snapshots",
                "Retain detached snapshot shards for 24 hours before garbage collection.",
            ),
            _ => (
                "Alpha storage maintenance task",
                "Routine storage pool maintenance, metric collection, and compaction bookkeeping.",
            ),
        };
        let full_title = if matches!(idx, 1 | 2 | 5 | 10) {
            title.to_owned()
        } else {
            format!("{title} #{idx:02}")
        };
        let full_body = if matches!(idx, 1 | 2 | 5 | 10) {
            body.to_owned()
        } else {
            format!(
                "{body} Partition {idx:02} verifies checksums, page alignment, snapshot manifests, and catalog pruning across multi-tenant shards."
            )
        };
        alpha_items.push(
            mint_item(
                store,
                alpha.id,
                alpha_mod.id,
                &full_title,
                &full_body,
                user,
                box_id,
            )
            .await,
        );
    }

    // Close alpha:MOD-2 -> alpha:DEC:MOD-2.
    store
        .close_out(
            alpha_items[1].id,
            Resolution::Rejected,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: alpha_items[1].id,
                kind: "summary".to_owned(),
                title: "Tmpfs Qdrant summary".to_owned(),
                body: "Benchmark scratch Qdrant uses ephemeral tmpfs to avoid fsync stalls."
                    .to_owned(),
                produced_by_step_id: None,
                created_by: user,
                created_at: at,
            },
            &[],
        )
        .await
        .expect("close alpha MOD-2");

    // Seed 45 items in beta (beta:MOD-1 .. beta:MOD-45).
    let mut beta_items = Vec::with_capacity(ITEMS_PER_PROJECT);
    for idx in 1..=ITEMS_PER_PROJECT {
        let (title, body) = match idx {
            1 => (
                "Throttle background worker retries on saturated hosts",
                "Back off exponential worker polls when CPU load exceeds threshold.",
            ),
            2 => (
                "Persist lease heartbeats across worker restarts",
                "Keep running lease timestamps durable across graceful supervisor restarts.",
            ),
            3 => (
                "Graceful worker drain on SIGTERM before killing active tasks",
                "Stop accepting new queue items on SIGTERM and wait up to 45 seconds for inflight jobs.",
            ),
            5 => (
                "Coalesce duplicate webhook triggers during bursty repo syncs",
                "Collapse repeated forge push notifications arriving within a short burst.",
            ),
            _ => (
                "Beta scheduler housekeeping task",
                "Periodic queue health probe, dead-letter sweep, and worker slot accounting.",
            ),
        };
        let full_title = if matches!(idx, 1 | 2 | 3 | 5) {
            title.to_owned()
        } else {
            format!("{title} #{idx:02}")
        };
        let full_body = if matches!(idx, 1 | 2 | 3 | 5) {
            body.to_owned()
        } else {
            format!(
                "{body} Slot {idx:02} enforces fair scheduling, heartbeat expiry checks, and retry backoff budgets across tenant worker queues."
            )
        };
        beta_items.push(
            mint_item(
                store,
                beta.id,
                beta_mod.id,
                &full_title,
                &full_body,
                user,
                box_id,
            )
            .await,
        );
    }

    // Close beta:MOD-3 -> beta:DEC:MOD-3.
    store
        .close_out(
            beta_items[2].id,
            Resolution::Withdrawn,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: beta_items[2].id,
                kind: "summary".to_owned(),
                title: "Graceful worker drain".to_owned(),
                body: "On SIGTERM the daemon enters draining state, halts new claims, and waits 45 seconds before cancelling remaining children.".to_owned(),
                produced_by_step_id: None,
                created_by: user,
                created_at: at,
            },
            &[],
        )
        .await
        .expect("close beta MOD-3");

    // Seed 45 items in gamma (gamma:MOD-1 .. gamma:MOD-45).
    let mut gamma_items = Vec::with_capacity(ITEMS_PER_PROJECT);
    for idx in 1..=ITEMS_PER_PROJECT {
        let (title, body) = match idx {
            1 => (
                "Scrub bearer tokens from MCP tool replies before returning JSON",
                "Run every tool response leaf through MinimalScrubber before serializing.",
            ),
            2 => (
                "Reject unknown fields in MCP tool argument schemas",
                "Annotate every tool argument struct with deny_unknown_fields.",
            ),
            4 => (
                "Headless keyring fallback when Secret Service is unavailable",
                "Degrade gracefully to encrypted file store or environment prompt when D-Bus keyring is absent.",
            ),
            7 => (
                "Debounce terminal resize redraws so SSH frames do not flicker",
                "Coalesce rapid SIGWINCH events over a 16 millisecond frame budget.",
            ),
            8 => (
                "Preserve scroll offset when background activity updates the TUI pane",
                "Anchor viewport line offsets during live log streaming.",
            ),
            _ => (
                "Gamma UI and gateway polish task",
                "Keyboard focus handling, layout clipping, and status bar diagnostics.",
            ),
        };
        let full_title = if matches!(idx, 1 | 2 | 4 | 7 | 8) {
            title.to_owned()
        } else {
            format!("{title} #{idx:02}")
        };
        let full_body = if matches!(idx, 1 | 2 | 4 | 7 | 8) {
            body.to_owned()
        } else {
            format!(
                "{body} Surface {idx:02} keeps terminal rendering, keymap dispatch, and status notifications responsive over slow SSH links."
            )
        };
        gamma_items.push(
            mint_item(
                store,
                gamma.id,
                gamma_mod.id,
                &full_title,
                &full_body,
                user,
                box_id,
            )
            .await,
        );
    }

    // Close gamma:MOD-4 -> gamma:DEC:MOD-4.
    store
        .close_out(
            gamma_items[3].id,
            Resolution::Withdrawn,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: gamma_items[3].id,
                kind: "summary".to_owned(),
                title: "Keyring fallback".to_owned(),
                body: "Headless Linux servers without libdbus fall back cleanly when Secret Service is unreachable.".to_owned(),
                produced_by_step_id: None,
                created_by: user,
                created_at: at,
            },
            &[],
        )
        .await
        .expect("close gamma MOD-4");

    // Workspace scope-row item: @platform:WS-1.
    let scope_id = store
        .scope_project(ws_id)
        .await
        .expect("scope project")
        .expect("scope row exists");
    let scope_kinds = store.item_kinds(scope_id).await.expect("scope kinds");
    mint_item(
        store,
        scope_id,
        scope_kinds[0].id,
        "Cross-project backlog triage policy across workspace member repos",
        "Standardize weekly triage ordering and priority alignment across Alpha, Beta, and Gamma.",
        user,
        box_id,
    )
    .await;

    // Owner documents.
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: alpha.id,
            kind: "architecture".to_owned(),
            title: "Alpha Architecture".to_owned(),
            body: "Alpha combines dense BGE-small vectors with sparse BM25 via reciprocal rank fusion (RRF) inside Qdrant.".to_owned(),
            created_by: user,
            created_at: at,
        })
        .await
        .expect("alpha architecture");
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: beta.id,
            kind: "runbook".to_owned(),
            title: "Beta Runbook".to_owned(),
            body: "Monitor queue depth and restart stalled worker supervisors with SIGTERM first."
                .to_owned(),
            created_by: user,
            created_at: at,
        })
        .await
        .expect("beta runbook");
    store
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: scope_id,
            kind: "goals".to_owned(),
            title: "Platform Goals".to_owned(),
            body: "Measure cross-project retrieval quality and duplicate detection recall at workspace scale.".to_owned(),
            created_by: user,
            created_at: at,
        })
        .await
        .expect("platform goals");

    // Requirements.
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
                rationale: "Prevents concurrent indexers from deleting live points.".to_owned(),
                priority: Priority::Must,
                created_by: user,
                box_id: Some(box_id),
                refines_id: None,
            },
        )
        .await
        .expect("alpha R-STO-1");

    let gamma_mcp = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: gamma.id,
            code: "MCP".to_owned(),
            title: "MCP Security".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("gamma MCP area");
    store
        .mint_requirement(
            gamma_mcp.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "Agents never receive raw database credentials or DSN strings over MCP; sessions are fenced by an opaque token.".to_owned(),
                rationale: "Enforces host-side isolation and secret containment.".to_owned(),
                priority: Priority::Must,
                created_by: user,
                box_id: Some(box_id),
                refines_id: None,
            },
        )
        .await
        .expect("gamma R-MCP-1");

    // Notes on alpha:MOD-1 and beta:MOD-5.
    store
        .add_note(NewNote {
            id: NoteId::new(),
            item_id: alpha_items[0].id,
            body: "Confirm shard deletion waits for lease renewal before dropping points."
                .to_owned(),
            created_by: user,
            box_id: Some(box_id),
            via_step_id: None,
            created_at: at,
        })
        .await
        .expect("alpha note");
    store
        .add_note(NewNote {
            id: NoteId::new(),
            item_id: beta_items[4].id,
            body: "Use a 30 second idempotency window keyed by repository and commit SHA for webhook deduplication.".to_owned(),
            created_by: user,
            box_id: Some(box_id),
            via_step_id: None,
            created_at: at,
        })
        .await
        .expect("beta note");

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
            ProjectRef {
                project_id: gamma.id,
                slug: gamma.slug,
                name: gamma.name,
                position: 2,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use htui_core::model::{ReachProject, ReadReach};
    use htui_core::reads::{ITEM_QUERY_LIMIT_MAX, ItemQuery, READ_BUDGET, item_query, item_read};
    use htui_core::store::ReadStore as _;

    use super::*;
    use crate::trial::tasks::{DEFAULT_TRIAL_FILE, check_targets, read_verified};
    use crate::workspace_corpus::build_from_store;

    #[tokio::test]
    async fn seed_trial_fixture_exceeds_single_item_query_page_and_validates_frozen_tasks() {
        let (store, ws) = seed_trial_fixture().await;
        let corpus = build_from_store(&store, &ws)
            .await
            .expect("build workspace corpus");

        // 3 projects * 45 items + 1 @platform scope item = 136 items total.
        assert!(corpus.items.len() >= 135, "items: {}", corpus.items.len());

        // Proves the backlog does not fit one `item_query` call at `ITEM_QUERY_LIMIT_MAX` (50).
        let scope = store
            .scope_project(ws.workspace_id)
            .await
            .expect("scope")
            .expect("scope project");
        let mut projects: Vec<ReachProject> = ws
            .projects
            .iter()
            .map(|p| ReachProject {
                id: p.project_id,
                slug: p.slug.clone(),
            })
            .collect();
        projects.push(ReachProject {
            id: scope,
            slug: "@platform".to_owned(),
        });
        let reach = ReadReach {
            home: ws.projects[0].project_id,
            workspaces: vec![ws.workspace_id],
            projects,
        };
        let page = item_query(
            &store,
            &reach,
            &ItemQuery {
                project: None,
                statuses: None,
                text: None,
                limit: ITEM_QUERY_LIMIT_MAX,
                cursor: None,
            },
        )
        .await
        .expect("item_query");
        assert_eq!(page.items.len(), usize::from(ITEM_QUERY_LIMIT_MAX));
        assert!(
            page.next_cursor.is_some(),
            "fixture must require multiple item_query pages"
        );

        // Full item-by-item `item_read` JSON across the 136 seeded items exceeds READ_BUDGET (48 KiB).
        let mut total_read_bytes = 0_usize;
        for item in &corpus.items {
            let detail = item_read(&store, &reach, item.id, None)
                .await
                .expect("item_read");
            total_read_bytes += serde_json::to_vec(&detail).expect("json").len();
        }
        assert!(
            total_read_bytes > READ_BUDGET,
            "total item_read bytes {total_read_bytes} should exceed READ_BUDGET ({READ_BUDGET})"
        );

        let frozen = read_verified(Path::new(DEFAULT_TRIAL_FILE)).expect("frozen fixture tasks");
        check_targets(&corpus, &frozen.set).expect("all targets exist in trial fixture corpus");
    }
}
