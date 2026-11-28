//! ANA-2 §4.10's close-out summary (`docs/ANA-2.md:1380-1392`), pure: rows in, one `NewDocument`
//! out. The engine reads and writes; this module formats (plan D167, blueprint D208).
//!
//! [`preview`] and [`summary`] build their commit table through the same private row builder, so
//! the count the first confirmation shows is by construction the length of the table the second
//! one writes.

use std::fmt;

use chrono::{DateTime, Utc};
use htui_core::model::{
    CitationAction, CitationKind, CitationProposal, CloseOutChecklist, DocumentHead, DocumentId,
    Draft, DraftRef, DraftStatus, IntegrateMode, Integration, IntegrationState, Isolation, Item,
    ItemCitation, ItemId, LinkGraph, LinkKind, NewDocument, Repo, RepoId, RequirementId,
    Resolution, RunId, RunStepCommit, RunStepTree, RunSummary, Status, StatusRequestId, StepId,
    StepStatus, UserId, run_branch_name,
};

use crate::infer::redact_remote;
use crate::land::short_hash;

/// `document.kind` of the close-out summary (ANA-2 §4.10).
const KIND: &str = "summary";

/// What the first confirmation shows (plan D167).
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// `item.key`: the text the second confirmation asks to be typed back.
    pub key: String,
    /// `item.title`.
    pub title: String,
    /// `item.status` now: `open` or `blocked`.
    pub status: Status,
    /// Whether the item's latest graph run finished `done` (MOD-144): the second input of
    /// `Resolution::closes_from`; `checklist.finished`.
    pub finished: bool,
    /// The resolution the confirmation starts on: `checklist.proposed`, landed-aware (MOD-135 M2
    /// D1). The Runs pane may send another of `checklist.closable` (MOD-39 plan P13).
    pub resolution: Resolution,
    /// Runs of the item the summary lists.
    pub runs: usize,
    /// `(repo, step)` rows with an `after_hash`, and (MOD-145 P17) the folder trees of `done`
    /// steps: the commit table's length.
    pub rows: usize,
    /// The `summary` document's version once written: `max(existing) + 1`, or 1.
    pub version: i32,
    /// MOD-150 M2 D7: the item's live `duplicates` canonical, labelled `KEY` in the item's
    /// project and `slug:KEY` outside it; `None` without one.
    pub duplicate_of: Option<String>,
    /// MOD-150 M2 D7: the items with a live `supersedes` link to this one, labelled as
    /// [`Self::duplicate_of`] is, sorted.
    pub superseded_by: Vec<String>,
    /// MOD-135 M2 D1: the item's close-out checklist
    /// ([`ReadStore::close_out_checklist`](htui_core::store::ReadStore::close_out_checklist)),
    /// read with the preview so the Runs pane's checklist and this confirmation are one reply.
    pub checklist: CloseOutChecklist,
    /// MOD-135 M3 D1: the item's pending follow-up drafts, by number, read through
    /// [`DraftStore::run_drafts`](htui_core::store::DraftStore::run_drafts) (never the
    /// `ReadStore` checklist, MOD-112 D8).
    pub follow_ups: Vec<FollowUp>,
    /// MOD-154 D6: the newest pending `closed` status request of the item, read through
    /// [`DraftStore::item_pending_status_requests`](htui_core::store::DraftStore::item_pending_status_requests);
    /// `None` when no pending `closed` request exists.
    pub status_request: Option<ProposedStatus>,
    /// MOD-136 M2 S5: the newest pending citation proposal of a coordinator's turn per
    /// `(requirement, kind)` of a suspect citation in `checklist.suspect`, in that order, read
    /// through
    /// [`DraftStore::item_citation_proposals`](htui_core::store::DraftStore::item_citation_proposals)
    /// (never the `ReadStore` checklist, `R-ID-6`). The checklist shows it beside the citation;
    /// the citation's own choice stays `leave`: the person's re-confirm is the only write (D6).
    /// Empty from [`preview`].
    pub citation_proposals: Vec<ProposedCitation>,
}

/// MOD-154 D6: the newest pending `closed` status request carried on [`Preview`].
///
/// Hand-written [`fmt::Debug`] prints `id`, `resolution`, `step_label`, and `reason_bytes`, never
/// the `reason` text itself (`StoreReply` redaction invariant).
#[derive(Clone, PartialEq, Eq)]
pub struct ProposedStatus {
    /// `status_request.id`.
    pub id: StatusRequestId,
    /// `status_request.resolution`.
    pub resolution: Option<Resolution>,
    /// `status_request.reason`.
    pub reason: String,
    /// Formatted label of `status_request.step_id` when matched in `reads.summaries`.
    pub step_label: Option<String>,
}

impl fmt::Debug for ProposedStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProposedStatus")
            .field("id", &self.id)
            .field("resolution", &self.resolution)
            .field("step_label", &self.step_label)
            .field("reason_bytes", &self.reason.len())
            .finish()
    }
}

/// MOD-136 M2 S5: a coordinator's pending proposal about one suspect citation of the item, as
/// the checklist shows it beside the citation.
///
/// Hand-written [`fmt::Debug`] prints every field but `rationale`, whose length it prints
/// (`StoreReply` redaction invariant).
#[derive(Clone, PartialEq, Eq)]
pub struct ProposedCitation {
    /// The cited requirement.
    pub requirement: RequirementId,
    /// The citation's kind.
    pub kind: CitationKind,
    /// Re-confirm it or amend the requirement.
    pub action: CitationAction,
    /// The requirement draft of an `amend`; `None` for a `reconfirm`.
    pub draft: Option<DraftRef>,
    /// The coordinator's reason, as the store trimmed it.
    pub rationale: String,
}

impl fmt::Debug for ProposedCitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProposedCitation")
            .field("requirement", &self.requirement)
            .field("kind", &self.kind)
            .field("action", &self.action)
            .field("draft", &self.draft)
            .field("rationale_bytes", &self.rationale.len())
            .finish()
    }
}

/// MOD-136 M2 S5: of `proposals`, the newest pending one (by `(created_at, id)`) of each
/// `suspect` citation's `(requirement, kind)`, in `suspect`'s order. A proposal for a citation
/// that is no longer suspect, or that is decided, is dropped, and so is one read at another
/// version than the one the citation's requirement stands at now (`version_seen`): the checklist
/// would show a re-confirm of a text the coordinator never read.
#[must_use]
pub fn proposed_citations(
    suspect: &[ItemCitation],
    proposals: &[CitationProposal],
) -> Vec<ProposedCitation> {
    suspect
        .iter()
        .filter_map(|citation| {
            proposals
                .iter()
                .filter(|proposal| {
                    proposal.status == DraftStatus::Pending
                        && proposal.requirement_id == citation.requirement.id
                        && proposal.kind == citation.kind
                        && proposal.version_seen == citation.requirement.version
                })
                .max_by_key(|proposal| (proposal.created_at, proposal.id))
                .map(|proposal| ProposedCitation {
                    requirement: proposal.requirement_id,
                    kind: proposal.kind,
                    action: proposal.action,
                    draft: proposal.requirement_draft,
                    rationale: proposal.rationale.clone(),
                })
        })
        .collect()
}

