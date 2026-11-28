//! Tests of `reads`.
#![cfg(all(test, feature = "test-support"))]

use chrono::TimeDelta;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::fixtures::{demo_at, demo_data, ids};
use crate::model::link::{DocumentRef, ProposeDocumentLink, ProposeLink};
use crate::model::{
    AcceptDraft, Claim, DocumentId, Draft, DraftId, GraphSnapshot, NewDocument, NewDraft, NewItem,
    NewNote, NewRun, NewRunStep, NewStatusRequest, NoteId, ProjectId, RunId, StatusRequestId,
    StepRole, WorkspaceId, WorkspaceProject,
};
use crate::scrub::{MinimalScrubber, REDACTED};
use crate::store::{MemStore, StepFence, WriteStore};

async fn reach(store: &MemStore, home: ProjectId, ws: Option<WorkspaceId>) -> ReadReach {
    WorkerStore::read_reach(store, home, ws)
        .await
        .expect("a fixture project")
}

fn query(limit: u8) -> ItemQuery {
    ItemQuery {
        text: None,
        statuses: None,
        project: None,
        limit,
        cursor: None,
    }
}

fn new_item(project_id: ProjectId, kind_id: crate::model::ItemKindId, body: &str) -> NewItem {
    NewItem {
        id: ItemId::new(),
        project_id,
        kind_id,
        title: "a read fixture".to_owned(),
        body: body.to_owned(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

fn new_note(item: ItemId, body: String, minute: i64) -> NewNote {
    NewNote {
        id: NoteId::new(),
        item_id: item,
        body,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        via_step_id: None,
        created_at: demo_at(5, 0) + TimeDelta::minutes(minute),
    }
}

/// A hand-written document of `kind` on `item`, titled `title`.
fn new_document(item: ItemId, kind: &str, title: &str) -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: item,
        kind: kind.to_owned(),
        title: title.to_owned(),
        body: format!("# {kind}\n"),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: demo_at(5, 0),
    }
}

/// A run of `item` (an `htui` item with no live run) claimed by a fresh owner, with `steps`
/// `implement` steps by `claude`: the steps and the fence that writes them.
pub(super) async fn leased_steps(
    store: &MemStore,
    item: ItemId,
    steps: i32,
) -> (Vec<StepId>, StepFence) {
    let owner = Uuid::now_v7();
    let snapshot: GraphSnapshot = serde_json::from_value(
        demo_data().runs[0]
            .graph_snapshot
            .clone()
            .expect("the fixture run carries a snapshot"),
    )
    .expect("the fixture snapshot decodes");
    let run = RunId::new();
    WriteStore::create_run(
        store,
        NewRun {
            workspace_id: None,
            id: run,
            project_id: ids::PROJECT_HTUI,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: Utc::now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        },
    )
    .await
    .expect("the run is created");
    assert_eq!(
        WriteStore::claim_run(
            store,
            run,
            ids::BOX,
            owner,
            Utc::now(),
            TimeDelta::minutes(5)
        )
        .await
        .expect("the claim is answered"),
        Claim::Admitted
    );
    let mut ids = Vec::new();
    for position in 0..steps {
        let step = WriteStore::create_step(
            store,
            NewRunStep {
                id: StepId::new(),
                run_id: run,
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            },
        )
        .await
        .expect("the step is created");
        ids.push(step.id);
    }
    (ids, StepFence::Lease(owner))
}

fn whole(read: ItemRead) -> ItemView {
    match read {
        ItemRead::Whole(view) => *view,
        other => panic!("expected the whole item, got {other:?}"),
    }
}

fn refused_text(result: Result<impl core::fmt::Debug, ReadRefusal>) -> String {
    match result {
        Err(refusal) => refusal.to_string(),
        Ok(answer) => panic!("expected a refusal, got {answer:?}"),
    }
}

#[tokio::test]
async fn resolve_key_reads_bare_qualified_and_scope_row_keys_in_reach() {
    let store = MemStore::demo();
    let ws = WriteStore::mint_item(
        &store,
        new_item(ids::PROJECT_SCOPE_PLATFORM, ids::KIND_SCOPE_PLATFORM_WS, ""),
    )
    .await
    .expect("a WS item");
    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    for (key, expected) in [
        ("FEAT-1", ids::HTUI_FEAT_1),
        ("htui:FEAT-1", ids::HTUI_FEAT_1),
        ("agy:FEAT-1", ids::AGY_FEAT_1),
        ("@platform:WS-1", ws.id),
    ] {
        let item = resolve_key(&store, &reach, key)
            .await
            .unwrap_or_else(|refusal| panic!("`{key}`: {refusal}"));
        assert_eq!(item.id, expected, "`{key}`");
    }
}

#[tokio::test]
async fn resolve_key_refuses_missing_and_out_of_reach_alike() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    for key in ["vulkan-tutorials:FEAT-1", "NOPE-9"] {
        let refusal = resolve_key(&store, &reach, key).await.expect_err(key);
        assert!(
            matches!(&refusal, ReadRefusal::OutOfScope(text)
                if *text == format!("{key} is not an item of this workspace")),
            "`{key}`: {refusal:?}"
        );
        assert_eq!(
            refusal.to_string(),
            format!("out of scope: {key} is not an item of this workspace")
        );
    }
}

#[tokio::test]
async fn item_query_lists_the_reach_in_store_order_and_pages() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_AGY, None).await;
    let all = item_query(&store, &reach, &query(ITEM_QUERY_LIMIT_MAX))
        .await
        .expect("every item");
    let keys: Vec<&str> = all.items.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "ANA-1",
            "FEAT-1",
            "FIX-1",
            "htui:ANA-1",
            "htui:ANA-2",
            "htui:CLEAN-1",
            "htui:FEAT-1",
            "htui:FEAT-2",
            "htui:FEAT-3",
            "htui:FIX-1",
            "htui:TOOL-1",
        ],
        "agy first, then the platform scope row (no items), then htui; no vulkan"
    );
    assert_eq!(all.total, keys.len());
    assert_eq!(all.next_cursor, None);
    assert!(
        all.items
            .iter()
            .all(|row| row.project == "agy" || row.project == "htui")
    );

    let first = item_query(&store, &reach, &query(2)).await.expect("page 1");
    assert_eq!(first.items, all.items[..2]);
    assert_eq!(first.total, all.total);
    assert_eq!(first.next_cursor.as_deref(), Some("q:2"));
    let mut rest = Vec::new();
    let mut cursor = first.next_cursor;
    while let Some(at) = cursor {
        let page = item_query(
            &store,
            &reach,
            &ItemQuery {
                cursor: Some(at),
                ..query(4)
            },
        )
        .await
        .expect("a later page");
        assert_eq!(page.total, all.total);
        rest.extend(page.items);
        cursor = page.next_cursor;
    }
    assert_eq!(rest, all.items[2..]);
}

