//! ANA-9 §11 criteria 4 (mirror half), 6 and 7, plus the §4.4 rebuild rules (blueprint E.4).
//!
//! Every case takes a `demo_db()` and a cache directory **under that database's throwaway config
//! root**, so nothing under `%APPDATA%\htui` (or `~/.config/htui`) is ever created by
//! `cargo test`; `TestDb::drop_db` removes both. With `HTUI_TEST_DATABASE_URL` unset `demo_db()`
//! prints `common::SKIP` and answers `None`, and every case here returns green (plan D13). The
//! `append_pending` cases that reach no server are the exception: they are file I/O only, so they
//! take a plain `tempfile::tempdir()` and run everywhere.
//!
//! `MemStore` is the reference implementation - it is what `store::conformance` pins - so the
//! §11.4 equality criterion is written as `cache.items(..) == mem.items(..)` and friends rather
//! than against a second Postgres read: `PgStore`'s `ReadStore` impl is MOD-6 T2's and lands in a
//! sibling worktree.
#![cfg(feature = "demo")]

use htui_store::testkit as common;

use chrono::{SubsecRound as _, TimeDelta, Utc};
use htui_core::fixtures::{self, ids};
use htui_core::model::{
    ArtifactLinkKind, CitationKind, DocumentId, DocumentRef, EventKind, EventRole, ItemFilter,
    ItemState, LinkGraph, MemoryEntryId, NewDocument, ProjectId, PromptScope, ProposeDocumentLink,
    Resolution, RunId, Scope, SessionEvent, Status, StepId, StepOpening, StepRole, UserId,
    WithdrawDocumentLink, WorkspaceSummary,
};
use htui_core::model::{NewRunPlan, PlanScope, PlanStatus, RunPlanId};
use htui_core::store::{MemStore, ReadStore as _, StepFence, StoreError, WriteStore as _};
use htui_store::cache::refresh::{RefreshSettings, Refresher, run_pass};
use htui_store::{Backend, CacheStore, ScopeKeys, identity};
use serde_json::json;
use sqlx::{Row as _, SqlitePool};

/// The three demo projects, which is the scope every mirroring case refreshes.
fn all_projects() -> Vec<ProjectId> {
    vec![ids::PROJECT_HTUI, ids::PROJECT_AGY, ids::PROJECT_VULKAN]
}

/// The `Platform` workspace scope: two projects, in `workspace_project.position` order.
async fn platform_scope() -> Scope {
    let summaries: Vec<WorkspaceSummary> = MemStore::demo()
        .workspaces()
        .await
        .expect("MemStore::workspaces");
    let platform = summaries
        .iter()
        .find(|w| w.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("the fixture has a Platform workspace");
    Scope::from_workspace(platform)
}

/// Settings whose `this_box` points at the demo box, as `load_demo` leaves [`htui_store::PgStore`].
fn settings(db: &common::TestDb, transcript_steps: i64) -> RefreshSettings {
    RefreshSettings {
        transcript_steps,
        this_box: db.store.this_box(),
        ..RefreshSettings::default()
    }
}

/// Opens a mirror under this test's throwaway config root.
async fn open_cache(db: &common::TestDb) -> CacheStore {
    open_cache_named(db, "fingerprint-under-test").await
}

/// [`open_cache`] under a chosen fingerprint, i.e. a chosen subdirectory.
async fn open_cache_named(db: &common::TestDb, fingerprint: &str) -> CacheStore {
    CacheStore::open(&db.config_root, fingerprint, 1)
        .await
        .expect("open the mirror")
}

/// Closes every mirror this test opened, then drops the database and the config root.
///
/// The close is not optional on Windows: `TestDb::drop_db` removes `config_root` with
/// `remove_dir_all`, which refuses while `cache.sqlite` still has an open handle, and it ignores
/// that error - so a test that skipped this would silently leave `%TEMP%\htui-test-*\cache\`
/// behind on every run.
async fn teardown(db: common::TestDb, caches: &[&CacheStore]) {
    for cache in caches {
        cache.close().await;
    }
    db.drop_db().await;
}

/// `COUNT(*)` of one mirrored table.
async fn mirror_count(pool: &SqlitePool, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) AS n FROM \"{table}\"");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("COUNT(*) FROM {table}: {e}"));
    row.try_get("n").expect("a count column")
}

/// `LinkGraph` with its nodes, edges and documents in a canonical order.
///
/// `MemStore` walks its `links` vector, the mirror walks an index, so the two agree on membership
/// and on depth but not on the order within a depth; the criterion is the graph, not the walk.
fn canonical(mut graph: LinkGraph) -> LinkGraph {
    graph.nodes.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    graph.edges.sort_by(|a, b| {
        a.from_item_id
            .cmp(&b.from_item_id)
            .then_with(|| a.to_item_id.cmp(&b.to_item_id))
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
    });
    // MOD-150 M3: `documents` follow the node order just set.
    graph.sort_documents();
    graph
}

/// One synthetic `session_event` row.
fn synthetic_event(step: StepId, seq: i32) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: if seq == 0 {
            EventKind::Prompt
        } else {
            EventKind::AssistantText
        },
        role: if seq == 0 {
            EventRole::Htui
        } else {
            EventRole::Agent
        },
        tool_call_id: None,
        payload: json!({ "text": format!("offline line {seq}") }),
        raw: None,
        at: fixtures::demo_at(3, i64::from(seq)),
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-130 M1 T5: the mirror holds `target` and the level columns (D15, plan P7)
// ------------------------------------------------------------------------------------------------

/// A docker target named `name`, unbound, with a small locator (MOD-130 M1 T5).
fn docker_target(name: &str) -> htui_core::model::NewTarget {
    htui_core::model::NewTarget {
        id: htui_core::model::TargetId::new(),
        name: name.to_owned(),
        kind: htui_core::model::TargetKind::Docker,
        locator: json!({ "context": "default", "image": "htui/agent" }),
    }
}

mod citations;
mod documents;
mod items;
mod landing;
mod links;
mod rebuild;
mod refresh;
mod registry;
mod runs;
mod targets;
