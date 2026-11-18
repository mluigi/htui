//! MOD-135 M1: the close-out checklist and the `close-out` waiting row's law (PRD D1, D2).
//!
//! [`waits_for_close_out`] says when an item waits for a person to close it (S1): every backend's
//! `waiting_candidates` and every checklist read ask it. [`CloseOutChecklist::assemble`] turns the
//! flat facts each backend reads ([`CloseOutFacts`]) into the one answer
//! [`ReadStore::close_out_checklist`](crate::store::ReadStore::close_out_checklist) gives, so the
//! backends cannot word it differently (blueprint A-8). [`CloseOutAccept`] is what a person
//! accepted on it, which
//! [`WriteStore::close_out_accepted`](crate::store::WriteStore::close_out_accepted) writes.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::document::Document;
use crate::model::draft::AcceptedDraft;
use crate::model::ids::{BoxId, DraftId, ItemId, ProjectId, RequirementId, RunId, UserId};
use crate::model::integration::{Integration, IntegrationState};
use crate::model::item::{Item, ItemState, Resolution, RunLanding, Status};
use crate::model::requirement::{CitationKind, ItemCitation};
use crate::model::run::{GraphSnapshot, Run, RunStatus, latest_graph_run, latest_live_graph_run};

/// One integration record of a run of the item, with what the checklist words it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutRecord {
    /// The `integration` row whole; `record.run_id` names its run.
    pub record: Integration,
    /// `repo.name` of `record.repo_id`.
    pub repo_name: String,
    /// `run.queued_at` of `record.run_id`: the records' first sort key.
    pub run_queued_at: DateTime<Utc>,
}

/// An item whose live `parent` link points at the item being closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenChild {
    /// The child item (`item_link.from_item_id`).
    pub item: ItemId,
    /// Its `project_id`.
    pub project_id: ProjectId,
    /// Its key, e.g. `FEAT-2`.
    pub key: String,
    /// Its `status`.
    pub status: Status,
}

/// What every backend reads for one item (S5). `children`: every live `parent` link into the
/// item, whatever the child's status ([`CloseOutChecklist::assemble`] drops closed children).
#[derive(Debug, Clone, PartialEq)]
pub struct CloseOutFacts {
    /// The item row.
    pub item: Item,
    /// Every run of the item, any kind and status, in any order.
    pub runs: Vec<Run>,
    /// Every integration record of those runs, in any order.
    pub records: Vec<CloseOutRecord>,
    /// The backend's own [`ReadStore::item_requirements`](crate::store::ReadStore::item_requirements)
    /// answer, in its order.
    pub citations: Vec<ItemCitation>,
    /// Every item with a live `parent` link to the item, in any order.
    pub children: Vec<OpenChild>,
}

/// The close-out checklist of one item (MOD-135 M1 S5, S6): what a person reviews before closing
/// it, as [`ReadStore::close_out_checklist`](crate::store::ReadStore::close_out_checklist)
/// answers it. Not `#[non_exhaustive]`; follow-up drafts stay out of it (MOD-112 D8): the
/// engine's close-out preview reads them through
/// [`DraftStore::run_drafts`](crate::store::DraftStore::run_drafts) (MOD-135 M3 D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseOutChecklist {
    /// `item.id`.
    pub item: ItemId,
    /// `item.key`.
    pub key: String,
    /// `item.title`.
    pub title: String,
    /// `item.status`.
    pub status: Status,
    /// [`ItemState::of_landing`] over the latest graph run and its records.
    pub state: ItemState,
    /// The first active run of **any** kind by `(queued_at, id)`, the one `close_out` refuses by.
    pub live_run: Option<RunId>,
    /// The latest graph run (newest `kind = 'graph'` by `(queued_at, id)`, `cancelled` skipped).
    pub latest_run: Option<RunId>,
    /// The latest graph run is `done`.
    pub finished: bool,
    /// Every record of `latest_run` [`IntegrationState::is_landed`] (vacuously true with none).
    pub landed: bool,
    /// [`waits_for_close_out`] (S1): agrees with the `close-out` waiting row.
    pub waiting: bool,
    /// Every run's records, by `(run_queued_at, run id, repo_name bytes, repo id)`.
    pub records: Vec<CloseOutRecord>,
    /// The resolution the picker starts on (S6): [`Resolution::default_for`], fed a finished kind
    /// only when the latest graph run is `done` and landed.
    pub proposed: Resolution,
    /// Every resolution, in [`Resolution::ALL`] order, that passes both
    /// [`Resolution::closes_from`] and the landed-work law (S4); empty while a run is live or once
    /// the item is closed. `duplicate` and `superseded` still need their link or a name.
    pub closable: Vec<Resolution>,
    /// The suspect citations, in `item_requirements` order.
    pub suspect: Vec<ItemCitation>,
    /// The children that are not `closed`, by `(key bytes, item id)`.
    pub open_children: Vec<OpenChild>,
}