/// MOD-154 D6: formats `step_id` against `summaries` in the Runs pane / waiting list label format
/// (`phase position.attempt`, with `/i` or `/j` when fanned, or `phase` alone if unnumbered).
#[must_use]
pub fn step_label(summaries: &[RunSummary], step_id: StepId) -> Option<String> {
    for summary in summaries {
        let Some(step) = summary.steps.iter().find(|step| step.id == step_id) else {
            continue;
        };
        if step.position < 0 {
            return Some(step.phase_name.clone());
        }
        let fanned = summary.steps.iter().any(|sibling| {
            sibling.position == step.position
                && sibling.attempt == step.attempt
                && sibling.fanout_index != 0
        });
        let at = format!("{} {}.{}", step.phase_name, step.position, step.attempt);
        return Some(match (fanned, step.fanout_index) {
            (false, _) => at,
            (true, -1) => format!("{at}/j"),
            (true, index) => format!("{at}/{index}"),
        });
    }
    None
}

/// MOD-135 M3 D1: a pending follow-up draft of the item, as the checklist shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowUp {
    /// The draft row (its `Debug` prints lengths, never text).
    pub draft: Draft,
    /// The target project's slug.
    pub target_slug: String,
    /// The kind's prefix; `None` once the kind is deleted (not acceptable on the checklist).
    pub kind_prefix: Option<String>,
}

impl FollowUp {
    /// Whether the checklist may accept it: its kind still exists (MOD-135 M3 D2).
    #[must_use]
    pub fn acceptable(&self) -> bool {
        self.draft.kind_id.is_some() && self.kind_prefix.is_some()
    }
}

/// The first confirmation's figures, counted over exactly what [`summary`] would write.
///
/// `version` reads only `heads` of this item whose kind is `summary`; `resolution` and `finished`
/// are `checklist.proposed` and `checklist.finished` (MOD-135 M2 D1), and the checklist rides
/// along whole.
/// `links` is the item's one-hop link graph: its live `duplicates` edge from the item and its
/// live `supersedes` edges to it are the standing close-out links (MOD-150 M2 D7). `folders` are
/// the folder trees [`summary`] takes (MOD-145 P17), counted the same way.
#[must_use]
pub fn preview(
    item: &Item,
    checklist: CloseOutChecklist,
    runs: &[RunSummary],
    commits: &[(StepId, Vec<RunStepCommit>)],
    folders: &[(StepId, Vec<RunStepTree>)],
    heads: &[DocumentHead],
    links: &LinkGraph,
) -> Preview {
    let version = heads
        .iter()
        .filter(|head| head.item_id == item.id && head.kind == KIND)
        .map(|head| head.version)
        .max()
        .map_or(1, |latest| latest.saturating_add(1));
    Preview {
        key: item.key.clone(),
        title: item.title.clone(),
        status: item.status,
        finished: checklist.finished,
        resolution: checklist.proposed,
        runs: runs.len(),
        rows: rows(runs, commits, folders, &[]).len(),
        version,
        duplicate_of: links
            .edges
            .iter()
            .find(|edge| edge.kind == LinkKind::Duplicates && edge.from_item_id == item.id)
            .map(|edge| label(item, links, edge.to_item_id)),
        superseded_by: {
            let mut by: Vec<String> = links
                .edges
                .iter()
                .filter(|edge| edge.kind == LinkKind::Supersedes && edge.to_item_id == item.id)
                .map(|edge| label(item, links, edge.from_item_id))
                .collect();
            by.sort();
            by
        },
        checklist,
        follow_ups: Vec::new(),
        status_request: None,
        citation_proposals: Vec::new(),
    }
}

/// MOD-150 M2 D7: how the preview names a linked item: `KEY` in `item`'s project, `slug:KEY`
/// outside it, and the id when the traversal did not reach it.
fn label(item: &Item, links: &LinkGraph, id: ItemId) -> String {
    links.node(id).map_or_else(
        || id.to_string(),
        |node| {
            if node.project_id == item.project_id {
                node.key.clone()
            } else {
                format!("{}:{}", node.project_slug, node.key)
            }
        },
    )
}

/// The close-out summary document (blueprint D208): `kind = "summary"`, `title = "Close-out
/// <key>"`, written by `user` at `at` and produced by no step.
///
/// The body is a heading, one table row per `(step, repo)` whose `after_hash` is `Some`, and one
/// line per run, oldest first. Rows are ordered by the run's `queued_at`, then the step's
/// `(position, attempt, fanout_index)`, then the repo name. A repo missing from `repos` renders
/// its id; a step no listed run carries renders its id as the phase and `-` as its position and
/// attempt, and sorts last.
///
/// MOD-133 D11: `integrations`, the `integration` records of the item's runs, append an
/// `## Integration` table after the run lines, one row per record: the repo's name, the run, the
/// mode, the remote (without userinfo) and target, and the outcome (`landed <short hash>`,
/// `refused: <reason>`, `pending`, or a PR state's wire name). Rows follow the run lines' order,
/// then the repo name. No record writes no section, so the body is byte-identical to a `local`
/// item's. MOD-133 M3 D6: a `pull_request` record keeps `{remote} {target}` (the pull request's
/// base) as its target, and one `pending` with a `landed_hash` reads `` pushed `htui/item/<key>` at
/// <short>; pull request not opened (MOD-134) ``.
///
/// MOD-145 P17: `folders` are the item's folder trees by step (rows whose repo is a plain
/// folder). Each tree of a `done` step is one more table row, sorted as the commit rows are, its
/// `commits` cell `folder: <n> files changed` (`1 file changed`; a `copy` read back),
/// `folder: not copied back` (a `copy` with no count) or `in place` (`local`). No folder tree, the body's bytes are the
/// ones written before MOD-145.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "MOD-133 D11, MOD-145 P17: the integration records and the folder trees are inputs of \
              one pure formatter, each a separate read of the engine's"
)]
pub fn summary(
    item: &Item,
    runs: &[RunSummary],
    commits: &[(StepId, Vec<RunStepCommit>)],
    folders: &[(StepId, Vec<RunStepTree>)],
    repos: &[Repo],
    id: DocumentId,
    user: UserId,
    at: DateTime<Utc>,
    integrations: &[Integration],
) -> NewDocument {
    let mut body = format!("# Close-out {} — {}\n\n", item.key, item.title);
    body.push_str("| repo | position | phase | attempt | commits |\n|---|---|---|---|---|\n");
    for row in rows(runs, commits, folders, repos) {
        body.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            cell(&row.repo),
            row.position,
            cell(&row.phase),
            row.attempt,
            cell(&row.commits),
        ));
    }
    let mut oldest_first: Vec<&RunSummary> = runs.iter().collect();
    oldest_first.sort_by_key(|run| (run.queued_at, run.id));
    if !oldest_first.is_empty() {
        body.push('\n');
    }
    for run in &oldest_first {
        body.push_str(&format!("- {} run {}: {}", run.kind, run.id, run.status));
        if let Some(finished) = run.finished_at {
            body.push_str(&format!(
                ", finished {}",
                finished.format("%Y-%m-%d %H:%M UTC")
            ));
        }
        body.push('\n');
    }
    integration_section(&mut body, &oldest_first, repos, integrations, &item.key);
    NewDocument {
        id,
        item_id: item.id,
        kind: KIND.to_owned(),
        title: format!("Close-out {}", item.key),
        body,
        produced_by_step_id: None,
        created_by: user,
        created_at: at,
    }
}