#[tokio::test]
async fn item_query_text_matches_body_only_words() {
    let store = MemStore::demo();
    let minted = WriteStore::mint_item(
        &store,
        new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "the body says Quixotic_50% once",
        ),
    )
    .await
    .expect("an item");
    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    for text in ["quixotic_50%", "  QUIXOTIC  "] {
        let page = item_query(
            &store,
            &reach,
            &ItemQuery {
                text: Some(text.to_owned()),
                ..query(ITEM_QUERY_LIMIT_DEFAULT)
            },
        )
        .await
        .expect(text);
        let keys: Vec<&str> = page.items.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, [minted.key.as_str()], "`{text}`");
        assert_eq!(page.total, 1);
    }
}

#[tokio::test]
async fn item_query_narrows_to_a_project_slug_and_refuses_one_out_of_reach() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    let page = item_query(
        &store,
        &reach,
        &ItemQuery {
            project: Some("agy".to_owned()),
            statuses: Some(vec![Status::Open, Status::Blocked]),
            ..query(ITEM_QUERY_LIMIT_DEFAULT)
        },
    )
    .await
    .expect("agy is in reach");
    assert!(!page.items.is_empty());
    assert!(page.items.iter().all(|row| row.project == "agy"
        && row.key.starts_with("agy:")
        && row.state != ItemState::Closed));

    let refusal = item_query(
        &store,
        &reach,
        &ItemQuery {
            project: Some("vulkan-tutorials".to_owned()),
            ..query(ITEM_QUERY_LIMIT_DEFAULT)
        },
    )
    .await;
    assert_eq!(
        refused_text(refusal),
        "out of scope: project vulkan-tutorials is not in this workspace"
    );
}

#[tokio::test]
async fn item_query_refuses_blank_text_bad_limit_and_a_foreign_cursor() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let blank = ItemQuery {
        text: Some("  ".to_owned()),
        ..query(ITEM_QUERY_LIMIT_DEFAULT)
    };
    assert_eq!(
        refused_text(item_query(&store, &reach, &blank).await),
        "invalid arguments: text is empty"
    );
    for text in ["a\0b", "\0"] {
        let nul = ItemQuery {
            text: Some(text.to_owned()),
            ..query(ITEM_QUERY_LIMIT_DEFAULT)
        };
        assert_eq!(
            refused_text(item_query(&store, &reach, &nul).await),
            "invalid arguments: text may not contain NUL",
            "{text:?}: refused before either store is asked (Postgres fails it, `22021`)"
        );
    }
    for limit in [0, ITEM_QUERY_LIMIT_MAX + 1] {
        assert_eq!(
            refused_text(item_query(&store, &reach, &query(limit)).await),
            "invalid arguments: limit is 1 to 50"
        );
    }
    for cursor in ["notes:1", "q:", "q:x", "q:-1", "2"] {
        let foreign = ItemQuery {
            cursor: Some(cursor.to_owned()),
            ..query(ITEM_QUERY_LIMIT_DEFAULT)
        };
        assert_eq!(
            refused_text(item_query(&store, &reach, &foreign).await),
            "invalid arguments: unknown cursor",
            "`{cursor}`"
        );
    }
}

#[tokio::test]
async fn item_read_marks_links_both_ways_and_stubs_the_out_of_reach_end() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_AGY, None).await;
    let fix = whole(
        item_read(&store, &reach, ids::AGY_FIX_1, None)
            .await
            .expect("agy FIX-1"),
    );
    assert_eq!((fix.key.as_str(), fix.project.as_str()), ("FIX-1", "agy"));
    let vulkan = WorkerStore::item(&store, ids::VULKAN_FEAT_1)
        .await
        .expect("a read")
        .expect("vulkan FEAT-1");
    let graph = WorkerStore::links(&store, ids::AGY_FIX_1, 1)
        .await
        .expect("links");
    let vulkan_state = graph.node(ids::VULKAN_FEAT_1).expect("a node").state();
    let stub = stub_line("vulkan-tutorials:FEAT-1", &vulkan.title, vulkan_state);
    let ana = graph.node(ids::AGY_ANA_1).expect("a node");
    assert!(fix.links.contains(&LinkView::InReach {
        direction: Direction::Out,
        kind: LinkKind::BlockedBy,
        key: "ANA-1".to_owned(),
        title: one_line_title(&ana.title),
        state: ana.state(),
    }));
    assert!(fix.links.contains(&LinkView::Stub {
        direction: Direction::Out,
        kind: LinkKind::Origin,
        stub,
    }));
    assert!(fix.links.iter().any(|link| matches!(link,
        LinkView::InReach { direction: Direction::Out, kind: LinkKind::Origin, key, .. }
            if key == "htui:TOOL-1")));
    assert_eq!(fix.links.len(), 3, "{:?}", fix.links);
    let json = serde_json::to_value(&fix.links).expect("json");
    assert!(json.as_array().expect("an array").iter().any(|link| link
        == &json!({"direction": "out", "kind": "origin", "stub": stub_line(
            "vulkan-tutorials:FEAT-1", &vulkan.title, vulkan_state)})));

    let reach = self::reach(&store, ids::PROJECT_HTUI, None).await;
    let feat = whole(
        item_read(&store, &reach, ids::HTUI_FEAT_1, None)
            .await
            .expect("htui FEAT-1"),
    );
    let ins: Vec<(LinkKind, &str)> = feat
        .links
        .iter()
        .filter_map(|link| match link {
            LinkView::InReach {
                direction: Direction::In,
                kind,
                key,
                ..
            } => Some((*kind, key.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        ins,
        [
            (LinkKind::BlockedBy, "FEAT-2"),
            (LinkKind::Relates, "FEAT-3")
        ],
        "live in-edges only: TOOL-1's is a tombstone"
    );
    let feat_graph = WorkerStore::links(&store, ids::HTUI_FEAT_1, 1)
        .await
        .expect("links");
    let ana = feat_graph.node(ids::HTUI_ANA_1).expect("a node");
    assert!(feat.links.contains(&LinkView::InReach {
        direction: Direction::Out,
        kind: LinkKind::Origin,
        key: "ANA-1".to_owned(),
        title: one_line_title(&ana.title),
        state: ana.state(),
    }));
    assert_eq!(feat.links.len(), 3, "{:?}", feat.links);
    assert!(
        feat.links.iter().all(|link| !matches!(link,
            LinkView::InReach { key, .. } if key == "FEAT-1")),
        "no edge between two other nodes"
    );
}

#[tokio::test]
async fn item_read_marks_note_and_document_authors() {
    let store = MemStore::demo();
    let mut by_step = new_note(ids::HTUI_FEAT_1, "the plan step's note".to_owned(), 0);
    by_step.via_step_id = Some(ids::STEP_PLAN);
    WriteStore::add_step_note(&store, StepFence::Unleased, by_step)
        .await
        .expect("a step note");
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let feat = whole(
        item_read(&store, &reach, ids::HTUI_FEAT_1, None)
            .await
            .expect("htui FEAT-1"),
    );
    let json = serde_json::to_value(&feat).expect("json");
    let notes = json["notes"].as_array().expect("notes");
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0]["body"], "the plan step's note", "newest first");
    assert_eq!(
        notes[0]["author"],
        json!({"by": "agent", "phase": "plan", "attempt": 1, "agent": "claude"})
    );
    assert_eq!(notes[1]["author"], json!({"by": "person"}));
    assert_eq!(notes[2]["author"], json!({"by": "person"}));

    let documents = json["documents"].as_array().expect("documents");
    let kinds: Vec<&str> = documents
        .iter()
        .map(|doc| doc["kind"].as_str().expect("a kind"))
        .collect();
    assert_eq!(kinds, ["plan", "prd"], "kinds by bytes");
    assert_eq!(
        documents[0],
        json!({
            "kind": "plan",
            "latest_version": 2,
            "title": "Plan: TUI scaffold (revised)",
            "versions": 2,
            "author": {"by": "agent", "phase": "plan", "attempt": 1, "agent": "claude"},
        })
    );
    assert_eq!(documents[1]["author"], json!({"by": "person"}));
}

