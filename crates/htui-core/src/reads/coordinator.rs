//! The coordinator's reads (MOD-136 M2 S8): what `run_query` and `waiting_query` answer.
//!
//! A coordinator turn (`R-ORCH-14`) reads what is **below** it: the items of the projects
//! [`projects_below`] names: the owner's own project for a project's coordinator, a workspace's
//! scope row and its member projects for a workspace's (MOD-136 M4 S3). The reads are generic over
//! [`WorkerStore`]: the items, their latest runs and integration records (one batch read,
//! `latest_graph_runs`), the repos and the pending drafts, requirement drafts and status requests
//! all come through reads the engine and the waiting list already use.
//!
//! **No proposal's text is in an answer** (M2 S10, `R-ID-6`): [`WaitingLine`] names a proposal by
//! its reference, its proposer and its time, never by its title, body, reason or rationale, so a
//! coordinator cannot read what another run proposed. Every type is `Serialize` only; the tool
//! answers through `scrubbed_read`.
//!
//! Paging is by an opaque cursor that names the last row handed out (`r:<item>`, `w:<row>`), not
//! by an offset: both lists move as runs finish. A cursor that names a row no longer listed is
//! refused as `item_read`'s `runs:<id>` cursor is, so a page never restarts silently at the
//! wrong place. What a cursor does not promise is a stable order: `runs_below` sorts by attention
//! state, which changes between calls, so a row whose state changes between two pages may repeat
//! or move past the cursor and be skipped.
//!
//! [`seed`] gathers the first page of both reads, the project's memory and the previous turn's
//! tail into the facts a turn's opening prompt is rendered from (MOD-136 M3 S6).

pub mod seed;

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::{ITEM_QUERY_LIMIT_MAX, RUN_TEXT_BYTES, ReadRefusal, cut, resolve_key, unknown_cursor};
use crate::model::{
    COORDINATOR_PHASE, CoordinatorOwner, DraftSubject, IntegrateMode, IntegrationState, Item,
    ItemFilter, ItemId, ItemState, ItemSummary, KeyQualifier, LatestGraphRun, ProjectId, ReadReach,
    Repo, RunKind, RunMode, RunStatus, Scope, WaitingDraft, WaitingStatusRequest, WaitingSubject,
};
use crate::prompt::render::one_line_title;
use crate::store::WorkerStore;

/// The `reason` of an `ItemState::Done` item: its latest graph run is finished and every record
/// landed, so it waits for a person's close-out (MOD-135).
const CLOSE_OUT: &str = "close-out";
/// The `reason` of a pending item draft.
const DRAFT: &str = "draft";
/// The `reason` of a pending requirement draft.
const REQUIREMENT_DRAFT: &str = "requirement draft";
/// The `reason` of a pending status request.
const STATUS_REQUEST: &str = "status request";

/// Every `reason` in the order a key's rows list: the item states a person acts on, then what an
/// agent proposed.
const REASONS: [&str; 9] = [
    "needs you",
    "failed",
    "landing refused",
    "stopped",
    "blocked",
    CLOSE_OUT,
    DRAFT,
    REQUIREMENT_DRAFT,
    STATUS_REQUEST,
];

/// The projects below `owner`'s coordinator: the items of these are the ones it reads and proposes
/// for. A project's coordinator has its own project below it. A workspace's has its scope row, then
/// its member projects by position (MOD-136 M4 S3), which is `reach.project_ids()` **only when**
/// the reach spans that workspace alone: a reach that spans more is not the workspace's, so the
/// answer fails closed to the scope row.
#[must_use]
pub fn projects_below(reach: &ReadReach, owner: CoordinatorOwner) -> Vec<ProjectId> {
    match owner {
        CoordinatorOwner::Project(project) => vec![project],
        CoordinatorOwner::Workspace {
            workspace,
            scope_row,
        } => {
            if reach.workspaces == [workspace] {
                reach.project_ids()
            } else {
                vec![scope_row]
            }
        }
    }
}

/// Resolves `key` (`KEY`, `slug:KEY` or `@ws:KEY`) to an item below `owner`'s coordinator: the
/// reach's resolution first ([`resolve_key`]), then the below check.
///
/// # Errors
/// [`ReadRefusal::OutOfScope`] when no item of the reach has the key (the reach's words) or the
/// item is outside [`projects_below` (`<key> is not below the <slug> coordinator`, the key as
/// written and the owner's slug); [`ReadRefusal::Store`] when a read fails.
pub async fn resolve_below<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    owner: CoordinatorOwner,
    key: &str,
) -> Result<Item, ReadRefusal> {
    let item = resolve_key(store, reach, key).await?;
    if projects_below(reach, owner).contains(&item.project_id) {
        return Ok(item);
    }
    let slug = reach.slug(owner.project()).unwrap_or_default();
    Err(ReadRefusal::OutOfScope(format!(
        "{key} is not below the {slug} coordinator"
    )))
}

