//! The waiting-on-you list's store rows (MOD-69 plan D2, D4; blueprint A-1, A-2, A-8): what
//! `ReadStore::waiting_candidates` and `WriteStore::open_permissions` answer. The list itself is
//! derived in `htui-worker` (`views::waiting`) and keeps no state of its own.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::collect::RunCollect;
use crate::model::draft::DraftRef;
use crate::model::ids::{ItemId, ProjectId, RepoId, RunId, StatusRequestId, StepId};
use crate::model::integration::IntegrateMode;
use crate::model::item::{Item, Resolution, Status};
use crate::model::relay::StepPermission;
use crate::model::requirement_draft::RequirementDraftOp;
use crate::model::run::{CoordinatorOwner, Run, RunStep};
use crate::model::scope::Scope;

/// One item of [`crate::store::ReadStore::waiting_candidates`] (MOD-69 plan D2): an item in scope
/// that is `blocked`, or that owns a run at `awaiting_approval` (MOD-144), or (MOD-133 M2 E4)
/// that is `open` with a latest graph run that is `done` and holds a `refused` integration record,
/// or (MOD-135 S1) that waits to be closed out
/// ([`waits_for_close_out`](crate::model::waits_for_close_out): `open`, its latest graph run
/// `done`, no live graph run, and every record of that run settled), with its **active** runs
/// (`RunStatus::is_active`: `queued | running | awaiting_approval | stopped`), each such run's
/// steps, that latest run's refused records, and its close-out.
///
/// Derives no `Eq`: `Item`, `Run` and `RunStep` derive none (they hold `serde_json::Value`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingCandidate {
    /// The item row whole, `body` included. The classifier reads only its id, key, key parts,
    /// project and status (`unblock_enabled` reads `status`), so `body` rides along unread;
    /// trimming it from the per-tick read is deferred to the maintainer (MOD-69 review M3).
    pub item: Item,
    /// Its active runs, newest first (`queued_at DESC, id DESC`: `ReadStore::runs`' order, which
    /// `unblock_enabled` is sensitive to, blueprint H-1), each with its steps in
    /// `(position, attempt, fanout_index)` order.
    pub runs: Vec<(Run, Vec<RunStep>)>,
    /// MOD-133 M2 E4: the `refused` records of the item's latest graph run, by repo name, when
    /// the item is `open` and that run is `done`; empty for every other candidate. The done run is
    /// not among `runs` (it is not active), so each record names it.
    #[serde(default)]
    pub refused: Vec<RefusedLanding>,
    /// MOD-132 M3 P5: the `run_collect` rows of each active run parked at its `collect` stage,
    /// by repo name. Every backend's read leaves it empty: `run_collect` is not mirrored, so
    /// only an online caller fills it (`htui_worker::collect_facts`).
    #[serde(default)]
    pub collects: Vec<WaitingCollect>,
    /// MOD-135 S2: the item's close-out, when it waits for one
    /// ([`waits_for_close_out`](crate::model::waits_for_close_out)); `None` for every other
    /// candidate. The done run is not among `runs` (it is not active), so it names it.
    #[serde(default)]
    pub close_out: Option<CloseOutWaiting>,
}

/// MOD-135 S2: the `close-out` waiting row's facts: the item's latest graph run is `done`, it has
/// no live graph run, and every record of that run is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutWaiting {
    /// The item's latest graph run, `done`.
    pub run: RunId,
    /// `run.queued_at` of that run.
    pub run_queued_at: DateTime<Utc>,
    /// The latest of the run's `updated_at` and every one of its records' `updated_at`: when the
    /// item last moved toward its close-out.
    pub since: DateTime<Utc>,
}

/// MOD-132 M3 P5: one `run_collect` row of a candidate's run parked at `collect`, with the name
/// of its repo, which the `collect` waiting row words it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingCollect {
    /// `repo.name` of `row.repo_id`.
    pub repo_name: String,
    /// The row whole; `row.run_id` names its run.
    pub row: RunCollect,
}

