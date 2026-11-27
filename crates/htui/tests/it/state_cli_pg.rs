//! MOD-92 T3: `htui status` and `htui waiting` end to end over **Postgres**, through the seam
//! `state_cmd::answer` + `state_cmd::emit` (the keyring is never read: its fake is process-wide).
//!
//! What only this file can prove: the verbs answer over the read-only session (`PgStore::
//! connect_read_only`), write nothing (no `box` row, no seed, no `updated_at` moved), scope to the
//! first workspace, `--project` and `--cwd` as the plan says, compute the waiting rows with the
//! TUI's own classifier, and answer an unreachable server or a pending schema with a typed document
//! and exit 3 or 2. Every case runs over `testkit::demo_db()` (fixed ids and stamps) but the two
//! that need no database; each prints `testkit::SKIP` and returns with `HTUI_TEST_DATABASE_URL`
//! unset, and panics instead when `CI` is set, like every other Postgres-backed suite.
//!
//! `--search-items` runs through its own seam, `concepts::search_answer_with` (review R1 M4), with
//! `HashEmbedder` behind a counting loader, so no model is downloaded and the cases can say when
//! the model is loaded at all. The cases that need an index are gated on `HTUI_TEST_QDRANT_URL`
//! too and own throwaway collections: every collection name a case searches carries its own
//! prefix (`SearchContext::prefix`), so the per-workspace names (MOD-159 M1 plan D9) never meet a
//! real index or another case's.
#![cfg(feature = "testkit")]

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use htui::cli::StateArgs;
use htui::concepts::{self, SearchContext, SearchOptions};
use htui::state_cmd::{self, Answer, Context, Outcome, StateExit, Verb};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, DraftId, GraphSnapshot, IndexedCollection, ItemFilter, ItemId, KeyQualifier, NewDraft,
    NewItem, NewRepo, NewRequirementDraft, NewRun, NewRunStep, NewStatusRequest, RepoBoxPath,
    RepoId, RequirementDraftOp, Resolution, RunId, RunMode, Scope, Status, StatusRequestId, StepId,
    WorkspaceBoxPath,
};
use htui_core::qdrant::QdrantUrl;
use htui_core::store::{DraftStore, ReadStore as _, StepFence, WriteStore as _};
use htui_store::embed::{DENSE_DIM, HashEmbedder};
use htui_store::qdrant_settings::QdrantSettings;
use htui_store::secret::QdrantEnv;
use htui_store::vector::QdrantStore;
use htui_store::vector_sync::{Indexer, Unguarded, workspace_search_scope};
use htui_store::{Identity, testkit};
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(5);
const UNREACHABLE: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