#[tokio::test]
async fn item_read_names_each_step_by_id() {
    let store = MemStore::demo();
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let feat = whole(
        item_read(&store, &reach, ids::HTUI_FEAT_1, None)
            .await
            .expect("htui FEAT-1"),
    );
    let json = serde_json::to_value(&feat).expect("json");
    let plan_steps: Vec<&Value> = json["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .flat_map(|run| run["steps"].as_array().expect("steps"))
        .filter(|step| step["phase"] == "plan")
        .collect();
    assert_eq!(
        plan_steps.len(),
        1,
        "FEAT-1's one plan step: {plan_steps:?}"
    );
    assert_eq!(
        plan_steps[0]["id"],
        serde_json::to_value(ids::STEP_PLAN).expect("a step id"),
        "the step's id is what transcript_read names it by"
    );
}

#[tokio::test]
async fn item_read_pages_notes_and_runs_by_cursor() {
    let store = MemStore::demo();
    let item = WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
        .await
        .expect("an item");
    for n in 0..25 {
        WriteStore::add_note(&store, new_note(item.id, format!("note {n}"), n))
            .await
            .expect("a note");
    }
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let first = whole(
        item_read(&store, &reach, item.id, None)
            .await
            .expect("whole"),
    );
    let bodies = |notes: &[NoteView]| -> Vec<String> {
        notes.iter().map(|note| note.body.clone()).collect()
    };
    assert_eq!(
        bodies(&first.notes),
        (15..25)
            .rev()
            .map(|n| format!("note {n}"))
            .collect::<Vec<_>>()
    );
    let mut seen = first.notes.len();
    let mut cursor = first.notes_next.clone();
    let mut sizes = vec![first.notes.len()];
    while let Some(at) = cursor {
        let ItemRead::Notes(page) = item_read(&store, &reach, item.id, Some(&at))
            .await
            .expect("a notes page")
        else {
            panic!("a notes cursor answers notes");
        };
        assert_eq!(page.key, item.key);
        assert_eq!(
            bodies(&page.notes),
            (0..25 - seen)
                .rev()
                .take(10)
                .map(|n| format!("note {n}"))
                .collect::<Vec<_>>()
        );
        seen += page.notes.len();
        sizes.push(page.notes.len());
        cursor = page.notes_next;
    }
    assert_eq!(sizes, [10, 10, 5]);

    let foreign = format!("notes:{}", ids::NOTE_1);
    assert_eq!(
        refused_text(item_read(&store, &reach, item.id, Some(&foreign)).await),
        "invalid arguments: unknown cursor"
    );
    for bad in ["q:2", "notes:", "runs:nope"] {
        assert_eq!(
            refused_text(item_read(&store, &reach, item.id, Some(bad)).await),
            "invalid arguments: unknown cursor",
            "`{bad}`"
        );
    }

    let feat = whole(
        item_read(&store, &reach, ids::HTUI_FEAT_1, None)
            .await
            .expect("FEAT-1"),
    );
    assert!(!feat.runs.is_empty() && feat.runs.len() <= RUNS_PAGE);
    assert_eq!(feat.runs_next, None);
    let runs = WorkerStore::runs(&store, ids::HTUI_FEAT_1)
        .await
        .expect("runs");
    let last = format!("runs:{}", runs.last().expect("a run").id);
    let ItemRead::Runs(after) = item_read(&store, &reach, ids::HTUI_FEAT_1, Some(&last))
        .await
        .expect("a runs page")
    else {
        panic!("a runs cursor answers runs");
    };
    assert!(after.runs.is_empty() && after.runs_next.is_none());
    let foreign = format!("runs:{}", ids::RUN_3);
    assert_eq!(
        refused_text(item_read(&store, &reach, ids::HTUI_FEAT_1, Some(&foreign)).await),
        "invalid arguments: unknown cursor"
    );
}

/// MOD-106 P4 (MOD-145 F1 S-M2): the run history names a repo by name after it is
/// archived, on the whole item and on a runs page, never by its id.
#[tokio::test]
async fn item_read_names_an_archived_repos_commits_by_name() {
    let store = MemStore::demo();
    let repo = WriteStore::create_repo(
        &store,
        crate::model::NewRepo {
            id: crate::model::RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "gone-repo".to_owned(),
            vcs: crate::model::Vcs::Git,
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
        },
    )
    .await
    .expect("a repo");
    let item = WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
        .await
        .expect("an item");
    let (steps, fence) = leased_steps(&store, item.id, 1).await;
    WriteStore::record_commits(
        &store,
        fence,
        steps[0],
        &[crate::model::RunStepCommit {
            run_step_id: steps[0],
            repo_id: repo.id,
            before_hash: "aaaa".to_owned(),
            after_hash: Some("bbbb".to_owned()),
        }],
    )
    .await
    .expect("the commits are recorded");
    let older = WorkerStore::runs(&store, item.id).await.expect("runs")[0].id;
    WriteStore::fail_run(&store, older, "ended", Utc::now())
        .await
        .expect("the run ends");
    leased_steps(&store, item.id, 1).await;
    let archived = WriteStore::archive_repo(&store, repo.id, repo.updated_at, None)
        .await
        .expect("the archive is answered");
    assert!(
        matches!(archived, crate::store::CasOutcome::Applied(_)),
        "the repo is archived: {archived:?}"
    );

    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let commit_repos = |runs: &[RunView]| -> Vec<String> {
        runs.iter()
            .flat_map(|run| &run.steps)
            .flat_map(|step| &step.commits)
            .map(|commit| commit.repo.clone())
            .collect()
    };
    let view = whole(
        item_read(&store, &reach, item.id, None)
            .await
            .expect("the item"),
    );
    assert_eq!(commit_repos(&view.runs), ["gone-repo"], "the whole item");
    let runs = WorkerStore::runs(&store, item.id).await.expect("runs");
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].id, older, "the runs are newest first");
    let ItemRead::Runs(page) = item_read(
        &store,
        &reach,
        item.id,
        Some(&format!("runs:{}", runs[0].id)),
    )
    .await
    .expect("a runs page") else {
        panic!("a runs cursor answers runs");
    };
    assert_eq!(commit_repos(&page.runs), ["gone-repo"], "a runs page");
}