/// MOD-133 M2 E4: one `refused` integration record of a candidate's latest graph run, with what
/// the `landing` waiting row words and sorts it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedLanding {
    /// `integration.run_id`: the item's latest graph run, `done`.
    pub run: RunId,
    /// `integration.repo_id`.
    pub repo: RepoId,
    /// `repo.name`.
    pub repo_name: String,
    /// `integration.mode`.
    pub mode: IntegrateMode,
    /// `integration.target_branch`.
    pub target_branch: String,
    /// `integration.refusal`: the typed reason.
    pub refusal: String,
    /// `integration.updated_at`: when it was refused.
    pub since: DateTime<Utc>,
    /// `run.queued_at` of that run.
    pub run_queued_at: DateTime<Utc>,
}

impl WaitingCandidate {
    /// Groups five flat reads into candidates and sorts them ([`Self::sort_canonical`]): every
    /// backend reads items, runs, steps, refused records and close-outs separately and calls this,
    /// so the grouping and the order cannot differ between them (blueprint A-8). A run whose item
    /// is not in `items`, a step whose run is not in `runs`, and a refused record or a close-out
    /// whose item is not in `items` is dropped; an item with no run keeps `runs: []`, one with no
    /// refusal `refused: []`, one with no close-out `close_out: None`.
    #[must_use]
    pub fn assemble(
        scope: &Scope,
        items: Vec<Item>,
        runs: Vec<Run>,
        steps: Vec<RunStep>,
        refused: Vec<(ItemId, RefusedLanding)>,
        close_outs: Vec<(ItemId, CloseOutWaiting)>,
    ) -> Vec<Self> {
        let mut steps_of: BTreeMap<RunId, Vec<RunStep>> = BTreeMap::new();
        for step in steps {
            steps_of.entry(step.run_id).or_default().push(step);
        }
        let mut runs_of: BTreeMap<ItemId, Vec<(Run, Vec<RunStep>)>> = BTreeMap::new();
        for run in runs {
            let Some(item) = run.item_id else { continue };
            let steps = steps_of.remove(&run.id).unwrap_or_default();
            runs_of.entry(item).or_default().push((run, steps));
        }
        let mut refused_of: BTreeMap<ItemId, Vec<RefusedLanding>> = BTreeMap::new();
        for (item, record) in refused {
            refused_of.entry(item).or_default().push(record);
        }
        let mut close_out_of: BTreeMap<ItemId, CloseOutWaiting> = close_outs.into_iter().collect();
        let mut rows: Vec<Self> = items
            .into_iter()
            .map(|item| {
                let runs = runs_of.remove(&item.id).unwrap_or_default();
                let refused = refused_of.remove(&item.id).unwrap_or_default();
                let close_out = close_out_of.remove(&item.id);
                Self {
                    item,
                    runs,
                    refused,
                    collects: Vec::new(),
                    close_out,
                }
            })
            .collect();
        Self::sort_canonical(&mut rows, scope);
        rows
    }

    /// Items by `(scope position of project_id, key_prefix bytes, key_number, id)` (a project not
    /// in `scope` last); each item's runs by `(queued_at, id)` **descending**; each run's steps by
    /// `(position, attempt, fanout_index, id)`; its refused records by `(repo_name bytes, repo)`.
    /// Rust, not SQL: Postgres would order text by collation and the mirror by bytes (the
    /// `UpstreamEntry::sort_canonical` reason).
    pub fn sort_canonical(rows: &mut [Self], scope: &Scope) {
        let position = |project: ProjectId| {
            scope
                .project_ids
                .iter()
                .position(|id| *id == project)
                .unwrap_or(usize::MAX)
        };
        for row in rows.iter_mut() {
            for (_, steps) in &mut row.runs {
                steps.sort_by_key(|step| (step.position, step.attempt, step.fanout_index, step.id));
            }
            row.runs
                .sort_by_key(|(run, _)| Reverse((run.queued_at, run.id)));
            row.refused.sort_by(|a, b| {
                (a.repo_name.as_bytes(), a.repo).cmp(&(b.repo_name.as_bytes(), b.repo))
            });
        }
        rows.sort_by(|a, b| {
            (
                position(a.item.project_id),
                a.item.key_prefix.as_bytes(),
                a.item.key_number,
                a.item.id,
            )
                .cmp(&(
                    position(b.item.project_id),
                    b.item.key_prefix.as_bytes(),
                    b.item.key_number,
                    b.item.id,
                ))
        });
    }
}