/// MOD-133 D11: the `## Integration` table, appended to `body` when `integrations` is not empty.
///
/// MOD-133 M3 D6: `item_key` names a `pull_request` record's run branch
/// ([`run_branch_name`]) once it is pushed: `pending` with a `landed_hash`.
fn integration_section(
    body: &mut String,
    oldest_first: &[&RunSummary],
    repos: &[Repo],
    integrations: &[Integration],
    item_key: &str,
) {
    if integrations.is_empty() {
        return;
    }
    let repo_name = |record: &Integration| {
        repos
            .iter()
            .find(|repo| repo.id == record.repo_id)
            .map_or_else(|| record.repo_id.to_string(), |repo| repo.name.clone())
    };
    let mut rows: Vec<(usize, String, RepoId, &Integration)> = integrations
        .iter()
        .map(|record| {
            let run = oldest_first
                .iter()
                .position(|run| run.id == record.run_id)
                .unwrap_or(usize::MAX);
            (run, repo_name(record), record.repo_id, record)
        })
        .collect();
    rows.sort_by(|a, b| (a.0, a.3.run_id, &a.1, a.2).cmp(&(b.0, b.3.run_id, &b.1, b.2)));
    body.push_str(
        "\n## Integration\n\n| repo | run | mode | target | outcome |\n|---|---|---|---|---|\n",
    );
    for (_, repo, _, record) in rows {
        let outcome = integration_outcome(record, item_key);
        body.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            cell(&repo),
            record.run_id,
            record.mode,
            cell(&format!(
                "{} {}",
                redact_remote(&record.remote),
                record.target_branch
            )),
            cell(&outcome),
        ));
    }
}

/// MOD-135 M2 D3: the one wording of an integration record's outcome, the summary's `outcome`
/// cell and the checklist's: `landed <short hash>`, `refused: <reason>`, a `pull_request` record
/// pushed but not opened as `` pushed `htui/item/<item_key>` at <short>; pull request not opened
/// (MOD-134) ``, else the state's wire name (`pending`, `pr_open`, …).
#[must_use]
pub fn integration_outcome(record: &Integration, item_key: &str) -> String {
    match (record.state, record.mode, record.landed_hash.as_deref()) {
        (IntegrationState::Pending, IntegrateMode::PullRequest, Some(hash)) => format!(
            "pushed `{}` at {}; pull request not opened (MOD-134)",
            run_branch_name(item_key).unwrap_or_else(|_| format!("htui/item/{item_key}")),
            short_hash(hash)
        ),
        (IntegrationState::Landed, ..) => format!(
            "landed {}",
            record.landed_hash.as_deref().map_or("?", short_hash)
        ),
        (IntegrationState::Refused, ..) => {
            format!("refused: {}", record.refusal.as_deref().unwrap_or_default())
        }
        (other, ..) => other.as_str().to_owned(),
    }
}

/// Where a row sorts: the run's `queued_at` and id, then the step's `(position, attempt,
/// fanout_index)`.
type RowKey = (DateTime<Utc>, RunId, i32, i32, i32);

/// One line of the commit table, before it is rendered.
struct Row {
    /// `None` for a step no listed run carries, which sorts after every known one.
    key: Option<RowKey>,
    /// The step, which keeps an unknown step's rows together.
    step: StepId,
    /// `repo.name`, or the id when `repos` does not carry it.
    repo: String,
    /// The repo id, the last tie-break.
    repo_id: RepoId,
    /// `run_step.position`, or `-`.
    position: String,
    /// `run_step.phase_name`, or the step id.
    phase: String,
    /// `run_step.attempt`, or `-`.
    attempt: String,
    /// `before_hash..after_hash`, as stored; a folder tree's copy-back (MOD-145 P17).
    commits: String,
}

/// MOD-145 P17: a folder tree's `commits` cell.
fn folder_cell(tree: &RunStepTree) -> String {
    match (tree.mode, tree.files_changed) {
        (Isolation::Local, _) => "in place".to_owned(),
        (_, Some(1)) => "folder: 1 file changed".to_owned(),
        (_, Some(changed)) => format!("folder: {changed} files changed"),
        (_, None) => "folder: not copied back".to_owned(),
    }
}

/// Every `(step, repo)` with an `after_hash`, and (MOD-145 P17) every folder tree of a `done`
/// step, in blueprint D208's order. `repos` only names the rows, so [`preview`] passes none and
/// counts the same rows [`summary`] renders.
fn rows(
    runs: &[RunSummary],
    commits: &[(StepId, Vec<RunStepCommit>)],
    folders: &[(StepId, Vec<RunStepTree>)],
    repos: &[Repo],
) -> Vec<Row> {
    let step_of = |step_id: &StepId| {
        runs.iter().find_map(|run| {
            run.steps
                .iter()
                .find(|step| step.id == *step_id)
                .map(|step| (run, step))
        })
    };
    let name_of = |repo_id: RepoId| {
        repos
            .iter()
            .find(|repo| repo.id == repo_id)
            .map_or_else(|| repo_id.to_string(), |repo| repo.name.clone())
    };
    let mut rows = Vec::new();
    for (step_id, list) in folders {
        let Some((run, step)) =
            step_of(step_id).filter(|(_, step)| step.status == StepStatus::Done)
        else {
            continue;
        };
        for tree in list {
            rows.push(Row {
                key: Some((
                    run.queued_at,
                    run.id,
                    step.position,
                    step.attempt,
                    step.fanout_index,
                )),
                step: *step_id,
                repo: name_of(tree.repo_id),
                repo_id: tree.repo_id,
                position: step.position.to_string(),
                phase: step.phase_name.clone(),
                attempt: step.attempt.to_string(),
                commits: folder_cell(tree),
            });
        }
    }
    for (step_id, list) in commits {
        let step = step_of(step_id);
        for commit in list {
            let Some(after) = &commit.after_hash else {
                continue;
            };
            let repo = name_of(commit.repo_id);
            rows.push(Row {
                key: step.map(|(run, step)| {
                    (
                        run.queued_at,
                        run.id,
                        step.position,
                        step.attempt,
                        step.fanout_index,
                    )
                }),
                step: *step_id,
                repo,
                repo_id: commit.repo_id,
                position: step
                    .map_or_else(|| "-".to_owned(), |(_, step)| step.position.to_string()),
                phase: step
                    .map_or_else(|| step_id.to_string(), |(_, step)| step.phase_name.clone()),
                attempt: step.map_or_else(|| "-".to_owned(), |(_, step)| step.attempt.to_string()),
                commits: format!("{}..{after}", commit.before_hash),
            });
        }
    }
    rows.sort_by(|a, b| {
        (a.key.is_none(), a.key, a.step, &a.repo, a.repo_id).cmp(&(
            b.key.is_none(),
            b.key,
            b.step,
            &b.repo,
            b.repo_id,
        ))
    });
    rows
}