/// A coordinator read's page: the cursor of the previous page, and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageQuery {
    /// A previous page's `next_cursor`.
    pub cursor: Option<String>,
    /// The page size, 1 to [`ITEM_QUERY_LIMIT_MAX`].
    pub limit: u8,
}

/// One page of [`runs_below`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunsBelow {
    /// The page's items, by attention then key.
    pub runs: Vec<RunBelow>,
    /// How many items are listed, over every page.
    pub total: usize,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One item below a coordinator with its latest graph run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunBelow {
    /// The item's key, qualified as `item_query` qualifies it.
    pub key: String,
    /// The item's title on one line.
    pub title: String,
    /// The item's display state, by [`ItemState::word`].
    pub state: &'static str,
    /// The item's latest graph run.
    pub run: LatestRun,
    /// The run's integration records, one per repo it changed.
    pub integrations: Vec<IntegrationView>,
}

/// An item's latest non-cancelled graph run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LatestRun {
    /// `run.status`.
    pub status: RunStatus,
    /// `run.mode`.
    pub mode: RunMode,
    /// `run.queued_at`.
    pub queued_at: DateTime<Utc>,
    /// `run.finished_at`.
    pub finished_at: Option<DateTime<Utc>>,
    /// `run.failure`, cut at [`RUN_TEXT_BYTES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// One `integration` record of a run, by the repo's name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IntegrationView {
    /// `repo.name`, archived or not; the repo's id when it is gone.
    pub repo: String,
    /// `integration.mode`.
    pub mode: IntegrateMode,
    /// `integration.state`.
    pub state: IntegrationState,
    /// `integration.target_branch`.
    pub target_branch: String,
    /// `integration.pr_ref`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_ref: Option<String>,
    /// `integration.pr_url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    /// `integration.refusal`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// One page of [`waiting_below`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WaitingBelow {
    /// The page's rows, by key then reason.
    pub waiting: Vec<WaitingLine>,
    /// How many rows wait, over every page.
    pub total: usize,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One thing that waits on a person below a coordinator. A proposal is named, never quoted: no
/// title, body, reason or rationale (M2 S10).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WaitingLine {
    /// The item's key (qualified as `item_query` does), or `<slug> coordinator` for a coordinator's
    /// own draft.
    pub key: String,
    /// What it waits on: an item state (`needs you`, `failed`, `landing refused`, `stopped`,
    /// `blocked`, `close-out`) or a proposal (`draft`, `requirement draft`, `status request`).
    pub reason: &'static str,
    /// A proposal's proposer: `<slug> coordinator` or the step's label (`implement 0.1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// A draft's reference, `draft:<n>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// When a proposal was made; an item row has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
}

/// The refusal of a limit outside 1 to [`ITEM_QUERY_LIMIT_MAX`], in `item_query`'s words.
fn check_limit(limit: u8) -> Result<(), ReadRefusal> {
    if (1..=ITEM_QUERY_LIMIT_MAX).contains(&limit) {
        Ok(())
    } else {
        Err(ReadRefusal::Invalid(format!(
            "limit is 1 to {ITEM_QUERY_LIMIT_MAX}"
        )))
    }
}

/// The page of `rows` (each with its cursor id) after `cursor`: its rows, the list's length and
/// the next page's cursor, `<tag>:<id of the page's last row>`, when there is one.
///
/// # Errors
/// [`ReadRefusal::Invalid`] (`unknown cursor`) for a cursor of another `tag` or one that names no
/// row of the list.
fn page_of<T>(
    tag: &str,
    rows: Vec<(String, T)>,
    query: &PageQuery,
) -> Result<(Vec<T>, usize, Option<String>), ReadRefusal> {
    let total = rows.len();
    let start = match query.cursor.as_deref() {
        None => 0,
        Some(cursor) => {
            let id = cursor
                .strip_prefix(tag)
                .and_then(|rest| rest.strip_prefix(':'))
                .ok_or_else(unknown_cursor)?;
            rows.iter()
                .position(|(row, _)| row == id)
                .map(|at| at + 1)
                .ok_or_else(unknown_cursor)?
        }
    };
    let end = total.min(start.saturating_add(usize::from(query.limit)));
    let next_cursor = (end < total)
        .then(|| end.checked_sub(1).and_then(|last| rows.get(last)))
        .flatten()
        .map(|(id, _)| format!("{tag}:{id}"));
    let page = rows
        .into_iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .map(|(_, row)| row)
        .collect();
    Ok((page, total, next_cursor))
}

/// The items of `projects_below(owner)`, in the store's order, and the scope they were read over.
async fn below_items<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    owner: CoordinatorOwner,
) -> Result<(Scope, Vec<ItemSummary>), ReadRefusal> {
    let projects = projects_below(reach, owner);
    let scope = Scope {
        workspace_id: reach.scope().workspace_id,
        project_ids: projects.clone(),
    };
    let filter = ItemFilter {
        project_ids: Some(projects),
        ..ItemFilter::default()
    };
    let items = store.items(&scope, &filter).await?;
    Ok((scope, items))
}