/// What a waiting permission request is about (MOD-136 S7): the item whose run asked, or the
/// coordinator turn that asked, which has no item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitingSubject {
    /// An item run's request.
    Item {
        /// `run.item_id`.
        item: ItemId,
        /// `item.key`, e.g. `FEAT-2`.
        item_key: String,
        /// `item.key_prefix`: the key's sort parts, so `FEAT-2` sorts before `FEAT-10`.
        key_prefix: String,
        /// `item.key_number`.
        key_number: i32,
    },
    /// A coordinator turn's request: the owner's coordinator, no item.
    Coordinator(CoordinatorOwner),
}

impl WaitingSubject {
    /// The item of an item run's request; `None` for a coordinator's.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        match self {
            Self::Item { item, .. } => Some(*item),
            Self::Coordinator(_) => None,
        }
    }

    /// `item.key`; empty for a coordinator, which has no item.
    #[must_use]
    pub fn item_key(&self) -> &str {
        match self {
            Self::Item { item_key, .. } => item_key.as_str(),
            Self::Coordinator(_) => "",
        }
    }
}

/// One row of [`crate::store::WriteStore::open_permissions`] (MOD-69 plan D4, blueprint A-1, A-2):
/// a pending permission request of an item run whose owner holds the run's lease live, with what
/// the list sorts and labels it by (plan D9), so the classifier needs no second read.
///
/// A coordinator turn's request is listed too (MOD-136 S8) while its run is `running` and either
/// holds no lease (the TUI host) or holds a live one under the request's owner; its subject is
/// [`WaitingSubject::Coordinator`]. A chat run's request is never listed (plan D4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingPermission {
    /// The item run's item and key, or the coordinator that asked (MOD-136 S7).
    pub subject: WaitingSubject,
    /// `item.project_id`, or a coordinator run's `project_id`: plan D9's project position.
    pub project: ProjectId,
    /// `run.queued_at`: plan D9's run creation.
    pub run_queued_at: DateTime<Utc>,
    /// `run_step.position` of `permission.run_step_id`.
    pub step_position: i32,
    /// `run_step.attempt`.
    pub step_attempt: i32,
    /// `run_step.fanout_index` (`-1` = the slot's judge).
    pub step_fanout_index: i32,
    /// Whether the step's slot is fanned out: a step of the same run at the same
    /// `(position, attempt)`, this one included, has a non-zero `fanout_index`. The Runs pane's
    /// rule, so the list labels candidate 0 of a slot `/0` as the pane does (MOD-69 review L1).
    pub step_fanned: bool,
    /// `run_step.phase_name`.
    pub phase_name: String,
    /// The request, as `relay_view` lists it.
    pub permission: StepPermission,
}

impl WaitingPermission {
    /// `(permission.created_at, permission.id)`: `relay_view`'s order, applied in Rust on every
    /// backend.
    pub fn sort_canonical(rows: &mut [Self]) {
        rows.sort_by_key(|row| (row.permission.created_at, row.permission.id));
    }
}