const UUID: (&str, &str) = (
    r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
    "[uuid]",
);
const STAMP: (&str, &str) = (r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z", "[timestamp]");
const AGE: (&str, &str) = (r#""age_seconds": \d+"#, r#""age_seconds": "[age]""#);
const MESSAGE: (&str, &str) = (r#""message": "[^"]*""#, r#""message": "[message]""#);

/// `testkit::fixture_box_store`'s identity: the fixture's registered box.
fn fixture_identity() -> Identity {
    Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".into(),
    }
}

/// A box no `box` row names: `connect_headless` would register it.
fn unregistered_identity() -> Identity {
    Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".into(),
    }
}

/// A fixed instant, so ages are deterministic where nothing re-stamps.
fn now() -> DateTime<Utc> {
    htui_core::fixtures::demo_at(30, 0)
}

/// What one verb printed and how it ended.
struct Ran {
    answer: Answer,
    exit: Result<(), StateExit>,
    document: Value,
}

impl Ran {
    fn code(&self) -> u8 {
        self.answer.exit_code()
    }

    fn pretty(&self) -> String {
        serde_json::to_string_pretty(&self.document).expect("a document prints")
    }

    fn error_code(&self) -> &str {
        self.document["error"]["code"].as_str().unwrap_or_default()
    }

    /// The JSON `error.message`, after checking the human line (`StateExit`'s, which `main`
    /// prints) says the same.
    fn message(&self) -> &str {
        let message = self.document["error"]["message"]
            .as_str()
            .unwrap_or_default();
        let human = match &self.exit {
            Ok(()) => "",
            Err(StateExit::Offline(line) | StateExit::Refused(line) | StateExit::Failed(line)) => {
                line.as_str()
            }
        };
        assert_eq!(human, message, "the human line is the JSON message");
        message
    }
}

/// MOD-160 D8: what an unavailable search's message starts with.
const UNAVAILABLE: &str = "knowledge search unavailable: ";

/// `answer`, then `emit --json` into a buffer: exactly what `state_cmd::run` writes to stdout.
async fn ran(
    verb: Verb,
    args: StateArgs,
    dsn: &str,
    identity: Option<&Identity>,
    timeout: Duration,
) -> Ran {
    let ctx = Context {
        dsn,
        identity,
        now: now(),
        connect_timeout: timeout,
    };
    let answer = state_cmd::answer(verb, &args, &ctx).await;
    let mut out = Vec::new();
    let exit = state_cmd::emit(&mut out, &answer, true);
    let text = String::from_utf8(out).expect("UTF-8");
    assert_eq!(text.matches('\n').count(), 1, "one line: {text}");
    let document = serde_json::from_str(&text).expect("one JSON document");
    assert_eq!(document, state_cmd::document(&answer));
    Ran {
        answer,
        exit,
        document,
    }
}

fn json() -> StateArgs {
    StateArgs {
        json: true,
        ..StateArgs::default()
    }
}

fn project(slug: &str) -> StateArgs {
    StateArgs {
        project: Some(slug.into()),
        ..json()
    }
}

fn cwd(path: PathBuf) -> StateArgs {
    StateArgs {
        cwd: Some(path),
        ..json()
    }
}

/// Parks demo `RUN_2` at its `prd` gate, as `PgStore::park_step` leaves a run (the trigger stamps
/// both rows' `updated_at`).
async fn seed_gate(db: &testkit::TestDb) {
    sqlx::query("UPDATE run_step SET status = 'awaiting_approval' WHERE id = $1")
        .bind(ids::STEP_R2_PRD.as_uuid())
        .execute(&db.pool)
        .await
        .expect("park the step");
    sqlx::query("UPDATE run SET status = 'awaiting_approval' WHERE id = $1")
        .bind(ids::RUN_2.as_uuid())
        .execute(&db.pool)
        .await
        .expect("park the run");
}

fn rfc3339(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[tokio::test]
async fn status_defaults_to_the_first_workspace() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let identity = fixture_identity();
    let run = ran(Verb::Status, json(), &db.url, Some(&identity), WAIT).await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert!(run.exit.is_ok());
    // `workspaces()` orders by name: Graphics before Platform.
    assert_eq!(run.document["workspace"]["name"], "Graphics");
    assert_eq!(run.document["box"]["registered"], true);
    assert_eq!(run.document["box"]["hostname"], "DESKTOP-HTUI");
    insta::with_settings!({ filters => vec![STAMP, AGE] }, {
        insta::assert_snapshot!("status_default_workspace", run.pretty());
    });
    db.drop_db().await;
}

#[tokio::test]
async fn waiting_matches_the_tuis_classifier() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    seed_gate(&db).await;
    // MOD-112 M5 D11: the parked step proposed a draft into `agy`; a fixed id keeps the snapshot.
    let draft = DraftStore::propose_draft(
        &db.store,
        StepFence::Unleased,
        NewDraft {
            id: DraftId::from_uuid(uuid::Uuid::from_u128(0xd1)),
            project_id: ids::PROJECT_AGY,
            kind_id: ids::KIND_AGY_FEAT,
            title: "Split the parser".to_owned(),
            body: String::new(),
            step: ids::STEP_R2_PRD,
        },
    )
    .await
    .expect("the draft lands");
    let identity = fixture_identity();
    let run = ran(
        Verb::Waiting,
        project("htui"),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());

    // Parity with `serve_waiting`: the same three reads on the read-write store, the same
    // classifier, the same scope.
    let workspaces = db.store.workspaces().await.expect("workspaces");
    let ws = workspaces
        .iter()
        .find(|ws| {
            ws.projects
                .iter()
                .any(|p| p.project_id == ids::PROJECT_HTUI)
        })
        .expect("a workspace lists htui");
    let scope = Scope {
        workspace_id: ws.workspace_id,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let active = db.store.active_runs(&scope).await.expect("active");
    let candidates = db
        .store
        .waiting_candidates(&scope)
        .await
        .expect("candidates");
    let permissions = db
        .store
        .open_permissions(&scope)
        .await
        .expect("permissions");
    let mut drafts = DraftStore::pending_drafts(&db.store, &scope)
        .await
        .expect("drafts");
    drafts.extend(
        DraftStore::pending_requirement_drafts(&db.store, &scope)
            .await
            .expect("requirement drafts"),
    );
    let status_requests = DraftStore::pending_status_requests(&db.store, &scope)
        .await
        .expect("status requests");
    // Its parity compares no key text, so the qualifier is the empty one.
    let view = htui_worker::waiting(
        &scope,
        active,
        &candidates,
        Some(&permissions),
        &drafts,
        &status_requests,
        &KeyQualifier::default(),
    );
    let Outcome::Waiting(body) = &run.answer.outcome else {
        panic!("a waiting answer: {:?}", run.answer);
    };
    assert_eq!(body.working, view.working);
    let ours: Vec<_> = body
        .rows
        .iter()
        .map(|row| {
            (
                row.reason,
                Some(row.item_id),
                row.run_id,
                row.step_id,
                row.since.clone(),
            )
        })
        .collect();
    let tuis: Vec<_> = view
        .rows
        .iter()
        .map(|row| {
            (
                state_cmd::ReasonDoc::from(row.reason),
                row.item(),
                row.run,
                row.step,
                rfc3339(row.since),
            )
        })
        .collect();
    assert_eq!(ours, tuis);

    let gate = body
        .rows
        .iter()
        .find(|row| row.step_id == Some(ids::STEP_R2_PRD))
        .expect("the parked gate is a row");
    assert_eq!(gate.reason, state_cmd::ReasonDoc::Gate);
    let (stamp,): (DateTime<Utc>,) =
        sqlx::query_as("SELECT updated_at FROM run_step WHERE id = $1")
            .bind(ids::STEP_R2_PRD.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("the step's stamp");
    assert_eq!(gate.since, rfc3339(stamp));
    let proposed = body
        .rows
        .iter()
        .find(|row| row.reason == state_cmd::ReasonDoc::Draft)
        .expect("the pending draft is a row");
    assert_eq!(
        (
            proposed.step_id,
            proposed.draft.as_deref(),
            proposed.draft_id,
            proposed.text.as_str()
        ),
        (
            Some(ids::STEP_R2_PRD),
            Some(format!("draft:{}", draft.number).as_str()),
            Some(draft.id),
            format!("draft:{} · agy · FEAT · Split the parser", draft.number).as_str()
        )
    );
    insta::with_settings!({ filters => vec![STAMP, AGE] }, {
        insta::assert_snapshot!("waiting_project_htui", run.pretty());
    });
    db.drop_db().await;
}

/// MOD-118 M4 D11: `htui waiting --json` lists a pending requirement draft as a `draft` row of its
/// proposing step, owned by the draft's project, saying it is `draft_of` a `requirement`; the item
/// draft beside it carries no such key.
#[tokio::test]
async fn waiting_json_lists_a_requirement_draft() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    seed_gate(&db).await;
    let item_draft = DraftStore::propose_draft(
        &db.store,
        StepFence::Unleased,
        NewDraft {
            id: DraftId::from_uuid(uuid::Uuid::from_u128(0xd1)),
            project_id: ids::PROJECT_AGY,
            kind_id: ids::KIND_AGY_FEAT,
            title: "Split the parser".to_owned(),
            body: String::new(),
            step: ids::STEP_R2_PRD,
        },
    )
    .await
    .expect("the item draft lands");
    let target = htui_core::store::WorkerStore::requirement(&db.store, ids::REQ_PLT_1)
        .await
        .expect("the read")
        .expect("the demo's W-PLT-1");
    let amend = DraftStore::propose_requirement_draft(
        &db.store,
        StepFence::Unleased,
        NewRequirementDraft {
            id: DraftId::from_uuid(uuid::Uuid::from_u128(0xd2)),
            op: RequirementDraftOp::Amend,
            project_id: target.project_id,
            target_id: Some(target.id),
            base_version: Some(target.version),
            body: Some("A tighter body.".to_owned()),
            rationale: None,
            priority: None,
            why: "Tighten the wording.\nSecond line.".to_owned(),
            parts: Vec::new(),
            step: ids::STEP_R2_PRD,
        },
    )
    .await
    .expect("the requirement draft lands");
    let identity = fixture_identity();
    let run = ran(
        Verb::Waiting,
        project("htui"),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());

    let rows = run.document["rows"].as_array().expect("rows");
    let drafts: Vec<(&str, &str, &str, Option<&str>)> = rows
        .iter()
        .filter(|row| row["reason"] == "draft")
        .map(|row| {
            (
                row["draft"].as_str().expect("a draft row names its draft"),
                row["draft_id"].as_str().expect("and its id"),
                row["text"].as_str().expect("text"),
                row.get("draft_of").map(|of| of.as_str().expect("a string")),
            )
        })
        .collect();
    let (item_ref, item_id) = (
        format!("draft:{}", item_draft.number),
        item_draft.id.to_string(),
    );
    let (amend_ref, amend_id) = (format!("draft:{}", amend.number), amend.id.to_string());
    assert_eq!(
        drafts,
        [
            (
                item_ref.as_str(),
                item_id.as_str(),
                format!("{item_ref} · agy · FEAT · Split the parser").as_str(),
                None
            ),
            (
                amend_ref.as_str(),
                amend_id.as_str(),
                format!("{amend_ref} · @platform · amend W-PLT-1 · Tighten the wording.").as_str(),
                Some("requirement")
            ),
        ],
        "both drafts of the parked step: the item's first, then the requirement's"
    );
    let Outcome::Waiting(body) = &run.answer.outcome else {
        panic!("a waiting answer: {:?}", run.answer);
    };
    assert!(
        body.rows
            .iter()
            .all(|row| row.step_id == Some(ids::STEP_R2_PRD) || row.draft.is_none()),
        "each draft row is on its proposing step"
    );
    db.drop_db().await;
}

/// MOD-154 D7: `htui waiting --json` lists a pending status request as a `status_request` row
/// with `status_request_id` on its proposing step, and other rows carry no `status_request_id`.
#[tokio::test]
async fn waiting_json_lists_a_pending_status_request() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    seed_gate(&db).await;
    let req = DraftStore::propose_status_request(
        &db.store,
        StepFence::Unleased,
        NewStatusRequest {
            id: StatusRequestId::from_uuid(uuid::Uuid::from_u128(0xe1)),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Done),
            reason: "all checks\n  passed".to_owned(),
            step: ids::STEP_R2_PRD,
        },
    )
    .await
    .expect("the status request lands");
    let identity = fixture_identity();
    let run = ran(
        Verb::Waiting,
        project("htui"),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());

    let rows = run.document["rows"].as_array().expect("rows");
    let sr: Vec<(&str, &str, &str, &str)> = rows
        .iter()
        .filter(|row| row["reason"] == "status_request")
        .map(|row| {
            (
                row["status_request_id"]
                    .as_str()
                    .expect("a status_request row names its id"),
                row["step"].as_str().expect("step"),
                row["text"].as_str().expect("text"),
                row["since"].as_str().expect("since"),
            )
        })
        .collect();
    let expected_id = req.id.to_string();
    let expected_since = rfc3339(req.created_at);
    assert_eq!(
        sr,
        [(
            expected_id.as_str(),
            "prd 0.1",
            "request closed (done): all checks passed",
            expected_since.as_str(),
        )]
    );
    for other in rows.iter().filter(|row| row["reason"] != "status_request") {
        assert!(
            other.get("status_request_id").is_none(),
            "non-status-request row carries status_request_id: {other}"
        );
    }
    db.drop_db().await;
}