#[tokio::test]
async fn item_read_caps_body_and_stays_within_the_read_budget() {
    let store = MemStore::demo();
    let body = "é".repeat(10 * 1024) + "tail";
    let item = WriteStore::mint_item(
        &store,
        new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &body),
    )
    .await
    .expect("an item");
    for n in 0..30 {
        WriteStore::add_note(&store, new_note(item.id, "n".repeat(4 * 1024), n))
            .await
            .expect("a note");
    }
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let view = whole(
        item_read(&store, &reach, item.id, None)
            .await
            .expect("whole"),
    );
    assert!(view.body_truncated);
    assert_eq!(
        view.body.len(),
        ITEM_BODY_BYTES,
        "é is two bytes: the cut lands on one"
    );
    assert!(body.starts_with(&view.body));
    assert_eq!(view.notes.len(), NOTES_BYTES / (4 * 1024));
    assert!(view.notes_next.is_some());
    let bytes = serde_json::to_vec(&view).expect("json").len();
    assert!(bytes <= READ_BUDGET, "{bytes} bytes");

    let long = WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
        .await
        .expect("an item");
    WriteStore::add_note(&store, new_note(long.id, "x".repeat(NOTES_BYTES + 7), 0))
        .await
        .expect("a long note");
    let view = whole(
        item_read(&store, &reach, long.id, None)
            .await
            .expect("whole"),
    );
    assert_eq!(view.notes.len(), 1);
    assert!(view.notes[0].truncated);
    assert_eq!(
        view.notes[0].body.len(),
        NOTES_BYTES - TOKEN_BACK_OFF,
        "one token run: the cut backs off"
    );
    assert!(!view.body_truncated);
    let json = serde_json::to_value(&view).expect("json");
    assert!(json.get("body_truncated").is_none(), "absent when not cut");
}

#[test]
fn json_text_len_counts_what_serde_json_writes() {
    let chars = (0..0x80)
        .filter_map(char::from_u32)
        .chain(['é', '€', '\u{2028}', '\u{1f600}']);
    for c in chars {
        let text = c.to_string();
        let written = serde_json::to_string(&text).expect("json").len();
        assert_eq!(json_text_len(&text) + 2, written, "{c:?}");
    }
    assert_eq!(
        cut("\n\n\n", 5),
        ("\n\n".to_owned(), true),
        "4 bytes as JSON"
    );
    assert_eq!(
        cut("a\u{1}", 6),
        ("a".to_owned(), true),
        "a control char is 6"
    );
    assert_eq!(cut("é\"", 4), ("é\"".to_owned(), false));
}

/// MOD-112 M2 R1 M-1: a cut inside a token run drops the run's head too, so no credential's
/// first characters stay behind; a run longer than the back-off loses only the back-off.
#[test]
fn cut_backs_out_of_a_token_run() {
    let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
    let text = format!("the key is {key} and more");
    for max in 12..text.find(" and").expect("and") {
        let (kept, was_cut) = cut(&text, max);
        assert!(was_cut);
        assert_eq!(kept, "the key is ", "cut at {max}");
    }
    assert_eq!(cut(&text, 10), ("the key is".to_owned(), true));
    assert_eq!(cut("é-abc", 4), ("é".to_owned(), true), "a multibyte stop");
    assert_eq!(cut("abcdef", 3), (String::new(), true), "one run: nothing");

    let run = "x".repeat(2 * TOKEN_BACK_OFF);
    let (kept, was_cut) = cut(&run, TOKEN_BACK_OFF + 10);
    assert!(was_cut);
    assert_eq!(kept.len(), 10, "at most TOKEN_BACK_OFF bytes back");
    assert_eq!(
        token_safe_end(&run, run.len()),
        run.len(),
        "the end is no cut"
    );
    assert_eq!(token_safe_end("ab cd", 2), 2, "a space after: not in a run");
}

/// M3 R1 L2: a cut inside a run that holds a credential longer than the back-off (a JWT's
/// first two segments are unbounded) drops the whole run, so no part of it stays behind; the
/// run's end is where the whole token ends.
#[test]
fn a_cut_inside_a_long_jwt_drops_the_whole_run() {
    let jwt = format!(
        "eyJ{}.eyJ{}.{}",
        "Q7".repeat(165),
        "Q7".repeat(165),
        "Q7".repeat(15)
    );
    assert!(jwt.len() > 2 * TOKEN_BACK_OFF);
    for lead in ["the token is ", "the token is aaaa.", "the token is x-"] {
        let text = format!("{lead}{jwt} and more");
        let run = "the token is ".len();
        let end = lead.len() + jwt.len();
        for max in (run + 1..end).step_by(11) {
            let (kept, was_cut) = cut(&text, max);
            assert!(was_cut);
            assert_eq!(kept, "the token is ", "{lead:?} cut at {max}");
            assert_eq!(token_run_end(&text, max), end, "{lead:?} at {max}");
        }
    }
    assert_eq!(token_run_end("ab cd", 2), 2, "not in a run: where it is");
    assert_eq!(token_run_end("abcd", 2), 4, "a run to the text's end");
}