/// One row of [`crate::store::DraftStore::pending_drafts`] (MOD-112 M5 D11) or of
/// [`crate::store::DraftStore::pending_requirement_drafts`] (MOD-118 M4 D4): a pending draft
/// proposed by a step of an item run in scope, with what the `draft` waiting row words, sorts and
/// labels it by. The row is the **proposing** item's and step's; the target rides in the text.
///
/// A coordinator turn's draft (MOD-136 M2 S6) is listed too: its `proposer` is
/// [`WaitingSubject::Coordinator`], it has no item and no key, and it sorts before every item's
/// ([`Self::sort_canonical`]). An item draft's `proposer` is [`WaitingSubject::Item`], as before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingDraft {
    /// The proposing item run's item and key, or the coordinator turn that proposed (MOD-136 M2
    /// S2, M1 S7's move for a permission).
    pub proposer: WaitingSubject,
    /// `item.project_id` of the proposing item, or the coordinator run's `project_id`.
    pub project: ProjectId,
    /// `item_draft.run_id`.
    pub run_id: RunId,
    /// `run.queued_at`.
    pub run_queued_at: DateTime<Utc>,
    /// `item_draft.step_id`.
    pub step_id: StepId,
    /// `run_step.position`.
    pub step_position: i32,
    /// `run_step.attempt`.
    pub step_attempt: i32,
    /// `run_step.fanout_index` (`-1` = the slot's judge).
    pub step_fanout_index: i32,
    /// Whether the step's slot is fanned out, by [`WaitingPermission::step_fanned`]'s rule.
    pub step_fanned: bool,
    /// `run_step.phase_name`.
    pub phase_name: String,
    /// The draft's reference.
    pub draft: DraftRef,
    /// `project.slug` of the draft's target project.
    pub target_slug: String,
    /// `item_kind.prefix` of the proposed kind; `None` once that kind is deleted.
    pub kind_prefix: Option<String>,
    /// `item_draft.title`.
    pub title: String,
    /// `item_draft.created_at`: the row's `since`.
    pub created_at: DateTime<Utc>,
    /// Which kind of draft the row is (MOD-118 M4 D3). A requirement draft's `target_slug` is
    /// its owner's slug, its `kind_prefix` is `None` and its `title` the first line of its `why`
    /// (cut at 256 bytes on a char boundary).
    pub subject: DraftSubject,
}

/// What a [`WaitingDraft`] proposes (MOD-118 M4 D3): an item, or a change to the requirements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DraftSubject {
    /// An item draft (MOD-112 M5).
    Item,
    /// A requirement draft.
    Requirement {
        /// What it does.
        op: RequirementDraftOp,
        /// Where: the target requirement's key, or for an unrefined `new` its part's area code.
        place: String,
    },
}

impl WaitingDraft {
    /// A coordinator's draft first (it has no key: the empty key that sorts a coordinator row
    /// first, MOD-136 M1 S9), then `(created_at, number)`, which keeps the item drafts in their
    /// order; applied in Rust on every backend.
    pub fn sort_canonical(rows: &mut [Self]) {
        rows.sort_by_key(|row| {
            (
                row.proposer.item().is_some(),
                row.created_at,
                row.draft.number,
            )
        });
    }
}

/// One row of [`crate::store::DraftStore::pending_status_requests`] (MOD-154 D2): a pending
/// status request of an item run in scope, in [`WaitingStatusRequest::sort_canonical`] order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingStatusRequest {
    /// `status_request.item_id`.
    pub item: ItemId,
    /// `item.project_id` of the item.
    pub project: ProjectId,
    /// `item.key`, e.g. `FEAT-1`.
    pub item_key: String,
    /// `item.key_prefix`.
    pub key_prefix: String,
    /// `item.key_number`.
    pub key_number: i32,
    /// `status_request.run_id`.
    pub run_id: RunId,
    /// `run.queued_at`.
    pub run_queued_at: DateTime<Utc>,
    /// `status_request.step_id` (`None` when proposed without a step).
    pub step_id: Option<StepId>,
    /// `run_step.position`, when `step_id` is present.
    pub step_position: Option<i32>,
    /// `run_step.attempt`, when `step_id` is present.
    pub step_attempt: Option<i32>,
    /// `run_step.fanout_index`, when `step_id` is present.
    pub step_fanout_index: Option<i32>,
    /// Whether the step's slot is fanned out, by [`WaitingPermission::step_fanned`]'s rule.
    pub step_fanned: bool,
    /// `run_step.phase_name`, or empty when `step_id` is `None`.
    pub phase_name: String,
    /// `status_request.id`.
    pub request: StatusRequestId,
    /// `status_request.requested_status`.
    pub requested_status: Status,
    /// `status_request.resolution`.
    pub resolution: Option<Resolution>,
    /// `status_request.reason`.
    pub reason: String,
    /// `status_request.created_at`: the row's `since`.
    pub created_at: DateTime<Utc>,
}

impl WaitingStatusRequest {
    /// `(created_at, request)`, applied in Rust on every backend.
    pub fn sort_canonical(rows: &mut [Self]) {
        rows.sort_by_key(|row| (row.created_at, row.request));
    }
}

#[cfg(all(test, feature = "demo"))]
mod tests {
    use chrono::Duration;
    use uuid::Uuid;