/// The item's place in the reach, for ordering: the project's position, then the key's sort parts.
fn key_order<'a>(reach: &ReadReach, item: &'a ItemSummary) -> (usize, &'a str, i32) {
    let project = reach
        .projects
        .iter()
        .position(|known| known.id == item.project_id)
        .unwrap_or(usize::MAX);
    (project, item.key_prefix.as_str(), item.key_number)
}

/// `state`'s place in [`ItemState::ALL`], the attention order.
fn attention(state: ItemState) -> usize {
    ItemState::ALL
        .iter()
        .position(|known| *known == state)
        .unwrap_or(usize::MAX)
}

/// `item`'s key as `item_query` prints it.
fn item_key(reach: &ReadReach, project: ProjectId, key: &str) -> String {
    reach.canonical_key(project, reach.slug(project).unwrap_or_default(), key)
}

/// The items below `owner`'s coordinator that are not closed and have a non-cancelled graph run,
/// each with its latest run and records (`R-ORCH-14`), by [`ItemState::ALL`] then key; one page.
///
/// # Errors
/// [`ReadRefusal::Invalid`] for a limit outside 1 to [`ITEM_QUERY_LIMIT_MAX`] or a cursor this
/// read did not hand out; [`ReadRefusal::Store`] when a read fails.
pub async fn runs_below<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    owner: CoordinatorOwner,
    query: &PageQuery,
) -> Result<RunsBelow, ReadRefusal> {
    check_limit(query.limit)?;
    let (_, mut items) = below_items(store, reach, owner).await?;
    items.retain(|item| item.state() != ItemState::Closed && item.latest_run_status.is_some());
    items.sort_by(|a, b| {
        (attention(a.state()), key_order(reach, a), a.id).cmp(&(
            attention(b.state()),
            key_order(reach, b),
            b.id,
        ))
    });
    let rows = items
        .into_iter()
        .map(|item| (item.id.to_string(), item))
        .collect();
    let (page, total, next_cursor) = page_of("r", rows, query)?;

    // One batch read answers every page item's latest run and its records (MOD-136 M4 T3).
    let ids: Vec<ItemId> = page.iter().map(|item| item.id).collect();
    let mut latest_runs: HashMap<ItemId, LatestGraphRun> = store
        .latest_graph_runs(&ids)
        .await?
        .into_iter()
        .map(|latest| (latest.item, latest))
        .collect();
    let mut repos: HashMap<ProjectId, Vec<Repo>> = HashMap::new();
    let mut runs = Vec::with_capacity(page.len());
    for item in &page {
        let Some(LatestGraphRun {
            run: latest,
            integrations,
            ..
        }) = latest_runs.remove(&item.id)
        else {
            // The run went away between the two reads; the item lists on its next read.
            continue;
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = repos.entry(item.project_id) {
            slot.insert(store.repos_with_archived(item.project_id).await?);
        }
        let known = repos.get(&item.project_id).map_or(&[][..], Vec::as_slice);
        let integrations = integrations
            .into_iter()
            .map(|record| IntegrationView {
                repo: known
                    .iter()
                    .find(|repo| repo.id == record.repo_id)
                    .map_or_else(|| record.repo_id.to_string(), |repo| repo.name.clone()),
                mode: record.mode,
                state: record.state,
                target_branch: record.target_branch,
                pr_ref: record.pr_ref,
                pr_url: record.pr_url,
                refusal: record.refusal,
            })
            .collect();
        runs.push(RunBelow {
            key: item_key(reach, item.project_id, &item.key),
            title: one_line_title(&item.title),
            state: item.state().word(),
            run: LatestRun {
                status: latest.status,
                mode: latest.mode,
                queued_at: latest.queued_at,
                finished_at: latest.finished_at,
                failure: latest
                    .failure
                    .as_deref()
                    .map(|failure| cut(failure, RUN_TEXT_BYTES).0),
            },
            integrations,
        });
    }
    Ok(RunsBelow {
        runs,
        total,
        next_cursor,
    })
}

/// A waiting row with what orders it and names it for a cursor.
struct Row {
    /// The project's place in the reach, then the key's sort parts (a coordinator's are empty, so
    /// it sorts first in its project), the reason's place in [`REASONS`], the time, the id.
    order: (usize, String, i32, usize, Option<DateTime<Utc>>, String),
    /// The row the agent reads.
    line: WaitingLine,
}

/// The step label of a slot: `<phase> <position>.<attempt>`, then `/<i>` in a fan-out slot and
/// `/j` for its judge (the Runs pane's slot column, as the waiting list prints it).
fn slot_label(phase: &str, position: i32, attempt: i32, fanout: i32, fanned: bool) -> String {
    let at = format!("{phase} {position}.{attempt}");
    match (fanned, fanout) {
        (false, _) => at,
        (true, -1) => format!("{at}/j"),
        (true, index) => format!("{at}/{index}"),
    }
}

/// What waits on a person below `owner`'s coordinator: the items whose state a person acts on and
/// the pending drafts, requirement drafts and status requests of the projects below, by key then
/// reason; one page. A proposal's text is never in a row (M2 S10).
///
/// # Errors
/// [`ReadRefusal::Invalid`] for a limit outside 1 to [`ITEM_QUERY_LIMIT_MAX`] or a cursor this
/// read did not hand out; [`ReadRefusal::Store`] when a read fails.
pub async fn waiting_below<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    owner: CoordinatorOwner,
    query: &PageQuery,
) -> Result<WaitingBelow, ReadRefusal> {
    check_limit(query.limit)?;
    let (scope, items) = below_items(store, reach, owner).await?;
    let drafts = store.pending_drafts(&scope).await?;
    let requirement_drafts = store.pending_requirement_drafts(&scope).await?;
    let requests = store.pending_status_requests(&scope).await?;
    let slugs = KeyQualifier::new(
        reach
            .projects
            .iter()
            .map(|known| (known.id, known.slug.clone(), Vec::new())),
    );
    let project_at = |project: ProjectId| {
        reach
            .projects
            .iter()
            .position(|known| known.id == project)
            .unwrap_or(usize::MAX)
    };
    let rank = |reason: &str| {
        REASONS
            .iter()
            .position(|known| *known == reason)
            .unwrap_or(usize::MAX)
    };

    let mut rows: Vec<Row> = Vec::new();
    for item in &items {
        let reason = match item.state() {
            ItemState::Done => CLOSE_OUT,
            ItemState::NeedsYou
            | ItemState::Failed
            | ItemState::LandRefused
            | ItemState::Stopped
            | ItemState::Blocked => item.state().word(),
            _ => continue,
        };
        rows.push(Row {
            order: (
                project_at(item.project_id),
                item.key_prefix.clone(),
                item.key_number,
                rank(reason),
                None,
                item.id.to_string(),
            ),
            line: WaitingLine {
                key: item_key(reach, item.project_id, &item.key),
                reason,
                by: None,
                draft: None,
                since: None,
            },
        });
    }
    for draft in drafts.iter().chain(&requirement_drafts) {
        rows.push(draft_row(reach, &slugs, &project_at, &rank, draft));
    }
    for request in &requests {
        let by = match request.step_id {
            None => None,
            Some(_) => Some(request_by(store, &slugs, request).await?),
        };
        rows.push(Row {
            order: (
                project_at(request.project),
                request.key_prefix.clone(),
                request.key_number,
                rank(STATUS_REQUEST),
                Some(request.created_at),
                request.request.to_string(),
            ),
            line: WaitingLine {
                key: item_key(reach, request.project, &request.item_key),
                reason: STATUS_REQUEST,
                by,
                draft: None,
                since: Some(request.created_at),
            },
        });
    }
    rows.sort_by(|a, b| a.order.cmp(&b.order));
    let rows = rows
        .into_iter()
        .map(|row| (row.order.5, row.line))
        .collect();
    let (waiting, total, next_cursor) = page_of("w", rows, query)?;
    Ok(WaitingBelow {
        waiting,
        total,
        next_cursor,
    })
}

