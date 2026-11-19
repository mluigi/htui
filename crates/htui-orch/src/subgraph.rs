//! MOD-143 S11, S12: a subgraph node's pure rules.
//!
//! The engine's `drive_children` reads the parent item's children (`item_children`) and the
//! parent run's child runs (`child_runs`), and asks this module three questions: which child
//! items the node runs ([`classify`]), whether the node is refused before anything is written
//! ([`refusal`]), and, once the child runs exist, how they ended ([`outcome`]). Nothing here reads
//! or writes a store.

use htui_core::model::{ItemId, ItemSummary, ProjectId, Run, RunStatus, Status, StepId};

use crate::status::RunFailure;

/// MOD-143 S11: the parent item's children sorted by what the subgraph node does with each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Classified<'c> {
    /// The items that already have a run under this step: a linked child's (first rule), then
    /// any item whose run is under the step though it is no longer a linked child. Nothing is
    /// created for them, and each counts toward `max_child_runs`.
    pub existing: Vec<ItemId>,
    /// The children a run is created for, `item_children` order.
    pub create: Vec<&'c ItemSummary>,
    /// The children in another project than the parent run's.
    pub elsewhere: Vec<&'c ItemSummary>,
    /// The children whose stored status is `blocked`.
    pub blocked: Vec<&'c ItemSummary>,
    /// The children whose latest graph run is live (and is not one of this step's).
    pub busy: Vec<&'c ItemSummary>,
    /// MOD-143 R1 F1: the children rule 2 skipped whose run under an earlier attempt of this node
    /// ended `done`. Nothing is created for them and they count toward no cap, but they keep
    /// [`RunFailure::SubgraphNoChildren`] away: a node re-entered after its children finished (a
    /// loop back through it, or a retry once the person closed every failed child) settles
    /// `done` rather than refusing.
    pub done_before: Vec<ItemId>,
}

/// MOD-143 S11: every child of `children` (the parent item's, in `item_children` order) sorted
/// against `existing` (the parent run's child runs), `step` (the subgraph row), `earlier` (the
/// run's earlier subgraph rows at this node's position) and `project` (the parent run's), first
/// rule wins:
/// 1. it already has a run under `step` → `existing` (a closed or finished child included: its
///    run is the node's, and the outcome reads it);
/// 2. `closed`, or its state is finished (`done`, `landing`, `landing refused`) → skipped, and
///    also `done_before` when a run of it under one of `earlier` ended `done` (R1 F1);
/// 3. another project → `elsewhere`;
/// 4. `blocked` → `blocked`;
/// 5. its latest graph run is live → `busy`;
/// 6. otherwise → `create`.
///
/// A run under `step` whose item is no longer a linked child is still `existing`.
#[must_use]
pub fn classify<'c>(
    children: &'c [ItemSummary],
    existing: &[Run],
    step: StepId,
    earlier: &[StepId],
    project: ProjectId,
) -> Classified<'c> {
    let under: Vec<ItemId> = existing
        .iter()
        .filter(|run| run.parent_step_id == Some(step))
        .filter_map(|run| run.item_id)
        .collect();
    let mut out = Classified::default();
    for child in children {
        if under.contains(&child.id) {
            out.existing.push(child.id);
            continue;
        }
        if child.status == Status::Closed || child.state().is_finished() {
            let done_before = existing.iter().any(|run| {
                run.item_id == Some(child.id)
                    && run.status == RunStatus::Done
                    && run.parent_step_id.is_some_and(|at| earlier.contains(&at))
            });
            if done_before {
                out.done_before.push(child.id);
            }
            continue;
        }
        let list = if child.project_id != project {
            &mut out.elsewhere
        } else if child.status == Status::Blocked {
            &mut out.blocked
        } else if child.latest_run_status.is_some_and(RunStatus::is_active) {
            &mut out.busy
        } else {
            &mut out.create
        };
        list.push(child);
    }
    for item in under {
        if !out.existing.contains(&item) {
            out.existing.push(item);
        }
    }
    out
}