impl CloseOutChecklist {
    /// Derives the checklist from one backend's facts (S5, S6). Pure: every backend calls it, so
    /// the checklist cannot differ between them.
    #[must_use]
    pub fn assemble(facts: CloseOutFacts) -> Self {
        let CloseOutFacts {
            item,
            runs,
            mut records,
            citations,
            children,
        } = facts;
        let latest = latest_graph_run(runs.iter());
        let latest_status = latest.map(|run| run.status);
        let latest_states: Vec<IntegrationState> = latest
            .map(|run| {
                records
                    .iter()
                    .filter(|row| row.record.run_id == run.id)
                    .map(|row| row.record.state)
                    .collect()
            })
            .unwrap_or_default();
        let live_run = runs
            .iter()
            .filter(|run| run.status.is_active())
            .min_by_key(|run| (run.queued_at, run.id))
            .map(|run| run.id);
        let live_graph_run = latest_live_graph_run(runs.iter()).is_some();
        let finished = latest_status == Some(RunStatus::Done);
        let landed = latest_states.iter().all(|state| state.is_landed());
        let state = ItemState::of_landing(
            item.status,
            latest_status,
            RunLanding::of(latest_states.iter().copied()),
        );
        let waiting = waits_for_close_out(
            item.status,
            latest_status,
            live_graph_run,
            latest_states.iter().copied(),
        );
        let kind = latest.filter(|_| finished && landed).map(|run| {
            run.graph_snapshot
                .as_ref()
                .and_then(GraphSnapshot::last_output_kind)
                .unwrap_or_default()
        });
        let proposed = Resolution::default_for(item.status, kind.as_deref());
        let closable = if live_run.is_some() || item.status == Status::Closed {
            Vec::new()
        } else {
            Resolution::ALL
                .iter()
                .copied()
                .filter(|resolution| resolution.closes_from(item.status, finished))
                .filter(|resolution| landed || !resolution.needs_landed_work())
                .collect()
        };
        records.sort_by(|a, b| {
            (
                a.run_queued_at,
                a.record.run_id,
                a.repo_name.as_bytes(),
                a.record.repo_id,
            )
                .cmp(&(
                    b.run_queued_at,
                    b.record.run_id,
                    b.repo_name.as_bytes(),
                    b.record.repo_id,
                ))
        });
        let suspect = citations
            .into_iter()
            .filter(|citation| citation.suspect)
            .collect();
        let mut open_children: Vec<OpenChild> = children
            .into_iter()
            .filter(|child| child.status != Status::Closed)
            .collect();
        open_children.sort_by(|a, b| (a.key.as_bytes(), a.item).cmp(&(b.key.as_bytes(), b.item)));
        Self {
            item: item.id,
            key: item.key,
            title: item.title,
            status: item.status,
            state,
            live_run,
            latest_run: latest.map(|run| run.id),
            finished,
            landed,
            waiting,
            records,
            proposed,
            closable,
            suspect,
            open_children,
        }
    }

    /// Whether a child of the item is not `closed`.
    #[must_use]
    pub fn has_open_children(&self) -> bool {
        !self.open_children.is_empty()
    }
}

/// MOD-135 S1 (PRD D1): whether an item waits for a person to close it out, the `close-out`
/// waiting row: the item is `open`, its latest graph run (`latest`) is `done`, it has no live
/// graph run, and every record of that run is [`IntegrationState::is_settled`] (none: settled).
/// A `refused` record keeps MOD-133's `landing` row instead.
#[must_use]
pub fn waits_for_close_out(
    status: Status,
    latest: Option<RunStatus>,
    live_graph_run: bool,
    latest_records: impl IntoIterator<Item = IntegrationState>,
) -> bool {
    status == Status::Open
        && latest == Some(RunStatus::Done)
        && !live_graph_run
        && latest_records.into_iter().all(IntegrationState::is_settled)
}