/// The row of a pending draft (an item's or a requirement's): its proposing item's key and the
/// step's label, or a coordinator turn's own key and label.
fn draft_row(
    reach: &ReadReach,
    slugs: &KeyQualifier,
    project_at: &impl Fn(ProjectId) -> usize,
    rank: &impl Fn(&str) -> usize,
    draft: &WaitingDraft,
) -> Row {
    let (key, key_prefix, key_number, by) = match &draft.proposer {
        WaitingSubject::Item {
            item_key: key,
            key_prefix,
            key_number,
            ..
        } => (
            item_key(reach, draft.project, key),
            key_prefix.clone(),
            *key_number,
            slot_label(
                &draft.phase_name,
                draft.step_position,
                draft.step_attempt,
                draft.step_fanout_index,
                draft.step_fanned,
            ),
        ),
        WaitingSubject::Coordinator(owner) => {
            let label = slugs.coordinator(owner.project());
            (label.clone(), String::new(), 0, label)
        }
    };
    let reason = match draft.subject {
        DraftSubject::Item => DRAFT,
        DraftSubject::Requirement { .. } => REQUIREMENT_DRAFT,
    };
    Row {
        order: (
            project_at(draft.project),
            key_prefix,
            key_number,
            rank(reason),
            Some(draft.created_at),
            draft.draft.id.to_string(),
        ),
        line: WaitingLine {
            key,
            reason,
            by: Some(by),
            draft: Some(draft.draft.to_string()),
            since: Some(draft.created_at),
        },
    }
}