    use super::*;
    use crate::fixtures::{demo_at, demo_data};
    use crate::model::ids::{DraftId, PermissionId, RelaySessionId, StepId, WorkspaceId};
    use crate::model::relay::PermissionStatus;

    /// A demo item re-keyed as `prefix-number` on `project`, with a fresh id.
    fn item(project: ProjectId, prefix: &str, number: i32) -> Item {
        let mut item = demo_data().items.remove(0);
        item.id = ItemId::new();
        item.project_id = project;
        item.key_prefix = prefix.to_owned();
        item.key_number = number;
        item.key = format!("{prefix}-{number}");
        item
    }

    /// A demo run of `item` (or a chat run, `None`), queued at `queued_at`, with id `id`.
    fn run(id: RunId, item: Option<ItemId>, queued_at: DateTime<Utc>) -> Run {
        let mut run = demo_data().runs.remove(0);
        run.id = id;
        run.item_id = item;
        run.queued_at = queued_at;
        run
    }

    /// A demo step of `run` at `(position, attempt, fanout_index)`, with a fresh id.
    fn step(run: RunId, position: i32, attempt: i32, fanout_index: i32) -> RunStep {
        let mut step = demo_data().steps.remove(0);
        step.id = StepId::new();
        step.run_id = run;
        step.position = position;
        step.attempt = attempt;
        step.fanout_index = fanout_index;
        step
    }

    fn scope(project_ids: Vec<ProjectId>) -> Scope {
        Scope {
            workspace_id: WorkspaceId::new(),
            project_ids,
        }
    }

    fn run_id(n: u128) -> RunId {
        RunId::from_uuid(Uuid::from_u128(n))
    }

    /// A refused record of `run` in a repo named `repo_name`, refused at `since`.
    fn refused(run: RunId, repo_name: &str, since: DateTime<Utc>) -> RefusedLanding {
        RefusedLanding {
            run,
            repo: RepoId::new(),
            repo_name: repo_name.to_owned(),
            mode: IntegrateMode::Push,
            target_branch: "main".to_owned(),
            refusal: format!("non_fast_forward: {repo_name}"),
            since,
            run_queued_at: since - Duration::hours(1),
        }
    }

    #[test]
    fn waiting_candidates_assemble_by_item_and_drop_orphans() {
        let project = ProjectId::new();
        let a = item(project, "FEAT", 1);
        let b = item(project, "FEAT", 2);
        let c = item(project, "FEAT", 3);
        let t = demo_at(1, 0);
        let a_old = run(run_id(1), Some(a.id), t);
        let a_new = run(run_id(2), Some(a.id), t + Duration::hours(1));
        let orphan_run = run(run_id(3), Some(c.id), t);
        let chat_run = run(run_id(4), None, t);
        let old_step = step(a_old.id, 0, 1, 0);
        let new_steps = vec![step(a_new.id, 0, 1, 0), step(a_new.id, 1, 1, 0)];
        let orphan_step = step(orphan_run.id, 0, 1, 0);
        let lost_step = step(run_id(99), 0, 1, 0);
        let done = run_id(5);
        let (web, api) = (refused(done, "web", t), refused(done, "api", t));
        let orphan_refusal = refused(run_id(6), "lost", t);
        let closing = CloseOutWaiting {
            run: run_id(7),
            run_queued_at: t,
            since: t + Duration::hours(2),
        };
        let orphan_close_out = CloseOutWaiting {
            run: run_id(8),
            ..closing
        };

        let rows = WaitingCandidate::assemble(
            &scope(vec![project]),
            vec![b.clone(), a.clone()],
            vec![a_old.clone(), orphan_run, a_new.clone(), chat_run],
            vec![
                new_steps[1].clone(),
                orphan_step,
                old_step.clone(),
                lost_step,
                new_steps[0].clone(),
            ],
            vec![
                (a.id, web.clone()),
                (c.id, orphan_refusal),
                (a.id, api.clone()),
            ],
            vec![(c.id, orphan_close_out), (b.id, closing)],
        );

        assert_eq!(
            rows,
            vec![
                WaitingCandidate {
                    item: a,
                    runs: vec![(a_new, new_steps), (a_old, vec![old_step])],
                    refused: vec![api, web],
                    collects: vec![],
                    close_out: None,
                },
                WaitingCandidate {
                    item: b,
                    runs: vec![],
                    refused: vec![],
                    collects: vec![],
                    close_out: Some(closing),
                },
            ],
        );
    }