/// What a person accepted on the checklist (S8). The accepted follow-up drafts travel beside it,
/// in [`CloseOutFollowUps`] (MOD-135 M3 D3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutAccept {
    /// The resolution chosen.
    pub resolution: Resolution,
    /// The item a `duplicate` close-out duplicates, or a `superseded` one is superseded by
    /// (MOD-150 M2).
    pub names: Option<ItemId>,
    /// The suspect citations the person re-confirmed, each at the version they saw; re-stamped
    /// in the same write.
    pub reconfirm: Vec<AcceptedReconfirm>,
}

impl CloseOutAccept {
    /// An accept with no re-confirmations: what a plain `close_out` writes.
    #[must_use]
    pub const fn new(resolution: Resolution, names: Option<ItemId>) -> Self {
        Self {
            resolution,
            names,
            reconfirm: Vec::new(),
        }
    }
}

/// MOD-135 M3: the follow-up drafts a person accepted on the checklist, minted in the
/// close-out's write
/// ([`DraftStore::close_out_with_follow_ups`](crate::store::DraftStore::close_out_with_follow_ups)).
/// Keyed by draft, so a draft is accepted at most once and the store decides and locks them in id
/// order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutFollowUps {
    /// Each accepted pending draft, with the id its item is minted as (UUIDv7, the caller's).
    pub accepted: BTreeMap<DraftId, ItemId>,
    /// The person accepting: each draft's `decided_by` and each item's `created_by`.
    pub decided_by: UserId,
    /// `item_revision.box_id` of each minted item.
    pub box_id: Option<BoxId>,
}

/// What
/// [`DraftStore::close_out_with_follow_ups`](crate::store::DraftStore::close_out_with_follow_ups)
/// wrote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseOutWritten {
    /// The `summary` document, as `close_out_accepted` answers it.
    pub summary: Document,
    /// Each accepted draft's acceptance, in draft-id order.
    pub follow_ups: Vec<AcceptedDraft>,
}