/// MOD-143 S11: the refusal of subgraph node `node` over `classified`, in this order:
/// [`RunFailure::SubgraphChildElsewhere`], [`RunFailure::SubgraphChildrenBlocked`],
/// [`RunFailure::SubgraphChildrenBusy`] (each listing every key), then
/// [`RunFailure::SubgraphNoChildren`] when `existing + create + done_before == 0`, then
/// [`RunFailure::SubgraphOverCap`] when `existing + create > max_child_runs`. `None` admits.
#[must_use]
pub fn refusal(node: &str, classified: &Classified<'_>, max_child_runs: u32) -> Option<RunFailure> {
    let keys = |children: &[&ItemSummary]| {
        children
            .iter()
            .map(|child| child.key.clone())
            .collect::<Vec<_>>()
    };
    if !classified.elsewhere.is_empty() {
        return Some(RunFailure::SubgraphChildElsewhere {
            node: node.to_owned(),
            items: keys(&classified.elsewhere),
        });
    }
    if !classified.blocked.is_empty() {
        return Some(RunFailure::SubgraphChildrenBlocked {
            node: node.to_owned(),
            items: keys(&classified.blocked),
        });
    }
    if !classified.busy.is_empty() {
        return Some(RunFailure::SubgraphChildrenBusy {
            node: node.to_owned(),
            items: keys(&classified.busy),
        });
    }
    let children = classified.existing.len() + classified.create.len();
    if children + classified.done_before.len() == 0 {
        return Some(RunFailure::SubgraphNoChildren {
            node: node.to_owned(),
        });
    }
    let children = u32::try_from(children).unwrap_or(u32::MAX);
    (children > max_child_runs).then(|| RunFailure::SubgraphOverCap {
        node: node.to_owned(),
        children,
        max: max_child_runs,
    })
}

/// MOD-143 S12: how a subgraph step's child runs stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildrenOutcome {
    /// A child run is live (`queued`, `running`, `awaiting_approval`, `stopped` or `waiting`):
    /// the parent waits.
    Live,
    /// Every child run is `done`: the subgraph step is.
    Done,
    /// Every child run is terminal and these items' did not end `done` (`failed` or
    /// `cancelled`), in the runs' order.
    Failed(Vec<ItemId>),
}