/// A `WS` item minted on Platform's scope row and parked at its first gate: the store writes a
/// run and step, then `seed_gate`'s raw park. Answers the item's key.
async fn park_a_workspace_gate(db: &testkit::TestDb) -> String {
    let item = db
        .store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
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
        .expect("a WS item on the scope row");
    let snapshot: GraphSnapshot = serde_json::from_value(
        db.store
            .run(ids::RUN_1)
            .await
            .expect("run")
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_1 carries a snapshot"),
    )
    .expect("RUN_1's snapshot");
    let run = db
        .store
        .create_run(NewRun {
            id: RunId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            item_id: item.id,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: Utc::now(),
            batch_id: None,
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("a run on the WS item");
    let step = db
        .store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run.id,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: htui_core::model::StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("its first step");
    sqlx::query("UPDATE run_step SET status = 'awaiting_approval' WHERE id = $1")
        .bind(step.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("park the step");
    sqlx::query("UPDATE run SET status = 'awaiting_approval' WHERE id = $1")
        .bind(run.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("park the run");
    item.key
}

/// MOD-147 D10, D11 (V5): reading the whole first workspace, `htui waiting` lists the
/// workspace's own items first and qualifies a key whose prefix another project of the answer
/// uses. Platform is renamed to sort first (`workspaces()` orders by name), so it is the
/// default workspace; its members are seeded alike, so `htui`'s keys print `htui:…`.
#[tokio::test]
async fn waiting_lists_the_workspace_items_first_and_qualifies_shared_prefixes() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    sqlx::query("UPDATE workspace SET name = 'A Platform' WHERE id = $1")
        .bind(ids::WORKSPACE_PLATFORM.as_uuid())
        .execute(&db.pool)
        .await
        .expect("Platform sorts first");
    let key = park_a_workspace_gate(&db).await;
    assert_eq!(key, "WS-1");
    let identity = fixture_identity();
    let run = ran(Verb::Waiting, json(), &db.url, Some(&identity), WAIT).await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert_eq!(run.document["workspace"]["slug"], "platform");

    let rows = run.document["rows"].as_array().expect("rows");
    let first = &rows[0];
    assert_eq!(first["item_key"], "WS-1", "{}", run.pretty());
    assert_eq!(first["project"], "@platform");
    assert_eq!(first["qualified_key"], "@platform:WS-1");
    assert_eq!(first["reason"], "gate");
    assert!(first.get("display_key").is_none(), "{}", run.pretty());
    let feat_2 = rows
        .iter()
        .find(|row| row["item_key"] == "FEAT-2")
        .unwrap_or_else(|| panic!("htui FEAT-2 waits: {}", run.pretty()));
    assert_eq!(feat_2["project"], "htui");
    assert_eq!(feat_2["qualified_key"], "htui:FEAT-2");

    let mut out = Vec::new();
    state_cmd::emit(&mut out, &run.answer, false).expect("the human form prints");
    let human = String::from_utf8(out).expect("UTF-8");
    let lines: Vec<&str> = human.lines().collect();
    assert!(lines[0].starts_with("WS-1 "), "{human}");
    assert!(
        lines.iter().any(|line| line.starts_with("htui:FEAT-2 ")),
        "{human}"
    );

    // V5: `--project htui` names one project: no workspace item, and nothing to qualify against.
    let narrowed = ran(
        Verb::Waiting,
        project("htui"),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(narrowed.code(), 0, "{}", narrowed.pretty());
    let rows = narrowed.document["rows"].as_array().expect("rows");
    assert!(
        rows.iter().any(|row| row["item_key"] == "FEAT-2"),
        "htui's FEAT-2 still waits: {}",
        narrowed.pretty()
    );
    assert!(
        rows.iter().all(|row| row["project"] == "htui"),
        "{}",
        narrowed.pretty()
    );
    db.drop_db().await;
}

#[tokio::test]
async fn cwd_scopes_to_the_registered_checkout() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let checkout = tempfile::tempdir().expect("a checkout");
    let sibling = tempfile::tempdir().expect("a sibling");
    let inside = checkout.path().join("a").join("b");
    std::fs::create_dir_all(&inside).expect("mkdir");
    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "mod-92-cwd".into(),
            remote_url: None,
            default_branch: Some("main".into()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a repo");
    let canonical = std::fs::canonicalize(checkout.path()).expect("canonical");
    db.store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo.id,
            box_id: ids::BOX,
            local_path: canonical.display().to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's checkout");
    let identity = fixture_identity();

    let run = ran(
        Verb::Status,
        cwd(inside.clone()),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    let slugs: Vec<_> = run.document["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .map(|p| p["slug"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(slugs, ["htui"]);

    let elsewhere = ran(
        Verb::Waiting,
        cwd(sibling.path().to_path_buf()),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(elsewhere.code(), 2, "{}", elsewhere.pretty());
    assert_eq!(elsewhere.document["store"], "refused");
    assert_eq!(elsewhere.error_code(), "cwd_unmatched");

    let no_box = ran(Verb::Status, cwd(inside), &db.url, None, WAIT).await;
    assert_eq!(no_box.code(), 2, "{}", no_box.pretty());
    assert_eq!(no_box.error_code(), "no_box");

    let missing = ran(
        Verb::Status,
        cwd(checkout.path().join("not-there")),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(missing.code(), 2, "{}", missing.pretty());
    assert_eq!(missing.error_code(), "cwd_unresolved");
    db.drop_db().await;
}

/// MOD-145 OQ-1: `--cwd` inside this box's folder of a workspace, in no registered checkout, is
/// that workspace's `status`; a checkout inside the folder still wins; outside both is
/// `cwd_unmatched` as before.
#[tokio::test]
async fn cwd_inside_a_workspace_folder_reads_the_workspace() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let folder = tempfile::tempdir().expect("a workspace folder");
    let outside = tempfile::tempdir().expect("somewhere else");
    let notes = folder.path().join("notes").join("deep");
    let checkout = folder.path().join("htui");
    std::fs::create_dir_all(&notes).expect("mkdir");
    std::fs::create_dir_all(checkout.join("src")).expect("mkdir");
    db.store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            box_id: ids::BOX,
            folder_path: std::fs::canonicalize(folder.path())
                .expect("canonical")
                .display()
                .to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's folder of graphics");
    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "mod-145-cwd".into(),
            remote_url: None,
            default_branch: Some("main".into()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a repo");
    db.store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo.id,
            box_id: ids::BOX,
            local_path: std::fs::canonicalize(&checkout)
                .expect("canonical")
                .display()
                .to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's checkout");
    let identity = fixture_identity();
    let slugs = |run: &Ran| -> (String, Vec<String>) {
        (
            run.document["workspace"]["slug"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            run.document["projects"]
                .as_array()
                .expect("projects")
                .iter()
                .map(|p| p["slug"].as_str().unwrap_or_default().to_owned())
                .collect(),
        )
    };

    let in_folder = ran(Verb::Status, cwd(notes), &db.url, Some(&identity), WAIT).await;
    assert_eq!(in_folder.code(), 0, "{}", in_folder.pretty());
    assert_eq!(
        slugs(&in_folder),
        ("graphics".to_owned(), vec!["vulkan-tutorials".to_owned()]),
        "the workspace's status: {}",
        in_folder.pretty()
    );

    let in_checkout = ran(
        Verb::Status,
        cwd(checkout.join("src")),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(in_checkout.code(), 0, "{}", in_checkout.pretty());
    assert_eq!(
        slugs(&in_checkout).1,
        vec!["htui".to_owned()],
        "the checkout inside the folder wins"
    );

    let elsewhere = ran(
        Verb::Status,
        cwd(outside.path().to_path_buf()),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(elsewhere.code(), 2, "{}", elsewhere.pretty());
    assert_eq!(elsewhere.error_code(), "cwd_unmatched");
    // Review A-L1: the sentence names both things `--cwd` looks for.
    let message = elsewhere.message();
    assert!(
        message
            .ends_with("is in no repository registered on this box and no workspace folder on it"),
        "{message}"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn an_unknown_project_is_refused() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let identity = fixture_identity();
    let run = ran(
        Verb::Waiting,
        project("nope"),
        &db.url,
        Some(&identity),
        WAIT,
    )
    .await;
    assert_eq!(run.code(), 2);
    assert_eq!(run.document["store"], "refused");
    assert_eq!(run.error_code(), "unknown_project");
    assert!(
        matches!(run.exit, Err(StateExit::Refused(_))),
        "{:?}",
        run.exit
    );
    insta::assert_snapshot!("unknown_project", run.pretty());
    db.drop_db().await;
}

/// Needs no database: never skips.
#[tokio::test]
async fn an_unreachable_store_is_offline() {
    let timeout = Duration::from_secs(2);
    for verb in [Verb::Status, Verb::Waiting] {
        let run = ran(verb, json(), UNREACHABLE, None, timeout).await;
        assert_eq!(run.code(), 3, "{}", run.pretty());
        assert_eq!(run.document["store"], "offline");
        assert_eq!(run.error_code(), "unreachable");
        assert!(
            matches!(run.exit, Err(StateExit::Offline(_))),
            "{:?}",
            run.exit
        );
        if verb == Verb::Status {
            insta::with_settings!({ filters => vec![MESSAGE] }, {
                insta::assert_snapshot!("offline", run.pretty());
            });
        }
    }
}

#[tokio::test]
async fn a_pending_schema_is_refused() {
    let Some(db) = testkit::bare_db().await else {
        return;
    };
    let run = ran(Verb::Status, json(), &db.url, None, WAIT).await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.document["store"], "refused");
    assert_eq!(run.error_code(), "migrations_pending");
    db.drop_db().await;
}

/// Row counts and the newest stamps of every table a write would touch.
async fn footprint(db: &testkit::TestDb) -> Vec<(String, i64, Option<String>)> {
    let mut rows = Vec::new();
    for (table, stamp) in [
        ("box", "GREATEST(MAX(updated_at), MAX(last_seen_at))"),
        ("app_user", "MAX(updated_at)"),
        ("item", "MAX(updated_at)"),
        ("run", "MAX(updated_at)"),
        ("run_step", "MAX(updated_at)"),
        ("app_setting", "MAX(updated_at)"),
    ] {
        let sql = format!("SELECT COUNT(*)::bigint, ({stamp})::text FROM {table}");
        let (count, newest): (i64, Option<String>) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_one(&db.pool)
            .await
            .expect("a footprint read");
        rows.push((table.to_owned(), count, newest));
    }
    rows
}

#[tokio::test]
async fn the_verbs_write_nothing() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let before = footprint(&db).await;
    let identity = unregistered_identity();
    let status = ran(Verb::Status, json(), &db.url, Some(&identity), WAIT).await;
    assert_eq!(status.code(), 0, "{}", status.pretty());
    let waiting = ran(Verb::Waiting, json(), &db.url, Some(&identity), WAIT).await;
    assert_eq!(waiting.code(), 0, "{}", waiting.pretty());
    assert_eq!(footprint(&db).await, before);
    db.drop_db().await;
}

#[tokio::test]
async fn the_read_only_session_is_what_answers() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let identity = unregistered_identity();
    let run = ran(Verb::Status, json(), &db.url, Some(&identity), WAIT).await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    // `connect_headless` would have registered this box; the read-only session reports it as
    // unregistered, under this machine's hostname, and leaves no row.
    assert_eq!(run.document["box"]["registered"], false);
    assert_eq!(run.document["box"]["hostname"], "HTUI-TEST");
    let (rows,): (i64,) = sqlx::query_as("SELECT COUNT(*)::bigint FROM box WHERE id = $1")
        .bind(identity.box_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("a count");
    assert_eq!(rows, 0);
    insta::with_settings!({ filters => vec![UUID] }, {
        insta::assert_snapshot!("status_unregistered_box", run.pretty());
    });
    db.drop_db().await;
}

// --- `--search-items` (review R1 M4) ---

/// Nothing listens on port 1: a Qdrant that does not answer.
const QDRANT_DOWN: &str = "http://127.0.0.1:1";

fn search_options(query: &str) -> SearchOptions {
    SearchOptions {
        query: query.into(),
        project: None,
        decisions: false,
        limit: concepts::DEFAULT_LIMIT,
        cwd: None,
        json: true,
    }
}

/// A model loader that counts its calls and hands out `HashEmbedder`.
#[derive(Clone, Default)]
struct Loads(Arc<AtomicUsize>);

impl Loads {
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }

    fn loader(&self) -> impl FnOnce() -> std::future::Ready<anyhow::Result<HashEmbedder>> + use<> {
        let loads = Arc::clone(&self.0);
        move || {
            loads.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(HashEmbedder::new(DENSE_DIM)))
        }
    }
}

/// `search_answer_with`, then `emit --json` into a buffer: what `search_items` writes to stdout.
/// The keyring holds no Qdrant API key.
async fn searched(
    env: &QdrantEnv,
    prefix: &str,
    dsn: &str,
    identity: Option<&Identity>,
    options: &SearchOptions,
    loads: &Loads,
) -> Ran {
    let ctx = SearchContext {
        env,
        keyring_key: || Ok(None),
        prefix,
        dsn,
        identity,
        connect_timeout: WAIT,
    };
    let answer = concepts::search_answer_with(&ctx, options, loads.loader()).await;
    let mut out = Vec::new();
    let exit = state_cmd::emit(&mut out, &answer, true);
    let text = String::from_utf8(out).expect("UTF-8");
    assert_eq!(text.matches('\n').count(), 1, "one line: {text}");
    let document = serde_json::from_str(&text).expect("one JSON document");
    assert_eq!(document, state_cmd::document(&answer));
    Ran {
        answer,
        exit,
        document,
    }
}

/// `HTUI_QDRANT_URL` set to `url` for this search, no key: the test's literal, never the process's
/// (blueprint P-13).
fn qdrant(url: &str) -> QdrantEnv {
    QdrantEnv::new(Some(url.to_owned()), None)
}

/// The `qdrant_url` row the test sets.
fn qdrant_url(url: &str) -> QdrantUrl {
    QdrantUrl::parse(url).expect("a valid URL")
}

/// The test Qdrant's settings, for the cases that build or inspect a collection directly.
fn settings(url: &str) -> QdrantSettings {
    QdrantSettings::new(qdrant_url(url), None)
}

/// The test Qdrant's URL and this case's turn at it (TOOL-16: the live Qdrant cases of one binary
/// run one at a time), or the skip line. Bind the turn to a named variable so it lives to the end.
async fn test_qdrant() -> Option<(testkit::QdrantTurn, String)> {
    let Ok(url) = std::env::var("HTUI_TEST_QDRANT_URL") else {
        eprintln!("skipped: HTUI_TEST_QDRANT_URL not set");
        return None;
    };
    Some((testkit::qdrant_turn().await, url))
}

/// A prefix no other case's collections carry.
fn fresh_prefix() -> String {
    format!("htui_test_{}_", uuid::Uuid::now_v7().simple())
}

/// MOD-158 D8: no override and no `qdrant_url` row is `no_qdrant_url`, a refusal (exit 2), read
/// after the connect, before the scope and the model.
#[tokio::test]
async fn a_search_without_a_qdrant_url_is_refused() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let loads = Loads::default();
    let run = searched(
        &QdrantEnv::default(),
        "c",
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.document["store"], "refused");
    assert_eq!(run.error_code(), "no_qdrant_url");
    let message = run.message();
    assert!(message.starts_with(UNAVAILABLE), "{message}");
    assert!(message.contains("htui --set-qdrant-url"), "{message}");
    assert_eq!(loads.count(), 0);
    db.drop_db().await;
}

/// Needs no database: never skips. MOD-158 D8: the URL is a row in the database, so a Postgres
/// that does not answer is said first (`unreachable`, exit 3), not "no URL".
#[tokio::test]
async fn postgres_unreachable_comes_before_no_url() {
    let loads = Loads::default();
    let run = searched(
        &QdrantEnv::default(),
        "c",
        UNREACHABLE,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 3, "{}", run.pretty());
    assert_eq!(run.error_code(), "unreachable");
    assert_eq!(loads.count(), 0);
}

/// MOD-158 D8: with no override, the search reads the `qdrant_url` row: here a Qdrant that does
/// not answer, so the index is `qdrant_unreachable`.
#[tokio::test]
async fn a_search_reads_the_url_row() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    db.store
        .set_qdrant_url(&qdrant_url(QDRANT_DOWN), None)
        .await
        .expect("set the row");
    let loads = Loads::default();
    let run = searched(
        &QdrantEnv::default(),
        "c",
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 3, "{}", run.pretty());
    assert_eq!(run.document["store"], "online");
    assert_eq!(run.error_code(), "qdrant_unreachable");
    let message = run.message();
    assert!(
        message.starts_with(&format!("{UNAVAILABLE}cannot reach Qdrant: ")),
        "{message}"
    );
    db.drop_db().await;
}

/// MOD-158 D3: `HTUI_QDRANT_URL` wins over the row. The row names a Qdrant that does not answer;
/// the override names the test Qdrant, where the throwaway collection does not exist: `empty`.
#[tokio::test]
async fn live_qdrant_the_env_url_wins_over_the_row() {
    let Some((_turn, url)) = test_qdrant().await else {
        return;
    };
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    db.store
        .set_qdrant_url(&qdrant_url(QDRANT_DOWN), None)
        .await
        .expect("set the row");
    let loads = Loads::default();
    let run = searched(
        &qdrant(&url),
        &fresh_prefix(),
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert_eq!(run.document["index"], "empty");
    db.drop_db().await;
}

/// MOD-158 D1, P-3: a malformed row is `qdrant_url_unusable` naming the key, never "no URL"; an
/// invalid override is `qdrant_url_unusable` naming the variable.
#[tokio::test]
async fn a_malformed_row_is_qdrant_url_unusable() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    // Unchecked on purpose: a `query!` here would need an offline entry of its own.
    sqlx::query("INSERT INTO app_setting (key, value) VALUES ('qdrant_url', '42'::jsonb)")
        .execute(db.store.pool())
        .await
        .expect("plant a malformed qdrant_url row");
    let loads = Loads::default();
    let run = searched(
        &QdrantEnv::default(),
        "c",
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.error_code(), "qdrant_url_unusable");
    let message = run.message();
    assert!(message.starts_with(UNAVAILABLE), "{message}");
    assert!(message.contains("`qdrant_url`"), "{message}");

    let run = searched(
        &QdrantEnv::new(Some("localhost:6334".to_owned()), None),
        "c",
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.error_code(), "qdrant_url_unusable");
    let message = run.message();
    assert!(
        message.starts_with(&format!("{UNAVAILABLE}HTUI_QDRANT_URL ")),
        "{message}"
    );
    assert_eq!(loads.count(), 0);
    db.drop_db().await;
}

/// Qdrant down: Postgres answered (`store` online), the index is `offline`/3, and the model was
/// never loaded (review R1 M3).
#[tokio::test]
async fn a_search_with_qdrant_down_is_offline_and_loads_no_model() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let loads = Loads::default();
    let run = searched(
        &qdrant(QDRANT_DOWN),
        "c",
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 3, "{}", run.pretty());
    assert_eq!(run.document["store"], "online");
    assert_eq!(run.document["index"], "offline");
    assert_eq!(run.error_code(), "qdrant_unreachable");
    let message = run.message();
    assert!(
        message.starts_with(&format!("{UNAVAILABLE}cannot reach Qdrant: ")),
        "{message}"
    );
    assert!(
        matches!(run.exit, Err(StateExit::Offline(_))),
        "{:?}",
        run.exit
    );
    assert_eq!(
        loads.count(),
        0,
        "no model for a Qdrant that does not answer"
    );
    db.drop_db().await;
}

/// The scope refusals come before Qdrant and the model: an unknown `--project`, and a `--cwd`
/// in no registered checkout.
#[tokio::test]
async fn a_search_scope_refusal_comes_before_the_index() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let loads = Loads::default();
    let unknown = SearchOptions {
        project: Some("nope".into()),
        ..search_options("anything")
    };
    let run = searched(&qdrant(QDRANT_DOWN), "c", &db.url, None, &unknown, &loads).await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.document["store"], "refused");
    assert_eq!(run.error_code(), "unknown_project");

    let elsewhere = tempfile::tempdir().expect("a directory");
    let unmatched = SearchOptions {
        cwd: Some(elsewhere.path().to_path_buf()),
        ..search_options("anything")
    };
    let identity = fixture_identity();
    let run = searched(
        &qdrant(QDRANT_DOWN),
        "c",
        &db.url,
        Some(&identity),
        &unmatched,
        &loads,
    )
    .await;
    assert_eq!(run.code(), 2, "{}", run.pretty());
    assert_eq!(run.error_code(), "cwd_unmatched");
    assert_eq!(loads.count(), 0);
    db.drop_db().await;
}

/// No collection: `empty`/0 with `hits: []`, nothing created, and no model loaded (review R1 M3).
#[tokio::test]
async fn live_qdrant_a_search_without_a_collection_is_empty_and_loads_no_model() {
    let Some((_turn, url)) = test_qdrant().await else {
        return;
    };
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let loads = Loads::default();
    let prefix = fresh_prefix();
    let run = searched(
        &qdrant(&url),
        &prefix,
        &db.url,
        None,
        &search_options("closed items"),
        &loads,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert_eq!(run.document["index"], "empty");
    assert_eq!(run.document["hits"], serde_json::json!([]));
    assert_eq!(run.message(), "", "empty is no failure: {}", run.pretty());
    assert_eq!(loads.count(), 0, "no model for a missing index");
    assert!(
        run.document.get("unavailable").is_none(),
        "every collection missing is the empty index, naming nobody: {}",
        run.pretty()
    );
    for collection in [
        IndexedCollection::Global,
        IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM),
    ] {
        let exists = QdrantStore::open_existing_to(
            &settings(&url),
            HashEmbedder::new(DENSE_DIM),
            &format!("{prefix}{collection}"),
        )
        .await
        .expect("Qdrant answers")
        .is_some();
        assert!(!exists, "the search created no collection: {collection}");
    }
    db.drop_db().await;
}

/// Over an index of the demo: the model loads once, `--project` and `--cwd` narrow the search to
/// one project, and a model that fails, at load or on the query, is `model_unavailable`/1.
#[tokio::test]
async fn live_qdrant_a_search_over_an_index_answers_in_scope() {
    let Some((_turn, url)) = test_qdrant().await else {
        return;
    };
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let prefix = fresh_prefix();
    let workspaces = db.store.workspaces().await.expect("workspaces");
    // MOD-159 M1 D1: each workspace's scope in its own collection, as the index job writes them.
    let mut collections = Vec::new();
    for ws in &workspaces {
        let scope = workspace_search_scope(&db.store, &Scope::from_workspace(ws)).await;
        let name = format!("{prefix}{}", IndexedCollection::Workspace(ws.workspace_id));
        let index =
            testkit::qdrant_connect_to(&settings(&url), HashEmbedder::new(DENSE_DIM), &name)
                .await
                .expect("Qdrant answers");
        Indexer::sync(&db.store, &scope, &index, &Unguarded)
            .await
            .expect("index the workspace");
        collections.push((ws.slug.clone(), ws.workspace_id, index));
    }
    let keys_of = |project| {
        let workspace_id = workspaces
            .iter()
            .find(|ws| ws.projects.iter().any(|p| p.project_id == project))
            .expect("a workspace lists the project")
            .workspace_id;
        let store = &db.store;
        async move {
            store
                .items(
                    &Scope {
                        workspace_id,
                        project_ids: vec![project],
                    },
                    &ItemFilter::default(),
                )
                .await
                .expect("items")
                .into_iter()
                .map(|item| item.key)
                .collect::<Vec<_>>()
        }
    };
    // Keys are per project: one only htui holds, so agy's scope cannot find it.
    let agy_keys = keys_of(ids::PROJECT_AGY).await;
    let key = keys_of(ids::PROJECT_HTUI)
        .await
        .into_iter()
        .find(|key| !agy_keys.contains(key))
        .expect("a key only htui holds");
    let keys = |run: &Ran| -> Vec<String> {
        run.document["hits"]
            .as_array()
            .map(|hits| {
                hits.iter()
                    .map(|hit| hit["key"].as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let env = qdrant(&url);
    let loads = Loads::default();

    let everywhere = searched(&env, &prefix, &db.url, None, &search_options(&key), &loads).await;
    assert_eq!(everywhere.code(), 0, "{}", everywhere.pretty());
    assert_eq!(everywhere.document["index"], "online");
    assert!(keys(&everywhere).contains(&key), "{}", everywhere.pretty());
    assert!(
        everywhere.document.get("unavailable").is_none(),
        "every workspace's collection answered: {}",
        everywhere.pretty()
    );
    assert_eq!(
        loads.count(),
        1,
        "one load per search, however many collections"
    );

    let htui = SearchOptions {
        project: Some("htui".into()),
        ..search_options(&key)
    };
    let run = searched(&env, &prefix, &db.url, None, &htui, &loads).await;
    assert!(keys(&run).contains(&key), "{}", run.pretty());
    let agy = SearchOptions {
        project: Some("agy".into()),
        ..search_options(&key)
    };
    let run = searched(&env, &prefix, &db.url, None, &agy, &loads).await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert!(!keys(&run).contains(&key), "agy's scope: {}", run.pretty());

    // `--cwd` inside htui's checkout on this box is `--project htui`.
    let checkout = tempfile::tempdir().expect("a checkout");
    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "r1-search-cwd".into(),
            remote_url: None,
            default_branch: Some("main".into()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a repo");
    db.store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo.id,
            box_id: ids::BOX,
            local_path: std::fs::canonicalize(checkout.path())
                .expect("canonical")
                .display()
                .to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's checkout");
    let identity = fixture_identity();
    let in_checkout = SearchOptions {
        cwd: Some(checkout.path().to_path_buf()),
        ..search_options(&key)
    };
    let run = searched(
        &env,
        &prefix,
        &db.url,
        Some(&identity),
        &in_checkout,
        &loads,
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert!(keys(&run).contains(&key), "{}", run.pretty());

    // D9: a workspace whose collection is gone is named; the others still answer.
    let (gone, _, dropped) = collections
        .iter()
        .find(|(_, workspace, _)| *workspace != ids::WORKSPACE_PLATFORM)
        .expect("the demo has a second workspace");
    dropped
        .drop_collection()
        .await
        .expect("drop one workspace's");
    let run = searched(&env, &prefix, &db.url, None, &search_options(&key), &loads).await;
    assert_eq!(run.code(), 0, "{}", run.pretty());
    assert_eq!(run.document["index"], "online");
    assert!(keys(&run).contains(&key), "{}", run.pretty());
    assert_eq!(
        run.document["unavailable"],
        serde_json::json!([gone]),
        "{}",
        run.pretty()
    );

    // A model that cannot load, and one that fails on the query: the model's failure, not Qdrant's.
    let ctx = SearchContext {
        env: &env,
        keyring_key: || Ok(None),
        prefix: &prefix,
        dsn: &db.url,
        identity: None,
        connect_timeout: WAIT,
    };
    let no_model = concepts::search_answer_with(&ctx, &search_options(&key), || {
        std::future::ready(Err::<HashEmbedder, _>(anyhow::anyhow!("no model here")))
    })
    .await;
    let broken = concepts::search_answer_with(&ctx, &search_options(&key), || {
        std::future::ready(Ok(Broken))
    })
    .await;
    for (slug, _, index) in &collections {
        if slug != gone {
            index.drop_collection().await.expect("drop");
        }
    }
    for answer in [no_model, broken] {
        assert_eq!(answer.exit_code(), 1, "{answer:?}");
        let document = state_cmd::document(&answer);
        assert_eq!(document["store"], "online");
        assert_eq!(document["index"], "error");
        assert_eq!(document["error"]["code"], "model_unavailable", "{document}");
        let message = document["error"]["message"].as_str().unwrap_or_default();
        assert!(message.starts_with(UNAVAILABLE), "{message}");
    }
    db.drop_db().await;
}

/// `HashEmbedder`'s identity and width, and an error for every query.
#[derive(Debug, Clone)]
struct Broken;

impl htui_store::embed::DenseEmbedder for Broken {
    fn dim(&self) -> usize {
        DENSE_DIM
    }

    fn identity(&self) -> htui_store::embed::EmbedderIdentity {
        htui_store::embed::EmbedderIdentity::hash(DENSE_DIM)
    }

    async fn embed(&self, _: Vec<String>) -> Result<Vec<Vec<f32>>, htui_core::store::StoreError> {
        Err(htui_core::store::StoreError::Backend(
            "the model's session failed".into(),
        ))
    }
}