/// One citation re-confirmed on the checklist (S8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedReconfirm {
    /// The cited requirement.
    pub requirement: RequirementId,
    /// The citation kind.
    pub kind: CitationKind,
    /// The requirement version the person saw; a requirement now at another version refuses the
    /// whole close-out.
    pub version: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The record sets of the S1 matrix, each with whether it is settled.
    const RECORD_SETS: &[(&[IntegrationState], bool)] = &[
        (&[], true),
        (&[IntegrationState::Landed], true),
        (
            &[IntegrationState::Landed, IntegrationState::Pending],
            false,
        ),
        (&[IntegrationState::PrMerged], true),
        (&[IntegrationState::PrClosed], true),
        (&[IntegrationState::PrOpen], false),
        (&[IntegrationState::Refused], false),
    ];

    #[test]
    fn waits_for_close_out_reads_status_latest_live_and_records() {
        let latests = std::iter::once(None).chain(RunStatus::ALL.iter().copied().map(Some));
        let mut waiting = 0;
        for &status in Status::ALL {
            for latest in latests.clone() {
                for live in [false, true] {
                    for &(records, settled) in RECORD_SETS {
                        let expected = status == Status::Open
                            && latest == Some(RunStatus::Done)
                            && !live
                            && settled;
                        assert_eq!(
                            waits_for_close_out(status, latest, live, records.iter().copied()),
                            expected,
                            "{status}, {latest:?}, live {live}, {records:?}"
                        );
                        waiting += usize::from(expected);
                    }
                }
            }
        }
        // `[]`, `[landed]`, `[pr_merged]` and `[pr_closed]`, over an open idle done item.
        assert_eq!(waiting, 4);
    }

    #[cfg(feature = "demo")]
    mod assemble {
        use chrono::Duration;
        use serde_json::json;
        use uuid::Uuid;

        use super::super::*;
        use crate::fixtures::{demo_at, demo_data};
        use crate::model::ids::RepoId;
        use crate::model::integration::IntegrateMode;
        use crate::model::run::RunKind;

        fn item(status: Status) -> Item {
            let mut item = demo_data().items.remove(0);
            item.id = ItemId::new();
            item.status = status;
            item.resolution = None;
            item.closed_at = None;
            item
        }

        /// A graph run of `item` at `status`, queued `hour` hours into day 1, whose snapshot's
        /// last phase has `output_kind` `kind` (`None`: an undecodable snapshot).
        fn run(item: &Item, status: RunStatus, hour: i64, kind: Option<&str>) -> Run {
            let mut run = demo_data().runs.remove(0);
            run.id = RunId::new();
            run.item_id = Some(item.id);
            run.project_id = item.project_id;
            run.kind = RunKind::Graph;
            run.status = status;
            run.queued_at = demo_at(1, hour);
            run.updated_at = demo_at(1, hour) + Duration::minutes(30);
            run.graph_snapshot = Some(kind.map_or_else(
                || json!("not a snapshot"),
                |kind| json!({ "phases": [{ "position": 0, "output_kind": kind }] }),
            ));
            run
        }

        fn record(run: &Run, repo_name: &str, state: IntegrationState) -> CloseOutRecord {
            record_in(run, RepoId::new(), repo_name, state)
        }

        fn record_in(
            run: &Run,
            repo: RepoId,
            repo_name: &str,
            state: IntegrationState,
        ) -> CloseOutRecord {
            CloseOutRecord {
                record: Integration {
                    run_id: run.id,
                    repo_id: repo,
                    project_id: run.project_id,
                    mode: IntegrateMode::Push,
                    remote: format!("git@example.com:{repo_name}.git"),
                    target_branch: "main".to_owned(),
                    state,
                    refusal: (state == IntegrationState::Refused)
                        .then(|| "non_fast_forward: main".to_owned()),
                    landed_hash: None,
                    pr_ref: None,
                    pr_url: None,
                    created_at: run.updated_at,
                    updated_at: run.updated_at,
                },
                repo_name: repo_name.to_owned(),
                run_queued_at: run.queued_at,
            }
        }

        fn facts(item: Item, runs: Vec<Run>, records: Vec<CloseOutRecord>) -> CloseOutFacts {
            CloseOutFacts {
                item,
                runs,
                records,
                citations: vec![],
                children: vec![],
            }
        }

        fn citation(n: u128, suspect: bool) -> ItemCitation {
            let mut requirement = demo_data().requirements.remove(0);
            requirement.id = RequirementId::from_uuid(Uuid::from_u128(n));
            ItemCitation {
                requirement,
                kind: CitationKind::Addresses,
                requirement_version: 1,
                proposed_by_step_id: None,
                suspect,
            }
        }

        fn child(key: &str, n: u128, status: Status) -> OpenChild {
            OpenChild {
                item: ItemId::from_uuid(Uuid::from_u128(n)),
                project_id: ProjectId::new(),
                key: key.to_owned(),
                status,
            }
        }

        const SUCCESS: [Resolution; 2] = [Resolution::Done, Resolution::Concluded];

        #[test]
        fn assemble_proposes_by_finished_and_landed() {
            // A landed `verdict` run proposes `concluded`.
            let open = item(Status::Open);
            let done = run(&open, RunStatus::Done, 1, Some("verdict"));
            let landed = record(&done, "web", IntegrationState::Landed);
            let list =
                CloseOutChecklist::assemble(facts(open.clone(), vec![done.clone()], vec![landed]));
            assert!(list.finished && list.landed && list.waiting);
            assert_eq!(list.state, ItemState::Done);
            assert_eq!(list.latest_run, Some(done.id));
            assert_eq!(list.live_run, None);
            assert_eq!(list.proposed, Resolution::Concluded);
            assert_eq!(list.closable, Resolution::ALL);

            // Another finished kind proposes `done`.
            let plan = run(&open, RunStatus::Done, 1, Some("plan"));
            let list = CloseOutChecklist::assemble(facts(open.clone(), vec![plan], vec![]));
            assert_eq!(list.proposed, Resolution::Done);

            // A `pending` record: finished, not landed, `withdrawn`, and no success resolution.
            let pending = record(&done, "web", IntegrationState::Pending);
            let list =
                CloseOutChecklist::assemble(facts(open.clone(), vec![done.clone()], vec![pending]));
            assert!(list.finished && !list.landed && !list.waiting);
            assert_eq!(list.state, ItemState::Landing);
            assert_eq!(list.proposed, Resolution::Withdrawn);
            assert!(!list.closable.is_empty());
            assert!(
                SUCCESS.iter().all(|r| !list.closable.contains(r)),
                "{:?}",
                list.closable
            );

            // A blocked item proposes `withdrawn`, finished and landed or not.
            let blocked = item(Status::Blocked);
            let done = run(&blocked, RunStatus::Done, 1, Some("plan"));
            let list = CloseOutChecklist::assemble(facts(blocked, vec![done], vec![]));
            assert_eq!(list.proposed, Resolution::Withdrawn);
            assert!(!list.waiting);
            assert_eq!(
                list.closable,
                [
                    Resolution::Rejected,
                    Resolution::Withdrawn,
                    Resolution::Superseded,
                    Resolution::Duplicate
                ]
            );

            // An undecodable snapshot proposes `done` (`Some("")`).
            let unreadable = run(&open, RunStatus::Done, 1, None);
            let list = CloseOutChecklist::assemble(facts(open, vec![unreadable], vec![]));
            assert_eq!(list.proposed, Resolution::Done);
        }

        #[test]
        fn assemble_closes_nothing_over_a_live_run_or_a_closed_item() {
            let open = item(Status::Open);
            let done = run(&open, RunStatus::Done, 1, Some("plan"));
            let rework = run(&open, RunStatus::Queued, 2, Some("plan"));
            let list = CloseOutChecklist::assemble(facts(
                open.clone(),
                vec![done.clone(), rework.clone()],
                vec![],
            ));
            assert_eq!(list.live_run, Some(rework.id));
            assert_eq!(list.latest_run, Some(rework.id));
            assert!(!list.finished && !list.waiting);
            assert!(list.closable.is_empty());
            assert_eq!(list.proposed, Resolution::Withdrawn);

            // A closed item still answers, with nothing closable.
            let mut closed = item(Status::Closed);
            closed.resolution = Some(Resolution::Done);
            let done = run(&closed, RunStatus::Done, 1, Some("plan"));
            let list = CloseOutChecklist::assemble(facts(closed, vec![done], vec![]));
            assert_eq!(list.state, ItemState::Closed);
            assert!(list.finished && !list.waiting);
            assert!(list.closable.is_empty());
        }

        #[test]
        fn assemble_orders_records_and_children_and_keeps_only_suspect_and_open() {
            let open = item(Status::Open);
            let mut first = run(&open, RunStatus::Failed, 1, Some("plan"));
            first.id = RunId::from_uuid(Uuid::from_u128(9));
            let mut tie = run(&open, RunStatus::Failed, 1, Some("plan"));
            tie.id = RunId::from_uuid(Uuid::from_u128(2));
            let last = run(&open, RunStatus::Done, 3, Some("plan"));
            let (low, high) = (
                RepoId::from_uuid(Uuid::from_u128(1)),
                RepoId::from_uuid(Uuid::from_u128(2)),
            );
            let records = vec![
                record(&last, "web", IntegrationState::Landed),
                record_in(&first, high, "api", IntegrationState::Refused),
                record(&tie, "web", IntegrationState::Pending),
                record_in(&first, low, "api", IntegrationState::Refused),
                record(&first, "Zed", IntegrationState::Refused),
                record(&last, "api", IntegrationState::PrClosed),
            ];
            let expected: Vec<(RunId, String, RepoId)> = [
                (tie.id, "web", records[2].record.repo_id),
                (first.id, "Zed", records[4].record.repo_id),
                (first.id, "api", low),
                (first.id, "api", high),
                (last.id, "api", records[5].record.repo_id),
                (last.id, "web", records[0].record.repo_id),
            ]
            .into_iter()
            .map(|(run, name, repo)| (run, name.to_owned(), repo))
            .collect();
            let mut facts = facts(open, vec![first, last.clone(), tie], records);
            facts.citations = vec![citation(3, false), citation(2, true), citation(1, true)];
            facts.children = vec![
                child("FEAT-10", 1, Status::Open),
                child("FEAT-2", 2, Status::Closed),
                child("FEAT-2", 4, Status::Blocked),
                child("FEAT-2", 3, Status::Open),
                child("BUG-1", 5, Status::Closed),
            ];

            let list = CloseOutChecklist::assemble(facts);

            let order: Vec<(RunId, String, RepoId)> = list
                .records
                .iter()
                .map(|row| (row.record.run_id, row.repo_name.clone(), row.record.repo_id))
                .collect();
            assert_eq!(order, expected);
            // `pr_closed` is settled but not landed: the row shows, `done` does not close.
            assert_eq!(list.latest_run, Some(last.id));
            assert!(list.waiting && !list.landed);
            assert_eq!(list.proposed, Resolution::Withdrawn);
            let suspect: Vec<u128> = list
                .suspect
                .iter()
                .map(|row| row.requirement.id.as_uuid().as_u128())
                .collect();
            assert_eq!(suspect, [2, 1]);
            let children: Vec<u128> = list
                .open_children
                .iter()
                .map(|row| row.item.as_uuid().as_u128())
                .collect();
            assert_eq!(children, [1, 3, 4]);
            assert!(list.has_open_children());
        }
    }
}