/// Who proposed a pending status request: `<slug> coordinator` when its run is a coordinator turn
/// (a resolution a coordinator proposes for the item), else the step's label.
async fn request_by<S: WorkerStore>(
    store: &S,
    slugs: &KeyQualifier,
    request: &WaitingStatusRequest,
) -> Result<String, ReadRefusal> {
    if request.phase_name == COORDINATOR_PHASE
        && let Some(run) = store.run(request.run_id).await?
        && run.kind == RunKind::Coordinator
    {
        return Ok(slugs.coordinator(run.project_id));
    }
    Ok(slot_label(
        &request.phase_name,
        request.step_position.unwrap_or_default(),
        request.step_attempt.unwrap_or_default(),
        request.step_fanout_index.unwrap_or_default(),
        request.step_fanned,
    ))
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::fixtures::ids;
    use crate::model::{DraftId, DraftRef, RunId, StepId, latest_graph_run};
    use crate::store::MemStore;

    /// The platform workspace's coordinator, owned by its scope row.
    const PLATFORM: CoordinatorOwner = CoordinatorOwner::Workspace {
        workspace: ids::WORKSPACE_PLATFORM,
        scope_row: ids::PROJECT_SCOPE_PLATFORM,
    };
    /// `htui`'s own coordinator.
    const HTUI: CoordinatorOwner = CoordinatorOwner::Project(ids::PROJECT_HTUI);

    async fn reach_of(store: &MemStore, owner: CoordinatorOwner) -> ReadReach {
        WorkerStore::read_reach(store, owner.project(), owner.workspace())
            .await
            .expect("the owner's project exists")
    }

    fn first(limit: u8) -> PageQuery {
        PageQuery {
            cursor: None,
            limit,
        }
    }

    /// Every key of `runs`, as a page of 50 answers them.
    async fn listed(store: &MemStore, owner: CoordinatorOwner) -> Vec<(String, &'static str)> {
        let reach = reach_of(store, owner).await;
        runs_below(store, &reach, owner, &first(50))
            .await
            .expect("a page")
            .runs
            .into_iter()
            .map(|run| (run.key, run.state))
            .collect()
    }

    /// A reach spanning the platform and graphics workspaces, built from their own reaches: the
    /// `PLATFORM` owner's reach as a session that spans more than its workspace would hold it.
    async fn spanning(store: &MemStore) -> ReadReach {
        const GRAPHICS: CoordinatorOwner = CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_GRAPHICS,
            scope_row: ids::PROJECT_SCOPE_GRAPHICS,
        };
        let platform = reach_of(store, PLATFORM).await;
        let graphics = reach_of(store, GRAPHICS).await;
        let mut rows = Vec::new();
        for (workspace, reach) in [
            (ids::WORKSPACE_PLATFORM, &platform),
            (ids::WORKSPACE_GRAPHICS, &graphics),
        ] {
            for (at, project) in reach.projects.iter().enumerate().skip(1) {
                let position = i32::try_from(at).expect("a small reach");
                rows.push((workspace, Some(position), project.clone()));
            }
        }
        ReadReach::assemble(
            platform.projects[0].clone(),
            vec![ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS],
            rows,
        )
    }

    /// MOD-136 M4 S3: a project's coordinator has its own project below it; a workspace's has the
    /// scope row and its members in reach order, but only over a reach of that workspace alone.
    #[tokio::test]
    async fn projects_below_is_the_project_for_a_project_and_the_workspace_for_a_scope_row() {
        let store = MemStore::demo();
        let htui = reach_of(&store, HTUI).await;
        assert_eq!(projects_below(&htui, HTUI), vec![ids::PROJECT_HTUI]);
        let platform = reach_of(&store, PLATFORM).await;
        assert_eq!(
            projects_below(&platform, PLATFORM),
            vec![
                ids::PROJECT_SCOPE_PLATFORM,
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY
            ]
        );
        let spanning = spanning(&store).await;
        assert_eq!(spanning.workspaces.len(), 2);
        assert_eq!(
            projects_below(&spanning, PLATFORM),
            vec![ids::PROJECT_SCOPE_PLATFORM],
            "a reach that spans more is not the workspace's: fail closed"
        );
    }

    /// S8: the items with a non-cancelled graph run that are not closed, in `ItemState::ALL`
    /// order then key. The demo's `htui` holds a closed item, one with no run, a blocked one with
    /// none, and `agy` and `vulkan-tutorials` items beside it, none of which are listed.
    #[tokio::test]
    async fn runs_below_lists_by_attention_then_key_and_only_what_runs() {
        let store = MemStore::demo();
        assert_eq!(
            listed(&store, HTUI).await,
            [
                ("TOOL-1".to_owned(), "needs you"),
                ("CLEAN-1".to_owned(), "failed"),
                ("FEAT-1".to_owned(), "running"),
                ("FEAT-3".to_owned(), "queued"),
                ("ANA-1".to_owned(), "done"),
            ]
        );
        assert_eq!(
            listed(&store, PLATFORM).await,
            [
                ("htui:TOOL-1".to_owned(), "needs you"),
                ("htui:CLEAN-1".to_owned(), "failed"),
                ("htui:FEAT-1".to_owned(), "running"),
                ("htui:FEAT-3".to_owned(), "queued"),
                ("htui:ANA-1".to_owned(), "done"),
                ("agy:ANA-1".to_owned(), "done"),
            ],
            "the scope row holds no item; its members' items list in attention order, by reach"
        );
        let words: Vec<usize> = listed(&store, HTUI)
            .await
            .iter()
            .map(|(_, word)| attention_of(word))
            .collect();
        assert!(words.windows(2).all(|pair| pair[0] <= pair[1]), "{words:?}");
    }

    /// The place of the state `word` in `ItemState::ALL`.
    fn attention_of(word: &str) -> usize {
        ItemState::ALL
            .iter()
            .position(|state| state.word() == word)
            .expect("a state word")
    }

    /// S7, M4 S3: a key resolves as the reach resolves it, then must be below the coordinator: a
    /// project's coordinator refuses a sibling's key, a workspace's reaches every member and
    /// refuses a stranger (the reach's words) and, over a reach that spans more than its workspace,
    /// what lies outside its scope row (the below words, the key as written and the owner's slug).
    #[tokio::test]
    async fn resolve_below_reaches_a_member_and_refuses_a_stranger() {
        let store = MemStore::demo();
        let reach = reach_of(&store, HTUI).await;
        let own = resolve_below(&store, &reach, HTUI, "FEAT-1")
            .await
            .expect("an item of the owner's project");
        assert_eq!(own.project_id, ids::PROJECT_HTUI);
        let qualified = resolve_below(&store, &reach, HTUI, "htui:FEAT-1")
            .await
            .expect("the qualified spelling");
        assert_eq!(qualified.id, own.id);

        let other = resolve_below(&store, &reach, HTUI, "agy:FEAT-1")
            .await
            .expect_err("another project of the workspace");
        assert_eq!(
            other.to_string(),
            "out of scope: agy:FEAT-1 is not below the htui coordinator"
        );
        let workspace = reach_of(&store, PLATFORM).await;
        for (key, project) in [
            ("htui:FEAT-1", ids::PROJECT_HTUI),
            ("agy:FEAT-1", ids::PROJECT_AGY),
        ] {
            let member = resolve_below(&store, &workspace, PLATFORM, key)
                .await
                .expect("a member's item is below the workspace's coordinator");
            assert_eq!(member.project_id, project, "{key}");
        }
        let stranger = resolve_below(&store, &workspace, PLATFORM, "vulkan-tutorials:FEAT-1")
            .await
            .expect_err("a member of another workspace");
        assert_eq!(
            stranger.to_string(),
            "out of scope: vulkan-tutorials:FEAT-1 is not an item of this workspace",
            "the reach's words, before the below check"
        );
        let spanning = spanning(&store).await;
        let outside = resolve_below(&store, &spanning, PLATFORM, "htui:FEAT-1")
            .await
            .expect_err("the reach holds it, the below set is the scope row alone");
        assert_eq!(
            outside.to_string(),
            "out of scope: htui:FEAT-1 is not below the @platform coordinator"
        );
        let missing = resolve_below(&store, &reach, HTUI, "NOPE-9")
            .await
            .expect_err("no such item");
        assert_eq!(
            missing.to_string(),
            "out of scope: NOPE-9 is not an item of this workspace",
            "the reach's words, before the below check"
        );
    }

    /// MOD-136 M4 T4: a workspace's coordinator reads its members' items with their latest runs and
    /// records: keys qualified by project, the run each member's item has.
    #[tokio::test]
    async fn runs_below_lists_a_workspaces_members_items_with_their_records() {
        let store = MemStore::demo();
        let reach = reach_of(&store, PLATFORM).await;
        let page = runs_below(&store, &reach, PLATFORM, &first(50))
            .await
            .expect("a page");
        assert_eq!(page.total, 6);
        let own = reach_of(&store, HTUI).await;
        let htui = runs_below(&store, &own, HTUI, &first(50))
            .await
            .expect("a page");
        let members: Vec<_> = page
            .runs
            .iter()
            .filter(|run| run.key.starts_with("htui:"))
            .map(|run| {
                (
                    run.key.trim_start_matches("htui:"),
                    &run.run,
                    &run.integrations,
                )
            })
            .collect();
        let alone: Vec<_> = htui
            .runs
            .iter()
            .map(|run| (run.key.as_str(), &run.run, &run.integrations))
            .collect();
        assert_eq!(members, alone, "a member's rows are its own coordinator's");
        assert!(
            page.runs.iter().any(|run| run.key == "agy:ANA-1"),
            "{:?}",
            page.runs
        );
    }

    /// MOD-136 M4 T3: the page's runs and records come from one batch read and equal what the
    /// per-item reads answered: the item's `runs`, its latest graph run, that run's integrations.
    #[tokio::test]
    async fn runs_below_answers_what_the_per_item_reads_answered() {
        let store = MemStore::demo();
        let reach = reach_of(&store, PLATFORM).await;
        let page = runs_below(&store, &reach, PLATFORM, &first(50))
            .await
            .expect("a page");
        let (_, items) = below_items(&store, &reach, PLATFORM)
            .await
            .expect("the items");
        let mut checked = 0;
        for run in &page.runs {
            let item = items
                .iter()
                .find(|item| item_key(&reach, item.project_id, &item.key) == run.key)
                .expect("an item of the page");
            let summaries = store.runs(item.id).await.expect("runs");
            let latest = latest_graph_run(&summaries).expect("a graph run");
            assert_eq!(
                (
                    latest.status,
                    latest.mode,
                    latest.queued_at,
                    latest.finished_at
                ),
                (
                    run.run.status,
                    run.run.mode,
                    run.run.queued_at,
                    run.run.finished_at
                ),
                "{}",
                run.key
            );
            let records: Vec<_> = store
                .integrations(latest.id)
                .await
                .expect("records")
                .into_iter()
                .map(|record| (record.mode, record.state, record.target_branch))
                .collect();
            let shown: Vec<_> = run
                .integrations
                .iter()
                .map(|view| (view.mode, view.state, view.target_branch.clone()))
                .collect();
            assert_eq!(shown, records, "{}", run.key);
            checked += 1;
        }
        assert_eq!(checked, 6);
    }

    /// MOD-136 M4 T4: a workspace's coordinator waits on its members' drafts too: a member
    /// coordinator's draft is keyed by that coordinator's label, the workspace's own draft for a
    /// member's item by its own, and no proposal's text is in a row.
    #[tokio::test]
    async fn waiting_below_lists_a_members_coordinator_draft_and_the_workspaces_own() {
        use crate::model::{CoordinatorRunSpec, NewDraft};
        use crate::store::{DraftStore, StepFence, WriteStore};

        let store = MemStore::demo();
        for owner in [HTUI, PLATFORM] {
            let spec = CoordinatorRunSpec::mint(
                owner,
                ids::BOX,
                ids::USER,
                ids::AGENT_CLAUDE,
                "sonnet".to_owned(),
            );
            WriteStore::start_coordinator_run(&store, &spec)
                .await
                .expect("starts");
            store
                .propose_draft(
                    StepFence::Unleased,
                    NewDraft {
                        id: DraftId::new(),
                        project_id: ids::PROJECT_HTUI,
                        kind_id: ids::KIND_HTUI_FEAT,
                        title: "PLANTED-DRAFT-TITLE".to_owned(),
                        body: "PLANTED-DRAFT-BODY".to_owned(),
                        step: spec.step_id,
                    },
                )
                .await
                .expect("a draft");
        }
        let reach = reach_of(&store, PLATFORM).await;
        let page = waiting_below(&store, &reach, PLATFORM, &first(50))
            .await
            .expect("a page");
        let mut drafts: Vec<(&str, &str)> = page
            .waiting
            .iter()
            .filter(|line| line.draft.is_some())
            .map(|line| (line.key.as_str(), line.by.as_deref().unwrap_or_default()))
            .collect();
        drafts.sort_unstable();
        assert_eq!(
            drafts,
            [
                ("@platform coordinator", "@platform coordinator"),
                ("htui coordinator", "htui coordinator"),
            ]
        );
        assert!(
            page.waiting.iter().any(|line| line.key == "agy:ANA-1"),
            "a member's item rows wait too"
        );
        let text = serde_json::to_string(&page.waiting).expect("serialises");
        assert!(!text.contains("PLANTED"), "{text}");
    }

    /// S8: an item row names the state a person acts on, in the Backlog's words; nothing runs,
    /// queues or finishes cleanly waits, and a closed item waits on nobody.
    #[tokio::test]
    async fn waiting_below_names_the_states_a_person_acts_on() {
        let store = MemStore::demo();
        let reach = reach_of(&store, HTUI).await;
        let page = waiting_below(&store, &reach, HTUI, &first(50))
            .await
            .expect("a page");
        let rows: Vec<(&str, &str)> = page
            .waiting
            .iter()
            .map(|line| (line.key.as_str(), line.reason))
            .collect();
        assert_eq!(
            rows,
            [
                ("ANA-1", "close-out"),
                ("CLEAN-1", "failed"),
                ("FEAT-2", "blocked"),
                ("TOOL-1", "needs you"),
            ]
        );
        assert_eq!(page.total, 4);
        assert!(page.next_cursor.is_none());
        assert!(
            page.waiting
                .iter()
                .all(|line| line.by.is_none() && line.draft.is_none() && line.since.is_none()),
            "an item row names no proposer, draft or time"
        );
    }

    /// A cursor names the last row of its page and no other list's: a foreign tag, a row no longer
    /// listed and a bare tag are one refusal, and a page never repeats a row.
    #[test]
    fn a_cursor_names_the_last_row_handed_out() {
        let rows = || -> Vec<(String, u8)> {
            ["a", "b", "c"]
                .iter()
                .zip(1..)
                .map(|(id, n)| ((*id).to_owned(), n))
                .collect()
        };
        let page = |cursor: Option<&str>, limit| {
            page_of(
                "r",
                rows(),
                &PageQuery {
                    cursor: cursor.map(str::to_owned),
                    limit,
                },
            )
        };
        assert_eq!(
            page(None, 2).expect("a page"),
            (vec![1, 2], 3, Some("r:b".to_owned()))
        );
        assert_eq!(
            page(Some("r:b"), 2).expect("the next page"),
            (vec![3], 3, None)
        );
        assert_eq!(
            page(Some("r:a"), 1).expect("the second row"),
            (vec![2], 3, Some("r:b".to_owned()))
        );
        for cursor in ["w:b", "r:z", "r:", "r", "rr:b", "q:1", "b"] {
            assert_eq!(
                page(Some(cursor), 1)
                    .expect_err("not handed out")
                    .to_string(),
                "invalid arguments: unknown cursor",
                "{cursor}"
            );
        }
    }

    /// S8: a limit outside 1 to 50 is refused in `item_query`'s words, before any read.
    #[tokio::test]
    async fn a_limit_outside_one_to_fifty_is_refused() {
        let store = MemStore::demo();
        let reach = reach_of(&store, HTUI).await;
        for limit in [0, 51, u8::MAX] {
            for refusal in [
                runs_below(&store, &reach, HTUI, &first(limit))
                    .await
                    .expect_err("a limit")
                    .to_string(),
                waiting_below(&store, &reach, HTUI, &first(limit))
                    .await
                    .expect_err("a limit")
                    .to_string(),
            ] {
                assert_eq!(refusal, "invalid arguments: limit is 1 to 50", "{limit}");
            }
        }
    }

    /// S6, S8: a coordinator's own draft is keyed by its label (`<slug> coordinator`, from the
    /// reach's slug) with no item, and sorts before an item's draft of its project; an item run's
    /// draft is keyed by its item, its step's label and `draft:<n>`.
    #[tokio::test]
    async fn a_coordinators_draft_is_keyed_by_its_label_and_sorts_first() {
        let store = MemStore::demo();
        let reach = reach_of(&store, PLATFORM).await;
        let slugs = KeyQualifier::new(
            reach
                .projects
                .iter()
                .map(|known| (known.id, known.slug.clone(), Vec::new())),
        );
        let project_at = |project: ProjectId| {
            reach
                .projects
                .iter()
                .position(|known| known.id == project)
                .unwrap_or(usize::MAX)
        };
        let rank = |_: &str| 0;
        let at = DateTime::<Utc>::UNIX_EPOCH;
        let draft = |proposer, number, minutes| WaitingDraft {
            proposer,
            project: ids::PROJECT_SCOPE_PLATFORM,
            run_id: RunId::new(),
            run_queued_at: at,
            step_id: StepId::new(),
            step_position: 2,
            step_attempt: 1,
            step_fanout_index: -1,
            step_fanned: true,
            phase_name: "plan".to_owned(),
            draft: DraftRef {
                number,
                id: DraftId::new(),
            },
            target_slug: "@platform".to_owned(),
            kind_prefix: Some("WS".to_owned()),
            title: "a proposal's title".to_owned(),
            created_at: at + TimeDelta::minutes(minutes),
            subject: DraftSubject::Item,
        };
        let item = draft(
            WaitingSubject::Item {
                item: ids::HTUI_ANA_2,
                item_key: "WS-1".to_owned(),
                key_prefix: "WS".to_owned(),
                key_number: 1,
            },
            7,
            1,
        );
        let coordinator = draft(WaitingSubject::Coordinator(PLATFORM), 8, 2);

        let by_item = draft_row(&reach, &slugs, &project_at, &rank, &item);
        let by_coordinator = draft_row(&reach, &slugs, &project_at, &rank, &coordinator);
        assert_eq!(by_item.line.key, "WS-1");
        assert_eq!(by_item.line.by.as_deref(), Some("plan 2.1/j"));
        assert_eq!(by_item.line.draft.as_deref(), Some("draft:7"));
        assert_eq!(by_coordinator.line.key, "@platform coordinator");
        assert_eq!(
            by_coordinator.line.by.as_deref(),
            Some("@platform coordinator")
        );
        assert_eq!(by_coordinator.line.draft.as_deref(), Some("draft:8"));
        assert!(
            by_coordinator.order < by_item.order,
            "a coordinator's draft sorts first in its project, though it was made later"
        );
        let text = serde_json::to_string(&by_coordinator.line).expect("serialises");
        assert!(!text.contains("title"), "{text}");
    }

    /// The slot label as the waiting list prints it: the phase and its position and attempt, then
    /// the fan-out index, or `j` for the judge.
    #[test]
    fn a_step_label_is_the_slot_the_waiting_list_prints() {
        assert_eq!(slot_label("implement", 0, 1, 0, false), "implement 0.1");
        assert_eq!(slot_label("implement", 3, 2, 1, true), "implement 3.2/1");
        assert_eq!(slot_label("implement", 3, 2, -1, true), "implement 3.2/j");
    }
}