#[tokio::test]
async fn item_read_trims_its_lists_to_the_read_budget_however_the_text_escapes() {
    let store = MemStore::demo();
    // 10 JSON bytes for every 3 of text: a newline, a control char and a quote.
    let escaping = "\n\u{1}\"".repeat(8 * 1024);
    let item = WriteStore::mint_item(
        &store,
        new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &escaping),
    )
    .await
    .expect("an item");
    for n in 0..12 {
        WriteStore::add_note(&store, new_note(item.id, escaping.clone(), n))
            .await
            .expect("a note");
    }
    let (steps, fence) = leased_steps(&store, item.id, 40).await;
    let title = "\u{1}".repeat(200);
    for _ in 0..120 {
        let target = WriteStore::mint_item(
            &store,
            NewItem {
                title: title.clone(),
                ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "")
            },
        )
        .await
        .expect("a linked item");
        WriteStore::write_document(&store, new_document(target.id, "spec", &title))
            .await
            .expect("a document");
        WriteStore::propose_link(
            &store,
            fence,
            ProposeLink {
                from: item.id,
                to: target.id,
                kind: LinkKind::Relates,
                step: steps[0],
            },
        )
        .await
        .expect("a link");
        WriteStore::propose_document_link(
            &store,
            fence,
            ProposeDocumentLink {
                from: item.id,
                kind: ArtifactLinkKind::Relates,
                to: DocumentRef {
                    owner: target.key.clone(),
                    kind: "spec".to_owned(),
                    version: None,
                },
                step: steps[0],
            },
        )
        .await
        .expect("a document link");
    }
    for step in &steps {
        let at = demo_at(5, 0);
        WriteStore::transition_step(&store, *step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect("the step runs");
        assert!(
            WriteStore::interrupt_step(&store, *step, &escaping, at)
                .await
                .expect("the step fails")
        );
    }

    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let view = whole(
        item_read(&store, &reach, item.id, None)
            .await
            .expect("whole"),
    );
    let bytes = serde_json::to_vec(&view).expect("json").len();
    assert!(bytes <= READ_BUDGET, "{bytes} bytes");
    assert!(view.body_truncated);
    assert!(json_text_len(&view.body) <= ITEM_BODY_BYTES);
    assert!(escaping.starts_with(&view.body));
    let note_bytes: usize = view
        .notes
        .iter()
        .map(|note| json_text_len(&note.body))
        .sum();
    assert!(note_bytes <= NOTES_BYTES, "{note_bytes} note bytes");
    assert!(view.notes_next.is_some());
    assert!(view.links_truncated && view.links.len() < 120);
    assert!(view.document_links_truncated && view.document_links.len() < 120);
    let run = view.runs.first().expect("the run");
    assert!(run.steps_truncated && run.steps.len() < steps.len());
    assert!(!run.steps.is_empty(), "the budget holds some steps");
    assert!(run.steps.iter().all(|step| {
        step.gate_note
            .as_deref()
            .is_some_and(|note| json_text_len(note) <= RUN_TEXT_BYTES)
    }));
    let json = serde_json::to_value(&view).expect("json");
    assert_eq!(json["links_truncated"], true);
    assert_eq!(json["document_links_truncated"], true);
    assert_eq!(json["runs"][0]["steps_truncated"], true);
    assert!(
        json.get("documents_truncated").is_none(),
        "absent when whole"
    );

    let ItemRead::Notes(more) = item_read(&store, &reach, item.id, view.notes_next.as_deref())
        .await
        .expect("the next notes page")
    else {
        panic!("a notes cursor answers notes");
    };
    assert!(
        !more.notes.is_empty(),
        "the cursor pages on past the page kept"
    );
}

#[test]
fn a_runs_page_sheds_steps_of_its_last_run_to_the_read_budget() {
    let step = |n: i32| StepView {
        id: StepId::new(),
        phase: "implement".to_owned(),
        attempt: 1,
        fanout: n,
        status: StepStatus::Failed,
        gate_outcome: None,
        gate_note: Some(cut(&"\n".repeat(4 * 1024), RUN_TEXT_BYTES).0),
        verify_outcome: None,
        exit_code: None,
        agent: None,
        commits: Vec::new(),
    };
    let run = |steps: i32| RunView {
        status: RunStatus::Failed,
        kind: RunKind::Graph,
        mode: RunMode::Manual,
        queued_at: demo_at(5, 0),
        finished_at: None,
        failure: None,
        steps: (0..steps).map(step).collect(),
        steps_truncated: false,
    };
    let mut page = RunsPage {
        key: "FEAT-1".to_owned(),
        runs: vec![run(30), run(30)],
        runs_next: None,
    };
    fit_runs_page(&mut page);
    let bytes = json_len(&page);
    assert!(bytes <= READ_BUDGET, "{bytes} bytes");
    assert!(page.runs[1].steps_truncated && page.runs[1].steps.len() < 30);
    assert!(!page.runs[0].steps_truncated && page.runs[0].steps.len() == 30);
}

#[tokio::test]
async fn item_read_titles_only_document_links_whose_owner_is_in_reach() {
    let store = MemStore::demo();
    for (item, title) in [
        (ids::VULKAN_FEAT_1, "the vulkan spec"),
        (ids::AGY_FEAT_1, "the agy spec"),
    ] {
        WriteStore::write_document(&store, new_document(item, "spec", title))
            .await
            .expect("a document");
    }
    // htui joins Graphics: its link reach (every workspace of the project) then holds
    // vulkan-tutorials, while a run that recorded Platform reads only Platform.
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_HTUI,
            position: 5,
        })
        .await
        .expect("htui joins Graphics");
    for owner in ["vulkan-tutorials:FEAT-1", "agy:FEAT-1"] {
        WriteStore::propose_document_link(
            &store,
            StepFence::Unleased,
            ProposeDocumentLink {
                from: ids::HTUI_FEAT_1,
                kind: ArtifactLinkKind::Relates,
                to: DocumentRef {
                    owner: owner.to_owned(),
                    kind: "spec".to_owned(),
                    version: None,
                },
                step: ids::STEP_PLAN,
            },
        )
        .await
        .expect(owner);
    }
    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    let feat = whole(
        item_read(&store, &reach, ids::HTUI_FEAT_1, None)
            .await
            .expect("htui FEAT-1"),
    );
    let spec = |owner: &str| {
        feat.document_links
            .iter()
            .find(|link| link.doc_kind == "spec" && link.owner == owner)
            .unwrap_or_else(|| panic!("{owner}: {:?}", feat.document_links))
            .clone()
    };
    let vulkan = spec("vulkan-tutorials:FEAT-1");
    assert_eq!(vulkan.title, None, "out of reach: no title");
    assert_eq!((vulkan.version, vulkan.latest), (1, 1));
    let agy = spec("agy:FEAT-1");
    assert_eq!(agy.title.as_deref(), Some("the agy spec"));
    let json = serde_json::to_value(&feat.document_links).expect("json");
    assert!(
        json.as_array()
            .expect("an array")
            .iter()
            .any(|link| link["owner"] == "vulkan-tutorials:FEAT-1" && link.get("title").is_none())
    );
}

#[test]
fn scrub_read_withholds_only_the_unmaskable_leaf() {
    let scrubber = MinimalScrubber::new(["hunter2-known-secret".to_owned()]);
    let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
    let mut value = json!({
        "key": "FEAT-1",
        "notes": [
            {"at": "2026-09-01T00:00:00Z", "author": {"by": "person"},
             "body": format!("the key is {credential}")},
            {"at": "2026-09-01T00:00:00Z", "author": {"by": "person"},
             "body": "uses hunter2-known-secret here"},
        ],
    });
    scrub_read(&scrubber, &mut value).expect("withheld, not refused");
    assert_eq!(
        value["notes"][0]["body"],
        "[withheld: it matched credential rule anthropic_api_key]"
    );
    assert_eq!(value["notes"][0]["author"], json!({"by": "person"}));
    assert_eq!(value["notes"][0]["at"], "2026-09-01T00:00:00Z");
    assert_eq!(value["notes"][1]["body"], format!("uses {REDACTED} here"));
    assert_eq!(value["key"], "FEAT-1");

    let mut keyed = json!({"notes": {credential: "a value"}, "key": "FEAT-1"});
    scrub_read(&scrubber, &mut keyed).expect("withheld, not refused");
    assert_eq!(
        keyed,
        json!({"notes": "[withheld: it matched credential rule anthropic_api_key]",
               "key": "FEAT-1"})
    );

    let mut whole = json!(credential);
    let refusal = scrub_read(&scrubber, &mut whole).expect_err("the whole document");
    assert_eq!(refusal.path, "");
    assert_eq!(refusal.rule, "anthropic_api_key");
}