/// A table cell: a `|` or a line break in a name would otherwise split the row.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use htui_core::model::{
        BoxId, CloseOutChecklist, CloseOutFacts, CloseOutRecord, FOLDER_LOCAL_BASE,
        IntegrationState, Isolation, ItemKindId, LinkEdge, LinkNode, ProjectId, RunKind, RunMode,
        RunStatus, RunStepSummary, StepStatus, folder_copy_base,
    };
    use serde_json::json;
    use uuid::Uuid;

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, day, hour, 0, 0)
            .single()
            .expect("a valid fixed instant")
    }

    fn project() -> ProjectId {
        ProjectId::from_uuid(Uuid::from_u128(0x10))
    }

    fn user() -> UserId {
        UserId::from_uuid(Uuid::from_u128(0x20))
    }

    fn item() -> Item {
        Item {
            id: ItemId::from_uuid(Uuid::from_u128(0x30)),
            project_id: project(),
            kind_id: ItemKindId::from_uuid(Uuid::from_u128(0x31)),
            key_prefix: "FEAT".to_owned(),
            key_number: 1,
            key: "FEAT-1".to_owned(),
            title: "Close me".to_owned(),
            body: String::new(),
            status: Status::Open,
            priority: 0,
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            step_graph_id: None,
            target_id: None,
            version: 1,
            created_by: user(),
            created_at: at(1, 9),
            updated_at: at(1, 9),
            closed_at: None,
            resolution: None,
        }
    }

    fn step_id(n: u128) -> StepId {
        StepId::from_uuid(Uuid::from_u128(0x100 + n))
    }

    fn repo_id(n: u128) -> RepoId {
        RepoId::from_uuid(Uuid::from_u128(0x200 + n))
    }

    fn run_id(n: u128) -> RunId {
        RunId::from_uuid(Uuid::from_u128(0x300 + n))
    }

    fn step(
        n: u128,
        position: i32,
        attempt: i32,
        fanout_index: i32,
        phase: &str,
    ) -> RunStepSummary {
        RunStepSummary {
            id: step_id(n),
            position,
            attempt,
            fanout_index,
            phase_name: phase.to_owned(),
            agent_id: None,
            model: None,
            status: StepStatus::Done,
            gate_outcome: None,
            started_at: None,
            finished_at: None,
            prompt_tokens: None,
            trimmed: false,
            usage: None,
            selected: None,
            exit_code: None,
            verify_outcome: None,
            promoted_at: None,
            agent_name: None,
            gate_note: None,
            opening: None,
        }
    }

    fn run(
        n: u128,
        queued_at: DateTime<Utc>,
        status: RunStatus,
        finished_at: Option<DateTime<Utc>>,
        steps: Vec<RunStepSummary>,
    ) -> RunSummary {
        RunSummary {
            id: run_id(n),
            item_id: Some(item().id),
            project_id: project(),
            kind: RunKind::Graph,
            mode: RunMode::Manual,
            status,
            target_box_id: BoxId::from_uuid(Uuid::from_u128(0x40)),
            target_id: None,
            target_name: None,
            target_source: None,
            executing_box_id: None,
            box_hostname: "dev-01".to_owned(),
            queued_at,
            started_at: None,
            finished_at,
            failure: None,
            steps,
            parent_run_id: None,
            parent_step_id: None,
        }
    }

    fn repo(n: u128, name: &str) -> Repo {
        Repo {
            id: repo_id(n),
            project_id: project(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: n == 1,
            created_at: at(1, 9),
            updated_at: at(1, 9),
            integrate: None,
            archived_at: None,
            vcs: htui_core::model::Vcs::Git,
        }
    }

    fn commit(step: u128, repo: u128, before: &str, after: Option<&str>) -> RunStepCommit {
        RunStepCommit {
            run_step_id: step_id(step),
            repo_id: repo_id(repo),
            before_hash: before.to_owned(),
            after_hash: after.map(str::to_owned),
        }
    }

    fn head(version: i32, kind: &str) -> DocumentHead {
        DocumentHead {
            id: DocumentId::from_uuid(Uuid::from_u128(0x500 + u128::from(version.unsigned_abs()))),
            item_id: item().id,
            kind: kind.to_owned(),
            version,
            title: "Close-out FEAT-1".to_owned(),
            produced_by_step_id: None,
            created_by: user(),
            created_at: at(1, 9),
        }
    }

    fn write(
        runs: &[RunSummary],
        commits: &[(StepId, Vec<RunStepCommit>)],
        repos: &[Repo],
    ) -> NewDocument {
        write_with(runs, commits, repos, &[])
    }

    fn write_with(
        runs: &[RunSummary],
        commits: &[(StepId, Vec<RunStepCommit>)],
        repos: &[Repo],
        integrations: &[Integration],
    ) -> NewDocument {
        write_folders(runs, commits, &[], repos, integrations)
    }

    fn write_folders(
        runs: &[RunSummary],
        commits: &[(StepId, Vec<RunStepCommit>)],
        folders: &[(StepId, Vec<RunStepTree>)],
        repos: &[Repo],
        integrations: &[Integration],
    ) -> NewDocument {
        summary(
            &item(),
            runs,
            commits,
            folders,
            repos,
            DocumentId::from_uuid(Uuid::from_u128(0x600)),
            user(),
            at(3, 8),
            integrations,
        )
    }

    /// One `integration` record of run `run` in repo `repo`, in `state`.
    fn record(run: u128, repo: u128, state: IntegrationState) -> Integration {
        Integration {
            run_id: run_id(run),
            repo_id: repo_id(repo),
            project_id: project(),
            mode: IntegrateMode::Push,
            remote: "https://bot:secret@forge.example/o/htui.git".to_owned(),
            target_branch: "main".to_owned(),
            state,
            refusal: (state == IntegrationState::Refused)
                .then(|| "non_fast_forward: main on the remote has moved".to_owned()),
            landed_hash: (state == IntegrationState::Landed)
                .then(|| "0123456789abcdef0123456789abcdef01234567".to_owned()),
            pr_ref: None,
            pr_url: None,
            created_at: at(2, 12),
            updated_at: at(2, 12),
        }
    }

    /// [`item`]'s close-out checklist: no run with `None`, else one graph run `run_id(9)` of a
    /// `code` last phase at `status`, with one record per state in repo `n + 1`.
    fn checklist(latest: Option<(RunStatus, &[IntegrationState])>) -> CloseOutChecklist {
        let mut runs = Vec::new();
        let mut records = Vec::new();
        if let Some((status, states)) = latest {
            let mut run = htui_core::fixtures::demo_data().runs.remove(0);
            run.id = run_id(9);
            run.item_id = Some(item().id);
            run.project_id = project();
            run.kind = RunKind::Graph;
            run.status = status;
            run.queued_at = at(2, 10);
            run.graph_snapshot =
                Some(json!({ "phases": [{ "position": 0, "output_kind": "code" }] }));
            records = (1..)
                .zip(states)
                .map(|(n, &state)| CloseOutRecord {
                    record: record(9, n, state),
                    repo_name: format!("repo-{n}"),
                    run_queued_at: run.queued_at,
                })
                .collect();
            runs.push(run);
        }
        CloseOutChecklist::assemble(CloseOutFacts {
            item: item(),
            runs,
            records,
            citations: Vec::new(),
            children: Vec::new(),
        })
    }

    /// MOD-135 M2 D1: the preview starts on the checklist's landed-aware proposal: a done run
    /// whose record is still `pending` proposes `withdrawn`, and neither success resolution is
    /// closable.
    #[test]
    fn the_preview_starts_on_the_checklists_proposal() {
        let checklist = checklist(Some((RunStatus::Done, &[IntegrationState::Pending])));
        let shown = preview(&item(), checklist.clone(), &[], &[], &[], &[], &unlinked());
        assert_eq!(
            (shown.resolution, shown.finished),
            (Resolution::Withdrawn, true)
        );
        assert!(
            !shown.checklist.closable.contains(&Resolution::Done)
                && !shown.checklist.closable.contains(&Resolution::Concluded),
            "{:?}",
            shown.checklist.closable
        );
        assert_eq!(shown.checklist, checklist);
    }

    /// MOD-135 M2 D3: one wording of an integration outcome, the summary's and the checklist's.
    #[test]
    fn integration_outcome_words_each_state() {
        let pushed = Integration {
            mode: IntegrateMode::PullRequest,
            landed_hash: Some("fedcba9876543210fedcba9876543210fedcba98".to_owned()),
            ..record(1, 1, IntegrationState::Pending)
        };
        let outcomes: Vec<String> = [
            record(1, 1, IntegrationState::Landed),
            record(1, 1, IntegrationState::Refused),
            record(1, 1, IntegrationState::Pending),
            pushed,
            record(1, 1, IntegrationState::PrOpen),
        ]
        .iter()
        .map(|record| integration_outcome(record, "FEAT-1"))
        .collect();
        assert_eq!(
            outcomes,
            [
                "landed 0123456",
                "refused: non_fast_forward: main on the remote has moved",
                "pending",
                "pushed `htui/item/FEAT-1` at fedcba9; pull request not opened (MOD-134)",
                "pr_open",
            ]
        );
    }

    /// MOD-133 D11: the integration section follows the run lines, one row per record, oldest
    /// run first and by repo name; the remote is shown without its userinfo.
    #[test]
    fn the_summary_lists_each_integration_record_after_the_runs() {
        let runs = [
            run(
                2,
                at(2, 14),
                RunStatus::Done,
                Some(at(2, 16)),
                vec![step(2, 1, 1, 0, "implement")],
            ),
            run(
                1,
                at(2, 10),
                RunStatus::Done,
                Some(at(2, 12)),
                vec![step(1, 1, 1, 0, "implement")],
            ),
        ];
        let commits = [(step_id(1), vec![commit(1, 1, "0a1b2c3", Some("9f8e7d6"))])];
        let repos = [repo(1, "htui"), repo(2, "docs")];
        let integrations = [
            record(2, 1, IntegrationState::Pending),
            record(1, 1, IntegrationState::Landed),
            record(1, 2, IntegrationState::Refused),
            record(2, 2, IntegrationState::PrOpen),
        ];

        let doc = write_with(&runs, &commits, &repos, &integrations);

        assert_eq!(
            doc.body,
            format!(
                "# Close-out FEAT-1 — Close me\n\
                 \n\
                 | repo | position | phase | attempt | commits |\n\
                 |---|---|---|---|---|\n\
                 | htui | 1 | implement | 1 | 0a1b2c3..9f8e7d6 |\n\
                 \n\
                 - graph run {r1}: done, finished 2026-09-02 12:00 UTC\n\
                 - graph run {r2}: done, finished 2026-09-02 16:00 UTC\n\
                 \n\
                 ## Integration\n\
                 \n\
                 | repo | run | mode | target | outcome |\n\
                 |---|---|---|---|---|\n\
                 | docs | {r1} | push | https://forge.example/o/htui.git main | refused: \
                 non_fast_forward: main on the remote has moved |\n\
                 | htui | {r1} | push | https://forge.example/o/htui.git main | landed 0123456 |\n\
                 | docs | {r2} | push | https://forge.example/o/htui.git main | pr_open |\n\
                 | htui | {r2} | push | https://forge.example/o/htui.git main | pending |\n",
                r1 = run_id(1),
                r2 = run_id(2),
            ),
        );
        assert!(!doc.body.contains("secret"), "no userinfo is written");
    }

    /// MOD-133 D11: no record, today's bytes exactly.
    #[test]
    fn no_integration_record_keeps_the_summary_byte_identical() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "implement")],
        )];
        let commits = [(step_id(1), vec![commit(1, 1, "0a1b2c3", Some("9f8e7d6"))])];
        let repos = [repo(1, "htui")];
        assert_eq!(
            write_with(&runs, &commits, &repos, &[]).body,
            format!(
                "# Close-out FEAT-1 — Close me\n\
                 \n\
                 | repo | position | phase | attempt | commits |\n\
                 |---|---|---|---|---|\n\
                 | htui | 1 | implement | 1 | 0a1b2c3..9f8e7d6 |\n\
                 \n\
                 - graph run {}: done, finished 2026-09-02 12:00 UTC\n",
                run_id(1)
            )
        );
    }

    /// MOD-133 M3 D6: a `pull_request` row keeps the PR base in its target cell and reads its
    /// pushed run branch while it waits for MOD-134; one not pushed yet reads `pending`.
    #[test]
    fn a_pull_request_row_reads_its_pushed_branch() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "implement")],
        )];
        let commits = [(step_id(1), vec![commit(1, 1, "0a1b2c3", Some("9f8e7d6"))])];
        let repos = [repo(1, "htui"), repo(2, "docs")];
        let pushed = Integration {
            mode: IntegrateMode::PullRequest,
            landed_hash: Some("fedcba9876543210fedcba9876543210fedcba98".to_owned()),
            ..record(1, 1, IntegrationState::Pending)
        };
        let waiting = Integration {
            mode: IntegrateMode::PullRequest,
            ..record(1, 2, IntegrationState::Pending)
        };

        let doc = write_with(&runs, &commits, &repos, &[pushed, waiting]);

        assert_eq!(
            table_rows(doc.body.split("## Integration").nth(1).unwrap_or_default()),
            [
                format!(
                    "| docs | {} | pull_request | https://forge.example/o/htui.git main | pending |",
                    run_id(1)
                ),
                format!(
                    "| htui | {} | pull_request | https://forge.example/o/htui.git main | pushed \
                     `htui/item/FEAT-1` at fedcba9; pull request not opened (MOD-134) |",
                    run_id(1)
                ),
            ]
        );
    }

    /// MOD-133 M3 D6: `push` and `local` rows keep their bytes; a `landed_hash` on a `pending`
    /// row of either mode is not read as a pushed run branch.
    #[test]
    fn push_and_local_rows_keep_their_bytes() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "implement")],
        )];
        let repos = [repo(1, "htui"), repo(2, "docs"), repo(3, "web")];
        let pending_push = Integration {
            landed_hash: Some("fedcba9876543210fedcba9876543210fedcba98".to_owned()),
            ..record(1, 1, IntegrationState::Pending)
        };
        let local = Integration {
            mode: IntegrateMode::Local,
            ..record(1, 2, IntegrationState::Landed)
        };
        let landed_push = record(1, 3, IntegrationState::Landed);

        let doc = write_with(&runs, &[], &repos, &[pending_push, local, landed_push]);

        assert_eq!(
            table_rows(doc.body.split("## Integration").nth(1).unwrap_or_default()),
            [
                format!(
                    "| docs | {} | local | https://forge.example/o/htui.git main | landed 0123456 |",
                    run_id(1)
                ),
                format!(
                    "| htui | {} | push | https://forge.example/o/htui.git main | pending |",
                    run_id(1)
                ),
                format!(
                    "| web | {} | push | https://forge.example/o/htui.git main | landed 0123456 |",
                    run_id(1)
                ),
            ]
        );
    }

    /// A folder's `run_step_tree` row of step `step` in repo `repo`.
    fn folder_tree(
        step: u128,
        repo: u128,
        mode: Isolation,
        files_changed: Option<i32>,
    ) -> RunStepTree {
        RunStepTree {
            run_step_id: step_id(step),
            repo_id: repo_id(repo),
            mode,
            path: format!("/scratch/{step}/{repo}"),
            base_ref: if mode == Isolation::Local {
                FOLDER_LOCAL_BASE.to_owned()
            } else {
                folder_copy_base("00ff")
            },
            dirty: false,
            files_changed,
        }
    }

    /// MOD-145 P17: a folder tree of a `done` step is one row of the commit table: a copy read
    /// back reads its count, one never read back `not copied back`, one worked in place `in
    /// place`; a folder of a step that is not `done` has no row, and the git rows keep theirs.
    /// The preview counts the same rows.
    #[test]
    fn a_folder_tree_of_a_done_step_is_one_row() {
        let mut failed = step(4, 4, 1, 0, "review");
        failed.status = StepStatus::Failed;
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![
                step(1, 1, 1, 0, "plan"),
                step(2, 2, 1, 0, "implement"),
                step(3, 3, 1, 0, "fix"),
                failed,
            ],
        )];
        let commits = [(step_id(2), vec![commit(2, 1, "aaa0001", Some("bbb0001"))])];
        let folders = [
            (
                step_id(1),
                vec![folder_tree(1, 2, Isolation::Copy, Some(2))],
            ),
            (step_id(2), vec![folder_tree(2, 2, Isolation::Copy, None)]),
            (step_id(3), vec![folder_tree(3, 2, Isolation::Local, None)]),
            (
                step_id(4),
                vec![folder_tree(4, 2, Isolation::Copy, Some(5))],
            ),
        ];
        let repos = [repo(1, "htui"), repo(2, "notes")];

        let doc = write_folders(&runs, &commits, &folders, &repos, &[]);

        assert_eq!(
            table_rows(&doc.body),
            [
                "| notes | 1 | plan | 1 | folder: 2 files changed |",
                "| htui | 2 | implement | 1 | aaa0001..bbb0001 |",
                "| notes | 2 | implement | 1 | folder: not copied back |",
                "| notes | 3 | fix | 1 | in place |",
            ],
            "{}",
            doc.body
        );
        let shown = preview(
            &item(),
            checklist(Some((RunStatus::Done, &[]))),
            &runs,
            &commits,
            &folders,
            &[],
            &unlinked(),
        );
        assert_eq!(shown.rows, 4);
    }

    /// MOD-145 F2 O-L7: one file is singular, every other count plural.
    #[test]
    fn a_folder_cell_counts_files_in_the_singular_and_the_plural() {
        let cell = |changed| folder_cell(&folder_tree(1, 2, Isolation::Copy, Some(changed)));
        assert_eq!(cell(1), "folder: 1 file changed");
        assert_eq!(cell(0), "folder: 0 files changed");
        assert_eq!(cell(2), "folder: 2 files changed");
    }

    /// MOD-145 P17 (MOD-133 D11's rule): no folder tree, the body's bytes are today's.
    #[test]
    fn no_folder_tree_keeps_the_summary_byte_identical() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "implement")],
        )];
        let commits = [(step_id(1), vec![commit(1, 1, "0a1b2c3", Some("9f8e7d6"))])];
        let repos = [repo(1, "htui")];
        assert_eq!(
            write_folders(&runs, &commits, &[(step_id(1), Vec::new())], &repos, &[]).body,
            write(&runs, &commits, &repos).body
        );
        assert_eq!(
            write(&runs, &commits, &repos).body,
            format!(
                "# Close-out FEAT-1 — Close me\n\
                 \n\
                 | repo | position | phase | attempt | commits |\n\
                 |---|---|---|---|---|\n\
                 | htui | 1 | implement | 1 | 0a1b2c3..9f8e7d6 |\n\
                 \n\
                 - graph run {}: done, finished 2026-09-02 12:00 UTC\n",
                run_id(1)
            )
        );
    }

    /// The commit table's body rows: every `| …` line but the header and the separator.
    fn table_rows(body: &str) -> Vec<&str> {
        body.lines()
            .filter(|line| line.starts_with("| ") && !line.starts_with("| repo |"))
            .collect()
    }

    #[test]
    fn one_row_per_repo_and_step_with_an_after_hash() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "plan"), step(2, 2, 1, 0, "implement")],
        )];
        let commits = [
            (
                step_id(1),
                vec![
                    commit(1, 1, "aaa0001", Some("bbb0001")),
                    commit(1, 2, "ccc0001", Some("ddd0001")),
                ],
            ),
            (step_id(2), vec![commit(2, 1, "bbb0001", Some("eee0001"))]),
        ];
        let repos = [repo(1, "htui"), repo(2, "docs")];

        let doc = write(&runs, &commits, &repos);
        let rows = table_rows(&doc.body);

        assert_eq!(
            rows,
            [
                "| docs | 1 | plan | 1 | ccc0001..ddd0001 |",
                "| htui | 1 | plan | 1 | aaa0001..bbb0001 |",
                "| htui | 2 | implement | 1 | bbb0001..eee0001 |",
            ],
            "one row per (step, repo), hashes as stored:\n{}",
            doc.body
        );
    }

    #[test]
    fn a_step_that_committed_nothing_has_no_row() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![
                step(1, 1, 1, 0, "plan"),
                step(2, 2, 1, 0, "implement"),
                step(3, 3, 1, 0, "review"),
            ],
        )];
        let commits = [
            // A tree that was prepared but never committed: `after_hash` is `None`.
            (step_id(1), vec![commit(1, 1, "aaa0001", None)]),
            (step_id(2), vec![commit(2, 1, "aaa0001", Some("fff0002"))]),
            // A step with no `run_step_commit` row at all.
            (step_id(3), Vec::new()),
        ];
        let repos = [repo(1, "htui")];

        let doc = write(&runs, &commits, &repos);

        assert_eq!(
            table_rows(&doc.body),
            ["| htui | 2 | implement | 1 | aaa0001..fff0002 |"],
            "{}",
            doc.body
        );
    }

    #[test]
    fn rows_are_in_position_attempt_repo_order() {
        // The older run is listed second on purpose: `ReadStore::runs` answers newest first.
        let runs = [
            run(
                2,
                at(2, 14),
                RunStatus::Done,
                Some(at(2, 16)),
                vec![step(20, 1, 1, 0, "implement")],
            ),
            run(
                1,
                at(2, 10),
                RunStatus::Failed,
                Some(at(2, 11)),
                vec![
                    step(10, 2, 1, 1, "implement"),
                    step(11, 2, 1, 0, "implement"),
                    step(12, 1, 2, 0, "plan"),
                    step(13, 1, 1, 0, "plan"),
                ],
            ),
        ];
        // Shuffled, and each step committed to both repos: the order is the module's, not the
        // input's.
        let commits = [
            (
                step_id(20),
                vec![
                    commit(20, 1, "r2a", Some("r2b")),
                    commit(20, 2, "r2c", Some("r2d")),
                ],
            ),
            (step_id(10), vec![commit(10, 1, "f1a", Some("f1b"))]),
            (
                step_id(12),
                vec![
                    commit(12, 1, "p2a", Some("p2b")),
                    commit(12, 2, "p2c", Some("p2d")),
                ],
            ),
            (step_id(11), vec![commit(11, 3, "f0a", Some("f0b"))]),
            (step_id(13), vec![commit(13, 2, "p1a", Some("p1b"))]),
        ];
        // Repo 3 is not in the list, so its row renders the id.
        let repos = [repo(1, "omega"), repo(2, "alpha")];

        let doc = write(&runs, &commits, &repos);

        assert_eq!(
            table_rows(&doc.body),
            [
                "| alpha | 1 | plan | 1 | p1a..p1b |".to_owned(),
                "| alpha | 1 | plan | 2 | p2c..p2d |".to_owned(),
                "| omega | 1 | plan | 2 | p2a..p2b |".to_owned(),
                format!("| {} | 2 | implement | 1 | f0a..f0b |", repo_id(3)),
                "| omega | 2 | implement | 1 | f1a..f1b |".to_owned(),
                "| alpha | 1 | implement | 1 | r2c..r2d |".to_owned(),
                "| omega | 1 | implement | 1 | r2a..r2b |".to_owned(),
            ],
            "run queued_at, then (position, attempt, fanout_index), then repo name:\n{}",
            doc.body
        );
        let lines: Vec<&str> = doc.body.lines().filter(|l| l.starts_with("- ")).collect();
        assert_eq!(
            lines,
            [
                format!(
                    "- graph run {}: failed, finished 2026-09-02 11:00 UTC",
                    run_id(1)
                ),
                format!(
                    "- graph run {}: done, finished 2026-09-02 16:00 UTC",
                    run_id(2)
                ),
            ],
            "run lines are oldest first"
        );
    }

    #[test]
    fn the_summary_is_kind_summary_produced_by_nobody() {
        let runs = [
            run(
                2,
                at(2, 14),
                RunStatus::Cancelled,
                None,
                vec![step(2, 1, 1, 0, "implement")],
            ),
            run(
                1,
                at(2, 10),
                RunStatus::Done,
                Some(at(2, 12)),
                vec![step(1, 2, 1, 0, "implement")],
            ),
        ];
        let commits = [(step_id(1), vec![commit(1, 1, "0a1b2c3", Some("9f8e7d6"))])];
        let repos = [repo(1, "htui")];

        let doc = write(&runs, &commits, &repos);

        assert_eq!(doc.id, DocumentId::from_uuid(Uuid::from_u128(0x600)));
        assert_eq!(doc.item_id, item().id);
        assert_eq!(doc.kind, "summary");
        assert_eq!(doc.title, "Close-out FEAT-1");
        assert_eq!(
            doc.produced_by_step_id, None,
            "written by hand, not by a step"
        );
        assert_eq!(doc.created_by, user());
        assert_eq!(doc.created_at, at(3, 8));
        assert_eq!(
            doc.body,
            format!(
                "# Close-out FEAT-1 — Close me\n\
                 \n\
                 | repo | position | phase | attempt | commits |\n\
                 |---|---|---|---|---|\n\
                 | htui | 2 | implement | 1 | 0a1b2c3..9f8e7d6 |\n\
                 \n\
                 - graph run {}: done, finished 2026-09-02 12:00 UTC\n\
                 - graph run {}: cancelled\n",
                run_id(1),
                run_id(2)
            ),
            "blueprint D208's body"
        );
    }

    #[test]
    fn the_preview_counts_what_the_summary_holds() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![step(1, 1, 1, 0, "plan"), step(2, 2, 1, 0, "implement")],
        )];
        let commits = [
            (
                step_id(1),
                vec![commit(1, 1, "a", Some("b")), commit(1, 2, "c", None)],
            ),
            (step_id(2), vec![commit(2, 1, "b", Some("d"))]),
        ];
        let repos = [repo(1, "htui"), repo(2, "docs")];
        let doc = write(&runs, &commits, &repos);

        let done = checklist(Some((RunStatus::Done, &[])));
        let first = preview(
            &item(),
            done.clone(),
            &runs,
            &commits,
            &[],
            &[],
            &unlinked(),
        );
        assert_eq!(
            first,
            Preview {
                key: "FEAT-1".to_owned(),
                title: "Close me".to_owned(),
                status: Status::Open,
                finished: true,
                resolution: Resolution::Done,
                runs: 1,
                rows: table_rows(&doc.body).len(),
                version: 1,
                duplicate_of: None,
                superseded_by: Vec::new(),
                checklist: done.clone(),
                follow_ups: Vec::new(),
                status_request: None,
                citation_proposals: Vec::new(),
            }
        );
        assert_eq!(first.rows, 2);

        // Another kind's versions are not the summary's.
        let heads = [head(1, "summary"), head(2, "summary"), head(7, "plan")];
        assert_eq!(
            preview(&item(), done, &runs, &commits, &[], &heads, &unlinked()).version,
            3
        );
    }

    /// The item's own graph node, alone: no link stands.
    fn unlinked() -> LinkGraph {
        LinkGraph {
            root: item().id,
            nodes: vec![node(item().id, project(), "htui", "FEAT-1", 0)],
            edges: Vec::new(),
            documents: vec![],
        }
    }

    fn node(item_id: ItemId, project_id: ProjectId, slug: &str, key: &str, depth: u8) -> LinkNode {
        LinkNode {
            item_id,
            project_id,
            project_slug: slug.to_owned(),
            key: key.to_owned(),
            title: format!("{key} title"),
            status: Status::Open,
            depth,
            latest_run_status: None,
            latest_run_landing: None,
        }
    }

    fn edge(from_item_id: ItemId, kind: LinkKind, to_item_id: ItemId) -> LinkEdge {
        LinkEdge {
            from_item_id,
            to_item_id,
            kind,
        }
    }

    /// MOD-150 M2 D7: the preview carries the standing `duplicates` link from the item and every
    /// `supersedes` link to it, sorted, as `KEY` in the item's project and `slug:KEY` outside it.
    /// Other kinds, and links of the item's neighbours, are not the item's close-out links.
    #[test]
    fn the_preview_carries_the_standing_links() {
        let me = item().id;
        let other = ProjectId::from_uuid(Uuid::from_u128(0x11));
        let canonical = ItemId::from_uuid(Uuid::from_u128(0x50));
        let (late, early, relates) = (
            ItemId::from_uuid(Uuid::from_u128(0x51)),
            ItemId::from_uuid(Uuid::from_u128(0x52)),
            ItemId::from_uuid(Uuid::from_u128(0x53)),
        );
        let graph = LinkGraph {
            root: me,
            nodes: vec![
                node(me, project(), "htui", "FEAT-1", 0),
                node(canonical, other, "agy", "FIX-3", 1),
                node(late, project(), "htui", "TOOL-9", 1),
                node(early, project(), "htui", "ANA-2", 1),
                node(relates, project(), "htui", "FEAT-7", 1),
            ],
            edges: vec![
                edge(me, LinkKind::Duplicates, canonical),
                edge(late, LinkKind::Supersedes, me),
                edge(early, LinkKind::Supersedes, me),
                edge(me, LinkKind::Supersedes, relates),
                edge(relates, LinkKind::Duplicates, me),
                edge(me, LinkKind::Relates, relates),
                edge(relates, LinkKind::Supersedes, canonical),
            ],
            documents: vec![],
        };
        let shown = preview(&item(), checklist(None), &[], &[], &[], &[], &graph);
        assert_eq!(
            (shown.duplicate_of.as_deref(), shown.superseded_by),
            (
                Some("agy:FIX-3"),
                vec!["ANA-2".to_owned(), "TOOL-9".to_owned()]
            ),
            "the canonical outside the project is qualified; the supersessors sort"
        );
        assert_eq!(
            preview(&item(), checklist(None), &[], &[], &[], &[], &unlinked()),
            Preview {
                key: "FEAT-1".to_owned(),
                title: "Close me".to_owned(),
                status: Status::Open,
                finished: false,
                resolution: Resolution::Withdrawn,
                runs: 0,
                rows: 0,
                version: 1,
                duplicate_of: None,
                superseded_by: Vec::new(),
                checklist: checklist(None),
                follow_ups: Vec::new(),
                status_request: None,
                citation_proposals: Vec::new(),
            },
            "no link stands"
        );
    }

    /// MOD-154 D6: `ProposedStatus`'s `Debug` prints `id`, `resolution`, `step_label`, and
    /// `reason_bytes`, never the `reason` text itself.
    #[test]
    fn proposed_status_debug_prints_reason_bytes_and_not_text() {
        let id = StatusRequestId::new();
        let proposed = ProposedStatus {
            id,
            resolution: Some(Resolution::Done),
            reason: "secret-closeout-reason".to_owned(),
            step_label: Some("plan 0.1".to_owned()),
        };
        let printed = format!("{proposed:?}");
        assert!(
            !printed.contains("secret-closeout-reason"),
            "reason text leaked: {printed}"
        );
        for shown in [
            id.to_string(),
            "resolution: Some(Done)".to_owned(),
            "step_label: Some(\"plan 0.1\")".to_owned(),
            "reason_bytes: 22".to_owned(),
        ] {
            assert!(printed.contains(&shown), "`{shown}` missing: {printed}");
        }
    }

    /// A suspect citation of the fixture requirement `requirement`, of `kind`.
    fn suspect_citation(requirement: RequirementId, kind: CitationKind) -> ItemCitation {
        let requirement = htui_core::fixtures::demo_data()
            .requirements
            .into_iter()
            .find(|row| row.id == requirement)
            .expect("the fixture holds the requirement");
        ItemCitation {
            requirement,
            kind,
            requirement_version: 0,
            proposed_by_step_id: None,
            suspect: true,
        }
    }

    /// A proposal of `status` for `(requirement, kind)`, proposed at `hour` of day 2 with the
    /// id `n`.
    fn citation_proposal(
        n: u128,
        requirement: RequirementId,
        kind: CitationKind,
        hour: u32,
        status: DraftStatus,
    ) -> CitationProposal {
        CitationProposal {
            id: htui_core::model::CitationProposalId::from_uuid(Uuid::from_u128(0x400 + n)),
            item_id: item().id,
            requirement_id: requirement,
            kind,
            version_seen: 2,
            action: CitationAction::Reconfirm,
            requirement_draft: None,
            rationale: format!("rationale {n}"),
            run_id: run_id(1),
            step_id: Some(step_id(1)),
            status,
            decided_by: None,
            decided_at: None,
            created_at: at(2, hour),
        }
    }

    /// MOD-136 M2 S5: of several proposals the newest pending one of each suspect citation's
    /// `(requirement, kind)` rides along, in the citations' order; the id breaks a tie in time;
    /// a decided proposal, one for another kind of the requirement, one for a requirement that
    /// is not suspect, and an amend's draft reference are each as the rule says.
    #[test]
    fn the_newest_pending_proposal_of_each_suspect_citation_rides_along() {
        use htui_core::fixtures::ids;
        let suspect = [
            suspect_citation(ids::REQ_ENT_1, CitationKind::Addresses),
            suspect_citation(ids::REQ_ENT_1, CitationKind::Reserves),
            suspect_citation(ids::REQ_ENT_2, CitationKind::Addresses),
        ];
        let draft = DraftRef {
            number: 7,
            id: htui_core::model::DraftId::from_uuid(Uuid::from_u128(0x500)),
        };
        let proposals = [
            citation_proposal(
                1,
                ids::REQ_ENT_1,
                CitationKind::Addresses,
                9,
                DraftStatus::Pending,
            ),
            citation_proposal(
                2,
                ids::REQ_ENT_1,
                CitationKind::Addresses,
                11,
                DraftStatus::Pending,
            ),
            // Newer than both, but decided: no longer a proposal.
            citation_proposal(
                3,
                ids::REQ_ENT_1,
                CitationKind::Addresses,
                12,
                DraftStatus::Rejected,
            ),
            // Proposals `4` and `5` share an instant: the larger id is the newer.
            citation_proposal(
                4,
                ids::REQ_ENT_1,
                CitationKind::Reserves,
                10,
                DraftStatus::Pending,
            ),
            CitationProposal {
                action: CitationAction::Amend,
                requirement_draft: Some(draft),
                ..citation_proposal(
                    5,
                    ids::REQ_ENT_1,
                    CitationKind::Reserves,
                    10,
                    DraftStatus::Pending,
                )
            },
            // A citation the checklist does not list as suspect.
            citation_proposal(
                6,
                ids::REQ_STO_1,
                CitationKind::Addresses,
                9,
                DraftStatus::Pending,
            ),
        ];
        assert_eq!(
            proposed_citations(&suspect, &proposals),
            [
                ProposedCitation {
                    requirement: ids::REQ_ENT_1,
                    kind: CitationKind::Addresses,
                    action: CitationAction::Reconfirm,
                    draft: None,
                    rationale: "rationale 2".to_owned(),
                },
                ProposedCitation {
                    requirement: ids::REQ_ENT_1,
                    kind: CitationKind::Reserves,
                    action: CitationAction::Amend,
                    draft: Some(draft),
                    rationale: "rationale 5".to_owned(),
                },
            ],
            "the newest pending of `(ENT-1, addresses)` and `(ENT-1, reserves)`, none for ENT-2 \
             (no proposal) or STO-1 (not suspect)"
        );
        assert!(
            proposed_citations(&[], &proposals).is_empty(),
            "nothing suspect"
        );
        assert!(
            proposed_citations(&suspect, &[]).is_empty(),
            "nothing proposed"
        );
    }

    /// MOD-136 M2 F2: a proposal read at another version than the one the citation's requirement
    /// stands at now is dropped; of two pending proposals the newest read at that version wins, a
    /// stale one newer than it or not.
    #[test]
    fn a_proposal_read_at_another_version_is_dropped() {
        use htui_core::fixtures::ids;
        let suspect = [suspect_citation(ids::REQ_ENT_1, CitationKind::Addresses)];
        let head = suspect[0].requirement.version;
        let read_at = |n: u128, hour: u32, version: i32| CitationProposal {
            version_seen: version,
            ..citation_proposal(
                n,
                ids::REQ_ENT_1,
                CitationKind::Addresses,
                hour,
                DraftStatus::Pending,
            )
        };
        for version in [head - 1, head + 1] {
            assert!(
                proposed_citations(&suspect, &[read_at(1, 9, version)]).is_empty(),
                "read at {version}, the requirement stands at {head}"
            );
        }
        let rationales = |proposals: &[CitationProposal]| -> Vec<String> {
            proposed_citations(&suspect, proposals)
                .into_iter()
                .map(|shown| shown.rationale)
                .collect()
        };
        assert_eq!(
            rationales(&[read_at(1, 9, head), read_at(2, 12, head - 1)]),
            ["rationale 1"],
            "the stale one is newer, and still dropped"
        );
        assert_eq!(
            rationales(&[
                read_at(1, 9, head),
                read_at(2, 12, head - 1),
                read_at(3, 11, head),
            ]),
            ["rationale 3"],
            "the newest of those read at the head"
        );
    }

    /// MOD-136 M2 S5: `ProposedCitation`'s `Debug` prints the rationale's length, never its text.
    #[test]
    fn proposed_citation_debug_prints_rationale_bytes_and_not_text() {
        let proposed = ProposedCitation {
            requirement: htui_core::fixtures::ids::REQ_ENT_1,
            kind: CitationKind::Addresses,
            action: CitationAction::Reconfirm,
            draft: None,
            rationale: "secret-citation-rationale".to_owned(),
        };
        let printed = format!("{proposed:?}");
        assert!(
            !printed.contains("secret-citation-rationale"),
            "rationale text leaked: {printed}"
        );
        for shown in [
            "kind: Addresses",
            "action: Reconfirm",
            "draft: None",
            "rationale_bytes: 25",
        ] {
            assert!(printed.contains(shown), "`{shown}` missing: {printed}");
        }
    }

    #[test]
    fn step_label_formats_numbered_fanned_and_unnumbered_steps() {
        let runs = [run(
            1,
            at(2, 10),
            RunStatus::Done,
            Some(at(2, 12)),
            vec![
                step(1, 0, 1, 0, "plan"),
                step(2, 1, 1, 0, "research"),
                step(3, 1, 1, -1, "research"),
                step(4, -4, 1, 0, "capture"),
            ],
        )];
        assert_eq!(step_label(&runs, step_id(1)).as_deref(), Some("plan 0.1"));
        assert_eq!(
            step_label(&runs, step_id(2)).as_deref(),
            Some("research 1.1/0")
        );
        assert_eq!(
            step_label(&runs, step_id(3)).as_deref(),
            Some("research 1.1/j")
        );
        assert_eq!(step_label(&runs, step_id(4)).as_deref(), Some("capture"));
        assert_eq!(step_label(&runs, step_id(99)), None);
    }
}