/// MOD-143 S12: the outcome of `children_of_step`, the runs under one subgraph step.
#[must_use]
pub fn outcome(children_of_step: &[Run]) -> ChildrenOutcome {
    if children_of_step.iter().any(|run| run.status.is_active()) {
        return ChildrenOutcome::Live;
    }
    let failed: Vec<ItemId> = children_of_step
        .iter()
        .filter(|run| run.status != RunStatus::Done)
        .filter_map(|run| run.item_id)
        .collect();
    if failed.is_empty() {
        ChildrenOutcome::Done
    } else {
        ChildrenOutcome::Failed(failed)
    }
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::{demo_data, ids};
    use htui_core::model::{
        ItemId, ItemSummary, ProjectId, Run, RunId, RunLanding, RunStatus, Status, StepId,
    };

    use super::{ChildrenOutcome, classify, outcome, refusal};
    use crate::status::RunFailure;

    fn child(key: &str, status: Status, latest: Option<RunStatus>) -> ItemSummary {
        let item = demo_data().items.remove(0);
        ItemSummary {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: item.kind_id,
            key: key.to_owned(),
            key_prefix: "HTUI".to_owned(),
            key_number: 1,
            title: key.to_owned(),
            status,
            priority: 0,
            required_tags: Vec::new(),
            updated_at: item.updated_at,
            touched_paths: Vec::new(),
            latest_run_status: latest,
            latest_run_landing: None,
        }
    }

    fn run_of(item: ItemId, step: Option<StepId>, status: RunStatus) -> Run {
        let mut run = demo_data()
            .runs
            .into_iter()
            .find(|row| row.id == ids::RUN_1)
            .expect("the fixture holds RUN_1");
        run.id = RunId::new();
        run.item_id = Some(item);
        run.status = status;
        run.parent_step_id = step;
        run.parent_run_id = step.map(|_| ids::RUN_1);
        run
    }

    /// S11: every rule in order, first rule wins.
    #[test]
    fn classify_sorts_each_child_by_the_first_rule_it_meets() {
        let step = StepId::new();
        let mut landing = child("LANDING", Status::Open, Some(RunStatus::Done));
        landing.latest_run_landing = Some(RunLanding::Pending);
        let mut far = child("FAR", Status::Open, None);
        far.project_id = ProjectId::new();
        let mut far_blocked = child("FAR-BLOCKED", Status::Blocked, None);
        far_blocked.project_id = ProjectId::new();
        let children = vec![
            child("RAN", Status::Closed, Some(RunStatus::Done)),
            child("CLOSED", Status::Closed, None),
            child("DONE", Status::Open, Some(RunStatus::Done)),
            landing,
            far,
            far_blocked,
            child("BLOCKED", Status::Blocked, None),
            child("BLOCKED-BUSY", Status::Blocked, Some(RunStatus::Running)),
            child("BUSY", Status::Open, Some(RunStatus::Waiting)),
            child("FAILED", Status::Open, Some(RunStatus::Failed)),
            child("OPEN", Status::Open, None),
        ];
        let unlinked = ItemId::new();
        let existing = [
            run_of(children[0].id, Some(step), RunStatus::Done),
            run_of(unlinked, Some(step), RunStatus::Running),
            run_of(children[10].id, Some(StepId::new()), RunStatus::Failed),
            run_of(children[9].id, None, RunStatus::Failed),
        ];
        let sorted = classify(&children, &existing, step, &[], ids::PROJECT_HTUI);
        let keys = |list: &[&ItemSummary]| list.iter().map(|c| c.key.clone()).collect::<Vec<_>>();
        assert_eq!(sorted.existing, [children[0].id, unlinked]);
        assert_eq!(keys(&sorted.elsewhere), ["FAR", "FAR-BLOCKED"]);
        assert_eq!(keys(&sorted.blocked), ["BLOCKED", "BLOCKED-BUSY"]);
        assert_eq!(keys(&sorted.busy), ["BUSY"]);
        assert_eq!(
            keys(&sorted.create),
            ["FAILED", "OPEN"],
            "a run under another step (an earlier attempt) is no run of this one"
        );
    }

    /// S11: the refusal order, elsewhere, blocked, busy, no children, over the cap.
    #[test]
    fn refusal_names_the_first_rule_broken() {
        let step = StepId::new();
        let mut far = child("FAR", Status::Open, None);
        far.project_id = ProjectId::new();
        let blocked = child("BLOCKED", Status::Blocked, None);
        let busy = child("BUSY", Status::Open, Some(RunStatus::Queued));
        let open = child("OPEN", Status::Open, None);
        let other = child("OTHER", Status::Open, None);
        let refused = |children: Vec<ItemSummary>, max: u32| {
            refusal(
                "kids",
                &classify(&children, &[], step, &[], ids::PROJECT_HTUI),
                max,
            )
        };
        let node = || "kids".to_owned();
        assert_eq!(
            refused(
                vec![busy.clone(), blocked.clone(), far.clone(), open.clone()],
                8
            ),
            Some(RunFailure::SubgraphChildElsewhere {
                node: node(),
                items: vec!["FAR".to_owned()],
            })
        );
        assert_eq!(
            refused(vec![busy.clone(), blocked.clone(), open.clone()], 8),
            Some(RunFailure::SubgraphChildrenBlocked {
                node: node(),
                items: vec!["BLOCKED".to_owned()],
            })
        );
        assert_eq!(
            refused(vec![busy.clone(), open.clone()], 8),
            Some(RunFailure::SubgraphChildrenBusy {
                node: node(),
                items: vec!["BUSY".to_owned()],
            })
        );
        assert_eq!(
            refused(vec![child("SHUT", Status::Closed, None)], 8),
            Some(RunFailure::SubgraphNoChildren { node: node() })
        );
        assert_eq!(
            refused(vec![open.clone(), other.clone()], 1),
            Some(RunFailure::SubgraphOverCap {
                node: node(),
                children: 2,
                max: 1,
            })
        );
        assert_eq!(refused(vec![open.clone(), other], 2), None, "at the cap");

        // An existing child counts toward the cap and keeps `no_children` away.
        let ran = [run_of(open.id, Some(step), RunStatus::Done)];
        let only = [open];
        let sorted = classify(&only, &ran, step, &[], ids::PROJECT_HTUI);
        assert_eq!(refusal("kids", &sorted, 1), None);
        assert_eq!(
            refusal("kids", &sorted, 0),
            Some(RunFailure::SubgraphOverCap {
                node: node(),
                children: 1,
                max: 0,
            })
        );
    }

    /// R1 F1: a finished child whose run under an earlier attempt ended `done` is `done_before`,
    /// and keeps `no_children` away; one whose earlier run failed, or ran under another node, is
    /// not. Nothing is created for either, and neither counts toward the cap.
    #[test]
    fn a_child_done_under_an_earlier_attempt_keeps_no_children_away() {
        let (step, before, other) = (StepId::new(), StepId::new(), StepId::new());
        let done = child("DONE", Status::Open, Some(RunStatus::Done));
        let shut = child("SHUT", Status::Closed, Some(RunStatus::Failed));
        let elsewhere = child("ELSEWHERE", Status::Open, Some(RunStatus::Done));
        let children = [done.clone(), shut.clone(), elsewhere.clone()];
        let runs = [
            run_of(done.id, Some(before), RunStatus::Done),
            run_of(shut.id, Some(before), RunStatus::Failed),
            run_of(elsewhere.id, Some(other), RunStatus::Done),
        ];
        let sorted = classify(&children, &runs, step, &[before], ids::PROJECT_HTUI);
        assert_eq!(sorted.done_before, [done.id]);
        assert!(sorted.existing.is_empty() && sorted.create.is_empty());
        assert_eq!(refusal("kids", &sorted, 0), None, "settles, at any cap");

        let sorted = classify(&children[1..], &runs, step, &[before], ids::PROJECT_HTUI);
        assert!(sorted.done_before.is_empty());
        assert_eq!(
            refusal("kids", &sorted, 8),
            Some(RunFailure::SubgraphNoChildren {
                node: "kids".to_owned()
            })
        );
    }

    /// S12: live first, then all done, else the items not done.
    #[test]
    fn outcome_reads_live_then_done_then_the_failures() {
        let step = Some(StepId::new());
        let (a, b, c) = (ItemId::new(), ItemId::new(), ItemId::new());
        assert_eq!(outcome(&[]), ChildrenOutcome::Done, "vacuously");
        for live in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::AwaitingApproval,
            RunStatus::Stopped,
            RunStatus::Waiting,
        ] {
            assert_eq!(
                outcome(&[run_of(a, step, RunStatus::Failed), run_of(b, step, live)]),
                ChildrenOutcome::Live,
                "{live}"
            );
        }
        assert_eq!(
            outcome(&[
                run_of(a, step, RunStatus::Done),
                run_of(b, step, RunStatus::Done)
            ]),
            ChildrenOutcome::Done
        );
        assert_eq!(
            outcome(&[
                run_of(a, step, RunStatus::Cancelled),
                run_of(b, step, RunStatus::Done),
                run_of(c, step, RunStatus::Failed),
            ]),
            ChildrenOutcome::Failed(vec![a, c])
        );
    }
}