/// A draft titled `title` of `kind` in `project`, proposed by `step`.
fn new_draft(
    project_id: ProjectId,
    kind_id: crate::model::ItemKindId,
    title: &str,
    step: StepId,
) -> NewDraft {
    NewDraft {
        id: DraftId::new(),
        project_id,
        kind_id,
        title: title.to_owned(),
        body: "why it is needed".to_owned(),
        step,
    }
}

/// Proposes `new` under `fence`.
async fn propose(store: &MemStore, fence: StepFence, new: NewDraft) -> Draft {
    DraftStore::propose_draft(store, fence, new)
        .await
        .expect("a draft")
}

/// Accepts `draft` as an item of its own project and kind, by hand.
async fn accept(store: &MemStore, draft: &Draft) -> Item {
    let kind = draft.kind_id.expect("the draft's kind");
    DraftStore::accept_draft(
        store,
        AcceptDraft {
            draft: draft.id,
            item: NewItem {
                title: draft.title.clone(),
                ..new_item(draft.project_id, kind, "")
            },
        },
    )
    .await
    .expect("accepted")
    .item
}

/// MOD-112 M5 D10: `item_read_for` with the session's run lists that run's drafts, by number,
/// of every status; another run's are never listed, and without a run (`item_read`) none.
/// Two runs of one item (the demo's `FEAT-1` holds a live run, so a fresh `FEAT`): run A
/// proposes and fails, then run B proposes.
#[tokio::test]
async fn item_read_lists_the_own_runs_drafts_only() {
    let store = MemStore::demo();
    let feat = WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
        .await
        .expect("an item");
    let (a, fence_a) = leased_steps(&store, feat.id, 1).await;
    let accepted = propose(
        &store,
        fence_a,
        new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "accept me", a[0]),
    )
    .await;
    let rejected = propose(
        &store,
        fence_a,
        new_draft(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "reject me", a[0]),
    )
    .await;
    let pending = propose(
        &store,
        fence_a,
        new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FIX, "leave me", a[0]),
    )
    .await;
    let far = propose(
        &store,
        fence_a,
        new_draft(ids::PROJECT_VULKAN, ids::KIND_VULKAN_FEAT, "far away", a[0]),
    )
    .await;
    WriteStore::fail_run(&store, accepted.run_id, "ended", Utc::now())
        .await
        .expect("run A ends");
    let (b, fence_b) = leased_steps(&store, feat.id, 1).await;
    let other = propose(
        &store,
        fence_b,
        new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "run b's", b[0]),
    )
    .await;
    assert_eq!(accepted.run_id, far.run_id);
    assert_ne!(accepted.run_id, other.run_id);
    let minted = accept(&store, &accepted).await;
    let far_item = accept(&store, &far).await;
    DraftStore::reject_draft(&store, rejected.id, ids::USER, Some("not now".to_owned()))
        .await
        .expect("rejected");

    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    let own = whole(
        item_read_for(&store, &reach, feat.id, None, Some(accepted.run_id))
            .await
            .expect("the item"),
    );
    let author = json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"});
    assert_eq!(
        serde_json::to_value(&own).expect("json")["drafts"],
        json!([
            {"draft": accepted.reference().to_string(), "project": "htui", "kind": "FEAT",
             "title": "accept me", "status": "accepted", "item": minted.key,
             "author": author},
            {"draft": rejected.reference().to_string(), "project": "agy", "kind": "FIX",
             "title": "reject me", "status": "rejected", "reason": "not now",
             "author": author},
            {"draft": pending.reference().to_string(), "project": "htui", "kind": "FIX",
             "title": "leave me", "status": "pending", "author": author},
            {"draft": far.reference().to_string(), "project": "vulkan-tutorials",
             "kind": "FEAT", "title": "far away", "status": "accepted",
             "item": format!("vulkan-tutorials:{}", far_item.key), "author": author},
        ])
    );

    let theirs = whole(
        item_read_for(&store, &reach, feat.id, None, Some(other.run_id))
            .await
            .expect("the item"),
    );
    let titles: Vec<&str> = theirs.drafts.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["run b's"], "another run's drafts are not listed");

    let plain = whole(
        item_read(&store, &reach, feat.id, None)
            .await
            .expect("the item"),
    );
    assert!(plain.drafts.is_empty());
    let json = serde_json::to_value(&plain).expect("json");
    assert!(json.get("drafts").is_none(), "absent when empty: {json}");
    assert!(json.get("from_draft").is_none(), "minted by hand");
}

/// MOD-112 M5 D10 (ANA-36 §7.4 rule 3): an item an accepted draft minted carries
/// `from_draft` for every reader, with no run of its own.
#[tokio::test]
async fn an_accepted_item_carries_from_draft() {
    let store = MemStore::demo();
    let (steps, fence) = leased_steps(&store, ids::HTUI_ANA_2, 1).await;
    let draft = propose(
        &store,
        fence,
        new_draft(
            ids::PROJECT_AGY,
            ids::KIND_AGY_FEAT,
            "from a draft",
            steps[0],
        ),
    )
    .await;
    let minted = accept(&store, &draft).await;
    let decided = DraftStore::draft(&store, draft.id)
        .await
        .expect("a read")
        .expect("the draft");

    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    let view = whole(
        item_read(&store, &reach, minted.id, None)
            .await
            .expect("the minted item"),
    );
    assert_eq!(
        view.from_draft,
        Some(FromDraftView {
            draft: draft.reference().to_string(),
            proposed_by_step: Some(steps[0]),
            accepted_at: decided.decided_at.expect("decided"),
        })
    );
    let json = serde_json::to_value(&view).expect("json");
    assert_eq!(
        json["from_draft"]["draft"],
        draft.reference().to_string(),
        "{json}"
    );
    assert_eq!(
        json["from_draft"]["proposed_by_step"],
        serde_json::to_value(steps[0]).expect("a step id")
    );
    assert!(json.get("drafts").is_none(), "{json}");
}