    #[test]
    fn waiting_candidates_sort_by_scope_key_then_runs_newest_first() {
        let (project_a, project_b, outside) =
            (ProjectId::new(), ProjectId::new(), ProjectId::new());
        let t = demo_at(1, 0);
        let later = t + Duration::hours(1);
        let (oldest, tie_low, tie_high) = (run_id(40), run_id(20), run_id(30));
        let judge = step(tie_high, 0, 1, -1);
        let fan_one = step(tie_high, 0, 1, 1);
        let retry = step(tie_high, 0, 2, 0);
        let next = step(tie_high, 1, 1, 0);
        let mut runs_item = item(project_a, "FEAT", 2);
        runs_item.title = "runs".to_owned();
        let mut rows: Vec<WaitingCandidate> = [
            item(outside, "AAA", 1),
            item(project_a, "edit", 1),
            item(project_a, "Zed", 5),
            item(project_a, "FEAT", 10),
            runs_item,
            item(project_b, "FEAT", 9),
        ]
        .into_iter()
        .map(|item| WaitingCandidate {
            item,
            runs: vec![],
            refused: vec![],
            collects: vec![],
            close_out: None,
        })
        .collect();
        if let Some(row) = rows.iter_mut().find(|row| row.item.title == "runs") {
            // Shuffled on purpose: neither the input reversed nor a stable
            // sort on `queued_at` alone yields the expected order.
            row.runs = vec![
                (run(tie_low, Some(row.item.id), later), vec![]),
                (run(oldest, Some(row.item.id), t), vec![]),
                (
                    run(tie_high, Some(row.item.id), later),
                    vec![next.clone(), retry.clone(), judge.clone(), fan_one.clone()],
                ),
            ];
        }

        WaitingCandidate::sort_canonical(&mut rows, &scope(vec![project_b, project_a]));

        let keys: Vec<&str> = rows.iter().map(|row| row.item.key.as_str()).collect();
        assert_eq!(
            keys,
            ["FEAT-9", "FEAT-2", "FEAT-10", "Zed-5", "edit-1", "AAA-1"]
        );
        let runs = &rows[1].runs;
        let run_ids: Vec<RunId> = runs.iter().map(|(run, _)| run.id).collect();
        assert_eq!(run_ids, [tie_high, tie_low, oldest]);
        let step_ids: Vec<StepId> = runs[0].1.iter().map(|step| step.id).collect();
        assert_eq!(step_ids, [judge.id, fan_one.id, retry.id, next.id]);
    }

    #[test]
    fn waiting_permissions_sort_by_creation_then_id() {
        let t = demo_at(1, 0);
        let row = |id: u128, created_at: DateTime<Utc>| WaitingPermission {
            subject: WaitingSubject::Item {
                item: ItemId::new(),
                item_key: "FEAT-1".to_owned(),
                key_prefix: "FEAT".to_owned(),
                key_number: 1,
            },
            project: ProjectId::new(),
            run_queued_at: t,
            step_position: 0,
            step_attempt: 1,
            step_fanout_index: 0,
            step_fanned: false,
            phase_name: "implement".to_owned(),
            permission: StepPermission {
                id: PermissionId::from_uuid(Uuid::from_u128(id)),
                run_id: RunId::new(),
                run_step_id: StepId::new(),
                session: RelaySessionId::new(),
                request_id: format!("req-{id}"),
                tool_call_id: None,
                summary: None,
                options: vec![],
                status: PermissionStatus::Pending,
                option_id: None,
                answered_by: None,
                answered_box: None,
                created_at,
                answered_at: None,
                resolved_at: None,
            },
        };
        let mut rows = vec![row(1, t + Duration::minutes(1)), row(3, t), row(2, t)];

        WaitingPermission::sort_canonical(&mut rows);

        let ids: Vec<u128> = rows
            .iter()
            .map(|row| row.permission.id.as_uuid().as_u128())
            .collect();
        assert_eq!(ids, [2, 3, 1]);
    }