/// Review R1 L6: an item past the budget sheds its own run's drafts from the end, marked
/// `drafts_truncated`, before any note goes.
#[test]
fn fit_item_sheds_drafts_before_notes() {
    let draft = |number: usize| DraftView {
        draft: format!("draft:{number}"),
        project: "htui".to_owned(),
        kind: Some("FEAT".to_owned()),
        title: "t".repeat(crate::model::DRAFT_TITLE_MAX),
        status: DraftStatus::Rejected,
        item: None,
        reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
        author: Author::Agent {
            phase: Some("implement".to_owned()),
            attempt: Some(1),
            agent: None,
        },
    };
    let note = |body: String| NoteView {
        at: DateTime::UNIX_EPOCH,
        author: Author::Person,
        body,
        truncated: false,
    };
    let mut view = ItemView {
        key: "ANA-2".to_owned(),
        project: "htui".to_owned(),
        title: "a title".to_owned(),
        title_truncated: false,
        status: Status::Open,
        state: ItemState::of(Status::Open, None),
        resolution: None,
        body: "b".repeat(ITEM_BODY_BYTES),
        body_truncated: false,
        links: Vec::new(),
        links_truncated: false,
        document_links: Vec::new(),
        document_links_truncated: false,
        documents: Vec::new(),
        documents_truncated: false,
        notes: vec![note("n".repeat(6 * 1024)), note("o".repeat(6 * 1024))],
        notes_next: None,
        runs: Vec::new(),
        runs_next: None,
        drafts: (1..=crate::model::DRAFTS_PER_RUN).map(draft).collect(),
        drafts_truncated: false,
        from_draft: None,
        requirement_drafts: Vec::new(),
        requirement_drafts_truncated: false,
        status_requests: Vec::new(),
        status_requests_truncated: false,
    };
    assert!(
        json_len(&view) > READ_BUDGET,
        "the item starts past the budget"
    );
    fit_item(&mut view, &[]);
    assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
    assert!(view.drafts_truncated);
    assert!(
        !view.drafts.is_empty() && view.drafts.len() < crate::model::DRAFTS_PER_RUN,
        "{} drafts kept",
        view.drafts.len()
    );
    assert_eq!(
        view.drafts[0].draft, "draft:1",
        "the tail goes, the first stay"
    );
    assert_eq!(view.notes.len(), 2, "no note goes while a draft can");
    assert_eq!(view.notes_next, None);
    let json = serde_json::to_value(&view).expect("json");
    assert_eq!(json["drafts_truncated"], true);
}

/// MOD-118 M4 D10: an item past the budget sheds its own run's requirement drafts from the
/// end, marked `requirement_drafts_truncated`, before an item draft or a note goes.
#[test]
fn fit_item_sheds_requirement_drafts_before_drafts_and_notes() {
    let requirement_draft = |number: usize| RequirementDraftView {
        draft: format!("draft:{number}"),
        kind: RequirementDraftOp::Split,
        scope: "@platform".to_owned(),
        key: Some("W-PLT-1".to_owned()),
        version: None,
        status: DraftStatus::Accepted,
        keys: (1..=8).map(|n| format!("agy:R-DRV-{n}")).collect(),
        version_written: None,
        reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
        author: Author::Person,
    };
    let draft = DraftView {
        draft: "draft:99".to_owned(),
        project: "htui".to_owned(),
        kind: Some("FEAT".to_owned()),
        title: "t".to_owned(),
        status: DraftStatus::Pending,
        item: None,
        reason: None,
        author: Author::Person,
    };
    let note = |body: String| NoteView {
        at: DateTime::UNIX_EPOCH,
        author: Author::Person,
        body,
        truncated: false,
    };
    let mut view = ItemView {
        key: "ANA-2".to_owned(),
        project: "htui".to_owned(),
        title: "a title".to_owned(),
        title_truncated: false,
        status: Status::Open,
        state: ItemState::of(Status::Open, None),
        resolution: None,
        body: "b".repeat(ITEM_BODY_BYTES),
        body_truncated: false,
        links: Vec::new(),
        links_truncated: false,
        document_links: Vec::new(),
        document_links_truncated: false,
        documents: Vec::new(),
        documents_truncated: false,
        notes: vec![note("n".repeat(6 * 1024)), note("o".repeat(6 * 1024))],
        notes_next: None,
        runs: Vec::new(),
        runs_next: None,
        drafts: vec![draft],
        drafts_truncated: false,
        from_draft: None,
        requirement_drafts: (1..=crate::model::REQUIREMENT_DRAFTS_PER_RUN)
            .map(requirement_draft)
            .collect(),
        requirement_drafts_truncated: false,
        status_requests: Vec::new(),
        status_requests_truncated: false,
    };
    assert!(
        json_len(&view) > READ_BUDGET,
        "the item starts past the budget"
    );
    fit_item(&mut view, &[]);
    assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
    assert!(view.requirement_drafts_truncated);
    assert!(
        !view.requirement_drafts.is_empty()
            && view.requirement_drafts.len() < crate::model::REQUIREMENT_DRAFTS_PER_RUN,
        "{} requirement drafts kept",
        view.requirement_drafts.len()
    );
    assert_eq!(
        view.requirement_drafts[0].draft, "draft:1",
        "the tail goes, the first stay"
    );
    assert_eq!(
        view.drafts.len(),
        1,
        "no item draft goes while a requirement draft can"
    );
    assert!(!view.drafts_truncated);
    assert_eq!(view.notes.len(), 2, "no note goes either");
    let json = serde_json::to_value(&view).expect("json");
    assert_eq!(json["requirement_drafts_truncated"], true);
}

/// MOD-112 M5 D10: a run's 20 drafts with 256-byte titles fit beside an item already at the
/// read budget; nothing new is shed.
#[tokio::test]
async fn item_read_with_twenty_drafts_stays_within_the_read_budget() {
    let store = MemStore::demo();
    let item = WriteStore::mint_item(
        &store,
        new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            &"b".repeat(20 * 1024),
        ),
    )
    .await
    .expect("an item");
    for n in 0..30 {
        WriteStore::add_note(&store, new_note(item.id, "n".repeat(4 * 1024), n))
            .await
            .expect("a note");
    }
    let (steps, fence) = leased_steps(&store, item.id, 1).await;
    let title = format!("{}w", "word ".repeat(51));
    assert_eq!(title.len(), crate::model::DRAFT_TITLE_MAX);
    let mut run = None;
    for _ in 0..crate::model::DRAFTS_PER_RUN {
        let draft = propose(
            &store,
            fence,
            new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &title, steps[0]),
        )
        .await;
        run = Some(draft.run_id);
    }
    let reach = reach(&store, ids::PROJECT_HTUI, None).await;
    let view = whole(
        item_read_for(&store, &reach, item.id, None, run)
            .await
            .expect("whole"),
    );
    assert_eq!(view.drafts.len(), crate::model::DRAFTS_PER_RUN);
    assert!(view.drafts.iter().all(|draft| draft.title == title));
    let bytes = serde_json::to_vec(&view).expect("json").len();
    assert!(bytes <= READ_BUDGET, "{bytes} bytes");
}

/// MOD-154 D5: `item_read_for` with the session's run lists that run's status requests, ordered
/// by `(created_at, id)`, of every status; another run's are never listed, and without a run
/// (`item_read`) or on cursor pages none.
#[tokio::test]
async fn item_read_lists_the_own_runs_status_requests_only() {
    let store = MemStore::demo();
    let feat = WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
        .await
        .expect("an item");
    WriteStore::add_note(&store, new_note(feat.id, "n".repeat(17 * 1024), 0))
        .await
        .expect("note 1");
    WriteStore::add_note(&store, new_note(feat.id, "m".repeat(1024), 1))
        .await
        .expect("note 2");
    let (a, fence_a) = leased_steps(&store, feat.id, 1).await;
    let accepted_blocked = DraftStore::propose_status_request(
        &store,
        fence_a,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Blocked,
            resolution: None,
            reason: "waiting on upstream".to_owned(),
            step: a[0],
        },
    )
    .await
    .expect("accepted blocked proposal");
    DraftStore::accept_status_request(&store, accepted_blocked.id, ids::USER)
        .await
        .expect("accept blocked");
    let accepted_open = DraftStore::propose_status_request(
        &store,
        fence_a,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Open,
            resolution: None,
            reason: "unblocked now".to_owned(),
            step: a[0],
        },
    )
    .await
    .expect("accepted open proposal");
    DraftStore::accept_status_request(&store, accepted_open.id, ids::USER)
        .await
        .expect("accept open");
    let rejected = DraftStore::propose_status_request(
        &store,
        fence_a,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Superseded),
            reason: "FEAT-1 covers it".to_owned(),
            step: a[0],
        },
    )
    .await
    .expect("rejected proposal");
    DraftStore::reject_status_request(
        &store,
        rejected.id,
        ids::USER,
        Some("still open".to_owned()),
    )
    .await
    .expect("reject");
    let pending = DraftStore::propose_status_request(
        &store,
        fence_a,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Blocked,
            resolution: None,
            reason: "another check".to_owned(),
            step: a[0],
        },
    )
    .await
    .expect("pending");
    WriteStore::fail_run(&store, pending.run_id, "ended", Utc::now())
        .await
        .expect("run A ends");

    let (b, fence_b) = leased_steps(&store, feat.id, 1).await;
    let other = DraftStore::propose_status_request(
        &store,
        fence_b,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Blocked,
            resolution: None,
            reason: "run b's".to_owned(),
            step: b[0],
        },
    )
    .await
    .expect("other run");
    assert_ne!(pending.run_id, other.run_id);

    let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
    let own = whole(
        item_read_for(&store, &reach, feat.id, None, Some(pending.run_id))
            .await
            .expect("the item"),
    );
    let author = json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"});
    let own_json = serde_json::to_value(&own).expect("json");
    assert_eq!(
        own_json["status_requests"],
        json!([
            {"request_id": accepted_blocked.id, "requested_status": "blocked",
             "status": "accepted", "author": author},
            {"request_id": accepted_open.id, "requested_status": "open",
             "status": "accepted", "author": author},
            {"request_id": rejected.id, "requested_status": "closed",
             "resolution": "superseded", "status": "rejected", "reason": "still open",
             "author": author},
            {"request_id": pending.id, "requested_status": "blocked", "status": "pending",
             "author": author},
        ])
    );
    assert!(own_json.get("status_requests_truncated").is_none());

    let theirs = whole(
        item_read_for(&store, &reach, feat.id, None, Some(other.run_id))
            .await
            .expect("the item"),
    );
    assert_eq!(theirs.status_requests.len(), 1);
    assert_eq!(theirs.status_requests[0].request_id, other.id);

    let plain = whole(
        item_read(&store, &reach, feat.id, None)
            .await
            .expect("the item"),
    );
    assert!(plain.status_requests.is_empty());
    let plain_json = serde_json::to_value(&plain).expect("json");
    assert!(
        plain_json.get("status_requests").is_none(),
        "absent when empty: {plain_json}"
    );

    let notes_cursor = own.notes_next.as_deref().expect("notes_next");
    let notes_page = item_read_for(
        &store,
        &reach,
        feat.id,
        Some(notes_cursor),
        Some(pending.run_id),
    )
    .await
    .expect("notes page");
    let notes_json = serde_json::to_value(&notes_page).expect("json");
    assert!(notes_json.get("status_requests").is_none());
}

/// MOD-154 D5: an item past the budget sheds its own run's status requests from the end,
/// marked `status_requests_truncated`, before any requirement draft, item draft, or note goes.
#[test]
fn fit_item_sheds_status_requests_before_requirement_drafts_drafts_and_notes() {
    let status_request = |n: usize| StatusRequestView {
        request_id: StatusRequestId::from(Uuid::from_u128(n as u128 + 1)),
        requested_status: Status::Blocked,
        resolution: None,
        status: DraftStatus::Rejected,
        reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
        author: Author::Person,
    };
    let requirement_draft = RequirementDraftView {
        draft: "draft:98".to_owned(),
        kind: RequirementDraftOp::Withdraw,
        scope: "htui".to_owned(),
        key: Some("R-ENT-1".to_owned()),
        version: Some(1),
        status: DraftStatus::Pending,
        keys: Vec::new(),
        version_written: None,
        reason: None,
        author: Author::Person,
    };
    let draft = DraftView {
        draft: "draft:99".to_owned(),
        project: "htui".to_owned(),
        kind: Some("FEAT".to_owned()),
        title: "t".to_owned(),
        status: DraftStatus::Pending,
        item: None,
        reason: None,
        author: Author::Person,
    };
    let note = |body: String| NoteView {
        at: DateTime::UNIX_EPOCH,
        author: Author::Person,
        body,
        truncated: false,
    };
    let mut view = ItemView {
        key: "ANA-2".to_owned(),
        project: "htui".to_owned(),
        title: "a title".to_owned(),
        title_truncated: false,
        status: Status::Open,
        state: ItemState::of(Status::Open, None),
        resolution: None,
        body: "b".repeat(ITEM_BODY_BYTES),
        body_truncated: false,
        links: Vec::new(),
        links_truncated: false,
        document_links: Vec::new(),
        document_links_truncated: false,
        documents: Vec::new(),
        documents_truncated: false,
        notes: vec![note("n".repeat(8 * 1024)), note("o".repeat(8 * 1024))],
        notes_next: None,
        runs: Vec::new(),
        runs_next: None,
        drafts: vec![draft],
        drafts_truncated: false,
        from_draft: None,
        requirement_drafts: vec![requirement_draft],
        requirement_drafts_truncated: false,
        status_requests: (0..crate::model::STATUS_REQUESTS_PER_RUN)
            .map(status_request)
            .collect(),
        status_requests_truncated: false,
    };
    assert!(
        json_len(&view) > READ_BUDGET,
        "the item starts past the budget"
    );
    fit_item(&mut view, &[]);
    assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
    assert!(view.status_requests_truncated);
    assert!(
        !view.status_requests.is_empty()
            && view.status_requests.len() < crate::model::STATUS_REQUESTS_PER_RUN,
        "{} status requests kept",
        view.status_requests.len()
    );
    assert_eq!(
        view.status_requests[0].request_id,
        StatusRequestId::from(Uuid::from_u128(1)),
        "the tail goes, the first stay"
    );
    assert_eq!(
        view.requirement_drafts.len(),
        1,
        "no requirement draft goes while a status request can"
    );
    assert!(!view.requirement_drafts_truncated);
    assert_eq!(view.drafts.len(), 1);
    assert!(!view.drafts_truncated);
    assert_eq!(view.notes.len(), 2);
    let json = serde_json::to_value(&view).expect("json");
    assert_eq!(json["status_requests_truncated"], true);
}