    /// MOD-136 S7: an item subject answers its item and key; a coordinator subject has neither
    /// (an empty key, no item) and says whose coordinator it is.
    #[test]
    fn a_waiting_subject_names_an_item_or_a_coordinator() {
        let item = ItemId::new();
        let on_item = WaitingSubject::Item {
            item,
            item_key: "FEAT-1".to_owned(),
            key_prefix: "FEAT".to_owned(),
            key_number: 1,
        };
        assert_eq!(on_item.item(), Some(item));
        assert_eq!(on_item.item_key(), "FEAT-1");

        let owner = CoordinatorOwner::Project(ProjectId::new());
        let coordinator = WaitingSubject::Coordinator(owner);
        assert_eq!(coordinator.item(), None);
        assert_eq!(coordinator.item_key(), "");
        assert_ne!(on_item, coordinator);
        let back: WaitingSubject =
            serde_json::from_value(serde_json::to_value(&coordinator).expect("encodes"))
                .expect("decodes");
        assert_eq!(back, coordinator, "a subject survives JSON");
    }

    #[test]
    fn waiting_status_requests_sort_by_creation_then_id() {
        let t = demo_at(1, 0);
        let row = |id: u128, created_at: DateTime<Utc>| WaitingStatusRequest {
            item: ItemId::new(),
            project: ProjectId::new(),
            item_key: "FEAT-1".to_owned(),
            key_prefix: "FEAT".to_owned(),
            key_number: 1,
            run_id: RunId::new(),
            run_queued_at: t,
            step_id: None,
            step_position: None,
            step_attempt: None,
            step_fanout_index: None,
            step_fanned: false,
            phase_name: String::new(),
            request: StatusRequestId::from_uuid(Uuid::from_u128(id)),
            requested_status: Status::Blocked,
            resolution: None,
            reason: "waiting".to_owned(),
            created_at,
        };
        let mut rows = vec![row(1, t + Duration::minutes(1)), row(3, t), row(2, t)];
        WaitingStatusRequest::sort_canonical(&mut rows);
        let ids: Vec<u128> = rows
            .iter()
            .map(|row| row.request.as_uuid().as_u128())
            .collect();
        assert_eq!(ids, [2, 3, 1]);
    }
    /// MOD-136 M2 S2: a coordinator's draft sorts before every item's; the item drafts keep
    /// `(created_at, number)`, which is the order they had before the proposer was a subject.
    #[test]
    fn waiting_drafts_sort_a_coordinator_first_then_by_creation_and_number() {
        let t = demo_at(1, 0);
        let project = ProjectId::new();
        let on_item = WaitingSubject::Item {
            item: ItemId::new(),
            item_key: "FEAT-1".to_owned(),
            key_prefix: "FEAT".to_owned(),
            key_number: 1,
        };
        let row =
            |proposer: &WaitingSubject, number: i64, created_at: DateTime<Utc>| WaitingDraft {
                proposer: proposer.clone(),
                project,
                run_id: RunId::new(),
                run_queued_at: t,
                step_id: StepId::new(),
                step_position: 0,
                step_attempt: 1,
                step_fanout_index: 0,
                step_fanned: false,
                phase_name: "implement".to_owned(),
                draft: DraftRef {
                    number,
                    id: DraftId::new(),
                },
                target_slug: "htui".to_owned(),
                kind_prefix: Some("FEAT".to_owned()),
                title: format!("draft {number}"),
                created_at,
                subject: DraftSubject::Item,
            };
        let coordinator = WaitingSubject::Coordinator(CoordinatorOwner::Project(project));
        let mut rows = vec![
            row(&on_item, 5, t + Duration::minutes(1)),
            row(&coordinator, 9, t + Duration::minutes(3)),
            row(&on_item, 4, t + Duration::minutes(1)),
            row(&on_item, 6, t),
            row(&coordinator, 8, t + Duration::minutes(2)),
        ];

        WaitingDraft::sort_canonical(&mut rows);

        let numbers: Vec<i64> = rows.iter().map(|row| row.draft.number).collect();
        assert_eq!(
            numbers,
            [8, 9, 6, 4, 5],
            "the coordinator's drafts first, then the items' by creation and number"
        );
    }
}
